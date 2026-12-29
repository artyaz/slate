use slate_domain::CancellationToken;
use slate_media::{
    blender_to_yup_pos, export_terrain_glb, ground_snap_motion_clip, parse_avatar_motion_jsonl,
    resample_motion_clip, stitch_motion_clips, yup_to_blender_pos, yup_to_blender_quat_wxyz,
    RecordedLipSyncEngine, RecordedMotionEngine, TerrainSpec,
};
use slate_ports::{
    LipSyncEngine, LipSyncRequest, MotionEngine, MotionPromptBeat, MotionRequest, RigClass,
};

#[tokio::test]
async fn motion_resampler_stitcher_and_ground_snap() {
    let engine = RecordedMotionEngine;
    let c30 = engine
        .generate_motion(MotionRequest {
            actor_id: "milo".to_string(),
            rig_class: RigClass::Humanoid,
            rig_path: None,
            fps: 30,
            beats: vec![MotionPromptBeat {
                start_sec: 0.0,
                duration_sec: 1.0,
                prompt: "walk forward briskly".to_string(),
            }],
            seed: 7,
            cancellation: CancellationToken::new(),
        })
        .await
        .unwrap();
    assert_eq!(c30.fps, 30);
    assert_eq!(c30.joint_names.len(), 22);

    let c24 = resample_motion_clip(&c30, 24);
    assert_eq!(c24.fps, 24);
    assert!((c24.frame_count() as i32 - 24).abs() <= 2);

    let mut stitched = stitch_motion_clips(&[c24.clone(), c24], 4).unwrap();
    assert!(stitched.frame_count() > 40);
    let terrain = TerrainSpec::night_cliff_preset();
    ground_snap_motion_clip(&mut stitched, Some(&terrain), 1.4);
    assert!(stitched.root_translations[0][1].is_finite());
}

#[test]
fn lipsync_jsonl_parser_supports_real_speech_swift_coefficients() {
    let c0 = vec![0.0f32; 169];
    let mut c1 = vec![0.0f32; 169];
    // Populate jaw/skin/tongue slices (140 skin, 10 tongue, 15 jaw, 4 eye)
    c1[0] = 5.0; // skin
    c1[140] = 2.0; // tongue
    c1[150] = 8.0; // jaw
    let jsonl = format!(
        "{}\n{}\n",
        serde_json::json!({
            "timeSeconds": 0.0,
            "layout": { "skinCount": 140, "tongueCount": 10, "jawCount": 15, "eyeCount": 4 },
            "coefficients": c0
        }),
        serde_json::json!({
            "timeSeconds": 0.1,
            "layout": { "skinCount": 140, "tongueCount": 10, "jawCount": 15, "eyeCount": 4 },
            "coefficients": c1
        })
    );
    let track = parse_avatar_motion_jsonl("milo", &jsonl, 24).unwrap();
    assert_eq!(track.fps, 24);
    assert!(track.frames.len() >= 3);
    assert!(
        track
            .frames
            .last()
            .unwrap()
            .weights
            .get("jawOpen")
            .copied()
            .unwrap_or(0.0)
            > 0.2
    );
}

#[test]
fn lipsync_jsonl_parser_supports_nested_and_flat() {
    let jsonl = r#"
{"timestamp": 0.0, "blendshapes": {"jawOpen": 0.1, "mouthFunnel": 0.2}}
{"timestamp": 0.1, "blendshapes": {"jawOpen": 0.9, "mouthFunnel": 0.4}}
"#;
    let track = parse_avatar_motion_jsonl("milo", jsonl, 24).unwrap();
    assert_eq!(track.fps, 24);
    assert!(track.frames.len() >= 3);
    assert!(*track.frames.last().unwrap().weights.get("jawOpen").unwrap() > 0.8);
}

#[tokio::test]
async fn recorded_lipsync_reads_pcm16_wav() {
    let wav =
        slate_media::encode_sine_tone_wav(12, slate_domain::Fps::new(24).unwrap(), 16_000, 440);
    let path = std::env::temp_dir().join(format!("slate-lip-test-{}.wav", std::process::id()));
    std::fs::write(&path, wav).unwrap();
    let track = RecordedLipSyncEngine
        .extract_lip_sync(LipSyncRequest {
            speaker_id: "milo".to_string(),
            wav_path: path.display().to_string(),
            fps: 24,
            cancellation: CancellationToken::new(),
        })
        .await
        .unwrap();
    let _ = std::fs::remove_file(&path);
    assert!(!track.frames.is_empty());
    assert!(track
        .frames
        .iter()
        .any(|f| f.weights.get("jawOpen").copied().unwrap_or(0.0) > 0.1));
}

