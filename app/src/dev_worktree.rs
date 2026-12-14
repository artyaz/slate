//! Bounded worker dispatcher into isolated Git worktrees (SLA-55).
//!
//! Implements the subprocess-worktree backend of the `DevHarnessAdapter`
//! contract from `docs/architecture/dev-harness-evaluation.md`: resolve
//! the role's model route exactly, verify the pinned `base_sha`, create
//! a detached worktree at that revision, run one bounded worker
//! subprocess inside it with sensitive environment scrubbed, audit
//! every changed path against `allowed_paths`, preserve a bounded
//! evidence bundle, then remove the worktree so the main checkout is
//! never touched. Overlapping path scopes are fenced through
//! `WorkClaimStore` (SLA-42) when a store is configured.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use slate_storage::{ClaimOutcome, EligibilitySnapshot, WorkClaimRequest, WorkClaimStore};
use tokio::io::AsyncReadExt;
use tokio::sync::{watch, Mutex};

static SEQ: AtomicU64 = AtomicU64::new(0);

fn unique_suffix() -> String {
    let seq = SEQ.fetch_add(1, Ordering::SeqCst);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    format!("{}-{nanos}-{seq}", std::process::id())
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// Errors that reject a dispatch before any worker runs, or fail the
/// dispatch machinery itself. A returned report (not this error) is
/// used once a worker has run: scope violations, timeouts and
/// cancellations are evidence-bearing outcomes, not dispatch errors.
#[derive(Debug)]
pub enum WorktreeDispatchError {
    InvalidPacket { reason: String },
    InvalidAllowedPath { path: String, reason: String },
    InvalidBaseSha { base_sha: String, reason: String },
    UnknownBaseSha { base_sha: String },
    InvalidRoute { reason: String },
    ClaimConflict { reason: String },
    WorktreeCreate { reason: String },
    Git { reason: String },
    WorkerSpawn { reason: String },
    Evidence { reason: String },
    Io { reason: String },
}

impl std::fmt::Display for WorktreeDispatchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidPacket { reason } => write!(f, "invalid work packet: {reason}"),
            Self::InvalidAllowedPath { path, reason } => {
                write!(f, "invalid allowed path {path:?}: {reason}")
            }
            Self::InvalidBaseSha { base_sha, reason } => {
                write!(f, "invalid base_sha {base_sha:?}: {reason}")
            }
            Self::UnknownBaseSha { base_sha } => {
                write!(f, "base_sha does not resolve to a commit: {base_sha}")
            }
            Self::InvalidRoute { reason } => write!(f, "invalid model route: {reason}"),
            Self::ClaimConflict { reason } => write!(f, "work claim conflict: {reason}"),
            Self::WorktreeCreate { reason } => write!(f, "worktree creation failed: {reason}"),
            Self::Git { reason } => write!(f, "git failure: {reason}"),
            Self::WorkerSpawn { reason } => write!(f, "worker spawn failed: {reason}"),
            Self::Evidence { reason } => write!(f, "evidence capture failed: {reason}"),
            Self::Io { reason } => write!(f, "io failure: {reason}"),
        }
    }
}
impl std::error::Error for WorktreeDispatchError {}

fn invalid_packet(reason: impl std::fmt::Display) -> WorktreeDispatchError {
    WorktreeDispatchError::InvalidPacket {
        reason: reason.to_string(),
    }
}

/// A development role a work packet can be dispatched for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DevRole {
    SkillAuthor,
    Implementation,
    Architecture,
    Testing,
    Review,
    Research,
}

impl DevRole {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SkillAuthor => "skill-authoring",
            Self::Implementation => "implementation",
            Self::Architecture => "architecture",
            Self::Testing => "testing",
            Self::Review => "review",
            Self::Research => "research",
        }
    }
}

/// One exact model route: provider instance, model id, reasoning effort.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DevModelRoute {
    pub provider_instance_id: String,
    pub model_id: String,
    pub reasoning_effort: String,
}

impl DevModelRoute {
    pub fn new(
        provider_instance_id: impl Into<String>,
        model_id: impl Into<String>,
        reasoning_effort: impl Into<String>,
    ) -> Result<Self, WorktreeDispatchError> {
        let route = Self {
            provider_instance_id: provider_instance_id.into(),
            model_id: model_id.into(),
            reasoning_effort: reasoning_effort.into(),
        };
        route.validate()?;
        Ok(route)
    }

    pub fn validate(&self) -> Result<(), WorktreeDispatchError> {
        for (field, value) in [
            ("provider_instance_id", &self.provider_instance_id),
            ("model_id", &self.model_id),
            ("reasoning_effort", &self.reasoning_effort),
        ] {
            if value.is_empty() || value.trim().is_empty() || value != value.trim() {
                return Err(WorktreeDispatchError::InvalidRoute {
                    reason: format!("{field} must not be empty or padded"),
                });
            }
            if value.contains('\0')
                || value.contains('\u{2028}')
                || value.contains('\u{2029}')
                || value.chars().any(|c| c.is_control())
            {
                return Err(WorktreeDispatchError::InvalidRoute {
                    reason: format!("{field} must be single-line text"),
                });
            }
        }
        Ok(())
    }
}

/// Deterministic role-to-model routing (SLA-31 policy).
///
/// Defaults: `SkillAuthor` -> `codex` / `gpt-6.3-astra` / `high`;
/// every non-skill role -> `muse` / `muse-ember-1.1` / `high`.
/// Overrides are explicit data, validated non-empty, and may not
/// silently cross the known providers: a skill route must name a
/// `gpt-*` model and a non-skill route must not name one (and vice
/// versa for `muse-*`).
#[derive(Clone, Debug)]
pub struct RoleRouteMap {
    routes: BTreeMap<DevRole, DevModelRoute>,
}

