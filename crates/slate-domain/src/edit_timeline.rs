//! Assemble chunk outputs into a versioned edit timeline (SLA-64).
//!
//! Workers deliver chunk outputs in any order. This module sorts them
//! into `chunk:1..=N`, normalizes every local (chunk-relative) frame
//! range to an absolute edit frame, and emits one deterministic
//! [`EditTimeline`]. Two deliveries of the same chunks in different
//! orders therefore produce structurally identical timelines with
//! identical [`EditTimeline::canonical_fingerprint`] values.
//!
//! Invariants enforced before anything is emitted:
//! - exact chunk set `chunk:1..=N` (no `chunk:0`, no duplicates, no
//!   gaps), tiling `[0, total_frames)` with no gaps or overlaps;
//! - `0 < total_frames <= fps * 300` in checked integer arithmetic;
//! - shots inside each chunk contiguously cover the chunk's local
//!   `[0, chunk_duration_frames)` with unique ids edit-wide;
//! - every shot, cue, transition, and audio-track reference resolves
//!   to a declared shot, and every normalized range stays inside
//!   `[0, total_frames)`.

use crate::{ChunkId, ContentHash, Fps, FrameRange, Revision, ShortId, MAX_DURATION_SECS};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

fn escaped(s: &str) -> String {
    s.escape_debug().to_string()
}

/// Why assembly of an edit timeline was rejected.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EditTimelineError {
    EmptyAssembly,
    /// `chunk:0` (untimed setup) was delivered as a timed chunk output.
    SetupInCut {
        chunk_id: ChunkId,
    },
    /// An expected chunk `chunk:1..=N` was not delivered.
    MissingChunk {
        chunk_id: ChunkId,
    },
    DuplicateChunk {
        chunk_id: ChunkId,
    },
    /// A delivered chunk lies outside the expected `chunk:1..=N` set.
    UnexpectedChunk {
        chunk_id: ChunkId,
    },
    ChunkRangeGap {
        chunk_id: ChunkId,
        expected_start: u32,
        actual_start: u32,
    },
    ChunkRangeOverlap {
        chunk_id: ChunkId,
        expected_start: u32,
        actual_start: u32,
    },
    ExceedsMaxDuration {
        total_frames: u64,
        fps: u32,
        max_frames: u64,
    },
    EmptyChunk {
        chunk_id: ChunkId,
    },
    ShotIntervalMismatch {
        chunk_id: ChunkId,
        shot_id: String,
        expected_start: u32,
        actual_start: u32,
    },
    DuplicateShotId {
        shot_id: String,
    },
    DuplicateCueId {
        cue_id: String,
    },
    DuplicateTransitionId {
        transition_id: String,
    },
    DuplicateAudioTrackId {
        track_id: String,
    },
    UnknownShotRef {
        shot_id: String,
    },
    CueExceedsDuration {
        cue_id: String,
        cue_end: u32,
        total_frames: u32,
    },
    TransitionExceedsDuration {
        transition_id: String,
        transition_end: u32,
        total_frames: u32,
    },
    EmptyIdentifier {
        field: &'static str,
    },
    InvalidIdentifier {
        field: &'static str,
        value: String,
    },
    Overflow,
}

