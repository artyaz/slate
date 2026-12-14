//! `RunStore`: durable runs, checkpoints, attempts, spend, dispatch claims.

use slate_domain::*;

/// Caller-supplied run creation input.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewRun {
    pub run_id: RunId,
    pub project_id: ProjectId,
    pub short_id: ShortId,
    pub short_revision: Revision,
    pub pinned_directory_revision: Revision,
    pub pinned_skill_refs: Vec<PinnedSkillRef>,
    pub policy_ref: String,
}

/// Stored run row. Only a `RunStore` implementation materializes one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunRecord {
    run_id: RunId,
    project_id: ProjectId,
    short_id: ShortId,
    short_revision: Revision,
    pinned_directory_revision: Revision,
    revision: Revision,
    status: StageStatus,
    lifecycle: RunLifecycle,
    pinned_skill_refs: Vec<PinnedSkillRef>,
    policy_ref: String,
}
impl RunRecord {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        run_id: RunId,
        project_id: ProjectId,
        short_id: ShortId,
        short_revision: Revision,
        pinned_directory_revision: Revision,
        revision: Revision,
        status: StageStatus,
        lifecycle: RunLifecycle,
        pinned_skill_refs: Vec<PinnedSkillRef>,
        policy_ref: String,
    ) -> Self {
        Self {
            run_id,
            project_id,
            short_id,
            short_revision,
            pinned_directory_revision,
            revision,
            status,
            lifecycle,
            pinned_skill_refs,
            policy_ref,
        }
    }
    pub fn run_id(&self) -> &RunId {
        &self.run_id
    }
    pub fn project_id(&self) -> &ProjectId {
        &self.project_id
    }
    pub fn short_id(&self) -> &ShortId {
        &self.short_id
    }
    pub fn short_revision(&self) -> Revision {
        self.short_revision
    }
    pub fn pinned_directory_revision(&self) -> Revision {
        self.pinned_directory_revision
    }
    pub fn revision(&self) -> Revision {
        self.revision
    }
    pub fn status(&self) -> StageStatus {
        self.status
    }
    pub fn lifecycle(&self) -> RunLifecycle {
        self.lifecycle
    }
    pub fn pinned_skill_refs(&self) -> &[PinnedSkillRef] {
        &self.pinned_skill_refs
    }
    pub fn policy_ref(&self) -> &str {
        &self.policy_ref
    }
}