impl Default for RoleRouteMap {
    fn default() -> Self {
        let muse = || DevModelRoute {
            provider_instance_id: "muse".to_string(),
            model_id: "muse-ember-1.1".to_string(),
            reasoning_effort: "high".to_string(),
        };
        let mut routes = BTreeMap::new();
        routes.insert(
            DevRole::SkillAuthor,
            DevModelRoute {
                provider_instance_id: "codex".to_string(),
                model_id: "gpt-6.3-astra".to_string(),
                reasoning_effort: "high".to_string(),
            },
        );
        for role in [
            DevRole::Implementation,
            DevRole::Architecture,
            DevRole::Testing,
            DevRole::Review,
            DevRole::Research,
        ] {
            routes.insert(role, muse());
        }
        Self { routes }
    }
}

impl RoleRouteMap {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn route_for(&self, role: DevRole) -> Result<&DevModelRoute, WorktreeDispatchError> {
        self.routes
            .get(&role)
            .ok_or_else(|| WorktreeDispatchError::InvalidRoute {
                reason: format!("no route configured for role {}", role.as_str()),
            })
    }

    /// Install an explicit override. Fails closed on empty fields and
    /// on silent cross-provider swaps between the known families.
    pub fn with_override(
        mut self,
        role: DevRole,
        route: DevModelRoute,
    ) -> Result<Self, WorktreeDispatchError> {
        route.validate()?;
        let is_gpt = route.model_id.starts_with("gpt-");
        let is_muse = route.model_id.starts_with("muse-");
        if role == DevRole::SkillAuthor && is_muse {
            return Err(WorktreeDispatchError::InvalidRoute {
                reason: format!(
                    "skill-authoring route must not silently cross to muse model {}",
                    route.model_id
                ),
            });
        }
        if role != DevRole::SkillAuthor && is_gpt {
            return Err(WorktreeDispatchError::InvalidRoute {
                reason: format!(
                    "role {} must not silently cross to gpt model {}",
                    role.as_str(),
                    route.model_id
                ),
            });
        }
        if is_gpt && route.provider_instance_id == "muse" {
            return Err(WorktreeDispatchError::InvalidRoute {
                reason: "gpt model must not be routed through the muse provider instance"
                    .to_string(),
            });
        }
        if is_muse && route.provider_instance_id == "codex" {
            return Err(WorktreeDispatchError::InvalidRoute {
                reason: "muse model must not be routed through the codex provider instance"
                    .to_string(),
            });
        }
        self.routes.insert(role, route);
        Ok(self)
    }
}

/// Hard bounds for one worker run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorkerResourceLimits {
    pub timeout: Duration,
    pub max_log_bytes: usize,
}

impl Default for WorkerResourceLimits {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(60),
            max_log_bytes: 1024 * 1024,
        }
    }
}

impl WorkerResourceLimits {
    pub fn validate(&self) -> Result<(), WorktreeDispatchError> {
        if self.timeout.is_zero() {
            return Err(invalid_packet("timeout must be greater than zero"));
        }
        if self.max_log_bytes == 0 {
            return Err(invalid_packet("max_log_bytes must be greater than zero"));
        }
        Ok(())
    }
}

fn validate_id(field: &str, value: &str) -> Result<(), WorktreeDispatchError> {
    if value.is_empty() || value.trim().is_empty() || value != value.trim() {
        return Err(invalid_packet(format!(
            "{field} must not be empty or padded"
        )));
    }
    if value.contains('\0') || value.contains('\u{2028}') || value.contains('\u{2029}') {
        return Err(invalid_packet(format!(
            "{field} contains a forbidden separator"
        )));
    }
    if value.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(invalid_packet(format!(
            "{field} must be single-line text without whitespace"
        )));
    }
    Ok(())
}

/// `packet_id` / `issue_id` become path components under the
/// worktree and evidence roots, so they must never traverse: reject
/// separators, parent references, NUL, and control characters.
fn validate_path_safe_id(field: &str, value: &str) -> Result<(), WorktreeDispatchError> {
    validate_id(field, value)?;
    if value.contains('/') || value.contains('\\') || value.contains("..") || value == "." {
        return Err(invalid_packet(format!(
            "{field} must not contain path separators or parent references"
        )));
    }
    Ok(())
}

fn validate_allowed_path(raw: &str) -> Result<String, WorktreeDispatchError> {
    let err = |reason: &str| WorktreeDispatchError::InvalidAllowedPath {
        path: raw.to_string(),
        reason: reason.to_string(),
    };
    if raw.is_empty() {
        return Err(err("allowed path must not be empty"));
    }
    if raw.starts_with('/') {
        return Err(err("allowed path must be relative, not absolute"));
    }
    if raw.contains('\\') {
        return Err(err("allowed path must use forward slashes only"));
    }
    if raw.contains('\0') || raw.contains('\u{2028}') || raw.contains('\u{2029}') {
        return Err(err("allowed path contains a forbidden separator"));
    }
    if raw.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(err(
            "allowed path must be single-line text without whitespace",
        ));
    }
    if raw.contains('*') || raw.contains('?') {
        return Err(err("allowed path is a literal path, not a glob"));
    }
    // Windows drive prefix such as `C:/...` or `C:...`.
    let bytes = raw.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Err(err("allowed path must not carry a drive prefix"));
    }
    let normalized = raw.trim_end_matches('/');
    if normalized.is_empty() {
        return Err(err("allowed path must not be empty"));
    }
    for segment in normalized.split('/') {
        if segment.is_empty() {
            return Err(err("allowed path contains an empty segment"));
        }
        if segment == "." || segment == ".." {
            return Err(err("allowed path contains a dot segment"));
        }
    }
    Ok(normalized.to_string())
}

fn validate_base_sha(raw: &str) -> Result<String, WorktreeDispatchError> {
    let err = |reason: &str| WorktreeDispatchError::InvalidBaseSha {
        base_sha: raw.to_string(),
        reason: reason.to_string(),
    };
    if raw.len() != 40 {
        return Err(err("base_sha must be a full 40-hex commit SHA"));
    }
    if !raw.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(err("base_sha must be hexadecimal"));
    }
    Ok(raw.to_ascii_lowercase())
}

