//! SLA-75: stateless absolute-frame pose evaluation.
//!
//! The three benchmark shots mirror `fixtures/last-drop/expected-poses.json`
//! and `docs/architecture/examples/shot-format/valid-shot-0{1,2,3}-*.json`,
//! with fixture coordinates converted to v1 by shot-format §1.3
//! (`v1 = [fixture.x, -fixture.z, fixture.y]`; all fixture z are 0, so the
//! bead path `[-0.82,0.62,0] -> [0.62,-0.56,0]` becomes
//! `[-0.82,0,0.62] -> [0.62,0,-0.56]`). Pure Rust constructors only, so the
//! crate stays zero-dependency.

use slate_domain::{
    camera_right_axis, evaluate_sequence_pose, evaluate_shot_pose, verify_contact_gated_payoff,
    verify_left_to_right_continuity, AnimProperty, CameraDef, ContinuityError, EvaluatedFramePose,
    FrameInterval, Interpolation, Keyframe, KeyframeChannel, KeyframeValue, PoseEvalError,
    Resolution, SceneNode, ShotDocument, Transform3D,
};

const BEAD: &str = "node:bead";
const FLOWER_HUB: &str = "node:flower-hub";
const BEAD_START: [f64; 3] = [-0.82, 0.0, 0.62];
const BEAD_REST: [f64; 3] = [0.62, 0.0, -0.56];
const CONTACT_FRAME: i64 = 228;
const HOLD_START: i64 = 336;

fn node(node_id: &str, location: [f64; 3]) -> SceneNode {
    SceneNode {
        node_id: node_id.to_string(),
        asset_ref: None,
        geometry: None,
        material_ref: None,
        parent_node_id: None,
        transform: Transform3D {
            location,
            rotation_euler_deg: [0.0; 3],
            scale: [1.0; 3],
        },
    }
}

fn camera(location: [f64; 3], target: [f64; 3]) -> CameraDef {
    CameraDef {
        camera_id: "camera:shot".to_string(),
        rig_ref: None,
        location,
        target: Some(target),
        rotation_euler_deg: None,
        lens_mm: 35.0,
        sensor_width_mm: 36.0,
        clip_start: 0.1,
        clip_end: 100.0,
        movement: "locked-off".to_string(),
    }
}

fn key(frame: i64, value: KeyframeValue) -> Keyframe {
    Keyframe {
        frame,
        value,
        handle_in: None,
        handle_out: None,
    }
}

fn v3(frame: i64, value: [f64; 3]) -> Keyframe {
    key(frame, KeyframeValue::Vec(value.to_vec()))
}

fn sc(frame: i64, value: f64) -> Keyframe {
    key(frame, KeyframeValue::Scalar(value))
}

fn channel(
    node_id: &str,
    property: AnimProperty,
    interpolation: Interpolation,
    keyframes: Vec<Keyframe>,
) -> KeyframeChannel {
    KeyframeChannel {
        node_id: node_id.to_string(),
        property,
        interpolation_name: interpolation.as_str().to_string(),
        interpolation,
        keyframes,
    }
}

fn shot_doc(
    shot_id: &str,
    start: i64,
    end: i64,
    cam: CameraDef,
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
        coordinate_system: slate_domain::CoordinateSystem::default(),
        asset_manifest: Vec::new(),
        materials: Vec::new(),
        nodes,
        lights: Vec::new(),
        camera: cam,
        channels,
    }
}

