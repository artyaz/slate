//! SLA-71: recover failed stages without repeating completed work.
//!
//! [`RecoverableStageRunner`] executes one paid (or zero-cost) stage
//! through the durable [`RunStore`] dispatch-claim protocol — claim ->
//! record attempt -> reserve spend -> bind to lease -> mark dispatched
//! -> invoke provider -> settle -> update attempt -> commit checkpoint
//! — so a crash or a lost provider response never leads to a second,
//! blindly repeated paid call.
//!
//! Failures are classified explicitly ([`StageFailureClass`]):
//! `Temporary` failures retry under a bounded ceiling, `InvalidOutput`
//! failures retry/repair under a separate bounded ceiling, `Terminal`
//! failures stop immediately, and `OutcomeUnknown` failures (response
//! lost after a paid dispatch was durably marked `Dispatched`) are
//! never retried blindly: the stage halts as
//! [`StageExecutionReport::StoppedForReconciliation`] until a
//! [`ProviderReconciler`] confirms what the provider actually did.
//!
//! Safe restart is checkpoint-first: before any dispatch, a persisted
//! `Succeeded` checkpoint for `(run_id, stage, subject)` at the same
//! `input_revision` whose artifacts still verify is reused with zero
//! provider calls, so completed sibling stages stay complete across a
//! restart while the failed stage resumes (or reconciles) alone.
//! Cancelling a run is likewise checkpoint-preserving: completed
//! checkpoints and verified artifacts are never deleted, and new
//! dispatches are rejected as `Cancelled`. An attempt that was
//! already dispatched before cancellation is still reconciled and
//! settled first, so its reservation is never stranded.

use slate_domain::*;
use slate_ports::*;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use sha2::{Digest, Sha256};

use crate::branch_request_key;
use crate::{BranchError, BranchExecutor, WorkflowError};

/// Classification of one stage failure. The class alone decides what
/// the runner may do next; there is no implicit retry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StageFailureClass {
    /// Transient failure verified to have happened before provider
    /// acceptance (connection refused before send, explicit 429/503
    /// received before a job was accepted, transient local I/O).
    /// Eligible for bounded retry under
    /// [`RecoveryPolicy::max_temporary_retries`].
    Temporary,
    /// The provider responded but the output failed schema/validation
    /// (or another stage gate). Eligible for bounded repair/retry
    /// under [`RecoveryPolicy::max_invalid_output_retries`]; never
    /// committed as stage success and never retried without bound.
    InvalidOutput,
    /// The response was lost after the dispatch was durably marked
    /// `Dispatched` (connection dropped, process crashed). The
    /// provider may or may not have executed and billed. This class
    /// MUST NEVER be blindly retried: reconcile with the provider
    /// first, or halt safely in the outcome-unknown state with the
    /// spend reservation retained.
    OutcomeUnknown,
    /// Deterministic stop: policy denial, budget cap exceeded,
    /// cancelled run, unrecoverable bad input, or retries already
    /// exhausted. Stops immediately with no retry.
    Terminal,
}
impl StageFailureClass {
    /// The bounded retry class this failure belongs to, if any.
    /// `OutcomeUnknown` and `Terminal` have no retry class: they are
    /// never dispatched again without reconciliation (or at all).
    pub fn retry_class(self) -> Option<RetryClass> {
        match self {
            Self::Temporary => Some(RetryClass::Temporary),
            Self::InvalidOutput => Some(RetryClass::InvalidOutput),
            Self::OutcomeUnknown | Self::Terminal => None,
        }
    }

    pub fn is_outcome_unknown(self) -> bool {
        matches!(self, Self::OutcomeUnknown)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Temporary => "temporary",
            Self::InvalidOutput => "invalid_output",
            Self::OutcomeUnknown => "outcome_unknown",
            Self::Terminal => "terminal",
        }
    }
}

/// A retryable failure class with its own bounded ceiling in
/// [`RecoveryPolicy`]. Retry counts are retries *after* the initial
/// attempt, so `max_retries: 2` allows 3 total attempts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RetryClass {
    Temporary,
    InvalidOutput,
}
impl RetryClass {
    pub fn from_failure_class(class: StageFailureClass) -> Option<Self> {
        class.retry_class()
    }
    pub fn failure_class(self) -> StageFailureClass {
        match self {
            Self::Temporary => StageFailureClass::Temporary,
            Self::InvalidOutput => StageFailureClass::InvalidOutput,
        }
    }
    /// Maximum retries after the initial attempt for this class
    /// under `policy`.
    pub fn max_retries(self, policy: &RecoveryPolicy) -> u32 {
        match self {
            Self::Temporary => policy.max_temporary_retries,
            Self::InvalidOutput => policy.max_invalid_output_retries,
        }
    }
    /// Total attempts allowed for this class: the initial attempt
    /// plus `max_retries` retries.
    pub fn max_attempts(self, policy: &RecoveryPolicy) -> u32 {
        self.max_retries(policy).saturating_add(1)
    }
}

/// One classified stage failure, as returned by a
/// [`RecoverableStageExecutor`] or produced by reconciliation.
///
/// Contract by class:
/// - `Temporary`: verified pre-acceptance failure; no job was
///   accepted and no charge is possible for this attempt, so the
///   reservation is settled at its verified actual cost before
///   any retry.
/// - `InvalidOutput`: the provider answered (and may have billed
///   `actual_cost`); the output is never committed.
/// - `OutcomeUnknown`: the outcome after dispatch is unknowable
///   locally; `provider_job_id`, when known, is persisted with the
///   attempt so reconciliation can look the job up by it.
/// - `Terminal`: deterministic stop.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StageFailure {
    pub class: StageFailureClass,
    pub reason: String,
    /// Verified charge for this attempt, if the provider billed it.
    /// Zero when nothing was charged.
    pub actual_cost: MinorUnits,
    /// Provider job id, when the provider issued one before the
    /// failure. Persisted durably for later reconciliation.
    pub provider_job_id: Option<String>,
}
impl StageFailure {
    pub fn new(class: StageFailureClass, reason: impl Into<String>) -> Self {
        Self {
            class,
            reason: reason.into(),
            actual_cost: MinorUnits::new(0),
            provider_job_id: None,
        }
    }
    pub fn temporary(reason: impl Into<String>) -> Self {
        Self::new(StageFailureClass::Temporary, reason)
    }
    pub fn invalid_output(reason: impl Into<String>) -> Self {
        Self::new(StageFailureClass::InvalidOutput, reason)
    }
    pub fn outcome_unknown(reason: impl Into<String>) -> Self {
        Self::new(StageFailureClass::OutcomeUnknown, reason)
    }
    pub fn terminal(reason: impl Into<String>) -> Self {
        Self::new(StageFailureClass::Terminal, reason)
    }
    /// The failure reported when a run was cancelled before dispatch.
    pub fn cancelled() -> Self {
        Self::terminal("CANCELLED: run was cancelled")
    }
    pub fn with_actual_cost(mut self, actual_cost: MinorUnits) -> Self {
        self.actual_cost = actual_cost;
        self
    }
    pub fn with_provider_job_id(mut self, provider_job_id: impl Into<String>) -> Self {
        self.provider_job_id = Some(provider_job_id.into());
        self
    }
    pub fn is_retryable(&self) -> bool {
        self.class.retry_class().is_some()
    }
    /// Map a branch-executor error onto the recovery classes:
    /// `Failed` is a verified failure (treated as `Temporary`, the
    /// bounded-retry class) and `UnknownOutcome` stays unknown —
    /// it is never downgraded to a blind retry.
    pub fn from_branch_error(err: &BranchError) -> Self {
        match err {
            BranchError::Failed { reason } => Self::temporary(reason.clone()),
            BranchError::UnknownOutcome { reason } => Self::outcome_unknown(reason.clone()),
        }
    }
}
impl std::fmt::Display for StageFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.class.as_str(), self.reason)
    }
}
impl std::error::Error for StageFailure {}

