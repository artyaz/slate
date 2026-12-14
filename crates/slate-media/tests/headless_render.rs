//! SLA-74 offline acceptance tests: headless frame-range rendering
//! against REAL child processes. `blender` is not installed, so each
//! test writes a tiny python3 mock-Blender worker (0o700) that parses
//! the real argv/manifest, emits progress lines, writes real valid
//! PNGs, hangs, corrupts output, or floods stderr per its baked-in
//! mode. Every path runs through the OS process machinery.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};
use slate_domain::*;
use slate_media::*;
use slate_workflow::validate_shot_json;

static SEQ: AtomicU64 = AtomicU64::new(0);

struct TempRoot(PathBuf);
impl TempRoot {
    fn new(tag: &str) -> Self {
        let seq = SEQ.fetch_add(1, Ordering::SeqCst);
        let path =
            std::env::temp_dir().join(format!("slate-headless-{}-{tag}-{seq}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
    fn path(&self) -> &Path {
        &self.0
    }
}
impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const MOCK_TEMPLATE: &str = r##"#!/usr/bin/env python3
import json, os, stat, struct, sys, time, zlib
MODE = "__MODE__"
argv = sys.argv[1:]
sep = argv.index("--") if "--" in argv else -1
rest = argv[sep + 1:]
manifest = rest[0]
output_dir = rest[rest.index("--output-dir") + 1]
spec = rest[rest.index("--frames") + 1]
def frames_of(s):
    if ":" in s:
        a, b = s.split(":")
        return list(range(int(a), int(b)))
    if "," in s:
        return [int(x) for x in s.split(",")]
    return [int(s)]
frames = frames_of(spec)
with open(manifest) as f:
    man = json.load(f)
w = man["resolution"]["widthPx"]
h = man["resolution"]["heightPx"]
def png_bytes():
    def chunk(t, data):
        return struct.pack(">I", len(data)) + t + data + struct.pack(">I", zlib.crc32(t + data) & 0xffffffff)
    raw = b"".join(b"\x00" + b"\x00" * (w * 3) for _ in range(h))
    ihdr = struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr) + chunk(b"IDAT", zlib.compress(raw)) + chunk(b"IEND", b"")
run_dir = os.path.dirname(output_dir)
evidence = {
    "argv": argv,
    "has_provider_key": "SLATE_PROVIDER_API_KEY" in os.environ,
    "run_dir_mode": oct(stat.S_IMODE(os.stat(run_dir).st_mode)),
    "blender_user_config": os.environ.get("BLENDER_USER_CONFIG"),
    "tmpdir": os.environ.get("TMPDIR"),
}
with open(os.path.join(run_dir, "evidence.json"), "w") as f:
    json.dump(evidence, f)
for fr in frames:
    print("SLATE_PROGRESS frame=%d" % fr, flush=True)
    print("Fra:%d rendering" % fr, flush=True)
if MODE == "ok":
    data = png_bytes()
    for fr in frames:
        with open(os.path.join(output_dir, "frame_%06d.png" % fr), "wb") as f:
            f.write(data)
    sys.exit(0)
elif MODE == "hang":
    with open(os.path.join(output_dir, "frame_%06d.png" % frames[0]), "wb") as f:
        f.write(b"\x89PNG partial garbage")
    print("hanging", flush=True)
    time.sleep(30)
    sys.exit(0)
elif MODE == "corrupt":
    data = png_bytes()
    with open(os.path.join(output_dir, "frame_%06d.png" % frames[0]), "wb") as f:
        f.write(data)
    with open(os.path.join(output_dir, "frame_%06d.png" % frames[1]), "wb") as f:
        f.write(b"not a png at all")
    sys.exit(0)
elif MODE == "slow-ok":
    time.sleep(1)
    data = png_bytes()
    for fr in frames:
        with open(os.path.join(output_dir, "frame_%06d.png" % fr), "wb") as f:
            f.write(data)
    sys.exit(0)
elif MODE == "fail":
    sys.stderr.write("E" * 20000 + "\n")
    sys.stderr.flush()
    sys.exit(1)
"##;

fn write_mock(root: &Path, mode: &str, tag: &str) -> PathBuf {
    let script = root.join(format!("mock-blender-{tag}.py"));
    let body = MOCK_TEMPLATE.replace("__MODE__", mode);
    std::fs::write(&script, body).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    script
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn compiled_shot() -> CompiledBlenderScene {
    let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../docs/architecture/examples/shot-format/valid-shot-01-opening.json");
    let raw = std::fs::read_to_string(&fixture).unwrap();
    let doc = validate_shot_json(&raw, "", &[], &ShotValidationLimits::default())
        .expect("shot-01 fixture must validate");
    let catalog = SourceAssetCatalog::from_manifest(&doc);
    BlenderSceneCompiler::compile(&doc, &catalog).expect("shot-01 must compile")
}

fn limits(timeout: Duration, max_diagnostics_bytes: usize) -> RenderResourceLimits {
    RenderResourceLimits::new(
        timeout,
        2,
        DEFAULT_MAX_OUTPUT_FRAME_BYTES,
        max_diagnostics_bytes,
        MAX_HEADLESS_RENDER_FRAMES,
    )
    .unwrap()
}

fn renderer_for(mock: &Path, root: &Path, limits: RenderResourceLimits) -> HeadlessBlenderRenderer {
    HeadlessBlenderRenderer::new(HeadlessRenderConfig::new(mock, root.join("ws"), limits).unwrap())
        .unwrap()
}

#[cfg(unix)]
fn mode_of(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[tokio::test]
async fn renders_first_and_last_frame_without_gui() {
    let root = TempRoot::new("firstlast");
    let mock = write_mock(root.path(), "ok", "firstlast");
    let renderer = renderer_for(
        &mock,
        root.path(),
        limits(Duration::from_secs(20), DEFAULT_MAX_DIAGNOSTICS_BYTES),
    );
    std::env::set_var("SLATE_PROVIDER_API_KEY", "super-secret-test-key");
    let request =
        HeadlessRenderRequest::new(compiled_shot(), FrameSelection::Keyframes(vec![0, 119]));
    let report = renderer.render(&request).await;
    std::env::remove_var("SLATE_PROVIDER_API_KEY");
    let report = report.expect("first+last frame render must succeed");

    assert_eq!(report.exit_code, Some(0));
    assert_eq!(report.frames.len(), 2);
    assert_eq!(report.frames[0].frame, 0);
    assert_eq!(report.frames[1].frame, 119);
    for output in &report.frames {
        let bytes = std::fs::read(&output.path).unwrap();
        assert_eq!(output.size_bytes, bytes.len() as u64);
        assert_eq!(output.content_hash.as_str(), sha256_hex(&bytes));
        // Real PNG signature + IHDR dimensions of shot-01 (1080x1920).
        assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
        let w = u32::from_be_bytes(bytes[16..20].try_into().unwrap());
        let h = u32::from_be_bytes(bytes[20..24].try_into().unwrap());
        assert_eq!((w, h), (1080, 1920));
    }
    let progress_frames: Vec<u64> = report.progress_events.iter().map(|e| e.frame).collect();
    assert!(
        progress_frames.contains(&0),
        "progress for frame 0: {progress_frames:?}"
    );
    assert!(
        progress_frames.contains(&119),
        "progress for frame 119: {progress_frames:?}"
    );
    assert!(report.progress_events.iter().all(|e| e.total == 2));

    let run_dir = report.run_dir.clone().expect("run dir retained");
    #[cfg(unix)]
    assert_eq!(
        mode_of(&run_dir),
        0o700,
        "isolated run dir must be owner-only"
    );
    #[cfg(unix)]
    assert_eq!(mode_of(&run_dir.join("loader.py")), 0o600);
    #[cfg(unix)]
    assert_eq!(mode_of(&run_dir.join("render_driver.py")), 0o600);
    assert!(run_dir.join("render_driver.py").exists());
    #[cfg(unix)]
    assert_eq!(mode_of(&run_dir.join("scene_manifest.json")), 0o600);
    assert!(run_dir.join("loader.py").exists());
    assert!(run_dir.join("scene_manifest.json").exists());

    let evidence = read_evidence(&run_dir);
    assert!(!evidence.0, "SLATE_PROVIDER_API_KEY must be stripped");
    assert!(evidence.1.iter().any(|a| a == "--background"));
    assert!(evidence.1.iter().any(|a| a == "--factory-startup"));
    assert!(evidence.1.iter().any(|a| a == "--python-exit-code"));
    let threads_pos = evidence.1.iter().position(|a| a == "--threads").unwrap();
    assert_eq!(evidence.1[threads_pos + 1], "2");
    let python_pos = evidence.1.iter().position(|a| a == "--python").unwrap();
    assert!(
        evidence.1[python_pos + 1].ends_with("render_driver.py"),
        "Blender must run the render driver, got {}",
        evidence.1[python_pos + 1]
    );
    assert!(evidence.2.ends_with("blender-config"));
    assert!(evidence.3.ends_with("tmp"));
    let _ = std::fs::remove_dir_all(&run_dir);
}

/// Minimal evidence reader (avoids a serde dependency in tests):
/// returns (has_provider_key, argv, blender_user_config, tmpdir).
fn read_evidence(run_dir: &Path) -> (bool, Vec<String>, String, String) {
    let text = std::fs::read_to_string(run_dir.join("evidence.json")).unwrap();
    let has_key = text.contains("\"has_provider_key\": true");
    let argv: Vec<String> = {
        let start = text.find("\"argv\": [").unwrap() + "\"argv\": [".len();
        let end = text[start..].find(']').unwrap() + start;
        text[start..end]
            .split(',')
            .map(|s| s.trim().trim_matches('"').to_string())
            .filter(|s| !s.is_empty())
            .collect()
    };
    let extract = |key: &str| -> String {
        let marker = format!("\"{key}\": \"");
        let start = text.find(&marker).unwrap() + marker.len();
        let end = text[start..].find('"').unwrap() + start;
        text[start..end].to_string()
    };
    (
        has_key,
        argv,
        extract("blender_user_config"),
        extract("tmpdir"),
    )
}

#[tokio::test]
async fn timeout_terminates_worker_and_discards_partial_files() {
    let root = TempRoot::new("timeout");
    let mock = write_mock(root.path(), "hang", "timeout");
    let renderer = renderer_for(
        &mock,
        root.path(),
        limits(Duration::from_millis(250), DEFAULT_MAX_DIAGNOSTICS_BYTES),
    );
    let request = HeadlessRenderRequest::new(compiled_shot(), FrameSelection::SingleFrame(0));
    let started = Instant::now();
    let result = renderer.render(&request).await;
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_secs(2),
        "timeout must be prompt, took {elapsed:?}"
    );
    match result {
        Err(HeadlessRenderError::TimedOut {
            diagnostics,
            partial_files_discarded,
        }) => {
            assert_eq!(partial_files_discarded.len(), 1);
            assert!(partial_files_discarded[0].ends_with("frame_000000.png"));
            // Discarded: the run dir (and partial file) are gone.
            assert!(!partial_files_discarded[0].exists());
            assert!(
                diagnostics.stdout_tail.contains("hanging")
                    || !diagnostics.progress_events.is_empty()
            );
            assert_eq!(diagnostics.exit_code, None);
        }
        other => panic!("expected TimedOut, got {other:?}"),
    }
}

#[tokio::test]
async fn corrupt_frame_on_exit_zero_is_rejected() {
    let root = TempRoot::new("corrupt");
    let mock = write_mock(root.path(), "corrupt", "corrupt");
    let renderer = renderer_for(
        &mock,
        root.path(),
        limits(Duration::from_secs(20), DEFAULT_MAX_DIAGNOSTICS_BYTES),
    );
    let request =
        HeadlessRenderRequest::new(compiled_shot(), FrameSelection::Keyframes(vec![0, 1]));
    match renderer.render(&request).await {
        Err(HeadlessRenderError::InvalidFrameOutput { frame, .. }) => {
            assert_eq!(frame, 1);
        }
        other => panic!("expected InvalidFrameOutput for frame 1, got {other:?}"),
    }
}

#[tokio::test]
async fn cancellation_terminates_worker_cleanly() {
    let root = TempRoot::new("cancel");
    let mock = write_mock(root.path(), "hang", "cancel");
    let renderer = renderer_for(
        &mock,
        root.path(),
        limits(Duration::from_secs(30), DEFAULT_MAX_DIAGNOSTICS_BYTES),
    );
    let (tx, rx) = tokio::sync::watch::channel(false);
    let request = HeadlessRenderRequest::new(compiled_shot(), FrameSelection::SingleFrame(0))
        .with_cancel_watch(rx);
    let handle = tokio::spawn(async move { renderer.render(&request).await });
    tokio::time::sleep(Duration::from_millis(750)).await;
    let _ = tx.send(true);
    let started = Instant::now();
    let result = tokio::time::timeout(Duration::from_secs(2), handle)
        .await
        .expect("render must return promptly after cancel")
        .expect("render task must not panic");
    assert!(started.elapsed() < Duration::from_secs(2));
    match result {
        Err(HeadlessRenderError::Cancelled {
            partial_files_discarded,
            ..
        }) => {
            assert_eq!(partial_files_discarded.len(), 1);
            assert!(!partial_files_discarded[0].exists());
        }
        other => panic!("expected Cancelled, got {other:?}"),
    }
}

#[tokio::test]
async fn nonzero_exit_captures_code_and_bounded_diagnostics() {
    let root = TempRoot::new("fail");
    let mock = write_mock(root.path(), "fail", "fail");
    let renderer = renderer_for(&mock, root.path(), limits(Duration::from_secs(20), 1024));
    let request = HeadlessRenderRequest::new(compiled_shot(), FrameSelection::SingleFrame(0));
    match renderer.render(&request).await {
        Err(HeadlessRenderError::WorkerFailed {
            exit_code,
            diagnostics,
        }) => {
            assert_eq!(exit_code, Some(1));
            assert!(diagnostics.stderr_total_bytes > 1024);
            assert!(diagnostics.stderr_tail.len() <= 1024);
            assert!(diagnostics.stderr_truncated);
        }
        other => panic!("expected WorkerFailed, got {other:?}"),
    }
}

#[tokio::test]
async fn verified_frames_move_to_destination_dir() {
    let root = TempRoot::new("dest");
    let mock = write_mock(root.path(), "ok", "dest");
    let dest = root.path().join("published");
    let renderer = HeadlessBlenderRenderer::new(
        HeadlessRenderConfig::new(
            mock.clone(),
            root.path().join("ws"),
            limits(Duration::from_secs(20), DEFAULT_MAX_DIAGNOSTICS_BYTES),
        )
        .unwrap()
        .with_output_dir(&dest),
    )
    .unwrap();
    let request = HeadlessRenderRequest::new(compiled_shot(), FrameSelection::SingleFrame(7));
    let report = renderer
        .render(&request)
        .await
        .expect("render must succeed");
    assert!(report.run_dir.is_none());
    assert_eq!(report.frames.len(), 1);
    assert_eq!(report.frames[0].path, dest.join("frame_000007.png"));
    assert!(report.frames[0].path.exists());
    #[cfg(unix)]
    assert_eq!(mode_of(&report.frames[0].path), 0o600);
}

#[tokio::test]
async fn adapter_renders_single_frame_bytes_for_resumable_renderer() {
    let root = TempRoot::new("adapter");
    let mock = write_mock(root.path(), "ok", "adapter");
    let renderer = renderer_for(
        &mock,
        root.path(),
        limits(Duration::from_secs(20), DEFAULT_MAX_DIAGNOSTICS_BYTES),
    );
    let scene = compiled_shot();
    let hash = compiled_scene_input_hash(&scene);
    let adapter = HeadlessFrameRangeRenderer::new(renderer, scene);
    let spec = ShotRenderSpec::new(
        "shot:1".to_string(),
        FrameRange::new(0, 120).unwrap(),
        Revision::new(1),
        "headless".to_string(),
        1080,
        1920,
        Fps::new(24).unwrap(),
        hash,
    )
    .unwrap();
    let bytes = adapter
        .render_frame(&spec, 3)
        .await
        .expect("adapter frame render must succeed");
    assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
    assert!(bytes.len() > 1000);
}

#[tokio::test]
async fn worker_exit_after_deadline_is_never_accepted() {
    let root = TempRoot::new("latedeadline");
    let mock = write_mock(root.path(), "slow-ok", "latedeadline");
    let renderer = renderer_for(
        &mock,
        root.path(),
        limits(Duration::from_millis(250), DEFAULT_MAX_DIAGNOSTICS_BYTES),
    );
    let request = HeadlessRenderRequest::new(compiled_shot(), FrameSelection::SingleFrame(0));
    match renderer.render(&request).await {
        Err(HeadlessRenderError::TimedOut { .. }) => {}
        other => panic!("expected TimedOut for post-deadline exit, got {other:?}"),
    }
}

#[tokio::test]
async fn failed_batch_publication_rolls_back_published_frames() {
    let root = TempRoot::new("pubrollback");
    let mock = write_mock(root.path(), "ok", "pubrollback");
    let dest = root.path().join("published");
    std::fs::create_dir_all(&dest).unwrap();
    // Second frame's final path is a directory: renaming the staged
    // file onto it fails after the first frame has been published.
    std::fs::create_dir(dest.join("frame_000001.png")).unwrap();
    let renderer = HeadlessBlenderRenderer::new(
        HeadlessRenderConfig::new(
            mock.clone(),
            root.path().join("ws"),
            limits(Duration::from_secs(20), DEFAULT_MAX_DIAGNOSTICS_BYTES),
        )
        .unwrap()
        .with_output_dir(&dest),
    )
    .unwrap();
    let request =
        HeadlessRenderRequest::new(compiled_shot(), FrameSelection::Keyframes(vec![0, 1]));
    match renderer.render(&request).await {
        Err(HeadlessRenderError::SpawnFailed { .. }) => {}
        other => panic!("expected SpawnFailed, got {other:?}"),
    }
    assert!(
        !dest.join("frame_000000.png").exists(),
        "first published frame must be rolled back"
    );
    let leftovers: Vec<PathBuf> = std::fs::read_dir(&dest)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.is_file())
        .collect();
    assert!(
        leftovers.is_empty(),
        "zero partial batch files may remain, got {leftovers:?}"
    );
}

#[tokio::test]
async fn adapter_rejects_mismatched_shot_render_spec() {
    let root = TempRoot::new("adaptermismatch");
    let mock = write_mock(root.path(), "ok", "adaptermismatch");
    let renderer = renderer_for(
        &mock,
        root.path(),
        limits(Duration::from_secs(20), DEFAULT_MAX_DIAGNOSTICS_BYTES),
    );
    let scene = compiled_shot();
    let hash = compiled_scene_input_hash(&scene);
    let adapter = HeadlessFrameRangeRenderer::new(renderer, scene);
    for (label, spec) in [
        (
            "wrong shot_id",
            ShotRenderSpec::new(
                "shot:other".to_string(),
                FrameRange::new(0, 120).unwrap(),
                Revision::new(1),
                "headless".to_string(),
                1080,
                1920,
                Fps::new(24).unwrap(),
                hash.clone(),
            )
            .unwrap(),
        ),
        (
            "wrong dimensions",
            ShotRenderSpec::new(
                "shot:1".to_string(),
                FrameRange::new(0, 120).unwrap(),
                Revision::new(1),
                "headless".to_string(),
                640,
                480,
                Fps::new(24).unwrap(),
                hash.clone(),
            )
            .unwrap(),
        ),
        (
            "wrong scene hash",
            ShotRenderSpec::new(
                "shot:1".to_string(),
                FrameRange::new(0, 120).unwrap(),
                Revision::new(1),
                "headless".to_string(),
                1080,
                1920,
                Fps::new(24).unwrap(),
                ContentHash::new(sha256_hex(b"wrong-scene")).unwrap(),
            )
            .unwrap(),
        ),
    ] {
        let err = adapter
            .render_frame(&spec, 3)
            .await
            .expect_err(&format!("{label} spec must fail cleanly"));
        assert!(!err.retryable, "{label} mismatch must be non-retryable");
    }
}

#[tokio::test]
async fn invalid_limits_and_out_of_range_frames_fail_before_spawn() {
    assert!(matches!(
        RenderResourceLimits::new(
            Duration::ZERO,
            2,
            DEFAULT_MAX_OUTPUT_FRAME_BYTES,
            DEFAULT_MAX_DIAGNOSTICS_BYTES,
            10,
        ),
        Err(HeadlessRenderError::InvalidConfig { .. })
    ));
    assert!(matches!(
        RenderResourceLimits::new(
            Duration::from_secs(5),
            0,
            DEFAULT_MAX_OUTPUT_FRAME_BYTES,
            DEFAULT_MAX_DIAGNOSTICS_BYTES,
            10,
        ),
        Err(HeadlessRenderError::InvalidConfig { .. })
    ));
    assert!(matches!(
        RenderResourceLimits::new(
            Duration::from_secs(5),
            2,
            DEFAULT_MAX_OUTPUT_FRAME_BYTES,
            DEFAULT_MAX_DIAGNOSTICS_BYTES,
            36_001,
        ),
        Err(HeadlessRenderError::InvalidConfig { .. })
    ));

    let root = TempRoot::new("invalid");
    let mock = write_mock(root.path(), "ok", "invalid");
    let renderer = renderer_for(
        &mock,
        root.path(),
        limits(Duration::from_secs(20), DEFAULT_MAX_DIAGNOSTICS_BYTES),
    );
    // Frame 120 is outside shot-01's [0, 120) interval.
    let request = HeadlessRenderRequest::new(compiled_shot(), FrameSelection::SingleFrame(120));
    match renderer.render(&request).await {
        Err(HeadlessRenderError::InvalidRequest { .. }) => {}
        other => panic!("expected InvalidRequest, got {other:?}"),
    }
    assert!(matches!(
        FrameSelection::Range {
            start_frame: 5,
            end_frame_exclusive: 5
        }
        .frames(),
        Err(HeadlessRenderError::InvalidRequest { .. })
    ));
    assert!(matches!(
        FrameSelection::Keyframes(vec![]).frames(),
        Err(HeadlessRenderError::InvalidRequest { .. })
    ));
}

#[test]
fn trusted_render_driver_parses_and_renders_each_requested_frame() {
    let driver = TRUSTED_BLENDER_HEADLESS_RENDER_PY;
    // Static contract of the emitted driver.
    assert!(driver.contains("from loader import load_manifest"));
    assert!(driver.contains("load_manifest(manifest_path)"));
    assert!(driver.contains("loader.main(manifest)"));
    assert!(driver.contains("argv.index(\"--output-dir\")"));
    assert!(driver.contains("argv.index(\"--frames\")"));
    assert!(driver.contains("scene.render.image_settings.file_format = 'PNG'"));
    assert!(driver.contains("scene.frame_set(f)"));
    assert!(driver.contains("bpy.ops.render.render(write_still=True)"));
    assert!(driver.contains("print(f\"SLATE_PROGRESS frame={f}\", flush=True)"));
    for forbidden in ["eval(", "exec(", "subprocess", "os.system"] {
        assert!(!driver.contains(forbidden), "driver contains {forbidden}");
    }

    let root = TempRoot::new("driver");
    // AST validity of the exact emitted bytes.
    let driver_path = root.path().join("render_driver.py");
    std::fs::write(&driver_path, driver).unwrap();
    let output = std::process::Command::new("python3")
        .arg("-c")
        .arg("import ast,sys; ast.parse(open(sys.argv[1]).read()); print('ok')")
        .arg(&driver_path)
        .output()
        .expect("python3 must be available for the offline AST check");
    assert!(
        output.status.success(),
        "driver AST check failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    // Clean end-to-end run of `--python <render_driver.py> -- <manifest>
    // --output-dir <dir> --frames <csv>` against stub bpy/loader modules
    // placed next to the driver (real Blender is unavailable offline).
    std::fs::write(
        root.path().join("loader.py"),
        "import json, os\n\
         def load_manifest(path=None):\n\
         \x20   here = os.path.dirname(os.path.abspath(__file__))\n\
         \x20   with open(os.path.join(here, 'load_calls.json'), 'w') as fh:\n\
         \x20       json.dump({'load_manifest': path}, fh)\n\
         \x20   with open(path) as fh:\n\
         \x20       return json.load(fh)\n\
         def main(manifest=None):\n\
         \x20   here = os.path.dirname(os.path.abspath(__file__))\n\
         \x20   with open(os.path.join(here, 'main_calls.json'), 'w') as fh:\n\
         \x20       json.dump(manifest, fh)\n",
    )
    .unwrap();
    std::fs::write(
        root.path().join("bpy.py"),
        "class _ImageSettings:\n\
         \x20   file_format = None\n\
         class _Render:\n\
         \x20   def __init__(self):\n\
         \x20       self.image_settings = _ImageSettings()\n\
         \x20       self.filepath = ''\n\
         class _Scene:\n\
         \x20   def __init__(self):\n\
         \x20       self.render = _Render()\n\
         \x20   def frame_set(self, f):\n\
         \x20       self.frame = f\n\
         class _Context:\n\
         \x20   def __init__(self):\n\
         \x20       self.scene = _Scene()\n\
         context = _Context()\n\
         class _RenderOp:\n\
         \x20   @staticmethod\n\
         \x20   def render(write_still=False):\n\
         \x20       assert write_still is True\n\
         \x20       assert context.scene.render.image_settings.file_format == 'PNG'\n\
         \x20       with open(context.scene.render.filepath, 'wb') as fh:\n\
         \x20           fh.write(b'\\x89PNG\\r\\n\\x1a\\nfake')\n\
         class _Ops:\n\
         \x20   render = _RenderOp()\n\
         ops = _Ops()\n",
    )
    .unwrap();
    let manifest_path = root.path().join("scene_manifest.json");
    std::fs::write(&manifest_path, "{\"fake\": true}").unwrap();
    let frames_dir = root.path().join("frames");
    let output = std::process::Command::new("python3")
        .arg(&driver_path)
        .arg("--")
        .arg(&manifest_path)
        .arg("--output-dir")
        .arg(&frames_dir)
        .arg("--frames")
        .arg("0,2")
        .output()
        .expect("python3 must run the render driver");
    assert!(
        output.status.success(),
        "driver run failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("SLATE_PROGRESS frame=0"),
        "stdout: {stdout}"
    );
    assert!(
        stdout.contains("SLATE_PROGRESS frame=2"),
        "stdout: {stdout}"
    );
    assert!(frames_dir.join("frame_000000.png").exists());
    assert!(frames_dir.join("frame_000002.png").exists());
    let load_calls = std::fs::read_to_string(root.path().join("load_calls.json")).unwrap();
    assert!(
        load_calls.contains(&manifest_path.to_string_lossy().into_owned()),
        "load_manifest(manifest_path) must be called, got {load_calls}"
    );
    let main_calls = std::fs::read_to_string(root.path().join("main_calls.json")).unwrap();
    assert!(main_calls.contains("\"fake\": true"), "got {main_calls}");
}

#[tokio::test]
async fn failed_batch_rollback_preserves_preexisting_frame() {
    let root = TempRoot::new("pubpreserve");
    let mock = write_mock(root.path(), "ok", "pubpreserve");
    let dest = root.path().join("published");
    std::fs::create_dir_all(&dest).unwrap();
    // Pre-existing frame in the reused output dir, plus a directory at
    // the second frame's path so publication fails after frame 0 has
    // replaced the pre-existing file.
    let sentinel = b"pre-existing-old-frame-bytes";
    std::fs::write(dest.join("frame_000000.png"), sentinel).unwrap();
    std::fs::create_dir(dest.join("frame_000001.png")).unwrap();
    let renderer = HeadlessBlenderRenderer::new(
        HeadlessRenderConfig::new(
            mock.clone(),
            root.path().join("ws"),
            limits(Duration::from_secs(20), DEFAULT_MAX_DIAGNOSTICS_BYTES),
        )
        .unwrap()
        .with_output_dir(&dest),
    )
    .unwrap();
    let request =
        HeadlessRenderRequest::new(compiled_shot(), FrameSelection::Keyframes(vec![0, 1]));
    match renderer.render(&request).await {
        Err(HeadlessRenderError::SpawnFailed { .. }) => {}
        other => panic!("expected SpawnFailed, got {other:?}"),
    }
    // Rollback must restore (never delete) the pre-existing file.
    let restored = std::fs::read(dest.join("frame_000000.png"))
        .expect("pre-existing frame must survive rollback");
    assert_eq!(
        restored, sentinel,
        "pre-existing frame bytes must be restored untouched"
    );
    assert!(dest.join("frame_000001.png").is_dir());
    let leftovers: Vec<PathBuf> = std::fs::read_dir(&dest)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.is_file() && p.file_name().unwrap() != "frame_000000.png")
        .collect();
    assert!(
        leftovers.is_empty(),
        "no staged/backup leftovers may remain, got {leftovers:?}"
    );
}
