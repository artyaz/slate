//! Headless Blender frame-range rendering with bounded resources
//! (SLA-74).
//!
//! [`HeadlessBlenderRenderer`] launches Blender in an isolated,
//! owner-only run directory for a single frame, a contiguous range, or
//! an explicit keyframe set. The trusted static render driver
//! ([`TRUSTED_BLENDER_HEADLESS_RENDER_PY`]) imports the trusted static
//! loader ([`crate::blender_compiler::TRUSTED_BLENDER_LOADER_PY`]),
//! loads the compiled scene manifest
//! ([`crate::to_blender_payload_json`]) as pure data, builds the scene,
//! and renders every requested frame: no model-authored string is ever
//! interpolated into code.
//!
//! The worker runs with a strict wall-clock deadline, cooperative
//! cancellation, scrubbed environment, and bounded stdout/stderr drains
//! (aborted under a short grace bound after a kill, so descendants
//! holding the pipes can never hang the caller). On success EVERY
//! requested frame file is re-validated as a real PNG of the compiled
//! dimensions before any output is reported; a timeout, cancellation,
//! non-zero exit, missing frame, or corrupt frame is an error and
//! never yields a successful report.

#![forbid(unsafe_code)]

use sha2::{Digest, Sha256};
use slate_domain::{CancellationToken, ContentHash};
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::process::Command;

use crate::blender_compiler::{
    to_blender_payload_json, AssetCatalog, BlenderSceneCompiler, CompiledBlenderScene,
    TRUSTED_BLENDER_LOADER_PY,
};
use crate::resumable_render::{
    validate_png_bytes, FrameRangeRenderer, FrameRenderError, ShotRenderSpec,
};

/// Producing stage recorded for headless-rendered frames.
pub const HEADLESS_RENDER_STAGE: &str = "headless-render";
/// Absolute frame-count ceiling for one headless job (300s at 120fps).
pub const MAX_HEADLESS_RENDER_FRAMES: u64 = 36_000;
/// Fps ceiling for one headless job, mirroring the resumable renderer.
pub const MAX_HEADLESS_RENDER_FPS: u32 = 120;
/// Default wall-clock bound for one headless job.
pub const DEFAULT_HEADLESS_TIMEOUT: Duration = Duration::from_secs(600);
/// Longest accepted wall-clock timeout for one headless job.
pub const MAX_HEADLESS_TIMEOUT_SECS: u64 = 86_400;
/// Default Blender thread count passed via `--threads`.
pub const DEFAULT_HEADLESS_MAX_THREADS: u32 = 4;
/// Ceiling on the `--threads` value.
pub const MAX_HEADLESS_THREADS: u32 = 1024;
/// Default per-frame PNG size cap (32 MiB).
pub const DEFAULT_MAX_OUTPUT_FRAME_BYTES: usize = 32 * 1024 * 1024;
/// Default cap on retained stdout/stderr diagnostics (256 KiB each).
pub const DEFAULT_MAX_DIAGNOSTICS_BYTES: usize = 256 * 1024;
/// Ceiling on the diagnostics retention cap.
pub const MAX_DIAGNOSTICS_BYTES_CAP: usize = 16 * 1024 * 1024;
/// Grace bound for pipe drains after a kill.
const POST_KILL_GRACE: Duration = Duration::from_secs(1);

/// Trusted static headless render driver, emitted as `render_driver.py`
/// next to `loader.py` ([`TRUSTED_BLENDER_LOADER_PY`]) in the isolated
/// run directory and invoked as
/// `--python <render_driver.py> -- <manifest> --output-dir <dir> --frames <spec>`.
/// It calls `load_manifest(manifest_path)` from `loader.py`, builds the
/// scene via `loader.main(manifest)`, then parses `--output-dir` and
/// `--frames` from `sys.argv` after `--` and renders each requested
/// frame as PNG. No model-authored string is interpolated into it.
pub const TRUSTED_BLENDER_HEADLESS_RENDER_PY: &str = r##""""Trusted Slate headless render driver: manifest scene -> PNG frames.

