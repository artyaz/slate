//! Pre-renderer shot gate (SLA-60): strict JSON loading plus a mandatory
//! validation step in front of any scene renderer.
//!
//! Raw shot JSON is parsed with duplicate-key rejection, the 24 forbidden
//! executable keys (`script`, `handler`, `eval`, ...) are rejected wherever
//! they appear, and the resulting [`ShotDocument`] must pass the full
//! `slate-domain` validator — project ownership, permitted assets, frame
//! interval, camera/transform bounds, resource limits, references, and
//! keyframe rules — before [`SceneRenderer::render_scene`] is ever called.
//! A rejected shot therefore starts no renderer process and returns a
//! [`ShotDiagnostic`] naming the exact shot and field to repair.

use slate_domain::*;
use slate_ports::{
    CameraSpec, FrameManifest, RenderDiagnostic, RenderRequest, Renderer, SceneObject,
    ValidatedScene,
};
use std::collections::{BTreeMap, HashSet};
use std::fmt;

/// Field names that can never appear in a shot document (§8 of the shot
/// format): script, expression, driver, shader, path, and handler systems
/// are forbidden outright, in singular and plural forms alike.
pub const FORBIDDEN_KEYS: [&str; 24] = [
    "script",
    "python",
    "code",
    "expression",
    "expressions",
    "driver",
    "drivers",
    "eval",
    "exec",
    "shader",
    "osl",
    "bpy",
    "command",
    "path",
    "uri",
    "url",
    "file",
    "import",
    "modifier",
    "modifiers",
    "constraint",
    "constraints",
    "callback",
    "handler",
];

/// Failure of the pre-renderer gate: either the shot was rejected with a
/// repairable diagnostic, or the inner renderer ran and reported its own
/// diagnostic.
#[derive(Debug)]
pub enum ShotGateError {
    Diagnostic(ShotDiagnostic),
    Render(RenderDiagnostic),
}
impl fmt::Display for ShotGateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Diagnostic(d) => write!(f, "{d}"),
            Self::Render(d) => write!(f, "renderer failed: {}", d.message),
        }
    }
}
impl std::error::Error for ShotGateError {}
impl From<ShotDiagnostic> for ShotGateError {
    fn from(d: ShotDiagnostic) -> Self {
        Self::Diagnostic(d)
    }
}
impl From<RenderDiagnostic> for ShotGateError {
    fn from(d: RenderDiagnostic) -> Self {
        Self::Render(d)
    }
}

/// A renderer of validated declarative scenes. The production
/// [`Renderer`] port is adapted to this trait below, so the gate wraps
/// real renderers and test doubles identically.
#[allow(async_fn_in_trait)]
pub trait SceneRenderer: Send + Sync {
    async fn render_scene(&self, request: RenderRequest)
        -> Result<FrameManifest, RenderDiagnostic>;
}

impl<R: Renderer> SceneRenderer for R {
    async fn render_scene(
        &self,
        request: RenderRequest,
    ) -> Result<FrameManifest, RenderDiagnostic> {
        self.render(request).await
    }
}

/// Wraps any [`SceneRenderer`] with the mandatory shot-validation gate.
/// `validate_and_render` validates first and calls the inner
/// `render_scene` only for a valid, in-project, bounded shot.
#[derive(Debug)]
pub struct ValidatingShotRenderer<R> {
    inner: R,
    limits: ShotValidationLimits,
}

/// Alias matching the gate's role in the pipeline.
pub type ValidatedSceneRenderer<R> = ValidatingShotRenderer<R>;

impl<R: SceneRenderer> ValidatingShotRenderer<R> {
    pub fn new(inner: R) -> Self {
        Self {
            inner,
            limits: ShotValidationLimits::default(),
        }
    }

    pub fn with_limits(inner: R, limits: ShotValidationLimits) -> Self {
        Self { inner, limits }
    }

    pub fn inner(&self) -> &R {
        &self.inner
    }

    pub fn limits(&self) -> &ShotValidationLimits {
        &self.limits
    }

    /// Validate raw shot JSON, then — only if it passes — render.
    /// `expected_project_ref` when non-empty pins the owning project;
    /// `authoritative_assets` maps each pinned `asset_ref` string in the
    /// project manifest to its exact resolved [`ArtifactRef`]. Its keys are
    /// the permitted asset set for domain validation; its values bind
    /// every asset in the request (no positional substitution).
    pub async fn validate_and_render(
        &self,
        shot_json: &str,
        expected_project_ref: &str,
        authoritative_assets: &BTreeMap<String, ArtifactRef>,
        request: RenderRequest,
    ) -> Result<FrameManifest, ShotGateError> {
        let permitted_assets: Vec<String> = authoritative_assets.keys().cloned().collect();
        let doc = validate_shot_json(
            shot_json,
            expected_project_ref,
            &permitted_assets,
            &self.limits,
        )?;
        self.validate_doc_and_render(&doc, expected_project_ref, authoritative_assets, request)
            .await
    }

    /// Validate an already-parsed shot document, then render if valid.
    pub async fn validate_doc_and_render(
        &self,
        doc: &ShotDocument,
        expected_project_ref: &str,
        authoritative_assets: &BTreeMap<String, ArtifactRef>,
        request: RenderRequest,
    ) -> Result<FrameManifest, ShotGateError> {
        let permitted_assets: Vec<String> = authoritative_assets.keys().cloned().collect();
        validate_shot(doc, expected_project_ref, &permitted_assets, &self.limits)?;
        // Never forward a caller-supplied request blindly: every
        // render-affecting field must match the validated document and
        // the authoritative asset mapping.
        validate_render_request_matches_doc(doc, &request, authoritative_assets)?;
        Ok(self.inner.render_scene(request).await?)
    }
}

/// Build the render-affecting part of a [`RenderRequest`] directly from a
/// validated [`ShotDocument`], so callers never hand-assemble scene, camera,
/// frame, fps, resolution, or asset fields that could drift from the shot.
/// `authoritative_assets` maps each pinned `asset_ref` string in the shot
/// manifest to its exact resolved [`ArtifactRef`]; the request assets are
/// built from that mapping in manifest order (never by position alone).
/// `request_key`, `run_id`, `timeout_secs`, and `cancellation` are the
/// envelope the document does not carry.
pub fn render_request_from_doc(
    doc: &ShotDocument,
    request_key: RequestKey,
    run_id: RunId,
    timeout_secs: u64,
    cancellation: CancellationToken,
    authoritative_assets: &BTreeMap<String, ArtifactRef>,
) -> Result<RenderRequest, ShotDiagnostic> {
    let mismatch = |field: &str, message: String| {
        ShotDiagnostic::new(
            doc.shot_id.clone(),
            field.to_string(),
            ShotErrorCode::SchemaInvalid,
            message,
            format!("build the render request from the validated shot document for field {field}"),
        )
    };
    let start = u32::try_from(doc.frame_interval.start_frame).map_err(|_| {
        mismatch(
            "renderRequest.frameRange",
            format!(
                "startFrame {} does not fit the u32 frame range of a render request",
                doc.frame_interval.start_frame
            ),
        )
    })?;
    let end = u32::try_from(doc.frame_interval.end_frame).map_err(|_| {
        mismatch(
            "renderRequest.frameRange",
            format!(
                "endFrame {} does not fit the u32 frame range of a render request",
                doc.frame_interval.end_frame
            ),
        )
    })?;
    let frame_range = FrameRange::new(start, end).map_err(|_| {
        mismatch(
            "renderRequest.frameRange",
            format!("frame interval [{start}, {end}) is not a valid render frame range"),
        )
    })?;
    let fps_value = u32::try_from(doc.fps).map_err(|_| {
        mismatch(
            "renderRequest.fps",
            format!("fps {} does not fit a render request fps", doc.fps),
        )
    })?;
    let fps = Fps::new(fps_value).map_err(|_| {
        mismatch(
            "renderRequest.fps",
            format!("fps {} is not a valid render request fps", doc.fps),
        )
    })?;
    let width = u32::try_from(doc.resolution.width_px).map_err(|_| {
        mismatch(
            "renderRequest.width",
            format!(
                "widthPx {} does not fit a render request width",
                doc.resolution.width_px
            ),
        )
    })?;
    let height = u32::try_from(doc.resolution.height_px).map_err(|_| {
        mismatch(
            "renderRequest.height",
            format!(
                "heightPx {} does not fit a render request height",
                doc.resolution.height_px
            ),
        )
    })?;
    let assets = authoritative_assets_in_manifest_order(doc, authoritative_assets)
        .map_err(|e| mismatch(&e.field, e.message.clone()))?;
    let mut objects = Vec::with_capacity(doc.nodes.len());
    for (i, node) in doc.nodes.iter().enumerate() {
        let asset_ref = match &node.asset_ref {
            Some(want) => {
                if !doc
                    .asset_manifest
                    .iter()
                    .any(|entry| &entry.asset_ref == want)
                {
                    return Err(mismatch(
                        &format!("nodes[{i}].assetRef"),
                        format!("asset {want} is not declared in the shot manifest"),
                    ));
                }
                Some(authoritative_assets.get(want).cloned().ok_or_else(|| {
                    mismatch(
                        &format!("nodes[{i}].assetRef"),
                        format!("asset {want} has no authoritative resolved artifact ref"),
                    )
                })?)
            }
            None => None,
        };
        objects.push(SceneObject {
            object_id: node.node_id.clone(),
            asset_ref,
            position: vec3_f32(node.transform.location),
            rotation_euler: vec3_f32(node.transform.rotation_euler_deg),
            scale: vec3_f32(node.transform.scale),
        });
    }
    Ok(RenderRequest {
        request_key,
        run_id,
        scene: ValidatedScene {
            scene_id: doc.shot_id.clone(),
            objects,
            lighting_anchor: doc
                .lights
                .first()
                .map(|light| light.light_id.clone())
                .unwrap_or_default(),
            prop_states: prop_states_from_doc(doc),
        },
        assets,
        camera: CameraSpec {
            position: vec3_f32(doc.camera.location),
            look_at: expected_look_at(doc),
            lens_mm: doc.camera.lens_mm as f32,
            aspect: aspect_string(doc),
        },
        frame_range,
        fps,
        width,
        height,
        timeout_secs,
        cancellation,
    })
}

