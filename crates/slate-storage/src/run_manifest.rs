//! Durable SQLite-backed immutable run manifests (SLA-63).
//!
//! When a short run starts, every shared directory asset it uses is
//! resolved at that moment to one exact `(asset_id, kind, revision,
//! content_hash)` and pinned, together with short-local overrides and
//! pinned skills, into an immutable manifest row set. Later directory
//! revisions never change what an already-pinned run resolves, and a
//! local override lives only on its own run manifest: it is never
//! written to [`ProjectDirectoryStore`] and never leaks into another
//! short or run.
//!
//! Pinning is strict: re-pinning a run identically is idempotent and
//! re-pinning with different entries, overrides, or skills conflicts.
//! Every read is scoped by `project_id`, so another project receives
//! `NotFound` and never learns that a manifest or asset exists.
//!
//! All SQL below is static `&'static str` literals with bound
//! parameters; no SQL is built dynamically.

use crate::project_directory::{DirectoryAssetKind, DirectoryError, ProjectDirectoryStore};
use rusqlite::OptionalExtension;
use slate_domain::{ContentHash, PinnedSkillRef, ProjectId, Revision, RunId, ShortId};
use std::collections::BTreeSet;
use std::path::Path;
use std::str::FromStr;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

/// One shared directory asset requested for a run. `revision: None`
/// snapshots the directory's current latest revision at pin time;
/// `Some(revision)` pins that exact revision.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SharedAssetRequest {
    pub asset_id: String,
    pub revision: Option<Revision>,
}

/// Alias matching the wording of the pin request.
pub type RequestedSharedAsset = SharedAssetRequest;

impl SharedAssetRequest {
    pub fn latest(asset_id: impl Into<String>) -> Self {
        Self {
            asset_id: asset_id.into(),
            revision: None,
        }
    }

    pub fn pinned(asset_id: impl Into<String>, revision: Revision) -> Self {
        Self {
            asset_id: asset_id.into(),
            revision: Some(revision),
        }
    }
}

/// One short-local override pinned on a run manifest only. It never
/// persists to the project directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalOverride {
    pub local_id: String,
    pub replaces_asset_id: Option<String>,
    pub kind: DirectoryAssetKind,
    pub content_hash: ContentHash,
    pub summary: String,
    pub persists_to_directory: bool,
}

/// Alias matching the override row stored on a manifest.
pub type LocalOverrideEntry = LocalOverride;

impl LocalOverride {
    pub fn new(
        local_id: impl Into<String>,
        replaces_asset_id: Option<String>,
        kind: DirectoryAssetKind,
        content_hash: ContentHash,
        summary: impl Into<String>,
    ) -> Self {
        Self {
            local_id: local_id.into(),
            replaces_asset_id,
            kind,
            content_hash,
            summary: summary.into(),
            persists_to_directory: false,
        }
    }
}

/// One shared directory entry exactly as pinned for a run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PinnedSharedEntry {
    pub asset_id: String,
    pub kind: DirectoryAssetKind,
    pub revision: Revision,
    pub content_hash: ContentHash,
}

/// Alias matching the manifest entry wording.
pub type ManifestSharedEntry = PinnedSharedEntry;

/// The asset a run resolves for one id: a local override wins over
/// the exact pinned shared revision.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResolvedManifestAsset {
    Shared(PinnedSharedEntry),
    LocalOverride(LocalOverride),
}

/// Short alias for the resolved asset type.
pub type ResolvedAsset = ResolvedManifestAsset;

impl ResolvedManifestAsset {
    pub fn kind(&self) -> DirectoryAssetKind {
        match self {
            Self::Shared(entry) => entry.kind,
            Self::LocalOverride(entry) => entry.kind,
        }
    }

    pub fn content_hash(&self) -> &ContentHash {
        match self {
            Self::Shared(entry) => &entry.content_hash,
            Self::LocalOverride(entry) => &entry.content_hash,
        }
    }

    /// Shared revision for a shared entry; `None` for a local override.
    pub fn revision(&self) -> Option<Revision> {
        match self {
            Self::Shared(entry) => Some(entry.revision),
            Self::LocalOverride(_) => None,
        }
    }