impl fmt::Display for EditTimelineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyAssembly => {
                write!(f, "empty edit assembly: expected_chunk_count must be > 0")
            }
            Self::SetupInCut { chunk_id } => write!(
                f,
                "setup {chunk_id} must not appear as a timed chunk output"
            ),
            Self::MissingChunk { chunk_id } => {
                write!(f, "missing chunk output: {chunk_id} was not delivered")
            }
            Self::DuplicateChunk { chunk_id } => {
                write!(f, "duplicate chunk output: {chunk_id} delivered more than once")
            }
            Self::UnexpectedChunk { chunk_id } => write!(
                f,
                "unexpected chunk output: {chunk_id} is outside the expected chunk set"
            ),
            Self::ChunkRangeGap {
                chunk_id,
                expected_start,
                actual_start,
            } => write!(
                f,
                "gap before {chunk_id}: expected start {expected_start}, got {actual_start}"
            ),
            Self::ChunkRangeOverlap {
                chunk_id,
                expected_start,
                actual_start,
            } => write!(
                f,
                "{chunk_id} overlaps the previous chunk: expected start {expected_start}, got {actual_start}"
            ),
            Self::ExceedsMaxDuration {
                total_frames,
                fps,
                max_frames,
            } => write!(
                f,
                "duration {total_frames} frames at {fps} fps exceeds {max_frames} frames (300s)"
            ),
            Self::EmptyChunk { chunk_id } => {
                write!(f, "chunk output {chunk_id} has no shot intervals")
            }
            Self::ShotIntervalMismatch {
                chunk_id,
                shot_id,
                expected_start,
                actual_start,
            } => write!(
                f,
                "shot intervals in {chunk_id} do not cover the chunk: shot {} expected start {expected_start}, got {actual_start}",
                escaped(shot_id)
            ),
            Self::DuplicateShotId { shot_id } => {
                write!(f, "duplicate shot id: {}", escaped(shot_id))
            }
            Self::DuplicateCueId { cue_id } => {
                write!(f, "duplicate voice cue id: {}", escaped(cue_id))
            }
            Self::DuplicateTransitionId { transition_id } => {
                write!(f, "duplicate transition id: {}", escaped(transition_id))
            }
            Self::DuplicateAudioTrackId { track_id } => {
                write!(f, "duplicate audio track id: {}", escaped(track_id))
            }
            Self::UnknownShotRef { shot_id } => {
                write!(f, "unknown shot reference: {}", escaped(shot_id))
            }
            Self::CueExceedsDuration {
                cue_id,
                cue_end,
                total_frames,
            } => write!(
                f,
                "cue {} ends at frame {cue_end}, beyond the assembled duration {total_frames}",
                escaped(cue_id)
            ),
            Self::TransitionExceedsDuration {
                transition_id,
                transition_end,
                total_frames,
            } => write!(
                f,
                "transition {} ends at frame {transition_end}, beyond the assembled duration {total_frames}",
                escaped(transition_id)
            ),
            Self::EmptyIdentifier { field } => write!(f, "empty identifier: {field}"),
            Self::InvalidIdentifier { field, value } => write!(
                f,
                "invalid identifier in {field} (control characters are forbidden): {}",
                escaped(value)
            ),
            Self::Overflow => write!(f, "edit timeline arithmetic overflow"),
        }
    }
}
impl std::error::Error for EditTimelineError {}

fn validate_id(value: &str, field: &'static str) -> Result<(), EditTimelineError> {
    if value.trim().is_empty() {
        return Err(EditTimelineError::EmptyIdentifier { field });
    }
    if value
        .chars()
        .any(|c| c.is_control() || c == '\u{2028}' || c == '\u{2029}')
    {
        return Err(EditTimelineError::InvalidIdentifier {
            field,
            value: value.to_string(),
        });
    }
    Ok(())
}

/// How one shot cut is joined to the next.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TransitionKind {
    Cut,
    Crossfade,
    FadeToBlack,
}

/// One shot interval in chunk-local frames `[0, chunk_duration_frames)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalShotInterval {
    pub shot_id: String,
    pub source_beat_id: String,
    pub local_range: FrameRange,
    pub artifact_ref_id: Option<String>,
}
impl LocalShotInterval {
    pub fn new(
        shot_id: String,
        source_beat_id: String,
        local_range: FrameRange,
        artifact_ref_id: Option<String>,
    ) -> Self {
        Self {
            shot_id,
            source_beat_id,
            local_range,
            artifact_ref_id,
        }
    }
}

/// One transition at a chunk-local frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalTransition {
    pub transition_id: String,
    pub kind: TransitionKind,
    pub local_at_frame: u32,
    pub duration_frames: u32,
    pub from_shot_id: String,
    pub to_shot_id: String,
}
impl LocalTransition {
    pub fn new(
        transition_id: String,
        kind: TransitionKind,
        local_at_frame: u32,
        duration_frames: u32,
        from_shot_id: String,
        to_shot_id: String,
    ) -> Self {
        Self {
            transition_id,
            kind,
            local_at_frame,
            duration_frames,
            from_shot_id,
            to_shot_id,
        }
    }
}

