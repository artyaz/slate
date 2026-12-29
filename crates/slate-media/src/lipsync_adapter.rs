//! Native MLX Audio2Face-3D lip-sync adapter wrapping `soniqo/speech-swift`
//! (`speech avatar-motion input.wav --output motion.jsonl`) plus a deterministic
//! WAV-envelope offline double for CI.

#![forbid(unsafe_code)]

use crate::audio_mixer::decode_pcm16_wav;
use serde_json::Value;
use slate_ports::{ArkitWeightFrame, LipSyncEngine, LipSyncError, LipSyncRequest, LipSyncTrack};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;
use tokio::process::Command;

const SENSITIVE_ENV_VARS: [&str; 6] = [
    "SLATE_PROVIDER_API_KEY",
    "OPENAI_API_KEY",
    "ANTHROPIC_API_KEY",
    "GEMINI_API_KEY",
    "DEEPSEEK_API_KEY",
    "GITHUB_TOKEN",
];

/// Native Apple Silicon MLX lip-sync adapter invoking `soniqo/speech-swift`.
#[derive(Clone, Debug)]
pub struct SpeechSwiftLipSyncEngine {
    pub executable: PathBuf,
    pub timeout: Duration,
}

impl SpeechSwiftLipSyncEngine {
    pub fn new(executable: impl Into<PathBuf>) -> Self {
        Self {
            executable: executable.into(),
            timeout: Duration::from_secs(120),
        }
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }
}

