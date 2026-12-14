//! SQLite-backed `LocalRunStore` (bootstrap implementation).
//!
//! Runs and checkpoints are durable in a local SQLite database whose schema
//! is initialized on open. Dispatch claims, attempts, and spend reservations
//! are held in-process behind a mutex for this bootstrap slice, with the same
//! fencing/CAS semantics the ports specify; persisting them is a later issue.

use slate_domain::*;
use slate_ports::*;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn db_err(reason: impl std::fmt::Display) -> RunStoreError {
    RunStoreError::StorageFailed {
        reason: reason.to_string(),
    }
}

#[derive(Debug)]
struct Inner {
    conn: rusqlite::Connection,
    claims: HashMap<String, DispatchLease>,
    completed: HashMap<String, (AttemptId, Vec<ArtifactRef>)>,
    attempts: HashMap<String, AttemptRecord>,
    reservations: HashMap<String, SpendReservation>,
    reconciliations: HashMap<(String, String), ReconciliationRecord>,
    reconciled_attempts: HashSet<String>,
    lease_counters: HashMap<String, u64>,
}

/// Local SQLite run store. Clone shares the same underlying connection.
#[derive(Clone, Debug)]
pub struct LocalRunStore {
    inner: std::sync::Arc<Mutex<Inner>>,
}

fn status_text(s: StageStatus) -> &'static str {
    match s {
        StageStatus::Pending => "Pending",
        StageStatus::Running => "Running",
        StageStatus::Succeeded => "Succeeded",
        StageStatus::Failed => "Failed",
        StageStatus::UnknownOutcome => "UnknownOutcome",
    }
}
fn status_from(text: &str) -> StageStatus {
    match text {
        "Running" => StageStatus::Running,
        "Succeeded" => StageStatus::Succeeded,
        "Failed" => StageStatus::Failed,
        "UnknownOutcome" => StageStatus::UnknownOutcome,
        _ => StageStatus::Pending,
    }
}
fn lifecycle_text(l: RunLifecycle) -> &'static str {
    match l {
        RunLifecycle::Active => "Active",
        RunLifecycle::Succeeded => "Succeeded",
        RunLifecycle::Cancelled => "Cancelled",
        RunLifecycle::ResumableStop => "ResumableStop",
        RunLifecycle::OverageLatched => "OverageLatched",
    }
}
fn lifecycle_from(text: &str) -> RunLifecycle {
    match text {
        "Succeeded" => RunLifecycle::Succeeded,
        "Cancelled" => RunLifecycle::Cancelled,
        "ResumableStop" => RunLifecycle::ResumableStop,
        "OverageLatched" => RunLifecycle::OverageLatched,
        _ => RunLifecycle::Active,
    }
}

fn push_len_prefixed(out: &mut String, field: &str) {
    out.push_str(&field.len().to_string());
    out.push(':');
    out.push_str(field);
}
fn take_len_prefixed<'a>(rest: &mut &'a str) -> Result<&'a str, RunStoreError> {
    let colon = rest
        .find(':')
        .ok_or_else(|| db_err("corrupt checkpoint encoding: missing length"))?;
    let len: usize = rest[..colon]
        .parse()
        .map_err(|_| db_err("corrupt checkpoint encoding: bad length"))?;
    let after = &rest[colon + 1..];
    if after.len() < len || !after.is_char_boundary(len) {
        return Err(db_err("corrupt checkpoint encoding: truncated field"));
    }
    let (field, tail) = after.split_at(len);
    *rest = tail;
    Ok(field)
}
fn encode_refs(refs: &[ArtifactRef]) -> String {
    let mut out = String::new();
    for r in refs {
        push_len_prefixed(&mut out, r.hash.as_str());
        push_len_prefixed(&mut out, &r.size_bytes.to_string());
        push_len_prefixed(&mut out, &r.media_type);
        push_len_prefixed(&mut out, r.producing_stage.as_str());
    }
    out
}
fn decode_refs(s: &str) -> Result<Vec<ArtifactRef>, RunStoreError> {
    let mut rest = s;
    let mut refs = Vec::new();
    while !rest.is_empty() {
        let hash = take_len_prefixed(&mut rest)
            .and_then(|v| ContentHash::new(v.to_string()).map_err(db_err))?;
        let size_raw = take_len_prefixed(&mut rest)?.to_string();
        let size_bytes: u64 = size_raw
            .parse()
            .map_err(|_| db_err("corrupt checkpoint encoding: bad size"))?;
        let media_type = take_len_prefixed(&mut rest)?.to_string();
        let producing_stage = take_len_prefixed(&mut rest)
            .and_then(|v| StageId::new(v.to_string()).map_err(db_err))?;
        refs.push(ArtifactRef {
            hash,
            size_bytes,
            media_type,
            producing_stage,
        });
    }
    Ok(refs)
}
fn encode_str_list(items: &[String]) -> String {
    let mut out = String::new();
    for item in items {
        push_len_prefixed(&mut out, item);
    }
    out
}
fn decode_str_list(s: &str) -> Result<Vec<String>, RunStoreError> {
    let mut rest = s;
    let mut out = Vec::new();
    while !rest.is_empty() {
        out.push(take_len_prefixed(&mut rest)?.to_string());
    }
    Ok(out)
}
fn encode_skills(skills: &[PinnedSkillRef]) -> String {
    let mut out = String::new();
    for s in skills {
        push_len_prefixed(&mut out, &s.skill_id);
        push_len_prefixed(&mut out, &s.version);
        push_len_prefixed(&mut out, s.content_hash.as_str());
    }
    out
}
fn decode_skills(s: &str) -> Result<Vec<PinnedSkillRef>, RunStoreError> {
    let mut rest = s;
    let mut out = Vec::new();
    while !rest.is_empty() {
        let skill_id = take_len_prefixed(&mut rest)?.to_string();
        let version = take_len_prefixed(&mut rest)?.to_string();
        let content_hash = take_len_prefixed(&mut rest)
            .and_then(|v| ContentHash::new(v.to_string()).map_err(db_err))?;
        out.push(PinnedSkillRef {
            skill_id,
            version,
            content_hash,
        });
    }
    Ok(out)
}

