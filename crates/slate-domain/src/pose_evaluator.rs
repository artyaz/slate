//! Stateless absolute-frame pose evaluation (SLA-75).
//!
//! A shot pose is a **pure function of `(document, absolute frame)`**: every
//! node's [`Transform3D`], every scalar rig/prop channel
//! (`petalOpeningAngleDeg`, `segmentLit`), and the (locked-off) camera pose
//! are recomputed from the declared keyframes on each call. There is no
//! mutable simulation state, no frame-to-frame accumulator, and no cache
//! that could make sampling the middle of a shot differ from sequential
//! playback — random access and sequential playback are bitwise identical
//! by construction.
//!
//! Interpolation follows `docs/architecture/shot-format.md` §7 exactly:
//! `constant` holds the left keyframe until the right keyframe's frame,
//! `linear` is `(1 - t) * v0 + t * v1`, and `bezier` is the 1D cubic Bézier
//! `B(t) = (1-t)^3*v0 + 3*(1-t)^2*t*h_out + 3*(1-t)*t^2*h_in + t^3*v1`
//! with linear handle defaults (`v0 + (v1-v0)/3`, `v0 + 2*(v1-v0)/3`) when a
//! handle is absent, which reduces the curve to plain linear interpolation.
//! Before the first keyframe and after the last, the nearest keyframe value
//! holds, so final holds are exact.
//!
//! The continuity helpers check the two acceptance invariants of the
//! benchmark sequence: left-to-right screen action across cuts (never
//! flipping over the 180-degree line) and the contact-gated flower payoff
//! with its final hold.

use std::collections::BTreeSet;
use std::fmt;

use crate::shot::{
    AnimProperty, CameraDef, Interpolation, KeyframeChannel, KeyframeValue, ShotDocument,
    Transform3D,
};

/// Rejection of a pose evaluation. Every variant names the shot and, where
/// applicable, the channel and frame at fault.
#[derive(Clone, Debug, PartialEq)]
pub enum PoseEvalError {
    /// `frame` is outside `[start_frame, end_frame)` of the shot.
    FrameOutOfRange {
        shot_id: String,
        frame: i64,
        start_frame: i64,
        end_frame: i64,
    },
    /// A channel declares no keyframes.
    EmptyChannel {
        shot_id: String,
        node_id: String,
        property: String,
    },
    /// Keyframe frames are not strictly increasing (`frame` is the
    /// offending keyframe).
    NonMonotonicKeyframe {
        shot_id: String,
        node_id: String,
        property: String,
        frame: i64,
    },
    /// Two channels bind the same `(node, property)` pair.
    DuplicateChannel {
        shot_id: String,
        node_id: String,
        property: String,
    },
    /// Two declared nodes share the same `node_id`.
    DuplicateNode { shot_id: String, node_id: String },
    /// A channel targets a node the shot does not declare.
    UnknownNodeRef {
        shot_id: String,
        node_id: String,
        property: String,
    },
    /// An interpolation name outside `constant | linear | bezier`.
    UnsupportedInterpolation {
        shot_id: String,
        node_id: String,
        property: String,
        interpolation: String,
    },
    /// A property outside the closed v1 enum (§7).
    UnsupportedProperty {
        shot_id: String,
        node_id: String,
        property: String,
    },
    /// A keyframe value or Bézier handle has the wrong shape for its
    /// property (vec3 properties need a 3-vector, scalar properties need
    /// one number).
    InvalidKeyframeValue {
        shot_id: String,
        node_id: String,
        property: String,
        frame: i64,
        reason: &'static str,
    },
    /// `segmentLit` is binary (`{0, 1}`) and must use `constant` only;
    /// linear/Bézier would invent fractional emissive states (§7).
    NonConstantSegmentLit { shot_id: String, node_id: String },
    /// The camera has no aim (zero-length `target - location`, no aim
    /// form at all, or a forward axis parallel to world up), so no
    /// screen-right axis exists.
    DegenerateCamera { shot_id: String },
    /// A static (non-keyframed) numeric field that flows into the
    /// evaluated pose — a node transform component, a camera field, or
    /// an evaluated/world value that overflowed — is `NaN` or infinite.
    /// `node_id` is `Some` for node fields and `None` for camera fields.
    NonFiniteValue {
        shot_id: String,
        node_id: Option<String>,
        field: &'static str,
    },
    /// A node's `parent_node_id` names no declared node (§4.1).
    UnknownParentNode {
        shot_id: String,
        node_id: String,
        parent_node_id: String,
    },
    /// Following `parent_node_id` links revisits a node (§4.1 requires
    /// an acyclic parent graph); `node_id` is the repeated node.
    NodeParentCycle { shot_id: String, node_id: String },
}

impl fmt::Display for PoseEvalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::FrameOutOfRange { shot_id, frame, start_frame, end_frame } => write!(
                f,
                "frame {frame} outside [{start_frame}, {end_frame}) of shot {shot_id}"
            ),
            Self::EmptyChannel { shot_id, node_id, property } => {
                write!(f, "channel {node_id}.{property} in shot {shot_id} has no keyframes")
            }
            Self::NonMonotonicKeyframe { shot_id, node_id, property, frame } => write!(
                f,
                "channel {node_id}.{property} in shot {shot_id} is not strictly increasing at frame {frame}"
            ),
            Self::DuplicateChannel { shot_id, node_id, property } => write!(
                f,
                "duplicate channel {node_id}.{property} in shot {shot_id}"
            ),
            Self::DuplicateNode { shot_id, node_id } => write!(
                f,
                "duplicate node {node_id} in shot {shot_id}"
            ),
            Self::UnknownNodeRef { shot_id, node_id, property } => write!(
                f,
                "channel {node_id}.{property} in shot {shot_id} targets an undeclared node"
            ),
            Self::UnsupportedInterpolation { shot_id, node_id, property, interpolation } => {
                write!(
                    f,
                    "channel {node_id}.{property} in shot {shot_id} uses unsupported interpolation {interpolation}"
                )
            }
            Self::UnsupportedProperty { shot_id, node_id, property } => write!(
                f,
                "channel {node_id}.{property} in shot {shot_id} uses an unsupported property"
            ),
            Self::InvalidKeyframeValue { shot_id, node_id, property, frame, reason } => write!(
                f,
                "keyframe of {node_id}.{property} in shot {shot_id} at frame {frame} is invalid: {reason}"
            ),
            Self::NonConstantSegmentLit { shot_id, node_id } => write!(
                f,
                "segmentLit channel on {node_id} in shot {shot_id} must use constant interpolation"
            ),
            Self::DegenerateCamera { shot_id } => {
                write!(f, "camera of shot {shot_id} has no usable aim direction")
            }
            Self::NonFiniteValue { shot_id, node_id, field } => match node_id {
                Some(node_id) => write!(
                    f,
                    "field {field} of node {node_id} in shot {shot_id} must be finite"
                ),
                None => write!(f, "field {field} in shot {shot_id} must be finite"),
            },
            Self::UnknownParentNode { shot_id, node_id, parent_node_id } => write!(
                f,
                "node {node_id} in shot {shot_id} has undeclared parent {parent_node_id}"
            ),
            Self::NodeParentCycle { shot_id, node_id } => {
                write!(f, "parent cycle involving node {node_id} in shot {shot_id}")
            }
        }
    }
}
impl std::error::Error for PoseEvalError {}

