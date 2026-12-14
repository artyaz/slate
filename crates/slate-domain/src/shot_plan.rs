//! Storyboard and shot planning for approved scripts (SLA-88).
//!
//! An approved multi-chunk script ([`ApprovedScript`]) is anchored to a
//! validated [`ShortTimeline`] (`chunk:1..=N`, never `chunk:0`) and a
//! [`PinnedEntityCatalog`] of resolved locations, cast, props, assets and
//! speakers. A [`ShotPlanRole`] turns that script into a [`ShotPlan`]:
//! one or more [`PlannedShot`]s per timed chunk, each naming its framing,
//! camera motion, location, resolved assets, the visible actions it
//! covers, the line cues timed inside it, and the exact half-open local
//! frame range it occupies. [`validate_and_compile_shot_plan`] then
//! checks every invariant fail-closed and compiles the plan into a
//! verified [`EditTimeline`] via [`crate::assemble_edit_timeline`].
//!
//! Invariants enforced before anything is emitted:
//! - every timed chunk `chunk:1..=N` is covered exactly once, with shots
//!   tiling `[0, chunk.frame_count)` with zero gaps and zero overlaps;
//! - `0 < total_frames <= fps * 300` in checked integer arithmetic;
//! - camera direction survives cuts: inside one continuity group at one
//!   location, adjacent shots never flip `camera_side`, reverse
//!   `screen_direction` between opposite non-stationary directions, or
//!   swing `axis_heading_deg` by more than 90 degrees across the axis
//!   (a location change or a stationary neutral shot resets the rule);
//! - every declared [`ScriptAction`] is covered by at least one visible
//!   shot in its chunk and beat whose location matches and whose
//!   `asset_ids` include every required asset and actor;
//! - every location, asset, actor and speaker reference resolves in the
//!   [`PinnedEntityCatalog`];
//! - every script line cue is preserved exactly once, inside the bounds
//!   of the shot and chunk that carry it, with no orphan cues.

use crate::{
    assemble_edit_timeline, ChunkId, ChunkOutput, ContentHash, EditAssemblyRequest,
    EditTimelineError, Fps, FrameRange, LocalShotInterval, LocalTransition, LocalVoiceCue,
    Revision, ShortId, ShortTimeline, TimelineError, TransitionKind, MAX_DURATION_SECS,
};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

fn escaped(s: &str) -> String {
    s.escape_debug().to_string()
}

fn validate_id(value: &str, field: &'static str) -> Result<(), ShotPlanError> {
    if value.trim().is_empty() {
        return Err(ShotPlanError::EmptyIdentifier { field });
    }
    if value
        .chars()
        .any(|c| c.is_control() || c == '\u{2028}' || c == '\u{2029}')
    {
        return Err(ShotPlanError::InvalidIdentifier {
            field,
            value: value.to_string(),
        });
    }
    Ok(())
}

fn validate_text(value: &str, field: &'static str) -> Result<(), ShotPlanError> {
    if value.trim().is_empty() {
        return Err(ShotPlanError::EmptyIdentifier { field });
    }
    if value
        .chars()
        .any(|c| c.is_control() || c == '\u{2028}' || c == '\u{2029}')
    {
        return Err(ShotPlanError::InvalidIdentifier {
            field,
            value: value.to_string(),
        });
    }
    Ok(())
}

/// Direction of travel across the screen within a shot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ScreenDirection {
    LeftToRight,
    RightToLeft,
    Stationary,
}
impl ScreenDirection {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::LeftToRight => "left-to-right",
            Self::RightToLeft => "right-to-left",
            Self::Stationary => "stationary",
        }
    }
    /// True when both directions are non-stationary and opposite.
    pub fn is_opposite_to(self, other: Self) -> bool {
        matches!(
            (self, other),
            (Self::LeftToRight, Self::RightToLeft) | (Self::RightToLeft, Self::LeftToRight)
        )
    }
    pub fn is_stationary(self) -> bool {
        matches!(self, Self::Stationary)
    }
}
impl fmt::Display for ScreenDirection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Which side of the action axis the camera sits on (180-degree rule).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CameraSide {
    Left,
    Right,
}
impl CameraSide {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
        }
    }
}
impl fmt::Display for CameraSide {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Normalized angular difference between two headings, in `[0, 180]`.
fn angular_difference_deg(a: f64, b: f64) -> f64 {
    let mut diff = (a - b).abs() % 360.0;
    if diff > 180.0 {
        diff = 360.0 - diff;
    }
    diff
}

/// The picture-wide camera-direction rule every shot must obey.
/// `axis_heading_deg` must be finite and inside `[-180, 180]`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CameraDirectionPolicy {
    pub camera_side: CameraSide,
    pub screen_direction: ScreenDirection,
    pub axis_heading_deg: f64,
    pub enforce_180_degree_rule: bool,
}
impl CameraDirectionPolicy {
    /// Validating constructor: the axis heading must be finite and
    /// inside `[-180, 180]`.
    pub fn new(
        camera_side: CameraSide,
        screen_direction: ScreenDirection,
        axis_heading_deg: f64,
        enforce_180_degree_rule: bool,
    ) -> Result<Self, ShotPlanError> {
        let policy = Self {
            camera_side,
            screen_direction,
            axis_heading_deg,
            enforce_180_degree_rule,
        };
        policy.validate()?;
        Ok(policy)
    }
    pub fn validate(&self) -> Result<(), ShotPlanError> {
        if !self.axis_heading_deg.is_finite() {
            return Err(ShotPlanError::NonFiniteValue {
                shot_id: String::new(),
                field: "axis_heading_deg",
            });
        }
        if !(-180.0..=180.0).contains(&self.axis_heading_deg) {
            return Err(ShotPlanError::InvalidCameraParameter {
                shot_id: String::new(),
                field: "axis_heading_deg",
            });
        }
        Ok(())
    }
}
impl Default for CameraDirectionPolicy {
    fn default() -> Self {
        Self {
            camera_side: CameraSide::Left,
            screen_direction: ScreenDirection::LeftToRight,
            axis_heading_deg: 0.0,
            enforce_180_degree_rule: true,
        }
    }
}

/// Resolved entities pinned by Chunk 0 / the project directory. Every
/// location, asset, actor and speaker a script or plan names must
/// resolve here. An actor (cast member) also counts as a resolvable
/// prop-free asset reference for action coverage, and a cast member
/// also counts as a resolvable speaker.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PinnedEntityCatalog {
    pub location_ids: BTreeSet<String>,
    pub cast_ids: BTreeSet<String>,
    pub prop_ids: BTreeSet<String>,
    pub asset_ids: BTreeSet<String>,
    pub speaker_ids: BTreeSet<String>,
}
impl PinnedEntityCatalog {
    /// Validating constructor from explicit id lists.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        location_ids: Vec<String>,
        cast_ids: Vec<String>,
        prop_ids: Vec<String>,
        asset_ids: Vec<String>,
        speaker_ids: Vec<String>,
    ) -> Result<Self, ShotPlanError> {
        let build =
            |ids: Vec<String>, field: &'static str| -> Result<BTreeSet<String>, ShotPlanError> {
                let mut set = BTreeSet::new();
                for id in ids {
                    validate_id(&id, field)?;
                    if !set.insert(id.clone()) {
                        return Err(ShotPlanError::DuplicateReference {
                            shot_id: String::new(),
                            reference: id,
                        });
                    }
                }
                Ok(set)
            };
        Ok(Self {
            location_ids: build(location_ids, "location_id")?,
            cast_ids: build(cast_ids, "cast_id")?,
            prop_ids: build(prop_ids, "prop_id")?,
            asset_ids: build(asset_ids, "asset_id")?,
            speaker_ids: build(speaker_ids, "speaker_id")?,
        })
    }
    pub fn validate(&self) -> Result<(), ShotPlanError> {
        for (set, field) in [
            (&self.location_ids, "location_id"),
            (&self.cast_ids, "cast_id"),
            (&self.prop_ids, "prop_id"),
            (&self.asset_ids, "asset_id"),
            (&self.speaker_ids, "speaker_id"),
        ] {
            for id in set {
                validate_id(id, field)?;
            }
        }
        Ok(())
    }
    pub fn has_location(&self, id: &str) -> bool {
        self.location_ids.contains(id)
    }
    pub fn has_cast_member(&self, id: &str) -> bool {
        self.cast_ids.contains(id)
    }
    pub fn has_speaker(&self, id: &str) -> bool {
        self.speaker_ids.contains(id) || self.cast_ids.contains(id)
    }
    /// Props and assets share one resolvable asset namespace.
    pub fn has_asset(&self, id: &str) -> bool {
        self.asset_ids.contains(id) || self.prop_ids.contains(id)
    }
    /// Smallest resolvable asset id, for deterministic planner fallback.
    pub fn smallest_asset_id(&self) -> Option<&String> {
        self.asset_ids.iter().chain(self.prop_ids.iter()).min()
    }
}

/// One visible action an approved script demands on screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScriptAction {
    pub action_id: String,
    pub description: String,
    pub required_assets: Vec<String>,
    pub required_actors: Vec<String>,
    pub expected_screen_direction: ScreenDirection,
}
impl ScriptAction {
    pub fn new(
        action_id: String,
        description: String,
        required_assets: Vec<String>,
        required_actors: Vec<String>,
        expected_screen_direction: ScreenDirection,
    ) -> Self {
        Self {
            action_id,
            description,
            required_assets,
            required_actors,
            expected_screen_direction,
        }
    }
}

