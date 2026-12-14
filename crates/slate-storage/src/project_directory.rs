//! Durable SQLite-backed searchable project directory (SLA-57).
//!
//! Catalogs reusable assets (concepts, visual references, characters,
//! environments, props, voices, skill packages) by stable identity
//! `(project_id, asset_id)` and immutable, monotonically increasing
//! revision. A published revision never mutates: re-registering the same
//! revision with identical fields is idempotent, with differing fields it
//! conflicts, and a new revision must be exactly previous-max-plus-one.
//!
//! Every read takes an explicit `project_id` and filters strictly by it,
//! so two shorts in one project resolve the exact same pinned entry while
//! another project never sees this project's assets. Entries store a
//! content hash pointer only; no raw generated media bytes are kept here.
//!
//! All SQL below is static `&'static str` literals with bound `?1`/`?2`
//! parameters; no SQL is built dynamically.

use rusqlite::OptionalExtension;
use slate_domain::{ContentHash, ProjectId, Revision, ShortId};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::str::FromStr;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

/// Closed set of catalogued asset kinds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum DirectoryAssetKind {
    Concept,
    VisualReference,
    Character,
    Environment,
    Prop,
    Voice,
    SkillPackage,
}

impl DirectoryAssetKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Concept => "concept",
            Self::VisualReference => "visual-reference",
            Self::Character => "character",
            Self::Environment => "environment",
            Self::Prop => "prop",
            Self::Voice => "voice",
            Self::SkillPackage => "skill-package",
        }
    }
}

impl std::str::FromStr for DirectoryAssetKind {
    type Err = DirectoryError;

    fn from_str(value: &str) -> Result<Self, DirectoryError> {
        match value {
            "concept" => Ok(Self::Concept),
            "visual-reference" => Ok(Self::VisualReference),
            "character" => Ok(Self::Character),
            "environment" => Ok(Self::Environment),
            "prop" => Ok(Self::Prop),
            "voice" => Ok(Self::Voice),
            "skill-package" => Ok(Self::SkillPackage),
            other => Err(db_err(format!("stored directory kind {other} is invalid"))),
        }
    }
}

impl std::fmt::Display for DirectoryAssetKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Where an asset came from. Reference and terms only; never credentials.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssetSource {
    pub origin_kind: String,
    pub reference: String,
    pub license_or_terms: String,
}

/// How an asset may be used. Restrictions are free-form single-line notes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsagePermissions {
    pub allow_in_shorts: bool,
    pub allow_commercial_export: bool,
    pub restrictions: Vec<String>,
}

impl UsagePermissions {
    pub fn new(
        allow_in_shorts: bool,
        allow_commercial_export: bool,
        restrictions: Vec<String>,
    ) -> Self {
        Self {
            allow_in_shorts,
            allow_commercial_export,
            restrictions,
        }
    }

    pub fn unrestricted() -> Self {
        Self::new(true, true, Vec::new())
    }
}

/// One immutable revision of one catalogued asset within one project.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirectoryEntry {
    pub project_id: ProjectId,
    pub asset_id: String,
    pub kind: DirectoryAssetKind,
    pub revision: Revision,
    pub title: String,
    pub summary: String,
    pub source: AssetSource,
    pub usage_permissions: UsagePermissions,
    /// Normalized (trimmed, lowercased, deduplicated, sorted) exact tags.
    pub tags: Vec<String>,
    /// Immutable pointer to the verified artifact or definition blob.
    pub content_hash: ContentHash,
    pub created_at_ms: u64,
}

/// Search filters for [`ProjectDirectoryStore::search`]. All filters are
/// combined (logical and). `limit` of 0 means the default of 100; the
/// effective limit is always capped at 1000.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DirectoryQuery {
    pub kind: Option<DirectoryAssetKind>,
    /// Exact tag match, compared after lowercase normalization.
    pub tag: Option<String>,
    /// Case-insensitive substring matched against asset_id, title, summary.
    pub text_query: Option<String>,
    /// When false (default), only the latest revision per asset is returned.
    pub include_all_revisions: bool,
    pub limit: usize,
}