/// One evaluated scalar channel value at the sampled frame.
#[derive(Clone, Debug, PartialEq)]
pub struct EvaluatedScalarChannel {
    pub node_id: String,
    pub property: AnimProperty,
    pub value: f64,
}

/// One node's evaluated pose: its full transform plus any scalar channel
/// values bound to it (`None` when the shot declares no such channel).
#[derive(Clone, Debug, PartialEq)]
pub struct EvaluatedNodePose {
    pub node_id: String,
    /// Declared parent (`parentNodeId`), if any. Kept so callers can
    /// walk the evaluated hierarchy without the source document.
    pub parent_node_id: Option<String>,
    /// Local transform: static `transform` overridden component-wise by
    /// any `location` / `rotationEulerDeg` / `scale` channel.
    pub transform: Transform3D,
    /// World-space origin: the parent's world transform composed with
    /// this node's local `T(location) * R(rotationEulerDeg) * S(scale)`
    /// (§4.1), recursively to the root. Equal to `transform.location`
    /// for root-level nodes.
    pub world_location: [f64; 3],
    pub petal_opening_angle_deg: Option<f64>,
    pub segment_lit: Option<f64>,
}

/// The shot camera at the sampled frame. v1 cameras are locked off within
/// a shot (§6.2) and are never keyframe targets, so this is the declared
/// camera pose, copied out as part of the evaluated frame.
#[derive(Clone, Debug, PartialEq)]
pub struct EvaluatedCameraPose {
    pub camera_id: String,
    pub location: [f64; 3],
    pub target: Option<[f64; 3]>,
    pub rotation_euler_deg: Option<[f64; 3]>,
    pub lens_mm: f64,
}

/// The complete pose of one shot at one absolute frame.
#[derive(Clone, Debug, PartialEq)]
pub struct EvaluatedFramePose {
    pub frame: i64,
    pub shot_id: String,
    /// Node poses in the shot's declaration order.
    pub nodes: Vec<EvaluatedNodePose>,
    /// Every scalar channel (`petalOpeningAngleDeg`, `segmentLit`) in
    /// channel declaration order.
    pub scalars: Vec<EvaluatedScalarChannel>,
    pub camera: EvaluatedCameraPose,
}

impl EvaluatedFramePose {
    /// The evaluated pose of one node, if the shot declares it.
    pub fn node(&self, node_id: &str) -> Option<&EvaluatedNodePose> {
        self.nodes.iter().find(|n| n.node_id == node_id)
    }

    /// The evaluated `petalOpeningAngleDeg` of one node, if bound.
    pub fn petal_opening_angle_deg(&self, node_id: &str) -> Option<f64> {
        self.node(node_id).and_then(|n| n.petal_opening_angle_deg)
    }

    /// The evaluated location of one node, if declared.
    pub fn location_of(&self, node_id: &str) -> Option<[f64; 3]> {
        self.node(node_id).map(|n| n.transform.location)
    }

    /// The evaluated world-space location of one node (§4.1 composed
    /// parent chain), if declared. Equal to [`Self::location_of`] for
    /// root-level nodes.
    pub fn world_location_of(&self, node_id: &str) -> Option<[f64; 3]> {
        self.node(node_id).map(|n| n.world_location)
    }
}

/// Rejection of a sequence-level continuity check.
#[derive(Clone, Debug, PartialEq)]
pub enum ContinuityError {
    /// The sequence is empty.
    EmptySequence,
    /// A pose evaluation failed while sampling the sequence.
    Pose(PoseEvalError),
    /// No shot declares the required node.
    SubjectNotFound { node_id: String },
    /// The subject never moves in screen space, so no left-to-right
    /// action exists to preserve.
    NoScreenMotion { node_id: String },
    /// A shot's net screen-space displacement is not to the right.
    ScreenDirectionReversed {
        shot_id: String,
        node_id: String,
        dot: f64,
    },
    /// Within one shot the subject's screen-right coordinate decreased
    /// between consecutive frames (action reversed inside the shot).
    ScreenMotionReversed {
        shot_id: String,
        node_id: String,
        frame: i64,
        previous: f64,
        current: f64,
    },
    /// The petal angle is non-zero before the contact frame.
    PetalOpenedBeforeContact {
        shot_id: String,
        frame: i64,
        angle: f64,
    },
    /// The petal angle decreased at or after contact.
    PetalNotMonotonicAfterContact {
        shot_id: String,
        frame: i64,
        previous: f64,
        angle: f64,
    },
    /// At the hold start the flower has not opened (`angle <= 0`).
    PetalNotOpenedAtHold {
        shot_id: String,
        frame: i64,
        angle: f64,
    },
    /// A frame inside the final hold differs from the hold's first pose.
    FinalHoldViolated {
        shot_id: String,
        frame: i64,
        expected: f64,
        angle: f64,
    },
    /// `hold_start_frame` must be after `contact_frame`.
    InvalidContactOrHold {
        contact_frame: i64,
        hold_start_frame: i64,
    },
    /// No shot covers the frame (used for the hold start).
    FrameNotCovered { frame: i64 },
}

