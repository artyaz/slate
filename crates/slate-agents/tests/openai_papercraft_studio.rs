//! Offline integration tests for `OpenAiCompatibleLlm` (over a real local
//! loopback HTTP mock server) and the multi-agent `PapercraftStudio`
//! (Designer -> Builder + Rust Repair -> Independent Critic -> Revision ->
//! Scene Director). Zero external network calls or real API keys.

use adk_core::{Content, Llm, LlmRequest, Part};
use futures::StreamExt;
use serde_json::{json, Value};
use slate_agents::{
    AssetGenerationRequest, AssetKind, AvailableAssetSummary, CharacterDesignRequest,
    ChoreographyActorSummary, ChoreographyPropSummary, ChoreographyRequest, FacialActingRequest,
    OpenAiCompatibleConfig, OpenAiCompatibleLlm, PapercraftStudio, RecordedLlm, RecordedTurn,
    SceneCompositionRequest, TokenPricing,
};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

struct MockHttpReply {
    status: &'static str,
    body: String,
}

async fn spawn_mock_openai_server(
    replies: Vec<MockHttpReply>,
) -> (String, Arc<Mutex<Vec<(String, Value)>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let queue = Arc::new(Mutex::new(VecDeque::from(replies)));
    let captured = Arc::new(Mutex::new(Vec::new()));
    let captured_clone = captured.clone();

    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let mut buf = Vec::new();
            let mut tmp = [0u8; 4096];
            let mut header_end = None;
            let mut content_len = 0usize;
            while let Ok(n) = socket.read(&mut tmp).await {
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&tmp[..n]);
                if header_end.is_none() {
                    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        header_end = Some(pos + 4);
                        let headers = String::from_utf8_lossy(&buf[..pos]);
                        for line in headers.lines() {
                            if let Some((k, v)) = line.split_once(':') {
                                if k.eq_ignore_ascii_case("content-length") {
                                    content_len = v.trim().parse().unwrap_or(0);
                                }
                            }
                        }
                    }
                }
                if let Some(end) = header_end {
                    if buf.len() >= end + content_len {
                        break;
                    }
                }
            }
            let raw_headers = header_end
                .map(|e| String::from_utf8_lossy(&buf[..e]).to_string())
                .unwrap_or_default();
            let body_json: Value = header_end
                .and_then(|e| serde_json::from_slice(&buf[e..e + content_len]).ok())
                .unwrap_or(Value::Null);
            captured_clone
                .lock()
                .unwrap()
                .push((raw_headers, body_json));

            let reply = queue.lock().unwrap().pop_front().unwrap_or(MockHttpReply {
                status: "200 OK",
                body: json!({
                    "choices": [{"message": {"role": "assistant", "content": "{}"}, "finish_reason": "stop"}],
                    "usage": {"prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15}
                })
                .to_string(),
            });
            let resp = format!(
                "HTTP/1.1 {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                reply.status,
                reply.body.len(),
                reply.body
            );
            let _ = socket.write_all(resp.as_bytes()).await;
            let _ = socket.shutdown().await;
        }
    });

    (format!("http://{addr}/v1"), captured)
}