/// One dialogue or narration line inside a chunk. `local_range` is
/// chunk-local: `[start, end)` inside `[0, chunk.frame_count)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScriptLineCue {
    pub cue_id: String,
    pub speaker_id: String,
    pub text: String,
    pub local_range: FrameRange,
}
impl ScriptLineCue {
    pub fn new(cue_id: String, speaker_id: String, text: String, local_range: FrameRange) -> Self {
        Self {
            cue_id,
            speaker_id,
            text,
            local_range,
        }
    }
}

/// One approved beat: an absolute [`FrameRange`] slice of its chunk,
/// with the actions that must be visible and the lines spoken in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApprovedBeatScript {
    pub beat_id: String,
    pub chunk_id: ChunkId,
    pub location_id: String,
    pub frame_range: FrameRange,
    pub actions: Vec<ScriptAction>,
    pub line_cues: Vec<ScriptLineCue>,
}
impl ApprovedBeatScript {
    pub fn new(
        beat_id: String,
        chunk_id: ChunkId,
        location_id: String,
        frame_range: FrameRange,
        actions: Vec<ScriptAction>,
        line_cues: Vec<ScriptLineCue>,
    ) -> Self {
        Self {
            beat_id,
            chunk_id,
            location_id,
            frame_range,
            actions,
            line_cues,
        }
    }
    /// Chunk-local span of this beat inside `chunk_range`.
    pub fn local_frame_count(&self) -> u32 {
        self.frame_range.len()
    }
}

/// One timed chunk of an approved script: beats tiling the chunk's
/// absolute frame range exactly.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApprovedChunkScript {
    pub chunk_id: ChunkId,
    pub frame_range: FrameRange,
    pub beats: Vec<ApprovedBeatScript>,
}
impl ApprovedChunkScript {
    pub fn new(chunk_id: ChunkId, frame_range: FrameRange, beats: Vec<ApprovedBeatScript>) -> Self {
        Self {
            chunk_id,
            frame_range,
            beats,
        }
    }
    pub fn frame_count(&self) -> u32 {
        self.frame_range.len()
    }
}

/// An approved multi-chunk script anchored to a validated
/// [`ShortTimeline`]. Chunk order in `chunks` is irrelevant: every
/// consumer sorts by chunk index first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApprovedScript {
    pub short_id: ShortId,
    pub timeline: ShortTimeline,
    pub chunks: Vec<ApprovedChunkScript>,
}
impl ApprovedScript {
    /// Validating constructor: script chunks must match the timeline's
    /// timed chunks exactly (`chunk:1..=N`, same absolute ranges).
    pub fn new(
        short_id: ShortId,
        timeline: ShortTimeline,
        chunks: Vec<ApprovedChunkScript>,
    ) -> Result<Self, ShotPlanError> {
        let script = Self {
            short_id,
            timeline,
            chunks,
        };
        script.validate_structure()?;
        Ok(script)
    }
    /// Build (and validate) the anchoring timeline from the script
    /// chunks themselves: one beat segment per approved beat, in chunk
    /// order, with empty entry/exit state carryover.
    pub fn from_chunks(
        short_id: ShortId,
        fps: Fps,
        chunks: Vec<ApprovedChunkScript>,
    ) -> Result<Self, ShotPlanError> {
        let mut sorted = chunks.clone();
        sorted.sort_by_key(|c| c.chunk_id.index());
        let mut timed = Vec::new();
        for chunk in &sorted {
            if chunk.chunk_id.is_setup() {
                return Err(ShotPlanError::SetupInCut {
                    chunk_id: chunk.chunk_id,
                });
            }
            if chunk.beats.is_empty() {
                return Err(ShotPlanError::EmptyChunkBeats {
                    chunk_id: chunk.chunk_id,
                });
            }
            let beats = chunk
                .beats
                .iter()
                .map(|b| {
                    Ok(crate::BeatSegment::new(
                        crate::BeatId::new(b.beat_id.clone()).map_err(|_| {
                            ShotPlanError::InvalidIdentifier {
                                field: "beat_id",
                                value: b.beat_id.clone(),
                            }
                        })?,
                        b.frame_range,
                    ))
                })
                .collect::<Result<Vec<_>, ShotPlanError>>()?;
            let entry = std::collections::BTreeMap::new();
            timed.push(
                crate::TimedChunk::new(
                    chunk.chunk_id,
                    chunk.chunk_id.index(),
                    chunk.frame_range,
                    beats,
                    entry.clone(),
                    entry,
                    0,
                )
                .map_err(ShotPlanError::Timeline)?,
            );
        }
        let timeline = ShortTimeline::new(fps, timed).map_err(|e| match e {
            TimelineError::ExceedsMaxDuration {
                total_frames,
                fps: f,
                max_frames,
            } => ShotPlanError::DurationExceeded {
                total_frames,
                fps: f,
                max_frames,
            },
            other => ShotPlanError::Timeline(other),
        })?;
        Self::new(short_id, timeline, chunks)
    }
    /// Structural validation only (no catalog): chunk set, beat tiling,
    /// id uniqueness, cue bounds.
    pub fn validate_structure(&self) -> Result<(), ShotPlanError> {
        self.validate_script(None)
    }
    /// Full script validation, optionally against a catalog.
    pub fn validate(&self) -> Result<(), ShotPlanError> {
        self.validate_script(None)
    }
    fn validate_script(&self, catalog: Option<&PinnedEntityCatalog>) -> Result<(), ShotPlanError> {
        validate_id(self.short_id.as_str(), "short_id")?;
        if self.chunks.is_empty() {
            return Err(ShotPlanError::EmptyScript);
        }
        for chunk in &self.chunks {
            if chunk.chunk_id.is_setup() {
                return Err(ShotPlanError::SetupInCut {
                    chunk_id: chunk.chunk_id,
                });
            }
        }
        let mut by_index: BTreeMap<u32, &ApprovedChunkScript> = BTreeMap::new();
        for chunk in &self.chunks {
            if by_index.insert(chunk.chunk_id.index(), chunk).is_some() {
                return Err(ShotPlanError::DuplicateTimedChunk {
                    chunk_id: chunk.chunk_id,
                });
            }
        }
        // Exact set chunk:1..=N against the anchoring timeline.
        let expected_count =
            u32::try_from(self.timeline.chunk_count()).map_err(|_| ShotPlanError::Overflow)?;
        for expected in 1..=expected_count {
            if !by_index.contains_key(&expected) {
                return Err(ShotPlanError::MissingTimedChunk {
                    chunk_id: ChunkId::new(expected),
                });
            }
        }
        for index in by_index.keys() {
            if *index > expected_count {
                return Err(ShotPlanError::UnexpectedChunk {
                    chunk_id: ChunkId::new(*index),
                });
            }
        }
        let mut seen_beats: BTreeSet<&str> = BTreeSet::new();
        let mut seen_actions: BTreeSet<&str> = BTreeSet::new();
        let mut seen_cues: BTreeSet<&str> = BTreeSet::new();
        for timed in self.timeline.chunks() {
            let chunk = by_index[&timed.chunk_id().index()];
            if chunk.frame_range != timed.frame_range() {
                return Err(ShotPlanError::ChunkRangeMismatch {
                    chunk_id: chunk.chunk_id,
                    expected_start: timed.frame_range().start(),
                    expected_end: timed.frame_range().end(),
                    actual_start: chunk.frame_range.start(),
                    actual_end: chunk.frame_range.end(),
                });
            }
            if chunk.beats.is_empty() {
                return Err(ShotPlanError::EmptyChunkBeats {
                    chunk_id: chunk.chunk_id,
                });
            }
            // Beats must match the timeline chunk beat-for-beat (ids and
            // absolute ranges) so the script cannot silently drift.
            let timeline_beats = timed.beats();
            if chunk.beats.len() != timeline_beats.len() {
                return Err(ShotPlanError::ChunkRangeMismatch {
                    chunk_id: chunk.chunk_id,
                    expected_start: timed.frame_range().start(),
                    expected_end: timed.frame_range().end(),
                    actual_start: chunk.beats.first().map_or(0, |b| b.frame_range.start()),
                    actual_end: chunk.beats.last().map_or(0, |b| b.frame_range.end()),
                });
            }
            let mut sorted_beats: Vec<&ApprovedBeatScript> = chunk.beats.iter().collect();
            sorted_beats.sort_by_key(|b| (b.frame_range.start(), b.frame_range.end()));
            let mut cursor = chunk.frame_range.start();
            for (slot, beat) in sorted_beats.iter().enumerate() {
                validate_id(&beat.beat_id, "beat_id")?;
                validate_id(&beat.location_id, "location_id")?;
                if beat.chunk_id != chunk.chunk_id {
                    return Err(ShotPlanError::BeatChunkMismatch {
                        beat_id: beat.beat_id.clone(),
                        expected_chunk_id: chunk.chunk_id,
                        actual_chunk_id: beat.chunk_id,
                    });
                }
                if !seen_beats.insert(beat.beat_id.as_str()) {
                    return Err(ShotPlanError::DuplicateBeatId {
                        beat_id: beat.beat_id.clone(),
                    });
                }
                let expected_range = timeline_beats[slot].range;
                if beat.frame_range != expected_range
                    || beat.beat_id != timeline_beats[slot].id.as_str()
                {
                    return Err(ShotPlanError::BeatRangeMismatch {
                        chunk_id: chunk.chunk_id,
                        beat_id: beat.beat_id.clone(),
                        expected_start: expected_range.start(),
                        expected_end: expected_range.end(),
                        actual_start: beat.frame_range.start(),
                        actual_end: beat.frame_range.end(),
                    });
                }
                if beat.frame_range.start() > cursor {
                    return Err(ShotPlanError::FrameGap {
                        chunk_id: chunk.chunk_id,
                        context: beat.beat_id.clone(),
                        expected_start: cursor,
                        actual_start: beat.frame_range.start(),
                    });
                }
                if beat.frame_range.start() < cursor {
                    return Err(ShotPlanError::FrameOverlap {
                        chunk_id: chunk.chunk_id,
                        context: beat.beat_id.clone(),
                        expected_start: cursor,
                        actual_start: beat.frame_range.start(),
                    });
                }
                cursor = beat.frame_range.end();
                if let Some(catalog) = catalog {
                    if !catalog.has_location(&beat.location_id) {
                        return Err(ShotPlanError::UnresolvedReference {
                            field: "location_id",
                            reference: beat.location_id.clone(),
                        });
                    }
                }
                // Local beat span for cue bounds.
                let beat_local_start = beat
                    .frame_range
                    .start()
                    .checked_sub(chunk.frame_range.start())
                    .ok_or(ShotPlanError::Overflow)?;
                let beat_local_end = beat
                    .frame_range
                    .end()
                    .checked_sub(chunk.frame_range.start())
                    .ok_or(ShotPlanError::Overflow)?;
                for action in &beat.actions {
                    validate_id(&action.action_id, "action_id")?;
                    validate_text(&action.description, "description")?;
                    if !seen_actions.insert(action.action_id.as_str()) {
                        return Err(ShotPlanError::DuplicateActionId {
                            action_id: action.action_id.clone(),
                        });
                    }
                    for asset in &action.required_assets {
                        validate_id(asset, "required_asset")?;
                        if let Some(catalog) = catalog {
                            if !catalog.has_asset(asset) {
                                return Err(ShotPlanError::UnresolvedReference {
                                    field: "required_asset",
                                    reference: asset.clone(),
                                });
                            }
                        }
                    }
                    for actor in &action.required_actors {
                        validate_id(actor, "required_actor")?;
                        if let Some(catalog) = catalog {
                            if !catalog.has_cast_member(actor) {
                                return Err(ShotPlanError::UnresolvedReference {
                                    field: "required_actor",
                                    reference: actor.clone(),
                                });
                            }
                        }
                    }
                }
                for cue in &beat.line_cues {
                    validate_id(&cue.cue_id, "cue_id")?;
                    validate_id(&cue.speaker_id, "speaker_id")?;
                    validate_text(&cue.text, "text")?;
                    if !seen_cues.insert(cue.cue_id.as_str()) {
                        return Err(ShotPlanError::DuplicateCueId {
                            cue_id: cue.cue_id.clone(),
                        });
                    }
                    if cue.local_range.start() < beat_local_start
                        || cue.local_range.end() > beat_local_end
                        || cue.local_range.end() > chunk.frame_count()
                    {
                        return Err(ShotPlanError::CueOutOfBounds {
                            cue_id: cue.cue_id.clone(),
                            shot_id: String::new(),
                        });
                    }
                    if let Some(catalog) = catalog {
                        if !catalog.has_speaker(&cue.speaker_id) {
                            return Err(ShotPlanError::UnresolvedReference {
                                field: "speaker_id",
                                reference: cue.speaker_id.clone(),
                            });
                        }
                    }
                }
            }
            if cursor != chunk.frame_range.end() {
                let last = &chunk.beats[chunk.beats.len() - 1];
                return Err(ShotPlanError::FrameGap {
                    chunk_id: chunk.chunk_id,
                    context: last.beat_id.clone(),
                    expected_start: chunk.frame_range.end(),
                    actual_start: cursor,
                });
            }
        }
        // Exact integer duration ceiling, re-derived from the script.
        let total = u64::from(self.timeline.total_frames());
        let max_frames = u64::from(self.timeline.fps().value())
            .checked_mul(u64::from(MAX_DURATION_SECS))
            .ok_or(ShotPlanError::Overflow)?;
        if total > max_frames || total == 0 {
            return Err(ShotPlanError::DurationExceeded {
                total_frames: total,
                fps: self.timeline.fps().value(),
                max_frames,
            });
        }
        Ok(())
    }
    pub fn fps(&self) -> Fps {
        self.timeline.fps()
    }
    pub fn total_frames(&self) -> u32 {
        self.timeline.total_frames()
    }
    pub fn chunk_count(&self) -> usize {
        self.timeline.chunk_count()
    }
    /// Script chunks sorted by index (deterministic consumer order).
    pub fn sorted_chunks(&self) -> Vec<&ApprovedChunkScript> {
        let mut chunks: Vec<&ApprovedChunkScript> = self.chunks.iter().collect();
        chunks.sort_by_key(|c| c.chunk_id.index());
        chunks
    }
}

