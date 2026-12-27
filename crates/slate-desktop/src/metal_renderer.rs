//! Native Metal GPU 3D scene & video frame renderer for Slate Studio.
//!
//! Uses Slate's real 3D engine (8,005-vertex sculpted portrait + 52 ARKit
//! facial blend shapes, procedural 3D hair curls, pattern-compiled cloth-sim
//! wardrobe garments, anatomical sculpted body, articulated hands & shoes,
//! locomotion, braking stops, procedural terrain, water, and cinematography)
//! via the headless zero-Chromium `metal-scene-bridge.mjs` geometry evaluator,
//! streaming world-space triangle buffers directly into Apple Metal (`wgpu`
//! `Backends::METAL`) for lightning-fast hardware rasterization into GPUI
//! `RenderImage` buffers and direct FFmpeg VideoToolbox MP4 export.

#![forbid(unsafe_code)]

use crate::telemetry::{resolve_scene_and_shot, CompiledTimeline};
use bytemuck::{Pod, Zeroable};
use gpui::RenderImage;
use image::{Frame, RgbaImage};
use slate_app::web_studio::{MovieDocument, MovieShot, PapercraftObjectRecord, StudioProject};
use slate_media::papercraft::mesh::{
    apply_flex_morph, build_part_mesh, evaluate_part_transforms, local_yxz_matrix, mat4_mul,
    mat4_transform_normal, mat4_transform_point,
};
use slate_media::papercraft::Shape;
use slate_media::{PapercraftSpec, UvMap};
use smallvec::smallvec;
use std::collections::BTreeMap;
use std::io::{BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::Arc;
use std::time::Instant;

const BRIDGE_MAGIC: u32 = 0x534C_4D31; // "SLM1"
const BRIDGE_HEADER_BYTES: usize = 16 + 42 * 4; // 184 bytes

/// One lit 3D triangle vertex uploaded to Metal (`wgpu`) or rasterized on CPU.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct SceneVertex {
    pub pos: [f32; 3],
    pub normal: [f32; 3],
    pub color: [f32; 3],
    pub emissive: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
struct CameraUniform {
    view_proj: [[f32; 4]; 4],
    camera_pos: [f32; 4],
    key_dir: [f32; 4],
    key_color: [f32; 4],
    rim_dir: [f32; 4],
    rim_color: [f32; 4],
    sky_top: [f32; 4],
    sky_horizon: [f32; 4],
    fog_params: [f32; 4], // [density, start, end, unused]
}

const WGSL_SHADER: &str = r#"
struct CameraUniform {
    view_proj: mat4x4<f32>,
    camera_pos: vec4<f32>,
    key_dir: vec4<f32>,
    key_color: vec4<f32>,
    rim_dir: vec4<f32>,
    rim_color: vec4<f32>,
    sky_top: vec4<f32>,
    sky_horizon: vec4<f32>,
    fog_params: vec4<f32>,
};

@group(0) @binding(0)
var<uniform> cam: CameraUniform;

struct VsIn {
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) color: vec3<f32>,
    @location(3) emissive: f32,
};

struct VsOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) world_pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) color: vec3<f32>,
    @location(3) emissive: f32,
};

@vertex
fn vs_main(v: VsIn) -> VsOut {
    var out: VsOut;
    out.clip_pos = cam.view_proj * vec4<f32>(v.pos, 1.0);
    out.world_pos = v.pos;
    out.normal = v.normal;
    out.color = v.color;
    out.emissive = v.emissive;
    return out;
}

fn aces_tonemap(x: vec3<f32>) -> vec3<f32> {
    let a = 2.51;
    let b = 0.03;
    let c = 2.43;
    let d = 0.59;
    let e = 0.14;
    return clamp((x * (a * x + b)) / (x * (c * x + d) + e), vec3<f32>(0.0), vec3<f32>(1.0));
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let n = normalize(in.normal);
    let view_vec = cam.camera_pos.xyz - in.world_pos;
    let dist = length(view_vec);
    let v = view_vec / max(dist, 0.0001);

    // Double-sided tactile shading for paper, cloth, hair strands & foliage
    let nf = select(-n, n, dot(n, v) >= 0.0);

    // Hemisphere ambient fill (sky zenith + warm ground bounce)
    let hemi = clamp(nf.y * 0.5 + 0.5, 0.0, 1.0);
    let ambient = mix(cam.sky_horizon.xyz * 0.44 + vec3<f32>(0.08, 0.07, 0.06), cam.sky_top.xyz * 0.52 + vec3<f32>(0.18, 0.19, 0.22), hemi);

    // Soft wrapped key directional light + subtle cloth/hair specular sheen
    let key_l = normalize(cam.key_dir.xyz);
    let ndl = clamp((dot(nf, key_l) + 0.24) / 1.24, 0.0, 1.0);
    let half_v = normalize(key_l + v);
    let spec = pow(max(dot(nf, half_v), 0.0), 22.0) * 0.14;
    let key_light = cam.key_color.xyz * (ndl * 0.94 + spec);

    // Rim separation light
    let rim_l = normalize(cam.rim_dir.xyz);
    let rim_ndl = max(dot(nf, rim_l), 0.0);
    let fresnel = pow(1.0 - max(dot(nf, v), 0.0), 2.5);
    let rim_light = cam.rim_color.xyz * (rim_ndl * 0.34 + fresnel * 0.38);

    // Subtle ground contact occlusion
    let contact_ao = mix(0.78, 1.0, clamp(in.world_pos.y * 1.1, 0.0, 1.0));

    var lit = in.color * (ambient + key_light + rim_light) * contact_ao + in.color * in.emissive;

    // Atmospheric distance fog
    let fog_t = clamp((dist - cam.fog_params.y) / max(cam.fog_params.z - cam.fog_params.y, 1.0), 0.0, 1.0);
    let fog_amt = clamp(fog_t * cam.fog_params.x, 0.0, 0.85);
    lit = mix(lit, cam.sky_horizon.xyz, fog_amt);

    let mapped = aces_tonemap(lit);
    let srgb = pow(mapped, vec3<f32>(1.0 / 2.2));
    return vec4<f32>(srgb, 1.0);
}
"#;

