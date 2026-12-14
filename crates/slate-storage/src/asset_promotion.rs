//! Durable SQLite-backed staging and promotion of newly discovered
//! production assets into the shared project directory (SLA-68).
//!
//! A run stages each newly discovered character, environment, prop,
//! voice, or visual reference as an immutable, run-scoped proposal in
//! `staged_asset_promotions`. Two runs may stage proposals for the same
//! target asset independently; neither overwrites the other's proposal.
//! Promotion is policy-gated and provenance-checked, then guarded by an
//! optimistic base-revision comparison against the project directory:
//! a proposal that expected a brand-new asset conflicts when the asset
//! already exists, and a proposal expecting revision `r` conflicts
//! when the directory latest is no longer `r`. A conflict marks only
//! the losing proposal and never touches the published entry.
//!
//! Publishing appends one immutable directory revision and never
//! mutates existing run manifests, so older shorts keep resolving the
//! exact revisions they pinned while later shorts may reuse the newly
//! promoted revision.
//!
//! All SQL below is static `&'static str` literals with bound
//! parameters; no SQL is built dynamically.

use crate::project_directory::{
    AssetSource, DirectoryAssetKind, DirectoryEntry, DirectoryError, ProjectDirectoryStore,
    UsagePermissions,
};
use crate::provenance::{ArtifactProvenanceError, ArtifactProvenanceStore};
use rusqlite::OptionalExtension;
use slate_domain::{ContentHash, ProjectId, Revision, RunId, ShortId};
use std::collections::BTreeSet;
use std::path::Path;
use std::str::FromStr;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

/// Explicit human approval supplied at promotion time. Either field
/// being non-blank counts as supplied approval.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct PromotionApproval {
    pub approval_note: String,
    pub approved_by: String,
}

impl PromotionApproval {
    pub fn new(approval_note: impl Into<String>, approved_by: impl Into<String>) -> Self {
        Self {
            approval_note: approval_note.into(),
            approved_by: approved_by.into(),
        }
    }

    pub fn is_supplied(&self) -> bool {
        !self.approval_note.trim().is_empty() || !self.approved_by.trim().is_empty()
    }
}

/// Conversion into an optional approval, so promotion callers may pass
/// an owned approval, a borrowed approval, an optional approval, or a
/// `(approval_note, approved_by)` pair.
pub trait IntoPromotionApproval {
    fn into_promotion_approval(self) -> Option<PromotionApproval>;
}

impl IntoPromotionApproval for Option<&PromotionApproval> {
    fn into_promotion_approval(self) -> Option<PromotionApproval> {
        self.cloned()
    }
}
impl IntoPromotionApproval for Option<PromotionApproval> {
    fn into_promotion_approval(self) -> Option<PromotionApproval> {
        self
    }
}
impl IntoPromotionApproval for &PromotionApproval {
    fn into_promotion_approval(self) -> Option<PromotionApproval> {
        Some(self.clone())
    }
}
impl IntoPromotionApproval for PromotionApproval {
    fn into_promotion_approval(self) -> Option<PromotionApproval> {
        Some(self)
    }
}
impl IntoPromotionApproval for Option<(&str, &str)> {
    fn into_promotion_approval(self) -> Option<PromotionApproval> {
        self.map(|(note, by)| PromotionApproval::new(note, by))
    }
}
impl IntoPromotionApproval for (&str, &str) {
    fn into_promotion_approval(self) -> Option<PromotionApproval> {
        Some(PromotionApproval::new(self.0, self.1))
    }
}
impl IntoPromotionApproval for Option<&str> {
    fn into_promotion_approval(self) -> Option<PromotionApproval> {
        self.map(|note| PromotionApproval {
            approval_note: note.to_string(),
            approved_by: String::new(),
        })
    }
}

/// Lifecycle of one staged proposal. `Promoting` is the persisted
/// in-flight state entered atomically with the target-revision claim,
/// before the directory entry is registered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PromotionStatus {
    Staged,
    Promoting,
    Promoted { published_revision: Revision },
    Rejected { reason: String },
    Conflicted { reason: String },
}

/// Alias for the proposal status type.
pub type StagedPromotionStatus = PromotionStatus;

/// Alias for the proposal status type.
pub type CandidateStatus = PromotionStatus;

impl PromotionStatus {
    pub fn is_staged(&self) -> bool {
        matches!(self, Self::Staged)
    }
    pub fn is_promoted(&self) -> bool {
        matches!(self, Self::Promoted { .. })
    }
    pub fn is_promoting(&self) -> bool {
        matches!(self, Self::Promoting)
    }
    pub fn is_terminal(&self) -> bool {
        !matches!(self, Self::Staged | Self::Promoting)
    }
    pub fn published_revision(&self) -> Option<Revision> {
        match self {
            Self::Promoted { published_revision } => Some(*published_revision),
            _ => None,
        }
    }
}

/// One immutable, run-scoped promotion proposal for a shared asset.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StagedAssetCandidate {
    pub proposal_id: String,
    pub project_id: ProjectId,
    pub short_id: ShortId,
    pub run_id: RunId,
    /// Canonical shared-directory asset id this proposal publishes to.
    pub target_asset_id: String,
    /// Short-local asset id the discovering run used.
    pub local_asset_id: String,
    pub kind: DirectoryAssetKind,
    /// Optimistic guard: `None` proposes a brand-new shared asset;
    /// `Some(r)` proposes the next revision on top of revision `r`.
    pub expected_base_revision: Option<Revision>,
    pub title: String,
    pub summary: String,
    pub source: AssetSource,
    pub usage_permissions: UsagePermissions,
    pub tags: Vec<String>,
    pub content_hash: ContentHash,
    /// Artifact whose provenance record must resolve for the same
    /// project and run before promotion under a verified policy.
    pub provenance_artifact_hash: ContentHash,
    pub status: PromotionStatus,
}

/// Alias matching the staged proposal wording.
pub type StagedPromotionCandidate = StagedAssetCandidate;

impl StagedAssetCandidate {
    /// Build a fresh `Staged` proposal. Tags are normalized when the
    /// proposal is staged.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        proposal_id: impl Into<String>,
        project_id: ProjectId,
        short_id: ShortId,
        run_id: RunId,
        target_asset_id: impl Into<String>,
        local_asset_id: impl Into<String>,
        kind: DirectoryAssetKind,
        expected_base_revision: Option<Revision>,
        title: impl Into<String>,
        summary: impl Into<String>,
        source: AssetSource,
        usage_permissions: UsagePermissions,
        tags: Vec<String>,
        content_hash: ContentHash,
        provenance_artifact_hash: ContentHash,
    ) -> Self {
        Self {
            proposal_id: proposal_id.into(),
            project_id,
            short_id,
            run_id,
            target_asset_id: target_asset_id.into(),
            local_asset_id: local_asset_id.into(),
            kind,
            expected_base_revision,
            title: title.into(),
            summary: summary.into(),
            source,
            usage_permissions,
            tags,
            content_hash,
            provenance_artifact_hash,
            status: PromotionStatus::Staged,
        }
    }

    pub fn is_new_asset_proposal(&self) -> bool {
        self.expected_base_revision.is_none()
    }
}

/// Policy gate applied before a staged proposal may publish.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PromotionPolicy {
    pub allow_auto_promote_new_assets: bool,
    pub allow_auto_promote_revisions: bool,
    pub allowed_kinds: BTreeSet<DirectoryAssetKind>,
    pub require_verified_provenance: bool,
    pub require_explicit_approval: bool,
}

impl PromotionPolicy {
    /// Every directory kind.
    pub fn all_kinds() -> BTreeSet<DirectoryAssetKind> {
        [
            DirectoryAssetKind::Concept,
            DirectoryAssetKind::VisualReference,
            DirectoryAssetKind::Character,
            DirectoryAssetKind::Environment,
            DirectoryAssetKind::Prop,
            DirectoryAssetKind::Voice,
            DirectoryAssetKind::SkillPackage,
        ]
        .into_iter()
        .collect()
    }