/// Authoritative scope of one run. No public constructor: only
/// `from_loaded_record` inside this crate builds one, from a store-loaded record.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct RunScope {
    run_id: RunId,
    project_id: ProjectId,
    short_id: ShortId,
    pinned_skill_refs: Vec<PinnedSkillRef>,
}
impl RunScope {
    pub(crate) fn from_loaded_record(record: &RunRecord) -> Self {
        Self {
            run_id: record.run_id().clone(),
            project_id: record.project_id().clone(),
            short_id: record.short_id().clone(),
            pinned_skill_refs: record.pinned_skill_refs().to_vec(),
        }
    }
    pub fn run_id(&self) -> &RunId {
        &self.run_id
    }
    pub fn project_id(&self) -> &ProjectId {
        &self.project_id
    }
    pub fn short_id(&self) -> &ShortId {
        &self.short_id
    }
    pub fn pinned_skill_refs(&self) -> &[PinnedSkillRef] {
        &self.pinned_skill_refs
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Checkpoint {
    pub run_id: RunId,
    pub stage: StageId,
    pub subject: SubjectKey,
    pub input_revision: Revision,
    pub output_refs: Vec<ArtifactRef>,
    pub status: StageStatus,
    pub request_keys: Vec<RequestKey>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckpointCommit {
    pub run_id: RunId,
    pub expected_revision: Revision,
    pub checkpoint: Checkpoint,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommittedCheckpoint {
    pub run_id: RunId,
    pub stage: StageId,
    pub subject: SubjectKey,
    pub new_revision: Revision,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttemptState {
    IntentRecorded,
    Dispatched,
    Succeeded,
    Failed,
    UnknownOutcome,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClaimPhase {
    Preparing,
    Dispatched,
}

/// Immutable work identity owning one `RequestKey`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct RequestOwnership {
    pub run_id: RunId,
    pub stage: StageId,
    pub subject: SubjectKey,
    pub input_revision: Revision,
}

/// Lease held by the one caller allowed to dispatch for a `RequestKey`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DispatchLease {
    pub request_key: RequestKey,
    pub ownership: RequestOwnership,
    pub attempt_id: AttemptId,
    pub lease_token: LeaseToken,
    pub owner: WorkerId,
    pub lease_expires_at: u64,
    pub phase: ClaimPhase,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DispatchClaim {
    Acquired(DispatchLease),
    AlreadyInFlight {
        active_attempt: AttemptId,
        lease_expires_at: u64,
    },
    AlreadyCompleted {
        attempt_id: AttemptId,
        output_artifacts: Vec<ArtifactRef>,
    },
    OutcomeUnknown {
        attempt_id: AttemptId,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttemptRecord {
    pub attempt_id: AttemptId,
    pub request_key: RequestKey,
    pub run_id: RunId,
    pub stage: StageId,
    pub subject: SubjectKey,
    pub input_revision: Revision,
    pub provider_job_id: Option<String>,
    pub output_artifacts: Vec<ArtifactRef>,
    pub state: AttemptState,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AttemptOutcome {
    Succeeded {
        provider_job_id: Option<String>,
        output_artifacts: Vec<ArtifactRef>,
    },
    Failed {
        provider_job_id: Option<String>,
        reason: String,
    },
    UnknownOutcome {
        provider_job_id: Option<String>,
        reason: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SpendSettlement {
    Settled { actual_minor: MinorUnits },
    Released,
    RetainUnknownOutcome,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReconciliationResolution {
    ConfirmedSuccess {
        artifact_refs: Vec<ArtifactRef>,
        settled_minor: MinorUnits,
    },
    ConfirmedNotExecuted,
    ConfirmedFailed {
        error_code: String,
        actual_minor: Option<MinorUnits>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReconciliationRecord {
    pub request_key: RequestKey,
    pub attempt_id: AttemptId,
    pub resolution: ReconciliationResolution,
}

/// Caller-supplied part of a reservation; the store derives the rest from the lease.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewSpendReservation {
    pub reservation_id: String,
    pub currency: String,
    pub amount_minor: MinorUnits,
}

#[derive(Debug)]
pub enum RunStoreError {
    NotFound {
        run_id: RunId,
    },
    Conflict {
        expected: Revision,
        actual: Revision,
    },
    ReservationConflict {
        reservation_id: String,
        existing_attempt_id: AttemptId,
        presented_attempt_id: AttemptId,
    },
    ClaimConflict {
        request_key: RequestKey,
        reason: String,
    },
    SettlementConflict {
        reservation_id: String,
    },
    ReconciliationConflict {
        request_key: RequestKey,
        attempt_id: AttemptId,
    },
    RunNotDispatchable {
        run_id: RunId,
        state: RunLifecycle,
    },
    InvalidLifecycleTransition {
        run_id: RunId,
        from: RunLifecycle,
        to: RunLifecycle,
    },
    KeyOwnershipMismatch {
        request_key: RequestKey,
        existing: RequestOwnership,
        presented: RequestOwnership,
    },
    CrossProjectReference {
        project_id: ProjectId,
        short_id: Option<ShortId>,
        detail: String,
    },
    CatalogNotFound {
        entity: String,
        id: String,
    },
    CatalogConflict {
        detail: String,
    },
    DomainRejected {
        rule: String,
    },
    StorageFailed {
        reason: String,
    },
}
impl std::fmt::Display for RunStoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound { run_id } => write!(f, "run not found: {run_id}"),
            Self::Conflict { expected, actual } => {
                write!(
                    f,
                    "revision conflict: expected {expected:?}, actual {actual:?}"
                )
            }
            Self::ReservationConflict { reservation_id, .. } => {
                write!(f, "reservation conflict: {reservation_id}")
            }
            Self::ClaimConflict {
                request_key,
                reason,
            } => {
                write!(f, "dispatch claim conflict for {request_key}: {reason}")
            }
            Self::SettlementConflict { reservation_id } => {
                write!(f, "spend settlement conflict: {reservation_id}")
            }
            Self::ReconciliationConflict {
                request_key,
                attempt_id,
            } => {
                write!(
                    f,
                    "reconciliation conflict for key {request_key} attempt {attempt_id}"
                )
            }
            Self::RunNotDispatchable { run_id, state } => {
                write!(f, "run {run_id} is not dispatchable in state {state:?}")
            }
            Self::InvalidLifecycleTransition { run_id, from, to } => {
                write!(
                    f,
                    "invalid lifecycle transition for run {run_id}: {from:?} -> {to:?}"
                )
            }
            Self::KeyOwnershipMismatch { request_key, .. } => {
                write!(f, "request key {request_key} is owned by different work")
            }
            Self::CrossProjectReference {
                project_id,
                short_id,
                detail,
            } => write!(
                f,
                "cross-project reference rejected for project {project_id} short {short_id:?}: {detail}"
            ),
            Self::CatalogNotFound { entity, id } => {
                write!(f, "{entity} not found: {id}")
            }
            Self::CatalogConflict { detail } => {
                write!(f, "catalog conflict: {detail}")
            }
            Self::DomainRejected { rule } => write!(f, "domain rejected: {rule}"),
            Self::StorageFailed { reason } => write!(f, "storage failed: {reason}"),
        }
    }
}
impl std::error::Error for RunStoreError {}

/// Assert an adapter request is bound to this lease. Call BEFORE
/// `mark_dispatched`, while the claim is still `Preparing`.
#[allow(clippy::result_large_err)]
pub fn validate_request_bound_to_lease(
    lease: &DispatchLease,
    request_key: &RequestKey,
    run_id: &RunId,
    stage: &StageId,
    subject: &SubjectKey,
    input_revision: Revision,
) -> Result<(), RunStoreError> {
    let presented = RequestOwnership {
        run_id: run_id.clone(),
        stage: stage.clone(),
        subject: subject.clone(),
        input_revision,
    };
    if &lease.request_key != request_key || lease.ownership != presented {
        return Err(RunStoreError::KeyOwnershipMismatch {
            request_key: request_key.clone(),
            existing: lease.ownership.clone(),
            presented,
        });
    }
    Ok(())
}

/// Durable run/checkpoint/attempt/spend store. Lifecycle transitions must
/// satisfy `RunLifecycle::can_transition_to`: `Succeeded`/`Cancelled` are
/// terminal, `Active -> {ResumableStop, OverageLatched, Cancelled, Succeeded}`,
/// `ResumableStop -> {Active, Cancelled}`, `OverageLatched -> {Cancelled}`.
/// Dispatch order:
/// `try_claim_dispatch` -> `record_attempt` -> `reserve_spend` ->
/// `validate_request_bound_to_lease` -> `mark_dispatched` -> adapter call ->
/// `update_attempt` -> `commit_checkpoint`.
#[allow(async_fn_in_trait)]
pub trait RunStore: Send + Sync {
    async fn create_run(&self, run: NewRun) -> Result<RunRecord, RunStoreError>;
    async fn load_run(&self, run_id: &RunId) -> Result<RunRecord, RunStoreError>;
    async fn transition_run_lifecycle(
        &self,
        run_id: &RunId,
        expected_rev: Revision,
        new_lifecycle: RunLifecycle,
    ) -> Result<RunRecord, RunStoreError>;
    async fn commit_checkpoint(
        &self,
        commit: CheckpointCommit,
    ) -> Result<CommittedCheckpoint, RunStoreError>;
    async fn load_checkpoint(
        &self,
        run_id: &RunId,
        stage: &StageId,
        subject: &SubjectKey,
    ) -> Result<Option<Checkpoint>, RunStoreError>;
    async fn try_claim_dispatch(
        &self,
        ownership: &RequestOwnership,
        key: &RequestKey,
        attempt_id: AttemptId,
        owner: WorkerId,
        lease_ttl_secs: u64,
    ) -> Result<DispatchClaim, RunStoreError>;
    async fn record_attempt(
        &self,
        lease: &DispatchLease,
        attempt: AttemptRecord,
    ) -> Result<AttemptRecord, RunStoreError>;
    async fn mark_dispatched(&self, lease: &DispatchLease) -> Result<(), RunStoreError>;
    async fn release_undispatched_claim(&self, lease: &DispatchLease) -> Result<(), RunStoreError>;
    async fn update_attempt(
        &self,
        lease: &DispatchLease,
        outcome: AttemptOutcome,
    ) -> Result<AttemptRecord, RunStoreError>;
    async fn reconcile_unknown_attempt(
        &self,
        key: &RequestKey,
        attempt_id: &AttemptId,
        resolution: ReconciliationResolution,
    ) -> Result<ReconciliationRecord, RunStoreError>;
    async fn list_attempts(
        &self,
        run_id: &RunId,
        request_key: &RequestKey,
    ) -> Result<Vec<AttemptRecord>, RunStoreError>;
    async fn reserve_spend(
        &self,
        lease: &DispatchLease,
        reservation: NewSpendReservation,
    ) -> Result<SpendReservation, RunStoreError>;
    async fn settle_spend(
        &self,
        reservation_id: &str,
        settlement: SpendSettlement,
    ) -> Result<SpendReservation, RunStoreError>;
    async fn load_reservation(
        &self,
        attempt_id: &AttemptId,
    ) -> Result<Option<SpendReservation>, RunStoreError>;
}

/// Kind of film a short is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ShortKind {
    Story,
    Explainer,
}
impl ShortKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Story => "story",
            Self::Explainer => "explainer",
        }
    }
    #[allow(clippy::result_large_err)]
    pub fn from_db(text: &str) -> Result<Self, RunStoreError> {
        match text {
            "story" => Ok(Self::Story),
            "explainer" => Ok(Self::Explainer),
            other => Err(RunStoreError::StorageFailed {
                reason: format!("unknown short kind: {other}"),
            }),
        }
    }
}

/// Caller-supplied project creation input. Holds no credentials.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewProject {
    pub project_id: ProjectId,
    pub owner_id: String,
    pub title: String,
    pub created_at_ms: u64,
}

/// Stored project row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectRecord {
    pub project_id: ProjectId,
    pub owner_id: String,
    pub title: String,
    pub created_at_ms: u64,
    pub latest_directory_rev: Option<Revision>,
}

/// Caller-supplied immutable directory revision input.
/// `content_hash` references an immutable blob in the artifact store;
/// no directory bytes, credentials, or generated media live in the DB.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewDirectoryRevision {
    pub project_id: ProjectId,
    pub revision: Revision,
    pub content_hash: ContentHash,
    pub parent_revision: Option<Revision>,
    pub created_at_ms: u64,
}

/// Stored immutable directory revision row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirectoryRevisionRecord {
    pub project_id: ProjectId,
    pub revision: Revision,
    pub content_hash: ContentHash,
    pub parent_revision: Option<Revision>,
    pub created_at_ms: u64,
}

/// Caller-supplied short creation input. Holds no credentials or media.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewShort {
    pub short_id: ShortId,
    pub project_id: ProjectId,
    pub kind: ShortKind,
    pub title: String,
    pub fps: u32,
    pub target_duration_frames: u32,
    pub pinned_directory_rev: Revision,
    pub created_at_ms: u64,
}

