//! Storage adapters: SQLite-backed `LocalRunStore` and local
//! content-addressed `LocalArtifactStore`.

#![deny(warnings)]
// The spec-pinned RunStoreError is large by design; helpers return it directly.
#![allow(clippy::result_large_err)]

pub mod artifact_store;
pub mod asset_promotion;
pub mod invalidation;
pub mod issue_selector;
pub mod project_directory;
pub mod provenance;
pub mod run_manifest;
pub mod run_store;
pub mod work_claims;

pub use artifact_store::LocalArtifactStore;
pub use asset_promotion::{
    AssetPromotionStore, CandidateStatus, IntoPromotionApproval, PromotionApproval, PromotionError,
    PromotionPolicy, PromotionStatus, StagedAssetCandidate, StagedPromotionCandidate,
    StagedPromotionStatus,
};
pub use invalidation::{
    local_override_node, pinned_shared_node, preview_invalidation, ArtifactKind, DependencyNode,
    DependencyNodeId, InputChange, InvalidationError, InvalidationGraph, InvalidationPreview,
    NodeVersion, PinnedAssetRef, PinnedAssetSkip, RebuildStep, UnpinPolicy,
};
pub use issue_selector::{
    select_ready_issues, ExcludedIssue, IneligibilityReason, IssueEligibilityReport,
    IssueSelectorError, LinearIssueNode, LinearIssueStatus, LinearProjectSnapshot, ReadyIssue,
    ReconciledPrerequisite, SelectionResult, WorkPacketFields,
};
pub use project_directory::{
    AssetSource, DirectoryAssetKind, DirectoryEntry, DirectoryError, DirectoryQuery,
    ProjectDirectoryStore, UsagePermissions,
};
pub use provenance::{
    ArtifactLineage, ArtifactProvenanceError, ArtifactProvenanceRecord, ArtifactProvenanceStore,
    PublishWithProvenance,
};
pub use run_manifest::{
    LocalOverride, LocalOverrideEntry, ManifestError, ManifestSharedEntry, PinnedSharedEntry,
    RequestedSharedAsset, ResolvedAsset, ResolvedManifestAsset, RunManifest, RunManifestStore,
    SharedAssetRequest,
};
pub use run_store::LocalRunStore;
pub use work_claims::{
    ClaimOutcome, ClaimStatus, EligibilitySnapshot, PathScope, SubmissionResult, WorkClaimError,
    WorkClaimLease, WorkClaimRequest, WorkClaimStore,
};

use sha2::{Digest, Sha256};

/// Lowercase hex SHA-256 of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}
