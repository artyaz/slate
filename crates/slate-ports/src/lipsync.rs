//! `LipSyncEngine`: Audio2Face-3D ARKit blendshape extraction from WAV audio.

use slate_domain::CancellationToken;
use std::collections::BTreeMap;
use std::fmt;

/// Request to extract frame-aligned ARKit facial weights from a single-speaker WAV stem.
#[derive(Clone, Debug)]
pub struct LipSyncRequest {
    pub speaker_id: String,
    pub wav_path: String,
    pub fps: u32,
    pub cancellation: CancellationToken,
}

/// One frame of ARKit blendshape weights in `[0.0, 1.0]`.
#[derive(Clone, Debug, PartialEq)]
pub struct ArkitWeightFrame {
    pub frame: u32,
    pub weights: BTreeMap<String, f32>,
}

/// Frame-indexed ARKit lip-sync curve returned by a [`LipSyncEngine`].
#[derive(Clone, Debug, PartialEq)]
pub struct LipSyncTrack {
    pub speaker_id: String,
    pub fps: u32,
    pub frames: Vec<ArkitWeightFrame>,
}

/// Error returned by a [`LipSyncEngine`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LipSyncError {
    InvalidRequest { reason: String },
    Unavailable { reason: String },
    ProcessFailed { reason: String },
    TimedOut,
    Cancelled,
}

impl fmt::Display for LipSyncError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidRequest { reason } => write!(f, "invalid lip-sync request: {reason}"),
            Self::Unavailable { reason } => write!(f, "lip-sync engine unavailable: {reason}"),
            Self::ProcessFailed { reason } => write!(f, "lip-sync engine failed: {reason}"),
            Self::TimedOut => write!(f, "lip-sync extraction timed out"),
            Self::Cancelled => write!(f, "lip-sync extraction cancelled"),
        }
    }
}
impl std::error::Error for LipSyncError {}

/// Replaceable Audio2Face-3D lip-sync port trait.
#[allow(async_fn_in_trait)]
pub trait LipSyncEngine: Send + Sync {
    async fn extract_lip_sync(&self, req: LipSyncRequest) -> Result<LipSyncTrack, LipSyncError>;
}
