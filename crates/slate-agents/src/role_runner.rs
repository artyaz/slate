//! Offline recorded role runner.
//!
//! Strictly enforces `validate_scoped_request_with_store` and the
//! default-deny tool policy before returning any scripted output. It makes
//! zero paid calls and needs zero credentials: outputs come from recorded
//! transcripts keyed by `RequestKey`.

use crate::policy::enforce_default_deny;
use slate_domain::*;
use slate_ports::*;
use std::collections::HashMap;
use std::fmt::Debug;

/// Recorded-transcript `RoleRunner` generic over run/artifact stores and output type.
#[derive(Clone, Debug)]
pub struct OfflineRecordedRoleRunner<S, A, O>
where
    S: RunStore,
    A: ArtifactStore,
    O: Send + Sync + Debug + Clone,
{
    store: S,
    artifacts: A,
    scripted: HashMap<String, (O, ArtifactRef)>,
    allowed_tools: Vec<String>,
    calls: std::sync::Arc<std::sync::Mutex<Vec<RequestKey>>>,
}

impl<S, A, O> OfflineRecordedRoleRunner<S, A, O>
where
    S: RunStore,
    A: ArtifactStore,
    O: Send + Sync + Debug + Clone,
{
    pub fn new(store: S, artifacts: A) -> Self {
        Self {
            store,
            artifacts,
            scripted: HashMap::new(),
            allowed_tools: Vec::new(),
            calls: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
        }
    }

    pub fn with_allowed_tools(mut self, tools: Vec<String>) -> Self {
        self.allowed_tools = tools;
        self
    }

    /// Record one scripted outcome for an exact request key.
    pub fn with_scripted(
        mut self,
        request_key: &RequestKey,
        output: O,
        transcript_ref: ArtifactRef,
    ) -> Self {
        self.scripted
            .insert(request_key.as_str().to_string(), (output, transcript_ref));
        self
    }

    /// Recorded request keys accepted so far (for tests and audit).
    pub fn accepted_request_keys(&self) -> Vec<RequestKey> {
        self.calls.lock().map(|c| c.clone()).unwrap_or_default()
    }

    pub fn store(&self) -> &S {
        &self.store
    }
    pub fn artifacts(&self) -> &A {
        &self.artifacts
    }
}

