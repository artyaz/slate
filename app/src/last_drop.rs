//! SLA-86: produce *The Last Drop* from a fixed production manifest.
//!
//! One noninteractive command (`produce`) loads a strictly validated
//! fixed manifest, then runs five persisted stages against the real
//! SQLite run store and the content-addressed artifact store:
//!
//! 1. `manifest-load` — validate the manifest, storyboard, expected
//!    poses, primitive/project fixtures, and the audio cue sheet.
//! 2. `render-frames` — the SLA-84 three-shot benchmark (animatic gate,
//!    360-frame pose verification, ordered PNG frames, contact sheet),
//!    re-published into the local artifact store.
//! 3. `mix-audio` — deterministic recorded PCM cues synthesized from
//!    `audio-cues.json` (room tone, bead roll, frame-228 contact click,
//!    bloom chime) mixed through the real `PcmSoundMixer` (SLA-82).
//! 4. `encode-mp4` — 360 ordered frames plus the 15.0 s mix encoded to
//!    a vertical 1080x1920 MP4 through `FfmpegVideoEncoder` (SLA-52),
//!    with injectable `ffmpeg`/`ffprobe` binary paths so offline tests
//!    exercise the real subprocess code paths with mock binaries.
//! 5. `verify-export` — the produced file is probed and fully decoded
//!    by the real `ExportVerifier` (SLA-61) before it is published.
//!
//! Every completed stage commits a checkpoint plus verified artifacts.
//! Re-running with `--resume --run-id <id>` (never reading stdin) verifies
//! each committed artifact, reuses intact stages, and executes only the
//! remaining stages. Zero creative-model calls are made
//! (`paid_calls == 0`, `prompts_requested == 0`).

use crate::json::{parse as parse_json, serialize as serialize_json, Json, MAX_JSON_BYTES};
use slate_domain::{
    ArtifactRef, CancellationToken, ContentHash, Fps, FrameRange, PinnedSkillRef, ProjectId,
    RequestKey, Revision, RunId, RunLifecycle, ShortId, StageId, StageStatus, SubjectKey,
};
use slate_media::{
    db_to_linear, decode_pcm16_wav, encode_pcm16_wav, frame_to_sample, run_three_shot_benchmark,
    validate_benchmark_frame_ordering, AudioCuePlacement, BenchmarkConfig, ExpectedExportSpec,
    ExportVerifier, ExportVerifierConfig, FfmpegVideoEncoder, LayeredMixRequest, PcmSoundMixer,
    PreviewDecision, RecordsEncodeRequest, SoundMixer, TrackKind, BENCHMARK_CUT_FRAMES,
    BENCHMARK_TARGET_HEIGHT_PX, BENCHMARK_TARGET_WIDTH_PX,
};
use slate_ports::{
    ArtifactStore, Checkpoint, CheckpointCommit, FrameRecord, NewArtifactGrant, NewRun,
    OutputProfile, PutArtifact, ReadAuthorization, RunStore,
};
use slate_storage::{sha256_hex, LocalArtifactStore, LocalRunStore};
use slate_workflow::scrub_credentials;
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicU64, Ordering};

/// Exit code: usage or validation error.
pub const EXIT_USAGE: u8 = 2;
/// Exit code: cancelled or otherwise unrecoverable run.
pub const EXIT_CANCELLED: u8 = 4;
/// Exit code: run not found.
pub const EXIT_NOT_FOUND: u8 = 5;
/// Exit code: recoverable stage failure; resume the run.
pub const EXIT_RECOVERABLE: u8 = 10;

/// Stage 1: fixed-manifest and fixture validation.
pub const STAGE_MANIFEST_LOAD: &str = "manifest-load";
/// Stage 2: SLA-84 three-shot benchmark render.
pub const STAGE_RENDER_FRAMES: &str = "render-frames";
/// Stage 3: SLA-82 layered PCM mix.
pub const STAGE_MIX_AUDIO: &str = "mix-audio";
/// Stage 4: SLA-52 ffmpeg encode.
pub const STAGE_ENCODE_MP4: &str = "encode-mp4";
/// Stage 5: SLA-61 export verification.
pub const STAGE_VERIFY_EXPORT: &str = "verify-export";
/// All production stages, in execution order.
pub const STAGES: [&str; 5] = [
    STAGE_MANIFEST_LOAD,
    STAGE_RENDER_FRAMES,
    STAGE_MIX_AUDIO,
    STAGE_ENCODE_MP4,
    STAGE_VERIFY_EXPORT,
];

/// Fixed target specs pinned by the production manifest.
pub const TARGET_WIDTH_PX: u32 = BENCHMARK_TARGET_WIDTH_PX;
/// Fixed target specs pinned by the production manifest.
pub const TARGET_HEIGHT_PX: u32 = BENCHMARK_TARGET_HEIGHT_PX;
/// Fixed target specs pinned by the production manifest.
pub const TARGET_FPS: u32 = 24;
/// Fixed target specs pinned by the production manifest.
pub const TARGET_FRAME_COUNT: u32 = 360;
/// Fixed target specs pinned by the production manifest.
pub const CONTACT_FRAME: u32 = 228;
/// Fixed target specs pinned by the production manifest.
pub const HOLD_START_FRAME: u32 = 336;
/// Fixed target specs pinned by the production manifest.
pub const CUT_FRAMES: [u32; 2] = BENCHMARK_CUT_FRAMES;

const POLICY_REF: &str = "offline-fixed-manifest";
const SKILL_ID: &str = "slate.last-drop-production";
const SKILL_VERSION: &str = "1.0.0";
const DEFAULT_RENDER_WIDTH_PX: u32 = 270;
const DEFAULT_RENDER_HEIGHT_PX: u32 = 480;
const SAMPLE_RATE_HZ: u32 = 48_000;
const OUTPUT_CHANNELS: u16 = 2;
const MAX_MANIFEST_BYTES: usize = MAX_JSON_BYTES;

const USAGE: &str = "\
Usage: slate-app produce --manifest <path> --output <dir> [flags]

Flags:
  --manifest <path>       fixed production manifest JSON (required unless resumed from state)
  --output <dir>          output directory for the MP4 and run report (required unless resumed)
  --run-id <id>           run identity (default: derived from the manifest)
  --resume                verify committed stages and execute only the rest (never prompts)
  --storage-dir <dir>     durable store dir (default: SLATE_STORAGE_DIR or .slate-storage)
  --ffmpeg <path>         ffmpeg binary path (default: ffmpeg)
  --ffprobe <path>        ffprobe binary path (default: ffprobe)
  --render-width <px>     offline render width (vertical 9:16; with --render-height)
  --render-height <px>    offline render height (vertical 9:16; with --render-width)
  --fail-at-stage <stage> rehearsal: fail recoverably at manifest-load|render-frames|mix-audio|encode-mp4|verify-export

Exit codes: 0 ok, 2 validation, 4 cancelled/unrecoverable, 5 not found,
10 recoverable failure (resume). Never reads stdin.
";

/// A terminal command failure with its dedicated exit code. Messages are
/// scrubbed before printing and never carry secret values.
#[derive(Clone, Debug)]
pub struct Failure {
    /// Dedicated process exit code for this failure class.
    pub code: u8,
    /// Scrubbed, secret-free failure message.
    pub message: String,
}

impl Failure {
    fn usage(message: impl Into<String>) -> Self {
        Self {
            code: EXIT_USAGE,
            message: message.into(),
        }
    }
    fn cancelled(message: impl Into<String>) -> Self {
        Self {
            code: EXIT_CANCELLED,
            message: message.into(),
        }
    }
    fn not_found(message: impl Into<String>) -> Self {
        Self {
            code: EXIT_NOT_FOUND,
            message: message.into(),
        }
    }
    fn storage(message: impl Into<String>) -> Self {
        Self {
            code: EXIT_CANCELLED,
            message: message.into(),
        }
    }
}

fn scrub(text: &str) -> String {
    let mut out = scrub_credentials(text);
    if let Ok(key) = std::env::var("SLATE_PROVIDER_API_KEY") {
        if !key.trim().is_empty() && out.contains(&key) {
            out = out.replace(&key, "[REDACTED]");
        }
    }
    out
}

fn emit_json(value: &Json) {
    println!("{}", serialize_json(value));
}

fn emit_failure(failure: &Failure) -> ExitCode {
    let message = scrub(&failure.message);
    emit_json(&Json::from_pairs(vec![
        ("status", Json::Str("Error".to_string())),
        ("error", Json::Str(message.clone())),
        ("exit_code", Json::num(u64::from(failure.code))),
    ]));
    eprintln!("error: {message}");
    ExitCode::from(failure.code)
}

// ---------------------------------------------------------------------------
// Bounded JSON / path helpers
// ---------------------------------------------------------------------------

fn read_bounded(path: &Path, what: &str, limit: usize) -> Result<Vec<u8>, Failure> {
    let file = std::fs::File::open(path)
        .map_err(|_| Failure::usage(format!("cannot read {what} file: {}", path.display())))?;
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Failure::usage(format!("cannot read {what} file: {}", path.display())))?;
    if bytes.len() > limit {
        return Err(Failure::usage(format!(
            "{what} file exceeds the {limit}-byte limit"
        )));
    }
    Ok(bytes)
}

fn parse_bounded(bytes: &[u8], what: &str) -> Result<Json, Failure> {
    let text = String::from_utf8(bytes.to_vec())
        .map_err(|_| Failure::usage(format!("{what} file is not valid UTF-8")))?;
    parse_json(&text).map_err(|e| Failure::usage(format!("malformed {what} JSON: {e}")))
}

fn obj_get<'a>(value: &'a Json, key: &str, what: &str) -> Result<&'a Json, Failure> {
    value
        .get(key)
        .ok_or_else(|| Failure::usage(format!("{what} is missing field '{key}'")))
}

fn obj_str<'a>(value: &'a Json, key: &str, what: &str) -> Result<&'a str, Failure> {
    match obj_get(value, key, what)? {
        Json::Str(text) => Ok(text),
        _ => Err(Failure::usage(format!(
            "{what} field '{key}' must be a string"
        ))),
    }
}

fn json_u64(value: &Json, field: &str) -> Result<u64, Failure> {
    match value {
        Json::Num(raw) => raw
            .parse::<u64>()
            .map_err(|_| Failure::usage(format!("field '{field}' must be a non-negative integer"))),
        _ => Err(Failure::usage(format!(
            "field '{field}' must be a non-negative integer"
        ))),
    }
}

fn obj_u64(value: &Json, key: &str, what: &str) -> Result<u64, Failure> {
    let field = value
        .get(key)
        .ok_or_else(|| Failure::usage(format!("{what} is missing field '{key}'")))?;
    json_u64(field, key).map_err(|e| Failure::usage(format!("{what}: {}", e.message)))
}

fn obj_f64(value: &Json, key: &str, what: &str) -> Result<f64, Failure> {
    let field = value
        .get(key)
        .ok_or_else(|| Failure::usage(format!("{what} is missing field '{key}'")))?;
    match field {
        Json::Num(raw) => raw
            .parse::<f64>()
            .map_err(|_| Failure::usage(format!("{what} field '{key}' must be a number"))),
        _ => Err(Failure::usage(format!(
            "{what} field '{key}' must be a number"
        ))),
    }
}

fn u32_checked(value: u64, field: &str) -> Result<u32, Failure> {
    u32::try_from(value).map_err(|_| Failure::usage(format!("field '{field}' is out of range")))
}

/// Validates a plain identifier: no separators, traversal, whitespace or
/// control characters, and accepted by the domain constructor.
fn validate_plain_id(value: &str, field: &str) -> Result<String, Failure> {
    let usage = |why: &str| Failure::usage(format!("invalid {field}: {why}"));
    if value.is_empty() || value != value.trim() {
        return Err(usage("must be non-empty without surrounding whitespace"));
    }
    if value == "."
        || value == ".."
        || value.contains("..")
        || value.contains('/')
        || value.contains('\\')
        || value.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(usage("contains a path separator or parent reference"));
    }
    match field {
        "run id" => {
            RunId::new(value.to_string()).map_err(|e| usage(&e.to_string()))?;
        }
        "project id" => {
            ProjectId::new(value.to_string()).map_err(|e| usage(&e.to_string()))?;
        }
        _ => {
            ShortId::new(value.to_string()).map_err(|e| usage(&e.to_string()))?;
        }
    }
    Ok(value.to_string())
}

