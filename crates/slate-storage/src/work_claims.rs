//! Durable SQLite work-claim and file-scope lease coordinator (SLA-42).
//!
//! Two orchestrators must never dispatch duplicate work for one issue or
//! conflicting edits to overlapping paths. A claim is an expiring lease
//! keyed by issue, carrying an owner, a unique attempt id, and a strictly
//! monotonic fence epoch: every new claim or reclaim for an issue bumps
//! the epoch, so a lost worker whose lease expired can be reclaimed while
//! its stale attempt id and epoch are permanently fenced out of renewal
//! and result submission.
//!
//! Eligibility is rechecked inside the same `BEGIN IMMEDIATE` transaction
//! that grants the lease, so an issue that became blocked between packet
//! assembly and dispatch is never claimed. Path scopes use segment-aware
//! prefix overlap: `crates/slate-domain` conflicts with
//! `crates/slate-domain/src/lib.rs` but not with the sibling string prefix
//! `crates/slate-domain-extra`, so disjoint work still runs concurrently.
//!
//! All SQL below is static single-line `&'static str` literals with bound
//! parameters; increments and expiries are computed in Rust and bound.

use rusqlite::OptionalExtension;
use std::path::Path;
use std::str::FromStr;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

/// Errors from the work-claim store.
#[derive(Debug)]
pub enum WorkClaimError {
    InvalidInput { reason: String },
    StaleLease { reason: String },
    NotFound { issue_id: String },
    StorageFailed { reason: String },
}

impl std::fmt::Display for WorkClaimError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidInput { reason } => write!(f, "invalid work-claim input: {reason}"),
            Self::StaleLease { reason } => write!(f, "stale work-claim lease: {reason}"),
            Self::NotFound { issue_id } => write!(f, "work claim not found for issue: {issue_id}"),
            Self::StorageFailed { reason } => {
                write!(f, "work-claim storage failed: {reason}")
            }
        }
    }
}
impl std::error::Error for WorkClaimError {}

fn db_err(reason: impl std::fmt::Display) -> WorkClaimError {
    WorkClaimError::StorageFailed {
        reason: reason.to_string(),
    }
}
fn invalid(reason: impl std::fmt::Display) -> WorkClaimError {
    WorkClaimError::InvalidInput {
        reason: reason.to_string(),
    }
}
fn stale(reason: impl std::fmt::Display) -> WorkClaimError {
    WorkClaimError::StaleLease {
        reason: reason.to_string(),
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}
fn u64_to_i64(v: u64, what: &str) -> Result<i64, WorkClaimError> {
    i64::try_from(v).map_err(|e| db_err(format!("{what} {v} overflows i64: {e}")))
}
fn i64_to_u64(v: i64, what: &str) -> Result<u64, WorkClaimError> {
    u64::try_from(v).map_err(|e| db_err(format!("stored {what} {v} is negative: {e}")))
}
fn expiry_from(now_ms: u64, ttl_ms: u64) -> Result<u64, WorkClaimError> {
    if ttl_ms == 0 {
        return Err(invalid("ttl_ms must be greater than 0"));
    }
    now_ms
        .checked_add(ttl_ms)
        .ok_or_else(|| invalid(format!("expiry overflows u64: {now_ms} plus {ttl_ms}")))
}

fn validate_id(field: &str, value: &str) -> Result<(), WorkClaimError> {
    if value.is_empty() || value.trim().is_empty() {
        return Err(invalid(format!("{field} must not be empty")));
    }
    if value != value.trim() {
        return Err(invalid(format!(
            "{field} must not have leading or trailing whitespace"
        )));
    }
    if value.contains('\0') || value.contains('\u{2028}') || value.contains('\u{2029}') {
        return Err(invalid(format!("{field} contains a forbidden separator")));
    }
    for c in value.chars() {
        if c.is_control() || c.is_whitespace() {
            return Err(invalid(format!("{field} must be single-line text")));
        }
    }
    Ok(())
}

fn validate_result_hash(value: &str) -> Result<(), WorkClaimError> {
    if value.is_empty() || value.trim().is_empty() {
        return Err(invalid("result_hash must not be empty"));
    }
    if value != value.trim() {
        return Err(invalid("result_hash must not have surrounding whitespace"));
    }
    if value.contains('\0') || value.contains('\u{2028}') || value.contains('\u{2029}') {
        return Err(invalid("result_hash contains a forbidden separator"));
    }
    for c in value.chars() {
        if c.is_control() {
            return Err(invalid("result_hash must be single-line text"));
        }
    }
    Ok(())
}

/// A normalized relative path prefix scope, e.g. `crates/slate-domain/src`.
/// A trailing slash is stripped, so `a/b/` and `a/b` name the same scope.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PathScope {
    normalized: String,
    segments: Vec<String>,
}

