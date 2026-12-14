//! Selective artifact invalidation and rebuild preview (SLA-72).
//!
//! A deterministic, strictly project-scoped dependency DAG from
//! approved inputs (shared directory assets pinned at an exact
//! `(asset_id, revision)` or short-local overrides) through shots and
//! audio to composites and exports. Given one or more input changes,
//! [`InvalidationGraph::preview_invalidation`] is a pure read-only
//! dry run: it reports exactly which nodes a rebuild would touch, in
//! topological rebuild order, which nodes stay valid, and which nodes
//! stay valid only because they remain pinned to an earlier shared
//! revision. Nothing is mutated by a preview.
//!
//! Applying an approved preview records a new monotonic version for
//! each rebuilt node while retaining every previous version in the
//! per-node history, so `version 1` of a rebuilt shot remains readable
//! forever. Registering a new directory revision never invalidates a
//! node that is still pinned to an earlier revision; only an explicit
//! [`InputChange::PinAdvanced`] (or an advance-all-pins policy) does.

use crate::project_directory::ProjectDirectoryStore;
use crate::run_manifest::{LocalOverride, PinnedSharedEntry, RunManifest};
use crate::sha256_hex;
use slate_domain::{ArtifactRef, ContentHash, ProjectId, Revision};
use std::collections::{BTreeMap, BTreeSet};

/// Stable logical identity of one graph node inside one project, for
/// example `bg:courtyard`, `shot:01`, `narration:line-1` or
/// `export:final`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DependencyNodeId(String);

impl DependencyNodeId {
    /// Wrap an id string. Emptiness and framing are validated on
    /// insertion into an [`InvalidationGraph`], fail-closed.
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// Validating constructor: rejects empty or control-bearing ids.
    pub fn try_new(value: impl Into<String>) -> Result<Self, InvalidationError> {
        let value = value.into();
        validate_node_id_str(&value)?;
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn into_string(self) -> String {
        self.0
    }
}

impl std::fmt::Display for DependencyNodeId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<String> for DependencyNodeId {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&str> for DependencyNodeId {
    fn from(value: &str) -> Self {
        Self(value.to_string())
    }
}

impl From<&String> for DependencyNodeId {
    fn from(value: &String) -> Self {
        Self(value.clone())
    }
}

impl AsRef<str> for DependencyNodeId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

/// Role of one node in the production graph.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ArtifactKind {
    /// A shared project-directory asset, pinned at an exact revision.
    SharedAsset,
    /// A short-local approved input (script, dialogue, voice track,
    /// local override) that is not a shared directory revision.
    LocalInput,
    /// A script or dialogue input feeding narration.
    Script,
    /// One generated or assembled shot.
    Shot,
    /// A standalone visual element (title card, overlay).
    Visual,
    /// A narration track or line.
    Narration,
    /// A music track.
    Music,
    /// The mixed audio track.
    AudioMix,
    /// The assembled composite of shots, visuals and audio.
    Composite,
    /// A final exported artifact.
    Export,
}

impl ArtifactKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::SharedAsset => "shared-asset",
            Self::LocalInput => "local-input",
            Self::Script => "script",
            Self::Shot => "shot",
            Self::Visual => "visual",
            Self::Narration => "narration",
            Self::Music => "music",
            Self::AudioMix => "audio-mix",
            Self::Composite => "composite",
            Self::Export => "export",
        }
    }
}

impl std::fmt::Display for ArtifactKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One exact shared directory pin backing a node:
/// `(asset_id, revision, content_hash)` as published in
/// [`ProjectDirectoryStore`] and pinned on a run manifest.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PinnedAssetRef {
    pub asset_id: String,
    pub revision: Revision,
    pub content_hash: ContentHash,
}

impl PinnedAssetRef {
    pub fn new(asset_id: impl Into<String>, revision: Revision, content_hash: ContentHash) -> Self {
        Self {
            asset_id: asset_id.into(),
            revision,
            content_hash,
        }
    }
}

impl From<PinnedSharedEntry> for PinnedAssetRef {
    fn from(entry: PinnedSharedEntry) -> Self {
        Self {
            asset_id: entry.asset_id,
            revision: entry.revision,
            content_hash: entry.content_hash,
        }
    }
}

/// One immutable version of one graph node. The current version of a
/// node and every retained historical version share this shape, so a
/// rebuilt node's `version 1` snapshot keeps its original hash, pin
/// and parent dependency pins intact.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DependencyNode {
    pub node_id: DependencyNodeId,
    pub project_id: ProjectId,
    pub kind: ArtifactKind,
    /// Monotonic version, starting at 1. Rebuilds append `+1`; old
    /// versions are never rewritten or deleted.
    pub version: u64,
    pub content_hash: ContentHash,
    /// Content-addressed stored bytes for this version, when the node
    /// is backed by a stored artifact.
    pub artifact_ref: Option<ArtifactRef>,
    /// Exact shared directory pin backing this node, when it is (or is
    /// directly derived from) a shared asset.
    pub pinned_directory_asset: Option<PinnedAssetRef>,
    /// Explicit upstream dependencies inside the same project.
    pub dependencies: BTreeSet<DependencyNodeId>,
    /// Dependency versions this snapshot was built against, filled in
    /// by the graph on insertion and on rebuild.
    pub dependency_versions: BTreeMap<DependencyNodeId, u64>,
}

/// Alias for a retained historical snapshot of a node.
pub type NodeVersion = DependencyNode;

impl DependencyNode {
    /// A fresh `version 1` node with no dependencies and no pin.
    pub fn new(
        node_id: impl Into<DependencyNodeId>,
        project_id: ProjectId,
        kind: ArtifactKind,
        content_hash: ContentHash,
    ) -> Self {
        Self {
            node_id: node_id.into(),
            project_id,
            kind,
            version: 1,
            content_hash,
            artifact_ref: None,
            pinned_directory_asset: None,
            dependencies: BTreeSet::new(),
            dependency_versions: BTreeMap::new(),
        }
    }

    /// Builder: set upstream dependencies.
    pub fn with_dependencies(
        mut self,
        dependencies: impl IntoIterator<Item = DependencyNodeId>,
    ) -> Self {
        self.dependencies = dependencies.into_iter().collect();
        self
    }

    /// Builder: depend on the given nodes.
    pub fn depends_on(mut self, dependency: impl Into<DependencyNodeId>) -> Self {
        self.dependencies.insert(dependency.into());
        self
    }

    /// Builder: back this node with an exact shared directory pin.
    pub fn with_pinned_asset(mut self, pinned: PinnedAssetRef) -> Self {
        self.pinned_directory_asset = Some(pinned);
        self
    }

