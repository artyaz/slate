//! Integration tests for Slate's native Rust Papercraft 3D engine (zero Blender).

use serde_json::Value;
use slate_domain::{CancellationToken, Fps, FrameRange, RequestKey, RunId};
use slate_media::papercraft::template::decode_png_rgba;
use slate_media::{
    analyze_orthographic_review, build_last_drop_shots_at_resolution, build_paint_brief,
    compile_shot_to_papercraft_scene, pack_bytes, paper_bytes, render_orthographic_review_png,
    render_scene_frame, render_spec_frame, template_bytes, ActorChoreography, ActorWaypoint,
    AssetAnimationBinding, BeatEasing, CameraBeat, ChoreographyAction, ChoreographyScript,
    FacialActingBeat, FacialPerformanceTrack, HandBinding, InteractionPhase,
    PapercraftAssetCatalog, PapercraftCharacterSpec, PapercraftRenderer, PapercraftScene,
    PapercraftSpec, PlacedAsset, PoseOffsets, PropInteraction, SceneCamera, SceneLight,
    SceneLightKind, ARKIT_CHANNELS, CHARACTER_FIELDS, PAPERCRAFT_RENDERER_VERSION,
};
use slate_ports::{CameraSpec, RenderRequest, Renderer, SceneObject, ValidatedScene};

fn word(bytes: &[u8], i: usize) -> usize {
    u32::from_le_bytes(bytes[i..i + 4].try_into().unwrap()) as usize
}

fn animated_character_spec_json() -> &'static str {
    r##"{
      "title": "Origami Lantern Fox",
      "style": "Folded colored craft paper",
      "design": {
        "kind": "human",
        "silhouette": "Compact rounded lantern head over tapered paper cloak",
        "pose": "Head tilted slightly forward with waving paw",
        "focal": "Warm lantern face and bright dark pupils",
        "headsTall": 3.5
      },
      "palette": {
        "CLOAK": {"color": "#D96B43", "paint": "Terracotta paper grain"},
        "HEAD": {"color": "#F7E6C4", "paint": "Warm cream cotton paper"},
        "EYE": {"color": "#262830", "paint": "Matte charcoal cutout"},
        "MOUTH": {"color": "#C44536", "paint": "Coral paper crescent"}
      },
      "parts": [
        {"name": "Root", "parent": null, "shape": "joint", "pivot": [0, 0, 0]},
        {
          "name": "Cloak",
          "parent": "Root",
          "shape": "loft",
          "size": [0.9, 1.4, 0.7],
          "pivot": [0, 0, 0],
          "uv_island": "CLOAK",
          "role": "torso",
          "paint": "Crisp pleated cloak folds",
          "profile": [
            [0.0, 1.0, 0.9, 0.0, 0.0],
            [0.5, 0.78, 0.72, 0.0, 0.02],
            [1.0, 0.45, 0.45, 0.0, 0.0]
          ]
        },
        {
          "name": "Head",
          "parent": "Cloak",
          "shape": "oval",
          "size": [0.72, 0.68, 0.64],
          "pivot": [0, 1.38, 0.04],
          "uv_island": "HEAD",
          "role": "head",
          "paint": "Soft cream paper with subtle cheek blush"
        },
        {
          "name": "Eye_L",
          "parent": "Head",
          "shape": "oval",
          "size": [0.12, 0.14, 0.05],
          "pivot": [-0.16, 0.36, 0.30],
          "anchor": 0.5,
          "uv_island": "EYE",
          "role": "eye",
          "paint": "Matte dark pupil"
        },
        {
          "name": "Mouth",
          "parent": "Head",
          "shape": "oval",
          "size": [0.22, 0.08, 0.04],
          "pivot": [0, 0.18, 0.31],
          "anchor": 0.5,
          "uv_island": "MOUTH",
          "role": "detail",
          "paint": "Expressive curved paper mouth"
        },
        {
          "name": "Arm_R",
          "parent": "Cloak",
          "shape": "capsule",
          "size": [0.18, 0.65, 0.18],
          "pivot": [0.42, 1.15, 0.02],
          "rotation": [0, 0, -25],
          "anchor": 1.0,
          "uv_island": "CLOAK",
          "role": "hand",
          "paint": "Tapered sleeve"
        }
      ],
      "clips": [
        {
          "name": "Wave_Smile",
          "duration": 1.0,
          "loop": true,
          "tracks": [
            {"part": "Arm_R", "path": "rotation", "keys": [[0, 0, 0, 0], [0.5, 0, 0, 45], [1.0, 0, 0, 0]]},
            {"part": "Mouth", "path": "flex", "keys": [[0, 0, 0, 0], [0.5, 0.85, 0, 0], [1.0, 0, 0, 0]]}
          ]
        }
      ]
    }"##
}

