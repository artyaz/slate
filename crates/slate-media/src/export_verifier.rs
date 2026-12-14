//! Post-encode export verification (SLA-61): probe the encoded file,
//! fully decode it, and compare both against the expected timeline.
//!
//! The pure core, [`verify_probed_export`], takes a [`ProbedExport`]
//! (dimensions, counted frames, stream counts and durations, A/V start
//! offsets, plus full-stream decode results) and an
//! [`ExpectedExportSpec`], and either accepts it with a
//! [`VerifiedExportReport`] or rejects it with specific
//! [`ExportRejectionReason`]s. It runs 100% offline: unit tests feed it
//! hand-built probes, including a complete 300-second fixture.
//!
//! [`ExportVerifier::verify_file`] (and the free
//! [`probe_and_verify_file`]) populate a `ProbedExport` from the real
//! binaries: `ffprobe -v error -print_format json -show_format
//! -show_streams -count_frames` for metadata and
//! `ffmpeg -nostdin -v error -i <file> -map 0 -f null -` to decode
//! every stream and every frame, so a corrupt last frame, truncated
//! tail, or corrupt secondary stream is always caught.
//! Both children run with an argument vector (never a shell),
//! `-nostdin`, `kill_on_drop`, a bounded wall-clock timeout, and pipes
//! drained to EOF under a retained-bytes cap. Files larger than
//! `max_export_bytes` are rejected before any process is spawned.

use slate_domain::Fps;
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;

/// Absolute duration ceiling for one export, in milliseconds (the
/// 300-second short-form maximum, inclusive).
pub const MAX_EXPORT_DURATION_MS: u64 = 300_000;
/// Default audiovisual duration tolerance: audio and video durations
/// may differ by at most this many milliseconds.
pub const DEFAULT_MAX_AV_DRIFT_MS: u64 = 100;
/// Default A/V synchronization tolerance: stream start-time offsets
/// may differ by at most this many milliseconds.
pub const DEFAULT_MAX_SYNC_OFFSET_MS: u64 = 100;
/// Default ceiling on one export file (512 MiB, mirroring the encoder).
pub const DEFAULT_MAX_EXPORT_BYTES: u64 = 512 * 1024 * 1024;
/// Floating-point tolerance for comparing the measured frame rate
/// against the expected frame rate.
const FPS_TOLERANCE: f64 = 0.01;
/// Default wall-clock bound for the `ffprobe` run.
pub const DEFAULT_VERIFY_PROBE_TIMEOUT_SECS: u64 = 120;
/// Default wall-clock bound for the full-stream decode run.
pub const DEFAULT_VERIFY_DECODE_TIMEOUT_SECS: u64 = 300;
/// Bounded stderr retained from a failed `ffprobe` run.
const MAX_STDERR_BYTES: usize = 64 * 1024;
/// Bounded stdout retained from `ffprobe` (its JSON report).
const MAX_PROBE_STDOUT_BYTES: usize = 4 * 1024 * 1024;
/// Bounded stderr retained from the decode run (error lines only).
const MAX_DECODE_STDERR_BYTES: usize = 256 * 1024;
/// Maximum decode-error lines retained in a [`ProbedExport`].
const MAX_DECODE_ERROR_LINES: usize = 32;

/// One specific reason an export was rejected. A rejected export
/// carries every applicable reason, so callers can surface all of
/// them instead of fixing one defect at a time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExportRejectionReason {
    /// Dimensions are not exact vertical 9:16, or disagree with the
    /// expected dimensions.
    InvalidVerticalFraming {
        actual_width: u32,
        actual_height: u32,
        expected_width: u32,
        expected_height: u32,
    },
    /// No video stream was found.
    MissingVideoStream,
    /// A soundtrack was required but no audio stream was found.
    MissingAudioStream,
    /// Frame count or duration exceeds the absolute ceiling
    /// (`fps * 300` frames / 300 seconds).
    OverlengthExport {
        actual_frames: u32,
        max_frames: u32,
        actual_duration_ms: u64,
        max_duration_ms: u64,
    },
    /// Decoded frame count disagrees with the expected timeline
    /// (truncated, missing, or extra frames within the ceiling).
    FrameCountMismatch {
        actual_frames: u32,
        expected_frames: u32,
    },
    /// Measured video duration disagrees with the expected timeline
    /// duration by more than the tolerance.
    TimelineDurationMismatch {
        actual_duration_ms: u64,
        expected_duration_ms: u64,
        tolerance_ms: u64,
    },
    /// Measured frame rate is missing or disagrees with the expected
    /// frame rate (`actual_fps` is `None` when the probe reported no
    /// frame rate).
    FrameRateMismatch {
        actual_fps: Option<Fps>,
        expected_fps: Fps,
    },
    /// Full-stream decode reported errors, or the last frame did not
    /// decode (corrupt bitstream, truncated tail, corrupt last frame).
    CorruptFrame { detail: String },
    /// Audio duration disagrees with the video duration by more than
    /// the tolerance.
    AudioLengthMismatch {
        audio_duration_ms: u64,
        video_duration_ms: u64,
        tolerance_ms: u64,
    },
    /// Audio and video stream start times drift apart by more than
    /// the allowed synchronization offset.
    AvSyncDrift { offset_ms: u64, max_offset_ms: u64 },
    /// The file exceeds `max_export_bytes`; rejected before probing.
    FileTooLarge { actual_bytes: u64, max_bytes: u64 },
    /// The file could not be probed at all (missing/unreadable file,
    /// `ffprobe` spawn failure, timeout, or non-zero exit).
    ProbeFailed { detail: String },
}

fn escaped(s: &str) -> String {
    s.escape_debug().to_string()
}