    pub fn is_local_override(&self) -> bool {
        matches!(self, Self::LocalOverride(_))
    }
}

/// Immutable snapshot of everything one run pinned at its start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunManifest {
    pub project_id: ProjectId,
    pub short_id: ShortId,
    pub run_id: RunId,
    pub shared_entries: Vec<PinnedSharedEntry>,
    pub local_overrides: Vec<LocalOverride>,
    pub skills: Vec<PinnedSkillRef>,
    pub created_at_ms: u64,
}

impl RunManifest {
    /// Resolve one asset id inside this manifest only. A local
    /// override replacing `asset_id` (or whose own `local_id` equals
    /// it) wins over the exact pinned shared revision.
    pub fn resolve_asset(&self, asset_id: &str) -> Option<ResolvedManifestAsset> {
        for entry in &self.local_overrides {
            if entry.local_id == asset_id || entry.replaces_asset_id.as_deref() == Some(asset_id) {
                return Some(ResolvedManifestAsset::LocalOverride(entry.clone()));
            }
        }
        self.shared_entries
            .iter()
            .find(|entry| entry.asset_id == asset_id)
            .map(|entry| ResolvedManifestAsset::Shared(entry.clone()))
    }
}

/// Errors from the run manifest store. Scoped reads for another
/// project return [`ManifestError::NotFound`], never leaking existence.
#[derive(Debug)]
pub enum ManifestError {
    NotFound {
        project_id: ProjectId,
        run_id: RunId,
        asset_id: Option<String>,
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

impl std::fmt::Display for ManifestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound {
                project_id,
                run_id,
                asset_id,
            } => match asset_id {
                Some(asset_id) => {
                    write!(
                        f,
                        "run manifest asset not found: {project_id} {run_id} {asset_id}"
                    )
                }
                None => write!(f, "run manifest not found: {project_id} {run_id}"),
            },
            Self::Conflict { reason } => write!(f, "run manifest conflict: {reason}"),
            Self::InvalidInput { reason } => write!(f, "invalid run manifest input: {reason}"),
            Self::StorageFailed { reason } => write!(f, "run manifest storage failed: {reason}"),
        }
    }
}

impl std::error::Error for ManifestError {}

fn db_err(reason: impl std::fmt::Display) -> ManifestError {
    ManifestError::StorageFailed {
        reason: reason.to_string(),
    }
}
fn invalid(reason: impl std::fmt::Display) -> ManifestError {
    ManifestError::InvalidInput {
        reason: reason.to_string(),
    }
}
fn conflict(reason: impl std::fmt::Display) -> ManifestError {
    ManifestError::Conflict {
        reason: reason.to_string(),
    }
}
fn not_found(project_id: &ProjectId, run_id: &RunId, asset_id: Option<String>) -> ManifestError {
    ManifestError::NotFound {
        project_id: project_id.clone(),
        run_id: run_id.clone(),
        asset_id,
    }
}
fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}
fn u64_to_i64(v: u64, what: &str) -> Result<i64, ManifestError> {
    i64::try_from(v).map_err(|e| db_err(format!("{what} {v} overflows i64: {e}")))
}
fn i64_to_u64(v: i64, what: &str) -> Result<u64, ManifestError> {
    u64::try_from(v).map_err(|e| db_err(format!("stored {what} {v} is negative: {e}")))
}
fn i64_to_rev(v: i64) -> Result<Revision, ManifestError> {
    u64::try_from(v)
        .map(Revision::new)
        .map_err(|e| db_err(format!("stored revision {v} is invalid: {e}")))
}
fn is_unique_violation(e: &rusqlite::Error) -> bool {
    matches!(e, rusqlite::Error::SqliteFailure(f, _) if f.extended_code == 2067 || f.code == rusqlite::ffi::ErrorCode::ConstraintViolation)
}

fn kind_from_stored(raw: &str) -> Result<DirectoryAssetKind, ManifestError> {
    DirectoryAssetKind::from_str(raw).map_err(db_err)
}

