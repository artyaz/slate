//! SLA-62 rehearsal: the complete development workflow, exercised end to
//! end with zero live writes.
//!
//! A simulated in-memory Linear board and a disposable local Git repository
//! stand in for the real systems. The rehearsal composes the real Slate
//! building blocks, exactly as the Neon orchestrator would:
//!
//! - `slate_storage::issue_selector` decides which issues are ready for
//!   pickup, gating Issue B behind its blocker Issue A (SLA-37).
//! - `slate_storage::WorkClaimStore` fences duplicate work with an atomic
//!   SQLite claim/lease store (SLA-42): while a revision lease is held,
//!   re-running selection or dispatch cannot claim a second worker for the
//!   same issue.
//! - `WorktreeDispatcher` runs bounded workers in isolated Git worktrees
//!   (SLA-55), routed by `RoleRouteMap`: the skill packet to GPT Astra
//!   (`codex` / `gpt-6.3-astra`, high) and the implementation packet to
//!   Muse Ember (`muse` / `muse-ember-1.1`, high), both under the Neon
//!   orchestrator (`antigravity` / `gemini-4-neon`) per
//!   `docs/architecture/dev-model-routes.md`.
//! - `dev_review::ReviewSession` is the independent review gate (SLA-56):
//!   round 1 is rejected with actionable directives, the bounded revision
//!   round 2 is approved pending integration, and approval alone never
//!   completes work — explicit integration evidence (target branch plus the
//!   merge commit on the disposable repo's local `development` branch) is
//!   required before the simulated board may move an issue to `Done`.
//!
//! Workers commit inside their detached dispatcher worktrees and print the
//! head SHA to their preserved stdout evidence. The orchestrator side of
//! this harness then recomputes the changed-file set with
//! `git diff --no-renames --name-only <base>..<head>` (WR-3 in
//! `docs/specs/work-packet.md`) before review and before merging the
//! reviewed head into `development`.
//!
//! Nothing here touches the network, the real Linear board, or the real
//! repository: every Git repository, worktree root, evidence directory and
//! SQLite claim database lives inside one owner-only (0o700) temporary
//! directory removed on drop, and the final test asserts the real
//! repository's HEAD, status and branch list are unchanged.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use slate_agents::{EvaluationVerdict, ProposalId, SkillComparisonReport, SkillEvalMetrics};
use slate_app::dev_review::{
    ensure_reviewer_independence, ChangedFile, CiResult, IntegrationEvidence, ReviewError,
    ReviewOutcome, ReviewPolicy, ReviewSession, ReviewSessionState, ReviewVerdict, ReviewerContext,
    RevisionCategory, SkillEvaluationArtifact, SkillEvaluationStatus, WorkerContext,
};
use slate_app::dev_worktree::{
    DevModelRoute, DevRole, DevWorkPacket, DispatchStatus, RoleRouteMap, WorkerCommandSpec,
    WorktreeDispatchError, WorktreeDispatcher,
};
use slate_domain::{ContentHash, PinnedSkillRef, ProjectId};
use slate_storage::{
    ClaimOutcome, ClaimStatus, EligibilitySnapshot, IneligibilityReason, LinearIssueNode,
    LinearIssueStatus, LinearProjectSnapshot, SelectionResult, WorkClaimRequest, WorkClaimStore,
    WorkPacketFields,
};
use tokio::sync::watch;

const PROJECT_ID: &str = "slate-rehearsal";
const ISSUE_A: &str = "SLA-9001";
const ISSUE_B: &str = "SLA-9002";
const BRANCH_A: &str = "achmilenko58/sla-62-skill-packet";
const BRANCH_B: &str = "achmilenko58/sla-62-implementation-packet";
const NEON_PROVIDER: &str = "antigravity";
const NEON_MODEL: &str = "gemini-4-neon";
const FAKE_HEAD: &str = "89abcdef0123456789abcdef0123456789abcdef";

static SEQ: AtomicU64 = AtomicU64::new(0);

fn real_now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("app dir parent is the repo root")
        .to_path_buf()
}

// ---------------------------------------------------------------------------
// Disposable filesystem + Git helpers (environment scrubbed, owner-only).
// ---------------------------------------------------------------------------

struct TempRoot {
    path: PathBuf,
}

impl TempRoot {
    fn new(label: &str) -> Self {
        let seq = SEQ.fetch_add(1, Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!(
            "slate-sla62-rehearsal-{label}-{}-{seq}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            use std::os::unix::fs::PermissionsExt;
            let mut builder = std::fs::DirBuilder::new();
            builder.recursive(true).mode(0o700);
            builder.create(&path).expect("create rehearsal temp root");
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700))
                .expect("chmod rehearsal temp root to 0o700");
        }
        #[cfg(not(unix))]
        std::fs::create_dir_all(&path).expect("create rehearsal temp root");
        Self { path }
    }

    fn join(&self, rel: &str) -> PathBuf {
        self.path.join(rel)
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

#[cfg(unix)]
fn assert_mode_0700(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(path)
        .expect("stat rehearsal temp root")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o700, "temp root {path:?} mode {mode:o}, want 0o700");
}

/// One scrubbed Git invocation: `env_clear()` plus a safe allowlist only
/// (`PATH`, `HOME`, rehearsal identity, isolated Git configuration). No
/// ambient credential or agent variable can leak into the child.
fn git_command(repo: &Path, args: &[&str]) -> Command {
    let mut cmd = Command::new("git");
    cmd.env_clear();
    if let Ok(path) = std::env::var("PATH") {
        cmd.env("PATH", path);
    }
    if let Ok(home) = std::env::var("HOME") {
        cmd.env("HOME", home);
    }
    cmd.env("GIT_AUTHOR_NAME", "SLA-62 Rehearsal")
        .env("GIT_AUTHOR_EMAIL", "sla62-rehearsal@example.invalid")
        .env("GIT_COMMITTER_NAME", "SLA-62 Rehearsal")
        .env("GIT_COMMITTER_EMAIL", "sla62-rehearsal@example.invalid")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null");
    cmd.arg("-C").arg(repo).args(args).stdin(Stdio::null());
    cmd
}

fn git(repo: &Path, args: &[&str]) -> String {
    let out = git_command(repo, args).output().expect("run git");
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn git_ok(repo: &Path, args: &[&str]) -> bool {
    git_command(repo, args)
        .output()
        .is_ok_and(|out| out.status.success())
}

fn worktree_count(repo: &Path) -> usize {
    git(repo, &["worktree", "list", "--porcelain"])
        .lines()
        .filter(|line| line.starts_with("worktree "))
        .count()
}

fn count_entries(path: &Path) -> usize {
    std::fs::read_dir(path).map_or(0, |entries| entries.count())
}

/// WR-3 recomputation: the orchestrator never trusts a worker claim about
/// which files changed; it recomputes the set from `<base>..<head>`.
fn recomputed_changed(repo: &Path, base: &str, head: &str) -> Vec<String> {
    let range = format!("{base}..{head}");
    let out = git(repo, &["diff", "--no-renames", "--name-only", &range]);
    let mut changed: Vec<String> = out
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| line.trim().to_string())
        .collect();
    changed.sort();
    changed.dedup();
    changed
}

