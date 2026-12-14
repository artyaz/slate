//! Trusted declarative scene-to-Blender compiler (SLA-67).
//!
//! A validated [`ShotDocument`] (`slate.shot.v1`, checked by
//! [`slate_domain::validate_shot`]) compiles to a pure-data
//! [`CompiledBlenderScene`] IR plus a canonical JSON manifest
//! ([`to_blender_payload_json`]) that is passed as *data* to the fixed,
//! static [`TRUSTED_BLENDER_LOADER_PY`] script. No model string is ever
//! interpolated into Python: the loader is a constant, reads the manifest
//! with `json.load`, and upserts datablocks by stable `slate_id`, so
//! recompiling never duplicates objects and never touches source assets.
//!
//! Raw shot JSON must be parsed and strictly validated by the caller
//! (`slate_domain` validation plus the strict shot parser); this compiler
//! re-validates the typed document itself before touching any registry.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use slate_domain::{
    evaluate_shot_pose, AnimProperty, AssetDeclaration, GeometryDef, KeyframeValue, LightKind,
    PoseEvalError, ShotDiagnostic, ShotDocument, ShotValidationLimits, Transform3D,
};

/// Stable Blender object name for a scene node: `slate_obj::<node_id>`.
pub fn blender_object_name(node_id: &str) -> String {
    format!("slate_obj::{node_id}")
}
/// Stable Blender mesh name for a node's geometry: `slate_mesh::<node_id>`.
pub fn blender_mesh_name(node_id: &str) -> String {
    format!("slate_mesh::{node_id}")
}
/// Stable Blender material name: `slate_mat::<material_id>`.
pub fn blender_material_name(material_id: &str) -> String {
    format!("slate_mat::{material_id}")
}
/// Stable Blender light name: `slate_light::<light_id>`.
pub fn blender_light_name(light_id: &str) -> String {
    format!("slate_light::{light_id}")
}
/// Stable Blender camera name: `slate_cam::<camera_id>`.
pub fn blender_camera_name(camera_id: &str) -> String {
    format!("slate_cam::{camera_id}")
}

/// Rejection of a compilation. The registry is never mutated on error.
#[derive(Clone, Debug, PartialEq)]
pub enum BlenderCompileError {
    /// The shot failed `slate_domain` validation (or carried executable
    /// content the strict parser/validator rejects).
    InvalidShot(ShotDiagnostic),
    /// Pose evaluation at the shot's first frame failed.
    Pose(PoseEvalError),
    /// A numeric field was non-finite.
    NonFinite { field: String },
    /// A manifest assetRef has no entry in the source asset catalog.
    MissingSourceAsset { asset_ref: String },
    /// The catalog hash for an asset disagrees with the registered hash;
    /// source assets are immutable, so this is never silently rewritten.
    SourceAssetConflict {
        asset_ref: String,
        registered: String,
        catalog: String,
    },
    /// Unsupported primitive geometry shape.
    UnsupportedGeometry { node_id: String, shape: String },
    /// Unsupported light kind.
    UnsupportedLight { light_id: String, kind: String },
    /// A keyframe value did not match its declared property shape.
    InvalidKeyframeValue { node_id: String, property: String },
    /// Composed world transform disagrees with `evaluate_shot_pose`.
    WorldTransformMismatch { node_id: String },
}

impl fmt::Display for BlenderCompileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidShot(d) => write!(f, "invalid shot: {d}"),
            Self::Pose(e) => write!(f, "pose evaluation failed: {e}"),
            Self::NonFinite { field } => write!(f, "non-finite numeric field: {field}"),
            Self::MissingSourceAsset { asset_ref } => {
                write!(
                    f,
                    "source asset {asset_ref} is missing from the asset catalog"
                )
            }
            Self::SourceAssetConflict {
                asset_ref,
                registered,
                catalog,
            } => write!(
                f,
                "source asset {asset_ref} hash conflict: registered {registered}, catalog {catalog}"
            ),
            Self::UnsupportedGeometry { node_id, shape } => {
                write!(f, "unsupported geometry shape {shape:?} on {node_id}")
            }
            Self::UnsupportedLight { light_id, kind } => {
                write!(f, "unsupported light type {kind:?} on {light_id}")
            }
            Self::InvalidKeyframeValue { node_id, property } => {
                write!(f, "invalid keyframe value for {property} on {node_id}")
            }
            Self::WorldTransformMismatch { node_id } => {
                write!(
                    f,
                    "world transform mismatch for {node_id} at shot start frame"
                )
            }
        }
    }
}
impl std::error::Error for BlenderCompileError {}

/// Read-only view of source asset hashes, keyed by exact pinned assetRef.
/// Compilation only reads hashes; it never writes source asset files.
pub trait AssetCatalog {
    /// SHA-256 hex (or any stable content hash) for an exact assetRef.
    fn source_hash(&self, asset_ref: &str) -> Option<String>;
}

#[doc(hidden)]
pub fn manifest_hash(asset_ref: &str) -> String {
    crate::sha256_hex(asset_ref.as_bytes())
}

impl AssetCatalog for BTreeMap<String, String> {
    fn source_hash(&self, asset_ref: &str) -> Option<String> {
        self.get(asset_ref).cloned()
    }
}
impl AssetCatalog for [(String, String)] {
    fn source_hash(&self, asset_ref: &str) -> Option<String> {
        self.iter()
            .find(|(r, _)| r == asset_ref)
            .map(|(_, h)| h.clone())
    }
}
impl AssetCatalog for Vec<(String, String)> {
    fn source_hash(&self, asset_ref: &str) -> Option<String> {
        self.as_slice().source_hash(asset_ref)
    }
}
impl AssetCatalog for [AssetDeclaration] {
    fn source_hash(&self, asset_ref: &str) -> Option<String> {
        if self.iter().any(|a| a.asset_ref == asset_ref) {
            Some(manifest_hash(asset_ref))
        } else {
            None
        }
    }
}
impl AssetCatalog for Vec<AssetDeclaration> {
    fn source_hash(&self, asset_ref: &str) -> Option<String> {
        self.as_slice().source_hash(asset_ref)
    }
}
impl AssetCatalog for [String] {
    fn source_hash(&self, asset_ref: &str) -> Option<String> {
        if self.iter().any(|r| r == asset_ref) {
            Some(manifest_hash(asset_ref))
        } else {
            None
        }
    }
}
impl AssetCatalog for Vec<String> {
    fn source_hash(&self, asset_ref: &str) -> Option<String> {
        self.as_slice().source_hash(asset_ref)
    }
}
impl AssetCatalog for () {
    fn source_hash(&self, _asset_ref: &str) -> Option<String> {
        None
    }
}

/// Owned assetRef-to-hash catalog.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SourceAssetCatalog {
    pub hashes: BTreeMap<String, String>,
}
impl SourceAssetCatalog {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn from_entries(entries: impl IntoIterator<Item = (String, String)>) -> Self {
        Self {
            hashes: entries.into_iter().collect(),
        }
    }
    /// Catalog derived from a shot's own manifest (hash = SHA-256 of the
    /// pinned ref). Prefer real file hashes when source files exist.
    pub fn from_manifest(doc: &ShotDocument) -> Self {
        Self {
            hashes: doc
                .asset_manifest
                .iter()
                .map(|a| (a.asset_ref.clone(), manifest_hash(&a.asset_ref)))
                .collect(),
        }
    }
    pub fn register(&mut self, asset_ref: impl Into<String>, hash: impl Into<String>) {
        self.hashes.insert(asset_ref.into(), hash.into());
    }
}
impl AssetCatalog for SourceAssetCatalog {
    fn source_hash(&self, asset_ref: &str) -> Option<String> {
        self.hashes.get(asset_ref).cloned()
    }
}

