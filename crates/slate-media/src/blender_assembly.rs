//! Headless Blender Assembly Engine (`assemble.py` + `HeadlessBlenderAssembler`).
//!
//! Takes a complete, validated, pure-data [`BlenderAssemblyManifest`] (rigged
//! SMPL-H character `.glb`s, `character_meta.json` with hair guides & 27-fabric
//! PBR/physics specs, terrain `.glb`, prop `.glb`s, HY-Motion 22-bone F-curves,
//! merged/solved ARKit + facial bone animation, deterministic 2-bone arm IK +
//! `CHILD_OF` prop contact constraints, and camera cuts) and drives a single
//! static trusted Python script ([`TRUSTED_BLENDER_ASSEMBLE_PY`]) inside
//! `blender --background`.
//!
//! Zero model-authored Python is ever interpolated or executed.

#![forbid(unsafe_code)]

use crate::facial_solver::SolvedFacialFrame;
use crate::resumable_render::validate_png_bytes;
use serde::{Deserialize, Serialize};
use slate_domain::CancellationToken;
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;

const SENSITIVE_ENV_VARS: [&str; 8] = [
    "SLATE_PROVIDER_API_KEY",
    "OPENAI_API_KEY",
    "ANTHROPIC_API_KEY",
    "GEMINI_API_KEY",
    "DEEPSEEK_API_KEY",
    "AWS_SECRET_ACCESS_KEY",
    "GITHUB_TOKEN",
    "GH_TOKEN",
];

// ============================================================================
// Canonical Y-up (+Z front) -> Blender Z-up (-Y front) Coordinate Conversion
// ============================================================================

/// Convert a position vector from Slate/Three.js/HY-Motion right-handed
/// Y-up (+Z front) to Blender right-handed Z-up (-Y front): `(x, -z, y)`.
pub fn yup_to_blender_pos(p: [f32; 3]) -> [f32; 3] {
    [p[0], -p[2], p[1]]
}

/// Convert a unit quaternion from Slate Y-up `[x, y, z, w]` to Blender Z-up
/// `[w, x, y, z]` using basis change `R_c * Q_y * R_c^-1` (+90° around +X).
pub fn yup_to_blender_quat_wxyz(q_xyzw: [f32; 4]) -> [f32; 4] {
    let [qx, qy, qz, qw] = q_xyzw;
    // Rotation by +90° around X maps (x, y, z) -> (x, -z, y); for a pure basis
    // conjugation of a quaternion's vector part: (vx, vy, vz) -> (vx, -vz, vy).
    let bx = qx;
    let by = -qz;
    let bz = qy;
    let bw = qw;
    let n = (bw * bw + bx * bx + by * by + bz * bz).sqrt();
    if n.is_finite() && n > 1e-6 {
        [bw / n, bx / n, by / n, bz / n]
    } else {
        [1.0, 0.0, 0.0, 0.0]
    }
}

/// Convert a Blender Z-up position back to Slate Y-up `(x, z, -y)`.
pub fn blender_to_yup_pos(p: [f32; 3]) -> [f32; 3] {
    [p[0], p[2], -p[1]]
}

// ============================================================================
// Pure-Data Assembly Manifest Types
// ============================================================================

/// Render tier plus lightweight vision-critique stills.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "tier", rename_all = "snake_case")]
pub enum BlenderRenderTier {
    /// Fast EEVEE Next keyframes (640x360) for multimodal DeepSeek critique.
    CritiqueStills { frames: Vec<u32> },
    /// Ultra-lightweight real-time Blender Workbench rasterizer (stays cool on laptops).
    FastWorkbench,
    /// Fast EEVEE Next full sequence for smooth GPUI Studio review scrubbing.
    ReviewEevee,
    /// Full-quality Cycles Metal GPU + denoiser + Hair Curves + Cloth modifier.
    MasterCycles {
        #[serde(default = "default_cycles_samples")]
        samples: u32,
    },
}

fn default_cycles_samples() -> u32 {
    48
}

/// Sky, fog, and lighting parameters in Blender Z-up coordinates.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AssemblyAtmosphere {
    pub sky_top_hex: String,
    pub sky_horizon_hex: String,
    pub fog_density: f32,
    pub key_direction: [f32; 3],
    pub key_color_hex: String,
    pub key_energy: f32,
    pub rim_color_hex: String,
    pub rim_energy: f32,
}

impl Default for AssemblyAtmosphere {
    fn default() -> Self {
        Self {
            sky_top_hex: "#1c2842".to_string(),
            sky_horizon_hex: "#5a7199".to_string(),
            fog_density: 0.012,
            key_direction: [0.45, -0.55, 0.70],
            key_color_hex: "#fff0d6".to_string(),
            key_energy: 4.5,
            rim_color_hex: "#8cb6ff".to_string(),
            rim_energy: 120.0,
        }
    }
}

/// Keyframed prop transform in Blender Z-up coordinates.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AssemblyPropKeyframe {
    pub frame: u32,
    pub position: [f32; 3],
    pub rotation_euler_deg: [f32; 3],
    pub scale: [f32; 3],
}

/// One placed `.glb` prop or environment asset.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AssemblyProp {
    pub prop_id: String,
    pub glb_path: PathBuf,
    pub position: [f32; 3],
    pub rotation_euler_deg: [f32; 3],
    pub scale: [f32; 3],
    #[serde(default)]
    pub active_clip: Option<String>,
    #[serde(default)]
    pub keyframes: Vec<AssemblyPropKeyframe>,
}

/// SMPL-H 22-bone body animation in Blender Z-up coordinates.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AssemblyBodyMotion {
    pub joint_names: Vec<String>,
    /// Pelvis world positions per frame (Blender Z-up).
    pub root_translations: Vec<[f32; 3]>,
    /// Frame-major joint quaternions `[w, x, y, z]` (Blender Z-up).
    pub joint_quats_wxyz: Vec<Vec<[f32; 4]>>,
}

/// One rigged Papercraft character actor placed in the Blender scene.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AssemblyActor {
    pub actor_id: String,
    pub glb_path: PathBuf,
    pub meta_json_path: PathBuf,
    #[serde(default)]
    pub body_motion: Option<AssemblyBodyMotion>,
    #[serde(default)]
    pub facial_frames: Vec<SolvedFacialFrame>,
    #[serde(default = "default_true")]
    pub enable_hair_curves: bool,
    #[serde(default)]
    pub enable_cloth_sim: bool,
    #[serde(default)]
    pub yaw_deg: f32,
}

fn default_true() -> bool {
    true
}

/// Animated foreground/midground crowd silhouette dancer on the dance floor.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AssemblyCrowdDancer {
    pub id: String,
    pub position: [f32; 2],
    pub height_m: f32,
    pub color_hex: String,
    pub phase: f32,
    #[serde(default)]
    pub glb_path: Option<PathBuf>,
    #[serde(default)]
    pub meta_json_path: Option<PathBuf>,
}

/// Parametric stool/chair seat in Blender Z-up meters.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AssemblySeat {
    pub id: String,
    pub position: [f32; 3],
    pub seat_height: f32,
    pub radius: f32,
}

/// Parametric bar counter in Blender Z-up meters.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AssemblyBarCounter {
    pub center_xy: [f32; 2],
    pub length: f32,
    pub depth: f32,
    pub height: f32,
    #[serde(default)]
    pub yaw_deg: f32,
}

/// Parametric round high-top cocktail bar table placed in front of seated characters
/// (Blender Z-up meters) so arms rest naturally forward on the tabletop.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AssemblyBarTable {
    pub center_xy: [f32; 2],
    pub radius: f32,
    pub height: f32,
}

/// Parametric enclosed interior architectural set (walls, floor, ceiling,
/// bar counter, high-top bar table, stools, back-bar bottles, pendant lamps,
/// dance-floor wash).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AssemblyInteriorSet {
    pub venue_type: String,
    pub room_size: [f32; 3],
    pub wall_color_hex: String,
    pub floor_color_hex: String,
    pub wood_color_hex: String,
    pub accent_color_hex: String,
    pub warm_light_hex: String,
    pub cool_light_hex: String,
    #[serde(default)]
    pub bar_counter: Option<AssemblyBarCounter>,
    #[serde(default)]
    pub bar_table: Option<AssemblyBarTable>,
    #[serde(default)]
    pub stools: Vec<AssemblySeat>,
    #[serde(default = "default_true")]
    pub has_backbar_shelves: bool,
    #[serde(default = "default_true")]
    pub has_dance_floor_lights: bool,
    #[serde(default)]
    pub crowd_dancers: Vec<AssemblyCrowdDancer>,
    #[serde(default)]
    pub shelf_glow_hex: Option<String>,
    #[serde(default)]
    pub bottle_palette: Vec<String>,
}

fn default_surface_contact() -> String {
    "surface_contact".to_string()
}

/// Deterministic 2-bone arm IK + optional `CHILD_OF` prop contact specification.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AssemblyPropInteraction {
    pub interaction_id: String,
    pub actor_id: String,
    pub prop_id: String,
    /// `"left"` | `"right"` | `"both"`
    pub hand: String,
    /// `"surface_contact"` (IK target only, static furniture) | `"carry_prop"` (`CHILD_OF` attachment).
    #[serde(default = "default_surface_contact")]
    pub interaction_kind: String,
    pub reach_frame: u32,
    pub grasp_frame: u32,
    pub release_frame: u32,
    /// Prop grab offset relative to hand target (Blender Z-up).
    pub attach_offset: [f32; 3],
    /// Optional placement target on release (Blender Z-up).
    #[serde(default)]
    pub world_target: Option<[f32; 3]>,
}

/// One camera keyframe cue in Blender Z-up coordinates.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AssemblyCameraCue {
    pub frame: u32,
    pub position: [f32; 3],
    pub target: [f32; 3],
    pub lens_mm: f32,
    #[serde(default)]
    pub is_hard_cut: bool,
}

/// Complete declarative manifest handed to `TRUSTED_BLENDER_ASSEMBLE_PY`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BlenderAssemblyManifest {
    pub shot_id: String,
    pub fps: u32,
    pub frame_start: u32,
    pub frame_end: u32,
    pub width_px: u32,
    pub height_px: u32,
    pub render_tier: BlenderRenderTier,
    /// Optional explicit frame list overriding full `[frame_start, frame_end)` rendering
    /// across any render tier (e.g. rendering only 4 critique stills in `FastWorkbench`).
    #[serde(default)]
    pub render_frames: Option<Vec<u32>>,
    pub atmosphere: AssemblyAtmosphere,
    #[serde(default)]
    pub terrain_glb: Option<PathBuf>,
    /// Optional baked UV albedo PNG matching `terrain_glb` so Workbench (`TEXTURE` mode),
    /// EEVEE, and Cycles all display real biome/cliff/path coloration identically.
    #[serde(default)]
    pub terrain_albedo_png: Option<PathBuf>,
    #[serde(default)]
    pub water_level: Option<f32>,
    #[serde(default)]
    pub interior_set: Option<AssemblyInteriorSet>,
    #[serde(default)]
    pub focus_actor_id: Option<String>,
    #[serde(default)]
    pub props: Vec<AssemblyProp>,
    #[serde(default)]
    pub actors: Vec<AssemblyActor>,
    #[serde(default)]
    pub prop_interactions: Vec<AssemblyPropInteraction>,
    #[serde(default)]
    pub camera_cues: Vec<AssemblyCameraCue>,
}

// ============================================================================
// Static Trusted Blender Assembly Script (`assemble.py`)
// ============================================================================

/// Fixed, static Python script executed by `blender --background --python`.
/// Supports Blender 4.x and 5.x (EEVEE Next / EEVEE, Cycles Metal GPU,
/// Hair Curves + Principled Hair BSDF, 27-fabric Principled BSDF + Cloth
/// Modifier with vertex-group pinning, SMPL-H bone animation, ARKit + facial
/// bones, and 2-bone arm IK + `CHILD_OF` prop contact).
pub const TRUSTED_BLENDER_ASSEMBLE_PY: &str = r##""""Trusted Slate headless Blender scene assembler & renderer.

Reads a pure-data BlenderAssemblyManifest JSON passed after "--":
  blender --background --factory-startup --python-exit-code 1 \
      --python assemble.py -- <manifest.json> --output-dir <dir>
