//! Low-cost animatic and automatic preview checks (SLA-77).
//!
//! Before any final-quality render, [`generate_animatic`] deterministically
//! selects representative keyframes per shot (start / action midpoint /
//! end by default) at a downscaled preview resolution that preserves the
//! target aspect ratio, and emits a timing-preview manifest whose entries
//! are content-hashed offline artifacts — no Blender, no FFmpeg, and no
//! live model is ever required.
//!
//! [`run_animatic_preview`] then checks the preview against the shot plan
//! automatically: required subjects must be framed (projected through the
//! locked-off camera frustum in NDC), present, and behind-camera-free at
//! every representative frame; every planned shot must be covered with no
//! timing gaps; and screen-space travel of a shared moving subject must
//! not reverse across a cut inside one continuity group (the 180-degree
//! rule), unless the plan explicitly allows the flip. A clean preview
//! [`PreviewDecision::AutoAdvance`]s to the final render with no human
//! prompt; failures are structured [`PreviewDiagnostic`]s naming the exact
//! shot, frame, and subject. [`run_animatic_preview`] is a single pass: a
//! failure with retries remaining returns
//! [`PreviewDecision::RepairRequired`] so the caller can supply revised
//! documents, and [`run_animatic_preview_with_repair`] re-checks only
//! revisions supplied by its repair callback, up to `1 + max_retries`
//! attempts, before terminating as a `ResumableStop`
//! (`repair_exhausted` / `preview_failed`, mirroring
//! `docs/specs/unattended-policies.md` §6–§9: a failed preview is handled
//! as bounded repair, never an unbounded loop and never published). All
//! shots in one sequence must share one target resolution (hence one
//! preview canvas) and one `fps`, which the manifest records.

#![forbid(unsafe_code)]

use sha2::{Digest, Sha256};
use slate_domain::{
    camera_forward_axis, camera_right_axis, evaluate_shot_pose, ArtifactRef, CameraDef,
    ContentHash, EvaluatedFramePose, EvaluatedNodePose, GeometryDef, SceneNode, ScreenDirection,
    ShotDocument, StageId,
};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// Producing stage recorded on every animatic keyframe artifact.
pub const ANIMATIC_STAGE: &str = "animatic-preview";
/// Default preview height in pixels (target heights are downscaled to it).
pub const DEFAULT_PREVIEW_HEIGHT_PX: u32 = 480;
/// Hard ceiling on a preview dimension; anything larger is not low-cost.
pub const MAX_PREVIEW_DIMENSION_PX: u32 = 4096;
/// Default number of representative keyframes sampled per shot.
pub const DEFAULT_KEYFRAMES_PER_SHOT: u32 = 3;
/// Hard ceiling on representative keyframes per shot.
pub const MAX_KEYFRAMES_PER_SHOT: u32 = 64;
/// Default safe-framing margin in NDC units (0.05 = 5% of half-frame).
pub const DEFAULT_SAFE_MARGIN_NDC: f64 = 0.05;
/// Screen-space travel below this NDC delta counts as stationary.
pub const SCREEN_TRAVEL_EPSILON_NDC: f64 = 1e-6;
/// Hard ceiling on bounded preview repairs (retries after the initial
/// attempt). Larger policies are rejected so a misconfigured worker can
/// never stall in an effectively unbounded repair loop.
pub const MAX_PREVIEW_RETRIES: u32 = 16;

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn push_field(out: &mut String, field: &str) {
    out.push_str(&field.len().to_string());
    out.push(':');
    out.push_str(field);
}

fn artifact_for(seed: &str) -> ArtifactRef {
    let bytes = seed.as_bytes();
    ArtifactRef {
        hash: ContentHash::new(sha256_hex(bytes)).expect("sha256 hex is a valid hash"),
        size_bytes: bytes.len() as u64,
        media_type: "application/octet-stream".to_string(),
        producing_stage: StageId::new(ANIMATIC_STAGE.to_string()).expect("non-empty stage"),
    }
}

/// How representative keyframes are sampled inside one shot interval.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyframeSampling {
    /// Start, action midpoint, and last displayed frame (`end - 1`),
    /// deduplicated for short intervals.
    StartMidEnd,
    /// `count` evenly spaced frames from start to last displayed frame.
    Uniform { count: u32 },
}
impl KeyframeSampling {
    /// Sample frames in `[start_frame, end_frame)`.
    ///
    /// Defensive against direct callers that bypass
    /// [`AnimaticConfig::validate`]: all arithmetic is done in `i128`
    /// (an extreme span such as `[i64::MIN, i64::MAX)` cannot overflow
    /// it), results are clamped back into the interval, and a uniform
    /// count above [`MAX_KEYFRAMES_PER_SHOT`] is capped rather than
    /// allocating an unbounded number of frame entries.
    pub fn frames_for(&self, start_frame: i64, end_frame: i64) -> Vec<i64> {
        if end_frame <= start_frame {
            return Vec::new();
        }
        let last = end_frame.checked_sub(1).unwrap_or(start_frame);
        let start128 = i128::from(start_frame);
        let last128 = i128::from(last);
        let mut frames: Vec<i64> = match *self {
            Self::StartMidEnd => {
                let mid128 = start128 + (i128::from(end_frame) - start128) / 2;
                let mid = i64::try_from(mid128.min(last128)).unwrap_or(last);
                vec![start_frame, mid.min(last), last]
            }
            Self::Uniform { count } => {
                let capped = count.clamp(1, MAX_KEYFRAMES_PER_SHOT);
                let count = usize::try_from(capped).unwrap_or(1);
                if count == 1 {
                    vec![start_frame]
                } else {
                    let span = (last128 - start128) as f64;
                    (0..count)
                        .map(|i| {
                            let offset = (span * i as f64 / (count - 1) as f64).round();
                            let frame128 = (start128 + offset as i128).clamp(start128, last128);
                            i64::try_from(frame128).unwrap_or(last)
                        })
                        .collect()
                }
            }
        };
        frames.sort_unstable();
        frames.dedup();
        frames
    }
}

/// Validated low-cost preview configuration.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AnimaticConfig {
    /// Preview height in pixels; width follows the shot aspect ratio.
    pub preview_height_px: u32,
    /// Representative-keyframe sampling per shot.
    pub sampling: KeyframeSampling,
    /// Required subjects must project inside
    /// `[-1 + margin, 1 - margin]` NDC on both axes.
    pub safe_margin_ndc: f64,
}
impl Default for AnimaticConfig {
    fn default() -> Self {
        Self {
            preview_height_px: DEFAULT_PREVIEW_HEIGHT_PX,
            sampling: KeyframeSampling::StartMidEnd,
            safe_margin_ndc: DEFAULT_SAFE_MARGIN_NDC,
        }
    }
}
impl AnimaticConfig {
    pub fn validate(&self) -> Result<(), AnimaticError> {
        if self.preview_height_px == 0 || self.preview_height_px > MAX_PREVIEW_DIMENSION_PX {
            return Err(AnimaticError::InvalidConfig {
                reason: format!(
                    "preview_height_px {} is outside 1..={MAX_PREVIEW_DIMENSION_PX}",
                    self.preview_height_px
                ),
            });
        }
        if let KeyframeSampling::Uniform { count } = self.sampling {
            if count == 0 || count > MAX_KEYFRAMES_PER_SHOT {
                return Err(AnimaticError::InvalidConfig {
                    reason: format!(
                        "uniform keyframe count {count} is outside 1..={MAX_KEYFRAMES_PER_SHOT}"
                    ),
                });
            }
        }
        if !self.safe_margin_ndc.is_finite() || !(0.0..0.5).contains(&self.safe_margin_ndc) {
            return Err(AnimaticError::InvalidConfig {
                reason: format!(
                    "safe_margin_ndc {} is outside [0, 0.5)",
                    self.safe_margin_ndc
                ),
            });
        }
        Ok(())
    }
    /// Downscale `(width_px, height_px)` to the preview height, preserving
    /// aspect ratio (even dimensions, minimum 2×2).
    pub fn preview_dimensions(
        &self,
        width_px: i64,
        height_px: i64,
    ) -> Result<(u32, u32), AnimaticError> {
        if width_px <= 0 || height_px <= 0 {
            return Err(AnimaticError::InvalidConfig {
                reason: format!(
                    "target resolution {width_px}x{height_px} must be positive on both axes"
                ),
            });
        }
        let height = self.preview_height_px;
        let scaled = (f64::from(height) * width_px as f64 / height_px as f64).round();
        let width = (scaled as u32).clamp(2, MAX_PREVIEW_DIMENSION_PX);
        let width = width - width % 2;
        Ok((width.max(2), height))
    }
}