#[test]
fn papercraft_template_paper_glb_and_flex_morphs_round_trip() {
    let raw = animated_character_spec_json().as_bytes();
    let (uv_png, uv_map_bytes) = template_bytes(raw).expect("template renders");
    let paper_png = paper_bytes(raw).expect("paper proof renders");

    let decoded_uv = decode_png_rgba(&uv_png).expect("UV PNG decodes");
    assert_eq!((decoded_uv.width, decoded_uv.height), (1024, 1024));
    let decoded_paper = decode_png_rgba(&paper_png).expect("paper PNG decodes");
    assert_eq!((decoded_paper.width, decoded_paper.height), (1024, 1024));

    let glb = pack_bytes(raw, &uv_map_bytes, &paper_png).expect("GLB packs");
    assert_eq!(&glb[0..4], b"glTF");
    assert_eq!(word(&glb, 4), 2);
    assert_eq!(word(&glb, 8), glb.len());
    let json_end = 20 + word(&glb, 12);
    let doc: Value = serde_json::from_slice(&glb[20..json_end]).expect("GLB JSON parses");
    assert_eq!(doc["materials"][0]["doubleSided"], true);
    assert_eq!(doc["nodes"].as_array().unwrap().len(), 6);
    assert_eq!(doc["animations"][0]["name"], "Wave_Smile");
    // Mouth mesh has flex morph targets ("Lift", "Drop", "Close")
    let mouth_mesh = doc["meshes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["name"] == "Mouth")
        .expect("Mouth mesh exists");
    assert_eq!(
        mouth_mesh["extras"]["targetNames"],
        serde_json::json!(["Lift", "Drop", "Close"])
    );

    let spec: PapercraftSpec = serde_json::from_slice(raw).unwrap();
    let map = serde_json::from_slice(&uv_map_bytes).unwrap();
    let brief = build_paint_brief(&spec, &map, false);
    assert!(brief.contains("Terracotta paper grain"));
    assert!(brief.contains("(animated)"));
}

#[test]
fn papercraft_3d_renderer_produces_real_animated_frames_and_review_sheet() {
    let spec: PapercraftSpec = serde_json::from_str(animated_character_spec_json()).unwrap();
    let frame0 = render_spec_frame(&spec, None, Some("Wave_Smile"), 0.0, 180, 320, None)
        .expect("frame 0 renders");
    let frame_mid = render_spec_frame(&spec, None, Some("Wave_Smile"), 0.5, 180, 320, None)
        .expect("frame 0.5 renders");

    let img0 = decode_png_rgba(&frame0).unwrap();
    let img_mid = decode_png_rgba(&frame_mid).unwrap();
    assert_eq!((img0.width, img0.height), (180, 320));
    assert_eq!((img_mid.width, img_mid.height), (180, 320));
    assert_ne!(
        frame0, frame_mid,
        "animated clip must produce visibly different rendered frames"
    );

    // Orthographic 3-view review sheet + numeric analysis
    let review = analyze_orthographic_review(&spec, Some("Wave_Smile"), 0.5).unwrap();
    assert_eq!(review.views.len(), 3);
    assert!(review.cues.iter().any(|c| c.contains("heads tall")));

    let sheet_png =
        render_orthographic_review_png(&spec, None, Some("Wave_Smile"), 0.5, 120, 160).unwrap();
    let sheet = decode_png_rgba(&sheet_png).unwrap();
    assert_eq!((sheet.width, sheet.height), (360, 160));
}

#[test]
fn shot_document_compiles_to_papercraft_scene_and_renders_without_blender() {
    let shots = build_last_drop_shots_at_resolution(180, 320).unwrap();
    let catalog = PapercraftAssetCatalog::new();
    let scene = compile_shot_to_papercraft_scene(&shots[1], &catalog).expect("shot 2 compiles");
    assert_eq!(scene.scene_id, "shot:2");
    assert_eq!((scene.width_px, scene.height_px), (180, 320));

    let f_start = render_scene_frame(&scene, 120).expect("frame 120 renders");
    let f_contact = render_scene_frame(&scene, 228).expect("frame 228 renders");
    let img = decode_png_rgba(&f_start).unwrap();
    assert_eq!((img.width, img.height), (180, 320));
    assert_ne!(
        f_start, f_contact,
        "bead motion across shot 2 must change rendered Papercraft pixels"
    );
}

#[tokio::test]
async fn papercraft_renderer_implements_slate_renderer_port() {
    let spec: PapercraftSpec = serde_json::from_str(animated_character_spec_json()).unwrap();
    let renderer = PapercraftRenderer::new().with_asset("fox", spec, None);
    let manifest = renderer
        .render(RenderRequest {
            request_key: RequestKey::new("k-papercraft-port".to_string()).unwrap(),
            run_id: RunId::new("run-pc-1".to_string()).unwrap(),
            scene: ValidatedScene {
                scene_id: "shot:papercraft".to_string(),
                objects: vec![SceneObject {
                    object_id: "fox".to_string(),
                    asset_ref: None,
                    position: [0.0, -0.7, 0.0],
                    rotation_euler: [0.0, 0.0, 0.0],
                    scale: [1.0, 1.0, 1.0],
                }],
                lighting_anchor: "warm-studio".to_string(),
                prop_states: vec![],
            },
            assets: vec![],
            camera: CameraSpec {
                position: [0.0, 0.5, 4.0],
                look_at: [0.0, 0.2, 0.0],
                lens_mm: 35.0,
                aspect: "9:16".to_string(),
            },
            frame_range: FrameRange::new(0, 6).unwrap(),
            fps: Fps::new(24).unwrap(),
            width: 108,
            height: 192,
            timeout_secs: 30,
            cancellation: CancellationToken::new(),
        })
        .await
        .expect("PapercraftRenderer renders manifest");

    assert_eq!(manifest.renderer_version, PAPERCRAFT_RENDERER_VERSION);
    assert_eq!(manifest.frames.len(), 6);
    assert_eq!(manifest.frames[0].artifact_ref.media_type, "image/png");
    // Animated clip produces distinct frame hashes over time
    assert_ne!(
        manifest.frames[0].artifact_ref.hash,
        manifest.frames[5].artifact_ref.hash
    );

    // Multi-asset scene with environment + character
    let env_spec: PapercraftSpec = serde_json::from_str(
        r##"{
          "title": "Workshop Floor",
          "palette": {"FLOOR": {"color": "#8E7A66", "paint": "Kraft board"}},
          "parts": [
            {"name": "Floor", "parent": null, "shape": "box", "size": [6, 0.2, 6], "pivot": [0, -0.1, 0], "uv_island": "FLOOR"}
          ]
        }"##,
    )
    .unwrap();
    let fox_spec: PapercraftSpec = serde_json::from_str(animated_character_spec_json()).unwrap();
    let multi = PapercraftScene {
        scene_id: "multi-asset".to_string(),
        fps: 24,
        frame_start: 0,
        frame_end: 24,
        width_px: 108,
        height_px: 192,
        background_hex: "#E8E2D5".to_string(),
        camera: SceneCamera {
            position: [0.0, 1.4, 4.2],
            target: [0.0, 0.8, 0.0],
            lens_mm: 35.0,
            sensor_width_mm: 36.0,
            clip_start: 0.05,
            clip_end: 100.0,
        },
        lights: vec![SceneLight {
            light_id: "sun".to_string(),
            kind: SceneLightKind::Directional,
            position: [0.5, 0.9, 0.6],
            color_hex: "#FFF8EB".to_string(),
            intensity: 1.1,
        }],
        assets: vec![
            PlacedAsset {
                asset_id: "env:workshop".to_string(),
                role: "environment".to_string(),
                spec: env_spec,
                texture_png: None,
                position: [0.0, 0.0, 0.0],
                rotation_deg: [0.0, 0.0, 0.0],
                scale: [1.0, 1.0, 1.0],
                animation: None,
            },
            PlacedAsset {
                asset_id: "char:fox".to_string(),
                role: "character".to_string(),
                spec: fox_spec,
                texture_png: None,
                position: [0.0, 0.0, 0.0],
                rotation_deg: [0.0, 15.0, 0.0],
                scale: [1.0, 1.0, 1.0],
                animation: Some(AssetAnimationBinding {
                    clip: "Wave_Smile".to_string(),
                    start_frame: 0,
                    speed: 1.0,
                    loop_clip: true,
                }),
            },
        ],
        tracks: vec![],
        terrain: None,
    };
    let png = render_scene_frame(&multi, 12).expect("multi-asset scene renders");
    let decoded = decode_png_rgba(&png).unwrap();
    assert_eq!((decoded.width, decoded.height), (108, 192));
}

