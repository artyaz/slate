//! `ArtifactStore`: content-addressed immutable blobs with per-project grants.

use slate_domain::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArtifactGrant {
    pub project_id: ProjectId,
    pub hash: ContentHash,
    pub run_id: Option<RunId>,
    pub producing_stage: StageId,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewArtifactGrant {
    pub project_id: ProjectId,
    pub run_id: Option<RunId>,
    pub producing_stage: StageId,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PutArtifact {
    pub content: Vec<u8>,
    pub media_type: String,
    pub grant: NewArtifactGrant,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReadAuthorization {
    pub project_id: ProjectId,
    pub run_id: Option<RunId>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiedArtifact {
    pub artifact_ref: ArtifactRef,
    pub size_bytes: u64,
}

#[derive(Debug)]
pub enum ArtifactStoreError {
    NotFound {
        hash: ContentHash,
    },
    Unauthorized {
        hash: ContentHash,
    },
    HashMismatch {
        expected: ContentHash,
        actual: ContentHash,
    },
    SizeMismatch {
        expected: u64,
        actual: u64,
    },
    StorageFailed {
        reason: String,
    },
}
impl std::fmt::Display for ArtifactStoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound { hash } => write!(f, "artifact not found: {hash}"),
            Self::Unauthorized { hash } => write!(f, "unauthorized artifact read: {hash}"),
            Self::HashMismatch { expected, actual } => {
                write!(f, "hash mismatch: expected {expected}, actual {actual}")
            }
            Self::SizeMismatch { expected, actual } => {
                write!(f, "size mismatch: expected {expected}, actual {actual}")
            }
            Self::StorageFailed { reason } => write!(f, "artifact storage failed: {reason}"),
        }
    }
}
impl std::error::Error for ArtifactStoreError {}

#[allow(async_fn_in_trait)]
pub trait ArtifactStore: Send + Sync {
    async fn put(&self, put: PutArtifact) -> Result<ArtifactRef, ArtifactStoreError>;
    async fn verify(&self, artifact: &ArtifactRef) -> Result<VerifiedArtifact, ArtifactStoreError>;
    async fn read(
        &self,
        artifact: &ArtifactRef,
        auth: &ReadAuthorization,
    ) -> Result<Vec<u8>, ArtifactStoreError>;
    async fn grant(
        &self,
        artifact: &ArtifactRef,
        auth: &ReadAuthorization,
    ) -> Result<ArtifactGrant, ArtifactStoreError>;
}
