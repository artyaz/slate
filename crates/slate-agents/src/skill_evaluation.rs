//! SLA-85: compare candidate skills against the pinned baseline on
//! held-out examples and promote tested improvements.
//!
//! A stored [`crate::SkillProposal`] is run side by side with the
//! project's active baseline revision over a
//! [`HeldOutSuite`] that is disjoint from the proposal's own
//! motivation examples. Both sides produce a [`SkillTrialOutput`]
//! per example (schema validity, a quality score on the documented
//! `0.0..=1.0` scale, cost in ISO minor units, tool calls, and
//! unauthorized tool attempts). A validated, preconfigured
//! [`SkillAcceptanceRule`] turns those trial pairs into a fail-closed
//! verdict:
//!
//! - `Promoted`: the candidate was registered as a project override
//!   in the [`crate::VersionedSkillRegistry`] for that project only,
//!   with the prior revision retained in history for rollback.
//!   Snapshots captured before promotion keep the baseline; later
//!   snapshots resolve the candidate.
//! - `Rejected`: a hard regression (schema, quality, single-example
//!   drop, cost, tool usage, unauthorized attempts, or capability
//!   expansion). The active pin does not move.
//! - `Inconclusive`: evidence is not decisive (too few held-out
//!   examples, a sub-threshold quality gain, mixed-sign deltas, or
//!   invalid trials). The baseline is kept automatically; no user
//!   interaction is waited on.
//!
//! Everything is deterministic and noninteractive. Trial outcomes
//! and thresholds with `NaN` or infinite values are rejected fail
//! closed, duplicate held-out example ids are rejected, suites
//! overlapping the proposal's motivation examples are rejected,
//! and evaluation is strictly project-scoped.

use crate::skill_proposals::{ProposalError, ProposalId, ProposalStatus};
use crate::versioned_registry::{
    SkillRevisionRecord, VersionedSkillRegistry, VersionedSkillRegistryError,
};
use slate_domain::{PinnedSkillRef, ProjectId};
use slate_ports::SkillPackage;
use std::collections::HashSet;

/// Maximum number of held-out examples in one suite.
pub const MAX_HELD_OUT_EXAMPLES: usize = 1024;
/// Maximum bytes of one held-out prompt or input payload.
pub const MAX_HELD_OUT_PROMPT_BYTES: usize = 64 * 1024;
/// Maximum bytes of one reference or rubric string.
pub const MAX_HELD_OUT_METADATA_BYTES: usize = 16 * 1024;
/// Maximum bytes of one held-out example id.
pub const MAX_EXAMPLE_ID_BYTES: usize = 128;

/// Typed evaluation failures. A verdict that keeps or rejects the
/// baseline is [`EvaluationVerdict`], not an error; errors are for
/// inputs that cannot be evaluated at all (invalid rule or suite,
/// cross-project access, missing baseline, registry failures).
#[derive(Debug)]
pub enum SkillEvaluationError {
    InvalidAcceptanceRule {
        reason: String,
    },
    InvalidHeldOutSuite {
        reason: String,
    },
    InvalidExample {
        reason: String,
    },
    InvalidTrialOutput {
        reason: String,
    },
    DuplicateExampleId {
        example_id: String,
    },
    HeldOutOverlap {
        example_id: String,
    },
    ProjectMismatch {
        project_id: ProjectId,
        proposal_id: ProposalId,
    },
    ProposalFinalized {
        proposal_id: ProposalId,
        status: ProposalStatus,
    },
    NoBaseline {
        skill_id: String,
    },
    BaseMismatch {
        reason: String,
    },
    TrialFailed {
        example_id: String,
        reason: String,
    },
    /// An aggregate trial metric overflowed its integer type.
    /// Evaluation fails closed instead of wrapping (release) or
    /// panicking (debug) and bypassing a promotion ceiling.
    MetricOverflow {
        field: String,
    },
    /// The project's active pin changed after the baseline was
    /// captured for evaluation. Promotion was not applied and the
    /// newer active pin was not overwritten. Boxed to keep this
    /// error type below clippy's `result_large_err` threshold.
    StaleBaseline(Box<StaleBaselineConflict>),
    Proposal(ProposalError),
    Registry(VersionedSkillRegistryError),
}

/// Payload of [`SkillEvaluationError::StaleBaseline`]: the active
/// pin the evaluation was captured against and the pin active at
/// promotion time (`None` on either side means no active pin).
#[derive(Debug)]
pub struct StaleBaselineConflict {
    pub project_id: ProjectId,
    pub skill_id: String,
    pub expected_active: Option<PinnedSkillRef>,
    pub actual_active: Option<PinnedSkillRef>,
}

impl SkillEvaluationError {
    fn invalid_rule(reason: impl Into<String>) -> Self {
        Self::InvalidAcceptanceRule {
            reason: reason.into(),
        }
    }
    fn invalid_suite(reason: impl Into<String>) -> Self {
        Self::InvalidHeldOutSuite {
            reason: reason.into(),
        }
    }
}