impl fmt::Display for ExportRejectionReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidVerticalFraming {
                actual_width,
                actual_height,
                expected_width,
                expected_height,
            } => write!(
                f,
                "export framing is {actual_width}x{actual_height}, expected vertical 9:16 {expected_width}x{expected_height}"
            ),
            Self::MissingVideoStream => write!(f, "export has no video stream"),
            Self::MissingAudioStream => write!(f, "export has no audio stream"),
            Self::OverlengthExport {
                actual_frames,
                max_frames,
                actual_duration_ms,
                max_duration_ms,
            } => write!(
                f,
                "export is overlength: {actual_frames} frames (max {max_frames}), {actual_duration_ms} ms (max {max_duration_ms} ms)"
            ),
            Self::FrameCountMismatch {
                actual_frames,
                expected_frames,
            } => write!(
                f,
                "export frame count {actual_frames} does not match expected {expected_frames}"
            ),
            Self::TimelineDurationMismatch {
                actual_duration_ms,
                expected_duration_ms,
                tolerance_ms,
            } => write!(
                f,
                "export video duration {actual_duration_ms} ms does not match expected timeline duration {expected_duration_ms} ms within tolerance {tolerance_ms} ms"
            ),
            Self::FrameRateMismatch {
                actual_fps,
                expected_fps,
            } => match actual_fps {
                Some(actual) => write!(
                    f,
                    "export frame rate {} fps does not match expected {} fps",
                    actual.value(),
                    expected_fps.value()
                ),
                None => write!(
                    f,
                    "export frame rate is missing, expected {} fps",
                    expected_fps.value()
                ),
            },
            Self::CorruptFrame { detail } => {
                write!(f, "export failed full-stream decode: {}", escaped(detail))
            }
            Self::AudioLengthMismatch {
                audio_duration_ms,
                video_duration_ms,
                tolerance_ms,
            } => write!(
                f,
                "audio length {audio_duration_ms} ms differs from video length {video_duration_ms} ms by more than tolerance {tolerance_ms} ms"
            ),
            Self::AvSyncDrift {
                offset_ms,
                max_offset_ms,
            } => write!(
                f,
                "audio/video start offset {offset_ms} ms exceeds maximum {max_offset_ms} ms"
            ),
            Self::FileTooLarge {
                actual_bytes,
                max_bytes,
            } => write!(
                f,
                "export size {actual_bytes} bytes exceeds maximum {max_bytes} bytes"
            ),
            Self::ProbeFailed { detail } => {
                write!(f, "export could not be probed: {}", escaped(detail))
            }
        }
    }
}
impl std::error::Error for ExportRejectionReason {}

/// Measured properties of one encoded export, as populated from
/// `ffprobe`/`ffmpeg` by [`ExportVerifier`] or by hand in offline
/// tests. Durations and start offsets are milliseconds; a zero video
/// duration falls back to the container duration during verification.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProbedExport {
    pub width: u32,
    pub height: u32,
    /// Decoded (counted) video frames.
    pub frame_count: u32,
    /// Measured frame rate, when the probe reported one.
    pub fps: Option<Fps>,
    pub video_duration_ms: u64,
    /// First audio stream duration; `None` when there is no audio.
    pub audio_duration_ms: Option<u64>,
    pub container_duration_ms: u64,
    pub video_stream_count: u32,
    pub audio_stream_count: u32,
    pub video_start_ms: i64,
    pub audio_start_ms: i64,
    /// Error lines from the full-stream decode (`ffmpeg -f null -`).
    pub decode_errors: Vec<String>,
    /// Whether the final frame decoded during the full-stream decode.
    pub last_frame_decoded: bool,
    pub size_bytes: u64,
}
/// What a correct export must look like: the expected timeline.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExpectedExportSpec {
    pub width: u32,
    pub height: u32,
    pub fps: Fps,
    pub expected_frames: u32,
    pub require_audio: bool,
    /// Absolute duration ceiling in milliseconds (default 300_000).
    pub max_duration_ms: u64,
    pub max_av_drift_ms: u64,
    pub max_sync_offset_ms: u64,
    /// Tolerance in milliseconds for the measured video duration
    /// against [`ExpectedExportSpec::expected_duration_ms`]
    /// (default: one frame at `fps`).
    pub duration_tolerance_ms: u64,
}
impl ExpectedExportSpec {
    /// A soundtrack-bearing vertical export on the 300-second ceiling
    /// with the default 100 ms drift/sync tolerances.
    pub fn new(width: u32, height: u32, fps: Fps, expected_frames: u32) -> Self {
        Self {
            width,
            height,
            fps,
            expected_frames,
            require_audio: true,
            max_duration_ms: MAX_EXPORT_DURATION_MS,
            max_av_drift_ms: DEFAULT_MAX_AV_DRIFT_MS,
            max_sync_offset_ms: DEFAULT_MAX_SYNC_OFFSET_MS,
            duration_tolerance_ms: 1000u64.div_ceil(u64::from(fps.value())),
        }
    }
    pub fn with_require_audio(mut self, require_audio: bool) -> Self {
        self.require_audio = require_audio;
        self
    }
    pub fn with_max_duration_ms(mut self, max_duration_ms: u64) -> Self {
        self.max_duration_ms = max_duration_ms;
        self
    }
    pub fn with_tolerances(mut self, max_av_drift_ms: u64, max_sync_offset_ms: u64) -> Self {
        self.max_av_drift_ms = max_av_drift_ms;
        self.max_sync_offset_ms = max_sync_offset_ms;
        self
    }
    pub fn with_duration_tolerance_ms(mut self, duration_tolerance_ms: u64) -> Self {
        self.duration_tolerance_ms = duration_tolerance_ms;
        self
    }
    /// Frame ceiling implied by `max_duration_ms` at this fps:
    /// `fps * max_duration_ms / 1000` (7200 at 24 fps / 300 s).
    pub fn max_frames(&self) -> u64 {
        u64::from(self.fps.value())
            .checked_mul(self.max_duration_ms)
            .map_or(u64::MAX, |product| product / 1000)
    }
    /// Duration of the expected timeline in milliseconds.
    pub fn expected_duration_ms(&self) -> u64 {
        u64::from(self.expected_frames)
            .checked_mul(1000)
            .map_or(u64::MAX, |ms| ms / u64::from(self.fps.value()))
    }
}

/// Accepted-export measurements, copied from the verified probe.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiedExportReport {
    pub width: u32,
    pub height: u32,
    pub frame_count: u32,
    pub fps: Fps,
    pub video_duration_ms: u64,
    pub audio_duration_ms: Option<u64>,
    pub container_duration_ms: u64,
    pub video_stream_count: u32,
    pub audio_stream_count: u32,
    pub size_bytes: u64,
}