/// A compiled local transform (validated data only).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CompiledTransform {
    pub location: [f64; 3],
    pub rotation_euler_deg: [f64; 3],
    pub scale: [f64; 3],
}
impl From<Transform3D> for CompiledTransform {
    fn from(t: Transform3D) -> Self {
        Self {
            location: t.location,
            rotation_euler_deg: t.rotation_euler_deg,
            scale: t.scale,
        }
    }
}

/// Closed primitive mesh kinds mirroring the v1 geometry enum.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CompiledMeshKind {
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
}
impl CompiledMeshKind {
    pub fn shape(&self) -> &'static str {
        match self {
            Self::Box { .. } => "box",
            Self::Sphere { .. } => "sphere",
            Self::Cylinder { .. } => "cylinder",
            Self::Cone { .. } => "cone",
            Self::Plane { .. } => "plane",
            Self::Torus { .. } => "torus",
        }
    }
}

/// One compiled primitive mesh datablock.
#[derive(Clone, Debug, PartialEq)]
pub struct CompiledMesh {
    /// Stable source id (the owning node id).
    pub slate_id: String,
    pub blender_name: String,
    pub asset_ref: Option<String>,
    pub kind: CompiledMeshKind,
}

/// One compiled PBR material datablock.
#[derive(Clone, Debug, PartialEq)]
pub struct CompiledMaterial {
    pub slate_id: String,
    pub blender_name: String,
    pub material_type: String,
    pub base_color_hex: String,
    pub roughness: f64,
    pub metallic: f64,
    pub emissive_hex: Option<String>,
    pub emissive_strength: Option<f64>,
}

/// One compiled light datablock.
#[derive(Clone, Debug, PartialEq)]
pub struct CompiledLight {
    pub slate_id: String,
    pub blender_name: String,
    pub kind: String,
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

/// The compiled locked-off camera datablock.
#[derive(Clone, Debug, PartialEq)]
pub struct CompiledCamera {
    pub slate_id: String,
    pub blender_name: String,
    pub rig_ref: Option<String>,
    pub location: [f64; 3],
    pub target: Option<[f64; 3]>,
    pub rotation_euler_deg: Option<[f64; 3]>,
    pub lens_mm: f64,
    pub sensor_width_mm: f64,
    pub clip_start: f64,
    pub clip_end: f64,
    pub width_px: i64,
    pub height_px: i64,
}

/// One compiled keyframe value: a vec3 or one scalar (pure data).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CompiledKeyframeValue {
    Vec3([f64; 3]),
    Scalar(f64),
}
impl CompiledKeyframeValue {
    pub fn as_vec3(&self) -> Option<[f64; 3]> {
        match self {
            Self::Vec3(v) => Some(*v),
            Self::Scalar(_) => None,
        }
    }
    pub fn as_scalar(&self) -> Option<f64> {
        match self {
            Self::Scalar(v) => Some(*v),
            Self::Vec3(_) => None,
        }
    }
}

/// One compiled keyframe with optional absolute Bezier handles.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CompiledKeyframe {
    pub frame: i64,
    pub value: CompiledKeyframeValue,
    pub handle_in: Option<CompiledKeyframeValue>,
    pub handle_out: Option<CompiledKeyframeValue>,
}

/// One compiled animation channel bound to a stable node id.
#[derive(Clone, Debug, PartialEq)]
pub struct CompiledKeyframeChannel {
    pub slate_id: String,
    pub blender_name: String,
    pub property: String,
    pub interpolation: String,
    pub keyframes: Vec<CompiledKeyframe>,
}
impl CompiledKeyframeChannel {
    /// Registry key for this channel: `<blender object name>#<property>`.
    pub fn registry_key(&self) -> String {
        format!("{}#{}", self.blender_name, self.property)
    }
}

/// All compiled keyframe channels of one shot.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CompiledKeyframes {
    pub channels: Vec<CompiledKeyframeChannel>,
}
impl CompiledKeyframes {
    pub fn len(&self) -> usize {
        self.channels.len()
    }
    pub fn is_empty(&self) -> bool {
        self.channels.is_empty()
    }
    pub fn for_node<'a>(
        &'a self,
        node_id: &'a str,
    ) -> impl Iterator<Item = &'a CompiledKeyframeChannel> + 'a {
        self.channels.iter().filter(move |c| c.slate_id == node_id)
    }
}

/// One compiled scene object: a node placed in the Blender scene.
#[derive(Clone, Debug, PartialEq)]
pub struct CompiledObject {
    /// Stable source id (the shot `nodeId`, e.g. `node:bead`).
    pub slate_id: String,
    pub blender_name: String,
    pub asset_ref: Option<String>,
    pub mesh_name: Option<String>,
    pub material_name: Option<String>,
    pub parent_slate_id: Option<String>,
    pub parent_name: Option<String>,
    /// Evaluated local transform at the shot's first frame.
    pub local_transform: CompiledTransform,
    /// Evaluated world-space origin at the first frame (matches
    /// `slate_domain::evaluate_shot_pose`).
    pub world_location: [f64; 3],
    /// Composed world matrix (row-major 4x4, `T*R*S` per node) at the
    /// first frame; its translation column equals `world_location`.
    pub world_matrix: [[f64; 4]; 4],
}

/// Compile outcome counters across all datablock categories.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CompileStats {
    pub created: usize,
    pub updated: usize,
    pub reused: usize,
    pub total_objects: usize,
}

/// Live Blender datablock registry. Compiling upserts by stable id, so
/// recompilation reuses datablocks instead of duplicating them, and
/// `source_assets` hashes are insert-only and never rewritten.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BlenderObjectRegistry {
    pub objects: BTreeMap<String, CompiledObject>,
    pub meshes: BTreeMap<String, CompiledMesh>,
    pub materials: BTreeMap<String, CompiledMaterial>,
    pub lights: BTreeMap<String, CompiledLight>,
    pub cameras: BTreeMap<String, CompiledCamera>,
    pub keyframes: BTreeMap<String, CompiledKeyframeChannel>,
    /// Read-only source asset hashes (assetRef -> content hash).
    pub source_assets: BTreeMap<String, String>,
}
impl BlenderObjectRegistry {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn object(&self, slate_id: &str) -> Option<&CompiledObject> {
        self.objects.values().find(|o| o.slate_id == slate_id)
    }
    pub fn object_ids(&self) -> BTreeSet<String> {
        self.objects.values().map(|o| o.slate_id.clone()).collect()
    }
    pub fn mesh_ids(&self) -> BTreeSet<String> {
        self.meshes.values().map(|m| m.slate_id.clone()).collect()
    }
    pub fn material_ids(&self) -> BTreeSet<String> {
        self.materials
            .values()
            .map(|m| m.slate_id.clone())
            .collect()
    }
    pub fn light_ids(&self) -> BTreeSet<String> {
        self.lights.values().map(|l| l.slate_id.clone()).collect()
    }
    pub fn camera_ids(&self) -> BTreeSet<String> {
        self.cameras.values().map(|c| c.slate_id.clone()).collect()
    }
    pub fn total_datablocks(&self) -> usize {
        self.objects.len()
            + self.meshes.len()
            + self.materials.len()
            + self.lights.len()
            + self.cameras.len()
            + self.keyframes.len()
    }
    pub fn is_empty(&self) -> bool {
        self.total_datablocks() == 0 && self.source_assets.is_empty()
    }
}