#[test]
fn character_studio_spec_matches_all_167_fields_examples_and_randomizer() {
    assert_eq!(CHARACTER_FIELDS.len(), 167);
    assert_eq!(ARKIT_CHANNELS.len(), 52);

    let default_char = PapercraftCharacterSpec::default()
        .normalize_strict()
        .unwrap();
    assert_eq!(default_char.settings.len(), 167);
    assert_eq!(default_char.name, "Milo");
    assert_eq!(default_char.get_str("text"), Some("SUN CLUB"));

    // Real exported files from Papercraft v2 normalize cleanly.
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../viewer/papercraft/examples");
    for file in [
        "Kai-study.json",
        "Kai-wink.json",
        "Milo-v4.json",
        "Milo.json",
        "Poppy.json",
    ] {
        let raw = std::fs::read_to_string(root.join(file)).expect("example json exists");
        let parsed: PapercraftCharacterSpec = serde_json::from_str(&raw).expect("parses");
        let normalized = parsed.normalize().expect("normalizes cleanly");
        assert_eq!(normalized.settings.len(), 167);
        assert!(normalized.physical_summary().contains("standing_height="));
    }

    // Patch application rejects unknown keys and out-of-range numbers.
    let mut bad_patch = serde_json::Map::new();
    bad_patch.insert("nonexistentSlider".into(), serde_json::json!(50));
    assert!(default_char.apply_patch(Some("Nova"), &bad_patch).is_err());

    let mut oob_patch = serde_json::Map::new();
    oob_patch.insert("height".into(), serde_json::json!(140));
    assert!(default_char.apply_patch(Some("Nova"), &oob_patch).is_err());

    let mut good_patch = serde_json::Map::new();
    good_patch.insert("hair".into(), serde_json::json!("#ae5031"));
    good_patch.insert("length".into(), serde_json::json!(78));
    good_patch.insert("frames".into(), serde_json::json!(42));
    good_patch.insert("text".into(), serde_json::json!("SLATE"));
    let patched = default_char.apply_patch(Some("Nova"), &good_patch).unwrap();
    assert_eq!(patched.name, "Nova");
    assert_eq!(patched.get_num("length"), Some(78.0));
    assert_eq!(patched.get_str("text"), Some("SLATE"));

    // Deterministic randomize & section shuffle.
    let r1 = PapercraftCharacterSpec::randomize(42.0);
    let r2 = PapercraftCharacterSpec::randomize(42.0);
    let r3 = PapercraftCharacterSpec::randomize(99.0);
    assert_eq!(r1, r2);
    assert_ne!(r1.settings, r3.settings);
    let hair_shuffled = default_char.shuffle_section(Some("Hair"), 47.0).unwrap();
    assert_eq!(
        hair_shuffled.get_str("shirt"),
        default_char.get_str("shirt")
    );
}