/// Bounded binary configuration for [`ExportVerifier`]: child paths,
/// wall-clock timeouts, and the pre-probe size ceiling.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExportVerifierConfig {
    pub ffmpeg_binary: PathBuf,
    pub ffprobe_binary: PathBuf,
    pub probe_timeout_secs: u64,
    pub decode_timeout_secs: u64,
    pub max_export_bytes: u64,
}
impl ExportVerifierConfig {
    /// Binaries resolved via `PATH`, default timeouts and size cap.
    pub fn new() -> Self {
        Self::default()
    }
    pub fn with_binaries(
        ffmpeg_binary: impl Into<PathBuf>,
        ffprobe_binary: impl Into<PathBuf>,
    ) -> Self {
        Self {
            ffmpeg_binary: ffmpeg_binary.into(),
            ffprobe_binary: ffprobe_binary.into(),
            ..Self::default()
        }
    }
    pub fn with_timeouts(mut self, probe_timeout_secs: u64, decode_timeout_secs: u64) -> Self {
        self.probe_timeout_secs = probe_timeout_secs;
        self.decode_timeout_secs = decode_timeout_secs;
        self
    }
    pub fn with_max_export_bytes(mut self, max_export_bytes: u64) -> Self {
        self.max_export_bytes = max_export_bytes;
        self
    }
}
impl Default for ExportVerifierConfig {
    fn default() -> Self {
        Self {
            ffmpeg_binary: PathBuf::from("ffmpeg"),
            ffprobe_binary: PathBuf::from("ffprobe"),
            probe_timeout_secs: DEFAULT_VERIFY_PROBE_TIMEOUT_SECS,
            decode_timeout_secs: DEFAULT_VERIFY_DECODE_TIMEOUT_SECS,
            max_export_bytes: DEFAULT_MAX_EXPORT_BYTES,
        }
    }
}

/// Pure, offline verification of one probed export against the
/// expected timeline. Collects every applicable
/// [`ExportRejectionReason`]; an empty list is acceptance, reported
/// as a [`VerifiedExportReport`].
///
/// Checks, in order: exact vertical 9:16 framing matching the
/// expected dimensions; required video (and, when required, audio)
/// streams; full-stream decode integrity; the absolute ceiling
/// (more frames than `fps * 300`, or a video/container duration past
/// 300 s by more than one frame — container rounding alone never
/// rejects an exactly-at-ceiling file); exact frame coverage against
/// the expected timeline; measured video duration against
/// [`ExpectedExportSpec::expected_duration_ms`] within
/// `duration_tolerance_ms`; measured frame rate against the expected
/// frame rate; audio-vs-video duration drift; and A/V start-time
/// synchronization.
pub fn verify_probed_export(
    probe: &ProbedExport,
    expected: &ExpectedExportSpec,
) -> Result<VerifiedExportReport, Vec<ExportRejectionReason>> {
    let mut reasons: Vec<ExportRejectionReason> = Vec::new();
    let video_duration_ms = if probe.video_duration_ms == 0 {
        probe.container_duration_ms
    } else {
        probe.video_duration_ms
    };

    // Vertical 9:16 framing: exact ratio and expected dimensions.
    let is_vertical_9_16 = probe.width > 0
        && probe.height > 0
        && u64::from(probe.width) * 16 == u64::from(probe.height) * 9;
    if !is_vertical_9_16 || probe.width != expected.width || probe.height != expected.height {
        reasons.push(ExportRejectionReason::InvalidVerticalFraming {
            actual_width: probe.width,
            actual_height: probe.height,
            expected_width: expected.width,
            expected_height: expected.height,
        });
    }

    // Required streams.
    if probe.video_stream_count == 0 {
        reasons.push(ExportRejectionReason::MissingVideoStream);
    }
    if expected.require_audio && probe.audio_stream_count == 0 {
        reasons.push(ExportRejectionReason::MissingAudioStream);
    }

    // Full-stream decode integrity (catches a corrupt last frame).
    let mut corrupt_details: Vec<String> = probe
        .decode_errors
        .iter()
        .map(|line| line.trim().to_string())
        .filter(|line| !line.is_empty())
        .collect();
    if !probe.last_frame_decoded {
        corrupt_details.push("last frame did not decode".to_string());
    }
    if !corrupt_details.is_empty() {
        reasons.push(ExportRejectionReason::CorruptFrame {
            detail: corrupt_details.join("; "),
        });
    }

    // Exact duration ceiling and frame coverage. One frame of
    // container-duration grace keeps a file sitting exactly on the
    // 300 s ceiling acceptable when container rounding reports a
    // few milliseconds past it; the frame count itself is exact.
    let max_frames = expected.max_frames();
    let frame_grace_ms = 1000u64.div_ceil(u64::from(expected.fps.value()));
    let duration_ceiling_ms = expected.max_duration_ms.saturating_add(frame_grace_ms);
    let actual_duration_ms = video_duration_ms.max(probe.container_duration_ms);
    let overlong = u64::from(probe.frame_count) > max_frames
        || video_duration_ms > duration_ceiling_ms
        || probe.container_duration_ms > duration_ceiling_ms;
    if overlong {
        reasons.push(ExportRejectionReason::OverlengthExport {
            actual_frames: probe.frame_count,
            max_frames: u32::try_from(max_frames).unwrap_or(u32::MAX),
            actual_duration_ms,
            max_duration_ms: expected.max_duration_ms,
        });
    } else if probe.frame_count != expected.expected_frames {
        reasons.push(ExportRejectionReason::FrameCountMismatch {
            actual_frames: probe.frame_count,
            expected_frames: expected.expected_frames,
        });
    }

    // Measured video duration against the expected timeline:
    // a correct frame count at the wrong rate (or padded containers)
    // still disagrees with the timeline duration.
    let expected_duration_ms = expected.expected_duration_ms();
    if video_duration_ms.abs_diff(expected_duration_ms) > expected.duration_tolerance_ms {
        reasons.push(ExportRejectionReason::TimelineDurationMismatch {
            actual_duration_ms: video_duration_ms,
            expected_duration_ms,
            tolerance_ms: expected.duration_tolerance_ms,
        });
    }

    // Measured frame rate against the expected frame rate.
    let fps_matches = match probe.fps {
        Some(actual) => {
            (f64::from(actual.value()) - f64::from(expected.fps.value())).abs() <= FPS_TOLERANCE
        }
        None => false,
    };
    if !fps_matches {
        reasons.push(ExportRejectionReason::FrameRateMismatch {
            actual_fps: probe.fps,
            expected_fps: expected.fps,
        });
    }

    // Audio/video duration match and start-time synchronization.
    if expected.require_audio && probe.audio_stream_count > 0 {
        let audio_duration_ms = probe.audio_duration_ms.unwrap_or(0);
        if audio_duration_ms.abs_diff(video_duration_ms) > expected.max_av_drift_ms {
            reasons.push(ExportRejectionReason::AudioLengthMismatch {
                audio_duration_ms,
                video_duration_ms,
                tolerance_ms: expected.max_av_drift_ms,
            });
        }
        let offset_ms = i128::from(probe.video_start_ms).abs_diff(i128::from(probe.audio_start_ms));
        if offset_ms > u128::from(expected.max_sync_offset_ms) {
            reasons.push(ExportRejectionReason::AvSyncDrift {
                offset_ms: u64::try_from(offset_ms).unwrap_or(u64::MAX),
                max_offset_ms: expected.max_sync_offset_ms,
            });
        }
    }

    if reasons.is_empty() {
        Ok(VerifiedExportReport {
            width: probe.width,
            height: probe.height,
            frame_count: probe.frame_count,
            fps: probe.fps.unwrap_or(expected.fps),
            video_duration_ms,
            audio_duration_ms: probe.audio_duration_ms,
            container_duration_ms: probe.container_duration_ms,
            video_stream_count: probe.video_stream_count,
            audio_stream_count: probe.audio_stream_count,
            size_bytes: probe.size_bytes,
        })
    } else {
        Err(reasons)
    }
}

