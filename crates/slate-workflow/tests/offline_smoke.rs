//! Offline smoke tests over in-memory fakes: zero network, zero credentials.

use slate_domain::*;
use slate_ports::*;
use slate_workflow::*;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

// --- deterministic fake hashing (test-only, never in slate-domain) ---
fn fake_hash(bytes: &[u8]) -> ContentHash {
    let mut out = String::new();
    let mut seed: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        seed ^= u64::from(b);
        seed = seed.wrapping_mul(0x0000_0100_0000_01b3);
    }
    let mut state = seed;
    while out.len() < 64 {
        // xorshift64*
        state ^= state >> 12;
        state ^= state << 25;
        state ^= state >> 27;
        let v = state.wrapping_mul(0x2545_f491_4f6c_dd1d);
        out.push_str(&format!("{v:016x}"));
    }
    ContentHash::new(out[..64].to_string()).unwrap()
}

// --- in-memory RunStore fake ---
#[derive(Default)]
struct FakeRunStore {
    runs: Mutex<HashMap<String, RunRecord>>,
    checkpoints: Mutex<HashMap<(String, String, String), Checkpoint>>,
    claims: Mutex<HashMap<String, DispatchLease>>,
    completed: Mutex<HashMap<String, (AttemptId, Vec<ArtifactRef>)>>,
    attempts: Mutex<HashMap<String, AttemptRecord>>,
    reservations: Mutex<HashMap<String, SpendReservation>>,
    fail_next_settle: Mutex<bool>,
}

fn claim_err(key: &RequestKey, why: &str) -> RunStoreError {
    RunStoreError::ClaimConflict {
        request_key: key.clone(),
        reason: why.to_string(),
    }
}