fn upsert<T: PartialEq + Clone>(
    map: &mut BTreeMap<String, T>,
    key: String,
    value: T,
    stats: &mut CompileStats,
) {
    match map.get(&key) {
        None => {
            stats.created += 1;
            map.insert(key, value);
        }
        Some(existing) if *existing == value => {
            stats.reused += 1;
        }
        Some(_) => {
            stats.updated += 1;
            map.insert(key, value);
        }
    }
}

/// The compiled Blender scene IR for one shot. This is also the manifest
/// shape serialized by [`to_blender_payload_json`].
#[derive(Clone, Debug, PartialEq)]
pub struct CompiledBlenderScene {
    pub shot_id: String,
    pub fps: i64,
    pub frame_start: i64,
    pub frame_end: i64,
    pub width_px: i64,
    pub height_px: i64,
    pub objects: Vec<CompiledObject>,
    pub meshes: Vec<CompiledMesh>,
    pub materials: Vec<CompiledMaterial>,
    pub lights: Vec<CompiledLight>,
    pub camera: CompiledCamera,
    pub keyframes: CompiledKeyframes,
    /// Asset hashes applied from the catalog for this shot's manifest.
    pub source_assets: BTreeMap<String, String>,
    pub stats: CompileStats,
}
impl CompiledBlenderScene {
    pub fn object(&self, slate_id: &str) -> Option<&CompiledObject> {
        self.objects.iter().find(|o| o.slate_id == slate_id)
    }
    /// Deterministic canonical JSON manifest (pure data, no code).
    pub fn to_blender_payload_json(&self) -> String {
        to_blender_payload_json(self)
    }
    pub fn to_manifest_json(&self) -> String {
        to_blender_payload_json(self)
    }
}

/// The JSON manifest type: an alias of the compiled scene IR, since the
/// manifest Rust type and its JSON form are one and the same data.
pub type CompiledBlenderManifest = CompiledBlenderScene;

type Mat4 = [[f64; 4]; 4];

fn mat_mul(a: &Mat4, b: &Mat4) -> Mat4 {
    let mut out = [[0.0; 4]; 4];
    for i in 0..4 {
        for j in 0..4 {
            out[i][j] = (0..4).map(|k| a[i][k] * b[k][j]).sum();
        }
    }
    out
}

/// `T(location) * Rz * Ry * Rx * S(scale)`, mirroring the evaluator's
/// Euler-XYZ composition (X first, then Y, then Z).
fn local_matrix(t: &CompiledTransform) -> Mat4 {
    let (sx, cx) = t.rotation_euler_deg[0].to_radians().sin_cos();
    let (sy, cy) = t.rotation_euler_deg[1].to_radians().sin_cos();
    let (sz, cz) = t.rotation_euler_deg[2].to_radians().sin_cos();
    // R = Rz * Ry * Rx (row-major).
    let rx = [[1.0, 0.0, 0.0], [0.0, cx, -sx], [0.0, sx, cx]];
    let ry = [[cy, 0.0, sy], [0.0, 1.0, 0.0], [-sy, 0.0, cy]];
    let rz = [[cz, -sz, 0.0], [sz, cz, 0.0], [0.0, 0.0, 1.0]];
    let mul3 = |a: &[[f64; 3]; 3], b: &[[f64; 3]; 3]| -> [[f64; 3]; 3] {
        let mut o = [[0.0; 3]; 3];
        for i in 0..3 {
            for j in 0..3 {
                o[i][j] = (0..3).map(|k| a[i][k] * b[k][j]).sum();
            }
        }
        o
    };
    let r = mul3(&rz, &mul3(&ry, &rx));
    let mut m = [[0.0; 4]; 4];
    for i in 0..3 {
        for j in 0..3 {
            m[i][j] = r[i][j] * t.scale[j];
        }
        m[i][3] = t.location[i];
    }
    m[3][3] = 1.0;
    m
}

fn check_finite_vec3(field: &str, v: [f64; 3]) -> Result<(), BlenderCompileError> {
    if v.iter().all(|x| x.is_finite()) {
        Ok(())
    } else {
        Err(BlenderCompileError::NonFinite {
            field: field.to_string(),
        })
    }
}

fn check_finite_doc(doc: &ShotDocument) -> Result<(), BlenderCompileError> {
    for node in &doc.nodes {
        check_finite_vec3("location", node.transform.location)?;
        check_finite_vec3("rotationEulerDeg", node.transform.rotation_euler_deg)?;
        check_finite_vec3("scale", node.transform.scale)?;
        if let Some(g) = &node.geometry {
            let finite = match g {
                GeometryDef::Box { size } => size.iter().all(|x| x.is_finite()),
                GeometryDef::Sphere { radius } => radius.is_finite(),
                GeometryDef::Cylinder { radius, depth } | GeometryDef::Cone { radius, depth } => {
                    radius.is_finite() && depth.is_finite()
                }
                GeometryDef::Plane { size } => size.iter().all(|x| x.is_finite()),
                GeometryDef::Torus {
                    major_radius,
                    minor_radius,
                } => major_radius.is_finite() && minor_radius.is_finite(),
                GeometryDef::Unsupported { .. } => true,
            };
            if !finite {
                return Err(BlenderCompileError::NonFinite {
                    field: format!("geometry:{shape}", shape = g.shape()),
                });
            }
        }
    }
    for m in &doc.materials {
        for (field, v) in [("roughness", m.roughness), ("metallic", m.metallic)] {
            if !v.is_finite() {
                return Err(BlenderCompileError::NonFinite {
                    field: field.to_string(),
                });
            }
        }
        if let Some(v) = m.emissive_strength {
            if !v.is_finite() {
                return Err(BlenderCompileError::NonFinite {
                    field: "emissiveStrength".to_string(),
                });
            }
        }
    }
    for l in &doc.lights {
        check_finite_vec3("light.location", l.location)?;
        if !l.energy.is_finite() {
            return Err(BlenderCompileError::NonFinite {
                field: "light.energy".to_string(),
            });
        }
    }
    for ch in &doc.channels {
        for kf in &ch.keyframes {
            let values: [&KeyframeValue; 1] = [&kf.value];
            let mut all: Vec<&KeyframeValue> = values.to_vec();
            if let Some(v) = &kf.handle_in {
                all.push(v);
            }
            if let Some(v) = &kf.handle_out {
                all.push(v);
            }
            for value in all {
                let finite = match value {
                    KeyframeValue::Vec(v) => v.iter().all(|x| x.is_finite()),
                    KeyframeValue::Scalar(v) => v.is_finite(),
                };
                if !finite {
                    return Err(BlenderCompileError::NonFinite {
                        field: format!("keyframe:{}", ch.property.as_str()),
                    });
                }
            }
        }
    }
    Ok(())
}

fn convert_geometry(
    node_id: &str,
    geometry: &GeometryDef,
) -> Result<CompiledMeshKind, BlenderCompileError> {
    Ok(match geometry {
        GeometryDef::Box { size } => CompiledMeshKind::Box { size: *size },
        GeometryDef::Sphere { radius } => CompiledMeshKind::Sphere { radius: *radius },
        GeometryDef::Cylinder { radius, depth } => CompiledMeshKind::Cylinder {
            radius: *radius,
            depth: *depth,
        },
        GeometryDef::Cone { radius, depth } => CompiledMeshKind::Cone {
            radius: *radius,
            depth: *depth,
        },
        GeometryDef::Plane { size } => CompiledMeshKind::Plane { size: *size },
        GeometryDef::Torus {
            major_radius,
            minor_radius,
        } => CompiledMeshKind::Torus {
            major_radius: *major_radius,
            minor_radius: *minor_radius,
        },
        GeometryDef::Unsupported { shape } => {
            return Err(BlenderCompileError::UnsupportedGeometry {
                node_id: node_id.to_string(),
                shape: shape.clone(),
            })
        }
    })
}