/// Parse newline-delimited JSONL emitted by `speech avatar-motion`.
/// Tolerates both flat `{ "frame": 0, "jawOpen": 0.4, ... }` and nested
/// `{ "timestamp": 0.04, "blendshapes": { "jawOpen": 0.4, ... } }` schemas.
pub fn parse_avatar_motion_jsonl(
    speaker_id: &str,
    jsonl: &str,
    target_fps: u32,
) -> Result<LipSyncTrack, LipSyncError> {
    let fps = target_fps.max(1);
    let mut raw_samples: Vec<(f32, BTreeMap<String, f32>)> = Vec::new();
    for (line_idx, line) in jsonl.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let val: Value =
            serde_json::from_str(trimmed).map_err(|e| LipSyncError::ProcessFailed {
                reason: format!("invalid JSONL on line {}: {e}", line_idx + 1),
            })?;
        let Some(obj) = val.as_object() else {
            continue;
        };
        let t_sec = obj
            .get("timeSeconds")
            .or_else(|| obj.get("time"))
            .or_else(|| obj.get("timestamp"))
            .or_else(|| obj.get("time_sec"))
            .and_then(Value::as_f64)
            .map(|t| t as f32)
            .or_else(|| {
                obj.get("frame")
                    .and_then(Value::as_f64)
                    .map(|f| f as f32 / fps as f32)
            })
            .unwrap_or(line_idx as f32 / fps as f32);

        // Handle real soniqo/speech-swift Audio2Face-3D array output:
        // {"coefficients":[...169 floats...],"layout":{"skinCount":140,"tongueCount":10,"jawCount":15,"eyeCount":4},"timeSeconds":...}
        let mut weights = BTreeMap::new();
        if let Some(arr) = obj.get("coefficients").and_then(Value::as_array) {
            let vals: Vec<f32> = arr
                .iter()
                .filter_map(|v| v.as_f64().map(|n| n as f32))
                .collect();
            let layout = obj.get("layout").and_then(Value::as_object);
            let skin_n = layout
                .and_then(|l| l.get("skinCount"))
                .and_then(Value::as_u64)
                .unwrap_or(140) as usize;
            let tongue_n = layout
                .and_then(|l| l.get("tongueCount"))
                .and_then(Value::as_u64)
                .unwrap_or(10) as usize;
            let jaw_n = layout
                .and_then(|l| l.get("jawCount"))
                .and_then(Value::as_u64)
                .unwrap_or(15) as usize;

            let rms_slice = |slice: &[f32]| -> f32 {
                if slice.is_empty() {
                    return 0.0;
                }
                let s: f32 = slice.iter().map(|x| x * x).sum();
                (s / slice.len() as f32).sqrt()
            };
            let skin_end = skin_n.min(vals.len());
            let tongue_end = (skin_end + tongue_n).min(vals.len());
            let jaw_end = (tongue_end + jaw_n).min(vals.len());

            // Audio2Face-3D PCA jaw/skin/tongue magnitudes mapped smoothly to ARKit [0, 1]
            let jaw_slice = &vals[tongue_end..jaw_end];
            let tongue_slice = &vals[skin_end..tongue_end];
            let skin_slice = &vals[..skin_end];
            let jaw_raw = jaw_slice.first().copied().unwrap_or(0.0).abs();
            let jaw_energy = (rms_slice(jaw_slice) * 0.45 + jaw_raw * 0.04).clamp(0.0, 1.0);
            let skin_energy = (rms_slice(skin_slice) * 0.14).clamp(0.0, 1.0);
            let tongue_energy = (rms_slice(tongue_slice) * 0.35).clamp(0.0, 1.0);

            if jaw_energy > 0.04 {
                weights.insert("jawOpen".to_string(), (jaw_energy * 0.92).clamp(0.0, 1.0));
                weights.insert(
                    "mouthFunnel".to_string(),
                    (skin_energy * 0.45).clamp(0.0, 0.7),
                );
                weights.insert(
                    "mouthPucker".to_string(),
                    (skin_energy * 0.25).clamp(0.0, 0.5),
                );
                weights.insert(
                    "mouthUpperUpLeft".to_string(),
                    (skin_energy * 0.22).clamp(0.0, 0.5),
                );
                weights.insert(
                    "mouthUpperUpRight".to_string(),
                    (skin_energy * 0.22).clamp(0.0, 0.5),
                );
                if tongue_energy > 0.25 {
                    weights.insert(
                        "tongueOut".to_string(),
                        ((tongue_energy - 0.25) * 0.4).clamp(0.0, 0.35),
                    );
                }
            } else {
                weights.insert("mouthClose".to_string(), 0.18);
            }
        } else {
            let src_map = obj
                .get("blendshapes")
                .or_else(|| obj.get("weights"))
                .or_else(|| obj.get("coefficients"))
                .or_else(|| obj.get("arkit"))
                .and_then(Value::as_object)
                .unwrap_or(obj);

            for (k, v) in src_map {
                if matches!(
                    k.as_str(),
                    "frame"
                        | "time"
                        | "timeSeconds"
                        | "timestamp"
                        | "time_sec"
                        | "index"
                        | "layout"
                ) {
                    continue;
                }
                if let Some(num) = v.as_f64() {
                    if num.is_finite() {
                        weights.insert(k.clone(), (num as f32).clamp(0.0, 1.0));
                    }
                }
            }
        }
        raw_samples.push((t_sec.max(0.0), weights));
    }

    if raw_samples.is_empty() {
        return Ok(LipSyncTrack {
            speaker_id: speaker_id.to_string(),
            fps,
            frames: Vec::new(),
        });
    }

    let duration_sec = raw_samples.last().map(|(t, _)| *t).unwrap_or(0.0);
    let total_frames = ((duration_sec * fps as f32).ceil() as u32) + 1;
    let mut frames = Vec::with_capacity(total_frames as usize);
    let mut cursor = 0usize;
    for f in 0..total_frames {
        let target_t = f as f32 / fps as f32;
        while cursor + 1 < raw_samples.len() && raw_samples[cursor + 1].0 <= target_t {
            cursor += 1;
        }
        let next_idx = (cursor + 1).min(raw_samples.len() - 1);
        let (t0, w0) = &raw_samples[cursor];
        let (t1, w1) = &raw_samples[next_idx];
        let alpha = if next_idx == cursor || (t1 - t0).abs() < 1e-6 {
            0.0
        } else {
            ((target_t - t0) / (t1 - t0)).clamp(0.0, 1.0)
        };
        let mut weights = BTreeMap::new();
        for (k, &v0) in w0 {
            let v1 = w1.get(k).copied().unwrap_or(v0);
            let v = v0 + (v1 - v0) * alpha;
            if v > 1e-4 {
                weights.insert(k.clone(), v.clamp(0.0, 1.0));
            }
        }
        frames.push(ArkitWeightFrame { frame: f, weights });
    }

    Ok(LipSyncTrack {
        speaker_id: speaker_id.to_string(),
        fps,
        frames,
    })
}

