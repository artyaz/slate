//! End-to-end tests for the `slate-app papercraft` CLI (both pure-offline
//! template/paper/pack/render commands AND live-capped AI `generate` +
//! `compose` routed to a local loopback OpenAI-compatible mock server).

use serde_json::{json, Value};
use std::collections::VecDeque;
use std::fs;
use std::process::Command;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_slate-app")
}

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

            let content = queue
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| "{}".to_string());
            let body = json!({
                "choices": [{
                    "message": {"role": "assistant", "content": content},
                    "finish_reason": "stop"
                }],
                "usage": {"prompt_tokens": 50, "completion_tokens": 40, "total_tokens": 90}
            })
            .to_string();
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

#[test]
fn cli_papercraft_offline_template_paper_pack_and_render() {
    let dir = std::env::temp_dir().join(format!("slate-papercraft-cli-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();

    let spec_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join("skills/papercraft-model/examples/plant_spec.json");

    // 1. template
    let out = Command::new(bin())
        .args([
            "papercraft",
            "template",
            spec_path.to_str().unwrap(),
            dir.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(dir.join("uv_template.png").is_file());
    assert!(dir.join("uv_map.json").is_file());
    assert!(dir.join("paint_brief.txt").is_file());

    // 2. paper
    let paper_path = dir.join("paper.png");
    let out = Command::new(bin())
        .args([
            "papercraft",
            "paper",
            spec_path.to_str().unwrap(),
            paper_path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(paper_path.is_file());

    // 3. pack
    let glb_path = dir.join("plant.glb");
    let out = Command::new(bin())
        .args([
            "papercraft",
            "pack",
            spec_path.to_str().unwrap(),
            dir.join("uv_map.json").to_str().unwrap(),
            paper_path.to_str().unwrap(),
            glb_path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let glb = fs::read(&glb_path).unwrap();
    assert_eq!(&glb[0..4], b"glTF");

    // 4. render frames + 3-view review sheet (zero Blender)
    let frames_dir = dir.join("frames");
    let out = Command::new(bin())
        .args([
            "papercraft",
            "render",
            spec_path.to_str().unwrap(),
            "--output",
            frames_dir.to_str().unwrap(),
            "--width",
            "108",
            "--height",
            "192",
            "--frames",
            "0:2",
            "--clip",
            "Bloom_Open",
            "--review-sheet",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(frames_dir.join("frame_000000.png").is_file());
    assert!(frames_dir.join("frame_000001.png").is_file());
    assert!(frames_dir.join("review_sheet.png").is_file());

    let _ = fs::remove_dir_all(&dir);
}

use std::path::PathBuf;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_papercraft_generate_and_compose_via_openai_compatible_endpoint() {
    let designer_json = json!({
        "chosen_direction": "Sturdy paper lighthouse tower on rocky octagonal base",
        "contrasting_alternatives": ["Slender cone tower", "Wide coastal cottage"],
        "proportions": "Height 2.2 units, lantern cap 0.45 units",
        "support_and_pivots": "Base rests at y=0, lantern beacon rotates around Y",
        "focal_point": "Glowing amber lantern room",
        "strongest_motion_beat": "Beacon sweeps 180 degrees smoothly",
        "greatest_visual_risk": "Roof eaves hiding lantern windows",
        "palette_plan": ["TOWER #F4EFE6", "LANTERN #F5B841"]
    })
    .to_string();

    let builder_spec = r##"{
      "title": "Paper Lighthouse",
      "style": "Folded matte paper",
      "design": {"kind": "object", "silhouette": "Tapered tower with amber lantern", "pose": "Upright", "focal": "Lantern"},
      "palette": {
        "TOWER": {"color": "#F4EFE6", "paint": "Warm cream cardstock"},
        "LANTERN": {"color": "#F5B841", "paint": "Warm amber glowing paper"}
      },
      "parts": [
        {"name": "Tower", "parent": null, "shape": "cylinder", "size": [0.45, 1.8, 0.3], "pivot": [0, 0, 0], "uv_island": "TOWER", "role": "support", "paint": "Cream paper stripes"},
        {"name": "Lantern", "parent": "Tower", "shape": "cylinder", "size": [0.28, 0.4, 0.28], "pivot": [0, 1.8, 0], "uv_island": "LANTERN", "role": "detail", "paint": "Amber lantern windows"}
      ],
      "clips": [
        {"name": "Beacon_Sweep", "duration": 2.0, "loop": true, "tracks": [
          {"part": "Lantern", "path": "rotation", "keys": [[0, 0, 0, 0], [1.0, 0, 180, 0], [2.0, 0, 0, 0]]}
        ]}
      ]
    }"##
    .to_string();

    let critic_json = json!({
        "observed_action": "Beacon rotates steadily atop the tapered cream tower",
        "observed_focal_point": "Amber lantern",
        "passed": true,
        "findings": []
    })
    .to_string();

    let compose_json = json!({
        "background_hex": "#1B2335",
        "camera_position": [0.0, 1.4, 4.8],
        "camera_target": [0.0, 1.0, 0.0],
        "camera_lens_mm": 35.0,
        "lights": [{
            "light_id": "moon",
            "kind": "directional",
            "position": [0.5, 0.8, 0.6],
            "color_hex": "#DDE8FF",
            "intensity": 1.1
        }],
        "placements": [{
            "asset_id": "lighthouse",
            "role": "prop",
            "position": [0.0, 0.0, 0.0],
            "rotation_deg": [0.0, 0.0, 0.0],
            "scale": [1.0, 1.0, 1.0],
            "active_clip": "Beacon_Sweep",
            "clip_start_frame": 0,
            "clip_speed": 1.0,
            "loop_clip": true
        }],
        "tracks": []
    })
    .to_string();

    let endpoint =
        spawn_mock_openai(vec![designer_json, builder_spec, critic_json, compose_json]).await;

    let base_dir = std::env::temp_dir().join(format!("slate-pc-ai-e2e-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base_dir);
    let storage_dir = base_dir.join("storage");
    let assets_dir = base_dir.join("assets");
    let lighthouse_dir = assets_dir.join("lighthouse");
    let scene_dir = base_dir.join("scene");

    // 1. Run `papercraft generate` against the local OpenAI-compatible mock server
    let ep1 = endpoint.clone();
    let st1 = storage_dir.clone();
    let lh1 = lighthouse_dir.clone();
    let out = tokio::task::spawn_blocking(move || {
        Command::new(bin())
            .args([
                "papercraft",
                "generate",
                "--kind",
                "prop",
                "--prompt",
                "A coastal paper lighthouse with a rotating beacon",
                "--output",
                lh1.to_str().unwrap(),
                "--width",
                "108",
                "--height",
                "192",
            ])
            .env("SLATE_RUN_MODE", "live-capped")
            .env("SLATE_STORAGE_DIR", st1.to_str().unwrap())
            .env("SLATE_PROVIDER_ENDPOINT", &ep1)
            .env("SLATE_PROVIDER_MODEL", "mock-openai-model")
            .env_remove("SLATE_PROVIDER_API_KEY")
            .output()
            .unwrap()
    })
    .await
    .unwrap();
    assert!(
        out.status.success(),
        "generate failed: stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let gen_report: Value = serde_json::from_slice(&out.stdout).expect("valid JSON stdout");
    assert_eq!(gen_report["status"], "ok");
    assert_eq!(gen_report["title"], "Paper Lighthouse");
    assert!(lighthouse_dir.join("spec.json").is_file());
    assert!(lighthouse_dir.join("model.glb").is_file());
    assert!(lighthouse_dir.join("preview.png").is_file());
    assert!(lighthouse_dir.join("review_sheet.png").is_file());

    // 2. Run `papercraft compose --render` over the generated assets folder
    let ep2 = endpoint.clone();
    let st2 = storage_dir.clone();
    let ad2 = assets_dir.clone();
    let sd2 = scene_dir.clone();
    let out = tokio::task::spawn_blocking(move || {
        Command::new(bin())
            .args([
                "papercraft",
                "compose",
                "--prompt",
                "Moonlit shot of the paper lighthouse sweeping its beacon",
                "--assets",
                ad2.to_str().unwrap(),
                "--output",
                sd2.to_str().unwrap(),
                "--frames",
                "0:2",
                "--width",
                "108",
                "--height",
                "192",
                "--render",
            ])
            .env("SLATE_RUN_MODE", "live-capped")
            .env("SLATE_STORAGE_DIR", st2.to_str().unwrap())
            .env("SLATE_PROVIDER_ENDPOINT", &ep2)
            .env("SLATE_PROVIDER_MODEL", "mock-openai-model")
            .env_remove("SLATE_PROVIDER_API_KEY")
            .output()
            .unwrap()
    })
    .await
    .unwrap();
    assert!(
        out.status.success(),
        "compose failed: stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let comp_report: Value = serde_json::from_slice(&out.stdout).expect("valid JSON stdout");
    assert_eq!(comp_report["status"], "ok");
    assert_eq!(comp_report["frames_rendered"], 2);
    assert!(scene_dir.join("scene.json").is_file());
    assert!(scene_dir.join("frames/frame_000000.png").is_file());
    assert!(scene_dir.join("frames/frame_000001.png").is_file());

    let _ = fs::remove_dir_all(&base_dir);
}