fn validate_local_id(local_id: &str) -> Result<(), ManifestError> {
    if local_id.is_empty() || local_id.trim().is_empty() {
        return Err(invalid("local override local_id must not be empty"));
    }
    if local_id != local_id.trim() {
        return Err(invalid(
            "local override local_id must not have leading or trailing whitespace",
        ));
    }
    if local_id == "." || local_id.contains("..") {
        return Err(invalid(
            "local override local_id must not contain a parent reference",
        ));
    }
    for c in local_id.chars() {
        if c.is_control() || c.is_whitespace() || c == '/' || c == '\\' {
            return Err(invalid(format!(
                "local override local_id contains a forbidden character: {local_id}"
            )));
        }
    }
    if local_id.contains('\u{2028}') || local_id.contains('\u{2029}') {
        return Err(invalid("local override local_id contains a line separator"));
    }
    Ok(())
}

fn validate_replaces_asset_id(asset_id: &str) -> Result<(), ManifestError> {
    if asset_id.is_empty() || asset_id.trim().is_empty() {
        return Err(invalid(
            "local override replaces_asset_id must not be empty",
        ));
    }
    if asset_id != asset_id.trim() {
        return Err(invalid(
            "local override replaces_asset_id must not have leading or trailing whitespace",
        ));
    }
    for c in asset_id.chars() {
        if c.is_control() || c.is_whitespace() || c == '/' || c == '\\' {
            return Err(invalid(format!(
                "local override replaces_asset_id contains a forbidden character: {asset_id}"
            )));
        }
    }
    Ok(())
}

fn validate_single_line(field: &str, value: &str) -> Result<(), ManifestError> {
    if value.chars().any(|c| c.is_control()) {
        return Err(invalid(format!("{field} must be single-line text")));
    }
    Ok(())
}

fn map_directory_error(
    err: DirectoryError,
    project_id: &ProjectId,
    run_id: &RunId,
    asset_id: &str,
) -> ManifestError {
    match err {
        DirectoryError::NotFound { .. } => {
            not_found(project_id, run_id, Some(asset_id.to_string()))
        }
        DirectoryError::InvalidInput { reason } => invalid(reason),
        DirectoryError::Conflict { reason } => conflict(reason),
        other => db_err(other),
    }
}

const SQL_CREATE_MIGRATIONS: &str = "CREATE TABLE IF NOT EXISTS run_manifest_migrations (version INTEGER PRIMARY KEY, applied_at_ms INTEGER NOT NULL)";
const SQL_SELECT_MIGRATION_VERSION: &str = "SELECT MAX(version) FROM run_manifest_migrations";
const SQL_INSERT_MIGRATION: &str =
    "INSERT OR IGNORE INTO run_manifest_migrations (version, applied_at_ms) VALUES (1, ?1)";
const SCHEMA_V1: &str = "
CREATE TABLE IF NOT EXISTS run_manifests (
    project_id TEXT NOT NULL,
    run_id TEXT NOT NULL,
    short_id TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL,
    PRIMARY KEY (project_id, run_id)
);
CREATE TABLE IF NOT EXISTS run_manifest_entries (
    project_id TEXT NOT NULL,
    run_id TEXT NOT NULL,
    asset_id TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('concept', 'visual-reference', 'character', 'environment', 'prop', 'voice', 'skill-package')),
    revision INTEGER NOT NULL CHECK (revision >= 1),
    content_hash TEXT NOT NULL,
    PRIMARY KEY (project_id, run_id, asset_id),
    FOREIGN KEY (project_id, run_id)
        REFERENCES run_manifests(project_id, run_id)
);
CREATE TABLE IF NOT EXISTS run_manifest_local_overrides (
    project_id TEXT NOT NULL,
    run_id TEXT NOT NULL,
    local_id TEXT NOT NULL,
    replaces_asset_id TEXT,
    kind TEXT NOT NULL CHECK (kind IN ('concept', 'visual-reference', 'character', 'environment', 'prop', 'voice', 'skill-package')),
    content_hash TEXT NOT NULL,
    summary TEXT NOT NULL,
    persists_to_directory INTEGER NOT NULL CHECK (persists_to_directory = 0),
    PRIMARY KEY (project_id, run_id, local_id),
    FOREIGN KEY (project_id, run_id)
        REFERENCES run_manifests(project_id, run_id)
);
CREATE TABLE IF NOT EXISTS run_manifest_skills (
    project_id TEXT NOT NULL,
    run_id TEXT NOT NULL,
    skill_id TEXT NOT NULL,
    version TEXT NOT NULL,
    content_hash TEXT NOT NULL,
    PRIMARY KEY (project_id, run_id, skill_id),
    FOREIGN KEY (project_id, run_id)
        REFERENCES run_manifests(project_id, run_id)
);
CREATE INDEX IF NOT EXISTS idx_run_manifest_entries_run
    ON run_manifest_entries(project_id, run_id);