impl PathScope {
    pub fn new(raw: &str) -> Result<Self, WorkClaimError> {
        if raw.is_empty() {
            return Err(invalid("path scope must not be empty"));
        }
        if raw.starts_with('/') {
            return Err(invalid(format!(
                "path scope must be relative, not absolute: {raw}"
            )));
        }
        if raw.contains('\\') {
            return Err(invalid(format!(
                "path scope must use forward slashes only: {raw}"
            )));
        }
        if raw.contains('\0') || raw.contains('\u{2028}') || raw.contains('\u{2029}') {
            return Err(invalid(format!(
                "path scope contains a forbidden separator: {raw}"
            )));
        }
        for c in raw.chars() {
            if c.is_control() || c.is_whitespace() {
                return Err(invalid(format!(
                    "path scope must be single-line text without whitespace: {raw}"
                )));
            }
            if c == '*' || c == '?' {
                return Err(invalid(format!(
                    "path scope is a literal path, not a glob: {raw}"
                )));
            }
        }
        let normalized = raw.trim_end_matches('/').to_string();
        if normalized.is_empty() {
            return Err(invalid("path scope must not be empty"));
        }
        let mut segments = Vec::new();
        for segment in normalized.split('/') {
            if segment.is_empty() {
                return Err(invalid(format!(
                    "path scope contains an empty segment: {raw}"
                )));
            }
            if segment == "." || segment == ".." {
                return Err(invalid(format!("path scope contains a dot segment: {raw}")));
            }
            segments.push(segment.to_string());
        }
        Ok(Self {
            normalized,
            segments,
        })
    }

    pub fn normalized(&self) -> &str {
        &self.normalized
    }
    pub fn segments(&self) -> &[String] {
        &self.segments
    }
    /// True when every segment of `self` matches the leading segments of
    /// `other` (or they are identical). Segment-aware, so
    /// `crates/slate-domain` is not a prefix of `crates/slate-domain-extra`.
    pub fn is_prefix_of(&self, other: &Self) -> bool {
        self.segments.len() <= other.segments.len()
            && self
                .segments
                .iter()
                .zip(other.segments.iter())
                .all(|(a, b)| a == b)
    }
    /// Two scopes overlap when one is a segment prefix of the other.
    pub fn overlaps(&self, other: &Self) -> bool {
        self.is_prefix_of(other) || other.is_prefix_of(self)
    }
}

impl std::fmt::Display for PathScope {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.normalized)
    }
}
impl FromStr for PathScope {
    type Err = WorkClaimError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::new(s)
    }
}

/// Lifecycle of one persisted claim row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClaimStatus {
    Active,
    Completed,
    Released,
    Expired,
    Reclaimed,
}

impl ClaimStatus {
    fn as_str(self) -> &'static str {
        match self {
            Self::Active => "Active",
            Self::Completed => "Completed",
            Self::Released => "Released",
            Self::Expired => "Expired",
            Self::Reclaimed => "Reclaimed",
        }
    }
    fn from_str(text: &str) -> Result<Self, WorkClaimError> {
        match text {
            "Active" => Ok(Self::Active),
            "Completed" => Ok(Self::Completed),
            "Released" => Ok(Self::Released),
            "Expired" => Ok(Self::Expired),
            "Reclaimed" => Ok(Self::Reclaimed),
            other => Err(db_err(format!("stored claim status {other} is invalid"))),
        }
    }
    /// True only for a lease that can still be renewed or submitted at
    /// `now_ms` before its expiry is considered.
    pub fn is_active(self) -> bool {
        matches!(self, Self::Active)
    }
}

/// Pre-dispatch eligibility rechecked immediately before a lease is granted.
/// All four flags must be true and the snapshot must name the claimed issue.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EligibilitySnapshot {
    pub issue_id: String,
    pub is_ready: bool,
    pub blockers_resolved: bool,
    pub is_leaf: bool,
    pub packet_valid: bool,
}