/// One voice cue in chunk-local frames.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalVoiceCue {
    pub cue_id: String,
    pub speaker_id: String,
    pub line_id: String,
    pub source_shot_id: String,
    pub local_range: FrameRange,
    pub audio_artifact_hash: ContentHash,
}
impl LocalVoiceCue {
    pub fn new(
        cue_id: String,
        speaker_id: String,
        line_id: String,
        source_shot_id: String,
        local_range: FrameRange,
        audio_artifact_hash: ContentHash,
    ) -> Self {
        Self {
            cue_id,
            speaker_id,
            line_id,
            source_shot_id,
            local_range,
            audio_artifact_hash,
        }
    }
}

/// Synchronized audio layer a track reference belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AudioLayer {
    Dialogue,
    Narration,
    Sfx,
    Ambience,
    Music,
}

/// One audio track reference in chunk-local frames.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalAudioTrackRef {
    pub track_id: String,
    pub layer: AudioLayer,
    pub target_shot_id: Option<String>,
    pub local_range: FrameRange,
    pub gain_db_tenths: i32,
    pub audio_artifact_hash: ContentHash,
}
impl LocalAudioTrackRef {
    pub fn new(
        track_id: String,
        layer: AudioLayer,
        target_shot_id: Option<String>,
        local_range: FrameRange,
        gain_db_tenths: i32,
        audio_artifact_hash: ContentHash,
    ) -> Self {
        Self {
            track_id,
            layer,
            target_shot_id,
            local_range,
            gain_db_tenths,
            audio_artifact_hash,
        }
    }
}

/// Everything one worker delivered for one timed chunk. Frame ranges
/// inside are chunk-local; `frame_range` is the chunk's absolute span.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChunkOutput {
    pub chunk_id: ChunkId,
    pub frame_range: FrameRange,
    pub shots: Vec<LocalShotInterval>,
    pub transitions: Vec<LocalTransition>,
    pub voice_cues: Vec<LocalVoiceCue>,
    pub audio_tracks: Vec<LocalAudioTrackRef>,
}
impl ChunkOutput {
    pub fn new(
        chunk_id: ChunkId,
        frame_range: FrameRange,
        shots: Vec<LocalShotInterval>,
        transitions: Vec<LocalTransition>,
        voice_cues: Vec<LocalVoiceCue>,
        audio_tracks: Vec<LocalAudioTrackRef>,
    ) -> Self {
        Self {
            chunk_id,
            frame_range,
            shots,
            transitions,
            voice_cues,
            audio_tracks,
        }
    }
    pub fn chunk_duration_frames(&self) -> u32 {
        self.frame_range.len()
    }
}

/// Input to [`assemble_edit_timeline`]. `chunk_outputs` may arrive in
/// any order; assembly is invariant to that order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditAssemblyRequest {
    pub expected_chunk_count: u32,
    pub fps: Fps,
    pub edit_revision: Revision,
    pub short_id: ShortId,
    pub chunk_outputs: Vec<ChunkOutput>,
}

/// A shot on the assembled edit, in absolute frames.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AbsoluteShotInterval {
    pub shot_id: String,
    pub source_chunk_id: ChunkId,
    pub source_beat_id: String,
    pub local_range: FrameRange,
    pub absolute_range: FrameRange,
    pub artifact_ref_id: Option<String>,
}

/// A transition on the assembled edit, at an absolute frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AbsoluteTransition {
    pub transition_id: String,
    pub kind: TransitionKind,
    pub at_frame: u32,
    pub duration_frames: u32,
    pub from_shot_id: String,
    pub to_shot_id: String,
    pub source_chunk_id: ChunkId,
}

/// A voice cue on the assembled edit, in absolute frames.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AbsoluteVoiceCue {
    pub cue_id: String,
    pub speaker_id: String,
    pub line_id: String,
    pub source_chunk_id: ChunkId,
    pub source_shot_id: String,
    pub local_range: FrameRange,
    pub absolute_range: FrameRange,
    pub audio_artifact_hash: ContentHash,
}