#[test]
fn coordinate_conversion_round_trips_and_terrain_glb_exports() {
    let p = [1.5, 2.25, -3.75];
    let bp = yup_to_blender_pos(p);
    assert_eq!(bp, [1.5, 3.75, 2.25]);
    assert_eq!(blender_to_yup_pos(bp), p);

    let q_id = yup_to_blender_quat_wxyz([0.0, 0.0, 0.0, 1.0]);
    assert!((q_id[0] - 1.0).abs() < 1e-6);

    let spec = TerrainSpec::night_cliff_preset();
    let glb = export_terrain_glb(&spec).unwrap();
    assert_eq!(&glb[0..4], b"glTF");
    assert_eq!(u32::from_le_bytes(glb[4..8].try_into().unwrap()), 2);
    let json_len = u32::from_le_bytes(glb[12..16].try_into().unwrap()) as usize;
    let parsed: serde_json::Value = serde_json::from_slice(&glb[20..20 + json_len]).unwrap();
    assert_eq!(parsed["meshes"][0]["name"], "SlateTerrain");
    assert!(parsed["accessors"][0]["count"].as_u64().unwrap() > 100);
}

#[test]
fn spatial_solver_snaps_seats_separates_actors_and_clamps_camera() {
    use slate_media::{
        build_idle_living_facial_sequence, furniture_aabbs_from_interior, solve_actor_placements,
        solve_safe_camera_cues, ActorSpatialRole, AssemblyBarCounter, AssemblyBodyMotion,
        AssemblyCameraCue, AssemblyInteriorSet, AssemblySeat, SpatialActorInput,
        SpatialSolveConfig,
    };

    let set = AssemblyInteriorSet {
        venue_type: "bar".to_string(),
        room_size: [10.0, 9.0, 3.5],
        wall_color_hex: "#281e24".to_string(),
        floor_color_hex: "#2c1e16".to_string(),
        wood_color_hex: "#45291a".to_string(),
        accent_color_hex: "#6e2632".to_string(),
        warm_light_hex: "#ffc078".to_string(),
        cool_light_hex: "#4bd6c7".to_string(),
        bar_counter: Some(AssemblyBarCounter {
            center_xy: [0.0, 0.62],
            length: 4.4,
            depth: 0.68,
            height: 1.04,
            yaw_deg: 0.0,
        }),
        bar_table: None,
        stools: vec![AssemblySeat {
            id: "s0".to_string(),
            position: [-0.55, 0.0, 0.0],
            seat_height: 0.72,
            radius: 0.22,
        }],
        has_backbar_shelves: true,
        has_dance_floor_lights: true,
        crowd_dancers: vec![],
        shelf_glow_hex: None,
        bottle_palette: vec![],
    };

    let actors = vec![
        SpatialActorInput {
            actor_id: "lead".to_string(),
            role: ActorSpatialRole::Seated { seat_index: 0 },
            hip_height_m: 0.75,
            eye_height_m: 1.48,
            desired_xy: [0.0, 0.0],
        },
        SpatialActorInput {
            actor_id: "dancer".to_string(),
            role: ActorSpatialRole::Standing,
            hip_height_m: 0.75,
            eye_height_m: 1.48,
            // Deliberately overlapping lead & inside bar counter
            desired_xy: [-0.5, 0.1],
        },
    ];
    let mut motions = vec![
        Some(AssemblyBodyMotion {
            joint_names: vec!["pelvis".to_string()],
            root_translations: vec![[0.0, 0.0, 0.9]],
            joint_quats_wxyz: vec![vec![[1.0, 0.0, 0.0, 0.0]]],
        }),
        Some(AssemblyBodyMotion {
            joint_names: vec!["pelvis".to_string()],
            root_translations: vec![[0.0, 0.0, 0.9]],
            joint_quats_wxyz: vec![vec![[1.0, 0.0, 0.0, 0.0]]],
        }),
    ];
    let xy = solve_actor_placements(
        &actors,
        &mut motions,
        Some(&set),
        SpatialSolveConfig::default(),
    );
    // Lead snapped to stool center and seat height + 0.14
    assert!((xy[0][0] - (-0.55)).abs() < 1e-4);
    assert!((motions[0].as_ref().unwrap().root_translations[0][2] - 0.86).abs() < 1e-4);
    // Dancer pushed at least 0.85m away from lead
    let d = ((xy[1][0] - xy[0][0]).powi(2) + (xy[1][1] - xy[0][1]).powi(2)).sqrt();
    assert!(d >= 0.84, "dancer too close: {d}");

    // Camera starts worm's-eye & too close inside table
    let mut cues = vec![AssemblyCameraCue {
        frame: 0,
        position: [0.0, 0.55, 0.3],
        target: [-0.55, 0.0, 2.5],
        lens_mm: 50.0,
        is_hard_cut: false,
    }];
    let aabbs = furniture_aabbs_from_interior(Some(&set));
    solve_safe_camera_cues(
        &mut cues,
        [-0.55, 0.0, 1.32],
        &[xy[1]],
        &aabbs,
        SpatialSolveConfig::default(),
    );
    assert!(cues[0].position[2] >= 1.17 && cues[0].position[2] <= 1.68);
    assert!(cues[0].target[2] >= 1.19 && cues[0].target[2] <= 1.39);

    let idle = build_idle_living_facial_sequence(24, 120, 7);
    assert_eq!(idle.len(), 120);
}