/// Reject any render-affecting field of `request` that does not match the
/// validated shot document identically. Checked in
/// [`ValidatingShotRenderer::validate_doc_and_render`] (and therefore in
/// `validate_and_render`) before the inner renderer is ever called.
pub fn validate_render_request_matches_doc(
    doc: &ShotDocument,
    request: &RenderRequest,
    authoritative_assets: &BTreeMap<String, ArtifactRef>,
) -> Result<(), ShotDiagnostic> {
    let mismatch = |field: &str, message: String| {
        ShotDiagnostic::new(
            doc.shot_id.clone(),
            field.to_string(),
            ShotErrorCode::SchemaInvalid,
            message,
            format!(
                "make the render request match the validated shot document for field {field}; build it with render_request_from_doc"
            ),
        )
    };
    if request.scene.scene_id != doc.shot_id {
        return Err(mismatch(
            "renderRequest.scene.sceneId",
            format!(
                "scene_id {} does not match shotId {}",
                request.scene.scene_id, doc.shot_id
            ),
        ));
    }
    let want_start = u32::try_from(doc.frame_interval.start_frame).ok();
    let want_end = u32::try_from(doc.frame_interval.end_frame).ok();
    if want_start != Some(request.frame_range.start())
        || want_end != Some(request.frame_range.end())
    {
        return Err(mismatch(
            "renderRequest.frameRange",
            format!(
                "frame range [{}, {}) does not match shot interval [{}, {})",
                request.frame_range.start(),
                request.frame_range.end(),
                doc.frame_interval.start_frame,
                doc.frame_interval.end_frame
            ),
        ));
    }
    if u32::try_from(doc.fps).ok() != Some(request.fps.value()) {
        return Err(mismatch(
            "renderRequest.fps",
            format!(
                "fps {} does not match shot fps {}",
                request.fps.value(),
                doc.fps
            ),
        ));
    }
    if u32::try_from(doc.resolution.width_px).ok() != Some(request.width) {
        return Err(mismatch(
            "renderRequest.width",
            format!(
                "width {} does not match shot widthPx {}",
                request.width, doc.resolution.width_px
            ),
        ));
    }
    if u32::try_from(doc.resolution.height_px).ok() != Some(request.height) {
        return Err(mismatch(
            "renderRequest.height",
            format!(
                "height {} does not match shot heightPx {}",
                request.height, doc.resolution.height_px
            ),
        ));
    }
    if request.assets.len() != doc.asset_manifest.len() {
        return Err(mismatch(
            "renderRequest.assets",
            format!(
                "render request carries {} assets but the shot manifest declares {} pinned assets",
                request.assets.len(),
                doc.asset_manifest.len()
            ),
        ));
    }
    // Bind each declared asset ref to its authoritative resolved ref:
    // same length is not enough, every position must match exactly.
    let want_assets = authoritative_assets_in_manifest_order(doc, authoritative_assets)
        .map_err(|e| mismatch(&e.field, e.message.clone()))?;
    for (i, (got, want)) in request.assets.iter().zip(want_assets.iter()).enumerate() {
        if got != want {
            let declared = &doc.asset_manifest[i].asset_ref;
            return Err(mismatch(
                &format!("renderRequest.assets[{i}]"),
                format!(
                    "asset {declared} resolved ref does not match the authoritative artifact ref for that pinned ref"
                ),
            ));
        }
    }
    let want_anchor = doc
        .lights
        .first()
        .map(|light| light.light_id.as_str())
        .unwrap_or("");
    // Any declared light may anchor lighting; an undeclared anchor may not.
    if !want_anchor.is_empty()
        && !doc
            .lights
            .iter()
            .any(|light| light.light_id == request.scene.lighting_anchor)
    {
        return Err(mismatch(
            "renderRequest.scene.lightingAnchor",
            format!(
                "lighting_anchor {} is not a light declared by the shot",
                request.scene.lighting_anchor
            ),
        ));
    }
    if want_anchor.is_empty() && !request.scene.lighting_anchor.is_empty() {
        return Err(mismatch(
            "renderRequest.scene.lightingAnchor",
            format!(
                "lighting_anchor {} does not match a shot with no lights",
                request.scene.lighting_anchor
            ),
        ));
    }
    let want_prop_states = prop_states_from_doc(doc);
    if request.scene.prop_states != want_prop_states {
        return Err(mismatch(
            "renderRequest.scene.propStates",
            format!(
                "prop_states {:?} do not match the validated animation channels {:?}",
                request.scene.prop_states, want_prop_states
            ),
        ));
    }
    if request.scene.objects.len() != doc.nodes.len() {
        return Err(mismatch(
            "renderRequest.scene.objects",
            format!(
                "render request carries {} objects but the shot declares {} nodes",
                request.scene.objects.len(),
                doc.nodes.len()
            ),
        ));
    }
    for (i, (node, object)) in doc
        .nodes
        .iter()
        .zip(request.scene.objects.iter())
        .enumerate()
    {
        let base = format!("renderRequest.scene.objects[{i}]");
        if object.object_id != node.node_id {
            return Err(mismatch(
                &format!("{base}.objectId"),
                format!(
                    "object_id {} does not match nodeId {}",
                    object.object_id, node.node_id
                ),
            ));
        }
        let want_asset = match &node.asset_ref {
            Some(want) => {
                if !doc
                    .asset_manifest
                    .iter()
                    .any(|entry| &entry.asset_ref == want)
                {
                    return Err(mismatch(
                        &format!("nodes[{i}].assetRef"),
                        format!("asset {want} is not declared in the shot manifest"),
                    ));
                }
                let Some(authoritative) = authoritative_assets.get(want) else {
                    return Err(mismatch(
                        &format!("{base}.assetRef"),
                        format!("asset {want} has no authoritative resolved artifact ref"),
                    ));
                };
                Some(authoritative.clone())
            }
            None => None,
        };
        if object.asset_ref != want_asset {
            return Err(mismatch(
                &format!("{base}.assetRef"),
                format!(
                    "object {} asset ref does not match the shot node assetRef and manifest-ordered assets",
                    node.node_id
                ),
            ));
        }
        if object.position != vec3_f32(node.transform.location) {
            return Err(mismatch(
                &format!("{base}.position"),
                format!(
                    "object {} position {:?} does not match node transform location {:?}",
                    node.node_id, object.position, node.transform.location
                ),
            ));
        }
        if object.rotation_euler != vec3_f32(node.transform.rotation_euler_deg) {
            return Err(mismatch(
                &format!("{base}.rotationEuler"),
                format!(
                    "object {} rotation {:?} does not match node rotationEulerDeg {:?}",
                    node.node_id, object.rotation_euler, node.transform.rotation_euler_deg
                ),
            ));
        }
        if object.scale != vec3_f32(node.transform.scale) {
            return Err(mismatch(
                &format!("{base}.scale"),
                format!(
                    "object {} scale {:?} does not match node transform scale {:?}",
                    node.node_id, object.scale, node.transform.scale
                ),
            ));
        }
    }
    if request.camera.position != vec3_f32(doc.camera.location) {
        return Err(mismatch(
            "renderRequest.camera.position",
            format!(
                "camera position {:?} does not match camera location {:?}",
                request.camera.position, doc.camera.location
            ),
        ));
    }
    if request.camera.look_at != expected_look_at(doc) {
        let want = match &doc.camera.target {
            Some(target) => format!("target {target:?}"),
            None => format!("rotationEulerDeg {:?}", doc.camera.rotation_euler_deg),
        };
        return Err(mismatch(
            "renderRequest.camera.lookAt",
            format!(
                "camera look_at {:?} does not match shot camera aim ({want})",
                request.camera.look_at
            ),
        ));
    }
    if request.camera.lens_mm != doc.camera.lens_mm as f32 {
        return Err(mismatch(
            "renderRequest.camera.lensMm",
            format!(
                "camera lens_mm {} does not match shot lensMm {}",
                request.camera.lens_mm, doc.camera.lens_mm
            ),
        ));
    }
    let want_aspect = aspect_string(doc);
    if request.camera.aspect != want_aspect {
        return Err(mismatch(
            "renderRequest.camera.aspect",
            format!(
                "camera aspect {} does not match shot resolution aspect {want_aspect}",
                request.camera.aspect
            ),
        ));
    }
    Ok(())
}

