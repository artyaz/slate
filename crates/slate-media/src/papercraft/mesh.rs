//! Procedural mesh generation, flex morph evaluation, and hierarchical forward
//! kinematics for Papercraft models.

use crate::papercraft::spec::{PapercraftSpec, Part, Shape, UvMap, Vec3};
use std::collections::HashMap;
use std::f32::consts::TAU;

/// Triangle-soup mesh with explicit flat/folded normals and atlas UVs.
#[derive(Clone, Debug, Default)]
pub struct Mesh {
    pub positions: Vec<Vec3>,
    pub normals: Vec<Vec3>,
    pub uvs: Vec<[f32; 2]>,
}

type Rect = [f32; 4];
type Vertex = (Vec3, [f32; 2]);

fn sub(a: Vec3, b: Vec3) -> Vec3 {
    std::array::from_fn(|i| a[i] - b[i])
}

impl Mesh {
    /// Separate vertices at folds preserve cut paper edges and UV seams.
    fn tri(&mut self, [x, y, r, b]: Rect, points: [Vertex; 3]) {
        let [a1, a2, a3] = sub(points[1].0, points[0].0);
        let [b1, b2, b3] = sub(points[2].0, points[0].0);
        let n = [a2 * b3 - a3 * b2, a3 * b1 - a1 * b3, a1 * b2 - a2 * b1];
        let length = n.iter().map(|v| v * v).sum::<f32>().sqrt();
        let normal = n.map(|v| v / length);
        for (p, [u, v]) in points {
            self.positions.push(p);
            self.normals.push(normal);
            self.uvs.push([
                x + (r - x) * (0.025 + 0.95 * u),
                y + (b - y) * (0.06 + 0.88 * v),
            ]);
        }
    }

    /// Revolve a radius/height profile; longitudinal seam faces -Z.
    fn band(&mut self, rect: Rect, sides: usize, from: [f32; 2], to: [f32; 2]) {
        let point = |i: usize, [r, y]: [f32; 2], v: f32| {
            let u = i as f32 / sides as f32;
            let (s, c) = ((u - 0.5) * TAU).sin_cos();
            ([r * s, y, r * c], [u, v])
        };
        for i in 0..sides {
            let a = point(i, from, 1.0);
            let b = point(i + 1, from, 1.0);
            let c = point(i + 1, to, 0.0);
            let d = point(i, to, 0.0);
            self.tri(rect, [a, b, c]);
            self.tri(rect, [a, c, d]);
        }
    }

    fn cap(&mut self, rect: Rect, sides: usize, r: f32, y: f32, top: bool) {
        let point = |i: usize| {
            let (s, c) = (TAU * i as f32 / sides as f32).sin_cos();
            ([r * s, y, r * c], [0.5 + 0.5 * s, 0.5 + 0.5 * c])
        };
        for i in 0..sides {
            let mut verts = [([0.0, y, 0.0], [0.5, 0.5]), point(i), point(i + 1)];
            if !top {
                verts.swap(1, 2);
            }
            self.tri(rect, verts);
        }
    }

    fn panel(&mut self, rect: Rect, [a, b, c, d]: [Vec3; 4]) {
        let [a, b, c, d] = [
            (a, [0.0, 1.0]),
            (b, [1.0, 1.0]),
            (c, [1.0, 0.0]),
            (d, [0.0, 0.0]),
        ];
        self.tri(rect, [a, b, c]);
        self.tri(rect, [a, c, d]);
    }