#[test]
fn facial_acting_track_validates_52_arkit_channels_conflicts_and_interpolates() {
    let mut b0 = std::collections::BTreeMap::new();
    b0.insert("mouthSmileLeft".to_string(), 0.2);
    b0.insert("eyeBlinkLeft".to_string(), 0.0);
    let mut b1 = std::collections::BTreeMap::new();
    b1.insert("jawOpen".to_string(), 0.4);
    b1.insert("mouthSmileLeft".to_string(), 1.0);
    b1.insert("eyeBlinkLeft".to_string(), 1.0);
    b1.insert("browOuterUpRight".to_string(), 0.9);

    let track = FacialPerformanceTrack {
        character_id: "char:kai".to_string(),
        shot_id: "shot-01".to_string(),
        fps: 24,
        duration_frames: 48,
        acting_arc: "Warm curiosity turning into a playful wink".to_string(),
        beats: vec![
            FacialActingBeat {
                frame: 0,
                label: "settle".to_string(),
                emotion: "curious".to_string(),
                expression: b0,
                head_stretch: 0.0,
                gaze_note: "looks straight ahead".to_string(),
                easing: BeatEasing::EaseInOut,
                speech_cue: None,
            },
            FacialActingBeat {
                frame: 24,
                label: "crooked_wink".to_string(),
                emotion: "playful".to_string(),
                expression: b1,
                head_stretch: 0.04,
                gaze_note: "winks left eye at camera".to_string(),
                easing: BeatEasing::EaseInOut,
                speech_cue: Some("Hey!".to_string()),
            },
        ],
    };
    track.validate().expect("valid facial acting track");
    let (mid_expr, mid_stretch) = track.evaluate_at_frame(12.0);
    assert!((mid_expr["mouthSmileLeft"] - 0.6).abs() < 0.01);
    assert!((mid_stretch - 0.02).abs() < 0.005);

    // Reject physical contradiction (mouthClose + tongueOut maxed together).
    let mut bad = track.clone();
    bad.beats[1].expression.insert("mouthClose".into(), 0.95);
    bad.beats[1].expression.insert("tongueOut".into(), 0.9);
    assert!(bad.validate().is_err());

    // Reject unknown ARKit channel.
    let mut bad_ch = track.clone();
    bad_ch.beats[0].expression.insert("earWiggle".into(), 0.5);
    assert!(bad_ch.validate().is_err());
}

