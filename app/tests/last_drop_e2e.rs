//! SLA-86 end-to-end tests for `slate-app produce`.
//!
//! The offline tests drive the real binary against the real
//! `FfmpegVideoEncoder` (SLA-52) and `ExportVerifier` (SLA-61)
//! subprocess code paths, with deterministic python mock
//! `ffmpeg`/`ffprobe` binaries (the encoder temp-dir probe answers the
//! correct 360-frame contract; a `mock-media-mode.txt` marker next to
//! the file being verified switches the probe/decode behaviour for the
//! negative tests). Every invocation uses `env_clear()` plus a safe
//! allowlist (`PATH`, `TMPDIR`) and nulled stdin: `SLATE_PROVIDER_API_KEY`
//! is never set, proving zero creative-model access.
//!
//! The single `#[ignore]` test uses real `ffmpeg`/`ffprobe` from `PATH`.

#![forbid(unsafe_code)]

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

fn fixture_manifest() -> PathBuf {
    repo_root().join("fixtures/last-drop/production-manifest.json")
}

/// Returns `path` as an absolute path (canonicalizing when possible) so
/// it stays resolvable after `run_bin` clears the environment.
fn absolute_path(path: PathBuf) -> PathBuf {
    if path.is_absolute() {
        path
    } else {
        path.canonicalize().unwrap_or_else(|_| {
            std::env::current_dir()
                .map(|cwd| cwd.join(&path))
                .unwrap_or(path)
        })
    }
}

/// Searches the caller's `PATH` (captured at test setup time, before any
/// `env_clear` on child processes) for an executable file named `name`
/// and returns its absolute path.
fn find_in_caller_path(name: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        let candidate = dir.join(name);
        if !candidate.is_file() {
            continue;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let executable = candidate
                .metadata()
                .map(|m| m.permissions().mode() & 0o111 != 0)
                .unwrap_or(false);
            if !executable {
                continue;
            }
        }
        return Some(absolute_path(candidate));
    }
    None
}

/// Resolves the real `python3` interpreter via the caller's `PATH`
/// (falling back to well-known absolute locations). Mock media scripts
/// embed this exact path in their shebang, so they work even when
/// `python3` lives outside the sanitized `PATH` given to children
/// (e.g. Homebrew or Nix on macOS).
fn resolve_python3() -> PathBuf {
    if let Some(path) = find_in_caller_path("python3") {
        return path;
    }
    for candidate in [
        "/usr/bin/python3",
        "/bin/python3",
        "/usr/local/bin/python3",
        "/opt/homebrew/bin/python3",
    ] {
        let path = PathBuf::from(candidate);
        if path.is_file() {
            return path;
        }
    }
    panic!("python3 not found on PATH; mock media binaries require python3")
}

fn mock_script(body: &str) -> String {
    format!("#!{}\n{}", resolve_python3().to_string_lossy(), body)
}

/// Safe `PATH` for children: the resolved `python3` directory (when it
/// is discoverable) plus the standard system directories.
fn safe_path() -> String {
    match find_in_caller_path("python3").and_then(|p| p.parent().map(Path::to_path_buf)) {
        Some(dir) => format!("{}:/usr/bin:/bin", dir.to_string_lossy()),
        None => "/usr/bin:/bin".to_string(),
    }
}

// Mock script bodies (shebang line is prepended by `mock_script` with
// the resolved absolute `python3` path).
const MOCK_FFMPEG: &str = r##"import glob, hashlib, os, sys
argv = sys.argv[1:]
def marker_mode(path):
    try:
        with open(os.path.join(os.path.dirname(os.path.abspath(path)), "mock-media-mode.txt")) as f:
            return f.read().strip()
    except OSError:
        return ""
if "-f" in argv and "null" in argv:
    inp = argv[argv.index("-i") + 1]
    if marker_mode(inp) == "corrupt":
        sys.stderr.write("mock decode corruption\n")
        sys.exit(1)
    sys.exit(0)
output = argv[-1]
inputs = [argv[i + 1] for i, a in enumerate(argv) if a == "-i"]
pattern = inputs[0] if inputs else ""
directory = os.path.dirname(pattern)
frames = sorted(glob.glob(os.path.join(directory, "frame_*.png")))
digest = hashlib.sha256()
for p in frames:
    with open(p, "rb") as f:
        digest.update(f.read())
if len(inputs) > 1:
    with open(inputs[1], "rb") as f:
        digest.update(f.read())
header = b"MOCKMP4 frames=%d audio_sha256=%s\n" % (len(frames), digest.hexdigest().encode())
with open(output, "wb") as f:
    f.write(header)
    f.write(digest.digest())