    /// Builder: attach the stored-artifact reference for this version.
    pub fn with_artifact_ref(mut self, artifact_ref: ArtifactRef) -> Self {
        self.artifact_ref = Some(artifact_ref);
        self
    }
}

/// How a [`InputChange::SharedAssetUpdated`] treats nodes still pinned
/// to an earlier revision of that asset.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum UnpinPolicy {
    /// Pinned runs and nodes keep their exact revision. A newer
    /// directory revision alone invalidates nothing; only an explicit
    /// [`InputChange::PinAdvanced`] moves a pin.
    #[default]
    RespectPinned,
    /// Also spelled `KeepPinned` semantics: alias constructor below.
    RespectPinnedRevisions,
    /// Advance every pin of the asset to the new revision, invalidating
    /// each pinned node and its transitive dependents.
    AdvanceAllPins,
}

impl UnpinPolicy {
    pub fn keep_pinned() -> Self {
        Self::RespectPinned
    }
    pub fn follow_latest() -> Self {
        Self::AdvanceAllPins
    }
    pub fn respects_pins(&self) -> bool {
        matches!(self, Self::RespectPinned | Self::RespectPinnedRevisions)
    }
}

/// One proposed change to graph inputs, fed to
/// [`InvalidationGraph::preview_invalidation`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InputChange {
    /// A local (non-shared) input node's bytes changed in place. An
    /// identical `new_content_hash` is a no-op.
    LocalInputUpdated {
        node_id: DependencyNodeId,
        new_content_hash: ContentHash,
    },
    /// A new revision was published in the shared directory. Under
    /// [`UnpinPolicy::RespectPinned`] (the default) this invalidates
    /// nothing that stays pinned to an earlier revision; affected
    /// nodes are reported in `skipped_due_to_pinned_revision`.
    SharedAssetUpdated {
        asset_id: String,
        new_revision: Revision,
        new_content_hash: ContentHash,
        unpin_policy: UnpinPolicy,
    },
    /// One node explicitly advances its shared pin from one exact
    /// revision to another. Only this node (and its transitive
    /// dependents) is invalidated.
    PinAdvanced {
        node_id: DependencyNodeId,
        asset_id: String,
        from_revision: Revision,
        to_revision: Revision,
        new_content_hash: ContentHash,
    },
}

impl InputChange {
    pub fn local_input_updated(
        node_id: impl Into<DependencyNodeId>,
        new_content_hash: ContentHash,
    ) -> Self {
        Self::LocalInputUpdated {
            node_id: node_id.into(),
            new_content_hash,
        }
    }

    /// Shared update that respects pinned revisions (the SLA-72 rule).
    pub fn shared_asset_updated(
        asset_id: impl Into<String>,
        new_revision: Revision,
        new_content_hash: ContentHash,
    ) -> Self {
        Self::SharedAssetUpdated {
            asset_id: asset_id.into(),
            new_revision,
            new_content_hash,
            unpin_policy: UnpinPolicy::RespectPinned,
        }
    }

    pub fn pin_advanced(
        node_id: impl Into<DependencyNodeId>,
        asset_id: impl Into<String>,
        from_revision: Revision,
        to_revision: Revision,
        new_content_hash: ContentHash,
    ) -> Self {
        Self::PinAdvanced {
            node_id: node_id.into(),
            asset_id: asset_id.into(),
            from_revision,
            to_revision,
            new_content_hash,
        }
    }
}

/// Errors from the invalidation graph. Cross-project and unknown
/// lookups fail closed with [`InvalidationError::NotFound`] and never
/// leak whether a node exists in another project.
#[derive(Debug)]
pub enum InvalidationError {
    NotFound {
        project_id: ProjectId,
        node_id: DependencyNodeId,
    },
    VersionNotFound {
        project_id: ProjectId,
        node_id: DependencyNodeId,
        version: u64,
    },
    Cycle {
        node_id: DependencyNodeId,
        dependency: DependencyNodeId,
    },
    SelfDependency {
        node_id: DependencyNodeId,
    },
    UnknownDependency {
        node_id: DependencyNodeId,
        dependency: DependencyNodeId,
    },
    /// The preview no longer matches current versions; re-preview.
    StalePreview {
        reason: String,
    },
    /// A rebuild step would run before an upstream dependency that is
    /// itself slated for rebuild in the same preview.
    DependencyNotRebuilt {
        node_id: DependencyNodeId,
        dependency: DependencyNodeId,
    },
    Conflict {
        reason: String,
    },
    InvalidInput {
        reason: String,
    },
    /// A manifest/directory verification failed.
    VerificationFailed {
        reason: String,
    },
}

impl std::fmt::Display for InvalidationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound {
                project_id,
                node_id,
            } => {
                write!(f, "dependency node not found: {project_id} {node_id}")
            }
            Self::VersionNotFound {
                project_id,
                node_id,
                version,
            } => write!(
                f,
                "dependency node version not found: {project_id} {node_id} v{version}"
            ),
            Self::Cycle {
                node_id,
                dependency,
            } => write!(
                f,
                "dependency cycle: {node_id} cannot depend on {dependency}"
            ),
            Self::SelfDependency { node_id } => {
                write!(f, "node cannot depend on itself: {node_id}")
            }
            Self::UnknownDependency {
                node_id,
                dependency,
            } => write!(f, "unknown dependency {dependency} for node {node_id}"),
            Self::StalePreview { reason } => write!(f, "stale invalidation preview: {reason}"),
            Self::DependencyNotRebuilt {
                node_id,
                dependency,
            } => write!(f, "node {node_id} rebuilt before upstream {dependency}"),
            Self::Conflict { reason } => write!(f, "invalidation conflict: {reason}"),
            Self::InvalidInput { reason } => {
                write!(f, "invalid invalidation input: {reason}")
            }
            Self::VerificationFailed { reason } => {
                write!(f, "invalidation verification failed: {reason}")
            }
        }
    }
}

impl std::error::Error for InvalidationError {}

fn invalid(reason: impl std::fmt::Display) -> InvalidationError {
    InvalidationError::InvalidInput {
        reason: reason.to_string(),
    }
}
fn conflict(reason: impl std::fmt::Display) -> InvalidationError {
    InvalidationError::Conflict {
        reason: reason.to_string(),
    }
}
fn verify_failed(reason: impl std::fmt::Display) -> InvalidationError {
    InvalidationError::VerificationFailed {
        reason: reason.to_string(),
    }
}
fn not_found(project_id: &ProjectId, node_id: &DependencyNodeId) -> InvalidationError {
    InvalidationError::NotFound {
        project_id: project_id.clone(),
        node_id: node_id.clone(),
    }
}

