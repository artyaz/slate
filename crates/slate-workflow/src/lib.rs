//! Workflow orchestration over ports only — no concrete adapters.
//!
//! The bootstrap entry point is [`run_offline_smoke`]: an offline rehearsal
//! that validates the 360-frame / 24 fps reference timeline, then exercises
//! `RunStore`, `ArtifactStore`, and `RoleRunner` with zero paid calls.

#![deny(warnings)]

use slate_domain::*;
use slate_ports::*;

#[derive(Debug)]
pub enum WorkflowError {
    Domain(DomainError),
    RunStore(RunStoreError),
    ArtifactStore(ArtifactStoreError),
    RoleRunner(RoleRunnerError),
    Message(String),
}
impl std::fmt::Display for WorkflowError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Domain(e) => write!(f, "{e}"),
            Self::RunStore(e) => write!(f, "{e}"),
            Self::ArtifactStore(e) => write!(f, "{e}"),
            Self::RoleRunner(e) => write!(f, "{e}"),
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

/// Recorded outline output used by the offline smoke rehearsal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SmokeOutput {
    pub title: String,
    pub ordered_beat_ids: Vec<String>,
    pub frame_count: u32,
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
    let subject = SubjectKey::new("smoke".to_string())?;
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

    let request_key = smoke_request_key(&request.run_id)?;
    let ownership = RequestOwnership {
        run_id: request.run_id.clone(),
        stage: stage.clone(),
        subject: subject.clone(),
        input_revision,
    };
    let attempt_id = AttemptId::new(format!("{}-attempt-1", request.run_id))?;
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
            output_artifacts, ..
        } => {
            let first = output_artifacts.first().cloned().ok_or_else(|| {
                WorkflowError::Message("completed claim carried no artifacts".to_string())
            })?;
            // Recover a missing checkpoint (crash between attempt success
            // and checkpoint commit) before reporting success.
            let existing_cp = run_store
                .load_checkpoint(&request.run_id, &stage, &subject)
                .await?;
            let recovered = existing_cp.is_some_and(|cp| {
                cp.status == StageStatus::Succeeded && cp.output_refs == output_artifacts
            });
            if !recovered {
                for artifact in &output_artifacts {
                    artifacts.verify(artifact).await?;
                }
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

    let reservation_id = format!("{}-reservation-1", request.run_id);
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

    let outcome = roles.run_role(role_request).await?;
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
        // Persist the factual outcome and settle the actual cost first
        // (settling over the zero reservation latches the run), and only
        // then enforce the offline zero-paid-calls policy.
        run_store
            .update_attempt(
                &lease,
                AttemptOutcome::Succeeded {
                    provider_job_id: None,
                    output_artifacts: vec![transcript_ref.clone()],
                },
            )
            .await?;
        run_store
            .settle_spend(
                &reservation_id,
                SpendSettlement::Settled {
                    actual_minor: actual_cost,
                },
            )
            .await?;
        return Err(WorkflowError::Message(
            "offline smoke must make zero paid calls".to_string(),
        ));
    }
    if output.frame_count != verified_frame_count {
        return Err(WorkflowError::Message(format!(
            "role output covers {} frames, expected {verified_frame_count}",
            output.frame_count
        )));
    }

    artifacts.verify(&transcript_ref).await?;
    run_store
        .update_attempt(
            &lease,
            AttemptOutcome::Succeeded {
                provider_job_id: None,
                output_artifacts: vec![transcript_ref.clone()],
            },
        )
        .await?;
    run_store
        .settle_spend(
            &reservation_id,
            SpendSettlement::Settled {
                actual_minor: MinorUnits::new(0),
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
