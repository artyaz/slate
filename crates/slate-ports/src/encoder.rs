//! `VideoEncoder`: timeline frames in, verified MP4 out.

use slate_domain::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimelineFrames {
    pub frame_range: FrameRange,
    pub fps: Fps,
    pub frames: Vec<ArtifactRef>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutputProfile {
    pub width: u32,
    pub height: u32,
    pub fps: Fps,
    pub video_codec: String,
    pub audio_codec: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EncodeRequest {
    pub request_key: RequestKey,
    pub run_id: RunId,
    pub frames: TimelineFrames,
    pub audio_mix: ArtifactRef,
    pub captions: Option<ArtifactRef>,
    pub profile: OutputProfile,
    pub timeout_secs: u64,
    pub cancellation: CancellationToken,
}

/// Measured from the decoded file, not copied from the request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecodedMetadata {
    pub duration_frames: u32,
    pub frame_count: u32,
    pub width: u32,
    pub height: u32,
    pub fps: Fps,
    pub has_audio_track: bool,
    pub audio_stream_count: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EncodedFilm {
    pub request_key: RequestKey,
    pub artifact_ref: ArtifactRef,
    pub decoded: DecodedMetadata,
}

#[derive(Debug)]
pub enum EncoderError {
    InvalidTimeline {
        reason: String,
    },
    EncodeFailed {
        reason: String,
        retryable: bool,
    },
    VerificationFailed {
        expected_frames: u32,
        decoded: DecodedMetadata,
    },
    MissingAudioTrack,
    Cancelled,
}
impl std::fmt::Display for EncoderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidTimeline { reason } => write!(f, "invalid timeline: {reason}"),
            Self::EncodeFailed { reason, retryable } => {
                write!(f, "encode failed (retryable={retryable}): {reason}")
            }
            Self::VerificationFailed {
                expected_frames, ..
            } => {
                write!(
                    f,
                    "decoded film disagrees with plan: expected {expected_frames} frames"
                )
            }
            Self::MissingAudioTrack => write!(f, "decoded film has no audio track"),
            Self::Cancelled => write!(f, "encode cancelled"),
        }
    }
}
impl std::error::Error for EncoderError {}

#[allow(async_fn_in_trait)]
pub trait VideoEncoder: Send + Sync {
    async fn encode(&self, request: EncodeRequest) -> Result<EncodedFilm, EncoderError>;
}
