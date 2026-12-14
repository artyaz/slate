//! Layered PCM WAV mixer: dialogue, narration, effects, ambience and
//! music on one deterministic timeline (SLA-82).
//!
//! [`PcmSoundMixer`] reads mono/stereo 16-bit PCM WAV clips through an
//! `ArtifactStore` under a run's `ReadAuthorization`, places each clip
//! at the exact sample derived from its frame (`floor(start_frame *
//! sample_rate / fps)`, in `u128` arithmetic so there is zero drift),
//! applies per-cue gain in dB, sidechain-ducks background tracks while
//! speech is active, and renders the full timeline `[0, total_frames)`:
//! even a silent-action story (no dialogue or narration, only ambience
//! and effects such as the Last Drop bead contact at frame 228) keeps a
//! full-length soundtrack instead of ending at the last cue.
//!
//! The summed mix passes a deterministic peak limiter targeting at
//! most `-1.0 dBFS`, so no output sample ever reaches full scale: hot
//! overlapping layers are scaled down, never clipped or wrapped. Real
//! [`MixMetrics`] (measured post-limiter peak, clipped-sample count,
//! speech-to-background SNR) are returned with the stored
//! `audio/wav` artifact.
//!
//! The layered API ([`SoundMixer::mix_layered`]) is primary. The port
//! [`SoundEngine::mix`] path maps the older `MixRequest` cues onto it:
//! the port carries no track kind, so cues are treated as dialogue when
//! `has_speech` is set and as effects/ambience (silent-story allowed)
//! otherwise, and `gain_milli` is a linear gain in thousandths
//! (`1000` = unity).

use slate_domain::*;
use slate_ports::*;
use std::collections::HashMap;

/// Output sample rate used unless a [`MixerConfig`] overrides it.
pub const DEFAULT_SAMPLE_RATE_HZ: u32 = 48_000;
/// Output channel count used unless a [`MixerConfig`] overrides it
/// (stereo, matching the Last Drop cue sheet).
pub const DEFAULT_OUTPUT_CHANNELS: u16 = 2;
/// Default ceiling on one input clip artifact (128 MiB): a full
/// 300-second stereo clip at 48 kHz is about 115 MiB.
pub const DEFAULT_MAX_CLIP_BYTES: u64 = 128 * 1024 * 1024;
/// Default ceiling on the aggregate declared clip size (512 MiB).
pub const DEFAULT_MAX_MIX_INPUT_BYTES: u64 = 512 * 1024 * 1024;
/// Lowest accepted source/output sample rate in Hz. Rates below this
/// (a crafted 1 Hz WAV would otherwise resample to an enormous
/// allocation) or above the ceiling are rejected before resampling.
pub const MIN_SAMPLE_RATE_HZ: u32 = 8_000;
/// Highest accepted source/output sample rate in Hz.
pub const MAX_SAMPLE_RATE_HZ: u32 = 192_000;
/// Default ceiling on the number of cues in one mix request.
pub const DEFAULT_MAX_CUES: usize = 1_024;
/// Default ceiling on resampled frames (per channel) for one clip:
/// 300 s at the default 48 kHz output rate. The effective bound at
/// mix time is the smaller of this value and 300 s at the configured
/// output rate, and it is enforced (with checked `u128` arithmetic)
/// before the resampled buffer is allocated.
pub const DEFAULT_MAX_RESAMPLED_SAMPLES: u64 = 300 * DEFAULT_SAMPLE_RATE_HZ as u64;
/// Longest resampled clip accepted, in seconds at the output rate.
pub const MAX_RESAMPLED_SECONDS: u64 = 300;
/// Default speech-attack ramp for ducking, in milliseconds.
pub const DEFAULT_ATTACK_MS: u32 = 30;
/// Default ducking release ramp after speech ends, in milliseconds.
pub const DEFAULT_RELEASE_MS: u32 = 150;
/// Default ducking attenuation applied to `Music` during speech.
pub const DEFAULT_MUSIC_DUCK_DB: f64 = -12.0;
/// Default ducking attenuation applied to `Ambience` during speech.
pub const DEFAULT_AMBIENCE_DUCK_DB: f64 = -8.0;
/// Default ducking attenuation applied to `Sfx` during speech: none,
/// so cue transients such as the bead contact stay crisp.
pub const DEFAULT_SFX_DUCK_DB: f64 = 0.0;
/// Default true-peak ceiling, in dBFS.
pub const DEFAULT_CEILING_DBFS: f64 = -1.0;
/// Producing stage recorded on the mixed artifact.
pub const MIX_STAGE: &str = "pcm-mix";

/// Speech level (linear, post-gain) above which a sample counts as
/// speech activity for the ducking envelope (about -60 dBFS).
const SPEECH_ACTIVITY_THRESHOLD: f32 = 0.001;
/// Bounds for one cue's gain in dB.
const MIN_GAIN_DB: f64 = -96.0;
const MAX_GAIN_DB: f64 = 24.0;

fn mix_failed(reason: String) -> SoundError {
    SoundError::MixFailed { reason }
}

/// One layer of the mix. `Dialogue` and `Narration` are speech: they
/// drive the ducking sidechain and are never ducked themselves.
/// `Music` and `Ambience` are ducked during speech; `Sfx` is passed
/// through unless a config ducks it lightly.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TrackKind {
    Dialogue,
    Narration,
    Sfx,
    Ambience,
    Music,
}
impl TrackKind {
    /// Whether this track counts as speech for ducking and for the
    /// silent-story rule.
    pub fn is_speech(self) -> bool {
        matches!(self, Self::Dialogue | Self::Narration)
    }
}

