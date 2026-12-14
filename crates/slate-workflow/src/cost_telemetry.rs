//! SLA-73: production cost, failure, and fallback telemetry.
//!
//! [`ProductionTelemetryLedger`] records one entry per *actual*
//! provider request, keyed by `(run_id, request_key, attempt_id)`
//! inside a strict `(project_id, run_id)` scope. Replaying the same
//! key on resume never double-counts cost or provider usage, a
//! checkpoint reuse is recorded separately at verified zero cost,
//! and a provisional unknown cost can later settle to an exact cost
//! on the same single attempt record.
//!
//! Money follows the workspace convention: integer minor units
//! (`MinorUnits`, ISO 4217) with an explicit currency string.
//! [`ObservedCost::Unknown`] is never zero: a run containing any
//! unknown-cost request reports `exact_total_minor() == None`.
//!
//! Every free-text field (failure reasons, validation details,
//! fallback explanations, provider identifiers, unknown-cost
//! reasons) is scrubbed with the shared earliest-match credential
//! scrubber from [`crate::policy_guard::scrub_credentials`] before
//! storage, so stored records and exported reports cannot leak a
//! credential. Identifiers (project/run/stage/subject/request/
//! attempt) are typed keys, not free text, and are not scrubbed.

use crate::policy_guard::scrub_credentials;
use crate::StageFailureClass;
use slate_domain::*;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// Observed cost of one actual provider request.
///
/// `Exact` includes a verified zero (`minor_units: 0`) for
/// offline, cached, or free stages. `Unknown` means the charge
/// could not be observed (provider response lost, outcome unknown,
/// provider omitted billing usage); it is explicitly *not* zero
/// and must never be aggregated as `0`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ObservedCost {
    /// Verified charge in ISO 4217 minor units.
    Exact {
        /// Amount in the currency's minor units.
        minor_units: u64,
        /// ISO 4217 currency code, e.g. `USD`.
        currency: String,
    },
    /// Charge not observable for this request. Never zero.
    Unknown {
        /// Scrubbed explanation of why the cost is unknown.
        reason: String,
    },
}
impl ObservedCost {
    /// Exact cost in `currency` minor units.
    pub fn exact(minor_units: u64, currency: impl Into<String>) -> Self {
        Self::Exact {
            minor_units,
            currency: currency.into(),
        }
    }
    /// Verified `$0.00` for an offline, cached, or free request.
    pub fn exact_zero(currency: impl Into<String>) -> Self {
        Self::exact(0, currency)
    }
    /// Unobservable cost; `reason` is credential-scrubbed.
    pub fn unknown(reason: impl Into<String>) -> Self {
        Self::Unknown {
            reason: scrub_credentials(&reason.into()),
        }
    }
    /// `Some(minor_units)` only for an exact cost.
    pub fn minor_units(&self) -> Option<u64> {
        match self {
            Self::Exact { minor_units, .. } => Some(*minor_units),
            Self::Unknown { .. } => None,
        }
    }
    pub fn is_exact(&self) -> bool {
        matches!(self, Self::Exact { .. })
    }
    pub fn is_unknown(&self) -> bool {
        matches!(self, Self::Unknown { .. })
    }
    pub fn as_str_kind(&self) -> &'static str {
        match self {
            Self::Exact { .. } => "exact",
            Self::Unknown { .. } => "unknown",
        }
    }
    fn scrubbed(&self) -> Self {
        match self {
            Self::Exact {
                minor_units,
                currency,
            } => Self::Exact {
                minor_units: *minor_units,
                currency: scrub_credentials(currency),
            },
            Self::Unknown { reason } => Self::Unknown {
                reason: scrub_credentials(reason),
            },
        }
    }
}
impl fmt::Display for ObservedCost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Exact {
                minor_units,
                currency,
            } => write!(f, "{minor_units} {currency}"),
            Self::Unknown { reason } => write!(f, "unknown cost ({reason})"),
        }
    }
}

/// Checked `u128` aggregation over the actual requests of one run.
///
/// `known_actual_minor` sums only exact costs; unknown-cost
/// requests contribute nothing to it and are counted separately so
/// a caller can never mistake a partially-known run for a
/// fully-known (or zero-cost) one.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CostSummary {
    /// The single ISO 4217 currency of the run's exact actual
    /// costs. `None` when no actual request has an exact cost
    /// (all unknown, or no attempts). Mixed currencies in one
    /// run are rejected at record/settle time, so this is the
    /// only currency `known_actual_minor` can be denominated in.
    pub currency: Option<String>,
    /// Sum of every exact actual cost, in minor units.
    pub known_actual_minor: u128,
    /// Sum of reserved (held) amounts over actual requests.
    pub reserved_minor: u128,
    /// Number of actual requests whose cost is unknown.
    pub unknown_cost_request_count: usize,
    /// True when any actual request has unknown cost.
    pub has_unknown_cost: bool,
}
impl CostSummary {
    /// Total only when every actual request cost is exact.
    /// Returns `None` whenever any request cost is unknown —
    /// an unknown cost is never reported as zero.
    pub fn exact_total_minor(&self) -> Option<u128> {
        if self.unknown_cost_request_count == 0 && !self.has_unknown_cost {
            Some(self.known_actual_minor)
        } else {
            None
        }
    }
}

/// Provider-reported usage for one actual request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProviderUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub media_units: u64,
    /// Provider identifier (scrubbed before storage).
    pub provider_id: String,
    /// Model identifier (scrubbed before storage).
    pub model_id: String,
}
impl ProviderUsage {
    fn scrubbed(mut self) -> Self {
        self.provider_id = scrub_credentials(&self.provider_id);
        self.model_id = scrub_credentials(&self.model_id);
        self
    }
}