impl EligibilitySnapshot {
    pub fn new(issue_id: impl Into<String>) -> Self {
        Self {
            issue_id: issue_id.into(),
            is_ready: true,
            blockers_resolved: true,
            is_leaf: true,
            packet_valid: true,
        }
    }
    pub fn eligible(issue_id: impl Into<String>) -> Self {
        Self::new(issue_id)
    }
    pub fn is_eligible_for(&self, issue_id: &str) -> bool {
        self.issue_id == issue_id
            && self.is_ready
            && self.blockers_resolved
            && self.is_leaf
            && self.packet_valid
    }
    pub fn rejection_reason(&self, issue_id: &str) -> Option<String> {
        if self.issue_id != issue_id {
            return Some(format!(
                "eligibility snapshot is for issue {} not {issue_id}",
                self.issue_id
            ));
        }
        if !self.is_ready {
            return Some(format!("issue {issue_id} is not ready"));
        }
        if !self.blockers_resolved {
            return Some(format!("issue {issue_id} has unresolved blockers"));
        }
        if !self.is_leaf {
            return Some(format!("issue {issue_id} is not a leaf issue"));
        }
        if !self.packet_valid {
            return Some(format!("issue {issue_id} packet is not valid"));
        }
        None
    }
}

/// A request to claim one issue for one attempt under the given path scopes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkClaimRequest {
    pub issue_id: String,
    pub owner_id: String,
    pub attempt_id: String,
    pub leased_paths: Vec<PathScope>,
    pub ttl_ms: u64,
}

impl WorkClaimRequest {
    /// Build a request, normalizing and validating every leased path.
    pub fn new(
        issue_id: impl Into<String>,
        owner_id: impl Into<String>,
        attempt_id: impl Into<String>,
        leased_paths: Vec<String>,
        ttl_ms: u64,
    ) -> Result<Self, WorkClaimError> {
        let mut scopes = Vec::with_capacity(leased_paths.len());
        for raw in &leased_paths {
            scopes.push(PathScope::new(raw)?);
        }
        Ok(Self {
            issue_id: issue_id.into(),
            owner_id: owner_id.into(),
            attempt_id: attempt_id.into(),
            leased_paths: scopes,
            ttl_ms,
        })
    }

    fn validate(&self) -> Result<(), WorkClaimError> {
        validate_id("issue_id", &self.issue_id)?;
        validate_id("owner_id", &self.owner_id)?;
        validate_id("attempt_id", &self.attempt_id)?;
        if self.ttl_ms == 0 {
            return Err(invalid("ttl_ms must be greater than 0"));
        }
        // Re-validate scopes in case the struct was built by literal.
        for scope in &self.leased_paths {
            PathScope::new(scope.normalized())?;
        }
        Ok(())
    }
}

/// One persisted lease row (or the outcome snapshot of one).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkClaimLease {
    pub issue_id: String,
    pub owner_id: String,
    pub attempt_id: String,
    pub fence_epoch: u64,
    pub leased_paths: Vec<PathScope>,
    pub acquired_at_ms: u64,
    pub expires_at_ms: u64,
    pub status: ClaimStatus,
    pub result_hash: Option<String>,
}

impl WorkClaimLease {
    /// True while the lease can still be renewed or submitted at `now_ms`.
    pub fn is_live_at(&self, now_ms: u64) -> bool {
        self.status.is_active() && self.expires_at_ms > now_ms
    }
}

/// Outcome of a claim attempt that did not fail with a storage error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClaimOutcome {
    Acquired {
        lease: WorkClaimLease,
    },
    AlreadyClaimed {
        holder_owner_id: String,
        holder_attempt_id: String,
        expires_at_ms: u64,
    },
    PathConflict {
        conflicting_issue_id: String,
        conflicting_owner_id: String,
        conflicting_path: String,
    },
    Ineligible {
        reason: String,
    },
}

impl ClaimOutcome {
    pub fn lease(&self) -> Option<&WorkClaimLease> {
        match self {
            Self::Acquired { lease } => Some(lease),
            _ => None,
        }
    }
    pub fn is_acquired(&self) -> bool {
        matches!(self, Self::Acquired { .. })
    }
}

/// Accepted result submission: the completed lease, with its result hash.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SubmissionResult {
    pub lease: WorkClaimLease,
}

impl SubmissionResult {
    pub fn result_hash(&self) -> Option<&str> {
        self.lease.result_hash.as_deref()
    }
}