/// Exact `ffmpeg` argument vector (excluding the binary itself) for
/// the full-stream decode that populates `decode_errors` /
/// `last_frame_decoded`: `-map 0` decodes EVERY stream in the
/// container to the null muxer, not just the default-selected
/// video/audio streams, so corrupt secondary streams are caught too.
pub fn build_decode_args(path: &Path) -> Vec<String> {
    vec![
        "-nostdin".to_string(),
        "-v".to_string(),
        "error".to_string(),
        "-i".to_string(),
        path.to_string_lossy().into_owned(),
        "-map".to_string(),
        "0".to_string(),
        "-f".to_string(),
        "null".to_string(),
        "-".to_string(),
    ]
}

/// Drain `reader` all the way to EOF, retaining only the first `cap`
/// bytes and discarding the rest, so the child never blocks on a
/// full pipe and never receives SIGPIPE from an early close.
async fn drain_bounded_to_eof<R: AsyncRead + Unpin>(reader: &mut R, cap: usize) -> Vec<u8> {
    let mut retained: Vec<u8> = Vec::with_capacity(cap.min(8192));
    let mut chunk = [0u8; 8192];
    loop {
        match reader.read(&mut chunk).await {
            Ok(0) => break,
            Ok(n) => {
                let room = cap.saturating_sub(retained.len());
                if room > 0 {
                    retained.extend_from_slice(&chunk[..n.min(room)]);
                }
            }
            Err(_) => break,
        }
    }
    retained
}

/// Captured result of one bounded child-process run.
struct BoundedProcessOutput {
    status: std::process::ExitStatus,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

/// Why a bounded run never produced output.
enum RunFailure {
    SpawnFailed(String),
    TimedOut(String),
}

/// Spawn `binary` with both pipes drained to EOF under retained-byte
/// caps, a bounded wall-clock timeout, and `kill_on_drop`. Zero
/// shell interpolation: `args` is the exact argv tail.
async fn run_bounded(
    binary: &Path,
    args: &[String],
    timeout_secs: u64,
    stdout_cap: usize,
    stderr_cap: usize,
) -> Result<BoundedProcessOutput, RunFailure> {
    let binary_name = binary.file_name().map_or_else(
        || binary.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    );
    let mut command = Command::new(binary);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = command.spawn().map_err(|e| {
        RunFailure::SpawnFailed(format!(
            "failed to spawn {binary_name} {}: {e}",
            binary.display()
        ))
    })?;
    let mut stdout_task = child.stdout.take().map(|mut stdout| {
        tokio::spawn(async move { drain_bounded_to_eof(&mut stdout, stdout_cap).await })
    });
    let mut stderr_task = child.stderr.take().map(|mut stderr| {
        tokio::spawn(async move { drain_bounded_to_eof(&mut stderr, stderr_cap).await })
    });
    let deadline = Instant::now() + Duration::from_secs(timeout_secs);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(e) => {
                let _ = child.kill().await;
                if let Some(task) = &mut stdout_task {
                    let _ = task.await;
                }
                if let Some(task) = &mut stderr_task {
                    let _ = task.await;
                }
                return Err(RunFailure::SpawnFailed(format!(
                    "waiting on {binary_name} ({}): {e}",
                    binary.display()
                )));
            }
        }
        if Instant::now() >= deadline {
            let _ = child.kill().await;
            if let Some(task) = &mut stdout_task {
                let _ = task.await;
            }
            if let Some(task) = &mut stderr_task {
                let _ = task.await;
            }
            return Err(RunFailure::TimedOut(format!(
                "{binary_name} timed out after {timeout_secs}s"
            )));
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    let stdout = match stdout_task {
        Some(task) => task.await.unwrap_or_default(),
        None => Vec::new(),
    };
    let stderr = match stderr_task {
        Some(task) => task.await.unwrap_or_default(),
        None => Vec::new(),
    };
    Ok(BoundedProcessOutput {
        status,
        stdout,
        stderr,
    })
}

fn stderr_tail(bytes: &[u8], max_chars: usize) -> String {
    let text = String::from_utf8_lossy(bytes);
    let trimmed = text.trim_end();
    let skip = trimmed.chars().count().saturating_sub(max_chars);
    trimmed.chars().skip(skip).collect()
}

// Minimal ffprobe-JSON extraction (same zero-dependency approach as
// the encoder's probe parser): string- and escape-aware field and
// array-object slicing over ffprobe's stable JSON shape.

/// Extract a string field (`"key": "value"`) from a JSON object slice.
fn json_string_field(object: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let key_at = object.find(&needle)?;
    let rest = object[key_at + needle.len()..].trim_start();
    let rest = rest.strip_prefix(':')?.trim_start();
    let rest = rest.strip_prefix('"')?;
    let mut out = String::new();
    let mut escaped = false;
    for ch in rest.chars() {
        if escaped {
            out.push(ch);
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if ch == '"' {
            return Some(out);
        } else {
            out.push(ch);
        }
    }
    None
}

/// Extract a numeric field that ffprobe may emit bare (`72`) or quoted
/// (`"72"`, as for `nb_read_frames` and durations).
fn json_number_field(object: &str, key: &str) -> Option<f64> {
    let needle = format!("\"{key}\"");
    let key_at = object.find(&needle)?;
    let rest = object[key_at + needle.len()..].trim_start();
    let rest = rest.strip_prefix(':')?.trim_start();
    let rest = rest.strip_prefix('"').unwrap_or(rest);
    let token: String = rest
        .trim_start()
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.' || *c == '-')
        .collect();
    if token.is_empty() || token == "-" {
        return None;
    }
    token.parse().ok()
}

/// Parse an ffprobe rational rate such as `24/1` or `24000/1001`.
fn json_rate_field(object: &str, key: &str) -> Option<f64> {
    let raw = json_string_field(object, key)?;
    let (num, den) = match raw.split_once('/') {
        Some((n, d)) => (n.trim(), d.trim()),
        None => (raw.trim(), "1"),
    };
    let num: f64 = num.parse().ok()?;
    let den: f64 = den.parse().ok()?;
    if den == 0.0 || num <= 0.0 {
        return None;
    }
    Some(num / den)
}

/// Split the top-level objects of a JSON array slice by brace matching
/// (string- and escape-aware), so nested objects stay intact.
fn json_array_objects(array_slice: &str) -> Vec<String> {
    let mut objects = Vec::new();
    let bytes = array_slice.as_bytes();
    let mut depth: i32 = 0;
    let mut start: Option<usize> = None;
    let mut in_string = false;
    let mut escaped = false;
    for (i, &b) in bytes.iter().enumerate() {
        if in_string {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            continue;
        }
        match b {
            b'"' => in_string = true,
            b'{' => {
                if depth == 0 {
                    start = Some(i);
                }
                depth += 1;
            }
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    if let Some(s) = start.take() {
                        objects.push(array_slice[s..=i].to_string());
                    }
                }
            }
            _ => {}
        }
    }
    objects
}