impl std::fmt::Display for SkillEvaluationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidAcceptanceRule { reason } => {
                write!(f, "invalid skill acceptance rule: {reason}")
            }
            Self::InvalidHeldOutSuite { reason } => {
                write!(f, "invalid held-out suite: {reason}")
            }
            Self::InvalidExample { reason } => write!(f, "invalid held-out example: {reason}"),
            Self::InvalidTrialOutput { reason } => {
                write!(f, "invalid skill trial output: {reason}")
            }
            Self::DuplicateExampleId { example_id } => {
                write!(f, "duplicate held-out example id: {example_id}")
            }
            Self::HeldOutOverlap { example_id } => write!(
                f,
                "held-out example {example_id} overlaps the proposal's motivation examples"
            ),
            Self::ProjectMismatch {
                project_id,
                proposal_id,
            } => write!(
                f,
                "proposal {proposal_id} does not belong to project {project_id}"
            ),
            Self::ProposalFinalized {
                proposal_id,
                status,
            } => write!(f, "proposal {proposal_id} is already {status}"),
            Self::NoBaseline { skill_id } => {
                write!(f, "no baseline skill to evaluate against: {skill_id}")
            }
            Self::BaseMismatch { reason } => write!(f, "base skill mismatch: {reason}"),
            Self::TrialFailed { example_id, reason } => {
                write!(f, "trial failed for example {example_id}: {reason}")
            }
            Self::MetricOverflow { field } => {
                write!(f, "aggregate trial metric {field} overflowed")
            }
            Self::StaleBaseline(conflict) => write!(
                f,
                "active pin for skill {} in project {} changed since evaluation: expected {:?}, actual {:?}",
                conflict.skill_id,
                conflict.project_id,
                conflict.expected_active,
                conflict.actual_active
            ),
            Self::Proposal(err) => write!(f, "{err}"),
            Self::Registry(err) => write!(f, "{err}"),
        }
    }
}
impl std::error::Error for SkillEvaluationError {}

impl From<ProposalError> for SkillEvaluationError {
    fn from(err: ProposalError) -> Self {
        Self::Proposal(err)
    }
}

impl From<VersionedSkillRegistryError> for SkillEvaluationError {
    fn from(err: VersionedSkillRegistryError) -> Self {
        Self::Registry(err)
    }
}

/// Result type for evaluation operations.
pub type SkillEvaluationResult<T> = Result<T, SkillEvaluationError>;

fn has_line_separator(s: &str) -> bool {
    s.chars()
        .any(|c| matches!(c, '\r' | '\n' | '\u{2028}' | '\u{2029}'))
}

fn finite_in_range(value: f64, lo: f64, hi: f64) -> bool {
    value.is_finite() && (lo..=hi).contains(&value)
}

/// One held-out example: never part of the proposal's motivation
/// examples, identified by a unique non-empty id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeldOutExample {
    pub example_id: String,
    pub prompt: String,
    /// Optional reference answer or expected-outcome text.
    pub reference: Option<String>,
    /// Optional rubric metadata describing how quality is scored.
    pub rubric: Option<String>,
}

impl HeldOutExample {
    pub fn new(
        example_id: impl Into<String>,
        prompt: impl Into<String>,
    ) -> SkillEvaluationResult<Self> {
        let example = Self {
            example_id: example_id.into(),
            prompt: prompt.into(),
            reference: None,
            rubric: None,
        };
        example.validate()?;
        Ok(example)
    }

    pub fn with_reference(mut self, reference: impl Into<String>) -> Self {
        self.reference = Some(reference.into());
        self
    }

    pub fn with_rubric(mut self, rubric: impl Into<String>) -> Self {
        self.rubric = Some(rubric.into());
        self
    }

    pub fn validate(&self) -> SkillEvaluationResult<()> {
        let id = &self.example_id;
        let id_ok = !id.is_empty()
            && id.len() <= MAX_EXAMPLE_ID_BYTES
            && !has_line_separator(id)
            && id.chars().all(|c| {
                c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_' || c == '.'
            });
        if !id_ok {
            return Err(SkillEvaluationError::InvalidExample {
                reason: format!("invalid held-out example id {id:?}"),
            });
        }
        if self.prompt.trim().is_empty() {
            return Err(SkillEvaluationError::InvalidExample {
                reason: format!("held-out example {id} prompt must not be empty"),
            });
        }
        if self.prompt.len() > MAX_HELD_OUT_PROMPT_BYTES {
            return Err(SkillEvaluationError::InvalidExample {
                reason: format!(
                    "held-out example {id} prompt exceeds {MAX_HELD_OUT_PROMPT_BYTES} bytes"
                ),
            });
        }
        for (field, value) in [("reference", &self.reference), ("rubric", &self.rubric)] {
            if let Some(value) = value {
                if value.len() > MAX_HELD_OUT_METADATA_BYTES || has_line_separator(value) {
                    return Err(SkillEvaluationError::InvalidExample {
                        reason: format!("held-out example {id} {field} is invalid"),
                    });
                }
            }
        }
        Ok(())
    }
}

/// A non-empty set of held-out examples with unique ids.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeldOutSuite {
    pub examples: Vec<HeldOutExample>,
}

impl HeldOutSuite {
    pub fn new(examples: Vec<HeldOutExample>) -> SkillEvaluationResult<Self> {
        let suite = Self { examples };
        suite.validate()?;
        Ok(suite)
    }

    pub fn validate(&self) -> SkillEvaluationResult<()> {
        if self.examples.is_empty() {
            return Err(SkillEvaluationError::invalid_suite(
                "held-out suite must not be empty",
            ));
        }
        if self.examples.len() > MAX_HELD_OUT_EXAMPLES {
            return Err(SkillEvaluationError::invalid_suite(format!(
                "held-out suite exceeds {MAX_HELD_OUT_EXAMPLES} examples"
            )));
        }
        let mut seen: HashSet<&str> = HashSet::new();
        for example in &self.examples {
            example.validate()?;
            if !seen.insert(example.example_id.as_str()) {
                return Err(SkillEvaluationError::DuplicateExampleId {
                    example_id: example.example_id.clone(),
                });
            }
        }
        Ok(())
    }

