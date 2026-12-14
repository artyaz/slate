//! Fit measured dialogue audio to shot timing and generate timed
//! captions (SLA-76).
//!
//! Synthesized speech arrives with a real measured duration (for
//! example from [`crate::CachingSpeechAdapter`] / the WAV decoder
//! helper [`measured_audio_ms_from_wav`]). [`fit_dialogue_and_subtitles`]
//! measures every line against the frame slot allocated to it inside
//! its beat:
//!
//! * a line that fits is placed at speed ratio `1.0`;
//! * a moderately overlong line is retimed at a bounded speed ratio
//!   (`measured / available`, never above the policy ceiling) — the
//!   full audio and the full text are always preserved, nothing is
//!   truncated;
//! * a severely overlong line is never truncated either: fitting
//!   returns [`DialogueTimingOutcome::NeedsShorterLine`] with an exact
//!   [`LineRewriteRequest`] per offending line so the scriptwriter can
//!   shorten it cleanly.
//!
//! Invariants of an approved plan: speaker order is preserved
//! (`cue[i].end_ms <= cue[i+1].start_ms`, with the policy gap between
//! sequential speakers), every clip and caption ends at or before
//! `edit_duration_ms`, and no clip or caption overlaps a silent beat —
//! assigning speech to a silent beat is rejected with
//! [`DialogueTimingError::SpeechInSilentBeat`], so silent beats always
//! remain silent. Deterministic SRT and WebVTT text are rendered from
//! the approved timings by [`render_srt`] and [`render_webvtt`].

#![forbid(unsafe_code)]

use std::collections::HashSet;
use std::fmt;

/// Default ceiling on the retiming speed ratio (10 % over slot is the
/// SLA-76 reference case; the hard validation bound is `1.25`).
pub const DEFAULT_MAX_SPEEDUP_RATIO: f64 = 1.15;
/// Hard upper bound accepted for `max_speedup_ratio` (inclusive).
pub const MAX_SPEEDUP_RATIO_LIMIT: f64 = 1.25;
/// Default minimum gap in milliseconds between sequential speakers.
pub const DEFAULT_MIN_GAP_BETWEEN_LINES_MS: u64 = 100;
/// Longest accepted edit, in seconds (`edit_total_frames <= fps * 300`).
pub const MAX_EDIT_SECONDS: u32 = 300;

/// Errors returned by [`fit_dialogue_and_subtitles`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DialogueTimingError {
    /// `fps` was zero.
    InvalidFps,
    /// `edit_total_frames` exceeded `fps * 300`.
    EditTooLong { edit_total_frames: u32, fps: u32 },
    /// `edit_total_frames` was zero.
    EmptyEdit,
    /// Beats were empty, had an invalid range, or did not contiguously
    /// cover `[0, edit_total_frames)`.
    NonContiguousBeats,
    /// Two beats shared one `beat_id`.
    DuplicateBeatId { beat_id: String },
    /// A beat had an empty `beat_id`.
    EmptyBeatId,
    /// Two lines shared one `line_id`.
    DuplicateLineId { line_id: String },
    /// A line had an empty `line_id`.
    EmptyLineId,
    /// A line had an empty `speaker_id`.
    EmptySpeakerId { line_id: String },
    /// A line had empty (whitespace-only) text.
    EmptyText { line_id: String },
    /// A line measured zero milliseconds of audio.
    ZeroMeasuredAudio { line_id: String },
    /// A line referenced a beat that does not exist.
    UnknownBeat { line_id: String, beat_id: String },
    /// A line was assigned to a beat marked silent. Silent beats
    /// always remain silent, so this is rejected outright.
    SpeechInSilentBeat { line_id: String, beat_id: String },
    /// The allocated frame range was empty/invalid or fell outside
    /// its beat.
    InvalidAllocatedRange { line_id: String },
    /// Lines were not in strict monotonic speaker order (allocated
    /// ranges overlap or go backwards).
    OutOfOrderLines { line_id: String },
    /// The retiming policy was invalid (speed ratio outside
    /// `(1.0, 1.25]`, or non-finite).
    InvalidPolicy { reason: String },
    /// A WAV byte slice could not be decoded to measure its duration.
    InvalidWav { reason: String },
}