/// One pinned, path-scoped unit of development work (SLA-30 shape).
#[derive(Clone, Debug)]
pub struct DevWorkPacket {
    pub packet_id: String,
    pub issue_id: String,
    pub role: DevRole,
    pub base_sha: String,
    pub allowed_paths: Vec<String>,
    pub denied_tools: Vec<String>,
    pub verification_commands: Vec<String>,
    pub timeout: Duration,
    pub max_log_bytes: usize,
}

impl DevWorkPacket {
    pub fn limits(&self) -> WorkerResourceLimits {
        WorkerResourceLimits {
            timeout: self.timeout,
            max_log_bytes: self.max_log_bytes,
        }
    }

    /// Normalized `allowed_paths` (trailing slashes stripped), validated.
    pub fn normalized_allowed_paths(&self) -> Result<Vec<String>, WorktreeDispatchError> {
        self.allowed_paths
            .iter()
            .map(|p| validate_allowed_path(p))
            .collect()
    }

    pub fn validate(&self) -> Result<(), WorktreeDispatchError> {
        validate_path_safe_id("packet_id", &self.packet_id)?;
        validate_path_safe_id("issue_id", &self.issue_id)?;
        validate_base_sha(&self.base_sha)?;
        if self.allowed_paths.is_empty() {
            return Err(invalid_packet("allowed_paths must not be empty"));
        }
        for raw in &self.allowed_paths {
            validate_allowed_path(raw)?;
        }
        for tool in &self.denied_tools {
            validate_id("denied_tools entry", tool)?;
        }
        for cmd in &self.verification_commands {
            if cmd.is_empty() || cmd.trim().is_empty() {
                return Err(invalid_packet(
                    "verification_commands entry must not be empty",
                ));
            }
            if cmd.contains('\0') {
                return Err(invalid_packet("verification_commands entry contains NUL"));
            }
        }
        self.limits().validate()
    }
}

/// The bounded worker subprocess to run inside the worktree.
#[derive(Clone, Debug)]
pub struct WorkerCommandSpec {
    pub program: String,
    pub args: Vec<String>,
}

impl WorkerCommandSpec {
    pub fn new(
        program: impl Into<String>,
        args: Vec<String>,
    ) -> Result<Self, WorktreeDispatchError> {
        let spec = Self {
            program: program.into(),
            args,
        };
        spec.validate()?;
        Ok(spec)
    }

    /// `/bin/sh -c <script>` — the offline worker shape used in tests.
    pub fn shell(script: impl Into<String>) -> Self {
        Self {
            program: "/bin/sh".to_string(),
            args: vec!["-c".to_string(), script.into()],
        }
    }

    pub fn validate(&self) -> Result<(), WorktreeDispatchError> {
        if self.program.is_empty() || self.program.contains('\0') {
            return Err(invalid_packet(
                "worker program must not be empty or contain NUL",
            ));
        }
        if self.args.iter().any(|a| a.contains('\0')) {
            return Err(invalid_packet("worker argument must not contain NUL"));
        }
        Ok(())
    }
}

/// Terminal outcome of one dispatch. Evidence is preserved for every
/// variant; the worktree is always torn down before the report returns.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DispatchStatus {
    Succeeded,
    ScopeViolation { violating_paths: Vec<String> },
    Failed { exit_code: Option<i32> },
    TimedOut,
    Cancelled,
}

/// Preserved evidence bundle for one dispatch.
#[derive(Clone, Debug)]
pub struct WorktreeEvidence {
    pub evidence_dir: PathBuf,
    pub stdout_log: String,
    pub stderr_log: String,
    pub diff: String,
    pub verification_output: Vec<String>,
    pub changed_paths: Vec<String>,
    pub exit_code: Option<i32>,
}

/// Full report returned for every dispatch that reached a worker.
#[derive(Clone, Debug)]
pub struct WorktreeDispatchReport {
    pub packet_id: String,
    pub issue_id: String,
    pub role: DevRole,
    pub route: DevModelRoute,
    pub base_sha: String,
    pub worktree_path: PathBuf,
    pub status: DispatchStatus,
    pub violating_paths: Vec<String>,
    pub changed_paths: Vec<String>,
    pub evidence: WorktreeEvidence,
    pub main_checkout_unchanged: bool,
    pub elapsed: Duration,
}

/// The only ambient variables forwarded to worker and verification
/// subprocesses. Everything else — credentials, agent sockets such
/// as `SSH_AUTH_SOCK` / `GPG_AGENT_INFO`, askpass helpers, cloud and
/// provider keys — is dropped because the child starts from
/// `env_clear()` and only these names are re-added.
pub const SCRUBBED_ENV_ALLOWLIST: &[&str] = &[
    "PATH",
    "HOME",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "TERM",
    "USER",
    "LOGNAME",
    "RUSTUP_HOME",
    "CARGO_HOME",
    "CARGO_TARGET_DIR",
];

pub fn is_env_allowlisted(name: &str) -> bool {
    SCRUBBED_ENV_ALLOWLIST.contains(&name)
}

/// Filter an ambient environment down to the safe allowlist. Tests
/// call this (or inject the ambient map via
/// [`WorktreeDispatcher::with_ambient_env`]) with synthetic entries
/// instead of mutating the global process environment.
pub fn filter_scrubbed_env<I>(ambient: I) -> Vec<(String, String)>
where
    I: IntoIterator<Item = (String, String)>,
{
    ambient
        .into_iter()
        .filter(|(name, _)| is_env_allowlisted(name))
        .collect()
}

