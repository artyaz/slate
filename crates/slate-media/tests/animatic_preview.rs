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
    AnimaticConfig, AnimaticError, AnimaticPlan, KeyframeSampling, PlannedShotExpectation,
    PreviewCheckKind, PreviewDecision, PreviewPolicy, SubjectRequirement,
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
    let diagnostics = check_animatic_preview(&docs, &clean_plan(), &config());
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
    let outcome =
        run_animatic_preview(&docs, &clean_plan(), &config(), &PreviewPolicy::new(0)).unwrap();
    assert!(!outcome.decision.is_auto_advance());
}

#[test]
fn missing_subject_is_identified() {
    let mut docs = clean_docs();
    docs[1].nodes.retain(|n| n.node_id != "node:bead");
    docs[1].channels.clear();
    let diagnostics = check_animatic_preview(&docs, &clean_plan(), &config());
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
    let diagnostics = check_animatic_preview(&docs, &clean_plan(), &config());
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
    let diagnostics = check_animatic_preview(&docs, &clean_plan(), &config());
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
    let diagnostics = check_animatic_preview(&docs, &clean_plan(), &config());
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
    let diagnostics = check_animatic_preview(&docs, &plan, &config());
    assert!(
        !diagnostics
            .iter()
            .any(|d| d.kind == PreviewCheckKind::ScreenDirectionReversed
                && d.previous_shot_id.as_deref() == Some("shot:1")),
        "{diagnostics:?}"
    );
}

#[test]
fn repeated_failures_stop_under_configured_policy() {
    let mut docs = clean_docs();
    docs[1] = shot2(&[
        (120, [-0.82, 0.0, 0.62]),
        (228, [1.62, 0.0, -0.2]),
        (239, [1.62, 0.0, -0.2]),
    ]);
    let outcome =
        run_animatic_preview(&docs, &clean_plan(), &config(), &PreviewPolicy::new(2)).unwrap();
    assert_eq!(outcome.attempts_used, 3, "initial attempt + 2 retries");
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

    // Zero retries: a single attempt, then the same policy stop.
    let outcome =
        run_animatic_preview(&docs, &clean_plan(), &config(), &PreviewPolicy::new(0)).unwrap();
    assert_eq!(outcome.attempts_used, 1);
    assert_eq!(outcome.decision.reason_code(), Some("repair_exhausted"));
}

#[test]
fn behind_camera_subject_is_reported() {
    let mut docs = clean_docs();
    docs[1] = shot2(&[(120, [0.0, -5.0, 0.0]), (239, [0.0, -5.0, 0.0])]);
    let diagnostics = check_animatic_preview(&docs, &clean_plan(), &config());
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