/// Return the slice of `json` spanning the array under `key`
/// (`"streams": [ ... ]`), bracket-matched and string-aware.
fn json_array_slice<'a>(json: &'a str, key: &str) -> Option<&'a str> {
    let needle = format!("\"{key}\"");
    let key_at = json.find(&needle)?;
    let open = json[key_at + needle.len()..].find('[')? + key_at + needle.len();
    let bytes = json.as_bytes();
    let mut depth: i32 = 0;
    let mut in_string = false;
    let mut escaped = false;
    for i in open..bytes.len() {
        let b = bytes[i];
        if in_string {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            continue;
        }
        match b {
            b'"' => in_string = true,
            b'[' => depth += 1,
            b']' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&json[open..=i]);
                }
            }
            _ => {}
        }
    }
    None
}

fn secs_to_ms(secs: f64) -> u64 {
    if secs <= 0.0 {
        0
    } else {
        (secs * 1000.0).round().clamp(0.0, u64::MAX as f64) as u64
    }
}

fn secs_to_ms_signed(secs: f64) -> i64 {
    (secs * 1000.0)
        .round()
        .clamp(i64::MIN as f64, i64::MAX as f64) as i64
}

/// Parse `ffprobe -show_streams -show_format -count_frames` JSON into
/// a [`ProbedExport`] (decode fields left clean; the caller fills
/// them from the full-stream decode).
fn parse_probed_export(json: &str) -> ProbedExport {
    let mut probe = ProbedExport {
        last_frame_decoded: true,
        ..ProbedExport::default()
    };
    if let Some(streams_slice) = json_array_slice(json, "streams") {
        for stream in json_array_objects(streams_slice) {
            match json_string_field(&stream, "codec_type").as_deref() {
                Some("video") => {
                    let first = probe.video_stream_count == 0;
                    probe.video_stream_count = probe.video_stream_count.saturating_add(1);
                    if first {
                        probe.width = json_number_field(&stream, "width")
                            .map_or(0, |v| v.clamp(0.0, f64::from(u32::MAX)) as u32);
                        probe.height = json_number_field(&stream, "height")
                            .map_or(0, |v| v.clamp(0.0, f64::from(u32::MAX)) as u32);
                        probe.frame_count = json_number_field(&stream, "nb_read_frames")
                            .or_else(|| json_number_field(&stream, "nb_frames"))
                            .map_or(0, |v| v.clamp(0.0, f64::from(u32::MAX)) as u32);
                        probe.fps = json_rate_field(&stream, "avg_frame_rate")
                            .or_else(|| json_rate_field(&stream, "r_frame_rate"))
                            .and_then(|rate| {
                                let rounded = rate.round();
                                if rounded >= 1.0 && rounded <= f64::from(u32::MAX) {
                                    Fps::new(rounded as u32).ok()
                                } else {
                                    None
                                }
                            });
                        probe.video_duration_ms =
                            json_number_field(&stream, "duration").map_or(0, secs_to_ms);
                        probe.video_start_ms =
                            json_number_field(&stream, "start_time").map_or(0, secs_to_ms_signed);
                    }
                }
                Some("audio") => {
                    let first = probe.audio_stream_count == 0;
                    probe.audio_stream_count = probe.audio_stream_count.saturating_add(1);
                    if first {
                        probe.audio_duration_ms =
                            json_number_field(&stream, "duration").map(secs_to_ms);
                        probe.audio_start_ms =
                            json_number_field(&stream, "start_time").map_or(0, secs_to_ms_signed);
                    }
                }
                _ => {}
            }
        }
    }
    // Format duration lives under "format": { ..., "duration": "3.000000" }.
    if let Some(format_at) = json.find("\"format\"") {
        probe.container_duration_ms =
            json_number_field(&json[format_at..], "duration").map_or(0, secs_to_ms);
    }
    if probe.video_duration_ms == 0 {
        probe.video_duration_ms = probe.container_duration_ms;
    }
    probe
}

/// Real-binary export verifier: `ffprobe` metadata plus a
/// full-stream `ffmpeg` decode, checked by [`verify_probed_export`].
#[derive(Clone, Debug)]
pub struct ExportVerifier {
    config: ExportVerifierConfig,
}
impl ExportVerifier {
    pub fn new(config: ExportVerifierConfig) -> Self {
        Self { config }
    }
    pub fn config(&self) -> &ExportVerifierConfig {
        &self.config
    }

