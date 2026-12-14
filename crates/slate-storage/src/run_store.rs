//! SQLite-backed `LocalRunStore`.
//!
//! The project/short catalog, runs, checkpoints, dispatch claims, attempts,
//! completed-request records, spend reservations, reconciliations, lease
//! counters, and overage flags are all durable SQLite tables. Every mutating
//! operation runs in a `BEGIN IMMEDIATE` transaction on a WAL connection, so
//! replay protection, spend retention, and unknown-outcome fencing survive
//! process restart and concurrent handles opened on the same database file.
//! Only immutable content hashes and artifact references are stored; no
//! credentials or raw generated media bytes ever enter the domain records.

use slate_domain::*;
use slate_ports::*;
use std::path::Path;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}
fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn db_err(reason: impl std::fmt::Display) -> RunStoreError {
    RunStoreError::StorageFailed {
        reason: reason.to_string(),
    }
}
fn rev_to_i64(rev: Revision) -> Result<i64, RunStoreError> {
    i64::try_from(rev.value())
        .map_err(|e| db_err(format!("revision {} overflows i64: {e}", rev.value())))
}
fn minor_to_i64(v: MinorUnits) -> Result<i64, RunStoreError> {
    i64::try_from(v.value())
        .map_err(|e| db_err(format!("minor units {} overflows i64: {e}", v.value())))
}
fn i64_to_rev(v: i64) -> Result<Revision, RunStoreError> {
    u64::try_from(v)
        .map(Revision::new)
        .map_err(|e| db_err(format!("stored revision {v} is negative or invalid: {e}")))
}
fn i64_to_minor(v: i64) -> Result<MinorUnits, RunStoreError> {
    u64::try_from(v).map(MinorUnits::new).map_err(|e| {
        db_err(format!(
            "stored minor units {v} is negative or invalid: {e}"
        ))
    })
}
fn u64_to_i64(v: u64, what: &str) -> Result<i64, RunStoreError> {
    i64::try_from(v).map_err(|e| db_err(format!("{what} {v} overflows i64: {e}")))
}
fn i64_to_u64(v: i64, what: &str) -> Result<u64, RunStoreError> {
    u64::try_from(v).map_err(|e| db_err(format!("stored {what} {v} is negative: {e}")))
}

#[derive(Debug)]
struct Inner {
    conn: rusqlite::Connection,
}