/// Shot scale. Lens defaults for the deterministic planner live on
/// [`CameraFraming::default_lens_mm`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CameraFraming {
    Wide,
    Medium,
    CloseUp,
    ExtremeCloseUp,
    OverTheShoulder,
    Establishing,
}
impl CameraFraming {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Wide => "wide",
            Self::Medium => "medium",
            Self::CloseUp => "close-up",
            Self::ExtremeCloseUp => "extreme-close-up",
            Self::OverTheShoulder => "over-the-shoulder",
            Self::Establishing => "establishing",
        }
    }
    /// Deterministic planner lens (mm) for this framing.
    pub fn default_lens_mm(self) -> f64 {
        match self {
            Self::Establishing | Self::Wide => 24.0,
            Self::Medium => 35.0,
            Self::OverTheShoulder => 40.0,
            Self::CloseUp => 50.0,
            Self::ExtremeCloseUp => 85.0,
        }
    }
}
impl fmt::Display for CameraFraming {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Camera movement inside one shot. Every parameter must be finite and
/// bounded at validation: angles within `[-180, 180]` degrees and
/// non-zero distances within 100 m.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CameraMotion {
    LockedOff,
    Pan { angle_deg: f64 },
    Tilt { angle_deg: f64 },
    Track { distance_m: f64 },
    Dolly { distance_m: f64 },
    PushIn { distance_m: f64 },
    PullOut { distance_m: f64 },
}
impl CameraMotion {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::LockedOff => "locked-off",
            Self::Pan { .. } => "pan",
            Self::Tilt { .. } => "tilt",
            Self::Track { .. } => "track",
            Self::Dolly { .. } => "dolly",
            Self::PushIn { .. } => "push-in",
            Self::PullOut { .. } => "pull-out",
        }
    }
    fn validate(&self, shot_id: &str) -> Result<(), ShotPlanError> {
        let check_angle = |v: f64| -> Result<(), ShotPlanError> {
            if !v.is_finite() {
                return Err(ShotPlanError::NonFiniteValue {
                    shot_id: shot_id.to_string(),
                    field: "motion.angle_deg",
                });
            }
            if !(-180.0..=180.0).contains(&v) {
                return Err(ShotPlanError::InvalidCameraParameter {
                    shot_id: shot_id.to_string(),
                    field: "motion.angle_deg",
                });
            }
            Ok(())
        };
        let check_distance = |v: f64| -> Result<(), ShotPlanError> {
            if !v.is_finite() {
                return Err(ShotPlanError::NonFiniteValue {
                    shot_id: shot_id.to_string(),
                    field: "motion.distance_m",
                });
            }
            if v == 0.0 || v.abs() > 100.0 {
                return Err(ShotPlanError::InvalidCameraParameter {
                    shot_id: shot_id.to_string(),
                    field: "motion.distance_m",
                });
            }
            Ok(())
        };
        match *self {
            Self::LockedOff => Ok(()),
            Self::Pan { angle_deg } | Self::Tilt { angle_deg } => check_angle(angle_deg),
            Self::Track { distance_m }
            | Self::Dolly { distance_m }
            | Self::PushIn { distance_m }
            | Self::PullOut { distance_m } => check_distance(distance_m),
        }
    }
}