/// Resolve every declared manifest entry through the authoritative
/// mapping, in manifest order. Fails on a missing entry, a duplicate
/// declaration, or an authoritative entry the shot does not declare, so
/// a substituted ref at the same position can never pass by length alone.
fn authoritative_assets_in_manifest_order(
    doc: &ShotDocument,
    authoritative_assets: &BTreeMap<String, ArtifactRef>,
) -> Result<Vec<ArtifactRef>, ShotDiagnostic> {
    let mut seen: HashSet<&str> = HashSet::new();
    let mut assets = Vec::with_capacity(doc.asset_manifest.len());
    for (i, entry) in doc.asset_manifest.iter().enumerate() {
        if !seen.insert(entry.asset_ref.as_str()) {
            return Err(ShotDiagnostic::new(
                doc.shot_id.clone(),
                format!("assetManifest[{i}].ref"),
                ShotErrorCode::SchemaInvalid,
                format!(
                    "asset {} is declared twice in the shot manifest",
                    entry.asset_ref
                ),
                "declare each pinned asset ref once in assetManifest",
            ));
        }
        let Some(resolved) = authoritative_assets.get(&entry.asset_ref) else {
            return Err(ShotDiagnostic::new(
                doc.shot_id.clone(),
                format!("renderRequest.assets[{i}]"),
                ShotErrorCode::SchemaInvalid,
                format!(
                    "asset {} has no authoritative resolved artifact ref",
                    entry.asset_ref
                ),
                "resolve every pinned asset ref through the authoritative mapping before rendering",
            ));
        };
        assets.push(resolved.clone());
    }
    if let Some(extra) = authoritative_assets
        .keys()
        .find(|key| !seen.contains(key.as_str()))
    {
        return Err(ShotDiagnostic::new(
            doc.shot_id.clone(),
            "renderRequest.assets",
            ShotErrorCode::SchemaInvalid,
            format!("authoritative asset {extra} is not declared in the shot manifest"),
            "provide authoritative refs for exactly the pinned assets the shot declares",
        ));
    }
    Ok(assets)
}

fn format_keyframe_value(value: &KeyframeValue) -> String {
    match value {
        KeyframeValue::Scalar(v) => format!("{v}"),
        KeyframeValue::Vec(values) => {
            let parts: Vec<String> = values.iter().map(|v| format!("{v}")).collect();
            format!("[{}]", parts.join(","))
        }
    }
}

/// Canonical deterministic summary of the validated animation channels
/// for [`ValidatedScene::prop_states`]: one `(target:property, state)`
/// entry per channel, sorted by target node and property, where the state
/// is `interpolation|frame=value|frame=value|in=value|out=value...`.
/// Nothing validated is silently dropped.
pub fn prop_states_from_doc(doc: &ShotDocument) -> Vec<(String, String)> {
    let mut states: Vec<(String, String)> = doc
        .channels
        .iter()
        .map(|channel| {
            let key = format!("{}:{}", channel.node_id, channel.property.as_str());
            let mut summary = channel.interpolation.as_str().to_string();
            for keyframe in &channel.keyframes {
                summary.push_str(&format!(
                    "|{}={}",
                    keyframe.frame,
                    format_keyframe_value(&keyframe.value)
                ));
                if let Some(handle) = &keyframe.handle_in {
                    summary.push_str(&format!("|in={}", format_keyframe_value(handle)));
                }
                if let Some(handle) = &keyframe.handle_out {
                    summary.push_str(&format!("|out={}", format_keyframe_value(handle)));
                }
            }
            (key, summary)
        })
        .collect();
    states.sort();
    states
}

fn vec3_f32(values: [f64; 3]) -> [f32; 3] {
    [values[0] as f32, values[1] as f32, values[2] as f32]
}

fn aspect_string(doc: &ShotDocument) -> String {
    let (Ok(width), Ok(height)) = (
        u64::try_from(doc.resolution.width_px),
        u64::try_from(doc.resolution.height_px),
    ) else {
        return format!("{}:{}", doc.resolution.width_px, doc.resolution.height_px);
    };
    let mut a = width;
    let mut b = height;
    while b != 0 {
        let r = a % b;
        a = b;
        b = r;
    }
    let divisor = if a == 0 { 1 } else { a };
    format!("{}:{}", width / divisor, height / divisor)
}

/// `look_at` for a shot camera: its `target` when present, otherwise
/// `location + forward`, where forward is the +Y axis (v1 forward) rotated
/// by `rotationEulerDeg` as Rz * Ry * Rx in the x-right, y-forward, z-up
/// coordinate system.
fn expected_look_at(doc: &ShotDocument) -> [f32; 3] {
    if let Some(target) = &doc.camera.target {
        return vec3_f32(*target);
    }
    let Some(rotation) = &doc.camera.rotation_euler_deg else {
        return vec3_f32(doc.camera.location);
    };
    let (rx, ry, rz) = (
        rotation[0].to_radians(),
        rotation[1].to_radians(),
        rotation[2].to_radians(),
    );
    let forward = [
        rz.cos() * ry.sin() * rx.sin() - rz.sin() * rx.cos(),
        rz.sin() * ry.sin() * rx.sin() + rz.cos() * rx.cos(),
        ry.cos() * rx.sin(),
    ];
    vec3_f32([
        doc.camera.location[0] + forward[0],
        doc.camera.location[1] + forward[1],
        doc.camera.location[2] + forward[2],
    ])
}

/// Parse and fully validate raw shot JSON. On success returns the typed
/// document; on failure a diagnostic naming the exact shot and field.
pub fn validate_shot_json(
    raw: &str,
    expected_project_ref: &str,
    permitted_assets: &[String],
    limits: &ShotValidationLimits,
) -> Result<ShotDocument, ShotDiagnostic> {
    let doc = parse_shot_json_with_limits(raw, limits)?;
    validate_shot(&doc, expected_project_ref, permitted_assets, limits)?;
    Ok(doc)
}

// ---------------------------------------------------------------------------
// Strict JSON parsing: no duplicate keys, no NaN/Infinity, bounded depth.
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
enum JsonValue {
    Null,
    Bool(bool),
    /// Integer tokens, parsed exactly as `i64` (never via lossy `f64`).
    Int(i64),
    Number(f64),
    Str(String),
    Array(Vec<JsonValue>),
    Object(Vec<(String, JsonValue)>),
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
    duplicate: Option<(String, String)>,
    depth: usize,
    max_depth: usize,
    max_elements: usize,
    max_string_bytes: usize,
    elements_seen: usize,
}