/// Bounded retry / dispatch policy for [`RecoverableStageRunner`].
/// Both ceilings are finite by construction; there is no "retry
/// forever" configuration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecoveryPolicy {
    /// Retries after the initial attempt for `Temporary` failures.
    pub max_temporary_retries: u32,
    /// Retries (repairs) after the initial attempt for
    /// `InvalidOutput` failures.
    pub max_invalid_output_retries: u32,
    /// Currency of spend reservations.
    pub currency: String,
    /// Dispatch lease TTL in seconds.
    pub lease_ttl_secs: u64,
}
impl Default for RecoveryPolicy {
    fn default() -> Self {
        Self {
            max_temporary_retries: 2,
            max_invalid_output_retries: 2,
            currency: "USD".to_string(),
            lease_ttl_secs: 300,
        }
    }
}
impl RecoveryPolicy {
    pub fn new(max_temporary_retries: u32, max_invalid_output_retries: u32) -> Self {
        Self {
            max_temporary_retries,
            max_invalid_output_retries,
            ..Self::default()
        }
    }
    pub fn with_currency(mut self, currency: impl Into<String>) -> Self {
        self.currency = currency.into();
        self
    }
    pub fn with_lease_ttl_secs(mut self, lease_ttl_secs: u64) -> Self {
        self.lease_ttl_secs = lease_ttl_secs.max(1);
        self
    }
    /// Durable total-attempt bound enforced across restarts. The
    /// per-class ceilings above are enforced exactly within one
    /// execute/resume invocation; across invocations the store
    /// persists attempt records but not their failure classes, so
    /// the cross-restart bound is the larger class ceiling. In
    /// particular a stage whose attempts are all recorded can never
    /// exceed `1 + max(max_temporary, max_invalid)` dispatches.
    pub fn max_total_attempts(&self) -> u32 {
        self.max_temporary_retries
            .max(self.max_invalid_output_retries)
            .saturating_add(1)
    }
}

/// What a stage body is asked to produce, keyed durably by
/// `(run_id, stage, subject, input_revision)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StageWork {
    pub run_id: RunId,
    pub project_id: ProjectId,
    pub short_id: ShortId,
    pub stage: StageId,
    pub subject: SubjectKey,
    pub input_revision: Revision,
    /// Worst-case reservation for one dispatch of this stage.
    pub estimated_cost: MinorUnits,
}
impl StageWork {
    pub fn new(
        run_id: RunId,
        project_id: ProjectId,
        short_id: ShortId,
        stage: StageId,
        subject: SubjectKey,
        input_revision: Revision,
    ) -> Self {
        Self {
            run_id,
            project_id,
            short_id,
            stage,
            subject,
            input_revision,
            estimated_cost: MinorUnits::new(0),
        }
    }
    pub fn with_estimated_cost(mut self, estimated_cost: MinorUnits) -> Self {
        self.estimated_cost = estimated_cost;
        self
    }
    /// Deterministic request key binding this exact work identity.
    /// The same key is the idempotency key presented to the provider
    /// and used to reconcile a lost response.
    pub fn request_key(&self) -> Result<RequestKey, slate_domain::DomainError> {
        branch_request_key(
            &self.run_id,
            &self.stage,
            &self.subject,
            self.input_revision,
        )
    }
    pub fn ownership(&self) -> RequestOwnership {
        RequestOwnership {
            run_id: self.run_id.clone(),
            stage: self.stage.clone(),
            subject: self.subject.clone(),
            input_revision: self.input_revision,
        }
    }
}

/// Identity handed to a [`RecoverableStageExecutor`] for one dispatch.
/// `request_key` is the stable idempotency key: a provider that
/// supports idempotency keys can deduplicate on it, and the
/// reconciler looks the job up by it after a lost response.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StageExecutionContext {
    pub run_id: RunId,
    pub project_id: ProjectId,
    pub stage: StageId,
    pub subject: SubjectKey,
    pub input_revision: Revision,
    pub request_key: RequestKey,
    pub attempt_id: AttemptId,
}

/// Bytes produced by a successful stage dispatch, plus the verified
/// actual charge to settle (never clamped to the reservation).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StageWorkOutput {
    pub content: Vec<u8>,
    pub media_type: String,
    pub actual_cost: MinorUnits,
    pub provider_job_id: Option<String>,
}
impl StageWorkOutput {
    pub fn new(content: Vec<u8>, media_type: impl Into<String>) -> Self {
        Self {
            content,
            media_type: media_type.into(),
            actual_cost: MinorUnits::new(0),
            provider_job_id: None,
        }
    }
    pub fn paid(content: Vec<u8>, media_type: impl Into<String>, actual_cost: MinorUnits) -> Self {
        Self {
            actual_cost,
            ..Self::new(content, media_type)
        }
    }
    pub fn with_provider_job_id(mut self, provider_job_id: impl Into<String>) -> Self {
        self.provider_job_id = Some(provider_job_id.into());
        self
    }
}

/// The paid (or zero-cost) stage body. Invoked only after the runner
/// has durably claimed the dispatch, recorded the attempt, reserved
/// spend, and marked the claim `Dispatched` — so if the process dies
/// inside this call, the durable state already says "outcome unknown,
/// reconcile before any retry".
pub trait RecoverableStageExecutor: Send + Sync {
    fn execute<'a>(
        &'a self,
        ctx: StageExecutionContext,
    ) -> Pin<Box<dyn Future<Output = Result<StageWorkOutput, StageFailure>> + Send + 'a>>;
}

/// Adapts an existing [`BranchExecutor`] to the recovery runner.
/// `BranchError::Failed` maps to `Temporary` (bounded retry) and
/// `BranchError::UnknownOutcome` maps to `OutcomeUnknown` (never
/// blind-retried); actual cost is zero, matching branch semantics.
pub struct BranchRecoveryAdapter(pub Arc<dyn BranchExecutor>);