fn convert_value(
    node_id: &str,
    property: &AnimProperty,
    value: &KeyframeValue,
) -> Result<CompiledKeyframeValue, BlenderCompileError> {
    let err = || BlenderCompileError::InvalidKeyframeValue {
        node_id: node_id.to_string(),
        property: property.as_str().to_string(),
    };
    if property.is_vec3() {
        value
            .as_vec3()
            .map(CompiledKeyframeValue::Vec3)
            .ok_or_else(err)
    } else {
        value
            .as_scalar()
            .map(CompiledKeyframeValue::Scalar)
            .ok_or_else(err)
    }
}

/// Trusted, non-executable scene-to-Blender compiler. All entry points
/// re-validate the shot and evaluate its pose at the first frame before
/// mutating any registry.
#[derive(Clone, Copy, Debug, Default)]
pub struct BlenderSceneCompiler;

impl BlenderSceneCompiler {
    pub fn new() -> Self {
        Self
    }

    /// Validate `doc`, verify its composed world transforms against
    /// `evaluate_shot_pose` at `start_frame`, resolve every manifest
    /// asset against `catalog`, then upsert all datablocks into
    /// `registry` by stable id. On any error `registry` is untouched.
    pub fn compile_into(
        registry: &mut BlenderObjectRegistry,
        doc: &ShotDocument,
        catalog: &impl AssetCatalog,
    ) -> Result<CompiledBlenderScene, BlenderCompileError> {
        // Gate 1: strict validation (also rejects executable-content
        // documents that carry unsupported/script shapes).
        doc.validate(&ShotValidationLimits::default())
            .map_err(BlenderCompileError::InvalidShot)?;
        check_finite_doc(doc)?;

        // Gate 2: every manifest asset must resolve in the catalog, and
        // registered source hashes are immutable.
        let mut source_assets: BTreeMap<String, String> = BTreeMap::new();
        for entry in &doc.asset_manifest {
            let hash = catalog
                .source_hash(&entry.asset_ref)
                .filter(|h| !h.is_empty())
                .ok_or_else(|| BlenderCompileError::MissingSourceAsset {
                    asset_ref: entry.asset_ref.clone(),
                })?;
            if let Some(registered) = registry.source_assets.get(&entry.asset_ref) {
                if *registered != hash {
                    return Err(BlenderCompileError::SourceAssetConflict {
                        asset_ref: entry.asset_ref.clone(),
                        registered: registered.clone(),
                        catalog: hash,
                    });
                }
            }
            source_assets.insert(entry.asset_ref.clone(), hash);
        }

        // Gate 3: evaluated pose at the first frame (world transforms).
        let start_frame = doc.frame_interval.start_frame;
        let pose = evaluate_shot_pose(doc, start_frame).map_err(BlenderCompileError::Pose)?;

        let mut meshes: Vec<CompiledMesh> = Vec::new();
        for node in &doc.nodes {
            if let Some(geometry) = &node.geometry {
                meshes.push(CompiledMesh {
                    slate_id: node.node_id.clone(),
                    blender_name: blender_mesh_name(&node.node_id),
                    asset_ref: node.asset_ref.clone(),
                    kind: convert_geometry(&node.node_id, geometry)?,
                });
            }
        }
        let materials: Vec<CompiledMaterial> = doc
            .materials
            .iter()
            .map(|m| CompiledMaterial {
                slate_id: m.material_id.clone(),
                blender_name: blender_material_name(&m.material_id),
                material_type: m.material_type.clone(),
                base_color_hex: m.base_color_hex.clone(),
                roughness: m.roughness,
                metallic: m.metallic,
                emissive_hex: m.emissive_hex.clone(),
                emissive_strength: m.emissive_strength,
            })
            .collect();
        let mut lights: Vec<CompiledLight> = Vec::new();
        for l in &doc.lights {
            let kind = match l.kind {
                LightKind::Point => "point",
                LightKind::Sun => "sun",
                LightKind::Spot => "spot",
                LightKind::Area => "area",
                LightKind::Unsupported => {
                    return Err(BlenderCompileError::UnsupportedLight {
                        light_id: l.light_id.clone(),
                        kind: l.kind_name.clone(),
                    })
                }
            };
            lights.push(CompiledLight {
                slate_id: l.light_id.clone(),
                blender_name: blender_light_name(&l.light_id),
                kind: kind.to_string(),
                location: l.location,
                rotation_euler_deg: l.rotation_euler_deg,
                color_hex: l.color_hex.clone(),
                energy: l.energy,
                cast_shadow: l.cast_shadow,
                angle_deg: l.angle_deg,
                spot_size_deg: l.spot_size_deg,
                spot_blend: l.spot_blend,
                size: l.size,
            });
        }
        let camera = CompiledCamera {
            slate_id: doc.camera.camera_id.clone(),
            blender_name: blender_camera_name(&doc.camera.camera_id),
            rig_ref: doc.camera.rig_ref.clone(),
            location: doc.camera.location,
            target: doc.camera.target,
            rotation_euler_deg: doc.camera.rotation_euler_deg,
            lens_mm: doc.camera.lens_mm,
            sensor_width_mm: doc.camera.sensor_width_mm,
            clip_start: doc.camera.clip_start,
            clip_end: doc.camera.clip_end,
            width_px: doc.resolution.width_px,
            height_px: doc.resolution.height_px,
        };

        let mut channels: Vec<CompiledKeyframeChannel> = Vec::new();
        for ch in &doc.channels {
            let mut keyframes = Vec::with_capacity(ch.keyframes.len());
            for kf in &ch.keyframes {
                keyframes.push(CompiledKeyframe {
                    frame: kf.frame,
                    value: convert_value(&ch.node_id, &ch.property, &kf.value)?,
                    handle_in: match &kf.handle_in {
                        Some(v) => Some(convert_value(&ch.node_id, &ch.property, v)?),
                        None => None,
                    },
                    handle_out: match &kf.handle_out {
                        Some(v) => Some(convert_value(&ch.node_id, &ch.property, v)?),
                        None => None,
                    },
                });
            }
            channels.push(CompiledKeyframeChannel {
                slate_id: ch.node_id.clone(),
                blender_name: blender_object_name(&ch.node_id),
                property: ch.property.as_str().to_string(),
                interpolation: ch.interpolation.as_str().to_string(),
                keyframes,
            });
        }
        let keyframes = CompiledKeyframes { channels };

        // World matrices from evaluated locals; verify against pose.
        let mut local_of: BTreeMap<&str, CompiledTransform> = BTreeMap::new();
        for node in &doc.nodes {
            let evaluated = pose.node(&node.node_id).ok_or_else(|| {
                BlenderCompileError::WorldTransformMismatch {
                    node_id: node.node_id.clone(),
                }
            })?;
            local_of.insert(
                node.node_id.as_str(),
                CompiledTransform::from(evaluated.transform),
            );
        }
        let parent_of: BTreeMap<&str, Option<&str>> = doc
            .nodes
            .iter()
            .map(|n| (n.node_id.as_str(), n.parent_node_id.as_deref()))
            .collect();
        fn world_matrix<'a>(
            node_id: &'a str,
            local_of: &BTreeMap<&'a str, CompiledTransform>,
            parent_of: &BTreeMap<&'a str, Option<&'a str>>,
            memo: &mut BTreeMap<&'a str, Mat4>,
        ) -> Mat4 {
            if let Some(m) = memo.get(node_id) {
                return *m;
            }
            let local = local_matrix(&local_of[node_id]);
            let world = match parent_of[node_id] {
                Some(parent) => {
                    let pw = world_matrix(parent, local_of, parent_of, memo);
                    mat_mul(&pw, &local)
                }
                None => local,
            };
            memo.insert(node_id, world);
            world
        }
        let mut memo: BTreeMap<&str, Mat4> = BTreeMap::new();
        let mut objects: Vec<CompiledObject> = Vec::with_capacity(doc.nodes.len());
        for node in &doc.nodes {
            let evaluated = pose.node(&node.node_id).expect("checked above");
            let world = world_matrix(node.node_id.as_str(), &local_of, &parent_of, &mut memo);
            let composed = [world[0][3], world[1][3], world[2][3]];
            let matches = composed
                .iter()
                .zip(evaluated.world_location.iter())
                .all(|(a, b)| (a - b).abs() <= 1e-6);
            if !matches {
                return Err(BlenderCompileError::WorldTransformMismatch {
                    node_id: node.node_id.clone(),
                });
            }
            objects.push(CompiledObject {
                slate_id: node.node_id.clone(),
                blender_name: blender_object_name(&node.node_id),
                asset_ref: node.asset_ref.clone(),
                mesh_name: node
                    .geometry
                    .as_ref()
                    .map(|_| blender_mesh_name(&node.node_id)),
                material_name: node.material_ref.as_deref().map(blender_material_name),
                parent_slate_id: node.parent_node_id.clone(),
                parent_name: node.parent_node_id.as_deref().map(blender_object_name),
                local_transform: CompiledTransform::from(evaluated.transform),
                world_location: evaluated.world_location,
                world_matrix: world,
            });
        }