impl DirectoryQuery {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_kind(mut self, kind: DirectoryAssetKind) -> Self {
        self.kind = Some(kind);
        self
    }

    pub fn with_tag(mut self, tag: impl Into<String>) -> Self {
        self.tag = Some(tag.into());
        self
    }

    pub fn with_text_query(mut self, text_query: impl Into<String>) -> Self {
        self.text_query = Some(text_query.into());
        self
    }

    pub fn with_limit(mut self, limit: usize) -> Self {
        self.limit = limit;
        self
    }

    /// Bounded result size: 0 selects the default 100, capped at 1000.
    pub fn effective_limit(&self) -> usize {
        if self.limit == 0 {
            100
        } else {
            self.limit.min(1000)
        }
    }
}

/// Errors from the project directory store. Reads for another project's
/// asset return [`DirectoryError::NotFound`], never leaking existence.
#[derive(Debug)]
pub enum DirectoryError {
    NotFound {
        project_id: ProjectId,
        asset_id: String,
        revision: Option<Revision>,
    },
    Unauthorized {
        project_id: ProjectId,
        asset_id: String,
    },
    Conflict {
        reason: String,
    },
    InvalidInput {
        reason: String,
    },
    StorageFailed {
        reason: String,
    },
}

impl std::fmt::Display for DirectoryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound {
                project_id,
                asset_id,
                revision,
            } => match revision {
                Some(revision) => {
                    write!(
                        f,
                        "directory entry not found: {project_id} {asset_id}@{revision:?}"
                    )
                }
                None => write!(f, "directory entry not found: {project_id} {asset_id}"),
            },
            Self::Unauthorized {
                project_id,
                asset_id,
            } => write!(f, "unauthorized directory read: {project_id} {asset_id}"),
            Self::Conflict { reason } => write!(f, "directory conflict: {reason}"),
            Self::InvalidInput { reason } => write!(f, "invalid directory input: {reason}"),
            Self::StorageFailed { reason } => {
                write!(f, "directory storage failed: {reason}")
            }
        }
    }
}
impl std::error::Error for DirectoryError {}

fn db_err(reason: impl std::fmt::Display) -> DirectoryError {
    DirectoryError::StorageFailed {
        reason: reason.to_string(),
    }
}
fn invalid(reason: impl std::fmt::Display) -> DirectoryError {
    DirectoryError::InvalidInput {
        reason: reason.to_string(),
    }
}
fn conflict(reason: impl std::fmt::Display) -> DirectoryError {
    DirectoryError::Conflict {
        reason: reason.to_string(),
    }
}
fn not_found(project_id: &ProjectId, asset_id: &str, revision: Option<Revision>) -> DirectoryError {
    DirectoryError::NotFound {
        project_id: project_id.clone(),
        asset_id: asset_id.to_string(),
        revision,
    }
}
fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}
fn u64_to_i64(v: u64, what: &str) -> Result<i64, DirectoryError> {
    i64::try_from(v).map_err(|e| db_err(format!("{what} {v} overflows i64: {e}")))
}
fn i64_to_u64(v: i64, what: &str) -> Result<u64, DirectoryError> {
    u64::try_from(v).map_err(|e| db_err(format!("stored {what} {v} is negative: {e}")))
}
fn i64_to_rev(v: i64) -> Result<Revision, DirectoryError> {
    u64::try_from(v)
        .map(Revision::new)
        .map_err(|e| db_err(format!("stored revision {v} is invalid: {e}")))
}
fn bool_to_i64(v: bool) -> i64 {
    if v {
        1
    } else {
        0
    }
}
fn i64_to_bool(v: i64, what: &str) -> Result<bool, DirectoryError> {
    match v {
        0 => Ok(false),
        1 => Ok(true),
        other => Err(db_err(format!("stored {what} {other} is invalid"))),
    }
}
fn is_unique_violation(e: &rusqlite::Error) -> bool {
    matches!(e, rusqlite::Error::SqliteFailure(f, _) if f.extended_code == 2067 || f.code == rusqlite::ffi::ErrorCode::ConstraintViolation)
}

