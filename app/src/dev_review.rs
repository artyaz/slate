//! Independent review gate before accepting worker output (SLA-56).
//!
//! The worker that produced a diff never reviews it. [`evaluate_review`]
//! checks a [`ReviewRequest`] in a reviewer context that is verified
//! distinct from the worker context, receives only the bounded review
//! inputs (the [`DevWorkPacket`], the changed-file list and patch
//! summary, CI results, skill-evaluation artifacts, and the prior
//! review-round count), and returns a typed [`ReviewOutcome`]:
//!
//! - Scope: every changed path — both sides of a rename, matching the
//!   `git diff --no-renames` semantics of `docs/specs/work-packet.md`
//!   WR-2/WR-3 — must lie inside `allowed_paths`. Traversal (`..`),
//!   absolute, drive-prefixed, backslash, and otherwise unnormalized
//!   paths are findings, never silently normalized into scope.
//! - Skills: a diff touching `skills/<name>/...`, or a skill-authoring
//!   packet (`DevRole::SkillAuthor`), needs a passing evaluation
//!   artifact for every touched skill root, evaluated at the reviewed
//!   head. A skill-authoring packet touching no `skills/...` path must
//!   instead bind its passing evaluation to a `skills/<root>` scope
//!   declared in `allowed_paths`, failing closed when none is declared.
//!   The artifact's `skill_id` must name the package at its
//!   `package_path` (normalized against the `skills/<name>` directory
//!   or a canonical sub-skill manifest such as
//!   `skills/writers-room/narrative-pitch/skill.json`), so one
//!   skill's evaluation cannot be relabeled to approve a different
//!   skill. Artifacts convert from `slate-agents` evaluation evidence
//!   via [`SkillEvaluationArtifact::from_comparison_report`].
//! - CI: supplied CI results must be for the reviewed head and pass;
//!   missing, skipped, pending, cancelled, failed, or stale-head
//!   results block approval.
//!
//! Findings become structured [`RevisionDirective`]s. A revision round
//! that would exceed [`ReviewPolicy::max_revision_rounds`] ends in
//! [`ReviewVerdict::StoppedAtCap`] (escalation) instead of another
//! revision request, so review loops are bounded.
//!
//! Crucially, a passing review yields only
//! [`ReviewVerdict::ApprovedPendingIntegration`]. Completing work
//! additionally requires explicit [`IntegrationEvidence`] naming the
//! reviewed head, the integration commit on the target branch, and a
//! verification reference; completing without it fails with a typed
//! [`ReviewError`]. [`ReviewSession`] carries this lifecycle for the
//! SLA-62 end-to-end rehearsal; [`evaluate_review`] is the pure,
//! stateless core both share.

#![forbid(unsafe_code)]

use std::collections::BTreeSet;

use slate_agents::{EvaluationVerdict, SkillComparisonReport};

use crate::dev_worktree::{DevModelRoute, DevRole, DevWorkPacket};

/// Maximum patch-summary bytes accepted in one review request.
pub const MAX_PATCH_SUMMARY_BYTES: usize = 2 * 1024 * 1024;
/// Maximum changed files accepted in one review request.
pub const MAX_CHANGED_FILES: usize = 4096;
/// Maximum CI results accepted in one review request.
pub const MAX_CI_RESULTS: usize = 256;
/// Maximum skill-evaluation artifacts accepted in one review request.
pub const MAX_SKILL_EVALUATIONS: usize = 256;
/// Maximum bytes of one repo-relative path in a review request.
pub const MAX_PATH_BYTES: usize = 4096;

/// Typed failures of the review gate. Scope, skill, and CI findings
/// are not errors: they return as directives on a
/// [`ReviewVerdict::RevisionRequired`] outcome. Errors cover malformed
/// or unbounded inputs, a non-independent reviewer context, and
/// completion attempts without the required integration evidence.
#[derive(Debug)]
pub enum ReviewError {
    InvalidInput { reason: String },
    InvalidPacket { reason: String },
    InvalidPolicy { reason: String },
    SelfReview { reason: String },
    ContextNotIsolated { reason: String },
    OversizedInput { reason: String },
    MissingIntegrationEvidence { reason: String },
    IntegrationHeadMismatch { expected: String, actual: String },
    NotApprovedPendingIntegration { reason: String },
    AlreadyComplete { reason: String },
    StoppedAtCap { reason: String },
}

impl std::fmt::Display for ReviewError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidInput { reason } => write!(f, "invalid review input: {reason}"),
            Self::InvalidPacket { reason } => write!(f, "invalid work packet: {reason}"),
            Self::InvalidPolicy { reason } => write!(f, "invalid review policy: {reason}"),
            Self::SelfReview { reason } => write!(f, "self-review rejected: {reason}"),
            Self::ContextNotIsolated { reason } => {
                write!(f, "reviewer context is not isolated: {reason}")
            }
            Self::OversizedInput { reason } => write!(f, "oversized review input: {reason}"),
            Self::MissingIntegrationEvidence { reason } => {
                write!(f, "missing integration evidence: {reason}")
            }
            Self::IntegrationHeadMismatch { expected, actual } => write!(
                f,
                "integration evidence reviewed head {actual} does not match approved head {expected}"
            ),
            Self::NotApprovedPendingIntegration { reason } => {
                write!(f, "work is not approved pending integration: {reason}")
            }
            Self::AlreadyComplete { reason } => write!(f, "work already complete: {reason}"),
            Self::StoppedAtCap { reason } => write!(f, "review stopped at cap: {reason}"),
        }
    }
}
impl std::error::Error for ReviewError {}

/// Result type for review-gate operations.
pub type ReviewResult<T> = Result<T, ReviewError>;

fn invalid(reason: impl std::fmt::Display) -> ReviewError {
    ReviewError::InvalidInput {
        reason: reason.to_string(),
    }
}

fn identity_ok(value: &str) -> bool {
    !value.is_empty()
        && value == value.trim()
        && !value.contains('/')
        && !value.contains('\\')
        && !value.contains("..")
        && value != "."
        && !value.chars().any(|c| c.is_control() || c.is_whitespace())
}

fn path_safe_id_ok(value: &str) -> bool {
    identity_ok(value)
}

fn single_line_ok(value: &str) -> bool {
    !value.is_empty()
        && value == value.trim()
        && !value.contains('\0')
        && !value.contains('\u{2028}')
        && !value.contains('\u{2029}')
        && !value.chars().any(|c| c.is_control())
}

fn branch_ok(value: &str) -> bool {
    !value.is_empty()
        && value == value.trim()
        && !value.contains("..")
        && !value.contains('\0')
        && !value.contains('\u{2028}')
        && !value.contains('\u{2029}')
        && !value.chars().any(|c| c.is_control() || c.is_whitespace())
}

fn is_sha40(value: &str) -> bool {
    value.len() == 40 && value.chars().all(|c| c.is_ascii_hexdigit())
}

fn normalize_sha40(field: &str, value: &str) -> ReviewResult<String> {
    if !is_sha40(value) {
        return Err(invalid(format!(
            "{field} must be a full 40-hex SHA, got {value:?}"
        )));
    }
    Ok(value.to_ascii_lowercase())
}

fn normalized_sha(value: &str) -> Option<String> {
    if is_sha40(value) {
        Some(value.to_ascii_lowercase())
    } else {
        None
    }
}

fn is_content_hash(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Validate one repo-relative changed path, returning it unchanged.
/// Any traversal, absolute, drive-prefixed, backslash, empty-segment,
/// or dot-segment form is rejected rather than normalized into scope.
fn validate_repo_path(raw: &str) -> Result<String, String> {
    if raw.is_empty() {
        return Err("path must not be empty".to_string());
    }
    if raw.len() > MAX_PATH_BYTES {
        return Err(format!("path exceeds {MAX_PATH_BYTES} bytes"));
    }
    if raw.starts_with('/') {
        return Err("path must be relative, not absolute".to_string());
    }
    if raw.contains('\\') {
        return Err("path must use forward slashes only".to_string());
    }
    if raw.contains('\0') || raw.contains('\u{2028}') || raw.contains('\u{2029}') {
        return Err("path contains a forbidden separator".to_string());
    }
    if raw.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("path must be single-line text without whitespace".to_string());
    }
    let bytes = raw.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Err("path must not carry a drive prefix".to_string());
    }
    if raw.ends_with('/') {
        return Err("changed path must name a file, not a directory".to_string());
    }
    for segment in raw.split('/') {
        if segment.is_empty() {
            return Err("path contains an empty segment".to_string());
        }
        if segment == "." || segment == ".." {
            return Err("path contains a dot segment".to_string());
        }
    }
    Ok(raw.to_string())
}

/// Like [`validate_repo_path`] but a directory path (trailing slash)
/// is accepted and stripped; used for skill package paths.
fn validate_repo_dir_or_file(raw: &str) -> Result<String, String> {
    if raw.len() > MAX_PATH_BYTES {
        return Err(format!("path exceeds {MAX_PATH_BYTES} bytes"));
    }
    let stripped = raw.trim_end_matches('/');
    if stripped.is_empty() {
        return Err("path must not be empty".to_string());
    }
    validate_repo_path(stripped)
}

