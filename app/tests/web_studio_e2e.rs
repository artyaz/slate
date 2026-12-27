//! End-to-end integration test for Slate's Laravel Rust Web Studio server
//! (`app/src/web_studio.rs`): verifies health, 13 built-in skills, starter
//! project seeding, character randomize/shuffle, object UV texture map export
//! & custom PNG reimport -> GLB repacking, and live loopback OpenAI-compatible
//! execution of Character Designer, Facial Acting, and Choreography agents.

use base64::Engine as _;
use serde_json::{json, Value};
use slate_app::config::Config;
use slate_app::web_studio::{build_laravel_app, RuntimeAiConfig, StudioState};
use slate_media::papercraft::encode_rgb_png;
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

async fn spawn_mock_openai(replies: Vec<String>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let queue = Arc::new(Mutex::new(VecDeque::from(replies)));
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
                        for line in String::from_utf8_lossy(&buf[..pos]).lines() {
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
            let body = queue.lock().unwrap().pop_front().unwrap_or_else(|| {
                json!({"choices": [{"message": {"role": "assistant", "content": "{}"}, "finish_reason": "stop"}]}).to_string()
            });
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = socket.write_all(resp.as_bytes()).await;
            let _ = socket.shutdown().await;
        }
    });
    format!("http://{addr}/v1")
}