/// Stored short row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShortRecord {
    pub short_id: ShortId,
    pub project_id: ProjectId,
    pub kind: ShortKind,
    pub title: String,
    pub fps: u32,
    pub target_duration_frames: u32,
    pub pinned_directory_rev: Revision,
    pub latest_short_rev: Revision,
    pub created_at_ms: u64,
}

/// Caller-supplied immutable short revision input. `premise_hash` and
/// `spec_hash` are immutable content references, never secrets or media.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewShortRevision {
    pub short_id: ShortId,
    pub project_id: ProjectId,
    pub revision: Revision,
    pub directory_rev: Revision,
    pub premise_hash: ContentHash,
    pub spec_hash: ContentHash,
    pub created_at_ms: u64,
}

/// Stored immutable short revision row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShortRevisionRecord {
    pub short_id: ShortId,
    pub project_id: ProjectId,
    pub revision: Revision,
    pub directory_rev: Revision,
    pub premise_hash: ContentHash,
    pub spec_hash: ContentHash,
    pub created_at_ms: u64,
}

/// Durable project/short catalog. Implementations enforce cross-project
/// isolation at the store boundary: a short may only be created under an
/// existing project pinning that project's directory revision, a short
/// revision may only reference a directory revision of the short's own
/// project, and `create_scoped_run` rejects a run whose project does not
/// own the short or whose pinned revisions do not exist for that pair.
#[allow(async_fn_in_trait)]
pub trait ProjectCatalogStore: Send + Sync {
    async fn create_project(&self, project: NewProject) -> Result<ProjectRecord, RunStoreError>;
    async fn load_project(&self, project_id: &ProjectId) -> Result<ProjectRecord, RunStoreError>;
    async fn append_directory_revision(
        &self,
        revision: NewDirectoryRevision,
    ) -> Result<DirectoryRevisionRecord, RunStoreError>;
    async fn load_directory_revision(
        &self,
        project_id: &ProjectId,
        revision: Revision,
    ) -> Result<DirectoryRevisionRecord, RunStoreError>;
    async fn create_short(&self, short: NewShort) -> Result<ShortRecord, RunStoreError>;
    async fn load_short(&self, short_id: &ShortId) -> Result<ShortRecord, RunStoreError>;
    async fn append_short_revision(
        &self,
        revision: NewShortRevision,
    ) -> Result<ShortRevisionRecord, RunStoreError>;
    async fn load_short_revision(
        &self,
        short_id: &ShortId,
        revision: Revision,
    ) -> Result<ShortRevisionRecord, RunStoreError>;
    /// Catalog-validated run creation, distinct from the legacy permissive
    /// `RunStore::create_run`: the project must exist, the short must belong
    /// to that project, and both pinned revisions must exist for that pair.
    async fn create_scoped_run(&self, run: NewRun) -> Result<RunRecord, RunStoreError> {
        let _ = run;
        Err(RunStoreError::StorageFailed {
            reason: "create_scoped_run is not implemented by this store".to_string(),
        })
    }
}