#[derive(Clone, Debug)]
struct AllowedPattern {
    segments: Vec<String>,
    is_glob: bool,
    is_directory: bool,
}

/// Normalize one `allowed_paths` entry for review, preserving the
/// `docs/specs/work-packet.md` path semantics for literal entries: a
/// trailing `/` names a directory and permits descendants, while any
/// other literal entry names one exact file and requires exact path
/// equality. Entries containing `*`/`?` are segment globs (`*`
/// matches one segment, `**` matches any number of segments),
/// accepted here as a reviewed superset of the dispatcher's
/// literal-only contract and matched by the glob rules.
fn normalize_allowed_pattern(raw: &str) -> Result<AllowedPattern, String> {
    if raw.is_empty() {
        return Err("allowed path must not be empty".to_string());
    }
    if raw.len() > MAX_PATH_BYTES {
        return Err(format!("allowed path exceeds {MAX_PATH_BYTES} bytes"));
    }
    if raw.starts_with('/') {
        return Err("allowed path must be relative, not absolute".to_string());
    }
    if raw.contains('\\') {
        return Err("allowed path must use forward slashes only".to_string());
    }
    if raw.contains('\0') || raw.contains('\u{2028}') || raw.contains('\u{2029}') {
        return Err("allowed path contains a forbidden separator".to_string());
    }
    if raw.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("allowed path must be single-line text without whitespace".to_string());
    }
    let bytes = raw.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Err("allowed path must not carry a drive prefix".to_string());
    }
    let is_directory = raw.ends_with('/');
    let normalized = raw.trim_end_matches('/');
    if normalized.is_empty() {
        return Err("allowed path must not be empty".to_string());
    }
    let mut segments = Vec::new();
    let mut is_glob = false;
    for segment in normalized.split('/') {
        if segment.is_empty() {
            return Err("allowed path contains an empty segment".to_string());
        }
        if segment == "." || segment == ".." {
            return Err("allowed path contains a dot segment".to_string());
        }
        if segment.contains('*') || segment.contains('?') {
            is_glob = true;
        }
        segments.push(segment.to_string());
    }
    Ok(AllowedPattern {
        segments,
        is_glob,
        is_directory,
    })
}

fn wildcard_segment_match(pattern: &[char], text: &[char]) -> bool {
    let (mut p, mut t) = (0usize, 0usize);
    let (mut star, mut retry) = (usize::MAX, 0usize);
    while t < text.len() {
        if p < pattern.len() && (pattern[p] == '?' || pattern[p] == text[t]) {
            p += 1;
            t += 1;
        } else if p < pattern.len() && pattern[p] == '*' {
            star = p;
            retry = t;
            p += 1;
        } else if star != usize::MAX {
            p = star + 1;
            retry += 1;
            t = retry;
        } else {
            return false;
        }
    }
    while p < pattern.len() && pattern[p] == '*' {
        p += 1;
    }
    p == pattern.len()
}

fn glob_matches(pattern: &[String], path: &[String]) -> bool {
    let pat_len = pattern.len();
    let path_len = path.len();
    let pat_chars: Vec<Vec<char>> = pattern.iter().map(|s| s.chars().collect()).collect();
    let path_chars: Vec<Vec<char>> = path.iter().map(|s| s.chars().collect()).collect();
    let mut segment_ok = vec![vec![false; path_len]; pat_len];
    for (i, segment) in pattern.iter().enumerate() {
        if segment == "**" {
            continue;
        }
        for (j, text) in path_chars.iter().enumerate() {
            segment_ok[i][j] = wildcard_segment_match(&pat_chars[i], text);
        }
    }
    let mut dp_next = vec![false; path_len + 1];
    dp_next[path_len] = true;
    for i in (0..pat_len).rev() {
        let mut dp_cur = vec![false; path_len + 1];
        if pattern[i] == "**" {
            let mut reachable = dp_next[path_len];
            dp_cur[path_len] = reachable;
            for j in (0..path_len).rev() {
                reachable = dp_next[j] || reachable;
                dp_cur[j] = reachable;
            }
        } else {
            for j in 0..path_len {
                dp_cur[j] = segment_ok[i][j] && dp_next[j + 1];
            }
        }
        dp_next = dp_cur;
    }
    dp_next[0]
}

fn path_matches_allowed(path: &str, patterns: &[AllowedPattern]) -> bool {
    let path_segments: Vec<String> = path.split('/').map(ToString::to_string).collect();
    patterns.iter().any(|pattern| {
        if pattern.is_glob {
            glob_matches(&pattern.segments, &path_segments)
        } else if pattern.is_directory {
            // Directory entries (trailing `/`) permit descendants
            // under that directory.
            pattern.segments.len() <= path_segments.len()
                && pattern
                    .segments
                    .iter()
                    .zip(&path_segments)
                    .all(|(a, b)| a == b)
        } else {
            // Exact-file entries require exact path equality; they
            // must not expand to descendants (e.g. `app/config.toml`
            // must not match `app/config.toml/extra`).
            pattern.segments == path_segments
        }
    })
}

fn skill_root_for_path(path: &str) -> Option<String> {
    let mut segments = path.split('/');
    if segments.next()? != "skills" {
        return None;
    }
    match segments.next() {
        Some(name) if !name.is_empty() => Some(format!("skills/{name}")),
        _ => None,
    }
}

/// Subdirectories of a skill package that are not themselves skills.
const NON_SKILL_PACKAGE_SUBDIRS: &[&str] = &["evaluations", "examples", "fixtures"];

fn canonical_skill_token(value: &str) -> String {
    value.to_ascii_lowercase().replace(['_', '.'], "-")
}

/// Normalize a skill id for binding against a package path: drop any
/// vendor prefix before the first dot (`slate.creative-director`
/// becomes `creative-director`) and any leading path components.
fn normalized_skill_id(skill_id: &str) -> String {
    let last = skill_id.trim().rsplit('/').next().unwrap_or("");
    let without_vendor = match last.split_once('.') {
        Some((_, rest)) if !rest.is_empty() => rest,
        _ => last,
    };
    canonical_skill_token(without_vendor)
}

/// Directory segments under `skills/` for a normalized package path,
/// dropping a trailing file segment (`skill.json`, `SKILL.md`, ...).
fn package_dir_segments(normalized_package_path: &str) -> Vec<String> {
    let mut segments: Vec<String> = normalized_package_path
        .split('/')
        .skip(1)
        .map(ToString::to_string)
        .collect();
    if matches!(segments.last(), Some(last) if last.contains('.')) {
        segments.pop();
    }
    segments
}

/// Canonical skill id for a nested sub-skill whose package id differs
/// from its directory name, from the repo's own `skill.json` files
/// (`skills/writers-room/narrative-pitch/skill.json` declares
/// `slate.writer-narrative`, and likewise for the visual and
/// experimental strategies).
fn canonical_subskill_alias(root: &str, subdir: &str) -> Option<&'static str> {
    match (root, subdir) {
        ("writers-room", "narrative-pitch") => Some("writer-narrative"),
        ("writers-room", "visual-pitch") => Some("writer-visual"),
        ("writers-room", "experimental-pitch") => Some("writer-experimental"),
        _ => None,
    }
}

/// Whether `skill_id` names the skill package at
/// `normalized_package_path`. The normalized id must match the
/// `skills/<root>` directory (or, for `skills/<pkg>/<subskill>/...`,
/// the sub-skill directory, the joined `<pkg>-<subskill>` path, or
/// the canonical id declared by that sub-skill's manifest) rather
/// than an unrelated skill name, so an evaluation for one skill
/// cannot be relabeled to approve a different skill.
fn skill_id_matches_package_path(skill_id: &str, normalized_package_path: &str) -> bool {
    let id = normalized_skill_id(skill_id);
    if id.is_empty() {
        return false;
    }
    let dirs = package_dir_segments(normalized_package_path);
    let Some(root) = dirs.first() else {
        return false;
    };
    let root = canonical_skill_token(root);
    if root.is_empty() {
        return false;
    }
    let mut expected: BTreeSet<String> = BTreeSet::new();
    expected.insert(root.clone());
    if dirs.len() >= 2 && !NON_SKILL_PACKAGE_SUBDIRS.contains(&dirs[1].as_str()) {
        let subdir = canonical_skill_token(&dirs[1]);
        expected.insert(subdir.clone());
        expected.insert(format!("{root}-{subdir}"));
        if let Some(alias) = canonical_subskill_alias(&root, &subdir) {
            expected.insert(alias.to_string());
        }
    }
    expected.contains(&id)
}

/// Binding key of a normalized skill path: `<root>`, or
/// `<root>/<subskill>` when the path lies under a specific nested
/// skill package (`skills/writers-room/narrative-pitch/...`).
fn skill_package_key(normalized_path: &str) -> Option<String> {
    let dirs = package_dir_segments(normalized_path);
    let root = dirs.first()?;
    if root.is_empty() {
        return None;
    }
    if dirs.len() >= 2 && !NON_SKILL_PACKAGE_SUBDIRS.contains(&dirs[1].as_str()) {
        Some(format!("{root}/{}", dirs[1]))
    } else {
        Some(root.clone())
    }
}

