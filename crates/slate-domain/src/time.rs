//! Integer frame time: `[start, end)` ranges, fps, and the 300-second cap.

use crate::{BeatId, DomainError, SpeakerId};
use std::collections::HashSet;

/// Maximum short duration in seconds (inclusive boundary).
pub const MAX_DURATION_SECS: u32 = 300;

/// Half-open frame interval `[start, end)`. Last displayed frame is `end - 1`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FrameRange {
    start: u32,
    end: u32,
}
impl FrameRange {
    pub fn new(start: u32, end: u32) -> Result<Self, DomainError> {
        if start >= end {
            return Err(DomainError::InvalidFrameRange { start, end });
        }
        Ok(Self { start, end })
    }
    pub fn start(&self) -> u32 {
        self.start
    }
    pub fn end(&self) -> u32 {
        self.end
    }
    pub fn len(&self) -> u32 {
        self.end.saturating_sub(self.start)
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    pub fn contains(&self, frame: u32) -> bool {
        frame >= self.start && frame < self.end
    }
}

/// Frames per second. `new` is the only constructor, so `value > 0` holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Fps(u32);
impl Fps {
    pub fn new(value: u32) -> Result<Self, DomainError> {
        if value == 0 {
            return Err(DomainError::InvalidFps { value });
        }
        Ok(Self(value))
    }
    pub fn value(&self) -> u32 {
        self.0
    }
    /// Maximum frame count allowed at this fps: `fps * 300`.
    pub fn max_frames(&self) -> u64 {
        u64::from(self.0) * u64::from(MAX_DURATION_SECS)
    }
}

/// Duration rule: `0 < frames <= fps * 300`. At 24 fps, 7,200 passes, 7,201 fails.
pub fn validate_duration(frame_count: u32, fps: Fps) -> Result<(), DomainError> {
    if frame_count == 0 {
        return Err(DomainError::EmptyCut);
    }
    if u64::from(frame_count) > fps.max_frames() {
        return Err(DomainError::DurationExceeded {
            frames: frame_count,
            fps: fps.value(),
            max_frames: fps.max_frames(),
        });
    }
    Ok(())
}

/// Alias kept for call-site readability.
pub fn validate_frame_count_duration(frame_count: u32, fps: Fps) -> Result<(), DomainError> {
    validate_duration(frame_count, fps)
}

/// Exact contiguous coverage of `[0, total)` by `ranges`: sorted tiling with
/// no gaps, no overlaps, and no empty input. Returns the total frame count.
pub fn assert_full_coverage(ranges: &[FrameRange]) -> Result<u32, DomainError> {
    if ranges.is_empty() {
        return Err(DomainError::EmptyCut);
    }
    let mut sorted: Vec<FrameRange> = ranges.to_vec();
    sorted.sort_by_key(|r| (r.start(), r.end()));
    let mut cursor: u32 = 0;
    for range in &sorted {
        if range.start() > cursor {
            return Err(DomainError::Gap {
                expected_start: cursor,
                actual_start: range.start(),
            });
        }
        if range.start() < cursor {
            return Err(DomainError::Overlap {
                cursor,
                range_start: range.start(),
            });
        }
        cursor = range.end();
    }
    Ok(cursor)
}

/// Alias: exact contiguous coverage check.
pub fn validate_contiguous_coverage(ranges: &[FrameRange]) -> Result<u32, DomainError> {
    assert_full_coverage(ranges)
}

/// One timed beat on the edit timeline.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Beat {
    pub id: BeatId,
    pub range: FrameRange,
    pub speaker: Option<SpeakerId>,
}
impl Beat {
    pub fn new(id: BeatId, range: FrameRange, speaker: Option<SpeakerId>) -> Self {
        Self { id, range, speaker }
    }
}

/// Validate a beat list: unique beat IDs, exact contiguous coverage from 0,
/// duration within the limit, and every attributed speaker known.
pub fn validate_beats(
    beats: &[Beat],
    known_speakers: &[SpeakerId],
    fps: Fps,
) -> Result<(), DomainError> {
    if beats.is_empty() {
        return Err(DomainError::EmptyCut);
    }
    let mut seen: HashSet<&BeatId> = HashSet::new();
    for beat in beats {
        if !seen.insert(&beat.id) {
            return Err(DomainError::DuplicateBeatId {
                beat_id: beat.id.as_str().to_string(),
            });
        }
        if let Some(speaker) = &beat.speaker {
            if !known_speakers.contains(speaker) {
                return Err(DomainError::UnknownSpeaker {
                    speaker_id: speaker.as_str().to_string(),
                });
            }
        }
    }
    let ranges: Vec<FrameRange> = beats.iter().map(|b| b.range).collect();
    let total = assert_full_coverage(&ranges)?;
    validate_duration(total, fps)
}

/// Chunk 0 is untimed setup: zero frames, zero speech, zero captions in the edit.
pub fn validate_untimed_chunk0(
    frame_count: u32,
    has_speech: bool,
    has_captions: bool,
) -> Result<(), DomainError> {
    if frame_count != 0 || has_speech || has_captions {
        return Err(DomainError::Chunk0HasScreenTime {
            frame_count,
            has_speech,
            has_captions,
        });
    }
    Ok(())
}

/// Guard form: attempting to assign any screen time to Chunk 0 is rejected.
pub fn validate_chunk0_has_no_screen_time(
    range: Option<FrameRange>,
    has_speech: bool,
    has_captions: bool,
) -> Result<(), DomainError> {
    let frames = range.map_or(0, |r| r.len());
    validate_untimed_chunk0(frames, has_speech, has_captions)
}