/// Outcome of one recorded stage attempt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StageAttemptOutcome {
    /// The provider request succeeded and produced its artifacts.
    Succeeded,
    /// The provider request failed; `class` is the recovery
    /// classification and `reason` is scrubbed before storage.
    Failed {
        class: StageFailureClass,
        reason: String,
    },
    /// Completed work reused from a checkpoint on resume: no new
    /// provider request was made and no cost was charged again.
    ReusedCheckpoint,
    /// Alias spelling of [`Self::ReusedCheckpoint`]; handled
    /// identically (recorded as a checkpoint reuse, never an
    /// actual request).
    ReusedFromCheckpoint,
    /// The provider outcome is unknown (response lost after
    /// dispatch); the cost is normally
    /// [`ObservedCost::Unknown`] until reconciled.
    OutcomeUnknown,
    /// The attempt was cancelled before completion.
    Cancelled,
}
impl StageAttemptOutcome {
    pub fn is_reused(&self) -> bool {
        matches!(self, Self::ReusedCheckpoint | Self::ReusedFromCheckpoint)
    }
    pub fn is_failed(&self) -> bool {
        matches!(self, Self::Failed { .. })
    }
    pub fn is_actual_request(&self) -> bool {
        !self.is_reused()
    }
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Succeeded => "succeeded",
            Self::Failed { .. } => "failed",
            Self::ReusedCheckpoint | Self::ReusedFromCheckpoint => "reused_checkpoint",
            Self::OutcomeUnknown => "outcome_unknown",
            Self::Cancelled => "cancelled",
        }
    }
    fn scrubbed(self) -> Self {
        match self {
            Self::Failed { class, reason } => Self::Failed {
                class,
                reason: scrub_credentials(&reason),
            },
            other => other,
        }
    }
}

/// One stage attempt's telemetry: duration, reserved and actual
/// (observed) cost, provider usage, output artifacts, and outcome,
/// tied to `(project_id, run_id, stage_id, request_key, attempt_id)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StageAttemptTelemetry {
    pub project_id: ProjectId,
    pub run_id: RunId,
    pub stage_id: StageId,
    pub subject_id: SubjectKey,
    pub attempt_id: AttemptId,
    pub request_key: RequestKey,
    /// Wall-clock duration of this attempt in milliseconds.
    pub duration_ms: u64,
    /// Amount reserved before dispatch, in minor units.
    pub reserved_cost: u64,
    /// Observed actual cost; `Unknown` is never treated as zero.
    pub actual_cost: ObservedCost,
    pub provider_usage: Option<ProviderUsage>,
    pub artifact_hashes: Vec<ContentHash>,
    pub outcome: StageAttemptOutcome,
}
impl StageAttemptTelemetry {
    /// Checkpoint-reuse record for a completed stage resumed
    /// without a new provider request: verified exact zero cost,
    /// never an actual request. `currency` names the run currency
    /// for the zero so a report stays unit-consistent.
    #[allow(clippy::too_many_arguments)]
    pub fn reused_from_checkpoint(
        project_id: ProjectId,
        run_id: RunId,
        stage_id: StageId,
        subject_id: SubjectKey,
        request_key: RequestKey,
        attempt_id: AttemptId,
        duration_ms: u64,
        currency: impl Into<String>,
        artifact_hashes: Vec<ContentHash>,
    ) -> Self {
        Self {
            project_id,
            run_id,
            stage_id,
            subject_id,
            attempt_id,
            request_key,
            duration_ms,
            reserved_cost: 0,
            actual_cost: ObservedCost::exact_zero(currency),
            provider_usage: None,
            artifact_hashes,
            outcome: StageAttemptOutcome::ReusedFromCheckpoint,
        }
    }
    pub fn is_reused(&self) -> bool {
        self.outcome.is_reused()
    }
    pub fn is_actual_request(&self) -> bool {
        self.outcome.is_actual_request()
    }
    fn scrubbed(mut self) -> Self {
        self.actual_cost = self.actual_cost.scrubbed();
        self.provider_usage = self.provider_usage.map(ProviderUsage::scrubbed);
        self.outcome = self.outcome.scrubbed();
        self
    }
}

/// A validation failure tied to a stage attempt and (when known)
/// the offending artifact. `detail` is scrubbed before storage.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ValidationFailureRecord {
    pub project_id: ProjectId,
    pub run_id: RunId,
    pub stage_id: StageId,
    pub subject_id: SubjectKey,
    pub attempt_id: AttemptId,
    /// Stable rule code that failed (scrubbed before storage).
    pub rule_code: String,
    /// Human-readable detail (scrubbed before storage).
    pub detail: String,
    pub artifact_hash: Option<ContentHash>,
}
impl ValidationFailureRecord {
    fn scrubbed(mut self) -> Self {
        self.rule_code = scrub_credentials(&self.rule_code);
        self.detail = scrub_credentials(&self.detail);
        self
    }
}

/// Explanation of one fallback choice against run and artifact
/// identifiers. All free text is scrubbed before storage.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FallbackDecision {
    pub project_id: ProjectId,
    pub run_id: RunId,
    pub stage_id: StageId,
    pub subject_id: SubjectKey,
    pub attempt_id: Option<AttemptId>,
    /// Primary option that could not be used (scrubbed).
    pub primary_option: String,
    /// Fallback actually selected (scrubbed).
    pub selected_fallback: String,
    /// Why the fallback was selected (scrubbed).
    pub reason: String,
    /// Stable trigger code, e.g. `primary_rate_limited` (scrubbed).
    pub trigger_code: String,
    /// Cost impact of the fallback choice; `Unknown` when the
    /// fallback charge is not yet observable. Not added to the
    /// run's actual-cost summary (the fallback attempt's own
    /// recorded cost is).
    pub cost_impact: ObservedCost,
    /// Artifact produced through the fallback, when known.
    pub artifact_hash: Option<ContentHash>,
}
impl FallbackDecision {
    fn scrubbed(mut self) -> Self {
        self.primary_option = scrub_credentials(&self.primary_option);
        self.selected_fallback = scrub_credentials(&self.selected_fallback);
        self.reason = scrub_credentials(&self.reason);
        self.trigger_code = scrub_credentials(&self.trigger_code);
        self.cost_impact = self.cost_impact.scrubbed();
        self
    }
}

/// One failed attempt, identifying its stage explicitly.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FailedStageRecord {
    pub stage_id: StageId,
    pub subject_id: SubjectKey,
    pub attempt_id: AttemptId,
    pub request_key: RequestKey,
    pub class: StageFailureClass,
    /// Scrubbed failure reason.
    pub reason: String,
    pub duration_ms: u64,
    pub actual_cost: ObservedCost,
    /// First output artifact hash of the attempt, when any.
    pub artifact_hash: Option<ContentHash>,
}
/// Alias for [`FailedStageRecord`].
pub type FailedStage = FailedStageRecord;

/// Overall status of a run cost report.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RunReportStatus {
    Pending,
    Running,
    Succeeded,
    Failed,
    OutcomeUnknown,
    Cancelled,
}
impl RunReportStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Running => "running",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::OutcomeUnknown => "outcome_unknown",
            Self::Cancelled => "cancelled",
        }
    }
}