/// Configure `cmd` with an explicit safe allowlist of the ambient
/// environment, an isolated `TMPDIR`, plus the dispatch facts a
/// worker needs (`SLATE_WORKTREE_DIR`, ...). The child starts from
/// `env_clear()`, so nothing else leaks from the parent.
fn scrub_env(
    cmd: &mut tokio::process::Command,
    packet: &DevWorkPacket,
    allowed: &[String],
    route: &DevModelRoute,
    worktree_path: &Path,
    ambient: &[(std::ffi::OsString, std::ffi::OsString)],
    tmpdir: &Path,
) {
    cmd.env_clear();
    for (key, value) in ambient {
        if is_env_allowlisted(&key.to_string_lossy()) {
            cmd.env(key, value);
        }
    }
    cmd.env("TMPDIR", tmpdir.as_os_str());
    cmd.env("SLATE_WORKTREE_DIR", worktree_path.as_os_str());
    cmd.env("SLATE_ALLOWED_PATHS", allowed.join(","));
    cmd.env("SLATE_MODEL_ID", &route.model_id);
    cmd.env("SLATE_PROVIDER_INSTANCE_ID", &route.provider_instance_id);
    cmd.env("SLATE_REASONING_EFFORT", &route.reasoning_effort);
    cmd.env("SLATE_DENIED_TOOLS", packet.denied_tools.join(","));
    cmd.env("SLATE_PACKET_ID", &packet.packet_id);
    cmd.env("SLATE_ISSUE_ID", &packet.issue_id);
    cmd.env("SLATE_ROLE", packet.role.as_str());
}

fn truncate_lossy(bytes: &[u8], cap: usize) -> String {
    let slice = if bytes.len() > cap {
        &bytes[..cap]
    } else {
        bytes
    };
    String::from_utf8_lossy(slice).into_owned()
}

/// Truncate to at most `max_bytes` without splitting a multi-byte
/// UTF-8 character: walk back to the nearest char boundary.
fn truncate_utf8(s: &mut String, max_bytes: usize) {
    if s.len() <= max_bytes {
        return;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s.truncate(end);
}

fn ensure_git_success(
    out: &std::process::Output,
    args: &[&str],
) -> Result<(), WorktreeDispatchError> {
    if out.status.success() {
        return Ok(());
    }
    Err(WorktreeDispatchError::Git {
        reason: format!(
            "git {args:?} failed ({}): {}",
            out.status,
            truncate_lossy(&out.stderr, 2000)
        ),
    })
}

fn run_git(repo: &Path, args: &[&str]) -> Result<std::process::Output, WorktreeDispatchError> {
    let mut cmd = std::process::Command::new("git");
    cmd.arg("-C").arg(repo).args(args);
    cmd.stdin(Stdio::null())
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE");
    cmd.output().map_err(|e| WorktreeDispatchError::Git {
        reason: format!("failed to run git {args:?}: {e}"),
    })
}

fn git_stdout(repo: &Path, args: &[&str]) -> Result<String, WorktreeDispatchError> {
    let out = run_git(repo, args)?;
    if !out.status.success() {
        return Err(WorktreeDispatchError::Git {
            reason: format!(
                "git {args:?} failed ({}): {}",
                out.status,
                truncate_lossy(&out.stderr, 2000)
            ),
        });
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn chmod_owner_only(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700));
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
}

fn create_dir_owner_only(path: &Path) -> Result<(), WorktreeDispatchError> {
    if path.exists() {
        chmod_owner_only(path);
        return Ok(());
    }
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder
        .recursive(true)
        .create(path)
        .map_err(|e| WorktreeDispatchError::Io {
            reason: format!("create dir {}: {e}", path.display()),
        })?;
    chmod_owner_only(path);
    Ok(())
}

fn io_err(context: &str, e: io::Error) -> WorktreeDispatchError {
    WorktreeDispatchError::Io {
        reason: format!("{context}: {e}"),
    }
}

/// Segment-boundary allow check: `crates/a` allows `crates/a/file.txt`
/// but not the sibling string prefix `crates/a-extra`.
fn path_allowed(changed: &str, allowed: &[String]) -> bool {
    allowed
        .iter()
        .any(|a| changed == a || changed.starts_with(&format!("{a}/")))
}

fn parse_nul_paths(text: &str) -> Vec<String> {
    text.split('\0')
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .collect()
}

/// Lexically normalize `.`/`..` without touching the filesystem.
fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Walk the worktree (never following symlinks, never entering the
/// `.git` file/dir at the root) and collect repo-relative paths of
/// symlinks whose target resolves outside the worktree.
fn symlink_escapes(worktree: &Path) -> Vec<String> {
    let canonical_root = std::fs::canonicalize(worktree).unwrap_or_else(|_| worktree.to_path_buf());
    let mut escapes = Vec::new();
    let mut stack: Vec<PathBuf> = vec![worktree.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let rel = match path.strip_prefix(worktree) {
                Ok(r) => r.to_path_buf(),
                Err(_) => continue,
            };
            if rel.parent().is_some_and(|p| p.as_os_str().is_empty())
                && rel.file_name().is_some_and(|n| n == ".git")
            {
                continue;
            }
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                let rel_str = rel.to_string_lossy().replace('\\', "/");
                if let Ok(target) = std::fs::read_link(&path) {
                    let joined = if target.is_absolute() {
                        target
                    } else {
                        path.parent().map_or(target.clone(), |p| p.join(&target))
                    };
                    let lex = normalize_lexical(&joined);
                    let outside_lex =
                        !lex.starts_with(worktree) && !lex.starts_with(&canonical_root);
                    let outside_canonical =
                        std::fs::canonicalize(&path).is_ok_and(|c| !c.starts_with(&canonical_root));
                    if outside_lex || outside_canonical {
                        escapes.push(rel_str);
                    }
                }
            } else if meta.is_dir() {
                stack.push(path);
            }
        }
    }
    escapes.sort();
    escapes.dedup();
    escapes
}

struct ChangedAudit {
    changed_paths: Vec<String>,
    diff: String,
    violating_paths: Vec<String>,
}

