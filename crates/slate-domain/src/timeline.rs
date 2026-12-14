//! Chunk order and the five-minute timeline (SLA-45).
//!
//! Chunk 0 is untimed setup with zero screen time. Timed chunks
//! `chunk:1..=chunk:N` carry half-open frame ranges that tile
//! `[0, total_frames)` exactly, each chunk's ordered beats tile the
//! chunk range, adjacent chunks carry story state over, and the total
//! satisfies `0 < total_frames <= fps * 300` in exact integer
//! arithmetic. Runtime is derived only from the timed edit frames and
//! fps, never from generation step counts.

use crate::{BeatId, DomainError, Fps, FrameRange, MAX_DURATION_SECS};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// Story state at a chunk boundary: subject reference -> exact state.
pub type ChunkState = BTreeMap<String, String>;

fn escaped(s: &str) -> String {
    s.escape_debug().to_string()
}

/// Structured, deterministic timeline rejection. Identifiers, state
/// keys, and state values are escaped on display, so no raw control
/// character can inject into a log line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TimelineError {
    InvalidFps {
        value: u32,
    },
    InvalidChunkId {
        value: String,
    },
    /// `chunk:0` (or index 0) was placed where a timed chunk belongs.
    SetupInCut {
        chunk_id: String,
    },
    /// Chunk 0 was given a frame range, screen time, speech, or captions.
    TimedSetup {
        frame_range: Option<(u32, u32)>,
        screen_time_frames: u32,
        speech_in_edit_frames: u32,
        captions_in_edit: u32,
    },
    EmptyChunks,
    EmptyChunkBeats {
        chunk_id: String,
    },
    ChunkIdIndexMismatch {
        position: usize,
        expected_index: u32,
        actual_index: u32,
        chunk_id: String,
    },
    DuplicateChunkId {
        chunk_id: String,
    },
    DuplicateBeatId {
        beat_id: String,
    },
    InvalidFrameRange {
        start: u32,
        end: u32,
    },
    NonZeroStart {
        actual_start: u32,
    },
    Gap {
        chunk_index: u32,
        expected_start: u32,
        actual_start: u32,
    },
    Overlap {
        chunk_index: u32,
        expected_start: u32,
        actual_start: u32,
    },
    BeatGap {
        chunk_id: String,
        beat_id: String,
        expected_start: u32,
        actual_start: u32,
    },
    BeatOverlap {
        chunk_id: String,
        beat_id: String,
        expected_start: u32,
        actual_start: u32,
    },
    BeatRangeMismatch {
        chunk_id: String,
        beat_id: String,
        expected_start: u32,
        expected_end: u32,
        actual_start: u32,
        actual_end: u32,
    },
    InvalidStateKey {
        chunk_id: String,
        key: String,
    },
    ContinuityMismatch {
        chunk_index: u32,
        key: String,
        expected: Option<String>,
        actual: Option<String>,
    },
    ExceedsMaxDuration {
        total_frames: u64,
        fps: u32,
        max_frames: u64,
    },
    Overflow,
}

impl fmt::Display for TimelineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidFps { value } => write!(f, "invalid fps {value}: must be > 0"),
            Self::InvalidChunkId { value } => {
                write!(f, "invalid chunk id: {}", escaped(value))
            }
            Self::SetupInCut { chunk_id } => {
                write!(f, "setup {} must not appear in the timed cut", escaped(chunk_id))
            }
            Self::TimedSetup {
                frame_range,
                screen_time_frames,
                speech_in_edit_frames,
                captions_in_edit,
            } => write!(
                f,
                "chunk:0 is untimed setup and must have zero screen time \
                 (frame_range={frame_range:?}, screen_time_frames={screen_time_frames}, \
                 speech_in_edit_frames={speech_in_edit_frames}, \
                 captions_in_edit={captions_in_edit})"
            ),
            Self::EmptyChunks => write!(f, "empty timeline: at least one timed chunk is required"),
            Self::EmptyChunkBeats { chunk_id } => {
                write!(f, "timed chunk {} has no beats", escaped(chunk_id))
            }
            Self::ChunkIdIndexMismatch {
                position,
                expected_index,
                actual_index,
                chunk_id,
            } => write!(
                f,
                "chunk at position {position} must be chunk:{expected_index} \
                 with index {expected_index}, got {} with index {actual_index}",
                escaped(chunk_id)
            ),
            Self::DuplicateChunkId { chunk_id } => {
                write!(f, "duplicate chunk id: {}", escaped(chunk_id))
            }
            Self::DuplicateBeatId { beat_id } => {
                write!(f, "duplicate beat id: {}", escaped(beat_id))
            }
            Self::InvalidFrameRange { start, end } => {
                write!(f, "invalid frame range [{start}, {end}): start must be < end")
            }
            Self::NonZeroStart { actual_start } => {
                write!(f, "timed cut must start at frame 0, got start {actual_start}")
            }
            Self::Gap {
                chunk_index,
                expected_start,
                actual_start,
            } => write!(
                f,
                "gap before chunk:{chunk_index}: expected start {expected_start}, got {actual_start}"
            ),
            Self::Overlap {
                chunk_index,
                expected_start,
                actual_start,
            } => write!(
                f,
                "chunk:{chunk_index} overlaps the previous chunk: \
                 expected start {expected_start}, got {actual_start}"
            ),
            Self::BeatGap {
                chunk_id,
                beat_id,
                expected_start,
                actual_start,
            } => write!(
                f,
                "gap in chunk {} before beat {}: expected start {expected_start}, got {actual_start}",
                escaped(chunk_id),
                escaped(beat_id)
            ),
            Self::BeatOverlap {
                chunk_id,
                beat_id,
                expected_start,
                actual_start,
            } => write!(
                f,
                "beat {} in chunk {} overlaps the previous beat: \
                 expected start {expected_start}, got {actual_start}",
                escaped(beat_id),
                escaped(chunk_id)
            ),
            Self::BeatRangeMismatch {
                chunk_id,
                beat_id,
                expected_start,
                expected_end,
                actual_start,
                actual_end,
            } => write!(
                f,
                "beats in chunk {} must cover [{expected_start}, {expected_end}) exactly; \
                 beat {} leaves coverage [{actual_start}, {actual_end})",
                escaped(chunk_id),
                escaped(beat_id)
            ),
            Self::InvalidStateKey { chunk_id, key } => write!(
                f,
                "invalid state key in chunk {}: {}",
                escaped(chunk_id),
                escaped(key)
            ),
            Self::ContinuityMismatch {
                chunk_index,
                key,
                expected,
                actual,
            } => write!(
                f,
                "chunk:{chunk_index} entry state for {} must exactly carry over \
                 the previous exit state (expected {}, got {})",
                escaped(key),
                expected.as_deref().map_or("missing".to_string(), escaped),
                actual.as_deref().map_or("missing".to_string(), escaped)
            ),
            Self::ExceedsMaxDuration {
                total_frames,
                fps,
                max_frames,
            } => write!(
                f,
                "duration {total_frames} frames at {fps} fps exceeds \
                 {max_frames} frames (300s)"
            ),
            Self::Overflow => write!(f, "timeline arithmetic overflow"),
        }
    }
}
impl std::error::Error for TimelineError {}