fn push_len_prefixed(out: &mut String, field: &str) {
    out.push_str(&field.len().to_string());
    out.push(':');
    out.push_str(field);
}
fn take_len_prefixed<'a>(rest: &mut &'a str) -> Result<&'a str, WorkClaimError> {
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
fn encode_paths(paths: &[PathScope]) -> String {
    let mut out = String::new();
    for path in paths {
        push_len_prefixed(&mut out, path.normalized());
    }
    out
}
fn decode_paths(s: &str) -> Result<Vec<PathScope>, WorkClaimError> {
    let mut rest = s;
    let mut out = Vec::new();
    while !rest.is_empty() {
        out.push(PathScope::new(take_len_prefixed(&mut rest)?)?);
    }
    Ok(out)
}

const SQL_CREATE_MIGRATIONS: &str = "CREATE TABLE IF NOT EXISTS work_claim_migrations (version INTEGER PRIMARY KEY, applied_at_ms INTEGER NOT NULL)";
const SQL_SELECT_MIGRATION_VERSION: &str =
    "SELECT version FROM work_claim_migrations ORDER BY version DESC LIMIT 1";
const SQL_INSERT_MIGRATION: &str =
    "INSERT OR IGNORE INTO work_claim_migrations (version, applied_at_ms) VALUES (?1, ?2)";
const SQL_CREATE_CLAIMS: &str = "CREATE TABLE IF NOT EXISTS work_claims (attempt_id TEXT PRIMARY KEY, issue_id TEXT NOT NULL, owner_id TEXT NOT NULL, fence_epoch INTEGER NOT NULL, leased_paths_enc TEXT NOT NULL, acquired_at_ms INTEGER NOT NULL, expires_at_ms INTEGER NOT NULL, status TEXT NOT NULL, result_hash TEXT)";
const SQL_CREATE_FENCES: &str = "CREATE TABLE IF NOT EXISTS work_claim_fences (issue_id TEXT PRIMARY KEY, last_epoch INTEGER NOT NULL)";
const SQL_CREATE_ACTIVE_INDEX: &str = "CREATE UNIQUE INDEX IF NOT EXISTS idx_work_claims_one_active_per_issue ON work_claims (issue_id) WHERE status = 'Active'";
const SQL_CREATE_ISSUE_INDEX: &str =
    "CREATE INDEX IF NOT EXISTS idx_work_claims_issue ON work_claims (issue_id, fence_epoch)";
const SQL_SELECT_ACTIVE_FOR_ISSUE: &str = "SELECT issue_id, owner_id, attempt_id, fence_epoch, leased_paths_enc, acquired_at_ms, expires_at_ms, status, result_hash FROM work_claims WHERE issue_id = ?1 AND status = 'Active' ORDER BY fence_epoch DESC LIMIT 1";
const SQL_SELECT_LIVE_CLAIMS: &str = "SELECT issue_id, owner_id, attempt_id, fence_epoch, leased_paths_enc, acquired_at_ms, expires_at_ms, status, result_hash FROM work_claims WHERE status = 'Active' AND expires_at_ms > ?1 ORDER BY issue_id, fence_epoch";
const SQL_SELECT_BY_ATTEMPT: &str = "SELECT issue_id, owner_id, attempt_id, fence_epoch, leased_paths_enc, acquired_at_ms, expires_at_ms, status, result_hash FROM work_claims WHERE attempt_id = ?1";
const SQL_SELECT_FOR_ISSUE: &str = "SELECT issue_id, owner_id, attempt_id, fence_epoch, leased_paths_enc, acquired_at_ms, expires_at_ms, status, result_hash FROM work_claims WHERE issue_id = ?1 ORDER BY fence_epoch";
const SQL_SELECT_LAST_EPOCH: &str = "SELECT last_epoch FROM work_claim_fences WHERE issue_id = ?1";
const SQL_UPSERT_FENCE: &str = "INSERT INTO work_claim_fences (issue_id, last_epoch) VALUES (?1, ?2) ON CONFLICT (issue_id) DO UPDATE SET last_epoch = excluded.last_epoch";
const SQL_INSERT_CLAIM: &str = "INSERT INTO work_claims (attempt_id, issue_id, owner_id, fence_epoch, leased_paths_enc, acquired_at_ms, expires_at_ms, status, result_hash) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)";
const SQL_UPDATE_STATUS: &str = "UPDATE work_claims SET status = ?1 WHERE attempt_id = ?2";
const SQL_UPDATE_EXPIRY: &str = "UPDATE work_claims SET expires_at_ms = ?1 WHERE attempt_id = ?2";
const SQL_UPDATE_COMPLETED: &str =
    "UPDATE work_claims SET status = ?1, result_hash = ?2 WHERE attempt_id = ?3";

