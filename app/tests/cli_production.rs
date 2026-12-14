//! End-to-end acceptance tests for the noninteractive production
//! commands (`start`, `inspect`, `cancel`, `resume`) plus the legacy
//! `smoke` command. Every run spawns the real `slate-app` binary with
//! stdin nulled, in an isolated temp directory.

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

static SEQ: AtomicU64 = AtomicU64::new(0);

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("app dir has a parent")
        .to_path_buf()
}

fn offline_policy() -> PathBuf {
    repo_root().join("docs/specs/examples/run-policy.offline.json")
}

fn live_policy() -> PathBuf {
    repo_root().join("docs/specs/examples/run-policy.live-capped.json")
}

fn snapshot() -> PathBuf {
    repo_root().join("fixtures/last-drop/project-directory.json")
}

/// One isolated workspace: brief, storage, and output directories.
struct Workspace {
    root: PathBuf,
    brief: PathBuf,
    storage: PathBuf,
    output: PathBuf,
}

impl Workspace {
    fn new(label: &str) -> Self {
        let seq = SEQ.fetch_add(1, Ordering::SeqCst);
        let root =
            std::env::temp_dir().join(format!("slate-cli-{label}-{}-{seq}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create workspace");
        let brief = root.join("brief.json");
        std::fs::write(
            &brief,
            "{\"title\":\"The Last Drop\",\"premise\":\"A blue bead lands in a basin and a flower opens.\",\"project_id\":\"proj:last-drop-world\",\"short_id\":\"short:last-drop\"}",
        )
        .expect("write brief");
        Self {
            storage: root.join("storage"),
            output: root.join("out"),
            brief,
            root,
        }
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.root.join(relative)
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// Runs the compiled binary with stdin nulled (never interactive).
fn run(args: &[&str], envs: &[(&str, &str)]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_slate-app"));
    command
        .args(args)
        .stdin(Stdio::null())
        .env_remove("SLATE_PROVIDER_API_KEY")
        .env_remove("SLATE_STORAGE_DIR")
        .env_remove("SLATE_RUN_MODE");
    for (key, value) in envs {
        command.env(key, value);
    }
    command.output().expect("run slate-app binary")
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn code(out: &Output) -> i32 {
    out.status.code().expect("exit code present")
}

/// Extracts the first `"key": "value"` string field from JSON text.
fn field<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    let needle = format!("\"{key}\": \"");
    let start = text.find(&needle)? + needle.len();
    let rest = &text[start..];
    let end = rest.find('"')?;
    Some(&rest[..end])
}

/// Asserts `"key": "value"` appears in the JSON text.
fn assert_field(text: &str, key: &str, value: &str) {
    assert_eq!(field(text, key), Some(value), "field {key} in: {text}");
}

/// Asserts a JSON array field contains `"value"` before its close.
fn assert_array_contains(text: &str, key: &str, value: &str) {
    let needle = format!("\"{key}\": [");
    let start = text
        .find(&needle)
        .unwrap_or_else(|| panic!("array {key} in: {text}"));
    let rest = &text[start..];
    let end = rest.find(']').expect("array close");
    assert!(
        rest[..end].contains(&format!("\"{value}\"")),
        "array {key} should contain {value}: {}",
        &rest[..end]
    );
}

/// Asserts a JSON array field does not contain `"value"`.
fn assert_array_excludes(text: &str, key: &str, value: &str) {
    let needle = format!("\"{key}\": [");
    let start = text
        .find(&needle)
        .unwrap_or_else(|| panic!("array {key} in: {text}"));
    let rest = &text[start..];
    let end = rest.find(']').expect("array close");
    assert!(
        !rest[..end].contains(&format!("\"{value}\"")),
        "array {key} should not contain {value}: {}",
        &rest[..end]
    );
}

fn start_args(ws: &Workspace, run_id: &str, policy: &Path) -> Vec<String> {
    vec![
        "start".to_string(),
        "--brief".to_string(),
        ws.brief.to_string_lossy().into_owned(),
        "--project-snapshot".to_string(),
        snapshot().to_string_lossy().into_owned(),
        "--policy".to_string(),
        policy.to_string_lossy().into_owned(),
        "--output".to_string(),
        ws.output.to_string_lossy().into_owned(),
        "--storage-dir".to_string(),
        ws.storage.to_string_lossy().into_owned(),
        "--run-id".to_string(),
        run_id.to_string(),
    ]
}

fn run_flags(args: &[String], envs: &[(&str, &str)]) -> Output {
    let refs: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
    run(&refs, envs)
}

#[test]
fn happy_path_start_then_inspect() {
    let ws = Workspace::new("happy");
    let out = run_flags(&start_args(&ws, "run-happy-1", &offline_policy()), &[]);
    assert_eq!(code(&out), 0, "start failed: {}", stdout(&out));
    let text = stdout(&out);
    assert_field(&text, "status", "Succeeded");
    assert_field(&text, "run_id", "run-happy-1");
    for stage in ["plan", "assets", "render", "audio", "package"] {
        assert!(
            text.contains(&format!("\"stage\": \"{stage}\"")),
            "stage {stage} in manifest: {text}"
        );
        assert_array_contains(&text, "completed_stages", stage);
        assert_array_contains(&text, "executed_stages", stage);
    }
    // Five distinct verified artifact hashes in the manifest summary.
    let hash_count = text.matches("\"hash\": \"").count();
    assert_eq!(hash_count, 5, "expected 5 stage hashes: {text}");

    let manifest_path = ws.output.join("run-happy-1.manifest.json");
    assert!(manifest_path.exists(), "manifest file written");
    let manifest = std::fs::read_to_string(&manifest_path).unwrap();
    assert_field(&manifest, "status", "Succeeded");
    assert_eq!(manifest.matches("\"hash\": \"").count(), 5);
    for stage in ["plan", "assets", "render", "audio", "package"] {
        assert!(
            ws.output
                .join(format!("run-happy-1-{stage}.output.json"))
                .exists(),
            "fixture output for {stage} written"
        );
    }

    let insp = run(
        &[
            "inspect",
            "--run-id",
            "run-happy-1",
            "--storage-dir",
            ws.storage.to_str().unwrap(),
        ],
        &[],
    );
    assert_eq!(code(&insp), 0, "inspect failed: {}", stdout(&insp));
    let text = stdout(&insp);
    assert_field(&text, "status", "Succeeded");
    assert_field(&text, "project_id", "proj:last-drop-world");
    assert_field(&text, "short_id", "short:last-drop");
    assert!(text.contains("\"can_resume\": false"), "inspect: {text}");
    assert!(
        text.matches("\"verified\": true").count() >= 10,
        "all artifacts verified: {text}"
    );
    assert!(
        field(&text, "manifest_path").is_some(),
        "manifest path reported: {text}"
    );
}

#[test]
fn live_capped_policy_also_runs_unattended() {
    let ws = Workspace::new("live");
    let out = run_flags(&start_args(&ws, "run-live-1", &live_policy()), &[]);
    assert_eq!(code(&out), 0, "live-capped start failed: {}", stdout(&out));
    assert_field(&stdout(&out), "policy_mode", "live-capped");
    assert!(ws.output.join("run-live-1.manifest.json").exists());
}

#[test]
fn recoverable_failure_then_resume_reuses_verified_stages() {
    let ws = Workspace::new("resume");
    let mut args = start_args(&ws, "run-fail-1", &offline_policy());
    args.push("--fail-at-stage".to_string());
    args.push("render".to_string());
    let out = run_flags(&args, &[]);
    assert_eq!(
        code(&out),
        10,
        "recoverable exit expected: {}",
        stdout(&out)
    );
    let text = stdout(&out);
    assert_field(&text, "status", "RecoverableFailure");
    assert_field(&text, "failed_stage", "render");
    assert!(text.contains("\"recoverable\": true"), "report: {text}");
    assert!(text.contains("\"can_resume\": true"), "report: {text}");
    assert_field(&text, "next_action", "resume");
    assert_array_contains(&text, "completed_stage_names", "plan");
    assert_array_contains(&text, "completed_stage_names", "assets");
    assert_array_excludes(&text, "completed_stage_names", "render");
    assert!(
        !ws.output.join("run-fail-1.manifest.json").exists(),
        "no manifest on recoverable failure"
    );

    let insp = run(
        &[
            "inspect",
            "--run-id",
            "run-fail-1",
            "--storage-dir",
            ws.storage.to_str().unwrap(),
        ],
        &[],
    );
    assert_eq!(code(&insp), 0);
    let text = stdout(&insp);
    assert_field(&text, "status", "RecoverableFailure");
    assert!(text.contains("\"can_resume\": true"), "inspect: {text}");

    // Resume without --policy/--output: pinned copies drive it.
    let resumed = run(
        &[
            "resume",
            "--run-id",
            "run-fail-1",
            "--storage-dir",
            ws.storage.to_str().unwrap(),
        ],
        &[],
    );
    assert_eq!(code(&resumed), 0, "resume failed: {}", stdout(&resumed));
    let text = stdout(&resumed);
    assert_field(&text, "status", "Succeeded");
    assert_array_contains(&text, "reused_stages", "plan");
    assert_array_contains(&text, "reused_stages", "assets");
    assert_array_excludes(&text, "reused_stages", "render");
    for stage in ["render", "audio", "package"] {
        assert_array_contains(&text, "executed_stages", stage);
    }
    assert_array_excludes(&text, "executed_stages", "plan");
    assert!(ws.output.join("run-fail-1.manifest.json").exists());
}

#[test]
fn damaged_artifact_is_regenerated_on_resume() {
    let ws = Workspace::new("damaged");
    let mut args = start_args(&ws, "run-dmg-1", &offline_policy());
    args.push("--fail-at-stage".to_string());
    args.push("render".to_string());
    assert_eq!(code(&run_flags(&args, &[])), 10);

    // Corrupt the verified plan blob between failure and resume.
    let insp = run(
        &[
            "inspect",
            "--run-id",
            "run-dmg-1",
            "--storage-dir",
            ws.storage.to_str().unwrap(),
        ],
        &[],
    );
    let text = stdout(&insp);
    let plan_hash = field(&text, "hash")
        .expect("plan hash in inspect")
        .to_string();
    let blob = ws.storage.join("artifacts").join("blobs").join(&plan_hash);
    assert!(blob.exists(), "plan blob exists at {blob:?}");
    std::fs::write(&blob, b"corrupted-bytes!").unwrap();

    let resumed = run(
        &[
            "resume",
            "--run-id",
            "run-dmg-1",
            "--storage-dir",
            ws.storage.to_str().unwrap(),
        ],
        &[],
    );
    assert_eq!(code(&resumed), 0, "resume failed: {}", stdout(&resumed));
    let text = stdout(&resumed);
    assert_array_contains(&text, "executed_stages", "plan");
    assert_array_excludes(&text, "reused_stages", "plan");
    assert_array_contains(&text, "reused_stages", "assets");

    // Regeneration reproduces the same deterministic hash.
    let manifest = std::fs::read_to_string(ws.output.join("run-dmg-1.manifest.json")).unwrap();
    assert!(
        manifest.contains(&format!("\"hash\": \"{plan_hash}\"")),
        "regenerated plan hash matches original: {manifest}"
    );
    let insp = run(
        &[
            "inspect",
            "--run-id",
            "run-dmg-1",
            "--storage-dir",
            ws.storage.to_str().unwrap(),
        ],
        &[],
    );
    assert_field(&stdout(&insp), "status", "Succeeded");
}

#[test]
fn cancel_then_resume_is_refused_and_artifacts_survive() {
    let ws = Workspace::new("cancel");
    let mut args = start_args(&ws, "run-cancel-1", &offline_policy());
    args.push("--fail-at-stage".to_string());
    args.push("audio".to_string());
    assert_eq!(code(&run_flags(&args, &[])), 10);

    let insp = run(
        &[
            "inspect",
            "--run-id",
            "run-cancel-1",
            "--storage-dir",
            ws.storage.to_str().unwrap(),
        ],
        &[],
    );
    let plan_hash = field(&stdout(&insp), "hash")
        .expect("plan hash")
        .to_string();
    let blob = ws.storage.join("artifacts").join("blobs").join(&plan_hash);
    assert!(blob.exists());

    let cancelled = run(
        &[
            "cancel",
            "--run-id",
            "run-cancel-1",
            "--storage-dir",
            ws.storage.to_str().unwrap(),
            "--reason",
            "operator stopped the run",
        ],
        &[],
    );
    assert_eq!(code(&cancelled), 0, "cancel failed: {}", stdout(&cancelled));
    assert_field(&stdout(&cancelled), "status", "Cancelled");

    // Idempotent second cancel still succeeds.
    let again = run(
        &[
            "cancel",
            "--run-id",
            "run-cancel-1",
            "--storage-dir",
            ws.storage.to_str().unwrap(),
        ],
        &[],
    );
    assert_eq!(code(&again), 0);

    let insp = run(
        &[
            "inspect",
            "--run-id",
            "run-cancel-1",
            "--storage-dir",
            ws.storage.to_str().unwrap(),
        ],
        &[],
    );
    let text = stdout(&insp);
    assert_field(&text, "status", "Cancelled");
    assert!(text.contains("\"can_resume\": false"), "inspect: {text}");
    assert!(blob.exists(), "verified artifact preserved after cancel");

    let resumed = run(
        &[
            "resume",
            "--run-id",
            "run-cancel-1",
            "--storage-dir",
            ws.storage.to_str().unwrap(),
        ],
        &[],
    );
    assert_eq!(
        code(&resumed),
        4,
        "resume of cancelled run refused: {}",
        stdout(&resumed)
    );
    assert!(blob.exists(), "artifact untouched by refused resume");
    assert!(!ws.output.join("run-cancel-1.manifest.json").exists());
}

#[test]
fn validation_and_policy_failures_have_specific_exits_and_never_leak() {
    let ws = Workspace::new("invalid");
    // Sentinel built from fragments so no secret-like literal is stored.
    let sentinel = ["sent", "inel-not-a-real-key-42"].concat();
    let sentinel_ref = sentinel.as_str();

    // Missing brief -> 2, no leak.
    let mut args = start_args(&ws, "run-bad-1", &offline_policy());
    args[2] = ws.path("missing-brief.json").to_string_lossy().into_owned();
    let out = run_flags(&args, &[("SLATE_PROVIDER_API_KEY", sentinel_ref)]);
    assert_eq!(code(&out), 2, "missing brief: {}", stdout(&out));
    assert_no_leak(&out, sentinel_ref);

    // Empty brief -> 2.
    let empty_brief = ws.path("empty-brief.json");
    std::fs::write(&empty_brief, "").unwrap();
    let mut args = start_args(&ws, "run-bad-2", &offline_policy());
    args[2] = empty_brief.to_string_lossy().into_owned();
    let out = run_flags(&args, &[("SLATE_PROVIDER_API_KEY", sentinel_ref)]);
    assert_eq!(code(&out), 2, "empty brief: {}", stdout(&out));
    assert_no_leak(&out, sentinel_ref);

    // Malformed brief JSON -> 2.
    let bad_brief = ws.path("bad-brief.json");
    std::fs::write(&bad_brief, "{\"premise\": ").unwrap();
    let mut args = start_args(&ws, "run-bad-3", &offline_policy());
    args[2] = bad_brief.to_string_lossy().into_owned();
    let out = run_flags(&args, &[("SLATE_PROVIDER_API_KEY", sentinel_ref)]);
    assert_eq!(code(&out), 2, "malformed brief: {}", stdout(&out));
    assert_no_leak(&out, sentinel_ref);

    // Interactive policy -> 3, no leak.
    let interactive = ws.path("interactive-policy.json");
    let policy_text = std::fs::read_to_string(offline_policy()).unwrap();
    let interactive_text = policy_text.replacen('{', "{\"interactive\": true,", 1);
    std::fs::write(&interactive, &interactive_text).unwrap();
    let args = start_args(&ws, "run-bad-4", &interactive);
    let out = run_flags(&args, &[("SLATE_PROVIDER_API_KEY", sentinel_ref)]);
    assert_eq!(code(&out), 3, "interactive policy: {}", stdout(&out));
    assert_no_leak(&out, sentinel_ref);

    // Output path traversal -> 2 and nothing created outside.
    let mut args = start_args(&ws, "run-bad-5", &offline_policy());
    let out_index = args.iter().position(|a| a == "--output").unwrap() + 1;
    let escape = ws.root.join("escape-out");
    args[out_index] = format!("{}/../escape-out", ws.root.display());
    let out = run_flags(&args, &[("SLATE_PROVIDER_API_KEY", sentinel_ref)]);
    assert_eq!(code(&out), 2, "traversal output: {}", stdout(&out));
    assert!(!escape.exists(), "traversal target must not be created");
    assert_no_leak(&out, sentinel_ref);

    // Cross-project mismatch -> 2.
    let mut args = start_args(&ws, "run-bad-6", &offline_policy());
    args.push("--project-id".to_string());
    args.push("proj:someone-elses-project".to_string());
    let out = run_flags(&args, &[("SLATE_PROVIDER_API_KEY", sentinel_ref)]);
    assert_eq!(code(&out), 2, "cross-project: {}", stdout(&out));
    assert_no_leak(&out, sentinel_ref);

    // Unknown run -> inspect exits 5.
    let out = run(
        &[
            "inspect",
            "--run-id",
            "run-does-not-exist",
            "--storage-dir",
            ws.storage.to_str().unwrap(),
        ],
        &[],
    );
    assert_eq!(code(&out), 5, "inspect missing: {}", stdout(&out));
}

fn assert_no_leak(out: &Output, sentinel: &str) {
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!combined.contains(sentinel), "secret leaked in: {combined}");
}

#[test]
fn smoke_command_output_is_unchanged() {
    let ws = Workspace::new("smoke");
    let storage = ws.path("smoke-storage");
    let out = run(
        &["smoke"],
        &[
            ("SLATE_RUN_MODE", "offline"),
            ("SLATE_STORAGE_DIR", storage.to_str().unwrap()),
            (
                "SLATE_DATABASE_PATH",
                ws.path("smoke-storage/slate.sqlite").to_str().unwrap(),
            ),
            (
                "SLATE_ARTIFACTS_DIR",
                ws.path("smoke-storage/artifacts").to_str().unwrap(),
            ),
        ],
    );
    assert_eq!(code(&out), 0, "smoke failed: {}", stdout(&out));
    let text = stdout(&out);
    for line in [
        "run_id=run-smoke-1",
        "verified_frame_count=360",
        "mode=offline",
        "paid_calls=0",
    ] {
        assert!(
            text.lines().any(|l| l == line),
            "smoke line '{line}' in: {text}"
        );
    }
    assert!(
        text.lines().any(|l| l.starts_with("artifact_hash=")),
        "smoke: {text}"
    );

    // --help still works and lists every command.
    let help = run(&["--help"], &[]);
    assert_eq!(code(&help), 0);
    let text = stdout(&help);
    for word in ["smoke", "start", "inspect", "cancel", "resume"] {
        assert!(text.contains(word), "help lists {word}: {text}");
    }
}