    fn loft(&mut self, rect: Rect, [w, h, d]: Vec3, rows: &[[f32; 5]]) {
        const N: usize = 16;
        let point = |i: usize, [y, sx, sz, x, z]: [f32; 5], cap: bool| {
            let u = i as f32 / N as f32;
            let (sin, cos) = ((u - 0.5) * TAU).sin_cos();
            let uv = if cap {
                [0.5 + 0.5 * sin, 0.5 + 0.5 * cos]
            } else {
                [u, 1.0 - y]
            };
            (
                [(x + sx * sin * 0.5) * w, y * h, (z + sz * cos * 0.5) * d],
                uv,
            )
        };
        for i in 0..N {
            for pair in rows.windows(2) {
                let a = point(i, pair[0], false);
                let b = point(i + 1, pair[0], false);
                let c = point(i + 1, pair[1], false);
                let e = point(i, pair[1], false);
                self.tri(rect, [a, b, c]);
                self.tri(rect, [a, c, e]);
            }
            for (row, top) in [(rows[0], false), (rows[rows.len() - 1], true)] {
                let center = ([w * row[3], h * row[0], d * row[4]], [0.5, 0.5]);
                let mut tri = [center, point(i, row, true), point(i + 1, row, true)];
                if !top {
                    tri.swap(1, 2);
                }
                self.tri(rect, tri);
            }
        }
    }

    fn card(&mut self, rect: Rect, w: f32, h: f32, leaf: bool) {
        let rows: &[(f32, f32)] = if leaf {
            &[
                (0.0, 0.0),
                (0.35, 0.21),
                (0.5, 0.46),
                (0.34, 0.73),
                (0.0, 1.0),
            ]
        } else {
            &[
                (0.16, 0.0),
                (0.405, 0.33),
                (0.5, 0.64),
                (0.37, 0.9),
                (0.15, 1.0),
            ]
        };
        let point = |x: f32, y: f32| ([x * w, y * h, 0.0], [x + 0.5, 1.0 - y]);
        for pair in rows.windows(2) {
            let (x, y) = pair[0];
            let (s, t) = pair[1];
            let (a, b, c, d) = (point(-x, y), point(x, y), point(s, t), point(-s, t));
            if x > 0.0 {
                self.tri(rect, [a, b, c]);
            }
            if s > 0.0 {
                self.tri(rect, [a, c, d]);
            }
        }
    }
}

/// Build the local-space mesh for one non-joint [`Part`].
pub fn build_part_mesh(p: &Part, map: &UvMap) -> Mesh {
    let mut m = Mesh::default();
    let [base, h, r] = p.size;
    let rect = map[&p.uv_island].map(|v| v as f32);
    match p.shape {
        Shape::Joint => return m,
        Shape::Loft => m.loft(rect, p.size, &p.profile),
        Shape::Oval | Shape::Capsule => {
            let end = if p.shape == Shape::Oval {
                0.5
            } else {
                (0.5 * base.min(r) / h).min(0.45)
            };
            let mut rows = Vec::new();
            for i in 0..=4 {
                let angle = i as f32 * TAU / 16.0;
                let radius = angle.sin().max(0.08);
                rows.push([end * (1.0 - angle.cos()), radius, radius, 0.0, 0.0]);
            }
            for i in (0..if p.shape == Shape::Oval { 4 } else { 5 }).rev() {
                let mut row = rows[i];
                row[0] = 1.0 - row[0];
                rows.push(row);
            }
            m.loft(rect, p.size, &rows)
        }
        Shape::Petal | Shape::Leaf => m.card(rect, base, h, p.shape == Shape::Leaf),
        Shape::Card | Shape::Box => {
            let x = base / 2.0;
            let z = if p.shape == Shape::Card { 0.0 } else { r / 2.0 };
            let [a, b, c, d] = [[-x, 0.0, z], [x, 0.0, z], [x, h, z], [-x, h, z]];
            m.panel(rect, [a, b, c, d]);
            if p.shape == Shape::Box {
                let [e, f, g, k] = [[-x, 0.0, -z], [x, 0.0, -z], [x, h, -z], [-x, h, -z]];
                for face in [
                    [f, e, k, g],
                    [e, a, d, k],
                    [b, f, g, c],
                    [d, c, g, k],
                    [e, f, b, a],
                ] {
                    m.panel(rect, face);
                }
            }
        }
        Shape::Pot => {
            let rim =
                map[p.rim_island.as_ref().expect("validated pot rim_island")].map(|v| v as f32);
            let edge = [base + (r - base) * 0.86, 0.86 * h];
            m.band(rect, 16, [base, 0.0], edge);
            m.cap(rect, 16, base, 0.0, false);
            let lip = [
                edge,
                [1.055 * r, 0.86 * h],
                [1.055 * r, h],
                [0.94 * r, h],
                [0.87 * r, 0.77 * h],
            ];
            for section in lip.windows(2) {
                m.band(rim, 16, section[0], section[1]);
            }
        }
        shape => {
            let sides = match shape {
                Shape::Soil => 16,
                Shape::Center => 12,
                _ => 8,
            };
            let start = if shape == Shape::Stem {
                -0.5 * base
            } else {
                0.0
            };
            m.band(rect, sides, [base, start], [r, h]);
            m.cap(rect, sides, base, start, false);
            m.cap(rect, sides, r, h, true);
        }
    }
    for v in &mut m.positions {
        v[1] -= p.anchor * h;
    }
    m
}

