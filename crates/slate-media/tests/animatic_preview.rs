//! SLA-77: low-cost animatic generation and automatic preview checks.
//!
//! The clean scene mirrors `fixtures/last-drop` in v1 coordinates
//! (`docs/architecture/shot-format.md` §1.3/§11): bead waits at
//! `[-0.82, 0, 0.62]`, rolls left-to-right into the basin resting at
//! `[0.62, 0, -0.56]` with contact at frame 228, and the flower blooms
//! 0deg -> 75deg over `[240, 360)`.

#![forbid(unsafe_code)]

use slate_domain::{
    AnimProperty, AssetDeclaration, CameraDef, CoordinateSystem, FrameInterval, GeometryDef,
    Interpolation, Keyframe, KeyframeChannel, KeyframeValue, LightDef, LightKind, MaterialDef,
    Resolution, SceneNode, ScreenDirection, ShotDocument, Transform3D,
};
use slate_media::{
    check_animatic_preview, generate_animatic, run_animatic_preview, run_animatic_preview_auto,
    run_animatic_preview_with_repair, AnimaticConfig, AnimaticError, AnimaticPlan,
    KeyframeSampling, PlannedShotExpectation, PreviewCheckKind, PreviewDecision, PreviewPolicy,
    SubjectRequirement, MAX_PREVIEW_RETRIES,
};

fn node(
    node_id: &str,
    asset_ref: Option<&str>,
    geometry: Option<GeometryDef>,
    parent: Option<&str>,
    location: [f64; 3],
    rotation: [f64; 3],
) -> SceneNode {
    SceneNode {
        node_id: node_id.to_string(),
        asset_ref: asset_ref.map(str::to_string),
        geometry,
        material_ref: None,
        parent_node_id: parent.map(str::to_string),
        transform: Transform3D {
            location,
            rotation_euler_deg: rotation,
            scale: [1.0, 1.0, 1.0],
        },
    }
}

fn loc_channel(node_id: &str, mode: Interpolation, keys: &[(i64, [f64; 3])]) -> KeyframeChannel {
    KeyframeChannel {
        node_id: node_id.to_string(),
        property: AnimProperty::Location,
        interpolation_name: mode.as_str().to_string(),
        interpolation: mode,
        keyframes: keys
            .iter()
            .map(|(frame, value)| Keyframe {
                frame: *frame,
                value: KeyframeValue::Vec(value.to_vec()),
                handle_in: None,
                handle_out: None,
            })
            .collect(),
    }
}

fn petal_channel(keys: &[(i64, f64)]) -> KeyframeChannel {
    KeyframeChannel {
        node_id: "node:flower-hub".to_string(),
        property: AnimProperty::PetalOpeningAngleDeg,
        interpolation_name: "linear".to_string(),
        interpolation: Interpolation::Linear,
        keyframes: keys
            .iter()
            .map(|(frame, value)| Keyframe {
                frame: *frame,
                value: KeyframeValue::Scalar(*value),
                handle_in: None,
                handle_out: None,
            })
            .collect(),
    }
}

fn bench_and_set(with_flower: bool) -> Vec<SceneNode> {
    let mut nodes = vec![
        node(
            "node:bench",
            None,
            Some(GeometryDef::Box {
                size: [2.6, 1.2, 0.08],
            }),
            None,
            [0.1, 0.0, -0.87],
            [0.0, 0.0, 0.0],
        ),
        node(
            "node:chute",
            Some("chute@2"),
            Some(GeometryDef::Box {
                size: [1.6, 0.5, 0.08],
            }),
            None,
            [-0.3, 0.0, 0.1],
            [0.0, 18.0, 0.0],
        ),
        node(
            "node:basin",
            Some("basin@1"),
            None,
            None,
            [0.62, 0.0, -0.62],
            [0.0, 0.0, 0.0],
        ),
        node(
            "node:basin-floor",
            Some("basin@1"),
            Some(GeometryDef::Box {
                size: [0.64, 0.48, 0.04],
            }),
            Some("node:basin"),
            [0.0, 0.0, -0.09],
            [0.0, 0.0, 0.0],
        ),
    ];
    if with_flower {
        nodes.push(node(
            "node:flower",
            Some("flower@1"),
            None,
            None,
            [0.95, 0.0, -0.4],
            [0.0, 0.0, 0.0],
        ));
        nodes.push(node(
            "node:flower-stem",
            Some("flower@1"),
            Some(GeometryDef::Cylinder {
                radius: 0.04,
                depth: 0.85,
            }),
            Some("node:flower"),
            [0.0, 0.0, 0.0],
            [0.0, 0.0, 0.0],
        ));
        nodes.push(node(
            "node:flower-hub",
            Some("flower@1"),
            Some(GeometryDef::Sphere { radius: 0.09 }),
            Some("node:flower"),
            [0.0, 0.0, 0.46],
            [0.0, 0.0, 0.0],
        ));
    }
    nodes
}

fn bead_node() -> SceneNode {
    node(
        "node:bead",
        Some("bead@3"),
        Some(GeometryDef::Sphere { radius: 0.13 }),
        None,
        [-0.82, 0.0, 0.62],
        [0.0, 0.0, 0.0],
    )
}