/// Resolves one manifest input name inside the manifest root. Only a
/// plain `.json` file name is accepted; the canonical target must stay
/// directly inside the canonical root (rejecting `..` traversal and
/// symlinks that escape the root).
fn resolve_input(root: &Path, raw: &str, field: &str) -> Result<PathBuf, Failure> {
    let usage = |why: &str| Failure::usage(format!("invalid {field}: {why}"));
    if raw.is_empty()
        || raw.contains('\\')
        || raw.chars().any(|c| c.is_control())
        || Path::new(raw).is_absolute()
    {
        return Err(usage(
            "must be a plain file name inside the manifest directory",
        ));
    }
    let path = Path::new(raw);
    let components: Vec<Component<'_>> = path.components().collect();
    if components.len() != 1 || !matches!(components[0], Component::Normal(_)) {
        return Err(usage(
            "must be a plain file name inside the manifest directory",
        ));
    }
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| usage("must be a plain file name"))?;
    if name == ".." || name.contains("..") || !name.ends_with(".json") {
        return Err(usage("must be a plain .json file name"));
    }
    let candidate = root.join(name);
    let canonical = candidate
        .canonicalize()
        .map_err(|_| Failure::usage(format!("{field} file cannot be read: {name}")))?;
    if canonical.parent() != Some(root) || !canonical.is_file() {
        return Err(usage("input escapes the manifest directory"));
    }
    Ok(canonical)
}

/// Validates and creates the output directory (rejecting `..` components
/// before anything is created) and returns its canonical path.
fn validate_output_dir(raw: &str) -> Result<PathBuf, Failure> {
    if raw.is_empty() || raw.chars().any(|c| c.is_control()) || raw.contains('\\') {
        return Err(Failure::usage("invalid output directory"));
    }
    let path = Path::new(raw);
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(Failure::usage(
            "output directory must not contain a '..' path component",
        ));
    }
    std::fs::create_dir_all(path)
        .map_err(|e| Failure::usage(format!("cannot create output directory: {e}")))?;
    if !path.is_dir() {
        return Err(Failure::usage("output path is not a directory"));
    }
    path.canonicalize()
        .map_err(|e| Failure::usage(format!("cannot resolve output directory: {e}")))
}

// ---------------------------------------------------------------------------
// Fixed production manifest
// ---------------------------------------------------------------------------

/// One story audio cue lifted from `audio-cues.json`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioCueSpec {
    pub id: String,
    pub start_frame: u32,
    pub end_frame: u32,
}

/// A strictly validated fixed production manifest for *The Last Drop*.
#[derive(Clone, Debug)]
pub struct ProductionManifest {
    pub title: String,
    pub project_id: String,
    pub short_id: String,
    pub manifest_path: PathBuf,
    pub manifest_hash: String,
    /// SHA-256 of each validated fixture input, keyed by input field.
    pub input_hashes: BTreeMap<String, String>,
    pub width_px: u32,
    pub height_px: u32,
    pub fps: u32,
    pub frame_count: u32,
    pub cuts: [u32; 2],
    pub contact_frame: u32,
    pub hold_start_frame: u32,
    pub render_width_px: u32,
    pub render_height_px: u32,
    pub sample_rate_hz: u32,
    pub channels: u16,
    /// Story-cut cue specs, in cue-sheet order.
    pub audio_cues: Vec<AudioCueSpec>,
}

fn expect_eq_u64(actual: u64, expected: u64, what: &str) -> Result<(), Failure> {
    if actual != expected {
        return Err(Failure::usage(format!(
            "{what} must be {expected}, got {actual}"
        )));
    }
    Ok(())
}

fn validate_storyboard(value: &Json, manifest: &ProductionManifest) -> Result<(), Failure> {
    let what = "storyboard";
    if obj_str(value, "schema", what)? != "slate.storyboard" {
        return Err(Failure::usage("storyboard schema must be slate.storyboard"));
    }
    if obj_str(value, "title", what)? != manifest.title {
        return Err(Failure::usage(
            "storyboard title disagrees with the manifest",
        ));
    }
    let format = obj_get(value, "format", what)?;
    expect_eq_u64(
        obj_u64(format, "widthPx", what)?,
        u64::from(manifest.width_px),
        "storyboard widthPx",
    )?;
    expect_eq_u64(
        obj_u64(format, "heightPx", what)?,
        u64::from(manifest.height_px),
        "storyboard heightPx",
    )?;
    expect_eq_u64(
        obj_u64(format, "fps", what)?,
        u64::from(manifest.fps),
        "storyboard fps",
    )?;
    expect_eq_u64(
        obj_u64(format, "durationFrames", what)?,
        u64::from(manifest.frame_count),
        "storyboard durationFrames",
    )?;
    expect_eq_u64(
        obj_u64(value, "contactFrame", what)?,
        u64::from(manifest.contact_frame),
        "storyboard contactFrame",
    )?;
    let project_ref = format!("{}@1", manifest.project_id);
    if obj_str(value, "projectRef", what)? != project_ref {
        return Err(Failure::usage(
            "storyboard projectRef disagrees with the manifest",
        ));
    }
    match obj_get(value, "project", what)?
        .get("id")
        .and_then(Json::as_str)
    {
        Some(id) if id == manifest.project_id => {}
        _ => {
            return Err(Failure::usage(
                "storyboard project.id disagrees with the manifest",
            ))
        }
    }
    Ok(())
}

fn validate_expected_poses(value: &Json, manifest: &ProductionManifest) -> Result<(), Failure> {
    let what = "expected poses";
    if obj_str(value, "schema", what)? != "slate.expected-poses" {
        return Err(Failure::usage(
            "expected-poses schema must be slate.expected-poses",
        ));
    }
    expect_eq_u64(
        obj_u64(value, "contactFrame", what)?,
        u64::from(manifest.contact_frame),
        "expected-poses contactFrame",
    )?;
    expect_eq_u64(
        obj_u64(value, "fps", what)?,
        u64::from(manifest.fps),
        "expected-poses fps",
    )?;
    let range = obj_get(value, "frameRange", what)?;
    expect_eq_u64(
        obj_u64(range, "end", what)?,
        u64::from(manifest.frame_count),
        "expected-poses frameRange.end",
    )?;
    let hold = obj_get(value, "finalHoldFrameRange", what)?;
    expect_eq_u64(
        obj_u64(hold, "start", what)?,
        u64::from(manifest.hold_start_frame),
        "expected-poses finalHoldFrameRange.start",
    )?;
    expect_eq_u64(
        obj_u64(hold, "end", what)?,
        u64::from(manifest.frame_count),
        "expected-poses finalHoldFrameRange.end",
    )?;
    Ok(())
}

fn cue_range(cue: &Json, what: &str) -> Result<(u32, u32), Failure> {
    let range = obj_get(cue, "frameRange", what)?;
    let start = u32_checked(obj_u64(range, "start", what)?, "cue start")?;
    let end = u32_checked(obj_u64(range, "end", what)?, "cue end")?;
    Ok((start, end))
}

fn validate_audio_cues(
    value: &Json,
    manifest: &ProductionManifest,
) -> Result<Vec<AudioCueSpec>, Failure> {
    let what = "audio cues";
    if obj_str(value, "schema", what)? != "slate.audio-cues" {
        return Err(Failure::usage("audio-cues schema must be slate.audio-cues"));
    }
    let format = obj_get(value, "format", what)?;
    expect_eq_u64(
        obj_u64(format, "sampleRateHz", what)?,
        u64::from(manifest.sample_rate_hz),
        "audio-cues sampleRateHz",
    )?;
    expect_eq_u64(
        obj_u64(format, "channels", what)?,
        u64::from(manifest.channels),
        "audio-cues channels",
    )?;
    expect_eq_u64(
        obj_u64(format, "durationFrames", what)?,
        u64::from(manifest.frame_count),
        "audio-cues durationFrames",
    )?;
    expect_eq_u64(
        obj_u64(format, "fps", what)?,
        u64::from(manifest.fps),
        "audio-cues fps",
    )?;
    // Checked sample arithmetic: contact sample must be exact.
    let contact_sample = u64::from(manifest.contact_frame)
        .checked_mul(u64::from(manifest.sample_rate_hz))
        .ok_or_else(|| Failure::usage("audio contact sample overflow"))?
        .checked_div(u64::from(manifest.fps))
        .ok_or_else(|| Failure::usage("audio contact sample overflow"))?;
    let sync = obj_get(value, "contactSync", what)?;
    expect_eq_u64(
        obj_u64(sync, "contactFrame", what)?,
        u64::from(manifest.contact_frame),
        "audio-cues contactSync.contactFrame",
    )?;
    expect_eq_u64(
        obj_u64(sync, "contactSample", what)?,
        contact_sample,
        "audio-cues contactSync.contactSample",
    )?;

    let cues = match obj_get(value, "cues", what)? {
        Json::Array(items) => items,
        _ => return Err(Failure::usage("audio-cues cues must be an array")),
    };
    let mut by_id: BTreeMap<String, AudioCueSpec> = BTreeMap::new();
    for cue in cues {
        let id = obj_str(cue, "id", what)?.to_string();
        let (start_frame, end_frame) = cue_range(cue, what)?;
        if by_id.contains_key(&id) {
            return Err(Failure::usage(format!(
                "audio cue sheet contains duplicate cue id {id}"
            )));
        }
        by_id.insert(
            id.clone(),
            AudioCueSpec {
                id,
                start_frame,
                end_frame,
            },
        );
    }
    let expected: [(&str, u32, u32); 4] = [
        ("cue:room-tone", 0, 360),
        ("cue:bead-roll", 120, 228),
        ("cue:contact-click", 228, 234),
        ("cue:bloom-chime", 240, 336),
    ];
    for (id, start, end) in expected {
        match by_id.get(id) {
            Some(spec) if spec.start_frame == start && spec.end_frame == end => {}
            Some(spec) => {
                return Err(Failure::usage(format!(
                    "audio cue {id} must cover [{start}, {end}), got [{}, {})",
                    spec.start_frame, spec.end_frame
                )));
            }
            None => return Err(Failure::usage(format!("audio cue sheet is missing {id}"))),
        }
    }
    // Story cut order comes from the cue sheet itself.
    let story_ids = match obj_get(value, "perCutCueLists", what)?.get("story") {
        Some(Json::Array(items)) => items,
        _ => {
            return Err(Failure::usage(
                "audio-cues perCutCueLists.story must be an array",
            ))
        }
    };
    let mut specs = Vec::new();
    for item in story_ids {
        let id = match item {
            Json::Str(text) => text.as_str(),
            _ => return Err(Failure::usage("audio-cues story cue ids must be strings")),
        };
        if specs.iter().any(|spec: &AudioCueSpec| spec.id == id) {
            return Err(Failure::usage(format!(
                "audio-cues story cut contains duplicate cue id {id}"
            )));
        }
        let spec = by_id.get(id).ok_or_else(|| {
            Failure::usage(format!("audio cue sheet story list names unknown cue {id}"))
        })?;
        specs.push(spec.clone());
    }
    if specs.len() != 4 {
        return Err(Failure::usage(
            "audio-cues story cut must list exactly four cues",
        ));
    }
    // The story cut must carry every required cue, in cue-sheet order;
    // a duplicated id above would silently omit a required soundtrack cue.
    let expected_ids: Vec<&str> = expected.iter().map(|(id, _, _)| *id).collect();
    let actual_ids: Vec<&str> = specs.iter().map(|spec| spec.id.as_str()).collect();
    if actual_ids != expected_ids {
        return Err(Failure::usage(format!(
            "audio-cues story cut must list exactly [{}] in order, got [{}]",
            expected_ids.join(", "),
            actual_ids.join(", ")
        )));
    }
    Ok(specs)
}