/// Rendered video frame ready for zero-reencode GPUI Metal presentation.
#[derive(Clone)]
pub struct RenderedFrame {
    pub frame_index: u32,
    pub width: u32,
    pub height: u32,
    pub bgra: Arc<Vec<u8>>,
    pub image: Arc<RenderImage>,
    pub render_ms: f32,
    pub lens_mm: f32,
    pub shot_title: String,
    pub triangle_count: usize,
    pub backend_label: &'static str,
}

impl std::fmt::Debug for RenderedFrame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RenderedFrame")
            .field("frame_index", &self.frame_index)
            .field("width", &self.width)
            .field("height", &self.height)
            .field("triangles", &self.triangle_count)
            .field("render_ms", &self.render_ms)
            .field("backend_label", &self.backend_label)
            .finish()
    }
}

/// Persistent headless Node.js worker running Slate's real 3D character, hair,
/// cloth-sim wardrobe, terrain, water, and cinematography engine (zero Chromium).
struct SceneEngineBridge {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl SceneEngineBridge {
    fn spawn(repo_root: &Path) -> Option<Self> {
        let candidates = [
            repo_root.join("viewer/papercraft/tools/metal-scene-bridge.mjs"),
            repo_root.join("engine/papercraft/tools/metal-scene-bridge.mjs"),
        ];
        let script = candidates.into_iter().find(|p| p.is_file())?;
        let mut child = Command::new("node")
            .arg(&script)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let stdin = child.stdin.take()?;
        let stdout = BufReader::new(child.stdout.take()?);
        Some(Self {
            child,
            stdin,
            stdout,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn evaluate_frame(
        &mut self,
        project: &StudioProject,
        scene: &slate_app::web_studio::MovieScene,
        shot: &MovieShot,
        fps: u32,
        local_frame: u32,
        width: u32,
        height: u32,
    ) -> Option<CompiledFrameScene> {
        let cache_key = format!(
            "{}:{}:{}:{}",
            project.id, project.updated_at, scene.id, shot.id
        );
        let req = serde_json::json!({
            "project": project,
            "scene": scene,
            "shot": shot,
            "fps": fps,
            "local_frame": local_frame,
            "width": width,
            "height": height,
            "cache_key": cache_key,
        });
        let mut line = serde_json::to_string(&req).ok()?;
        line.push('\n');
        self.stdin.write_all(line.as_bytes()).ok()?;
        self.stdin.flush().ok()?;

        let mut header = [0u8; BRIDGE_HEADER_BYTES];
        self.stdout.read_exact(&mut header).ok()?;
        let magic = u32::from_le_bytes(header[0..4].try_into().ok()?);
        let status = u32::from_le_bytes(header[4..8].try_into().ok()?);
        let vcount = u32::from_le_bytes(header[8..12].try_into().ok()?) as usize;
        if magic != BRIDGE_MAGIC || status != 0 {
            return None;
        }

        let mut off = 16usize;
        let read_f32 = |h: &[u8], o: &mut usize| -> f32 {
            let v = f32::from_le_bytes([h[*o], h[*o + 1], h[*o + 2], h[*o + 3]]);
            *o += 4;
            v
        };
        let mut vp = [[0.0f32; 4]; 4];
        for col in &mut vp {
            for cell in col.iter_mut() {
                *cell = read_f32(&header, &mut off);
            }
        }
        let cam_pos = [
            read_f32(&header, &mut off),
            read_f32(&header, &mut off),
            read_f32(&header, &mut off),
        ];
        let lens_mm = read_f32(&header, &mut off);
        let bg_rgb = [
            read_f32(&header, &mut off),
            read_f32(&header, &mut off),
            read_f32(&header, &mut off),
        ];
        let sky_top = [
            read_f32(&header, &mut off),
            read_f32(&header, &mut off),
            read_f32(&header, &mut off),
        ];
        let key_dir = [
            read_f32(&header, &mut off),
            read_f32(&header, &mut off),
            read_f32(&header, &mut off),
        ];
        let key_color = [
            read_f32(&header, &mut off),
            read_f32(&header, &mut off),
            read_f32(&header, &mut off),
        ];
        let rim_dir = [
            read_f32(&header, &mut off),
            read_f32(&header, &mut off),
            read_f32(&header, &mut off),
        ];
        let rim_color = [
            read_f32(&header, &mut off),
            read_f32(&header, &mut off),
            read_f32(&header, &mut off),
        ];
        let fog_density = read_f32(&header, &mut off);
        let fog_start = read_f32(&header, &mut off);
        let fog_end = read_f32(&header, &mut off);
        let _is_night = read_f32(&header, &mut off);

        let vert_bytes = vcount.checked_mul(std::mem::size_of::<SceneVertex>())?;
        let mut raw_verts = vec![0u8; vert_bytes];
        if vert_bytes > 0 {
            self.stdout.read_exact(&mut raw_verts).ok()?;
        }
        let mut vertices: Vec<SceneVertex> = bytemuck::cast_slice(&raw_verts).to_vec();

        // Append animated Papercraft props (built directly in native Rust from spec_json)
        let time_secs = local_frame as f32 / fps.max(1) as f32;
        for placement in &shot.prop_placements {
            let Some(obj) = project.objects.iter().find(|o| o.id == placement.object_id) else {
                continue;
            };
            let mut pos = placement.position;
            let mut rot = placement.rotation_deg;
            if let Some(choreo) = &shot.choreography {
                if let Some(track) = choreo
                    .prop_tracks
                    .iter()
                    .find(|pt| pt.prop_id == placement.object_id)
                {
                    if let Some((p, r)) = sample_prop_track(&track.keyframes, local_frame) {
                        pos = p;
                        rot = r;
                    }
                }
            }
            if let Some(terrain) = &scene.terrain {
                if pos[1].abs() < 0.05 {
                    pos[1] += terrain.height_at(pos[0], pos[2]);
                }
            }
            append_papercraft_object(
                &mut vertices,
                obj,
                pos,
                rot,
                placement.scale,
                placement.active_clip.as_deref(),
                time_secs,
            );
        }

        let uniform = CameraUniform {
            view_proj: vp,
            camera_pos: [cam_pos[0], cam_pos[1], cam_pos[2], 1.0],
            key_dir: [key_dir[0], key_dir[1], key_dir[2], 0.0],
            key_color: [key_color[0], key_color[1], key_color[2], 1.0],
            rim_dir: [rim_dir[0], rim_dir[1], rim_dir[2], 0.0],
            rim_color: [rim_color[0], rim_color[1], rim_color[2], 1.0],
            sky_top: [sky_top[0], sky_top[1], sky_top[2], 1.0],
            sky_horizon: [bg_rgb[0], bg_rgb[1], bg_rgb[2], 1.0],
            fog_params: [fog_density, fog_start, fog_end, 0.0],
        };

        Some(CompiledFrameScene {
            vertices,
            uniform,
            bg_rgb,
            lens_mm,
            shot_title: shot.title.clone(),
        })
    }
}

impl Drop for SceneEngineBridge {
    fn drop(&mut self) {
        let _ = self.stdin.write_all(b"{\"cmd\":\"quit\"}\n");
        let _ = self.stdin.flush();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct GpuPipelineState {
    device: wgpu::Device,
    queue: wgpu::Queue,
    pipeline: wgpu::RenderPipeline,
    uniform_buffer: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    backend_label: &'static str,
    adapter_name: String,
    cached_target: Option<GpuRenderTarget>,
}

struct GpuRenderTarget {
    width: u32,
    height: u32,
    padded_bytes_per_row: u32,
    color_tex: wgpu::Texture,
    color_view: wgpu::TextureView,
    depth_view: wgpu::TextureView,
    staging_buf: wgpu::Buffer,
}

/// Hardware Apple Metal (`wgpu`) 3D renderer driven by Slate's real character,
/// hair, cloth-simulation wardrobe, terrain, water, and cinematography engine.
pub struct MetalRenderer {
    gpu: Option<GpuPipelineState>,
    bridge: Option<SceneEngineBridge>,
    repo_root: PathBuf,
}

impl Default for MetalRenderer {
    fn default() -> Self {
        Self::new(slate_app::web_studio::resolve_repo_root())
    }
}

impl MetalRenderer {
    pub fn new(repo_root: PathBuf) -> Self {
        let gpu = pollster::block_on(init_wgpu_pipeline());
        let bridge = SceneEngineBridge::spawn(&repo_root);
        Self {
            gpu,
            bridge,
            repo_root,
        }
    }

    pub fn backend_summary(&self) -> String {
        match &self.gpu {
            Some(g) => format!("{} ({})", g.backend_label, g.adapter_name),
            None => "Rust CPU Rasterizer".to_string(),
        }
    }

    pub fn backend_label(&self) -> &'static str {
        self.gpu
            .as_ref()
            .map_or("CPU Fallback", |g| g.backend_label)
    }

    /// Render global frame `frame_index` of `movie` at `width x height`.
    pub fn render_movie_frame(
        &mut self,
        project: &StudioProject,
        movie: &MovieDocument,
        timeline: &CompiledTimeline,
        frame_index: u32,
        width: u32,
        height: u32,
    ) -> RenderedFrame {
        let start = Instant::now();
        let w = width.clamp(160, 1920);
        let h = height.clamp(90, 1080);

        let compiled = self.compile_frame(project, movie, timeline, frame_index, w, h);
        let triangle_count = compiled.vertices.len() / 3;
        let bgra = match self.gpu.as_mut() {
            Some(gpu) => render_wgpu(gpu, &compiled, w, h),
            None => render_cpu_fallback(&compiled, w, h),
        };
        let render_ms = start.elapsed().as_secs_f32() * 1000.0;
        let bgra_arc = Arc::new(bgra);
        let image = bgra_to_render_image(w, h, &bgra_arc);
        RenderedFrame {
            frame_index,
            width: w,
            height: h,
            bgra: bgra_arc,
            image,
            render_ms,
            lens_mm: compiled.lens_mm,
            shot_title: compiled.shot_title,
            triangle_count,
            backend_label: self.backend_label(),
        }
    }

    fn compile_frame(
        &mut self,
        project: &StudioProject,
        movie: &MovieDocument,
        timeline: &CompiledTimeline,
        frame_index: u32,
        width: u32,
        height: u32,
    ) -> CompiledFrameScene {
        let Some((flat, local_frame)) = timeline.locate_frame(frame_index) else {
            return empty_scene(width, height);
        };
        let Some((scene, shot)) = resolve_scene_and_shot(movie, flat) else {
            return empty_scene(width, height);
        };

        // Always prefer Slate's real 3D engine (sculpted portrait, hair, cloth wardrobe, terrain)
        if self.bridge.is_none() {
            self.bridge = SceneEngineBridge::spawn(&self.repo_root);
        }
        if let Some(bridge) = self.bridge.as_mut() {
            if let Some(frame_scene) = bridge.evaluate_frame(
                project,
                scene,
                shot,
                movie.fps.max(1),
                local_frame,
                width,
                height,
            ) {
                return frame_scene;
            }
            // Restart worker once if it died unexpectedly
            self.bridge = SceneEngineBridge::spawn(&self.repo_root);
            if let Some(bridge) = self.bridge.as_mut() {
                if let Some(frame_scene) = bridge.evaluate_frame(
                    project,
                    scene,
                    shot,
                    movie.fps.max(1),
                    local_frame,
                    width,
                    height,
                ) {
                    return frame_scene;
                }
            }
        }

        // Minimal fallback if Node.js is unavailable on host: terrain + props only (no stickmen!)
        fallback_terrain_and_props(
            project,
            scene,
            shot,
            movie.fps.max(1),
            local_frame,
            width,
            height,
        )
    }
}

fn bgra_to_render_image(width: u32, height: u32, bgra: &[u8]) -> Arc<RenderImage> {
    let img_buf = RgbaImage::from_raw(width, height, bgra.to_vec())
        .unwrap_or_else(|| RgbaImage::new(width, height));
    Arc::new(RenderImage::new(smallvec![Frame::new(img_buf)]))
}

async fn init_wgpu_pipeline() -> Option<GpuPipelineState> {
    #[cfg(target_os = "macos")]
    let backends = wgpu::Backends::METAL;
    #[cfg(not(target_os = "macos"))]
    let backends = wgpu::Backends::VULKAN | wgpu::Backends::METAL;

    let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
        backends,
        ..Default::default()
    });
    let adapter = instance
        .request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: None,
            force_fallback_adapter: false,
        })
        .await?;