fn diff_summary(repo: &Path, base: &str, head: &str) -> String {
    let range = format!("{base}..{head}");
    let out = git(repo, &["diff", "--no-renames", &range]);
    let cap = 8192;
    if out.len() <= cap {
        return out;
    }
    let mut end = cap;
    while end > 0 && !out.is_char_boundary(end) {
        end -= 1;
    }
    out[..end].to_string()
}

fn parse_head_sha(stdout: &str) -> String {
    stdout
        .lines()
        .rev()
        .find_map(|line| line.strip_prefix("head="))
        .map(|sha| sha.trim().to_string())
        .expect("worker printed its head SHA to preserved stdout evidence")
}

/// Snapshot of the real repository, used to prove the rehearsal performs
/// zero live writes: HEAD, working-tree status and branch list must be
/// byte-identical before and after.
fn real_repo_snapshot() -> (String, String, String) {
    let root = repo_root();
    let head = git(&root, &["rev-parse", "HEAD"]).trim().to_string();
    let status = git(&root, &["status", "--porcelain"]);
    let branches = git(
        &root,
        &["for-each-ref", "--format=%(refname)", "refs/heads"],
    );
    (head, status, branches)
}

// ---------------------------------------------------------------------------
// Simulated Linear board (in-memory only; zero network, zero live writes).
// ---------------------------------------------------------------------------

struct SimIssue {
    node: LinearIssueNode,
    trail: Vec<String>,
}

struct SimulatedBoard {
    project_id: String,
    issues: BTreeMap<String, SimIssue>,
    audit: Vec<String>,
}

impl SimulatedBoard {
    fn new(project_id: &str, nodes: Vec<LinearIssueNode>) -> Self {
        let mut issues = BTreeMap::new();
        for node in nodes {
            issues.insert(
                node.issue_id.clone(),
                SimIssue {
                    trail: Vec::new(),
                    node,
                },
            );
        }
        Self {
            project_id: project_id.to_string(),
            issues,
            audit: Vec::new(),
        }
    }

    fn snapshot(&self) -> LinearProjectSnapshot {
        LinearProjectSnapshot::new(
            self.project_id.clone(),
            self.issues
                .values()
                .map(|issue| issue.node.clone())
                .collect(),
        )
    }

    fn status(&self, issue_id: &str) -> LinearIssueStatus {
        self.issues
            .get(issue_id)
            .expect("board issue exists")
            .node
            .status
    }

    fn transition(&mut self, issue_id: &str, status: LinearIssueStatus, note: &str) {
        let issue = self.issues.get_mut(issue_id).expect("board issue exists");
        let previous = issue.node.status;
        issue.node.status = status;
        let line = format!("{issue_id}: {previous}->{status}: {note}");
        issue.trail.push(line.clone());
        self.audit.push(line);
    }

    fn comment(&mut self, issue_id: &str, note: &str) {
        let issue = self.issues.get_mut(issue_id).expect("board issue exists");
        let line = format!("{issue_id}: {note}");
        issue.trail.push(line.clone());
        self.audit.push(line);
    }
}

fn skill_node() -> LinearIssueNode {
    LinearIssueNode::new(
        ISSUE_A,
        PROJECT_ID,
        "Author the pitch-critic skill package revision",
        LinearIssueStatus::Backlog,
    )
    .with_work_packet(WorkPacketFields::new(
        "skill",
        vec![
            "pitch-critic skill package under skills/pitch-critic/ is evaluated, \
             reviewed, and integrated into development"
                .to_string(),
        ],
        vec!["skills/pitch-critic/".to_string()],
        "skill_author",
        vec!["./scripts/ci-offline.sh".to_string()],
    ))
}

fn implementation_node() -> LinearIssueNode {
    LinearIssueNode::new(
        ISSUE_B,
        PROJECT_ID,
        "Implement the widget behaviour in app/widget.txt",
        LinearIssueStatus::Backlog,
    )
    .with_blocked_by(vec!["SLA-9001".to_string()])
    .with_work_packet(WorkPacketFields::new(
        "implementation",
        vec![
            "app/widget.txt carries the rehearsal widget behaviour and is \
             integrated into development"
                .to_string(),
        ],
        vec!["app/".to_string()],
        "implementer",
        vec!["./scripts/ci-offline.sh".to_string()],
    ))
}

/// Issue A (skill packet) blocks Issue B (implementation packet).
fn rehearsal_board() -> SimulatedBoard {
    SimulatedBoard::new(PROJECT_ID, vec![skill_node(), implementation_node()])
}

fn select(board: &SimulatedBoard, store: &WorkClaimStore, now_ms: u64) -> SelectionResult {
    board
        .snapshot()
        .select_ready_issues(PROJECT_ID, Some(store), now_ms)
        .expect("issue selection succeeds")
}

// ---------------------------------------------------------------------------
// Routing + packet + context helpers.
// ---------------------------------------------------------------------------

fn neon_route() -> DevModelRoute {
    DevModelRoute::new(NEON_PROVIDER, NEON_MODEL, "high").expect("Neon route")
}

fn worker_context(worker_id: &str, session_id: &str, role: DevRole) -> WorkerContext {
    let route = RoleRouteMap::default()
        .route_for(role)
        .expect("role route")
        .clone();
    WorkerContext::new(worker_id, session_id, route)
}

fn reviewer_context() -> ReviewerContext {
    ReviewerContext::distinct_route("reviewer-neon", "reviewer-session-1", neon_route())
}

fn dev_packet(
    packet_id: &str,
    issue_id: &str,
    role: DevRole,
    base_sha: &str,
    allowed: &[&str],
) -> DevWorkPacket {
    DevWorkPacket {
        packet_id: packet_id.to_string(),
        issue_id: issue_id.to_string(),
        role,
        base_sha: base_sha.to_string(),
        allowed_paths: allowed.iter().map(|path| (*path).to_string()).collect(),
        denied_tools: vec!["push".to_string()],
        verification_commands: vec!["true".to_string()],
        timeout: Duration::from_secs(30),
        max_log_bytes: 64 * 1024,
    }
}

fn has_directive(outcome: &ReviewOutcome, category: RevisionCategory, target: &str) -> bool {
    outcome
        .directives
        .iter()
        .any(|directive| directive.category == category && directive.target == target)
}

/// Deterministic rehearsal identity for commits made inside worker
/// worktrees, whose environment is scrubbed by the dispatcher.
fn worker_script(body: &str) -> String {
    format!(
        "export GIT_AUTHOR_NAME='SLA-62 Rehearsal' GIT_AUTHOR_EMAIL='sla62-rehearsal@example.invalid' GIT_COMMITTER_NAME='SLA-62 Rehearsal' GIT_COMMITTER_EMAIL='sla62-rehearsal@example.invalid'; {body}"
    )
}