/// Per-`(stage_id, subject_id)` roll-up in a [`RunCostReport`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StageReport {
    pub stage_id: StageId,
    pub subject_id: SubjectKey,
    /// Every recorded attempt for this stage/subject, in
    /// `(request_key, attempt_id)` order.
    pub attempts: Vec<StageAttemptTelemetry>,
    /// Actual (non-reused) requests for this stage/subject.
    pub actual_request_count: usize,
    pub reused_checkpoint_count: usize,
    /// Sum of actual-attempt durations (reuse durations excluded).
    pub total_duration_ms: u64,
    pub known_actual_minor: u128,
    pub reserved_minor: u128,
    pub unknown_cost_request_count: usize,
    pub has_unknown_cost: bool,
    pub failed_attempt_count: usize,
    /// Deduplicated output artifact hashes, sorted.
    pub artifact_hashes: Vec<ContentHash>,
}
impl StageReport {
    pub fn exact_total_minor(&self) -> Option<u128> {
        if self.unknown_cost_request_count == 0 && !self.has_unknown_cost {
            Some(self.known_actual_minor)
        } else {
            None
        }
    }
}

/// Errors from the telemetry ledger. Display text is scrubbed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TelemetryError {
    /// Write/query presented a different project than the scope.
    CrossProject {
        expected: ProjectId,
        presented: ProjectId,
    },
    /// Write/query presented a different run than the scope.
    RunMismatch { expected: RunId, presented: RunId },
    /// Same `(request_key, attempt_id)` with a conflicting record:
    /// a settled exact cost can never be rewritten to a different
    /// cost or downgraded to unknown.
    Conflict {
        request_key: RequestKey,
        attempt_id: AttemptId,
        detail: String,
    },
    /// Settlement targeted an unknown attempt key.
    NotFound {
        request_key: RequestKey,
        attempt_id: AttemptId,
    },
    /// Checked arithmetic overflowed (`u128` money / `u64` time).
    Overflow,
    /// An exact cost presented a currency different from the
    /// single currency already established for this run.
    /// Minor units in different currencies are never summed.
    CurrencyMismatch { expected: String, presented: String },
}
impl fmt::Display for TelemetryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::CrossProject {
                expected,
                presented,
            } => write!(
                f,
                "cross-project telemetry rejected: expected {expected}, presented {presented}"
            ),
            Self::RunMismatch {
                expected,
                presented,
            } => write!(
                f,
                "telemetry run mismatch: expected {expected}, presented {presented}"
            ),
            Self::Conflict {
                request_key,
                attempt_id,
                detail,
            } => write!(
                f,
                "telemetry conflict for {request_key} attempt {attempt_id}: {}",
                scrub_credentials(detail)
            ),
            Self::NotFound {
                request_key,
                attempt_id,
            } => write!(f, "no telemetry for {request_key} attempt {attempt_id}"),
            Self::Overflow => write!(f, "telemetry aggregation overflow"),
            Self::CurrencyMismatch {
                expected,
                presented,
            } => write!(
                f,
                "telemetry currency mismatch: expected {}, presented {}",
                scrub_credentials(expected),
                scrub_credentials(presented)
            ),
        }
    }
}
impl std::error::Error for TelemetryError {}

/// Result of recording one attempt (or settling one provisional).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordOutcome {
    /// New actual request recorded.
    Recorded,
    /// Checkpoint reuse recorded (never an actual request).
    ReusedRecorded,
    /// Identical key already recorded; nothing double-counted.
    Duplicate,
    /// Provisional (unknown) record settled to an exact cost on
    /// the same single attempt.
    Settled,
    /// Existing unknown-cost record updated in place.
    Updated,
}

/// Durable, secret-scrubbed summary of one run's production cost,
/// failures, and fallbacks. Exportable as canonical JSON.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunCostReport {
    pub project_id: ProjectId,
    pub run_id: RunId,
    pub status: RunReportStatus,
    /// Every failed attempt, identifying its stage explicitly —
    /// including a stage that later succeeded on retry.
    pub failed_stages: Vec<FailedStageRecord>,
    pub stages: Vec<StageReport>,
    pub validation_failures: Vec<ValidationFailureRecord>,
    pub fallbacks: Vec<FallbackDecision>,
    pub cost_summary: CostSummary,
    /// Sum of actual-attempt durations (reuse durations excluded).
    pub total_duration_ms: u64,
    /// Number of actual provider requests counted once each.
    pub actual_request_count: usize,
    pub reused_checkpoint_count: usize,
}
impl RunCostReport {
    pub fn known_actual_minor(&self) -> u128 {
        self.cost_summary.known_actual_minor
    }
    /// `Some` only when no actual request has unknown cost.
    pub fn exact_total_minor(&self) -> Option<u128> {
        self.cost_summary.exact_total_minor()
    }
    /// Canonical deterministic JSON export: fixed field order,
    /// sorted collections, escaped strings, `null` for an unknown
    /// exact total. Contains no secret values (every stored text
    /// field was scrubbed before recording).
    pub fn to_json(&self) -> String {
        let mut out = String::new();
        out.push('{');
        push_str_field(&mut out, "project_id", self.project_id.as_str(), true);
        push_str_field(&mut out, "run_id", self.run_id.as_str(), false);
        push_str_field(&mut out, "status", self.status.as_str(), false);
        out.push_str(",\"cost_summary\":");
        push_cost_summary_json(&mut out, &self.cost_summary);
        push_u64_field(&mut out, "total_duration_ms", self.total_duration_ms, false);
        push_usize_field(
            &mut out,
            "actual_request_count",
            self.actual_request_count,
            false,
        );
        push_usize_field(
            &mut out,
            "reused_checkpoint_count",
            self.reused_checkpoint_count,
            false,
        );
        out.push_str(",\"failed_stages\":[");
        for (i, f) in self.failed_stages.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            push_failed_stage_json(&mut out, f);
        }
        out.push_str("],\"stages\":[");
        for (i, s) in self.stages.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            push_stage_report_json(&mut out, s);
        }
        out.push_str("],\"validation_failures\":[");
        for (i, v) in self.validation_failures.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            push_validation_failure_json(&mut out, v);
        }
        out.push_str("],\"fallbacks\":[");
        for (i, v) in self.fallbacks.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            push_fallback_json(&mut out, v);
        }
        out.push_str("]}");
        out
    }
    /// Alias for [`Self::to_json`].
    pub fn to_canonical_json(&self) -> String {
        self.to_json()
    }
    /// Alias for [`Self::to_json`].
    pub fn export_json(&self) -> String {
        self.to_json()
    }
}
impl fmt::Display for RunCostReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "run {} project {} status {} actual_requests {} reused {} known_actual_minor {} exact_total {:?}",
            self.run_id,
            self.project_id,
            self.status.as_str(),
            self.actual_request_count,
            self.reused_checkpoint_count,
            self.cost_summary.known_actual_minor,
            self.cost_summary.exact_total_minor()
        )
    }
}