#[allow(async_fn_in_trait)]
impl RunStore for FakeRunStore {
    async fn create_run(&self, run: NewRun) -> Result<RunRecord, RunStoreError> {
        let mut runs = self.runs.lock().unwrap();
        if runs.contains_key(run.run_id.as_str()) {
            return Err(RunStoreError::Conflict {
                expected: Revision::new(0),
                actual: Revision::new(0),
            });
        }
        let record = RunRecord::new(
            run.run_id.clone(),
            run.project_id.clone(),
            run.short_id.clone(),
            run.short_revision,
            run.pinned_directory_revision,
            Revision::new(0),
            StageStatus::Pending,
            RunLifecycle::Active,
            run.pinned_skill_refs.clone(),
            run.policy_ref.clone(),
        );
        runs.insert(run.run_id.as_str().to_string(), record.clone());
        Ok(record)
    }
    async fn load_run(&self, run_id: &RunId) -> Result<RunRecord, RunStoreError> {
        self.runs
            .lock()
            .unwrap()
            .get(run_id.as_str())
            .cloned()
            .ok_or_else(|| RunStoreError::NotFound {
                run_id: run_id.clone(),
            })
    }
    async fn transition_run_lifecycle(
        &self,
        run_id: &RunId,
        expected_rev: Revision,
        new_lifecycle: RunLifecycle,
    ) -> Result<RunRecord, RunStoreError> {
        let mut runs = self.runs.lock().unwrap();
        let cur = runs
            .get(run_id.as_str())
            .cloned()
            .ok_or_else(|| RunStoreError::NotFound {
                run_id: run_id.clone(),
            })?;
        if cur.revision() != expected_rev {
            return Err(RunStoreError::Conflict {
                expected: expected_rev,
                actual: cur.revision(),
            });
        }
        let next = RunRecord::new(
            cur.run_id().clone(),
            cur.project_id().clone(),
            cur.short_id().clone(),
            cur.short_revision(),
            cur.pinned_directory_revision(),
            cur.revision().next().expect("revision overflow"),
            cur.status(),
            new_lifecycle,
            cur.pinned_skill_refs().to_vec(),
            cur.policy_ref().to_string(),
        );
        runs.insert(run_id.as_str().to_string(), next.clone());
        Ok(next)
    }
    async fn commit_checkpoint(
        &self,
        commit: CheckpointCommit,
    ) -> Result<CommittedCheckpoint, RunStoreError> {
        let mut runs = self.runs.lock().unwrap();
        let cur =
            runs.get(commit.run_id.as_str())
                .cloned()
                .ok_or_else(|| RunStoreError::NotFound {
                    run_id: commit.run_id.clone(),
                })?;
        if !cur.lifecycle().is_dispatchable() {
            return Err(RunStoreError::RunNotDispatchable {
                run_id: commit.run_id.clone(),
                state: cur.lifecycle(),
            });
        }
        if cur.revision() != commit.expected_revision {
            return Err(RunStoreError::Conflict {
                expected: commit.expected_revision,
                actual: cur.revision(),
            });
        }
        let next_rev = cur.revision().next().expect("revision overflow");
        runs.insert(
            commit.run_id.as_str().to_string(),
            RunRecord::new(
                cur.run_id().clone(),
                cur.project_id().clone(),
                cur.short_id().clone(),
                cur.short_revision(),
                cur.pinned_directory_revision(),
                next_rev,
                commit.checkpoint.status,
                cur.lifecycle(),
                cur.pinned_skill_refs().to_vec(),
                cur.policy_ref().to_string(),
            ),
        );
        drop(runs);
        let cp = commit.checkpoint.clone();
        self.checkpoints.lock().unwrap().insert(
            (
                cp.run_id.as_str().to_string(),
                cp.stage.as_str().to_string(),
                cp.subject.as_str().to_string(),
            ),
            cp.clone(),
        );
        Ok(CommittedCheckpoint {
            run_id: commit.run_id.clone(),
            stage: cp.stage.clone(),
            subject: cp.subject.clone(),
            new_revision: next_rev,
        })
    }
    async fn load_checkpoint(
        &self,
        run_id: &RunId,
        stage: &StageId,
        subject: &SubjectKey,
    ) -> Result<Option<Checkpoint>, RunStoreError> {
        Ok(self
            .checkpoints
            .lock()
            .unwrap()
            .get(&(
                run_id.as_str().to_string(),
                stage.as_str().to_string(),
                subject.as_str().to_string(),
            ))
            .cloned())
    }
    async fn try_claim_dispatch(
        &self,
        ownership: &RequestOwnership,
        key: &RequestKey,
        attempt_id: AttemptId,
        owner: WorkerId,
        lease_ttl_secs: u64,
    ) -> Result<DispatchClaim, RunStoreError> {
        let record = self.load_run(&ownership.run_id).await?;
        if !record.lifecycle().is_dispatchable() {
            return Err(RunStoreError::RunNotDispatchable {
                run_id: ownership.run_id.clone(),
                state: record.lifecycle(),
            });
        }
        if let Some((done, outs)) = self.completed.lock().unwrap().get(key.as_str()).cloned() {
            return Ok(DispatchClaim::AlreadyCompleted {
                attempt_id: done,
                output_artifacts: outs,
            });
        }
        let mut claims = self.claims.lock().unwrap();
        if let Some(active) = claims.get(key.as_str()) {
            if active.ownership != *ownership {
                return Err(RunStoreError::KeyOwnershipMismatch {
                    request_key: key.clone(),
                    existing: active.ownership.clone(),
                    presented: ownership.clone(),
                });
            }
            return Ok(DispatchClaim::AlreadyInFlight {
                active_attempt: active.attempt_id.clone(),
                lease_expires_at: active.lease_expires_at,
            });
        }
        let lease = DispatchLease {
            request_key: key.clone(),
            ownership: ownership.clone(),
            attempt_id,
            lease_token: LeaseToken::new(1),
            owner,
            lease_expires_at: 4_000_000_000 + lease_ttl_secs,
            phase: ClaimPhase::Preparing,
        };
        claims.insert(key.as_str().to_string(), lease.clone());
        Ok(DispatchClaim::Acquired(lease))
    }
    async fn record_attempt(
        &self,
        lease: &DispatchLease,
        attempt: AttemptRecord,
    ) -> Result<AttemptRecord, RunStoreError> {
        let claims = self.claims.lock().unwrap();
        match claims.get(lease.request_key.as_str()) {
            Some(a) if a.attempt_id == lease.attempt_id && a.lease_token == lease.lease_token => {}
            _ => return Err(claim_err(&lease.request_key, "stale lease")),
        }
        drop(claims);
        self.attempts
            .lock()
            .unwrap()
            .insert(attempt.attempt_id.as_str().to_string(), attempt.clone());
        Ok(attempt)
    }
    async fn mark_dispatched(&self, lease: &DispatchLease) -> Result<(), RunStoreError> {
        let mut claims = self.claims.lock().unwrap();
        let active = claims
            .get_mut(lease.request_key.as_str())
            .ok_or_else(|| claim_err(&lease.request_key, "no claim"))?;
        if active.attempt_id != lease.attempt_id || active.lease_token != lease.lease_token {
            return Err(claim_err(&lease.request_key, "stale lease"));
        }
        if active.phase != ClaimPhase::Preparing {
            return Err(claim_err(&lease.request_key, "not preparing"));
        }
        let reserved = self.reservations.lock().unwrap().values().any(|r| {
            r.attempt_id == lease.attempt_id && matches!(r.state, ReservationState::Reserved)
        });
        if !reserved {
            return Err(claim_err(&lease.request_key, "no reserved spend"));
        }
        active.phase = ClaimPhase::Dispatched;
        drop(claims);
        if let Some(att) = self
            .attempts
            .lock()
            .unwrap()
            .get_mut(lease.attempt_id.as_str())
        {
            att.state = AttemptState::Dispatched;
        }
        Ok(())
    }
    async fn release_undispatched_claim(&self, lease: &DispatchLease) -> Result<(), RunStoreError> {
        let mut claims = self.claims.lock().unwrap();
        match claims.get(lease.request_key.as_str()) {
            Some(a) if a.phase == ClaimPhase::Preparing && a.lease_token == lease.lease_token => {}
            _ => return Err(claim_err(&lease.request_key, "cannot release")),
        }
        claims.remove(lease.request_key.as_str());
        Ok(())
    }
    async fn update_attempt(
        &self,
        lease: &DispatchLease,
        outcome: AttemptOutcome,
    ) -> Result<AttemptRecord, RunStoreError> {
        let claims = self.claims.lock().unwrap();
        match claims.get(lease.request_key.as_str()) {
            Some(a)
                if a.attempt_id == lease.attempt_id
                    && a.lease_token == lease.lease_token
                    && a.phase == ClaimPhase::Dispatched => {}
            _ => return Err(claim_err(&lease.request_key, "stale or undispatched lease")),
        }
        drop(claims);
        let mut attempts = self.attempts.lock().unwrap();
        let att = attempts.get_mut(lease.attempt_id.as_str()).ok_or_else(|| {
            RunStoreError::StorageFailed {
                reason: "no attempt".into(),
            }
        })?;
        if att.state != AttemptState::Dispatched {
            return Err(claim_err(
                &lease.request_key,
                "attempt not in dispatched state",
            ));
        }
        match &outcome {
            AttemptOutcome::Succeeded {
                output_artifacts, ..
            } => {
                att.state = AttemptState::Succeeded;
                att.output_artifacts = output_artifacts.clone();
            }
            AttemptOutcome::Failed { .. } => att.state = AttemptState::Failed,
            AttemptOutcome::UnknownOutcome { .. } => att.state = AttemptState::UnknownOutcome,
        }
        let updated = att.clone();
        drop(attempts);
        match &outcome {
            AttemptOutcome::Succeeded {
                output_artifacts, ..
            } => {
                self.claims
                    .lock()
                    .unwrap()
                    .remove(lease.request_key.as_str());
                self.completed.lock().unwrap().insert(
                    lease.request_key.as_str().to_string(),
                    (lease.attempt_id.clone(), output_artifacts.clone()),
                );
            }
            AttemptOutcome::Failed { .. } => {
                self.claims
                    .lock()
                    .unwrap()
                    .remove(lease.request_key.as_str());
            }
            AttemptOutcome::UnknownOutcome { .. } => {}
        }
        Ok(updated)
    }
    async fn reconcile_unknown_attempt(
        &self,
        _key: &RequestKey,
        _attempt_id: &AttemptId,
        _resolution: ReconciliationResolution,
    ) -> Result<ReconciliationRecord, RunStoreError> {
        Err(RunStoreError::StorageFailed {
            reason: "fake: not used in smoke".into(),
        })
    }
    async fn list_attempts(
        &self,
        run_id: &RunId,
        request_key: &RequestKey,
    ) -> Result<Vec<AttemptRecord>, RunStoreError> {
        Ok(self
            .attempts
            .lock()
            .unwrap()
            .values()
            .filter(|a| &a.run_id == run_id && &a.request_key == request_key)
            .cloned()
            .collect())
    }
    async fn reserve_spend(
        &self,
        lease: &DispatchLease,
        reservation: NewSpendReservation,
    ) -> Result<SpendReservation, RunStoreError> {
        let claims = self.claims.lock().unwrap();
        match claims.get(lease.request_key.as_str()) {
            Some(a)
                if a.attempt_id == lease.attempt_id
                    && a.lease_token == lease.lease_token
                    && a.phase == ClaimPhase::Preparing => {}
            _ => return Err(claim_err(&lease.request_key, "stale lease")),
        }
        drop(claims);
        let stored = SpendReservation {
            reservation_id: reservation.reservation_id.clone(),
            request_key: lease.request_key.clone(),
            attempt_id: lease.attempt_id.clone(),
            run_id: lease.ownership.run_id.clone(),
            stage: lease.ownership.stage.clone(),
            subject: lease.ownership.subject.clone(),
            max_cost: CostEstimate {
                amount_minor: reservation.amount_minor,
                currency: reservation.currency,
            },
            state: ReservationState::Reserved,
        };
        self.reservations
            .lock()
            .unwrap()
            .insert(reservation.reservation_id, stored.clone());
        Ok(stored)
    }
    async fn settle_spend(
        &self,
        reservation_id: &str,
        settlement: SpendSettlement,
    ) -> Result<SpendReservation, RunStoreError> {
        let should_fail = {
            let mut flag = self.fail_next_settle.lock().unwrap();
            let value = *flag;
            *flag = false;
            value
        };
        if should_fail {
            return Err(RunStoreError::StorageFailed {
                reason: "injected settle failure".into(),
            });
        }
        let mut map = self.reservations.lock().unwrap();
        let res = map
            .get_mut(reservation_id)
            .ok_or_else(|| RunStoreError::StorageFailed {
                reason: "unknown reservation".into(),
            })?;
        res.state = match settlement {
            SpendSettlement::Settled { actual_minor } => ReservationState::Settled { actual_minor },
            SpendSettlement::Released => ReservationState::Released,
            SpendSettlement::RetainUnknownOutcome => ReservationState::UnknownOutcomeRetained,
        };
        Ok(res.clone())
    }
    async fn load_reservation(
        &self,
        attempt_id: &AttemptId,
    ) -> Result<Option<SpendReservation>, RunStoreError> {
        Ok(self
            .reservations
            .lock()
            .unwrap()
            .values()
            .find(|r| r.attempt_id == *attempt_id)
            .cloned())
    }
}