#[tokio::test]
async fn openai_compatible_llm_sends_auth_parses_usage_and_tool_calls() {
    let (endpoint, captured) = spawn_mock_openai_server(vec![
        MockHttpReply {
            status: "200 OK",
            body: json!({
                "choices": [{
                    "message": {
                        "role": "assistant",
                        "content": "{\"hello\":\"papercraft\"}",
                        "tool_calls": [{
                            "id": "call_1",
                            "type": "function",
                            "function": {
                                "name": "delegate_papercraft_designer",
                                "arguments": "{\"kind\":\"prop\",\"prompt\":\"lantern\"}"
                            }
                        }]
                    },
                    "finish_reason": "tool_calls"
                }],
                "usage": {"prompt_tokens": 120, "completion_tokens": 45, "total_tokens": 165}
            })
            .to_string(),
        },
        MockHttpReply {
            status: "429 Too Many Requests",
            body: r#"{"error":{"message":"rate limit exceeded"}}"#.to_string(),
        },
    ])
    .await;

    let secret = "sk-test-never-leak-998877";
    let cfg = OpenAiCompatibleConfig::new(&endpoint, "gpt-4.1-mini")
        .with_api_key(secret)
        .with_pricing(TokenPricing {
            input_minor_per_1m_tokens: 40,
            output_minor_per_1m_tokens: 160,
        });
    assert!(
        !format!("{cfg:?}").contains(secret),
        "API key must be redacted from Debug"
    );

    let llm = OpenAiCompatibleLlm::new(cfg).expect("valid config");
    assert_eq!(llm.name(), "gpt-4.1-mini");

    let req = LlmRequest::new(
        "gpt-4.1-mini",
        vec![Content::new("user").with_text("Build a lantern prop.")],
    );
    let mut stream = llm
        .generate_content(req, false)
        .await
        .expect("call succeeds");
    let response = stream.next().await.unwrap().unwrap();
    let usage = response.usage_metadata.expect("usage present");
    assert_eq!(usage.prompt_token_count, 120);
    assert_eq!(usage.candidates_token_count, 45);

    let parts = response.content.unwrap().parts;
    assert!(matches!(&parts[0], Part::Text { text } if text.contains("papercraft")));
    assert!(
        matches!(&parts[1], Part::FunctionCall { name, id, .. } if name == "delegate_papercraft_designer" && id.as_deref() == Some("call_1"))
    );

    {
        let reqs = captured.lock().unwrap();
        assert_eq!(reqs.len(), 1);
        assert!(reqs[0]
            .0
            .contains(&format!("authorization: Bearer {secret}")));
        assert_eq!(reqs[0].1["model"], "gpt-4.1-mini");
    }

    // Second call triggers 429 rate-limit classification.
    let err = llm
        .generate_content(
            LlmRequest::new(
                "gpt-4.1-mini",
                vec![Content::new("user").with_text("again")],
            ),
            false,
        )
        .await
        .err()
        .expect("429 should error");
    assert!(err.to_string().contains("429") || err.code.contains("rate"));
    assert!(!err.to_string().contains(secret));
}

#[test]
fn openai_config_rejects_plaintext_non_loopback_endpoint() {
    let cfg = OpenAiCompatibleConfig::new("http://evil.example.com/v1", "gpt-4o");
    assert!(OpenAiCompatibleLlm::new(cfg).is_err());

    let local = OpenAiCompatibleConfig::new("http://127.0.0.1:11434/v1", "qwen2.5-coder");
    assert!(OpenAiCompatibleLlm::new(local).is_ok());
}

