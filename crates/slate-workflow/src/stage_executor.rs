//! Durable parallel stage execution with a strictly gated join (SLA-66).
//!
//! A [`BranchPlan`] declares independent branches (for example one per
//! shot) plus a final join stage. Branches run concurrently in bounded
//! batches as spawned local tasks, and every branch transition is
//! persisted through the [`RunStore`] port in the wait-before-dispatch
//! order: claim -> record attempt -> reserve spend -> bind to lease ->
//! mark dispatched -> execute -> settle -> update attempt -> commit
//! checkpoint. The verified output artifact is stored through the
//! [`ArtifactStore`] port before its checkpoint commits.
//!
//! A branch whose checkpoint is already `Succeeded` in the store (same
//! `input_revision`, readable artifacts) is never re-executed: resuming
//! after a worker stop loads the durable output directly. The join step
//! is gated on durable checkpoints only — never on in-memory completion
//! order — and receives branch outputs in declared plan order.

use slate_domain::*;
use slate_ports::*;
use std::collections::HashSet;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use sha2::{Digest, Sha256};

use crate::WorkflowError;

/// Deterministic request key binding one branch to its exact inputs.
pub fn branch_request_key(
    run_id: &RunId,
    stage: &StageId,
    subject: &SubjectKey,
    input_revision: Revision,
) -> Result<RequestKey, DomainError> {
    RequestKey::new(format!(
        "{}:{}:{}:{}",
        run_id.as_str(),
        stage.as_str(),
        subject.as_str(),
        input_revision.value()
    ))
}

/// Deterministic subject key for the join checkpoint of `join_stage`.
pub fn join_subject(join_stage: &StageId) -> Result<SubjectKey, DomainError> {
    SubjectKey::new(format!("join:{}", join_stage.as_str()))
}

/// Deterministic request key for the join stage. Legacy key bound
/// only to `(run_id, join_stage, input_revision)`; new join execution
/// uses [`join_request_key_for_plan`], which also binds the exact
/// branch plan and branch outputs so a changed plan can never collide
/// with or reuse a stale join checkpoint.
pub fn join_request_key(
    run_id: &RunId,
    join_stage: &StageId,
    input_revision: Revision,
) -> Result<RequestKey, DomainError> {
    RequestKey::new(format!(
        "{}:{}:join:{}",
        run_id.as_str(),
        join_stage.as_str(),
        input_revision.value()
    ))
}

fn hash_field(hasher: &mut Sha256, field: &str) {
    hasher.update((field.len() as u64).to_be_bytes());
    hasher.update(field.as_bytes());
}

fn hex_digest(hasher: Sha256) -> String {
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Deterministic SHA-256 digest binding a join to the exact ordered
/// branch plan (stage + subject per branch, in declared order) and
/// the exact verified branch output refs (hash, size, media type and
/// producing stage, in declared branch order).
pub fn join_inputs_digest(plan: &BranchPlan, branch_outputs: &[Vec<ArtifactRef>]) -> String {
    let mut hasher = Sha256::new();
    hash_field(&mut hasher, "slate.workflow/join-inputs-v1");
    hash_field(&mut hasher, plan.run_id.as_str());
    hash_field(&mut hasher, plan.project_id.as_str());
    hash_field(&mut hasher, plan.join_stage.as_str());
    hash_field(&mut hasher, &plan.input_revision.value().to_string());
    hash_field(&mut hasher, &plan.branches.len().to_string());
    hash_field(&mut hasher, &branch_outputs.len().to_string());
    for (index, branch) in plan.branches.iter().enumerate() {
        hash_field(&mut hasher, branch.stage.as_str());
        hash_field(&mut hasher, branch.subject.as_str());
        let outputs: &[ArtifactRef] = branch_outputs.get(index).map_or(&[], Vec::as_slice);
        hash_field(&mut hasher, &outputs.len().to_string());
        for artifact in outputs {
            hash_field(&mut hasher, artifact.hash.as_str());
            hash_field(&mut hasher, &artifact.size_bytes.to_string());
            hash_field(&mut hasher, &artifact.media_type);
            hash_field(&mut hasher, artifact.producing_stage.as_str());
        }
    }
    hex_digest(hasher)
}

/// Deterministic request key for the join stage, bound to
/// `inputs_digest` (see [`join_inputs_digest`]).
pub fn join_request_key_for_inputs(
    run_id: &RunId,
    join_stage: &StageId,
    input_revision: Revision,
    inputs_digest: &str,
) -> Result<RequestKey, DomainError> {
    RequestKey::new(format!(
        "{}:{}:join:{}:{}",
        run_id.as_str(),
        join_stage.as_str(),
        input_revision.value(),
        inputs_digest
    ))
}

/// Join request key for an exact plan + verified branch outputs.
pub fn join_request_key_for_plan(
    plan: &BranchPlan,
    branch_outputs: &[Vec<ArtifactRef>],
) -> Result<RequestKey, DomainError> {
    let digest = join_inputs_digest(plan, branch_outputs);
    join_request_key_for_inputs(&plan.run_id, &plan.join_stage, plan.input_revision, &digest)
}

/// Identity handed to a branch executor for one dispatch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BranchContext {
    pub run_id: RunId,
    pub project_id: ProjectId,
    pub stage: StageId,
    pub subject: SubjectKey,
    pub input_revision: Revision,
    pub request_key: RequestKey,
}

/// Bytes produced by a branch (or join) executor. The coordinator stores
/// them through the artifact store and checkpoints the verified ref.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BranchOutput {
    pub content: Vec<u8>,
    pub media_type: String,
}
impl BranchOutput {
    pub fn new(content: Vec<u8>, media_type: impl Into<String>) -> Self {
        Self {
            content,
            media_type: media_type.into(),
        }
    }
}

