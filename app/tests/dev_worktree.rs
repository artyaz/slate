//! SLA-55 acceptance tests: bounded workers in isolated Git worktrees.
//! Every test builds a real disposable local repository (no network),
//! dispatches real OS worker subprocesses, and asserts the main
//! checkout is untouched, worktrees are removed, and evidence remains.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use slate_app::dev_worktree::{
    filter_scrubbed_env, DevModelRoute, DevRole, DevWorkPacket, DispatchStatus, RoleRouteMap,
    WorkerCommandSpec, WorktreeDispatchError, WorktreeDispatcher,
};
use slate_storage::WorkClaimStore;
use tokio::sync::watch;

static SEQ: AtomicU64 = AtomicU64::new(0);

struct TempRoot {
    path: PathBuf,
}

impl TempRoot {
    fn new(label: &str) -> Self {
        let seq = SEQ.fetch_add(1, Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!(
            "slate-sla55-test-{label}-{}-{seq}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("create temp root");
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

fn git(repo: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .stdin(Stdio::null())
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .output()
        .expect("run git");
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// Disposable repo with `crates/a/file.txt` and `crates/b/file.txt`.
struct Fixture {
    _root: TempRoot,
    repo: PathBuf,
    base_sha: String,
}

fn init_repo(label: &str) -> Fixture {
    let root = TempRoot::new(label);
    let repo = root.join("repo");
    std::fs::create_dir_all(repo.join("crates/a")).expect("mkdir a");
    std::fs::create_dir_all(repo.join("crates/b")).expect("mkdir b");
    std::fs::write(repo.join("crates/a/file.txt"), "A-base\n").expect("write a");
    std::fs::write(repo.join("crates/b/file.txt"), "B-base\n").expect("write b");
    std::fs::write(repo.join(".gitignore"), "*.log\n").expect("write gitignore");
    let out = Command::new("git")
        .arg("-C")
        .arg(&repo)
        .args(["init", "-b", "main", "-q"])
        .output()
        .expect("git init");
    assert!(out.status.success(), "git init failed");
    git(
        &repo,
        &["config", "user.email", "sla55-test@example.invalid"],
    );
    git(&repo, &["config", "user.name", "SLA-55 Test"]);
    git(&repo, &["config", "commit.gpgsign", "false"]);
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "base"]);
    let base_sha = git(&repo, &["rev-parse", "HEAD"]).trim().to_string();
    assert_eq!(base_sha.len(), 40);
    Fixture {
        _root: root,
        repo,
        base_sha,
    }
}

fn dispatcher_for(fx: &Fixture, with_claims: bool) -> WorktreeDispatcher {
    let mut d = WorktreeDispatcher::new(&fx.repo)
        .with_roots(fx._root.join("worktrees"), fx._root.join("evidence"));
    if with_claims {
        let store = WorkClaimStore::open_in_memory().expect("claim store");
        d = d.with_claim_store(Arc::new(store));
    }
    d
}

fn packet(
    packet_id: &str,
    issue_id: &str,
    role: DevRole,
    base_sha: &str,
    allowed: &[&str],
    timeout_ms: u64,
) -> DevWorkPacket {
    DevWorkPacket {
        packet_id: packet_id.to_string(),
        issue_id: issue_id.to_string(),
        role,
        base_sha: base_sha.to_string(),
        allowed_paths: allowed.iter().map(|s| (*s).to_string()).collect(),
        denied_tools: vec!["push".to_string()],
        verification_commands: vec!["true".to_string()],
        timeout: Duration::from_millis(timeout_ms),
        max_log_bytes: 64 * 1024,
    }
}

fn idle_cancel() -> (watch::Sender<bool>, watch::Receiver<bool>) {
    watch::channel(false)
}

fn head_of(repo: &Path) -> String {
    git(repo, &["rev-parse", "HEAD"]).trim().to_string()
}

fn porcelain_of(repo: &Path) -> String {
    git(repo, &["status", "--porcelain"])
}

fn worktree_list(repo: &Path) -> Vec<String> {
    git(repo, &["worktree", "list", "--porcelain"])
        .lines()
        .filter(|l| l.starts_with("worktree "))
        .map(ToString::to_string)
        .collect()
}

fn assert_main_untouched(repo: &Path, head_before: &str) {
    assert_eq!(head_of(repo), head_before, "main HEAD changed");
    assert_eq!(porcelain_of(repo), "", "main checkout is dirty");
    // Only the main (linked) worktree remains. First entry is the main one.
    assert_eq!(
        worktree_list(repo).len(),
        1,
        "leftover worktrees: {:?}",
        worktree_list(repo)
    );
}

#[cfg(unix)]
fn assert_owner_only(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(path)
        .expect("stat evidence dir")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o700, "evidence dir {path:?} mode {mode:o}");
}

#[test]
fn default_routes_and_override_guards() {
    let routes = RoleRouteMap::default();
    let skill = routes.route_for(DevRole::SkillAuthor).expect("skill route");
    assert_eq!(skill.model_id, "gpt-6.3-astra");
    assert_eq!(skill.provider_instance_id, "codex");
    assert_eq!(skill.reasoning_effort, "high");
    for role in [
        DevRole::Implementation,
        DevRole::Architecture,
        DevRole::Testing,
        DevRole::Review,
        DevRole::Research,
    ] {
        let r = routes.route_for(role).expect("route");
        assert_eq!(r.model_id, "muse-ember-1.1", "role {role:?}");
        assert_eq!(r.provider_instance_id, "muse");
        assert_eq!(r.reasoning_effort, "high");
    }

    // Empty fields are rejected.
    assert!(DevModelRoute::new("", "muse-ember-1.1", "high").is_err());
    assert!(DevModelRoute::new("muse", "", "high").is_err());
    assert!(DevModelRoute::new("muse", "muse-ember-1.1", "").is_err());

    // Silent cross-provider swaps are rejected in both directions.
    let cross = DevModelRoute::new("codex", "gpt-6.3-astra", "high").expect("route");
    assert!(RoleRouteMap::default()
        .with_override(DevRole::Implementation, cross)
        .is_err());
    let cross_back = DevModelRoute::new("muse", "muse-ember-1.1", "high").expect("route");
    assert!(RoleRouteMap::default()
        .with_override(DevRole::SkillAuthor, cross_back)
        .is_err());

    // An explicit same-family override is accepted.
    let custom = DevModelRoute::new("muse", "muse-ember-2.0", "high").expect("route");
    let routes = RoleRouteMap::default()
        .with_override(DevRole::Implementation, custom)
        .expect("same-family override");
    assert_eq!(
        routes
            .route_for(DevRole::Implementation)
            .expect("route")
            .model_id,
        "muse-ember-2.0"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_unrelated_packets_run_concurrently_without_sharing_writes() {
    let fx = init_repo("concurrent");
    let head_before = head_of(&fx.repo);
    let dispatcher = dispatcher_for(&fx, true);

    let pkt_a = packet(
        "pkt-a",
        "SLA-901",
        DevRole::Implementation,
        &fx.base_sha,
        &["crates/a"],
        15_000,
    );
    let pkt_b = packet(
        "pkt-b",
        "SLA-902",
        DevRole::SkillAuthor,
        &fx.base_sha,
        &["crates/b"],
        15_000,
    );
    let cmd_a = WorkerCommandSpec::shell(
        "printf 'model=%s\\n' \"$SLATE_MODEL_ID\"; \
         printf 'A-change\\n' >> crates/a/file.txt; \
         printf 'A-new\\n' > crates/a/new.txt",
    );
    let cmd_b = WorkerCommandSpec::shell(
        "printf 'model=%s\\n' \"$SLATE_MODEL_ID\"; \
         printf 'B-change\\n' >> crates/b/file.txt",
    );
    let (_tx_a, rx_a) = idle_cancel();
    let (_tx_b, rx_b) = idle_cancel();

    let (rep_a, rep_b) = tokio::join!(
        dispatcher.dispatch(&pkt_a, &cmd_a, rx_a),
        dispatcher.dispatch(&pkt_b, &cmd_b, rx_b),
    );
    let rep_a = rep_a.expect("dispatch A");
    let rep_b = rep_b.expect("dispatch B");

    assert_eq!(rep_a.status, DispatchStatus::Succeeded, "A: {rep_a:?}");
    assert_eq!(rep_b.status, DispatchStatus::Succeeded, "B: {rep_b:?}");

    // Distinct isolated worktrees, both removed afterwards.
    assert_ne!(rep_a.worktree_path, rep_b.worktree_path);
    assert!(!rep_a.worktree_path.exists());
    assert!(!rep_b.worktree_path.exists());

    // Correct routed models.
    assert_eq!(rep_a.route.model_id, "muse-ember-1.1");
    assert_eq!(rep_b.route.model_id, "gpt-6.3-astra");
    assert!(rep_a.evidence.stdout_log.contains("model=muse-ember-1.1"));
    assert!(rep_b.evidence.stdout_log.contains("model=gpt-6.3-astra"));

    // No shared writes: each diff touches only its own scope.
    assert_eq!(
        rep_a.changed_paths,
        vec![
            "crates/a/file.txt".to_string(),
            "crates/a/new.txt".to_string()
        ]
    );
    assert_eq!(rep_b.changed_paths, vec!["crates/b/file.txt".to_string()]);
    assert!(rep_a.evidence.diff.contains("A-change"));
    assert!(rep_a.evidence.diff.contains("A-new"));
    assert!(!rep_a.evidence.diff.contains("B-change"));
    assert!(rep_b.evidence.diff.contains("B-change"));
    assert!(!rep_b.evidence.diff.contains("A-change"));

    // Logs and test evidence captured in the preserved bundle.
    for rep in [&rep_a, &rep_b] {
        let dir = &rep.evidence.evidence_dir;
        assert!(dir.join("stdout.log").exists());
        assert!(dir.join("stderr.log").exists());
        assert!(dir.join("diff.patch").exists());
        assert!(dir.join("status.txt").exists());
        assert_eq!(
            std::fs::read_to_string(dir.join("stdout.log")).expect("read stdout.log"),
            rep.evidence.stdout_log
        );
        assert!(!rep.evidence.verification_output.is_empty());
        assert!(rep
            .evidence
            .verification_output
            .iter()
            .any(|o| o.lines().any(|l| l == "exit_code=0")));
        #[cfg(unix)]
        assert_owner_only(dir);
    }

    assert!(rep_a.main_checkout_unchanged);
    assert!(rep_b.main_checkout_unchanged);
    assert_main_untouched(&fx.repo, &head_before);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancellation_releases_resources_preserves_evidence_and_leaves_main_unchanged() {
    let fx = init_repo("cancel");
    let head_before = head_of(&fx.repo);
    let dispatcher = dispatcher_for(&fx, false);
    let pkt = packet(
        "pkt-cancel",
        "SLA-910",
        DevRole::Implementation,
        &fx.base_sha,
        &["crates/a"],
        30_000,
    );
    // Python worker: progress line, an allowed write, a readiness
    // sentinel next to the repo, then a long sleep. The test waits
    // for the sentinel instead of sleeping a fixed interval, so the
    // cancel always lands after the worker is actually ready.
    let ready_path = fx._root.join("cancel-ready.txt");
    let worker = WorkerCommandSpec::new(
        "python3",
        vec![
            "-u".to_string(),
            "-c".to_string(),
            "import pathlib,sys,time; \
             print('progress-1', flush=True); \
             p=pathlib.Path('crates/a/file.txt'); \
             p.write_text(p.read_text()+'cancel-change\\n'); \
             pathlib.Path(sys.argv[1]).write_text('ready\\n'); \
             time.sleep(30)"
                .to_string(),
            ready_path.to_string_lossy().into_owned(),
        ],
    )
    .expect("worker spec");

    let (tx, rx) = watch::channel(false);
    let canceller = tokio::spawn(async move {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !ready_path.exists() && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(ready_path.exists(), "worker never signalled readiness");
        let _ = tx.send(true);
    });

    let started = Instant::now();
    let report = dispatcher
        .dispatch(&pkt, &worker, rx)
        .await
        .expect("dispatch returns a report on cancel");
    let elapsed = started.elapsed();
    canceller.await.expect("canceller task");

    assert_eq!(report.status, DispatchStatus::Cancelled);
    assert!(elapsed < Duration::from_secs(2), "cancel took {elapsed:?}");
    assert!(report.evidence.stdout_log.contains("progress-1"));
    assert!(report.evidence.diff.contains("cancel-change"));
    assert_eq!(report.changed_paths, vec!["crates/a/file.txt".to_string()]);
    // Evidence bundle preserved on disk.
    assert!(report.evidence.evidence_dir.join("stdout.log").exists());
    assert_eq!(
        std::fs::read_to_string(report.evidence.evidence_dir.join("diff.patch"))
            .expect("read diff.patch"),
        report.evidence.diff
    );
    // Worktree released.
    assert!(!report.worktree_path.exists());
    assert!(report.main_checkout_unchanged);
    assert_main_untouched(&fx.repo, &head_before);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn timeout_kills_worker_and_removes_worktree() {
    let fx = init_repo("timeout");
    let head_before = head_of(&fx.repo);
    let dispatcher = dispatcher_for(&fx, false);
    let pkt = packet(
        "pkt-timeout",
        "SLA-911",
        DevRole::Research,
        &fx.base_sha,
        &["crates/a"],
        300,
    );
    let cmd = WorkerCommandSpec::shell(
        "printf 'before-sleep\\n'; printf 'T\\n' >> crates/a/file.txt; sleep 30",
    );
    let (_tx, rx) = idle_cancel();
    let started = Instant::now();
    let report = dispatcher
        .dispatch(&pkt, &cmd, rx)
        .await
        .expect("dispatch returns a report on timeout");
    assert!(started.elapsed() < Duration::from_secs(5));

    assert_eq!(report.status, DispatchStatus::TimedOut);
    assert!(report.evidence.stdout_log.contains("before-sleep"));
    assert!(!report.worktree_path.exists());
    assert!(report.main_checkout_unchanged);
    assert_main_untouched(&fx.repo, &head_before);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn out_of_scope_write_is_scope_violation_with_evidence_preserved() {
    let fx = init_repo("scope");
    let head_before = head_of(&fx.repo);
    let dispatcher = dispatcher_for(&fx, false);
    let pkt = packet(
        "pkt-scope",
        "SLA-912",
        DevRole::Testing,
        &fx.base_sha,
        &["crates/a"],
        15_000,
    );
    let cmd = WorkerCommandSpec::shell(
        "printf 'EVIL\\n' >> crates/b/file.txt; \
         printf 'OK\\n' >> crates/a/file.txt",
    );
    let (_tx, rx) = idle_cancel();
    let report = dispatcher
        .dispatch(&pkt, &cmd, rx)
        .await
        .expect("dispatch returns a report on scope violation");

    match &report.status {
        DispatchStatus::ScopeViolation { violating_paths } => {
            assert_eq!(violating_paths, &vec!["crates/b/file.txt".to_string()]);
        }
        other => panic!("expected ScopeViolation, got {other:?}"),
    }
    assert_eq!(
        report.violating_paths,
        vec!["crates/b/file.txt".to_string()]
    );
    assert!(report.evidence.diff.contains("EVIL"));
    assert!(report.evidence.evidence_dir.join("diff.patch").exists());
    assert!(!report.worktree_path.exists());
    assert!(report.main_checkout_unchanged);
    assert_main_untouched(&fx.repo, &head_before);
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn symlink_escaping_worktree_is_scope_violation() {
    let fx = init_repo("symlink");
    let head_before = head_of(&fx.repo);
    let dispatcher = dispatcher_for(&fx, false);
    let pkt = packet(
        "pkt-link",
        "SLA-913",
        DevRole::Implementation,
        &fx.base_sha,
        &["crates/a"],
        15_000,
    );
    let cmd = WorkerCommandSpec::shell("ln -s /etc crates/a/escape-link");
    let (_tx, rx) = idle_cancel();
    let report = dispatcher
        .dispatch(&pkt, &cmd, rx)
        .await
        .expect("dispatch returns a report");
    match &report.status {
        DispatchStatus::ScopeViolation { violating_paths } => {
            assert!(
                violating_paths.contains(&"crates/a/escape-link".to_string()),
                "violating: {violating_paths:?}"
            );
        }
        other => panic!("expected ScopeViolation, got {other:?}"),
    }
    assert!(!report.worktree_path.exists());
    assert_main_untouched(&fx.repo, &head_before);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn overlapping_scopes_are_fenced_by_claim_store() {
    let fx = init_repo("fence");
    let head_before = head_of(&fx.repo);
    let dispatcher = dispatcher_for(&fx, true);
    let pkt1 = packet(
        "pkt-first",
        "SLA-920",
        DevRole::Implementation,
        &fx.base_sha,
        &["crates/a"],
        30_000,
    );
    let pkt2 = packet(
        "pkt-second",
        "SLA-921",
        DevRole::Implementation,
        &fx.base_sha,
        &["crates/a/file.txt"],
        5_000,
    );
    let sleepy = WorkerCommandSpec::shell("printf 'start\\n'; sleep 30");
    let quick = WorkerCommandSpec::shell("true");
    let (tx, rx) = watch::channel(false);
    let d1 = dispatcher.clone();
    let first = tokio::spawn(async move { d1.dispatch(&pkt1, &sleepy, rx).await });

    // Give the first dispatch time to acquire its claim and spawn.
    tokio::time::sleep(Duration::from_millis(500)).await;

    let (_tx2, rx2) = idle_cancel();
    let second = dispatcher.dispatch(&pkt2, &quick, rx2).await;
    assert!(
        matches!(second, Err(WorktreeDispatchError::ClaimConflict { .. })),
        "expected ClaimConflict, got {second:?}"
    );

    let _ = tx.send(true);
    let first_report = first
        .await
        .expect("first task")
        .expect("first dispatch report");
    assert_eq!(first_report.status, DispatchStatus::Cancelled);
    assert_main_untouched(&fx.repo, &head_before);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unknown_base_sha_and_traversal_rejected_before_any_worktree() {
    let fx = init_repo("reject");
    let head_before = head_of(&fx.repo);
    let dispatcher = dispatcher_for(&fx, false);
    let cmd = WorkerCommandSpec::shell("true");
    let (_tx, rx) = idle_cancel();

    // Unknown (well-formed hex) pinned SHA.
    let unknown = "f".repeat(40);
    let pkt = packet(
        "pkt-unknown",
        "SLA-930",
        DevRole::Implementation,
        &unknown,
        &["crates/a"],
        5_000,
    );
    let err = dispatcher.dispatch(&pkt, &cmd, rx.clone()).await;
    assert!(
        matches!(err, Err(WorktreeDispatchError::UnknownBaseSha { .. })),
        "got {err:?}"
    );

    // Non-hex base_sha.
    let pkt = packet(
        "pkt-badsha",
        "SLA-930",
        DevRole::Implementation,
        "not-hex",
        &["crates/a"],
        5_000,
    );
    let err = dispatcher.dispatch(&pkt, &cmd, rx.clone()).await;
    assert!(
        matches!(err, Err(WorktreeDispatchError::InvalidBaseSha { .. })),
        "got {err:?}"
    );

    // Traversal, absolute, and separator-smuggling allowed paths.
    for bad in [
        "../escape",
        "crates/../escape",
        "/tmp/escape",
        "crates/a\u{2028}x",
    ] {
        let pkt = packet(
            "pkt-badpath",
            "SLA-931",
            DevRole::Implementation,
            &fx.base_sha,
            &[bad],
            5_000,
        );
        let err = dispatcher.dispatch(&pkt, &cmd, rx.clone()).await;
        assert!(
            matches!(err, Err(WorktreeDispatchError::InvalidAllowedPath { .. })),
            "path {bad:?} got {err:?}"
        );
    }

    assert_eq!(worktree_list(&fx.repo).len(), 1);
    assert_main_untouched(&fx.repo, &head_before);
}

#[test]
fn scrubbed_env_filter_keeps_only_allowlisted_names() {
    // Synthetic ambient map: only allowlisted names survive. Keys are
    // built at runtime; no credential-shaped literals in source.
    let token_key = format!("{}_TOKEN", "SLATE55_EXAMPLE");
    let filtered = filter_scrubbed_env([
        ("PATH".to_string(), "/usr/bin:/bin".to_string()),
        ("HOME".to_string(), "/home/tester".to_string()),
        ("SSH_AUTH_SOCK".to_string(), "/tmp/agent.sock".to_string()),
        (token_key, "sentinel-value".to_string()),
        (
            format!("{}_API_KEY", "SLATE_PROVIDER"),
            "sentinel-value".to_string(),
        ),
    ]);
    let names: Vec<&str> = filtered.iter().map(|(k, _)| k.as_str()).collect();
    assert_eq!(names, vec!["PATH", "HOME"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn worker_environment_is_scrubbed_of_sensitive_variables() {
    let fx = init_repo("scrub");
    let head_before = head_of(&fx.repo);
    // Inject a synthetic ambient environment instead of mutating the
    // global process environment (which would race concurrent tests).
    // Runtime-built sentinel; never a credential literal in source.
    let sentinel = format!("sentinel-{}-value", "do-not-leak");
    let token_key = format!("{}_TOKEN", "SLATE55_EXAMPLE");
    let mut ambient: BTreeMap<String, String> = BTreeMap::new();
    let path_value = std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_string());
    ambient.insert("PATH".to_string(), path_value);
    ambient.insert("HOME".to_string(), "/home/tester".to_string());
    ambient.insert(format!("{}_API_KEY", "SLATE_PROVIDER"), sentinel.clone());
    ambient.insert(token_key.clone(), sentinel.clone());
    ambient.insert(
        "SSH_AUTH_SOCK".to_string(),
        "/tmp/slate-test-agent.sock".to_string(),
    );
    ambient.insert(
        "GPG_AGENT_INFO".to_string(),
        "/tmp/slate-test-gpg.sock".to_string(),
    );
    let dispatcher = dispatcher_for(&fx, false).with_ambient_env(ambient);

    let pkt = packet(
        "pkt-scrub",
        "SLA-940",
        DevRole::Architecture,
        &fx.base_sha,
        &["crates/a"],
        15_000,
    );
    let api_key_name = format!("{}_API_KEY", "SLATE_PROVIDER");
    let script = format!(
        "printf 'key=%s token=%s ssh=%s gpg=%s model=%s wt=%s allowed=%s\\n' \
         \"${{{api_key_name}:-ABSENT}}\" \"${{{token_key}:-ABSENT}}\" \
         \"${{SSH_AUTH_SOCK:-ABSENT}}\" \"${{GPG_AGENT_INFO:-ABSENT}}\" \
         \"$SLATE_MODEL_ID\" \"$SLATE_WORKTREE_DIR\" \"$SLATE_ALLOWED_PATHS\"; \
         printf 'A\\n' >> crates/a/file.txt"
    );
    let cmd = WorkerCommandSpec::shell(script);
    let (_tx, rx) = idle_cancel();
    let report = dispatcher
        .dispatch(&pkt, &cmd, rx)
        .await
        .expect("dispatch report");

    assert_eq!(report.status, DispatchStatus::Succeeded, "{report:?}");
    assert!(!report.evidence.stdout_log.contains(&sentinel));
    assert!(report.evidence.stdout_log.contains("key=ABSENT"));
    assert!(report.evidence.stdout_log.contains("token=ABSENT"));
    assert!(report.evidence.stdout_log.contains("ssh=ABSENT"));
    assert!(report.evidence.stdout_log.contains("gpg=ABSENT"));
    assert!(report.evidence.stdout_log.contains("model=muse-ember-1.1"));
    assert!(report.evidence.stdout_log.contains("allowed=crates/a"));
    assert_main_untouched(&fx.repo, &head_before);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failing_worker_and_failing_verification_are_failed_not_succeeded() {
    let fx = init_repo("failed");
    let head_before = head_of(&fx.repo);
    let dispatcher = dispatcher_for(&fx, false);

    // Worker exits non-zero.
    let pkt = packet(
        "pkt-fail",
        "SLA-950",
        DevRole::Review,
        &fx.base_sha,
        &["crates/a"],
        15_000,
    );
    let cmd = WorkerCommandSpec::shell("printf 'boom\\n' >&2; exit 3");
    let (_tx, rx) = idle_cancel();
    let report = dispatcher.dispatch(&pkt, &cmd, rx).await.expect("report");
    assert_eq!(report.status, DispatchStatus::Failed { exit_code: Some(3) });
    assert!(report.evidence.stderr_log.contains("boom"));
    assert!(!report.worktree_path.exists());

    // Worker succeeds but a verification command fails.
    let mut pkt2 = packet(
        "pkt-vfail",
        "SLA-951",
        DevRole::Review,
        &fx.base_sha,
        &["crates/a"],
        15_000,
    );
    pkt2.verification_commands = vec!["false".to_string()];
    let cmd2 = WorkerCommandSpec::shell("printf 'V\\n' >> crates/a/file.txt");
    let (_tx2, rx2) = idle_cancel();
    let report2 = dispatcher
        .dispatch(&pkt2, &cmd2, rx2)
        .await
        .expect("report");
    assert_eq!(
        report2.status,
        DispatchStatus::Failed { exit_code: Some(0) }
    );
    assert!(!report2.evidence.verification_output.is_empty());
    assert!(!report2.worktree_path.exists());

    assert_main_untouched(&fx.repo, &head_before);
}

#[test]
fn packet_and_issue_ids_with_separators_or_parent_refs_are_rejected() {
    let sha = "a".repeat(40);
    for bad in ["../escape", "a/b", "a\\b", "..", "."] {
        let pkt = packet(
            bad,
            "SLA-960",
            DevRole::Implementation,
            &sha,
            &["crates/a"],
            5_000,
        );
        assert!(
            pkt.validate().is_err(),
            "packet_id {bad:?} must be rejected"
        );
        let pkt = packet(
            "pkt-ok",
            bad,
            DevRole::Implementation,
            &sha,
            &["crates/a"],
            5_000,
        );
        assert!(pkt.validate().is_err(), "issue_id {bad:?} must be rejected");
    }
    let ok = packet(
        "pkt-ok",
        "SLA-960",
        DevRole::Implementation,
        &sha,
        &["crates/a"],
        5_000,
    );
    assert!(ok.validate().is_ok());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_failing_verification_among_passing_fails_the_dispatch() {
    let fx = init_repo("vmixed");
    let head_before = head_of(&fx.repo);
    let dispatcher = dispatcher_for(&fx, false);
    let mut pkt = packet(
        "pkt-vmixed",
        "SLA-961",
        DevRole::Implementation,
        &fx.base_sha,
        &["crates/a"],
        15_000,
    );
    pkt.verification_commands = vec!["true".to_string(), "false".to_string()];
    let cmd = WorkerCommandSpec::shell("printf 'V\\n' >> crates/a/file.txt");
    let (_tx, rx) = idle_cancel();
    let report = dispatcher.dispatch(&pkt, &cmd, rx).await.expect("report");
    assert_eq!(
        report.status,
        DispatchStatus::Failed { exit_code: Some(0) },
        "{report:?}"
    );
    assert_eq!(report.evidence.verification_output.len(), 2);
    assert_main_untouched(&fx.repo, &head_before);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nonexistent_worker_executable_cleans_up_worktree() {
    let fx = init_repo("spawnfail");
    let head_before = head_of(&fx.repo);
    let dispatcher = dispatcher_for(&fx, false);
    let pkt = packet(
        "pkt-spawnfail",
        "SLA-962",
        DevRole::Implementation,
        &fx.base_sha,
        &["crates/a"],
        5_000,
    );
    let cmd = WorkerCommandSpec::new("/nonexistent/slate-no-such-worker-xyz", vec![])
        .expect("worker spec");
    let (_tx, rx) = idle_cancel();
    let err = dispatcher.dispatch(&pkt, &cmd, rx).await;
    assert!(
        matches!(err, Err(WorktreeDispatchError::WorkerSpawn { .. })),
        "got {err:?}"
    );
    assert_eq!(
        worktree_list(&fx.repo).len(),
        1,
        "orphan worktree left behind"
    );
    assert_main_untouched(&fx.repo, &head_before);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn gitignored_out_of_scope_file_is_scope_violation() {
    let fx = init_repo("ignored");
    let head_before = head_of(&fx.repo);
    let dispatcher = dispatcher_for(&fx, false);
    let pkt = packet(
        "pkt-ignored",
        "SLA-963",
        DevRole::Testing,
        &fx.base_sha,
        &["crates/a"],
        15_000,
    );
    // `*.log` is gitignored in the fixture repo; writing one under
    // crates/b is out of scope and must still be caught.
    let cmd = WorkerCommandSpec::shell("printf 'ignored\\n' > crates/b/evil.log");
    let (_tx, rx) = idle_cancel();
    let report = dispatcher.dispatch(&pkt, &cmd, rx).await.expect("report");
    match &report.status {
        DispatchStatus::ScopeViolation { violating_paths } => {
            assert!(
                violating_paths.contains(&"crates/b/evil.log".to_string()),
                "violating: {violating_paths:?}"
            );
        }
        other => panic!("expected ScopeViolation, got {other:?}"),
    }
    assert!(!report.worktree_path.exists());
    assert_main_untouched(&fx.repo, &head_before);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn corrupted_git_file_inside_worktree_fails_audit() {
    let fx = init_repo("corruptgit");
    let head_before = head_of(&fx.repo);
    let dispatcher = dispatcher_for(&fx, false);
    let pkt = packet(
        "pkt-corrupt",
        "SLA-964",
        DevRole::Implementation,
        &fx.base_sha,
        &["crates/a"],
        15_000,
    );
    let cmd = WorkerCommandSpec::shell(
        "printf 'X\\n' >> crates/a/file.txt; rm -f .git; printf 'garbage\\n' > .git",
    );
    let (_tx, rx) = idle_cancel();
    let report = dispatcher.dispatch(&pkt, &cmd, rx).await.expect("report");
    assert_eq!(
        report.status,
        DispatchStatus::Failed { exit_code: Some(0) },
        "{report:?}"
    );
    assert!(report.evidence.diff.contains("audit failed"));
    assert!(!report.worktree_path.exists());
    assert_main_untouched(&fx.repo, &head_before);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn multibyte_utf8_diff_truncation_does_not_panic() {
    let fx = init_repo("utf8");
    let head_before = head_of(&fx.repo);
    let dispatcher = dispatcher_for(&fx, false);
    let mut pkt = packet(
        "pkt-utf8",
        "SLA-965",
        DevRole::Implementation,
        &fx.base_sha,
        &["crates/a"],
        15_000,
    );
    // Small caps force diff truncation; 'é' is two bytes in UTF-8, so
    // a byte-index truncate would land mid-character and panic.
    pkt.max_log_bytes = 64;
    let worker = WorkerCommandSpec::new(
        "python3",
        vec![
            "-c".to_string(),
            "import pathlib; pathlib.Path('crates/a/file.txt').write_text('é'*1000)".to_string(),
        ],
    )
    .expect("worker spec");
    let (_tx, rx) = idle_cancel();
    let report = dispatcher
        .dispatch(&pkt, &worker, rx)
        .await
        .expect("report");
    assert_eq!(report.status, DispatchStatus::Succeeded, "{report:?}");
    assert!(
        report.evidence.diff.len() <= 64 * 4,
        "diff len {} exceeds cap",
        report.evidence.diff.len()
    );
    assert_main_untouched(&fx.repo, &head_before);
}
