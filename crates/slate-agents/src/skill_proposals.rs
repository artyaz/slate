//! SLA-80: production agents propose new skills during runs.
//!
//! A running agent that hits a recurring problem may record a
//! *candidate* skill proposal: motivation, structured examples, the
//! source run and role, an expected improvement, the requested
//! capabilities, and a full candidate [`SkillPackage`] validated
//! through the exact same Contract v1 validator as the versioned
//! registry ([`crate::load_package_str`]). Candidates live in a store
//! completely separate from
//! [`crate::VersionedSkillRegistry`]: proposing never activates a
//! skill, never moves an active pin, never rewrites a running agent's
//! snapshot, and never grants a capability the baseline skill or the
//! proposing run was not already allowed.
//!
//! Fail-closed invariants:
//!
//! - Requested and declared capabilities must be exactly equal sets,
//!   every one inside the Contract v1 supported allowlist
//!   ([`crate::SUPPORTED_CAPABILITIES`]). `publish`, unknown tokens,
//!   and shell/network/write escalations are denied unconditionally.
//! - When a revision baseline or a per-run permitted ceiling is
//!   supplied, both sets must be a subset of it; any expansion is
//!   [`ProposalError::CapabilityExpansion`] and nothing is stored.
//! - Every lookup and replay names an explicit `project_id`;
//!   cross-project proposals are invisible (`NotFound`).
//! - Replay substitutes only the candidate inside an ephemeral
//!   overlay and proves the active registry and the run snapshot are
//!   unchanged before/after.

use crate::context_provider::ProductionRoleKind;
use crate::skill_loader::{canonical_skill_content_hash, SUPPORTED_CAPABILITIES};
use crate::versioned_registry::{
    load_package_str, SkillSnapshot, VersionedSkillRegistry, VersionedSkillRegistryError,
};
use slate_domain::{ContentHash, PinnedSkillRef, ProjectId, RunId};
use slate_ports::SkillPackage;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Alias matching the run-snapshot name used by the issue text.
pub type RunSkillSnapshot = SkillSnapshot;

/// Maximum bytes of one free-text proposal field.
pub const MAX_PROPOSAL_TEXT_BYTES: usize = 16 * 1024;
/// Maximum number of recurring-problem examples per proposal.
pub const MAX_PROPOSAL_EXAMPLES: usize = 64;
/// Maximum bytes of one replay test input.
pub const MAX_REPLAY_INPUT_BYTES: usize = 64 * 1024;
/// Maximum bytes accepted by a JSONL proposal-store import/export.
pub const MAX_PROPOSAL_STORE_BYTES: usize = 8 * 1024 * 1024;
/// Maximum bytes of one serialized proposal (one JSONL line).
///
/// This single bound is enforced during proposal validation, during
/// `export_jsonl`/`save_to_file`, and during
/// `import_jsonl`/`load_from_file`, so any proposal the store accepts
/// is guaranteed to round-trip through export then import. It is
/// strictly within [`MAX_PROPOSAL_STORE_BYTES`].
pub const MAX_PROPOSAL_LINE_BYTES: usize = 4 * 1024 * 1024;

const _: () = assert!(MAX_PROPOSAL_LINE_BYTES <= MAX_PROPOSAL_STORE_BYTES);

fn has_line_separator(s: &str) -> bool {
    s.chars().any(|c| c == '\u{2028}' || c == '\u{2029}')
}

fn nonempty_field(value: &str, field: &'static str) -> Result<(), ProposalError> {
    if value.trim().is_empty() {
        return Err(ProposalError::InvalidDraft {
            reason: format!("{field} must not be empty"),
        });
    }
    if has_line_separator(value) {
        return Err(ProposalError::InvalidDraft {
            reason: format!("{field} must not contain Unicode line or paragraph separators"),
        });
    }
    if value.len() > MAX_PROPOSAL_TEXT_BYTES {
        return Err(ProposalError::InvalidDraft {
            reason: format!("{field} exceeds {MAX_PROPOSAL_TEXT_BYTES} bytes"),
        });
    }
    Ok(())
}

/// Unique candidate-proposal identity inside one project.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ProposalId(String);

impl ProposalId {
    pub fn new(value: impl Into<String>) -> Result<Self, ProposalError> {
        let value = value.into();
        let valid = !value.is_empty()
            && value.len() <= 128
            && !has_line_separator(&value)
            && value.chars().all(|c| {
                c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_' || c == '.'
            });
        if !valid {
            return Err(ProposalError::InvalidDraft {
                reason: format!("invalid proposal id {value:?}"),
            });
        }
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn into_string(self) -> String {
        self.0
    }
}

impl std::fmt::Display for ProposalId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl TryFrom<String> for ProposalId {
    type Error = ProposalError;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl TryFrom<&str> for ProposalId {
    type Error = ProposalError;
    fn try_from(value: &str) -> Result<Self, Self::Error> {
        Self::new(value.to_string())
    }
}

/// One structured recurring-problem example behind a proposal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProposalExample {
    pub input: String,
    pub observed_failure: String,
    pub expected_outcome: String,
}

impl ProposalExample {
    pub fn new(
        input: impl Into<String>,
        observed_failure: impl Into<String>,
        expected_outcome: impl Into<String>,
    ) -> Self {
        Self {
            input: input.into(),
            observed_failure: observed_failure.into(),
            expected_outcome: expected_outcome.into(),
        }
    }

    fn validate(&self) -> Result<(), ProposalError> {
        nonempty_field(&self.input, "example input")?;
        nonempty_field(&self.observed_failure, "example observed_failure")?;
        nonempty_field(&self.expected_outcome, "example expected_outcome")
    }
}

/// Lifecycle of a stored candidate. `Promoted` records a human/tooling
/// decision in the proposal store only; it never touches the active
/// registry (promotion into the registry is a separate, explicit act).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ProposalStatus {
    Proposed,
    Evaluated,
    Rejected,
    Promoted,
}

impl ProposalStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Proposed => "proposed",
            Self::Evaluated => "evaluated",
            Self::Rejected => "rejected",
            Self::Promoted => "promoted",
        }
    }

    fn parse(value: &str) -> Result<Self, ProposalError> {
        match value {
            "proposed" => Ok(Self::Proposed),
            "evaluated" => Ok(Self::Evaluated),
            "rejected" => Ok(Self::Rejected),
            "promoted" => Ok(Self::Promoted),
            other => Err(ProposalError::InvalidDraft {
                reason: format!("unknown proposal status {other:?}"),
            }),
        }
    }

    fn can_transition_to(self, next: Self) -> bool {
        use ProposalStatus::*;
        matches!(
            (self, next),
            (Proposed, Evaluated)
                | (Proposed, Rejected)
                | (Evaluated, Rejected)
                | (Evaluated, Promoted)
        )
    }
}