/// One planned shot: the unit that carries camera direction, framing,
/// motion, location, assets, covered actions and line cues across one
/// exact half-open chunk-local range.
#[derive(Clone, Debug, PartialEq)]
pub struct PlannedShot {
    pub shot_id: String,
    pub chunk_id: ChunkId,
    pub beat_ids: Vec<String>,
    pub framing: CameraFraming,
    pub lens_mm: f64,
    pub camera_side: CameraSide,
    pub screen_direction: ScreenDirection,
    pub camera_position: [f64; 3],
    pub camera_target: [f64; 3],
    pub axis_heading_deg: f64,
    pub motion: CameraMotion,
    pub location_id: String,
    pub asset_ids: Vec<String>,
    pub covered_action_ids: Vec<String>,
    pub line_cues: Vec<ScriptLineCue>,
    pub local_frame_range: FrameRange,
    /// Continuity grouping for the 180-degree rule. `None` groups by
    /// `location_id`; `Some` names one continuous scene/action sequence.
    pub continuity_group: Option<String>,
}
impl PlannedShot {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        shot_id: String,
        chunk_id: ChunkId,
        beat_ids: Vec<String>,
        framing: CameraFraming,
        lens_mm: f64,
        camera_side: CameraSide,
        screen_direction: ScreenDirection,
        camera_position: [f64; 3],
        camera_target: [f64; 3],
        axis_heading_deg: f64,
        motion: CameraMotion,
        location_id: String,
        asset_ids: Vec<String>,
        covered_action_ids: Vec<String>,
        line_cues: Vec<ScriptLineCue>,
        local_frame_range: FrameRange,
        continuity_group: Option<String>,
    ) -> Self {
        Self {
            shot_id,
            chunk_id,
            beat_ids,
            framing,
            lens_mm,
            camera_side,
            screen_direction,
            camera_position,
            camera_target,
            axis_heading_deg,
            motion,
            location_id,
            asset_ids,
            covered_action_ids,
            line_cues,
            local_frame_range,
            continuity_group,
        }
    }
    fn continuity_key(&self) -> &str {
        match &self.continuity_group {
            Some(group) => group.as_str(),
            None => self.location_id.as_str(),
        }
    }
    fn validate_camera(&self) -> Result<(), ShotPlanError> {
        if !self.lens_mm.is_finite() {
            return Err(ShotPlanError::NonFiniteValue {
                shot_id: self.shot_id.clone(),
                field: "lens_mm",
            });
        }
        if !(0.0..=500.0).contains(&self.lens_mm) || self.lens_mm == 0.0 {
            return Err(ShotPlanError::InvalidCameraParameter {
                shot_id: self.shot_id.clone(),
                field: "lens_mm",
            });
        }
        for (field, point) in [
            ("camera_position", self.camera_position),
            ("camera_target", self.camera_target),
        ] {
            if point.iter().any(|v| !v.is_finite()) {
                return Err(ShotPlanError::NonFiniteValue {
                    shot_id: self.shot_id.clone(),
                    field,
                });
            }
        }
        if self.camera_position == self.camera_target {
            return Err(ShotPlanError::InvalidCameraParameter {
                shot_id: self.shot_id.clone(),
                field: "camera_position",
            });
        }
        if !self.axis_heading_deg.is_finite() {
            return Err(ShotPlanError::NonFiniteValue {
                shot_id: self.shot_id.clone(),
                field: "axis_heading_deg",
            });
        }
        if !(-180.0..=180.0).contains(&self.axis_heading_deg) {
            return Err(ShotPlanError::InvalidCameraParameter {
                shot_id: self.shot_id.clone(),
                field: "axis_heading_deg",
            });
        }
        self.motion.validate(&self.shot_id)
    }
}

/// All planned shots for one timed chunk, tiling its local range.
#[derive(Clone, Debug, PartialEq)]
pub struct ChunkShotPlan {
    pub chunk_id: ChunkId,
    pub frame_range: FrameRange,
    pub shots: Vec<PlannedShot>,
}
impl ChunkShotPlan {
    pub fn new(chunk_id: ChunkId, frame_range: FrameRange, shots: Vec<PlannedShot>) -> Self {
        Self {
            chunk_id,
            frame_range,
            shots,
        }
    }
    pub fn frame_count(&self) -> u32 {
        self.frame_range.len()
    }
    pub fn shot_count(&self) -> usize {
        self.shots.len()
    }
    /// Shots sorted by local start (deterministic consumer order).
    pub fn sorted_shots(&self) -> Vec<&PlannedShot> {
        let mut shots: Vec<&PlannedShot> = self.shots.iter().collect();
        shots.sort_by_key(|s| (s.local_frame_range.start(), s.local_frame_range.end()));
        shots
    }
}

/// A complete storyboard shot plan for one short. Chunk and shot order
/// in the vectors is irrelevant: validation and compilation sort
/// deterministically, so permuted plans compile identically.
#[derive(Clone, Debug, PartialEq)]
pub struct ShotPlan {
    pub short_id: ShortId,
    pub fps: Fps,
    pub edit_revision: Revision,
    pub camera_direction_policy: CameraDirectionPolicy,
    pub chunks: Vec<ChunkShotPlan>,
}
impl ShotPlan {
    pub fn new(
        short_id: ShortId,
        fps: Fps,
        edit_revision: Revision,
        camera_direction_policy: CameraDirectionPolicy,
        chunks: Vec<ChunkShotPlan>,
    ) -> Self {
        Self {
            short_id,
            fps,
            edit_revision,
            camera_direction_policy,
            chunks,
        }
    }
    pub fn chunk_count(&self) -> usize {
        self.chunks.len()
    }
    pub fn shot_count(&self) -> usize {
        self.chunks.iter().map(|c| c.shots.len()).sum()
    }
    /// Total planned frames (sum of chunk lengths, checked by callers
    /// that need the overflow case; saturates only as a display aid).
    pub fn total_frames(&self) -> u64 {
        self.chunks.iter().fold(0u64, |acc, c| {
            acc.saturating_add(u64::from(c.frame_count()))
        })
    }
    /// Chunks sorted by index (deterministic consumer order).
    pub fn sorted_chunks(&self) -> Vec<&ChunkShotPlan> {
        let mut chunks: Vec<&ChunkShotPlan> = self.chunks.iter().collect();
        chunks.sort_by_key(|c| c.chunk_id.index());
        chunks
    }
    /// Every shot in timeline order: chunk asc, then local start asc.
    pub fn shots_in_timeline_order(&self) -> Vec<&PlannedShot> {
        let mut out = Vec::new();
        for chunk in self.sorted_chunks() {
            out.extend(chunk.sorted_shots());
        }
        out
    }
}

/// A validated shot plan compiled into an edit timeline.
#[derive(Clone, Debug, PartialEq)]
pub struct CompiledShotTimeline {
    pub shot_plan: ShotPlan,
    pub edit_timeline: crate::EditTimeline,
}

