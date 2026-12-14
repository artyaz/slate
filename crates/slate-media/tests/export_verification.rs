//! Real-binary export verification (SLA-61).
//!
//! The `#[ignore]` tests generate synthetic vertical 9:16 MP4s with
//! the real `ffmpeg` (`color` video + `anullsrc` AAC, ultrafast) and
//! run them through `probe_and_verify_file` (`ffprobe -count_frames`
//! plus a full-stream `ffmpeg -f null -` decode): a complete
//! 300-second file is accepted; one frame over, a missing soundtrack,
//! a corrupt last frame, and a mismatched audio length are each
//! rejected with their specific reason. Run with:
//! `cargo test -p slate-media -- --ignored --nocapture`
//!
//! Two offline tests need no binaries at all: the pre-probe size
//! rejection and the missing-file probe failure.

use slate_domain::Fps;
use slate_media::{
    probe_and_verify_file, ExpectedExportSpec, ExportRejectionReason, ExportVerifierConfig,
};
use std::path::{Path, PathBuf};
use std::process::Stdio;

/// Removed on drop, including on assertion failure.
struct TestDir(PathBuf);
impl TestDir {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "slate-export-verify-it-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
    fn file(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}
impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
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

fn spec_300() -> ExpectedExportSpec {
    ExpectedExportSpec::new(1080, 1920, Fps::new(24).unwrap(), 7200)
}

fn spec_short() -> ExpectedExportSpec {
    ExpectedExportSpec::new(1080, 1920, Fps::new(24).unwrap(), 72)
}

fn verifier_config(ffmpeg: &Path, ffprobe: &Path) -> ExportVerifierConfig {
    ExportVerifierConfig::with_binaries(ffmpeg.to_path_buf(), ffprobe.to_path_buf())
        .with_timeouts(120, 600)
}

/// Generate one synthetic 1080x1920 @ 24fps MP4 with real ffmpeg.
/// `audio_duration`: `None` = silent video only; `Some("1")` = 1 s of
/// anullsrc; `Some("")` = unbounded anullsrc bounded by `-t`.
fn encode_mp4(
    ffmpeg: &Path,
    out: &Path,
    video_duration: &str,
    audio_duration: Option<&str>,
    output_t: &str,
    video_frames: Option<&str>,
) {
    let mut args: Vec<String> = vec![
        "-y".to_string(),
        "-nostdin".to_string(),
        "-v".to_string(),
        "error".to_string(),
        "-f".to_string(),
        "lavfi".to_string(),
        "-i".to_string(),
        format!("color=c=black:s=1080x1920:r=24:d={video_duration}"),
    ];
    if let Some(audio) = audio_duration {
        let source = if audio.is_empty() {
            "anullsrc=channel_layout=stereo:sample_rate=44100".to_string()
        } else {
            format!("anullsrc=channel_layout=stereo:sample_rate=44100:d={audio}")
        };
        args.push("-f".to_string());
        args.push("lavfi".to_string());
        args.push("-i".to_string());
        args.push(source);
    }
    args.extend(
        [
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-tune",
            "stillimage",
            "-pix_fmt",
            "yuv420p",
        ]
        .map(ToString::to_string),
    );
    if audio_duration.is_some() {
        args.extend(["-c:a", "aac", "-b:a", "64k"].map(ToString::to_string));
    }
    if let Some(frames) = video_frames {
        args.push("-frames:v".to_string());
        args.push(frames.to_string());
    }
    args.push("-t".to_string());
    args.push(output_t.to_string());
    args.push(out.to_string_lossy().into_owned());
    let output = std::process::Command::new(ffmpeg)
        .args(&args)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "ffmpeg encode failed ({}): {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
}

/// Corrupt the last 32 payload bytes of the `mdat` box (the tail of
/// the final samples) while keeping every box header intact, so the
/// damage only surfaces during the full-stream decode.
fn corrupt_mdat_tail(path: &Path) {
    let mut bytes = std::fs::read(path).unwrap();
    let mdat_at = bytes
        .windows(4)
        .position(|w| w == b"mdat")
        .expect("generated mp4 must contain an mdat box");
    let box_size = u32::from_be_bytes([
        bytes[mdat_at - 4],
        bytes[mdat_at - 3],
        bytes[mdat_at - 2],
        bytes[mdat_at - 1],
    ]) as usize;
    let payload_end = (mdat_at - 4) + box_size;
    assert!(payload_end >= 32 && payload_end <= bytes.len());
    for byte in &mut bytes[payload_end - 32..payload_end] {
        *byte ^= 0xFF;
    }
    std::fs::write(path, &bytes).unwrap();
}

fn has_corrupt(reasons: &[ExportRejectionReason]) -> bool {
    reasons
        .iter()
        .any(|r| matches!(r, ExportRejectionReason::CorruptFrame { .. }))
}

#[tokio::test]
async fn oversize_file_is_rejected_before_any_binary_runs() {
    // The configured binaries do not exist: if the verifier spawned
    // ffprobe instead of checking size first, this would fail with a
    // spawn ProbeFailed rather than FileTooLarge.
    let dir = TestDir::new("oversize");
    let file = dir.file("big.mp4");
    std::fs::write(&file, b"not a movie, just bytes").unwrap();
    let config = ExportVerifierConfig::with_binaries(
        PathBuf::from("/nonexistent/ffmpeg-sla61"),
        PathBuf::from("/nonexistent/ffprobe-sla61"),
    )
    .with_max_export_bytes(4);
    let reasons = probe_and_verify_file(&file, &spec_short(), &config)
        .await
        .unwrap_err();
    assert_eq!(
        reasons,
        vec![ExportRejectionReason::FileTooLarge {
            actual_bytes: 23,
            max_bytes: 4,
        }]
    );
}

#[tokio::test]
async fn missing_file_fails_probe_without_binaries() {
    let dir = TestDir::new("missing-file");
    let file = dir.file("does-not-exist.mp4");
    let config = ExportVerifierConfig::with_binaries(
        PathBuf::from("/nonexistent/ffmpeg-sla61"),
        PathBuf::from("/nonexistent/ffprobe-sla61"),
    );
    let reasons = probe_and_verify_file(&file, &spec_short(), &config)
        .await
        .unwrap_err();
    assert!(
        reasons
            .iter()
            .any(|r| matches!(r, ExportRejectionReason::ProbeFailed { .. })),
        "{reasons:?}"
    );
}

#[tokio::test]
#[ignore = "requires ffmpeg and ffprobe binaries"]
async fn real_complete_300_second_export_is_accepted() {
    let ffmpeg = find_binary("ffmpeg");
    let ffprobe = find_binary("ffprobe");
    let dir = TestDir::new("valid-300");
    let file = dir.file("valid300.mp4");
    encode_mp4(&ffmpeg, &file, "300", Some(""), "300", None);

    let report = probe_and_verify_file(&file, &spec_300(), &verifier_config(&ffmpeg, &ffprobe))
        .await
        .unwrap();
    assert_eq!(report.width, 1080);
    assert_eq!(report.height, 1920);
    assert_eq!(report.frame_count, 7200);
    assert_eq!(report.fps, Fps::new(24).unwrap());
    assert_eq!(report.video_duration_ms, 300_000);
    assert_eq!(report.audio_duration_ms, Some(300_000));
    assert_eq!(report.audio_stream_count, 1);
    assert!(report.size_bytes > 0);
}

#[tokio::test]
#[ignore = "requires ffmpeg and ffprobe binaries"]
async fn real_one_frame_over_export_is_rejected() {
    let ffmpeg = find_binary("ffmpeg");
    let ffprobe = find_binary("ffprobe");
    let dir = TestDir::new("one-frame-over");
    let file = dir.file("over300.mp4");
    // 7201 frames at 24 fps = 300.041667 s.
    encode_mp4(
        &ffmpeg,
        &file,
        "300.041667",
        Some("300.041667"),
        "300.05",
        Some("7201"),
    );

    let reasons = probe_and_verify_file(&file, &spec_300(), &verifier_config(&ffmpeg, &ffprobe))
        .await
        .unwrap_err();
    assert!(
        reasons.iter().any(|r| matches!(
            r,
            ExportRejectionReason::OverlengthExport {
                actual_frames: 7201,
                max_frames: 7200,
                max_duration_ms: 300_000,
                ..
            }
        )),
        "{reasons:?}"
    );
}

#[tokio::test]
#[ignore = "requires ffmpeg and ffprobe binaries"]
async fn real_video_only_export_is_rejected_for_missing_audio() {
    let ffmpeg = find_binary("ffmpeg");
    let ffprobe = find_binary("ffprobe");
    let dir = TestDir::new("video-only");
    let file = dir.file("vonly.mp4");
    encode_mp4(&ffmpeg, &file, "3", None, "3", None);

    let reasons = probe_and_verify_file(&file, &spec_short(), &verifier_config(&ffmpeg, &ffprobe))
        .await
        .unwrap_err();
    assert!(
        reasons.contains(&ExportRejectionReason::MissingAudioStream),
        "{reasons:?}"
    );
}

#[tokio::test]
#[ignore = "requires ffmpeg and ffprobe binaries"]
async fn real_corrupt_last_frame_is_rejected() {
    let ffmpeg = find_binary("ffmpeg");
    let ffprobe = find_binary("ffprobe");
    let dir = TestDir::new("corrupt-tail");
    let file = dir.file("corrupt.mp4");
    encode_mp4(&ffmpeg, &file, "3", Some(""), "3", None);
    corrupt_mdat_tail(&file);

    let reasons = probe_and_verify_file(&file, &spec_short(), &verifier_config(&ffmpeg, &ffprobe))
        .await
        .unwrap_err();
    assert!(has_corrupt(&reasons), "{reasons:?}");
}

#[tokio::test]
#[ignore = "requires ffmpeg and ffprobe binaries"]
async fn real_mismatched_audio_length_is_rejected() {
    let ffmpeg = find_binary("ffmpeg");
    let ffprobe = find_binary("ffprobe");
    let dir = TestDir::new("audio-mismatch");
    let file = dir.file("mismatch.mp4");
    // 3.0 s video (72 frames) against a 1.0 s soundtrack.
    encode_mp4(&ffmpeg, &file, "3", Some("1"), "3", None);

    let reasons = probe_and_verify_file(&file, &spec_short(), &verifier_config(&ffmpeg, &ffprobe))
        .await
        .unwrap_err();
    assert!(
        reasons.iter().any(|r| matches!(
            r,
            ExportRejectionReason::AudioLengthMismatch {
                audio_duration_ms: 1000,
                video_duration_ms: 3000,
                tolerance_ms: 100,
            }
        )),
        "{reasons:?}"
    );
}