/// Mixer configuration: output format, byte bounds, ducking ramps and
/// attenuation, and the limiter ceiling. Validated at mix time before
/// any artifact is read: overrides must keep the sample rate in
/// `[8000, 192000]`, channels in `{1, 2}`, ramps positive and at most
/// 5000 ms, duck attenuation in `[-60, 0]` dB, gains finite, and the
/// ceiling at or below `-0.1 dBFS`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MixerConfig {
    pub sample_rate_hz: u32,
    pub channels: u16,
    pub max_clip_bytes: u64,
    pub max_total_input_bytes: u64,
    /// Maximum number of cues accepted in a single mix request.
    pub max_cues: usize,
    /// Maximum resampled frames (per channel) produced for one clip,
    /// enforced before the resampled buffer is allocated. The
    /// effective bound is also capped at 300 s at the output rate.
    pub max_resampled_samples: u64,
    pub attack_ms: u32,
    pub release_ms: u32,
    pub music_duck_db: f64,
    pub ambience_duck_db: f64,
    pub sfx_duck_db: f64,
    pub ceiling_dbfs: f64,
}
impl Default for MixerConfig {
    fn default() -> Self {
        Self {
            sample_rate_hz: DEFAULT_SAMPLE_RATE_HZ,
            channels: DEFAULT_OUTPUT_CHANNELS,
            max_clip_bytes: DEFAULT_MAX_CLIP_BYTES,
            max_total_input_bytes: DEFAULT_MAX_MIX_INPUT_BYTES,
            max_cues: DEFAULT_MAX_CUES,
            max_resampled_samples: DEFAULT_MAX_RESAMPLED_SAMPLES,
            attack_ms: DEFAULT_ATTACK_MS,
            release_ms: DEFAULT_RELEASE_MS,
            music_duck_db: DEFAULT_MUSIC_DUCK_DB,
            ambience_duck_db: DEFAULT_AMBIENCE_DUCK_DB,
            sfx_duck_db: DEFAULT_SFX_DUCK_DB,
            ceiling_dbfs: DEFAULT_CEILING_DBFS,
        }
    }
}
impl MixerConfig {
    /// Ducking attenuation (dB, `<= 0`) for one track kind.
    pub fn duck_db_for(&self, track: TrackKind) -> f64 {
        match track {
            TrackKind::Music => self.music_duck_db,
            TrackKind::Ambience => self.ambience_duck_db,
            TrackKind::Sfx => self.sfx_duck_db,
            TrackKind::Dialogue | TrackKind::Narration => 0.0,
        }
    }
    fn validate(&self) -> Result<(), SoundError> {
        if !(8_000..=192_000).contains(&self.sample_rate_hz) {
            return Err(mix_failed(format!(
                "sample_rate_hz {} outside [8000, 192000]",
                self.sample_rate_hz
            )));
        }
        if self.channels != 1 && self.channels != 2 {
            return Err(mix_failed(format!(
                "output channels must be 1 or 2, got {}",
                self.channels
            )));
        }
        if self.max_clip_bytes == 0 || self.max_total_input_bytes == 0 {
            return Err(mix_failed("clip byte bounds must be positive".to_string()));
        }
        if self.max_cues == 0 {
            return Err(mix_failed("max_cues must be positive".to_string()));
        }
        if self.max_resampled_samples == 0 {
            return Err(mix_failed(
                "max_resampled_samples must be positive".to_string(),
            ));
        }
        // The absolute cap on the configured bound is 300 s at the
        // maximum sample rate; the effective per-mix bound (also
        // 300 s at the output rate) is applied in `normalize_clip`.
        let absolute_cap = u128::from(MAX_RESAMPLED_SECONDS) * u128::from(MAX_SAMPLE_RATE_HZ);
        if u128::from(self.max_resampled_samples) > absolute_cap {
            return Err(mix_failed(format!(
                "max_resampled_samples {} exceeds 300s at {} Hz ({absolute_cap})",
                self.max_resampled_samples, MAX_SAMPLE_RATE_HZ
            )));
        }
        if self.attack_ms == 0 || self.attack_ms > 5_000 {
            return Err(mix_failed(format!(
                "attack_ms {} outside (0, 5000]",
                self.attack_ms
            )));
        }
        if self.release_ms == 0 || self.release_ms > 5_000 {
            return Err(mix_failed(format!(
                "release_ms {} outside (0, 5000]",
                self.release_ms
            )));
        }
        for (name, duck) in [
            ("music_duck_db", self.music_duck_db),
            ("ambience_duck_db", self.ambience_duck_db),
            ("sfx_duck_db", self.sfx_duck_db),
        ] {
            if !duck.is_finite() || !(-60.0..=0.0).contains(&duck) {
                return Err(mix_failed(format!(
                    "{name} {duck} outside [-60, 0] dB or non-finite"
                )));
            }
        }
        if !self.ceiling_dbfs.is_finite() || self.ceiling_dbfs > -0.1 || self.ceiling_dbfs < -24.0 {
            return Err(mix_failed(format!(
                "ceiling_dbfs {} outside [-24, -0.1] or non-finite",
                self.ceiling_dbfs
            )));
        }
        Ok(())
    }
}

/// One placed clip: a WAV artifact, its track, the frame it starts on,
/// and its gain in dB (`gain_db = 0` is unity). Gains must be finite
/// and within `[-96, +24]` dB; NaN and infinite gains are rejected.
#[derive(Clone, Debug, PartialEq)]
pub struct AudioCuePlacement {
    pub clip: ArtifactRef,
    pub track: TrackKind,
    pub start_frame: u32,
    pub gain_db: f64,
}
impl AudioCuePlacement {
    pub fn new(
        clip: ArtifactRef,
        track: TrackKind,
        start_frame: u32,
        gain_db: f64,
    ) -> Result<Self, SoundError> {
        validate_gain_db(gain_db)?;
        Ok(Self {
            clip,
            track,
            start_frame,
            gain_db,
        })
    }
}

fn validate_gain_db(gain_db: f64) -> Result<(), SoundError> {
    if !gain_db.is_finite() {
        return Err(mix_failed(format!("cue gain_db is non-finite: {gain_db}")));
    }
    if gain_db < MIN_GAIN_DB || gain_db > MAX_GAIN_DB {
        return Err(mix_failed(format!(
            "cue gain_db {gain_db} outside [{MIN_GAIN_DB}, {MAX_GAIN_DB}]"
        )));
    }
    Ok(())
}

/// Convert a gain in dB to a linear amplitude factor (`10^(db/20)`).
pub fn db_to_linear(gain_db: f64) -> f64 {
    10f64.powf(gain_db / 20.0)
}