impl<'a> JsonParser<'a> {
    fn new_with_limits(input: &'a str, limits: &ShotValidationLimits) -> Self {
        Self {
            bytes: input.as_bytes(),
            pos: 0,
            duplicate: None,
            depth: 0,
            max_depth: limits.max_json_depth,
            max_elements: limits.max_json_elements,
            max_string_bytes: limits.max_string_bytes,
            elements_seen: 0,
        }
    }

    fn resource_error(&self, path: &str, message: String) -> ShotDiagnostic {
        ShotDiagnostic::new(
            "",
            if path.is_empty() {
                "$".to_string()
            } else {
                path.to_string()
            },
            ShotErrorCode::ResourceLimitExceeded,
            message,
            "shrink or split the shot JSON so it stays within the configured JSON resource limits",
        )
    }

    fn count_element(&mut self, path: &str) -> Result<(), ShotDiagnostic> {
        self.elements_seen += 1;
        if self.elements_seen > self.max_elements {
            return Err(self.resource_error(
                path,
                format!(
                    "JSON element count exceeds the limit of {}",
                    self.max_elements
                ),
            ));
        }
        Ok(())
    }

    fn error(&self, path: &str, message: &str) -> ShotDiagnostic {
        ShotDiagnostic::new(
            "",
            if path.is_empty() {
                "$".to_string()
            } else {
                path.to_string()
            },
            ShotErrorCode::InvalidJson,
            message.to_string(),
            "fix the JSON syntax; duplicate keys and non-standard constants are rejected",
        )
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn skip_ws(&mut self) {
        while matches!(
            self.peek(),
            Some(b' ') | Some(b'\t') | Some(b'\n') | Some(b'\r')
        ) {
            self.pos += 1;
        }
    }

    fn expect(&mut self, byte: u8, path: &str) -> Result<(), ShotDiagnostic> {
        if self.peek() == Some(byte) {
            self.pos += 1;
            Ok(())
        } else {
            Err(self.error(path, "unexpected character in JSON"))
        }
    }

    fn parse_value(&mut self, path: &str) -> Result<JsonValue, ShotDiagnostic> {
        self.count_element(path)?;
        self.depth += 1;
        if self.depth > self.max_depth {
            self.depth -= 1;
            return Err(self.resource_error(
                path,
                format!("JSON nesting exceeds the depth limit of {}", self.max_depth),
            ));
        }
        let result = self.parse_value_inner(path);
        self.depth -= 1;
        result
    }

    fn parse_value_inner(&mut self, path: &str) -> Result<JsonValue, ShotDiagnostic> {
        self.skip_ws();
        match self.peek() {
            Some(b'{') => self.parse_object(path),
            Some(b'[') => self.parse_array(path),
            Some(b'"') => Ok(JsonValue::Str(self.parse_string(path)?)),
            Some(b't') => self.parse_literal("true", JsonValue::Bool(true), path),
            Some(b'f') => self.parse_literal("false", JsonValue::Bool(false), path),
            Some(b'n') => self.parse_literal("null", JsonValue::Null, path),
            Some(b'-') | Some(b'0'..=b'9') => self.parse_number(path),
            _ => Err(self.error(
                path,
                "invalid JSON value (NaN and Infinity are not JSON numbers)",
            )),
        }
    }

    fn parse_literal(
        &mut self,
        literal: &str,
        value: JsonValue,
        path: &str,
    ) -> Result<JsonValue, ShotDiagnostic> {
        if self.bytes[self.pos..].starts_with(literal.as_bytes()) {
            self.pos += literal.len();
            Ok(value)
        } else {
            Err(self.error(path, "invalid JSON literal"))
        }
    }

    fn parse_number(&mut self, path: &str) -> Result<JsonValue, ShotDiagnostic> {
        let start = self.pos;
        let mut is_integer = true;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        match self.peek() {
            Some(b'0') => self.pos += 1,
            Some(b'1'..=b'9') => {
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.pos += 1;
                }
            }
            _ => return Err(self.error(path, "invalid JSON number")),
        }
        if self.peek() == Some(b'.') {
            is_integer = false;
            self.pos += 1;
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(self.error(path, "invalid JSON number fraction"));
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        if matches!(self.peek(), Some(b'e') | Some(b'E')) {
            is_integer = false;
            self.pos += 1;
            if matches!(self.peek(), Some(b'+') | Some(b'-')) {
                self.pos += 1;
            }
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(self.error(path, "invalid JSON number exponent"));
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        let text = std::str::from_utf8(&self.bytes[start..self.pos]).unwrap_or("");
        if is_integer {
            // Exact path: 9223372036854775808 is rejected here instead of
            // rounding through f64 to 2^63 and saturating to i64::MAX.
            return text
                .parse::<i64>()
                .map(JsonValue::Int)
                .map_err(|_| self.error(path, "JSON integer is out of range"));
        }
        let number: f64 = text
            .parse()
            .map_err(|_| self.error(path, "JSON number is out of range"))?;
        if !number.is_finite() {
            return Err(self.error(path, "JSON number is out of range"));
        }
        Ok(JsonValue::Number(number))
    }

    fn parse_hex4(&mut self, path: &str) -> Result<u32, ShotDiagnostic> {
        let mut value: u32 = 0;
        for _ in 0..4 {
            let byte = self
                .peek()
                .ok_or_else(|| self.error(path, "truncated \\u escape"))?;
            let digit = (byte as char)
                .to_digit(16)
                .ok_or_else(|| self.error(path, "invalid \\u escape"))?;
            value = value * 16 + digit;
            self.pos += 1;
        }
        Ok(value)
    }

    fn parse_string(&mut self, path: &str) -> Result<String, ShotDiagnostic> {
        self.expect(b'"', path)?;
        let mut out = String::new();
        loop {
            if out.len() > self.max_string_bytes {
                return Err(self.resource_error(
                    path,
                    format!(
                        "JSON string exceeds the limit of {} bytes",
                        self.max_string_bytes
                    ),
                ));
            }
            let byte = self
                .peek()
                .ok_or_else(|| self.error(path, "unterminated JSON string"))?;
            self.pos += 1;
            match byte {
                b'"' => {
                    if out.len() > self.max_string_bytes {
                        return Err(self.resource_error(
                            path,
                            format!(
                                "JSON string exceeds the limit of {} bytes",
                                self.max_string_bytes
                            ),
                        ));
                    }
                    return Ok(out);
                }
                b'\\' => {
                    let esc = self
                        .peek()
                        .ok_or_else(|| self.error(path, "unterminated JSON escape"))?;
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{8}'),
                        b'f' => out.push('\u{c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let first = self.parse_hex4(path)?;
                            if (0xD800..0xDC00).contains(&first) {
                                if self.peek() == Some(b'\\')
                                    && self.bytes.get(self.pos + 1) == Some(&b'u')
                                {
                                    self.pos += 2;
                                    let second = self.parse_hex4(path)?;
                                    if !(0xDC00..0xE000).contains(&second) {
                                        return Err(self.error(path, "invalid surrogate pair"));
                                    }
                                    let combined =
                                        0x10000 + (((first - 0xD800) << 10) | (second - 0xDC00));
                                    out.push(char::from_u32(combined).unwrap_or('\u{fffd}'));
                                } else {
                                    return Err(self.error(path, "lone surrogate in JSON string"));
                                }
                            } else if (0xDC00..0xE000).contains(&first) {
                                return Err(self.error(path, "lone surrogate in JSON string"));
                            } else {
                                out.push(char::from_u32(first).unwrap_or('\u{fffd}'));
                            }
                        }
                        _ => return Err(self.error(path, "invalid JSON string escape")),
                    }
                }
                0x00..=0x1F => {
                    return Err(self.error(path, "unescaped control character in JSON string"));
                }
                _ => {
                    // Re-decode the full UTF-8 scalar starting at byte.
                    let start = self.pos - 1;
                    let rest = std::str::from_utf8(&self.bytes[start..])
                        .map_err(|_| self.error(path, "invalid UTF-8 in JSON string"))?;
                    let ch = rest.chars().next().unwrap_or('\u{fffd}');
                    out.push(ch);
                    self.pos = start + ch.len_utf8();
                }
            }
        }
    }

    fn parse_array(&mut self, path: &str) -> Result<JsonValue, ShotDiagnostic> {
        self.expect(b'[', path)?;
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(JsonValue::Array(items));
        }
        loop {
            let index = items.len();
            let child_path = format!("{path}[{index}]");
            items.push(self.parse_value(&child_path)?);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(JsonValue::Array(items));
                }
                _ => return Err(self.error(path, "expected ',' or ']' in JSON array")),
            }
        }
    }

    fn parse_object(&mut self, path: &str) -> Result<JsonValue, ShotDiagnostic> {
        self.expect(b'{', path)?;
        let mut entries: Vec<(String, JsonValue)> = Vec::new();
        let mut keys: HashSet<String> = HashSet::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(JsonValue::Object(entries));
        }
        loop {
            self.skip_ws();
            self.count_element(path)?;
            let key = self.parse_string(path)?;
            let child_path = if path.is_empty() {
                key.clone()
            } else {
                format!("{path}.{key}")
            };
            if !keys.insert(key.clone()) && self.duplicate.is_none() {
                self.duplicate = Some((path.to_string(), key.clone()));
            }
            self.skip_ws();
            self.expect(b':', path)?;
            let value = self.parse_value(&child_path)?;
            entries.push((key, value));
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(JsonValue::Object(entries));
                }
                _ => return Err(self.error(path, "expected ',' or '}' in JSON object")),
            }
        }
    }
}