#[test]
fn motion_stabilizers_clamp_extreme_pelvis_and_spine_pitch() {
    use slate_media::{stabilize_seated_motion, stabilize_standing_dance_motion};
    use slate_ports::MotionClip;

    let half = (-52.0_f32).to_radians() * 0.5;
    let q_back = [half.sin(), 0.0, 0.0, half.cos()];
    let mut seated = MotionClip {
        actor_id: "lead".to_string(),
        fps: 24,
        joint_names: vec!["pelvis".to_string(), "neck".to_string(), "head".to_string()],
        root_translations: vec![[0.0, 0.86, 0.0]],
        joint_rotations_xyzw: vec![vec![q_back, q_back, q_back]],
    };
    stabilize_seated_motion(&mut seated);
    for (i, limit_deg) in [(0, 16.5_f32), (1, 10.5_f32), (2, 10.5_f32)] {
        let q = seated.joint_rotations_xyzw[0][i];
        let norm = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]).sqrt();
        assert!(
            (norm - 1.0).abs() < 1e-4,
            "quaternion not unit norm: {norm}"
        );
        let pitch_deg = (2.0 * q[0].asin()).to_degrees();
        assert!(
            pitch_deg >= -limit_deg && pitch_deg <= limit_deg,
            "joint {i} pitch {pitch_deg} outside [-{limit_deg}, {limit_deg}]"
        );
    }

    let mut dancer = MotionClip {
        actor_id: "dancer".to_string(),
        fps: 24,
        joint_names: vec!["pelvis".to_string(), "spine2".to_string()],
        root_translations: vec![[0.0, 0.67, 0.0]],
        joint_rotations_xyzw: vec![vec![q_back, q_back]],
    };
    stabilize_standing_dance_motion(&mut dancer);
    for (i, q) in dancer.joint_rotations_xyzw[0].iter().enumerate().take(2) {
        let pitch_deg = (2.0 * q[0].asin()).to_degrees();
        assert!(
            pitch_deg.abs() <= 14.5,
            "dancer joint {i} pitch {pitch_deg}"
        );
    }
}

#[test]
fn choreography_pose_layer_and_waypoint_path_drive_smpl_joints() {
    use slate_media::{
        apply_choreography_pose_layer, apply_waypoint_root_path, ActorWaypoint, ChoreographyAction,
        PoseOffsets,
    };
    use slate_ports::{MotionClip, SMPL_H_JOINT_NAMES};

    let jnames: Vec<String> = SMPL_H_JOINT_NAMES.iter().map(|s| s.to_string()).collect();
    let mut clip = MotionClip {
        actor_id: "runner".to_string(),
        fps: 24,
        joint_names: jnames.clone(),
        root_translations: vec![[0.0, 0.85, 0.0]; 25],
        joint_rotations_xyzw: vec![vec![[0.0, 0.0, 0.0, 1.0]; jnames.len()]; 25],
    };
    let waypoints = vec![
        ActorWaypoint {
            frame: 0,
            position: [0.0, 0.0, 0.0],
            facing_deg: 0.0,
            action: ChoreographyAction::default(),
            energy: 0.8,
            speed: 1.0,
            pose_offsets: PoseOffsets::default(),
            note: String::new(),
        },
        ActorWaypoint {
            frame: 24,
            position: [0.0, 0.0, 4.0],
            facing_deg: 0.0,
            action: ChoreographyAction::default(),
            energy: 0.9,
            speed: 1.0,
            pose_offsets: PoseOffsets {
                torso_lean_deg: 25.0,
                left_arm_raise: 0.8,
                right_elbow_bend: 0.9,
                crouch: 0.5,
                ..PoseOffsets::default()
            },
            note: String::new(),
        },
    ];
    apply_waypoint_root_path(&mut clip, &waypoints, 1.0);
    assert!((clip.root_translations[24][2] - 4.0).abs() < 1e-4);
    assert!(clip.root_translations[12][2] > 1.8 && clip.root_translations[12][2] < 2.2);

    apply_choreography_pose_layer(&mut clip, &waypoints);
    // Frame 0 stays neutral identity; frame 24 reflects crouch Y-drop and bent joints
    assert!((clip.root_translations[0][1] - 0.85).abs() < 1e-5);
    assert!(clip.root_translations[24][1] < 0.76);
    let spine2 = jnames.iter().position(|n| n == "spine2").unwrap();
    let l_sh = jnames.iter().position(|n| n == "left_shoulder").unwrap();
    let r_el = jnames.iter().position(|n| n == "right_elbow").unwrap();
    assert!(clip.joint_rotations_xyzw[0][spine2][3] > 0.999);
    assert!(clip.joint_rotations_xyzw[24][spine2][0].abs() > 0.05);
    assert!(clip.joint_rotations_xyzw[24][l_sh][0].abs() > 0.30);
    assert!(clip.joint_rotations_xyzw[24][r_el][0].abs() > 0.35);
}