/// Bounded preview failure policy, mirroring the unattended run policy:
/// `preview_failed` is never an unbounded retry — each attempt after the
/// initial one is a bounded repair pass (`quality.repair`), and exhausting
/// the cap ends in a checkpointed `ResumableStop`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PreviewPolicy {
    /// Repairs (retries after the initial attempt) allowed before stop.
    /// Total attempts = `1 + max_retries`.
    pub max_retries: u32,
}
impl Default for PreviewPolicy {
    /// Two bounded repair passes after the initial preview attempt
    /// (three attempts total), matching the offline fixture repair caps.
    fn default() -> Self {
        Self { max_retries: 2 }
    }
}
impl PreviewPolicy {
    /// Construct a bounded policy, rejecting `max_retries` above
    /// [`MAX_PREVIEW_RETRIES`] so an unbounded value (e.g. `u32::MAX`)
    /// cannot stall a worker in a repair loop.
    pub fn new(max_retries: u32) -> Result<Self, AnimaticError> {
        Self::try_new(max_retries)
    }
    /// Alias for [`PreviewPolicy::new`]: a validated constructor.
    pub fn try_new(max_retries: u32) -> Result<Self, AnimaticError> {
        let policy = Self { max_retries };
        policy.validate()?;
        Ok(policy)
    }
    /// Validate a policy built directly via the public field (struct
    /// literal), bypassing the constructors. The preview runners call
    /// this before any attempt.
    pub fn validate(&self) -> Result<(), AnimaticError> {
        if self.max_retries > MAX_PREVIEW_RETRIES {
            return Err(AnimaticError::InvalidConfig {
                reason: format!(
                    "max_retries {} exceeds MAX_PREVIEW_RETRIES {MAX_PREVIEW_RETRIES}",
                    self.max_retries
                ),
            });
        }
        Ok(())
    }
    /// Total attempts permitted: the initial attempt plus the retries.
    pub fn max_attempts(&self) -> u32 {
        self.max_retries.saturating_add(1)
    }
}

/// Why animatic generation was refused before any rendering work.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AnimaticError {
    InvalidConfig {
        reason: String,
    },
    EmptyPlan {
        reason: String,
    },
    DuplicateShot {
        shot_id: String,
    },
    InvalidShotInterval {
        shot_id: String,
        start_frame: i64,
        end_frame: i64,
    },
}
impl fmt::Display for AnimaticError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidConfig { reason } => write!(f, "invalid animatic config: {reason}"),
            Self::EmptyPlan { reason } => write!(f, "empty animatic plan: {reason}"),
            Self::DuplicateShot { shot_id } => write!(f, "duplicate shot id in plan: {shot_id}"),
            Self::InvalidShotInterval {
                shot_id,
                start_frame,
                end_frame,
            } => write!(
                f,
                "shot {shot_id} interval [{start_frame}, {end_frame}) is empty, reversed, overflowing, or longer than the sane duration bound for its frame rate"
            ),
        }
    }
}
impl std::error::Error for AnimaticError {}

/// Normative per-shot duration ceiling in seconds (the shot-format
/// 300-second ceiling): a single shot longer than `fps * 300` frames is
/// not a sane animatic interval, however it fits in `i64`.
pub const MAX_ANIMATIC_SHOT_SECONDS: i64 = 300;

/// Checked `[start, end)` validation: `end > start`, the duration must
/// fit in `i64` (`checked_sub`, so `[i64::MIN, i64::MAX)` is rejected
/// rather than wrapping), and — when `max_duration_frames` is given —
/// the duration must not exceed that sane bound.
fn validate_frame_interval(
    shot_id: &str,
    start_frame: i64,
    end_frame: i64,
    max_duration_frames: Option<i64>,
) -> Result<(), AnimaticError> {
    let invalid = || AnimaticError::InvalidShotInterval {
        shot_id: shot_id.to_string(),
        start_frame,
        end_frame,
    };
    if end_frame <= start_frame {
        return Err(invalid());
    }
    let duration = end_frame.checked_sub(start_frame).ok_or_else(invalid)?;
    if let Some(max) = max_duration_frames {
        if duration > max {
            return Err(invalid());
        }
    }
    Ok(())
}

/// Sane per-shot frame ceiling for a document: `fps * 300` for a valid
/// frame rate, otherwise the absolute `240 * 300` ceiling.
fn max_frames_for_fps(fps: i64) -> i64 {
    if (1..=240).contains(&fps) {
        fps.checked_mul(MAX_ANIMATIC_SHOT_SECONDS)
            .unwrap_or(240 * MAX_ANIMATIC_SHOT_SECONDS)
    } else {
        240 * MAX_ANIMATIC_SHOT_SECONDS
    }
}

/// Validate one shot document's interval (checked + sane duration bound).
fn validate_shot_document_interval(doc: &ShotDocument) -> Result<(), AnimaticError> {
    validate_frame_interval(
        &doc.shot_id,
        doc.frame_interval.start_frame,
        doc.frame_interval.end_frame,
        Some(max_frames_for_fps(doc.fps)),
    )
}

/// The manifest records a single sequence-wide preview canvas and frame
/// rate, so every shot in the sequence must share them: all documents
/// must agree on the target resolution (hence on the derived preview
/// canvas, which is checked explicitly as well) and on `fps`. Mixed
/// resolutions or frame rates are rejected rather than silently
/// represented by the first shot's values. An empty slice is left to
/// the callers' empty-plan / coverage handling.
fn validate_uniform_shot_sequence(
    docs: &[ShotDocument],
    config: &AnimaticConfig,
) -> Result<(), AnimaticError> {
    let Some(first) = docs.first() else {
        return Ok(());
    };
    let (first_width, first_height) =
        config.preview_dimensions(first.resolution.width_px, first.resolution.height_px)?;
    for doc in &docs[1..] {
        if doc.resolution.width_px != first.resolution.width_px
            || doc.resolution.height_px != first.resolution.height_px
        {
            return Err(AnimaticError::InvalidConfig {
                reason: format!(
                    "shot {} target resolution {}x{} disagrees with shot {} target resolution {}x{}; all shots in one animatic sequence must share the same target resolution and preview canvas",
                    doc.shot_id,
                    doc.resolution.width_px,
                    doc.resolution.height_px,
                    first.shot_id,
                    first.resolution.width_px,
                    first.resolution.height_px
                ),
            });
        }
        let (width, height) =
            config.preview_dimensions(doc.resolution.width_px, doc.resolution.height_px)?;
        if (width, height) != (first_width, first_height) {
            return Err(AnimaticError::InvalidConfig {
                reason: format!(
                    "shot {} preview canvas {width}x{height} disagrees with shot {} preview canvas {first_width}x{first_height}; all shots in one animatic sequence must share the same preview canvas",
                    doc.shot_id, first.shot_id
                ),
            });
        }
        if doc.fps != first.fps {
            return Err(AnimaticError::InvalidConfig {
                reason: format!(
                    "shot {} fps {} disagrees with shot {} fps {}; all shots in one animatic sequence must share the same fps",
                    doc.shot_id, doc.fps, first.shot_id, first.fps
                ),
            });
        }
    }
    Ok(())
}

/// Checked `[min start, max end)` span over non-empty `intervals`:
/// `max_end.checked_sub(min_start)`, or the interval error for the shot
/// attaining `max_end` when the span overflows `i64`.
fn checked_span_total(intervals: &[(String, i64, i64)]) -> Result<i64, AnimaticError> {
    let (_, min_start, _) = intervals
        .iter()
        .min_by_key(|(_, start, _)| *start)
        .expect("caller checked non-empty");
    let (max_shot, _, max_end) = intervals
        .iter()
        .max_by_key(|(_, _, end)| *end)
        .expect("caller checked non-empty");
    max_end
        .checked_sub(*min_start)
        .ok_or_else(|| AnimaticError::InvalidShotInterval {
            shot_id: max_shot.clone(),
            start_frame: *min_start,
            end_frame: *max_end,
        })
}

/// One subject the plan requires to be framed in a shot. `subject_id` is a
/// scene `nodeId` (e.g. `node:bead`); the subject's world-space bounds —
/// itself plus its descendant geometry — are projected each keyframe.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SubjectRequirement {
    pub subject_id: String,
    /// When true, a partially cropped subject is tolerated (still never
    /// completely missing or behind the camera).
    pub allow_partial_framing: bool,
}
impl SubjectRequirement {
    pub fn required(subject_id: impl Into<String>) -> Self {
        Self {
            subject_id: subject_id.into(),
            allow_partial_framing: false,
        }
    }
    pub fn allow_partial(subject_id: impl Into<String>) -> Self {
        Self {
            subject_id: subject_id.into(),
            allow_partial_framing: true,
        }
    }
}

/// The plan-side expectation for one shot: what the preview must cover.
#[derive(Clone, Debug, PartialEq)]
pub struct PlannedShotExpectation {
    pub shot_id: String,
    pub start_frame: i64,
    pub end_frame: i64,
    pub required_subjects: Vec<SubjectRequirement>,
    /// Planned screen travel for the shot's moving subjects, if pinned.
    pub expected_screen_direction: Option<ScreenDirection>,
    /// Continuity group for the 180-degree rule (`None` = one sequence).
    pub continuity_key: Option<String>,
    /// Explicit planned flip: screen-direction reversal across the cut
    /// into this shot is intentional and not a failure.
    pub allow_direction_flip: bool,
}
impl PlannedShotExpectation {
    pub fn new(
        shot_id: impl Into<String>,
        start_frame: i64,
        end_frame: i64,
        required_subjects: Vec<SubjectRequirement>,
    ) -> Self {
        Self {
            shot_id: shot_id.into(),
            start_frame,
            end_frame,
            required_subjects,
            expected_screen_direction: None,
            continuity_key: None,
            allow_direction_flip: false,
        }
    }
}