fn validate_asset_id(asset_id: &str) -> Result<(), DirectoryError> {
    if asset_id.is_empty() || asset_id.trim().is_empty() {
        return Err(invalid("asset_id must not be empty"));
    }
    if asset_id != asset_id.trim() {
        return Err(invalid(
            "asset_id must not have leading or trailing whitespace",
        ));
    }
    if asset_id == "." || asset_id.contains("..") {
        return Err(invalid("asset_id must not contain a parent reference"));
    }
    for c in asset_id.chars() {
        if c.is_control() || c.is_whitespace() || c == '/' || c == '\\' {
            return Err(invalid(format!(
                "asset_id contains a forbidden character: {asset_id}"
            )));
        }
    }
    if asset_id.contains('\u{2028}') || asset_id.contains('\u{2029}') {
        return Err(invalid("asset_id contains a line separator"));
    }
    Ok(())
}

fn validate_single_line(field: &str, value: &str) -> Result<(), DirectoryError> {
    if value.chars().any(|c| c.is_control()) {
        return Err(invalid(format!("{field} must be single-line text")));
    }
    Ok(())
}

fn normalize_tag(raw: &str) -> Result<String, DirectoryError> {
    let tag = raw.trim().to_lowercase();
    if tag.is_empty() {
        return Err(invalid("tag must not be empty"));
    }
    if tag.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(invalid(format!(
            "tag contains whitespace or control text: {raw}"
        )));
    }
    Ok(tag)
}

fn normalized_query_tag(raw: &str) -> Option<String> {
    let tag = raw.trim().to_lowercase();
    if tag.is_empty() {
        None
    } else {
        Some(tag)
    }
}

fn normalize_entry(entry: &DirectoryEntry) -> Result<DirectoryEntry, DirectoryError> {
    validate_asset_id(&entry.asset_id)?;
    if entry.revision.value() == 0 {
        return Err(invalid("revision must be at least 1"));
    }
    if entry.title.trim().is_empty() {
        return Err(invalid("title must not be empty"));
    }
    validate_single_line("title", &entry.title)?;
    validate_single_line("summary", &entry.summary)?;
    validate_single_line("source.origin_kind", &entry.source.origin_kind)?;
    validate_single_line("source.reference", &entry.source.reference)?;
    validate_single_line("source.license_or_terms", &entry.source.license_or_terms)?;
    if entry.source.origin_kind.trim().is_empty() {
        return Err(invalid("source.origin_kind must not be empty"));
    }
    if entry.source.reference.trim().is_empty() {
        return Err(invalid("source.reference must not be empty"));
    }
    for restriction in &entry.usage_permissions.restrictions {
        if restriction.trim().is_empty() {
            return Err(invalid("usage restriction must not be empty"));
        }
        validate_single_line("usage restriction", restriction)?;
    }
    let mut tags = BTreeSet::new();
    for tag in &entry.tags {
        tags.insert(normalize_tag(tag)?);
    }
    let mut normalized = entry.clone();
    normalized.tags = tags.into_iter().collect();
    Ok(normalized)
}

fn push_len_prefixed(out: &mut String, field: &str) {
    out.push_str(&field.len().to_string());
    out.push(':');
    out.push_str(field);
}
fn take_len_prefixed<'a>(rest: &mut &'a str) -> Result<&'a str, DirectoryError> {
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
fn encode_str_list(items: &[String]) -> String {
    let mut out = String::new();
    for item in items {
        push_len_prefixed(&mut out, item);
    }
    out
}
fn decode_str_list(s: &str) -> Result<Vec<String>, DirectoryError> {
    let mut rest = s;
    let mut out = Vec::new();
    while !rest.is_empty() {
        out.push(take_len_prefixed(&mut rest)?.to_string());
    }
    Ok(out)
}

const SQL_CREATE_MIGRATIONS: &str = "CREATE TABLE IF NOT EXISTS project_directory_migrations (version INTEGER PRIMARY KEY, applied_at_ms INTEGER NOT NULL)";
const SQL_SELECT_MIGRATION_VERSION: &str = "SELECT MAX(version) FROM project_directory_migrations";
const SQL_INSERT_MIGRATION: &str =
    "INSERT OR IGNORE INTO project_directory_migrations (version, applied_at_ms) VALUES (1, ?1)";