#[test]
fn pose_layer_clamps_extreme_stacked_angles_and_manifest_supports_render_frames() {
    use slate_media::{
        apply_choreography_pose_layer, ActorWaypoint, AssemblyAtmosphere, AssemblyProp,
        BlenderAssemblyManifest, BlenderRenderTier, ChoreographyAction, PoseOffsets,
    };
    use slate_ports::{MotionClip, SMPL_H_JOINT_NAMES};
    use std::path::PathBuf;

    let jnames: Vec<String> = SMPL_H_JOINT_NAMES.iter().map(|s| s.to_string()).collect();
    // Pre-bend spine2 forward 20° and left_elbow -80° (simulating deep HY-Motion curl)
    let half_s = 20.0_f32.to_radians() * 0.5;
    let half_e = (-80.0_f32).to_radians() * 0.5;
    let mut base_row = vec![[0.0, 0.0, 0.0, 1.0]; jnames.len()];
    let spine2 = jnames.iter().position(|n| n == "spine2").unwrap();
    let l_el = jnames.iter().position(|n| n == "left_elbow").unwrap();
    base_row[spine2] = [half_s.sin(), 0.0, 0.0, half_s.cos()];
    base_row[l_el] = [half_e.sin(), 0.0, 0.0, half_e.cos()];

    let mut clip = MotionClip {
        actor_id: "runner".to_string(),
        fps: 24,
        joint_names: jnames,
        root_translations: vec![[0.0, 0.72, 0.0]],
        joint_rotations_xyzw: vec![base_row],
    };
    let wps = vec![ActorWaypoint {
        frame: 0,
        position: [0.0, 0.0, 0.0],
        facing_deg: 0.0,
        action: ChoreographyAction::default(),
        energy: 1.0,
        speed: 1.0,
        pose_offsets: PoseOffsets {
            torso_lean_deg: 45.0,
            left_elbow_bend: 1.5,
            ..PoseOffsets::default()
        },
        note: String::new(),
    }];
    apply_choreography_pose_layer(&mut clip, &wps);
    let spine_pitch = (2.0 * clip.joint_rotations_xyzw[0][spine2][0].asin()).to_degrees();
    let elbow_pitch = (2.0 * clip.joint_rotations_xyzw[0][l_el][0].asin()).to_degrees();
    assert!(
        spine_pitch <= 24.5,
        "spine2 over-folded to {spine_pitch} deg"
    );
    assert!(
        elbow_pitch >= -108.5,
        "left_elbow hyper-flexed to {elbow_pitch} deg"
    );

    let manifest = BlenderAssemblyManifest {
        shot_id: "s".to_string(),
        fps: 24,
        frame_start: 0,
        frame_end: 144,
        width_px: 640,
        height_px: 360,
        render_tier: BlenderRenderTier::FastWorkbench,
        render_frames: Some(vec![0, 36, 72, 143]),
        atmosphere: AssemblyAtmosphere::default(),
        terrain_glb: None,
        terrain_albedo_png: None,
        water_level: None,
        interior_set: None,
        focus_actor_id: None,
        props: vec![AssemblyProp {
            prop_id: "p0".to_string(),
            glb_path: PathBuf::from("p0.glb"),
            position: [0.0, 0.0, 0.0],
            rotation_euler_deg: [0.0, 0.0, 0.0],
            scale: [1.0, 1.0, 1.0],
            active_clip: None,
            keyframes: vec![],
        }],
        actors: vec![],
        prop_interactions: vec![],
        camera_cues: vec![],
    };
    let json = serde_json::to_string(&manifest).unwrap();
    let back: BlenderAssemblyManifest = serde_json::from_str(&json).unwrap();
    assert_eq!(back.render_frames, Some(vec![0, 36, 72, 143]));
    assert_eq!(back.props[0].active_clip, None);
}