/// The full shot plan the animatic preview is checked against.
#[derive(Clone, Debug, PartialEq)]
pub struct AnimaticPlan {
    pub shots: Vec<PlannedShotExpectation>,
}
impl AnimaticPlan {
    pub fn new(shots: Vec<PlannedShotExpectation>) -> Result<Self, AnimaticError> {
        if shots.is_empty() {
            return Err(AnimaticError::EmptyPlan {
                reason: "at least one planned shot is required".to_string(),
            });
        }
        let mut seen = BTreeSet::new();
        for shot in &shots {
            validate_frame_interval(&shot.shot_id, shot.start_frame, shot.end_frame, None)?;
            if !seen.insert(shot.shot_id.clone()) {
                return Err(AnimaticError::DuplicateShot {
                    shot_id: shot.shot_id.clone(),
                });
            }
        }
        Ok(Self { shots })
    }
    /// Derive a plan from the documents themselves: every shot, with its
    /// root asset-bearing nodes as required fully-framed subjects. Use an
    /// explicit plan when a subject may legitimately sit at the edge.
    pub fn from_documents(docs: &[ShotDocument]) -> Result<Self, AnimaticError> {
        let expectations = docs
            .iter()
            .map(|doc| {
                let subjects = doc
                    .nodes
                    .iter()
                    .filter(|n| n.parent_node_id.is_none() && n.asset_ref.is_some())
                    .map(|n| SubjectRequirement::required(n.node_id.clone()))
                    .collect();
                PlannedShotExpectation::new(
                    doc.shot_id.clone(),
                    doc.frame_interval.start_frame,
                    doc.frame_interval.end_frame,
                    subjects,
                )
            })
            .collect();
        Self::new(expectations)
    }
    fn by_id(&self, shot_id: &str) -> Option<&PlannedShotExpectation> {
        self.shots.iter().find(|s| s.shot_id == shot_id)
    }
}

/// Which automatic check failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PreviewCheckKind {
    /// Required subject bounds extend past the safe frame edge.
    CroppedSubject,
    /// Required subject is completely outside the frustum or absent.
    MissingSubject,
    /// Required subject lies behind the camera.
    BehindCamera,
    /// A planned shot has no document, or its interval differs.
    MissingShotCoverage,
    /// Shot documents leave an uncovered frame range (or overlap).
    TimingGap,
    /// Screen travel reverses across a cut or against the plan.
    ScreenDirectionReversed,
    /// Pose evaluation itself failed for the shot/frame.
    PoseEvaluationFailed,
}
impl PreviewCheckKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::CroppedSubject => "cropped_subject",
            Self::MissingSubject => "missing_subject",
            Self::BehindCamera => "behind_camera",
            Self::MissingShotCoverage => "missing_shot_coverage",
            Self::TimingGap => "timing_gap",
            Self::ScreenDirectionReversed => "screen_direction_reversed",
            Self::PoseEvaluationFailed => "pose_evaluation_failed",
        }
    }
}

/// Projected subject bounds in NDC (`[-1, 1]` on both axes).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NdcBounds {
    pub min_x: f64,
    pub max_x: f64,
    pub min_y: f64,
    pub max_y: f64,
}
impl NdcBounds {
    /// True when any bound is non-finite. A non-finite bound can never
    /// prove a subject is inside the frame.
    fn has_non_finite(&self) -> bool {
        !self.min_x.is_finite()
            || !self.max_x.is_finite()
            || !self.min_y.is_finite()
            || !self.max_y.is_finite()
    }
    /// True when every corner lies outside the frame on one shared side.
    /// Non-finite bounds count as outside: they cannot be shown framed.
    fn completely_outside(&self) -> bool {
        self.has_non_finite()
            || self.max_x < -1.0
            || self.min_x > 1.0
            || self.max_y < -1.0
            || self.min_y > 1.0
    }
    fn violates_margin(&self, margin: f64) -> bool {
        // Defensive: a non-finite or out-of-range margin (e.g. NaN, for
        // which every comparison below is false and a cropped subject
        // would silently pass) is itself a violation, as are
        // non-finite bounds.
        if !margin.is_finite() || !(0.0..0.5).contains(&margin) || self.has_non_finite() {
            return true;
        }
        self.min_x < -1.0 + margin
            || self.max_x > 1.0 - margin
            || self.min_y < -1.0 + margin
            || self.max_y > 1.0 - margin
    }
}

/// One actionable preview failure: the exact shot, check kind, frame, and
/// subject at fault, plus what was measured and how to repair it.
#[derive(Clone, Debug, PartialEq)]
pub struct PreviewDiagnostic {
    pub kind: PreviewCheckKind,
    pub shot_id: String,
    pub frame: Option<i64>,
    pub subject_id: Option<String>,
    /// Previous shot of a reversed cut transition, when applicable.
    pub previous_shot_id: Option<String>,
    pub ndc_bounds: Option<NdcBounds>,
    pub screen_delta_x: Option<f64>,
    pub message: String,
    pub repair_hint: String,
}
impl PreviewDiagnostic {
    fn new(kind: PreviewCheckKind, shot_id: &str, message: impl Into<String>) -> Self {
        Self {
            kind,
            shot_id: shot_id.to_string(),
            frame: None,
            subject_id: None,
            previous_shot_id: None,
            ndc_bounds: None,
            screen_delta_x: None,
            message: message.into(),
            repair_hint: String::new(),
        }
    }
}
impl fmt::Display for PreviewDiagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "[{}] shot {}: {}",
            self.kind.as_str(),
            self.shot_id,
            self.message
        )
    }
}

/// One rendered representative keyframe still in the animatic manifest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AnimaticKeyframe {
    pub shot_id: String,
    pub frame: i64,
    pub artifact: ArtifactRef,
    pub width: u32,
    pub height: u32,
}

/// The low-resolution timing animatic: representative keyframes covering
/// every shot, plus the low-cost preview media identity for the sequence.
#[derive(Clone, Debug, PartialEq)]
pub struct AnimaticManifest {
    pub keyframes: Vec<AnimaticKeyframe>,
    /// Artifact identifying the assembled low-resolution timing preview.
    pub timing_preview: ArtifactRef,
    pub width: u32,
    pub height: u32,
    pub fps: i64,
    /// Total planned frames covered by the sequence `[min start, max end)`.
    pub total_frames: i64,
}
impl AnimaticManifest {
    pub fn keyframes_for(&self, shot_id: &str) -> Vec<&AnimaticKeyframe> {
        self.keyframes
            .iter()
            .filter(|k| k.shot_id == shot_id)
            .collect()
    }
    pub fn shot_ids(&self) -> Vec<&str> {
        let mut ids: Vec<&str> = self.keyframes.iter().map(|k| k.shot_id.as_str()).collect();
        ids.dedup();
        ids
    }
}

/// Policy decision for one preview outcome. Mirrors the unattended
/// decision set: a clean preview advances, a failed one is bounded
/// repair, and exhaustion is a resumable stop.
#[derive(Clone, Debug, PartialEq)]
pub enum PreviewDecision {
    /// Zero blocking failures: proceed to the final-quality render.
    AutoAdvance,
    /// Preview failed; a bounded repair attempt may follow.
    RepairRequired { attempts_used: u32 },
    /// Repair cap exhausted: stop resumably, publishing nothing invalid.
    ResumableStop {
        reason_code: String,
        detail: String,
        attempts_used: u32,
        max_retries: u32,
        next_safe_operation: String,
    },
}
impl PreviewDecision {
    pub fn is_auto_advance(&self) -> bool {
        matches!(self, Self::AutoAdvance)
    }
    pub fn reason_code(&self) -> Option<&str> {
        match self {
            Self::ResumableStop { reason_code, .. } => Some(reason_code.as_str()),
            _ => None,
        }
    }
}

/// Full outcome of running the animatic preview under a policy.
#[derive(Clone, Debug, PartialEq)]
pub struct AnimaticOutcome {
    pub manifest: AnimaticManifest,
    pub diagnostics: Vec<PreviewDiagnostic>,
    pub decision: PreviewDecision,
    pub attempts_used: u32,
}
impl AnimaticOutcome {
    pub fn passed(&self) -> bool {
        self.diagnostics.is_empty()
    }
}

fn node_index<'a>(doc: &'a ShotDocument, node_id: &str) -> Option<&'a SceneNode> {
    doc.nodes.iter().find(|n| n.node_id == node_id)
}

/// Descendant node ids of `root` (including itself), via parent links.
fn subtree_ids(doc: &ShotDocument, root: &str) -> BTreeSet<String> {
    let mut members: BTreeSet<String> = BTreeSet::new();
    members.insert(root.to_string());
    loop {
        let mut grew = false;
        for node in &doc.nodes {
            if let Some(parent) = &node.parent_node_id {
                if members.contains(parent) && members.insert(node.node_id.clone()) {
                    grew = true;
                }
            }
        }
        if !grew {
            break;
        }
    }
    members
}

