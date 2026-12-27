//! Multi-asset Papercraft scene composition (environments, props, characters,
//! and animations), `slate.shot.v1` compiler (replacing Blender), and 3-view
//! orthographic silhouette analysis for AI critique sub-agents.

use crate::papercraft::mesh::{
    apply_flex_morph, build_part_mesh, evaluate_part_transforms, mat4_transform_point,
};
use crate::papercraft::spec::{Paint, PapercraftError, PapercraftSpec, Part, Shape, Vec3};
use crate::papercraft::template::render_template;
use crate::papercraft::terrain::TerrainSpec;
use serde::{Deserialize, Serialize};
use slate_domain::{
    evaluate_shot_pose, GeometryDef, LightKind, ShotDocument, ShotValidationLimits,
};
use std::collections::BTreeMap;

/// Active animation clip binding for a placed Papercraft asset.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AssetAnimationBinding {
    pub clip: String,
    #[serde(default)]
    pub start_frame: i64,
    #[serde(default = "default_speed")]
    pub speed: f32,
    #[serde(default)]
    pub loop_clip: bool,
}

fn default_speed() -> f32 {
    1.0
}

fn default_scale() -> Vec3 {
    [1.0, 1.0, 1.0]
}

fn default_bg() -> String {
    "#F4EFE6".to_string()
}

fn default_lens() -> f32 {
    35.0
}

fn default_sensor() -> f32 {
    36.0
}

fn default_clip_start() -> f32 {
    0.05
}

fn default_clip_end() -> f32 {
    200.0
}

/// One Papercraft asset (environment, prop, or character) placed in a scene.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlacedAsset {
    pub asset_id: String,
    #[serde(default)]
    pub role: String,
    pub spec: PapercraftSpec,
    /// Optional custom painted PNG texture bytes (base64 omitted in JSON;
    /// when `None`, the renderer synthesizes clean paper grain from `spec.palette`).
    #[serde(skip)]
    pub texture_png: Option<Vec<u8>>,
    #[serde(default)]
    pub position: Vec3,
    #[serde(default)]
    pub rotation_deg: Vec3,
    #[serde(default = "default_scale")]
    pub scale: Vec3,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub animation: Option<AssetAnimationBinding>,
}

/// Camera configuration in Papercraft world coordinates (Y-up, +Z front).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SceneCamera {
    pub position: Vec3,
    pub target: Vec3,
    #[serde(default = "default_lens")]
    pub lens_mm: f32,
    #[serde(default = "default_sensor")]
    pub sensor_width_mm: f32,
    #[serde(default = "default_clip_start")]
    pub clip_start: f32,
    #[serde(default = "default_clip_end")]
    pub clip_end: f32,
}

/// Light kind supported by the native Papercraft renderer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SceneLightKind {
    Point,
    Directional,
}

/// Scene light in Papercraft world coordinates (Y-up, +Z front).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SceneLight {
    pub light_id: String,
    pub kind: SceneLightKind,
    pub position: Vec3,
    pub color_hex: String,
    pub intensity: f32,
}

/// Animated transform path on a placed asset inside a [`PapercraftScene`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SceneTrackPath {
    Position,
    Rotation,
    Scale,
}

/// One keyframe at an absolute integer frame.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct SceneTrackKeyframe {
    pub frame: i64,
    pub value: Vec3,
}

/// Shot-level animation track driving a placed asset's world transform.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SceneNodeTrack {
    pub asset_id: String,
    pub path: SceneTrackPath,
    pub keyframes: Vec<SceneTrackKeyframe>,
}

/// Complete declarative multi-asset Papercraft scene ready for frame rendering.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PapercraftScene {
    pub scene_id: String,
    pub fps: u32,
    pub frame_start: i64,
    pub frame_end: i64,
    pub width_px: u32,
    pub height_px: u32,
    #[serde(default = "default_bg")]
    pub background_hex: String,
    pub camera: SceneCamera,
    #[serde(default)]
    pub lights: Vec<SceneLight>,
    pub assets: Vec<PlacedAsset>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tracks: Vec<SceneNodeTrack>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terrain: Option<TerrainSpec>,
}