#[test]
fn upright_pelvis_guard_and_elbow_swing_twist_prevent_inversion() {
    use slate_media::{
        apply_choreography_pose_layer, apply_upright_pelvis_guard, ActorWaypoint,
        ChoreographyAction, PoseOffsets,
    };
    use slate_ports::{MotionClip, SMPL_H_JOINT_NAMES};

    let jnames: Vec<String> = SMPL_H_JOINT_NAMES.iter().map(|s| s.to_string()).collect();
    let pelvis = jnames.iter().position(|n| n == "pelvis").unwrap();
    let l_el = jnames.iter().position(|n| n == "left_elbow").unwrap();
    let half_p = 68.0_f32.to_radians() * 0.5;
    let half_e = (-95.0_f32).to_radians() * 0.5;
    let mut row = vec![[0.0, 0.0, 0.0, 1.0]; jnames.len()];
    row[pelvis] = [half_p.sin(), 0.0, 0.0, half_p.cos()];
    row[l_el] = [half_e.sin(), 0.0, 0.0, half_e.cos()];

    let mut clip = MotionClip {
        actor_id: "runner".to_string(),
        fps: 24,
        joint_names: jnames,
        root_translations: vec![[0.0, 0.72, 0.0]],
        joint_rotations_xyzw: vec![row],
    };
    apply_upright_pelvis_guard(&mut clip, 28.0, 22.0);
    let p_deg = (2.0 * clip.joint_rotations_xyzw[0][pelvis][0].asin()).to_degrees();
    assert!(p_deg <= 28.5, "pelvis pitch not clamped: {p_deg}");

    // Stacking -50° onto -95° crosses -90° asin singularity — swing-twist MUST keep y=z=0 and clamp to -108°!
    let wps = vec![ActorWaypoint {
        frame: 0,
        position: [0.0, 0.0, 0.0],
        facing_deg: 0.0,
        action: ChoreographyAction::default(),
        energy: 1.0,
        speed: 1.0,
        pose_offsets: PoseOffsets {
            left_elbow_bend: 1.0,
            ..PoseOffsets::default()
        },
        note: String::new(),
    }];
    apply_choreography_pose_layer(&mut clip, &wps);
    let eq = clip.joint_rotations_xyzw[0][l_el];
    assert!(
        eq[1].abs() < 1e-4 && eq[2].abs() < 1e-4,
        "elbow flipped Y/Z: {eq:?}"
    );
    let el_deg = (2.0 * eq[0].atan2(eq[3])).to_degrees();
    assert!(
        (-108.5..=0.5).contains(&el_deg),
        "elbow angle out of range: {el_deg}"
    );
}

