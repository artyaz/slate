//! Adaptive, complexity-driven story-beat chunk planning (SLA-59).
//!
//! The planner partitions an ordered outline into uneven timed chunks.
//! There is no fixed frame-length slicing: a chunk ends when the next
//! beat would exceed the context-token, dialogue, complexity,
//! location-change, or planned-model-call budget, or at the end of the
//! outline. When a split is forced, the planner prefers a natural
//! scene/location/dramatic boundary that does not cut a dialogue turn
//! group, then any boundary outside a dialogue turn group (backtracking
//! to before the turn group rather than slicing mid-exchange), and only
//! splits inside a dialogue turn group when the fitting range is entirely
//! inside one group — which can only happen when that group itself
//! exceeds the budget.
//!
//! Every beat appears exactly once, in outline order. A single beat that
//! alone exceeds a per-chunk cap may still be planned as its own chunk
//! when its work fits within the allowed number of model calls (the work
//! is split across calls, foundations §1 step 3); if even that many calls
//! cannot cover the beat, planning is rejected. Chunk boundaries never
//! derive from model-call counts: `planned_model_calls` is recorded on
//! each chunk as workload metadata, while all frame ranges and the
//! [`ShortTimeline`] duration derive only from beat frame ranges and fps.

use crate::{
    BeatId, BeatSegment, ChunkId, Fps, FrameRange, ShortTimeline, TimedChunk, TimelineError,
};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// Model calls can cover at most this many estimated shots each.
pub const MAX_SHOTS_PER_MODEL_CALL: u32 = 4;
/// Complexity points charged per unique cast member in a chunk.
pub const CAST_COMPLEXITY_WEIGHT: u64 = 10;
/// Complexity points charged per location change inside a chunk.
pub const LOCATION_CHANGE_COMPLEXITY_WEIGHT: u64 = 10;

fn escaped(s: &str) -> String {
    s.escape_debug().to_string()
}

/// Per-chunk budgets for the planner. Every cap must be positive.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ChunkPlanningBudget {
    pub max_context_tokens_per_chunk: u32,
    pub max_complexity_per_chunk: u32,
    pub max_dialogue_words_per_chunk: u32,
    pub max_location_changes_per_chunk: u32,
    pub max_model_calls_per_chunk: u32,
}
impl ChunkPlanningBudget {
    /// Validating constructor: every cap must be greater than zero.
    pub fn new(
        max_context_tokens_per_chunk: u32,
        max_complexity_per_chunk: u32,
        max_dialogue_words_per_chunk: u32,
        max_location_changes_per_chunk: u32,
        max_model_calls_per_chunk: u32,
    ) -> Result<Self, ChunkPlanError> {
        let budget = Self {
            max_context_tokens_per_chunk,
            max_complexity_per_chunk,
            max_dialogue_words_per_chunk,
            max_location_changes_per_chunk,
            max_model_calls_per_chunk,
        };
        budget.validate()?;
        Ok(budget)
    }
    pub fn validate(&self) -> Result<(), ChunkPlanError> {
        for (field, value) in [
            (
                "max_context_tokens_per_chunk",
                self.max_context_tokens_per_chunk,
            ),
            ("max_complexity_per_chunk", self.max_complexity_per_chunk),
            (
                "max_dialogue_words_per_chunk",
                self.max_dialogue_words_per_chunk,
            ),
            (
                "max_location_changes_per_chunk",
                self.max_location_changes_per_chunk,
            ),
            ("max_model_calls_per_chunk", self.max_model_calls_per_chunk),
        ] {
            if value == 0 {
                return Err(ChunkPlanError::ZeroBudget { field });
            }
        }
        Ok(())
    }
}