        // Apply: infallible upserts only, after every gate has passed.
        let mut stats = CompileStats::default();
        for mesh in &meshes {
            upsert(
                &mut registry.meshes,
                mesh.blender_name.clone(),
                mesh.clone(),
                &mut stats,
            );
        }
        for material in &materials {
            upsert(
                &mut registry.materials,
                material.blender_name.clone(),
                material.clone(),
                &mut stats,
            );
        }
        for light in &lights {
            upsert(
                &mut registry.lights,
                light.blender_name.clone(),
                light.clone(),
                &mut stats,
            );
        }
        upsert(
            &mut registry.cameras,
            camera.blender_name.clone(),
            camera.clone(),
            &mut stats,
        );
        for object in &objects {
            upsert(
                &mut registry.objects,
                object.blender_name.clone(),
                object.clone(),
                &mut stats,
            );
        }
        for channel in &keyframes.channels {
            upsert(
                &mut registry.keyframes,
                channel.registry_key(),
                channel.clone(),
                &mut stats,
            );
        }
        for (asset_ref, hash) in &source_assets {
            registry
                .source_assets
                .entry(asset_ref.clone())
                .or_insert_with(|| hash.clone());
        }
        stats.total_objects = registry.objects.len();

        Ok(CompiledBlenderScene {
            shot_id: doc.shot_id.clone(),
            fps: doc.fps,
            frame_start: doc.frame_interval.start_frame,
            frame_end: doc.frame_interval.end_frame,
            width_px: doc.resolution.width_px,
            height_px: doc.resolution.height_px,
            objects,
            meshes,
            materials,
            lights,
            camera,
            keyframes,
            source_assets,
            stats,
        })
    }

    /// Compile into a fresh registry (every datablock is `created`).
    pub fn compile(
        doc: &ShotDocument,
        catalog: &impl AssetCatalog,
    ) -> Result<CompiledBlenderScene, BlenderCompileError> {
        let mut registry = BlenderObjectRegistry::new();
        Self::compile_into(&mut registry, doc, catalog)
    }

    /// Canonical JSON for a compiled scene (see [`to_blender_payload_json`]).
    pub fn to_blender_payload_json(scene: &CompiledBlenderScene) -> String {
        to_blender_payload_json(scene)
    }
}

/// Free-function form of [`BlenderSceneCompiler::compile_into`].
pub fn compile_into(
    registry: &mut BlenderObjectRegistry,
    doc: &ShotDocument,
    catalog: &impl AssetCatalog,
) -> Result<CompiledBlenderScene, BlenderCompileError> {
    BlenderSceneCompiler::compile_into(registry, doc, catalog)
}

/// Deterministic canonical JSON manifest for the trusted loader. Pure
/// data only: validated primitives, materials, lights, transforms,
/// camera, and keyframes. Keys are emitted in sorted order and arrays in
/// declaration order, so equal scenes serialize byte-identically.
pub fn to_blender_payload_json(scene: &CompiledBlenderScene) -> String {
    let mut out = String::from("{\"camera\":");
    push_camera(&mut out, &scene.camera);
    out.push_str(",\"format\":\"slate.blender-manifest.v1\",\"fps\":");
    out.push_str(&scene.fps.to_string());
    out.push_str(",\"frameInterval\":{\"endFrame\":");
    out.push_str(&scene.frame_end.to_string());
    out.push_str(",\"startFrame\":");
    out.push_str(&scene.frame_start.to_string());
    out.push_str("},\"keyframes\":[");
    for (i, ch) in scene.keyframes.channels.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        push_channel(&mut out, ch);
    }
    out.push_str("],\"lights\":[");
    for (i, l) in scene.lights.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        push_light(&mut out, l);
    }
    out.push_str("],\"materials\":[");
    for (i, m) in scene.materials.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        push_material(&mut out, m);
    }
    out.push_str("],\"meshes\":[");
    for (i, m) in scene.meshes.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        push_mesh(&mut out, m);
    }
    out.push_str("],\"objects\":[");
    for (i, o) in scene.objects.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        push_object(&mut out, o);
    }
    out.push_str("],\"resolution\":{\"heightPx\":");
    out.push_str(&scene.height_px.to_string());
    out.push_str(",\"widthPx\":");
    out.push_str(&scene.width_px.to_string());
    out.push_str("},\"shotId\":");
    push_json_string(&mut out, &scene.shot_id);
    out.push_str(",\"sourceAssets\":{");
    for (i, (asset_ref, hash)) in scene.source_assets.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        push_json_string(&mut out, asset_ref);
        out.push(':');
        push_json_string(&mut out, hash);
    }
    out.push_str("},\"stats\":{\"created\":");
    out.push_str(&scene.stats.created.to_string());
    out.push_str(",\"reused\":");
    out.push_str(&scene.stats.reused.to_string());
    out.push_str(",\"totalObjects\":");
    out.push_str(&scene.stats.total_objects.to_string());
    out.push_str(",\"updated\":");
    out.push_str(&scene.stats.updated.to_string());
    out.push_str("}}");
    out
}

fn fmt_num(v: f64) -> String {
    if v == 0.0 {
        "0".to_string()
    } else {
        format!("{v}")
    }
}

fn push_json_string(out: &mut String, value: &str) {
    out.push('"');
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

fn push_opt_string(out: &mut String, value: &Option<String>) {
    match value {
        Some(v) => push_json_string(out, v),
        None => out.push_str("null"),
    }
}

fn push_vec3(out: &mut String, v: [f64; 3]) {
    out.push('[');
    for (i, x) in v.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&fmt_num(*x));
    }
    out.push(']');
}

fn push_opt_vec3(out: &mut String, v: &Option<[f64; 3]>) {
    match v {
        Some(v) => push_vec3(out, *v),
        None => out.push_str("null"),
    }
}

fn push_opt_f64(out: &mut String, v: &Option<f64>) {
    match v {
        Some(v) => out.push_str(&fmt_num(*v)),
        None => out.push_str("null"),
    }
}