#[test]
fn double_cover_elbow_cumulative_yaw_beats_and_welded_terrain_uv() {
    use slate_media::{
        apply_choreography_pose_layer, export_terrain_glb, limit_joint_angular_velocity,
        split_choreography_to_motion_beats, ActorWaypoint, ChoreographyAction, PoseOffsets,
        TerrainSpec,
    };
    use slate_ports::{MotionClip, SMPL_H_JOINT_NAMES};

    let jnames: Vec<String> = SMPL_H_JOINT_NAMES.iter().map(|s| s.to_string()).collect();
    let l_el = jnames.iter().position(|n| n == "left_elbow").unwrap();
    let s1 = jnames.iter().position(|n| n == "spine1").unwrap();
    let s2 = jnames.iter().position(|n| n == "spine2").unwrap();
    let s3 = jnames.iter().position(|n| n == "spine3").unwrap();
    let neck = jnames.iter().position(|n| n == "neck").unwrap();
    let head = jnames.iter().position(|n| n == "head").unwrap();

    // Frame 0: -155° elbow with w > 0; Frame 1: exact same rotation in antipodal -q hemisphere (w < 0)
    let h = (-155.0_f32).to_radians() * 0.5;
    let q_pos = [h.sin(), 0.0, 0.0, h.cos()];
    let q_neg = [-q_pos[0], -q_pos[1], -q_pos[2], -q_pos[3]];
    let yaw_h = 30.0_f32.to_radians() * 0.5;
    let q_yaw = [0.0, yaw_h.sin(), 0.0, yaw_h.cos()];

    let mut r0 = vec![[0.0, 0.0, 0.0, 1.0]; jnames.len()];
    r0[l_el] = q_pos;
    for i in [s1, s2, s3, neck, head] {
        r0[i] = q_yaw;
    }
    let mut r1 = r0.clone();
    r1[l_el] = q_neg;

    let mut clip = MotionClip {
        actor_id: "runner".to_string(),
        fps: 24,
        joint_names: jnames,
        root_translations: vec![[0.0, 0.72, 0.0]; 2],
        joint_rotations_xyzw: vec![r0, r1],
    };
    let wps = vec![
        ActorWaypoint {
            frame: 0,
            position: [0.0, 0.0, 0.0],
            facing_deg: 0.0,
            action: ChoreographyAction::Run,
            energy: 1.0,
            speed: 3.0,
            pose_offsets: PoseOffsets {
                torso_twist_deg: 28.0,
                head_yaw_deg: 55.0,
                left_elbow_bend: 0.7,
                ..PoseOffsets::default()
            },
            note: "sprints hard".to_string(),
        },
        ActorWaypoint {
            frame: 48,
            position: [0.0, 0.0, 4.0],
            facing_deg: 0.0,
            action: ChoreographyAction::Gasp,
            energy: 1.0,
            speed: 0.2,
            pose_offsets: PoseOffsets::default(),
            note: "brakes and catches balance".to_string(),
        },
        ActorWaypoint {
            frame: 120,
            position: [0.0, 0.0, 4.0],
            facing_deg: 0.0,
            action: ChoreographyAction::Idle,
            energy: 0.8,
            speed: 0.0,
            pose_offsets: PoseOffsets::default(),
            note: "glance back nervously".to_string(),
        },
    ];
    apply_choreography_pose_layer(&mut clip, &wps);
    limit_joint_angular_velocity(&mut clip, 22.0);
    // Double-cover antipodal frames must match identically (both clamped to -108°, NOT 0°!)
    let a0 = (2.0
        * clip.joint_rotations_xyzw[0][l_el][0].atan2(clip.joint_rotations_xyzw[0][l_el][3]))
    .to_degrees();
    let a1 = (2.0
        * clip.joint_rotations_xyzw[1][l_el][0].atan2(clip.joint_rotations_xyzw[1][l_el][3]))
    .to_degrees();
    assert!(
        (a0 - a1).abs() < 1e-2,
        "double-cover elbow snapped: {a0} vs {a1}"
    );
    assert!((a0 - (-108.0)).abs() < 1.0, "expected -108°, got {a0}");

    // Cumulative spine yaw stays bounded well below ±210°
    let yaw_deg = |q: [f32; 4]| (2.0 * q[1].atan2(q[3])).to_degrees();
    let sp_yaw = yaw_deg(clip.joint_rotations_xyzw[0][s1])
        + yaw_deg(clip.joint_rotations_xyzw[0][s2])
        + yaw_deg(clip.joint_rotations_xyzw[0][s3]);
    let hd_yaw =
        yaw_deg(clip.joint_rotations_xyzw[0][neck]) + yaw_deg(clip.joint_rotations_xyzw[0][head]);
    assert!(sp_yaw.abs() <= 33.0, "spine yaw unbounded: {sp_yaw}");
    assert!(hd_yaw.abs() <= 69.0, "neck+head yaw unbounded: {hd_yaw}");

    // Multi-beat splitter creates >= 2 beats
    let beats = split_choreography_to_motion_beats(&wps, 24, 6.0, "fallback");
    assert!(
        beats.len() >= 2,
        "expected multi-beat split, got {}",
        beats.len()
    );

    // Welded terrain GLB emits TEXCOORD_0 and shared vertices
    let spec = TerrainSpec::night_cliff_preset();
    let glb = export_terrain_glb(&spec).unwrap();
    let json_len = u32::from_le_bytes(glb[12..16].try_into().unwrap()) as usize;
    let parsed: serde_json::Value = serde_json::from_slice(&glb[20..20 + json_len]).unwrap();
    let attrs = &parsed["meshes"][0]["primitives"][0]["attributes"];
    assert!(
        attrs.get("TEXCOORD_0").is_some(),
        "missing TEXCOORD_0 in terrain.glb"
    );
    let vcount = parsed["accessors"][0]["count"].as_u64().unwrap();
    let icount = parsed["accessors"][4]["count"].as_u64().unwrap();
    assert!(
        vcount < icount / 3,
        "terrain GLB is not welded: verts={vcount}, indices={icount}"
    );
}