/// Whether an artifact covering one sub-skill of a multi-skill
/// package also covers `touched_path`. An artifact bound to a
/// specific sub-skill covers only that sub-skill; an artifact bound
/// to the package root covers every touched path under that root.
fn artifact_covers_touched_path(artifact: &SkillEvaluationArtifact, touched_path: &str) -> bool {
    let Ok(package) = validate_repo_dir_or_file(&artifact.package_path) else {
        return false;
    };
    let (Some(artifact_key), Some(touched_key)) =
        (skill_package_key(&package), skill_package_key(touched_path))
    else {
        return false;
    };
    if artifact_key == touched_key {
        return true;
    }
    let touched_root = touched_key.split('/').next().unwrap_or("");
    artifact_key == touched_root
}

/// Allowed `skills/<root>` roots declared by an `allowed_paths` list,
/// plus whether a generic `skills/` (or `skills/*` / `skills/**`)
/// scope is declared. A literal root is declared by a directory entry
/// at the root (`skills/<root>/`) or by any entry naming a path under
/// the root (`skills/<root>/skill.json`); a bare exact-file entry at
/// `skills/<root>` declares no root scope. Globbed root names are not
/// enumerated here and are handled by glob matching in
/// [`artifact_matches_allowed_skill_scope`].
fn allowed_skill_scope(patterns: &[AllowedPattern]) -> (BTreeSet<String>, bool) {
    let mut roots: BTreeSet<String> = BTreeSet::new();
    let mut generic_skills_scope = false;
    for pattern in patterns {
        if pattern.segments.first().map(String::as_str) != Some("skills") {
            continue;
        }
        match pattern.segments.get(1) {
            None => {
                if pattern.is_directory {
                    generic_skills_scope = true;
                }
            }
            Some(second) => {
                if second == "*" || second == "**" {
                    generic_skills_scope = true;
                } else if !second.contains('*')
                    && !second.contains('?')
                    && (pattern.is_directory || pattern.segments.len() > 2)
                {
                    roots.insert(format!("skills/{second}"));
                }
            }
        }
    }
    (roots, generic_skills_scope)
}

/// Whether an evaluation artifact binds to the `skills/` scope
/// declared in the packet: its `skills/<root>` (from its bound
/// `package_path`) is an allowed root, a generic `skills/` scope is
/// declared, or a glob allowed pattern matches its root or package
/// path. An artifact for an unrelated skill, or any artifact when the
/// packet declares no `skills/` scope at all, does not bind.
fn artifact_matches_allowed_skill_scope(
    artifact: &SkillEvaluationArtifact,
    patterns: &[AllowedPattern],
    allowed_roots: &BTreeSet<String>,
    generic_skills_scope: bool,
) -> bool {
    let Some(root) = artifact.skill_root() else {
        return false;
    };
    if generic_skills_scope || allowed_roots.contains(&root) {
        return true;
    }
    let root_segments: Vec<String> = root.split('/').map(ToString::to_string).collect();
    let package_segments: Option<Vec<String>> = validate_repo_dir_or_file(&artifact.package_path)
        .ok()
        .map(|package| package.split('/').map(ToString::to_string).collect());
    patterns
        .iter()
        .filter(|pattern| pattern.is_glob)
        .any(|pattern| {
            glob_matches(&pattern.segments, &root_segments)
                || package_segments
                    .as_ref()
                    .is_some_and(|segments| glob_matches(&pattern.segments, segments))
        })
}

/// The implementing worker's identity, session, and exact model route.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkerContext {
    pub worker_id: String,
    pub session_id: String,
    pub route: DevModelRoute,
}

impl WorkerContext {
    pub fn new(
        worker_id: impl Into<String>,
        session_id: impl Into<String>,
        route: DevModelRoute,
    ) -> Self {
        Self {
            worker_id: worker_id.into(),
            session_id: session_id.into(),
            route,
        }
    }

    pub fn validate(&self) -> ReviewResult<()> {
        if !identity_ok(&self.worker_id) {
            return Err(invalid("worker_id must be a single-line identifier"));
        }
        if !identity_ok(&self.session_id) {
            return Err(invalid(
                "worker session_id must be a single-line identifier",
            ));
        }
        self.route
            .validate()
            .map_err(|e| invalid(format!("worker route is invalid: {e}")))
    }
}

/// How reviewer independence from the author is established, mirroring
/// `docs/architecture/dev-model-routes.md` section 6.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReviewIndependence {
    /// The reviewer route (provider instance or model) must differ
    /// from the author route.
    DistinctRoute,
    /// The review runs as a recorded independent step: a fresh session
    /// with no author-context carryover, even on the same route.
    IndependentStep {
        fresh_session: bool,
        no_author_context_carryover: bool,
    },
}

/// The reviewer's identity, session, and route. A reviewer context
/// that shares mutable state with the worker is never isolated.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviewerContext {
    pub reviewer_id: String,
    pub session_id: String,
    pub route: DevModelRoute,
    pub independence: ReviewIndependence,
    pub shared_mutable_state_with_worker: bool,
}

impl ReviewerContext {
    /// A reviewer on a route that must differ from the author route.
    pub fn distinct_route(
        reviewer_id: impl Into<String>,
        session_id: impl Into<String>,
        route: DevModelRoute,
    ) -> Self {
        Self {
            reviewer_id: reviewer_id.into(),
            session_id: session_id.into(),
            route,
            independence: ReviewIndependence::DistinctRoute,
            shared_mutable_state_with_worker: false,
        }
    }

    /// A reviewer running as an independent step (fresh session, no
    /// author-context carryover). Both safeguards default to `true`;
    /// flipping either off is rejected by [`Self::validate`].
    pub fn independent_step(
        reviewer_id: impl Into<String>,
        session_id: impl Into<String>,
        route: DevModelRoute,
    ) -> Self {
        Self {
            reviewer_id: reviewer_id.into(),
            session_id: session_id.into(),
            route,
            independence: ReviewIndependence::IndependentStep {
                fresh_session: true,
                no_author_context_carryover: true,
            },
            shared_mutable_state_with_worker: false,
        }
    }

    pub fn validate(&self) -> ReviewResult<()> {
        if !identity_ok(&self.reviewer_id) {
            return Err(invalid("reviewer_id must be a single-line identifier"));
        }
        if !identity_ok(&self.session_id) {
            return Err(invalid(
                "reviewer session_id must be a single-line identifier",
            ));
        }
        self.route
            .validate()
            .map_err(|e| invalid(format!("reviewer route is invalid: {e}")))?;
        if let ReviewIndependence::IndependentStep {
            fresh_session,
            no_author_context_carryover,
        } = self.independence
        {
            if !fresh_session || !no_author_context_carryover {
                return Err(ReviewError::ContextNotIsolated {
                    reason: "independent-step review requires fresh_session and \
                             no_author_context_carryover"
                        .to_string(),
                });
            }
        }
        Ok(())
    }
}

/// Verify the reviewer is independent of the worker: different
/// identity, different session, no shared mutable state, and the
/// declared independence mode actually holds against the routes.
pub fn ensure_reviewer_independence(
    worker: &WorkerContext,
    reviewer: &ReviewerContext,
) -> ReviewResult<()> {
    worker.validate()?;
    reviewer.validate()?;
    if reviewer.reviewer_id == worker.worker_id {
        return Err(ReviewError::SelfReview {
            reason: format!(
                "reviewer_id {:?} is the worker identity {:?}; the author may not review \
                 their own work",
                reviewer.reviewer_id, worker.worker_id
            ),
        });
    }
    if reviewer.session_id == worker.session_id {
        return Err(ReviewError::SelfReview {
            reason: format!(
                "reviewer session_id {:?} is the worker session; a fresh reviewer session \
                 is required",
                reviewer.session_id
            ),
        });
    }
    if reviewer.shared_mutable_state_with_worker {
        return Err(ReviewError::ContextNotIsolated {
            reason: "reviewer shares mutable state with the worker".to_string(),
        });
    }
    if let ReviewIndependence::DistinctRoute = reviewer.independence {
        if reviewer.route.provider_instance_id == worker.route.provider_instance_id
            && reviewer.route.model_id == worker.route.model_id
        {
            return Err(ReviewError::ContextNotIsolated {
                reason: format!(
                    "distinct-route reviewer route {}/{} is identical to the author route; \
                     select a differing reviewer route or use independent-step",
                    reviewer.route.provider_instance_id, reviewer.route.model_id
                ),
            });
        }
    }
    Ok(())
}

/// Bounded review policy. `max_revision_rounds` caps how many
/// revision rounds may be requested; a further failing round stops
/// at the cap (escalation) instead of looping.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReviewPolicy {
    pub max_revision_rounds: u32,
    pub require_ci_pass: bool,
    pub require_skill_evaluation: bool,
}

impl Default for ReviewPolicy {
    fn default() -> Self {
        Self {
            max_revision_rounds: 3,
            require_ci_pass: true,
            require_skill_evaluation: true,
        }
    }
}