/// Why a shot plan (or its approved script) was rejected. Every variant
/// names the offending shot, chunk, action, cue or reference so a
/// producing stage can repair the exact field at fault.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShotPlanError {
    EmptyScript,
    EmptyShotPlan,
    /// `chunk:0` appeared where a timed chunk belongs.
    SetupInCut {
        chunk_id: ChunkId,
    },
    MissingTimedChunk {
        chunk_id: ChunkId,
    },
    DuplicateTimedChunk {
        chunk_id: ChunkId,
    },
    UnexpectedChunk {
        chunk_id: ChunkId,
    },
    EmptyChunk {
        chunk_id: ChunkId,
    },
    EmptyChunkBeats {
        chunk_id: ChunkId,
    },
    ChunkRangeMismatch {
        chunk_id: ChunkId,
        expected_start: u32,
        expected_end: u32,
        actual_start: u32,
        actual_end: u32,
    },
    BeatChunkMismatch {
        beat_id: String,
        expected_chunk_id: ChunkId,
        actual_chunk_id: ChunkId,
    },
    BeatRangeMismatch {
        chunk_id: ChunkId,
        beat_id: String,
        expected_start: u32,
        expected_end: u32,
        actual_start: u32,
        actual_end: u32,
    },
    FrameGap {
        chunk_id: ChunkId,
        context: String,
        expected_start: u32,
        actual_start: u32,
    },
    FrameOverlap {
        chunk_id: ChunkId,
        context: String,
        expected_start: u32,
        actual_start: u32,
    },
    ShotOutOfBounds {
        chunk_id: ChunkId,
        shot_id: String,
        start: u32,
        end: u32,
        chunk_frame_count: u32,
    },
    DuplicateShotId {
        shot_id: String,
    },
    DuplicateBeatId {
        beat_id: String,
    },
    DuplicateActionId {
        action_id: String,
    },
    DuplicateCueId {
        cue_id: String,
    },
    DuplicateReference {
        shot_id: String,
        reference: String,
    },
    EmptyIdentifier {
        field: &'static str,
    },
    InvalidIdentifier {
        field: &'static str,
        value: String,
    },
    /// A shot sits inside a chunk plan for a different chunk than its
    /// own `chunk_id`.
    ShotChunkMismatch {
        shot_id: String,
        expected_chunk_id: ChunkId,
        actual_chunk_id: ChunkId,
    },
    /// A shot lists a beat whose chunk-local interval does not strictly
    /// overlap the shot's local frame range.
    BeatTemporalMismatch {
        shot_id: String,
        beat_id: String,
        shot_start: u32,
        shot_end: u32,
        beat_start: u32,
        beat_end: u32,
    },
    /// The union of a shot's beats leaves part of its local frame range
    /// uncovered.
    ShotBeatCoverageGap {
        shot_id: String,
        expected_start: u32,
        actual_start: u32,
    },
    /// A line cue belongs to a different chunk or beat than the shot
    /// carrying it.
    CueOwnerMismatch {
        cue_id: String,
        shot_id: String,
    },
    EmptyBeatIds {
        shot_id: String,
    },
    EmptyAssets {
        shot_id: String,
    },
    UnknownBeat {
        shot_id: String,
        beat_id: String,
    },
    UncoveredBeat {
        beat_id: String,
    },
    UnknownAction {
        shot_id: String,
        action_id: String,
    },
    /// A declared script action is covered by no visible shot.
    UncoveredAction {
        action_id: String,
    },
    /// A shot claims an action but misses a required asset or actor.
    MissingActionAsset {
        action_id: String,
        shot_id: String,
        missing_asset: String,
    },
    /// A location, asset, actor or speaker reference does not resolve
    /// in the pinned entity catalog.
    UnresolvedReference {
        field: &'static str,
        reference: String,
    },
    /// Adjacent shots in one continuity group at one location flipped
    /// the camera side, reversed screen direction, or crossed the axis.
    CameraDirectionReversed {
        previous_shot_id: String,
        shot_id: String,
    },
    CueOutOfBounds {
        cue_id: String,
        shot_id: String,
    },
    CueMismatch {
        cue_id: String,
    },
    OrphanCue {
        cue_id: String,
    },
    UncoveredLineCue {
        cue_id: String,
    },
    NonFiniteValue {
        shot_id: String,
        field: &'static str,
    },
    InvalidCameraParameter {
        shot_id: String,
        field: &'static str,
    },
    FpsMismatch {
        expected: u32,
        actual: u32,
    },
    ShortIdMismatch {
        expected: String,
        actual: String,
    },
    DurationExceeded {
        total_frames: u64,
        fps: u32,
        max_frames: u64,
    },
    Overflow,
    Timeline(TimelineError),
    EditTimeline(EditTimelineError),
}
impl fmt::Display for ShotPlanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyScript => write!(f, "empty approved script: no timed chunks"),
            Self::EmptyShotPlan => write!(f, "empty shot plan: no chunk plans"),
            Self::SetupInCut { chunk_id } => {
                write!(f, "setup {chunk_id} must not appear in a timed shot plan")
            }
            Self::MissingTimedChunk { chunk_id } => {
                write!(f, "timed chunk {chunk_id} has no shot plan")
            }
            Self::DuplicateTimedChunk { chunk_id } => {
                write!(f, "duplicate shot plan for timed chunk {chunk_id}")
            }
            Self::UnexpectedChunk { chunk_id } => {
                write!(f, "shot plan chunk {chunk_id} is outside the approved script")
            }
            Self::EmptyChunk { chunk_id } => write!(f, "chunk plan {chunk_id} has no shots"),
            Self::EmptyChunkBeats { chunk_id } => {
                write!(f, "approved chunk {chunk_id} has no beats")
            }
            Self::ChunkRangeMismatch {
                chunk_id,
                expected_start,
                expected_end,
                actual_start,
                actual_end,
            } => write!(
                f,
                "chunk {chunk_id} range [{actual_start}, {actual_end}) does not match approved range [{expected_start}, {expected_end})"
            ),
            Self::BeatChunkMismatch {
                beat_id,
                expected_chunk_id,
                actual_chunk_id,
            } => write!(
                f,
                "beat {} belongs to {actual_chunk_id}, not {expected_chunk_id}",
                escaped(beat_id)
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
                "beat {} in {chunk_id} covers [{actual_start}, {actual_end}), approved beat covers [{expected_start}, {expected_end})",
                escaped(beat_id)
            ),
            Self::FrameGap {
                chunk_id,
                context,
                expected_start,
                actual_start,
            } => write!(
                f,
                "frame gap in {chunk_id} at {}: expected start {expected_start}, got {actual_start}",
                escaped(context)
            ),
            Self::FrameOverlap {
                chunk_id,
                context,
                expected_start,
                actual_start,
            } => write!(
                f,
                "frame overlap in {chunk_id} at {}: expected start {expected_start}, got {actual_start}",
                escaped(context)
            ),
            Self::ShotOutOfBounds {
                chunk_id,
                shot_id,
                start,
                end,
                chunk_frame_count,
            } => write!(
                f,
                "shot {} in {chunk_id} local range [{start}, {end}) is outside [0, {chunk_frame_count})",
                escaped(shot_id)
            ),
            Self::DuplicateShotId { shot_id } => {
                write!(f, "duplicate shot id: {}", escaped(shot_id))
            }
            Self::DuplicateBeatId { beat_id } => {
                write!(f, "duplicate beat id: {}", escaped(beat_id))
            }
            Self::DuplicateActionId { action_id } => {
                write!(f, "duplicate action id: {}", escaped(action_id))
            }
            Self::DuplicateCueId { cue_id } => {
                write!(f, "duplicate line cue id: {}", escaped(cue_id))
            }
            Self::DuplicateReference { shot_id, reference } => write!(
                f,
                "duplicate reference {} in shot {}",
                escaped(reference),
                escaped(shot_id)
            ),
            Self::EmptyIdentifier { field } => write!(f, "empty identifier: {field}"),
            Self::InvalidIdentifier { field, value } => write!(
                f,
                "invalid identifier in {field} (control characters are forbidden): {}",
                escaped(value)
            ),
            Self::ShotChunkMismatch {
                shot_id,
                expected_chunk_id,
                actual_chunk_id,
            } => write!(
                f,
                "shot {} belongs to {actual_chunk_id}, not its enclosing chunk plan {expected_chunk_id}",
                escaped(shot_id)
            ),
            Self::BeatTemporalMismatch {
                shot_id,
                beat_id,
                shot_start,
                shot_end,
                beat_start,
                beat_end,
            } => write!(
                f,
                "shot {} local range [{shot_start}, {shot_end}) does not overlap beat {} local range [{beat_start}, {beat_end})",
                escaped(shot_id),
                escaped(beat_id)
            ),
            Self::ShotBeatCoverageGap {
                shot_id,
                expected_start,
                actual_start,
            } => write!(
                f,
                "shot {} beats leave frames from {expected_start} uncovered (next covered frame {actual_start})",
                escaped(shot_id)
            ),
            Self::CueOwnerMismatch { cue_id, shot_id } => write!(
                f,
                "line cue {} belongs to a different chunk or beat than shot {}",
                escaped(cue_id),
                escaped(shot_id)
            ),
            Self::EmptyBeatIds { shot_id } => {
                write!(f, "shot {} covers no beats", escaped(shot_id))
            }
            Self::EmptyAssets { shot_id } => {
                write!(f, "shot {} names no assets", escaped(shot_id))
            }
            Self::UnknownBeat { shot_id, beat_id } => write!(
                f,
                "shot {} references unknown beat {}",
                escaped(shot_id),
                escaped(beat_id)
            ),
            Self::UncoveredBeat { beat_id } => {
                write!(f, "approved beat {} is covered by no shot", escaped(beat_id))
            }
            Self::UnknownAction { shot_id, action_id } => write!(
                f,
                "shot {} references unknown action {}",
                escaped(shot_id),
                escaped(action_id)
            ),
            Self::UncoveredAction { action_id } => write!(
                f,
                "approved action {} has no visible shot",
                escaped(action_id)
            ),
            Self::MissingActionAsset {
                action_id,
                shot_id,
                missing_asset,
            } => write!(
                f,
                "shot {} covers action {} but is missing required asset {}",
                escaped(shot_id),
                escaped(action_id),
                escaped(missing_asset)
            ),
            Self::UnresolvedReference { field, reference } => write!(
                f,
                "unresolved {field} reference: {}",
                escaped(reference)
            ),
            Self::CameraDirectionReversed {
                previous_shot_id,
                shot_id,
            } => write!(
                f,
                "camera direction reverses across the cut from shot {} to shot {}",
                escaped(previous_shot_id),
                escaped(shot_id)
            ),
            Self::CueOutOfBounds { cue_id, shot_id } => write!(
                f,
                "line cue {} lies outside its shot {}",
                escaped(cue_id),
                escaped(shot_id)
            ),
            Self::CueMismatch { cue_id } => write!(
                f,
                "line cue {} differs from the approved script cue",
                escaped(cue_id)
            ),
            Self::OrphanCue { cue_id } => write!(
                f,
                "line cue {} is not in the approved script",
                escaped(cue_id)
            ),
            Self::UncoveredLineCue { cue_id } => write!(
                f,
                "approved line cue {} is preserved by no shot",
                escaped(cue_id)
            ),
            Self::NonFiniteValue { shot_id, field } => write!(
                f,
                "non-finite value in {field} of shot {}",
                escaped(shot_id)
            ),
            Self::InvalidCameraParameter { shot_id, field } => write!(
                f,
                "invalid camera parameter {field} of shot {}",
                escaped(shot_id)
            ),
            Self::FpsMismatch { expected, actual } => {
                write!(f, "shot plan fps {actual} does not match approved fps {expected}")
            }
            Self::ShortIdMismatch { expected, actual } => write!(
                f,
                "shot plan short {} does not match approved short {}",
                escaped(actual),
                escaped(expected)
            ),
            Self::DurationExceeded {
                total_frames,
                fps,
                max_frames,
            } => write!(
                f,
                "duration {total_frames} frames at {fps} fps exceeds {max_frames} frames (300s)"
            ),
            Self::Overflow => write!(f, "shot plan arithmetic overflow"),
            Self::Timeline(err) => write!(f, "anchoring timeline is invalid: {err}"),
            Self::EditTimeline(err) => write!(f, "edit timeline assembly failed: {err}"),
        }
    }
}
impl std::error::Error for ShotPlanError {}
impl From<TimelineError> for ShotPlanError {
    fn from(err: TimelineError) -> Self {
        Self::Timeline(err)
    }
}
impl From<EditTimelineError> for ShotPlanError {
    fn from(err: EditTimelineError) -> Self {
        Self::EditTimeline(err)
    }
}