/// One outline beat with its production-complexity estimates.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutlineBeat {
    pub beat_id: String,
    pub scene_id: String,
    pub location_id: String,
    pub frame_range: FrameRange,
    pub dialogue_turn_group: Option<String>,
    pub estimated_context_tokens: u32,
    pub dialogue_word_count: u32,
    pub cast_ids: Vec<String>,
    pub estimated_shots: u32,
    pub shot_complexity_score: u32,
    pub is_natural_boundary_after: bool,
    pub entry_state: BTreeMap<String, String>,
    pub exit_state: BTreeMap<String, String>,
}

/// Outline input to [`plan_chunks`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoryOutlineInput {
    pub fps: Fps,
    pub beats: Vec<OutlineBeat>,
    pub budget: ChunkPlanningBudget,
}

/// Why a planned chunk ends where it does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SplitReason {
    /// The chunk ends at the last outline beat.
    EndOfOutline,
    /// The chunk ends at a flagged natural dramatic boundary.
    NaturalBoundary,
    /// The chunk ends where the scene changes.
    SceneChange,
    /// The chunk ends where the location changes.
    LocationChange,
    /// The next beat would exceed a budget; this boundary is the latest
    /// fitting beat boundary.
    BudgetLimit,
    /// The planner backtracked to before a dialogue turn group rather
    /// than splitting inside the exchange.
    DialogueTurnBoundary,
    /// The chunk splits inside a dialogue turn group because the group
    /// itself exceeds the budget. No beat is duplicated or dropped.
    DialogueGroupExceeded,
}

/// One planned timed chunk: an exact slice of outline beats.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlannedChunk {
    pub chunk_id: ChunkId,
    pub index: u32,
    pub beat_ids: Vec<String>,
    pub frame_range: FrameRange,
    pub estimated_tokens: u32,
    pub dialogue_words: u32,
    pub estimated_shots: u32,
    pub complexity_score: u32,
    pub location_changes: u32,
    pub unique_cast_ids: BTreeSet<String>,
    /// Workload metadata only. Runtime is never derived from this.
    pub planned_model_calls: u32,
    pub split_reason: SplitReason,
    pub entry_state: BTreeMap<String, String>,
    pub exit_state: BTreeMap<String, String>,
}
impl PlannedChunk {
    pub fn frame_count(&self) -> u32 {
        self.frame_range.len()
    }
    pub fn beat_count(&self) -> usize {
        self.beat_ids.len()
    }
}

/// A complete chunk plan validated against [`ShortTimeline`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChunkPlan {
    pub setup: crate::SetupChunk,
    pub chunks: Vec<PlannedChunk>,
    pub validated_timeline: ShortTimeline,
}
impl ChunkPlan {
    pub fn chunk_count(&self) -> usize {
        self.chunks.len()
    }
    pub fn total_frames(&self) -> u32 {
        self.validated_timeline.total_frames()
    }
    /// True when the concatenated planned beat ids equal the outline
    /// beat ids exactly once, in order.
    pub fn every_beat_present_once(&self, outline_beat_ids: &[String]) -> bool {
        let planned: Vec<&str> = self
            .chunks
            .iter()
            .flat_map(|c| c.beat_ids.iter().map(String::as_str))
            .collect();
        planned.len() == outline_beat_ids.len()
            && planned
                .iter()
                .zip(outline_beat_ids.iter())
                .all(|(a, b)| *a == b.as_str())
    }
}