    let info = adapter.get_info();
    let backend_label = match info.backend {
        wgpu::Backend::Metal => "Apple Metal",
        wgpu::Backend::Vulkan => "Vulkan GPU",
        wgpu::Backend::Dx12 => "DirectX 12",
        _ => "GPU",
    };

    let (device, queue) = adapter
        .request_device(
            &wgpu::DeviceDescriptor {
                label: Some("slate-metal-3d-device"),
                required_features: wgpu::Features::empty(),
                required_limits: wgpu::Limits::downlevel_defaults()
                    .using_resolution(adapter.limits()),
                memory_hints: wgpu::MemoryHints::Performance,
            },
            None,
        )
        .await
        .ok()?;

    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("slate-metal-shader"),
        source: wgpu::ShaderSource::Wgsl(WGSL_SHADER.into()),
    });

    let uniform_buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("slate-camera-uniform"),
        size: std::mem::size_of::<CameraUniform>() as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });

    let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("slate-camera-bgl"),
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        }],
    });

    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("slate-camera-bg"),
        layout: &bgl,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: uniform_buffer.as_entire_binding(),
        }],
    });

    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("slate-3d-layout"),
        bind_group_layouts: &[&bgl],
        push_constant_ranges: &[],
    });

    let vertex_layout = wgpu::VertexBufferLayout {
        array_stride: std::mem::size_of::<SceneVertex>() as wgpu::BufferAddress,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &[
            wgpu::VertexAttribute {
                offset: 0,
                shader_location: 0,
                format: wgpu::VertexFormat::Float32x3,
            },
            wgpu::VertexAttribute {
                offset: 12,
                shader_location: 1,
                format: wgpu::VertexFormat::Float32x3,
            },
            wgpu::VertexAttribute {
                offset: 24,
                shader_location: 2,
                format: wgpu::VertexFormat::Float32x3,
            },
            wgpu::VertexAttribute {
                offset: 36,
                shader_location: 3,
                format: wgpu::VertexFormat::Float32,
            },
        ],
    };

    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("slate-metal-pipeline"),
        layout: Some(&pipeline_layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            buffers: &[vertex_layout],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_main"),
            targets: &[Some(wgpu::ColorTargetState {
                format: wgpu::TextureFormat::Bgra8Unorm,
                blend: Some(wgpu::BlendState::REPLACE),
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        }),
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            strip_index_format: None,
            front_face: wgpu::FrontFace::Ccw,
            cull_mode: None,
            unclipped_depth: false,
            polygon_mode: wgpu::PolygonMode::Fill,
            conservative: false,
        },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: wgpu::TextureFormat::Depth32Float,
            depth_write_enabled: true,
            depth_compare: wgpu::CompareFunction::Less,
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        }),
        multisample: wgpu::MultisampleState::default(),
        multiview: None,
        cache: None,
    });

    Some(GpuPipelineState {
        device,
        queue,
        pipeline,
        uniform_buffer,
        bind_group,
        backend_label,
        adapter_name: info.name,
        cached_target: None,
    })
}