    /// Auto-promotion allowed for new assets and revisions, every kind
    /// allowed, verified provenance required, no explicit approval.
    pub fn permissive() -> Self {
        Self::default()
    }

    /// No auto-promotion and explicit approval required, while verified
    /// provenance is still required.
    pub fn strict() -> Self {
        Self {
            allow_auto_promote_new_assets: false,
            allow_auto_promote_revisions: false,
            allowed_kinds: Self::all_kinds(),
            require_verified_provenance: true,
            require_explicit_approval: true,
        }
    }

    pub fn with_allowed_kinds(mut self, kinds: BTreeSet<DirectoryAssetKind>) -> Self {
        self.allowed_kinds = kinds;
        self
    }
}

impl Default for PromotionPolicy {
    fn default() -> Self {
        Self {
            allow_auto_promote_new_assets: true,
            allow_auto_promote_revisions: true,
            allowed_kinds: Self::all_kinds(),
            require_verified_provenance: true,
            require_explicit_approval: false,
        }
    }
}

/// Errors from the asset promotion store.
#[derive(Debug)]
pub enum PromotionError {
    NotFound { proposal_id: String },
    Conflict { reason: String },
    PolicyDenied { reason: String },
    MissingProvenance { reason: String },
    Rejected { reason: String },
    InvalidInput { reason: String },
    StorageFailed { reason: String },
}

impl std::fmt::Display for PromotionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound { proposal_id } => {
                write!(f, "staged promotion not found: {proposal_id}")
            }
            Self::Conflict { reason } => write!(f, "promotion conflict: {reason}"),
            Self::PolicyDenied { reason } => write!(f, "promotion policy denied: {reason}"),
            Self::MissingProvenance { reason } => {
                write!(f, "promotion missing provenance: {reason}")
            }
            Self::Rejected { reason } => write!(f, "promotion rejected: {reason}"),
            Self::InvalidInput { reason } => write!(f, "invalid promotion input: {reason}"),
            Self::StorageFailed { reason } => {
                write!(f, "promotion storage failed: {reason}")
            }
        }
    }
}
impl std::error::Error for PromotionError {}

fn db_err(reason: impl std::fmt::Display) -> PromotionError {
    PromotionError::StorageFailed {
        reason: reason.to_string(),
    }
}
fn invalid(reason: impl std::fmt::Display) -> PromotionError {
    PromotionError::InvalidInput {
        reason: reason.to_string(),
    }
}
fn conflict_err(reason: impl std::fmt::Display) -> PromotionError {
    PromotionError::Conflict {
        reason: reason.to_string(),
    }
}
fn policy_denied(reason: impl std::fmt::Display) -> PromotionError {
    PromotionError::PolicyDenied {
        reason: reason.to_string(),
    }
}
fn missing_provenance(reason: impl std::fmt::Display) -> PromotionError {
    PromotionError::MissingProvenance {
        reason: reason.to_string(),
    }
}
fn not_found(proposal_id: &str) -> PromotionError {
    PromotionError::NotFound {
        proposal_id: proposal_id.to_string(),
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}
fn u64_to_i64(v: u64, what: &str) -> Result<i64, PromotionError> {
    i64::try_from(v).map_err(|e| db_err(format!("{what} {v} overflows i64: {e}")))
}
fn i64_to_rev(v: i64) -> Result<Revision, PromotionError> {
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
fn i64_to_bool(v: i64, what: &str) -> Result<bool, PromotionError> {
    match v {
        0 => Ok(false),
        1 => Ok(true),
        other => Err(db_err(format!("stored {what} {other} is invalid"))),
    }
}
fn is_unique_violation(e: &rusqlite::Error) -> bool {
    matches!(e, rusqlite::Error::SqliteFailure(f, _) if f.extended_code == 2067 || f.code == rusqlite::ffi::ErrorCode::ConstraintViolation)
}

fn validate_single_line_id(field: &str, value: &str) -> Result<(), PromotionError> {
    if value.is_empty() || value.trim().is_empty() {
        return Err(invalid(format!("{field} must not be empty")));
    }
    if value != value.trim() {
        return Err(invalid(format!(
            "{field} must not have leading or trailing whitespace"
        )));
    }
    if value.contains('\u{2028}') || value.contains('\u{2029}') {
        return Err(invalid(format!("{field} contains a line separator")));
    }
    for c in value.chars() {
        if c.is_control() || c.is_whitespace() {
            return Err(invalid(format!("{field} must be single-line text")));
        }
    }
    Ok(())
}

fn validate_target_asset_id(asset_id: &str) -> Result<(), PromotionError> {
    validate_single_line_id("target_asset_id", asset_id)?;
    if asset_id == "." || asset_id.contains("..") {
        return Err(invalid(
            "target_asset_id must not contain a parent reference",
        ));
    }
    for c in asset_id.chars() {
        if c == '/' || c == '\\' {
            return Err(invalid("target_asset_id must not contain a path separator"));
        }
    }
    Ok(())
}

fn validate_single_line(field: &str, value: &str) -> Result<(), PromotionError> {
    if value.chars().any(|c| c.is_control()) {
        return Err(invalid(format!("{field} must be single-line text")));
    }
    if value.contains('\u{2028}') || value.contains('\u{2029}') {
        return Err(invalid(format!("{field} contains a line separator")));
    }
    Ok(())
}

fn normalize_tag(raw: &str) -> Result<String, PromotionError> {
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

fn normalized_tags(tags: &[String]) -> Result<Vec<String>, PromotionError> {
    let mut set = BTreeSet::new();
    for tag in tags {
        set.insert(normalize_tag(tag)?);
    }
    Ok(set.into_iter().collect())
}

fn validate_candidate(candidate: &StagedAssetCandidate) -> Result<(), PromotionError> {
    validate_single_line_id("proposal_id", &candidate.proposal_id)?;
    if candidate.short_id.as_str().trim().is_empty() {
        return Err(invalid("short_id must not be empty"));
    }
    validate_single_line_id("run_id", candidate.run_id.as_str())?;
    validate_target_asset_id(&candidate.target_asset_id)?;
    validate_single_line_id("local_asset_id", &candidate.local_asset_id)?;
    if let Some(base) = candidate.expected_base_revision {
        if base.value() == 0 {
            return Err(invalid("expected_base_revision must be at least 1"));
        }
    }
    if candidate.title.trim().is_empty() {
        return Err(invalid("title must not be empty"));
    }
    validate_single_line("title", &candidate.title)?;
    validate_single_line("summary", &candidate.summary)?;
    validate_single_line("source.origin_kind", &candidate.source.origin_kind)?;
    validate_single_line("source.reference", &candidate.source.reference)?;
    validate_single_line(
        "source.license_or_terms",
        &candidate.source.license_or_terms,
    )?;
    if candidate.source.origin_kind.trim().is_empty() {
        return Err(invalid("source.origin_kind must not be empty"));
    }
    if candidate.source.reference.trim().is_empty() {
        return Err(invalid("source.reference must not be empty"));
    }
    for restriction in &candidate.usage_permissions.restrictions {
        if restriction.trim().is_empty() {
            return Err(invalid("usage restriction must not be empty"));
        }
        validate_single_line("usage restriction", restriction)?;
    }
    normalized_tags(&candidate.tags)?;
    Ok(())
}

fn push_len_prefixed(out: &mut String, field: &str) {
    out.push_str(&field.len().to_string());
    out.push(':');
    out.push_str(field);
}
fn take_len_prefixed<'a>(rest: &mut &'a str) -> Result<&'a str, PromotionError> {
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
fn decode_str_list(s: &str) -> Result<Vec<String>, PromotionError> {
    let mut rest = s;
    let mut out = Vec::new();
    while !rest.is_empty() {
        out.push(take_len_prefixed(&mut rest)?.to_string());
    }
    Ok(out)
}

fn kind_from_stored(raw: &str) -> Result<DirectoryAssetKind, PromotionError> {
    DirectoryAssetKind::from_str(raw).map_err(db_err)
}

const SQL_CREATE_MIGRATIONS: &str = "CREATE TABLE IF NOT EXISTS asset_promotion_migrations (version INTEGER PRIMARY KEY, applied_at_ms INTEGER NOT NULL)";
const SQL_SELECT_MIGRATION_VERSION: &str = "SELECT MAX(version) FROM asset_promotion_migrations";
const SQL_INSERT_MIGRATION: &str =
    "INSERT OR IGNORE INTO asset_promotion_migrations (version, applied_at_ms) VALUES (1, ?1)";
const SCHEMA_V1: &str = "
CREATE TABLE IF NOT EXISTS staged_asset_promotions (
    proposal_id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL,
    short_id TEXT NOT NULL,
    run_id TEXT NOT NULL,
    target_asset_id TEXT NOT NULL,
    local_asset_id TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('concept', 'visual-reference', 'character', 'environment', 'prop', 'voice', 'skill-package')),
    expected_base_revision INTEGER,
    title TEXT NOT NULL,
    summary TEXT NOT NULL,
    source_origin_kind TEXT NOT NULL,
    source_reference TEXT NOT NULL,
    source_license_or_terms TEXT NOT NULL,
    allow_in_shorts INTEGER NOT NULL CHECK (allow_in_shorts IN (0, 1)),
    allow_commercial_export INTEGER NOT NULL CHECK (allow_commercial_export IN (0, 1)),
    restrictions_enc TEXT NOT NULL,
    tags_enc TEXT NOT NULL,
    content_hash TEXT NOT NULL,
    provenance_artifact_hash TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('staged', 'promoting', 'promoted', 'rejected', 'conflicted')),
    status_reason TEXT,
    published_revision INTEGER,
    created_at_ms INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_staged_promotions_project_target
    ON staged_asset_promotions(project_id, target_asset_id);
CREATE INDEX IF NOT EXISTS idx_staged_promotions_project_run
    ON staged_asset_promotions(project_id, run_id);
CREATE TABLE IF NOT EXISTS promotion_claims (
    project_id TEXT NOT NULL,
    asset_id TEXT NOT NULL,
    target_revision INTEGER NOT NULL,
    proposal_id TEXT NOT NULL,
    PRIMARY KEY (project_id, asset_id, target_revision)
);
";
const SCHEMA_V2_REBUILD: &str = "
CREATE TABLE staged_asset_promotions_v2 (
    proposal_id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL,
    short_id TEXT NOT NULL,
    run_id TEXT NOT NULL,
    target_asset_id TEXT NOT NULL,
    local_asset_id TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('concept', 'visual-reference', 'character', 'environment', 'prop', 'voice', 'skill-package')),
    expected_base_revision INTEGER,
    title TEXT NOT NULL,
    summary TEXT NOT NULL,
    source_origin_kind TEXT NOT NULL,
    source_reference TEXT NOT NULL,
    source_license_or_terms TEXT NOT NULL,
    allow_in_shorts INTEGER NOT NULL CHECK (allow_in_shorts IN (0, 1)),
    allow_commercial_export INTEGER NOT NULL CHECK (allow_commercial_export IN (0, 1)),
    restrictions_enc TEXT NOT NULL,
    tags_enc TEXT NOT NULL,
    content_hash TEXT NOT NULL,
    provenance_artifact_hash TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('staged', 'promoting', 'promoted', 'rejected', 'conflicted')),
    status_reason TEXT,
    published_revision INTEGER,
    created_at_ms INTEGER NOT NULL
);
INSERT INTO staged_asset_promotions_v2 (proposal_id, project_id, short_id, run_id, target_asset_id, local_asset_id, kind, expected_base_revision, title, summary, source_origin_kind, source_reference, source_license_or_terms, allow_in_shorts, allow_commercial_export, restrictions_enc, tags_enc, content_hash, provenance_artifact_hash, status, status_reason, published_revision, created_at_ms) SELECT proposal_id, project_id, short_id, run_id, target_asset_id, local_asset_id, kind, expected_base_revision, title, summary, source_origin_kind, source_reference, source_license_or_terms, allow_in_shorts, allow_commercial_export, restrictions_enc, tags_enc, content_hash, provenance_artifact_hash, status, status_reason, published_revision, created_at_ms FROM staged_asset_promotions;
DROP TABLE staged_asset_promotions;
ALTER TABLE staged_asset_promotions_v2 RENAME TO staged_asset_promotions;
CREATE INDEX IF NOT EXISTS idx_staged_promotions_project_target
    ON staged_asset_promotions(project_id, target_asset_id);
