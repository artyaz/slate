//! FFmpeg-backed `VideoEncoder`: validated frames + mixed soundtrack in,
//! one playable vertical 9:16 H.264/AAC MP4 out (SLA-52).
//!
//! The adapter is strict before it ever spawns a process. It rejects a
//! timeline whose fps disagrees with the output profile, non-9:16 or odd
//! output dimensions, durations over 300 seconds, and frame-index sets
//! with gaps or duplicates. Frame records may arrive in any order (shot
//! jobs finish when they finish): they are sorted by `frame_index` and
//! must tile the expected range exactly before any artifact is read.
//!
//! Every input artifact is read through `ArtifactStore` under the run's
//! `ReadAuthorization`, written into an isolated per-encode temporary
//! directory, and assembled by spawning `ffmpeg` directly with an
//! argument vector (never a shell), `-nostdin`, `kill_on_drop`, a
//! bounded wall-clock timeout, and bounded stderr capture. The encoded
//! MP4 is stored back through `ArtifactStore` and returned as a verified
//! `video/mp4` reference. Caption bytes are validated as non-empty UTF-8
//! and muxed as a `mov_text` stream; they only ever appear as a file
//! path argument, never interpolated into a command string.

use slate_domain::*;
use slate_ports::*;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::io::AsyncReadExt;
use tokio::process::Command;

/// Default wall-clock bound when a request carries `timeout_secs == 0`.
pub const DEFAULT_ENCODE_TIMEOUT_SECS: u64 = 300;
/// Hard ceiling on one encode, mirroring `ProcessConfig` bounds.
pub const MAX_ENCODE_TIMEOUT_SECS: u64 = 3600;
/// Bounded stderr retained from a failed `ffmpeg` run.
const MAX_STDERR_BYTES: u64 = 64 * 1024;
static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn invalid(reason: String) -> EncoderError {
    EncoderError::InvalidTimeline { reason }
}

fn encode_failed(reason: String, retryable: bool) -> EncoderError {
    EncoderError::EncodeFailed { reason, retryable }
}

/// Map a store read failure during pre-encode validation. Missing,
/// unauthorized, or corrupt pinned inputs are invalid-timeline errors
/// (retrying the same encode cannot fix them); a storage outage is a
/// retryable encode failure.
fn map_read_error(context: &str, error: &ArtifactStoreError) -> EncoderError {
    match error {
        ArtifactStoreError::StorageFailed { .. } => {
            encode_failed(format!("{context}: {error}"), true)
        }
        _ => invalid(format!("{context}: {error}")),
    }
}

fn effective_timeout_secs(requested: u64) -> u64 {
    if requested == 0 {
        DEFAULT_ENCODE_TIMEOUT_SECS
    } else {
        requested.min(MAX_ENCODE_TIMEOUT_SECS)
    }
}

/// Strict profile/timeline validation shared by every encode path. Runs
/// before any artifact read and before any process spawn.
fn validate_profile_and_timeline(
    timeline_fps: Fps,
    profile: &OutputProfile,
    total_frames: u32,
) -> Result<(), EncoderError> {
    if timeline_fps != profile.fps {
        return Err(invalid(format!(
            "timeline fps {} does not match profile fps {}",
            timeline_fps.value(),
            profile.fps.value()
        )));
    }
    let (width, height) = (profile.width, profile.height);
    if width == 0 || height == 0 || width % 2 != 0 || height % 2 != 0 {
        return Err(invalid(format!(
            "output dimensions must be positive even integers, got {width}x{height}"
        )));
    }
    if u64::from(height) * 9 != u64::from(width) * 16 {
        return Err(invalid(format!(
            "output dimensions must be vertical 9:16, got {width}x{height}"
        )));
    }
    validate_duration(total_frames, profile.fps)
        .map_err(|e| invalid(format!("timeline duration invalid: {e}")))?;
    let video = profile.video_codec.trim().to_ascii_lowercase();
    if video != "libx264" && video != "h264" {
        return Err(invalid(format!(
            "unsupported video codec {:?}: this encoder writes libx264 (H.264)",
            profile.video_codec
        )));
    }
    let audio = profile.audio_codec.trim().to_ascii_lowercase();
    if audio != "aac" {
        return Err(invalid(format!(
            "unsupported audio codec {:?}: this encoder writes AAC",
            profile.audio_codec
        )));
    }
    Ok(())
}

/// Sort frame records by `frame_index` and verify they tile `expected`
/// exactly: contiguous coverage with zero gaps and zero duplicates.
/// This is the out-of-order join point for shot batches that finished
/// in any order (for example Shot 3 `[240, 360)`, Shot 1 `[0, 120)`,
/// Shot 2 `[120, 240)`).
pub fn sort_and_verify_frame_records(
    records: &[FrameRecord],
    expected: FrameRange,
) -> Result<Vec<FrameRecord>, EncoderError> {
    if records.is_empty() {
        return Err(invalid(format!(
            "no frames delivered for expected range [{}, {})",
            expected.start(),
            expected.end()
        )));
    }
    let mut sorted = records.to_vec();
    sorted.sort_by_key(|r| r.frame_index);
    let mut seen: HashSet<u32> = HashSet::with_capacity(sorted.len());
    for (position, record) in sorted.iter().enumerate() {
        if !seen.insert(record.frame_index) {
            return Err(invalid(format!(
                "duplicate frame index {}",
                record.frame_index
            )));
        }
        let wanted = expected
            .start()
            .saturating_add(u32::try_from(position).unwrap_or(u32::MAX));
        if record.frame_index != wanted {
            if record.frame_index > wanted {
                return Err(invalid(format!(
                    "gap in frame coverage: expected frame {wanted}, got {}",
                    record.frame_index
                )));
            }
            return Err(invalid(format!(
                "frame index {} is outside expected range [{}, {})",
                record.frame_index,
                expected.start(),
                expected.end()
            )));
        }
    }
    if sorted.len() as u32 != expected.len() {
        return Err(invalid(format!(
            "frame coverage ends at {}, expected range [{}, {})",
            sorted.last().map_or(0, |r| r.frame_index.saturating_add(1)),
            expected.start(),
            expected.end()
        )));
    }
    Ok(sorted)
}

fn format_duration_arg(total_frames: u32, fps: Fps) -> String {
    format!("{:.6}", f64::from(total_frames) / f64::from(fps.value()))
}