CREATE INDEX IF NOT EXISTS idx_run_manifest_overrides_run
    ON run_manifest_local_overrides(project_id, run_id);
CREATE INDEX IF NOT EXISTS idx_run_manifest_skills_run
    ON run_manifest_skills(project_id, run_id);
";
const SQL_SELECT_MANIFEST: &str =
    "SELECT project_id, run_id, short_id, created_at_ms FROM run_manifests WHERE project_id = ?1 AND run_id = ?2";
const SQL_SELECT_ENTRIES: &str = "SELECT asset_id, kind, revision, content_hash FROM run_manifest_entries WHERE project_id = ?1 AND run_id = ?2 ORDER BY asset_id ASC";
const SQL_SELECT_OVERRIDES: &str = "SELECT local_id, replaces_asset_id, kind, content_hash, summary, persists_to_directory FROM run_manifest_local_overrides WHERE project_id = ?1 AND run_id = ?2 ORDER BY local_id ASC";
const SQL_SELECT_SKILLS: &str = "SELECT skill_id, version, content_hash FROM run_manifest_skills WHERE project_id = ?1 AND run_id = ?2 ORDER BY skill_id ASC";
const SQL_INSERT_MANIFEST: &str =
    "INSERT INTO run_manifests (project_id, run_id, short_id, created_at_ms) VALUES (?1, ?2, ?3, ?4)";
const SQL_INSERT_ENTRY: &str = "INSERT INTO run_manifest_entries (project_id, run_id, asset_id, kind, revision, content_hash) VALUES (?1, ?2, ?3, ?4, ?5, ?6)";
const SQL_INSERT_OVERRIDE: &str = "INSERT INTO run_manifest_local_overrides (project_id, run_id, local_id, replaces_asset_id, kind, content_hash, summary, persists_to_directory) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)";
const SQL_INSERT_SKILL: &str = "INSERT INTO run_manifest_skills (project_id, run_id, skill_id, version, content_hash) VALUES (?1, ?2, ?3, ?4, ?5)";

#[derive(Debug)]
struct Inner {
    conn: rusqlite::Connection,
}

/// SQLite-backed immutable run manifest store. Clone shares one
/// connection; separate `open` calls on one file get separate WAL
/// connections.
#[derive(Clone, Debug)]
pub struct RunManifestStore {
    inner: Arc<Mutex<Inner>>,
}