fn push_transform(out: &mut String, t: &CompiledTransform) {
    out.push_str("{\"location\":");
    push_vec3(out, t.location);
    out.push_str(",\"rotationEulerDeg\":");
    push_vec3(out, t.rotation_euler_deg);
    out.push_str(",\"scale\":");
    push_vec3(out, t.scale);
    out.push('}');
}

fn push_object(out: &mut String, o: &CompiledObject) {
    out.push_str("{\"assetRef\":");
    push_opt_string(out, &o.asset_ref);
    out.push_str(",\"blenderName\":");
    push_json_string(out, &o.blender_name);
    out.push_str(",\"localTransform\":");
    push_transform(out, &o.local_transform);
    out.push_str(",\"materialName\":");
    push_opt_string(out, &o.material_name);
    out.push_str(",\"meshName\":");
    push_opt_string(out, &o.mesh_name);
    out.push_str(",\"parentName\":");
    push_opt_string(out, &o.parent_name);
    out.push_str(",\"parentSlateId\":");
    push_opt_string(out, &o.parent_slate_id);
    out.push_str(",\"slateId\":");
    push_json_string(out, &o.slate_id);
    out.push_str(",\"worldLocation\":");
    push_vec3(out, o.world_location);
    out.push_str(",\"worldMatrix\":[");
    for (i, row) in o.world_matrix.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push('[');
        for (j, x) in row.iter().enumerate() {
            if j > 0 {
                out.push(',');
            }
            out.push_str(&fmt_num(*x));
        }
        out.push(']');
    }
    out.push_str("]}");
}

fn push_mesh(out: &mut String, m: &CompiledMesh) {
    out.push_str("{\"assetRef\":");
    push_opt_string(out, &m.asset_ref);
    out.push_str(",\"blenderName\":");
    push_json_string(out, &m.blender_name);
    out.push_str(",\"kind\":");
    match &m.kind {
        CompiledMeshKind::Box { size } => {
            out.push_str("{\"shape\":\"box\",\"size\":");
            push_vec3(out, *size);
        }
        CompiledMeshKind::Sphere { radius } => {
            out.push_str("{\"radius\":");
            out.push_str(&fmt_num(*radius));
            out.push_str(",\"shape\":\"sphere\"");
        }
        CompiledMeshKind::Cylinder { radius, depth } => {
            out.push_str("{\"depth\":");
            out.push_str(&fmt_num(*depth));
            out.push_str(",\"radius\":");
            out.push_str(&fmt_num(*radius));
            out.push_str(",\"shape\":\"cylinder\"");
        }
        CompiledMeshKind::Cone { radius, depth } => {
            out.push_str("{\"depth\":");
            out.push_str(&fmt_num(*depth));
            out.push_str(",\"radius\":");
            out.push_str(&fmt_num(*radius));
            out.push_str(",\"shape\":\"cone\"");
        }
        CompiledMeshKind::Plane { size } => {
            out.push_str("{\"shape\":\"plane\",\"size\":[");
            out.push_str(&fmt_num(size[0]));
            out.push(',');
            out.push_str(&fmt_num(size[1]));
            out.push(']');
        }
        CompiledMeshKind::Torus {
            major_radius,
            minor_radius,
        } => {
            out.push_str("{\"majorRadius\":");
            out.push_str(&fmt_num(*major_radius));
            out.push_str(",\"minorRadius\":");
            out.push_str(&fmt_num(*minor_radius));
            out.push_str(",\"shape\":\"torus\"");
        }
    }
    out.push_str("},\"slateId\":");
    push_json_string(out, &m.slate_id);
    out.push('}');
}

fn push_material(out: &mut String, m: &CompiledMaterial) {
    out.push_str("{\"baseColorHex\":");
    push_json_string(out, &m.base_color_hex);
    out.push_str(",\"blenderName\":");
    push_json_string(out, &m.blender_name);
    out.push_str(",\"emissiveHex\":");
    push_opt_string(out, &m.emissive_hex);
    out.push_str(",\"emissiveStrength\":");
    push_opt_f64(out, &m.emissive_strength);
    out.push_str(",\"materialType\":");
    push_json_string(out, &m.material_type);
    out.push_str(",\"metallic\":");
    out.push_str(&fmt_num(m.metallic));
    out.push_str(",\"roughness\":");
    out.push_str(&fmt_num(m.roughness));
    out.push_str(",\"slateId\":");
    push_json_string(out, &m.slate_id);
    out.push('}');
}

fn push_light(out: &mut String, l: &CompiledLight) {
    out.push_str("{\"angleDeg\":");
    push_opt_f64(out, &l.angle_deg);
    out.push_str(",\"blenderName\":");
    push_json_string(out, &l.blender_name);
    out.push_str(",\"castShadow\":");
    out.push_str(if l.cast_shadow { "true" } else { "false" });
    out.push_str(",\"colorHex\":");
    push_json_string(out, &l.color_hex);
    out.push_str(",\"energy\":");
    out.push_str(&fmt_num(l.energy));
    out.push_str(",\"kind\":");
    push_json_string(out, &l.kind);
    out.push_str(",\"location\":");
    push_vec3(out, l.location);
    out.push_str(",\"rotationEulerDeg\":");
    push_opt_vec3(out, &l.rotation_euler_deg);
    out.push_str(",\"size\":");
    match l.size {
        Some(s) => {
            out.push('[');
            out.push_str(&fmt_num(s[0]));
            out.push(',');
            out.push_str(&fmt_num(s[1]));
            out.push(']');
        }
        None => out.push_str("null"),
    }
    out.push_str(",\"slateId\":");
    push_json_string(out, &l.slate_id);
    out.push_str(",\"spotBlend\":");
    push_opt_f64(out, &l.spot_blend);
    out.push_str(",\"spotSizeDeg\":");
    push_opt_f64(out, &l.spot_size_deg);
    out.push('}');
}

fn push_camera(out: &mut String, c: &CompiledCamera) {
    out.push_str("{\"blenderName\":");
    push_json_string(out, &c.blender_name);
    out.push_str(",\"clipEnd\":");
    out.push_str(&fmt_num(c.clip_end));
    out.push_str(",\"clipStart\":");
    out.push_str(&fmt_num(c.clip_start));
    out.push_str(",\"heightPx\":");
    out.push_str(&c.height_px.to_string());
    out.push_str(",\"lensMm\":");
    out.push_str(&fmt_num(c.lens_mm));
    out.push_str(",\"location\":");
    push_vec3(out, c.location);
    out.push_str(",\"rigRef\":");
    push_opt_string(out, &c.rig_ref);
    out.push_str(",\"rotationEulerDeg\":");
    push_opt_vec3(out, &c.rotation_euler_deg);
    out.push_str(",\"sensorWidthMm\":");
    out.push_str(&fmt_num(c.sensor_width_mm));
    out.push_str(",\"slateId\":");
    push_json_string(out, &c.slate_id);
    out.push_str(",\"target\":");
    push_opt_vec3(out, &c.target);
    out.push_str(",\"widthPx\":");
    out.push_str(&c.width_px.to_string());
    out.push('}');
}

fn push_keyframe_value(out: &mut String, v: &CompiledKeyframeValue) {
    match v {
        CompiledKeyframeValue::Vec3(vec) => push_vec3(out, *vec),
        CompiledKeyframeValue::Scalar(x) => out.push_str(&fmt_num(*x)),
    }
}

