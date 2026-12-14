//! Fixed three-shot *The Last Drop* benchmark without live models (SLA-84).
//!
//! Runs the fixed 360-frame scene from `fixtures/last-drop/` through the
//! three offline stages, in order:
//!
//! 1. **Animatic preview** (SLA-77): [`run_animatic_preview_auto`] must
//!    return [`PreviewDecision::AutoAdvance`] with zero blocking
//!    diagnostics before any full frame is rendered.
//! 2. **Pose & motion evaluation** (SLA-75): every absolute frame in
//!    `[0, 360)` is evaluated with [`evaluate_shot_pose`] and checked
//!    against `expected-poses.json` (bead path, contact at frame 228,
//!    petal bloom after contact, final hold over `[336, 360)`).
//! 3. **Full rendering** (SLA-67 / SLA-79): each shot is compiled with
//!    [`BlenderSceneCompiler`], then rendered frame-by-frame through
//!    [`ResumableShotRenderer`] into an [`InMemoryArtifactStore`]. Every
//!    frame is a real, decodable RGB PNG whose pixels are rasterized
//!    deterministically from the evaluated pose (bead, basin, flower
//!    bloom), so the stored `image/png` hashes are hashes of the exact
//!    bytes an encoder would consume.
//!
//! No live model provider, no `blender`, and no `ffmpeg` binary is
//! required. The same module can interrupt a run mid-shot, optionally
//! corrupt one stored blob, resume from the verified ledger (reusing
//! every intact frame), and compare the recovered 360 frames byte-for-byte
//! against a clean reference run. [`BenchmarkRunReport::frame_records`]
//! hands the ordered frames straight to the SLA-86 encoder stage.

#![forbid(unsafe_code)]

use sha2::{Digest, Sha256};
use slate_domain::{
    evaluate_sequence_pose, evaluate_shot_pose, verify_contact_gated_payoff,
    verify_left_to_right_continuity, AnimProperty, ArtifactRef, AssetDeclaration, CameraDef,
    CancellationToken, ContentHash, CoordinateSystem, Fps, FrameInterval, FrameRange, GeometryDef,
    Interpolation, Keyframe, KeyframeChannel, KeyframeValue, LightDef, LightKind, MaterialDef,
    ProjectId, Resolution, Revision, SceneNode, ShotDocument, StageId, Transform3D,
};
use slate_ports::{
    ArtifactGrant, ArtifactStore, ArtifactStoreError, FrameRecord, PutArtifact, ReadAuthorization,
    VerifiedArtifact,
};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::{Arc, Mutex};

use crate::animatic::{
    run_animatic_preview_auto, AnimaticConfig, AnimaticError, PreviewDecision, PreviewDiagnostic,
    PreviewPolicy,
};
use crate::blender_compiler::{
    to_blender_payload_json, BlenderSceneCompiler, CompiledBlenderScene, SourceAssetCatalog,
};
use crate::resumable_render::{
    FrameRangeRenderer, FrameRenderError, FrameRenderLedger, ResumableRenderError,
    ResumableShotRenderer, ShotRenderSpec, FRAME_ARTIFACT_MEDIA_TYPE,
};

/// Producing stage recorded on every benchmark frame artifact.
pub const BENCHMARK_FRAME_STAGE: &str = "benchmark-frame-render";
/// Producing stage recorded on the benchmark contact-sheet artifact.
pub const BENCHMARK_CONTACT_SHEET_STAGE: &str = "benchmark-contact-sheet";
/// Renderer profile id used unless the config overrides it.
pub const BENCHMARK_RENDERER_PROFILE: &str = "benchmark-offline-v1";
/// Target vertical resolution from the fixture storyboard (9:16).
pub const BENCHMARK_TARGET_WIDTH_PX: u32 = 1080;
/// Target vertical resolution from the fixture storyboard (9:16).
pub const BENCHMARK_TARGET_HEIGHT_PX: u32 = 1920;
/// Fixed benchmark frame rate.
pub const BENCHMARK_FPS: u32 = 24;
/// Total benchmark frames: 360 at 24 fps = 15.0 s.
pub const BENCHMARK_TOTAL_FRAMES: u32 = 360;
/// First cut frame (Shot 1 -> Shot 2).
pub const BENCHMARK_CUT_FRAMES: [u32; 2] = [120, 240];
/// Bead/basin contact frame.
pub const BENCHMARK_CONTACT_FRAME: u32 = 228;
/// First frame of the final hold (`[336, 360)`, last 24 frames = 1.0 s).
pub const BENCHMARK_HOLD_START_FRAME: u32 = 336;
/// Bead resting position in the basin, fixture coordinates (`x, y, z`).
pub const BENCHMARK_RESTING_POSITION_FIXTURE: [f64; 3] = [0.62, -0.56, 0.0];
/// Position tolerance from `expected-poses.json` (scene units).
pub const BENCHMARK_POSITION_TOLERANCE: f64 = 0.01;
/// Petal-angle tolerance from `expected-poses.json` (degrees).
pub const BENCHMARK_PETAL_TOLERANCE_DEG: f64 = 1.0;
/// Hard ceiling on one benchmark frame dimension.
pub const MAX_BENCHMARK_DIMENSION_PX: u32 = 4096;
/// Hard ceiling on pixels in one benchmark frame (1080x1920 fits inside).
pub const MAX_BENCHMARK_FRAME_PIXELS: u64 = 4_194_304;
/// Hard ceiling on decompressed scanline bytes for one frame/contact sheet.
pub const MAX_BENCHMARK_RAW_BYTES: usize = 64 * 1024 * 1024;
/// Contact-sheet sampled frames (row-major, 4 columns x 3 rows): Shot 1
/// start/mid/end, Shot 2 mid/pre-contact/contact/end, Shot 3 start/mid/
/// hold-start/final frame.
pub const BENCHMARK_CONTACT_SHEET_FRAMES: [u32; 12] =
    [0, 60, 119, 120, 180, 227, 228, 239, 240, 288, 336, 359];
/// Contact-sheet grid columns.
pub const BENCHMARK_CONTACT_SHEET_COLUMNS: u32 = 4;
/// Contact-sheet grid rows.
pub const BENCHMARK_CONTACT_SHEET_ROWS: u32 = 3;
/// Contact-sheet tile gap in pixels.
pub const BENCHMARK_CONTACT_SHEET_GAP_PX: u32 = 4;
/// Widest contact-sheet tile; larger frames are nearest-neighbour shrunk.
pub const BENCHMARK_CONTACT_SHEET_MAX_TILE_WIDTH_PX: u32 = 320;

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn content_hash(bytes: &[u8]) -> ContentHash {
    ContentHash::new(sha256_hex(bytes)).expect("sha256 hex is a valid hash")
}

fn push_field(out: &mut String, field: &str) {
    out.push_str(&field.len().to_string());
    out.push(':');
    out.push_str(field);
}

fn valid_profile(value: &str) -> bool {
    !value.trim().is_empty()
        && value.len() <= 128
        && !value
            .chars()
            .any(|c| c.is_control() || c == '\u{2028}' || c == '\u{2029}')
}

/// Every rejection of a benchmark run. Rendering never panics on bad
/// input: dimensions, ranges, and profiles are validated up front with
/// checked arithmetic.
#[derive(Debug)]
pub enum BenchmarkError {
    InvalidConfig { reason: String },
    InvalidShots { reason: String },
    Animatic { reason: String },
    PreviewBlocked { diagnostics: Vec<PreviewDiagnostic> },
    PoseVerificationFailed { failures: Vec<String> },
    BlenderCompile { reason: String },
    Render { reason: String },
    Storage { reason: String },
    InvalidPng { reason: String },
    MissingFrames { missing: Vec<u32> },
    DuplicateFrames { duplicates: Vec<u32> },
    FrameMismatch { mismatched: Vec<u32> },
}
impl fmt::Display for BenchmarkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidConfig { reason } => write!(f, "invalid benchmark config: {reason}"),
            Self::InvalidShots { reason } => write!(f, "invalid benchmark shots: {reason}"),
            Self::Animatic { reason } => write!(f, "animatic preview failed: {reason}"),
            Self::PreviewBlocked { diagnostics } => {
                write!(
                    f,
                    "animatic preview did not auto-advance ({} diagnostic(s))",
                    diagnostics.len()
                )
            }
            Self::PoseVerificationFailed { failures } => {
                write!(
                    f,
                    "pose verification failed ({} failure(s))",
                    failures.len()
                )
            }
            Self::BlenderCompile { reason } => write!(f, "blender compile failed: {reason}"),
            Self::Render { reason } => write!(f, "benchmark render failed: {reason}"),
            Self::Storage { reason } => write!(f, "benchmark storage failed: {reason}"),
            Self::InvalidPng { reason } => write!(f, "invalid benchmark PNG: {reason}"),
            Self::MissingFrames { missing } => {
                write!(f, "missing benchmark frames: {missing:?}")
            }
            Self::DuplicateFrames { duplicates } => {
                write!(f, "duplicate benchmark frames: {duplicates:?}")
            }
            Self::FrameMismatch { mismatched } => {
                write!(f, "benchmark frames differ at: {mismatched:?}")
            }
        }
    }
}
impl std::error::Error for BenchmarkError {}
impl From<AnimaticError> for BenchmarkError {
    fn from(err: AnimaticError) -> Self {
        Self::Animatic {
            reason: err.to_string(),
        }
    }
}
impl From<ResumableRenderError> for BenchmarkError {
    fn from(err: ResumableRenderError) -> Self {
        Self::Render {
            reason: err.to_string(),
        }
    }
}

/// Validated benchmark configuration. The default render size is the
/// quarter-scale 270x480 vertical canvas (same 9:16 aspect as the
/// 1080x1920 target) so the offline suite stays fast; pass
/// [`BenchmarkConfig::target_resolution`] for full-size frames.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BenchmarkConfig {
    pub width_px: u32,
    pub height_px: u32,
    pub fps: u32,
    pub renderer_profile_id: String,
    /// Recovered-run knob: fail the first attempt at this absolute frame.
    pub interrupt_at_frame: Option<u32>,
    /// Recovered-run knob: flip one stored blob byte before resuming.
    pub corrupt_frame_index: Option<u32>,
}
impl Default for BenchmarkConfig {
    fn default() -> Self {
        Self {
            width_px: 270,
            height_px: 480,
            fps: BENCHMARK_FPS,
            renderer_profile_id: BENCHMARK_RENDERER_PROFILE.to_string(),
            interrupt_at_frame: None,
            corrupt_frame_index: None,
        }
    }
}
impl BenchmarkConfig {
    /// Full storyboard resolution (1080x1920).
    pub fn target_resolution() -> Self {
        Self {
            width_px: BENCHMARK_TARGET_WIDTH_PX,
            height_px: BENCHMARK_TARGET_HEIGHT_PX,
            ..Self::default()
        }
    }
    /// Quarter-scale vertical resolution (270x480), the default.
    pub fn quarter_resolution() -> Self {
        Self::default()
    }
    pub fn validate(&self) -> Result<(), BenchmarkError> {
        let invalid = |reason: String| BenchmarkError::InvalidConfig { reason };
        if self.width_px == 0 || self.height_px == 0 {
            return Err(invalid(format!(
                "dimensions must be positive, got {}x{}",
                self.width_px, self.height_px
            )));
        }
        if self.width_px > MAX_BENCHMARK_DIMENSION_PX || self.height_px > MAX_BENCHMARK_DIMENSION_PX
        {
            return Err(invalid(format!(
                "dimensions {}x{} exceed MAX_BENCHMARK_DIMENSION_PX {MAX_BENCHMARK_DIMENSION_PX}",
                self.width_px, self.height_px
            )));
        }
        let pixels = u64::from(self.width_px)
            .checked_mul(u64::from(self.height_px))
            .ok_or_else(|| invalid("frame pixel count overflow".to_string()))?;
        if pixels > MAX_BENCHMARK_FRAME_PIXELS {
            return Err(invalid(format!(
                "frame pixels {pixels} exceed MAX_BENCHMARK_FRAME_PIXELS {MAX_BENCHMARK_FRAME_PIXELS}"
            )));
        }
        // Raw scanline bytes (filter byte + RGB per pixel) must fit the cap.
        let raw = pixels
            .checked_mul(3)
            .and_then(|rgb| u64::from(self.height_px).checked_add(rgb))
            .ok_or_else(|| invalid("frame raw size overflow".to_string()))?;
        if raw > MAX_BENCHMARK_RAW_BYTES as u64 {
            return Err(invalid("frame raw scanline size exceeds cap".to_string()));
        }
        if self.fps != BENCHMARK_FPS {
            return Err(invalid(format!(
                "benchmark fps must be {BENCHMARK_FPS}, got {}",
                self.fps
            )));
        }
        if !valid_profile(&self.renderer_profile_id) {
            return Err(invalid(
                "renderer_profile_id must be a short non-empty identifier".to_string(),
            ));
        }
        for (label, knob) in [
            ("interrupt_at_frame", self.interrupt_at_frame),
            ("corrupt_frame_index", self.corrupt_frame_index),
        ] {
            if let Some(frame) = knob {
                if frame >= BENCHMARK_TOTAL_FRAMES {
                    return Err(invalid(format!(
                        "{label} {frame} is outside [0, {BENCHMARK_TOTAL_FRAMES})"
                    )));
                }
            }
        }
        if let (Some(interrupt), Some(corrupt)) =
            (self.interrupt_at_frame, self.corrupt_frame_index)
        {
            if corrupt >= interrupt {
                return Err(invalid(format!(
                    "corrupt_frame_index {corrupt} must precede interrupt_at_frame {interrupt} so the corrupted blob was rendered before the interruption"
                )));
            }
        }
        Ok(())
    }
}