fn make_shot(
    shot_id: &str,
    start: i64,
    end: i64,
    camera_location: [f64; 3],
    camera_target: [f64; 3],
    nodes: Vec<SceneNode>,
    channels: Vec<KeyframeChannel>,
) -> ShotDocument {
    ShotDocument {
        schema: "slate.shot.v1".to_string(),
        schema_version: 1,
        title: None,
        shot_id: shot_id.to_string(),
        short_ref: "short:last-drop@1".to_string(),
        project_ref: "proj:last-drop-world@1".to_string(),
        set_ref: "set:workshop-chute@1".to_string(),
        fps: 24,
        frame_interval: FrameInterval {
            start_frame: start,
            end_frame: end,
        },
        resolution: Resolution {
            width_px: 1080,
            height_px: 1920,
        },
        coordinate_system: CoordinateSystem::default(),
        asset_manifest: [
            AssetDeclaration {
                asset_ref: "chute@2".to_string(),
                revision: 2,
            },
            AssetDeclaration {
                asset_ref: "basin@1".to_string(),
                revision: 1,
            },
            AssetDeclaration {
                asset_ref: "bead@3".to_string(),
                revision: 3,
            },
            AssetDeclaration {
                asset_ref: "flower@1".to_string(),
                revision: 1,
            },
        ]
        .to_vec(),
        materials: vec![MaterialDef {
            material_id: "mat:gray".to_string(),
            material_type: "principled-pbr".to_string(),
            base_color_hex: "#6E737B".to_string(),
            roughness: 0.85,
            metallic: 0.2,
            emissive_hex: None,
            emissive_strength: None,
        }],
        nodes,
        lights: vec![LightDef {
            light_id: "light:key".to_string(),
            kind: LightKind::Point,
            kind_name: "point".to_string(),
            location: [1.6, -2.4, 2.2],
            rotation_euler_deg: None,
            color_hex: "#FFFFFF".to_string(),
            energy: 3.0,
            cast_shadow: true,
            angle_deg: None,
            spot_size_deg: None,
            spot_blend: None,
            size: None,
        }],
        camera: CameraDef {
            camera_id: "camera:vertical-9x16".to_string(),
            rig_ref: Some("camera:vertical-9x16@1".to_string()),
            location: camera_location,
            target: Some(camera_target),
            rotation_euler_deg: None,
            lens_mm: 35.0,
            sensor_width_mm: 36.0,
            clip_start: 0.1,
            clip_end: 100.0,
            movement: "locked-off".to_string(),
        },
        channels,
    }
}

fn shot1() -> ShotDocument {
    let mut nodes = bench_and_set(true);
    nodes.push(bead_node());
    make_shot(
        "shot:1",
        0,
        120,
        [0.0, -3.4, 0.25],
        [0.0, 0.0, 0.0],
        nodes,
        vec![
            loc_channel(
                "node:bead",
                Interpolation::Constant,
                &[(0, [-0.82, 0.0, 0.62]), (119, [-0.82, 0.0, 0.62])],
            ),
            petal_channel(&[(0, 0.0), (119, 0.0)]),
        ],
    )
}

fn shot2(bead_keys: &[(i64, [f64; 3])]) -> ShotDocument {
    let mut nodes = bench_and_set(false);
    nodes.push(bead_node());
    make_shot(
        "shot:2",
        120,
        240,
        [-0.15, -3.0, 0.15],
        [0.0, 0.0, 0.0],
        nodes,
        vec![loc_channel("node:bead", Interpolation::Linear, bead_keys)],
    )
}

fn clean_shot2() -> ShotDocument {
    shot2(&[
        (120, [-0.82, 0.0, 0.62]),
        (228, [0.62, 0.0, -0.56]),
        (239, [0.62, 0.0, -0.56]),
    ])
}

fn shot3() -> ShotDocument {
    let mut nodes: Vec<SceneNode> = bench_and_set(true)
        .into_iter()
        .filter(|n| n.node_id != "node:chute")
        .collect();
    nodes.push(bead_node());
    make_shot(
        "shot:3",
        240,
        360,
        [0.55, -2.6, -0.1],
        [0.95, 0.0, 0.06],
        nodes,
        vec![
            loc_channel(
                "node:bead",
                Interpolation::Constant,
                &[(240, [0.62, 0.0, -0.56]), (359, [0.62, 0.0, -0.56])],
            ),
            petal_channel(&[(240, 0.0), (336, 75.0), (359, 75.0)]),
        ],
    )
}

fn clean_docs() -> Vec<ShotDocument> {
    vec![shot1(), clean_shot2(), shot3()]
}

fn clean_plan() -> AnimaticPlan {
    let expectation = |shot_id: &str, start: i64, end: i64, subjects: &[&str]| {
        let mut e = PlannedShotExpectation::new(
            shot_id,
            start,
            end,
            subjects
                .iter()
                .map(|s| SubjectRequirement::required(*s))
                .collect(),
        );
        e.continuity_key = Some("bench".to_string());
        e
    };
    let mut shot2_expectation = expectation("shot:2", 120, 240, &["node:bead", "node:basin"]);
    shot2_expectation.expected_screen_direction = Some(ScreenDirection::LeftToRight);
    AnimaticPlan::new(vec![
        expectation("shot:1", 0, 120, &["node:bead", "node:flower"]),
        shot2_expectation,
        expectation("shot:3", 240, 360, &["node:bead", "node:flower"]),
    ])
    .unwrap()
}

fn config() -> AnimaticConfig {
    AnimaticConfig::default()
}

#[test]
fn valid_last_drop_preview_auto_advances() {
    let docs = clean_docs();
    let plan = clean_plan();
    let outcome = run_animatic_preview(&docs, &plan, &config(), &PreviewPolicy::default()).unwrap();
    assert!(outcome.passed(), "diagnostics: {:?}", outcome.diagnostics);
    assert_eq!(outcome.decision, PreviewDecision::AutoAdvance);
    assert_eq!(outcome.attempts_used, 1);
    assert_eq!(
        outcome.manifest.keyframes.len(),
        9,
        "3 representative frames per shot"
    );
    assert_eq!(outcome.manifest.width, 270);
    assert_eq!(outcome.manifest.height, 480);
    assert_eq!(outcome.manifest.total_frames, 360);
    assert_eq!(
        outcome.manifest.shot_ids(),
        vec!["shot:1", "shot:2", "shot:3"]
    );
    for shot_id in ["shot:1", "shot:2", "shot:3"] {
        let frames: Vec<i64> = outcome
            .manifest
            .keyframes_for(shot_id)
            .iter()
            .map(|k| k.frame)
            .collect();
        assert_eq!(frames.len(), 3, "{shot_id} keyframes {frames:?}");
        assert!(
            frames.windows(2).all(|w| w[0] < w[1]),
            "{shot_id} increasing {frames:?}"
        );
    }
    // Start/mid/end sampling hits shot boundaries exactly.
    let shot2_frames: Vec<i64> = outcome
        .manifest
        .keyframes_for("shot:2")
        .iter()
        .map(|k| k.frame)
        .collect();
    assert_eq!(shot2_frames, vec![120, 180, 239]);
}