/// An audio track reference on the assembled edit, in absolute frames.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AbsoluteAudioTrackRef {
    pub track_id: String,
    pub layer: AudioLayer,
    pub source_chunk_id: ChunkId,
    pub target_shot_id: Option<String>,
    pub absolute_range: FrameRange,
    pub gain_db_tenths: i32,
    pub audio_artifact_hash: ContentHash,
}

/// The assembled, versioned edit: chunk outputs combined into one
/// frame-based timeline with source identifiers preserved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditTimeline {
    pub edit_revision: Revision,
    pub short_id: ShortId,
    pub fps: Fps,
    pub total_frames: u32,
    pub source_chunk_ids: Vec<ChunkId>,
    pub shots: Vec<AbsoluteShotInterval>,
    pub transitions: Vec<AbsoluteTransition>,
    pub voice_cues: Vec<AbsoluteVoiceCue>,
    pub audio_tracks: Vec<AbsoluteAudioTrackRef>,
}

fn kind_name(kind: TransitionKind) -> &'static str {
    match kind {
        TransitionKind::Cut => "cut",
        TransitionKind::Crossfade => "crossfade",
        TransitionKind::FadeToBlack => "fade-to-black",
    }
}

fn layer_name(layer: AudioLayer) -> &'static str {
    match layer {
        AudioLayer::Dialogue => "dialogue",
        AudioLayer::Narration => "narration",
        AudioLayer::Sfx => "sfx",
        AudioLayer::Ambience => "ambience",
        AudioLayer::Music => "music",
    }
}

impl EditTimeline {
    pub fn chunk_count(&self) -> usize {
        self.source_chunk_ids.len()
    }

    pub fn canonical_fingerprint(&self) -> String {
        let mut out = String::new();
        out.push_str("slate.edit-timeline.v1");
        out.push_str(&format!("\nrevision={}", self.edit_revision.value()));
        out.push_str(&format!("\nshort={}", escaped(self.short_id.as_str())));
        out.push_str(&format!("\nfps={}", self.fps.value()));
        out.push_str(&format!("\ntotal_frames={}", self.total_frames));
        for chunk_id in &self.source_chunk_ids {
            out.push_str(&format!("\nchunk={chunk_id}"));
        }
        for shot in &self.shots {
            out.push_str(&format!(
                "\nshot id={} chunk={} beat={} local=[{}, {}) absolute=[{}, {}) artifact={}",
                escaped(&shot.shot_id),
                shot.source_chunk_id,
                escaped(&shot.source_beat_id),
                shot.local_range.start(),
                shot.local_range.end(),
                shot.absolute_range.start(),
                shot.absolute_range.end(),
                shot.artifact_ref_id
                    .as_deref()
                    .map_or_else(|| "-".to_string(), escaped),
            ));
        }
        for transition in &self.transitions {
            out.push_str(&format!(
                "\ntransition id={} kind={} at={} duration={} from={} to={} chunk={}",
                escaped(&transition.transition_id),
                kind_name(transition.kind),
                transition.at_frame,
                transition.duration_frames,
                escaped(&transition.from_shot_id),
                escaped(&transition.to_shot_id),
                transition.source_chunk_id,
            ));
        }
        for cue in &self.voice_cues {
            out.push_str(&format!(
                "\nvoice-cue id={} speaker={} line={} chunk={} shot={} local=[{}, {}) absolute=[{}, {}) hash={}",
                escaped(&cue.cue_id),
                escaped(&cue.speaker_id),
                escaped(&cue.line_id),
                cue.source_chunk_id,
                escaped(&cue.source_shot_id),
                cue.local_range.start(),
                cue.local_range.end(),
                cue.absolute_range.start(),
                cue.absolute_range.end(),
                cue.audio_artifact_hash.as_str(),
            ));
        }
        for track in &self.audio_tracks {
            out.push_str(&format!(
                "\naudio-track id={} layer={} chunk={} target={} absolute=[{}, {}) gain_db_tenths={} hash={}",
                escaped(&track.track_id),
                layer_name(track.layer),
                track.source_chunk_id,
                track
                    .target_shot_id
                    .as_deref()
                    .map_or_else(|| "-".to_string(), escaped),
                track.absolute_range.start(),
                track.absolute_range.end(),
                track.gain_db_tenths,
                track.audio_artifact_hash.as_str(),
            ));
        }
        out
    }