impl fmt::Display for DialogueTimingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidFps => write!(f, "fps must be greater than zero"),
            Self::EditTooLong {
                edit_total_frames,
                fps,
            } => write!(
                f,
                "edit_total_frames {edit_total_frames} exceeds fps*300 for fps {fps}"
            ),
            Self::EmptyEdit => write!(f, "edit_total_frames must be greater than zero"),
            Self::NonContiguousBeats => write!(
                f,
                "beats must contiguously cover [0, edit_total_frames) with no gaps or overlaps"
            ),
            Self::DuplicateBeatId { beat_id } => write!(f, "duplicate beat_id {beat_id:?}"),
            Self::EmptyBeatId => write!(f, "beat_id must not be empty"),
            Self::DuplicateLineId { line_id } => write!(f, "duplicate line_id {line_id:?}"),
            Self::EmptyLineId => write!(f, "line_id must not be empty"),
            Self::EmptySpeakerId { line_id } => {
                write!(f, "line {line_id:?} has an empty speaker_id")
            }
            Self::EmptyText { line_id } => write!(f, "line {line_id:?} has empty text"),
            Self::ZeroMeasuredAudio { line_id } => {
                write!(f, "line {line_id:?} measured zero audio milliseconds")
            }
            Self::UnknownBeat { line_id, beat_id } => {
                write!(f, "line {line_id:?} references unknown beat {beat_id:?}")
            }
            Self::SpeechInSilentBeat { line_id, beat_id } => write!(
                f,
                "line {line_id:?} is assigned to silent beat {beat_id:?}; silent beats must remain silent"
            ),
            Self::InvalidAllocatedRange { line_id } => write!(
                f,
                "line {line_id:?} has an allocated range that is empty or outside its beat"
            ),
            Self::OutOfOrderLines { line_id } => write!(
                f,
                "line {line_id:?} is out of speaker order or overlaps the previous line"
            ),
            Self::InvalidPolicy { reason } => write!(f, "invalid retiming policy: {reason}"),
            Self::InvalidWav { reason } => write!(f, "invalid WAV: {reason}"),
        }
    }
}
impl std::error::Error for DialogueTimingError {}

/// One beat of the edit: a half-open frame range `[start, end)` and
/// whether it is silent action. Beats in a request must contiguously
/// cover `[0, edit_total_frames)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BeatTimingSlot {
    pub beat_id: String,
    pub frame_range: (u32, u32),
    pub silent: bool,
}

impl BeatTimingSlot {
    pub fn new(beat_id: impl Into<String>, frame_range: (u32, u32), silent: bool) -> Self {
        Self {
            beat_id: beat_id.into(),
            frame_range,
            silent,
        }
    }
    /// First frame of the beat.
    pub fn start_frame(&self) -> u32 {
        self.frame_range.0
    }
    /// Exclusive end frame of the beat.
    pub fn end_frame(&self) -> u32 {
        self.frame_range.1
    }
}

/// One dialogue line with its real measured audio duration (for
/// example from the speech adapter or [`measured_audio_ms_from_wav`]).
/// `allocated_range` is a half-open frame range inside its beat.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MeasuredDialogueLine {
    pub line_id: String,
    pub beat_id: String,
    pub speaker_id: String,
    pub text: String,
    pub allocated_range: (u32, u32),
    pub measured_audio_ms: u64,
}

impl MeasuredDialogueLine {
    pub fn new(
        line_id: impl Into<String>,
        beat_id: impl Into<String>,
        speaker_id: impl Into<String>,
        text: impl Into<String>,
        allocated_range: (u32, u32),
        measured_audio_ms: u64,
    ) -> Self {
        Self {
            line_id: line_id.into(),
            beat_id: beat_id.into(),
            speaker_id: speaker_id.into(),
            text: text.into(),
            allocated_range,
            measured_audio_ms,
        }
    }

    /// Build a line whose `measured_audio_ms` is decoded from
    /// `wav_bytes` (mono/stereo 16-bit PCM, via
    /// [`crate::decode_pcm16_wav`]).
    pub fn from_wav(
        line_id: impl Into<String>,
        beat_id: impl Into<String>,
        speaker_id: impl Into<String>,
        text: impl Into<String>,
        allocated_range: (u32, u32),
        wav_bytes: &[u8],
    ) -> Result<Self, DialogueTimingError> {
        Ok(Self {
            measured_audio_ms: measured_audio_ms_from_wav(wav_bytes)?,
            line_id: line_id.into(),
            beat_id: beat_id.into(),
            speaker_id: speaker_id.into(),
            text: text.into(),
            allocated_range,
        })
    }