#[test]
fn deliberately_cropped_subject_pinpoints_shot_subject_and_frame() {
    let mut docs = clean_docs();
    // Bead ends at x=1.62: its center sits past the right NDC edge while
    // part of the sphere is still in frame -> cropped, not missing.
    docs[1] = shot2(&[
        (120, [-0.82, 0.0, 0.62]),
        (228, [1.62, 0.0, -0.2]),
        (239, [1.62, 0.0, -0.2]),
    ]);
    let diagnostics = check_animatic_preview(&docs, &clean_plan(), &config()).unwrap();
    let cropped: Vec<_> = diagnostics
        .iter()
        .filter(|d| d.kind == PreviewCheckKind::CroppedSubject)
        .collect();
    assert!(
        !cropped.is_empty(),
        "expected a cropped diagnostic: {diagnostics:?}"
    );
    assert!(cropped.iter().all(|d| d.shot_id == "shot:2"), "{cropped:?}");
    assert!(
        cropped
            .iter()
            .all(|d| d.subject_id.as_deref() == Some("node:bead")),
        "{cropped:?}"
    );
    assert!(cropped.iter().any(|d| d.frame == Some(239)), "{cropped:?}");
    assert!(
        cropped.iter().all(|d| d.ndc_bounds.is_some()),
        "{cropped:?}"
    );
    // The cropped preview must not advance.
    let outcome = run_animatic_preview(
        &docs,
        &clean_plan(),
        &config(),
        &PreviewPolicy::new(0).unwrap(),
    )
    .unwrap();
    assert!(!outcome.decision.is_auto_advance());
}

#[test]
fn missing_subject_is_identified() {
    let mut docs = clean_docs();
    docs[1].nodes.retain(|n| n.node_id != "node:bead");
    docs[1].channels.clear();
    let diagnostics = check_animatic_preview(&docs, &clean_plan(), &config()).unwrap();
    let missing: Vec<_> = diagnostics
        .iter()
        .filter(|d| d.kind == PreviewCheckKind::MissingSubject)
        .collect();
    assert!(!missing.is_empty(), "diagnostics: {diagnostics:?}");
    assert!(missing
        .iter()
        .any(|d| d.shot_id == "shot:2" && d.subject_id.as_deref() == Some("node:bead")));
}

#[test]
fn subject_completely_outside_frame_is_missing_not_cropped() {
    let mut docs = clean_docs();
    docs[1] = shot2(&[
        (120, [-0.82, 0.0, 0.62]),
        (228, [6.0, 0.0, -0.2]),
        (239, [6.0, 0.0, -0.2]),
    ]);
    let diagnostics = check_animatic_preview(&docs, &clean_plan(), &config()).unwrap();
    assert!(
        diagnostics
            .iter()
            .any(|d| d.kind == PreviewCheckKind::MissingSubject
                && d.shot_id == "shot:2"
                && d.subject_id.as_deref() == Some("node:bead")),
        "{diagnostics:?}"
    );
}

#[test]
fn missing_shot_coverage_and_timing_gap_are_identified() {
    let docs = vec![shot1(), shot3()];
    let diagnostics = check_animatic_preview(&docs, &clean_plan(), &config()).unwrap();
    assert!(
        diagnostics
            .iter()
            .any(|d| d.kind == PreviewCheckKind::MissingShotCoverage && d.shot_id == "shot:2"),
        "{diagnostics:?}"
    );
    assert!(
        diagnostics
            .iter()
            .any(|d| d.kind == PreviewCheckKind::TimingGap && d.frame == Some(120)),
        "{diagnostics:?}"
    );
}

#[test]
fn screen_direction_reversal_across_cut_is_detected() {
    let mut docs = clean_docs();
    // Shot 1 bead now travels left-to-right; shot 2 travels right-to-left.
    docs[0].channels[0] = loc_channel(
        "node:bead",
        Interpolation::Linear,
        &[(0, [-0.82, 0.0, 0.62]), (119, [0.2, 0.0, -0.1])],
    );
    docs[1] = shot2(&[
        (120, [0.62, 0.0, -0.56]),
        (228, [-0.82, 0.0, 0.62]),
        (239, [-0.82, 0.0, 0.62]),
    ]);
    let diagnostics = check_animatic_preview(&docs, &clean_plan(), &config()).unwrap();
    let reversed: Vec<_> = diagnostics
        .iter()
        .filter(|d| d.kind == PreviewCheckKind::ScreenDirectionReversed)
        .collect();
    assert!(!reversed.is_empty(), "diagnostics: {diagnostics:?}");
    assert!(
        reversed.iter().any(|d| d.shot_id == "shot:2"
            && d.previous_shot_id.as_deref() == Some("shot:1")
            && d.subject_id.as_deref() == Some("node:bead")),
        "{reversed:?}"
    );

    // An explicitly planned flip is not a failure.
    let mut plan = clean_plan();
    plan.shots[1].allow_direction_flip = true;
    plan.shots[1].expected_screen_direction = None;
    let diagnostics = check_animatic_preview(&docs, &plan, &config()).unwrap();
    assert!(
        !diagnostics
            .iter()
            .any(|d| d.kind == PreviewCheckKind::ScreenDirectionReversed
                && d.previous_shot_id.as_deref() == Some("shot:1")),
        "{diagnostics:?}"
    );
}

fn cropped_docs() -> Vec<ShotDocument> {
    let mut docs = clean_docs();
    // Bead ends at x=1.62: cropped past the right edge (see
    // `deliberately_cropped_subject_pinpoints_shot_subject_and_frame`).
    docs[1] = shot2(&[
        (120, [-0.82, 0.0, 0.62]),
        (228, [1.62, 0.0, -0.2]),
        (239, [1.62, 0.0, -0.2]),
    ]);
    docs
}