/// Structured, deterministic chunk-planning rejection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChunkPlanError {
    EmptyOutline,
    ZeroBudget {
        field: &'static str,
    },
    EmptyIdentifier {
        field: &'static str,
    },
    InvalidIdentifier {
        field: &'static str,
        value: String,
    },
    InvalidStateKey {
        beat_id: String,
        key: String,
    },
    DuplicateBeatId {
        beat_id: String,
    },
    Gap {
        beat_index: usize,
        beat_id: String,
        expected_start: u32,
        actual_start: u32,
    },
    Overlap {
        beat_index: usize,
        beat_id: String,
        cursor: u32,
        actual_start: u32,
    },
    DurationExceeded {
        total_frames: u64,
        fps: u32,
        max_frames: u64,
    },
    /// One beat alone needs more model calls than the budget allows.
    BeatExceedsBudget {
        beat_id: String,
        estimated_context_tokens: u32,
        dialogue_word_count: u32,
        complexity_score: u32,
        required_model_calls: u32,
        max_model_calls_per_chunk: u32,
    },
    Overflow,
    Timeline(TimelineError),
}
impl fmt::Display for ChunkPlanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyOutline => write!(f, "empty outline: at least one beat is required"),
            Self::ZeroBudget { field } => write!(f, "budget cap {field} must be > 0"),
            Self::EmptyIdentifier { field } => write!(f, "empty identifier: {field}"),
            Self::InvalidIdentifier { field, value } => write!(
                f,
                "invalid identifier in {field} (control characters are forbidden): {}",
                escaped(value)
            ),
            Self::InvalidStateKey { beat_id, key } => write!(
                f,
                "invalid state key in beat {}: {}",
                escaped(beat_id),
                escaped(key)
            ),
            Self::DuplicateBeatId { beat_id } => {
                write!(f, "duplicate beat id: {}", escaped(beat_id))
            }
            Self::Gap {
                beat_index,
                beat_id,
                expected_start,
                actual_start,
            } => write!(
                f,
                "gap before beat {} ({}) in outline: expected start {expected_start}, got {actual_start}",
                beat_index,
                escaped(beat_id)
            ),
            Self::Overlap {
                beat_index,
                beat_id,
                cursor,
                actual_start,
            } => write!(
                f,
                "overlap before beat {} ({}): frame {cursor} already covered, range starts {actual_start}",
                beat_index,
                escaped(beat_id)
            ),
            Self::DurationExceeded {
                total_frames,
                fps,
                max_frames,
            } => write!(
                f,
                "duration {total_frames} frames at {fps} fps exceeds {max_frames} frames (300s)"
            ),
            Self::BeatExceedsBudget {
                beat_id,
                estimated_context_tokens,
                dialogue_word_count,
                complexity_score,
                required_model_calls,
                max_model_calls_per_chunk,
            } => write!(
                f,
                "beat {} alone needs {required_model_calls} model calls \
                 (tokens={estimated_context_tokens}, dialogue_words={dialogue_word_count}, \
                 complexity={complexity_score}) but the budget allows \
                 {max_model_calls_per_chunk} per chunk",
                escaped(beat_id)
            ),
            Self::Overflow => write!(f, "chunk planning arithmetic overflow"),
            Self::Timeline(err) => write!(f, "planned chunks do not validate as a timeline: {err}"),
        }
    }
}
impl std::error::Error for ChunkPlanError {}
impl From<TimelineError> for ChunkPlanError {
    fn from(err: TimelineError) -> Self {
        Self::Timeline(err)
    }
}

fn ceil_div(value: u64, divisor: u64) -> u64 {
    if value == 0 {
        0
    } else {
        value / divisor + u64::from(!value.is_multiple_of(divisor))
    }
}

fn to_u32(value: u64) -> Result<u32, ChunkPlanError> {
    u32::try_from(value).map_err(|_| ChunkPlanError::Overflow)
}