fn json_escape_into(out: &mut String, value: &str) {
    out.push('"');
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}
fn push_str_field(out: &mut String, name: &str, value: &str, first: bool) {
    if !first {
        out.push(',');
    }
    json_escape_into(out, name);
    out.push(':');
    json_escape_into(out, &scrub_credentials(value));
}
fn push_u64_field(out: &mut String, name: &str, value: u64, first: bool) {
    if !first {
        out.push(',');
    }
    json_escape_into(out, name);
    out.push(':');
    out.push_str(&value.to_string());
}
fn push_usize_field(out: &mut String, name: &str, value: usize, first: bool) {
    if !first {
        out.push(',');
    }
    json_escape_into(out, name);
    out.push(':');
    out.push_str(&value.to_string());
}
fn push_u128_field(out: &mut String, name: &str, value: u128, first: bool) {
    if !first {
        out.push(',');
    }
    json_escape_into(out, name);
    out.push(':');
    out.push_str(&value.to_string());
}
fn push_bool_field(out: &mut String, name: &str, value: bool, first: bool) {
    if !first {
        out.push(',');
    }
    json_escape_into(out, name);
    out.push(':');
    out.push_str(if value { "true" } else { "false" });
}
fn push_opt_hash_field(out: &mut String, name: &str, value: &Option<ContentHash>, first: bool) {
    if !first {
        out.push(',');
    }
    json_escape_into(out, name);
    out.push(':');
    match value {
        Some(hash) => json_escape_into(out, hash.as_str()),
        None => out.push_str("null"),
    }
}
fn push_cost_json(out: &mut String, cost: &ObservedCost) {
    match cost {
        ObservedCost::Exact {
            minor_units,
            currency,
        } => {
            out.push_str("{\"kind\":\"exact\"");
            push_u64_field(out, "minor_units", *minor_units, false);
            push_str_field(out, "currency", currency, false);
            out.push('}');
        }
        ObservedCost::Unknown { reason } => {
            out.push_str("{\"kind\":\"unknown\"");
            push_str_field(out, "reason", reason, false);
            out.push('}');
        }
    }
}
fn push_cost_summary_json(out: &mut String, summary: &CostSummary) {
    out.push('{');
    push_u128_field(out, "known_actual_minor", summary.known_actual_minor, true);
    push_u128_field(out, "reserved_minor", summary.reserved_minor, false);
    push_usize_field(
        out,
        "unknown_cost_request_count",
        summary.unknown_cost_request_count,
        false,
    );
    push_bool_field(out, "has_unknown_cost", summary.has_unknown_cost, false);
    match &summary.currency {
        Some(currency) => push_str_field(out, "currency", currency, false),
        None => out.push_str(",\"currency\":null"),
    }
    json_escape_into(out, "exact_total_minor");
    out.push(':');
    match summary.exact_total_minor() {
        Some(total) => out.push_str(&total.to_string()),
        None => out.push_str("null"),
    }
    out.push('}');
}
fn push_failed_stage_json(out: &mut String, f: &FailedStageRecord) {
    out.push('{');
    push_str_field(out, "stage_id", f.stage_id.as_str(), true);
    push_str_field(out, "subject_id", f.subject_id.as_str(), false);
    push_str_field(out, "attempt_id", f.attempt_id.as_str(), false);
    push_str_field(out, "request_key", f.request_key.as_str(), false);
    push_str_field(out, "class", f.class.as_str(), false);
    push_str_field(out, "reason", &f.reason, false);
    push_u64_field(out, "duration_ms", f.duration_ms, false);
    out.push_str(",\"actual_cost\":");
    push_cost_json(out, &f.actual_cost);
    push_opt_hash_field(out, "artifact_hash", &f.artifact_hash, false);
    out.push('}');
}
fn push_attempt_json(out: &mut String, a: &StageAttemptTelemetry) {
    out.push('{');
    push_str_field(out, "project_id", a.project_id.as_str(), true);
    push_str_field(out, "run_id", a.run_id.as_str(), false);
    push_str_field(out, "stage_id", a.stage_id.as_str(), false);
    push_str_field(out, "subject_id", a.subject_id.as_str(), false);
    push_str_field(out, "attempt_id", a.attempt_id.as_str(), false);
    push_str_field(out, "request_key", a.request_key.as_str(), false);
    push_u64_field(out, "duration_ms", a.duration_ms, false);
    push_u64_field(out, "reserved_cost", a.reserved_cost, false);
    out.push_str(",\"actual_cost\":");
    push_cost_json(out, &a.actual_cost);
    out.push_str(",\"provider_usage\":");
    match &a.provider_usage {
        None => out.push_str("null"),
        Some(u) => {
            out.push('{');
            push_u64_field(out, "input_tokens", u.input_tokens, true);
            push_u64_field(out, "output_tokens", u.output_tokens, false);
            push_u64_field(out, "media_units", u.media_units, false);
            push_str_field(out, "provider_id", &u.provider_id, false);
            push_str_field(out, "model_id", &u.model_id, false);
            out.push('}');
        }
    }
    out.push_str(",\"artifact_hashes\":[");
    for (i, h) in a.artifact_hashes.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        json_escape_into(out, h.as_str());
    }
    out.push_str("],\"outcome\":");
    match &a.outcome {
        StageAttemptOutcome::Failed { class, reason } => {
            out.push_str("{\"kind\":\"failed\"");
            push_str_field(out, "class", class.as_str(), false);
            push_str_field(out, "reason", reason, false);
            out.push('}');
        }
        other => {
            out.push_str("{\"kind\":");
            json_escape_into(out, other.as_str());
            out.push('}');
        }
    }
    out.push('}');
}
fn push_stage_report_json(out: &mut String, s: &StageReport) {
    out.push('{');
    push_str_field(out, "stage_id", s.stage_id.as_str(), true);
    push_str_field(out, "subject_id", s.subject_id.as_str(), false);
    push_usize_field(out, "actual_request_count", s.actual_request_count, false);
    push_usize_field(
        out,
        "reused_checkpoint_count",
        s.reused_checkpoint_count,
        false,
    );
    push_u64_field(out, "total_duration_ms", s.total_duration_ms, false);
    push_u128_field(out, "known_actual_minor", s.known_actual_minor, false);
    push_u128_field(out, "reserved_minor", s.reserved_minor, false);
    push_usize_field(
        out,
        "unknown_cost_request_count",
        s.unknown_cost_request_count,
        false,
    );
    push_bool_field(out, "has_unknown_cost", s.has_unknown_cost, false);
    push_usize_field(out, "failed_attempt_count", s.failed_attempt_count, false);
    out.push_str(",\"artifact_hashes\":[");
    for (i, h) in s.artifact_hashes.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        json_escape_into(out, h.as_str());
    }
    out.push_str("],\"attempts\":[");
    for (i, a) in s.attempts.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        push_attempt_json(out, a);
    }
    out.push_str("]}");
}
fn push_validation_failure_json(out: &mut String, v: &ValidationFailureRecord) {
    out.push('{');
    push_str_field(out, "project_id", v.project_id.as_str(), true);
    push_str_field(out, "run_id", v.run_id.as_str(), false);
    push_str_field(out, "stage_id", v.stage_id.as_str(), false);
    push_str_field(out, "subject_id", v.subject_id.as_str(), false);
    push_str_field(out, "attempt_id", v.attempt_id.as_str(), false);
    push_str_field(out, "rule_code", &v.rule_code, false);
    push_str_field(out, "detail", &v.detail, false);
    push_opt_hash_field(out, "artifact_hash", &v.artifact_hash, false);
    out.push('}');
}
fn push_fallback_json(out: &mut String, v: &FallbackDecision) {
    out.push('{');
    push_str_field(out, "project_id", v.project_id.as_str(), true);
    push_str_field(out, "run_id", v.run_id.as_str(), false);
    push_str_field(out, "stage_id", v.stage_id.as_str(), false);
    push_str_field(out, "subject_id", v.subject_id.as_str(), false);
    match &v.attempt_id {
        Some(a) => push_str_field(out, "attempt_id", a.as_str(), false),
        None => {
            out.push_str(",\"attempt_id\":null");
        }
    }
    push_str_field(out, "primary_option", &v.primary_option, false);
    push_str_field(out, "selected_fallback", &v.selected_fallback, false);
    push_str_field(out, "reason", &v.reason, false);
    push_str_field(out, "trigger_code", &v.trigger_code, false);
    out.push_str(",\"cost_impact\":");
    push_cost_json(out, &v.cost_impact);
    push_opt_hash_field(out, "artifact_hash", &v.artifact_hash, false);
    out.push('}');
}