impl ReviewPolicy {
    pub fn new(max_revision_rounds: u32) -> ReviewResult<Self> {
        let policy = Self {
            max_revision_rounds,
            ..Self::default()
        };
        policy.validate()?;
        Ok(policy)
    }

    pub fn validate(&self) -> ReviewResult<()> {
        if self.max_revision_rounds == 0 {
            return Err(ReviewError::InvalidPolicy {
                reason: "max_revision_rounds must be at least 1".to_string(),
            });
        }
        Ok(())
    }
}

/// Kind of one changed file in the proposed diff.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChangedFileKind {
    Added,
    Modified,
    Deleted,
    Renamed,
    Copied,
}

/// One changed file. For renames and copies, `previous_path` is the
/// source path; review checks both sides, so a rename cannot smuggle
/// a path across the allowed-scope boundary.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChangedFile {
    pub path: String,
    pub previous_path: Option<String>,
    pub kind: ChangedFileKind,
}

impl ChangedFile {
    pub fn new(path: impl Into<String>, kind: ChangedFileKind) -> Self {
        Self {
            path: path.into(),
            previous_path: None,
            kind,
        }
    }

    pub fn modified(path: impl Into<String>) -> Self {
        Self::new(path, ChangedFileKind::Modified)
    }

    pub fn added(path: impl Into<String>) -> Self {
        Self::new(path, ChangedFileKind::Added)
    }

    pub fn deleted(path: impl Into<String>) -> Self {
        Self::new(path, ChangedFileKind::Deleted)
    }

    pub fn renamed(previous_path: impl Into<String>, path: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            previous_path: Some(previous_path.into()),
            kind: ChangedFileKind::Renamed,
        }
    }
}

/// Outcome of one required (offline) CI check run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CiStatus {
    Passed,
    Failed,
    Skipped,
    Pending,
    Cancelled,
}

impl CiStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Passed => "passed",
            Self::Failed => "failed",
            Self::Skipped => "skipped",
            Self::Pending => "pending",
            Self::Cancelled => "cancelled",
        }
    }
}

/// One CI result claimed for the reviewed head. `head_sha` must match
/// the reviewed head exactly (case-insensitively, as a full SHA).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CiResult {
    pub head_sha: String,
    pub status: CiStatus,
    pub command: String,
    pub artifact_ref: Option<String>,
}

impl CiResult {
    pub fn new(head_sha: impl Into<String>, status: CiStatus, command: impl Into<String>) -> Self {
        Self {
            head_sha: head_sha.into(),
            status,
            command: command.into(),
            artifact_ref: None,
        }
    }

    pub fn passed(head_sha: impl Into<String>, command: impl Into<String>) -> Self {
        Self::new(head_sha, CiStatus::Passed, command)
    }

    pub fn failed(head_sha: impl Into<String>, command: impl Into<String>) -> Self {
        Self::new(head_sha, CiStatus::Failed, command)
    }

    pub fn skipped(head_sha: impl Into<String>, command: impl Into<String>) -> Self {
        Self::new(head_sha, CiStatus::Skipped, command)
    }
}

/// Passing state of one skill-evaluation artifact.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SkillEvaluationStatus {
    Passed,
    Promoted,
    Failed,
    Inconclusive,
}

impl SkillEvaluationStatus {
    pub fn is_passing(self) -> bool {
        matches!(self, Self::Passed | Self::Promoted)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Passed => "passed",
            Self::Promoted => "promoted",
            Self::Failed => "failed",
            Self::Inconclusive => "inconclusive",
        }
    }
}

/// Evaluation evidence for one changed skill package. The artifact
/// must reference the touched skill by its `skills/<name>/...`
/// package path, be evaluated at the reviewed head, and (when
/// passing) have compared at least one held-out example.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillEvaluationArtifact {
    pub skill_id: String,
    pub package_path: String,
    pub head_sha: String,
    pub status: SkillEvaluationStatus,
    pub artifact_ref: String,
    pub content_hash: Option<String>,
    pub examples_compared: usize,
}

impl SkillEvaluationArtifact {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        skill_id: impl Into<String>,
        package_path: impl Into<String>,
        head_sha: impl Into<String>,
        status: SkillEvaluationStatus,
        artifact_ref: impl Into<String>,
        examples_compared: usize,
    ) -> Self {
        Self {
            skill_id: skill_id.into(),
            package_path: package_path.into(),
            head_sha: head_sha.into(),
            status,
            artifact_ref: artifact_ref.into(),
            content_hash: None,
            examples_compared,
        }
    }

    pub fn passed(
        skill_id: impl Into<String>,
        package_path: impl Into<String>,
        head_sha: impl Into<String>,
        artifact_ref: impl Into<String>,
        examples_compared: usize,
    ) -> Self {
        Self::new(
            skill_id,
            package_path,
            head_sha,
            SkillEvaluationStatus::Passed,
            artifact_ref,
            examples_compared,
        )
    }

    pub fn failed(
        skill_id: impl Into<String>,
        package_path: impl Into<String>,
        head_sha: impl Into<String>,
        artifact_ref: impl Into<String>,
        examples_compared: usize,
    ) -> Self {
        Self::new(
            skill_id,
            package_path,
            head_sha,
            SkillEvaluationStatus::Failed,
            artifact_ref,
            examples_compared,
        )
    }

    pub fn inconclusive(
        skill_id: impl Into<String>,
        package_path: impl Into<String>,
        head_sha: impl Into<String>,
        artifact_ref: impl Into<String>,
        examples_compared: usize,
    ) -> Self {
        Self::new(
            skill_id,
            package_path,
            head_sha,
            SkillEvaluationStatus::Inconclusive,
            artifact_ref,
            examples_compared,
        )
    }

    /// Build an artifact from `slate-agents` promotion-gate evidence
    /// (SLA-85). A `Promoted` verdict whose pin differs from the
    /// report's candidate pin fails closed as `Failed`. A report
    /// whose `skill_id` (or candidate pin) does not name the skill
    /// package at `package_path` also fails closed as `Failed`, so
    /// an evaluation for one skill cannot be relabeled to approve a
    /// different skill's package.
    pub fn from_comparison_report(
        report: &SkillComparisonReport,
        verdict: &EvaluationVerdict,
        package_path: impl Into<String>,
        head_sha: impl Into<String>,
        artifact_ref: impl Into<String>,
    ) -> Self {
        let package_path: String = package_path.into();
        let binding_ok = validate_repo_dir_or_file(&package_path)
            .is_ok_and(|package| skill_id_matches_package_path(&report.skill_id, &package))
            && normalized_skill_id(&report.candidate_pin.skill_id)
                == normalized_skill_id(&report.skill_id)
            && !normalized_skill_id(&report.skill_id).is_empty();
        let status = if !binding_ok {
            SkillEvaluationStatus::Failed
        } else {
            match verdict {
                EvaluationVerdict::Promoted { promoted_pin, .. } => {
                    if *promoted_pin == report.candidate_pin {
                        SkillEvaluationStatus::Promoted
                    } else {
                        SkillEvaluationStatus::Failed
                    }
                }
                EvaluationVerdict::Rejected { .. } => SkillEvaluationStatus::Failed,
                EvaluationVerdict::Inconclusive { .. } => SkillEvaluationStatus::Inconclusive,
            }
        };
        Self {
            skill_id: report.skill_id.clone(),
            package_path,
            head_sha: head_sha.into(),
            status,
            artifact_ref: artifact_ref.into(),
            content_hash: Some(report.candidate_pin.content_hash.as_str().to_string()),
            examples_compared: report.candidate_metrics.examples_compared,
        }
    }

    /// The normalized `skills/<name>` root this artifact references,
    /// when its package path is a valid skill-package path.
    pub fn skill_root(&self) -> Option<String> {
        let normalized = validate_repo_dir_or_file(&self.package_path).ok()?;
        skill_root_for_path(&normalized)
    }

    pub fn validate(&self) -> ReviewResult<()> {
        if !identity_ok(&self.skill_id) {
            return Err(invalid("skill_id must be a single-line identifier"));
        }
        if self.package_path.len() > MAX_PATH_BYTES {
            return Err(ReviewError::OversizedInput {
                reason: format!(
                    "skill package_path is {} bytes, over the {MAX_PATH_BYTES} byte bound",
                    self.package_path.len()
                ),
            });
        }
        let package = validate_repo_dir_or_file(&self.package_path)
            .map_err(|r| invalid(format!("skill package_path is invalid: {r}")))?;
        if skill_root_for_path(&package).is_none() {
            return Err(invalid(format!(
                "skill package_path {package:?} must lie under skills/<name>/"
            )));
        }
        if !skill_id_matches_package_path(&self.skill_id, &package) {
            return Err(invalid(format!(
                "skill_id {:?} does not match skill package_path {:?}: the normalized \
                 skill_id must name the skills/<name> package (or its canonical \
                 sub-skill) directory",
                self.skill_id, self.package_path
            )));
        }
        normalize_sha40("skill evaluation head_sha", &self.head_sha)?;
        if !single_line_ok(&self.artifact_ref) {
            return Err(invalid(
                "skill evaluation artifact_ref must be non-empty single-line text",
            ));
        }
        if let Some(hash) = &self.content_hash {
            if !is_content_hash(hash) {
                return Err(invalid(format!(
                    "skill evaluation content_hash {hash:?} must be 64 lowercase hex characters"
                )));
            }
        }
        if self.status.is_passing() && self.examples_compared == 0 {
            return Err(invalid(
                "a passing skill evaluation must compare at least one example",
            ));
        }
        Ok(())
    }
}