/// Running aggregates over a candidate beat slice.
#[derive(Clone, Debug, Default)]
struct Aggregates {
    tokens: u64,
    dialogue_words: u64,
    estimated_shots: u64,
    shot_complexity: u64,
    cast: BTreeSet<String>,
    location_changes: u64,
    beats: usize,
}
impl Aggregates {
    fn add(
        &mut self,
        prev_location: Option<&str>,
        beat: &OutlineBeat,
    ) -> Result<(), ChunkPlanError> {
        self.tokens = self
            .tokens
            .checked_add(u64::from(beat.estimated_context_tokens))
            .ok_or(ChunkPlanError::Overflow)?;
        self.dialogue_words = self
            .dialogue_words
            .checked_add(u64::from(beat.dialogue_word_count))
            .ok_or(ChunkPlanError::Overflow)?;
        self.estimated_shots = self
            .estimated_shots
            .checked_add(u64::from(beat.estimated_shots))
            .ok_or(ChunkPlanError::Overflow)?;
        self.shot_complexity = self
            .shot_complexity
            .checked_add(u64::from(beat.shot_complexity_score))
            .ok_or(ChunkPlanError::Overflow)?;
        for cast in &beat.cast_ids {
            self.cast.insert(cast.clone());
        }
        if let Some(prev) = prev_location {
            if prev != beat.location_id {
                self.location_changes = self
                    .location_changes
                    .checked_add(1)
                    .ok_or(ChunkPlanError::Overflow)?;
            }
        }
        self.beats += 1;
        Ok(())
    }
    /// Weighted complexity: dialogue words + shot complexity points +
    /// estimated shots + unique-cast weight + location-change weight.
    fn complexity(&self) -> Result<u64, ChunkPlanError> {
        let cast_points = u64::try_from(self.cast.len())
            .ok()
            .and_then(|n| n.checked_mul(CAST_COMPLEXITY_WEIGHT))
            .ok_or(ChunkPlanError::Overflow)?;
        let location_points = self
            .location_changes
            .checked_mul(LOCATION_CHANGE_COMPLEXITY_WEIGHT)
            .ok_or(ChunkPlanError::Overflow)?;
        self.dialogue_words
            .checked_add(self.shot_complexity)
            .and_then(|v| v.checked_add(self.estimated_shots))
            .and_then(|v| v.checked_add(cast_points))
            .and_then(|v| v.checked_add(location_points))
            .ok_or(ChunkPlanError::Overflow)
    }
    fn planned_model_calls(&self, budget: &ChunkPlanningBudget) -> Result<u32, ChunkPlanError> {
        let by_tokens = ceil_div(self.tokens, u64::from(budget.max_context_tokens_per_chunk));
        let by_dialogue = ceil_div(
            self.dialogue_words,
            u64::from(budget.max_dialogue_words_per_chunk),
        );
        let by_complexity = ceil_div(
            self.complexity()?,
            u64::from(budget.max_complexity_per_chunk),
        );
        let by_shots = ceil_div(self.estimated_shots, u64::from(MAX_SHOTS_PER_MODEL_CALL));
        let calls = by_tokens
            .max(by_dialogue)
            .max(by_complexity)
            .max(by_shots)
            .max(1);
        to_u32(calls)
    }
    /// Whether this slice fits the chunk budgets. A single beat is
    /// allowed to exceed per-chunk caps when its work fits within the
    /// allowed model calls; multi-beat slices must fit every cap.
    fn fits(&self, budget: &ChunkPlanningBudget) -> Result<bool, ChunkPlanError> {
        if self.beats == 1 {
            return Ok(self.planned_model_calls(budget)? <= budget.max_model_calls_per_chunk);
        }
        Ok(
            self.tokens <= u64::from(budget.max_context_tokens_per_chunk)
                && self.dialogue_words <= u64::from(budget.max_dialogue_words_per_chunk)
                && self.complexity()? <= u64::from(budget.max_complexity_per_chunk)
                && self.location_changes <= u64::from(budget.max_location_changes_per_chunk)
                && self.planned_model_calls(budget)? <= budget.max_model_calls_per_chunk,
        )
    }
}

/// Complexity score of a beat slice under the documented weights.
pub fn complexity_score_for(beats: &[OutlineBeat]) -> Result<u32, ChunkPlanError> {
    let mut agg = Aggregates::default();
    let mut prev: Option<&str> = None;
    for beat in beats {
        agg.add(prev, beat)?;
        prev = Some(&beat.location_id);
    }
    to_u32(agg.complexity()?)
}