#[derive(Debug)]
struct Inner {
    conn: rusqlite::Connection,
}

/// Durable SQLite work-claim coordinator. Clone shares one connection;
/// separate `open` calls on one file get separate WAL connections and are
/// still mutually exclusive through `BEGIN IMMEDIATE` transactions.
#[derive(Clone, Debug)]
pub struct WorkClaimStore {
    inner: Arc<Mutex<Inner>>,
}

fn row_to_lease(row: &rusqlite::Row<'_>) -> Result<WorkClaimLease, rusqlite::Error> {
    let status_text: String = row.get(7)?;
    let status = ClaimStatus::from_str(&status_text).map_err(|_| rusqlite::Error::InvalidQuery)?;
    let paths_enc: String = row.get(4)?;
    let leased_paths = decode_paths(&paths_enc).map_err(|_| rusqlite::Error::InvalidQuery)?;
    Ok(WorkClaimLease {
        issue_id: row.get(0)?,
        owner_id: row.get(1)?,
        attempt_id: row.get(2)?,
        fence_epoch: u64::try_from(row.get::<_, i64>(3)?).unwrap_or(0),
        leased_paths,
        acquired_at_ms: u64::try_from(row.get::<_, i64>(5)?).unwrap_or(0),
        expires_at_ms: u64::try_from(row.get::<_, i64>(6)?).unwrap_or(0),
        status,
        result_hash: row.get(8)?,
    })
}

fn load_active_for_issue(
    conn: &rusqlite::Connection,
    issue_id: &str,
) -> Result<Option<WorkClaimLease>, WorkClaimError> {
    conn.query_row(
        SQL_SELECT_ACTIVE_FOR_ISSUE,
        rusqlite::params![issue_id],
        row_to_lease,
    )
    .optional()
    .map_err(db_err)
}
fn load_by_attempt(
    conn: &rusqlite::Connection,
    attempt_id: &str,
) -> Result<Option<WorkClaimLease>, WorkClaimError> {
    conn.query_row(
        SQL_SELECT_BY_ATTEMPT,
        rusqlite::params![attempt_id],
        row_to_lease,
    )
    .optional()
    .map_err(db_err)
}
fn load_live_claims(
    conn: &rusqlite::Connection,
    now_ms: u64,
) -> Result<Vec<WorkClaimLease>, WorkClaimError> {
    let now_i64 = u64_to_i64(now_ms, "now_ms")?;
    let mut stmt = conn.prepare(SQL_SELECT_LIVE_CLAIMS).map_err(db_err)?;
    let rows = stmt
        .query_map(rusqlite::params![now_i64], row_to_lease)
        .map_err(db_err)?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(db_err)?);
    }
    Ok(out)
}
fn load_for_issue(
    conn: &rusqlite::Connection,
    issue_id: &str,
) -> Result<Vec<WorkClaimLease>, WorkClaimError> {
    let mut stmt = conn.prepare(SQL_SELECT_FOR_ISSUE).map_err(db_err)?;
    let rows = stmt
        .query_map(rusqlite::params![issue_id], row_to_lease)
        .map_err(db_err)?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(db_err)?);
    }
    Ok(out)
}

/// The exact-match stale check shared by renew, submit, and release.
/// Returns the matching live lease, or a `StaleLease` error. A matching
/// but expired lease is first marked `Expired` inside the caller's
/// transaction so later lookups report the true terminal status.
fn require_live_lease(
    tx: &rusqlite::Transaction<'_>,
    issue_id: &str,
    owner_id: &str,
    attempt_id: &str,
    fence_epoch: u64,
    now_ms: u64,
) -> Result<WorkClaimLease, WorkClaimError> {
    let active = load_active_for_issue(tx, issue_id)?;
    match active {
        None => Err(stale(format!(
            "no active lease for issue {issue_id} held by {owner_id}"
        ))),
        Some(lease)
            if lease.owner_id == owner_id
                && lease.attempt_id == attempt_id
                && lease.fence_epoch == fence_epoch =>
        {
            if lease.expires_at_ms <= now_ms {
                tx.execute(
                    SQL_UPDATE_STATUS,
                    rusqlite::params![ClaimStatus::Expired.as_str(), attempt_id],
                )
                .map_err(db_err)?;
                return Err(stale(format!(
                    "lease for issue {issue_id} attempt {attempt_id} expired at {}",
                    lease.expires_at_ms
                )));
            }
            Ok(lease)
        }
        Some(lease) => Err(stale(format!(
            "issue {issue_id} is held by attempt {} at fence epoch {}, not attempt {attempt_id} at fence epoch {fence_epoch}",
            lease.attempt_id, lease.fence_epoch
        ))),
    }
}

