use base64::Engine as _;
use slate_agents::{
    critique_rendered_keyframes, encode_mono_pcm16_wav, sanitize_aligned_turns,
    slice_speaker_stems, AlignedSpeakerTurn, CritiqueKeyframe, DialogueTurn, GeminiAccount,
    GeminiAccountPool, GeminiTtsClient, MultiSpeakerTtsRequest, OpenAiCompatibleConfig,
    OpenAiCompatibleLlm, SpeakerVoice, VisionCritiqueRequest,
};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

async fn spawn_mock_http(
    handler: impl Fn(usize, String) -> (u16, String) + Send + Sync + 'static,
) -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let count = Arc::new(AtomicUsize::new(0));
    let handler = Arc::new(handler);
    let handle = tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let mut buf = vec![0u8; 65536];
            let n = sock.read(&mut buf).await.unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]).to_string();
            let idx = count.fetch_add(1, Ordering::SeqCst);
            let (status, body) = handler(idx, req);
            let reason = match status {
                200 => "OK",
                429 => "Too Many Requests",
                _ => "Error",
            };
            let resp = format!(
                "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = sock.write_all(resp.as_bytes()).await;
        }
    });
    (format!("http://127.0.0.1:{}", addr.port()), handle)
}

#[tokio::test]
async fn gemini_tts_rotates_on_429_and_slices_speaker_stems() {
    let pcm_samples: Vec<i16> = (0..24000)
        .map(|i| ((i as f32 * 0.05).sin() * 8000.0) as i16)
        .collect();
    let pcm_bytes: Vec<u8> = pcm_samples.iter().flat_map(|s| s.to_le_bytes()).collect();
    let pcm_b64 = base64::engine::general_purpose::STANDARD.encode(&pcm_bytes);
    let ok_json = serde_json::json!({
        "candidates": [{
            "content": {
                "parts": [{
                    "inlineData": { "mimeType": "audio/pcm", "data": pcm_b64 }
                }]
            }
        }]
    })
    .to_string();

    let (base_url, handle) = spawn_mock_http(move |idx, _| {
        if idx == 0 {
            (429, r#"{"error":{"message":"quota exceeded"}}"#.to_string())
        } else {
            (200, ok_json.clone())
        }
    })
    .await;

    let pool = GeminiAccountPool::new(vec![
        GeminiAccount::new("acct-1", "key-one"),
        GeminiAccount::new("acct-2", "key-two"),
    ]);
    assert!(!format!("{pool:?}").contains("key-one"));
    let client = GeminiTtsClient::with_endpoint(&base_url, pool).unwrap();
    let res = client
        .synthesize_dialogue(&MultiSpeakerTtsRequest {
            style_direction: "Dramatic animated short dubbing".to_string(),
            speakers: vec![
                SpeakerVoice {
                    speaker_id: "Milo".to_string(),
                    voice_name: "Puck".to_string(),
                },
                SpeakerVoice {
                    speaker_id: "Kai".to_string(),
                    voice_name: "Kore".to_string(),
                },
            ],
            turns: vec![
                DialogueTurn {
                    speaker_id: "Milo".to_string(),
                    text: "Wait, stop!".to_string(),
                    delivery: "urgent".to_string(),
                },
                DialogueTurn {
                    speaker_id: "Kai".to_string(),
                    text: "I see the cliff.".to_string(),
                    delivery: "whisper".to_string(),
                },
            ],
            model: None,
        })
        .await
        .unwrap();
    assert_eq!(res.account_used, "acct-2");
    assert_eq!(&res.wav_bytes[0..4], b"RIFF");
    assert_eq!(res.duration_ms, 1000);

    let turns = sanitize_aligned_turns(
        vec![
            AlignedSpeakerTurn {
                turn_index: 0,
                speaker_id: "Milo".to_string(),
                start_ms: 0,
                end_ms: 450,
                text: "Wait, stop!".to_string(),
            },
            AlignedSpeakerTurn {
                turn_index: 1,
                speaker_id: "Kai".to_string(),
                start_ms: 450,
                end_ms: 1500, // deliberately exceeds duration to test clamping
                text: "I see the cliff.".to_string(),
            },
        ],
        res.duration_ms,
    );
    assert_eq!(turns[1].end_ms, 1000);

    let wav_for_slice = encode_mono_pcm16_wav(&pcm_samples, 24_000);
    let stems = slice_speaker_stems(&wav_for_slice, &turns).unwrap();
    assert_eq!(stems.len(), 2);
    assert!(stems.contains_key("Milo") && stems.contains_key("Kai"));
    handle.abort();
}

#[tokio::test]
async fn vision_critic_sends_inline_png_and_parses_findings() {
    let reply = serde_json::json!({
        "choices": [{
            "message": {
                "content": r#"{"passed":false,"summary":"Face cropped on frame 24","findings":[{"frame":24,"category":"camera","severity":"blocking","issue":"Crown cropped","suggested_fix":"Pull camera back 1.0 unit"}]}"#
            }
        }]
    })
    .to_string();

    let (base_url, handle) = spawn_mock_http(move |_, req| {
        assert!(req.contains("data:image/png;base64,"));
        (200, reply.clone())
    })
    .await;

    let llm = Arc::new(
        OpenAiCompatibleLlm::new(
            OpenAiCompatibleConfig::new(&base_url, "deepseek-vision").with_api_key("test"),
        )
        .unwrap(),
    );
    let report = critique_rendered_keyframes(
        llm,
        VisionCritiqueRequest {
            shot_id: "shot-1".to_string(),
            shot_brief: "Wide establishing shot of Milo at cliff".to_string(),
            keyframes: vec![CritiqueKeyframe {
                frame: 24,
                png_bytes: vec![137, 80, 78, 71, 13, 10, 26, 10],
                beat_note: "reveal".to_string(),
            }],
            render_mode_note: None,
        },
    )
    .await
    .unwrap();
    assert!(!report.passed);
    assert_eq!(report.findings.len(), 1);
    assert_eq!(report.findings[0].frame, 24);
    handle.abort();
}