impl std::fmt::Display for ProposalStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Typed proposal failures. Capability expansion is checked before
/// anything is stored, so a failed proposal never appears in the store.
#[derive(Debug)]
pub enum ProposalError {
    /// A requested or declared capability is outside the supported
    /// allowlist or outside the baseline/permitted ceiling.
    CapabilityExpansion {
        capability: String,
        allowed_capabilities: Vec<String>,
    },
    /// Requested capabilities do not exactly equal the candidate
    /// package's declared capabilities.
    CapabilityMismatch {
        requested_capabilities: Vec<String>,
        declared_capabilities: Vec<String>,
    },
    InvalidDraft {
        reason: String,
    },
    InvalidPackage {
        reason: String,
    },
    IncompatibleContract {
        found: u32,
        supported: Vec<u32>,
    },
    HashMismatch {
        expected: ContentHash,
        actual: ContentHash,
    },
    DuplicateProposalId {
        project_id: ProjectId,
        proposal_id: ProposalId,
    },
    NotFound {
        proposal_id: ProposalId,
    },
    ProjectMismatch {
        project_id: ProjectId,
        proposal_id: ProposalId,
    },
    BaseSkillNotFound {
        skill_id: String,
    },
    BaseMismatch {
        reason: String,
    },
    InvalidTransition {
        from: ProposalStatus,
        to: ProposalStatus,
    },
    Registry {
        reason: String,
    },
    RegistryMutated {
        reason: String,
    },
    Io {
        path: PathBuf,
        reason: String,
    },
    LockPoisoned,
}

impl ProposalError {
    fn invalid_draft(reason: impl Into<String>) -> Self {
        Self::InvalidDraft {
            reason: reason.into(),
        }
    }
    fn invalid_package(reason: impl Into<String>) -> Self {
        Self::InvalidPackage {
            reason: reason.into(),
        }
    }
}

impl std::fmt::Display for ProposalError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::CapabilityExpansion {
                capability,
                allowed_capabilities,
            } => write!(
                f,
                "capability expansion denied: {capability} is outside allowed capabilities {allowed_capabilities:?}"
            ),
            Self::CapabilityMismatch {
                requested_capabilities,
                declared_capabilities,
            } => write!(
                f,
                "requested capabilities {requested_capabilities:?} do not match candidate declared capabilities {declared_capabilities:?}"
            ),
            Self::InvalidDraft { reason } => write!(f, "invalid skill proposal: {reason}"),
            Self::InvalidPackage { reason } => {
                write!(f, "invalid candidate skill package: {reason}")
            }
            Self::IncompatibleContract { found, supported } => {
                write!(f, "incompatible skill contract {found}; supported {supported:?}")
            }
            Self::HashMismatch { expected, actual } => {
                write!(f, "candidate hash mismatch: expected {expected}, actual {actual}")
            }
            Self::DuplicateProposalId {
                project_id,
                proposal_id,
            } => write!(f, "duplicate proposal {proposal_id} in project {project_id}"),
            Self::NotFound { proposal_id } => write!(f, "skill proposal not found: {proposal_id}"),
            Self::ProjectMismatch {
                project_id,
                proposal_id,
            } => write!(
                f,
                "proposal {proposal_id} does not belong to project {project_id}"
            ),
            Self::BaseSkillNotFound { skill_id } => {
                write!(f, "base skill not found: {skill_id}")
            }
            Self::BaseMismatch { reason } => write!(f, "base skill mismatch: {reason}"),
            Self::InvalidTransition { from, to } => {
                write!(f, "proposal status cannot transition from {from} to {to}")
            }
            Self::Registry { reason } => write!(f, "skill registry error: {reason}"),
            Self::RegistryMutated { reason } => write!(f, "registry mutated during replay: {reason}"),
            Self::Io { path, reason } => {
                write!(f, "cannot access {}: {reason}", path.display())
            }
            Self::LockPoisoned => write!(f, "skill proposal store lock poisoned"),
        }
    }
}
impl std::error::Error for ProposalError {}

impl From<VersionedSkillRegistryError> for ProposalError {
    fn from(err: VersionedSkillRegistryError) -> Self {
        match err {
            VersionedSkillRegistryError::CapabilityDenied { capability } => {
                Self::CapabilityExpansion {
                    capability,
                    allowed_capabilities: SUPPORTED_CAPABILITIES
                        .iter()
                        .map(|s| (*s).to_string())
                        .collect(),
                }
            }
            VersionedSkillRegistryError::IncompatibleContract { found, supported } => {
                Self::IncompatibleContract { found, supported }
            }
            VersionedSkillRegistryError::HashMismatch { expected, actual } => {
                Self::HashMismatch { expected, actual }
            }
            VersionedSkillRegistryError::SkillNotFound { skill_id } => {
                Self::BaseSkillNotFound { skill_id }
            }
            other => Self::invalid_package(other.to_string()),
        }
    }
}

/// Result type for proposal operations.
pub type ProposalResult<T> = Result<T, ProposalError>;

/// Serialize a typed package to the raw Contract v1 envelope, embedding
/// the stored schema/example/evaluation JSON verbatim so the shared
/// loader's duplicate-key scanner sees exactly the candidate content.
pub fn candidate_package_to_raw_json(package: &SkillPackage) -> String {
    let examples: Vec<&str> = package.examples.iter().map(|e| e.trim()).collect();
    let evaluations: Vec<&str> = package.evaluations.iter().map(|e| e.trim()).collect();
    format!(
        "{{\"id\":{},\"version\":{},\"contract\":{},\"requires\":{},\"instructions\":{},\"input\":{},\"output\":{},\"examples\":[{}],\"evaluations\":[{}],\"content_hash\":{}}}",
        serde_json::to_string(&package.pinned_ref.skill_id).unwrap_or_else(|_| "\"\"".into()),
        serde_json::to_string(&package.pinned_ref.version).unwrap_or_else(|_| "\"\"".into()),
        package.contract,
        serde_json::to_string(&package.requires_capabilities).unwrap_or_else(|_| "[]".into()),
        serde_json::to_string(&package.instructions).unwrap_or_else(|_| "\"\"".into()),
        package.input_schema.trim(),
        package.output_schema.trim(),
        examples.join(","),
        evaluations.join(","),
        serde_json::to_string(package.pinned_ref.content_hash.as_str())
            .unwrap_or_else(|_| "\"\"".into()),
    )
}

fn supported_set() -> BTreeSet<String> {
    SUPPORTED_CAPABILITIES
        .iter()
        .map(|s| (*s).to_string())
        .collect()
}

fn sorted_unique(values: &[String]) -> Vec<String> {
    values
        .iter()
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

/// Validate a candidate through the exact Contract v1 loader used by
/// the versioned registry. Returns the canonicalized package.
fn validate_candidate(package: &SkillPackage) -> ProposalResult<SkillPackage> {
    if has_line_separator(&package.pinned_ref.skill_id)
        || has_line_separator(&package.pinned_ref.version)
    {
        return Err(ProposalError::invalid_package(
            "skill id and version must not contain Unicode line or paragraph separators",
        ));
    }
    let raw = candidate_package_to_raw_json(package);
    if raw.len() > crate::versioned_registry::MAX_PACKAGE_JSON_BYTES {
        return Err(ProposalError::invalid_package(format!(
            "candidate package JSON exceeds {} bytes",
            crate::versioned_registry::MAX_PACKAGE_JSON_BYTES
        )));
    }
    load_package_str(&raw).map_err(ProposalError::from)
}

/// Read an optional string field from an imported JSONL object.
/// Missing keys and JSON `null` mean absent; any other non-string
/// value (number, bool, array, object) is malformed and rejected
/// instead of silently erasing revision metadata.
fn opt_string_field(
    obj: &serde_json::Map<String, serde_json::Value>,
    name: &str,
    line: usize,
) -> ProposalResult<Option<String>> {
    match obj.get(name) {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::String(value)) => Ok(Some(value.clone())),
        Some(_) => Err(ProposalError::invalid_draft(format!(
            "proposal import line {line}: field {name:?} must be a string or null"
        ))),
    }
}