fn load_manifest_rows(
    conn: &rusqlite::Connection,
    project_id: &ProjectId,
    short_id: ShortId,
    run_id: &RunId,
    created_at_ms: u64,
) -> Result<RunManifest, ManifestError> {
    let mut shared_entries = Vec::new();
    {
        let mut stmt = conn.prepare(SQL_SELECT_ENTRIES).map_err(db_err)?;
        let rows = stmt
            .query_map(
                rusqlite::params![project_id.as_str(), run_id.as_str()],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)?,
                        r.get::<_, String>(3)?,
                    ))
                },
            )
            .map_err(db_err)?;
        for row in rows {
            let (asset_id, kind_raw, revision_raw, hash_raw) = row.map_err(db_err)?;
            shared_entries.push(PinnedSharedEntry {
                asset_id,
                kind: kind_from_stored(&kind_raw)?,
                revision: i64_to_rev(revision_raw)?,
                content_hash: ContentHash::new(hash_raw).map_err(db_err)?,
            });
        }
    }
    let mut local_overrides = Vec::new();
    {
        let mut stmt = conn.prepare(SQL_SELECT_OVERRIDES).map_err(db_err)?;
        let rows = stmt
            .query_map(
                rusqlite::params![project_id.as_str(), run_id.as_str()],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, Option<String>>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, i64>(5)?,
                    ))
                },
            )
            .map_err(db_err)?;
        for row in rows {
            let (local_id, replaces_asset_id, kind_raw, hash_raw, summary, persists) =
                row.map_err(db_err)?;
            if persists != 0 {
                return Err(db_err(
                    "stored local override persists_to_directory must be 0",
                ));
            }
            local_overrides.push(LocalOverride {
                local_id,
                replaces_asset_id,
                kind: kind_from_stored(&kind_raw)?,
                content_hash: ContentHash::new(hash_raw).map_err(db_err)?,
                summary,
                persists_to_directory: false,
            });
        }
    }
    let mut skills = Vec::new();
    {
        let mut stmt = conn.prepare(SQL_SELECT_SKILLS).map_err(db_err)?;
        let rows = stmt
            .query_map(
                rusqlite::params![project_id.as_str(), run_id.as_str()],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                },
            )
            .map_err(db_err)?;
        for row in rows {
            let (skill_id, version, hash_raw) = row.map_err(db_err)?;
            skills.push(PinnedSkillRef {
                skill_id,
                version,
                content_hash: ContentHash::new(hash_raw).map_err(db_err)?,
            });
        }
    }
    Ok(RunManifest {
        project_id: project_id.clone(),
        short_id,
        run_id: run_id.clone(),
        shared_entries,
        local_overrides,
        skills,
        created_at_ms,
    })
}

fn load_existing(
    conn: &rusqlite::Connection,
    project_id: &ProjectId,
    run_id: &RunId,
) -> Result<Option<RunManifest>, ManifestError> {
    let found = conn
        .query_row(
            SQL_SELECT_MANIFEST,
            rusqlite::params![project_id.as_str(), run_id.as_str()],
            |r| Ok((r.get::<_, String>(2)?, r.get::<_, i64>(3)?)),
        )
        .optional()
        .map_err(db_err)?;
    match found {
        None => Ok(None),
        Some((short_raw, created_raw)) => {
            let short_id = ShortId::new(short_raw).map_err(db_err)?;
            let created_at_ms = i64_to_u64(created_raw, "created_at_ms")?;
            Ok(Some(load_manifest_rows(
                conn,
                project_id,
                short_id,
                run_id,
                created_at_ms,
            )?))
        }
    }
}

impl RunManifestStore {
    /// Open the SQLite manifest store at `path`, creating parent dirs
    /// and applying versioned migrations idempotently.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, ManifestError> {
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

    /// Open an ephemeral in-memory manifest store (tests and previews).
    pub fn open_in_memory() -> Result<Self, ManifestError> {
        let mut conn = rusqlite::Connection::open_in_memory().map_err(db_err)?;
        conn.execute_batch("PRAGMA foreign_keys = ON;")
            .map_err(db_err)?;
        Self::migrate(&mut conn)?;
        Ok(Self {
            inner: Arc::new(Mutex::new(Inner { conn })),
        })
    }

