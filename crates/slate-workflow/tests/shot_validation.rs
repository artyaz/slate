//! SLA-60 gate tests against the real SLA-51 benchmark fixtures: valid
//! shots render once; every invalid, unbounded, or out-of-project shot is
//! rejected with its exact shot, field, code, and repair hint while the
//! inner renderer call count stays at zero.

use slate_domain::*;
use slate_ports::{CameraSpec, FrameManifest, RenderDiagnostic, RenderRequest, ValidatedScene};
use slate_workflow::{
    parse_shot_json, render_request_from_doc, validate_shot_json, SceneRenderer, ShotGateError,
    ValidatingShotRenderer,
};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

const PROJECT_REF: &str = "proj:last-drop-world@1";

#[derive(Clone, Default)]
struct CountingRenderer {
    calls: Arc<AtomicUsize>,
}

impl SceneRenderer for CountingRenderer {
    async fn render_scene(
        &self,
        request: RenderRequest,
    ) -> Result<FrameManifest, RenderDiagnostic> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(FrameManifest {
            request_key: request.request_key.clone(),
            frame_range: request.frame_range,
            frames: Vec::new(),
            renderer_version: "counting-mock".to_string(),
        })
    }
}

fn fixture(name: &str) -> String {
    let path: PathBuf = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../docs/architecture/examples/shot-format")
        .join(name);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

fn permitted_for(raw: &str) -> Vec<String> {
    parse_shot_json(raw)
        .expect("fixture parses")
        .asset_manifest
        .iter()
        .map(|entry| entry.asset_ref.clone())
        .collect()
}

fn make_request() -> RenderRequest {
    RenderRequest {
        request_key: RequestKey::new("req-shot-validation-1".to_string()).expect("request key"),
        run_id: RunId::new("run-shot-validation".to_string()).expect("run id"),
        scene: ValidatedScene {
            scene_id: "shot-scene".to_string(),
            objects: Vec::new(),
            lighting_anchor: "light:key".to_string(),
            prop_states: Vec::new(),
        },
        assets: Vec::new(),
        camera: CameraSpec {
            position: [0.0, 0.0, 0.0],
            look_at: [0.0, 1.0, 0.0],
            lens_mm: 35.0,
            aspect: "9:16".to_string(),
        },
        frame_range: FrameRange::new(0, 120).expect("frame range"),
        fps: Fps::new(24).expect("fps"),
        width: 1080,
        height: 1920,
        timeout_secs: 60,
        cancellation: CancellationToken::new(),
    }
}

type RequestMutation = Box<dyn Fn(&mut RenderRequest)>;

fn dummy_assets(count: usize) -> Vec<ArtifactRef> {
    (0..count)
        .map(|i| ArtifactRef {
            hash: ContentHash::new(format!("{i:064x}")).expect("hash"),
            size_bytes: 1,
            media_type: "application/octet-stream".to_string(),
            producing_stage: StageId::new("test".to_string()).expect("stage"),
        })
        .collect()
}

/// Authoritative pinned-ref to resolved-artifact mapping for a doc:
/// each manifest `asset_ref` bound to its dummy resolved ref, in
/// manifest order (the fixture resolver).
fn authoritative_for_doc(doc: &ShotDocument) -> BTreeMap<String, ArtifactRef> {
    doc.asset_manifest
        .iter()
        .cloned()
        .zip(dummy_assets(doc.asset_manifest.len()))
        .map(|(entry, resolved)| (entry.asset_ref, resolved))
        .collect()
}

fn authoritative_for_raw(raw: &str) -> BTreeMap<String, ArtifactRef> {
    let doc = parse_shot_json(raw).expect("fixture parses");
    authoritative_for_doc(&doc)
}

fn make_request_for_doc(doc: &ShotDocument) -> RenderRequest {
    let authoritative = authoritative_for_doc(doc);
    render_request_from_doc(
        doc,
        RequestKey::new("req-shot-validation-1".to_string()).expect("request key"),
        RunId::new("run-shot-validation".to_string()).expect("run id"),
        60,
        CancellationToken::new(),
        &authoritative,
    )
    .expect("request derives from doc")
}

fn make_request_for_raw(raw: &str) -> RenderRequest {
    // Semantically invalid raws are rejected at the parse/validation
    // stage, before any request matching, so the generic fallback
    // suffices when no request can be derived from the parsed doc.
    match parse_shot_json(raw) {
        Ok(doc) => {
            let authoritative = authoritative_for_doc(&doc);
            render_request_from_doc(
                &doc,
                RequestKey::new("req-shot-validation-1".to_string()).expect("request key"),
                RunId::new("run-shot-validation".to_string()).expect("run id"),
                60,
                CancellationToken::new(),
                &authoritative,
            )
            .unwrap_or_else(|_| make_request())
        }
        Err(_) => make_request(),
    }
}

fn node_index(raw: &str, node_id: &str) -> usize {
    let needle = format!("\"nodeId\": \"{node_id}\"");
    let at = raw.find(&needle).expect("node present in fixture");
    raw[..at].matches("\"nodeId\"").count()
}

async fn expect_gate_rejection(
    gate: &ValidatingShotRenderer<CountingRenderer>,
    raw: &str,
    project_ref: &str,
    permitted: &[String],
) -> ShotDiagnostic {
    let before = gate.inner().calls.load(Ordering::SeqCst);
    // Fixture resolver: bind each permitted pinned ref to a dummy resolved
    // ref. Rejection tests fail in validation before request matching, so
    // only the permitted keys matter here.
    let authoritative: BTreeMap<String, ArtifactRef> = permitted
        .iter()
        .cloned()
        .zip(dummy_assets(permitted.len()))
        .collect();
    let err = gate
        .validate_and_render(raw, project_ref, &authoritative, make_request_for_raw(raw))
        .await
        .expect_err("invalid shot must be rejected before rendering");
    let diagnostic = match err {
        ShotGateError::Diagnostic(d) => d,
        ShotGateError::Render(d) => panic!("renderer must not run, got render error: {d:?}"),
    };
    assert_eq!(
        gate.inner().calls.load(Ordering::SeqCst),
        before,
        "render_scene must not be called for a rejected shot"
    );
    diagnostic
}

fn assert_diagnostic(diagnostic: &ShotDiagnostic, shot_id: &str, field: &str, code: ShotErrorCode) {
    assert_eq!(diagnostic.shot_id, shot_id, "shot id: {diagnostic}");
    assert_eq!(diagnostic.field, field, "field: {diagnostic}");
    assert_eq!(diagnostic.code, code, "code: {diagnostic}");
    assert!(
        !diagnostic.repair_hint.is_empty(),
        "repair hint: {diagnostic}"
    );
    assert!(
        !diagnostic.message.chars().any(|c| c.is_control()),
        "message must be sanitized: {diagnostic}"
    );
}

#[tokio::test]
async fn valid_benchmark_shots_pass_and_render_once_each() {
    for (name, shot_id) in [
        ("valid-shot-01-opening.json", "shot:1"),
        ("valid-shot-02-descent-contact.json", "shot:2"),
        ("valid-shot-03-payoff-hold.json", "shot:3"),
    ] {
        let raw = fixture(name);
        let permitted = permitted_for(&raw);
        let doc = validate_shot_json(
            &raw,
            PROJECT_REF,
            &permitted,
            &ShotValidationLimits::default(),
        )
        .expect("benchmark shot must validate");
        assert_eq!(doc.shot_id, shot_id);
        let counter = CountingRenderer::default();
        let calls = Arc::clone(&counter.calls);
        let gate = ValidatingShotRenderer::new(counter);
        let authoritative = authoritative_for_raw(&raw);
        let manifest = gate
            .validate_and_render(
                &raw,
                PROJECT_REF,
                &authoritative,
                make_request_for_raw(&raw),
            )
            .await
            .expect("valid shot must reach the renderer");
        assert_eq!(manifest.renderer_version, "counting-mock");
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "{name} renders exactly once"
        );
    }
}