/// One shot's deterministic Blender compile summary.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompiledBenchmarkShot {
    pub shot_id: String,
    pub frame_start: i64,
    pub frame_end: i64,
    pub object_count: usize,
    pub payload_sha256: String,
    pub payload_bytes: usize,
}

/// Outcome of checking all 360 evaluated poses against the fixture.
#[derive(Clone, Debug, PartialEq)]
pub struct PoseVerificationReport {
    pub frames_checked: usize,
    pub shot_starts: Vec<i64>,
    pub cuts: Vec<u32>,
    pub contact_frame: u32,
    pub bead_at_contact_fixture: [f64; 3],
    pub bead_distance_from_rest_at_227: f64,
    pub petal_angle_at_hold_deg: f64,
    pub petal_angle_before_contact_deg: f64,
    pub max_bead_error_fixture_units: f64,
    pub max_petal_error_deg: f64,
    pub bead_monotonic_ltr: bool,
    pub final_hold_steady: bool,
    pub contact_gated: bool,
    pub failures: Vec<String>,
}
impl PoseVerificationReport {
    pub fn is_ok(&self) -> bool {
        self.failures.is_empty()
    }
}

/// One rendered benchmark frame: real PNG bytes plus its evaluated pose.
#[derive(Clone, Debug, PartialEq)]
pub struct BenchmarkFrame {
    pub frame_index: u32,
    pub shot_id: String,
    pub artifact_ref: ArtifactRef,
    pub png_bytes: Vec<u8>,
    pub width_px: u32,
    pub height_px: u32,
    /// Evaluated bead world location in v1 scene coordinates.
    pub bead_world_location: [f64; 3],
    /// Same location in fixture coordinates (`[x, z, y]` of v1).
    pub bead_position_fixture: [f64; 3],
    pub petal_opening_angle_deg: Option<f64>,
    pub at_or_after_contact: bool,
    pub in_final_hold: bool,
}

/// Structured contact-sheet artifact: PNG bytes plus tiling metadata.
#[derive(Clone, Debug, PartialEq)]
pub struct ContactSheetArtifact {
    pub artifact_ref: ArtifactRef,
    pub png_bytes: Vec<u8>,
    pub width_px: u32,
    pub height_px: u32,
    pub columns: u32,
    pub rows: u32,
    pub tile_width_px: u32,
    pub tile_height_px: u32,
    pub sampled_frame_indices: Vec<u32>,
    pub shot_labels: Vec<String>,
    pub sha256_hex: String,
}

/// Complete result of one benchmark run (clean or recovered).
#[derive(Clone, Debug, PartialEq)]
pub struct BenchmarkRunReport {
    pub width_px: u32,
    pub height_px: u32,
    pub fps: u32,
    pub frames: Vec<BenchmarkFrame>,
    pub contact_sheet: ContactSheetArtifact,
    pub compiled_shots: Vec<CompiledBenchmarkShot>,
    pub preview_decision: PreviewDecision,
    pub preview_diagnostics: Vec<PreviewDiagnostic>,
    pub pose_verification: PoseVerificationReport,
    /// Frames rendered across every attempt (resume re-renders included).
    pub rendered_attempts_total: usize,
    /// Frames reused from the ledger by final per-shot calls.
    pub reused_frame_count: usize,
    pub resumed_rendered_frames: Vec<u32>,
    pub resumed_reused_frames: Vec<u32>,
    pub interrupted_at_frame: Option<u32>,
    pub interrupted_completed_this_call: Option<usize>,
    pub healed_corrupt_frame: Option<u32>,
}
impl BenchmarkRunReport {
    pub fn frame_count(&self) -> usize {
        self.frames.len()
    }
    pub fn frame(&self, frame_index: u32) -> Option<&BenchmarkFrame> {
        self.frames.iter().find(|f| f.frame_index == frame_index)
    }
    pub fn frame_indices(&self) -> Vec<u32> {
        self.frames.iter().map(|f| f.frame_index).collect()
    }
    /// Ordered frame records for the SLA-86 encoder stage.
    pub fn frame_records(&self) -> Vec<FrameRecord> {
        self.frames
            .iter()
            .map(|f| FrameRecord {
                frame_index: f.frame_index,
                artifact_ref: f.artifact_ref.clone(),
            })
            .collect()
    }
    /// Digest over the ordered frame hashes plus the contact-sheet hash.
    pub fn digest(&self) -> String {
        let mut seed = String::new();
        for frame in &self.frames {
            push_field(&mut seed, &frame.frame_index.to_string());
            push_field(&mut seed, frame.artifact_ref.hash.as_str());
        }
        push_field(&mut seed, self.contact_sheet.sha256_hex.as_str());
        sha256_hex(seed.as_bytes())
    }
}

/// Byte-exact comparison of two benchmark runs (tolerance 0).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrameComparisonReport {
    pub left_frame_count: usize,
    pub right_frame_count: usize,
    pub compared_frames: usize,
    pub missing_in_left: Vec<u32>,
    pub missing_in_right: Vec<u32>,
    pub duplicate_in_left: Vec<u32>,
    pub duplicate_in_right: Vec<u32>,
    pub mismatched_frame_indices: Vec<u32>,
    pub contact_sheet_hash_left: String,
    pub contact_sheet_hash_right: String,
    pub contact_sheet_hashes_match: bool,
    pub byte_identical: bool,
}
impl FrameComparisonReport {
    pub fn is_identical(&self) -> bool {
        self.byte_identical
    }
}

/// Result of an interrupted (+ optionally corrupted) run resumed to
/// completion and compared against a clean reference run.
#[derive(Clone, Debug, PartialEq)]
pub struct RecoveredBenchmarkReport {
    pub clean: BenchmarkRunReport,
    pub recovered: BenchmarkRunReport,
    pub comparison: FrameComparisonReport,
    pub interrupted_at_frame: Option<u32>,
    pub healed_corrupt_frame: Option<u32>,
    pub resumed_rendered_frames: Vec<u32>,
    pub resumed_reused_frames: Vec<u32>,
}

// ---------------------------------------------------------------------------
// Fixed scene construction (fixtures/last-drop, mapped to v1 coordinates)
// ---------------------------------------------------------------------------

/// Bead keyframes from `expected-poses.json` in fixture coordinates.
pub const BENCHMARK_BEAD_KEYFRAMES_FIXTURE: [(i64, [f64; 3]); 14] = [
    (0, [-0.82, 0.62, 0.0]),
    (60, [-0.82, 0.62, 0.0]),
    (119, [-0.82, 0.62, 0.0]),
    (120, [-0.82, 0.62, 0.0]),
    (144, [-0.66, 0.56, 0.0]),
    (168, [-0.46, 0.48, 0.0]),
    (192, [-0.22, 0.38, 0.0]),
    (216, [0.08, 0.24, 0.0]),
    (222, [0.35, -0.05, 0.0]),
    (227, [0.55, -0.42, 0.0]),
    (228, BENCHMARK_RESTING_POSITION_FIXTURE),
    (240, BENCHMARK_RESTING_POSITION_FIXTURE),
    (336, BENCHMARK_RESTING_POSITION_FIXTURE),
    (359, BENCHMARK_RESTING_POSITION_FIXTURE),
];

/// Flower petal keyframes from `expected-poses.json`.
pub const BENCHMARK_PETAL_KEYFRAMES: [(i64, f64); 11] = [
    (0, 0.0),
    (119, 0.0),
    (228, 0.0),
    (239, 0.0),
    (240, 0.0),
    (264, 19.0),
    (288, 38.0),
    (312, 56.0),
    (335, 74.0),
    (336, 75.0),
    (359, 75.0),
];

fn interpolate_fixture_bead(frame: i64) -> [f64; 3] {
    let keys = BENCHMARK_BEAD_KEYFRAMES_FIXTURE;
    if frame <= keys[0].0 {
        return keys[0].1;
    }
    for pair in keys.windows(2) {
        let (f0, v0) = pair[0];
        let (f1, v1) = pair[1];
        if frame < f1 {
            let span = (f1 - f0) as f64;
            if span <= 0.0 {
                return v1;
            }
            let t = (frame - f0) as f64 / span;
            return [
                (1.0 - t) * v0[0] + t * v1[0],
                (1.0 - t) * v0[1] + t * v1[1],
                (1.0 - t) * v0[2] + t * v1[2],
            ];
        }
    }
    keys[keys.len() - 1].1
}

/// Expected bead position at an absolute frame (fixture coordinates),
/// linearly interpolated between the `expected-poses.json` keyframes.
pub fn expected_bead_position_fixture(frame: i64) -> [f64; 3] {
    interpolate_fixture_bead(frame)
}

/// Expected petal opening angle at an absolute frame (degrees).
pub fn expected_petal_angle_deg(frame: i64) -> f64 {
    let keys = BENCHMARK_PETAL_KEYFRAMES;
    if frame <= keys[0].0 {
        return keys[0].1;
    }
    for pair in keys.windows(2) {
        let (f0, v0) = pair[0];
        let (f1, v1) = pair[1];
        if frame < f1 {
            let span = (f1 - f0) as f64;
            if span <= 0.0 {
                return v1;
            }
            let t = (frame - f0) as f64 / span;
            return (1.0 - t) * v0 + t * v1;
        }
    }
    keys[keys.len() - 1].1
}

/// Fixture `[x, y, z]` -> v1 `[x, z, y]` (shot-format §1.3 mapping used by
/// the animatic fixtures: x right, y forward/depth, z up).
fn fixture_to_v1(position: [f64; 3]) -> [f64; 3] {
    [position[0], position[2], position[1]]
}

/// V1 `[x, y, z]` -> fixture `[x, z, y]`.
fn v1_to_fixture(position: [f64; 3]) -> [f64; 3] {
    [position[0], position[2], position[1]]
}

fn node(
    node_id: &str,
    asset_ref: Option<&str>,
    geometry: Option<GeometryDef>,
    material_ref: Option<&str>,
    parent: Option<&str>,
    location: [f64; 3],
    rotation: [f64; 3],
) -> SceneNode {
    SceneNode {
        node_id: node_id.to_string(),
        asset_ref: asset_ref.map(str::to_string),
        geometry,
        material_ref: material_ref.map(str::to_string),
        parent_node_id: parent.map(str::to_string),
        transform: Transform3D {
            location,
            rotation_euler_deg: rotation,
            scale: [1.0, 1.0, 1.0],
        },
    }
}