const SCHEMA_V1: &str = "
CREATE TABLE IF NOT EXISTS directory_entries (
    project_id TEXT NOT NULL,
    asset_id TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('concept', 'visual-reference', 'character', 'environment', 'prop', 'voice', 'skill-package')),
    revision INTEGER NOT NULL CHECK (revision >= 1),
    title TEXT NOT NULL,
    summary TEXT NOT NULL,
    source_origin_kind TEXT NOT NULL,
    source_reference TEXT NOT NULL,
    source_license_or_terms TEXT NOT NULL,
    allow_in_shorts INTEGER NOT NULL CHECK (allow_in_shorts IN (0, 1)),
    allow_commercial_export INTEGER NOT NULL CHECK (allow_commercial_export IN (0, 1)),
    restrictions_enc TEXT NOT NULL,
    content_hash TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL,
    PRIMARY KEY (project_id, asset_id, revision)
);
CREATE TABLE IF NOT EXISTS directory_entry_tags (
    project_id TEXT NOT NULL,
    asset_id TEXT NOT NULL,
    revision INTEGER NOT NULL,
    tag TEXT NOT NULL,
    PRIMARY KEY (project_id, asset_id, revision, tag),
    FOREIGN KEY (project_id, asset_id, revision)
        REFERENCES directory_entries(project_id, asset_id, revision)
);
CREATE INDEX IF NOT EXISTS idx_directory_tags_tag
    ON directory_entry_tags(tag, project_id);
CREATE INDEX IF NOT EXISTS idx_directory_entries_project_asset
    ON directory_entries(project_id, asset_id, revision);
";
const SQL_SELECT_ENTRY_BY_REVISION: &str = "SELECT project_id, asset_id, kind, revision, title, summary, source_origin_kind, source_reference, source_license_or_terms, allow_in_shorts, allow_commercial_export, restrictions_enc, content_hash, created_at_ms FROM directory_entries WHERE project_id = ?1 AND asset_id = ?2 AND revision = ?3";
const SQL_SELECT_LATEST_ENTRY: &str = "SELECT project_id, asset_id, kind, revision, title, summary, source_origin_kind, source_reference, source_license_or_terms, allow_in_shorts, allow_commercial_export, restrictions_enc, content_hash, created_at_ms FROM directory_entries WHERE project_id = ?1 AND asset_id = ?2 ORDER BY revision DESC LIMIT 1";
const SQL_SELECT_REVISIONS_ASC: &str = "SELECT revision FROM directory_entries WHERE project_id = ?1 AND asset_id = ?2 ORDER BY revision ASC";
const SQL_SELECT_MAX_REVISION: &str =
    "SELECT MAX(revision) FROM directory_entries WHERE project_id = ?1 AND asset_id = ?2";
const SQL_SELECT_ALL_BY_PROJECT: &str = "SELECT project_id, asset_id, kind, revision, title, summary, source_origin_kind, source_reference, source_license_or_terms, allow_in_shorts, allow_commercial_export, restrictions_enc, content_hash, created_at_ms FROM directory_entries WHERE project_id = ?1 ORDER BY asset_id ASC, revision ASC";
const SQL_SELECT_TAGS_FOR_ENTRY: &str = "SELECT tag FROM directory_entry_tags WHERE project_id = ?1 AND asset_id = ?2 AND revision = ?3 ORDER BY tag ASC";
const SQL_SELECT_ALL_TAGS_BY_PROJECT: &str = "SELECT asset_id, revision, tag FROM directory_entry_tags WHERE project_id = ?1 ORDER BY asset_id ASC, revision ASC, tag ASC";
const SQL_INSERT_ENTRY: &str = "INSERT INTO directory_entries (project_id, asset_id, kind, revision, title, summary, source_origin_kind, source_reference, source_license_or_terms, allow_in_shorts, allow_commercial_export, restrictions_enc, content_hash, created_at_ms) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)";
const SQL_INSERT_TAG: &str = "INSERT INTO directory_entry_tags (project_id, asset_id, revision, tag) VALUES (?1, ?2, ?3, ?4)";

