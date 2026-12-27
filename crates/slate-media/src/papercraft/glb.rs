//! glTF 2.0 binary (`.glb`) packer for Papercraft specs, embedding geometry,
//! double-sided PBR paper material, PNG texture, morph targets (`Lift`, `Drop`,
//! `Close`), custom clips, and automatic plant clips (`Sway_Idle`, `Bloom_Open`).

use crate::papercraft::mesh::{self, Mesh};
use crate::papercraft::spec::{Clip, PapercraftError, PapercraftSpec, Part, Shape, UvMap, Vec3};
use serde_json::{json, Value};
use std::f32::consts::TAU;

type Quat = [f32; 4];

fn rotation([x, y, z]: Vec3) -> Quat {
    let (a, b) = (x.to_radians() * 0.5).sin_cos();
    let (c, d) = (y.to_radians() * 0.5).sin_cos();
    let (e, f) = (z.to_radians() * 0.5).sin_cos();
    let q = [
        a * d * f + b * c * e,
        b * c * f - a * d * e,
        b * d * e - a * c * f,
        b * d * f + a * c * e,
    ];
    let norm = q.iter().map(|v| v * v).sum::<f32>().sqrt();
    q.map(|v| v / norm)
}

#[derive(Default)]
struct Buffer {
    data: Vec<u8>,
    views: Vec<Value>,
    accessors: Vec<Value>,
}

impl Buffer {
    fn view(&mut self, bytes: &[u8], vertex: bool) -> usize {
        let offset = self.data.len();
        self.data.extend(bytes);
        self.data.resize(self.data.len().next_multiple_of(4), 0);
        let mut view = json!({"buffer": 0, "byteOffset": offset, "byteLength": bytes.len()});
        if vertex {
            view["target"] = json!(34962);
        }
        self.views.push(view);
        self.views.len() - 1
    }

    fn floats<const N: usize>(&mut self, values: &[[f32; N]], vertex: bool, bounds: bool) -> usize {
        let kind = match N {
            1 => "SCALAR",
            2 => "VEC2",
            3 => "VEC3",
            4 => "VEC4",
            _ => unreachable!(),
        };
        let bytes: Vec<_> = values
            .iter()
            .flatten()
            .flat_map(|x| x.to_le_bytes())
            .collect();
        let view = self.view(&bytes, vertex);
        let mut accessor = json!({
            "bufferView": view,
            "componentType": 5126,
            "count": values.len(),
            "type": kind
        });
        if bounds && !values.is_empty() {
            let mut min = values[0];
            let mut max = min;
            for v in values {
                for i in 0..N {
                    min[i] = min[i].min(v[i]);
                    max[i] = max[i].max(v[i]);
                }
            }
            accessor["min"] = json!(&min[..]);
            accessor["max"] = json!(&max[..]);
        }
        self.accessors.push(accessor);
        self.accessors.len() - 1
    }

    fn clip(&mut self, parts: &[Part], clip: &Clip) -> Value {
        let mut channels = Vec::new();
        let mut samplers = Vec::new();
        for t in &clip.tracks {
            let node = parts.iter().position(|p| p.name == t.part).unwrap();
            let p = &parts[node];
            let time: Vec<_> = t.keys.iter().map(|k| [k[0]]).collect();
            let input = self.floats(&time, false, true);
            let add =
                |k: &[f32; 4], base: Vec3| -> Vec3 { std::array::from_fn(|i| base[i] + k[i + 1]) };
            let output = match t.path.as_str() {
                "rotation" => self.floats(
                    &t.keys
                        .iter()
                        .map(|k| rotation(add(k, p.rotation)))
                        .collect::<Vec<_>>(),
                    false,
                    false,
                ),
                "flex" => self.floats(
                    &t.keys
                        .iter()
                        .flat_map(|k| k[1..].iter().map(|v| [*v]))
                        .collect::<Vec<_>>(),
                    false,
                    false,
                ),
                _ => {
                    let base = if t.path == "translation" {
                        p.pivot
                    } else {
                        [0.0; 3]
                    };
                    self.floats(
                        &t.keys.iter().map(|k| add(k, base)).collect::<Vec<_>>(),
                        false,
                        false,
                    )
                }
            };
            let path = if t.path == "flex" {
                "weights"
            } else {
                t.path.as_str()
            };
            channels.push(json!({
                "sampler": samplers.len(),
                "target": {"node": node, "path": path}
            }));
            samplers.push(json!({
                "input": input,
                "output": output,
                "interpolation": "LINEAR"
            }));
        }
        json!({
            "name": clip.name,
            "channels": channels,
            "samplers": samplers,
            "extras": {"loop": clip.repeat}
        })
    }