/// Request-keyed, deduplicated telemetry ledger for one
/// `(project_id, run_id)` scope. Writes and queries outside the
/// scope fail closed.
///
/// Deduplication contract:
/// - an actual request is keyed by `(request_key, attempt_id)`;
///   an identical replay is a no-op and never double-counts cost
///   or provider usage;
/// - a checkpoint reuse is never an actual request: with a fresh
///   key it is stored as a reuse record, and with the original
///   attempt's key it is remembered once as a reuse event without
///   overwriting (or re-charging) the original record;
/// - a provisional record settles exactly once: `Unknown` cost may
///   be replaced by an `Exact` cost on the same attempt (via
///   [`Self::record_attempt`] or [`Self::settle_attempt`]), but a
///   settled exact cost can never change or downgrade to unknown.
#[derive(Clone, Debug)]
pub struct ProductionTelemetryLedger {
    project_id: ProjectId,
    run_id: RunId,
    attempts: BTreeMap<(String, String), StageAttemptTelemetry>,
    /// Insertion sequence per attempt key, assigned once when the
    /// attempt is first recorded. Settlement updates an attempt in
    /// place and keeps its original sequence, so "latest attempt"
    /// means latest-recorded, not lexicographically last.
    attempt_sequences: BTreeMap<(String, String), u64>,
    next_attempt_sequence: u64,
    /// Reuse events whose key collides with a stored original
    /// attempt; counted once each, never stored as attempts.
    reused_collision_keys: BTreeSet<(String, String)>,
    validation_failures: Vec<ValidationFailureRecord>,
    fallbacks: Vec<FallbackDecision>,
    explicit_status: Option<RunReportStatus>,
}
impl ProductionTelemetryLedger {
    pub fn new(project_id: ProjectId, run_id: RunId) -> Self {
        Self {
            project_id,
            run_id,
            attempts: BTreeMap::new(),
            attempt_sequences: BTreeMap::new(),
            next_attempt_sequence: 0,
            reused_collision_keys: BTreeSet::new(),
            validation_failures: Vec::new(),
            fallbacks: Vec::new(),
            explicit_status: None,
        }
    }
    pub fn project_id(&self) -> &ProjectId {
        &self.project_id
    }
    pub fn run_id(&self) -> &RunId {
        &self.run_id
    }
    pub fn set_status(&mut self, status: RunReportStatus) {
        self.explicit_status = Some(status);
    }
    /// All stored attempts (actual and fresh-key reuse records),
    /// in `(request_key, attempt_id)` order.
    pub fn attempts(&self) -> Vec<StageAttemptTelemetry> {
        self.attempts.values().cloned().collect()
    }
    pub fn actual_request_count(&self) -> usize {
        self.attempts
            .values()
            .filter(|a| a.is_actual_request())
            .count()
    }
    pub fn reused_checkpoint_count(&self) -> usize {
        self.attempts.values().filter(|a| a.is_reused()).count() + self.reused_collision_keys.len()
    }

    fn check_scope(&self, project_id: &ProjectId, run_id: &RunId) -> Result<(), TelemetryError> {
        if project_id != &self.project_id {
            return Err(TelemetryError::CrossProject {
                expected: self.project_id.clone(),
                presented: project_id.clone(),
            });
        }
        if run_id != &self.run_id {
            return Err(TelemetryError::RunMismatch {
                expected: self.run_id.clone(),
                presented: run_id.clone(),
            });
        }
        Ok(())
    }
    fn key(attempt: &StageAttemptTelemetry) -> (String, String) {
        (
            attempt.request_key.as_str().to_string(),
            attempt.attempt_id.as_str().to_string(),
        )
    }
    fn assign_attempt_sequence(&mut self, key: &(String, String)) {
        if !self.attempt_sequences.contains_key(key) {
            let sequence = self.next_attempt_sequence;
            self.next_attempt_sequence += 1;
            self.attempt_sequences.insert(key.clone(), sequence);
        }
    }
    /// The single currency established by stored exact costs,
    /// optionally ignoring one attempt key (the one being settled).
    fn established_currency(&self, exclude: Option<&(String, String)>) -> Option<String> {
        for (key, attempt) in &self.attempts {
            if Some(key) == exclude {
                continue;
            }
            if let ObservedCost::Exact { currency, .. } = &attempt.actual_cost {
                return Some(currency.clone());
            }
        }
        None
    }
    fn check_currency(
        &self,
        cost: &ObservedCost,
        exclude: Option<&(String, String)>,
    ) -> Result<(), TelemetryError> {
        let ObservedCost::Exact { currency, .. } = cost else {
            return Ok(());
        };
        if let Some(expected) = self.established_currency(exclude) {
            if expected != *currency {
                return Err(TelemetryError::CurrencyMismatch {
                    expected,
                    presented: currency.clone(),
                });
            }
        }
        Ok(())
    }
    fn conflict(attempt: &StageAttemptTelemetry, detail: &str) -> TelemetryError {
        TelemetryError::Conflict {
            request_key: attempt.request_key.clone(),
            attempt_id: attempt.attempt_id.clone(),
            detail: scrub_credentials(detail),
        }
    }

