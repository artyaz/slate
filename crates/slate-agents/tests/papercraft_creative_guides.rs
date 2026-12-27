//! Focused offline tests for Slate's reusable embedded creative generation
//! guides, cross-agent prompt coupling, targeted repair feedback, and
//! `skills/choreography/**` package/doc consistency.

use serde_json::{json, Value};
use slate_agents::{
    load_package_file, AssetGenerationRequest, AssetKind, AvailableAssetSummary,
    CharacterDesignRequest, ChoreographyActorSummary, ChoreographyPropSummary, ChoreographyRequest,
    FacialActingRequest, PapercraftStudio, RecordedLlm, RecordedTurn, SceneCompositionRequest,
    TerrainDesignRequest, VersionedSkillRegistry, CHARACTER_DESIGN_GUIDE, CHOREOGRAPHY_GUIDE,
    FACIAL_ACTING_GUIDE, PAPERCRAFT_CONSTRUCTION_GUIDE, TERRAIN_DESIGN_GUIDE,
};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

#[test]
fn embedded_guides_avoid_canned_cliff_bias_9_16_assumptions_and_unsupported_fields() {
    // Choreography guide: no canned cliff recipes, accurate scale, asymmetric acting,
    // anticipation, aspect/fps matching, holds + adjacent-frame cuts, varied shot_size, no extra fields.
    assert!(
        !CHOREOGRAPHY_GUIDE.contains("peering down a cliff edge"),
        "CHOREOGRAPHY_GUIDE must not hardcode canned cliff-edge poses"
    );
    assert!(
        !CHOREOGRAPHY_GUIDE.contains("looking back while running"),
        "CHOREOGRAPHY_GUIDE must not hardcode canned look-back-while-running recipes"
    );
    assert!(
        CHOREOGRAPHY_GUIDE.contains("physical_summary")
            && CHOREOGRAPHY_GUIDE.contains("3.45-4.45u")
            && CHOREOGRAPHY_GUIDE.contains("2.85-3.50u"),
        "CHOREOGRAPHY_GUIDE must derive scale from physical_summary with accurate fallback landmarks"
    );
    assert!(
        CHOREOGRAPHY_GUIDE.contains("NEVER assume 9:16")
            && CHOREOGRAPHY_GUIDE.contains("16:9 widescreen"),
        "CHOREOGRAPHY_GUIDE must be aspect-aware rather than assuming 9:16"
    );
    assert!(
        CHOREOGRAPHY_GUIDE.contains("anticipation")
            && CHOREOGRAPHY_GUIDE.contains("asymmetric")
            && CHOREOGRAPHY_GUIDE.contains("adjacent-frame cues")
            && CHOREOGRAPHY_GUIDE.contains("F - 1")
            && CHOREOGRAPHY_GUIDE.contains("medium_wide")
            && CHOREOGRAPHY_GUIDE.contains("close_up")
            && CHOREOGRAPHY_GUIDE.contains("over_shoulder")
            && CHOREOGRAPHY_GUIDE.contains("no unsupported keys"),
        "CHOREOGRAPHY_GUIDE must cover anticipation, asymmetry, adjacent-frame cuts, shot_size tokens, and strict schema"
    );

    // Terrain guide: cliff_edge optional (brief-driven only), lighting/contrast coupling, strict schema.
    assert!(
        TERRAIN_DESIGN_GUIDE.contains("cliff_edge` ONLY when the brief calls for a drop-off")
            && TERRAIN_DESIGN_GUIDE.contains("star_density")
            && TERRAIN_DESIGN_GUIDE.contains("rim_color_hex")
            && TERRAIN_DESIGN_GUIDE.contains("STRICT SCHEMA"),
        "TERRAIN_DESIGN_GUIDE must treat cliff_edge as optional and enforce lighting/schema discipline"
    );

    // Character guide: contrast, pitfalls, neutral ARKit baseline, no unsupported keys.
    assert!(
        CHARACTER_DESIGN_GUIDE.contains("length >= 43")
            && CHARACTER_DESIGN_GUIDE.contains("zip > 0")
            && CHARACTER_DESIGN_GUIDE.contains("NEVER invent unsupported keys")
            && CHARACTER_DESIGN_GUIDE.contains("hairBase")
            && CHARACTER_DESIGN_GUIDE.contains("value contrast"),
        "CHARACTER_DESIGN_GUIDE must cover pitfalls, value contrast, and forbid unsupported keys"
    );

    // Facial acting guide: reject stock masks, fps scaling, conjugate gaze, solver caps, strict schema.
    assert!(
        FACIAL_ACTING_GUIDE.contains("stock")
            && FACIAL_ACTING_GUIDE.contains("Conjugate gaze")
            && FACIAL_ACTING_GUIDE.contains("Duchenne")
            && FACIAL_ACTING_GUIDE.contains("mouthPucker + mouthFunnel <= 1.15")
            && FACIAL_ACTING_GUIDE.contains("STRICT SCHEMA"),
        "FACIAL_ACTING_GUIDE must reject stock masks and document conjugate gaze, solver caps, and strict schema"
    );

    // Papercraft construction guide: contrast, anticipation/follow-through, no unsupported fields.
    assert!(
        PAPERCRAFT_CONSTRUCTION_GUIDE.contains("anticipation")
            && PAPERCRAFT_CONSTRUCTION_GUIDE.contains("value and hue contrast")
            && PAPERCRAFT_CONSTRUCTION_GUIDE.contains("NEVER invent unsupported fields"),
        "PAPERCRAFT_CONSTRUCTION_GUIDE must guide contrast, motion rhythm, and strict schema"
    );
}