/// Executor failure: `Failed` releases spend and allows a fresh retry
/// attempt on resume; `UnknownOutcome` retains the reservation and the
/// branch blocks until the outcome is reconciled (never blind-retried).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BranchError {
    Failed { reason: String },
    UnknownOutcome { reason: String },
}
impl BranchError {
    pub fn failed(reason: impl Into<String>) -> Self {
        Self::Failed {
            reason: reason.into(),
        }
    }
    pub fn unknown_outcome(reason: impl Into<String>) -> Self {
        Self::UnknownOutcome {
            reason: reason.into(),
        }
    }
}
impl std::fmt::Display for BranchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Failed { reason } => write!(f, "branch failed: {reason}"),
            Self::UnknownOutcome { reason } => write!(f, "branch outcome unknown: {reason}"),
        }
    }
}
impl std::error::Error for BranchError {}

/// One independent branch body. Dyn-compatible boxed future so plans can
/// hold heterogeneous executors behind `Arc<dyn BranchExecutor>`.
pub trait BranchExecutor: Send + Sync {
    fn execute<'a>(
        &'a self,
        ctx: BranchContext,
    ) -> Pin<Box<dyn Future<Output = Result<BranchOutput, BranchError>> + Send + 'a>>;
}

/// Identity handed to the join executor once the gate opens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JoinContext {
    pub run_id: RunId,
    pub project_id: ProjectId,
    pub join_stage: StageId,
    pub input_revision: Revision,
    pub request_key: RequestKey,
    /// Every branch output ref, flattened in declared branch order.
    pub inputs: Vec<ArtifactRef>,
    /// Branch outputs grouped per branch, in declared branch order.
    pub branch_outputs: Vec<Vec<ArtifactRef>>,
}

/// Final join body (for example assembling/encoding branch outputs).
pub trait JoinExecutor: Send + Sync {
    fn execute<'a>(
        &'a self,
        ctx: JoinContext,
    ) -> Pin<Box<dyn Future<Output = Result<BranchOutput, BranchError>> + Send + 'a>>;
}

/// One independent branch of a [`BranchPlan`]: a stable stage + subject
/// and the body to run for it. Declared order is timeline order; the
/// join consumes outputs in exactly this order.
#[derive(Clone)]
pub struct BranchSpec {
    pub stage: StageId,
    pub subject: SubjectKey,
    pub executor: Arc<dyn BranchExecutor>,
}
impl BranchSpec {
    pub fn new(stage: StageId, subject: SubjectKey, executor: Arc<dyn BranchExecutor>) -> Self {
        Self {
            stage,
            subject,
            executor,
        }
    }
}
impl std::fmt::Debug for BranchSpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BranchSpec")
            .field("stage", &self.stage)
            .field("subject", &self.subject)
            .finish_non_exhaustive()
    }
}

/// A multi-branch stage plan ending in one gated join stage.
#[derive(Clone, Debug)]
pub struct BranchPlan {
    pub run_id: RunId,
    pub project_id: ProjectId,
    pub short_id: ShortId,
    pub input_revision: Revision,
    pub branches: Vec<BranchSpec>,
    pub join_stage: StageId,
    /// Maximum branches executing at once (bounded concurrency).
    pub max_concurrency: usize,
}
impl BranchPlan {
    pub fn new(
        run_id: RunId,
        project_id: ProjectId,
        short_id: ShortId,
        input_revision: Revision,
        branches: Vec<BranchSpec>,
        join_stage: StageId,
    ) -> Self {
        let max_concurrency = branches.len().max(1);
        Self {
            run_id,
            project_id,
            short_id,
            input_revision,
            branches,
            join_stage,
            max_concurrency,
        }
    }
    pub fn with_max_concurrency(mut self, max_concurrency: usize) -> Self {
        self.max_concurrency = max_concurrency.max(1);
        self
    }
}

/// Typed progress of a parallel workflow run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkflowProgress {
    /// All branches checkpointed and the join checkpoint committed.
    Completed {
        /// Branch outputs in declared plan order.
        branch_outputs: Vec<Vec<ArtifactRef>>,
        join_output_refs: Vec<ArtifactRef>,
    },
    /// The join did not run because required branches are not durably
    /// complete. Safe to resume later: completed branches are skipped.
    BlockedOnBranches {
        completed_branches: Vec<SubjectKey>,
        pending_or_failed_branches: Vec<SubjectKey>,
        join_executed: bool,
    },
}

/// Outcome of executing (or resuming) one branch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BranchOutcome {
    Completed {
        subject: SubjectKey,
        output_refs: Vec<ArtifactRef>,
    },
    Failed {
        subject: SubjectKey,
        reason: String,
    },
    UnknownOutcome {
        subject: SubjectKey,
        reason: String,
    },
    Pending {
        subject: SubjectKey,
        reason: String,
    },
}
impl BranchOutcome {
    pub fn subject(&self) -> &SubjectKey {
        match self {
            Self::Completed { subject, .. }
            | Self::Failed { subject, .. }
            | Self::UnknownOutcome { subject, .. }
            | Self::Pending { subject, .. } => subject,
        }
    }
    pub fn is_completed(&self) -> bool {
        matches!(self, Self::Completed { .. })
    }
}

/// Errors specific to stage execution and the gated join.
#[derive(Debug)]
pub enum StageExecutionError {
    InvalidPlan {
        reason: String,
    },
    /// The join gate refused: at least one required branch has no
    /// persisted, verified, revision-matching `Succeeded` checkpoint.
    JoinBlocked {
        reason: String,
        completed_branches: Vec<SubjectKey>,
        pending_or_failed_branches: Vec<SubjectKey>,
    },
    JoinFailed {
        reason: String,
    },
    Message(String),
}
impl std::fmt::Display for StageExecutionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidPlan { reason } => write!(f, "invalid branch plan: {reason}"),
            Self::JoinBlocked {
                reason,
                pending_or_failed_branches,
                ..
            } => write!(
                f,
                "join blocked on branches {pending_or_failed_branches:?}: {reason}"
            ),
            Self::JoinFailed { reason } => write!(f, "join failed: {reason}"),
            Self::Message(m) => write!(f, "{m}"),
        }
    }
}
impl std::error::Error for StageExecutionError {}