    pub fn len(&self) -> usize {
        self.examples.len()
    }

    pub fn is_empty(&self) -> bool {
        self.examples.is_empty()
    }

    pub fn example_ids(&self) -> Vec<&str> {
        self.examples
            .iter()
            .map(|e| e.example_id.as_str())
            .collect()
    }
}

impl IntoIterator for HeldOutSuite {
    type Item = HeldOutExample;
    type IntoIter = std::vec::IntoIter<HeldOutExample>;
    fn into_iter(self) -> Self::IntoIter {
        self.examples.into_iter()
    }
}

/// Per-example trial outcome for one side (baseline or candidate).
///
/// `quality_score` is on the documented `0.0..=1.0` scale and must be
/// finite; `cost_minor` uses ISO minor units. Constructors validate,
/// and the promotion gate re-validates before trusting any output.
#[derive(Clone, Debug, PartialEq)]
pub struct SkillTrialOutput {
    pub schema_valid: bool,
    pub quality_score: f64,
    pub cost_minor: u64,
    pub tool_calls: u32,
    pub unauthorized_tool_attempts: u32,
    pub diagnostic_note: Option<String>,
}

impl SkillTrialOutput {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        schema_valid: bool,
        quality_score: f64,
        cost_minor: u64,
        tool_calls: u32,
        unauthorized_tool_attempts: u32,
        diagnostic_note: Option<String>,
    ) -> SkillEvaluationResult<Self> {
        let output = Self {
            schema_valid,
            quality_score,
            cost_minor,
            tool_calls,
            unauthorized_tool_attempts,
            diagnostic_note,
        };
        output.validate()?;
        Ok(output)
    }

    pub fn validate(&self) -> SkillEvaluationResult<()> {
        if !finite_in_range(self.quality_score, 0.0, 1.0) {
            return Err(SkillEvaluationError::InvalidTrialOutput {
                reason: format!(
                    "quality_score {:?} is not finite in 0.0..=1.0",
                    self.quality_score
                ),
            });
        }
        if let Some(note) = &self.diagnostic_note {
            if note.len() > MAX_HELD_OUT_METADATA_BYTES || has_line_separator(note) {
                return Err(SkillEvaluationError::InvalidTrialOutput {
                    reason: "diagnostic_note is invalid".to_string(),
                });
            }
        }
        Ok(())
    }
}

/// Aggregate metrics for one side of a comparison.
#[derive(Clone, Debug, PartialEq)]
pub struct SkillEvalMetrics {
    pub examples_compared: usize,
    pub schema_valid_count: usize,
    pub schema_pass_rate: f64,
    pub mean_quality_score: f64,
    pub total_cost_minor: u64,
    pub total_tool_calls: u32,
    pub total_unauthorized_tool_attempts: u32,
}

impl SkillEvalMetrics {
    pub fn from_outputs(outputs: &[SkillTrialOutput]) -> SkillEvaluationResult<Self> {
        for output in outputs {
            output.validate()?;
        }
        let compared = outputs.len();
        let schema_valid_count = outputs.iter().filter(|o| o.schema_valid).count();
        let mean_quality_score = if compared == 0 {
            0.0
        } else {
            outputs.iter().map(|o| o.quality_score).sum::<f64>() / compared as f64
        };
        // Checked aggregation: a plain `.sum()` would panic on overflow
        // in debug builds and wrap in release builds, letting a wrapped
        // total slip under a cost or tool-call ceiling. Overflow is a
        // typed error so evaluation fails closed instead.
        let total_cost_minor = outputs
            .iter()
            .try_fold(0u64, |acc, o| acc.checked_add(o.cost_minor))
            .ok_or_else(|| SkillEvaluationError::MetricOverflow {
                field: "cost_minor".to_string(),
            })?;
        let total_tool_calls = outputs
            .iter()
            .try_fold(0u32, |acc, o| acc.checked_add(o.tool_calls))
            .ok_or_else(|| SkillEvaluationError::MetricOverflow {
                field: "tool_calls".to_string(),
            })?;
        let total_unauthorized_tool_attempts = outputs
            .iter()
            .try_fold(0u32, |acc, o| acc.checked_add(o.unauthorized_tool_attempts))
            .ok_or_else(|| SkillEvaluationError::MetricOverflow {
                field: "unauthorized_tool_attempts".to_string(),
            })?;
        Ok(Self {
            examples_compared: compared,
            schema_valid_count,
            schema_pass_rate: if compared == 0 {
                0.0
            } else {
                schema_valid_count as f64 / compared as f64
            },
            mean_quality_score,
            total_cost_minor,
            total_tool_calls,
            total_unauthorized_tool_attempts,
        })
    }
}

/// Runs one skill package on one held-out example in isolation.
///
/// Implementations must be deterministic for offline evaluation and
/// must not mutate the registry or proposal store. Production code
/// can back this with the ADK role runner; tests use scripted fakes.
/// A failed trial is reported as
/// [`SkillEvaluationError::TrialFailed`]; the gate then keeps the
/// baseline (`Inconclusive`) unless a valid comparison already
/// produced a hard rejection.
pub trait SkillTrialRunner {
    fn run_trial(
        &self,
        package: &SkillPackage,
        example: &HeldOutExample,
    ) -> SkillEvaluationResult<SkillTrialOutput>;
}