impl LocalRunStore {
    /// Open the SQLite store at `path`, creating parent dirs and schema.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, RunStoreError> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(db_err)?;
            }
        }
        let conn = rusqlite::Connection::open(path).map_err(db_err)?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS runs (
                run_id TEXT PRIMARY KEY,
                project_id TEXT NOT NULL,
                short_id TEXT NOT NULL,
                short_revision INTEGER NOT NULL,
                pinned_directory_revision INTEGER NOT NULL,
                revision INTEGER NOT NULL,
                status TEXT NOT NULL,
                lifecycle TEXT NOT NULL,
                pinned_skill_refs TEXT NOT NULL,
                policy_ref TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS checkpoints (
                run_id TEXT NOT NULL,
                stage TEXT NOT NULL,
                subject TEXT NOT NULL,
                input_revision INTEGER NOT NULL,
                output_refs TEXT NOT NULL,
                status TEXT NOT NULL,
                request_keys TEXT NOT NULL,
                PRIMARY KEY (run_id, stage, subject)
            );",
        )
        .map_err(db_err)?;
        Ok(Self {
            inner: std::sync::Arc::new(Mutex::new(Inner {
                conn,
                claims: HashMap::new(),
                completed: HashMap::new(),
                attempts: HashMap::new(),
                reservations: HashMap::new(),
                reconciliations: HashMap::new(),
                reconciled_attempts: HashSet::new(),
                lease_counters: HashMap::new(),
            })),
        })
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, Inner>, RunStoreError> {
        self.inner
            .lock()
            .map_err(|_| db_err("run store lock poisoned"))
    }

    fn load_run_locked(
        conn: &rusqlite::Connection,
        run_id: &RunId,
    ) -> Result<RunRecord, RunStoreError> {
        let mut stmt = conn
            .prepare(
                "SELECT run_id, project_id, short_id, short_revision, \
                 pinned_directory_revision, revision, status, lifecycle, pinned_skill_refs \
                 FROM runs WHERE run_id = ?1",
            )
            .map_err(db_err)?;
        let row = stmt
            .query_row([run_id.as_str()], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, i64>(4)?,
                    r.get::<_, i64>(5)?,
                    r.get::<_, String>(6)?,
                    r.get::<_, String>(7)?,
                    r.get::<_, String>(8)?,
                ))
            })
            .map_err(|e| match e {
                rusqlite::Error::QueryReturnedNoRows => RunStoreError::NotFound {
                    run_id: run_id.clone(),
                },
                other => db_err(other),
            })?;
        let mk = |v: String| v;
        Ok(RunRecord::new(
            RunId::new(mk(row.0)).map_err(db_err)?,
            ProjectId::new(row.1).map_err(db_err)?,
            ShortId::new(row.2).map_err(db_err)?,
            Revision::new(row.3.max(0) as u64),
            Revision::new(row.4.max(0) as u64),
            Revision::new(row.5.max(0) as u64),
            status_from(&row.6),
            lifecycle_from(&row.7),
            decode_skills(&row.8)?,
        ))
    }

    fn fence(inner: &Inner, lease: &DispatchLease) -> Result<(), RunStoreError> {
        match inner.claims.get(lease.request_key.as_str()) {
            Some(active)
                if active.attempt_id == lease.attempt_id
                    && active.lease_token == lease.lease_token =>
            {
                Ok(())
            }
            _ => Err(RunStoreError::ClaimConflict {
                request_key: lease.request_key.clone(),
                reason: "stale or missing dispatch lease".to_string(),
            }),
        }
    }

    fn gate_active(
        conn: &rusqlite::Connection,
        run_id: &RunId,
    ) -> Result<RunRecord, RunStoreError> {
        let record = Self::load_run_locked(conn, run_id)?;
        if !record.lifecycle().is_dispatchable() {
            return Err(RunStoreError::RunNotDispatchable {
                run_id: run_id.clone(),
                state: record.lifecycle(),
            });
        }
        Ok(record)
    }
}