fn validate_node_id_str(value: &str) -> Result<(), InvalidationError> {
    if value.trim().is_empty() {
        return Err(invalid("node_id must not be empty"));
    }
    if value != value.trim() {
        return Err(invalid(
            "node_id must not have leading or trailing whitespace",
        ));
    }
    if value
        .chars()
        .any(|c| c.is_control() || c == '\u{2028}' || c == '\u{2029}')
    {
        return Err(invalid(format!(
            "node_id contains forbidden characters: {value}"
        )));
    }
    Ok(())
}

/// One node scheduled for replacement, in rebuild order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RebuildStep {
    pub node_id: DependencyNodeId,
    pub kind: ArtifactKind,
    pub from_version: u64,
    pub to_version: u64,
    /// Hash the new version will carry. For a changed root this is the
    /// caller-supplied hash; for a downstream node it is a deterministic
    /// derivation from its rebuilt upstream hashes.
    pub new_content_hash: ContentHash,
    /// Changed root node(s) that caused this step, including the node
    /// itself when it is a root.
    pub caused_by: BTreeSet<DependencyNodeId>,
    /// New shared pin for a step that explicitly advances a pin;
    /// `None` keeps the node's existing pin.
    pub new_pinned_asset: Option<PinnedAssetRef>,
    /// Short human-readable explanation of why this node is rebuilt.
    pub reason: String,
}

impl RebuildStep {
    /// Alias for `caused_by`.
    pub fn root_causes(&self) -> &BTreeSet<DependencyNodeId> {
        &self.caused_by
    }
}

/// Explanation for a node that stayed valid only because its shared
/// pin was respected.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PinnedAssetSkip {
    pub node_id: DependencyNodeId,
    pub asset_id: String,
    /// Revision the node remains pinned to.
    pub pinned_revision: Revision,
    /// New directory revision that was *not* adopted.
    pub available_revision: Revision,
    pub pinned_content_hash: ContentHash,
    pub new_content_hash: ContentHash,
    pub reason: String,
}

/// Pure read-only result of [`InvalidationGraph::preview_invalidation`].
/// A preview mutates nothing; applying it is a separate, explicit step.
///
/// The fields are private and read-only via getters: the only way to
/// obtain a preview is [`InvalidationGraph::preview_invalidation`],
/// which also stores the exact `Vec<InputChange>` that produced it.
/// [`InvalidationGraph::apply_rebuilds`] re-runs the preview from
/// those stored changes against the current graph and requires exact
/// equality, so no caller can strip a dependent from
/// `affected_in_order`, mutate a `new_content_hash`, or forge a
/// `new_pinned_asset`, and a preview taken before a graph mutation
/// is rejected fail-closed as stale.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InvalidationPreview {
    project_id: ProjectId,
    /// The exact changes this preview was computed from, retained so
    /// `apply_rebuilds` can re-derive and verify the preview.
    changes: Vec<InputChange>,
    /// Nodes to rebuild, in exact topological order (upstream first,
    /// deterministic ties broken by `node_id`).
    affected_in_order: Vec<RebuildStep>,
    /// The same affected set as a set, for membership checks.
    affected_nodes: BTreeSet<DependencyNodeId>,
    /// Every other node in the project, explicitly listed as valid.
    unaffected_nodes: BTreeSet<DependencyNodeId>,
    /// Unaffected nodes kept valid by a respected shared pin.
    skipped_due_to_pinned_revision: Vec<PinnedAssetSkip>,
}

impl InvalidationPreview {
    pub fn project_id(&self) -> &ProjectId {
        &self.project_id
    }
    /// The exact changes this preview was computed from.
    pub fn changes(&self) -> &[InputChange] {
        &self.changes
    }
    /// Nodes to rebuild, in exact topological order.
    pub fn affected_in_order(&self) -> &[RebuildStep] {
        &self.affected_in_order
    }
    /// The affected set.
    pub fn affected_nodes(&self) -> &BTreeSet<DependencyNodeId> {
        &self.affected_nodes
    }
    /// Every other node in the project, explicitly listed as valid.
    pub fn unaffected_nodes(&self) -> &BTreeSet<DependencyNodeId> {
        &self.unaffected_nodes
    }
    /// Unaffected nodes kept valid by a respected shared pin.
    pub fn skipped_due_to_pinned_revision(&self) -> &[PinnedAssetSkip] {
        &self.skipped_due_to_pinned_revision
    }
    pub fn is_empty(&self) -> bool {
        self.affected_in_order.is_empty()
    }
    pub fn len(&self) -> usize {
        self.affected_in_order.len()
    }
    pub fn affected_ids_in_order(&self) -> Vec<DependencyNodeId> {
        self.affected_in_order
            .iter()
            .map(|step| step.node_id.clone())
            .collect()
    }
    pub fn contains(&self, node_id: &DependencyNodeId) -> bool {
        self.affected_nodes.contains(node_id)
    }
}

/// Deterministic dependency graph with full version retention.
/// Current nodes live in `current`; every version ever recorded for a
/// node (including `version 1` after rebuilds) lives in `history` and
/// is never mutated or removed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InvalidationGraph {
    current: BTreeMap<(ProjectId, DependencyNodeId), DependencyNode>,
    history: BTreeMap<(ProjectId, DependencyNodeId), BTreeMap<u64, DependencyNode>>,
}

impl InvalidationGraph {
    pub fn new() -> Self {
        Self::default()
    }

    fn key(project_id: &ProjectId, node_id: &DependencyNodeId) -> (ProjectId, DependencyNodeId) {
        (project_id.clone(), node_id.clone())
    }

    /// Nodes of one project, keyed by node id (project-isolated view).
    fn project_nodes(&self, project_id: &ProjectId) -> BTreeMap<DependencyNodeId, DependencyNode> {
        self.current
            .iter()
            .filter(|((pid, _), _)| pid == project_id)
            .map(|((_, nid), node)| (nid.clone(), node.clone()))
            .collect()
    }

    /// Whether `target` is reachable from `from` following
    /// `dependencies` edges inside one project snapshot.
    fn reaches(
        nodes: &BTreeMap<DependencyNodeId, DependencyNode>,
        from: &DependencyNodeId,
        target: &DependencyNodeId,
    ) -> bool {
        let mut seen: BTreeSet<DependencyNodeId> = BTreeSet::new();
        let mut stack = vec![from.clone()];
        while let Some(node_id) = stack.pop() {
            if &node_id == target {
                return true;
            }
            if !seen.insert(node_id.clone()) {
                continue;
            }
            if let Some(node) = nodes.get(&node_id) {
                stack.extend(node.dependencies.iter().cloned());
            }
        }
        false
    }