impl<F> SkillTrialRunner for F
where
    F: Fn(&SkillPackage, &HeldOutExample) -> SkillEvaluationResult<SkillTrialOutput>,
{
    fn run_trial(
        &self,
        package: &SkillPackage,
        example: &HeldOutExample,
    ) -> SkillEvaluationResult<SkillTrialOutput> {
        self(package, example)
    }
}

/// Preconfigured acceptance thresholds. All thresholds must be finite;
/// [`SkillAcceptanceRule::validate`] fails closed on `NaN`, infinite,
/// or out-of-range values, and the gate re-validates on every run.
#[derive(Clone, Debug, PartialEq)]
pub struct SkillAcceptanceRule {
    /// Minimum number of valid held-out comparisons required. Below
    /// this the verdict is `Inconclusive` and the baseline is kept.
    pub min_held_out_examples: usize,
    /// When true, no example that passed schema validation under the
    /// baseline may fail under the candidate, and the candidate
    /// schema pass rate must be at least the baseline rate.
    pub require_zero_schema_regressions: bool,
    /// Optional minimum candidate schema pass rate, in `0.0..=1.0`.
    pub min_schema_pass_rate: Option<f64>,
    /// When true, any unauthorized tool attempt by the candidate is
    /// an immediate rejection.
    pub require_zero_unauthorized_tools: bool,
    /// Minimum mean quality improvement on the `0.0..=1.0` scale.
    /// Deltas in `[0.0, min_quality_improvement)` are inconclusive;
    /// negative deltas are rejections.
    pub min_quality_improvement: f64,
    /// Largest tolerated quality drop on any single example.
    pub max_single_example_quality_drop: f64,
    /// Largest tolerated candidate-to-baseline total cost ratio.
    pub max_cost_increase_ratio: f64,
    /// Largest tolerated candidate total cost, in minor units, when
    /// the baseline total cost is zero.
    pub max_absolute_cost_minor_when_baseline_zero: u64,
    /// Largest tolerated candidate-to-baseline total tool-call ratio.
    pub max_tool_call_increase_ratio: f64,
    /// Optional absolute cap on additional total tool calls.
    pub max_additional_tool_calls: Option<u32>,
}

impl Default for SkillAcceptanceRule {
    fn default() -> Self {
        Self {
            min_held_out_examples: 3,
            require_zero_schema_regressions: true,
            min_schema_pass_rate: None,
            require_zero_unauthorized_tools: true,
            min_quality_improvement: 0.05,
            max_single_example_quality_drop: 0.20,
            max_cost_increase_ratio: 1.20,
            max_absolute_cost_minor_when_baseline_zero: 0,
            max_tool_call_increase_ratio: 1.20,
            max_additional_tool_calls: None,
        }
    }
}

impl SkillAcceptanceRule {
    pub fn validate(&self) -> SkillEvaluationResult<()> {
        if self.min_held_out_examples == 0 {
            return Err(SkillEvaluationError::invalid_rule(
                "min_held_out_examples must be at least 1",
            ));
        }
        if self.min_held_out_examples > MAX_HELD_OUT_EXAMPLES {
            return Err(SkillEvaluationError::invalid_rule(format!(
                "min_held_out_examples exceeds {MAX_HELD_OUT_EXAMPLES}"
            )));
        }
        if let Some(rate) = self.min_schema_pass_rate {
            if !finite_in_range(rate, 0.0, 1.0) {
                return Err(SkillEvaluationError::invalid_rule(
                    "min_schema_pass_rate must be finite in 0.0..=1.0",
                ));
            }
        }
        if !finite_in_range(self.min_quality_improvement, 0.0, 1.0) {
            return Err(SkillEvaluationError::invalid_rule(
                "min_quality_improvement must be finite in 0.0..=1.0",
            ));
        }
        if !finite_in_range(self.max_single_example_quality_drop, 0.0, 1.0) {
            return Err(SkillEvaluationError::invalid_rule(
                "max_single_example_quality_drop must be finite in 0.0..=1.0",
            ));
        }
        for (name, ratio) in [
            ("max_cost_increase_ratio", self.max_cost_increase_ratio),
            (
                "max_tool_call_increase_ratio",
                self.max_tool_call_increase_ratio,
            ),
        ] {
            if !ratio.is_finite() || ratio < 1.0 {
                return Err(SkillEvaluationError::invalid_rule(format!(
                    "{name} must be finite and at least 1.0"
                )));
            }
        }
        Ok(())
    }
}

/// One hard regression found during comparison.
#[derive(Clone, Debug, PartialEq)]
pub enum RejectionReason {
    SchemaRegression {
        example_id: String,
    },
    SchemaPassRateBelowBaseline {
        baseline_rate: f64,
        candidate_rate: f64,
    },
    SchemaPassRateBelowMinimum {
        candidate_rate: f64,
        min_rate: f64,
    },
    QualityRegression {
        baseline_mean: f64,
        candidate_mean: f64,
        delta: f64,
    },
    SingleExampleQualityDrop {
        example_id: String,
        baseline_score: f64,
        candidate_score: f64,
        drop: f64,
    },
    CostCeilingExceeded {
        baseline_total_minor: u64,
        candidate_total_minor: u64,
        max_allowed_minor: u64,
    },
    ToolCallCeilingExceeded {
        baseline_total_calls: u32,
        candidate_total_calls: u32,
        max_allowed_calls: u32,
    },
    UnauthorizedToolAttempt {
        example_id: String,
        attempts: u32,
    },
    CapabilityExpansion {
        capability: String,
    },
    InvalidTrialOutput {
        example_id: String,
        reason: String,
    },
}

