//! Chunk continuity handoff and bounded local repair (SLA-87).
//!
//! The chunk writer executes timed chunks `chunk:1..=N` in order with
//! the pinned Chunk 0 production bible and an adaptive plan. Each
//! chunk saves its exact ending facts, poses, prop states, unresolved
//! threads, and next required beat ([`ContinuityHandoff`]). Adjacent
//! boundaries — and cross-chunk dialogue repetition — are validated
//! fail-closed ([`validate_chunk_boundary`]). When a chunk contradicts
//! its predecessor, only that chunk is retried with the detected
//! [`BoundaryContradiction`]s as repair directives; unaffected chunks
//! are retained untouched and never re-run. Repairs stop cleanly at
//! [`ChunkRepairPolicy`] limits with
//! [`ChunkContinuityError::RepairLimitExceeded`].

use crate::{ChunkId, ChunkPlan, SetupChunk};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

fn escaped(s: &str) -> String {
    s.escape_debug().to_string()
}

fn has_forbidden_chars(value: &str) -> bool {
    value
        .chars()
        .any(|c| c.is_control() || c == '\u{2028}' || c == '\u{2029}')
}

fn check_id(value: &str, field: &'static str) -> Result<(), ChunkContinuityError> {
    if value.trim().is_empty() {
        return Err(ChunkContinuityError::EmptyIdentifier { field });
    }
    if has_forbidden_chars(value) {
        return Err(ChunkContinuityError::InvalidIdentifier {
            field,
            value: value.to_string(),
        });
    }
    Ok(())
}

fn check_label(value: &str, field: &'static str) -> Result<(), ChunkContinuityError> {
    if value.trim().is_empty() {
        return Err(ChunkContinuityError::EmptyIdentifier { field });
    }
    if has_forbidden_chars(value) {
        return Err(ChunkContinuityError::InvalidIdentifier {
            field,
            value: value.to_string(),
        });
    }
    Ok(())
}

fn check_text(value: &str, field: &'static str) -> Result<(), ChunkContinuityError> {
    if has_forbidden_chars(value) {
        return Err(ChunkContinuityError::InvalidIdentifier {
            field,
            value: value.to_string(),
        });
    }
    Ok(())
}

/// Structured, deterministic chunk-continuity rejection.
#[derive(Clone, Debug, PartialEq)]
pub enum ChunkContinuityError {
    EmptyIdentifier {
        field: &'static str,
    },
    InvalidIdentifier {
        field: &'static str,
        value: String,
    },
    InvalidValue {
        field: &'static str,
        value: String,
        reason: &'static str,
    },
    DuplicateEntityId {
        entity_id: String,
    },
    DuplicateBeatId {
        beat_id: String,
    },
    DuplicateChunkId {
        chunk_id: String,
    },
    /// `chunk:0` was placed where a timed chunk belongs.
    SetupChunkInTimedCut {
        chunk_id: String,
    },
    NonFinitePosition {
        character_id: String,
        component: usize,
    },
    EmptyPlan,
    EmptyChunkBeats {
        chunk_id: String,
    },
    ChunkOrderMismatch {
        position: usize,
        expected_index: u32,
        actual_index: u32,
        chunk_id: String,
    },
    ChunkIdMismatch {
        expected: ChunkId,
        actual: ChunkId,
    },
    UnknownChunk {
        chunk_id: ChunkId,
    },
    /// A planned timed chunk has no draft in the set.
    MissingChunk {
        chunk_id: ChunkId,
    },
    /// A draft exists for a chunk that is not in the plan.
    UnexpectedChunk {
        chunk_id: ChunkId,
    },
    CoveredBeatsMismatch {
        chunk_id: ChunkId,
        expected: Vec<String>,
        actual: Vec<String>,
    },
    /// The writer stopped making progress within the repair budget.
    /// `attempts` is the total number of writer calls made for the
    /// failing chunk (the initial call plus every repair retry).
    RepairLimitExceeded {
        chunk_id: ChunkId,
        attempts: usize,
        remaining_contradictions: Vec<BoundaryContradiction>,
        retained_valid_chunks: Vec<ChunkId>,
    },
    /// A repaired chunk now contradicts the following retained chunk.
    BoundaryValidationFailed {
        chunk_id: ChunkId,
        contradictions: Vec<BoundaryContradiction>,
    },
    /// Chunk 0 bible setup carries screen time.
    TimedSetup {
        reason: String,
    },
    WriterFailed {
        chunk_id: ChunkId,
        message: String,
    },
}

impl fmt::Display for ChunkContinuityError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyIdentifier { field } => write!(f, "empty identifier: {field}"),
            Self::InvalidIdentifier { field, value } => write!(
                f,
                "invalid identifier in {field} (control characters are forbidden): {}",
                escaped(value)
            ),
            Self::InvalidValue { field, value, reason } => write!(
                f,
                "invalid value for {field} ({reason}): {}",
                escaped(value)
            ),
            Self::DuplicateEntityId { entity_id } => {
                write!(f, "duplicate bible entity id: {}", escaped(entity_id))
            }
            Self::DuplicateBeatId { beat_id } => {
                write!(f, "duplicate beat id: {}", escaped(beat_id))
            }
            Self::DuplicateChunkId { chunk_id } => {
                write!(f, "duplicate chunk id: {}", escaped(chunk_id))
            }
            Self::SetupChunkInTimedCut { chunk_id } => write!(
                f,
                "setup {} must not appear as a timed chunk",
                escaped(chunk_id)
            ),
            Self::NonFinitePosition { character_id, component } => write!(
                f,
                "position component {component} of character {} must be finite",
                escaped(character_id)
            ),
            Self::EmptyPlan => {
                write!(f, "empty chunk plan: at least one timed chunk is required")
            }
            Self::EmptyChunkBeats { chunk_id } => {
                write!(f, "timed chunk {} has no beats", escaped(chunk_id))
            }
            Self::ChunkOrderMismatch {
                position,
                expected_index,
                actual_index,
                chunk_id,
            } => write!(
                f,
                "chunk at position {position} must be chunk:{expected_index}, \
                 got {} with index {actual_index}",
                escaped(chunk_id)
            ),
            Self::ChunkIdMismatch { expected, actual } => write!(
                f,
                "writer returned chunk {actual} for planned chunk {expected}"
            ),
            Self::UnknownChunk { chunk_id } => write!(f, "unknown chunk: {chunk_id}"),
            Self::MissingChunk { chunk_id } => {
                write!(f, "missing draft for planned chunk: {chunk_id}")
            }
            Self::UnexpectedChunk { chunk_id } => {
                write!(f, "unexpected draft for non-planned chunk: {chunk_id}")
            }
            Self::CoveredBeatsMismatch { chunk_id, expected, actual } => write!(
                f,
                "chunk {chunk_id} covered beats {actual:?} do not match the plan {expected:?}"
            ),
            Self::RepairLimitExceeded {
                chunk_id,
                attempts,
                remaining_contradictions,
                retained_valid_chunks,
            } => write!(
                f,
                "repair limit exceeded on {chunk_id} after {attempts} writer calls \
                 with {} remaining contradictions; retained valid chunks: {retained_valid_chunks:?}",
                remaining_contradictions.len()
            ),
            Self::BoundaryValidationFailed { chunk_id, contradictions } => write!(
                f,
                "boundary at {} failed validation with {} contradictions",
                chunk_id,
                contradictions.len()
            ),
            Self::TimedSetup { reason } => write!(f, "chunk:0 setup is invalid: {}", escaped(reason)),
            Self::WriterFailed { chunk_id, message } => {
                write!(f, "chunk writer failed on {chunk_id}: {}", escaped(message))
            }
        }
    }
}
impl std::error::Error for ChunkContinuityError {}