#[test]
fn repeated_failures_stop_under_configured_policy() {
    let docs = cropped_docs();
    // Single pass (`run_animatic_preview`) must NOT burn retries
    // re-running identical inputs: one attempt, then `RepairRequired`
    // so the caller can repair and submit revised documents.
    let outcome = run_animatic_preview(
        &docs,
        &clean_plan(),
        &config(),
        &PreviewPolicy::new(2).unwrap(),
    )
    .unwrap();
    assert_eq!(
        outcome.attempts_used, 1,
        "single pass never retries unchanged inputs"
    );
    assert_eq!(
        outcome.decision,
        PreviewDecision::RepairRequired { attempts_used: 1 }
    );
    assert!(!outcome.diagnostics.is_empty());

    // Driven repairs that keep failing stop after `1 + max_retries`
    // attempts as `repair_exhausted`, invoking the callback exactly
    // `max_retries` times.
    let mut repair_calls = 0u32;
    let outcome = run_animatic_preview_with_repair(
        &docs,
        &clean_plan(),
        &config(),
        &PreviewPolicy::new(2).unwrap(),
        |attempt, diagnostics, current| {
            repair_calls += 1;
            assert_eq!(attempt, repair_calls, "attempt index is the failed attempt");
            assert!(!diagnostics.is_empty());
            Some(current.to_vec())
        },
    )
    .unwrap();
    assert_eq!(repair_calls, 2, "one repair invocation per retry");
    assert_eq!(outcome.attempts_used, 3, "initial attempt + 2 repairs");
    match &outcome.decision {
        PreviewDecision::ResumableStop {
            reason_code,
            detail,
            attempts_used,
            max_retries,
            ..
        } => {
            assert_eq!(reason_code, "repair_exhausted");
            assert!(detail.contains("preview_failed"), "{detail}");
            assert_eq!(*attempts_used, 3);
            assert_eq!(*max_retries, 2);
        }
        other => panic!("expected ResumableStop, got {other:?}"),
    }
    assert!(!outcome.diagnostics.is_empty());

    // Zero retries: a single attempt, then the same policy stop (and
    // the repair callback is never invoked without budget).
    let outcome = run_animatic_preview(
        &docs,
        &clean_plan(),
        &config(),
        &PreviewPolicy::new(0).unwrap(),
    )
    .unwrap();
    assert_eq!(outcome.attempts_used, 1);
    assert_eq!(outcome.decision.reason_code(), Some("repair_exhausted"));

    let mut repair_calls = 0u32;
    let outcome = run_animatic_preview_with_repair(
        &docs,
        &clean_plan(),
        &config(),
        &PreviewPolicy::new(0).unwrap(),
        |_, _, current| {
            repair_calls += 1;
            Some(current.to_vec())
        },
    )
    .unwrap();
    assert_eq!(repair_calls, 0, "no repair budget means no callback");
    assert_eq!(outcome.attempts_used, 1);
    assert_eq!(outcome.decision.reason_code(), Some("repair_exhausted"));
}

#[test]
fn behind_camera_subject_is_reported() {
    let mut docs = clean_docs();
    docs[1] = shot2(&[(120, [0.0, -5.0, 0.0]), (239, [0.0, -5.0, 0.0])]);
    let diagnostics = check_animatic_preview(&docs, &clean_plan(), &config()).unwrap();
    assert!(
        diagnostics
            .iter()
            .any(|d| d.kind == PreviewCheckKind::BehindCamera
                && d.shot_id == "shot:2"
                && d.subject_id.as_deref() == Some("node:bead")),
        "{diagnostics:?}"
    );
}

#[test]
fn invalid_preview_config_is_rejected() {
    let docs = clean_docs();
    let plan = clean_plan();
    let zero_height = AnimaticConfig {
        preview_height_px: 0,
        ..config()
    };
    assert!(matches!(
        run_animatic_preview(&docs, &plan, &zero_height, &PreviewPolicy::default()),
        Err(AnimaticError::InvalidConfig { .. })
    ));
    let bad_margin = AnimaticConfig {
        safe_margin_ndc: 0.5,
        ..config()
    };
    assert!(matches!(
        generate_animatic(&docs, &plan, &bad_margin),
        Err(AnimaticError::InvalidConfig { .. })
    ));
    let zero_keys = AnimaticConfig {
        sampling: KeyframeSampling::Uniform { count: 0 },
        ..config()
    };
    assert!(matches!(
        generate_animatic(&docs, &plan, &zero_keys),
        Err(AnimaticError::InvalidConfig { .. })
    ));
    // Zero-dimension target resolution.
    let mut broken = clean_docs();
    broken[0].resolution.width_px = 0;
    assert!(matches!(
        run_animatic_preview(&broken, &plan, &config(), &PreviewPolicy::default()),
        Err(AnimaticError::InvalidConfig { .. })
    ));
    // Downscale preserves the 9:16 aspect ratio.
    assert_eq!(config().preview_dimensions(1080, 1920).unwrap(), (270, 480));
}

#[test]
fn preview_is_deterministic_and_sampling_is_configurable() {
    let docs = clean_docs();
    let plan = clean_plan();
    let first = generate_animatic(&docs, &plan, &config()).unwrap();
    let second = generate_animatic(&docs, &plan, &config()).unwrap();
    assert_eq!(
        first, second,
        "identical inputs must render identical animatics"
    );

    let uniform = AnimaticConfig {
        sampling: KeyframeSampling::Uniform { count: 5 },
        ..config()
    };
    let manifest = generate_animatic(&docs, &plan, &uniform).unwrap();
    assert_eq!(manifest.keyframes.len(), 15);
    let shot2_frames: Vec<i64> = manifest
        .keyframes_for("shot:2")
        .iter()
        .map(|k| k.frame)
        .collect();
    assert_eq!(shot2_frames.first().copied(), Some(120));
    assert_eq!(shot2_frames.last().copied(), Some(239));
    assert!(
        shot2_frames.windows(2).all(|w| w[0] < w[1]),
        "{shot2_frames:?}"
    );
}

#[test]
fn auto_plan_from_documents_advances_clean_scene() {
    let docs = clean_docs();
    let outcome = run_animatic_preview_auto(&docs, &config(), &PreviewPolicy::default()).unwrap();
    assert!(outcome.passed(), "diagnostics: {:?}", outcome.diagnostics);
    assert!(outcome.decision.is_auto_advance());
}

// --- Regression tests for the PR #59 review findings (SLA-77) ---