#[derive(Debug)]
struct Inner {
    conn: rusqlite::Connection,
}

/// SQLite-backed searchable project directory. Clone shares one connection;
/// separate `open` calls on one file get separate WAL connections.
#[derive(Clone, Debug)]
pub struct ProjectDirectoryStore {
    inner: Arc<Mutex<Inner>>,
}

fn entry_from_row(row: &rusqlite::Row<'_>) -> Result<DirectoryEntry, rusqlite::Error> {
    let conv = |e: DirectoryError| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(e))
    };
    let project_raw: String = row.get(0)?;
    let kind_raw: String = row.get(2)?;
    let hash_raw: String = row.get(12)?;
    let restrictions_raw: String = row.get(11)?;
    Ok(DirectoryEntry {
        project_id: ProjectId::new(project_raw).map_err(|e| conv(db_err(e)))?,
        asset_id: row.get(1)?,
        kind: DirectoryAssetKind::from_str(&kind_raw).map_err(conv)?,
        revision: i64_to_rev(row.get::<_, i64>(3)?).map_err(conv)?,
        title: row.get(4)?,
        summary: row.get(5)?,
        source: AssetSource {
            origin_kind: row.get(6)?,
            reference: row.get(7)?,
            license_or_terms: row.get(8)?,
        },
        usage_permissions: UsagePermissions {
            allow_in_shorts: i64_to_bool(row.get(9)?, "allow_in_shorts").map_err(conv)?,
            allow_commercial_export: i64_to_bool(row.get(10)?, "allow_commercial_export")
                .map_err(conv)?,
            restrictions: decode_str_list(&restrictions_raw).map_err(conv)?,
        },
        tags: Vec::new(),
        content_hash: ContentHash::new(hash_raw).map_err(|e| conv(db_err(e)))?,
        created_at_ms: i64_to_u64(row.get::<_, i64>(13)?, "created_at_ms").map_err(conv)?,
    })
}

fn load_tags(
    conn: &rusqlite::Connection,
    project_id: &ProjectId,
    asset_id: &str,
    revision: Revision,
) -> Result<Vec<String>, DirectoryError> {
    let mut stmt = conn.prepare(SQL_SELECT_TAGS_FOR_ENTRY).map_err(db_err)?;
    let rev_i64 = u64_to_i64(revision.value(), "revision")?;
    let rows = stmt
        .query_map(
            rusqlite::params![project_id.as_str(), asset_id, rev_i64],
            |r| r.get::<_, String>(0),
        )
        .map_err(db_err)?;
    let mut tags = Vec::new();
    for row in rows {
        tags.push(row.map_err(db_err)?);
    }
    Ok(tags)
}

fn load_entry(
    conn: &rusqlite::Connection,
    project_id: &ProjectId,
    asset_id: &str,
    revision: Revision,
) -> Result<Option<DirectoryEntry>, DirectoryError> {
    let mut stmt = conn.prepare(SQL_SELECT_ENTRY_BY_REVISION).map_err(db_err)?;
    let rev_i64 = u64_to_i64(revision.value(), "revision")?;
    let found = stmt
        .query_row(
            rusqlite::params![project_id.as_str(), asset_id, rev_i64],
            entry_from_row,
        )
        .optional()
        .map_err(db_err)?;
    match found {
        None => Ok(None),
        Some(mut entry) => {
            entry.tags = load_tags(conn, project_id, asset_id, revision)?;
            Ok(Some(entry))
        }
    }
}

fn load_max_revision(
    conn: &rusqlite::Connection,
    project_id: &ProjectId,
    asset_id: &str,
) -> Result<Option<Revision>, DirectoryError> {
    let raw: Option<i64> = conn
        .query_row(
            SQL_SELECT_MAX_REVISION,
            rusqlite::params![project_id.as_str(), asset_id],
            |r| r.get(0),
        )
        .map_err(db_err)?;
    match raw {
        None => Ok(None),
        Some(v) => Ok(Some(i64_to_rev(v)?)),
    }
}