impl PapercraftScene {
    /// Validate scene dimensions, frame interval, camera, and every placed
    /// asset's [`PapercraftSpec`].
    pub fn validate(&self) -> Result<(), PapercraftError> {
        let err = |m: String| PapercraftError::Validation(m);
        if self.scene_id.trim().is_empty() {
            return Err(err("scene_id must not be empty".to_string()));
        }
        if self.fps == 0 || self.fps > 120 {
            return Err(err(format!("fps {} must be in 1..=120", self.fps)));
        }
        if self.frame_end <= self.frame_start {
            return Err(err(format!(
                "frame interval [{}, {}) must be non-empty",
                self.frame_start, self.frame_end
            )));
        }
        let max_frames = i64::from(self.fps) * 300;
        if self.frame_end - self.frame_start > max_frames {
            return Err(err(format!(
                "scene duration exceeds 300s ceiling ({} frames > {max_frames})",
                self.frame_end - self.frame_start
            )));
        }
        if self.width_px == 0
            || self.height_px == 0
            || self.width_px > 4096
            || self.height_px > 4096
        {
            return Err(err(format!(
                "invalid resolution {}x{}",
                self.width_px, self.height_px
            )));
        }
        if self.camera.lens_mm <= 0.0
            || self.camera.sensor_width_mm <= 0.0
            || self.camera.clip_start <= 0.0
            || self.camera.clip_end <= self.camera.clip_start
        {
            return Err(err("invalid scene camera parameters".to_string()));
        }
        if let Some(terrain) = &self.terrain {
            terrain.validate()?;
        }
        if self.assets.is_empty() && self.terrain.is_none() {
            return Err(err(
                "scene must contain at least one placed asset or procedural terrain".to_string(),
            ));
        }
        let mut ids = std::collections::BTreeSet::new();
        for asset in &self.assets {
            if asset.asset_id.trim().is_empty() {
                return Err(err("placed asset_id must not be empty".to_string()));
            }
            if !ids.insert(&asset.asset_id) {
                return Err(err(format!("duplicate placed asset_id {}", asset.asset_id)));
            }
            asset.spec.validate_standalone()?;
        }
        for track in &self.tracks {
            if !ids.contains(&track.asset_id) {
                return Err(err(format!(
                    "scene track references unknown asset_id {}",
                    track.asset_id
                )));
            }
            if track.keyframes.is_empty() {
                return Err(err(format!(
                    "scene track for {} has no keyframes",
                    track.asset_id
                )));
            }
        }
        Ok(())
    }
}

/// Catalog mapping pinned Slate `assetRef`s (e.g. `flower@1`, `bead@3`) to
/// custom Papercraft models and optional painted textures.
#[derive(Clone, Debug, Default)]
pub struct PapercraftAssetCatalog {
    pub specs: BTreeMap<String, (PapercraftSpec, Option<Vec<u8>>)>,
}

impl PapercraftAssetCatalog {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(
        &mut self,
        asset_ref: impl Into<String>,
        spec: PapercraftSpec,
        texture_png: Option<Vec<u8>>,
    ) {
        self.specs.insert(asset_ref.into(), (spec, texture_png));
    }
}

/// Convert Slate v1 Z-up, Y-forward coordinates `[x, y, z]` into Papercraft
/// Y-up, +Z-front coordinates `[x, z, -y]` (proper right-handed rotation).
fn v1_to_papercraft_pos(v: [f64; 3]) -> Vec3 {
    [v[0] as f32, v[2] as f32, (-v[1]) as f32]
}

fn v1_to_papercraft_rot(r: [f64; 3]) -> Vec3 {
    [r[0] as f32, r[2] as f32, (-r[1]) as f32]
}

fn sanitize_part_name(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .take(80)
        .collect();
    if cleaned.is_empty() {
        "Part".to_string()
    } else {
        cleaned
    }
}