/// The three Last Drop benchmark shots ([0,120), [120,240), [240,360))$.
fn benchmark_shots() -> Vec<ShotDocument> {
    let flower_nodes = || {
        vec![
            node(BEAD, BEAD_START),
            node("node:flower", [0.95, 0.0, -0.83]),
            node(FLOWER_HUB, [0.0, -0.05, 0.89]),
        ]
    };
    let shot1 = shot_doc(
        "shot:1",
        0,
        120,
        camera([0.0, -3.4, 0.25], [0.0, 0.0, 0.0]),
        flower_nodes(),
        vec![
            channel(
                BEAD,
                AnimProperty::Location,
                Interpolation::Constant,
                vec![v3(0, BEAD_START), v3(119, BEAD_START)],
            ),
            channel(
                FLOWER_HUB,
                AnimProperty::PetalOpeningAngleDeg,
                Interpolation::Constant,
                vec![sc(0, 0.0), sc(119, 0.0)],
            ),
        ],
    );
    let shot2 = shot_doc(
        "shot:2",
        120,
        240,
        camera([-0.15, -3.0, 0.15], [0.0, 0.0, 0.0]),
        vec![node(BEAD, BEAD_START)],
        vec![channel(
            BEAD,
            AnimProperty::Location,
            Interpolation::Linear,
            vec![
                v3(120, [-0.82, 0.0, 0.62]),
                v3(144, [-0.66, 0.0, 0.56]),
                v3(168, [-0.46, 0.0, 0.48]),
                v3(192, [-0.22, 0.0, 0.38]),
                v3(216, [0.08, 0.0, 0.24]),
                v3(222, [0.35, 0.0, -0.05]),
                v3(227, [0.55, 0.0, -0.42]),
                v3(228, BEAD_REST),
                v3(239, BEAD_REST),
            ],
        )],
    );
    let shot3 = shot_doc(
        "shot:3",
        240,
        360,
        camera([0.55, -2.6, -0.1], [0.95, 0.0, 0.06]),
        {
            let mut nodes = flower_nodes();
            nodes[0] = node(BEAD, BEAD_REST);
            nodes
        },
        vec![
            channel(
                BEAD,
                AnimProperty::Location,
                Interpolation::Constant,
                vec![v3(240, BEAD_REST), v3(359, BEAD_REST)],
            ),
            channel(
                FLOWER_HUB,
                AnimProperty::PetalOpeningAngleDeg,
                Interpolation::Linear,
                vec![
                    sc(240, 0.0),
                    sc(264, 19.0),
                    sc(288, 38.0),
                    sc(312, 56.0),
                    sc(335, 74.0),
                    sc(336, 75.0),
                    sc(359, 75.0),
                ],
            ),
        ],
    );
    vec![shot1, shot2, shot3]
}

fn pose_at(shots: &[ShotDocument], frame: i64) -> EvaluatedFramePose {
    evaluate_sequence_pose(shots, frame).expect("frame inside the sequence")
}

fn angle_at(shots: &[ShotDocument], frame: i64) -> f64 {
    pose_at(shots, frame)
        .petal_opening_angle_deg(FLOWER_HUB)
        .unwrap_or(0.0)
}

fn bead_at(shots: &[ShotDocument], frame: i64) -> [f64; 3] {
    pose_at(shots, frame)
        .location_of(BEAD)
        .expect("bead declared")
}

#[test]
fn random_access_equals_sequential_playback_exactly() {
    let shots = benchmark_shots();
    // Sequential playback: every frame in order.
    let sequential: Vec<EvaluatedFramePose> = (0..360).map(|f| pose_at(&shots, f)).collect();
    // Independent sampling in reverse / scrambled order.
    let mut sampled: Vec<i64> = vec![60, 120, 180, 228, 240, 288, 336, 359];
    sampled.reverse();
    sampled.extend([359, 0, 264, 119, 227, 312, 144, 335, 1, 239]);
    for frame in sampled {
        let random_pose = pose_at(&shots, frame);
        let sequential_pose = &sequential[frame as usize];
        assert_eq!(random_pose, *sequential_pose, "frame {frame}");
        // Re-evaluating the same frame again must not drift either.
        assert_eq!(
            pose_at(&shots, frame),
            random_pose,
            "frame {frame} re-sampled"
        );
    }
    // Full reverse-order sweep over all 360 frames.
    for frame in (0..360).rev() {
        assert_eq!(
            pose_at(&shots, frame),
            sequential[frame as usize],
            "frame {frame}"
        );
    }
    // Spot-check exact benchmark poses and camera evaluation.
    assert_eq!(bead_at(&shots, 0), BEAD_START);
    assert_eq!(bead_at(&shots, 120), BEAD_START);
    assert_eq!(bead_at(&shots, CONTACT_FRAME), BEAD_REST);
    assert_eq!(bead_at(&shots, 359), BEAD_REST);
    let cam1 = pose_at(&shots, 60).camera;
    assert_eq!(cam1.location, [0.0, -3.4, 0.25]);
    assert_eq!(cam1.target, Some([0.0, 0.0, 0.0]));
    assert_eq!(cam1.lens_mm, 35.0);
    let cam3 = pose_at(&shots, 288).camera;
    assert_eq!(cam3.location, [0.55, -2.6, -0.1]);
    assert_eq!(cam3.target, Some([0.95, 0.0, 0.06]));
}

