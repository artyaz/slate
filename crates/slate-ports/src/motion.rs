//! `MotionEngine`: skeletal motion generation routed seamlessly by rig class
//! (HY-Motion 1.0 for humanoid SMPL-H rigs, UniMate for non-human rigs).

use slate_domain::CancellationToken;
use std::fmt;

/// Canonical 22-joint SMPL-H body skeleton ordering shared across Papercraft,
/// HY-Motion 1.0, and headless Blender assembly.
pub const SMPL_H_JOINT_NAMES: [&str; 22] = [
    "pelvis",
    "left_hip",
    "right_hip",
    "spine1",
    "left_knee",
    "right_knee",
    "spine2",
    "left_ankle",
    "right_ankle",
    "spine3",
    "left_foot",
    "right_foot",
    "neck",
    "left_collar",
    "right_collar",
    "head",
    "left_shoulder",
    "right_shoulder",
    "left_elbow",
    "right_elbow",
    "left_wrist",
    "right_wrist",
];

/// Rig classification used by the Rust motion router under the hood.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RigClass {
    /// Humanoid character compatible with SMPL-H 22-joint rigs (HY-Motion 1.0).
    Humanoid,
    /// Non-human creature / quadruped / arbitrary rig (UniMate).
    NonHumanRig,
    /// Rigid or articulated prop (handled by keyframes or Blender IK).
    PropRigid,
}

/// Strategy for actor-to-object contact solving.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ObjectInteractionMode {
    /// Deterministic 2-bone arm IK + `CHILD_OF` constraint in Blender.
    #[default]
    BlenderIk,
    /// Pure-PyTorch HOI-Diff CLI contact motion generator (Phase 2 option).
    HoiDiff,
}

/// One natural-language motion beat handed to a local motion model.
#[derive(Clone, Debug, PartialEq)]
pub struct MotionPromptBeat {
    pub start_sec: f32,
    pub duration_sec: f32,
    pub prompt: String,
}

/// Request to generate skeletal animation for one actor across one or more beats.
#[derive(Clone, Debug)]
pub struct MotionRequest {
    pub actor_id: String,
    pub rig_class: RigClass,
    pub rig_path: Option<String>,
    pub fps: u32,
    pub beats: Vec<MotionPromptBeat>,
    pub seed: u64,
    pub cancellation: CancellationToken,
}

/// Frame-major skeletal motion clip in Y-up, +Z-front world coordinates.
/// Quaternions use `[x, y, z, w]` ordering.
#[derive(Clone, Debug, PartialEq)]
pub struct MotionClip {
    pub actor_id: String,
    pub fps: u32,
    pub joint_names: Vec<String>,
    pub root_translations: Vec<[f32; 3]>,
    /// Outer vec: frame index; inner vec: joint index matching `joint_names`.
    pub joint_rotations_xyzw: Vec<Vec<[f32; 4]>>,
}

impl MotionClip {
    pub fn frame_count(&self) -> usize {
        self.root_translations
            .len()
            .min(self.joint_rotations_xyzw.len())
    }
}

/// Error returned by a [`MotionEngine`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MotionError {
    InvalidRequest { reason: String },
    UnsupportedRigClass { rig_class: RigClass },
    Unavailable { reason: String },
    ProcessFailed { reason: String },
    TimedOut,
    Cancelled,
}

impl fmt::Display for MotionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidRequest { reason } => write!(f, "invalid motion request: {reason}"),
            Self::UnsupportedRigClass { rig_class } => {
                write!(f, "unsupported rig class: {rig_class:?}")
            }
            Self::Unavailable { reason } => write!(f, "motion engine unavailable: {reason}"),
            Self::ProcessFailed { reason } => write!(f, "motion engine failed: {reason}"),
            Self::TimedOut => write!(f, "motion generation timed out"),
            Self::Cancelled => write!(f, "motion generation cancelled"),
        }
    }
}
impl std::error::Error for MotionError {}

/// Replaceable skeletal motion engine port trait.
#[allow(async_fn_in_trait)]
pub trait MotionEngine: Send + Sync {
    async fn generate_motion(&self, req: MotionRequest) -> Result<MotionClip, MotionError>;
}