async fn http_req(
    base: &str,
    method: &str,
    path: &str,
    content_type: Option<&str>,
    body: &[u8],
) -> (u16, Vec<u8>) {
    let addr = base.trim_start_matches("http://");
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n");
    if let Some(ct) = content_type {
        req.push_str(&format!("Content-Type: {ct}\r\n"));
    }
    if !body.is_empty() {
        req.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    req.push_str("\r\n");
    stream.write_all(req.as_bytes()).await.unwrap();
    if !body.is_empty() {
        stream.write_all(body).await.unwrap();
    }
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.unwrap();
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("HTTP headers");
    let header_text = String::from_utf8_lossy(&raw[..split]);
    let status: u16 = header_text
        .lines()
        .next()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    (status, raw[split + 4..].to_vec())
}

#[tokio::test]
async fn laravel_web_studio_serves_projects_uv_reimport_randomizer_and_new_agents() {
    let char_reply = json!({
        "choices": [{
            "message": {
                "role": "assistant",
                "content": json!({
                    "name": "Lina",
                    "silhouette_summary": "Expressive archivist with round glasses",
                    "personality_notes": "Warm curious tone",
                    "palette_rationale": "Plum sweater and cream soles",
                    "settings_patch": {
                        "frames": 45,
                        "shirt": "#a489e7",
                        "hair": "#422631",
                        "length": 64,
                        "text": "SLATE"
                    }
                }).to_string()
            },
            "finish_reason": "stop"
        }],
        "usage": {"prompt_tokens": 50, "completion_tokens": 40, "total_tokens": 90}
    })
    .to_string();

    let facial_reply = json!({
        "choices": [{
            "message": {
                "role": "assistant",
                "content": json!({
                    "character_id": "char-kai",
                    "shot_id": "shot-01",
                    "fps": 24,
                    "duration_frames": 48,
                    "acting_arc": "Warm surprise",
                    "beats": [
                        {
                            "frame": 0,
                            "label": "neutral",
                            "emotion": "calm",
                            "expression": {},
                            "head_stretch": 0.0,
                            "gaze_note": "forward",
                            "easing": "ease_in_out",
                            "speech_cue": null
                        },
                        {
                            "frame": 24,
                            "label": "smile",
                            "emotion": "joy",
                            "expression": {"mouthSmileLeft": 0.85, "mouthSmileRight": 0.8},
                            "head_stretch": 0.03,
                            "gaze_note": "warm glance",
                            "easing": "ease_in_out",
                            "speech_cue": "Hello!"
                        }
                    ]
                }).to_string()
            },
            "finish_reason": "stop"
        }],
        "usage": {"prompt_tokens": 60, "completion_tokens": 55, "total_tokens": 115}
    })
    .to_string();

    let choreo_reply = json!({
        "choices": [{
            "message": {
                "role": "assistant",
                "content": json!({
                    "shot_id": "shot-01",
                    "fps": 24,
                    "frame_start": 0,
                    "frame_end": 72,
                    "staging_summary": "Kai walks and lifts the lantern",
                    "actors": [{
                        "actor_id": "char-kai",
                        "role_note": "lead",
                        "waypoints": [
                            {"frame": 0, "position": [-1.0, 0.0, 0.0], "facing_deg": 60.0, "action": "Walk", "energy": 0.6, "speed": 1.0, "pose_offsets": {}, "note": "walk"},
                            {"frame": 36, "position": [0.0, 0.0, 0.0], "facing_deg": 0.0, "action": "Idle", "energy": 0.5, "speed": 1.0, "pose_offsets": {"right_arm_raise": 0.8}, "note": "lift"}
                        ]
                    }],
                    "prop_interactions": [{
                        "interaction_id": "grab-1",
                        "actor_id": "char-kai",
                        "prop_id": "obj-lantern",
                        "hand": "right_hand",
                        "phase": "carry",
                        "start_frame": 36,
                        "end_frame": 72,
                        "attach_offset": [0.0, -0.2, 0.1],
                        "attach_rotation_deg": [0.0, 0.0, 0.0],
                        "world_target_position": null,
                        "world_target_rotation_deg": null,
                        "note": "holds lantern"
                    }],
                    "prop_tracks": [],
                    "camera_cues": []
                }).to_string()
            },
            "finish_reason": "stop"
        }],
        "usage": {"prompt_tokens": 70, "completion_tokens": 65, "total_tokens": 135}
    })
    .to_string();

    let mock_openai_url = spawn_mock_openai(vec![char_reply, facial_reply, choreo_reply]).await;

    let tmp_dir = std::env::temp_dir().join(format!(
        "slate-web-studio-e2e-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf();

    let mut env_map = HashMap::new();
    env_map.insert("SLATE_RUN_MODE".into(), "live-capped".into());
    env_map.insert(
        "SLATE_STORAGE_DIR".into(),
        tmp_dir.to_string_lossy().into_owned(),
    );
    env_map.insert("SLATE_PROVIDER_ENDPOINT".into(), mock_openai_url);
    env_map.insert("SLATE_PROVIDER_MODEL".into(), "mock-studio-model".into());
    let cfg = Config::from_map(env_map).unwrap();

    let state = StudioState::open(
        tmp_dir.clone(),
        repo_root,
        RuntimeAiConfig::from_config(&cfg),
    )
    .expect("studio state opens");
    let app = build_laravel_app(state).await.expect("laravel boots");

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base = format!("http://{addr}");
    let server = tokio::spawn(async move {
        let _ = laravel::axum::serve(listener, app.into_router()).await;
    });

    // 1. Web SPA & Papercraft studio modules + Health + 13 skills
    let (st, html) = http_req(&base, "GET", "/", None, &[]).await;
    assert_eq!(st, 200);
    assert!(String::from_utf8_lossy(&html).contains("SLATE STUDIO"));
    let (st, js) = http_req(&base, "GET", "/papercraft/studio/character.mjs", None, &[]).await;
    assert_eq!(st, 200);
    assert!(String::from_utf8_lossy(&js).contains("export function character"));

    let (st, body) = http_req(&base, "GET", "/api/health", None, &[]).await;
    assert_eq!(st, 200);
    let health: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(health["framework"], "laravel-rust 0.3.0");
    assert_eq!(health["skills_count"], 15);
    assert_eq!(health["character_parameters"], 167);
    assert_eq!(health["arkit_channels"], 52);

    let (st, body) = http_req(&base, "GET", "/api/ai/skills", None, &[]).await;
    assert_eq!(st, 200);
    let skills: Value = serde_json::from_slice(&body).unwrap();
    let skill_ids: Vec<&str> = skills["skills"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["id"].as_str().unwrap())
        .collect();
    assert!(skill_ids.contains(&"slate.character-designer"));
    assert!(skill_ids.contains(&"slate.facial-acting"));
    assert!(skill_ids.contains(&"slate.choreographer"));
    assert!(skill_ids.contains(&"slate.camera-operator"));
    assert!(skill_ids.contains(&"slate.terrain-designer"));

    // 2. Starter project + UV template export + textured PNG reimport -> repacked GLB
    let (st, body) = http_req(&base, "GET", "/api/projects/proj-greenhouse", None, &[]).await;
    assert_eq!(st, 200);
    let proj: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(proj["project"]["characters"].as_array().unwrap().len(), 3);
    assert_eq!(proj["project"]["objects"].as_array().unwrap().len(), 3);

    let (st, uv_png) = http_req(
        &base,
        "GET",
        "/api/projects/proj-greenhouse/objects/obj-lantern/uv-template.png",
        None,
        &[],
    )
    .await;
    assert_eq!(st, 200);
    assert!(uv_png.starts_with(b"\x89PNG\r\n\x1a\n"));

    let (st, glb_before) = http_req(
        &base,
        "GET",
        "/api/projects/proj-greenhouse/objects/obj-lantern/model.glb",
        None,
        &[],
    )
    .await;
    assert_eq!(st, 200);
    assert_eq!(&glb_before[0..4], b"glTF");

    // Paint a bright teal custom texture PNG and reimport it via the API!
    let custom_rgb = [48u8, 175u8, 165u8].repeat(32 * 32);
    let custom_png = encode_rgb_png(32, 32, &custom_rgb).unwrap();
    let reimport_payload = json!({
        "png_base64": format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(&custom_png))
    })
    .to_string();
    let (st, body) = http_req(
        &base,
        "POST",
        "/api/projects/proj-greenhouse/objects/obj-lantern/texture",
        Some("application/json"),
        reimport_payload.as_bytes(),
    )
    .await;
    assert_eq!(st, 200);
    let applied: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(applied["applied"], true);
    assert_eq!(applied["object"]["has_custom_texture"], true);

    let (st, glb_after) = http_req(
        &base,
        "GET",
        "/api/projects/proj-greenhouse/objects/obj-lantern/model.glb",
        None,
        &[],
    )
    .await;
    assert_eq!(st, 200);
    assert_eq!(&glb_after[0..4], b"glTF");
    assert_ne!(
        glb_before, glb_after,
        "repacked GLB must contain new texture"
    );

    // 3. Randomize character endpoint
    let (st, body) = http_req(
        &base,
        "POST",
        "/api/characters/randomize",
        Some("application/json"),
        br#"{"seed": 77}"#,
    )
    .await;
    assert_eq!(st, 200);
    let rand_res: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(rand_res["character"]["format"], "papercraft-character-v1");
    assert_eq!(
        rand_res["character"]["settings"].as_object().unwrap().len(),
        167
    );

    // 4. Invoke all 3 new in-app AI agents via Laravel Rust API
    let (st, body) = http_req(
        &base,
        "POST",
        "/api/ai/character-design",
        Some("application/json"),
        br#"{"prompt":"Expressive archivist with glasses","project_id":"proj-greenhouse"}"#,
    )
    .await;
    assert_eq!(st, 200);
    let char_ai: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(char_ai["skill_id"], "slate.character-designer");
    assert_eq!(char_ai["character"]["name"], "Lina");
    assert_eq!(char_ai["character"]["settings"]["text"], "SLATE");

    let (st, body) = http_req(
        &base,
        "POST",
        "/api/ai/facial-acting",
        Some("application/json"),
        br#"{"character_id":"char-kai","shot_id":"shot-01","fps":24,"duration_frames":48,"performance_brief":"Warm surprise"}"#,
    )
    .await;
    assert_eq!(st, 200);
    let facial_ai: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(facial_ai["skill_id"], "slate.facial-acting");
    assert_eq!(facial_ai["track"]["beats"].as_array().unwrap().len(), 2);

    let (st, body) = http_req(
        &base,
        "POST",
        "/api/ai/choreography",
        Some("application/json"),
        br#"{"shot_id":"shot-01","fps":24,"frame_start":0,"frame_end":72,"action_brief":"Walk and lift lantern","actors":[{"actor_id":"char-kai","name":"Kai","physical_summary":"height=3.6","starting_position":[-1,0,0]}],"props":[{"prop_id":"obj-lantern","title":"Lantern","starting_position":[0,1,0],"grasp_hint":"bail"}]}"#,
    )
    .await;
    assert_eq!(st, 200);
    let choreo_ai: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(choreo_ai["skill_id"], "slate.choreographer");
    assert_eq!(
        choreo_ai["choreography"]["prop_interactions"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    // 5. Timeline review comments CRUD (unified feed + visual timeline timestamps)
    let (st, body) = http_req(
        &base,
        "GET",
        "/api/projects/proj-greenhouse/movies/movie-moonlit-greenhouse/comments",
        None,
        &[],
    )
    .await;
    assert_eq!(st, 200);
    let initial_comments: Value = serde_json::from_slice(&body).unwrap();
    let initial_count = initial_comments["comments"].as_array().unwrap().len();
    assert!(initial_count >= 1);

    let (st, body) = http_req(
        &base,
        "POST",
        "/api/projects/proj-greenhouse/movies/movie-moonlit-greenhouse/comments",
        Some("application/json"),
        br#"{"frame":96,"end_frame":120,"author":"Director","category":"camera","body":"Ease camera dolly on lantern reveal"}"#,
    )
    .await;
    assert_eq!(st, 201);
    let created_cmt: Value = serde_json::from_slice(&body).unwrap();
    let cmt_id = created_cmt["comment"]["id"].as_str().unwrap().to_string();
    assert_eq!(created_cmt["comment"]["frame"], 96);
    assert_eq!(created_cmt["comment"]["end_frame"], 120);
    assert_eq!(created_cmt["comment"]["shot_id"], "shot-01");
    assert_eq!(created_cmt["comment"]["resolved"], false);

    let (st, body) = http_req(
        &base,
        "PATCH",
        &format!("/api/projects/proj-greenhouse/movies/movie-moonlit-greenhouse/comments/{cmt_id}"),
        Some("application/json"),
        br#"{"resolved":true}"#,
    )
    .await;
    assert_eq!(st, 200);
    let patched_cmt: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(patched_cmt["comment"]["resolved"], true);

    let (st, _) = http_req(
        &base,
        "DELETE",
        &format!("/api/projects/proj-greenhouse/movies/movie-moonlit-greenhouse/comments/{cmt_id}"),
        None,
        &[],
    )
    .await;
    assert_eq!(st, 200);

    server.abort();
    let _ = std::fs::remove_dir_all(&tmp_dir);
}