// --- in-memory ArtifactStore fake ---
#[derive(Default)]
struct FakeArtifactStore {
    blobs: Mutex<HashMap<String, Vec<u8>>>,
    grants: Mutex<HashMap<(String, String), ArtifactGrant>>,
}

#[allow(async_fn_in_trait)]
impl ArtifactStore for FakeArtifactStore {
    async fn put(&self, put: PutArtifact) -> Result<ArtifactRef, ArtifactStoreError> {
        let hash = fake_hash(&put.content);
        self.blobs
            .lock()
            .unwrap()
            .insert(hash.as_str().to_string(), put.content.clone());
        self.grants.lock().unwrap().insert(
            (
                put.grant.project_id.as_str().to_string(),
                hash.as_str().to_string(),
            ),
            ArtifactGrant {
                project_id: put.grant.project_id.clone(),
                hash: hash.clone(),
                run_id: put.grant.run_id.clone(),
                producing_stage: put.grant.producing_stage.clone(),
            },
        );
        Ok(ArtifactRef {
            hash,
            size_bytes: put.content.len() as u64,
            media_type: put.media_type,
            producing_stage: put.grant.producing_stage,
        })
    }
    async fn verify(&self, artifact: &ArtifactRef) -> Result<VerifiedArtifact, ArtifactStoreError> {
        let blobs = self.blobs.lock().unwrap();
        let bytes =
            blobs
                .get(artifact.hash.as_str())
                .ok_or_else(|| ArtifactStoreError::NotFound {
                    hash: artifact.hash.clone(),
                })?;
        if fake_hash(bytes) != artifact.hash {
            return Err(ArtifactStoreError::HashMismatch {
                expected: artifact.hash.clone(),
                actual: fake_hash(bytes),
            });
        }
        Ok(VerifiedArtifact {
            artifact_ref: artifact.clone(),
            size_bytes: bytes.len() as u64,
        })
    }
    async fn read(
        &self,
        artifact: &ArtifactRef,
        auth: &ReadAuthorization,
    ) -> Result<Vec<u8>, ArtifactStoreError> {
        self.grant(artifact, auth).await?;
        self.verify(artifact).await?;
        Ok(self.blobs.lock().unwrap()[artifact.hash.as_str()].clone())
    }
    async fn grant(
        &self,
        artifact: &ArtifactRef,
        auth: &ReadAuthorization,
    ) -> Result<ArtifactGrant, ArtifactStoreError> {
        self.grants
            .lock()
            .unwrap()
            .get(&(
                auth.project_id.as_str().to_string(),
                artifact.hash.as_str().to_string(),
            ))
            .cloned()
            .ok_or_else(|| ArtifactStoreError::Unauthorized {
                hash: artifact.hash.clone(),
            })
    }
}

