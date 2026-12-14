//! `Renderer`: declarative scene in, frames out. No model-authored scripts.

use slate_domain::*;

#[derive(Clone, Debug, PartialEq)]
pub struct ValidatedScene {
    pub scene_id: String,
    pub objects: Vec<SceneObject>,
    pub lighting_anchor: String,
    pub prop_states: Vec<(String, String)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SceneObject {
    pub object_id: String,
    pub asset_ref: Option<ArtifactRef>,
    pub position: [f32; 3],
    pub rotation_euler: [f32; 3],
    pub scale: [f32; 3],
}

#[derive(Clone, Debug, PartialEq)]
pub struct CameraSpec {
    pub position: [f32; 3],
    pub look_at: [f32; 3],
    pub lens_mm: f32,
    pub aspect: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RenderRequest {
    pub request_key: RequestKey,
    pub run_id: RunId,
    pub scene: ValidatedScene,
    pub assets: Vec<ArtifactRef>,
    pub camera: CameraSpec,
    pub frame_range: FrameRange,
    pub fps: Fps,
    pub width: u32,
    pub height: u32,
    pub timeout_secs: u64,
    pub cancellation: CancellationToken,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrameRecord {
    pub frame_index: u32,
    pub artifact_ref: ArtifactRef,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrameManifest {
    pub request_key: RequestKey,
    pub frame_range: FrameRange,
    pub frames: Vec<FrameRecord>,
    pub renderer_version: String,
}

#[derive(Debug)]
pub struct RenderDiagnostic {
    pub request_key: RequestKey,
    pub frame_range: FrameRange,
    pub kind: RenderDiagnosticKind,
    pub message: String,
    pub retryable: bool,
    pub stderr_tail: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RenderDiagnosticKind {
    MissingAsset,
    InvalidScene,
    ProcessFailed,
    TimedOut,
    OutputCorrupt,
}

#[allow(async_fn_in_trait)]
pub trait Renderer: Send + Sync {
    async fn render(&self, request: RenderRequest) -> Result<FrameManifest, RenderDiagnostic>;
}