/// Planned model calls for a beat slice under `budget` (workload only).
pub fn planned_model_calls_for(
    beats: &[OutlineBeat],
    budget: &ChunkPlanningBudget,
) -> Result<u32, ChunkPlanError> {
    budget.validate()?;
    let mut agg = Aggregates::default();
    let mut prev: Option<&str> = None;
    for beat in beats {
        agg.add(prev, beat)?;
        prev = Some(&beat.location_id);
    }
    agg.planned_model_calls(budget)
}

fn validate_identifier(value: &str, field: &'static str) -> Result<(), ChunkPlanError> {
    if value.trim().is_empty() {
        return Err(ChunkPlanError::EmptyIdentifier { field });
    }
    if value
        .chars()
        .any(|c| c.is_control() || c == '\u{2028}' || c == '\u{2029}')
    {
        return Err(ChunkPlanError::InvalidIdentifier {
            field,
            value: value.to_string(),
        });
    }
    Ok(())
}

fn validate_state_map(
    beat_id: &str,
    state: &BTreeMap<String, String>,
) -> Result<(), ChunkPlanError> {
    for key in state.keys() {
        if key.trim().is_empty()
            || key
                .chars()
                .any(|c| c.is_control() || c == '\u{2028}' || c == '\u{2029}')
        {
            return Err(ChunkPlanError::InvalidStateKey {
                beat_id: beat_id.to_string(),
                key: key.clone(),
            });
        }
    }
    Ok(())
}

fn validate_outline(outline: &StoryOutlineInput) -> Result<(), ChunkPlanError> {
    outline.budget.validate()?;
    if outline.beats.is_empty() {
        return Err(ChunkPlanError::EmptyOutline);
    }
    if outline.fps.value() == 0 {
        return Err(ChunkPlanError::Timeline(TimelineError::InvalidFps {
            value: 0,
        }));
    }
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    let mut cursor: u32 = 0;
    for (index, beat) in outline.beats.iter().enumerate() {
        validate_identifier(&beat.beat_id, "beat_id")?;
        validate_identifier(&beat.scene_id, "scene_id")?;
        validate_identifier(&beat.location_id, "location_id")?;
        if let Some(group) = &beat.dialogue_turn_group {
            validate_identifier(group, "dialogue_turn_group")?;
        }
        for cast in &beat.cast_ids {
            validate_identifier(cast, "cast_ids")?;
        }
        validate_state_map(&beat.beat_id, &beat.entry_state)?;
        validate_state_map(&beat.beat_id, &beat.exit_state)?;
        if !seen.insert(beat.beat_id.as_str()) {
            return Err(ChunkPlanError::DuplicateBeatId {
                beat_id: beat.beat_id.clone(),
            });
        }
        let start = beat.frame_range.start();
        if start > cursor {
            return Err(ChunkPlanError::Gap {
                beat_index: index,
                beat_id: beat.beat_id.clone(),
                expected_start: cursor,
                actual_start: start,
            });
        }
        if start < cursor {
            return Err(ChunkPlanError::Overlap {
                beat_index: index,
                beat_id: beat.beat_id.clone(),
                cursor,
                actual_start: start,
            });
        }
        cursor = beat.frame_range.end();
    }
    let total = u64::from(cursor);
    let max_frames = outline.fps.max_frames();
    if total == 0 {
        return Err(ChunkPlanError::EmptyOutline);
    }
    if total > max_frames {
        return Err(ChunkPlanError::DurationExceeded {
            total_frames: total,
            fps: outline.fps.value(),
            max_frames,
        });
    }
    // Every beat alone must be coverable within the model-call budget.
    for beat in &outline.beats {
        let mut agg = Aggregates::default();
        agg.add(None, beat)?;
        let required = agg.planned_model_calls(&outline.budget)?;
        if required > outline.budget.max_model_calls_per_chunk {
            return Err(ChunkPlanError::BeatExceedsBudget {
                beat_id: beat.beat_id.clone(),
                estimated_context_tokens: beat.estimated_context_tokens,
                dialogue_word_count: beat.dialogue_word_count,
                complexity_score: to_u32(agg.complexity()?)?,
                required_model_calls: required,
                max_model_calls_per_chunk: outline.budget.max_model_calls_per_chunk,
            });
        }
    }
    Ok(())
}