    /// Word count of the line text (at least one for non-empty text).
    pub fn word_count(&self) -> usize {
        self.text.split_whitespace().count()
    }
}

/// Measure a PCM WAV clip's duration in whole milliseconds:
/// `floor(frames * 1000 / sample_rate_hz)`.
pub fn measured_audio_ms_from_wav(wav_bytes: &[u8]) -> Result<u64, DialogueTimingError> {
    let decoded =
        crate::decode_pcm16_wav(wav_bytes).map_err(|e| DialogueTimingError::InvalidWav {
            reason: e.to_string(),
        })?;
    let rate = u64::from(decoded.sample_rate_hz.max(1));
    Ok(decoded.frames() as u64 * 1000 / rate)
}

/// Bounded retiming policy. `max_speedup_ratio` must lie in
/// `(1.0, 1.25]`; audio is never sped up beyond it and never
/// truncated. `min_gap_between_lines_ms` keeps sequential speakers
/// from overlapping. With `allow_borrow_slack_within_beat`, a line may
/// expand into unused slack inside its own non-silent beat (never
/// into a silent beat, never past the edit end).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RetimingPolicy {
    pub max_speedup_ratio: f64,
    pub min_gap_between_lines_ms: u64,
    pub allow_borrow_slack_within_beat: bool,
}

impl Default for RetimingPolicy {
    fn default() -> Self {
        Self {
            max_speedup_ratio: DEFAULT_MAX_SPEEDUP_RATIO,
            min_gap_between_lines_ms: DEFAULT_MIN_GAP_BETWEEN_LINES_MS,
            allow_borrow_slack_within_beat: false,
        }
    }
}

impl RetimingPolicy {
    /// Validating constructor: the speed ratio must be finite and in
    /// `(1.0, 1.25]`.
    pub fn new(
        max_speedup_ratio: f64,
        min_gap_between_lines_ms: u64,
        allow_borrow_slack_within_beat: bool,
    ) -> Result<Self, DialogueTimingError> {
        let policy = Self {
            max_speedup_ratio,
            min_gap_between_lines_ms,
            allow_borrow_slack_within_beat,
        };
        policy.validate()?;
        Ok(policy)
    }

    fn validate(&self) -> Result<(), DialogueTimingError> {
        if !self.max_speedup_ratio.is_finite()
            || self.max_speedup_ratio <= 1.0
            || self.max_speedup_ratio > MAX_SPEEDUP_RATIO_LIMIT
        {
            return Err(DialogueTimingError::InvalidPolicy {
                reason: format!(
                    "max_speedup_ratio {} outside (1.0, {MAX_SPEEDUP_RATIO_LIMIT}]",
                    self.max_speedup_ratio
                ),
            });
        }
        Ok(())
    }

    /// The speed ratio scaled by 1000 and rounded, for exact integer
    /// comparisons (avoids `1.15 * 1800` float truncation surprises).
    fn ratio_milli(&self) -> u128 {
        (self.max_speedup_ratio * 1000.0).round() as u128
    }
}

/// Everything needed to fit dialogue to shot timing.
#[derive(Clone, Debug, PartialEq)]
pub struct DialogueTimingRequest {
    pub fps: u32,
    pub edit_total_frames: u32,
    pub beats: Vec<BeatTimingSlot>,
    pub lines: Vec<MeasuredDialogueLine>,
    pub policy: RetimingPolicy,
}

impl DialogueTimingRequest {
    pub fn new(
        fps: u32,
        edit_total_frames: u32,
        beats: Vec<BeatTimingSlot>,
        lines: Vec<MeasuredDialogueLine>,
        policy: RetimingPolicy,
    ) -> Self {
        Self {
            fps,
            edit_total_frames,
            beats,
            lines,
            policy,
        }
    }

    /// Exact edit duration: `floor(edit_total_frames * 1000 / fps)`
    /// in `u128` checked arithmetic.
    pub fn edit_duration_ms(&self) -> Option<u64> {
        edit_duration_ms_from_frames(self.edit_total_frames, self.fps)
    }
}

/// Exact edit duration in milliseconds,
/// `floor(edit_total_frames * 1000 / fps)`, using checked `u128`
/// arithmetic. Returns `None` for `fps == 0`.
pub fn edit_duration_ms_from_frames(edit_total_frames: u32, fps: u32) -> Option<u64> {
    if fps == 0 {
        return None;
    }
    let ms = u128::from(edit_total_frames)
        .checked_mul(1000)?
        .checked_div(u128::from(fps))?;
    u64::try_from(ms).ok()
}

