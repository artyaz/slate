//! SLA-82 offline tests for the layered PCM WAV mixer: silent-action
//! Last Drop story (bead contact at frame 228), explainer narration
//! ducking, overload limiting, and strict rejection cases.

use slate_domain::*;
use slate_media::*;
use slate_ports::*;
use slate_storage::{sha256_hex, LocalArtifactStore};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

static SEQ: AtomicU64 = AtomicU64::new(0);

fn test_store(tag: &str) -> (LocalArtifactStore, PathBuf) {
    let seq = SEQ.fetch_add(1, Ordering::SeqCst);
    let root = std::env::temp_dir().join(format!(
        "slate-audio-mix-{}-{tag}-{seq}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    let store = LocalArtifactStore::new(root.join("store")).expect("artifact store");
    (store, root)
}

fn project(id: &str) -> ProjectId {
    ProjectId::new(id.to_string()).unwrap()
}
fn run(id: &str) -> RunId {
    RunId::new(id.to_string()).unwrap()
}

async fn put_bytes(
    store: &LocalArtifactStore,
    project_id: &ProjectId,
    run_id: Option<RunId>,
    bytes: Vec<u8>,
    media_type: &str,
    stage: &str,
) -> ArtifactRef {
    store
        .put(PutArtifact {
            content: bytes,
            media_type: media_type.to_string(),
            grant: NewArtifactGrant {
                project_id: project_id.clone(),
                run_id,
                producing_stage: StageId::new(stage.to_string()).unwrap(),
            },
        })
        .await
        .expect("put clip")
}

async fn put_wav(
    store: &LocalArtifactStore,
    project_id: &ProjectId,
    run_id: Option<RunId>,
    samples: &[i16],
    channels: u16,
    sample_rate_hz: u32,
    stage: &str,
) -> ArtifactRef {
    put_bytes(
        store,
        project_id,
        run_id,
        encode_pcm16_wav(samples, channels, sample_rate_hz),
        "audio/wav",
        stage,
    )
    .await
}

/// Mono sine at the given i16 amplitude.
fn sine(freq_hz: f64, amplitude: i16, frames: usize, sample_rate_hz: u32) -> Vec<i16> {
    (0..frames)
        .map(|i| {
            let t = i as f64 / f64::from(sample_rate_hz);
            (f64::from(amplitude) * (2.0 * std::f64::consts::PI * freq_hz * t).sin()).round() as i16
        })
        .collect()
}

/// Decaying contact transient: cosine onset at full amplitude in the
/// very first sample, exponential decay (tau = 15 ms).
fn click(amplitude: i16, frames: usize, sample_rate_hz: u32) -> Vec<i16> {
    let tau = 0.015 * f64::from(sample_rate_hz);
    (0..frames)
        .map(|i| {
            let decay = (-(i as f64) / tau).exp();
            let osc =
                (2.0 * std::f64::consts::PI * 2400.0 * i as f64 / f64::from(sample_rate_hz)).cos();
            (f64::from(amplitude) * decay * osc).round() as i16
        })
        .collect()
}

fn to_stereo(mono: &[i16]) -> Vec<i16> {
    let mut out = Vec::with_capacity(mono.len() * 2);
    for sample in mono {
        out.push(*sample);
        out.push(*sample);
    }
    out
}

fn window_rms_db(decoded: &DecodedWav, start_sec: f64, end_sec: f64) -> f64 {
    let rate = f64::from(decoded.sample_rate_hz);
    let channels = usize::from(decoded.channels);
    let start = (start_sec * rate) as usize;
    let end = (end_sec * rate) as usize;
    let mut sum = 0f64;
    let mut count = 0u64;
    for frame in start..end.min(decoded.frames()) {
        for ch in 0..channels {
            let value = f64::from(decoded.samples[frame * channels + ch]) / 32767.0;
            sum += value * value;
            count += 1;
        }
    }
    assert!(count > 0, "empty RMS window");
    10.0 * (sum / count as f64).log10()
}

async fn read_decoded(
    store: &LocalArtifactStore,
    artifact: &ArtifactRef,
    project_id: &ProjectId,
    run_id: Option<RunId>,
) -> DecodedWav {
    let bytes = store
        .read(
            artifact,
            &ReadAuthorization {
                project_id: project_id.clone(),
                run_id,
            },
        )
        .await
        .expect("read mix");
    decode_pcm16_wav(&bytes).expect("decode mix")
}

fn layered_request(
    run_id: RunId,
    cues: Vec<AudioCuePlacement>,
    allow_silent_story: bool,
) -> LayeredMixRequest {
    LayeredMixRequest {
        request_key: RequestKey::new("k-audio-mix".to_string()).unwrap(),
        run_id: Some(run_id),
        cues,
        timeline: FrameRange::new(0, 360).unwrap(),
        fps: Fps::new(24).unwrap(),
        allow_silent_story,
        cancellation: CancellationToken::new(),
    }
}

fn cue(clip: ArtifactRef, track: TrackKind, start_frame: u32) -> AudioCuePlacement {
    AudioCuePlacement {
        clip,
        track,
        start_frame,
        gain_db: 0.0,
    }
}

#[test]
fn frame_to_sample_is_exact() {
    let fps24 = Fps::new(24).unwrap();
    assert_eq!(frame_to_sample(228, fps24, 48_000), 456_000);
    assert_eq!(frame_to_sample(0, fps24, 48_000), 0);
    assert_eq!(frame_to_sample(360, fps24, 48_000), 720_000);
    // Non-divisible rates floor exactly (44100/24 = 1837.5).
    assert_eq!(frame_to_sample(1, fps24, 44_100), 1_837);
    assert_eq!(frame_to_sample(1, Fps::new(30).unwrap(), 48_000), 1_600);
}

/// Silent-action Last Drop story: quiet room-tone bed for the full
/// 15 s plus the bead-contact click at frame 228 (9.500 s).
#[tokio::test]
async fn silent_last_drop_is_full_length_with_audible_contact() {
    let (store, root) = test_store("silent");
    let project_id = project("proj-silent");
    let run_id = run("run-silent");
    // Quiet ambience (~-36 dBFS room tone) spanning all 360 frames.
    let ambience = put_wav(
        &store,
        &project_id,
        Some(run_id.clone()),
        &to_stereo(&sine(110.0, 500, 720_000, 48_000)),
        2,
        48_000,
        "fixture-room-tone",
    )
    .await;
    let contact = put_wav(
        &store,
        &project_id,
        Some(run_id.clone()),
        &to_stereo(&click(16_000, 7_200, 48_000)),
        2,
        48_000,
        "fixture-contact",
    )
    .await;
    let mixer = PcmSoundMixer::new(store.clone(), project_id.clone());
    let result = mixer
        .mix_layered(layered_request(
            run_id.clone(),
            vec![
                cue(ambience, TrackKind::Ambience, 0),
                cue(contact, TrackKind::Sfx, 228),
            ],
            true,
        ))
        .await
        .expect("silent story mix");
    assert_eq!(result.artifact_ref.media_type, "audio/wav");
    assert_eq!(result.duration_frames, 360);
    let m = &result.metrics;
    assert_eq!(m.sample_rate, 48_000);
    assert_eq!(m.channels, 2);
    assert_eq!(m.total_samples, 720_000, "full 15.000s at 48 kHz");
    assert_eq!(m.duration_ms, 15_000);
    assert_eq!(m.clipped_samples, 0);
    assert!(
        m.peak_linear < 1.0,
        "peak {} must be below full scale",
        m.peak_linear
    );
    assert!(
        m.peak_linear <= 0.90,
        "peak {} above ceiling headroom",
        m.peak_linear
    );
    assert!(!m.ducking_applied, "no speech means no ducking");

    let decoded = read_decoded(&store, &result.artifact_ref, &project_id, Some(run_id)).await;
    assert_eq!(
        decoded.frames(),
        720_000,
        "mix is never truncated to the last cue"
    );
    // Onset sample is exactly frame 228 * 2000 samples in.
    let onset_value = i32::from(decoded.samples[456_000 * 2]);
    assert!(
        onset_value.abs() > 5_000,
        "bead contact onset at sample 456000 must be loud, got {onset_value}"
    );
    let contact_rms = window_rms_db(&decoded, 9.50, 9.65);
    let quiet_rms = window_rms_db(&decoded, 8.50, 8.65);
    assert!(
        contact_rms - quiet_rms > 12.0,
        "contact window {contact_rms:.1} dB must clearly exceed quiet bed {quiet_rms:.1} dB"
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// Explainer narration over a loud music bed: sidechain ducking must
/// attenuate the bed by at least 8 dB during speech (configured
/// -12 dB) while speech stays intelligible, with no clipping.
#[tokio::test]
async fn narration_ducks_music_and_stays_intelligible() {
    let (store, root) = test_store("ducking");
    let project_id = project("proj-duck");
    let run_id = run("run-duck");
    let music = put_wav(
        &store,
        &project_id,
        Some(run_id.clone()),
        &to_stereo(&sine(220.0, 16_384, 720_000, 48_000)),
        2,
        48_000,
        "fixture-music",
    )
    .await;
    // Narration at 3.0s (frame 72) for 3 s, amplitude 0.35.
    let narration_clip = sine(300.0, 11_468, 144_000, 48_000);
    let narration = put_wav(
        &store,
        &project_id,
        Some(run_id.clone()),
        &to_stereo(&narration_clip),
        2,
        48_000,
        "fixture-narration",
    )
    .await;
    let contact = put_wav(
        &store,
        &project_id,
        Some(run_id.clone()),
        &to_stereo(&click(8_000, 7_200, 48_000)),
        2,
        48_000,
        "fixture-contact",
    )
    .await;
    let mixer = PcmSoundMixer::new(store.clone(), project_id.clone());
    let result = mixer
        .mix_layered(layered_request(
            run_id.clone(),
            vec![
                cue(music.clone(), TrackKind::Music, 0),
                cue(narration, TrackKind::Narration, 72),
                cue(contact, TrackKind::Sfx, 228),
            ],
            false,
        ))
        .await
        .expect("ducking mix");
    let m = &result.metrics;
    assert!(m.ducking_applied, "music must duck during narration");
    assert_eq!(m.clipped_samples, 0);
    assert!(
        m.speech_snr_db > 3.0,
        "speech-to-background SNR {} dB must stay positive/intelligible",
        m.speech_snr_db
    );
    let decoded = read_decoded(
        &store,
        &result.artifact_ref,
        &project_id,
        Some(run_id.clone()),
    )
    .await;

    // Music-only reference mix (same bed, no speech): its window RMS
    // is the unducked background level; nothing here reaches the
    // limiter ceiling in either mix (peaks stay well below -1 dBFS),
    // so the two mixes are directly comparable. The -0.1 dB trim keeps
    // the reference bytes distinct from the source clip artifact.
    let mut reference_cue = cue(music, TrackKind::Music, 0);
    reference_cue.gain_db = -0.1;
    let music_only = mixer
        .mix_layered(layered_request(run_id.clone(), vec![reference_cue], true))
        .await
        .expect("music-only mix");
    assert!(!music_only.metrics.ducking_applied);
    assert!(
        music_only.metrics.peak_linear < 0.89,
        "reference must not be limited"
    );
    let reference = read_decoded(&store, &music_only.artifact_ref, &project_id, Some(run_id)).await;

    // During narration [4s, 5s]: total = speech + ducked music.
    // Speech and music are at 300/220 Hz (whole cycles per second),
    // so powers add; implied background = sqrt(total^2 - speech^2).
    let total_db = window_rms_db(&decoded, 4.0, 5.0);
    let total = 10f64.powf(total_db / 20.0);
    let speech_rms = narration_clip[48_000..96_000]
        .iter()
        .map(|v| {
            let x = f64::from(*v) / 32767.0;
            x * x
        })
        .sum::<f64>()
        / 48_000f64;
    let speech_rms = speech_rms.sqrt();
    let implied_bg = (total * total - speech_rms * speech_rms).max(0.0).sqrt();
    let reference_db = window_rms_db(&reference, 4.0, 5.0);
    let reference_rms = 10f64.powf(reference_db / 20.0);
    let attenuation_db = 20.0 * (implied_bg / reference_rms).log10();
    assert!(
        attenuation_db <= -8.0,
        "background must duck by >= 8 dB during speech, measured {attenuation_db:.1} dB"
    );
    assert!(
        attenuation_db >= -16.0,
        "ducking overshoot beyond configured -12 dB: {attenuation_db:.1} dB"
    );
    // Outside speech the bed is back at full level (release done).
    let early_db = window_rms_db(&decoded, 1.0, 2.0);
    let early_ref_db = window_rms_db(&reference, 1.0, 2.0);
    assert!(
        (early_db - early_ref_db).abs() < 1.0,
        "non-speech bed {early_db:.1} dB must match reference {early_ref_db:.1} dB"
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// Four simultaneous 0.9-amplitude layers sum to ~3.6 linear: the
/// limiter must still produce zero clipped samples at <= 0.90 peak.
#[tokio::test]
async fn hot_layers_never_clip() {
    let (store, root) = test_store("hot");
    let project_id = project("proj-hot");
    let run_id = run("run-hot");
    let hot = put_wav(
        &store,
        &project_id,
        Some(run_id.clone()),
        &sine(100.0, 29_491, 48_000, 48_000),
        1,
        48_000,
        "fixture-hot",
    )
    .await;
    let mixer = PcmSoundMixer::new(store.clone(), project_id.clone());
    let mut request = layered_request(
        run_id.clone(),
        (0..4)
            .map(|_| cue(hot.clone(), TrackKind::Sfx, 0))
            .collect(),
        true,
    );
    request.timeline = FrameRange::new(0, 24).unwrap();
    let result = mixer.mix_layered(request).await.expect("hot mix");
    let m = &result.metrics;
    assert_eq!(m.clipped_samples, 0);
    assert!(
        m.peak_linear <= 0.90,
        "peak {} above ceiling",
        m.peak_linear
    );
    assert!(
        m.peak_dbfs < -0.9,
        "peak {} dBFS above -1 dB ceiling",
        m.peak_dbfs
    );
    let decoded = read_decoded(&store, &result.artifact_ref, &project_id, Some(run_id)).await;
    assert_eq!(decoded.frames(), 48_000);
    let peak = decoded
        .samples
        .iter()
        .map(|v| i32::from(*v).abs())
        .max()
        .unwrap_or(0);
    assert!(
        peak < 30_000,
        "decoded peak sample {peak} too close to full scale"
    );
    let _ = std::fs::remove_dir_all(&root);
}

fn expect_mix_failed(err: SoundError, needle: &str) {
    match err {
        SoundError::MixFailed { reason } => {
            assert!(
                reason.contains(needle),
                "reason {reason:?} must contain {needle:?}"
            );
        }
        other => panic!("expected MixFailed containing {needle:?}, got {other:?}"),
    }
}

/// Strict rejection: overlong timeline, out-of-range cue, unauthorized
/// and missing clips, corrupt WAV, oversized clip, NaN gain, and a
/// speech-less mix that does not allow a silent story.
#[tokio::test]
async fn invalid_mixes_are_rejected() {
    let (store, root) = test_store("errors");
    let project_id = project("proj-errors");
    let run_id = run("run-errors");
    let tiny = put_wav(
        &store,
        &project_id,
        Some(run_id.clone()),
        &sine(440.0, 8_000, 4_800, 48_000),
        1,
        48_000,
        "fixture-tiny",
    )
    .await;
    let mixer = PcmSoundMixer::new(store.clone(), project_id.clone());

    // > 300 s at 24 fps: 7201 frames.
    let mut req = layered_request(
        run_id.clone(),
        vec![cue(tiny.clone(), TrackKind::Sfx, 0)],
        true,
    );
    req.timeline = FrameRange::new(0, 7_201).unwrap();
    expect_mix_failed(mixer.mix_layered(req).await.unwrap_err(), "duration");

    // Cue at the exclusive timeline end (frame 360 of [0, 360)).
    let req = layered_request(
        run_id.clone(),
        vec![cue(tiny.clone(), TrackKind::Sfx, 360)],
        true,
    );
    expect_mix_failed(
        mixer.mix_layered(req).await.unwrap_err(),
        "outside timeline",
    );

    // Clip granted to another project: unauthorized under this run.
    // Distinct content from `tiny`, or content addressing would share
    // its hash (and grant) with the in-project clip.
    let foreign = put_wav(
        &store,
        &project("proj-other"),
        Some(run_id.clone()),
        &sine(441.0, 9_000, 4_800, 48_000),
        1,
        48_000,
        "fixture-foreign",
    )
    .await;
    let req = layered_request(run_id.clone(), vec![cue(foreign, TrackKind::Sfx, 0)], true);
    expect_mix_failed(mixer.mix_layered(req).await.unwrap_err(), "unauthorized");

    // Missing clip: pinned hash was never stored.
    let missing = ArtifactRef {
        hash: ContentHash::new(sha256_hex(b"never stored")).unwrap(),
        size_bytes: 100,
        media_type: "audio/wav".to_string(),
        producing_stage: StageId::new("fixture-missing".to_string()).unwrap(),
    };
    let req = layered_request(run_id.clone(), vec![cue(missing, TrackKind::Sfx, 0)], true);
    // The store checks grants before blobs, so a never-stored hash
    // surfaces as unauthorized rather than not-found.
    expect_mix_failed(mixer.mix_layered(req).await.unwrap_err(), "unauthorized");

    // Corrupt WAV payload under a wav media type.
    let corrupt = put_bytes(
        &store,
        &project_id,
        Some(run_id.clone()),
        b"this is not a wav file at all........".to_vec(),
        "audio/wav",
        "fixture-corrupt",
    )
    .await;
    let req = layered_request(run_id.clone(), vec![cue(corrupt, TrackKind::Sfx, 0)], true);
    expect_mix_failed(mixer.mix_layered(req).await.unwrap_err(), "invalid WAV");

    // Oversized clip: declared size above the configured cap, checked
    // before any read.
    let capped = MixerConfig {
        max_clip_bytes: 64,
        ..MixerConfig::default()
    };
    let small_mixer = PcmSoundMixer::new(store.clone(), project_id.clone()).with_config(capped);
    let req = layered_request(
        run_id.clone(),
        vec![cue(tiny.clone(), TrackKind::Sfx, 0)],
        true,
    );
    expect_mix_failed(
        small_mixer.mix_layered(req).await.unwrap_err(),
        "max_clip_bytes",
    );

    // NaN gain is rejected outright.
    let mut nan_cue = cue(tiny.clone(), TrackKind::Sfx, 0);
    nan_cue.gain_db = f64::NAN;
    let req = layered_request(run_id.clone(), vec![nan_cue], true);
    expect_mix_failed(mixer.mix_layered(req).await.unwrap_err(), "non-finite");

    // Speech-less mix without silent-story allowance.
    let req = layered_request(run_id.clone(), vec![cue(tiny, TrackKind::Sfx, 0)], false);
    assert!(matches!(
        mixer.mix_layered(req).await.unwrap_err(),
        SoundError::SilentMixRejected
    ));
    let _ = std::fs::remove_dir_all(&root);
}

/// A 24 kHz mono clip is resampled/channel-normalized into the 48 kHz
/// stereo output, and the `SoundEngine::mix` port path renders the
/// same full-length track from project-wide grants.
#[tokio::test]
async fn resampling_and_sound_engine_port_path() {
    let (store, root) = test_store("resample");
    let project_id = project("proj-resample");
    let run_id = run("run-resample");
    // Project-wide grant (run_id None) so the run-less port path can read it.
    let clip = put_wav(
        &store,
        &project_id,
        None,
        &sine(440.0, 8_000, 24_000, 24_000),
        1,
        24_000,
        "fixture-24k",
    )
    .await;
    let mixer = PcmSoundMixer::new(store.clone(), project_id.clone());
    let mut req = layered_request(
        run_id.clone(),
        vec![cue(clip.clone(), TrackKind::Sfx, 0)],
        true,
    );
    req.timeline = FrameRange::new(0, 24).unwrap();
    let result = mixer.mix_layered(req).await.expect("resampled mix");
    assert_eq!(result.metrics.total_samples, 48_000);
    assert_eq!(result.metrics.sample_rate, 48_000);
    let decoded = read_decoded(
        &store,
        &result.artifact_ref,
        &project_id,
        Some(run_id.clone()),
    )
    .await;
    assert_eq!(decoded.sample_rate_hz, 48_000);
    assert_eq!(decoded.channels, 2);
    assert_eq!(decoded.frames(), 48_000);
    assert!(
        window_rms_db(&decoded, 0.1, 0.9) > -30.0,
        "resampled tone must retain its energy"
    );

    // Distinct clip for the port path so its output artifact does not
    // collide with the layered mix above (grants are immutable per hash).
    let port_clip = put_wav(
        &store,
        &project_id,
        None,
        &sine(550.0, 8_000, 24_000, 24_000),
        1,
        24_000,
        "fixture-24k-port",
    )
    .await;
    let mix = mixer
        .mix(MixRequest {
            request_key: RequestKey::new("k-port-mix".to_string()).unwrap(),
            cues: vec![CuePlacement {
                clip: port_clip,
                start_frame: 0,
                gain_milli: 1000,
            }],
            timeline: FrameRange::new(0, 24).unwrap(),
            fps: Fps::new(24).unwrap(),
            has_speech: false,
            cancellation: CancellationToken::new(),
        })
        .await
        .expect("port mix");
    assert!(mix.has_audio_track);
    assert_eq!(mix.duration_frames, 24);
    assert_eq!(mix.artifact_ref.media_type, "audio/wav");
    let decoded = read_decoded(&store, &mix.artifact_ref, &project_id, None).await;
    assert_eq!(decoded.frames(), 48_000, "port mix covers the full second");
    let _ = std::fs::remove_dir_all(&root);
}

/// A crafted 1 Hz WAV must be rejected before resampling, and a clip
/// whose resampled length exceeds the configured cap must be
/// rejected before its resampled buffer is allocated.
#[tokio::test]
async fn out_of_range_and_oversized_resample_are_rejected() {
    let (store, root) = test_store("rate-bounds");
    let project_id = project("proj-rate-bounds");
    let run_id = run("run-rate-bounds");
    let mixer = PcmSoundMixer::new(store.clone(), project_id.clone());

    let one_hz = put_wav(
        &store,
        &project_id,
        Some(run_id.clone()),
        &[1_000, -1_000, 1_000, -1_000],
        1,
        1,
        "fixture-1hz",
    )
    .await;
    let req = layered_request(run_id.clone(), vec![cue(one_hz, TrackKind::Sfx, 0)], true);
    expect_mix_failed(mixer.mix_layered(req).await.unwrap_err(), "sample rate");

    // 6 s at 8 kHz resamples to 288_000 frames at 48 kHz, above a
    // 1_000-frame configured cap.
    let low_rate = put_wav(
        &store,
        &project_id,
        Some(run_id.clone()),
        &sine(440.0, 8_000, 48_000, 8_000),
        1,
        8_000,
        "fixture-8k",
    )
    .await;
    let capped = MixerConfig {
        max_resampled_samples: 1_000,
        ..MixerConfig::default()
    };
    let capped_mixer = PcmSoundMixer::new(store.clone(), project_id.clone()).with_config(capped);
    let req = layered_request(run_id.clone(), vec![cue(low_rate, TrackKind::Sfx, 0)], true);
    expect_mix_failed(
        capped_mixer.mix_layered(req).await.unwrap_err(),
        "max_resampled_samples",
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// Exceeding `max_cues`, or the aggregate declared byte budget by
/// repeating the same clip, is rejected cleanly before decoding.
#[tokio::test]
async fn cue_count_and_aggregate_budgets_are_enforced() {
    let (store, root) = test_store("cue-bounds");
    let project_id = project("proj-cue-bounds");
    let run_id = run("run-cue-bounds");
    let tiny = put_wav(
        &store,
        &project_id,
        Some(run_id.clone()),
        &sine(440.0, 8_000, 4_800, 48_000),
        1,
        48_000,
        "fixture-tiny-cues",
    )
    .await;

    // max_cues = 2, three cues (same clip repeated).
    let cue_capped = MixerConfig {
        max_cues: 2,
        ..MixerConfig::default()
    };
    let cue_mixer = PcmSoundMixer::new(store.clone(), project_id.clone()).with_config(cue_capped);
    let req = layered_request(
        run_id.clone(),
        (0..3)
            .map(|_| cue(tiny.clone(), TrackKind::Sfx, 0))
            .collect(),
        true,
    );
    expect_mix_failed(cue_mixer.mix_layered(req).await.unwrap_err(), "max_cues");

    // Aggregate budget: room for two copies of the clip, three cues
    // (with a generous cue-count cap so only the byte budget fires).
    let byte_capped = MixerConfig {
        max_cues: 100_000,
        max_total_input_bytes: tiny.size_bytes * 2,
        ..MixerConfig::default()
    };
    let byte_mixer = PcmSoundMixer::new(store.clone(), project_id.clone()).with_config(byte_capped);
    let req = layered_request(
        run_id.clone(),
        (0..3)
            .map(|_| cue(tiny.clone(), TrackKind::Sfx, 0))
            .collect(),
        true,
    );
    expect_mix_failed(
        byte_mixer.mix_layered(req).await.unwrap_err(),
        "max_total_input_bytes",
    );

    // Default cue cap also rejects a flood of repeated cues up front.
    let mixer = PcmSoundMixer::new(store.clone(), project_id.clone());
    let req = layered_request(
        run_id.clone(),
        (0..(DEFAULT_MAX_CUES + 1))
            .map(|_| cue(tiny.clone(), TrackKind::Sfx, 0))
            .collect(),
        true,
    );
    expect_mix_failed(mixer.mix_layered(req).await.unwrap_err(), "max_cues");
    let _ = std::fs::remove_dir_all(&root);
}

/// Trailing bytes after the declared RIFF boundary are ignored:
/// they are never parsed as chunks.
#[test]
fn trailing_bytes_past_riff_bound_are_ignored() {
    let samples = [100i16, -100, 200, -200];
    let mut bytes = encode_pcm16_wav(&samples, 1, 48_000);
    bytes.extend_from_slice(b"fmt ");
    bytes.extend_from_slice(&999_999u32.to_le_bytes());
    bytes.extend_from_slice(b"garbage that declares a huge chunk");
    let decoded = decode_pcm16_wav(&bytes).expect("trailing bytes ignored");
    assert_eq!(decoded.sample_rate_hz, 48_000);
    assert_eq!(decoded.samples, samples);
}