/// Parse `git status --porcelain=v1 -z` output. Each NUL-terminated
/// token is `XY <path>`; rename/copy tokens are followed by an extra
/// NUL-terminated source path token.
fn parse_porcelain_z(text: &str) -> Vec<String> {
    let mut paths = Vec::new();
    let mut tokens = text.split('\0').peekable();
    while let Some(token) = tokens.next() {
        if token.is_empty() {
            continue;
        }
        if token.len() < 4 || !token.is_char_boundary(3) {
            continue;
        }
        let is_rename = token.starts_with('R')
            || token.starts_with('C')
            || token.get(1..2).is_some_and(|s| s == "R" || s == "C");
        paths.push(token[3..].to_string());
        if is_rename {
            if let Some(source) = tokens.next() {
                if !source.is_empty() {
                    paths.push(source.to_string());
                }
            }
        }
    }
    paths
}

fn audit_worktree(
    worktree: &Path,
    allowed: &[String],
    diff_cap: usize,
) -> Result<ChangedAudit, WorktreeDispatchError> {
    // Fail closed: every audit git command must succeed. A worker
    // that corrupted or removed `.git` therefore fails the audit
    // instead of looking clean.
    let tracked_args = ["diff", "--name-only", "-z", "HEAD"];
    let tracked_out = run_git(worktree, &tracked_args)?;
    ensure_git_success(&tracked_out, &tracked_args)?;
    let mut changed = parse_nul_paths(&String::from_utf8_lossy(&tracked_out.stdout));

    // Porcelain status including ignored files, so `.gitignore`d
    // out-of-scope writes are detected too.
    let status_args = [
        "status",
        "--porcelain=v1",
        "-z",
        "--untracked-files=all",
        "--ignored=matching",
    ];
    let status_out = run_git(worktree, &status_args)?;
    ensure_git_success(&status_out, &status_args)?;
    for p in parse_porcelain_z(&String::from_utf8_lossy(&status_out.stdout)) {
        if !changed.contains(&p) {
            changed.push(p);
        }
    }

    let ignored_args = [
        "ls-files",
        "--others",
        "--ignored",
        "--exclude-standard",
        "-z",
    ];
    let ignored_out = run_git(worktree, &ignored_args)?;
    ensure_git_success(&ignored_out, &ignored_args)?;
    for p in parse_nul_paths(&String::from_utf8_lossy(&ignored_out.stdout)) {
        if !changed.contains(&p) {
            changed.push(p);
        }
    }

    let untracked_args = ["ls-files", "--others", "--exclude-standard", "-z"];
    let untracked_out = run_git(worktree, &untracked_args)?;
    ensure_git_success(&untracked_out, &untracked_args)?;
    let untracked = parse_nul_paths(&String::from_utf8_lossy(&untracked_out.stdout));
    for p in &untracked {
        if !changed.contains(p) {
            changed.push(p.clone());
        }
    }
    changed.sort();
    changed.dedup();

    // Tracked diff first, then untracked file contents appended.
    let mut diff = String::new();
    let tracked_diff = git_stdout(worktree, &["diff", "HEAD"])?;
    diff.push_str(&tracked_diff);
    for rel in &untracked {
        if diff.len() >= diff_cap {
            break;
        }
        let full = worktree.join(rel);
        diff.push_str(&format!("\n--- untracked: {rel}\n"));
        if diff.len() >= diff_cap {
            break;
        }
        // Bound the read before loading into memory: stream at most
        // the remaining diff budget from the file.
        if let Ok(file) = std::fs::File::open(&full) {
            use std::io::Read as _;
            let remaining = diff_cap.saturating_sub(diff.len());
            let mut bytes = Vec::new();
            let _ = file.take(remaining as u64).read_to_end(&mut bytes);
            if bytes.contains(&0) {
                diff.push_str("[binary file content omitted]\n");
            } else {
                diff.push_str(&truncate_lossy(&bytes, remaining));
                if !diff.ends_with('\n') {
                    diff.push('\n');
                }
            }
        }
    }
    truncate_utf8(&mut diff, diff_cap);

    let mut violating: Vec<String> = changed
        .iter()
        .filter(|p| !path_allowed(p, allowed))
        .cloned()
        .collect();
    for esc in symlink_escapes(worktree) {
        if !violating.contains(&esc) {
            violating.push(esc);
        }
    }
    violating.sort();
    violating.dedup();
    Ok(ChangedAudit {
        changed_paths: changed,
        diff,
        violating_paths: violating,
    })
}

async fn wait_cancel(rx: &mut watch::Receiver<bool>) {
    loop {
        if *rx.borrow() {
            return;
        }
        if rx.changed().await.is_err() {
            return;
        }
    }
}

type BoundedBuf = Arc<Mutex<Vec<u8>>>;

fn spawn_drain<R>(mut reader: R, cap: usize, buf: BoundedBuf) -> tokio::task::JoinHandle<()>
where
    R: tokio::io::AsyncRead + Unpin + Send + 'static,
{
    tokio::spawn(async move {
        let mut chunk = vec![0u8; 8192];
        loop {
            match reader.read(&mut chunk).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let mut guard = buf.lock().await;
                    if guard.len() < cap {
                        let take = (cap - guard.len()).min(n);
                        guard.extend_from_slice(&chunk[..take]);
                    }
                }
            }
        }
    })
}

enum RunOutcome {
    Exited(std::process::ExitStatus),
    TimedOut,
    Cancelled,
    Errored,
}