impl From<DomainError> for TimelineError {
    fn from(err: DomainError) -> Self {
        match err {
            DomainError::InvalidFps { value } => Self::InvalidFps { value },
            DomainError::InvalidFrameRange { start, end } => Self::InvalidFrameRange { start, end },
            DomainError::DuplicateBeatId { beat_id } => Self::DuplicateBeatId { beat_id },
            DomainError::EmptyCut => Self::EmptyChunks,
            DomainError::Chunk0HasScreenTime {
                frame_count,
                has_speech,
                has_captions,
            } => Self::TimedSetup {
                frame_range: None,
                screen_time_frames: frame_count,
                speech_in_edit_frames: u32::from(has_speech),
                captions_in_edit: u32::from(has_captions),
            },
            DomainError::DurationExceeded {
                frames,
                fps,
                max_frames,
            } => Self::ExceedsMaxDuration {
                total_frames: u64::from(frames),
                fps,
                max_frames,
            },
            DomainError::Gap {
                expected_start,
                actual_start,
            } => Self::Gap {
                chunk_index: 0,
                expected_start,
                actual_start,
            },
            DomainError::Overlap {
                cursor,
                range_start,
            } => Self::Overlap {
                chunk_index: 0,
                expected_start: cursor,
                actual_start: range_start,
            },
            other => Self::InvalidChunkId {
                value: other.to_string(),
            },
        }
    }
}

/// Stable chunk identity `chunk:<index>`. Index 0 is setup only.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ChunkId(u32);
impl ChunkId {
    /// The untimed setup identity, `chunk:0`.
    pub const SETUP: Self = Self(0);

    pub fn setup() -> Self {
        Self::SETUP
    }
    /// Any index, including 0. Use [`ChunkId::timed`] for timed chunks.
    pub fn new(index: u32) -> Self {
        Self(index)
    }
    /// A timed chunk identity. Index 0 is rejected as setup in the cut.
    pub fn timed(index: u32) -> Result<Self, TimelineError> {
        if index == 0 {
            return Err(TimelineError::SetupInCut {
                chunk_id: "chunk:0".to_string(),
            });
        }
        Ok(Self(index))
    }
    /// Strict parse of `chunk:<n>`: decimal digits, no leading zeros
    /// except the single setup index `0`, no whitespace or overflow.
    pub fn parse(value: &str) -> Result<Self, TimelineError> {
        let invalid = || TimelineError::InvalidChunkId {
            value: value.to_string(),
        };
        let digits = value.strip_prefix("chunk:").ok_or_else(invalid)?;
        if digits.is_empty()
            || !digits.bytes().all(|b| b.is_ascii_digit())
            || (digits.len() > 1 && digits.starts_with('0'))
        {
            return Err(invalid());
        }
        let index: u32 = digits.parse().map_err(|_| invalid())?;
        Ok(Self(index))
    }
    pub fn index(&self) -> u32 {
        self.0
    }
    pub fn is_setup(&self) -> bool {
        self.0 == 0
    }
    pub fn is_timed(&self) -> bool {
        self.0 >= 1
    }
}
impl fmt::Display for ChunkId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "chunk:{}", self.0)
    }
}

/// One ordered beat segment inside a timed chunk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BeatSegment {
    pub id: BeatId,
    pub range: FrameRange,
}
/// Alias: an ordered beat reference inside a timed chunk.
pub type BeatRef = BeatSegment;
impl BeatSegment {
    pub fn new(id: BeatId, range: FrameRange) -> Self {
        Self { id, range }
    }
    pub fn beat_id(&self) -> &BeatId {
        &self.id
    }
    pub fn frame_range(&self) -> FrameRange {
        self.range
    }
}

fn validate_state_map(chunk_id: &ChunkId, state: &ChunkState) -> Result<(), TimelineError> {
    for key in state.keys() {
        if key.trim().is_empty()
            || key
                .chars()
                .any(|c| c.is_control() || c == '\u{2028}' || c == '\u{2029}')
        {
            return Err(TimelineError::InvalidStateKey {
                chunk_id: chunk_id.to_string(),
                key: key.clone(),
            });
        }
    }
    Ok(())
}

