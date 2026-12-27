//! Pure-Rust Z-buffered 3D Papercraft renderer.
//!
//! Renders single Papercraft specs, 3-view orthographic review sheets, and
//! multi-asset animated [`PapercraftScene`]s directly into PNG frames with
//! perspective-correct UV sampling, double-sided matte paper shading, and
//! directional/point lighting — no Blender binary and `#![forbid(unsafe_code)]`.
//!
//! Implements both [`slate_ports::Renderer`] and
//! [`crate::resumable_render::FrameRangeRenderer`] so Slate's workflow and
//! resumable frame renderer use Papercraft natively.

use crate::papercraft::mesh::{
    apply_flex_morph, build_part_mesh, evaluate_part_transforms, local_yxz_matrix, mat4_mul,
    mat4_transform_normal, mat4_transform_point, Mat4,
};
use crate::papercraft::scene::{
    PapercraftScene, SceneCamera, SceneLight, SceneLightKind, SceneNodeTrack, SceneTrackKeyframe,
    SceneTrackPath,
};
use crate::papercraft::spec::{PapercraftError, PapercraftSpec, Shape, UvMap, Vec3};
use crate::papercraft::template::{
    decode_png_rgba, encode_rgb_png, render_paper_image, DecodedImage,
};
use crate::resumable_render::{FrameRangeRenderer, FrameRenderError, ShotRenderSpec};
use sha2::{Digest, Sha256};
use slate_domain::{validate_duration, ArtifactRef, ContentHash, StageId};
use slate_ports::{
    FrameManifest, FrameRecord, RenderDiagnostic, RenderDiagnosticKind, RenderRequest, Renderer,
};
use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

/// Renderer version string recorded in [`FrameManifest`].
pub const PAPERCRAFT_RENDERER_VERSION: &str = "slate-papercraft-raster-1";
/// Stage ID recorded on frames produced by [`PapercraftRenderer`].
pub const PAPERCRAFT_RENDER_STAGE: &str = "papercraft-render";
/// Hard pixel cap per rendered frame (supports 1080x1920 vertical 9:16).
pub const MAX_PAPERCRAFT_FRAME_PIXELS: u64 = 4_194_304;

/// Render errors from the native Papercraft renderer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PapercraftRenderError {
    Spec(PapercraftError),
    InvalidDimensions(String),
    Png(String),
}

impl fmt::Display for PapercraftRenderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Spec(e) => write!(f, "papercraft spec error: {e}"),
            Self::InvalidDimensions(m) => write!(f, "invalid render dimensions: {m}"),
            Self::Png(m) => write!(f, "PNG error: {m}"),
        }
    }
}
impl std::error::Error for PapercraftRenderError {}
impl From<PapercraftError> for PapercraftRenderError {
    fn from(e: PapercraftError) -> Self {
        Self::Spec(e)
    }
}

fn parse_hex_rgb_f32(hex: &str, fallback: [f32; 3]) -> [f32; 3] {
    let c = hex.trim_start_matches('#');
    if c.len() != 6 || !c.bytes().all(|b| b.is_ascii_hexdigit()) {
        return fallback;
    }
    match u32::from_str_radix(c, 16) {
        Ok(n) => {
            let b = n.to_be_bytes();
            [
                f32::from(b[1]) / 255.0,
                f32::from(b[2]) / 255.0,
                f32::from(b[3]) / 255.0,
            ]
        }
        Err(_) => fallback,
    }
}