/// Which side of the frame a character occupies.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ScreenSide {
    Left,
    #[default]
    Center,
    Right,
}
impl ScreenSide {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Center => "center",
            Self::Right => "right",
        }
    }
    /// True for the `Left <-> Right` pair; `Center` is opposite neither.
    pub fn is_opposite_to(self, other: Self) -> bool {
        matches!(
            (self, other),
            (Self::Left, Self::Right) | (Self::Right, Self::Left)
        )
    }
}
impl fmt::Display for ScreenSide {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One character's pose at a chunk entry or exit.
#[derive(Clone, Debug, PartialEq)]
pub struct CharacterPoseState {
    pub character_id: String,
    pub location_id: String,
    pub screen_side: ScreenSide,
    pub position: [f64; 3],
    pub facing: String,
    pub pose_label: String,
}
impl CharacterPoseState {
    pub fn new(
        character_id: String,
        location_id: String,
        screen_side: ScreenSide,
        position: [f64; 3],
        facing: String,
        pose_label: String,
    ) -> Result<Self, ChunkContinuityError> {
        let pose = Self {
            character_id,
            location_id,
            screen_side,
            position,
            facing,
            pose_label,
        };
        pose.validate()?;
        Ok(pose)
    }
    pub fn validate(&self) -> Result<(), ChunkContinuityError> {
        check_id(&self.character_id, "character_id")?;
        check_id(&self.location_id, "location_id")?;
        check_label(&self.facing, "facing")?;
        check_label(&self.pose_label, "pose_label")?;
        for (component, value) in self.position.iter().enumerate() {
            if !value.is_finite() {
                return Err(ChunkContinuityError::NonFinitePosition {
                    character_id: self.character_id.clone(),
                    component,
                });
            }
        }
        Ok(())
    }
}

/// One prop's state at a chunk entry or exit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PropState {
    pub prop_id: String,
    pub holder_or_location: String,
    pub state_label: String,
    pub present: bool,
}
impl PropState {
    pub fn new(
        prop_id: String,
        holder_or_location: String,
        state_label: String,
        present: bool,
    ) -> Result<Self, ChunkContinuityError> {
        let state = Self {
            prop_id,
            holder_or_location,
            state_label,
            present,
        };
        state.validate()?;
        Ok(state)
    }
    pub fn validate(&self) -> Result<(), ChunkContinuityError> {
        check_id(&self.prop_id, "prop_id")?;
        check_label(&self.state_label, "state_label")?;
        if !self.holder_or_location.is_empty() {
            check_id(&self.holder_or_location, "holder_or_location")?;
        } else if self.present {
            return Err(ChunkContinuityError::InvalidValue {
                field: "holder_or_location",
                value: self.holder_or_location.clone(),
                reason: "a present prop must name a holder or location",
            });
        }
        Ok(())
    }
}

fn validate_fact_map(facts: &BTreeMap<String, String>) -> Result<(), ChunkContinuityError> {
    for (key, value) in facts {
        check_id(key, "fact_key")?;
        check_text(value, "fact_value")?;
    }
    Ok(())
}

fn validate_pose_map(
    poses: &BTreeMap<String, CharacterPoseState>,
) -> Result<(), ChunkContinuityError> {
    for (character_id, pose) in poses {
        check_id(character_id, "character_id")?;
        if pose.character_id != *character_id {
            return Err(ChunkContinuityError::InvalidValue {
                field: "character_id",
                value: pose.character_id.clone(),
                reason: "pose map key must equal the pose character_id",
            });
        }
        pose.validate()?;
    }
    Ok(())
}

fn validate_prop_map(props: &BTreeMap<String, PropState>) -> Result<(), ChunkContinuityError> {
    for (prop_id, state) in props {
        check_id(prop_id, "prop_id")?;
        if state.prop_id != *prop_id {
            return Err(ChunkContinuityError::InvalidValue {
                field: "prop_id",
                value: state.prop_id.clone(),
                reason: "prop map key must equal the prop state prop_id",
            });
        }
        state.validate()?;
    }
    Ok(())
}

fn validate_thread_set(threads: &BTreeSet<String>) -> Result<(), ChunkContinuityError> {
    for thread in threads {
        check_id(thread, "unresolved_thread")?;
    }
    Ok(())
}

/// Exact continuity state saved at a chunk exit (or at the bible, for
/// the entry state of `chunk:1`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ContinuityHandoff {
    pub ending_facts: BTreeMap<String, String>,
    pub character_poses: BTreeMap<String, CharacterPoseState>,
    pub prop_states: BTreeMap<String, PropState>,
    pub unresolved_threads: BTreeSet<String>,
    /// First beat id of the immediately following chunk. `None` only
    /// on the final chunk (or on a bible handoff with no successor
    /// named yet).
    pub next_required_beat_id: Option<String>,
}
impl ContinuityHandoff {
    pub fn new(
        ending_facts: BTreeMap<String, String>,
        character_poses: BTreeMap<String, CharacterPoseState>,
        prop_states: BTreeMap<String, PropState>,
        unresolved_threads: BTreeSet<String>,
        next_required_beat_id: Option<String>,
    ) -> Result<Self, ChunkContinuityError> {
        let handoff = Self {
            ending_facts,
            character_poses,
            prop_states,
            unresolved_threads,
            next_required_beat_id,
        };
        handoff.validate()?;
        Ok(handoff)
    }
    pub fn validate(&self) -> Result<(), ChunkContinuityError> {
        validate_fact_map(&self.ending_facts)?;
        validate_pose_map(&self.character_poses)?;
        validate_prop_map(&self.prop_states)?;
        validate_thread_set(&self.unresolved_threads)?;
        if let Some(beat_id) = &self.next_required_beat_id {
            check_id(beat_id, "next_required_beat_id")?;
        }
        Ok(())
    }
}

/// Normalize dialogue for repetition detection: lowercase, collapse
/// whitespace runs to single spaces, and strip trailing sentence
/// punctuation. Two lines with the same normalized text repeat each
/// other even when casing or final punctuation differs.
pub fn normalize_dialogue_text(text: &str) -> String {
    let collapsed = text
        .to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    collapsed
        .trim_end_matches(['.', '!', '?', ',', ';', ':'])
        .trim_end()
        .to_string()
}

/// One dialogue or narration line inside a chunk draft.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChunkDialogueLine {
    pub line_id: String,
    pub speaker_id: String,
    pub text: String,
    pub beat_id: String,
    /// An intentional callback or refrain may repeat earlier text
    /// without being a [`ContradictionKind::RepeatedLine`].
    pub is_intentional_callback: bool,
}
impl ChunkDialogueLine {
    pub fn new(
        line_id: String,
        speaker_id: String,
        text: String,
        beat_id: String,
        is_intentional_callback: bool,
    ) -> Result<Self, ChunkContinuityError> {
        let line = Self {
            line_id,
            speaker_id,
            text,
            beat_id,
            is_intentional_callback,
        };
        line.validate()?;
        Ok(line)
    }
    pub fn normalized_text(&self) -> String {
        normalize_dialogue_text(&self.text)
    }
    pub fn validate(&self) -> Result<(), ChunkContinuityError> {
        check_id(&self.line_id, "line_id")?;
        check_id(&self.speaker_id, "speaker_id")?;
        check_id(&self.beat_id, "beat_id")?;
        if self.text.trim().is_empty() {
            return Err(ChunkContinuityError::EmptyIdentifier { field: "text" });
        }
        check_text(&self.text, "text")?;
        Ok(())
    }
}