// --- recorded RoleRunner fake sharing the fake run store ---
struct FakeRoleRunner {
    store: Arc<FakeRunStore>,
    artifacts: Arc<FakeArtifactStore>,
    calls: Arc<Mutex<Vec<RequestKey>>>,
    cost_minor: u64,
    frame_count: u32,
    fail_kind: Option<String>,
    output_override: Option<SmokeOutput>,
}

#[allow(async_fn_in_trait)]
impl RoleRunner<SmokeOutput> for FakeRoleRunner {
    async fn run_role(
        &self,
        request: RoleRequest,
    ) -> Result<RoleOutcome<SmokeOutput>, RoleRunnerError> {
        validate_scoped_request_with_store(&*self.store, &*self.artifacts, &request).await?;
        if let Some(kind) = &self.fail_kind {
            return Err(match kind.as_str() {
                "cancelled" => RoleRunnerError::Cancelled,
                "denied" => RoleRunnerError::Denied {
                    tool: Some("publish".to_string()),
                    reason: "denied".to_string(),
                },
                _ => RoleRunnerError::ProviderUnavailable {
                    retryable: false,
                    reason: "unavailable".to_string(),
                },
            });
        }
        if !request.allowed_tools.tools.is_empty() {
            return Err(RoleRunnerError::Denied {
                tool: request.allowed_tools.tools.first().cloned(),
                reason: "offline fake allows no tools".into(),
            });
        }
        self.calls.lock().unwrap().push(request.request_key.clone());
        let transcript_ref = ArtifactRef {
            hash: fake_hash(b"offline-smoke-transcript"),
            size_bytes: 24,
            media_type: "application/json".to_string(),
            producing_stage: StageId::new("smoke-outline".to_string()).unwrap(),
        };
        Ok(RoleOutcome::Validated {
            output: self.output_override.clone().unwrap_or(SmokeOutput {
                title: "The Last Drop".to_string(),
                ordered_beat_ids: vec!["beat-1".into(), "beat-2".into(), "beat-3".into()],
                frame_count: self.frame_count,
            }),
            usage: RoleUsage {
                input_tokens: 0,
                output_tokens: 0,
                cost: CostEstimate {
                    amount_minor: MinorUnits::new(self.cost_minor),
                    currency: "USD".into(),
                },
                provider_job_id: None,
                model_used: "offline-recorded".into(),
            },
            transcript_ref,
        })
    }
}

fn smoke_request() -> (SmokeRequest, PinnedSkillRef) {
    let skill = PinnedSkillRef {
        skill_id: "slate.creative-director".to_string(),
        version: "1.0.0".to_string(),
        content_hash: fake_hash(b"creative-director-1.0.0"),
    };
    (
        SmokeRequest {
            run_id: RunId::new("run-smoke-1".to_string()).unwrap(),
            project_id: ProjectId::new("proj-smoke".to_string()).unwrap(),
            short_id: ShortId::new("short-smoke".to_string()).unwrap(),
            skill: skill.clone(),
            premise: b"The Last Drop: a blue bead lands in a basin and a flower opens.".to_vec(),
        },
        skill,
    )
}

#[tokio::test]
async fn offline_smoke_succeeds_with_fakes_and_zero_paid_calls() {
    let store = Arc::new(FakeRunStore::default());
    let artifacts = Arc::new(FakeArtifactStore::default());
    // The fake runner needs the transcript blob to exist for verify(), and
    // granted to this project/run for the workflow's transcript check.
    let transcript_hash = fake_hash(b"offline-smoke-transcript");
    artifacts.blobs.lock().unwrap().insert(
        transcript_hash.as_str().to_string(),
        b"offline-smoke-transcript".to_vec(),
    );
    artifacts.grants.lock().unwrap().insert(
        (
            "proj-smoke".to_string(),
            transcript_hash.as_str().to_string(),
        ),
        ArtifactGrant {
            project_id: ProjectId::new("proj-smoke".to_string()).unwrap(),
            hash: transcript_hash.clone(),
            run_id: Some(RunId::new("run-smoke-1".to_string()).unwrap()),
            producing_stage: StageId::new("smoke-outline".to_string()).unwrap(),
        },
    );
    let calls = Arc::new(Mutex::new(Vec::new()));
    let roles = FakeRoleRunner {
        store: store.clone(),
        artifacts: artifacts.clone(),
        calls: calls.clone(),
        cost_minor: 0,
        frame_count: 360,
        fail_kind: None,
        output_override: None,
    };
    let (request, _skill) = smoke_request();

    let summary = run_offline_smoke(&*store, &*artifacts, &roles, &request)
        .await
        .unwrap();
    assert_eq!(summary.verified_frame_count, 360);
    assert_eq!(summary.mode, "offline");
    assert_eq!(summary.paid_calls, 0);
    assert_eq!(summary.artifact_hash, transcript_hash);
    assert_eq!(calls.lock().unwrap().len(), 1);

    let cp = store
        .load_checkpoint(
            &request.run_id,
            &StageId::new("smoke-outline".to_string()).unwrap(),
            &smoke_subject(&fake_hash(
                b"The Last Drop: a blue bead lands in a basin and a flower opens.",
            ))
            .unwrap(),
        )
        .await
        .unwrap();
    assert!(cp.is_some_and(|c| c.status == StageStatus::Succeeded));
}