impl fmt::Display for ContinuityError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptySequence => write!(f, "empty shot sequence"),
            Self::Pose(err) => write!(f, "{err}"),
            Self::SubjectNotFound { node_id } => {
                write!(f, "no shot declares subject node {node_id}")
            }
            Self::NoScreenMotion { node_id } => {
                write!(f, "subject {node_id} never moves in screen space")
            }
            Self::ScreenDirectionReversed { shot_id, node_id, dot } => write!(
                f,
                "subject {node_id} in shot {shot_id} moves against screen-right (dot {dot})"
            ),
            Self::ScreenMotionReversed { shot_id, node_id, frame, previous, current } => {
                write!(
                    f,
                    "subject {node_id} in shot {shot_id} reverses screen motion at frame {frame} ({previous} -> {current})"
                )
            }
            Self::PetalOpenedBeforeContact { shot_id, frame, angle } => write!(
                f,
                "flower in shot {shot_id} is open (angle {angle}) before contact at frame {frame}"
            ),
            Self::PetalNotMonotonicAfterContact { shot_id, frame, previous, angle } => write!(
                f,
                "flower in shot {shot_id} closes after contact at frame {frame} ({previous} -> {angle})"
            ),
            Self::PetalNotOpenedAtHold { shot_id, frame, angle } => write!(
                f,
                "flower in shot {shot_id} has not opened by hold frame {frame} (angle {angle})"
            ),
            Self::FinalHoldViolated { shot_id, frame, expected, angle } => write!(
                f,
                "final hold violated in shot {shot_id} at frame {frame} (expected {expected}, got {angle})"
            ),
            Self::InvalidContactOrHold { contact_frame, hold_start_frame } => write!(
                f,
                "hold start {hold_start_frame} must be after contact frame {contact_frame}"
            ),
            Self::FrameNotCovered { frame } => {
                write!(f, "no shot covers frame {frame}")
            }
        }
    }
}
impl std::error::Error for ContinuityError {}
impl From<PoseEvalError> for ContinuityError {
    fn from(err: PoseEvalError) -> Self {
        Self::Pose(err)
    }
}

fn invalid(shot_id: &str, ch: &KeyframeChannel, frame: i64, reason: &'static str) -> PoseEvalError {
    PoseEvalError::InvalidKeyframeValue {
        shot_id: shot_id.to_string(),
        node_id: ch.node_id.clone(),
        property: ch.property.as_str().to_string(),
        frame,
        reason,
    }
}

/// Structural validation of one channel, independent of the sampled
/// frame: non-empty, known interpolation/property, strictly increasing
/// keyframes, correct value shapes (handles included), and the
/// `segmentLit`-is-constant rule.
fn validate_channel(shot_id: &str, ch: &KeyframeChannel) -> Result<(), PoseEvalError> {
    let property = ch.property.as_str().to_string();
    if matches!(ch.property, AnimProperty::Unsupported(_)) {
        return Err(PoseEvalError::UnsupportedProperty {
            shot_id: shot_id.to_string(),
            node_id: ch.node_id.clone(),
            property,
        });
    }
    if ch.interpolation == Interpolation::Unsupported {
        return Err(PoseEvalError::UnsupportedInterpolation {
            shot_id: shot_id.to_string(),
            node_id: ch.node_id.clone(),
            property,
            interpolation: ch.interpolation_name.clone(),
        });
    }
    if ch.property == AnimProperty::SegmentLit && ch.interpolation != Interpolation::Constant {
        return Err(PoseEvalError::NonConstantSegmentLit {
            shot_id: shot_id.to_string(),
            node_id: ch.node_id.clone(),
        });
    }
    if ch.keyframes.is_empty() {
        return Err(PoseEvalError::EmptyChannel {
            shot_id: shot_id.to_string(),
            node_id: ch.node_id.clone(),
            property,
        });
    }
    let vec3 = ch.property.is_vec3();
    for (i, key) in ch.keyframes.iter().enumerate() {
        if i > 0 && key.frame <= ch.keyframes[i - 1].frame {
            return Err(PoseEvalError::NonMonotonicKeyframe {
                shot_id: shot_id.to_string(),
                node_id: ch.node_id.clone(),
                property: property.clone(),
                frame: key.frame,
            });
        }
        check_shape(shot_id, ch, key.frame, &key.value, vec3)?;
        // `segmentLit` is binary: `constant` interpolation alone does not
        // stop a keyframe from declaring a fractional or out-of-domain
        // emissive state (0.5, 2.0, NaN, ...), so every keyframe value
        // must be finite and exactly 0.0 or 1.0.
        if ch.property == AnimProperty::SegmentLit {
            if let Some(v) = key.value.as_scalar() {
                if !v.is_finite() || (v != 0.0 && v != 1.0) {
                    return Err(invalid(
                        shot_id,
                        ch,
                        key.frame,
                        "segmentLit must be exactly 0 or 1",
                    ));
                }
            }
        }
        // Handles carry absolute values with the value shape (§7), so
        // any handle that is present — Bézier or not — must be correctly
        // shaped and finite; a non-finite handle would poison every
        // interpolated frame of the segment.
        if let Some(handle) = &key.handle_out {
            check_shape(shot_id, ch, key.frame, handle, vec3)?;
        }
        if let Some(handle) = &key.handle_in {
            check_shape(shot_id, ch, key.frame, handle, vec3)?;
        }
    }
    Ok(())
}

fn check_shape(
    shot_id: &str,
    ch: &KeyframeChannel,
    frame: i64,
    value: &KeyframeValue,
    vec3: bool,
) -> Result<(), PoseEvalError> {
    // Shape first, then finiteness: every component of a correctly
    // shaped value or Bézier handle must be finite (§1.1, §7), so no
    // `NaN`/`±Inf` keyframe or handle can reach interpolation.
    if vec3 {
        match value.as_vec3() {
            Some(components) if components.iter().all(|v| v.is_finite()) => Ok(()),
            Some(_) => Err(invalid(shot_id, ch, frame, "value must be finite")),
            None => Err(invalid(
                shot_id,
                ch,
                frame,
                "vec3 property needs a 3-component value",
            )),
        }
    } else {
        match value.as_scalar() {
            Some(v) if v.is_finite() => Ok(()),
            Some(_) => Err(invalid(shot_id, ch, frame, "value must be finite")),
            None => Err(invalid(
                shot_id,
                ch,
                frame,
                "scalar property needs one number",
            )),
        }
    }
}