    fn validate_new_node(
        &self,
        project_id: &ProjectId,
        node: &DependencyNode,
        nodes: &BTreeMap<DependencyNodeId, DependencyNode>,
    ) -> Result<(), InvalidationError> {
        validate_node_id_str(node.node_id.as_str())?;
        if &node.project_id != project_id {
            return Err(InvalidationError::InvalidInput {
                reason: format!(
                    "node {} belongs to project {} not requested project {project_id}",
                    node.node_id,
                    node.project_id.as_str()
                ),
            });
        }
        if node.version == 0 {
            return Err(invalid(format!(
                "node {} version must start at 1",
                node.node_id
            )));
        }
        if node.dependencies.contains(&node.node_id) {
            return Err(InvalidationError::SelfDependency {
                node_id: node.node_id.clone(),
            });
        }
        for dependency in &node.dependencies {
            if !nodes.contains_key(dependency) && dependency != &node.node_id {
                return Err(InvalidationError::UnknownDependency {
                    node_id: node.node_id.clone(),
                    dependency: dependency.clone(),
                });
            }
        }
        if let Some(pinned) = &node.pinned_directory_asset {
            if pinned.asset_id.trim().is_empty() {
                return Err(invalid("pinned asset_id must not be empty"));
            }
            if pinned.revision.value() == 0 {
                return Err(invalid("pinned revision must be at least 1"));
            }
        }
        Ok(())
    }

    /// Insert one `version 1` node whose dependencies must already
    /// exist in the same project. Fails closed on duplicates, unknown
    /// parents, self-dependencies, cycles and cross-project nodes.
    /// Use [`InvalidationGraph::from_nodes`] for out-of-order batches.
    pub fn add_node(&mut self, node: DependencyNode) -> Result<DependencyNode, InvalidationError> {
        let project_id = node.project_id.clone();
        let node_id = node.node_id.clone();
        let mut nodes = self.project_nodes(&project_id);
        if nodes.contains_key(&node_id) {
            return Err(conflict(format!(
                "node {node_id} already exists in project {}",
                project_id.as_str()
            )));
        }
        if node.version != 1 {
            return Err(invalid(format!(
                "new node {node_id} must start at version 1, got {}",
                node.version
            )));
        }
        self.validate_new_node(&project_id, &node, &nodes)?;
        // Cycle: an existing dependency must not (transitively) depend
        // on the new node. New node cannot be an ancestor yet, but a
        // self-referential batch via from_nodes is checked there too.
        for dependency in &node.dependencies {
            if Self::reaches(&nodes, dependency, &node_id) {
                return Err(InvalidationError::Cycle {
                    node_id: node_id.clone(),
                    dependency: dependency.clone(),
                });
            }
        }
        let mut node = node;
        if node.dependency_versions.is_empty() {
            node.dependency_versions = node
                .dependencies
                .iter()
                .filter_map(|dep| nodes.get(dep).map(|d| (dep.clone(), d.version)))
                .collect();
        }
        let snapshot = node.clone();
        nodes.insert(node_id.clone(), node);
        self.current.insert(
            Self::key(&project_id, &node_id),
            nodes
                .into_values()
                .find(|n| n.node_id == node_id)
                .unwrap_or(snapshot.clone()),
        );
        self.history
            .entry(Self::key(&project_id, &node_id))
            .or_default()
            .insert(snapshot.version, snapshot.clone());
        Ok(snapshot)
    }

    /// Build a graph from a batch in any order, then validate the
    /// whole DAG: unknown parents, self-dependencies and cycles
    /// (including multi-hop) are rejected.
    pub fn from_nodes(
        nodes: impl IntoIterator<Item = DependencyNode>,
    ) -> Result<Self, InvalidationError> {
        let mut graph = Self::new();
        let batch: Vec<DependencyNode> = nodes.into_iter().collect();
        // Insert in dependency order over repeated passes; leftover
        // nodes reference unknown parents or form a cycle.
        let mut pending = batch;
        while !pending.is_empty() {
            let mut progress = false;
            let mut deferred: Vec<DependencyNode> = Vec::new();
            for node in pending {
                match graph.add_node(node.clone()) {
                    Ok(_) => progress = true,
                    Err(InvalidationError::UnknownDependency { .. }) => deferred.push(node),
                    Err(e) => return Err(e),
                }
            }
            if deferred.is_empty() {
                break;
            }
            if !progress {
                let node = &deferred[0];
                let project_nodes = graph.project_nodes(&node.project_id);
                for dependency in &node.dependencies {
                    if !project_nodes.contains_key(dependency) {
                        // Could be a cycle among pending nodes: report
                        // as cycle when every missing dep is itself
                        // pending and (transitively) reaches back.
                        let pending_ids: BTreeSet<DependencyNodeId> =
                            deferred.iter().map(|n| n.node_id.clone()).collect();
                        if pending_ids.contains(dependency) {
                            return Err(InvalidationError::Cycle {
                                node_id: node.node_id.clone(),
                                dependency: dependency.clone(),
                            });
                        }
                        return Err(InvalidationError::UnknownDependency {
                            node_id: node.node_id.clone(),
                            dependency: dependency.clone(),
                        });
                    }
                }
                return Err(InvalidationError::Cycle {
                    node_id: node.node_id.clone(),
                    dependency: node
                        .dependencies
                        .iter()
                        .next()
                        .cloned()
                        .unwrap_or_else(|| node.node_id.clone()),
                });
            }
            pending = deferred;
        }
        Ok(graph)
    }