/// Layered mix request. `timeline` frames are absolute: a cue's
/// `start_frame` must lie in `[timeline.start(), timeline.end())` and
/// its sample offset is `floor((start_frame - timeline.start()) *
/// sample_rate / fps)`; for the usual zero-based timeline that is
/// exactly `floor(start_frame * sample_rate / fps)`. Total duration is
/// capped at 300 seconds (`len <= fps * 300`, exact integer check).
/// With `allow_silent_story`, a cue list with no speech still renders
/// the full timeline; without it, a speech-less mix is rejected with
/// [`SoundError::SilentMixRejected`].
#[derive(Clone, Debug)]
pub struct LayeredMixRequest {
    pub request_key: RequestKey,
    /// Run authorization for reads/writes; `None` reads project-wide
    /// grants only (the `SoundEngine::mix` port path).
    pub run_id: Option<RunId>,
    pub cues: Vec<AudioCuePlacement>,
    pub timeline: FrameRange,
    pub fps: Fps,
    pub allow_silent_story: bool,
    pub cancellation: CancellationToken,
}

/// Measured properties of one rendered mix, taken from the final
/// (post-limiter, post-quantization) samples.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MixMetrics {
    /// Output sample rate in Hz.
    pub sample_rate: u32,
    /// Output channel count (1 or 2).
    pub channels: u16,
    /// Samples per channel (`floor(total_frames * sample_rate / fps)`).
    pub total_samples: usize,
    /// Duration in whole milliseconds.
    pub duration_ms: u64,
    /// Peak level in dBFS (`-inf` for digital silence).
    pub peak_dbfs: f64,
    /// Peak linear amplitude; at most the configured ceiling
    /// (`10^(-1/20) ~= 0.891` by default), never `>= 1.0`.
    pub peak_linear: f64,
    /// Output samples at full scale (`+-32767`) after limiting: zero
    /// by construction, because the ceiling is below 0 dBFS.
    pub clipped_samples: usize,
    /// Whether any background track was ducked during speech.
    pub ducking_applied: bool,
    /// Speech-to-background power ratio in dB over speech-active
    /// samples (`+inf` when the ducked background is silent,
    /// `-inf` when there is no speech).
    pub speech_snr_db: f64,
}

/// Successful layered mix: the stored `audio/wav` artifact, the full
/// timeline length it covers, and its measured metrics.
#[derive(Clone, Debug)]
pub struct LayeredMixResult {
    pub artifact_ref: ArtifactRef,
    pub duration_frames: u32,
    pub metrics: MixMetrics,
}

/// Rich layered mixing port implemented by [`PcmSoundMixer`].
#[allow(async_fn_in_trait)]
pub trait SoundMixer: Send + Sync {
    async fn mix_layered(&self, request: LayeredMixRequest)
        -> Result<LayeredMixResult, SoundError>;
}

/// Exact sample offset for a frame: `floor(frame * sample_rate / fps)`
/// in `u128` arithmetic (zero drift at any frame/rate combination).
pub fn frame_to_sample(start_frame: u32, fps: Fps, sample_rate_hz: u32) -> u64 {
    let samples = u128::from(start_frame) * u128::from(sample_rate_hz) / u128::from(fps.value());
    u64::try_from(samples).unwrap_or(u64::MAX)
}

/// A decoded 16-bit PCM WAV: interleaved `i16` samples.
#[derive(Clone, Debug, PartialEq)]
pub struct DecodedWav {
    pub sample_rate_hz: u32,
    pub channels: u16,
    pub samples: Vec<i16>,
}
impl DecodedWav {
    /// Frames (samples per channel) in the clip.
    pub fn frames(&self) -> usize {
        if self.channels == 0 {
            0
        } else {
            self.samples.len() / usize::from(self.channels)
        }
    }
}

fn invalid_wav(reason: String) -> SoundError {
    mix_failed(format!("invalid WAV artifact: {reason}"))
}