#[test]
fn choreography_skill_files_and_examples_match_engine_scale_cuts_and_contract() {
    let choreo_dir = repo_root().join("skills/choreography");
    let skill_md = std::fs::read_to_string(choreo_dir.join("SKILL.md")).expect("SKILL.md");
    let ref_md = std::fs::read_to_string(choreo_dir.join("references/blocking-and-props.md"))
        .expect("blocking-and-props.md");
    let skill_json_path = choreo_dir.join("skill.json");
    let skill_json_raw = std::fs::read_to_string(&skill_json_path).expect("skill.json");

    for (name, text) in [
        ("SKILL.md", &skill_md),
        ("blocking-and-props.md", &ref_md),
        ("skill.json", &skill_json_raw),
    ] {
        assert!(
            !text.contains("Cliff-edge stop") && !text.contains("peering down a cliff edge"),
            "{name} must not hardcode canned cliff-edge poses"
        );
        assert!(
            text.contains("adjacent-frame") && text.contains("anticipation"),
            "{name} must document adjacent-frame cuts and anticipation"
        );
    }

    assert!(
        ref_md.contains("| `\"Run\"` | `0.68s` |")
            && ref_md.contains("3.45–4.45u")
            && ref_md.contains("2.85–3.50u"),
        "blocking-and-props.md must document all 10 actions including Run and accurate character heights"
    );

    // Contract 1 validation via skill loader + full builtin registry
    let pkg =
        load_package_file(&skill_json_path).expect("choreography skill.json valid Contract 1");
    assert_eq!(pkg.pinned_ref.skill_id, "slate.choreographer");
    let registry = VersionedSkillRegistry::from_builtin_dir(&repo_root().join("skills"))
        .expect("all builtin skills load cleanly");
    assert!(registry
        .builtin_skill_ids()
        .iter()
        .any(|id| id == "slate.choreographer"));

    // Validate every example's embedded choreographyJson structurally
    let parsed: Value = serde_json::from_str(&skill_json_raw).expect("valid JSON");
    let examples = parsed["examples"].as_array().expect("examples array");
    assert!(examples.len() >= 2);

    let allowed_actions: BTreeSet<&str> = [
        "Idle", "Wave", "Walk", "Run", "Dance", "Jump", "Curious", "Story", "Gasp", "Wink",
    ]
    .into_iter()
    .collect();
    let allowed_pose_keys: BTreeSet<&str> = [
        "torso_lean_deg",
        "torso_twist_deg",
        "head_yaw_deg",
        "head_pitch_deg",
        "head_tilt_deg",
        "left_arm_raise",
        "right_arm_raise",
        "left_arm_reach",
        "right_arm_reach",
        "left_elbow_bend",
        "right_elbow_bend",
        "left_hand_grip",
        "right_hand_grip",
        "crouch",
    ]
    .into_iter()
    .collect();
    let allowed_cam_keys: BTreeSet<&str> = [
        "frame",
        "position",
        "target",
        "lens_mm",
        "shot_size",
        "note",
    ]
    .into_iter()
    .collect();
    let allowed_shot_sizes: BTreeSet<&str> = [
        "extreme_wide",
        "wide",
        "medium_wide",
        "full",
        "medium_full",
        "medium",
        "medium_close",
        "close_up",
        "extreme_close_up",
        "two_shot",
        "over_shoulder",
        "insert",
        "high_angle",
        "low_angle",
    ]
    .into_iter()
    .collect();

    for ex in examples {
        let key = ex["key"].as_str().unwrap_or("?");
        let choreo_str = ex["output"]["choreographyJson"]
            .as_str()
            .expect("choreographyJson string");
        let script: Value = serde_json::from_str(choreo_str)
            .unwrap_or_else(|e| panic!("example {key} invalid choreographyJson: {e}"));

        let frame_start = script["frame_start"].as_i64().unwrap();
        let frame_end = script["frame_end"].as_i64().unwrap();
        assert!(frame_end > frame_start, "{key}: frame_end > frame_start");

        for actor in script["actors"].as_array().unwrap() {
            let mut prev_f = i64::MIN;
            for wp in actor["waypoints"].as_array().unwrap() {
                let f = wp["frame"].as_i64().unwrap();
                assert!(
                    f > prev_f && f >= frame_start && f <= frame_end,
                    "{key}: waypoint frames strictly ascending in bounds"
                );
                prev_f = f;
                assert!(
                    wp["position"][1].as_f64().unwrap() >= -0.05,
                    "{key}: floor contact y >= -0.05"
                );
                let action = wp["action"].as_str().unwrap();
                assert!(
                    allowed_actions.contains(action),
                    "{key}: valid action {action}"
                );
                for po_key in wp["pose_offsets"].as_object().unwrap().keys() {
                    assert!(
                        allowed_pose_keys.contains(po_key.as_str()),
                        "{key}: unsupported pose_offsets key {po_key}"
                    );
                }
            }
        }

        let cues = script["camera_cues"].as_array().unwrap();
        assert!(cues.len() >= 4, "{key}: expected holds and cuts");
        let mut prev_f = i64::MIN;
        let mut has_hold = false;
        let mut has_adjacent_cut = false;
        let mut shot_sizes = BTreeSet::new();
        for pair in cues.windows(2) {
            let a = &pair[0];
            let b = &pair[1];
            let fa = a["frame"].as_i64().unwrap();
            let fb = b["frame"].as_i64().unwrap();
            assert!(fb > fa, "{key}: camera cue frames strictly ascending");
            if a["position"] == b["position"]
                && a["target"] == b["target"]
                && a["lens_mm"] == b["lens_mm"]
            {
                has_hold = true;
            }
            if fb == fa + 1 && a["position"] != b["position"] {
                has_adjacent_cut = true;
            }
        }
        for cue in cues {
            let f = cue["frame"].as_i64().unwrap();
            assert!(f > prev_f && f >= frame_start && f <= frame_end);
            prev_f = f;
            for ck in cue.as_object().unwrap().keys() {
                assert!(
                    allowed_cam_keys.contains(ck.as_str()),
                    "{key}: unsupported camera_cues key {ck}"
                );
            }
            let lens = cue["lens_mm"].as_f64().unwrap();
            assert!((12.0..=200.0).contains(&lens));
            let target_y = cue["target"][1].as_f64().unwrap();
            assert!(
                target_y >= 1.8,
                "{key}: camera target.y ({target_y}) must match real Papercraft human scale"
            );
            let ss = cue["shot_size"].as_str().unwrap();
            assert!(
                allowed_shot_sizes.contains(ss),
                "{key}: shot_size {ss:?} should be a clear cinematography token"
            );
            shot_sizes.insert(ss.to_string());
        }
        assert!(has_hold, "{key}: example should demonstrate a locked hold");
        assert!(
            has_adjacent_cut,
            "{key}: example should demonstrate an adjacent-frame hard cut"
        );
        assert!(
            shot_sizes.len() >= 2,
            "{key}: example should vary shot_size across beats"
        );
    }
}