fn lenient_shot_id(raw: &str) -> String {
    // Best-effort shotId recovery for diagnostics when parsing itself fails.
    let Some(at) = raw.find("\"shotId\"") else {
        return String::new();
    };
    let rest = &raw[at + "\"shotId\"".len()..];
    let Some(quote) = rest.find('"') else {
        return String::new();
    };
    let after = &rest[quote + 1..];
    let end = after.find(['"', '\\']).unwrap_or(after.len());
    after[..end].to_string()
}

fn object_get<'a>(value: &'a JsonValue, key: &str) -> Option<&'a JsonValue> {
    match value {
        JsonValue::Object(entries) => entries.iter().find(|(k, _)| k == key).map(|(_, v)| v),
        _ => None,
    }
}

fn extract_shot_id(root: &JsonValue, raw: &str) -> String {
    match object_get(root, "shotId") {
        Some(JsonValue::Str(text)) => text.clone(),
        _ => lenient_shot_id(raw),
    }
}

fn find_forbidden(value: &JsonValue, path: &str) -> Option<(String, String)> {
    match value {
        JsonValue::Object(entries) => {
            for (key, child) in entries {
                let child_path = if path.is_empty() {
                    key.clone()
                } else {
                    format!("{path}.{key}")
                };
                if FORBIDDEN_KEYS.contains(&key.as_str()) {
                    return Some((child_path, key.clone()));
                }
                if let Some(found) = find_forbidden(child, &child_path) {
                    return Some(found);
                }
            }
            None
        }
        JsonValue::Array(items) => {
            for (index, child) in items.iter().enumerate() {
                if let Some(found) = find_forbidden(child, &format!("{path}[{index}]")) {
                    return Some(found);
                }
            }
            None
        }
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// JSON value -> typed ShotDocument conversion (schema-shape step).
// ---------------------------------------------------------------------------

fn schema_err(shot_id: &str, field: &str, message: String) -> ShotDiagnostic {
    ShotDiagnostic::new(
        shot_id.to_string(),
        field.to_string(),
        ShotErrorCode::SchemaInvalid,
        message,
        format!("repair field {field} to match the slate.shot.v1 schema"),
    )
}

fn as_object<'a>(
    value: &'a JsonValue,
    shot_id: &str,
    field: &str,
) -> Result<&'a [(String, JsonValue)], ShotDiagnostic> {
    match value {
        JsonValue::Object(entries) => Ok(entries),
        _ => Err(schema_err(
            shot_id,
            field,
            format!("{field} must be an object"),
        )),
    }
}

fn check_allowed(
    entries: &[(String, JsonValue)],
    allowed: &[&str],
    shot_id: &str,
    path: &str,
) -> Result<(), ShotDiagnostic> {
    for (key, _) in entries {
        if !allowed.contains(&key.as_str()) {
            let field = if path.is_empty() {
                key.clone()
            } else {
                format!("{path}.{key}")
            };
            return Err(ShotDiagnostic::new(
                shot_id.to_string(),
                field,
                ShotErrorCode::SchemaInvalid,
                format!("unknown field {key} is not part of slate.shot.v1"),
                "remove the unknown field; v1 objects are closed (additionalProperties: false)",
            ));
        }
    }
    Ok(())
}

fn required<'a>(
    entries: &'a [(String, JsonValue)],
    key: &str,
    shot_id: &str,
    path: &str,
) -> Result<&'a JsonValue, ShotDiagnostic> {
    entries
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v)
        .ok_or_else(|| {
            let field = if path.is_empty() {
                key.to_string()
            } else {
                format!("{path}.{key}")
            };
            schema_err(shot_id, &field, format!("missing required field {key}"))
        })
}

fn as_string(value: &JsonValue, shot_id: &str, field: &str) -> Result<String, ShotDiagnostic> {
    match value {
        JsonValue::Str(text) => Ok(text.clone()),
        _ => Err(schema_err(
            shot_id,
            field,
            format!("{field} must be a string"),
        )),
    }
}

fn as_bool(value: &JsonValue, shot_id: &str, field: &str) -> Result<bool, ShotDiagnostic> {
    match value {
        JsonValue::Bool(flag) => Ok(*flag),
        _ => Err(schema_err(
            shot_id,
            field,
            format!("{field} must be a boolean"),
        )),
    }
}

fn as_f64(value: &JsonValue, shot_id: &str, field: &str) -> Result<f64, ShotDiagnostic> {
    match value {
        JsonValue::Int(integer) => Ok(*integer as f64),
        JsonValue::Number(number) => Ok(*number),
        _ => Err(schema_err(
            shot_id,
            field,
            format!("{field} must be a number"),
        )),
    }
}

fn as_i64(value: &JsonValue, shot_id: &str, field: &str) -> Result<i64, ShotDiagnostic> {
    match value {
        JsonValue::Int(integer) => Ok(*integer),
        // Float-form tokens (fraction/exponent) must convert exactly:
        // `i64::MAX as f64` rounds up to 2^63, so the upper bound is strict.
        JsonValue::Number(number)
            if number.fract() == 0.0
                && *number >= i64::MIN as f64
                && *number < 9_223_372_036_854_775_808.0 =>
        {
            Ok(*number as i64)
        }
        _ => Err(schema_err(
            shot_id,
            field,
            format!("{field} must be an integer"),
        )),
    }
}

fn as_array<'a>(
    value: &'a JsonValue,
    shot_id: &str,
    field: &str,
) -> Result<&'a [JsonValue], ShotDiagnostic> {
    match value {
        JsonValue::Array(items) => Ok(items),
        _ => Err(schema_err(
            shot_id,
            field,
            format!("{field} must be an array"),
        )),
    }
}

fn as_vec<const N: usize>(
    value: &JsonValue,
    shot_id: &str,
    field: &str,
) -> Result<[f64; N], ShotDiagnostic> {
    let items = as_array(value, shot_id, field)?;
    if items.len() != N {
        return Err(schema_err(
            shot_id,
            field,
            format!("{field} must have exactly {N} numeric components"),
        ));
    }
    let mut out = [0.0; N];
    for (slot, item) in out.iter_mut().zip(items.iter()) {
        *slot = as_f64(item, shot_id, field)?;
    }
    Ok(out)
}

