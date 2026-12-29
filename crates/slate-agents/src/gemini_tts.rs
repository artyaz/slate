//! Native Rust multi-account Google AI Studio (Gemini) TTS client with
//! OmniRoute-inspired round-robin/cooldown failover + multi-speaker timestamp
//! alignment & per-speaker WAV stem slicing.
//!
//! Uses official Gemini `generateContent` endpoints (or an optional custom
//! OmniRoute-compatible base URL). All API keys are private and redacted from
//! `Debug` and error messages.

#![forbid(unsafe_code)]

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Default official Google AI Studio Gemini API base URL.
pub const DEFAULT_GEMINI_BASE_URL: &str = "https://generativelanguage.googleapis.com/v1beta";
/// Default Gemini TTS model (configurable to `gemini-3.8-flash-tts` or newer).
pub const DEFAULT_GEMINI_TTS_MODEL: &str = "gemini-2.5-flash-preview-tts";
/// Default Gemini alignment model for timestamping multi-speaker audio.
pub const DEFAULT_GEMINI_ALIGN_MODEL: &str = "gemini-2.5-flash";
/// Default PCM sample rate returned by Gemini TTS.
pub const GEMINI_PCM_SAMPLE_RATE_HZ: u32 = 24_000;

/// One Gemini API account credential (key redacted in `Debug`).
#[derive(Clone)]
pub struct GeminiAccount {
    pub label: String,
    api_key: String,
}

impl fmt::Debug for GeminiAccount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GeminiAccount")
            .field("label", &self.label)
            .field("api_key", &"<redacted>")
            .finish()
    }
}

impl GeminiAccount {
    pub fn new(label: impl Into<String>, api_key: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            api_key: api_key.into(),
        }
    }
}

struct AccountState {
    cooldown_until: Option<Instant>,
    consecutive_failures: u32,
}

struct PoolInner {
    accounts: Vec<GeminiAccount>,
    states: Vec<AccountState>,
    cursor: usize,
}

/// Thread-safe OmniRoute-inspired multi-account router with round-robin
/// selection and exponential cooldown failover on HTTP 429 / 503 / quota errors.
#[derive(Clone)]
pub struct GeminiAccountPool {
    inner: Arc<Mutex<PoolInner>>,
}

impl fmt::Debug for GeminiAccountPool {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let len = self.inner.lock().map(|g| g.accounts.len()).unwrap_or(0);
        f.debug_struct("GeminiAccountPool")
            .field("account_count", &len)
            .finish()
    }
}

impl GeminiAccountPool {
    pub fn new(accounts: Vec<GeminiAccount>) -> Self {
        let n = accounts.len();
        let states = (0..n)
            .map(|_| AccountState {
                cooldown_until: None,
                consecutive_failures: 0,
            })
            .collect();
        Self {
            inner: Arc::new(Mutex::new(PoolInner {
                accounts,
                states,
                cursor: 0,
            })),
        }
    }

    pub fn from_keys(keys: &[String]) -> Self {
        let accounts = keys
            .iter()
            .filter(|k| !k.trim().is_empty())
            .enumerate()
            .map(|(i, k)| GeminiAccount::new(format!("account-{}", i + 1), k.trim()))
            .collect();
        Self::new(accounts)
    }