/// Build the exact, deterministic `ffmpeg` argument vector (excluding
/// the binary itself) for one encode. Pure and offline-testable: paths
/// are supplied by the caller, never derived from untrusted strings.
#[allow(clippy::too_many_arguments)]
pub fn build_ffmpeg_args(
    frame_pattern: &Path,
    audio_path: &Path,
    captions_path: Option<&Path>,
    output_path: &Path,
    fps: Fps,
    width: u32,
    height: u32,
    total_frames: u32,
) -> Vec<String> {
    let mut args: Vec<String> = vec![
        "-nostdin".to_string(),
        "-y".to_string(),
        "-hide_banner".to_string(),
        "-loglevel".to_string(),
        "warning".to_string(),
        "-framerate".to_string(),
        fps.value().to_string(),
        "-start_number".to_string(),
        "0".to_string(),
        "-i".to_string(),
        frame_pattern.to_string_lossy().into_owned(),
        "-i".to_string(),
        audio_path.to_string_lossy().into_owned(),
    ];
    if let Some(captions) = captions_path {
        args.push("-i".to_string());
        args.push(captions.to_string_lossy().into_owned());
    }
    args.push("-map".to_string());
    args.push("0:v:0".to_string());
    args.push("-map".to_string());
    args.push("1:a:0".to_string());
    if captions_path.is_some() {
        args.push("-map".to_string());
        args.push("2:s:0".to_string());
    }
    args.push("-vf".to_string());
    args.push(format!(
        "scale={width}:{height}:force_original_aspect_ratio=decrease,pad={width}:{height}:(ow-iw)/2:(oh-ih)/2"
    ));
    args.push("-c:v".to_string());
    args.push("libx264".to_string());
    args.push("-pix_fmt".to_string());
    args.push("yuv420p".to_string());
    args.push("-r".to_string());
    args.push(fps.value().to_string());
    args.push("-c:a".to_string());
    args.push("aac".to_string());
    args.push("-b:a".to_string());
    args.push("192k".to_string());
    if captions_path.is_some() {
        args.push("-c:s".to_string());
        args.push("mov_text".to_string());
    }
    args.push("-t".to_string());
    args.push(format_duration_arg(total_frames, fps));
    args.push("-movflags".to_string());
    args.push("+faststart".to_string());
    args.push(output_path.to_string_lossy().into_owned());
    args
}

/// Per-encode temporary directory, removed on drop (including early
/// returns from validation failures after creation).
struct TempDirGuard {
    path: PathBuf,
}
impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn make_temp_dir() -> Result<TempDirGuard, EncoderError> {
    let seq = TEMP_SEQ.fetch_add(1, Ordering::SeqCst);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let path = std::env::temp_dir().join(format!(
        "slate-ffmpeg-encode-{}-{seq}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&path).map_err(|e| {
        encode_failed(
            format!("creating encode temp dir {}: {e}", path.display()),
            true,
        )
    })?;
    Ok(TempDirGuard { path })
}

fn frame_extension(artifact: &ArtifactRef) -> &'static str {
    let media = artifact.media_type.to_ascii_lowercase();
    if media.contains("jpeg") || media.contains("jpg") {
        "jpg"
    } else {
        "png"
    }
}

fn audio_extension(artifact: &ArtifactRef) -> &'static str {
    let media = artifact.media_type.to_ascii_lowercase();
    if media.contains("mpeg") || media.contains("mp3") {
        "mp3"
    } else if media.contains("aac") || media.contains("mp4") {
        "aac"
    } else {
        "wav"
    }
}

/// Validate caption bytes and choose the container extension FFmpeg
/// should sniff them as. Content is only ever written to a file we
/// name; nothing here can reach a shell or a filtergraph string.
fn captions_extension(artifact: &ArtifactRef, bytes: &[u8]) -> Result<&'static str, EncoderError> {
    let text = std::str::from_utf8(bytes)
        .map_err(|e| invalid(format!("captions artifact is not valid UTF-8: {e}")))?;
    if text.trim().is_empty() {
        return Err(invalid("captions artifact is empty".to_string()));
    }
    if text.contains('\0') {
        return Err(invalid("captions artifact contains NUL bytes".to_string()));
    }
    let media = artifact.media_type.to_ascii_lowercase();
    if media.contains("vtt") || text.trim_start().starts_with("WEBVTT") {
        Ok("vtt")
    } else {
        Ok("srt")
    }
}

// ---------------------------------------------------------------------
// Zero-dependency fixture encoders (pure Rust, no unsafe, no crates).
// ---------------------------------------------------------------------

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

fn adler32(bytes: &[u8]) -> u32 {
    let (mut a, mut b): (u32, u32) = (1, 0);
    for &byte in bytes {
        a = (a + u32::from(byte)) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

fn png_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let mut crc_data = Vec::with_capacity(4 + data.len());
    crc_data.extend_from_slice(kind);
    crc_data.extend_from_slice(data);
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    out.extend_from_slice(&crc32(&crc_data).to_be_bytes());
}

/// Minimal valid RGB PNG of one solid colour, using uncompressed
/// (stored-block) DEFLATE inside a zlib stream. Zero dependencies, so
/// encoder tests need no image crate and no network.
pub fn encode_solid_color_png(width: u32, height: u32, rgb: [u8; 3]) -> Vec<u8> {
    assert!(width > 0 && height > 0, "PNG dimensions must be positive");
    let mut raw: Vec<u8> = Vec::with_capacity(
        (usize::try_from(height).unwrap_or(0))
            .saturating_mul(1 + 3 * usize::try_from(width).unwrap_or(0)),
    );
    for _ in 0..height {
        raw.extend_from_slice(&[0]); // filter: none
        for _ in 0..width {
            raw.extend_from_slice(&rgb);
        }
    }
    // zlib stream: header + stored DEFLATE blocks (<= 65535 B each) + Adler32.
    let mut idat: Vec<u8> = Vec::with_capacity(raw.len() + raw.len() / 65535 * 5 + 11);
    idat.extend_from_slice(&[0x78, 0x01]);
    if raw.is_empty() {
        idat.push(1);
        idat.extend_from_slice(&0u16.to_le_bytes());
        idat.extend_from_slice(&(!0u16).to_le_bytes());
    } else {
        for (index, block) in raw.chunks(65535).enumerate() {
            let is_last = (index + 1) * 65535 >= raw.len();
            idat.push(u8::from(is_last));
            let len = block.len() as u16;
            idat.extend_from_slice(&len.to_le_bytes());
            idat.extend_from_slice(&(!len).to_le_bytes());
            idat.extend_from_slice(block);
        }
    }
    idat.extend_from_slice(&adler32(&raw).to_be_bytes());

    let mut png: Vec<u8> = Vec::from(&b"\x89PNG\r\n\x1a\n"[..]);
    let mut ihdr: Vec<u8> = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]); // 8-bit truecolour, no interlace
    png_chunk(&mut png, b"IHDR", &ihdr);
    png_chunk(&mut png, b"IDAT", &idat);
    png_chunk(&mut png, b"IEND", &[]);
    png
}