#[test]
fn flower_opens_only_after_contact_and_holds_final_pose() {
    let shots = benchmark_shots();
    // Strictly closed for every frame up to and including contact (228).
    for frame in 0..=CONTACT_FRAME {
        assert_eq!(angle_at(&shots, frame), 0.0, "frame {frame}");
    }
    // Opens after contact: strictly positive once bloom starts (241..336),
    // monotonically non-decreasing from contact onward.
    let mut previous = angle_at(&shots, CONTACT_FRAME);
    for frame in (CONTACT_FRAME + 1)..360 {
        let angle = angle_at(&shots, frame);
        assert!(angle >= previous, "frame {frame}: {angle} < {previous}");
        previous = angle;
    }
    for frame in 241..HOLD_START {
        assert!(angle_at(&shots, frame) > 0.0, "frame {frame}");
    }
    assert_eq!(angle_at(&shots, HOLD_START), 75.0);
    assert_eq!(angle_at(&shots, 288), 38.0);
    assert_eq!(angle_at(&shots, 264), 19.0);
    // Final hold: every frame in [336, 360) is the identical pose.
    let hold_pose = pose_at(&shots, HOLD_START);
    for frame in HOLD_START..360 {
        let pose = pose_at(&shots, frame);
        // Identical pose (everything but the frame index itself).
        assert_eq!(pose.nodes, hold_pose.nodes, "frame {frame}");
        assert_eq!(pose.scalars, hold_pose.scalars, "frame {frame}");
        assert_eq!(pose.petal_opening_angle_deg(FLOWER_HUB), Some(75.0));
        assert_eq!(pose.location_of(BEAD), Some(BEAD_REST));
        assert_eq!(pose.camera, hold_pose.camera);
    }
    // Sequence-level invariant helpers agree.
    verify_contact_gated_payoff(&shots, CONTACT_FRAME, HOLD_START, FLOWER_HUB)
        .expect("benchmark payoff is contact-gated with hold from 336");
}

#[test]
fn contact_gated_payoff_rejects_early_opening_and_broken_hold() {
    let mut shots = benchmark_shots();
    // Flower already open in shot 1: violates the pre-contact invariant.
    shots[0].channels[1].keyframes[0].value = KeyframeValue::Scalar(10.0);
    shots[0].channels[1].keyframes[1].value = KeyframeValue::Scalar(10.0);
    let err = verify_contact_gated_payoff(&shots, CONTACT_FRAME, HOLD_START, FLOWER_HUB)
        .expect_err("early opening must be rejected");
    assert!(
        matches!(err, ContinuityError::PetalOpenedBeforeContact { .. }),
        "{err}"
    );

    // Hold broken: petal angle drifts after 336.
    let mut shots = benchmark_shots();
    shots[2].channels[1].keyframes[6].value = KeyframeValue::Scalar(70.0);
    let err = verify_contact_gated_payoff(&shots, CONTACT_FRAME, HOLD_START, FLOWER_HUB)
        .expect_err("broken hold must be rejected");
    assert!(
        matches!(
            err,
            ContinuityError::PetalNotMonotonicAfterContact { .. }
                | ContinuityError::FinalHoldViolated { .. }
        ),
        "{err}"
    );

    // Hold start must come after contact.
    let shots = benchmark_shots();
    let err = verify_contact_gated_payoff(&shots, CONTACT_FRAME, CONTACT_FRAME, FLOWER_HUB)
        .expect_err("hold at contact must be rejected");
    assert!(
        matches!(err, ContinuityError::InvalidContactOrHold { .. }),
        "{err}"
    );
}