sys.exit(0)
"##;

const MOCK_FFPROBE: &str = r##"import json, os, sys
path = sys.argv[-1]
mode = ""
try:
    with open(os.path.join(os.path.dirname(os.path.abspath(path)), "mock-media-mode.txt")) as f:
        mode = f.read().strip()
except OSError:
    pass
frames = 360
vdur = "15.000000"
adur = "15.000000"
fps = "24/1"
if mode == "overlength":
    frames = 361
    vdur = "15.041667"
    adur = "15.041667"
elif mode == "wrong-fps":
    fps = "30/1"
streams = [{
    "index": 0, "codec_name": "h264", "codec_type": "video",
    "width": 1080, "height": 1920, "avg_frame_rate": fps, "r_frame_rate": fps,
    "nb_frames": str(frames), "nb_read_frames": str(frames),
    "duration": vdur, "start_time": "0.000000",
}]
if mode != "missing-audio":
    streams.append({
        "index": 1, "codec_name": "aac", "codec_type": "audio",
        "nb_read_frames": "720000", "duration": adur, "start_time": "0.000000",
    })
print(json.dumps({"streams": streams, "format": {"duration": vdur}}))
"##;

struct Workspace {
    root: PathBuf,
    output: PathBuf,
    storage: PathBuf,
    mock_ffmpeg: PathBuf,
    mock_ffprobe: PathBuf,
}

impl Workspace {
    fn new(label: &str) -> Self {
        let seq = SEQ.fetch_add(1, Ordering::SeqCst);
        let root = std::env::temp_dir().join(format!(
            "slate-lastdrop-{label}-{}-{seq}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create workspace");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700))
                .expect("chmod workspace");
        }
        let mock_ffmpeg = write_executable(&root, "mock-ffmpeg", &mock_script(MOCK_FFMPEG));
        let mock_ffprobe = write_executable(&root, "mock-ffprobe", &mock_script(MOCK_FFPROBE));
        Self {
            output: root.join("out"),
            storage: root.join("storage"),
            root,
            mock_ffmpeg,
            mock_ffprobe,
        }
    }

    /// Standard produce arguments against the mock binaries at the fast
    /// offline render size (90x160, still vertical 9:16; the target
    /// export contract remains 1080x1920).
    fn produce_args(&self, run_id: &str, extra: &[&str]) -> Vec<String> {
        let mut args = vec![
            "produce".to_string(),
            "--manifest".to_string(),
            fixture_manifest().to_string_lossy().into_owned(),
            "--output".to_string(),
            self.output.to_string_lossy().into_owned(),
            "--storage-dir".to_string(),
            self.storage.to_string_lossy().into_owned(),
            "--run-id".to_string(),
            run_id.to_string(),
            "--ffmpeg".to_string(),
            self.mock_ffmpeg.to_string_lossy().into_owned(),
            "--ffprobe".to_string(),
            self.mock_ffprobe.to_string_lossy().into_owned(),
            "--render-width".to_string(),
            "90".to_string(),
            "--render-height".to_string(),
            "160".to_string(),
        ];
        for item in extra {
            args.push((*item).to_string());
        }
        args
    }

    fn mp4_path(&self) -> PathBuf {
        self.output.join("the-last-drop.mp4")
    }

    fn report_path(&self, run_id: &str) -> PathBuf {
        self.output.join(format!("{run_id}.run-report.json"))
    }

    fn state_path(&self, run_id: &str) -> PathBuf {
        self.storage
            .join("runs")
            .join(format!("{run_id}.last-drop.json"))
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn write_executable(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, body).expect("write mock binary");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700))
            .expect("chmod mock binary");
    }
    path
}

/// Runs the compiled binary with an empty environment except a safe
/// allowlist, and stdin nulled (never interactive, no provider key).
fn run_bin(args: &[String], work: &Workspace) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_slate-app"));
    command
        .args(args)
        .current_dir(&work.root)
        .stdin(Stdio::null())
        .env_clear()
        .env("PATH", safe_path())
        .env("TMPDIR", &work.root);
    command.output().expect("run slate-app binary")
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn combined(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn code(out: &Output) -> i32 {
    out.status.code().expect("exit code present")
}

fn field<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    let needle = format!("\"{key}\": \"");
    let start = text.find(&needle)? + needle.len();
    let rest = &text[start..];
    let end = rest.find('"')?;
    Some(&rest[..end])
}

fn assert_field(text: &str, key: &str, value: &str) {
    assert_eq!(field(text, key), Some(value), "field {key} in: {text}");
}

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