fn loc_channel(node_id: &str, mode: Interpolation, keys: &[(i64, [f64; 3])]) -> KeyframeChannel {
    KeyframeChannel {
        node_id: node_id.to_string(),
        property: AnimProperty::Location,
        interpolation_name: mode.as_str().to_string(),
        interpolation: mode,
        keyframes: keys
            .iter()
            .map(|(frame, value)| Keyframe {
                frame: *frame,
                value: KeyframeValue::Vec(value.to_vec()),
                handle_in: None,
                handle_out: None,
            })
            .collect(),
    }
}

fn petal_channel(mode: Interpolation, keys: &[(i64, f64)]) -> KeyframeChannel {
    KeyframeChannel {
        node_id: "node:flower-hub".to_string(),
        property: AnimProperty::PetalOpeningAngleDeg,
        interpolation_name: mode.as_str().to_string(),
        interpolation: mode,
        keyframes: keys
            .iter()
            .map(|(frame, value)| Keyframe {
                frame: *frame,
                value: KeyframeValue::Scalar(*value),
                handle_in: None,
                handle_out: None,
            })
            .collect(),
    }
}

fn bench_set(with_flower: bool, with_chute: bool) -> Vec<SceneNode> {
    let mut nodes = vec![node(
        "node:bench",
        None,
        Some(GeometryDef::Box {
            size: [2.6, 1.2, 0.08],
        }),
        Some("mat:gray"),
        None,
        [0.1, 0.0, -0.87],
        [0.0, 0.0, 0.0],
    )];
    if with_chute {
        nodes.push(node(
            "node:chute",
            Some("chute@2"),
            Some(GeometryDef::Box {
                size: [1.6, 0.5, 0.08],
            }),
            Some("mat:gray"),
            None,
            [-0.3, 0.0, 0.1],
            [0.0, 18.0, 0.0],
        ));
    }
    nodes.push(node(
        "node:basin",
        Some("basin@1"),
        None,
        Some("mat:gray"),
        None,
        [0.62, 0.0, -0.62],
        [0.0, 0.0, 0.0],
    ));
    nodes.push(node(
        "node:basin-floor",
        Some("basin@1"),
        Some(GeometryDef::Box {
            size: [0.64, 0.48, 0.04],
        }),
        Some("mat:gray"),
        Some("node:basin"),
        [0.0, 0.0, -0.09],
        [0.0, 0.0, 0.0],
    ));
    if with_flower {
        nodes.push(node(
            "node:flower",
            Some("flower@1"),
            None,
            Some("mat:gray"),
            None,
            [0.95, 0.0, -0.4],
            [0.0, 0.0, 0.0],
        ));
        nodes.push(node(
            "node:flower-stem",
            Some("flower@1"),
            Some(GeometryDef::Cylinder {
                radius: 0.04,
                depth: 0.85,
            }),
            Some("mat:gray"),
            Some("node:flower"),
            [0.0, 0.0, 0.0],
            [0.0, 0.0, 0.0],
        ));
        nodes.push(node(
            "node:flower-hub",
            Some("flower@1"),
            Some(GeometryDef::Sphere { radius: 0.09 }),
            Some("mat:amber"),
            Some("node:flower"),
            [0.0, 0.0, 0.46],
            [0.0, 0.0, 0.0],
        ));
    }
    nodes
}

fn bead_node() -> SceneNode {
    node(
        "node:bead",
        Some("bead@3"),
        Some(GeometryDef::Sphere { radius: 0.13 }),
        Some("mat:cobalt"),
        None,
        fixture_to_v1([-0.82, 0.62, 0.0]),
        [0.0, 0.0, 0.0],
    )
}

fn benchmark_materials() -> Vec<MaterialDef> {
    vec![
        MaterialDef {
            material_id: "mat:cobalt".to_string(),
            material_type: "principled-pbr".to_string(),
            base_color_hex: "#1E56D9".to_string(),
            roughness: 0.25,
            metallic: 0.1,
            emissive_hex: None,
            emissive_strength: None,
        },
        MaterialDef {
            material_id: "mat:gray".to_string(),
            material_type: "principled-pbr".to_string(),
            base_color_hex: "#6E737B".to_string(),
            roughness: 0.85,
            metallic: 0.2,
            emissive_hex: None,
            emissive_strength: None,
        },
        MaterialDef {
            material_id: "mat:amber".to_string(),
            material_type: "principled-pbr".to_string(),
            base_color_hex: "#E89B2D".to_string(),
            roughness: 0.45,
            metallic: 0.3,
            emissive_hex: None,
            emissive_strength: None,
        },
    ]
}

#[allow(clippy::too_many_arguments)]
fn make_benchmark_shot(
    shot_id: &str,
    start: i64,
    end: i64,
    camera_location: [f64; 3],
    camera_target: [f64; 3],
    width_px: i64,
    height_px: i64,
    nodes: Vec<SceneNode>,
    channels: Vec<KeyframeChannel>,
) -> ShotDocument {
    ShotDocument {
        schema: "slate.shot.v1".to_string(),
        schema_version: 1,
        title: Some("The Last Drop".to_string()),
        shot_id: shot_id.to_string(),
        short_ref: "short:last-drop@1".to_string(),
        project_ref: "proj:last-drop-world@1".to_string(),
        set_ref: "set:workshop-chute@1".to_string(),
        fps: BENCHMARK_FPS as i64,
        frame_interval: FrameInterval {
            start_frame: start,
            end_frame: end,
        },
        resolution: Resolution {
            width_px,
            height_px,
        },
        coordinate_system: CoordinateSystem::default(),
        asset_manifest: vec![
            AssetDeclaration {
                asset_ref: "chute@2".to_string(),
                revision: 2,
            },
            AssetDeclaration {
                asset_ref: "basin@1".to_string(),
                revision: 1,
            },
            AssetDeclaration {
                asset_ref: "bead@3".to_string(),
                revision: 3,
            },
            AssetDeclaration {
                asset_ref: "flower@1".to_string(),
                revision: 1,
            },
        ],
        materials: benchmark_materials(),
        nodes,
        lights: vec![LightDef {
            light_id: "light:key".to_string(),
            kind: LightKind::Point,
            kind_name: "point".to_string(),
            location: [1.6, -2.4, 2.2],
            rotation_euler_deg: None,
            color_hex: "#FFFFFF".to_string(),
            energy: 3.0,
            cast_shadow: true,
            angle_deg: None,
            spot_size_deg: None,
            spot_blend: None,
            size: None,
        }],
        camera: CameraDef {
            camera_id: "camera:vertical-9x16".to_string(),
            rig_ref: Some("camera:vertical-9x16@1".to_string()),
            location: camera_location,
            target: Some(camera_target),
            rotation_euler_deg: None,
            lens_mm: 35.0,
            sensor_width_mm: 36.0,
            clip_start: 0.1,
            clip_end: 100.0,
            movement: "locked-off".to_string(),
        },
        channels,
    }
}

/// Build the fixed three-shot scene at the storyboard target resolution.
pub fn build_last_drop_shots() -> Vec<ShotDocument> {
    build_last_drop_shots_at_resolution(BENCHMARK_TARGET_WIDTH_PX, BENCHMARK_TARGET_HEIGHT_PX)
        .expect("target resolution is valid")
}

/// Build the fixed three-shot scene at a chosen resolution.
/// Shot 1 `[0, 120)`: waiting bead, closed flower.
/// Shot 2 `[120, 240)`: bead rolls left-to-right, contact at 228.
/// Shot 3 `[240, 360)`: petals open to 75 degrees, held from 336.
pub fn build_last_drop_shots_at_resolution(
    width_px: u32,
    height_px: u32,
) -> Result<Vec<ShotDocument>, BenchmarkError> {
    let config = BenchmarkConfig {
        width_px,
        height_px,
        ..BenchmarkConfig::default()
    };
    config.validate()?;
    let width = i64::from(width_px);
    let height = i64::from(height_px);

    let start_v1 = fixture_to_v1([-0.82, 0.62, 0.0]);
    let rest_v1 = fixture_to_v1(BENCHMARK_RESTING_POSITION_FIXTURE);

    let mut shot1_nodes = bench_set(true, true);
    shot1_nodes.push(bead_node());
    let shot1 = make_benchmark_shot(
        "shot:1",
        0,
        120,
        [0.0, -3.4, 0.25],
        [0.0, 0.0, 0.0],
        width,
        height,
        shot1_nodes,
        vec![
            loc_channel(
                "node:bead",
                Interpolation::Constant,
                &[(0, start_v1), (119, start_v1)],
            ),
            petal_channel(Interpolation::Linear, &[(0, 0.0), (119, 0.0)]),
        ],
    );

    let mut shot2_nodes = bench_set(false, true);
    shot2_nodes.push(bead_node());
    let shot2_keys: Vec<(i64, [f64; 3])> = BENCHMARK_BEAD_KEYFRAMES_FIXTURE
        .iter()
        .filter(|(frame, _)| (120..240).contains(frame))
        .map(|(frame, pos)| (*frame, fixture_to_v1(*pos)))
        .collect();
    let shot2 = make_benchmark_shot(
        "shot:2",
        120,
        240,
        [-0.15, -3.0, 0.15],
        [0.0, 0.0, 0.0],
        width,
        height,
        shot2_nodes,
        vec![loc_channel("node:bead", Interpolation::Linear, &shot2_keys)],
    );

    let mut shot3_nodes = bench_set(true, false);
    shot3_nodes.push(bead_node());
    // The petal channel ends at its 336 hold keyframe: evaluation after
    // the last keyframe holds 75 degrees exactly for every hold frame.
    let shot3_petal_keys: Vec<(i64, f64)> = BENCHMARK_PETAL_KEYFRAMES
        .iter()
        .filter(|(frame, _)| (240..360).contains(frame) && *frame <= 336)
        .copied()
        .collect();
    let shot3 = make_benchmark_shot(
        "shot:3",
        240,
        360,
        [0.55, -2.6, -0.1],
        [0.95, 0.0, 0.06],
        width,
        height,
        shot3_nodes,
        vec![
            loc_channel(
                "node:bead",
                Interpolation::Constant,
                &[(240, rest_v1), (359, rest_v1)],
            ),
            petal_channel(Interpolation::Linear, &shot3_petal_keys),
        ],
    );

    Ok(vec![shot1, shot2, shot3])
}

/// Shot id covering an absolute frame, from the fixed cut table.
pub fn benchmark_shot_id_for_frame(frame: u32) -> Option<&'static str> {
    match frame {
        0..120 => Some("shot:1"),
        120..240 => Some("shot:2"),
        240..360 => Some("shot:3"),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Pose verification (SLA-75 stage)
// ---------------------------------------------------------------------------

fn distance(a: [f64; 3], b: [f64; 3]) -> f64 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    (dx * dx + dy * dy + dz * dz).sqrt()
}