/// Classify an active-registry read for replay: only the expected
/// `SkillNotFound` variant means "no active pin"; every other error
/// (including lock poisoning) propagates so replay never reports
/// `active_registry_unchanged` from a read that could not be made.
fn active_ref_or_none(
    result: crate::versioned_registry::VersionedResult<PinnedSkillRef>,
) -> ProposalResult<Option<PinnedSkillRef>> {
    match result {
        Ok(pin) => Ok(Some(pin)),
        Err(VersionedSkillRegistryError::SkillNotFound { .. }) => Ok(None),
        Err(VersionedSkillRegistryError::LockPoisoned) => Err(ProposalError::LockPoisoned),
        Err(e) => Err(ProposalError::Registry {
            reason: e.to_string(),
        }),
    }
}

fn check_subset(requested: &[String], ceiling: &[String]) -> Result<(), ProposalError> {
    let allowed: HashSet<&str> = ceiling.iter().map(String::as_str).collect();
    for capability in requested {
        if !allowed.contains(capability.as_str()) {
            return Err(ProposalError::CapabilityExpansion {
                capability: capability.clone(),
                allowed_capabilities: sorted_unique(ceiling),
            });
        }
    }
    Ok(())
}

fn intersect_ceilings(ceilings: &[Vec<String>]) -> Vec<String> {
    let mut result: Option<BTreeSet<String>> = None;
    for ceiling in ceilings {
        let set: BTreeSet<String> = ceiling.iter().cloned().collect();
        result = Some(match result {
            None => set,
            Some(prev) => prev.intersection(&set).cloned().collect(),
        });
    }
    match result {
        Some(set) => set.into_iter().collect(),
        None => SUPPORTED_CAPABILITIES
            .iter()
            .map(|s| (*s).to_string())
            .collect(),
    }
}

/// A candidate skill proposal as submitted by a production run.
#[derive(Clone, Debug)]
pub struct SkillProposalDraft {
    /// Caller-chosen id, or `None` for a store-assigned id.
    pub proposal_id: Option<ProposalId>,
    pub project_id: ProjectId,
    pub source_run_id: RunId,
    pub source_role: ProductionRoleKind,
    /// Base skill being revised; both fields set together, or neither
    /// for a brand-new project-local skill.
    pub base_skill_id: Option<String>,
    pub base_version: Option<String>,
    /// Baseline capabilities derived from the base skill, when known
    /// without a registry lookup.
    pub base_capabilities: Option<Vec<String>>,
    /// Per-run permitted capability ceiling of the proposing agent.
    pub permitted_capabilities: Option<Vec<String>>,
    pub motivation: String,
    pub examples: Vec<ProposalExample>,
    pub expected_improvement: String,
    pub requested_capabilities: Vec<String>,
    pub candidate: SkillPackage,
}

impl SkillProposalDraft {
    pub fn new(
        project_id: ProjectId,
        source_run_id: RunId,
        source_role: ProductionRoleKind,
        candidate: SkillPackage,
    ) -> Self {
        Self {
            proposal_id: None,
            project_id,
            source_run_id,
            source_role,
            base_skill_id: None,
            base_version: None,
            base_capabilities: None,
            permitted_capabilities: None,
            motivation: String::new(),
            examples: Vec::new(),
            expected_improvement: String::new(),
            requested_capabilities: candidate.requires_capabilities.clone(),
            candidate,
        }
    }

    /// Build a draft whose candidate is loaded from raw Contract v1
    /// JSON through the shared registry validator (duplicate keys,
    /// malformed descriptors, unsupported capabilities all rejected).
    #[allow(clippy::too_many_arguments)]
    pub fn from_raw_candidate(
        project_id: ProjectId,
        source_run_id: RunId,
        source_role: ProductionRoleKind,
        raw_candidate_json: &str,
        motivation: impl Into<String>,
        examples: Vec<ProposalExample>,
        expected_improvement: impl Into<String>,
        requested_capabilities: Vec<String>,
    ) -> ProposalResult<Self> {
        let candidate = load_package_str(raw_candidate_json).map_err(ProposalError::from)?;
        Ok(Self {
            proposal_id: None,
            project_id,
            source_run_id,
            source_role,
            base_skill_id: None,
            base_version: None,
            base_capabilities: None,
            permitted_capabilities: None,
            motivation: motivation.into(),
            examples,
            expected_improvement: expected_improvement.into(),
            requested_capabilities,
            candidate,
        })
    }

    pub fn with_proposal_id(mut self, proposal_id: ProposalId) -> Self {
        self.proposal_id = Some(proposal_id);
        self
    }

    pub fn with_motivation(mut self, motivation: impl Into<String>) -> Self {
        self.motivation = motivation.into();
        self
    }

    pub fn with_examples(mut self, examples: Vec<ProposalExample>) -> Self {
        self.examples = examples;
        self
    }

    pub fn with_expected_improvement(mut self, expected: impl Into<String>) -> Self {
        self.expected_improvement = expected.into();
        self
    }

    pub fn with_requested_capabilities(mut self, capabilities: Vec<String>) -> Self {
        self.requested_capabilities = capabilities;
        self
    }

    pub fn as_revision(
        mut self,
        base_skill_id: impl Into<String>,
        base_version: impl Into<String>,
    ) -> Self {
        self.base_skill_id = Some(base_skill_id.into());
        self.base_version = Some(base_version.into());
        self
    }

    pub fn with_base_capabilities(mut self, capabilities: Vec<String>) -> Self {
        self.base_capabilities = Some(capabilities);
        self
    }

    pub fn with_permitted_capabilities(mut self, capabilities: Vec<String>) -> Self {
        self.permitted_capabilities = Some(capabilities);
        self
    }
}

/// A stored immutable candidate proposal.
#[derive(Clone, Debug)]
pub struct SkillProposal {
    pub proposal_id: ProposalId,
    pub project_id: ProjectId,
    pub source_run_id: RunId,
    pub source_role: ProductionRoleKind,
    pub base_skill_id: Option<String>,
    pub base_version: Option<String>,
    pub motivation: String,
    pub examples: Vec<ProposalExample>,
    pub expected_improvement: String,
    pub requested_capabilities: Vec<String>,
    /// Effective capability ceiling enforced at proposal and replay.
    pub capability_ceiling: Vec<String>,
    pub candidate: SkillPackage,
    /// Canonical candidate content hash (64 lowercase hex chars).
    pub content_hash: ContentHash,
    pub status: ProposalStatus,
}

impl SkillProposal {
    /// `sha256:<hex>` form of [`Self::content_hash`].
    pub fn content_hash_sha256(&self) -> String {
        format!("sha256:{}", self.content_hash.as_str())
    }

    pub fn candidate_skill_id(&self) -> &str {
        &self.candidate.pinned_ref.skill_id
    }

    pub fn is_revision(&self) -> bool {
        self.base_skill_id.is_some()
    }
}

fn role_from_str(value: &str) -> ProposalResult<ProductionRoleKind> {
    use ProductionRoleKind::*;
    for role in [
        CreativeDirector,
        WritersRoom,
        PitchCritic,
        CastDesigner,
        EnvironmentDesigner,
        PropDirector,
        ChunkScriptwriter,
        ShotPlanner,
    ] {
        if role.as_str() == value {
            return Ok(role);
        }
    }
    Err(ProposalError::invalid_draft(format!(
        "unknown source role {value:?}"
    )))
}