fn invalid_plan(reason: impl Into<String>) -> WorkflowError {
    WorkflowError::StageExecution(StageExecutionError::InvalidPlan {
        reason: reason.into(),
    })
}

#[allow(clippy::result_large_err)]
fn validate_plan(plan: &BranchPlan) -> Result<(), WorkflowError> {
    if plan.branches.is_empty() {
        return Err(invalid_plan("branch plan declares no branches"));
    }
    let reserved_join_subject = join_subject(&plan.join_stage)?;
    let mut subjects = HashSet::new();
    let mut stage_subjects = HashSet::new();
    for branch in &plan.branches {
        if branch.stage == plan.join_stage {
            return Err(invalid_plan(format!(
                "branch {} uses stage {} which is reserved for the join stage",
                branch.subject, branch.stage
            )));
        }
        if branch.subject == reserved_join_subject {
            return Err(invalid_plan(format!(
                "branch subject {} collides with the reserved join checkpoint subject for stage {}",
                branch.subject, plan.join_stage
            )));
        }
        if !subjects.insert(branch.subject.as_str()) {
            return Err(invalid_plan(format!(
                "duplicate branch subject {}",
                branch.subject
            )));
        }
        if !stage_subjects.insert((branch.stage.as_str(), branch.subject.as_str())) {
            return Err(invalid_plan(format!(
                "duplicate branch {} for stage {}",
                branch.subject, branch.stage
            )));
        }
    }
    Ok(())
}

const DEFAULT_POLICY_REF: &str = "slate.workflow/parallel-join-v1";
const DEFAULT_LEASE_TTL_SECS: u64 = 300;

/// Load the plan's run, creating it on first use. An existing run must
/// match every pin the plan reuses it under: project, short, and the
/// short revision (creation uses the plan's input revision as the
/// short revision, so the plan pins that exact revision). Any
/// mismatch rejects the run before it is reused.
#[allow(clippy::result_large_err)]
fn check_run_matches_plan(record: &RunRecord, plan: &BranchPlan) -> Result<(), WorkflowError> {
    if record.project_id() != &plan.project_id {
        return Err(WorkflowError::Message(format!(
            "existing run {} belongs to project {}, not {}",
            plan.run_id,
            record.project_id(),
            plan.project_id
        )));
    }
    if record.short_id() != &plan.short_id {
        return Err(WorkflowError::Message(format!(
            "existing run {} belongs to short {}, not {}",
            plan.run_id,
            record.short_id(),
            plan.short_id
        )));
    }
    if record.short_revision() != plan.input_revision {
        return Err(WorkflowError::Message(format!(
            "existing run {} pins short_revision {:?}, not {:?}",
            plan.run_id,
            record.short_revision(),
            plan.input_revision
        )));
    }
    Ok(())
}

/// A supplied branch spec must be a declared plan entry: exact stage,
/// subject, and executor identity (the same `Arc`, as in a clone of
/// the declared spec). Undeclared or mutated specs are rejected
/// before any checkpoint, claim, or executor is touched.
#[allow(clippy::result_large_err)]
fn check_declared_spec(plan: &BranchPlan, spec: &BranchSpec) -> Result<(), WorkflowError> {
    let declared = plan.branches.iter().any(|branch| {
        branch.stage == spec.stage
            && branch.subject == spec.subject
            && Arc::ptr_eq(&branch.executor, &spec.executor)
    });
    if !declared {
        return Err(invalid_plan(format!(
            "branch spec {}:{} is not declared in the plan for run {}",
            spec.stage, spec.subject, plan.run_id
        )));
    }
    Ok(())
}

#[allow(clippy::result_large_err)]
async fn ensure_run<S: RunStore>(store: &S, plan: &BranchPlan) -> Result<RunRecord, WorkflowError> {
    match store.load_run(&plan.run_id).await {
        Ok(record) => {
            check_run_matches_plan(&record, plan)?;
            Ok(record)
        }
        Err(RunStoreError::NotFound { .. }) => {
            match store
                .create_run(NewRun {
                    run_id: plan.run_id.clone(),
                    project_id: plan.project_id.clone(),
                    short_id: plan.short_id.clone(),
                    short_revision: plan.input_revision,
                    pinned_directory_revision: Revision::new(1),
                    pinned_skill_refs: Vec::new(),
                    policy_ref: DEFAULT_POLICY_REF.to_string(),
                })
                .await
            {
                Ok(record) => Ok(record),
                // A concurrent creator won the race: reload its record
                // and enforce the same pin checks as the normal load
                // arm before reusing the run.
                Err(RunStoreError::Conflict { .. }) => {
                    let record = store.load_run(&plan.run_id).await?;
                    check_run_matches_plan(&record, plan)?;
                    Ok(record)
                }
                Err(e) => Err(WorkflowError::RunStore(e)),
            }
        }
        Err(e) => Err(WorkflowError::RunStore(e)),
    }
}

/// Commit a checkpoint with reload-and-retry on revision conflicts (the
/// parallel branches commit against the same run revision). Committing
/// an identical checkpoint again is a no-op success.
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
async fn verify_refs<A: ArtifactStore>(
    artifacts: &A,
    refs: &[ArtifactRef],
) -> Result<(), WorkflowError> {
    for artifact in refs {
        artifacts.verify(artifact).await?;
    }
    Ok(())
}

#[allow(clippy::result_large_err)]
async fn verify_readable<A: ArtifactStore>(
    artifacts: &A,
    refs: &[ArtifactRef],
    auth: &ReadAuthorization,
) -> Result<(), WorkflowError> {
    for artifact in refs {
        artifacts.verify(artifact).await?;
        artifacts.read(artifact, auth).await?;
    }
    Ok(())
}

