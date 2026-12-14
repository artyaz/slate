//! Agent adapters: offline recorded `RoleRunner`, default-deny policy, and
//! pinned skill validation. No live framework is wired in this bootstrap
//! slice; the recorded runner proves containment with zero paid calls.

#![deny(warnings)]

pub mod policy;
pub mod role_runner;
pub mod skill_loader;

pub use policy::{check_tool_policy, enforce_default_deny};
pub use role_runner::OfflineRecordedRoleRunner;
pub use skill_loader::{
    canonical_skill_content_hash, canonicalize_skill_package, validate_skill_package,
    InMemorySkillRegistry, SUPPORTED_CAPABILITIES,
};