CREATE INDEX IF NOT EXISTS idx_staged_promotions_project_run
    ON staged_asset_promotions(project_id, run_id);
CREATE TABLE IF NOT EXISTS promotion_claims (
    project_id TEXT NOT NULL,
    asset_id TEXT NOT NULL,
    target_revision INTEGER NOT NULL,
    proposal_id TEXT NOT NULL,
    PRIMARY KEY (project_id, asset_id, target_revision)
);
INSERT OR IGNORE INTO promotion_claims (project_id, asset_id, target_revision, proposal_id) SELECT project_id, target_asset_id, published_revision, proposal_id FROM staged_asset_promotions WHERE status = 'promoted' AND published_revision IS NOT NULL;
";
const SQL_INSERT_CANDIDATE: &str = "INSERT INTO staged_asset_promotions (proposal_id, project_id, short_id, run_id, target_asset_id, local_asset_id, kind, expected_base_revision, title, summary, source_origin_kind, source_reference, source_license_or_terms, allow_in_shorts, allow_commercial_export, restrictions_enc, tags_enc, content_hash, provenance_artifact_hash, status, status_reason, published_revision, created_at_ms) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23)";
const SQL_SELECT_BY_PROPOSAL: &str = "SELECT proposal_id, project_id, short_id, run_id, target_asset_id, local_asset_id, kind, expected_base_revision, title, summary, source_origin_kind, source_reference, source_license_or_terms, allow_in_shorts, allow_commercial_export, restrictions_enc, tags_enc, content_hash, provenance_artifact_hash, status, status_reason, published_revision FROM staged_asset_promotions WHERE proposal_id = ?1";
const SQL_SELECT_BY_PROJECT: &str = "SELECT proposal_id, project_id, short_id, run_id, target_asset_id, local_asset_id, kind, expected_base_revision, title, summary, source_origin_kind, source_reference, source_license_or_terms, allow_in_shorts, allow_commercial_export, restrictions_enc, tags_enc, content_hash, provenance_artifact_hash, status, status_reason, published_revision FROM staged_asset_promotions WHERE project_id = ?1 ORDER BY proposal_id ASC";
const SQL_SELECT_BY_PROJECT_RUN: &str = "SELECT proposal_id, project_id, short_id, run_id, target_asset_id, local_asset_id, kind, expected_base_revision, title, summary, source_origin_kind, source_reference, source_license_or_terms, allow_in_shorts, allow_commercial_export, restrictions_enc, tags_enc, content_hash, provenance_artifact_hash, status, status_reason, published_revision FROM staged_asset_promotions WHERE project_id = ?1 AND run_id = ?2 ORDER BY proposal_id ASC";
const SQL_SELECT_BY_PROJECT_TARGET: &str = "SELECT proposal_id, project_id, short_id, run_id, target_asset_id, local_asset_id, kind, expected_base_revision, title, summary, source_origin_kind, source_reference, source_license_or_terms, allow_in_shorts, allow_commercial_export, restrictions_enc, tags_enc, content_hash, provenance_artifact_hash, status, status_reason, published_revision FROM staged_asset_promotions WHERE project_id = ?1 AND target_asset_id = ?2 ORDER BY proposal_id ASC";
const SQL_UPDATE_STATUS_FROM_STAGED: &str = "UPDATE staged_asset_promotions SET status = ?1, status_reason = ?2, published_revision = ?3 WHERE project_id = ?4 AND proposal_id = ?5 AND status = 'staged'";
const SQL_UPDATE_STATUS_FROM_PROMOTING: &str = "UPDATE staged_asset_promotions SET status = ?1, status_reason = ?2, published_revision = ?3 WHERE project_id = ?4 AND proposal_id = ?5 AND status = 'promoting'";
const SQL_UPDATE_STATUS_FROM_STAGED_OR_PROMOTING: &str = "UPDATE staged_asset_promotions SET status = ?1, status_reason = ?2, published_revision = ?3 WHERE project_id = ?4 AND proposal_id = ?5 AND status IN ('staged', 'promoting')";
const SQL_SELECT_CLAIM_OWNER: &str = "SELECT proposal_id FROM promotion_claims WHERE project_id = ?1 AND asset_id = ?2 AND target_revision = ?3";
const SQL_INSERT_CLAIM: &str = "INSERT OR IGNORE INTO promotion_claims (project_id, asset_id, target_revision, proposal_id) VALUES (?1, ?2, ?3, ?4)";
const SQL_DELETE_CLAIM: &str = "DELETE FROM promotion_claims WHERE project_id = ?1 AND asset_id = ?2 AND target_revision = ?3 AND proposal_id = ?4";
const SQL_SELECT_PROMOTED_OWNER: &str = "SELECT proposal_id FROM staged_asset_promotions WHERE project_id = ?1 AND target_asset_id = ?2 AND published_revision = ?3 AND status = 'promoted'";
const SQL_INSERT_MIGRATION_V2: &str =
    "INSERT OR IGNORE INTO asset_promotion_migrations (version, applied_at_ms) VALUES (2, ?1)";