/// One timed chunk as written by the chunk writer, with the entry
/// state it assumes and its exact [`ContinuityHandoff`] at exit.
#[derive(Clone, Debug, PartialEq)]
pub struct ChunkDraft {
    pub chunk_id: ChunkId,
    pub covered_beat_ids: Vec<String>,
    pub entry_facts: BTreeMap<String, String>,
    pub entry_poses: BTreeMap<String, CharacterPoseState>,
    pub entry_prop_states: BTreeMap<String, PropState>,
    pub entry_unresolved_threads: BTreeSet<String>,
    /// True when the character visibly crosses the axis inside this
    /// chunk, so an entry pose on the opposite side is explained.
    pub has_screen_transition: bool,
    pub referenced_props: BTreeSet<String>,
    pub referenced_characters: BTreeSet<String>,
    pub dialogue_lines: Vec<ChunkDialogueLine>,
    pub exit_handoff: ContinuityHandoff,
}
impl ChunkDraft {
    pub fn validate(&self) -> Result<(), ChunkContinuityError> {
        if self.chunk_id.is_setup() {
            return Err(ChunkContinuityError::SetupChunkInTimedCut {
                chunk_id: self.chunk_id.to_string(),
            });
        }
        if self.covered_beat_ids.is_empty() {
            return Err(ChunkContinuityError::EmptyChunkBeats {
                chunk_id: self.chunk_id.to_string(),
            });
        }
        let mut seen_beats = BTreeSet::new();
        for beat_id in &self.covered_beat_ids {
            check_id(beat_id, "beat_id")?;
            if !seen_beats.insert(beat_id.clone()) {
                return Err(ChunkContinuityError::DuplicateBeatId {
                    beat_id: beat_id.clone(),
                });
            }
        }
        validate_fact_map(&self.entry_facts)?;
        validate_pose_map(&self.entry_poses)?;
        validate_prop_map(&self.entry_prop_states)?;
        validate_thread_set(&self.entry_unresolved_threads)?;
        self.exit_handoff.validate()?;
        for prop_id in &self.referenced_props {
            check_id(prop_id, "prop_id")?;
        }
        for character_id in &self.referenced_characters {
            check_id(character_id, "character_id")?;
        }
        for line in &self.dialogue_lines {
            line.validate()?;
            if !seen_beats.contains(&line.beat_id) {
                return Err(ChunkContinuityError::InvalidValue {
                    field: "beat_id",
                    value: line.beat_id.clone(),
                    reason: "dialogue line beat must be covered by its chunk",
                });
            }
        }
        Ok(())
    }
    pub fn first_beat_id(&self) -> Option<&str> {
        self.covered_beat_ids.first().map(String::as_str)
    }
}

/// Kind of a pinned Chunk 0 bible entity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BibleEntityKind {
    Character,
    Prop,
    Location,
}

/// One entity pinned by Chunk 0 (zero frames, explicitly untimed).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChunkBibleEntity {
    pub entity_id: String,
    pub kind: BibleEntityKind,
    pub label: String,
}
impl ChunkBibleEntity {
    pub fn new(
        entity_id: String,
        kind: BibleEntityKind,
        label: String,
    ) -> Result<Self, ChunkContinuityError> {
        let entity = Self {
            entity_id,
            kind,
            label,
        };
        entity.validate()?;
        Ok(entity)
    }
    pub fn validate(&self) -> Result<(), ChunkContinuityError> {
        check_id(&self.entity_id, "entity_id")?;
        check_label(&self.label, "entity_label")?;
        Ok(())
    }
}

/// Immutable Chunk 0 reference: pinned characters, props, and
/// locations plus the initial facts, poses, prop states, and
/// unresolved threads every timed chunk must continue from. The
/// setup chunk is untimed — zero frames.
#[derive(Clone, Debug, PartialEq)]
pub struct PinnedProductionBible {
    pub setup: SetupChunk,
    pub entities: Vec<ChunkBibleEntity>,
    pub initial_facts: BTreeMap<String, String>,
    pub initial_poses: BTreeMap<String, CharacterPoseState>,
    pub initial_prop_states: BTreeMap<String, PropState>,
    pub initial_unresolved_threads: BTreeSet<String>,
}
impl PinnedProductionBible {
    pub fn new(
        setup: SetupChunk,
        entities: Vec<ChunkBibleEntity>,
        initial_facts: BTreeMap<String, String>,
        initial_poses: BTreeMap<String, CharacterPoseState>,
        initial_prop_states: BTreeMap<String, PropState>,
        initial_unresolved_threads: BTreeSet<String>,
    ) -> Result<Self, ChunkContinuityError> {
        let bible = Self {
            setup,
            entities,
            initial_facts,
            initial_poses,
            initial_prop_states,
            initial_unresolved_threads,
        };
        bible.validate()?;
        Ok(bible)
    }
    pub fn validate(&self) -> Result<(), ChunkContinuityError> {
        self.setup
            .validate()
            .map_err(|err| ChunkContinuityError::TimedSetup {
                reason: err.to_string(),
            })?;
        let mut seen = BTreeSet::new();
        for entity in &self.entities {
            entity.validate()?;
            if !seen.insert(entity.entity_id.clone()) {
                return Err(ChunkContinuityError::DuplicateEntityId {
                    entity_id: entity.entity_id.clone(),
                });
            }
        }
        validate_fact_map(&self.initial_facts)?;
        validate_pose_map(&self.initial_poses)?;
        validate_prop_map(&self.initial_prop_states)?;
        validate_thread_set(&self.initial_unresolved_threads)?;
        let characters = self.character_ids();
        if !characters.is_empty() {
            for character_id in self.initial_poses.keys() {
                if !characters.contains(character_id) {
                    return Err(ChunkContinuityError::InvalidValue {
                        field: "character_id",
                        value: character_id.clone(),
                        reason: "initial pose character must be a pinned bible character",
                    });
                }
            }
        }
        let props = self.prop_ids();
        if !props.is_empty() {
            for prop_id in self.initial_prop_states.keys() {
                if !props.contains(prop_id) {
                    return Err(ChunkContinuityError::InvalidValue {
                        field: "prop_id",
                        value: prop_id.clone(),
                        reason: "initial prop state must be a pinned bible prop",
                    });
                }
            }
        }
        Ok(())
    }
    pub fn character_ids(&self) -> BTreeSet<String> {
        self.entities
            .iter()
            .filter(|e| e.kind == BibleEntityKind::Character)
            .map(|e| e.entity_id.clone())
            .collect()
    }
    pub fn prop_ids(&self) -> BTreeSet<String> {
        self.entities
            .iter()
            .filter(|e| e.kind == BibleEntityKind::Prop)
            .map(|e| e.entity_id.clone())
            .collect()
    }
    pub fn location_ids(&self) -> BTreeSet<String> {
        self.entities
            .iter()
            .filter(|e| e.kind == BibleEntityKind::Location)
            .map(|e| e.entity_id.clone())
            .collect()
    }
    pub fn has_character(&self, id: &str) -> bool {
        self.character_ids().contains(id)
    }
    pub fn has_prop(&self, id: &str) -> bool {
        self.prop_ids().contains(id)
    }
    /// The handoff a `chunk:1` draft must enter from. The next
    /// required beat is left unnamed; the engine names the first
    /// planned beat via [`Self::initial_handoff_with_next`].
    pub fn initial_handoff(&self) -> ContinuityHandoff {
        ContinuityHandoff {
            ending_facts: self.initial_facts.clone(),
            character_poses: self.initial_poses.clone(),
            prop_states: self.initial_prop_states.clone(),
            unresolved_threads: self.initial_unresolved_threads.clone(),
            next_required_beat_id: None,
        }
    }
    pub fn initial_handoff_with_next(&self, first_beat_id: &str) -> ContinuityHandoff {
        ContinuityHandoff {
            next_required_beat_id: Some(first_beat_id.to_string()),
            ..self.initial_handoff()
        }
    }
}