    fn flex(&mut self, mesh: &Mesh, part: &Part, doc: &mut Value) {
        let [w, h, _] = part.size;
        let mut targets = Vec::new();
        for mode in 0..3 {
            let deform = |[x, y, _]: Vec3| {
                let side = (2.0 * x / w).clamp(-1.0, 1.0);
                let delta = match mode {
                    0 => 0.32 * h * side * side,
                    1 => -0.32 * h * side * side,
                    _ => -0.94 * (y + (part.anchor - 0.5) * h),
                };
                [0.0, delta, 0.0]
            };
            let offsets: Vec<_> = mesh.positions.iter().copied().map(deform).collect();
            let normals: Vec<_> = mesh
                .positions
                .iter()
                .zip(&mesh.normals)
                .map(|(p, n)| {
                    let mut v = *n;
                    if mode == 2 {
                        v[1] /= 0.06;
                    } else if p[0].abs() < 0.5 * w {
                        let slope = 2.56 * h * p[0] / (w * w);
                        v[0] -= n[1] * if mode == 0 { slope } else { -slope };
                    }
                    let length = v.iter().map(|x| x * x).sum::<f32>().sqrt();
                    std::array::from_fn::<_, 3, _>(|i| v[i] / length - n[i])
                })
                .collect();
            targets.push(json!({
                "POSITION": self.floats(&offsets, true, true),
                "NORMAL": self.floats(&normals, true, false)
            }));
        }
        doc["primitives"][0]["targets"] = json!(targets);
        doc["weights"] = json!([0, 0, 0]);
        doc["extras"] = json!({"targetNames": ["Lift", "Drop", "Close"]});
    }