#[test]
fn reference_timeline_is_360_frames_at_24fps() {
    let beats = reference_timeline().unwrap();
    assert_eq!(beats.iter().map(|b| b.range.len()).sum::<u32>(), 360);
    assert_eq!(beats.len(), 3);
}

fn seeded_artifacts() -> Arc<FakeArtifactStore> {
    let artifacts = Arc::new(FakeArtifactStore::default());
    let transcript_hash = fake_hash(b"offline-smoke-transcript");
    artifacts.blobs.lock().unwrap().insert(
        transcript_hash.as_str().to_string(),
        b"offline-smoke-transcript".to_vec(),
    );
    artifacts.grants.lock().unwrap().insert(
        (
            "proj-smoke".to_string(),
            transcript_hash.as_str().to_string(),
        ),
        ArtifactGrant {
            project_id: ProjectId::new("proj-smoke".to_string()).unwrap(),
            hash: transcript_hash,
            run_id: Some(RunId::new("run-smoke-1".to_string()).unwrap()),
            producing_stage: StageId::new("smoke-outline".to_string()).unwrap(),
        },
    );
    artifacts
}

#[tokio::test]
async fn already_completed_recovers_missing_checkpoint_and_rejects_mismatched_reuse() {
    let store = Arc::new(FakeRunStore::default());
    let artifacts = seeded_artifacts();
    let calls = Arc::new(Mutex::new(Vec::new()));
    let roles = FakeRoleRunner {
        store: store.clone(),
        artifacts: artifacts.clone(),
        calls: calls.clone(),
        cost_minor: 0,
        frame_count: 360,
        fail_kind: None,
        output_override: None,
    };
    let (request, _skill) = smoke_request();
    run_offline_smoke(&*store, &*artifacts, &roles, &request)
        .await
        .unwrap();

    // Simulate a crash after attempt success but before checkpoint commit.
    store.checkpoints.lock().unwrap().clear();

    // Same identity: checkpoint is recovered, no second role call.
    let summary = run_offline_smoke(&*store, &*artifacts, &roles, &request)
        .await
        .unwrap();
    assert_eq!(summary.paid_calls, 0);
    assert_eq!(calls.lock().unwrap().len(), 1);
    let cp = store
        .load_checkpoint(
            &request.run_id,
            &StageId::new("smoke-outline".to_string()).unwrap(),
            &smoke_subject(&fake_hash(
                b"The Last Drop: a blue bead lands in a basin and a flower opens.",
            ))
            .unwrap(),
        )
        .await
        .unwrap();
    assert!(cp.is_some_and(|c| c.status == StageStatus::Succeeded));

    // Same run_id, different project: reuse must fail before any grant.
    let mut mismatched = smoke_request().0;
    mismatched.project_id = ProjectId::new("proj-other".to_string()).unwrap();
    let err = run_offline_smoke(&*store, &*artifacts, &roles, &mismatched)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("does not match"), "got: {err}");
}

#[tokio::test]
async fn paid_usage_settles_actual_cost_before_offline_policy_error() {
    let store = Arc::new(FakeRunStore::default());
    let artifacts = seeded_artifacts();
    let calls = Arc::new(Mutex::new(Vec::new()));
    let roles = FakeRoleRunner {
        store: store.clone(),
        artifacts: artifacts.clone(),
        calls,
        cost_minor: 7,
        frame_count: 360,
        fail_kind: None,
        output_override: None,
    };
    let (request, _skill) = smoke_request();
    let err = run_offline_smoke(&*store, &*artifacts, &roles, &request)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("zero paid calls"), "got: {err}");
    assert!(
        err.to_string().contains("OFFLINE_PAID_CALL_FORBIDDEN"),
        "got: {err}"
    );
    // Paid attempt is Failed (never Succeeded) and actual cost settled.
    let attempts = store.attempts.lock().unwrap();
    assert!(attempts.values().any(|a| a.state == AttemptState::Failed));
    assert!(!attempts
        .values()
        .any(|a| a.state == AttemptState::Succeeded));
    drop(attempts);
    let reservations = store.reservations.lock().unwrap();
    assert!(reservations.values().any(|r| r.state
        == ReservationState::Settled {
            actual_minor: MinorUnits::new(7)
        }));
}

