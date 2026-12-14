//! Declarative 3D shot data (`slate.shot.v1`) and its validation pipeline
//! (SLA-60; format fixed by SLA-51 in `docs/architecture/shot-format.md`).
//!
//! Pure `std` data plus a deterministic validator: schema-version dispatch,
//! pinned-reference syntax, project ownership, frame interval and the
//! 300-second ceiling, resource limits, identifier uniqueness, manifest /
//! material / hierarchy resolution, camera and transform bounds, and
//! keyframe range, monotonicity, domain, and Bézier-handle rules. Every
//! rejection is a [`ShotDiagnostic`] naming the exact shot and field, with a
//! concrete repair hint, so a producing stage can fix the data instead of
//! guessing what the renderer objected to. Nothing is clamped, sorted,
//! trimmed, or substituted into validity.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// Structured shot-validation error codes. Names mirror the `§10` pipeline
/// codes of the shot format plus the SLA-60 gate codes
/// ([`ShotErrorCode::OutOfProjectReference`],
/// [`ShotErrorCode::ResourceLimitExceeded`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ShotErrorCode {
    InvalidJson,
    UnsupportedSchemaVersion,
    SchemaInvalid,
    ArbitraryScriptForbidden,
    UnsupportedOperation,
    NonFiniteValue,
    InvalidFrameInterval,
    DurationOutOfRange,
    ResourceLimitExceeded,
    DuplicateNodeId,
    DuplicateMaterialId,
    DuplicateLightId,
    DuplicateAssetRef,
    DuplicateChannel,
    AssetRevisionMismatch,
    OutOfProjectReference,
    UnknownAssetRef,
    UnknownMaterialRef,
    UnknownParentNode,
    NodeParentCycle,
    InvalidResolution,
    InvalidCameraClipping,
    InvalidCamera,
    InvalidGeometry,
    InvalidTransform,
    UnknownNodeRef,
    KeyframeOutOfRange,
    NonMonotonicKeyframe,
    InvalidKeyframeValue,
    BezierHandleMissing,
}

impl ShotErrorCode {
    /// Stable machine code, e.g. `UNKNOWN_ASSET_REF`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::InvalidJson => "INVALID_JSON",
            Self::UnsupportedSchemaVersion => "UNSUPPORTED_SCHEMA_VERSION",
            Self::SchemaInvalid => "SCHEMA_INVALID",
            Self::ArbitraryScriptForbidden => "ARBITRARY_SCRIPT_FORBIDDEN",
            Self::UnsupportedOperation => "UNSUPPORTED_OPERATION",
            Self::NonFiniteValue => "NON_FINITE_VALUE",
            Self::InvalidFrameInterval => "INVALID_FRAME_INTERVAL",
            Self::DurationOutOfRange => "DURATION_OUT_OF_RANGE",
            Self::ResourceLimitExceeded => "RESOURCE_LIMIT_EXCEEDED",
            Self::DuplicateNodeId => "DUPLICATE_NODE_ID",
            Self::DuplicateMaterialId => "DUPLICATE_MATERIAL_ID",
            Self::DuplicateLightId => "DUPLICATE_LIGHT_ID",
            Self::DuplicateAssetRef => "DUPLICATE_ASSET_REF",
            Self::DuplicateChannel => "DUPLICATE_CHANNEL",
            Self::AssetRevisionMismatch => "ASSET_REVISION_MISMATCH",
            Self::OutOfProjectReference => "OUT_OF_PROJECT_REFERENCE",
            Self::UnknownAssetRef => "UNKNOWN_ASSET_REF",
            Self::UnknownMaterialRef => "UNKNOWN_MATERIAL_REF",
            Self::UnknownParentNode => "UNKNOWN_PARENT_NODE",
            Self::NodeParentCycle => "NODE_PARENT_CYCLE",
            Self::InvalidResolution => "INVALID_RESOLUTION",
            Self::InvalidCameraClipping => "INVALID_CAMERA_CLIPPING",
            Self::InvalidCamera => "INVALID_CAMERA",
            Self::InvalidGeometry => "INVALID_GEOMETRY",
            Self::InvalidTransform => "INVALID_TRANSFORM",
            Self::UnknownNodeRef => "UNKNOWN_NODE_REF",
            Self::KeyframeOutOfRange => "KEYFRAME_OUT_OF_RANGE",
            Self::NonMonotonicKeyframe => "NON_MONOTONIC_KEYFRAME",
            Self::InvalidKeyframeValue => "INVALID_KEYFRAME_VALUE",
            Self::BezierHandleMissing => "BEZIER_HANDLE_MISSING",
        }
    }
}
impl fmt::Display for ShotErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Remove raw control / line-terminator characters so a diagnostic can never
/// inject a line into a log. Values are escaped, never repaired.
pub fn sanitize_shot_text(value: &str) -> String {
    value.escape_debug().to_string()
}

/// One repairable validation failure: the exact shot, the exact field path
/// (e.g. `nodes[2].assetRef`, `camera.clipEnd`,
/// `animation[0].keyframes[2].frame`, `projectRef`), the stable code, a
/// sanitized message, and a concrete repair hint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShotDiagnostic {
    pub shot_id: String,
    pub field: String,
    pub code: ShotErrorCode,
    pub message: String,
    pub repair_hint: String,
}

impl ShotDiagnostic {
    pub fn new(
        shot_id: impl Into<String>,
        field: impl Into<String>,
        code: ShotErrorCode,
        message: impl Into<String>,
        repair_hint: impl Into<String>,
    ) -> Self {
        Self {
            shot_id: sanitize_shot_text(&shot_id.into()),
            field: sanitize_shot_text(&field.into()),
            code,
            message: sanitize_shot_text(&message.into()),
            repair_hint: sanitize_shot_text(&repair_hint.into()),
        }
    }
}
impl fmt::Display for ShotDiagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} at {} (shot {}): {} Repair: {}",
            self.code, self.field, self.shot_id, self.message, self.repair_hint
        )
    }
}
impl std::error::Error for ShotDiagnostic {}

fn diag(
    doc: &ShotDocument,
    field: impl Into<String>,
    code: ShotErrorCode,
    message: impl Into<String>,
    repair_hint: impl Into<String>,
) -> ShotDiagnostic {
    ShotDiagnostic::new(doc.shot_id.clone(), field, code, message, repair_hint)
}

/// Configurable resource ceilings for one shot. Defaults keep the benchmark
/// shots far inside every bound; `max_duration_seconds` is the normative
/// 300-second ceiling of the format.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShotValidationLimits {
    pub max_nodes: usize,
    pub max_keyframes: usize,
    pub max_materials: usize,
    pub max_lights: usize,
    pub max_channels: usize,
    pub max_asset_manifest: usize,
    pub max_duration_seconds: u32,
    /// Raw JSON byte ceiling, checked before any parsing allocation.
    pub max_json_bytes: usize,
    /// JSON nesting depth ceiling, checked during parsing.
    pub max_json_depth: usize,
    /// Total JSON values (elements, including object keys) ceiling.
    pub max_json_elements: usize,
    /// Decoded JSON string byte ceiling, checked during parsing.
    pub max_string_bytes: usize,
}
impl Default for ShotValidationLimits {
    fn default() -> Self {
        Self {
            max_nodes: 1_000,
            max_keyframes: 10_000,
            max_materials: 256,
            max_lights: 64,
            max_channels: 256,
            max_asset_manifest: 256,
            max_duration_seconds: 300,
            max_json_bytes: 2 * 1024 * 1024,
            max_json_depth: 32,
            max_json_elements: 100_000,
            max_string_bytes: 65_536,
        }
    }
}

/// One `assetManifest` entry: the pinned assets this shot may use.
#[derive(Clone, Debug, PartialEq)]
pub struct AssetDeclaration {
    pub asset_ref: String,
    pub revision: i64,
}

/// The pinned v1 coordinate system (const values, §1.1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CoordinateSystem {
    pub handedness: String,
    pub up_axis: String,
    pub forward_axis: String,
    pub right_axis: String,
    pub units: String,
}
impl Default for CoordinateSystem {
    fn default() -> Self {
        Self {
            handedness: "right-handed".to_string(),
            up_axis: "z".to_string(),
            forward_axis: "y".to_string(),
            right_axis: "x".to_string(),
            units: "meters".to_string(),
        }
    }
}

/// Half-open absolute frame interval `[start_frame, end_frame)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameInterval {
    pub start_frame: i64,
    pub end_frame: i64,
}

/// Output resolution in pixels (vertical 9:16 by the format).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Resolution {
    pub width_px: i64,
    pub height_px: i64,
}

/// Full node transform triple (§4.1): no component may be omitted.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Transform3D {
    pub location: [f64; 3],
    pub rotation_euler_deg: [f64; 3],
    pub scale: [f64; 3],
}