impl RecoverableStageExecutor for BranchRecoveryAdapter {
    fn execute<'a>(
        &'a self,
        ctx: StageExecutionContext,
    ) -> Pin<Box<dyn Future<Output = Result<StageWorkOutput, StageFailure>> + Send + 'a>> {
        let executor = self.0.clone();
        Box::pin(async move {
            let branch_ctx = crate::BranchContext {
                run_id: ctx.run_id,
                project_id: ctx.project_id,
                stage: ctx.stage,
                subject: ctx.subject,
                input_revision: ctx.input_revision,
                request_key: ctx.request_key,
            };
            match executor.execute(branch_ctx).await {
                Ok(output) => Ok(StageWorkOutput::new(output.content, output.media_type)),
                Err(err) => Err(StageFailure::from_branch_error(&err)),
            }
        })
    }
}

/// What the provider actually did with one dispatched attempt,
/// established by asking the provider (by durable request key and/or
/// provider job id) instead of guessing locally.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReconciliationOutcome {
    /// The provider executed exactly once and produced real output.
    /// The runner stores and verifies it, settles the exact actual
    /// cost once, and commits the checkpoint — zero duplicate paid
    /// calls.
    Completed {
        payload: Vec<u8>,
        media_type: String,
        actual_cost: MinorUnits,
        provider_job_id: Option<String>,
    },
    /// The provider never executed this request (no job, no charge).
    /// The reservation is released and a retry is safe, bounded by
    /// the same ceilings as any other retry.
    ConfirmedNotExecuted,
    /// The provider accepted the job but has not finished. Halt in
    /// the outcome-unknown state; reconcile again on a later resume.
    StillPending { reason: String },
    /// The provider cannot confirm what happened. Halt safely with
    /// the reservation retained; never retry blindly.
    Unknown { reason: String },
    /// The provider executed and definitively failed (possibly
    /// billed `actual_cost`). The attempt is settled faithfully and
    /// the failure class decides whether a bounded retry may follow.
    Failed {
        class: StageFailureClass,
        reason: String,
        actual_cost: MinorUnits,
    },
}
impl ReconciliationOutcome {
    pub fn completed(
        payload: Vec<u8>,
        media_type: impl Into<String>,
        actual_cost: MinorUnits,
    ) -> Self {
        Self::Completed {
            payload,
            media_type: media_type.into(),
            actual_cost,
            provider_job_id: None,
        }
    }
    pub fn failed(class: StageFailureClass, reason: impl Into<String>) -> Self {
        Self::Failed {
            class,
            reason: reason.into(),
            actual_cost: MinorUnits::new(0),
        }
    }
}

/// Asks a provider what happened to one dispatched attempt. Called
/// on resume, before any new dispatch, whenever a durable
/// `Dispatched`/`UnknownOutcome` attempt exists for the work.
pub trait ProviderReconciler: Send + Sync {
    fn reconcile<'a>(
        &'a self,
        request_key: &'a RequestKey,
        attempt_id: &'a AttemptId,
        provider_job_id: Option<&'a str>,
    ) -> Pin<Box<dyn Future<Output = Result<ReconciliationOutcome, StageFailure>> + Send + 'a>>;
}

/// A reconciler that knows nothing: every outcome stays `Unknown`,
/// so the stage halts safely instead of guessing.
pub struct NoopProviderReconciler;

impl ProviderReconciler for NoopProviderReconciler {
    fn reconcile<'a>(
        &'a self,
        _request_key: &'a RequestKey,
        _attempt_id: &'a AttemptId,
        _provider_job_id: Option<&'a str>,
    ) -> Pin<Box<dyn Future<Output = Result<ReconciliationOutcome, StageFailure>> + Send + 'a>>
    {
        Box::pin(async {
            Ok(ReconciliationOutcome::Unknown {
                reason: "no provider reconciler configured".to_string(),
            })
        })
    }
}

/// Durable outcome of one [`RecoverableStageRunner::execute`] /
/// [`RecoverableStageRunner::resume`] call. Completed sibling stages
/// are reported distinctly from work done by this invocation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StageExecutionReport {
    /// The stage dispatched (or reconciled) and committed a verified
    /// checkpoint during this invocation.
    Completed {
        stage: StageId,
        subject: SubjectKey,
        output_refs: Vec<ArtifactRef>,
        /// Total durable attempts for this work, including the
        /// reconciled/retried ones.
        attempts: u32,
        /// Exact settled cost of the successful attempt.
        actual_cost: MinorUnits,
    },
    /// A previously committed, revision-matching checkpoint whose
    /// artifacts still verify was reused. Zero provider calls were
    /// made by this invocation.
    ReusedCompleted {
        stage: StageId,
        subject: SubjectKey,
        output_refs: Vec<ArtifactRef>,
        attempts: u32,
    },
    /// A prior dispatch's outcome is unknown and unreconciled. The
    /// runner made zero new provider calls, the reservation is
    /// retained, and the stage must be reconciled before it can move.
    StoppedForReconciliation {
        stage: StageId,
        subject: SubjectKey,
        request_key: RequestKey,
        attempt_id: AttemptId,
        reason: String,
    },
    /// The retry ceiling for the failure's class was reached. No
    /// further dispatch happened in this invocation beyond the
    /// bounded attempts.
    RetriesExhausted {
        stage: StageId,
        subject: SubjectKey,
        attempts: u32,
        failure: StageFailure,
    },
    /// A terminal failure stopped the stage on this attempt.
    Failed {
        stage: StageId,
        subject: SubjectKey,
        attempts: u32,
        failure: StageFailure,
    },
    /// The run is cancelled; no dispatch was made. Already-completed
    /// checkpoints (including siblings) are untouched.
    Cancelled {
        stage: StageId,
        subject: SubjectKey,
        reason: String,
    },
}
impl StageExecutionReport {
    pub fn is_completed(&self) -> bool {
        matches!(self, Self::Completed { .. } | Self::ReusedCompleted { .. })
    }
    pub fn is_reused_completed(&self) -> bool {
        matches!(self, Self::ReusedCompleted { .. })
    }
    pub fn output_refs(&self) -> Option<&[ArtifactRef]> {
        match self {
            Self::Completed { output_refs, .. } | Self::ReusedCompleted { output_refs, .. } => {
                Some(output_refs)
            }
            _ => None,
        }
    }
    pub fn attempts(&self) -> u32 {
        match self {
            Self::Completed { attempts, .. }
            | Self::ReusedCompleted { attempts, .. }
            | Self::RetriesExhausted { attempts, .. }
            | Self::Failed { attempts, .. } => *attempts,
            Self::StoppedForReconciliation { .. } | Self::Cancelled { .. } => 0,
        }
    }
    /// The governing failure class, if this report stopped on a
    /// failure. `Cancelled` reports as `Terminal`.
    pub fn class(&self) -> Option<StageFailureClass> {
        match self {
            Self::StoppedForReconciliation { .. } => Some(StageFailureClass::OutcomeUnknown),
            Self::RetriesExhausted { failure, .. } | Self::Failed { failure, .. } => {
                Some(failure.class)
            }
            Self::Cancelled { .. } => Some(StageFailureClass::Terminal),
            Self::Completed { .. } | Self::ReusedCompleted { .. } => None,
        }
    }
}