#[allow(async_fn_in_trait)]
impl<S, A, O> RoleRunner<O> for OfflineRecordedRoleRunner<S, A, O>
where
    S: RunStore,
    A: ArtifactStore,
    O: Send + Sync + Debug + Clone,
{
    async fn run_role(&self, request: RoleRequest) -> Result<RoleOutcome<O>, RoleRunnerError> {
        if request.cancellation.is_cancelled() {
            return Err(RoleRunnerError::Cancelled);
        }
        // Containment first: authoritative run record from the store itself,
        // closed RoleInput pins, and skill authorization. Fails closed with
        // zero skill resolutions, zero provider calls, zero tool handlers.
        validate_scoped_request_with_store(&self.store, &self.artifacts, &request).await?;
        if request.cancellation.is_cancelled() {
            return Err(RoleRunnerError::Cancelled);
        }
        enforce_default_deny(&self.allowed_tools, &request.allowed_tools)?;

        let Some((output, transcript_ref)) =
            self.scripted.get(request.request_key.as_str()).cloned()
        else {
            return Err(RoleRunnerError::ProviderUnavailable {
                retryable: false,
                reason: "no recorded transcript for this request key (offline runner)".to_string(),
            });
        };
        // The scripted transcript must be readable by this project/run;
        // a transcript minted for another project or run is never returned.
        let auth = ReadAuthorization {
            project_id: request.context.project_id.clone(),
            run_id: Some(request.run_id.clone()),
        };
        match self.artifacts.grant(&transcript_ref, &auth).await {
            Ok(grant)
                if grant.hash == transcript_ref.hash
                    && grant.project_id == request.context.project_id
                    && grant.producing_stage == transcript_ref.producing_stage
                    && (grant.run_id.is_none()
                        || grant.run_id.as_ref() == Some(&request.run_id)) => {}
            Ok(_) => {
                return Err(RoleRunnerError::UnauthorizedContext {
                    reason: "scripted transcript grant does not match requesting project/run/stage"
                        .to_string(),
                });
            }
            Err(_) => {
                return Err(RoleRunnerError::UnauthorizedContext {
                    reason: "scripted transcript is not granted to the requesting project/run"
                        .to_string(),
                });
            }
        }
        // The granted hash alone is not enough: the transcript blob must
        // also verify against the scripted ref (hash, size, and stage),
        // so a ref reusing a legitimately granted hash with forged
        // metadata, or pointing at corrupt/missing bytes, is rejected
        // before any Validated outcome is returned.
        match self.artifacts.verify(&transcript_ref).await {
            Ok(verified)
                if verified.artifact_ref == transcript_ref
                    && verified.size_bytes == transcript_ref.size_bytes => {}
            Ok(_) => {
                return Err(RoleRunnerError::UnauthorizedContext {
                    reason: "scripted transcript verification does not match the scripted ref"
                        .to_string(),
                });
            }
            Err(_) => {
                return Err(RoleRunnerError::UnauthorizedContext {
                    reason: "scripted transcript failed artifact verification".to_string(),
                });
            }
        }
        // Re-check cancellation after the transcript grant: a token
        // cancelled during/around the grant must not record acceptance.
        if request.cancellation.is_cancelled() {
            return Err(RoleRunnerError::Cancelled);
        }
        if let Ok(mut calls) = self.calls.lock() {
            calls.push(request.request_key.clone());
        }
        Ok(RoleOutcome::Validated {
            output,
            usage: RoleUsage {
                input_tokens: 0,
                output_tokens: 0,
                cost: CostEstimate {
                    amount_minor: MinorUnits::new(0),
                    currency: request.model_profile.max_cost.currency.clone(),
                },
                provider_job_id: None,
                model_used: "offline-recorded".to_string(),
            },
            transcript_ref,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[derive(Clone, Default)]
    struct FakeStore {
        record: Arc<Mutex<Option<RunRecord>>>,
        cancel_on_load: Arc<Mutex<Option<CancellationToken>>>,
    }
    #[allow(clippy::result_large_err)]
    fn stub<T>(why: &str) -> Result<T, RunStoreError> {
        Err(RunStoreError::StorageFailed {
            reason: why.to_string(),
        })
    }
    #[allow(async_fn_in_trait)]
    impl RunStore for FakeStore {
        async fn create_run(&self, _run: NewRun) -> Result<RunRecord, RunStoreError> {
            stub("unused")
        }
        async fn load_run(&self, _run_id: &RunId) -> Result<RunRecord, RunStoreError> {
            if let Some(tok) = self.cancel_on_load.lock().unwrap().clone() {
                tok.cancel();
            }
            self.record
                .lock()
                .unwrap()
                .clone()
                .ok_or_else(|| RunStoreError::StorageFailed {
                    reason: "no record".to_string(),
                })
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

    #[derive(Clone, Default)]
    struct FakeArtifacts;
    #[allow(async_fn_in_trait)]
    impl ArtifactStore for FakeArtifacts {
        async fn put(&self, _p: PutArtifact) -> Result<ArtifactRef, ArtifactStoreError> {
            Err(ArtifactStoreError::StorageFailed {
                reason: "unused".to_string(),
            })
        }
        async fn verify(&self, a: &ArtifactRef) -> Result<VerifiedArtifact, ArtifactStoreError> {
            Ok(VerifiedArtifact {
                artifact_ref: a.clone(),
                size_bytes: a.size_bytes,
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
                run_id: auth.run_id.clone(),
                producing_stage: a.producing_stage.clone(),
            })
        }
    }

    #[tokio::test]
    async fn cancellation_during_validation_returns_cancelled() {
        let hash = ContentHash::new("a".repeat(64)).unwrap();
        let skill = PinnedSkillRef {
            skill_id: "director".to_string(),
            version: "1".to_string(),
            content_hash: hash.clone(),
        };
        let project = ProjectId::new("proj-1".to_string()).unwrap();
        let run_id = RunId::new("run-1".to_string()).unwrap();
        let record = RunRecord::new(
            run_id.clone(),
            project.clone(),
            ShortId::new("short-1".to_string()).unwrap(),
            Revision::new(1),
            Revision::new(1),
            Revision::new(0),
            StageStatus::Pending,
            RunLifecycle::Active,
            vec![skill.clone()],
            "slate.run-policy/offline-v1".to_string(),
        );
        let store = FakeStore::default();
        *store.record.lock().unwrap() = Some(record);
        let token = CancellationToken::new();
        *store.cancel_on_load.lock().unwrap() = Some(token.clone());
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
            skill,
            context: ScopedContext {
                project_id: project,
                short_id: ShortId::new("short-1".to_string()).unwrap(),
                allowed_refs: vec![premise_ref.clone()],
                allowed_skill_refs: vec![PinnedSkillRef {
                    skill_id: "director".to_string(),
                    version: "1".to_string(),
                    content_hash: hash,
                }],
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
            cancellation: token,
        };
        let runner = OfflineRecordedRoleRunner::<FakeStore, FakeArtifacts, String>::new(
            store,
            FakeArtifacts,
        );
        let err = runner.run_role(request).await.unwrap_err();
        assert!(
            matches!(err, RoleRunnerError::Cancelled),
            "expected Cancelled, got {err:?}"
        );
    }

    /// Artifact fake whose grants are scoped to an exact project/run.
    #[derive(Clone, Default)]
    struct ScopedArtifacts {
        grants: Arc<Mutex<HashMap<String, ArtifactGrant>>>,
    }
    #[allow(async_fn_in_trait)]
    impl ArtifactStore for ScopedArtifacts {
        async fn put(&self, _p: PutArtifact) -> Result<ArtifactRef, ArtifactStoreError> {
            Err(ArtifactStoreError::StorageFailed {
                reason: "unused".to_string(),
            })
        }
        async fn verify(&self, a: &ArtifactRef) -> Result<VerifiedArtifact, ArtifactStoreError> {
            Ok(VerifiedArtifact {
                artifact_ref: a.clone(),
                size_bytes: a.size_bytes,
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
            let grants = self.grants.lock().unwrap();
            let grant =
                grants
                    .get(a.hash.as_str())
                    .ok_or_else(|| ArtifactStoreError::Unauthorized {
                        hash: a.hash.clone(),
                    })?;
            if grant.project_id != auth.project_id
                || (grant.run_id.is_some() && grant.run_id != auth.run_id)
            {
                return Err(ArtifactStoreError::Unauthorized {
                    hash: a.hash.clone(),
                });
            }
            Ok(grant.clone())
        }
    }

    /// Wrapper cancelling the shared token when the transcript grant runs.
    #[derive(Clone, Default)]
    struct CancelOnTranscriptGrant {
        inner: ScopedArtifacts,
        token: Arc<Mutex<Option<CancellationToken>>>,
        transcript_hash: Arc<Mutex<Option<ContentHash>>>,
    }
    #[allow(async_fn_in_trait)]
    impl ArtifactStore for CancelOnTranscriptGrant {
        async fn put(&self, _p: PutArtifact) -> Result<ArtifactRef, ArtifactStoreError> {
            Err(ArtifactStoreError::StorageFailed {
                reason: "unused".to_string(),
            })
        }
        async fn verify(&self, a: &ArtifactRef) -> Result<VerifiedArtifact, ArtifactStoreError> {
            Ok(VerifiedArtifact {
                artifact_ref: a.clone(),
                size_bytes: a.size_bytes,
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
            let is_transcript = self.transcript_hash.lock().unwrap().as_ref() == Some(&a.hash);
            let result = self.inner.grant(a, auth).await;
            if is_transcript {
                if let Some(tok) = self.token.lock().unwrap().clone() {
                    tok.cancel();
                }
            }
            result
        }
    }

    fn scenario() -> (FakeStore, RoleRequest, ArtifactRef, ArtifactRef) {
        let hash = ContentHash::new("a".repeat(64)).unwrap();
        let skill = PinnedSkillRef {
            skill_id: "director".to_string(),
            version: "1".to_string(),
            content_hash: hash.clone(),
        };
        let project = ProjectId::new("proj-1".to_string()).unwrap();
        let run_id = RunId::new("run-1".to_string()).unwrap();
        let record = RunRecord::new(
            run_id.clone(),
            project.clone(),
            ShortId::new("short-1".to_string()).unwrap(),
            Revision::new(1),
            Revision::new(1),
            Revision::new(0),
            StageStatus::Pending,
            RunLifecycle::Active,
            vec![skill.clone()],
            "slate.run-policy/offline-v1".to_string(),
        );
        let store = FakeStore::default();
        *store.record.lock().unwrap() = Some(record);
        let premise_ref = ArtifactRef {
            hash: ContentHash::new("b".repeat(64)).unwrap(),
            size_bytes: 3,
            media_type: "text/plain".to_string(),
            producing_stage: StageId::new("smoke".to_string()).unwrap(),
        };
        let transcript_ref = ArtifactRef {
            hash: ContentHash::new("c".repeat(64)).unwrap(),
            size_bytes: 9,
            media_type: "application/json".to_string(),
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
                short_id: ShortId::new("short-1".to_string()).unwrap(),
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
                brief_ref: premise_ref.clone(),
                direction_refs: vec![],
            }),
            cancellation: CancellationToken::new(),
        };
        (store, request, premise_ref, transcript_ref)
    }

    #[tokio::test]
    async fn scripted_transcript_from_another_project_is_rejected() {
        let (store, request, premise_ref, transcript_ref) = scenario();
        let stage = StageId::new("smoke".to_string()).unwrap();
        let artifacts = ScopedArtifacts::default();
        artifacts.grants.lock().unwrap().insert(
            premise_ref.hash.as_str().to_string(),
            ArtifactGrant {
                project_id: ProjectId::new("proj-1".to_string()).unwrap(),
                hash: premise_ref.hash.clone(),
                run_id: Some(RunId::new("run-1".to_string()).unwrap()),
                producing_stage: stage.clone(),
            },
        );
        // Transcript belongs to another project and run.
        artifacts.grants.lock().unwrap().insert(
            transcript_ref.hash.as_str().to_string(),
            ArtifactGrant {
                project_id: ProjectId::new("proj-other".to_string()).unwrap(),
                hash: transcript_ref.hash.clone(),
                run_id: Some(RunId::new("run-other".to_string()).unwrap()),
                producing_stage: stage.clone(),
            },
        );
        let runner = OfflineRecordedRoleRunner::<FakeStore, ScopedArtifacts, String>::new(
            store.clone(),
            artifacts.clone(),
        )
        .with_scripted(
            &request.request_key,
            "out".to_string(),
            transcript_ref.clone(),
        );
        let err = runner.run_role(request.clone()).await.unwrap_err();
        assert!(
            matches!(err, RoleRunnerError::UnauthorizedContext { .. }),
            "expected UnauthorizedContext, got {err:?}"
        );
        assert!(
            runner.accepted_request_keys().is_empty(),
            "rejected transcript must not be recorded as accepted"
        );

        // Positive control: the same transcript granted to this project/run
        // is accepted.
        artifacts.grants.lock().unwrap().insert(
            transcript_ref.hash.as_str().to_string(),
            ArtifactGrant {
                project_id: ProjectId::new("proj-1".to_string()).unwrap(),
                hash: transcript_ref.hash.clone(),
                run_id: Some(RunId::new("run-1".to_string()).unwrap()),
                producing_stage: stage,
            },
        );
        let runner =
            OfflineRecordedRoleRunner::<FakeStore, ScopedArtifacts, String>::new(store, artifacts)
                .with_scripted(&request.request_key, "out".to_string(), transcript_ref);
        let outcome = runner.run_role(request).await.unwrap();
        assert!(matches!(outcome, RoleOutcome::Validated { .. }));
    }

    #[tokio::test]
    async fn scripted_transcript_with_forged_producing_stage_is_rejected() {
        let (store, request, premise_ref, transcript_ref) = scenario();
        let stage = StageId::new("smoke".to_string()).unwrap();
        let artifacts = ScopedArtifacts::default();
        artifacts.grants.lock().unwrap().insert(
            premise_ref.hash.as_str().to_string(),
            ArtifactGrant {
                project_id: ProjectId::new("proj-1".to_string()).unwrap(),
                hash: premise_ref.hash.clone(),
                run_id: Some(RunId::new("run-1".to_string()).unwrap()),
                producing_stage: stage.clone(),
            },
        );
        // A legitimate grant exists for the transcript hash, bound to
        // this project/run and the real producing stage.
        artifacts.grants.lock().unwrap().insert(
            transcript_ref.hash.as_str().to_string(),
            ArtifactGrant {
                project_id: ProjectId::new("proj-1".to_string()).unwrap(),
                hash: transcript_ref.hash.clone(),
                run_id: Some(RunId::new("run-1".to_string()).unwrap()),
                producing_stage: stage,
            },
        );
        // The attack: reuse that legitimately granted hash, but forge
        // the scripted ref's producing_stage. Hash/project/run all
        // match the grant; only the stage is forged.
        let mut forged_ref = transcript_ref.clone();
        forged_ref.producing_stage = StageId::new("forged-stage".to_string()).unwrap();
        let runner = OfflineRecordedRoleRunner::<FakeStore, ScopedArtifacts, String>::new(
            store.clone(),
            artifacts.clone(),
        )
        .with_scripted(&request.request_key, "out".to_string(), forged_ref);
        let err = runner.run_role(request.clone()).await.unwrap_err();
        assert!(
            matches!(err, RoleRunnerError::UnauthorizedContext { .. }),
            "expected UnauthorizedContext for forged producing_stage, got {err:?}"
        );
        assert!(
            runner.accepted_request_keys().is_empty(),
            "forged-stage transcript must not be recorded as accepted"
        );

        // Positive control: the same hash with the granted stage passes.
        let runner =
            OfflineRecordedRoleRunner::<FakeStore, ScopedArtifacts, String>::new(store, artifacts)
                .with_scripted(&request.request_key, "out".to_string(), transcript_ref);
        let outcome = runner.run_role(request).await.unwrap();
        assert!(matches!(outcome, RoleOutcome::Validated { .. }));
    }

    #[tokio::test]
    async fn cancellation_during_transcript_grant_returns_cancelled_without_recording() {
        let (store, mut request, premise_ref, transcript_ref) = scenario();
        let stage = StageId::new("smoke".to_string()).unwrap();
        let scoped = ScopedArtifacts::default();
        scoped.grants.lock().unwrap().insert(
            premise_ref.hash.as_str().to_string(),
            ArtifactGrant {
                project_id: ProjectId::new("proj-1".to_string()).unwrap(),
                hash: premise_ref.hash.clone(),
                run_id: Some(RunId::new("run-1".to_string()).unwrap()),
                producing_stage: stage.clone(),
            },
        );
        scoped.grants.lock().unwrap().insert(
            transcript_ref.hash.as_str().to_string(),
            ArtifactGrant {
                project_id: ProjectId::new("proj-1".to_string()).unwrap(),
                hash: transcript_ref.hash.clone(),
                run_id: Some(RunId::new("run-1".to_string()).unwrap()),
                producing_stage: stage,
            },
        );
        let artifacts = CancelOnTranscriptGrant {
            inner: scoped,
            token: Arc::new(Mutex::new(Some(request.cancellation.clone()))),
            transcript_hash: Arc::new(Mutex::new(Some(transcript_ref.hash.clone()))),
        };
        request.cancellation = CancellationToken::new();
        // Rebind wrapper token to the request's actual token.
        *artifacts.token.lock().unwrap() = Some(request.cancellation.clone());
        let runner = OfflineRecordedRoleRunner::<FakeStore, CancelOnTranscriptGrant, String>::new(
            store, artifacts,
        )
        .with_scripted(&request.request_key, "out".to_string(), transcript_ref);
        let err = runner.run_role(request).await.unwrap_err();
        assert!(matches!(err, RoleRunnerError::Cancelled), "got: {err:?}");
        assert!(
            runner.accepted_request_keys().is_empty(),
            "cancelled run must not record acceptance"
        );
    }
}