#[test]
fn fk_foot_ground_snap_and_capsule_arm_clearance() {
    use slate_media::{apply_capsule_arm_clearance, ground_snap_fk_feet, RigRestPose, TerrainSpec};
    use slate_ports::{MotionClip, SMPL_H_JOINT_NAMES};

    let rig = RigRestPose {
        meter_scale: 0.4,
        head_scale: 1.0,
        joints: vec![
            ("pelvis".to_string(), None, [0.0, 0.68, 0.0]),
            (
                "left_hip".to_string(),
                Some("pelvis".to_string()),
                [0.09, 0.68, 0.0],
            ),
            (
                "right_hip".to_string(),
                Some("pelvis".to_string()),
                [-0.09, 0.68, 0.0],
            ),
            (
                "left_knee".to_string(),
                Some("left_hip".to_string()),
                [0.09, 0.39, 0.0],
            ),
            (
                "right_knee".to_string(),
                Some("right_hip".to_string()),
                [-0.09, 0.39, 0.0],
            ),
            (
                "left_ankle".to_string(),
                Some("left_knee".to_string()),
                [0.09, 0.11, 0.0],
            ),
            (
                "right_ankle".to_string(),
                Some("right_knee".to_string()),
                [-0.09, 0.11, 0.0],
            ),
            (
                "left_foot".to_string(),
                Some("left_ankle".to_string()),
                [0.09, 0.05, 0.06],
            ),
            (
                "right_foot".to_string(),
                Some("right_ankle".to_string()),
                [-0.09, 0.05, 0.06],
            ),
            (
                "spine1".to_string(),
                Some("pelvis".to_string()),
                [0.0, 0.78, 0.0],
            ),
            (
                "spine2".to_string(),
                Some("spine1".to_string()),
                [0.0, 0.90, 0.0],
            ),
            (
                "spine3".to_string(),
                Some("spine2".to_string()),
                [0.0, 1.02, 0.0],
            ),
            (
                "neck".to_string(),
                Some("spine3".to_string()),
                [0.0, 1.12, 0.0],
            ),
            (
                "head".to_string(),
                Some("neck".to_string()),
                [0.0, 1.38, 0.0],
            ),
            (
                "left_collar".to_string(),
                Some("spine3".to_string()),
                [0.06, 1.05, 0.0],
            ),
            (
                "left_shoulder".to_string(),
                Some("left_collar".to_string()),
                [0.17, 1.02, 0.0],
            ),
            (
                "left_elbow".to_string(),
                Some("left_shoulder".to_string()),
                [0.17, 0.81, 0.0],
            ),
            (
                "left_wrist".to_string(),
                Some("left_elbow".to_string()),
                [0.17, 0.62, 0.0],
            ),
        ],
    };

    let jnames: Vec<String> = SMPL_H_JOINT_NAMES.iter().map(|s| s.to_string()).collect();
    let l_hip = jnames.iter().position(|n| n == "left_hip").unwrap();
    let l_knee = jnames.iter().position(|n| n == "left_knee").unwrap();
    let l_sh = jnames.iter().position(|n| n == "left_shoulder").unwrap();

    let mut row = vec![[0.0, 0.0, 0.0, 1.0]; jnames.len()];
    // Bend both knees/hips so pelvis drops vertically — pelvis-only snap would hover!
    let hh = (-45.0_f32).to_radians() * 0.5;
    let hk = 70.0_f32.to_radians() * 0.5;
    row[l_hip] = [hh.sin(), 0.0, 0.0, hh.cos()];
    row[l_knee] = [hk.sin(), 0.0, 0.0, hk.cos()];
    // Swing left shoulder straight up into head sphere (adducted inward)
    let hs = (-155.0_f32).to_radians() * 0.5;
    row[l_sh] = [hs.sin(), 0.0, 0.0, hs.cos()];

    let mut clip = MotionClip {
        actor_id: "runner".to_string(),
        fps: 24,
        joint_names: jnames,
        root_translations: vec![[0.0, 1.15, -2.0]],
        joint_rotations_xyzw: vec![row],
    };
    let terrain = TerrainSpec::night_cliff_preset();
    ground_snap_fk_feet(&mut clip, Some(&terrain), &rig, 0.0);
    let ground_y = terrain.height_at(0.0, -2.0);
    // Should drop cleanly from floating 1.15 down toward ~ground_y + 0.68
    assert!(
        clip.root_translations[0][1] < ground_y + 0.78,
        "FK ground snap left actor floating: {}",
        clip.root_translations[0][1]
    );

    let sh_before = clip.joint_rotations_xyzw[0][l_sh];
    apply_capsule_arm_clearance(&mut clip, &rig);
    let sh_after = clip.joint_rotations_xyzw[0][l_sh];
    assert_ne!(
        sh_before, sh_after,
        "capsule arm clearance did not adjust colliding shoulder"
    );

    // Regression test (Cycle 5): a raised arm grazing the head/hair sphere must NEVER be
    // rotated INWARD across the skull midline! Its forearm X coordinate (left side +X) must increase.
    let mut row_up = vec![[0.0, 0.0, 0.0, 1.0]; clip.joint_names.len()];
    let rx = (-115.0_f32).to_radians() * 0.5;
    let rz = (-20.0_f32).to_radians() * 0.5;
    row_up[l_sh] = [
        rx.sin() * rz.cos(),
        -rx.sin() * rz.sin(),
        rx.cos() * rz.sin(),
        rx.cos() * rz.cos(),
    ];
    let mut up_clip = MotionClip {
        actor_id: "runner".to_string(),
        fps: 24,
        joint_names: clip.joint_names.clone(),
        root_translations: vec![[0.0, 0.68, 0.0]],
        joint_rotations_xyzw: vec![row_up],
    };
    let q_up_before = up_clip.joint_rotations_xyzw[0][l_sh];
    apply_capsule_arm_clearance(&mut up_clip, &rig);
    let q_up_after = up_clip.joint_rotations_xyzw[0][l_sh];
    // Transform downward rest arm vector (0, -1, 0) by both quats and verify X moves outward (+X for left)
    let rot_y_neg = |q: [f32; 4]| {
        let [qx, qy, qz, qw] = q;
        let v = [0.0_f32, -1.0, 0.0];
        let tx = 2.0 * (qy * v[2] - qz * v[1]);
        let ty = 2.0 * (qz * v[0] - qx * v[2]);
        let tz = 2.0 * (qx * v[1] - qy * v[0]);
        [
            v[0] + qw * tx + (qy * tz - qz * ty),
            v[1] + qw * ty + (qz * tx - qx * tz),
            v[2] + qw * tz + (qx * ty - qy * tx),
        ]
    };
    let d_before = rot_y_neg(q_up_before);
    let d_after = rot_y_neg(q_up_after);
    assert!(
        d_after[0] >= d_before[0] - 1e-3,
        "raised left arm rotated INWARD into head! before={d_before:?} after={d_after:?}"
    );
}