/// Isolated, thread-safe store for candidate skill proposals.
///
/// Completely separate from [`VersionedSkillRegistry`]: inserting,
/// listing, transitioning, or replaying proposals here never reads
/// or writes active registry state.
#[derive(Clone, Debug, Default)]
pub struct SkillProposalStore {
    inner: Arc<Mutex<BTreeMap<(ProjectId, ProposalId), SkillProposal>>>,
}

impl SkillProposalStore {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(
        &self,
    ) -> ProposalResult<std::sync::MutexGuard<'_, BTreeMap<(ProjectId, ProposalId), SkillProposal>>>
    {
        self.inner.lock().map_err(|_| ProposalError::LockPoisoned)
    }

    /// Validate and store a candidate proposal. The registry is
    /// never consulted or mutated by this method.
    pub fn propose(&self, draft: SkillProposalDraft) -> ProposalResult<SkillProposal> {
        self.propose_inner(draft, None)
    }

    /// Validate against an explicit baseline package: requested and
    /// declared capabilities must be a subset of the baseline's.
    pub fn propose_with_baseline(
        &self,
        draft: SkillProposalDraft,
        baseline: Option<&SkillPackage>,
    ) -> ProposalResult<SkillProposal> {
        self.propose_inner(draft, baseline)
    }

    /// Validate a revision against the project's active baseline in
    /// `registry` (read-only; the registry is never mutated).
    pub fn propose_against_registry(
        &self,
        registry: &VersionedSkillRegistry,
        draft: SkillProposalDraft,
    ) -> ProposalResult<SkillProposal> {
        let baseline = match &draft.base_skill_id {
            None => None,
            Some(skill_id) => {
                let package = registry
                    .resolve_active(&draft.project_id, skill_id)
                    .map_err(ProposalError::from)?;
                if let Some(base_version) = &draft.base_version {
                    if package.pinned_ref.version != *base_version {
                        return Err(ProposalError::BaseMismatch {
                            reason: format!(
                                "base version {base_version} does not match active version {} for {skill_id}",
                                package.pinned_ref.version
                            ),
                        });
                    }
                }
                Some(package)
            }
        };
        self.propose_inner(draft, baseline.as_ref())
    }

    fn propose_inner(
        &self,
        draft: SkillProposalDraft,
        baseline: Option<&SkillPackage>,
    ) -> ProposalResult<SkillProposal> {
        // Base coherence first: both fields together or neither.
        match (&draft.base_skill_id, &draft.base_version) {
            (Some(_), None) | (None, Some(_)) => {
                return Err(ProposalError::invalid_draft(
                    "base_skill_id and base_version must be set together",
                ));
            }
            _ => {}
        }
        if let Some(base_id) = &draft.base_skill_id {
            if has_line_separator(base_id) || base_id.trim().is_empty() {
                return Err(ProposalError::invalid_draft("base_skill_id is invalid"));
            }
        }

        nonempty_field(&draft.motivation, "motivation")?;
        nonempty_field(&draft.expected_improvement, "expected_improvement")?;
        if draft.examples.is_empty() {
            return Err(ProposalError::invalid_draft("examples must not be empty"));
        }
        if draft.examples.len() > MAX_PROPOSAL_EXAMPLES {
            return Err(ProposalError::invalid_draft(format!(
                "examples exceed {MAX_PROPOSAL_EXAMPLES} entries"
            )));
        }
        for example in &draft.examples {
            example.validate()?;
        }

        // Duplicate requested capabilities are a mismatch, fail closed.
        let mut seen: HashSet<&str> = HashSet::new();
        for capability in &draft.requested_capabilities {
            if has_line_separator(capability) {
                return Err(ProposalError::invalid_draft(
                    "requested capabilities must not contain Unicode line or paragraph separators",
                ));
            }
            if !seen.insert(capability.as_str()) {
                return Err(ProposalError::CapabilityMismatch {
                    requested_capabilities: draft.requested_capabilities.clone(),
                    declared_capabilities: draft.candidate.requires_capabilities.clone(),
                });
            }
        }
        // Every requested capability must be Contract v1 supported.
        let supported = supported_set();
        for capability in &draft.requested_capabilities {
            if !supported.contains(capability) {
                return Err(ProposalError::CapabilityExpansion {
                    capability: capability.clone(),
                    allowed_capabilities: SUPPORTED_CAPABILITIES
                        .iter()
                        .map(|s| (*s).to_string())
                        .collect(),
                });
            }
        }

        // Full Contract v1 validation through the registry loader.
        let candidate = validate_candidate(&draft.candidate)?;

        // Requested and declared capability sets must match exactly.
        let requested_set: BTreeSet<&str> = draft
            .requested_capabilities
            .iter()
            .map(String::as_str)
            .collect();
        let declared_set: BTreeSet<&str> = candidate
            .requires_capabilities
            .iter()
            .map(String::as_str)
            .collect();
        if requested_set != declared_set {
            return Err(ProposalError::CapabilityMismatch {
                requested_capabilities: sorted_unique(&draft.requested_capabilities),
                declared_capabilities: sorted_unique(&candidate.requires_capabilities),
            });
        }

        // Revision coherence with the candidate itself.
        if let Some(base_id) = &draft.base_skill_id {
            if candidate.pinned_ref.skill_id != *base_id {
                return Err(ProposalError::BaseMismatch {
                    reason: format!(
                        "candidate skill {} does not revise base skill {base_id}",
                        candidate.pinned_ref.skill_id
                    ),
                });
            }
            if let Some(base_version) = &draft.base_version {
                if candidate.pinned_ref.version == *base_version {
                    return Err(ProposalError::BaseMismatch {
                        reason: format!(
                            "candidate version {} equals base version {base_version}; a revision needs a new version",
                            candidate.pinned_ref.version
                        ),
                    });
                }
            }
        }
        if let Some(baseline) = baseline {
            if let Some(base_id) = &draft.base_skill_id {
                if baseline.pinned_ref.skill_id != *base_id {
                    return Err(ProposalError::BaseMismatch {
                        reason: format!(
                            "baseline skill {} does not match base skill {base_id}",
                            baseline.pinned_ref.skill_id
                        ),
                    });
                }
            }
            if let Some(base_version) = &draft.base_version {
                if baseline.pinned_ref.version != *base_version {
                    return Err(ProposalError::BaseMismatch {
                        reason: format!(
                            "baseline version {} does not match base version {base_version}",
                            baseline.pinned_ref.version
                        ),
                    });
                }
            }
        }

        // Capability ceilings: supported allowlist always, then any
        // supplied permitted/base/baseline ceilings. Expansion of any
        // ceiling rejects before storing.
        let mut ceilings: Vec<Vec<String>> = Vec::new();
        if let Some(permitted) = &draft.permitted_capabilities {
            check_subset(&draft.requested_capabilities, permitted)?;
            ceilings.push(permitted.clone());
        }
        if let Some(base_caps) = &draft.base_capabilities {
            check_subset(&draft.requested_capabilities, base_caps)?;
            ceilings.push(base_caps.clone());
        }
        if let Some(baseline) = baseline {
            check_subset(
                &draft.requested_capabilities,
                &baseline.requires_capabilities,
            )?;
            ceilings.push(baseline.requires_capabilities.clone());
        }
        let capability_ceiling = intersect_ceilings(&ceilings);
        let content_hash = canonical_skill_content_hash(&candidate);
        if content_hash != candidate.pinned_ref.content_hash {
            return Err(ProposalError::HashMismatch {
                expected: candidate.pinned_ref.content_hash.clone(),
                actual: content_hash,
            });
        }

        let mut map = self.lock()?;
        let proposal_id = match &draft.proposal_id {
            Some(id) => id.clone(),
            None => {
                let mut n = 1u64;
                loop {
                    let candidate_id = ProposalId::new(format!("proposal-{n}"))?;
                    let key = (draft.project_id.clone(), candidate_id.clone());
                    if !map.contains_key(&key) {
                        break candidate_id;
                    }
                    n += 1;
                }
            }
        };
        let key = (draft.project_id.clone(), proposal_id.clone());
        if map.contains_key(&key) {
            return Err(ProposalError::DuplicateProposalId {
                project_id: draft.project_id.clone(),
                proposal_id,
            });
        }
        let proposal = SkillProposal {
            proposal_id: proposal_id.clone(),
            project_id: draft.project_id.clone(),
            source_run_id: draft.source_run_id.clone(),
            source_role: draft.source_role,
            base_skill_id: draft.base_skill_id.clone(),
            base_version: draft.base_version.clone(),
            motivation: draft.motivation.clone(),
            examples: draft.examples.clone(),
            expected_improvement: draft.expected_improvement.clone(),
            requested_capabilities: sorted_unique(&draft.requested_capabilities),
            capability_ceiling,
            candidate,
            content_hash,
            status: ProposalStatus::Proposed,
        };
        // The serialized proposal must fit the one JSONL line bound
        // enforced on import, so an accepted proposal always
        // round-trips through export -> import.
        let serialized = serde_json::to_string(&Self::proposal_to_json(&proposal))
            .map_err(|e| ProposalError::invalid_draft(format!("cannot serialize proposal: {e}")))?;
        if serialized.len() > MAX_PROPOSAL_LINE_BYTES {
            return Err(ProposalError::invalid_draft(format!(
                "serialized proposal exceeds {MAX_PROPOSAL_LINE_BYTES} bytes ({} bytes)",
                serialized.len()
            )));
        }
        map.insert(key, proposal.clone());
        Ok(proposal)
    }