fn push_channel(out: &mut String, ch: &CompiledKeyframeChannel) {
    out.push_str("{\"blenderName\":");
    push_json_string(out, &ch.blender_name);
    out.push_str(",\"interpolation\":");
    push_json_string(out, &ch.interpolation);
    out.push_str(",\"keyframes\":[");
    for (i, kf) in ch.keyframes.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str("{\"frame\":");
        out.push_str(&kf.frame.to_string());
        out.push_str(",\"handleIn\":");
        match kf.handle_in {
            Some(v) => push_keyframe_value(out, &v),
            None => out.push_str("null"),
        }
        out.push_str(",\"handleOut\":");
        match kf.handle_out {
            Some(v) => push_keyframe_value(out, &v),
            None => out.push_str("null"),
        }
        out.push_str(",\"value\":");
        push_keyframe_value(out, &kf.value);
        out.push('}');
    }
    out.push_str("],\"property\":");
    push_json_string(out, &ch.property);
    out.push_str(",\"slateId\":");
    push_json_string(out, &ch.slate_id);
    out.push('}');
}

/// Fixed, static trusted Blender loader. It is the ONLY Python that ever
/// runs: a constant script that reads a pure-data JSON manifest path from
/// `argv` (after `--`) and upserts datablocks by stable Blender name via
/// `bpy.data.objects.get(...)` and friends, so recompilation reuses
/// objects instead of duplicating them. Run as:
/// `blender --background --factory-startup --python-exit-code 1
/// --python <this script> -- <manifest.json>`.
pub const TRUSTED_BLENDER_LOADER_PY: &str = r##"
"""Trusted Slate Blender loader: pure-data manifest -> Blender scene.

Reads one JSON manifest path from argv after "--". Upserts every
datablock by its stable blenderName, so recompiling a shot reuses the
existing objects, meshes, materials, lights and camera instead of
duplicating them. Source asset files are never opened or modified.
"""

import json
import math
import sys

import bpy
from mathutils import Vector


def load_manifest(path=None):
    if path is None:
        path = sys.argv[sys.argv.index("--") + 1]
    with open(path, "r", encoding="utf-8") as handle:
        return json.load(handle)


def to_linear(channel):
    if channel <= 0.04045:
        return channel / 12.92
    return ((channel + 0.055) / 1.055) ** 2.4


def hex_color(value):
    digits = value.lstrip("#")
    parts = [int(digits[i:i + 2], 16) / 255.0 for i in (0, 2, 4)]
    return tuple(to_linear(part) for part in parts) + (1.0,)


def degrees_to_radians(values):
    return tuple(math.radians(float(value)) for value in values)


def scale_mesh_vertices(mesh, factors):
    for vertex in mesh.vertices:
        vertex.co.x *= factors[0]
        vertex.co.y *= factors[1]
        vertex.co.z *= factors[2]


def create_primitive_object(entry, mesh_entry):
    kind = mesh_entry["kind"]
    shape = kind["shape"]
    if shape == "box":
        bpy.ops.mesh.primitive_cube_add(size=1.0)
        obj = bpy.context.active_object
        scale_mesh_vertices(obj.data, kind["size"])
    elif shape == "sphere":
        bpy.ops.mesh.primitive_uv_sphere_add(radius=kind["radius"])
        obj = bpy.context.active_object
    elif shape == "cylinder":
        bpy.ops.mesh.primitive_cylinder_add(
            radius=kind["radius"], depth=kind["depth"])
        obj = bpy.context.active_object
    elif shape == "cone":
        bpy.ops.mesh.primitive_cone_add(
            radius1=kind["radius"], radius2=0.0, depth=kind["depth"])
        obj = bpy.context.active_object
    elif shape == "plane":
        bpy.ops.mesh.primitive_plane_add(size=1.0)
        obj = bpy.context.active_object
        scale_mesh_vertices(
            obj.data, (kind["size"][0], kind["size"][1], 1.0))
    elif shape == "torus":
        bpy.ops.mesh.primitive_torus_add(
            major_radius=kind["majorRadius"],
            minor_radius=kind["minorRadius"])
        obj = bpy.context.active_object
    else:
        raise ValueError("unsupported mesh shape: " + shape)
    obj.name = entry["blenderName"]
    obj.data.name = mesh_entry["blenderName"]
    if shape != "box" and shape != "plane":
        for polygon in obj.data.polygons:
            polygon.use_smooth = True
    return obj


def rebuild_mesh_geometry(mesh, entry, mesh_entry):
    temp_obj = create_primitive_object(entry, mesh_entry)
    temp_mesh = temp_obj.data
    vertices = [tuple(vertex.co) for vertex in temp_mesh.vertices]
    faces = [tuple(polygon.vertices) for polygon in temp_mesh.polygons]
    smooth = [polygon.use_smooth for polygon in temp_mesh.polygons]
    bpy.data.objects.remove(temp_obj, do_unlink=True)
    bpy.data.meshes.remove(temp_mesh)
    mesh.clear_geometry()
    mesh.from_pydata(vertices, [], faces)
    mesh.update()
    for polygon, use_smooth in zip(mesh.polygons, smooth):
        polygon.use_smooth = use_smooth
    return mesh


def get_or_create_object(entry, meshes_by_name):
    obj = bpy.data.objects.get(entry["blenderName"])
    mesh_name = entry.get("meshName")
    if obj is not None:
        if mesh_name is not None and mesh_name in meshes_by_name:
            existing_mesh = bpy.data.meshes.get(mesh_name)
            if existing_mesh is not None:
                rebuild_mesh_geometry(
                    existing_mesh, entry, meshes_by_name[mesh_name])
                obj.data = existing_mesh
        return obj
    if mesh_name is not None and mesh_name in meshes_by_name:
        existing_mesh = bpy.data.meshes.get(mesh_name)
        if existing_mesh is not None:
            rebuild_mesh_geometry(
                existing_mesh, entry, meshes_by_name[mesh_name])
            obj = bpy.data.objects.new(entry["blenderName"], existing_mesh)
            bpy.context.collection.objects.link(obj)
            return obj
        return create_primitive_object(entry, meshes_by_name[mesh_name])
    obj = bpy.data.objects.new(entry["blenderName"], None)
    bpy.context.collection.objects.link(obj)
    return obj


def set_bsdf_input(principled, names, value):
    for name in names:
        socket = principled.inputs.get(name)
        if socket is not None:
            socket.default_value = value
            return


def get_or_create_material(entry):
    mat = bpy.data.materials.get(entry["blenderName"])
    if mat is None:
        mat = bpy.data.materials.new(name=entry["blenderName"])
    mat.use_nodes = True
    principled = mat.node_tree.nodes.get("Principled BSDF")
    if principled is not None:
        set_bsdf_input(principled, ("Base Color",), hex_color(entry["baseColorHex"]))
        set_bsdf_input(principled, ("Roughness",), float(entry["roughness"]))
        set_bsdf_input(principled, ("Metallic",), float(entry["metallic"]))
        if entry.get("emissiveHex") is not None:
            set_bsdf_input(
                principled, ("Emission Color", "Emission"),
                hex_color(entry["emissiveHex"]))
            strength = entry.get("emissiveStrength")
            if strength is not None:
                set_bsdf_input(
                    principled, ("Emission Strength",), float(strength))
    return mat


def get_or_create_light(entry):
    data = bpy.data.lights.get(entry["blenderName"])
    if data is None:
        data = bpy.data.lights.new(
            name=entry["blenderName"], type=entry["kind"].upper())
    obj = bpy.data.objects.get(entry["blenderName"])
    if obj is None:
        obj = bpy.data.objects.new(entry["blenderName"], data)
        bpy.context.collection.objects.link(obj)
    obj.data = data
    obj.location = entry["location"]
    if entry.get("rotationEulerDeg") is not None:
        obj.rotation_euler = degrees_to_radians(entry["rotationEulerDeg"])
    data.color = hex_color(entry["colorHex"])[:3]
    data.energy = float(entry["energy"])
    data.use_shadow = bool(entry["castShadow"])
    if entry["kind"] == "sun" and entry.get("angleDeg") is not None:
        data.angle = math.radians(float(entry["angleDeg"]))
    if entry["kind"] == "spot":
        if entry.get("spotSizeDeg") is not None:
            data.spot_size = math.radians(float(entry["spotSizeDeg"]))
        if entry.get("spotBlend") is not None:
            data.spot_blend = float(entry["spotBlend"])
    if entry["kind"] == "area" and entry.get("size") is not None:
        data.shape = "RECTANGLE"
        data.size = float(entry["size"][0])
        data.size_y = float(entry["size"][1])
    return obj