/// Evaluate every frame in `[0, 360)` and verify the fixture contract:
/// bead keyframes within tolerance, monotonic left-to-right travel,
/// resting exactly at contact 228 (and not before), petals closed before
/// contact/bloom, 75 degrees held over `[336, 360)`, finite transforms,
/// exact coverage with cuts at 120 and 240.
pub fn verify_benchmark_poses(shots: &[ShotDocument]) -> PoseVerificationReport {
    let mut failures: Vec<String> = Vec::new();
    let mut sorted: Vec<&ShotDocument> = shots.iter().collect();
    sorted.sort_by_key(|s| s.frame_interval.start_frame);
    let shot_starts: Vec<i64> = sorted
        .iter()
        .map(|s| s.frame_interval.start_frame)
        .collect();
    let cuts: Vec<u32> = shot_starts
        .iter()
        .skip(1)
        .filter_map(|f| u32::try_from(*f).ok())
        .collect();
    if shots.len() != 3 {
        failures.push(format!("expected exactly 3 shots, got {}", shots.len()));
    }
    // Exact partition [0,360) with cuts at 120 and 240.
    let mut expected_start = 0i64;
    for shot in &sorted {
        if shot.frame_interval.start_frame != expected_start {
            failures.push(format!(
                "shot {} starts at {}, expected contiguous start {} (gap/overlap)",
                shot.shot_id, shot.frame_interval.start_frame, expected_start
            ));
        }
        expected_start = shot.frame_interval.end_frame;
    }
    if expected_start != 360 {
        failures.push(format!("shots end at {expected_start}, expected 360"));
    }
    if cuts != BENCHMARK_CUT_FRAMES.to_vec() {
        failures.push(format!(
            "cuts {cuts:?} do not equal {BENCHMARK_CUT_FRAMES:?}"
        ));
    }

    let mut frames_checked = 0usize;
    let mut bead_at_contact: Option<[f64; 3]> = None;
    let mut bead_distance_at_227 = f64::NAN;
    let mut petal_before_contact_max = 0.0f64;
    let mut petal_at_hold = f64::NAN;
    let mut max_bead_error = 0.0f64;
    let mut max_petal_error = 0.0f64;
    let mut bead_monotonic = true;
    let mut previous_bead_x: Option<f64> = None;
    let mut hold_bead: Option<[f64; 3]> = None;
    let mut hold_petal: Option<f64> = None;
    let mut final_hold_steady = true;

    for frame in 0..360i64 {
        let Some(shot) = sorted
            .iter()
            .find(|s| frame >= s.frame_interval.start_frame && frame < s.frame_interval.end_frame)
        else {
            failures.push(format!("frame {frame} is not covered by any shot"));
            continue;
        };
        let pose = match evaluate_shot_pose(shot, frame) {
            Ok(pose) => pose,
            Err(err) => {
                failures.push(format!("frame {frame} pose evaluation failed: {err}"));
                continue;
            }
        };
        frames_checked += 1;
        for node_pose in &pose.nodes {
            let finite = node_pose.transform.location.iter().all(|v| v.is_finite())
                && node_pose
                    .transform
                    .rotation_euler_deg
                    .iter()
                    .all(|v| v.is_finite())
                && node_pose.transform.scale.iter().all(|v| v.is_finite())
                && node_pose.world_location.iter().all(|v| v.is_finite());
            if !finite {
                failures.push(format!(
                    "frame {frame} node {} has a non-finite transform",
                    node_pose.node_id
                ));
            }
        }
        let bead_v1 = pose.world_location_of("node:bead");
        let Some(bead_v1) = bead_v1 else {
            failures.push(format!("frame {frame} has no bead node"));
            continue;
        };
        let bead_fixture = v1_to_fixture(bead_v1);
        let expected_bead = expected_bead_position_fixture(frame);
        let bead_error = (0..3)
            .map(|i| (bead_fixture[i] - expected_bead[i]).abs())
            .fold(0.0f64, f64::max);
        max_bead_error = max_bead_error.max(bead_error);
        if bead_error > BENCHMARK_POSITION_TOLERANCE + 1e-12 {
            failures.push(format!(
                "frame {frame} bead {bead_fixture:?} differs from expected {expected_bead:?} by {bead_error} (tolerance {})",
                BENCHMARK_POSITION_TOLERANCE
            ));
        }
        if (120..228).contains(&frame) {
            if let Some(prev_x) = previous_bead_x {
                if bead_fixture[0] <= prev_x {
                    bead_monotonic = false;
                    failures.push(format!(
                        "frame {frame} bead x {} did not increase past {prev_x} on [120, 228)",
                        bead_fixture[0]
                    ));
                }
            }
        }
        // Track x across the travel window including its first frame.
        if (120..=228).contains(&frame) {
            previous_bead_x = Some(bead_fixture[0]);
        }
        if frame == 227 {
            bead_distance_at_227 = distance(bead_fixture, BENCHMARK_RESTING_POSITION_FIXTURE);
        }
        if frame == 228 {
            bead_at_contact = Some(bead_fixture);
        }
        let petal = pose
            .petal_opening_angle_deg("node:flower-hub")
            .unwrap_or(0.0);
        if frame < 228 {
            petal_before_contact_max = petal_before_contact_max.max(petal);
        }
        let expected_petal = expected_petal_angle_deg(frame);
        let petal_error = (petal - expected_petal).abs();
        max_petal_error = max_petal_error.max(petal_error);
        if petal_error > BENCHMARK_PETAL_TOLERANCE_DEG + 1e-12 {
            failures.push(format!(
                "frame {frame} petal angle {petal} differs from expected {expected_petal} by {petal_error} (tolerance {})",
                BENCHMARK_PETAL_TOLERANCE_DEG
            ));
        }
        if frame >= 336 {
            match hold_bead {
                None => {
                    hold_bead = Some(bead_fixture);
                    hold_petal = Some(petal);
                    petal_at_hold = petal;
                }
                Some(first_bead) => {
                    if distance(bead_fixture, first_bead) > 1e-6 {
                        final_hold_steady = false;
                        failures.push(format!("frame {frame} bead moved during the final hold"));
                    }
                    if let Some(first_petal) = hold_petal {
                        if (petal - first_petal).abs() > 1e-6 {
                            final_hold_steady = false;
                            failures.push(format!("frame {frame} petal angle {petal} differs from hold angle {first_petal}"));
                        }
                    }
                }
            }
        }
    }

    if let Some(at_contact) = bead_at_contact {
        if distance(at_contact, BENCHMARK_RESTING_POSITION_FIXTURE) > BENCHMARK_POSITION_TOLERANCE {
            failures.push(format!(
                "bead at contact frame 228 is {at_contact:?}, not resting at {:?}",
                BENCHMARK_RESTING_POSITION_FIXTURE
            ));
        }
    } else {
        failures.push("frame 228 was never evaluated".to_string());
    }
    if bead_distance_at_227 <= BENCHMARK_POSITION_TOLERANCE {
        failures.push(format!(
            "bead is already within tolerance of the basin at frame 227 (distance {bead_distance_at_227}); contact must occur at 228"
        ));
    }
    if petal_before_contact_max != 0.0 {
        failures.push(format!(
            "petal angle reached {petal_before_contact_max} before contact frame 228 (cause must precede effect)"
        ));
    }
    if (petal_at_hold - 75.0).abs() > BENCHMARK_PETAL_TOLERANCE_DEG {
        failures.push(format!(
            "petal angle at hold start is {petal_at_hold}, expected 75 within tolerance"
        ));
    }

    if let Err(err) = verify_left_to_right_continuity(shots, "node:bead") {
        failures.push(format!("left-to-right continuity failed: {err}"));
    }
    if let Err(err) = verify_contact_gated_payoff(
        shots,
        i64::from(BENCHMARK_CONTACT_FRAME),
        i64::from(BENCHMARK_HOLD_START_FRAME),
        "node:flower-hub",
    ) {
        failures.push(format!("contact-gated payoff failed: {err}"));
    }

    PoseVerificationReport {
        frames_checked,
        shot_starts,
        cuts,
        contact_frame: BENCHMARK_CONTACT_FRAME,
        bead_at_contact_fixture: bead_at_contact.unwrap_or([f64::NAN; 3]),
        bead_distance_from_rest_at_227: bead_distance_at_227,
        petal_angle_at_hold_deg: petal_at_hold,
        petal_angle_before_contact_deg: petal_before_contact_max,
        max_bead_error_fixture_units: max_bead_error,
        max_petal_error_deg: max_petal_error,
        bead_monotonic_ltr: bead_monotonic,
        final_hold_steady,
        contact_gated: petal_before_contact_max == 0.0
            && (petal_at_hold - 75.0).abs() <= BENCHMARK_PETAL_TOLERANCE_DEG,
        failures,
    }
}

// ---------------------------------------------------------------------------
// PNG encode/decode (real RGB8 PNGs; zlib via miniz_oxide, already a dep)
// ---------------------------------------------------------------------------

fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

fn append_png_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let mut crc_data = Vec::with_capacity(4 + data.len());
    crc_data.extend_from_slice(kind);
    crc_data.extend_from_slice(data);
    out.extend_from_slice(&crc32_ieee(&crc_data).to_be_bytes());
}

/// Encode row-major RGB8 pixels as a valid non-interlaced PNG.
pub fn encode_rgb_png(
    width_px: u32,
    height_px: u32,
    rgb: &[u8],
) -> Result<Vec<u8>, BenchmarkError> {
    let invalid = |reason: String| BenchmarkError::InvalidPng { reason };
    if width_px == 0 || height_px == 0 {
        return Err(invalid("PNG dimensions must be positive".to_string()));
    }
    let row_bytes = usize::try_from(width_px)
        .ok()
        .and_then(|w| w.checked_mul(3))
        .ok_or_else(|| invalid("PNG row size overflow".to_string()))?;
    let expected_len = row_bytes
        .checked_mul(
            usize::try_from(height_px).map_err(|_| invalid("height overflow".to_string()))?,
        )
        .ok_or_else(|| invalid("PNG pixel buffer size overflow".to_string()))?;
    if rgb.len() != expected_len {
        return Err(invalid(format!(
            "RGB buffer is {} bytes, expected {expected_len} for {width_px}x{height_px}",
            rgb.len()
        )));
    }
    let stride = row_bytes
        .checked_add(1)
        .ok_or_else(|| invalid("scanline overflow".to_string()))?;
    let raw_len = stride
        .checked_mul(
            usize::try_from(height_px).map_err(|_| invalid("height overflow".to_string()))?,
        )
        .ok_or_else(|| invalid("scanline size overflow".to_string()))?;
    if raw_len > MAX_BENCHMARK_RAW_BYTES {
        return Err(invalid("PNG scanline data exceeds cap".to_string()));
    }
    let mut raw = Vec::with_capacity(raw_len);
    for row in rgb.chunks(row_bytes) {
        raw.push(0u8);
        raw.extend_from_slice(row);
    }
    let idat = miniz_oxide::deflate::compress_to_vec_zlib(&raw, 6);
    let mut png = Vec::from(&b"\x89PNG\r\n\x1a\n"[..]);
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width_px.to_be_bytes());
    ihdr.extend_from_slice(&height_px.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    append_png_chunk(&mut png, b"IHDR", &ihdr);
    append_png_chunk(&mut png, b"IDAT", &idat);
    append_png_chunk(&mut png, b"IEND", &[]);
    Ok(png)
}