fn u16_le(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([bytes[at], bytes[at + 1]])
}
fn u32_le(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

/// Strictly decode a mono/stereo 16-bit PCM WAV. Rejects truncated or
/// malformed RIFF headers, non-PCM formats, channel counts other than
/// 1 or 2, bit depths other than 16, missing `fmt `/`data` chunks,
/// chunk sizes that run past the declared RIFF bound (`8 + riff_size`),
/// sample rates outside `[8000, 192000]` Hz, odd data lengths, and
/// empty payloads. Unknown chunks (with odd-size padding) are
/// skipped, and bytes past the declared RIFF bound are never parsed.
pub fn decode_pcm16_wav(bytes: &[u8]) -> Result<DecodedWav, SoundError> {
    if bytes.len() < 12 {
        return Err(invalid_wav(format!(
            "truncated RIFF header ({} bytes)",
            bytes.len()
        )));
    }
    if &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(invalid_wav("missing RIFF/WAVE signature".to_string()));
    }
    let riff_size = u64::from(u32_le(bytes, 4));
    if riff_size.saturating_add(8) > bytes.len() as u64 {
        return Err(invalid_wav(format!(
            "RIFF size {riff_size} exceeds buffer of {} bytes",
            bytes.len()
        )));
    }
    // Bound chunk scanning strictly to the declared RIFF span
    // (`8 + riff_size`): trailing bytes past that boundary are never
    // parsed as chunks, even when the buffer is longer.
    let riff_end = usize::try_from(
        riff_size
            .checked_add(8)
            .ok_or_else(|| invalid_wav("RIFF size overflow".to_string()))?,
    )
    .map_err(|_| invalid_wav("RIFF size overflow".to_string()))?;
    if riff_end < 12 {
        return Err(invalid_wav(format!(
            "RIFF size {riff_size} is too small for a WAVE header"
        )));
    }
    let riff = &bytes[..riff_end];
    let mut fmt: Option<(u16, u32, u16)> = None;
    let mut data: Option<&[u8]> = None;
    let mut offset = 12usize;
    while offset + 8 <= riff.len() {
        let id = &riff[offset..offset + 4];
        let size = u32_le(riff, offset + 4) as usize;
        let start = offset + 8;
        let end = start
            .checked_add(size)
            .ok_or_else(|| invalid_wav("chunk size overflow".to_string()))?;
        if end > riff.len() {
            return Err(invalid_wav(format!(
                "chunk {:?} size {size} runs past RIFF bound ({riff_end} bytes)",
                String::from_utf8_lossy(id)
            )));
        }
        match id {
            b"fmt " => {
                if size < 16 {
                    return Err(invalid_wav(format!("fmt chunk too small ({size} bytes)")));
                }
                let format = u16_le(riff, start);
                let channels = u16_le(riff, start + 2);
                let sample_rate = u32_le(riff, start + 4);
                let block_align = u16_le(riff, start + 12);
                let bits = u16_le(riff, start + 14);
                if format != 1 {
                    return Err(invalid_wav(format!(
                        "unsupported audio format {format} (need PCM=1)"
                    )));
                }
                if channels != 1 && channels != 2 {
                    return Err(invalid_wav(format!(
                        "unsupported channel count {channels} (need 1 or 2)"
                    )));
                }
                if !(MIN_SAMPLE_RATE_HZ..=MAX_SAMPLE_RATE_HZ).contains(&sample_rate) {
                    return Err(invalid_wav(format!(
                        "sample rate {sample_rate} outside [{MIN_SAMPLE_RATE_HZ}, {MAX_SAMPLE_RATE_HZ}] Hz"
                    )));
                }
                if bits != 16 {
                    return Err(invalid_wav(format!(
                        "unsupported bit depth {bits} (need 16-bit PCM)"
                    )));
                }
                if block_align != channels * 2 {
                    return Err(invalid_wav(format!(
                        "block align {block_align} disagrees with {channels} channels x 16 bits"
                    )));
                }
                fmt = Some((channels, sample_rate, 16));
            }
            b"data" => {
                if fmt.is_none() {
                    return Err(invalid_wav("data chunk precedes fmt chunk".to_string()));
                }
                if data.is_none() {
                    data = Some(&riff[start..end]);
                }
            }
            _ => {}
        }
        // Chunks are word-aligned: odd sizes carry one pad byte.
        offset = end + (size % 2);
    }
    let (channels, sample_rate_hz, _) =
        fmt.ok_or_else(|| invalid_wav("missing fmt chunk".to_string()))?;
    let data = data.ok_or_else(|| invalid_wav("missing data chunk".to_string()))?;
    let frame_bytes = usize::from(channels) * 2;
    if data.len() % frame_bytes != 0 {
        return Err(invalid_wav(format!(
            "data length {} is not a whole number of {channels}-channel frames",
            data.len()
        )));
    }
    if data.is_empty() {
        return Err(invalid_wav("data chunk is empty".to_string()));
    }
    let samples = data
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| i16::from_le_bytes(*pair))
        .collect();
    Ok(DecodedWav {
        sample_rate_hz,
        channels,
        samples,
    })
}

/// Encode interleaved 16-bit PCM samples as a canonical WAV. Panics
/// on a non-1/2 channel count, a zero sample rate, or a sample count
/// that is not a whole number of frames (programmer errors, mirroring
/// [`crate::encode_pcm16_wav_mono`]).
pub fn encode_pcm16_wav(samples: &[i16], channels: u16, sample_rate_hz: u32) -> Vec<u8> {
    assert!(channels == 1 || channels == 2, "channels must be 1 or 2");
    assert!(sample_rate_hz > 0, "sample rate must be positive");
    assert!(
        samples.len().is_multiple_of(usize::from(channels)),
        "sample count must be a whole number of frames"
    );
    let data_len = samples.len() * 2;
    let mut wav: Vec<u8> = Vec::with_capacity(44 + data_len);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&((36 + data_len) as u32).to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&channels.to_le_bytes());
    wav.extend_from_slice(&sample_rate_hz.to_le_bytes());
    wav.extend_from_slice(&(sample_rate_hz * u32::from(channels)).to_le_bytes());
    wav.extend_from_slice(&(channels * 2).to_le_bytes()); // block align
    wav.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&(data_len as u32).to_le_bytes());
    for sample in samples {
        wav.extend_from_slice(&sample.to_le_bytes());
    }
    wav
}

