//! Workflow orchestration over ports only — no concrete adapters.
//!
//! The bootstrap entry point is [`run_offline_smoke`]: an offline rehearsal
//! that validates the 360-frame / 24 fps reference timeline, then exercises
//! `RunStore`, `ArtifactStore`, and `RoleRunner` with zero paid calls.

#![deny(warnings)]

pub mod chunk_zero;
pub mod cost_telemetry;
pub mod policy_guard;
pub mod recovery;
pub mod shot_gate;
pub mod stage_executor;

use slate_domain::*;
use slate_ports::*;

pub use chunk_zero::*;
pub use cost_telemetry::*;
pub use policy_guard::*;
pub use recovery::*;
pub use shot_gate::*;
pub use stage_executor::*;

#[derive(Debug)]
pub enum WorkflowError {
    Domain(DomainError),
    RunStore(RunStoreError),
    ArtifactStore(ArtifactStoreError),
    RoleRunner(RoleRunnerError),
    ShotGate(ShotGateError),
    StageExecution(StageExecutionError),
    Message(String),
}
impl std::fmt::Display for WorkflowError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Domain(e) => write!(f, "{e}"),
            Self::RunStore(e) => write!(f, "{e}"),
            Self::ArtifactStore(e) => write!(f, "{e}"),
            Self::RoleRunner(e) => write!(f, "{e}"),
            Self::ShotGate(e) => write!(f, "{e}"),
            Self::StageExecution(e) => write!(f, "{e}"),
            Self::Message(m) => write!(f, "{m}"),
        }
    }
}
impl std::error::Error for WorkflowError {}
impl From<DomainError> for WorkflowError {
    fn from(e: DomainError) -> Self {
        Self::Domain(e)
    }
}
impl From<RunStoreError> for WorkflowError {
    fn from(e: RunStoreError) -> Self {
        Self::RunStore(e)
    }
}
impl From<ArtifactStoreError> for WorkflowError {
    fn from(e: ArtifactStoreError) -> Self {
        Self::ArtifactStore(e)
    }
}
impl From<RoleRunnerError> for WorkflowError {
    fn from(e: RoleRunnerError) -> Self {
        Self::RoleRunner(e)
    }
}
impl From<ShotGateError> for WorkflowError {
    fn from(e: ShotGateError) -> Self {
        Self::ShotGate(e)
    }
}
impl From<StageExecutionError> for WorkflowError {
    fn from(e: StageExecutionError) -> Self {
        Self::StageExecution(e)
    }
}
impl From<ShotDiagnostic> for WorkflowError {
    fn from(e: ShotDiagnostic) -> Self {
        Self::ShotGate(ShotGateError::Diagnostic(e))
    }
}

/// Recorded outline output used by the offline smoke rehearsal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SmokeOutput {
    pub title: String,
    pub ordered_beat_ids: Vec<String>,
    pub frame_count: u32,
}

/// Expected benchmark beat order (named beats).
pub const EXPECTED_SMOKE_BEAT_IDS: [&str; 3] =
    ["beat-01-opening", "beat-02-descent", "beat-03-payoff"];
/// Reference-timeline beat ids used by the wired offline smoke output.
pub const REFERENCE_SMOKE_BEAT_IDS: [&str; 3] = ["beat-1", "beat-2", "beat-3"];

/// Validate every semantic field of `SmokeOutput`. Both the named
/// benchmark beat order and the reference-timeline ids are accepted;
/// any other order, duplicates, empties, blank title, or wrong frame
/// count is rejected.
pub fn validate_smoke_output(
    output: &SmokeOutput,
    expected_frame_count: u32,
) -> Result<(), String> {
    if output.frame_count != expected_frame_count {
        return Err(format!(
            "role output covers {} frames, expected {expected_frame_count}",
            output.frame_count
        ));
    }
    if output.title.trim().is_empty() {
        return Err("role output title is empty".to_string());
    }
    if output.ordered_beat_ids.is_empty() {
        return Err("role output ordered_beat_ids is empty".to_string());
    }
    let mut seen = std::collections::HashSet::new();
    for beat in &output.ordered_beat_ids {
        if !seen.insert(beat.as_str()) {
            return Err(format!("role output has duplicate beat id: {beat}"));
        }
    }
    let beats: Vec<&str> = output.ordered_beat_ids.iter().map(|b| b.as_str()).collect();
    if beats != EXPECTED_SMOKE_BEAT_IDS && beats != REFERENCE_SMOKE_BEAT_IDS {
        return Err(format!(
            "role output beat order {:?} does not match expected {:?}",
            output.ordered_beat_ids, EXPECTED_SMOKE_BEAT_IDS
        ));
    }
    Ok(())
}