async fn run_bounded_worker(
    mut cmd: tokio::process::Command,
    timeout: Duration,
    max_log_bytes: usize,
    cancel: &mut watch::Receiver<bool>,
) -> Result<(RunOutcome, Vec<u8>, Vec<u8>), WorktreeDispatchError> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd
        .spawn()
        .map_err(|e| WorktreeDispatchError::WorkerSpawn {
            reason: format!("spawn worker: {e}"),
        })?;
    let stdout_buf: BoundedBuf = Arc::new(Mutex::new(Vec::new()));
    let stderr_buf: BoundedBuf = Arc::new(Mutex::new(Vec::new()));
    let mut handles = Vec::new();
    if let Some(out) = child.stdout.take() {
        handles.push(spawn_drain(out, max_log_bytes, Arc::clone(&stdout_buf)));
    }
    if let Some(err) = child.stderr.take() {
        handles.push(spawn_drain(err, max_log_bytes, Arc::clone(&stderr_buf)));
    }

    let outcome = tokio::select! {
        biased;
        _ = wait_cancel(cancel) => RunOutcome::Cancelled,
        _ = tokio::time::sleep(timeout) => RunOutcome::TimedOut,
        status = child.wait() => {
            match status {
                Ok(s) => RunOutcome::Exited(s),
                Err(_) => RunOutcome::Errored,
            }
        }
    };

    let is_early = matches!(
        outcome,
        RunOutcome::TimedOut | RunOutcome::Cancelled | RunOutcome::Errored
    );
    if is_early {
        let _ = child.kill().await;
        let _ = tokio::time::timeout(Duration::from_secs(1), child.wait()).await;
        for h in handles {
            let _ = tokio::time::timeout(Duration::from_millis(500), h).await;
        }
    } else {
        for h in handles {
            let _ = tokio::time::timeout(Duration::from_secs(2), h).await;
        }
    }
    let stdout = stdout_buf.lock().await.clone();
    let stderr = stderr_buf.lock().await.clone();
    Ok((outcome, stdout, stderr))
}

const CLAIM_OWNER: &str = "worktree-dispatcher";

/// RAII teardown for a created worktree (and its isolated tmpdir).
/// Dropping an armed guard — on success or on any early `?` return
/// such as a spawn or evidence failure — always removes the
/// worktree, so no post-creation error path can orphan it.
struct WorktreeGuard<'a> {
    dispatcher: &'a WorktreeDispatcher,
    path: PathBuf,
    tmp_path: Option<PathBuf>,
    armed: bool,
}

impl<'a> WorktreeGuard<'a> {
    fn new(dispatcher: &'a WorktreeDispatcher, path: PathBuf, tmp_path: Option<PathBuf>) -> Self {
        Self {
            dispatcher,
            path,
            tmp_path,
            armed: true,
        }
    }

    fn teardown_now(&mut self) {
        if self.armed {
            self.dispatcher.teardown_worktree(&self.path);
            if let Some(tmp) = &self.tmp_path {
                let _ = std::fs::remove_dir_all(tmp);
            }
            self.armed = false;
        }
    }
}

impl Drop for WorktreeGuard<'_> {
    fn drop(&mut self) {
        self.teardown_now();
    }
}

/// One verification command's bounded result.
struct VerificationOutcome {
    text: String,
    exit_code: Option<i32>,
}

/// Dispatches bounded workers into isolated Git worktrees.
#[derive(Clone)]
pub struct WorktreeDispatcher {
    repo_path: PathBuf,
    routes: RoleRouteMap,
    claim_store: Option<Arc<WorkClaimStore>>,
    worktree_root: PathBuf,
    evidence_root: PathBuf,
    ambient_env: Option<BTreeMap<String, String>>,
}

impl WorktreeDispatcher {
    pub fn new(repo_path: impl AsRef<Path>) -> Self {
        Self {
            repo_path: repo_path.as_ref().to_path_buf(),
            routes: RoleRouteMap::default(),
            claim_store: None,
            worktree_root: std::env::temp_dir().join("slate-sla55-worktrees"),
            evidence_root: std::env::temp_dir().join("slate-sla55-evidence"),
            ambient_env: None,
        }
    }

    /// Inject the ambient environment workers inherit (before the
    /// allowlist filter in `scrub_env`). Tests use this to exercise
    /// env scrubbing with synthetic entries instead of mutating the
    /// global process environment.
    pub fn with_ambient_env(mut self, ambient: BTreeMap<String, String>) -> Self {
        self.ambient_env = Some(ambient);
        self
    }

    fn ambient_env(&self) -> Vec<(std::ffi::OsString, std::ffi::OsString)> {
        match &self.ambient_env {
            Some(map) => map
                .iter()
                .map(|(k, v)| (std::ffi::OsString::from(k), std::ffi::OsString::from(v)))
                .collect(),
            None => std::env::vars_os().collect(),
        }
    }

    pub fn with_routes(mut self, routes: RoleRouteMap) -> Self {
        self.routes = routes;
        self
    }

    pub fn with_claim_store(mut self, store: Arc<WorkClaimStore>) -> Self {
        self.claim_store = Some(store);
        self
    }

    pub fn with_roots(
        mut self,
        worktree_root: impl AsRef<Path>,
        evidence_root: impl AsRef<Path>,
    ) -> Self {
        self.worktree_root = worktree_root.as_ref().to_path_buf();
        self.evidence_root = evidence_root.as_ref().to_path_buf();
        self
    }

    pub fn repo_path(&self) -> &Path {
        &self.repo_path
    }

    fn main_snapshot(&self) -> Result<(String, String), WorktreeDispatchError> {
        let head = git_stdout(&self.repo_path, &["rev-parse", "HEAD"])?;
        let porcelain = git_stdout(&self.repo_path, &["status", "--porcelain"])?;
        Ok((head.trim().to_string(), porcelain))
    }

    fn teardown_worktree(&self, worktree_path: &Path) {
        let _ = run_git(
            &self.repo_path,
            &[
                "worktree",
                "remove",
                "--force",
                &worktree_path.to_string_lossy(),
            ],
        );
        if worktree_path.exists() {
            let _ = std::fs::remove_dir_all(worktree_path);
        }
        let _ = run_git(&self.repo_path, &["worktree", "prune"]);
    }