/// Normalize a decoded clip to the output format: channel-convert
/// (mono duplicated to stereo, stereo averaged to mono) and linearly
/// resample when the source rate differs. Returns interleaved `f32`
/// samples in roughly `[-1, 1]`.
///
/// The resampled frame count is computed with checked `u128`
/// arithmetic and rejected when it exceeds `max_resampled_samples`
/// (per channel) or 300 s at the output rate, whichever is smaller,
/// BEFORE any resampled (or channel-converted) buffer is allocated.
/// Source and output rates outside `[8000, 192000]` Hz are likewise
/// rejected here, so a manually constructed clip cannot bypass the
/// decoder's rate bound.
fn normalize_clip(
    decoded: &DecodedWav,
    out_rate_hz: u32,
    out_channels: u16,
    max_resampled_samples: u64,
) -> Result<Vec<f32>, SoundError> {
    if !(MIN_SAMPLE_RATE_HZ..=MAX_SAMPLE_RATE_HZ).contains(&decoded.sample_rate_hz) {
        return Err(invalid_wav(format!(
            "sample rate {} outside [{MIN_SAMPLE_RATE_HZ}, {MAX_SAMPLE_RATE_HZ}] Hz",
            decoded.sample_rate_hz
        )));
    }
    if !(MIN_SAMPLE_RATE_HZ..=MAX_SAMPLE_RATE_HZ).contains(&out_rate_hz) {
        return Err(mix_failed(format!(
            "output sample rate {out_rate_hz} outside [{MIN_SAMPLE_RATE_HZ}, {MAX_SAMPLE_RATE_HZ}] Hz"
        )));
    }
    if max_resampled_samples == 0 {
        return Err(mix_failed(
            "max_resampled_samples must be positive".to_string(),
        ));
    }
    let src_frames = decoded.frames();
    let src_ch = usize::from(decoded.channels);
    let out_ch = usize::from(out_channels);
    // Resampled length, checked in u128 and capped BEFORE allocating.
    let out_frames_u128 = if decoded.sample_rate_hz == out_rate_hz {
        u128::try_from(src_frames)
            .map_err(|_| mix_failed("source frame count overflow".to_string()))?
    } else {
        u128::try_from(src_frames)
            .map_err(|_| mix_failed("source frame count overflow".to_string()))?
            .checked_mul(u128::from(out_rate_hz))
            .ok_or_else(|| mix_failed("resampled frame count overflow".to_string()))?
            / u128::from(decoded.sample_rate_hz)
    };
    let cap_300s = u128::from(MAX_RESAMPLED_SECONDS) * u128::from(out_rate_hz);
    let effective_cap = u128::from(max_resampled_samples).min(cap_300s);
    if out_frames_u128 > effective_cap {
        return Err(mix_failed(format!(
            "resampled clip length {out_frames_u128} frames exceeds max_resampled_samples bound {effective_cap} frames (300s at {out_rate_hz} Hz)"
        )));
    }
    let out_frames = usize::try_from(out_frames_u128)
        .map_err(|_| mix_failed("resampled frame count overflow".to_string()))?;
    let converted_capacity = src_frames
        .checked_mul(out_ch)
        .ok_or_else(|| mix_failed("converted frame count overflow".to_string()))?;
    let mut converted: Vec<f32> = Vec::with_capacity(converted_capacity);
    for frame in 0..src_frames {
        let base = frame * src_ch;
        if src_ch == out_ch {
            for ch in 0..src_ch {
                converted.push(f32::from(decoded.samples[base + ch]) / 32768.0);
            }
        } else if out_ch == 2 {
            let mono = f32::from(decoded.samples[base]) / 32768.0;
            converted.push(mono);
            converted.push(mono);
        } else {
            let left = f32::from(decoded.samples[base]) / 32768.0;
            let right = f32::from(decoded.samples[base + 1]) / 32768.0;
            converted.push((left + right) * 0.5);
        }
    }
    if decoded.sample_rate_hz == out_rate_hz || src_frames == 0 {
        return Ok(converted);
    }
    let resampled_capacity = out_frames
        .checked_mul(out_ch)
        .ok_or_else(|| mix_failed("resampled frame count overflow".to_string()))?;
    let mut resampled: Vec<f32> = Vec::with_capacity(resampled_capacity);
    for out_index in 0..out_frames {
        // Exact rational position: out_index * src_rate / out_rate.
        let numerator = out_index as u128 * u128::from(decoded.sample_rate_hz);
        let src_index = (numerator / u128::from(out_rate_hz)) as usize;
        let frac = (numerator % u128::from(out_rate_hz)) as f32 / out_rate_hz as f32;
        let next_index = (src_index + 1).min(src_frames - 1);
        for ch in 0..out_ch {
            let here = converted[src_index * out_ch + ch];
            let next = converted[next_index * out_ch + ch];
            resampled.push(here + (next - here) * frac);
        }
    }
    Ok(resampled)
}

/// Normalize a WAV media type, or `None` when it is not a WAV type.
fn is_wav_media_type(media_type: &str) -> bool {
    let media = media_type.trim().to_ascii_lowercase();
    let media = media.split(';').next().unwrap_or("").trim();
    matches!(media, "audio/wav" | "audio/x-wav" | "audio/wave")
}

/// Real PCM WAV `SoundMixer`, generic over its `ArtifactStore`. Bound
/// to one project like [`crate::FfmpegVideoEncoder`]: reads use the
/// request's run authorization within that project, and the mixed
/// artifact is stored back under the same project and run.
#[derive(Clone, Debug)]
pub struct PcmSoundMixer<S> {
    store: S,
    project_id: ProjectId,
    config: MixerConfig,
}

impl<S: ArtifactStore> PcmSoundMixer<S> {
    /// Mixer with the default config (48 kHz stereo, `-1 dBFS`
    /// ceiling, `-12 dB` music / `-8 dB` ambience ducking).
    pub fn new(store: S, project_id: ProjectId) -> Self {
        Self {
            store,
            project_id,
            config: MixerConfig::default(),
        }
    }
    /// Override the mixer config. Invalid configs are rejected at mix
    /// time, before any artifact read.
    pub fn with_config(mut self, config: MixerConfig) -> Self {
        self.config = config;
        self
    }
    pub fn project_id(&self) -> &ProjectId {
        &self.project_id
    }
    pub fn config(&self) -> MixerConfig {
        self.config
    }
    pub fn store(&self) -> &S {
        &self.store
    }
}

/// One cue resolved for mixing: normalized samples plus its exact
/// per-channel sample offset and linear gain.
struct PreparedCue {
    track: TrackKind,
    offset: usize,
    gain: f32,
    samples: Vec<f32>,
}