/// Closed primitive set (§4.2). `Unsupported` keeps an unknown shape
/// representable so validation can report `UNSUPPORTED_OPERATION` for the
/// exact node instead of failing to load the document.
#[derive(Clone, Debug, PartialEq)]
pub enum GeometryDef {
    Box {
        size: [f64; 3],
    },
    Sphere {
        radius: f64,
    },
    Cylinder {
        radius: f64,
        depth: f64,
    },
    Cone {
        radius: f64,
        depth: f64,
    },
    Plane {
        size: [f64; 2],
    },
    Torus {
        major_radius: f64,
        minor_radius: f64,
    },
    Unsupported {
        shape: String,
    },
}
impl GeometryDef {
    pub fn shape(&self) -> &str {
        match self {
            Self::Box { .. } => "box",
            Self::Sphere { .. } => "sphere",
            Self::Cylinder { .. } => "cylinder",
            Self::Cone { .. } => "cone",
            Self::Plane { .. } => "plane",
            Self::Torus { .. } => "torus",
            Self::Unsupported { shape } => shape.as_str(),
        }
    }
}

/// One scene node: a placed pinned asset, a placed primitive, or both
/// (§4). `asset_ref` resolves into the shot manifest; `material_ref` into
/// the declared materials; `parent_node_id` into the declared nodes.
#[derive(Clone, Debug, PartialEq)]
pub struct SceneNode {
    pub node_id: String,
    pub asset_ref: Option<String>,
    pub geometry: Option<GeometryDef>,
    pub material_ref: Option<String>,
    pub parent_node_id: Option<String>,
    pub transform: Transform3D,
}

/// Declarative PBR material parameters only (§5).
#[derive(Clone, Debug, PartialEq)]
pub struct MaterialDef {
    pub material_id: String,
    pub material_type: String,
    pub base_color_hex: String,
    pub roughness: f64,
    pub metallic: f64,
    pub emissive_hex: Option<String>,
    pub emissive_strength: Option<f64>,
}

/// Closed light enum (§6.1). `Unsupported` keeps an unknown `type`
/// representable for an `UNSUPPORTED_OPERATION` diagnostic.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LightKind {
    Point,
    Sun,
    Spot,
    Area,
    Unsupported,
}
impl LightKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Point => "point",
            Self::Sun => "sun",
            Self::Spot => "spot",
            Self::Area => "area",
            Self::Unsupported => "unsupported",
        }
    }
}

/// One declared light. Type-specific fields are `Some` only where the
/// light's branch of the schema declares them.
#[derive(Clone, Debug, PartialEq)]
pub struct LightDef {
    pub light_id: String,
    pub kind: LightKind,
    /// Raw `type` string, kept so an unsupported type can be named exactly.
    pub kind_name: String,
    pub location: [f64; 3],
    pub rotation_euler_deg: Option<[f64; 3]>,
    pub color_hex: String,
    pub energy: f64,
    pub cast_shadow: bool,
    pub angle_deg: Option<f64>,
    pub spot_size_deg: Option<f64>,
    pub spot_blend: Option<f64>,
    pub size: Option<[f64; 2]>,
}

/// The one locked-off shot camera (§6.2).
#[derive(Clone, Debug, PartialEq)]
pub struct CameraDef {
    pub camera_id: String,
    pub rig_ref: Option<String>,
    pub location: [f64; 3],
    pub target: Option<[f64; 3]>,
    pub rotation_euler_deg: Option<[f64; 3]>,
    pub lens_mm: f64,
    pub sensor_width_mm: f64,
    pub clip_start: f64,
    pub clip_end: f64,
    pub movement: String,
}

/// Animated property closed enum (§7). `Unsupported` keeps an unknown
/// property nameable in a diagnostic.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AnimProperty {
    Location,
    RotationEulerDeg,
    Scale,
    PetalOpeningAngleDeg,
    SegmentLit,
    Unsupported(String),
}
impl AnimProperty {
    pub fn from_name(name: &str) -> Self {
        match name {
            "location" => Self::Location,
            "rotationEulerDeg" => Self::RotationEulerDeg,
            "scale" => Self::Scale,
            "petalOpeningAngleDeg" => Self::PetalOpeningAngleDeg,
            "segmentLit" => Self::SegmentLit,
            other => Self::Unsupported(other.to_string()),
        }
    }
    pub fn as_str(&self) -> &str {
        match self {
            Self::Location => "location",
            Self::RotationEulerDeg => "rotationEulerDeg",
            Self::Scale => "scale",
            Self::PetalOpeningAngleDeg => "petalOpeningAngleDeg",
            Self::SegmentLit => "segmentLit",
            Self::Unsupported(name) => name.as_str(),
        }
    }
    pub fn is_vec3(&self) -> bool {
        matches!(self, Self::Location | Self::RotationEulerDeg | Self::Scale)
    }
}

/// Interpolation closed enum (§7).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Interpolation {
    Constant,
    Linear,
    Bezier,
    Unsupported,
}
impl Interpolation {
    pub fn from_name(name: &str) -> Self {
        match name {
            "constant" => Self::Constant,
            "linear" => Self::Linear,
            "bezier" => Self::Bezier,
            _ => Self::Unsupported,
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Constant => "constant",
            Self::Linear => "linear",
            Self::Bezier => "bezier",
            Self::Unsupported => "unsupported",
        }
    }
}

/// A keyframe `value` (or Bézier handle): a vec3 or one scalar number.
/// Length is preserved for vec3 so a wrong-length value is reported as
/// `INVALID_KEYFRAME_VALUE` rather than failing construction.
#[derive(Clone, Debug, PartialEq)]
pub enum KeyframeValue {
    Vec(Vec<f64>),
    Scalar(f64),
}
impl KeyframeValue {
    pub fn as_vec3(&self) -> Option<[f64; 3]> {
        match self {
            Self::Vec(values) if values.len() == 3 => Some([values[0], values[1], values[2]]),
            _ => None,
        }
    }
    pub fn as_scalar(&self) -> Option<f64> {
        match self {
            Self::Scalar(value) => Some(*value),
            Self::Vec(_) => None,
        }
    }
}

/// One absolute-frame keyframe. Bézier handles carry absolute values with
/// the same shape as `value`.
#[derive(Clone, Debug, PartialEq)]
pub struct Keyframe {
    pub frame: i64,
    pub value: KeyframeValue,
    pub handle_in: Option<KeyframeValue>,
    pub handle_out: Option<KeyframeValue>,
}

/// One animation channel: one property of one node (§7).
#[derive(Clone, Debug, PartialEq)]
pub struct KeyframeChannel {
    pub node_id: String,
    pub property: AnimProperty,
    /// Raw interpolation name, kept so an unknown mode can be named exactly.
    pub interpolation_name: String,
    pub interpolation: Interpolation,
    pub keyframes: Vec<Keyframe>,
}

/// A whole `slate.shot.v1` document: pure data, no executable field exists.
#[derive(Clone, Debug, PartialEq)]
pub struct ShotDocument {
    pub schema: String,
    pub schema_version: i64,
    pub title: Option<String>,
    pub shot_id: String,
    pub short_ref: String,
    pub project_ref: String,
    pub set_ref: String,
    pub fps: i64,
    pub frame_interval: FrameInterval,
    pub resolution: Resolution,
    pub coordinate_system: CoordinateSystem,
    pub asset_manifest: Vec<AssetDeclaration>,
    pub materials: Vec<MaterialDef>,
    pub nodes: Vec<SceneNode>,
    pub lights: Vec<LightDef>,
    pub camera: CameraDef,
    pub channels: Vec<KeyframeChannel>,
}

fn has_line_terminator(value: &str) -> bool {
    value
        .chars()
        .any(|c| c == '\r' || c == '\n' || c == '\u{2028}' || c == '\u{2029}')
}

fn is_slug_start(c: char) -> bool {
    c.is_ascii_lowercase() || c.is_ascii_digit()
}

/// `shot:<n>`, n >= 1, no leading zero, no line terminators (§3).
pub fn is_valid_shot_id(value: &str) -> bool {
    if has_line_terminator(value) {
        return false;
    }
    let Some(digits) = value.strip_prefix("shot:") else {
        return false;
    };
    !digits.is_empty()
        && digits.bytes().all(|b| b.is_ascii_digit())
        && !digits.starts_with('0')
        && digits.parse::<u64>().is_ok()
}