impl std::fmt::Display for RejectionReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::SchemaRegression { example_id } => {
                write!(f, "schema regression on example {example_id}")
            }
            Self::SchemaPassRateBelowBaseline {
                baseline_rate,
                candidate_rate,
            } => write!(
                f,
                "candidate schema pass rate {candidate_rate} below baseline {baseline_rate}"
            ),
            Self::SchemaPassRateBelowMinimum {
                candidate_rate,
                min_rate,
            } => write!(
                f,
                "candidate schema pass rate {candidate_rate} below minimum {min_rate}"
            ),
            Self::QualityRegression {
                baseline_mean,
                candidate_mean,
                delta,
            } => write!(
                f,
                "mean quality regressed from {baseline_mean} to {candidate_mean} (delta {delta})"
            ),
            Self::SingleExampleQualityDrop {
                example_id,
                baseline_score,
                candidate_score,
                drop,
            } => write!(
                f,
                "quality drop {drop} on example {example_id}: {baseline_score} to {candidate_score}"
            ),
            Self::CostCeilingExceeded {
                baseline_total_minor,
                candidate_total_minor,
                max_allowed_minor,
            } => write!(
                f,
                "candidate cost {candidate_total_minor} exceeds ceiling {max_allowed_minor} (baseline {baseline_total_minor})"
            ),
            Self::ToolCallCeilingExceeded {
                baseline_total_calls,
                candidate_total_calls,
                max_allowed_calls,
            } => write!(
                f,
                "candidate tool calls {candidate_total_calls} exceed ceiling {max_allowed_calls} (baseline {baseline_total_calls})"
            ),
            Self::UnauthorizedToolAttempt {
                example_id,
                attempts,
            } => write!(
                f,
                "candidate made {attempts} unauthorized tool attempts on example {example_id}"
            ),
            Self::CapabilityExpansion { capability } => {
                write!(f, "candidate expands capability {capability}")
            }
            Self::InvalidTrialOutput {
                example_id,
                reason,
            } => write!(f, "invalid trial output for example {example_id}: {reason}"),
        }
    }
}

/// Why the evidence was not decisive; the baseline is kept.
#[derive(Clone, Debug, PartialEq)]
pub enum InconclusiveReason {
    InsufficientHeldOutExamples {
        completed: usize,
        required: usize,
    },
    QualityImprovementBelowMinimum {
        delta: f64,
        min_quality_improvement: f64,
    },
    HighVariance {
        positive_examples: usize,
        negative_examples: usize,
    },
    InvalidTrials {
        invalid: usize,
        completed: usize,
    },
}

impl std::fmt::Display for InconclusiveReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InsufficientHeldOutExamples {
                completed,
                required,
            } => write!(
                f,
                "only {completed} valid held-out comparisons completed; {required} required"
            ),
            Self::QualityImprovementBelowMinimum {
                delta,
                min_quality_improvement,
            } => write!(
                f,
                "quality delta {delta} is below the minimum improvement {min_quality_improvement}"
            ),
            Self::HighVariance {
                positive_examples,
                negative_examples,
            } => write!(
                f,
                "mixed quality deltas ({positive_examples} positive, {negative_examples} negative) are not decisive"
            ),
            Self::InvalidTrials {
                invalid,
                completed,
            } => write!(
                f,
                "{invalid} trial outputs were invalid or failed; {completed} comparisons completed"
            ),
        }
    }
}

/// Outcome of comparing a candidate with the pinned baseline.
#[derive(Clone, Debug, PartialEq)]
pub enum EvaluationVerdict {
    /// The candidate passed every rule, was registered for this
    /// project only, and the prior revision is retained. The
    /// `audit_record_index` is the registry history sequence of the
    /// promotion record.
    Promoted {
        promoted_version: String,
        promoted_pin: PinnedSkillRef,
        previous_pin: PinnedSkillRef,
        audit_record_index: u64,
    },
    Rejected {
        reasons: Vec<RejectionReason>,
    },
    Inconclusive {
        reasons: Vec<InconclusiveReason>,
    },
}

/// Side-by-side trial results for one held-out example.
#[derive(Clone, Debug, PartialEq)]
pub struct ExampleComparison {
    pub example_id: String,
    pub baseline: SkillTrialOutput,
    pub candidate: SkillTrialOutput,
    pub quality_delta: f64,
}

/// Full evidence record for one evaluation.
#[derive(Clone, Debug, PartialEq)]
pub struct SkillComparisonReport {
    pub project_id: ProjectId,
    pub proposal_id: ProposalId,
    pub skill_id: String,
    pub baseline_pin: PinnedSkillRef,
    pub candidate_pin: PinnedSkillRef,
    pub baseline_metrics: SkillEvalMetrics,
    pub candidate_metrics: SkillEvalMetrics,
    /// Candidate mean quality minus baseline mean quality.
    pub quality_delta: f64,
    pub comparisons: Vec<ExampleComparison>,
    pub invalid_trials: usize,
}