fn bead_doc(shot_id: &str, start: i64, end: i64) -> ShotDocument {
    let bead = node(
        "node:bead",
        Some("bead@3"),
        Some(GeometryDef::Sphere { radius: 0.13 }),
        None,
        [0.0, 0.0, 0.0],
        [0.0, 0.0, 0.0],
    );
    make_shot(
        shot_id,
        start,
        end,
        [0.0, -5.0, 0.0],
        [0.0, 0.0, 0.0],
        vec![bead],
        vec![],
    )
}

fn bead_plan(shots: &[(&str, i64, i64)]) -> AnimaticPlan {
    AnimaticPlan::new(
        shots
            .iter()
            .map(|(shot_id, start, end)| {
                PlannedShotExpectation::new(
                    *shot_id,
                    *start,
                    *end,
                    vec![SubjectRequirement::required("node:bead")],
                )
            })
            .collect(),
    )
    .unwrap()
}

fn carrier_doc(carrier_scale: [f64; 3], carrier_rotation: [f64; 3]) -> ShotDocument {
    let mut carrier = node(
        "node:carrier",
        None,
        None,
        None,
        [0.0, 0.0, 0.0],
        carrier_rotation,
    );
    carrier.transform.scale = carrier_scale;
    let payload = node(
        "node:payload",
        Some("bead@3"),
        Some(GeometryDef::Box {
            size: [0.6, 0.4, 0.4],
        }),
        Some("node:carrier"),
        [0.3, 0.0, 0.0],
        [0.0, 0.0, 0.0],
    );
    make_shot(
        "shot:1",
        0,
        10,
        [0.0, -5.0, 0.0],
        [0.0, 0.0, 0.0],
        vec![carrier, payload],
        vec![],
    )
}

fn carrier_plan() -> AnimaticPlan {
    AnimaticPlan::new(vec![PlannedShotExpectation::new(
        "shot:1",
        0,
        10,
        vec![SubjectRequirement::required("node:carrier")],
    )])
    .unwrap()
}

/// Finding 1: geometry bounds must reflect the full ancestor world
/// transform (rotation + non-uniform scale), not just the node's local
/// transform around its world location.
#[test]
fn ancestor_rotation_and_scale_shape_subject_bounds() {
    // Framed baseline: identity ancestor, the payload is well inside
    // the safe frame (world x in [0, 0.6] at depth ~5).
    let framed = carrier_doc([1.0, 1.0, 1.0], [0.0, 0.0, 0.0]);
    let diagnostics = check_animatic_preview(&[framed], &carrier_plan(), &config()).unwrap();
    assert!(
        diagnostics.is_empty(),
        "identity ancestor must be framed cleanly: {diagnostics:?}"
    );

    // Non-uniform ancestor scale x6: the payload's full world x range
    // becomes [0, 3.6] (NDC x up to ~1.4, cropped). The node's local
    // bounds around its world center x=1.8 would be [1.5, 2.1]
    // (NDC <= 0.82, safe) — the old bug passed this shot.
    let scaled = carrier_doc([6.0, 1.0, 1.0], [0.0, 0.0, 0.0]);
    let diagnostics = check_animatic_preview(&[scaled], &carrier_plan(), &config()).unwrap();
    assert!(
        diagnostics
            .iter()
            .any(|d| d.kind == PreviewCheckKind::CroppedSubject
                && d.shot_id == "shot:1"
                && d.subject_id.as_deref() == Some("node:carrier")),
        "ancestor-scaled subject must be cropped: {diagnostics:?}"
    );

    // Rotated + scaled ancestor (Ry 90deg, scale x10): the scaled
    // x-extent [0, 6] rotates into the vertical axis (world z in
    // [-6, 0], NDC y down to ~-1.37, cropped). Local-only bounds
    // around the world center z=-3 would stay inside the safe frame.
    let rotated = carrier_doc([10.0, 1.0, 1.0], [0.0, 90.0, 0.0]);
    let diagnostics = check_animatic_preview(&[rotated], &carrier_plan(), &config()).unwrap();
    assert!(
        diagnostics
            .iter()
            .any(|d| d.kind == PreviewCheckKind::CroppedSubject
                && d.shot_id == "shot:1"
                && d.subject_id.as_deref() == Some("node:carrier")),
        "ancestor-rotated/scaled subject must be cropped: {diagnostics:?}"
    );
}

/// Finding 2: direct callers of `check_animatic_preview` cannot bypass
/// config validation (unbounded sampling / NaN safe margin).
#[test]
fn check_animatic_preview_validates_config_directly() {
    let docs = clean_docs();
    let plan = clean_plan();
    let unbounded = AnimaticConfig {
        sampling: KeyframeSampling::Uniform { count: u32::MAX },
        ..config()
    };
    assert!(
        matches!(
            check_animatic_preview(&docs, &plan, &unbounded),
            Err(AnimaticError::InvalidConfig { .. })
        ),
        "u32::MAX uniform sampling must be rejected before allocating"
    );
    for margin in [f64::NAN, f64::INFINITY, -0.1, 0.5] {
        let bad = AnimaticConfig {
            safe_margin_ndc: margin,
            ..config()
        };
        assert!(
            matches!(
                check_animatic_preview(&docs, &plan, &bad),
                Err(AnimaticError::InvalidConfig { .. })
            ),
            "safe_margin_ndc {margin} must be rejected"
        );
    }
    // `frames_for` is defensive even when called directly.
    let frames = KeyframeSampling::Uniform { count: u32::MAX }.frames_for(0, 10);
    assert!(
        frames.len() <= 64,
        "frames_for must cap uniform sampling, got {} frames",
        frames.len()
    );
}