fn non_finite(shot_id: &str, node_id: Option<&str>, field: &'static str) -> PoseEvalError {
    PoseEvalError::NonFiniteValue {
        shot_id: shot_id.to_string(),
        node_id: node_id.map(str::to_string),
        field,
    }
}

fn require_vec3_finite(
    shot_id: &str,
    node_id: Option<&str>,
    field: &'static str,
    value: [f64; 3],
) -> Result<(), PoseEvalError> {
    if value.iter().all(|v| v.is_finite()) {
        Ok(())
    } else {
        Err(non_finite(shot_id, node_id, field))
    }
}

/// Reject non-finite static node transforms and camera fields before
/// any evaluation, so a public `ShotDocument` can never evaluate to a
/// pose containing `NaN` or `±Inf` through an unkeyframed field.
fn validate_static_finite(doc: &ShotDocument) -> Result<(), PoseEvalError> {
    let shot_id = doc.shot_id.as_str();
    for node in &doc.nodes {
        let node_id = node.node_id.as_str();
        require_vec3_finite(shot_id, Some(node_id), "location", node.transform.location)?;
        require_vec3_finite(
            shot_id,
            Some(node_id),
            "rotationEulerDeg",
            node.transform.rotation_euler_deg,
        )?;
        require_vec3_finite(shot_id, Some(node_id), "scale", node.transform.scale)?;
    }
    let camera = &doc.camera;
    require_vec3_finite(shot_id, None, "camera.location", camera.location)?;
    if let Some(target) = camera.target {
        require_vec3_finite(shot_id, None, "camera.target", target)?;
    }
    if let Some(rotation) = camera.rotation_euler_deg {
        require_vec3_finite(shot_id, None, "camera.rotationEulerDeg", rotation)?;
    }
    for (field, value) in [
        ("camera.lensMm", camera.lens_mm),
        ("camera.sensorWidthMm", camera.sensor_width_mm),
        ("camera.clipStart", camera.clip_start),
        ("camera.clipEnd", camera.clip_end),
    ] {
        if !value.is_finite() {
            return Err(non_finite(shot_id, None, field));
        }
    }
    Ok(())
}

/// Rotate `point` by Euler XYZ degrees (§1.2): X first, then Y, then
/// Z — i.e. `Rz * Ry * Rx * point`, matching `camera_forward`.
fn rotate_euler_xyz_deg(point: [f64; 3], rotation_deg: [f64; 3]) -> [f64; 3] {
    let (sx, cx) = rotation_deg[0].to_radians().sin_cos();
    let (sy, cy) = rotation_deg[1].to_radians().sin_cos();
    let (sz, cz) = rotation_deg[2].to_radians().sin_cos();
    // Rx
    let p = [
        point[0],
        cx * point[1] - sx * point[2],
        sx * point[1] + cx * point[2],
    ];
    // Ry
    let p = [cy * p[0] + sy * p[2], p[1], -sy * p[0] + cy * p[2]];
    // Rz
    [cz * p[0] - sz * p[1], sz * p[0] + cz * p[1], p[2]]
}

/// World location of node `index` (§4.1): walk the parent chain to the
/// root, applying each ancestor's local transform as
/// `ancestor.location + R_ancestor * (S_ancestor * p)` (component-wise
/// scale, then XYZ rotation, then translation) from the immediate
/// parent outward. Unknown parents and cycles are clean errors.
fn world_location_of_index(
    shot_id: &str,
    index: usize,
    node_ids: &[String],
    parents: &[Option<String>],
    transforms: &[Transform3D],
    index_of: &std::collections::BTreeMap<&str, usize>,
) -> Result<[f64; 3], PoseEvalError> {
    let mut point = transforms[index].location;
    let mut visited: BTreeSet<usize> = BTreeSet::new();
    visited.insert(index);
    let mut current = index;
    while let Some(parent_id) = &parents[current] {
        let parent_index = index_of.get(parent_id.as_str()).copied().ok_or_else(|| {
            PoseEvalError::UnknownParentNode {
                shot_id: shot_id.to_string(),
                node_id: node_ids[current].clone(),
                parent_node_id: parent_id.clone(),
            }
        })?;
        if !visited.insert(parent_index) {
            return Err(PoseEvalError::NodeParentCycle {
                shot_id: shot_id.to_string(),
                node_id: node_ids[parent_index].clone(),
            });
        }
        let parent = transforms[parent_index];
        let scaled = [
            point[0] * parent.scale[0],
            point[1] * parent.scale[1],
            point[2] * parent.scale[2],
        ];
        let rotated = rotate_euler_xyz_deg(scaled, parent.rotation_euler_deg);
        point = [
            parent.location[0] + rotated[0],
            parent.location[1] + rotated[1],
            parent.location[2] + rotated[2],
        ];
        current = parent_index;
    }
    require_vec3_finite(shot_id, Some(&node_ids[index]), "worldLocation", point)?;
    Ok(point)
}

/// One scalar component under one interpolation mode. `t` is clamped by
/// the caller to `[0, 1]` and is only used by linear/Bézier.
fn interp_scalar(
    mode: Interpolation,
    t: f64,
    v0: f64,
    v1: f64,
    handle_out: Option<f64>,
    handle_in: Option<f64>,
) -> f64 {
    match mode {
        Interpolation::Constant => v0,
        Interpolation::Linear => (1.0 - t) * v0 + t * v1,
        Interpolation::Bezier => {
            // Missing handles fall back to the linear handles, for which
            // the cubic reduces exactly to linear interpolation.
            let h_out = handle_out.unwrap_or(v0 + (v1 - v0) / 3.0);
            let h_in = handle_in.unwrap_or(v0 + 2.0 * (v1 - v0) / 3.0);
            let u = 1.0 - t;
            u * u * u * v0 + 3.0 * u * u * t * h_out + 3.0 * u * t * t * h_in + t * t * t * v1
        }
        Interpolation::Unsupported => v0,
    }
}