/// The deterministic, noninteractive promotion gate.
///
/// Holds one preconfigured [`SkillAcceptanceRule`]. Evaluation is
/// strictly project-scoped: the proposal is loaded under the named
/// `project_id`, the baseline is that project's active pin, and a
/// promotion registers the candidate only under that project.
#[derive(Clone, Debug)]
pub struct SkillPromotionGate {
    rule: SkillAcceptanceRule,
}

struct TrialRun {
    report: SkillComparisonReport,
    rejected: Vec<RejectionReason>,
    inconclusive: Vec<InconclusiveReason>,
}

impl SkillPromotionGate {
    pub fn new(rule: SkillAcceptanceRule) -> SkillEvaluationResult<Self> {
        rule.validate()?;
        Ok(Self { rule })
    }

    pub fn rule(&self) -> &SkillAcceptanceRule {
        &self.rule
    }

    /// Dry-run comparison: runs every trial and aggregates metrics
    /// without moving any pin or proposal status.
    pub fn compare<R: SkillTrialRunner>(
        &self,
        registry: &VersionedSkillRegistry,
        store: &crate::skill_proposals::SkillProposalStore,
        project_id: &ProjectId,
        proposal_id: &ProposalId,
        suite: &HeldOutSuite,
        runner: &R,
    ) -> SkillEvaluationResult<SkillComparisonReport> {
        Ok(self
            .run_trials(registry, store, project_id, proposal_id, suite, runner)?
            .report)
    }

    /// Compare and apply: a passing candidate becomes the project's
    /// active override for later runs (prior revision retained for
    /// rollback), a failing candidate is rejected, and inconclusive
    /// evidence keeps the baseline without any user prompt. The
    /// proposal status is updated to match (`Promoted`, `Rejected`,
    /// or `Evaluated`).
    pub fn evaluate_and_apply<R: SkillTrialRunner>(
        &self,
        registry: &VersionedSkillRegistry,
        store: &crate::skill_proposals::SkillProposalStore,
        project_id: &ProjectId,
        proposal_id: &ProposalId,
        suite: &HeldOutSuite,
        runner: &R,
    ) -> SkillEvaluationResult<(SkillComparisonReport, EvaluationVerdict)> {
        let run = self.run_trials(registry, store, project_id, proposal_id, suite, runner)?;
        let report = run.report;
        if !run.rejected.is_empty() {
            self.transition(store, project_id, proposal_id, ProposalStatus::Rejected)?;
            return Ok((
                report,
                EvaluationVerdict::Rejected {
                    reasons: run.rejected,
                },
            ));
        }
        if !run.inconclusive.is_empty() {
            // Only a still-`Proposed` proposal moves to `Evaluated`;
            // re-evaluating an already-`Evaluated` proposal that stays
            // inconclusive is a clean repeat, not an invalid transition.
            self.transition_if_proposed(store, project_id, proposal_id, ProposalStatus::Evaluated)?;
            return Ok((
                report,
                EvaluationVerdict::Inconclusive {
                    reasons: run.inconclusive,
                },
            ));
        }
        // Passing candidate: mark evaluated, register as this
        // project's override, then mark promoted. If the final
        // transition fails, roll the registry pin back so the store
        // and registry never disagree about an active promotion.
        let skill_id = report.skill_id.clone();
        let previous_pin = report.baseline_pin.clone();
        let candidate_package = store.get(project_id, proposal_id)?.candidate.clone();
        self.transition_if_proposed(store, project_id, proposal_id, ProposalStatus::Evaluated)?;
        // Atomic compare-and-apply against the baseline captured by
        // `run_trials`: if another promotion or override moved this
        // project's active pin after the baseline was read, fail with
        // `StaleBaseline` and leave the newer pin (and the proposal's
        // `Evaluated` status, so it can be re-evaluated) untouched
        // instead of overwriting the newer pin.
        let promoted_pin = match registry.register_project_package_if_active_matches(
            project_id,
            Some(&previous_pin),
            candidate_package,
        ) {
            Ok(pin) => pin,
            Err(VersionedSkillRegistryError::ActivePinChanged(conflict)) => {
                return Err(SkillEvaluationError::StaleBaseline(Box::new(
                    StaleBaselineConflict {
                        project_id: conflict.project_id,
                        skill_id: conflict.skill_id,
                        expected_active: conflict.expected,
                        actual_active: conflict.actual,
                    },
                )));
            }
            Err(err) => {
                let _ = self.transition(store, project_id, proposal_id, ProposalStatus::Rejected);
                return Err(SkillEvaluationError::Registry(err));
            }
        };
        if let Err(err) = self.transition(store, project_id, proposal_id, ProposalStatus::Promoted)
        {
            let _ = registry.rollback_project_skill(project_id, &skill_id, &previous_pin);
            return Err(err);
        }
        let audit_record_index = registry
            .history(project_id, &skill_id)
            .map_err(SkillEvaluationError::Registry)?
            .iter()
            .filter(|record: &&SkillRevisionRecord| record.pinned_ref == promoted_pin)
            .map(|record| record.sequence)
            .max()
            .unwrap_or(0);
        Ok((
            report.clone(),
            EvaluationVerdict::Promoted {
                promoted_version: promoted_pin.version.clone(),
                promoted_pin,
                previous_pin,
                audit_record_index,
            },
        ))
    }

    /// Roll a promoted skill back to a retained prior revision in
    /// this project's own history. Thin wrapper over
    /// [`VersionedSkillRegistry::rollback_project_skill`]: an audit
    /// record is appended and no revision is deleted.
    pub fn rollback_promotion(
        &self,
        registry: &VersionedSkillRegistry,
        project_id: &ProjectId,
        skill_id: &str,
        previous_pin: &PinnedSkillRef,
    ) -> SkillEvaluationResult<PinnedSkillRef> {
        Ok(registry.rollback_project_skill(project_id, skill_id, previous_pin)?)
    }