const DEFAULT_POLICY_REF: &str = "slate.workflow/recovery-v1";
const DEFAULT_WORKER_ID: &str = "slate-recovery-worker";

#[allow(clippy::result_large_err)]
fn ensure_run_matches(record: &RunRecord, work: &StageWork) -> Result<(), WorkflowError> {
    if record.project_id() != &work.project_id
        || record.short_id() != &work.short_id
        || record.short_revision() != work.input_revision
    {
        return Err(WorkflowError::Message(format!(
            "existing run {} does not match requested project {}, short {}, or input_revision {:?}",
            work.run_id, work.project_id, work.short_id, work.input_revision
        )));
    }
    Ok(())
}

/// Load the work's run, creating it on first use. An existing run is
/// reused only when its `(project_id, short_id, short_revision)`
/// pins match the requested `(project_id, short_id, input_revision)`.
#[allow(clippy::result_large_err)]
async fn ensure_run<S: RunStore>(store: &S, work: &StageWork) -> Result<RunRecord, WorkflowError> {
    match store.load_run(&work.run_id).await {
        Ok(record) => {
            ensure_run_matches(&record, work)?;
            Ok(record)
        }
        Err(RunStoreError::NotFound { .. }) => {
            match store
                .create_run(NewRun {
                    run_id: work.run_id.clone(),
                    project_id: work.project_id.clone(),
                    short_id: work.short_id.clone(),
                    short_revision: work.input_revision,
                    pinned_directory_revision: Revision::new(1),
                    pinned_skill_refs: Vec::new(),
                    policy_ref: DEFAULT_POLICY_REF.to_string(),
                })
                .await
            {
                Ok(record) => Ok(record),
                Err(RunStoreError::Conflict { .. }) => {
                    let record = store.load_run(&work.run_id).await?;
                    ensure_run_matches(&record, work)?;
                    Ok(record)
                }
                Err(e) => Err(WorkflowError::RunStore(e)),
            }
        }
        Err(e) => Err(WorkflowError::RunStore(e)),
    }
}

#[allow(clippy::result_large_err)]
async fn verify_refs<A: ArtifactStore>(
    artifacts: &A,
    refs: &[ArtifactRef],
) -> Result<(), WorkflowError> {
    for artifact in refs {
        artifacts.verify(artifact).await?;
    }
    Ok(())
}

/// Commit a checkpoint with reload-and-retry on revision conflicts;
/// committing the identical checkpoint again is a no-op success.
#[allow(clippy::result_large_err)]
async fn commit_checkpoint_idempotent<S: RunStore>(
    store: &S,
    checkpoint: Checkpoint,
) -> Result<(), WorkflowError> {
    for _ in 0..16 {
        let existing = store
            .load_checkpoint(&checkpoint.run_id, &checkpoint.stage, &checkpoint.subject)
            .await?;
        if existing.as_ref() == Some(&checkpoint) {
            return Ok(());
        }
        let current = store.load_run(&checkpoint.run_id).await?;
        match store
            .commit_checkpoint(CheckpointCommit {
                run_id: checkpoint.run_id.clone(),
                expected_revision: current.revision(),
                checkpoint: checkpoint.clone(),
            })
            .await
        {
            Ok(_) => return Ok(()),
            Err(RunStoreError::Conflict { .. }) => continue,
            Err(e) => return Err(WorkflowError::RunStore(e)),
        }
    }
    Err(WorkflowError::Message(format!(
        "checkpoint commit for stage {} subject {} conflicted repeatedly",
        checkpoint.stage, checkpoint.subject
    )))
}

#[allow(clippy::result_large_err)]
async fn store_verified_output<A: ArtifactStore>(
    artifacts: &A,
    content: Vec<u8>,
    media_type: String,
    work: &StageWork,
) -> Result<ArtifactRef, WorkflowError> {
    let artifact_ref = artifacts
        .put(PutArtifact {
            content,
            media_type,
            grant: NewArtifactGrant {
                project_id: work.project_id.clone(),
                run_id: Some(work.run_id.clone()),
                producing_stage: work.stage.clone(),
            },
        })
        .await?;
    artifacts.verify(&artifact_ref).await?;
    Ok(artifact_ref)
}

/// Settle/release spend BEFORE terminalizing an attempt, so a
/// settlement failure never strands a `Failed` attempt whose
/// reservation is still live.
///
/// Errors propagate: if `settle_spend` fails, `update_attempt` is
/// never called, so the attempt stays in its recoverable
/// `Dispatched` state with its reservation intact instead of being
/// terminalized as `Failed` over a still-live reservation. An
/// `update_attempt` failure likewise propagates cleanly.
///
/// Callers must not pass `SpendSettlement::Released` for a
/// still-`Dispatched` attempt: the store rejects `Released`
/// while the attempt is dispatched (it is reserved for
/// `Preparing` release and reconciled `ConfirmedNotExecuted`).
/// Zero-cost dispatched failures therefore settle at their exact
/// actual cost (zero), which is terminal and frees the
/// reservation before any retry reserves anew.
#[allow(clippy::result_large_err)]
async fn fail_dispatched<S: RunStore>(
    store: &S,
    lease: &DispatchLease,
    reservation_id: &str,
    failure: &StageFailure,
    settlement: SpendSettlement,
) -> Result<(), WorkflowError> {
    store.settle_spend(reservation_id, settlement).await?;
    store
        .update_attempt(
            lease,
            AttemptOutcome::Failed {
                provider_job_id: failure.provider_job_id.clone(),
                reason: failure.reason.clone(),
            },
        )
        .await?;
    Ok(())
}

/// Number of recorded attempts that actually reached dispatch
/// (or a terminal post-dispatch outcome). Undispatched
/// `IntentRecorded` attempts — left behind when a pre-dispatch
/// step failed and `release_undispatched_claim` was called — never
/// reached the provider, so they must not consume the durable
/// dispatch/attempt ceiling.
fn dispatched_attempt_count(attempts: &[AttemptRecord]) -> u32 {
    attempts
        .iter()
        .filter(|attempt| attempt.state != AttemptState::IntentRecorded)
        .count() as u32
}

/// Retain an unknown-outcome reservation (idempotent when already
/// retained) so the worst-case bound keeps counting against the run.
#[allow(clippy::result_large_err)]
async fn retain_unknown<S: RunStore>(store: &S, attempt_id: &AttemptId) {
    if let Ok(Some(reservation)) = store.load_reservation(attempt_id).await {
        if reservation.state == ReservationState::Reserved {
            let _ = store
                .settle_spend(
                    &reservation.reservation_id,
                    SpendSettlement::RetainUnknownOutcome,
                )
                .await;
        }
    }
}

/// Deterministic attempt/reservation suffix bound to the request key.
fn request_key_suffix(request_key: &RequestKey) -> String {
    let mut hasher = Sha256::new();
    hasher.update(request_key.as_str().as_bytes());
    let digest: String = hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    digest.chars().take(16).collect()
}

