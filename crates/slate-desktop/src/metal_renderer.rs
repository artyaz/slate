//! Native Metal GPU 3D scene & video frame renderer for Slate Studio.
//!
//! On macOS, initializes Apple Metal directly via `wgpu` (`Backends::METAL`)
//! with a filmic matte-paper WGSL shading pipeline and hardware depth buffer,
//! rendering 960×540 / 1280×720 frames in milliseconds directly into BGRA
//! buffers suitable for zero-reencode GPUI `RenderImage` presentation and
//! direct FFmpeg stdin-pipe MP4 export.
//!
//! When running on a headless machine without a GPU adapter (e.g., Linux CI),
//! automatically falls back to a pure-Rust Z-buffered triangle rasterizer
//! sharing the exact same scene compiler and lighting math.

#![forbid(unsafe_code)]

use crate::telemetry::{resolve_scene_and_shot, CompiledTimeline};
use bytemuck::{Pod, Zeroable};
use gpui::RenderImage;
use image::{Frame, RgbaImage};
use slate_app::web_studio::{
    CharacterRecord, MovieDocument, MovieScene, MovieShot, PapercraftObjectRecord, StudioProject,
};
use slate_media::papercraft::mesh::{
    apply_flex_morph, build_part_mesh, evaluate_part_transforms, local_yxz_matrix, mat4_mul,
    mat4_transform_normal, mat4_transform_point,
};
use slate_media::papercraft::Shape;
use slate_media::{
    ActorChoreography, CameraSupport, ChoreographyScript, HandBinding, PapercraftSpec, UvMap,
};
use smallvec::smallvec;
use std::collections::BTreeMap;
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Instant;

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

    // Double-sided matte paper normal orientation
    let nf = select(-n, n, dot(n, v) >= 0.0);

    // Hemisphere ambient fill (sky top + warm ground bounce)
    let hemi = clamp(nf.y * 0.5 + 0.5, 0.0, 1.0);
    let ambient = mix(cam.sky_horizon.xyz * 0.42, cam.sky_top.xyz * 0.58, hemi);

    // Wrapped directional key light for tactile matte papercraft folds
    let key_l = normalize(cam.key_dir.xyz);
    let ndl = clamp((dot(nf, key_l) + 0.22) / 1.22, 0.0, 1.0);
    let key_light = cam.key_color.xyz * (ndl * 0.92);

    // Grazing rim light separating silhouette from background
    let rim_l = normalize(cam.rim_dir.xyz);
    let rim_ndl = max(dot(nf, rim_l), 0.0);
    let fresnel = pow(1.0 - max(dot(nf, v), 0.0), 2.4);
    let rim_light = cam.rim_color.xyz * (rim_ndl * 0.35 + fresnel * 0.42);

    // Subtle ground contact occlusion near y = 0
    let contact_ao = mix(0.76, 1.0, clamp(in.world_pos.y * 1.4, 0.0, 1.0));

    var lit = in.color * (ambient + key_light + rim_light) * contact_ao + in.color * in.emissive;

    // Atmospheric distance fog
    let fog_t = clamp((dist - cam.fog_params.y) / max(cam.fog_params.z - cam.fog_params.y, 1.0), 0.0, 1.0);
    let fog_amt = clamp(fog_t * cam.fog_params.x, 0.0, 0.88);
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
    /// Tightly packed `width * height * 4` BGRA bytes (GPUI native `RenderImage` format).
    pub bgra: Arc<Vec<u8>>,
    /// Cached GPUI `RenderImage` backed by `bgra`.
    pub image: Arc<RenderImage>,
    /// Measured wall-clock render time in milliseconds.
    pub render_ms: f32,
    /// Active camera lens readout for viewport HUD.
    pub lens_mm: f32,
    /// Active shot title for viewport HUD.
    pub shot_title: String,
    /// Active renderer backend label (`"Apple Metal"` / `"Vulkan GPU"` / `"Rust CPU Fallback"`).
    pub backend_label: &'static str,
}

impl std::fmt::Debug for RenderedFrame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RenderedFrame")
            .field("frame_index", &self.frame_index)
            .field("width", &self.width)
            .field("height", &self.height)
            .field("render_ms", &self.render_ms)
            .field("backend_label", &self.backend_label)
            .finish()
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

/// Hardware Metal (macOS) / Vulkan / pure-Rust fallback 3D renderer.
pub struct MetalRenderer {
    gpu: Option<GpuPipelineState>,
}

impl Default for MetalRenderer {
    fn default() -> Self {
        Self::new()
    }
}

impl MetalRenderer {
    /// Initialize the fastest available GPU backend (`Backends::METAL` on macOS).
    pub fn new() -> Self {
        let gpu = pollster::block_on(init_wgpu_pipeline());
        Self { gpu }
    }

    /// Human-readable active rendering backend name shown in the Studio HUD.
    pub fn backend_summary(&self) -> String {
        match &self.gpu {
            Some(g) => format!("{} ({})", g.backend_label, g.adapter_name),
            None => "Rust CPU Rasterizer (headless fallback)".to_string(),
        }
    }