    pub fn len(&self) -> usize {
        self.inner.lock().map(|g| g.accounts.len()).unwrap_or(0)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Select the next available account (skipping accounts in cooldown unless all are cooling down).
    fn next_account(&self) -> Option<(usize, String, String)> {
        let mut guard = self.inner.lock().ok()?;
        let n = guard.accounts.len();
        if n == 0 {
            return None;
        }
        let now = Instant::now();
        for offset in 0..n {
            let idx = (guard.cursor + offset) % n;
            let cooling = guard.states[idx]
                .cooldown_until
                .is_some_and(|until| until > now);
            if !cooling {
                guard.cursor = (idx + 1) % n;
                let a = &guard.accounts[idx];
                return Some((idx, a.label.clone(), a.api_key.clone()));
            }
        }
        // Fallback: pick account whose cooldown expires soonest.
        let idx = guard
            .states
            .iter()
            .enumerate()
            .min_by_key(|(_, s)| s.cooldown_until)
            .map(|(i, _)| i)
            .unwrap_or(0);
        guard.cursor = (idx + 1) % n;
        let a = &guard.accounts[idx];
        Some((idx, a.label.clone(), a.api_key.clone()))
    }

    fn report_success(&self, idx: usize) {
        if let Ok(mut guard) = self.inner.lock() {
            if let Some(st) = guard.states.get_mut(idx) {
                st.consecutive_failures = 0;
                st.cooldown_until = None;
            }
        }
    }

    fn report_rate_limited(&self, idx: usize) {
        if let Ok(mut guard) = self.inner.lock() {
            if let Some(st) = guard.states.get_mut(idx) {
                st.consecutive_failures = st.consecutive_failures.saturating_add(1);
                let secs = (2u64 << st.consecutive_failures.min(5)).min(120);
                st.cooldown_until = Some(Instant::now() + Duration::from_secs(secs));
            }
        }
    }
}

/// Speaker voice assignment for multi-speaker Gemini TTS synthesis.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpeakerVoice {
    pub speaker_id: String,
    pub voice_name: String,
}

/// One script dialogue turn handed to Gemini TTS.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DialogueTurn {
    pub speaker_id: String,
    pub text: String,
    #[serde(default)]
    pub delivery: String,
}

/// Multi-speaker expressive synthesis request.
#[derive(Clone, Debug)]
pub struct MultiSpeakerTtsRequest {
    pub style_direction: String,
    pub speakers: Vec<SpeakerVoice>,
    pub turns: Vec<DialogueTurn>,
    pub model: Option<String>,
}

/// Raw synthesized audio clip as mono 16-bit PCM WAV bytes.
#[derive(Clone, Debug)]
pub struct SynthesizedDialogueWav {
    pub wav_bytes: Vec<u8>,
    pub sample_rate_hz: u32,
    pub duration_ms: u64,
    pub account_used: String,
    pub model_used: String,
}

/// Timestamped speaker segment extracted from a multi-speaker WAV.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlignedSpeakerTurn {
    pub turn_index: usize,
    pub speaker_id: String,
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: String,
}

/// Error returned by [`GeminiTtsClient`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GeminiTtsError {
    NoAccountsConfigured,
    Http { status: u16, message: String },
    Decode { message: String },
    Transport { message: String },
}

impl fmt::Display for GeminiTtsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoAccountsConfigured => write!(f, "no Gemini API accounts configured"),
            Self::Http { status, message } => write!(f, "Gemini HTTP {status}: {message}"),
            Self::Decode { message } => write!(f, "Gemini decode error: {message}"),
            Self::Transport { message } => write!(f, "Gemini transport error: {message}"),
        }
    }
}
impl std::error::Error for GeminiTtsError {}

/// Native Rust client for multi-speaker Gemini TTS and timestamp alignment.
#[derive(Clone, Debug)]
pub struct GeminiTtsClient {
    pub base_url: String,
    pub tts_model: String,
    pub align_model: String,
    pub pool: GeminiAccountPool,
    client: reqwest::Client,
}

impl GeminiTtsClient {
    pub fn new(pool: GeminiAccountPool) -> Result<Self, GeminiTtsError> {
        Self::with_endpoint(DEFAULT_GEMINI_BASE_URL, pool)
    }

