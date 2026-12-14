//! Media adapters: offline fakes for this bootstrap slice, plus bounded
//! process-configuration types ready for Blender/FFmpeg child processes in
//! later issues. No process is spawned by the offline adapters.

#![deny(warnings)]

pub mod process_config;

use sha2::{Digest, Sha256};
use slate_domain::*;
use slate_ports::*;

pub use process_config::{ProcessConfig, ProcessConfigError, MAX_OUTPUT_BYTES, MAX_TIMEOUT_SECS};

/// Practical ceiling on frames materialized by one offline render call.
pub const MAX_RENDER_FRAMES: u32 = 7200;

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn fake_ref(stage: &str, seed: &str) -> ArtifactRef {
    let bytes = format!("offline-media:{stage}:{seed}").into_bytes();
    ArtifactRef {
        hash: ContentHash::new(sha256_hex(&bytes)).expect("sha256 hex is a valid hash"),
        size_bytes: bytes.len() as u64,
        media_type: "application/octet-stream".to_string(),
        producing_stage: StageId::new(stage.to_string()).expect("non-empty stage"),
    }
}

/// Deterministic offline renderer/sound/encoder fakes. Zero processes.
#[derive(Clone, Debug, Default)]
pub struct OfflineMediaAdapters;

impl OfflineMediaAdapters {
    pub fn new() -> Self {
        Self
    }
}

#[allow(async_fn_in_trait)]
impl Renderer for OfflineMediaAdapters {
    async fn render(&self, request: RenderRequest) -> Result<FrameManifest, RenderDiagnostic> {
        if request.cancellation.is_cancelled() {
            return Err(RenderDiagnostic {
                request_key: request.request_key.clone(),
                frame_range: request.frame_range,
                kind: RenderDiagnosticKind::ProcessFailed,
                message: "render cancelled".to_string(),
                retryable: false,
                stderr_tail: String::new(),
            });
        }
        // Bound BEFORE any allocation: 300s at request fps and absolute ceiling.
        if let Err(e) = validate_duration(request.frame_range.len(), request.fps) {
            return Err(RenderDiagnostic {
                request_key: request.request_key.clone(),
                frame_range: request.frame_range,
                kind: RenderDiagnosticKind::InvalidScene,
                message: format!("frame range exceeds duration bound: {e}"),
                retryable: false,
                stderr_tail: String::new(),
            });
        }
        if request.frame_range.len() > MAX_RENDER_FRAMES {
            return Err(RenderDiagnostic {
                request_key: request.request_key.clone(),
                frame_range: request.frame_range,
                kind: RenderDiagnosticKind::InvalidScene,
                message: format!(
                    "frame range {} exceeds MAX_RENDER_FRAMES {MAX_RENDER_FRAMES}",
                    request.frame_range.len()
                ),
                retryable: false,
                stderr_tail: String::new(),
            });
        }
        let frames = (request.frame_range.start()..request.frame_range.end())
            .map(|frame_index| FrameRecord {
                frame_index,
                artifact_ref: fake_ref(
                    "offline-render",
                    &format!("{}:{frame_index}", request.scene.scene_id),
                ),
            })
            .collect();
        Ok(FrameManifest {
            request_key: request.request_key.clone(),
            frame_range: request.frame_range,
            frames,
            renderer_version: "offline-fake-0".to_string(),
        })
    }
}

#[allow(async_fn_in_trait)]
impl SoundEngine for OfflineMediaAdapters {
    async fn synthesize_speech(&self, request: SpeechRequest) -> Result<SpeechClip, SoundError> {
        if request.cancellation.is_cancelled() {
            return Err(SoundError::Cancelled);
        }
        Ok(SpeechClip {
            request_key: request.request_key.clone(),
            artifact_ref: fake_ref(
                "offline-sound",
                &format!(
                    "{}:{}:{}",
                    request.speaker.as_str(),
                    request.line_id,
                    request.delivery
                ),
            ),
            measured_duration_frames: 24,
            sample_rate_hz: 48_000,
            from_cache: true,
        })
    }