/// `<prefix>:<slug>` typed IDs (`node:`, `mat:`, `light:`, `camera:`).
pub fn is_valid_typed_id(value: &str, prefix: &str) -> bool {
    if has_line_terminator(value) {
        return false;
    }
    let Some(rest) = value.strip_prefix(prefix) else {
        return false;
    };
    let mut chars = rest.chars();
    match chars.next() {
        Some(first) if is_slug_start(first) => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

const PINNED_NAMESPACES: [&str; 14] = [
    "proj", "project", "short", "set", "rig", "camera", "asset", "local", "setup", "char", "voice",
    "beat", "mat", "light",
];

/// Closed pinned-reference syntax (§3): one namespace from the closed list,
/// a dot-/slash-free name starting with a lowercase letter, then `@` and a
/// positive revision with no leading zero. URIs (`https://host@1`), path
/// traversal (`../outside@1`), backslashes, and line terminators can never
/// match.
pub fn is_valid_pinned_ref(value: &str) -> bool {
    if has_line_terminator(value)
        || value.contains('\\')
        || value.contains('/')
        || value.contains("..")
        || value.chars().any(|c| c.is_control())
    {
        return false;
    }
    let Some((head, revision)) = value.rsplit_once('@') else {
        return false;
    };
    if revision.is_empty()
        || !revision.bytes().all(|b| b.is_ascii_digit())
        || revision.starts_with('0')
        || revision.parse::<u64>().is_err()
    {
        return false;
    }
    let Some((namespace, name)) = head.split_once(':') else {
        return false;
    };
    if !PINNED_NAMESPACES.contains(&namespace) || name.contains(':') {
        return false;
    }
    let mut chars = name.chars();
    match chars.next() {
        Some(first) if first.is_ascii_lowercase() => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

/// `assetRef` syntax (§3.1): `(asset:|local:)?<name>@<positive revision>`.
/// The bare fixture form (`bead@3`) is admitted; paths and URIs are not.
pub fn is_valid_asset_ref(value: &str) -> bool {
    if has_line_terminator(value)
        || value.contains('\\')
        || value.contains('/')
        || value.contains("..")
        || value.chars().any(|c| c.is_control())
    {
        return false;
    }
    let bare = value
        .strip_prefix("asset:")
        .or_else(|| value.strip_prefix("local:"))
        .unwrap_or(value);
    if bare.contains(':') {
        return false;
    }
    let Some((name, revision)) = bare.rsplit_once('@') else {
        return false;
    };
    if revision.is_empty()
        || !revision.bytes().all(|b| b.is_ascii_digit())
        || revision.starts_with('0')
        || revision.parse::<u64>().is_err()
    {
        return false;
    }
    let mut chars = name.chars();
    match chars.next() {
        Some(first) if is_slug_start(first) => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

/// `#RRGGBB` (§5/§6).
pub fn is_valid_hex_color(value: &str) -> bool {
    value.len() == 7 && value.starts_with('#') && value[1..].bytes().all(|b| b.is_ascii_hexdigit())
}

fn finite_vec3(values: &[f64; 3]) -> bool {
    values.iter().all(|v| v.is_finite())
}

fn in_property_domain(property: &AnimProperty, value: &KeyframeValue) -> bool {
    match property {
        AnimProperty::Location => value.as_vec3().is_some_and(|v| {
            v.iter()
                .all(|x| x.is_finite() && (-1000.0..=1000.0).contains(x))
        }),
        AnimProperty::RotationEulerDeg => value.as_vec3().is_some_and(|v| {
            v.iter()
                .all(|x| x.is_finite() && (-360.0..=360.0).contains(x))
        }),
        AnimProperty::Scale => value
            .as_vec3()
            .is_some_and(|v| v.iter().all(|x| x.is_finite() && *x > 0.0 && *x <= 1000.0)),
        AnimProperty::PetalOpeningAngleDeg => value
            .as_scalar()
            .is_some_and(|x| x.is_finite() && (0.0..=75.0).contains(&x)),
        AnimProperty::SegmentLit => value
            .as_scalar()
            .is_some_and(|x| x.is_finite() && (x == 0.0 || x == 1.0)),
        AnimProperty::Unsupported(_) => false,
    }
}

fn keyframe_domain_hint(property: &AnimProperty) -> &'static str {
    match property {
        AnimProperty::Location => "location components in [-1000, 1000]",
        AnimProperty::RotationEulerDeg => "rotationEulerDeg components in [-360, 360]",
        AnimProperty::Scale => "scale components in (0, 1000]",
        AnimProperty::PetalOpeningAngleDeg => "petalOpeningAngleDeg in [0, 75]",
        AnimProperty::SegmentLit => "segmentLit exactly 0 or 1",
        AnimProperty::Unsupported(_) => "a declared animation property",
    }
}

impl ShotDocument {
    /// Validate this shot with no external project expectations: the shot's
    /// own manifest is the permitted asset set.
    pub fn validate(&self, limits: &ShotValidationLimits) -> Result<(), ShotDiagnostic> {
        validate_shot(self, "", &[], limits)
    }

    pub fn total_keyframes(&self) -> usize {
        self.channels.iter().map(|c| c.keyframes.len()).sum()
    }
}

/// Validate one shot document before any renderer sees it.
///
/// `expected_project_ref` (when non-empty) is the project this shot must
/// belong to; `permitted_assets` (when non-empty) is the project's permitted
/// asset manifest, so a manifest entry outside it is an out-of-project
/// reference. Order follows the `§10` pipeline, with resource limits and
/// project ownership checked before resolution so unbounded or foreign
/// shots stop here. The first failure wins and names its exact field.
pub fn validate_shot(
    doc: &ShotDocument,
    expected_project_ref: &str,
    permitted_assets: &[String],
    limits: &ShotValidationLimits,
) -> Result<(), ShotDiagnostic> {
    // Step 2 (version dispatch) — before semantic work, and the shotId
    // pattern so the diagnostic always names a well-formed shot.
    if doc.schema_version != 1 {
        return Err(diag(
            doc,
            "schemaVersion",
            ShotErrorCode::UnsupportedSchemaVersion,
            format!(
                "unsupported schemaVersion {}; only integer 1 (slate.shot.v1) is readable",
                doc.schema_version
            ),
            "set schemaVersion to 1 and schema to \"slate.shot.v1\"",
        ));
    }
    if doc.schema != "slate.shot.v1" {
        return Err(diag(
            doc,
            "schema",
            ShotErrorCode::SchemaInvalid,
            format!("schema must be \"slate.shot.v1\", got {}", doc.schema),
            "set schema to \"slate.shot.v1\"",
        ));
    }
    if !is_valid_shot_id(&doc.shot_id) {
        return Err(diag(
            doc,
            "shotId",
            ShotErrorCode::SchemaInvalid,
            format!(
                "shotId must match shot:<n> with n >= 1, got {}",
                doc.shot_id
            ),
            "rename the shot to a shot:<positive integer> id such as shot:1",
        ));
    }
    // Step 3 (schema-shape backstops carried in the typed model).
    for (field, value) in [
        ("shortRef", doc.short_ref.as_str()),
        ("projectRef", doc.project_ref.as_str()),
        ("setRef", doc.set_ref.as_str()),
    ] {
        if !is_valid_pinned_ref(value) {
            return Err(diag(
                doc,
                field,
                ShotErrorCode::SchemaInvalid,
                format!("{field} must be a pinned <namespace>:<name>@<revision> reference, got {value}"),
                "use a pinned reference such as proj:<name>@1; paths, URIs, and ../ traversal are forbidden",
            ));
        }
    }
    let cs = &doc.coordinate_system;
    for (field, value, want) in [
        (
            "coordinateSystem.handedness",
            cs.handedness.as_str(),
            "right-handed",
        ),
        ("coordinateSystem.upAxis", cs.up_axis.as_str(), "z"),
        (
            "coordinateSystem.forwardAxis",
            cs.forward_axis.as_str(),
            "y",
        ),
        ("coordinateSystem.rightAxis", cs.right_axis.as_str(), "x"),
        ("coordinateSystem.units", cs.units.as_str(), "meters"),
    ] {
        if value != want {
            return Err(diag(
                doc,
                field,
                ShotErrorCode::SchemaInvalid,
                format!("{field} must be \"{want}\", got {value}"),
                "use the pinned v1 coordinate system (right-handed, x right, y forward, z up, meters)",
            ));
        }
    }
    if !(1..=240).contains(&doc.fps) {
        return Err(diag(
            doc,
            "fps",
            ShotErrorCode::SchemaInvalid,
            format!("fps must be an integer in 1..=240, got {}", doc.fps),
            "set fps to a positive integer such as 24",
        ));
    }
    // Step 4: finite numeric backstop.
    let finite_checks: Vec<(String, bool)> = {
        let mut checks = Vec::new();
        for (i, node) in doc.nodes.iter().enumerate() {
            checks.push((
                format!("nodes[{i}].transform.location"),
                finite_vec3(&node.transform.location),
            ));
            checks.push((
                format!("nodes[{i}].transform.rotationEulerDeg"),
                finite_vec3(&node.transform.rotation_euler_deg),
            ));
            checks.push((
                format!("nodes[{i}].transform.scale"),
                finite_vec3(&node.transform.scale),
            ));
        }
        checks.push((
            "camera.location".to_string(),
            finite_vec3(&doc.camera.location),
        ));
        checks.push((
            "camera.lensMm".to_string(),
            doc.camera.lens_mm.is_finite()
                && doc.camera.sensor_width_mm.is_finite()
                && doc.camera.clip_start.is_finite()
                && doc.camera.clip_end.is_finite(),
        ));
        checks
    };
    for (field, ok) in finite_checks {
        if !ok {
            return Err(diag(
                doc,
                field,
                ShotErrorCode::NonFiniteValue,
                "numeric value must be finite",
                "replace NaN/Infinity/overflowed numbers with finite values",
            ));
        }
    }
    // Step 5: frame interval and the duration ceiling.
    let interval = doc.frame_interval;
    if interval.end_frame <= interval.start_frame {
        return Err(diag(
            doc,
            "frameInterval.endFrame",
            ShotErrorCode::InvalidFrameInterval,
            format!(
                "endFrame {} must be greater than startFrame {}",
                interval.end_frame, interval.start_frame
            ),
            "set endFrame greater than startFrame in the half-open [startFrame, endFrame) interval",
        ));
    }
    // Overflow-safe subtraction in i128: MIN..MAX frames cannot overflow,
    // and any span above the ceiling is reported, never wrapped/clamped.
    let frame_count_i128 = i128::from(interval.end_frame) - i128::from(interval.start_frame);
    let frame_count = u128::try_from(frame_count_i128).unwrap_or(u128::MAX);
    let max_frames = u64::from(doc.fps.max(0) as u32) * u64::from(limits.max_duration_seconds);
    if frame_count > u128::from(max_frames) {
        return Err(diag(
            doc,
            "frameInterval",
            ShotErrorCode::DurationOutOfRange,
            format!(
                "duration {frame_count} frames at {} fps exceeds {max_frames} frames ({}s ceiling)",
                doc.fps, limits.max_duration_seconds
            ),
            "shorten the shot interval to at most fps * 300 frames",
        ));
    }
    // SLA-60 resource limits: unbounded shots fail before resolution.
    let keyframes_total = doc.total_keyframes();
    let limit_checks: [(String, usize, usize); 6] = [
        ("nodes".to_string(), doc.nodes.len(), limits.max_nodes),
        (
            "materials".to_string(),
            doc.materials.len(),
            limits.max_materials,
        ),
        ("lights".to_string(), doc.lights.len(), limits.max_lights),
        (
            "assetManifest".to_string(),
            doc.asset_manifest.len(),
            limits.max_asset_manifest,
        ),
        (
            "animation.channels".to_string(),
            doc.channels.len(),
            limits.max_channels,
        ),
        (
            "animation".to_string(),
            keyframes_total,
            limits.max_keyframes,
        ),
    ];
    for (field, actual, max) in limit_checks {
        if actual > max {
            return Err(diag(
                doc,
                field.clone(),
                ShotErrorCode::ResourceLimitExceeded,
                format!("{field} has {actual} entries, exceeding the limit of {max}"),
                "split the shot or remove entries so the shot stays within the configured resource limits",
            ));
        }
    }
    if doc.nodes.is_empty() {
        return Err(diag(
            doc,
            "nodes",
            ShotErrorCode::SchemaInvalid,
            "a shot must declare at least one node",
            "add the shot's scene nodes",
        ));
    }
    if doc.materials.is_empty() {
        return Err(diag(
            doc,
            "materials",
            ShotErrorCode::SchemaInvalid,
            "a shot must declare at least one material",
            "declare the shot's materials",
        ));
    }
    if doc.asset_manifest.is_empty() {
        return Err(diag(
            doc,
            "assetManifest",
            ShotErrorCode::SchemaInvalid,
            "a shot must declare at least one pinned asset",
            "declare the pinned assets this shot may use",
        ));
    }
    // Step 6: duplicate identifiers, in pipeline sub-order.
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    for (i, node) in doc.nodes.iter().enumerate() {
        if !is_valid_typed_id(&node.node_id, "node:") {
            return Err(diag(
                doc,
                format!("nodes[{i}].nodeId"),
                ShotErrorCode::SchemaInvalid,
                format!("nodeId must match node:<slug>, got {}", node.node_id),
                "rename the node to node:<lowercase slug>",
            ));
        }
        if !seen.insert(node.node_id.as_str()) {
            return Err(diag(
                doc,
                format!("nodes[{i}].nodeId"),
                ShotErrorCode::DuplicateNodeId,
                format!("duplicate nodeId {}", node.node_id),
                "give each node a unique nodeId",
            ));
        }
    }
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    for (i, material) in doc.materials.iter().enumerate() {
        if !is_valid_typed_id(&material.material_id, "mat:") {
            return Err(diag(
                doc,
                format!("materials[{i}].materialId"),
                ShotErrorCode::SchemaInvalid,
                format!(
                    "materialId must match mat:<slug>, got {}",
                    material.material_id
                ),
                "rename the material to mat:<lowercase slug>",
            ));
        }
        if !seen.insert(material.material_id.as_str()) {
            return Err(diag(
                doc,
                format!("materials[{i}].materialId"),
                ShotErrorCode::DuplicateMaterialId,
                format!("duplicate materialId {}", material.material_id),
                "give each material a unique materialId",
            ));
        }
    }
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    for (i, light) in doc.lights.iter().enumerate() {
        if !is_valid_typed_id(&light.light_id, "light:") {
            return Err(diag(
                doc,
                format!("lights[{i}].lightId"),
                ShotErrorCode::SchemaInvalid,
                format!("lightId must match light:<slug>, got {}", light.light_id),
                "rename the light to light:<lowercase slug>",
            ));
        }
        if !seen.insert(light.light_id.as_str()) {
            return Err(diag(
                doc,
                format!("lights[{i}].lightId"),
                ShotErrorCode::DuplicateLightId,
                format!("duplicate lightId {}", light.light_id),
                "give each light a unique lightId",
            ));
        }
    }
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    for (i, entry) in doc.asset_manifest.iter().enumerate() {
        if !is_valid_asset_ref(&entry.asset_ref) {
            return Err(diag(
                doc,
                format!("assetManifest[{i}].ref"),
                ShotErrorCode::SchemaInvalid,
                format!(
                    "asset ref must be a pinned <id>@<revision>, got {}",
                    entry.asset_ref
                ),
                "use a pinned asset reference such as bead@3; paths and URIs are forbidden",
            ));
        }
        if !seen.insert(entry.asset_ref.as_str()) {
            return Err(diag(
                doc,
                format!("assetManifest[{i}].ref"),
                ShotErrorCode::DuplicateAssetRef,
                format!("duplicate asset ref {}", entry.asset_ref),
                "declare each pinned asset once in assetManifest",
            ));
        }
    }
    let mut seen_channels: BTreeSet<(String, String)> = BTreeSet::new();
    for (i, channel) in doc.channels.iter().enumerate() {
        if !seen_channels.insert((
            channel.node_id.clone(),
            channel.property.as_str().to_string(),
        )) {
            return Err(diag(
                doc,
                format!("animation[{i}]"),
                ShotErrorCode::DuplicateChannel,
                format!(
                    "duplicate channel for {} {}",
                    channel.node_id,
                    channel.property.as_str()
                ),
                "keep at most one channel per (nodeId, property) pair",
            ));
        }
    }
    // Step 7: manifest self-agreement.
    for (i, entry) in doc.asset_manifest.iter().enumerate() {
        let suffix = entry.asset_ref.rsplit('@').next().unwrap_or("");
        if suffix != entry.revision.to_string() || entry.revision < 1 {
            return Err(diag(
                doc,
                format!("assetManifest[{i}].ref"),
                ShotErrorCode::AssetRevisionMismatch,
                format!(
                    "asset ref {} disagrees with its revision {}",
                    entry.asset_ref, entry.revision
                ),
                "make ref equal <id>@<revision> for its own revision field",
            ));
        }
    }
    // SLA-60 project ownership: the shot must belong to the expected
    // project, and every declared asset must be permitted by that project.
    if !expected_project_ref.is_empty() && doc.project_ref != expected_project_ref {
        return Err(diag(
            doc,
            "projectRef",
            ShotErrorCode::OutOfProjectReference,
            format!(
                "projectRef {} does not belong to expected project {}",
                doc.project_ref, expected_project_ref
            ),
            "set projectRef to the project's pinned reference",
        ));
    }
    if !permitted_assets.is_empty() {
        for (i, entry) in doc.asset_manifest.iter().enumerate() {
            if !permitted_assets.iter().any(|a| a == &entry.asset_ref) {
                return Err(diag(
                    doc,
                    format!("assetManifest[{i}].ref"),
                    ShotErrorCode::OutOfProjectReference,
                    format!(
                        "asset {} is outside the permitted project asset manifest",
                        entry.asset_ref
                    ),
                    "reference only assets declared in the project's permitted asset manifest",
                ));
            }
        }
    }
    // Step 8: node assetRefs resolve into the shot manifest.
    let manifest: BTreeSet<&str> = doc
        .asset_manifest
        .iter()
        .map(|e| e.asset_ref.as_str())
        .collect();
    for (i, node) in doc.nodes.iter().enumerate() {
        if let Some(asset_ref) = &node.asset_ref {
            if !is_valid_asset_ref(asset_ref) {
                return Err(diag(
                    doc,
                    format!("nodes[{i}].assetRef"),
                    ShotErrorCode::SchemaInvalid,
                    format!("assetRef must be a pinned <id>@<revision>, got {asset_ref}"),
                    "use a pinned asset reference such as bead@3; paths, URIs, and ../ traversal are forbidden",
                ));
            }
            if !manifest.contains(asset_ref.as_str()) {
                return Err(diag(
                    doc,
                    format!("nodes[{i}].assetRef"),
                    ShotErrorCode::UnknownAssetRef,
                    format!("node {} references unknown asset {asset_ref}", node.node_id),
                    "declare the asset in assetManifest or correct assetRef to a declared pinned ref",
                ));
            }
        }
        if node.asset_ref.is_none() && node.geometry.is_none() {
            return Err(diag(
                doc,
                format!("nodes[{i}]"),
                ShotErrorCode::SchemaInvalid,
                format!(
                    "node {} carries neither assetRef nor geometry",
                    node.node_id
                ),
                "give the node an assetRef, a geometry, or both",
            ));
        }
    }
    // Step 9: materialRefs resolve into declared materials.
    let materials: BTreeSet<&str> = doc
        .materials
        .iter()
        .map(|m| m.material_id.as_str())
        .collect();
    for (i, node) in doc.nodes.iter().enumerate() {
        if let Some(material_ref) = &node.material_ref {
            if !materials.contains(material_ref.as_str()) {
                return Err(diag(
                    doc,
                    format!("nodes[{i}].materialRef"),
                    ShotErrorCode::UnknownMaterialRef,
                    format!(
                        "node {} references unknown material {material_ref}",
                        node.node_id
                    ),
                    "declare the material or correct materialRef to a declared materialId",
                ));
            }
        }
    }
    // Step 10: hierarchy — parents resolve, chains are acyclic.
    let node_ids: BTreeSet<&str> = doc.nodes.iter().map(|n| n.node_id.as_str()).collect();
    let mut parent_of: BTreeMap<&str, &str> = BTreeMap::new();
    for (i, node) in doc.nodes.iter().enumerate() {
        if let Some(parent) = &node.parent_node_id {
            if parent == &node.node_id || !node_ids.contains(parent.as_str()) {
                return Err(diag(
                    doc,
                    format!("nodes[{i}].parentNodeId"),
                    ShotErrorCode::UnknownParentNode,
                    format!("node {} has unknown parent {parent}", node.node_id),
                    "set parentNodeId to a declared node other than the node itself",
                ));
            }
            parent_of.insert(node.node_id.as_str(), parent.as_str());
        }
    }
    for start in parent_of.keys() {
        let mut seen_chain: BTreeSet<&str> = BTreeSet::new();
        let mut current = *start;
        while let Some(parent) = parent_of.get(current) {
            if !seen_chain.insert(current) {
                let index = doc
                    .nodes
                    .iter()
                    .position(|n| n.node_id == *start)
                    .unwrap_or(0);
                return Err(diag(
                    doc,
                    format!("nodes[{index}].parentNodeId"),
                    ShotErrorCode::NodeParentCycle,
                    format!("parent chain from {start} cycles"),
                    "break the parent cycle so every chain reaches a root node",
                ));
            }
            current = parent;
        }
    }
    validate_geometry_materials_lights(doc)?;
    validate_camera_resolution(doc)?;
    validate_transforms(doc)?;
    // Steps 12–15: channels.
    for (c, channel) in doc.channels.iter().enumerate() {
        if !matches!(channel.property, AnimProperty::Unsupported(_)) {
            // known property; node checked below
        } else {
            return Err(diag(
                doc,
                format!("animation[{c}].property"),
                ShotErrorCode::SchemaInvalid,
                format!(
                    "unsupported animation property {}",
                    channel.property.as_str()
                ),
                "use one of location, rotationEulerDeg, scale, petalOpeningAngleDeg, segmentLit",
            ));
        }
        if channel.interpolation == Interpolation::Unsupported {
            return Err(diag(
                doc,
                format!("animation[{c}].interpolation"),
                ShotErrorCode::SchemaInvalid,
                format!("unsupported interpolation {}", channel.interpolation_name),
                "use interpolation constant, linear, or bezier",
            ));
        }
        if channel.keyframes.is_empty() {
            return Err(diag(
                doc,
                format!("animation[{c}].keyframes"),
                ShotErrorCode::SchemaInvalid,
                format!(
                    "channel for {} {} has no keyframes",
                    channel.node_id,
                    channel.property.as_str()
                ),
                "add at least one keyframe to the channel",
            ));
        }
        if !node_ids.contains(channel.node_id.as_str()) {
            return Err(diag(
                doc,
                format!("animation[{c}].nodeId"),
                ShotErrorCode::UnknownNodeRef,
                format!("channel references unknown node {}", channel.node_id),
                "target a declared nodeId; the locked-off camera cannot be animated",
            ));
        }
    }
    for (c, channel) in doc.channels.iter().enumerate() {
        for (k, keyframe) in channel.keyframes.iter().enumerate() {
            if keyframe.frame < interval.start_frame || keyframe.frame >= interval.end_frame {
                return Err(diag(
                    doc,
                    format!("animation[{c}].keyframes[{k}].frame"),
                    ShotErrorCode::KeyframeOutOfRange,
                    format!(
                        "keyframe frame {} is outside [{}, {})",
                        keyframe.frame, interval.start_frame, interval.end_frame
                    ),
                    "move the keyframe inside [startFrame, endFrame); out-of-range keyframes are never clamped",
                ));
            }
        }
    }
    for (c, channel) in doc.channels.iter().enumerate() {
        for (i, pair) in channel.keyframes.windows(2).enumerate() {
            if pair[1].frame <= pair[0].frame {
                let at = i + 1;
                return Err(diag(
                    doc,
                    format!("animation[{c}].keyframes[{at}].frame"),
                    ShotErrorCode::NonMonotonicKeyframe,
                    format!(
                        "keyframe frames must strictly increase within a channel; {} follows {}",
                        pair[1].frame, pair[0].frame
                    ),
                    "order keyframes by strictly increasing absolute frame",
                ));
            }
        }
    }
    for (c, channel) in doc.channels.iter().enumerate() {
        if channel.property == AnimProperty::SegmentLit
            && channel.interpolation != Interpolation::Constant
        {
            return Err(diag(
                doc,
                format!("animation[{c}].interpolation"),
                ShotErrorCode::InvalidKeyframeValue,
                format!(
                    "segmentLit must use constant interpolation, got {}",
                    channel.interpolation_name
                ),
                "set segmentLit interpolation to \"constant\"; the segment is strictly 0 or 1",
            ));
        }
        let total = channel.keyframes.len();
        for (k, keyframe) in channel.keyframes.iter().enumerate() {
            for (label, value) in [
                ("value", Some(&keyframe.value)),
                ("handleIn", keyframe.handle_in.as_ref()),
                ("handleOut", keyframe.handle_out.as_ref()),
            ] {
                let Some(value) = value else { continue };
                if !in_property_domain(&channel.property, value) {
                    return Err(diag(
                        doc,
                        format!("animation[{c}].keyframes[{k}].{label}"),
                        ShotErrorCode::InvalidKeyframeValue,
                        format!(
                            "{} {} keyframe {label} is outside its domain ({})",
                            channel.node_id,
                            channel.property.as_str(),
                            keyframe_domain_hint(&channel.property)
                        ),
                        format!(
                            "bring the {label} within {} without clamping; segmentLit must be 0 or 1 and petalOpeningAngleDeg within [0, 75]",
                            keyframe_domain_hint(&channel.property)
                        ),
                    ));
                }
            }
            if channel.interpolation == Interpolation::Bezier {
                if k > 0 && keyframe.handle_in.is_none() {
                    return Err(diag(
                        doc,
                        format!("animation[{c}].keyframes[{k}].handleIn"),
                        ShotErrorCode::BezierHandleMissing,
                        format!("bezier keyframe at frame {} lacks handleIn", keyframe.frame),
                        "add handleIn to every bezier keyframe except the first",
                    ));
                }
                if k + 1 < total && keyframe.handle_out.is_none() {
                    return Err(diag(
                        doc,
                        format!("animation[{c}].keyframes[{k}].handleOut"),
                        ShotErrorCode::BezierHandleMissing,
                        format!(
                            "bezier keyframe at frame {} lacks handleOut",
                            keyframe.frame
                        ),
                        "add handleOut to every bezier keyframe except the last",
                    ));
                }
            } else if keyframe.handle_in.is_some() || keyframe.handle_out.is_some() {
                let label = if keyframe.handle_in.is_some() {
                    "handleIn"
                } else {
                    "handleOut"
                };
                return Err(diag(
                    doc,
                    format!("animation[{c}].keyframes[{k}].{label}"),
                    ShotErrorCode::InvalidKeyframeValue,
                    format!(
                        "bezier handle on a {} channel at frame {}",
                        channel.interpolation_name, keyframe.frame
                    ),
                    "remove handles from constant/linear channels or use bezier interpolation",
                ));
            }
        }
    }
    Ok(())
}

fn positive_size(doc: &ShotDocument, field: String, values: &[f64]) -> Result<(), ShotDiagnostic> {
    if values
        .iter()
        .all(|v| v.is_finite() && *v > 0.0 && *v <= 1000.0)
    {
        Ok(())
    } else {
        Err(diag(
            doc,
            field,
            ShotErrorCode::InvalidGeometry,
            "geometry sizes must be finite and in (0, 1000]",
            "set a strictly positive finite size within (0, 1000]",
        ))
    }
}

fn validate_geometry_materials_lights(doc: &ShotDocument) -> Result<(), ShotDiagnostic> {
    for (i, node) in doc.nodes.iter().enumerate() {
        if let Some(geometry) = &node.geometry {
            let base = format!("nodes[{i}].geometry");
            match geometry {
                GeometryDef::Unsupported { shape } => {
                    return Err(diag(
                        doc,
                        format!("{base}.shape"),
                        ShotErrorCode::UnsupportedOperation,
                        format!("unsupported geometry shape {shape}"),
                        "use one of the closed v1 primitives: box, cylinder, sphere, cone, plane, torus",
                    ));
                }
                GeometryDef::Box { size } => {
                    positive_size(doc, format!("{base}.size"), size)?;
                }
                GeometryDef::Plane { size } => {
                    positive_size(doc, format!("{base}.size"), size)?;
                }
                GeometryDef::Sphere { radius } => {
                    positive_size(doc, format!("{base}.radius"), &[*radius])?;
                }
                GeometryDef::Cylinder { radius, depth } | GeometryDef::Cone { radius, depth } => {
                    positive_size(doc, format!("{base}.radius"), &[*radius])?;
                    positive_size(doc, format!("{base}.depth"), &[*depth])?;
                }
                GeometryDef::Torus {
                    major_radius,
                    minor_radius,
                } => {
                    positive_size(doc, format!("{base}.majorRadius"), &[*major_radius])?;
                    positive_size(doc, format!("{base}.minorRadius"), &[*minor_radius])?;
                    if minor_radius >= major_radius {
                        return Err(diag(
                            doc,
                            format!("{base}.minorRadius"),
                            ShotErrorCode::InvalidGeometry,
                            format!(
                                "torus minorRadius {minor_radius} must be below majorRadius {major_radius}"
                            ),
                            "set minorRadius smaller than majorRadius",
                        ));
                    }
                }
            }
        }
    }
    for (i, material) in doc.materials.iter().enumerate() {
        if material.material_type != "principled-pbr" {
            return Err(diag(
                doc,
                format!("materials[{i}].type"),
                ShotErrorCode::SchemaInvalid,
                format!(
                    "material type must be principled-pbr, got {}",
                    material.material_type
                ),
                "use the only v1 material type, principled-pbr",
            ));
        }
        for (label, color) in [
            ("baseColorHex", Some(material.base_color_hex.as_str())),
            ("emissiveHex", material.emissive_hex.as_deref()),
        ] {
            if let Some(color) = color {
                if !is_valid_hex_color(color) {
                    return Err(diag(
                        doc,
                        format!("materials[{i}].{label}"),
                        ShotErrorCode::SchemaInvalid,
                        format!("{label} must be #RRGGBB, got {color}"),
                        "use a #RRGGBB hex colour",
                    ));
                }
            }
        }
        for (label, value) in [
            ("roughness", material.roughness),
            ("metallic", material.metallic),
        ] {
            if !value.is_finite() || !(0.0..=1.0).contains(&value) {
                return Err(diag(
                    doc,
                    format!("materials[{i}].{label}"),
                    ShotErrorCode::SchemaInvalid,
                    format!("{label} must be in [0, 1], got {value}"),
                    "clamp the declared value into [0, 1] at authoring time",
                ));
            }
        }
        if let Some(strength) = material.emissive_strength {
            if !strength.is_finite() || !(0.0..=100.0).contains(&strength) {
                return Err(diag(
                    doc,
                    format!("materials[{i}].emissiveStrength"),
                    ShotErrorCode::SchemaInvalid,
                    format!("emissiveStrength must be in [0, 100], got {strength}"),
                    "set emissiveStrength within [0, 100]",
                ));
            }
        }
    }
    for (i, light) in doc.lights.iter().enumerate() {
        if light.kind == LightKind::Unsupported {
            return Err(diag(
                doc,
                format!("lights[{i}].type"),
                ShotErrorCode::UnsupportedOperation,
                format!("unsupported light type {}", light.kind_name),
                "use one of the closed v1 light types: point, sun, spot, area",
            ));
        }
        if !is_valid_hex_color(&light.color_hex) {
            return Err(diag(
                doc,
                format!("lights[{i}].colorHex"),
                ShotErrorCode::SchemaInvalid,
                format!("colorHex must be #RRGGBB, got {}", light.color_hex),
                "use a #RRGGBB hex colour",
            ));
        }
        if !light.energy.is_finite() || !(0.0..=1_000_000.0).contains(&light.energy) {
            return Err(diag(
                doc,
                format!("lights[{i}].energy"),
                ShotErrorCode::SchemaInvalid,
                format!(
                    "energy must be finite and in [0, 1000000], got {}",
                    light.energy
                ),
                "set energy within [0, 1000000]",
            ));
        }
        if !finite_vec3(&light.location) {
            return Err(diag(
                doc,
                format!("lights[{i}].location"),
                ShotErrorCode::NonFiniteValue,
                "light location must be finite",
                "replace non-finite light coordinates with finite values",
            ));
        }
        if light
            .location
            .iter()
            .any(|v| !(-1000.0..=1000.0).contains(v))
        {
            return Err(diag(
                doc,
                format!("lights[{i}].location"),
                ShotErrorCode::SchemaInvalid,
                format!(
                    "light location {:?} must have components in [-1000, 1000]",
                    light.location
                ),
                "bring every light location component into [-1000, 1000]",
            ));
        }
        if let Some(rotation) = &light.rotation_euler_deg {
            if !finite_vec3(rotation) {
                return Err(diag(
                    doc,
                    format!("lights[{i}].rotationEulerDeg"),
                    ShotErrorCode::NonFiniteValue,
                    "light rotationEulerDeg must be finite",
                    "replace non-finite light rotation components with finite values",
                ));
            }
            if rotation.iter().any(|v| !(-360.0..=360.0).contains(v)) {
                return Err(diag(
                    doc,
                    format!("lights[{i}].rotationEulerDeg"),
                    ShotErrorCode::SchemaInvalid,
                    format!(
                        "light rotationEulerDeg {:?} must have components in [-360, 360]",
                        rotation
                    ),
                    "bring every light rotation component into [-360, 360] degrees",
                ));
            }
        }
        match light.kind {
            LightKind::Point => {
                if light.rotation_euler_deg.is_some() {
                    return Err(diag(
                        doc,
                        format!("lights[{i}].rotationEulerDeg"),
                        ShotErrorCode::SchemaInvalid,
                        "point lights emit in all directions and carry no rotation",
                        "remove rotationEulerDeg from the point light",
                    ));
                }
            }
            LightKind::Sun => {
                require_rotation(doc, i, light)?;
                if let Some(angle) = light.angle_deg {
                    if !angle.is_finite() || !(0.0..=180.0).contains(&angle) {
                        return Err(diag(
                            doc,
                            format!("lights[{i}].angleDeg"),
                            ShotErrorCode::SchemaInvalid,
                            format!("angleDeg must be in [0, 180], got {angle}"),
                            "set angleDeg within [0, 180]",
                        ));
                    }
                }
            }
            LightKind::Spot => {
                require_rotation(doc, i, light)?;
                let Some(size) = light.spot_size_deg else {
                    return Err(diag(
                        doc,
                        format!("lights[{i}].spotSizeDeg"),
                        ShotErrorCode::SchemaInvalid,
                        "spot lights require spotSizeDeg",
                        "add spotSizeDeg in (0, 180]",
                    ));
                };
                if !size.is_finite() || !(0.0 < size && size <= 180.0) {
                    return Err(diag(
                        doc,
                        format!("lights[{i}].spotSizeDeg"),
                        ShotErrorCode::SchemaInvalid,
                        format!("spotSizeDeg must be in (0, 180], got {size}"),
                        "set spotSizeDeg within (0, 180]",
                    ));
                }
                if let Some(blend) = light.spot_blend {
                    if !blend.is_finite() || !(0.0..=1.0).contains(&blend) {
                        return Err(diag(
                            doc,
                            format!("lights[{i}].spotBlend"),
                            ShotErrorCode::SchemaInvalid,
                            format!("spotBlend must be in [0, 1], got {blend}"),
                            "set spotBlend within [0, 1]",
                        ));
                    }
                }
            }
            LightKind::Area => {
                require_rotation(doc, i, light)?;
                let Some(size) = light.size else {
                    return Err(diag(
                        doc,
                        format!("lights[{i}].size"),
                        ShotErrorCode::SchemaInvalid,
                        "area lights require a positive vec2 size",
                        "add size as a positive [sx, sy] pair",
                    ));
                };
                if size
                    .iter()
                    .any(|v| !v.is_finite() || *v <= 0.0 || *v > 1000.0)
                {
                    return Err(diag(
                        doc,
                        format!("lights[{i}].size"),
                        ShotErrorCode::SchemaInvalid,
                        "area light size components must be in (0, 1000]",
                        "set both size components strictly positive and at most 1000",
                    ));
                }
            }
            LightKind::Unsupported => unreachable!("rejected above"),
        }
    }
    Ok(())
}

fn require_rotation(doc: &ShotDocument, i: usize, light: &LightDef) -> Result<(), ShotDiagnostic> {
    match light.rotation_euler_deg {
        Some(rotation) if finite_vec3(&rotation) => Ok(()),
        _ => Err(diag(
            doc,
            format!("lights[{i}].rotationEulerDeg"),
            ShotErrorCode::SchemaInvalid,
            format!(
                "{} lights require a finite rotationEulerDeg aim",
                light.kind_name
            ),
            "add rotationEulerDeg to aim the light",
        )),
    }
}

fn validate_camera_resolution(doc: &ShotDocument) -> Result<(), ShotDiagnostic> {
    let resolution = doc.resolution;
    if resolution.width_px < 1
        || resolution.height_px < 1
        || resolution.width_px > 16_384
        || resolution.height_px > 16_384
        || resolution.width_px.saturating_mul(16) != resolution.height_px.saturating_mul(9)
    {
        return Err(diag(
            doc,
            "resolution",
            ShotErrorCode::InvalidResolution,
            format!(
                "resolution {}x{} must be positive and vertical 9:16 (widthPx * 16 == heightPx * 9)",
                resolution.width_px, resolution.height_px
            ),
            "use a positive 9:16 resolution such as 1080x1920",
        ));
    }
    let camera = &doc.camera;
    if !is_valid_typed_id(&camera.camera_id, "camera:") {
        return Err(diag(
            doc,
            "camera.cameraId",
            ShotErrorCode::SchemaInvalid,
            format!(
                "cameraId must match camera:<slug>, got {}",
                camera.camera_id
            ),
            "rename the camera to camera:<lowercase slug>",
        ));
    }
    if let Some(rig_ref) = &camera.rig_ref {
        if !is_valid_pinned_ref(rig_ref) {
            return Err(diag(
                doc,
                "camera.rigRef",
                ShotErrorCode::SchemaInvalid,
                format!("rigRef must be a pinned reference, got {rig_ref}"),
                "use a pinned rig reference such as camera:vertical-9x16@1",
            ));
        }
    }
    // Aim vectors: finite first (NON_FINITE_VALUE), then v1 ranges. These
    // run before the target-xor-rotation shape check so a non-finite aim
    // is always reported as NON_FINITE_VALUE.
    if !finite_vec3(&camera.location) {
        return Err(diag(
            doc,
            "camera.location",
            ShotErrorCode::NonFiniteValue,
            "camera location must be finite",
            "replace non-finite camera location components with finite values",
        ));
    }
    if camera
        .location
        .iter()
        .any(|v| !(-1000.0..=1000.0).contains(v))
    {
        return Err(diag(
            doc,
            "camera.location",
            ShotErrorCode::InvalidCamera,
            format!(
                "camera location {:?} must have components in [-1000, 1000]",
                camera.location
            ),
            "bring every camera location component into [-1000, 1000]",
        ));
    }
    if let Some(target) = &camera.target {
        if !finite_vec3(target) {
            return Err(diag(
                doc,
                "camera.target",
                ShotErrorCode::NonFiniteValue,
                "camera target must be finite",
                "replace non-finite camera target components with finite values",
            ));
        }
        if target.iter().any(|v| !(-1000.0..=1000.0).contains(v)) {
            return Err(diag(
                doc,
                "camera.target",
                ShotErrorCode::InvalidCamera,
                format!(
                    "camera target {:?} must have components in [-1000, 1000]",
                    target
                ),
                "bring every camera target component into [-1000, 1000]",
            ));
        }
    }
    if let Some(rotation) = &camera.rotation_euler_deg {
        if !finite_vec3(rotation) {
            return Err(diag(
                doc,
                "camera.rotationEulerDeg",
                ShotErrorCode::NonFiniteValue,
                "camera rotationEulerDeg must be finite",
                "replace non-finite camera rotation components with finite values",
            ));
        }
        if rotation.iter().any(|v| !(-360.0..=360.0).contains(v)) {
            return Err(diag(
                doc,
                "camera.rotationEulerDeg",
                ShotErrorCode::InvalidCamera,
                format!(
                    "camera rotationEulerDeg {:?} must have components in [-360, 360]",
                    rotation
                ),
                "bring every camera rotation component into [-360, 360] degrees",
            ));
        }
    }
    if camera.movement != "locked-off" {
        return Err(diag(
            doc,
            "camera.movement",
            ShotErrorCode::InvalidCamera,
            format!(
                "camera movement must be locked-off, got {}",
                camera.movement
            ),
            "set movement to \"locked-off\"; reframing happens only on cut boundaries",
        ));
    }
    match (&camera.target, &camera.rotation_euler_deg) {
        (Some(_), Some(_)) => {
            return Err(diag(
                doc,
                "camera.target",
                ShotErrorCode::SchemaInvalid,
                "camera carries both target and rotationEulerDeg aims",
                "keep exactly one aim form: target xor rotationEulerDeg",
            ));
        }
        (None, None) => {
            return Err(diag(
                doc,
                "camera.target",
                ShotErrorCode::SchemaInvalid,
                "camera carries neither target nor rotationEulerDeg",
                "add exactly one aim form: target xor rotationEulerDeg",
            ));
        }
        _ => {}
    }
    if !camera.lens_mm.is_finite() || !(0.0 < camera.lens_mm && camera.lens_mm <= 500.0) {
        return Err(diag(
            doc,
            "camera.lensMm",
            ShotErrorCode::InvalidCamera,
            format!("lensMm must be in (0, 500], got {}", camera.lens_mm),
            "set lensMm to a positive value at most 500",
        ));
    }
    if !camera.sensor_width_mm.is_finite()
        || !(0.0 < camera.sensor_width_mm && camera.sensor_width_mm <= 200.0)
    {
        return Err(diag(
            doc,
            "camera.sensorWidthMm",
            ShotErrorCode::InvalidCamera,
            format!(
                "sensorWidthMm must be in (0, 200], got {}",
                camera.sensor_width_mm
            ),
            "set sensorWidthMm to a positive value at most 200",
        ));
    }
    if !camera.clip_start.is_finite() || camera.clip_start <= 0.0 {
        return Err(diag(
            doc,
            "camera.clipStart",
            ShotErrorCode::InvalidCameraClipping,
            format!(
                "clipStart must be positive and finite, got {}",
                camera.clip_start
            ),
            "set clipStart to a positive finite value below clipEnd",
        ));
    }
    if !camera.clip_end.is_finite() || camera.clip_end <= camera.clip_start {
        return Err(diag(
            doc,
            "camera.clipEnd",
            ShotErrorCode::InvalidCameraClipping,
            format!(
                "clipEnd {} must exceed clipStart {}; reversed or equal planes have no viewing volume",
                camera.clip_end, camera.clip_start
            ),
            "set clipEnd greater than clipStart; planes are never swapped into validity",
        ));
    }
    if let Some(target) = &camera.target {
        if target == &camera.location {
            return Err(diag(
                doc,
                "camera.target",
                ShotErrorCode::InvalidCamera,
                "camera target equals its location and aims nowhere",
                "aim the camera at a target different from its location",
            ));
        }
    }
    Ok(())
}

fn validate_transforms(doc: &ShotDocument) -> Result<(), ShotDiagnostic> {
    for (i, node) in doc.nodes.iter().enumerate() {
        let transform = &node.transform;
        if transform
            .location
            .iter()
            .any(|v| !v.is_finite() || !(-1000.0..=1000.0).contains(v))
        {
            return Err(diag(
                doc,
                format!("nodes[{i}].transform.location"),
                ShotErrorCode::InvalidTransform,
                format!(
                    "node {} location {:?} must be finite with components in [-1000, 1000]",
                    node.node_id, transform.location
                ),
                "bring every location component into [-1000, 1000]",
            ));
        }
        if transform
            .rotation_euler_deg
            .iter()
            .any(|v| !v.is_finite() || !(-360.0..=360.0).contains(v))
        {
            return Err(diag(
                doc,
                format!("nodes[{i}].transform.rotationEulerDeg"),
                ShotErrorCode::InvalidTransform,
                format!(
                    "node {} rotationEulerDeg {:?} must be finite with components in [-360, 360]",
                    node.node_id, transform.rotation_euler_deg
                ),
                "bring every rotation component into [-360, 360] degrees",
            ));
        }
        if transform
            .scale
            .iter()
            .any(|v| !v.is_finite() || *v <= 0.0 || *v > 1000.0)
        {
            return Err(diag(
                doc,
                format!("nodes[{i}].transform.scale"),
                ShotErrorCode::InvalidTransform,
                format!(
                    "node {} scale {:?} must be strictly positive with components in (0, 1000]",
                    node.node_id, transform.scale
                ),
                "set every scale component strictly positive and at most 1000",
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid_doc() -> ShotDocument {
        ShotDocument {
            schema: "slate.shot.v1".to_string(),
            schema_version: 1,
            title: None,
            shot_id: "shot:1".to_string(),
            short_ref: "short:last-drop@1".to_string(),
            project_ref: "proj:last-drop-world@1".to_string(),
            set_ref: "set:workshop-chute@1".to_string(),
            fps: 24,
            frame_interval: FrameInterval {
                start_frame: 0,
                end_frame: 120,
            },
            resolution: Resolution {
                width_px: 1080,
                height_px: 1920,
            },
            coordinate_system: CoordinateSystem::default(),
            asset_manifest: vec![AssetDeclaration {
                asset_ref: "bead@3".to_string(),
                revision: 3,
            }],
            materials: vec![MaterialDef {
                material_id: "mat:amber".to_string(),
                material_type: "principled-pbr".to_string(),
                base_color_hex: "#E89B2D".to_string(),
                roughness: 0.45,
                metallic: 0.3,
                emissive_hex: None,
                emissive_strength: None,
            }],
            nodes: vec![SceneNode {
                node_id: "node:bead".to_string(),
                asset_ref: Some("bead@3".to_string()),
                geometry: Some(GeometryDef::Sphere { radius: 0.1 }),
                material_ref: Some("mat:amber".to_string()),
                parent_node_id: None,
                transform: Transform3D {
                    location: [0.0, 0.0, 0.0],
                    rotation_euler_deg: [0.0, 0.0, 0.0],
                    scale: [1.0, 1.0, 1.0],
                },
            }],
            lights: vec![LightDef {
                light_id: "light:key".to_string(),
                kind: LightKind::Point,
                kind_name: "point".to_string(),
                location: [1.0, 0.0, 0.0],
                rotation_euler_deg: None,
                color_hex: "#FFFFFF".to_string(),
                energy: 1.0,
                cast_shadow: false,
                angle_deg: None,
                spot_size_deg: None,
                spot_blend: None,
                size: None,
            }],
            camera: CameraDef {
                camera_id: "camera:shot".to_string(),
                rig_ref: None,
                location: [0.0, -3.0, 0.0],
                target: Some([0.0, 0.0, 0.0]),
                rotation_euler_deg: None,
                lens_mm: 35.0,
                sensor_width_mm: 36.0,
                clip_start: 0.1,
                clip_end: 100.0,
                movement: "locked-off".to_string(),
            },
            channels: vec![],
        }
    }

    fn expect(doc: &ShotDocument, field: &str, code: ShotErrorCode) {
        let err = validate_shot(doc, "", &[], &ShotValidationLimits::default())
            .expect_err("mutated doc must be rejected");
        assert_eq!(err.field, field, "{err}");
        assert_eq!(err.code, code, "{err}");
    }

    #[test]
    fn scalar_keyframe_rejects_one_element_array() {
        // A 1-element JSON array is never a scalar, even when its sole
        // element would be in domain as a bare number.
        assert_eq!(KeyframeValue::Vec(vec![1.0]).as_scalar(), None);
        assert_eq!(KeyframeValue::Scalar(1.0).as_scalar(), Some(1.0));

        let mut doc = valid_doc();
        doc.channels.push(KeyframeChannel {
            node_id: "node:bead".to_string(),
            property: AnimProperty::SegmentLit,
            interpolation_name: "constant".to_string(),
            interpolation: Interpolation::Constant,
            keyframes: vec![Keyframe {
                frame: 0,
                value: KeyframeValue::Vec(vec![1.0]),
                handle_in: None,
                handle_out: None,
            }],
        });
        expect(
            &doc,
            "animation[0].keyframes[0].value",
            ShotErrorCode::InvalidKeyframeValue,
        );

        let mut doc = valid_doc();
        doc.channels.push(KeyframeChannel {
            node_id: "node:bead".to_string(),
            property: AnimProperty::PetalOpeningAngleDeg,
            interpolation_name: "constant".to_string(),
            interpolation: Interpolation::Constant,
            keyframes: vec![Keyframe {
                frame: 0,
                value: KeyframeValue::Vec(vec![10.0]),
                handle_in: None,
                handle_out: None,
            }],
        });
        expect(
            &doc,
            "animation[0].keyframes[0].value",
            ShotErrorCode::InvalidKeyframeValue,
        );
    }

    #[test]
    fn duplicate_keyframe_reports_second_index() {
        let mut doc = valid_doc();
        let keyframe = |frame: i64| Keyframe {
            frame,
            value: KeyframeValue::Vec(vec![0.0, 0.0, 0.0]),
            handle_in: None,
            handle_out: None,
        };
        doc.channels.push(KeyframeChannel {
            node_id: "node:bead".to_string(),
            property: AnimProperty::Location,
            interpolation_name: "constant".to_string(),
            interpolation: Interpolation::Constant,
            keyframes: vec![keyframe(1), keyframe(2), keyframe(2)],
        });
        expect(
            &doc,
            "animation[0].keyframes[2].frame",
            ShotErrorCode::NonMonotonicKeyframe,
        );
    }

    #[test]
    fn valid_minimal_doc_passes() {
        validate_shot(&valid_doc(), "", &[], &ShotValidationLimits::default()).unwrap();
    }

    #[test]
    fn extreme_frame_interval_is_duration_out_of_range_not_overflow() {
        let mut doc = valid_doc();
        doc.frame_interval = FrameInterval {
            start_frame: i64::MIN,
            end_frame: i64::MAX,
        };
        expect(&doc, "frameInterval", ShotErrorCode::DurationOutOfRange);
    }

    #[test]
    fn light_location_and_rotation_bounds() {
        let mut doc = valid_doc();
        doc.lights[0].location = [1001.0, 0.0, 0.0];
        expect(&doc, "lights[0].location", ShotErrorCode::SchemaInvalid);

        let mut doc = valid_doc();
        doc.lights[0].kind = LightKind::Sun;
        doc.lights[0].kind_name = "sun".to_string();
        doc.lights[0].rotation_euler_deg = Some([0.0, 0.0, 361.0]);
        expect(
            &doc,
            "lights[0].rotationEulerDeg",
            ShotErrorCode::SchemaInvalid,
        );
    }

    #[test]
    fn camera_aim_vectors_must_be_finite_and_in_range() {
        let mut doc = valid_doc();
        doc.camera.target = Some([f64::NAN, 0.0, 1.0]);
        expect(&doc, "camera.target", ShotErrorCode::NonFiniteValue);

        let mut doc = valid_doc();
        doc.camera.target = None;
        doc.camera.rotation_euler_deg = Some([0.0, f64::INFINITY, 0.0]);
        expect(
            &doc,
            "camera.rotationEulerDeg",
            ShotErrorCode::NonFiniteValue,
        );

        let mut doc = valid_doc();
        doc.camera.location = [1001.0, 0.0, 0.0];
        expect(&doc, "camera.location", ShotErrorCode::InvalidCamera);

        let mut doc = valid_doc();
        doc.camera.target = Some([0.0, 1001.0, 0.0]);
        expect(&doc, "camera.target", ShotErrorCode::InvalidCamera);

        let mut doc = valid_doc();
        doc.camera.target = None;
        doc.camera.rotation_euler_deg = Some([0.0, 0.0, 361.0]);
        expect(
            &doc,
            "camera.rotationEulerDeg",
            ShotErrorCode::InvalidCamera,
        );

        // target equal to location is still rejected after range checks.
        let mut doc = valid_doc();
        doc.camera.target = Some(doc.camera.location);
        expect(&doc, "camera.target", ShotErrorCode::InvalidCamera);
    }
}