/// Exact millisecond offset of a frame: `floor(frame * 1000 / fps)`.
pub fn frame_to_ms(frame: u32, fps: u32) -> u64 {
    if fps == 0 {
        return 0;
    }
    let ms = u128::from(frame) * 1000 / u128::from(fps);
    u64::try_from(ms).unwrap_or(u64::MAX)
}

/// A request to shorten one line. Returned (never a truncation)
/// whenever a line cannot fit even at the maximum bounded speedup.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LineRewriteRequest {
    pub line_id: String,
    pub beat_id: String,
    pub speaker_id: String,
    pub measured_audio_ms: u64,
    /// Longest audio (ms) that fits the slot at the policy ceiling:
    /// `floor(available_ms * max_speedup_ratio)`.
    pub max_fittable_ms: u64,
    /// Suggested word ceiling: `floor(words * max_fittable_ms /
    /// measured_audio_ms)`, at least one.
    pub target_max_words: usize,
}

/// One placed dialogue clip in an approved plan. `text` is the full,
/// untruncated line text; retiming only changes `speed_ratio` and the
/// placed duration (`end_ms - start_ms`).
#[derive(Clone, Debug, PartialEq)]
pub struct DialogueClip {
    pub line_id: String,
    pub beat_id: String,
    pub speaker_id: String,
    pub text: String,
    pub start_ms: u64,
    pub end_ms: u64,
    /// `requested` playback speed: `1.0` when the line fits
    /// naturally, otherwise `measured_audio_ms / available_ms`.
    pub speed_ratio: f64,
    pub measured_audio_ms: u64,
    /// Window (ms) the line was fitted into.
    pub available_ms: u64,
    /// Full frame allocation `(start, end)` from the request.
    pub allocated_range: (u32, u32),
}

impl DialogueClip {
    /// Placed duration in milliseconds.
    pub fn duration_ms(&self) -> u64 {
        self.end_ms.saturating_sub(self.start_ms)
    }
    /// Whether bounded retiming was applied (`speed_ratio > 1.0`).
    pub fn retimed(&self) -> bool {
        self.speed_ratio > 1.0
    }
}

/// Alias matching the audio-cue-sheet vocabulary.
pub type DialogueAudioCue = DialogueClip;

/// One caption cue in the approved timing. `text` is sanitized for
/// subtitle use (newlines and control characters replaced by spaces).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CaptionCue {
    /// 1-based cue index, as written in SRT.
    pub index: usize,
    pub line_id: String,
    pub beat_id: String,
    pub speaker_id: String,
    pub text: String,
    pub start_ms: u64,
    pub end_ms: u64,
}

/// A fully fitted plan: every line placed, in speaker order, with
/// caption cues derived from the same timings. `clips`/`cues` and
/// `captions`/`caption_cues` carry the same vectors under both names.
#[derive(Clone, Debug, PartialEq)]
pub struct ApprovedDialoguePlan {
    pub fps: u32,
    pub edit_total_frames: u32,
    pub edit_duration_ms: u64,
    pub beats: Vec<BeatTimingSlot>,
    pub clips: Vec<DialogueClip>,
    pub cues: Vec<DialogueClip>,
    pub captions: Vec<CaptionCue>,
    pub caption_cues: Vec<CaptionCue>,
}

impl ApprovedDialoguePlan {
    /// Render SRT text from this plan (see [`render_srt`]).
    pub fn render_srt(&self) -> String {
        render_srt(self)
    }
    /// Render WebVTT text from this plan (see [`render_webvtt`]).
    pub fn render_webvtt(&self) -> String {
        render_webvtt(self)
    }
    /// Whether any cue overlaps the given silent beat's frame window.
    pub fn overlaps_silent_beat(&self, beat: &BeatTimingSlot) -> bool {
        if !beat.silent || self.fps == 0 {
            return false;
        }
        let start_ms = frame_to_ms(beat.frame_range.0, self.fps);
        let end_ms = frame_to_ms(beat.frame_range.1, self.fps);
        self.clips
            .iter()
            .any(|c| c.start_ms < end_ms && start_ms < c.end_ms)
            || self
                .caption_cues
                .iter()
                .any(|c| c.start_ms < end_ms && start_ms < c.end_ms)
    }
}