fn cancelled_report(work: &StageWork) -> StageExecutionReport {
    StageExecutionReport::Cancelled {
        stage: work.stage.clone(),
        subject: work.subject.clone(),
        reason: StageFailure::cancelled().reason,
    }
}

/// Recoverable stage runner over a [`RunStore`] and an
/// [`ArtifactStore`]. See the module docs for the protocol.
pub struct RecoverableStageRunner<S, A> {
    run_store: S,
    artifacts: A,
    policy: RecoveryPolicy,
    worker_id: WorkerId,
}

impl<S: RunStore, A: ArtifactStore> RecoverableStageRunner<S, A> {
    pub fn new(run_store: S, artifacts: A) -> Self {
        Self::with_policy(run_store, artifacts, RecoveryPolicy::default())
    }

    pub fn with_policy(run_store: S, artifacts: A, policy: RecoveryPolicy) -> Self {
        Self {
            run_store,
            artifacts,
            policy,
            worker_id: WorkerId::new(DEFAULT_WORKER_ID.to_string())
                .expect("static worker id is valid"),
        }
    }

    pub fn with_worker(
        run_store: S,
        artifacts: A,
        policy: RecoveryPolicy,
        worker_id: WorkerId,
    ) -> Self {
        Self {
            run_store,
            artifacts,
            policy,
            worker_id,
        }
    }

    pub fn run_store(&self) -> &S {
        &self.run_store
    }

    pub fn artifacts(&self) -> &A {
        &self.artifacts
    }

    pub fn policy(&self) -> &RecoveryPolicy {
        &self.policy
    }

    /// Cancel a run without touching completed checkpoints or
    /// verified artifacts. Idempotent for an already-cancelled run;
    /// a succeeded run is terminal and cannot be cancelled.
    #[allow(clippy::result_large_err)]
    pub async fn cancel_run(&self, run_id: &RunId) -> Result<RunRecord, WorkflowError> {
        let record = self.run_store.load_run(run_id).await?;
        if record.lifecycle() == RunLifecycle::Cancelled {
            return Ok(record);
        }
        if !record
            .lifecycle()
            .can_transition_to(RunLifecycle::Cancelled)
        {
            return Err(WorkflowError::Message(format!(
                "run {run_id} in state {:?} cannot be cancelled",
                record.lifecycle()
            )));
        }
        let cancelled = self
            .run_store
            .transition_run_lifecycle(run_id, record.revision(), RunLifecycle::Cancelled)
            .await?;
        Ok(cancelled)
    }

    /// Execute a stage, reconciling any prior unknown outcome first
    /// when `reconciler` cannot be supplied through
    /// [`Self::execute_with_reconciler`]. Equivalent to
    /// `execute_with_reconciler` with no reconciler: a pending
    /// `OutcomeUnknown` attempt stops safely instead of dispatching.
    #[allow(clippy::result_large_err)]
    pub async fn execute(
        &self,
        work: &StageWork,
        executor: &dyn RecoverableStageExecutor,
    ) -> Result<StageExecutionReport, WorkflowError> {
        self.execute_inner(work, executor, None).await
    }

    /// Resume a stage after a restart: completed work is reused,
    /// a lost paid response is reconciled through `reconciler`
    /// (never blindly retried), and only then may a bounded retry
    /// dispatch. Dropping the runner/stores and reopening fresh
    /// handles on the same storage is the intended restart shape.
    #[allow(clippy::result_large_err)]
    pub async fn resume(
        &self,
        work: &StageWork,
        executor: &dyn RecoverableStageExecutor,
        reconciler: &dyn ProviderReconciler,
    ) -> Result<StageExecutionReport, WorkflowError> {
        self.execute_inner(work, executor, Some(reconciler)).await
    }

    /// Execute with an explicit reconciler available for any prior
    /// unknown outcome (also used for a first execution, where no
    /// prior attempt normally exists).
    #[allow(clippy::result_large_err)]
    pub async fn execute_with_reconciler(
        &self,
        work: &StageWork,
        executor: &dyn RecoverableStageExecutor,
        reconciler: &dyn ProviderReconciler,
    ) -> Result<StageExecutionReport, WorkflowError> {
        self.execute_inner(work, executor, Some(reconciler)).await
    }

    #[allow(clippy::result_large_err)]
    async fn execute_inner(
        &self,
        work: &StageWork,
        executor: &dyn RecoverableStageExecutor,
        reconciler: Option<&dyn ProviderReconciler>,
    ) -> Result<StageExecutionReport, WorkflowError> {
        let request_key = work.request_key()?;
        let record = ensure_run(&self.run_store, work).await?;

        // Sibling preservation first: a verified, revision-matching
        // checkpoint is reused even if the run has since been
        // cancelled — completed work stays complete.
        if let Some(cp) = self
            .run_store
            .load_checkpoint(&work.run_id, &work.stage, &work.subject)
            .await?
        {
            let reusable = cp.status == StageStatus::Succeeded
                && cp.input_revision == work.input_revision
                && !cp.output_refs.is_empty();
            if reusable {
                verify_refs(&self.artifacts, &cp.output_refs).await?;
                let attempts = dispatched_attempt_count(
                    &self
                        .run_store
                        .list_attempts(&work.run_id, &request_key)
                        .await?,
                );
                return Ok(StageExecutionReport::ReusedCompleted {
                    stage: work.stage.clone(),
                    subject: work.subject.clone(),
                    output_refs: cp.output_refs,
                    attempts,
                });
            }
        }

        let is_cancelled = record.lifecycle() == RunLifecycle::Cancelled;
        if !is_cancelled && !record.lifecycle().is_dispatchable() {
            return Ok(StageExecutionReport::Failed {
                stage: work.stage.clone(),
                subject: work.subject.clone(),
                attempts: 0,
                failure: StageFailure::terminal(format!(
                    "run {} is not dispatchable in state {:?}",
                    work.run_id,
                    record.lifecycle()
                )),
            });
        }

        // Reconcile before any new dispatch when a durable
        // Dispatched/UnknownOutcome attempt exists. This is the
        // crash-after-paid-dispatch window: a second paid call here
        // would double-charge. Reconciliation also runs for a
        // cancelled run: an already-dispatched attempt must be
        // settled (or halted as outcome-unknown) before `Cancelled`
        // is reported, never stranded with its reservation live.
        // Cancellation still forbids every new dispatch/retry below.
        let prior_attempts = self
            .run_store
            .list_attempts(&work.run_id, &request_key)
            .await?;
        if let Some(pending) = prior_attempts.iter().rev().find(|attempt| {
            attempt.input_revision == work.input_revision
                && matches!(
                    attempt.state,
                    AttemptState::Dispatched | AttemptState::UnknownOutcome
                )
        }) {
            return match self
                .reconcile_pending(work, &request_key, pending, reconciler)
                .await?
            {
                ReconcileStep::Done(report) => {
                    if is_cancelled {
                        Ok(match report {
                            // A checkpoint recovered by this
                            // reconciliation stays completed, and a
                            // still-unknown outcome stays halted for
                            // reconciliation; anything settled as a
                            // failure now reports the cancellation.
                            StageExecutionReport::Completed { .. }
                            | StageExecutionReport::ReusedCompleted { .. }
                            | StageExecutionReport::StoppedForReconciliation { .. } => report,
                            _ => cancelled_report(work),
                        })
                    } else {
                        Ok(report)
                    }
                }
                ReconcileStep::RetryDispatch(report_failure) => {
                    if is_cancelled {
                        Ok(cancelled_report(work))
                    } else {
                        self.dispatch_loop(work, &request_key, executor, report_failure)
                            .await
                    }
                }
            };
        }

        if is_cancelled {
            return Ok(cancelled_report(work));
        }

        self.dispatch_loop(work, &request_key, executor, None).await
    }