/// Caller-supplied identity/pins for one smoke run.
#[derive(Clone, Debug)]
pub struct SmokeRequest {
    pub run_id: RunId,
    pub project_id: ProjectId,
    pub short_id: ShortId,
    pub skill: PinnedSkillRef,
    pub premise: Vec<u8>,
}

/// Structured result printed by the CLI and asserted by tests.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SmokeSummary {
    pub run_id: RunId,
    pub artifact_hash: ContentHash,
    pub verified_frame_count: u32,
    pub mode: &'static str,
    pub paid_calls: u32,
}

/// The 360-frame, 24 fps reference timeline from foundations: three shots.
pub fn reference_timeline() -> Result<Vec<Beat>, DomainError> {
    let fps = Fps::new(24)?;
    let speaker = SpeakerId::new("char:mira@1".to_string())?;
    let beats = vec![
        Beat::new(
            BeatId::new("beat-1".to_string())?,
            FrameRange::new(0, 120)?,
            Some(speaker.clone()),
        ),
        Beat::new(
            BeatId::new("beat-2".to_string())?,
            FrameRange::new(120, 240)?,
            None,
        ),
        Beat::new(
            BeatId::new("beat-3".to_string())?,
            FrameRange::new(240, 360)?,
            None,
        ),
    ];
    validate_beats(&beats, std::slice::from_ref(&speaker), fps)?;
    // Chunk 0 is untimed setup with zero screen time.
    validate_untimed_chunk0(0, false, false)?;
    Ok(beats)
}

/// Deterministic smoke request key for one run.
pub fn smoke_request_key(run_id: &RunId) -> Result<RequestKey, DomainError> {
    RequestKey::new(format!("{run_id}:smoke-outline:1"))
}

/// Premise-bound request key: a changed premise gets a distinct key.
pub fn smoke_request_key_for_premise(
    run_id: &RunId,
    premise_hash: &ContentHash,
) -> Result<RequestKey, DomainError> {
    RequestKey::new(format!(
        "{}:smoke-outline:{}",
        run_id.as_str(),
        premise_hash.as_str()
    ))
}

/// Premise-bound subject for the smoke stage ownership.
pub fn smoke_subject(premise_hash: &ContentHash) -> Result<SubjectKey, DomainError> {
    SubjectKey::new(format!("smoke:{}", premise_hash.as_str()))
}

#[allow(clippy::result_large_err)]
async fn fail_attempt<S: RunStore>(
    store: &S,
    lease: &DispatchLease,
    reservation_id: &str,
    code: &str,
    settlement: SpendSettlement,
) -> Result<(), WorkflowError> {
    // Settle/release BEFORE terminalizing the attempt: if settlement
    // fails, the attempt is not marked Failed while its spend reservation
    // is stranded in Reserved — it stays recoverable for settlement.
    store.settle_spend(reservation_id, settlement).await?;
    store
        .update_attempt(
            lease,
            AttemptOutcome::Failed {
                provider_job_id: None,
                reason: code.to_string(),
            },
        )
        .await?;
    Ok(())
}

fn role_error_code(err: &RoleRunnerError) -> (&'static str, bool) {
    // bool = unknown-outcome (retain reservation, record UnknownOutcome)
    match err {
        RoleRunnerError::Cancelled => ("CANCELLED", true),
        RoleRunnerError::ReconciliationRequired { .. } => ("UNKNOWN_OUTCOME", true),
        RoleRunnerError::UnauthorizedContext { .. } => ("UNAUTHORIZED_CONTEXT", false),
        RoleRunnerError::Denied { .. } => ("TOOL_DENIED", false),
        RoleRunnerError::SchemaRejected { .. } => ("SCHEMA_REJECTED", false),
        RoleRunnerError::ProviderUnavailable { .. } => ("PROVIDER_UNAVAILABLE", false),
        RoleRunnerError::RateLimited { .. } => ("RATE_LIMITED", false),
        RoleRunnerError::BudgetExceeded { .. } => ("BUDGET_EXCEEDED", false),
    }
}