/// Outcome of [`fit_dialogue_and_subtitles`].
#[derive(Clone, Debug, PartialEq)]
pub enum DialogueTimingOutcome {
    /// Every line fit (naturally or by bounded retiming).
    Approved(ApprovedDialoguePlan),
    /// One or more lines are too long even at the maximum bounded
    /// speedup. Nothing was truncated; shorten these lines and retry.
    NeedsShorterLine(Vec<LineRewriteRequest>),
}

impl DialogueTimingOutcome {
    pub fn is_approved(&self) -> bool {
        matches!(self, Self::Approved(_))
    }
    /// The approved plan, when approved.
    pub fn plan(&self) -> Option<&ApprovedDialoguePlan> {
        match self {
            Self::Approved(plan) => Some(plan),
            Self::NeedsShorterLine(_) => None,
        }
    }
    /// The rewrite requests, when a shorter line is needed.
    pub fn rewrites(&self) -> Option<&[LineRewriteRequest]> {
        match self {
            Self::Approved(_) => None,
            Self::NeedsShorterLine(requests) => Some(requests),
        }
    }
}

/// Sanitize caption text: newlines and control characters become a
/// single space (so a caption can never inject a malformed SRT cue
/// break), runs of whitespace collapse, and the result is trimmed.
pub fn sanitize_caption_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut pending_space = false;
    for ch in text.chars() {
        if ch.is_control() || ch.is_whitespace() {
            // Record a separator but emit it lazily (collapses runs
            // and trims the ends).
            if !out.is_empty() {
                pending_space = true;
            }
        } else {
            if pending_space {
                out.push(' ');
                pending_space = false;
            }
            out.push(ch);
        }
    }
    out
}

fn timestamp_ms(ms: u64, separator: char) -> String {
    let hours = ms / 3_600_000;
    let minutes = (ms % 3_600_000) / 60_000;
    let seconds = (ms % 60_000) / 1000;
    let millis = ms % 1000;
    format!("{hours:02}:{minutes:02}:{seconds:02}{separator}{millis:03}")
}

/// Render deterministic SRT text from an approved plan. Cues are
/// 1-based, timestamps use `HH:MM:SS,mmm`, and cue text is sanitized
/// with [`sanitize_caption_text`]. An empty plan renders empty text.
pub fn render_srt(plan: &ApprovedDialoguePlan) -> String {
    let mut out = String::new();
    for cue in &plan.caption_cues {
        out.push_str(&cue.index.to_string());
        out.push('\n');
        out.push_str(&timestamp_ms(cue.start_ms, ','));
        out.push_str(" --> ");
        out.push_str(&timestamp_ms(cue.end_ms, ','));
        out.push('\n');
        out.push_str(&sanitize_caption_text(&cue.text));
        out.push_str("\n\n");
    }
    out
}

/// Render deterministic WebVTT text from an approved plan, starting
/// with the `WEBVTT` header; timestamps use `HH:MM:SS.mmm` and cue
/// text is sanitized with [`sanitize_caption_text`].
pub fn render_webvtt(plan: &ApprovedDialoguePlan) -> String {
    let mut out = String::from("WEBVTT\n\n");
    for cue in &plan.caption_cues {
        out.push_str(&timestamp_ms(cue.start_ms, '.'));
        out.push_str(" --> ");
        out.push_str(&timestamp_ms(cue.end_ms, '.'));
        out.push('\n');
        out.push_str(&sanitize_caption_text(&cue.text));
        out.push_str("\n\n");
    }
    out
}