#[test]
fn continuity_checkers_reject_uncovered_frame_gaps() {
    // Gap between shots: shot 2 ends at 240 but shot 3 starts at 250, so
    // frames [240, 250) are covered by no shot and must not be skipped.
    let mut shots = benchmark_shots();
    shots[2].frame_interval.start_frame = 250;
    let err = verify_contact_gated_payoff(&shots, CONTACT_FRAME, HOLD_START, FLOWER_HUB)
        .expect_err("inter-shot gap must be rejected");
    assert_eq!(
        err,
        ContinuityError::FrameNotCovered { frame: 240 },
        "{err}"
    );
    let err =
        verify_left_to_right_continuity(&shots, BEAD).expect_err("inter-shot gap must be rejected");
    assert_eq!(
        err,
        ContinuityError::FrameNotCovered { frame: 240 },
        "{err}"
    );

    // Gap inside the final hold: shot 3 ends at 350, the hold tail starts
    // at 355 holding the same angle, but frames [350, 355) of the hold
    // [336, 360) are uncovered.
    let mut shots = benchmark_shots();
    shots[2].frame_interval.end_frame = 350;
    shots.push(shot_doc(
        "shot:4",
        355,
        360,
        camera([0.55, -2.6, -0.1], [0.95, 0.0, 0.06]),
        vec![node(FLOWER_HUB, [0.0, -0.05, 0.89])],
        vec![channel(
            FLOWER_HUB,
            AnimProperty::PetalOpeningAngleDeg,
            Interpolation::Constant,
            vec![sc(355, 75.0), sc(359, 75.0)],
        )],
    ));
    let err = verify_contact_gated_payoff(&shots, CONTACT_FRAME, HOLD_START, FLOWER_HUB)
        .expect_err("gap inside the final hold must be rejected");
    assert_eq!(
        err,
        ContinuityError::FrameNotCovered { frame: 350 },
        "{err}"
    );

    // Hold start before the first shot's coverage is likewise uncovered.
    let shots = vec![benchmark_shots().into_iter().nth(2).unwrap()];
    let err = verify_contact_gated_payoff(&shots, 100, 200, FLOWER_HUB)
        .expect_err("hold start before sequence coverage must be rejected");
    assert_eq!(
        err,
        ContinuityError::FrameNotCovered { frame: 200 },
        "{err}"
    );
}

#[test]
fn left_to_right_action_preserved_across_cuts() {
    let shots = benchmark_shots();
    verify_left_to_right_continuity(&shots, BEAD)
        .expect("bead rolls left-to-right in every shot that moves");
    // Shot 1 camera looks along +y, so screen-right is +x exactly.
    assert_eq!(
        camera_right_axis(&shots[0].camera).unwrap(),
        [1.0, 0.0, 0.0]
    );

    // Flipping shot 2's camera to the far side of the bench reverses
    // screen direction: the same +x world motion now runs right-to-left.
    let mut flipped = benchmark_shots();
    flipped[1].camera.location = [0.0, 3.0, 0.15];
    assert_eq!(
        camera_right_axis(&flipped[1].camera).unwrap(),
        [-1.0, 0.0, 0.0]
    );
    let err = verify_left_to_right_continuity(&flipped, BEAD)
        .expect_err("flipped camera must be rejected");
    assert!(
        matches!(
            err,
            ContinuityError::ScreenMotionReversed { .. }
                | ContinuityError::ScreenDirectionReversed { .. }
        ),
        "{err}"
    );

    // Unknown subject and empty sequence are rejected distinctly.
    let err = verify_left_to_right_continuity(&shots, "node:missing").expect_err("no subject");
    assert!(
        matches!(err, ContinuityError::SubjectNotFound { .. }),
        "{err}"
    );
    let err = verify_left_to_right_continuity(&[], BEAD).expect_err("empty sequence");
    assert!(matches!(err, ContinuityError::EmptySequence), "{err}");
}