/// Strict bounded repair budget. `max_repairs_per_chunk` counts
/// retries after the initial writer call, so a chunk is called at
/// most `1 + max_repairs_per_chunk` times. `None` total means no
/// cross-chunk cap beyond the per-chunk cap.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ChunkRepairPolicy {
    pub max_repairs_per_chunk: usize,
    pub max_total_repairs: Option<usize>,
}
impl ChunkRepairPolicy {
    pub fn new(max_repairs_per_chunk: usize) -> Self {
        Self {
            max_repairs_per_chunk,
            max_total_repairs: None,
        }
    }
    pub fn with_total(max_repairs_per_chunk: usize, max_total_repairs: usize) -> Self {
        Self {
            max_repairs_per_chunk,
            max_total_repairs: Some(max_total_repairs),
        }
    }
    /// Repairs still allowed for one chunk given how many it used.
    pub fn per_chunk_allows(&self, used_for_chunk: usize) -> bool {
        used_for_chunk < self.max_repairs_per_chunk
    }
    pub fn total_allows(&self, used_total: usize) -> bool {
        self.max_total_repairs
            .is_none_or(|limit| used_total < limit)
    }
}
impl Default for ChunkRepairPolicy {
    fn default() -> Self {
        Self::new(2)
    }
}

/// What kind of local contradiction a boundary carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ContradictionKind {
    MissingProp,
    ReversedCharacterPosition,
    RepeatedLine,
    FactMismatch,
    PropStateMismatch,
    DroppedUnresolvedThread,
    NextBeatMismatch,
    MissingCharacter,
    UnknownCharacter,
    CoveredBeatsMismatch,
}
impl ContradictionKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::MissingProp => "missing-prop",
            Self::ReversedCharacterPosition => "reversed-character-position",
            Self::RepeatedLine => "repeated-line",
            Self::FactMismatch => "fact-mismatch",
            Self::PropStateMismatch => "prop-state-mismatch",
            Self::DroppedUnresolvedThread => "dropped-unresolved-thread",
            Self::NextBeatMismatch => "next-beat-mismatch",
            Self::MissingCharacter => "missing-character",
            Self::UnknownCharacter => "unknown-character",
            Self::CoveredBeatsMismatch => "covered-beats-mismatch",
        }
    }
}
impl fmt::Display for ContradictionKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One detected contradiction at the boundary into `chunk_id`, with
/// the subject it concerns and the expected versus actual values.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoundaryContradiction {
    pub kind: ContradictionKind,
    pub chunk_id: ChunkId,
    pub subject_id: String,
    pub detail: String,
    pub expected: Option<String>,
    pub actual: Option<String>,
}
impl BoundaryContradiction {
    pub fn new(
        kind: ContradictionKind,
        chunk_id: ChunkId,
        subject_id: String,
        detail: String,
        expected: Option<String>,
        actual: Option<String>,
    ) -> Self {
        Self {
            kind,
            chunk_id,
            subject_id,
            detail,
            expected,
            actual,
        }
    }
    pub fn kind(&self) -> ContradictionKind {
        self.kind
    }
}
impl fmt::Display for BoundaryContradiction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} on {} subject {}: {} (expected {}, got {})",
            self.kind,
            self.chunk_id,
            escaped(&self.subject_id),
            escaped(&self.detail),
            self.expected
                .as_deref()
                .map_or_else(|| "missing".to_string(), escaped),
            self.actual
                .as_deref()
                .map_or_else(|| "missing".to_string(), escaped)
        )
    }
}

fn facing_is_opposite(a: &str, b: &str) -> bool {
    let a = a.trim().to_lowercase();
    let b = b.trim().to_lowercase();
    matches!(
        (a.as_str(), b.as_str()),
        ("left", "right")
            | ("right", "left")
            | ("east", "west")
            | ("west", "east")
            | ("north", "south")
            | ("south", "north")
    )
}