    pub fn with_endpoint(
        base_url: impl Into<String>,
        pool: GeminiAccountPool,
    ) -> Result<Self, GeminiTtsError> {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(300))
            .build()
            .map_err(|e| GeminiTtsError::Transport {
                message: e.to_string(),
            })?;
        Ok(Self {
            base_url: base_url.into().trim_end_matches('/').to_string(),
            tts_model: DEFAULT_GEMINI_TTS_MODEL.to_string(),
            align_model: DEFAULT_GEMINI_ALIGN_MODEL.to_string(),
            pool,
            client,
        })
    }

    pub fn with_tts_model(mut self, model: impl Into<String>) -> Self {
        let m = model.into();
        if !m.trim().is_empty() {
            self.tts_model = m;
        }
        self
    }

    pub fn with_align_model(mut self, model: impl Into<String>) -> Self {
        let m = model.into();
        if !m.trim().is_empty() {
            self.align_model = m;
        }
        self
    }

    async fn post_with_failover(
        &self,
        model: &str,
        body: &Value,
    ) -> Result<(Value, String), GeminiTtsError> {
        let attempts = self.pool.len().max(1);
        let mut last_err = GeminiTtsError::NoAccountsConfigured;
        for _ in 0..attempts {
            let Some((idx, label, api_key)) = self.pool.next_account() else {
                return Err(GeminiTtsError::NoAccountsConfigured);
            };
            let url = format!("{}/models/{model}:generateContent", self.base_url);
            let resp = self
                .client
                .post(&url)
                .header("x-goog-api-key", &api_key)
                .json(body)
                .send()
                .await;
            let resp = match resp {
                Ok(r) => r,
                Err(e) => {
                    self.pool.report_rate_limited(idx);
                    last_err = GeminiTtsError::Transport {
                        message: e.to_string(),
                    };
                    continue;
                }
            };
            let status = resp.status().as_u16();
            let raw = resp.text().await.unwrap_or_default();
            if status == 429 || status == 503 || status == 500 || status == 504 {
                self.pool.report_rate_limited(idx);
                last_err = GeminiTtsError::Http {
                    status,
                    message: raw.chars().take(240).collect(),
                };
                continue;
            }
            if !(200..300).contains(&status) {
                return Err(GeminiTtsError::Http {
                    status,
                    message: raw.chars().take(240).collect(),
                });
            }
            let parsed: Value = serde_json::from_str(&raw).map_err(|e| GeminiTtsError::Decode {
                message: format!("invalid JSON: {e}"),
            })?;
            self.pool.report_success(idx);
            return Ok((parsed, label));
        }
        Err(last_err)
    }

    /// Synthesize a natural multi-speaker (or single-speaker) studio dialogue WAV.
    pub async fn synthesize_dialogue(
        &self,
        req: &MultiSpeakerTtsRequest,
    ) -> Result<SynthesizedDialogueWav, GeminiTtsError> {
        let model = req.model.as_deref().unwrap_or(&self.tts_model);
        let mut script = String::new();
        if !req.style_direction.trim().is_empty() {
            script.push_str(req.style_direction.trim());
            script.push_str("\n\n");
        }
        for turn in &req.turns {
            if turn.delivery.trim().is_empty() {
                script.push_str(&format!("{}: {}\n", turn.speaker_id, turn.text));
            } else {
                script.push_str(&format!(
                    "{} ({}): {}\n",
                    turn.speaker_id, turn.delivery, turn.text
                ));
            }
        }

        let speech_config = if req.speakers.len() >= 2 {
            let speaker_cfgs: Vec<Value> = req
                .speakers
                .iter()
                .map(|s| {
                    json!({
                        "speaker": s.speaker_id,
                        "voiceConfig": {
                            "prebuiltVoiceConfig": { "voiceName": s.voice_name }
                        }
                    })
                })
                .collect();
            json!({
                "multiSpeakerVoiceConfig": { "speakerVoiceConfigs": speaker_cfgs }
            })
        } else {
            let vname = req
                .speakers
                .first()
                .map(|s| s.voice_name.as_str())
                .unwrap_or("Kore");
            json!({
                "voiceConfig": {
                    "prebuiltVoiceConfig": { "voiceName": vname }
                }
            })
        };

        let body = json!({
            "contents": [{ "parts": [{ "text": script }] }],
            "generationConfig": {
                "responseModalities": ["AUDIO"],
                "speechConfig": speech_config
            }
        });

        let (parsed, account_used) = self.post_with_failover(model, &body).await?;
        let b64 = parsed["candidates"][0]["content"]["parts"][0]["inlineData"]["data"]
            .as_str()
            .ok_or_else(|| GeminiTtsError::Decode {
                message: "response missing inlineData.data audio payload".to_string(),
            })?;
        let raw_bytes = base64::engine::general_purpose::STANDARD
            .decode(b64)
            .map_err(|e| GeminiTtsError::Decode {
                message: format!("invalid base64 audio: {e}"),
            })?;

        // Accept either raw RIFF WAV or raw PCM16LE mono at 24 kHz
        let (wav_bytes, sr, dur_ms) = if raw_bytes.starts_with(b"RIFF") {
            let (samples, sr) = decode_mono_pcm16_wav(&raw_bytes)?;
            let dur = samples.len() as u64 * 1000 / u64::from(sr.max(1));
            (raw_bytes, sr, dur)
        } else {
            let sample_count = raw_bytes.len() / 2;
            let mut samples = Vec::with_capacity(sample_count);
            for chunk in raw_bytes.as_chunks::<2>().0 {
                samples.push(i16::from_le_bytes(*chunk));
            }
            let dur = samples.len() as u64 * 1000 / u64::from(GEMINI_PCM_SAMPLE_RATE_HZ);
            let wav = encode_mono_pcm16_wav(&samples, GEMINI_PCM_SAMPLE_RATE_HZ);
            (wav, GEMINI_PCM_SAMPLE_RATE_HZ, dur)
        };

        Ok(SynthesizedDialogueWav {
            wav_bytes,
            sample_rate_hz: sr,
            duration_ms: dur_ms,
            account_used,
            model_used: model.to_string(),
        })
    }

    /// Ask Gemini to timestamp every speaker turn inside a multi-speaker WAV so
    /// Rust can slice clean per-speaker stems for `speech avatar-motion`.
    pub async fn align_multispeaker_wav(
        &self,
        wav_bytes: &[u8],
        duration_ms: u64,
        turns: &[DialogueTurn],
    ) -> Result<Vec<AlignedSpeakerTurn>, GeminiTtsError> {
        if turns.is_empty() {
            return Ok(Vec::new());
        }
        let b64 = base64::engine::general_purpose::STANDARD.encode(wav_bytes);
        let turns_json = serde_json::to_string(turns).unwrap_or_else(|_| "[]".to_string());
        let prompt = format!(
            "Listen to this {duration_ms}ms dialogue WAV and align each script turn to exact millisecond timestamps.\n\
             Return ONLY a JSON array: [{{\"turn_index\":0,\"speaker_id\":\"...\",\"start_ms\":0,\"end_ms\":1200,\"text\":\"...\"}}].\n\
             Script turns: {turns_json}"
        );
        let body = json!({
            "contents": [{
                "parts": [
                    { "inlineData": { "mimeType": "audio/wav", "data": b64 } },
                    { "text": prompt }
                ]
            }],
            "generationConfig": { "responseMimeType": "application/json" }
        });
        let (parsed, _) = self.post_with_failover(&self.align_model, &body).await?;
        let text = parsed["candidates"][0]["content"]["parts"][0]["text"]
            .as_str()
            .unwrap_or("[]");
        let cleaned = text
            .trim()
            .trim_start_matches("```json")
            .trim_start_matches("```")
            .trim_end_matches("```")
            .trim();
        let raw_turns: Vec<AlignedSpeakerTurn> =
            serde_json::from_str(cleaned).map_err(|e| GeminiTtsError::Decode {
                message: format!("invalid alignment JSON: {e}"),
            })?;
        Ok(sanitize_aligned_turns(raw_turns, duration_ms))
    }
}