/// Chunk 0: untimed setup. Always zero frames and zero screen time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SetupChunk {
    frame_range: Option<FrameRange>,
    screen_time_frames: u32,
    speech_in_edit_frames: u32,
    captions_in_edit: u32,
}
impl SetupChunk {
    /// Canonical untimed setup: no frame range, zero of every counter.
    pub fn untimed() -> Self {
        Self {
            frame_range: None,
            screen_time_frames: 0,
            speech_in_edit_frames: 0,
            captions_in_edit: 0,
        }
    }
    /// Validating constructor. Any frame range or nonzero counter is
    /// rejected with [`TimelineError::TimedSetup`].
    pub fn new(
        frame_range: Option<FrameRange>,
        screen_time_frames: u32,
        speech_in_edit_frames: u32,
        captions_in_edit: u32,
    ) -> Result<Self, TimelineError> {
        let setup = Self {
            frame_range,
            screen_time_frames,
            speech_in_edit_frames,
            captions_in_edit,
        };
        setup.validate()?;
        Ok(setup)
    }
    /// Raw intake for deserialization. Must be passed through
    /// [`SetupChunk::validate`] (or `ShortTimeline`) before use.
    pub fn from_raw_unchecked(
        frame_range: Option<FrameRange>,
        screen_time_frames: u32,
        speech_in_edit_frames: u32,
        captions_in_edit: u32,
    ) -> Self {
        Self {
            frame_range,
            screen_time_frames,
            speech_in_edit_frames,
            captions_in_edit,
        }
    }
    pub fn validate(&self) -> Result<(), TimelineError> {
        if self.frame_range.is_some()
            || self.screen_time_frames != 0
            || self.speech_in_edit_frames != 0
            || self.captions_in_edit != 0
        {
            return Err(TimelineError::TimedSetup {
                frame_range: self.frame_range.map(|r| (r.start(), r.end())),
                screen_time_frames: self.screen_time_frames,
                speech_in_edit_frames: self.speech_in_edit_frames,
                captions_in_edit: self.captions_in_edit,
            });
        }
        Ok(())
    }
    pub fn chunk_id(&self) -> ChunkId {
        ChunkId::SETUP
    }
    pub fn index(&self) -> u32 {
        0
    }
    pub fn frame_range(&self) -> Option<FrameRange> {
        self.frame_range
    }
    pub fn screen_time_frames(&self) -> u32 {
        self.screen_time_frames
    }
    pub fn speech_in_edit_frames(&self) -> u32 {
        self.speech_in_edit_frames
    }
    pub fn captions_in_edit(&self) -> u32 {
        self.captions_in_edit
    }
    pub fn has_screen_time(&self) -> bool {
        self.frame_range.is_some()
            || self.screen_time_frames != 0
            || self.speech_in_edit_frames != 0
            || self.captions_in_edit != 0
    }
}
impl Default for SetupChunk {
    fn default() -> Self {
        Self::untimed()
    }
}

fn validate_chunk_beats_and_state(
    chunk_id: &ChunkId,
    frame_range: FrameRange,
    beats: &[BeatSegment],
    entry_state: &ChunkState,
    exit_state: &ChunkState,
) -> Result<(), TimelineError> {
    if beats.is_empty() {
        return Err(TimelineError::EmptyChunkBeats {
            chunk_id: chunk_id.to_string(),
        });
    }
    let mut seen: BTreeSet<&BeatId> = BTreeSet::new();
    for beat in beats {
        if !seen.insert(&beat.id) {
            return Err(TimelineError::DuplicateBeatId {
                beat_id: beat.id.as_str().to_string(),
            });
        }
    }
    let mut cursor = frame_range.start();
    for beat in beats {
        if beat.range.start() > cursor {
            return Err(TimelineError::BeatGap {
                chunk_id: chunk_id.to_string(),
                beat_id: beat.id.as_str().to_string(),
                expected_start: cursor,
                actual_start: beat.range.start(),
            });
        }
        if beat.range.start() < cursor {
            return Err(TimelineError::BeatOverlap {
                chunk_id: chunk_id.to_string(),
                beat_id: beat.id.as_str().to_string(),
                expected_start: cursor,
                actual_start: beat.range.start(),
            });
        }
        cursor = beat.range.end();
    }
    if cursor != frame_range.end() {
        let first = &beats[0];
        let last = &beats[beats.len() - 1];
        return Err(TimelineError::BeatRangeMismatch {
            chunk_id: chunk_id.to_string(),
            beat_id: last.id.as_str().to_string(),
            expected_start: frame_range.start(),
            expected_end: frame_range.end(),
            actual_start: first.range.start(),
            actual_end: cursor,
        });
    }
    validate_state_map(chunk_id, entry_state)?;
    validate_state_map(chunk_id, exit_state)
}

/// Reject any `chunk:0` among a slice presented as timed chunks.
pub fn ensure_setup_not_in_timed_cut(chunks: &[TimedChunk]) -> Result<(), TimelineError> {
    for chunk in chunks {
        if chunk.chunk_id.is_setup() || chunk.index == 0 {
            return Err(TimelineError::SetupInCut {
                chunk_id: chunk.chunk_id.to_string(),
            });
        }
    }
    Ok(())
}