/// Minimal valid PCM16 mono WAV wrapping caller-supplied samples.
pub fn encode_pcm16_wav_mono(samples: &[i16], sample_rate_hz: u32) -> Vec<u8> {
    assert!(sample_rate_hz > 0, "sample rate must be positive");
    let data_len = samples.len() * 2;
    let mut wav: Vec<u8> = Vec::with_capacity(44 + data_len);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&((36 + data_len) as u32).to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&1u16.to_le_bytes()); // mono
    wav.extend_from_slice(&sample_rate_hz.to_le_bytes());
    wav.extend_from_slice(&(sample_rate_hz * 2).to_le_bytes()); // byte rate
    wav.extend_from_slice(&2u16.to_le_bytes()); // block align
    wav.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&(data_len as u32).to_le_bytes());
    for sample in samples {
        wav.extend_from_slice(&sample.to_le_bytes());
    }
    wav
}

/// Deterministic sine-tone WAV lasting exactly `total_frames / fps`
/// seconds (the sample count is `total_frames * rate / fps`, exact
/// whenever the caller picks divisible values such as 72 frames at
/// 24 fps and 48000 Hz).
pub fn encode_sine_tone_wav(
    total_frames: u32,
    fps: Fps,
    sample_rate_hz: u32,
    frequency_hz: u32,
) -> Vec<u8> {
    let sample_count =
        (u64::from(total_frames) * u64::from(sample_rate_hz) / u64::from(fps.value())) as usize;
    let phase_step =
        2.0 * std::f64::consts::PI * f64::from(frequency_hz) / f64::from(sample_rate_hz.max(1));
    let samples: Vec<i16> = (0..sample_count)
        .map(|i| (8000.0 * (phase_step * i as f64).sin()) as i16)
        .collect();
    encode_pcm16_wav_mono(&samples, sample_rate_hz)
}

/// Encode request whose frames carry explicit `frame_index` values
/// (renderer `FrameRecord`s), so shot batches that finished out of
/// order can be joined by sorting instead of by arrival order.
#[derive(Clone, Debug, PartialEq)]
pub struct RecordsEncodeRequest {
    pub request_key: RequestKey,
    pub run_id: RunId,
    pub records: Vec<FrameRecord>,
    pub expected_range: FrameRange,
    pub timeline_fps: Fps,
    pub audio_mix: ArtifactRef,
    pub captions: Option<ArtifactRef>,
    pub profile: OutputProfile,
    pub timeout_secs: u64,
    pub cancellation: CancellationToken,
}

/// Real FFmpeg `VideoEncoder`, generic over its `ArtifactStore`. The
/// encoder is bound to one project: every input read and the output
/// write use that project with the request's run as authorization.
#[derive(Clone, Debug)]
pub struct FfmpegVideoEncoder<S> {
    store: S,
    project_id: ProjectId,
    ffmpeg_binary: PathBuf,
}

impl<S: ArtifactStore> FfmpegVideoEncoder<S> {
    /// Encoder resolving `ffmpeg` via `PATH`.
    pub fn new(store: S, project_id: ProjectId) -> Self {
        Self::with_ffmpeg_binary(store, project_id, PathBuf::from("ffmpeg"))
    }

    /// Encoder with an explicit `ffmpeg` binary path.
    pub fn with_ffmpeg_binary(store: S, project_id: ProjectId, ffmpeg_binary: PathBuf) -> Self {
        Self {
            store,
            project_id,
            ffmpeg_binary,
        }
    }

    pub fn project_id(&self) -> &ProjectId {
        &self.project_id
    }

    pub fn ffmpeg_binary(&self) -> &Path {
        &self.ffmpeg_binary
    }