    /// Verify an already-probed export (the pure offline core).
    pub fn verify(
        &self,
        probe: &ProbedExport,
        expected: &ExpectedExportSpec,
    ) -> Result<VerifiedExportReport, Vec<ExportRejectionReason>> {
        verify_probed_export(probe, expected)
    }

    /// Probe one file with `ffprobe -count_frames` (bounded timeout,
    /// drained pipes). Decode fields are left clean for the caller.
    pub async fn probe_file(
        &self,
        path: &Path,
    ) -> Result<ProbedExport, Vec<ExportRejectionReason>> {
        let args = crate::ffmpeg_encoder::build_ffprobe_args(path);
        let output = run_bounded(
            &self.config.ffprobe_binary,
            &args,
            self.config.probe_timeout_secs,
            MAX_PROBE_STDOUT_BYTES,
            MAX_STDERR_BYTES,
        )
        .await
        .map_err(|failure| {
            vec![ExportRejectionReason::ProbeFailed {
                detail: match failure {
                    RunFailure::SpawnFailed(detail) | RunFailure::TimedOut(detail) => detail,
                },
            }]
        })?;
        if !output.status.success() {
            return Err(vec![ExportRejectionReason::ProbeFailed {
                detail: format!(
                    "ffprobe exited with {}: {}",
                    output.status,
                    stderr_tail(&output.stderr, 2000)
                ),
            }]);
        }
        let json = String::from_utf8_lossy(&output.stdout);
        Ok(parse_probed_export(&json))
    }

    /// Decode every stream of one file to the null muxer. Returns the
    /// retained error lines (empty when the decode was clean); a
    /// decode timeout surfaces as one error line, while a spawn
    /// failure (missing `ffmpeg` binary) is a `ProbeFailed` reason.
    async fn decode_file(&self, path: &Path) -> Result<Vec<String>, ExportRejectionReason> {
        let args = build_decode_args(path);
        let output = run_bounded(
            &self.config.ffmpeg_binary,
            &args,
            self.config.decode_timeout_secs,
            MAX_STDERR_BYTES,
            MAX_DECODE_STDERR_BYTES,
        )
        .await
        .map_err(|failure| match failure {
            RunFailure::SpawnFailed(detail) => ExportRejectionReason::ProbeFailed { detail },
            RunFailure::TimedOut(detail) => ExportRejectionReason::CorruptFrame { detail },
        })?;
        let text = String::from_utf8_lossy(&output.stderr);
        let mut errors: Vec<String> = text
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .take(MAX_DECODE_ERROR_LINES)
            .map(ToString::to_string)
            .collect();
        if !output.status.success() {
            errors.push(format!("ffmpeg decode exited with {}", output.status));
        }
        Ok(errors)
    }

    /// Verify one encoded file end to end: reject oversize files
    /// before spawning anything, probe with `ffprobe`, fully decode
    /// with `ffmpeg`, then apply [`verify_probed_export`]. When
    /// probing itself fails, a decode error still classifies the
    /// file as corrupt rather than merely unprobeable.
    pub async fn verify_file(
        &self,
        path: &Path,
        expected: &ExpectedExportSpec,
    ) -> Result<VerifiedExportReport, Vec<ExportRejectionReason>> {
        let size_bytes = match tokio::fs::metadata(path).await {
            Ok(metadata) => metadata.len(),
            Err(e) => {
                return Err(vec![ExportRejectionReason::ProbeFailed {
                    detail: format!("cannot stat {}: {e}", path.display()),
                }]);
            }
        };
        if size_bytes > self.config.max_export_bytes {
            return Err(vec![ExportRejectionReason::FileTooLarge {
                actual_bytes: size_bytes,
                max_bytes: self.config.max_export_bytes,
            }]);
        }
        let (mut probe, probe_failure) = match self.probe_file(path).await {
            Ok(probed) => (probed, None),
            Err(reasons) => (
                ProbedExport {
                    size_bytes,
                    ..ProbedExport::default()
                },
                Some(reasons),
            ),
        };
        probe.size_bytes = size_bytes;
        match self.decode_file(path).await {
            Ok(decode_errors) => {
                if let Some(reasons) = probe_failure {
                    if decode_errors.is_empty() {
                        return Err(reasons);
                    }
                    return Err(vec![ExportRejectionReason::CorruptFrame {
                        detail: decode_errors.join("; "),
                    }]);
                }
                probe.last_frame_decoded = decode_errors.is_empty();
                probe.decode_errors = decode_errors;
                verify_probed_export(&probe, expected)
            }
            Err(reason) => {
                if let Some(mut reasons) = probe_failure {
                    reasons.push(reason);
                    Err(reasons)
                } else {
                    Err(vec![reason])
                }
            }
        }
    }
}
impl Default for ExportVerifier {
    fn default() -> Self {
        Self::new(ExportVerifierConfig::default())
    }
}