/// One timed chunk `chunk:<index>` with index >= 1.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimedChunk {
    chunk_id: ChunkId,
    index: u32,
    frame_range: FrameRange,
    beats: Vec<BeatSegment>,
    entry_state: ChunkState,
    exit_state: ChunkState,
    /// Model-call metadata only. Runtime is never derived from this.
    generation_steps: u32,
}
impl TimedChunk {
    /// Validating constructor: timed identity, matching index, beats
    /// tiling the chunk range in order, and valid state-map keys.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        chunk_id: ChunkId,
        index: u32,
        frame_range: FrameRange,
        beats: Vec<BeatSegment>,
        entry_state: ChunkState,
        exit_state: ChunkState,
        generation_steps: u32,
    ) -> Result<Self, TimelineError> {
        if chunk_id.is_setup() || index == 0 {
            return Err(TimelineError::SetupInCut {
                chunk_id: chunk_id.to_string(),
            });
        }
        if index != chunk_id.index() {
            return Err(TimelineError::ChunkIdIndexMismatch {
                position: usize::try_from(chunk_id.index().saturating_sub(1))
                    .map_err(|_| TimelineError::Overflow)?,
                expected_index: chunk_id.index(),
                actual_index: index,
                chunk_id: chunk_id.to_string(),
            });
        }
        validate_chunk_beats_and_state(&chunk_id, frame_range, &beats, &entry_state, &exit_state)?;
        Ok(Self {
            chunk_id,
            index,
            frame_range,
            beats,
            entry_state,
            exit_state,
            generation_steps,
        })
    }
    /// Raw intake for deserialization. Must be validated by
    /// [`TimedChunk::validate_self`] or `ShortTimeline` before use.
    #[allow(clippy::too_many_arguments)]
    pub fn from_raw_unchecked(
        chunk_id: ChunkId,
        index: u32,
        frame_range: FrameRange,
        beats: Vec<BeatSegment>,
        entry_state: ChunkState,
        exit_state: ChunkState,
        generation_steps: u32,
    ) -> Self {
        Self {
            chunk_id,
            index,
            frame_range,
            beats,
            entry_state,
            exit_state,
            generation_steps,
        }
    }
    /// Re-check every self-contained invariant (for raw intake).
    pub fn validate_self(&self) -> Result<(), TimelineError> {
        if self.chunk_id.is_setup() || self.index == 0 {
            return Err(TimelineError::SetupInCut {
                chunk_id: self.chunk_id.to_string(),
            });
        }
        if self.index != self.chunk_id.index() {
            return Err(TimelineError::ChunkIdIndexMismatch {
                position: usize::try_from(self.chunk_id.index().saturating_sub(1))
                    .map_err(|_| TimelineError::Overflow)?,
                expected_index: self.chunk_id.index(),
                actual_index: self.index,
                chunk_id: self.chunk_id.to_string(),
            });
        }
        validate_chunk_beats_and_state(
            &self.chunk_id,
            self.frame_range,
            &self.beats,
            &self.entry_state,
            &self.exit_state,
        )
    }
    pub fn chunk_id(&self) -> ChunkId {
        self.chunk_id
    }
    pub fn index(&self) -> u32 {
        self.index
    }
    pub fn frame_range(&self) -> FrameRange {
        self.frame_range
    }
    pub fn beats(&self) -> &[BeatSegment] {
        &self.beats
    }
    pub fn entry_state(&self) -> &ChunkState {
        &self.entry_state
    }
    pub fn exit_state(&self) -> &ChunkState {
        &self.exit_state
    }
    pub fn generation_steps(&self) -> u32 {
        self.generation_steps
    }
    pub fn frame_count(&self) -> u32 {
        self.frame_range.len()
    }
}

/// A validated short: untimed Chunk 0 plus timed chunks tiling
/// `[0, total_frames)` with `0 < total_frames <= fps * 300`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShortTimeline {
    fps: Fps,
    setup: SetupChunk,
    chunks: Vec<TimedChunk>,
    total_frames: u32,
}
/// Alias for the validated timeline value.
pub type ValidatedTimeline = ShortTimeline;
impl ShortTimeline {
    /// Validate `chunks` against `fps` with canonical untimed setup.
    pub fn new(fps: Fps, chunks: Vec<TimedChunk>) -> Result<Self, TimelineError> {
        Self::with_setup(SetupChunk::untimed(), fps, chunks)
    }
    /// Validate a slice presented as the whole timed cut.
    pub fn validate(fps: Fps, chunks: &[TimedChunk]) -> Result<Self, TimelineError> {
        Self::with_setup(SetupChunk::untimed(), fps, chunks.to_vec())
    }
    /// Validate with an explicit setup chunk (must be untimed).
    pub fn with_setup(
        setup: SetupChunk,
        fps: Fps,
        chunks: Vec<TimedChunk>,
    ) -> Result<Self, TimelineError> {
        let total_frames = Self::validate_parts(&setup, fps, &chunks)?;
        Ok(Self {
            fps,
            setup,
            chunks,
            total_frames,
        })
    }
    /// Validate with a raw fps value; zero is rejected.
    pub fn new_with_fps(fps_value: u32, chunks: Vec<TimedChunk>) -> Result<Self, TimelineError> {
        let fps =
            Fps::new(fps_value).map_err(|_| TimelineError::InvalidFps { value: fps_value })?;
        Self::new(fps, chunks)
    }

