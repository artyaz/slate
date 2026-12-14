//! Pure domain core for Slate: validated identities, integer frame time,
//! continuity rules, permission checks, and spend state.
//!
//! This crate has **zero external dependencies** (`std` only). It contains no
//! framework, database, network, subprocess, filesystem, clock, or random
//! code. See `docs/architecture/rust-modules.md`.

#![forbid(unsafe_code)]

mod chunk_continuity;
mod chunk_planner;
mod edit_timeline;
mod identity;
mod pose_evaluator;
mod shot;
mod shot_plan;
mod time;
mod timeline;

pub use chunk_continuity::*;
pub use chunk_planner::*;
pub use edit_timeline::*;
pub use identity::*;
pub use pose_evaluator::*;
pub use shot::*;
pub use shot_plan::*;
pub use time::*;
pub use timeline::*;

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// Domain construction and validation rejection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DomainError {
    InvalidFrameRange {
        start: u32,
        end: u32,
    },
    InvalidFps {
        value: u32,
    },
    EmptyIdentifier {
        field: &'static str,
    },
    InvalidIdentifier {
        field: &'static str,
    },
    RevisionOverflow,
    InvalidContentHash {
        hash: String,
    },
    DurationExceeded {
        frames: u32,
        fps: u32,
        max_frames: u64,
    },
    EmptyCut,
    Gap {
        expected_start: u32,
        actual_start: u32,
    },
    Overlap {
        cursor: u32,
        range_start: u32,
    },
    DuplicateBeatId {
        beat_id: String,
    },
    UnknownSpeaker {
        speaker_id: String,
    },
    Chunk0HasScreenTime {
        frame_count: u32,
        has_speech: bool,
        has_captions: bool,
    },
    ToolDenied {
        tool: String,
    },
    InvalidReservationTransition {
        from: String,
        to: String,
    },
}
fn escaped(s: &str) -> String {
    s.escape_debug().to_string()
}
impl fmt::Display for DomainError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidFrameRange { start, end } => {
                write!(f, "invalid frame range [{start}, {end}): start must be < end")
            }
            Self::InvalidFps { value } => write!(f, "invalid fps {value}: must be > 0"),
            Self::EmptyIdentifier { field } => write!(f, "empty identifier: {field}"),
            Self::InvalidIdentifier { field } => {
                write!(f, "invalid identifier (control characters are forbidden): {field}")
            }
            Self::RevisionOverflow => write!(f, "revision overflow at u64::MAX"),
            Self::InvalidContentHash { hash } => {
                write!(f, "invalid content hash (need 64 lowercase hex): {}", escaped(hash))
            }
            Self::DurationExceeded { frames, fps, max_frames } => write!(
                f,
                "duration {frames} frames at {fps} fps exceeds {max_frames} frames (300s)"
            ),
            Self::EmptyCut => write!(f, "empty cut: duration must be > 0 frames"),
            Self::Gap { expected_start, actual_start } => {
                write!(f, "gap in timeline: expected start {expected_start}, got {actual_start}")
            }
            Self::Overlap { cursor, range_start } => write!(
                f,
                "overlapping frame ranges: frame {cursor} already covered, range starts {range_start}"
            ),
            Self::DuplicateBeatId { beat_id } => write!(f, "duplicate beat id: {}", escaped(beat_id)),
            Self::UnknownSpeaker { speaker_id } => write!(f, "unknown speaker: {}", escaped(speaker_id)),
            Self::Chunk0HasScreenTime { frame_count, has_speech, has_captions } => write!(
                f,
                "Chunk 0 is untimed setup and must have zero screen time \
                 (frames={frame_count}, speech={has_speech}, captions={has_captions})"
            ),
            Self::ToolDenied { tool } => write!(f, "tool denied by default-deny policy: {}", escaped(tool)),
            Self::InvalidReservationTransition { from, to } => {
                write!(f, "invalid spend reservation transition {} -> {}", escaped(from), escaped(to))
            }
        }
    }
}
impl std::error::Error for DomainError {}

/// Monotonic revision (CAS version / pinned input revision).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Revision(u64);
impl Revision {
    pub fn new(value: u64) -> Self {
        Self(value)
    }
    pub fn value(&self) -> u64 {
        self.0
    }
    pub fn next(&self) -> Result<Self, DomainError> {
        self.0
            .checked_add(1)
            .map(Self)
            .ok_or(DomainError::RevisionOverflow)
    }
}

/// Fencing token for one dispatch lease, minted by the run store.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct LeaseToken(u64);
impl LeaseToken {
    pub fn new(value: u64) -> Self {
        Self(value)
    }
    pub fn value(&self) -> u64 {
        self.0
    }
}

/// Voice revision pin.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct VoiceRevision(Revision);
impl VoiceRevision {
    pub fn new(revision: Revision) -> Self {
        Self(revision)
    }
    pub fn revision(&self) -> Revision {
        self.0
    }
}

/// Integer money in ISO 4217 minor units (USD cents with exponent 2).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct MinorUnits(u64);
impl MinorUnits {
    pub fn new(value: u64) -> Self {
        Self(value)
    }
    pub fn value(&self) -> u64 {
        self.0
    }
    pub fn is_zero(&self) -> bool {
        self.0 == 0
    }
}