#[derive(Debug)]
struct Inner {
    conn: rusqlite::Connection,
}

/// SQLite-backed asset promotion store. Clone shares one connection;
/// separate `open` calls on one file get separate WAL connections.
#[derive(Clone, Debug)]
pub struct AssetPromotionStore {
    inner: Arc<Mutex<Inner>>,
}

fn candidate_from_row(row: &rusqlite::Row<'_>) -> Result<StagedAssetCandidate, rusqlite::Error> {
    let conv = |e: PromotionError| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(e))
    };
    let expected_raw: Option<i64> = row.get(7)?;
    let status_raw: String = row.get(19)?;
    let reason_raw: Option<String> = row.get(20)?;
    let published_raw: Option<i64> = row.get(21)?;
    let status = match status_raw.as_str() {
        "staged" => PromotionStatus::Staged,
        "promoting" => PromotionStatus::Promoting,
        "promoted" => PromotionStatus::Promoted {
            published_revision: i64_to_rev(
                published_raw
                    .ok_or_else(|| conv(db_err("promoted row lacks published_revision")))?,
            )
            .map_err(conv)?,
        },
        "rejected" => PromotionStatus::Rejected {
            reason: reason_raw.unwrap_or_default(),
        },
        "conflicted" => PromotionStatus::Conflicted {
            reason: reason_raw.unwrap_or_default(),
        },
        other => {
            return Err(conv(db_err(format!(
                "stored promotion status {other} is invalid"
            ))))
        }
    };
    Ok(StagedAssetCandidate {
        proposal_id: row.get(0)?,
        project_id: ProjectId::new(row.get::<_, String>(1)?).map_err(|e| conv(db_err(e)))?,
        short_id: ShortId::new(row.get::<_, String>(2)?).map_err(|e| conv(db_err(e)))?,
        run_id: RunId::new(row.get::<_, String>(3)?).map_err(|e| conv(db_err(e)))?,
        target_asset_id: row.get(4)?,
        local_asset_id: row.get(5)?,
        kind: kind_from_stored(&row.get::<_, String>(6)?).map_err(conv)?,
        expected_base_revision: match expected_raw {
            None => None,
            Some(v) => Some(i64_to_rev(v).map_err(conv)?),
        },
        title: row.get(8)?,
        summary: row.get(9)?,
        source: AssetSource {
            origin_kind: row.get(10)?,
            reference: row.get(11)?,
            license_or_terms: row.get(12)?,
        },
        usage_permissions: UsagePermissions {
            allow_in_shorts: i64_to_bool(row.get(13)?, "allow_in_shorts").map_err(conv)?,
            allow_commercial_export: i64_to_bool(row.get(14)?, "allow_commercial_export")
                .map_err(conv)?,
            restrictions: decode_str_list(&row.get::<_, String>(15)?).map_err(conv)?,
        },
        tags: decode_str_list(&row.get::<_, String>(16)?).map_err(conv)?,
        content_hash: ContentHash::new(row.get::<_, String>(17)?).map_err(|e| conv(db_err(e)))?,
        provenance_artifact_hash: ContentHash::new(row.get::<_, String>(18)?)
            .map_err(|e| conv(db_err(e)))?,
        status,
    })
}

fn load_candidate(
    conn: &rusqlite::Connection,
    proposal_id: &str,
) -> Result<Option<StagedAssetCandidate>, PromotionError> {
    conn.query_row(
        SQL_SELECT_BY_PROPOSAL,
        rusqlite::params![proposal_id],
        candidate_from_row,
    )
    .optional()
    .map_err(db_err)
}

fn load_candidates<P>(
    conn: &rusqlite::Connection,
    sql: &'static str,
    params: P,
) -> Result<Vec<StagedAssetCandidate>, PromotionError>
where
    P: rusqlite::Params,
{
    let mut stmt = conn.prepare(sql).map_err(db_err)?;
    let rows = stmt.query_map(params, candidate_from_row).map_err(db_err)?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(db_err)?);
    }
    Ok(out)
}

fn same_proposal_payload(a: &StagedAssetCandidate, b: &StagedAssetCandidate) -> bool {
    a.proposal_id == b.proposal_id
        && a.project_id == b.project_id
        && a.short_id == b.short_id
        && a.run_id == b.run_id
        && a.target_asset_id == b.target_asset_id
        && a.local_asset_id == b.local_asset_id
        && a.kind == b.kind
        && a.expected_base_revision == b.expected_base_revision
        && a.title == b.title
        && a.summary == b.summary
        && a.source == b.source
        && a.usage_permissions == b.usage_permissions
        && a.tags == b.tags
        && a.content_hash == b.content_hash
        && a.provenance_artifact_hash == b.provenance_artifact_hash
}

fn status_to_columns(
    status: &PromotionStatus,
) -> Result<(&'static str, Option<String>, Option<i64>), PromotionError> {
    match status {
        PromotionStatus::Staged => Ok(("staged", None, None)),
        PromotionStatus::Promoting => Ok(("promoting", None, None)),
        PromotionStatus::Promoted { published_revision } => Ok((
            "promoted",
            None,
            Some(u64_to_i64(
                published_revision.value(),
                "published_revision",
            )?),
        )),
        PromotionStatus::Rejected { reason } => Ok(("rejected", Some(reason.clone()), None)),
        PromotionStatus::Conflicted { reason } => Ok(("conflicted", Some(reason.clone()), None)),
    }
}

/// Conditional CAS transition out of `staged`. Runs inside a
/// `BEGIN IMMEDIATE` transaction on the caller's connection and
/// returns the row as reloaded inside the same transaction together
/// with whether this call performed the transition (`rows_changed`).
/// A `rows_changed` of 0 means a concurrent caller on another
/// connection already recorded a terminal outcome, which is returned
/// unchanged; this function never overwrites a terminal status.
fn cas_update_status(
    conn: &rusqlite::Connection,
    project_id: &ProjectId,
    proposal_id: &str,
    from_sql: &'static str,
    status: &PromotionStatus,
) -> Result<(StagedAssetCandidate, bool), PromotionError> {
    if matches!(status, PromotionStatus::Staged) {
        return Err(invalid(
            "promotion status transition target must not be staged",
        ));
    }
    let (raw, reason, published) = status_to_columns(status)?;
    let changed = conn
        .execute(
            from_sql,
            rusqlite::params![raw, reason, published, project_id.as_str(), proposal_id],
        )
        .map_err(db_err)?;
    let reloaded = load_candidate(conn, proposal_id)?;
    let candidate = reloaded.ok_or_else(|| not_found(proposal_id))?;
    Ok((candidate, changed == 1))
}