/// One-node shot on [0, 100) with a single channel, for interpolation tests.
fn single_channel_doc(
    property: AnimProperty,
    interpolation: Interpolation,
    keyframes: Vec<Keyframe>,
) -> ShotDocument {
    shot_doc(
        "shot:unit",
        0,
        100,
        camera([0.0, -3.0, 0.0], [0.0, 0.0, 0.0]),
        vec![node("node:a", [0.0; 3])],
        vec![channel("node:a", property, interpolation, keyframes)],
    )
}

#[test]
fn constant_interpolation_holds_left_and_clamps() {
    let doc = single_channel_doc(
        AnimProperty::Location,
        Interpolation::Constant,
        vec![v3(10, [0.0, 0.0, 0.0]), v3(20, [10.0, 20.0, 30.0])],
    );
    assert_eq!(
        evaluate_shot_pose(&doc, 0).unwrap().nodes[0]
            .transform
            .location,
        [0.0; 3]
    );
    assert_eq!(
        evaluate_shot_pose(&doc, 10).unwrap().nodes[0]
            .transform
            .location,
        [0.0; 3]
    );
    assert_eq!(
        evaluate_shot_pose(&doc, 19).unwrap().nodes[0]
            .transform
            .location,
        [0.0; 3]
    );
    assert_eq!(
        evaluate_shot_pose(&doc, 20).unwrap().nodes[0]
            .transform
            .location,
        [10.0, 20.0, 30.0]
    );
    // After the last keyframe the final value holds (clean final hold).
    assert_eq!(
        evaluate_shot_pose(&doc, 99).unwrap().nodes[0]
            .transform
            .location,
        [10.0, 20.0, 30.0]
    );
}

#[test]
fn linear_interpolation_is_exact_lerp() {
    let doc = single_channel_doc(
        AnimProperty::PetalOpeningAngleDeg,
        Interpolation::Linear,
        vec![sc(10, 0.0), sc(20, 10.0)],
    );
    let at = |f: i64| {
        evaluate_shot_pose(&doc, f)
            .unwrap()
            .petal_opening_angle_deg("node:a")
            .unwrap()
    };
    assert_eq!(at(0), 0.0); // clamped before first keyframe
    assert_eq!(at(10), 0.0);
    assert_eq!(at(15), 5.0); // (1 - 0.5) * 0 + 0.5 * 10
    assert_eq!(at(20), 10.0);
    assert_eq!(at(99), 10.0); // clamped after last keyframe

    let doc = single_channel_doc(
        AnimProperty::Location,
        Interpolation::Linear,
        vec![v3(10, [0.0, 10.0, 20.0]), v3(20, [10.0, 20.0, 30.0])],
    );
    assert_eq!(
        evaluate_shot_pose(&doc, 15).unwrap().nodes[0]
            .transform
            .location,
        [5.0, 15.0, 25.0]
    );
}