fn load_all_tags_by_project(
    conn: &rusqlite::Connection,
    project_id: &ProjectId,
) -> Result<BTreeMap<(String, u64), Vec<String>>, DirectoryError> {
    let mut stmt = conn
        .prepare(SQL_SELECT_ALL_TAGS_BY_PROJECT)
        .map_err(db_err)?;
    let rows = stmt
        .query_map(rusqlite::params![project_id.as_str()], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
            ))
        })
        .map_err(db_err)?;
    let mut map: BTreeMap<(String, u64), Vec<String>> = BTreeMap::new();
    for row in rows {
        let (asset_id, rev_raw, tag) = row.map_err(db_err)?;
        let rev = i64_to_u64(rev_raw, "revision")?;
        map.entry((asset_id, rev)).or_default().push(tag);
    }
    Ok(map)
}

impl ProjectDirectoryStore {
    /// Open the SQLite directory store at `path`, creating parent dirs and
    /// applying versioned migrations idempotently.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, DirectoryError> {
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
            inner: Arc::new(Mutex::new(Inner { conn })),
        })
    }

    /// Open an ephemeral in-memory directory store (tests and previews).
    pub fn open_in_memory() -> Result<Self, DirectoryError> {
        let mut conn = rusqlite::Connection::open_in_memory().map_err(db_err)?;
        conn.execute_batch("PRAGMA foreign_keys = ON;")
            .map_err(db_err)?;
        Self::migrate(&mut conn)?;
        Ok(Self {
            inner: Arc::new(Mutex::new(Inner { conn })),
        })
    }

    fn migrate(conn: &mut rusqlite::Connection) -> Result<(), DirectoryError> {
        conn.execute_batch(SQL_CREATE_MIGRATIONS).map_err(db_err)?;
        let version: Option<i64> = conn
            .query_row(SQL_SELECT_MIGRATION_VERSION, [], |r| r.get(0))
            .map_err(db_err)?;
        if version.unwrap_or(0) >= 1 {
            return Ok(());
        }
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(db_err)?;
        tx.execute_batch(SCHEMA_V1).map_err(db_err)?;
        tx.execute(
            SQL_INSERT_MIGRATION,
            rusqlite::params![u64_to_i64(now_ms(), "applied_at_ms")?],
        )
        .map_err(db_err)?;
        tx.commit().map_err(db_err)?;
        Ok(())
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, Inner>, DirectoryError> {
        self.inner
            .lock()
            .map_err(|_| db_err("project directory lock poisoned"))
    }

    /// Next revision that may be appended for this asset: 1 when none exists,
    /// otherwise current maximum plus one (checked). `register` re-checks
    /// this inside its `BEGIN IMMEDIATE` transaction, so a stale hint can
    /// never skip or overwrite a revision.
    pub fn next_revision(
        &self,
        project_id: &ProjectId,
        asset_id: &str,
    ) -> Result<Revision, DirectoryError> {
        validate_asset_id(asset_id)?;
        let inner = self.lock()?;
        match load_max_revision(&inner.conn, project_id, asset_id)? {
            None => Ok(Revision::new(1)),
            Some(max) => max
                .next()
                .map_err(|e| db_err(format!("next revision after {max:?} overflows: {e}"))),
        }
    }

    /// Register one immutable entry. Identical re-registration of the same
    /// `(project_id, asset_id, revision)` succeeds idempotently; differing
    /// fields conflict. A new asset must start at revision 1 and each append
    /// must be previous maximum plus one.
    pub fn register(&self, entry: &DirectoryEntry) -> Result<DirectoryEntry, DirectoryError> {
        let normalized = normalize_entry(entry)?;
        let mut inner = self.lock()?;
        let tx = inner
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(db_err)?;
        if let Some(existing) = load_entry(
            &tx,
            &normalized.project_id,
            &normalized.asset_id,
            normalized.revision,
        )? {
            if existing == normalized {
                tx.commit().map_err(db_err)?;
                return Ok(existing);
            }
            return Err(conflict(format!(
                "entry {}@{} already exists with different fields in project {}",
                normalized.asset_id,
                normalized.revision.value(),
                normalized.project_id.as_str()
            )));
        }
        let expected = match load_max_revision(&tx, &normalized.project_id, &normalized.asset_id)? {
            None => Revision::new(1),
            Some(max) => max
                .next()
                .map_err(|e| db_err(format!("next revision after {max:?} overflows: {e}")))?,
        };
        if normalized.revision != expected {
            return Err(conflict(format!(
                "asset {} in project {} must append revision {} next, got {}",
                normalized.asset_id,
                normalized.project_id.as_str(),
                expected.value(),
                normalized.revision.value()
            )));
        }
        let insert_result = tx.execute(
            SQL_INSERT_ENTRY,
            rusqlite::params![
                normalized.project_id.as_str(),
                normalized.asset_id,
                normalized.kind.as_str(),
                u64_to_i64(normalized.revision.value(), "revision")?,
                normalized.title.as_str(),
                normalized.summary.as_str(),
                normalized.source.origin_kind.as_str(),
                normalized.source.reference.as_str(),
                normalized.source.license_or_terms.as_str(),
                bool_to_i64(normalized.usage_permissions.allow_in_shorts),
                bool_to_i64(normalized.usage_permissions.allow_commercial_export),
                encode_str_list(&normalized.usage_permissions.restrictions),
                normalized.content_hash.as_str(),
                u64_to_i64(normalized.created_at_ms, "created_at_ms")?,
            ],
        );
        if let Err(e) = insert_result {
            if is_unique_violation(&e) {
                return Err(conflict(format!(
                    "entry {}@{} already exists in project {}",
                    normalized.asset_id,
                    normalized.revision.value(),
                    normalized.project_id.as_str()
                )));
            }
            return Err(db_err(e));
        }
        for tag in &normalized.tags {
            tx.execute(
                SQL_INSERT_TAG,
                rusqlite::params![
                    normalized.project_id.as_str(),
                    normalized.asset_id,
                    u64_to_i64(normalized.revision.value(), "revision")?,
                    tag,
                ],
            )
            .map_err(|e| {
                if is_unique_violation(&e) {
                    conflict(format!("duplicate tag {tag} for {}", normalized.asset_id))
                } else {
                    db_err(e)
                }
            })?;
        }
        tx.commit().map_err(db_err)?;
        Ok(normalized)
    }
}