    /// Record one attempt. See the type-level deduplication
    /// contract; all free-text fields are scrubbed before storage.
    pub fn record_attempt(
        &mut self,
        telemetry: StageAttemptTelemetry,
    ) -> Result<RecordOutcome, TelemetryError> {
        self.check_scope(&telemetry.project_id, &telemetry.run_id)?;
        let telemetry = telemetry.scrubbed();
        let key = Self::key(&telemetry);
        let Some(existing) = self.attempts.get(&key) else {
            self.check_currency(&telemetry.actual_cost, None)?;
            let reused = telemetry.is_reused();
            self.assign_attempt_sequence(&key);
            self.attempts.insert(key, telemetry);
            return Ok(if reused {
                RecordOutcome::ReusedRecorded
            } else {
                RecordOutcome::Recorded
            });
        };
        if *existing == telemetry {
            return Ok(RecordOutcome::Duplicate);
        }
        if telemetry.is_reused() {
            if existing.is_reused() {
                return Ok(RecordOutcome::Duplicate);
            }
            // Reuse of the stored original attempt: remember the
            // reuse once, never overwrite or re-charge the original.
            if self.reused_collision_keys.contains(&key) {
                return Ok(RecordOutcome::Duplicate);
            }
            self.reused_collision_keys.insert(key);
            return Ok(RecordOutcome::ReusedRecorded);
        }
        if existing.is_reused() {
            // An actual request arriving under a key previously
            // recorded only as a reuse placeholder replaces it.
            self.check_currency(&telemetry.actual_cost, Some(&key))?;
            self.attempts.insert(key, telemetry);
            return Ok(RecordOutcome::Recorded);
        }
        // Snapshot the immutable-identity comparison before any
        // in-place settlement: settling an unknown-cost record
        // under a different stage/subject would charge the wrong
        // stage, so any identity divergence is a conflict.
        let identity_mismatch = existing.project_id != telemetry.project_id
            || existing.run_id != telemetry.run_id
            || existing.stage_id != telemetry.stage_id
            || existing.subject_id != telemetry.subject_id;
        match (&existing.actual_cost, &telemetry.actual_cost) {
            (ObservedCost::Exact { .. }, ObservedCost::Exact { .. }) => Err(Self::conflict(
                &telemetry,
                "settled exact cost cannot change for the same request and attempt",
            )),
            (ObservedCost::Exact { .. }, ObservedCost::Unknown { .. }) => Err(Self::conflict(
                &telemetry,
                "settled exact cost cannot be downgraded to unknown",
            )),
            (ObservedCost::Unknown { .. }, ObservedCost::Exact { .. }) => {
                if identity_mismatch {
                    return Err(Self::conflict(
                        &telemetry,
                        "attempt identity mismatch for the same request and attempt",
                    ));
                }
                self.check_currency(&telemetry.actual_cost, Some(&key))?;
                self.settle_in_place(key, telemetry)?;
                Ok(RecordOutcome::Settled)
            }
            (ObservedCost::Unknown { .. }, ObservedCost::Unknown { .. }) => {
                if identity_mismatch {
                    return Err(Self::conflict(
                        &telemetry,
                        "attempt identity mismatch for the same request and attempt",
                    ));
                }
                self.settle_in_place(key, telemetry)?;
                Ok(RecordOutcome::Updated)
            }
        }
    }

    fn settle_in_place(
        &mut self,
        key: (String, String),
        incoming: StageAttemptTelemetry,
    ) -> Result<(), TelemetryError> {
        let existing = self
            .attempts
            .get_mut(&key)
            .expect("caller checked the key exists");
        if incoming.duration_ms > 0 {
            existing.duration_ms = incoming.duration_ms;
        }
        if incoming.reserved_cost > 0 {
            existing.reserved_cost = incoming.reserved_cost;
        }
        existing.actual_cost = incoming.actual_cost;
        if incoming.provider_usage.is_some() {
            existing.provider_usage = incoming.provider_usage;
        }
        for hash in incoming.artifact_hashes {
            if !existing.artifact_hashes.contains(&hash) {
                existing.artifact_hashes.push(hash);
            }
        }
        existing.outcome = incoming.outcome;
        Ok(())
    }

    /// Settle one provisional attempt to its observed exact cost.
    /// Idempotent for the same exact cost; conflicts on a
    /// different cost once settled.
    #[allow(clippy::too_many_arguments)]
    pub fn settle_attempt(
        &mut self,
        request_key: &RequestKey,
        attempt_id: &AttemptId,
        actual_cost: ObservedCost,
        outcome: StageAttemptOutcome,
        provider_usage: Option<ProviderUsage>,
        duration_ms: u64,
        artifact_hashes: Vec<ContentHash>,
    ) -> Result<RecordOutcome, TelemetryError> {
        let key = (
            request_key.as_str().to_string(),
            attempt_id.as_str().to_string(),
        );
        let Some(existing) = self.attempts.get(&key) else {
            return Err(TelemetryError::NotFound {
                request_key: request_key.clone(),
                attempt_id: attempt_id.clone(),
            });
        };
        if existing.is_reused() {
            return Err(TelemetryError::Conflict {
                request_key: request_key.clone(),
                attempt_id: attempt_id.clone(),
                detail: "cannot settle a checkpoint-reuse record".to_string(),
            });
        }
        let actual_cost = actual_cost.scrubbed();
        if let ObservedCost::Exact { .. } = &existing.actual_cost {
            if existing.actual_cost == actual_cost {
                return Ok(RecordOutcome::Duplicate);
            }
            return Err(TelemetryError::Conflict {
                request_key: request_key.clone(),
                attempt_id: attempt_id.clone(),
                detail: "settled exact cost cannot change".to_string(),
            });
        }
        self.check_currency(&actual_cost, Some(&key))?;
        let incoming = StageAttemptTelemetry {
            project_id: existing.project_id.clone(),
            run_id: existing.run_id.clone(),
            stage_id: existing.stage_id.clone(),
            subject_id: existing.subject_id.clone(),
            attempt_id: attempt_id.clone(),
            request_key: request_key.clone(),
            duration_ms,
            reserved_cost: existing.reserved_cost,
            actual_cost,
            provider_usage,
            artifact_hashes,
            outcome,
        }
        .scrubbed();
        self.settle_in_place(key, incoming)?;
        Ok(RecordOutcome::Settled)
    }