/// Per-branch gate classification read back from durable checkpoints.
struct BranchGateState {
    subject: SubjectKey,
    outputs: Option<Vec<ArtifactRef>>,
    blocked_reason: Option<String>,
}

#[allow(clippy::result_large_err)]
async fn classify_branches<S: RunStore, A: ArtifactStore>(
    store: &S,
    artifacts: &A,
    plan: &BranchPlan,
) -> Result<Vec<BranchGateState>, WorkflowError> {
    let auth = ReadAuthorization {
        project_id: plan.project_id.clone(),
        run_id: Some(plan.run_id.clone()),
    };
    let mut states = Vec::with_capacity(plan.branches.len());
    for branch in &plan.branches {
        let subject = branch.subject.clone();
        let checkpoint = store
            .load_checkpoint(&plan.run_id, &branch.stage, &branch.subject)
            .await?;
        let state = match checkpoint {
            None => BranchGateState {
                subject,
                outputs: None,
                blocked_reason: Some("no durable checkpoint".to_string()),
            },
            Some(cp) if cp.input_revision != plan.input_revision => BranchGateState {
                subject,
                outputs: None,
                blocked_reason: Some(format!(
                    "checkpoint input_revision {:?} does not match plan {:?}",
                    cp.input_revision, plan.input_revision
                )),
            },
            Some(cp) if cp.status != StageStatus::Succeeded => BranchGateState {
                subject,
                outputs: None,
                blocked_reason: Some(format!("checkpoint status {:?}", cp.status)),
            },
            Some(cp) if cp.output_refs.is_empty() => BranchGateState {
                subject,
                outputs: None,
                blocked_reason: Some("checkpoint carries no output artifacts".to_string()),
            },
            Some(cp) => match verify_readable(artifacts, &cp.output_refs, &auth).await {
                Ok(()) => BranchGateState {
                    subject,
                    outputs: Some(cp.output_refs),
                    blocked_reason: None,
                },
                Err(e) => BranchGateState {
                    subject,
                    outputs: None,
                    blocked_reason: Some(format!("output not readable/authorized: {e}")),
                },
            },
        };
        states.push(state);
    }
    Ok(states)
}

/// The strictly gated join: it opens only when every required branch
/// has a persisted `Succeeded` checkpoint whose `input_revision`
/// matches the plan and whose artifacts verify and read back under the
/// plan's project/run authorization. Classification always reads the
/// `RunStore`, never in-memory completion state.
pub struct JoinGate;

impl JoinGate {
    /// Branch outputs in declared plan order, or a typed `JoinBlocked`.
    #[allow(clippy::result_large_err)]
    pub async fn check<S: RunStore, A: ArtifactStore>(
        store: &S,
        artifacts: &A,
        plan: &BranchPlan,
    ) -> Result<Vec<Vec<ArtifactRef>>, WorkflowError> {
        let states = classify_branches(store, artifacts, plan).await?;
        let mut completed = Vec::new();
        let mut pending = Vec::new();
        let mut reasons = Vec::new();
        let mut outputs = Vec::with_capacity(states.len());
        for state in states {
            match state.outputs {
                Some(refs) => {
                    completed.push(state.subject);
                    outputs.push(refs);
                }
                None => {
                    if let Some(reason) = &state.blocked_reason {
                        reasons.push(format!("{}: {reason}", state.subject));
                    }
                    pending.push(state.subject);
                }
            }
        }
        if pending.is_empty() {
            Ok(outputs)
        } else {
            Err(WorkflowError::StageExecution(
                StageExecutionError::JoinBlocked {
                    reason: reasons.join("; "),
                    completed_branches: completed,
                    pending_or_failed_branches: pending,
                },
            ))
        }
    }

    /// `(completed, pending_or_failed)` subjects in declared order,
    /// read from durable checkpoints. Store errors propagate as `Err`.
    #[allow(clippy::result_large_err)]
    pub async fn summary<S: RunStore, A: ArtifactStore>(
        store: &S,
        artifacts: &A,
        plan: &BranchPlan,
    ) -> Result<(Vec<SubjectKey>, Vec<SubjectKey>), WorkflowError> {
        let states = classify_branches(store, artifacts, plan).await?;
        let mut completed = Vec::new();
        let mut pending = Vec::new();
        for state in states {
            if state.outputs.is_some() {
                completed.push(state.subject);
            } else {
                pending.push(state.subject);
            }
        }
        Ok((completed, pending))
    }
}

/// Settle a still-`Reserved` reservation for a completed attempt
/// (crash between attempt success and settlement must not strand it).
#[allow(clippy::result_large_err)]
async fn settle_completed_reservation<S: RunStore>(
    store: &S,
    attempt_id: &AttemptId,
) -> Result<(), WorkflowError> {
    let reservation = store.load_reservation(attempt_id).await?;
    let needs_settle = reservation
        .as_ref()
        .is_some_and(|r| r.state == ReservationState::Reserved);
    if needs_settle {
        let reservation = reservation.expect("checked is_some above");
        store
            .settle_spend(
                &reservation.reservation_id,
                SpendSettlement::Settled {
                    actual_minor: MinorUnits::new(0),
                },
            )
            .await?;
    }
    Ok(())
}