/// Probe and fully decode one file, then verify it against the
/// expected timeline. See [`ExportVerifier::verify_file`].
pub async fn probe_and_verify_file(
    path: &Path,
    expected: &ExpectedExportSpec,
    config: &ExportVerifierConfig,
) -> Result<VerifiedExportReport, Vec<ExportRejectionReason>> {
    ExportVerifier::new(config.clone())
        .verify_file(path, expected)
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(fps_value: u32, expected_frames: u32) -> ExpectedExportSpec {
        ExpectedExportSpec::new(1080, 1920, Fps::new(fps_value).unwrap(), expected_frames)
    }

    /// A clean vertical probe: 1080x1920, one video + one audio
    /// stream, matched durations, zero decode errors.
    fn valid_probe(fps_value: u32, frames: u32, duration_ms: u64) -> ProbedExport {
        ProbedExport {
            width: 1080,
            height: 1920,
            frame_count: frames,
            fps: Fps::new(fps_value).ok(),
            video_duration_ms: duration_ms,
            audio_duration_ms: Some(duration_ms),
            container_duration_ms: duration_ms,
            video_stream_count: 1,
            audio_stream_count: 1,
            video_start_ms: 0,
            audio_start_ms: 0,
            decode_errors: Vec::new(),
            last_frame_decoded: true,
            size_bytes: 1_000_000,
        }
    }

    fn has_overlength(reasons: &[ExportRejectionReason]) -> bool {
        reasons
            .iter()
            .any(|r| matches!(r, ExportRejectionReason::OverlengthExport { .. }))
    }

    #[test]
    fn accepts_complete_300_second_fixture_24fps() {
        let expected = spec(24, 7200);
        let report = verify_probed_export(&valid_probe(24, 7200, 300_000), &expected).unwrap();
        assert_eq!(report.width, 1080);
        assert_eq!(report.height, 1920);
        assert_eq!(report.frame_count, 7200);
        assert_eq!(report.fps, Fps::new(24).unwrap());
        assert_eq!(report.video_duration_ms, 300_000);
        assert_eq!(report.audio_duration_ms, Some(300_000));
        assert_eq!(report.container_duration_ms, 300_000);
        assert_eq!(report.video_stream_count, 1);
        assert_eq!(report.audio_stream_count, 1);
        assert_eq!(report.size_bytes, 1_000_000);
    }

    #[test]
    fn accepts_complete_300_second_fixture_30fps() {
        let expected = spec(30, 9000);
        let report = verify_probed_export(&valid_probe(30, 9000, 300_000), &expected).unwrap();
        assert_eq!(report.frame_count, 9000);
        assert_eq!(report.fps, Fps::new(30).unwrap());
    }

    #[test]
    fn rejects_one_frame_over_24fps() {
        let expected = spec(24, 7200);
        let reasons = verify_probed_export(&valid_probe(24, 7201, 300_042), &expected).unwrap_err();
        assert_eq!(
            reasons,
            vec![ExportRejectionReason::OverlengthExport {
                actual_frames: 7201,
                max_frames: 7200,
                actual_duration_ms: 300_042,
                max_duration_ms: 300_000,
            }]
        );
    }

    #[test]
    fn rejects_one_frame_over_30fps() {
        let expected = spec(30, 9000);
        let reasons = verify_probed_export(&valid_probe(30, 9001, 300_033), &expected).unwrap_err();
        assert!(has_overlength(&reasons), "{reasons:?}");
        assert!(reasons.iter().any(|r| matches!(
            r,
            ExportRejectionReason::OverlengthExport {
                actual_frames: 9001,
                max_frames: 9000,
                ..
            }
        )));
    }

    #[test]
    fn rejects_duration_over_ceiling_even_at_frame_ceiling() {
        let expected = spec(24, 7200);
        let mut probe = valid_probe(24, 7200, 300_000);
        probe.container_duration_ms = 301_000;
        let reasons = verify_probed_export(&probe, &expected).unwrap_err();
        assert!(has_overlength(&reasons), "{reasons:?}");
    }

    #[test]
    fn rejects_truncated_frame_count() {
        let expected = spec(24, 7200);
        let reasons = verify_probed_export(&valid_probe(24, 7199, 299_958), &expected).unwrap_err();
        assert!(
            reasons.contains(&ExportRejectionReason::FrameCountMismatch {
                actual_frames: 7199,
                expected_frames: 7200,
            }),
            "{reasons:?}"
        );
        assert!(!has_overlength(&reasons), "{reasons:?}");
    }

    #[test]
    fn rejects_missing_soundtrack() {
        let expected = spec(24, 7200);
        let mut probe = valid_probe(24, 7200, 300_000);
        probe.audio_stream_count = 0;
        probe.audio_duration_ms = None;
        let reasons = verify_probed_export(&probe, &expected).unwrap_err();
        assert_eq!(reasons, vec![ExportRejectionReason::MissingAudioStream]);
    }

    #[test]
    fn accepts_video_only_when_audio_not_required() {
        let expected = spec(24, 7200).with_require_audio(false);
        let mut probe = valid_probe(24, 7200, 300_000);
        probe.audio_stream_count = 0;
        probe.audio_duration_ms = None;
        assert!(verify_probed_export(&probe, &expected).is_ok());
    }

    #[test]
    fn rejects_missing_video_stream() {
        let expected = spec(24, 7200);
        let mut probe = valid_probe(24, 7200, 300_000);
        probe.video_stream_count = 0;
        let reasons = verify_probed_export(&probe, &expected).unwrap_err();
        assert!(
            reasons.contains(&ExportRejectionReason::MissingVideoStream),
            "{reasons:?}"
        );
    }

    #[test]
    fn rejects_corrupt_last_frame() {
        let expected = spec(24, 7200);
        let mut probe = valid_probe(24, 7200, 300_000);
        probe.decode_errors = vec!["[h264] Invalid NAL unit size".to_string()];
        probe.last_frame_decoded = false;
        let reasons = verify_probed_export(&probe, &expected).unwrap_err();
        assert!(
            reasons.iter().any(|r| matches!(
                r,
                ExportRejectionReason::CorruptFrame { detail }
                if detail.contains("Invalid NAL unit size") && detail.contains("last frame")
            )),
            "{reasons:?}"
        );

        let mut probe = valid_probe(24, 7200, 300_000);
        probe.last_frame_decoded = false;
        let reasons = verify_probed_export(&probe, &expected).unwrap_err();
        assert!(
            reasons
                .iter()
                .any(|r| matches!(r, ExportRejectionReason::CorruptFrame { .. })),
            "{reasons:?}"
        );
    }

    #[test]
    fn rejects_mismatched_audio_length_short_and_long() {
        // 15-second timeline: 360 frames at 24 fps.
        let expected = spec(24, 360);
        for (audio_ms, label) in [(12_000_u64, "short"), (18_000_u64, "long")] {
            let mut probe = valid_probe(24, 360, 15_000);
            probe.audio_duration_ms = Some(audio_ms);
            let reasons = verify_probed_export(&probe, &expected).unwrap_err();
            assert!(
                reasons.contains(&ExportRejectionReason::AudioLengthMismatch {
                    audio_duration_ms: audio_ms,
                    video_duration_ms: 15_000,
                    tolerance_ms: 100,
                }),
                "{label}: {reasons:?}"
            );
        }
    }

    #[test]
    fn accepts_audio_within_drift_tolerance() {
        let expected = spec(24, 360);
        let mut probe = valid_probe(24, 360, 15_000);
        probe.audio_duration_ms = Some(15_050);
        assert!(verify_probed_export(&probe, &expected).is_ok());
    }

    #[test]
    fn rejects_landscape_framing() {
        let expected = spec(24, 7200);
        let mut probe = valid_probe(24, 7200, 300_000);
        probe.width = 1920;
        probe.height = 1080;
        let reasons = verify_probed_export(&probe, &expected).unwrap_err();
        assert!(
            reasons.contains(&ExportRejectionReason::InvalidVerticalFraming {
                actual_width: 1920,
                actual_height: 1080,
                expected_width: 1080,
                expected_height: 1920,
            }),
            "{reasons:?}"
        );
    }

    #[test]
    fn rejects_wrong_vertical_dimensions() {
        let expected = spec(24, 7200);
        let mut probe = valid_probe(24, 7200, 300_000);
        probe.width = 720;
        probe.height = 1280;
        let reasons = verify_probed_export(&probe, &expected).unwrap_err();
        assert!(
            reasons.contains(&ExportRejectionReason::InvalidVerticalFraming {
                actual_width: 720,
                actual_height: 1280,
                expected_width: 1080,
                expected_height: 1920,
            }),
            "{reasons:?}"
        );
    }

    #[test]
    fn rejects_av_sync_drift() {
        let expected = spec(24, 7200);
        let mut probe = valid_probe(24, 7200, 300_000);
        probe.audio_start_ms = 250;
        let reasons = verify_probed_export(&probe, &expected).unwrap_err();
        assert_eq!(
            reasons,
            vec![ExportRejectionReason::AvSyncDrift {
                offset_ms: 250,
                max_offset_ms: 100,
            }]
        );
    }

    #[test]
    fn spec_derives_frame_ceiling_and_duration() {
        assert_eq!(spec(24, 7200).max_frames(), 7200);
        assert_eq!(spec(30, 9000).max_frames(), 9000);
        assert_eq!(spec(24, 7200).expected_duration_ms(), 300_000);
        assert_eq!(spec(24, 360).expected_duration_ms(), 15_000);
        // Default duration tolerance is one frame at the spec fps.
        assert_eq!(spec(24, 360).duration_tolerance_ms, 42);
        assert_eq!(spec(30, 360).duration_tolerance_ms, 34);
    }

    #[test]
    fn rejects_video_duration_disagreeing_with_expected_timeline() {
        // 360 frames is the correct count for 15 s at 24 fps, but the
        // measured video and audio durations are 20 s: the timeline
        // duration check must reject even though the frame count and
        // the A/V duration match each other.
        let expected = spec(24, 360);
        let probe = valid_probe(24, 360, 20_000);
        let reasons = verify_probed_export(&probe, &expected).unwrap_err();
        assert_eq!(
            reasons,
            vec![ExportRejectionReason::TimelineDurationMismatch {
                actual_duration_ms: 20_000,
                expected_duration_ms: 15_000,
                tolerance_ms: 42,
            }]
        );
    }

    #[test]
    fn rejects_frame_rate_disagreeing_with_spec() {
        // 30 fps export against a 24 fps spec.
        let expected = spec(24, 360);
        let probe = valid_probe(30, 360, 15_000);
        let reasons = verify_probed_export(&probe, &expected).unwrap_err();
        assert_eq!(
            reasons,
            vec![ExportRejectionReason::FrameRateMismatch {
                actual_fps: Fps::new(30).ok(),
                expected_fps: Fps::new(24).unwrap(),
            }]
        );
    }

    #[test]
    fn rejects_missing_measured_frame_rate() {
        let expected = spec(24, 360);
        let mut probe = valid_probe(24, 360, 15_000);
        probe.fps = None;
        let reasons = verify_probed_export(&probe, &expected).unwrap_err();
        assert!(
            reasons.contains(&ExportRejectionReason::FrameRateMismatch {
                actual_fps: None,
                expected_fps: Fps::new(24).unwrap(),
            }),
            "{reasons:?}"
        );
    }

    #[test]
    fn reasons_display_carries_specific_values() {
        let text = ExportRejectionReason::OverlengthExport {
            actual_frames: 7201,
            max_frames: 7200,
            actual_duration_ms: 300_042,
            max_duration_ms: 300_000,
        }
        .to_string();
        assert!(text.contains("7201") && text.contains("7200"), "{text}");
        let text = ExportRejectionReason::MissingAudioStream.to_string();
        assert!(text.contains("no audio stream"), "{text}");
    }

    #[test]
    fn decode_args_are_exact_and_shell_free() {
        let args = build_decode_args(Path::new("/tmp/movie file.mp4"));
        assert_eq!(
            args,
            [
                "-nostdin",
                "-v",
                "error",
                "-i",
                "/tmp/movie file.mp4",
                "-map",
                "0",
                "-f",
                "null",
                "-"
            ]
        );
        // Every stream is decoded, not just the default-selected ones.
        let map_at = args.iter().position(|arg| arg == "-map").unwrap();
        assert_eq!(args[map_at + 1], "0");
    }

    #[test]
    fn parses_ffprobe_json_into_probed_export() {
        let json = r#"{
            "streams": [
                {
                    "index": 0,
                    "codec_name": "h264",
                    "codec_type": "video",
                    "width": 1080,
                    "height": 1920,
                    "avg_frame_rate": "24/1",
                    "r_frame_rate": "24/1",
                    "start_time": "0.000000",
                    "duration": "300.000000",
                    "nb_frames": "7200",
                    "nb_read_frames": "7200"
                },
                {
                    "index": 1,
                    "codec_name": "aac",
                    "codec_type": "audio",
                    "start_time": "0.000000",
                    "duration": "300.000000",
                    "nb_read_frames": "12920"
                }
            ],
            "format": { "duration": "300.000000" }
        }"#;
        let probe = parse_probed_export(json);
        assert_eq!(probe.width, 1080);
        assert_eq!(probe.height, 1920);
        assert_eq!(probe.frame_count, 7200);
        assert_eq!(probe.fps, Fps::new(24).ok());
        assert_eq!(probe.video_duration_ms, 300_000);
        assert_eq!(probe.audio_duration_ms, Some(300_000));
        assert_eq!(probe.container_duration_ms, 300_000);
        assert_eq!(probe.video_stream_count, 1);
        assert_eq!(probe.audio_stream_count, 1);
        assert_eq!(probe.video_start_ms, 0);
        assert_eq!(probe.audio_start_ms, 0);
        assert!(probe.decode_errors.is_empty());
        assert!(probe.last_frame_decoded);
        // The parsed probe verifies clean against the 300 s spec.
        assert!(verify_probed_export(&probe, &spec(24, 7200)).is_ok());
    }
}