impl ProjectDirectoryStore {
    /// Fetch one exact pinned revision inside `project_id` only.
    pub fn get_revision(
        &self,
        project_id: &ProjectId,
        asset_id: &str,
        revision: Revision,
    ) -> Result<DirectoryEntry, DirectoryError> {
        validate_asset_id(asset_id)?;
        if revision.value() == 0 {
            return Err(invalid("revision must be at least 1"));
        }
        let inner = self.lock()?;
        load_entry(&inner.conn, project_id, asset_id, revision)
            .and_then(|found| found.ok_or_else(|| not_found(project_id, asset_id, Some(revision))))
    }

    /// Fetch the highest revision of an asset inside `project_id` only.
    pub fn get_latest(
        &self,
        project_id: &ProjectId,
        asset_id: &str,
    ) -> Result<DirectoryEntry, DirectoryError> {
        validate_asset_id(asset_id)?;
        let inner = self.lock()?;
        let mut stmt = inner
            .conn
            .prepare(SQL_SELECT_LATEST_ENTRY)
            .map_err(db_err)?;
        let found = stmt
            .query_row(
                rusqlite::params![project_id.as_str(), asset_id],
                entry_from_row,
            )
            .optional()
            .map_err(db_err)?;
        match found {
            None => Err(not_found(project_id, asset_id, None)),
            Some(mut entry) => {
                entry.tags = load_tags(&inner.conn, project_id, asset_id, entry.revision)?;
                Ok(entry)
            }
        }
    }