/// Claim -> record -> reserve -> bind -> dispatch for one unit of work.
/// Shared by branch and join execution. Returns the acquired lease, or
/// a terminal outcome describing why no dispatch may happen.
#[allow(clippy::too_many_arguments)]
#[allow(clippy::result_large_err)]
async fn claim_and_prepare<S: RunStore>(
    store: &S,
    ownership: &RequestOwnership,
    request_key: &RequestKey,
    worker_id: &WorkerId,
    lease_ttl_secs: u64,
) -> Result<ClaimPrepared, WorkflowError> {
    let prior_attempts = store.list_attempts(&ownership.run_id, request_key).await?;
    let attempt_number = prior_attempts.len() + 1;
    // Bind attempt identity to the exact request key (which for the
    // join embeds the branch-inputs digest) so re-executing the same
    // stage/subject for different inputs cannot collide with the
    // previous attempt/reservation ids.
    let mut key_hasher = Sha256::new();
    key_hasher.update(request_key.as_str().as_bytes());
    let request_key_suffix: String = hex_digest(key_hasher).chars().take(16).collect();
    let attempt_id = AttemptId::new(format!(
        "{}:{}:{}:{}:attempt:{}",
        ownership.run_id, ownership.stage, ownership.subject, request_key_suffix, attempt_number
    ))?;
    let claim = store
        .try_claim_dispatch(
            ownership,
            request_key,
            attempt_id,
            worker_id.clone(),
            lease_ttl_secs,
        )
        .await?;
    let lease = match claim {
        DispatchClaim::Acquired(lease) => lease,
        DispatchClaim::AlreadyCompleted {
            attempt_id,
            output_artifacts,
        } => {
            return Ok(ClaimPrepared::AlreadyCompleted {
                attempt_id,
                output_artifacts,
            });
        }
        DispatchClaim::AlreadyInFlight { .. } => {
            return Ok(ClaimPrepared::Pending {
                reason: "dispatch claim already in flight".to_string(),
            });
        }
        DispatchClaim::OutcomeUnknown { .. } => {
            return Ok(ClaimPrepared::UnknownOutcome {
                reason: "prior dispatched attempt outcome unknown; reconcile before retry"
                    .to_string(),
            });
        }
    };
    let reservation_id = format!(
        "{}:{}:{}:{}:reservation:{}",
        ownership.run_id, ownership.stage, ownership.subject, request_key_suffix, attempt_number
    );
    let prepared = async {
        store
            .record_attempt(
                &lease,
                AttemptRecord {
                    attempt_id: lease.attempt_id.clone(),
                    request_key: request_key.clone(),
                    run_id: ownership.run_id.clone(),
                    stage: ownership.stage.clone(),
                    subject: ownership.subject.clone(),
                    input_revision: ownership.input_revision,
                    provider_job_id: None,
                    output_artifacts: Vec::new(),
                    state: AttemptState::IntentRecorded,
                },
            )
            .await?;
        store
            .reserve_spend(
                &lease,
                NewSpendReservation {
                    reservation_id: reservation_id.clone(),
                    currency: "USD".to_string(),
                    amount_minor: MinorUnits::new(0),
                },
            )
            .await?;
        Ok::<(), WorkflowError>(())
    };
    if let Err(e) = prepared.await {
        let _ = store.release_undispatched_claim(&lease).await;
        return Err(e);
    }
    if let Err(e) = validate_request_bound_to_lease(
        &lease,
        request_key,
        &ownership.run_id,
        &ownership.stage,
        &ownership.subject,
        ownership.input_revision,
    ) {
        let _ = store.release_undispatched_claim(&lease).await;
        return Err(WorkflowError::RunStore(e));
    }
    // The run may have paused or cancelled after the claim and spend
    // reservation were written: release the undispatched claim (which
    // also releases the reservation) instead of stranding both for
    // the lease TTL, exactly like the preparation-error paths above.
    if let Err(e) = store.mark_dispatched(&lease).await {
        let _ = store.release_undispatched_claim(&lease).await;
        return Err(WorkflowError::RunStore(e));
    }
    Ok(ClaimPrepared::Acquired {
        lease,
        reservation_id,
    })
}

enum ClaimPrepared {
    Acquired {
        lease: DispatchLease,
        reservation_id: String,
    },
    AlreadyCompleted {
        attempt_id: AttemptId,
        output_artifacts: Vec<ArtifactRef>,
    },
    Pending {
        reason: String,
    },
    UnknownOutcome {
        reason: String,
    },
}

/// Terminalize a failed dispatched attempt: settle/release spend first
/// (mirrors the smoke workflow), then record the failed outcome.
#[allow(clippy::result_large_err)]
async fn fail_dispatched<S: RunStore>(
    store: &S,
    lease: &DispatchLease,
    reservation_id: &str,
    reason: &str,
    settlement: SpendSettlement,
) {
    let _ = store.settle_spend(reservation_id, settlement).await;
    let _ = store
        .update_attempt(
            lease,
            AttemptOutcome::Failed {
                provider_job_id: None,
                reason: reason.to_string(),
            },
        )
        .await;
}

#[allow(clippy::result_large_err)]
async fn store_verified_output<A: ArtifactStore>(
    artifacts: &A,
    output: BranchOutput,
    project_id: &ProjectId,
    run_id: &RunId,
    producing_stage: &StageId,
) -> Result<ArtifactRef, WorkflowError> {
    let artifact_ref = artifacts
        .put(PutArtifact {
            content: output.content,
            media_type: output.media_type,
            grant: NewArtifactGrant {
                project_id: project_id.clone(),
                run_id: Some(run_id.clone()),
                producing_stage: producing_stage.clone(),
            },
        })
        .await?;
    artifacts.verify(&artifact_ref).await?;
    Ok(artifact_ref)
}