fn ensure_render_target(gpu: &mut GpuPipelineState, width: u32, height: u32) {
    let needs_recreate = gpu
        .cached_target
        .as_ref()
        .is_none_or(|t| t.width != width || t.height != height);
    if !needs_recreate {
        return;
    }
    let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let unpadded = width * 4;
    let padded_bytes_per_row = unpadded.div_ceil(align) * align;

    let color_tex = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("slate-frame-color"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Bgra8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let color_view = color_tex.create_view(&wgpu::TextureViewDescriptor::default());

    let depth_tex = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("slate-frame-depth"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Depth32Float,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let depth_view = depth_tex.create_view(&wgpu::TextureViewDescriptor::default());

    let staging_buf = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("slate-frame-readback"),
        size: u64::from(padded_bytes_per_row) * u64::from(height),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });

    gpu.cached_target = Some(GpuRenderTarget {
        width,
        height,
        padded_bytes_per_row,
        color_tex,
        color_view,
        depth_view,
        staging_buf,
    });
}

fn render_wgpu(
    gpu: &mut GpuPipelineState,
    scene: &CompiledFrameScene,
    width: u32,
    height: u32,
) -> Vec<u8> {
    ensure_render_target(gpu, width, height);
    gpu.queue
        .write_buffer(&gpu.uniform_buffer, 0, bytemuck::bytes_of(&scene.uniform));

    let vbuf = if scene.vertices.is_empty() {
        None
    } else {
        let bytes = bytemuck::cast_slice(&scene.vertices);
        let buf = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("slate-frame-verts"),
            size: bytes.len() as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        gpu.queue.write_buffer(&buf, 0, bytes);
        Some(buf)
    };

    let target = gpu
        .cached_target
        .as_ref()
        .expect("render target initialized");
    let mut encoder = gpu
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("slate-metal-frame-encoder"),
        });

    {
        let mut rpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("slate-3d-pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &target.color_view,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color {
                        r: f64::from(scene.bg_rgb[0].powf(1.0 / 2.2)),
                        g: f64::from(scene.bg_rgb[1].powf(1.0 / 2.2)),
                        b: f64::from(scene.bg_rgb[2].powf(1.0 / 2.2)),
                        a: 1.0,
                    }),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &target.depth_view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Discard,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
        });

        if let Some(vb) = &vbuf {
            rpass.set_pipeline(&gpu.pipeline);
            rpass.set_bind_group(0, &gpu.bind_group, &[]);
            rpass.set_vertex_buffer(0, vb.slice(..));
            rpass.draw(0..scene.vertices.len() as u32, 0..1);
        }
    }

    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: &target.color_tex,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &target.staging_buf,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(target.padded_bytes_per_row),
                rows_per_image: Some(height),
            },
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );

    gpu.queue.submit(std::iter::once(encoder.finish()));

    let slice = target.staging_buf.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |res| {
        let _ = tx.send(res);
    });
    gpu.device.poll(wgpu::Maintain::Wait);
    let mut out = vec![0u8; (width * height * 4) as usize];
    if rx.recv().ok().and_then(Result::ok).is_some() {
        let mapped = slice.get_mapped_range();
        let row_bytes = (width * 4) as usize;
        let stride = target.padded_bytes_per_row as usize;
        for y in 0..height as usize {
            let src_start = y * stride;
            let dst_start = y * row_bytes;
            out[dst_start..dst_start + row_bytes]
                .copy_from_slice(&mapped[src_start..src_start + row_bytes]);
        }
        drop(mapped);
        target.staging_buf.unmap();
    }
    out
}