    async fn mix(&self, request: MixRequest) -> Result<AudioMix, SoundError> {
        if request.cancellation.is_cancelled() {
            return Err(SoundError::Cancelled);
        }
        // A mix always carries an audio track in the offline rehearsal,
        // including for intentionally silent characters (ambient/foley).
        Ok(AudioMix {
            request_key: request.request_key.clone(),
            artifact_ref: fake_ref("offline-mix", request.request_key.as_str()),
            duration_frames: request.timeline.len(),
            has_audio_track: true,
        })
    }
}

#[allow(async_fn_in_trait)]
impl VideoEncoder for OfflineMediaAdapters {
    async fn encode(&self, request: EncodeRequest) -> Result<EncodedFilm, EncoderError> {
        if request.cancellation.is_cancelled() {
            return Err(EncoderError::Cancelled);
        }
        let expected = request.frames.frame_range.len();
        if request.frames.frames.len() as u32 != expected {
            return Err(EncoderError::InvalidTimeline {
                reason: format!(
                    "timeline has {} frames for range [{} , {})",
                    request.frames.frames.len(),
                    request.frames.frame_range.start(),
                    request.frames.frame_range.end()
                ),
            });
        }
        Ok(EncodedFilm {
            request_key: request.request_key.clone(),
            artifact_ref: fake_ref("offline-encode", request.request_key.as_str()),
            decoded: DecodedMetadata {
                duration_frames: expected,
                frame_count: expected,
                width: request.profile.width,
                height: request.profile.height,
                fps: request.profile.fps,
                has_audio_track: true,
                audio_stream_count: 1,
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hash(s: &str) -> ContentHash {
        ContentHash::new(sha256_hex(s.as_bytes())).unwrap()
    }

    #[tokio::test]
    async fn offline_render_sound_encode_cover_360_frames() {
        let adapters = OfflineMediaAdapters::new();
        let key = RequestKey::new("k-media".to_string()).unwrap();
        let manifest = adapters
            .render(RenderRequest {
                request_key: key.clone(),
                run_id: RunId::new("run-m".to_string()).unwrap(),
                scene: ValidatedScene {
                    scene_id: "scene-1".to_string(),
                    objects: vec![],
                    lighting_anchor: "anchor".to_string(),
                    prop_states: vec![],
                },
                assets: vec![],
                camera: CameraSpec {
                    position: [0.0, 0.0, 5.0],
                    look_at: [0.0, 0.0, 0.0],
                    lens_mm: 35.0,
                    aspect: "9:16".to_string(),
                },
                frame_range: FrameRange::new(0, 360).unwrap(),
                fps: Fps::new(24).unwrap(),
                width: 540,
                height: 960,
                timeout_secs: 60,
                cancellation: CancellationToken::new(),
            })
            .await
            .unwrap();
        assert_eq!(manifest.frames.len(), 360);
        assert_eq!(manifest.frames.first().unwrap().frame_index, 0);
        assert_eq!(manifest.frames.last().unwrap().frame_index, 359);

        let mix = adapters
            .mix(MixRequest {
                request_key: key.clone(),
                cues: vec![],
                timeline: FrameRange::new(0, 360).unwrap(),
                fps: Fps::new(24).unwrap(),
                has_speech: false,
                cancellation: CancellationToken::new(),
            })
            .await
            .unwrap();
        assert!(mix.has_audio_track);
        assert_eq!(mix.duration_frames, 360);

        let refs: Vec<ArtifactRef> = manifest
            .frames
            .iter()
            .map(|f| f.artifact_ref.clone())
            .collect();
        let film = adapters
            .encode(EncodeRequest {
                request_key: key.clone(),
                run_id: RunId::new("run-m".to_string()).unwrap(),
                frames: TimelineFrames {
                    frame_range: FrameRange::new(0, 360).unwrap(),
                    fps: Fps::new(24).unwrap(),
                    frames: refs,
                },
                audio_mix: mix.artifact_ref.clone(),
                captions: None,
                profile: OutputProfile {
                    width: 540,
                    height: 960,
                    fps: Fps::new(24).unwrap(),
                    video_codec: "libx264".to_string(),
                    audio_codec: "aac".to_string(),
                },
                timeout_secs: 60,
                cancellation: CancellationToken::new(),
            })
            .await
            .unwrap();
        assert_eq!(film.decoded.frame_count, 360);
        assert!(film.decoded.has_audio_track);
        let _ = hash("x");
    }

    #[test]
    fn process_config_rejects_unbounded_values() {
        assert!(ProcessConfig::new("blender", "/usr/bin/blender", 600, 1_000_000).is_ok());
        assert!(ProcessConfig::new("", "/usr/bin/blender", 600, 1_000).is_err());
        assert!(ProcessConfig::new("blender", "", 600, 1_000).is_err());
        assert!(ProcessConfig::new("blender", "/bin/x", 0, 1_000).is_err());
        assert!(ProcessConfig::new("blender", "/bin/x", 60, 0).is_err());
        // Boundary values pass; one past the bound is rejected.
        assert!(
            ProcessConfig::new("blender", "/bin/x", MAX_TIMEOUT_SECS, MAX_OUTPUT_BYTES).is_ok()
        );
        assert!(matches!(
            ProcessConfig::new("blender", "/bin/x", MAX_TIMEOUT_SECS + 1, 1_000),
            Err(ProcessConfigError::TimeoutTooLarge)
        ));
        assert!(matches!(
            ProcessConfig::new("blender", "/bin/x", 60, MAX_OUTPUT_BYTES + 1),
            Err(ProcessConfigError::OutputCapTooLarge)
        ));
        let cfg = ProcessConfig::new("blender", "/bin/blender", 600, 1_000_000).unwrap();
        assert_eq!(cfg.name(), "blender");
        assert_eq!(cfg.binary().to_str().unwrap(), "/bin/blender");
        assert_eq!(cfg.timeout_secs(), 600);
        assert_eq!(cfg.max_output_bytes(), 1_000_000);
    }

    #[tokio::test]
    async fn render_rejects_unbounded_frame_range_before_allocating() {
        let adapters = OfflineMediaAdapters::new();
        let mk = |range: FrameRange, fps: Fps| RenderRequest {
            request_key: RequestKey::new("k-big".to_string()).unwrap(),
            run_id: RunId::new("run-m".to_string()).unwrap(),
            scene: ValidatedScene {
                scene_id: "scene-1".to_string(),
                objects: vec![],
                lighting_anchor: "anchor".to_string(),
                prop_states: vec![],
            },
            assets: vec![],
            camera: CameraSpec {
                position: [0.0, 0.0, 5.0],
                look_at: [0.0, 0.0, 0.0],
                lens_mm: 35.0,
                aspect: "9:16".to_string(),
            },
            frame_range: range,
            fps,
            width: 540,
            height: 960,
            timeout_secs: 60,
            cancellation: CancellationToken::new(),
        };
        // 100k frames at 24fps violates the 300s duration bound.
        let err = adapters
            .render(mk(
                FrameRange::new(0, 100_000).unwrap(),
                Fps::new(24).unwrap(),
            ))
            .await
            .unwrap_err();
        assert_eq!(err.kind, RenderDiagnosticKind::InvalidScene);
        // 8000 at 60fps is within 300s but above MAX_RENDER_FRAMES.
        let err = adapters
            .render(mk(
                FrameRange::new(0, 8_000).unwrap(),
                Fps::new(60).unwrap(),
            ))
            .await
            .unwrap_err();
        assert_eq!(err.kind, RenderDiagnosticKind::InvalidScene);
        assert!(err.message.contains("MAX_RENDER_FRAMES"), "got: {err:?}");
    }
}
