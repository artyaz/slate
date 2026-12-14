//! `SoundEngine`: measured speech and mixing.

use slate_domain::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpeechRequest {
    pub request_key: RequestKey,
    pub speaker: SpeakerId,
    pub voice_revision: VoiceRevision,
    pub line_id: String,
    pub line_text: String,
    pub delivery: String,
    pub cancellation: CancellationToken,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpeechClip {
    pub request_key: RequestKey,
    pub artifact_ref: ArtifactRef,
    pub measured_duration_frames: u32,
    pub sample_rate_hz: u32,
    pub from_cache: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CuePlacement {
    pub clip: ArtifactRef,
    pub start_frame: u32,
    pub gain_milli: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MixRequest {
    pub request_key: RequestKey,
    pub cues: Vec<CuePlacement>,
    pub timeline: FrameRange,
    pub fps: Fps,
    pub has_speech: bool,
    pub cancellation: CancellationToken,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioMix {
    pub request_key: RequestKey,
    pub artifact_ref: ArtifactRef,
    pub duration_frames: u32,
    pub has_audio_track: bool,
}

#[derive(Debug)]
pub enum SoundError {
    VoiceNotFound {
        speaker: SpeakerId,
        voice_revision: VoiceRevision,
    },
    SynthesisFailed {
        reason: String,
        retryable: bool,
    },
    MixFailed {
        reason: String,
    },
    SilentMixRejected,
    Cancelled,
}
impl std::fmt::Display for SoundError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::VoiceNotFound {
                speaker,
                voice_revision,
            } => {
                write!(
                    f,
                    "voice not found for {speaker} rev {:?}",
                    voice_revision.revision()
                )
            }
            Self::SynthesisFailed { reason, retryable } => {
                write!(
                    f,
                    "speech synthesis failed (retryable={retryable}): {reason}"
                )
            }
            Self::MixFailed { reason } => write!(f, "mix failed: {reason}"),
            Self::SilentMixRejected => write!(f, "silent mix rejected: audio track required"),
            Self::Cancelled => write!(f, "sound operation cancelled"),
        }
    }
}
impl std::error::Error for SoundError {}

#[allow(async_fn_in_trait)]
pub trait SoundEngine: Send + Sync {
    async fn synthesize_speech(&self, request: SpeechRequest) -> Result<SpeechClip, SoundError>;
    async fn mix(&self, request: MixRequest) -> Result<AudioMix, SoundError>;
}