#[test]
fn bezier_interpolation_matches_cubic_formula() {
    // v0=0 at 0, v1=100 at 40, handleOut=100, handleIn=0.
    // At t=0.25 (frame 10): B = 3*(0.75)^2*0.25*100 + 0.25^3*100 = 43.75.
    let mut k0 = sc(0, 0.0);
    k0.handle_out = Some(KeyframeValue::Scalar(100.0));
    let mut k1 = sc(40, 100.0);
    k1.handle_in = Some(KeyframeValue::Scalar(0.0));
    let doc = single_channel_doc(
        AnimProperty::PetalOpeningAngleDeg,
        Interpolation::Bezier,
        vec![k0, k1],
    );
    let at = |f: i64| {
        evaluate_shot_pose(&doc, f)
            .unwrap()
            .petal_opening_angle_deg("node:a")
            .unwrap()
    };
    assert_eq!(at(0), 0.0);
    assert_eq!(at(10), 43.75);
    assert_eq!(at(20), 50.0); // t=0.5: 0.375*100 + 0.125*100
    assert_eq!(at(40), 100.0);
    assert_eq!(at(99), 100.0);

    // Missing handles fall back to the linear handles: the curve is linear.
    let doc = single_channel_doc(
        AnimProperty::PetalOpeningAngleDeg,
        Interpolation::Bezier,
        vec![sc(0, 0.0), sc(40, 100.0)],
    );
    let at = |f: i64| {
        evaluate_shot_pose(&doc, f)
            .unwrap()
            .petal_opening_angle_deg("node:a")
            .unwrap()
    };
    assert_eq!(at(10), 25.0);
    assert_eq!(at(20), 50.0);
    assert_eq!(at(30), 75.0);
}

#[test]
fn segment_lit_is_constant_step_only() {
    let doc = single_channel_doc(
        AnimProperty::SegmentLit,
        Interpolation::Constant,
        vec![sc(0, 0.0), sc(50, 1.0)],
    );
    let at = |f: i64| evaluate_shot_pose(&doc, f).unwrap().nodes[0].segment_lit;
    assert_eq!(at(0), Some(0.0));
    assert_eq!(at(49), Some(0.0));
    assert_eq!(at(50), Some(1.0));
    assert_eq!(at(99), Some(1.0));

    let doc = single_channel_doc(
        AnimProperty::SegmentLit,
        Interpolation::Linear,
        vec![sc(0, 0.0), sc(50, 1.0)],
    );
    let err = evaluate_shot_pose(&doc, 25).expect_err("linear segmentLit must be rejected");
    assert!(
        matches!(err, PoseEvalError::NonConstantSegmentLit { .. }),
        "{err}"
    );
}

#[test]
fn segment_lit_rejects_non_binary_and_non_finite_values() {
    // Fractional and out-of-domain binary values are rejected even with
    // constant interpolation, at the offending keyframe.
    for bad in [0.5, 2.0] {
        let doc = single_channel_doc(
            AnimProperty::SegmentLit,
            Interpolation::Constant,
            vec![sc(0, 0.0), sc(50, bad)],
        );
        let err = evaluate_shot_pose(&doc, 25).expect_err("non-binary segmentLit must be rejected");
        assert_eq!(
            err,
            PoseEvalError::InvalidKeyframeValue {
                shot_id: "shot:unit".to_string(),
                node_id: "node:a".to_string(),
                property: "segmentLit".to_string(),
                frame: 50,
                reason: "segmentLit must be exactly 0 or 1",
            },
            "{bad}"
        );
    }
    // Negative, non-finite, and any other non-{0,1} values fail cleanly too.
    for bad in [-1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let doc = single_channel_doc(
            AnimProperty::SegmentLit,
            Interpolation::Constant,
            vec![sc(0, bad)],
        );
        let err = evaluate_shot_pose(&doc, 0).expect_err("non-binary segmentLit must be rejected");
        assert!(
            matches!(err, PoseEvalError::InvalidKeyframeValue { .. }),
            "{bad}: {err}"
        );
    }
}