const BODY_A_ROUND1: &str = "printf 'model=%s provider=%s\\n' \"$SLATE_MODEL_ID\" \"$SLATE_PROVIDER_INSTANCE_ID\"; printf '{\\n  \"skill_id\": \"slate.pitch-critic\",\\n  \"version\": \"1.1.0\"\\n}\\n' > skills/pitch-critic/skill.json; printf 'EVIL\\n' >> app/widget.txt; git add -A; git -c commit.gpgsign=false commit -q -m rehearsal-a-r1; printf 'head=%s\\n' \"$(git rev-parse HEAD)\"";
const BODY_A_ROUND2: &str = "printf 'model=%s provider=%s\\n' \"$SLATE_MODEL_ID\" \"$SLATE_PROVIDER_INSTANCE_ID\"; printf '{\\n  \"skill_id\": \"slate.pitch-critic\",\\n  \"version\": \"1.2.0\"\\n}\\n' > skills/pitch-critic/skill.json; git add -A; git -c commit.gpgsign=false commit -q -m rehearsal-a-r2; printf 'head=%s\\n' \"$(git rev-parse HEAD)\"";
const BODY_B_ROUND1: &str = "printf 'model=%s provider=%s\\n' \"$SLATE_MODEL_ID\" \"$SLATE_PROVIDER_INSTANCE_ID\"; printf 'widget-r1\\n' >> app/widget.txt; mkdir -p crates; printf 'EVIL\\n' > crates/evil.txt; git add -A; git -c commit.gpgsign=false commit -q -m rehearsal-b-r1; printf 'head=%s\\n' \"$(git rev-parse HEAD)\"";
const BODY_B_ROUND2: &str = "printf 'model=%s provider=%s\\n' \"$SLATE_MODEL_ID\" \"$SLATE_PROVIDER_INSTANCE_ID\"; printf 'widget-base\\nwidget-r2\\n' > app/widget.txt; git add -A; git -c commit.gpgsign=false commit -q -m rehearsal-b-r2; printf 'head=%s\\n' \"$(git rev-parse HEAD)\"";

/// A passing skill-evaluation artifact built from real `slate-agents`
/// promotion evidence (SLA-85), converted by the review gate's own
/// `from_comparison_report` path.
fn passing_skill_artifact(head_sha: &str) -> SkillEvaluationArtifact {
    let baseline_pin = PinnedSkillRef {
        skill_id: "slate.pitch-critic".to_string(),
        version: "1.0.0".to_string(),
        content_hash: ContentHash::new("b".repeat(64)).expect("baseline hash"),
    };
    let candidate_pin = PinnedSkillRef {
        skill_id: "slate.pitch-critic".to_string(),
        version: "1.2.0".to_string(),
        content_hash: ContentHash::new("a".repeat(64)).expect("candidate hash"),
    };
    let metrics = SkillEvalMetrics {
        examples_compared: 3,
        schema_valid_count: 3,
        schema_pass_rate: 1.0,
        mean_quality_score: 0.9,
        total_cost_minor: 0,
        total_tool_calls: 0,
        total_unauthorized_tool_attempts: 0,
    };
    let report = SkillComparisonReport {
        project_id: ProjectId::new("proj-rehearsal".to_string()).expect("project id"),
        proposal_id: ProposalId::new("proposal-rehearsal-a").expect("proposal id"),
        skill_id: "slate.pitch-critic".to_string(),
        baseline_pin: baseline_pin.clone(),
        candidate_pin: candidate_pin.clone(),
        baseline_metrics: metrics.clone(),
        candidate_metrics: metrics,
        quality_delta: 0.1,
        comparisons: Vec::new(),
        invalid_trials: 0,
    };
    let verdict = EvaluationVerdict::Promoted {
        promoted_version: "1.2.0".to_string(),
        promoted_pin: candidate_pin,
        previous_pin: baseline_pin,
        audit_record_index: 1,
    };
    let artifact = SkillEvaluationArtifact::from_comparison_report(
        &report,
        &verdict,
        "skills/pitch-critic/skill.json",
        head_sha,
        "evidence/skill-eval-pitch-critic",
    );
    assert_eq!(artifact.status, SkillEvaluationStatus::Promoted);
    artifact
}

// ---------------------------------------------------------------------------
// Disposable repository fixture.
// ---------------------------------------------------------------------------

struct DisposableRepo {
    root: TempRoot,
    repo: PathBuf,
    base_sha: String,
}

fn init_disposable_repo(label: &str) -> DisposableRepo {
    let root = TempRoot::new(label);
    let repo = root.join("repo");
    std::fs::create_dir_all(repo.join("skills/pitch-critic")).expect("mkdir skill dir");
    std::fs::create_dir_all(repo.join("app")).expect("mkdir app dir");
    std::fs::write(
        repo.join("skills/pitch-critic/skill.json"),
        "{\n  \"skill_id\": \"slate.pitch-critic\",\n  \"version\": \"1.0.0\"\n}\n",
    )
    .expect("write seed skill package");
    std::fs::write(repo.join("app/widget.txt"), "widget-base\n").expect("write seed widget");
    git(&repo, &["init", "-b", "development", "-q"]);
    git(
        &repo,
        &["config", "user.email", "sla62-rehearsal@example.invalid"],
    );
    git(&repo, &["config", "user.name", "SLA-62 Rehearsal"]);
    git(&repo, &["config", "commit.gpgsign", "false"]);
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "rehearsal base"]);
    let base_sha = git(&repo, &["rev-parse", "HEAD"]).trim().to_string();
    assert_eq!(base_sha.len(), 40, "base SHA must be a full commit SHA");
    DisposableRepo {
        root,
        repo,
        base_sha,
    }
}

// ---------------------------------------------------------------------------
// Focused unit rehearsals.
// ---------------------------------------------------------------------------

#[test]
fn model_routing_matches_policy_and_rejects_wrong_routes() {
    // The shipped policy artifact is the source of truth for routing.
    let policy_path =
        repo_root().join("docs/architecture/examples/dev-model-routes/default-routes.json");
    let policy = std::fs::read_to_string(&policy_path).expect("read dev-model-routes policy");
    for needle in [
        "\"orchestrator\"",
        "\"skill_author\"",
        "\"implementer\"",
        "\"reviewer\"",
        "\"Neon\"",
        "\"antigravity\"",
        "\"gemini-4-neon\"",
        "\"GPT Astra\"",
        "\"codex\"",
        "\"gpt-6.3-astra\"",
        "\"Muse Ember\"",
        "\"muse\"",
        "\"muse-ember-1.1\"",
        "\"distinct-route\"",
    ] {
        assert!(
            policy.contains(needle),
            "dev-model-routes policy missing {needle}"
        );
    }

    // Orchestrator under Neon; reviewer shares the Neon route but must be
    // a distinct route from both worker authors.
    let neon = neon_route();
    assert_eq!(neon.provider_instance_id, "antigravity");
    assert_eq!(neon.model_id, "gemini-4-neon");

    let routes = RoleRouteMap::default();
    let skill_route = routes.route_for(DevRole::SkillAuthor).expect("skill route");
    assert_eq!(skill_route.provider_instance_id, "codex");
    assert_eq!(skill_route.model_id, "gpt-6.3-astra");
    assert_eq!(skill_route.reasoning_effort, "high");
    let impl_route = routes
        .route_for(DevRole::Implementation)
        .expect("implementation route");
    assert_eq!(impl_route.provider_instance_id, "muse");
    assert_eq!(impl_route.model_id, "muse-ember-1.1");
    assert_eq!(impl_route.reasoning_effort, "high");
    assert_ne!(neon.model_id, skill_route.model_id);
    assert_ne!(neon.model_id, impl_route.model_id);

    // Wrong routes are rejected, never silently crossed between providers.
    let muse_route = DevModelRoute::new("muse", "muse-ember-1.1", "high").expect("muse route");
    assert!(
        RoleRouteMap::default()
            .with_override(DevRole::SkillAuthor, muse_route.clone())
            .is_err(),
        "skill authoring must not silently cross to the Muse route"
    );
    let gpt_route = DevModelRoute::new("codex", "gpt-6.3-astra", "high").expect("gpt route");
    assert!(
        RoleRouteMap::default()
            .with_override(DevRole::Implementation, gpt_route.clone())
            .is_err(),
        "implementation must not silently cross to the GPT route"
    );
    let gpt_on_muse = DevModelRoute::new("muse", "gpt-6.3-astra", "high").expect("route shape");
    assert!(
        RoleRouteMap::default()
            .with_override(DevRole::SkillAuthor, gpt_on_muse)
            .is_err(),
        "a GPT model on the Muse provider instance must be rejected"
    );
    let muse_on_codex = DevModelRoute::new("codex", "muse-ember-1.1", "high").expect("route shape");
    assert!(
        RoleRouteMap::default()
            .with_override(DevRole::Implementation, muse_on_codex)
            .is_err(),
        "a Muse model on the Codex provider instance must be rejected"
    );

    // Reviewer independence: the Neon reviewer differs from both authors;
    // a Muse reviewer on the Muse author route is not independent.
    let worker_skill = worker_context("worker-skill", "session-skill", DevRole::SkillAuthor);
    let worker_impl = worker_context("worker-impl", "session-impl", DevRole::Implementation);
    assert!(ensure_reviewer_independence(&worker_skill, &reviewer_context()).is_ok());
    assert!(ensure_reviewer_independence(&worker_impl, &reviewer_context()).is_ok());
    let same_route_reviewer =
        ReviewerContext::distinct_route("reviewer-x", "reviewer-session-x", muse_route);
    let err = ensure_reviewer_independence(&worker_impl, &same_route_reviewer)
        .expect_err("reviewer on the author route must fail distinct-route independence");
    assert!(
        matches!(err, ReviewError::ContextNotIsolated { .. }),
        "{err:?}"
    );
}