#[tokio::test]
async fn papercraft_studio_runs_designer_builder_repair_critic_revision_and_scene_director() {
    let designer_reply = json!({
        "chosen_direction": "Compact brass-paper teapot leaning forward over a wide base",
        "contrasting_alternatives": ["Tall narrow cylinder", "Squat tilted pear body"],
        "proportions": "Body width 1.2x height, spout projects +X, curved handle counterbalances -X",
        "support_and_pivots": "Base rests at y=0, hinged lid pivots at back rim",
        "focal_point": "Steaming spout and hinged brass lid",
        "strongest_motion_beat": "Lid chatters open 22 degrees as body rocks forward",
        "greatest_visual_risk": "Spout merging with handle in side profile",
        "palette_plan": ["TEAPOT_BODY #C96A42", "LID #E5B95C"]
    })
    .to_string();

    let bad_draft = r#"{"parts":[]}"#.to_string();
    let valid_draft = r##"{
      "title": "Whistling Teapot",
      "style": "Folded craft paper",
      "palette": {"BODY": {"color": "#C96A42", "paint": "Warm terracotta paper"}},
      "parts": [
        {"name": "Teapot_Body", "parent": null, "shape": "oval", "size": [1.0, 0.8, 1.0], "pivot": [0, 0, 0], "uv_island": "BODY", "role": "torso", "paint": "Terracotta paper"}
      ],
      "clips": []
    }"##
    .to_string();
    let revised_draft = r##"{
      "title": "Whistling Teapot",
      "style": "Folded craft paper",
      "palette": {
        "BODY": {"color": "#C96A42", "paint": "Warm terracotta paper"},
        "LID": {"color": "#E5B95C", "paint": "Warm brass paper"}
      },
      "parts": [
        {"name": "Teapot_Body", "parent": null, "shape": "oval", "size": [1.0, 0.8, 1.0], "pivot": [0, 0, 0], "uv_island": "BODY", "role": "torso", "paint": "Terracotta paper"},
        {"name": "Lid", "parent": "Teapot_Body", "shape": "cylinder", "size": [0.32, 0.12, 0.28], "pivot": [0, 0.78, 0], "uv_island": "LID", "role": "detail", "paint": "Brass lid"}
      ],
      "clips": [
        {"name": "Whistle_Rock", "duration": 1.0, "loop": true, "tracks": [
          {"part": "Lid", "path": "rotation", "keys": [[0, 0, 0, 0], [0.5, -22, 0, 0], [1.0, 0, 0, 0]]}
        ]}
      ]
    }"##
    .to_string();

    let critic_reply = json!({
        "observed_action": "Static oval body with no lid",
        "observed_focal_point": "Body center",
        "passed": false,
        "findings": [{
            "severity": "blocking",
            "issue": "Missing hinged lid and whistling animation clip",
            "suggested_fix": "Add a Lid child cylinder and a Whistle_Rock rotation clip",
            "verification_test": "Confirm Lid appears above Teapot_Body and rotates -22 deg at t=0.5s"
        }]
    })
    .to_string();

    let scene_reply = json!({
        "background_hex": "#F2ECE1",
        "camera_position": [0.0, 1.2, 3.8],
        "camera_target": [0.0, 0.5, 0.0],
        "camera_lens_mm": 35.0,
        "lights": [{
            "light_id": "key",
            "kind": "directional",
            "position": [0.6, 0.85, 0.7],
            "color_hex": "#FFF9F0",
            "intensity": 1.2
        }],
        "placements": [{
            "asset_id": "prop:teapot",
            "role": "prop",
            "position": [0.0, 0.0, 0.0],
            "rotation_deg": [0.0, 18.0, 0.0],
            "scale": [1.0, 1.0, 1.0],
            "active_clip": "Whistle_Rock",
            "clip_start_frame": 0,
            "clip_speed": 1.0,
            "loop_clip": true
        }],
        "tracks": []
    })
    .to_string();

    let designer_llm = Arc::new(RecordedLlm::new(
        "designer-model",
        vec![RecordedTurn::TextWithUsage {
            text: designer_reply,
            input_tokens: 100,
            output_tokens: 80,
        }],
    ));
    let builder_llm = Arc::new(RecordedLlm::new(
        "builder-model",
        vec![
            RecordedTurn::TextWithUsage {
                text: bad_draft,
                input_tokens: 200,
                output_tokens: 20,
            },
            RecordedTurn::TextWithUsage {
                text: valid_draft,
                input_tokens: 250,
                output_tokens: 140,
            },
            RecordedTurn::TextWithUsage {
                text: revised_draft,
                input_tokens: 300,
                output_tokens: 210,
            },
        ],
    ));
    let critic_llm = Arc::new(RecordedLlm::new(
        "critic-model",
        vec![RecordedTurn::TextWithUsage {
            text: critic_reply,
            input_tokens: 180,
            output_tokens: 95,
        }],
    ));
    let scene_llm = Arc::new(RecordedLlm::new(
        "scene-model",
        vec![RecordedTurn::TextWithUsage {
            text: scene_reply,
            input_tokens: 150,
            output_tokens: 110,
        }],
    ));

    let studio = PapercraftStudio::with_shared_llm(builder_llm.clone())
        .with_designer_llm(designer_llm)
        .with_critic_llm(critic_llm)
        .with_scene_llm(scene_llm);

    let req = AssetGenerationRequest::new(AssetKind::Prop, "A whistling folded-paper teapot");
    let result = studio
        .generate_asset(&req, |raw_json| {
            let v: Value = serde_json::from_str(raw_json).map_err(|e| e.to_string())?;
            let parts = v["parts"]
                .as_array()
                .ok_or_else(|| "missing parts array".to_string())?;
            if parts.is_empty() {
                return Err("The spec must contain at least one part".to_string());
            }
            Ok(format!("Validated {} part(s)", parts.len()))
        })
        .await
        .expect("studio generation succeeds");

    assert!(result.design_study.is_some());
    assert!(result.critic_report.is_some());
    assert!(result.revised_after_critique);
    assert_eq!(result.build_attempts, 3); // 1 bad + 1 repaired + 1 post-critique revision
    assert!(result.spec_json.contains("Whistle_Rock"));
    assert_eq!(result.total_input_tokens, 100 + 200 + 250 + 180 + 300);
    assert_eq!(result.total_output_tokens, 80 + 20 + 140 + 95 + 210);
    assert_eq!(
        result.models_used,
        vec!["designer-model", "builder-model", "critic-model"]
    );

    let scene_req = SceneCompositionRequest {
        scene_id: "shot:teapot-boil".to_string(),
        prompt: "Frame the whistling teapot on a clean warm backdrop.".to_string(),
        fps: 24,
        frame_start: 0,
        frame_end: 48,
        width_px: 540,
        height_px: 960,
        available_assets: vec![AvailableAssetSummary {
            asset_id: "prop:teapot".to_string(),
            kind: AssetKind::Prop,
            title: "Whistling Teapot".to_string(),
            available_clips: vec!["Whistle_Rock".to_string()],
            approximate_bounds: "1.0 x 0.92 x 1.0".to_string(),
        }],
        max_repair_attempts: 1,
    };
    let scene_res = studio
        .compose_scene(&scene_req, |plan| {
            if plan.placements.is_empty() {
                return Err("must place at least one asset".to_string());
            }
            Ok(())
        })
        .await
        .expect("scene director succeeds");
    assert_eq!(scene_res.plan.placements.len(), 1);
    assert_eq!(
        scene_res.plan.placements[0].active_clip.as_deref(),
        Some("Whistle_Rock")
    );
}