fn cas_update_status_from_staged(
    conn: &rusqlite::Connection,
    project_id: &ProjectId,
    proposal_id: &str,
    status: &PromotionStatus,
) -> Result<(StagedAssetCandidate, bool), PromotionError> {
    if matches!(status, PromotionStatus::Staged | PromotionStatus::Promoting) {
        return Err(invalid(
            "promotion status transition target must be terminal",
        ));
    }
    cas_update_status(
        conn,
        project_id,
        proposal_id,
        SQL_UPDATE_STATUS_FROM_STAGED,
        status,
    )
}

fn claim_owner(
    conn: &rusqlite::Connection,
    project_id: &ProjectId,
    asset_id: &str,
    target_revision: Revision,
) -> Result<Option<String>, PromotionError> {
    let raw = u64_to_i64(target_revision.value(), "target_revision")?;
    conn.query_row(
        SQL_SELECT_CLAIM_OWNER,
        rusqlite::params![project_id.as_str(), asset_id, raw],
        |row| row.get::<_, String>(0),
    )
    .optional()
    .map_err(db_err)
}

fn promoted_owner(
    conn: &rusqlite::Connection,
    project_id: &ProjectId,
    asset_id: &str,
    target_revision: Revision,
) -> Result<Option<String>, PromotionError> {
    let raw = u64_to_i64(target_revision.value(), "target_revision")?;
    conn.query_row(
        SQL_SELECT_PROMOTED_OWNER,
        rusqlite::params![project_id.as_str(), asset_id, raw],
        |row| row.get::<_, String>(0),
    )
    .optional()
    .map_err(db_err)
}

fn insert_claim(
    conn: &rusqlite::Connection,
    project_id: &ProjectId,
    asset_id: &str,
    target_revision: Revision,
    proposal_id: &str,
) -> Result<(), PromotionError> {
    let raw = u64_to_i64(target_revision.value(), "target_revision")?;
    conn.execute(
        SQL_INSERT_CLAIM,
        rusqlite::params![project_id.as_str(), asset_id, raw, proposal_id],
    )
    .map_err(db_err)?;
    Ok(())
}

fn delete_claim(
    conn: &rusqlite::Connection,
    project_id: &ProjectId,
    asset_id: &str,
    target_revision: Revision,
    proposal_id: &str,
) -> Result<(), PromotionError> {
    let raw = u64_to_i64(target_revision.value(), "target_revision")?;
    conn.execute(
        SQL_DELETE_CLAIM,
        rusqlite::params![project_id.as_str(), asset_id, raw, proposal_id],
    )
    .map_err(db_err)?;
    Ok(())
}

fn map_directory_error(err: DirectoryError) -> PromotionError {
    match err {
        DirectoryError::Conflict { reason } => conflict_err(reason),
        DirectoryError::InvalidInput { reason } => invalid(reason),
        DirectoryError::NotFound { .. } => invalid("directory entry not found during promotion"),
        other => db_err(other),
    }
}

fn map_provenance_error(err: ArtifactProvenanceError) -> PromotionError {
    match err {
        ArtifactProvenanceError::NotFound { .. } | ArtifactProvenanceError::Unauthorized { .. } => {
            missing_provenance("provenance lookup was not found for this project")
        }
        other => db_err(other),
    }
}

/// Outcome of the atomic claim transaction in `claim_promotion_slot`.
enum PromotionClaim {
    Fresh,
    Recovered,
    AlreadyPromoted(Revision),
}

fn entry_matches_candidate(entry: &DirectoryEntry, candidate: &StagedAssetCandidate) -> bool {
    entry.project_id == candidate.project_id
        && entry.asset_id == candidate.target_asset_id
        && entry.kind == candidate.kind
        && entry.title == candidate.title
        && entry.summary == candidate.summary
        && entry.source == candidate.source
        && entry.usage_permissions == candidate.usage_permissions
        && entry.tags == candidate.tags
        && entry.content_hash == candidate.content_hash
}

impl AssetPromotionStore {
    /// Open the SQLite promotion store at `path`, creating parent dirs
    /// and applying versioned migrations idempotently.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, PromotionError> {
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

    /// Open an ephemeral in-memory promotion store.
    pub fn open_in_memory() -> Result<Self, PromotionError> {
        let mut conn = rusqlite::Connection::open_in_memory().map_err(db_err)?;
        conn.execute_batch("PRAGMA foreign_keys = ON;")
            .map_err(db_err)?;
        Self::migrate(&mut conn)?;
        Ok(Self {
            inner: Arc::new(Mutex::new(Inner { conn })),
        })
    }

    fn migrate(conn: &mut rusqlite::Connection) -> Result<(), PromotionError> {
        conn.execute_batch(SQL_CREATE_MIGRATIONS).map_err(db_err)?;
        let version: Option<i64> = conn
            .query_row(SQL_SELECT_MIGRATION_VERSION, [], |r| r.get(0))
            .map_err(db_err)?;
        let version = version.unwrap_or(0);
        if version >= 2 {
            return Ok(());
        }
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(db_err)?;
        if version == 1 {
            tx.execute_batch(SCHEMA_V2_REBUILD).map_err(db_err)?;
        } else {
            tx.execute_batch(SCHEMA_V1).map_err(db_err)?;
            tx.execute(
                SQL_INSERT_MIGRATION,
                rusqlite::params![u64_to_i64(now_ms(), "applied_at_ms")?],
            )
            .map_err(db_err)?;
        }
        tx.execute(
            SQL_INSERT_MIGRATION_V2,
            rusqlite::params![u64_to_i64(now_ms(), "applied_at_ms")?],
        )
        .map_err(db_err)?;
        tx.commit().map_err(db_err)?;
        Ok(())
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, Inner>, PromotionError> {
        self.inner
            .lock()
            .map_err(|_| db_err("asset promotion lock poisoned"))
    }
}

impl AssetPromotionStore {
    /// Stage one run-scoped proposal. The proposal is immutable once
    /// staged: re-staging the identical `proposal_id` payload returns
    /// the stored proposal, while a differing payload conflicts. Two
    /// different proposals may target the same directory asset; they
    /// coexist until promotion decides the winner.
    pub fn stage_promotion_candidate(
        &self,
        candidate: &StagedAssetCandidate,
    ) -> Result<StagedAssetCandidate, PromotionError> {
        validate_candidate(candidate)?;
        if !matches!(candidate.status, PromotionStatus::Staged) {
            return Err(invalid(
                "a newly staged promotion candidate must have Staged status",
            ));
        }
        let mut normalized = candidate.clone();
        normalized.tags = normalized_tags(&candidate.tags)?;
        normalized.status = PromotionStatus::Staged;

        let mut inner = self.lock()?;
        let tx = inner
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(db_err)?;
        if let Some(existing) = load_candidate(&tx, &normalized.proposal_id)? {
            if same_proposal_payload(&existing, &normalized) {
                tx.commit().map_err(db_err)?;
                return Ok(existing);
            }
            return Err(conflict_err(format!(
                "promotion proposal {} already exists with different fields",
                normalized.proposal_id
            )));
        }
        let expected_raw: Option<i64> = match normalized.expected_base_revision {
            None => None,
            Some(rev) => Some(u64_to_i64(rev.value(), "expected_base_revision")?),
        };
        let insert_result = tx.execute(
            SQL_INSERT_CANDIDATE,
            rusqlite::params![
                normalized.proposal_id,
                normalized.project_id.as_str(),
                normalized.short_id.as_str(),
                normalized.run_id.as_str(),
                normalized.target_asset_id,
                normalized.local_asset_id,
                normalized.kind.as_str(),
                expected_raw,
                normalized.title,
                normalized.summary,
                normalized.source.origin_kind,
                normalized.source.reference,
                normalized.source.license_or_terms,
                bool_to_i64(normalized.usage_permissions.allow_in_shorts),
                bool_to_i64(normalized.usage_permissions.allow_commercial_export),
                encode_str_list(&normalized.usage_permissions.restrictions),
                encode_str_list(&normalized.tags),
                normalized.content_hash.as_str(),
                normalized.provenance_artifact_hash.as_str(),
                "staged",
                Option::<String>::None,
                Option::<i64>::None,
                u64_to_i64(now_ms(), "created_at_ms")?,
            ],
        );
        if let Err(e) = insert_result {
            if is_unique_violation(&e) {
                return Err(conflict_err(format!(
                    "promotion proposal {} already exists",
                    normalized.proposal_id
                )));
            }
            return Err(db_err(e));
        }
        tx.commit().map_err(db_err)?;
        Ok(normalized)
    }