fn sha256_hex(bytes: &[u8]) -> String {
    slate_storage::sha256_hex(bytes)
}

fn blob_files(ws: &Workspace) -> Vec<PathBuf> {
    let blobs = ws.storage.join("artifacts").join("blobs");
    let mut files: Vec<PathBuf> = match std::fs::read_dir(&blobs) {
        Ok(entries) => entries.filter_map(|e| e.ok().map(|e| e.path())).collect(),
        Err(_) => Vec::new(),
    };
    files.sort();
    files
}

/// Transitions a persisted run's lifecycle directly through the real
/// SQLite run store (used to stage non-dispatchable runs).
fn transition_lifecycle(ws: &Workspace, run_id: &str, to: slate_domain::RunLifecycle) {
    use slate_ports::RunStore as _;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("build tokio runtime");
    runtime.block_on(async {
        let stores =
            slate_storage::LocalRunStore::open(ws.storage.join("slate.db")).expect("open store");
        let run_id = slate_domain::RunId::new(run_id.to_string()).expect("run id");
        let record = stores.load_run(&run_id).await.expect("load run");
        stores
            .transition_run_lifecycle(&run_id, record.revision(), to)
            .await
            .expect("transition run lifecycle");
    });
}

#[test]
fn public_manifest_api_loads_the_fixed_fixture() {
    let manifest = slate_app::last_drop::load_production_manifest(&fixture_manifest())
        .expect("fixed fixture manifest must load");
    assert_eq!(manifest.title, "The Last Drop");
    assert_eq!(manifest.width_px, 1080);
    assert_eq!(manifest.height_px, 1920);
    assert_eq!(manifest.fps, 24);
    assert_eq!(manifest.frame_count, 360);
    assert_eq!(manifest.cuts, [120, 240]);
    assert_eq!(manifest.contact_frame, 228);
    assert_eq!(manifest.hold_start_frame, 336);
    assert_eq!(manifest.audio_cues.len(), 4);
    assert_eq!(
        slate_app::last_drop::STAGES,
        [
            "manifest-load",
            "render-frames",
            "mix-audio",
            "encode-mp4",
            "verify-export"
        ]
    );
}

#[test]
fn single_command_produces_verified_vertical_mp4() {
    let ws = Workspace::new("clean");
    let out = run_bin(&ws.produce_args("run-last-drop-1", &[]), &ws);
    assert_eq!(code(&out), 0, "produce failed: {}", combined(&out));
    let text = stdout(&out);
    assert_field(&text, "status", "Succeeded");
    assert_field(&text, "run_id", "run-last-drop-1");
    assert!(text.contains("\"frame_count\": 360"), "frame_count: {text}");
    assert!(
        text.contains("\"duration_seconds\": 15.0"),
        "duration: {text}"
    );
    assert!(text.contains("\"width_px\": 1080"), "width: {text}");
    assert!(text.contains("\"height_px\": 1920"), "height: {text}");
    assert!(text.contains("\"impact_frame\": 228"), "impact: {text}");
    assert!(text.contains("\"hold_start_frame\": 336"), "hold: {text}");
    assert!(text.contains("\"paid_calls\": 0"), "paid_calls: {text}");
    assert!(text.contains("\"prompts_requested\": 0"), "prompts: {text}");
    for stage in slate_app::last_drop::STAGES {
        assert_array_contains(&text, "stages_executed", stage);
    }
    assert!(
        text.contains("\"stages_reused\": []"),
        "first run reuses nothing: {text}"
    );

    // Published outputs.
    let mp4 = std::fs::read(ws.mp4_path()).expect("verified MP4 published");
    assert!(
        mp4.starts_with(b"MOCKMP4 frames=360"),
        "mock MP4 header: {mp4:?}"
    );
    assert_eq!(
        field(&text, "output_mp4_hash").map(|h| h.to_string()),
        Some(sha256_hex(&mp4)),
        "report hash must cover the published MP4 bytes"
    );
    let contact = std::fs::read(ws.output.join("contact-sheet.png")).expect("contact sheet");
    assert!(
        contact.starts_with(&[0x89, b'P', b'N', b'G']),
        "contact sheet PNG"
    );
    assert_eq!(
        field(&text, "contact_sheet_hash").map(|h| h.to_string()),
        Some(sha256_hex(&contact))
    );
    let report =
        std::fs::read_to_string(ws.report_path("run-last-drop-1")).expect("run report file");
    assert_field(&report, "status", "Succeeded");
    assert!(
        report.contains("\"frame_count\": 360"),
        "report file: {report}"
    );

    // Durable state: SQLite DB, content-addressed blobs, state file.
    assert!(
        ws.storage.join("slate.db").exists(),
        "SQLite run store persisted"
    );
    assert!(!blob_files(&ws).is_empty(), "artifact blobs persisted");
    let state = std::fs::read_to_string(ws.state_path("run-last-drop-1")).expect("state file");
    assert!(state.contains("run-last-drop-1"), "state file: {state}");

    // Mixed audio: 15.0 s stereo 48 kHz with the impact peak at frame 228.
    let wav_bytes = std::fs::read(ws.output.join("the-last-drop-mix.wav")).expect("mix wav");
    let decoded = slate_media::decode_pcm16_wav(&wav_bytes).expect("mixed WAV decodes");
    assert_eq!(decoded.sample_rate_hz, 48_000);
    assert_eq!(decoded.channels, 2);
    assert_eq!(decoded.frames(), 720_000);
    assert!(
        decoded
            .samples
            .iter()
            .all(|s| *s != i16::MAX && *s != i16::MIN),
        "mixed audio must not clip"
    );
    let fps = slate_domain::Fps::new(24).unwrap();
    let impact = slate_media::frame_to_sample(228, fps, 48_000) as usize * 2;
    let peak = |start: usize| {
        decoded.samples[start..start + 4000]
            .iter()
            .map(|s| i64::from(*s).abs())
            .max()
            .unwrap_or(0)
    };
    let impact_peak = peak(impact);
    let baseline_peak = peak(10 * 2000 * 2);
    assert!(
        impact_peak >= 8000,
        "impact peak at frame 228: {impact_peak}"
    );
    assert!(
        impact_peak > baseline_peak.saturating_mul(2),
        "impact {impact_peak} must dwarf room-tone baseline {baseline_peak}"
    );
    assert_eq!(
        field(&text, "audio_mix_hash").map(|h| h.to_string()),
        Some(sha256_hex(&wav_bytes)),
        "report audio hash must cover the mixed WAV bytes"
    );

    // An identical repeat run reuses every committed stage.
    let again = run_bin(&ws.produce_args("run-last-drop-1", &[]), &ws);
    assert_eq!(
        code(&again),
        0,
        "repeat produce failed: {}",
        combined(&again)
    );
    let text2 = stdout(&again);
    for stage in slate_app::last_drop::STAGES {
        assert_array_contains(&text2, "stages_reused", stage);
    }
    assert!(
        text2.contains("\"stages_executed\": []"),
        "repeat executes nothing: {text2}"
    );
}