impl<S: ArtifactStore> PcmSoundMixer<S> {
    /// Validating, rendering implementation behind
    /// [`SoundMixer::mix_layered`]. Every check that can fail runs
    /// before the corresponding allocation or store read.
    async fn mix_layered_inner(
        &self,
        request: LayeredMixRequest,
    ) -> Result<LayeredMixResult, SoundError> {
        if request.cancellation.is_cancelled() {
            return Err(SoundError::Cancelled);
        }
        let config = self.config;
        config.validate()?;
        let total_frames = request.timeline.len();
        validate_duration(total_frames, request.fps)
            .map_err(|e| mix_failed(format!("timeline duration invalid: {e}")))?;
        // Cue-count bound BEFORE any per-cue work or allocation sized
        // by the cue list: repeating one small clip must not bypass
        // the aggregate budget below by sheer cue count.
        if request.cues.len() > config.max_cues {
            return Err(mix_failed(format!(
                "cue count {} exceeds max_cues {}",
                request.cues.len(),
                config.max_cues
            )));
        }
        // Per-cue validation and declared-size bounds BEFORE any read.
        let mut total_declared: u64 = 0;
        let mut has_speech = false;
        for cue in &request.cues {
            validate_gain_db(cue.gain_db)?;
            if !request.timeline.contains(cue.start_frame) {
                return Err(mix_failed(format!(
                    "cue start_frame {} outside timeline [{}, {})",
                    cue.start_frame,
                    request.timeline.start(),
                    request.timeline.end()
                )));
            }
            if cue.clip.size_bytes == 0 {
                return Err(mix_failed(format!(
                    "cue clip {} declares size 0 bytes",
                    cue.clip.hash
                )));
            }
            if cue.clip.size_bytes > config.max_clip_bytes {
                return Err(mix_failed(format!(
                    "cue clip {} size {} exceeds max_clip_bytes {}",
                    cue.clip.hash, cue.clip.size_bytes, config.max_clip_bytes
                )));
            }
            // Aggregate declared-size budget across ALL cues (a
            // repeated clip counts once per cue), checked arithmetic,
            // enforced here BEFORE any artifact read or decode.
            total_declared = total_declared
                .checked_add(cue.clip.size_bytes)
                .ok_or_else(|| mix_failed("aggregate clip size overflow".to_string()))?;
            if total_declared > config.max_total_input_bytes {
                return Err(mix_failed(format!(
                    "aggregate clip size {total_declared} exceeds max_total_input_bytes {}",
                    config.max_total_input_bytes
                )));
            }
            if !is_wav_media_type(&cue.clip.media_type) {
                return Err(mix_failed(format!(
                    "cue clip {} media type {:?} is not audio/wav",
                    cue.clip.hash, cue.clip.media_type
                )));
            }
            has_speech |= cue.track.is_speech();
        }
        if total_declared > config.max_total_input_bytes {
            return Err(mix_failed(format!(
                "aggregate clip size {total_declared} exceeds max_total_input_bytes {}",
                config.max_total_input_bytes
            )));
        }
        if !has_speech && !request.allow_silent_story {
            return Err(SoundError::SilentMixRejected);
        }
        let total_per_channel_u128 = u128::from(total_frames) * u128::from(config.sample_rate_hz)
            / u128::from(request.fps.value());
        let total_per_channel = usize::try_from(total_per_channel_u128)
            .map_err(|_| mix_failed("timeline sample count overflow".to_string()))?;
        let out_ch = usize::from(config.channels);
        let auth = ReadAuthorization {
            project_id: self.project_id.clone(),
            run_id: request.run_id.clone(),
        };
        // Read, decode and normalize each distinct clip once.
        let mut cache: HashMap<String, Vec<f32>> = HashMap::new();
        let mut prepared: Vec<PreparedCue> = Vec::with_capacity(request.cues.len());
        for cue in &request.cues {
            if request.cancellation.is_cancelled() {
                return Err(SoundError::Cancelled);
            }
            let key = cue.clip.hash.as_str().to_string();
            let samples = match cache.get(&key) {
                Some(cached) => cached.clone(),
                None => {
                    let bytes = self.store.read(&cue.clip, &auth).await.map_err(|e| {
                        mix_failed(format!("reading cue clip {} failed: {e}", cue.clip.hash))
                    })?;
                    if bytes.len() as u64 > config.max_clip_bytes {
                        return Err(mix_failed(format!(
                            "cue clip {} actual size {} exceeds max_clip_bytes {}",
                            cue.clip.hash,
                            bytes.len(),
                            config.max_clip_bytes
                        )));
                    }
                    let decoded = decode_pcm16_wav(&bytes)?;
                    let normalized = normalize_clip(
                        &decoded,
                        config.sample_rate_hz,
                        config.channels,
                        config.max_resampled_samples,
                    )?;
                    cache.insert(key, normalized.clone());
                    normalized
                }
            };
            let rel_frame = cue.start_frame - request.timeline.start();
            let offset = usize::try_from(frame_to_sample(
                rel_frame,
                request.fps,
                config.sample_rate_hz,
            ))
            .map_err(|_| mix_failed("cue sample offset overflow".to_string()))?;
            prepared.push(PreparedCue {
                track: cue.track,
                offset,
                gain: db_to_linear(cue.gain_db) as f32,
                samples,
            });
        }
        self.render(
            &request,
            config,
            total_frames,
            total_per_channel,
            out_ch,
            prepared,
        )
        .await
    }