/// Validate one adjacent boundary: `previous_handoff` (the bible
/// initial handoff for `chunk:1`, otherwise the verified exit
/// handoff of chunk `k`) against `draft` (chunk `k+1`), plus
/// cross-chunk dialogue repetition against every earlier line.
///
/// `is_first_chunk` marks the bible boundary, whose handoff names no
/// next beat. `expected_next_beat_id` is the first beat of the chunk
/// after `draft`, or `None` when `draft` is the final chunk, so a
/// final chunk carrying `Some(..)` exit beat is a mismatch. Returns
/// every contradiction found, deduplicated by kind and subject, in
/// deterministic order. An empty result means the boundary holds.
pub fn validate_chunk_boundary(
    bible: &PinnedProductionBible,
    previous_handoff: &ContinuityHandoff,
    draft: &ChunkDraft,
    prior_dialogue_lines: &[ChunkDialogueLine],
    is_first_chunk: bool,
    expected_next_beat_id: Option<&str>,
) -> Vec<BoundaryContradiction> {
    let mut out: Vec<BoundaryContradiction> = Vec::new();
    let mut seen: BTreeSet<(ContradictionKind, String)> = BTreeSet::new();
    let mut push = |kind: ContradictionKind,
                    subject: &str,
                    detail: &str,
                    expected: Option<String>,
                    actual: Option<String>| {
        if seen.insert((kind, subject.to_string())) {
            out.push(BoundaryContradiction {
                kind,
                chunk_id: draft.chunk_id,
                subject_id: subject.to_string(),
                detail: detail.to_string(),
                expected,
                actual,
            });
        }
    };

    // Next required beat: previous exit must name this chunk's first
    // beat, and this chunk's exit must name the following first beat.
    if !is_first_chunk {
        let first = draft.first_beat_id().map(str::to_string);
        if previous_handoff.next_required_beat_id != first {
            push(
                ContradictionKind::NextBeatMismatch,
                &draft.chunk_id.to_string(),
                "previous exit next_required_beat_id must equal this chunk's first beat",
                previous_handoff.next_required_beat_id.clone(),
                first,
            );
        }
    }
    let expected_next = expected_next_beat_id.map(str::to_string);
    if draft.exit_handoff.next_required_beat_id != expected_next {
        push(
            ContradictionKind::NextBeatMismatch,
            &draft.chunk_id.to_string(),
            "exit next_required_beat_id must equal the following chunk's first beat (None only on the final chunk)",
            expected_next,
            draft.exit_handoff.next_required_beat_id.clone(),
        );
    }

    // Facts: every exited fact re-enters unchanged; no invented keys.
    for (key, expected) in &previous_handoff.ending_facts {
        match draft.entry_facts.get(key) {
            Some(actual) if actual == expected => {}
            other => push(
                ContradictionKind::FactMismatch,
                key,
                "entry fact must carry over the previous exit fact",
                Some(expected.clone()),
                other.cloned(),
            ),
        }
    }
    for (key, actual) in &draft.entry_facts {
        if !previous_handoff.ending_facts.contains_key(key) {
            push(
                ContradictionKind::FactMismatch,
                key,
                "entry fact invents a key absent from the previous exit facts",
                None,
                Some(actual.clone()),
            );
        }
    }

    // Unresolved threads: none may vanish at a boundary.
    for thread in &previous_handoff.unresolved_threads {
        if !draft.entry_unresolved_threads.contains(thread) {
            push(
                ContradictionKind::DroppedUnresolvedThread,
                thread,
                "unresolved thread dropped at the boundary without resolution",
                Some(thread.clone()),
                None,
            );
        }
    }

    // Props: present props must carry over, unknown props are unpinned.
    // A prop invented in a previous chunk's exit handoff must never
    // become trusted state: when the bible pins props, only those
    // pinned ids are known. The previous-handoff fallback applies
    // only to a bible that pins no props at all (mirroring
    // `PinnedProductionBible::validate`).
    let bible_props = bible.prop_ids();
    let bible_pins_props = !bible_props.is_empty();
    let known_prop = |prop_id: &str| -> bool {
        if bible_pins_props {
            bible_props.contains(prop_id)
        } else {
            previous_handoff.prop_states.contains_key(prop_id)
        }
    };
    for (prop_id, prev_state) in &previous_handoff.prop_states {
        match draft.entry_prop_states.get(prop_id) {
            None => {
                if prev_state.present {
                    push(
                        ContradictionKind::MissingProp,
                        prop_id,
                        "prop present at the previous exit is missing at this entry",
                        Some(prop_id.clone()),
                        None,
                    );
                } else {
                    push(
                        ContradictionKind::PropStateMismatch,
                        prop_id,
                        "prop state dropped at the boundary",
                        Some(prev_state.state_label.clone()),
                        None,
                    );
                }
            }
            Some(entry) => {
                if prev_state.present && !entry.present {
                    push(
                        ContradictionKind::MissingProp,
                        prop_id,
                        "prop present at the previous exit is absent at this entry",
                        Some(prop_id.clone()),
                        Some(entry.state_label.clone()),
                    );
                } else if entry.present != prev_state.present {
                    push(
                        ContradictionKind::PropStateMismatch,
                        prop_id,
                        "prop presence changed at the boundary without explanation",
                        Some(prev_state.state_label.clone()),
                        Some(entry.state_label.clone()),
                    );
                } else if prev_state.present
                    && (entry.holder_or_location != prev_state.holder_or_location
                        || entry.state_label != prev_state.state_label)
                {
                    push(
                        ContradictionKind::PropStateMismatch,
                        prop_id,
                        "entry prop holder or state contradicts the previous exit",
                        Some(format!(
                            "{}:{}",
                            prev_state.holder_or_location, prev_state.state_label
                        )),
                        Some(format!(
                            "{}:{}",
                            entry.holder_or_location, entry.state_label
                        )),
                    );
                }
            }
        }
    }
    for prop_id in draft.entry_prop_states.keys() {
        if !known_prop(prop_id) {
            push(
                ContradictionKind::MissingProp,
                prop_id,
                "entry prop is not a pinned bible prop (unpinned prop)",
                None,
                Some(prop_id.clone()),
            );
        }
    }
    for prop_id in &draft.referenced_props {
        if !known_prop(prop_id) {
            push(
                ContradictionKind::MissingProp,
                prop_id,
                "referenced prop is not a pinned bible prop (unpinned prop)",
                None,
                Some(prop_id.clone()),
            );
        } else if previous_handoff
            .prop_states
            .get(prop_id)
            .is_some_and(|s| s.present)
            && !draft
                .entry_prop_states
                .get(prop_id)
                .is_some_and(|s| s.present)
        {
            push(
                ContradictionKind::MissingProp,
                prop_id,
                "referenced prop was present at the previous exit but missing at this entry",
                Some(prop_id.clone()),
                None,
            );
        }
    }
    // Exit props must also be pinned: an unpinned prop invented in
    // this chunk's exit handoff must be rejected here, never trusted
    // as the next chunk's entry state.
    for prop_id in draft.exit_handoff.prop_states.keys() {
        let pinned = if bible_pins_props {
            bible_props.contains(prop_id)
        } else {
            previous_handoff.prop_states.contains_key(prop_id)
                || draft.entry_prop_states.contains_key(prop_id)
        };
        if !pinned {
            push(
                ContradictionKind::MissingProp,
                prop_id,
                "exit prop is not a pinned bible prop (unpinned prop invented in exit_handoff)",
                None,
                Some(prop_id.clone()),
            );
        }
    }

    // Characters: poses carry over; a same-location entry flip of
    // screen side, facing, or world-x sign is a reversal.
    let bible_characters = bible.character_ids();
    let known_character = |character_id: &str| -> bool {
        bible_characters.contains(character_id)
            || previous_handoff.character_poses.contains_key(character_id)
    };
    for (character_id, prev_pose) in &previous_handoff.character_poses {
        match draft.entry_poses.get(character_id) {
            None => push(
                ContradictionKind::MissingCharacter,
                character_id,
                "character present at the previous exit is missing at this entry",
                Some(character_id.clone()),
                None,
            ),
            Some(entry) => {
                if draft.has_screen_transition || entry.location_id != prev_pose.location_id {
                    continue;
                }
                let reversal = if entry.screen_side.is_opposite_to(prev_pose.screen_side) {
                    Some(format!(
                        "screen side {} -> {}",
                        prev_pose.screen_side, entry.screen_side
                    ))
                } else if facing_is_opposite(&prev_pose.facing, &entry.facing) {
                    Some(format!("facing {} -> {}", prev_pose.facing, entry.facing))
                } else if prev_pose.position[0] * entry.position[0] < 0.0 {
                    Some(format!(
                        "world x {} -> {}",
                        prev_pose.position[0], entry.position[0]
                    ))
                } else {
                    None
                };
                if let Some(detail) = reversal {
                    push(
                        ContradictionKind::ReversedCharacterPosition,
                        character_id,
                        &detail,
                        Some(format!(
                            "{}:{}:{:?}",
                            prev_pose.screen_side, prev_pose.facing, prev_pose.position
                        )),
                        Some(format!(
                            "{}:{}:{:?}",
                            entry.screen_side, entry.facing, entry.position
                        )),
                    );
                }
            }
        }
    }
    for character_id in draft.entry_poses.keys() {
        if !known_character(character_id) {
            push(
                ContradictionKind::UnknownCharacter,
                character_id,
                "entry character is unknown to the bible and the previous handoff",
                None,
                Some(character_id.clone()),
            );
        }
    }
    for character_id in &draft.referenced_characters {
        if !known_character(character_id) {
            push(
                ContradictionKind::UnknownCharacter,
                character_id,
                "referenced character is unknown to the bible and the previous handoff",
                None,
                Some(character_id.clone()),
            );
        }
    }

    // Dialogue: no reused line id, and no repeated normalized text
    // unless the later line is an intentional callback or refrain.
    let prior_ids: BTreeSet<&str> = prior_dialogue_lines
        .iter()
        .map(|l| l.line_id.as_str())
        .collect();
    let prior_texts: BTreeSet<String> = prior_dialogue_lines
        .iter()
        .map(|l| l.normalized_text())
        .collect();
    let mut seen_ids: BTreeSet<&str> = BTreeSet::new();
    let mut seen_texts: BTreeSet<String> = BTreeSet::new();
    for line in &draft.dialogue_lines {
        let normalized = line.normalized_text();
        let id_repeated =
            prior_ids.contains(line.line_id.as_str()) || seen_ids.contains(line.line_id.as_str());
        let text_repeated = !line.is_intentional_callback
            && (prior_texts.contains(&normalized) || seen_texts.contains(&normalized));
        if id_repeated || text_repeated {
            push(
                ContradictionKind::RepeatedLine,
                &line.line_id,
                "dialogue line repeats an earlier line id or normalized text",
                None,
                Some(normalized.clone()),
            );
        }
        seen_ids.insert(line.line_id.as_str());
        seen_texts.insert(normalized);
    }

    out
}