    /// Add one dependency edge to an existing node, cycle-checked.
    ///
    /// Edge insertion is a construction-only operation: it is rejected
    /// when `node_id` already has any downstream dependents, because
    /// mutating its dependency set would leave every dependent's
    /// recorded `dependency_versions` stale. Build such a graph with
    /// [`InvalidationGraph::from_nodes`] instead.
    pub fn add_dependency(
        &mut self,
        project_id: &ProjectId,
        node_id: &DependencyNodeId,
        dependency: &DependencyNodeId,
    ) -> Result<DependencyNode, InvalidationError> {
        if node_id == dependency {
            return Err(InvalidationError::SelfDependency {
                node_id: node_id.clone(),
            });
        }
        let nodes = self.project_nodes(project_id);
        if !nodes.contains_key(node_id) {
            return Err(not_found(project_id, node_id));
        }
        if !nodes.contains_key(dependency) {
            return Err(InvalidationError::UnknownDependency {
                node_id: node_id.clone(),
                dependency: dependency.clone(),
            });
        }
        if Self::reaches(&nodes, dependency, node_id) {
            return Err(InvalidationError::Cycle {
                node_id: node_id.clone(),
                dependency: dependency.clone(),
            });
        }
        let key = Self::key(project_id, node_id);
        let mut updated = self
            .current
            .get(&key)
            .cloned()
            .ok_or_else(|| not_found(project_id, node_id))?;
        if updated.dependencies.contains(dependency) {
            return Ok(updated);
        }
        // Construction-only: never mutate the dependencies of a node
        // that already has downstream dependents, or those dependents
        // keep stale `dependency_versions`.
        let dependents: Vec<DependencyNodeId> = nodes
            .values()
            .filter(|node| node.dependencies.contains(node_id))
            .map(|node| node.node_id.clone())
            .collect();
        if !dependents.is_empty() {
            return Err(conflict(format!(
                "cannot add dependency {dependency} to node {node_id}: it already has downstream dependents {} and mutating its dependencies would leave their dependency_versions stale; declare the edge at construction instead",
                dependents
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(", ")
            )));
        }
        if !updated.dependencies.insert(dependency.clone()) {
            return Ok(updated);
        }
        updated.version += 1;
        let dep_version = nodes.get(dependency).map_or(1, |d| d.version);
        updated
            .dependency_versions
            .insert(dependency.clone(), dep_version);
        let snapshot = updated.clone();
        self.current.insert(key.clone(), updated);
        self.history
            .entry(key)
            .or_default()
            .insert(snapshot.version, snapshot.clone());
        Ok(snapshot)
    }

    /// Current node in one project only. Another project's node yields
    /// [`InvalidationError::NotFound`], never a leak.
    pub fn get_node(
        &self,
        project_id: &ProjectId,
        node_id: &DependencyNodeId,
    ) -> Result<DependencyNode, InvalidationError> {
        self.current
            .get(&Self::key(project_id, node_id))
            .cloned()
            .ok_or_else(|| not_found(project_id, node_id))
    }

    /// Alias for [`InvalidationGraph::get_node`].
    pub fn current_node(
        &self,
        project_id: &ProjectId,
        node_id: &DependencyNodeId,
    ) -> Result<DependencyNode, InvalidationError> {
        self.get_node(project_id, node_id)
    }

    pub fn contains_node(&self, project_id: &ProjectId, node_id: &DependencyNodeId) -> bool {
        self.current.contains_key(&Self::key(project_id, node_id))
    }

    /// All node ids in one project, sorted.
    pub fn node_ids(&self, project_id: &ProjectId) -> BTreeSet<DependencyNodeId> {
        self.current
            .keys()
            .filter(|(pid, _)| pid == project_id)
            .map(|(_, nid)| nid.clone())
            .collect()
    }

    /// All current nodes in one project, sorted by node id.
    pub fn list_nodes(&self, project_id: &ProjectId) -> Vec<DependencyNode> {
        self.project_nodes(project_id).into_values().collect()
    }

    /// One retained immutable version of a node.
    pub fn get_version(
        &self,
        project_id: &ProjectId,
        node_id: &DependencyNodeId,
        version: u64,
    ) -> Result<DependencyNode, InvalidationError> {
        if !self.contains_node(project_id, node_id) {
            return Err(not_found(project_id, node_id));
        }
        self.history
            .get(&Self::key(project_id, node_id))
            .and_then(|versions| versions.get(&version))
            .cloned()
            .ok_or_else(|| InvalidationError::VersionNotFound {
                project_id: project_id.clone(),
                node_id: node_id.clone(),
                version,
            })
    }

    /// Every retained version of one node, ascending by version.
    pub fn list_versions(
        &self,
        project_id: &ProjectId,
        node_id: &DependencyNodeId,
    ) -> Result<Vec<DependencyNode>, InvalidationError> {
        if !self.contains_node(project_id, node_id) {
            return Err(not_found(project_id, node_id));
        }
        Ok(self
            .history
            .get(&Self::key(project_id, node_id))
            .map(|versions| versions.values().cloned().collect())
            .unwrap_or_default())
    }

    pub fn current_version(
        &self,
        project_id: &ProjectId,
        node_id: &DependencyNodeId,
    ) -> Result<u64, InvalidationError> {
        Ok(self.get_node(project_id, node_id)?.version)
    }