/// Execute or resume one branch. A durable `Succeeded` checkpoint for
/// this exact `input_revision` short-circuits re-execution entirely.
#[allow(clippy::result_large_err)]
async fn execute_branch_with<S: RunStore, A: ArtifactStore>(
    store: &S,
    artifacts: &A,
    worker_id: &WorkerId,
    lease_ttl_secs: u64,
    plan: &BranchPlan,
    spec: &BranchSpec,
) -> Result<BranchOutcome, WorkflowError> {
    let subject = spec.subject.clone();
    let existing = store
        .load_checkpoint(&plan.run_id, &spec.stage, &spec.subject)
        .await?;
    let reusable = existing.as_ref().is_some_and(|cp| {
        cp.status == StageStatus::Succeeded
            && cp.input_revision == plan.input_revision
            && !cp.output_refs.is_empty()
    });
    if reusable {
        let cp = existing.expect("checked is_some above");
        verify_refs(artifacts, &cp.output_refs).await?;
        return Ok(BranchOutcome::Completed {
            subject,
            output_refs: cp.output_refs,
        });
    }
    let request_key = branch_request_key(
        &plan.run_id,
        &spec.stage,
        &spec.subject,
        plan.input_revision,
    )?;
    let ownership = RequestOwnership {
        run_id: plan.run_id.clone(),
        stage: spec.stage.clone(),
        subject: spec.subject.clone(),
        input_revision: plan.input_revision,
    };
    let prepared = match claim_and_prepare(
        store,
        &ownership,
        &request_key,
        worker_id,
        lease_ttl_secs,
    )
    .await?
    {
        ClaimPrepared::Acquired {
            lease,
            reservation_id,
        } => (lease, reservation_id),
        ClaimPrepared::AlreadyCompleted {
            attempt_id,
            output_artifacts,
        } => {
            settle_completed_reservation(store, &attempt_id).await?;
            verify_refs(artifacts, &output_artifacts).await?;
            commit_checkpoint_idempotent(
                store,
                Checkpoint {
                    run_id: plan.run_id.clone(),
                    stage: spec.stage.clone(),
                    subject: spec.subject.clone(),
                    input_revision: plan.input_revision,
                    output_refs: output_artifacts.clone(),
                    status: StageStatus::Succeeded,
                    request_keys: vec![request_key.clone()],
                },
            )
            .await?;
            return Ok(BranchOutcome::Completed {
                subject,
                output_refs: output_artifacts,
            });
        }
        ClaimPrepared::Pending { reason } => {
            return Ok(BranchOutcome::Pending { subject, reason });
        }
        ClaimPrepared::UnknownOutcome { reason } => {
            return Ok(BranchOutcome::UnknownOutcome { subject, reason });
        }
    };
    let (lease, reservation_id) = prepared;
    let ctx = BranchContext {
        run_id: plan.run_id.clone(),
        project_id: plan.project_id.clone(),
        stage: spec.stage.clone(),
        subject: spec.subject.clone(),
        input_revision: plan.input_revision,
        request_key: request_key.clone(),
    };
    let output = match spec.executor.execute(ctx).await {
        Ok(output) => output,
        Err(BranchError::Failed { reason }) => {
            fail_dispatched(
                store,
                &lease,
                &reservation_id,
                &reason,
                SpendSettlement::Released,
            )
            .await;
            return Ok(BranchOutcome::Failed { subject, reason });
        }
        Err(BranchError::UnknownOutcome { reason }) => {
            let _ = store
                .update_attempt(
                    &lease,
                    AttemptOutcome::UnknownOutcome {
                        provider_job_id: None,
                        reason: reason.clone(),
                    },
                )
                .await;
            let _ = store
                .settle_spend(&reservation_id, SpendSettlement::RetainUnknownOutcome)
                .await;
            return Ok(BranchOutcome::UnknownOutcome { subject, reason });
        }
    };
    let artifact_ref = match store_verified_output(
        artifacts,
        output,
        &plan.project_id,
        &plan.run_id,
        &spec.stage,
    )
    .await
    {
        Ok(artifact_ref) => artifact_ref,
        Err(e) => {
            let reason = format!("ARTIFACT_STORE_FAILED: {e}");
            fail_dispatched(
                store,
                &lease,
                &reservation_id,
                &reason,
                SpendSettlement::Released,
            )
            .await;
            return Ok(BranchOutcome::Failed { subject, reason });
        }
    };
    store
        .settle_spend(
            &reservation_id,
            SpendSettlement::Settled {
                actual_minor: MinorUnits::new(0),
            },
        )
        .await?;
    store
        .update_attempt(
            &lease,
            AttemptOutcome::Succeeded {
                provider_job_id: None,
                output_artifacts: vec![artifact_ref.clone()],
            },
        )
        .await?;
    commit_checkpoint_idempotent(
        store,
        Checkpoint {
            run_id: plan.run_id.clone(),
            stage: spec.stage.clone(),
            subject: spec.subject.clone(),
            input_revision: plan.input_revision,
            output_refs: vec![artifact_ref.clone()],
            status: StageStatus::Succeeded,
            request_keys: vec![request_key],
        },
    )
    .await?;
    Ok(BranchOutcome::Completed {
        subject,
        output_refs: vec![artifact_ref],
    })
}