    pub fn fingerprint_hash(&self) -> String {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for byte in self.canonical_fingerprint().bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        format!("{hash:016x}")
    }
}

fn absolute_range(chunk_start: u32, local: FrameRange) -> Result<FrameRange, EditTimelineError> {
    let start = chunk_start
        .checked_add(local.start())
        .ok_or(EditTimelineError::Overflow)?;
    let end = chunk_start
        .checked_add(local.end())
        .ok_or(EditTimelineError::Overflow)?;
    FrameRange::new(start, end).map_err(|_| EditTimelineError::Overflow)
}

/// Sort `chunk_outputs`, normalize local offsets to absolute offsets,
/// and validate the whole edit. See the module docs for the rules.
pub fn assemble_edit_timeline(
    request: &EditAssemblyRequest,
) -> Result<EditTimeline, EditTimelineError> {
    if request.expected_chunk_count == 0 {
        return Err(EditTimelineError::EmptyAssembly);
    }
    let mut by_index: BTreeMap<u32, &ChunkOutput> = BTreeMap::new();
    for output in &request.chunk_outputs {
        if output.chunk_id.is_setup() {
            return Err(EditTimelineError::SetupInCut {
                chunk_id: output.chunk_id,
            });
        }
        if by_index.insert(output.chunk_id.index(), output).is_some() {
            return Err(EditTimelineError::DuplicateChunk {
                chunk_id: output.chunk_id,
            });
        }
    }
    for index in by_index.keys() {
        if *index > request.expected_chunk_count {
            return Err(EditTimelineError::UnexpectedChunk {
                chunk_id: ChunkId::new(*index),
            });
        }
    }
    for expected in 1..=request.expected_chunk_count {
        if !by_index.contains_key(&expected) {
            return Err(EditTimelineError::MissingChunk {
                chunk_id: ChunkId::new(expected),
            });
        }
    }
    let chunks: Vec<&ChunkOutput> = by_index.into_values().collect();

    let mut expected_start: u32 = 0;
    for chunk in &chunks {
        let actual_start = chunk.frame_range.start();
        if actual_start > expected_start {
            return Err(EditTimelineError::ChunkRangeGap {
                chunk_id: chunk.chunk_id,
                expected_start,
                actual_start,
            });
        }
        if actual_start < expected_start {
            return Err(EditTimelineError::ChunkRangeOverlap {
                chunk_id: chunk.chunk_id,
                expected_start,
                actual_start,
            });
        }
        expected_start = chunk.frame_range.end();
    }
    let total_frames = expected_start;
    let max_frames = u64::from(request.fps.value())
        .checked_mul(u64::from(MAX_DURATION_SECS))
        .ok_or(EditTimelineError::Overflow)?;
    if total_frames == 0 {
        return Err(EditTimelineError::EmptyAssembly);
    }
    if u64::from(total_frames) > max_frames {
        return Err(EditTimelineError::ExceedsMaxDuration {
            total_frames: u64::from(total_frames),
            fps: request.fps.value(),
            max_frames,
        });
    }

    assemble_sorted_chunks(request, &chunks, total_frames)
}