/// Index `i` of the segment `[keys[i], keys[i+1])` containing `frame`.
/// Callers clamp frames outside `[first, last]` before calling, and
/// `validate_channel` has already established strictly increasing frames.
fn segment_index(ch: &KeyframeChannel, frame: i64) -> usize {
    let mut i = 0;
    while i + 1 < ch.keyframes.len() && ch.keyframes[i + 1].frame <= frame {
        i += 1;
    }
    i
}

fn segment_t(ch: &KeyframeChannel, i: usize, frame: i64) -> f64 {
    let f0 = ch.keyframes[i].frame;
    let f1 = ch.keyframes[i + 1].frame;
    // `i128` subtraction: `i64::MAX - i64::MIN` overflows `i64` (panics in
    // debug, wraps in release) for extreme strictly-increasing keyframes.
    (frame as i128 - f0 as i128) as f64 / (f1 as i128 - f0 as i128) as f64
}

fn eval_scalar(shot_id: &str, ch: &KeyframeChannel, frame: i64) -> Result<f64, PoseEvalError> {
    let scalar = |v: &KeyframeValue| v.as_scalar();
    let first = &ch.keyframes[0];
    let last = &ch.keyframes[ch.keyframes.len() - 1];
    if frame <= first.frame {
        return scalar(&first.value)
            .ok_or_else(|| invalid(shot_id, ch, first.frame, "scalar property needs one number"));
    }
    if frame >= last.frame {
        return scalar(&last.value)
            .ok_or_else(|| invalid(shot_id, ch, last.frame, "scalar property needs one number"));
    }
    let i = segment_index(ch, frame);
    let (k0, k1) = (&ch.keyframes[i], &ch.keyframes[i + 1]);
    let v0 = scalar(&k0.value)
        .ok_or_else(|| invalid(shot_id, ch, k0.frame, "scalar property needs one number"))?;
    let v1 = scalar(&k1.value)
        .ok_or_else(|| invalid(shot_id, ch, k1.frame, "scalar property needs one number"))?;
    let h_out =
        match &k0.handle_out {
            Some(h) => Some(scalar(h).ok_or_else(|| {
                invalid(shot_id, ch, k0.frame, "scalar property needs one number")
            })?),
            None => None,
        };
    let h_in =
        match &k1.handle_in {
            Some(h) => Some(scalar(h).ok_or_else(|| {
                invalid(shot_id, ch, k1.frame, "scalar property needs one number")
            })?),
            None => None,
        };
    let t = segment_t(ch, i, frame);
    Ok(interp_scalar(ch.interpolation, t, v0, v1, h_out, h_in))
}

fn eval_vec3(shot_id: &str, ch: &KeyframeChannel, frame: i64) -> Result<[f64; 3], PoseEvalError> {
    let vec3 = |v: &KeyframeValue| v.as_vec3();
    let first = &ch.keyframes[0];
    let last = &ch.keyframes[ch.keyframes.len() - 1];
    if frame <= first.frame {
        return vec3(&first.value).ok_or_else(|| {
            invalid(
                shot_id,
                ch,
                first.frame,
                "vec3 property needs a 3-component value",
            )
        });
    }
    if frame >= last.frame {
        return vec3(&last.value).ok_or_else(|| {
            invalid(
                shot_id,
                ch,
                last.frame,
                "vec3 property needs a 3-component value",
            )
        });
    }
    let i = segment_index(ch, frame);
    let (k0, k1) = (&ch.keyframes[i], &ch.keyframes[i + 1]);
    let need = |v: &KeyframeValue, f: i64, shot_id: &str, ch: &KeyframeChannel| {
        vec3(v).ok_or_else(|| invalid(shot_id, ch, f, "vec3 property needs a 3-component value"))
    };
    let v0 = need(&k0.value, k0.frame, shot_id, ch)?;
    let v1 = need(&k1.value, k1.frame, shot_id, ch)?;
    let h_out = match &k0.handle_out {
        Some(h) => Some(need(h, k0.frame, shot_id, ch)?),
        None => None,
    };
    let h_in = match &k1.handle_in {
        Some(h) => Some(need(h, k1.frame, shot_id, ch)?),
        None => None,
    };
    let t = segment_t(ch, i, frame);
    let mut out = [0.0; 3];
    for c in 0..3 {
        out[c] = interp_scalar(
            ch.interpolation,
            t,
            v0[c],
            v1[c],
            h_out.map(|h| h[c]),
            h_in.map(|h| h[c]),
        );
    }
    Ok(out)
}