    /// Record a validation failure (deduplicated; scrubbed).
    pub fn record_validation_failure(
        &mut self,
        record: ValidationFailureRecord,
    ) -> Result<RecordOutcome, TelemetryError> {
        self.check_scope(&record.project_id, &record.run_id)?;
        let record = record.scrubbed();
        if self.validation_failures.contains(&record) {
            return Ok(RecordOutcome::Duplicate);
        }
        self.validation_failures.push(record);
        Ok(RecordOutcome::Recorded)
    }

    /// Record a fallback decision (deduplicated; scrubbed).
    pub fn record_fallback(
        &mut self,
        decision: FallbackDecision,
    ) -> Result<RecordOutcome, TelemetryError> {
        self.check_scope(&decision.project_id, &decision.run_id)?;
        let decision = decision.scrubbed();
        if self.fallbacks.contains(&decision) {
            return Ok(RecordOutcome::Duplicate);
        }
        self.fallbacks.push(decision);
        Ok(RecordOutcome::Recorded)
    }

    /// Checked `u128` cost aggregation over actual requests only.
    pub fn summary(&self) -> Result<CostSummary, TelemetryError> {
        let mut summary = CostSummary::default();
        for attempt in self.attempts.values().filter(|a| a.is_actual_request()) {
            summary.reserved_minor = summary
                .reserved_minor
                .checked_add(u128::from(attempt.reserved_cost))
                .ok_or(TelemetryError::Overflow)?;
            match &attempt.actual_cost {
                ObservedCost::Exact {
                    minor_units,
                    currency,
                } => {
                    match &summary.currency {
                        Some(expected) if expected != currency => {
                            return Err(TelemetryError::CurrencyMismatch {
                                expected: expected.clone(),
                                presented: currency.clone(),
                            });
                        }
                        Some(_) => {}
                        None => summary.currency = Some(currency.clone()),
                    }
                    summary.known_actual_minor = summary
                        .known_actual_minor
                        .checked_add(u128::from(*minor_units))
                        .ok_or(TelemetryError::Overflow)?;
                }
                ObservedCost::Unknown { .. } => {
                    summary.unknown_cost_request_count = summary
                        .unknown_cost_request_count
                        .checked_add(1)
                        .ok_or(TelemetryError::Overflow)?;
                }
            }
        }
        summary.has_unknown_cost = summary.unknown_cost_request_count > 0;
        Ok(summary)
    }

    /// Build the report for this ledger's own scope.
    pub fn report(&self) -> Result<RunCostReport, TelemetryError> {
        self.report_for(&self.project_id.clone(), &self.run_id.clone())
    }