#[tokio::test]
async fn papercraft_studio_runs_character_designer_facial_acting_and_choreography_agents_with_repair(
) {
    let bad_char = json!({
        "name": "Sora",
        "silhouette_summary": "Tall botanist",
        "settings_patch": {"unknownSlider": 50}
    })
    .to_string();
    let good_char = json!({
        "name": "Sora",
        "silhouette_summary": "Tall botanist with round glasses and moss hoodie",
        "personality_notes": "Warm, observant greenhouse caretaker",
        "palette_rationale": "Teal hoodie against warm peach skin and amber sneakers",
        "settings_patch": {
            "height": 64,
            "frames": 48,
            "hood": 72,
            "shirt": "#329b91",
            "hair": "#422631",
            "length": 62,
            "text": "BLOOM"
        }
    })
    .to_string();

    let bad_facial = json!({
        "character_id": "char:sora",
        "shot_id": "shot-01",
        "fps": 24,
        "duration_frames": 48,
        "acting_arc": "Impossible closed tongue",
        "beats": [{
            "frame": 0,
            "label": "bad",
            "emotion": "weird",
            "expression": {"mouthClose": 0.95, "tongueOut": 0.9},
            "head_stretch": 0.0,
            "gaze_note": "ahead",
            "easing": "ease_in_out",
            "speech_cue": null
        }]
    })
    .to_string();
    let good_facial = json!({
        "character_id": "char:sora",
        "shot_id": "shot-01",
        "fps": 24,
        "duration_frames": 48,
        "acting_arc": "Quiet focus shifting into delighted recognition",
        "beats": [
            {
                "frame": 0,
                "label": "focus",
                "emotion": "curious",
                "expression": {"browDownLeft": 0.25, "eyeLookInLeft": 0.2, "eyeLookOutRight": 0.2},
                "head_stretch": 0.0,
                "gaze_note": "eyes dart toward greenhouse bench",
                "easing": "ease_in_out",
                "speech_cue": null
            },
            {
                "frame": 28,
                "label": "delight",
                "emotion": "joy",
                "expression": {"mouthSmileLeft": 0.85, "mouthSmileRight": 0.78, "cheekSquintLeft": 0.55, "cheekSquintRight": 0.55, "browInnerUp": 0.4},
                "head_stretch": 0.04,
                "gaze_note": "warm direct eye contact",
                "easing": "ease_in_out",
                "speech_cue": "There it is!"
            }
        ]
    })
    .to_string();

    let good_choreo = json!({
        "shot_id": "shot-01",
        "fps": 24,
        "frame_start": 0,
        "frame_end": 72,
        "staging_summary": "Sora walks to workbench and picks up the brass lantern",
        "actors": [{
            "actor_id": "char:sora",
            "role_note": "lead",
            "waypoints": [
                {"frame": 0, "position": [-1.0, 0.0, 0.0], "facing_deg": 70.0, "action": "Walk", "energy": 0.6, "speed": 1.0, "pose_offsets": {}, "note": "enters"},
                {"frame": 36, "position": [0.0, 0.0, 0.0], "facing_deg": 10.0, "action": "Curious", "energy": 0.5, "speed": 1.0, "pose_offsets": {"right_arm_raise": 0.7, "right_hand_grip": 0.9}, "note": "picks up lantern"}
            ]
        }],
        "prop_interactions": [{
            "interaction_id": "grab-lantern",
            "actor_id": "char:sora",
            "prop_id": "prop:lantern",
            "hand": "right_hand",
            "phase": "grasp",
            "start_frame": 36,
            "end_frame": 72,
            "attach_offset": [0.0, -0.15, 0.08],
            "attach_rotation_deg": [0.0, 0.0, 0.0],
            "world_target_position": null,
            "world_target_rotation_deg": null,
            "note": "lifts lantern to inspect"
        }],
        "prop_tracks": [],
        "camera_cues": []
    })
    .to_string();

    let char_llm = Arc::new(RecordedLlm::new(
        "character-model",
        vec![
            RecordedTurn::TextWithUsage {
                text: bad_char,
                input_tokens: 90,
                output_tokens: 40,
            },
            RecordedTurn::TextWithUsage {
                text: good_char,
                input_tokens: 120,
                output_tokens: 110,
            },
        ],
    ));
    let facial_llm = Arc::new(RecordedLlm::new(
        "facial-model",
        vec![
            RecordedTurn::TextWithUsage {
                text: bad_facial,
                input_tokens: 110,
                output_tokens: 60,
            },
            RecordedTurn::TextWithUsage {
                text: good_facial,
                input_tokens: 140,
                output_tokens: 130,
            },
        ],
    ));
    let choreo_llm = Arc::new(RecordedLlm::new(
        "choreo-model",
        vec![RecordedTurn::TextWithUsage {
            text: good_choreo,
            input_tokens: 150,
            output_tokens: 140,
        }],
    ));

    let studio = PapercraftStudio::with_shared_llm(char_llm.clone())
        .with_character_designer_llm(char_llm)
        .with_facial_acting_llm(facial_llm)
        .with_choreography_llm(choreo_llm);

    let char_req = CharacterDesignRequest::new("Tall warm greenhouse botanist with glasses");
    let char_res = studio
        .design_character(&char_req, |plan| {
            if plan.settings_patch.contains_key("unknownSlider") {
                return Err("unknown character setting key: unknownSlider".to_string());
            }
            serde_json::to_string(plan).map_err(|e| e.to_string())
        })
        .await
        .expect("character designer succeeds after repair");
    assert_eq!(char_res.attempts, 2);
    assert_eq!(char_res.plan.name, "Sora");
    assert_eq!(char_res.model_used, "character-model");

    let facial_req = FacialActingRequest {
        character_id: "char:sora".to_string(),
        character_summary: "Sora with round glasses".to_string(),
        shot_id: "shot-01".to_string(),
        fps: 24,
        duration_frames: 48,
        performance_brief: "Quiet curiosity brightening into delighted recognition".to_string(),
        dialogue_lines: vec!["There it is!".to_string()],
        max_repair_attempts: 2,
    };
    let facial_res = studio
        .direct_facial_acting(&facial_req, |raw| {
            let v: Value = serde_json::from_str(raw).map_err(|e| e.to_string())?;
            let expr = &v["beats"][0]["expression"];
            if expr["mouthClose"].as_f64().unwrap_or(0.0) > 0.7
                && expr["tongueOut"].as_f64().unwrap_or(0.0) > 0.45
            {
                return Err("conflicting mouthClose with tongueOut".to_string());
            }
            serde_json::to_string(&v).map_err(|e| e.to_string())
        })
        .await
        .expect("facial acting succeeds after repair");
    assert_eq!(facial_res.attempts, 2);
    assert_eq!(facial_res.model_used, "facial-model");
    assert!(facial_res.track_json.contains("mouthSmileLeft"));

    let choreo_req = ChoreographyRequest {
        shot_id: "shot-01".to_string(),
        fps: 24,
        frame_start: 0,
        frame_end: 72,
        action_brief: "Sora walks to workbench and picks up the brass lantern".to_string(),
        actors: vec![ChoreographyActorSummary {
            actor_id: "char:sora".to_string(),
            name: "Sora".to_string(),
            physical_summary: "standing_height=3.6u".to_string(),
            starting_position: [-1.0, 0.0, 0.0],
        }],
        props: vec![ChoreographyPropSummary {
            prop_id: "prop:lantern".to_string(),
            title: "Brass Lantern".to_string(),
            starting_position: [0.2, 0.8, 0.2],
            grasp_hint: "top wire bail handle".to_string(),
        }],
        environment_notes: "Paper greenhouse workbench at z=0.2".to_string(),
        camera_style: "9:16 medium tracking".to_string(),
        max_repair_attempts: 2,
    };
    let choreo_res = studio
        .direct_choreography(&choreo_req, |raw| {
            let v: Value = serde_json::from_str(raw).map_err(|e| e.to_string())?;
            if v["prop_interactions"]
                .as_array()
                .is_none_or(|a| a.is_empty())
            {
                return Err("expected prop pickup interaction".to_string());
            }
            serde_json::to_string(&v).map_err(|e| e.to_string())
        })
        .await
        .expect("choreography succeeds");
    assert_eq!(choreo_res.attempts, 1);
    assert_eq!(choreo_res.model_used, "choreo-model");
    assert!(choreo_res.script_json.contains("grab-lantern"));
}