/// Finding 3: a subject partly clipped by the near plane must fail
/// even when its surviving (in-front) corners project inside the
/// safe frame.
#[test]
fn partly_near_clipped_subject_does_not_pass() {
    // Long thin box along the view axis (y) centered just in front of
    // the camera at y=-3.4: its far corners (y=-2.95, depth 0.45)
    // project near NDC center, its near corners (y=-3.55) are behind
    // the camera / closer than clip_start=0.1. Dropping the clipped
    // corners (the old behavior) left only safely-framed corners.
    let subject = node(
        "node:bead",
        Some("bead@3"),
        Some(GeometryDef::Box {
            size: [0.02, 0.6, 0.02],
        }),
        None,
        [0.0, -3.25, 0.25],
        [0.0, 0.0, 0.0],
    );
    let doc = make_shot(
        "shot:1",
        0,
        10,
        [0.0, -3.4, 0.25],
        [0.0, 0.0, 0.25],
        vec![subject],
        vec![],
    );
    let plan = AnimaticPlan::new(vec![PlannedShotExpectation::new(
        "shot:1",
        0,
        10,
        vec![SubjectRequirement::required("node:bead")],
    )])
    .unwrap();
    let diagnostics = check_animatic_preview(&[doc], &plan, &config()).unwrap();
    assert!(
        diagnostics
            .iter()
            .any(|d| d.kind == PreviewCheckKind::CroppedSubject
                && d.shot_id == "shot:1"
                && d.subject_id.as_deref() == Some("node:bead")
                && d.message.contains("near plane")),
        "partly near-clipped subject must be flagged: {diagnostics:?}"
    );
}

/// Finding 4: keyframe hashes cover camera state and full node
/// transforms, so a lens/camera move or an in-place rotation/scale
/// (same `world_location`) changes the hash.
#[test]
fn keyframe_hash_depends_on_camera_and_in_place_node_transforms() {
    fn first_hash(doc: &ShotDocument) -> String {
        let plan = bead_plan(&[("shot:1", 0, 10)]);
        generate_animatic(std::slice::from_ref(doc), &plan, &config())
            .unwrap()
            .keyframes[0]
            .artifact
            .hash
            .as_str()
            .to_string()
    }
    let base_doc = bead_doc("shot:1", 0, 10);
    let base = first_hash(&base_doc);
    assert_eq!(
        base,
        first_hash(&bead_doc("shot:1", 0, 10)),
        "deterministic"
    );

    let mut lensed = bead_doc("shot:1", 0, 10);
    lensed.camera.lens_mm = 50.0;
    assert_ne!(base, first_hash(&lensed), "lens change must change hash");

    let mut moved_camera = bead_doc("shot:1", 0, 10);
    moved_camera.camera.location = [0.5, -5.0, 0.0];
    assert_ne!(
        base,
        first_hash(&moved_camera),
        "camera move must change hash"
    );

    // Rotation in place at the origin: world_location stays [0,0,0].
    let mut rotated = bead_doc("shot:1", 0, 10);
    rotated.nodes[0].transform.rotation_euler_deg = [0.0, 45.0, 0.0];
    assert_ne!(
        base,
        first_hash(&rotated),
        "in-place rotation must change hash"
    );

    // Scale in place at the origin: world_location stays [0,0,0].
    let mut scaled = bead_doc("shot:1", 0, 10);
    scaled.nodes[0].transform.scale = [2.0, 1.0, 1.0];
    assert_ne!(base, first_hash(&scaled), "in-place scale must change hash");

    // Geometry size is render-affecting metadata.
    let mut bigger = bead_doc("shot:1", 0, 10);
    bigger.nodes[0].geometry = Some(GeometryDef::Sphere { radius: 0.26 });
    assert_ne!(
        base,
        first_hash(&bigger),
        "geometry change must change hash"
    );
}

/// Finding 5: `total_frames` is the checked `[min start, max end)`
/// span, and overflowing/huge intervals are clean errors.
#[test]
fn total_frames_is_checked_span_and_huge_intervals_are_rejected() {
    // Gap: [0,10) and [20,30) cover the span [0,30) — total is 30,
    // not the summed durations (20).
    let gap_docs = vec![bead_doc("shot:1", 0, 10), bead_doc("shot:2", 20, 30)];
    let gap_plan = bead_plan(&[("shot:1", 0, 10), ("shot:2", 20, 30)]);
    let manifest = generate_animatic(&gap_docs, &gap_plan, &config()).unwrap();
    assert_eq!(manifest.total_frames, 30);

    // Overlap: [0,20) and [10,30) must not double-count to 40.
    let overlap_docs = vec![bead_doc("shot:1", 0, 20), bead_doc("shot:2", 10, 30)];
    let overlap_plan = bead_plan(&[("shot:1", 0, 20), ("shot:2", 10, 30)]);
    let manifest = generate_animatic(&overlap_docs, &overlap_plan, &config()).unwrap();
    assert_eq!(manifest.total_frames, 30);

    // Huge interval: rejected with an error, never a panic/wrap.
    let huge = vec![bead_doc("shot:1", 0, i64::MAX)];
    let small_plan = bead_plan(&[("shot:1", 0, 10)]);
    assert!(
        matches!(
            generate_animatic(&huge, &small_plan, &config()),
            Err(AnimaticError::InvalidShotInterval { .. })
        ),
        "[0, i64::MAX) must be rejected by generate_animatic"
    );
    assert!(
        matches!(
            check_animatic_preview(&huge, &small_plan, &config()),
            Err(AnimaticError::InvalidShotInterval { .. })
        ),
        "[0, i64::MAX) must be rejected by check_animatic_preview"
    );
    let extreme = vec![bead_doc("shot:1", i64::MIN, i64::MAX)];
    assert!(
        matches!(
            generate_animatic(&extreme, &small_plan, &config()),
            Err(AnimaticError::InvalidShotInterval { .. })
        ),
        "[i64::MIN, i64::MAX) must be rejected"
    );
    // Plan construction rejects an overflowing span as well.
    assert!(matches!(
        AnimaticPlan::new(vec![PlannedShotExpectation::new(
            "shot:1",
            i64::MIN,
            i64::MAX,
            vec![SubjectRequirement::required("node:bead")],
        )]),
        Err(AnimaticError::InvalidShotInterval { .. })
    ));
}

// --- Regression tests for the PR #59 second-round findings (SLA-77) ---