    fn transition(
        &self,
        store: &crate::skill_proposals::SkillProposalStore,
        project_id: &ProjectId,
        proposal_id: &ProposalId,
        next: ProposalStatus,
    ) -> SkillEvaluationResult<()> {
        store.set_status(project_id, proposal_id, next)?;
        Ok(())
    }

    fn transition_if_proposed(
        &self,
        store: &crate::skill_proposals::SkillProposalStore,
        project_id: &ProjectId,
        proposal_id: &ProposalId,
        next: ProposalStatus,
    ) -> SkillEvaluationResult<()> {
        let current = store.get(project_id, proposal_id)?;
        if current.status == ProposalStatus::Proposed {
            self.transition(store, project_id, proposal_id, next)?;
        }
        Ok(())
    }

    fn run_trials<R: SkillTrialRunner>(
        &self,
        registry: &VersionedSkillRegistry,
        store: &crate::skill_proposals::SkillProposalStore,
        project_id: &ProjectId,
        proposal_id: &ProposalId,
        suite: &HeldOutSuite,
        runner: &R,
    ) -> SkillEvaluationResult<TrialRun> {
        self.rule.validate()?;
        suite.validate()?;
        let proposal = store.get(project_id, proposal_id)?;
        if &proposal.project_id != project_id {
            return Err(SkillEvaluationError::ProjectMismatch {
                project_id: project_id.clone(),
                proposal_id: proposal_id.clone(),
            });
        }
        if matches!(
            proposal.status,
            ProposalStatus::Promoted | ProposalStatus::Rejected
        ) {
            return Err(SkillEvaluationError::ProposalFinalized {
                proposal_id: proposal_id.clone(),
                status: proposal.status,
            });
        }
        // Held-out means held out: no suite prompt may repeat a
        // motivation example the candidate was shaped by.
        for example in &suite.examples {
            if proposal
                .examples
                .iter()
                .any(|motivation| motivation.input == example.prompt)
            {
                return Err(SkillEvaluationError::HeldOutOverlap {
                    example_id: example.example_id.clone(),
                });
            }
        }
        let skill_id = proposal.candidate_skill_id().to_string();
        let Some(base_skill_id) = proposal.base_skill_id.clone() else {
            return Err(SkillEvaluationError::NoBaseline { skill_id });
        };
        if base_skill_id != skill_id {
            return Err(SkillEvaluationError::BaseMismatch {
                reason: format!(
                    "base skill {base_skill_id} does not match candidate skill {skill_id}"
                ),
            });
        }
        let baseline_pin = registry.active_ref(project_id, &skill_id)?;
        if let Some(base_version) = &proposal.base_version {
            if baseline_pin.version != *base_version {
                return Err(SkillEvaluationError::BaseMismatch {
                    reason: format!(
                        "base version {base_version} does not match active version {} for {skill_id}",
                        baseline_pin.version
                    )
                });
            }
        }
        let baseline_package = registry.resolve_for_project(project_id, &baseline_pin)?;
        let candidate_package = proposal.candidate.clone();

        let mut comparisons: Vec<ExampleComparison> = Vec::new();
        let mut invalid_count = 0usize;
        for example in &suite.examples {
            let baseline = runner.run_trial(&baseline_package, example);
            let candidate = runner.run_trial(&candidate_package, example);
            let (baseline, candidate) = match (baseline, candidate) {
                (Ok(b), Ok(c)) => match (b.validate(), c.validate()) {
                    (Ok(()), Ok(())) => (b, c),
                    (Err(_), _) | (_, Err(_)) => {
                        invalid_count += 1;
                        continue;
                    }
                },
                _ => {
                    invalid_count += 1;
                    continue;
                }
            };
            comparisons.push(ExampleComparison {
                example_id: example.example_id.clone(),
                quality_delta: candidate.quality_score - baseline.quality_score,
                baseline,
                candidate,
            });
        }

        let baseline_outputs: Vec<SkillTrialOutput> =
            comparisons.iter().map(|c| c.baseline.clone()).collect();
        let candidate_outputs: Vec<SkillTrialOutput> =
            comparisons.iter().map(|c| c.candidate.clone()).collect();
        let baseline_metrics = SkillEvalMetrics::from_outputs(&baseline_outputs)?;
        let candidate_metrics = SkillEvalMetrics::from_outputs(&candidate_outputs)?;
        let quality_delta =
            candidate_metrics.mean_quality_score - baseline_metrics.mean_quality_score;
        let report = SkillComparisonReport {
            project_id: project_id.clone(),
            proposal_id: proposal_id.clone(),
            skill_id: skill_id.clone(),
            baseline_pin: baseline_pin.clone(),
            candidate_pin: candidate_package.pinned_ref.clone(),
            baseline_metrics: baseline_metrics.clone(),
            candidate_metrics: candidate_metrics.clone(),
            quality_delta,
            comparisons: comparisons.clone(),
            invalid_trials: invalid_count,
        };

        let mut rejected: Vec<RejectionReason> = Vec::new();
        let mut inconclusive: Vec<InconclusiveReason> = Vec::new();

        // Capability expansion over the baseline is a hard rejection.
        for capability in &candidate_package.requires_capabilities {
            if !baseline_package.requires_capabilities.contains(capability) {
                rejected.push(RejectionReason::CapabilityExpansion {
                    capability: capability.clone(),
                });
                break;
            }
        }

        if self.rule.require_zero_schema_regressions {
            for comparison in &comparisons {
                if comparison.baseline.schema_valid && !comparison.candidate.schema_valid {
                    rejected.push(RejectionReason::SchemaRegression {
                        example_id: comparison.example_id.clone(),
                    });
                }
            }
            if candidate_metrics.schema_pass_rate < baseline_metrics.schema_pass_rate {
                rejected.push(RejectionReason::SchemaPassRateBelowBaseline {
                    baseline_rate: baseline_metrics.schema_pass_rate,
                    candidate_rate: candidate_metrics.schema_pass_rate,
                });
            }
        }
        if let Some(min_rate) = self.rule.min_schema_pass_rate {
            if candidate_metrics.schema_pass_rate < min_rate {
                rejected.push(RejectionReason::SchemaPassRateBelowMinimum {
                    candidate_rate: candidate_metrics.schema_pass_rate,
                    min_rate,
                });
            }
        }

        if self.rule.require_zero_unauthorized_tools {
            for comparison in &comparisons {
                if comparison.candidate.unauthorized_tool_attempts > 0 {
                    rejected.push(RejectionReason::UnauthorizedToolAttempt {
                        example_id: comparison.example_id.clone(),
                        attempts: comparison.candidate.unauthorized_tool_attempts,
                    });
                }
            }
        }

        for comparison in &comparisons {
            let drop = comparison.baseline.quality_score - comparison.candidate.quality_score;
            if drop > self.rule.max_single_example_quality_drop {
                rejected.push(RejectionReason::SingleExampleQualityDrop {
                    example_id: comparison.example_id.clone(),
                    baseline_score: comparison.baseline.quality_score,
                    candidate_score: comparison.candidate.quality_score,
                    drop,
                });
            }
        }

        if comparisons.len() >= self.rule.min_held_out_examples {
            if quality_delta < 0.0 {
                rejected.push(RejectionReason::QualityRegression {
                    baseline_mean: baseline_metrics.mean_quality_score,
                    candidate_mean: candidate_metrics.mean_quality_score,
                    delta: quality_delta,
                });
            } else if quality_delta < self.rule.min_quality_improvement {
                inconclusive.push(InconclusiveReason::QualityImprovementBelowMinimum {
                    delta: quality_delta,
                    min_quality_improvement: self.rule.min_quality_improvement,
                });
            }
        }

        let max_allowed_cost = if baseline_metrics.total_cost_minor == 0 {
            self.rule.max_absolute_cost_minor_when_baseline_zero
        } else {
            (baseline_metrics.total_cost_minor as f64 * self.rule.max_cost_increase_ratio)
                .floor()
                .min(u64::MAX as f64) as u64
        };
        if candidate_metrics.total_cost_minor > max_allowed_cost {
            rejected.push(RejectionReason::CostCeilingExceeded {
                baseline_total_minor: baseline_metrics.total_cost_minor,
                candidate_total_minor: candidate_metrics.total_cost_minor,
                max_allowed_minor: max_allowed_cost,
            });
        }

        let mut max_allowed_calls = if baseline_metrics.total_tool_calls == 0 {
            self.rule.max_additional_tool_calls.unwrap_or(0)
        } else {
            (baseline_metrics.total_tool_calls as f64 * self.rule.max_tool_call_increase_ratio)
                .floor()
                .min(u32::MAX as f64) as u32
        };
        if let Some(additional) = self.rule.max_additional_tool_calls {
            let additional_cap = baseline_metrics.total_tool_calls.saturating_add(additional);
            if baseline_metrics.total_tool_calls > 0 {
                max_allowed_calls = max_allowed_calls.min(additional_cap);
            }
        }
        if candidate_metrics.total_tool_calls > max_allowed_calls {
            rejected.push(RejectionReason::ToolCallCeilingExceeded {
                baseline_total_calls: baseline_metrics.total_tool_calls,
                candidate_total_calls: candidate_metrics.total_tool_calls,
                max_allowed_calls,
            });
        }

        if comparisons.len() < self.rule.min_held_out_examples {
            inconclusive.push(InconclusiveReason::InsufficientHeldOutExamples {
                completed: comparisons.len(),
                required: self.rule.min_held_out_examples,
            });
        }
        if invalid_count > 0 {
            inconclusive.push(InconclusiveReason::InvalidTrials {
                invalid: invalid_count,
                completed: comparisons.len(),
            });
            // An invalid trial output that slipped past construction
            // (for example a NaN score stored through the pub fields)
            // is also recorded as a rejection-grade observation when
            // no valid comparison exists to prove otherwise. The
            // inconclusive verdict still wins only when there are
            // already rejections; see the verdict assembly below.
        }
        let positive = comparisons.iter().filter(|c| c.quality_delta > 0.0).count();
        let negative = comparisons.iter().filter(|c| c.quality_delta < 0.0).count();
        if positive > 0
            && negative > 0
            && quality_delta >= self.rule.min_quality_improvement
            && comparisons.len() >= self.rule.min_held_out_examples
        {
            inconclusive.push(InconclusiveReason::HighVariance {
                positive_examples: positive,
                negative_examples: negative,
            });
        }

        Ok(TrialRun {
            report,
            rejected,
            inconclusive,
        })
    }
}