    /// Envelope ducking, summation, peak limiting, encoding, storing.
    #[allow(clippy::too_many_arguments)]
    async fn render(
        &self,
        request: &LayeredMixRequest,
        config: MixerConfig,
        total_frames: u32,
        total_per_channel: usize,
        out_ch: usize,
        prepared: Vec<PreparedCue>,
    ) -> Result<LayeredMixResult, SoundError> {
        if request.cancellation.is_cancelled() {
            return Err(SoundError::Cancelled);
        }
        // Speech activity envelope: peak speech level per sample,
        // then a linear attack/release ramp toward 1.0 while speech
        // is active and back to 0.0 after it ends.
        let mut envelope = vec![0f32; total_per_channel];
        for cue in prepared.iter().filter(|c| c.track.is_speech()) {
            let frames = cue.samples.len() / out_ch;
            for i in 0..frames {
                let pos = cue.offset + i;
                if pos >= total_per_channel {
                    break;
                }
                let mut level = 0f32;
                for ch in 0..out_ch {
                    let value = (cue.samples[i * out_ch + ch] * cue.gain).abs();
                    if value > level {
                        level = value;
                    }
                }
                if level > envelope[pos] {
                    envelope[pos] = level;
                }
            }
        }
        let attack_samples =
            ((u64::from(config.attack_ms) * u64::from(config.sample_rate_hz)) / 1000).max(1) as f32;
        let release_samples = ((u64::from(config.release_ms) * u64::from(config.sample_rate_hz))
            / 1000)
            .max(1) as f32;
        let attack_step = 1.0 / attack_samples;
        let release_step = 1.0 / release_samples;
        let mut factor = 0f32;
        for slot in &mut envelope {
            let level = *slot;
            let target = if level > SPEECH_ACTIVITY_THRESHOLD {
                1.0
            } else {
                0.0
            };
            if target > factor {
                factor = (factor + attack_step).min(target);
            } else {
                factor = (factor - release_step).max(target);
            }
            *slot = factor;
        }
        // Summation with per-track ducking. A clip that runs past the
        // timeline end is truncated at the boundary.
        let mut mix = vec![0f32; total_per_channel * out_ch];
        let mut ducking_applied = false;
        for cue in &prepared {
            let duck_db = config.duck_db_for(cue.track);
            let frames = cue.samples.len() / out_ch;
            for i in 0..frames {
                let pos = cue.offset + i;
                if pos >= total_per_channel {
                    break;
                }
                let env = envelope[pos];
                if duck_db < 0.0 && env > 0.5 {
                    ducking_applied = true;
                }
                let duck_gain = db_to_linear(duck_db * f64::from(env)) as f32;
                let effective = cue.gain * duck_gain;
                for ch in 0..out_ch {
                    mix[pos * out_ch + ch] += cue.samples[i * out_ch + ch] * effective;
                }
            }
        }
        // Speech-to-background SNR over speech-active samples.
        let speech_snr_db = speech_snr_db(&prepared, &envelope, config, out_ch);
        // Peak limiter: one deterministic gain-reduction scale so the
        // loudest sample lands exactly on the ceiling. Ratios between
        // tracks (and therefore the ducking above) are preserved.
        let ceiling = db_to_linear(config.ceiling_dbfs) as f32;
        let peak_before = mix.iter().fold(0f32, |acc, v| acc.max(v.abs()));
        let scale = if peak_before > ceiling && peak_before > 0.0 {
            ceiling / peak_before
        } else {
            1.0
        };
        let mut quantized: Vec<i16> = Vec::with_capacity(mix.len());
        let mut clipped_samples = 0usize;
        let mut peak_i16 = 0i32;
        for value in &mix {
            let scaled = value * scale;
            let q = (scaled * 32767.0).round().clamp(-32767.0, 32767.0) as i16;
            if q.abs() == 32767 {
                clipped_samples += 1;
            }
            peak_i16 = peak_i16.max(i32::from(q).abs());
            quantized.push(q);
        }
        let peak_linear = f64::from(peak_i16) / 32767.0;
        let peak_dbfs = if peak_linear > 0.0 {
            20.0 * peak_linear.log10()
        } else {
            f64::NEG_INFINITY
        };
        let wav = encode_pcm16_wav(&quantized, config.channels, config.sample_rate_hz);
        if request.cancellation.is_cancelled() {
            return Err(SoundError::Cancelled);
        }
        let stage = StageId::new(MIX_STAGE.to_string())
            .map_err(|e| mix_failed(format!("invalid mix stage: {e}")))?;
        let artifact_ref = self
            .store
            .put(PutArtifact {
                content: wav,
                media_type: "audio/wav".to_string(),
                grant: NewArtifactGrant {
                    project_id: self.project_id.clone(),
                    run_id: request.run_id.clone(),
                    producing_stage: stage,
                },
            })
            .await
            .map_err(|e| mix_failed(format!("storing mix failed: {e}")))?;
        self.store
            .verify(&artifact_ref)
            .await
            .map_err(|e| mix_failed(format!("verifying stored mix failed: {e}")))?;
        let duration_ms =
            (total_per_channel as u128 * 1000 / u128::from(config.sample_rate_hz)) as u64;
        Ok(LayeredMixResult {
            artifact_ref,
            duration_frames: total_frames,
            metrics: MixMetrics {
                sample_rate: config.sample_rate_hz,
                channels: config.channels,
                total_samples: total_per_channel,
                duration_ms,
                peak_dbfs,
                peak_linear,
                clipped_samples,
                ducking_applied,
                speech_snr_db,
            },
        })
    }
}

/// Speech-to-background ratio over samples whose ducking envelope is
/// at least half open: mean speech power against mean (ducked)
/// background power, in dB.
fn speech_snr_db(
    prepared: &[PreparedCue],
    envelope: &[f32],
    config: MixerConfig,
    out_ch: usize,
) -> f64 {
    let mut speech_power = 0.0f64;
    let mut speech_count = 0u64;
    let mut background_power = 0.0f64;
    let mut background_count = 0u64;
    for cue in prepared {
        let duck_db = config.duck_db_for(cue.track);
        let frames = cue.samples.len() / out_ch;
        for i in 0..frames {
            let pos = cue.offset + i;
            if pos >= envelope.len() {
                break;
            }
            if envelope[pos] <= 0.5 {
                continue;
            }
            let duck_gain = db_to_linear(duck_db * f64::from(envelope[pos]));
            let effective = f64::from(cue.gain) * duck_gain;
            for ch in 0..out_ch {
                let value = f64::from(cue.samples[i * out_ch + ch]) * effective;
                let power = value * value;
                if cue.track.is_speech() {
                    speech_power += power;
                    speech_count += 1;
                } else {
                    background_power += power;
                    background_count += 1;
                }
            }
        }
    }
    if speech_count == 0 || speech_power == 0.0 {
        return f64::NEG_INFINITY;
    }
    if background_count == 0 || background_power == 0.0 {
        return f64::INFINITY;
    }
    let speech_mean = speech_power / speech_count as f64;
    let background_mean = background_power / background_count as f64;
    10.0 * (speech_mean / background_mean).log10()
}

#[allow(async_fn_in_trait)]
impl<S: ArtifactStore> SoundMixer for PcmSoundMixer<S> {
    async fn mix_layered(
        &self,
        request: LayeredMixRequest,
    ) -> Result<LayeredMixResult, SoundError> {
        self.mix_layered_inner(request).await
    }
}

#[allow(async_fn_in_trait)]
impl<S: ArtifactStore> SoundEngine for PcmSoundMixer<S> {
    async fn synthesize_speech(&self, _request: SpeechRequest) -> Result<SpeechClip, SoundError> {
        Err(SoundError::SynthesisFailed {
            reason: "PcmSoundMixer mixes recorded/permitted clips; it does not synthesize speech"
                .to_string(),
            retryable: false,
        })
    }