/// Apply local flex morph weights (`[lift, drop, close]`) in-place to a mesh
/// for `oval`, `capsule`, or `loft` parts, matching the GLB morph targets.
pub fn apply_flex_morph(mesh: &mut Mesh, part: &Part, weights: [f32; 3]) {
    if !matches!(part.shape, Shape::Oval | Shape::Capsule | Shape::Loft) {
        return;
    }
    if weights.iter().all(|w| w.abs() < 1e-6) {
        return;
    }
    let [w, h, _] = part.size;
    for (pos, norm) in mesh.positions.iter_mut().zip(&mut mesh.normals) {
        let [x, y, _] = *pos;
        let side = (2.0 * x / w).clamp(-1.0, 1.0);
        let d_lift = 0.32 * h * side * side;
        let d_drop = -0.32 * h * side * side;
        let d_close = -0.94 * (y + (part.anchor - 0.5) * h);
        pos[1] += weights[0] * d_lift + weights[1] * d_drop + weights[2] * d_close;

        let mut n = *norm;
        for (mode, &weight) in weights.iter().enumerate() {
            if weight.abs() < 1e-6 {
                continue;
            }
            let mut v = *norm;
            if mode == 2 {
                v[1] /= 0.06;
            } else if x.abs() < 0.5 * w {
                let slope = 2.56 * h * x / (w * w);
                v[0] -= norm[1] * if mode == 0 { slope } else { -slope };
            }
            let len = v.iter().map(|c| c * c).sum::<f32>().sqrt();
            if len > 1e-6 {
                for i in 0..3 {
                    n[i] += weight * (v[i] / len - norm[i]);
                }
            }
        }
        let nlen = n.iter().map(|c| c * c).sum::<f32>().sqrt();
        if nlen > 1e-6 {
            *norm = n.map(|c| c / nlen);
        }
    }
}

/// 4x4 row-major matrix in `f32`.
pub type Mat4 = [[f32; 4]; 4];

pub fn mat4_identity() -> Mat4 {
    [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ]
}

pub fn mat4_mul(a: &Mat4, b: &Mat4) -> Mat4 {
    let mut out = [[0.0f32; 4]; 4];
    for i in 0..4 {
        for j in 0..4 {
            out[i][j] = (0..4).map(|k| a[i][k] * b[k][j]).sum();
        }
    }
    out
}

pub fn mat4_transform_point(m: &Mat4, p: Vec3) -> Vec3 {
    [
        m[0][0] * p[0] + m[0][1] * p[1] + m[0][2] * p[2] + m[0][3],
        m[1][0] * p[0] + m[1][1] * p[1] + m[1][2] * p[2] + m[1][3],
        m[2][0] * p[0] + m[2][1] * p[1] + m[2][2] * p[2] + m[2][3],
    ]
}

pub fn mat4_transform_normal(m: &Mat4, n: Vec3) -> Vec3 {
    let v = [
        m[0][0] * n[0] + m[0][1] * n[1] + m[0][2] * n[2],
        m[1][0] * n[0] + m[1][1] * n[1] + m[1][2] * n[2],
        m[2][0] * n[0] + m[2][1] * n[1] + m[2][2] * n[2],
    ];
    let len = v.iter().map(|c| c * c).sum::<f32>().sqrt();
    if len > 1e-6 {
        v.map(|c| c / len)
    } else {
        [0.0, 1.0, 0.0]
    }
}

