//! `SkillRegistry`: immutable pinned skill packages.

use slate_domain::*;

#[derive(Clone, Debug, PartialEq)]
pub struct SkillPackage {
    pub pinned_ref: PinnedSkillRef,
    pub contract: u32,
    pub requires_capabilities: Vec<String>,
    pub instructions: String,
    pub input_schema: String,
    pub output_schema: String,
    pub examples: Vec<String>,
    pub evaluations: Vec<String>,
}

#[derive(Debug)]
pub enum SkillRegistryError {
    NotFound {
        pinned_ref: PinnedSkillRef,
    },
    HashMismatch {
        expected: ContentHash,
        actual: ContentHash,
    },
    CapabilityDenied {
        capability: String,
    },
    IncompatibleContract {
        found: u32,
        supported: Vec<u32>,
    },
    InvalidPackage {
        reason: String,
    },
}
impl std::fmt::Display for SkillRegistryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound { pinned_ref } => {
                write!(
                    f,
                    "skill not found: {}@{}",
                    pinned_ref.skill_id, pinned_ref.version
                )
            }
            Self::HashMismatch { expected, actual } => {
                write!(
                    f,
                    "skill hash mismatch: expected {expected}, actual {actual}"
                )
            }
            Self::CapabilityDenied { capability } => {
                write!(f, "skill capability denied: {capability}")
            }
            Self::IncompatibleContract { found, supported } => {
                write!(
                    f,
                    "incompatible skill contract {found}; supported {supported:?}"
                )
            }
            Self::InvalidPackage { reason } => write!(f, "invalid skill package: {reason}"),
        }
    }
}
impl std::error::Error for SkillRegistryError {}

#[allow(async_fn_in_trait)]
pub trait SkillRegistry: Send + Sync {
    async fn resolve(&self, pinned: &PinnedSkillRef) -> Result<SkillPackage, SkillRegistryError>;
    async fn list_versions(
        &self,
        skill_id: &str,
    ) -> Result<Vec<PinnedSkillRef>, SkillRegistryError>;
}