#[test]
fn interrupted_run_resumes_without_repeating_completed_stages() {
    let ws = Workspace::new("resume");
    let failed = run_bin(
        &ws.produce_args("run-resume-1", &["--fail-at-stage", "mix-audio"]),
        &ws,
    );
    assert_eq!(
        code(&failed),
        10,
        "recoverable exit expected: {}",
        combined(&failed)
    );
    let text = stdout(&failed);
    assert_field(&text, "status", "RecoverableFailure");
    assert_field(&text, "failed_stage", "mix-audio");
    assert_array_contains(&text, "stages_executed", "manifest-load");
    assert_array_contains(&text, "stages_executed", "render-frames");
    assert_array_excludes(&text, "stages_executed", "mix-audio");
    assert!(!ws.mp4_path().exists(), "no MP4 before completion");
    assert!(
        !ws.report_path("run-resume-1").exists(),
        "no report before completion"
    );
    assert!(
        ws.storage.join("slate.db").exists(),
        "SQLite state persisted at interruption"
    );
    assert!(
        !blob_files(&ws).is_empty(),
        "committed stage artifacts persisted"
    );
    let state =
        std::fs::read_to_string(ws.state_path("run-resume-1")).expect("state at interruption");
    assert!(
        state.contains("\"failed_stage\": \"mix-audio\""),
        "state: {state}"
    );

    let resumed = run_bin(&ws.produce_args("run-resume-1", &["--resume"]), &ws);
    assert_eq!(code(&resumed), 0, "resume failed: {}", combined(&resumed));
    let text = stdout(&resumed);
    assert_field(&text, "status", "Succeeded");
    assert_array_contains(&text, "stages_reused", "manifest-load");
    assert_array_contains(&text, "stages_reused", "render-frames");
    assert_array_excludes(&text, "stages_executed", "manifest-load");
    assert_array_excludes(&text, "stages_executed", "render-frames");
    for stage in ["mix-audio", "encode-mp4", "verify-export"] {
        assert_array_contains(&text, "stages_executed", stage);
    }
    let resumed_hash = field(&text, "output_mp4_hash")
        .expect("resumed mp4 hash")
        .to_string();
    let resumed_bytes = std::fs::read(ws.mp4_path()).expect("resumed MP4");

    // The resumed result matches a clean reference run byte-for-byte.
    let clean_ws = Workspace::new("cleanref");
    let clean = run_bin(&clean_ws.produce_args("run-clean-1", &[]), &clean_ws);
    assert_eq!(
        code(&clean),
        0,
        "clean reference failed: {}",
        combined(&clean)
    );
    let clean_bytes = std::fs::read(clean_ws.mp4_path()).expect("clean MP4");
    assert_eq!(
        resumed_bytes, clean_bytes,
        "resumed MP4 must match the clean reference"
    );
    assert_eq!(resumed_hash, sha256_hex(&clean_bytes));
}