// ============================================================================
// Pure-Rust CPU Fallback (headless CI only when no GPU adapter is available)
// ============================================================================

fn render_cpu_fallback(scene: &CompiledFrameScene, width: u32, height: u32) -> Vec<u8> {
    let w = width as usize;
    let h = height as usize;
    let mut bgra = vec![0u8; w * h * 4];
    let mut depth = vec![f32::INFINITY; w * h];

    for y in 0..h {
        let fy = y as f32 / h.max(1) as f32;
        let r = lerp(scene.uniform.sky_top[0], scene.uniform.sky_horizon[0], fy);
        let g = lerp(scene.uniform.sky_top[1], scene.uniform.sky_horizon[1], fy);
        let b = lerp(scene.uniform.sky_top[2], scene.uniform.sky_horizon[2], fy);
        let rb = (r.clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0) as u8;
        let gb = (g.clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0) as u8;
        let bb = (b.clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0) as u8;
        for x in 0..w {
            let idx = (y * w + x) * 4;
            bgra[idx] = bb;
            bgra[idx + 1] = gb;
            bgra[idx + 2] = rb;
            bgra[idx + 3] = 255;
        }
    }

    let vp = scene.uniform.view_proj;
    let cam_pos = [
        scene.uniform.camera_pos[0],
        scene.uniform.camera_pos[1],
        scene.uniform.camera_pos[2],
    ];
    let key_dir = v3_norm([
        scene.uniform.key_dir[0],
        scene.uniform.key_dir[1],
        scene.uniform.key_dir[2],
    ]);
    let rim_dir = v3_norm([
        scene.uniform.rim_dir[0],
        scene.uniform.rim_dir[1],
        scene.uniform.rim_dir[2],
    ]);

    for tri in scene.vertices.as_chunks::<3>().0 {
        let mut sc = [[0.0f32; 3]; 3];
        let mut behind = false;
        for (i, v) in tri.iter().enumerate() {
            let c = mul_mat4_vec4(&vp, [v.pos[0], v.pos[1], v.pos[2], 1.0]);
            if c[3] <= 0.05 {
                behind = true;
                break;
            }
            let inv_w = 1.0 / c[3];
            sc[i] = [
                (c[0] * inv_w * 0.5 + 0.5) * w as f32,
                (0.5 - c[1] * inv_w * 0.5) * h as f32,
                c[2] * inv_w,
            ];
        }
        if behind {
            continue;
        }
        let min_x = sc[0][0].min(sc[1][0]).min(sc[2][0]).floor().max(0.0) as usize;
        let max_x = sc[0][0]
            .max(sc[1][0])
            .max(sc[2][0])
            .ceil()
            .min((w - 1) as f32) as usize;
        let min_y = sc[0][1].min(sc[1][1]).min(sc[2][1]).floor().max(0.0) as usize;
        let max_y = sc[0][1]
            .max(sc[1][1])
            .max(sc[2][1])
            .ceil()
            .min((h - 1) as f32) as usize;
        if min_x > max_x || min_y > max_y {
            continue;
        }
        let area = edge_fn(sc[0], sc[1], sc[2]);
        if area.abs() < 1e-4 {
            continue;
        }
        let inv_area = 1.0 / area;

        let center = [
            (tri[0].pos[0] + tri[1].pos[0] + tri[2].pos[0]) / 3.0,
            (tri[0].pos[1] + tri[1].pos[1] + tri[2].pos[1]) / 3.0,
            (tri[0].pos[2] + tri[1].pos[2] + tri[2].pos[2]) / 3.0,
        ];
        let mut n = v3_norm([
            tri[0].normal[0] + tri[1].normal[0] + tri[2].normal[0],
            tri[0].normal[1] + tri[1].normal[1] + tri[2].normal[1],
            tri[0].normal[2] + tri[1].normal[2] + tri[2].normal[2],
        ]);
        let view = v3_sub(cam_pos, center);
        let dist = v3_len(view).max(1e-4);
        let vdir = [view[0] / dist, view[1] / dist, view[2] / dist];
        if v3_dot(n, vdir) < 0.0 {
            n = [-n[0], -n[1], -n[2]];
        }
        let base_col = [
            (tri[0].color[0] + tri[1].color[0] + tri[2].color[0]) / 3.0,
            (tri[0].color[1] + tri[1].color[1] + tri[2].color[1]) / 3.0,
            (tri[0].color[2] + tri[1].color[2] + tri[2].color[2]) / 3.0,
        ];
        let emissive = (tri[0].emissive + tri[1].emissive + tri[2].emissive) / 3.0;
        let hemi = (n[1] * 0.5 + 0.5).clamp(0.0, 1.0);
        let ndl = ((v3_dot(n, key_dir) + 0.24) / 1.24).clamp(0.0, 1.0);
        let rim =
            v3_dot(n, rim_dir).max(0.0) * 0.34 + (1.0 - v3_dot(n, vdir).max(0.0)).powf(2.5) * 0.38;
        let ao = lerp(0.78, 1.0, (center[1] * 1.1).clamp(0.0, 1.0));
        let fog_t = ((dist - scene.uniform.fog_params[1])
            / (scene.uniform.fog_params[2] - scene.uniform.fog_params[1]).max(1.0))
        .clamp(0.0, 1.0);
        let fog_amt = (fog_t * scene.uniform.fog_params[0]).clamp(0.0, 0.85);

        let mut rgb_out = [0u8; 3];
        for c in 0..3 {
            let amb = lerp(
                scene.uniform.sky_horizon[c] * 0.44 + 0.07,
                scene.uniform.sky_top[c] * 0.52 + 0.19,
                hemi,
            );
            let light =
                amb + scene.uniform.key_color[c] * (ndl * 0.94) + scene.uniform.rim_color[c] * rim;
            let lit = base_col[c] * light * ao + base_col[c] * emissive;
            let fogged = lerp(lit, scene.uniform.sky_horizon[c], fog_amt);
            let mapped = aces_scalar(fogged);
            rgb_out[c] = (mapped.clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0) as u8;
        }

        for py in min_y..=max_y {
            let y_f = py as f32 + 0.5;
            for px in min_x..=max_x {
                let p = [px as f32 + 0.5, y_f, 0.0];
                let w0 = edge_fn(sc[1], sc[2], p) * inv_area;
                let w1 = edge_fn(sc[2], sc[0], p) * inv_area;
                let w2 = 1.0 - w0 - w1;
                if w0 < -1e-4 || w1 < -1e-4 || w2 < -1e-4 {
                    continue;
                }
                let z = w0 * sc[0][2] + w1 * sc[1][2] + w2 * sc[2][2];
                if !(0.0..=1.0).contains(&z) {
                    continue;
                }
                let pix = py * w + px;
                if z < depth[pix] {
                    depth[pix] = z;
                    let idx = pix * 4;
                    bgra[idx] = rgb_out[2];
                    bgra[idx + 1] = rgb_out[1];
                    bgra[idx + 2] = rgb_out[0];
                    bgra[idx + 3] = 255;
                }
            }
        }
    }

    bgra
}