Imports load_manifest(manifest_path) from loader.py, builds the scene
via loader.main(manifest), parses --output-dir and --frames from
sys.argv after "--", and renders every requested frame.
"""

import os
import sys

try:
    _SCRIPT_DIR = os.path.dirname(os.path.abspath(__file__))
except NameError:
    _SCRIPT_DIR = os.getcwd()
if _SCRIPT_DIR not in sys.path:
    sys.path.insert(0, _SCRIPT_DIR)

import bpy

import loader
from loader import load_manifest


def parse_frames(spec):
    spec = spec.strip()
    if ":" in spec:
        start, end_exclusive = spec.split(":", 1)
        return list(range(int(start), int(end_exclusive)))
    if "," in spec:
        return [int(part) for part in spec.split(",") if part.strip()]
    return [int(spec)]


def main():
    argv = sys.argv[sys.argv.index("--") + 1:] if "--" in sys.argv else []
    manifest_path = argv[0]
    manifest = load_manifest(manifest_path)
    loader.main(manifest)
    output_dir = argv[argv.index("--output-dir") + 1]
    frames_spec = argv[argv.index("--frames") + 1]
    scene = bpy.context.scene
    scene.render.image_settings.file_format = 'PNG'
    os.makedirs(output_dir, exist_ok=True)
    for f in parse_frames(frames_spec):
        scene.frame_set(f)
        scene.render.filepath = os.path.join(output_dir, f"frame_{f:06d}.png")
        bpy.ops.render.render(write_still=True)
        print(f"SLATE_PROGRESS frame={f}", flush=True)


if __name__ == "__main__":
    main()
"##;
/// Sensitive environment variables stripped from the child.
const SENSITIVE_ENV_VARS: [&str; 6] = [
    "SLATE_PROVIDER_API_KEY",
    "OPENAI_API_KEY",
    "ANTHROPIC_API_KEY",
    "AWS_SECRET_ACCESS_KEY",
    "GITHUB_TOKEN",
    "GH_TOKEN",
];

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Remove credential values from captured diagnostics: values of known
/// sensitive variables present in this process's environment, and any
/// `KEY=value` token following a known sensitive variable name.
fn scrub_credentials(text: &[u8]) -> String {
    let mut out = String::from_utf8_lossy(text).into_owned();
    for key in SENSITIVE_ENV_VARS {
        if let Ok(value) = std::env::var(key) {
            if !value.is_empty() {
                out = out.replace(&value, "[REDACTED]");
            }
        }
        for prefix in [format!("{key}="), format!("{key}: ")] {
            while let Some(pos) = out.find(&prefix) {
                let start = pos + prefix.len();
                let end = out[start..]
                    .find(|c: char| c.is_whitespace() || c == '"' || c == '\'')
                    .map(|i| start + i)
                    .unwrap_or(out.len());
                if end > start {
                    out.replace_range(start..end, "[REDACTED]");
                } else {
                    break;
                }
            }
        }
    }
    out
}

/// Bounded resources for one headless job. Every field is validated by
/// [`RenderResourceLimits::new`] before anything is spawned.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenderResourceLimits {
    /// Strict wall-clock ceiling for the whole job (must be positive).
    pub timeout: Duration,
    /// Blender `--threads <N>` value (1..=[`MAX_HEADLESS_THREADS`]).
    pub max_threads: u32,
    /// Per-frame PNG byte cap (32 MiB by default).
    pub max_output_frame_bytes: usize,
    /// Retained stdout/stderr cap per stream.
    pub max_diagnostics_bytes: usize,
    /// Frame-count ceiling for one job (at most 36_000).
    pub max_frames_per_job: u64,
}

impl RenderResourceLimits {
    /// Validating constructor.
    pub fn new(
        timeout: Duration,
        max_threads: u32,
        max_output_frame_bytes: usize,
        max_diagnostics_bytes: usize,
        max_frames_per_job: u64,
    ) -> Result<Self, HeadlessRenderError> {
        let limits = Self {
            timeout,
            max_threads,
            max_output_frame_bytes,
            max_diagnostics_bytes,
            max_frames_per_job,
        };
        limits.validate()?;
        Ok(limits)
    }
    /// Limits with the documented defaults.
    pub fn with_defaults(timeout: Duration) -> Result<Self, HeadlessRenderError> {
        Self::new(
            timeout,
            DEFAULT_HEADLESS_MAX_THREADS,
            DEFAULT_MAX_OUTPUT_FRAME_BYTES,
            DEFAULT_MAX_DIAGNOSTICS_BYTES,
            MAX_HEADLESS_RENDER_FRAMES,
        )
    }
    /// Reject zero/over-long timeouts and out-of-range caps.
    pub fn validate(&self) -> Result<(), HeadlessRenderError> {
        let invalid = |reason: String| HeadlessRenderError::InvalidConfig { reason };
        if self.timeout.is_zero() {
            return Err(invalid("timeout must be positive".to_string()));
        }
        if self.timeout.as_secs() > MAX_HEADLESS_TIMEOUT_SECS {
            return Err(invalid(format!(
                "timeout {}s exceeds MAX_HEADLESS_TIMEOUT_SECS {MAX_HEADLESS_TIMEOUT_SECS}",
                self.timeout.as_secs()
            )));
        }
        if self.max_threads == 0 || self.max_threads > MAX_HEADLESS_THREADS {
            return Err(invalid(format!(
                "max_threads {} outside [1, {MAX_HEADLESS_THREADS}]",
                self.max_threads
            )));
        }
        if self.max_output_frame_bytes == 0 {
            return Err(invalid(
                "max_output_frame_bytes must be positive".to_string(),
            ));
        }
        if self.max_diagnostics_bytes == 0 || self.max_diagnostics_bytes > MAX_DIAGNOSTICS_BYTES_CAP
        {
            return Err(invalid(format!(
                "max_diagnostics_bytes {} outside (0, {MAX_DIAGNOSTICS_BYTES_CAP}]",
                self.max_diagnostics_bytes
            )));
        }
        if self.max_frames_per_job == 0 || self.max_frames_per_job > MAX_HEADLESS_RENDER_FRAMES {
            return Err(invalid(format!(
                "max_frames_per_job {} outside [1, {MAX_HEADLESS_RENDER_FRAMES}]",
                self.max_frames_per_job
            )));
        }
        Ok(())
    }
}

impl Default for RenderResourceLimits {
    fn default() -> Self {
        Self {
            timeout: DEFAULT_HEADLESS_TIMEOUT,
            max_threads: DEFAULT_HEADLESS_MAX_THREADS,
            max_output_frame_bytes: DEFAULT_MAX_OUTPUT_FRAME_BYTES,
            max_diagnostics_bytes: DEFAULT_MAX_DIAGNOSTICS_BYTES,
            max_frames_per_job: MAX_HEADLESS_RENDER_FRAMES,
        }
    }
}

/// Which frames of a shot one job renders.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FrameSelection {
    /// Exactly one frame (e.g. the first frame of a shot).
    SingleFrame(u64),
    /// Contiguous frames `[start_frame, end_frame_exclusive)`.
    Range {
        start_frame: u64,
        end_frame_exclusive: u64,
    },
    /// An explicit set (e.g. first and last frame: `[0, 119]`).
    Keyframes(Vec<u64>),
}

impl FrameSelection {
    /// The frame numbers to render, in ascending order. The count is
    /// checked before any vector is sized from a hostile range.
    pub fn frames(&self) -> Result<Vec<u64>, HeadlessRenderError> {
        let invalid = |reason: String| HeadlessRenderError::InvalidRequest { reason };
        match self {
            Self::SingleFrame(frame) => Ok(vec![*frame]),
            Self::Range {
                start_frame,
                end_frame_exclusive,
            } => {
                if end_frame_exclusive <= start_frame {
                    return Err(invalid(format!(
                        "range end {end_frame_exclusive} must exceed start {start_frame}"
                    )));
                }
                let count = end_frame_exclusive - start_frame;
                if count > MAX_HEADLESS_RENDER_FRAMES {
                    return Err(invalid(format!(
                        "range frame count {count} exceeds MAX_HEADLESS_RENDER_FRAMES {MAX_HEADLESS_RENDER_FRAMES}"
                    )));
                }
                Ok((*start_frame..*end_frame_exclusive).collect())
            }
            Self::Keyframes(frames) => {
                if frames.is_empty() {
                    return Err(invalid("keyframes selection must not be empty".to_string()));
                }
                if frames.len() as u64 > MAX_HEADLESS_RENDER_FRAMES {
                    return Err(invalid(format!(
                        "keyframes count {} exceeds {MAX_HEADLESS_RENDER_FRAMES}",
                        frames.len()
                    )));
                }
                let mut sorted = frames.clone();
                sorted.sort_unstable();
                sorted.dedup();
                Ok(sorted)
            }
        }
    }
    /// Frame-spec argument passed to the loader after `--frames`:
    /// `N` for a single frame, `start:end_exclusive` for a range, and a
    /// comma list for keyframes.
    pub fn spec_string(&self) -> Result<String, HeadlessRenderError> {
        let frames = self.frames()?;
        Ok(match self {
            Self::SingleFrame(_) => frames[0].to_string(),
            Self::Range {
                start_frame,
                end_frame_exclusive,
            } => format!("{start_frame}:{end_frame_exclusive}"),
            Self::Keyframes(_) => frames
                .iter()
                .map(u64::to_string)
                .collect::<Vec<_>>()
                .join(","),
        })
    }
    pub fn frame_count(&self) -> Result<u64, HeadlessRenderError> {
        Ok(self.frames()?.len() as u64)
    }
}

/// Configuration for [`HeadlessBlenderRenderer`].
#[derive(Clone, Debug)]
pub struct HeadlessRenderConfig {
    /// Blender executable (default `"blender"`); tests point this at a
    /// mock worker script.
    pub blender_executable: PathBuf,
    /// Root under which the isolated run directory is created.
    pub workspace_root: PathBuf,
    /// Resource limits for every job.
    pub limits: RenderResourceLimits,
    /// When set, verified frames are atomically moved here and the run
    /// directory is removed. When unset, the run directory is retained
    /// and its paths are reported (the caller owns cleanup).
    pub output_dir: Option<PathBuf>,
}

impl Default for HeadlessRenderConfig {
    fn default() -> Self {
        Self {
            blender_executable: PathBuf::from("blender"),
            workspace_root: std::env::temp_dir(),
            limits: RenderResourceLimits::default(),
            output_dir: None,
        }
    }
}

impl HeadlessRenderConfig {
    /// Config for `blender_executable` under `workspace_root`.
    pub fn new(
        blender_executable: impl Into<PathBuf>,
        workspace_root: impl Into<PathBuf>,
        limits: RenderResourceLimits,
    ) -> Result<Self, HeadlessRenderError> {
        let config = Self {
            blender_executable: blender_executable.into(),
            workspace_root: workspace_root.into(),
            limits,
            output_dir: None,
        };
        config.validate()?;
        Ok(config)
    }
    pub fn with_output_dir(mut self, output_dir: impl Into<PathBuf>) -> Self {
        self.output_dir = Some(output_dir.into());
        self
    }
    /// Reject an empty executable/workspace and invalid limits.
    pub fn validate(&self) -> Result<(), HeadlessRenderError> {
        if self.blender_executable.as_os_str().is_empty() {
            return Err(HeadlessRenderError::InvalidConfig {
                reason: "blender_executable must not be empty".to_string(),
            });
        }
        if self.workspace_root.as_os_str().is_empty() {
            return Err(HeadlessRenderError::InvalidConfig {
                reason: "workspace_root must not be empty".to_string(),
            });
        }
        self.limits.validate()
    }
}

/// One validated headless render request.
#[derive(Clone, Debug)]
pub struct HeadlessRenderRequest {
    /// Compiled scene IR (pure data; see `blender_compiler`).
    pub scene: CompiledBlenderScene,
    /// Frames to render.
    pub selection: FrameSelection,
    /// Optional cooperative cancellation token.
    pub cancellation: Option<CancellationToken>,
    /// Optional cooperative cancellation watch flag.
    pub cancel_watch: Option<tokio::sync::watch::Receiver<bool>>,
}

impl HeadlessRenderRequest {
    pub fn new(scene: CompiledBlenderScene, selection: FrameSelection) -> Self {
        Self {
            scene,
            selection,
            cancellation: None,
            cancel_watch: None,
        }
    }
    /// Compile a validated shot document with the trusted compiler and
    /// build the request (zero executable model content is passed).
    pub fn from_shot_document(
        doc: &slate_domain::ShotDocument,
        catalog: &impl AssetCatalog,
        selection: FrameSelection,
    ) -> Result<Self, HeadlessRenderError> {
        let scene = BlenderSceneCompiler::compile(doc, catalog).map_err(|e| {
            HeadlessRenderError::CompileFailed {
                reason: format!("shot compilation failed: {e}"),
            }
        })?;
        Ok(Self::new(scene, selection))
    }
    pub fn with_cancellation(mut self, token: CancellationToken) -> Self {
        self.cancellation = Some(token);
        self
    }
    pub fn with_cancel_watch(mut self, receiver: tokio::sync::watch::Receiver<bool>) -> Self {
        self.cancel_watch = Some(receiver);
        self
    }
    fn is_cancelled(&self) -> bool {
        if self.cancellation.as_ref().is_some_and(|t| t.is_cancelled()) {
            return true;
        }
        self.cancel_watch.as_ref().is_some_and(|rx| *rx.borrow())
    }
}

/// One progress line parsed from the worker's bounded output.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenderProgressEvent {
    pub frame: u64,
    /// 1-based count of progress events seen so far in this job.
    pub completed: u64,
    /// Total frames requested in this job.
    pub total: u64,
    /// The (bounded) raw output line that carried the progress.
    pub raw_line: String,
}

/// One verified output frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenderedFrameOutput {
    pub frame: u64,
    pub path: PathBuf,
    pub content_hash: ContentHash,
    pub size_bytes: u64,
}

/// Bounded, credential-scrubbed diagnostics from one worker run.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HeadlessRenderDiagnostics {
    pub stdout_tail: String,
    pub stderr_tail: String,
    pub stdout_total_bytes: u64,
    pub stderr_total_bytes: u64,
    pub stdout_truncated: bool,
    pub stderr_truncated: bool,
    pub progress_events: Vec<RenderProgressEvent>,
    pub exit_code: Option<i32>,
    pub duration: Duration,
}

/// A fully verified headless render. Exists only when every requested
/// frame passed PNG validation; partial output is never reported here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeadlessRenderReport {
    pub shot_id: String,
    pub frames: Vec<RenderedFrameOutput>,
    pub progress_events: Vec<RenderProgressEvent>,
    pub diagnostics: HeadlessRenderDiagnostics,
    /// Retained isolated run directory, when frames stay there.
    pub run_dir: Option<PathBuf>,
    /// Directory containing the reported frame files.
    pub output_dir: PathBuf,
    pub exit_code: Option<i32>,
    pub duration: Duration,
}

/// Errors from a headless render. Timeout and cancellation are errors
/// carrying diagnostics and the partial files that were discarded;
/// incomplete output is never reported as success.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HeadlessRenderError {
    InvalidConfig {
        reason: String,
    },
    InvalidRequest {
        reason: String,
    },
    CompileFailed {
        reason: String,
    },
    SpawnFailed {
        reason: String,
    },
    TimedOut {
        diagnostics: Box<HeadlessRenderDiagnostics>,
        partial_files_discarded: Vec<PathBuf>,
    },
    Cancelled {
        diagnostics: Box<HeadlessRenderDiagnostics>,
        partial_files_discarded: Vec<PathBuf>,
    },
    WorkerFailed {
        exit_code: Option<i32>,
        diagnostics: Box<HeadlessRenderDiagnostics>,
    },
    /// One or more requested frames are missing after a zero exit.
    IncompleteOutput {
        reason: String,
        missing_frames: Vec<u64>,
        diagnostics: Box<HeadlessRenderDiagnostics>,
    },
    /// One requested frame file exists but is unsafe or not a valid PNG.
    InvalidFrameOutput {
        frame: u64,
        reason: String,
        diagnostics: Box<HeadlessRenderDiagnostics>,
    },
}
impl fmt::Display for HeadlessRenderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidConfig { reason } => write!(f, "invalid headless render config: {reason}"),
            Self::InvalidRequest { reason } => {
                write!(f, "invalid headless render request: {reason}")
            }
            Self::CompileFailed { reason } => write!(f, "{reason}"),
            Self::SpawnFailed { reason } => write!(f, "failed to spawn headless worker: {reason}"),
            Self::TimedOut {
                partial_files_discarded,
                ..
            } => write!(
                f,
                "headless render timed out; {} partial file(s) discarded",
                partial_files_discarded.len()
            ),
            Self::Cancelled {
                partial_files_discarded,
                ..
            } => write!(
                f,
                "headless render cancelled; {} partial file(s) discarded",
                partial_files_discarded.len()
            ),
            Self::WorkerFailed { exit_code, .. } => {
                write!(f, "headless worker failed with exit code {exit_code:?}")
            }
            Self::IncompleteOutput { reason, .. } => {
                write!(f, "incomplete headless render output: {reason}")
            }
            Self::InvalidFrameOutput { frame, reason, .. } => {
                write!(f, "invalid rendered frame {frame}: {reason}")
            }
        }
    }
}
impl std::error::Error for HeadlessRenderError {}

/// Exact argv (excluding the executable) for one headless job. Pure and
/// offline-testable: the manifest and selector travel as data after
/// `--python <render_driver> --`.
pub fn build_headless_blender_args(
    driver_path: &Path,
    manifest_path: &Path,
    output_dir: &Path,
    max_threads: u32,
    frame_spec: &str,
) -> Vec<String> {
    vec![
        "--background".to_string(),
        "--factory-startup".to_string(),
        "--python-exit-code".to_string(),
        "1".to_string(),
        "--threads".to_string(),
        max_threads.to_string(),
        "--python".to_string(),
        driver_path.to_string_lossy().into_owned(),
        "--".to_string(),
        manifest_path.to_string_lossy().into_owned(),
        "--output-dir".to_string(),
        output_dir.to_string_lossy().into_owned(),
        "--frames".to_string(),
        frame_spec.to_string(),
    ]
}

/// Canonical frame file name for one frame number.
pub fn frame_file_name(frame: u64) -> String {
    format!("frame_{frame:06}.png")
}

fn parse_uint_after(text: &str, marker: &str) -> Option<u64> {
    let pos = text.find(marker)? + marker.len();
    let digits: String = text[pos..]
        .chars()
        .skip_while(|c| *c == ' ')
        .take_while(|c| c.is_ascii_digit())
        .collect();
    if digits.is_empty() {
        None
    } else {
        digits.parse().ok()
    }
}

/// Parse a progress frame number from one output line: a structured
/// `SLATE_PROGRESS frame=<N>` line, else Blender's `Fra:<N>` log.
fn parse_progress_frame(line: &str) -> Option<u64> {
    if line.contains("SLATE_PROGRESS") {
        if let Some(frame) = parse_uint_after(line, "frame=") {
            return Some(frame);
        }
    }
    parse_uint_after(line, "Fra:")
}

fn entropy_suffix() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let seed = format!(
        "{}:{nanos}:{}",
        std::process::id(),
        std::thread::current().name().unwrap_or("")
    );
    sha256_hex(seed.as_bytes())[..16].to_string()
}

#[cfg(unix)]
fn create_dir_700(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new().mode(0o700).create(path)
}

#[cfg(not(unix))]
fn create_dir_700(path: &Path) -> std::io::Result<()> {
    std::fs::create_dir(path)
}

fn write_file_600(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)?;
        file.write_all(bytes)
    }
    #[cfg(not(unix))]
    {
        std::fs::write(path, bytes)
    }
}

/// One bounded pipe drain result: retained tail, true total, and the
/// progress lines parsed on the fly (bounded count per line).
struct DrainResult {
    tail: Vec<u8>,
    total: u64,
    progress: Vec<(u64, String)>,
}

/// Drain a pipe to EOF retaining only the last `cap` bytes, counting
/// the true total, and parsing progress lines incrementally so memory
/// never grows with worker output volume.
async fn drain_bounded<R: tokio::io::AsyncRead + Unpin>(
    reader: &mut R,
    cap: usize,
    max_progress_events: usize,
    collect_progress: bool,
) -> DrainResult {
    let mut tail: Vec<u8> = Vec::new();
    let mut total: u64 = 0;
    let mut line: Vec<u8> = Vec::new();
    let mut progress: Vec<(u64, String)> = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        match reader.read(&mut chunk).await {
            Ok(0) => break,
            Ok(n) => {
                total = total.saturating_add(n as u64);
                let bytes = &chunk[..n];
                // Retain tail only.
                tail.extend_from_slice(bytes);
                if tail.len() > cap {
                    let drop = tail.len() - cap;
                    tail.drain(..drop);
                }
                if collect_progress {
                    for &b in bytes {
                        if b == b'\n' {
                            if progress.len() < max_progress_events {
                                let text = String::from_utf8_lossy(&line).into_owned();
                                if let Some(frame) = parse_progress_frame(&text) {
                                    let raw: String = text.chars().take(512).collect();
                                    progress.push((frame, raw));
                                }
                            }
                            line.clear();
                        } else if line.len() < 1024 {
                            line.push(b);
                        }
                    }
                }
            }
            Err(_) => break,
        }
    }
    if collect_progress && progress.len() < max_progress_events && !line.is_empty() {
        let text = String::from_utf8_lossy(&line).into_owned();
        if let Some(frame) = parse_progress_frame(&text) {
            let raw: String = text.chars().take(512).collect();
            progress.push((frame, raw));
        }
    }
    DrainResult {
        tail,
        total,
        progress,
    }
}

/// Join a drain task bounded by `deadline`; on expiry abort it so a
/// descendant holding the pipe can never hang the caller past it.
async fn join_drain_bounded(
    task: Option<tokio::task::JoinHandle<DrainResult>>,
    deadline: tokio::time::Instant,
) -> DrainResult {
    match task {
        None => DrainResult {
            tail: Vec::new(),
            total: 0,
            progress: Vec::new(),
        },
        Some(mut task) => match tokio::time::timeout_at(deadline, &mut task).await {
            Ok(joined) => joined.unwrap_or(DrainResult {
                tail: Vec::new(),
                total: 0,
                progress: Vec::new(),
            }),
            Err(_) => {
                task.abort();
                let _ = (&mut task).await;
                DrainResult {
                    tail: Vec::new(),
                    total: 0,
                    progress: Vec::new(),
                }
            }
        },
    }
}

fn build_progress_events(drained: &[(u64, String)], total: u64) -> Vec<RenderProgressEvent> {
    drained
        .iter()
        .enumerate()
        .map(|(i, (frame, raw_line))| RenderProgressEvent {
            frame: *frame,
            completed: (i as u64 + 1).min(total.max(1)),
            total,
            raw_line: raw_line.clone(),
        })
        .collect()
}

fn make_diagnostics(
    stdout: &DrainResult,
    stderr: &DrainResult,
    cap: usize,
    total_frames: u64,
    exit_code: Option<i32>,
    duration: Duration,
) -> HeadlessRenderDiagnostics {
    HeadlessRenderDiagnostics {
        stdout_tail: scrub_credentials(&stdout.tail),
        stderr_tail: scrub_credentials(&stderr.tail),
        stdout_total_bytes: stdout.total,
        stderr_total_bytes: stderr.total,
        stdout_truncated: stdout.total > cap as u64,
        stderr_truncated: stderr.total > cap as u64,
        progress_events: build_progress_events(&stdout.progress, total_frames),
        exit_code,
        duration,
    }
}

/// RAII guard removing a retained run directory on drop, including
/// early `?` returns after the guard is created.
struct RetainedRunDirGuard(Option<PathBuf>);

impl Drop for RetainedRunDirGuard {
    fn drop(&mut self) {
        if let Some(dir) = &self.0 {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

/// Content hash of a compiled scene's canonical manifest: the
/// authoritative `scene_input_hash` a [`ShotRenderSpec`] must carry
/// for the [`HeadlessFrameRangeRenderer`] adapter to accept it.
pub fn compiled_scene_input_hash(scene: &CompiledBlenderScene) -> ContentHash {
    ContentHash::new(sha256_hex(to_blender_payload_json(scene).as_bytes()))
        .expect("sha256 hex is a valid hash")
}

/// Bounded, isolated headless Blender renderer.
#[derive(Clone, Debug)]
pub struct HeadlessBlenderRenderer {
    config: HeadlessRenderConfig,
}

impl HeadlessBlenderRenderer {
    pub fn new(config: HeadlessRenderConfig) -> Result<Self, HeadlessRenderError> {
        config.validate()?;
        Ok(Self { config })
    }
    pub fn config(&self) -> &HeadlessRenderConfig {
        &self.config
    }
    pub fn blender_executable(&self) -> &Path {
        &self.config.blender_executable
    }

    fn validate_request(
        &self,
        request: &HeadlessRenderRequest,
        frames: &[u64],
    ) -> Result<(), HeadlessRenderError> {
        let invalid = |reason: String| HeadlessRenderError::InvalidRequest { reason };
        let scene = &request.scene;
        if scene.width_px <= 0 || scene.height_px <= 0 {
            return Err(invalid(format!(
                "compiled scene dimensions must be positive, got {}x{}",
                scene.width_px, scene.height_px
            )));
        }
        if scene.fps <= 0 || scene.fps > i64::from(MAX_HEADLESS_RENDER_FPS) {
            return Err(invalid(format!(
                "compiled scene fps {} outside [1, {MAX_HEADLESS_RENDER_FPS}]",
                scene.fps
            )));
        }
        if scene.frame_end <= scene.frame_start {
            return Err(invalid(format!(
                "compiled scene frame interval [{}, {}) is empty",
                scene.frame_start, scene.frame_end
            )));
        }
        if frames.len() as u64 > self.config.limits.max_frames_per_job {
            return Err(invalid(format!(
                "frame count {} exceeds max_frames_per_job {}",
                frames.len(),
                self.config.limits.max_frames_per_job
            )));
        }
        for &frame in frames {
            let frame_i = i64::try_from(frame)
                .map_err(|_| invalid(format!("frame {frame} does not fit the scene interval")))?;
            if frame_i < scene.frame_start || frame_i >= scene.frame_end {
                return Err(invalid(format!(
                    "frame {frame} outside compiled scene interval [{}, {})",
                    scene.frame_start, scene.frame_end
                )));
            }
        }
        Ok(())
    }

    fn create_run_dir(&self) -> Result<PathBuf, HeadlessRenderError> {
        std::fs::create_dir_all(&self.config.workspace_root).map_err(|e| {
            HeadlessRenderError::SpawnFailed {
                reason: format!(
                    "cannot create workspace root {}: {e}",
                    self.config.workspace_root.display()
                ),
            }
        })?;
        for _ in 0..64 {
            let candidate = self.config.workspace_root.join(format!(
                "slate-render-{}-{}",
                std::process::id(),
                entropy_suffix()
            ));
            match create_dir_700(&candidate) {
                Ok(()) => return Ok(candidate),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => {
                    return Err(HeadlessRenderError::SpawnFailed {
                        reason: format!("cannot create run directory: {e}"),
                    });
                }
            }
        }
        Err(HeadlessRenderError::SpawnFailed {
            reason: "could not allocate a unique run directory".to_string(),
        })
    }

    fn partial_files(&self, frames_dir: &Path, frames: &[u64]) -> Vec<PathBuf> {
        frames
            .iter()
            .map(|f| frames_dir.join(frame_file_name(*f)))
            .filter(|p| p.exists())
            .collect()
    }

    /// Compile `doc` and render `selection` without a GUI.
    pub async fn render_shot_document(
        &self,
        doc: &slate_domain::ShotDocument,
        catalog: &impl AssetCatalog,
        selection: FrameSelection,
    ) -> Result<HeadlessRenderReport, HeadlessRenderError> {
        let request = HeadlessRenderRequest::from_shot_document(doc, catalog, selection)?;
        self.render(&request).await
    }

    /// Render one frame and return its verified PNG bytes (adapter for
    /// per-frame callers; the run directory is cleaned up).
    pub async fn render_frame_bytes(
        &self,
        scene: &CompiledBlenderScene,
        frame: u64,
    ) -> Result<Vec<u8>, HeadlessRenderError> {
        let mut config = self.config.clone();
        config.output_dir = None;
        let renderer = Self::new(config)?;
        let request = HeadlessRenderRequest::new(scene.clone(), FrameSelection::SingleFrame(frame));
        let report = renderer.render(&request).await?;
        // RAII: the retained run directory is removed on every exit
        // path from here on, including a failed frame-byte read.
        let _run_dir_guard = RetainedRunDirGuard(report.run_dir.clone());
        let output = &report.frames[0];
        let bytes = std::fs::read(&output.path).map_err(|e| HeadlessRenderError::SpawnFailed {
            reason: format!("cannot read verified frame {}: {e}", output.path.display()),
        })?;
        Ok(bytes)
    }

    /// Render `request` headlessly under the configured limits. Only a
    /// fully verified frame set is reported as success.
    pub async fn render(
        &self,
        request: &HeadlessRenderRequest,
    ) -> Result<HeadlessRenderReport, HeadlessRenderError> {
        self.config.validate()?;
        let frames = request.selection.frames()?;
        self.validate_request(request, &frames)?;
        if request.is_cancelled() {
            return Err(HeadlessRenderError::Cancelled {
                diagnostics: Box::new(HeadlessRenderDiagnostics::default()),
                partial_files_discarded: Vec::new(),
            });
        }
        let frame_spec = request.selection.spec_string()?;
        let started = tokio::time::Instant::now();
        let run_dir = self.create_run_dir()?;
        match self
            .render_in_run_dir(request, &frames, &frame_spec, &run_dir, started)
            .await
        {
            Ok(report) => Ok(report),
            Err(error) => {
                let _ = std::fs::remove_dir_all(&run_dir);
                Err(error)
            }
        }
    }
}

impl HeadlessBlenderRenderer {
    #[allow(clippy::too_many_arguments)]
    async fn render_in_run_dir(
        &self,
        request: &HeadlessRenderRequest,
        frames: &[u64],
        frame_spec: &str,
        run_dir: &Path,
        started: tokio::time::Instant,
    ) -> Result<HeadlessRenderReport, HeadlessRenderError> {
        let limits = &self.config.limits;
        let frames_dir = run_dir.join("frames");
        let config_dir = run_dir.join("blender-config");
        let tmp_dir = run_dir.join("tmp");
        for dir in [&frames_dir, &config_dir, &tmp_dir] {
            create_dir_700(dir).map_err(|e| HeadlessRenderError::SpawnFailed {
                reason: format!("cannot create {}: {e}", dir.display()),
            })?;
        }
        let loader_path = run_dir.join("loader.py");
        let driver_path = run_dir.join("render_driver.py");
        let manifest_path = run_dir.join("scene_manifest.json");
        write_file_600(&loader_path, TRUSTED_BLENDER_LOADER_PY.as_bytes()).map_err(|e| {
            HeadlessRenderError::SpawnFailed {
                reason: format!("cannot write loader.py: {e}"),
            }
        })?;
        write_file_600(&driver_path, TRUSTED_BLENDER_HEADLESS_RENDER_PY.as_bytes()).map_err(
            |e| HeadlessRenderError::SpawnFailed {
                reason: format!("cannot write render_driver.py: {e}"),
            },
        )?;
        write_file_600(
            &manifest_path,
            to_blender_payload_json(&request.scene).as_bytes(),
        )
        .map_err(|e| HeadlessRenderError::SpawnFailed {
            reason: format!("cannot write scene_manifest.json: {e}"),
        })?;

        let args = build_headless_blender_args(
            &driver_path,
            &manifest_path,
            &frames_dir,
            limits.max_threads,
            frame_spec,
        );
        let deadline = started + limits.timeout;
        let mut command = Command::new(&self.config.blender_executable);
        command
            .args(&args)
            .current_dir(run_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .env("BLENDER_USER_CONFIG", &config_dir)
            .env("TMPDIR", &tmp_dir);
        for key in SENSITIVE_ENV_VARS {
            command.env_remove(key);
        }
        let mut child = command
            .spawn()
            .map_err(|e| HeadlessRenderError::SpawnFailed {
                reason: format!(
                    "failed to spawn {}: {e}",
                    self.config.blender_executable.display()
                ),
            })?;
        let cap = limits.max_diagnostics_bytes;
        let max_events = frames.len().saturating_mul(4).saturating_add(1024);
        let mut stdout_task = child.stdout.take().map(|mut stdout| {
            tokio::spawn(async move { drain_bounded(&mut stdout, cap, max_events, true).await })
        });
        let mut stderr_task = child.stderr.take().map(|mut stderr| {
            tokio::spawn(async move { drain_bounded(&mut stderr, cap, 0, false).await })
        });

        // Wait loop: deadline and cancellation both kill the worker.
        // The deadline is checked BEFORE accepting a worker exit (and
        // again after `try_wait` reports one) so a worker finishing
        // after the configured timeout is never accepted as success.
        let mut killed: Option<&'static str> = None;
        let status = loop {
            if tokio::time::Instant::now() >= deadline {
                killed = Some("timeout");
                break None;
            }
            if request.is_cancelled() {
                killed = Some("cancelled");
                break None;
            }
            match child.try_wait() {
                Ok(Some(status)) => {
                    if tokio::time::Instant::now() >= deadline {
                        killed = Some("timeout");
                        break None;
                    }
                    break Some(status);
                }
                Ok(None) => {}
                Err(_) => {
                    killed = Some("cancelled");
                    break None;
                }
            }
            if tokio::time::Instant::now() >= deadline {
                killed = Some("timeout");
                break None;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        };

        if let Some(reason) = killed {
            let _ = child.kill().await;
            let grace_deadline = tokio::time::Instant::now() + POST_KILL_GRACE;
            let _ = tokio::time::timeout_at(grace_deadline, child.wait()).await;
            let stdout = join_drain_bounded(stdout_task.take(), grace_deadline).await;
            let stderr = join_drain_bounded(stderr_task.take(), grace_deadline).await;
            let diagnostics = make_diagnostics(
                &stdout,
                &stderr,
                cap,
                frames.len() as u64,
                None,
                started.elapsed(),
            );
            let partial = self.partial_files(&frames_dir, frames);
            return Err(if reason == "timeout" {
                HeadlessRenderError::TimedOut {
                    diagnostics: Box::new(diagnostics),
                    partial_files_discarded: partial,
                }
            } else {
                HeadlessRenderError::Cancelled {
                    diagnostics: Box::new(diagnostics),
                    partial_files_discarded: partial,
                }
            });
        }

        let grace_deadline = deadline.max(tokio::time::Instant::now() + POST_KILL_GRACE);
        let stdout = join_drain_bounded(stdout_task.take(), grace_deadline).await;
        let stderr = join_drain_bounded(stderr_task.take(), grace_deadline).await;
        let status = status.expect("worker exited without kill");
        let exit_code = status.code();
        let diagnostics = make_diagnostics(
            &stdout,
            &stderr,
            cap,
            frames.len() as u64,
            exit_code,
            started.elapsed(),
        );
        if !status.success() {
            return Err(HeadlessRenderError::WorkerFailed {
                exit_code,
                diagnostics: Box::new(diagnostics),
            });
        }
        self.verify_and_publish(
            request,
            frames,
            &frames_dir,
            run_dir,
            diagnostics,
            exit_code,
            started,
            deadline,
        )
    }

    /// Strict verified-output gate: every requested frame must exist as
    /// a regular non-symlink file within the size cap and validate as a
    /// real PNG of the compiled dimensions, or the whole job fails.
    #[allow(clippy::too_many_arguments)]
    fn verify_and_publish(
        &self,
        request: &HeadlessRenderRequest,
        frames: &[u64],
        frames_dir: &Path,
        run_dir: &Path,
        diagnostics: HeadlessRenderDiagnostics,
        exit_code: Option<i32>,
        started: tokio::time::Instant,
        deadline: tokio::time::Instant,
    ) -> Result<HeadlessRenderReport, HeadlessRenderError> {
        let width = u32::try_from(request.scene.width_px).unwrap_or(0);
        let height = u32::try_from(request.scene.height_px).unwrap_or(0);
        // The deadline spans worker run AND verification/publication:
        // exceeding it at any point in this phase is a clean TimedOut,
        // never a successful report.
        let timed_out = |diagnostics: &HeadlessRenderDiagnostics,
                         partial_files_discarded: Vec<PathBuf>| {
            HeadlessRenderError::TimedOut {
                diagnostics: Box::new(diagnostics.clone()),
                partial_files_discarded,
            }
        };
        let mut verified: Vec<RenderedFrameOutput> = Vec::with_capacity(frames.len());
        let mut missing: Vec<u64> = Vec::new();
        for &frame in frames {
            if tokio::time::Instant::now() >= deadline {
                return Err(timed_out(
                    &diagnostics,
                    self.partial_files(frames_dir, frames),
                ));
            }
            let path = frames_dir.join(frame_file_name(frame));
            let metadata = match std::fs::symlink_metadata(&path) {
                Ok(m) => m,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    missing.push(frame);
                    continue;
                }
                Err(e) => {
                    let _ = std::fs::remove_dir_all(run_dir);
                    return Err(HeadlessRenderError::InvalidFrameOutput {
                        frame,
                        reason: format!("cannot stat frame output: {e}"),
                        diagnostics: Box::new(diagnostics),
                    });
                }
            };
            let invalid = |reason: String| {
                let _ = std::fs::remove_dir_all(run_dir);
                HeadlessRenderError::InvalidFrameOutput {
                    frame,
                    reason,
                    diagnostics: Box::new(diagnostics.clone()),
                }
            };
            if metadata.file_type().is_symlink() || !metadata.is_file() {
                return Err(invalid(format!(
                    "frame output {} is not a regular file",
                    path.display()
                )));
            }
            let size = metadata.len();
            if size == 0 {
                return Err(invalid("frame output is empty".to_string()));
            }
            if size > self.config.limits.max_output_frame_bytes as u64 {
                return Err(invalid(format!(
                    "frame output {size} bytes exceeds max_output_frame_bytes {}",
                    self.config.limits.max_output_frame_bytes
                )));
            }
            let bytes = std::fs::read(&path)
                .map_err(|e| invalid(format!("cannot read frame output: {e}")))?;
            if bytes.len() as u64 != size {
                return Err(invalid(
                    "frame output size changed while reading".to_string(),
                ));
            }
            if let Err(reason) = validate_png_bytes(&bytes, width, height) {
                return Err(invalid(reason));
            }
            let hash = ContentHash::new(sha256_hex(&bytes)).expect("sha256 hex is a valid hash");
            verified.push(RenderedFrameOutput {
                frame,
                path,
                content_hash: hash,
                size_bytes: size,
            });
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(timed_out(
                &diagnostics,
                self.partial_files(frames_dir, frames),
            ));
        }
        if !missing.is_empty() {
            return Err(HeadlessRenderError::IncompleteOutput {
                reason: format!(
                    "worker exited 0 but {} frame(s) are missing: {missing:?}",
                    missing.len()
                ),
                missing_frames: missing,
                diagnostics: Box::new(diagnostics),
            });
        }

        let progress_events = diagnostics.progress_events.clone();
        let duration = started.elapsed();
        if let Some(dest) = &self.config.output_dir {
            if tokio::time::Instant::now() >= deadline {
                return Err(timed_out(
                    &diagnostics,
                    self.partial_files(frames_dir, frames),
                ));
            }
            std::fs::create_dir_all(dest).map_err(|e| HeadlessRenderError::SpawnFailed {
                reason: format!("cannot create output dir {}: {e}", dest.display()),
            })?;
            let mut moved: Vec<RenderedFrameOutput> = Vec::with_capacity(verified.len());
            // One destination published by this batch, plus the backup
            // of any pre-existing file it replaced. `dest` may be
            // caller-supplied and reused, so rollback must NEVER delete
            // a pre-existing file: newly created destinations are
            // removed, pre-existing ones are restored from backup.
            struct Published {
                final_path: PathBuf,
                backup_path: Option<PathBuf>,
            }
            fn rollback_published(published: &[Published]) {
                for entry in published.iter().rev() {
                    let _ = std::fs::remove_file(&entry.final_path);
                    if let Some(backup) = &entry.backup_path {
                        let _ = std::fs::rename(backup, &entry.final_path);
                    }
                }
            }
            let mut published: Vec<Published> = Vec::with_capacity(verified.len());
            let mut publish_error: Option<HeadlessRenderError> = None;
            for frame in &verified {
                if tokio::time::Instant::now() >= deadline {
                    publish_error = Some(timed_out(
                        &diagnostics,
                        self.partial_files(frames_dir, frames),
                    ));
                    break;
                }
                let final_path = dest.join(frame_file_name(frame.frame));
                let tmp_path = dest.join(format!(
                    ".tmp-{}-{}",
                    frame_file_name(frame.frame),
                    entropy_suffix()
                ));
                if let Err(e) = std::fs::copy(&frame.path, &tmp_path) {
                    let _ = std::fs::remove_file(&tmp_path);
                    publish_error = Some(HeadlessRenderError::SpawnFailed {
                        reason: format!("cannot stage {}: {e}", final_path.display()),
                    });
                    break;
                }
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ =
                        std::fs::set_permissions(&tmp_path, std::fs::Permissions::from_mode(0o600));
                }
                // Back up a pre-existing regular file/symlink before
                // replacing it. A directory is left in place so the
                // rename below fails and the batch rolls back.
                let mut backup_path: Option<PathBuf> = None;
                match std::fs::symlink_metadata(&final_path) {
                    Ok(meta) if !meta.file_type().is_dir() => {
                        let backup = dest.join(format!(
                            ".tmp-backup-{}-{}",
                            frame_file_name(frame.frame),
                            entropy_suffix()
                        ));
                        match std::fs::rename(&final_path, &backup) {
                            Ok(()) => backup_path = Some(backup),
                            Err(e) => {
                                let _ = std::fs::remove_file(&tmp_path);
                                publish_error = Some(HeadlessRenderError::SpawnFailed {
                                    reason: format!("cannot back up {}: {e}", final_path.display()),
                                });
                                break;
                            }
                        }
                    }
                    Ok(_) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => {
                        let _ = std::fs::remove_file(&tmp_path);
                        publish_error = Some(HeadlessRenderError::SpawnFailed {
                            reason: format!("cannot stat {}: {e}", final_path.display()),
                        });
                        break;
                    }
                }
                if let Err(e) = std::fs::rename(&tmp_path, &final_path) {
                    let _ = std::fs::remove_file(&tmp_path);
                    // Restore the pre-existing file displaced above.
                    if let Some(backup) = &backup_path {
                        let _ = std::fs::rename(backup, &final_path);
                    }
                    publish_error = Some(HeadlessRenderError::SpawnFailed {
                        reason: format!("cannot publish {}: {e}", final_path.display()),
                    });
                    break;
                }
                published.push(Published {
                    final_path: final_path.clone(),
                    backup_path,
                });
                moved.push(RenderedFrameOutput {
                    frame: frame.frame,
                    path: final_path,
                    content_hash: frame.content_hash.clone(),
                    size_bytes: frame.size_bytes,
                });
            }
            if tokio::time::Instant::now() >= deadline && publish_error.is_none() {
                publish_error = Some(timed_out(
                    &diagnostics,
                    self.partial_files(frames_dir, frames),
                ));
            }
            if let Some(error) = publish_error {
                rollback_published(&published);
                return Err(error);
            }
            // Success: pre-existing files superseded by this batch are
            // replaced, so their backups are now discarded.
            for entry in &published {
                if let Some(backup) = &entry.backup_path {
                    let _ = std::fs::remove_file(backup);
                }
            }
            let _ = std::fs::remove_dir_all(run_dir);
            return Ok(HeadlessRenderReport {
                shot_id: request.scene.shot_id.clone(),
                frames: moved,
                progress_events,
                diagnostics,
                run_dir: None,
                output_dir: dest.clone(),
                exit_code,
                duration,
            });
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(timed_out(
                &diagnostics,
                self.partial_files(frames_dir, frames),
            ));
        }
        Ok(HeadlessRenderReport {
            shot_id: request.scene.shot_id.clone(),
            frames: verified,
            progress_events,
            diagnostics,
            run_dir: Some(run_dir.to_path_buf()),
            output_dir: frames_dir.to_path_buf(),
            exit_code,
            duration,
        })
    }
}

/// [`FrameRangeRenderer`] adapter so the headless worker composes with
/// [`crate::ResumableShotRenderer`]: each call renders one frame
/// headlessly, verifies it, and returns its PNG bytes.
#[derive(Clone, Debug)]
pub struct HeadlessFrameRangeRenderer {
    renderer: HeadlessBlenderRenderer,
    scene: CompiledBlenderScene,
}

impl HeadlessFrameRangeRenderer {
    pub fn new(renderer: HeadlessBlenderRenderer, scene: CompiledBlenderScene) -> Self {
        Self { renderer, scene }
    }
    pub fn renderer(&self) -> &HeadlessBlenderRenderer {
        &self.renderer
    }
    pub fn scene(&self) -> &CompiledBlenderScene {
        &self.scene
    }
    /// Authoritative scene hash a [`ShotRenderSpec`] must carry.
    pub fn scene_input_hash(&self) -> ContentHash {
        compiled_scene_input_hash(&self.scene)
    }

    /// Reject any spec that does not match the compiled scene this
    /// adapter renders, instead of silently discarding the spec.
    fn validate_spec(
        &self,
        spec: &ShotRenderSpec,
        frame_index: u32,
    ) -> Result<(), FrameRenderError> {
        let mismatch = |reason: String| FrameRenderError::non_retryable(reason);
        spec.validate()
            .map_err(|e| mismatch(format!("invalid shot render spec: {e}")))?;
        let scene = &self.scene;
        if spec.shot_id != scene.shot_id {
            return Err(mismatch(format!(
                "shot_id mismatch: spec {} != compiled scene {}",
                spec.shot_id, scene.shot_id
            )));
        }
        let expected_width = u32::try_from(scene.width_px).map_err(|_| {
            mismatch(format!(
                "compiled scene width {} does not fit u32",
                scene.width_px
            ))
        })?;
        let expected_height = u32::try_from(scene.height_px).map_err(|_| {
            mismatch(format!(
                "compiled scene height {} does not fit u32",
                scene.height_px
            ))
        })?;
        if spec.width != expected_width || spec.height != expected_height {
            return Err(mismatch(format!(
                "dimension mismatch: spec {}x{} != compiled scene {}x{}",
                spec.width, spec.height, expected_width, expected_height
            )));
        }
        let expected_fps = u32::try_from(scene.fps)
            .map_err(|_| mismatch(format!("compiled scene fps {} does not fit u32", scene.fps)))?;
        if spec.fps.value() != expected_fps {
            return Err(mismatch(format!(
                "fps mismatch: spec {} != compiled scene {}",
                spec.fps.value(),
                expected_fps
            )));
        }
        let expected_start = u32::try_from(scene.frame_start).map_err(|_| {
            mismatch(format!(
                "compiled scene frame_start {} does not fit u32",
                scene.frame_start
            ))
        })?;
        let expected_end = u32::try_from(scene.frame_end).map_err(|_| {
            mismatch(format!(
                "compiled scene frame_end {} does not fit u32",
                scene.frame_end
            ))
        })?;
        if spec.frame_range.start() != expected_start || spec.frame_range.end() != expected_end {
            return Err(mismatch(format!(
                "frame_range mismatch: spec [{}, {}) != compiled scene [{}, {})",
                spec.frame_range.start(),
                spec.frame_range.end(),
                expected_start,
                expected_end
            )));
        }
        let expected_hash = compiled_scene_input_hash(scene);
        if spec.scene_input_hash != expected_hash {
            return Err(mismatch(format!(
                "scene_input_hash mismatch: spec {} != compiled scene {}",
                spec.scene_input_hash.as_str(),
                expected_hash.as_str()
            )));
        }
        if !spec.frame_range.contains(frame_index) {
            return Err(mismatch(format!(
                "frame {frame_index} outside spec range [{}, {})",
                spec.frame_range.start(),
                spec.frame_range.end()
            )));
        }
        Ok(())
    }
}

#[allow(async_fn_in_trait)]
impl FrameRangeRenderer for HeadlessFrameRangeRenderer {
    async fn render_frame(
        &self,
        spec: &ShotRenderSpec,
        frame_index: u32,
    ) -> Result<Vec<u8>, FrameRenderError> {
        self.validate_spec(spec, frame_index)?;
        self.renderer
            .render_frame_bytes(&self.scene, u64::from(frame_index))
            .await
            .map_err(|e| FrameRenderError::new(format!("headless frame render failed: {e}")))
    }
}