#[tokio::test]
async fn scene_director_matches_requested_aspect_ratio_and_emits_targeted_repair_feedback() {
    let bad_plan = json!({
        "background_hex": "#1B2230",
        "camera_position": [0.0, 2.2, 6.8],
        "camera_target": [0.0, 1.8, 0.0],
        "camera_lens_mm": 35.0,
        "lights": [],
        "placements": [],
        "tracks": []
    })
    .to_string();
    let good_plan = json!({
        "background_hex": "#1B2230",
        "camera_position": [0.4, 2.3, 6.4],
        "camera_target": [0.0, 1.7, 0.0],
        "camera_lens_mm": 38.0,
        "lights": [{
            "light_id": "key",
            "kind": "directional",
            "position": [-4.0, 7.0, 5.0],
            "color_hex": "#FFF2DC",
            "intensity": 1.4
        }],
        "placements": [{
            "asset_id": "prop:clock",
            "role": "prop",
            "position": [0.0, 0.0, 0.0],
            "rotation_deg": [0.0, -18.0, 0.0],
            "scale": [1.0, 1.0, 1.0],
            "active_clip": "Tick_Chime",
            "clip_start_frame": 0,
            "clip_speed": 1.0,
            "loop_clip": true
        }],
        "tracks": []
    })
    .to_string();

    let scene_llm = Arc::new(RecordedLlm::new(
        "scene-capture",
        vec![
            RecordedTurn::TextWithUsage {
                text: bad_plan,
                input_tokens: 100,
                output_tokens: 40,
            },
            RecordedTurn::TextWithUsage {
                text: good_plan,
                input_tokens: 140,
                output_tokens: 90,
            },
        ],
    ));

    let studio = PapercraftStudio::with_shared_llm(scene_llm.clone());
    let req = SceneCompositionRequest {
        scene_id: "shot:atelier-wide".to_string(),
        prompt: "Stage the brass clock off-center in a warm studio workshop.".to_string(),
        fps: 30,
        frame_start: 0,
        frame_end: 90,
        width_px: 1280,
        height_px: 720,
        available_assets: vec![AvailableAssetSummary {
            asset_id: "prop:clock".to_string(),
            kind: AssetKind::Prop,
            title: "Brass Clock".to_string(),
            available_clips: vec!["Tick_Chime".to_string()],
            approximate_bounds: "0.8w x 1.2h".to_string(),
        }],
        max_repair_attempts: 1,
    };

    let res = studio
        .compose_scene(&req, |plan| {
            if plan.placements.is_empty() {
                return Err("unknown asset_id: scene must place at least one asset".to_string());
            }
            Ok(())
        })
        .await
        .expect("scene director recovers on repair");
    assert_eq!(res.attempts, 2);

    let payloads = scene_llm.request_payloads();
    assert_eq!(payloads.len(), 2);
    assert!(
        payloads[0].contains("16:9 widescreen landscape")
            && payloads[0].contains("3.00s")
            && !payloads[0].contains("coherent 9:16 vertical 3D scene"),
        "Scene Director prompt must match 16:9 widescreen and 30fps duration instead of hardcoding 9:16"
    );
    assert!(
        payloads[1].contains("Actionable fix guidance:")
            && payloads[1].contains("Preserve the full creative brief")
            && payloads[1].contains("Remove every unsupported or misspelled"),
        "Scene Director repair turn must include targeted actionable feedback"
    );
}