    /// Project-scoped lookup. A proposal from another project is
    /// indistinguishable from a missing one (`NotFound`).
    pub fn get(
        &self,
        project_id: &ProjectId,
        proposal_id: &ProposalId,
    ) -> ProposalResult<SkillProposal> {
        let map = self.lock()?;
        map.get(&(project_id.clone(), proposal_id.clone()))
            .cloned()
            .ok_or_else(|| ProposalError::NotFound {
                proposal_id: proposal_id.clone(),
            })
    }

    /// All proposals of one project, sorted by proposal id.
    pub fn list(&self, project_id: &ProjectId) -> ProposalResult<Vec<SkillProposal>> {
        let map = self.lock()?;
        Ok(map
            .iter()
            .filter(|((pid, _), _)| pid == project_id)
            .map(|(_, proposal)| proposal.clone())
            .collect())
    }

    pub fn len(&self, project_id: &ProjectId) -> ProposalResult<usize> {
        Ok(self.list(project_id)?.len())
    }

    pub fn is_empty(&self, project_id: &ProjectId) -> ProposalResult<bool> {
        Ok(self.len(project_id)? == 0)
    }

    /// Advance the proposal lifecycle. This never touches the active
    /// registry, even for `Promoted`.
    pub fn set_status(
        &self,
        project_id: &ProjectId,
        proposal_id: &ProposalId,
        next: ProposalStatus,
    ) -> ProposalResult<SkillProposal> {
        let mut map = self.lock()?;
        let proposal = map
            .get_mut(&(project_id.clone(), proposal_id.clone()))
            .ok_or_else(|| ProposalError::NotFound {
                proposal_id: proposal_id.clone(),
            })?;
        if !proposal.status.can_transition_to(next) {
            return Err(ProposalError::InvalidTransition {
                from: proposal.status,
                to: next,
            });
        }
        proposal.status = next;
        Ok(proposal.clone())
    }

    pub fn mark_evaluated(
        &self,
        project_id: &ProjectId,
        proposal_id: &ProposalId,
    ) -> ProposalResult<SkillProposal> {
        self.set_status(project_id, proposal_id, ProposalStatus::Evaluated)
    }

    pub fn reject(
        &self,
        project_id: &ProjectId,
        proposal_id: &ProposalId,
    ) -> ProposalResult<SkillProposal> {
        self.set_status(project_id, proposal_id, ProposalStatus::Rejected)
    }

    pub fn promote(
        &self,
        project_id: &ProjectId,
        proposal_id: &ProposalId,
    ) -> ProposalResult<SkillProposal> {
        self.set_status(project_id, proposal_id, ProposalStatus::Promoted)
    }

    fn proposal_to_json(proposal: &SkillProposal) -> serde_json::Value {
        let examples: Vec<serde_json::Value> = proposal
            .examples
            .iter()
            .map(|e| {
                serde_json::json!({
                    "input": e.input,
                    "observed_failure": e.observed_failure,
                    "expected_outcome": e.expected_outcome,
                })
            })
            .collect();
        serde_json::json!({
            "proposal_id": proposal.proposal_id.as_str(),
            "project_id": proposal.project_id.as_str(),
            "source_run_id": proposal.source_run_id.as_str(),
            "source_role": proposal.source_role.as_str(),
            "base_skill_id": proposal.base_skill_id,
            "base_version": proposal.base_version,
            "motivation": proposal.motivation,
            "examples": examples,
            "expected_improvement": proposal.expected_improvement,
            "requested_capabilities": proposal.requested_capabilities,
            "capability_ceiling": proposal.capability_ceiling,
            "candidate_raw": candidate_package_to_raw_json(&proposal.candidate),
            "content_hash": proposal.content_hash.as_str(),
            "status": proposal.status.as_str(),
        })
    }

    /// Serialize one project's proposals as JSON lines (bounded).
    pub fn export_jsonl(&self, project_id: &ProjectId) -> ProposalResult<String> {
        let proposals = self.list(project_id)?;
        let mut out = String::new();
        for proposal in &proposals {
            let line = serde_json::to_string(&Self::proposal_to_json(proposal)).map_err(|e| {
                ProposalError::invalid_draft(format!("cannot serialize proposal: {e}"))
            })?;
            if line.len() > MAX_PROPOSAL_LINE_BYTES {
                return Err(ProposalError::invalid_draft(format!(
                    "serialized proposal {} exceeds {MAX_PROPOSAL_LINE_BYTES} bytes ({} bytes)",
                    proposal.proposal_id,
                    line.len()
                )));
            }
            out.push_str(&line);
            out.push('\n');
        }
        if out.len() > MAX_PROPOSAL_STORE_BYTES {
            return Err(ProposalError::invalid_draft(format!(
                "proposal export exceeds {MAX_PROPOSAL_STORE_BYTES} bytes"
            )));
        }
        Ok(out)
    }