/// Evaluate the complete pose of `doc` at absolute `frame`.
///
/// Pure and stateless: the result depends only on `doc` and `frame`.
/// `frame` must lie in `[doc.frame_interval.start_frame,
/// doc.frame_interval.end_frame)`; anything else is
/// [`PoseEvalError::FrameOutOfRange`]. Every declared node's transform
/// starts from its static `transform` and is overridden component-wise by
/// any `location` / `rotationEulerDeg` / `scale` channel; scalar channels
/// populate `petal_opening_angle_deg` / `segment_lit` and `scalars`. The
/// camera pose is the shot's locked-off declared camera.
pub fn evaluate_shot_pose(
    doc: &ShotDocument,
    frame: i64,
) -> Result<EvaluatedFramePose, PoseEvalError> {
    let start_frame = doc.frame_interval.start_frame;
    let end_frame = doc.frame_interval.end_frame;
    if frame < start_frame || frame >= end_frame {
        return Err(PoseEvalError::FrameOutOfRange {
            shot_id: doc.shot_id.clone(),
            frame,
            start_frame,
            end_frame,
        });
    }
    let mut node_ids: BTreeSet<&str> = BTreeSet::new();
    for node in &doc.nodes {
        if !node_ids.insert(node.node_id.as_str()) {
            return Err(PoseEvalError::DuplicateNode {
                shot_id: doc.shot_id.clone(),
                node_id: node.node_id.clone(),
            });
        }
    }
    let mut seen: BTreeSet<(&str, &str)> = BTreeSet::new();
    for ch in &doc.channels {
        if !seen.insert((ch.node_id.as_str(), ch.property.as_str())) {
            return Err(PoseEvalError::DuplicateChannel {
                shot_id: doc.shot_id.clone(),
                node_id: ch.node_id.clone(),
                property: ch.property.as_str().to_string(),
            });
        }
        if !node_ids.contains(ch.node_id.as_str()) {
            return Err(PoseEvalError::UnknownNodeRef {
                shot_id: doc.shot_id.clone(),
                node_id: ch.node_id.clone(),
                property: ch.property.as_str().to_string(),
            });
        }
        validate_channel(&doc.shot_id, ch)?;
    }
    validate_static_finite(doc)?;

    let mut scalars = Vec::new();
    for ch in &doc.channels {
        if matches!(
            ch.property,
            AnimProperty::PetalOpeningAngleDeg | AnimProperty::SegmentLit
        ) {
            let value = eval_scalar(&doc.shot_id, ch, frame)?;
            if !value.is_finite() {
                return Err(non_finite(&doc.shot_id, Some(&ch.node_id), "scalarValue"));
            }
            scalars.push(EvaluatedScalarChannel {
                node_id: ch.node_id.clone(),
                property: ch.property.clone(),
                value,
            });
        }
    }

    // First pass: local transforms and scalar fields per node. World
    // locations need every node's evaluated transform, so they are
    // composed in a second pass (§4.1).
    let mut local: Vec<(Transform3D, Option<f64>, Option<f64>)> =
        Vec::with_capacity(doc.nodes.len());
    for node in &doc.nodes {
        let mut transform = node.transform;
        let mut petal_opening_angle_deg = None;
        let mut segment_lit = None;
        for ch in doc.channels.iter().filter(|c| c.node_id == node.node_id) {
            match ch.property {
                AnimProperty::Location => transform.location = eval_vec3(&doc.shot_id, ch, frame)?,
                AnimProperty::RotationEulerDeg => {
                    transform.rotation_euler_deg = eval_vec3(&doc.shot_id, ch, frame)?;
                }
                AnimProperty::Scale => transform.scale = eval_vec3(&doc.shot_id, ch, frame)?,
                AnimProperty::PetalOpeningAngleDeg => {
                    petal_opening_angle_deg = Some(eval_scalar(&doc.shot_id, ch, frame)?);
                }
                AnimProperty::SegmentLit => {
                    segment_lit = Some(eval_scalar(&doc.shot_id, ch, frame)?);
                }
                AnimProperty::Unsupported(_) => {
                    return Err(PoseEvalError::UnsupportedProperty {
                        shot_id: doc.shot_id.clone(),
                        node_id: ch.node_id.clone(),
                        property: ch.property.as_str().to_string(),
                    });
                }
            }
        }
        // Finite inputs can still overflow interpolation arithmetic;
        // never let a non-finite evaluated transform escape as `Ok`.
        require_vec3_finite(
            &doc.shot_id,
            Some(&node.node_id),
            "location",
            transform.location,
        )?;
        require_vec3_finite(
            &doc.shot_id,
            Some(&node.node_id),
            "rotationEulerDeg",
            transform.rotation_euler_deg,
        )?;
        require_vec3_finite(&doc.shot_id, Some(&node.node_id), "scale", transform.scale)?;
        for scalar in [petal_opening_angle_deg, segment_lit].into_iter().flatten() {
            if !scalar.is_finite() {
                return Err(non_finite(&doc.shot_id, Some(&node.node_id), "scalarValue"));
            }
        }
        local.push((transform, petal_opening_angle_deg, segment_lit));
    }

    let node_ids_vec: Vec<String> = doc.nodes.iter().map(|n| n.node_id.clone()).collect();
    let parents: Vec<Option<String>> = doc.nodes.iter().map(|n| n.parent_node_id.clone()).collect();
    let transforms: Vec<Transform3D> = local.iter().map(|(t, _, _)| *t).collect();
    let mut index_of: std::collections::BTreeMap<&str, usize> = std::collections::BTreeMap::new();
    for (i, id) in node_ids_vec.iter().enumerate() {
        index_of.entry(id.as_str()).or_insert(i);
    }
    let mut nodes = Vec::with_capacity(doc.nodes.len());
    for (i, node) in doc.nodes.iter().enumerate() {
        let world_location = world_location_of_index(
            &doc.shot_id,
            i,
            &node_ids_vec,
            &parents,
            &transforms,
            &index_of,
        )?;
        let (transform, petal_opening_angle_deg, segment_lit) = local[i];
        nodes.push(EvaluatedNodePose {
            node_id: node.node_id.clone(),
            parent_node_id: node.parent_node_id.clone(),
            transform,
            world_location,
            petal_opening_angle_deg,
            segment_lit,
        });
    }

    Ok(EvaluatedFramePose {
        frame,
        shot_id: doc.shot_id.clone(),
        nodes,
        scalars,
        camera: EvaluatedCameraPose {
            camera_id: doc.camera.camera_id.clone(),
            location: doc.camera.location,
            target: doc.camera.target,
            rotation_euler_deg: doc.camera.rotation_euler_deg,
            lens_mm: doc.camera.lens_mm,
        },
    })
}

/// Evaluate the pose of `frame` in whichever shot of the sequence covers
/// it (the first such shot, in slice order). Frames no shot covers are
/// [`PoseEvalError::FrameOutOfRange`] over the sequence's overall span.
pub fn evaluate_sequence_pose(
    shots: &[ShotDocument],
    frame: i64,
) -> Result<EvaluatedFramePose, PoseEvalError> {
    for shot in shots {
        if frame >= shot.frame_interval.start_frame && frame < shot.frame_interval.end_frame {
            return evaluate_shot_pose(shot, frame);
        }
    }
    let start_frame = shots
        .iter()
        .map(|s| s.frame_interval.start_frame)
        .min()
        .unwrap_or(0);
    let end_frame = shots
        .iter()
        .map(|s| s.frame_interval.end_frame)
        .max()
        .unwrap_or(0);
    Err(PoseEvalError::FrameOutOfRange {
        shot_id: String::new(),
        frame,
        start_frame,
        end_frame,
    })
}