    fn validate_parts(
        setup: &SetupChunk,
        fps: Fps,
        chunks: &[TimedChunk],
    ) -> Result<u32, TimelineError> {
        setup.validate()?;
        if fps.value() == 0 {
            return Err(TimelineError::InvalidFps { value: fps.value() });
        }
        if chunks.is_empty() {
            return Err(TimelineError::EmptyChunks);
        }
        ensure_setup_not_in_timed_cut(chunks)?;
        // Positional identity: chunks[i] is chunk:<i+1> with index i+1.
        let mut seen_indexes: BTreeSet<u32> = BTreeSet::new();
        let mut seen_ids: BTreeSet<ChunkId> = BTreeSet::new();
        for (position, chunk) in chunks.iter().enumerate() {
            if !seen_indexes.insert(chunk.index) || !seen_ids.insert(chunk.chunk_id) {
                return Err(TimelineError::DuplicateChunkId {
                    chunk_id: chunk.chunk_id.to_string(),
                });
            }
            let expected_index: u32 = u32::try_from(position)
                .ok()
                .and_then(|p| p.checked_add(1))
                .ok_or(TimelineError::Overflow)?;
            if chunk.index != expected_index || chunk.chunk_id.index() != expected_index {
                return Err(TimelineError::ChunkIdIndexMismatch {
                    position,
                    expected_index,
                    actual_index: chunk.index,
                    chunk_id: chunk.chunk_id.to_string(),
                });
            }
        }
        // Frame contiguity from frame 0, in array order.
        let first_start = chunks[0].frame_range.start();
        if first_start != 0 {
            return Err(TimelineError::NonZeroStart {
                actual_start: first_start,
            });
        }
        for pair in chunks.windows(2) {
            let prev_end = pair[0].frame_range.end();
            let next = &pair[1];
            let next_start = next.frame_range.start();
            if next_start > prev_end {
                return Err(TimelineError::Gap {
                    chunk_index: next.index,
                    expected_start: prev_end,
                    actual_start: next_start,
                });
            }
            if next_start < prev_end {
                return Err(TimelineError::Overlap {
                    chunk_index: next.index,
                    expected_start: prev_end,
                    actual_start: next_start,
                });
            }
        }
        // Per-chunk beats/state, then beat uniqueness across the short.
        let mut seen_beats: BTreeSet<&BeatId> = BTreeSet::new();
        for chunk in chunks {
            chunk.validate_self()?;
            for beat in &chunk.beats {
                if !seen_beats.insert(&beat.id) {
                    return Err(TimelineError::DuplicateBeatId {
                        beat_id: beat.id.as_str().to_string(),
                    });
                }
            }
        }
        // Duration from the timed edit only, exact integer comparison.
        let total_frames: u64 = u64::from(chunks[chunks.len() - 1].frame_range.end());
        let max_frames: u64 = u64::from(fps.value())
            .checked_mul(u64::from(MAX_DURATION_SECS))
            .ok_or(TimelineError::Overflow)?;
        if total_frames == 0 {
            return Err(TimelineError::EmptyChunks);
        }
        if total_frames > max_frames {
            return Err(TimelineError::ExceedsMaxDuration {
                total_frames,
                fps: fps.value(),
                max_frames,
            });
        }
        // Entry/exit carryover: every exited key re-enters unchanged.
        for pair in chunks.windows(2) {
            let next = &pair[1];
            for (key, expected) in &pair[0].exit_state {
                match next.entry_state.get(key) {
                    Some(actual) if actual == expected => {}
                    other => {
                        return Err(TimelineError::ContinuityMismatch {
                            chunk_index: next.index,
                            key: key.clone(),
                            expected: Some(expected.clone()),
                            actual: other.cloned(),
                        });
                    }
                }
            }
        }
        u32::try_from(total_frames).map_err(|_| TimelineError::Overflow)
    }