    fn animation(&mut self, parts: &[Part], bloom: bool) -> Value {
        let (name, duration, frames) = if bloom {
            ("Bloom_Open", 2.5f32, 60usize)
        } else {
            ("Sway_Idle", 4.0f32, 96usize)
        };
        let times: Vec<_> = (0..=frames)
            .map(|k| [k as f32 * duration / frames as f32])
            .collect();
        let input = self.floats(&times, false, true);
        let mut channels = Vec::new();
        let mut samplers = Vec::new();
        for (i, p) in parts.iter().enumerate() {
            if !(if bloom {
                p.shape == Shape::Petal
            } else {
                matches!(p.shape, Shape::Stem | Shape::Leaf)
            }) {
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
            let mut keys = Vec::new();
            for k in 0..=frames {
                let t = k as f32 / frames as f32;
                let mut angles = p.rotation;
                if bloom {
                    angles[0] *= t * t * (3.0 - 2.0 * t);
                } else {
                    let phase = TAU * (t % 1.0) + stem * 1.21 - level * 0.42;
                    let amp = if p.shape == Shape::Leaf {
                        6.0
                    } else {
                        1.6 + level * 0.45
                    };
                    angles[0] += amp * 0.65 * (phase + 1.1).sin();
                    angles[2] += amp * phase.sin();
                }
                keys.push(rotation(angles));
            }
            let output = self.floats(&keys, false, false);
            channels.push(json!({
                "sampler": samplers.len(),
                "target": {"node": i, "path": "rotation"}
            }));
            samplers.push(json!({
                "input": input,
                "output": output,
                "interpolation": "LINEAR"
            }));
        }
        json!({"name": name, "channels": channels, "samplers": samplers})
    }
}

/// Pack a validated [`PapercraftSpec`], its [`UvMap`], and PNG texture bytes
/// into a glTF 2.0 binary (`.glb`).
pub fn pack(spec: &PapercraftSpec, map: &UvMap, png: &[u8]) -> Result<Vec<u8>, PapercraftError> {
    let mut buffer = Buffer::default();
    let image = buffer.view(png, false);
    let mut nodes = Vec::new();
    let mut meshes = Vec::new();
    let mut root = 0usize;
    for (i, p) in spec.parts.iter().enumerate() {
        let mut node = json!({
            "name": p.name,
            "translation": p.pivot,
            "rotation": rotation(p.rotation)
        });
        if p.shape != Shape::Joint {
            let m = mesh::build_part_mesh(p, map);
            if m.normals.iter().flatten().any(|n| !n.is_finite()) {
                return Err(PapercraftError::Geometry(format!(
                    "Degenerate geometry on {}",
                    p.name
                )));
            }
            let pos = buffer.floats(&m.positions, true, true);
            let normal = buffer.floats(&m.normals, true, false);
            let uv = buffer.floats(&m.uvs, true, false);
            let mut mesh_doc = json!({
                "name": p.name,
                "primitives": [{
                    "attributes": {"POSITION": pos, "NORMAL": normal, "TEXCOORD_0": uv},
                    "material": 0
                }]
            });
            if spec
                .clips
                .iter()
                .flat_map(|c| &c.tracks)
                .any(|t| t.part == p.name && t.path == "flex")
            {
                buffer.flex(&m, p, &mut mesh_doc);
            }
            node["mesh"] = json!(meshes.len());
            meshes.push(mesh_doc);
        }
        if p.parent.is_none() {
            root = i;
        }
        let children: Vec<_> = spec
            .parts
            .iter()
            .enumerate()
            .filter(|(_, c)| c.parent.as_ref() == Some(&p.name))
            .map(|(child_idx, _)| child_idx)
            .collect();
        if !children.is_empty() {
            node["children"] = json!(children);
        }
        nodes.push(node);
    }
    let mut animations = Vec::new();
    if spec
        .parts
        .iter()
        .any(|p| matches!(p.shape, Shape::Stem | Shape::Leaf))
    {
        animations.push(buffer.animation(&spec.parts, false));
    }
    if spec.parts.iter().any(|p| p.shape == Shape::Petal) {
        animations.push(buffer.animation(&spec.parts, true));
    }
    for clip in &spec.clips {
        animations.push(buffer.clip(&spec.parts, clip));
    }
    let mut doc = json!({
        "asset": {"version": "2.0", "generator": "slate-papercraft"},
        "scene": 0,
        "scenes": [{"nodes": [root]}],
        "nodes": nodes,
        "meshes": meshes,
        "materials": [{
            "name": "Paper",
            "doubleSided": true,
            "pbrMetallicRoughness": {
                "baseColorTexture": {"index": 0},
                "metallicFactor": 0,
                "roughnessFactor": 1
            }
        }],
        "textures": [{"source": 0, "sampler": 0}],
        "samplers": [{"magFilter": 9729, "minFilter": 9987, "wrapS": 33071, "wrapT": 33071}],
        "images": [{"bufferView": image, "mimeType": "image/png"}],
        "buffers": [{"byteLength": buffer.data.len()}],
        "bufferViews": buffer.views,
        "accessors": buffer.accessors
    });
    if !animations.is_empty() {
        doc["animations"] = json!(animations);
    }
    let mut json_bytes = serde_json::to_vec(&doc)
        .map_err(|e| PapercraftError::Serialization(format!("GLB JSON serialize failed: {e}")))?;
    json_bytes.resize(json_bytes.len().next_multiple_of(4), b' ');
    let total = u32::try_from(28 + json_bytes.len() + buffer.data.len())
        .map_err(|_| PapercraftError::Serialization("GLB exceeds 4 GiB".to_string()))?;
    let mut glb = Vec::with_capacity(total as usize);
    glb.extend(b"glTF");
    glb.extend(2u32.to_le_bytes());
    glb.extend(total.to_le_bytes());
    for (tag, bytes) in [(b"JSON", json_bytes), (b"BIN\0", buffer.data)] {
        glb.extend((bytes.len() as u32).to_le_bytes());
        glb.extend(tag);
        glb.extend(bytes);
    }
    Ok(glb)
}