fn assemble_sorted_chunks(
    request: &EditAssemblyRequest,
    chunks: &[&ChunkOutput],
    total_frames: u32,
) -> Result<EditTimeline, EditTimelineError> {
    let mut shot_ids: BTreeSet<String> = BTreeSet::new();
    let mut shots: Vec<AbsoluteShotInterval> = Vec::new();
    for chunk in chunks {
        if chunk.shots.is_empty() {
            return Err(EditTimelineError::EmptyChunk {
                chunk_id: chunk.chunk_id,
            });
        }
        for shot in &chunk.shots {
            validate_id(&shot.shot_id, "shot_id")?;
            validate_id(&shot.source_beat_id, "source_beat_id")?;
            if let Some(artifact_ref_id) = &shot.artifact_ref_id {
                validate_id(artifact_ref_id, "artifact_ref_id")?;
            }
            if !shot_ids.insert(shot.shot_id.clone()) {
                return Err(EditTimelineError::DuplicateShotId {
                    shot_id: shot.shot_id.clone(),
                });
            }
        }
        let mut local_shots: Vec<&LocalShotInterval> = chunk.shots.iter().collect();
        local_shots.sort_by(|a, b| {
            (a.local_range.start(), a.local_range.end(), &a.shot_id).cmp(&(
                b.local_range.start(),
                b.local_range.end(),
                &b.shot_id,
            ))
        });
        let duration = chunk.chunk_duration_frames();
        let mut cursor: u32 = 0;
        for shot in &local_shots {
            if shot.local_range.start() != cursor {
                return Err(EditTimelineError::ShotIntervalMismatch {
                    chunk_id: chunk.chunk_id,
                    shot_id: shot.shot_id.clone(),
                    expected_start: cursor,
                    actual_start: shot.local_range.start(),
                });
            }
            cursor = shot.local_range.end();
        }
        if cursor != duration {
            let last = local_shots[local_shots.len() - 1];
            return Err(EditTimelineError::ShotIntervalMismatch {
                chunk_id: chunk.chunk_id,
                shot_id: last.shot_id.clone(),
                expected_start: duration,
                actual_start: cursor,
            });
        }
        for shot in local_shots {
            shots.push(AbsoluteShotInterval {
                shot_id: shot.shot_id.clone(),
                source_chunk_id: chunk.chunk_id,
                source_beat_id: shot.source_beat_id.clone(),
                local_range: shot.local_range,
                absolute_range: absolute_range(chunk.frame_range.start(), shot.local_range)?,
                artifact_ref_id: shot.artifact_ref_id.clone(),
            });
        }
    }

    let mut transitions: Vec<AbsoluteTransition> = Vec::new();
    let mut transition_ids: BTreeSet<String> = BTreeSet::new();
    let mut voice_cues: Vec<AbsoluteVoiceCue> = Vec::new();
    let mut cue_ids: BTreeSet<String> = BTreeSet::new();
    let mut audio_tracks: Vec<AbsoluteAudioTrackRef> = Vec::new();
    let mut track_ids: BTreeSet<String> = BTreeSet::new();

    for chunk in chunks {
        let chunk_start = chunk.frame_range.start();
        let duration = chunk.chunk_duration_frames();

        for transition in &chunk.transitions {
            validate_id(&transition.transition_id, "transition_id")?;
            validate_id(&transition.from_shot_id, "from_shot_id")?;
            validate_id(&transition.to_shot_id, "to_shot_id")?;
            if !transition_ids.insert(transition.transition_id.clone()) {
                return Err(EditTimelineError::DuplicateTransitionId {
                    transition_id: transition.transition_id.clone(),
                });
            }
            if !shot_ids.contains(&transition.from_shot_id) {
                return Err(EditTimelineError::UnknownShotRef {
                    shot_id: transition.from_shot_id.clone(),
                });
            }
            if !shot_ids.contains(&transition.to_shot_id) {
                return Err(EditTimelineError::UnknownShotRef {
                    shot_id: transition.to_shot_id.clone(),
                });
            }
            let at_frame = chunk_start
                .checked_add(transition.local_at_frame)
                .ok_or(EditTimelineError::Overflow)?;
            let transition_end = at_frame
                .checked_add(transition.duration_frames)
                .ok_or(EditTimelineError::Overflow)?;
            if transition_end > total_frames {
                return Err(EditTimelineError::TransitionExceedsDuration {
                    transition_id: transition.transition_id.clone(),
                    transition_end,
                    total_frames,
                });
            }
            transitions.push(AbsoluteTransition {
                transition_id: transition.transition_id.clone(),
                kind: transition.kind,
                at_frame,
                duration_frames: transition.duration_frames,
                from_shot_id: transition.from_shot_id.clone(),
                to_shot_id: transition.to_shot_id.clone(),
                source_chunk_id: chunk.chunk_id,
            });
        }

        for cue in &chunk.voice_cues {
            validate_id(&cue.cue_id, "cue_id")?;
            validate_id(&cue.speaker_id, "speaker_id")?;
            validate_id(&cue.line_id, "line_id")?;
            validate_id(&cue.source_shot_id, "source_shot_id")?;
            if !cue_ids.insert(cue.cue_id.clone()) {
                return Err(EditTimelineError::DuplicateCueId {
                    cue_id: cue.cue_id.clone(),
                });
            }
            if !shot_ids.contains(&cue.source_shot_id) {
                return Err(EditTimelineError::UnknownShotRef {
                    shot_id: cue.source_shot_id.clone(),
                });
            }
            let absolute_end = chunk_start
                .checked_add(cue.local_range.end())
                .ok_or(EditTimelineError::Overflow)?;
            if cue.local_range.end() > duration || absolute_end > total_frames {
                return Err(EditTimelineError::CueExceedsDuration {
                    cue_id: cue.cue_id.clone(),
                    cue_end: absolute_end,
                    total_frames,
                });
            }
            voice_cues.push(AbsoluteVoiceCue {
                cue_id: cue.cue_id.clone(),
                speaker_id: cue.speaker_id.clone(),
                line_id: cue.line_id.clone(),
                source_chunk_id: chunk.chunk_id,
                source_shot_id: cue.source_shot_id.clone(),
                local_range: cue.local_range,
                absolute_range: absolute_range(chunk_start, cue.local_range)?,
                audio_artifact_hash: cue.audio_artifact_hash.clone(),
            });
        }

        for track in &chunk.audio_tracks {
            validate_id(&track.track_id, "track_id")?;
            if let Some(target) = &track.target_shot_id {
                validate_id(target, "target_shot_id")?;
                if !shot_ids.contains(target) {
                    return Err(EditTimelineError::UnknownShotRef {
                        shot_id: target.clone(),
                    });
                }
            }
            if !track_ids.insert(track.track_id.clone()) {
                return Err(EditTimelineError::DuplicateAudioTrackId {
                    track_id: track.track_id.clone(),
                });
            }
            let absolute_end = chunk_start
                .checked_add(track.local_range.end())
                .ok_or(EditTimelineError::Overflow)?;
            if track.local_range.end() > duration || absolute_end > total_frames {
                return Err(EditTimelineError::CueExceedsDuration {
                    cue_id: track.track_id.clone(),
                    cue_end: absolute_end,
                    total_frames,
                });
            }
            audio_tracks.push(AbsoluteAudioTrackRef {
                track_id: track.track_id.clone(),
                layer: track.layer,
                source_chunk_id: chunk.chunk_id,
                target_shot_id: track.target_shot_id.clone(),
                absolute_range: absolute_range(chunk_start, track.local_range)?,
                gain_db_tenths: track.gain_db_tenths,
                audio_artifact_hash: track.audio_artifact_hash.clone(),
            });
        }
    }

    shots.sort_by(|a, b| {
        (a.absolute_range.start(), a.absolute_range.end(), &a.shot_id).cmp(&(
            b.absolute_range.start(),
            b.absolute_range.end(),
            &b.shot_id,
        ))
    });
    transitions.sort_by(|a, b| {
        (
            a.at_frame,
            a.at_frame.saturating_add(a.duration_frames),
            &a.transition_id,
        )
            .cmp(&(
                b.at_frame,
                b.at_frame.saturating_add(b.duration_frames),
                &b.transition_id,
            ))
    });
    voice_cues.sort_by(|a, b| {
        (a.absolute_range.start(), a.absolute_range.end(), &a.cue_id).cmp(&(
            b.absolute_range.start(),
            b.absolute_range.end(),
            &b.cue_id,
        ))
    });
    audio_tracks.sort_by(|a, b| {
        (
            a.absolute_range.start(),
            a.absolute_range.end(),
            &a.track_id,
        )
            .cmp(&(
                b.absolute_range.start(),
                b.absolute_range.end(),
                &b.track_id,
            ))
    });

    Ok(EditTimeline {
        edit_revision: request.edit_revision,
        short_id: request.short_id.clone(),
        fps: request.fps,
        total_frames,
        source_chunk_ids: chunks.iter().map(|chunk| chunk.chunk_id).collect(),
        shots,
        transitions,
        voice_cues,
        audio_tracks,
    })
}