#[tokio::test]
async fn choreography_facial_character_and_terrain_prompts_couple_context_and_repair_cleanly() {
    // 1. Choreography with dual-hold repair
    let bad_choreo = json!({
        "shot_id": "shot-atelier",
        "fps": 30,
        "frame_start": 0,
        "frame_end": 90,
        "staging_summary": "Bad dual hold",
        "actors": [{
            "actor_id": "char:nina",
            "role_note": "lead",
            "waypoints": [{"frame": 0, "position": [0.0, 0.0, 0.0], "facing_deg": 0.0, "action": "Idle", "energy": 0.5, "speed": 1.0, "pose_offsets": {}, "note": "start"}]
        }],
        "prop_interactions": [],
        "prop_tracks": [],
        "camera_cues": []
    })
    .to_string();
    let good_choreo = json!({
        "shot_id": "shot-atelier",
        "fps": 30,
        "frame_start": 0,
        "frame_end": 90,
        "staging_summary": "Nina crosses diagonally and inspects notebook with motivated hold and cut",
        "actors": [{
            "actor_id": "char:nina",
            "role_note": "lead",
            "waypoints": [
                {"frame": 0, "position": [-0.9, 0.0, -0.4], "facing_deg": 55.0, "action": "Walk", "energy": 0.58, "speed": 1.0, "pose_offsets": {"head_yaw_deg": 10.0}, "note": "diagonal approach"},
                {"frame": 42, "position": [0.2, 0.0, 0.2], "facing_deg": 25.0, "action": "Curious", "energy": 0.45, "speed": 0.9, "pose_offsets": {"torso_lean_deg": 8.0, "torso_twist_deg": -8.0, "right_arm_raise": 0.72, "right_elbow_bend": 0.88, "left_arm_raise": 0.16, "left_elbow_bend": 0.35}, "note": "asymmetric inspection"}
            ]
        }],
        "prop_interactions": [],
        "prop_tracks": [],
        "camera_cues": [
            {"frame": 0, "position": [-0.2, 2.3, 7.0], "target": [0.0, 2.0, 0.0], "lens_mm": 35.0, "shot_size": "medium_wide", "note": "16:9 establish"},
            {"frame": 41, "position": [-0.2, 2.3, 7.0], "target": [0.0, 2.0, 0.0], "lens_mm": 35.0, "shot_size": "medium_wide", "note": "hold"},
            {"frame": 42, "position": [0.1, 3.05, 3.1], "target": [0.2, 2.9, 0.2], "lens_mm": 65.0, "shot_size": "medium_close", "note": "adjacent-frame cut"}
        ]
    })
    .to_string();

    let choreo_llm = Arc::new(RecordedLlm::new(
        "choreo-capture",
        vec![
            RecordedTurn::Text(bad_choreo),
            RecordedTurn::Text(good_choreo),
        ],
    ));
    let studio = PapercraftStudio::with_shared_llm(choreo_llm.clone());
    let choreo_req = ChoreographyRequest {
        shot_id: "shot-atelier".to_string(),
        fps: 30,
        frame_start: 0,
        frame_end: 90,
        action_brief: "Nina crosses the sunlit studio to inspect a sketchpad.".to_string(),
        actors: vec![ChoreographyActorSummary {
            actor_id: "char:nina".to_string(),
            name: "Nina".to_string(),
            physical_summary:
                "standing_height=3.92u, hip_y=1.33u, shoulder_y=2.09u, arm_reach=0.84u".to_string(),
            starting_position: [-0.9, 0.0, -0.4],
        }],
        props: vec![ChoreographyPropSummary {
            prop_id: "prop:sketchpad".to_string(),
            title: "Sketchpad".to_string(),
            starting_position: [0.65, 0.92, 0.15],
            grasp_hint: "spine edge".to_string(),
        }],
        environment_notes: "Bright studio floor at y=0, drafting table at [0.65, 0.0, 0.15]"
            .to_string(),
        camera_style: "16:9 widescreen editorial cuts".to_string(),
        max_repair_attempts: 1,
    };
    let _ = studio
        .direct_choreography(&choreo_req, |raw| {
            if raw.contains("Bad dual hold") {
                return Err(
                    "prop_interactions[1] actor cannot hold both props with overlapping hand"
                        .to_string(),
                );
            }
            Ok(raw.to_string())
        })
        .await
        .expect("choreography repairs cleanly");
    let choreo_payloads = choreo_llm.request_payloads();
    assert!(
        choreo_payloads[0].contains("3.00s")
            && choreo_payloads[0].contains("16:9 widescreen editorial cuts")
            && choreo_payloads[0].contains("adjacent-frame cues (F-1, F)"),
        "Choreography prompt must couple fps duration, aspect camera_style, and adjacent-frame cuts"
    );
    assert!(
        choreo_payloads[1].contains("insert a `release` phase before grasping another prop"),
        "Choreography repair feedback must give hand dual-hold diagnostic hint"
    );

    // 2. Terrain with empty blocking_path_hint + hex repair
    let bad_terrain = r#"{"format":"slate-terrain-v1","id":"meadow"}"#.to_string();
    let good_terrain = json!({
        "format": "slate-terrain-v1",
        "id": "sunlit-meadow",
        "title": "Sunlit Hillside Meadow",
        "seed": 7,
        "size_x": 36.0,
        "size_z": 36.0,
        "resolution_x": 64,
        "resolution_z": 64,
        "base_height": 0.0,
        "noise_layers": [],
        "terrace_steps": 0,
        "features": [],
        "biome": {
            "flat_color": "#5f8c55", "path_color": "#b89b72", "slope_color": "#7b8a62",
            "cliff_color": "#6d6962", "low_color": "#456b44", "high_color": "#89a36f",
            "slope_threshold": 0.45, "low_elevation": -2.0, "high_elevation": 3.0
        },
        "scatter": {
            "rock_count": 12, "tuft_count": 40, "min_scale": 0.2, "max_scale": 0.9,
            "avoid_path": true, "max_slope": 0.6, "rock_color": "#7b7870", "tuft_color": "#4f7a46"
        },
        "atmosphere": {
            "sky_top_hex": "#4a8bd1", "sky_horizon_hex": "#cde2f5", "fog_hex": "#d8e6f2",
            "fog_density": 0.008, "moon_direction": [0.4, 0.72, 0.55], "moon_color_hex": "#fff4d6",
            "moon_intensity": 1.6, "rim_color_hex": "#ffe4b5", "star_density": 0.0
        }
    })
    .to_string();

    let terrain_llm = Arc::new(RecordedLlm::new(
        "terrain-capture",
        vec![
            RecordedTurn::Text(bad_terrain),
            RecordedTurn::Text(good_terrain),
        ],
    ));
    let terrain_studio = PapercraftStudio::with_shared_llm(terrain_llm.clone());
    let mut terrain_req = TerrainDesignRequest::new(
        "scene-meadow",
        "Gentle sunlit meadow with winding dirt trail and distant mossy boulders",
    );
    terrain_req.lighting_mood =
        "Crisp golden morning sunlight with clear pale blue sky".to_string();
    let _ = terrain_studio
        .design_terrain(&terrain_req, |raw| {
            if !raw.contains("sunlit-meadow") {
                return Err("invalid hex color for biome.flat_color: \"green\"".to_string());
            }
            Ok(raw.to_string())
        })
        .await
        .expect("terrain repairs cleanly");
    let terrain_payloads = terrain_llm.request_payloads();
    assert!(
        !terrain_payloads[0].contains("central path around x=0")
            && terrain_payloads[0]
                .contains("include cliff_edge ONLY if the brief calls for a drop-off"),
        "Terrain prompt must not default to central x=0 runway or force cliff_edge"
    );
    assert!(
        terrain_payloads[1].contains("7-character `#RRGGBB` hex string"),
        "Terrain repair feedback must give specific hex-color diagnostic guidance"
    );

    // 3. Character + Facial + Asset Designer prompt checks
    let char_llm = Arc::new(RecordedLlm::new(
        "char-capture",
        vec![
            RecordedTurn::Text(
                json!({"name": "Eli", "settings_patch": {"hairBase": "tapered_crop"}}).to_string(),
            ),
            RecordedTurn::Text(
                json!({
                    "name": "Eli",
                    "silhouette_summary": "Compact courier in saffron hoodie",
                    "personality_notes": "Alert and nimble",
                    "palette_rationale": "Saffron top separates cleanly from dusk indigo backdrop",
                    "settings_patch": {"shirt": "#ffb937", "hood": 70, "length": 24}
                })
                .to_string(),
            ),
        ],
    ));
    let char_studio = PapercraftStudio::with_shared_llm(char_llm.clone());
    let char_req =
        CharacterDesignRequest::new("Nimble dusk bicycle courier in bright saffron hoodie");
    let _ = char_studio
        .design_character(&char_req, |plan| {
            if plan.settings_patch.contains_key("hairBase") {
                return Err("unknown character setting key: hairBase".to_string());
            }
            serde_json::to_string(plan).map_err(|e| e.to_string())
        })
        .await
        .expect("character repairs unsupported hairBase key");
    let char_payloads = char_llm.request_payloads();
    assert!(
        char_payloads[1].contains("167 valid studio parameters")
            && char_payloads[1].contains("Remove every unsupported or misspelled"),
        "Character repair feedback must direct removal of unsupported keys"
    );

    let facial_llm = Arc::new(RecordedLlm::new(
        "facial-capture",
        vec![
            RecordedTurn::Text(
                json!({
                    "character_id": "char:eli",
                    "shot_id": "shot-02",
                    "fps": 30,
                    "duration_frames": 60,
                    "acting_arc": "bad",
                    "beats": [{"frame": 0, "label": "bad", "emotion": "x", "expression": {"mouthClose": 0.9, "tongueOut": 0.8}, "head_stretch": 0.0, "gaze_note": "", "easing": "snap", "speech_cue": null}]
                })
                .to_string(),
            ),
            RecordedTurn::Text(
                json!({
                    "character_id": "char:eli",
                    "shot_id": "shot-02",
                    "fps": 30,
                    "duration_frames": 60,
                    "acting_arc": "Wary sideways glance opening into warm relief",
                    "beats": [
                        {"frame": 0, "label": "wary_glance", "emotion": "cautious", "expression": {"eyeLookOutLeft": 0.45, "eyeLookInRight": 0.45, "browDownLeft": 0.3}, "head_stretch": -0.01, "gaze_note": "eyes dart left", "easing": "snap", "speech_cue": null},
                        {"frame": 60, "label": "relief", "emotion": "warmth", "expression": {"mouthSmileLeft": 0.65, "mouthSmileRight": 0.52, "cheekSquintLeft": 0.45, "cheekSquintRight": 0.38}, "head_stretch": 0.02, "gaze_note": "soft focus ahead", "easing": "hold", "speech_cue": null}
                    ]
                })
                .to_string(),
            ),
        ],
    ));
    let facial_studio = PapercraftStudio::with_shared_llm(facial_llm.clone());
    let facial_req = FacialActingRequest {
        character_id: "char:eli".to_string(),
        character_summary: "Eli, nimble courier".to_string(),
        shot_id: "shot-02".to_string(),
        fps: 30,
        duration_frames: 60,
        performance_brief: "Wary glance turning into quiet relief as friend arrives".to_string(),
        dialogue_lines: vec![],
        max_repair_attempts: 1,
    };
    let _ = facial_studio
        .direct_facial_acting(&facial_req, |raw| {
            if raw.contains("tongueOut") {
                return Err("conflicting mouthClose (0.90) with tongueOut (0.80)".to_string());
            }
            Ok(raw.to_string())
        })
        .await
        .expect("facial acting repairs cleanly");
    let facial_payloads = facial_llm.request_payloads();
    assert!(
        facial_payloads[0].contains("2.00s") && facial_payloads[0].contains("30 fps"),
        "Facial acting prompt must include computed duration in seconds and fps"
    );
    assert!(
        facial_payloads[1].contains("mutually exclusive ARKit channels"),
        "Facial acting repair feedback must explain mutual exclusion rule"
    );

    // 4. Designer Sub-Agent must not hardcode 9:16 vertical framing
    let designer_llm = Arc::new(RecordedLlm::new(
        "designer-capture",
        vec![RecordedTurn::Text(
            json!({
                "chosen_direction": "Asymmetric lantern perched on tripod hook",
                "contrasting_alternatives": ["Low wide lantern", "Tall cantilevered hook lantern"],
                "proportions": "Tall curved arm 1.6x body height",
                "support_and_pivots": "Tripod base at y=0, bail hinge at hook",
                "focal_point": "Glowing amber prism",
                "strongest_motion_beat": "Anticipation sway then warm tilt",
                "greatest_visual_risk": "Hook colliding with roof cap",
                "palette_plan": ["GLOW #FFD27D", "IRON #2A303C"]
            })
            .to_string(),
        )],
    ));
    let designer_studio = PapercraftStudio::with_shared_llm(designer_llm.clone());
    let asset_req =
        AssetGenerationRequest::new(AssetKind::Prop, "Cantilevered paper field lantern");
    let _ = designer_studio
        .run_design_subagent(&asset_req)
        .await
        .expect("designer subagent succeeds");
    let designer_payloads = designer_llm.request_payloads();
    assert!(
        !designer_payloads[0].contains("9:16"),
        "Designer subagent instruction/prompt must not hardcode 9:16"
    );
}

#[tokio::test]
async fn camera_operator_repairs_bad_anchor_without_touching_blocking() {
    let plan = |anchor| {
        json!({"setups":[{"start":0,"actor_id":"actor","support":"locked","anchor_frame":anchor,
          "shot_size":"insert","lens_mm":19,"intensity":0,"offset":[0.8,0.25,0],
          "aim":[0,0.4,-1.5],"note":"Let the wheel rush past."}]})
        .to_string()
    };
    let model = Arc::new(RecordedLlm::new(
        "operator-test",
        [30, 19]
            .into_iter()
            .map(|anchor| RecordedTurn::TextWithUsage {
                text: plan(anchor),
                input_tokens: 51,
                output_tokens: 80,
            })
            .collect(),
    ));
    let studio = PapercraftStudio::with_shared_llm(model);
    let request = json!({"duration_frames":30,"actors":[{"actor_id":"actor"}]});
    let (camera, used, attempts, input, output) = studio.direct_camera(&request).await.unwrap();
    assert_eq!(used, "operator-test");
    assert_eq!((attempts, input, output), (2, 102, 160));
    assert_eq!(
        serde_json::to_value(camera).unwrap()["setups"][0]["anchor_frame"],
        19
    );
}