/// Local SQLite run store. Clone shares the same underlying connection;
/// separate `open` calls on one file get separate WAL connections.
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
fn attempt_state_text(s: AttemptState) -> &'static str {
    match s {
        AttemptState::IntentRecorded => "IntentRecorded",
        AttemptState::Dispatched => "Dispatched",
        AttemptState::Succeeded => "Succeeded",
        AttemptState::Failed => "Failed",
        AttemptState::UnknownOutcome => "UnknownOutcome",
    }
}
fn attempt_state_from(text: &str) -> Result<AttemptState, RunStoreError> {
    match text {
        "IntentRecorded" => Ok(AttemptState::IntentRecorded),
        "Dispatched" => Ok(AttemptState::Dispatched),
        "Succeeded" => Ok(AttemptState::Succeeded),
        "Failed" => Ok(AttemptState::Failed),
        "UnknownOutcome" => Ok(AttemptState::UnknownOutcome),
        other => Err(db_err(format!("stored attempt state {other} is invalid"))),
    }
}
fn phase_from(text: &str) -> Result<ClaimPhase, RunStoreError> {
    match text {
        "Preparing" => Ok(ClaimPhase::Preparing),
        "Dispatched" => Ok(ClaimPhase::Dispatched),
        other => Err(db_err(format!("stored claim phase {other} is invalid"))),
    }
}
fn reservation_state_text(s: &ReservationState) -> &'static str {
    match s {
        ReservationState::Reserved => "Reserved",
        ReservationState::Settled { .. } => "Settled",
        ReservationState::Released => "Released",
        ReservationState::UnknownOutcomeRetained => "UnknownOutcomeRetained",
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
        .ok_or_else(|| db_err("corrupt encoding: missing length"))?;
    let len: usize = rest[..colon]
        .parse()
        .map_err(|_| db_err("corrupt encoding: bad length"))?;
    let after = &rest[colon + 1..];
    if after.len() < len || !after.is_char_boundary(len) {
        return Err(db_err("corrupt encoding: truncated field"));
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
            .map_err(|_| db_err("corrupt encoding: bad size"))?;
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

/// `state_json` for `dispatch_attempts`: state, provider job, output refs.
fn encode_attempt(att: &AttemptRecord) -> String {
    let mut out = String::new();
    push_len_prefixed(&mut out, attempt_state_text(att.state));
    match &att.provider_job_id {
        Some(job) => {
            push_len_prefixed(&mut out, "1");
            push_len_prefixed(&mut out, job);
        }
        None => {
            push_len_prefixed(&mut out, "0");
            push_len_prefixed(&mut out, "");
        }
    }
    push_len_prefixed(&mut out, &encode_refs(&att.output_artifacts));
    out
}
fn decode_attempt_state(
    s: &str,
) -> Result<(AttemptState, Option<String>, Vec<ArtifactRef>), RunStoreError> {
    let mut rest = s;
    let state = attempt_state_from(take_len_prefixed(&mut rest)?)?;
    let has_job = take_len_prefixed(&mut rest)? == "1";
    let job_raw = take_len_prefixed(&mut rest)?.to_string();
    let refs_raw = take_len_prefixed(&mut rest)?.to_string();
    Ok((
        state,
        if has_job { Some(job_raw) } else { None },
        decode_refs(&refs_raw)?,
    ))
}
fn encode_resolution(res: &ReconciliationResolution) -> String {
    let mut out = String::new();
    match res {
        ReconciliationResolution::ConfirmedSuccess {
            artifact_refs,
            settled_minor,
        } => {
            push_len_prefixed(&mut out, "success");
            push_len_prefixed(&mut out, &settled_minor.value().to_string());
            push_len_prefixed(&mut out, &encode_refs(artifact_refs));
        }
        ReconciliationResolution::ConfirmedNotExecuted => {
            push_len_prefixed(&mut out, "not_executed");
        }
        ReconciliationResolution::ConfirmedFailed {
            error_code,
            actual_minor,
        } => {
            push_len_prefixed(&mut out, "failed");
            push_len_prefixed(&mut out, error_code);
            match actual_minor {
                Some(v) => {
                    push_len_prefixed(&mut out, "1");
                    push_len_prefixed(&mut out, &v.value().to_string());
                }
                None => {
                    push_len_prefixed(&mut out, "0");
                    push_len_prefixed(&mut out, "");
                }
            }
        }
    }
    out
}
fn decode_resolution(s: &str) -> Result<ReconciliationResolution, RunStoreError> {
    let mut rest = s;
    match take_len_prefixed(&mut rest)? {
        "success" => {
            let settled_raw = take_len_prefixed(&mut rest)?.to_string();
            let settled: u64 = settled_raw
                .parse()
                .map_err(|_| db_err("corrupt resolution encoding: bad minor units"))?;
            let refs_raw = take_len_prefixed(&mut rest)?.to_string();
            Ok(ReconciliationResolution::ConfirmedSuccess {
                artifact_refs: decode_refs(&refs_raw)?,
                settled_minor: MinorUnits::new(settled),
            })
        }
        "not_executed" => Ok(ReconciliationResolution::ConfirmedNotExecuted),
        "failed" => {
            let error_code = take_len_prefixed(&mut rest)?.to_string();
            let has_actual = take_len_prefixed(&mut rest)? == "1";
            let actual_raw = take_len_prefixed(&mut rest)?.to_string();
            let actual_minor = if has_actual {
                Some(MinorUnits::new(actual_raw.parse().map_err(|_| {
                    db_err("corrupt resolution encoding: bad minor units")
                })?))
            } else {
                None
            };
            Ok(ReconciliationResolution::ConfirmedFailed {
                error_code,
                actual_minor,
            })
        }
        other => Err(db_err(format!(
            "corrupt resolution encoding: unknown tag {other}"
        ))),
    }
}

const SCHEMA_V1: &str = "
CREATE TABLE IF NOT EXISTS schema_migrations (
    version INTEGER PRIMARY KEY,
    applied_at_ms INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS projects (
    project_id TEXT PRIMARY KEY,
    owner_id TEXT NOT NULL CHECK (length(trim(owner_id)) > 0),
    title TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL,
    latest_directory_rev INTEGER
);
CREATE TABLE IF NOT EXISTS project_directory_revisions (
    project_id TEXT NOT NULL,
    revision INTEGER NOT NULL,
    content_hash TEXT NOT NULL,
    parent_revision INTEGER,
    created_at_ms INTEGER NOT NULL,
    PRIMARY KEY (project_id, revision),
    FOREIGN KEY (project_id) REFERENCES projects(project_id),
    FOREIGN KEY (project_id, parent_revision)
        REFERENCES project_directory_revisions(project_id, revision)
);
CREATE TABLE IF NOT EXISTS shorts (
    short_id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('story', 'explainer')),
    title TEXT NOT NULL,
    fps INTEGER NOT NULL CHECK (fps > 0),
    target_duration_frames INTEGER NOT NULL
        CHECK (target_duration_frames > 0 AND target_duration_frames <= fps * 300),
    pinned_directory_rev INTEGER NOT NULL,
    latest_short_rev INTEGER NOT NULL DEFAULT 0,
    created_at_ms INTEGER NOT NULL,
    UNIQUE (short_id, project_id),
    FOREIGN KEY (project_id) REFERENCES projects(project_id),
    FOREIGN KEY (project_id, pinned_directory_rev)
        REFERENCES project_directory_revisions(project_id, revision)
);
CREATE TABLE IF NOT EXISTS short_revisions (
    short_id TEXT NOT NULL,
    revision INTEGER NOT NULL,
    project_id TEXT NOT NULL,
    directory_rev INTEGER NOT NULL,
    premise_hash TEXT NOT NULL,
    spec_hash TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL,
    PRIMARY KEY (short_id, revision),
    FOREIGN KEY (short_id, project_id) REFERENCES shorts(short_id, project_id),
    FOREIGN KEY (project_id, directory_rev)
        REFERENCES project_directory_revisions(project_id, revision)
);
CREATE TABLE IF NOT EXISTS runs (
    run_id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL,
    short_id TEXT NOT NULL,
    short_revision INTEGER NOT NULL,
    pinned_directory_revision INTEGER NOT NULL,
    revision INTEGER NOT NULL,
    status TEXT NOT NULL,
    lifecycle TEXT NOT NULL,
    pinned_skill_refs TEXT NOT NULL,
    policy_ref TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL DEFAULT 0,
    overage_recorded INTEGER NOT NULL DEFAULT 0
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
);
CREATE TABLE IF NOT EXISTS dispatch_claims (
    request_key TEXT PRIMARY KEY,
    lease_token INTEGER NOT NULL,
    run_id TEXT NOT NULL,
    stage TEXT NOT NULL,
    subject TEXT NOT NULL,
    input_revision INTEGER NOT NULL,
    attempt_id TEXT NOT NULL,
    owner TEXT NOT NULL,
    phase TEXT NOT NULL,
    expires_at_ms INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS lease_counters (
    request_key TEXT PRIMARY KEY,
    counter INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS dispatch_attempts (
    attempt_id TEXT PRIMARY KEY,
    request_key TEXT NOT NULL,
    run_id TEXT NOT NULL,
    stage TEXT NOT NULL,
    subject TEXT NOT NULL,
    input_revision INTEGER NOT NULL,
    state_json TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_dispatch_attempts_key
    ON dispatch_attempts(request_key);
CREATE TABLE IF NOT EXISTS completed_requests (
    request_key TEXT PRIMARY KEY,
    run_id TEXT NOT NULL,
    stage TEXT NOT NULL,
    subject TEXT NOT NULL,
    input_revision INTEGER NOT NULL,
    attempt_id TEXT NOT NULL,
    output_artifacts_enc TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS spend_reservations (
    attempt_id TEXT PRIMARY KEY,
    reservation_id TEXT NOT NULL UNIQUE,
    request_key TEXT NOT NULL,
    run_id TEXT NOT NULL,
    stage TEXT NOT NULL,
    subject TEXT NOT NULL,
    currency TEXT NOT NULL,
    reserved_minor INTEGER NOT NULL,
    settled_minor INTEGER,
    state TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS reconciliations (
    attempt_id TEXT PRIMARY KEY,
    request_key TEXT NOT NULL,
    resolution_enc TEXT NOT NULL,
    recorded_at_ms INTEGER NOT NULL
);
";

fn is_unique_violation(e: &rusqlite::Error) -> bool {
    matches!(e, rusqlite::Error::SqliteFailure(f, _) if f.extended_code == 2067 || f.code == rusqlite::ffi::ErrorCode::ConstraintViolation)
}

impl LocalRunStore {
    /// Open the SQLite store at `path`, creating parent dirs and applying
    /// versioned migrations idempotently.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, RunStoreError> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(db_err)?;
            }
        }
        let mut conn = rusqlite::Connection::open(path).map_err(db_err)?;
        conn.execute_batch(
            "PRAGMA foreign_keys = ON;
             PRAGMA journal_mode = WAL;
             PRAGMA busy_timeout = 5000;",
        )
        .map_err(db_err)?;
        Self::migrate(&mut conn)?;
        Ok(Self {
            inner: std::sync::Arc::new(Mutex::new(Inner { conn })),
        })
    }

    fn migrate(conn: &mut rusqlite::Connection) -> Result<(), RunStoreError> {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS schema_migrations (
                 version INTEGER PRIMARY KEY, applied_at_ms INTEGER NOT NULL);",
        )
        .map_err(db_err)?;
        let version: Option<i64> = conn
            .query_row("SELECT MAX(version) FROM schema_migrations", [], |r| {
                r.get(0)
            })
            .map_err(db_err)?;
        if version.unwrap_or(0) >= 1 {
            return Ok(());
        }
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(db_err)?;
        tx.execute_batch(SCHEMA_V1).map_err(db_err)?;
        // Upgrade pre-migration databases whose runs table lacks new columns.
        // Every statement below is a static literal with bound parameters.
        {
            let mut stmt = tx
                .prepare("SELECT COUNT(*) FROM pragma_table_info('runs') WHERE name = ?1")
                .map_err(db_err)?;
            let exists: i64 = stmt
                .query_row([&"created_at_ms"], |r| r.get(0))
                .map_err(db_err)?;
            if exists == 0 {
                tx.execute_batch(
                    "ALTER TABLE runs ADD COLUMN created_at_ms INTEGER NOT NULL DEFAULT 0",
                )
                .map_err(db_err)?;
            }
        }
        {
            let mut stmt = tx
                .prepare("SELECT COUNT(*) FROM pragma_table_info('runs') WHERE name = ?1")
                .map_err(db_err)?;
            let exists: i64 = stmt
                .query_row([&"overage_recorded"], |r| r.get(0))
                .map_err(db_err)?;
            if exists == 0 {
                tx.execute_batch(
                    "ALTER TABLE runs ADD COLUMN overage_recorded INTEGER NOT NULL DEFAULT 0",
                )
                .map_err(db_err)?;
            }
        }
        tx.execute(
            "INSERT OR IGNORE INTO schema_migrations (version, applied_at_ms) VALUES (1, ?1)",
            [u64_to_i64(now_ms(), "applied_at_ms")?],
        )
        .map_err(db_err)?;
        tx.commit().map_err(db_err)?;
        Ok(())
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, Inner>, RunStoreError> {
        self.inner
            .lock()
            .map_err(|_| db_err("run store lock poisoned"))
    }

    fn load_run_conn(
        conn: &rusqlite::Connection,
        run_id: &RunId,
    ) -> Result<RunRecord, RunStoreError> {
        let mut stmt = conn
            .prepare(
                "SELECT run_id, project_id, short_id, short_revision, \
                 pinned_directory_revision, revision, status, lifecycle, pinned_skill_refs, \
                 policy_ref FROM runs WHERE run_id = ?1",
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
                    r.get::<_, String>(9)?,
                ))
            })
            .map_err(|e| match e {
                rusqlite::Error::QueryReturnedNoRows => RunStoreError::NotFound {
                    run_id: run_id.clone(),
                },
                other => db_err(other),
            })?;
        Ok(RunRecord::new(
            RunId::new(row.0).map_err(db_err)?,
            ProjectId::new(row.1).map_err(db_err)?,
            ShortId::new(row.2).map_err(db_err)?,
            i64_to_rev(row.3)?,
            i64_to_rev(row.4)?,
            i64_to_rev(row.5)?,
            status_from(&row.6),
            lifecycle_from(&row.7),
            decode_skills(&row.8)?,
            row.9,
        ))
    }

    fn load_claim(
        conn: &rusqlite::Connection,
        key: &RequestKey,
    ) -> Result<Option<DispatchLease>, RunStoreError> {
        let mut stmt = conn
            .prepare(
                "SELECT lease_token, run_id, stage, subject, input_revision, attempt_id, \
                 owner, phase, expires_at_ms FROM dispatch_claims WHERE request_key = ?1",
            )
            .map_err(db_err)?;
        let row = stmt.query_row([key.as_str()], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, i64>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, String>(6)?,
                r.get::<_, String>(7)?,
                r.get::<_, i64>(8)?,
            ))
        });
        match row {
            Ok((token, run_id, stage, subject, input_rev, attempt_id, owner, phase, expires)) => {
                Ok(Some(DispatchLease {
                    request_key: key.clone(),
                    ownership: RequestOwnership {
                        run_id: RunId::new(run_id).map_err(db_err)?,
                        stage: StageId::new(stage).map_err(db_err)?,
                        subject: SubjectKey::new(subject).map_err(db_err)?,
                        input_revision: i64_to_rev(input_rev)?,
                    },
                    attempt_id: AttemptId::new(attempt_id).map_err(db_err)?,
                    lease_token: LeaseToken::new(i64_to_u64(token, "lease token")?),
                    owner: WorkerId::new(owner).map_err(db_err)?,
                    lease_expires_at: i64_to_u64(expires, "lease expiry")? / 1000,
                    phase: phase_from(&phase)?,
                }))
            }
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(db_err(e)),
        }
    }

    fn query_attempt_key_owner(
        conn: &rusqlite::Connection,
        key: &RequestKey,
    ) -> Result<Option<RequestOwnership>, RunStoreError> {
        let mut stmt = conn
            .prepare(
                "SELECT run_id, stage, subject, input_revision \
                 FROM dispatch_attempts WHERE request_key = ?1 LIMIT 1",
            )
            .map_err(db_err)?;
        Self::key_owner_from_stmt(&mut stmt, key)
    }

    fn query_completed_key_owner(
        conn: &rusqlite::Connection,
        key: &RequestKey,
    ) -> Result<Option<RequestOwnership>, RunStoreError> {
        let mut stmt = conn
            .prepare(
                "SELECT run_id, stage, subject, input_revision \
                 FROM completed_requests WHERE request_key = ?1",
            )
            .map_err(db_err)?;
        Self::key_owner_from_stmt(&mut stmt, key)
    }

    fn key_owner_from_stmt(
        stmt: &mut rusqlite::Statement<'_>,
        key: &RequestKey,
    ) -> Result<Option<RequestOwnership>, RunStoreError> {
        let row = stmt
            .query_row([key.as_str()], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)?,
                ))
            })
            .map_err(|e| match e {
                rusqlite::Error::QueryReturnedNoRows => rusqlite::Error::QueryReturnedNoRows,
                other => other,
            });
        match row {
            Ok((run_id, stage, subject, input_rev)) => Ok(Some(RequestOwnership {
                run_id: RunId::new(run_id).map_err(db_err)?,
                stage: StageId::new(stage).map_err(db_err)?,
                subject: SubjectKey::new(subject).map_err(db_err)?,
                input_revision: i64_to_rev(input_rev)?,
            })),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(db_err(e)),
        }
    }

    fn load_attempt_conn(
        conn: &rusqlite::Connection,
        attempt_id: &AttemptId,
    ) -> Result<Option<AttemptRecord>, RunStoreError> {
        let mut stmt = conn
            .prepare(
                "SELECT request_key, run_id, stage, subject, input_revision, state_json \
                 FROM dispatch_attempts WHERE attempt_id = ?1",
            )
            .map_err(db_err)?;
        let row = stmt
            .query_row([attempt_id.as_str()], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, i64>(4)?,
                    r.get::<_, String>(5)?,
                ))
            })
            .map_err(|e| match e {
                rusqlite::Error::QueryReturnedNoRows => rusqlite::Error::QueryReturnedNoRows,
                other => other,
            });
        match row {
            Ok((rk, run_id, stage, subject, input_rev, state_json)) => {
                let (state, provider_job_id, output_artifacts) = decode_attempt_state(&state_json)?;
                Ok(Some(AttemptRecord {
                    attempt_id: attempt_id.clone(),
                    request_key: RequestKey::new(rk).map_err(db_err)?,
                    run_id: RunId::new(run_id).map_err(db_err)?,
                    stage: StageId::new(stage).map_err(db_err)?,
                    subject: SubjectKey::new(subject).map_err(db_err)?,
                    input_revision: i64_to_rev(input_rev)?,
                    provider_job_id,
                    output_artifacts,
                    state,
                }))
            }
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(db_err(e)),
        }
    }

    fn attempt_ownership(att: &AttemptRecord) -> RequestOwnership {
        RequestOwnership {
            run_id: att.run_id.clone(),
            stage: att.stage.clone(),
            subject: att.subject.clone(),
            input_revision: att.input_revision,
        }
    }

    fn load_reservation_by_attempt(
        conn: &rusqlite::Connection,
        attempt_id: &AttemptId,
    ) -> Result<Option<SpendReservation>, RunStoreError> {
        let mut stmt = conn
            .prepare(
                "SELECT reservation_id, request_key, attempt_id, run_id, stage, subject, \
                 currency, reserved_minor, settled_minor, state FROM spend_reservations \
                 WHERE attempt_id = ?1",
            )
            .map_err(db_err)?;
        Self::reservation_from_stmt(&mut stmt, attempt_id.as_str())
    }
    fn load_reservation_by_id(
        conn: &rusqlite::Connection,
        reservation_id: &str,
    ) -> Result<Option<SpendReservation>, RunStoreError> {
        let mut stmt = conn
            .prepare(
                "SELECT reservation_id, request_key, attempt_id, run_id, stage, subject, \
                 currency, reserved_minor, settled_minor, state FROM spend_reservations \
                 WHERE reservation_id = ?1",
            )
            .map_err(db_err)?;
        Self::reservation_from_stmt(&mut stmt, reservation_id)
    }
    fn reservation_from_stmt(
        stmt: &mut rusqlite::Statement<'_>,
        value: &str,
    ) -> Result<Option<SpendReservation>, RunStoreError> {
        let row = stmt
            .query_row([value], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, String>(6)?,
                    r.get::<_, i64>(7)?,
                    r.get::<_, Option<i64>>(8)?,
                    r.get::<_, String>(9)?,
                ))
            })
            .map_err(|e| match e {
                rusqlite::Error::QueryReturnedNoRows => rusqlite::Error::QueryReturnedNoRows,
                other => other,
            });
        match row {
            Ok((res_id, rk, att, run_id, stage, subject, currency, reserved, settled, state)) => {
                let reservation_state =
                    match state.as_str() {
                        "Reserved" => ReservationState::Reserved,
                        "Released" => ReservationState::Released,
                        "UnknownOutcomeRetained" => ReservationState::UnknownOutcomeRetained,
                        "Settled" => ReservationState::Settled {
                            actual_minor: i64_to_minor(settled.ok_or_else(|| {
                                db_err("settled reservation missing settled_minor")
                            })?)?,
                        },
                        other => return Err(db_err(format!("stored reservation state {other}"))),
                    };
                Ok(Some(SpendReservation {
                    reservation_id: res_id,
                    request_key: RequestKey::new(rk).map_err(db_err)?,
                    attempt_id: AttemptId::new(att).map_err(db_err)?,
                    run_id: RunId::new(run_id).map_err(db_err)?,
                    stage: StageId::new(stage).map_err(db_err)?,
                    subject: SubjectKey::new(subject).map_err(db_err)?,
                    max_cost: CostEstimate {
                        amount_minor: i64_to_minor(reserved)?,
                        currency,
                    },
                    state: reservation_state,
                }))
            }
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(db_err(e)),
        }
    }

    fn fence(conn: &rusqlite::Connection, lease: &DispatchLease) -> Result<(), RunStoreError> {
        match Self::load_claim(conn, &lease.request_key)? {
            Some(active)
                if active.attempt_id == lease.attempt_id
                    && active.lease_token == lease.lease_token =>
            {
                if active.phase == ClaimPhase::Preparing && now_secs() >= active.lease_expires_at {
                    return Err(RunStoreError::ClaimConflict {
                        request_key: lease.request_key.clone(),
                        reason: "dispatch lease expired while Preparing".to_string(),
                    });
                }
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
        let record = Self::load_run_conn(conn, run_id)?;
        if !record.lifecycle().is_dispatchable() {
            return Err(RunStoreError::RunNotDispatchable {
                run_id: run_id.clone(),
                state: record.lifecycle(),
            });
        }
        Ok(record)
    }

    /// Apply a settlement inside the caller's transaction.
    /// Overage (actual > reserved): non-terminal runs latch to
    /// `OverageLatched`; already-terminal runs keep their lifecycle and
    /// record the overage flag instead.
    fn apply_settlement_conn(
        conn: &rusqlite::Connection,
        reservation_id: &str,
        target: ReservationState,
    ) -> Result<SpendReservation, RunStoreError> {
        let existing = Self::load_reservation_by_id(conn, reservation_id)?
            .ok_or_else(|| db_err(format!("unknown reservation {reservation_id}")))?;
        if existing.state == target {
            return Ok(existing);
        }
        if existing.state.is_terminal() {
            return Err(RunStoreError::SettlementConflict {
                reservation_id: reservation_id.to_string(),
            });
        }
        let overage = matches!(&target, ReservationState::Settled { actual_minor } if *actual_minor > existing.max_cost.amount_minor);
        if overage {
            let run_id = existing.run_id.clone();
            let current = Self::load_run_conn(conn, &run_id)?;
            if current.lifecycle().is_terminal() {
                conn.execute(
                    "UPDATE runs SET overage_recorded = 1 WHERE run_id = ?1",
                    [run_id.as_str()],
                )
                .map_err(db_err)?;
            } else if current.lifecycle() != RunLifecycle::OverageLatched {
                let next = current.revision().next().map_err(db_err)?;
                let rows = conn
                    .execute(
                        "UPDATE runs SET lifecycle = 'OverageLatched', revision = ?1, \
                     overage_recorded = 1 WHERE run_id = ?2 AND revision = ?3",
                        rusqlite::params![
                            rev_to_i64(next)?,
                            run_id.as_str(),
                            rev_to_i64(current.revision())?
                        ],
                    )
                    .map_err(db_err)?;
                if rows != 1 {
                    return Err(RunStoreError::Conflict {
                        expected: current.revision(),
                        actual: current.revision(),
                    });
                }
            } else {
                conn.execute(
                    "UPDATE runs SET overage_recorded = 1 WHERE run_id = ?1",
                    [run_id.as_str()],
                )
                .map_err(db_err)?;
            }
        }
        let settled_minor: Option<i64> = match &target {
            ReservationState::Settled { actual_minor } => Some(minor_to_i64(*actual_minor)?),
            _ => None,
        };
        conn.execute(
            "UPDATE spend_reservations SET state = ?1, settled_minor = ?2 \
             WHERE reservation_id = ?3",
            rusqlite::params![
                reservation_state_text(&target),
                settled_minor,
                reservation_id
            ],
        )
        .map_err(db_err)?;
        Self::load_reservation_by_id(conn, reservation_id)?
            .ok_or_else(|| db_err(format!("unknown reservation {reservation_id}")))
    }

    fn insert_run_conn(
        conn: &rusqlite::Connection,
        run: &NewRun,
    ) -> Result<RunRecord, RunStoreError> {
        conn.execute(
            "INSERT INTO runs (run_id, project_id, short_id, short_revision, \
             pinned_directory_revision, revision, status, lifecycle, \
             pinned_skill_refs, policy_ref, created_at_ms, overage_recorded) \
             VALUES (?1, ?2, ?3, ?4, ?5, 0, 'Pending', 'Active', ?6, ?7, ?8, 0)",
            rusqlite::params![
                run.run_id.as_str(),
                run.project_id.as_str(),
                run.short_id.as_str(),
                rev_to_i64(run.short_revision)?,
                rev_to_i64(run.pinned_directory_revision)?,
                encode_skills(&run.pinned_skill_refs),
                run.policy_ref.clone(),
                u64_to_i64(now_ms(), "created_at_ms")?,
            ],
        )
        .map_err(|e| {
            if is_unique_violation(&e) {
                RunStoreError::Conflict {
                    expected: Revision::new(0),
                    actual: Revision::new(0),
                }
            } else {
                db_err(e)
            }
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
            run.policy_ref.clone(),
        ))
    }

    fn load_project_conn(
        conn: &rusqlite::Connection,
        project_id: &ProjectId,
    ) -> Result<ProjectRecord, RunStoreError> {
        let mut stmt = conn
            .prepare(
                "SELECT project_id, owner_id, title, created_at_ms, latest_directory_rev \
                 FROM projects WHERE project_id = ?1",
            )
            .map_err(db_err)?;
        let row = stmt
            .query_row([project_id.as_str()], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, Option<i64>>(4)?,
                ))
            })
            .map_err(|e| match e {
                rusqlite::Error::QueryReturnedNoRows => RunStoreError::CatalogNotFound {
                    entity: "project".to_string(),
                    id: project_id.as_str().to_string(),
                },
                other => db_err(other),
            })?;
        Ok(ProjectRecord {
            project_id: ProjectId::new(row.0).map_err(db_err)?,
            owner_id: row.1,
            title: row.2,
            created_at_ms: i64_to_u64(row.3, "created_at_ms")?,
            latest_directory_rev: match row.4 {
                Some(v) => Some(i64_to_rev(v)?),
                None => None,
            },
        })
    }

    fn load_directory_revision_conn(
        conn: &rusqlite::Connection,
        project_id: &ProjectId,
        revision: Revision,
    ) -> Result<Option<DirectoryRevisionRecord>, RunStoreError> {
        let mut stmt = conn
            .prepare(
                "SELECT project_id, revision, content_hash, parent_revision, created_at_ms \
                 FROM project_directory_revisions WHERE project_id = ?1 AND revision = ?2",
            )
            .map_err(db_err)?;
        let row = stmt
            .query_row(
                rusqlite::params![project_id.as_str(), rev_to_i64(revision)?],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, Option<i64>>(3)?,
                        r.get::<_, i64>(4)?,
                    ))
                },
            )
            .map_err(|e| match e {
                rusqlite::Error::QueryReturnedNoRows => rusqlite::Error::QueryReturnedNoRows,
                other => other,
            });
        match row {
            Ok((pid, rev, hash, parent, created)) => Ok(Some(DirectoryRevisionRecord {
                project_id: ProjectId::new(pid).map_err(db_err)?,
                revision: i64_to_rev(rev)?,
                content_hash: ContentHash::new(hash).map_err(db_err)?,
                parent_revision: match parent {
                    Some(v) => Some(i64_to_rev(v)?),
                    None => None,
                },
                created_at_ms: i64_to_u64(created, "created_at_ms")?,
            })),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(db_err(e)),
        }
    }

    fn load_short_conn(
        conn: &rusqlite::Connection,
        short_id: &ShortId,
    ) -> Result<ShortRecord, RunStoreError> {
        let mut stmt = conn
            .prepare(
                "SELECT short_id, project_id, kind, title, fps, target_duration_frames, \
                 pinned_directory_rev, latest_short_rev, created_at_ms \
                 FROM shorts WHERE short_id = ?1",
            )
            .map_err(db_err)?;
        let row = stmt
            .query_row([short_id.as_str()], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, i64>(4)?,
                    r.get::<_, i64>(5)?,
                    r.get::<_, i64>(6)?,
                    r.get::<_, i64>(7)?,
                    r.get::<_, i64>(8)?,
                ))
            })
            .map_err(|e| match e {
                rusqlite::Error::QueryReturnedNoRows => RunStoreError::CatalogNotFound {
                    entity: "short".to_string(),
                    id: short_id.as_str().to_string(),
                },
                other => db_err(other),
            })?;
        Ok(ShortRecord {
            short_id: ShortId::new(row.0).map_err(db_err)?,
            project_id: ProjectId::new(row.1).map_err(db_err)?,
            kind: ShortKind::from_db(&row.2)?,
            title: row.3,
            fps: u32::try_from(row.4).map_err(|_| db_err("stored fps out of range"))?,
            target_duration_frames: u32::try_from(row.5)
                .map_err(|_| db_err("stored target_duration_frames out of range"))?,
            pinned_directory_rev: i64_to_rev(row.6)?,
            latest_short_rev: i64_to_rev(row.7)?,
            created_at_ms: i64_to_u64(row.8, "created_at_ms")?,
        })
    }

    fn load_short_revision_conn(
        conn: &rusqlite::Connection,
        short_id: &ShortId,
        revision: Revision,
    ) -> Result<Option<ShortRevisionRecord>, RunStoreError> {
        let mut stmt = conn
            .prepare(
                "SELECT short_id, revision, project_id, directory_rev, premise_hash, \
                 spec_hash, created_at_ms FROM short_revisions \
                 WHERE short_id = ?1 AND revision = ?2",
            )
            .map_err(db_err)?;
        let row = stmt
            .query_row(
                rusqlite::params![short_id.as_str(), rev_to_i64(revision)?],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, i64>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, String>(5)?,
                        r.get::<_, i64>(6)?,
                    ))
                },
            )
            .map_err(|e| match e {
                rusqlite::Error::QueryReturnedNoRows => rusqlite::Error::QueryReturnedNoRows,
                other => other,
            });
        match row {
            Ok((sid, rev, pid, dir_rev, premise, spec, created)) => Ok(Some(ShortRevisionRecord {
                short_id: ShortId::new(sid).map_err(db_err)?,
                project_id: ProjectId::new(pid).map_err(db_err)?,
                revision: i64_to_rev(rev)?,
                directory_rev: i64_to_rev(dir_rev)?,
                premise_hash: ContentHash::new(premise).map_err(db_err)?,
                spec_hash: ContentHash::new(spec).map_err(db_err)?,
                created_at_ms: i64_to_u64(created, "created_at_ms")?,
            })),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(db_err(e)),
        }
    }

    fn cross_project(
        project_id: &ProjectId,
        short_id: Option<&ShortId>,
        detail: impl Into<String>,
    ) -> RunStoreError {
        RunStoreError::CrossProjectReference {
            project_id: project_id.clone(),
            short_id: short_id.cloned(),
            detail: detail.into(),
        }
    }
}