    /// Pure read-only dry run. Computes the exact affected set in
    /// topological rebuild order, the unaffected set, and pinned-revision
    /// skips, without mutating any node, history or schedule state.
    pub fn preview_invalidation(
        &self,
        project_id: &ProjectId,
        changes: &[InputChange],
    ) -> Result<InvalidationPreview, InvalidationError> {
        let nodes = self.project_nodes(project_id);
        #[derive(Clone)]
        struct Root {
            new_hash: ContentHash,
            new_pin: Option<PinnedAssetRef>,
            reason: String,
        }
        let mut roots: BTreeMap<DependencyNodeId, Root> = BTreeMap::new();
        let mut skips: Vec<PinnedAssetSkip> = Vec::new();

        for change in changes {
            match change {
                InputChange::LocalInputUpdated {
                    node_id,
                    new_content_hash,
                } => {
                    let node = nodes
                        .get(node_id)
                        .ok_or_else(|| not_found(project_id, node_id))?;
                    // A shared-pinned node must never change its hash
                    // through a local update: that would desync its
                    // content from the exact pinned directory revision.
                    // Shared pins move only via SharedAssetUpdated /
                    // PinAdvanced.
                    if node.pinned_directory_asset.is_some()
                        || node.kind == ArtifactKind::SharedAsset
                    {
                        return Err(invalid(format!(
                            "node {node_id} is a shared-pinned node (kind {}) and must not be updated via LocalInputUpdated; use SharedAssetUpdated or PinAdvanced to advance its shared pin",
                            node.kind
                        )));
                    }
                    if node.content_hash != *new_content_hash {
                        roots.insert(
                            node_id.clone(),
                            Root {
                                new_hash: new_content_hash.clone(),
                                new_pin: None,
                                reason: format!("local input {node_id} content changed"),
                            },
                        );
                    }
                }
                InputChange::SharedAssetUpdated {
                    asset_id,
                    new_revision,
                    new_content_hash,
                    unpin_policy,
                } => {
                    if asset_id.trim().is_empty() {
                        return Err(invalid("shared asset_id must not be empty"));
                    }
                    if new_revision.value() == 0 {
                        return Err(invalid("new_revision must be at least 1"));
                    }
                    for node in nodes.values() {
                        let Some(pinned) = &node.pinned_directory_asset else {
                            continue;
                        };
                        if &pinned.asset_id != asset_id {
                            continue;
                        }
                        // An immutable revision can never carry two
                        // different content hashes, under any policy:
                        // reject before RespectPinned / AdvanceAllPins
                        // branching.
                        if pinned.revision == *new_revision
                            && &pinned.content_hash != new_content_hash
                        {
                            return Err(conflict(format!(
                                "shared asset {asset_id} revision {} already pinned with a different content hash (pinned {}, supplied {}): an immutable revision cannot have conflicting content",
                                new_revision.value(),
                                pinned.content_hash.as_str(),
                                new_content_hash.as_str()
                            )));
                        }
                        if unpin_policy.respects_pins() {
                            if pinned.revision == *new_revision {
                                continue;
                            }
                            skips.push(PinnedAssetSkip {
                                node_id: node.node_id.clone(),
                                asset_id: asset_id.clone(),
                                pinned_revision: pinned.revision,
                                available_revision: *new_revision,
                                pinned_content_hash: pinned.content_hash.clone(),
                                new_content_hash: new_content_hash.clone(),
                                reason: format!(
                                    "node {} remains pinned to {asset_id}@{}; directory revision {} is not adopted",
                                    node.node_id,
                                    pinned.revision.value(),
                                    new_revision.value()
                                ),
                            });
                        } else if pinned.revision != *new_revision
                            || &pinned.content_hash != new_content_hash
                        {
                            if pinned.revision > *new_revision {
                                return Err(invalid(format!(
                                    "shared asset {asset_id} pinned at revision {} cannot move backwards to {}",
                                    pinned.revision.value(),
                                    new_revision.value()
                                )));
                            }
                            roots.insert(
                                node.node_id.clone(),
                                Root {
                                    new_hash: new_content_hash.clone(),
                                    new_pin: Some(PinnedAssetRef {
                                        asset_id: asset_id.clone(),
                                        revision: *new_revision,
                                        content_hash: new_content_hash.clone(),
                                    }),
                                    reason: format!(
                                        "shared asset {asset_id} pin advanced to revision {}",
                                        new_revision.value()
                                    ),
                                },
                            );
                        }
                    }
                }
                InputChange::PinAdvanced {
                    node_id,
                    asset_id,
                    from_revision,
                    to_revision,
                    new_content_hash,
                } => {
                    let node = nodes
                        .get(node_id)
                        .ok_or_else(|| not_found(project_id, node_id))?;
                    let pinned = node.pinned_directory_asset.as_ref().ok_or_else(|| {
                        invalid(format!(
                            "node {node_id} has no shared directory pin to advance"
                        ))
                    })?;
                    if &pinned.asset_id != asset_id {
                        return Err(invalid(format!(
                            "node {node_id} is pinned to {} not {asset_id}",
                            pinned.asset_id
                        )));
                    }
                    if pinned.revision != *from_revision {
                        return Err(conflict(format!(
                            "node {node_id} is pinned to {asset_id}@{} not from_revision {}",
                            pinned.revision.value(),
                            from_revision.value()
                        )));
                    }
                    if to_revision.value() < from_revision.value() {
                        return Err(invalid(format!(
                            "pin for {node_id} cannot move backwards from {} to {}",
                            from_revision.value(),
                            to_revision.value()
                        )));
                    }
                    if to_revision == from_revision {
                        if &pinned.content_hash != new_content_hash {
                            return Err(invalid(format!(
                                "same-revision pin advance for {node_id} with a different content hash is not allowed"
                            )));
                        }
                        continue;
                    }
                    roots.insert(
                        node_id.clone(),
                        Root {
                            new_hash: new_content_hash.clone(),
                            new_pin: Some(PinnedAssetRef {
                                asset_id: asset_id.clone(),
                                revision: *to_revision,
                                content_hash: new_content_hash.clone(),
                            }),
                            reason: format!(
                                "pin for {node_id} explicitly advanced {asset_id}@{} -> @{}",
                                from_revision.value(),
                                to_revision.value()
                            ),
                        },
                    );
                }
            }
        }

        // Reverse edges: dependency -> dependents.
        let mut dependents: BTreeMap<DependencyNodeId, BTreeSet<DependencyNodeId>> =
            BTreeMap::new();
        for node in nodes.values() {
            for dependency in &node.dependencies {
                dependents
                    .entry(dependency.clone())
                    .or_default()
                    .insert(node.node_id.clone());
            }
        }
        let reachable_from = |root: &DependencyNodeId| -> BTreeSet<DependencyNodeId> {
            let mut seen: BTreeSet<DependencyNodeId> = BTreeSet::new();
            let mut stack = vec![root.clone()];
            while let Some(id) = stack.pop() {
                if !seen.insert(id.clone()) {
                    continue;
                }
                if let Some(deps) = dependents.get(&id) {
                    stack.extend(deps.iter().cloned());
                }
            }
            seen
        };

        let mut affected: BTreeSet<DependencyNodeId> = BTreeSet::new();
        let mut caused_by: BTreeMap<DependencyNodeId, BTreeSet<DependencyNodeId>> = BTreeMap::new();
        for root in roots.keys() {
            for reached in reachable_from(root) {
                affected.insert(reached.clone());
                caused_by.entry(reached).or_default().insert(root.clone());
            }
        }

        // Topological order over the affected subgraph, smallest
        // node_id first among ready nodes (Kahn with a sorted ready set).
        let mut indegree: BTreeMap<DependencyNodeId, usize> = BTreeMap::new();
        for id in &affected {
            let count = nodes[id]
                .dependencies
                .iter()
                .filter(|dep| affected.contains(*dep))
                .count();
            indegree.insert(id.clone(), count);
        }
        let mut ready: BTreeSet<DependencyNodeId> = indegree
            .iter()
            .filter(|(_, degree)| **degree == 0)
            .map(|(id, _)| id.clone())
            .collect();
        let mut ordered: Vec<DependencyNodeId> = Vec::new();
        while let Some(id) = ready.iter().next().cloned() {
            ready.remove(&id);
            ordered.push(id.clone());
            if let Some(deps) = dependents.get(&id) {
                for dependent in deps {
                    if let Some(degree) = indegree.get_mut(dependent) {
                        *degree -= 1;
                        if *degree == 0 {
                            ready.insert(dependent.clone());
                        }
                    }
                }
            }
        }
        if ordered.len() != affected.len() {
            return Err(InvalidationError::Cycle {
                node_id: affected
                    .difference(&ordered.iter().cloned().collect())
                    .next()
                    .cloned()
                    .unwrap_or_default(),
                dependency: DependencyNodeId::new(""),
            });
        }

        let mut steps: Vec<RebuildStep> = Vec::new();
        let mut effective_hash: BTreeMap<DependencyNodeId, ContentHash> = BTreeMap::new();
        for id in &ordered {
            let node = &nodes[id];
            let new_hash = if let Some(root) = roots.get(id) {
                root.new_hash.clone()
            } else {
                let mut material = format!("{}:v{}:", id, node.version + 1);
                for dependency in &node.dependencies {
                    let dep_hash = effective_hash
                        .get(dependency)
                        .cloned()
                        .unwrap_or_else(|| nodes[dependency].content_hash.clone());
                    material.push_str(dependency.as_str());
                    material.push(':');
                    material.push_str(dep_hash.as_str());
                    material.push(';');
                }
                let mut derived = ContentHash::new(sha256_hex(material.as_bytes()))
                    .map_err(|e| invalid(format!("derived hash for {id}: {e}")))?;
                if derived == node.content_hash {
                    material.push_str(":rebuild");
                    derived = ContentHash::new(sha256_hex(material.as_bytes()))
                        .map_err(|e| invalid(format!("derived hash for {id}: {e}")))?;
                }
                derived
            };
            effective_hash.insert(id.clone(), new_hash.clone());
            let reason = roots.get(id).map_or_else(
                || {
                    format!(
                        "upstream dependency rebuilt: {}",
                        caused_by
                            .get(id)
                            .map(|roots| roots
                                .iter()
                                .map(ToString::to_string)
                                .collect::<Vec<_>>()
                                .join(", "))
                            .unwrap_or_default()
                    )
                },
                |root| root.reason.clone(),
            );
            steps.push(RebuildStep {
                node_id: id.clone(),
                kind: node.kind,
                from_version: node.version,
                to_version: node.version + 1,
                new_content_hash: new_hash,
                caused_by: caused_by.get(id).cloned().unwrap_or_default(),
                new_pinned_asset: roots.get(id).and_then(|root| root.new_pin.clone()),
                reason,
            });
        }

        let unaffected: BTreeSet<DependencyNodeId> = nodes
            .keys()
            .filter(|id| !affected.contains(*id))
            .cloned()
            .collect();
        skips.retain(|skip| unaffected.contains(&skip.node_id));
        skips.dedup_by(|a, b| a.node_id == b.node_id && a.asset_id == b.asset_id);
        skips.sort_by(|a, b| (&a.node_id, &a.asset_id).cmp(&(&b.node_id, &b.asset_id)));

        Ok(InvalidationPreview {
            project_id: project_id.clone(),
            changes: changes.to_vec(),
            affected_in_order: steps,
            affected_nodes: affected,
            unaffected_nodes: unaffected,
            skipped_due_to_pinned_revision: skips,
        })
    }