/// A storyboard role: turn an approved script into a shot plan. LLM or
/// ADK-backed implementations plug in behind this trait; the bundled
/// [`DeterministicStoryboardPlanner`] needs no model at all.
pub trait ShotPlanRole {
    /// Stable role name for logging and receipts.
    fn role_name(&self) -> &'static str {
        "shot-plan-role"
    }
    /// Plan every beat of `script` into shots obeying `policy`, using
    /// only entities resolved in `catalog`.
    fn plan_shot_plan(
        &self,
        script: &ApprovedScript,
        catalog: &PinnedEntityCatalog,
        policy: &CameraDirectionPolicy,
    ) -> Result<ShotPlan, ShotPlanError>;
}

/// Offline deterministic planner: exactly one shot per approved beat,
/// in timeline order. The first beat overall is `Establishing`; other
/// beats are `Wide` when they carry no line cue and no stationary-only
/// action, otherwise `Medium`. Camera side, axis heading and (unless a
/// beat's actions dictate a non-stationary direction) screen direction
/// come from the [`CameraDirectionPolicy`], the camera is locked off on
/// the policy side looking at the origin, and each shot carries the
/// union of its beat's required assets and actors (falling back to the
/// catalog's smallest asset id for an action-free beat, so
/// `asset_ids` is never empty).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DeterministicStoryboardPlanner;
impl DeterministicStoryboardPlanner {
    pub fn new() -> Self {
        Self
    }
}
impl ShotPlanRole for DeterministicStoryboardPlanner {
    fn role_name(&self) -> &'static str {
        "deterministic-storyboard-planner"
    }
    fn plan_shot_plan(
        &self,
        script: &ApprovedScript,
        catalog: &PinnedEntityCatalog,
        policy: &CameraDirectionPolicy,
    ) -> Result<ShotPlan, ShotPlanError> {
        catalog.validate()?;
        policy.validate()?;
        script.validate_script(Some(catalog))?;
        let camera_position: [f64; 3] = match policy.camera_side {
            CameraSide::Left => [-3.0, 0.5, 3.0],
            CameraSide::Right => [3.0, 0.5, 3.0],
        };
        let mut chunks: Vec<ChunkShotPlan> = Vec::new();
        let mut first_beat = true;
        for chunk in script.sorted_chunks() {
            let mut beats: Vec<&ApprovedBeatScript> = chunk.beats.iter().collect();
            beats.sort_by_key(|b| (b.frame_range.start(), b.frame_range.end()));
            let mut beats_by_position: Vec<PlannedShot> = Vec::new();
            for (position, beat) in beats.iter().enumerate() {
                let shot_id = format!("shot:{}-{}", chunk.chunk_id.index(), position + 1);
                let local_start = beat
                    .frame_range
                    .start()
                    .checked_sub(chunk.frame_range.start())
                    .ok_or(ShotPlanError::Overflow)?;
                let local_end = beat
                    .frame_range
                    .end()
                    .checked_sub(chunk.frame_range.start())
                    .ok_or(ShotPlanError::Overflow)?;
                let local_range = FrameRange::new(local_start, local_end).map_err(|_| {
                    ShotPlanError::InvalidIdentifier {
                        field: "local_frame_range",
                        value: format!("{}:{}", beat.beat_id, shot_id),
                    }
                })?;
                let framing = if first_beat {
                    CameraFraming::Establishing
                } else if beat.line_cues.is_empty() {
                    CameraFraming::Wide
                } else {
                    CameraFraming::Medium
                };
                first_beat = false;
                let screen_direction = beat
                    .actions
                    .iter()
                    .map(|a| a.expected_screen_direction)
                    .find(|d| !d.is_stationary())
                    .unwrap_or(policy.screen_direction);
                let mut asset_ids: BTreeSet<String> = BTreeSet::new();
                let mut covered_action_ids: Vec<String> = Vec::new();
                for action in &beat.actions {
                    covered_action_ids.push(action.action_id.clone());
                    for asset in &action.required_assets {
                        asset_ids.insert(asset.clone());
                    }
                    for actor in &action.required_actors {
                        asset_ids.insert(actor.clone());
                    }
                }
                covered_action_ids.sort();
                if asset_ids.is_empty() {
                    match catalog.smallest_asset_id() {
                        Some(asset) => {
                            asset_ids.insert(asset.clone());
                        }
                        None => {
                            return Err(ShotPlanError::EmptyAssets { shot_id });
                        }
                    }
                }
                beats_by_position.push(PlannedShot::new(
                    shot_id,
                    chunk.chunk_id,
                    vec![beat.beat_id.clone()],
                    framing,
                    framing.default_lens_mm(),
                    policy.camera_side,
                    screen_direction,
                    camera_position,
                    [0.0, 0.5, 0.0],
                    policy.axis_heading_deg,
                    CameraMotion::LockedOff,
                    beat.location_id.clone(),
                    asset_ids.into_iter().collect(),
                    covered_action_ids,
                    beat.line_cues.clone(),
                    local_range,
                    None,
                ));
            }
            chunks.push(ChunkShotPlan::new(
                chunk.chunk_id,
                chunk.frame_range,
                beats_by_position,
            ));
        }
        Ok(ShotPlan::new(
            script.short_id.clone(),
            script.fps(),
            Revision::new(1),
            *policy,
            chunks,
        ))
    }
}

/// Convenience: plan with the deterministic offline planner.
pub fn plan_shot_plan_deterministically(
    script: &ApprovedScript,
    catalog: &PinnedEntityCatalog,
    policy: &CameraDirectionPolicy,
) -> Result<ShotPlan, ShotPlanError> {
    DeterministicStoryboardPlanner::new().plan_shot_plan(script, catalog, policy)
}

/// Deterministic content hash for a seed string: FNV-1a over the seed
/// bytes, rendered as 16 hex digits repeated to the 64-digit
/// [`ContentHash`] shape. Used only to give compiled voice cues a
/// stable audio artifact identity derived from the cue id.
fn deterministic_content_hash(seed: &str) -> ContentHash {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in seed.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    let hex16 = format!("{hash:016x}");
    let repeated = hex16.repeat(4);
    ContentHash::new(repeated).expect("deterministic hash is 64 lowercase hex digits")
}

/// Indexed view of an approved script for validation. Each cue keeps
/// its owning beat (whose `chunk_id` is the cue's owning chunk) and
/// each beat keeps its chunk-local interval, so shot validation can
/// bind beats and cues temporally to the shot that carries them.
struct ScriptIndex<'a> {
    beats: BTreeMap<&'a str, &'a ApprovedBeatScript>,
    actions: BTreeMap<&'a str, (&'a ScriptAction, &'a ApprovedBeatScript)>,
    cues: BTreeMap<&'a str, (&'a ScriptLineCue, &'a ApprovedBeatScript)>,
    beat_local_ranges: BTreeMap<&'a str, (u32, u32)>,
}
fn index_script(script: &ApprovedScript) -> ScriptIndex<'_> {
    let mut index = ScriptIndex {
        beats: BTreeMap::new(),
        actions: BTreeMap::new(),
        cues: BTreeMap::new(),
        beat_local_ranges: BTreeMap::new(),
    };
    for chunk in &script.chunks {
        for beat in &chunk.beats {
            index.beats.insert(beat.beat_id.as_str(), beat);
            let local_start = beat
                .frame_range
                .start()
                .saturating_sub(chunk.frame_range.start());
            let local_end = beat
                .frame_range
                .end()
                .saturating_sub(chunk.frame_range.start());
            index
                .beat_local_ranges
                .insert(beat.beat_id.as_str(), (local_start, local_end));
            for action in &beat.actions {
                index
                    .actions
                    .insert(action.action_id.as_str(), (action, beat));
            }
            for cue in &beat.line_cues {
                index.cues.insert(cue.cue_id.as_str(), (cue, beat));
            }
        }
    }
    index
}