#[test]
fn beat_splitter_preserves_idle_glance_turn_and_late_notes_and_exports_scatter() {
    use slate_media::{
        export_terrain_glb, split_choreography_to_motion_beats, ActorWaypoint, ChoreographyAction,
        PoseOffsets, TerrainSpec,
    };

    let wps = vec![
        ActorWaypoint {
            frame: 0,
            position: [0.0, 0.0, 0.0],
            facing_deg: 0.0,
            action: ChoreographyAction::Run,
            energy: 0.9,
            speed: 3.0,
            pose_offsets: PoseOffsets::default(),
            note: "sprints hard toward the ledge".to_string(),
        },
        ActorWaypoint {
            frame: 42,
            position: [0.0, 0.0, 3.0],
            facing_deg: 0.0,
            action: ChoreographyAction::Walk,
            energy: 0.9,
            speed: 0.8,
            pose_offsets: PoseOffsets::default(),
            note: "brakes hard and skids".to_string(),
        },
        ActorWaypoint {
            frame: 72,
            position: [0.0, 0.0, 3.5],
            facing_deg: 0.0,
            action: ChoreographyAction::Idle,
            energy: 0.8,
            speed: 0.2,
            pose_offsets: PoseOffsets::default(),
            note: "balances precariously over drop".to_string(),
        },
        ActorWaypoint {
            frame: 96,
            position: [0.0, 0.0, 3.5],
            facing_deg: 0.0,
            action: ChoreographyAction::Idle,
            energy: 0.8,
            speed: 0.0,
            pose_offsets: PoseOffsets::default(),
            note: "wobbles arms frantically at the brink".to_string(),
        },
        ActorWaypoint {
            frame: 120,
            position: [0.0, 0.0, 3.5],
            facing_deg: 0.0,
            action: ChoreographyAction::Idle,
            energy: 0.7,
            speed: 0.0,
            pose_offsets: PoseOffsets {
                head_yaw_deg: -68.0,
                torso_twist_deg: -24.0,
                ..PoseOffsets::default()
            },
            note: "nervously glances back over shoulder".to_string(),
        },
    ];
    let beats = split_choreography_to_motion_beats(&wps, 24, 6.0, "fallback");
    assert!(
        beats.len() >= 4,
        "expected Idle glance-back turn to split into its own beat, got {}: {beats:#?}",
        beats.len()
    );
    assert!(
        beats[1].prompt.contains("brakes hard"),
        "expected deceleration skid prefix on beat 1, got: {}",
        beats[1].prompt
    );
    assert!(
        beats.iter().any(|b| b.prompt.contains("glances back")),
        "late-beat glance verb was truncated: {beats:#?}"
    );

    let spec = TerrainSpec::night_cliff_preset();
    let glb = export_terrain_glb(&spec).unwrap();
    let json_len = u32::from_le_bytes(glb[12..16].try_into().unwrap()) as usize;
    let parsed: serde_json::Value = serde_json::from_slice(&glb[20..20 + json_len]).unwrap();
    let meshes = parsed["meshes"].as_array().unwrap();
    assert!(
        meshes.len() >= 2 && meshes[1]["name"] == "SlateScatterRocks",
        "expected SlateScatterRocks mesh in terrain.glb, got {meshes:?}"
    );
    let r_verts = parsed["accessors"][5]["count"].as_u64().unwrap();
    let r_indices = parsed["accessors"][7]["count"].as_u64().unwrap();
    assert!(
        r_verts > 0 && r_verts.is_multiple_of(12),
        "expected 12-vert icosahedron rocks, got {r_verts}"
    );
    assert_eq!(
        r_indices / 3,
        (r_verts / 12) * 20,
        "expected 20 triangles per closed manifold icosahedron rock (verts={r_verts}, indices={r_indices})"
    );
}