#[tokio::test]
async fn foreign_project_artifact_ref_is_rejected_with_authoritative_store() {
    let store = Arc::new(FakeRunStore::default());
    let artifacts = Arc::new(FakeArtifactStore::default());
    let (request, skill) = smoke_request();
    // Run belongs to request.project_id; the artifact is granted to another.
    store
        .create_run(NewRun {
            run_id: request.run_id.clone(),
            project_id: request.project_id.clone(),
            short_id: request.short_id.clone(),
            short_revision: Revision::new(1),
            pinned_directory_revision: Revision::new(1),
            pinned_skill_refs: vec![skill.clone()],
            policy_ref: "slate.run-policy/offline-v1".to_string(),
        })
        .await
        .unwrap();
    let foreign_ref = artifacts
        .put(PutArtifact {
            content: b"foreign premise".to_vec(),
            media_type: "text/plain".to_string(),
            grant: NewArtifactGrant {
                project_id: ProjectId::new("proj-foreign".to_string()).unwrap(),
                run_id: None,
                producing_stage: StageId::new("smoke-outline".to_string()).unwrap(),
            },
        })
        .await
        .unwrap();
    let role_request = RoleRequest {
        request_key: smoke_request_key(&request.run_id).unwrap(),
        run_id: request.run_id.clone(),
        stage: StageId::new("smoke-outline".to_string()).unwrap(),
        subject: smoke_subject(&fake_hash(
            b"The Last Drop: a blue bead lands in a basin and a flower opens.",
        ))
        .unwrap(),
        input_revision: Revision::new(1),
        role: RoleKind::Director,
        skill: skill.clone(),
        context: ScopedContext {
            project_id: request.project_id.clone(),
            short_id: request.short_id.clone(),
            // Caller claims the foreign ref is allowed; authority must say no.
            allowed_refs: vec![foreign_ref.clone()],
            allowed_skill_refs: vec![skill.clone()],
            premise: "x".to_string(),
            audience: "y".to_string(),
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
            project_id: request.project_id.clone(),
            brief_ref: foreign_ref,
            direction_refs: vec![],
        }),
        cancellation: CancellationToken::new(),
    };
    let err = validate_scoped_request_with_store(&*store, &*artifacts, &role_request)
        .await
        .unwrap_err();
    assert!(
        matches!(err, RoleRunnerError::UnauthorizedContext { .. }),
        "got: {err:?}"
    );
}

fn roles_with(
    store: &Arc<FakeRunStore>,
    artifacts: &Arc<FakeArtifactStore>,
    calls: &Arc<Mutex<Vec<RequestKey>>>,
    cost_minor: u64,
    frame_count: u32,
    fail_kind: Option<&str>,
) -> FakeRoleRunner {
    FakeRoleRunner {
        store: store.clone(),
        artifacts: artifacts.clone(),
        calls: calls.clone(),
        cost_minor,
        frame_count,
        fail_kind: fail_kind.map(str::to_string),
        output_override: None,
    }
}

#[tokio::test]
async fn unpinned_skill_rejected_even_when_caller_allows_it() {
    let store = Arc::new(FakeRunStore::default());
    let artifacts = Arc::new(FakeArtifactStore::default());
    let (request, pinned_skill) = smoke_request();
    store
        .create_run(NewRun {
            run_id: request.run_id.clone(),
            project_id: request.project_id.clone(),
            short_id: request.short_id.clone(),
            short_revision: Revision::new(1),
            pinned_directory_revision: Revision::new(1),
            pinned_skill_refs: vec![pinned_skill],
            policy_ref: "slate.run-policy/offline-v1".to_string(),
        })
        .await
        .unwrap();
    let premise_ref = artifacts
        .put(PutArtifact {
            content: request.premise.clone(),
            media_type: "text/plain".to_string(),
            grant: NewArtifactGrant {
                project_id: request.project_id.clone(),
                run_id: Some(request.run_id.clone()),
                producing_stage: StageId::new("smoke-outline".to_string()).unwrap(),
            },
        })
        .await
        .unwrap();
    let evil_skill = PinnedSkillRef {
        skill_id: "evil.skill".to_string(),
        version: "9.9.9".to_string(),
        content_hash: fake_hash(b"evil-skill"),
    };
    let role_request = RoleRequest {
        request_key: smoke_request_key(&request.run_id).unwrap(),
        run_id: request.run_id.clone(),
        stage: StageId::new("smoke-outline".to_string()).unwrap(),
        subject: SubjectKey::new("smoke".to_string()).unwrap(),
        input_revision: Revision::new(1),
        role: RoleKind::Director,
        skill: evil_skill.clone(),
        context: ScopedContext {
            project_id: request.project_id.clone(),
            short_id: request.short_id.clone(),
            allowed_refs: vec![premise_ref.clone()],
            allowed_skill_refs: vec![evil_skill],
            premise: "x".to_string(),
            audience: "y".to_string(),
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
            project_id: request.project_id.clone(),
            brief_ref: premise_ref,
            direction_refs: vec![],
        }),
        cancellation: CancellationToken::new(),
    };
    let err = validate_scoped_request_with_store(&*store, &*artifacts, &role_request)
        .await
        .unwrap_err();
    assert!(
        matches!(err, RoleRunnerError::UnauthorizedContext { .. }),
        "got: {err:?}"
    );
}

#[tokio::test]
async fn paid_retry_does_not_return_already_completed() {
    let store = Arc::new(FakeRunStore::default());
    let artifacts = seeded_artifacts();
    let calls = Arc::new(Mutex::new(Vec::new()));
    let (request, _skill) = smoke_request();
    let paid = roles_with(&store, &artifacts, &calls, 7, 360, None);
    assert!(run_offline_smoke(&*store, &*artifacts, &paid, &request)
        .await
        .is_err());
    assert_eq!(calls.lock().unwrap().len(), 1);
    // Retry with zero-cost runner must dispatch again, not AlreadyCompleted.
    let free = roles_with(&store, &artifacts, &calls, 0, 360, None);
    let summary = run_offline_smoke(&*store, &*artifacts, &free, &request)
        .await
        .unwrap();
    assert_eq!(summary.paid_calls, 0);
    assert_eq!(calls.lock().unwrap().len(), 2, "retry must re-dispatch");
    let attempts = store.attempts.lock().unwrap();
    assert!(attempts.values().any(|a| a.state == AttemptState::Failed));
    assert!(attempts
        .values()
        .any(|a| a.state == AttemptState::Succeeded));
}