fn camera_forward(
    camera_id: &str,
    location: [f64; 3],
    target: Option<[f64; 3]>,
    rotation: Option<[f64; 3]>,
) -> Result<[f64; 3], PoseEvalError> {
    let degenerate = || PoseEvalError::DegenerateCamera {
        shot_id: camera_id.to_string(),
    };
    if let Some(target) = target {
        if !location.iter().all(|v| v.is_finite()) || !target.iter().all(|v| v.is_finite()) {
            return Err(degenerate());
        }
        let d = [
            target[0] - location[0],
            target[1] - location[1],
            target[2] - location[2],
        ];
        let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
        if len == 0.0 || !len.is_finite() {
            return Err(degenerate());
        }
        let forward = [d[0] / len, d[1] / len, d[2] / len];
        if !forward.iter().all(|v| v.is_finite()) {
            return Err(degenerate());
        }
        return Ok(forward);
    }
    if let Some(rot) = rotation {
        if !rot.iter().all(|v| v.is_finite()) {
            return Err(degenerate());
        }
        // Euler XYZ (X first, then Y, then Z — §1.2) applied to the v1
        // forward axis [0, 1, 0]; the result is already unit length.
        let (sx, cx) = rot[0].to_radians().sin_cos();
        let (sy, cy) = rot[1].to_radians().sin_cos();
        let (sz, cz) = rot[2].to_radians().sin_cos();
        let forward = [sx * sy * cz - cx * sz, sx * sy * sz + cx * cz, sx * cy];
        if !forward.iter().all(|v| v.is_finite()) {
            return Err(degenerate());
        }
        return Ok(forward);
    }
    Err(degenerate())
}

fn right_from_forward(camera_id: &str, forward: [f64; 3]) -> Result<[f64; 3], PoseEvalError> {
    // right = normalize(cross(forward, world_up)), world_up = [0, 0, 1]
    // in the pinned v1 frame (§1.1), so right = [forward.y, -forward.x, 0]
    // normalized. A forward parallel to world up has no right axis.
    let raw = [forward[1], -forward[0], 0.0];
    let len = (raw[0] * raw[0] + raw[1] * raw[1]).sqrt();
    if len == 0.0 || !len.is_finite() {
        return Err(PoseEvalError::DegenerateCamera {
            shot_id: camera_id.to_string(),
        });
    }
    Ok([raw[0] / len, raw[1] / len, 0.0])
}

/// Unit forward axis of a declared camera (`target` aim, or the Euler
/// aim rotated from `[0, 1, 0]`).
pub fn camera_forward_axis(camera: &CameraDef) -> Result<[f64; 3], PoseEvalError> {
    let degenerate = || PoseEvalError::DegenerateCamera {
        shot_id: camera.camera_id.clone(),
    };
    if !camera.location.iter().all(|v| v.is_finite()) {
        return Err(degenerate());
    }
    if let Some(target) = camera.target {
        if !target.iter().all(|v| v.is_finite()) {
            return Err(degenerate());
        }
    }
    let forward = camera_forward(
        &camera.camera_id,
        camera.location,
        camera.target,
        camera.rotation_euler_deg,
    )?;
    if !forward.iter().all(|v| v.is_finite()) {
        return Err(degenerate());
    }
    Ok(forward)
}

/// Unit screen-right axis of a declared camera:
/// `normalize(cross(forward, world_up))` with world up `[0, 0, 1]`.
pub fn camera_right_axis(camera: &CameraDef) -> Result<[f64; 3], PoseEvalError> {
    let forward = camera_forward_axis(camera)?;
    right_from_forward(&camera.camera_id, forward)
}