/// Decode one of this module's RGB8 filter-0 PNGs back to RGB pixels.
pub fn decode_rgb_png(
    bytes: &[u8],
    expected_width_px: u32,
    expected_height_px: u32,
) -> Result<Vec<u8>, BenchmarkError> {
    let invalid = |reason: String| BenchmarkError::InvalidPng { reason };
    const SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    if bytes.len() < SIGNATURE.len() || bytes[..SIGNATURE.len()] != SIGNATURE {
        return Err(invalid("missing PNG signature".to_string()));
    }
    let row_bytes = usize::try_from(expected_width_px)
        .ok()
        .and_then(|w| w.checked_mul(3))
        .ok_or_else(|| invalid("row size overflow".to_string()))?;
    let stride = row_bytes
        .checked_add(1)
        .ok_or_else(|| invalid("stride overflow".to_string()))?;
    let raw_len = stride
        .checked_mul(
            usize::try_from(expected_height_px)
                .map_err(|_| invalid("height overflow".to_string()))?,
        )
        .ok_or_else(|| invalid("raw size overflow".to_string()))?;
    if raw_len > MAX_BENCHMARK_RAW_BYTES {
        return Err(invalid("PNG scanline data exceeds cap".to_string()));
    }
    let mut offset = SIGNATURE.len();
    let mut idat: Vec<u8> = Vec::new();
    let mut seen_ihdr = false;
    let mut seen_iend = false;
    while offset < bytes.len() {
        if offset + 8 > bytes.len() {
            return Err(invalid("truncated PNG chunk header".to_string()));
        }
        let length = u32::from_be_bytes([
            bytes[offset],
            bytes[offset + 1],
            bytes[offset + 2],
            bytes[offset + 3],
        ]) as usize;
        let chunk_type = &bytes[offset + 4..offset + 8];
        let data_start = offset + 8;
        let data_end = data_start
            .checked_add(length)
            .ok_or_else(|| invalid("chunk length overflow".to_string()))?;
        let crc_end = data_end
            .checked_add(4)
            .ok_or_else(|| invalid("chunk length overflow".to_string()))?;
        if crc_end > bytes.len() {
            return Err(invalid("truncated PNG chunk".to_string()));
        }
        let stored_crc = u32::from_be_bytes([
            bytes[data_end],
            bytes[data_end + 1],
            bytes[data_end + 2],
            bytes[data_end + 3],
        ]);
        if crc32_ieee(&bytes[offset + 4..data_end]) != stored_crc {
            return Err(invalid("bad CRC in PNG chunk".to_string()));
        }
        if chunk_type == b"IHDR" {
            if length != 13 {
                return Err(invalid("IHDR must have length 13".to_string()));
            }
            let width = u32::from_be_bytes([
                bytes[data_start],
                bytes[data_start + 1],
                bytes[data_start + 2],
                bytes[data_start + 3],
            ]);
            let height = u32::from_be_bytes([
                bytes[data_start + 4],
                bytes[data_start + 5],
                bytes[data_start + 6],
                bytes[data_start + 7],
            ]);
            if width != expected_width_px || height != expected_height_px {
                return Err(invalid(format!(
                    "PNG dimensions {width}x{height} do not match expected {expected_width_px}x{expected_height_px}"
                )));
            }
            if bytes[data_start + 8] != 8 || bytes[data_start + 9] != 2 {
                return Err(invalid(
                    "expected 8-bit truecolour (type 2) PNG".to_string(),
                ));
            }
            if bytes[data_start + 10] != 0
                || bytes[data_start + 11] != 0
                || bytes[data_start + 12] != 0
            {
                return Err(invalid(format!(
                    "unsupported PNG IHDR methods (compression={}, filter={}, interlace={})",
                    bytes[data_start + 10],
                    bytes[data_start + 11],
                    bytes[data_start + 12]
                )));
            }
            seen_ihdr = true;
        } else if chunk_type == b"IDAT" {
            let total = idat
                .len()
                .checked_add(length)
                .ok_or_else(|| invalid("IDAT overflow".to_string()))?;
            if total > MAX_BENCHMARK_RAW_BYTES {
                return Err(invalid("IDAT data exceeds cap".to_string()));
            }
            idat.extend_from_slice(&bytes[data_start..data_end]);
        }
        offset = crc_end;
        if chunk_type == b"IEND" {
            seen_iend = true;
            break;
        }
    }
    if !seen_ihdr || !seen_iend || idat.is_empty() || offset != bytes.len() {
        return Err(invalid("incomplete PNG (IHDR/IDAT/IEND)".to_string()));
    }
    let raw = miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(&idat, raw_len)
        .map_err(|e| invalid(format!("PNG decompression failed: {e}")))?;
    if raw.len() != raw_len {
        return Err(invalid(format!(
            "scanline data is {} bytes, expected {raw_len}",
            raw.len()
        )));
    }
    let mut rgb = Vec::with_capacity(row_bytes * expected_height_px as usize);
    for row in raw.chunks(stride) {
        if row[0] != 0 {
            return Err(invalid(
                "expected filter byte 0 on every scanline".to_string(),
            ));
        }
        rgb.extend_from_slice(&row[1..]);
    }
    Ok(rgb)
}

// ---------------------------------------------------------------------------
// Deterministic rasterizer (pixels derived purely from the evaluated pose)
// ---------------------------------------------------------------------------

const COLOR_BACKGROUND: [u8; 3] = [30, 32, 40];
const COLOR_BENCH: [u8; 3] = [110, 115, 123];
const COLOR_CHUTE: [u8; 3] = [150, 155, 165];
const COLOR_BASIN: [u8; 3] = [88, 94, 124];
const COLOR_BASIN_RIM: [u8; 3] = [170, 175, 185];
const COLOR_COBALT: [u8; 3] = [30, 86, 217];
const COLOR_COBALT_LIGHT: [u8; 3] = [140, 175, 255];
const COLOR_AMBER: [u8; 3] = [232, 155, 45];
const COLOR_STEM: [u8; 3] = [110, 115, 123];
const COLOR_GAP: [u8; 3] = [12, 12, 16];

fn scene_x_to_px(x: f64, width: u32) -> i32 {
    let t = ((x + 1.35) / 2.7).clamp(0.0, 1.0);
    (t * (f64::from(width) - 1.0)).round() as i32
}

fn scene_z_to_py(z: f64, height: u32) -> i32 {
    let t = ((1.0 - z) / 2.0).clamp(0.0, 1.0);
    (t * (f64::from(height) - 1.0)).round() as i32
}

fn put_pixel(buffer: &mut [u8], width: u32, height: u32, x: i32, y: i32, color: [u8; 3]) {
    if x < 0 || y < 0 || x >= width as i32 || y >= height as i32 {
        return;
    }
    let index = (y as usize * width as usize + x as usize) * 3;
    if index + 2 < buffer.len() {
        buffer[index..index + 3].copy_from_slice(&color);
    }
}

#[allow(clippy::too_many_arguments)]
fn fill_rect(
    buffer: &mut [u8],
    width: u32,
    height: u32,
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
    color: [u8; 3],
) {
    let xa = x0.min(x1).max(0);
    let xb = x0.max(x1).min(width as i32 - 1);
    let ya = y0.min(y1).max(0);
    let yb = y0.max(y1).min(height as i32 - 1);
    for y in ya..=yb {
        for x in xa..=xb {
            put_pixel(buffer, width, height, x, y, color);
        }
    }
}