fn splits_dialogue_group(beats: &[OutlineBeat], split: usize) -> bool {
    if split == 0 || split >= beats.len() {
        return false;
    }
    match (
        &beats[split - 1].dialogue_turn_group,
        &beats[split].dialogue_turn_group,
    ) {
        (Some(prev), Some(next)) => prev == next,
        _ => false,
    }
}

fn is_natural_boundary(beats: &[OutlineBeat], split: usize) -> bool {
    if split == 0 || split > beats.len() {
        return false;
    }
    if split == beats.len() {
        return beats[split - 1].is_natural_boundary_after;
    }
    let prev = &beats[split - 1];
    let next = &beats[split];
    prev.is_natural_boundary_after
        || prev.scene_id != next.scene_id
        || prev.location_id != next.location_id
}

/// Choose the split position in `start+1..=fitting_end` when adding the
/// beat at `fitting_end` would exceed a budget.
fn choose_split(beats: &[OutlineBeat], start: usize, fitting_end: usize) -> usize {
    let candidates: Vec<usize> = (start + 1..=fitting_end).collect();
    let non_splitting: Vec<usize> = candidates
        .iter()
        .copied()
        .filter(|&p| !splits_dialogue_group(beats, p))
        .collect();
    if non_splitting.is_empty() {
        // Every candidate cuts the same dialogue group, which spans the
        // whole fitting range: the group itself exceeds the budget.
        return fitting_end;
    }
    let natural: Vec<usize> = non_splitting
        .iter()
        .copied()
        .filter(|&p| is_natural_boundary(beats, p))
        .collect();
    if let Some(&latest_natural) = natural.last() {
        return latest_natural;
    }
    *non_splitting.last().expect("non-empty checked above")
}

fn classify_split(beats: &[OutlineBeat], split: usize, fitting_end: usize) -> SplitReason {
    if split >= beats.len() {
        return SplitReason::EndOfOutline;
    }
    if splits_dialogue_group(beats, split) {
        return SplitReason::DialogueGroupExceeded;
    }
    if split < fitting_end && splits_dialogue_group(beats, fitting_end) {
        return SplitReason::DialogueTurnBoundary;
    }
    let prev = &beats[split - 1];
    let next = &beats[split];
    if prev.location_id != next.location_id {
        return SplitReason::LocationChange;
    }
    if prev.scene_id != next.scene_id {
        return SplitReason::SceneChange;
    }
    if prev.is_natural_boundary_after {
        return SplitReason::NaturalBoundary;
    }
    SplitReason::BudgetLimit
}

fn aggregates_for(beats: &[OutlineBeat]) -> Result<Aggregates, ChunkPlanError> {
    let mut agg = Aggregates::default();
    let mut prev: Option<&str> = None;
    for beat in beats {
        agg.add(prev, beat)?;
        prev = Some(&beat.location_id);
    }
    Ok(agg)
}