/// Validate every adjacent boundary of a complete draft set against
/// the bible and plan order. Drafts may arrive in any order; they
/// are sorted by chunk index first. Returns all contradictions.
///
/// The draft set must be complete: every planned timed chunk
/// (`chunk:1..=N`) must have exactly one draft, and no draft may
/// belong to a chunk outside the plan. A missing planned chunk, an
/// unexpected extra chunk, or a duplicate draft is a clean
/// [`ChunkContinuityError`] instead of a silently skipped boundary.
pub fn validate_all_boundaries(
    bible: &PinnedProductionBible,
    plan: &ChunkPlan,
    drafts: &[ChunkDraft],
) -> Result<Vec<BoundaryContradiction>, ChunkContinuityError> {
    let planned_ids: BTreeSet<ChunkId> = plan.chunks.iter().map(|c| c.chunk_id).collect();
    let mut seen_ids: BTreeSet<ChunkId> = BTreeSet::new();
    for draft in drafts {
        if !seen_ids.insert(draft.chunk_id) {
            return Err(ChunkContinuityError::DuplicateChunkId {
                chunk_id: draft.chunk_id.to_string(),
            });
        }
    }
    for planned in &plan.chunks {
        if !seen_ids.contains(&planned.chunk_id) {
            return Err(ChunkContinuityError::MissingChunk {
                chunk_id: planned.chunk_id,
            });
        }
    }
    for draft in drafts {
        if !planned_ids.contains(&draft.chunk_id) {
            return Err(ChunkContinuityError::UnexpectedChunk {
                chunk_id: draft.chunk_id,
            });
        }
    }
    let mut sorted: Vec<&ChunkDraft> = drafts.iter().collect();
    sorted.sort_by_key(|d| d.chunk_id.index());
    let mut out = Vec::new();
    let mut prior_lines: Vec<ChunkDialogueLine> = Vec::new();
    let mut previous = bible.initial_handoff();
    for (position, planned) in plan.chunks.iter().enumerate() {
        let Some(draft) = sorted.iter().find(|d| d.chunk_id == planned.chunk_id) else {
            return Err(ChunkContinuityError::MissingChunk {
                chunk_id: planned.chunk_id,
            });
        };
        let expected_next = plan
            .chunks
            .get(position + 1)
            .and_then(|next| next.beat_ids.first())
            .map(String::as_str);
        out.extend(validate_chunk_boundary(
            bible,
            &previous,
            draft,
            &prior_lines,
            position == 0,
            expected_next,
        ));
        previous = draft.exit_handoff.clone();
        prior_lines.extend(draft.dialogue_lines.iter().cloned());
    }
    Ok(out)
}

/// One writer invocation for one planned timed chunk.
#[derive(Clone, Debug, PartialEq)]
pub struct ChunkWriterRequest {
    pub bible: PinnedProductionBible,
    pub planned_chunk: crate::PlannedChunk,
    pub is_final_chunk: bool,
    /// First beat of the following planned chunk, `None` on the last.
    pub expected_next_beat_id: Option<String>,
    /// Verified handoff the chunk must enter from: the bible initial
    /// handoff for `chunk:1`, else the previous chunk's exit handoff.
    pub previous_handoff: ContinuityHandoff,
    /// Every dialogue line from every earlier verified chunk.
    pub prior_dialogue_lines: Vec<ChunkDialogueLine>,
    /// Contradictions detected on the previous attempt of this same
    /// chunk. Empty on the first attempt.
    pub repair_directives: Vec<BoundaryContradiction>,
    /// 1-based writer attempt number for this chunk.
    pub attempt: usize,
}

/// The chunk-writer role: expand one assigned timed chunk. The
/// production implementation is a model call; tests use fakes.
/// Implementations must honor `repair_directives` on retry attempts.
pub trait ChunkScriptWriter {
    fn write_chunk(
        &mut self,
        request: &ChunkWriterRequest,
    ) -> Result<ChunkDraft, ChunkContinuityError>;
}

/// One failed writer attempt and the contradictions it produced.
#[derive(Clone, Debug, PartialEq)]
pub struct RepairAttemptRecord {
    pub chunk_id: ChunkId,
    /// 1-based writer attempt number that produced these findings.
    pub attempt: usize,
    pub contradictions: Vec<BoundaryContradiction>,
}
impl RepairAttemptRecord {
    pub fn kinds(&self) -> Vec<ContradictionKind> {
        self.contradictions.iter().map(|c| c.kind).collect()
    }
    pub fn has_kind(&self, kind: ContradictionKind) -> bool {
        self.contradictions.iter().any(|c| c.kind == kind)
    }
}

/// Verified outcome of a full execution, or of a single-chunk repair.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ChunkExecutionReport {
    pub chunks: Vec<ChunkDraft>,
    pub writer_calls_per_chunk: BTreeMap<ChunkId, usize>,
    pub repair_history: Vec<RepairAttemptRecord>,
    pub total_writer_calls: usize,
}
impl ChunkExecutionReport {
    pub fn calls_for(&self, chunk_id: ChunkId) -> usize {
        self.writer_calls_per_chunk
            .get(&chunk_id)
            .copied()
            .unwrap_or(0)
    }
    pub fn chunk(&self, chunk_id: ChunkId) -> Option<&ChunkDraft> {
        self.chunks.iter().find(|c| c.chunk_id == chunk_id)
    }
    pub fn total_repairs(&self) -> usize {
        self.repair_history.len()
    }
}

/// Outcome of repairing exactly one affected chunk in a draft set.
#[derive(Clone, Debug, PartialEq)]
pub struct AffectedChunkRepairReport {
    pub target_chunk_id: ChunkId,
    pub writer_calls: usize,
    pub repair_history: Vec<RepairAttemptRecord>,
    pub repaired_draft: ChunkDraft,
}

/// Bounded section-local repair coordinator. Executes timed chunks
/// in plan order, retries only the contradicting chunk, retains
/// every unaffected chunk untouched, and stops at the policy limit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ContinuityExecutionEngine {
    pub policy: ChunkRepairPolicy,
}
impl ContinuityExecutionEngine {
    pub fn new(policy: ChunkRepairPolicy) -> Self {
        Self { policy }
    }