fn artifact_failure_reasons(artifact: &SkillEvaluationArtifact, head_sha: &str) -> Vec<String> {
    let mut reasons = Vec::new();
    if !artifact.status.is_passing() {
        reasons.push(format!(
            "evaluation status is {} (not passing)",
            artifact.status.as_str()
        ));
    }
    match normalized_sha(&artifact.head_sha) {
        Some(sha) if sha == head_sha => {}
        Some(sha) => reasons.push(format!(
            "evaluation was run at head {sha}, not reviewed head {head_sha} (stale)"
        )),
        None => reasons.push(format!(
            "evaluation head_sha {:?} is not a full 40-hex SHA",
            artifact.head_sha
        )),
    }
    if artifact.examples_compared == 0 {
        reasons.push("evaluation compared 0 examples".to_string());
    }
    if !single_line_ok(&artifact.artifact_ref) {
        reasons.push("evaluation artifact_ref is empty or malformed".to_string());
    }
    if artifact
        .content_hash
        .as_deref()
        .is_some_and(|h| !is_content_hash(h))
    {
        reasons.push("evaluation content_hash is malformed".to_string());
    }
    if !identity_ok(&artifact.skill_id) {
        reasons.push("evaluation skill_id is empty or not a single-line identifier".to_string());
    } else {
        let binding_ok = validate_repo_dir_or_file(&artifact.package_path)
            .is_ok_and(|package| skill_id_matches_package_path(&artifact.skill_id, &package));
        if !binding_ok {
            reasons.push(format!(
                "evaluation skill_id {:?} does not match skill package path {:?}",
                artifact.skill_id, artifact.package_path
            ));
        }
    }
    reasons
}

fn artifact_is_passing(artifact: &SkillEvaluationArtifact, head_sha: &str) -> bool {
    artifact.skill_root().is_some() && artifact_failure_reasons(artifact, head_sha).is_empty()
}

/// Category of one actionable revision directive.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum RevisionCategory {
    OutOfScopePath,
    InvalidPath,
    InvalidChange,
    MissingPatchSummary,
    EmptyDiff,
    MissingSkillEvaluation,
    FailedSkillEvaluation,
    StaleSkillEvaluation,
    SkillEvaluationMismatch,
    CiFailed,
    CiMissingOrSkipped,
    CiHeadMismatch,
}

impl RevisionCategory {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OutOfScopePath => "out_of_scope_path",
            Self::InvalidPath => "invalid_path",
            Self::InvalidChange => "invalid_change",
            Self::MissingPatchSummary => "missing_patch_summary",
            Self::EmptyDiff => "empty_diff",
            Self::MissingSkillEvaluation => "missing_skill_evaluation",
            Self::FailedSkillEvaluation => "failed_skill_evaluation",
            Self::StaleSkillEvaluation => "stale_skill_evaluation",
            Self::SkillEvaluationMismatch => "skill_evaluation_mismatch",
            Self::CiFailed => "ci_failed",
            Self::CiMissingOrSkipped => "ci_missing_or_skipped",
            Self::CiHeadMismatch => "ci_head_mismatch",
        }
    }
}

/// One concrete fix the worker must make before resubmission.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RevisionDirective {
    pub category: RevisionCategory,
    pub target: String,
    pub rationale: String,
    pub action: String,
}

impl RevisionDirective {
    pub fn new(
        category: RevisionCategory,
        target: impl Into<String>,
        rationale: impl Into<String>,
        action: impl Into<String>,
    ) -> ReviewResult<Self> {
        let directive = Self {
            category,
            target: target.into(),
            rationale: rationale.into(),
            action: action.into(),
        };
        for (field, value) in [
            ("target", &directive.target),
            ("rationale", &directive.rationale),
            ("action", &directive.action),
        ] {
            if value.trim().is_empty() {
                return Err(invalid(format!(
                    "revision directive {field} must not be empty"
                )));
            }
        }
        Ok(directive)
    }
}

fn directive(
    category: RevisionCategory,
    target: impl Into<String>,
    rationale: impl Into<String>,
    action: impl Into<String>,
) -> RevisionDirective {
    RevisionDirective {
        category,
        target: target.into(),
        rationale: rationale.into(),
        action: action.into(),
    }
}

/// Final verdict of one review round. `RevisionRequired` rejects the
/// current head as-is; resubmission with the directives addressed is
/// a new round. Approval is only ever pending integration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReviewVerdict {
    ApprovedPendingIntegration,
    RevisionRequired,
    StoppedAtCap,
}

impl ReviewVerdict {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ApprovedPendingIntegration => "approved_pending_integration",
            Self::RevisionRequired => "revision_required",
            Self::StoppedAtCap => "stopped_at_cap",
        }
    }

    pub fn is_approved_pending_integration(self) -> bool {
        matches!(self, Self::ApprovedPendingIntegration)
    }

    pub fn is_stopped_at_cap(self) -> bool {
        matches!(self, Self::StoppedAtCap)
    }
}

/// Outcome of one review round, with every finding as a directive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviewOutcome {
    pub verdict: ReviewVerdict,
    pub packet_id: String,
    pub issue_id: String,
    pub head_sha: String,
    pub branch: String,
    pub round: u32,
    pub prior_review_rounds: u32,
    pub max_revision_rounds: u32,
    pub directives: Vec<RevisionDirective>,
    pub violating_paths: Vec<String>,
    pub checked_paths: Vec<String>,
    pub touched_skill_roots: Vec<String>,
}

impl ReviewOutcome {
    pub fn is_approved_pending_integration(&self) -> bool {
        self.verdict.is_approved_pending_integration()
    }

    pub fn is_revision_required(&self) -> bool {
        matches!(self.verdict, ReviewVerdict::RevisionRequired)
    }

    pub fn is_stopped_at_cap(&self) -> bool {
        self.verdict.is_stopped_at_cap()
    }

    /// Complete this approved work. `evidence` is required: a passing
    /// review alone never completes an unintegrated change.
    pub fn complete_with_integration_evidence(
        &self,
        evidence: Option<&IntegrationEvidence>,
    ) -> ReviewResult<CompletedWork> {
        complete_approved_work(self, evidence)
    }

    /// Complete this approved work with the supplied evidence.
    pub fn complete(&self, evidence: &IntegrationEvidence) -> ReviewResult<CompletedWork> {
        complete_approved_work(self, Some(evidence))
    }
}

/// Explicit evidence that an approved head was integrated: the
/// reviewed head it came from, the commit that landed on the target
/// branch (merge or squash commit; a fast-forward integration commit
/// may equal the reviewed head), and a verification reference.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IntegrationEvidence {
    pub reviewed_head_sha: String,
    pub integration_commit_sha: String,
    pub target_branch: String,
    pub verification_ref: String,
    pub pr_ref: Option<String>,
}

impl IntegrationEvidence {
    pub fn validate(&self) -> ReviewResult<()> {
        normalize_sha40("integration reviewed_head_sha", &self.reviewed_head_sha)?;
        normalize_sha40(
            "integration integration_commit_sha",
            &self.integration_commit_sha,
        )?;
        if !branch_ok(&self.target_branch) {
            return Err(invalid(
                "integration target_branch must be non-empty single-line text",
            ));
        }
        if !single_line_ok(&self.verification_ref) {
            return Err(invalid(
                "integration verification_ref must be non-empty single-line text",
            ));
        }
        if let Some(pr_ref) = &self.pr_ref {
            if !single_line_ok(pr_ref) {
                return Err(invalid(
                    "integration pr_ref must be non-empty single-line text",
                ));
            }
        }
        Ok(())
    }
}

/// Verified completion record produced only from an approved outcome
/// plus matching integration evidence.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompletedWork {
    pub packet_id: String,
    pub issue_id: String,
    pub reviewed_head_sha: String,
    pub integration_commit_sha: String,
    pub target_branch: String,
    pub verification_ref: String,
    pub pr_ref: Option<String>,
}

impl CompletedWork {
    pub fn as_str(&self) -> &'static str {
        "complete"
    }

    pub fn is_complete(&self) -> bool {
        true
    }
}