fn convert_geometry(
    value: &JsonValue,
    shot_id: &str,
    path: &str,
) -> Result<GeometryDef, ShotDiagnostic> {
    let entries = as_object(value, shot_id, path)?;
    let shape = as_string(
        required(entries, "shape", shot_id, path)?,
        shot_id,
        &format!("{path}.shape"),
    )?;
    let field = |key: &str| format!("{path}.{key}");
    let geometry = match shape.as_str() {
        "box" => {
            check_allowed(entries, &["shape", "size"], shot_id, path)?;
            GeometryDef::Box {
                size: as_vec(
                    required(entries, "size", shot_id, path)?,
                    shot_id,
                    &field("size"),
                )?,
            }
        }
        "plane" => {
            check_allowed(entries, &["shape", "size"], shot_id, path)?;
            GeometryDef::Plane {
                size: as_vec(
                    required(entries, "size", shot_id, path)?,
                    shot_id,
                    &field("size"),
                )?,
            }
        }
        "sphere" => {
            check_allowed(entries, &["shape", "radius"], shot_id, path)?;
            GeometryDef::Sphere {
                radius: as_f64(
                    required(entries, "radius", shot_id, path)?,
                    shot_id,
                    &field("radius"),
                )?,
            }
        }
        "cylinder" | "cone" => {
            check_allowed(entries, &["shape", "radius", "depth"], shot_id, path)?;
            let radius = as_f64(
                required(entries, "radius", shot_id, path)?,
                shot_id,
                &field("radius"),
            )?;
            let depth = as_f64(
                required(entries, "depth", shot_id, path)?,
                shot_id,
                &field("depth"),
            )?;
            if shape == "cylinder" {
                GeometryDef::Cylinder { radius, depth }
            } else {
                GeometryDef::Cone { radius, depth }
            }
        }
        "torus" => {
            check_allowed(
                entries,
                &["shape", "majorRadius", "minorRadius"],
                shot_id,
                path,
            )?;
            GeometryDef::Torus {
                major_radius: as_f64(
                    required(entries, "majorRadius", shot_id, path)?,
                    shot_id,
                    &field("majorRadius"),
                )?,
                minor_radius: as_f64(
                    required(entries, "minorRadius", shot_id, path)?,
                    shot_id,
                    &field("minorRadius"),
                )?,
            }
        }
        other => GeometryDef::Unsupported {
            shape: other.to_string(),
        },
    };
    Ok(geometry)
}

fn convert_transform(
    value: &JsonValue,
    shot_id: &str,
    path: &str,
) -> Result<Transform3D, ShotDiagnostic> {
    let entries = as_object(value, shot_id, path)?;
    check_allowed(
        entries,
        &["location", "rotationEulerDeg", "scale"],
        shot_id,
        path,
    )?;
    Ok(Transform3D {
        location: as_vec(
            required(entries, "location", shot_id, path)?,
            shot_id,
            &format!("{path}.location"),
        )?,
        rotation_euler_deg: as_vec(
            required(entries, "rotationEulerDeg", shot_id, path)?,
            shot_id,
            &format!("{path}.rotationEulerDeg"),
        )?,
        scale: as_vec(
            required(entries, "scale", shot_id, path)?,
            shot_id,
            &format!("{path}.scale"),
        )?,
    })
}

fn convert_light(value: &JsonValue, shot_id: &str, path: &str) -> Result<LightDef, ShotDiagnostic> {
    let entries = as_object(value, shot_id, path)?;
    let kind_name = as_string(
        required(entries, "type", shot_id, path)?,
        shot_id,
        &format!("{path}.type"),
    )?;
    let (kind, allowed): (LightKind, &[&str]) = match kind_name.as_str() {
        "point" => (
            LightKind::Point,
            &[
                "lightId",
                "type",
                "location",
                "colorHex",
                "energy",
                "castShadow",
            ],
        ),
        "sun" => (
            LightKind::Sun,
            &[
                "lightId",
                "type",
                "location",
                "rotationEulerDeg",
                "colorHex",
                "energy",
                "castShadow",
                "angleDeg",
            ],
        ),
        "spot" => (
            LightKind::Spot,
            &[
                "lightId",
                "type",
                "location",
                "rotationEulerDeg",
                "colorHex",
                "energy",
                "castShadow",
                "spotSizeDeg",
                "spotBlend",
            ],
        ),
        "area" => (
            LightKind::Area,
            &[
                "lightId",
                "type",
                "location",
                "rotationEulerDeg",
                "colorHex",
                "energy",
                "castShadow",
                "size",
            ],
        ),
        _ => (
            LightKind::Unsupported,
            &[
                "lightId",
                "type",
                "location",
                "rotationEulerDeg",
                "colorHex",
                "energy",
                "castShadow",
                "angleDeg",
                "spotSizeDeg",
                "spotBlend",
                "size",
            ],
        ),
    };
    if kind != LightKind::Unsupported {
        check_allowed(entries, allowed, shot_id, path)?;
    }
    let optional_vec3 = |key: &str| -> Result<Option<[f64; 3]>, ShotDiagnostic> {
        match entries.iter().find(|(k, _)| k == key) {
            Some((_, v)) => Ok(Some(as_vec(v, shot_id, &format!("{path}.{key}"))?)),
            None => Ok(None),
        }
    };
    let optional_f64 = |key: &str| -> Result<Option<f64>, ShotDiagnostic> {
        match entries.iter().find(|(k, _)| k == key) {
            Some((_, v)) => Ok(Some(as_f64(v, shot_id, &format!("{path}.{key}"))?)),
            None => Ok(None),
        }
    };
    let location = match entries.iter().find(|(k, _)| k == "location") {
        Some((_, v)) => as_vec(v, shot_id, &format!("{path}.location"))?,
        None if kind == LightKind::Unsupported => [0.0, 0.0, 0.0],
        None => {
            return Err(schema_err(
                shot_id,
                &format!("{path}.location"),
                "missing required field location".to_string(),
            ));
        }
    };
    let text_or_default = |key: &str| -> Result<String, ShotDiagnostic> {
        match entries.iter().find(|(k, _)| k == key) {
            Some((_, v)) => as_string(v, shot_id, &format!("{path}.{key}")),
            None if kind == LightKind::Unsupported => Ok(String::new()),
            None => Err(schema_err(
                shot_id,
                &format!("{path}.{key}"),
                format!("missing required field {key}"),
            )),
        }
    };
    let number_or_default = |key: &str| -> Result<f64, ShotDiagnostic> {
        match entries.iter().find(|(k, _)| k == key) {
            Some((_, v)) => as_f64(v, shot_id, &format!("{path}.{key}")),
            None if kind == LightKind::Unsupported => Ok(0.0),
            None => Err(schema_err(
                shot_id,
                &format!("{path}.{key}"),
                format!("missing required field {key}"),
            )),
        }
    };
    let size = match entries.iter().find(|(k, _)| k == "size") {
        Some((_, v)) => Some(as_vec(v, shot_id, &format!("{path}.size"))?),
        None => None,
    };
    Ok(LightDef {
        light_id: text_or_default("lightId")?,
        kind,
        kind_name,
        location,
        rotation_euler_deg: optional_vec3("rotationEulerDeg")?,
        color_hex: text_or_default("colorHex")?,
        energy: number_or_default("energy")?,
        cast_shadow: match entries.iter().find(|(k, _)| k == "castShadow") {
            Some((_, v)) => as_bool(v, shot_id, &format!("{path}.castShadow"))?,
            None if kind == LightKind::Unsupported => false,
            None => {
                return Err(schema_err(
                    shot_id,
                    &format!("{path}.castShadow"),
                    "missing required field castShadow".to_string(),
                ));
            }
        },
        angle_deg: optional_f64("angleDeg")?,
        spot_size_deg: optional_f64("spotSizeDeg")?,
        spot_blend: optional_f64("spotBlend")?,
        size,
    })
}

fn convert_keyframe_value(
    value: &JsonValue,
    shot_id: &str,
    field: &str,
) -> Result<KeyframeValue, ShotDiagnostic> {
    match value {
        JsonValue::Int(integer) => Ok(KeyframeValue::Scalar(*integer as f64)),
        JsonValue::Number(number) => Ok(KeyframeValue::Scalar(*number)),
        JsonValue::Array(items) => {
            let mut numbers = Vec::with_capacity(items.len());
            for item in items {
                numbers.push(as_f64(item, shot_id, field)?);
            }
            Ok(KeyframeValue::Vec(numbers))
        }
        _ => Err(schema_err(
            shot_id,
            field,
            format!("{field} must be a number or an array of numbers"),
        )),
    }
}

/// Parse raw shot JSON into a typed [`ShotDocument`] (steps 1–3 of the
/// pipeline: strict JSON, version dispatch, forbidden-key and schema-shape
/// checks). Semantic validation is [`validate_shot`]'s job.
pub fn parse_shot_json(raw: &str) -> Result<ShotDocument, ShotDiagnostic> {
    parse_shot_json_with_limits(raw, &ShotValidationLimits::default())
}