    /// Import JSONL produced by [`Self::export_jsonl`]. Every line is
    /// re-validated through the same proposal path (including the
    /// Contract v1 loader for the embedded raw candidate) before the
    /// stored status is restored. Import is all-or-nothing per
    /// call: proposals are staged and validated first, and only
    /// inserted when every line is valid and non-duplicate.
    pub fn import_jsonl(&self, raw: &str) -> ProposalResult<usize> {
        if raw.len() > MAX_PROPOSAL_STORE_BYTES {
            return Err(ProposalError::invalid_draft(format!(
                "proposal import exceeds {MAX_PROPOSAL_STORE_BYTES} bytes"
            )));
        }
        let mut staged: Vec<SkillProposal> = Vec::new();
        for (index, line) in raw.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            if line.len() > MAX_PROPOSAL_LINE_BYTES {
                return Err(ProposalError::invalid_draft(format!(
                    "proposal import line {} exceeds {MAX_PROPOSAL_LINE_BYTES} bytes ({} bytes)",
                    index + 1,
                    line.len()
                )));
            }
            let value: serde_json::Value = serde_json::from_str(line).map_err(|e| {
                ProposalError::invalid_draft(format!(
                    "proposal import line {}: malformed JSON: {e}",
                    index + 1
                ))
            })?;
            let obj = value.as_object().ok_or_else(|| {
                ProposalError::invalid_draft(format!(
                    "proposal import line {} must be an object",
                    index + 1
                ))
            })?;
            let get_str = |name: &str| -> ProposalResult<String> {
                obj.get(name)
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string)
                    .ok_or_else(|| {
                        ProposalError::invalid_draft(format!(
                            "proposal import line {}: missing string field {name:?}",
                            index + 1
                        ))
                    })
            };
            let get_str_vec = |name: &str| -> ProposalResult<Vec<String>> {
                let arr = obj
                    .get(name)
                    .and_then(serde_json::Value::as_array)
                    .ok_or_else(|| {
                        ProposalError::invalid_draft(format!(
                            "proposal import line {}: field {name:?} must be an array",
                            index + 1
                        ))
                    })?;
                let mut out = Vec::with_capacity(arr.len());
                for item in arr {
                    out.push(item.as_str().map(str::to_string).ok_or_else(|| {
                        ProposalError::invalid_draft(format!(
                            "proposal import line {}: field {name:?} must contain strings",
                            index + 1
                        ))
                    })?);
                }
                Ok(out)
            };
            let candidate_raw = get_str("candidate_raw")?;
            let candidate = load_package_str(&candidate_raw).map_err(ProposalError::from)?;
            let content_hash_str = get_str("content_hash")?;
            let content_hash = ContentHash::new(content_hash_str.clone()).map_err(|_| {
                ProposalError::invalid_draft(format!(
                    "proposal import line {}: invalid content_hash",
                    index + 1
                ))
            })?;
            if content_hash != candidate.pinned_ref.content_hash {
                return Err(ProposalError::HashMismatch {
                    expected: content_hash,
                    actual: candidate.pinned_ref.content_hash.clone(),
                });
            }
            let examples_raw = obj
                .get("examples")
                .and_then(serde_json::Value::as_array)
                .ok_or_else(|| {
                    ProposalError::invalid_draft(format!(
                        "proposal import line {}: missing examples",
                        index + 1
                    ))
                })?;
            let mut examples = Vec::with_capacity(examples_raw.len());
            for raw_example in examples_raw {
                examples.push(ProposalExample {
                    input: raw_example
                        .get("input")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    observed_failure: raw_example
                        .get("observed_failure")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    expected_outcome: raw_example
                        .get("expected_outcome")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                });
            }
            let ceiling = get_str_vec("capability_ceiling")?;
            let draft = SkillProposalDraft {
                proposal_id: Some(ProposalId::new(get_str("proposal_id")?)?),
                project_id: ProjectId::new(get_str("project_id")?).map_err(|_| {
                    ProposalError::invalid_draft(format!(
                        "proposal import line {}: invalid project_id",
                        index + 1
                    ))
                })?,
                source_run_id: RunId::new(get_str("source_run_id")?).map_err(|_| {
                    ProposalError::invalid_draft(format!(
                        "proposal import line {}: invalid source_run_id",
                        index + 1
                    ))
                })?,
                source_role: role_from_str(&get_str("source_role")?)?,
                base_skill_id: opt_string_field(obj, "base_skill_id", index + 1)?,
                base_version: opt_string_field(obj, "base_version", index + 1)?,
                base_capabilities: None,
                permitted_capabilities: Some(ceiling.clone()),
                motivation: get_str("motivation")?,
                examples,
                expected_improvement: get_str("expected_improvement")?,
                requested_capabilities: get_str_vec("requested_capabilities")?,
                candidate,
            };
            // Validate through the normal path, then restore status.
            let mut proposal = self.validate_draft_only(&draft)?;
            proposal.status = ProposalStatus::parse(&get_str("status")?)?;
            staged.push(proposal);
        }
        let mut map = self.lock()?;
        for proposal in &staged {
            let key = (proposal.project_id.clone(), proposal.proposal_id.clone());
            if map.contains_key(&key) {
                return Err(ProposalError::DuplicateProposalId {
                    project_id: proposal.project_id.clone(),
                    proposal_id: proposal.proposal_id.clone(),
                });
            }
        }
        // Also reject duplicates within the staged batch itself.
        let mut seen_keys: HashSet<(ProjectId, ProposalId)> = HashSet::new();
        for proposal in &staged {
            if !seen_keys.insert((proposal.project_id.clone(), proposal.proposal_id.clone())) {
                return Err(ProposalError::DuplicateProposalId {
                    project_id: proposal.project_id.clone(),
                    proposal_id: proposal.proposal_id.clone(),
                });
            }
        }
        let count = staged.len();
        for proposal in staged {
            map.insert(
                (proposal.project_id.clone(), proposal.proposal_id.clone()),
                proposal,
            );
        }
        Ok(count)
    }

    /// Run full draft validation without storing (import staging).
    fn validate_draft_only(&self, draft: &SkillProposalDraft) -> ProposalResult<SkillProposal> {
        // Reuse propose_inner on a scratch store would mutate ids;
        // instead validate by proposing into a throwaway store.
        let scratch = SkillProposalStore::new();
        scratch.propose(draft.clone())
    }

    /// Write one project's proposals to a file as JSONL.
    pub fn save_to_file(&self, path: &Path, project_id: &ProjectId) -> ProposalResult<()> {
        let data = self.export_jsonl(project_id)?;
        std::fs::write(path, data).map_err(|e| ProposalError::Io {
            path: path.to_path_buf(),
            reason: e.to_string(),
        })
    }

    /// Load a JSONL proposal file (bounded read) into this store.
    pub fn load_from_file(&self, path: &Path) -> ProposalResult<usize> {
        use std::io::Read;
        let file = std::fs::File::open(path).map_err(|e| ProposalError::Io {
            path: path.to_path_buf(),
            reason: e.to_string(),
        })?;
        let len = file.metadata().map_err(|e| ProposalError::Io {
            path: path.to_path_buf(),
            reason: e.to_string(),
        })?;
        if len.len() > MAX_PROPOSAL_STORE_BYTES as u64 {
            return Err(ProposalError::invalid_draft(format!(
                "proposal file exceeds {MAX_PROPOSAL_STORE_BYTES} bytes"
            )));
        }
        let mut raw = String::new();
        file.take(MAX_PROPOSAL_STORE_BYTES as u64 + 1)
            .read_to_string(&mut raw)
            .map_err(|e| ProposalError::Io {
                path: path.to_path_buf(),
                reason: e.to_string(),
            })?;
        self.import_jsonl(&raw)
    }
}