#[allow(async_fn_in_trait)]
impl ProjectCatalogStore for LocalRunStore {
    async fn create_project(&self, project: NewProject) -> Result<ProjectRecord, RunStoreError> {
        if project.owner_id.trim().is_empty() {
            return Err(RunStoreError::DomainRejected {
                rule: "owner_id must be non-empty".to_string(),
            });
        }
        let mut inner = self.lock()?;
        let tx = inner
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(db_err)?;
        if let Ok(existing) = Self::load_project_conn(&tx, &project.project_id) {
            if existing.owner_id == project.owner_id
                && existing.title == project.title
                && existing.created_at_ms == project.created_at_ms
            {
                return Ok(existing);
            }
            return Err(RunStoreError::CatalogConflict {
                detail: format!(
                    "project {} already exists with different fields",
                    project.project_id
                ),
            });
        }
        tx.execute(
            "INSERT INTO projects (project_id, owner_id, title, created_at_ms, latest_directory_rev) \
             VALUES (?1, ?2, ?3, ?4, NULL)",
            rusqlite::params![
                project.project_id.as_str(),
                project.owner_id,
                project.title,
                u64_to_i64(project.created_at_ms, "created_at_ms")?
            ],
        )
        .map_err(|e| {
            if is_unique_violation(&e) {
                RunStoreError::CatalogConflict {
                    detail: format!("project {} already exists", project.project_id),
                }
            } else {
                db_err(e)
            }
        })?;
        tx.commit().map_err(db_err)?;
        Ok(ProjectRecord {
            project_id: project.project_id,
            owner_id: project.owner_id,
            title: project.title,
            created_at_ms: project.created_at_ms,
            latest_directory_rev: None,
        })
    }

    async fn load_project(&self, project_id: &ProjectId) -> Result<ProjectRecord, RunStoreError> {
        let inner = self.lock()?;
        Self::load_project_conn(&inner.conn, project_id)
    }

    async fn append_directory_revision(
        &self,
        revision: NewDirectoryRevision,
    ) -> Result<DirectoryRevisionRecord, RunStoreError> {
        let mut inner = self.lock()?;
        let tx = inner
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(db_err)?;
        Self::load_project_conn(&tx, &revision.project_id)?;
        if let Some(parent) = revision.parent_revision {
            if Self::load_directory_revision_conn(&tx, &revision.project_id, parent)?.is_none() {
                return Err(Self::cross_project(
                    &revision.project_id,
                    None,
                    format!("parent directory revision {parent:?} does not exist for this project"),
                ));
            }
        }
        if let Some(existing) =
            Self::load_directory_revision_conn(&tx, &revision.project_id, revision.revision)?
        {
            if existing.content_hash == revision.content_hash
                && existing.parent_revision == revision.parent_revision
                && existing.created_at_ms == revision.created_at_ms
            {
                return Ok(existing);
            }
            return Err(RunStoreError::CatalogConflict {
                detail: format!(
                    "directory revision {:?} of project {} is immutable and already exists with different content",
                    revision.revision, revision.project_id
                ),
            });
        }
        tx.execute(
            "INSERT INTO project_directory_revisions (project_id, revision, content_hash, parent_revision, created_at_ms) \
             VALUES (?1, ?2, ?3, ?4, ?5)",
            rusqlite::params![
                revision.project_id.as_str(),
                rev_to_i64(revision.revision)?,
                revision.content_hash.as_str(),
                match revision.parent_revision {
                    Some(v) => Some(rev_to_i64(v)?),
                    None => None,
                },
                u64_to_i64(revision.created_at_ms, "created_at_ms")?
            ],
        )
        .map_err(db_err)?;
        tx.execute(
            "UPDATE projects SET latest_directory_rev = CASE \
                 WHEN latest_directory_rev IS NULL OR latest_directory_rev < ?1 THEN ?1 \
                 ELSE latest_directory_rev END WHERE project_id = ?2",
            rusqlite::params![rev_to_i64(revision.revision)?, revision.project_id.as_str()],
        )
        .map_err(db_err)?;
        tx.commit().map_err(db_err)?;
        Ok(DirectoryRevisionRecord {
            project_id: revision.project_id,
            revision: revision.revision,
            content_hash: revision.content_hash,
            parent_revision: revision.parent_revision,
            created_at_ms: revision.created_at_ms,
        })
    }

    async fn load_directory_revision(
        &self,
        project_id: &ProjectId,
        revision: Revision,
    ) -> Result<DirectoryRevisionRecord, RunStoreError> {
        let inner = self.lock()?;
        Self::load_directory_revision_conn(&inner.conn, project_id, revision)?.ok_or_else(|| {
            RunStoreError::CatalogNotFound {
                entity: "directory_revision".to_string(),
                id: format!("{project_id}@{revision:?}"),
            }
        })
    }

    async fn create_short(&self, short: NewShort) -> Result<ShortRecord, RunStoreError> {
        if short.fps == 0 {
            return Err(RunStoreError::DomainRejected {
                rule: "fps must be > 0".to_string(),
            });
        }
        let max_frames = u64::from(short.fps) * 300;
        if short.target_duration_frames == 0 || u64::from(short.target_duration_frames) > max_frames
        {
            return Err(RunStoreError::DomainRejected {
                rule: format!(
                    "target_duration_frames must be in 1..={max_frames} for fps {}",
                    short.fps
                ),
            });
        }
        let mut inner = self.lock()?;
        let tx = inner
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(db_err)?;
        Self::load_project_conn(&tx, &short.project_id)?;
        if Self::load_directory_revision_conn(&tx, &short.project_id, short.pinned_directory_rev)?
            .is_none()
        {
            return Err(Self::cross_project(
                &short.project_id,
                Some(&short.short_id),
                format!(
                    "pinned directory revision {:?} does not exist for this project",
                    short.pinned_directory_rev
                ),
            ));
        }
        if let Ok(existing) = Self::load_short_conn(&tx, &short.short_id) {
            if existing.project_id == short.project_id
                && existing.kind == short.kind
                && existing.title == short.title
                && existing.fps == short.fps
                && existing.target_duration_frames == short.target_duration_frames
                && existing.pinned_directory_rev == short.pinned_directory_rev
                && existing.created_at_ms == short.created_at_ms
            {
                return Ok(existing);
            }
            return Err(RunStoreError::CatalogConflict {
                detail: format!(
                    "short {} already exists with different fields",
                    short.short_id
                ),
            });
        }
        tx.execute(
            "INSERT INTO shorts (short_id, project_id, kind, title, fps, \
             target_duration_frames, pinned_directory_rev, latest_short_rev, created_at_ms) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 0, ?8)",
            rusqlite::params![
                short.short_id.as_str(),
                short.project_id.as_str(),
                short.kind.as_str(),
                short.title,
                i64::from(short.fps),
                i64::from(short.target_duration_frames),
                rev_to_i64(short.pinned_directory_rev)?,
                u64_to_i64(short.created_at_ms, "created_at_ms")?
            ],
        )
        .map_err(|e| {
            if is_unique_violation(&e) {
                RunStoreError::CatalogConflict {
                    detail: format!("short {} already exists", short.short_id),
                }
            } else {
                db_err(e)
            }
        })?;
        tx.commit().map_err(db_err)?;
        Ok(ShortRecord {
            short_id: short.short_id,
            project_id: short.project_id,
            kind: short.kind,
            title: short.title,
            fps: short.fps,
            target_duration_frames: short.target_duration_frames,
            pinned_directory_rev: short.pinned_directory_rev,
            latest_short_rev: Revision::new(0),
            created_at_ms: short.created_at_ms,
        })
    }

    async fn load_short(&self, short_id: &ShortId) -> Result<ShortRecord, RunStoreError> {
        let inner = self.lock()?;
        Self::load_short_conn(&inner.conn, short_id)
    }