/// Unit screen-right axis of an evaluated camera pose.
pub fn evaluated_camera_right_axis(
    camera: &EvaluatedCameraPose,
) -> Result<[f64; 3], PoseEvalError> {
    let forward = camera_forward(
        &camera.camera_id,
        camera.location,
        camera.target,
        camera.rotation_euler_deg,
    )?;
    right_from_forward(&camera.camera_id, forward)
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// Shots in chronological order (by `start_frame`), regardless of the
/// caller's slice order.
fn chronological(shots: &[ShotDocument]) -> Vec<&ShotDocument> {
    let mut ordered: Vec<&ShotDocument> = shots.iter().collect();
    ordered.sort_by_key(|s| s.frame_interval.start_frame);
    ordered
}

/// Require the chronological shots to partition the sequence frame range
/// with no uncovered gap: each shot after the first must start exactly
/// where its predecessor ended (`next.start_frame == prev.end_frame`).
/// A gap — between shots, before the final hold, or inside it — would
/// otherwise be silently skipped by the per-shot sampling loops below,
/// so the first uncovered frame is rejected as
/// [`ContinuityError::FrameNotCovered`]. An overlap violates the same
/// exact-partition rule and is rejected at the boundary frame.
fn check_contiguous_coverage(ordered: &[&ShotDocument]) -> Result<(), ContinuityError> {
    let mut previous_end: Option<i64> = None;
    for shot in ordered {
        if let Some(expected_start) = previous_end {
            if shot.frame_interval.start_frame != expected_start {
                return Err(ContinuityError::FrameNotCovered {
                    // For a gap this is the first uncovered frame; for an
                    // overlap it is the partition boundary that the next
                    // shot failed to start at.
                    frame: expected_start,
                });
            }
        }
        previous_end = Some(shot.frame_interval.end_frame);
    }
    Ok(())
}

/// Verify left-to-right screen action is preserved across the cuts of a
/// multi-shot sequence.
///
/// For each shot (in chronological order) the subject node's evaluated
/// *world* location (§4.1 parent composition, via
/// [`EvaluatedFramePose::world_location_of`]) is projected onto that
/// shot's camera right axis
/// (`right = normalize(cross(forward, world_up))`, world up `[0, 0, 1]`).
/// The projected coordinate must never decrease (beyond a 1e-9
/// numerical-noise tolerance) between consecutive
/// frames within a shot, and at least one shot must show net positive
/// screen-right motion (`dot(displacement, cam_right) > 0`); a camera on
/// the opposite side of the 180-degree line flips the projection and is
/// rejected. Stationary shots (the subject waiting or resting) contribute
/// a constant projection and pass. Projecting world coordinates — not
/// raw local ones — means a stationary child carried by a moving parent
/// counts as moving, and a child moving right locally under a parent
/// moving farther left counts as reversing. For root-level subjects
/// such as the benchmark bead, world and local locations coincide.
pub fn verify_left_to_right_continuity(
    shots: &[ShotDocument],
    subject_node_id: &str,
) -> Result<(), ContinuityError> {
    if shots.is_empty() {
        return Err(ContinuityError::EmptySequence);
    }
    let ordered = chronological(shots);
    check_contiguous_coverage(&ordered)?;
    let mut any_subject = false;
    let mut any_motion = false;
    for shot in ordered {
        if !shot.nodes.iter().any(|n| n.node_id == subject_node_id) {
            continue;
        }
        any_subject = true;
        let right = camera_right_axis(&shot.camera)?;
        let (start, end) = (
            shot.frame_interval.start_frame,
            shot.frame_interval.end_frame,
        );
        let mut previous: Option<f64> = None;
        let mut first_screen = 0.0;
        let mut last_screen = 0.0;
        for frame in start..end {
            let pose = evaluate_shot_pose(shot, frame)?;
            let location = pose.world_location_of(subject_node_id).ok_or_else(|| {
                ContinuityError::SubjectNotFound {
                    node_id: subject_node_id.to_string(),
                }
            })?;
            let screen = dot(location, right);
            if previous.is_none() {
                first_screen = screen;
            }
            if let Some(prev) = previous {
                // A constant-valued linear segment can wobble by ~1 ulp
                // between frames ((1-t)*v + t*v != v bitwise for every t),
                // so only a decrease beyond numerical noise is a reversal.
                if screen < prev - 1e-9 {
                    return Err(ContinuityError::ScreenMotionReversed {
                        shot_id: shot.shot_id.clone(),
                        node_id: subject_node_id.to_string(),
                        frame,
                        previous: prev,
                        current: screen,
                    });
                }
            }
            previous = Some(screen);
            last_screen = screen;
        }
        let displacement_dot = last_screen - first_screen;
        if displacement_dot > 1e-9 {
            any_motion = true;
        } else if displacement_dot < -1e-9 {
            return Err(ContinuityError::ScreenDirectionReversed {
                shot_id: shot.shot_id.clone(),
                node_id: subject_node_id.to_string(),
                dot: displacement_dot,
            });
        }
    }
    if !any_subject {
        return Err(ContinuityError::SubjectNotFound {
            node_id: subject_node_id.to_string(),
        });
    }
    if !any_motion {
        return Err(ContinuityError::NoScreenMotion {
            node_id: subject_node_id.to_string(),
        });
    }
    Ok(())
}

/// Verify the contact-gated flower payoff across a multi-shot sequence.
///
/// For every frame before `contact_frame` the petal angle
/// (`petal_opening_angle_deg` on `petal_node_id`) must be exactly `0.0`;
/// a shot that does not declare the petal node or its channel counts as
/// closed (`0.0`). From `contact_frame` onward the angle must be
/// monotonically non-decreasing, and every frame in
/// `[hold_start_frame, sequence_end)` must hold the exact angle first
/// seen at `hold_start_frame`, which must itself be positive (the flower
/// has opened). Shots are sampled in chronological order of
/// `frame_interval.start_frame`, and they must cover the sequence
/// continuously (`next.start_frame == prev.end_frame` for every adjacent
/// pair, with `hold_start_frame` inside the covered range); any
/// uncovered gap — before or during the final hold — is
/// [`ContinuityError::FrameNotCovered`].
pub fn verify_contact_gated_payoff(
    shots: &[ShotDocument],
    contact_frame: i64,
    hold_start_frame: i64,
    petal_node_id: &str,
) -> Result<(), ContinuityError> {
    if shots.is_empty() {
        return Err(ContinuityError::EmptySequence);
    }
    if hold_start_frame <= contact_frame {
        return Err(ContinuityError::InvalidContactOrHold {
            contact_frame,
            hold_start_frame,
        });
    }
    let ordered = chronological(shots);
    // No frame may be skipped: the shots must cover the sequence range
    // continuously, and the hold itself must start inside that coverage
    // (not before the first shot or at/after the sequence end).
    check_contiguous_coverage(&ordered)?;
    let sequence_start = ordered[0].frame_interval.start_frame;
    let sequence_end = ordered[ordered.len() - 1].frame_interval.end_frame;
    if hold_start_frame < sequence_start || hold_start_frame >= sequence_end {
        return Err(ContinuityError::FrameNotCovered {
            frame: hold_start_frame,
        });
    }
    let mut previous_after_contact: Option<f64> = None;
    let mut hold_angle: Option<f64> = None;
    for shot in ordered {
        let (start, end) = (
            shot.frame_interval.start_frame,
            shot.frame_interval.end_frame,
        );
        for frame in start..end {
            let pose = evaluate_shot_pose(shot, frame)?;
            let angle = pose.petal_opening_angle_deg(petal_node_id).unwrap_or(0.0);
            if frame < contact_frame && angle != 0.0 {
                return Err(ContinuityError::PetalOpenedBeforeContact {
                    shot_id: shot.shot_id.clone(),
                    frame,
                    angle,
                });
            }
            if frame >= contact_frame {
                if let Some(prev) = previous_after_contact {
                    if angle < prev {
                        return Err(ContinuityError::PetalNotMonotonicAfterContact {
                            shot_id: shot.shot_id.clone(),
                            frame,
                            previous: prev,
                            angle,
                        });
                    }
                }
                previous_after_contact = Some(angle);
            }
            if frame >= hold_start_frame {
                match hold_angle {
                    None => {
                        if angle <= 0.0 {
                            return Err(ContinuityError::PetalNotOpenedAtHold {
                                shot_id: shot.shot_id.clone(),
                                frame,
                                angle,
                            });
                        }
                        hold_angle = Some(angle);
                    }
                    Some(expected) => {
                        if angle != expected {
                            return Err(ContinuityError::FinalHoldViolated {
                                shot_id: shot.shot_id.clone(),
                                frame,
                                expected,
                                angle,
                            });
                        }
                    }
                }
            }
        }
    }
    if hold_angle.is_none() {
        return Err(ContinuityError::FrameNotCovered {
            frame: hold_start_frame,
        });
    }
    Ok(())
}