    /// Build the report only for the ledger's exact
    /// `(project_id, run_id)` scope; anything else is rejected.
    pub fn report_for(
        &self,
        project_id: &ProjectId,
        run_id: &RunId,
    ) -> Result<RunCostReport, TelemetryError> {
        self.check_scope(project_id, run_id)?;
        let cost_summary = self.summary()?;
        let attempts = self.attempts();

        // Per-stage roll-ups in (stage_id, subject_id) order.
        let mut stage_map: BTreeMap<(String, String), Vec<StageAttemptTelemetry>> = BTreeMap::new();
        for attempt in &attempts {
            stage_map
                .entry((
                    attempt.stage_id.as_str().to_string(),
                    attempt.subject_id.as_str().to_string(),
                ))
                .or_default()
                .push(attempt.clone());
        }
        let mut stages = Vec::with_capacity(stage_map.len());
        let mut total_duration_ms: u64 = 0;
        for (_, group) in stage_map {
            let mut stage = StageReport {
                stage_id: group[0].stage_id.clone(),
                subject_id: group[0].subject_id.clone(),
                attempts: group,
                actual_request_count: 0,
                reused_checkpoint_count: 0,
                total_duration_ms: 0,
                known_actual_minor: 0,
                reserved_minor: 0,
                unknown_cost_request_count: 0,
                has_unknown_cost: false,
                failed_attempt_count: 0,
                artifact_hashes: Vec::new(),
            };
            // Collision-key reuse events belong to the original
            // attempt's stage/subject; count them there.
            for key in &self.reused_collision_keys {
                if let Some(original) = self.attempts.get(key) {
                    if original.stage_id == stage.stage_id
                        && original.subject_id == stage.subject_id
                    {
                        stage.reused_checkpoint_count += 1;
                    }
                }
            }
            for attempt in &stage.attempts {
                if attempt.is_reused() {
                    stage.reused_checkpoint_count += 1;
                    continue;
                }
                stage.actual_request_count += 1;
                stage.total_duration_ms = stage
                    .total_duration_ms
                    .checked_add(attempt.duration_ms)
                    .ok_or(TelemetryError::Overflow)?;
                stage.reserved_minor = stage
                    .reserved_minor
                    .checked_add(u128::from(attempt.reserved_cost))
                    .ok_or(TelemetryError::Overflow)?;
                match &attempt.actual_cost {
                    ObservedCost::Exact { minor_units, .. } => {
                        stage.known_actual_minor = stage
                            .known_actual_minor
                            .checked_add(u128::from(*minor_units))
                            .ok_or(TelemetryError::Overflow)?;
                    }
                    ObservedCost::Unknown { .. } => {
                        stage.unknown_cost_request_count += 1;
                    }
                }
                if attempt.outcome.is_failed() {
                    stage.failed_attempt_count += 1;
                }
            }
            stage.has_unknown_cost = stage.unknown_cost_request_count > 0;
            let mut seen: BTreeSet<ContentHash> = BTreeSet::new();
            let mut ordered_hashes = Vec::new();
            for attempt in &stage.attempts {
                for hash in &attempt.artifact_hashes {
                    if seen.insert(hash.clone()) {
                        ordered_hashes.push(hash.clone());
                    }
                }
            }
            ordered_hashes.sort();
            stage.artifact_hashes = ordered_hashes;
            total_duration_ms = total_duration_ms
                .checked_add(stage.total_duration_ms)
                .ok_or(TelemetryError::Overflow)?;
            stages.push(stage);
        }

        let mut failed_stages: Vec<FailedStageRecord> = attempts
            .iter()
            .filter_map(|a| match &a.outcome {
                StageAttemptOutcome::Failed { class, reason } => Some(FailedStageRecord {
                    stage_id: a.stage_id.clone(),
                    subject_id: a.subject_id.clone(),
                    attempt_id: a.attempt_id.clone(),
                    request_key: a.request_key.clone(),
                    class: *class,
                    reason: scrub_credentials(reason),
                    duration_ms: a.duration_ms,
                    actual_cost: a.actual_cost.clone(),
                    artifact_hash: a.artifact_hashes.first().cloned(),
                }),
                _ => None,
            })
            .collect();
        failed_stages.sort_by(|x, y| {
            (x.stage_id.as_str(), x.attempt_id.as_str())
                .cmp(&(y.stage_id.as_str(), y.attempt_id.as_str()))
        });

        let status = self
            .explicit_status
            .unwrap_or_else(|| derived_status(&attempts, &self.attempt_sequences));

        // Sort by every serialized field so the canonical JSON is
        // invariant to insertion order even when the leading keys tie.
        let mut validation_failures = self.validation_failures.clone();
        validation_failures.sort_by(|x, y| {
            (
                x.project_id.as_str(),
                x.run_id.as_str(),
                x.stage_id.as_str(),
                x.subject_id.as_str(),
                x.attempt_id.as_str(),
                x.rule_code.as_str(),
                x.detail.as_str(),
                x.artifact_hash
                    .as_ref()
                    .map(|hash| hash.as_str().to_string()),
            )
                .cmp(&(
                    y.project_id.as_str(),
                    y.run_id.as_str(),
                    y.stage_id.as_str(),
                    y.subject_id.as_str(),
                    y.attempt_id.as_str(),
                    y.rule_code.as_str(),
                    y.detail.as_str(),
                    y.artifact_hash
                        .as_ref()
                        .map(|hash| hash.as_str().to_string()),
                ))
        });
        fn cost_sort_key(cost: &ObservedCost) -> (u8, u64, String) {
            match cost {
                ObservedCost::Exact {
                    minor_units,
                    currency,
                } => (0, *minor_units, currency.clone()),
                ObservedCost::Unknown { reason } => (1, 0, reason.clone()),
            }
        }
        let mut fallbacks = self.fallbacks.clone();
        fallbacks.sort_by(|x, y| {
            (
                x.project_id.as_str(),
                x.run_id.as_str(),
                x.stage_id.as_str(),
                x.subject_id.as_str(),
                x.attempt_id
                    .as_ref()
                    .map(|attempt| attempt.as_str().to_string()),
                x.primary_option.as_str(),
                x.selected_fallback.as_str(),
                x.reason.as_str(),
                x.trigger_code.as_str(),
                cost_sort_key(&x.cost_impact),
                x.artifact_hash
                    .as_ref()
                    .map(|hash| hash.as_str().to_string()),
            )
                .cmp(&(
                    y.project_id.as_str(),
                    y.run_id.as_str(),
                    y.stage_id.as_str(),
                    y.subject_id.as_str(),
                    y.attempt_id
                        .as_ref()
                        .map(|attempt| attempt.as_str().to_string()),
                    y.primary_option.as_str(),
                    y.selected_fallback.as_str(),
                    y.reason.as_str(),
                    y.trigger_code.as_str(),
                    cost_sort_key(&y.cost_impact),
                    y.artifact_hash
                        .as_ref()
                        .map(|hash| hash.as_str().to_string()),
                ))
        });

        Ok(RunCostReport {
            project_id: self.project_id.clone(),
            run_id: self.run_id.clone(),
            status,
            failed_stages,
            stages,
            validation_failures,
            fallbacks,
            cost_summary,
            total_duration_ms,
            actual_request_count: self.actual_request_count(),
            reused_checkpoint_count: self.reused_checkpoint_count(),
        })
    }
}

fn derived_status(
    attempts: &[StageAttemptTelemetry],
    attempt_sequences: &BTreeMap<(String, String), u64>,
) -> RunReportStatus {
    // Each (stage, subject) group's status comes from its latest
    // recorded actual attempt (by insertion sequence, kept on
    // in-place settlement): a later retry success supersedes an
    // earlier failure, and a later failure is not masked by an
    // earlier success. Reused-checkpoint records are not actual
    // requests, so a reuse after a success leaves the group's
    // latest actual attempt — the success — in charge.
    let mut groups: BTreeMap<(String, String), Vec<&StageAttemptTelemetry>> = BTreeMap::new();
    for attempt in attempts.iter().filter(|a| a.is_actual_request()) {
        groups
            .entry((
                attempt.stage_id.as_str().to_string(),
                attempt.subject_id.as_str().to_string(),
            ))
            .or_default()
            .push(attempt);
    }
    if groups.is_empty() {
        return RunReportStatus::Pending;
    }
    let sequence_of = |attempt: &StageAttemptTelemetry| {
        let key = (
            attempt.request_key.as_str().to_string(),
            attempt.attempt_id.as_str().to_string(),
        );
        (
            attempt_sequences.get(&key).copied().unwrap_or(0),
            key.0,
            key.1,
        )
    };
    let mut any_succeeded = false;
    let mut any_failed = false;
    let mut any_unknown = false;
    let mut any_cancelled = false;
    for group in groups.values() {
        let Some(latest) = group.iter().max_by_key(|attempt| sequence_of(attempt)) else {
            continue;
        };
        match &latest.outcome {
            StageAttemptOutcome::Succeeded => any_succeeded = true,
            StageAttemptOutcome::Failed { .. } => any_failed = true,
            StageAttemptOutcome::OutcomeUnknown => any_unknown = true,
            StageAttemptOutcome::Cancelled => any_cancelled = true,
            StageAttemptOutcome::ReusedCheckpoint | StageAttemptOutcome::ReusedFromCheckpoint => {}
        }
    }
    if any_failed {
        RunReportStatus::Failed
    } else if any_unknown {
        RunReportStatus::OutcomeUnknown
    } else if any_cancelled {
        RunReportStatus::Cancelled
    } else if any_succeeded {
        RunReportStatus::Succeeded
    } else {
        RunReportStatus::Running
    }
}