/// Validate a shot plan against an approved script and catalog without
/// compiling it. See the module docs for every invariant.
pub fn validate_shot_plan(
    script: &ApprovedScript,
    catalog: &PinnedEntityCatalog,
    plan: &ShotPlan,
) -> Result<(), ShotPlanError> {
    catalog.validate()?;
    plan.camera_direction_policy.validate()?;
    script.validate_script(Some(catalog))?;
    if plan.chunks.is_empty() {
        return Err(ShotPlanError::EmptyShotPlan);
    }
    if plan.fps != script.fps() {
        return Err(ShotPlanError::FpsMismatch {
            expected: script.fps().value(),
            actual: plan.fps.value(),
        });
    }
    if plan.short_id != script.short_id {
        return Err(ShotPlanError::ShortIdMismatch {
            expected: script.short_id.as_str().to_string(),
            actual: plan.short_id.as_str().to_string(),
        });
    }
    for chunk in &plan.chunks {
        if chunk.chunk_id.is_setup() {
            return Err(ShotPlanError::SetupInCut {
                chunk_id: chunk.chunk_id,
            });
        }
    }
    let mut by_index: BTreeMap<u32, &ChunkShotPlan> = BTreeMap::new();
    for chunk in &plan.chunks {
        if by_index.insert(chunk.chunk_id.index(), chunk).is_some() {
            return Err(ShotPlanError::DuplicateTimedChunk {
                chunk_id: chunk.chunk_id,
            });
        }
    }
    // Exact timed-chunk coverage, exactly once each.
    let expected_count =
        u32::try_from(script.chunk_count()).map_err(|_| ShotPlanError::Overflow)?;
    for expected in 1..=expected_count {
        if !by_index.contains_key(&expected) {
            return Err(ShotPlanError::MissingTimedChunk {
                chunk_id: ChunkId::new(expected),
            });
        }
    }
    for index in by_index.keys() {
        if *index > expected_count {
            return Err(ShotPlanError::UnexpectedChunk {
                chunk_id: ChunkId::new(*index),
            });
        }
    }
    // Exact integer duration ceiling from the plan's own chunk ranges,
    // checked before range matching so an over-long plan is named as a
    // duration failure, not a range drift.
    let mut total_frames: u64 = 0;
    for chunk in &plan.chunks {
        total_frames = total_frames
            .checked_add(u64::from(chunk.frame_count()))
            .ok_or(ShotPlanError::Overflow)?;
    }
    let max_frames = u64::from(plan.fps.value())
        .checked_mul(u64::from(MAX_DURATION_SECS))
        .ok_or(ShotPlanError::Overflow)?;
    if total_frames == 0 || total_frames > max_frames {
        return Err(ShotPlanError::DurationExceeded {
            total_frames,
            fps: plan.fps.value(),
            max_frames,
        });
    }
    let script_chunks: BTreeMap<u32, &ApprovedChunkScript> = script
        .chunks
        .iter()
        .map(|c| (c.chunk_id.index(), c))
        .collect();
    let index = index_script(script);
    let mut seen_shot_ids: BTreeSet<&str> = BTreeSet::new();
    let mut seen_cue_ids: BTreeSet<&str> = BTreeSet::new();
    let mut covered_beats: BTreeSet<&str> = BTreeSet::new();
    let mut covered_cues: BTreeSet<&str> = BTreeSet::new();

    for chunk in plan.sorted_chunks() {
        let script_chunk = script_chunks[&chunk.chunk_id.index()];
        if chunk.frame_range != script_chunk.frame_range {
            return Err(ShotPlanError::ChunkRangeMismatch {
                chunk_id: chunk.chunk_id,
                expected_start: script_chunk.frame_range.start(),
                expected_end: script_chunk.frame_range.end(),
                actual_start: chunk.frame_range.start(),
                actual_end: chunk.frame_range.end(),
            });
        }
        if chunk.shots.is_empty() {
            return Err(ShotPlanError::EmptyChunk {
                chunk_id: chunk.chunk_id,
            });
        }
        let duration = chunk.frame_count();
        let shots = chunk.sorted_shots();
        let mut cursor: u32 = 0;
        for shot in &shots {
            if shot.local_frame_range.end() > duration {
                return Err(ShotPlanError::ShotOutOfBounds {
                    chunk_id: chunk.chunk_id,
                    shot_id: shot.shot_id.clone(),
                    start: shot.local_frame_range.start(),
                    end: shot.local_frame_range.end(),
                    chunk_frame_count: duration,
                });
            }
            if shot.local_frame_range.start() > cursor {
                return Err(ShotPlanError::FrameGap {
                    chunk_id: chunk.chunk_id,
                    context: shot.shot_id.clone(),
                    expected_start: cursor,
                    actual_start: shot.local_frame_range.start(),
                });
            }
            if shot.local_frame_range.start() < cursor {
                return Err(ShotPlanError::FrameOverlap {
                    chunk_id: chunk.chunk_id,
                    context: shot.shot_id.clone(),
                    expected_start: cursor,
                    actual_start: shot.local_frame_range.start(),
                });
            }
            cursor = shot.local_frame_range.end();
        }
        if cursor != duration {
            let last = shots[shots.len() - 1];
            return Err(ShotPlanError::FrameGap {
                chunk_id: chunk.chunk_id,
                context: last.shot_id.clone(),
                expected_start: duration,
                actual_start: cursor,
            });
        }
        for shot in &shots {
            if shot.chunk_id != chunk.chunk_id {
                return Err(ShotPlanError::ShotChunkMismatch {
                    shot_id: shot.shot_id.clone(),
                    expected_chunk_id: chunk.chunk_id,
                    actual_chunk_id: shot.chunk_id,
                });
            }
            validate_shot_fields(shot, catalog, &index)?;
            if !seen_shot_ids.insert(shot.shot_id.as_str()) {
                return Err(ShotPlanError::DuplicateShotId {
                    shot_id: shot.shot_id.clone(),
                });
            }
            for beat_id in &shot.beat_ids {
                covered_beats.insert(beat_id.as_str());
            }
            for cue in &shot.line_cues {
                if !seen_cue_ids.insert(cue.cue_id.as_str()) {
                    return Err(ShotPlanError::DuplicateCueId {
                        cue_id: cue.cue_id.clone(),
                    });
                }
                covered_cues.insert(cue.cue_id.as_str());
                let (script_cue, _owner_beat) =
                    index.cues.get(cue.cue_id.as_str()).ok_or_else(|| {
                        ShotPlanError::OrphanCue {
                            cue_id: cue.cue_id.clone(),
                        }
                    })?;
                if *script_cue != cue {
                    return Err(ShotPlanError::CueMismatch {
                        cue_id: cue.cue_id.clone(),
                    });
                }
            }
        }
    }
    // Every approved beat and line cue preserved.
    for beat_id in index.beats.keys() {
        if !covered_beats.contains(beat_id) {
            return Err(ShotPlanError::UncoveredBeat {
                beat_id: (*beat_id).to_string(),
            });
        }
    }
    for cue_id in index.cues.keys() {
        if !covered_cues.contains(cue_id) {
            return Err(ShotPlanError::UncoveredLineCue {
                cue_id: (*cue_id).to_string(),
            });
        }
    }
    // Every action has a visible shot.
    let ordered_shots = plan.shots_in_timeline_order();
    for (action_id, (action, beat)) in &index.actions {
        let listing: Vec<&&PlannedShot> = ordered_shots
            .iter()
            .filter(|s| s.covered_action_ids.iter().any(|a| a == *action_id))
            .collect();
        if listing.is_empty() {
            return Err(ShotPlanError::UncoveredAction {
                action_id: (*action_id).to_string(),
            });
        }
        let mut first_missing: Option<(&&PlannedShot, String)> = None;
        let mut visibly_covered = false;
        for shot in &listing {
            if shot.chunk_id != beat.chunk_id
                || !shot.beat_ids.iter().any(|b| b == &beat.beat_id)
                || shot.location_id != beat.location_id
            {
                continue;
            }
            let mut missing: Vec<&str> = action
                .required_assets
                .iter()
                .chain(action.required_actors.iter())
                .filter(|needed| !shot.asset_ids.iter().any(|held| held == *needed))
                .map(String::as_str)
                .collect();
            missing.sort();
            missing.dedup();
            if let Some(missing_id) = missing.first() {
                if first_missing.is_none() {
                    first_missing = Some((shot, (*missing_id).to_string()));
                }
            } else {
                visibly_covered = true;
                break;
            }
        }
        if !visibly_covered {
            match first_missing {
                Some((shot, missing_asset)) => {
                    return Err(ShotPlanError::MissingActionAsset {
                        action_id: (*action_id).to_string(),
                        shot_id: shot.shot_id.clone(),
                        missing_asset,
                    });
                }
                None => {
                    return Err(ShotPlanError::UncoveredAction {
                        action_id: (*action_id).to_string(),
                    });
                }
            }
        }
    }
    // Camera direction survives cuts. A stationary shot is a neutral
    // transition: entering or leaving it never fails, and it resets
    // the tracked active side, direction and axis heading, so the
    // next non-stationary shot starts a fresh continuity track.
    if plan.camera_direction_policy.enforce_180_degree_rule {
        let mut active: Option<&PlannedShot> = None;
        for next in &ordered_shots {
            if next.screen_direction.is_stationary() {
                active = None;
                continue;
            }
            if let Some(prev) = active {
                if prev.continuity_key() == next.continuity_key()
                    && prev.location_id == next.location_id
                {
                    let flipped_side = prev.camera_side != next.camera_side;
                    let reversed_direction =
                        prev.screen_direction.is_opposite_to(next.screen_direction);
                    let crossed_axis =
                        angular_difference_deg(prev.axis_heading_deg, next.axis_heading_deg) > 90.0;
                    if flipped_side || reversed_direction || crossed_axis {
                        return Err(ShotPlanError::CameraDirectionReversed {
                            previous_shot_id: prev.shot_id.clone(),
                            shot_id: next.shot_id.clone(),
                        });
                    }
                }
            }
            active = Some(next);
        }
    }
    Ok(())
}