    /// Load one staged proposal by its unique proposal id.
    pub fn get_candidate(&self, proposal_id: &str) -> Result<StagedAssetCandidate, PromotionError> {
        validate_single_line_id("proposal_id", proposal_id)?;
        let inner = self.lock()?;
        load_candidate(&inner.conn, proposal_id)?.ok_or_else(|| not_found(proposal_id))
    }

    /// Every staged proposal in one project, ordered by proposal id.
    pub fn list_candidates_by_project(
        &self,
        project_id: &ProjectId,
    ) -> Result<Vec<StagedAssetCandidate>, PromotionError> {
        let inner = self.lock()?;
        load_candidates(
            &inner.conn,
            SQL_SELECT_BY_PROJECT,
            rusqlite::params![project_id.as_str()],
        )
    }

    /// Every staged proposal for one run in one project.
    pub fn list_candidates_for_run(
        &self,
        project_id: &ProjectId,
        run_id: &RunId,
    ) -> Result<Vec<StagedAssetCandidate>, PromotionError> {
        let inner = self.lock()?;
        load_candidates(
            &inner.conn,
            SQL_SELECT_BY_PROJECT_RUN,
            rusqlite::params![project_id.as_str(), run_id.as_str()],
        )
    }

    /// Every staged proposal targeting one shared asset in one project.
    pub fn list_candidates_by_target(
        &self,
        project_id: &ProjectId,
        target_asset_id: &str,
    ) -> Result<Vec<StagedAssetCandidate>, PromotionError> {
        validate_target_asset_id(target_asset_id)?;
        let inner = self.lock()?;
        load_candidates(
            &inner.conn,
            SQL_SELECT_BY_PROJECT_TARGET,
            rusqlite::params![project_id.as_str(), target_asset_id],
        )
    }

    /// CAS transition from `staged` inside `BEGIN IMMEDIATE`. Returns
    /// the proposal as reloaded in the same transaction and whether
    /// this call performed the transition. When another connection
    /// won the race, the winning terminal outcome is returned
    /// unchanged (`transitioned == false`) and is never overwritten.
    fn try_transition_from_staged(
        &self,
        project_id: &ProjectId,
        proposal_id: &str,
        new_status: &PromotionStatus,
    ) -> Result<(StagedAssetCandidate, bool), PromotionError> {
        let mut inner = self.lock()?;
        let tx = inner
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(db_err)?;
        let outcome = cas_update_status_from_staged(&tx, project_id, proposal_id, new_status)?;
        tx.commit().map_err(db_err)?;
        Ok(outcome)
    }

    fn try_transition_from_staged_or_promoting(
        &self,
        project_id: &ProjectId,
        proposal_id: &str,
        new_status: &PromotionStatus,
    ) -> Result<(StagedAssetCandidate, bool), PromotionError> {
        let mut inner = self.lock()?;
        let tx = inner
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(db_err)?;
        let outcome = cas_update_status(
            &tx,
            project_id,
            proposal_id,
            SQL_UPDATE_STATUS_FROM_STAGED_OR_PROMOTING,
            new_status,
        )?;
        tx.commit().map_err(db_err)?;
        Ok(outcome)
    }

    /// Atomically claim the target revision slot and enter
    /// `Promoting` inside one `BEGIN IMMEDIATE` transaction, before
    /// any directory registration. A distinct proposal that loses
    /// the claim is marked `Conflicted` here and never reaches the
    /// directory. The same `proposal_id` re-entering (crash recovery
    /// or a concurrent duplicate) is reported as `Recovered` so the
    /// caller reconciles against the directory.
    fn claim_promotion_slot(
        &self,
        candidate: &StagedAssetCandidate,
        intended_revision: Revision,
    ) -> Result<PromotionClaim, PromotionError> {
        let mut inner = self.lock()?;
        let tx = inner
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(db_err)?;
        let current = load_candidate(&tx, &candidate.proposal_id)?
            .ok_or_else(|| not_found(&candidate.proposal_id))?;
        match current.status {
            PromotionStatus::Promoted { published_revision } => {
                tx.commit().map_err(db_err)?;
                Ok(PromotionClaim::AlreadyPromoted(published_revision))
            }
            PromotionStatus::Rejected { reason } => {
                tx.commit().map_err(db_err)?;
                Err(PromotionError::Rejected { reason })
            }
            PromotionStatus::Conflicted { reason } => {
                tx.commit().map_err(db_err)?;
                Err(conflict_err(reason))
            }
            PromotionStatus::Promoting => {
                let owner = claim_owner(
                    &tx,
                    &candidate.project_id,
                    &candidate.target_asset_id,
                    intended_revision,
                )?;
                match owner.as_deref() {
                    Some(owner) if owner != candidate.proposal_id.as_str() => {
                        let reason = format!(
                            "revision {} of asset {} in project {} was already claimed by proposal {}",
                            intended_revision.value(),
                            candidate.target_asset_id,
                            candidate.project_id.as_str(),
                            owner
                        );
                        let _ = cas_update_status(
                            &tx,
                            &candidate.project_id,
                            &candidate.proposal_id,
                            SQL_UPDATE_STATUS_FROM_PROMOTING,
                            &PromotionStatus::Conflicted {
                                reason: reason.clone(),
                            },
                        )?;
                        tx.commit().map_err(db_err)?;
                        Err(conflict_err(reason))
                    }
                    Some(_) => {
                        tx.commit().map_err(db_err)?;
                        Ok(PromotionClaim::Recovered)
                    }
                    None => {
                        insert_claim(
                            &tx,
                            &candidate.project_id,
                            &candidate.target_asset_id,
                            intended_revision,
                            &candidate.proposal_id,
                        )?;
                        tx.commit().map_err(db_err)?;
                        Ok(PromotionClaim::Recovered)
                    }
                }
            }
            PromotionStatus::Staged => {
                let owner = claim_owner(
                    &tx,
                    &candidate.project_id,
                    &candidate.target_asset_id,
                    intended_revision,
                )?;
                let promoted = promoted_owner(
                    &tx,
                    &candidate.project_id,
                    &candidate.target_asset_id,
                    intended_revision,
                )?;
                let winner = match owner.as_deref() {
                    Some(owner) if owner != candidate.proposal_id.as_str() => {
                        Some(owner.to_string())
                    }
                    _ => match promoted.as_deref() {
                        Some(owner) if owner != candidate.proposal_id.as_str() => {
                            Some(owner.to_string())
                        }
                        _ => None,
                    },
                };
                if let Some(winner) = winner {
                    if promoted.is_some() {
                        insert_claim(
                            &tx,
                            &candidate.project_id,
                            &candidate.target_asset_id,
                            intended_revision,
                            &winner,
                        )?;
                    }
                    let reason = format!(
                        "revision {} of asset {} in project {} was already claimed by proposal {}",
                        intended_revision.value(),
                        candidate.target_asset_id,
                        candidate.project_id.as_str(),
                        winner
                    );
                    let _ = cas_update_status_from_staged(
                        &tx,
                        &candidate.project_id,
                        &candidate.proposal_id,
                        &PromotionStatus::Conflicted {
                            reason: reason.clone(),
                        },
                    )?;
                    tx.commit().map_err(db_err)?;
                    return Err(conflict_err(reason));
                }
                insert_claim(
                    &tx,
                    &candidate.project_id,
                    &candidate.target_asset_id,
                    intended_revision,
                    &candidate.proposal_id,
                )?;
                let (_, transitioned) = cas_update_status(
                    &tx,
                    &candidate.project_id,
                    &candidate.proposal_id,
                    SQL_UPDATE_STATUS_FROM_STAGED,
                    &PromotionStatus::Promoting,
                )?;
                if !transitioned {
                    return Err(db_err(format!(
                        "promotion {} claim transition to promoting matched no row",
                        candidate.proposal_id
                    )));
                }
                tx.commit().map_err(db_err)?;
                Ok(PromotionClaim::Fresh)
            }
        }
    }