/// Fit every measured line to its allocated shot timing.
///
/// Validation failures (bad fps, overlong edit, non-contiguous beats,
/// duplicate/empty ids, empty text, invalid policy, speech in a
/// silent beat, allocated ranges outside their beat, or lines out of
/// monotonic speaker order) return [`DialogueTimingError`]. Lines
/// that fit naturally or by bounded retiming produce
/// [`DialogueTimingOutcome::Approved`]; any line too long even at
/// `max_speedup_ratio` produces
/// [`DialogueTimingOutcome::NeedsShorterLine`] with exact rewrite
/// requests — audio and text are never truncated.
pub fn fit_dialogue_and_subtitles(
    request: &DialogueTimingRequest,
) -> Result<DialogueTimingOutcome, DialogueTimingError> {
    let fps = request.fps;
    if fps == 0 {
        return Err(DialogueTimingError::InvalidFps);
    }
    if request.edit_total_frames == 0 {
        return Err(DialogueTimingError::EmptyEdit);
    }
    let max_frames = u128::from(fps) * u128::from(MAX_EDIT_SECONDS);
    if u128::from(request.edit_total_frames) > max_frames {
        return Err(DialogueTimingError::EditTooLong {
            edit_total_frames: request.edit_total_frames,
            fps,
        });
    }
    let edit_duration_ms = edit_duration_ms_from_frames(request.edit_total_frames, fps)
        .ok_or(DialogueTimingError::InvalidFps)?;
    request.policy.validate()?;

    // Beats: non-empty ids, unique, valid ranges, contiguous cover.
    if request.beats.is_empty() {
        return Err(DialogueTimingError::NonContiguousBeats);
    }
    let mut beat_ids: HashSet<&str> = HashSet::new();
    let mut expected_start: u32 = 0;
    for beat in &request.beats {
        if beat.beat_id.trim().is_empty() {
            return Err(DialogueTimingError::EmptyBeatId);
        }
        if !beat_ids.insert(beat.beat_id.as_str()) {
            return Err(DialogueTimingError::DuplicateBeatId {
                beat_id: beat.beat_id.clone(),
            });
        }
        let (start, end) = beat.frame_range;
        if start >= end || start != expected_start {
            return Err(DialogueTimingError::NonContiguousBeats);
        }
        expected_start = end;
    }
    if expected_start != request.edit_total_frames {
        return Err(DialogueTimingError::NonContiguousBeats);
    }
    let beat_by_id: std::collections::HashMap<&str, &BeatTimingSlot> = request
        .beats
        .iter()
        .map(|b| (b.beat_id.as_str(), b))
        .collect();

    // Lines: ids, text, measured audio, beat membership (silent beats
    // reject speech), allocation inside the beat, monotonic order.
    let mut line_ids: HashSet<&str> = HashSet::new();
    let mut prev_allocated_end: Option<u32> = None;
    for line in &request.lines {
        if line.line_id.trim().is_empty() {
            return Err(DialogueTimingError::EmptyLineId);
        }
        if !line_ids.insert(line.line_id.as_str()) {
            return Err(DialogueTimingError::DuplicateLineId {
                line_id: line.line_id.clone(),
            });
        }
        if line.speaker_id.trim().is_empty() {
            return Err(DialogueTimingError::EmptySpeakerId {
                line_id: line.line_id.clone(),
            });
        }
        if line.text.trim().is_empty() {
            return Err(DialogueTimingError::EmptyText {
                line_id: line.line_id.clone(),
            });
        }
        if line.measured_audio_ms == 0 {
            return Err(DialogueTimingError::ZeroMeasuredAudio {
                line_id: line.line_id.clone(),
            });
        }
        let beat = beat_by_id.get(line.beat_id.as_str()).ok_or_else(|| {
            DialogueTimingError::UnknownBeat {
                line_id: line.line_id.clone(),
                beat_id: line.beat_id.clone(),
            }
        })?;
        if beat.silent {
            return Err(DialogueTimingError::SpeechInSilentBeat {
                line_id: line.line_id.clone(),
                beat_id: line.beat_id.clone(),
            });
        }
        let (alloc_start, alloc_end) = line.allocated_range;
        if alloc_start >= alloc_end
            || alloc_start < beat.frame_range.0
            || alloc_end > beat.frame_range.1
        {
            return Err(DialogueTimingError::InvalidAllocatedRange {
                line_id: line.line_id.clone(),
            });
        }
        if let Some(prev_end) = prev_allocated_end {
            if alloc_start < prev_end {
                return Err(DialogueTimingError::OutOfOrderLines {
                    line_id: line.line_id.clone(),
                });
            }
        }
        prev_allocated_end = Some(alloc_end);
    }

    let gap = request.policy.min_gap_between_lines_ms;
    let ratio_milli = request.policy.ratio_milli();
    let mut clips: Vec<DialogueClip> = Vec::with_capacity(request.lines.len());
    let mut rewrites: Vec<LineRewriteRequest> = Vec::new();
    let mut prev_end_ms: Option<u64> = None;

    for (i, line) in request.lines.iter().enumerate() {
        let beat = beat_by_id[line.beat_id.as_str()];
        let alloc_start_ms = frame_to_ms(line.allocated_range.0, fps);
        let alloc_end_ms = frame_to_ms(line.allocated_range.1, fps);

        // Earliest start honours the allocated start and the minimum
        // gap after the previous approved speaker.
        let mut start_ms = alloc_start_ms;
        if let Some(prev_end) = prev_end_ms {
            start_ms = start_ms.max(prev_end.saturating_add(gap));
        }

        // Hard end: the allocated end, optionally expanded into
        // unused slack inside the same beat (never past the next
        // same-beat line's start minus the gap, never past the beat
        // end — hence never into a silent beat — and never past the
        // edit end).
        let mut hard_end_ms = alloc_end_ms;
        if request.policy.allow_borrow_slack_within_beat {
            let beat_end_ms = frame_to_ms(beat.frame_range.1, fps);
            let mut candidate = beat_end_ms;
            if let Some(next) = request.lines.get(i + 1) {
                if next.beat_id == line.beat_id {
                    let next_start_ms = frame_to_ms(next.allocated_range.0, fps);
                    candidate = candidate.min(next_start_ms.saturating_sub(gap));
                }
            }
            hard_end_ms = hard_end_ms.max(candidate);
        }
        hard_end_ms = hard_end_ms.min(edit_duration_ms);

        let available_ms = hard_end_ms.saturating_sub(start_ms);
        let measured = line.measured_audio_ms;

        // Exact integer case split against the bounded ratio:
        // fits iff measured <= available (ratio 1.0), retimes iff
        // measured * 1000 <= available * ratio_milli.
        let fits_naturally = measured <= available_ms;
        let fits_retimed = u128::from(measured) * 1000 <= u128::from(available_ms) * ratio_milli;

        if fits_naturally || fits_retimed {
            let (end_ms, speed_ratio) = if fits_naturally {
                (start_ms + measured, 1.0f64)
            } else {
                // Bounded retiming to exactly the available window;
                // the full audio plays, sped up, never truncated.
                (hard_end_ms, measured as f64 / available_ms.max(1) as f64)
            };
            debug_assert!(end_ms <= edit_duration_ms);
            clips.push(DialogueClip {
                line_id: line.line_id.clone(),
                beat_id: line.beat_id.clone(),
                speaker_id: line.speaker_id.clone(),
                text: line.text.clone(),
                start_ms,
                end_ms,
                speed_ratio,
                measured_audio_ms: measured,
                available_ms,
                allocated_range: line.allocated_range,
            });
            prev_end_ms = Some(end_ms);
        } else {
            // Severely overlong: never truncate. Report the exact
            // fittable ceiling and word target for a clean rewrite.
            let max_fittable_ms =
                u64::try_from(u128::from(available_ms) * ratio_milli / 1000).unwrap_or(u64::MAX);
            let words = u128::try_from(line.word_count()).unwrap_or(u128::MAX);
            let target = if measured == 0 {
                usize::try_from(words).unwrap_or(usize::MAX)
            } else {
                usize::try_from(words * u128::from(max_fittable_ms) / u128::from(measured))
                    .unwrap_or(usize::MAX)
            };
            rewrites.push(LineRewriteRequest {
                line_id: line.line_id.clone(),
                beat_id: line.beat_id.clone(),
                speaker_id: line.speaker_id.clone(),
                measured_audio_ms: measured,
                max_fittable_ms,
                target_max_words: target.max(1),
            });
            // A failed line places no clip and does not push the
            // next speaker.
        }
    }

    if !rewrites.is_empty() {
        return Ok(DialogueTimingOutcome::NeedsShorterLine(rewrites));
    }

    let captions: Vec<CaptionCue> = clips
        .iter()
        .enumerate()
        .map(|(idx, clip)| CaptionCue {
            index: idx + 1,
            line_id: clip.line_id.clone(),
            beat_id: clip.beat_id.clone(),
            speaker_id: clip.speaker_id.clone(),
            text: sanitize_caption_text(&clip.text),
            start_ms: clip.start_ms,
            end_ms: clip.end_ms,
        })
        .collect();

    Ok(DialogueTimingOutcome::Approved(ApprovedDialoguePlan {
        fps,
        edit_total_frames: request.edit_total_frames,
        edit_duration_ms,
        beats: request.beats.clone(),
        cues: clips.clone(),
        caption_cues: captions.clone(),
        clips,
        captions,
    }))
}