#[allow(async_fn_in_trait)]
impl RunStore for LocalRunStore {
    async fn create_run(&self, run: NewRun) -> Result<RunRecord, RunStoreError> {
        let inner = self.lock()?;
        inner
            .conn
            .execute(
                "INSERT INTO runs (run_id, project_id, short_id, short_revision, \
                 pinned_directory_revision, revision, status, lifecycle, \
                 pinned_skill_refs, policy_ref) VALUES (?1, ?2, ?3, ?4, ?5, 0, 'Pending', 'Active', ?6, ?7)",
                rusqlite::params![
                    run.run_id.as_str(),
                    run.project_id.as_str(),
                    run.short_id.as_str(),
                    run.short_revision.value() as i64,
                    run.pinned_directory_revision.value() as i64,
                    encode_skills(&run.pinned_skill_refs),
                    run.policy_ref,
                ],
            )
            .map_err(|e| match e {
                rusqlite::Error::SqliteFailure(f, _)
                    if f.extended_code == 2067 || f.code == rusqlite::ffi::ErrorCode::ConstraintViolation =>
                {
                    RunStoreError::Conflict {
                        expected: Revision::new(0),
                        actual: Revision::new(0),
                    }
                }
                other => db_err(other),
            })?;
        Ok(RunRecord::new(
            run.run_id.clone(),
            run.project_id.clone(),
            run.short_id.clone(),
            run.short_revision,
            run.pinned_directory_revision,
            Revision::new(0),
            StageStatus::Pending,
            RunLifecycle::Active,
            run.pinned_skill_refs.clone(),
        ))
    }

    async fn load_run(&self, run_id: &RunId) -> Result<RunRecord, RunStoreError> {
        let inner = self.lock()?;
        Self::load_run_locked(&inner.conn, run_id)
    }

    async fn transition_run_lifecycle(
        &self,
        run_id: &RunId,
        expected_rev: Revision,
        new_lifecycle: RunLifecycle,
    ) -> Result<RunRecord, RunStoreError> {
        let inner = self.lock()?;
        let current = Self::load_run_locked(&inner.conn, run_id)?;
        if current.revision() != expected_rev {
            return Err(RunStoreError::Conflict {
                expected: expected_rev,
                actual: current.revision(),
            });
        }
        if !current.lifecycle().can_transition_to(new_lifecycle) {
            return Err(RunStoreError::InvalidLifecycleTransition {
                run_id: run_id.clone(),
                from: current.lifecycle(),
                to: new_lifecycle,
            });
        }
        let next = current.revision().next().map_err(db_err)?;
        let rows = inner
            .conn
            .execute(
                "UPDATE runs SET lifecycle = ?1, revision = ?2 WHERE run_id = ?3 AND revision = ?4",
                rusqlite::params![
                    lifecycle_text(new_lifecycle),
                    next.value() as i64,
                    run_id.as_str(),
                    expected_rev.value() as i64
                ],
            )
            .map_err(db_err)?;
        if rows != 1 {
            return Err(RunStoreError::Conflict {
                expected: expected_rev,
                actual: current.revision(),
            });
        }
        Ok(RunRecord::new(
            current.run_id().clone(),
            current.project_id().clone(),
            current.short_id().clone(),
            current.short_revision(),
            current.pinned_directory_revision(),
            next,
            current.status(),
            new_lifecycle,
            current.pinned_skill_refs().to_vec(),
        ))
    }