/// The integration-evidence gate: only an
/// [`ReviewVerdict::ApprovedPendingIntegration`] outcome can complete,
/// and only with evidence whose reviewed head matches the approved
/// head. Anything else is a typed error; nothing here can be
/// satisfied by a passing review alone.
pub fn complete_approved_work(
    outcome: &ReviewOutcome,
    evidence: Option<&IntegrationEvidence>,
) -> ReviewResult<CompletedWork> {
    if !outcome.is_approved_pending_integration() {
        return Err(ReviewError::NotApprovedPendingIntegration {
            reason: format!(
                "verdict is {} for head {}; a passing independent review is required \
                 before integration evidence can complete the work",
                outcome.verdict.as_str(),
                outcome.head_sha
            ),
        });
    }
    let Some(evidence) = evidence else {
        return Err(ReviewError::MissingIntegrationEvidence {
            reason: format!(
                "head {} is approved pending integration but no integration evidence was \
                 supplied; a passing review alone does not complete work",
                outcome.head_sha
            ),
        });
    };
    evidence.validate()?;
    let reviewed = normalize_sha40("integration reviewed_head_sha", &evidence.reviewed_head_sha)?;
    if reviewed != outcome.head_sha {
        return Err(ReviewError::IntegrationHeadMismatch {
            expected: outcome.head_sha.clone(),
            actual: reviewed,
        });
    }
    let integration = normalize_sha40(
        "integration integration_commit_sha",
        &evidence.integration_commit_sha,
    )?;
    Ok(CompletedWork {
        packet_id: outcome.packet_id.clone(),
        issue_id: outcome.issue_id.clone(),
        reviewed_head_sha: outcome.head_sha.clone(),
        integration_commit_sha: integration,
        target_branch: evidence.target_branch.clone(),
        verification_ref: evidence.verification_ref.clone(),
        pr_ref: evidence.pr_ref.clone(),
    })
}

fn validate_packet_for_review(packet: &DevWorkPacket) -> ReviewResult<Vec<AllowedPattern>> {
    let err = |reason: String| ReviewError::InvalidPacket { reason };
    if !path_safe_id_ok(&packet.packet_id) {
        return Err(err("packet_id must be a path-safe identifier".to_string()));
    }
    if !path_safe_id_ok(&packet.issue_id) {
        return Err(err("issue_id must be a path-safe identifier".to_string()));
    }
    if !is_sha40(&packet.base_sha) {
        return Err(err(format!(
            "base_sha {:?} must be a full 40-hex SHA",
            packet.base_sha
        )));
    }
    if packet.allowed_paths.is_empty() {
        return Err(err("allowed_paths must not be empty".to_string()));
    }
    let mut patterns = Vec::with_capacity(packet.allowed_paths.len());
    for raw in &packet.allowed_paths {
        patterns.push(
            normalize_allowed_pattern(raw)
                .map_err(|r| err(format!("invalid allowed path {raw:?}: {r}")))?,
        );
    }
    for tool in &packet.denied_tools {
        if !identity_ok(tool) {
            return Err(err(format!(
                "denied_tools entry {tool:?} must be a single-line identifier"
            )));
        }
    }
    for cmd in &packet.verification_commands {
        if cmd.is_empty()
            || cmd.trim().is_empty()
            || cmd.contains('\0')
            || cmd.contains('\u{2028}')
            || cmd.contains('\u{2029}')
        {
            return Err(err(
                "verification_commands entry must be non-empty single-line text".to_string(),
            ));
        }
    }
    if packet.timeout.is_zero() {
        return Err(err("timeout must be greater than zero".to_string()));
    }
    if packet.max_log_bytes == 0 {
        return Err(err("max_log_bytes must be greater than zero".to_string()));
    }
    Ok(patterns)
}

/// The bounded inputs a reviewer may see: the packet, the proposed
/// diff (changed files plus patch summary), CI results, skill
/// evaluation artifacts, and the prior review-round count. No worker
/// scratch state is part of this value.
#[derive(Clone, Debug)]
pub struct ReviewRequest {
    pub packet: DevWorkPacket,
    pub worker: WorkerContext,
    pub reviewer: ReviewerContext,
    pub head_sha: String,
    pub branch: String,
    pub changed_files: Vec<ChangedFile>,
    pub patch_summary: String,
    pub ci_results: Vec<CiResult>,
    pub skill_evaluations: Vec<SkillEvaluationArtifact>,
    pub prior_review_rounds: u32,
}

struct PreparedRequest {
    head_sha: String,
    allowed: Vec<AllowedPattern>,
}

fn prepare_request(request: &ReviewRequest) -> ReviewResult<PreparedRequest> {
    let allowed = validate_packet_for_review(&request.packet)?;
    ensure_reviewer_independence(&request.worker, &request.reviewer)?;
    let head_sha = normalize_sha40("reviewed head_sha", &request.head_sha)?;
    if !branch_ok(&request.branch) {
        return Err(invalid("branch must be non-empty single-line text"));
    }
    if request.patch_summary.len() > MAX_PATCH_SUMMARY_BYTES {
        return Err(ReviewError::OversizedInput {
            reason: format!(
                "patch_summary is {} bytes, over the {MAX_PATCH_SUMMARY_BYTES} byte bound",
                request.patch_summary.len()
            ),
        });
    }
    if request.changed_files.len() > MAX_CHANGED_FILES {
        return Err(ReviewError::OversizedInput {
            reason: format!(
                "changed_files has {} entries, over the {MAX_CHANGED_FILES} bound",
                request.changed_files.len()
            ),
        });
    }
    if request.ci_results.len() > MAX_CI_RESULTS {
        return Err(ReviewError::OversizedInput {
            reason: format!(
                "ci_results has {} entries, over the {MAX_CI_RESULTS} bound",
                request.ci_results.len()
            ),
        });
    }
    if request.skill_evaluations.len() > MAX_SKILL_EVALUATIONS {
        return Err(ReviewError::OversizedInput {
            reason: format!(
                "skill_evaluations has {} entries, over the {MAX_SKILL_EVALUATIONS} bound",
                request.skill_evaluations.len()
            ),
        });
    }
    for artifact in &request.skill_evaluations {
        if artifact.package_path.len() > MAX_PATH_BYTES {
            return Err(ReviewError::OversizedInput {
                reason: format!(
                    "skill evaluation package_path is {} bytes, over the {MAX_PATH_BYTES} \
                     byte bound",
                    artifact.package_path.len()
                ),
            });
        }
    }
    Ok(PreparedRequest { head_sha, allowed })
}

impl ReviewRequest {
    /// Validate every bounded input, including packet shape, reviewer
    /// independence, head SHA, and the size bounds.
    pub fn validate(&self) -> ReviewResult<()> {
        prepare_request(self).map(|_| ())
    }
}

#[allow(clippy::too_many_arguments)]
fn check_one_path(
    raw: &str,
    rename_note: Option<&str>,
    allowed_patterns: &[AllowedPattern],
    allowed_display: &[String],
    directives: &mut Vec<RevisionDirective>,
    violating: &mut BTreeSet<String>,
    normalized: &mut Vec<String>,
) {
    let suffix = rename_note.map_or_else(String::new, |dest| {
        format!(" (rename/copy side of the change whose destination is {dest})")
    });
    match validate_repo_path(raw) {
        Err(reason) => directives.push(directive(
            RevisionCategory::InvalidPath,
            raw.to_string(),
            format!("path {raw:?} is not a normalized repo-relative path: {reason}{suffix}"),
            format!(
                "resubmit with {raw:?} replaced by a normalized repo-relative path \
                 (no traversal, absolute, drive, backslash, dot, or empty segments) \
                 inside the packet allowedPaths"
            ),
        )),
        Ok(path) => {
            normalized.push(path.clone());
            if !path_matches_allowed(&path, allowed_patterns) {
                violating.insert(path.clone());
                directives.push(directive(
                    RevisionCategory::OutOfScopePath,
                    path.clone(),
                    format!(
                        "changed path {path}{suffix} lies outside the packet allowedPaths [{}]",
                        allowed_display.join(", ")
                    ),
                    format!(
                        "revert or remove changes to {path} (both sides of any rename must \
                         stay in scope) and resubmit touching only allowed paths: {}",
                        allowed_display.join(", ")
                    ),
                ));
            }
        }
    }
}