    /// Encode from explicit frame records: sorts by `frame_index`,
    /// verifies exact contiguous coverage of `expected_range`, then
    /// runs the same strict pre-encode validation and assembly as the
    /// `VideoEncoder` trait path.
    pub async fn encode_records(
        &self,
        request: RecordsEncodeRequest,
    ) -> Result<EncodedFilm, EncoderError> {
        if request.cancellation.is_cancelled() {
            return Err(EncoderError::Cancelled);
        }
        let sorted = sort_and_verify_frame_records(&request.records, request.expected_range)?;
        self.encode_sorted(
            sorted,
            request.timeline_fps,
            request.request_key,
            request.run_id,
            &request.audio_mix,
            request.captions.as_ref(),
            &request.profile,
            request.timeout_secs,
            &request.cancellation,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn encode_sorted(
        &self,
        sorted: Vec<FrameRecord>,
        timeline_fps: Fps,
        request_key: RequestKey,
        run_id: RunId,
        audio_mix: &ArtifactRef,
        captions: Option<&ArtifactRef>,
        profile: &OutputProfile,
        timeout_secs: u64,
        cancellation: &CancellationToken,
    ) -> Result<EncodedFilm, EncoderError> {
        if cancellation.is_cancelled() {
            return Err(EncoderError::Cancelled);
        }
        let total_frames = sorted.len() as u32;
        validate_profile_and_timeline(timeline_fps, profile, total_frames)?;

        let auth = ReadAuthorization {
            project_id: self.project_id.clone(),
            run_id: Some(run_id.clone()),
        };
        let temp = make_temp_dir()?;

        // Read and verify EVERY input through the store before trusting
        // a single byte on disk.
        let mut frame_payloads: Vec<Vec<u8>> = Vec::with_capacity(sorted.len());
        for record in &sorted {
            if cancellation.is_cancelled() {
                return Err(EncoderError::Cancelled);
            }
            let bytes = self
                .store
                .read(&record.artifact_ref, &auth)
                .await
                .map_err(|e| {
                    map_read_error(
                        &format!("reading frame {} artifact", record.frame_index),
                        &e,
                    )
                })?;
            if bytes.is_empty() {
                return Err(invalid(format!(
                    "frame {} artifact is empty",
                    record.frame_index
                )));
            }
            frame_payloads.push(bytes);
        }
        let audio_bytes = self
            .store
            .read(audio_mix, &auth)
            .await
            .map_err(|e| map_read_error("reading audio mix artifact", &e))?;
        if audio_bytes.is_empty() {
            return Err(invalid(
                "audio mix artifact is empty: a film must carry an audio track".to_string(),
            ));
        }
        let captions_bytes = match captions {
            Some(captions_ref) => {
                let bytes = self
                    .store
                    .read(captions_ref, &auth)
                    .await
                    .map_err(|e| map_read_error("reading captions artifact", &e))?;
                Some(bytes)
            }
            None => None,
        };
        let captions_ext = match (&captions, &captions_bytes) {
            (Some(captions_ref), Some(bytes)) => Some(captions_extension(captions_ref, bytes)?),
            _ => None,
        };

        // Materialize inputs under names we choose, in timeline order.
        if let Some(first) = sorted.first() {
            let ext = frame_extension(&first.artifact_ref);
            for (position, bytes) in frame_payloads.iter().enumerate() {
                let path = temp.path.join(format!("frame_{position:06}.{ext}"));
                tokio::fs::write(&path, bytes).await.map_err(|e| {
                    encode_failed(format!("writing frame {} to temp dir: {e}", position), true)
                })?;
            }
        }
        let audio_path = temp
            .path
            .join(format!("audio.{}", audio_extension(audio_mix)));
        tokio::fs::write(&audio_path, &audio_bytes)
            .await
            .map_err(|e| encode_failed(format!("writing audio mix to temp dir: {e}"), true))?;
        let captions_path = match (&captions_bytes, captions_ext) {
            (Some(bytes), Some(ext)) => {
                let path = temp.path.join(format!("captions.{ext}"));
                tokio::fs::write(&path, bytes).await.map_err(|e| {
                    encode_failed(format!("writing captions to temp dir: {e}"), true)
                })?;
                Some(path)
            }
            _ => None,
        };

        let ext = sorted
            .first()
            .map_or("png", |r| frame_extension(&r.artifact_ref));
        let frame_pattern = temp.path.join(format!("frame_%06d.{ext}"));
        let output_path = temp.path.join("output.mp4");
        let args = build_ffmpeg_args(
            &frame_pattern,
            &audio_path,
            captions_path.as_deref(),
            &output_path,
            profile.fps,
            profile.width,
            profile.height,
            total_frames,
        );
        self.run_ffmpeg(&args, timeout_secs, cancellation).await?;

        let metadata = tokio::fs::metadata(&output_path)
            .await
            .map_err(|e| encode_failed(format!("ffmpeg produced no output file: {e}"), false))?;
        if metadata.len() == 0 {
            return Err(encode_failed(
                "ffmpeg produced an empty output file".to_string(),
                false,
            ));
        }
        if metadata.len() > crate::MAX_OUTPUT_BYTES as u64 {
            return Err(encode_failed(
                format!(
                    "encoded output {} bytes exceeds capture cap {}",
                    metadata.len(),
                    crate::MAX_OUTPUT_BYTES
                ),
                false,
            ));
        }
        let mp4_bytes = tokio::fs::read(&output_path)
            .await
            .map_err(|e| encode_failed(format!("reading encoded output: {e}"), true))?;

        let stage = StageId::new("ffmpeg-encode".to_string())
            .map_err(|e| encode_failed(format!("invalid producing stage: {e}"), false))?;
        let artifact_ref = self
            .store
            .put(PutArtifact {
                content: mp4_bytes.clone(),
                media_type: "video/mp4".to_string(),
                grant: NewArtifactGrant {
                    project_id: self.project_id.clone(),
                    run_id: Some(run_id),
                    producing_stage: stage,
                },
            })
            .await
            .map_err(|e| {
                encode_failed(
                    format!("storing encoded MP4: {e}"),
                    matches!(e, ArtifactStoreError::StorageFailed { .. }),
                )
            })?;
        if artifact_ref.media_type != "video/mp4"
            || artifact_ref.size_bytes != mp4_bytes.len() as u64
        {
            return Err(encode_failed(
                "stored MP4 reference disagrees with encoded bytes".to_string(),
                false,
            ));
        }

        Ok(EncodedFilm {
            request_key,
            artifact_ref,
            decoded: DecodedMetadata {
                duration_frames: total_frames,
                frame_count: total_frames,
                width: profile.width,
                height: profile.height,
                fps: profile.fps,
                has_audio_track: true,
                audio_stream_count: 1,
            },
        })
    }

    async fn run_ffmpeg(
        &self,
        args: &[String],
        timeout_secs: u64,
        cancellation: &CancellationToken,
    ) -> Result<(), EncoderError> {
        if cancellation.is_cancelled() {
            return Err(EncoderError::Cancelled);
        }
        let mut command = Command::new(&self.ffmpeg_binary);
        command
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let mut child = command.spawn().map_err(|e| {
            encode_failed(
                format!(
                    "failed to spawn ffmpeg binary {}: {e}",
                    self.ffmpeg_binary.display()
                ),
                false,
            )
        })?;
        let stderr_task = child.stderr.take().map(|stderr| {
            tokio::spawn(async move {
                let mut buf: Vec<u8> = Vec::new();
                let _ = stderr.take(MAX_STDERR_BYTES).read_to_end(&mut buf).await;
                buf
            })
        });
        let deadline = Instant::now() + Duration::from_secs(effective_timeout_secs(timeout_secs));
        let status = loop {
            if cancellation.is_cancelled() {
                let _ = child.kill().await;
                if let Some(task) = stderr_task {
                    let _ = task.await;
                }
                return Err(EncoderError::Cancelled);
            }
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) => {}
                Err(e) => {
                    let _ = child.kill().await;
                    if let Some(task) = stderr_task {
                        let _ = task.await;
                    }
                    return Err(encode_failed(format!("waiting on ffmpeg: {e}"), true));
                }
            }
            if Instant::now() >= deadline {
                let _ = child.kill().await;
                if let Some(task) = stderr_task {
                    let _ = task.await;
                }
                return Err(encode_failed(
                    format!(
                        "ffmpeg timed out after {}s",
                        effective_timeout_secs(timeout_secs)
                    ),
                    true,
                ));
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        };
        let stderr_bytes = match stderr_task {
            Some(task) => task.await.unwrap_or_default(),
            None => Vec::new(),
        };
        if !status.success() {
            let stderr = String::from_utf8_lossy(&stderr_bytes);
            let tail: String = stderr
                .chars()
                .rev()
                .take(2000)
                .collect::<String>()
                .chars()
                .rev()
                .collect();
            return Err(encode_failed(
                format!("ffmpeg exited with {status}: {tail}"),
                false,
            ));
        }
        Ok(())
    }
}

#[allow(async_fn_in_trait)]
impl<S: ArtifactStore> VideoEncoder for FfmpegVideoEncoder<S> {
    async fn encode(&self, request: EncodeRequest) -> Result<EncodedFilm, EncoderError> {
        if request.cancellation.is_cancelled() {
            return Err(EncoderError::Cancelled);
        }
        // The trait carries bare refs in timeline order: position `i`
        // is frame `frame_range.start() + i`. Run the same duration and
        // count validation before handing records to the shared core.
        validate_profile_and_timeline(
            request.frames.fps,
            &request.profile,
            request.frames.frame_range.len(),
        )?;
        if request.frames.frames.len() as u32 != request.frames.frame_range.len() {
            return Err(invalid(format!(
                "timeline has {} frames for range [{}, {})",
                request.frames.frames.len(),
                request.frames.frame_range.start(),
                request.frames.frame_range.end()
            )));
        }
        let records: Vec<FrameRecord> = request
            .frames
            .frames
            .iter()
            .enumerate()
            .map(|(position, artifact_ref)| FrameRecord {
                frame_index: request
                    .frames
                    .frame_range
                    .start()
                    .saturating_add(position as u32),
                artifact_ref: artifact_ref.clone(),
            })
            .collect();
        let sorted = sort_and_verify_frame_records(&records, request.frames.frame_range)?;
        self.encode_sorted(
            sorted,
            request.frames.fps,
            request.request_key,
            request.run_id,
            &request.audio_mix,
            request.captions.as_ref(),
            &request.profile,
            request.timeout_secs,
            &request.cancellation,
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex as StdMutex;

    /// In-memory `ArtifactStore` honoring per-project grants, so the
    /// offline tests exercise real read authorization with no disk
    /// store and no external binary.
    #[derive(Default)]
    struct MemStore {
        blobs: StdMutex<HashMap<String, Vec<u8>>>,
        grants: StdMutex<HashMap<(String, String), Option<RunId>>>,
    }

    impl MemStore {
        fn own(
            &self,
            auth: &ReadAuthorization,
            hash: &ContentHash,
        ) -> Result<(), ArtifactStoreError> {
            let grants = self.grants.lock().unwrap();
            let key = (
                auth.project_id.as_str().to_string(),
                hash.as_str().to_string(),
            );
            let grant_run = grants
                .get(&key)
                .ok_or_else(|| ArtifactStoreError::Unauthorized { hash: hash.clone() })?;
            if let Some(run) = grant_run {
                if auth.run_id.as_ref() != Some(run) {
                    return Err(ArtifactStoreError::Unauthorized { hash: hash.clone() });
                }
            }
            Ok(())
        }
    }

    #[allow(async_fn_in_trait)]
    impl ArtifactStore for MemStore {
        async fn put(&self, put: PutArtifact) -> Result<ArtifactRef, ArtifactStoreError> {
            let hash = ContentHash::new(crate::sha256_hex(&put.content)).unwrap();
            self.blobs
                .lock()
                .unwrap()
                .insert(hash.as_str().to_string(), put.content.clone());
            self.grants.lock().unwrap().insert(
                (
                    put.grant.project_id.as_str().to_string(),
                    hash.as_str().to_string(),
                ),
                put.grant.run_id.clone(),
            );
            Ok(ArtifactRef {
                hash,
                size_bytes: put.content.len() as u64,
                media_type: put.media_type,
                producing_stage: put.grant.producing_stage,
            })
        }
        async fn verify(
            &self,
            artifact: &ArtifactRef,
        ) -> Result<VerifiedArtifact, ArtifactStoreError> {
            Ok(VerifiedArtifact {
                size_bytes: artifact.size_bytes,
                artifact_ref: artifact.clone(),
            })
        }
        async fn read(
            &self,
            artifact: &ArtifactRef,
            auth: &ReadAuthorization,
        ) -> Result<Vec<u8>, ArtifactStoreError> {
            self.own(auth, &artifact.hash)?;
            self.blobs
                .lock()
                .unwrap()
                .get(artifact.hash.as_str())
                .cloned()
                .ok_or_else(|| ArtifactStoreError::NotFound {
                    hash: artifact.hash.clone(),
                })
        }
        async fn grant(
            &self,
            artifact: &ArtifactRef,
            auth: &ReadAuthorization,
        ) -> Result<ArtifactGrant, ArtifactStoreError> {
            self.own(auth, &artifact.hash)?;
            Ok(ArtifactGrant {
                project_id: auth.project_id.clone(),
                hash: artifact.hash.clone(),
                run_id: auth.run_id.clone(),
                producing_stage: artifact.producing_stage.clone(),
            })
        }
    }

    fn project(id: &str) -> ProjectId {
        ProjectId::new(id.to_string()).unwrap()
    }
    fn run(id: &str) -> RunId {
        RunId::new(id.to_string()).unwrap()
    }
    fn profile(width: u32, height: u32) -> OutputProfile {
        OutputProfile {
            width,
            height,
            fps: Fps::new(24).unwrap(),
            video_codec: "libx264".to_string(),
            audio_codec: "aac".to_string(),
        }
    }
    fn record(index: u32) -> FrameRecord {
        FrameRecord {
            frame_index: index,
            artifact_ref: crate::fake_ref("test-frame", &index.to_string()),
        }
    }
    fn shot_records(start: u32, count: u32) -> Vec<FrameRecord> {
        (start..start + count).map(record).collect()
    }
    async fn put_bytes(
        store: &MemStore,
        bytes: Vec<u8>,
        media_type: &str,
        project_id: &ProjectId,
        run_id: &RunId,
    ) -> ArtifactRef {
        store
            .put(PutArtifact {
                content: bytes,
                media_type: media_type.to_string(),
                grant: NewArtifactGrant {
                    project_id: project_id.clone(),
                    run_id: Some(run_id.clone()),
                    producing_stage: StageId::new("fixture".to_string()).unwrap(),
                },
            })
            .await
            .unwrap()
    }
    fn encode_request(
        frames: Vec<ArtifactRef>,
        range: FrameRange,
        timeline_fps: Fps,
        profile: OutputProfile,
    ) -> EncodeRequest {
        EncodeRequest {
            request_key: RequestKey::new("k-enc".to_string()).unwrap(),
            run_id: run("run-1"),
            frames: TimelineFrames {
                frame_range: range,
                fps: timeline_fps,
                frames,
            },
            audio_mix: crate::fake_ref("test-mix", "audio"),
            captions: None,
            profile,
            timeout_secs: 60,
            cancellation: CancellationToken::new(),
        }
    }
    fn invalid_reason(error: &EncoderError) -> String {
        match error {
            EncoderError::InvalidTimeline { reason } => reason.clone(),
            other => panic!("expected InvalidTimeline, got {other}"),
        }
    }

    #[test]
    fn out_of_order_shots_sort_to_full_coverage() {
        // Shot 3 [8,12), Shot 1 [0,4), Shot 2 [4,8) delivered scrambled.
        let mut delivered = shot_records(8, 4);
        delivered.extend(shot_records(0, 4));
        delivered.extend(shot_records(4, 4));
        let sorted =
            sort_and_verify_frame_records(&delivered, FrameRange::new(0, 12).unwrap()).unwrap();
        let indices: Vec<u32> = sorted.iter().map(|r| r.frame_index).collect();
        assert_eq!(indices, (0..12).collect::<Vec<u32>>());
    }

    #[test]
    fn sorting_rejects_gaps_duplicates_and_out_of_range() {
        let mut gapped = shot_records(0, 6);
        gapped.retain(|r| r.frame_index != 3);
        let err =
            sort_and_verify_frame_records(&gapped, FrameRange::new(0, 6).unwrap()).unwrap_err();
        assert!(invalid_reason(&err).contains("gap"), "{err}");

        let mut duplicated = shot_records(0, 4);
        duplicated.push(record(2));
        let err =
            sort_and_verify_frame_records(&duplicated, FrameRange::new(0, 4).unwrap()).unwrap_err();
        assert!(invalid_reason(&err).contains("duplicate"), "{err}");

        let err =
            sort_and_verify_frame_records(&shot_records(1, 4), FrameRange::new(0, 4).unwrap())
                .unwrap_err();
        assert!(invalid_reason(&err).contains("gap"), "{err}");
    }

    #[tokio::test]
    async fn rejects_timeline_profile_fps_mismatch_before_spawn() {
        let encoder = FfmpegVideoEncoder::new(MemStore::default(), project("proj-a"));
        let frames = vec![
            crate::fake_ref("f", "0"),
            crate::fake_ref("f", "1"),
            crate::fake_ref("f", "2"),
        ];
        let err = encoder
            .encode(encode_request(
                frames,
                FrameRange::new(0, 3).unwrap(),
                Fps::new(30).unwrap(),
                profile(1080, 1920),
            ))
            .await
            .unwrap_err();
        assert!(invalid_reason(&err).contains("does not match"), "{err}");
    }

    #[tokio::test]
    async fn rejects_odd_and_non_9x16_dimensions() {
        let encoder = FfmpegVideoEncoder::new(MemStore::default(), project("proj-a"));
        for (width, height) in [(1079, 1920), (1080, 1919), (1080, 1080), (0, 1920)] {
            let frames = vec![crate::fake_ref("f", "0")];
            let err = encoder
                .encode(encode_request(
                    frames,
                    FrameRange::new(0, 1).unwrap(),
                    Fps::new(24).unwrap(),
                    profile(width, height),
                ))
                .await
                .unwrap_err();
            assert!(
                invalid_reason(&err).contains("dimensions"),
                "{width}x{height}: {err}"
            );
        }
    }

    #[tokio::test]
    async fn rejects_duration_over_300_seconds() {
        let encoder = FfmpegVideoEncoder::new(MemStore::default(), project("proj-a"));
        // 7201 frames at 24 fps is one frame past the 300s bound.
        let err = encoder
            .encode(encode_request(
                vec![],
                FrameRange::new(0, 7201).unwrap(),
                Fps::new(24).unwrap(),
                profile(1080, 1920),
            ))
            .await
            .unwrap_err();
        assert!(invalid_reason(&err).contains("300s"), "{err}");
    }

    #[tokio::test]
    async fn rejects_missing_artifact_before_spawn() {
        let encoder = FfmpegVideoEncoder::new(MemStore::default(), project("proj-a"));
        let frames = vec![crate::fake_ref("f", "0"), crate::fake_ref("f", "1")];
        let err = encoder
            .encode(encode_request(
                frames,
                FrameRange::new(0, 2).unwrap(),
                Fps::new(24).unwrap(),
                profile(1080, 1920),
            ))
            .await
            .unwrap_err();
        assert!(invalid_reason(&err).contains("reading frame 0"), "{err}");
    }

    #[tokio::test]
    async fn rejects_unauthorized_artifact_before_spawn() {
        let store = MemStore::default();
        let other_project = project("proj-b");
        let run_id = run("run-1");
        let mut frames = Vec::new();
        for index in 0..2 {
            frames.push(
                put_bytes(
                    &store,
                    encode_solid_color_png(8, 8, [index, 0, 0]),
                    "image/png",
                    &other_project,
                    &run_id,
                )
                .await,
            );
        }
        put_bytes(
            &store,
            encode_sine_tone_wav(2, Fps::new(24).unwrap(), 48000, 440),
            "audio/wav",
            &other_project,
            &run_id,
        )
        .await;
        let encoder = FfmpegVideoEncoder::new(store, project("proj-a"));
        let err = encoder
            .encode(encode_request(
                frames,
                FrameRange::new(0, 2).unwrap(),
                Fps::new(24).unwrap(),
                profile(1080, 1920),
            ))
            .await
            .unwrap_err();
        assert!(invalid_reason(&err).contains("unauthorized"), "{err}");
    }

    #[tokio::test]
    async fn rejects_non_utf8_captions_before_spawn() {
        let store = MemStore::default();
        let project_id = project("proj-a");
        let run_id = run("run-1");
        let mut frames = Vec::new();
        for index in 0..2u8 {
            frames.push(
                put_bytes(
                    &store,
                    encode_solid_color_png(8, 8, [index, 0, 0]),
                    "image/png",
                    &project_id,
                    &run_id,
                )
                .await,
            );
        }
        let audio = put_bytes(
            &store,
            encode_sine_tone_wav(2, Fps::new(24).unwrap(), 48000, 440),
            "audio/wav",
            &project_id,
            &run_id,
        )
        .await;
        let captions = put_bytes(
            &store,
            vec![0xFF, 0xFE, 0x00],
            "application/x-subrip",
            &project_id,
            &run_id,
        )
        .await;
        let encoder = FfmpegVideoEncoder::new(store, project_id);
        let mut request = encode_request(
            frames,
            FrameRange::new(0, 2).unwrap(),
            Fps::new(24).unwrap(),
            profile(1080, 1920),
        );
        request.audio_mix = audio;
        request.captions = Some(captions);
        let err = encoder.encode(request).await.unwrap_err();
        assert!(invalid_reason(&err).contains("UTF-8"), "{err}");
    }

    #[tokio::test]
    async fn encode_records_rejects_gap_before_any_read() {
        let encoder = FfmpegVideoEncoder::new(MemStore::default(), project("proj-a"));
        let mut records = shot_records(0, 4);
        records.retain(|r| r.frame_index != 1);
        let err = encoder
            .encode_records(RecordsEncodeRequest {
                request_key: RequestKey::new("k-gap".to_string()).unwrap(),
                run_id: run("run-1"),
                records,
                expected_range: FrameRange::new(0, 4).unwrap(),
                timeline_fps: Fps::new(24).unwrap(),
                audio_mix: crate::fake_ref("test-mix", "audio"),
                captions: None,
                profile: profile(1080, 1920),
                timeout_secs: 60,
                cancellation: CancellationToken::new(),
            })
            .await
            .unwrap_err();
        assert!(invalid_reason(&err).contains("gap"), "{err}");
    }

    #[tokio::test]
    async fn cancelled_request_is_rejected() {
        let encoder = FfmpegVideoEncoder::new(MemStore::default(), project("proj-a"));
        let token = CancellationToken::new();
        token.cancel();
        let mut request = encode_request(
            vec![crate::fake_ref("f", "0")],
            FrameRange::new(0, 1).unwrap(),
            Fps::new(24).unwrap(),
            profile(1080, 1920),
        );
        request.cancellation = token;
        let err = encoder.encode(request).await.unwrap_err();
        assert!(matches!(err, EncoderError::Cancelled), "{err}");
    }

    #[test]
    fn ffmpeg_argv_is_exact_and_deterministic() {
        let fps = Fps::new(24).unwrap();
        let with_captions = build_ffmpeg_args(
            Path::new("/tmp/enc/frame_%06d.png"),
            Path::new("/tmp/enc/audio.wav"),
            Some(Path::new("/tmp/enc/captions.srt")),
            Path::new("/tmp/enc/output.mp4"),
            fps,
            1080,
            1920,
            72,
        );
        let expected: Vec<String> = [
            "-nostdin", "-y", "-hide_banner", "-loglevel", "warning",
            "-framerate", "24", "-start_number", "0", "-i", "/tmp/enc/frame_%06d.png",
            "-i", "/tmp/enc/audio.wav",
            "-i", "/tmp/enc/captions.srt",
            "-map", "0:v:0", "-map", "1:a:0", "-map", "2:s:0",
            "-vf", "scale=1080:1920:force_original_aspect_ratio=decrease,pad=1080:1920:(ow-iw)/2:(oh-ih)/2",
            "-c:v", "libx264", "-pix_fmt", "yuv420p", "-r", "24",
            "-c:a", "aac", "-b:a", "192k",
            "-c:s", "mov_text",
            "-t", "3.000000",
            "-movflags", "+faststart",
            "/tmp/enc/output.mp4",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(with_captions, expected);
        assert_eq!(with_captions[0], "-nostdin");

        let plain = build_ffmpeg_args(
            Path::new("/tmp/enc/frame_%06d.png"),
            Path::new("/tmp/enc/audio.wav"),
            None,
            Path::new("/tmp/enc/output.mp4"),
            fps,
            1080,
            1920,
            360,
        );
        assert!(!plain.iter().any(|a| a == "mov_text" || a == "2:s:0"));
        assert!(plain.windows(2).any(|w| w == ["-t", "15.000000"]));
    }

    #[test]
    fn png_and_wav_fixture_shapes_are_valid_headers() {
        let png = encode_solid_color_png(64, 114, [200, 30, 30]);
        assert_eq!(&png[0..8], b"\x89PNG\r\n\x1a\n");
        assert_eq!(&png[12..16], b"IHDR");
        assert_eq!(u32::from_be_bytes(png[16..20].try_into().unwrap()), 64);
        assert_eq!(u32::from_be_bytes(png[20..24].try_into().unwrap()), 114);
        assert_eq!(&png[png.len() - 12..png.len() - 8], &[0, 0, 0, 0]);
        assert_eq!(&png[png.len() - 8..png.len() - 4], b"IEND");

        let wav = encode_sine_tone_wav(72, Fps::new(24).unwrap(), 48000, 440);
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(u32::from_le_bytes(wav[24..28].try_into().unwrap()), 48000);
        // 72 frames at 24 fps = 3s at 48 kHz mono PCM16.
        assert_eq!(wav.len(), 44 + 144_000 * 2);
        let silent = encode_pcm16_wav_mono(&[0, 0, 0], 22050);
        assert_eq!(silent.len(), 44 + 6);
    }

    fn find_binary(name: &str) -> PathBuf {
        for candidate in [
            PathBuf::from(format!("/opt/homebrew/bin/{name}")),
            PathBuf::from(format!("/usr/local/bin/{name}")),
            PathBuf::from(name),
        ] {
            let runs = std::process::Command::new(&candidate)
                .arg("-version")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .map(|s| s.success())
                .unwrap_or(false);
            if runs {
                return candidate;
            }
        }
        panic!("{name} binary not found; install ffmpeg/ffprobe to run this test");
    }

    fn probe_json(ffprobe: &Path, file: &Path) -> String {
        let output = std::process::Command::new(ffprobe)
            .args([
                "-v",
                "error",
                "-print_format",
                "json",
                "-show_format",
                "-show_streams",
                "-count_frames",
            ])
            .arg(file)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "ffprobe failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    fn json_number_after(json: &str, key: &str) -> f64 {
        let needle = format!("\"{key}\": ");
        let start = json
            .find(&needle)
            .unwrap_or_else(|| panic!("key {key} missing in {json}"))
            + needle.len();
        let rest = &json[start..];
        let token: String = rest
            .trim_start()
            .trim_start_matches('"')
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == '.' || *c == '-')
            .collect();
        token
            .parse()
            .unwrap_or_else(|_| panic!("key {key} not numeric in {json}"))
    }

    #[tokio::test]
    #[ignore = "requires ffmpeg and ffprobe binaries"]
    async fn real_ffmpeg_encodes_out_of_order_three_shot_9x16_mp4() {
        use slate_storage::LocalArtifactStore;

        let ffmpeg = find_binary("ffmpeg");
        let ffprobe = find_binary("ffprobe");
        let fps = Fps::new(24).unwrap();
        let total_frames: u32 = 72; // 3 shots x 24 frames at 24 fps = 3.0s
        let project_id = project("proj-it");
        let run_id = run("run-1");

        let seq = TEMP_SEQ.fetch_add(1, Ordering::SeqCst);
        let root =
            std::env::temp_dir().join(format!("slate-ffmpeg-it-{}-{seq}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let store_dir = root.join("store");
        let store = LocalArtifactStore::new(&store_dir).unwrap();
        let auth = ReadAuthorization {
            project_id: project_id.clone(),
            run_id: Some(run_id.clone()),
        };

        // Three shots, distinct solid colours, delivered Shot3/Shot1/Shot2.
        let colors: [[u8; 3]; 3] = [[200, 30, 30], [30, 200, 30], [30, 30, 200]];
        let mut shots: Vec<Vec<FrameRecord>> = Vec::new();
        for (shot, color) in colors.iter().enumerate() {
            let png = encode_solid_color_png(64, 114, *color);
            let artifact = store
                .put(PutArtifact {
                    content: png,
                    media_type: "image/png".to_string(),
                    grant: NewArtifactGrant {
                        project_id: project_id.clone(),
                        run_id: Some(run_id.clone()),
                        producing_stage: StageId::new("fixture-shot".to_string()).unwrap(),
                    },
                })
                .await
                .unwrap();
            let start = (shot as u32) * 24;
            shots.push(
                (start..start + 24)
                    .map(|frame_index| FrameRecord {
                        frame_index,
                        artifact_ref: artifact.clone(),
                    })
                    .collect(),
            );
        }
        let mut delivered: Vec<FrameRecord> = Vec::new();
        delivered.extend(shots[2].iter().cloned()); // Shot 3 first
        delivered.extend(shots[0].iter().cloned()); // then Shot 1
        delivered.extend(shots[1].iter().cloned()); // then Shot 2

        let audio = store
            .put(PutArtifact {
                content: encode_sine_tone_wav(total_frames, fps, 48000, 440),
                media_type: "audio/wav".to_string(),
                grant: NewArtifactGrant {
                    project_id: project_id.clone(),
                    run_id: Some(run_id.clone()),
                    producing_stage: StageId::new("fixture-mix".to_string()).unwrap(),
                },
            })
            .await
            .unwrap();
        let srt = "1\r\n00:00:00,000 --> 00:00:01,500\r\nThe bead waits.\r\n\r\n2\r\n00:00:01,500 --> 00:00:03,000\r\nThe flower blooms.\r\n";
        let captions = store
            .put(PutArtifact {
                content: srt.as_bytes().to_vec(),
                media_type: "application/x-subrip".to_string(),
                grant: NewArtifactGrant {
                    project_id: project_id.clone(),
                    run_id: Some(run_id.clone()),
                    producing_stage: StageId::new("fixture-captions".to_string()).unwrap(),
                },
            })
            .await
            .unwrap();

        let encoder = FfmpegVideoEncoder::with_ffmpeg_binary(
            store.clone(),
            project_id.clone(),
            ffmpeg.clone(),
        );
        let make_request = |key: &str, captions: Option<ArtifactRef>| RecordsEncodeRequest {
            request_key: RequestKey::new(key.to_string()).unwrap(),
            run_id: run_id.clone(),
            records: delivered.clone(),
            expected_range: FrameRange::new(0, total_frames).unwrap(),
            timeline_fps: fps,
            audio_mix: audio.clone(),
            captions,
            profile: profile(1080, 1920),
            timeout_secs: 120,
            cancellation: CancellationToken::new(),
        };

        // Plain encode through the records (out-of-order) path.
        let film = encoder
            .encode_records(make_request("k-it-plain", None))
            .await
            .unwrap();
        assert_eq!(film.artifact_ref.media_type, "video/mp4");
        assert_eq!(film.decoded.frame_count, total_frames);
        assert_eq!(film.decoded.duration_frames, total_frames);
        assert_eq!(film.decoded.width, 1080);
        assert_eq!(film.decoded.height, 1920);
        assert!(film.decoded.has_audio_track);
        assert_eq!(film.decoded.audio_stream_count, 1);

        let plain_path = root.join("plain.mp4");
        let plain_bytes = store.read(&film.artifact_ref, &auth).await.unwrap();
        std::fs::write(&plain_path, &plain_bytes).unwrap();
        let plain_json = probe_json(&ffprobe, &plain_path);
        assert!(
            plain_json.contains("\"codec_name\": \"h264\""),
            "{plain_json}"
        );
        assert!(
            plain_json.contains("\"codec_name\": \"aac\""),
            "{plain_json}"
        );
        assert_eq!(json_number_after(&plain_json, "width"), 1080.0);
        assert_eq!(json_number_after(&plain_json, "height"), 1920.0);
        assert_eq!(json_number_after(&plain_json, "nb_read_frames"), 72.0);
        let plain_duration = json_number_after(&plain_json, "duration");
        assert!(
            (plain_duration - 3.0).abs() < 0.05,
            "duration {plain_duration} not within 0.05s of 3.0: {plain_json}"
        );

        // Captioned encode: subtitle stream must be muxed as mov_text.
        let captioned = encoder
            .encode_records(make_request("k-it-captioned", Some(captions)))
            .await
            .unwrap();
        let captioned_path = root.join("captioned.mp4");
        let captioned_bytes = store.read(&captioned.artifact_ref, &auth).await.unwrap();
        std::fs::write(&captioned_path, &captioned_bytes).unwrap();
        let captioned_json = probe_json(&ffprobe, &captioned_path);
        assert!(
            captioned_json.contains("\"codec_name\": \"h264\""),
            "{captioned_json}"
        );
        assert!(
            captioned_json.contains("\"codec_name\": \"aac\""),
            "{captioned_json}"
        );
        assert!(
            captioned_json.contains("\"codec_name\": \"mov_text\""),
            "{captioned_json}"
        );
        assert_eq!(json_number_after(&captioned_json, "nb_read_frames"), 72.0);
        let captioned_duration = json_number_after(&captioned_json, "duration");
        assert!(
            (captioned_duration - 3.0).abs() < 0.05,
            "duration {captioned_duration} not within 0.05s of 3.0: {captioned_json}"
        );

        let _ = std::fs::remove_dir_all(&root);
    }
}