#[test]
fn resume_from_durable_state_needs_no_manifest_or_output_flags() {
    let ws = Workspace::new("state-resume");
    // First run uses the default storage dir (`.slate-storage` in the
    // working directory, which the harness sets to the workspace root).
    let first_args = vec![
        "produce".to_string(),
        "--manifest".to_string(),
        fixture_manifest().to_string_lossy().into_owned(),
        "--output".to_string(),
        ws.output.to_string_lossy().into_owned(),
        "--run-id".to_string(),
        "run-state-1".to_string(),
        "--ffmpeg".to_string(),
        ws.mock_ffmpeg.to_string_lossy().into_owned(),
        "--ffprobe".to_string(),
        ws.mock_ffprobe.to_string_lossy().into_owned(),
        "--render-width".to_string(),
        "90".to_string(),
        "--render-height".to_string(),
        "160".to_string(),
        "--fail-at-stage".to_string(),
        "encode-mp4".to_string(),
    ];
    let failed = run_bin(&first_args, &ws);
    assert_eq!(
        code(&failed),
        10,
        "recoverable exit expected: {}",
        combined(&failed)
    );
    assert!(
        ws.root
            .join(".slate-storage")
            .join("runs")
            .join("run-state-1.last-drop.json")
            .exists(),
        "durable state persisted in the default storage dir"
    );

    // Bare resume: only the run identity and binary paths are supplied;
    // manifest, output, and render size come from durable state.
    let args = vec![
        "produce".to_string(),
        "--resume".to_string(),
        "--run-id".to_string(),
        "run-state-1".to_string(),
        "--ffmpeg".to_string(),
        ws.mock_ffmpeg.to_string_lossy().into_owned(),
        "--ffprobe".to_string(),
        ws.mock_ffprobe.to_string_lossy().into_owned(),
    ];
    let resumed = run_bin(&args, &ws);
    assert_eq!(
        code(&resumed),
        0,
        "state resume failed: {}",
        combined(&resumed)
    );
    let text = stdout(&resumed);
    assert_field(&text, "status", "Succeeded");
    for stage in ["manifest-load", "render-frames", "mix-audio"] {
        assert_array_contains(&text, "stages_reused", stage);
    }
    for stage in ["encode-mp4", "verify-export"] {
        assert_array_contains(&text, "stages_executed", stage);
    }
    assert!(
        ws.mp4_path().exists(),
        "MP4 published into the recorded output dir"
    );
}

#[test]
fn tampered_cached_artifact_is_detected_and_regenerated_on_resume() {
    let ws = Workspace::new("tamper");
    let failed = run_bin(
        &ws.produce_args("run-tamper-1", &["--fail-at-stage", "mix-audio"]),
        &ws,
    );
    assert_eq!(
        code(&failed),
        10,
        "recoverable exit expected: {}",
        combined(&failed)
    );

    // Corrupt one rendered PNG blob on disk; its hash no longer verifies.
    let png_blob = blob_files(&ws)
        .into_iter()
        .find(|path| {
            std::fs::read(path)
                .map(|bytes| bytes.starts_with(&[0x89, b'P', b'N', b'G']))
                .unwrap_or(false)
        })
        .expect("a rendered PNG blob exists");
    std::fs::write(&png_blob, b"tampered-bytes").unwrap();

    let resumed = run_bin(&ws.produce_args("run-tamper-1", &["--resume"]), &ws);
    assert_eq!(code(&resumed), 0, "resume failed: {}", combined(&resumed));
    let text = stdout(&resumed);
    assert_field(&text, "status", "Succeeded");
    assert_array_contains(&text, "stages_reused", "manifest-load");
    assert_array_contains(&text, "stages_executed", "render-frames");
    assert_array_excludes(&text, "stages_reused", "render-frames");
    assert!(
        ws.mp4_path().exists(),
        "MP4 published after healing the blob"
    );
}