/// Finding 1a: a single `run_animatic_preview` pass with retries
/// remaining returns `RepairRequired` after one attempt instead of
/// burning every retry re-checking identical, unchanged inputs.
#[test]
fn single_pass_failing_preview_returns_repair_required_without_burning_retries() {
    let docs = cropped_docs();
    let outcome = run_animatic_preview(
        &docs,
        &clean_plan(),
        &config(),
        &PreviewPolicy::new(2).unwrap(),
    )
    .unwrap();
    assert_eq!(outcome.attempts_used, 1);
    assert_eq!(
        outcome.decision,
        PreviewDecision::RepairRequired { attempts_used: 1 }
    );
    assert!(
        outcome
            .diagnostics
            .iter()
            .any(|d| d.kind == PreviewCheckKind::CroppedSubject
                && d.shot_id == "shot:2"
                && d.subject_id.as_deref() == Some("node:bead")),
        "{:?}",
        outcome.diagnostics
    );
    // A clean preview still auto-advances in the same single pass.
    let clean = run_animatic_preview(
        &clean_docs(),
        &clean_plan(),
        &config(),
        &PreviewPolicy::new(2).unwrap(),
    )
    .unwrap();
    assert_eq!(clean.decision, PreviewDecision::AutoAdvance);
    assert_eq!(clean.attempts_used, 1);
}

/// Finding 1b: when the repair callback supplies documents that fix
/// the cropped subject, the preview auto-advances on attempt 2.
#[test]
fn repair_callback_fixing_cropped_subject_auto_advances_on_second_attempt() {
    let docs = cropped_docs();
    let mut repair_calls = 0u32;
    let outcome = run_animatic_preview_with_repair(
        &docs,
        &clean_plan(),
        &config(),
        &PreviewPolicy::new(2).unwrap(),
        |attempt, diagnostics, _current| {
            repair_calls += 1;
            assert_eq!(attempt, 1, "first repair follows the first failed attempt");
            assert!(
                diagnostics
                    .iter()
                    .any(|d| d.kind == PreviewCheckKind::CroppedSubject),
                "repair must see the cropped diagnostic: {diagnostics:?}"
            );
            let mut fixed = clean_docs();
            // Sanity: the replacement is exactly the clean shot 2.
            fixed[1] = clean_shot2();
            Some(fixed)
        },
    )
    .unwrap();
    assert_eq!(repair_calls, 1);
    assert_eq!(outcome.decision, PreviewDecision::AutoAdvance);
    assert_eq!(
        outcome.attempts_used, 2,
        "repair fixes it on the second attempt"
    );
    assert!(outcome.passed(), "{:?}", outcome.diagnostics);
    assert_eq!(outcome.manifest.keyframes.len(), 9);
}

/// Finding 1c: a repair callback that declines (`None`) stops
/// resumably at once instead of looping, and repeated supplied-but-
/// still-failing revisions stop with `repair_exhausted` after
/// `1 + max_retries` attempts.
#[test]
fn repair_callback_none_and_persistent_failures_stop_resumably() {
    let docs = cropped_docs();

    // Callback declines: resumable stop after the first attempt.
    let mut repair_calls = 0u32;
    let outcome = run_animatic_preview_with_repair(
        &docs,
        &clean_plan(),
        &config(),
        &PreviewPolicy::new(2).unwrap(),
        |_, _, _current| {
            repair_calls += 1;
            None
        },
    )
    .unwrap();
    assert_eq!(repair_calls, 1);
    assert_eq!(outcome.attempts_used, 1);
    assert_eq!(outcome.decision.reason_code(), Some("repair_exhausted"));
    assert!(!outcome.diagnostics.is_empty());

    // Callback keeps supplying the still-cropped documents: exactly
    // `1 + max_retries` attempts, `max_retries` callback invocations.
    let mut repair_calls = 0u32;
    let outcome = run_animatic_preview_with_repair(
        &docs,
        &clean_plan(),
        &config(),
        &PreviewPolicy::new(3).unwrap(),
        |attempt, _, current| {
            repair_calls += 1;
            assert_eq!(attempt, repair_calls);
            Some(current.to_vec())
        },
    )
    .unwrap();
    assert_eq!(repair_calls, 3);
    assert_eq!(outcome.attempts_used, 4, "initial attempt + 3 repairs");
    match &outcome.decision {
        PreviewDecision::ResumableStop {
            reason_code,
            detail,
            attempts_used,
            max_retries,
            ..
        } => {
            assert_eq!(reason_code, "repair_exhausted");
            assert!(detail.contains("preview_failed"), "{detail}");
            assert_eq!(*attempts_used, 4);
            assert_eq!(*max_retries, 3);
        }
        other => panic!("expected ResumableStop, got {other:?}"),
    }
}

/// Finding 2: the retry count is capped at `MAX_PREVIEW_RETRIES`;
/// oversized policies are rejected by the constructors, by
/// `validate()`, and by both preview runners (including policies
/// built via struct literal to bypass the constructors).
#[test]
fn preview_policy_retry_cap_is_enforced() {
    assert_eq!(MAX_PREVIEW_RETRIES, 16);
    // The constructor itself rejects `u32::MAX`.
    assert!(
        matches!(
            PreviewPolicy::new(u32::MAX),
            Err(AnimaticError::InvalidConfig { .. })
        ),
        "PreviewPolicy::new(u32::MAX) must be rejected"
    );
    assert!(matches!(
        PreviewPolicy::new(MAX_PREVIEW_RETRIES + 1),
        Err(AnimaticError::InvalidConfig { .. })
    ));
    assert!(matches!(
        PreviewPolicy::try_new(u32::MAX),
        Err(AnimaticError::InvalidConfig { .. })
    ));
    // The cap itself is accepted.
    let at_cap = PreviewPolicy::new(MAX_PREVIEW_RETRIES).unwrap();
    assert_eq!(at_cap.max_retries, MAX_PREVIEW_RETRIES);
    assert_eq!(at_cap.max_attempts(), MAX_PREVIEW_RETRIES + 1);
    assert!(at_cap.validate().is_ok());

    // Struct-literal construction bypasses `new`, so the runners must
    // validate too.
    let docs = clean_docs();
    let plan = clean_plan();
    let oversized = PreviewPolicy {
        max_retries: u32::MAX,
    };
    assert!(matches!(
        oversized.validate(),
        Err(AnimaticError::InvalidConfig { .. })
    ));
    assert!(
        matches!(
            run_animatic_preview(&docs, &plan, &config(), &oversized),
            Err(AnimaticError::InvalidConfig { .. })
        ),
        "run_animatic_preview must reject max_retries=u32::MAX"
    );
    let mut repair_calls = 0u32;
    assert!(
        matches!(
            run_animatic_preview_with_repair(
                &docs,
                &plan,
                &config(),
                &oversized,
                |_, _, current| {
                    repair_calls += 1;
                    Some(current.to_vec())
                }
            ),
            Err(AnimaticError::InvalidConfig { .. })
        ),
        "run_animatic_preview_with_repair must reject max_retries=u32::MAX"
    );
    assert_eq!(repair_calls, 0, "rejected policy must not run any attempt");
    assert!(matches!(
        run_animatic_preview_auto(&docs, &config(), &oversized),
        Err(AnimaticError::InvalidConfig { .. })
    ));
}