    /// Record a successful publication. If a concurrent duplicate
    /// promotion of the same proposal already recorded `Promoted`,
    /// returns that winning published entry instead of failing.
    fn finish_promoted(
        &self,
        directory: &ProjectDirectoryStore,
        candidate: &StagedAssetCandidate,
        published_revision: Revision,
        published_entry: DirectoryEntry,
    ) -> Result<DirectoryEntry, PromotionError> {
        let (current, transitioned) = self.try_transition_from_staged_or_promoting(
            &candidate.project_id,
            &candidate.proposal_id,
            &PromotionStatus::Promoted { published_revision },
        )?;
        if transitioned {
            return Ok(published_entry);
        }
        match current.status {
            PromotionStatus::Promoted {
                published_revision: winning_revision,
            } => directory
                .get_revision(
                    &candidate.project_id,
                    &candidate.target_asset_id,
                    winning_revision,
                )
                .map_err(map_directory_error),
            PromotionStatus::Rejected { reason } => Err(PromotionError::Rejected { reason }),
            PromotionStatus::Conflicted { reason } => Err(conflict_err(reason)),
            PromotionStatus::Staged => Err(db_err(format!(
                "promotion {} CAS transition to promoted matched no row but the proposal is still staged",
                candidate.proposal_id
            ))),
            PromotionStatus::Promoting => Err(db_err(format!(
                "promotion {} CAS transition to promoted matched no row but the proposal is still promoting",
                candidate.proposal_id
            ))),
        }
    }

    /// Record a guard/register conflict for this proposal only. A
    /// concurrent duplicate promotion of the same proposal may
    /// already have published the payload-identical entry (only
    /// `created_at_ms` differs), which is treated as idempotent
    /// success rather than a conflict. Otherwise the transition is
    /// CAS-guarded from `staged`, so a winning terminal outcome is
    /// reflected unchanged and never overwritten.
    fn finish_conflicted(
        &self,
        directory: &ProjectDirectoryStore,
        candidate: &StagedAssetCandidate,
        intended_revision: Revision,
        reason: String,
    ) -> Result<DirectoryEntry, PromotionError> {
        // Only the claim owner reaches this helper, so a matching
        // entry at the intended revision can only be this exact
        // proposal's earlier or concurrent-duplicate registration.
        if let Ok(existing) = directory.get_revision(
            &candidate.project_id,
            &candidate.target_asset_id,
            intended_revision,
        ) {
            if entry_matches_candidate(&existing, candidate) {
                // A concurrent duplicate of this same proposal owns
                // the claim with us and may have registered first;
                // finish_promoted's CAS decides the single winner
                // and reports the winning entry to both callers.
                return self.finish_promoted(directory, candidate, intended_revision, existing);
            }
        }
        let (current, transitioned) = {
            let mut inner = self.lock()?;
            let tx = inner
                .conn
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .map_err(db_err)?;
            let outcome = cas_update_status(
                &tx,
                &candidate.project_id,
                &candidate.proposal_id,
                SQL_UPDATE_STATUS_FROM_PROMOTING,
                &PromotionStatus::Conflicted {
                    reason: reason.clone(),
                },
            )?;
            if outcome.1 {
                delete_claim(
                    &tx,
                    &candidate.project_id,
                    &candidate.target_asset_id,
                    intended_revision,
                    &candidate.proposal_id,
                )?;
            }
            tx.commit().map_err(db_err)?;
            outcome
        };
        let _ = transitioned;
        match current.status {
            PromotionStatus::Promoted { published_revision } => {
                let existing = directory
                    .get_revision(
                        &candidate.project_id,
                        &candidate.target_asset_id,
                        published_revision,
                    )
                    .map_err(map_directory_error)?;
                if entry_matches_candidate(&existing, candidate) {
                    Ok(existing)
                } else {
                    Err(conflict_err(reason))
                }
            }
            PromotionStatus::Rejected { reason: winning } => {
                Err(PromotionError::Rejected { reason: winning })
            }
            PromotionStatus::Conflicted { reason: winning } => Err(conflict_err(winning)),
            PromotionStatus::Staged | PromotionStatus::Promoting => Err(conflict_err(reason)),
        }
    }

    fn reject_terminal_outcome(
        current: StagedAssetCandidate,
        reason: &str,
    ) -> Result<StagedAssetCandidate, PromotionError> {
        match &current.status {
            PromotionStatus::Rejected { .. } => Ok(current),
            PromotionStatus::Promoted {
                published_revision,
            } => Err(conflict_err(format!(
                "proposal {} is already promoted at revision {} and cannot be rejected",
                current.proposal_id,
                published_revision.value()
            ))),
            PromotionStatus::Conflicted { reason: stored } => Err(conflict_err(if stored.is_empty() {
                format!(
                    "proposal {} is already conflicted and cannot be rejected",
                    current.proposal_id
                )
            } else {
                stored.clone()
            })),
            PromotionStatus::Promoting => Err(conflict_err(format!(
                "proposal {} is already promoting and cannot be rejected",
                current.proposal_id
            ))),
            PromotionStatus::Staged => Err(db_err(format!(
                "proposal {} CAS transition to rejected matched no row but the proposal is still staged; rejection reason was: {reason}",
                current.proposal_id
            ))),
        }
    }