    async fn append_short_revision(
        &self,
        revision: NewShortRevision,
    ) -> Result<ShortRevisionRecord, RunStoreError> {
        let mut inner = self.lock()?;
        let tx = inner
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(db_err)?;
        let short = Self::load_short_conn(&tx, &revision.short_id)?;
        if short.project_id != revision.project_id {
            return Err(Self::cross_project(
                &revision.project_id,
                Some(&revision.short_id),
                format!(
                    "short {} belongs to project {}",
                    revision.short_id, short.project_id
                ),
            ));
        }
        if Self::load_directory_revision_conn(&tx, &revision.project_id, revision.directory_rev)?
            .is_none()
        {
            return Err(Self::cross_project(
                &revision.project_id,
                Some(&revision.short_id),
                format!(
                    "directory revision {:?} does not exist for this project",
                    revision.directory_rev
                ),
            ));
        }
        if let Some(existing) =
            Self::load_short_revision_conn(&tx, &revision.short_id, revision.revision)?
        {
            if existing.project_id == revision.project_id
                && existing.directory_rev == revision.directory_rev
                && existing.premise_hash == revision.premise_hash
                && existing.spec_hash == revision.spec_hash
                && existing.created_at_ms == revision.created_at_ms
            {
                return Ok(existing);
            }
            return Err(RunStoreError::CatalogConflict {
                detail: format!(
                    "short revision {:?} of {} is immutable and already exists with different content",
                    revision.revision, revision.short_id
                ),
            });
        }
        tx.execute(
            "INSERT INTO short_revisions (short_id, revision, project_id, directory_rev, premise_hash, spec_hash, created_at_ms) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            rusqlite::params![
                revision.short_id.as_str(),
                rev_to_i64(revision.revision)?,
                revision.project_id.as_str(),
                rev_to_i64(revision.directory_rev)?,
                revision.premise_hash.as_str(),
                revision.spec_hash.as_str(),
                u64_to_i64(revision.created_at_ms, "created_at_ms")?
            ],
        )
        .map_err(db_err)?;
        tx.execute(
            "UPDATE shorts SET latest_short_rev = CASE \
                 WHEN latest_short_rev < ?1 THEN ?1 ELSE latest_short_rev END \
             WHERE short_id = ?2",
            rusqlite::params![rev_to_i64(revision.revision)?, revision.short_id.as_str()],
        )
        .map_err(db_err)?;
        tx.commit().map_err(db_err)?;
        Ok(ShortRevisionRecord {
            short_id: revision.short_id,
            project_id: revision.project_id,
            revision: revision.revision,
            directory_rev: revision.directory_rev,
            premise_hash: revision.premise_hash,
            spec_hash: revision.spec_hash,
            created_at_ms: revision.created_at_ms,
        })
    }

    async fn load_short_revision(
        &self,
        short_id: &ShortId,
        revision: Revision,
    ) -> Result<ShortRevisionRecord, RunStoreError> {
        let inner = self.lock()?;
        Self::load_short_revision_conn(&inner.conn, short_id, revision)?.ok_or_else(|| {
            RunStoreError::CatalogNotFound {
                entity: "short_revision".to_string(),
                id: format!("{short_id}@{revision:?}"),
            }
        })
    }

    async fn create_scoped_run(&self, run: NewRun) -> Result<RunRecord, RunStoreError> {
        let mut inner = self.lock()?;
        let tx = inner
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(db_err)?;
        Self::load_project_conn(&tx, &run.project_id)?;
        let short = Self::load_short_conn(&tx, &run.short_id)?;
        if short.project_id != run.project_id {
            return Err(Self::cross_project(
                &run.project_id,
                Some(&run.short_id),
                format!(
                    "short {} belongs to project {}",
                    run.short_id, short.project_id
                ),
            ));
        }
        if Self::load_directory_revision_conn(&tx, &run.project_id, run.pinned_directory_revision)?
            .is_none()
        {
            return Err(Self::cross_project(
                &run.project_id,
                Some(&run.short_id),
                format!(
                    "pinned directory revision {:?} does not exist for this project",
                    run.pinned_directory_revision
                ),
            ));
        }
        let short_rev = Self::load_short_revision_conn(&tx, &run.short_id, run.short_revision)?
            .ok_or_else(|| {
                Self::cross_project(
                    &run.project_id,
                    Some(&run.short_id),
                    format!(
                        "short revision {:?} does not exist for this short",
                        run.short_revision
                    ),
                )
            })?;
        if short_rev.project_id != run.project_id
            || short_rev.directory_rev != run.pinned_directory_revision
        {
            return Err(Self::cross_project(
                &run.project_id,
                Some(&run.short_id),
                "short revision directory pin does not match the run pinned directory revision",
            ));
        }
        let record = Self::insert_run_conn(&tx, &run)?;
        tx.commit().map_err(db_err)?;
        Ok(record)
    }
}

#[allow(async_fn_in_trait)]
impl RunStore for LocalRunStore {
    async fn create_run(&self, run: NewRun) -> Result<RunRecord, RunStoreError> {
        let mut inner = self.lock()?;
        let tx = inner
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(db_err)?;
        // Legacy permissive creation (no catalog rows required), but a
        // catalogued short can never be bound to a different project.
        if let Ok(short) = Self::load_short_conn(&tx, &run.short_id) {
            if short.project_id != run.project_id {
                return Err(Self::cross_project(
                    &run.project_id,
                    Some(&run.short_id),
                    format!(
                        "short {} belongs to project {}",
                        run.short_id, short.project_id
                    ),
                ));
            }
        }
        let record = Self::insert_run_conn(&tx, &run)?;
        tx.commit().map_err(db_err)?;
        Ok(record)
    }

    async fn load_run(&self, run_id: &RunId) -> Result<RunRecord, RunStoreError> {
        let inner = self.lock()?;
        Self::load_run_conn(&inner.conn, run_id)
    }

