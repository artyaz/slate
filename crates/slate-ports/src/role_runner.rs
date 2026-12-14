//! `RoleRunner`: typed model roles behind the port, with scoped-context checks.

use crate::artifact_store::{ArtifactStore, ReadAuthorization};
use crate::run_store::{RunScope, RunStore};
use slate_domain::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RoleKind {
    PitchWriter,
    Critic,
    Director,
    ChunkWriter,
    ArtDepartment,
    PreviewCritic,
}

/// Default-deny tool list. Empty means no tools.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ToolAllowlist {
    pub tools: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelProfile {
    pub profile_id: String,
    pub provider: String,
    pub model: String,
    pub fallback_profile_ids: Vec<String>,
    pub max_cost: CostEstimate,
}

/// Everything the role may see. Anything not listed must be absent from the request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScopedContext {
    pub project_id: ProjectId,
    pub short_id: ShortId,
    pub allowed_refs: Vec<ArtifactRef>,
    pub allowed_skill_refs: Vec<PinnedSkillRef>,
    pub premise: String,
    pub audience: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BriefDirectionInput {
    pub project_id: ProjectId,
    pub premise_ref: ArtifactRef,
    pub audience_ref: ArtifactRef,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutlineInput {
    pub project_id: ProjectId,
    pub brief_ref: ArtifactRef,
    pub direction_refs: Vec<ArtifactRef>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChunkScriptInput {
    pub project_id: ProjectId,
    pub outline_ref: ArtifactRef,
    pub chunk_subject: SubjectKey,
    pub direction_refs: Vec<ArtifactRef>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShotPlanInput {
    pub project_id: ProjectId,
    pub chunk_script_ref: ArtifactRef,
    pub shot_subject: SubjectKey,
    pub direction_refs: Vec<ArtifactRef>,
}

/// Closed role-input type: structured variants with explicit pins, no raw bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RoleInput {
    BriefDirection(BriefDirectionInput),
    Outline(OutlineInput),
    ChunkScript(ChunkScriptInput),
    ShotPlan(ShotPlanInput),
}
impl RoleInput {
    pub fn project_id(&self) -> &ProjectId {
        match self {
            Self::BriefDirection(i) => &i.project_id,
            Self::Outline(i) => &i.project_id,
            Self::ChunkScript(i) => &i.project_id,
            Self::ShotPlan(i) => &i.project_id,
        }
    }
    pub fn referenced_pins(&self) -> Vec<ArtifactRef> {
        match self {
            Self::BriefDirection(i) => vec![i.premise_ref.clone(), i.audience_ref.clone()],
            Self::Outline(i) => {
                let mut pins = vec![i.brief_ref.clone()];
                pins.extend(i.direction_refs.iter().cloned());
                pins
            }
            Self::ChunkScript(i) => {
                let mut pins = vec![i.outline_ref.clone()];
                pins.extend(i.direction_refs.iter().cloned());
                pins
            }
            Self::ShotPlan(i) => {
                let mut pins = vec![i.chunk_script_ref.clone()];
                pins.extend(i.direction_refs.iter().cloned());
                pins
            }
        }
    }
}

pub fn validate_scoped_input(
    input: &RoleInput,
    context: &ScopedContext,
) -> Result<(), RoleRunnerError> {
    if input.project_id() != &context.project_id {
        return Err(RoleRunnerError::UnauthorizedContext {
            reason: "role input project does not match scoped context".into(),
        });
    }
    for pin in input.referenced_pins() {
        if !context.allowed_refs.contains(&pin) {
            return Err(RoleRunnerError::UnauthorizedContext {
                reason: "role input references an artifact outside allowed_refs".into(),
            });
        }
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoleRequest {
    pub request_key: RequestKey,
    pub run_id: RunId,
    pub stage: StageId,
    pub subject: SubjectKey,
    pub input_revision: Revision,
    pub role: RoleKind,
    pub skill: PinnedSkillRef,
    pub context: ScopedContext,
    pub allowed_tools: ToolAllowlist,
    pub model_profile: ModelProfile,
    pub input: RoleInput,
    pub cancellation: CancellationToken,
}

/// Scope-binding pre-dispatch check (run scope built only by the store helper).
pub fn validate_scoped_request(
    request: &RoleRequest,
    run_scope: &RunScope,
) -> Result<(), RoleRunnerError> {
    if &request.run_id != run_scope.run_id() {
        return Err(RoleRunnerError::UnauthorizedContext {
            reason: "role request run_id does not match authoritative run scope".into(),
        });
    }
    if &request.context.project_id != run_scope.project_id() {
        return Err(RoleRunnerError::UnauthorizedContext {
            reason: "role request context project does not match authoritative run scope project"
                .into(),
        });
    }
    if &request.context.short_id != run_scope.short_id() {
        return Err(RoleRunnerError::UnauthorizedContext {
            reason: "role request context short does not match authoritative run scope short"
                .into(),
        });
    }
    validate_scoped_input(&request.input, &request.context)?;
    if !request.context.allowed_skill_refs.contains(&request.skill) {
        return Err(RoleRunnerError::UnauthorizedContext {
            reason: "role skill is not authorized in scoped context allowed_skill_refs".into(),
        });
    }
    if !run_scope.pinned_skill_refs().contains(&request.skill) {
        return Err(RoleRunnerError::UnauthorizedContext {
            reason: "role skill is not pinned on the authoritative run record".into(),
        });
    }
    Ok(())
}

/// The only supported pre-dispatch entry point: loads the authoritative run
/// record from the store itself, then checks scope, pins, and skill, and
/// verifies every referenced/allowed artifact against the authoritative
/// artifact store. Caller-supplied `allowed_refs` alone never authorizes.
#[allow(async_fn_in_trait)]
pub async fn validate_scoped_request_with_store<S, A>(
    store: &S,
    artifact_store: &A,
    request: &RoleRequest,
) -> Result<(), RoleRunnerError>
where
    S: RunStore + ?Sized,
    A: ArtifactStore + ?Sized,
{
    let record = match store.load_run(&request.run_id).await {
        Ok(record) => record,
        Err(_) => {
            return Err(RoleRunnerError::UnauthorizedContext {
                reason:
                    "authoritative run record for request run_id could not be loaded from RunStore"
                        .into(),
            });
        }
    };
    if record.lifecycle() != RunLifecycle::Active {
        return Err(RoleRunnerError::UnauthorizedContext {
            reason:
                "authoritative run record is not Active (terminal/stopped runs cannot dispatch)"
                    .into(),
        });
    }
    if record.project_id() != &request.context.project_id {
        return Err(RoleRunnerError::UnauthorizedContext {
            reason: "role request context project does not match authoritative run scope project"
                .into(),
        });
    }
    if record.short_id() != &request.context.short_id {
        return Err(RoleRunnerError::UnauthorizedContext {
            reason: "role request context short does not match authoritative run scope short"
                .into(),
        });
    }
    // Authoritative skill pin check (fail closed): the skill must be pinned
    // on the stored RunRecord AND present in caller context. Caller-supplied
    // allowed_skill_refs alone is never sufficient.
    if !record.pinned_skill_refs().contains(&request.skill)
        || !request.context.allowed_skill_refs.contains(&request.skill)
    {
        return Err(RoleRunnerError::UnauthorizedContext {
            reason: "role skill is not pinned on the authoritative run record".into(),
        });
    }
    let run_scope = RunScope::from_loaded_record(&record);
    validate_scoped_request(request, &run_scope)?;
    // Authoritative artifact check: every pin in the input and every ref in
    // allowed_refs must have a verified grant for the run's project.
    let auth = ReadAuthorization {
        project_id: run_scope.project_id().clone(),
        run_id: Some(run_scope.run_id().clone()),
    };
    let mut pins = request.input.referenced_pins();
    for pin in &request.context.allowed_refs {
        if !pins.contains(pin) {
            pins.push(pin.clone());
        }
    }
    for pin in &pins {
        match artifact_store.grant(pin, &auth).await {
            Ok(grant)
                if grant.hash == pin.hash
                    && &grant.project_id == run_scope.project_id()
                    && grant.producing_stage == pin.producing_stage
                    && (grant.run_id.is_none()
                        || grant.run_id.as_ref() == Some(run_scope.run_id())) => {}
            _ => {
                return Err(RoleRunnerError::UnauthorizedContext {
                    reason: "artifact ref lacks an authoritative project/run grant".into(),
                });
            }
        }
        // Grant scope alone does not prove the pin's metadata is honest:
        // verify the blob and require the verified ref (hash, size, media
        // type, producing stage) to match the requested pin exactly.
        // Missing/corrupt blobs and forged metadata fail closed here,
        // before dispatch.
        match artifact_store.verify(pin).await {
            Ok(verified)
                if verified.artifact_ref == *pin && verified.size_bytes == pin.size_bytes => {}
            _ => {
                return Err(RoleRunnerError::UnauthorizedContext {
                    reason: "artifact ref failed blob integrity verification".into(),
                });
            }
        }
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoleUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cost: CostEstimate,
    pub provider_job_id: Option<String>,
    pub model_used: String,
}

#[derive(Debug)]
pub enum RoleOutcome<O> {
    Validated {
        output: O,
        usage: RoleUsage,
        transcript_ref: ArtifactRef,
    },
    UnknownOutcome {
        request_key: RequestKey,
        reason: String,
        provider_job_id: Option<String>,
    },
}

#[derive(Debug)]
pub enum RoleRunnerError {
    UnauthorizedContext {
        reason: String,
    },
    Denied {
        tool: Option<String>,
        reason: String,
    },
    SchemaRejected {
        violations: Vec<String>,
        repairable: bool,
    },
    ProviderUnavailable {
        retryable: bool,
        reason: String,
    },
    RateLimited {
        retry_after_hint: Option<String>,
    },
    BudgetExceeded {
        reserved: CostEstimate,
    },
    Cancelled,
    ReconciliationRequired {
        request_key: RequestKey,
    },
}
impl std::fmt::Display for RoleRunnerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnauthorizedContext { reason } => write!(f, "unauthorized context: {reason}"),
            Self::Denied { tool, reason } => write!(f, "denied tool {tool:?}: {reason}"),
            Self::SchemaRejected {
                violations,
                repairable,
            } => {
                write!(
                    f,
                    "schema rejected (repairable={repairable}): {violations:?}"
                )
            }
            Self::ProviderUnavailable { retryable, reason } => {
                write!(f, "provider unavailable (retryable={retryable}): {reason}")
            }
            Self::RateLimited { retry_after_hint } => {
                write!(f, "rate limited (retry_after={retry_after_hint:?})")
            }
            Self::BudgetExceeded { reserved } => {
                write!(
                    f,
                    "budget exceeded: reserved {} {}",
                    reserved.amount_minor.value(),
                    reserved.currency
                )
            }
            Self::Cancelled => write!(f, "role run cancelled"),
            Self::ReconciliationRequired { request_key } => {
                write!(f, "reconciliation required for {request_key}")
            }
        }
    }
}
impl std::error::Error for RoleRunnerError {}

#[allow(async_fn_in_trait)]
pub trait RoleRunner<O>: Send + Sync
where
    O: Send + std::fmt::Debug,
{
    async fn run_role(&self, request: RoleRequest) -> Result<RoleOutcome<O>, RoleRunnerError>;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::artifact_store::{ArtifactGrant, ArtifactStoreError, PutArtifact, VerifiedArtifact};
    use crate::run_store::{
        AttemptOutcome, AttemptRecord, Checkpoint, CheckpointCommit, CommittedCheckpoint,
        DispatchClaim, DispatchLease, NewRun, NewSpendReservation, ReconciliationRecord,
        ReconciliationResolution, RequestOwnership, RunRecord, RunScope, RunStoreError,
        SpendSettlement,
    };
    use slate_domain::SpendReservation;

    fn request_for(short_id: &str) -> (RunRecord, RoleRequest) {
        let project = ProjectId::new("proj-1".to_string()).unwrap();
        let run_id = RunId::new("run-a".to_string()).unwrap();
        let skill = PinnedSkillRef {
            skill_id: "director".to_string(),
            version: "1".to_string(),
            content_hash: ContentHash::new("a".repeat(64)).unwrap(),
        };
        let record = RunRecord::new(
            run_id.clone(),
            project.clone(),
            ShortId::new("short-a".to_string()).unwrap(),
            Revision::new(1),
            Revision::new(1),
            Revision::new(0),
            StageStatus::Pending,
            RunLifecycle::Active,
            vec![skill.clone()],
            "slate.run-policy/offline-v1".to_string(),
        );
        let premise_ref = ArtifactRef {
            hash: ContentHash::new("b".repeat(64)).unwrap(),
            size_bytes: 3,
            media_type: "text/plain".to_string(),
            producing_stage: StageId::new("smoke".to_string()).unwrap(),
        };
        let request = RoleRequest {
            request_key: RequestKey::new("k1".to_string()).unwrap(),
            run_id,
            stage: StageId::new("smoke".to_string()).unwrap(),
            subject: SubjectKey::new("subj".to_string()).unwrap(),
            input_revision: Revision::new(1),
            role: RoleKind::Director,
            skill: skill.clone(),
            context: ScopedContext {
                project_id: project,
                short_id: ShortId::new(short_id.to_string()).unwrap(),
                allowed_refs: vec![premise_ref.clone()],
                allowed_skill_refs: vec![skill],
                premise: "p".to_string(),
                audience: "a".to_string(),
            },
            allowed_tools: ToolAllowlist { tools: vec![] },
            model_profile: ModelProfile {
                profile_id: "p".to_string(),
                provider: "offline".to_string(),
                model: "m".to_string(),
                fallback_profile_ids: vec![],
                max_cost: CostEstimate {
                    amount_minor: MinorUnits::new(0),
                    currency: "USD".to_string(),
                },
            },
            input: RoleInput::Outline(OutlineInput {
                project_id: ProjectId::new("proj-1".to_string()).unwrap(),
                brief_ref: premise_ref,
                direction_refs: vec![],
            }),
            cancellation: CancellationToken::new(),
        };
        (record, request)
    }

    #[test]
    fn mismatched_short_id_is_unauthorized() {
        let (record, request) = request_for("short-b");
        let scope = RunScope::from_loaded_record(&record);
        assert_eq!(scope.short_id().as_str(), "short-a");
        let err = validate_scoped_request(&request, &scope).unwrap_err();
        assert!(
            matches!(err, RoleRunnerError::UnauthorizedContext { .. }),
            "got: {err:?}"
        );
        // Positive control: the run's own short passes.
        let (record, request) = request_for("short-a");
        let scope = RunScope::from_loaded_record(&record);
        validate_scoped_request(&request, &scope).unwrap();
    }

    #[derive(Clone)]
    struct FakeRunStore {
        record: RunRecord,
    }
    #[allow(clippy::result_large_err)]
    fn stub<T>(why: &str) -> Result<T, RunStoreError> {
        Err(RunStoreError::StorageFailed {
            reason: why.to_string(),
        })
    }
    #[allow(async_fn_in_trait)]
    impl RunStore for FakeRunStore {
        async fn create_run(&self, _r: NewRun) -> Result<RunRecord, RunStoreError> {
            stub("unused")
        }
        async fn load_run(&self, _r: &RunId) -> Result<RunRecord, RunStoreError> {
            Ok(self.record.clone())
        }
        async fn transition_run_lifecycle(
            &self,
            _r: &RunId,
            _e: Revision,
            _n: RunLifecycle,
        ) -> Result<RunRecord, RunStoreError> {
            stub("unused")
        }
        async fn commit_checkpoint(
            &self,
            _c: CheckpointCommit,
        ) -> Result<CommittedCheckpoint, RunStoreError> {
            stub("unused")
        }
        async fn load_checkpoint(
            &self,
            _r: &RunId,
            _s: &StageId,
            _u: &SubjectKey,
        ) -> Result<Option<Checkpoint>, RunStoreError> {
            Ok(None)
        }
        async fn try_claim_dispatch(
            &self,
            _o: &RequestOwnership,
            _k: &RequestKey,
            _a: AttemptId,
            _w: WorkerId,
            _t: u64,
        ) -> Result<DispatchClaim, RunStoreError> {
            stub("unused")
        }
        async fn record_attempt(
            &self,
            _l: &DispatchLease,
            _a: AttemptRecord,
        ) -> Result<AttemptRecord, RunStoreError> {
            stub("unused")
        }
        async fn mark_dispatched(&self, _l: &DispatchLease) -> Result<(), RunStoreError> {
            stub("unused")
        }
        async fn release_undispatched_claim(
            &self,
            _l: &DispatchLease,
        ) -> Result<(), RunStoreError> {
            stub("unused")
        }
        async fn update_attempt(
            &self,
            _l: &DispatchLease,
            _o: AttemptOutcome,
        ) -> Result<AttemptRecord, RunStoreError> {
            stub("unused")
        }
        async fn reconcile_unknown_attempt(
            &self,
            _k: &RequestKey,
            _a: &AttemptId,
            _r: ReconciliationResolution,
        ) -> Result<ReconciliationRecord, RunStoreError> {
            stub("unused")
        }
        async fn list_attempts(
            &self,
            _r: &RunId,
            _k: &RequestKey,
        ) -> Result<Vec<AttemptRecord>, RunStoreError> {
            Ok(vec![])
        }
        async fn reserve_spend(
            &self,
            _l: &DispatchLease,
            _r: NewSpendReservation,
        ) -> Result<SpendReservation, RunStoreError> {
            stub("unused")
        }
        async fn settle_spend(
            &self,
            _r: &str,
            _s: SpendSettlement,
        ) -> Result<SpendReservation, RunStoreError> {
            stub("unused")
        }
        async fn load_reservation(
            &self,
            _a: &AttemptId,
        ) -> Result<Option<SpendReservation>, RunStoreError> {
            Ok(None)
        }
    }

    #[derive(Clone)]
    struct FakeArtifacts {
        grant_run_id: Option<RunId>,
        grant_stage: Option<StageId>,
        verify_size: Option<u64>,
        verify_fails: bool,
    }
    impl FakeArtifacts {
        fn new(grant_run_id: Option<RunId>) -> Self {
            Self {
                grant_run_id,
                grant_stage: None,
                verify_size: None,
                verify_fails: false,
            }
        }
    }
    #[allow(async_fn_in_trait)]
    impl ArtifactStore for FakeArtifacts {
        async fn put(&self, _p: PutArtifact) -> Result<ArtifactRef, ArtifactStoreError> {
            Err(ArtifactStoreError::StorageFailed {
                reason: "unused".to_string(),
            })
        }
        async fn verify(&self, a: &ArtifactRef) -> Result<VerifiedArtifact, ArtifactStoreError> {
            if self.verify_fails {
                return Err(ArtifactStoreError::NotFound {
                    hash: a.hash.clone(),
                });
            }
            Ok(VerifiedArtifact {
                artifact_ref: a.clone(),
                size_bytes: self.verify_size.unwrap_or(a.size_bytes),
            })
        }
        async fn read(
            &self,
            _a: &ArtifactRef,
            _auth: &ReadAuthorization,
        ) -> Result<Vec<u8>, ArtifactStoreError> {
            Ok(vec![])
        }
        async fn grant(
            &self,
            a: &ArtifactRef,
            auth: &ReadAuthorization,
        ) -> Result<ArtifactGrant, ArtifactStoreError> {
            Ok(ArtifactGrant {
                project_id: auth.project_id.clone(),
                hash: a.hash.clone(),
                run_id: self.grant_run_id.clone(),
                producing_stage: self
                    .grant_stage
                    .clone()
                    .unwrap_or_else(|| a.producing_stage.clone()),
            })
        }
    }

    #[tokio::test]
    async fn run_scoped_grant_for_other_run_is_rejected() {
        let (record, request) = request_for("short-a");
        // Grant bound to run-b must not authorize run-a's request, even
        // though the artifact store returns it and project matches.
        let store = FakeRunStore {
            record: record.clone(),
        };
        let artifacts = FakeArtifacts::new(Some(RunId::new("run-b".to_string()).unwrap()));
        let err = validate_scoped_request_with_store(&store, &artifacts, &request)
            .await
            .unwrap_err();
        assert!(
            matches!(err, RoleRunnerError::UnauthorizedContext { .. }),
            "got: {err:?}"
        );
        // Project-wide and same-run grants pass (positive controls).
        for grant_run_id in [None, Some(RunId::new("run-a".to_string()).unwrap())] {
            let artifacts = FakeArtifacts::new(grant_run_id);
            validate_scoped_request_with_store(&store, &artifacts, &request)
                .await
                .unwrap();
        }
    }

    #[tokio::test]
    async fn non_active_run_is_rejected_before_dispatch() {
        let (base, request) = request_for("short-a");
        let artifacts = FakeArtifacts::new(None);
        for lifecycle in [
            RunLifecycle::Cancelled,
            RunLifecycle::Succeeded,
            RunLifecycle::ResumableStop,
            RunLifecycle::OverageLatched,
        ] {
            let record = RunRecord::new(
                base.run_id().clone(),
                base.project_id().clone(),
                base.short_id().clone(),
                base.short_revision(),
                base.pinned_directory_revision(),
                base.revision(),
                base.status(),
                lifecycle,
                base.pinned_skill_refs().to_vec(),
                base.policy_ref().to_string(),
            );
            let store = FakeRunStore { record };
            let err = validate_scoped_request_with_store(&store, &artifacts, &request)
                .await
                .unwrap_err();
            assert!(
                matches!(err, RoleRunnerError::UnauthorizedContext { .. }),
                "{lifecycle:?} got: {err:?}"
            );
        }
    }

    #[tokio::test]
    async fn forged_size_or_stage_fails_despite_grants() {
        let (record, request) = request_for("short-a");
        let store = FakeRunStore {
            record: record.clone(),
        };
        // Positive control: honest grant + verified blob passes.
        validate_scoped_request_with_store(&store, &FakeArtifacts::new(None), &request)
            .await
            .unwrap();
        // Forged size: the store's verified size disagrees with the pin's
        // claimed size_bytes (grant still covers the hash).
        let forged_size = FakeArtifacts {
            verify_size: Some(999),
            ..FakeArtifacts::new(None)
        };
        let err = validate_scoped_request_with_store(&store, &forged_size, &request)
            .await
            .unwrap_err();
        assert!(
            matches!(err, RoleRunnerError::UnauthorizedContext { .. }),
            "forged size got: {err:?}"
        );
        // Forged producing_stage: grant stage disagrees with the pin.
        let forged_stage = FakeArtifacts {
            grant_stage: Some(StageId::new("forged-stage".to_string()).unwrap()),
            ..FakeArtifacts::new(None)
        };
        let err = validate_scoped_request_with_store(&store, &forged_stage, &request)
            .await
            .unwrap_err();
        assert!(
            matches!(err, RoleRunnerError::UnauthorizedContext { .. }),
            "forged stage got: {err:?}"
        );
        // Missing/corrupt blob: verify fails closed.
        let missing = FakeArtifacts {
            verify_fails: true,
            ..FakeArtifacts::new(None)
        };
        let err = validate_scoped_request_with_store(&store, &missing, &request)
            .await
            .unwrap_err();
        assert!(
            matches!(err, RoleRunnerError::UnauthorizedContext { .. }),
            "missing blob got: {err:?}"
        );
    }
}