def get_or_create_camera(entry):
    data = bpy.data.cameras.get(entry["blenderName"])
    if data is None:
        data = bpy.data.cameras.new(name=entry["blenderName"])
    cam_obj = bpy.data.objects.get(entry["blenderName"])
    if cam_obj is None:
        cam_obj = bpy.data.objects.new(entry["blenderName"], data)
        bpy.context.collection.objects.link(cam_obj)
    cam_obj.data = data
    cam_obj.location = entry["location"]
    if entry.get("target") is not None:
        direction = Vector(entry["target"]) - Vector(entry["location"])
        cam_obj.rotation_euler = direction.to_track_quat("-Z", "Y").to_euler("XYZ")
    elif entry.get("rotationEulerDeg") is not None:
        cam_obj.rotation_euler = degrees_to_radians(entry["rotationEulerDeg"])
    else:
        cam_obj.rotation_euler = (0.0, 0.0, 0.0)
    data.lens = float(entry["lensMm"])
    data.sensor_width = float(entry["sensorWidthMm"])
    data.clip_start = float(entry["clipStart"])
    data.clip_end = float(entry["clipEnd"])
    return cam_obj


def apply_material(obj, entry, materials_by_name):
    if obj.data is None:
        return
    material_name = entry.get("materialName")
    if material_name is None:
        obj.data.materials.clear()
        return
    mat = materials_by_name.get(material_name)
    if mat is None:
        return
    if len(obj.data.materials) == 0:
        obj.data.materials.append(mat)
    else:
        obj.data.materials[0] = mat


VEC3_PATHS = {
    "location": "location",
    "rotationEulerDeg": "rotation_euler",
    "scale": "scale",
}

SCALAR_PROPS = {
    "petalOpeningAngleDeg": "slate_petal_opening_angle_deg",
    "segmentLit": "slate_segment_lit",
}

INTERPOLATIONS = {
    "constant": "CONSTANT",
    "linear": "LINEAR",
    "bezier": "BEZIER",
}


def clear_action_fcurves(obj):
    if obj.animation_data is None or obj.animation_data.action is None:
        return
    action = obj.animation_data.action
    for fcurve in list(action.fcurves):
        action.fcurves.remove(fcurve)


def remove_matching_fcurves(obj, data_path, array_indices):
    if obj.animation_data is None or obj.animation_data.action is None:
        return
    action = obj.animation_data.action
    for fcurve in list(action.fcurves):
        if fcurve.data_path != data_path:
            continue
        if fcurve.array_index not in array_indices:
            continue
        action.fcurves.remove(fcurve)


def style_keyframe_points(
        obj, data_path, frame, array_indices, mode, handle_in, handle_out):
    if obj.animation_data is None or obj.animation_data.action is None:
        return
    for fcurve in obj.animation_data.action.fcurves:
        if fcurve.data_path != data_path:
            continue
        if fcurve.array_index not in array_indices:
            continue
        for kp in fcurve.keyframe_points:
            if int(round(kp.co[0])) != frame:
                continue
            kp.interpolation = mode
            if mode == "BEZIER":
                if handle_in is not None:
                    if isinstance(handle_in, (list, tuple)):
                        handle_value = float(handle_in[fcurve.array_index])
                    else:
                        handle_value = float(handle_in)
                    kp.handle_left_type = 'FREE'
                    kp.handle_left = (kp.handle_left[0], handle_value)
                if handle_out is not None:
                    if isinstance(handle_out, (list, tuple)):
                        handle_value = float(handle_out[fcurve.array_index])
                    else:
                        handle_value = float(handle_out)
                    kp.handle_right_type = 'FREE'
                    kp.handle_right = (kp.handle_right[0], handle_value)


def apply_channel(channel):
    obj = bpy.data.objects.get(channel["blenderName"])
    if obj is None:
        return
    prop = channel["property"]
    mode = INTERPOLATIONS.get(channel["interpolation"], "LINEAR")
    if prop in VEC3_PATHS:
        data_path = VEC3_PATHS[prop]
        array_indices = (0, 1, 2)
    elif prop in SCALAR_PROPS:
        data_path = '["' + SCALAR_PROPS[prop] + '"]'
        array_indices = (0,)
    else:
        return
    remove_matching_fcurves(obj, data_path, array_indices)
    for keyframe in channel["keyframes"]:
        frame = int(keyframe["frame"])
        if prop in VEC3_PATHS:
            value = keyframe["value"]
            if prop == "rotationEulerDeg":
                setattr(obj, data_path, degrees_to_radians(value))
            else:
                setattr(obj, data_path, tuple(float(item) for item in value))
            obj.keyframe_insert(data_path=data_path, frame=frame)
        else:
            custom = SCALAR_PROPS[prop]
            obj[custom] = float(keyframe["value"])
            obj.keyframe_insert(data_path=data_path, frame=frame)
        style_keyframe_points(
            obj, data_path, frame, array_indices, mode,
            keyframe.get("handleIn"), keyframe.get("handleOut"))


def main(manifest=None):
    if manifest is None:
        manifest = load_manifest()
    meshes_by_name = {m["blenderName"]: m for m in manifest["meshes"]}
    materials_by_name = {}
    for entry in manifest["materials"]:
        materials_by_name[entry["blenderName"]] = get_or_create_material(entry)
    objects_by_name = {}
    for entry in manifest["objects"]:
        obj = get_or_create_object(entry, meshes_by_name)
        obj["slate_id"] = entry["slateId"]
        objects_by_name[entry["blenderName"]] = obj
    for entry in manifest["objects"]:
        obj = objects_by_name[entry["blenderName"]]
        parent_name = entry.get("parentName")
        if parent_name is not None and parent_name in objects_by_name:
            obj.parent = objects_by_name[parent_name]
        else:
            obj.parent = None
        transform = entry["localTransform"]
        obj.location = transform["location"]
        obj.rotation_mode = "XYZ"
        obj.rotation_euler = degrees_to_radians(transform["rotationEulerDeg"])
        obj.scale = transform["scale"]
        apply_material(obj, entry, materials_by_name)
    for entry in manifest["lights"]:
        get_or_create_light(entry)
    camera_obj = get_or_create_camera(manifest["camera"])
    scene = bpy.context.scene
    scene.camera = camera_obj
    scene.render.resolution_x = int(manifest["camera"]["widthPx"])
    scene.render.resolution_y = int(manifest["camera"]["heightPx"])
    scene.render.resolution_percentage = 100
    scene.frame_start = int(manifest["frameInterval"]["startFrame"])
    scene.frame_end = int(manifest["frameInterval"]["endFrame"]) - 1
    scene.render.fps = int(manifest["fps"])
    cleared_animation_objects = set()
    for channel in manifest["keyframes"]:
        channel_obj = bpy.data.objects.get(channel["blenderName"])
        if channel_obj is not None and channel_obj.name not in cleared_animation_objects:
            cleared_animation_objects.add(channel_obj.name)
            clear_action_fcurves(channel_obj)
        apply_channel(channel)


if __name__ == "__main__":
    main()
"##;