impl WorkClaimStore {
    /// Open the SQLite claim store at `path`, creating parent dirs and
    /// applying the schema idempotently on a WAL connection.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, WorkClaimError> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(db_err)?;
            }
        }
        let mut conn = rusqlite::Connection::open(path).map_err(db_err)?;
        conn.execute_batch(
            "PRAGMA foreign_keys = ON; PRAGMA journal_mode = WAL; PRAGMA busy_timeout = 5000;",
        )
        .map_err(db_err)?;
        Self::migrate(&mut conn)?;
        Ok(Self {
            inner: Arc::new(Mutex::new(Inner { conn })),
        })
    }

    /// Open an ephemeral in-memory claim store.
    pub fn open_in_memory() -> Result<Self, WorkClaimError> {
        let mut conn = rusqlite::Connection::open_in_memory().map_err(db_err)?;
        conn.execute_batch("PRAGMA foreign_keys = ON;")
            .map_err(db_err)?;
        Self::migrate(&mut conn)?;
        Ok(Self {
            inner: Arc::new(Mutex::new(Inner { conn })),
        })
    }

    fn migrate(conn: &mut rusqlite::Connection) -> Result<(), WorkClaimError> {
        conn.execute_batch(SQL_CREATE_MIGRATIONS).map_err(db_err)?;
        let version: Option<i64> = conn
            .query_row(SQL_SELECT_MIGRATION_VERSION, [], |r| r.get(0))
            .optional()
            .map_err(db_err)?;
        if version.unwrap_or(0) >= 1 {
            return Ok(());
        }
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(db_err)?;
        tx.execute_batch(SQL_CREATE_CLAIMS).map_err(db_err)?;
        tx.execute_batch(SQL_CREATE_FENCES).map_err(db_err)?;
        tx.execute_batch(SQL_CREATE_ACTIVE_INDEX).map_err(db_err)?;
        tx.execute_batch(SQL_CREATE_ISSUE_INDEX).map_err(db_err)?;
        tx.execute(
            SQL_INSERT_MIGRATION,
            rusqlite::params![1_i64, u64_to_i64(now_ms(), "applied_at_ms")?],
        )
        .map_err(db_err)?;
        tx.commit().map_err(db_err)?;
        Ok(())
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, Inner>, WorkClaimError> {
        self.inner
            .lock()
            .map_err(|_| db_err("work claim lock poisoned"))
    }
}