fn validate_shot_fields(
    shot: &PlannedShot,
    catalog: &PinnedEntityCatalog,
    index: &ScriptIndex<'_>,
) -> Result<(), ShotPlanError> {
    validate_id(&shot.shot_id, "shot_id")?;
    if shot.chunk_id.is_setup() {
        return Err(ShotPlanError::SetupInCut {
            chunk_id: shot.chunk_id,
        });
    }
    if let Some(group) = &shot.continuity_group {
        validate_id(group, "continuity_group")?;
    }
    if shot.beat_ids.is_empty() {
        return Err(ShotPlanError::EmptyBeatIds {
            shot_id: shot.shot_id.clone(),
        });
    }
    let mut seen_beats: BTreeSet<&str> = BTreeSet::new();
    let mut beat_intervals: Vec<(u32, u32)> = Vec::new();
    for beat_id in &shot.beat_ids {
        validate_id(beat_id, "beat_id")?;
        if !seen_beats.insert(beat_id.as_str()) {
            return Err(ShotPlanError::DuplicateReference {
                shot_id: shot.shot_id.clone(),
                reference: beat_id.clone(),
            });
        }
        match index.beats.get(beat_id.as_str()) {
            Some(beat) if beat.chunk_id == shot.chunk_id => {}
            _ => {
                return Err(ShotPlanError::UnknownBeat {
                    shot_id: shot.shot_id.clone(),
                    beat_id: beat_id.clone(),
                });
            }
        }
        let (beat_start, beat_end) = index.beat_local_ranges[beat_id.as_str()];
        let overlap_start = shot.local_frame_range.start().max(beat_start);
        let overlap_end = shot.local_frame_range.end().min(beat_end);
        if overlap_start >= overlap_end {
            return Err(ShotPlanError::BeatTemporalMismatch {
                shot_id: shot.shot_id.clone(),
                beat_id: beat_id.clone(),
                shot_start: shot.local_frame_range.start(),
                shot_end: shot.local_frame_range.end(),
                beat_start,
                beat_end,
            });
        }
        beat_intervals.push((beat_start, beat_end));
    }
    // The union of the listed beats (clipped to the shot) must cover
    // every frame of the shot, so a shot cannot claim beats that leave
    // part of its range outside the claimed action.
    beat_intervals.sort_unstable();
    let mut cursor = shot.local_frame_range.start();
    for (beat_start, beat_end) in &beat_intervals {
        let clipped_start = (*beat_start).max(shot.local_frame_range.start());
        let clipped_end = (*beat_end).min(shot.local_frame_range.end());
        if clipped_start > cursor {
            return Err(ShotPlanError::ShotBeatCoverageGap {
                shot_id: shot.shot_id.clone(),
                expected_start: cursor,
                actual_start: clipped_start,
            });
        }
        cursor = cursor.max(clipped_end);
        if cursor >= shot.local_frame_range.end() {
            break;
        }
    }
    if cursor < shot.local_frame_range.end() {
        return Err(ShotPlanError::ShotBeatCoverageGap {
            shot_id: shot.shot_id.clone(),
            expected_start: cursor,
            actual_start: shot.local_frame_range.end(),
        });
    }
    validate_id(&shot.location_id, "location_id")?;
    if !catalog.has_location(&shot.location_id) {
        return Err(ShotPlanError::UnresolvedReference {
            field: "location_id",
            reference: shot.location_id.clone(),
        });
    }
    if shot.asset_ids.is_empty() {
        return Err(ShotPlanError::EmptyAssets {
            shot_id: shot.shot_id.clone(),
        });
    }
    let mut seen_assets: BTreeSet<&str> = BTreeSet::new();
    for asset in &shot.asset_ids {
        validate_id(asset, "asset_id")?;
        if !seen_assets.insert(asset.as_str()) {
            return Err(ShotPlanError::DuplicateReference {
                shot_id: shot.shot_id.clone(),
                reference: asset.clone(),
            });
        }
        if !catalog.has_asset(asset) && !catalog.has_cast_member(asset) {
            return Err(ShotPlanError::UnresolvedReference {
                field: "asset_id",
                reference: asset.clone(),
            });
        }
    }
    let mut seen_actions: BTreeSet<&str> = BTreeSet::new();
    for action_id in &shot.covered_action_ids {
        validate_id(action_id, "action_id")?;
        if !seen_actions.insert(action_id.as_str()) {
            return Err(ShotPlanError::DuplicateReference {
                shot_id: shot.shot_id.clone(),
                reference: action_id.clone(),
            });
        }
        if !index.actions.contains_key(action_id.as_str()) {
            return Err(ShotPlanError::UnknownAction {
                shot_id: shot.shot_id.clone(),
                action_id: action_id.clone(),
            });
        }
    }
    for cue in &shot.line_cues {
        validate_id(&cue.cue_id, "cue_id")?;
        validate_id(&cue.speaker_id, "speaker_id")?;
        validate_text(&cue.text, "text")?;
        if !catalog.has_speaker(&cue.speaker_id) {
            return Err(ShotPlanError::UnresolvedReference {
                field: "speaker_id",
                reference: cue.speaker_id.clone(),
            });
        }
        if cue.local_range.start() < shot.local_frame_range.start()
            || cue.local_range.end() > shot.local_frame_range.end()
        {
            return Err(ShotPlanError::CueOutOfBounds {
                cue_id: cue.cue_id.clone(),
                shot_id: shot.shot_id.clone(),
            });
        }
        // The cue must belong to this shot's chunk and one of its
        // beats, and lie inside the owning beat's local range. An
        // unknown cue is left for the caller's orphan check.
        if let Some((_script_cue, owner_beat)) = index.cues.get(cue.cue_id.as_str()) {
            if shot.chunk_id != owner_beat.chunk_id
                || !shot.beat_ids.iter().any(|b| b == &owner_beat.beat_id)
            {
                return Err(ShotPlanError::CueOwnerMismatch {
                    cue_id: cue.cue_id.clone(),
                    shot_id: shot.shot_id.clone(),
                });
            }
            let (beat_start, beat_end) = index.beat_local_ranges[owner_beat.beat_id.as_str()];
            if cue.local_range.start() < beat_start || cue.local_range.end() > beat_end {
                return Err(ShotPlanError::CueOutOfBounds {
                    cue_id: cue.cue_id.clone(),
                    shot_id: shot.shot_id.clone(),
                });
            }
        }
    }
    shot.validate_camera()
}

/// Validate `plan` against `script` and `catalog`, then compile it
/// into a verified [`crate::EditTimeline`] through
/// [`assemble_edit_timeline`]. The returned plan is the caller's plan
/// normalized only by ownership; the edit is fully sorted, so permuted
/// chunk or shot orders compile to identical edits.
pub fn validate_and_compile_shot_plan(
    script: &ApprovedScript,
    catalog: &PinnedEntityCatalog,
    plan: &ShotPlan,
) -> Result<CompiledShotTimeline, ShotPlanError> {
    validate_shot_plan(script, catalog, plan)?;
    let mut chunk_outputs: Vec<ChunkOutput> = Vec::new();
    let mut previous_shot: Option<&PlannedShot> = None;
    for chunk in plan.sorted_chunks() {
        let shots = chunk.sorted_shots();
        let mut transitions: Vec<LocalTransition> = Vec::new();
        let mut voice_cues: Vec<LocalVoiceCue> = Vec::new();
        for shot in &shots {
            if let Some(prev) = previous_shot {
                let at = shot.local_frame_range.start();
                transitions.push(LocalTransition::new(
                    format!("transition:{}-{}", prev.shot_id, shot.shot_id),
                    TransitionKind::Cut,
                    at,
                    0,
                    prev.shot_id.clone(),
                    shot.shot_id.clone(),
                ));
            }
            previous_shot = Some(shot);
            for cue in &shot.line_cues {
                voice_cues.push(LocalVoiceCue::new(
                    cue.cue_id.clone(),
                    cue.speaker_id.clone(),
                    format!("line:{}", cue.cue_id),
                    shot.shot_id.clone(),
                    cue.local_range,
                    deterministic_content_hash(&cue.cue_id),
                ));
            }
        }
        let local_shots: Vec<LocalShotInterval> = shots
            .iter()
            .map(|shot| {
                LocalShotInterval::new(
                    shot.shot_id.clone(),
                    shot.beat_ids[0].clone(),
                    shot.local_frame_range,
                    shot.asset_ids.first().cloned(),
                )
            })
            .collect();
        chunk_outputs.push(ChunkOutput::new(
            chunk.chunk_id,
            chunk.frame_range,
            local_shots,
            transitions,
            voice_cues,
            Vec::new(),
        ));
    }
    let expected_chunk_count =
        u32::try_from(script.chunk_count()).map_err(|_| ShotPlanError::Overflow)?;
    let request = EditAssemblyRequest {
        expected_chunk_count,
        fps: script.fps(),
        edit_revision: plan.edit_revision,
        short_id: script.short_id.clone(),
        chunk_outputs,
    };
    let edit_timeline = assemble_edit_timeline(&request).map_err(ShotPlanError::EditTimeline)?;
    if u64::from(edit_timeline.total_frames) != u64::from(script.total_frames()) {
        return Err(ShotPlanError::ChunkRangeMismatch {
            chunk_id: ChunkId::new(expected_chunk_count),
            expected_start: 0,
            expected_end: script.total_frames(),
            actual_start: 0,
            actual_end: edit_timeline.total_frames,
        });
    }
    Ok(CompiledShotTimeline {
        shot_plan: plan.clone(),
        edit_timeline,
    })
}