#[allow(async_fn_in_trait)]
impl LipSyncEngine for SpeechSwiftLipSyncEngine {
    async fn extract_lip_sync(&self, req: LipSyncRequest) -> Result<LipSyncTrack, LipSyncError> {
        if req.cancellation.is_cancelled() {
            return Err(LipSyncError::Cancelled);
        }
        if !self.executable.is_file() {
            return Err(LipSyncError::Unavailable {
                reason: format!("speech binary not found at {}", self.executable.display()),
            });
        }
        let out_path = std::env::temp_dir().join(format!(
            "slate-lipsync-{}-{}.jsonl",
            std::process::id(),
            req.speaker_id
                .chars()
                .filter(|c| c.is_ascii_alphanumeric())
                .collect::<String>()
        ));

        let mut cmd = Command::new(&self.executable);
        cmd.arg("avatar-motion")
            .arg(&req.wav_path)
            .arg("--output")
            .arg(&out_path)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        for key in SENSITIVE_ENV_VARS {
            cmd.env_remove(key);
        }

        let output = tokio::time::timeout(self.timeout, cmd.output())
            .await
            .map_err(|_| LipSyncError::TimedOut)?
            .map_err(|e| LipSyncError::ProcessFailed {
                reason: format!("failed to spawn speech CLI: {e}"),
            })?;
        if !output.status.success() {
            let tail: String = String::from_utf8_lossy(&output.stderr)
                .chars()
                .take(400)
                .collect();
            let _ = std::fs::remove_file(&out_path);
            return Err(LipSyncError::ProcessFailed {
                reason: format!("speech avatar-motion exited {}: {tail}", output.status),
            });
        }
        let jsonl =
            std::fs::read_to_string(&out_path).map_err(|e| LipSyncError::ProcessFailed {
                reason: format!("missing motion.jsonl output: {e}"),
            })?;
        let _ = std::fs::remove_file(&out_path);
        parse_avatar_motion_jsonl(&req.speaker_id, &jsonl, req.fps)
    }
}

/// Deterministic offline double deriving smooth `jawOpen` / `mouthFunnel` /
/// `mouthClose` curves directly from PCM16 WAV RMS energy.
#[derive(Clone, Copy, Debug, Default)]
pub struct RecordedLipSyncEngine;

#[allow(async_fn_in_trait)]
impl LipSyncEngine for RecordedLipSyncEngine {
    async fn extract_lip_sync(&self, req: LipSyncRequest) -> Result<LipSyncTrack, LipSyncError> {
        if req.cancellation.is_cancelled() {
            return Err(LipSyncError::Cancelled);
        }
        let wav_bytes = std::fs::read(&req.wav_path).map_err(|e| LipSyncError::InvalidRequest {
            reason: format!("cannot read wav {}: {e}", req.wav_path),
        })?;
        let decoded = decode_pcm16_wav(&wav_bytes).map_err(|e| LipSyncError::InvalidRequest {
            reason: format!("invalid PCM16 WAV: {e}"),
        })?;
        let fps = req.fps.max(1);
        let ch = decoded.channels.max(1) as usize;
        let samples_per_frame = (decoded.sample_rate_hz as usize / fps as usize).max(1) * ch;
        let total_frames = (decoded.samples.len() / samples_per_frame).max(1);
        let mut frames = Vec::with_capacity(total_frames);
        for f in 0..total_frames {
            let start = f * samples_per_frame;
            let end = (start + samples_per_frame).min(decoded.samples.len());
            let slice = &decoded.samples[start..end];
            let rms = if slice.is_empty() {
                0.0
            } else {
                let sum_sq: f64 = slice.iter().map(|&s| (s as f64 / 32768.0).powi(2)).sum();
                (sum_sq / slice.len() as f64).sqrt() as f32
            };
            let energy = (rms * 4.2).clamp(0.0, 1.0);
            let mut weights = BTreeMap::new();
            if energy > 0.04 {
                weights.insert("jawOpen".to_string(), energy * 0.85);
                weights.insert("mouthFunnel".to_string(), energy * 0.25);
                weights.insert("mouthUpperUpLeft".to_string(), energy * 0.14);
                weights.insert("mouthUpperUpRight".to_string(), energy * 0.14);
            } else {
                weights.insert("mouthClose".to_string(), 0.2);
            }
            frames.push(ArkitWeightFrame {
                frame: f as u32,
                weights,
            });
        }
        Ok(LipSyncTrack {
            speaker_id: req.speaker_id,
            fps,
            frames,
        })
    }
}