    /// All registered revisions of an asset in ascending order. An asset
    /// owned by another project (or unknown) yields an empty list.
    pub fn list_revisions(
        &self,
        project_id: &ProjectId,
        asset_id: &str,
    ) -> Result<Vec<Revision>, DirectoryError> {
        validate_asset_id(asset_id)?;
        let inner = self.lock()?;
        let mut stmt = inner
            .conn
            .prepare(SQL_SELECT_REVISIONS_ASC)
            .map_err(db_err)?;
        let rows = stmt
            .query_map(rusqlite::params![project_id.as_str(), asset_id], |r| {
                r.get::<_, i64>(0)
            })
            .map_err(db_err)?;
        let mut revisions = Vec::new();
        for row in rows {
            revisions.push(i64_to_rev(row.map_err(db_err)?)?);
        }
        Ok(revisions)
    }

    /// Search one project's catalog. Rows are loaded strictly for
    /// `project_id`; when `include_all_revisions` is false only the latest
    /// revision per asset participates, then kind, exact normalized tag,
    /// and case-insensitive text filters apply. Text matching is a plain
    /// Rust substring test, so `%` and `_` in the query are literal text.
    /// Results are ordered by asset_id then revision and capped by
    /// [`DirectoryQuery::effective_limit`].
    pub fn search(
        &self,
        project_id: &ProjectId,
        query: &DirectoryQuery,
    ) -> Result<Vec<DirectoryEntry>, DirectoryError> {
        let inner = self.lock()?;
        let mut entries: Vec<DirectoryEntry> = {
            let mut stmt = inner
                .conn
                .prepare(SQL_SELECT_ALL_BY_PROJECT)
                .map_err(db_err)?;
            let rows = stmt
                .query_map(rusqlite::params![project_id.as_str()], entry_from_row)
                .map_err(db_err)?;
            let mut collected = Vec::new();
            for row in rows {
                collected.push(row.map_err(db_err)?);
            }
            collected
        };
        let tag_map = load_all_tags_by_project(&inner.conn, project_id)?;
        for entry in &mut entries {
            let key = (entry.asset_id.clone(), entry.revision.value());
            if let Some(tags) = tag_map.get(&key) {
                entry.tags = tags.clone();
            }
        }
        if !query.include_all_revisions {
            let mut latest: BTreeMap<String, DirectoryEntry> = BTreeMap::new();
            for entry in entries {
                latest.insert(entry.asset_id.clone(), entry);
            }
            entries = latest.into_values().collect();
        }
        let wanted_tag = query.tag.as_deref().and_then(normalized_query_tag);
        let needle = query
            .text_query
            .as_deref()
            .filter(|text| !text.trim().is_empty())
            .map(|text| text.to_lowercase());
        let mut results: Vec<DirectoryEntry> = Vec::new();
        for entry in entries {
            if let Some(kind) = query.kind {
                if entry.kind != kind {
                    continue;
                }
            }
            if let Some(tag) = &wanted_tag {
                if !entry.tags.iter().any(|t| t == tag) {
                    continue;
                }
            }
            if let Some(text) = &needle {
                let in_asset = entry.asset_id.to_lowercase().contains(text.as_str());
                let in_title = entry.title.to_lowercase().contains(text.as_str());
                let in_summary = entry.summary.to_lowercase().contains(text.as_str());
                if !in_asset && !in_title && !in_summary {
                    continue;
                }
            }
            results.push(entry);
        }
        results.truncate(query.effective_limit());
        Ok(results)
    }

    /// Resolve the exact pinned revision an asset for a short in
    /// `project_id`. The explicit project scope is authoritative here: the
    /// caller establishes that `short_id` belongs to that project (for
    /// example in Chunk 0 against the run store), and this lookup can only
    /// ever return entries owned by that same project. Two shorts in the
    /// project therefore resolve the identical pinned entry, while a short
    /// scoped to another project receives `NotFound`.
    pub fn resolve_for_short(
        &self,
        project_id: &ProjectId,
        short_id: &ShortId,
        asset_id: &str,
        pinned_revision: Revision,
    ) -> Result<DirectoryEntry, DirectoryError> {
        if short_id.as_str().trim().is_empty() {
            return Err(invalid("short_id must not be empty"));
        }
        self.get_revision(project_id, asset_id, pinned_revision)
    }
}