/// Evaluate one review request. Pure and stateless: the same request
/// and policy always produce the same outcome. Malformed inputs,
/// a non-independent reviewer, and oversized inputs are typed
/// errors; scope/skill/CI findings are revision directives.
pub fn evaluate_review(
    policy: &ReviewPolicy,
    request: &ReviewRequest,
) -> ReviewResult<ReviewOutcome> {
    policy.validate()?;
    let prepared = prepare_request(request)?;
    let head_sha = prepared.head_sha;
    let allowed_display = request.packet.allowed_paths.clone();

    let mut directives: Vec<RevisionDirective> = Vec::new();
    let mut violating: BTreeSet<String> = BTreeSet::new();
    let mut normalized: Vec<String> = Vec::new();

    if request.changed_files.is_empty() {
        directives.push(directive(
            RevisionCategory::EmptyDiff,
            "diff",
            "the proposed diff changes no files".to_string(),
            format!(
                "submit a non-empty diff for head {head_sha} touching only allowed paths: {}",
                allowed_display.join(", ")
            ),
        ));
    }
    if request.patch_summary.trim().is_empty() {
        directives.push(directive(
            RevisionCategory::MissingPatchSummary,
            "patch-summary",
            "no patch summary was supplied with the diff".to_string(),
            "attach a bounded patch summary describing the proposed diff".to_string(),
        ));
    }

    for file in &request.changed_files {
        check_one_path(
            &file.path,
            None,
            &prepared.allowed,
            &allowed_display,
            &mut directives,
            &mut violating,
            &mut normalized,
        );
        if let Some(previous) = &file.previous_path {
            check_one_path(
                previous,
                Some(&file.path),
                &prepared.allowed,
                &allowed_display,
                &mut directives,
                &mut violating,
                &mut normalized,
            );
        }
        if matches!(
            file.kind,
            ChangedFileKind::Renamed | ChangedFileKind::Copied
        ) && file
            .previous_path
            .as_deref()
            .is_none_or(|p| p.trim().is_empty())
        {
            directives.push(directive(
                RevisionCategory::InvalidChange,
                file.path.clone(),
                format!(
                    "{:?} change of {} names no source path",
                    file.kind, file.path
                ),
                format!(
                    "resubmit {} with its source path, or record it as an added file",
                    file.path
                ),
            ));
        }
    }

    let touched_roots: BTreeSet<String> = normalized
        .iter()
        .filter_map(|p| skill_root_for_path(p))
        .collect();

    if policy.require_skill_evaluation
        && (!touched_roots.is_empty() || request.packet.role == DevRole::SkillAuthor)
    {
        if touched_roots.is_empty() {
            // A SkillAuthor packet that touches no `skills/...` path:
            // the authored skill can only be verified against the
            // `skills/<root>` scope declared in `allowed_paths`. An
            // unrelated passing evaluation must not approve it, and
            // when the packet declares no `skills/` scope at all the
            // packet fails closed.
            let (allowed_roots, generic_skills_scope) = allowed_skill_scope(&prepared.allowed);
            let declares_no_skills_scope = allowed_roots.is_empty()
                && !generic_skills_scope
                && !prepared.allowed.iter().any(|p| p.is_glob);
            let allowed_scope_phrase = if generic_skills_scope {
                "a generic skills/ allowed path".to_string()
            } else if !allowed_roots.is_empty() {
                format!(
                    "allowed skill root(s) [{}]",
                    allowed_roots.iter().cloned().collect::<Vec<_>>().join(", ")
                )
            } else if declares_no_skills_scope {
                "no skills/<root> allowed path".to_string()
            } else {
                "a glob allowed path that may bind a skills/<root>".to_string()
            };
            let scope_candidates: Vec<&SkillEvaluationArtifact> = request
                .skill_evaluations
                .iter()
                .filter(|a| {
                    artifact_matches_allowed_skill_scope(
                        a,
                        &prepared.allowed,
                        &allowed_roots,
                        generic_skills_scope,
                    )
                })
                .collect();
            let has_passing_candidate = scope_candidates
                .iter()
                .any(|a| artifact_is_passing(a, &head_sha));
            if !has_passing_candidate {
                if request.skill_evaluations.is_empty() {
                    directives.push(directive(
                        RevisionCategory::MissingSkillEvaluation,
                        "skills",
                        format!(
                            "skill-authoring packet was submitted without any skill \
                             evaluation artifact; it touches no skills/... path and \
                             declares {allowed_scope_phrase}"
                        ),
                        format!(
                            "attach a passing skill evaluation artifact evaluated at \
                             head {head_sha} for the authored skill bound to \
                             {allowed_scope_phrase} in allowedPaths; declare the \
                             authored skills/<root>/ scope in allowedPaths if the \
                             packet declares none"
                        ),
                    ));
                } else if !scope_candidates.is_empty() {
                    let first = scope_candidates[0];
                    let reasons = artifact_failure_reasons(first, &head_sha);
                    let category = if reasons
                        .iter()
                        .any(|r| r.contains("stale") || r.contains("not reviewed head"))
                    {
                        RevisionCategory::StaleSkillEvaluation
                    } else {
                        RevisionCategory::FailedSkillEvaluation
                    };
                    directives.push(directive(
                        category,
                        "skills",
                        format!(
                            "no artifact is a passing evaluation at head {head_sha} \
                             for the allowed skill scope [{allowed_scope_phrase}]: {}",
                            reasons.join("; ")
                        ),
                        format!(
                            "attach a passing skill evaluation artifact evaluated at \
                             head {head_sha} for the authored skill"
                        ),
                    ));
                } else {
                    let available: Vec<String> = request
                        .skill_evaluations
                        .iter()
                        .map(|a| a.package_path.clone())
                        .collect();
                    let rationale = if declares_no_skills_scope {
                        format!(
                            "skill-authoring packet touches no skills/... path and \
                             declares no skills/<root> allowed path, so the authored \
                             skill identity cannot be verified against the packet or \
                             the diff; the supplied evaluation artifact(s) [{}] do \
                             not bind to any allowed skills/<root> in the packet and \
                             cannot approve this packet",
                            available.join(", ")
                        )
                    } else {
                        format!(
                            "skill-authoring packet touches no skills/... path and \
                             the supplied evaluation artifact(s) [{}] do not bind to \
                             {allowed_scope_phrase}; an unrelated skill evaluation \
                             cannot approve this packet",
                            available.join(", ")
                        )
                    };
                    directives.push(directive(
                        RevisionCategory::SkillEvaluationMismatch,
                        "skills",
                        rationale,
                        format!(
                            "attach the passing evaluation artifact for an allowed \
                             skills/<root> root in allowedPaths evaluated at head \
                             {head_sha}, declaring the authored skill's \
                             skills/<root>/ scope in allowedPaths if the packet \
                             declares none"
                        ),
                    ));
                }
            }
        } else {
            for root in &touched_roots {
                let candidates: Vec<&SkillEvaluationArtifact> = request
                    .skill_evaluations
                    .iter()
                    .filter(|a| a.skill_root().as_deref() == Some(root.as_str()))
                    .collect();
                if candidates.is_empty() {
                    if request.skill_evaluations.is_empty() {
                        directives.push(directive(
                            RevisionCategory::MissingSkillEvaluation,
                            root.clone(),
                            format!(
                                "diff touches skill package {root}/ but no skill \
                                 evaluation artifact was supplied"
                            ),
                            format!(
                                "run the skill evaluation for {root} at head {head_sha} \
                                 and attach its passing artifact (artifact_ref, compared \
                                 examples, package path under {root}/)"
                            ),
                        ));
                    } else {
                        let available: Vec<String> = request
                            .skill_evaluations
                            .iter()
                            .map(|a| a.package_path.clone())
                            .collect();
                        directives.push(directive(
                            RevisionCategory::SkillEvaluationMismatch,
                            root.clone(),
                            format!(
                                "diff touches skill package {root}/ but the supplied \
                                 evaluation artifacts reference [{}], not {root}",
                                available.join(", ")
                            ),
                            format!(
                                "attach the passing evaluation artifact for {root} \
                                 evaluated at head {head_sha}"
                            ),
                        ));
                    }
                    continue;
                }
                let touched_under_root: Vec<&String> = normalized
                    .iter()
                    .filter(|p| skill_root_for_path(p).as_deref() == Some(root.as_str()))
                    .collect();
                let is_covering_pass = |a: &&SkillEvaluationArtifact| {
                    artifact_is_passing(a, &head_sha)
                        && touched_under_root
                            .iter()
                            .all(|touched| artifact_covers_touched_path(a, touched))
                };
                if candidates.iter().any(is_covering_pass) {
                    continue;
                }
                if candidates.iter().any(|a| artifact_is_passing(a, &head_sha)) {
                    let covered_packages: Vec<String> = candidates
                        .iter()
                        .filter(|a| artifact_is_passing(a, &head_sha))
                        .map(|a| a.package_path.clone())
                        .collect();
                    directives.push(directive(
                        RevisionCategory::SkillEvaluationMismatch,
                        root.clone(),
                        format!(
                            "diff touches skill package(s) [{}] under {root} but the passing \
                             evaluation artifact(s) reference [{}], which do not cover the \
                             touched sub-skill package(s)",
                            touched_under_root
                                .iter()
                                .map(|p| p.as_str())
                                .collect::<Vec<_>>()
                                .join(", "),
                            covered_packages.join(", ")
                        ),
                        format!(
                            "attach the passing evaluation artifact for the touched \
                             sub-skill package under {root} evaluated at head {head_sha}"
                        ),
                    ));
                    continue;
                }
                let first = candidates[0];
                let reasons = artifact_failure_reasons(first, &head_sha);
                let category = if reasons.iter().any(|r| {
                    r.contains("stale") || r.contains("not reviewed head") || r.contains("40-hex")
                }) {
                    RevisionCategory::StaleSkillEvaluation
                } else {
                    RevisionCategory::FailedSkillEvaluation
                };
                directives.push(directive(
                    category,
                    root.clone(),
                    format!(
                        "evaluation artifact for {root} does not pass at head {head_sha}: {}",
                        reasons.join("; ")
                    ),
                    format!(
                        "rerun the skill evaluation for {root} at head {head_sha} until it \
                         passes, then attach the new passing artifact"
                    ),
                ));
            }
        }
    }

    if policy.require_ci_pass {
        if request.ci_results.is_empty() {
            directives.push(directive(
                RevisionCategory::CiMissingOrSkipped,
                "ci-offline.sh",
                "no CI results were supplied for the reviewed head".to_string(),
                format!(
                    "run ./scripts/ci-offline.sh at head {head_sha} and attach its \
                     passing result for that head"
                ),
            ));
        } else {
            for ci in &request.ci_results {
                let target = if ci.command.trim().is_empty() {
                    "ci-offline.sh".to_string()
                } else {
                    ci.command.clone()
                };
                match normalized_sha(&ci.head_sha) {
                    Some(sha) if sha == head_sha => match ci.status {
                        CiStatus::Passed => {
                            if !single_line_ok(&ci.command) {
                                directives.push(directive(
                                    RevisionCategory::CiMissingOrSkipped,
                                    "ci-offline.sh",
                                    "passing CI result at the reviewed head names no \
                                     runnable command"
                                        .to_string(),
                                    format!(
                                        "attach the ./scripts/ci-offline.sh result for \
                                         head {head_sha} with its command"
                                    ),
                                ));
                            }
                        }
                        CiStatus::Failed => directives.push(directive(
                            RevisionCategory::CiFailed,
                            target,
                            format!("CI failed at reviewed head {head_sha}"),
                            format!(
                                "fix the failing checks, rerun ./scripts/ci-offline.sh \
                                 at head {head_sha}, and attach the passing result"
                            ),
                        )),
                        CiStatus::Skipped | CiStatus::Pending | CiStatus::Cancelled => directives
                            .push(directive(
                                RevisionCategory::CiMissingOrSkipped,
                                target,
                                format!(
                                    "CI status is {} at reviewed head {head_sha}, not passed",
                                    ci.status.as_str()
                                ),
                                format!(
                                    "run ./scripts/ci-offline.sh to a passing result at \
                                     head {head_sha} and attach that result"
                                ),
                            )),
                    },
                    _ => directives.push(directive(
                        RevisionCategory::CiHeadMismatch,
                        if ci.head_sha.trim().is_empty() {
                            target
                        } else {
                            ci.head_sha.clone()
                        },
                        format!(
                            "CI result head {:?} does not match reviewed head {head_sha}",
                            ci.head_sha
                        ),
                        format!(
                            "rerun ./scripts/ci-offline.sh at head {head_sha} and attach \
                             the result for that head"
                        ),
                    )),
                }
            }
        }
    }

    let mut deduped: Vec<RevisionDirective> = Vec::new();
    for item in directives {
        if !deduped.contains(&item) {
            deduped.push(item);
        }
    }

    let mut checked_paths = normalized;
    checked_paths.sort();
    checked_paths.dedup();

    let round = request.prior_review_rounds.saturating_add(1);
    let verdict = if deduped.is_empty() {
        ReviewVerdict::ApprovedPendingIntegration
    } else if round > policy.max_revision_rounds {
        ReviewVerdict::StoppedAtCap
    } else {
        ReviewVerdict::RevisionRequired
    };

    Ok(ReviewOutcome {
        verdict,
        packet_id: request.packet.packet_id.clone(),
        issue_id: request.packet.issue_id.clone(),
        head_sha,
        branch: request.branch.clone(),
        round,
        prior_review_rounds: request.prior_review_rounds,
        max_revision_rounds: policy.max_revision_rounds,
        directives: deduped,
        violating_paths: violating.into_iter().collect(),
        checked_paths,
        touched_skill_roots: touched_roots.into_iter().collect(),
    })
}