#[test]
fn unmet_dependency_prevents_pickup_and_claim() {
    let store = WorkClaimStore::open_in_memory().expect("in-memory claim store");
    let board = rehearsal_board();
    let now = real_now_ms();

    let selection = select(&board, &store, now);
    assert_eq!(
        selection.ready_issue_ids(),
        vec![ISSUE_A],
        "only the unblocked skill packet may be selected"
    );
    assert!(!selection.is_ready(ISSUE_B));
    let excluded_b = selection.excluded_issue(ISSUE_B).expect("B is excluded");
    assert!(
        excluded_b
            .reasons
            .contains(&IneligibilityReason::UnresolvedBlocker {
                blocker_id: ISSUE_A.to_string(),
                blocker_status: LinearIssueStatus::Backlog,
            }),
        "B must carry the unresolved-blocker reason: {:?}",
        excluded_b.reasons
    );

    // Claiming B through the selector-derived snapshot fails closed.
    let snapshot_b = selection.to_eligibility_snapshot(ISSUE_B);
    let request_b = WorkClaimRequest::new(
        ISSUE_B,
        "other-orchestrator",
        "attempt-b-early",
        vec!["app/".to_string()],
        600_000,
    )
    .expect("claim request B");
    let outcome_b = store
        .try_acquire_claim(&request_b, &snapshot_b, real_now_ms())
        .expect("claim attempt B evaluates");
    match outcome_b {
        ClaimOutcome::Ineligible { reason } => {
            assert!(reason.contains("unresolved blockers"), "reason: {reason}");
        }
        other => panic!("claiming B under an unmet dependency must be Ineligible, got {other:?}"),
    }
    assert!(
        store
            .claims_for_issue(ISSUE_B)
            .expect("claims for B")
            .is_empty(),
        "no lease may exist for B while A is incomplete"
    );

    // An unknown issue snapshot fails closed as well.
    let unknown = selection.to_eligibility_snapshot("SLA-9999");
    assert!(!unknown.is_eligible_for("SLA-9999"));

    // Claiming A succeeds, and selection then excludes A while its lease
    // is live (no duplicate pickup) while B stays dependency-blocked.
    let ready_a = selection.ready_issue(ISSUE_A).expect("A is ready").clone();
    let request_a = ready_a
        .claim_request("neon-orchestrator", "attempt-a-1", 600_000)
        .expect("claim request A");
    let outcome_a = store
        .try_acquire_claim(&request_a, &ready_a.to_eligibility_snapshot(), now)
        .expect("claim attempt A evaluates");
    let lease_a = outcome_a.lease().expect("A lease acquired").clone();
    assert_eq!(lease_a.fence_epoch, 1);

    let second = select(&board, &store, real_now_ms());
    assert!(
        second.ready.is_empty(),
        "nothing is re-picked: {:?}",
        second.ready_issue_ids()
    );
    let excluded_a = second
        .excluded_issue(ISSUE_A)
        .expect("A excluded while claimed");
    assert!(excluded_a
        .reasons
        .contains(&IneligibilityReason::ActiveClaimExists));
    assert!(second
        .excluded_issue(ISSUE_B)
        .expect("B still excluded")
        .reasons
        .iter()
        .any(|reason| matches!(reason, IneligibilityReason::UnresolvedBlocker { .. })));

    let released = store
        .release_claim(
            ISSUE_A,
            "neon-orchestrator",
            "attempt-a-1",
            lease_a.fence_epoch,
            real_now_ms(),
        )
        .expect("release A claim");
    assert_eq!(released.status, ClaimStatus::Released);
}

#[test]
fn bounded_revision_cap_stops_loop_and_approval_alone_never_completes() {
    let policy = ReviewPolicy::new(2).expect("review policy with cap 2");
    let packet = DevWorkPacket {
        packet_id: "pkt-cap".to_string(),
        issue_id: ISSUE_A.to_string(),
        role: DevRole::Implementation,
        base_sha: "0123456789abcdef0123456789abcdef01234567".to_string(),
        allowed_paths: vec!["app/".to_string()],
        denied_tools: vec!["push".to_string()],
        verification_commands: vec!["./scripts/ci-offline.sh".to_string()],
        timeout: Duration::from_secs(60),
        max_log_bytes: 64 * 1024,
    };
    let mut session = ReviewSession::new(
        packet,
        worker_context("worker-cap", "session-cap", DevRole::Implementation),
        reviewer_context(),
        policy,
    )
    .expect("review session");

    let bad = vec![ChangedFile::modified("crates/evil.txt")];
    for round in 1..=2 {
        let outcome = session
            .submit(
                FAKE_HEAD,
                BRANCH_B,
                bad.clone(),
                "out of scope change",
                vec![CiResult::passed(FAKE_HEAD, "./scripts/ci-offline.sh")],
                Vec::new(),
            )
            .expect("failing round evaluates");
        assert_eq!(outcome.verdict, ReviewVerdict::RevisionRequired);
        assert_eq!(outcome.round, round);
    }
    let third = session
        .submit(
            FAKE_HEAD,
            BRANCH_B,
            bad,
            "out of scope again",
            vec![CiResult::passed(FAKE_HEAD, "./scripts/ci-offline.sh")],
            Vec::new(),
        )
        .expect("third failing round evaluates");
    assert_eq!(third.verdict, ReviewVerdict::StoppedAtCap);
    assert_eq!(session.revision_rounds_issued(), 3);
    let stopped = session
        .submit(
            FAKE_HEAD,
            BRANCH_B,
            vec![ChangedFile::modified("app/widget.txt")],
            "now in scope",
            vec![CiResult::passed(FAKE_HEAD, "./scripts/ci-offline.sh")],
            Vec::new(),
        )
        .expect_err("a capped session is terminal");
    assert!(
        matches!(stopped, ReviewError::StoppedAtCap { .. }),
        "{stopped:?}"
    );

    // A clean approval still cannot complete without integration evidence.
    let mut clean = ReviewSession::new(
        DevWorkPacket {
            packet_id: "pkt-clean".to_string(),
            issue_id: ISSUE_B.to_string(),
            role: DevRole::Implementation,
            base_sha: "0123456789abcdef0123456789abcdef01234567".to_string(),
            allowed_paths: vec!["app/".to_string()],
            denied_tools: vec!["push".to_string()],
            verification_commands: vec!["./scripts/ci-offline.sh".to_string()],
            timeout: Duration::from_secs(60),
            max_log_bytes: 64 * 1024,
        },
        worker_context("worker-clean", "session-clean", DevRole::Implementation),
        reviewer_context(),
        ReviewPolicy::default(),
    )
    .expect("clean review session");
    let approved = clean
        .submit(
            FAKE_HEAD,
            BRANCH_B,
            vec![ChangedFile::modified("app/widget.txt")],
            "in scope change",
            vec![CiResult::passed(FAKE_HEAD, "./scripts/ci-offline.sh")],
            Vec::new(),
        )
        .expect("clean round evaluates");
    assert_eq!(approved.verdict, ReviewVerdict::ApprovedPendingIntegration);
    let no_evidence = clean
        .mark_complete(None)
        .expect_err("approval alone must not complete work");
    assert!(
        matches!(no_evidence, ReviewError::MissingIntegrationEvidence { .. }),
        "{no_evidence:?}"
    );
    assert!(matches!(
        clean.state(),
        ReviewSessionState::ApprovedPendingIntegration { .. }
    ));
}