/// Verdict of the replay capability-ceiling check.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CapabilityVerdict {
    WithinCeiling,
}

/// Ephemeral read-only overlay: a cloned run snapshot with only the
/// candidate substituted (or added, for a brand-new skill). The
/// source snapshot and registry are never modified.
#[derive(Clone, Debug)]
pub struct IsolatedReplaySnapshot {
    project_id: ProjectId,
    packages: BTreeMap<String, SkillPackage>,
}

impl IsolatedReplaySnapshot {
    pub fn project_id(&self) -> &ProjectId {
        &self.project_id
    }
    pub fn skill_ids(&self) -> Vec<&str> {
        self.packages.keys().map(String::as_str).collect()
    }
    pub fn pin_for(&self, skill_id: &str) -> Option<&PinnedSkillRef> {
        self.packages.get(skill_id).map(|p| &p.pinned_ref)
    }
    pub fn len(&self) -> usize {
        self.packages.len()
    }
    pub fn is_empty(&self) -> bool {
        self.packages.is_empty()
    }
    pub fn resolve(&self, skill_id: &str) -> ProposalResult<SkillPackage> {
        let package =
            self.packages
                .get(skill_id)
                .ok_or_else(|| ProposalError::BaseSkillNotFound {
                    skill_id: skill_id.to_string(),
                })?;
        let actual = canonical_skill_content_hash(package);
        if actual != package.pinned_ref.content_hash {
            return Err(ProposalError::HashMismatch {
                expected: package.pinned_ref.content_hash.clone(),
                actual,
            });
        }
        Ok(package.clone())
    }
}

/// Structured proof of one isolated candidate replay.
#[derive(Clone, Debug)]
pub struct CandidateReplayReport {
    pub proposal_id: ProposalId,
    pub project_id: ProjectId,
    pub candidate_skill_id: String,
    pub candidate_version: String,
    pub candidate_content_hash: ContentHash,
    pub baseline_skill_id: Option<String>,
    pub baseline_version: Option<String>,
    pub baseline_content_hash: Option<ContentHash>,
    pub test_input: String,
    /// Instruction rendered inside the isolated overlay (candidate
    /// instructions plus the test input). No tools are granted.
    pub rendered_instruction: String,
    pub requested_capabilities: Vec<String>,
    pub declared_capabilities: Vec<String>,
    pub capability_ceiling: Vec<String>,
    pub capability_verdict: CapabilityVerdict,
    pub active_pin_before: Option<PinnedSkillRef>,
    pub active_pin_after: Option<PinnedSkillRef>,
    pub snapshot_pin_before: Option<PinnedSkillRef>,
    pub snapshot_pin_after: Option<PinnedSkillRef>,
    pub active_registry_unchanged: bool,
    pub run_snapshot_unchanged: bool,
    pub overlay: IsolatedReplaySnapshot,
}

impl CandidateReplayReport {
    pub fn candidate_hash_sha256(&self) -> String {
        format!("sha256:{}", self.candidate_content_hash.as_str())
    }
    pub fn baseline_hash_sha256(&self) -> Option<String> {
        self.baseline_content_hash
            .as_ref()
            .map(|h| format!("sha256:{}", h.as_str()))
    }
    pub fn isolated_instructions(&self) -> &str {
        &self.rendered_instruction
    }
}

/// Replay a stored candidate in complete isolation against a run
/// snapshot and the live registry (both read-only here).
pub fn replay_candidate_in_isolation(
    store: &SkillProposalStore,
    registry: &VersionedSkillRegistry,
    snapshot: &SkillSnapshot,
    project_id: &ProjectId,
    proposal_id: &ProposalId,
    test_input: &str,
) -> ProposalResult<CandidateReplayReport> {
    nonempty_field(test_input, "test_input")?;
    if test_input.len() > MAX_REPLAY_INPUT_BYTES {
        return Err(ProposalError::invalid_draft(format!(
            "test_input exceeds {MAX_REPLAY_INPUT_BYTES} bytes"
        )));
    }
    if snapshot.project_id() != project_id {
        return Err(ProposalError::ProjectMismatch {
            project_id: project_id.clone(),
            proposal_id: proposal_id.clone(),
        });
    }
    // Cross-project proposals are invisible here too.
    let proposal = store.get(project_id, proposal_id)?;
    if proposal.project_id != *project_id {
        return Err(ProposalError::ProjectMismatch {
            project_id: project_id.clone(),
            proposal_id: proposal_id.clone(),
        });
    }
    // Re-validate the candidate through the shared loader and
    // re-enforce capability ceilings against the snapshot baseline.
    let candidate = validate_candidate(&proposal.candidate)?;
    if candidate.pinned_ref.content_hash != proposal.content_hash {
        return Err(ProposalError::HashMismatch {
            expected: proposal.content_hash.clone(),
            actual: candidate.pinned_ref.content_hash.clone(),
        });
    }
    check_subset(
        &proposal.requested_capabilities,
        &proposal.capability_ceiling,
    )?;
    check_subset(
        &candidate.requires_capabilities,
        &proposal.capability_ceiling,
    )?;

    let candidate_skill_id = candidate.pinned_ref.skill_id.clone();
    let snapshot_pin_before = snapshot.pin_for(&candidate_skill_id).cloned();
    let active_pin_before =
        active_ref_or_none(registry.active_ref(project_id, &candidate_skill_id))?;
    let snapshot_pins_before = snapshot.pins();

    // Baseline: the snapshot's package for this skill, when present.
    let baseline_package: Option<SkillPackage> = match snapshot.resolve(&candidate_skill_id) {
        Ok(package) => Some(package),
        Err(VersionedSkillRegistryError::SkillNotFound { .. }) => None,
        Err(e) => return Err(ProposalError::from(e)),
    };
    if proposal.base_skill_id.is_some() && baseline_package.is_none() {
        return Err(ProposalError::BaseSkillNotFound {
            skill_id: candidate_skill_id.clone(),
        });
    }
    // A revision proposal is based on one recorded baseline version;
    // replay must substitute over exactly that snapshot baseline.
    match (&proposal.base_skill_id, &proposal.base_version) {
        (Some(base_skill_id), Some(base_version)) => {
            let baseline = baseline_package.as_ref().expect("checked above");
            if baseline.pinned_ref.skill_id != *base_skill_id {
                return Err(ProposalError::BaseMismatch {
                    reason: format!(
                        "snapshot baseline skill {} does not match proposal base skill {base_skill_id}",
                        baseline.pinned_ref.skill_id
                    ),
                });
            }
            if baseline.pinned_ref.version != *base_version {
                return Err(ProposalError::BaseMismatch {
                    reason: format!(
                        "proposal base version {base_version} does not match snapshot baseline version {} for {base_skill_id}",
                        baseline.pinned_ref.version
                    ),
                });
            }
        }
        (Some(_), None) | (None, Some(_)) => {
            return Err(ProposalError::BaseMismatch {
                reason: "base_skill_id and base_version must be set together".to_string(),
            });
        }
        (None, None) => {}
    }
    if let Some(baseline) = &baseline_package {
        check_subset(
            &proposal.requested_capabilities,
            &baseline.requires_capabilities,
        )?;
        check_subset(
            &candidate.requires_capabilities,
            &baseline.requires_capabilities,
        )?;
    }

    // Ephemeral overlay: clone every snapshot package, substitute
    // only the candidate.
    let mut packages: BTreeMap<String, SkillPackage> = BTreeMap::new();
    for skill_id in snapshot.skill_ids() {
        let package = snapshot.resolve(skill_id).map_err(ProposalError::from)?;
        packages.insert(skill_id.to_string(), package);
    }
    packages.insert(candidate_skill_id.clone(), candidate.clone());
    let overlay = IsolatedReplaySnapshot {
        project_id: project_id.clone(),
        packages,
    };

    let rendered_instruction = format!(
        "[Candidate replay proposal={} project={} skill={}@{} candidate_hash=sha256:{}]\n{}\n\n[Test input]\n{}",
        proposal.proposal_id,
        project_id.as_str(),
        candidate.pinned_ref.skill_id,
        candidate.pinned_ref.version,
        candidate.pinned_ref.content_hash.as_str(),
        candidate.instructions,
        test_input,
    );
    if has_line_separator(&rendered_instruction) {
        // Candidate instructions were loader-validated; test_input was
        // checked above. This is defensive only.
        return Err(ProposalError::invalid_draft(
            "rendered replay instruction contains a Unicode line or paragraph separator",
        ));
    }

    // Prove nothing live moved.
    let active_pin_after =
        active_ref_or_none(registry.active_ref(project_id, &candidate_skill_id))?;
    let snapshot_pin_after = snapshot.pin_for(&candidate_skill_id).cloned();
    let active_registry_unchanged = active_pin_before == active_pin_after;
    let run_snapshot_unchanged =
        snapshot_pins_before == snapshot.pins() && snapshot_pin_before == snapshot_pin_after;
    if !active_registry_unchanged {
        return Err(ProposalError::RegistryMutated {
            reason: "active registry pin changed during replay".to_string(),
        });
    }
    if !run_snapshot_unchanged {
        return Err(ProposalError::RegistryMutated {
            reason: "run snapshot changed during replay".to_string(),
        });
    }

    Ok(CandidateReplayReport {
        proposal_id: proposal.proposal_id.clone(),
        project_id: project_id.clone(),
        candidate_skill_id: candidate_skill_id.clone(),
        candidate_version: candidate.pinned_ref.version.clone(),
        candidate_content_hash: candidate.pinned_ref.content_hash.clone(),
        baseline_skill_id: baseline_package
            .as_ref()
            .map(|p| p.pinned_ref.skill_id.clone()),
        baseline_version: baseline_package
            .as_ref()
            .map(|p| p.pinned_ref.version.clone()),
        baseline_content_hash: baseline_package
            .as_ref()
            .map(|p| p.pinned_ref.content_hash.clone()),
        test_input: test_input.to_string(),
        rendered_instruction,
        requested_capabilities: proposal.requested_capabilities.clone(),
        declared_capabilities: candidate.requires_capabilities.clone(),
        capability_ceiling: proposal.capability_ceiling.clone(),
        capability_verdict: CapabilityVerdict::WithinCeiling,
        active_pin_before,
        active_pin_after,
        snapshot_pin_before,
        snapshot_pin_after,
        active_registry_unchanged,
        run_snapshot_unchanged,
        overlay,
    })
}