    async fn transition_run_lifecycle(
        &self,
        run_id: &RunId,
        expected_rev: Revision,
        new_lifecycle: RunLifecycle,
    ) -> Result<RunRecord, RunStoreError> {
        let mut inner = self.lock()?;
        let tx = inner
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(db_err)?;
        let current = Self::load_run_conn(&tx, run_id)?;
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
        let rows = tx
            .execute(
                "UPDATE runs SET lifecycle = ?1, revision = ?2 WHERE run_id = ?3 AND revision = ?4",
                rusqlite::params![
                    lifecycle_text(new_lifecycle),
                    rev_to_i64(next)?,
                    run_id.as_str(),
                    rev_to_i64(expected_rev)?
                ],
            )
            .map_err(db_err)?;
        if rows != 1 {
            return Err(RunStoreError::Conflict {
                expected: expected_rev,
                actual: current.revision(),
            });
        }
        tx.commit().map_err(db_err)?;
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
            current.policy_ref().to_string(),
        ))
    }

    async fn commit_checkpoint(
        &self,
        commit: CheckpointCommit,
    ) -> Result<CommittedCheckpoint, RunStoreError> {
        let mut inner = self.lock()?;
        let tx = inner
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(db_err)?;
        // The owning run must exist; a checkpoint for a non-existent run
        // is rejected with NotFound before any write.
        let current = Self::load_run_conn(&tx, &commit.run_id)?;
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
        // Every referenced request key must belong to this run: a key
        // owned by another run (or a catalogued short of another
        // project) rejects the checkpoint as a cross-project reference.
        for key in &commit.checkpoint.request_keys {
            let owner_run = Self::load_claim(&tx, key)?
                .map(|l| l.ownership.run_id)
                .or_else(|| {
                    let mut stmt = tx
                        .prepare(
                            "SELECT run_id FROM completed_requests \
                             WHERE request_key = ?1",
                        )
                        .ok()?;
                    stmt.query_row([key.as_str()], |r| r.get::<_, String>(0))
                        .ok()
                        .and_then(|s| RunId::new(s).ok())
                })
                .or_else(|| {
                    let mut stmt = tx
                        .prepare(
                            "SELECT run_id FROM dispatch_attempts \
                             WHERE request_key = ?1 LIMIT 1",
                        )
                        .ok()?;
                    stmt.query_row([key.as_str()], |r| r.get::<_, String>(0))
                        .ok()
                        .and_then(|s| RunId::new(s).ok())
                });
            if let Some(owner) = owner_run {
                if owner != commit.run_id {
                    return Err(Self::cross_project(
                        current.project_id(),
                        Some(current.short_id()),
                        format!(
                            "checkpoint request key {key} belongs to run {owner}, not {}",
                            commit.run_id
                        ),
                    ));
                }
            }
        }
        // If the run's short is catalogued, its stored project must also
        // agree with the run's project (defense in depth against rows
        // written before catalog enforcement).
        if let Ok(short) = Self::load_short_conn(&tx, current.short_id()) {
            if short.project_id != *current.project_id() {
                return Err(Self::cross_project(
                    current.project_id(),
                    Some(current.short_id()),
                    format!(
                        "short {} belongs to project {}",
                        current.short_id(),
                        short.project_id
                    ),
                ));
            }
        }
        let cp = &commit.checkpoint;
        let keys = encode_str_list(
            &cp.request_keys
                .iter()
                .map(|k| k.as_str().to_string())
                .collect::<Vec<_>>(),
        );
        let next = current.revision().next().map_err(db_err)?;
        let rows = tx
            .execute(
                "UPDATE runs SET revision = ?1, status = ?2 \
                 WHERE run_id = ?3 AND revision = ?4 AND lifecycle = 'Active'",
                rusqlite::params![
                    rev_to_i64(next)?,
                    status_text(cp.status),
                    commit.run_id.as_str(),
                    rev_to_i64(commit.expected_revision)?
                ],
            )
            .map_err(db_err)?;
        if rows != 1 {
            return Err(RunStoreError::Conflict {
                expected: commit.expected_revision,
                actual: current.revision(),
            });
        }
        tx.execute(
            "INSERT OR REPLACE INTO checkpoints (run_id, stage, subject, input_revision, \
             output_refs, status, request_keys) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            rusqlite::params![
                cp.run_id.as_str(),
                cp.stage.as_str(),
                cp.subject.as_str(),
                rev_to_i64(cp.input_revision)?,
                encode_refs(&cp.output_refs),
                status_text(cp.status),
                keys,
            ],
        )
        .map_err(db_err)?;
        tx.commit().map_err(db_err)?;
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
                "SELECT input_revision, output_refs, status, request_keys \
                 FROM checkpoints WHERE run_id = ?1 AND stage = ?2 AND subject = ?3",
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
                    input_revision: i64_to_rev(input_rev)?,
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
        let tx = inner
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(db_err)?;
        let mut existing_owner = Self::load_claim(&tx, key)?.map(|lease| lease.ownership);
        if existing_owner.is_none() {
            existing_owner = Self::query_attempt_key_owner(&tx, key)?;
        }
        if existing_owner.is_none() {
            existing_owner = Self::query_completed_key_owner(&tx, key)?;
        }
        if let Some(existing) = &existing_owner {
            if *existing != *ownership {
                return Err(RunStoreError::KeyOwnershipMismatch {
                    request_key: key.clone(),
                    existing: existing.clone(),
                    presented: ownership.clone(),
                });
            }
        }
        Self::gate_active(&tx, &ownership.run_id)?;
        // Completed replay survives restart via completed_requests.
        {
            let mut stmt = tx
                .prepare(
                    "SELECT attempt_id, output_artifacts_enc FROM completed_requests \
                     WHERE request_key = ?1",
                )
                .map_err(db_err)?;
            let row = stmt
                .query_row([key.as_str()], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                })
                .map_err(|e| match e {
                    rusqlite::Error::QueryReturnedNoRows => rusqlite::Error::QueryReturnedNoRows,
                    other => other,
                });
            match row {
                Ok((done_attempt, enc)) => {
                    return Ok(DispatchClaim::AlreadyCompleted {
                        attempt_id: AttemptId::new(done_attempt).map_err(db_err)?,
                        output_artifacts: decode_refs(&enc)?,
                    });
                }
                Err(rusqlite::Error::QueryReturnedNoRows) => {}
                Err(e) => return Err(db_err(e)),
            }
        }
        let now = now_secs();
        if let Some(active) = Self::load_claim(&tx, key)? {
            let expired = active.lease_expires_at <= now;
            if active.phase == ClaimPhase::Preparing && expired {
                tx.execute(
                    "UPDATE spend_reservations SET state = 'Released' \
                     WHERE attempt_id = ?1 AND state = 'Reserved'",
                    [active.attempt_id.as_str()],
                )
                .map_err(db_err)?;
                tx.execute(
                    "DELETE FROM dispatch_claims WHERE request_key = ?1",
                    [key.as_str()],
                )
                .map_err(db_err)?;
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
        tx.execute(
            "INSERT INTO lease_counters (request_key, counter) VALUES (?1, 1) \
             ON CONFLICT(request_key) DO UPDATE SET counter = counter + 1",
            [key.as_str()],
        )
        .map_err(db_err)?;
        let counter: i64 = tx
            .query_row(
                "SELECT counter FROM lease_counters WHERE request_key = ?1",
                [key.as_str()],
                |r| r.get(0),
            )
            .map_err(db_err)?;
        let expires = now.saturating_add(if lease_ttl_secs == 0 {
            300
        } else {
            lease_ttl_secs
        });
        let lease = DispatchLease {
            request_key: key.clone(),
            ownership: ownership.clone(),
            attempt_id: attempt_id.clone(),
            lease_token: LeaseToken::new(i64_to_u64(counter, "lease counter")?),
            owner: owner.clone(),
            lease_expires_at: expires,
            phase: ClaimPhase::Preparing,
        };
        tx.execute(
            "INSERT INTO dispatch_claims (request_key, lease_token, run_id, stage, subject, \
             input_revision, attempt_id, owner, phase, expires_at_ms) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'Preparing', ?9)",
            rusqlite::params![
                key.as_str(),
                u64_to_i64(lease.lease_token.value(), "lease token")?,
                ownership.run_id.as_str(),
                ownership.stage.as_str(),
                ownership.subject.as_str(),
                rev_to_i64(ownership.input_revision)?,
                attempt_id.as_str(),
                owner.as_str(),
                u64_to_i64(expires.saturating_mul(1000), "lease expiry")?
            ],
        )
        .map_err(db_err)?;
        tx.commit().map_err(db_err)?;
        Ok(DispatchClaim::Acquired(lease))
    }

    async fn record_attempt(
        &self,
        lease: &DispatchLease,
        attempt: AttemptRecord,
    ) -> Result<AttemptRecord, RunStoreError> {
        let mut inner = self.lock()?;
        let tx = inner
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(db_err)?;
        Self::fence(&tx, lease)?;
        let attempt_owner = Self::attempt_ownership(&attempt);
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
        let active = Self::load_claim(&tx, &lease.request_key)?
            .ok_or_else(|| db_err("dispatch claim missing"))?;
        if active.phase != ClaimPhase::Preparing {
            return Err(RunStoreError::ClaimConflict {
                request_key: lease.request_key.clone(),
                reason: "record_attempt requires a Preparing claim".to_string(),
            });
        }
        if Self::load_attempt_conn(&tx, &attempt.attempt_id)?.is_some() {
            return Err(RunStoreError::ClaimConflict {
                request_key: lease.request_key.clone(),
                reason: "attempt already recorded".to_string(),
            });
        }
        let now = u64_to_i64(now_ms(), "timestamp")?;
        tx.execute(
            "INSERT INTO dispatch_attempts (attempt_id, request_key, run_id, stage, subject, \
             input_revision, state_json, created_at_ms, updated_at_ms) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8)",
            rusqlite::params![
                attempt.attempt_id.as_str(),
                attempt.request_key.as_str(),
                attempt.run_id.as_str(),
                attempt.stage.as_str(),
                attempt.subject.as_str(),
                rev_to_i64(attempt.input_revision)?,
                encode_attempt(&attempt),
                now
            ],
        )
        .map_err(db_err)?;
        tx.commit().map_err(db_err)?;
        Ok(attempt)
    }

    async fn mark_dispatched(&self, lease: &DispatchLease) -> Result<(), RunStoreError> {
        let mut inner = self.lock()?;
        let tx = inner
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(db_err)?;
        Self::fence(&tx, lease)?;
        let active = Self::load_claim(&tx, &lease.request_key)?
            .ok_or_else(|| db_err("dispatch claim missing"))?;
        if active.phase == ClaimPhase::Dispatched {
            return Err(RunStoreError::ClaimConflict {
                request_key: lease.request_key.clone(),
                reason: "claim already dispatched".to_string(),
            });
        }
        let intent_recorded = Self::load_attempt_conn(&tx, &lease.attempt_id)?.is_some_and(|a| {
            a.request_key == lease.request_key
                && a.run_id == lease.ownership.run_id
                && a.stage == lease.ownership.stage
                && a.subject == lease.ownership.subject
                && a.input_revision == lease.ownership.input_revision
                && a.state == AttemptState::IntentRecorded
        });
        if !intent_recorded {
            return Err(RunStoreError::ClaimConflict {
                request_key: lease.request_key.clone(),
                reason: "mark_dispatched requires a recorded IntentRecorded attempt".to_string(),
            });
        }
        let reserved =
            Self::load_reservation_by_attempt(&tx, &lease.attempt_id)?.is_some_and(|r| {
                r.request_key == lease.request_key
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
        Self::gate_active(&tx, &lease.ownership.run_id)?;
        tx.execute(
            "UPDATE dispatch_claims SET phase = 'Dispatched' WHERE request_key = ?1",
            [lease.request_key.as_str()],
        )
        .map_err(db_err)?;
        let att = Self::load_attempt_conn(&tx, &lease.attempt_id)?
            .ok_or_else(|| db_err("attempt not recorded"))?;
        let mut updated = att;
        updated.state = AttemptState::Dispatched;
        tx.execute(
            "UPDATE dispatch_attempts SET state_json = ?1, updated_at_ms = ?2 \
             WHERE attempt_id = ?3",
            rusqlite::params![
                encode_attempt(&updated),
                u64_to_i64(now_ms(), "timestamp")?,
                lease.attempt_id.as_str()
            ],
        )
        .map_err(db_err)?;
        tx.commit().map_err(db_err)?;
        Ok(())
    }

    async fn release_undispatched_claim(&self, lease: &DispatchLease) -> Result<(), RunStoreError> {
        let mut inner = self.lock()?;
        let tx = inner
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(db_err)?;
        Self::fence(&tx, lease)?;
        let active = Self::load_claim(&tx, &lease.request_key)?
            .ok_or_else(|| db_err("dispatch claim missing"))?;
        if active.phase != ClaimPhase::Preparing {
            return Err(RunStoreError::ClaimConflict {
                request_key: lease.request_key.clone(),
                reason: "only a Preparing claim can be released undispatched".to_string(),
            });
        }
        tx.execute(
            "UPDATE spend_reservations SET state = 'Released' \
             WHERE attempt_id = ?1 AND state = 'Reserved'",
            [lease.attempt_id.as_str()],
        )
        .map_err(db_err)?;
        tx.execute(
            "DELETE FROM dispatch_claims WHERE request_key = ?1",
            [lease.request_key.as_str()],
        )
        .map_err(db_err)?;
        tx.commit().map_err(db_err)?;
        Ok(())
    }

    async fn update_attempt(
        &self,
        lease: &DispatchLease,
        outcome: AttemptOutcome,
    ) -> Result<AttemptRecord, RunStoreError> {
        let mut inner = self.lock()?;
        let tx = inner
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(db_err)?;
        Self::fence(&tx, lease)?;
        {
            let mut stmt = tx
                .prepare("SELECT COUNT(*) FROM reconciliations WHERE attempt_id = ?1")
                .map_err(db_err)?;
            let count: i64 = stmt
                .query_row([lease.attempt_id.as_str()], |r| r.get(0))
                .map_err(db_err)?;
            if count > 0 {
                return Err(RunStoreError::ClaimConflict {
                    request_key: lease.request_key.clone(),
                    reason: "attempt already reconciled".to_string(),
                });
            }
        }
        let active = Self::load_claim(&tx, &lease.request_key)?
            .ok_or_else(|| db_err("dispatch claim missing"))?;
        if active.phase != ClaimPhase::Dispatched {
            return Err(RunStoreError::ClaimConflict {
                request_key: lease.request_key.clone(),
                reason: "update_attempt requires a Dispatched claim".to_string(),
            });
        }
        let mut att = Self::load_attempt_conn(&tx, &lease.attempt_id)?
            .ok_or_else(|| db_err("attempt not recorded"))?;
        if att.state != AttemptState::Dispatched {
            return Err(RunStoreError::ClaimConflict {
                request_key: lease.request_key.clone(),
                reason: format!(
                    "attempt is not in a dispatchable in-flight state: {:?}",
                    att.state
                ),
            });
        }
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
        tx.execute(
            "UPDATE dispatch_attempts SET state_json = ?1, updated_at_ms = ?2 \
             WHERE attempt_id = ?3",
            rusqlite::params![
                encode_attempt(&att),
                u64_to_i64(now_ms(), "timestamp")?,
                lease.attempt_id.as_str()
            ],
        )
        .map_err(db_err)?;
        match &outcome {
            AttemptOutcome::Succeeded {
                output_artifacts, ..
            } => {
                tx.execute(
                    "DELETE FROM dispatch_claims WHERE request_key = ?1",
                    [lease.request_key.as_str()],
                )
                .map_err(db_err)?;
                tx.execute(
                    "INSERT OR REPLACE INTO completed_requests (request_key, run_id, stage, \
                     subject, input_revision, attempt_id, output_artifacts_enc) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    rusqlite::params![
                        lease.request_key.as_str(),
                        lease.ownership.run_id.as_str(),
                        lease.ownership.stage.as_str(),
                        lease.ownership.subject.as_str(),
                        rev_to_i64(lease.ownership.input_revision)?,
                        lease.attempt_id.as_str(),
                        encode_refs(output_artifacts)
                    ],
                )
                .map_err(db_err)?;
            }
            AttemptOutcome::Failed { .. } => {
                tx.execute(
                    "DELETE FROM dispatch_claims WHERE request_key = ?1",
                    [lease.request_key.as_str()],
                )
                .map_err(db_err)?;
            }
            AttemptOutcome::UnknownOutcome { .. } => {}
        }
        tx.commit().map_err(db_err)?;
        Ok(att)
    }

    async fn reconcile_unknown_attempt(
        &self,
        key: &RequestKey,
        attempt_id: &AttemptId,
        resolution: ReconciliationResolution,
    ) -> Result<ReconciliationRecord, RunStoreError> {
        let mut inner = self.lock()?;
        let tx = inner
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(db_err)?;
        {
            let mut stmt = tx
                .prepare(
                    "SELECT request_key, resolution_enc FROM reconciliations \
                     WHERE attempt_id = ?1",
                )
                .map_err(db_err)?;
            let row = stmt
                .query_row([attempt_id.as_str()], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                })
                .map_err(|e| match e {
                    rusqlite::Error::QueryReturnedNoRows => rusqlite::Error::QueryReturnedNoRows,
                    other => other,
                });
            match row {
                Ok((existing_key, enc)) => {
                    if existing_key == key.as_str() && decode_resolution(&enc)? == resolution {
                        drop(stmt);
                        // Heal attempts reconciled before their resolved
                        // state was recorded on dispatch_attempts.
                        if let Some(mut a) = Self::load_attempt_conn(&tx, attempt_id)? {
                            let target_state = match &resolution {
                                ReconciliationResolution::ConfirmedSuccess {
                                    artifact_refs,
                                    ..
                                } => {
                                    a.output_artifacts = artifact_refs.clone();
                                    AttemptState::Succeeded
                                }
                                ReconciliationResolution::ConfirmedNotExecuted
                                | ReconciliationResolution::ConfirmedFailed { .. } => {
                                    AttemptState::Failed
                                }
                            };
                            if a.state != target_state {
                                a.state = target_state;
                                tx.execute(
                                    "UPDATE dispatch_attempts SET state_json = ?1, \
                                     updated_at_ms = ?2 WHERE attempt_id = ?3",
                                    rusqlite::params![
                                        encode_attempt(&a),
                                        u64_to_i64(now_ms(), "timestamp")?,
                                        attempt_id.as_str()
                                    ],
                                )
                                .map_err(db_err)?;
                                tx.commit().map_err(db_err)?;
                            }
                        }
                        return Ok(ReconciliationRecord {
                            request_key: key.clone(),
                            attempt_id: attempt_id.clone(),
                            resolution,
                        });
                    }
                    return Err(RunStoreError::ReconciliationConflict {
                        request_key: key.clone(),
                        attempt_id: attempt_id.clone(),
                    });
                }
                Err(rusqlite::Error::QueryReturnedNoRows) => {}
                Err(e) => return Err(db_err(e)),
            }
        }
        let att = Self::load_attempt_conn(&tx, attempt_id)?;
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
        let target = match &resolution {
            ReconciliationResolution::ConfirmedSuccess { settled_minor, .. } => {
                Some(ReservationState::Settled {
                    actual_minor: *settled_minor,
                })
            }
            ReconciliationResolution::ConfirmedFailed {
                actual_minor: Some(actual),
                ..
            } => Some(ReservationState::Settled {
                actual_minor: *actual,
            }),
            ReconciliationResolution::ConfirmedFailed { .. }
            | ReconciliationResolution::ConfirmedNotExecuted => Some(ReservationState::Released),
        };
        if let Some(target_state) = target {
            if let Some(res) = Self::load_reservation_by_attempt(&tx, attempt_id)? {
                Self::apply_settlement_conn(&tx, &res.reservation_id, target_state)?;
            }
        }
        tx.execute(
            "INSERT INTO reconciliations (attempt_id, request_key, resolution_enc, recorded_at_ms) \
             VALUES (?1, ?2, ?3, ?4)",
            rusqlite::params![
                attempt_id.as_str(),
                key.as_str(),
                encode_resolution(&resolution),
                u64_to_i64(now_ms(), "timestamp")?
            ],
        )
        .map_err(db_err)?;
        match &resolution {
            ReconciliationResolution::ConfirmedSuccess { artifact_refs, .. } => {
                tx.execute(
                    "DELETE FROM dispatch_claims WHERE request_key = ?1",
                    [key.as_str()],
                )
                .map_err(db_err)?;
                tx.execute(
                    "INSERT OR REPLACE INTO completed_requests (request_key, run_id, stage, \
                     subject, input_revision, attempt_id, output_artifacts_enc) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    rusqlite::params![
                        key.as_str(),
                        att.as_ref()
                            .map_or("".to_string(), |a| a.run_id.as_str().to_string()),
                        att.as_ref()
                            .map_or("".to_string(), |a| a.stage.as_str().to_string()),
                        att.as_ref()
                            .map_or("".to_string(), |a| a.subject.as_str().to_string()),
                        rev_to_i64(att.as_ref().map_or(Revision::new(0), |a| a.input_revision))?,
                        attempt_id.as_str(),
                        encode_refs(artifact_refs)
                    ],
                )
                .map_err(db_err)?;
                if let Some(mut a) = att.clone() {
                    a.state = AttemptState::Succeeded;
                    a.output_artifacts = artifact_refs.clone();
                    tx.execute(
                        "UPDATE dispatch_attempts SET state_json = ?1, updated_at_ms = ?2 \
                         WHERE attempt_id = ?3",
                        rusqlite::params![
                            encode_attempt(&a),
                            u64_to_i64(now_ms(), "timestamp")?,
                            attempt_id.as_str()
                        ],
                    )
                    .map_err(db_err)?;
                }
            }
            ReconciliationResolution::ConfirmedNotExecuted
            | ReconciliationResolution::ConfirmedFailed { .. } => {
                tx.execute(
                    "DELETE FROM dispatch_claims WHERE request_key = ?1",
                    [key.as_str()],
                )
                .map_err(db_err)?;
                // Record the confirmed resolution on the attempt itself so
                // list_attempts never leaves it looking UnknownOutcome.
                if let Some(mut a) = att.clone() {
                    a.state = AttemptState::Failed;
                    tx.execute(
                        "UPDATE dispatch_attempts SET state_json = ?1, updated_at_ms = ?2 \
                         WHERE attempt_id = ?3",
                        rusqlite::params![
                            encode_attempt(&a),
                            u64_to_i64(now_ms(), "timestamp")?,
                            attempt_id.as_str()
                        ],
                    )
                    .map_err(db_err)?;
                }
            }
        }
        tx.commit().map_err(db_err)?;
        Ok(ReconciliationRecord {
            request_key: key.clone(),
            attempt_id: attempt_id.clone(),
            resolution,
        })
    }

    async fn list_attempts(
        &self,
        run_id: &RunId,
        request_key: &RequestKey,
    ) -> Result<Vec<AttemptRecord>, RunStoreError> {
        let inner = self.lock()?;
        let mut stmt = inner
            .conn
            .prepare(
                "SELECT attempt_id FROM dispatch_attempts \
                 WHERE run_id = ?1 AND request_key = ?2 \
                 ORDER BY created_at_ms, attempt_id",
            )
            .map_err(db_err)?;
        let ids: Vec<String> = stmt
            .query_map(
                rusqlite::params![run_id.as_str(), request_key.as_str()],
                |r| r.get(0),
            )
            .map_err(db_err)?
            .collect::<Result<_, _>>()
            .map_err(db_err)?;
        let mut out = Vec::new();
        for id in ids {
            let attempt_id = AttemptId::new(id).map_err(db_err)?;
            if let Some(a) = Self::load_attempt_conn(&inner.conn, &attempt_id)? {
                out.push(a);
            }
        }
        Ok(out)
    }

    async fn reserve_spend(
        &self,
        lease: &DispatchLease,
        reservation: NewSpendReservation,
    ) -> Result<SpendReservation, RunStoreError> {
        let mut inner = self.lock()?;
        let tx = inner
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(db_err)?;
        Self::fence(&tx, lease)?;
        let active = Self::load_claim(&tx, &lease.request_key)?
            .ok_or_else(|| db_err("dispatch claim missing"))?;
        if active.phase != ClaimPhase::Preparing {
            return Err(RunStoreError::ClaimConflict {
                request_key: lease.request_key.clone(),
                reason: "reserve_spend requires a Preparing claim".to_string(),
            });
        }
        if let Some(existing) = Self::load_reservation_by_id(&tx, &reservation.reservation_id)? {
            if existing.attempt_id == lease.attempt_id
                && existing.max_cost.amount_minor == reservation.amount_minor
                && existing.max_cost.currency == reservation.currency
            {
                return Ok(existing);
            }
            return Err(RunStoreError::ReservationConflict {
                reservation_id: reservation.reservation_id.clone(),
                existing_attempt_id: existing.attempt_id.clone(),
                presented_attempt_id: lease.attempt_id.clone(),
            });
        }
        if let Some(existing) = Self::load_reservation_by_attempt(&tx, &lease.attempt_id)? {
            return Err(RunStoreError::ReservationConflict {
                reservation_id: reservation.reservation_id.clone(),
                existing_attempt_id: existing.attempt_id.clone(),
                presented_attempt_id: lease.attempt_id.clone(),
            });
        }
        tx.execute(
            "INSERT INTO spend_reservations (attempt_id, reservation_id, request_key, run_id, \
             stage, subject, currency, reserved_minor, settled_minor, state) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, NULL, 'Reserved')",
            rusqlite::params![
                lease.attempt_id.as_str(),
                reservation.reservation_id,
                lease.request_key.as_str(),
                lease.ownership.run_id.as_str(),
                lease.ownership.stage.as_str(),
                lease.ownership.subject.as_str(),
                reservation.currency,
                minor_to_i64(reservation.amount_minor)?
            ],
        )
        .map_err(db_err)?;
        let stored = Self::load_reservation_by_id(&tx, &reservation.reservation_id)?
            .ok_or_else(|| db_err("reservation insert vanished"))?;
        tx.commit().map_err(db_err)?;
        Ok(stored)
    }

    async fn settle_spend(
        &self,
        reservation_id: &str,
        settlement: SpendSettlement,
    ) -> Result<SpendReservation, RunStoreError> {
        let mut inner = self.lock()?;
        let tx = inner
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(db_err)?;
        let existing = Self::load_reservation_by_id(&tx, reservation_id)?
            .ok_or_else(|| db_err(format!("unknown reservation {reservation_id}")))?;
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
        if matches!(settlement, SpendSettlement::Released) {
            let reconciled_not_executed = {
                let mut stmt = tx
                    .prepare(
                        "SELECT resolution_enc FROM reconciliations \
                         WHERE attempt_id = ?1",
                    )
                    .map_err(db_err)?;
                let row = stmt
                    .query_row([existing.attempt_id.as_str()], |r| r.get::<_, String>(0))
                    .map_err(|e| match e {
                        rusqlite::Error::QueryReturnedNoRows => {
                            rusqlite::Error::QueryReturnedNoRows
                        }
                        other => other,
                    });
                match row {
                    Ok(enc) => decode_resolution(&enc)
                        .is_ok_and(|r| matches!(r, ReconciliationResolution::ConfirmedNotExecuted)),
                    Err(rusqlite::Error::QueryReturnedNoRows) => false,
                    Err(e) => return Err(db_err(e)),
                }
            };
            if !reconciled_not_executed {
                let bad_state =
                    Self::load_attempt_conn(&tx, &existing.attempt_id)?.is_some_and(|a| {
                        matches!(
                            a.state,
                            AttemptState::Dispatched | AttemptState::UnknownOutcome
                        )
                    });
                if bad_state {
                    return Err(RunStoreError::SettlementConflict {
                        reservation_id: reservation_id.to_string(),
                    });
                }
            }
        }
        let result = Self::apply_settlement_conn(&tx, reservation_id, target)?;
        tx.commit().map_err(db_err)?;
        Ok(result)
    }

    async fn load_reservation(
        &self,
        attempt_id: &AttemptId,
    ) -> Result<Option<SpendReservation>, RunStoreError> {
        let inner = self.lock()?;
        Self::load_reservation_by_attempt(&inner.conn, attempt_id)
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

    #[tokio::test]
    async fn expired_preparing_lease_is_rejected() {
        let path = temp_db("expired");
        let store = LocalRunStore::open(&path).unwrap();
        let run = store.create_run(new_run()).await.unwrap();
        let ownership = RequestOwnership {
            run_id: run.run_id().clone(),
            stage: StageId::new("smoke".to_string()).unwrap(),
            subject: SubjectKey::new("subj".to_string()).unwrap(),
            input_revision: Revision::new(1),
        };
        let key = RequestKey::new("key-exp".to_string()).unwrap();
        let claim = store
            .try_claim_dispatch(
                &ownership,
                &key,
                AttemptId::new("att-exp".to_string()).unwrap(),
                WorkerId::new("w1".to_string()).unwrap(),
                300,
            )
            .await
            .unwrap();
        let lease = match claim {
            DispatchClaim::Acquired(l) => l,
            other => panic!("expected Acquired, got {other:?}"),
        };
        // Expire the active Preparing lease deterministically.
        {
            let inner = store.lock().unwrap();
            inner
                .conn
                .execute(
                    "UPDATE dispatch_claims SET expires_at_ms = 0 WHERE request_key = ?1",
                    [key.as_str()],
                )
                .unwrap();
        }
        assert!(matches!(
            store
                .reserve_spend(
                    &lease,
                    NewSpendReservation {
                        reservation_id: "res-exp".to_string(),
                        currency: "USD".to_string(),
                        amount_minor: MinorUnits::new(0),
                    },
                )
                .await,
            Err(RunStoreError::ClaimConflict { .. })
        ));
        assert!(matches!(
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
                .await,
            Err(RunStoreError::ClaimConflict { .. })
        ));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[tokio::test]
    async fn unknown_outcome_release_is_rejected_until_reconciled_not_executed() {
        let path = temp_db("unknownrel");
        let store = LocalRunStore::open(&path).unwrap();
        let run = store.create_run(new_run()).await.unwrap();
        let ownership = RequestOwnership {
            run_id: run.run_id().clone(),
            stage: StageId::new("smoke".to_string()).unwrap(),
            subject: SubjectKey::new("subj".to_string()).unwrap(),
            input_revision: Revision::new(1),
        };
        let key = RequestKey::new("key-unk".to_string()).unwrap();
        let claim = store
            .try_claim_dispatch(
                &ownership,
                &key,
                AttemptId::new("att-unk".to_string()).unwrap(),
                WorkerId::new("w1".to_string()).unwrap(),
                300,
            )
            .await
            .unwrap();
        let lease = match claim {
            DispatchClaim::Acquired(l) => l,
            other => panic!("expected Acquired, got {other:?}"),
        };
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
        store
            .reserve_spend(
                &lease,
                NewSpendReservation {
                    reservation_id: "res-unk".to_string(),
                    currency: "USD".to_string(),
                    amount_minor: MinorUnits::new(0),
                },
            )
            .await
            .unwrap();
        store.mark_dispatched(&lease).await.unwrap();
        store
            .update_attempt(
                &lease,
                AttemptOutcome::UnknownOutcome {
                    provider_job_id: None,
                    reason: "timeout".to_string(),
                },
            )
            .await
            .unwrap();
        assert!(matches!(
            store
                .settle_spend("res-unk", SpendSettlement::Released)
                .await,
            Err(RunStoreError::SettlementConflict { .. })
        ));
        store
            .settle_spend("res-unk", SpendSettlement::RetainUnknownOutcome)
            .await
            .unwrap();
        // Still rejected after retain, before reconciliation.
        assert!(matches!(
            store
                .settle_spend("res-unk", SpendSettlement::Released)
                .await,
            Err(RunStoreError::SettlementConflict { .. })
        ));
        store
            .reconcile_unknown_attempt(
                &key,
                &lease.attempt_id,
                ReconciliationResolution::ConfirmedNotExecuted,
            )
            .await
            .unwrap();
        let released = store
            .settle_spend("res-unk", SpendSettlement::Released)
            .await
            .unwrap();
        assert_eq!(released.state, ReservationState::Released);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[tokio::test]
    async fn oversized_revision_is_rejected_not_truncated() {
        let path = temp_db("bigrev");
        let store = LocalRunStore::open(&path).unwrap();
        let mut run = new_run();
        run.short_revision = Revision::new(i64::MAX as u64 + 1);
        let err = store.create_run(run).await.unwrap_err();
        assert!(
            matches!(err, RunStoreError::StorageFailed { .. }),
            "got: {err:?}"
        );
        // Checkpoint with oversized input revision also fails atomically.
        let created = store.create_run(new_run()).await.unwrap();
        let cp = Checkpoint {
            run_id: created.run_id().clone(),
            stage: StageId::new("smoke".to_string()).unwrap(),
            subject: SubjectKey::new("subj".to_string()).unwrap(),
            input_revision: Revision::new(i64::MAX as u64 + 1),
            output_refs: vec![],
            status: StageStatus::Succeeded,
            request_keys: vec![],
        };
        assert!(matches!(
            store
                .commit_checkpoint(CheckpointCommit {
                    run_id: created.run_id().clone(),
                    expected_revision: created.revision(),
                    checkpoint: cp,
                })
                .await,
            Err(RunStoreError::StorageFailed { .. })
        ));
        let loaded = store.load_run(created.run_id()).await.unwrap();
        assert_eq!(loaded.revision(), created.revision());
        // Negative stored revision is rejected on load (no clamping to 0).
        drop(store);
        {
            let conn = rusqlite::Connection::open(&path).unwrap();
            conn.execute(
                "UPDATE runs SET short_revision = -5 WHERE run_id = ?1",
                rusqlite::params![created.run_id().as_str()],
            )
            .unwrap();
        }
        let reopened = LocalRunStore::open(&path).unwrap();
        assert!(matches!(
            reopened.load_run(created.run_id()).await,
            Err(RunStoreError::StorageFailed { .. })
        ));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[tokio::test]
    async fn update_attempt_succeeded_is_rejected_while_preparing() {
        let path = temp_db("preparing-update");
        let store = LocalRunStore::open(&path).unwrap();
        let run = store.create_run(new_run()).await.unwrap();
        let ownership = RequestOwnership {
            run_id: run.run_id().clone(),
            stage: StageId::new("smoke".to_string()).unwrap(),
            subject: SubjectKey::new("subj".to_string()).unwrap(),
            input_revision: Revision::new(1),
        };
        let key = RequestKey::new("key-prep".to_string()).unwrap();
        let claim = store
            .try_claim_dispatch(
                &ownership,
                &key,
                AttemptId::new("att-prep".to_string()).unwrap(),
                WorkerId::new("w1".to_string()).unwrap(),
                300,
            )
            .await
            .unwrap();
        let lease = match claim {
            DispatchClaim::Acquired(l) => l,
            other => panic!("expected Acquired, got {other:?}"),
        };
        let artifact = ArtifactRef {
            hash: ContentHash::new("a".repeat(64)).unwrap(),
            size_bytes: 1,
            media_type: "text/plain".to_string(),
            producing_stage: StageId::new("smoke".to_string()).unwrap(),
        };
        // No recorded attempt yet: still rejected.
        assert!(matches!(
            store
                .update_attempt(
                    &lease,
                    AttemptOutcome::Succeeded {
                        provider_job_id: None,
                        output_artifacts: vec![artifact.clone()],
                    },
                )
                .await,
            Err(RunStoreError::ClaimConflict { .. })
        ));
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
        // Recorded but claim still Preparing: Succeeded must fail.
        assert!(matches!(
            store
                .update_attempt(
                    &lease,
                    AttemptOutcome::Succeeded {
                        provider_job_id: None,
                        output_artifacts: vec![artifact],
                    },
                )
                .await,
            Err(RunStoreError::ClaimConflict { .. })
        ));
        let attempts = store.list_attempts(&ownership.run_id, &key).await.unwrap();
        assert_eq!(attempts.len(), 1);
        assert_eq!(attempts[0].state, AttemptState::IntentRecorded);
        // Request is uncompleted: a fresh claim sees it still in flight.
        let again = store
            .try_claim_dispatch(
                &ownership,
                &key,
                AttemptId::new("att-prep-2".to_string()).unwrap(),
                WorkerId::new("w2".to_string()).unwrap(),
                300,
            )
            .await
            .unwrap();
        assert!(matches!(again, DispatchClaim::AlreadyInFlight { .. }));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[tokio::test]
    async fn mark_dispatched_without_recorded_attempt_fails_and_stays_preparing() {
        let path = temp_db("no-intent");
        let store = LocalRunStore::open(&path).unwrap();
        let run = store.create_run(new_run()).await.unwrap();
        let ownership = RequestOwnership {
            run_id: run.run_id().clone(),
            stage: StageId::new("smoke".to_string()).unwrap(),
            subject: SubjectKey::new("subj".to_string()).unwrap(),
            input_revision: Revision::new(1),
        };
        let key = RequestKey::new("key-nointent".to_string()).unwrap();
        let claim = store
            .try_claim_dispatch(
                &ownership,
                &key,
                AttemptId::new("att-nointent".to_string()).unwrap(),
                WorkerId::new("w1".to_string()).unwrap(),
                300,
            )
            .await
            .unwrap();
        let lease = match claim {
            DispatchClaim::Acquired(l) => l,
            other => panic!("expected Acquired, got {other:?}"),
        };
        // Reserve spend so the missing attempt is the only blocker.
        store
            .reserve_spend(
                &lease,
                NewSpendReservation {
                    reservation_id: "res-nointent".to_string(),
                    currency: "USD".to_string(),
                    amount_minor: MinorUnits::new(0),
                },
            )
            .await
            .unwrap();
        assert!(matches!(
            store.mark_dispatched(&lease).await,
            Err(RunStoreError::ClaimConflict { .. })
        ));
        // No attempt was recorded or mutated, and the claim is still
        // Preparing: a competing claim sees it in flight (not dispatched
        // or completed), and the lease can still be released undispatched.
        assert!(store
            .list_attempts(&ownership.run_id, &key)
            .await
            .unwrap()
            .is_empty());
        let again = store
            .try_claim_dispatch(
                &ownership,
                &key,
                AttemptId::new("att-nointent-2".to_string()).unwrap(),
                WorkerId::new("w2".to_string()).unwrap(),
                300,
            )
            .await
            .unwrap();
        assert!(matches!(again, DispatchClaim::AlreadyInFlight { .. }));
        // Recording the intent unblocks dispatch (positive control).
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
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[tokio::test]
    async fn policy_ref_survives_reopen() {
        let path = temp_db("policyref");
        let mut run = new_run();
        run.policy_ref = "policy/custom-v99".to_string();
        let store = LocalRunStore::open(&path).unwrap();
        let created = store.create_run(run).await.unwrap();
        assert_eq!(created.policy_ref(), "policy/custom-v99");
        drop(store);
        let reopened = LocalRunStore::open(&path).unwrap();
        let loaded = reopened.load_run(created.run_id()).await.unwrap();
        assert_eq!(loaded.policy_ref(), "policy/custom-v99");
        // Lifecycle transitions preserve the stored policy_ref.
        let transitioned = reopened
            .transition_run_lifecycle(
                loaded.run_id(),
                loaded.revision(),
                RunLifecycle::ResumableStop,
            )
            .await
            .unwrap();
        assert_eq!(transitioned.policy_ref(), "policy/custom-v99");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    async fn dispatched_unknown(
        tag: &str,
        reserved_minor: u64,
    ) -> (LocalRunStore, std::path::PathBuf, DispatchLease, RequestKey) {
        let path = temp_db(tag);
        let store = LocalRunStore::open(&path).unwrap();
        let run = store.create_run(new_run()).await.unwrap();
        let ownership = RequestOwnership {
            run_id: run.run_id().clone(),
            stage: StageId::new("smoke".to_string()).unwrap(),
            subject: SubjectKey::new("subj".to_string()).unwrap(),
            input_revision: Revision::new(1),
        };
        let key = RequestKey::new(format!("key-{tag}")).unwrap();
        let claim = store
            .try_claim_dispatch(
                &ownership,
                &key,
                AttemptId::new(format!("att-{tag}")).unwrap(),
                WorkerId::new("w1".to_string()).unwrap(),
                300,
            )
            .await
            .unwrap();
        let lease = match claim {
            DispatchClaim::Acquired(l) => l,
            other => panic!("expected Acquired, got {other:?}"),
        };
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
        store
            .reserve_spend(
                &lease,
                NewSpendReservation {
                    reservation_id: format!("res-{tag}"),
                    currency: "USD".to_string(),
                    amount_minor: MinorUnits::new(reserved_minor),
                },
            )
            .await
            .unwrap();
        store.mark_dispatched(&lease).await.unwrap();
        store
            .update_attempt(
                &lease,
                AttemptOutcome::UnknownOutcome {
                    provider_job_id: None,
                    reason: "timeout".to_string(),
                },
            )
            .await
            .unwrap();
        store
            .settle_spend(&format!("res-{tag}"), SpendSettlement::RetainUnknownOutcome)
            .await
            .unwrap();
        (store, path, lease, key)
    }

    #[tokio::test]
    async fn reconcile_settles_or_releases_reservation_atomically() {
        let artifact = ArtifactRef {
            hash: ContentHash::new("a".repeat(64)).unwrap(),
            size_bytes: 1,
            media_type: "text/plain".to_string(),
            producing_stage: StageId::new("smoke".to_string()).unwrap(),
        };
        // ConfirmedSuccess settles to settled_minor; replay is idempotent.
        let (store, path, lease, key) = dispatched_unknown("rec-success", 100).await;
        let resolution = ReconciliationResolution::ConfirmedSuccess {
            artifact_refs: vec![artifact.clone()],
            settled_minor: MinorUnits::new(80),
        };
        store
            .reconcile_unknown_attempt(&key, &lease.attempt_id, resolution.clone())
            .await
            .unwrap();
        let reservation = store
            .load_reservation(&lease.attempt_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            reservation.state,
            ReservationState::Settled {
                actual_minor: MinorUnits::new(80)
            }
        );
        let replay = store
            .reconcile_unknown_attempt(&key, &lease.attempt_id, resolution)
            .await
            .unwrap();
        assert_eq!(replay.attempt_id, lease.attempt_id);
        let reservation = store
            .load_reservation(&lease.attempt_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            reservation.state,
            ReservationState::Settled {
                actual_minor: MinorUnits::new(80)
            }
        );
        let _ = std::fs::remove_dir_all(path.parent().unwrap());

        // ConfirmedFailed with actual settles to actual; overage latches Active run.
        let (store, path, lease, key) = dispatched_unknown("rec-failed", 100).await;
        store
            .reconcile_unknown_attempt(
                &key,
                &lease.attempt_id,
                ReconciliationResolution::ConfirmedFailed {
                    error_code: "PROVIDER_ERROR".to_string(),
                    actual_minor: Some(MinorUnits::new(120)),
                },
            )
            .await
            .unwrap();
        let reservation = store
            .load_reservation(&lease.attempt_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            reservation.state,
            ReservationState::Settled {
                actual_minor: MinorUnits::new(120)
            }
        );
        assert_eq!(
            store
                .load_run(&lease.ownership.run_id)
                .await
                .unwrap()
                .lifecycle(),
            RunLifecycle::OverageLatched
        );
        let _ = std::fs::remove_dir_all(path.parent().unwrap());

        // ConfirmedNotExecuted releases the retained reservation.
        let (store, path, lease, key) = dispatched_unknown("rec-notexec", 100).await;
        store
            .reconcile_unknown_attempt(
                &key,
                &lease.attempt_id,
                ReconciliationResolution::ConfirmedNotExecuted,
            )
            .await
            .unwrap();
        let reservation = store
            .load_reservation(&lease.attempt_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(reservation.state, ReservationState::Released);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());

        // ConfirmedFailed without actual releases as well.
        let (store, path, lease, key) = dispatched_unknown("rec-failednone", 100).await;
        store
            .reconcile_unknown_attempt(
                &key,
                &lease.attempt_id,
                ReconciliationResolution::ConfirmedFailed {
                    error_code: "PROVIDER_ERROR".to_string(),
                    actual_minor: None,
                },
            )
            .await
            .unwrap();
        let reservation = store
            .load_reservation(&lease.attempt_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(reservation.state, ReservationState::Released);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[tokio::test]
    async fn late_overage_on_cancelled_run_settles_and_preserves_lifecycle() {
        let (store, path, lease, _key) = dispatched_unknown("late-overage", 100).await;
        let current = store.load_run(&lease.ownership.run_id).await.unwrap();
        store
            .transition_run_lifecycle(
                &lease.ownership.run_id,
                current.revision(),
                RunLifecycle::Cancelled,
            )
            .await
            .unwrap();
        // Direct settlement with overage on a terminal run must succeed.
        let settled = store
            .settle_spend(
                "res-late-overage",
                SpendSettlement::Settled {
                    actual_minor: MinorUnits::new(150),
                },
            )
            .await
            .unwrap();
        assert_eq!(
            settled.state,
            ReservationState::Settled {
                actual_minor: MinorUnits::new(150)
            }
        );
        assert_eq!(
            store
                .load_run(&lease.ownership.run_id)
                .await
                .unwrap()
                .lifecycle(),
            RunLifecycle::Cancelled
        );
        {
            let inner = store.lock().unwrap();
            let recorded: i64 = inner
                .conn
                .query_row(
                    "SELECT overage_recorded FROM runs WHERE run_id = ?1",
                    [lease.ownership.run_id.as_str()],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(recorded, 1);
        }
        let _ = std::fs::remove_dir_all(path.parent().unwrap());

        // Same via reconciliation on a Succeeded run.
        let (store, path, lease, key) = dispatched_unknown("late-overage-rec", 100).await;
        let current = store.load_run(&lease.ownership.run_id).await.unwrap();
        store
            .transition_run_lifecycle(
                &lease.ownership.run_id,
                current.revision(),
                RunLifecycle::Succeeded,
            )
            .await
            .unwrap();
        store
            .reconcile_unknown_attempt(
                &key,
                &lease.attempt_id,
                ReconciliationResolution::ConfirmedSuccess {
                    artifact_refs: vec![],
                    settled_minor: MinorUnits::new(150),
                },
            )
            .await
            .unwrap();
        let reservation = store
            .load_reservation(&lease.attempt_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            reservation.state,
            ReservationState::Settled {
                actual_minor: MinorUnits::new(150)
            }
        );
        assert_eq!(
            store
                .load_run(&lease.ownership.run_id)
                .await
                .unwrap()
                .lifecycle(),
            RunLifecycle::Succeeded
        );
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    fn hash_of(c: char) -> ContentHash {
        ContentHash::new(c.to_string().repeat(64)).unwrap()
    }

    #[tokio::test]
    async fn catalog_two_shorts_two_runs_survive_restart() {
        let path = temp_db("sla43-catalog");
        let store = LocalRunStore::open(&path).unwrap();
        let proj = ProjectId::new("proj-1".to_string()).unwrap();
        store
            .create_project(NewProject {
                project_id: proj.clone(),
                owner_id: "owner-1".to_string(),
                title: "Mira".to_string(),
                created_at_ms: 100,
            })
            .await
            .unwrap();
        store
            .append_directory_revision(NewDirectoryRevision {
                project_id: proj.clone(),
                revision: Revision::new(1),
                content_hash: hash_of('a'),
                parent_revision: None,
                created_at_ms: 101,
            })
            .await
            .unwrap();
        store
            .append_directory_revision(NewDirectoryRevision {
                project_id: proj.clone(),
                revision: Revision::new(2),
                content_hash: hash_of('b'),
                parent_revision: Some(Revision::new(1)),
                created_at_ms: 102,
            })
            .await
            .unwrap();
        let short_a = ShortId::new("short-a".to_string()).unwrap();
        let short_b = ShortId::new("short-b".to_string()).unwrap();
        store
            .create_short(NewShort {
                short_id: short_a.clone(),
                project_id: proj.clone(),
                kind: ShortKind::Story,
                title: "A".to_string(),
                fps: 24,
                target_duration_frames: 360,
                pinned_directory_rev: Revision::new(1),
                created_at_ms: 103,
            })
            .await
            .unwrap();
        store
            .create_short(NewShort {
                short_id: short_b.clone(),
                project_id: proj.clone(),
                kind: ShortKind::Explainer,
                title: "B".to_string(),
                fps: 24,
                target_duration_frames: 7200,
                pinned_directory_rev: Revision::new(2),
                created_at_ms: 104,
            })
            .await
            .unwrap();
        store
            .append_short_revision(NewShortRevision {
                short_id: short_a.clone(),
                project_id: proj.clone(),
                revision: Revision::new(1),
                directory_rev: Revision::new(1),
                premise_hash: hash_of('c'),
                spec_hash: hash_of('d'),
                created_at_ms: 105,
            })
            .await
            .unwrap();
        store
            .append_short_revision(NewShortRevision {
                short_id: short_a.clone(),
                project_id: proj.clone(),
                revision: Revision::new(2),
                directory_rev: Revision::new(2),
                premise_hash: hash_of('e'),
                spec_hash: hash_of('f'),
                created_at_ms: 106,
            })
            .await
            .unwrap();
        let mk_run = |id: &str, srev: u64, drev: u64, policy: &str| NewRun {
            run_id: RunId::new(id.to_string()).unwrap(),
            project_id: proj.clone(),
            short_id: short_a.clone(),
            short_revision: Revision::new(srev),
            pinned_directory_revision: Revision::new(drev),
            pinned_skill_refs: vec![],
            policy_ref: policy.to_string(),
        };
        let r1 = store
            .create_scoped_run(mk_run("run-1", 1, 1, "policy-v1"))
            .await
            .unwrap();
        let r2 = store
            .create_scoped_run(mk_run("run-2", 2, 2, "policy-v2"))
            .await
            .unwrap();
        assert_ne!(r1.run_id(), r2.run_id());
        drop(store);
        let reopened = LocalRunStore::open(&path).unwrap();
        let p = reopened.load_project(&proj).await.unwrap();
        assert_eq!(p.latest_directory_rev, Some(Revision::new(2)));
        assert_eq!(p.owner_id, "owner-1");
        let d1 = reopened
            .load_directory_revision(&proj, Revision::new(1))
            .await
            .unwrap();
        assert_eq!(d1.content_hash, hash_of('a'));
        let d2 = reopened
            .load_directory_revision(&proj, Revision::new(2))
            .await
            .unwrap();
        assert_eq!(d2.parent_revision, Some(Revision::new(1)));
        let sa = reopened.load_short(&short_a).await.unwrap();
        assert_eq!(sa.pinned_directory_rev, Revision::new(1));
        assert_eq!(sa.latest_short_rev, Revision::new(2));
        let sb = reopened.load_short(&short_b).await.unwrap();
        assert_eq!(sb.kind, ShortKind::Explainer);
        assert_eq!(sb.target_duration_frames, 7200);
        let l1 = reopened.load_run(r1.run_id()).await.unwrap();
        assert_eq!(l1.short_revision(), Revision::new(1));
        assert_eq!(l1.pinned_directory_revision(), Revision::new(1));
        assert_eq!(l1.policy_ref(), "policy-v1");
        let l2 = reopened.load_run(r2.run_id()).await.unwrap();
        assert_eq!(l2.short_revision(), Revision::new(2));
        assert_eq!(l2.pinned_directory_revision(), Revision::new(2));
        assert_eq!(l2.policy_ref(), "policy-v2");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[tokio::test]
    async fn cross_project_references_are_rejected() {
        let path = temp_db("sla43-cross");
        let store = LocalRunStore::open(&path).unwrap();
        let p1 = ProjectId::new("proj-1".to_string()).unwrap();
        let p2 = ProjectId::new("proj-2".to_string()).unwrap();
        store
            .create_project(NewProject {
                project_id: p1.clone(),
                owner_id: "o1".to_string(),
                title: "One".to_string(),
                created_at_ms: 1,
            })
            .await
            .unwrap();
        store
            .create_project(NewProject {
                project_id: p2.clone(),
                owner_id: "o2".to_string(),
                title: "Two".to_string(),
                created_at_ms: 2,
            })
            .await
            .unwrap();
        store
            .append_directory_revision(NewDirectoryRevision {
                project_id: p1.clone(),
                revision: Revision::new(1),
                content_hash: hash_of('a'),
                parent_revision: None,
                created_at_ms: 3,
            })
            .await
            .unwrap();
        // Project 2 short pinning Project 1's directory revision.
        let err = store
            .create_short(NewShort {
                short_id: ShortId::new("short-x".to_string()).unwrap(),
                project_id: p2.clone(),
                kind: ShortKind::Story,
                title: "X".to_string(),
                fps: 24,
                target_duration_frames: 240,
                pinned_directory_rev: Revision::new(1),
                created_at_ms: 4,
            })
            .await
            .unwrap_err();
        assert!(
            matches!(err, RunStoreError::CrossProjectReference { .. }),
            "got {err:?}"
        );
        // Short under non-existent project.
        let err = store
            .create_short(NewShort {
                short_id: ShortId::new("short-y".to_string()).unwrap(),
                project_id: ProjectId::new("proj-nope".to_string()).unwrap(),
                kind: ShortKind::Story,
                title: "Y".to_string(),
                fps: 24,
                target_duration_frames: 240,
                pinned_directory_rev: Revision::new(1),
                created_at_ms: 4,
            })
            .await
            .unwrap_err();
        assert!(
            matches!(err, RunStoreError::CatalogNotFound { .. }),
            "got {err:?}"
        );
        // Overlength short.
        let err = store
            .create_short(NewShort {
                short_id: ShortId::new("short-z".to_string()).unwrap(),
                project_id: p1.clone(),
                kind: ShortKind::Story,
                title: "Z".to_string(),
                fps: 24,
                target_duration_frames: 7201,
                pinned_directory_rev: Revision::new(1),
                created_at_ms: 4,
            })
            .await
            .unwrap_err();
        assert!(
            matches!(err, RunStoreError::DomainRejected { .. }),
            "got {err:?}"
        );
        // Valid short in P1, then run binding P2 to it must fail.
        let short_a = ShortId::new("short-a".to_string()).unwrap();
        store
            .create_short(NewShort {
                short_id: short_a.clone(),
                project_id: p1.clone(),
                kind: ShortKind::Story,
                title: "A".to_string(),
                fps: 24,
                target_duration_frames: 240,
                pinned_directory_rev: Revision::new(1),
                created_at_ms: 5,
            })
            .await
            .unwrap();
        store
            .append_short_revision(NewShortRevision {
                short_id: short_a.clone(),
                project_id: p1.clone(),
                revision: Revision::new(1),
                directory_rev: Revision::new(1),
                premise_hash: hash_of('c'),
                spec_hash: hash_of('d'),
                created_at_ms: 6,
            })
            .await
            .unwrap();
        store
            .append_directory_revision(NewDirectoryRevision {
                project_id: p2.clone(),
                revision: Revision::new(1),
                content_hash: hash_of('b'),
                parent_revision: None,
                created_at_ms: 7,
            })
            .await
            .unwrap();
        let err = store
            .create_scoped_run(NewRun {
                run_id: RunId::new("run-x".to_string()).unwrap(),
                project_id: p2.clone(),
                short_id: short_a.clone(),
                short_revision: Revision::new(1),
                pinned_directory_revision: Revision::new(1),
                pinned_skill_refs: vec![],
                policy_ref: "p".to_string(),
            })
            .await
            .unwrap_err();
        assert!(
            matches!(err, RunStoreError::CrossProjectReference { .. }),
            "got {err:?}"
        );
        // Run pinned to non-existent short revision.
        let err = store
            .create_scoped_run(NewRun {
                run_id: RunId::new("run-y".to_string()).unwrap(),
                project_id: p1.clone(),
                short_id: short_a.clone(),
                short_revision: Revision::new(99),
                pinned_directory_revision: Revision::new(1),
                pinned_skill_refs: vec![],
                policy_ref: "p".to_string(),
            })
            .await
            .unwrap_err();
        assert!(
            matches!(err, RunStoreError::CrossProjectReference { .. }),
            "got {err:?}"
        );
        // Short revision referencing another project's directory rev (rev 1
        // exists in P2 too, so use rev 2 which only exists conceptually in P1
        // numbering: create P1 rev2 then try to reference it from P2 short rev).
        store
            .append_directory_revision(NewDirectoryRevision {
                project_id: p1.clone(),
                revision: Revision::new(2),
                content_hash: hash_of('e'),
                parent_revision: Some(Revision::new(1)),
                created_at_ms: 8,
            })
            .await
            .unwrap();
        let err = store
            .append_short_revision(NewShortRevision {
                short_id: short_a.clone(),
                project_id: p1.clone(),
                revision: Revision::new(2),
                directory_rev: Revision::new(2),
                premise_hash: hash_of('c'),
                spec_hash: hash_of('d'),
                created_at_ms: 9,
            })
            .await;
        // rev2 exists in P1, so this succeeds; cross-check is P2 short rev:
        assert!(err.is_ok());
        let short_b = ShortId::new("short-b".to_string()).unwrap();
        store
            .create_short(NewShort {
                short_id: short_b.clone(),
                project_id: p2.clone(),
                kind: ShortKind::Story,
                title: "B".to_string(),
                fps: 24,
                target_duration_frames: 240,
                pinned_directory_rev: Revision::new(1),
                created_at_ms: 10,
            })
            .await
            .unwrap();
        let err = store
            .append_short_revision(NewShortRevision {
                short_id: short_b.clone(),
                project_id: p2.clone(),
                revision: Revision::new(1),
                directory_rev: Revision::new(2),
                premise_hash: hash_of('c'),
                spec_hash: hash_of('d'),
                created_at_ms: 11,
            })
            .await
            .unwrap_err();
        assert!(
            matches!(err, RunStoreError::CrossProjectReference { .. }),
            "got {err:?}"
        );
        // Checkpoint for non-existent run.
        let ghost = RunId::new("run-ghost".to_string()).unwrap();
        let err = store
            .commit_checkpoint(CheckpointCommit {
                run_id: ghost.clone(),
                expected_revision: Revision::new(0),
                checkpoint: Checkpoint {
                    run_id: ghost,
                    stage: StageId::new("s".to_string()).unwrap(),
                    subject: SubjectKey::new("subj".to_string()).unwrap(),
                    input_revision: Revision::new(1),
                    output_refs: vec![],
                    status: StageStatus::Succeeded,
                    request_keys: vec![],
                },
            })
            .await
            .unwrap_err();
        assert!(matches!(err, RunStoreError::NotFound { .. }), "got {err:?}");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[tokio::test]
    async fn dispatch_state_survives_restart_and_concurrent_handles() {
        let path = temp_db("sla43-dispatch");
        let store = LocalRunStore::open(&path).unwrap();
        let run = store.create_run(new_run()).await.unwrap();
        let ownership = RequestOwnership {
            run_id: run.run_id().clone(),
            stage: StageId::new("smoke".to_string()).unwrap(),
            subject: SubjectKey::new("subj".to_string()).unwrap(),
            input_revision: Revision::new(1),
        };
        let key = RequestKey::new("key-durable".to_string()).unwrap();
        let claim = store
            .try_claim_dispatch(
                &ownership,
                &key,
                AttemptId::new("att-d1".to_string()).unwrap(),
                WorkerId::new("w1".to_string()).unwrap(),
                300,
            )
            .await
            .unwrap();
        let lease = match claim {
            DispatchClaim::Acquired(l) => l,
            other => panic!("{other:?}"),
        };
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
        store
            .reserve_spend(
                &lease,
                NewSpendReservation {
                    reservation_id: "res-d1".to_string(),
                    currency: "USD".to_string(),
                    amount_minor: MinorUnits::new(50),
                },
            )
            .await
            .unwrap();
        store.mark_dispatched(&lease).await.unwrap();
        let artifact = ArtifactRef {
            hash: hash_of('a'),
            size_bytes: 3,
            media_type: "text/plain".to_string(),
            producing_stage: StageId::new("smoke".to_string()).unwrap(),
        };
        store
            .update_attempt(
                &lease,
                AttemptOutcome::Succeeded {
                    provider_job_id: Some("job-1".to_string()),
                    output_artifacts: vec![artifact.clone()],
                },
            )
            .await
            .unwrap();
        // Unknown-outcome flow for a second key, to reconcile after restart.
        let key2 = RequestKey::new("key-unknown".to_string()).unwrap();
        let claim2 = store
            .try_claim_dispatch(
                &ownership,
                &key2,
                AttemptId::new("att-d2".to_string()).unwrap(),
                WorkerId::new("w1".to_string()).unwrap(),
                300,
            )
            .await
            .unwrap();
        let lease2 = match claim2 {
            DispatchClaim::Acquired(l) => l,
            other => panic!("{other:?}"),
        };
        store
            .record_attempt(
                &lease2,
                AttemptRecord {
                    attempt_id: lease2.attempt_id.clone(),
                    request_key: key2.clone(),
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
        store
            .reserve_spend(
                &lease2,
                NewSpendReservation {
                    reservation_id: "res-d2".to_string(),
                    currency: "USD".to_string(),
                    amount_minor: MinorUnits::new(100),
                },
            )
            .await
            .unwrap();
        store.mark_dispatched(&lease2).await.unwrap();
        store
            .update_attempt(
                &lease2,
                AttemptOutcome::UnknownOutcome {
                    provider_job_id: None,
                    reason: "timeout".to_string(),
                },
            )
            .await
            .unwrap();
        drop(store);
        // Restart + concurrent second handle on same file.
        let reopened = LocalRunStore::open(&path).unwrap();
        let concurrent = LocalRunStore::open(&path).unwrap();
        // Completed replay survives restart on both handles.
        for h in [&reopened, &concurrent] {
            let c = h
                .try_claim_dispatch(
                    &ownership,
                    &key,
                    AttemptId::new("att-again".to_string()).unwrap(),
                    WorkerId::new("w2".to_string()).unwrap(),
                    300,
                )
                .await
                .unwrap();
            match c {
                DispatchClaim::AlreadyCompleted {
                    attempt_id,
                    output_artifacts,
                } => {
                    assert_eq!(attempt_id.as_str(), "att-d1");
                    assert_eq!(output_artifacts, vec![artifact.clone()]);
                }
                other => panic!("{other:?}"),
            }
            // Reservation retained.
            let res = h
                .load_reservation(&AttemptId::new("att-d1".to_string()).unwrap())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(res.max_cost.amount_minor, MinorUnits::new(50));
            // Attempts listed after restart.
            let atts = h.list_attempts(&ownership.run_id, &key).await.unwrap();
            assert_eq!(atts.len(), 1);
            assert_eq!(atts[0].state, AttemptState::Succeeded);
            assert_eq!(atts[0].provider_job_id.as_deref(), Some("job-1"));
        }
        // Reconciliation after restart (via concurrent handle) with an
        // over-reserved settlement latches the run to OverageLatched.
        let rec = concurrent
            .reconcile_unknown_attempt(
                &key2,
                &lease2.attempt_id,
                ReconciliationResolution::ConfirmedSuccess {
                    artifact_refs: vec![artifact.clone()],
                    settled_minor: MinorUnits::new(150),
                },
            )
            .await
            .unwrap();
        assert_eq!(rec.attempt_id, lease2.attempt_id);
        let latched = reopened.load_run(&ownership.run_id).await.unwrap();
        assert_eq!(latched.lifecycle(), RunLifecycle::OverageLatched);
        let res2 = reopened
            .load_reservation(&lease2.attempt_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            res2.state,
            ReservationState::Settled {
                actual_minor: MinorUnits::new(150)
            }
        );
        // Idempotent replay of reconciliation after another restart.
        drop(reopened);
        drop(concurrent);
        let again = LocalRunStore::open(&path).unwrap();
        let rec2 = again
            .reconcile_unknown_attempt(
                &key2,
                &lease2.attempt_id,
                ReconciliationResolution::ConfirmedSuccess {
                    artifact_refs: vec![artifact.clone()],
                    settled_minor: MinorUnits::new(150),
                },
            )
            .await
            .unwrap();
        assert_eq!(rec2.resolution, rec.resolution);
        let res3 = again
            .load_reservation(&lease2.attempt_id)
            .await
            .unwrap()
            .unwrap();
        assert!(res3.state.is_terminal());
        let latched2 = again.load_run(&ownership.run_id).await.unwrap();
        assert_eq!(latched2.lifecycle(), RunLifecycle::OverageLatched);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[tokio::test]
    async fn checkpoint_referencing_other_runs_key_is_rejected() {
        let path = temp_db("sla43-cp-cross");
        let store = LocalRunStore::open(&path).unwrap();
        let run1 = store.create_run(new_run()).await.unwrap();
        let mut r2 = new_run();
        r2.run_id = RunId::new("run-2".to_string()).unwrap();
        let run2 = store.create_run(r2).await.unwrap();
        let ownership = RequestOwnership {
            run_id: run1.run_id().clone(),
            stage: StageId::new("smoke".to_string()).unwrap(),
            subject: SubjectKey::new("subj".to_string()).unwrap(),
            input_revision: Revision::new(1),
        };
        let key = RequestKey::new("key-owned-by-run1".to_string()).unwrap();
        let claim = store
            .try_claim_dispatch(
                &ownership,
                &key,
                AttemptId::new("att-cp".to_string()).unwrap(),
                WorkerId::new("w1".to_string()).unwrap(),
                300,
            )
            .await
            .unwrap();
        assert!(matches!(claim, DispatchClaim::Acquired(_)));
        let err = store
            .commit_checkpoint(CheckpointCommit {
                run_id: run2.run_id().clone(),
                expected_revision: run2.revision(),
                checkpoint: Checkpoint {
                    run_id: run2.run_id().clone(),
                    stage: StageId::new("smoke".to_string()).unwrap(),
                    subject: SubjectKey::new("subj".to_string()).unwrap(),
                    input_revision: Revision::new(1),
                    output_refs: vec![],
                    status: StageStatus::Succeeded,
                    request_keys: vec![key.clone()],
                },
            })
            .await
            .unwrap_err();
        assert!(
            matches!(err, RunStoreError::CrossProjectReference { .. }),
            "got {err:?}"
        );
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[tokio::test]
    async fn reconcile_not_executed_and_failed_mark_attempt_failed_after_reopen() {
        for (tag, resolution) in [
            (
                "rec-list-notexec",
                ReconciliationResolution::ConfirmedNotExecuted,
            ),
            (
                "rec-list-failed",
                ReconciliationResolution::ConfirmedFailed {
                    error_code: "PROVIDER_ERROR".to_string(),
                    actual_minor: None,
                },
            ),
        ] {
            let (store, path, lease, key) = dispatched_unknown(tag, 100).await;
            let run_id = lease.ownership.run_id.clone();
            let attempt_id = lease.attempt_id.clone();
            store
                .reconcile_unknown_attempt(&key, &attempt_id, resolution)
                .await
                .unwrap();
            drop(store);
            let reopened = LocalRunStore::open(&path).unwrap();
            let attempts = reopened.list_attempts(&run_id, &key).await.unwrap();
            assert_eq!(attempts.len(), 1, "tag {tag}");
            assert_eq!(
                attempts[0].state,
                AttemptState::Failed,
                "tag {tag}: reconciled attempt must not stay UnknownOutcome"
            );
            let _ = std::fs::remove_dir_all(path.parent().unwrap());
        }
    }

    #[tokio::test]
    async fn create_short_replay_with_different_created_at_conflicts() {
        let path = temp_db("sla43-short-created");
        let store = LocalRunStore::open(&path).unwrap();
        let proj = ProjectId::new("proj-1".to_string()).unwrap();
        store
            .create_project(NewProject {
                project_id: proj.clone(),
                owner_id: "owner-1".to_string(),
                title: "Mira".to_string(),
                created_at_ms: 100,
            })
            .await
            .unwrap();
        store
            .append_directory_revision(NewDirectoryRevision {
                project_id: proj.clone(),
                revision: Revision::new(1),
                content_hash: hash_of('a'),
                parent_revision: None,
                created_at_ms: 101,
            })
            .await
            .unwrap();
        let short = |created_at_ms: u64| NewShort {
            short_id: ShortId::new("short-a".to_string()).unwrap(),
            project_id: proj.clone(),
            kind: ShortKind::Story,
            title: "A".to_string(),
            fps: 24,
            target_duration_frames: 360,
            pinned_directory_rev: Revision::new(1),
            created_at_ms,
        };
        store.create_short(short(103)).await.unwrap();
        // Identical replay, including created_at_ms, succeeds.
        let replay = store.create_short(short(103)).await.unwrap();
        assert_eq!(replay.created_at_ms, 103);
        // Same fields but a different created_at_ms is a conflict.
        let err = store.create_short(short(104)).await.unwrap_err();
        assert!(
            matches!(err, RunStoreError::CatalogConflict { .. }),
            "got {err:?}"
        );
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }
}