#[test]
fn choreography_script_validates_pickups_and_rejects_dual_hand_conflict() {
    let script = ChoreographyScript {
        shot_id: "shot-02".to_string(),
        fps: 24,
        frame_start: 0,
        frame_end: 96,
        staging_summary: "Kai walks to table, picks up brass lantern, lifts it to inspect"
            .to_string(),
        actors: vec![ActorChoreography {
            stops: vec![],
            actor_id: "char:kai".to_string(),
            role_note: "lead explorer".to_string(),
            waypoints: vec![
                ActorWaypoint {
                    frame: 0,
                    position: [-1.2, 0.0, 0.0],
                    facing_deg: 65.0,
                    action: ChoreographyAction::Walk,
                    energy: 0.6,
                    speed: 1.0,
                    pose_offsets: PoseOffsets::default(),
                    note: "approaches table".to_string(),
                },
                ActorWaypoint {
                    frame: 36,
                    position: [0.0, 0.0, 0.2],
                    facing_deg: 10.0,
                    action: ChoreographyAction::Curious,
                    energy: 0.5,
                    speed: 0.9,
                    pose_offsets: PoseOffsets {
                        right_arm_raise: 0.65,
                        right_elbow_bend: 0.55,
                        right_hand_grip: 0.85,
                        ..PoseOffsets::default()
                    },
                    note: "reaches and grasps lantern".to_string(),
                },
                ActorWaypoint {
                    frame: 96,
                    position: [0.4, 0.0, 0.4],
                    facing_deg: -15.0,
                    action: ChoreographyAction::Idle,
                    energy: 0.45,
                    speed: 1.0,
                    pose_offsets: PoseOffsets {
                        right_arm_raise: 0.85,
                        right_elbow_bend: 0.7,
                        right_hand_grip: 0.85,
                        ..PoseOffsets::default()
                    },
                    note: "holds lantern up".to_string(),
                },
            ],
        }],
        prop_interactions: vec![
            PropInteraction {
                interaction_id: "int-1".to_string(),
                actor_id: "char:kai".to_string(),
                prop_id: "prop:lantern".to_string(),
                hand: HandBinding::RightHand,
                phase: InteractionPhase::Grasp,
                start_frame: 36,
                end_frame: 48,
                attach_offset: [0.0, -0.18, 0.08],
                attach_rotation_deg: [0.0, 0.0, 0.0],
                world_target_position: None,
                world_target_rotation_deg: None,
                note: "fingers close around lantern handle".to_string(),
            },
            PropInteraction {
                interaction_id: "int-2".to_string(),
                actor_id: "char:kai".to_string(),
                prop_id: "prop:lantern".to_string(),
                hand: HandBinding::RightHand,
                phase: InteractionPhase::Carry,
                start_frame: 48,
                end_frame: 96,
                attach_offset: [0.0, -0.18, 0.08],
                attach_rotation_deg: [0.0, 0.0, 0.0],
                world_target_position: None,
                world_target_rotation_deg: None,
                note: "carries lantern forward".to_string(),
            },
        ],
        prop_tracks: vec![],
        camera_cues: vec![CameraBeat {
            support: None,
            subject_ids: vec![],
            intensity: None,
            frame: 0,
            position: [0.2, 1.8, 5.2],
            target: [0.0, 1.3, 0.0],
            lens_mm: 35.0,
            shot_size: "medium_wide".to_string(),
            note: "establishing shot".to_string(),
        }],
    };
    script.validate().expect("valid choreography script");

    // Overlapping second prop in the same right hand must be rejected.
    let mut conflict = script.clone();
    conflict.prop_interactions.push(PropInteraction {
        interaction_id: "int-bad".to_string(),
        actor_id: "char:kai".to_string(),
        prop_id: "prop:teapot".to_string(),
        hand: HandBinding::RightHand,
        phase: InteractionPhase::Carry,
        start_frame: 50,
        end_frame: 80,
        attach_offset: [0.0, 0.0, 0.0],
        attach_rotation_deg: [0.0, 0.0, 0.0],
        world_target_position: None,
        world_target_rotation_deg: None,
        note: "impossible simultaneous right-hand hold".to_string(),
    });
    assert!(conflict.validate().is_err());
}