fn edge_fn(a: [f32; 3], b: [f32; 3], c: [f32; 3]) -> f32 {
    (c[0] - a[0]) * (b[1] - a[1]) - (c[1] - a[1]) * (b[0] - a[0])
}

fn aces_scalar(x: f32) -> f32 {
    ((x * (2.51 * x + 0.03)) / (x * (2.43 * x + 0.59) + 0.14)).clamp(0.0, 1.0)
}

struct CompiledFrameScene {
    vertices: Vec<SceneVertex>,
    uniform: CameraUniform,
    bg_rgb: [f32; 3],
    lens_mm: f32,
    shot_title: String,
}

fn empty_scene(width: u32, height: u32) -> CompiledFrameScene {
    let aspect = (width as f32 / height.max(1) as f32).max(0.1);
    CompiledFrameScene {
        vertices: Vec::new(),
        uniform: CameraUniform {
            view_proj: build_view_proj([0.0, 2.4, 5.2], [0.0, 1.8, 0.0], 35.0, aspect, 0.1, 120.0),
            camera_pos: [0.0, 2.4, 5.2, 1.0],
            key_dir: [-0.45, 0.85, 0.55, 0.0],
            key_color: [1.05, 0.98, 0.90, 1.0],
            rim_dir: [0.4, 0.55, -0.75, 0.0],
            rim_color: [0.6, 0.78, 1.0, 1.0],
            sky_top: [0.07, 0.09, 0.14, 1.0],
            sky_horizon: [0.12, 0.15, 0.22, 1.0],
            fog_params: [0.22, 14.0, 60.0, 0.0],
        },
        bg_rgb: [0.09, 0.11, 0.16],
        lens_mm: 35.0,
        shot_title: "No Scene".to_string(),
    }
}

fn fallback_terrain_and_props(
    project: &StudioProject,
    scene: &slate_app::web_studio::MovieScene,
    shot: &MovieShot,
    fps: u32,
    local_frame: u32,
    width: u32,
    height: u32,
) -> CompiledFrameScene {
    let mut out = empty_scene(width, height);
    out.shot_title = shot.title.clone();
    let time_secs = local_frame as f32 / fps.max(1) as f32;
    if let Some(terrain) = &scene.terrain {
        let mesh = terrain.build_terrain_mesh();
        for i in (0..mesh.positions.len()).step_by(3) {
            if i + 2 >= mesh.positions.len() {
                break;
            }
            for k in 0..3 {
                out.vertices.push(SceneVertex {
                    pos: mesh.positions[i + k],
                    normal: mesh.normals[i + k],
                    color: mesh.colors[i + k],
                    emissive: 0.0,
                });
            }
        }
    }
    for placement in &shot.prop_placements {
        if let Some(obj) = project.objects.iter().find(|o| o.id == placement.object_id) {
            append_papercraft_object(
                &mut out.vertices,
                obj,
                placement.position,
                placement.rotation_deg,
                placement.scale,
                placement.active_clip.as_deref(),
                time_secs,
            );
        }
    }
    out
}