#[test]
fn overage_latched_run_is_rejected_without_executing_stages() {
    let ws = Workspace::new("overage");
    let failed = run_bin(
        &ws.produce_args("run-overage-1", &["--fail-at-stage", "mix-audio"]),
        &ws,
    );
    assert_eq!(
        code(&failed),
        10,
        "recoverable exit expected: {}",
        combined(&failed)
    );
    // ResumableStop -> Active -> OverageLatched (the only legal path).
    transition_lifecycle(&ws, "run-overage-1", slate_domain::RunLifecycle::Active);
    transition_lifecycle(
        &ws,
        "run-overage-1",
        slate_domain::RunLifecycle::OverageLatched,
    );
    let state_before =
        std::fs::read_to_string(ws.state_path("run-overage-1")).expect("state before resume");

    let out = run_bin(&ws.produce_args("run-overage-1", &["--resume"]), &ws);
    assert_eq!(
        code(&out),
        4,
        "overage-latched run must be rejected: {}",
        combined(&out)
    );
    let text = combined(&out);
    assert!(
        text.contains("OverageLatched"),
        "rejection must name the lifecycle: {text}"
    );
    assert!(
        !ws.mp4_path().exists(),
        "no stage may execute for an overage-latched run"
    );
    assert!(
        !ws.report_path("run-overage-1").exists(),
        "no success report for an overage-latched run"
    );
    let state_after =
        std::fs::read_to_string(ws.state_path("run-overage-1")).expect("state after resume");
    assert_eq!(
        state_before, state_after,
        "rejection must happen before durable state is saved"
    );
}

#[test]
fn succeeded_run_tamper_heals_and_second_resume_reuses_all_stages() {
    let ws = Workspace::new("succeeded-heal");
    let clean = run_bin(&ws.produce_args("run-succeeded-heal-1", &[]), &ws);
    assert_eq!(code(&clean), 0, "clean run failed: {}", combined(&clean));

    // Tamper one committed PNG blob on the completed (Succeeded) run;
    // its content-addressed checkpoint no longer verifies.
    let png_blob = blob_files(&ws)
        .into_iter()
        .find(|path| {
            std::fs::read(path)
                .map(|bytes| bytes.starts_with(&[0x89, b'P', b'N', b'G']))
                .unwrap_or(false)
        })
        .expect("a rendered PNG blob exists");
    std::fs::write(&png_blob, b"tampered-bytes").unwrap();

    // First resume regenerates the stage deterministically, healing
    // the blob under the identical hash the immutable checkpoint names.
    let healed = run_bin(&ws.produce_args("run-succeeded-heal-1", &["--resume"]), &ws);
    assert_eq!(
        code(&healed),
        0,
        "healing resume failed: {}",
        combined(&healed)
    );
    let text = stdout(&healed);
    assert_field(&text, "status", "Succeeded");
    assert_array_contains(&text, "stages_executed", "render-frames");

    // Second resume proves no stale checkpoint remains: every stage
    // verifies and is reused, and nothing re-executes.
    let again = run_bin(&ws.produce_args("run-succeeded-heal-1", &["--resume"]), &ws);
    assert_eq!(
        code(&again),
        0,
        "second resume failed: {}",
        combined(&again)
    );
    let text2 = stdout(&again);
    assert_field(&text2, "status", "Succeeded");
    for stage in slate_app::last_drop::STAGES {
        assert_array_contains(&text2, "stages_reused", stage);
    }
    assert!(
        text2.contains("\"stages_executed\": []"),
        "second resume must reuse every healed stage: {text2}"
    );
}