    fn migrate(conn: &mut rusqlite::Connection) -> Result<(), ManifestError> {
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

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, Inner>, ManifestError> {
        self.inner
            .lock()
            .map_err(|_| db_err("run manifest lock poisoned"))
    }

    /// Pin one immutable run manifest. Every requested shared asset is
    /// resolved strictly inside `project_id` (explicit revision, or the
    /// directory latest at this moment) before anything is stored.
    /// Local overrides and skills are recorded only on this run.
    /// Identical re-pinning returns the stored manifest; differing
    /// re-pinning conflicts and writes nothing.
    #[allow(clippy::too_many_arguments)]
    pub fn pin_run_manifest(
        &self,
        directory: &ProjectDirectoryStore,
        project_id: &ProjectId,
        short_id: &ShortId,
        run_id: &RunId,
        requested_shared_assets: &[SharedAssetRequest],
        local_overrides: &[LocalOverride],
        pinned_skills: &[PinnedSkillRef],
    ) -> Result<RunManifest, ManifestError> {
        if short_id.as_str().trim().is_empty() {
            return Err(invalid("short_id must not be empty"));
        }
        let mut seen_assets = BTreeSet::new();
        for request in requested_shared_assets {
            if !seen_assets.insert(request.asset_id.clone()) {
                return Err(invalid(format!(
                    "duplicate requested shared asset: {}",
                    request.asset_id
                )));
            }
            if let Some(revision) = request.revision {
                if revision.value() == 0 {
                    return Err(invalid("requested revision must be at least 1"));
                }
            }
        }
        let mut seen_locals = BTreeSet::new();
        let mut seen_replaces = BTreeSet::new();
        for entry in local_overrides {
            validate_local_id(&entry.local_id)?;
            if entry.persists_to_directory {
                return Err(invalid(
                    "local override persists_to_directory must be false; overrides never write to the project directory",
                ));
            }
            validate_single_line("local override summary", &entry.summary)?;
            if let Some(replaces) = &entry.replaces_asset_id {
                validate_replaces_asset_id(replaces)?;
                if !seen_replaces.insert(replaces.clone()) {
                    return Err(invalid(format!(
                        "duplicate local override replaces_asset_id: {replaces}"
                    )));
                }
            }
            if !seen_locals.insert(entry.local_id.clone()) {
                return Err(invalid(format!(
                    "duplicate local override local_id: {}",
                    entry.local_id
                )));
            }
        }
        let mut seen_skills = BTreeSet::new();
        for skill in pinned_skills {
            if skill.skill_id.trim().is_empty() {
                return Err(invalid("pinned skill skill_id must not be empty"));
            }
            if skill.version.trim().is_empty() {
                return Err(invalid("pinned skill version must not be empty"));
            }
            validate_single_line("pinned skill skill_id", &skill.skill_id)?;
            validate_single_line("pinned skill version", &skill.version)?;
            if !seen_skills.insert(skill.skill_id.clone()) {
                return Err(invalid(format!(
                    "duplicate pinned skill: {}",
                    skill.skill_id
                )));
            }
        }

        let mut shared_entries: Vec<PinnedSharedEntry> = Vec::new();
        for request in requested_shared_assets {
            let resolved = match request.revision {
                Some(revision) => directory
                    .get_revision(project_id, &request.asset_id, revision)
                    .map_err(|e| map_directory_error(e, project_id, run_id, &request.asset_id))?,
                None => directory
                    .get_latest(project_id, &request.asset_id)
                    .map_err(|e| map_directory_error(e, project_id, run_id, &request.asset_id))?,
            };
            shared_entries.push(PinnedSharedEntry {
                asset_id: resolved.asset_id,
                kind: resolved.kind,
                revision: resolved.revision,
                content_hash: resolved.content_hash,
            });
        }
        shared_entries.sort_by(|a, b| a.asset_id.cmp(&b.asset_id));

        let mut sorted_overrides: Vec<LocalOverride> = local_overrides.to_vec();
        sorted_overrides.sort_by(|a, b| a.local_id.cmp(&b.local_id));

        let mut sorted_skills: Vec<PinnedSkillRef> = pinned_skills.to_vec();
        sorted_skills.sort_by(|a, b| a.skill_id.cmp(&b.skill_id));

        let created_at_ms = now_ms();
        let candidate = RunManifest {
            project_id: project_id.clone(),
            short_id: short_id.clone(),
            run_id: run_id.clone(),
            shared_entries: shared_entries.clone(),
            local_overrides: sorted_overrides.clone(),
            skills: sorted_skills.clone(),
            created_at_ms,
        };

        let mut inner = self.lock()?;
        let tx = inner
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(db_err)?;
        if let Some(existing) = load_existing(&tx, project_id, run_id)? {
            let same = existing.short_id == candidate.short_id
                && existing.shared_entries == candidate.shared_entries
                && existing.local_overrides == candidate.local_overrides
                && existing.skills == candidate.skills;
            if same {
                tx.commit().map_err(db_err)?;
                return Ok(existing);
            }
            return Err(conflict(format!(
                "run manifest for {run_id} in project {} is already pinned with different entries, overrides, or skills",
                project_id.as_str()
            )));
        }
        let insert_result = tx.execute(
            SQL_INSERT_MANIFEST,
            rusqlite::params![
                project_id.as_str(),
                run_id.as_str(),
                short_id.as_str(),
                u64_to_i64(created_at_ms, "created_at_ms")?,
            ],
        );
        if let Err(e) = insert_result {
            if is_unique_violation(&e) {
                return Err(conflict(format!(
                    "run manifest for {run_id} in project {} already exists",
                    project_id.as_str()
                )));
            }
            return Err(db_err(e));
        }
        for entry in &shared_entries {
            tx.execute(
                SQL_INSERT_ENTRY,
                rusqlite::params![
                    project_id.as_str(),
                    run_id.as_str(),
                    entry.asset_id,
                    entry.kind.as_str(),
                    u64_to_i64(entry.revision.value(), "revision")?,
                    entry.content_hash.as_str(),
                ],
            )
            .map_err(|e| {
                if is_unique_violation(&e) {
                    conflict(format!(
                        "duplicate pinned shared entry {} for run {run_id}",
                        entry.asset_id
                    ))
                } else {
                    db_err(e)
                }
            })?;
        }
        for entry in &sorted_overrides {
            tx.execute(
                SQL_INSERT_OVERRIDE,
                rusqlite::params![
                    project_id.as_str(),
                    run_id.as_str(),
                    entry.local_id,
                    entry.replaces_asset_id,
                    entry.kind.as_str(),
                    entry.content_hash.as_str(),
                    entry.summary,
                    0_i64,
                ],
            )
            .map_err(|e| {
                if is_unique_violation(&e) {
                    conflict(format!(
                        "duplicate local override {} for run {run_id}",
                        entry.local_id
                    ))
                } else {
                    db_err(e)
                }
            })?;
        }
        for skill in &sorted_skills {
            tx.execute(
                SQL_INSERT_SKILL,
                rusqlite::params![
                    project_id.as_str(),
                    run_id.as_str(),
                    skill.skill_id,
                    skill.version,
                    skill.content_hash.as_str(),
                ],
            )
            .map_err(|e| {
                if is_unique_violation(&e) {
                    conflict(format!(
                        "duplicate pinned skill {} for run {run_id}",
                        skill.skill_id
                    ))
                } else {
                    db_err(e)
                }
            })?;
        }
        tx.commit().map_err(db_err)?;
        Ok(candidate)
    }

    /// Load the exact pinned manifest for one run inside `project_id`
    /// only. Never follows mutable directory latest pointers.
    pub fn load_run_manifest(
        &self,
        project_id: &ProjectId,
        run_id: &RunId,
    ) -> Result<RunManifest, ManifestError> {
        let inner = self.lock()?;
        load_existing(&inner.conn, project_id, run_id)?
            .ok_or_else(|| not_found(project_id, run_id, None))
    }

    /// Resolve one asset for one pinned run inside `project_id` only:
    /// the run local override replacing `asset_id` if present, else
    /// the exact pinned shared revision stored on the manifest.
    pub fn resolve_manifest_asset(
        &self,
        project_id: &ProjectId,
        run_id: &RunId,
        asset_id: &str,
    ) -> Result<ResolvedManifestAsset, ManifestError> {
        let manifest = self.load_run_manifest(project_id, run_id)?;
        manifest
            .resolve_asset(asset_id)
            .ok_or_else(|| not_found(project_id, run_id, Some(asset_id.to_string())))
    }
}