    /// Reconcile one pending unknown attempt. `RetryDispatch` means
    /// the provider confirmed the attempt did not execute (or failed
    /// retryably) and the caller may enter the bounded dispatch loop,
    /// optionally seeding it with the reconciled failure.
    #[allow(clippy::result_large_err)]
    async fn reconcile_pending(
        &self,
        work: &StageWork,
        request_key: &RequestKey,
        pending: &AttemptRecord,
        reconciler: Option<&dyn ProviderReconciler>,
    ) -> Result<ReconcileStep, WorkflowError> {
        let stopped = |reason: String| {
            ReconcileStep::Done(StageExecutionReport::StoppedForReconciliation {
                stage: work.stage.clone(),
                subject: work.subject.clone(),
                request_key: request_key.clone(),
                attempt_id: pending.attempt_id.clone(),
                reason,
            })
        };
        let Some(reconciler) = reconciler else {
            retain_unknown(&self.run_store, &pending.attempt_id).await;
            return Ok(stopped(
                "prior dispatched attempt outcome unknown; no provider reconciler configured"
                    .to_string(),
            ));
        };
        let outcome = reconciler
            .reconcile(
                request_key,
                &pending.attempt_id,
                pending.provider_job_id.as_deref(),
            )
            .await;
        let outcome = match outcome {
            Ok(outcome) => outcome,
            Err(failure) => {
                retain_unknown(&self.run_store, &pending.attempt_id).await;
                return Ok(stopped(format!(
                    "reconciliation failed ({failure}); halting safely"
                )));
            }
        };
        match outcome {
            ReconciliationOutcome::Completed {
                payload,
                media_type,
                actual_cost,
                ..
            } => {
                let artifact_ref =
                    store_verified_output(&self.artifacts, payload, media_type, work).await?;
                // The store settles the exact actual cost and marks
                // the attempt succeeded atomically with the
                // reconciliation record; no second settle here.
                self.run_store
                    .reconcile_unknown_attempt(
                        request_key,
                        &pending.attempt_id,
                        ReconciliationResolution::ConfirmedSuccess {
                            artifact_refs: vec![artifact_ref.clone()],
                            settled_minor: actual_cost,
                        },
                    )
                    .await?;
                // The attempt is settled and succeeded above. The
                // store refuses new checkpoints on a cancelled run;
                // that refusal alone must not turn this settled
                // recovery into an error, so tolerate it only when
                // the run is now cancelled.
                let commit = self
                    .commit_success_checkpoint(work, request_key, vec![artifact_ref.clone()])
                    .await;
                if let Err(err) = commit {
                    let cancelled_now = matches!(
                        self.run_store.load_run(&work.run_id).await,
                        Ok(record) if record.lifecycle() == RunLifecycle::Cancelled
                    );
                    if !cancelled_now {
                        return Err(err);
                    }
                }
                let attempts = dispatched_attempt_count(
                    &self
                        .run_store
                        .list_attempts(&work.run_id, request_key)
                        .await?,
                );
                Ok(ReconcileStep::Done(StageExecutionReport::Completed {
                    stage: work.stage.clone(),
                    subject: work.subject.clone(),
                    output_refs: vec![artifact_ref],
                    attempts,
                    actual_cost,
                }))
            }
            ReconciliationOutcome::ConfirmedNotExecuted => {
                // Releases the reservation, deletes the claim, and
                // marks the attempt failed in the store.
                self.run_store
                    .reconcile_unknown_attempt(
                        request_key,
                        &pending.attempt_id,
                        ReconciliationResolution::ConfirmedNotExecuted,
                    )
                    .await?;
                Ok(ReconcileStep::RetryDispatch(None))
            }
            ReconciliationOutcome::StillPending { reason } => {
                retain_unknown(&self.run_store, &pending.attempt_id).await;
                Ok(stopped(reason))
            }
            ReconciliationOutcome::Unknown { reason } => {
                retain_unknown(&self.run_store, &pending.attempt_id).await;
                Ok(stopped(reason))
            }
            ReconciliationOutcome::Failed {
                class,
                reason,
                actual_cost,
            } => {
                self.run_store
                    .reconcile_unknown_attempt(
                        request_key,
                        &pending.attempt_id,
                        ReconciliationResolution::ConfirmedFailed {
                            error_code: reason.clone(),
                            actual_minor: if actual_cost.is_zero() {
                                None
                            } else {
                                Some(actual_cost)
                            },
                        },
                    )
                    .await?;
                let mut failure = StageFailure::new(class, reason).with_actual_cost(actual_cost);
                failure.provider_job_id = pending.provider_job_id.clone();
                match class {
                    StageFailureClass::OutcomeUnknown => Ok(stopped(failure.reason.clone())),
                    StageFailureClass::Terminal => {
                        let attempts = dispatched_attempt_count(
                            &self
                                .run_store
                                .list_attempts(&work.run_id, request_key)
                                .await?,
                        );
                        Ok(ReconcileStep::Done(StageExecutionReport::Failed {
                            stage: work.stage.clone(),
                            subject: work.subject.clone(),
                            attempts,
                            failure,
                        }))
                    }
                    StageFailureClass::Temporary | StageFailureClass::InvalidOutput => {
                        Ok(ReconcileStep::RetryDispatch(Some(failure)))
                    }
                }
            }
        }
    }

    #[allow(clippy::result_large_err)]
    async fn commit_success_checkpoint(
        &self,
        work: &StageWork,
        request_key: &RequestKey,
        output_refs: Vec<ArtifactRef>,
    ) -> Result<(), WorkflowError> {
        commit_checkpoint_idempotent(
            &self.run_store,
            Checkpoint {
                run_id: work.run_id.clone(),
                stage: work.stage.clone(),
                subject: work.subject.clone(),
                input_revision: work.input_revision,
                output_refs,
                status: StageStatus::Succeeded,
                request_keys: vec![request_key.clone()],
            },
        )
        .await
    }