#[test]
fn duplicate_story_cue_ids_are_rejected() {
    let ws = Workspace::new("dupcues");
    // Copy the fixed fixture set so the audio cue sheet can be mutated
    // in isolation while the manifest's in-root inputs still resolve.
    let fixture_dir = repo_root().join("fixtures/last-drop");
    let manifest_dir = ws.root.join("manifest-dup-cues");
    std::fs::create_dir_all(&manifest_dir).expect("manifest dir");
    for entry in std::fs::read_dir(&fixture_dir).expect("fixture dir") {
        let entry = entry.expect("fixture entry");
        let name = entry.file_name();
        if Path::new(&name)
            .extension()
            .is_some_and(|ext| ext == "json")
        {
            std::fs::copy(entry.path(), manifest_dir.join(&name)).expect("copy fixture");
        }
    }
    let audio_path = manifest_dir.join("audio-cues.json");
    let audio_text = std::fs::read_to_string(&audio_path).expect("audio cues fixture");
    let mutated = audio_text.replace(
        "\"story\": [\"cue:room-tone\", \"cue:bead-roll\", \"cue:contact-click\", \"cue:bloom-chime\"]",
        "\"story\": [\"cue:contact-click\", \"cue:contact-click\", \"cue:contact-click\", \"cue:contact-click\"]",
    );
    assert_ne!(mutated, audio_text, "story cue list replacement must apply");
    std::fs::write(&audio_path, mutated).unwrap();
    let manifest_path = manifest_dir.join("production-manifest.json");

    let err = slate_app::last_drop::load_production_manifest(&manifest_path)
        .expect_err("duplicate story cue ids must be rejected");
    assert!(
        err.message.contains("duplicate") && err.message.contains("cue:contact-click"),
        "validation error must name the duplicate cue: {}",
        err.message
    );

    let out = run_bin(
        &[
            "produce".to_string(),
            "--manifest".to_string(),
            manifest_path.to_string_lossy().into_owned(),
            "--output".to_string(),
            ws.output.to_string_lossy().into_owned(),
            "--storage-dir".to_string(),
            ws.storage.to_string_lossy().into_owned(),
            "--run-id".to_string(),
            "run-dup-cues".to_string(),
        ],
        &ws,
    );
    assert_eq!(
        code(&out),
        2,
        "duplicate cues must be a usage error: {}",
        combined(&out)
    );
    assert!(
        combined(&out).contains("duplicate"),
        "binary rejection must mention the duplicate cue: {}",
        combined(&out)
    );
    assert!(!ws.mp4_path().exists(), "no MP4 for a rejected cue sheet");
}

#[test]
fn overlength_export_is_rejected_by_the_verifier_and_not_completed() {
    let ws = Workspace::new("overlength");
    std::fs::create_dir_all(&ws.output).expect("create output dir");
    std::fs::write(ws.output.join("mock-media-mode.txt"), "overlength\n").unwrap();
    let out = run_bin(&ws.produce_args("run-over-1", &[]), &ws);
    assert_ne!(
        code(&out),
        0,
        "overlength export must fail: {}",
        combined(&out)
    );
    let text = stdout(&out);
    assert_field(&text, "status", "RecoverableFailure");
    assert_field(&text, "failed_stage", "verify-export");
    assert!(
        !ws.mp4_path().exists(),
        "rejected export must not be published"
    );
    assert!(
        !ws.report_path("run-over-1").exists(),
        "rejected run must not be marked complete"
    );
}

#[test]
fn corrupt_export_decode_is_rejected_by_the_verifier() {
    let ws = Workspace::new("corrupt");
    std::fs::create_dir_all(&ws.output).expect("create output dir");
    std::fs::write(ws.output.join("mock-media-mode.txt"), "corrupt\n").unwrap();
    let out = run_bin(&ws.produce_args("run-corrupt-1", &[]), &ws);
    assert_ne!(
        code(&out),
        0,
        "corrupt export must fail: {}",
        combined(&out)
    );
    let text = stdout(&out);
    assert_field(&text, "failed_stage", "verify-export");
    assert!(
        !ws.mp4_path().exists(),
        "corrupt export must not be published"
    );
}