    async fn commit_checkpoint(
        &self,
        commit: CheckpointCommit,
    ) -> Result<CommittedCheckpoint, RunStoreError> {
        let inner = self.lock()?;
        let current = Self::load_run_locked(&inner.conn, &commit.run_id)?;
        // The checkpoint must belong to the run being committed.
        if commit.checkpoint.run_id != commit.run_id {
            return Err(RunStoreError::Conflict {
                expected: commit.expected_revision,
                actual: current.revision(),
            });
        }
        if !current.lifecycle().is_dispatchable() {
            return Err(RunStoreError::RunNotDispatchable {
                run_id: commit.run_id.clone(),
                state: current.lifecycle(),
            });
        }
        if current.revision() != commit.expected_revision {
            return Err(RunStoreError::Conflict {
                expected: commit.expected_revision,
                actual: current.revision(),
            });
        }
        let cp = &commit.checkpoint;
        let keys = encode_str_list(
            &cp.request_keys
                .iter()
                .map(|k| k.as_str().to_string())
                .collect::<Vec<_>>(),
        );
        let next = current.revision().next().map_err(db_err)?;
        let rows = inner
            .conn
            .execute(
                "UPDATE runs SET revision = ?1, status = ?2 WHERE run_id = ?3 AND revision = ?4",
                rusqlite::params![
                    next.value() as i64,
                    status_text(cp.status),
                    commit.run_id.as_str(),
                    commit.expected_revision.value() as i64
                ],
            )
            .map_err(db_err)?;
        if rows != 1 {
            return Err(RunStoreError::Conflict {
                expected: commit.expected_revision,
                actual: current.revision(),
            });
        }
        if let Err(e) = inner.conn.execute(
            "INSERT OR REPLACE INTO checkpoints (run_id, stage, subject, input_revision, \
             output_refs, status, request_keys) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            rusqlite::params![
                cp.run_id.as_str(),
                cp.stage.as_str(),
                cp.subject.as_str(),
                cp.input_revision.value() as i64,
                encode_refs(&cp.output_refs),
                status_text(cp.status),
                keys,
            ],
        ) {
            // Roll the revision bump back (best effort under the same lock).
            let _ = inner.conn.execute(
                "UPDATE runs SET revision = ?1, status = ?2 WHERE run_id = ?3 AND revision = ?4",
                rusqlite::params![
                    current.revision().value() as i64,
                    status_text(current.status()),
                    commit.run_id.as_str(),
                    next.value() as i64
                ],
            );
            return Err(db_err(e));
        }
        Ok(CommittedCheckpoint {
            run_id: commit.run_id.clone(),
            stage: cp.stage.clone(),
            subject: cp.subject.clone(),
            new_revision: next,
        })
    }

    async fn load_checkpoint(
        &self,
        run_id: &RunId,
        stage: &StageId,
        subject: &SubjectKey,
    ) -> Result<Option<Checkpoint>, RunStoreError> {
        let inner = self.lock()?;
        let mut stmt = inner
            .conn
            .prepare(
                "SELECT input_revision, output_refs, status, request_keys FROM checkpoints \
                 WHERE run_id = ?1 AND stage = ?2 AND subject = ?3",
            )
            .map_err(db_err)?;
        let row = stmt
            .query_row(
                rusqlite::params![run_id.as_str(), stage.as_str(), subject.as_str()],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                    ))
                },
            )
            .map_err(|e| match e {
                rusqlite::Error::QueryReturnedNoRows => rusqlite::Error::QueryReturnedNoRows,
                other => other,
            });
        match row {
            Ok((input_rev, refs, status, keys)) => {
                let output_refs = decode_refs(&refs)?;
                let mut request_keys = Vec::new();
                for k in decode_str_list(&keys)? {
                    request_keys.push(RequestKey::new(k).map_err(db_err)?);
                }
                Ok(Some(Checkpoint {
                    run_id: run_id.clone(),
                    stage: stage.clone(),
                    subject: subject.clone(),
                    input_revision: Revision::new(input_rev.max(0) as u64),
                    output_refs,
                    status: status_from(&status),
                    request_keys,
                }))
            }
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(db_err(e)),
        }
    }

    async fn try_claim_dispatch(
        &self,
        ownership: &RequestOwnership,
        key: &RequestKey,
        attempt_id: AttemptId,
        owner: WorkerId,
        lease_ttl_secs: u64,
    ) -> Result<DispatchClaim, RunStoreError> {
        let mut inner = self.lock()?;
        // Ownership binding first, then lifecycle gate, then claim outcome.
        let existing_owner = inner
            .claims
            .get(key.as_str())
            .map(|l| l.ownership.clone())
            .or_else(|| {
                inner
                    .attempts
                    .values()
                    .find(|a| a.request_key == *key)
                    .map(|a| RequestOwnership {
                        run_id: a.run_id.clone(),
                        stage: a.stage.clone(),
                        subject: a.subject.clone(),
                        input_revision: a.input_revision,
                    })
            });
        if let Some(existing) = existing_owner {
            if existing != *ownership {
                return Err(RunStoreError::KeyOwnershipMismatch {
                    request_key: key.clone(),
                    existing,
                    presented: ownership.clone(),
                });
            }
        }
        Self::gate_active(&inner.conn, &ownership.run_id)?;
        if let Some((done_attempt, outputs)) = inner.completed.get(key.as_str()) {
            return Ok(DispatchClaim::AlreadyCompleted {
                attempt_id: done_attempt.clone(),
                output_artifacts: outputs.clone(),
            });
        }
        let now = now_secs();
        if let Some(active) = inner.claims.get(key.as_str()).cloned() {
            let expired = active.lease_expires_at <= now;
            if active.phase == ClaimPhase::Preparing && expired {
                // Reclaim: release predecessor reservation, fence old lease.
                if let Some(res) = inner.reservations.values_mut().find(|r| {
                    r.attempt_id == active.attempt_id && r.state == ReservationState::Reserved
                }) {
                    res.state = ReservationState::Released;
                }
                inner.claims.remove(key.as_str());
            } else if active.phase == ClaimPhase::Dispatched {
                return Ok(DispatchClaim::OutcomeUnknown {
                    attempt_id: active.attempt_id.clone(),
                });
            } else {
                return Ok(DispatchClaim::AlreadyInFlight {
                    active_attempt: active.attempt_id.clone(),
                    lease_expires_at: active.lease_expires_at,
                });
            }
        }
        let counter = inner
            .lease_counters
            .entry(key.as_str().to_string())
            .or_insert(0);
        *counter += 1;
        let lease = DispatchLease {
            request_key: key.clone(),
            ownership: ownership.clone(),
            attempt_id: attempt_id.clone(),
            lease_token: LeaseToken::new(*counter),
            owner,
            lease_expires_at: now.saturating_add(if lease_ttl_secs == 0 {
                300
            } else {
                lease_ttl_secs
            }),
            phase: ClaimPhase::Preparing,
        };
        inner.claims.insert(key.as_str().to_string(), lease.clone());
        Ok(DispatchClaim::Acquired(lease))
    }

    async fn record_attempt(
        &self,
        lease: &DispatchLease,
        attempt: AttemptRecord,
    ) -> Result<AttemptRecord, RunStoreError> {
        let mut inner = self.lock()?;
        Self::fence(&inner, lease)?;
        let attempt_owner = RequestOwnership {
            run_id: attempt.run_id.clone(),
            stage: attempt.stage.clone(),
            subject: attempt.subject.clone(),
            input_revision: attempt.input_revision,
        };
        if attempt.attempt_id != lease.attempt_id
            || attempt.request_key != lease.request_key
            || attempt_owner != lease.ownership
        {
            return Err(RunStoreError::KeyOwnershipMismatch {
                request_key: lease.request_key.clone(),
                existing: lease.ownership.clone(),
                presented: attempt_owner,
            });
        }
        // One-shot creation while still Preparing: a dispatched claim can
        // never (re)record its attempt, and an attempt id is created once.
        if inner.claims[lease.request_key.as_str()].phase != ClaimPhase::Preparing {
            return Err(RunStoreError::ClaimConflict {
                request_key: lease.request_key.clone(),
                reason: "record_attempt requires a Preparing claim".to_string(),
            });
        }
        if inner.attempts.contains_key(attempt.attempt_id.as_str()) {
            return Err(RunStoreError::ClaimConflict {
                request_key: lease.request_key.clone(),
                reason: "attempt already recorded".to_string(),
            });
        }
        inner
            .attempts
            .insert(attempt.attempt_id.as_str().to_string(), attempt.clone());
        Ok(attempt)
    }

    async fn mark_dispatched(&self, lease: &DispatchLease) -> Result<(), RunStoreError> {
        let mut inner = self.lock()?;
        Self::fence(&inner, lease)?;
        if inner.claims[lease.request_key.as_str()].phase == ClaimPhase::Dispatched {
            return Err(RunStoreError::ClaimConflict {
                request_key: lease.request_key.clone(),
                reason: "claim already dispatched".to_string(),
            });
        }
        let reserved = inner.reservations.values().any(|r| {
            r.attempt_id == lease.attempt_id
                && r.request_key == lease.request_key
                && r.run_id == lease.ownership.run_id
                && r.stage == lease.ownership.stage
                && r.subject == lease.ownership.subject
                && r.state == ReservationState::Reserved
        });
        if !reserved {
            return Err(RunStoreError::ClaimConflict {
                request_key: lease.request_key.clone(),
                reason: "no active Reserved reservation for this lease".to_string(),
            });
        }
        Self::gate_active(&inner.conn, &lease.ownership.run_id)?;
        if let Some(l) = inner.claims.get_mut(lease.request_key.as_str()) {
            l.phase = ClaimPhase::Dispatched;
        }
        if let Some(att) = inner.attempts.get_mut(lease.attempt_id.as_str()) {
            att.state = AttemptState::Dispatched;
        }
        Ok(())
    }

    async fn release_undispatched_claim(&self, lease: &DispatchLease) -> Result<(), RunStoreError> {
        let mut inner = self.lock()?;
        Self::fence(&inner, lease)?;
        if inner.claims[lease.request_key.as_str()].phase != ClaimPhase::Preparing {
            return Err(RunStoreError::ClaimConflict {
                request_key: lease.request_key.clone(),
                reason: "only a Preparing claim can be released undispatched".to_string(),
            });
        }
        if let Some(res) = inner
            .reservations
            .values_mut()
            .find(|r| r.attempt_id == lease.attempt_id && r.state == ReservationState::Reserved)
        {
            res.state = ReservationState::Released;
        }
        inner.claims.remove(lease.request_key.as_str());
        Ok(())
    }

    async fn update_attempt(
        &self,
        lease: &DispatchLease,
        outcome: AttemptOutcome,
    ) -> Result<AttemptRecord, RunStoreError> {
        let mut inner = self.lock()?;
        Self::fence(&inner, lease)?;
        if inner
            .reconciled_attempts
            .contains(lease.attempt_id.as_str())
        {
            return Err(RunStoreError::ClaimConflict {
                request_key: lease.request_key.clone(),
                reason: "attempt already reconciled".to_string(),
            });
        }
        let att = inner
            .attempts
            .get_mut(lease.attempt_id.as_str())
            .ok_or_else(|| RunStoreError::StorageFailed {
                reason: "attempt not recorded".to_string(),
            })?;
        match &outcome {
            AttemptOutcome::Succeeded {
                provider_job_id,
                output_artifacts,
            } => {
                att.state = AttemptState::Succeeded;
                att.provider_job_id = provider_job_id.clone();
                att.output_artifacts = output_artifacts.clone();
            }
            AttemptOutcome::Failed {
                provider_job_id, ..
            } => {
                att.state = AttemptState::Failed;
                att.provider_job_id = provider_job_id.clone();
            }
            AttemptOutcome::UnknownOutcome {
                provider_job_id, ..
            } => {
                att.state = AttemptState::UnknownOutcome;
                att.provider_job_id = provider_job_id.clone();
            }
        }
        let updated = att.clone();
        match &outcome {
            AttemptOutcome::Succeeded {
                output_artifacts, ..
            } => {
                inner.claims.remove(lease.request_key.as_str());
                inner.completed.insert(
                    lease.request_key.as_str().to_string(),
                    (lease.attempt_id.clone(), output_artifacts.clone()),
                );
            }
            AttemptOutcome::Failed { .. } => {
                inner.claims.remove(lease.request_key.as_str());
            }
            AttemptOutcome::UnknownOutcome { .. } => {}
        }
        Ok(updated)
    }

    async fn reconcile_unknown_attempt(
        &self,
        key: &RequestKey,
        attempt_id: &AttemptId,
        resolution: ReconciliationResolution,
    ) -> Result<ReconciliationRecord, RunStoreError> {
        let mut inner = self.lock()?;
        let record_key = (key.as_str().to_string(), attempt_id.as_str().to_string());
        if let Some(existing) = inner.reconciliations.get(&record_key) {
            if existing.resolution == resolution {
                return Ok(existing.clone());
            }
            return Err(RunStoreError::ReconciliationConflict {
                request_key: key.clone(),
                attempt_id: attempt_id.clone(),
            });
        }
        let att = inner.attempts.get(attempt_id.as_str()).cloned();
        let bound = att.as_ref().is_some_and(|a| {
            a.request_key == *key
                && matches!(
                    a.state,
                    AttemptState::Dispatched | AttemptState::UnknownOutcome
                )
        });
        if !bound {
            return Err(RunStoreError::ReconciliationConflict {
                request_key: key.clone(),
                attempt_id: attempt_id.clone(),
            });
        }
        let record = ReconciliationRecord {
            request_key: key.clone(),
            attempt_id: attempt_id.clone(),
            resolution: resolution.clone(),
        };
        inner.reconciliations.insert(record_key, record.clone());
        inner
            .reconciled_attempts
            .insert(attempt_id.as_str().to_string());
        match &resolution {
            ReconciliationResolution::ConfirmedSuccess { artifact_refs, .. } => {
                inner.claims.remove(key.as_str());
                inner.completed.insert(
                    key.as_str().to_string(),
                    (attempt_id.clone(), artifact_refs.clone()),
                );
                if let Some(a) = inner.attempts.get_mut(attempt_id.as_str()) {
                    a.state = AttemptState::Succeeded;
                    a.output_artifacts = artifact_refs.clone();
                }
            }
            ReconciliationResolution::ConfirmedNotExecuted
            | ReconciliationResolution::ConfirmedFailed { .. } => {
                inner.claims.remove(key.as_str());
            }
        }
        Ok(record)
    }

    async fn list_attempts(
        &self,
        run_id: &RunId,
        request_key: &RequestKey,
    ) -> Result<Vec<AttemptRecord>, RunStoreError> {
        let inner = self.lock()?;
        Ok(inner
            .attempts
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
        let mut inner = self.lock()?;
        Self::fence(&inner, lease)?;
        if inner.claims[lease.request_key.as_str()].phase != ClaimPhase::Preparing {
            return Err(RunStoreError::ClaimConflict {
                request_key: lease.request_key.clone(),
                reason: "reserve_spend requires a Preparing claim".to_string(),
            });
        }
        if let Some(existing) = inner.reservations.get(&reservation.reservation_id) {
            if existing.attempt_id == lease.attempt_id
                && existing.max_cost.amount_minor == reservation.amount_minor
                && existing.max_cost.currency == reservation.currency
            {
                return Ok(existing.clone());
            }
            return Err(RunStoreError::ReservationConflict {
                reservation_id: reservation.reservation_id.clone(),
                existing_attempt_id: existing.attempt_id.clone(),
                presented_attempt_id: lease.attempt_id.clone(),
            });
        }
        if let Some(existing) = inner
            .reservations
            .values()
            .find(|r| r.attempt_id == lease.attempt_id)
        {
            return Err(RunStoreError::ReservationConflict {
                reservation_id: reservation.reservation_id.clone(),
                existing_attempt_id: existing.attempt_id.clone(),
                presented_attempt_id: lease.attempt_id.clone(),
            });
        }
        let stored = SpendReservation {
            reservation_id: reservation.reservation_id.clone(),
            request_key: lease.request_key.clone(),
            attempt_id: lease.attempt_id.clone(),
            run_id: lease.ownership.run_id.clone(),
            stage: lease.ownership.stage.clone(),
            subject: lease.ownership.subject.clone(),
            max_cost: CostEstimate {
                amount_minor: reservation.amount_minor,
                currency: reservation.currency.clone(),
            },
            state: ReservationState::Reserved,
        };
        inner
            .reservations
            .insert(reservation.reservation_id, stored.clone());
        Ok(stored)
    }

    async fn settle_spend(
        &self,
        reservation_id: &str,
        settlement: SpendSettlement,
    ) -> Result<SpendReservation, RunStoreError> {
        let mut inner = self.lock()?;
        let existing = inner
            .reservations
            .get(reservation_id)
            .cloned()
            .ok_or_else(|| RunStoreError::StorageFailed {
                reason: format!("unknown reservation {reservation_id}"),
            })?;
        let target = match &settlement {
            SpendSettlement::Settled { actual_minor } => ReservationState::Settled {
                actual_minor: *actual_minor,
            },
            SpendSettlement::Released => ReservationState::Released,
            SpendSettlement::RetainUnknownOutcome => ReservationState::UnknownOutcomeRetained,
        };
        if existing.state == target {
            return Ok(existing);
        }
        if existing.state.is_terminal() {
            return Err(RunStoreError::SettlementConflict {
                reservation_id: reservation_id.to_string(),
            });
        }
        if matches!(settlement, SpendSettlement::Released)
            && !inner
                .reconciled_attempts
                .contains(existing.attempt_id.as_str())
        {
            let attempt_dispatched = inner
                .attempts
                .get(existing.attempt_id.as_str())
                .is_some_and(|a| a.state == AttemptState::Dispatched);
            if attempt_dispatched {
                return Err(RunStoreError::SettlementConflict {
                    reservation_id: reservation_id.to_string(),
                });
            }
        }
        let overage = matches!(
            &target,
            ReservationState::Settled { actual_minor }
                if *actual_minor > existing.max_cost.amount_minor
        );
        let run_id = existing.run_id.clone();
        if overage {
            // Latch the run in SQLite BEFORE mutating the reservation. Any
            // failure returns the error with reservation state unmutated, so
            // settlement and latch can never diverge.
            let current = Self::load_run_locked(&inner.conn, &run_id)?;
            if current.lifecycle() != RunLifecycle::OverageLatched {
                if !current
                    .lifecycle()
                    .can_transition_to(RunLifecycle::OverageLatched)
                {
                    return Err(RunStoreError::InvalidLifecycleTransition {
                        run_id: run_id.clone(),
                        from: current.lifecycle(),
                        to: RunLifecycle::OverageLatched,
                    });
                }
                let next = current.revision().next().map_err(db_err)?;
                let rows = inner
                    .conn
                    .execute(
                        "UPDATE runs SET lifecycle = 'OverageLatched', revision = ?1 \
                     WHERE run_id = ?2 AND revision = ?3",
                        rusqlite::params![
                            next.value() as i64,
                            run_id.as_str(),
                            current.revision().value() as i64
                        ],
                    )
                    .map_err(db_err)?;
                if rows != 1 {
                    return Err(RunStoreError::Conflict {
                        expected: current.revision(),
                        actual: current.revision(),
                    });
                }
            }
        }
        if let Some(res) = inner.reservations.get_mut(reservation_id) {
            res.state = target;
        }
        Ok(inner.reservations[reservation_id].clone())
    }

    async fn load_reservation(
        &self,
        attempt_id: &AttemptId,
    ) -> Result<Option<SpendReservation>, RunStoreError> {
        let inner = self.lock()?;
        Ok(inner
            .reservations
            .values()
            .find(|r| r.attempt_id == *attempt_id)
            .cloned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_db(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("slate-runs-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("runs.db")
    }
    fn new_run() -> NewRun {
        NewRun {
            run_id: RunId::new("run-1".to_string()).unwrap(),
            project_id: ProjectId::new("proj-1".to_string()).unwrap(),
            short_id: ShortId::new("short-1".to_string()).unwrap(),
            short_revision: Revision::new(1),
            pinned_directory_revision: Revision::new(1),
            pinned_skill_refs: vec![],
            policy_ref: "slate.run-policy/offline-v1".to_string(),
        }
    }

    #[tokio::test]
    async fn create_load_cas_and_persistence() {
        let path = temp_db("cas");
        let store = LocalRunStore::open(&path).unwrap();
        let created = store.create_run(new_run()).await.unwrap();
        assert_eq!(created.lifecycle(), RunLifecycle::Active);
        assert_eq!(created.revision(), Revision::new(0));
        // Stale CAS fails.
        assert!(matches!(
            store
                .transition_run_lifecycle(
                    &created.run_id().clone(),
                    Revision::new(9),
                    RunLifecycle::Cancelled
                )
                .await,
            Err(RunStoreError::Conflict { .. })
        ));
        let cancelled = store
            .transition_run_lifecycle(
                &created.run_id().clone(),
                Revision::new(0),
                RunLifecycle::Cancelled,
            )
            .await
            .unwrap();
        assert_eq!(cancelled.lifecycle(), RunLifecycle::Cancelled);
        drop(store);
        let reopened = LocalRunStore::open(&path).unwrap();
        let loaded = reopened.load_run(&created.run_id().clone()).await.unwrap();
        assert_eq!(loaded.lifecycle(), RunLifecycle::Cancelled);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[tokio::test]
    async fn claim_reserve_dispatch_settle_flow() {
        let path = temp_db("claim");
        let store = LocalRunStore::open(&path).unwrap();
        let run = store.create_run(new_run()).await.unwrap();
        let ownership = RequestOwnership {
            run_id: run.run_id().clone(),
            stage: StageId::new("smoke".to_string()).unwrap(),
            subject: SubjectKey::new("subj".to_string()).unwrap(),
            input_revision: Revision::new(1),
        };
        let key = RequestKey::new("key-1".to_string()).unwrap();
        let claim = store
            .try_claim_dispatch(
                &ownership,
                &key,
                AttemptId::new("att-1".to_string()).unwrap(),
                WorkerId::new("w1".to_string()).unwrap(),
                300,
            )
            .await
            .unwrap();
        let lease = match claim {
            DispatchClaim::Acquired(l) => l,
            other => panic!("expected Acquired, got {other:?}"),
        };
        // Second claim is in flight, not dispatched twice.
        let second = store
            .try_claim_dispatch(
                &ownership,
                &key,
                AttemptId::new("att-2".to_string()).unwrap(),
                WorkerId::new("w2".to_string()).unwrap(),
                300,
            )
            .await
            .unwrap();
        assert!(matches!(second, DispatchClaim::AlreadyInFlight { .. }));

        let reservation = store
            .reserve_spend(
                &lease,
                NewSpendReservation {
                    reservation_id: "res-1".to_string(),
                    currency: "USD".to_string(),
                    amount_minor: MinorUnits::new(0),
                },
            )
            .await
            .unwrap();
        assert_eq!(reservation.attempt_id.as_str(), "att-1");
        store
            .record_attempt(
                &lease,
                AttemptRecord {
                    attempt_id: lease.attempt_id.clone(),
                    request_key: key.clone(),
                    run_id: ownership.run_id.clone(),
                    stage: ownership.stage.clone(),
                    subject: ownership.subject.clone(),
                    input_revision: ownership.input_revision,
                    provider_job_id: None,
                    output_artifacts: vec![],
                    state: AttemptState::IntentRecorded,
                },
            )
            .await
            .unwrap();
        store.mark_dispatched(&lease).await.unwrap();
        assert!(store.release_undispatched_claim(&lease).await.is_err());
        let settled = store
            .settle_spend(
                "res-1",
                SpendSettlement::Settled {
                    actual_minor: MinorUnits::new(0),
                },
            )
            .await
            .unwrap();
        assert!(settled.state.is_terminal());
        // Idempotent replay.
        let replay = store
            .settle_spend(
                "res-1",
                SpendSettlement::Settled {
                    actual_minor: MinorUnits::new(0),
                },
            )
            .await
            .unwrap();
        assert_eq!(replay.state, settled.state);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[tokio::test]
    async fn terminal_lifecycle_cannot_be_reactivated_and_checkpoint_run_mismatch_fails() {
        let path = temp_db("terminal");
        let store = LocalRunStore::open(&path).unwrap();
        let created = store.create_run(new_run()).await.unwrap();
        let cancelled = store
            .transition_run_lifecycle(
                &created.run_id().clone(),
                Revision::new(0),
                RunLifecycle::Cancelled,
            )
            .await
            .unwrap();
        // Terminal: no outgoing transitions, including back to Active.
        assert!(matches!(
            store
                .transition_run_lifecycle(
                    &created.run_id().clone(),
                    cancelled.revision(),
                    RunLifecycle::Active,
                )
                .await,
            Err(RunStoreError::InvalidLifecycleTransition { .. })
        ));
        assert!(!RunLifecycle::Succeeded.can_transition_to(RunLifecycle::Active));
        assert!(!RunLifecycle::OverageLatched.can_transition_to(RunLifecycle::Active));
        assert!(RunLifecycle::ResumableStop.can_transition_to(RunLifecycle::Active));

        // Checkpoint whose run_id disagrees with the commit run_id fails
        // before any write, on a fresh active run.
        let mut run2 = new_run();
        run2.run_id = RunId::new("run-2".to_string()).unwrap();
        let created2 = store.create_run(run2).await.unwrap();
        let cp = Checkpoint {
            run_id: RunId::new("run-other".to_string()).unwrap(),
            stage: StageId::new("smoke".to_string()).unwrap(),
            subject: SubjectKey::new("subj".to_string()).unwrap(),
            input_revision: Revision::new(1),
            output_refs: vec![],
            status: StageStatus::Succeeded,
            request_keys: vec![],
        };
        assert!(store
            .commit_checkpoint(CheckpointCommit {
                run_id: created2.run_id().clone(),
                expected_revision: created2.revision(),
                checkpoint: cp,
            })
            .await
            .is_err());
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }
}