#[tokio::test]
async fn invalid_unknown_asset_fails_before_renderer() {
    let raw = fixture("invalid-unknown-asset.json");
    let bead = node_index(&raw, "node:bead");
    let gate = ValidatingShotRenderer::new(CountingRenderer::default());
    let diagnostic = expect_gate_rejection(
        &gate,
        &raw,
        PROJECT_REF,
        &permitted_for(&fixture("valid-shot-01-opening.json")),
    )
    .await;
    assert_diagnostic(
        &diagnostic,
        "shot:1",
        &format!("nodes[{bead}].assetRef"),
        ShotErrorCode::UnknownAssetRef,
    );
    assert_eq!(gate.inner().calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn invalid_unsupported_operation_fails_before_renderer() {
    let raw = fixture("invalid-unsupported-operation.json");
    let index = node_index(&raw, "node:unsupported");
    let gate = ValidatingShotRenderer::new(CountingRenderer::default());
    let diagnostic = expect_gate_rejection(
        &gate,
        &raw,
        PROJECT_REF,
        &permitted_for(&fixture("valid-shot-01-opening.json")),
    )
    .await;
    assert_diagnostic(
        &diagnostic,
        "shot:1",
        &format!("nodes[{index}].geometry.shape"),
        ShotErrorCode::UnsupportedOperation,
    );
    assert_eq!(gate.inner().calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn invalid_out_of_range_keyframe_fails_before_renderer() {
    let raw = fixture("invalid-out-of-range-keyframe.json");
    let gate = ValidatingShotRenderer::new(CountingRenderer::default());
    let diagnostic = expect_gate_rejection(
        &gate,
        &raw,
        PROJECT_REF,
        &permitted_for(&fixture("valid-shot-02-descent-contact.json")),
    )
    .await;
    assert_diagnostic(
        &diagnostic,
        "shot:2",
        "animation[0].keyframes[9].frame",
        ShotErrorCode::KeyframeOutOfRange,
    );
    assert_eq!(gate.inner().calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn invalid_arbitrary_script_fails_before_renderer() {
    let raw = fixture("invalid-arbitrary-script.json");
    let bead = node_index(&raw, "node:bead");
    let gate = ValidatingShotRenderer::new(CountingRenderer::default());
    let diagnostic = expect_gate_rejection(
        &gate,
        &raw,
        PROJECT_REF,
        &permitted_for(&fixture("valid-shot-01-opening.json")),
    )
    .await;
    assert_diagnostic(
        &diagnostic,
        "shot:1",
        &format!("nodes[{bead}].script"),
        ShotErrorCode::ArbitraryScriptForbidden,
    );
    assert_eq!(gate.inner().calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn out_of_project_references_fail_before_renderer() {
    let raw = fixture("valid-shot-02-descent-contact.json");
    let permitted = permitted_for(&raw);
    let gate = ValidatingShotRenderer::new(CountingRenderer::default());

    // projectRef belongs to a different project.
    let foreign = raw.replace(PROJECT_REF, "proj:other-world@1");
    let diagnostic = expect_gate_rejection(&gate, &foreign, PROJECT_REF, &permitted).await;
    assert_diagnostic(
        &diagnostic,
        "shot:2",
        "projectRef",
        ShotErrorCode::OutOfProjectReference,
    );

    // Declared asset is outside the project's permitted manifest.
    let diagnostic =
        expect_gate_rejection(&gate, &raw, PROJECT_REF, &["chute@2".to_string()]).await;
    assert_diagnostic(
        &diagnostic,
        "shot:2",
        "assetManifest[1].ref",
        ShotErrorCode::OutOfProjectReference,
    );
    assert_eq!(gate.inner().calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn resource_limits_fail_before_renderer() {
    let raw = fixture("valid-shot-02-descent-contact.json");
    let permitted = permitted_for(&raw);

    let node_gate = ValidatingShotRenderer::with_limits(
        CountingRenderer::default(),
        ShotValidationLimits {
            max_nodes: 2,
            ..ShotValidationLimits::default()
        },
    );
    let diagnostic = expect_gate_rejection(&node_gate, &raw, PROJECT_REF, &permitted).await;
    assert_diagnostic(
        &diagnostic,
        "shot:2",
        "nodes",
        ShotErrorCode::ResourceLimitExceeded,
    );

    let keyframe_gate = ValidatingShotRenderer::with_limits(
        CountingRenderer::default(),
        ShotValidationLimits {
            max_keyframes: 1,
            ..ShotValidationLimits::default()
        },
    );
    let diagnostic = expect_gate_rejection(&keyframe_gate, &raw, PROJECT_REF, &permitted).await;
    assert_diagnostic(
        &diagnostic,
        "shot:2",
        "animation",
        ShotErrorCode::ResourceLimitExceeded,
    );
}

#[tokio::test]
async fn malformed_shots_fail_before_renderer_with_exact_fields() {
    let raw = fixture("valid-shot-02-descent-contact.json");
    let permitted = permitted_for(&raw);
    let bead = node_index(&raw, "node:bead");
    let gate = ValidatingShotRenderer::new(CountingRenderer::default());

    // Reversed/equal camera clipping planes.
    let reversed = raw.replace("\"clipEnd\": 100", "\"clipEnd\": 0.1");
    assert_ne!(reversed, raw);
    let diagnostic = expect_gate_rejection(&gate, &reversed, PROJECT_REF, &permitted).await;
    assert_diagnostic(
        &diagnostic,
        "shot:2",
        "camera.clipEnd",
        ShotErrorCode::InvalidCameraClipping,
    );

    // URI in a pinned reference field.
    let uri = raw.replace(
        "\"projectRef\": \"proj:last-drop-world@1\"",
        "\"projectRef\": \"https://host@1\"",
    );
    let diagnostic = expect_gate_rejection(&gate, &uri, PROJECT_REF, &permitted).await;
    assert_diagnostic(
        &diagnostic,
        "shot:2",
        "projectRef",
        ShotErrorCode::SchemaInvalid,
    );

    // Path traversal in an asset reference.
    let traversal = raw.replacen(
        "\"assetRef\": \"bead@3\"",
        "\"assetRef\": \"../outside@1\"",
        1,
    );
    assert_ne!(traversal, raw);
    let diagnostic = expect_gate_rejection(&gate, &traversal, PROJECT_REF, &permitted).await;
    assert_diagnostic(
        &diagnostic,
        "shot:2",
        &format!("nodes[{bead}].assetRef"),
        ShotErrorCode::SchemaInvalid,
    );

    // Forbidden handler key injected on a node.
    let handler = raw.replacen(
        "\"nodeId\": \"node:bead\",",
        "\"nodeId\": \"node:bead\", \"handler\": \"on_frame()\",",
        1,
    );
    assert_ne!(handler, raw);
    let diagnostic = expect_gate_rejection(&gate, &handler, PROJECT_REF, &permitted).await;
    assert_diagnostic(
        &diagnostic,
        "shot:2",
        &format!("nodes[{bead}].handler"),
        ShotErrorCode::ArbitraryScriptForbidden,
    );

    // Duplicate JSON keys.
    let duplicate = raw.replacen("\"fps\": 24,", "\"fps\": 24, \"fps\": 24,", 1);
    assert_ne!(duplicate, raw);
    let diagnostic = expect_gate_rejection(&gate, &duplicate, PROJECT_REF, &permitted).await;
    assert_diagnostic(&diagnostic, "shot:2", "fps", ShotErrorCode::InvalidJson);

    assert_eq!(gate.inner().calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn bad_transform_and_keyframe_domains_fail_before_renderer() {
    let raw = fixture("valid-shot-02-descent-contact.json");
    let authoritative = authoritative_for_raw(&raw);
    let gate = ValidatingShotRenderer::new(CountingRenderer::default());
    let bead = {
        let doc = parse_shot_json(&raw).expect("valid shot parses");
        doc.nodes
            .iter()
            .position(|n| n.node_id == "node:bead")
            .expect("bead node")
    };

    // Zero scale on the bead transform.
    let mut doc = parse_shot_json(&raw).expect("valid shot parses");
    doc.nodes[bead].transform.scale = [0.0, 1.0, 1.0];
    let err = gate
        .validate_doc_and_render(&doc, PROJECT_REF, &authoritative, make_request())
        .await
        .expect_err("zero scale must be rejected");
    match err {
        ShotGateError::Diagnostic(d) => assert_diagnostic(
            &d,
            "shot:2",
            &format!("nodes[{bead}].transform.scale"),
            ShotErrorCode::InvalidTransform,
        ),
        other => panic!("expected diagnostic, got {other:?}"),
    }

    // Zero scale as a keyframe endpoint value.
    let mut doc = parse_shot_json(&raw).expect("valid shot parses");
    doc.channels.push(KeyframeChannel {
        node_id: "node:bead".to_string(),
        property: AnimProperty::Scale,
        interpolation_name: "constant".to_string(),
        interpolation: Interpolation::Constant,
        keyframes: vec![Keyframe {
            frame: 120,
            value: KeyframeValue::Vec(vec![0.0, 1.0, 1.0]),
            handle_in: None,
            handle_out: None,
        }],
    });
    let err = gate
        .validate_doc_and_render(&doc, PROJECT_REF, &authoritative, make_request())
        .await
        .expect_err("zero scale keyframe must be rejected");
    match err {
        ShotGateError::Diagnostic(d) => assert_diagnostic(
            &d,
            "shot:2",
            "animation[1].keyframes[0].value",
            ShotErrorCode::InvalidKeyframeValue,
        ),
        other => panic!("expected diagnostic, got {other:?}"),
    }

    // Non-monotonic keyframes.
    let mut doc = parse_shot_json(&raw).expect("valid shot parses");
    doc.channels[0].keyframes.reverse();
    let err = gate
        .validate_doc_and_render(&doc, PROJECT_REF, &authoritative, make_request())
        .await
        .expect_err("reversed keyframes must be rejected");
    match err {
        ShotGateError::Diagnostic(d) => assert_eq!(d.code, ShotErrorCode::NonMonotonicKeyframe),
        other => panic!("expected diagnostic, got {other:?}"),
    }

    // segmentLit with linear interpolation (strictly binary, constant only).
    let mut doc = parse_shot_json(&raw).expect("valid shot parses");
    doc.channels.push(KeyframeChannel {
        node_id: "node:bead".to_string(),
        property: AnimProperty::SegmentLit,
        interpolation_name: "linear".to_string(),
        interpolation: Interpolation::Linear,
        keyframes: vec![
            Keyframe {
                frame: 120,
                value: KeyframeValue::Scalar(0.0),
                handle_in: None,
                handle_out: None,
            },
            Keyframe {
                frame: 121,
                value: KeyframeValue::Scalar(1.0),
                handle_in: None,
                handle_out: None,
            },
        ],
    });
    let err = gate
        .validate_doc_and_render(&doc, PROJECT_REF, &authoritative, make_request())
        .await
        .expect_err("linear segmentLit must be rejected");
    match err {
        ShotGateError::Diagnostic(d) => assert_diagnostic(
            &d,
            "shot:2",
            "animation[1].interpolation",
            ShotErrorCode::InvalidKeyframeValue,
        ),
        other => panic!("expected diagnostic, got {other:?}"),
    }

    assert_eq!(gate.inner().calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn mismatched_render_request_is_rejected_before_renderer() {
    let raw = fixture("valid-shot-01-opening.json");
    let permitted = permitted_for(&raw);
    let authoritative = authoritative_for_raw(&raw);
    let doc = validate_shot_json(
        &raw,
        PROJECT_REF,
        &permitted,
        &ShotValidationLimits::default(),
    )
    .expect("benchmark shot must validate");
    let gate = ValidatingShotRenderer::new(CountingRenderer::default());

    // A request derived from the doc renders exactly once.
    gate.validate_doc_and_render(
        &doc,
        PROJECT_REF,
        &authoritative,
        make_request_for_doc(&doc),
    )
    .await
    .expect("derived request must reach the renderer");
    assert_eq!(gate.inner().calls.load(Ordering::SeqCst), 1);

    let mutations: Vec<(&str, RequestMutation)> = vec![
        (
            "renderRequest.scene.sceneId",
            Box::new(|r| r.scene.scene_id = "shot:999".to_string()),
        ),
        (
            "renderRequest.frameRange",
            Box::new(|r| r.frame_range = FrameRange::new(0, 121).expect("range")),
        ),
        (
            "renderRequest.fps",
            Box::new(|r| r.fps = Fps::new(30).expect("fps")),
        ),
        ("renderRequest.width", Box::new(|r| r.width += 1)),
        ("renderRequest.height", Box::new(|r| r.height += 1)),
        (
            "renderRequest.camera.position",
            Box::new(|r| r.camera.position[0] += 1.0),
        ),
        (
            "renderRequest.camera.lookAt",
            Box::new(|r| r.camera.look_at[2] += 1.0),
        ),
        (
            "renderRequest.camera.lensMm",
            Box::new(|r| r.camera.lens_mm += 1.0),
        ),
        (
            "renderRequest.camera.aspect",
            Box::new(|r| r.camera.aspect = "16:9".to_string()),
        ),
        (
            "renderRequest.scene.objects[0].position",
            Box::new(|r| r.scene.objects[0].position[0] += 1.0),
        ),
        (
            "renderRequest.scene.objects[0].objectId",
            Box::new(|r| r.scene.objects[0].object_id = "node:other".to_string()),
        ),
        (
            "renderRequest.assets",
            Box::new(|r| {
                r.assets.pop();
            }),
        ),
        (
            "renderRequest.scene.lightingAnchor",
            Box::new(|r| r.scene.lighting_anchor = "light:missing".to_string()),
        ),
    ];
    let mismatch_gate = ValidatingShotRenderer::new(CountingRenderer::default());
    for (field, mutate) in mutations {
        let mut request = make_request_for_doc(&doc);
        mutate(&mut request);
        let err = mismatch_gate
            .validate_doc_and_render(&doc, PROJECT_REF, &authoritative, request)
            .await
            .expect_err("mismatched request must be rejected");
        match err {
            ShotGateError::Diagnostic(d) => {
                assert_eq!(d.field, field, "{d}");
            }
            other => panic!("expected diagnostic for {field}, got {other:?}"),
        }
        assert_eq!(
            mismatch_gate.inner().calls.load(Ordering::SeqCst),
            0,
            "renderer must not run for mismatched {field}"
        );
    }
}

#[tokio::test]
async fn overflow_and_out_of_bounds_mutations_fail_before_renderer() {
    let raw = fixture("valid-shot-01-opening.json");
    let authoritative = authoritative_for_raw(&raw);
    let base = parse_shot_json(&raw).expect("valid shot parses");
    let gate = ValidatingShotRenderer::new(CountingRenderer::default());
    let request = || make_request_for_doc(&base);

    // i64::MIN..i64::MAX interval: overflow-safe duration rejection.
    let mut doc = base.clone();
    doc.frame_interval = FrameInterval {
        start_frame: i64::MIN,
        end_frame: i64::MAX,
    };
    let err = gate
        .validate_doc_and_render(&doc, PROJECT_REF, &authoritative, request())
        .await
        .expect_err("extreme interval must be rejected");
    match err {
        ShotGateError::Diagnostic(d) => assert_diagnostic(
            &d,
            "shot:1",
            "frameInterval",
            ShotErrorCode::DurationOutOfRange,
        ),
        other => panic!("expected diagnostic, got {other:?}"),
    }

    // Point light location beyond the v1 bound.
    let mut doc = base.clone();
    doc.lights[0].location = [1001.0, 0.0, 0.0];
    let err = gate
        .validate_doc_and_render(&doc, PROJECT_REF, &authoritative, request())
        .await
        .expect_err("light location out of range must be rejected");
    match err {
        ShotGateError::Diagnostic(d) => assert_diagnostic(
            &d,
            "shot:1",
            "lights[0].location",
            ShotErrorCode::SchemaInvalid,
        ),
        other => panic!("expected diagnostic, got {other:?}"),
    }

    // Sun light aim rotation beyond [-360, 360].
    let mut doc = base.clone();
    doc.lights[0].kind = LightKind::Sun;
    doc.lights[0].kind_name = "sun".to_string();
    doc.lights[0].rotation_euler_deg = Some([0.0, 0.0, 361.0]);
    let err = gate
        .validate_doc_and_render(&doc, PROJECT_REF, &authoritative, request())
        .await
        .expect_err("sun rotation out of range must be rejected");
    match err {
        ShotGateError::Diagnostic(d) => assert_diagnostic(
            &d,
            "shot:1",
            "lights[0].rotationEulerDeg",
            ShotErrorCode::SchemaInvalid,
        ),
        other => panic!("expected diagnostic, got {other:?}"),
    }

    // Non-finite camera target.
    let mut doc = base.clone();
    doc.camera.target = Some([f64::NAN, 0.0, 1.0]);
    let err = gate
        .validate_doc_and_render(&doc, PROJECT_REF, &authoritative, request())
        .await
        .expect_err("NaN camera target must be rejected");
    match err {
        ShotGateError::Diagnostic(d) => {
            assert_diagnostic(&d, "shot:1", "camera.target", ShotErrorCode::NonFiniteValue)
        }
        other => panic!("expected diagnostic, got {other:?}"),
    }

    // Non-finite camera rotation aim.
    let mut doc = base.clone();
    doc.camera.target = None;
    doc.camera.rotation_euler_deg = Some([0.0, f64::INFINITY, 0.0]);
    let err = gate
        .validate_doc_and_render(&doc, PROJECT_REF, &authoritative, request())
        .await
        .expect_err("infinite camera rotation must be rejected");
    match err {
        ShotGateError::Diagnostic(d) => assert_diagnostic(
            &d,
            "shot:1",
            "camera.rotationEulerDeg",
            ShotErrorCode::NonFiniteValue,
        ),
        other => panic!("expected diagnostic, got {other:?}"),
    }

    assert_eq!(gate.inner().calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn integer_overflow_json_fails_before_renderer() {
    let raw = fixture("valid-shot-01-opening.json");
    let gate = ValidatingShotRenderer::new(CountingRenderer::default());
    let overflow = raw.replacen("\"endFrame\": 120", "\"endFrame\": 9223372036854775808", 1);
    assert_ne!(overflow, raw);
    let diagnostic = expect_gate_rejection(&gate, &overflow, PROJECT_REF, &[]).await;
    assert_diagnostic(
        &diagnostic,
        "shot:1",
        "frameInterval.endFrame",
        ShotErrorCode::InvalidJson,
    );
    assert_eq!(gate.inner().calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn oversized_and_deep_json_fail_before_renderer() {
    let raw = fixture("valid-shot-01-opening.json");
    let permitted = permitted_for(&raw);

    // Default byte ceiling: trailing padding alone pushes raw past 2 MiB.
    let gate = ValidatingShotRenderer::new(CountingRenderer::default());
    let oversized = format!("{raw}{}", " ".repeat(2 * 1024 * 1024));
    let diagnostic = expect_gate_rejection(&gate, &oversized, PROJECT_REF, &permitted).await;
    assert_eq!(
        diagnostic.code,
        ShotErrorCode::ResourceLimitExceeded,
        "{diagnostic}"
    );
    assert_eq!(diagnostic.field, "$", "{diagnostic}");
    assert_eq!(gate.inner().calls.load(Ordering::SeqCst), 0);

    // Configured byte ceiling via gate limits.
    let small_gate = ValidatingShotRenderer::with_limits(
        CountingRenderer::default(),
        ShotValidationLimits {
            max_json_bytes: 1024,
            ..ShotValidationLimits::default()
        },
    );
    let diagnostic = expect_gate_rejection(&small_gate, &raw, PROJECT_REF, &permitted).await;
    assert_eq!(
        diagnostic.code,
        ShotErrorCode::ResourceLimitExceeded,
        "{diagnostic}"
    );
    assert_eq!(small_gate.inner().calls.load(Ordering::SeqCst), 0);

    // Deep nesting past the default depth of 32.
    let deep = format!("{}x{}", "[".repeat(100), "]".repeat(100));
    let diagnostic = expect_gate_rejection(&gate, &deep, PROJECT_REF, &permitted).await;
    assert_eq!(
        diagnostic.code,
        ShotErrorCode::ResourceLimitExceeded,
        "{diagnostic}"
    );
    assert_eq!(gate.inner().calls.load(Ordering::SeqCst), 0);

    // Configured string ceiling, enforced during parsing.
    let string_gate = ValidatingShotRenderer::with_limits(
        CountingRenderer::default(),
        ShotValidationLimits {
            max_string_bytes: 4,
            ..ShotValidationLimits::default()
        },
    );
    let diagnostic = expect_gate_rejection(&string_gate, &raw, PROJECT_REF, &permitted).await;
    assert_eq!(
        diagnostic.code,
        ShotErrorCode::ResourceLimitExceeded,
        "{diagnostic}"
    );
    assert_eq!(string_gate.inner().calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn substituted_artifact_ref_for_bead_is_rejected_before_renderer() {
    let raw = fixture("valid-shot-01-opening.json");
    let doc = validate_shot_json(
        &raw,
        PROJECT_REF,
        &permitted_for(&raw),
        &ShotValidationLimits::default(),
    )
    .expect("benchmark shot must validate");
    let authoritative = authoritative_for_doc(&doc);
    let bead_position = doc
        .asset_manifest
        .iter()
        .position(|entry| entry.asset_ref == "bead@3")
        .expect("bead@3 declared");
    let bead_object = doc
        .nodes
        .iter()
        .position(|node| node.node_id == "node:bead")
        .expect("bead node");
    let substituted = ArtifactRef {
        hash: ContentHash::new("f".repeat(64)).expect("hash"),
        size_bytes: 999,
        media_type: "application/octet-stream".to_string(),
        producing_stage: StageId::new("attacker".to_string()).expect("stage"),
    };
    assert_ne!(substituted, authoritative["bead@3"]);

    // Same length, different ArtifactRef at the bead position: rejected.
    let gate = ValidatingShotRenderer::new(CountingRenderer::default());
    let mut request = make_request_for_doc(&doc);
    request.assets[bead_position] = substituted.clone();
    let err = gate
        .validate_doc_and_render(&doc, PROJECT_REF, &authoritative, request)
        .await
        .expect_err("substituted bead ref must be rejected");
    match err {
        ShotGateError::Diagnostic(d) => assert_diagnostic(
            &d,
            "shot:1",
            &format!("renderRequest.assets[{bead_position}]"),
            ShotErrorCode::SchemaInvalid,
        ),
        other => panic!("expected diagnostic, got {other:?}"),
    }
    assert_eq!(
        gate.inner().calls.load(Ordering::SeqCst),
        0,
        "renderer_calls must stay 0 for a substituted asset ref"
    );

    // Correct request.assets but a substituted scene-object ref: rejected.
    let gate = ValidatingShotRenderer::new(CountingRenderer::default());
    let mut request = make_request_for_doc(&doc);
    request.scene.objects[bead_object].asset_ref = Some(substituted);
    let err = gate
        .validate_doc_and_render(&doc, PROJECT_REF, &authoritative, request)
        .await
        .expect_err("substituted bead object ref must be rejected");
    match err {
        ShotGateError::Diagnostic(d) => assert_diagnostic(
            &d,
            "shot:1",
            &format!("renderRequest.scene.objects[{bead_object}].assetRef"),
            ShotErrorCode::SchemaInvalid,
        ),
        other => panic!("expected diagnostic, got {other:?}"),
    }
    assert_eq!(gate.inner().calls.load(Ordering::SeqCst), 0);

    // The authoritative map itself: a missing bead entry cannot build a
    // request, and the exact map renders once.
    let mut incomplete = authoritative.clone();
    incomplete.remove("bead@3");
    assert!(
        render_request_from_doc(
            &doc,
            RequestKey::new("req-shot-validation-1".to_string()).expect("request key"),
            RunId::new("run-shot-validation".to_string()).expect("run id"),
            60,
            CancellationToken::new(),
            &incomplete,
        )
        .is_err(),
        "missing authoritative bead ref must not build a request"
    );
    let gate = ValidatingShotRenderer::new(CountingRenderer::default());
    gate.validate_doc_and_render(
        &doc,
        PROJECT_REF,
        &authoritative,
        make_request_for_doc(&doc),
    )
    .await
    .expect("exact authoritative refs must reach the renderer");
    assert_eq!(gate.inner().calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn validated_animation_channels_are_preserved_in_prop_states() {
    let raw = fixture("valid-shot-01-opening.json");
    let doc = validate_shot_json(
        &raw,
        PROJECT_REF,
        &permitted_for(&raw),
        &ShotValidationLimits::default(),
    )
    .expect("benchmark shot must validate");
    assert!(
        !doc.channels.is_empty(),
        "fixture carries validated animation channels"
    );
    let authoritative = authoritative_for_doc(&doc);
    let request = make_request_for_doc(&doc);
    assert_eq!(
        request.scene.prop_states.len(),
        doc.channels.len(),
        "every validated channel must survive into prop_states"
    );
    assert!(
        request
            .scene
            .prop_states
            .iter()
            .any(|(key, _)| key == "node:bead:location"),
        "bead location channel preserved: {:?}",
        request.scene.prop_states
    );
    assert!(
        request
            .scene
            .prop_states
            .iter()
            .any(|(key, _)| key == "node:flower-hub:petalOpeningAngleDeg"),
        "petal channel preserved: {:?}",
        request.scene.prop_states
    );

    // Tampered or dropped prop_states are rejected before rendering.
    let gate = ValidatingShotRenderer::new(CountingRenderer::default());
    let mut tampered = make_request_for_doc(&doc);
    tampered.scene.prop_states.clear();
    let err = gate
        .validate_doc_and_render(&doc, PROJECT_REF, &authoritative, tampered)
        .await
        .expect_err("dropped animation channels must be rejected");
    match err {
        ShotGateError::Diagnostic(d) => assert_diagnostic(
            &d,
            "shot:1",
            "renderRequest.scene.propStates",
            ShotErrorCode::SchemaInvalid,
        ),
        other => panic!("expected diagnostic, got {other:?}"),
    }
    assert_eq!(gate.inner().calls.load(Ordering::SeqCst), 0);
}