fn validate_primitive_assets(value: &Json, manifest: &ProductionManifest) -> Result<(), Failure> {
    let what = "primitive assets";
    if obj_str(value, "schema", what)? != "slate.primitive-assets" {
        return Err(Failure::usage(
            "primitive-assets schema must be slate.primitive-assets",
        ));
    }
    let assets = match obj_get(value, "assets", what)? {
        Json::Array(items) => items,
        _ => return Err(Failure::usage("primitive-assets assets must be an array")),
    };
    let refs: Vec<&str> = assets
        .iter()
        .filter_map(|a| a.get("ref").and_then(Json::as_str))
        .collect();
    for required in ["chute@2", "basin@1", "bead@3", "flower@1"] {
        if !refs.contains(&required) {
            return Err(Failure::usage(format!(
                "primitive-assets is missing {required}"
            )));
        }
    }
    let _ = manifest;
    Ok(())
}

fn validate_project_directory(value: &Json, manifest: &ProductionManifest) -> Result<(), Failure> {
    let what = "project directory";
    if obj_str(value, "schema", what)? != "slate.project-directory" {
        return Err(Failure::usage(
            "project-directory schema must be slate.project-directory",
        ));
    }
    if obj_str(value, "id", what)? != manifest.project_id {
        return Err(Failure::usage(
            "project-directory id disagrees with the manifest",
        ));
    }
    expect_eq_u64(
        obj_u64(value, "revision", what)?,
        1,
        "project-directory revision",
    )?;
    let rig = obj_get(value, "cameraRig", what)?;
    expect_eq_u64(
        obj_u64(rig, "widthPx", what)?,
        u64::from(manifest.width_px),
        "project-directory cameraRig.widthPx",
    )?;
    expect_eq_u64(
        obj_u64(rig, "heightPx", what)?,
        u64::from(manifest.height_px),
        "project-directory cameraRig.heightPx",
    )?;
    expect_eq_u64(
        obj_u64(rig, "fps", what)?,
        u64::from(manifest.fps),
        "project-directory cameraRig.fps",
    )?;
    Ok(())
}

/// Loads and strictly validates the fixed production manifest at `path`
/// together with every fixture input it names (bounded size and depth,
/// duplicate-key rejection via the shared JSON parser, canonical
/// in-root path validation, and pinned target specs).
pub fn load_production_manifest(path: &Path) -> Result<ProductionManifest, Failure> {
    let manifest_path = path
        .canonicalize()
        .map_err(|_| Failure::usage(format!("cannot read manifest file: {}", path.display())))?;
    let root = manifest_path
        .parent()
        .ok_or_else(|| Failure::usage("manifest file has no parent directory"))?
        .to_path_buf();
    let bytes = read_bounded(&manifest_path, "manifest", MAX_MANIFEST_BYTES)?;
    let manifest_hash = sha256_hex(&bytes);
    let value = parse_bounded(&bytes, "manifest")?;
    if !matches!(value, Json::Object(_)) {
        return Err(Failure::usage("manifest JSON must be an object"));
    }
    let what = "manifest";
    if obj_str(&value, "schema", what)? != "slate.production-manifest" {
        return Err(Failure::usage(
            "manifest schema must be slate.production-manifest",
        ));
    }
    expect_eq_u64(
        obj_u64(&value, "schemaVersion", what)?,
        1,
        "manifest schemaVersion",
    )?;
    let title = obj_str(&value, "title", what)?.to_string();
    if title.is_empty() || title.len() > 128 || title.chars().any(|c| c.is_control()) {
        return Err(Failure::usage(
            "manifest title must be a short non-empty string",
        ));
    }
    if title != "The Last Drop" {
        return Err(Failure::usage(
            "fixed production manifest title must be The Last Drop",
        ));
    }
    let project_id = validate_plain_id(obj_str(&value, "projectId", what)?, "project id")?;
    let short_id = validate_plain_id(obj_str(&value, "shortId", what)?, "short id")?;

    let inputs = obj_get(&value, "inputs", what)?;
    let input_fields = [
        ("storyboard", "storyboard"),
        ("audioCues", "audio cues"),
        ("expectedPoses", "expected poses"),
        ("primitiveAssets", "primitive assets"),
        ("projectDirectory", "project directory"),
    ];
    let mut input_paths: BTreeMap<String, PathBuf> = BTreeMap::new();
    for (key, label) in input_fields {
        let raw = obj_str(inputs, key, "manifest inputs")?;
        input_paths.insert(key.to_string(), resolve_input(&root, raw, label)?);
    }

    let target = obj_get(&value, "target", what)?;
    let width_px = u32_checked(
        obj_u64(target, "widthPx", "manifest target")?,
        "target widthPx",
    )?;
    let height_px = u32_checked(
        obj_u64(target, "heightPx", "manifest target")?,
        "target heightPx",
    )?;
    let fps = u32_checked(obj_u64(target, "fps", "manifest target")?, "target fps")?;
    let frame_count = u32_checked(
        obj_u64(target, "frameCount", "manifest target")?,
        "target frameCount",
    )?;
    let duration_seconds = obj_f64(target, "durationSeconds", "manifest target")?;
    let contact_frame = u32_checked(
        obj_u64(target, "contactFrame", "manifest target")?,
        "target contactFrame",
    )?;
    let hold_start_frame = u32_checked(
        obj_u64(target, "holdStartFrame", "manifest target")?,
        "target holdStartFrame",
    )?;
    let cuts = match obj_get(target, "cuts", "manifest target")? {
        Json::Array(items) if items.len() == 2 => {
            let first = u32_checked(json_u64(&items[0], "cuts[0]")?, "cuts[0]")?;
            let second = u32_checked(json_u64(&items[1], "cuts[1]")?, "cuts[1]")?;
            [first, second]
        }
        _ => {
            return Err(Failure::usage(
                "manifest target cuts must be a two-element array",
            ))
        }
    };
    // Pinned fixed-production specs (checked arithmetic throughout).
    if width_px != TARGET_WIDTH_PX || height_px != TARGET_HEIGHT_PX {
        return Err(Failure::usage(format!(
            "fixed manifest target must be {TARGET_WIDTH_PX}x{TARGET_HEIGHT_PX}, got {width_px}x{height_px}"
        )));
    }
    if u64::from(height_px).checked_mul(9) != u64::from(width_px).checked_mul(16) {
        return Err(Failure::usage(
            "fixed manifest target must be vertical 9:16",
        ));
    }
    if fps != TARGET_FPS || frame_count != TARGET_FRAME_COUNT {
        return Err(Failure::usage(format!(
            "fixed manifest target must be {TARGET_FPS} fps and {TARGET_FRAME_COUNT} frames, got {fps} fps and {frame_count} frames"
        )));
    }
    let duration_ms = u64::from(frame_count)
        .checked_mul(1000)
        .ok_or_else(|| Failure::usage("target duration overflow"))?
        .checked_div(u64::from(fps))
        .ok_or_else(|| Failure::usage("target fps is zero"))?;
    if duration_ms != 15_000 || duration_seconds != 15.0 {
        return Err(Failure::usage(
            "fixed manifest target duration must be 15.0 seconds",
        ));
    }
    if cuts != CUT_FRAMES || contact_frame != CONTACT_FRAME || hold_start_frame != HOLD_START_FRAME
    {
        return Err(Failure::usage(
            "fixed manifest target cuts/contact/hold must be [120, 240] / 228 / 336",
        ));
    }

    // Optional render override: vertical 9:16, bounded by the target.
    let (mut render_width_px, mut render_height_px) =
        (DEFAULT_RENDER_WIDTH_PX, DEFAULT_RENDER_HEIGHT_PX);
    if let Some(render) = value.get("render") {
        if !matches!(render, Json::Object(_)) {
            return Err(Failure::usage("manifest render must be an object"));
        }
        let has_w = render.get("widthPx").is_some();
        let has_h = render.get("heightPx").is_some();
        if has_w != has_h {
            return Err(Failure::usage(
                "manifest render widthPx and heightPx must appear together",
            ));
        }
        if has_w {
            render_width_px = u32_checked(
                obj_u64(render, "widthPx", "manifest render")?,
                "render widthPx",
            )?;
            render_height_px = u32_checked(
                obj_u64(render, "heightPx", "manifest render")?,
                "render heightPx",
            )?;
        }
    }
    validate_render_dimensions(render_width_px, render_height_px)?;

    let (mut sample_rate_hz, mut channels) = (SAMPLE_RATE_HZ, OUTPUT_CHANNELS);
    if let Some(audio) = value.get("audio") {
        if !matches!(audio, Json::Object(_)) {
            return Err(Failure::usage("manifest audio must be an object"));
        }
        if audio.get("sampleRateHz").is_some() {
            sample_rate_hz = u32_checked(
                obj_u64(audio, "sampleRateHz", "manifest audio")?,
                "audio sampleRateHz",
            )?;
        }
        if audio.get("channels").is_some() {
            channels = u16::try_from(obj_u64(audio, "channels", "manifest audio")?)
                .map_err(|_| Failure::usage("manifest audio channels out of range"))?;
        }
    }
    if sample_rate_hz != SAMPLE_RATE_HZ || channels != OUTPUT_CHANNELS {
        return Err(Failure::usage(format!(
            "fixed manifest audio must be {SAMPLE_RATE_HZ} Hz stereo, got {sample_rate_hz} Hz x {channels}"
        )));
    }

    let mut manifest = ProductionManifest {
        title,
        project_id,
        short_id,
        manifest_path,
        manifest_hash,
        input_hashes: BTreeMap::new(),
        width_px,
        height_px,
        fps,
        frame_count,
        cuts,
        contact_frame,
        hold_start_frame,
        render_width_px,
        render_height_px,
        sample_rate_hz,
        channels,
        audio_cues: Vec::new(),
    };

    // Load and cross-validate every named fixture input.
    let mut parsed: BTreeMap<String, Json> = BTreeMap::new();
    for (key, path) in &input_paths {
        let fixture_bytes = read_bounded(path, key, MAX_MANIFEST_BYTES)?;
        manifest
            .input_hashes
            .insert(key.clone(), sha256_hex(&fixture_bytes));
        parsed.insert(key.clone(), parse_bounded(&fixture_bytes, key)?);
    }
    validate_storyboard(&parsed["storyboard"], &manifest)?;
    validate_expected_poses(&parsed["expectedPoses"], &manifest)?;
    manifest.audio_cues = validate_audio_cues(&parsed["audioCues"], &manifest)?;
    validate_primitive_assets(&parsed["primitiveAssets"], &manifest)?;
    validate_project_directory(&parsed["projectDirectory"], &manifest)?;
    Ok(manifest)
}