fn local_half_extents(geometry: &GeometryDef) -> [f64; 3] {
    match geometry {
        GeometryDef::Box { size } => [size[0] / 2.0, size[1] / 2.0, size[2] / 2.0],
        GeometryDef::Sphere { radius } => [*radius, *radius, *radius],
        GeometryDef::Cylinder { radius, depth } | GeometryDef::Cone { radius, depth } => {
            [*radius, *radius, depth / 2.0]
        }
        GeometryDef::Plane { size } => [size[0] / 2.0, size[1] / 2.0, 0.0],
        GeometryDef::Torus {
            major_radius,
            minor_radius,
        } => {
            let r = major_radius + minor_radius;
            [r, r, *minor_radius]
        }
        GeometryDef::Unsupported { .. } => [0.0, 0.0, 0.0],
    }
}

fn rotate_euler_xyz_deg(point: [f64; 3], rotation_deg: [f64; 3]) -> [f64; 3] {
    let (sx, cx) = rotation_deg[0].to_radians().sin_cos();
    let (sy, cy) = rotation_deg[1].to_radians().sin_cos();
    let (sz, cz) = rotation_deg[2].to_radians().sin_cos();
    let p = [
        point[0],
        cx * point[1] - sx * point[2],
        sx * point[1] + cx * point[2],
    ];
    let p = [cy * p[0] + sy * p[2], p[1], -sy * p[0] + cy * p[2]];
    [cz * p[0] - sz * p[1], sz * p[0] + cz * p[1], p[2]]
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

/// World-space corner points of a subject subtree at one evaluated pose.
///
/// Each local geometry corner is transformed through the node's *full*
/// ancestor world transform chain — its own local
/// `T(location) * R(rotation) * S(scale)` followed by every ancestor's
/// local transform from the immediate parent outward to the root, in
/// the same composition order `pose_evaluator` uses for
/// `world_location` (`ancestor.location + R_ancestor * (S_ancestor * p)`).
/// Using only the node's local transform around `world_location` would
/// ignore ancestor rotations and non-uniform scales and mis-frame a
/// child of a rotated/scaled parent.
fn subject_corners(
    doc: &ShotDocument,
    pose: &EvaluatedFramePose,
    subject_id: &str,
) -> Option<Vec<[f64; 3]>> {
    let members = subtree_ids(doc, subject_id);
    let evaluated_by_id: BTreeMap<&str, &EvaluatedNodePose> =
        pose.nodes.iter().map(|n| (n.node_id.as_str(), n)).collect();
    let mut corners = Vec::new();
    for node_id in &members {
        let Some(evaluated) = pose.node(node_id) else {
            continue;
        };
        let Some(declared) = node_index(doc, node_id) else {
            continue;
        };
        let half = declared
            .geometry
            .as_ref()
            .map(local_half_extents)
            .unwrap_or([0.0, 0.0, 0.0]);
        // Ancestor chain from this node outward to the root, following
        // evaluated parent links. A cycle (already a pose-evaluation
        // error) stops the walk instead of looping forever.
        let mut chain: Vec<&EvaluatedNodePose> = Vec::new();
        let mut visited: BTreeSet<&str> = BTreeSet::new();
        let mut current = Some(evaluated);
        while let Some(node_pose) = current {
            if !visited.insert(node_pose.node_id.as_str()) {
                break;
            }
            chain.push(node_pose);
            current = node_pose
                .parent_node_id
                .as_deref()
                .and_then(|parent| evaluated_by_id.get(parent).copied());
        }
        for sx in [-1.0, 1.0] {
            for sy in [-1.0, 1.0] {
                for sz in [-1.0, 1.0] {
                    let mut point = [sx * half[0], sy * half[1], sz * half[2]];
                    for ancestor in &chain {
                        let scaled = [
                            point[0] * ancestor.transform.scale[0],
                            point[1] * ancestor.transform.scale[1],
                            point[2] * ancestor.transform.scale[2],
                        ];
                        let rotated =
                            rotate_euler_xyz_deg(scaled, ancestor.transform.rotation_euler_deg);
                        point = [
                            ancestor.transform.location[0] + rotated[0],
                            ancestor.transform.location[1] + rotated[1],
                            ancestor.transform.location[2] + rotated[2],
                        ];
                    }
                    corners.push(point);
                }
            }
        }
    }
    if corners.is_empty() {
        None
    } else {
        Some(corners)
    }
}

struct CameraProjection {
    location: [f64; 3],
    forward: [f64; 3],
    right: [f64; 3],
    up: [f64; 3],
    tan_h: f64,
    tan_v: f64,
    clip_start: f64,
    clip_end: f64,
}

fn camera_projection(doc: &ShotDocument) -> Result<CameraProjection, String> {
    let camera: &CameraDef = &doc.camera;
    if doc.resolution.width_px == 0 || doc.resolution.height_px == 0 {
        return Err("resolution dimensions must be non-zero".to_string());
    }
    if !camera.location.iter().all(|v| v.is_finite()) {
        return Err("camera location must be finite".to_string());
    }
    if !camera.lens_mm.is_finite() || camera.lens_mm <= 0.0 {
        return Err(format!(
            "camera lens_mm must be finite and > 0 (got {})",
            camera.lens_mm
        ));
    }
    if !camera.sensor_width_mm.is_finite() || camera.sensor_width_mm <= 0.0 {
        return Err(format!(
            "camera sensor_width_mm must be finite and > 0 (got {})",
            camera.sensor_width_mm
        ));
    }
    if !camera.clip_start.is_finite() || camera.clip_start <= 0.0 {
        return Err(format!(
            "camera clip_start must be finite and > 0 (got {})",
            camera.clip_start
        ));
    }
    if !camera.clip_end.is_finite() || camera.clip_end <= camera.clip_start {
        return Err(format!(
            "camera clip_end ({}) must be finite and > clip_start ({})",
            camera.clip_end, camera.clip_start
        ));
    }
    let forward = camera_forward_axis(camera).map_err(|e| e.to_string())?;
    let right = camera_right_axis(camera).map_err(|e| e.to_string())?;
    let up = cross(right, forward);
    let aspect = doc.resolution.width_px as f64 / doc.resolution.height_px as f64;
    let tan_h = camera.sensor_width_mm / (2.0 * camera.lens_mm);
    let tan_v = tan_h / aspect;
    if !tan_h.is_finite() || tan_h <= 0.0 || !tan_v.is_finite() || tan_v <= 0.0 {
        return Err("camera projection half-angles must be finite and > 0".to_string());
    }
    Ok(CameraProjection {
        location: camera.location,
        forward,
        right,
        up,
        tan_h,
        tan_v,
        clip_start: camera.clip_start,
        clip_end: camera.clip_end,
    })
}

/// Project one world point to `(ndc_x, ndc_y, depth)`.
fn project(projection: &CameraProjection, point: [f64; 3]) -> (f64, f64, f64) {
    let rel = [
        point[0] - projection.location[0],
        point[1] - projection.location[1],
        point[2] - projection.location[2],
    ];
    let depth = dot(rel, projection.forward);
    let x = dot(rel, projection.right) / (depth * projection.tan_h);
    let y = dot(rel, projection.up) / (depth * projection.tan_v);
    (x, y, depth)
}

enum Framing {
    Visible {
        bounds: NdcBounds,
        center_ndc_x: f64,
        /// Some corner is behind the camera or closer than
        /// `clip_start` (the near plane clips part of the subject).
        near_clipped: bool,
        /// Some corner lies beyond `clip_end`.
        far_clipped: bool,
    },
    BehindCamera,
}

fn frame_subject(projection: &CameraProjection, corners: &[[f64; 3]]) -> Framing {
    let clip_end_valid =
        projection.clip_end.is_finite() && projection.clip_end > projection.clip_start;
    let mut any_in_front = false;
    let mut near_clipped = false;
    let mut far_clipped = false;
    let mut min_x = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    let mut sum_x = 0.0;
    let mut projected = 0usize;
    for corner in corners {
        let (x, y, depth) = project(projection, *corner);
        if !depth.is_finite() || depth <= 0.0 || depth < projection.clip_start {
            // Behind the camera or clipped by the near plane. Tracked,
            // not silently dropped: a partly near-clipped subject must
            // never pass as cleanly framed on its remaining corners.
            near_clipped = true;
            continue;
        }
        if clip_end_valid && depth > projection.clip_end {
            far_clipped = true;
            continue;
        }
        if !x.is_finite() || !y.is_finite() {
            near_clipped = true;
            continue;
        }
        any_in_front = true;
        min_x = min_x.min(x);
        max_x = max_x.max(x);
        min_y = min_y.min(y);
        max_y = max_y.max(y);
        sum_x += x;
        projected += 1;
    }
    if !any_in_front {
        return Framing::BehindCamera;
    }
    Framing::Visible {
        bounds: NdcBounds {
            min_x,
            max_x,
            min_y,
            max_y,
        },
        center_ndc_x: sum_x / projected as f64,
        near_clipped,
        far_clipped,
    }
}

fn push_f64_bits(out: &mut String, value: f64) {
    push_field(out, &value.to_bits().to_string());
}

fn push_vec3_bits(out: &mut String, value: [f64; 3]) {
    for component in value {
        push_f64_bits(out, component);
    }
}

fn push_opt_vec3_bits(out: &mut String, value: Option<[f64; 3]>) {
    match value {
        Some(vec3) => {
            push_field(out, "some");
            push_vec3_bits(out, vec3);
        }
        None => push_field(out, "none"),
    }
}

fn push_opt_f64_bits(out: &mut String, value: Option<f64>) {
    match value {
        Some(scalar) => {
            push_field(out, "some");
            push_f64_bits(out, scalar);
        }
        None => push_field(out, "none"),
    }
}

fn geometry_seed(out: &mut String, geometry: Option<&GeometryDef>) {
    match geometry {
        None => push_field(out, "no-geometry"),
        Some(GeometryDef::Box { size }) => {
            push_field(out, "box");
            push_vec3_bits(out, *size);
        }
        Some(GeometryDef::Sphere { radius }) => {
            push_field(out, "sphere");
            push_f64_bits(out, *radius);
        }
        Some(GeometryDef::Cylinder { radius, depth }) => {
            push_field(out, "cylinder");
            push_f64_bits(out, *radius);
            push_f64_bits(out, *depth);
        }
        Some(GeometryDef::Cone { radius, depth }) => {
            push_field(out, "cone");
            push_f64_bits(out, *radius);
            push_f64_bits(out, *depth);
        }
        Some(GeometryDef::Plane { size }) => {
            push_field(out, "plane");
            push_f64_bits(out, size[0]);
            push_f64_bits(out, size[1]);
        }
        Some(GeometryDef::Torus {
            major_radius,
            minor_radius,
        }) => {
            push_field(out, "torus");
            push_f64_bits(out, *major_radius);
            push_f64_bits(out, *minor_radius);
        }
        Some(GeometryDef::Unsupported { shape }) => {
            push_field(out, "unsupported");
            push_field(out, shape);
        }
    }
}

/// Deterministic seed of every render-affecting input to one keyframe:
/// the declared and evaluated camera (position, aim/target, rotation,
/// lens, sensor, clip planes), frame rate and resolution, every
/// evaluated node in sorted order (id, parent, world location, full
/// local location/rotation/scale, scalar channel values, and its
/// declared asset/material/geometry metadata), every scalar channel,
/// and the declared materials and lights in sorted order. Changing
/// the camera lens/position or rotating/scaling a node in place (same
/// `world_location`) therefore changes the keyframe hash.
fn keyframe_pose_seed(doc: &ShotDocument, pose: &EvaluatedFramePose) -> String {
    let mut out = String::new();
    push_field(&mut out, &pose.shot_id);
    push_field(&mut out, &pose.frame.to_string());
    push_field(&mut out, &doc.fps.to_string());
    push_field(&mut out, &doc.resolution.width_px.to_string());
    push_field(&mut out, &doc.resolution.height_px.to_string());
    // Declared camera, all render-affecting fields.
    let camera = &doc.camera;
    push_field(&mut out, &camera.camera_id);
    push_field(&mut out, camera.rig_ref.as_deref().unwrap_or(""));
    push_field(&mut out, &camera.movement);
    push_vec3_bits(&mut out, camera.location);
    push_opt_vec3_bits(&mut out, camera.target);
    push_opt_vec3_bits(&mut out, camera.rotation_euler_deg);
    push_f64_bits(&mut out, camera.lens_mm);
    push_f64_bits(&mut out, camera.sensor_width_mm);
    push_f64_bits(&mut out, camera.clip_start);
    push_f64_bits(&mut out, camera.clip_end);
    // Evaluated camera pose.
    push_field(&mut out, &pose.camera.camera_id);
    push_vec3_bits(&mut out, pose.camera.location);
    push_opt_vec3_bits(&mut out, pose.camera.target);
    push_opt_vec3_bits(&mut out, pose.camera.rotation_euler_deg);
    push_f64_bits(&mut out, pose.camera.lens_mm);
    // Evaluated nodes, sorted by id for declaration-order independence.
    let declared_by_id: BTreeMap<&str, &SceneNode> =
        doc.nodes.iter().map(|n| (n.node_id.as_str(), n)).collect();
    let mut nodes: Vec<&EvaluatedNodePose> = pose.nodes.iter().collect();
    nodes.sort_by(|a, b| a.node_id.cmp(&b.node_id));
    push_field(&mut out, &nodes.len().to_string());
    for node in nodes {
        push_field(&mut out, &node.node_id);
        push_field(&mut out, node.parent_node_id.as_deref().unwrap_or(""));
        push_vec3_bits(&mut out, node.world_location);
        push_vec3_bits(&mut out, node.transform.location);
        push_vec3_bits(&mut out, node.transform.rotation_euler_deg);
        push_vec3_bits(&mut out, node.transform.scale);
        push_opt_f64_bits(&mut out, node.petal_opening_angle_deg);
        push_opt_f64_bits(&mut out, node.segment_lit);
        if let Some(declared) = declared_by_id.get(node.node_id.as_str()) {
            push_field(&mut out, declared.asset_ref.as_deref().unwrap_or(""));
            push_field(&mut out, declared.material_ref.as_deref().unwrap_or(""));
            push_field(&mut out, declared.parent_node_id.as_deref().unwrap_or(""));
            push_vec3_bits(&mut out, declared.transform.location);
            push_vec3_bits(&mut out, declared.transform.rotation_euler_deg);
            push_vec3_bits(&mut out, declared.transform.scale);
            geometry_seed(&mut out, declared.geometry.as_ref());
        } else {
            push_field(&mut out, "undeclared");
        }
    }
    // Scalar channels, sorted by (node, property).
    let mut scalars: Vec<_> = pose.scalars.iter().collect();
    scalars.sort_by(|a, b| {
        a.node_id
            .cmp(&b.node_id)
            .then_with(|| a.property.as_str().cmp(b.property.as_str()))
    });
    push_field(&mut out, &scalars.len().to_string());
    for scalar in scalars {
        push_field(&mut out, &scalar.node_id);
        push_field(&mut out, scalar.property.as_str());
        push_f64_bits(&mut out, scalar.value);
    }
    // Declared materials, sorted by id.
    let mut materials: Vec<_> = doc.materials.iter().collect();
    materials.sort_by(|a, b| a.material_id.cmp(&b.material_id));
    push_field(&mut out, &materials.len().to_string());
    for material in materials {
        push_field(&mut out, &material.material_id);
        push_field(&mut out, &material.material_type);
        push_field(&mut out, &material.base_color_hex);
        push_f64_bits(&mut out, material.roughness);
        push_f64_bits(&mut out, material.metallic);
        push_field(&mut out, material.emissive_hex.as_deref().unwrap_or(""));
        push_opt_f64_bits(&mut out, material.emissive_strength);
    }
    // Declared lights, sorted by id.
    let mut lights: Vec<_> = doc.lights.iter().collect();
    lights.sort_by(|a, b| a.light_id.cmp(&b.light_id));
    push_field(&mut out, &lights.len().to_string());
    for light in lights {
        push_field(&mut out, &light.light_id);
        push_field(&mut out, light.kind.as_str());
        push_field(&mut out, &light.kind_name);
        push_vec3_bits(&mut out, light.location);
        push_opt_vec3_bits(&mut out, light.rotation_euler_deg);
        push_field(&mut out, &light.color_hex);
        push_f64_bits(&mut out, light.energy);
        push_field(&mut out, &light.cast_shadow.to_string());
        push_opt_f64_bits(&mut out, light.angle_deg);
        push_opt_f64_bits(&mut out, light.spot_size_deg);
        push_opt_f64_bits(&mut out, light.spot_blend);
        match light.size {
            Some([w, h]) => {
                push_field(&mut out, "some");
                push_f64_bits(&mut out, w);
                push_f64_bits(&mut out, h);
            }
            None => push_field(&mut out, "none"),
        }
    }
    out
}

fn direction_of(delta_x: f64) -> ScreenDirection {
    if delta_x > SCREEN_TRAVEL_EPSILON_NDC {
        ScreenDirection::LeftToRight
    } else if delta_x < -SCREEN_TRAVEL_EPSILON_NDC {
        ScreenDirection::RightToLeft
    } else {
        ScreenDirection::Stationary
    }
}

/// Render the low-cost animatic manifest for `docs` under `plan`.
///
/// Pure and offline: poses come from [`evaluate_shot_pose`], keyframe
/// artifacts are deterministic content hashes of every render-affecting
/// input (shot, frame, preview dimensions, camera/lens/clip state,
/// every node's full evaluated transform, and its declared
/// geometry/material metadata), and the timing preview is the hash of
/// the ordered keyframe set. No subprocess is spawned.
pub fn generate_animatic(
    docs: &[ShotDocument],
    _plan: &AnimaticPlan,
    config: &AnimaticConfig,
) -> Result<AnimaticManifest, AnimaticError> {
    config.validate()?;
    if docs.is_empty() {
        return Err(AnimaticError::EmptyPlan {
            reason: "at least one shot document is required".to_string(),
        });
    }
    let mut seen = BTreeSet::new();
    for doc in docs {
        validate_shot_document_interval(doc)?;
        if !seen.insert(doc.shot_id.clone()) {
            return Err(AnimaticError::DuplicateShot {
                shot_id: doc.shot_id.clone(),
            });
        }
        config.preview_dimensions(doc.resolution.width_px, doc.resolution.height_px)?;
    }
    validate_uniform_shot_sequence(docs, config)?;

    let mut ordered: Vec<&ShotDocument> = docs.iter().collect();
    ordered.sort_by_key(|d| d.frame_interval.start_frame);

    let mut keyframes = Vec::new();
    let mut seed = String::new();
    for doc in &ordered {
        // Sample inside the document's own interval even if the plan
        // disagrees; the coverage check reports that mismatch.
        let sample = config
            .sampling
            .frames_for(doc.frame_interval.start_frame, doc.frame_interval.end_frame);
        let (width, height) =
            config.preview_dimensions(doc.resolution.width_px, doc.resolution.height_px)?;
        for frame in sample {
            // A pose that fails to evaluate still gets a deterministic
            // placeholder artifact; the preview check reports the failure.
            let pose_seed = evaluate_shot_pose(doc, frame).map_or_else(
                |_| "pose-error".to_string(),
                |pose| keyframe_pose_seed(doc, &pose),
            );
            let mut key_seed = String::new();
            push_field(&mut key_seed, ANIMATIC_STAGE);
            push_field(&mut key_seed, &doc.shot_id);
            push_field(&mut key_seed, &frame.to_string());
            push_field(&mut key_seed, &width.to_string());
            push_field(&mut key_seed, &height.to_string());
            push_field(&mut key_seed, &pose_seed);
            let artifact = artifact_for(&key_seed);
            push_field(&mut seed, artifact.hash.as_str());
            keyframes.push(AnimaticKeyframe {
                shot_id: doc.shot_id.clone(),
                frame,
                artifact,
                width,
                height,
            });
        }
    }

    let first = ordered.first().expect("non-empty checked above");
    let (width, height) =
        config.preview_dimensions(first.resolution.width_px, first.resolution.height_px)?;
    // `[min start, max end)` span (gaps included, overlaps not
    // double-counted), computed with checked arithmetic.
    let intervals: Vec<(String, i64, i64)> = ordered
        .iter()
        .map(|d| {
            (
                d.shot_id.clone(),
                d.frame_interval.start_frame,
                d.frame_interval.end_frame,
            )
        })
        .collect();
    let total_frames = checked_span_total(&intervals)?;
    let mut preview_seed = String::new();
    push_field(&mut preview_seed, "animatic-timing-preview");
    push_field(&mut preview_seed, &seed);
    push_field(&mut preview_seed, &first.fps.to_string());
    push_field(&mut preview_seed, &total_frames.to_string());

    Ok(AnimaticManifest {
        keyframes,
        timing_preview: artifact_for(&preview_seed),
        width,
        height,
        fps: first.fps,
        total_frames,
    })
}

fn check_coverage(
    docs: &[ShotDocument],
    plan: &AnimaticPlan,
    diagnostics: &mut Vec<PreviewDiagnostic>,
) {
    let by_id: BTreeMap<&str, &ShotDocument> =
        docs.iter().map(|d| (d.shot_id.as_str(), d)).collect();
    for expected in &plan.shots {
        match by_id.get(expected.shot_id.as_str()) {
            None => {
                let mut diag = PreviewDiagnostic::new(
                    PreviewCheckKind::MissingShotCoverage,
                    &expected.shot_id,
                    format!(
                        "planned shot {} [{}, {}) has no shot document in the preview",
                        expected.shot_id, expected.start_frame, expected.end_frame
                    ),
                );
                diag.frame = Some(expected.start_frame);
                diag.repair_hint =
                    "add the missing shot document or correct the plan interval".to_string();
                diagnostics.push(diag);
            }
            Some(doc) => {
                if doc.frame_interval.start_frame != expected.start_frame
                    || doc.frame_interval.end_frame != expected.end_frame
                {
                    let mut diag = PreviewDiagnostic::new(
                        PreviewCheckKind::MissingShotCoverage,
                        &expected.shot_id,
                        format!(
                            "shot {} covers [{}, {}) but the plan expects [{}, {})",
                            expected.shot_id,
                            doc.frame_interval.start_frame,
                            doc.frame_interval.end_frame,
                            expected.start_frame,
                            expected.end_frame
                        ),
                    );
                    diag.frame = Some(doc.frame_interval.start_frame);
                    diag.repair_hint =
                        "align the shot interval with the planned [start, end) range".to_string();
                    diagnostics.push(diag);
                }
            }
        }
    }
    for doc in docs {
        if plan.by_id(&doc.shot_id).is_none() {
            let mut diag = PreviewDiagnostic::new(
                PreviewCheckKind::MissingShotCoverage,
                &doc.shot_id,
                format!(
                    "shot {} is present in the preview but absent from the plan",
                    doc.shot_id
                ),
            );
            diag.frame = Some(doc.frame_interval.start_frame);
            diag.repair_hint = "remove the unplanned shot or add it to the plan".to_string();
            diagnostics.push(diag);
        }
    }

    let mut ordered: Vec<&ShotDocument> = docs.iter().collect();
    ordered.sort_by_key(|d| d.frame_interval.start_frame);
    let mut previous_end: Option<i64> = None;
    for doc in &ordered {
        if let Some(expected_start) = previous_end {
            if doc.frame_interval.start_frame > expected_start {
                let mut diag = PreviewDiagnostic::new(
                    PreviewCheckKind::TimingGap,
                    &doc.shot_id,
                    format!(
                        "timing gap before shot {}: frames [{}, {}) are uncovered",
                        doc.shot_id, expected_start, doc.frame_interval.start_frame
                    ),
                );
                diag.frame = Some(expected_start);
                diag.repair_hint =
                    "extend a shot or add the missing shot so intervals tile with no gap"
                        .to_string();
                diagnostics.push(diag);
            } else if doc.frame_interval.start_frame < expected_start {
                let mut diag = PreviewDiagnostic::new(
                    PreviewCheckKind::TimingGap,
                    &doc.shot_id,
                    format!(
                        "shot {} starts at {} but the previous shot already covers until {} (overlap)",
                        doc.shot_id, doc.frame_interval.start_frame, expected_start
                    ),
                );
                diag.frame = Some(doc.frame_interval.start_frame);
                diag.repair_hint =
                    "make consecutive shot intervals tile exactly ([start, end) boundaries)"
                        .to_string();
                diagnostics.push(diag);
            }
        }
        previous_end = Some(doc.frame_interval.end_frame);
    }
}

struct ShotTravel {
    shot_id: String,
    continuity_key: Option<String>,
    allow_direction_flip: bool,
    expected: Option<ScreenDirection>,
    /// subject_id -> (first-frame center NDC x, last-frame center NDC x)
    subjects: BTreeMap<String, (f64, f64)>,
}

fn check_shot_framing_and_travel(
    docs: &[ShotDocument],
    plan: &AnimaticPlan,
    config: &AnimaticConfig,
    diagnostics: &mut Vec<PreviewDiagnostic>,
) -> Vec<ShotTravel> {
    let mut travels = Vec::new();
    for doc in docs {
        let expectation = plan.by_id(&doc.shot_id);
        let frames = config
            .sampling
            .frames_for(doc.frame_interval.start_frame, doc.frame_interval.end_frame);
        let projection = match camera_projection(doc) {
            Ok(projection) => projection,
            Err(error) => {
                let mut diag = PreviewDiagnostic::new(
                    PreviewCheckKind::PoseEvaluationFailed,
                    &doc.shot_id,
                    format!(
                        "camera of shot {} cannot be projected: {error}",
                        doc.shot_id
                    ),
                );
                diag.repair_hint =
                    "give the camera a non-degenerate aim and valid lens".to_string();
                diagnostics.push(diag);
                continue;
            }
        };

        // Required subjects: plan requirements, falling back to the
        // document's root asset nodes when the plan names none.
        let requirements: Vec<SubjectRequirement> = match expectation {
            Some(e) if !e.required_subjects.is_empty() => e.required_subjects.clone(),
            _ => doc
                .nodes
                .iter()
                .filter(|n| n.parent_node_id.is_none() && n.asset_ref.is_some())
                .map(|n| SubjectRequirement::required(n.node_id.clone()))
                .collect(),
        };

        let mut centers: BTreeMap<String, Vec<(i64, f64)>> = BTreeMap::new();
        for frame in &frames {
            let pose = match evaluate_shot_pose(doc, *frame) {
                Ok(pose) => pose,
                Err(error) => {
                    let mut diag = PreviewDiagnostic::new(
                        PreviewCheckKind::PoseEvaluationFailed,
                        &doc.shot_id,
                        format!("pose evaluation failed at frame {frame}: {error}"),
                    );
                    diag.frame = Some(*frame);
                    diag.repair_hint =
                        "repair the shot keyframes/transforms named by the pose error".to_string();
                    diagnostics.push(diag);
                    continue;
                }
            };
            for requirement in &requirements {
                let subject = requirement.subject_id.as_str();
                if pose.node(subject).is_none() || node_index(doc, subject).is_none() {
                    // Absent from the evaluated scene: report once per shot
                    // at the first representative frame only.
                    if *frame == frames.first().copied().unwrap_or(*frame) {
                        let mut diag = PreviewDiagnostic::new(
                            PreviewCheckKind::MissingSubject,
                            &doc.shot_id,
                            format!(
                                "required subject {subject} is absent from the evaluated scene of shot {}",
                                doc.shot_id
                            ),
                        );
                        diag.frame = Some(*frame);
                        diag.subject_id = Some(subject.to_string());
                        diag.repair_hint = format!(
                            "add node {subject} to shot {} or remove it from the plan",
                            doc.shot_id
                        );
                        diagnostics.push(diag);
                    }
                    continue;
                }
                let Some(corners) = subject_corners(doc, &pose, subject) else {
                    continue;
                };
                match frame_subject(&projection, &corners) {
                    Framing::BehindCamera => {
                        let mut diag = PreviewDiagnostic::new(
                            PreviewCheckKind::BehindCamera,
                            &doc.shot_id,
                            format!(
                                "required subject {subject} is behind the camera, closer than the near plane (clip_start {}), or beyond the far plane (clip_end {}) at frame {frame} of shot {}",
                                projection.clip_start, projection.clip_end, doc.shot_id
                            ),
                        );
                        diag.frame = Some(*frame);
                        diag.subject_id = Some(subject.to_string());
                        diag.repair_hint =
                            "move the subject in front of the camera, between clip_start and clip_end, or re-aim the shot"
                                .to_string();
                        diagnostics.push(diag);
                    }
                    Framing::Visible {
                        bounds,
                        center_ndc_x,
                        near_clipped,
                        far_clipped,
                    } => {
                        centers
                            .entry(subject.to_string())
                            .or_default()
                            .push((*frame, center_ndc_x));
                        if bounds.completely_outside() {
                            let mut diag = PreviewDiagnostic::new(
                                PreviewCheckKind::MissingSubject,
                                &doc.shot_id,
                                format!(
                                    "required subject {subject} lies completely outside the frame at frame {frame} of shot {} (NDC x [{:.3}..{:.3}] y [{:.3}..{:.3}])",
                                    doc.shot_id, bounds.min_x, bounds.max_x, bounds.min_y, bounds.max_y
                                ),
                            );
                            diag.frame = Some(*frame);
                            diag.subject_id = Some(subject.to_string());
                            diag.ndc_bounds = Some(bounds);
                            diag.repair_hint =
                                "re-frame the shot or move the subject inside the frustum"
                                    .to_string();
                            diagnostics.push(diag);
                        } else if near_clipped || far_clipped {
                            // Partly clipped by a clipping plane: even
                            // when the surviving corners project inside
                            // the safe frame, part of the subject is
                            // invisible in the render, so this is a
                            // blocking cropped-subject failure (never
                            // tolerated by allow-partial framing, which
                            // only forgives frame-edge cropping).
                            let clipping = if near_clipped && far_clipped {
                                format!(
                                    "partly clipped by the near plane (clip_start {}: some corners behind the camera or closer than clip_start) and beyond the far plane (clip_end {})",
                                    projection.clip_start, projection.clip_end
                                )
                            } else if near_clipped {
                                format!(
                                    "partly clipped by the near plane (clip_start {}: some corners behind the camera or closer than clip_start)",
                                    projection.clip_start
                                )
                            } else {
                                format!(
                                    "partly clipped beyond the far plane (clip_end {})",
                                    projection.clip_end
                                )
                            };
                            let mut diag = PreviewDiagnostic::new(
                                PreviewCheckKind::CroppedSubject,
                                &doc.shot_id,
                                format!(
                                    "required subject {subject} is {clipping} at frame {frame} of shot {} (projected NDC x [{:.3}..{:.3}] y [{:.3}..{:.3}])",
                                    doc.shot_id, bounds.min_x, bounds.max_x, bounds.min_y, bounds.max_y
                                ),
                            );
                            diag.frame = Some(*frame);
                            diag.subject_id = Some(subject.to_string());
                            diag.ndc_bounds = Some(bounds);
                            diag.repair_hint =
                                "move the subject fully between clip_start and clip_end in front of the camera"
                                    .to_string();
                            diagnostics.push(diag);
                        } else if !requirement.allow_partial_framing
                            && bounds.violates_margin(config.safe_margin_ndc)
                        {
                            let mut diag = PreviewDiagnostic::new(
                                PreviewCheckKind::CroppedSubject,
                                &doc.shot_id,
                                format!(
                                    "required subject {subject} is cropped past the safe frame edge at frame {frame} of shot {} (NDC x [{:.3}..{:.3}] y [{:.3}..{:.3}], margin {})",
                                    doc.shot_id, bounds.min_x, bounds.max_x, bounds.min_y, bounds.max_y, config.safe_margin_ndc
                                ),
                            );
                            diag.frame = Some(*frame);
                            diag.subject_id = Some(subject.to_string());
                            diag.ndc_bounds = Some(bounds);
                            diag.repair_hint = "widen the framing, move the subject inside the safe margin, or mark the subject allow-partial in the plan".to_string();
                            diagnostics.push(diag);
                        }
                    }
                }
            }
        }

        let mut subjects = BTreeMap::new();
        for (subject, samples) in centers {
            if let (Some(first), Some(last)) = (samples.first(), samples.last()) {
                subjects.insert(subject, (first.1, last.1));
            }
        }
        travels.push(ShotTravel {
            shot_id: doc.shot_id.clone(),
            continuity_key: expectation.and_then(|e| e.continuity_key.clone()),
            allow_direction_flip: expectation.is_some_and(|e| e.allow_direction_flip),
            expected: expectation.and_then(|e| e.expected_screen_direction),
            subjects,
        });
    }
    travels
}

fn check_screen_direction(travels: &[ShotTravel], diagnostics: &mut Vec<PreviewDiagnostic>) {
    for travel in travels {
        if let Some(expected) = travel.expected {
            if expected != ScreenDirection::Stationary {
                for (subject, (first_x, last_x)) in &travel.subjects {
                    let actual = direction_of(last_x - first_x);
                    if actual != ScreenDirection::Stationary && actual != expected {
                        let mut diag = PreviewDiagnostic::new(
                            PreviewCheckKind::ScreenDirectionReversed,
                            &travel.shot_id,
                            format!(
                                "subject {subject} travels {actual} in shot {}, against the planned {expected}",
                                travel.shot_id
                            ),
                        );
                        diag.subject_id = Some(subject.clone());
                        diag.screen_delta_x = Some(last_x - first_x);
                        diag.repair_hint =
                            "match the planned screen direction or amend the plan".to_string();
                        diagnostics.push(diag);
                    }
                }
            }
        }
    }

    for pair in travels.windows(2) {
        let (previous, current) = (&pair[0], &pair[1]);
        if previous.continuity_key != current.continuity_key {
            continue;
        }
        if current.allow_direction_flip {
            continue;
        }
        for (subject, (prev_first, prev_last)) in &previous.subjects {
            let Some((cur_first, cur_last)) = current.subjects.get(subject) else {
                continue;
            };
            let prev_dir = direction_of(prev_last - prev_first);
            let cur_dir = direction_of(cur_last - cur_first);
            if prev_dir.is_opposite_to(cur_dir) {
                let mut diag = PreviewDiagnostic::new(
                    PreviewCheckKind::ScreenDirectionReversed,
                    &current.shot_id,
                    format!(
                        "subject {subject} reverses screen travel across the cut {} -> {} ({prev_dir} then {cur_dir}); the 180-degree line is crossed",
                        previous.shot_id, current.shot_id
                    ),
                );
                diag.previous_shot_id = Some(previous.shot_id.clone());
                diag.subject_id = Some(subject.clone());
                diag.screen_delta_x = Some(cur_last - cur_first);
                diag.repair_hint =
                    "keep the camera on the same side of the axis, or mark the flip as planned (allow_direction_flip)".to_string();
                diagnostics.push(diag);
            }
        }
    }
}

/// Run every automatic preview check once. Returns structured diagnostics;
/// an empty vector means the preview is valid.
///
/// The config is validated first (direct callers cannot bypass
/// [`AnimaticConfig::validate`] to sample an unbounded number of
/// keyframes or smuggle a non-finite safe margin past the framing
/// checks), as are the checked shot/plan frame intervals.
pub fn check_animatic_preview(
    docs: &[ShotDocument],
    plan: &AnimaticPlan,
    config: &AnimaticConfig,
) -> Result<Vec<PreviewDiagnostic>, AnimaticError> {
    config.validate()?;
    for doc in docs {
        validate_shot_document_interval(doc)?;
    }
    validate_uniform_shot_sequence(docs, config)?;
    for shot in &plan.shots {
        validate_frame_interval(&shot.shot_id, shot.start_frame, shot.end_frame, None)?;
    }
    let mut diagnostics = Vec::new();
    check_coverage(docs, plan, &mut diagnostics);
    let mut ordered: Vec<&ShotDocument> = docs.iter().collect();
    ordered.sort_by_key(|d| d.frame_interval.start_frame);
    let ordered_docs: Vec<ShotDocument> = ordered.iter().map(|d| (*d).clone()).collect();
    let travels = check_shot_framing_and_travel(&ordered_docs, plan, config, &mut diagnostics);
    check_screen_direction(&travels, &mut diagnostics);
    Ok(diagnostics)
}

fn exhausted_decision(
    attempts_used: u32,
    policy: &PreviewPolicy,
    diagnostic_count: usize,
    note: &str,
) -> PreviewDecision {
    PreviewDecision::ResumableStop {
        reason_code: "repair_exhausted".to_string(),
        detail: format!(
            "preview_failed: {diagnostic_count} blocking diagnostic(s) after {attempts_used} attempt(s) (max_retries={}){note}",
            policy.max_retries
        ),
        attempts_used,
        max_retries: policy.max_retries,
        next_safe_operation:
            "inspect the failing shot/frame/subject in the diagnostics, repair the smallest invalid part, then resume the preview stage from checkpoint"
                .to_string(),
    }
}

/// One pass over `docs`: regenerate the manifest and run every check.
fn preview_once(
    docs: &[ShotDocument],
    plan: &AnimaticPlan,
    config: &AnimaticConfig,
) -> Result<(AnimaticManifest, Vec<PreviewDiagnostic>), AnimaticError> {
    let manifest = generate_animatic(docs, plan, config)?;
    let diagnostics = check_animatic_preview(docs, plan, config)?;
    Ok((manifest, diagnostics))
}

/// Generate the animatic and decide, under `policy`, whether it advances.
/// This is a *single* pass: it never re-runs unchanged inputs. A clean
/// preview is [`PreviewDecision::AutoAdvance`]; a failing preview is
/// [`PreviewDecision::RepairRequired`] when `policy.max_retries > 0`
/// (the caller repairs and submits revised documents, e.g. via
/// [`run_animatic_preview_with_repair`]), or a `ResumableStop`
/// (`repair_exhausted`) when no retries are configured.
pub fn run_animatic_preview(
    docs: &[ShotDocument],
    plan: &AnimaticPlan,
    config: &AnimaticConfig,
    policy: &PreviewPolicy,
) -> Result<AnimaticOutcome, AnimaticError> {
    policy.validate()?;
    let (manifest, diagnostics) = preview_once(docs, plan, config)?;
    let attempts_used = 1u32;
    let decision = if diagnostics.is_empty() {
        PreviewDecision::AutoAdvance
    } else if policy.max_retries > 0 {
        PreviewDecision::RepairRequired { attempts_used }
    } else {
        exhausted_decision(attempts_used, policy, diagnostics.len(), "")
    };
    Ok(AnimaticOutcome {
        manifest,
        diagnostics,
        decision,
        attempts_used,
    })
}

/// Like [`run_animatic_preview`], but drive bounded repairs explicitly.
///
/// Runs attempt 1 on `docs`. After each failed attempt for which retry
/// budget remains, `repair(attempts_used, &diagnostics, &current_docs)`
/// is invoked (the first failure is attempt 1, invoking the first
/// repair, which can produce attempt 2, and so on): returning
/// `Some(revised_docs)` re-checks the revised documents (regenerating
/// the manifest), while returning `None` stops immediately. If a repair
/// fixes the preview, the outcome is [`PreviewDecision::AutoAdvance`]
/// with `attempts_used` counting the successful attempt (e.g. 2 when
/// the first repair fixes it). If the callback declines or failures
/// persist through `1 + max_retries` attempts, the outcome is a
/// `ResumableStop` (`repair_exhausted`); the callback is invoked at
/// most `max_retries` times, and never when `max_retries == 0`.
/// Unchanged inputs are never silently re-run: every retry after
/// attempt 1 checks documents the callback actually supplied. Revised
/// documents that fail generation (e.g. mixed fps/resolution) surface
/// as that generation error.
pub fn run_animatic_preview_with_repair<R>(
    docs: &[ShotDocument],
    plan: &AnimaticPlan,
    config: &AnimaticConfig,
    policy: &PreviewPolicy,
    mut repair: R,
) -> Result<AnimaticOutcome, AnimaticError>
where
    R: FnMut(u32, &[PreviewDiagnostic], &[ShotDocument]) -> Option<Vec<ShotDocument>>,
{
    policy.validate()?;
    let mut current: Vec<ShotDocument> = docs.to_vec();
    let mut attempts_used = 0u32;
    loop {
        attempts_used += 1;
        let (manifest, diagnostics) = preview_once(&current, plan, config)?;
        if diagnostics.is_empty() {
            return Ok(AnimaticOutcome {
                manifest,
                diagnostics,
                decision: PreviewDecision::AutoAdvance,
                attempts_used,
            });
        }
        if attempts_used > policy.max_retries {
            // `1 + max_retries` attempts used (attempts increment by
            // one and the policy is capped, so this cannot overshoot).
            let decision = exhausted_decision(attempts_used, policy, diagnostics.len(), "");
            return Ok(AnimaticOutcome {
                manifest,
                diagnostics,
                decision,
                attempts_used,
            });
        }
        match repair(attempts_used, &diagnostics, &current) {
            Some(revised) => current = revised,
            None => {
                let decision = exhausted_decision(
                    attempts_used,
                    policy,
                    diagnostics.len(),
                    "; repair callback returned no revised documents",
                );
                return Ok(AnimaticOutcome {
                    manifest,
                    diagnostics,
                    decision,
                    attempts_used,
                });
            }
        }
    }
}

/// Convenience: derive the plan from the documents' root asset subjects,
/// then run the single-pass preview under `config`/`policy` (clean
/// previews auto-advance; failures report `RepairRequired` when retries
/// remain — see [`run_animatic_preview_with_repair`] for driven repairs).
pub fn run_animatic_preview_auto(
    docs: &[ShotDocument],
    config: &AnimaticConfig,
    policy: &PreviewPolicy,
) -> Result<AnimaticOutcome, AnimaticError> {
    let plan = AnimaticPlan::from_documents(docs)?;
    run_animatic_preview(docs, &plan, config, policy)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn violates_margin_treats_non_finite_margin_and_bounds_as_violations() {
        let inside = NdcBounds {
            min_x: -0.5,
            max_x: 0.5,
            min_y: -0.5,
            max_y: 0.5,
        };
        assert!(!inside.violates_margin(0.05));
        // NaN margin: every ordinary comparison is false, which would
        // let a cropped subject pass if not guarded explicitly.
        assert!(inside.violates_margin(f64::NAN));
        assert!(inside.violates_margin(f64::INFINITY));
        assert!(inside.violates_margin(-0.1));
        assert!(inside.violates_margin(0.5));
        let nan_bounds = NdcBounds {
            min_x: f64::NAN,
            ..inside
        };
        assert!(nan_bounds.violates_margin(0.05));
        assert!(nan_bounds.completely_outside());
    }

    #[test]
    fn frames_for_caps_uniform_count_and_survives_extreme_spans() {
        // Direct callers bypassing validate() must not trigger a
        // `u32::MAX`-sized allocation.
        let frames = KeyframeSampling::Uniform { count: u32::MAX }.frames_for(0, 10);
        assert!(
            frames.len() <= MAX_KEYFRAMES_PER_SHOT as usize,
            "{frames:?}"
        );
        assert_eq!(frames.first().copied(), Some(0));
        assert_eq!(frames.last().copied(), Some(9));
        // Extreme spans use i128 arithmetic instead of overflowing i64.
        let mid = KeyframeSampling::StartMidEnd.frames_for(i64::MIN, i64::MAX);
        assert_eq!(mid.first().copied(), Some(i64::MIN));
        assert_eq!(mid.last().copied(), Some(i64::MAX - 1));
        assert!(mid.windows(2).all(|w| w[0] < w[1]), "{mid:?}");
        let uniform = KeyframeSampling::Uniform { count: 3 }.frames_for(i64::MIN, i64::MAX);
        assert!(uniform.windows(2).all(|w| w[0] <= w[1]), "{uniform:?}");
    }

    #[test]
    fn checked_span_covers_gaps_without_double_counting_overlaps() {
        let gap = checked_span_total(&[
            ("shot:1".to_string(), 0, 10),
            ("shot:2".to_string(), 20, 30),
        ])
        .unwrap();
        assert_eq!(gap, 30);
        let overlap = checked_span_total(&[
            ("shot:1".to_string(), 0, 20),
            ("shot:2".to_string(), 10, 30),
        ])
        .unwrap();
        assert_eq!(overlap, 30);
        // Span wider than i64: clean error, no wrap/panic.
        assert!(matches!(
            checked_span_total(&[
                ("shot:1".to_string(), i64::MIN, 0),
                ("shot:2".to_string(), 0, i64::MAX),
            ]),
            Err(AnimaticError::InvalidShotInterval { .. })
        ));
    }
}