/// Execute the join exactly once for a plan whose [`JoinGate`] has
/// already passed. `branch_outputs` are the gate-verified outputs in
/// declared order; the same durable claim/checkpoint flow as branches
/// makes a replay return the persisted join output without re-running.
#[allow(clippy::result_large_err)]
async fn execute_join_with<S: RunStore, A: ArtifactStore>(
    store: &S,
    artifacts: &A,
    worker_id: &WorkerId,
    lease_ttl_secs: u64,
    plan: &BranchPlan,
    branch_outputs: Vec<Vec<ArtifactRef>>,
    join_executor: &Arc<dyn JoinExecutor>,
) -> Result<WorkflowProgress, WorkflowError> {
    let request_key = join_request_key_for_plan(plan, &branch_outputs)?;
    let subject = join_subject(&plan.join_stage)?;
    let ownership = RequestOwnership {
        run_id: plan.run_id.clone(),
        stage: plan.join_stage.clone(),
        subject: subject.clone(),
        input_revision: plan.input_revision,
    };
    let completed = |join_output_refs: Vec<ArtifactRef>| WorkflowProgress::Completed {
        branch_outputs: branch_outputs.clone(),
        join_output_refs,
    };
    let (lease, reservation_id) = match claim_and_prepare(
        store,
        &ownership,
        &request_key,
        worker_id,
        lease_ttl_secs,
    )
    .await?
    {
        ClaimPrepared::Acquired {
            lease,
            reservation_id,
        } => (lease, reservation_id),
        ClaimPrepared::AlreadyCompleted {
            attempt_id,
            output_artifacts,
        } => {
            settle_completed_reservation(store, &attempt_id).await?;
            verify_refs(artifacts, &output_artifacts).await?;
            commit_checkpoint_idempotent(
                store,
                Checkpoint {
                    run_id: plan.run_id.clone(),
                    stage: plan.join_stage.clone(),
                    subject: subject.clone(),
                    input_revision: plan.input_revision,
                    output_refs: output_artifacts.clone(),
                    status: StageStatus::Succeeded,
                    request_keys: vec![request_key.clone()],
                },
            )
            .await?;
            return Ok(completed(output_artifacts));
        }
        ClaimPrepared::Pending { reason } => {
            return Err(WorkflowError::StageExecution(
                StageExecutionError::JoinFailed { reason },
            ));
        }
        ClaimPrepared::UnknownOutcome { reason } => {
            return Err(WorkflowError::StageExecution(
                StageExecutionError::JoinFailed { reason },
            ));
        }
    };
    let inputs: Vec<ArtifactRef> = branch_outputs.iter().flatten().cloned().collect();
    let ctx = JoinContext {
        run_id: plan.run_id.clone(),
        project_id: plan.project_id.clone(),
        join_stage: plan.join_stage.clone(),
        input_revision: plan.input_revision,
        request_key: request_key.clone(),
        inputs,
        branch_outputs: branch_outputs.clone(),
    };
    let output = match join_executor.execute(ctx).await {
        Ok(output) => output,
        Err(BranchError::Failed { reason }) => {
            fail_dispatched(
                store,
                &lease,
                &reservation_id,
                &reason,
                SpendSettlement::Released,
            )
            .await;
            return Err(WorkflowError::StageExecution(
                StageExecutionError::JoinFailed { reason },
            ));
        }
        Err(BranchError::UnknownOutcome { reason }) => {
            let _ = store
                .update_attempt(
                    &lease,
                    AttemptOutcome::UnknownOutcome {
                        provider_job_id: None,
                        reason: reason.clone(),
                    },
                )
                .await;
            let _ = store
                .settle_spend(&reservation_id, SpendSettlement::RetainUnknownOutcome)
                .await;
            return Err(WorkflowError::StageExecution(
                StageExecutionError::JoinFailed {
                    reason: format!("join outcome unknown: {reason}"),
                },
            ));
        }
    };
    let artifact_ref = match store_verified_output(
        artifacts,
        output,
        &plan.project_id,
        &plan.run_id,
        &plan.join_stage,
    )
    .await
    {
        Ok(artifact_ref) => artifact_ref,
        Err(e) => {
            let reason = format!("ARTIFACT_STORE_FAILED: {e}");
            fail_dispatched(
                store,
                &lease,
                &reservation_id,
                &reason,
                SpendSettlement::Released,
            )
            .await;
            return Err(WorkflowError::StageExecution(
                StageExecutionError::JoinFailed { reason },
            ));
        }
    };
    store
        .settle_spend(
            &reservation_id,
            SpendSettlement::Settled {
                actual_minor: MinorUnits::new(0),
            },
        )
        .await?;
    store
        .update_attempt(
            &lease,
            AttemptOutcome::Succeeded {
                provider_job_id: None,
                output_artifacts: vec![artifact_ref.clone()],
            },
        )
        .await?;
    commit_checkpoint_idempotent(
        store,
        Checkpoint {
            run_id: plan.run_id.clone(),
            stage: plan.join_stage.clone(),
            subject,
            input_revision: plan.input_revision,
            output_refs: vec![artifact_ref.clone()],
            status: StageStatus::Succeeded,
            request_keys: vec![request_key],
        },
    )
    .await?;
    Ok(completed(vec![artifact_ref]))
}

/// Durable parallel-branch coordinator over a [`RunStore`] and an
/// [`ArtifactStore`]. Holds both stores; [`Self::run_workflow`]
/// requires cloneable `'static` stores (the local SQLite/filesystem
/// adapters are cheap `Arc` clones) so branches can run on spawned
/// tasks, while [`Self::execute_branch`] and [`Self::try_run_join`]
/// work with plain references.
pub struct StageExecutionCoordinator<S, A> {
    run_store: S,
    artifacts: A,
    worker_id: WorkerId,
    lease_ttl_secs: u64,
}

/// Alias naming the two-branch shot workflow shape.
pub type ParallelShotWorkflow<S, A> = StageExecutionCoordinator<S, A>;

impl<S: RunStore, A: ArtifactStore> StageExecutionCoordinator<S, A> {
    pub fn new(run_store: S, artifacts: A) -> Self {
        Self {
            run_store,
            artifacts,
            worker_id: WorkerId::new("slate-stage-worker".to_string())
                .expect("static worker id is valid"),
            lease_ttl_secs: DEFAULT_LEASE_TTL_SECS,
        }
    }

    pub fn with_worker(
        run_store: S,
        artifacts: A,
        worker_id: WorkerId,
        lease_ttl_secs: u64,
    ) -> Self {
        Self {
            run_store,
            artifacts,
            worker_id,
            lease_ttl_secs,
        }
    }

    pub fn run_store(&self) -> &S {
        &self.run_store
    }

    pub fn artifacts(&self) -> &A {
        &self.artifacts
    }

    /// Execute or resume a single branch (skips re-execution when its
    /// durable checkpoint already succeeded for this revision).
    #[allow(clippy::result_large_err)]
    pub async fn execute_branch(
        &self,
        plan: &BranchPlan,
        spec: &BranchSpec,
    ) -> Result<BranchOutcome, WorkflowError> {
        validate_plan(plan)?;
        check_declared_spec(plan, spec)?;
        ensure_run(&self.run_store, plan).await?;
        execute_branch_with(
            &self.run_store,
            &self.artifacts,
            &self.worker_id,
            self.lease_ttl_secs,
            plan,
            spec,
        )
        .await
    }