fn validate_render_dimensions(width_px: u32, height_px: u32) -> Result<(), Failure> {
    if width_px == 0 || height_px == 0 {
        return Err(Failure::usage("render dimensions must be positive"));
    }
    if width_px > TARGET_WIDTH_PX || height_px > TARGET_HEIGHT_PX {
        return Err(Failure::usage(format!(
            "render dimensions {width_px}x{height_px} exceed the {TARGET_WIDTH_PX}x{TARGET_HEIGHT_PX} target"
        )));
    }
    if !width_px.is_multiple_of(2) || !height_px.is_multiple_of(2) {
        return Err(Failure::usage("render dimensions must be even"));
    }
    if u64::from(height_px).checked_mul(9) != u64::from(width_px).checked_mul(16) {
        return Err(Failure::usage("render dimensions must be vertical 9:16"));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Deterministic recorded-audio synthesis
// ---------------------------------------------------------------------------

struct XorShift(u64);

impl XorShift {
    fn new(seed: u64) -> Self {
        Self(if seed == 0 {
            0x9E37_79B9_7F4A_7C15
        } else {
            seed
        })
    }
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn uniform(&mut self) -> f64 {
        // 53-bit mantissa uniform in [-1, 1).
        let v = (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64;
        v * 2.0 - 1.0
    }
}

fn seed_for(id: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in id.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn to_i16_sample(value: f64) -> i16 {
    let clamped = value.clamp(-0.95, 0.95);
    (clamped * 32_767.0).round() as i16
}

/// Synthesizes one deterministic recorded PCM16 cue clip (stereo WAV)
/// from its cue-sheet parameters. No model or external audio is used.
fn synthesize_cue(spec: &AudioCueSpec, sample_rate_hz: u32) -> Result<Vec<u8>, Failure> {
    let frames = spec
        .end_frame
        .checked_sub(spec.start_frame)
        .ok_or_else(|| Failure::usage(format!("audio cue {} has an empty frame range", spec.id)))?;
    let samples_per_frame = u64::from(sample_rate_hz)
        .checked_div(u64::from(TARGET_FPS))
        .ok_or_else(|| Failure::usage("audio sample rate overflow"))?;
    let total = u64::from(frames)
        .checked_mul(samples_per_frame)
        .ok_or_else(|| Failure::usage("audio cue sample count overflow"))?;
    let total_usize =
        usize::try_from(total).map_err(|_| Failure::usage("audio cue sample count overflow"))?;
    let mut rng = XorShift::new(seed_for(&spec.id));
    let mut smoothed = 0.0f64;
    let mut previous_noise = 0.0f64;
    let mut samples: Vec<i16> = Vec::with_capacity(
        total_usize
            .checked_mul(usize::from(OUTPUT_CHANNELS))
            .ok_or_else(|| Failure::usage("audio cue buffer overflow"))?,
    );
    let rate = f64::from(sample_rate_hz);
    for index in 0..total_usize {
        let t = index as f64 / rate;
        let progress = if total_usize == 0 {
            0.0
        } else {
            index as f64 / total_usize as f64
        };
        let (left, right) = match spec.id.as_str() {
            "cue:room-tone" => {
                // Filtered-noise loop: smoothed uniform noise at -36 dBFS.
                smoothed = smoothed * 0.96 + rng.uniform() * 0.04;
                let v = smoothed * 3.0 * db_to_linear(-36.0);
                (v, v)
            }
            "cue:bead-roll" => {
                // Band-passed noise (difference of uniforms) at -18 dBFS,
                // panned left-to-right following the bead travel.
                let noise = rng.uniform();
                let band = (noise - previous_noise).clamp(-1.0, 1.0);
                previous_noise = noise;
                let level = db_to_linear(-18.0) * band;
                let left_gain = 1.0 - progress * 0.7;
                let right_gain = 0.3 + progress * 0.7;
                (level * left_gain, level * right_gain)
            }
            "cue:contact-click" => {
                // Transient burst plus a 2400 Hz resonant ping decaying
                // over ~80 ms, onset exactly at the cue's first sample.
                let ping = (2.0 * std::f64::consts::PI * 2400.0 * t).sin()
                    * db_to_linear(-6.0)
                    * (-t / 0.04).exp();
                let burst = if index < 240 {
                    rng.uniform() * 0.25 * (-t / 0.002).exp()
                } else {
                    0.0
                };
                let v = ping + burst;
                (v, v)
            }
            "cue:bloom-chime" => {
                // Sine partials with slow attack and release by the end
                // of the Shot-3 window (silent under the final hold).
                let attack = (t / 0.3).clamp(0.0, 1.0);
                let attack_env = 0.5 - 0.5 * (std::f64::consts::PI * attack).cos();
                let release_env = if t > 3.0 {
                    (1.0 - ((t - 3.0) / 1.0).clamp(0.0, 1.0)).max(0.0)
                } else {
                    1.0
                };
                let mut v = 0.0f64;
                for freq in [880.0f64, 1320.0, 1760.0] {
                    v += (2.0 * std::f64::consts::PI * freq * t).sin() * 0.3;
                }
                let v = v * db_to_linear(-20.0) * attack_env * release_env;
                (v, v)
            }
            _ => {
                let v = (2.0 * std::f64::consts::PI * 440.0 * t).sin() * db_to_linear(-20.0);
                (v, v)
            }
        };
        samples.push(to_i16_sample(left));
        samples.push(to_i16_sample(right));
    }
    Ok(encode_pcm16_wav(&samples, OUTPUT_CHANNELS, sample_rate_hz))
}

fn peak_in_window(samples: &[i16], start: usize, len: usize) -> i64 {
    let mut peak: i64 = 0;
    let end = start.saturating_add(len).min(samples.len());
    if start >= samples.len() {
        return 0;
    }
    for sample in &samples[start..end] {
        peak = peak.max(i64::from(*sample).abs());
    }
    peak
}

/// Verifies a mixed WAV: 15.0 s stereo 48 kHz, no clipped sample, and a
/// measurable energy peak in the frame-228 impact window.
async fn verify_audio_impact(
    artifacts: &LocalArtifactStore,
    project_id: &ProjectId,
    run_id: &RunId,
    audio_mix: &ArtifactRef,
) -> Result<(), String> {
    let auth = ReadAuthorization {
        project_id: project_id.clone(),
        run_id: Some(run_id.clone()),
    };
    let bytes = artifacts
        .read(audio_mix, &auth)
        .await
        .map_err(|e| format!("reading audio mix failed: {e}"))?;
    let decoded =
        decode_pcm16_wav(&bytes).map_err(|e| format!("decoding audio mix failed: {e}"))?;
    if decoded.sample_rate_hz != SAMPLE_RATE_HZ || decoded.channels != OUTPUT_CHANNELS {
        return Err(format!(
            "audio mix must be {SAMPLE_RATE_HZ} Hz stereo, got {} Hz x {}",
            decoded.sample_rate_hz, decoded.channels
        ));
    }
    let expected_frames = u64::from(TARGET_FRAME_COUNT)
        .checked_mul(u64::from(SAMPLE_RATE_HZ))
        .ok_or_else(|| "audio frame count overflow".to_string())?
        / u64::from(TARGET_FPS);
    if decoded.frames() as u64 != expected_frames {
        return Err(format!(
            "audio mix must contain {expected_frames} samples per channel, got {}",
            decoded.frames()
        ));
    }
    if decoded
        .samples
        .iter()
        .any(|s| *s == i16::MAX || *s == i16::MIN)
    {
        return Err("audio mix contains clipped samples".to_string());
    }
    let fps = Fps::new(TARGET_FPS).map_err(|e| e.to_string())?;
    let impact_start = usize::try_from(frame_to_sample(CONTACT_FRAME, fps, SAMPLE_RATE_HZ))
        .map_err(|_| "impact sample overflow".to_string())?
        .checked_mul(usize::from(OUTPUT_CHANNELS))
        .ok_or_else(|| "impact sample overflow".to_string())?;
    let window = 2000usize
        .checked_mul(usize::from(OUTPUT_CHANNELS))
        .unwrap_or(0);
    let impact_peak = peak_in_window(&decoded.samples, impact_start, window);
    let baseline_start = 10usize
        .checked_mul(2000)
        .and_then(|v| v.checked_mul(usize::from(OUTPUT_CHANNELS)))
        .ok_or_else(|| "baseline sample overflow".to_string())?;
    let baseline_peak = peak_in_window(&decoded.samples, baseline_start, window);
    if impact_peak < 8000 {
        return Err(format!(
            "no measurable impact peak at frame {CONTACT_FRAME} (peak {impact_peak})"
        ));
    }
    if impact_peak <= baseline_peak.saturating_mul(2) {
        return Err(format!(
            "impact peak at frame {CONTACT_FRAME} ({impact_peak}) does not exceed room-tone baseline {baseline_peak}"
        ));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Durable stores, run state, checkpoint helpers
// ---------------------------------------------------------------------------

struct Stores {
    runs: LocalRunStore,
    artifacts: LocalArtifactStore,
    storage_dir: PathBuf,
}

impl Stores {
    fn open(storage_dir: PathBuf) -> Result<Self, Failure> {
        std::fs::create_dir_all(&storage_dir)
            .map_err(|e| Failure::storage(format!("cannot create storage directory: {e}")))?;
        let runs = LocalRunStore::open(storage_dir.join("slate.db"))
            .map_err(|e| Failure::storage(scrub(&e.to_string())))?;
        let artifacts = LocalArtifactStore::new(storage_dir.join("artifacts"))
            .map_err(|e| Failure::storage(scrub(&e.to_string())))?;
        Ok(Self {
            runs,
            artifacts,
            storage_dir,
        })
    }
}

#[derive(Clone, Debug)]
struct RunState {
    run_id: String,
    project_id: String,
    short_id: String,
    manifest_path: String,
    manifest_hash: String,
    output_dir: String,
    render_width_px: u32,
    render_height_px: u32,
    ffmpeg_path: String,
    ffprobe_path: String,
    failed_stage: Option<String>,
}

impl RunState {
    fn to_json(&self) -> Json {
        Json::from_pairs(vec![
            ("run_id", Json::Str(self.run_id.clone())),
            ("project_id", Json::Str(self.project_id.clone())),
            ("short_id", Json::Str(self.short_id.clone())),
            ("manifest_path", Json::Str(self.manifest_path.clone())),
            ("manifest_hash", Json::Str(self.manifest_hash.clone())),
            ("output_dir", Json::Str(self.output_dir.clone())),
            (
                "render_width_px",
                Json::num(u64::from(self.render_width_px)),
            ),
            (
                "render_height_px",
                Json::num(u64::from(self.render_height_px)),
            ),
            ("ffmpeg_path", Json::Str(self.ffmpeg_path.clone())),
            ("ffprobe_path", Json::Str(self.ffprobe_path.clone())),
            (
                "failed_stage",
                match &self.failed_stage {
                    Some(stage) => Json::Str(stage.clone()),
                    None => Json::Null,
                },
            ),
        ])
    }
    fn from_json(value: &Json) -> Option<Self> {
        let text = |key: &str| value.get(key).and_then(Json::as_str).map(str::to_string);
        let num = |key: &str| {
            value
                .get(key)
                .and_then(Json::as_u64)
                .and_then(|v| u32::try_from(v).ok())
        };
        Some(Self {
            run_id: text("run_id")?,
            project_id: text("project_id")?,
            short_id: text("short_id")?,
            manifest_path: text("manifest_path")?,
            manifest_hash: text("manifest_hash")?,
            output_dir: text("output_dir").unwrap_or_default(),
            render_width_px: num("render_width_px").unwrap_or(DEFAULT_RENDER_WIDTH_PX),
            render_height_px: num("render_height_px").unwrap_or(DEFAULT_RENDER_HEIGHT_PX),
            ffmpeg_path: text("ffmpeg_path").unwrap_or_default(),
            ffprobe_path: text("ffprobe_path").unwrap_or_default(),
            failed_stage: text("failed_stage"),
        })
    }
}

fn state_path(storage_dir: &Path, run_id: &str) -> PathBuf {
    storage_dir
        .join("runs")
        .join(format!("{run_id}.last-drop.json"))
}

fn write_atomic(dest: &Path, bytes: &[u8]) -> Result<(), Failure> {
    let name = dest
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| Failure::storage("invalid output file name"))?;
    if name.contains('/') || name.contains('\\') || name.contains("..") {
        return Err(Failure::storage("unsafe output file name"));
    }
    let dir = dest
        .parent()
        .ok_or_else(|| Failure::storage("output file has no parent directory"))?;
    std::fs::create_dir_all(dir)
        .map_err(|e| Failure::storage(format!("cannot create directory: {e}")))?;
    let tmp = dir.join(format!(".{name}.tmp-{}", std::process::id()));
    std::fs::write(&tmp, bytes)
        .map_err(|e| Failure::storage(format!("cannot write output file: {e}")))?;
    std::fs::rename(&tmp, dest)
        .map_err(|e| Failure::storage(format!("cannot publish output file: {e}")))?;
    Ok(())
}

fn save_state(storage_dir: &Path, state: &RunState) -> Result<(), Failure> {
    std::fs::create_dir_all(storage_dir.join("runs"))
        .map_err(|e| Failure::storage(format!("cannot create runs directory: {e}")))?;
    let text = serialize_json(&state.to_json());
    write_atomic(
        &state_path(storage_dir, &state.run_id),
        format!("{text}\n").as_bytes(),
    )
}

fn load_state_strict(storage_dir: &Path, run_id: &str) -> Result<Option<RunState>, Failure> {
    let path = state_path(storage_dir, run_id);
    let file = match std::fs::File::open(&path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => {
            return Err(Failure::usage(format!(
                "production state file cannot be read: {}",
                path.display()
            )));
        }
    };
    let metadata = file
        .metadata()
        .map_err(|_| Failure::usage("production state file cannot be read"))?;
    if metadata.len() > MAX_MANIFEST_BYTES as u64 {
        return Err(Failure::usage(format!(
            "production state file exceeds the {MAX_MANIFEST_BYTES}-byte limit"
        )));
    }
    let mut bytes = Vec::new();
    file.take(MAX_MANIFEST_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Failure::usage("production state file cannot be read"))?;
    if bytes.len() > MAX_MANIFEST_BYTES {
        return Err(Failure::usage(format!(
            "production state file exceeds the {MAX_MANIFEST_BYTES}-byte limit"
        )));
    }
    let value = parse_bounded(&bytes, "production state")?;
    RunState::from_json(&value).map(Some).ok_or_else(|| {
        Failure::usage("production state file is malformed (missing identity fields)")
    })
}

fn stage_id(name: &str) -> Result<StageId, Failure> {
    StageId::new(name.to_string()).map_err(|e| Failure::storage(e.to_string()))
}

fn stage_subject(name: &str) -> Result<SubjectKey, Failure> {
    SubjectKey::new(format!("last-drop:{name}")).map_err(|e| Failure::storage(e.to_string()))
}

fn stage_request_key(run_id: &RunId, name: &str) -> Result<RequestKey, Failure> {
    RequestKey::new(format!("{}:{name}:1", run_id.as_str()))
        .map_err(|e| Failure::storage(e.to_string()))
}

async fn load_run_record(
    stores: &Stores,
    run_id: &RunId,
) -> Result<slate_ports::RunRecord, Failure> {
    stores.runs.load_run(run_id).await.map_err(|e| match e {
        slate_ports::RunStoreError::NotFound { .. } => {
            Failure::not_found(format!("run not found: {run_id}"))
        }
        other => Failure::storage(scrub(&other.to_string())),
    })
}

async fn transition(
    stores: &Stores,
    run_id: &RunId,
    lifecycle: RunLifecycle,
) -> Result<slate_ports::RunRecord, Failure> {
    let current = load_run_record(stores, run_id).await?;
    if !current.lifecycle().can_transition_to(lifecycle) {
        return Err(Failure::cancelled(format!(
            "run {run_id} in state {:?} cannot transition to {lifecycle:?}",
            current.lifecycle()
        )));
    }
    stores
        .runs
        .transition_run_lifecycle(run_id, current.revision(), lifecycle)
        .await
        .map_err(|e| Failure::storage(scrub(&e.to_string())))
}

/// Returns the committed refs for a stage only when its checkpoint is
/// `Succeeded` and every artifact still verifies in the store.
async fn verified_checkpoint_refs(
    stores: &Stores,
    run_id: &RunId,
    name: &str,
) -> Result<Option<Vec<ArtifactRef>>, Failure> {
    let loaded = stores
        .runs
        .load_checkpoint(run_id, &stage_id(name)?, &stage_subject(name)?)
        .await
        .map_err(|e| Failure::storage(scrub(&e.to_string())))?;
    let Some(cp) = loaded else {
        return Ok(None);
    };
    if cp.status != StageStatus::Succeeded || cp.output_refs.is_empty() {
        return Ok(None);
    }
    for artifact in &cp.output_refs {
        if stores.artifacts.verify(artifact).await.is_err() {
            return Ok(None);
        }
    }
    Ok(Some(cp.output_refs))
}

async fn commit_stage(
    stores: &Stores,
    run_id: &RunId,
    name: &str,
    refs: &[ArtifactRef],
    already_succeeded: bool,
) -> Result<(), Failure> {
    if already_succeeded {
        // `LocalRunStore::commit_checkpoint` requires a dispatchable
        // (`Active`) run and `Succeeded` is terminal (it cannot reopen
        // to `Active`), so a succeeded run's durable checkpoint cannot
        // be rewritten. Re-execution above re-published deterministic
        // bytes through the content-addressed store: when the
        // regenerated refs are byte-identical to the committed
        // checkpoint, that re-put heals the blob under the same hash
        // and the checkpoint stays accurate, so a later resume reuses
        // the stage. Any mismatch (or a missing checkpoint) must fail
        // clearly instead of silently leaving a stale checkpoint.
        let loaded = stores
            .runs
            .load_checkpoint(run_id, &stage_id(name)?, &stage_subject(name)?)
            .await
            .map_err(|e| Failure::storage(scrub(&e.to_string())))?;
        match loaded {
            Some(cp) if cp.status == StageStatus::Succeeded && cp.output_refs == refs => {
                for artifact in refs {
                    stores.artifacts.verify(artifact).await.map_err(|e| {
                        Failure::storage(format!(
                            "succeeded run {run_id} stage '{name}' regenerated artifact {} failed verification after re-put: {e}",
                            artifact.hash.as_str()
                        ))
                    })?;
                }
                return Ok(());
            }
            Some(cp) => {
                return Err(Failure::storage(format!(
                    "succeeded run {run_id} is immutable and stage '{name}' regenerated {} artifact(s) that do not match its committed checkpoint of {} artifact(s); refusing to leave a stale checkpoint pointing at the old artifact hash",
                    refs.len(),
                    cp.output_refs.len()
                )));
            }
            None => {
                return Err(Failure::storage(format!(
                    "succeeded run {run_id} has no committed checkpoint for stage '{name}' to re-verify regenerated artifacts against; refusing to leave a stale checkpoint"
                )));
            }
        }
    }
    let current = load_run_record(stores, run_id).await?;
    stores
        .runs
        .commit_checkpoint(CheckpointCommit {
            run_id: run_id.clone(),
            expected_revision: current.revision(),
            checkpoint: Checkpoint {
                run_id: run_id.clone(),
                stage: stage_id(name)?,
                subject: stage_subject(name)?,
                input_revision: Revision::new(1),
                output_refs: refs.to_vec(),
                status: StageStatus::Succeeded,
                request_keys: vec![stage_request_key(run_id, name)?],
            },
        })
        .await
        .map_err(|e| Failure::storage(scrub(&e.to_string())))?;
    Ok(())
}

/// Stores one deterministic pipeline artifact under a project-wide
/// grant. These bytes (validation reports, benchmark PNGs, contact
/// sheet, cue clips, verification report) are identical for every run
/// of the fixed manifest, and the local store keeps exactly one grant
/// per `(project, hash)`: a run-scoped grant would make a second run in
/// the same store fail with `Unauthorized` when re-publishing the same
/// bytes. Project-wide grants remain readable by any run of the project
/// through its normal read authorization.
async fn put_artifact(
    stores: &Stores,
    project_id: &ProjectId,
    producing_stage: &str,
    media_type: &str,
    content: Vec<u8>,
) -> Result<ArtifactRef, String> {
    let stage = StageId::new(producing_stage.to_string()).map_err(|e| e.to_string())?;
    let artifact = stores
        .artifacts
        .put(PutArtifact {
            content,
            media_type: media_type.to_string(),
            grant: NewArtifactGrant {
                project_id: project_id.clone(),
                run_id: None,
                producing_stage: stage,
            },
        })
        .await
        .map_err(|e| format!("storing {producing_stage} artifact failed: {e}"))?;
    stores
        .artifacts
        .verify(&artifact)
        .await
        .map_err(|e| format!("verifying stored {producing_stage} artifact failed: {e}"))?;
    Ok(artifact)
}

// ---------------------------------------------------------------------------
// Pipeline
// ---------------------------------------------------------------------------

#[derive(Default, Clone)]
struct Outputs {
    frame_records: Vec<FrameRecord>,
    contact_sheet_ref: Option<ArtifactRef>,
    audio_mix_ref: Option<ArtifactRef>,
    mp4_ref: Option<ArtifactRef>,
}

struct Ctx {
    manifest: ProductionManifest,
    run_id: RunId,
    project_id: ProjectId,
    short_id: ShortId,
    output_dir: PathBuf,
    ffmpeg_path: PathBuf,
    ffprobe_path: PathBuf,
    already_succeeded: bool,
}

/// Populates downstream outputs from a stage's artifact refs. Returns an
/// error string when the ref shape is wrong (treated as a stage failure,
/// so the stage re-executes on a corrected resume instead of trusting it).
fn populate_outputs(name: &str, refs: &[ArtifactRef], outputs: &mut Outputs) -> Result<(), String> {
    match name {
        STAGE_MANIFEST_LOAD => Ok(()),
        STAGE_RENDER_FRAMES => {
            let expected = TARGET_FRAME_COUNT as usize + 1;
            if refs.len() != expected {
                return Err(format!(
                    "render-frames checkpoint carries {} artifacts, expected {expected}",
                    refs.len()
                ));
            }
            outputs.frame_records = refs[..TARGET_FRAME_COUNT as usize]
                .iter()
                .enumerate()
                .map(|(index, artifact)| FrameRecord {
                    frame_index: u32::try_from(index).unwrap_or(u32::MAX),
                    artifact_ref: artifact.clone(),
                })
                .collect();
            outputs.contact_sheet_ref = refs.last().cloned();
            Ok(())
        }
        STAGE_MIX_AUDIO => {
            outputs.audio_mix_ref = refs.first().cloned();
            if outputs.audio_mix_ref.is_none() {
                return Err("mix-audio produced no artifact".to_string());
            }
            Ok(())
        }
        STAGE_ENCODE_MP4 => {
            outputs.mp4_ref = refs.first().cloned();
            if outputs.mp4_ref.is_none() {
                return Err("encode-mp4 produced no artifact".to_string());
            }
            Ok(())
        }
        STAGE_VERIFY_EXPORT => Ok(()),
        other => Err(format!("unknown stage {other}")),
    }
}

async fn execute_manifest_load(stores: &Stores, ctx: &Ctx) -> Result<Vec<ArtifactRef>, String> {
    let mut input_entries: Vec<(&str, Json)> = Vec::new();
    for (key, hash) in &ctx.manifest.input_hashes {
        input_entries.push((key.as_str(), Json::Str(hash.clone())));
    }
    let value = Json::from_pairs(vec![
        ("stage", Json::Str(STAGE_MANIFEST_LOAD.to_string())),
        ("title", Json::Str(ctx.manifest.title.clone())),
        ("project_id", Json::Str(ctx.project_id.as_str().to_string())),
        ("short_id", Json::Str(ctx.short_id.as_str().to_string())),
        (
            "manifest_hash",
            Json::Str(ctx.manifest.manifest_hash.clone()),
        ),
        ("input_hashes", Json::Object(entries_owned(input_entries))),
        ("width_px", Json::num(u64::from(ctx.manifest.width_px))),
        ("height_px", Json::num(u64::from(ctx.manifest.height_px))),
        ("fps", Json::num(u64::from(ctx.manifest.fps))),
        (
            "frame_count",
            Json::num(u64::from(ctx.manifest.frame_count)),
        ),
        (
            "contact_frame",
            Json::num(u64::from(ctx.manifest.contact_frame)),
        ),
        (
            "hold_start_frame",
            Json::num(u64::from(ctx.manifest.hold_start_frame)),
        ),
        ("paid_calls", Json::num(0)),
    ]);
    let artifact = put_artifact(
        stores,
        &ctx.project_id,
        STAGE_MANIFEST_LOAD,
        "application/json",
        serialize_json(&value).into_bytes(),
    )
    .await?;
    Ok(vec![artifact])
}

fn entries_owned(entries: Vec<(&str, Json)>) -> Vec<(String, Json)> {
    entries
        .into_iter()
        .map(|(key, value)| (key.to_string(), value))
        .collect()
}

#[allow(clippy::too_many_lines)]
async fn execute_render_frames(stores: &Stores, ctx: &Ctx) -> Result<Vec<ArtifactRef>, String> {
    let config = BenchmarkConfig {
        width_px: ctx.manifest.render_width_px,
        height_px: ctx.manifest.render_height_px,
        fps: TARGET_FPS,
        ..BenchmarkConfig::default()
    };
    let report = run_three_shot_benchmark(&config)
        .await
        .map_err(|e| format!("three-shot benchmark render failed: {e}"))?;
    if report.frame_count() != TARGET_FRAME_COUNT as usize {
        return Err(format!(
            "benchmark produced {} frames, expected {}",
            report.frame_count(),
            TARGET_FRAME_COUNT
        ));
    }
    if report.preview_decision != PreviewDecision::AutoAdvance
        || !report.preview_diagnostics.is_empty()
    {
        return Err("animatic preview did not auto-advance".to_string());
    }
    if !report.pose_verification.is_ok() {
        return Err(format!(
            "pose verification failed: {:?}",
            report.pose_verification.failures
        ));
    }
    validate_benchmark_frame_ordering(&report.frames)
        .map_err(|e| format!("benchmark frame ordering invalid: {e}"))?;
    // Cuts at 120/240, contact at 228, final hold [336, 360).
    let shot_of = |frame: u32| report.frame(frame).map(|f| f.shot_id.clone());
    if shot_of(119).as_deref() != Some("shot:1")
        || shot_of(120).as_deref() != Some("shot:2")
        || shot_of(239).as_deref() != Some("shot:2")
        || shot_of(240).as_deref() != Some("shot:3")
        || report.pose_verification.cuts != CUT_FRAMES.to_vec()
    {
        return Err("benchmark cuts are not at frames 120 and 240".to_string());
    }
    let contact = report
        .frame(CONTACT_FRAME)
        .ok_or_else(|| "contact frame 228 missing from benchmark".to_string())?;
    if !contact.at_or_after_contact {
        return Err("frame 228 is not marked at-or-after contact".to_string());
    }
    if report
        .frame(227)
        .map(|f| f.at_or_after_contact)
        .unwrap_or(true)
    {
        return Err("frame 227 must precede contact at 228".to_string());
    }
    let hold_first = report
        .frame(HOLD_START_FRAME)
        .ok_or_else(|| "hold start frame 336 missing".to_string())?;
    for frame_index in HOLD_START_FRAME..TARGET_FRAME_COUNT {
        let frame = report
            .frame(frame_index)
            .ok_or_else(|| format!("hold frame {frame_index} missing"))?;
        if !frame.in_final_hold || frame.png_bytes != hold_first.png_bytes {
            return Err(format!(
                "final hold frame {frame_index} differs from frame 336"
            ));
        }
    }
    let mut refs: Vec<ArtifactRef> = Vec::with_capacity(TARGET_FRAME_COUNT as usize + 1);
    for frame in &report.frames {
        if frame.width_px != config.width_px || frame.height_px != config.height_px {
            return Err(format!(
                "frame {} is {}x{}, expected render {}x{}",
                frame.frame_index,
                frame.width_px,
                frame.height_px,
                config.width_px,
                config.height_px
            ));
        }
        let artifact = put_artifact(
            stores,
            &ctx.project_id,
            STAGE_RENDER_FRAMES,
            "image/png",
            frame.png_bytes.clone(),
        )
        .await?;
        refs.push(artifact);
    }
    let contact_ref = put_artifact(
        stores,
        &ctx.project_id,
        STAGE_RENDER_FRAMES,
        "image/png",
        report.contact_sheet.png_bytes.clone(),
    )
    .await?;
    refs.push(contact_ref);
    Ok(refs)
}

fn track_for(cue_id: &str) -> TrackKind {
    match cue_id {
        "cue:room-tone" => TrackKind::Ambience,
        "cue:bloom-chime" => TrackKind::Music,
        _ => TrackKind::Sfx,
    }
}

async fn execute_mix_audio(stores: &Stores, ctx: &Ctx) -> Result<Vec<ArtifactRef>, String> {
    let mut placements: Vec<AudioCuePlacement> = Vec::new();
    for spec in &ctx.manifest.audio_cues {
        let wav =
            synthesize_cue(spec, ctx.manifest.sample_rate_hz).map_err(|e| scrub(&e.message))?;
        let clip = put_artifact(stores, &ctx.project_id, STAGE_MIX_AUDIO, "audio/wav", wav).await?;
        placements.push(
            AudioCuePlacement::new(clip, track_for(&spec.id), spec.start_frame, 0.0)
                .map_err(|e| format!("invalid audio cue placement for {}: {e}", spec.id))?,
        );
    }
    let fps = Fps::new(ctx.manifest.fps).map_err(|e| e.to_string())?;
    let timeline = FrameRange::new(0, ctx.manifest.frame_count).map_err(|e| e.to_string())?;
    let mixer = PcmSoundMixer::new(stores.artifacts.clone(), ctx.project_id.clone());
    let result = mixer
        .mix_layered(LayeredMixRequest {
            request_key: stage_request_key(&ctx.run_id, STAGE_MIX_AUDIO).map_err(|e| e.message)?,
            // Project-wide (see `put_artifact`): the deterministic mix is
            // byte-identical across runs, so a run-scoped grant would
            // collide on re-publication within the same store.
            run_id: None,
            cues: placements,
            timeline,
            fps,
            allow_silent_story: true,
            cancellation: CancellationToken::new(),
        })
        .await
        .map_err(|e| format!("layered PCM mix failed: {e}"))?;
    if result.metrics.sample_rate != SAMPLE_RATE_HZ
        || result.metrics.channels != OUTPUT_CHANNELS
        || result.metrics.duration_ms != 15_000
        || result.metrics.clipped_samples != 0
    {
        return Err(format!(
            "audio mix metrics disagree with the 15.0s stereo contract: {:?}",
            result.metrics
        ));
    }
    verify_audio_impact(
        &stores.artifacts,
        &ctx.project_id,
        &ctx.run_id,
        &result.artifact_ref,
    )
    .await?;
    Ok(vec![result.artifact_ref])
}

async fn execute_encode_mp4(
    stores: &Stores,
    ctx: &Ctx,
    outputs: &Outputs,
) -> Result<Vec<ArtifactRef>, String> {
    let audio_mix = outputs
        .audio_mix_ref
        .clone()
        .ok_or_else(|| "encode-mp4 requires a mixed audio artifact".to_string())?;
    if outputs.frame_records.len() != TARGET_FRAME_COUNT as usize {
        return Err(format!(
            "encode-mp4 requires {} frame records, got {}",
            TARGET_FRAME_COUNT,
            outputs.frame_records.len()
        ));
    }
    let fps = Fps::new(TARGET_FPS).map_err(|e| e.to_string())?;
    let encoder = FfmpegVideoEncoder::with_ffmpeg_and_ffprobe_binary(
        stores.artifacts.clone(),
        ctx.project_id.clone(),
        ctx.ffmpeg_path.clone(),
        ctx.ffprobe_path.clone(),
    );
    let film = encoder
        .encode_records(RecordsEncodeRequest {
            request_key: stage_request_key(&ctx.run_id, STAGE_ENCODE_MP4).map_err(|e| e.message)?,
            run_id: ctx.run_id.clone(),
            records: outputs.frame_records.clone(),
            expected_range: FrameRange::new(0, TARGET_FRAME_COUNT).map_err(|e| e.to_string())?,
            timeline_fps: fps,
            audio_mix,
            captions: None,
            profile: OutputProfile {
                width: TARGET_WIDTH_PX,
                height: TARGET_HEIGHT_PX,
                fps,
                video_codec: "libx264".to_string(),
                audio_codec: "aac".to_string(),
            },
            timeout_secs: 300,
            cancellation: CancellationToken::new(),
        })
        .await
        .map_err(|e| format!("ffmpeg encode failed: {e}"))?;
    if film.decoded.width != TARGET_WIDTH_PX
        || film.decoded.height != TARGET_HEIGHT_PX
        || film.decoded.frame_count != TARGET_FRAME_COUNT
        || film.decoded.fps != fps
        || !film.decoded.has_audio_track
    {
        return Err(format!(
            "encoded MP4 metadata disagrees with the target contract: {:?}",
            film.decoded
        ));
    }
    Ok(vec![film.artifact_ref])
}

/// RAII guard for the uniquely named MP4 copy handed to the export
/// verifier. The file is exclusively created; dropping the guard
/// removes it on success and on every error/panic-unwind path.
struct UniqueVerifyTemp {
    path: PathBuf,
}

impl UniqueVerifyTemp {
    fn create(output_dir: &Path, bytes: &[u8]) -> Result<Self, String> {
        static VERIFY_TEMP_SEQ: AtomicU64 = AtomicU64::new(0);
        for _ in 0..64 {
            let seq = VERIFY_TEMP_SEQ.fetch_add(1, Ordering::SeqCst);
            let candidate =
                output_dir.join(format!(".verify-source-{}-{seq}.mp4", std::process::id()));
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            match options.open(&candidate) {
                Ok(mut file) => {
                    let written = file.write_all(bytes).and_then(|()| file.sync_all());
                    drop(file);
                    return match written {
                        Ok(()) => Ok(Self { path: candidate }),
                        Err(e) => {
                            let _ = std::fs::remove_file(&candidate);
                            Err(format!("writing MP4 for verification failed: {e}"))
                        }
                    };
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(format!("creating MP4 for verification failed: {e}")),
            }
        }
        Err("creating MP4 for verification failed: could not create a unique temp file".to_string())
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for UniqueVerifyTemp {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

async fn execute_verify_export(
    stores: &Stores,
    ctx: &Ctx,
    outputs: &Outputs,
) -> Result<Vec<ArtifactRef>, String> {
    let mp4_ref = outputs
        .mp4_ref
        .clone()
        .ok_or_else(|| "verify-export requires an encoded MP4 artifact".to_string())?;
    let auth = ReadAuthorization {
        project_id: ctx.project_id.clone(),
        run_id: Some(ctx.run_id.clone()),
    };
    let bytes = stores
        .artifacts
        .read(&mp4_ref, &auth)
        .await
        .map_err(|e| format!("reading encoded MP4 failed: {e}"))?;
    // Unique exclusively-created temp file: concurrent verifies in the
    // same output directory never share (or race on) one path. The RAII
    // guard removes it when this function returns, on any path.
    let temp = UniqueVerifyTemp::create(&ctx.output_dir, &bytes)?;
    let fps = Fps::new(TARGET_FPS).map_err(|e| e.to_string())?;
    let expected =
        ExpectedExportSpec::new(TARGET_WIDTH_PX, TARGET_HEIGHT_PX, fps, TARGET_FRAME_COUNT);
    let config =
        ExportVerifierConfig::with_binaries(ctx.ffmpeg_path.clone(), ctx.ffprobe_path.clone());
    let verified = ExportVerifier::new(config)
        .verify_file(temp.path(), &expected)
        .await;
    let report = verified.map_err(|reasons| {
        let detail = reasons
            .iter()
            .map(|r| r.to_string())
            .collect::<Vec<_>>()
            .join("; ");
        format!("export verification rejected the MP4: {detail}")
    })?;
    if report.width != TARGET_WIDTH_PX
        || report.height != TARGET_HEIGHT_PX
        || report.frame_count != TARGET_FRAME_COUNT
        || report.fps != fps
        || report.audio_stream_count == 0
    {
        return Err(format!(
            "verified export report disagrees with the contract: {report:?}"
        ));
    }
    let value = Json::from_pairs(vec![
        ("stage", Json::Str(STAGE_VERIFY_EXPORT.to_string())),
        ("width_px", Json::num(u64::from(report.width))),
        ("height_px", Json::num(u64::from(report.height))),
        ("frame_count", Json::num(u64::from(report.frame_count))),
        ("fps", Json::num(u64::from(report.fps.value()))),
        ("video_duration_ms", Json::num(report.video_duration_ms)),
        (
            "container_duration_ms",
            Json::num(report.container_duration_ms),
        ),
        (
            "audio_stream_count",
            Json::num(u64::from(report.audio_stream_count)),
        ),
        (
            "output_mp4_hash",
            Json::Str(mp4_ref.hash.as_str().to_string()),
        ),
        ("paid_calls", Json::num(0)),
    ]);
    let artifact = put_artifact(
        stores,
        &ctx.project_id,
        STAGE_VERIFY_EXPORT,
        "application/json",
        serialize_json(&value).into_bytes(),
    )
    .await?;
    Ok(vec![artifact])
}

enum PipelineOutcome {
    Success {
        executed: Vec<String>,
        reused: Vec<String>,
        outputs: Box<Outputs>,
    },
    Recoverable {
        failed_stage: String,
        message: String,
        executed: Vec<String>,
        reused: Vec<String>,
    },
}

fn names_json(names: &[String]) -> Json {
    Json::Array(names.iter().cloned().map(Json::Str).collect())
}

async fn mark_recoverable(
    stores: &Stores,
    state: &mut RunState,
    failed_stage: &str,
) -> Result<(), Failure> {
    let run_id = RunId::new(state.run_id.clone()).map_err(|e| Failure::storage(e.to_string()))?;
    let record = load_run_record(stores, &run_id).await?;
    if record.lifecycle() == RunLifecycle::Active {
        transition(stores, &run_id, RunLifecycle::ResumableStop).await?;
    }
    state.failed_stage = Some(failed_stage.to_string());
    save_state(&stores.storage_dir, state)
}

#[allow(clippy::too_many_lines)]
async fn execute_pipeline(
    stores: &Stores,
    ctx: &Ctx,
    state: &mut RunState,
    fail_at_stage: Option<&str>,
) -> Result<PipelineOutcome, Failure> {
    let mut executed: Vec<String> = Vec::new();
    let mut reused: Vec<String> = Vec::new();
    let mut outputs = Outputs::default();

    for name in STAGES {
        let committed = verified_checkpoint_refs(stores, &ctx.run_id, name).await?;
        if let Some(refs) = committed {
            match populate_outputs(name, &refs, &mut outputs) {
                Ok(()) => {
                    // A reused mix is re-checked for its frame-228 impact
                    // before downstream stages trust it.
                    if name == STAGE_MIX_AUDIO {
                        if let Some(audio_ref) = &outputs.audio_mix_ref {
                            if let Err(message) = verify_audio_impact(
                                &stores.artifacts,
                                &ctx.project_id,
                                &ctx.run_id,
                                audio_ref,
                            )
                            .await
                            {
                                mark_recoverable(stores, state, name).await?;
                                return Ok(PipelineOutcome::Recoverable {
                                    failed_stage: name.to_string(),
                                    message,
                                    executed,
                                    reused,
                                });
                            }
                        }
                    }
                    reused.push(name.to_string());
                    continue;
                }
                Err(_) => {
                    // Damaged checkpoint shape: fall through and re-execute.
                }
            }
        }

        if fail_at_stage == Some(name) {
            mark_recoverable(stores, state, name).await?;
            return Ok(PipelineOutcome::Recoverable {
                failed_stage: name.to_string(),
                message: format!("stage '{name}' failed with a transient production error"),
                executed,
                reused,
            });
        }

        let result: Result<Vec<ArtifactRef>, String> = match name {
            STAGE_MANIFEST_LOAD => execute_manifest_load(stores, ctx).await,
            STAGE_RENDER_FRAMES => execute_render_frames(stores, ctx).await,
            STAGE_MIX_AUDIO => execute_mix_audio(stores, ctx).await,
            STAGE_ENCODE_MP4 => execute_encode_mp4(stores, ctx, &outputs).await,
            STAGE_VERIFY_EXPORT => execute_verify_export(stores, ctx, &outputs).await,
            other => Err(format!("unknown stage {other}")),
        };
        let refs = match result {
            Ok(refs) => refs,
            Err(message) => {
                mark_recoverable(stores, state, name).await?;
                return Ok(PipelineOutcome::Recoverable {
                    failed_stage: name.to_string(),
                    message: scrub(&message),
                    executed,
                    reused,
                });
            }
        };
        if let Err(message) = populate_outputs(name, &refs, &mut outputs) {
            mark_recoverable(stores, state, name).await?;
            return Ok(PipelineOutcome::Recoverable {
                failed_stage: name.to_string(),
                message,
                executed,
                reused,
            });
        }
        if let Err(failure) =
            commit_stage(stores, &ctx.run_id, name, &refs, ctx.already_succeeded).await
        {
            mark_recoverable(stores, state, name).await?;
            return Ok(PipelineOutcome::Recoverable {
                failed_stage: name.to_string(),
                message: scrub(&failure.message),
                executed,
                reused,
            });
        }
        executed.push(name.to_string());
    }

    Ok(PipelineOutcome::Success {
        executed,
        reused,
        outputs: Box::new(outputs),
    })
}

async fn read_artifact_bytes(
    stores: &Stores,
    ctx: &Ctx,
    artifact: &ArtifactRef,
    what: &str,
) -> Result<Vec<u8>, Failure> {
    let auth = ReadAuthorization {
        project_id: ctx.project_id.clone(),
        run_id: Some(ctx.run_id.clone()),
    };
    stores
        .artifacts
        .read(artifact, &auth)
        .await
        .map_err(|e| Failure::storage(format!("reading {what} artifact failed: {e}")))
}

async fn finalize_success(
    stores: &Stores,
    ctx: &Ctx,
    state: &mut RunState,
    executed: Vec<String>,
    reused: Vec<String>,
    outputs: &Outputs,
) -> Result<ExitCode, Failure> {
    let mp4_ref = outputs.mp4_ref.clone().ok_or_else(|| {
        Failure::storage("successful pipeline produced no MP4 artifact".to_string())
    })?;
    let audio_ref = outputs.audio_mix_ref.clone().ok_or_else(|| {
        Failure::storage("successful pipeline produced no audio artifact".to_string())
    })?;
    let contact_ref = outputs.contact_sheet_ref.clone().ok_or_else(|| {
        Failure::storage("successful pipeline produced no contact sheet".to_string())
    })?;

    let mp4_bytes = read_artifact_bytes(stores, ctx, &mp4_ref, "encoded MP4").await?;
    let audio_bytes = read_artifact_bytes(stores, ctx, &audio_ref, "mixed audio").await?;
    let contact_bytes = read_artifact_bytes(stores, ctx, &contact_ref, "contact sheet").await?;

    let mp4_name = "the-last-drop.mp4";
    let mp4_path = ctx.output_dir.join(mp4_name);
    write_atomic(&mp4_path, &mp4_bytes)?;
    let audio_path = ctx.output_dir.join("the-last-drop-mix.wav");
    write_atomic(&audio_path, &audio_bytes)?;
    let contact_path = ctx.output_dir.join("contact-sheet.png");
    write_atomic(&contact_path, &contact_bytes)?;

    let report = Json::from_pairs(vec![
        ("run_id", Json::Str(ctx.run_id.as_str().to_string())),
        ("status", Json::Str("Succeeded".to_string())),
        ("title", Json::Str(ctx.manifest.title.clone())),
        ("project_id", Json::Str(ctx.project_id.as_str().to_string())),
        ("short_id", Json::Str(ctx.short_id.as_str().to_string())),
        ("stages_executed", names_json(&executed)),
        ("stages_reused", names_json(&reused)),
        ("frame_count", Json::num(u64::from(TARGET_FRAME_COUNT))),
        ("duration_seconds", Json::Num("15.0".to_string())),
        ("width_px", Json::num(u64::from(TARGET_WIDTH_PX))),
        ("height_px", Json::num(u64::from(TARGET_HEIGHT_PX))),
        ("fps", Json::num(u64::from(TARGET_FPS))),
        (
            "cuts",
            Json::Array(
                CUT_FRAMES
                    .iter()
                    .map(|c| Json::num(u64::from(*c)))
                    .collect(),
            ),
        ),
        ("impact_frame", Json::num(u64::from(CONTACT_FRAME))),
        ("hold_start_frame", Json::num(u64::from(HOLD_START_FRAME))),
        (
            "render_width_px",
            Json::num(u64::from(ctx.manifest.render_width_px)),
        ),
        (
            "render_height_px",
            Json::num(u64::from(ctx.manifest.render_height_px)),
        ),
        (
            "manifest_hash",
            Json::Str(ctx.manifest.manifest_hash.clone()),
        ),
        (
            "output_mp4_path",
            Json::Str(mp4_path.to_string_lossy().into_owned()),
        ),
        (
            "output_mp4_hash",
            Json::Str(mp4_ref.hash.as_str().to_string()),
        ),
        (
            "audio_mix_path",
            Json::Str(audio_path.to_string_lossy().into_owned()),
        ),
        (
            "audio_mix_hash",
            Json::Str(audio_ref.hash.as_str().to_string()),
        ),
        (
            "contact_sheet_path",
            Json::Str(contact_path.to_string_lossy().into_owned()),
        ),
        (
            "contact_sheet_hash",
            Json::Str(contact_ref.hash.as_str().to_string()),
        ),
        ("paid_calls", Json::num(0)),
        ("prompts_requested", Json::num(0)),
    ]);

    let report_name = format!("{}.run-report.json", ctx.run_id.as_str());
    let report_path = ctx.output_dir.join(&report_name);
    write_atomic(
        &report_path,
        format!("{}\n", serialize_json(&report)).as_bytes(),
    )?;

    if !ctx.already_succeeded {
        transition(stores, &ctx.run_id, RunLifecycle::Succeeded).await?;
    }
    state.failed_stage = None;
    state.output_dir = ctx.output_dir.to_string_lossy().into_owned();
    save_state(&stores.storage_dir, state)?;
    emit_json(&report);
    Ok(ExitCode::SUCCESS)
}

fn emit_recoverable_report(
    ctx_run_id: &RunId,
    failed_stage: &str,
    message: &str,
    executed: &[String],
    reused: &[String],
) -> ExitCode {
    let report = Json::from_pairs(vec![
        ("run_id", Json::Str(ctx_run_id.as_str().to_string())),
        ("status", Json::Str("RecoverableFailure".to_string())),
        ("failed_stage", Json::Str(failed_stage.to_string())),
        ("stages_executed", names_json(executed)),
        ("stages_reused", names_json(reused)),
        ("frame_count", Json::num(u64::from(TARGET_FRAME_COUNT))),
        ("duration_seconds", Json::Num("15.0".to_string())),
        ("width_px", Json::num(u64::from(TARGET_WIDTH_PX))),
        ("height_px", Json::num(u64::from(TARGET_HEIGHT_PX))),
        ("impact_frame", Json::num(u64::from(CONTACT_FRAME))),
        ("hold_start_frame", Json::num(u64::from(HOLD_START_FRAME))),
        ("paid_calls", Json::num(0)),
        ("prompts_requested", Json::num(0)),
        ("recoverable", Json::Bool(true)),
        ("can_resume", Json::Bool(true)),
        ("next_action", Json::Str("resume".to_string())),
        ("error", Json::Str(scrub(message))),
    ]);
    emit_json(&report);
    ExitCode::from(EXIT_RECOVERABLE)
}

// ---------------------------------------------------------------------------
// CLI
// ---------------------------------------------------------------------------

#[derive(Default)]
struct Cli {
    manifest: Option<String>,
    output: Option<String>,
    run_id: Option<String>,
    resume: bool,
    storage_dir: Option<String>,
    ffmpeg: Option<String>,
    ffprobe: Option<String>,
    render_width: Option<String>,
    render_height: Option<String>,
    fail_at_stage: Option<String>,
}

fn parse_cli(args: &[String]) -> Result<Cli, Failure> {
    let value_flags = [
        "manifest",
        "output",
        "run-id",
        "storage-dir",
        "ffmpeg",
        "ffprobe",
        "render-width",
        "render-height",
        "fail-at-stage",
    ];
    let mut cli = Cli::default();
    let mut seen_resume = false;
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        let Some(rest) = arg.strip_prefix("--") else {
            return Err(Failure::usage(format!(
                "unexpected argument '{arg}' (flags only; see --help)"
            )));
        };
        let (name, inline) = match rest.split_once('=') {
            Some((name, value)) => (name, Some(value.to_string())),
            None => (rest, None),
        };
        if name == "resume" {
            if seen_resume {
                return Err(Failure::usage("flag --resume given twice"));
            }
            seen_resume = true;
            cli.resume = true;
            if let Some(value) = inline {
                if value != "true" {
                    return Err(Failure::usage("flag --resume takes no value"));
                }
            }
            i += 1;
            continue;
        }
        if !value_flags.contains(&name) {
            return Err(Failure::usage(format!("unknown flag --{name}")));
        }
        let value = match inline {
            Some(value) => value,
            None => {
                i += 1;
                let next = args
                    .get(i)
                    .ok_or_else(|| Failure::usage(format!("flag --{name} needs a value")))?;
                if next.starts_with("--") {
                    return Err(Failure::usage(format!("flag --{name} needs a value")));
                }
                next.clone()
            }
        };
        if value.is_empty() {
            return Err(Failure::usage(format!(
                "flag --{name} needs a non-empty value"
            )));
        }
        let slot = match name {
            "manifest" => &mut cli.manifest,
            "output" => &mut cli.output,
            "run-id" => &mut cli.run_id,
            "storage-dir" => &mut cli.storage_dir,
            "ffmpeg" => &mut cli.ffmpeg,
            "ffprobe" => &mut cli.ffprobe,
            "render-width" => &mut cli.render_width,
            "render-height" => &mut cli.render_height,
            "fail-at-stage" => &mut cli.fail_at_stage,
            _ => unreachable!("flag allowlist checked above"),
        };
        if slot.is_some() {
            return Err(Failure::usage(format!("flag --{name} given twice")));
        }
        *slot = Some(value);
        i += 1;
    }
    Ok(cli)
}

fn parse_dimension(raw: &str, field: &str) -> Result<u32, Failure> {
    let value: u64 = raw
        .parse()
        .map_err(|_| Failure::usage(format!("invalid {field}: must be a positive integer")))?;
    u32_checked(value, field)
}

fn pinned_skill() -> Result<PinnedSkillRef, Failure> {
    Ok(PinnedSkillRef {
        skill_id: SKILL_ID.to_string(),
        version: SKILL_VERSION.to_string(),
        content_hash: ContentHash::new(sha256_hex(b"last-drop-production-1.0.0"))
            .map_err(|e| Failure::storage(e.to_string()))?,
    })
}

fn derive_run_id(manifest: &ProductionManifest) -> Result<RunId, Failure> {
    let material = format!(
        "{}:{}:{}",
        manifest.manifest_hash, manifest.project_id, manifest.short_id
    );
    let digest = sha256_hex(material.as_bytes());
    RunId::new(format!("run-{}", &digest[..16]))
        .map_err(|e| Failure::usage(format!("invalid derived run id: {e}")))
}

/// Entry point for the `produce` command. Never reads stdin; every path
/// ends in a structured report or a dedicated exit code.
#[allow(clippy::too_many_lines)]
pub async fn run(args: &[String]) -> ExitCode {
    if args.iter().any(|a| a == "--help" || a == "-h") {
        print!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    match run_inner(args).await {
        Ok(code) => code,
        Err(failure) => emit_failure(&failure),
    }
}

#[allow(clippy::too_many_lines)]
async fn run_inner(args: &[String]) -> Result<ExitCode, Failure> {
    let cli = parse_cli(args)?;

    // Render-dimension overrides (must be supplied as a pair).
    let override_dims = match (&cli.render_width, &cli.render_height) {
        (Some(w), Some(h)) => Some((
            parse_dimension(w, "render width")?,
            parse_dimension(h, "render height")?,
        )),
        (None, None) => None,
        _ => {
            return Err(Failure::usage(
                "--render-width and --render-height must be supplied together",
            ));
        }
    };
    if let Some((w, h)) = override_dims {
        validate_render_dimensions(w, h)?;
    }
    if let Some(stage) = &cli.fail_at_stage {
        if !STAGES.contains(&stage.as_str()) {
            return Err(Failure::usage(format!(
                "invalid --fail-at-stage '{stage}' (expected one of {})",
                STAGES.join(", ")
            )));
        }
    }
    if cli.resume && cli.run_id.is_none() {
        return Err(Failure::usage("--resume requires --run-id"));
    }

    // Preliminary storage resolution, matching the other production
    // commands: flag, then SLATE_STORAGE_DIR, then `.slate-storage` in
    // the working directory (so a bare `--resume --run-id <id>` from the
    // same directory finds durable state).
    let preliminary_storage = if let Some(dir) = &cli.storage_dir {
        PathBuf::from(dir)
    } else if let Ok(dir) = std::env::var("SLATE_STORAGE_DIR") {
        if dir.trim().is_empty() {
            PathBuf::from(".slate-storage")
        } else {
            PathBuf::from(dir)
        }
    } else {
        PathBuf::from(".slate-storage")
    };

    // On resume, durable state may supply the manifest/output paths.
    let mut restored_state: Option<RunState> = None;
    if cli.resume {
        let run_id_text = cli.run_id.clone().unwrap_or_default();
        // Validate the id before using it in a state-file path.
        let _ = validate_plain_id(&run_id_text, "run id")?;
        restored_state = load_state_strict(&preliminary_storage, &run_id_text)?;
    }

    let manifest_arg = cli.manifest.clone().or_else(|| {
        restored_state
            .as_ref()
            .filter(|s| !s.manifest_path.is_empty())
            .map(|s| s.manifest_path.clone())
    });
    let manifest_arg = manifest_arg.ok_or_else(|| {
        Failure::usage("missing required flag --manifest (or resume a run with durable state)")
    })?;
    let mut manifest = load_production_manifest(Path::new(&manifest_arg))?;
    if let Some((w, h)) = override_dims {
        manifest.render_width_px = w;
        manifest.render_height_px = h;
    } else if let Some(state) = &restored_state {
        // Resuming without explicit overrides keeps the render size the
        // interrupted run committed to (durable state is authoritative).
        validate_render_dimensions(state.render_width_px, state.render_height_px)?;
        manifest.render_width_px = state.render_width_px;
        manifest.render_height_px = state.render_height_px;
    }

    let output_arg = cli.output.clone().or_else(|| {
        restored_state
            .as_ref()
            .filter(|s| !s.output_dir.is_empty())
            .map(|s| s.output_dir.clone())
    });
    let output_arg = output_arg.ok_or_else(|| {
        Failure::usage("missing required flag --output (or resume a run with durable state)")
    })?;
    let output_dir = validate_output_dir(&output_arg)?;

    // Storage was already resolved above (flag, env, output dir, or the
    // default), and restored durable state was read from that location.
    let storage_dir = preliminary_storage.clone();
    let stores = Stores::open(storage_dir.clone())?;

    let project_id = ProjectId::new(manifest.project_id.clone())
        .map_err(|e| Failure::usage(format!("invalid project id: {e}")))?;
    let short_id = ShortId::new(manifest.short_id.clone())
        .map_err(|e| Failure::usage(format!("invalid short id: {e}")))?;
    let run_id = match &cli.run_id {
        Some(id) => {
            let text = validate_plain_id(id, "run id")?;
            RunId::new(text).map_err(|e| Failure::usage(format!("invalid run id: {e}")))?
        }
        None => derive_run_id(&manifest)?,
    };

    // If durable state was restored from the preliminary location but
    // the final storage dir differs, reload from the final location.
    let existing_state = match load_state_strict(&storage_dir, run_id.as_str())? {
        Some(state) => Some(state),
        None => restored_state.clone(),
    };

    // Existing run records must carry well-formed pinned state.
    let existing_record = match load_run_record(&stores, &run_id).await {
        Ok(record) => Some(record),
        Err(failure) if failure.code == EXIT_NOT_FOUND => None,
        Err(failure) => return Err(failure),
    };
    if existing_record.is_some() && existing_state.is_none() {
        return Err(Failure::usage(format!(
            "run {run_id} already exists but its persisted production state is missing or malformed; refusing to reuse it"
        )));
    }
    if let Some(existing) = &existing_state {
        if existing.manifest_hash != manifest.manifest_hash
            || existing.project_id != manifest.project_id
            || existing.short_id != manifest.short_id
        {
            return Err(Failure::usage(format!(
                "run {run_id} already exists with different pinned inputs"
            )));
        }
        if existing.render_width_px != manifest.render_width_px
            || existing.render_height_px != manifest.render_height_px
        {
            return Err(Failure::usage(format!(
                "run {run_id} already exists with different render dimensions"
            )));
        }
    }

    let ffmpeg_path = cli
        .ffmpeg
        .clone()
        .filter(|v| !v.trim().is_empty())
        .or_else(|| {
            existing_state
                .as_ref()
                .filter(|s| !s.ffmpeg_path.trim().is_empty())
                .map(|s| s.ffmpeg_path.clone())
        })
        .unwrap_or_else(|| "ffmpeg".to_string());
    let ffprobe_path = cli
        .ffprobe
        .clone()
        .filter(|v| !v.trim().is_empty())
        .or_else(|| {
            existing_state
                .as_ref()
                .filter(|s| !s.ffprobe_path.trim().is_empty())
                .map(|s| s.ffprobe_path.clone())
        })
        .unwrap_or_else(|| "ffprobe".to_string());

    let mut state = RunState {
        run_id: run_id.as_str().to_string(),
        project_id: manifest.project_id.clone(),
        short_id: manifest.short_id.clone(),
        manifest_path: manifest.manifest_path.to_string_lossy().into_owned(),
        manifest_hash: manifest.manifest_hash.clone(),
        output_dir: output_dir.to_string_lossy().into_owned(),
        render_width_px: manifest.render_width_px,
        render_height_px: manifest.render_height_px,
        ffmpeg_path: ffmpeg_path.clone(),
        ffprobe_path: ffprobe_path.clone(),
        failed_stage: existing_state.as_ref().and_then(|s| s.failed_stage.clone()),
    };

    // Create (or load) the durable run record.
    let skill = pinned_skill()?;
    let new_run = NewRun {
        run_id: run_id.clone(),
        project_id: project_id.clone(),
        short_id: short_id.clone(),
        short_revision: Revision::new(1),
        pinned_directory_revision: Revision::new(1),
        pinned_skill_refs: vec![skill],
        policy_ref: POLICY_REF.to_string(),
    };
    let record = match stores.runs.create_run(new_run).await {
        Ok(record) => record,
        Err(slate_ports::RunStoreError::Conflict { .. }) => {
            let existing = load_run_record(&stores, &run_id).await?;
            if existing.project_id() != &project_id
                || existing.short_id() != &short_id
                || existing.policy_ref() != POLICY_REF
            {
                return Err(Failure::usage(format!(
                    "run {run_id} already exists with different project, short, or policy inputs"
                )));
            }
            existing
        }
        Err(e) => return Err(Failure::storage(scrub(&e.to_string()))),
    };

    // Lifecycle gate, before any state is saved or stage executes:
    // only `Active` (dispatchable), `ResumableStop` (reopened to
    // `Active`), and `Succeeded` (idempotent read/verify/repair of an
    // already-completed run, see `commit_stage`) may proceed. Every
    // other lifecycle -- `Cancelled`, `OverageLatched`, or any future
    // non-dispatchable state -- is rejected with a typed error.
    let lifecycle = record.lifecycle();
    let already_succeeded = lifecycle == RunLifecycle::Succeeded;
    if lifecycle == RunLifecycle::ResumableStop {
        transition(&stores, &run_id, RunLifecycle::Active).await?;
    } else if lifecycle == RunLifecycle::Cancelled {
        return Err(Failure::cancelled(format!("run {run_id} is cancelled")));
    } else if lifecycle == RunLifecycle::OverageLatched {
        return Err(Failure::cancelled(format!(
            "run {run_id} is overage-latched (OverageLatched) and cannot execute production stages"
        )));
    } else if !lifecycle.is_dispatchable() && !already_succeeded {
        return Err(Failure::cancelled(format!(
            "run {run_id} in state {lifecycle:?} is not dispatchable and cannot execute production stages"
        )));
    }
    save_state(&storage_dir, &state)?;

    let ctx = Ctx {
        manifest,
        run_id: run_id.clone(),
        project_id,
        short_id,
        output_dir: output_dir.clone(),
        ffmpeg_path: PathBuf::from(ffmpeg_path),
        ffprobe_path: PathBuf::from(ffprobe_path),
        already_succeeded,
    };

    match execute_pipeline(&stores, &ctx, &mut state, cli.fail_at_stage.as_deref()).await? {
        PipelineOutcome::Success {
            executed,
            reused,
            outputs,
        } => finalize_success(&stores, &ctx, &mut state, executed, reused, &outputs).await,
        PipelineOutcome::Recoverable {
            failed_stage,
            message,
            executed,
            reused,
        } => Ok(emit_recoverable_report(
            &ctx.run_id,
            &failed_stage,
            &message,
            &executed,
            &reused,
        )),
    }
}