    pub fn backend_label(&self) -> &'static str {
        self.gpu
            .as_ref()
            .map_or("Rust CPU Fallback", |g| g.backend_label)
    }

    pub fn is_hardware_accelerated(&self) -> bool {
        self.gpu.is_some()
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

        let compiled = compile_frame_geometry(project, movie, timeline, frame_index, w, h);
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
            backend_label: self.backend_label(),
        }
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
        label: Some("slate-papercraft-metal-shader"),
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
        label: Some("slate-papercraft-metal-pipeline"),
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
            cull_mode: None, // double-sided paper geometry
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
                        r: f64::from(scene.bg_rgb[0]),
                        g: f64::from(scene.bg_rgb[1]),
                        b: f64::from(scene.bg_rgb[2]),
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
// Pure-Rust CPU Z-Buffer Fallback (used only when no Metal/Vulkan GPU exists)
// ============================================================================

fn render_cpu_fallback(scene: &CompiledFrameScene, width: u32, height: u32) -> Vec<u8> {
    let w = width as usize;
    let h = height as usize;
    let mut bgra = vec![0u8; w * h * 4];
    let mut depth = vec![f32::INFINITY; w * h];

    // Sky-to-horizon gradient backdrop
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
            let ndc_x = c[0] * inv_w;
            let ndc_y = c[1] * inv_w;
            let ndc_z = c[2] * inv_w;
            sc[i] = [
                (ndc_x * 0.5 + 0.5) * w as f32,
                (0.5 - ndc_y * 0.5) * h as f32,
                ndc_z,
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

        // Flat face shading matching the WGSL shader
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
        let ndl = ((v3_dot(n, key_dir) + 0.22) / 1.22).clamp(0.0, 1.0);
        let rim =
            v3_dot(n, rim_dir).max(0.0) * 0.35 + (1.0 - v3_dot(n, vdir).max(0.0)).powf(2.4) * 0.42;
        let ao = lerp(0.76, 1.0, (center[1] * 1.4).clamp(0.0, 1.0));
        let fog_t = ((dist - scene.uniform.fog_params[1])
            / (scene.uniform.fog_params[2] - scene.uniform.fog_params[1]).max(1.0))
        .clamp(0.0, 1.0);
        let fog_amt = (fog_t * scene.uniform.fog_params[0]).clamp(0.0, 0.88);

        let mut rgb_out = [0u8; 3];
        for c in 0..3 {
            let amb = lerp(
                scene.uniform.sky_horizon[c] * 0.42,
                scene.uniform.sky_top[c] * 0.58,
                hemi,
            );
            let light =
                amb + scene.uniform.key_color[c] * (ndl * 0.92) + scene.uniform.rim_color[c] * rim;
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

// ============================================================================
// Movie Frame Geometry Compiler (Terrain + Papercraft Props + Articulated Cast)
// ============================================================================

struct CompiledFrameScene {
    vertices: Vec<SceneVertex>,
    uniform: CameraUniform,
    bg_rgb: [f32; 3],
    lens_mm: f32,
    shot_title: String,
}

fn compile_frame_geometry(
    project: &StudioProject,
    movie: &MovieDocument,
    timeline: &CompiledTimeline,
    frame_index: u32,
    width: u32,
    height: u32,
) -> CompiledFrameScene {
    let fps = movie.fps.max(1);
    let Some((flat, local_frame)) = timeline.locate_frame(frame_index) else {
        return empty_scene(width, height);
    };
    let Some((scene, shot)) = resolve_scene_and_shot(movie, flat) else {
        return empty_scene(width, height);
    };

    let time_secs = local_frame as f32 / fps as f32;
    let mut vertices = Vec::with_capacity(8192);

    // 1. Evaluate camera from ChoreographyScript cues (with hard-cut & handheld support)
    let (cam_pos, cam_target, lens_mm) = evaluate_camera(shot, local_frame, time_secs);

    // 2. Terrain OR Studio Ground Floor
    if let Some(terrain) = &scene.terrain {
        let mesh = terrain.build_terrain_mesh();
        for i in (0..mesh.positions.len()).step_by(3) {
            if i + 2 >= mesh.positions.len() {
                break;
            }
            for k in 0..3 {
                vertices.push(SceneVertex {
                    pos: mesh.positions[i + k],
                    normal: mesh.normals[i + k],
                    color: mesh.colors[i + k],
                    emissive: 0.0,
                });
            }
        }
        if let Some(wl) = scene.water_level {
            push_quad(
                &mut vertices,
                [-40.0, wl, -40.0],
                [40.0, wl, -40.0],
                [40.0, wl, 40.0],
                [-40.0, wl, 40.0],
                [0.0, 1.0, 0.0],
                [0.10, 0.25, 0.36],
                0.08,
            );
        }
    } else {
        // Tactile warm papercraft studio stage floor with subtle seam grid
        let floor_col = parse_hex_linear(&shot.background_hex, [0.85, 0.80, 0.72]);
        let stage_col = [
            (floor_col[0] * 0.42).clamp(0.08, 0.55),
            (floor_col[1] * 0.40).clamp(0.08, 0.52),
            (floor_col[2] * 0.38).clamp(0.08, 0.50),
        ];
        push_quad(
            &mut vertices,
            [-14.0, 0.0, -14.0],
            [14.0, 0.0, -14.0],
            [14.0, 0.0, 14.0],
            [-14.0, 0.0, 14.0],
            [0.0, 1.0, 0.0],
            stage_col,
            0.0,
        );
        // Subtle stage studio cyclorama backdrop panel
        let wall_col = [
            (floor_col[0] * 0.58).clamp(0.10, 0.70),
            (floor_col[1] * 0.56).clamp(0.10, 0.68),
            (floor_col[2] * 0.56).clamp(0.10, 0.70),
        ];
        push_quad(
            &mut vertices,
            [-14.0, 0.0, -5.5],
            [14.0, 0.0, -5.5],
            [14.0, 8.5, -5.5],
            [-14.0, 8.5, -5.5],
            [0.0, 0.0, 1.0],
            wall_col,
            0.0,
        );
    }

    // 3. Evaluate actor transforms (also computes hand sockets for held props!)
    let mut hand_sockets: BTreeMap<(String, HandBinding), [f32; 3]> = BTreeMap::new();
    let mut actor_ids_drawn = Vec::new();

    if let Some(choreo) = &shot.choreography {
        for actor_track in &choreo.actors {
            let char_rec = project
                .characters
                .iter()
                .find(|c| c.id == actor_track.actor_id);
            let facial = shot
                .facial_tracks
                .iter()
                .find(|ft| ft.character_id == actor_track.actor_id)
                .map(|ft| ft.evaluate_at_frame(local_frame as f32));
            let eval = evaluate_actor_pose(actor_track, local_frame, time_secs, scene);
            append_articulated_character(
                &mut vertices,
                char_rec,
                &eval,
                facial.as_ref(),
                &mut hand_sockets,
                &actor_track.actor_id,
            );
            actor_ids_drawn.push(actor_track.actor_id.clone());
        }
    }

    // Also render any cast characters without choreography tracks at clean studio marks
    for (idx, cid) in shot.cast_character_ids.iter().enumerate() {
        if actor_ids_drawn.iter().any(|id| id == cid) {
            continue;
        }
        let char_rec = project.characters.iter().find(|c| &c.id == cid);
        let x = (idx as f32 - 0.5) * 1.15;
        let y = scene.terrain.as_ref().map_or(0.0, |t| t.height_at(x, 0.25));
        let eval = EvaluatedActorPose {
            pos: [x, y, 0.25],
            facing_deg: if idx % 2 == 0 { 16.0 } else { -18.0 },
            stride_phase: time_secs * 1.4,
            action_name: "Idle",
            energy: 0.4,
            crouch: 0.0,
            torso_lean_deg: 0.0,
            torso_twist_deg: 0.0,
            head_yaw_deg: (time_secs * 0.9 + idx as f32).sin() * 8.0,
            head_pitch_deg: 0.0,
            left_arm_raise: 0.05,
            right_arm_raise: 0.05,
        };
        let facial = shot
            .facial_tracks
            .iter()
            .find(|ft| &ft.character_id == cid)
            .map(|ft| ft.evaluate_at_frame(local_frame as f32));
        append_articulated_character(
            &mut vertices,
            char_rec,
            &eval,
            facial.as_ref(),
            &mut hand_sockets,
            cid,
        );
    }

    // 4. Papercraft Props & Environment Objects (respecting prop tracks & hand attachments!)
    for placement in &shot.prop_placements {
        let Some(obj) = project.objects.iter().find(|o| o.id == placement.object_id) else {
            continue;
        };
        let (mut pos, mut rot, scale) =
            (placement.position, placement.rotation_deg, placement.scale);
        if let Some(choreo) = &shot.choreography {
            // Apply independent prop keyframe track if present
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
            // Attach to actor hand socket if actively held
            for inter in &choreo.prop_interactions {
                if inter.prop_id == placement.object_id
                    && i64::from(local_frame) >= inter.start_frame
                    && i64::from(local_frame) <= inter.end_frame
                    && inter.phase.holds_prop()
                {
                    if let Some(&socket) = hand_sockets.get(&(inter.actor_id.clone(), inter.hand)) {
                        pos = [
                            socket[0] + inter.attach_offset[0],
                            socket[1] + inter.attach_offset[1],
                            socket[2] + inter.attach_offset[2],
                        ];
                        rot = inter.attach_rotation_deg;
                    }
                }
            }
        }
        append_papercraft_object(
            &mut vertices,
            obj,
            pos,
            rot,
            scale,
            placement.active_clip.as_deref(),
            time_secs,
        );
    }

    // 5. Compute View-Projection Matrix & Lighting Atmosphere
    let aspect = (width as f32 / height.max(1) as f32).max(0.1);
    let view_proj = build_view_proj(cam_pos, cam_target, lens_mm, aspect, 0.08, 180.0);

    let is_night = scene.lighting_mood.to_ascii_lowercase().contains("night")
        || scene.lighting_mood.to_ascii_lowercase().contains("moon");
    let bg_rgb = if let Some(terrain) = &scene.terrain {
        parse_hex_linear(&terrain.atmosphere.sky_horizon_hex, [0.10, 0.13, 0.20])
    } else if is_night {
        [0.09, 0.12, 0.20]
    } else {
        parse_hex_linear(&shot.background_hex, [0.72, 0.68, 0.62])
    };
    let sky_top = if let Some(terrain) = &scene.terrain {
        parse_hex_linear(&terrain.atmosphere.sky_top_hex, [0.05, 0.08, 0.16])
    } else if is_night {
        [0.04, 0.07, 0.16]
    } else {
        [
            (bg_rgb[0] * 0.85).clamp(0.05, 1.0),
            (bg_rgb[1] * 0.90).clamp(0.05, 1.0),
            (bg_rgb[2] * 1.05).clamp(0.05, 1.0),
        ]
    };

    let (key_color, rim_color) = if is_night {
        ([0.92, 0.78, 0.62], [0.46, 0.66, 1.0])
    } else {
        ([1.05, 0.98, 0.88], [0.55, 0.74, 0.98])
    };

    let uniform = CameraUniform {
        view_proj,
        camera_pos: [cam_pos[0], cam_pos[1], cam_pos[2], 1.0],
        key_dir: [0.55, 0.82, 0.45, 0.0],
        key_color: [key_color[0], key_color[1], key_color[2], 1.0],
        rim_dir: [-0.62, 0.48, -0.70, 0.0],
        rim_color: [rim_color[0], rim_color[1], rim_color[2], 1.0],
        sky_top: [sky_top[0], sky_top[1], sky_top[2], 1.0],
        sky_horizon: [bg_rgb[0], bg_rgb[1], bg_rgb[2], 1.0],
        fog_params: [if is_night { 0.55 } else { 0.28 }, 8.0, 48.0, 0.0],
    };

    CompiledFrameScene {
        vertices,
        uniform,
        bg_rgb,
        lens_mm,
        shot_title: shot.title.clone(),
    }
}

fn empty_scene(width: u32, height: u32) -> CompiledFrameScene {
    let aspect = (width as f32 / height.max(1) as f32).max(0.1);
    CompiledFrameScene {
        vertices: Vec::new(),
        uniform: CameraUniform {
            view_proj: build_view_proj([0.0, 1.6, 4.2], [0.0, 1.0, 0.0], 35.0, aspect, 0.1, 100.0),
            camera_pos: [0.0, 1.6, 4.2, 1.0],
            key_dir: [0.5, 0.8, 0.5, 0.0],
            key_color: [1.0, 0.96, 0.9, 1.0],
            rim_dir: [-0.6, 0.5, -0.6, 0.0],
            rim_color: [0.5, 0.7, 1.0, 1.0],
            sky_top: [0.08, 0.10, 0.15, 1.0],
            sky_horizon: [0.14, 0.17, 0.24, 1.0],
            fog_params: [0.25, 8.0, 40.0, 0.0],
        },
        bg_rgb: [0.09, 0.11, 0.16],
        lens_mm: 35.0,
        shot_title: "Empty Timeline".to_string(),
    }
}

fn evaluate_camera(
    shot: &MovieShot,
    local_frame: u32,
    time_secs: f32,
) -> ([f32; 3], [f32; 3], f32) {
    let f = i64::from(local_frame);
    if let Some(choreo) = &shot.choreography {
        let cues = &choreo.camera_cues;
        if !cues.is_empty() {
            if f <= cues[0].frame {
                let c = &cues[0];
                return apply_camera_support(
                    c.position,
                    c.target,
                    c.lens_mm,
                    c.support,
                    c.intensity,
                    time_secs,
                );
            }
            let last = cues.last().expect("non-empty cues");
            if f >= last.frame {
                return apply_camera_support(
                    last.position,
                    last.target,
                    last.lens_mm,
                    last.support,
                    last.intensity,
                    time_secs,
                );
            }
            for pair in cues.windows(2) {
                let a = &pair[0];
                let b = &pair[1];
                if f >= a.frame && f <= b.frame {
                    // Adjacent frames (<= 1 frame delta) represent a deliberate hard cut.
                    if b.frame - a.frame <= 1 {
                        let pick = if f == b.frame { b } else { a };
                        return apply_camera_support(
                            pick.position,
                            pick.target,
                            pick.lens_mm,
                            pick.support,
                            pick.intensity,
                            time_secs,
                        );
                    }
                    let u = (f - a.frame) as f32 / (b.frame - a.frame).max(1) as f32;
                    let s = u * u * (3.0 - 2.0 * u);
                    let pos = [
                        lerp(a.position[0], b.position[0], s),
                        lerp(a.position[1], b.position[1], s),
                        lerp(a.position[2], b.position[2], s),
                    ];
                    let tgt = [
                        lerp(a.target[0], b.target[0], s),
                        lerp(a.target[1], b.target[1], s),
                        lerp(a.target[2], b.target[2], s),
                    ];
                    let lens = lerp(a.lens_mm, b.lens_mm, s);
                    return apply_camera_support(pos, tgt, lens, a.support, a.intensity, time_secs);
                }
            }
        }
    }
    // Smooth subtle studio orbit when a shot has no explicit camera cues
    let angle = (time_secs * 0.25).sin() * 0.24;
    let radius = 4.2;
    (
        [angle.sin() * radius, 1.75, angle.cos() * radius],
        [0.0, 1.08, -0.25],
        35.0,
    )
}

fn apply_camera_support(
    mut pos: [f32; 3],
    target: [f32; 3],
    lens_mm: f32,
    support: Option<CameraSupport>,
    intensity: Option<f32>,
    t: f32,
) -> ([f32; 3], [f32; 3], f32) {
    let amp = intensity.unwrap_or(0.35).clamp(0.0, 1.0);
    match support {
        Some(CameraSupport::Handheld) => {
            pos[0] += (t * 2.7).sin() * 0.03 * amp;
            pos[1] += (t * 3.9 + 0.6).cos() * 0.025 * amp;
        }
        Some(CameraSupport::Running) => {
            pos[0] += (t * 6.2).sin() * 0.04 * amp;
            pos[1] += (t * 12.4).sin().abs() * 0.05 * amp;
        }
        _ => {}
    }
    (pos, target, lens_mm.clamp(12.0, 200.0))
}

struct EvaluatedActorPose {
    pos: [f32; 3],
    facing_deg: f32,
    stride_phase: f32,
    action_name: &'static str,
    energy: f32,
    crouch: f32,
    torso_lean_deg: f32,
    torso_twist_deg: f32,
    head_yaw_deg: f32,
    head_pitch_deg: f32,
    left_arm_raise: f32,
    right_arm_raise: f32,
}

fn evaluate_actor_pose(
    track: &ActorChoreography,
    local_frame: u32,
    time_secs: f32,
    scene: &MovieScene,
) -> EvaluatedActorPose {
    let f = i64::from(local_frame);
    let wps = &track.waypoints;
    let mut pos = [0.0, 0.0, 0.0];
    let mut facing = 0.0f32;
    let mut action_name = "Idle";
    let mut energy = 0.5f32;
    let mut speed = 1.0f32;
    let mut crouch = 0.0f32;
    let mut torso_lean_deg = 0.0f32;
    let mut torso_twist_deg = 0.0f32;
    let mut head_yaw_deg = 0.0f32;
    let mut head_pitch_deg = 0.0f32;
    let mut left_arm_raise = 0.0f32;
    let mut right_arm_raise = 0.0f32;

    if !wps.is_empty() {
        if f <= wps[0].frame {
            let a = &wps[0];
            pos = a.position;
            facing = a.facing_deg;
            action_name = a.action.as_str();
            energy = a.energy;
            speed = a.speed;
            crouch = a.pose_offsets.crouch;
            torso_lean_deg = a.pose_offsets.torso_lean_deg;
            torso_twist_deg = a.pose_offsets.torso_twist_deg;
            head_yaw_deg = a.pose_offsets.head_yaw_deg;
            head_pitch_deg = a.pose_offsets.head_pitch_deg;
            left_arm_raise = a.pose_offsets.left_arm_raise;
            right_arm_raise = a.pose_offsets.right_arm_raise;
        } else if f >= wps.last().expect("non-empty").frame {
            let a = wps.last().expect("non-empty");
            pos = a.position;
            facing = a.facing_deg;
            action_name = a.action.as_str();
            energy = a.energy;
            speed = a.speed;
            crouch = a.pose_offsets.crouch;
            torso_lean_deg = a.pose_offsets.torso_lean_deg;
            torso_twist_deg = a.pose_offsets.torso_twist_deg;
            head_yaw_deg = a.pose_offsets.head_yaw_deg;
            head_pitch_deg = a.pose_offsets.head_pitch_deg;
            left_arm_raise = a.pose_offsets.left_arm_raise;
            right_arm_raise = a.pose_offsets.right_arm_raise;
        } else {
            for pair in wps.windows(2) {
                let a = &pair[0];
                let b = &pair[1];
                if f >= a.frame && f <= b.frame {
                    let u = (f - a.frame) as f32 / (b.frame - a.frame).max(1) as f32;
                    let s = u * u * (3.0 - 2.0 * u);
                    pos = [
                        lerp(a.position[0], b.position[0], s),
                        lerp(a.position[1], b.position[1], s),
                        lerp(a.position[2], b.position[2], s),
                    ];
                    facing = lerp_angle_deg(a.facing_deg, b.facing_deg, s);
                    action_name = a.action.as_str();
                    energy = lerp(a.energy, b.energy, s);
                    speed = lerp(a.speed, b.speed, s);
                    crouch = lerp(a.pose_offsets.crouch, b.pose_offsets.crouch, s);
                    torso_lean_deg = lerp(
                        a.pose_offsets.torso_lean_deg,
                        b.pose_offsets.torso_lean_deg,
                        s,
                    );
                    torso_twist_deg = lerp(
                        a.pose_offsets.torso_twist_deg,
                        b.pose_offsets.torso_twist_deg,
                        s,
                    );
                    head_yaw_deg =
                        lerp(a.pose_offsets.head_yaw_deg, b.pose_offsets.head_yaw_deg, s);
                    head_pitch_deg = lerp(
                        a.pose_offsets.head_pitch_deg,
                        b.pose_offsets.head_pitch_deg,
                        s,
                    );
                    left_arm_raise = lerp(
                        a.pose_offsets.left_arm_raise,
                        b.pose_offsets.left_arm_raise,
                        s,
                    );
                    right_arm_raise = lerp(
                        a.pose_offsets.right_arm_raise,
                        b.pose_offsets.right_arm_raise,
                        s,
                    );
                    break;
                }
            }
        }
    }

    // Plant character on procedural terrain heightfield when present
    if let Some(terrain) = &scene.terrain {
        pos[1] = terrain.height_at(pos[0], pos[2]);
    }

    // Apply braking compression during explicit stop events
    for stop in &track.stops {
        if f >= stop.plant_frame && f <= stop.settle_frame {
            let span = (stop.settle_frame - stop.plant_frame).max(1) as f32;
            let u = (f - stop.plant_frame) as f32 / span;
            let bump = (u * std::f32::consts::PI).sin() * stop.intensity.clamp(0.2, 1.0);
            crouch = (crouch + bump * 0.35).clamp(0.0, 1.0);
            torso_lean_deg += bump * 14.0;
        }
    }

    EvaluatedActorPose {
        pos,
        facing_deg: facing,
        stride_phase: time_secs * speed.max(0.2) * 5.2,
        action_name,
        energy,
        crouch,
        torso_lean_deg,
        torso_twist_deg,
        head_yaw_deg,
        head_pitch_deg,
        left_arm_raise,
        right_arm_raise,
    }
}

fn append_articulated_character(
    out: &mut Vec<SceneVertex>,
    record: Option<&CharacterRecord>,
    pose: &EvaluatedActorPose,
    facial: Option<&(BTreeMap<String, f32>, f32)>,
    hand_sockets: &mut BTreeMap<(String, HandBinding), [f32; 3]>,
    actor_id: &str,
) {
    let (skin, hair, top_col, bottom_col, shoe_col, height_scale) = if let Some(rec) = record {
        let s = &rec.spec.settings;
        let get_hex = |k: &str, fb: [f32; 3]| -> [f32; 3] {
            s.get(k)
                .and_then(|v| v.as_str())
                .map(|hex| parse_hex_linear(hex, fb))
                .unwrap_or(fb)
        };
        let h_val = s.get("height").and_then(|v| v.as_f64()).unwrap_or(50.0) as f32;
        (
            get_hex("skin", [0.85, 0.56, 0.40]),
            get_hex("hair", [0.16, 0.12, 0.18]),
            get_hex("shirt", [0.28, 0.45, 0.78]),
            get_hex("pants", [0.18, 0.24, 0.34]),
            get_hex("shoes", [0.88, 0.84, 0.76]),
            0.86 + (h_val / 100.0) * 0.28,
        )
    } else {
        (
            [0.85, 0.58, 0.42],
            [0.18, 0.13, 0.16],
            [0.32, 0.52, 0.78],
            [0.20, 0.24, 0.34],
            [0.90, 0.85, 0.76],
            1.0,
        )
    };

    let yaw = pose.facing_deg.to_radians();
    let (sy, cy) = yaw.sin_cos();
    let to_world = |local: [f32; 3]| -> [f32; 3] {
        let lx = local[0] * height_scale;
        let ly = local[1] * height_scale;
        let lz = local[2] * height_scale;
        [
            pose.pos[0] + lx * cy + lz * sy,
            pose.pos[1] + ly,
            pose.pos[2] - lx * sy + lz * cy,
        ]
    };

    let stride = match pose.action_name {
        "Run" => pose.stride_phase.sin() * 0.26 * pose.energy,
        "Walk" => pose.stride_phase.sin() * 0.14 * pose.energy,
        _ => 0.0,
    };
    let bounce = match pose.action_name {
        "Run" => pose.stride_phase.sin().abs() * 0.07 * pose.energy,
        "Walk" => pose.stride_phase.sin().abs() * 0.03 * pose.energy,
        "Jump" => pose.stride_phase.sin().abs() * 0.22 * pose.energy,
        _ => (pose.stride_phase * 0.25).sin() * 0.012,
    };
    let hip_y = (0.76 - pose.crouch * 0.22 + bounce).max(0.45);
    let lean_z = pose.torso_lean_deg.to_radians().sin() * 0.18;

    // Legs & Shoes
    push_box_world(
        out,
        to_world([-0.12, 0.06, stride]),
        [0.11, 0.10, 0.22],
        yaw,
        shoe_col,
        0.0,
    );
    push_box_world(
        out,
        to_world([0.12, 0.06, -stride]),
        [0.11, 0.10, 0.22],
        yaw,
        shoe_col,
        0.0,
    );
    push_box_world(
        out,
        to_world([-0.12, hip_y * 0.52, stride * 0.5]),
        [0.12, hip_y * 0.82, 0.13],
        yaw,
        bottom_col,
        0.0,
    );
    push_box_world(
        out,
        to_world([0.12, hip_y * 0.52, -stride * 0.5]),
        [0.12, hip_y * 0.82, 0.13],
        yaw,
        bottom_col,
        0.0,
    );

    // Torso
    let torso_y = hip_y + 0.30;
    let torso_yaw = yaw + pose.torso_twist_deg.to_radians();
    push_box_world(
        out,
        to_world([0.0, torso_y, lean_z]),
        [0.34, 0.48, 0.21],
        torso_yaw,
        top_col,
        0.0,
    );

    // Arms & Hand Sockets
    let wave_l = if pose.action_name == "Wave" {
        0.75 + (pose.stride_phase * 1.4).sin() * 0.2
    } else {
        pose.left_arm_raise
    };
    let l_hand_local = [
        -0.26,
        torso_y - 0.12 + wave_l * 0.32,
        lean_z + wave_l * 0.26 - stride * 0.65,
    ];
    let r_hand_local = [
        0.26,
        torso_y - 0.12 + pose.right_arm_raise * 0.32,
        lean_z + pose.right_arm_raise * 0.26 + stride * 0.65,
    ];
    push_box_world(
        out,
        to_world([-0.24, torso_y + wave_l * 0.12, lean_z + wave_l * 0.12]),
        [0.10, 0.36, 0.10],
        torso_yaw,
        top_col,
        0.0,
    );
    push_box_world(
        out,
        to_world([
            0.24,
            torso_y + pose.right_arm_raise * 0.12,
            lean_z + pose.right_arm_raise * 0.12,
        ]),
        [0.10, 0.36, 0.10],
        torso_yaw,
        top_col,
        0.0,
    );
    let l_hand_w = to_world(l_hand_local);
    let r_hand_w = to_world(r_hand_local);
    push_box_world(out, l_hand_w, [0.08, 0.08, 0.09], torso_yaw, skin, 0.0);
    push_box_world(out, r_hand_w, [0.08, 0.08, 0.09], torso_yaw, skin, 0.0);

    hand_sockets.insert((actor_id.to_string(), HandBinding::LeftHand), l_hand_w);
    hand_sockets.insert((actor_id.to_string(), HandBinding::RightHand), r_hand_w);
    hand_sockets.insert(
        (actor_id.to_string(), HandBinding::BothHands),
        [
            (l_hand_w[0] + r_hand_w[0]) * 0.5,
            (l_hand_w[1] + r_hand_w[1]) * 0.5,
            (l_hand_w[2] + r_hand_w[2]) * 0.5,
        ],
    );

    // Head + Hair + 52-Channel ARKit Facial Features
    let stretch = facial.map_or(0.0, |(_, s)| *s);
    let head_y = torso_y + 0.42 + stretch * 0.12;
    let head_yaw = torso_yaw + pose.head_yaw_deg.to_radians();
    let head_center = to_world([
        0.0,
        head_y,
        lean_z + pose.head_pitch_deg.to_radians().sin() * 0.06,
    ]);
    push_box_world(
        out,
        head_center,
        [0.28, 0.30 * (1.0 + stretch), 0.27],
        head_yaw,
        skin,
        0.0,
    );
    // Hair cap
    push_box_world(
        out,
        [
            head_center[0],
            head_center[1] + 0.14 * height_scale,
            head_center[2],
        ],
        [0.31, 0.14, 0.30],
        head_yaw,
        hair,
        0.0,
    );

    // Facial acting eyes, brows, and jaw/mouth driven by ARKit blendshapes
    let expr = facial.map(|(m, _)| m);
    let blink_l = expr
        .and_then(|m| m.get("eyeBlinkLeft"))
        .copied()
        .unwrap_or(0.0);
    let blink_r = expr
        .and_then(|m| m.get("eyeBlinkRight"))
        .copied()
        .unwrap_or(0.0);
    let jaw_open = expr.and_then(|m| m.get("jawOpen")).copied().unwrap_or(0.0);
    let smile = expr
        .and_then(|m| m.get("mouthSmileLeft"))
        .copied()
        .unwrap_or(0.0)
        .max(
            expr.and_then(|m| m.get("mouthSmileRight"))
                .copied()
                .unwrap_or(0.0),
        );
    let brow_up = expr
        .and_then(|m| m.get("browInnerUp"))
        .copied()
        .unwrap_or(0.0);

    let (hsy, hcy) = head_yaw.sin_cos();
    let head_local = |x: f32, y: f32, z: f32| -> [f32; 3] {
        [
            head_center[0] + (x * hcy + z * hsy) * height_scale,
            head_center[1] + y * height_scale,
            head_center[2] + (-x * hsy + z * hcy) * height_scale,
        ]
    };
    let eye_h_l = (0.042 * (1.0 - blink_l * 0.85)).max(0.006);
    let eye_h_r = (0.042 * (1.0 - blink_r * 0.85)).max(0.006);
    push_box_world(
        out,
        head_local(-0.062, 0.025, 0.138),
        [0.036, eye_h_l, 0.015],
        head_yaw,
        [0.08, 0.08, 0.10],
        0.0,
    );
    push_box_world(
        out,
        head_local(0.062, 0.025, 0.138),
        [0.036, eye_h_r, 0.015],
        head_yaw,
        [0.08, 0.08, 0.10],
        0.0,
    );
    push_box_world(
        out,
        head_local(-0.062, 0.068 + brow_up * 0.02, 0.138),
        [0.052, 0.014, 0.014],
        head_yaw,
        hair,
        0.0,
    );
    push_box_world(
        out,
        head_local(0.062, 0.068 + brow_up * 0.02, 0.138),
        [0.052, 0.014, 0.014],
        head_yaw,
        hair,
        0.0,
    );
    let mouth_w = 0.065 + smile * 0.045;
    let mouth_h = 0.016 + jaw_open * 0.055;
    push_box_world(
        out,
        head_local(0.0, -0.065 - jaw_open * 0.012, 0.138),
        [mouth_w, mouth_h, 0.014],
        head_yaw,
        [0.45, 0.16, 0.18],
        0.0,
    );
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

#[allow(clippy::too_many_arguments)]
fn push_quad(
    out: &mut Vec<SceneVertex>,
    p0: [f32; 3],
    p1: [f32; 3],
    p2: [f32; 3],
    p3: [f32; 3],
    normal: [f32; 3],
    color: [f32; 3],
    emissive: f32,
) {
    let v = |pos| SceneVertex {
        pos,
        normal,
        color,
        emissive,
    };
    out.extend_from_slice(&[v(p0), v(p1), v(p2), v(p0), v(p2), v(p3)]);
}

fn push_box_world(
    out: &mut Vec<SceneVertex>,
    center: [f32; 3],
    size: [f32; 3],
    yaw_rad: f32,
    color: [f32; 3],
    emissive: f32,
) {
    let hx = size[0] * 0.5;
    let hy = size[1] * 0.5;
    let hz = size[2] * 0.5;
    let (s, c) = yaw_rad.sin_cos();
    let xform = |x: f32, y: f32, z: f32| -> [f32; 3] {
        [
            center[0] + x * c + z * s,
            center[1] + y,
            center[2] - x * s + z * c,
        ]
    };
    let nform = |x: f32, y: f32, z: f32| -> [f32; 3] { [x * c + z * s, y, -x * s + z * c] };

    let c000 = xform(-hx, -hy, -hz);
    let c100 = xform(hx, -hy, -hz);
    let c110 = xform(hx, hy, -hz);
    let c010 = xform(-hx, hy, -hz);
    let c001 = xform(-hx, -hy, hz);
    let c101 = xform(hx, -hy, hz);
    let c111 = xform(hx, hy, hz);
    let c011 = xform(-hx, hy, hz);

    push_quad(
        out,
        c001,
        c101,
        c111,
        c011,
        nform(0.0, 0.0, 1.0),
        color,
        emissive,
    );
    push_quad(
        out,
        c100,
        c000,
        c010,
        c110,
        nform(0.0, 0.0, -1.0),
        color,
        emissive,
    );
    push_quad(
        out,
        c101,
        c100,
        c110,
        c111,
        nform(1.0, 0.0, 0.0),
        color,
        emissive,
    );
    push_quad(
        out,
        c000,
        c001,
        c011,
        c010,
        nform(-1.0, 0.0, 0.0),
        color,
        emissive,
    );
    push_quad(
        out,
        c011,
        c111,
        c110,
        c010,
        nform(0.0, 1.0, 0.0),
        color,
        emissive,
    );
    push_quad(
        out,
        c000,
        c100,
        c101,
        c001,
        nform(0.0, -1.0, 0.0),
        color,
        emissive,
    );
}

// ============================================================================
// Direct FFmpeg Stdin-Pipe MP4 Exporter (VideoToolbox on macOS, libx264 else)
// ============================================================================

/// Encode rendered Metal BGRA frames directly to an H.264 MP4 via `ffmpeg`
/// with zero intermediate JPEG files on disk.
pub async fn export_frames_to_mp4(
    frames: &[RenderedFrame],
    fps: u32,
    output_path: &Path,
) -> Result<String, String> {
    use tokio::io::AsyncWriteExt;

    let first = frames
        .first()
        .ok_or_else(|| "no rendered frames to export — click Render on Metal first".to_string())?;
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

    let mut child = cmd.spawn().map_err(|e| {
        format!("failed to spawn ffmpeg ({e}); install ffmpeg via `brew install ffmpeg`")
    })?;

    if let Some(mut stdin) = child.stdin.take() {
        for frame in frames {
            stdin.write_all(&frame.bgra).await.map_err(|e| {
                format!("failed writing frame {} to ffmpeg: {e}", frame.frame_index)
            })?;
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
            .take(4)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect::<Vec<_>>()
            .join(" | ");
        return Err(format!("ffmpeg exited {}: {tail}", out.status));
    }
    Ok(format!(
        "Exported {} frames ({w}x{h} @ {fps}fps, {codec}) -> {}",
        frames.len(),
        output_path.display()
    ))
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

    // Column-major right-handed look-at matrix
    let view = [
        [r[0], u[0], -f[0], 0.0],
        [r[1], u[1], -f[1], 0.0],
        [r[2], u[2], -f[2], 0.0],
        [-v3_dot(r, eye), -v3_dot(u, eye), v3_dot(f, eye), 1.0],
    ];

    // Convert 35mm full-frame focal length to vertical FOV
    let hfov_tan = 18.0 / lens_mm.clamp(10.0, 250.0);
    let vfov_tan = (hfov_tan / aspect.max(0.1)).max(0.05);
    let fy = 1.0 / vfov_tan;
    let fx = fy / aspect.max(0.1);
    let range = far - near;

    // Column-major perspective projection targeting wgpu/Metal Z in [0, 1]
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

fn lerp_angle_deg(a: f32, b: f32, t: f32) -> f32 {
    let mut delta = (b - a) % 360.0;
    if delta > 180.0 {
        delta -= 360.0;
    } else if delta < -180.0 {
        delta += 360.0;
    }
    a + delta * t
}

/// Inspect whether `ChoreographyScript` has explicit cues (helper for tests/HUD).
pub fn choreography_cue_count(choreo: Option<&ChoreographyScript>) -> usize {
    choreo.map_or(0, |c| c.camera_cues.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::telemetry::compile_timeline;
    use slate_app::config::Config;
    use slate_app::web_studio::{RuntimeAiConfig, StudioState};
    use std::collections::HashMap;

    #[test]
    fn renders_seeded_movie_frame_to_bgra_render_image() {
        let dir =
            std::env::temp_dir().join(format!("slate-desktop-render-test-{}", std::process::id()));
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
        let state = StudioState::open(
            dir.clone(),
            slate_app::web_studio::resolve_repo_root(),
            RuntimeAiConfig::from_config(&cfg),
        )
        .unwrap();
        let db = state.db.read().unwrap();
        let proj = &db.projects[0];
        let movie = &proj.movies[0];
        let tl = compile_timeline(proj, movie, &HashMap::new());
        let mut renderer = MetalRenderer::new();
        let frame = renderer.render_movie_frame(proj, movie, &tl, 48, 320, 180);
        assert_eq!(frame.width, 320);
        assert_eq!(frame.height, 180);
        assert_eq!(frame.bgra.len(), 320 * 180 * 4);
        assert!(frame.bgra.iter().any(|&b| b != 0));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