/// Build local `T(pivot) * Ry(y) * Rx(x) * Rz(z) * S(scale)` matching
/// `papercraft-gen`'s Y-X-Z Euler degree convention.
pub fn local_yxz_matrix(translation: Vec3, rotation_deg: Vec3, scale: Vec3) -> Mat4 {
    let (sx, cx) = rotation_deg[0].to_radians().sin_cos();
    let (sy, cy) = rotation_deg[1].to_radians().sin_cos();
    let (sz, cz) = rotation_deg[2].to_radians().sin_cos();
    let rx = [[1.0, 0.0, 0.0], [0.0, cx, -sx], [0.0, sx, cx]];
    let ry = [[cy, 0.0, sy], [0.0, 1.0, 0.0], [-sy, 0.0, cy]];
    let rz = [[cz, -sz, 0.0], [sz, cz, 0.0], [0.0, 0.0, 1.0]];
    let mul3 = |a: &[[f32; 3]; 3], b: &[[f32; 3]; 3]| -> [[f32; 3]; 3] {
        let mut o = [[0.0f32; 3]; 3];
        for i in 0..3 {
            for j in 0..3 {
                o[i][j] = (0..3).map(|k| a[i][k] * b[k][j]).sum();
            }
        }
        o
    };
    let r = mul3(&ry, &mul3(&rx, &rz));
    [
        [
            r[0][0] * scale[0],
            r[0][1] * scale[1],
            r[0][2] * scale[2],
            translation[0],
        ],
        [
            r[1][0] * scale[0],
            r[1][1] * scale[1],
            r[1][2] * scale[2],
            translation[1],
        ],
        [
            r[2][0] * scale[0],
            r[2][1] * scale[1],
            r[2][2] * scale[2],
            translation[2],
        ],
        [0.0, 0.0, 0.0, 1.0],
    ]
}

/// Evaluated world transform and flex weights for one part at one instant.
#[derive(Clone, Debug)]
pub struct EvaluatedPartTransform {
    pub part_index: usize,
    pub world_matrix: Mat4,
    pub flex_weights: [f32; 3],
}

fn sample_keys(keys: &[[f32; 4]], t: f32) -> [f32; 3] {
    if keys.is_empty() {
        return [0.0; 3];
    }
    if t <= keys[0][0] {
        return [keys[0][1], keys[0][2], keys[0][3]];
    }
    let last = keys[keys.len() - 1];
    if t >= last[0] {
        return [last[1], last[2], last[3]];
    }
    for pair in keys.windows(2) {
        let a = pair[0];
        let b = pair[1];
        if t <= b[0] {
            let span = (b[0] - a[0]).max(1e-6);
            let f = ((t - a[0]) / span).clamp(0.0, 1.0);
            return [
                a[1] + (b[1] - a[1]) * f,
                a[2] + (b[2] - a[2]) * f,
                a[3] + (b[3] - a[3]) * f,
            ];
        }
    }
    [last[1], last[2], last[3]]
}