    pub fn fps(&self) -> Fps {
        self.fps
    }
    pub fn fps_value(&self) -> u32 {
        self.fps.value()
    }
    pub fn setup(&self) -> &SetupChunk {
        &self.setup
    }
    pub fn chunks(&self) -> &[TimedChunk] {
        &self.chunks
    }
    pub fn chunk_count(&self) -> usize {
        self.chunks.len()
    }
    /// Total timed frames, derived from the last chunk end.
    pub fn total_frames(&self) -> u32 {
        self.total_frames
    }
    pub fn max_frames(&self) -> u64 {
        u64::from(self.fps.value()) * u64::from(MAX_DURATION_SECS)
    }
    pub fn is_exactly_max_duration(&self) -> bool {
        u64::from(self.total_frames) == self.max_frames()
    }
    /// Duration in whole seconds (floor); 7200 frames at 24 fps is 300.
    pub fn duration_secs(&self) -> u64 {
        u64::from(self.total_frames) / u64::from(self.fps.value())
    }
    /// Duration in milliseconds (floor of `frames * 1000 / fps`).
    pub fn duration_ms(&self) -> u64 {
        u64::from(self.total_frames)
            .checked_mul(1000)
            .map_or(u64::MAX, |ms| ms / u64::from(self.fps.value()))
    }
    /// Sum of generation step metadata. Never used for runtime.
    pub fn total_generation_steps(&self) -> u64 {
        self.chunks
            .iter()
            .map(|c| u64::from(c.generation_steps))
            .sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::BeatId;

    fn fps(v: u32) -> Fps {
        Fps::new(v).unwrap()
    }
    fn beat(id: &str, start: u32, end: u32) -> BeatSegment {
        BeatSegment::new(
            BeatId::new(id.to_string()).unwrap(),
            FrameRange::new(start, end).unwrap(),
        )
    }
    fn state(pairs: &[(&str, &str)]) -> ChunkState {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect()
    }
    fn chunk(
        index: u32,
        start: u32,
        end: u32,
        beats: Vec<BeatSegment>,
        entry: ChunkState,
        exit: ChunkState,
        steps: u32,
    ) -> TimedChunk {
        TimedChunk::new(
            ChunkId::timed(index).unwrap(),
            index,
            FrameRange::new(start, end).unwrap(),
            beats,
            entry,
            exit,
            steps,
        )
        .unwrap()
    }
    /// One beat covering the whole chunk, beat id derived from chunk.
    fn simple(index: u32, start: u32, end: u32, steps: u32) -> TimedChunk {
        chunk(
            index,
            start,
            end,
            vec![beat(&format!("beat:c{index}"), start, end)],
            ChunkState::new(),
            ChunkState::new(),
            steps,
        )
    }
    fn timeline_err(chunks: Vec<TimedChunk>, fpsv: u32) -> TimelineError {
        ShortTimeline::new(fps(fpsv), chunks).unwrap_err()
    }

    #[test]
    fn uneven_chunks_exactly_300s_at_24fps_accepted_steps_irrelevant() {
        let tl = ShortTimeline::new(
            fps(24),
            vec![
                simple(1, 0, 120, 9_999),
                simple(2, 120, 2_500, 123_456),
                simple(3, 2_500, 7_200, 7),
            ],
        )
        .unwrap();
        assert_eq!(tl.total_frames(), 7_200);
        assert_eq!(tl.duration_secs(), 300);
        assert_eq!(tl.duration_ms(), 300_000);
        assert!(tl.is_exactly_max_duration());
        assert_eq!(tl.max_frames(), 7_200);
        assert_eq!(tl.total_generation_steps(), 9_999 + 123_456 + 7);
        // Same edit with zero generation steps derives identical runtime.
        let zero = ShortTimeline::new(
            fps(24),
            vec![
                simple(1, 0, 120, 0),
                simple(2, 120, 2_500, 0),
                simple(3, 2_500, 7_200, 0),
            ],
        )
        .unwrap();
        assert_eq!(zero.total_frames(), tl.total_frames());
        assert_eq!(zero.duration_ms(), tl.duration_ms());
    }

    #[test]
    fn uneven_chunks_exactly_300s_at_30fps_accepted() {
        let tl =
            ShortTimeline::new(fps(30), vec![simple(1, 0, 1, 5), simple(2, 1, 9_000, 5)]).unwrap();
        assert_eq!(tl.total_frames(), 9_000);
        assert_eq!(tl.duration_secs(), 300);
        assert_eq!(tl.duration_ms(), 300_000);
        assert!(tl.is_exactly_max_duration());
    }

    #[test]
    fn one_frame_over_rejected_at_24_and_30fps() {
        assert!(matches!(
            timeline_err(vec![simple(1, 0, 7_201, 0)], 24),
            TimelineError::ExceedsMaxDuration {
                total_frames: 7_201,
                fps: 24,
                max_frames: 7_200,
            }
        ));
        assert!(matches!(
            timeline_err(vec![simple(1, 0, 4_500, 0), simple(2, 4_500, 9_001, 0)], 30),
            TimelineError::ExceedsMaxDuration {
                total_frames: 9_001,
                fps: 30,
                max_frames: 9_000,
            }
        ));
    }

    #[test]
    fn gaps_and_nonzero_start_rejected() {
        assert!(matches!(
            timeline_err(vec![simple(1, 0, 120, 0), simple(2, 121, 240, 0)], 24),
            TimelineError::Gap {
                chunk_index: 2,
                expected_start: 120,
                actual_start: 121,
            }
        ));
        assert!(matches!(
            timeline_err(vec![simple(1, 1, 120, 0)], 24),
            TimelineError::NonZeroStart { actual_start: 1 }
        ));
    }

    #[test]
    fn overlapping_and_out_of_order_ranges_rejected() {
        assert!(matches!(
            timeline_err(vec![simple(1, 0, 120, 0), simple(2, 119, 240, 0)], 24),
            TimelineError::Overlap {
                chunk_index: 2,
                expected_start: 120,
                actual_start: 119,
            }
        ));
        // Third chunk jumping back before the second chunk overlaps it.
        assert!(matches!(
            timeline_err(
                vec![
                    simple(1, 0, 120, 0),
                    simple(2, 120, 240, 0),
                    simple(3, 60, 180, 0),
                ],
                24
            ),
            TimelineError::Overlap { chunk_index: 3, .. }
        ));
    }

    #[test]
    fn setup_chunk_is_untimed_and_timed_setup_rejected() {
        let ok = SetupChunk::untimed();
        assert_eq!(ok.chunk_id(), ChunkId::setup());
        assert_eq!(ok.index(), 0);
        assert_eq!(ok.frame_range(), None);
        assert_eq!(ok.screen_time_frames(), 0);
        assert_eq!(ok.speech_in_edit_frames(), 0);
        assert_eq!(ok.captions_in_edit(), 0);
        assert!(!ok.has_screen_time());
        assert!(ok.validate().is_ok());
        assert_eq!(SetupChunk::default(), ok);

        let r = FrameRange::new(0, 120).unwrap();
        for setup in [
            SetupChunk::new(Some(r), 0, 0, 0),
            SetupChunk::new(None, 1, 0, 0),
            SetupChunk::new(None, 0, 1, 0),
            SetupChunk::new(None, 0, 0, 1),
            SetupChunk::new(Some(r), 120, 3, 2),
        ] {
            assert!(matches!(setup, Err(TimelineError::TimedSetup { .. })));
        }
        let raw = SetupChunk::from_raw_unchecked(None, 0, 9, 0);
        assert!(matches!(
            raw.validate(),
            Err(TimelineError::TimedSetup {
                speech_in_edit_frames: 9,
                ..
            })
        ));
        // A timed setup cannot enter a validated timeline either.
        let good = vec![simple(1, 0, 120, 0)];
        assert!(matches!(
            ShortTimeline::with_setup(raw, fps(24), good),
            Err(TimelineError::TimedSetup { .. })
        ));
    }

    #[test]
    fn setup_in_timed_cut_rejected() {
        assert!(matches!(
            ChunkId::timed(0),
            Err(TimelineError::SetupInCut { .. })
        ));
        assert!(matches!(
            TimedChunk::new(
                ChunkId::setup(),
                0,
                FrameRange::new(0, 120).unwrap(),
                vec![beat("beat:x", 0, 120)],
                ChunkState::new(),
                ChunkState::new(),
                0,
            ),
            Err(TimelineError::SetupInCut { .. })
        ));
        let raw_setup = TimedChunk::from_raw_unchecked(
            ChunkId::setup(),
            0,
            FrameRange::new(0, 120).unwrap(),
            vec![beat("beat:x", 0, 120)],
            ChunkState::new(),
            ChunkState::new(),
            0,
        );
        assert!(matches!(
            ensure_setup_not_in_timed_cut(std::slice::from_ref(&raw_setup)),
            Err(TimelineError::SetupInCut { .. })
        ));
        assert!(matches!(
            timeline_err(vec![raw_setup], 24),
            TimelineError::SetupInCut { .. }
        ));
    }

    #[test]
    fn duplicate_beat_ids_within_and_across_chunks_rejected() {
        // Within one chunk the validating constructor rejects it.
        assert!(matches!(
            TimedChunk::new(
                ChunkId::timed(1).unwrap(),
                1,
                FrameRange::new(0, 240).unwrap(),
                vec![beat("beat:same", 0, 120), beat("beat:same", 120, 240)],
                ChunkState::new(),
                ChunkState::new(),
                0,
            ),
            Err(TimelineError::DuplicateBeatId { .. })
        ));
        // Across chunks the timeline rejects it.
        let c1 = chunk(
            1,
            0,
            120,
            vec![beat("beat:shared", 0, 120)],
            ChunkState::new(),
            ChunkState::new(),
            0,
        );
        let c2 = chunk(
            2,
            120,
            240,
            vec![beat("beat:shared", 120, 240)],
            ChunkState::new(),
            ChunkState::new(),
            0,
        );
        assert!(matches!(
            timeline_err(vec![c1, c2], 24),
            TimelineError::DuplicateBeatId { .. }
        ));
    }

    #[test]
    fn beat_gaps_overlaps_and_trailing_mismatch_rejected() {
        let mk = |beats: Vec<BeatSegment>| {
            TimedChunk::new(
                ChunkId::timed(1).unwrap(),
                1,
                FrameRange::new(0, 120).unwrap(),
                beats,
                ChunkState::new(),
                ChunkState::new(),
                0,
            )
        };
        assert!(matches!(
            mk(vec![beat("beat:a", 0, 60), beat("beat:b", 61, 120)]),
            Err(TimelineError::BeatGap { .. })
        ));
        assert!(matches!(
            mk(vec![beat("beat:a", 0, 60), beat("beat:b", 59, 120)]),
            Err(TimelineError::BeatOverlap { .. })
        ));
        assert!(matches!(
            mk(vec![beat("beat:a", 0, 60)]),
            Err(TimelineError::BeatRangeMismatch { .. })
        ));
        assert!(matches!(
            mk(vec![beat("beat:a", 10, 120)]),
            Err(TimelineError::BeatGap { .. })
        ));
        assert!(matches!(
            mk(vec![]),
            Err(TimelineError::EmptyChunkBeats { .. })
        ));
        // Raw intake with a beat gap is caught by timeline validation.
        let raw = TimedChunk::from_raw_unchecked(
            ChunkId::timed(1).unwrap(),
            1,
            FrameRange::new(0, 120).unwrap(),
            vec![beat("beat:a", 0, 60), beat("beat:b", 61, 120)],
            ChunkState::new(),
            ChunkState::new(),
            0,
        );
        assert!(matches!(
            timeline_err(vec![raw], 24),
            TimelineError::BeatGap { .. }
        ));
    }

    #[test]
    fn chunk_id_index_mismatch_duplicates_and_noncontiguous_rejected() {
        // chunk:2 presented at position 1.
        let first_is_two = chunk(
            2,
            0,
            120,
            vec![beat("beat:a", 0, 120)],
            ChunkState::new(),
            ChunkState::new(),
            0,
        );
        assert!(matches!(
            timeline_err(vec![first_is_two], 24),
            TimelineError::ChunkIdIndexMismatch {
                position: 0,
                expected_index: 1,
                actual_index: 2,
                ..
            }
        ));
        // Non-contiguous indexes 1, 3.
        assert!(matches!(
            timeline_err(vec![simple(1, 0, 120, 0), simple(3, 120, 240, 0)], 24),
            TimelineError::ChunkIdIndexMismatch {
                position: 1,
                expected_index: 2,
                actual_index: 3,
                ..
            }
        ));
        // Duplicate chunk:1 twice.
        assert!(matches!(
            timeline_err(vec![simple(1, 0, 120, 0), simple(1, 120, 240, 0)], 24),
            TimelineError::DuplicateChunkId { .. }
        ));
        // Index disagrees with its own chunk id.
        assert!(matches!(
            TimedChunk::new(
                ChunkId::timed(3).unwrap(),
                2,
                FrameRange::new(0, 120).unwrap(),
                vec![beat("beat:a", 0, 120)],
                ChunkState::new(),
                ChunkState::new(),
                0,
            ),
            Err(TimelineError::ChunkIdIndexMismatch { .. })
        ));
    }

    #[test]
    fn chunk_id_parse_is_strict() {
        assert_eq!(ChunkId::parse("chunk:0").unwrap(), ChunkId::setup());
        assert_eq!(ChunkId::parse("chunk:12").unwrap().index(), 12);
        assert_eq!(ChunkId::parse("chunk:2").unwrap().to_string(), "chunk:2");
        for bad in [
            "chunk:",
            "chunk:01",
            "chunk:00",
            "chunk:-1",
            "chunk:a",
            "chunk:1 ",
            " chunk:1",
            "chunk:1\n",
            "chunk:99999999999999999999",
            "Chunk:1",
        ] {
            assert!(
                matches!(
                    ChunkId::parse(bad),
                    Err(TimelineError::InvalidChunkId { .. })
                ),
                "should reject {bad:?}"
            );
        }
        let shown = ChunkId::parse("chunk:1\r\n\x1b[31m")
            .unwrap_err()
            .to_string();
        assert!(!shown.contains('\r') && !shown.contains('\n') && !shown.contains('\x1b'));
    }

    #[test]
    fn last_drop_benchmark_360_frames_accepted() {
        let bead = "balanced above chute at [-0.82, 0.62, 0]";
        let flower = "drooping, petal opening angle 0 deg";
        let c1 = chunk(
            1,
            0,
            120,
            vec![beat("beat:bead-waits", 0, 120)],
            state(&[("bead@3", bead), ("flower@1", flower)]),
            state(&[("bead@3", bead), ("flower@1", flower)]),
            3,
        );
        let c2 = chunk(
            2,
            120,
            360,
            vec![
                beat("beat:bead-roll", 120, 228),
                beat("beat:contact-click", 228, 240),
                beat("beat:flower-bloom", 240, 336),
                beat("beat:final-hold", 336, 360),
            ],
            state(&[("bead@3", bead), ("flower@1", flower)]),
            state(&[
                ("bead@3", "resting in basin at [0.62, -0.56, 0]"),
                ("flower@1", "bloom open, petal opening angle 75 deg, held"),
            ]),
            11,
        );
        let tl = ShortTimeline::new(fps(24), vec![c1, c2]).unwrap();
        assert_eq!(tl.total_frames(), 360);
        assert_eq!(tl.duration_ms(), 15_000);
        assert_eq!(tl.duration_secs(), 15);
        assert_eq!(tl.chunk_count(), 2);
        // ValidatedTimeline alias names the same type.
        let alias: ValidatedTimeline = tl.clone();
        assert_eq!(alias.total_frames(), 360);
    }

    #[test]
    fn entry_exit_continuity_pass_and_mismatch_rejected() {
        let mk = |c2_entry: ChunkState| {
            vec![
                chunk(
                    1,
                    0,
                    120,
                    vec![beat("beat:a", 0, 120)],
                    ChunkState::new(),
                    state(&[("bead@3", "above"), ("flower@1", "drooping")]),
                    0,
                ),
                chunk(
                    2,
                    120,
                    240,
                    vec![beat("beat:b", 120, 240)],
                    c2_entry,
                    ChunkState::new(),
                    0,
                ),
            ]
        };
        // Exact carryover passes.
        let ok = ShortTimeline::new(
            fps(24),
            mk(state(&[("bead@3", "above"), ("flower@1", "drooping")])),
        );
        assert!(ok.is_ok());
        // Changed value rejected.
        assert!(matches!(
            timeline_err(
                mk(state(&[("bead@3", "resting"), ("flower@1", "drooping")])),
                24
            ),
            TimelineError::ContinuityMismatch { key, expected, actual, .. }
                if key == "bead@3"
                    && expected.as_deref() == Some("above")
                    && actual.as_deref() == Some("resting")
        ));
        // Omitted exited key rejected (empty entry after non-empty exit).
        assert!(matches!(
            timeline_err(mk(ChunkState::new()), 24),
            TimelineError::ContinuityMismatch { actual: None, .. }
        ));
        // Control character in a state key rejected at construction.
        assert!(matches!(
            TimedChunk::new(
                ChunkId::timed(1).unwrap(),
                1,
                FrameRange::new(0, 120).unwrap(),
                vec![beat("beat:a", 0, 120)],
                state(&[("bad\nkey", "x")]),
                ChunkState::new(),
                0,
            ),
            Err(TimelineError::InvalidStateKey { .. })
        ));
    }

    #[test]
    fn empty_timeline_zero_fps_and_empty_range_rejected() {
        assert!(matches!(
            ShortTimeline::new(fps(24), vec![]),
            Err(TimelineError::EmptyChunks)
        ));
        assert!(matches!(
            ShortTimeline::new_with_fps(0, vec![simple(1, 0, 120, 0)]),
            Err(TimelineError::InvalidFps { value: 0 })
        ));
        assert!(matches!(
            FrameRange::new(120, 120),
            Err(DomainError::InvalidFrameRange {
                start: 120,
                end: 120
            })
        ));
        assert!(FrameRange::new(121, 120).is_err());
    }

    #[test]
    fn error_display_escapes_control_characters() {
        let err = TimelineError::ContinuityMismatch {
            chunk_index: 2,
            key: "bead@3\r\n".to_string(),
            expected: Some("a\u{1b}".to_string()),
            actual: None,
        };
        let shown = err.to_string();
        assert!(!shown.contains('\r') && !shown.contains('\n') && !shown.contains('\x1b'));
        let dup = TimelineError::DuplicateBeatId {
            beat_id: "beat:x\n".to_string(),
        }
        .to_string();
        assert!(!dup.contains('\n'));
    }
}