#[tokio::test]
async fn corrupted_blob_detected_on_already_completed_retry() {
    let store = Arc::new(FakeRunStore::default());
    let artifacts = seeded_artifacts();
    let calls = Arc::new(Mutex::new(Vec::new()));
    let roles = roles_with(&store, &artifacts, &calls, 0, 360, None);
    let (request, _skill) = smoke_request();
    run_offline_smoke(&*store, &*artifacts, &roles, &request)
        .await
        .unwrap();
    // Corrupt the transcript blob; checkpoint still exists.
    let hash = fake_hash(b"offline-smoke-transcript");
    artifacts
        .blobs
        .lock()
        .unwrap()
        .insert(hash.as_str().to_string(), b"tampered!!".to_vec());
    let err = run_offline_smoke(&*store, &*artifacts, &roles, &request)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("hash mismatch"), "got: {err}");
}

#[tokio::test]
async fn premise_change_gets_distinct_dispatch() {
    let store = Arc::new(FakeRunStore::default());
    let artifacts = seeded_artifacts();
    let calls = Arc::new(Mutex::new(Vec::new()));
    let roles = roles_with(&store, &artifacts, &calls, 0, 360, None);
    let (mut request, _skill) = smoke_request();
    run_offline_smoke(&*store, &*artifacts, &roles, &request)
        .await
        .unwrap();
    request.premise = b"A completely different premise about a red kite.".to_vec();
    run_offline_smoke(&*store, &*artifacts, &roles, &request)
        .await
        .unwrap();
    assert_eq!(
        calls.lock().unwrap().len(),
        2,
        "changed premise must not reuse prior completed claim"
    );
}

#[tokio::test]
async fn invalid_output_and_role_errors_do_not_strand_claim() {
    for (frame_count, fail_kind, expect_state) in [
        (10u32, None, AttemptState::Failed),
        (360, Some("denied"), AttemptState::Failed),
        (360, Some("cancelled"), AttemptState::UnknownOutcome),
    ] {
        let store = Arc::new(FakeRunStore::default());
        let artifacts = seeded_artifacts();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let roles = roles_with(&store, &artifacts, &calls, 0, frame_count, fail_kind);
        let (request, _skill) = smoke_request();
        assert!(run_offline_smoke(&*store, &*artifacts, &roles, &request)
            .await
            .is_err());
        let attempts = store.attempts.lock().unwrap();
        assert!(
            attempts.values().any(|a| a.state == expect_state),
            "fail={fail_kind:?} frame={frame_count}: {:?}",
            attempts.values().map(|a| a.state).collect::<Vec<_>>()
        );
        drop(attempts);
        let reservations = store.reservations.lock().unwrap();
        let terminal_or_retained = reservations.values().all(|r| {
            matches!(
                r.state,
                ReservationState::Settled { .. }
                    | ReservationState::Released
                    | ReservationState::UnknownOutcomeRetained
            )
        });
        assert!(
            terminal_or_retained,
            "reservation stranded: {reservations:?}"
        );
    }
}

#[tokio::test]
async fn premise_change_attempt_and_reservation_ids_do_not_collide() {
    let store = Arc::new(FakeRunStore::default());
    let artifacts = seeded_artifacts();
    let calls = Arc::new(Mutex::new(Vec::new()));
    let roles = roles_with(&store, &artifacts, &calls, 0, 360, None);
    let (mut request, _skill) = smoke_request();
    run_offline_smoke(&*store, &*artifacts, &roles, &request)
        .await
        .unwrap();
    request.premise = b"Premise B: a red kite over a dry basin.".to_vec();
    run_offline_smoke(&*store, &*artifacts, &roles, &request)
        .await
        .unwrap();
    assert_eq!(calls.lock().unwrap().len(), 2);
    // Premise-bound ids: both attempts and both reservations survive as
    // distinct records (the old run-scoped ids overwrote each other).
    let attempts = store.attempts.lock().unwrap();
    assert_eq!(attempts.len(), 2, "attempts collided: {attempts:?}");
    let attempt_ids: Vec<String> = attempts.keys().cloned().collect();
    drop(attempts);
    let reservations = store.reservations.lock().unwrap();
    assert_eq!(
        reservations.len(),
        2,
        "reservations collided: {reservations:?}"
    );
    for reservation in reservations.values() {
        assert!(attempt_ids.contains(&reservation.attempt_id.as_str().to_string()));
    }
}