fn parse_shot_json_with_limits(
    raw: &str,
    limits: &ShotValidationLimits,
) -> Result<ShotDocument, ShotDiagnostic> {
    // Byte ceiling first: an oversized document is rejected before the
    // parser allocates any JSON tree proportional to its size.
    if raw.len() > limits.max_json_bytes {
        return Err(ShotDiagnostic::new(
            lenient_shot_id(raw),
            "$",
            ShotErrorCode::ResourceLimitExceeded,
            format!(
                "shot JSON is {} bytes, exceeding the limit of {} bytes",
                raw.len(),
                limits.max_json_bytes
            ),
            "shrink or split the shot JSON so it stays within max_json_bytes",
        ));
    }
    let mut parser = JsonParser::new_with_limits(raw, limits);
    // Parser diagnostics carry no shot id yet; backfill the leniently
    // recovered one so every diagnostic names the exact shot.
    let with_shot_id = |mut diagnostic: ShotDiagnostic| {
        if diagnostic.shot_id.is_empty() {
            diagnostic.shot_id = sanitize_shot_text(&lenient_shot_id(raw));
        }
        diagnostic
    };
    let root = parser.parse_value("").map_err(&with_shot_id)?;
    parser.skip_ws();
    if parser.pos != parser.bytes.len() {
        return Err(with_shot_id(
            parser.error("", "trailing characters after the JSON document"),
        ));
    }
    let shot_id = extract_shot_id(&root, raw);
    if let Some((path, key)) = &parser.duplicate {
        let field = if path.is_empty() {
            key.clone()
        } else {
            format!("{path}.{key}")
        };
        return Err(ShotDiagnostic::new(
            shot_id.clone(),
            field,
            ShotErrorCode::InvalidJson,
            format!("duplicate JSON key {key}"),
            "remove the duplicate key; JSON objects in a shot must not repeat keys",
        ));
    }
    let root_entries = match &root {
        JsonValue::Object(entries) => entries.clone(),
        _ => {
            return Err(ShotDiagnostic::new(
                shot_id.clone(),
                "$",
                ShotErrorCode::SchemaInvalid,
                "a shot document must be a JSON object",
                "provide a slate.shot.v1 object",
            ));
        }
    };
    // Step 2: version dispatch before any v1 schema work.
    let version_ok = match object_get(&root, "schemaVersion") {
        Some(JsonValue::Int(1)) => true,
        Some(JsonValue::Number(n)) => *n == 1.0 && n.fract() == 0.0,
        _ => false,
    };
    if !version_ok {
        return Err(ShotDiagnostic::new(
            shot_id.clone(),
            "schemaVersion",
            ShotErrorCode::UnsupportedSchemaVersion,
            "schemaVersion must be the integer 1",
            "set schemaVersion to 1 and schema to \"slate.shot.v1\"",
        ));
    }
    // Step 3, classification precedence first: forbidden executable keys.
    if let Some((field, key)) = find_forbidden(&root, "") {
        return Err(ShotDiagnostic::new(
            shot_id.clone(),
            field,
            ShotErrorCode::ArbitraryScriptForbidden,
            format!("forbidden executable field {key} can never appear in declarative shot data"),
            format!("remove the {key} field; shots carry data only, never scripts, expressions, drivers, or paths"),
        ));
    }
    check_allowed(
        &root_entries,
        &[
            "$schema",
            "schema",
            "schemaVersion",
            "title",
            "description",
            "shotId",
            "shortRef",
            "projectRef",
            "setRef",
            "fps",
            "frameInterval",
            "resolution",
            "coordinateSystem",
            "assetManifest",
            "materials",
            "nodes",
            "lights",
            "camera",
            "animation",
        ],
        &shot_id,
        "",
    )?;
    let get = |key: &str| required(&root_entries, key, &shot_id, "");
    let schema = as_string(get("schema")?, &shot_id, "schema")?;
    let title = match root_entries.iter().find(|(k, _)| k == "title") {
        Some((_, v)) => Some(as_string(v, &shot_id, "title")?),
        None => None,
    };
    let interval_entries = as_object(get("frameInterval")?, &shot_id, "frameInterval")?.to_vec();
    check_allowed(
        &interval_entries,
        &["startFrame", "endFrame"],
        &shot_id,
        "frameInterval",
    )?;
    let resolution_entries = as_object(get("resolution")?, &shot_id, "resolution")?.to_vec();
    check_allowed(
        &resolution_entries,
        &["widthPx", "heightPx"],
        &shot_id,
        "resolution",
    )?;
    let cs_entries = as_object(get("coordinateSystem")?, &shot_id, "coordinateSystem")?.to_vec();
    check_allowed(
        &cs_entries,
        &["handedness", "upAxis", "forwardAxis", "rightAxis", "units"],
        &shot_id,
        "coordinateSystem",
    )?;
    let cs_field = |key: &str| -> Result<String, ShotDiagnostic> {
        as_string(
            required(&cs_entries, key, &shot_id, "coordinateSystem")?,
            &shot_id,
            &format!("coordinateSystem.{key}"),
        )
    };
    let mut asset_manifest = Vec::new();
    for (i, entry) in as_array(get("assetManifest")?, &shot_id, "assetManifest")?
        .iter()
        .enumerate()
    {
        let path = format!("assetManifest[{i}]");
        let entries = as_object(entry, &shot_id, &path)?.to_vec();
        check_allowed(&entries, &["ref", "revision"], &shot_id, &path)?;
        asset_manifest.push(AssetDeclaration {
            asset_ref: as_string(
                required(&entries, "ref", &shot_id, &path)?,
                &shot_id,
                &format!("{path}.ref"),
            )?,
            revision: as_i64(
                required(&entries, "revision", &shot_id, &path)?,
                &shot_id,
                &format!("{path}.revision"),
            )?,
        });
    }
    let mut materials = Vec::new();
    for (i, entry) in as_array(get("materials")?, &shot_id, "materials")?
        .iter()
        .enumerate()
    {
        let path = format!("materials[{i}]");
        let entries = as_object(entry, &shot_id, &path)?.to_vec();
        check_allowed(
            &entries,
            &[
                "materialId",
                "type",
                "baseColorHex",
                "roughness",
                "metallic",
                "emissiveHex",
                "emissiveStrength",
            ],
            &shot_id,
            &path,
        )?;
        let optional_string = |key: &str| -> Result<Option<String>, ShotDiagnostic> {
            match entries.iter().find(|(k, _)| k == key) {
                Some((_, v)) => Ok(Some(as_string(v, &shot_id, &format!("{path}.{key}"))?)),
                None => Ok(None),
            }
        };
        let optional_number = |key: &str| -> Result<Option<f64>, ShotDiagnostic> {
            match entries.iter().find(|(k, _)| k == key) {
                Some((_, v)) => Ok(Some(as_f64(v, &shot_id, &format!("{path}.{key}"))?)),
                None => Ok(None),
            }
        };
        materials.push(MaterialDef {
            material_id: as_string(
                required(&entries, "materialId", &shot_id, &path)?,
                &shot_id,
                &format!("{path}.materialId"),
            )?,
            material_type: as_string(
                required(&entries, "type", &shot_id, &path)?,
                &shot_id,
                &format!("{path}.type"),
            )?,
            base_color_hex: as_string(
                required(&entries, "baseColorHex", &shot_id, &path)?,
                &shot_id,
                &format!("{path}.baseColorHex"),
            )?,
            roughness: as_f64(
                required(&entries, "roughness", &shot_id, &path)?,
                &shot_id,
                &format!("{path}.roughness"),
            )?,
            metallic: as_f64(
                required(&entries, "metallic", &shot_id, &path)?,
                &shot_id,
                &format!("{path}.metallic"),
            )?,
            emissive_hex: optional_string("emissiveHex")?,
            emissive_strength: optional_number("emissiveStrength")?,
        });
    }
    let mut nodes = Vec::new();
    for (i, entry) in as_array(get("nodes")?, &shot_id, "nodes")?
        .iter()
        .enumerate()
    {
        let path = format!("nodes[{i}]");
        let entries = as_object(entry, &shot_id, &path)?.to_vec();
        check_allowed(
            &entries,
            &[
                "nodeId",
                "assetRef",
                "geometry",
                "materialRef",
                "transform",
                "parentNodeId",
            ],
            &shot_id,
            &path,
        )?;
        let optional_string = |key: &str| -> Result<Option<String>, ShotDiagnostic> {
            match entries.iter().find(|(k, _)| k == key) {
                Some((_, v)) => Ok(Some(as_string(v, &shot_id, &format!("{path}.{key}"))?)),
                None => Ok(None),
            }
        };
        let geometry = match entries.iter().find(|(k, _)| k == "geometry") {
            Some((_, v)) => Some(convert_geometry(v, &shot_id, &format!("{path}.geometry"))?),
            None => None,
        };
        nodes.push(SceneNode {
            node_id: as_string(
                required(&entries, "nodeId", &shot_id, &path)?,
                &shot_id,
                &format!("{path}.nodeId"),
            )?,
            asset_ref: optional_string("assetRef")?,
            geometry,
            material_ref: optional_string("materialRef")?,
            parent_node_id: optional_string("parentNodeId")?,
            transform: convert_transform(
                required(&entries, "transform", &shot_id, &path)?,
                &shot_id,
                &format!("{path}.transform"),
            )?,
        });
    }
    let mut lights = Vec::new();
    for (i, entry) in as_array(get("lights")?, &shot_id, "lights")?
        .iter()
        .enumerate()
    {
        lights.push(convert_light(entry, &shot_id, &format!("lights[{i}]"))?);
    }
    let camera_path = "camera";
    let camera_entries = as_object(get("camera")?, &shot_id, camera_path)?.to_vec();
    check_allowed(
        &camera_entries,
        &[
            "cameraId",
            "rigRef",
            "location",
            "target",
            "rotationEulerDeg",
            "lensMm",
            "sensorWidthMm",
            "clipStart",
            "clipEnd",
            "movement",
        ],
        &shot_id,
        camera_path,
    )?;
    let camera_optional_string = |key: &str| -> Result<Option<String>, ShotDiagnostic> {
        match camera_entries.iter().find(|(k, _)| k == key) {
            Some((_, v)) => Ok(Some(as_string(
                v,
                &shot_id,
                &format!("{camera_path}.{key}"),
            )?)),
            None => Ok(None),
        }
    };
    let camera_optional_vec3 = |key: &str| -> Result<Option<[f64; 3]>, ShotDiagnostic> {
        match camera_entries.iter().find(|(k, _)| k == key) {
            Some((_, v)) => Ok(Some(as_vec(v, &shot_id, &format!("{camera_path}.{key}"))?)),
            None => Ok(None),
        }
    };
    let camera = CameraDef {
        camera_id: as_string(
            required(&camera_entries, "cameraId", &shot_id, camera_path)?,
            &shot_id,
            "camera.cameraId",
        )?,
        rig_ref: camera_optional_string("rigRef")?,
        location: as_vec(
            required(&camera_entries, "location", &shot_id, camera_path)?,
            &shot_id,
            "camera.location",
        )?,
        target: camera_optional_vec3("target")?,
        rotation_euler_deg: camera_optional_vec3("rotationEulerDeg")?,
        lens_mm: as_f64(
            required(&camera_entries, "lensMm", &shot_id, camera_path)?,
            &shot_id,
            "camera.lensMm",
        )?,
        sensor_width_mm: as_f64(
            required(&camera_entries, "sensorWidthMm", &shot_id, camera_path)?,
            &shot_id,
            "camera.sensorWidthMm",
        )?,
        clip_start: as_f64(
            required(&camera_entries, "clipStart", &shot_id, camera_path)?,
            &shot_id,
            "camera.clipStart",
        )?,
        clip_end: as_f64(
            required(&camera_entries, "clipEnd", &shot_id, camera_path)?,
            &shot_id,
            "camera.clipEnd",
        )?,
        movement: as_string(
            required(&camera_entries, "movement", &shot_id, camera_path)?,
            &shot_id,
            "camera.movement",
        )?,
    };
    let animation_entries = as_object(get("animation")?, &shot_id, "animation")?.to_vec();
    check_allowed(&animation_entries, &["channels"], &shot_id, "animation")?;
    let mut channels = Vec::new();
    for (c, entry) in as_array(
        required(&animation_entries, "channels", &shot_id, "animation")?,
        &shot_id,
        "animation.channels",
    )?
    .iter()
    .enumerate()
    {
        let path = format!("animation[{c}]");
        let entries = as_object(entry, &shot_id, &path)?.to_vec();
        check_allowed(
            &entries,
            &["nodeId", "property", "interpolation", "keyframes"],
            &shot_id,
            &path,
        )?;
        let property_name = as_string(
            required(&entries, "property", &shot_id, &path)?,
            &shot_id,
            &format!("{path}.property"),
        )?;
        let interpolation_name = as_string(
            required(&entries, "interpolation", &shot_id, &path)?,
            &shot_id,
            &format!("{path}.interpolation"),
        )?;
        let mut keyframes = Vec::new();
        for (k, kf) in as_array(
            required(&entries, "keyframes", &shot_id, &path)?,
            &shot_id,
            &format!("{path}.keyframes"),
        )?
        .iter()
        .enumerate()
        {
            let kf_path = format!("{path}.keyframes[{k}]");
            let kf_entries = as_object(kf, &shot_id, &kf_path)?.to_vec();
            check_allowed(
                &kf_entries,
                &["frame", "value", "handleIn", "handleOut"],
                &shot_id,
                &kf_path,
            )?;
            let optional_value = |key: &str| -> Result<Option<KeyframeValue>, ShotDiagnostic> {
                match kf_entries.iter().find(|(kk, _)| kk == key) {
                    Some((_, v)) => Ok(Some(convert_keyframe_value(
                        v,
                        &shot_id,
                        &format!("{kf_path}.{key}"),
                    )?)),
                    None => Ok(None),
                }
            };
            keyframes.push(Keyframe {
                frame: as_i64(
                    required(&kf_entries, "frame", &shot_id, &kf_path)?,
                    &shot_id,
                    &format!("{kf_path}.frame"),
                )?,
                value: convert_keyframe_value(
                    required(&kf_entries, "value", &shot_id, &kf_path)?,
                    &shot_id,
                    &format!("{kf_path}.value"),
                )?,
                handle_in: optional_value("handleIn")?,
                handle_out: optional_value("handleOut")?,
            });
        }
        channels.push(KeyframeChannel {
            node_id: as_string(
                required(&entries, "nodeId", &shot_id, &path)?,
                &shot_id,
                &format!("{path}.nodeId"),
            )?,
            property: AnimProperty::from_name(&property_name),
            interpolation_name: interpolation_name.clone(),
            interpolation: Interpolation::from_name(&interpolation_name),
            keyframes,
        });
    }
    Ok(ShotDocument {
        schema,
        schema_version: 1,
        title,
        shot_id: as_string(get("shotId")?, &shot_id, "shotId")?,
        short_ref: as_string(get("shortRef")?, &shot_id, "shortRef")?,
        project_ref: as_string(get("projectRef")?, &shot_id, "projectRef")?,
        set_ref: as_string(get("setRef")?, &shot_id, "setRef")?,
        fps: as_i64(get("fps")?, &shot_id, "fps")?,
        frame_interval: FrameInterval {
            start_frame: as_i64(
                required(&interval_entries, "startFrame", &shot_id, "frameInterval")?,
                &shot_id,
                "frameInterval.startFrame",
            )?,
            end_frame: as_i64(
                required(&interval_entries, "endFrame", &shot_id, "frameInterval")?,
                &shot_id,
                "frameInterval.endFrame",
            )?,
        },
        resolution: Resolution {
            width_px: as_i64(
                required(&resolution_entries, "widthPx", &shot_id, "resolution")?,
                &shot_id,
                "resolution.widthPx",
            )?,
            height_px: as_i64(
                required(&resolution_entries, "heightPx", &shot_id, "resolution")?,
                &shot_id,
                "resolution.heightPx",
            )?,
        },
        coordinate_system: CoordinateSystem {
            handedness: cs_field("handedness")?,
            up_axis: cs_field("upAxis")?,
            forward_axis: cs_field("forwardAxis")?,
            right_axis: cs_field("rightAxis")?,
            units: cs_field("units")?,
        },
        asset_manifest,
        materials,
        nodes,
        lights,
        camera,
        channels,
    })
}