/// Evaluate hierarchical world transforms and local flex weights for every
/// part in `spec` at time `time_secs` for the selected `active_clip` (or rest
/// pose if `None`).
pub fn evaluate_part_transforms(
    spec: &PapercraftSpec,
    active_clip: Option<&str>,
    time_secs: f32,
    loop_clip: bool,
) -> Vec<EvaluatedPartTransform> {
    let mut local_trans: Vec<Vec3> = spec.parts.iter().map(|p| p.pivot).collect();
    let mut local_rot: Vec<Vec3> = spec.parts.iter().map(|p| p.rotation).collect();
    let mut local_scale: Vec<Vec3> = vec![[1.0, 1.0, 1.0]; spec.parts.len()];
    let mut flex_weights: Vec<[f32; 3]> = vec![[0.0; 3]; spec.parts.len()];

    if let Some(clip_name) = active_clip {
        match clip_name {
            "Sway_Idle" => {
                let duration = 4.0f32;
                let t = (time_secs.rem_euclid(duration)) / duration;
                for (i, p) in spec.parts.iter().enumerate() {
                    if !matches!(p.shape, Shape::Stem | Shape::Leaf) {
                        continue;
                    }
                    let stem = p
                        .name
                        .split('_')
                        .nth(1)
                        .and_then(|n| n.parse::<f32>().ok())
                        .unwrap_or(i as f32);
                    let level = p
                        .name
                        .split('_')
                        .next_back()
                        .and_then(|n| n.parse::<f32>().ok())
                        .unwrap_or(0.0);
                    let phase = TAU * t + stem * 1.21 - level * 0.42;
                    let amp = if p.shape == Shape::Leaf {
                        6.0
                    } else {
                        1.6 + level * 0.45
                    };
                    local_rot[i][0] += amp * 0.65 * (phase + 1.1).sin();
                    local_rot[i][2] += amp * phase.sin();
                }
            }
            "Bloom_Open" => {
                let duration = 2.5f32;
                let clamped = if loop_clip {
                    time_secs.rem_euclid(duration)
                } else {
                    time_secs.clamp(0.0, duration)
                };
                let t = clamped / duration;
                let smooth = t * t * (3.0 - 2.0 * t);
                for (i, p) in spec.parts.iter().enumerate() {
                    if p.shape == Shape::Petal {
                        local_rot[i][0] *= smooth;
                    }
                }
            }
            custom_name => {
                if let Some(clip) = spec.clips.iter().find(|c| c.name == custom_name) {
                    let effective_loop = loop_clip || clip.repeat;
                    let t = if effective_loop && clip.duration > 0.0 {
                        time_secs.rem_euclid(clip.duration)
                    } else {
                        time_secs.clamp(0.0, clip.duration)
                    };
                    for track in &clip.tracks {
                        if let Some(idx) = spec.parts.iter().position(|p| p.name == track.part) {
                            let val = sample_keys(&track.keys, t);
                            match track.path.as_str() {
                                "rotation" => {
                                    for a in 0..3 {
                                        local_rot[idx][a] += val[a];
                                    }
                                }
                                "translation" => {
                                    for a in 0..3 {
                                        local_trans[idx][a] += val[a];
                                    }
                                }
                                "scale" => {
                                    local_scale[idx] = val;
                                }
                                "flex" => {
                                    flex_weights[idx] = val;
                                }
                                _ => {}
                            }
                        }
                    }
                }
            }
        }
    }

    let name_to_idx: HashMap<&str, usize> = spec
        .parts
        .iter()
        .enumerate()
        .map(|(i, p)| (p.name.as_str(), i))
        .collect();
    let local_mats: Vec<Mat4> = (0..spec.parts.len())
        .map(|i| local_yxz_matrix(local_trans[i], local_rot[i], local_scale[i]))
        .collect();
    let mut world_mats: Vec<Option<Mat4>> = vec![None; spec.parts.len()];

    fn compute_world(
        idx: usize,
        parts: &[Part],
        name_to_idx: &HashMap<&str, usize>,
        local_mats: &[Mat4],
        world_mats: &mut [Option<Mat4>],
        depth: usize,
    ) -> Mat4 {
        if let Some(m) = world_mats[idx] {
            return m;
        }
        if depth > 128 {
            return local_mats[idx];
        }
        let world = match parts[idx]
            .parent
            .as_deref()
            .and_then(|parent| name_to_idx.get(parent).copied())
        {
            Some(p_idx) => {
                let pm =
                    compute_world(p_idx, parts, name_to_idx, local_mats, world_mats, depth + 1);
                mat4_mul(&pm, &local_mats[idx])
            }
            None => local_mats[idx],
        };
        world_mats[idx] = Some(world);
        world
    }

    (0..spec.parts.len())
        .map(|i| {
            let world_matrix = compute_world(
                i,
                &spec.parts,
                &name_to_idx,
                &local_mats,
                &mut world_mats,
                0,
            );
            EvaluatedPartTransform {
                part_index: i,
                world_matrix,
                flex_weights: flex_weights[i],
            }
        })
        .collect()
}