fn primitive_spec_for_geometry(
    name: &str,
    geometry: &GeometryDef,
    color_hex: &str,
) -> PapercraftSpec {
    let part_name = sanitize_part_name(name);
    let island = "BODY".to_string();
    let (shape, size, anchor) = match geometry {
        GeometryDef::Box { size } => (
            Shape::Box,
            [size[0] as f32, size[2] as f32, size[1] as f32],
            0.5,
        ),
        GeometryDef::Sphere { radius } => {
            let d = (*radius as f32 * 2.0).max(0.01);
            (Shape::Oval, [d, d, d], 0.5)
        }
        GeometryDef::Cylinder { radius, depth } => (
            Shape::Cylinder,
            [*radius as f32, *depth as f32, *radius as f32],
            0.5,
        ),
        GeometryDef::Cone { radius, depth } => (
            Shape::Cylinder,
            [
                *radius as f32,
                *depth as f32,
                (*radius as f32 * 0.05).max(0.005),
            ],
            0.5,
        ),
        GeometryDef::Plane { size } => (Shape::Card, [size[0] as f32, size[1] as f32, 0.0], 0.5),
        GeometryDef::Torus {
            major_radius,
            minor_radius,
        } => {
            let d = ((*major_radius + *minor_radius) * 2.0) as f32;
            (Shape::Oval, [d, (*minor_radius * 2.0) as f32, d], 0.5)
        }
        GeometryDef::Unsupported { .. } => (Shape::Box, [0.2, 0.2, 0.2], 0.5),
    };

    let mut palette = BTreeMap::new();
    palette.insert(
        island.clone(),
        Paint {
            color: color_hex.to_string(),
            paint: "Matte folded craft paper".to_string(),
        },
    );
    PapercraftSpec {
        title: part_name.clone(),
        style: "Papercraft primitive".to_string(),
        design: None,
        palette,
        parts: vec![Part {
            name: part_name,
            parent: None,
            shape,
            size,
            pivot: [0.0, 0.0, 0.0],
            rotation: [0.0, 0.0, 0.0],
            uv_island: island,
            rim_island: None,
            role: "prop".to_string(),
            paint: "Paper surface".to_string(),
            rim_paint: None,
            anchor,
            profile: Vec::new(),
        }],
        clips: Vec::new(),
    }
}