/// Ensure timestamps are finite, monotonic, and clamped to `[0, duration_ms]`.
pub fn sanitize_aligned_turns(
    mut turns: Vec<AlignedSpeakerTurn>,
    duration_ms: u64,
) -> Vec<AlignedSpeakerTurn> {
    turns.sort_by_key(|t| (t.start_ms, t.turn_index));
    let mut cursor = 0u64;
    for t in &mut turns {
        t.start_ms = t.start_ms.clamp(cursor, duration_ms);
        t.end_ms = t.end_ms.clamp(t.start_ms, duration_ms);
        cursor = t.end_ms;
    }
    turns
}

/// Slice a multi-speaker mono PCM16 WAV into one full-timeline WAV stem per
/// speaker (preserving exact silence elsewhere + 15 ms cosine fade-in/out).
pub fn slice_speaker_stems(
    wav_bytes: &[u8],
    aligned_turns: &[AlignedSpeakerTurn],
) -> Result<BTreeMap<String, Vec<u8>>, GeminiTtsError> {
    let (samples, sr) = decode_mono_pcm16_wav(wav_bytes)?;
    let total = samples.len();
    let fade_samples = ((sr as f64) * 0.015).round() as usize;

    let mut per_speaker: BTreeMap<String, Vec<i16>> = BTreeMap::new();
    for turn in aligned_turns {
        let stem = per_speaker
            .entry(turn.speaker_id.clone())
            .or_insert_with(|| vec![0i16; total]);
        let s_idx = ((turn.start_ms as f64 * sr as f64) / 1000.0).round() as usize;
        let e_idx = ((turn.end_ms as f64 * sr as f64) / 1000.0).round() as usize;
        let s = s_idx.min(total);
        let e = e_idx.min(total);
        let seg_len = e.saturating_sub(s);
        for i in 0..seg_len {
            let mut gain = 1.0f64;
            if fade_samples > 0 {
                if i < fade_samples {
                    gain =
                        0.5 * (1.0 - (std::f64::consts::PI * i as f64 / fade_samples as f64).cos());
                } else if i + fade_samples > seg_len {
                    let rem = seg_len - i;
                    gain = 0.5
                        * (1.0 - (std::f64::consts::PI * rem as f64 / fade_samples as f64).cos());
                }
            }
            let val = (samples[s + i] as f64 * gain)
                .round()
                .clamp(-32768.0, 32767.0) as i16;
            stem[s + i] = val;
        }
    }

    Ok(per_speaker
        .into_iter()
        .map(|(spk, pcm)| (spk, encode_mono_pcm16_wav(&pcm, sr)))
        .collect())
}