    async fn run_verification(
        &self,
        packet: &DevWorkPacket,
        allowed: &[String],
        route: &DevModelRoute,
        worktree_path: &Path,
        ambient: &[(std::ffi::OsString, std::ffi::OsString)],
        tmpdir: &Path,
    ) -> Vec<VerificationOutcome> {
        let mut outcomes = Vec::new();
        let cap = packet.max_log_bytes;
        for command in &packet.verification_commands {
            let mut cmd = tokio::process::Command::new("/bin/sh");
            cmd.arg("-c").arg(command).current_dir(worktree_path);
            cmd.kill_on_drop(true);
            scrub_env(
                &mut cmd,
                packet,
                allowed,
                route,
                worktree_path,
                ambient,
                tmpdir,
            );
            // Same bounded streaming drain + timeout helper as the
            // worker; never unbounded `output()`.
            let (_done_tx, mut done_rx) = watch::channel(false);
            let result = run_bounded_worker(cmd, packet.timeout, cap, &mut done_rx).await;
            let outcome = match result {
                Ok((RunOutcome::Exited(status), stdout, stderr)) => {
                    let exit_code = status.code();
                    let mut text = format!(
                        "$ {command}\nexit_code={}\n",
                        exit_code.map_or(-1, i32::from)
                    );
                    text.push_str(&truncate_lossy(&stdout, cap));
                    text.push_str(&truncate_lossy(&stderr, cap));
                    VerificationOutcome { text, exit_code }
                }
                Ok((RunOutcome::TimedOut, stdout, stderr)) => {
                    let mut text = format!("$ {command}\ntimed_out=true\nexit_code=-1\n");
                    text.push_str(&truncate_lossy(&stdout, cap));
                    text.push_str(&truncate_lossy(&stderr, cap));
                    VerificationOutcome {
                        text,
                        exit_code: None,
                    }
                }
                Ok((_, stdout, stderr)) => {
                    let mut text = format!("$ {command}\nexit_code=-1\n");
                    text.push_str(&truncate_lossy(&stdout, cap));
                    text.push_str(&truncate_lossy(&stderr, cap));
                    VerificationOutcome {
                        text,
                        exit_code: None,
                    }
                }
                Err(e) => VerificationOutcome {
                    text: format!("$ {command}\nspawn_error={e}\nexit_code=-1\n"),
                    exit_code: None,
                },
            };
            outcomes.push(outcome);
        }
        outcomes
    }

    /// Dispatch one packet. Pre-dispatch failures (invalid packet,
    /// unknown `base_sha`, route or claim conflict) return `Err`
    /// before any worktree is created. Once a worker runs, every
    /// outcome returns a report with preserved evidence, and the
    /// worktree is always removed.
    pub async fn dispatch(
        &self,
        packet: &DevWorkPacket,
        command: &WorkerCommandSpec,
        mut cancel: watch::Receiver<bool>,
    ) -> Result<WorktreeDispatchReport, WorktreeDispatchError> {
        let started = Instant::now();
        packet.validate()?;
        command.validate()?;
        let base_sha = validate_base_sha(&packet.base_sha)?;
        let allowed = packet.normalized_allowed_paths()?;
        let route = self.routes.route_for(packet.role)?.clone();

        // Fail closed on a missing pinned revision before any worktree.
        let resolved_out = run_git(
            &self.repo_path,
            &["rev-parse", "--verify", &format!("{base_sha}^{{commit}}")],
        )?;
        if !resolved_out.status.success() {
            return Err(WorktreeDispatchError::UnknownBaseSha { base_sha });
        }
        let resolved_sha = String::from_utf8_lossy(&resolved_out.stdout)
            .trim()
            .to_string();

        let (head_before, porcelain_before) = self.main_snapshot()?;

        // Fence overlapping scopes through the claim store, if any.
        let mut lease_fence: Option<u64> = None;
        if let Some(store) = &self.claim_store {
            let ttl_ms = u64::try_from(packet.timeout.as_millis())
                .unwrap_or(u64::MAX)
                .saturating_add(60_000)
                .max(1);
            let request = WorkClaimRequest::new(
                packet.issue_id.clone(),
                CLAIM_OWNER,
                packet.packet_id.clone(),
                allowed.clone(),
                ttl_ms,
            )
            .map_err(|e| WorktreeDispatchError::ClaimConflict {
                reason: e.to_string(),
            })?;
            let outcome = store
                .try_acquire_claim(
                    &request,
                    &EligibilitySnapshot::eligible(packet.issue_id.clone()),
                    now_ms(),
                )
                .map_err(|e| WorktreeDispatchError::ClaimConflict {
                    reason: e.to_string(),
                })?;
            match outcome {
                ClaimOutcome::Acquired { lease } => lease_fence = Some(lease.fence_epoch),
                other => {
                    return Err(WorktreeDispatchError::ClaimConflict {
                        reason: format!("claim not acquired for {}: {other:?}", packet.issue_id),
                    });
                }
            }
        }

        let result = self
            .dispatch_inner(
                packet,
                command,
                &mut cancel,
                &allowed,
                &route,
                &resolved_sha,
            )
            .await;

        if let (Some(store), Some(fence)) = (&self.claim_store, lease_fence) {
            let _ = store.release_claim(
                &packet.issue_id,
                CLAIM_OWNER,
                &packet.packet_id,
                fence,
                now_ms(),
            );
        }

        let mut report = result?;
        let (head_after, porcelain_after) = self.main_snapshot()?;
        report.main_checkout_unchanged =
            head_after == head_before && porcelain_after == porcelain_before;
        report.elapsed = started.elapsed();
        Ok(report)
    }