/// Plan `outline` into adaptive, uneven timed chunks.
///
/// Greedy accumulation with dialogue-aware backtracking (see module
/// docs). The result always carries a [`ShortTimeline`] built from the
/// planned chunks, so every successful plan satisfies the 300-second
/// contiguous timeline invariant by construction.
pub fn plan_chunks(outline: &StoryOutlineInput) -> Result<ChunkPlan, ChunkPlanError> {
    validate_outline(outline)?;
    let beats = &outline.beats;
    let budget = &outline.budget;
    let mut ranges: Vec<(usize, usize, SplitReason)> = Vec::new();
    let mut start = 0usize;
    while start < beats.len() {
        // Largest fitting exclusive end for a chunk starting at `start`.
        let mut fitting_end = start + 1;
        let mut agg = aggregates_for(&beats[start..fitting_end])?;
        while fitting_end < beats.len() {
            let mut candidate = agg.clone();
            candidate.add(
                Some(&beats[fitting_end - 1].location_id),
                &beats[fitting_end],
            )?;
            if candidate.fits(budget)? {
                agg = candidate;
                fitting_end += 1;
            } else {
                break;
            }
        }
        if fitting_end >= beats.len() {
            ranges.push((start, beats.len(), SplitReason::EndOfOutline));
            break;
        }
        let split = choose_split(beats, start, fitting_end);
        let reason = classify_split(beats, split, fitting_end);
        ranges.push((start, split, reason));
        start = split;
    }

    let mut planned: Vec<PlannedChunk> = Vec::new();
    let mut timed: Vec<TimedChunk> = Vec::new();
    let mut prev_exit: Option<BTreeMap<String, String>> = None;
    for (position, &(slice_start, slice_end, reason)) in ranges.iter().enumerate() {
        let slice = &beats[slice_start..slice_end];
        let agg = aggregates_for(slice)?;
        let index = u32::try_from(position + 1).map_err(|_| ChunkPlanError::Overflow)?;
        // Entry state: on a continuity-consistent outline this equals the
        // first beat's entry state; the previous chunk's exit values are
        // carried over verbatim so adjacent chunks always reconcile.
        let mut entry_state = slice[0].entry_state.clone();
        if let Some(prev) = &prev_exit {
            for (key, value) in prev {
                entry_state.insert(key.clone(), value.clone());
            }
        }
        let exit_state = slice[slice.len() - 1].exit_state.clone();
        let frame_range = FrameRange::new(
            slice[0].frame_range.start(),
            slice[slice.len() - 1].frame_range.end(),
        )
        .map_err(|_| ChunkPlanError::Overflow)?;
        let planned_calls = agg.planned_model_calls(budget)?;
        let chunk = PlannedChunk {
            chunk_id: ChunkId::timed(index)?,
            index,
            beat_ids: slice.iter().map(|b| b.beat_id.clone()).collect(),
            frame_range,
            estimated_tokens: to_u32(agg.tokens)?,
            dialogue_words: to_u32(agg.dialogue_words)?,
            estimated_shots: to_u32(agg.estimated_shots)?,
            complexity_score: to_u32(agg.complexity()?)?,
            location_changes: to_u32(agg.location_changes)?,
            unique_cast_ids: agg.cast.clone(),
            planned_model_calls: planned_calls,
            split_reason: reason,
            entry_state: entry_state.clone(),
            exit_state: exit_state.clone(),
        };
        let segments: Vec<BeatSegment> = slice
            .iter()
            .map(|b| {
                Ok(BeatSegment::new(
                    BeatId::new(b.beat_id.clone()).map_err(|_| ChunkPlanError::Overflow)?,
                    b.frame_range,
                ))
            })
            .collect::<Result<Vec<_>, ChunkPlanError>>()?;
        timed.push(TimedChunk::new(
            chunk.chunk_id,
            index,
            frame_range,
            segments,
            entry_state,
            exit_state.clone(),
            planned_calls,
        )?);
        prev_exit = Some(exit_state);
        planned.push(chunk);
    }

    // Every-beat-exactly-once invariant, verified before publication.
    let outline_ids: Vec<String> = beats.iter().map(|b| b.beat_id.clone()).collect();
    let plan_ids: Vec<String> = planned
        .iter()
        .flat_map(|c| c.beat_ids.iter().cloned())
        .collect();
    if plan_ids != outline_ids {
        return Err(ChunkPlanError::Overflow);
    }
    let setup = crate::SetupChunk::untimed();
    let validated_timeline = ShortTimeline::with_setup(setup, outline.fps, timed)?;
    Ok(ChunkPlan {
        setup,
        chunks: planned,
        validated_timeline,
    })
}