#[test]
fn out_of_range_frames_are_rejected() {
    let shots = benchmark_shots();
    for (doc, frame) in [
        (&shots[0], -1),
        (&shots[0], 120),
        (&shots[1], 119),
        (&shots[2], 360),
    ] {
        let err = evaluate_shot_pose(doc, frame).expect_err("out of range");
        assert_eq!(
            err,
            PoseEvalError::FrameOutOfRange {
                shot_id: doc.shot_id.clone(),
                frame,
                start_frame: doc.frame_interval.start_frame,
                end_frame: doc.frame_interval.end_frame,
            }
        );
    }
    let err = evaluate_sequence_pose(&shots, 360).expect_err("past sequence end");
    assert!(
        matches!(err, PoseEvalError::FrameOutOfRange { .. }),
        "{err}"
    );
    // Boundary frames themselves are in range.
    assert!(evaluate_shot_pose(&shots[0], 0).is_ok());
    assert!(evaluate_shot_pose(&shots[0], 119).is_ok());
    assert!(evaluate_shot_pose(&shots[1], 120).is_ok());
    assert!(evaluate_shot_pose(&shots[2], 359).is_ok());
}

#[test]
fn malformed_channels_are_rejected() {
    // Empty channel.
    let doc = single_channel_doc(AnimProperty::Location, Interpolation::Linear, vec![]);
    assert!(matches!(
        evaluate_shot_pose(&doc, 0),
        Err(PoseEvalError::EmptyChannel { .. })
    ));
    // Non-monotonic keyframes.
    let doc = single_channel_doc(
        AnimProperty::Location,
        Interpolation::Linear,
        vec![v3(20, [0.0; 3]), v3(10, [1.0; 3])],
    );
    assert!(matches!(
        evaluate_shot_pose(&doc, 15),
        Err(PoseEvalError::NonMonotonicKeyframe { .. })
    ));
    // Wrong value shape for a vec3 property.
    let doc = single_channel_doc(
        AnimProperty::Location,
        Interpolation::Linear,
        vec![sc(0, 1.0), sc(10, 2.0)],
    );
    assert!(matches!(
        evaluate_shot_pose(&doc, 5),
        Err(PoseEvalError::InvalidKeyframeValue { .. })
    ));
    // Channel targeting an undeclared node.
    let mut doc = single_channel_doc(
        AnimProperty::Location,
        Interpolation::Linear,
        vec![v3(0, [0.0; 3])],
    );
    doc.channels[0].node_id = "node:ghost".to_string();
    assert!(matches!(
        evaluate_shot_pose(&doc, 0),
        Err(PoseEvalError::UnknownNodeRef { .. })
    ));
    // Duplicate (node, property) channel.
    let mut doc = single_channel_doc(
        AnimProperty::Location,
        Interpolation::Linear,
        vec![v3(0, [0.0; 3])],
    );
    let dup = doc.channels[0].clone();
    doc.channels.push(dup);
    assert!(matches!(
        evaluate_shot_pose(&doc, 0),
        Err(PoseEvalError::DuplicateChannel { .. })
    ));
}

#[test]
fn static_transform_and_scalars_without_channels() {
    // A node with no channels evaluates to its declared static transform,
    // and a rotation channel overrides only the rotation component.
    let mut doc = single_channel_doc(
        AnimProperty::RotationEulerDeg,
        Interpolation::Linear,
        vec![v3(0, [0.0, 0.0, 0.0]), v3(10, [0.0, 90.0, 0.0])],
    );
    doc.nodes[0].transform.location = [1.0, 2.0, 3.0];
    doc.nodes[0].transform.scale = [2.0, 2.0, 2.0];
    let pose = evaluate_shot_pose(&doc, 5).unwrap();
    assert_eq!(pose.nodes[0].transform.location, [1.0, 2.0, 3.0]);
    assert_eq!(pose.nodes[0].transform.scale, [2.0, 2.0, 2.0]);
    assert_eq!(pose.nodes[0].transform.rotation_euler_deg, [0.0, 45.0, 0.0]);
    assert_eq!(pose.nodes[0].petal_opening_angle_deg, None);
    assert!(pose.scalars.is_empty());
}