fn append_papercraft_object(
    out: &mut Vec<SceneVertex>,
    obj: &PapercraftObjectRecord,
    position: [f32; 3],
    rotation_deg: [f32; 3],
    scale: [f32; 3],
    active_clip: Option<&str>,
    time_secs: f32,
) {
    let Ok(spec) = serde_json::from_str::<PapercraftSpec>(&obj.spec_json) else {
        return;
    };
    let mut uv_map: UvMap = BTreeMap::new();
    for island in spec.palette.keys() {
        uv_map.insert(island.clone(), [0.0, 0.0, 1.0, 1.0]);
    }
    for part in &spec.parts {
        if !part.uv_island.is_empty() {
            uv_map
                .entry(part.uv_island.clone())
                .or_insert([0.0, 0.0, 1.0, 1.0]);
        }
        if let Some(rim) = &part.rim_island {
            if !rim.is_empty() {
                uv_map.entry(rim.clone()).or_insert([0.0, 0.0, 1.0, 1.0]);
            }
        }
    }
    let transforms = evaluate_part_transforms(&spec, active_clip, time_secs, true);
    let world_mat = local_yxz_matrix(position, rotation_deg, scale);

    for tf in transforms {
        let Some(part) = spec.parts.get(tf.part_index) else {
            continue;
        };
        if part.shape == Shape::Joint {
            continue;
        }
        let mut mesh = build_part_mesh(part, &uv_map);
        if tf.flex_weights.iter().any(|w| w.abs() > 1e-4) {
            apply_flex_morph(&mut mesh, part, tf.flex_weights);
        }
        let mat = mat4_mul(&world_mat, &tf.world_matrix);
        let col = spec
            .palette
            .get(&part.uv_island)
            .map(|p| parse_hex_linear(&p.color, [0.76, 0.68, 0.58]))
            .unwrap_or([0.76, 0.68, 0.58]);
        let is_glow = part.uv_island.to_ascii_uppercase().contains("GLOW")
            || part.paint.to_ascii_lowercase().contains("glow")
            || part.paint.to_ascii_lowercase().contains("lantern");
        let emissive = if is_glow { 0.85 } else { 0.0 };

        for i in (0..mesh.positions.len()).step_by(3) {
            if i + 2 >= mesh.positions.len() {
                break;
            }
            for k in 0..3 {
                let wp = mat4_transform_point(&mat, mesh.positions[i + k]);
                let wn = mat4_transform_normal(&mat, mesh.normals[i + k]);
                out.push(SceneVertex {
                    pos: wp,
                    normal: wn,
                    color: col,
                    emissive,
                });
            }
        }
    }
}

fn sample_prop_track(
    kfs: &[slate_media::PropKeyframe],
    local_frame: u32,
) -> Option<([f32; 3], [f32; 3])> {
    let f = i64::from(local_frame);
    if kfs.is_empty() {
        return None;
    }
    if f <= kfs[0].frame {
        return Some((kfs[0].position, kfs[0].rotation_deg));
    }
    let last = kfs.last()?;
    if f >= last.frame {
        return Some((last.position, last.rotation_deg));
    }
    for pair in kfs.windows(2) {
        let a = &pair[0];
        let b = &pair[1];
        if f >= a.frame && f <= b.frame {
            let u = (f - a.frame) as f32 / (b.frame - a.frame).max(1) as f32;
            return Some((
                [
                    lerp(a.position[0], b.position[0], u),
                    lerp(a.position[1], b.position[1], u),
                    lerp(a.position[2], b.position[2], u),
                ],
                [
                    lerp(a.rotation_deg[0], b.rotation_deg[0], u),
                    lerp(a.rotation_deg[1], b.rotation_deg[1], u),
                    lerp(a.rotation_deg[2], b.rotation_deg[2], u),
                ],
            ));
        }
    }
    None
}

/// Encode rendered Metal BGRA frames directly to an H.264 MP4 via `ffmpeg`
/// (uses Apple `h264_videotoolbox` on macOS, `libx264` elsewhere).
pub async fn export_frames_to_mp4(
    frames: &[RenderedFrame],
    fps: u32,
    output_path: &Path,
) -> Result<String, String> {
    use tokio::io::AsyncWriteExt;

    let first = frames
        .first()
        .ok_or_else(|| "Render the scene first before exporting MP4.".to_string())?;
    let w = first.width;
    let h = first.height;
    let fps_str = fps.max(1).to_string();
    let size_str = format!("{w}x{h}");

    if let Some(parent) = output_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }

    #[cfg(target_os = "macos")]
    let codec = "h264_videotoolbox";
    #[cfg(not(target_os = "macos"))]
    let codec = "libx264";

    let mut cmd = tokio::process::Command::new("ffmpeg");
    cmd.args([
        "-y",
        "-nostdin",
        "-f",
        "rawvideo",
        "-pix_fmt",
        "bgra",
        "-s",
        &size_str,
        "-r",
        &fps_str,
        "-i",
        "pipe:0",
        "-c:v",
        codec,
        "-pix_fmt",
        "yuv420p",
        "-movflags",
        "+faststart",
    ])
    .arg(output_path)
    .stdin(Stdio::piped())
    .stdout(Stdio::null())
    .stderr(Stdio::piped())
    .kill_on_drop(true);

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("failed to spawn ffmpeg ({e}); install with `brew install ffmpeg`"))?;

    if let Some(mut stdin) = child.stdin.take() {
        for frame in frames {
            stdin
                .write_all(&frame.bgra)
                .await
                .map_err(|e| format!("failed writing frame {}: {e}", frame.frame_index))?;
        }
        let _ = stdin.shutdown().await;
    }

    let out = child
        .wait_with_output()
        .await
        .map_err(|e| format!("ffmpeg wait failed: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let tail: String = err
            .lines()
            .rev()
            .take(3)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect::<Vec<_>>()
            .join(" | ");
        return Err(format!("ffmpeg exited {}: {tail}", out.status));
    }
    Ok(format!("Exported MP4 -> {}", output_path.display()))
}