/// Finding 3: shots disagreeing on target resolution (hence on the
/// derived preview canvas) are rejected instead of being silently
/// represented by the first shot's manifest dimensions.
#[test]
fn mismatched_shot_resolutions_are_rejected() {
    // Landscape shot inside a portrait sequence.
    let mut docs = clean_docs();
    docs[1].resolution = Resolution {
        width_px: 1920,
        height_px: 1080,
    };
    let plan = clean_plan();
    assert!(
        matches!(
            generate_animatic(&docs, &plan, &config()),
            Err(AnimaticError::InvalidConfig { reason }) if reason.contains("resolution")
        ),
        "generate_animatic must reject mismatched resolutions"
    );
    assert!(
        matches!(
            check_animatic_preview(&docs, &plan, &config()),
            Err(AnimaticError::InvalidConfig { reason }) if reason.contains("resolution")
        ),
        "check_animatic_preview must reject mismatched resolutions"
    );
    assert!(
        matches!(
            run_animatic_preview(&docs, &plan, &config(), &PreviewPolicy::default()),
            Err(AnimaticError::InvalidConfig { .. })
        ),
        "run_animatic_preview must reject mismatched resolutions"
    );

    // Same aspect ratio but a different target resolution is still a
    // different sequence canvas for the manifest: also rejected.
    let mut docs = clean_docs();
    docs[2].resolution = Resolution {
        width_px: 540,
        height_px: 960,
    };
    assert!(
        matches!(
            generate_animatic(&docs, &plan, &config()),
            Err(AnimaticError::InvalidConfig { reason }) if reason.contains("resolution")
        ),
        "generate_animatic must reject a differently-scaled shot resolution"
    );
}

/// Finding 4: shots with mixed `fps` are rejected instead of silently
/// recording only the first shot's frame rate in the manifest.
#[test]
fn mixed_fps_shots_are_rejected() {
    let mut docs = clean_docs();
    docs[1].fps = 60;
    docs[2].fps = 60;
    let plan = clean_plan();
    assert!(
        matches!(
            generate_animatic(&docs, &plan, &config()),
            Err(AnimaticError::InvalidConfig { reason }) if reason.contains("fps")
        ),
        "generate_animatic must reject mixed fps (24 + 60)"
    );
    assert!(
        matches!(
            check_animatic_preview(&docs, &plan, &config()),
            Err(AnimaticError::InvalidConfig { reason }) if reason.contains("fps")
        ),
        "check_animatic_preview must reject mixed fps (24 + 60)"
    );
    assert!(
        matches!(
            run_animatic_preview(&docs, &plan, &config(), &PreviewPolicy::default()),
            Err(AnimaticError::InvalidConfig { .. })
        ),
        "run_animatic_preview must reject mixed fps"
    );
    // A uniform non-default fps is fine and is what the manifest records.
    let mut docs = clean_docs();
    for doc in &mut docs {
        doc.fps = 60;
    }
    let manifest = generate_animatic(&docs, &plan, &config()).unwrap();
    assert_eq!(manifest.fps, 60);
}

#[test]
fn zero_lens_and_invalid_camera_parameters_fail_preview_check() {
    // lens_mm = 0.0 previously produced tan_h = +inf so offscreen subjects
    // projected to NDC (0, 0) and falsely auto-advanced.
    let mut docs = cropped_docs();
    docs[1].camera.lens_mm = 0.0;
    let diags = check_animatic_preview(&docs, &clean_plan(), &config()).unwrap();
    assert!(
        diags
            .iter()
            .any(|d| d.kind == PreviewCheckKind::PoseEvaluationFailed && d.shot_id == "shot:2"),
        "zero lens must produce PoseEvaluationFailed on shot:2, got {diags:?}"
    );
    let outcome = run_animatic_preview(
        &docs,
        &clean_plan(),
        &config(),
        &PreviewPolicy::new(0).unwrap(),
    )
    .unwrap();
    assert_ne!(outcome.decision, PreviewDecision::AutoAdvance);

    // Zero sensor width and inverted clip planes must also fail projection.
    let mut bad_sensor = clean_docs();
    bad_sensor[0].camera.sensor_width_mm = 0.0;
    let diags = check_animatic_preview(&bad_sensor, &clean_plan(), &config()).unwrap();
    assert!(
        diags
            .iter()
            .any(|d| d.kind == PreviewCheckKind::PoseEvaluationFailed && d.shot_id == "shot:1"),
        "{diags:?}"
    );

    let mut bad_clip = clean_docs();
    bad_clip[2].camera.clip_end = bad_clip[2].camera.clip_start;
    let diags = check_animatic_preview(&bad_clip, &clean_plan(), &config()).unwrap();
    assert!(
        diags
            .iter()
            .any(|d| d.kind == PreviewCheckKind::PoseEvaluationFailed && d.shot_id == "shot:3"),
        "{diags:?}"
    );
}

#[test]
fn offline_animatic_placeholder_artifacts_use_opaque_media_type() {
    let manifest = generate_animatic(&clean_docs(), &clean_plan(), &config()).unwrap();
    assert_eq!(
        manifest.timing_preview.media_type,
        "application/octet-stream"
    );
    assert!(!manifest.keyframes.is_empty());
    for kf in &manifest.keyframes {
        assert_eq!(kf.artifact.media_type, "application/octet-stream");
    }
}