/// Compile a validated [`ShotDocument`] (`slate.shot.v1`) directly into a
/// native [`PapercraftScene`] so any Slate shot renders through Papercraft
/// with zero Blender dependency.
pub fn compile_shot_to_papercraft_scene(
    doc: &ShotDocument,
    catalog: &PapercraftAssetCatalog,
) -> Result<PapercraftScene, PapercraftError> {
    doc.validate(&ShotValidationLimits::default())
        .map_err(|d| PapercraftError::Validation(format!("invalid shot document: {d}")))?;

    let start_frame = doc.frame_interval.start_frame;
    let end_frame = doc.frame_interval.end_frame;
    let start_pose = evaluate_shot_pose(doc, start_frame)
        .map_err(|e| PapercraftError::Validation(format!("pose eval failed: {e}")))?;

    let material_colors: BTreeMap<&str, &str> = doc
        .materials
        .iter()
        .map(|m| (m.material_id.as_str(), m.base_color_hex.as_str()))
        .collect();

    let mut assets = Vec::new();
    let mut tracks = Vec::new();
    let mut used_catalog_assets = std::collections::BTreeSet::new();

    for node in &doc.nodes {
        let world_loc = start_pose
            .world_location_of(&node.node_id)
            .unwrap_or(node.transform.location);
        let pos = v1_to_papercraft_pos(world_loc);
        let rot = v1_to_papercraft_rot(node.transform.rotation_euler_deg);
        let scale = [
            node.transform.scale[0] as f32,
            node.transform.scale[2] as f32,
            node.transform.scale[1] as f32,
        ];

        // If the asset catalog supplies a rich PapercraftSpec for this node's
        // asset_ref (e.g., a custom Papercraft flower or character), place it
        // once at the root node for that assetRef.
        if let Some(asset_ref) = &node.asset_ref {
            if let Some((spec, tex)) = catalog.specs.get(asset_ref) {
                if node.parent_node_id.is_none() && used_catalog_assets.insert(asset_ref.clone()) {
                    let clip =
                        spec.available_clips()
                            .first()
                            .cloned()
                            .map(|clip| AssetAnimationBinding {
                                clip,
                                start_frame,
                                speed: 1.0,
                                loop_clip: true,
                            });
                    assets.push(PlacedAsset {
                        asset_id: node.node_id.clone(),
                        role: "asset".to_string(),
                        spec: spec.clone(),
                        texture_png: tex.clone(),
                        position: pos,
                        rotation_deg: rot,
                        scale,
                        animation: clip,
                    });
                    continue;
                } else if used_catalog_assets.contains(asset_ref) {
                    continue;
                }
            }
        }

        let Some(geometry) = &node.geometry else {
            continue;
        };
        let color_hex = node
            .material_ref
            .as_deref()
            .and_then(|id| material_colors.get(id).copied())
            .unwrap_or("#CFC7B8");
        let spec = primitive_spec_for_geometry(&node.node_id, geometry, color_hex);
        assets.push(PlacedAsset {
            asset_id: node.node_id.clone(),
            role: "primitive".to_string(),
            spec,
            texture_png: None,
            position: pos,
            rotation_deg: rot,
            scale,
            animation: None,
        });
    }

    // Sample animated node trajectories from `evaluate_shot_pose` so every
    // shot-format keyframe (including parent-child hierarchies & cubic Bezier
    // curves) transfers cleanly to the Papercraft scene.
    let animated_nodes: std::collections::BTreeSet<&str> =
        doc.channels.iter().map(|c| c.node_id.as_str()).collect();
    if !animated_nodes.is_empty() {
        for asset in &assets {
            if animated_nodes.contains(asset.asset_id.as_str()) {
                let mut pos_keys = Vec::new();
                for f in start_frame..end_frame {
                    if let Ok(pose) = evaluate_shot_pose(doc, f) {
                        if let Some(w) = pose.world_location_of(&asset.asset_id) {
                            pos_keys.push(SceneTrackKeyframe {
                                frame: f,
                                value: v1_to_papercraft_pos(w),
                            });
                        }
                    }
                }
                if !pos_keys.is_empty() {
                    tracks.push(SceneNodeTrack {
                        asset_id: asset.asset_id.clone(),
                        path: SceneTrackPath::Position,
                        keyframes: pos_keys,
                    });
                }
            }
        }
    }

    let cam_pos = v1_to_papercraft_pos(doc.camera.location);
    let cam_target = doc
        .camera
        .target
        .map(v1_to_papercraft_pos)
        .unwrap_or([0.0, 0.0, 0.0]);
    let lights = doc
        .lights
        .iter()
        .map(|l| SceneLight {
            light_id: l.light_id.clone(),
            kind: match l.kind {
                LightKind::Sun => SceneLightKind::Directional,
                _ => SceneLightKind::Point,
            },
            position: v1_to_papercraft_pos(l.location),
            color_hex: l.color_hex.clone(),
            intensity: (l.energy as f32 / 3.0).clamp(0.1, 4.0),
        })
        .collect();

    let scene = PapercraftScene {
        scene_id: doc.shot_id.clone(),
        fps: doc.fps as u32,
        frame_start: start_frame,
        frame_end: end_frame,
        width_px: doc.resolution.width_px as u32,
        height_px: doc.resolution.height_px as u32,
        background_hex: "#1E2028".to_string(),
        camera: SceneCamera {
            position: cam_pos,
            target: cam_target,
            lens_mm: doc.camera.lens_mm as f32,
            sensor_width_mm: doc.camera.sensor_width_mm as f32,
            clip_start: doc.camera.clip_start as f32,
            clip_end: doc.camera.clip_end as f32,
        },
        lights,
        assets,
        tracks,
        terrain: None,
    };
    scene.validate()?;
    Ok(scene)
}

/// 2D orthographic bounds for one part in a projected review view.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProjectedBounds {
    pub part_name: String,
    pub role: String,
    pub min_x: f32,
    pub max_x: f32,
    pub min_y: f32,
    pub max_y: f32,
    pub width: f32,
    pub height: f32,
}

/// Orthographic projection summary for one camera angle (Front, 3/4, or Side).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ViewProjectionReport {
    pub view_name: String,
    pub yaw_deg: f32,
    pub total_width: f32,
    pub total_height: f32,
    pub parts: Vec<ProjectedBounds>,
}

/// Three-view orthographic silhouette & proportion report fed to the AI Critic
/// sub-agent so it critiques real geometry rather than guessing from JSON.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OrthographicReview {
    pub title: String,
    pub part_count: usize,
    pub island_count: usize,
    pub clip_names: Vec<String>,
    pub views: Vec<ViewProjectionReport>,
    pub cues: Vec<String>,
}