/// Lifecycle state of one [`ReviewSession`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReviewSessionState {
    PendingReview,
    RevisionRequired { round: u32 },
    ApprovedPendingIntegration { head_sha: String, round: u32 },
    StoppedAtCap { head_sha: String },
    Complete { completed: CompletedWork },
}

impl ReviewSessionState {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::PendingReview => "pending_review",
            Self::RevisionRequired { .. } => "revision_required",
            Self::ApprovedPendingIntegration { .. } => "approved_pending_integration",
            Self::StoppedAtCap { .. } => "stopped_at_cap",
            Self::Complete { .. } => "complete",
        }
    }
}

/// Stateful review lifecycle for one packet: rounds are counted by
/// the session, a revision round consumes the session cap, approval
/// parks the work at `ApprovedPendingIntegration`, and completion is
/// possible only from there with integration evidence. A stopped
/// session is terminal; escalated work needs a superseding session.
#[derive(Clone, Debug)]
pub struct ReviewSession {
    packet: DevWorkPacket,
    worker: WorkerContext,
    reviewer: ReviewerContext,
    policy: ReviewPolicy,
    revision_rounds_issued: u32,
    state: ReviewSessionState,
    last_outcome: Option<ReviewOutcome>,
}

impl ReviewSession {
    pub fn new(
        packet: DevWorkPacket,
        worker: WorkerContext,
        reviewer: ReviewerContext,
        policy: ReviewPolicy,
    ) -> ReviewResult<Self> {
        policy.validate()?;
        validate_packet_for_review(&packet)?;
        ensure_reviewer_independence(&worker, &reviewer)?;
        Ok(Self {
            packet,
            worker,
            reviewer,
            policy,
            revision_rounds_issued: 0,
            state: ReviewSessionState::PendingReview,
            last_outcome: None,
        })
    }

    pub fn state(&self) -> &ReviewSessionState {
        &self.state
    }

    pub fn revision_rounds_issued(&self) -> u32 {
        self.revision_rounds_issued
    }

    pub fn last_outcome(&self) -> Option<&ReviewOutcome> {
        self.last_outcome.as_ref()
    }

    pub fn policy(&self) -> &ReviewPolicy {
        &self.policy
    }

    /// Submit one proposed head for review under the session's
    /// packet, contexts, and remaining round budget.
    #[allow(clippy::too_many_arguments)]
    pub fn submit(
        &mut self,
        head_sha: impl Into<String>,
        branch: impl Into<String>,
        changed_files: Vec<ChangedFile>,
        patch_summary: impl Into<String>,
        ci_results: Vec<CiResult>,
        skill_evaluations: Vec<SkillEvaluationArtifact>,
    ) -> ReviewResult<ReviewOutcome> {
        match &self.state {
            ReviewSessionState::Complete { completed } => {
                return Err(ReviewError::AlreadyComplete {
                    reason: format!(
                        "work already completed via {} on {}",
                        completed.integration_commit_sha, completed.target_branch
                    ),
                });
            }
            ReviewSessionState::StoppedAtCap { head_sha } => {
                return Err(ReviewError::StoppedAtCap {
                    reason: format!(
                        "session escalated at the revision cap for head {head_sha}; \
                         start a superseding review session instead of looping"
                    ),
                });
            }
            _ => {}
        }
        let request = ReviewRequest {
            packet: self.packet.clone(),
            worker: self.worker.clone(),
            reviewer: self.reviewer.clone(),
            head_sha: head_sha.into(),
            branch: branch.into(),
            changed_files,
            patch_summary: patch_summary.into(),
            ci_results,
            skill_evaluations,
            prior_review_rounds: self.revision_rounds_issued,
        };
        let outcome = evaluate_review(&self.policy, &request)?;
        match outcome.verdict {
            ReviewVerdict::RevisionRequired => {
                self.revision_rounds_issued = outcome.round;
                self.state = ReviewSessionState::RevisionRequired {
                    round: outcome.round,
                };
            }
            ReviewVerdict::StoppedAtCap => {
                self.revision_rounds_issued = outcome.round;
                self.state = ReviewSessionState::StoppedAtCap {
                    head_sha: outcome.head_sha.clone(),
                };
            }
            ReviewVerdict::ApprovedPendingIntegration => {
                self.state = ReviewSessionState::ApprovedPendingIntegration {
                    head_sha: outcome.head_sha.clone(),
                    round: outcome.round,
                };
            }
        }
        self.last_outcome = Some(outcome.clone());
        Ok(outcome)
    }

    /// Mark the approved work complete. Requires the session to be
    /// `ApprovedPendingIntegration` and explicit integration
    /// evidence; a passing review alone, or evidence for a different
    /// head, is a typed error and leaves the state untouched.
    pub fn mark_complete(
        &mut self,
        evidence: Option<&IntegrationEvidence>,
    ) -> ReviewResult<CompletedWork> {
        match &self.state {
            ReviewSessionState::Complete { completed } => Err(ReviewError::AlreadyComplete {
                reason: format!(
                    "work already completed via {} on {}",
                    completed.integration_commit_sha, completed.target_branch
                ),
            }),
            ReviewSessionState::ApprovedPendingIntegration { .. } => {
                let outcome = self.last_outcome.clone().ok_or_else(|| {
                    ReviewError::NotApprovedPendingIntegration {
                        reason: "approved state without an outcome".to_string(),
                    }
                })?;
                let completed = complete_approved_work(&outcome, evidence)?;
                self.state = ReviewSessionState::Complete {
                    completed: completed.clone(),
                };
                Ok(completed)
            }
            state => Err(ReviewError::NotApprovedPendingIntegration {
                reason: format!(
                    "session state is {}; a passing independent review must approve the \
                     head pending integration before completion",
                    state.as_str()
                ),
            }),
        }
    }
}