#[test]
fn broken_manifests_are_rejected_cleanly() {
    let ws = Workspace::new("badmanifest");
    let manifest_text = std::fs::read_to_string(fixture_manifest()).expect("fixture manifest");

    // Missing manifest file.
    let missing = ws.root.join("does-not-exist.json");
    let out = run_bin(
        &[
            "produce".to_string(),
            "--manifest".to_string(),
            missing.to_string_lossy().into_owned(),
            "--output".to_string(),
            ws.output.to_string_lossy().into_owned(),
        ],
        &ws,
    );
    assert_eq!(code(&out), 2, "missing manifest: {}", combined(&out));

    // Malformed JSON.
    let malformed = ws.root.join("malformed.json");
    std::fs::write(&malformed, "{not json").unwrap();
    let out = run_bin(
        &[
            "produce".to_string(),
            "--manifest".to_string(),
            malformed.to_string_lossy().into_owned(),
            "--output".to_string(),
            ws.output.to_string_lossy().into_owned(),
            "--run-id".to_string(),
            "run-bad-json".to_string(),
        ],
        &ws,
    );
    assert_eq!(code(&out), 2, "malformed manifest: {}", combined(&out));

    // Duplicate keys (the parser must reject without echoing the key).
    let dup = ws.root.join("dup.json");
    std::fs::write(
        &dup,
        "{\"schema\":\"slate.production-manifest\",\"schema\":\"slate.production-manifest\"}",
    )
    .unwrap();
    let out = run_bin(
        &[
            "produce".to_string(),
            "--manifest".to_string(),
            dup.to_string_lossy().into_owned(),
            "--output".to_string(),
            ws.output.to_string_lossy().into_owned(),
            "--run-id".to_string(),
            "run-bad-dup".to_string(),
        ],
        &ws,
    );
    assert_eq!(code(&out), 2, "duplicate-key manifest: {}", combined(&out));

    // Path traversal in an input name.
    let traversal = ws.root.join("traversal.json");
    std::fs::write(
        &traversal,
        manifest_text.replace("story-storyboard.json", "../escape.json"),
    )
    .unwrap();
    let out = run_bin(
        &[
            "produce".to_string(),
            "--manifest".to_string(),
            traversal.to_string_lossy().into_owned(),
            "--output".to_string(),
            ws.output.to_string_lossy().into_owned(),
            "--run-id".to_string(),
            "run-bad-traversal".to_string(),
        ],
        &ws,
    );
    assert_eq!(code(&out), 2, "traversing manifest: {}", combined(&out));

    // Wrong pinned target dimensions.
    let wrong = ws.root.join("wrong-target.json");
    std::fs::write(
        &wrong,
        manifest_text.replace("\"widthPx\": 1080", "\"widthPx\": 720"),
    )
    .unwrap();
    let out = run_bin(
        &[
            "produce".to_string(),
            "--manifest".to_string(),
            wrong.to_string_lossy().into_owned(),
            "--output".to_string(),
            ws.output.to_string_lossy().into_owned(),
            "--run-id".to_string(),
            "run-bad-target".to_string(),
        ],
        &ws,
    );
    assert_eq!(code(&out), 2, "wrong-target manifest: {}", combined(&out));

    // Unknown flag is a usage error, never a prompt.
    let out = run_bin(
        &[
            "produce".to_string(),
            "--manifest".to_string(),
            fixture_manifest().to_string_lossy().into_owned(),
            "--output".to_string(),
            ws.output.to_string_lossy().into_owned(),
            "--bogus".to_string(),
            "x".to_string(),
        ],
        &ws,
    );
    assert_eq!(code(&out), 2, "unknown flag: {}", combined(&out));
}

fn find_binary(name: &str) -> PathBuf {
    // Resolve via the caller's `PATH` first and return the absolute
    // path: a bare executable name would become unresolvable once
    // `run_bin` invokes the binary under its cleared environment.
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(path) = find_in_caller_path(name) {
        candidates.push(path);
    }
    for candidate in [
        PathBuf::from(format!("/opt/homebrew/bin/{name}")),
        PathBuf::from(format!("/usr/local/bin/{name}")),
        PathBuf::from(format!("/usr/bin/{name}")),
        PathBuf::from(format!("/bin/{name}")),
    ] {
        if !candidates.contains(&candidate) {
            candidates.push(candidate);
        }
    }
    for candidate in candidates {
        let candidate = absolute_path(candidate);
        let runs = Command::new(&candidate)
            .arg("-version")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if runs {
            return candidate;
        }
    }
    panic!("{name} binary not found; install ffmpeg/ffprobe to run this test");
}

#[test]
#[ignore = "requires real ffmpeg and ffprobe"]
fn real_ffmpeg_produces_a_verified_vertical_mp4() {
    let ffmpeg = find_binary("ffmpeg");
    let ffprobe = find_binary("ffprobe");
    let ws = Workspace::new("real");
    let mut args = vec![
        "produce".to_string(),
        "--manifest".to_string(),
        fixture_manifest().to_string_lossy().into_owned(),
        "--output".to_string(),
        ws.output.to_string_lossy().into_owned(),
        "--storage-dir".to_string(),
        ws.storage.to_string_lossy().into_owned(),
        "--run-id".to_string(),
        "run-real-1".to_string(),
        "--ffmpeg".to_string(),
        ffmpeg.to_string_lossy().into_owned(),
        "--ffprobe".to_string(),
        ffprobe.to_string_lossy().into_owned(),
        "--render-width".to_string(),
        "90".to_string(),
        "--render-height".to_string(),
        "160".to_string(),
    ];
    let _ = &mut args;
    let out = run_bin(&args, &ws);
    assert_eq!(code(&out), 0, "real produce failed: {}", combined(&out));
    let text = stdout(&out);
    assert_field(&text, "status", "Succeeded");
    assert!(text.contains("\"frame_count\": 360"), "real report: {text}");
    let mp4 = std::fs::read(ws.mp4_path()).expect("real MP4 published");
    assert_eq!(
        &mp4[4..8],
        b"ftyp",
        "published file must be a real MP4 container"
    );
}