// ============================================================================
// Linear Algebra & Color Helpers
// ============================================================================

fn build_view_proj(
    eye: [f32; 3],
    target: [f32; 3],
    lens_mm: f32,
    aspect: f32,
    near: f32,
    far: f32,
) -> [[f32; 4]; 4] {
    let f = v3_norm(v3_sub(target, eye));
    let world_up = if f[1].abs() > 0.98 {
        [0.0, 0.0, 1.0]
    } else {
        [0.0, 1.0, 0.0]
    };
    let r = v3_norm(v3_cross(f, world_up));
    let u = v3_cross(r, f);

    let view = [
        [r[0], u[0], -f[0], 0.0],
        [r[1], u[1], -f[1], 0.0],
        [r[2], u[2], -f[2], 0.0],
        [-v3_dot(r, eye), -v3_dot(u, eye), v3_dot(f, eye), 1.0],
    ];

    let hfov_tan = 18.0 / lens_mm.clamp(10.0, 250.0);
    let vfov_tan = (hfov_tan / aspect.max(0.1)).max(0.05);
    let fy = 1.0 / vfov_tan;
    let fx = fy / aspect.max(0.1);
    let range = far - near;

    let proj = [
        [fx, 0.0, 0.0, 0.0],
        [0.0, fy, 0.0, 0.0],
        [0.0, 0.0, -far / range, -1.0],
        [0.0, 0.0, -(far * near) / range, 0.0],
    ];

    mul_mat4(&proj, &view)
}

fn mul_mat4(a: &[[f32; 4]; 4], b: &[[f32; 4]; 4]) -> [[f32; 4]; 4] {
    let mut out = [[0.0; 4]; 4];
    for c in 0..4 {
        for r in 0..4 {
            out[c][r] =
                a[0][r] * b[c][0] + a[1][r] * b[c][1] + a[2][r] * b[c][2] + a[3][r] * b[c][3];
        }
    }
    out
}

fn mul_mat4_vec4(m: &[[f32; 4]; 4], v: [f32; 4]) -> [f32; 4] {
    [
        m[0][0] * v[0] + m[1][0] * v[1] + m[2][0] * v[2] + m[3][0] * v[3],
        m[0][1] * v[0] + m[1][1] * v[1] + m[2][1] * v[2] + m[3][1] * v[3],
        m[0][2] * v[0] + m[1][2] * v[1] + m[2][2] * v[2] + m[3][2] * v[3],
        m[0][3] * v[0] + m[1][3] * v[1] + m[2][3] * v[2] + m[3][3] * v[3],
    ]
}

fn parse_hex_linear(hex: &str, fallback: [f32; 3]) -> [f32; 3] {
    let c = hex.trim().trim_start_matches('#');
    if c.len() != 6 || !c.bytes().all(|b| b.is_ascii_hexdigit()) {
        return fallback;
    }
    match u32::from_str_radix(c, 16) {
        Ok(n) => {
            let b = n.to_be_bytes();
            [
                (f32::from(b[1]) / 255.0).powf(2.2),
                (f32::from(b[2]) / 255.0).powf(2.2),
                (f32::from(b[3]) / 255.0).powf(2.2),
            ]
        }
        Err(_) => fallback,
    }
}

fn v3_sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn v3_dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn v3_cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn v3_len(v: [f32; 3]) -> f32 {
    (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt()
}

fn v3_norm(v: [f32; 3]) -> [f32; 3] {
    let l = v3_len(v);
    if l > 1e-6 {
        [v[0] / l, v[1] / l, v[2] / l]
    } else {
        [0.0, 1.0, 0.0]
    }
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::telemetry::compile_timeline;
    use slate_app::config::Config;
    use slate_app::web_studio::{RuntimeAiConfig, StudioState};

    #[test]
    fn renders_real_sculpted_character_scene_with_zero_stickmen() {
        let dir = std::env::temp_dir().join(format!(
            "slate-desktop-real-render-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let cfg = Config::from_map(
            [
                ("SLATE_RUN_MODE".into(), "offline".into()),
                ("SLATE_STORAGE_DIR".into(), dir.display().to_string()),
            ]
            .into_iter()
            .collect(),
        )
        .unwrap();
        let repo_root = slate_app::web_studio::resolve_repo_root();
        let state = StudioState::open(
            dir.clone(),
            repo_root.clone(),
            RuntimeAiConfig::from_config(&cfg),
        )
        .unwrap();
        let db = state.db.read().unwrap();
        let proj = &db.projects[0];
        let movie = &proj.movies[0];
        let tl = compile_timeline(proj, movie);
        let mut renderer = MetalRenderer::new(repo_root);
        let frame = renderer.render_movie_frame(proj, movie, &tl, 24, 320, 180);
        assert_eq!(frame.width, 320);
        assert_eq!(frame.height, 180);
        assert_eq!(frame.bgra.len(), 320 * 180 * 4);
        // Must render real sculpted 3D characters (tens of thousands of triangles, not stickmen!)
        assert!(
            frame.triangle_count > 50_000,
            "expected real high-detail sculpted character meshes (>50k tris), got {}",
            frame.triangle_count
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