/// Compute front (0°), three-quarter (45°), and side (90°) orthographic
/// projections and design cues for a [`PapercraftSpec`] at a given pose.
pub fn analyze_orthographic_review(
    spec: &PapercraftSpec,
    active_clip: Option<&str>,
    time_secs: f32,
) -> Result<OrthographicReview, PapercraftError> {
    let (_, map) = render_template(spec, true)?;
    let transforms = evaluate_part_transforms(spec, active_clip, time_secs, false);

    let mut world_parts: Vec<(&Part, Vec<Vec3>)> = Vec::new();
    for tf in &transforms {
        let part = &spec.parts[tf.part_index];
        if part.shape == Shape::Joint {
            continue;
        }
        let mut m = build_part_mesh(part, &map);
        apply_flex_morph(&mut m, part, tf.flex_weights);
        let pts: Vec<Vec3> = m
            .positions
            .iter()
            .map(|&p| mat4_transform_point(&tf.world_matrix, p))
            .collect();
        world_parts.push((part, pts));
    }

    let mut views = Vec::new();
    for (view_name, yaw_deg) in [
        ("front", 0.0f32),
        ("three_quarter", 45.0f32),
        ("side", 90.0f32),
    ] {
        let (s, c) = yaw_deg.to_radians().sin_cos();
        let mut part_bounds = Vec::new();
        let mut min_x = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_y = f32::NEG_INFINITY;

        for (part, pts) in &world_parts {
            let mut px0 = f32::INFINITY;
            let mut px1 = f32::NEG_INFINITY;
            let mut py0 = f32::INFINITY;
            let mut py1 = f32::NEG_INFINITY;
            for &[x, y, z] in pts {
                let u = x * c + z * s;
                let v = y;
                px0 = px0.min(u);
                px1 = px1.max(u);
                py0 = py0.min(v);
                py1 = py1.max(v);
            }
            if px0.is_finite() {
                min_x = min_x.min(px0);
                max_x = max_x.max(px1);
                min_y = min_y.min(py0);
                max_y = max_y.max(py1);
                part_bounds.push(ProjectedBounds {
                    part_name: part.name.clone(),
                    role: part.role.clone(),
                    min_x: px0,
                    max_x: px1,
                    min_y: py0,
                    max_y: py1,
                    width: px1 - px0,
                    height: py1 - py0,
                });
            }
        }
        views.push(ViewProjectionReport {
            view_name: view_name.to_string(),
            yaw_deg,
            total_width: if min_x.is_finite() {
                max_x - min_x
            } else {
                0.0
            },
            total_height: if min_y.is_finite() {
                max_y - min_y
            } else {
                0.0
            },
            parts: part_bounds,
        });
    }

    let mut cues = Vec::new();
    if let Some(front) = views.first() {
        if front.total_height > 1e-4 {
            let aspect = front.total_width / front.total_height;
            cues.push(format!(
                "Front silhouette width/height ratio is {:.2} ({:.2} x {:.2} units).",
                aspect, front.total_width, front.total_height
            ));
        }
        if let Some(design) = &spec.design {
            if design.kind.eq_ignore_ascii_case("human") {
                if let Some(head) = front
                    .parts
                    .iter()
                    .find(|p| p.role.eq_ignore_ascii_case("head"))
                {
                    if head.height > 1e-4 && front.total_height > 1e-4 {
                        let actual_heads = front.total_height / head.height;
                        if let Some(target) = design.heads_tall {
                            cues.push(format!(
                                "Measured {:.1} heads tall against target {:.1} heads.",
                                actual_heads, target
                            ));
                        } else {
                            cues.push(format!("Measured {:.1} heads tall.", actual_heads));
                        }
                    }
                }
            }
        }
    }
    if let (Some(front), Some(side)) = (views.first(), views.get(2)) {
        if front.total_width > 1e-4 && side.total_width > 1e-4 {
            cues.push(format!(
                "Profile depth is {:.0}% of front width.",
                100.0 * side.total_width / front.total_width
            ));
        }
    }

    Ok(OrthographicReview {
        title: spec.title.clone(),
        part_count: spec.parts.len(),
        island_count: map.len(),
        clip_names: spec.available_clips(),
        views,
        cues,
    })
}