    /// Execute the writer across `chunk:1..=N` in order.
    pub fn execute(
        &self,
        writer: &mut dyn ChunkScriptWriter,
        bible: &PinnedProductionBible,
        plan: &ChunkPlan,
    ) -> Result<ChunkExecutionReport, ChunkContinuityError> {
        bible.validate()?;
        validate_chunk_plan(plan)?;
        let mut report = ChunkExecutionReport::default();
        let mut previous = bible
            .initial_handoff_with_next(plan.chunks[0].beat_ids.first().map_or("", String::as_str));
        let mut prior_lines: Vec<ChunkDialogueLine> = Vec::new();
        let mut retained_ids: Vec<ChunkId> = Vec::new();
        let mut total_repairs_used: usize = 0;

        for (position, planned) in plan.chunks.iter().enumerate() {
            let is_final = position + 1 == plan.chunks.len();
            let expected_next = plan
                .chunks
                .get(position + 1)
                .and_then(|next| next.beat_ids.first())
                .cloned();
            let mut directives: Vec<BoundaryContradiction> = Vec::new();
            let mut repairs_used: usize = 0;
            let mut attempts: usize = 0;
            let accepted = loop {
                attempts += 1;
                report.total_writer_calls += 1;
                *report
                    .writer_calls_per_chunk
                    .entry(planned.chunk_id)
                    .or_insert(0) += 1;
                let request = ChunkWriterRequest {
                    bible: bible.clone(),
                    planned_chunk: planned.clone(),
                    is_final_chunk: is_final,
                    expected_next_beat_id: expected_next.clone(),
                    previous_handoff: previous.clone(),
                    prior_dialogue_lines: prior_lines.clone(),
                    repair_directives: directives.clone(),
                    attempt: attempts,
                };
                let draft = writer.write_chunk(&request)?;
                validate_written_draft(&draft, planned)?;
                let contradictions = validate_chunk_boundary(
                    bible,
                    &previous,
                    &draft,
                    &prior_lines,
                    position == 0,
                    expected_next.as_deref(),
                );
                if contradictions.is_empty() {
                    break draft;
                }
                report.repair_history.push(RepairAttemptRecord {
                    chunk_id: planned.chunk_id,
                    attempt: attempts,
                    contradictions: contradictions.clone(),
                });
                if !self.policy.per_chunk_allows(repairs_used)
                    || !self.policy.total_allows(total_repairs_used)
                {
                    return Err(ChunkContinuityError::RepairLimitExceeded {
                        chunk_id: planned.chunk_id,
                        attempts,
                        remaining_contradictions: contradictions,
                        retained_valid_chunks: retained_ids,
                    });
                }
                repairs_used += 1;
                total_repairs_used += 1;
                directives = contradictions;
            };
            previous = accepted.exit_handoff.clone();
            prior_lines.extend(accepted.dialogue_lines.iter().cloned());
            retained_ids.push(accepted.chunk_id);
            report.chunks.push(accepted);
        }
        Ok(report)
    }

    /// Repair only `target_chunk_id` inside an existing draft set:
    /// re-validate its boundary, retry the writer for that chunk
    /// alone under the policy, and replace it only when the target
    /// boundary and the following boundary both hold. Every other
    /// draft is retained byte-for-byte.
    pub fn repair_affected_chunk(
        &self,
        writer: &mut dyn ChunkScriptWriter,
        bible: &PinnedProductionBible,
        plan: &ChunkPlan,
        drafts: &mut [ChunkDraft],
        target_chunk_id: ChunkId,
    ) -> Result<AffectedChunkRepairReport, ChunkContinuityError> {
        bible.validate()?;
        validate_chunk_plan(plan)?;
        if target_chunk_id.is_setup() {
            return Err(ChunkContinuityError::SetupChunkInTimedCut {
                chunk_id: target_chunk_id.to_string(),
            });
        }
        let position = plan
            .chunks
            .iter()
            .position(|c| c.chunk_id == target_chunk_id)
            .ok_or(ChunkContinuityError::UnknownChunk {
                chunk_id: target_chunk_id,
            })?;
        let planned = &plan.chunks[position];
        let draft_index = drafts
            .iter()
            .position(|d| d.chunk_id == target_chunk_id)
            .ok_or(ChunkContinuityError::UnknownChunk {
                chunk_id: target_chunk_id,
            })?;
        let previous = if position == 0 {
            bible.initial_handoff_with_next(planned.beat_ids.first().map_or("", String::as_str))
        } else {
            let prev_id = plan.chunks[position - 1].chunk_id;
            drafts
                .iter()
                .find(|d| d.chunk_id == prev_id)
                .map(|d| d.exit_handoff.clone())
                .ok_or(ChunkContinuityError::UnknownChunk { chunk_id: prev_id })?
        };
        let mut prior_lines: Vec<ChunkDialogueLine> = Vec::new();
        for earlier in plan.chunks[..position].iter() {
            if let Some(d) = drafts.iter().find(|d| d.chunk_id == earlier.chunk_id) {
                prior_lines.extend(d.dialogue_lines.iter().cloned());
            }
        }
        let is_final = position + 1 == plan.chunks.len();
        let expected_next = plan
            .chunks
            .get(position + 1)
            .and_then(|next| next.beat_ids.first())
            .cloned();
        let current = drafts[draft_index].clone();
        current.validate()?;
        let mut initial = validate_chunk_boundary(
            bible,
            &previous,
            &current,
            &prior_lines,
            position == 0,
            expected_next.as_deref(),
        );
        // (1) Off-plan beat coverage is never a valid no-op: the
        // existing draft must cover exactly the planned beat
        // sequence for this chunk before it can be accepted.
        if current.covered_beat_ids != planned.beat_ids {
            initial.push(BoundaryContradiction {
                kind: ContradictionKind::CoveredBeatsMismatch,
                chunk_id: target_chunk_id,
                subject_id: target_chunk_id.to_string(),
                detail: "covered_beat_ids must equal the planned beat sequence for this chunk"
                    .to_string(),
                expected: Some(format!("{:?}", planned.beat_ids)),
                actual: Some(format!("{:?}", current.covered_beat_ids)),
            });
        }
        // (4) A draft that satisfies `prev -> target` can still
        // contradict `target -> next`. Validate the downstream
        // boundary against the retained next chunk before any no-op.
        if let Some(next_planned) = plan.chunks.get(position + 1) {
            if let Some(next_draft) = drafts.iter().find(|d| d.chunk_id == next_planned.chunk_id) {
                let mut next_prior: Vec<ChunkDialogueLine> = Vec::new();
                for earlier in plan.chunks[..=position].iter() {
                    let source = if earlier.chunk_id == target_chunk_id {
                        Some(&current)
                    } else {
                        drafts.iter().find(|d| d.chunk_id == earlier.chunk_id)
                    };
                    if let Some(source) = source {
                        next_prior.extend(source.dialogue_lines.iter().cloned());
                    }
                }
                let next_expected = plan
                    .chunks
                    .get(position + 2)
                    .and_then(|n| n.beat_ids.first())
                    .map(String::as_str);
                let downstream = validate_chunk_boundary(
                    bible,
                    &current.exit_handoff,
                    next_draft,
                    &next_prior,
                    false,
                    next_expected,
                );
                for mut contradiction in downstream {
                    contradiction.chunk_id = target_chunk_id;
                    if !initial.iter().any(|e| {
                        e.kind == contradiction.kind
                            && e.subject_id == contradiction.subject_id
                            && e.chunk_id == contradiction.chunk_id
                    }) {
                        initial.push(contradiction);
                    }
                }
            }
        }
        // Cross-chunk repeated lines against ALL retained chunks,
        // including chunks after the target that the incoming and
        // downstream checks alone would attribute to the later chunk.
        for line in &current.dialogue_lines {
            for other in drafts.iter().filter(|d| d.chunk_id != target_chunk_id) {
                let other_position = plan
                    .chunks
                    .iter()
                    .position(|c| c.chunk_id == other.chunk_id)
                    .unwrap_or(usize::MAX);
                for other_line in &other.dialogue_lines {
                    let id_repeated = line.line_id == other_line.line_id;
                    let later_is_callback = if other_position > position {
                        other_line.is_intentional_callback
                    } else {
                        line.is_intentional_callback
                    };
                    let text_repeated = !later_is_callback
                        && line.normalized_text() == other_line.normalized_text();
                    if (id_repeated || text_repeated)
                        && !initial.iter().any(|e| {
                            e.kind == ContradictionKind::RepeatedLine
                                && e.subject_id == line.line_id
                        })
                    {
                        initial.push(BoundaryContradiction {
                            kind: ContradictionKind::RepeatedLine,
                            chunk_id: target_chunk_id,
                            subject_id: line.line_id.clone(),
                            detail: "dialogue line repeats a line in another retained chunk"
                                .to_string(),
                            expected: None,
                            actual: Some(line.normalized_text()),
                        });
                    }
                }
            }
        }
        if initial.is_empty() {
            return Ok(AffectedChunkRepairReport {
                target_chunk_id,
                writer_calls: 0,
                repair_history: Vec::new(),
                repaired_draft: current,
            });
        }
        let mut history = vec![RepairAttemptRecord {
            chunk_id: target_chunk_id,
            attempt: 0,
            contradictions: initial.clone(),
        }];
        let mut directives = initial;
        let mut repairs_used = 0usize;
        let mut attempts = 0usize;
        let retained_ids: Vec<ChunkId> = drafts
            .iter()
            .map(|d| d.chunk_id)
            .filter(|id| *id != target_chunk_id)
            .collect();
        let repaired = loop {
            if !self.policy.per_chunk_allows(repairs_used) {
                return Err(ChunkContinuityError::RepairLimitExceeded {
                    chunk_id: target_chunk_id,
                    attempts,
                    remaining_contradictions: directives,
                    retained_valid_chunks: retained_ids,
                });
            }
            repairs_used += 1;
            attempts += 1;
            let request = ChunkWriterRequest {
                bible: bible.clone(),
                planned_chunk: planned.clone(),
                is_final_chunk: is_final,
                expected_next_beat_id: expected_next.clone(),
                previous_handoff: previous.clone(),
                prior_dialogue_lines: prior_lines.clone(),
                repair_directives: directives.clone(),
                attempt: attempts,
            };
            let draft = writer.write_chunk(&request)?;
            validate_written_draft(&draft, planned)?;
            let contradictions = validate_chunk_boundary(
                bible,
                &previous,
                &draft,
                &prior_lines,
                position == 0,
                expected_next.as_deref(),
            );
            if contradictions.is_empty() {
                break draft;
            }
            history.push(RepairAttemptRecord {
                chunk_id: target_chunk_id,
                attempt: attempts,
                contradictions: contradictions.clone(),
            });
            directives = contradictions;
        };
        // The following retained chunk must still enter cleanly.
        if let Some(next_planned) = plan.chunks.get(position + 1) {
            if let Some(next_draft) = drafts.iter().find(|d| d.chunk_id == next_planned.chunk_id) {
                let mut next_prior = prior_lines.clone();
                next_prior.extend(repaired.dialogue_lines.iter().cloned());
                let next_expected = plan
                    .chunks
                    .get(position + 2)
                    .and_then(|n| n.beat_ids.first())
                    .map(String::as_str);
                let downstream = validate_chunk_boundary(
                    bible,
                    &repaired.exit_handoff,
                    next_draft,
                    &next_prior,
                    false,
                    next_expected,
                );
                if !downstream.is_empty() {
                    return Err(ChunkContinuityError::BoundaryValidationFailed {
                        chunk_id: next_planned.chunk_id,
                        contradictions: downstream,
                    });
                }
            }
        }
        drafts[draft_index] = repaired.clone();
        Ok(AffectedChunkRepairReport {
            target_chunk_id,
            writer_calls: attempts,
            repair_history: history,
            repaired_draft: repaired,
        })
    }
}