    #[allow(clippy::too_many_arguments)]
    async fn dispatch_inner(
        &self,
        packet: &DevWorkPacket,
        command: &WorkerCommandSpec,
        cancel: &mut watch::Receiver<bool>,
        allowed: &[String],
        route: &DevModelRoute,
        resolved_sha: &str,
    ) -> Result<WorktreeDispatchReport, WorktreeDispatchError> {
        create_dir_owner_only(&self.worktree_root)?;
        create_dir_owner_only(&self.evidence_root)?;
        let worktree_path =
            self.worktree_root
                .join(format!("{}-{}", packet.packet_id, unique_suffix()));
        let tmp_path =
            self.worktree_root
                .join(format!("tmp-{}-{}", packet.packet_id, unique_suffix()));
        create_dir_owner_only(&tmp_path)?;
        // RAII: every error return below (worktree add, spawn,
        // evidence writes) drops the guard and tears down.
        let mut guard = WorktreeGuard::new(self, worktree_path.clone(), Some(tmp_path.clone()));
        let ambient = self.ambient_env();

        let add = run_git(
            &self.repo_path,
            &[
                "worktree",
                "add",
                "--detach",
                &worktree_path.to_string_lossy(),
                resolved_sha,
            ],
        )?;
        if !add.status.success() {
            return Err(WorktreeDispatchError::WorktreeCreate {
                reason: format!(
                    "git worktree add failed: {}",
                    truncate_lossy(&add.stderr, 2000)
                ),
            });
        }
        chmod_owner_only(&worktree_path);

        // Verify the worktree really sits at the pinned revision.
        let wt_head = git_stdout(&worktree_path, &["rev-parse", "HEAD"])
            .unwrap_or_default()
            .trim()
            .to_string();
        if wt_head != resolved_sha {
            return Err(WorktreeDispatchError::WorktreeCreate {
                reason: format!("worktree HEAD {wt_head} does not match pinned {resolved_sha}"),
            });
        }

        // Already cancelled before spawn: still preserve an (empty)
        // evidence bundle and tear down.
        let mut cmd = tokio::process::Command::new(&command.program);
        cmd.args(&command.args).current_dir(&worktree_path);
        scrub_env(
            &mut cmd,
            packet,
            allowed,
            route,
            &worktree_path,
            &ambient,
            &tmp_path,
        );
        let (outcome, stdout_bytes, stderr_bytes) =
            run_bounded_worker(cmd, packet.timeout, packet.max_log_bytes, cancel).await?;

        let stdout_log = String::from_utf8_lossy(&stdout_bytes).into_owned();
        let stderr_log = String::from_utf8_lossy(&stderr_bytes).into_owned();
        let exit_code = match &outcome {
            RunOutcome::Exited(s) => s.code(),
            _ => None,
        };

        let mut verification_output: Vec<String> = Vec::new();
        let mut verification_failed = false;
        if matches!(outcome, RunOutcome::Exited(s) if s.success()) {
            let verifications = self
                .run_verification(packet, allowed, route, &worktree_path, &ambient, &tmp_path)
                .await;
            verification_failed = !verifications.iter().all(|v| v.exit_code == Some(0));
            verification_output = verifications.into_iter().map(|v| v.text).collect();
        }

        let diff_cap = packet
            .max_log_bytes
            .saturating_mul(4)
            .max(packet.max_log_bytes);
        // Fail closed: a failed audit (e.g. corrupted `.git`) is a
        // Failed dispatch with evidence, never a clean worktree.
        let mut audit_failed = false;
        let audit = match audit_worktree(&worktree_path, allowed, diff_cap) {
            Ok(audit) => audit,
            Err(e) => {
                audit_failed = true;
                ChangedAudit {
                    changed_paths: Vec::new(),
                    diff: format!("audit failed: {e}\n"),
                    violating_paths: Vec::new(),
                }
            }
        };

        let status = match &outcome {
            RunOutcome::Cancelled => DispatchStatus::Cancelled,
            RunOutcome::TimedOut => DispatchStatus::TimedOut,
            RunOutcome::Errored => DispatchStatus::Failed { exit_code: None },
            RunOutcome::Exited(s) if !s.success() => DispatchStatus::Failed {
                exit_code: s.code(),
            },
            RunOutcome::Exited(_) if verification_failed => DispatchStatus::Failed { exit_code },
            RunOutcome::Exited(_) if audit_failed => DispatchStatus::Failed { exit_code },
            RunOutcome::Exited(_) if !audit.violating_paths.is_empty() => {
                DispatchStatus::ScopeViolation {
                    violating_paths: audit.violating_paths.clone(),
                }
            }
            RunOutcome::Exited(_) => DispatchStatus::Succeeded,
        };

        // Preserve evidence before teardown.
        let evidence_dir =
            self.evidence_root
                .join(format!("{}-{}", packet.packet_id, unique_suffix()));
        create_dir_owner_only(&evidence_dir)?;
        let write_ev = |name: &str, content: &str| -> Result<(), WorktreeDispatchError> {
            std::fs::write(evidence_dir.join(name), content)
                .map_err(|e| io_err(&format!("write evidence {name}"), e))
        };
        write_ev("stdout.log", &stdout_log)?;
        write_ev("stderr.log", &stderr_log)?;
        write_ev("diff.patch", &audit.diff)?;
        write_ev("verification.log", &verification_output.join("\n---\n"))?;
        write_ev(
            "status.txt",
            &format!(
                "status={status:?}\npacket_id={}\nissue_id={}\nrole={}\nmodel={}\nprovider={}\nbase_sha={resolved_sha}\nchanged_paths={}\nviolating_paths={}\n",
                packet.packet_id,
                packet.issue_id,
                packet.role.as_str(),
                route.model_id,
                route.provider_instance_id,
                audit.changed_paths.join(","),
                audit.violating_paths.join(","),
            ),
        )?;

        let evidence = WorktreeEvidence {
            evidence_dir: evidence_dir.clone(),
            stdout_log,
            stderr_log,
            diff: audit.diff,
            verification_output,
            changed_paths: audit.changed_paths.clone(),
            exit_code,
        };

        guard.teardown_now();

        Ok(WorktreeDispatchReport {
            packet_id: packet.packet_id.clone(),
            issue_id: packet.issue_id.clone(),
            role: packet.role,
            route: route.clone(),
            base_sha: resolved_sha.to_string(),
            worktree_path,
            status,
            violating_paths: audit.violating_paths,
            changed_paths: audit.changed_paths,
            evidence,
            main_checkout_unchanged: false,
            elapsed: Duration::ZERO,
        })
    }
}