/// Immutable reference to stored bytes. Hash decides identity.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ArtifactRef {
    pub hash: ContentHash,
    pub size_bytes: u64,
    pub media_type: String,
    pub producing_stage: StageId,
}

/// Exact pinned skill identity. There is no mutable "latest" reference.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PinnedSkillRef {
    pub skill_id: String,
    pub version: String,
    pub content_hash: ContentHash,
}

/// Spend reservation states. Only `Settled` and `Released` are terminal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReservationState {
    Reserved,
    Settled { actual_minor: MinorUnits },
    Released,
    UnknownOutcomeRetained,
}
impl ReservationState {
    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::Settled { .. } | Self::Released)
    }
    /// Pure transition rule: terminal states never transition again;
    /// `Reserved` may settle, release, or retain-unknown; retained-unknown
    /// may still settle or release after reconciliation.
    pub fn transition(&self, to: &ReservationState) -> Result<ReservationState, DomainError> {
        let name = |s: &ReservationState| match s {
            Self::Reserved => "Reserved",
            Self::Settled { .. } => "Settled",
            Self::Released => "Released",
            Self::UnknownOutcomeRetained => "UnknownOutcomeRetained",
        };
        let allowed = match self {
            Self::Reserved => matches!(
                to,
                Self::Settled { .. } | Self::Released | Self::UnknownOutcomeRetained
            ),
            Self::UnknownOutcomeRetained => {
                matches!(to, Self::Settled { .. } | Self::Released)
            }
            Self::Settled { .. } | Self::Released => {
                // Exact replay of the stored terminal state is allowed (idempotent).
                self == to
            }
        };
        if self == to && self.is_terminal() {
            return Ok(to.clone());
        }
        if allowed {
            Ok(to.clone())
        } else {
            Err(DomainError::InvalidReservationTransition {
                from: name(self).to_string(),
                to: name(to).to_string(),
            })
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CostEstimate {
    pub amount_minor: MinorUnits,
    pub currency: String,
}

/// One spend reservation, keyed by attempt under both unique ids.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpendReservation {
    pub reservation_id: String,
    pub request_key: RequestKey,
    pub attempt_id: AttemptId,
    pub run_id: RunId,
    pub stage: StageId,
    pub subject: SubjectKey,
    pub max_cost: CostEstimate,
    pub state: ReservationState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StageStatus {
    Pending,
    Running,
    Succeeded,
    Failed,
    UnknownOutcome,
}

/// Whole-run lifecycle, distinct from one stage's status. Only `Active`
/// is dispatchable.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RunLifecycle {
    Active,
    Succeeded,
    Cancelled,
    ResumableStop,
    OverageLatched,
}
impl RunLifecycle {
    pub fn is_dispatchable(self) -> bool {
        matches!(self, Self::Active)
    }
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Succeeded | Self::Cancelled)
    }
    /// Legal lifecycle transitions. `Succeeded` and `Cancelled` are strictly
    /// terminal. `Active -> {ResumableStop, OverageLatched, Cancelled, Succeeded}`,
    /// `ResumableStop -> {Active, Cancelled}`, `OverageLatched -> {Cancelled}`.
    pub fn can_transition_to(self, next: Self) -> bool {
        match self {
            Self::Active => matches!(
                next,
                Self::ResumableStop | Self::OverageLatched | Self::Cancelled | Self::Succeeded
            ),
            Self::ResumableStop => matches!(next, Self::Active | Self::Cancelled),
            Self::OverageLatched => matches!(next, Self::Cancelled),
            Self::Succeeded | Self::Cancelled => false,
        }
    }
}

/// Run-scoped cooperative cancellation signal (shared atomic flag).
#[derive(Clone, Debug)]
pub struct CancellationToken(Arc<AtomicBool>);
impl CancellationToken {
    pub fn new() -> Self {
        Self(Arc::new(AtomicBool::new(false)))
    }
    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}
impl Default for CancellationToken {
    fn default() -> Self {
        Self::new()
    }
}
impl PartialEq for CancellationToken {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}
impl Eq for CancellationToken {}

/// Default-deny tool check: only explicitly allowed tools pass. An empty
/// allowlist denies every tool, including `publish`.
pub fn check_tool_allowed(allowed_tools: &[String], tool: &str) -> Result<(), DomainError> {
    if allowed_tools.iter().any(|t| t == tool) {
        Ok(())
    } else {
        Err(DomainError::ToolDenied {
            tool: tool.to_string(),
        })
    }
}

/// Publication gate for an outline: title plus non-empty ordered beats.
pub fn validate_outline_for_publication(
    title: &str,
    ordered_beat_ids: &[BeatId],
) -> Result<(), DomainError> {
    if title.trim().is_empty() || ordered_beat_ids.is_empty() {
        return Err(DomainError::EmptyCut);
    }
    let mut seen = std::collections::HashSet::new();
    for beat in ordered_beat_ids {
        if !seen.insert(beat) {
            return Err(DomainError::DuplicateBeatId {
                beat_id: beat.as_str().to_string(),
            });
        }
    }
    Ok(())
}