fn vec3_sub(a: Vec3, b: Vec3) -> Vec3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn vec3_dot(a: Vec3, b: Vec3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn vec3_cross(a: Vec3, b: Vec3) -> Vec3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn vec3_norm(v: Vec3) -> Vec3 {
    let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if len > 1e-6 {
        [v[0] / len, v[1] / len, v[2] / len]
    } else {
        [0.0, 1.0, 0.0]
    }
}

/// Right-handed camera basis (`right`, `up`, `forward` looking from `pos` to `target`).
struct CameraBasis {
    pos: Vec3,
    right: Vec3,
    up: Vec3,
    forward: Vec3,
    focal_x: f32,
    focal_y: f32,
    clip_start: f32,
    clip_end: f32,
    width: u32,
    height: u32,
}

impl CameraBasis {
    fn from_camera(cam: &SceneCamera, width: u32, height: u32) -> Self {
        let forward = vec3_norm(vec3_sub(cam.target, cam.position));
        let world_up = if forward[1].abs() > 0.99 {
            [0.0, 0.0, 1.0]
        } else {
            [0.0, 1.0, 0.0]
        };
        let right = vec3_norm(vec3_cross(forward, world_up));
        let up = vec3_norm(vec3_cross(right, forward));
        let w = width as f32;
        let h = height as f32;
        let aspect = w / h;
        let hfov_tan = (cam.sensor_width_mm * 0.5) / cam.lens_mm.max(1.0);
        let vfov_tan = hfov_tan / aspect.max(1e-4);
        let focal_x = (w * 0.5) / hfov_tan.max(1e-4);
        let focal_y = (h * 0.5) / vfov_tan.max(1e-4);
        Self {
            pos: cam.position,
            right,
            up,
            forward,
            focal_x,
            focal_y,
            clip_start: cam.clip_start.max(0.01),
            clip_end: cam.clip_end.max(cam.clip_start + 1.0),
            width,
            height,
        }
    }

    fn world_to_camera(&self, p: Vec3) -> Vec3 {
        let d = vec3_sub(p, self.pos);
        [
            vec3_dot(d, self.right),
            vec3_dot(d, self.up),
            vec3_dot(d, self.forward),
        ]
    }

    fn project_cam(&self, c: Vec3) -> [f32; 3] {
        let inv_z = 1.0 / c[2];
        let sx = (self.width as f32 * 0.5) + c[0] * self.focal_x * inv_z;
        let sy = (self.height as f32 * 0.5) - c[1] * self.focal_y * inv_z;
        [sx, sy, c[2]]
    }
}

struct Framebuffer {
    width: u32,
    height: u32,
    rgb: Vec<u8>,
    depth: Vec<f32>,
}

impl Framebuffer {
    fn new(width: u32, height: u32, bg: [u8; 3]) -> Result<Self, PapercraftRenderError> {
        let pixels = u64::from(width).saturating_mul(u64::from(height));
        if width == 0 || height == 0 || pixels > MAX_PAPERCRAFT_FRAME_PIXELS {
            return Err(PapercraftRenderError::InvalidDimensions(format!(
                "{width}x{height} exceeds valid bounds"
            )));
        }
        let n = pixels as usize;
        let mut rgb = vec![0u8; n * 3];
        for px in rgb.as_chunks_mut::<3>().0 {
            px.copy_from_slice(&bg);
        }
        Ok(Self {
            width,
            height,
            rgb,
            depth: vec![f32::INFINITY; n],
        })
    }

    fn shade_triangle(
        &mut self,
        cam: &CameraBasis,
        world_pts: [Vec3; 3],
        world_normal: Vec3,
        uvs: [[f32; 2]; 3],
        texture: &DecodedImage,
        lights: &[SceneLight],
    ) {
        let cam_pts = [
            cam.world_to_camera(world_pts[0]),
            cam.world_to_camera(world_pts[1]),
            cam.world_to_camera(world_pts[2]),
        ];
        // Simple near-plane rejection / clip guard.
        if cam_pts[0][2] <= cam.clip_start
            || cam_pts[1][2] <= cam.clip_start
            || cam_pts[2][2] <= cam.clip_start
        {
            return;
        }
        if cam_pts[0][2] >= cam.clip_end
            && cam_pts[1][2] >= cam.clip_end
            && cam_pts[2][2] >= cam.clip_end
        {
            return;
        }

        let s0 = cam.project_cam(cam_pts[0]);
        let s1 = cam.project_cam(cam_pts[1]);
        let s2 = cam.project_cam(cam_pts[2]);

        let area = (s1[0] - s0[0]) * (s2[1] - s0[1]) - (s2[0] - s0[0]) * (s1[1] - s0[1]);
        if area.abs() < 1e-4 {
            return;
        }
        let inv_area = 1.0 / area;

        // Compute triangle shading once (crisp folded-paper flat shading).
        let center = [
            (world_pts[0][0] + world_pts[1][0] + world_pts[2][0]) / 3.0,
            (world_pts[0][1] + world_pts[1][1] + world_pts[2][1]) / 3.0,
            (world_pts[0][2] + world_pts[1][2] + world_pts[2][2]) / 3.0,
        ];
        let view_dir = vec3_norm(vec3_sub(cam.pos, center));
        // Double-sided paper: flip normal to face the camera.
        let n = if vec3_dot(world_normal, view_dir) < 0.0 {
            [-world_normal[0], -world_normal[1], -world_normal[2]]
        } else {
            world_normal
        };

        // Soft warm paper hemisphere ambient light.
        let hemi = 0.5 + 0.5 * n[1].clamp(-1.0, 1.0);
        let mut light_rgb = [0.34 + 0.14 * hemi, 0.33 + 0.15 * hemi, 0.32 + 0.16 * hemi];
        if lights.is_empty() {
            let key_dir = vec3_norm([0.55, 0.85, 0.65]);
            let ndl = vec3_dot(n, key_dir).max(0.0);
            for ch in &mut light_rgb {
                *ch += 0.68 * ndl;
            }
        } else {
            for light in lights {
                let l_col = parse_hex_rgb_f32(&light.color_hex, [1.0, 1.0, 1.0]);
                let (l_dir, atten) = match light.kind {
                    SceneLightKind::Directional => (vec3_norm(light.position), 1.0f32),
                    SceneLightKind::Point => {
                        let delta = vec3_sub(light.position, center);
                        let dist2 = vec3_dot(delta, delta).max(0.25);
                        let dist = dist2.sqrt();
                        (
                            [delta[0] / dist, delta[1] / dist, delta[2] / dist],
                            (1.0 / (1.0 + 0.04 * dist2)).clamp(0.15, 1.5),
                        )
                    }
                };
                let ndl = (vec3_dot(n, l_dir) * 0.85 + 0.15).max(0.0);
                for ch in 0..3 {
                    light_rgb[ch] += l_col[ch] * light.intensity * atten * ndl * 0.62;
                }
            }
        }

        let min_x = s0[0].min(s1[0]).min(s2[0]).floor().max(0.0) as i32;
        let max_x = s0[0]
            .max(s1[0])
            .max(s2[0])
            .ceil()
            .min(self.width as f32 - 1.0) as i32;
        let min_y = s0[1].min(s1[1]).min(s2[1]).floor().max(0.0) as i32;
        let max_y = s0[1]
            .max(s1[1])
            .max(s2[1])
            .ceil()
            .min(self.height as f32 - 1.0) as i32;
        if min_x > max_x || min_y > max_y {
            return;
        }

        let inv_z0 = 1.0 / s0[2];
        let inv_z1 = 1.0 / s1[2];
        let inv_z2 = 1.0 / s2[2];
        let uv0_z = [uvs[0][0] * inv_z0, uvs[0][1] * inv_z0];
        let uv1_z = [uvs[1][0] * inv_z1, uvs[1][1] * inv_z1];
        let uv2_z = [uvs[2][0] * inv_z2, uvs[2][1] * inv_z2];

        let sign = if area > 0.0 { 1.0 } else { -1.0 };

        for y in min_y..=max_y {
            let py = y as f32 + 0.5;
            for x in min_x..=max_x {
                let px = x as f32 + 0.5;
                let w0 = ((s1[0] - px) * (s2[1] - py) - (s2[0] - px) * (s1[1] - py)) * sign;
                let w1 = ((s2[0] - px) * (s0[1] - py) - (s0[0] - px) * (s2[1] - py)) * sign;
                let w2 = ((s0[0] - px) * (s1[1] - py) - (s1[0] - px) * (s0[1] - py)) * sign;
                if w0 < -1e-4 || w1 < -1e-4 || w2 < -1e-4 {
                    continue;
                }
                let b0 = w0 * inv_area * sign;
                let b1 = w1 * inv_area * sign;
                let b2 = w2 * inv_area * sign;
                let inv_z = b0 * inv_z0 + b1 * inv_z1 + b2 * inv_z2;
                if inv_z <= 0.0 {
                    continue;
                }
                let z = 1.0 / inv_z;
                let idx = (y as u32 * self.width + x as u32) as usize;
                if z >= self.depth[idx] {
                    continue;
                }
                self.depth[idx] = z;

                let u = (b0 * uv0_z[0] + b1 * uv1_z[0] + b2 * uv2_z[0]) * z;
                let v = (b0 * uv0_z[1] + b1 * uv1_z[1] + b2 * uv2_z[1]) * z;
                let albedo = texture.sample_rgb(u, v);
                let px_off = idx * 3;
                for ch in 0..3 {
                    let shaded = (albedo[ch] * light_rgb[ch]).clamp(0.0, 1.0);
                    self.rgb[px_off + ch] = (shaded * 255.0).round() as u8;
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn shade_colored_triangle(
        &mut self,
        cam: &CameraBasis,
        world_pts: [Vec3; 3],
        world_normal: Vec3,
        vert_colors: [[f32; 3]; 3],
        lights: &[SceneLight],
        fog: Option<([f32; 3], f32)>,
    ) {
        let cam_pts = [
            cam.world_to_camera(world_pts[0]),
            cam.world_to_camera(world_pts[1]),
            cam.world_to_camera(world_pts[2]),
        ];
        if cam_pts[0][2] <= cam.clip_start
            || cam_pts[1][2] <= cam.clip_start
            || cam_pts[2][2] <= cam.clip_start
        {
            return;
        }
        if cam_pts[0][2] >= cam.clip_end
            && cam_pts[1][2] >= cam.clip_end
            && cam_pts[2][2] >= cam.clip_end
        {
            return;
        }

        let s0 = cam.project_cam(cam_pts[0]);
        let s1 = cam.project_cam(cam_pts[1]);
        let s2 = cam.project_cam(cam_pts[2]);

        let area = (s1[0] - s0[0]) * (s2[1] - s0[1]) - (s2[0] - s0[0]) * (s1[1] - s0[1]);
        if area.abs() < 1e-4 {
            return;
        }
        let inv_area = 1.0 / area;

        let center = [
            (world_pts[0][0] + world_pts[1][0] + world_pts[2][0]) / 3.0,
            (world_pts[0][1] + world_pts[1][1] + world_pts[2][1]) / 3.0,
            (world_pts[0][2] + world_pts[1][2] + world_pts[2][2]) / 3.0,
        ];
        let view_dir = vec3_norm(vec3_sub(cam.pos, center));
        let n = if vec3_dot(world_normal, view_dir) < 0.0 {
            [-world_normal[0], -world_normal[1], -world_normal[2]]
        } else {
            world_normal
        };

        let hemi = 0.5 + 0.5 * n[1].clamp(-1.0, 1.0);
        let mut light_rgb = [0.24 + 0.14 * hemi, 0.25 + 0.15 * hemi, 0.29 + 0.18 * hemi];
        if lights.is_empty() {
            let key_dir = vec3_norm([0.45, 0.85, 0.65]);
            let ndl = vec3_dot(n, key_dir).max(0.0);
            for ch in &mut light_rgb {
                *ch += 0.72 * ndl;
            }
        } else {
            for light in lights {
                let l_col = parse_hex_rgb_f32(&light.color_hex, [1.0, 1.0, 1.0]);
                let (l_dir, atten) = match light.kind {
                    SceneLightKind::Directional => (vec3_norm(light.position), 1.0f32),
                    SceneLightKind::Point => {
                        let delta = vec3_sub(light.position, center);
                        let dist2 = vec3_dot(delta, delta).max(0.25);
                        let dist = dist2.sqrt();
                        (
                            [delta[0] / dist, delta[1] / dist, delta[2] / dist],
                            (1.0 / (1.0 + 0.04 * dist2)).clamp(0.15, 1.5),
                        )
                    }
                };
                let ndl = (vec3_dot(n, l_dir) * 0.88 + 0.12).max(0.0);
                for ch in 0..3 {
                    light_rgb[ch] += l_col[ch] * light.intensity * atten * ndl * 0.68;
                }
            }
        }

        let min_x = s0[0].min(s1[0]).min(s2[0]).floor().max(0.0) as i32;
        let max_x = s0[0]
            .max(s1[0])
            .max(s2[0])
            .ceil()
            .min(self.width as f32 - 1.0) as i32;
        let min_y = s0[1].min(s1[1]).min(s2[1]).floor().max(0.0) as i32;
        let max_y = s0[1]
            .max(s1[1])
            .max(s2[1])
            .ceil()
            .min(self.height as f32 - 1.0) as i32;
        if min_x > max_x || min_y > max_y {
            return;
        }

        let inv_z0 = 1.0 / s0[2];
        let inv_z1 = 1.0 / s1[2];
        let inv_z2 = 1.0 / s2[2];
        let sign = if area > 0.0 { 1.0 } else { -1.0 };

        for y in min_y..=max_y {
            let py = y as f32 + 0.5;
            for x in min_x..=max_x {
                let px = x as f32 + 0.5;
                let w0 = ((s1[0] - px) * (s2[1] - py) - (s2[0] - px) * (s1[1] - py)) * sign;
                let w1 = ((s2[0] - px) * (s0[1] - py) - (s0[0] - px) * (s2[1] - py)) * sign;
                let w2 = ((s0[0] - px) * (s1[1] - py) - (s1[0] - px) * (s0[1] - py)) * sign;
                if w0 < -1e-4 || w1 < -1e-4 || w2 < -1e-4 {
                    continue;
                }
                let b0 = w0 * inv_area * sign;
                let b1 = w1 * inv_area * sign;
                let b2 = w2 * inv_area * sign;
                let inv_z = b0 * inv_z0 + b1 * inv_z1 + b2 * inv_z2;
                if inv_z <= 0.0 {
                    continue;
                }
                let z = 1.0 / inv_z;
                let idx = (y as u32 * self.width + x as u32) as usize;
                if z >= self.depth[idx] {
                    continue;
                }
                self.depth[idx] = z;

                let px_off = idx * 3;
                let fog_factor = match fog {
                    Some((_, density)) if density > 0.0 => (-density * z).exp().clamp(0.0, 1.0),
                    _ => 1.0,
                };
                let fog_rgb = fog.map_or([0.0; 3], |(c, _)| c);
                for ch in 0..3 {
                    let vc =
                        b0 * vert_colors[0][ch] + b1 * vert_colors[1][ch] + b2 * vert_colors[2][ch];
                    let lit = (vc * light_rgb[ch]).clamp(0.0, 1.0);
                    let final_c = lit * fog_factor + fog_rgb[ch] * (1.0 - fog_factor);
                    self.rgb[px_off + ch] = (final_c.clamp(0.0, 1.0) * 255.0).round() as u8;
                }
            }
        }
    }
}

fn sample_scene_track(keys: &[SceneTrackKeyframe], frame: i64) -> Vec3 {
    if keys.is_empty() {
        return [0.0; 3];
    }
    if frame <= keys[0].frame {
        return keys[0].value;
    }
    let last = keys[keys.len() - 1];
    if frame >= last.frame {
        return last.value;
    }
    for pair in keys.windows(2) {
        if frame <= pair[1].frame {
            let span = (pair[1].frame - pair[0].frame).max(1) as f32;
            let t = ((frame - pair[0].frame) as f32 / span).clamp(0.0, 1.0);
            return [
                pair[0].value[0] + (pair[1].value[0] - pair[0].value[0]) * t,
                pair[0].value[1] + (pair[1].value[1] - pair[0].value[1]) * t,
                pair[0].value[2] + (pair[1].value[2] - pair[0].value[2]) * t,
            ];
        }
    }
    last.value
}

#[allow(clippy::too_many_arguments)]
fn render_spec_into_fb(
    fb: &mut Framebuffer,
    cam: &CameraBasis,
    spec: &PapercraftSpec,
    map: &UvMap,
    texture: &DecodedImage,
    asset_world: &Mat4,
    active_clip: Option<&str>,
    time_secs: f32,
    loop_clip: bool,
    lights: &[SceneLight],
) {
    let transforms = evaluate_part_transforms(spec, active_clip, time_secs, loop_clip);
    for tf in &transforms {
        let part = &spec.parts[tf.part_index];
        if part.shape == Shape::Joint {
            continue;
        }
        let mut m = build_part_mesh(part, map);
        apply_flex_morph(&mut m, part, tf.flex_weights);
        let world = mat4_mul(asset_world, &tf.world_matrix);
        for tri_idx in (0..m.positions.len()).step_by(3) {
            if tri_idx + 2 >= m.positions.len() {
                break;
            }
            let p0 = mat4_transform_point(&world, m.positions[tri_idx]);
            let p1 = mat4_transform_point(&world, m.positions[tri_idx + 1]);
            let p2 = mat4_transform_point(&world, m.positions[tri_idx + 2]);
            let n = mat4_transform_normal(&world, m.normals[tri_idx]);
            let uvs = [m.uvs[tri_idx], m.uvs[tri_idx + 1], m.uvs[tri_idx + 2]];
            fb.shade_triangle(cam, [p0, p1, p2], n, uvs, texture, lights);
        }
    }
}

fn auto_frame_camera(spec: &PapercraftSpec, map: &UvMap) -> SceneCamera {
    let transforms = evaluate_part_transforms(spec, None, 0.0, false);
    let mut min_v = [f32::INFINITY; 3];
    let mut max_v = [f32::NEG_INFINITY; 3];
    for tf in &transforms {
        let part = &spec.parts[tf.part_index];
        if part.shape == Shape::Joint {
            continue;
        }
        let m = build_part_mesh(part, map);
        for &p in &m.positions {
            let wp = mat4_transform_point(&tf.world_matrix, p);
            for i in 0..3 {
                min_v[i] = min_v[i].min(wp[i]);
                max_v[i] = max_v[i].max(wp[i]);
            }
        }
    }
    if !min_v[0].is_finite() {
        return SceneCamera {
            position: [0.0, 1.5, 4.0],
            target: [0.0, 0.5, 0.0],
            lens_mm: 35.0,
            sensor_width_mm: 36.0,
            clip_start: 0.05,
            clip_end: 200.0,
        };
    }
    let center = std::array::from_fn(|i| 0.5 * (min_v[i] + max_v[i]));
    let extent = (max_v[0] - min_v[0])
        .max(max_v[1] - min_v[1])
        .max(max_v[2] - min_v[2])
        .max(0.5);
    let dist = extent * 2.2;
    SceneCamera {
        position: [
            center[0] + dist * 0.25,
            center[1] + dist * 0.25,
            center[2] + dist,
        ],
        target: center,
        lens_mm: 35.0,
        sensor_width_mm: 36.0,
        clip_start: 0.05,
        clip_end: (dist * 20.0).max(50.0),
    }
}

fn prepare_spec_texture(
    spec: &PapercraftSpec,
    texture_png: Option<&[u8]>,
) -> Result<(DecodedImage, UvMap), PapercraftRenderError> {
    let (paper_img, map) = render_paper_image(spec)?;
    if let Some(png) = texture_png {
        let decoded =
            decode_png_rgba(png).map_err(|e| PapercraftRenderError::Png(e.to_string()))?;
        Ok((decoded, map))
    } else {
        Ok((paper_img, map))
    }
}

/// Render a single frame of a standalone [`PapercraftSpec`] as RGB8 PNG bytes.
/// If `camera` is `None`, the camera automatically frames the whole model.
pub fn render_spec_frame(
    spec: &PapercraftSpec,
    texture_png: Option<&[u8]>,
    active_clip: Option<&str>,
    time_secs: f32,
    width: u32,
    height: u32,
    camera: Option<SceneCamera>,
) -> Result<Vec<u8>, PapercraftRenderError> {
    let (texture, map) = prepare_spec_texture(spec, texture_png)?;
    let cam_spec = camera.unwrap_or_else(|| auto_frame_camera(spec, &map));
    let cam = CameraBasis::from_camera(&cam_spec, width, height);
    let mut fb = Framebuffer::new(width, height, [244, 239, 230])?;
    let lights = vec![
        SceneLight {
            light_id: "key".to_string(),
            kind: SceneLightKind::Directional,
            position: [0.55, 0.85, 0.7],
            color_hex: "#FFF9EE".to_string(),
            intensity: 1.15,
        },
        SceneLight {
            light_id: "rim".to_string(),
            kind: SceneLightKind::Directional,
            position: [-0.6, 0.4, -0.8],
            color_hex: "#DCE9FA".to_string(),
            intensity: 0.55,
        },
    ];
    let identity = local_yxz_matrix([0.0; 3], [0.0; 3], [1.0; 3]);
    render_spec_into_fb(
        &mut fb,
        &cam,
        spec,
        &map,
        &texture,
        &identity,
        active_clip,
        time_secs,
        true,
        &lights,
    );
    encode_rgb_png(width, height, &fb.rgb).map_err(|e| PapercraftRenderError::Png(e.to_string()))
}

/// Render a side-by-side 3-panel review sheet PNG (Front 0°, 3/4 45°, Side 90°)
/// for visual inspection or multimodal AI critique.
pub fn render_orthographic_review_png(
    spec: &PapercraftSpec,
    texture_png: Option<&[u8]>,
    active_clip: Option<&str>,
    time_secs: f32,
    panel_width: u32,
    panel_height: u32,
) -> Result<Vec<u8>, PapercraftRenderError> {
    let (texture, map) = prepare_spec_texture(spec, texture_png)?;
    let base_cam = auto_frame_camera(spec, &map);
    let dist = vec3_sub(base_cam.position, base_cam.target);
    let radius = (dist[0] * dist[0] + dist[2] * dist[2]).sqrt().max(1.0);
    let y_off = dist[1];

    let total_w = panel_width.saturating_mul(3);
    let mut sheet = vec![240u8; (total_w as usize) * (panel_height as usize) * 3];

    let lights = vec![SceneLight {
        light_id: "key".to_string(),
        kind: SceneLightKind::Directional,
        position: [0.5, 0.85, 0.7],
        color_hex: "#FFFFFF".to_string(),
        intensity: 1.1,
    }];
    let identity = local_yxz_matrix([0.0; 3], [0.0; 3], [1.0; 3]);

    for (panel_idx, yaw_deg) in [0.0f32, 45.0, 90.0].into_iter().enumerate() {
        let (s, c) = yaw_deg.to_radians().sin_cos();
        let cam_spec = SceneCamera {
            position: [
                base_cam.target[0] + radius * s,
                base_cam.target[1] + y_off * 0.4,
                base_cam.target[2] + radius * c,
            ],
            target: base_cam.target,
            lens_mm: 70.0, // Telephoto flattens perspective like an orthographic sheet
            sensor_width_mm: 36.0,
            clip_start: 0.05,
            clip_end: radius * 20.0,
        };
        let cam = CameraBasis::from_camera(&cam_spec, panel_width, panel_height);
        let mut fb = Framebuffer::new(panel_width, panel_height, [244, 239, 230])?;
        render_spec_into_fb(
            &mut fb,
            &cam,
            spec,
            &map,
            &texture,
            &identity,
            active_clip,
            time_secs,
            false,
            &lights,
        );
        for row in 0..panel_height as usize {
            let src_start = row * (panel_width as usize) * 3;
            let dst_start = (row * (total_w as usize) + panel_idx * (panel_width as usize)) * 3;
            sheet[dst_start..dst_start + (panel_width as usize) * 3]
                .copy_from_slice(&fb.rgb[src_start..src_start + (panel_width as usize) * 3]);
        }
    }

    encode_rgb_png(total_w, panel_height, &sheet)
        .map_err(|e| PapercraftRenderError::Png(e.to_string()))
}

/// Render one absolute `frame` of a multi-asset [`PapercraftScene`] to RGB8 PNG bytes.
pub fn render_scene_frame(
    scene: &PapercraftScene,
    frame: i64,
) -> Result<Vec<u8>, PapercraftRenderError> {
    scene.validate()?;
    let bg_f = parse_hex_rgb_f32(&scene.background_hex, [0.95, 0.93, 0.90]);
    let bg = bg_f.map(|c| (c * 255.0).round() as u8);
    let mut fb = Framebuffer::new(scene.width_px, scene.height_px, bg)?;
    let cam = CameraBasis::from_camera(&scene.camera, scene.width_px, scene.height_px);

    if let Some(terrain) = &scene.terrain {
        let fog_rgb = parse_hex_rgb_f32(&terrain.atmosphere.fog_hex, bg_f);
        let fog = if terrain.atmosphere.fog_density > 0.0 {
            Some((fog_rgb, terrain.atmosphere.fog_density))
        } else {
            None
        };
        let mesh = terrain.build_terrain_mesh();
        for tri in (0..mesh.positions.len()).step_by(3) {
            if tri + 2 >= mesh.positions.len() {
                break;
            }
            let p0 = mesh.positions[tri];
            let p1 = mesh.positions[tri + 1];
            let p2 = mesh.positions[tri + 2];
            let n = vec3_norm([
                mesh.normals[tri][0] + mesh.normals[tri + 1][0] + mesh.normals[tri + 2][0],
                mesh.normals[tri][1] + mesh.normals[tri + 1][1] + mesh.normals[tri + 2][1],
                mesh.normals[tri][2] + mesh.normals[tri + 1][2] + mesh.normals[tri + 2][2],
            ]);
            let cols = [mesh.colors[tri], mesh.colors[tri + 1], mesh.colors[tri + 2]];
            fb.shade_colored_triangle(&cam, [p0, p1, p2], n, cols, &scene.lights, fog);
        }
    }

    let mut tracks_by_asset: BTreeMap<&str, Vec<&SceneNodeTrack>> = BTreeMap::new();
    for track in &scene.tracks {
        tracks_by_asset
            .entry(track.asset_id.as_str())
            .or_default()
            .push(track);
    }

    for asset in &scene.assets {
        let (texture, map) = prepare_spec_texture(&asset.spec, asset.texture_png.as_deref())?;

        let mut pos = asset.position;
        let mut rot = asset.rotation_deg;
        let mut scale = asset.scale;
        if let Some(asset_tracks) = tracks_by_asset.get(asset.asset_id.as_str()) {
            for track in asset_tracks {
                let sampled = sample_scene_track(&track.keyframes, frame);
                match track.path {
                    SceneTrackPath::Position => pos = sampled,
                    SceneTrackPath::Rotation => rot = sampled,
                    SceneTrackPath::Scale => scale = sampled,
                }
            }
        }
        let world_mat = local_yxz_matrix(pos, rot, scale);
        let (clip, time_secs, loop_clip) = match &asset.animation {
            Some(binding) => {
                let elapsed_frames = (frame - binding.start_frame).max(0) as f32;
                let secs = (elapsed_frames / scene.fps as f32) * binding.speed;
                (Some(binding.clip.as_str()), secs, binding.loop_clip)
            }
            None => (None, 0.0, false),
        };
        render_spec_into_fb(
            &mut fb,
            &cam,
            &asset.spec,
            &map,
            &texture,
            &world_mat,
            clip,
            time_secs,
            loop_clip,
            &scene.lights,
        );
    }

    encode_rgb_png(scene.width_px, scene.height_px, &fb.rgb)
        .map_err(|e| PapercraftRenderError::Png(e.to_string()))
}

/// Configuration for [`PapercraftRenderer`] implementing Slate's [`Renderer`] port.
#[derive(Clone, Debug)]
pub struct PapercraftRenderConfig {
    pub background_hex: String,
    pub max_render_frames: u32,
}

impl Default for PapercraftRenderConfig {
    fn default() -> Self {
        Self {
            background_hex: "#F4EFE6".to_string(),
            max_render_frames: 7200,
        }
    }
}

/// Native Rust Papercraft [`Renderer`] port adapter — replaces Blender!
///
/// Renders [`RenderRequest`] scenes into real PNG frames directly in Rust and
/// returns a content-addressed [`FrameManifest`]. Optionally registers custom
/// Papercraft specs by `object_id` so placed objects render with full folded
/// paper meshes, UV textures, and animation clips.
#[derive(Clone, Debug, Default)]
pub struct PapercraftRenderer {
    pub config: PapercraftRenderConfig,
    pub asset_specs: BTreeMap<String, (PapercraftSpec, Option<Vec<u8>>)>,
}

impl PapercraftRenderer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_asset(
        mut self,
        object_id: impl Into<String>,
        spec: PapercraftSpec,
        texture_png: Option<Vec<u8>>,
    ) -> Self {
        self.asset_specs
            .insert(object_id.into(), (spec, texture_png));
        self
    }

    fn build_scene_from_request(&self, request: &RenderRequest) -> PapercraftScene {
        let mut assets = Vec::new();
        for obj in &request.scene.objects {
            let (spec, tex) = match self.asset_specs.get(&obj.object_id) {
                Some((spec, tex)) => (spec.clone(), tex.clone()),
                None => {
                    let mut palette = BTreeMap::new();
                    palette.insert(
                        "BODY".to_string(),
                        crate::papercraft::spec::Paint {
                            color: "#8A9AB0".to_string(),
                            paint: "Folded craft paper".to_string(),
                        },
                    );
                    (
                        PapercraftSpec {
                            title: obj.object_id.clone(),
                            style: "Papercraft".to_string(),
                            design: None,
                            palette,
                            parts: vec![crate::papercraft::spec::Part {
                                name: "Root".to_string(),
                                parent: None,
                                shape: Shape::Box,
                                size: [0.5, 0.5, 0.5],
                                pivot: [0.0, 0.0, 0.0],
                                rotation: [0.0, 0.0, 0.0],
                                uv_island: "BODY".to_string(),
                                rim_island: None,
                                role: "prop".to_string(),
                                paint: "Paper".to_string(),
                                rim_paint: None,
                                anchor: 0.5,
                                profile: Vec::new(),
                            }],
                            clips: Vec::new(),
                        },
                        None,
                    )
                }
            };
            let clip = spec.available_clips().first().cloned().map(|c| {
                crate::papercraft::scene::AssetAnimationBinding {
                    clip: c,
                    start_frame: i64::from(request.frame_range.start()),
                    speed: 1.0,
                    loop_clip: true,
                }
            });
            assets.push(crate::papercraft::scene::PlacedAsset {
                asset_id: obj.object_id.clone(),
                role: "object".to_string(),
                spec,
                texture_png: tex,
                position: obj.position,
                rotation_deg: obj.rotation_euler,
                scale: obj.scale,
                animation: clip,
            });
        }
        if assets.is_empty() {
            let mut palette = BTreeMap::new();
            palette.insert(
                "STAGE".to_string(),
                crate::papercraft::spec::Paint {
                    color: "#D8CFC0".to_string(),
                    paint: "Matte paper floor".to_string(),
                },
            );
            assets.push(crate::papercraft::scene::PlacedAsset {
                asset_id: "stage".to_string(),
                role: "environment".to_string(),
                spec: PapercraftSpec {
                    title: "Stage".to_string(),
                    style: "Papercraft".to_string(),
                    design: None,
                    palette,
                    parts: vec![crate::papercraft::spec::Part {
                        name: "Floor".to_string(),
                        parent: None,
                        shape: Shape::Box,
                        size: [2.0, 0.1, 2.0],
                        pivot: [0.0, -0.5, 0.0],
                        rotation: [0.0, 0.0, 0.0],
                        uv_island: "STAGE".to_string(),
                        rim_island: None,
                        role: "environment".to_string(),
                        paint: "Paper stage".to_string(),
                        rim_paint: None,
                        anchor: 0.5,
                        profile: Vec::new(),
                    }],
                    clips: Vec::new(),
                },
                texture_png: None,
                position: [0.0, 0.0, 0.0],
                rotation_deg: [0.0, 0.0, 0.0],
                scale: [1.0, 1.0, 1.0],
                animation: None,
            });
        }

        PapercraftScene {
            scene_id: request.scene.scene_id.clone(),
            fps: request.fps.value(),
            frame_start: i64::from(request.frame_range.start()),
            frame_end: i64::from(request.frame_range.end()),
            width_px: request.width,
            height_px: request.height,
            background_hex: self.config.background_hex.clone(),
            camera: SceneCamera {
                position: request.camera.position,
                target: request.camera.look_at,
                lens_mm: request.camera.lens_mm,
                sensor_width_mm: 36.0,
                clip_start: 0.05,
                clip_end: 200.0,
            },
            lights: vec![SceneLight {
                light_id: "key".to_string(),
                kind: SceneLightKind::Directional,
                position: [0.6, 0.85, 0.7],
                color_hex: "#FFF9F0".to_string(),
                intensity: 1.15,
            }],
            assets,
            tracks: Vec::new(),
            terrain: None,
        }
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[allow(async_fn_in_trait)]
impl Renderer for PapercraftRenderer {
    async fn render(&self, request: RenderRequest) -> Result<FrameManifest, RenderDiagnostic> {
        if request.cancellation.is_cancelled() {
            return Err(RenderDiagnostic {
                request_key: request.request_key.clone(),
                frame_range: request.frame_range,
                kind: RenderDiagnosticKind::ProcessFailed,
                message: "papercraft render cancelled".to_string(),
                retryable: false,
                stderr_tail: String::new(),
            });
        }
        if let Err(e) = validate_duration(request.frame_range.len(), request.fps) {
            return Err(RenderDiagnostic {
                request_key: request.request_key.clone(),
                frame_range: request.frame_range,
                kind: RenderDiagnosticKind::InvalidScene,
                message: format!("frame range exceeds duration bound: {e}"),
                retryable: false,
                stderr_tail: String::new(),
            });
        }
        if request.frame_range.len() > self.config.max_render_frames {
            return Err(RenderDiagnostic {
                request_key: request.request_key.clone(),
                frame_range: request.frame_range,
                kind: RenderDiagnosticKind::InvalidScene,
                message: format!(
                    "frame range {} exceeds max_render_frames {}",
                    request.frame_range.len(),
                    self.config.max_render_frames
                ),
                retryable: false,
                stderr_tail: String::new(),
            });
        }

        let scene = self.build_scene_from_request(&request);
        let stage = StageId::new(PAPERCRAFT_RENDER_STAGE.to_string()).expect("valid stage id");
        let mut frames = Vec::with_capacity(request.frame_range.len() as usize);
        for frame_index in request.frame_range.start()..request.frame_range.end() {
            if request.cancellation.is_cancelled() {
                return Err(RenderDiagnostic {
                    request_key: request.request_key.clone(),
                    frame_range: request.frame_range,
                    kind: RenderDiagnosticKind::ProcessFailed,
                    message: format!("papercraft render cancelled at frame {frame_index}"),
                    retryable: false,
                    stderr_tail: String::new(),
                });
            }
            let png = render_scene_frame(&scene, i64::from(frame_index)).map_err(|e| {
                RenderDiagnostic {
                    request_key: request.request_key.clone(),
                    frame_range: request.frame_range,
                    kind: RenderDiagnosticKind::InvalidScene,
                    message: format!("papercraft frame {frame_index} failed: {e}"),
                    retryable: false,
                    stderr_tail: String::new(),
                }
            })?;
            let hash = ContentHash::new(sha256_hex(&png)).expect("valid sha256");
            frames.push(FrameRecord {
                frame_index,
                artifact_ref: ArtifactRef {
                    hash,
                    size_bytes: png.len() as u64,
                    media_type: "image/png".to_string(),
                    producing_stage: stage.clone(),
                },
            });
        }

        Ok(FrameManifest {
            request_key: request.request_key.clone(),
            frame_range: request.frame_range,
            frames,
            renderer_version: PAPERCRAFT_RENDERER_VERSION.to_string(),
        })
    }
}

/// Resumable frame-by-frame [`FrameRangeRenderer`] backed by a
/// [`PapercraftScene`] so [`crate::ResumableShotRenderer`] can render
/// Papercraft scenes with crash recovery and selective re-rendering.
#[derive(Clone, Debug)]
pub struct PapercraftShotFrameRenderer {
    scene: Arc<PapercraftScene>,
}

impl PapercraftShotFrameRenderer {
    pub fn new(scene: PapercraftScene) -> Self {
        Self {
            scene: Arc::new(scene),
        }
    }
}

#[allow(async_fn_in_trait)]
impl FrameRangeRenderer for PapercraftShotFrameRenderer {
    async fn render_frame(
        &self,
        spec: &ShotRenderSpec,
        frame_index: u32,
    ) -> Result<Vec<u8>, FrameRenderError> {
        let mut scene = (*self.scene).clone();
        scene.width_px = spec.width;
        scene.height_px = spec.height;
        scene.fps = spec.fps.value();
        render_scene_frame(&scene, i64::from(frame_index))
            .map_err(|e| FrameRenderError::non_retryable(e.to_string()))
    }
}