/// Encode mono 16-bit PCM samples as a canonical RIFF WAV byte buffer.
pub fn encode_mono_pcm16_wav(samples: &[i16], sample_rate_hz: u32) -> Vec<u8> {
    let data_bytes = (samples.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + data_bytes as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes()); // PCM fmt chunk size
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM format
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&sample_rate_hz.to_le_bytes());
    out.extend_from_slice(&(sample_rate_hz * 2).to_le_bytes()); // byte rate
    out.extend_from_slice(&2u16.to_le_bytes()); // block align
    out.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());
    for &s in samples {
        out.extend_from_slice(&s.to_le_bytes());
    }
    out
}

/// Minimal mono PCM16 RIFF WAV decoder.
pub fn decode_mono_pcm16_wav(bytes: &[u8]) -> Result<(Vec<i16>, u32), GeminiTtsError> {
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(GeminiTtsError::Decode {
            message: "not a RIFF WAVE file".to_string(),
        });
    }
    let mut pos = 12usize;
    let mut sample_rate = GEMINI_PCM_SAMPLE_RATE_HZ;
    let mut data_slice: Option<&[u8]> = None;
    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let sz = u32::from_le_bytes([
            bytes[pos + 4],
            bytes[pos + 5],
            bytes[pos + 6],
            bytes[pos + 7],
        ]) as usize;
        pos += 8;
        if pos + sz > bytes.len() {
            break;
        }
        if id == b"fmt " && sz >= 16 {
            sample_rate = u32::from_le_bytes([
                bytes[pos + 4],
                bytes[pos + 5],
                bytes[pos + 6],
                bytes[pos + 7],
            ]);
        } else if id == b"data" {
            data_slice = Some(&bytes[pos..pos + sz]);
            break;
        }
        pos += sz + (sz % 2);
    }
    let data = data_slice.ok_or_else(|| GeminiTtsError::Decode {
        message: "WAV missing data chunk".to_string(),
    })?;
    let mut samples = Vec::with_capacity(data.len() / 2);
    for ch in data.as_chunks::<2>().0 {
        samples.push(i16::from_le_bytes(*ch));
    }
    Ok((samples, sample_rate))
}