    /// Bounded dispatch loop. `seed_failure`, when present, is a
    /// reconciled retryable failure that already counts as one
    /// failed attempt against its class ceiling.
    #[allow(clippy::result_large_err)]
    async fn dispatch_loop(
        &self,
        work: &StageWork,
        request_key: &RequestKey,
        executor: &dyn RecoverableStageExecutor,
        seed_failure: Option<StageFailure>,
    ) -> Result<StageExecutionReport, WorkflowError> {
        let mut temporary_failures: u32 = 0;
        let mut invalid_failures: u32 = 0;
        let mut last_failure = seed_failure.clone();
        if let Some(seed) = &seed_failure {
            match seed.class {
                StageFailureClass::Temporary => temporary_failures = 1,
                StageFailureClass::InvalidOutput => invalid_failures = 1,
                _ => {}
            }
            if let Some(class) = seed.class.retry_class() {
                let used = if class == RetryClass::Temporary {
                    temporary_failures
                } else {
                    invalid_failures
                };
                if used > class.max_retries(&self.policy) {
                    return Ok(StageExecutionReport::RetriesExhausted {
                        stage: work.stage.clone(),
                        subject: work.subject.clone(),
                        attempts: dispatched_attempt_count(
                            &self
                                .run_store
                                .list_attempts(&work.run_id, request_key)
                                .await?,
                        ),
                        failure: seed.clone(),
                    });
                }
            }
        }

        loop {
            let prior_attempts = self
                .run_store
                .list_attempts(&work.run_id, request_key)
                .await?;
            // Only attempts that actually reached dispatch count
            // toward the ceiling; undispatched `IntentRecorded`
            // attempts (pre-dispatch refusals) do not.
            let prior_count = dispatched_attempt_count(&prior_attempts);
            // Durable cross-restart bound, enforced UNCONDITIONALLY
            // before claiming a new dispatch: never dispatch beyond
            // the largest class ceiling in total dispatched
            // attempts, even when a retryable failure was seeded by
            // reconciliation or a previous attempt in this
            // invocation already failed. (Reconciling an existing
            // Dispatched/UnknownOutcome attempt above is not a new
            // dispatch and remains allowed at the ceiling.)
            if prior_count >= self.policy.max_total_attempts() {
                let failure = last_failure.take().unwrap_or_else(|| {
                    StageFailure::terminal(
                        "recorded attempts already reached the bounded retry ceiling",
                    )
                });
                return Ok(StageExecutionReport::RetriesExhausted {
                    stage: work.stage.clone(),
                    subject: work.subject.clone(),
                    attempts: prior_count,
                    failure,
                });
            }

            // Attempt/reservation ids must stay unique even when an
            // undispatched IntentRecorded attempt is on record, so
            // the sequence is based on all recorded attempts. The
            // reported attempt number counts only dispatched
            // attempts, so a pre-dispatch refusal does not inflate it.
            let attempt_sequence = prior_attempts.len() as u32 + 1;
            let attempt_number = prior_count + 1;
            let suffix = request_key_suffix(request_key);
            let attempt_id = AttemptId::new(format!(
                "{}:{}:{}:{}:attempt:{}",
                work.run_id, work.stage, work.subject, suffix, attempt_sequence
            ))?;
            let reservation_id = format!(
                "{}:{}:{}:{}:reservation:{}",
                work.run_id, work.stage, work.subject, suffix, attempt_sequence
            );
            let ownership = work.ownership();
            let claim = self
                .run_store
                .try_claim_dispatch(
                    &ownership,
                    request_key,
                    attempt_id.clone(),
                    self.worker_id.clone(),
                    self.policy.lease_ttl_secs,
                )
                .await?;
            let lease = match claim {
                DispatchClaim::Acquired(lease) => lease,
                DispatchClaim::AlreadyCompleted {
                    attempt_id: completed_attempt,
                    output_artifacts,
                } => {
                    self.settle_completed_reservation(&completed_attempt)
                        .await?;
                    verify_refs(&self.artifacts, &output_artifacts).await?;
                    self.commit_success_checkpoint(work, request_key, output_artifacts.clone())
                        .await?;
                    // This invocation did no paid work: the attempt
                    // completed earlier (its settled cost is already
                    // durable on its reservation). Report reuse,
                    // mirroring the checkpoint fast-path, instead of
                    // a misleading `Completed { actual_cost: 0 }`.
                    let attempts = dispatched_attempt_count(
                        &self
                            .run_store
                            .list_attempts(&work.run_id, request_key)
                            .await?,
                    );
                    return Ok(StageExecutionReport::ReusedCompleted {
                        stage: work.stage.clone(),
                        subject: work.subject.clone(),
                        output_refs: output_artifacts,
                        attempts: if attempts == 0 { 1 } else { attempts },
                    });
                }
                DispatchClaim::AlreadyInFlight {
                    active_attempt,
                    lease_expires_at,
                } => {
                    return Ok(StageExecutionReport::StoppedForReconciliation {
                        stage: work.stage.clone(),
                        subject: work.subject.clone(),
                        request_key: request_key.clone(),
                        attempt_id: active_attempt,
                        reason: format!(
                            "dispatch already in flight until lease expiry {lease_expires_at}"
                        ),
                    });
                }
                DispatchClaim::OutcomeUnknown { attempt_id } => {
                    retain_unknown(&self.run_store, &attempt_id).await;
                    return Ok(StageExecutionReport::StoppedForReconciliation {
                        stage: work.stage.clone(),
                        subject: work.subject.clone(),
                        request_key: request_key.clone(),
                        attempt_id,
                        reason: "prior dispatched attempt outcome unknown; reconcile before retry"
                            .to_string(),
                    });
                }
            };

            // Preparing phase: record intent + reserve worst-case
            // spend, then bind the request to this lease.
            let prepared = async {
                self.run_store
                    .record_attempt(
                        &lease,
                        AttemptRecord {
                            attempt_id: lease.attempt_id.clone(),
                            request_key: request_key.clone(),
                            run_id: work.run_id.clone(),
                            stage: work.stage.clone(),
                            subject: work.subject.clone(),
                            input_revision: work.input_revision,
                            provider_job_id: None,
                            output_artifacts: Vec::new(),
                            state: AttemptState::IntentRecorded,
                        },
                    )
                    .await?;
                self.run_store
                    .reserve_spend(
                        &lease,
                        NewSpendReservation {
                            reservation_id: reservation_id.clone(),
                            currency: self.policy.currency.clone(),
                            amount_minor: work.estimated_cost,
                        },
                    )
                    .await?;
                Ok::<(), WorkflowError>(())
            };
            if let Err(e) = prepared.await {
                let _ = self.run_store.release_undispatched_claim(&lease).await;
                return Err(e);
            }
            if let Err(e) = validate_request_bound_to_lease(
                &lease,
                request_key,
                &work.run_id,
                &work.stage,
                &work.subject,
                work.input_revision,
            ) {
                // The undispatched claim (and its reservation) is
                // released immediately; nothing was sent.
                let _ = self.run_store.release_undispatched_claim(&lease).await;
                return Err(WorkflowError::RunStore(e));
            }
            if let Err(e) = self.run_store.mark_dispatched(&lease).await {
                // Cancellation (or another lifecycle stop) landed
                // after preparation: release the undispatched claim
                // instead of stranding it, and stop as cancelled
                // when that is the cause.
                let _ = self.run_store.release_undispatched_claim(&lease).await;
                if matches!(e, RunStoreError::RunNotDispatchable { .. }) {
                    let record = self.run_store.load_run(&work.run_id).await?;
                    if record.lifecycle() == RunLifecycle::Cancelled {
                        return Ok(cancelled_report(work));
                    }
                }
                return Err(WorkflowError::RunStore(e));
            }

            let ctx = StageExecutionContext {
                run_id: work.run_id.clone(),
                project_id: work.project_id.clone(),
                stage: work.stage.clone(),
                subject: work.subject.clone(),
                input_revision: work.input_revision,
                request_key: request_key.clone(),
                attempt_id: lease.attempt_id.clone(),
            };
            let output = match executor.execute(ctx).await {
                Ok(output) => output,
                Err(failure) => {
                    match failure.class {
                        StageFailureClass::OutcomeUnknown => {
                            let _ = self
                                .run_store
                                .update_attempt(
                                    &lease,
                                    AttemptOutcome::UnknownOutcome {
                                        provider_job_id: failure.provider_job_id.clone(),
                                        reason: failure.reason.clone(),
                                    },
                                )
                                .await;
                            let _ = self
                                .run_store
                                .settle_spend(
                                    &reservation_id,
                                    SpendSettlement::RetainUnknownOutcome,
                                )
                                .await;
                            return Ok(StageExecutionReport::StoppedForReconciliation {
                                stage: work.stage.clone(),
                                subject: work.subject.clone(),
                                request_key: request_key.clone(),
                                attempt_id: lease.attempt_id.clone(),
                                reason: failure.reason.clone(),
                            });
                        }
                        StageFailureClass::Terminal => {
                            // Settle at the exact actual cost even
                            // when zero: `Released` is rejected for a
                            // still-Dispatched attempt (see
                            // `fail_dispatched`).
                            let settlement = SpendSettlement::Settled {
                                actual_minor: failure.actual_cost,
                            };
                            fail_dispatched(
                                &self.run_store,
                                &lease,
                                &reservation_id,
                                &failure,
                                settlement,
                            )
                            .await?;
                            return Ok(StageExecutionReport::Failed {
                                stage: work.stage.clone(),
                                subject: work.subject.clone(),
                                attempts: attempt_number,
                                failure,
                            });
                        }
                        StageFailureClass::Temporary => {
                            // Verified pre-acceptance: settle at the
                            // verified actual cost (zero when nothing
                            // was charged) before any retry reserves
                            // anew. `Released` is rejected for a
                            // still-Dispatched attempt (see
                            // `fail_dispatched`).
                            fail_dispatched(
                                &self.run_store,
                                &lease,
                                &reservation_id,
                                &failure,
                                SpendSettlement::Settled {
                                    actual_minor: failure.actual_cost,
                                },
                            )
                            .await?;
                            temporary_failures += 1;
                            if temporary_failures > RetryClass::Temporary.max_retries(&self.policy)
                            {
                                return Ok(StageExecutionReport::RetriesExhausted {
                                    stage: work.stage.clone(),
                                    subject: work.subject.clone(),
                                    attempts: attempt_number,
                                    failure,
                                });
                            }
                            last_failure = Some(failure);
                            continue;
                        }
                        StageFailureClass::InvalidOutput => {
                            // The provider answered and may have
                            // billed; settle faithfully, never commit.
                            fail_dispatched(
                                &self.run_store,
                                &lease,
                                &reservation_id,
                                &failure,
                                SpendSettlement::Settled {
                                    actual_minor: failure.actual_cost,
                                },
                            )
                            .await?;
                            invalid_failures += 1;
                            if invalid_failures
                                > RetryClass::InvalidOutput.max_retries(&self.policy)
                            {
                                return Ok(StageExecutionReport::RetriesExhausted {
                                    stage: work.stage.clone(),
                                    subject: work.subject.clone(),
                                    attempts: attempt_number,
                                    failure,
                                });
                            }
                            last_failure = Some(failure);
                            continue;
                        }
                    }
                }
            };

            let artifact_ref = match store_verified_output(
                &self.artifacts,
                output.content,
                output.media_type,
                work,
            )
            .await
            {
                Ok(artifact_ref) => artifact_ref,
                Err(e) => {
                    let mut failure = StageFailure::terminal(format!("ARTIFACT_STORE_FAILED: {e}"))
                        .with_actual_cost(output.actual_cost);
                    failure.provider_job_id = output.provider_job_id.clone();
                    fail_dispatched(
                        &self.run_store,
                        &lease,
                        &reservation_id,
                        &failure,
                        SpendSettlement::Settled {
                            actual_minor: output.actual_cost,
                        },
                    )
                    .await?;
                    return Ok(StageExecutionReport::Failed {
                        stage: work.stage.clone(),
                        subject: work.subject.clone(),
                        attempts: attempt_number,
                        failure,
                    });
                }
            };
            // Settle the exact actual before marking success, so a
            // crash here leaves a Reserved (settleable) reservation
            // on a Dispatched attempt — recoverable, never completed.
            self.run_store
                .settle_spend(
                    &reservation_id,
                    SpendSettlement::Settled {
                        actual_minor: output.actual_cost,
                    },
                )
                .await?;
            self.run_store
                .update_attempt(
                    &lease,
                    AttemptOutcome::Succeeded {
                        provider_job_id: output.provider_job_id.clone(),
                        output_artifacts: vec![artifact_ref.clone()],
                    },
                )
                .await?;
            self.commit_success_checkpoint(work, request_key, vec![artifact_ref.clone()])
                .await?;
            return Ok(StageExecutionReport::Completed {
                stage: work.stage.clone(),
                subject: work.subject.clone(),
                output_refs: vec![artifact_ref],
                attempts: attempt_number,
                actual_cost: output.actual_cost,
            });
        }
    }

    /// Settle a still-`Reserved` reservation left by a completed
    /// attempt at its reserved bound (the exact actual is no longer
    /// knowable on this replay path; the bound is the faithful
    /// worst case already reserved).
    #[allow(clippy::result_large_err)]
    async fn settle_completed_reservation(
        &self,
        attempt_id: &AttemptId,
    ) -> Result<(), WorkflowError> {
        if let Some(reservation) = self.run_store.load_reservation(attempt_id).await? {
            if reservation.state == ReservationState::Reserved {
                let actual = reservation.max_cost.amount_minor;
                self.run_store
                    .settle_spend(
                        &reservation.reservation_id,
                        SpendSettlement::Settled {
                            actual_minor: actual,
                        },
                    )
                    .await?;
            }
        }
        Ok(())
    }
}

enum ReconcileStep {
    Done(StageExecutionReport),
    RetryDispatch(Option<StageFailure>),
}