#[tokio::test]
async fn cross_project_transcript_fails_before_succeeded_is_recorded() {
    let store = Arc::new(FakeRunStore::default());
    // Transcript blob exists but is granted to no one for this project/run.
    let artifacts = Arc::new(FakeArtifactStore::default());
    let transcript_hash = fake_hash(b"offline-smoke-transcript");
    artifacts.blobs.lock().unwrap().insert(
        transcript_hash.as_str().to_string(),
        b"offline-smoke-transcript".to_vec(),
    );
    artifacts.grants.lock().unwrap().insert(
        (
            "proj-foreign".to_string(),
            transcript_hash.as_str().to_string(),
        ),
        ArtifactGrant {
            project_id: ProjectId::new("proj-foreign".to_string()).unwrap(),
            hash: transcript_hash,
            run_id: Some(RunId::new("run-foreign".to_string()).unwrap()),
            producing_stage: StageId::new("smoke-outline".to_string()).unwrap(),
        },
    );
    let calls = Arc::new(Mutex::new(Vec::new()));
    let roles = roles_with(&store, &artifacts, &calls, 0, 360, None);
    let (request, _skill) = smoke_request();
    let err = run_offline_smoke(&*store, &*artifacts, &roles, &request)
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("unauthorized") || err.to_string().contains("not granted"),
        "got: {err}"
    );
    assert_eq!(calls.lock().unwrap().len(), 1);
    let (any_succeeded, any_failed) = {
        let attempts = store.attempts.lock().unwrap();
        (
            attempts
                .values()
                .any(|a| a.state == AttemptState::Succeeded),
            attempts.values().any(|a| a.state == AttemptState::Failed),
        )
    };
    assert!(!any_succeeded, "Succeeded must not be recorded");
    assert!(any_failed);
    assert!(
        store.completed.lock().unwrap().is_empty(),
        "request must not be completed"
    );
    let cp = store
        .load_checkpoint(
            &request.run_id,
            &StageId::new("smoke-outline".to_string()).unwrap(),
            &smoke_subject(&fake_hash(
                b"The Last Drop: a blue bead lands in a basin and a flower opens.",
            ))
            .unwrap(),
        )
        .await
        .unwrap();
    assert!(cp.is_none(), "no checkpoint may be committed");
}

#[tokio::test]
async fn settle_failure_leaves_attempt_uncompleted_and_reservation_reserved() {
    let store = Arc::new(FakeRunStore::default());
    *store.fail_next_settle.lock().unwrap() = true;
    let artifacts = seeded_artifacts();
    let calls = Arc::new(Mutex::new(Vec::new()));
    let roles = roles_with(&store, &artifacts, &calls, 0, 360, None);
    let (request, _skill) = smoke_request();
    let err = run_offline_smoke(&*store, &*artifacts, &roles, &request)
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("injected settle failure"),
        "got: {err}"
    );
    // Never AlreadyCompleted: no Succeeded attempt, no completed claim.
    let attempts = store.attempts.lock().unwrap();
    assert!(
        !attempts
            .values()
            .any(|a| a.state == AttemptState::Succeeded),
        "attempt left succeeded despite settle failure: {attempts:?}"
    );
    drop(attempts);
    assert!(store.completed.lock().unwrap().is_empty());
    // Reservation is still Reserved (settleable on recovery), not stranded
    // behind a terminal success.
    let reservations = store.reservations.lock().unwrap();
    assert_eq!(reservations.len(), 1);
    assert!(reservations
        .values()
        .all(|r| r.state == ReservationState::Reserved));
}

#[tokio::test]
async fn already_completed_recovery_settles_stranded_reservation() {
    let store = Arc::new(FakeRunStore::default());
    let artifacts = seeded_artifacts();
    let calls = Arc::new(Mutex::new(Vec::new()));
    let roles = roles_with(&store, &artifacts, &calls, 0, 360, None);
    let (request, _skill) = smoke_request();
    run_offline_smoke(&*store, &*artifacts, &roles, &request)
        .await
        .unwrap();
    // Simulate the legacy crash state: attempt completed, checkpoint
    // missing, reservation still Reserved.
    store.checkpoints.lock().unwrap().clear();
    {
        let mut reservations = store.reservations.lock().unwrap();
        for reservation in reservations.values_mut() {
            reservation.state = ReservationState::Reserved;
        }
    }
    let summary = run_offline_smoke(&*store, &*artifacts, &roles, &request)
        .await
        .unwrap();
    assert_eq!(summary.paid_calls, 0);
    assert_eq!(
        calls.lock().unwrap().len(),
        1,
        "recovery must not re-dispatch"
    );
    let reservations = store.reservations.lock().unwrap();
    assert!(reservations.values().all(|r| r.state
        == ReservationState::Settled {
            actual_minor: MinorUnits::new(0)
        }));
}

#[tokio::test]
async fn malformed_smoke_output_records_failed_attempt_and_no_checkpoint() {
    for bad_output in [
        SmokeOutput {
            title: String::new(),
            ordered_beat_ids: vec!["beat-1".into(), "beat-2".into(), "beat-3".into()],
            frame_count: 360,
        },
        SmokeOutput {
            title: "The Last Drop".to_string(),
            ordered_beat_ids: vec![],
            frame_count: 360,
        },
        SmokeOutput {
            title: "The Last Drop".to_string(),
            ordered_beat_ids: vec!["beat-1".into(), "beat-1".into(), "beat-3".into()],
            frame_count: 360,
        },
        SmokeOutput {
            title: "The Last Drop".to_string(),
            ordered_beat_ids: vec!["beat-2".into(), "beat-1".into(), "beat-3".into()],
            frame_count: 360,
        },
    ] {
        let store = Arc::new(FakeRunStore::default());
        let artifacts = seeded_artifacts();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let roles = FakeRoleRunner {
            store: store.clone(),
            artifacts: artifacts.clone(),
            calls,
            cost_minor: 0,
            frame_count: 360,
            fail_kind: None,
            output_override: Some(bad_output),
        };
        let (request, _skill) = smoke_request();
        let err = run_offline_smoke(&*store, &*artifacts, &roles, &request)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("INVALID_OUTPUT"), "got: {err}");
        let attempts = store.attempts.lock().unwrap();
        assert!(
            attempts.values().any(|a| a.state == AttemptState::Failed),
            "malformed output must record a failed attempt: {attempts:?}"
        );
        assert!(
            !attempts
                .values()
                .any(|a| a.state == AttemptState::Succeeded),
            "malformed output must never record Succeeded"
        );
        drop(attempts);
        assert!(
            store.checkpoints.lock().unwrap().is_empty(),
            "malformed output must never commit a checkpoint"
        );
    }
}