/// Convenience wrapper over [`ContinuityExecutionEngine::execute`].
pub fn execute_chunk_script(
    writer: &mut dyn ChunkScriptWriter,
    bible: &PinnedProductionBible,
    plan: &ChunkPlan,
    policy: ChunkRepairPolicy,
) -> Result<ChunkExecutionReport, ChunkContinuityError> {
    ContinuityExecutionEngine::new(policy).execute(writer, bible, plan)
}

fn validate_chunk_plan(plan: &ChunkPlan) -> Result<(), ChunkContinuityError> {
    plan.setup
        .validate()
        .map_err(|err| ChunkContinuityError::TimedSetup {
            reason: err.to_string(),
        })?;
    if plan.chunks.is_empty() {
        return Err(ChunkContinuityError::EmptyPlan);
    }
    let mut seen_chunks = BTreeSet::new();
    let mut seen_beats = BTreeSet::new();
    for (position, planned) in plan.chunks.iter().enumerate() {
        if planned.chunk_id.is_setup() || planned.index == 0 {
            return Err(ChunkContinuityError::SetupChunkInTimedCut {
                chunk_id: planned.chunk_id.to_string(),
            });
        }
        if !seen_chunks.insert(planned.chunk_id) {
            return Err(ChunkContinuityError::DuplicateChunkId {
                chunk_id: planned.chunk_id.to_string(),
            });
        }
        let expected_index =
            u32::try_from(position + 1).map_err(|_| ChunkContinuityError::EmptyPlan)?;
        if planned.index != expected_index || planned.chunk_id.index() != expected_index {
            return Err(ChunkContinuityError::ChunkOrderMismatch {
                position,
                expected_index,
                actual_index: planned.index,
                chunk_id: planned.chunk_id.to_string(),
            });
        }
        if planned.beat_ids.is_empty() {
            return Err(ChunkContinuityError::EmptyChunkBeats {
                chunk_id: planned.chunk_id.to_string(),
            });
        }
        for beat_id in &planned.beat_ids {
            check_id(beat_id, "beat_id")?;
            if !seen_beats.insert(beat_id.clone()) {
                return Err(ChunkContinuityError::DuplicateBeatId {
                    beat_id: beat_id.clone(),
                });
            }
        }
    }
    Ok(())
}

fn validate_written_draft(
    draft: &ChunkDraft,
    planned: &crate::PlannedChunk,
) -> Result<(), ChunkContinuityError> {
    if draft.chunk_id != planned.chunk_id {
        return Err(ChunkContinuityError::ChunkIdMismatch {
            expected: planned.chunk_id,
            actual: draft.chunk_id,
        });
    }
    draft.validate()?;
    if draft.covered_beat_ids != planned.beat_ids {
        return Err(ChunkContinuityError::CoveredBeatsMismatch {
            chunk_id: planned.chunk_id,
            expected: planned.beat_ids.clone(),
            actual: draft.covered_beat_ids.clone(),
        });
    }
    Ok(())
}