    async fn mix(&self, request: MixRequest) -> Result<AudioMix, SoundError> {
        if request.cancellation.is_cancelled() {
            return Err(SoundError::Cancelled);
        }
        if request.cues.is_empty() {
            return Err(if request.has_speech {
                mix_failed("has_speech is set but no cues were provided".to_string())
            } else {
                SoundError::SilentMixRejected
            });
        }
        // Same cue-count bound as the layered path, enforced before
        // allocating/sizing any work from the cue list; the layered
        // inner path re-enforces it plus the aggregate byte budget
        // before any artifact read.
        if request.cues.len() > self.config.max_cues {
            return Err(mix_failed(format!(
                "cue count {} exceeds max_cues {}",
                request.cues.len(),
                self.config.max_cues
            )));
        }
        let mut cues = Vec::with_capacity(request.cues.len());
        for cue in &request.cues {
            if cue.gain_milli == 0 {
                return Err(mix_failed(
                    "cue gain_milli is 0 (silence is not a valid cue gain)".to_string(),
                ));
            }
            let gain_db = 20.0 * (f64::from(cue.gain_milli) / 1000.0).log10();
            // The port carries no track kind: speech mixes are treated
            // as dialogue, non-speech mixes as effects/ambience.
            let track = if request.has_speech {
                TrackKind::Dialogue
            } else {
                TrackKind::Sfx
            };
            cues.push(AudioCuePlacement {
                clip: cue.clip.clone(),
                track,
                start_frame: cue.start_frame,
                gain_db,
            });
        }
        let result = self
            .mix_layered_inner(LayeredMixRequest {
                request_key: request.request_key.clone(),
                run_id: None,
                cues,
                timeline: request.timeline,
                fps: request.fps,
                allow_silent_story: !request.has_speech,
                cancellation: request.cancellation.clone(),
            })
            .await?;
        Ok(AudioMix {
            request_key: request.request_key,
            artifact_ref: result.artifact_ref,
            duration_frames: result.duration_frames,
            has_audio_track: true,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn expect_mix_failed_contains(err: SoundError, needle: &str) {
        match err {
            SoundError::MixFailed { reason } => assert!(
                reason.contains(needle),
                "reason {reason:?} must contain {needle:?}"
            ),
            other => panic!("expected MixFailed containing {needle:?}, got {other:?}"),
        }
    }

    /// A 1 Hz WAV (and other out-of-range rates) must be rejected by
    /// the decoder, before any resampling allocation can happen.
    #[test]
    fn decode_rejects_out_of_range_sample_rates() {
        for rate in [0u32, 1, 7_999, 192_001, 999_999] {
            // `encode_pcm16_wav` only asserts a positive rate, so it
            // can forge the crafted headers the decoder must reject;
            // rate 0 is patched in directly below.
            let mut bytes = if rate == 0 {
                encode_pcm16_wav(&[100, -100, 200, -200], 1, 48_000)
            } else {
                encode_pcm16_wav(&[100, -100, 200, -200], 1, rate)
            };
            if rate == 0 {
                bytes[24..28].copy_from_slice(&0u32.to_le_bytes());
            }
            let err = decode_pcm16_wav(&bytes).unwrap_err();
            expect_mix_failed_contains(err, "sample rate");
        }
        // Boundary rates are accepted.
        for rate in [MIN_SAMPLE_RATE_HZ, MAX_SAMPLE_RATE_HZ] {
            let bytes = encode_pcm16_wav(&[100, -100], 1, rate);
            let decoded = decode_pcm16_wav(&bytes).expect("boundary rate decodes");
            assert_eq!(decoded.sample_rate_hz, rate);
        }
    }

    /// Resampling is bounded before allocation: a manually built
    /// low-rate clip (bypassing decode) with a tiny cap, and any clip
    /// at a 1 Hz rate, are rejected by `normalize_clip`.
    #[test]
    fn normalize_rejects_before_resampled_allocation() {
        // 48_000 frames at 8 kHz would resample to 288_000 frames at
        // 48 kHz: far above a 1_000-frame cap.
        let decoded = DecodedWav {
            sample_rate_hz: 8_000,
            channels: 1,
            samples: vec![1_000; 48_000],
        };
        let err = normalize_clip(&decoded, 48_000, 2, 1_000).unwrap_err();
        expect_mix_failed_contains(err, "max_resampled_samples");

        let crafted = DecodedWav {
            sample_rate_hz: 1,
            channels: 1,
            samples: vec![1_000; 48],
        };
        let err = normalize_clip(&crafted, 48_000, 2, DEFAULT_MAX_RESAMPLED_SAMPLES).unwrap_err();
        expect_mix_failed_contains(err, "sample rate");
    }

    /// Bytes past the declared RIFF bound (`8 + riff_size`) are never
    /// parsed as chunks: a forged trailing `fmt ` chunk claiming a
    /// different rate must not affect decoding.
    #[test]
    fn decode_ignores_trailing_bytes_past_riff_bound() {
        let samples = [100i16, -100, 200, -200];
        let mut bytes = encode_pcm16_wav(&samples, 1, 48_000);
        // Trailing garbage forming a complete fake fmt chunk (8 kHz).
        bytes.extend_from_slice(b"fmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&8_000u32.to_le_bytes());
        bytes.extend_from_slice(&16_000u32.to_le_bytes());
        bytes.extend_from_slice(&2u16.to_le_bytes());
        bytes.extend_from_slice(&16u16.to_le_bytes());
        bytes.extend_from_slice(b"trailing garbage past the RIFF bound");
        let decoded = decode_pcm16_wav(&bytes).expect("trailing bytes are ignored");
        assert_eq!(decoded.sample_rate_hz, 48_000);
        assert_eq!(decoded.samples, samples);
    }

    /// Default config carries the documented bounds and validates.
    #[test]
    fn default_config_bounds_are_sane() {
        let config = MixerConfig::default();
        assert_eq!(config.max_cues, DEFAULT_MAX_CUES);
        assert_eq!(config.max_resampled_samples, DEFAULT_MAX_RESAMPLED_SAMPLES);
        config.validate().expect("default config validates");
    }
}