    /// Apply an approved preview: append a new monotonic version for
    /// each step, in preview order, retaining every previous version.
    /// The whole step list is validated before anything mutates, so a
    /// stale or out-of-order preview writes nothing.
    pub fn apply_rebuilds(
        &mut self,
        preview: &InvalidationPreview,
    ) -> Result<Vec<DependencyNode>, InvalidationError> {
        // Integrity gate: re-derive the preview from the exact changes
        // stored inside it, against the current graph, and require
        // exact equality (affected order, sets, skips, and every
        // step's new hash / new pin). A forged, tampered or stale
        // preview (graph mutated since previewing) fails closed
        // before anything is written.
        let recomputed = self.preview_invalidation(&preview.project_id, &preview.changes)?;
        if recomputed != *preview {
            return Err(InvalidationError::StalePreview {
                reason: "preview does not match the preview recomputed from its stored changes against the current graph; re-preview before applying".to_string(),
            });
        }
        let project_id = &preview.project_id;
        let nodes = self.project_nodes(project_id);
        let mut rebuilt: BTreeSet<DependencyNodeId> = BTreeSet::new();
        for step in &preview.affected_in_order {
            let node = nodes
                .get(&step.node_id)
                .ok_or_else(|| not_found(project_id, &step.node_id))?;
            if node.version != step.from_version || step.to_version != step.from_version + 1 {
                return Err(InvalidationError::StalePreview {
                    reason: format!(
                        "node {} is at version {} but preview expects {} -> {}",
                        step.node_id, node.version, step.from_version, step.to_version
                    ),
                });
            }
            for dependency in &node.dependencies {
                if preview.affected_nodes.contains(dependency) && !rebuilt.contains(dependency) {
                    return Err(InvalidationError::DependencyNotRebuilt {
                        node_id: step.node_id.clone(),
                        dependency: dependency.clone(),
                    });
                }
                if !nodes.contains_key(dependency) {
                    return Err(InvalidationError::UnknownDependency {
                        node_id: step.node_id.clone(),
                        dependency: dependency.clone(),
                    });
                }
            }
            rebuilt.insert(step.node_id.clone());
        }
        if rebuilt != preview.affected_nodes {
            return Err(InvalidationError::StalePreview {
                reason: "preview affected set and step list disagree".to_string(),
            });
        }

        let mut applied: Vec<DependencyNode> = Vec::new();
        let mut working: BTreeMap<DependencyNodeId, DependencyNode> = nodes;
        for step in &preview.affected_in_order {
            let mut updated = working[&step.node_id].clone();
            updated.version = step.to_version;
            updated.content_hash = step.new_content_hash.clone();
            if let Some(artifact_ref) = &mut updated.artifact_ref {
                artifact_ref.hash = step.new_content_hash.clone();
            }
            if let Some(new_pin) = &step.new_pinned_asset {
                updated.pinned_directory_asset = Some(new_pin.clone());
            }
            updated.dependency_versions = updated
                .dependencies
                .iter()
                .map(|dep| (dep.clone(), working[dep].version))
                .collect();
            // Dependencies rebuilt earlier in this loop already carry
            // their new versions in `working`.
            let snapshot = updated.clone();
            let key = Self::key(project_id, &step.node_id);
            self.history
                .entry(key.clone())
                .or_default()
                .insert(snapshot.version, snapshot.clone());
            self.current.insert(key, snapshot.clone());
            working.insert(step.node_id.clone(), snapshot.clone());
            applied.push(snapshot);
        }
        Ok(applied)
    }

    /// Alias for [`InvalidationGraph::apply_rebuilds`].
    pub fn apply_preview(
        &mut self,
        preview: &InvalidationPreview,
    ) -> Result<Vec<DependencyNode>, InvalidationError> {
        self.apply_rebuilds(preview)
    }