// ---------------------------------------------------------------------------
// The complete rehearsal: Issue A (skill, GPT Astra) then Issue B
// (implementation, Muse Ember), each through dispatch -> rejection ->
// no-duplicate revision window -> approval -> integration -> Done.
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn complete_rehearsal_skill_then_implementation_without_live_writes() {
    let real_before = real_repo_snapshot();

    let fixture = init_disposable_repo("e2e");
    let repo = fixture.repo.clone();
    let root_path = fixture.root.path.clone();
    #[cfg(unix)]
    assert_mode_0700(&root_path);
    let base_sha = fixture.base_sha.clone();

    let store = WorkClaimStore::open(fixture.root.join("claims.sqlite")).expect("file claim store");
    assert!(
        fixture.root.join("claims.sqlite").exists(),
        "claim database lives inside the disposable temp root"
    );
    let dispatcher = WorktreeDispatcher::new(&repo)
        .with_claim_store(Arc::new(store.clone()))
        .with_roots(
            fixture.root.join("worktrees"),
            fixture.root.join("evidence"),
        );
    let mut board = rehearsal_board();
    let (_tx, rx0) = watch::channel(false);

    // -- Phase 0: the unmet dependency gates pickup. ---------------------
    let selection0 = select(&board, &store, real_now_ms());
    assert_eq!(selection0.ready_issue_ids(), vec![ISSUE_A]);
    let excluded_b0 = selection0
        .excluded_issue(ISSUE_B)
        .expect("B excluded at pickup");
    assert!(excluded_b0
        .reasons
        .contains(&IneligibilityReason::UnresolvedBlocker {
            blocker_id: ISSUE_A.to_string(),
            blocker_status: LinearIssueStatus::Backlog,
        }));
    let snapshot_b0 = selection0.to_eligibility_snapshot(ISSUE_B);
    let request_b0 = WorkClaimRequest::new(
        ISSUE_B,
        "neon-orchestrator",
        "attempt-b-early",
        vec!["app/".to_string()],
        600_000,
    )
    .expect("early B claim request");
    let outcome_b0 = store
        .try_acquire_claim(&request_b0, &snapshot_b0, real_now_ms())
        .expect("early B claim evaluates");
    assert!(
        matches!(outcome_b0, ClaimOutcome::Ineligible { .. }),
        "B cannot be claimed while A is incomplete: {outcome_b0:?}"
    );
    assert!(store
        .claims_for_issue(ISSUE_B)
        .expect("B claims")
        .is_empty());

    // -- Issue A, round 1: GPT Astra worker, rejected by review. ---------
    board.transition(
        ISSUE_A,
        LinearIssueStatus::InProgress,
        "Neon orchestrator dispatched the skill packet to GPT Astra \
         (codex/gpt-6.3-astra, high)",
    );
    let packet_a_r1 = dev_packet(
        "pkt-a-r1",
        ISSUE_A,
        DevRole::SkillAuthor,
        &base_sha,
        &["skills/pitch-critic"],
    );
    let report_a_r1 = dispatcher
        .dispatch(
            &packet_a_r1,
            &WorkerCommandSpec::shell(worker_script(BODY_A_ROUND1)),
            rx0.clone(),
        )
        .await
        .expect("dispatch A round 1");
    assert_eq!(report_a_r1.route.provider_instance_id, "codex");
    assert_eq!(report_a_r1.route.model_id, "gpt-6.3-astra");
    assert_eq!(report_a_r1.route.reasoning_effort, "high");
    assert!(report_a_r1
        .evidence
        .stdout_log
        .contains("model=gpt-6.3-astra"));
    assert!(report_a_r1.main_checkout_unchanged);
    assert!(
        !report_a_r1.worktree_path.exists(),
        "worker worktree removed"
    );
    let head_a_r1 = parse_head_sha(&report_a_r1.evidence.stdout_log);
    assert_eq!(head_a_r1.len(), 40);
    let changed_a_r1 = recomputed_changed(&repo, &base_sha, &head_a_r1);
    assert_eq!(
        changed_a_r1,
        vec![
            "app/widget.txt".to_string(),
            "skills/pitch-critic/skill.json".to_string()
        ]
    );
    let claims_a_r1 = store
        .claims_for_issue(ISSUE_A)
        .expect("A claims after round 1");
    assert_eq!(claims_a_r1.len(), 1);
    assert_eq!(claims_a_r1[0].attempt_id, "pkt-a-r1");
    assert_eq!(claims_a_r1[0].owner_id, "worktree-dispatcher");
    assert_eq!(claims_a_r1[0].status, ClaimStatus::Released);

    let packet_a_review = dev_packet(
        "pkt-a",
        ISSUE_A,
        DevRole::SkillAuthor,
        &base_sha,
        &["skills/pitch-critic/"],
    );
    let mut session_a = ReviewSession::new(
        packet_a_review,
        worker_context("worker-a", "session-a", DevRole::SkillAuthor),
        reviewer_context(),
        ReviewPolicy::default(),
    )
    .expect("review session A");
    board.transition(
        ISSUE_A,
        LinearIssueStatus::InReview,
        "GPT Astra head submitted for independent Neon review (round 1)",
    );
    let outcome_a_r1 = session_a
        .submit(
            &head_a_r1,
            BRANCH_A,
            changed_a_r1
                .iter()
                .map(|path| ChangedFile::modified(path.clone()))
                .collect(),
            diff_summary(&repo, &base_sha, &head_a_r1),
            vec![CiResult::failed(&head_a_r1, "./scripts/ci-offline.sh")],
            Vec::new(),
        )
        .expect("review A round 1 evaluates");
    assert_eq!(outcome_a_r1.verdict, ReviewVerdict::RevisionRequired);
    assert_eq!(outcome_a_r1.round, 1);
    assert!(outcome_a_r1
        .violating_paths
        .contains(&"app/widget.txt".to_string()));
    assert!(has_directive(
        &outcome_a_r1,
        RevisionCategory::OutOfScopePath,
        "app/widget.txt"
    ));
    assert!(has_directive(
        &outcome_a_r1,
        RevisionCategory::MissingSkillEvaluation,
        "skills/pitch-critic"
    ));
    assert!(has_directive(
        &outcome_a_r1,
        RevisionCategory::CiFailed,
        "./scripts/ci-offline.sh"
    ));
    assert!(matches!(
        session_a.state(),
        ReviewSessionState::RevisionRequired { round: 1 }
    ));
    assert_eq!(board.status(ISSUE_A), LinearIssueStatus::InReview);
    board.comment(
        ISSUE_A,
        &format!(
            "round 1 rejected with {} actionable directive(s); revision loop \
             opened on the same branch",
            outcome_a_r1.directives.len()
        ),
    );

    // -- Revision window: reopening review must not duplicate work. ------
    let window_request_a = WorkClaimRequest::new(
        ISSUE_A,
        "neon-orchestrator",
        "rehearsal-a-r1",
        vec!["skills/pitch-critic".to_string()],
        600_000,
    )
    .expect("revision window claim request A");
    let window_outcome_a = store
        .try_acquire_claim(
            &window_request_a,
            &EligibilitySnapshot::eligible(ISSUE_A),
            real_now_ms(),
        )
        .expect("revision window claim A evaluates");
    let window_lease_a = window_outcome_a.lease().expect("revision lease A").clone();
    assert_eq!(window_lease_a.owner_id, "neon-orchestrator");

    let selection_window_a = select(&board, &store, real_now_ms());
    assert!(
        selection_window_a.ready.is_empty(),
        "no issue is re-picked during the revision window"
    );
    let excluded_a_window = selection_window_a
        .excluded_issue(ISSUE_A)
        .expect("A excluded during its revision window");
    assert!(
        excluded_a_window
            .reasons
            .contains(&IneligibilityReason::ActiveClaimExists),
        "{:?}",
        excluded_a_window.reasons
    );
    assert!(excluded_a_window
        .reasons
        .contains(&IneligibilityReason::ReviewHandoff));
    assert!(selection_window_a
        .excluded_issue(ISSUE_B)
        .expect("B excluded during A revision")
        .reasons
        .contains(&IneligibilityReason::UnresolvedBlocker {
            blocker_id: ISSUE_A.to_string(),
            blocker_status: LinearIssueStatus::InReview,
        }));

    // Selector-derived duplicate claim is ineligible...
    let dup_snapshot_a = selection_window_a.to_eligibility_snapshot(ISSUE_A);
    let dup_request_a = WorkClaimRequest::new(
        ISSUE_A,
        "other-orchestrator",
        "attempt-a-dup",
        vec!["skills/pitch-critic".to_string()],
        600_000,
    )
    .expect("duplicate claim request A");
    let dup_outcome_a = store
        .try_acquire_claim(&dup_request_a, &dup_snapshot_a, real_now_ms())
        .expect("duplicate claim A evaluates");
    assert!(
        matches!(dup_outcome_a, ClaimOutcome::Ineligible { .. }),
        "{dup_outcome_a:?}"
    );
    // ...and even a forged-eligible duplicate hits the store fence.
    let forged_request_a = WorkClaimRequest::new(
        ISSUE_A,
        "other-orchestrator",
        "attempt-a-dup2",
        vec!["skills/pitch-critic".to_string()],
        600_000,
    )
    .expect("forged duplicate claim request A");
    let forged_outcome_a = store
        .try_acquire_claim(
            &forged_request_a,
            &EligibilitySnapshot::eligible(ISSUE_A),
            real_now_ms(),
        )
        .expect("forged duplicate claim A evaluates");
    match forged_outcome_a {
        ClaimOutcome::AlreadyClaimed {
            holder_owner_id,
            holder_attempt_id,
            ..
        } => {
            assert_eq!(holder_owner_id, "neon-orchestrator");
            assert_eq!(holder_attempt_id, "rehearsal-a-r1");
        }
        other => panic!("expected AlreadyClaimed for duplicate A claim, got {other:?}"),
    }
    let active_window_a = store
        .list_active_claims(real_now_ms())
        .expect("active claims");
    assert_eq!(
        active_window_a
            .iter()
            .filter(|lease| lease.issue_id == ISSUE_A)
            .count(),
        1,
        "exactly one active revision lease exists for A"
    );

    // A second concurrent dispatcher run for A spawns no worktree.
    let evidence_before_a = count_entries(&fixture.root.join("evidence"));
    let worktrees_before_a = worktree_count(&repo);
    let dup_packet_a = dev_packet(
        "pkt-a-dup",
        ISSUE_A,
        DevRole::SkillAuthor,
        &base_sha,
        &["skills/pitch-critic"],
    );
    let dup_dispatch_a = dispatcher
        .dispatch(
            &dup_packet_a,
            &WorkerCommandSpec::shell("true"),
            rx0.clone(),
        )
        .await;
    assert!(
        matches!(
            dup_dispatch_a,
            Err(WorktreeDispatchError::ClaimConflict { .. })
        ),
        "duplicate dispatch must be fenced by the claim store: {dup_dispatch_a:?}"
    );
    assert_eq!(worktree_count(&repo), worktrees_before_a);
    assert_eq!(
        count_entries(&fixture.root.join("evidence")),
        evidence_before_a,
        "no second evidence bundle may be produced for the duplicate"
    );

    let released_window_a = store
        .release_claim(
            ISSUE_A,
            "neon-orchestrator",
            "rehearsal-a-r1",
            window_lease_a.fence_epoch,
            real_now_ms(),
        )
        .expect("release revision window A");
    assert_eq!(released_window_a.status, ClaimStatus::Released);
    board.comment(
        ISSUE_A,
        "revision round 2 resumes on the same branch under a fresh attempt",
    );

    // -- Issue A, round 2: bounded revision, approval, integration. ------
    let packet_a_r2 = dev_packet(
        "pkt-a-r2",
        ISSUE_A,
        DevRole::SkillAuthor,
        &base_sha,
        &["skills/pitch-critic"],
    );
    let report_a_r2 = dispatcher
        .dispatch(
            &packet_a_r2,
            &WorkerCommandSpec::shell(worker_script(BODY_A_ROUND2)),
            rx0.clone(),
        )
        .await
        .expect("dispatch A round 2");
    assert_eq!(report_a_r2.route.model_id, "gpt-6.3-astra");
    assert_eq!(report_a_r2.status, DispatchStatus::Succeeded);
    assert!(report_a_r2.main_checkout_unchanged);
    assert!(!report_a_r2.worktree_path.exists());
    assert!(report_a_r2.evidence.evidence_dir.starts_with(&root_path));
    let head_a_r2 = parse_head_sha(&report_a_r2.evidence.stdout_log);
    assert_eq!(
        recomputed_changed(&repo, &base_sha, &head_a_r2),
        vec!["skills/pitch-critic/skill.json".to_string()]
    );

    let outcome_a_r2 = session_a
        .submit(
            &head_a_r2,
            BRANCH_A,
            vec![ChangedFile::modified("skills/pitch-critic/skill.json")],
            diff_summary(&repo, &base_sha, &head_a_r2),
            vec![CiResult::passed(&head_a_r2, "./scripts/ci-offline.sh")],
            vec![passing_skill_artifact(&head_a_r2)],
        )
        .expect("review A round 2 evaluates");
    assert_eq!(
        outcome_a_r2.verdict,
        ReviewVerdict::ApprovedPendingIntegration
    );
    assert_eq!(outcome_a_r2.round, 2);
    assert!(outcome_a_r2.directives.is_empty());
    assert!(matches!(
        session_a.state(),
        ReviewSessionState::ApprovedPendingIntegration { .. }
    ));
    // Approved is not Done: integration evidence is still required.
    assert_eq!(board.status(ISSUE_A), LinearIssueStatus::InReview);
    let no_evidence_a = session_a
        .mark_complete(None)
        .expect_err("approved A must not complete on review alone");
    assert!(matches!(
        no_evidence_a,
        ReviewError::MissingIntegrationEvidence { .. }
    ));
    board.comment(
        ISSUE_A,
        "round 2 approved pending integration; awaiting merge evidence",
    );

    git(
        &repo,
        &[
            "merge",
            "--no-ff",
            "-q",
            "-m",
            "Merge rehearsal SLA-9001 skill packet",
            &head_a_r2,
        ],
    );
    let merge_a_sha = git(&repo, &["rev-parse", "HEAD"]).trim().to_string();
    assert!(git_ok(
        &repo,
        &["merge-base", "--is-ancestor", &head_a_r2, "development"]
    ));
    assert_eq!(
        std::fs::read_to_string(repo.join("skills/pitch-critic/skill.json"))
            .expect("read integrated skill package"),
        "{\n  \"skill_id\": \"slate.pitch-critic\",\n  \"version\": \"1.2.0\"\n}\n"
    );
    let evidence_a = IntegrationEvidence {
        reviewed_head_sha: head_a_r2.clone(),
        integration_commit_sha: merge_a_sha.clone(),
        target_branch: "development".to_string(),
        verification_ref: format!("rehearsal-merge-sla-9001-{}", &merge_a_sha[..12]),
        pr_ref: Some("rehearsal-pr-sla-9001".to_string()),
    };
    let completed_a = session_a
        .mark_complete(Some(&evidence_a))
        .expect("complete A with integration evidence");
    assert_eq!(completed_a.reviewed_head_sha, head_a_r2);
    assert_eq!(completed_a.integration_commit_sha, merge_a_sha);
    assert_eq!(completed_a.target_branch, "development");
    assert!(matches!(
        session_a.state(),
        ReviewSessionState::Complete { .. }
    ));
    assert!(store
        .active_claim(ISSUE_A, real_now_ms())
        .expect("active claim A")
        .is_none());
    let claims_a_final = store.claims_for_issue(ISSUE_A).expect("final A claims");
    assert_eq!(claims_a_final.len(), 3);
    assert!(claims_a_final
        .iter()
        .all(|lease| lease.status == ClaimStatus::Released));
    board.transition(
        ISSUE_A,
        LinearIssueStatus::Done,
        &format!("integrated as {merge_a_sha} on development; prerequisite released"),
    );

    // -- Phase 3: the completed prerequisite releases Issue B. -----------
    let selection_b = select(&board, &store, real_now_ms());
    assert_eq!(
        selection_b.ready_issue_ids(),
        vec![ISSUE_B],
        "B becomes selectable only once A is Done and integrated"
    );

    // -- Issue B, round 1: Muse Ember worker, rejected by review. -------
    board.transition(
        ISSUE_B,
        LinearIssueStatus::InProgress,
        "Neon orchestrator dispatched the implementation packet to Muse Ember \
         (muse/muse-ember-1.1, high)",
    );
    let packet_b_review = dev_packet(
        "pkt-b",
        ISSUE_B,
        DevRole::Implementation,
        &merge_a_sha,
        &["app/"],
    );
    let mut session_b = ReviewSession::new(
        packet_b_review,
        worker_context("worker-b", "session-b", DevRole::Implementation),
        reviewer_context(),
        ReviewPolicy::default(),
    )
    .expect("review session B");
    let packet_b_r1 = dev_packet(
        "pkt-b-r1",
        ISSUE_B,
        DevRole::Implementation,
        &merge_a_sha,
        &["app"],
    );
    let report_b_r1 = dispatcher
        .dispatch(
            &packet_b_r1,
            &WorkerCommandSpec::shell(worker_script(BODY_B_ROUND1)),
            rx0.clone(),
        )
        .await
        .expect("dispatch B round 1");
    assert_eq!(report_b_r1.route.provider_instance_id, "muse");
    assert_eq!(report_b_r1.route.model_id, "muse-ember-1.1");
    assert_eq!(report_b_r1.route.reasoning_effort, "high");
    assert!(report_b_r1
        .evidence
        .stdout_log
        .contains("model=muse-ember-1.1"));
    assert!(report_b_r1.main_checkout_unchanged);
    assert!(!report_b_r1.worktree_path.exists());
    let head_b_r1 = parse_head_sha(&report_b_r1.evidence.stdout_log);
    let changed_b_r1 = recomputed_changed(&repo, &merge_a_sha, &head_b_r1);
    assert_eq!(
        changed_b_r1,
        vec!["app/widget.txt".to_string(), "crates/evil.txt".to_string()]
    );

    board.transition(
        ISSUE_B,
        LinearIssueStatus::InReview,
        "Muse Ember head submitted for independent Neon review (round 1)",
    );
    let outcome_b_r1 = session_b
        .submit(
            &head_b_r1,
            BRANCH_B,
            changed_b_r1
                .iter()
                .map(|path| ChangedFile::modified(path.clone()))
                .collect(),
            diff_summary(&repo, &merge_a_sha, &head_b_r1),
            vec![CiResult::failed(&head_b_r1, "./scripts/ci-offline.sh")],
            Vec::new(),
        )
        .expect("review B round 1 evaluates");
    assert_eq!(outcome_b_r1.verdict, ReviewVerdict::RevisionRequired);
    assert_eq!(outcome_b_r1.round, 1);
    assert!(outcome_b_r1
        .violating_paths
        .contains(&"crates/evil.txt".to_string()));
    assert!(has_directive(
        &outcome_b_r1,
        RevisionCategory::OutOfScopePath,
        "crates/evil.txt"
    ));
    assert!(has_directive(
        &outcome_b_r1,
        RevisionCategory::CiFailed,
        "./scripts/ci-offline.sh"
    ));
    board.comment(
        ISSUE_B,
        "round 1 rejected; revision loop opened on the same branch",
    );

    // -- B revision window: still no duplicate work. ---------------------
    let window_request_b = WorkClaimRequest::new(
        ISSUE_B,
        "neon-orchestrator",
        "rehearsal-b-r1",
        vec!["app".to_string()],
        600_000,
    )
    .expect("revision window claim request B");
    let window_outcome_b = store
        .try_acquire_claim(
            &window_request_b,
            &EligibilitySnapshot::eligible(ISSUE_B),
            real_now_ms(),
        )
        .expect("revision window claim B evaluates");
    let window_lease_b = window_outcome_b.lease().expect("revision lease B").clone();

    let selection_window_b = select(&board, &store, real_now_ms());
    assert!(selection_window_b.ready.is_empty());
    assert!(selection_window_b
        .excluded_issue(ISSUE_B)
        .expect("B excluded during its revision window")
        .reasons
        .contains(&IneligibilityReason::ActiveClaimExists));
    assert!(selection_window_b
        .excluded_issue(ISSUE_A)
        .expect("A excluded as Done")
        .reasons
        .contains(&IneligibilityReason::NotInReadyStatus {
            status: LinearIssueStatus::Done,
        }));

    let forged_outcome_b = store
        .try_acquire_claim(
            &WorkClaimRequest::new(
                ISSUE_B,
                "other-orchestrator",
                "attempt-b-dup",
                vec!["app".to_string()],
                600_000,
            )
            .expect("forged duplicate claim request B"),
            &EligibilitySnapshot::eligible(ISSUE_B),
            real_now_ms(),
        )
        .expect("forged duplicate claim B evaluates");
    assert!(
        matches!(forged_outcome_b, ClaimOutcome::AlreadyClaimed { .. }),
        "{forged_outcome_b:?}"
    );

    let worktrees_before_b = worktree_count(&repo);
    let dup_dispatch_b = dispatcher
        .dispatch(
            &dev_packet(
                "pkt-b-dup",
                ISSUE_B,
                DevRole::Implementation,
                &merge_a_sha,
                &["app"],
            ),
            &WorkerCommandSpec::shell("true"),
            rx0.clone(),
        )
        .await;
    assert!(
        matches!(
            dup_dispatch_b,
            Err(WorktreeDispatchError::ClaimConflict { .. })
        ),
        "duplicate B dispatch must be fenced: {dup_dispatch_b:?}"
    );
    assert_eq!(worktree_count(&repo), worktrees_before_b);

    let released_window_b = store
        .release_claim(
            ISSUE_B,
            "neon-orchestrator",
            "rehearsal-b-r1",
            window_lease_b.fence_epoch,
            real_now_ms(),
        )
        .expect("release revision window B");
    assert_eq!(released_window_b.status, ClaimStatus::Released);
    board.comment(
        ISSUE_B,
        "revision round 2 resumes on the same branch under a fresh attempt",
    );

    // -- Issue B, round 2: revision, approval, integration, Done. --------
    let report_b_r2 = dispatcher
        .dispatch(
            &dev_packet(
                "pkt-b-r2",
                ISSUE_B,
                DevRole::Implementation,
                &merge_a_sha,
                &["app"],
            ),
            &WorkerCommandSpec::shell(worker_script(BODY_B_ROUND2)),
            rx0.clone(),
        )
        .await
        .expect("dispatch B round 2");
    assert_eq!(report_b_r2.route.model_id, "muse-ember-1.1");
    assert_eq!(report_b_r2.status, DispatchStatus::Succeeded);
    assert!(report_b_r2.main_checkout_unchanged);
    assert!(!report_b_r2.worktree_path.exists());
    assert!(report_b_r2.evidence.evidence_dir.starts_with(&root_path));
    let head_b_r2 = parse_head_sha(&report_b_r2.evidence.stdout_log);
    assert_eq!(
        recomputed_changed(&repo, &merge_a_sha, &head_b_r2),
        vec!["app/widget.txt".to_string()]
    );

    let outcome_b_r2 = session_b
        .submit(
            &head_b_r2,
            BRANCH_B,
            vec![ChangedFile::modified("app/widget.txt")],
            diff_summary(&repo, &merge_a_sha, &head_b_r2),
            vec![CiResult::passed(&head_b_r2, "./scripts/ci-offline.sh")],
            Vec::new(),
        )
        .expect("review B round 2 evaluates");
    assert_eq!(
        outcome_b_r2.verdict,
        ReviewVerdict::ApprovedPendingIntegration
    );
    assert_eq!(outcome_b_r2.round, 2);
    assert!(outcome_b_r2.directives.is_empty());
    assert_eq!(board.status(ISSUE_B), LinearIssueStatus::InReview);
    let no_evidence_b = session_b
        .mark_complete(None)
        .expect_err("approved B must not complete on review alone");
    assert!(matches!(
        no_evidence_b,
        ReviewError::MissingIntegrationEvidence { .. }
    ));
    board.comment(
        ISSUE_B,
        "round 2 approved pending integration; awaiting merge evidence",
    );

    git(
        &repo,
        &[
            "merge",
            "--no-ff",
            "-q",
            "-m",
            "Merge rehearsal SLA-9002 implementation",
            &head_b_r2,
        ],
    );
    let merge_b_sha = git(&repo, &["rev-parse", "HEAD"]).trim().to_string();
    assert!(git_ok(
        &repo,
        &["merge-base", "--is-ancestor", &head_b_r2, "development"]
    ));
    assert_eq!(
        std::fs::read_to_string(repo.join("app/widget.txt")).expect("read integrated widget"),
        "widget-base\nwidget-r2\n"
    );
    let evidence_b = IntegrationEvidence {
        reviewed_head_sha: head_b_r2.clone(),
        integration_commit_sha: merge_b_sha.clone(),
        target_branch: "development".to_string(),
        verification_ref: format!("rehearsal-merge-sla-9002-{}", &merge_b_sha[..12]),
        pr_ref: Some("rehearsal-pr-sla-9002".to_string()),
    };
    let completed_b = session_b
        .mark_complete(Some(&evidence_b))
        .expect("complete B with integration evidence");
    assert_eq!(completed_b.reviewed_head_sha, head_b_r2);
    assert_eq!(completed_b.integration_commit_sha, merge_b_sha);
    assert!(matches!(
        session_b.state(),
        ReviewSessionState::Complete { .. }
    ));
    assert!(store
        .active_claim(ISSUE_B, real_now_ms())
        .expect("active claim B")
        .is_none());
    let claims_b_final = store.claims_for_issue(ISSUE_B).expect("final B claims");
    assert_eq!(claims_b_final.len(), 3);
    assert!(claims_b_final
        .iter()
        .all(|lease| lease.status == ClaimStatus::Released));
    board.transition(
        ISSUE_B,
        LinearIssueStatus::Done,
        &format!("integrated as {merge_b_sha} on development"),
    );

    // -- Final board + isolation guarantees. -----------------------------
    let final_selection = select(&board, &store, real_now_ms());
    assert!(final_selection.ready.is_empty());
    assert_eq!(board.status(ISSUE_A), LinearIssueStatus::Done);
    assert_eq!(board.status(ISSUE_B), LinearIssueStatus::Done);

    let audit_text = board.audit.join("\n");
    for needle in [
        "SLA-9001: Backlog->InProgress",
        "round 1 rejected",
        "approved pending integration",
        "SLA-9001: InReview->Done",
        "SLA-9002: Backlog->InProgress",
        "SLA-9002: InReview->Done",
    ] {
        assert!(
            audit_text.contains(needle),
            "board audit missing {needle:?}:\n{audit_text}"
        );
    }

    assert_eq!(
        worktree_count(&repo),
        1,
        "only the disposable main checkout remains"
    );
    assert!(fixture.root.join("evidence").exists());
    assert!(fixture.root.join("claims.sqlite").exists());

    drop(fixture);
    assert!(
        !root_path.exists(),
        "disposable temp root must be cleaned up on drop: {root_path:?}"
    );

    let real_after = real_repo_snapshot();
    assert_eq!(
        real_after, real_before,
        "the real repository HEAD, status and branch list must be untouched"
    );
}