/// Run the offline rehearsal smoke workflow against any port adapters.
///
/// Flow: validate the reference timeline -> create the run -> store the
/// premise artifact -> claim dispatch -> record attempt -> reserve zero
/// spend -> bind the request to the lease -> mark dispatched -> recorded
/// role call -> verify the transcript artifact -> settle zero spend ->
/// commit the checkpoint. Zero paid calls, zero credentials.
#[allow(async_fn_in_trait)]
#[allow(clippy::result_large_err)]
pub async fn run_offline_smoke<S, A, R>(
    run_store: &S,
    artifacts: &A,
    roles: &R,
    request: &SmokeRequest,
) -> Result<SmokeSummary, WorkflowError>
where
    S: RunStore,
    A: ArtifactStore,
    R: RoleRunner<SmokeOutput>,
{
    let beats = reference_timeline()?;
    let verified_frame_count: u32 = beats.iter().map(|b| b.range.len()).sum();
    if verified_frame_count != 360 {
        return Err(WorkflowError::Message(format!(
            "reference timeline must cover 360 frames, got {verified_frame_count}"
        )));
    }

    let stage = StageId::new("smoke-outline".to_string())?;
    let input_revision = Revision::new(1);

    let new_run = NewRun {
        run_id: request.run_id.clone(),
        project_id: request.project_id.clone(),
        short_id: request.short_id.clone(),
        short_revision: Revision::new(1),
        pinned_directory_revision: Revision::new(1),
        pinned_skill_refs: vec![request.skill.clone()],
        policy_ref: "slate.run-policy/offline-v1".to_string(),
    };
    // Re-running the rehearsal into the same storage reuses the existing run
    // and reads the completed claim instead of dispatching again. Reuse is
    // only allowed when the stored run's identity and pins match exactly.
    let run = match run_store.create_run(new_run).await {
        Ok(record) => record,
        Err(RunStoreError::Conflict { .. }) => {
            let existing = run_store.load_run(&request.run_id).await?;
            if existing.project_id() != &request.project_id
                || existing.short_id() != &request.short_id
                || existing.short_revision() != Revision::new(1)
                || existing.pinned_directory_revision() != Revision::new(1)
                || existing.pinned_skill_refs() != [request.skill.clone()]
                || existing.policy_ref() != "slate.run-policy/offline-v1"
            {
                return Err(WorkflowError::Message(format!(
                    "existing run {} does not match the requested project, short, or pinned revisions",
                    request.run_id
                )));
            }
            existing
        }
        Err(e) => return Err(WorkflowError::RunStore(e)),
    };

    let premise_ref = artifacts
        .put(PutArtifact {
            content: request.premise.clone(),
            media_type: "text/plain".to_string(),
            grant: NewArtifactGrant {
                project_id: request.project_id.clone(),
                run_id: Some(request.run_id.clone()),
                producing_stage: stage.clone(),
            },
        })
        .await?;

    // Premise-bound identity: key and subject both carry the premise hash,
    // so a changed premise can never reuse the prior premise's claim.
    let request_key = smoke_request_key_for_premise(&request.run_id, &premise_ref.hash)?;
    let subject = smoke_subject(&premise_ref.hash)?;
    let ownership = RequestOwnership {
        run_id: request.run_id.clone(),
        stage: stage.clone(),
        subject: subject.clone(),
        input_revision,
    };
    let prior_attempts = run_store
        .list_attempts(&request.run_id, &request_key)
        .await?;
    let attempt_number = prior_attempts.len() + 1;
    // Premise-bound attempt identity: the premise hash is part of the id, so
    // a changed premise on the same run can never collide with (or reuse)
    // the prior premise's attempt record.
    let attempt_id = AttemptId::new(format!(
        "{}-attempt-{}-{attempt_number}",
        request.run_id,
        premise_ref.hash.as_str()
    ))?;
    let claim = run_store
        .try_claim_dispatch(
            &ownership,
            &request_key,
            attempt_id,
            WorkerId::new("slate-smoke-worker".to_string())?,
            300,
        )
        .await?;
    let lease = match claim {
        DispatchClaim::Acquired(lease) => lease,
        DispatchClaim::AlreadyCompleted {
            attempt_id: completed_attempt_id,
            output_artifacts,
        } => {
            let first = output_artifacts.first().cloned().ok_or_else(|| {
                WorkflowError::Message("completed claim carried no artifacts".to_string())
            })?;
            // Always verify every output artifact (even if a checkpoint
            // already exists): a corrupted/missing blob must fail here.
            for artifact in &output_artifacts {
                artifacts
                    .read(
                        artifact,
                        &ReadAuthorization {
                            project_id: request.project_id.clone(),
                            run_id: Some(request.run_id.clone()),
                        },
                    )
                    .await?;
            }
            // Settle a still-Reserved reservation idempotently: a crash
            // between attempt success and settlement must never strand the
            // spend reservation on the recovery path.
            if let Some(reservation) = run_store.load_reservation(&completed_attempt_id).await? {
                if reservation.state == ReservationState::Reserved {
                    run_store
                        .settle_spend(
                            &reservation.reservation_id,
                            SpendSettlement::Settled {
                                actual_minor: MinorUnits::new(0),
                            },
                        )
                        .await?;
                }
            }
            // Recover a missing checkpoint (crash between attempt success
            // and checkpoint commit) before reporting success.
            let existing_cp = run_store
                .load_checkpoint(&request.run_id, &stage, &subject)
                .await?;
            let recovered = existing_cp.is_some_and(|cp| {
                cp.status == StageStatus::Succeeded && cp.output_refs == output_artifacts
            });
            if !recovered {
                let current = run_store.load_run(&request.run_id).await?;
                run_store
                    .commit_checkpoint(CheckpointCommit {
                        run_id: request.run_id.clone(),
                        expected_revision: current.revision(),
                        checkpoint: Checkpoint {
                            run_id: request.run_id.clone(),
                            stage: stage.clone(),
                            subject: subject.clone(),
                            input_revision,
                            output_refs: output_artifacts.clone(),
                            status: StageStatus::Succeeded,
                            request_keys: vec![request_key.clone()],
                        },
                    })
                    .await?;
            }
            return Ok(SmokeSummary {
                run_id: request.run_id.clone(),
                artifact_hash: first.hash,
                verified_frame_count,
                mode: "offline",
                paid_calls: 0,
            });
        }
        other => {
            return Err(WorkflowError::Message(format!(
                "smoke dispatch not acquired: {other:?}"
            )));
        }
    };

    let reservation_id = format!(
        "{}-reservation-{}-{attempt_number}",
        request.run_id,
        premise_ref.hash.as_str()
    );
    let prepared = async {
        run_store
            .record_attempt(
                &lease,
                AttemptRecord {
                    attempt_id: lease.attempt_id.clone(),
                    request_key: request_key.clone(),
                    run_id: request.run_id.clone(),
                    stage: stage.clone(),
                    subject: subject.clone(),
                    input_revision,
                    provider_job_id: None,
                    output_artifacts: vec![],
                    state: AttemptState::IntentRecorded,
                },
            )
            .await?;
        run_store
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
        let _ = run_store.release_undispatched_claim(&lease).await;
        return Err(e);
    }

    let role_request = RoleRequest {
        request_key: request_key.clone(),
        run_id: request.run_id.clone(),
        stage: stage.clone(),
        subject: subject.clone(),
        input_revision,
        role: RoleKind::Director,
        skill: request.skill.clone(),
        context: ScopedContext {
            project_id: request.project_id.clone(),
            short_id: request.short_id.clone(),
            allowed_refs: vec![premise_ref.clone()],
            allowed_skill_refs: vec![request.skill.clone()],
            premise: "The Last Drop (offline rehearsal)".to_string(),
            audience: "general".to_string(),
        },
        allowed_tools: ToolAllowlist { tools: vec![] },
        model_profile: ModelProfile {
            profile_id: "offline-recorded".to_string(),
            provider: "offline".to_string(),
            model: "recorded".to_string(),
            fallback_profile_ids: vec![],
            max_cost: CostEstimate {
                amount_minor: MinorUnits::new(0),
                currency: "USD".to_string(),
            },
        },
        input: RoleInput::Outline(OutlineInput {
            project_id: request.project_id.clone(),
            brief_ref: premise_ref.clone(),
            direction_refs: vec![],
        }),
        cancellation: CancellationToken::new(),
    };

    if let Err(e) = validate_request_bound_to_lease(
        &lease,
        &role_request.request_key,
        &role_request.run_id,
        &role_request.stage,
        &role_request.subject,
        role_request.input_revision,
    ) {
        let _ = run_store.release_undispatched_claim(&lease).await;
        return Err(WorkflowError::RunStore(e));
    }
    run_store.mark_dispatched(&lease).await?;

    let outcome = match roles.run_role(role_request).await {
        Ok(o) => o,
        Err(e) => {
            let (code, is_unknown) = role_error_code(&e);
            if is_unknown {
                let _ = run_store
                    .update_attempt(
                        &lease,
                        AttemptOutcome::UnknownOutcome {
                            provider_job_id: None,
                            reason: code.to_string(),
                        },
                    )
                    .await;
                let _ = run_store
                    .settle_spend(&reservation_id, SpendSettlement::RetainUnknownOutcome)
                    .await;
            } else {
                let _ = fail_attempt(
                    run_store,
                    &lease,
                    &reservation_id,
                    code,
                    SpendSettlement::Released,
                )
                .await;
            }
            return Err(WorkflowError::RoleRunner(e));
        }
    };
    let (output, transcript_ref, actual_cost) = match outcome {
        RoleOutcome::Validated {
            output,
            usage,
            transcript_ref,
        } => (output, transcript_ref, usage.cost.amount_minor),
        RoleOutcome::UnknownOutcome { reason, .. } => {
            let _ = run_store
                .update_attempt(
                    &lease,
                    AttemptOutcome::UnknownOutcome {
                        provider_job_id: None,
                        reason,
                    },
                )
                .await;
            let _ = run_store
                .settle_spend(&reservation_id, SpendSettlement::RetainUnknownOutcome)
                .await;
            return Err(WorkflowError::Message(
                "offline smoke role outcome unknown; stopped resumably".to_string(),
            ));
        }
    };
    if !actual_cost.is_zero() {
        // Never record Succeeded for a paid call: record Failed with the
        // offline code, settle the actual charge (latching overage in the
        // real store), then return the policy error. A retry must not hit
        // AlreadyCompleted or report paid_calls: 0 for this attempt.
        fail_attempt(
            run_store,
            &lease,
            &reservation_id,
            "OFFLINE_PAID_CALL_FORBIDDEN",
            SpendSettlement::Settled {
                actual_minor: actual_cost,
            },
        )
        .await?;
        return Err(WorkflowError::Message(
            "offline smoke must make zero paid calls (OFFLINE_PAID_CALL_FORBIDDEN)".to_string(),
        ));
    }
    if let Err(reason) = validate_smoke_output(&output, verified_frame_count) {
        let code = format!("INVALID_OUTPUT: {reason}");
        let _ = fail_attempt(
            run_store,
            &lease,
            &reservation_id,
            &code,
            SpendSettlement::Settled {
                actual_minor: MinorUnits::new(0),
            },
        )
        .await;
        return Err(WorkflowError::Message(code));
    }

    // Authorize the returned transcript for this project/run BEFORE any
    // success is recorded: a cross-project transcript fails the attempt
    // and can never complete the request.
    let transcript_auth = ReadAuthorization {
        project_id: request.project_id.clone(),
        run_id: Some(request.run_id.clone()),
    };
    match artifacts.grant(&transcript_ref, &transcript_auth).await {
        Ok(grant)
            if grant.hash == transcript_ref.hash && grant.project_id == request.project_id => {}
        Ok(_) => {
            let _ = fail_attempt(
                run_store,
                &lease,
                &reservation_id,
                "TRANSCRIPT_UNAUTHORIZED",
                SpendSettlement::Settled {
                    actual_minor: MinorUnits::new(0),
                },
            )
            .await;
            return Err(WorkflowError::Message(
                "role runner returned a transcript not granted to this project/run".to_string(),
            ));
        }
        Err(e) => {
            let _ = fail_attempt(
                run_store,
                &lease,
                &reservation_id,
                "TRANSCRIPT_UNAUTHORIZED",
                SpendSettlement::Settled {
                    actual_minor: MinorUnits::new(0),
                },
            )
            .await;
            return Err(WorkflowError::ArtifactStore(e));
        }
    }
    if let Err(e) = artifacts.verify(&transcript_ref).await {
        let _ = fail_attempt(
            run_store,
            &lease,
            &reservation_id,
            "ARTIFACT_VERIFY_FAILED",
            SpendSettlement::Settled {
                actual_minor: MinorUnits::new(0),
            },
        )
        .await;
        return Err(WorkflowError::ArtifactStore(e));
    }
    // Settle spend BEFORE marking the attempt succeeded: if settlement
    // fails, the attempt stays Dispatched (never AlreadyCompleted) with
    // its reservation still Reserved and settleable on recovery.
    run_store
        .settle_spend(
            &reservation_id,
            SpendSettlement::Settled {
                actual_minor: MinorUnits::new(0),
            },
        )
        .await?;
    run_store
        .update_attempt(
            &lease,
            AttemptOutcome::Succeeded {
                provider_job_id: None,
                output_artifacts: vec![transcript_ref.clone()],
            },
        )
        .await?;

    let current = run_store.load_run(&request.run_id).await?;
    run_store
        .commit_checkpoint(CheckpointCommit {
            run_id: request.run_id.clone(),
            expected_revision: current.revision(),
            checkpoint: Checkpoint {
                run_id: request.run_id.clone(),
                stage: stage.clone(),
                subject: subject.clone(),
                input_revision,
                output_refs: vec![transcript_ref.clone()],
                status: StageStatus::Succeeded,
                request_keys: vec![request_key.clone()],
            },
        })
        .await?;

    let _ = run;
    Ok(SmokeSummary {
        run_id: request.run_id.clone(),
        artifact_hash: transcript_ref.hash.clone(),
        verified_frame_count,
        mode: "offline",
        paid_calls: 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid() -> SmokeOutput {
        SmokeOutput {
            title: "The Last Drop".to_string(),
            ordered_beat_ids: vec![
                "beat-01-opening".to_string(),
                "beat-02-descent".to_string(),
                "beat-03-payoff".to_string(),
            ],
            frame_count: 360,
        }
    }

    #[test]
    fn smoke_output_validation_rejects_malformed_fields() {
        assert!(validate_smoke_output(&valid(), 360).is_ok());
        // Reference-timeline ids are also accepted.
        let mut reference = valid();
        reference.ordered_beat_ids = vec!["beat-1".into(), "beat-2".into(), "beat-3".into()];
        assert!(validate_smoke_output(&reference, 360).is_ok());

        let mut bad = valid();
        bad.frame_count = 359;
        assert!(validate_smoke_output(&bad, 360).is_err());

        let mut bad = valid();
        bad.title = "  ".to_string();
        assert!(validate_smoke_output(&bad, 360).is_err());

        let mut bad = valid();
        bad.ordered_beat_ids = vec![];
        assert!(validate_smoke_output(&bad, 360).is_err());

        let mut bad = valid();
        bad.ordered_beat_ids = vec![
            "beat-01-opening".to_string(),
            "beat-01-opening".to_string(),
            "beat-03-payoff".to_string(),
        ];
        assert!(validate_smoke_output(&bad, 360).is_err());

        let mut bad = valid();
        bad.ordered_beat_ids = vec![
            "beat-02-descent".to_string(),
            "beat-01-opening".to_string(),
            "beat-03-payoff".to_string(),
        ];
        assert!(validate_smoke_output(&bad, 360).is_err());
    }

    #[derive(Default)]
    struct FailAttemptState {
        calls: Vec<&'static str>,
        attempt_failed: bool,
        reservation_settled: bool,
    }
    struct FailAttemptStore {
        settle_fails: bool,
        state: std::sync::Arc<std::sync::Mutex<FailAttemptState>>,
    }
    #[allow(clippy::result_large_err)]
    fn stub<T>(why: &str) -> Result<T, RunStoreError> {
        Err(RunStoreError::StorageFailed {
            reason: why.to_string(),
        })
    }
    #[allow(async_fn_in_trait)]
    impl RunStore for FailAttemptStore {
        async fn create_run(&self, _r: NewRun) -> Result<RunRecord, RunStoreError> {
            stub("unused")
        }
        async fn load_run(&self, _r: &RunId) -> Result<RunRecord, RunStoreError> {
            stub("unused")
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
            lease: &DispatchLease,
            outcome: AttemptOutcome,
        ) -> Result<AttemptRecord, RunStoreError> {
            {
                let mut st = self.state.lock().unwrap();
                st.calls.push("update_attempt");
                if matches!(outcome, AttemptOutcome::Failed { .. }) {
                    st.attempt_failed = true;
                }
            }
            Ok(AttemptRecord {
                attempt_id: lease.attempt_id.clone(),
                request_key: lease.request_key.clone(),
                run_id: lease.ownership.run_id.clone(),
                stage: lease.ownership.stage.clone(),
                subject: lease.ownership.subject.clone(),
                input_revision: lease.ownership.input_revision,
                provider_job_id: None,
                output_artifacts: vec![],
                state: AttemptState::Failed,
            })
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
            reservation_id: &str,
            _s: SpendSettlement,
        ) -> Result<SpendReservation, RunStoreError> {
            self.state.lock().unwrap().calls.push("settle_spend");
            if self.settle_fails {
                return Err(RunStoreError::StorageFailed {
                    reason: "settle boom".to_string(),
                });
            }
            self.state.lock().unwrap().reservation_settled = true;
            Ok(SpendReservation {
                reservation_id: reservation_id.to_string(),
                request_key: RequestKey::new("k1".to_string()).unwrap(),
                attempt_id: AttemptId::new("att-1".to_string()).unwrap(),
                run_id: RunId::new("run-1".to_string()).unwrap(),
                stage: StageId::new("smoke".to_string()).unwrap(),
                subject: SubjectKey::new("subj".to_string()).unwrap(),
                max_cost: CostEstimate {
                    amount_minor: MinorUnits::new(0),
                    currency: "USD".to_string(),
                },
                state: ReservationState::Released,
            })
        }
        async fn load_reservation(
            &self,
            _a: &AttemptId,
        ) -> Result<Option<SpendReservation>, RunStoreError> {
            Ok(None)
        }
    }

    fn fail_attempt_lease() -> DispatchLease {
        DispatchLease {
            request_key: RequestKey::new("k1".to_string()).unwrap(),
            ownership: RequestOwnership {
                run_id: RunId::new("run-1".to_string()).unwrap(),
                stage: StageId::new("smoke".to_string()).unwrap(),
                subject: SubjectKey::new("subj".to_string()).unwrap(),
                input_revision: Revision::new(1),
            },
            attempt_id: AttemptId::new("att-1".to_string()).unwrap(),
            lease_token: LeaseToken::new(1),
            owner: WorkerId::new("w1".to_string()).unwrap(),
            lease_expires_at: 9_999_999_999,
            phase: ClaimPhase::Dispatched,
        }
    }

    #[tokio::test]
    async fn fail_attempt_settles_before_terminalizing_attempt() {
        // Settlement failure: attempt must NOT be terminalized.
        let state = std::sync::Arc::new(std::sync::Mutex::new(FailAttemptState::default()));
        let store = FailAttemptStore {
            settle_fails: true,
            state: state.clone(),
        };
        let err = fail_attempt(
            &store,
            &fail_attempt_lease(),
            "res-1",
            "BOOM",
            SpendSettlement::Released,
        )
        .await
        .unwrap_err();
        assert!(matches!(err, WorkflowError::RunStore(_)), "got: {err:?}");
        {
            let st = state.lock().unwrap();
            assert_eq!(st.calls, ["settle_spend"]);
            assert!(
                !st.attempt_failed,
                "attempt terminalized despite settle failure"
            );
            assert!(!st.reservation_settled);
        }
        // Settlement success: settle first, then terminalize.
        let state = std::sync::Arc::new(std::sync::Mutex::new(FailAttemptState::default()));
        let store = FailAttemptStore {
            settle_fails: false,
            state: state.clone(),
        };
        fail_attempt(
            &store,
            &fail_attempt_lease(),
            "res-1",
            "BOOM",
            SpendSettlement::Released,
        )
        .await
        .unwrap();
        let st = state.lock().unwrap();
        assert_eq!(st.calls, ["settle_spend", "update_attempt"]);
        assert!(st.attempt_failed);
        assert!(st.reservation_settled);
    }
}