    /// Preview then immediately apply: schedule and record the rebuild
    /// for exactly the affected nodes, retaining previous versions.
    pub fn schedule_and_record_rebuild(
        &mut self,
        project_id: &ProjectId,
        changes: &[InputChange],
    ) -> Result<(InvalidationPreview, Vec<DependencyNode>), InvalidationError> {
        let preview = self.preview_invalidation(project_id, changes)?;
        let applied = self.apply_rebuilds(&preview)?;
        Ok((preview, applied))
    }

    /// Insert the shared and local-override input nodes of one pinned
    /// run manifest (node id = asset id / local id, exact pins kept).
    pub fn add_manifest_inputs(
        &mut self,
        manifest: &RunManifest,
    ) -> Result<Vec<DependencyNode>, InvalidationError> {
        let mut inserted = Vec::new();
        for entry in &manifest.shared_entries {
            let node = DependencyNode::new(
                entry.asset_id.clone(),
                manifest.project_id.clone(),
                ArtifactKind::SharedAsset,
                entry.content_hash.clone(),
            )
            .with_pinned_asset(PinnedAssetRef::from(entry.clone()));
            inserted.push(self.add_node(node)?);
        }
        for entry in &manifest.local_overrides {
            let node = DependencyNode::new(
                entry.local_id.clone(),
                manifest.project_id.clone(),
                ArtifactKind::LocalInput,
                entry.content_hash.clone(),
            );
            inserted.push(self.add_node(node)?);
        }
        Ok(inserted)
    }

    /// Build a graph from a real [`RunManifest`] (shared pins + local
    /// overrides become input nodes) plus caller-supplied downstream
    /// nodes (shots, narration, mixes, composites) for that project.
    pub fn build_from_run_manifest(
        manifest: &RunManifest,
        extra_nodes: Vec<DependencyNode>,
    ) -> Result<Self, InvalidationError> {
        for node in &extra_nodes {
            if node.project_id != manifest.project_id {
                return Err(InvalidationError::InvalidInput {
                    reason: format!(
                        "extra node {} belongs to project {} not manifest project {}",
                        node.node_id,
                        node.project_id.as_str(),
                        manifest.project_id.as_str()
                    ),
                });
            }
        }
        let mut all: Vec<DependencyNode> = Vec::new();
        for entry in &manifest.shared_entries {
            all.push(
                DependencyNode::new(
                    entry.asset_id.clone(),
                    manifest.project_id.clone(),
                    ArtifactKind::SharedAsset,
                    entry.content_hash.clone(),
                )
                .with_pinned_asset(PinnedAssetRef::from(entry.clone())),
            );
        }
        for entry in &manifest.local_overrides {
            all.push(DependencyNode::new(
                entry.local_id.clone(),
                manifest.project_id.clone(),
                ArtifactKind::LocalInput,
                entry.content_hash.clone(),
            ));
        }
        all.extend(extra_nodes);
        Self::from_nodes(all)
    }

    /// Alias for [`InvalidationGraph::build_from_run_manifest`].
    pub fn from_run_manifest(
        manifest: &RunManifest,
        extra_nodes: Vec<DependencyNode>,
    ) -> Result<Self, InvalidationError> {
        Self::build_from_run_manifest(manifest, extra_nodes)
    }

    /// Verify every pinned node in this project still matches the exact
    /// pinned entry on the manifest.
    pub fn verify_against_manifest(&self, manifest: &RunManifest) -> Result<(), InvalidationError> {
        for entry in &manifest.shared_entries {
            let node_id = DependencyNodeId::new(entry.asset_id.clone());
            let node = self.get_node(&manifest.project_id, &node_id).map_err(|_| {
                verify_failed(format!(
                    "manifest asset {}@{} has no graph node in project {}",
                    entry.asset_id,
                    entry.revision.value(),
                    manifest.project_id.as_str()
                ))
            })?;
            match &node.pinned_directory_asset {
                Some(pinned)
                    if pinned.asset_id == entry.asset_id
                        && pinned.revision == entry.revision
                        && pinned.content_hash == entry.content_hash => {}
                other => {
                    return Err(verify_failed(format!(
                        "node {} pin {other:?} does not match manifest entry {}@{}",
                        entry.asset_id,
                        entry.asset_id,
                        entry.revision.value()
                    )));
                }
            }
        }
        for entry in &manifest.local_overrides {
            let node = self.get_node(
                &manifest.project_id,
                &DependencyNodeId::new(entry.local_id.clone()),
            )?;
            if node.content_hash != entry.content_hash {
                return Err(verify_failed(format!(
                    "local override {} hash mismatch against manifest",
                    entry.local_id
                )));
            }
        }
        Ok(())
    }

    /// Verify every pinned node in this project resolves to the exact
    /// revision in the real [`ProjectDirectoryStore`].
    pub fn verify_against_directory(
        &self,
        directory: &ProjectDirectoryStore,
        project_id: &ProjectId,
    ) -> Result<(), InvalidationError> {
        for node in self.list_nodes(project_id) {
            if let Some(pinned) = &node.pinned_directory_asset {
                let entry = directory
                    .get_revision(project_id, &pinned.asset_id, pinned.revision)
                    .map_err(|e| {
                        verify_failed(format!(
                            "pinned asset {}@{} for node {}: {e}",
                            pinned.asset_id,
                            pinned.revision.value(),
                            node.node_id
                        ))
                    })?;
                if entry.content_hash != pinned.content_hash {
                    return Err(verify_failed(format!(
                        "pinned asset {}@{} hash mismatch for node {}",
                        pinned.asset_id,
                        pinned.revision.value(),
                        node.node_id
                    )));
                }
            }
        }
        Ok(())
    }
}

/// Free-function form of [`InvalidationGraph::preview_invalidation`].
pub fn preview_invalidation(
    graph: &InvalidationGraph,
    project_id: &ProjectId,
    changes: &[InputChange],
) -> Result<InvalidationPreview, InvalidationError> {
    graph.preview_invalidation(project_id, changes)
}

/// Convenience constructor: a shared-asset graph node pinned exactly
/// like one [`PinnedSharedEntry`] of a run manifest.
pub fn pinned_shared_node(entry: &PinnedSharedEntry, project_id: ProjectId) -> DependencyNode {
    DependencyNode::new(
        entry.asset_id.clone(),
        project_id,
        ArtifactKind::SharedAsset,
        entry.content_hash.clone(),
    )
    .with_pinned_asset(PinnedAssetRef::from(entry.clone()))
}

/// Convenience constructor: a local-input graph node for one manifest
/// local override.
pub fn local_override_node(entry: &LocalOverride, project_id: ProjectId) -> DependencyNode {
    DependencyNode::new(
        entry.local_id.clone(),
        project_id,
        ArtifactKind::LocalInput,
        entry.content_hash.clone(),
    )
}