    /// Reject a still-staged proposal with a recorded reason, via a
    /// CAS update guarded on `status = 'staged'` inside
    /// `BEGIN IMMEDIATE`. A concurrently promoted or conflicted
    /// outcome is never overwritten: rejection then fails with that
    /// winning outcome, while an already-rejected proposal is
    /// returned unchanged (idempotent, including with the matching
    /// rejection reason).
    pub fn reject_candidate(
        &self,
        proposal_id: &str,
        reason: &str,
    ) -> Result<StagedAssetCandidate, PromotionError> {
        validate_single_line_id("proposal_id", proposal_id)?;
        validate_single_line("rejection reason", reason)?;
        if reason.trim().is_empty() {
            return Err(invalid("rejection reason must not be empty"));
        }
        let current = self.get_candidate(proposal_id)?;
        if !current.status.is_staged() {
            return Self::reject_terminal_outcome(current, reason);
        }
        let (current, transitioned) = self.try_transition_from_staged(
            &current.project_id,
            proposal_id,
            &PromotionStatus::Rejected {
                reason: reason.to_string(),
            },
        )?;
        if transitioned {
            return Ok(current);
        }
        Self::reject_terminal_outcome(current, reason)
    }
}

impl AssetPromotionStore {
    /// Promote one staged proposal into the shared project directory.
    ///
    /// Validation order is identity, policy, provenance, then the
    /// optimistic base-revision guard. Policy and provenance failures
    /// fail closed and leave the proposal `Staged` so the caller can
    /// retry with approval or after publishing provenance. A guard
    /// failure marks only this proposal `Conflicted`; the published
    /// directory entry is never overwritten. On success the new
    /// immutable revision is appended to the directory and this
    /// proposal is marked `Promoted` with that revision. Existing run
    /// manifests are never touched.
    pub fn promote_candidate<A>(
        &self,
        directory: &ProjectDirectoryStore,
        provenance: &ArtifactProvenanceStore,
        proposal_id: &str,
        policy: &PromotionPolicy,
        approval: A,
    ) -> Result<DirectoryEntry, PromotionError>
    where
        A: IntoPromotionApproval,
    {
        validate_single_line_id("proposal_id", proposal_id)?;
        let approval = approval.into_promotion_approval();
        if let Some(approval) = &approval {
            validate_single_line("approval_note", &approval.approval_note)?;
            validate_single_line("approved_by", &approval.approved_by)?;
        }
        let candidate = self.get_candidate(proposal_id)?;
        validate_candidate(&candidate)?;
        match &candidate.status {
            PromotionStatus::Staged | PromotionStatus::Promoting => {}
            PromotionStatus::Promoted { published_revision } => {
                let existing = directory
                    .get_revision(
                        &candidate.project_id,
                        &candidate.target_asset_id,
                        *published_revision,
                    )
                    .map_err(map_directory_error)?;
                return Ok(existing);
            }
            PromotionStatus::Rejected { reason } => {
                return Err(PromotionError::Rejected {
                    reason: reason.clone(),
                });
            }
            PromotionStatus::Conflicted { reason } => {
                return Err(conflict_err(reason.clone()));
            }
        }

        if !policy.allowed_kinds.contains(&candidate.kind) {
            return Err(policy_denied(format!(
                "kind {} is not allowed by the promotion policy for proposal {proposal_id}",
                candidate.kind.as_str()
            )));
        }
        let approved = approval.as_ref().map(|a| a.is_supplied()).unwrap_or(false);
        if policy.require_explicit_approval && !approved {
            return Err(policy_denied(format!(
                "proposal {proposal_id} requires explicit approval before promotion"
            )));
        }
        let auto_allowed = match candidate.expected_base_revision {
            None => policy.allow_auto_promote_new_assets,
            Some(_) => policy.allow_auto_promote_revisions,
        };
        if !auto_allowed && !approved {
            return Err(policy_denied(format!(
                "auto-promotion is not allowed by the promotion policy for proposal {proposal_id}"
            )));
        }

        if policy.require_verified_provenance {
            let records = provenance
                .trace_artifacts(&candidate.project_id, &candidate.provenance_artifact_hash)
                .map_err(map_provenance_error)?;
            let matched = records
                .iter()
                .any(|record| record.run_id == candidate.run_id);
            if !matched {
                return Err(missing_provenance(format!(
                    "no verified provenance for artifact {} in project {} run {}",
                    candidate.provenance_artifact_hash.as_str(),
                    candidate.project_id.as_str(),
                    candidate.run_id.as_str()
                )));
            }
        }

        let intended_revision = match candidate.expected_base_revision {
            None => Revision::new(1),
            Some(base) => base
                .next()
                .map_err(|e| db_err(format!("next revision after {base:?} overflows: {e}")))?,
        };

        // Claim the target revision and enter `Promoting` atomically
        // in SQLite before touching the directory. From here on a
        // concurrent `reject_candidate` can no longer win its
        // `staged` CAS, and a distinct proposal targeting the same
        // revision loses the claim and is marked `Conflicted`
        // without ever reaching `directory.register`.
        let claim = self.claim_promotion_slot(&candidate, intended_revision)?;
        match claim {
            PromotionClaim::AlreadyPromoted(published_revision) => {
                let existing = directory
                    .get_revision(
                        &candidate.project_id,
                        &candidate.target_asset_id,
                        published_revision,
                    )
                    .map_err(map_directory_error)?;
                return Ok(existing);
            }
            PromotionClaim::Fresh => {}
            PromotionClaim::Recovered => {
                // This exact proposal claimed the slot on an earlier
                // or concurrent attempt: reconcile against the
                // directory instead of re-running the optimistic
                // guard, which would now see our own registration.
                if let Ok(existing) = directory.get_revision(
                    &candidate.project_id,
                    &candidate.target_asset_id,
                    intended_revision,
                ) {
                    if entry_matches_candidate(&existing, &candidate) {
                        return self.finish_promoted(
                            directory,
                            &candidate,
                            intended_revision,
                            existing,
                        );
                    }
                    let reason = format!(
                        "asset {} in project {} at revision {} was published by another writer",
                        candidate.target_asset_id,
                        candidate.project_id.as_str(),
                        intended_revision.value()
                    );
                    return self.finish_conflicted(
                        directory,
                        &candidate,
                        intended_revision,
                        reason,
                    );
                }
            }
        }

        let revisions = directory
            .list_revisions(&candidate.project_id, &candidate.target_asset_id)
            .map_err(map_directory_error)?;
        let latest = revisions.last().copied();
        match candidate.expected_base_revision {
            None => {
                if let Some(latest) = latest {
                    let reason = format!(
                        "asset {} already exists in project {} at revision {}",
                        candidate.target_asset_id,
                        candidate.project_id.as_str(),
                        latest.value()
                    );
                    return self.finish_conflicted(
                        directory,
                        &candidate,
                        intended_revision,
                        reason,
                    );
                }
            }
            Some(base) => {
                if latest != Some(base) {
                    let reason = match latest {
                        Some(latest) => format!(
                            "asset {} in project {} is at revision {}, expected base revision {}",
                            candidate.target_asset_id,
                            candidate.project_id.as_str(),
                            latest.value(),
                            base.value()
                        ),
                        None => format!(
                            "asset {} does not exist in project {} at expected base revision {}",
                            candidate.target_asset_id,
                            candidate.project_id.as_str(),
                            base.value()
                        ),
                    };
                    return self.finish_conflicted(
                        directory,
                        &candidate,
                        intended_revision,
                        reason,
                    );
                }
                let current = directory
                    .get_latest(&candidate.project_id, &candidate.target_asset_id)
                    .map_err(map_directory_error)?;
                if current.kind != candidate.kind {
                    let reason = format!(
                        "asset {} in project {} has kind {}, proposal kind is {}",
                        candidate.target_asset_id,
                        candidate.project_id.as_str(),
                        current.kind.as_str(),
                        candidate.kind.as_str()
                    );
                    return self.finish_conflicted(
                        directory,
                        &candidate,
                        intended_revision,
                        reason,
                    );
                }
            }
        }

        let entry = DirectoryEntry {
            project_id: candidate.project_id.clone(),
            asset_id: candidate.target_asset_id.clone(),
            kind: candidate.kind,
            revision: intended_revision,
            title: candidate.title.clone(),
            summary: candidate.summary.clone(),
            source: candidate.source.clone(),
            usage_permissions: candidate.usage_permissions.clone(),
            tags: candidate.tags.clone(),
            content_hash: candidate.content_hash.clone(),
            created_at_ms: now_ms(),
        };
        let published = match directory.register(&entry) {
            Ok(published) => published,
            Err(DirectoryError::Conflict { reason }) => {
                // A concurrent duplicate promotion of this same
                // proposal may have just published the identical
                // payload; `register` conflicts only because its
                // `created_at_ms` differs. Reload the published
                // entry at the target revision and compare the
                // substantive payload fields, ignoring
                // `created_at_ms`, exactly like the recovery check
                // above. A payload match is idempotent success,
                // never a conflict for this proposal.
                match directory.get_revision(
                    &candidate.project_id,
                    &candidate.target_asset_id,
                    intended_revision,
                ) {
                    Ok(existing) if entry_matches_candidate(&existing, &candidate) => existing,
                    _ => {
                        return self.finish_conflicted(
                            directory,
                            &candidate,
                            intended_revision,
                            reason,
                        );
                    }
                }
            }
            Err(other) => return Err(map_directory_error(other)),
        };
        self.finish_promoted(directory, &candidate, published.revision, published)
    }

    /// Promote with approval split into its two supplied parts. Either
    /// part being non-blank counts as supplied approval.
    pub fn promote_candidate_with_approval(
        &self,
        directory: &ProjectDirectoryStore,
        provenance: &ArtifactProvenanceStore,
        proposal_id: &str,
        policy: &PromotionPolicy,
        approval_note: Option<&str>,
        approved_by: Option<&str>,
    ) -> Result<DirectoryEntry, PromotionError> {
        let approval = match (approval_note, approved_by) {
            (None, None) => None,
            _ => Some(PromotionApproval {
                approval_note: approval_note.unwrap_or_default().to_string(),
                approved_by: approved_by.unwrap_or_default().to_string(),
            }),
        };
        self.promote_candidate(directory, provenance, proposal_id, policy, approval)
    }
}