#[test]
fn staging_rejects_degenerate_cameras_and_ambiguous_transform_tracks() {
    let mut script: ChoreographyScript = serde_json::from_value(serde_json::json!({
        "shot_id":"sample","frame_start":0,"frame_end":48,
        "actors":[{"actor_id":"lead","waypoints":[{"frame":0,"position":[0,0,0]}]}],
        "prop_tracks":[{"prop_id":"box","keyframes":[{"frame":0,"position":[0,0,0]}]}],
        "camera_cues":[{"frame":0,"position":[0,2,10],"target":[0,2,0]},
                       {"frame":1,"position":[3,2,8],"target":[0,2,0]}]
    }))
    .unwrap();
    script.validate().unwrap();
    script.camera_cues[1].frame = 0;
    assert!(script.validate().is_err());
    script.camera_cues[1].frame = 1;
    script.camera_cues[1].target = script.camera_cues[1].position;
    assert!(script.validate().is_err());
    script.camera_cues.clear();
    script.prop_tracks[0].keyframes[0].scale[2] = 0.0;
    assert!(script.validate().is_err());
}

#[test]
fn directed_stops_and_camera_support_survive_round_trip_and_reject_bad_timing() {
    let raw = serde_json::json!({
        "shot_id":"s","fps":24,"frame_start":0,"frame_end":56,
        "actors":[{"actor_id":"runner","waypoints":[{"frame":0,"position":[0,0,0]}],
          "stops":[{"plant_frame":20,"skid_end_frame":26,"catch_frame":31,
            "settle_frame":46,"intensity":0.96,"lead_foot":"left"}]}],
        "camera_cues":[{"frame":0,"position":[0,3,5],"target":[0,2,0],
          "subject_ids":["runner"],"support":"running","intensity":0.5}]
    });
    let mut shot: ChoreographyScript = serde_json::from_value(raw.clone()).unwrap();
    shot.validate().unwrap();
    let saved = serde_json::to_value(&shot).unwrap();
    assert_eq!(saved["camera_cues"][0]["support"], "running");
    assert_eq!(saved["camera_cues"][0]["subject_ids"][0], "runner");
    assert_eq!(saved["actors"][0]["stops"][0]["lead_foot"], "left");
    shot.actors[0].stops[0].catch_frame = 25;
    assert!(shot.validate().is_err());
    shot.actors[0].stops[0].catch_frame = 31;
    shot.camera_cues[0].intensity = Some(1.1);
    assert!(shot.validate().is_err());
    shot.camera_cues[0].intensity = None;
    shot.camera_cues[0].subject_ids.push("missing".into());
    assert!(shot.validate().is_err());
    let mut bad = raw.clone();
    bad["actors"][0]["stops"][0]["lead_foot"] = serde_json::json!("either");
    assert!(serde_json::from_value::<ChoreographyScript>(bad).is_err());
}