    /// Run the join iff the [`JoinGate`] passes against durable
    /// checkpoints. A blocked gate returns typed `JoinBlocked` and the
    /// join executor is never invoked. An already-committed join
    /// checkpoint replays idempotently without re-running the join.
    #[allow(clippy::result_large_err)]
    pub async fn try_run_join(
        &self,
        plan: &BranchPlan,
        join_executor: &Arc<dyn JoinExecutor>,
    ) -> Result<WorkflowProgress, WorkflowError> {
        validate_plan(plan)?;
        ensure_run(&self.run_store, plan).await?;
        // Gate on durable checkpoints first: this yields the exact
        // current branch outputs whose digest binds the join.
        let branch_outputs = JoinGate::check(&self.run_store, &self.artifacts, plan).await?;
        let expected_request_key = join_request_key_for_plan(plan, &branch_outputs)?;
        let subject = join_subject(&plan.join_stage)?;
        let existing = self
            .run_store
            .load_checkpoint(&plan.run_id, &plan.join_stage, &subject)
            .await?;
        // Replay only when the persisted join checkpoint was produced
        // for these exact inputs: its request keys must contain the
        // digest-bound key for the current ordered branch plan and
        // branch outputs. A checkpoint from a different branch set,
        // order, or output refs is stale and must not be reused.
        let joined = existing.as_ref().is_some_and(|cp| {
            cp.status == StageStatus::Succeeded
                && cp.input_revision == plan.input_revision
                && !cp.output_refs.is_empty()
                && cp.request_keys.contains(&expected_request_key)
        });
        if joined {
            let cp = existing.expect("checked is_some above");
            verify_refs(&self.artifacts, &cp.output_refs).await?;
            return Ok(WorkflowProgress::Completed {
                branch_outputs,
                join_output_refs: cp.output_refs,
            });
        }
        execute_join_with(
            &self.run_store,
            &self.artifacts,
            &self.worker_id,
            self.lease_ttl_secs,
            plan,
            branch_outputs,
            join_executor,
        )
        .await
    }

    /// Run every branch concurrently (bounded by
    /// [`BranchPlan::max_concurrency`]), persisting each branch, then
    /// run the gated join. Returns `BlockedOnBranches` with
    /// `join_executed == false` while any branch is incomplete, so the
    /// caller can safely resume after a restart: completed branches
    /// are loaded from their checkpoints and never re-executed.
    #[allow(clippy::result_large_err)]
    pub async fn run_workflow(
        &self,
        plan: &BranchPlan,
        join_executor: &Arc<dyn JoinExecutor>,
    ) -> Result<WorkflowProgress, WorkflowError>
    where
        S: Clone + Send + 'static,
        A: Clone + Send + 'static,
    {
        validate_plan(plan)?;
        ensure_run(&self.run_store, plan).await?;
        let total = plan.branches.len();
        let mut outcomes: Vec<Option<BranchOutcome>> = (0..total).map(|_| None).collect();
        let batch_size = plan.max_concurrency.max(1);
        let mut first_error: Option<WorkflowError> = None;
        for (batch_start, batch) in plan
            .branches
            .chunks(batch_size)
            .enumerate()
            .map(|(i, c)| (i * batch_size, c))
        {
            // Port futures from `async fn` in traits are not `Send`, so
            // branches run as spawned local tasks (`spawn_local` inside
            // a `LocalSet`), interleaved by the current runtime. Each
            // task owns cloned stores, the plan, and its branch spec.
            let local = tokio::task::LocalSet::new();
            let results = local
                .run_until(async {
                    let mut handles = Vec::new();
                    for (offset, spec) in batch.iter().enumerate() {
                        let index = batch_start + offset;
                        let store = self.run_store.clone();
                        let artifacts = self.artifacts.clone();
                        let worker_id = self.worker_id.clone();
                        let lease_ttl_secs = self.lease_ttl_secs;
                        let owned_plan = plan.clone();
                        let owned_spec = spec.clone();
                        handles.push((
                            index,
                            tokio::task::spawn_local(async move {
                                (
                                    index,
                                    execute_branch_with(
                                        &store,
                                        &artifacts,
                                        &worker_id,
                                        lease_ttl_secs,
                                        &owned_plan,
                                        &owned_spec,
                                    )
                                    .await,
                                )
                            }),
                        ));
                    }
                    let mut collected: Vec<(usize, Result<BranchOutcome, WorkflowError>)> =
                        Vec::new();
                    for (index, handle) in handles {
                        match handle.await {
                            Ok(pair) => collected.push(pair),
                            Err(error) => collected.push((
                                index,
                                Err(WorkflowError::Message(format!(
                                    "branch task failed: {error}"
                                ))),
                            )),
                        }
                    }
                    collected
                })
                .await;
            for (index, result) in results {
                match result {
                    Ok(outcome) => {
                        if let Some(slot) = outcomes.get_mut(index) {
                            *slot = Some(outcome);
                        }
                    }
                    Err(error) => {
                        if first_error.is_none() {
                            first_error = Some(error);
                        }
                    }
                }
            }
        }
        if let Some(error) = first_error {
            return Err(error);
        }
        let mut completed = Vec::new();
        let mut pending = Vec::new();
        for outcome in outcomes.into_iter().flatten() {
            if outcome.is_completed() {
                completed.push(outcome.subject().clone());
            } else {
                pending.push(outcome.subject().clone());
            }
        }
        if !pending.is_empty() {
            return Ok(WorkflowProgress::BlockedOnBranches {
                completed_branches: completed,
                pending_or_failed_branches: pending,
                join_executed: false,
            });
        }
        match self.try_run_join(plan, join_executor).await {
            Ok(progress) => Ok(progress),
            Err(WorkflowError::StageExecution(StageExecutionError::JoinBlocked {
                completed_branches,
                pending_or_failed_branches,
                ..
            })) => Ok(WorkflowProgress::BlockedOnBranches {
                completed_branches,
                pending_or_failed_branches,
                join_executed: false,
            }),
            Err(error) => Err(error),
        }
    }
}