impl WorkClaimStore {
    /// Try to claim `request.issue_id` for one attempt, inside a single
    /// `BEGIN IMMEDIATE` transaction. Eligibility is rechecked there,
    /// immediately before granting: an ineligible snapshot creates no
    /// lease. An expired active claim for the issue is marked
    /// `Reclaimed` and replaced with a lease at the next fence epoch,
    /// while a live claim yields `AlreadyClaimed`. Any path overlap with
    /// a live claim on any issue yields `PathConflict`.
    pub fn try_acquire_claim(
        &self,
        request: &WorkClaimRequest,
        eligibility_check: &EligibilitySnapshot,
        now_ms: u64,
    ) -> Result<ClaimOutcome, WorkClaimError> {
        request.validate()?;
        let expires_at_ms = expiry_from(now_ms, request.ttl_ms)?;
        let now_i64 = u64_to_i64(now_ms, "now_ms")?;
        let expires_i64 = u64_to_i64(expires_at_ms, "expires_at_ms")?;

        let mut inner = self.lock()?;
        let tx = inner
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(db_err)?;

        // Pre-dispatch recheck, inside the granting transaction.
        if let Some(reason) = eligibility_check.rejection_reason(&request.issue_id) {
            tx.commit().map_err(db_err)?;
            return Ok(ClaimOutcome::Ineligible { reason });
        }

        // Duplicate-issue and lost-worker handling for this issue.
        if let Some(existing) = load_active_for_issue(&tx, &request.issue_id)? {
            if existing.expires_at_ms > now_ms {
                tx.commit().map_err(db_err)?;
                return Ok(ClaimOutcome::AlreadyClaimed {
                    holder_owner_id: existing.owner_id,
                    holder_attempt_id: existing.attempt_id,
                    expires_at_ms: existing.expires_at_ms,
                });
            }
            tx.execute(
                SQL_UPDATE_STATUS,
                rusqlite::params![ClaimStatus::Reclaimed.as_str(), existing.attempt_id],
            )
            .map_err(db_err)?;
        }

        // Path-overlap coordination across every live claim.
        let live = load_live_claims(&tx, now_ms)?;
        for holder in &live {
            for held in &holder.leased_paths {
                for wanted in &request.leased_paths {
                    if held.overlaps(wanted) {
                        tx.commit().map_err(db_err)?;
                        return Ok(ClaimOutcome::PathConflict {
                            conflicting_issue_id: holder.issue_id.clone(),
                            conflicting_owner_id: holder.owner_id.clone(),
                            conflicting_path: held.normalized().to_string(),
                        });
                    }
                }
            }
        }

        // Attempt ids are unique per attempt across all history.
        if load_by_attempt(&tx, &request.attempt_id)?.is_some() {
            return Err(invalid(format!(
                "attempt_id {} has already been used",
                request.attempt_id
            )));
        }

        // Strictly monotonic fence epoch per issue, computed in Rust.
        let prev_epoch: Option<i64> = tx
            .query_row(
                SQL_SELECT_LAST_EPOCH,
                rusqlite::params![request.issue_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_err)?;
        let prev = match prev_epoch {
            Some(v) => i64_to_u64(v, "fence_epoch")?,
            None => 0,
        };
        let fence_epoch = prev
            .checked_add(1)
            .ok_or_else(|| invalid("fence_epoch overflows u64"))?;
        let fence_i64 = u64_to_i64(fence_epoch, "fence_epoch")?;

        tx.execute(
            SQL_UPSERT_FENCE,
            rusqlite::params![request.issue_id, fence_i64],
        )
        .map_err(db_err)?;
        tx.execute(
            SQL_INSERT_CLAIM,
            rusqlite::params![
                request.attempt_id,
                request.issue_id,
                request.owner_id,
                fence_i64,
                encode_paths(&request.leased_paths),
                now_i64,
                expires_i64,
                ClaimStatus::Active.as_str(),
                Option::<String>::None,
            ],
        )
        .map_err(db_err)?;
        tx.commit().map_err(db_err)?;

        Ok(ClaimOutcome::Acquired {
            lease: WorkClaimLease {
                issue_id: request.issue_id.clone(),
                owner_id: request.owner_id.clone(),
                attempt_id: request.attempt_id.clone(),
                fence_epoch,
                leased_paths: request.leased_paths.clone(),
                acquired_at_ms: now_ms,
                expires_at_ms,
                status: ClaimStatus::Active,
                result_hash: None,
            },
        })
    }

    /// Extend a live lease. Only the exact `(owner_id, attempt_id,
    /// fence_epoch)` holder of a non-expired active lease may renew;
    /// expired or reclaimed holders get `StaleLease`.
    #[allow(clippy::too_many_arguments)]
    pub fn renew_lease(
        &self,
        issue_id: &str,
        owner_id: &str,
        attempt_id: &str,
        fence_epoch: u64,
        new_ttl_ms: u64,
        now_ms: u64,
    ) -> Result<WorkClaimLease, WorkClaimError> {
        validate_id("issue_id", issue_id)?;
        validate_id("owner_id", owner_id)?;
        validate_id("attempt_id", attempt_id)?;
        let new_expires_at_ms = expiry_from(now_ms, new_ttl_ms)?;
        let new_expires_i64 = u64_to_i64(new_expires_at_ms, "expires_at_ms")?;

        let mut inner = self.lock()?;
        let tx = inner
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(db_err)?;
        let mut lease =
            match require_live_lease(&tx, issue_id, owner_id, attempt_id, fence_epoch, now_ms) {
                Ok(lease) => lease,
                Err(e) => {
                    // Commit so an expired-holder marking inside the check persists.
                    let _ = tx.commit();
                    return Err(e);
                }
            };
        tx.execute(
            SQL_UPDATE_EXPIRY,
            rusqlite::params![new_expires_i64, attempt_id],
        )
        .map_err(db_err)?;
        tx.commit().map_err(db_err)?;
        lease.expires_at_ms = new_expires_at_ms;
        Ok(lease)
    }

    /// Submit a result for a claim. Succeeds only while the exact
    /// `(owner_id, attempt_id, fence_epoch)` still holds the active
    /// non-expired lease; stale or expired submissions are rejected with
    /// `StaleLease` and record nothing. On success the claim is marked
    /// `Completed`, the result hash is persisted, and its path locks are
    /// released immediately.
    #[allow(clippy::too_many_arguments)]
    pub fn submit_result(
        &self,
        issue_id: &str,
        owner_id: &str,
        attempt_id: &str,
        fence_epoch: u64,
        result_hash: &str,
        now_ms: u64,
    ) -> Result<SubmissionResult, WorkClaimError> {
        validate_id("issue_id", issue_id)?;
        validate_id("owner_id", owner_id)?;
        validate_id("attempt_id", attempt_id)?;
        validate_result_hash(result_hash)?;

        let mut inner = self.lock()?;
        let tx = inner
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(db_err)?;
        let mut lease =
            match require_live_lease(&tx, issue_id, owner_id, attempt_id, fence_epoch, now_ms) {
                Ok(lease) => lease,
                Err(e) => {
                    // Commit so an expired-holder marking inside the check persists.
                    let _ = tx.commit();
                    return Err(e);
                }
            };
        tx.execute(
            SQL_UPDATE_COMPLETED,
            rusqlite::params![ClaimStatus::Completed.as_str(), result_hash, attempt_id],
        )
        .map_err(db_err)?;
        tx.commit().map_err(db_err)?;
        lease.status = ClaimStatus::Completed;
        lease.result_hash = Some(result_hash.to_string());
        Ok(SubmissionResult { lease })
    }

    /// Explicitly release a live lease held by the exact caller. The
    /// claim is marked `Released` and its path locks free immediately.
    #[allow(clippy::too_many_arguments)]
    pub fn release_claim(
        &self,
        issue_id: &str,
        owner_id: &str,
        attempt_id: &str,
        fence_epoch: u64,
        now_ms: u64,
    ) -> Result<WorkClaimLease, WorkClaimError> {
        validate_id("issue_id", issue_id)?;
        validate_id("owner_id", owner_id)?;
        validate_id("attempt_id", attempt_id)?;

        let mut inner = self.lock()?;
        let tx = inner
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(db_err)?;
        let mut lease =
            match require_live_lease(&tx, issue_id, owner_id, attempt_id, fence_epoch, now_ms) {
                Ok(lease) => lease,
                Err(e) => {
                    // Commit so an expired-holder marking inside the check persists.
                    let _ = tx.commit();
                    return Err(e);
                }
            };
        tx.execute(
            SQL_UPDATE_STATUS,
            rusqlite::params![ClaimStatus::Released.as_str(), attempt_id],
        )
        .map_err(db_err)?;
        tx.commit().map_err(db_err)?;
        lease.status = ClaimStatus::Released;
        Ok(lease)
    }

    /// The live (active, non-expired at `now_ms`) claim for an issue.
    pub fn active_claim(
        &self,
        issue_id: &str,
        now_ms: u64,
    ) -> Result<Option<WorkClaimLease>, WorkClaimError> {
        validate_id("issue_id", issue_id)?;
        let inner = self.lock()?;
        let lease = load_active_for_issue(&inner.conn, issue_id)?;
        Ok(lease.filter(|l| l.is_live_at(now_ms)))
    }

    /// Load one claim row by its unique attempt id, any status.
    pub fn get_claim_by_attempt(
        &self,
        attempt_id: &str,
    ) -> Result<Option<WorkClaimLease>, WorkClaimError> {
        validate_id("attempt_id", attempt_id)?;
        let inner = self.lock()?;
        load_by_attempt(&inner.conn, attempt_id)
    }

    /// Every claim row for an issue, ordered by fence epoch.
    pub fn claims_for_issue(&self, issue_id: &str) -> Result<Vec<WorkClaimLease>, WorkClaimError> {
        validate_id("issue_id", issue_id)?;
        let inner = self.lock()?;
        load_for_issue(&inner.conn, issue_id)
    }

    /// Every live claim at `now_ms`, ordered by issue then fence epoch.
    pub fn list_active_claims(&self, now_ms: u64) -> Result<Vec<WorkClaimLease>, WorkClaimError> {
        let inner = self.lock()?;
        load_live_claims(&inner.conn, now_ms)
    }
}