/// Stateful harness bundling a proposal store with a registry.
#[derive(Clone, Debug)]
pub struct CandidateReplayHarness {
    store: SkillProposalStore,
    registry: VersionedSkillRegistry,
}

impl CandidateReplayHarness {
    pub fn new(store: SkillProposalStore, registry: VersionedSkillRegistry) -> Self {
        Self { store, registry }
    }
    pub fn store(&self) -> &SkillProposalStore {
        &self.store
    }
    pub fn registry(&self) -> &VersionedSkillRegistry {
        &self.registry
    }
    pub fn replay(
        &self,
        snapshot: &SkillSnapshot,
        project_id: &ProjectId,
        proposal_id: &ProposalId,
        test_input: &str,
    ) -> ProposalResult<CandidateReplayReport> {
        replay_candidate_in_isolation(
            &self.store,
            &self.registry,
            snapshot,
            project_id,
            proposal_id,
            test_input,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pin() -> PinnedSkillRef {
        PinnedSkillRef {
            skill_id: "slate.x".to_string(),
            version: "1.0.0".to_string(),
            content_hash: ContentHash::new("0".repeat(64)).expect("valid hash"),
        }
    }

    #[test]
    fn active_ref_or_none_only_treats_skill_not_found_as_none() {
        assert_eq!(active_ref_or_none(Ok(pin())).unwrap(), Some(pin()));
        assert_eq!(
            active_ref_or_none(Err(VersionedSkillRegistryError::SkillNotFound {
                skill_id: "slate.x".to_string(),
            }))
            .unwrap(),
            None
        );
        // Lock poisoning must propagate, never read as "no pin".
        let err = active_ref_or_none(Err(VersionedSkillRegistryError::LockPoisoned)).unwrap_err();
        assert!(matches!(err, ProposalError::LockPoisoned), "got {err:?}");
        // Any other registry error must also propagate.
        let err = active_ref_or_none(Err(VersionedSkillRegistryError::Internal {
            reason: "boom".to_string(),
        }))
        .unwrap_err();
        assert!(matches!(err, ProposalError::Registry { .. }), "got {err:?}");
        let err = active_ref_or_none(Err(VersionedSkillRegistryError::Io {
            path: PathBuf::from("x"),
            reason: "boom".to_string(),
        }))
        .unwrap_err();
        assert!(matches!(err, ProposalError::Registry { .. }), "got {err:?}");
    }

    #[test]
    fn opt_string_field_distinguishes_null_and_missing_from_malformed() {
        for field in ["base_skill_id", "base_version"] {
            let missing = serde_json::Map::new();
            assert_eq!(opt_string_field(&missing, field, 1).unwrap(), None);

            let null_obj: serde_json::Map<String, serde_json::Value> =
                serde_json::from_str(&format!(r#"{{"{field}": null}}"#)).unwrap();
            assert_eq!(opt_string_field(&null_obj, field, 1).unwrap(), None);

            let str_obj: serde_json::Map<String, serde_json::Value> =
                serde_json::from_str(&format!(r#"{{"{field}": "1.0.0"}}"#)).unwrap();
            assert_eq!(
                opt_string_field(&str_obj, field, 1).unwrap(),
                Some("1.0.0".to_string())
            );

            for raw in [
                format!(r#"{{"{field}": 123}}"#),
                format!(r#"{{"{field}": true}}"#),
                format!(r#"{{"{field}": []}}"#),
                format!(r#"{{"{field}": {{}}}}"#),
            ] {
                let obj: serde_json::Map<String, serde_json::Value> =
                    serde_json::from_str(&raw).unwrap();
                let err = opt_string_field(&obj, field, 7).unwrap_err();
                assert!(
                    matches!(err, ProposalError::InvalidDraft { .. }),
                    "{raw} got {err:?}"
                );
            }
        }
    }

    #[test]
    fn proposal_line_bound_is_within_store_bound() {
        let (line, store) = (MAX_PROPOSAL_LINE_BYTES, MAX_PROPOSAL_STORE_BYTES);
        assert!(line <= store);
        assert_eq!(line, 4 * 1024 * 1024);
    }
}