fn draw_circle(
    buffer: &mut [u8],
    width: u32,
    height: u32,
    cx: i32,
    cy: i32,
    radius: i32,
    color: [u8; 3],
) {
    let r = radius.max(1);
    for y in (cy - r)..=(cy + r) {
        for x in (cx - r)..=(cx + r) {
            let dx = x - cx;
            let dy = y - cy;
            if dx * dx + dy * dy <= r * r {
                put_pixel(buffer, width, height, x, y, color);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_line(
    buffer: &mut [u8],
    width: u32,
    height: u32,
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
    thickness: i32,
    color: [u8; 3],
) {
    let steps = ((x1 - x0).abs()).max((y1 - y0).abs()).max(1) * 2;
    let half = (thickness / 2).max(0);
    for i in 0..=steps {
        let t = f64::from(i) / f64::from(steps);
        let x = (f64::from(x0) * (1.0 - t) + f64::from(x1) * t).round() as i32;
        let y = (f64::from(y0) * (1.0 - t) + f64::from(y1) * t).round() as i32;
        fill_rect(
            buffer,
            width,
            height,
            x - half,
            y - half,
            x + half,
            y + half,
            color,
        );
    }
}

fn rasterize_pose(
    pose: &slate_domain::EvaluatedFramePose,
    width_px: u32,
    height_px: u32,
) -> Result<Vec<u8>, BenchmarkError> {
    let invalid = |reason: String| BenchmarkError::InvalidPng { reason };
    if width_px == 0 || height_px == 0 {
        return Err(invalid("frame dimensions must be positive".to_string()));
    }
    if width_px > MAX_BENCHMARK_DIMENSION_PX || height_px > MAX_BENCHMARK_DIMENSION_PX {
        return Err(invalid(format!(
            "frame dimensions {width_px}x{height_px} exceed max {MAX_BENCHMARK_DIMENSION_PX}"
        )));
    }
    let pixels = u64::from(width_px)
        .checked_mul(u64::from(height_px))
        .ok_or_else(|| invalid("pixel count overflow".to_string()))?;
    if pixels > MAX_BENCHMARK_FRAME_PIXELS {
        return Err(invalid(format!(
            "frame pixel count {pixels} exceeds max {MAX_BENCHMARK_FRAME_PIXELS}"
        )));
    }
    let len = usize::try_from(pixels)
        .ok()
        .and_then(|p| p.checked_mul(3))
        .ok_or_else(|| invalid("pixel buffer overflow".to_string()))?;
    if len > MAX_BENCHMARK_RAW_BYTES {
        return Err(invalid(format!(
            "frame buffer {len} bytes exceeds max {MAX_BENCHMARK_RAW_BYTES}"
        )));
    }
    let mut buffer = vec![0u8; len];
    // Background with a gentle deterministic vertical falloff.
    for y in 0..height_px {
        for x in 0..width_px {
            let index = (y as usize * width_px as usize + x as usize) * 3;
            buffer[index] = COLOR_BACKGROUND[0];
            buffer[index + 1] = COLOR_BACKGROUND[1];
            buffer[index + 2] = COLOR_BACKGROUND[2];
        }
    }
    // Bench slab.
    fill_rect(
        &mut buffer,
        width_px,
        height_px,
        scene_x_to_px(-1.3, width_px),
        scene_z_to_py(-0.78, height_px),
        scene_x_to_px(1.3, width_px),
        scene_z_to_py(-0.92, height_px),
        COLOR_BENCH,
    );
    // Chute (drawn only in shots that declare it).
    if pose.node("node:chute").is_some() {
        draw_line(
            &mut buffer,
            width_px,
            height_px,
            scene_x_to_px(-1.06, width_px),
            scene_z_to_py(0.35, height_px),
            scene_x_to_px(0.46, width_px),
            scene_z_to_py(-0.15, height_px),
            (height_px / 90).max(1) as i32,
            COLOR_CHUTE,
        );
    }
    // Basin: filled body with a bright rim.
    let basin_cx = scene_x_to_px(0.62, width_px);
    let basin_half_w = ((0.36 / 2.7) * f64::from(width_px)) as i32;
    let basin_top = scene_z_to_py(-0.41, height_px);
    let basin_bottom = scene_z_to_py(-0.83, height_px);
    fill_rect(
        &mut buffer,
        width_px,
        height_px,
        basin_cx - basin_half_w,
        basin_top,
        basin_cx + basin_half_w,
        basin_bottom,
        COLOR_BASIN,
    );
    fill_rect(
        &mut buffer,
        width_px,
        height_px,
        basin_cx - basin_half_w,
        basin_top,
        basin_cx + basin_half_w,
        basin_top + (height_px / 480).max(1) as i32,
        COLOR_BASIN_RIM,
    );

    // Flower + petals (absent in Shot 2, by design).
    if let Some(hub) = pose.node("node:flower-hub") {
        let hub_x = hub.world_location[0];
        let hub_z = hub.world_location[2];
        let angle = hub.petal_opening_angle_deg.unwrap_or(0.0).clamp(0.0, 75.0);
        let openness = angle / 75.0;
        let hub_px = scene_x_to_px(hub_x, width_px);
        let hub_py = scene_z_to_py(hub_z, height_px);
        draw_line(
            &mut buffer,
            width_px,
            height_px,
            scene_x_to_px(0.95, width_px),
            scene_z_to_py(-0.83, height_px),
            hub_px,
            hub_py,
            (width_px / 180).max(1) as i32,
            COLOR_STEM,
        );
        for azimuth_deg in [90.0_f64, 162.0, 234.0, 306.0, 18.0] {
            let rad = azimuth_deg.to_radians();
            let reach = 0.10 + 0.30 * openness;
            let tip_x = hub_x + rad.cos() * reach;
            let tip_z = hub_z + rad.sin() * reach * (0.35 + 0.65 * openness);
            draw_line(
                &mut buffer,
                width_px,
                height_px,
                hub_px,
                hub_py,
                scene_x_to_px(tip_x, width_px),
                scene_z_to_py(tip_z, height_px),
                (width_px / 220).max(1) as i32,
                COLOR_AMBER,
            );
            draw_circle(
                &mut buffer,
                width_px,
                height_px,
                scene_x_to_px(tip_x, width_px),
                scene_z_to_py(tip_z, height_px),
                ((width_px as f64 / 2.7) * 0.045).max(1.0) as i32,
                COLOR_AMBER,
            );
        }
        draw_circle(
            &mut buffer,
            width_px,
            height_px,
            hub_px,
            hub_py,
            ((width_px as f64 / 2.7) * 0.09).max(1.0) as i32,
            COLOR_STEM,
        );
    }

    // Bead on top.
    let bead = pose
        .world_location_of("node:bead")
        .ok_or_else(|| BenchmarkError::Render {
            reason: format!("frame {} has no bead node", pose.frame),
        })?;
    let bead_px = scene_x_to_px(bead[0], width_px);
    let bead_py = scene_z_to_py(bead[2], height_px);
    let bead_r = (((width_px as f64) / 2.7) * 0.13).max(1.0) as i32;
    draw_circle(
        &mut buffer,
        width_px,
        height_px,
        bead_px,
        bead_py,
        bead_r,
        COLOR_COBALT,
    );
    draw_circle(
        &mut buffer,
        width_px,
        height_px,
        bead_px - bead_r / 3,
        bead_py - bead_r / 3,
        (bead_r / 3).max(1),
        COLOR_COBALT_LIGHT,
    );

    // Per-shot top strip so the hard cuts at 120/240 are visible in pixels.
    let strip: [u8; 3] = match pose.shot_id.as_str() {
        "shot:1" => COLOR_BENCH,
        "shot:2" => COLOR_COBALT,
        _ => COLOR_AMBER,
    };
    let strip_h = (height_px / 160).clamp(1, 8) as i32;
    fill_rect(
        &mut buffer,
        width_px,
        height_px,
        0,
        0,
        width_px as i32 - 1,
        strip_h - 1,
        strip,
    );
    Ok(buffer)
}

/// Per-frame renderer used by the resumable pipeline: rasterizes the
/// evaluated pose for `spec`'s frame into a real PNG.
#[derive(Clone, Debug)]
pub struct BenchmarkFrameRenderer {
    pub shots: Vec<ShotDocument>,
}
#[allow(async_fn_in_trait)]
impl FrameRangeRenderer for BenchmarkFrameRenderer {
    async fn render_frame(
        &self,
        spec: &ShotRenderSpec,
        frame_index: u32,
    ) -> Result<Vec<u8>, FrameRenderError> {
        let pose = evaluate_sequence_pose(&self.shots, i64::from(frame_index))
            .map_err(|e| FrameRenderError::non_retryable(e.to_string()))?;
        let rgb = rasterize_pose(&pose, spec.width, spec.height)
            .map_err(|e| FrameRenderError::non_retryable(e.to_string()))?;
        encode_rgb_png(spec.width, spec.height, &rgb)
            .map_err(|e| FrameRenderError::non_retryable(e.to_string()))
    }
}

/// Wrapper that fails exactly once at `interrupt_at_frame`, simulating a
/// crash/interruption mid-shot for the recovered-run comparison.
#[derive(Clone, Debug)]
pub struct InterruptingFrameRenderer {
    pub inner: BenchmarkFrameRenderer,
    pub interrupt_at_frame: u32,
}
#[allow(async_fn_in_trait)]
impl FrameRangeRenderer for InterruptingFrameRenderer {
    async fn render_frame(
        &self,
        spec: &ShotRenderSpec,
        frame_index: u32,
    ) -> Result<Vec<u8>, FrameRenderError> {
        if frame_index == self.interrupt_at_frame {
            return Err(FrameRenderError::new(format!(
                "simulated interruption at frame {frame_index}"
            )));
        }
        self.inner.render_frame(spec, frame_index).await
    }
}

// ---------------------------------------------------------------------------
// In-memory content-addressed artifact store (no filesystem dependency)
// ---------------------------------------------------------------------------

struct StoredBlob {
    bytes: Vec<u8>,
    artifact_ref: ArtifactRef,
    project_id: ProjectId,
}

/// Cloneable in-memory [`ArtifactStore`] with the same semantics the
/// resumable renderer expects: content-addressed `put`, `verify` that
/// recomputes the hash (so a tampered blob is hash-mismatched, i.e.
/// corrupt), and per-project `read`/`grant` checks.
#[derive(Clone, Default)]
pub struct InMemoryArtifactStore {
    blobs: Arc<Mutex<BTreeMap<String, Vec<StoredBlob>>>>,
}
impl std::fmt::Debug for InMemoryArtifactStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InMemoryArtifactStore")
            .field("blob_count", &self.blob_count())
            .finish()
    }
}
impl InMemoryArtifactStore {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn blob_count(&self) -> usize {
        self.blobs
            .lock()
            .map(|m| m.values().map(Vec::len).sum())
            .unwrap_or(0)
    }
    pub fn contains(&self, artifact: &ArtifactRef) -> bool {
        self.blobs
            .lock()
            .map(|m| {
                m.get(artifact.hash.as_str())
                    .is_some_and(|entries| entries.iter().any(|b| b.artifact_ref == *artifact))
            })
            .unwrap_or(false)
    }
    /// Flip one stored byte so `verify` reports a hash mismatch. Returns
    /// false when the artifact is absent. Exists for recovery tests.
    pub fn corrupt_artifact(&self, artifact: &ArtifactRef) -> bool {
        let Ok(mut map) = self.blobs.lock() else {
            return false;
        };
        let Some(entries) = map.get_mut(artifact.hash.as_str()) else {
            return false;
        };
        let mut corrupted = false;
        for blob in entries.iter_mut() {
            if blob.artifact_ref == *artifact && !blob.bytes.is_empty() {
                blob.bytes[0] ^= 0xFF;
                corrupted = true;
            }
        }
        corrupted
    }
    fn lock(
        &self,
    ) -> Result<std::sync::MutexGuard<'_, BTreeMap<String, Vec<StoredBlob>>>, ArtifactStoreError>
    {
        self.blobs
            .lock()
            .map_err(|_| ArtifactStoreError::StorageFailed {
                reason: "in-memory store lock poisoned".to_string(),
            })
    }
}
#[allow(async_fn_in_trait)]
impl ArtifactStore for InMemoryArtifactStore {
    async fn put(&self, put: PutArtifact) -> Result<ArtifactRef, ArtifactStoreError> {
        let hash = content_hash(&put.content);
        let artifact_ref = ArtifactRef {
            hash: hash.clone(),
            size_bytes: put.content.len() as u64,
            media_type: put.media_type,
            producing_stage: put.grant.producing_stage,
        };
        let mut map = self.lock()?;
        let entries = map.entry(hash.as_str().to_string()).or_default();
        if let Some(existing) = entries
            .iter_mut()
            .find(|b| b.project_id == put.grant.project_id && b.artifact_ref == artifact_ref)
        {
            if sha256_hex(&existing.bytes) != hash.as_str() {
                existing.bytes = put.content;
            }
            return Ok(existing.artifact_ref.clone());
        }
        entries.push(StoredBlob {
            bytes: put.content,
            artifact_ref: artifact_ref.clone(),
            project_id: put.grant.project_id,
        });
        Ok(artifact_ref)
    }
    async fn verify(&self, artifact: &ArtifactRef) -> Result<VerifiedArtifact, ArtifactStoreError> {
        let map = self.lock()?;
        let entries =
            map.get(artifact.hash.as_str())
                .ok_or_else(|| ArtifactStoreError::NotFound {
                    hash: artifact.hash.clone(),
                })?;
        let blob = entries
            .iter()
            .find(|b| b.artifact_ref == *artifact)
            .ok_or_else(|| ArtifactStoreError::StorageFailed {
                reason: "artifact ref metadata mismatch".to_string(),
            })?;
        let actual = content_hash(&blob.bytes);
        if actual != artifact.hash {
            return Err(ArtifactStoreError::HashMismatch {
                expected: artifact.hash.clone(),
                actual,
            });
        }
        if blob.bytes.len() as u64 != artifact.size_bytes {
            return Err(ArtifactStoreError::SizeMismatch {
                expected: artifact.size_bytes,
                actual: blob.bytes.len() as u64,
            });
        }
        Ok(VerifiedArtifact {
            artifact_ref: artifact.clone(),
            size_bytes: artifact.size_bytes,
        })
    }
    async fn read(
        &self,
        artifact: &ArtifactRef,
        auth: &ReadAuthorization,
    ) -> Result<Vec<u8>, ArtifactStoreError> {
        let map = self.lock()?;
        let entries =
            map.get(artifact.hash.as_str())
                .ok_or_else(|| ArtifactStoreError::NotFound {
                    hash: artifact.hash.clone(),
                })?;
        let project_entries: Vec<&StoredBlob> = entries
            .iter()
            .filter(|b| b.project_id == auth.project_id)
            .collect();
        if project_entries.is_empty() {
            return Err(ArtifactStoreError::Unauthorized {
                hash: artifact.hash.clone(),
            });
        }
        let blob = project_entries
            .into_iter()
            .find(|b| b.artifact_ref == *artifact)
            .ok_or_else(|| ArtifactStoreError::StorageFailed {
                reason: "artifact ref metadata mismatch".to_string(),
            })?;
        if content_hash(&blob.bytes) != artifact.hash {
            return Err(ArtifactStoreError::HashMismatch {
                expected: artifact.hash.clone(),
                actual: content_hash(&blob.bytes),
            });
        }
        Ok(blob.bytes.clone())
    }
    async fn grant(
        &self,
        artifact: &ArtifactRef,
        auth: &ReadAuthorization,
    ) -> Result<ArtifactGrant, ArtifactStoreError> {
        let map = self.lock()?;
        let entries =
            map.get(artifact.hash.as_str())
                .ok_or_else(|| ArtifactStoreError::NotFound {
                    hash: artifact.hash.clone(),
                })?;
        let project_entries: Vec<&StoredBlob> = entries
            .iter()
            .filter(|b| b.project_id == auth.project_id)
            .collect();
        if project_entries.is_empty() {
            return Err(ArtifactStoreError::Unauthorized {
                hash: artifact.hash.clone(),
            });
        }
        let blob = project_entries
            .into_iter()
            .find(|b| b.artifact_ref == *artifact)
            .ok_or_else(|| ArtifactStoreError::StorageFailed {
                reason: "artifact ref metadata mismatch".to_string(),
            })?;
        Ok(ArtifactGrant {
            project_id: blob.project_id.clone(),
            hash: artifact.hash.clone(),
            run_id: auth.run_id.clone(),
            producing_stage: blob.artifact_ref.producing_stage.clone(),
        })
    }
}

// ---------------------------------------------------------------------------
// Contact sheet
// ---------------------------------------------------------------------------

/// Order check shared by the runners and the comparison: exactly the
/// indices `0..360`, each once.
pub fn validate_benchmark_frame_ordering(frames: &[BenchmarkFrame]) -> Result<(), BenchmarkError> {
    let mut seen: BTreeSet<u32> = BTreeSet::new();
    let mut duplicates: Vec<u32> = Vec::new();
    for frame in frames {
        if !seen.insert(frame.frame_index) {
            duplicates.push(frame.frame_index);
        }
    }
    if !duplicates.is_empty() {
        duplicates.sort_unstable();
        duplicates.dedup();
        return Err(BenchmarkError::DuplicateFrames { duplicates });
    }
    let missing: Vec<u32> = (0..BENCHMARK_TOTAL_FRAMES)
        .filter(|i| !seen.contains(i))
        .collect();
    if !missing.is_empty() {
        return Err(BenchmarkError::MissingFrames { missing });
    }
    if frames.len() != BENCHMARK_TOTAL_FRAMES as usize {
        return Err(BenchmarkError::MissingFrames {
            missing: (0..BENCHMARK_TOTAL_FRAMES)
                .filter(|i| !seen.contains(i))
                .collect(),
        });
    }
    Ok(())
}

fn tile_dimensions(source_width: u32, source_height: u32) -> Result<(u32, u32), BenchmarkError> {
    let invalid = |reason: String| BenchmarkError::InvalidConfig { reason };
    if source_width == 0 || source_height == 0 {
        return Err(invalid(
            "source frame dimensions must be positive".to_string(),
        ));
    }
    let tile_w = source_width.clamp(1, BENCHMARK_CONTACT_SHEET_MAX_TILE_WIDTH_PX);
    // tile_h = round(tile_w * source_h / source_w), checked.
    let numerator = u64::from(tile_w)
        .checked_mul(u64::from(source_height))
        .ok_or_else(|| invalid("contact sheet tile size overflow".to_string()))?;
    let mut tile_h = numerator / u64::from(source_width);
    if numerator % u64::from(source_width) * 2 >= u64::from(source_width) {
        tile_h += 1;
    }
    let tile_h = u32::try_from(tile_h.max(1))
        .map_err(|_| invalid("contact sheet tile height overflow".to_string()))?;
    Ok((tile_w, tile_h))
}

/// Build the deterministic 4x3 contact sheet from rendered frames.
pub fn build_contact_sheet(
    frames: &[BenchmarkFrame],
) -> Result<ContactSheetArtifact, BenchmarkError> {
    validate_benchmark_frame_ordering(frames)?;
    let by_index: BTreeMap<u32, &BenchmarkFrame> =
        frames.iter().map(|f| (f.frame_index, f)).collect();
    let first = frames.first().expect("ordering checked non-empty");
    let (tile_w, tile_h) = tile_dimensions(first.width_px, first.height_px)?;
    let gap = BENCHMARK_CONTACT_SHEET_GAP_PX;
    let sheet_axis = |count: u32, tile: u32| -> Result<u32, BenchmarkError> {
        let gaps = gap
            .checked_mul(count + 1)
            .ok_or_else(|| BenchmarkError::InvalidConfig {
                reason: "contact sheet gap overflow".to_string(),
            })?;
        count
            .checked_mul(tile)
            .and_then(|v| v.checked_add(gaps))
            .ok_or_else(|| BenchmarkError::InvalidConfig {
                reason: "contact sheet size overflow".to_string(),
            })
    };
    let sheet_w = sheet_axis(BENCHMARK_CONTACT_SHEET_COLUMNS, tile_w)?;
    let sheet_h = sheet_axis(BENCHMARK_CONTACT_SHEET_ROWS, tile_h)?;
    let sheet_pixels = u64::from(sheet_w)
        .checked_mul(u64::from(sheet_h))
        .ok_or_else(|| BenchmarkError::InvalidConfig {
            reason: "contact sheet size overflow".to_string(),
        })?;
    if sheet_pixels > 20_000_000 {
        return Err(BenchmarkError::InvalidConfig {
            reason: format!("contact sheet {sheet_w}x{sheet_h} exceeds pixel cap"),
        });
    }
    let len = usize::try_from(sheet_pixels)
        .ok()
        .and_then(|p| p.checked_mul(3))
        .ok_or_else(|| BenchmarkError::InvalidConfig {
            reason: "contact sheet buffer overflow".to_string(),
        })?;
    let mut sheet = vec![0u8; len];
    for i in (0..sheet_pixels as usize).map(|p| p * 3) {
        sheet[i] = COLOR_GAP[0];
        sheet[i + 1] = COLOR_GAP[1];
        sheet[i + 2] = COLOR_GAP[2];
    }
    let mut shot_labels: Vec<String> = Vec::new();
    for (position, frame_index) in BENCHMARK_CONTACT_SHEET_FRAMES.iter().enumerate() {
        let frame = by_index[frame_index];
        if frame.width_px != first.width_px || frame.height_px != first.height_px {
            return Err(BenchmarkError::InvalidConfig {
                reason: format!(
                    "frame {frame_index} dimensions {}x{} disagree with first frame {}x{}",
                    frame.width_px, frame.height_px, first.width_px, first.height_px
                ),
            });
        }
        let rgb = decode_rgb_png(&frame.png_bytes, frame.width_px, frame.height_px)?;
        let col = (position as u32) % BENCHMARK_CONTACT_SHEET_COLUMNS;
        let row = (position as u32) / BENCHMARK_CONTACT_SHEET_COLUMNS;
        let origin_x = gap + col * (tile_w + gap);
        let origin_y = gap + row * (tile_h + gap);
        for ty in 0..tile_h {
            let sy = (u64::from(ty) * u64::from(frame.height_px) / u64::from(tile_h)) as u32;
            for tx in 0..tile_w {
                let sx = (u64::from(tx) * u64::from(frame.width_px) / u64::from(tile_w)) as u32;
                let src = (sy as usize * frame.width_px as usize + sx as usize) * 3;
                let dst_x = origin_x + tx;
                let dst_y = origin_y + ty;
                let dst = (dst_y as usize * sheet_w as usize + dst_x as usize) * 3;
                sheet[dst] = rgb[src];
                sheet[dst + 1] = rgb[src + 1];
                sheet[dst + 2] = rgb[src + 2];
            }
        }
        shot_labels.push(
            benchmark_shot_id_for_frame(*frame_index)
                .unwrap_or("shot:?")
                .to_string(),
        );
    }
    let png_bytes = encode_rgb_png(sheet_w, sheet_h, &sheet)?;
    let hash = sha256_hex(&png_bytes);
    let artifact_ref = ArtifactRef {
        hash: content_hash(&png_bytes),
        size_bytes: png_bytes.len() as u64,
        media_type: FRAME_ARTIFACT_MEDIA_TYPE.to_string(),
        producing_stage: StageId::new(BENCHMARK_CONTACT_SHEET_STAGE.to_string())
            .expect("non-empty stage"),
    };
    Ok(ContactSheetArtifact {
        artifact_ref,
        png_bytes,
        width_px: sheet_w,
        height_px: sheet_h,
        columns: BENCHMARK_CONTACT_SHEET_COLUMNS,
        rows: BENCHMARK_CONTACT_SHEET_ROWS,
        tile_width_px: tile_w,
        tile_height_px: tile_h,
        sampled_frame_indices: BENCHMARK_CONTACT_SHEET_FRAMES.to_vec(),
        shot_labels,
        sha256_hex: hash,
    })
}

// ---------------------------------------------------------------------------
// Comparison
// ---------------------------------------------------------------------------

/// Compare two runs frame-by-frame at byte-exact tolerance 0. Missing and
/// duplicate indices are reported, never panicked on.
pub fn compare_benchmark_runs(
    left: &BenchmarkRunReport,
    right: &BenchmarkRunReport,
) -> FrameComparisonReport {
    fn index_map(frames: &[BenchmarkFrame]) -> (BTreeMap<u32, &BenchmarkFrame>, Vec<u32>) {
        let mut map: BTreeMap<u32, &BenchmarkFrame> = BTreeMap::new();
        let mut duplicates: Vec<u32> = Vec::new();
        for frame in frames {
            if map.insert(frame.frame_index, frame).is_some() {
                duplicates.push(frame.frame_index);
            }
        }
        duplicates.sort_unstable();
        duplicates.dedup();
        (map, duplicates)
    }
    let (left_map, duplicate_in_left) = index_map(&left.frames);
    let (right_map, duplicate_in_right) = index_map(&right.frames);
    let missing_in_left: Vec<u32> = (0..BENCHMARK_TOTAL_FRAMES)
        .filter(|i| !left_map.contains_key(i))
        .collect();
    let missing_in_right: Vec<u32> = (0..BENCHMARK_TOTAL_FRAMES)
        .filter(|i| !right_map.contains_key(i))
        .collect();
    let mut mismatched: Vec<u32> = Vec::new();
    let mut compared = 0usize;
    for (index, left_frame) in &left_map {
        if let Some(right_frame) = right_map.get(index) {
            compared += 1;
            let same_hash = left_frame.artifact_ref.hash == right_frame.artifact_ref.hash;
            let same_bytes = left_frame.png_bytes == right_frame.png_bytes;
            if !same_hash || !same_bytes {
                mismatched.push(*index);
            }
        }
    }
    let hashes_match = left.contact_sheet.sha256_hex == right.contact_sheet.sha256_hex;
    let byte_identical = missing_in_left.is_empty()
        && missing_in_right.is_empty()
        && duplicate_in_left.is_empty()
        && duplicate_in_right.is_empty()
        && mismatched.is_empty()
        && left.frames.len() == BENCHMARK_TOTAL_FRAMES as usize
        && right.frames.len() == BENCHMARK_TOTAL_FRAMES as usize
        && hashes_match;
    FrameComparisonReport {
        left_frame_count: left.frames.len(),
        right_frame_count: right.frames.len(),
        compared_frames: compared,
        missing_in_left,
        missing_in_right,
        duplicate_in_left,
        duplicate_in_right,
        mismatched_frame_indices: mismatched,
        contact_sheet_hash_left: left.contact_sheet.sha256_hex.clone(),
        contact_sheet_hash_right: right.contact_sheet.sha256_hex.clone(),
        contact_sheet_hashes_match: hashes_match,
        byte_identical,
    }
}

// ---------------------------------------------------------------------------
// Pipeline
// ---------------------------------------------------------------------------

fn compile_benchmark_shots(
    shots: &[ShotDocument],
) -> Result<Vec<CompiledBenchmarkShot>, BenchmarkError> {
    let mut catalog = SourceAssetCatalog::new();
    for doc in shots {
        catalog
            .hashes
            .extend(SourceAssetCatalog::from_manifest(doc).hashes);
    }
    let mut compiled = Vec::with_capacity(shots.len());
    for doc in shots {
        let scene: CompiledBlenderScene =
            BlenderSceneCompiler::compile(doc, &catalog).map_err(|e| {
                BenchmarkError::BlenderCompile {
                    reason: e.to_string(),
                }
            })?;
        let payload = to_blender_payload_json(&scene);
        compiled.push(CompiledBenchmarkShot {
            shot_id: doc.shot_id.clone(),
            frame_start: doc.frame_interval.start_frame,
            frame_end: doc.frame_interval.end_frame,
            object_count: scene.objects.len(),
            payload_sha256: sha256_hex(payload.as_bytes()),
            payload_bytes: payload.len(),
        });
    }
    Ok(compiled)
}

fn shot_render_spec(
    doc: &ShotDocument,
    compiled: &CompiledBenchmarkShot,
    config: &BenchmarkConfig,
) -> Result<ShotRenderSpec, BenchmarkError> {
    let start = u32::try_from(doc.frame_interval.start_frame).map_err(|_| {
        BenchmarkError::InvalidConfig {
            reason: format!("shot {} start frame overflow", doc.shot_id),
        }
    })?;
    let end =
        u32::try_from(doc.frame_interval.end_frame).map_err(|_| BenchmarkError::InvalidConfig {
            reason: format!("shot {} end frame overflow", doc.shot_id),
        })?;
    let scene_hash = ContentHash::new(compiled.payload_sha256.clone()).map_err(|e| {
        BenchmarkError::BlenderCompile {
            reason: format!("compiled payload hash invalid: {e}"),
        }
    })?;
    ShotRenderSpec::new(
        doc.shot_id.clone(),
        FrameRange::new(start, end).map_err(|e| BenchmarkError::InvalidConfig {
            reason: format!("shot {} frame range invalid: {e}", doc.shot_id),
        })?,
        Revision::new(1),
        config.renderer_profile_id.clone(),
        config.width_px,
        config.height_px,
        Fps::new(config.fps).map_err(|e| BenchmarkError::InvalidConfig {
            reason: format!("fps invalid: {e}"),
        })?,
        scene_hash,
    )
    .map_err(|e| BenchmarkError::InvalidConfig {
        reason: e.to_string(),
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RenderMode {
    Clean,
    Recover {
        interrupt_at: Option<u32>,
        corrupt_at: Option<u32>,
    },
}

struct RenderOutcomeData {
    frames: Vec<BenchmarkFrame>,
    rendered_attempts_total: usize,
    reused_frame_count: usize,
    resumed_rendered_frames: Vec<u32>,
    resumed_reused_frames: Vec<u32>,
    interrupted_completed_this_call: Option<usize>,
    healed_corrupt_frame: Option<u32>,
}

#[allow(clippy::too_many_arguments)]
async fn execute_render(
    shots: &[ShotDocument],
    compiled: &[CompiledBenchmarkShot],
    config: &BenchmarkConfig,
    mode: RenderMode,
) -> Result<RenderOutcomeData, BenchmarkError> {
    let store = InMemoryArtifactStore::new();
    let project_id = ProjectId::new("proj-last-drop-benchmark".to_string()).map_err(|e| {
        BenchmarkError::Storage {
            reason: e.to_string(),
        }
    })?;
    let ledger = FrameRenderLedger::new();
    let renderer =
        ResumableShotRenderer::new(store.clone(), project_id.clone(), None, ledger.clone());
    let auth = ReadAuthorization {
        project_id: project_id.clone(),
        run_id: None,
    };
    let healthy = BenchmarkFrameRenderer {
        shots: shots.to_vec(),
    };

    let mut frames_by_index: BTreeMap<u32, BenchmarkFrame> = BTreeMap::new();
    let mut rendered_attempts_total = 0usize;
    let mut reused_frame_count = 0usize;
    let mut resumed_rendered: Vec<u32> = Vec::new();
    let mut resumed_reused: Vec<u32> = Vec::new();
    let mut interrupted_completed: Option<usize> = None;
    let mut healed: Option<u32> = None;

    for (doc, compiled_shot) in shots.iter().zip(compiled.iter()) {
        let spec = shot_render_spec(doc, compiled_shot, config)?;
        let shot_start = spec.frame_range.start();
        let shot_end = spec.frame_range.end();
        let token = CancellationToken::new();
        let interrupt_here = match mode {
            RenderMode::Recover {
                interrupt_at: Some(f),
                ..
            } if f >= shot_start && f < shot_end => Some(f),
            _ => None,
        };
        let corrupt_here = match mode {
            RenderMode::Recover {
                corrupt_at: Some(f),
                ..
            } if f >= shot_start && f < shot_end => Some(f),
            _ => None,
        };

        let outcome = if interrupt_here.is_some() || corrupt_here.is_some() {
            // First attempt: interrupted (if requested) so completed
            // frames are ledgered but nothing is published.
            let first_result = if let Some(at) = interrupt_here {
                let interrupting = InterruptingFrameRenderer {
                    inner: healthy.clone(),
                    interrupt_at_frame: at,
                };
                match renderer
                    .render_shot(&spec, &interrupting, &auth, &token)
                    .await
                {
                    Ok(_) => {
                        return Err(BenchmarkError::Render {
                            reason: format!(
                                "frame {at} should have interrupted shot {}",
                                spec.shot_id
                            ),
                        })
                    }
                    Err(ResumableRenderError::RendererFailed {
                        frame_index,
                        completed_this_call,
                        ..
                    }) if frame_index == at => {
                        interrupted_completed = Some(completed_this_call);
                        rendered_attempts_total += completed_this_call;
                        Ok::<(), BenchmarkError>(())
                    }
                    Err(err) => Err(BenchmarkError::from(err)),
                }
            } else {
                match renderer.render_shot(&spec, &healthy, &auth, &token).await {
                    Ok(out) => {
                        rendered_attempts_total += out.rendered_count();
                        // Corruption is applied below, then the shot is
                        // resumed; the first outcome is discarded.
                        Ok::<(), BenchmarkError>(())
                    }
                    Err(err) => Err(BenchmarkError::from(err)),
                }
            };
            first_result?;

            if let Some(corrupt_frame) = corrupt_here {
                let entry = ledger.entry(&spec.shot_id, corrupt_frame).ok_or_else(|| {
                    BenchmarkError::Storage {
                        reason: format!("no ledger entry to corrupt at frame {corrupt_frame}"),
                    }
                })?;
                if !store.corrupt_artifact(&entry.artifact_ref) {
                    return Err(BenchmarkError::Storage {
                        reason: format!("corrupt frame {corrupt_frame} blob was absent"),
                    });
                }
                healed = Some(corrupt_frame);
            }

            let resumed = renderer
                .render_shot(&spec, &healthy, &auth, &CancellationToken::new())
                .await?;
            rendered_attempts_total += resumed.rendered_count();
            resumed_rendered.extend(resumed.rendered_frames.iter().copied());
            resumed_reused.extend(resumed.reused_frames.iter().copied());
            reused_frame_count += resumed.reused_count();
            resumed
        } else {
            let out = renderer.render_shot(&spec, &healthy, &auth, &token).await?;
            rendered_attempts_total += out.rendered_count();
            reused_frame_count += out.reused_count();
            out
        };

        for record in &outcome.published.frames {
            let bytes = store.read(&record.artifact_ref, &auth).await.map_err(|e| {
                BenchmarkError::Storage {
                    reason: format!("reading frame {} failed: {e}", record.frame_index),
                }
            })?;
            if content_hash(&bytes) != record.artifact_ref.hash {
                return Err(BenchmarkError::Storage {
                    reason: format!(
                        "frame {} bytes hash mismatch against its artifact ref",
                        record.frame_index
                    ),
                });
            }
            if record.artifact_ref.media_type != FRAME_ARTIFACT_MEDIA_TYPE {
                return Err(BenchmarkError::Storage {
                    reason: format!("frame {} is not labelled image/png", record.frame_index),
                });
            }
            let pose =
                evaluate_sequence_pose(shots, i64::from(record.frame_index)).map_err(|e| {
                    BenchmarkError::Render {
                        reason: format!("frame {} pose failed: {e}", record.frame_index),
                    }
                })?;
            let bead_v1 =
                pose.world_location_of("node:bead")
                    .ok_or_else(|| BenchmarkError::Render {
                        reason: format!("frame {} has no bead node", record.frame_index),
                    })?;
            frames_by_index.insert(
                record.frame_index,
                BenchmarkFrame {
                    frame_index: record.frame_index,
                    shot_id: pose.shot_id.clone(),
                    artifact_ref: record.artifact_ref.clone(),
                    png_bytes: bytes,
                    width_px: config.width_px,
                    height_px: config.height_px,
                    bead_world_location: bead_v1,
                    bead_position_fixture: v1_to_fixture(bead_v1),
                    petal_opening_angle_deg: pose.petal_opening_angle_deg("node:flower-hub"),
                    at_or_after_contact: record.frame_index >= BENCHMARK_CONTACT_FRAME,
                    in_final_hold: record.frame_index >= BENCHMARK_HOLD_START_FRAME,
                },
            );
        }
    }

    let frames: Vec<BenchmarkFrame> = frames_by_index.into_values().collect();
    resumed_rendered.sort_unstable();
    resumed_reused.sort_unstable();
    Ok(RenderOutcomeData {
        frames,
        rendered_attempts_total,
        reused_frame_count,
        resumed_rendered_frames: resumed_rendered,
        resumed_reused_frames: resumed_reused,
        interrupted_completed_this_call: interrupted_completed,
        healed_corrupt_frame: healed,
    })
}

async fn run_benchmark_with_shots_mode(
    shots: Vec<ShotDocument>,
    config: &BenchmarkConfig,
    mode: RenderMode,
) -> Result<BenchmarkRunReport, BenchmarkError> {
    config.validate()?;
    if shots.is_empty() {
        return Err(BenchmarkError::InvalidShots {
            reason: "at least one shot document is required".to_string(),
        });
    }
    for doc in &shots {
        doc.validate(&slate_domain::ShotValidationLimits::default())
            .map_err(|e| BenchmarkError::InvalidShots {
                reason: e.to_string(),
            })?;
    }

    // Stage 1: animatic preview must auto-advance before any rendering.
    let preview = run_animatic_preview_auto(
        &shots,
        &AnimaticConfig::default(),
        &PreviewPolicy::default(),
    )?;
    if preview.decision != PreviewDecision::AutoAdvance || !preview.diagnostics.is_empty() {
        return Err(BenchmarkError::PreviewBlocked {
            diagnostics: preview.diagnostics,
        });
    }

    // Stage 2: pose & cause-and-effect verification over all 360 frames.
    let pose_verification = verify_benchmark_poses(&shots);
    if !pose_verification.is_ok() {
        let failures = pose_verification.failures.clone();
        return Err(BenchmarkError::PoseVerificationFailed { failures });
    }

    // Stage 3: compile (SLA-67), then resumable rendering (SLA-79).
    let compiled = compile_benchmark_shots(&shots)?;
    let data = execute_render(&shots, &compiled, config, mode).await?;
    validate_benchmark_frame_ordering(&data.frames)?;
    let contact_sheet = build_contact_sheet(&data.frames)?;

    Ok(BenchmarkRunReport {
        width_px: config.width_px,
        height_px: config.height_px,
        fps: config.fps,
        frames: data.frames,
        contact_sheet,
        compiled_shots: compiled,
        preview_decision: preview.decision,
        preview_diagnostics: preview.diagnostics,
        pose_verification,
        rendered_attempts_total: data.rendered_attempts_total,
        reused_frame_count: data.reused_frame_count,
        resumed_rendered_frames: data.resumed_rendered_frames,
        resumed_reused_frames: data.resumed_reused_frames,
        interrupted_at_frame: match mode {
            RenderMode::Recover { interrupt_at, .. } => interrupt_at,
            RenderMode::Clean => None,
        },
        interrupted_completed_this_call: data.interrupted_completed_this_call,
        healed_corrupt_frame: data.healed_corrupt_frame,
    })
}

/// Run the clean three-shot benchmark: preview -> pose verification ->
/// compile -> render all 360 frames uninterrupted. Fully offline.
pub async fn run_three_shot_benchmark(
    config: &BenchmarkConfig,
) -> Result<BenchmarkRunReport, BenchmarkError> {
    let shots = build_last_drop_shots_at_resolution(config.width_px, config.height_px)?;
    run_three_shot_benchmark_with_shots(shots, config).await
}

/// Run the benchmark on caller-supplied shots (same fixed scene by
/// default; tests use this to prove preview/pose failures block render).
pub async fn run_three_shot_benchmark_with_shots(
    shots: Vec<ShotDocument>,
    config: &BenchmarkConfig,
) -> Result<BenchmarkRunReport, BenchmarkError> {
    run_benchmark_with_shots_mode(shots, config, RenderMode::Clean).await
}

/// Interrupt the run at `config.interrupt_at_frame` (optionally corrupt
/// `config.corrupt_frame_index` first), resume from the verified ledger,
/// and compare every recovered frame against a clean reference run.
/// Requires at least one of the two knobs to be set.
pub async fn run_interrupted_and_recovered_benchmark(
    config: &BenchmarkConfig,
) -> Result<RecoveredBenchmarkReport, BenchmarkError> {
    config.validate()?;
    if config.interrupt_at_frame.is_none() && config.corrupt_frame_index.is_none() {
        return Err(BenchmarkError::InvalidConfig {
            reason: "recovered run requires interrupt_at_frame and/or corrupt_frame_index"
                .to_string(),
        });
    }
    let clean = run_three_shot_benchmark(config).await?;
    let shots = build_last_drop_shots_at_resolution(config.width_px, config.height_px)?;
    let recovered = run_benchmark_with_shots_mode(
        shots,
        config,
        RenderMode::Recover {
            interrupt_at: config.interrupt_at_frame,
            corrupt_at: config.corrupt_frame_index,
        },
    )
    .await?;
    let comparison = compare_benchmark_runs(&clean, &recovered);
    if !comparison.is_identical() {
        if !comparison.missing_in_left.is_empty() || !comparison.missing_in_right.is_empty() {
            let missing = if comparison.missing_in_left.is_empty() {
                comparison.missing_in_right.clone()
            } else {
                comparison.missing_in_left.clone()
            };
            return Err(BenchmarkError::MissingFrames { missing });
        }
        if !comparison.duplicate_in_left.is_empty() || !comparison.duplicate_in_right.is_empty() {
            let mut duplicates = comparison.duplicate_in_left.clone();
            duplicates.extend(comparison.duplicate_in_right.iter().copied());
            duplicates.sort_unstable();
            duplicates.dedup();
            return Err(BenchmarkError::DuplicateFrames { duplicates });
        }
        return Err(BenchmarkError::FrameMismatch {
            mismatched: comparison.mismatched_frame_indices.clone(),
        });
        // A contact-sheet-only mismatch is caught by the comparison's
        // byte_identical flag; mismatched frames above take precedence.
    }
    Ok(RecoveredBenchmarkReport {
        resumed_rendered_frames: recovered.resumed_rendered_frames.clone(),
        resumed_reused_frames: recovered.resumed_reused_frames.clone(),
        interrupted_at_frame: recovered.interrupted_at_frame,
        healed_corrupt_frame: recovered.healed_corrupt_frame,
        clean,
        recovered,
        comparison,
    })
}