"""
import json
import math
import os
import re
import sys

import bmesh
import bpy
from mathutils import Euler, Matrix, Quaternion, Vector


def strip_blender_suffix(name):
    return re.sub(r"\.\d{3}$", "", name or "")


def parse_args():
    argv = sys.argv[sys.argv.index("--") + 1:] if "--" in sys.argv else []
    manifest_path = argv[0]
    out_dir = argv[argv.index("--output-dir") + 1]
    return manifest_path, out_dir


def hex_to_rgba(hex_str, fallback=(0.5, 0.5, 0.5, 1.0)):
    if not isinstance(hex_str, str):
        return fallback
    s = hex_str.strip().lstrip("#")
    if len(s) != 6:
        return fallback
    def _lin(c):
        x = max(0.0, min(1.0, c / 255.0))
        return x / 12.92 if x <= 0.04045 else ((x + 0.055) / 1.055) ** 2.4
    try:
        return (_lin(int(s[0:2], 16)), _lin(int(s[2:4], 16)), _lin(int(s[4:6], 16)), 1.0)
    except ValueError:
        return fallback


def clear_scene():
    bpy.ops.wm.read_factory_settings(use_empty=True)


def set_bsdf(bsdf, names, value):
    for n in names:
        sock = bsdf.inputs.get(n)
        if sock is not None:
            try:
                sock.default_value = value
                return
            except Exception:
                pass


def iter_fcurves(id_data):
    ad = getattr(id_data, "animation_data", None)
    if ad is None or ad.action is None:
        return []
    action = ad.action
    if hasattr(action, "fcurves"):
        return list(action.fcurves)
    # Blender 5.x layered action compatibility
    out = []
    for layer in getattr(action, "layers", []):
        for strip in getattr(layer, "strips", []):
            for cb in getattr(strip, "channelbags", []):
                out.extend(list(getattr(cb, "fcurves", [])))
    return out


def configure_render(manifest):
    scene = bpy.context.scene
    tier_info = manifest["render_tier"]
    tier = tier_info["tier"]
    scene.render.fps = int(manifest["fps"])
    scene.frame_start = int(manifest["frame_start"])
    scene.frame_end = max(int(manifest["frame_start"]), int(manifest["frame_end"]) - 1)
    scene.render.resolution_x = int(manifest["width_px"])
    scene.render.resolution_y = int(manifest["height_px"])
    scene.render.resolution_percentage = 100
    scene.render.image_settings.file_format = "PNG"

    # Prefer AgX filmic tone mapping if available
    try:
        scene.view_settings.view_transform = "AgX"
    except Exception:
        try:
            scene.view_settings.view_transform = "Filmic"
        except Exception:
            pass

    scene.render.use_motion_blur = True
    scene.render.motion_blur_shutter = 0.45

    if tier == "master_cycles":
        scene.render.engine = "CYCLES"
        samples = int(tier_info.get("samples", 32))
        scene.cycles.samples = samples
        scene.cycles.use_adaptive_sampling = True
        scene.cycles.max_bounces = 6
        scene.cycles.diffuse_bounces = 3
        scene.cycles.glossy_bounces = 3
        scene.cycles.transmission_bounces = 4
        try:
            scene.cycles.use_denoising = True
            scene.cycles.denoising_input_passes = "RGB_ALBEDO_NORMAL"
        except Exception:
            pass
        try:
            prefs = bpy.context.preferences.addons["cycles"].preferences
            prefs.compute_device_type = "METAL"
            prefs.get_devices()
            any_gpu = False
            for dev in prefs.devices:
                if dev.type == "METAL":
                    dev.use = True
                    any_gpu = True
            if any_gpu:
                scene.cycles.device = "GPU"
        except Exception:
            scene.cycles.device = "CPU"
    elif tier == "fast_workbench":
        scene.render.engine = "BLENDER_WORKBENCH"
        scene.render.use_motion_blur = False
        try:
            sh = scene.display.shading
            sh.light = "STUDIO"
            sh.color_type = "TEXTURE"
            sh.show_shadows = True
            sh.shadow_intensity = 0.42
            sh.show_cavity = True
        except Exception:
            pass
        try:
            scene.display.render_aa = "FXAA"
        except Exception:
            pass
    else:
        for eng in ("BLENDER_EEVEE_NEXT", "BLENDER_EEVEE"):
            try:
                scene.render.engine = eng
                break
            except Exception:
                continue
        if hasattr(scene, "eevee"):
            try:
                scene.eevee.taa_render_samples = 20 if tier == "critique_stills" else 32
            except Exception:
                pass
            try:
                scene.eevee.use_shadows = True
                scene.eevee.shadow_resolution_scale = 1.0
            except Exception:
                pass

    explicit_frames = manifest.get("render_frames")
    if isinstance(explicit_frames, list) and len(explicit_frames) > 0:
        return [int(f) for f in explicit_frames]
    if tier == "critique_stills":
        scene.render.resolution_x = min(640, scene.render.resolution_x)
        scene.render.resolution_y = min(360, scene.render.resolution_y)
        return [int(f) for f in tier_info.get("frames", [scene.frame_start])]
    return list(range(scene.frame_start, scene.frame_end + 1))


def setup_world_and_lights(atmo, has_interior=False):
    scene = bpy.context.scene
    world = bpy.data.worlds.new("SlateWorld")
    scene.world = world
    # Set world.color directly so Workbench (which ignores world shader nodes) displays the atmospheric sky
    hz = hex_to_rgba(atmo["sky_horizon_hex"])
    tp = hex_to_rgba(atmo["sky_top_hex"])
    world.color = (
        0.55 * hz[0] + 0.45 * tp[0],
        0.55 * hz[1] + 0.45 * tp[1],
        0.55 * hz[2] + 0.45 * tp[2],
    )
    world.use_nodes = True
    nt = world.node_tree
    nt.nodes.clear()
    out = nt.nodes.new("ShaderNodeOutputWorld")
    bg = nt.nodes.new("ShaderNodeBackground")
    tex_coord = nt.nodes.new("ShaderNodeTexCoord")
    sep = nt.nodes.new("ShaderNodeSeparateXYZ")
    ramp = nt.nodes.new("ShaderNodeValToRGB")
    ramp.color_ramp.elements[0].position = 0.0
    ramp.color_ramp.elements[0].color = hex_to_rgba(atmo["sky_horizon_hex"])
    ramp.color_ramp.elements[1].position = 0.65
    ramp.color_ramp.elements[1].color = hex_to_rgba(atmo["sky_top_hex"])
    bg.inputs["Strength"].default_value = 0.25 if has_interior else 1.0
    nt.links.new(tex_coord.outputs["Generated"], sep.inputs["Vector"])
    nt.links.new(sep.outputs["Z"], ramp.inputs["Fac"])
    nt.links.new(ramp.outputs["Color"], bg.inputs["Color"])
    nt.links.new(bg.outputs["Background"], out.inputs["Surface"])

    # Soft large-area key light (eliminates harsh razor shadows)
    key_data = bpy.data.lights.new("SlateKeyArea", type="AREA")
    key_data.color = hex_to_rgba(atmo["key_color_hex"])[:3]
    key_data.energy = 65.0 if has_interior else 240.0
    key_data.size = 2.6
    key_obj = bpy.data.objects.new("SlateKeyArea", key_data)
    scene.collection.objects.link(key_obj)
    key_obj.location = Vector((-2.2, -2.4, 2.35)) if has_interior else Vector((-3.5, -4.2, 4.0))
    key_obj.rotation_euler = (Vector((0.0, 0.0, 1.25)) - key_obj.location).to_track_quat("-Z", "Y").to_euler("XYZ")

    # Warm room bounce fill (prevents crushed #000000 shadows under chin/cheeks)
    fill_data = bpy.data.lights.new("SlateBounceFill", type="AREA")
    fill_data.color = (0.95, 0.85, 0.78) if has_interior else (0.72, 0.82, 1.0)
    fill_data.energy = 42.0 if has_interior else 65.0
    fill_data.size = 4.2
    fill_obj = bpy.data.objects.new("SlateBounceFill", fill_data)
    scene.collection.objects.link(fill_obj)
    fill_obj.location = Vector((2.6, -2.6, 1.55))
    fill_obj.rotation_euler = (Vector((0.0, 0.0, 1.2)) - fill_obj.location).to_track_quat("-Z", "Y").to_euler("XYZ")

    # Cool rim / separation light separating dark hair from the back wall
    rim_data = bpy.data.lights.new("SlateRimLight", type="AREA")
    rim_data.color = hex_to_rgba(atmo["rim_color_hex"])[:3]
    rim_data.energy = 68.0 if has_interior else float(atmo["rim_energy"])
    rim_data.size = 2.8
    rim_obj = bpy.data.objects.new("SlateRimLight", rim_data)
    scene.collection.objects.link(rim_obj)
    rim_obj.location = Vector((1.6, 1.55, 2.45)) if has_interior else Vector((2.4, 2.6, 2.6))
    rim_obj.rotation_euler = (Vector((-0.2, 0.0, 1.45)) - rim_obj.location).to_track_quat("-Z", "Y").to_euler("XYZ")


def make_pbr_mat(name, color_hex, roughness=0.55, metallic=0.0, emission_hex=None, emission_strength=0.0, coat=0.0):
    mat = bpy.data.materials.new(name)
    mat.use_nodes = True
    rgba = hex_to_rgba(color_hex)
    try:
        mat.diffuse_color = rgba
    except Exception:
        pass
    nt = mat.node_tree
    bsdf = nt.nodes.get("Principled BSDF")
    if bsdf is not None:
        set_bsdf(bsdf, ("Base Color",), rgba)
        set_bsdf(bsdf, ("Roughness",), float(roughness))
        set_bsdf(bsdf, ("Metallic",), float(metallic))
        if coat > 0.0:
            set_bsdf(bsdf, ("Coat Weight", "Clearcoat"), float(coat))
            set_bsdf(bsdf, ("Coat Roughness", "Clearcoat Roughness"), 0.08)
        if emission_hex and emission_strength > 0.0:
            set_bsdf(bsdf, ("Emission Color", "Emission"), hex_to_rgba(emission_hex))
            set_bsdf(bsdf, ("Emission Strength",), float(emission_strength))
    return mat


def _add_box(name, loc, scale, mat, bevel=0.0):
    bpy.ops.mesh.primitive_cube_add(size=1.0, location=loc)
    obj = bpy.context.active_object
    obj.name = name
    obj.scale = scale
    bpy.ops.object.transform_apply(location=False, rotation=False, scale=True)
    if bevel > 0.0:
        bv = obj.modifiers.new("Bevel", type="BEVEL")
        bv.width = bevel
        bv.segments = 2
    if mat is not None:
        obj.data.materials.append(mat)
    try:
        bpy.ops.object.shade_smooth()
    except Exception:
        pass
    return obj


def apply_interior_set(iset):
    if not iset:
        return
    rw, rd, rh = [float(x) for x in iset.get("room_size", [10.0, 10.0, 3.6])]
    floor_mat = make_pbr_mat("BarFloor", iset.get("floor_color_hex", "#261c17"), roughness=0.42, coat=0.25)
    # Subtle wood-grain roughness variation on floor
    nt = floor_mat.node_tree
    bsdf = nt.nodes.get("Principled BSDF")
    if bsdf is not None:
        tc = nt.nodes.new("ShaderNodeTexCoord")
        noise = nt.nodes.new("ShaderNodeTexNoise")
        noise.inputs["Scale"].default_value = 18.0
        noise.inputs["Detail"].default_value = 5.0
        bump = nt.nodes.new("ShaderNodeBump")
        bump.inputs["Strength"].default_value = 0.08
        nt.links.new(tc.outputs["Object"], noise.inputs["Vector"])
        nt.links.new(noise.outputs["Fac"], bump.inputs["Height"])
        nt.links.new(bump.outputs["Normal"], bsdf.inputs["Normal"])

    wall_mat = make_pbr_mat("BarWall", iset.get("wall_color_hex", "#231e24"), roughness=0.88)
    wood_mat = make_pbr_mat("BarWood", iset.get("wood_color_hex", "#3a251a"), roughness=0.42, coat=0.16)
    brass_mat = make_pbr_mat("BarBrass", "#c89b54", roughness=0.28, metallic=0.88)
    chrome_mat = make_pbr_mat("BarSteel", "#686e78", roughness=0.34, metallic=0.82)
    cushion_mat = make_pbr_mat("StoolLeather", iset.get("accent_color_hex", "#5a222b"), roughness=0.48, coat=0.18)
    lamp_emit = make_pbr_mat("PendantGlow", iset.get("warm_light_hex", "#ffbc70"), roughness=0.2, emission_hex=iset.get("warm_light_hex", "#ffbc70"), emission_strength=9.0)

    bar = iset.get("bar_counter")
    if bar:
        bar_y = float(bar["center_xy"][1])
        wall_back_y = bar_y + 1.55
        room_y_min = -5.2
        room_y_max = wall_back_y + 0.08
        room_cy = 0.5 * (room_y_min + room_y_max)
        room_dy = room_y_max - room_y_min
    else:
        wall_back_y = rd * 0.5
        room_y_min = -rd * 0.5
        room_y_max = rd * 0.5
        room_cy = 0.0
        room_dy = rd

    # Enclosed room shell brought in close behind the bar (eliminates deep black void)
    _add_box("RoomFloor", (0.0, room_cy, -0.05), (rw, room_dy, 0.1), floor_mat)
    _add_box("RoomCeiling", (0.0, room_cy, rh + 0.05), (rw, room_dy, 0.1), wall_mat)
    _add_box("WallBack", (0.0, wall_back_y, rh * 0.5), (rw, 0.15, rh), wall_mat)
    _add_box("WallFront", (0.0, room_y_min, rh * 0.5), (rw, 0.15, rh), wall_mat)
    _add_box("WallLeft", (-rw * 0.5, room_cy, rh * 0.5), (0.15, room_dy, rh), wall_mat)
    _add_box("WallRight", (rw * 0.5, room_cy, rh * 0.5), (0.15, room_dy, rh), wall_mat)

    bar = iset.get("bar_counter")
    if bar:
        cx, cy = float(bar["center_xy"][0]), float(bar["center_xy"][1])
        bl = float(bar["length"])
        bd = float(bar["depth"])
        bh = float(bar["height"])
        # Counter base & overhanging beveled wood bar top
        _add_box("BarBase", (cx, cy, (bh - 0.06) * 0.5), (bl - 0.08, bd - 0.12, bh - 0.06), wall_mat, bevel=0.015)
        _add_box("BarTop", (cx, cy - 0.04, bh - 0.03), (bl, bd + 0.16, 0.06), wood_mat, bevel=0.015)
        # Brass footrest rail
        bpy.ops.mesh.primitive_cylinder_add(vertices=48, radius=0.02, depth=bl - 0.15, location=(cx, cy - bd * 0.5 - 0.10, 0.22), rotation=(0.0, math.pi * 0.5, 0.0))
        rail = bpy.context.active_object
        rail.name = "BarFootRail"
        bpy.ops.object.shade_smooth()
        rail.data.materials.append(brass_mat)
        # Real translucent cocktail glasses on dark coasters
        glass_mat = make_pbr_mat("GlassMat", "#eef8ff", roughness=0.05, coat=1.0)
        try:
            g_bsdf = glass_mat.node_tree.nodes.get("Principled BSDF")
            if g_bsdf is not None:
                set_bsdf(g_bsdf, ("Transmission Weight", "Transmission"), 0.86)
                set_bsdf(g_bsdf, ("IOR",), 1.5)
                set_bsdf(g_bsdf, ("Alpha",), 0.35)
        except Exception:
            pass
        coaster_mat = make_pbr_mat("CoasterMat", "#1b1411", roughness=0.82)
        amber_drink = make_pbr_mat("AmberDrink", "#d97a26", roughness=0.08, emission_hex="#d97a26", emission_strength=0.45)
        ruby_drink = make_pbr_mat("RubyDrink", "#a82d4a", roughness=0.08, emission_hex="#a82d4a", emission_strength=0.35)
        # Move background counter glasses far right so zero white tumblers sit behind the lead's shoulder in MCU
        for gx, gh, gd, dmat in [
            (1.55, 0.11, 0.072, amber_drink),
            (1.78, 0.14, 0.095, ruby_drink),
        ]:
            bpy.ops.mesh.primitive_cylinder_add(vertices=32, radius=0.048, depth=0.006, location=(cx + gx, cy - 0.12, bh + 0.003))
            bpy.context.active_object.data.materials.append(coaster_mat)
            bpy.ops.mesh.primitive_cylinder_add(vertices=32, radius=0.036, depth=gh, location=(cx + gx, cy - 0.12, bh + 0.006 + gh * 0.5))
            g = bpy.context.active_object
            g.name = f"BarGlass_{gx}"
            bpy.ops.object.shade_smooth()
            g.data.materials.append(glass_mat)
            bpy.ops.mesh.primitive_cylinder_add(vertices=32, radius=0.030, depth=gd, location=(cx + gx, cy - 0.12, bh + 0.008 + gd * 0.5))
            d = bpy.context.active_object
            d.name = f"BarDrink_{gx}"
            bpy.ops.object.shade_smooth()
            d.data.materials.append(dmat)

        # Warm pendant lamps hanging above the bar counter (raised cleanly above MCU frame border)
        for px in (-1.3, 0.0, 1.3):
            bpy.ops.mesh.primitive_cylinder_add(vertices=32, radius=0.008, depth=0.86, location=(cx + px, cy, rh - 0.43))
            bpy.context.active_object.data.materials.append(chrome_mat)
            bpy.ops.mesh.primitive_cone_add(vertices=48, radius1=0.16, radius2=0.05, depth=0.16, location=(cx + px, cy, rh - 0.88))
            shade = bpy.context.active_object
            bpy.ops.object.shade_smooth()
            shade.data.materials.append(brass_mat)
            bpy.ops.mesh.primitive_uv_sphere_add(radius=0.055, location=(cx + px, cy, rh - 0.94))
            bulb = bpy.context.active_object
            bpy.ops.object.shade_smooth()
            bulb.data.materials.append(lamp_emit)
            pl = bpy.data.lights.new(f"PendantLight_{px}", type="POINT")
            pl.color = hex_to_rgba(iset.get("warm_light_hex", "#ffbc70"))[:3]
            pl.energy = 52.0
            pl.shadow_soft_size = 0.28
            plo = bpy.data.objects.new(f"PendantLight_{px}", pl)
            bpy.context.scene.collection.objects.link(plo)
            plo.location = (cx + px, cy - 0.15, rh - 1.12)

    # Round high-top cocktail bar table in front of seated characters (natural forward arm rest!)
    bt = iset.get("bar_table")
    if bt:
        tx, ty = float(bt["center_xy"][0]), float(bt["center_xy"][1])
        tr = float(bt.get("radius", 0.34))
        th = float(bt.get("height", 0.94))
        bpy.ops.mesh.primitive_cylinder_add(vertices=48, radius=tr, depth=0.048, location=(tx, ty, th - 0.024))
        ttop = bpy.context.active_object
        ttop.name = "BarTableTop"
        bv = ttop.modifiers.new("Bevel", type="BEVEL")
        bv.width = 0.012
        bv.segments = 2
        bpy.ops.object.shade_smooth()
        ttop.data.materials.append(wood_mat)
        bpy.ops.mesh.primitive_cylinder_add(vertices=48, radius=0.042, depth=th - 0.06, location=(tx, ty, (th - 0.06) * 0.5))
        tcol = bpy.context.active_object
        tcol.name = "BarTableColumn"
        bpy.ops.object.shade_smooth()
        tcol.data.materials.append(brass_mat)
        bpy.ops.mesh.primitive_cylinder_add(vertices=48, radius=0.22, depth=0.028, location=(tx, ty, 0.014))
        tbase = bpy.context.active_object
        tbase.name = "BarTableBase"
        bpy.ops.object.shade_smooth()
        tbase.data.materials.append(chrome_mat)
        # Cocktail glasses on dark coasters placed neatly away from resting palms
        t_coaster = make_pbr_mat("TableCoasterMat", "#1b1411", roughness=0.82)
        t_glass = make_pbr_mat("TableGlassMat", "#b8dcef", roughness=0.06, coat=1.0)
        try:
            t_glass.diffuse_color = (0.72, 0.86, 0.94, 0.28)
        except Exception:
            pass
        t_amber = make_pbr_mat("TableAmberDrink", "#d97a26", roughness=0.08, emission_hex="#d97a26", emission_strength=0.45)
        t_ruby = make_pbr_mat("TableRubyDrink", "#a82d4a", roughness=0.08, emission_hex="#a82d4a", emission_strength=0.35)
        # Cocktail glasses on dark coasters placed symmetrically on tabletop
        for ox, oy, gh, gd, dmat in [(-0.20, -0.14, 0.115, 0.082, t_amber), (0.20, 0.08, 0.132, 0.098, t_ruby)]:
            bpy.ops.mesh.primitive_cylinder_add(vertices=32, radius=0.046, depth=0.006, location=(tx + ox, ty + oy, th + 0.003))
            bpy.context.active_object.data.materials.append(t_coaster)
            bpy.ops.mesh.primitive_cylinder_add(vertices=32, radius=0.032, depth=gd, location=(tx + ox, ty + oy, th + 0.008 + gd * 0.5))
            d = bpy.context.active_object
            d.name = f"TableDrink_{ox}"
            bpy.ops.object.shade_smooth()
            d.data.materials.append(dmat)
            bpy.ops.mesh.primitive_cylinder_add(vertices=32, radius=0.036, depth=0.008, location=(tx + ox, ty + oy, th + 0.006 + gh))
            rim = bpy.context.active_object
            rim.name = f"TableGlassRim_{ox}"
            bpy.ops.object.shade_smooth()
            rim.data.materials.append(t_glass)
            bpy.ops.mesh.primitive_cylinder_add(vertices=12, radius=0.003, depth=gh + 0.055, location=(tx + ox + 0.012, ty + oy, th + 0.01 + (gh + 0.055) * 0.5), rotation=(0.0, math.radians(12.0), 0.0))
            straw = bpy.context.active_object
            straw.name = f"TableStraw_{ox}"
            straw.data.materials.append(brass_mat)

    # Dress BOTH side walls with warm wainscot wood paneling, framed bar art & glowing sconces
    art_mat_a = make_pbr_mat("BarArtA", "#6a3d31", roughness=0.65)
    art_mat_b = make_pbr_mat("BarArtB", "#2c4c57", roughness=0.65)
    sconce_emit = make_pbr_mat("SconceGlow", "#ffbd73", roughness=0.25, emission_hex="#ffbd73", emission_strength=7.5)
    for side_tag, wx, inward in [("Left", -rw * 0.5 + 0.12, 1.0), ("Right", rw * 0.5 - 0.12, -1.0)]:
        _add_box(f"{side_tag}Wainscot", (wx, room_cy, 0.62), (0.06, room_dy - 0.4, 1.24), wood_mat, bevel=0.008)
        _add_box(f"{side_tag}ChairRail", (wx + inward * 0.03, room_cy, 1.25), (0.08, room_dy - 0.4, 0.05), brass_mat)
        for ay, amat in [(-1.8, art_mat_a), (0.4, art_mat_b)]:
            _add_box(f"{side_tag}ArtFrame_{ay}", (wx + inward * 0.03, ay, 1.92), (0.04, 0.92, 0.68), brass_mat, bevel=0.008)
            _add_box(f"{side_tag}ArtCanvas_{ay}", (wx + inward * 0.05, ay, 1.92), (0.02, 0.80, 0.56), amat)
        for sy_l in (-0.8, 1.2):
            bpy.ops.mesh.primitive_uv_sphere_add(radius=0.075, location=(wx + inward * 0.12, sy_l, 1.95))
            sc = bpy.context.active_object
            sc.data.materials.append(sconce_emit)
            sl = bpy.data.lights.new(f"WallSconce_{side_tag}_{sy_l}", type="POINT")
            sl.color = hex_to_rgba("#ffba70")[:3]
            sl.energy = 24.0
            sl.shadow_soft_size = 0.25
            slo = bpy.data.objects.new(f"WallSconce_{side_tag}_{sy_l}", sl)
            bpy.context.scene.collection.objects.link(slo)
            slo.location = (wx + inward * 0.28, sy_l, 1.95)

    # Full-width moody backlit back-bar shelves with varied translucent glass bottles in natural clusters
    if iset.get("has_backbar_shelves"):
        sy = wall_back_y - 0.26
        back_panel_mat = make_pbr_mat("BackBarPanel", "#331e17", roughness=0.76)
        glow_hex = iset.get("shelf_glow_hex") or "#c9742b"
        strip_emit = make_pbr_mat("BackBarStrip", glow_hex, roughness=0.35, emission_hex=glow_hex, emission_strength=0.95)
        _add_box("BackBarWarmPanel", (0.0, wall_back_y - 0.09, 1.65), (8.2, 0.05, 1.95), back_panel_mat)
        default_bottles = ["#b86b24", "#245c3e", "#4d5428", "#6e222b", "#3a4d5c", "#c8b99a"]
        raw_pal = iset.get("bottle_palette") or []
        bottle_colors = [c for c in raw_pal if isinstance(c, str) and c.startswith("#") and len(c) == 7] or default_bottles
        cap_mat = make_pbr_mat("BottleCap", "#cfa966", roughness=0.28, metallic=0.86)
        bottle_mats = []
        for bi_c, bcol in enumerate(bottle_colors):
            bm = make_pbr_mat(f"BottleGlass_{bi_c}", bcol, roughness=0.08, coat=0.9, emission_hex=bcol, emission_strength=0.06)
            bs = bm.node_tree.nodes.get("Principled BSDF")
            if bs is not None:
                set_bsdf(bs, ("Transmission Weight", "Transmission"), 0.65)
                set_bsdf(bs, ("IOR",), 1.52)
            bottle_mats.append(bm)
        # 4 varied silhouettes: (body_r, body_h, shoulder_h, neck_r, neck_h)
        silhouettes = [
            (0.036, 0.21, 0.060, 0.013, 0.075),  # tall slender wine
            (0.044, 0.16, 0.045, 0.015, 0.052),  # broad-shouldered whiskey
            (0.042, 0.18, 0.065, 0.014, 0.060),  # rounded gin
            (0.050, 0.13, 0.050, 0.016, 0.042),  # short wide decanter
        ]
        # Break horizontal shelf-through-eyes tangent: lower middle shelf behind neck/chin & raise top shelf cleanly above hair
        for s_idx, sz in enumerate((1.06, 1.46, 2.02)):
            _add_box(f"BackShelf_{s_idx}", (0.0, sy, sz), (7.6, 0.30, 0.045), wood_mat, bevel=0.008)
            _add_box(f"BackShelfStrip_{s_idx}", (0.0, sy + 0.11, sz + 0.030), (7.4, 0.022, 0.014), strip_emit)
            for b_idx in range(22):
                # Skip ~20% of slots deterministically for natural bartender clustering
                h_seed = (b_idx * 17 + s_idx * 31) % 10
                if h_seed in (2, 7):
                    continue
                jitter = ((h_seed - 4.5) * 0.012)
                bx = -3.45 + b_idx * 0.325 + jitter
                br, bh, sh_h, nr, nh = silhouettes[(b_idx * 3 + s_idx) % len(silhouettes)]
                bmat = bottle_mats[(b_idx + s_idx * 2) % len(bottle_mats)]
                base_z = sz + 0.022
                bpy.ops.mesh.primitive_cylinder_add(radius=br, depth=bh, location=(bx, sy + 0.02 + (h_seed % 3 - 1) * 0.025, base_z + bh * 0.5))
                bpy.context.active_object.data.materials.append(bmat)
                bpy.ops.mesh.primitive_cone_add(radius1=br, radius2=nr, depth=sh_h, location=(bx, sy + 0.02 + (h_seed % 3 - 1) * 0.025, base_z + bh + sh_h * 0.5))
                bpy.context.active_object.data.materials.append(bmat)
                bpy.ops.mesh.primitive_cylinder_add(radius=nr, depth=nh, location=(bx, sy + 0.02 + (h_seed % 3 - 1) * 0.025, base_z + bh + sh_h + nh * 0.5))
                bpy.context.active_object.data.materials.append(bmat)
                bpy.ops.mesh.primitive_cylinder_add(radius=nr + 0.002, depth=0.018, location=(bx, sy + 0.02 + (h_seed % 3 - 1) * 0.025, base_z + bh + sh_h + nh + 0.009))
                bpy.context.active_object.data.materials.append(cap_mat)

    # Parametric barstools matching exact actor seat heights (raised footrest ring z=0.43 meets sneakers)
    for stool in iset.get("stools") or []:
        sx, sy, _ = [float(v) for v in stool["position"]]
        sh = float(stool["seat_height"])
        sr = float(stool.get("radius", 0.22))
        bpy.ops.mesh.primitive_cylinder_add(vertices=48, radius=sr, depth=0.075, location=(sx, sy, sh - 0.0375))
        cush = bpy.context.active_object
        cush.name = f"StoolSeat_{stool['id']}"
        bpy.ops.object.shade_smooth()
        cush.data.materials.append(cushion_mat)
        bpy.ops.mesh.primitive_cylinder_add(vertices=48, radius=0.032, depth=sh - 0.06, location=(sx, sy, (sh - 0.06) * 0.5))
        post = bpy.context.active_object
        bpy.ops.object.shade_smooth()
        post.data.materials.append(chrome_mat)
        bpy.ops.mesh.primitive_cylinder_add(vertices=48, radius=sr * 0.95, depth=0.025, location=(sx, sy, 0.0125))
        base = bpy.context.active_object
        bpy.ops.object.shade_smooth()
        base.data.materials.append(chrome_mat)
        bpy.ops.mesh.primitive_torus_add(major_segments=48, minor_segments=16, major_radius=sr * 0.90, minor_radius=0.014, location=(sx, sy, 0.35))
        ring = bpy.context.active_object
        bpy.ops.object.shade_smooth()
        ring.data.materials.append(brass_mat)

    # Directional soft dance-floor spot rim lights kissing foreground dancers & hero cheek/shoulder
    frame_s = int(bpy.context.scene.frame_start)
    frame_e = int(bpy.context.scene.frame_end)
    if iset.get("has_dance_floor_lights"):
        for name, loc, tgt, col, base_e, ph in [
            ("DanceWashTeal", (-2.6, -3.9, 2.05), (-0.45, -0.15, 1.52), iset.get("cool_light_hex", "#3ecfc0"), 95.0, 0.0),
            ("DanceWashWarm", (2.6, -3.8, 2.05), (-0.15, -0.15, 1.52), iset.get("accent_color_hex", "#c95f9c"), 80.0, 1.7),
        ]:
            ld = bpy.data.lights.new(name, type="SPOT")
            ld.color = hex_to_rgba(col)[:3]
            ld.energy = base_e
            ld.shadow_soft_size = 0.55
            try:
                ld.spot_size = math.radians(78.0)
                ld.spot_blend = 0.95
            except Exception:
                pass
            try:
                ld.specular_factor = 0.0
            except Exception:
                pass
            lo = bpy.data.objects.new(name, ld)
            try:
                lo.visible_glossy = False
            except Exception:
                pass
            bpy.context.scene.collection.objects.link(lo)
            lo.location = Vector(loc)
            base_tgt = Vector(tgt)
            for f in range(frame_s, frame_e + 1, 6):
                t = f / max(1, bpy.context.scene.render.fps)
                ld.energy = base_e * (0.65 + 0.45 * math.sin(t * 3.4 + ph))
                ld.keyframe_insert(data_path="energy", frame=f)
                aim = Vector((
                    base_tgt.x + 0.85 * math.sin(t * 1.4 + ph),
                    base_tgt.y,
                    base_tgt.z + 0.22 * math.sin(t * 1.4 + ph + 0.9),
                ))
                lo.rotation_euler = (aim - lo.location).to_track_quat("-Z", "Y").to_euler("XYZ")
                lo.keyframe_insert(data_path="rotation_euler", frame=f)


def import_glb(path):
    before = set(bpy.data.objects)
    bpy.ops.import_scene.gltf(filepath=str(path))
    after = set(bpy.data.objects)
    return list(after - before)


def apply_terrain_and_water(manifest):
    tpath = manifest.get("terrain_glb")
    if tpath and os.path.isfile(tpath):
        objs = import_glb(tpath)
        for o in objs:
            if o.type == "MESH":
                if "Scatter" in o.name:
                    # Preserve procedural rock scatter material, flat shading for crisp facets, & sync diffuse_color for Workbench
                    try:
                        if o.data.polygons:
                            o.data.polygons.foreach_set("use_smooth", [False] * len(o.data.polygons))
                            o.data.update()
                    except Exception:
                        pass
                    for mat in o.data.materials:
                        if mat and mat.use_nodes:
                            bsdf = mat.node_tree.nodes.get("Principled BSDF")
                            if bsdf is not None:
                                bc = bsdf.inputs.get("Base Color")
                                if bc is not None and not bc.is_linked:
                                    try:
                                        mat.diffuse_color = tuple(bc.default_value)
                                    except Exception:
                                        pass
                    continue
                mat = bpy.data.materials.new("SlateTerrainMat")
                mat.use_nodes = True
                try:
                    mat.diffuse_color = (0.36, 0.32, 0.28, 1.0)
                except Exception:
                    pass
                nt = mat.node_tree
                bsdf = nt.nodes.get("Principled BSDF")
                if bsdf is not None:
                    set_bsdf(bsdf, ("Roughness",), 0.92)
                    set_bsdf(bsdf, ("Metallic",), 0.0)
                    albedo_path = manifest.get("terrain_albedo_png")
                    if albedo_path and os.path.isfile(albedo_path):
                        tex = nt.nodes.new("ShaderNodeTexImage")
                        tex.image = bpy.data.images.load(albedo_path)
                        nt.links.new(tex.outputs["Color"], bsdf.inputs["Base Color"])
                    else:
                        ca = nt.nodes.new("ShaderNodeVertexColor")
                        if o.data.color_attributes:
                            ca.layer_name = o.data.color_attributes[0].name
                        nt.links.new(ca.outputs["Color"], bsdf.inputs["Base Color"])
                o.data.materials.clear()
                o.data.materials.append(mat)

    wl = manifest.get("water_level")
    if wl is not None:
        bpy.ops.mesh.primitive_plane_add(size=160.0, location=(0.0, 0.0, float(wl)))
        water = bpy.context.active_object
        water.name = "SlateWater"
        wmat = bpy.data.materials.new("SlateWaterMat")
        wmat.use_nodes = True
        try:
            wmat.diffuse_color = (0.06, 0.18, 0.30, 1.0)
        except Exception:
            pass
        bsdf = wmat.node_tree.nodes.get("Principled BSDF")
        if bsdf is not None:
            set_bsdf(bsdf, ("Base Color",), (0.04, 0.14, 0.24, 1.0))
            set_bsdf(bsdf, ("Roughness",), 0.06)
            set_bsdf(bsdf, ("Metallic",), 0.1)
            set_bsdf(bsdf, ("Coat Weight", "Clearcoat"), 0.8)
        water.data.materials.append(wmat)


def apply_fabric_material(obj, gmeta):
    pbr = gmeta.get("pbr") or {}
    mat = bpy.data.materials.new(f"Fabric_{gmeta.get('fabric_id', 'cloth')}")
    mat.use_nodes = True
    nt = mat.node_tree
    bsdf = nt.nodes.get("Principled BSDF")
    if bsdf is None:
        return
    rgba = hex_to_rgba(gmeta.get("color_hex", "#d0cbc4"))
    try:
        mat.diffuse_color = rgba
    except Exception:
        pass
    set_bsdf(bsdf, ("Base Color",), rgba)
    set_bsdf(bsdf, ("Roughness",), float(pbr.get("roughness", 0.85)))
    set_bsdf(bsdf, ("Metallic",), float(pbr.get("metalness", 0.0)))
    if "sheen" in pbr:
        set_bsdf(bsdf, ("Sheen Weight", "Sheen"), float(pbr["sheen"]))
    if "sheenRoughness" in pbr:
        set_bsdf(bsdf, ("Sheen Roughness",), float(pbr["sheenRoughness"]))
    if "sheenColor" in pbr:
        set_bsdf(bsdf, ("Sheen Tint",), hex_to_rgba(pbr["sheenColor"]))
    if "clearcoat" in pbr:
        set_bsdf(bsdf, ("Coat Weight", "Clearcoat"), float(pbr["clearcoat"]))
    if "clearcoatRoughness" in pbr:
        set_bsdf(bsdf, ("Coat Roughness", "Clearcoat Roughness"), float(pbr["clearcoatRoughness"]))
    if pbr.get("transparent") and "opacity" in pbr:
        set_bsdf(bsdf, ("Alpha",), float(pbr["opacity"]))
        try:
            mat.blend_method = "BLEND"
        except Exception:
            pass
    # Subtle procedural weave bump so silk, tweed, denim, velvet catch light differently
    tex_coord = nt.nodes.new("ShaderNodeTexCoord")
    noise = nt.nodes.new("ShaderNodeTexNoise")
    noise.inputs["Scale"].default_value = 95.0
    noise.inputs["Detail"].default_value = 4.0
    bump = nt.nodes.new("ShaderNodeBump")
    bump.inputs["Strength"].default_value = 0.06 if float(pbr.get("roughness", 0.8)) > 0.5 else 0.02
    nt.links.new(tex_coord.outputs["Object"], noise.inputs["Vector"])
    nt.links.new(noise.outputs["Fac"], bump.inputs["Height"])
    nt.links.new(bump.outputs["Normal"], bsdf.inputs["Normal"])

    obj.data.materials.clear()
    obj.data.materials.append(mat)


def apply_cloth_modifier(obj, gmeta, body_obj, frame_start, frame_end):
    if body_obj is not None and not any(m.type == "COLLISION" for m in body_obj.modifiers):
        body_obj.modifiers.new("SlateBodyCollision", type="COLLISION")
    phys = gmeta.get("physics") or {}
    pin_weights = gmeta.get("pin_weights")
    vg_name = None
    if isinstance(pin_weights, list) and len(pin_weights) == len(obj.data.vertices):
        vg = obj.vertex_groups.new(name="slate_pin")
        for vi, pw in enumerate(pin_weights):
            if pw > 0.001:
                vg.add([vi], float(pw), "REPLACE")
        vg_name = vg.name
    mod = obj.modifiers.new("SlateCloth", type="CLOTH")
    st = mod.settings
    st.mass = max(0.15, float(phys.get("weight", 0.85)) * 0.35)
    stretch_c = float(phys.get("stretchCompliance", 0.0001))
    bend_c = float(phys.get("bendCompliance", 0.04))
    st.tension_stiffness = max(2.0, min(80.0, 15.0 / max(0.05, stretch_c * 5000.0 + 0.2)))
    st.compression_stiffness = st.tension_stiffness * 0.8
    st.shear_stiffness = max(1.0, min(40.0, st.tension_stiffness * 0.45))
    st.bending_stiffness = max(0.05, min(25.0, 0.5 / max(0.01, bend_c * 12.0 + 0.02)))
    st.air_damping = max(0.5, min(5.0, float(phys.get("drag", 0.04)) * 28.0))
    if vg_name:
        st.vertex_group_mass = vg_name
    mod.collision_settings.use_collision = True
    mod.collision_settings.distance_min = max(0.008, float(phys.get("thickness", 0.01)))
    mod.point_cache.frame_start = frame_start
    mod.point_cache.frame_end = frame_end


def build_hair_curves(armature, meta):
    guides = meta.get("hair_guides") or []
    hcfg = meta.get("hair_config") or {}
    if not guides or armature is None:
        return None
    head_pb = armature.pose.bones.get("head")
    if head_pb is None:
        return None

    head_entry = next((b for b in (meta.get("smpl_rest_pose") or []) if b.get("name") == "head"), None)
    if head_entry and head_entry.get("rest_position"):
        hp = head_entry["rest_position"]
        head_rest = Vector((float(hp[0]), -float(hp[2]), float(hp[1])))
    else:
        head_rest = armature.matrix_world @ head_pb.head
    hscale = float(meta.get("head_scale", 1.0))

    curve_data = bpy.data.curves.new("SlateHairCurves", type="CURVE")
    curve_data.dimensions = "3D"
    curve_data.bevel_depth = 0.032
    curve_data.bevel_resolution = 3
    curve_data.resolution_u = 6
    for g in guides[:360]:
        pts = g.get("pts") or []
        if len(pts) < 2:
            continue
        spline = curve_data.splines.new("NURBS")
        spline.points.add(len(pts) - 1)
        spline.use_endpoint_u = True
        spline.order_u = min(4, len(pts))
        for i, p in enumerate(pts):
            # Head-local Y-up -> Blender Z-up scaled by character head_scale
            spline.points[i].co = (
                float(p[0]) * hscale,
                -float(p[2]) * hscale,
                float(p[1]) * hscale,
                1.0,
            )
            t = i / max(1, len(pts) - 1)
            rw = float(g.get("root_width", 0.024))
            tw = float(g.get("tip_width", 0.005))
            spline.points[i].radius = max(0.42, (rw + (tw - rw) * t) / 0.024)

    hair_obj = bpy.data.objects.new("SlateHairCurves", curve_data)
    bpy.context.scene.collection.objects.link(hair_obj)
    hair_obj.parent = armature
    hair_obj.parent_type = "BONE"
    hair_obj.parent_bone = "head"
    # Position cleanly at head bone rest origin (Blender BONE parenting anchors at bone tail)
    hair_obj.matrix_parent_inverse = (
        head_pb.matrix @ Matrix.Translation((0.0, head_pb.length, 0.0))
    ).inverted() @ Matrix.Translation(head_rest)

    hair_rgba = hex_to_rgba(hcfg.get("color_hex", meta.get("hair_hex", "#502d26")))
    hmat = bpy.data.materials.new("SlateHairBSDF")
    hmat.use_nodes = True
    try:
        hmat.diffuse_color = hair_rgba
    except Exception:
        pass
    nt = hmat.node_tree
    nt.nodes.clear()
    out = nt.nodes.new("ShaderNodeOutputMaterial")
    try:
        bsdf = nt.nodes.new("ShaderNodeBsdfHairPrincipled")
        bsdf.parametrization = "DIRECT_COLORING" if hasattr(bsdf, "parametrization") else "COLOR"
        set_bsdf(bsdf, ("Color",), hair_rgba)
        set_bsdf(bsdf, ("Roughness",), max(0.18, min(0.85, 0.58 - 0.25 * float(hcfg.get("shine", 0.5)))))
        set_bsdf(bsdf, ("Radial Roughness",), 0.35)
        nt.links.new(bsdf.outputs["BSDF"], out.inputs["Surface"])
    except Exception:
        bsdf = nt.nodes.new("ShaderNodeBsdfPrincipled")
        set_bsdf(bsdf, ("Base Color",), hair_rgba)
        set_bsdf(bsdf, ("Roughness",), 0.55)
        nt.links.new(bsdf.outputs["BSDF"], out.inputs["Surface"])
    hair_obj.data.materials.append(hmat)
    return hair_obj


def apply_skin_sss_to_bsdf(bsdf):
    set_bsdf(bsdf, ("Roughness",), 0.62)
    set_bsdf(bsdf, ("Subsurface Weight", "Subsurface"), 0.28)
    set_bsdf(bsdf, ("Subsurface Scale",), 0.015)
    set_bsdf(bsdf, ("Subsurface Radius",), (1.0, 0.35, 0.20))


def load_image_material(obj, img_path, roughness=0.72, flip_v=False, kind="default"):
    if not img_path or not os.path.isfile(img_path):
        return
    mat = bpy.data.materials.new(f"Tex_{obj.name}")
    mat.use_nodes = True
    nt = mat.node_tree
    bsdf = nt.nodes.get("Principled BSDF")
    if bsdf is None:
        return
    tex = nt.nodes.new("ShaderNodeTexImage")
    tex.image = bpy.data.images.load(img_path)
    # Flip UVs directly on the mesh so Workbench, EEVEE, and Cycles ALL match
    # (Workbench ignores ShaderNodeMapping nodes).
    if flip_v and obj.type == "MESH" and obj.data.uv_layers.active is not None:
        for loop in obj.data.uv_layers.active.data:
            loop.uv.y = 1.0 - loop.uv.y
    nt.links.new(tex.outputs["Color"], bsdf.inputs["Base Color"])
    if kind == "skin":
        apply_skin_sss_to_bsdf(bsdf)
    elif kind == "eye":
        set_bsdf(bsdf, ("Roughness",), 0.06)
        set_bsdf(bsdf, ("Coat Weight", "Clearcoat"), 1.0)
        set_bsdf(bsdf, ("Coat Roughness", "Clearcoat Roughness"), 0.02)
        set_bsdf(bsdf, ("IOR",), 1.38)
    else:
        set_bsdf(bsdf, ("Roughness",), roughness)
    obj.data.materials.clear()
    obj.data.materials.append(mat)


def add_corrective_smooth(obj):
    if obj is None or obj.type != "MESH":
        return
    try:
        mod = obj.modifiers.new("SlateCorrectiveSmooth", type="CORRECTIVE_SMOOTH")
        mod.factor = 0.55
        mod.iterations = 6
        mod.smooth_type = "LENGTH_WEIGHTED"
    except Exception:
        pass


def weld_garment_rest_seams(obj):
    if obj is None or obj.type != "MESH" or not obj.data.vertices:
        return
    try:
        # Weld wrapped u=0/u=1 seam edges directly on rest-pose mesh data BEFORE any modifiers
        # so CORRECTIVE_SMOOTH matches 1:1 and live skinning creases can NEVER weld non-manifold edges!
        bm = bmesh.new()
        bm.from_mesh(obj.data)
        bmesh.ops.remove_doubles(bm, verts=bm.verts, dist=0.001)
        bm.to_mesh(obj.data)
        bm.free()
        obj.data.update()
    except Exception:
        pass


def add_garment_solidify(obj):
    if obj is None or obj.type != "MESH":
        return
    try:
        sol = obj.modifiers.new("SlateFabricThickness", type="SOLIDIFY")
        sol.thickness = 0.012
        sol.offset = 1.0
        sol.use_rim = True
    except Exception:
        pass


def mask_covered_body_regions(body_obj, garment_objs, meta):
    if body_obj is None or not garment_objs:
        return
    bodice_zs, trouser_zs = [], []
    for go in garment_objs:
        if go is None or go.type != "MESH" or not go.data.vertices:
            continue
        nl = go.name.lower()
        zs = [v.co.z for v in go.data.vertices]
        if "bodice" in nl or "shirt" in nl or "sweater" in nl or "tank" in nl or "jacket" in nl:
            bodice_zs.extend(zs)
        elif "trouser" in nl or "pants" in nl:
            trouser_zs.extend(zs)
    has_top = bool(bodice_zs)
    has_bottom = bool(trouser_zs)
    if not (has_top or has_bottom):
        return
    bodice_zmin, bodice_zmax = (min(bodice_zs), max(bodice_zs)) if has_top else (0.0, 0.0)
    trouser_zmin, trouser_zmax = (min(trouser_zs), max(trouser_zs)) if has_bottom else (0.0, 0.0)

    vg_map = {g.name: g.index for g in body_obj.vertex_groups}
    def _wsum(v, names):
        total = 0.0
        idxs = {vg_map[n] for n in names if n in vg_map}
        for gr in v.groups:
            if gr.group in idxs:
                total += gr.weight
        return total

    vg = body_obj.vertex_groups.new(name="slate_keep_visible")
    kept = 0
    for v in body_obj.data.vertices:
        z = v.co.z
        neck_w = _wsum(v, ("neck",))
        collar_w = _wsum(v, ("left_collar", "right_collar"))
        shoulder_w = _wsum(v, ("left_shoulder", "right_shoulder"))
        elbow_w = _wsum(v, ("left_elbow", "right_elbow"))
        # NEVER mask neck, collar, shoulders, or elbows — keeps arms 100% solid & connected!
        if (
            neck_w > 0.15
            or collar_w > 0.12
            or shoulder_w > 0.12
            or elbow_w > 0.12
            or (has_top and z >= bodice_zmax - 0.07)
        ):
            vg.add([v.index], 1.0, "REPLACE")
            kept += 1
            continue
        torso_w = _wsum(v, ("spine1", "spine2", "spine3", "pelvis"))
        leg_w = _wsum(v, ("left_hip", "right_hip", "left_knee", "right_knee", "left_ankle", "right_ankle"))
        pelvis_w = _wsum(v, ("pelvis",))

        in_top = (
            has_top
            and (bodice_zmin + 0.05 <= z <= bodice_zmax - 0.07)
            and (torso_w > 0.55)
            and (shoulder_w + elbow_w < 0.12)
        )
        # NEVER mask pelvis/crotch junction so seated trousers never show a dark triangular groin tear!
        in_bottom = (
            has_bottom
            and (trouser_zmin + 0.06 <= z <= trouser_zmax - 0.14)
            and (pelvis_w < 0.10)
            and (leg_w > 0.65)
        )
        if not (in_top or in_bottom):
            vg.add([v.index], 1.0, "REPLACE")
            kept += 1
    if kept > 0 and kept < len(body_obj.data.vertices):
        # Shrink inner pelvis/thigh vertices slightly behind trousers (zero groin hole AND zero tan skin poke-through!)
        shrink_vg = body_obj.vertex_groups.new(name="slate_under_garment_shrink")
        shrunk = 0
        for v in body_obj.data.vertices:
            z = v.co.z
            pelvis_w = _wsum(v, ("pelvis",))
            hip_w = _wsum(v, ("left_hip", "right_hip"))
            if has_bottom and (trouser_zmin + 0.05 <= z <= trouser_zmax + 0.06) and (pelvis_w + hip_w > 0.25):
                shrink_vg.add([v.index], 1.0, "REPLACE")
                shrunk += 1
        if shrunk > 0:
            disp = body_obj.modifiers.new("SlatePelvisShrink", type="DISPLACE")
            disp.vertex_group = shrink_vg.name
            disp.strength = -0.048
            disp.mid_level = 0.0
        mod = body_obj.modifiers.new("SlateUnderGarmentMask", type="MASK")
        mod.vertex_group = vg.name
        mod.invert_vertex_group = False


def apply_actor_animation(actor, armature, portrait_obj, meta, frame_start):
    mscale = float(meta.get("meter_scale", 1.0))
    if armature is not None and abs(mscale - 1.0) > 1e-4:
        armature.scale = Vector((mscale, mscale, mscale))
    yaw_deg = float(actor.get("yaw_deg", 0.0))
    if armature is not None and abs(yaw_deg) > 1e-3:
        armature.rotation_mode = "XYZ"
        armature.rotation_euler = Euler((0.0, 0.0, math.radians(yaw_deg)), "XYZ")
    motion = actor.get("body_motion")
    if motion and armature is not None:
        jnames = motion.get("joint_names") or []
        roots = motion.get("root_translations") or []
        quats = motion.get("joint_quats_wxyz") or []
        n = min(len(roots), len(quats))
        pelvis_entry = next((b for b in (meta.get("smpl_rest_pose") or []) if b.get("name") == "pelvis"), None)
        if pelvis_entry and pelvis_entry.get("rest_position"):
            rp = pelvis_entry["rest_position"]
            rest_pelvis = Vector((float(rp[0]) * mscale, -float(rp[2]) * mscale, float(rp[1]) * mscale))
        else:
            rest_pelvis = Vector((0.0, 0.0, float(meta.get("hip_height", 1.33)) * mscale))
        fps = max(1, bpy.context.scene.render.fps)
        phase = (sum(ord(c) for c in actor.get("actor_id", "a")) % 13) * 0.48
        facial_seq = actor.get("facial_frames") or []
        eye_yaw_seq = [0.5 * (float(ff["eye_left_euler_rad"][1]) + float(ff["eye_right_euler_rad"][1])) for ff in facial_seq]
        eye_pitch_seq = [0.5 * (float(ff["eye_left_euler_rad"][0]) + float(ff["eye_right_euler_rad"][0])) for ff in facial_seq]
        smile_seq = [float((ff.get("shape_keys") or {}).get("mouthSmileLeft", 0.0)) for ff in facial_seq]
        base_eye_yaw = eye_yaw_seq[0] if eye_yaw_seq else 0.0
        for f_off in range(n):
            frame = frame_start + f_off
            t = f_off / fps
            # Delayed eye-led head/neck follow-through (3 frames behind ballistic saccade!)
            lag_i = max(0, min(len(eye_yaw_seq) - 1, f_off - 3)) if eye_yaw_seq else 0
            dyaw = (eye_yaw_seq[lag_i] - base_eye_yaw) if eye_yaw_seq else 0.0
            dpitch = eye_pitch_seq[lag_i] if eye_pitch_seq else 0.0
            sm = smile_seq[min(f_off, len(smile_seq) - 1)] if smile_seq else 0.0
            breath = math.sin(t * 1.63 + phase)

            armature.location = Vector(roots[f_off]) - rest_pelvis
            armature.keyframe_insert(data_path="location", frame=frame)
            frame_q = quats[f_off]
            for ji, jname in enumerate(jnames):
                if ji >= len(frame_q):
                    break
                pb = armature.pose.bones.get(jname)
                if pb is None:
                    continue
                pb.rotation_mode = "QUATERNION"
                r_rest = pb.bone.matrix_local.to_quaternion()
                q_local = r_rest.inverted() @ Quaternion(frame_q[ji]) @ r_rest
                # Natural 0.26 Hz breathing & subtle delayed eye-led head/neck follow-through (genre-neutral)
                if jname == "spine2":
                    q_local = q_local @ Euler((math.radians(2.2) * breath, 0.0, 0.0), "XYZ").to_quaternion()
                elif jname == "spine3":
                    q_local = q_local @ Euler((math.radians(-1.1) * breath, math.radians(1.0) * math.sin(t * 0.85 + phase), math.radians(0.8) * math.cos(t * 1.05 + phase)), "XYZ").to_quaternion()
                elif jname == "left_collar":
                    q_local = q_local @ Euler((0.0, 0.0, math.radians(1.2) * breath), "XYZ").to_quaternion()
                elif jname == "right_collar":
                    q_local = q_local @ Euler((0.0, 0.0, math.radians(-1.2) * breath), "XYZ").to_quaternion()
                elif jname == "neck":
                    q_local = q_local @ Euler((math.radians(0.8) * breath + max(-0.12, min(0.12, dpitch * 0.10)), max(-0.10, min(0.10, dyaw * 0.12)), 0.0), "XYZ").to_quaternion()
                elif jname == "head":
                    q_local = q_local @ Euler((math.radians(0.8) * math.sin(t * 1.35 + phase) + max(-0.14, min(0.14, dpitch * 0.18)) + math.radians(1.2) * sm, max(-0.14, min(0.14, dyaw * 0.24)), 0.0), "XYZ").to_quaternion()
                pb.rotation_quaternion = q_local
                pb.keyframe_insert(data_path="rotation_quaternion", frame=frame)

    facial = actor.get("facial_frames") or []
    if facial:
        jaw_pb = armature.pose.bones.get("jaw") if armature else None
        eye_l_pb = armature.pose.bones.get("eye_left") if armature else None
        eye_r_pb = armature.pose.bones.get("eye_right") if armature else None
        head_pb = armature.pose.bones.get("head") if armature else None
        base_head_scale = head_pb.scale.copy() if head_pb is not None else Vector((1.0, 1.0, 1.0))
        skeys = portrait_obj.data.shape_keys.key_blocks if (portrait_obj and portrait_obj.data.shape_keys) else None

        for ff in facial:
            frame = int(ff["frame"])
            if skeys is not None:
                weights = ff.get("shape_keys") or {}
                for kb in skeys:
                    if kb.name == "Basis":
                        continue
                    kb.value = float(weights.get(kb.name, 0.0))
                    kb.keyframe_insert(data_path="value", frame=frame)
            if jaw_pb is not None:
                jaw_pb.rotation_mode = "XYZ"
                jr = ff.get("jaw_rotation_euler_rad") or [0.0, 0.0, 0.0]
                jaw_pb.rotation_euler = Euler((jr[0], jr[1], jr[2]), "XYZ")
                jaw_pb.keyframe_insert(data_path="rotation_euler", frame=frame)
            if eye_l_pb is not None:
                eye_l_pb.rotation_mode = "YXZ"
                er = ff.get("eye_left_euler_rad") or [0.0, 0.0, 0.0]
                eye_l_pb.rotation_euler = Euler((er[0], er[1], er[2]), "YXZ")
                eye_l_pb.keyframe_insert(data_path="rotation_euler", frame=frame)
            if eye_r_pb is not None:
                eye_r_pb.rotation_mode = "YXZ"
                er = ff.get("eye_right_euler_rad") or [0.0, 0.0, 0.0]
                eye_r_pb.rotation_euler = Euler((er[0], er[1], er[2]), "YXZ")
                eye_r_pb.keyframe_insert(data_path="rotation_euler", frame=frame)
            if head_pb is not None:
                hs = ff.get("head_scale") or [1.0, 1.0, 1.0]
                # Multiply against imported rest head_scale (never overwrite it, or Hair cap inflates over Hair curves!)
                head_pb.scale = Vector((
                    base_head_scale.x * hs[0],
                    base_head_scale.y * hs[1],
                    base_head_scale.z * hs[2],
                ))
                head_pb.keyframe_insert(data_path="scale", frame=frame)


def solve_2bone_arm_ik(arm, side, target_world, pole_world, influence=1.0):
    sh = arm.pose.bones.get(f"{side}_shoulder")
    el = arm.pose.bones.get(f"{side}_elbow")
    wr = arm.pose.bones.get(f"{side}_wrist")
    if sh is None or el is None or wr is None:
        return
    sh.rotation_mode = "QUATERNION"
    el.rotation_mode = "QUATERNION"
    mw = arm.matrix_world
    S = mw @ sh.head
    E0 = mw @ el.head
    W0 = mw @ wr.head
    L1 = (E0 - S).length
    L2 = (W0 - E0).length
    if L1 < 1e-4 or L2 < 1e-4:
        return
    T = Vector(target_world)
    to_T = T - S
    dist = max(abs(L1 - L2) + 1e-4, min(to_T.length, (L1 + L2) * 0.995))
    dir_T = to_T.normalized()
    cos_a = max(-1.0, min(1.0, (L1 * L1 + dist * dist - L2 * L2) / (2.0 * L1 * dist)))
    sin_a = math.sqrt(max(0.0, 1.0 - cos_a * cos_a))
    pole_v = Vector(pole_world) - S
    perp = pole_v - dir_T * pole_v.dot(dir_T)
    if perp.length < 1e-4:
        perp = Vector((0.0, 0.0, -1.0)) - dir_T * (-dir_T.z)
    perp.normalize()
    E_des = S + dir_T * (L1 * cos_a) + perp * (L1 * sin_a)
    W_des = S + dir_T * dist

    def _apply_world_delta(pb, v_from, v_to, w):
        if v_from.length < 1e-5 or v_to.length < 1e-5:
            return
        q_w = v_from.normalized().rotation_difference(v_to.normalized())
        m_pb = (arm.matrix_world @ pb.matrix).to_3x3().normalized()
        q_pb = m_pb.to_quaternion()
        q_loc_delta = q_pb.inverted() @ q_w @ q_pb
        q_new = pb.rotation_quaternion @ q_loc_delta
        pb.rotation_quaternion = pb.rotation_quaternion.slerp(q_new, w)

    _apply_world_delta(sh, E0 - S, E_des - S, influence)
    bpy.context.view_layer.update()
    E1 = mw @ el.head
    W1 = mw @ wr.head
    _apply_world_delta(el, W1 - E1, W_des - E1, influence)
    bpy.context.view_layer.update()


def apply_prop_interactions(interactions, actor_armatures, prop_roots):
    scene = bpy.context.scene
    # Deduplicate per (actor_id, hand) so reach+rest never stack competing IK passes
    merged = {}
    for inter in interactions:
        hand_side = inter.get("hand", "right")
        key = (inter["actor_id"], hand_side)
        if key not in merged:
            merged[key] = dict(inter)
        else:
            prev = merged[key]
            prev["reach_frame"] = min(int(prev["reach_frame"]), int(inter["reach_frame"]))
            prev["release_frame"] = max(int(prev["release_frame"]), int(inter["release_frame"]))
            if inter.get("world_target") is not None:
                prev["world_target"] = inter["world_target"]
            if int(inter["grasp_frame"]) >= int(prev["grasp_frame"]):
                prev["grasp_frame"] = inter["grasp_frame"]

    for inter in merged.values():
        arm = actor_armatures.get(inter["actor_id"])
        prop = prop_roots.get(inter["prop_id"])
        world_tgt = inter.get("world_target")
        if arm is None or (prop is None and world_tgt is None):
            continue
        hand_side = inter.get("hand", "right")
        sh_pb = arm.pose.bones.get(f"{hand_side}_shoulder")
        el_pb = arm.pose.bones.get(f"{hand_side}_elbow")
        wr_pb = arm.pose.bones.get(f"{hand_side}_wrist")
        if sh_pb is None or el_pb is None or wr_pb is None:
            continue
        reach_f = int(inter["reach_frame"])
        grasp_f = int(inter["grasp_frame"])
        release_f = int(inter["release_frame"])
        offset = Vector(inter.get("attach_offset") or [0.0, 0.0, 0.0])
        is_surface = inter.get("interaction_kind", "surface_contact") == "surface_contact"
        target_pos = Vector(world_tgt) if world_tgt is not None else (prop.location + offset)
        side_sign = 1.0 if hand_side == "left" else -1.0

        # Keyframe EVERY single frame (step=1) so IK never alternates against raw HY-Motion frames (prevents 12Hz strobing!)
        sample_frames = list(range(reach_f, release_f + 1))
        for f in sample_frames:
            scene.frame_set(f)
            bpy.context.view_layer.update()
            S = arm.matrix_world @ sh_pb.head
            # Anatomically natural pole vector based on whether target is in FRONT of shoulder (bar table) or behind (counter)
            if target_pos.y < S.y:
                pole_pos = S + Vector((side_sign * 0.32, 0.24, -0.52))
            else:
                pole_pos = target_pos + Vector((side_sign * 0.28, -0.14, -0.32))
            if is_surface:
                infl = 0.95
            elif f < grasp_f:
                span = max(1, grasp_f - reach_f)
                infl = 0.92 * max(0.0, min(1.0, (f - reach_f) / span))
            else:
                infl = 0.92
            solve_2bone_arm_ik(arm, hand_side, target_pos, pole_pos, infl)
            sh_pb.keyframe_insert(data_path="rotation_quaternion", frame=f)
            el_pb.keyframe_insert(data_path="rotation_quaternion", frame=f)
            if is_surface:
                # Gently flatten wrist palm-down on tabletop surface
                wr_pb.rotation_mode = "QUATERNION"
                wr_pb.rotation_quaternion = wr_pb.rotation_quaternion.slerp(
                    Euler((math.radians(-42.0), 0.0, 0.0), "XYZ").to_quaternion(), 0.65
                )
                wr_pb.keyframe_insert(data_path="rotation_quaternion", frame=f)

        # Only attach CHILD_OF for small carryable props — never static furniture!
        if prop is not None and not is_surface:
            wrist_name = f"{hand_side}_wrist"
            ch = prop.constraints.new("CHILD_OF")
            ch.target = arm
            ch.subtarget = wrist_name
            for frame, val in [(max(0, grasp_f - 1), 0.0), (grasp_f, 1.0), (release_f, 1.0), (release_f + 1, 0.0)]:
                ch.influence = val
                ch.keyframe_insert(data_path="influence", frame=frame)


def spawn_crowd_dancers(iset, frame_start, frame_end):
    if not iset:
        return
    fps = max(1, bpy.context.scene.render.fps)
    for dancer in iset.get("crowd_dancers") or []:
        dx, dy = float(dancer["position"][0]), float(dancer["position"][1])
        ph = float(dancer.get("phase", 0.0))
        glb_path = dancer.get("glb_path")
        meta_path = dancer.get("meta_json_path")
        tint_hex = dancer.get("color_hex", "#1d1a26")
        if glb_path and os.path.isfile(glb_path):
            meta = {}
            if meta_path and os.path.isfile(meta_path):
                with open(meta_path, "r", encoding="utf-8") as mf:
                    meta = json.load(mf)
            mscale = float(meta.get("meter_scale", 0.43))
            objs = import_glb(glb_path)
            for o in objs:
                if o.type == "MESH" and o.name.startswith("Icosphere") and o.parent is None:
                    o.hide_render = True
                    o.hide_viewport = True
            armature = next((o for o in objs if o.type == "ARMATURE"), None)
            body_obj = next((o for o in objs if o.type == "MESH" and "UnifiedBody" in o.name), None)
            gmeta_list = meta.get("garment_meta") or []
            gmeta_by_name = {gm["mesh_name"]: gm for gm in gmeta_list}
            garment_objs = []
            dark_mat = make_pbr_mat(f"CrowdClub_{dancer['id']}", tint_hex, roughness=0.96)
            bs_dm = dark_mat.node_tree.nodes.get("Principled BSDF")
            if bs_dm is not None:
                set_bsdf(bs_dm, ("Specular IOR Level", "Specular"), 0.0)
            dark_skin_mat = make_pbr_mat(f"CrowdSkin_{dancer['id']}", "#281e20", roughness=0.96)
            bs_ds = dark_skin_mat.node_tree.nodes.get("Principled BSDF")
            if bs_ds is not None:
                set_bsdf(bs_ds, ("Specular IOR Level", "Specular"), 0.0)
            for o in objs:
                if o.type != "MESH":
                    continue
                base = strip_blender_suffix(o.name)
                if "Portrait" in base or base.startswith(("Eye", "Ear", "UnifiedBody", "Palm", "Thumb", "Index", "Middle", "Ring", "Pinky")):
                    o.data.materials.clear()
                    o.data.materials.append(dark_skin_mat)
                else:
                    # Tint every garment/shoe matte dark; hide sparse raw Hair wires on close foreground silhouettes
                    o.data.materials.clear()
                    o.data.materials.append(dark_mat)
                    if base == "Hair":
                        o.hide_render = True
                        o.hide_viewport = True
                if base in gmeta_by_name:
                    garment_objs.append(o)
            if body_obj is not None:
                mask_covered_body_regions(body_obj, garment_objs, meta)
            if armature is not None:
                head_pb_d = armature.pose.bones.get("head")
                if head_pb_d is not None:
                    # Smooth clean sculpted silhouette hair dome (zero spiky strands, zero bald crown seams!)
                    bpy.ops.mesh.primitive_uv_sphere_add(segments=28, ring_count=18, radius=0.72)
                    dome = bpy.context.active_object
                    dome.name = f"CrowdHairDome_{dancer['id']}"
                    bpy.ops.object.shade_smooth()
                    dome.data.materials.append(dark_mat)
                    dome.parent = armature
                    dome.parent_type = "BONE"
                    dome.parent_bone = "head"
                    dome.scale = (1.02, 1.06, 0.96)
                    dome.location = (0.0, 0.14, 0.10)
                h_ratio = max(0.88, min(1.12, float(dancer.get("height_m", 1.70)) / 1.70))
                ds = mscale * h_ratio
                armature.scale = Vector((ds, ds, ds))
                # Face dancers strictly away from camera toward the bar/music (zero profile faces!)
                yaw_base = math.radians(170.0 if dx > 0 else -170.0)
                for f in range(frame_start, frame_end + 1, 4):
                    t = (f - frame_start) / fps
                    sway_x = math.sin(t * 1.8 + ph) * 0.20
                    bob = abs(math.sin(t * 3.6 + ph)) * 0.088
                    armature.location = Vector((dx + sway_x, dy, bob))
                    armature.rotation_mode = "XYZ"
                    armature.rotation_euler = Euler((0.0, 0.0, yaw_base + math.sin(t * 1.2 + ph) * 0.28), "XYZ")
                    armature.keyframe_insert(data_path="location", frame=f)
                    armature.keyframe_insert(data_path="rotation_euler", frame=f)
                    for bname, rot_xyz in [
                        ("spine2", (math.radians(6.0) * math.sin(t * 3.6 + ph), math.radians(10.0) * math.sin(t * 1.8 + ph), math.radians(5.0) * math.cos(t * 1.8 + ph))),
                        ("spine3", (math.radians(4.0) * math.cos(t * 3.6 + ph), math.radians(-9.0) * math.sin(t * 1.8 + ph), math.radians(14.0) * math.sin(t * 1.8 + ph))),
                        ("left_shoulder", (math.radians(-52.0 + 32.0 * math.sin(t * 3.2 + ph)), 0.0, math.radians(34.0 + 10.0 * math.cos(t * 1.8 + ph)))),
                        ("right_shoulder", (math.radians(-52.0 - 32.0 * math.sin(t * 3.2 + ph)), 0.0, math.radians(-34.0 - 10.0 * math.cos(t * 1.8 + ph)))),
                        ("left_elbow", (math.radians(-62.0 + 22.0 * math.cos(t * 3.2 + ph)), 0.0, 0.0)),
                        ("right_elbow", (math.radians(-62.0 - 22.0 * math.cos(t * 3.2 + ph)), 0.0, 0.0)),
                        ("head", (math.radians(9.0) * math.sin(t * 3.6 + ph), math.radians(7.0) * math.cos(t * 1.8 + ph), math.radians(16.0) * math.sin(t * 1.4 + ph))),
                    ]:
                        pb = armature.pose.bones.get(bname)
                        if pb is not None:
                            pb.rotation_mode = "XYZ"
                            pb.rotation_euler = Euler(rot_xyz, "XYZ")
                            pb.keyframe_insert(data_path="rotation_euler", frame=f)


def apply_camera(cues, manifest, actor_armatures):
    cam_data = bpy.data.cameras.new("SlateCamera")
    cam_data.sensor_width = 36.0
    cam_data.clip_start = 0.05
    cam_data.clip_end = 500.0
    cam_obj = bpy.data.objects.new("SlateCamera", cam_data)
    bpy.context.scene.collection.objects.link(cam_obj)
    bpy.context.scene.camera = cam_obj

    focus_id = manifest.get("focus_actor_id")
    focus_arm = actor_armatures.get(focus_id) if focus_id else next(iter(actor_armatures.values()), None)
    if focus_arm is not None and focus_arm.pose.bones.get("head") is not None:
        ft = bpy.data.objects.new("SlateFocusTarget", None)
        bpy.context.scene.collection.objects.link(ft)
        cl = ft.constraints.new("COPY_LOCATION")
        cl.target = focus_arm
        cl.subtarget = "head"
        try:
            cl.head_tail = 0.65
        except Exception:
            pass
        cam_data.dof.use_dof = True
        cam_data.dof.focus_object = ft
        cam_data.dof.aperture_fstop = 1.8

    if not cues:
        cam_obj.location = Vector((0.0, -3.5, 1.45))
        cam_obj.rotation_euler = (Vector((0.0, 0.0, 1.35)) - cam_obj.location).to_track_quat("-Z", "Y").to_euler("XYZ")
        cam_data.lens = 35.0
        return

    cut_frames = set()
    for cue in cues:
        f = int(cue["frame"])
        pos = Vector(cue["position"])
        tgt = Vector(cue["target"])
        cam_obj.location = pos
        cam_obj.rotation_mode = "XYZ"
        cam_obj.rotation_euler = (tgt - pos).to_track_quat("-Z", "Y").to_euler("XYZ")
        cam_data.lens = float(cue["lens_mm"])
        cam_obj.keyframe_insert(data_path="location", frame=f)
        cam_obj.keyframe_insert(data_path="rotation_euler", frame=f)
        cam_data.keyframe_insert(data_path="lens", frame=f)
        if cue.get("is_hard_cut"):
            cut_frames.add(f)

    for fc in iter_fcurves(cam_obj) + iter_fcurves(cam_data):
        for kp in fc.keyframe_points:
            if int(round(kp.co[0])) in cut_frames:
                kp.interpolation = "CONSTANT"
            else:
                kp.interpolation = "BEZIER"
                kp.handle_left_type = "AUTO_CLAMPED"
                kp.handle_right_type = "AUTO_CLAMPED"


def main():
    manifest_path, out_dir = parse_args()
    with open(manifest_path, "r", encoding="utf-8") as f:
        manifest = json.load(f)

    clear_scene()
    frames_to_render = configure_render(manifest)
    iset = manifest.get("interior_set")
    setup_world_and_lights(manifest["atmosphere"], has_interior=bool(iset))
    if iset:
        apply_interior_set(iset)
    else:
        apply_terrain_and_water(manifest)

    tier = manifest["render_tier"]["tier"]
    frame_start = int(manifest["frame_start"])
    frame_end = max(frame_start, int(manifest["frame_end"]) - 1)

    prop_roots = {}
    for p in manifest.get("props") or []:
        objs = import_glb(p["glb_path"])
        # Respect explicit active_clip: prevent glTF importer from auto-playing arbitrary embedded animations
        desired_clip = (p.get("active_clip") or "").strip()
        for obj in objs:
            ad = getattr(obj, "animation_data", None)
            if ad is not None:
                if not desired_clip or (ad.action is not None and desired_clip not in ad.action.name):
                    ad.action = None
                for tr in list(getattr(ad, "nla_tracks", [])):
                    if not desired_clip or desired_clip not in tr.name:
                        tr.mute = True
            if obj.type == "MESH" and obj.data.shape_keys is not None:
                sk_ad = getattr(obj.data.shape_keys, "animation_data", None)
                if sk_ad is not None and (not desired_clip or (sk_ad.action is not None and desired_clip not in sk_ad.action.name)):
                    sk_ad.action = None
        roots = [o for o in objs if o.parent is None]
        if not roots:
            continue
        root = roots[0] if len(roots) == 1 else bpy.data.objects.new(f"Prop_{p['prop_id']}", None)
        if len(roots) > 1:
            bpy.context.scene.collection.objects.link(root)
            for r in roots:
                r.parent = root
        root.location = Vector(p["position"])
        rot_d = p["rotation_euler_deg"]
        root.rotation_euler = Euler((math.radians(rot_d[0]), math.radians(rot_d[1]), math.radians(rot_d[2])), "XYZ")
        root.scale = Vector(p["scale"])
        for kf in p.get("keyframes") or []:
            fnum = int(kf["frame"])
            root.location = Vector(kf["position"])
            kr = kf["rotation_euler_deg"]
            root.rotation_euler = Euler((math.radians(kr[0]), math.radians(kr[1]), math.radians(kr[2])), "XYZ")
            root.scale = Vector(kf["scale"])
            root.keyframe_insert(data_path="location", frame=fnum)
            root.keyframe_insert(data_path="rotation_euler", frame=fnum)
            root.keyframe_insert(data_path="scale", frame=fnum)
        prop_roots[p["prop_id"]] = root

    actor_armatures = {}
    for actor in manifest.get("actors") or []:
        meta = {}
        meta_path = actor.get("meta_json_path")
        if meta_path and os.path.isfile(meta_path):
            with open(meta_path, "r", encoding="utf-8") as mf:
                meta = json.load(mf)
        meta_dir = os.path.dirname(meta_path) if meta_path else ""
        objs = import_glb(actor["glb_path"])
        for o in objs:
            if o.type == "MESH" and o.name.startswith("Icosphere") and o.parent is None:
                o.hide_render = True
                o.hide_viewport = True
        armature = next((o for o in objs if o.type == "ARMATURE"), None)
        portrait_obj = next((o for o in objs if o.type == "MESH" and ("Portrait" in o.name or (o.data.shape_keys and "jawOpen" in o.data.shape_keys.key_blocks))), None)
        body_obj = next((o for o in objs if o.type == "MESH" and "UnifiedBody" in o.name), None)

        if portrait_obj and meta.get("face_texture_png"):
            load_image_material(portrait_obj, os.path.join(meta_dir, meta["face_texture_png"]), roughness=0.62, flip_v=True, kind="skin")
        if meta.get("iris_texture_png"):
            iris_path = os.path.join(meta_dir, meta["iris_texture_png"])
            for o in objs:
                if o.type == "MESH" and strip_blender_suffix(o.name).startswith("Eye"):
                    load_image_material(o, iris_path, roughness=0.06, kind="eye")

        gmeta_list = meta.get("garment_meta") or []
        gmeta_by_name = {gm["mesh_name"]: gm for gm in gmeta_list}
        garment_objs = []

        for o in objs:
            if o.type != "MESH":
                continue
            base = strip_blender_suffix(o.name)
            # Sync Principled BSDF Base Color into mat.diffuse_color so Workbench displays true colors on all imported glTF parts
            for mat in o.data.materials:
                if mat and mat.use_nodes:
                    bsdf = mat.node_tree.nodes.get("Principled BSDF")
                    if bsdf is not None:
                        bc = bsdf.inputs.get("Base Color")
                        if bc is not None and not bc.is_linked:
                            try:
                                mat.diffuse_color = tuple(bc.default_value)
                            except Exception:
                                pass
            if base == "UnifiedBody" or base.startswith(("Ear", "Palm", "Thumb", "Index", "Middle", "Ring", "Pinky", "Mesh_2", "Mesh_3")):
                skin_rgba = hex_to_rgba(meta.get("skin_hex", "#e79b6a"))
                for mat in o.data.materials:
                    if mat:
                        try:
                            mat.diffuse_color = skin_rgba
                        except Exception:
                            pass
                        if mat.use_nodes:
                            bsdf = mat.node_tree.nodes.get("Principled BSDF")
                            if bsdf is not None:
                                apply_skin_sss_to_bsdf(bsdf)
            gm = gmeta_by_name.get(base)
            if gm:
                garment_objs.append(o)
                apply_fabric_material(o, gm)
                is_solidified_top = (
                    gm.get("piece_kind") in ("bodice", "sleeve")
                    and not base.endswith(("HemLip", "NeckLip", "Lip"))
                )
                if is_solidified_top:
                    weld_garment_rest_seams(o)
                # Place Corrective Smooth on the welded rest mesh BEFORE Solidify (1:1 vertex count!)
                add_corrective_smooth(o)
                if is_solidified_top:
                    add_garment_solidify(o)
                # Note: avoid unbaked Blender Cloth modifier against MASK-modified UnifiedBody (causes vertex explosions).
                # Loose skirts already deform smoothly via pelvis + hip skinning weights from applySkirtWeightsAndClearance.

        if body_obj is not None:
            add_corrective_smooth(body_obj)
            mask_covered_body_regions(body_obj, garment_objs, meta)

        if actor.get("enable_hair_curves") and meta.get("hair_guides"):
            hair_curves = build_hair_curves(armature, meta)
            if hair_curves is not None:
                # Tuck base Hair cap closely inside sculpted hair curves & tint to exact hair_hex (handles Hair.001+ suffixes!)
                hair_base_mat = make_pbr_mat("SlateHairBase", meta.get("hair_hex", "#3a241d"), roughness=0.96)
                bs_hb = hair_base_mat.node_tree.nodes.get("Principled BSDF")
                if bs_hb is not None:
                    set_bsdf(bs_hb, ("Specular IOR Level", "Specular"), 0.0)
                for o in objs:
                    if o.type == "MESH" and strip_blender_suffix(o.name) == "Hair":
                        # Tuck matte base cap cleanly inside hair curves without exposing a glossy black dome
                        o.scale = (0.992, 0.992, 0.992)
                        o.data.materials.clear()
                        o.data.materials.append(hair_base_mat)

        apply_actor_animation(actor, armature, portrait_obj, meta, frame_start)
        if armature is not None:
            actor_armatures[actor["actor_id"]] = armature

    spawn_crowd_dancers(iset, frame_start, frame_end)
    apply_prop_interactions(manifest.get("prop_interactions") or [], actor_armatures, prop_roots)
    apply_camera(manifest.get("camera_cues") or [], manifest, actor_armatures)

    os.makedirs(out_dir, exist_ok=True)
    scene = bpy.context.scene
    for fnum in frames_to_render:
        scene.frame_set(fnum)
        scene.render.filepath = os.path.join(out_dir, f"frame_{fnum:06d}.png")
        bpy.ops.render.render(write_still=True)
        print(f"SLATE_PROGRESS frame={fnum}", flush=True)


if __name__ == "__main__":
    main()
"##;

// ============================================================================
// Headless Blender Assembler Runner
// ============================================================================

/// Error returned by [`HeadlessBlenderAssembler`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BlenderAssemblyError {
    Unavailable { reason: String },
    Failed { reason: String },
    TimedOut,
    Cancelled,
    InvalidFrame { frame: u32, reason: String },
}

impl fmt::Display for BlenderAssemblyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unavailable { reason } => write!(f, "blender unavailable: {reason}"),
            Self::Failed { reason } => write!(f, "blender assembly failed: {reason}"),
            Self::TimedOut => write!(f, "blender assembly timed out"),
            Self::Cancelled => write!(f, "blender assembly cancelled"),
            Self::InvalidFrame { frame, reason } => {
                write!(f, "invalid rendered frame {frame}: {reason}")
            }
        }
    }
}
impl std::error::Error for BlenderAssemblyError {}

/// Rendered frame entry returned after PNG validation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssembledFrame {
    pub frame: u32,
    pub path: PathBuf,
    pub size_bytes: u64,
}

/// Optional live progress callback invoked as each frame finishes rendering.
pub type FrameProgressCallback = Arc<dyn Fn(u32, PathBuf) + Send + Sync>;

/// Runner invoking `blender --background --python assemble.py` on a
/// pure-data [`BlenderAssemblyManifest`] with scrubbed env, timeout, and
/// per-frame progress streaming.
#[derive(Clone, Debug)]
pub struct HeadlessBlenderAssembler {
    pub blender_executable: PathBuf,
    pub timeout: Duration,
}

impl HeadlessBlenderAssembler {
    pub fn new(blender_executable: impl Into<PathBuf>) -> Self {
        Self {
            blender_executable: blender_executable.into(),
            timeout: Duration::from_secs(900),
        }
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Assemble and render the manifest into `output_dir`, validating every
    /// produced PNG frame before returning.
    pub async fn assemble_and_render(
        &self,
        manifest: &BlenderAssemblyManifest,
        work_dir: &Path,
        output_dir: &Path,
        cancellation: CancellationToken,
        on_frame: Option<FrameProgressCallback>,
    ) -> Result<Vec<AssembledFrame>, BlenderAssemblyError> {
        if cancellation.is_cancelled() {
            return Err(BlenderAssemblyError::Cancelled);
        }
        if !self.blender_executable.is_file() {
            return Err(BlenderAssemblyError::Unavailable {
                reason: format!("{} not found", self.blender_executable.display()),
            });
        }
        std::fs::create_dir_all(work_dir).map_err(|e| BlenderAssemblyError::Failed {
            reason: format!("create work_dir: {e}"),
        })?;
        std::fs::create_dir_all(output_dir).map_err(|e| BlenderAssemblyError::Failed {
            reason: format!("create output_dir: {e}"),
        })?;

        let script_path = work_dir.join("assemble.py");
        let manifest_path = work_dir.join("manifest.json");
        std::fs::write(&script_path, TRUSTED_BLENDER_ASSEMBLE_PY).map_err(|e| {
            BlenderAssemblyError::Failed {
                reason: format!("write assemble.py: {e}"),
            }
        })?;
        let manifest_json =
            serde_json::to_vec_pretty(manifest).map_err(|e| BlenderAssemblyError::Failed {
                reason: format!("serialize manifest: {e}"),
            })?;
        std::fs::write(&manifest_path, manifest_json).map_err(|e| {
            BlenderAssemblyError::Failed {
                reason: format!("write manifest.json: {e}"),
            }
        })?;

        let mut cmd = Command::new(&self.blender_executable);
        cmd.arg("--background")
            .arg("--factory-startup")
            .arg("--python-exit-code")
            .arg("1")
            .arg("--python")
            .arg(&script_path)
            .arg("--")
            .arg(&manifest_path)
            .arg("--output-dir")
            .arg(output_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        for key in SENSITIVE_ENV_VARS {
            cmd.env_remove(key);
        }

        let mut child = cmd.spawn().map_err(|e| BlenderAssemblyError::Failed {
            reason: format!("spawn blender: {e}"),
        })?;

        let stdout = child.stdout.take();
        let out_dir_cb = output_dir.to_path_buf();
        let stdout_task = stdout.map(|s| {
            tokio::spawn(async move {
                let mut lines = BufReader::new(s).lines();
                let mut tail = Vec::new();
                while let Ok(Some(line)) = lines.next_line().await {
                    if let Some(rest) = line.strip_prefix("SLATE_PROGRESS frame=") {
                        if let Ok(fnum) = rest.trim().parse::<u32>() {
                            let fpath = out_dir_cb.join(format!("frame_{fnum:06}.png"));
                            if let Some(cb) = &on_frame {
                                cb(fnum, fpath);
                            }
                        }
                    }
                    tail.push(line);
                    if tail.len() > 40 {
                        tail.remove(0);
                    }
                }
                tail.join("\n")
            })
        });

        let stderr = child.stderr.take();
        let stderr_task = stderr.map(|s| {
            tokio::spawn(async move {
                let mut lines = BufReader::new(s).lines();
                let mut tail = Vec::new();
                while let Ok(Some(line)) = lines.next_line().await {
                    tail.push(line);
                    if tail.len() > 40 {
                        tail.remove(0);
                    }
                }
                tail.join("\n")
            })
        });

        let deadline = tokio::time::Instant::now() + self.timeout;
        let status = loop {
            if cancellation.is_cancelled() {
                let _ = child.kill().await;
                return Err(BlenderAssemblyError::Cancelled);
            }
            match child.try_wait() {
                Ok(Some(st)) => break st,
                Ok(None) => {}
                Err(e) => {
                    let _ = child.kill().await;
                    return Err(BlenderAssemblyError::Failed {
                        reason: format!("wait blender: {e}"),
                    });
                }
            }
            if tokio::time::Instant::now() >= deadline {
                let _ = child.kill().await;
                return Err(BlenderAssemblyError::TimedOut);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        };

        let stderr_tail = match stderr_task {
            Some(t) => t.await.unwrap_or_default(),
            None => String::new(),
        };
        let stdout_tail = match stdout_task {
            Some(t) => t.await.unwrap_or_default(),
            None => String::new(),
        };

        if !status.success() {
            return Err(BlenderAssemblyError::Failed {
                reason: format!(
                    "blender exited {status}: {}\n{}",
                    stderr_tail
                        .chars()
                        .rev()
                        .take(600)
                        .collect::<String>()
                        .chars()
                        .rev()
                        .collect::<String>(),
                    stdout_tail
                        .chars()
                        .rev()
                        .take(400)
                        .collect::<String>()
                        .chars()
                        .rev()
                        .collect::<String>(),
                ),
            });
        }

        let expected_frames: Vec<u32> = if let Some(ref rf) = manifest.render_frames {
            if !rf.is_empty() {
                rf.clone()
            } else {
                (manifest.frame_start..manifest.frame_end).collect()
            }
        } else {
            match &manifest.render_tier {
                BlenderRenderTier::CritiqueStills { frames } => frames.clone(),
                BlenderRenderTier::FastWorkbench
                | BlenderRenderTier::ReviewEevee
                | BlenderRenderTier::MasterCycles { .. } => {
                    (manifest.frame_start..manifest.frame_end).collect()
                }
            }
        };
        let expected_w = match &manifest.render_tier {
            BlenderRenderTier::CritiqueStills { .. } => manifest.width_px.min(640),
            _ => manifest.width_px,
        };
        let expected_h = match &manifest.render_tier {
            BlenderRenderTier::CritiqueStills { .. } => manifest.height_px.min(360),
            _ => manifest.height_px,
        };

        let mut out_frames = Vec::with_capacity(expected_frames.len());
        for fnum in expected_frames {
            let fpath = output_dir.join(format!("frame_{fnum:06}.png"));
            let bytes = std::fs::read(&fpath).map_err(|e| BlenderAssemblyError::InvalidFrame {
                frame: fnum,
                reason: format!("missing output frame: {e}"),
            })?;
            validate_png_bytes(&bytes, expected_w, expected_h).map_err(|e| {
                BlenderAssemblyError::InvalidFrame {
                    frame: fnum,
                    reason: e.to_string(),
                }
            })?;
            out_frames.push(AssembledFrame {
                frame: fnum,
                path: fpath,
                size_bytes: bytes.len() as u64,
            });
        }

        Ok(out_frames)
    }
}
