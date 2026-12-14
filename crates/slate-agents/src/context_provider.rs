//! SLA-69: scoped, budgeted context for each production role.
//!
//! [`RoleContextProvider`] selects pinned project facts for one role
//! from a [`ContextCatalog`], enforces project isolation and role
//! scoping (unrelated assets never leak in), and enforces a configured
//! token budget without ever silently truncating required facts:
//! missing required facts or required-fact overflow produce a
//! [`ContextBuildOutcome::NeedsSmallerWorkRequest`] directive instead
//! of a partial prompt. Optional facts that do not fit are dropped
//! explicitly and recorded in `dropped_optional_ids`.

use slate_domain::{ArtifactRef, PinnedSkillRef, ProjectId, ShortId};
use slate_ports::ScopedContext;
use std::collections::HashSet;

/// Default context budget when a caller does not configure one.
pub const DEFAULT_MAX_CONTEXT_TOKENS: u64 = 8_000;

/// One production role that can receive scoped context.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ProductionRoleKind {
    CreativeDirector,
    WritersRoom,
    PitchCritic,
    CastDesigner,
    EnvironmentDesigner,
    PropDirector,
    ChunkScriptwriter,
    ShotPlanner,
}

impl ProductionRoleKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::CreativeDirector => "creative-director",
            Self::WritersRoom => "writers-room",
            Self::PitchCritic => "pitch-critic",
            Self::CastDesigner => "cast-designer",
            Self::EnvironmentDesigner => "environment-designer",
            Self::PropDirector => "prop-director",
            Self::ChunkScriptwriter => "chunk-scriptwriter",
            Self::ShotPlanner => "shot-planner",
        }
    }
}

/// The kind of one catalog fact. Role selection is by kind, so an
/// unrelated mesh, shader, or lighting-rig blob can never be selected
/// for a text role merely because it shares the project.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum FactKind {
    PinnedProjectFact,
    ApprovedGlobalStoryBeat,
    SpeakerIdentity,
    VoiceBoundary,
    CastCanon,
    PropCanon,
    EnvironmentCanon,
    LightingAnchor,
    SpatialAnchor,
    ArtDirection,
    AssignedBeat,
    EntryState,
    ExitState,
    PriorSummary,
    AssetReference,
    DialogueScript,
    ExtendedNote,
    BackgroundExample,
    MeshAsset,
    LightingRigAsset,
    ShaderAsset,
}

impl FactKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PinnedProjectFact => "pinned-project-fact",
            Self::ApprovedGlobalStoryBeat => "approved-global-story-beat",
            Self::SpeakerIdentity => "speaker-identity",
            Self::VoiceBoundary => "voice-boundary",
            Self::CastCanon => "cast-canon",
            Self::PropCanon => "prop-canon",
            Self::EnvironmentCanon => "environment-canon",
            Self::LightingAnchor => "lighting-anchor",
            Self::SpatialAnchor => "spatial-anchor",
            Self::ArtDirection => "art-direction",
            Self::AssignedBeat => "assigned-beat",
            Self::EntryState => "entry-state",
            Self::ExitState => "exit-state",
            Self::PriorSummary => "prior-summary",
            Self::AssetReference => "asset-reference",
            Self::DialogueScript => "dialogue-script",
            Self::ExtendedNote => "extended-note",
            Self::BackgroundExample => "background-example",
            Self::MeshAsset => "mesh-asset",
            Self::LightingRigAsset => "lighting-rig-asset",
            Self::ShaderAsset => "shader-asset",
        }
    }
}

/// Fact kinds each role may receive. Blob kinds (mesh, shader,
/// lighting rig) appear in no role's list: text roles get anchors
/// and canon facts, never unrelated asset blobs.
pub fn allowed_kinds(role: ProductionRoleKind) -> &'static [FactKind] {
    use FactKind::*;
    match role {
        ProductionRoleKind::CreativeDirector => &[
            PinnedProjectFact,
            ApprovedGlobalStoryBeat,
            AssetReference,
            ExtendedNote,
        ],
        ProductionRoleKind::WritersRoom => &[
            PinnedProjectFact,
            ApprovedGlobalStoryBeat,
            SpeakerIdentity,
            VoiceBoundary,
            ExtendedNote,
            BackgroundExample,
        ],
        ProductionRoleKind::PitchCritic => &[
            PinnedProjectFact,
            ApprovedGlobalStoryBeat,
            ExtendedNote,
            BackgroundExample,
        ],
        ProductionRoleKind::CastDesigner => &[
            PinnedProjectFact,
            ApprovedGlobalStoryBeat,
            SpeakerIdentity,
            VoiceBoundary,
            CastCanon,
        ],
        ProductionRoleKind::EnvironmentDesigner => &[
            PinnedProjectFact,
            ApprovedGlobalStoryBeat,
            EnvironmentCanon,
            LightingAnchor,
            SpatialAnchor,
            ArtDirection,
        ],
        ProductionRoleKind::PropDirector => &[
            PinnedProjectFact,
            ApprovedGlobalStoryBeat,
            PropCanon,
            EnvironmentCanon,
            SpatialAnchor,
        ],
        ProductionRoleKind::ChunkScriptwriter => &[
            PinnedProjectFact,
            ApprovedGlobalStoryBeat,
            SpeakerIdentity,
            VoiceBoundary,
            AssignedBeat,
            EntryState,
            ExitState,
            PriorSummary,
        ],
        ProductionRoleKind::ShotPlanner => &[
            PinnedProjectFact,
            ApprovedGlobalStoryBeat,
            SpeakerIdentity,
            CastCanon,
            PropCanon,
            EnvironmentCanon,
            LightingAnchor,
            SpatialAnchor,
            AssignedBeat,
            EntryState,
            ExitState,
            PriorSummary,
            AssetReference,
        ],
    }
}

/// Whether a selected fact is required for the work request or
/// optional background that may be dropped explicitly under budget.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ContextRequirement {
    Required,
    Optional,
}

/// One pinned fact in a [`ContextCatalog`]. `subject_id` binds the
/// fact to a speaker, beat, or other subject; `chunk_id` binds it to
/// one chunk so facts for other chunks stay out of a chunk-scoped
/// request; `artifact_ref` optionally pins the underlying blob.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContextFact {
    pub id: String,
    pub project_id: ProjectId,
    pub kind: FactKind,
    pub text: String,
    pub subject_id: Option<String>,
    pub chunk_id: Option<String>,
    /// Retention priority for optional facts: higher is kept first
    /// when the budget is tight. Required facts ignore priority.
    pub priority: u32,
    pub artifact_ref: Option<ArtifactRef>,
}

impl ContextFact {
    pub fn new(
        id: impl Into<String>,
        project_id: ProjectId,
        kind: FactKind,
        text: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            project_id,
            kind,
            text: text.into(),
            subject_id: None,
            chunk_id: None,
            priority: 0,
            artifact_ref: None,
        }
    }

    pub fn with_subject(mut self, subject_id: impl Into<String>) -> Self {
        self.subject_id = Some(subject_id.into());
        self
    }

    pub fn with_chunk(mut self, chunk_id: impl Into<String>) -> Self {
        self.chunk_id = Some(chunk_id.into());
        self
    }

    pub fn with_priority(mut self, priority: u32) -> Self {
        self.priority = priority;
        self
    }

    pub fn with_artifact(mut self, artifact_ref: ArtifactRef) -> Self {
        self.artifact_ref = Some(artifact_ref);
        self
    }
}

/// Why a catalog could not be built.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ContextCatalogError {
    EmptyFactId,
    EmptyFactText { fact_id: String },
    DuplicateFactId { fact_id: String },
}

impl std::fmt::Display for ContextCatalogError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EmptyFactId => write!(f, "context fact id must not be empty"),
            Self::EmptyFactText { fact_id } => {
                write!(f, "context fact {fact_id} must not have empty text")
            }
            Self::DuplicateFactId { fact_id } => {
                write!(f, "duplicate context fact id: {fact_id}")
            }
        }
    }
}
impl std::error::Error for ContextCatalogError {}

/// Immutable set of candidate facts for every project and role. The
/// provider filters it per request; holding unrelated facts here is
/// normal, selecting them is not.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ContextCatalog {
    facts: Vec<ContextFact>,
}

impl ContextCatalog {
    pub fn new(facts: Vec<ContextFact>) -> Result<Self, ContextCatalogError> {
        let mut seen: HashSet<String> = HashSet::new();
        for fact in &facts {
            if fact.id.trim().is_empty() {
                return Err(ContextCatalogError::EmptyFactId);
            }
            if fact.text.trim().is_empty() {
                return Err(ContextCatalogError::EmptyFactText {
                    fact_id: fact.id.clone(),
                });
            }
            if !seen.insert(fact.id.clone()) {
                return Err(ContextCatalogError::DuplicateFactId {
                    fact_id: fact.id.clone(),
                });
            }
        }
        Ok(Self { facts })
    }

    pub fn facts(&self) -> &[ContextFact] {
        &self.facts
    }

    pub fn get(&self, id: &str) -> Option<&ContextFact> {
        self.facts.iter().find(|f| f.id == id)
    }
}

/// Configured context budget: maximum estimated tokens the selected
/// bundle may contain. Required facts are never trimmed to fit it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ContextBudget {
    pub max_tokens: u64,
}

impl ContextBudget {
    pub fn new(max_tokens: u64) -> Self {
        Self { max_tokens }
    }
}

impl Default for ContextBudget {
    fn default() -> Self {
        Self {
            max_tokens: DEFAULT_MAX_CONTEXT_TOKENS,
        }
    }
}

/// One scoped-context build request for one role and project.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContextRequest {
    pub project_id: ProjectId,
    pub role: ProductionRoleKind,
    pub budget: ContextBudget,
    /// Chunk this request is scoped to, if any. Facts pinned to a
    /// different chunk are excluded.
    pub assigned_chunk_id: Option<String>,
    /// Fact ids that must be present and are classified required.
    pub required_ids: Vec<String>,
    /// Assigned beat fact ids; required and counted for the
    /// overflow reduction suggestion.
    pub assigned_beat_ids: Vec<String>,
    /// Speaker ids whose `SpeakerIdentity` fact (matched by
    /// `subject_id`) is required.
    pub speaker_ids: Vec<String>,
    /// Boundary fact ids (`entry_state`, `exit_state`,
    /// `prior_summary`); required when listed.
    pub boundary_fact_ids: Vec<String>,
}

impl ContextRequest {
    pub fn new(project_id: ProjectId, role: ProductionRoleKind, budget: ContextBudget) -> Self {
        Self {
            project_id,
            role,
            budget,
            assigned_chunk_id: None,
            required_ids: Vec::new(),
            assigned_beat_ids: Vec::new(),
            speaker_ids: Vec::new(),
            boundary_fact_ids: Vec::new(),
        }
    }

    pub fn with_chunk(mut self, chunk_id: impl Into<String>) -> Self {
        self.assigned_chunk_id = Some(chunk_id.into());
        self
    }

    pub fn with_required_ids(mut self, ids: Vec<String>) -> Self {
        self.required_ids = ids;
        self
    }

    pub fn with_assigned_beats(mut self, ids: Vec<String>) -> Self {
        self.assigned_beat_ids = ids;
        self
    }

    pub fn with_speakers(mut self, ids: Vec<String>) -> Self {
        self.speaker_ids = ids;
        self
    }

    pub fn with_boundary(mut self, ids: Vec<String>) -> Self {
        self.boundary_fact_ids = ids;
        self
    }
}

/// Why a work request must be made smaller instead of dispatching.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ContextReductionReason {
    MissingRequiredFacts {
        missing_ids: Vec<String>,
    },
    BudgetOverflow {
        required_tokens: u64,
        max_tokens: u64,
        suggested_max_beats: u32,
    },
}

/// Concrete, deterministic instruction to shrink the work request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContextReductionDirective {
    pub project_id: ProjectId,
    pub role: ProductionRoleKind,
    pub reason: ContextReductionReason,
    pub suggested_action: String,
}

/// Outcome of a context build: a verified bundle, or a directive to
/// supply the missing facts or split the work smaller. There is no
/// truncated-bundle variant, by design.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ContextBuildOutcome {
    Ready(ScopedContextBundle),
    NeedsSmallerWorkRequest(ContextReductionDirective),
}

impl ContextBuildOutcome {
    pub fn bundle(&self) -> Option<&ScopedContextBundle> {
        match self {
            Self::Ready(bundle) => Some(bundle),
            Self::NeedsSmallerWorkRequest(_) => None,
        }
    }

    pub fn directive(&self) -> Option<&ContextReductionDirective> {
        match self {
            Self::Ready(_) => None,
            Self::NeedsSmallerWorkRequest(directive) => Some(directive),
        }
    }

    pub fn is_ready(&self) -> bool {
        matches!(self, Self::Ready(_))
    }
}

/// Deterministic token estimate: one token per four characters,
/// rounded up; empty text is zero. Pure and portable, so budget
/// decisions reproduce exactly across runs and machines.
pub fn estimate_tokens(text: &str) -> u64 {
    let chars = u64::try_from(text.chars().count()).unwrap_or(u64::MAX);
    chars.div_ceil(4)
}

fn fact_tokens(fact: &ContextFact) -> u64 {
    // Checked addition throughout: an overflowing sum maps to the
    // u64::MAX sentinel, which exceeds any realistic budget, so the
    // overflow path fires instead of wrapping or panicking.
    let total = estimate_tokens(&fact.id)
        .checked_add(estimate_tokens(&fact.text))
        .and_then(|sum| sum.checked_add(estimate_tokens(fact.subject_id.as_deref().unwrap_or(""))));
    total.unwrap_or(u64::MAX)
}

fn checked_token_sum(facts: &[&ContextFact]) -> u64 {
    let mut total: u64 = 0;
    for fact in facts {
        total = match total.checked_add(fact_tokens(fact)) {
            Some(sum) => sum,
            None => return u64::MAX,
        };
    }
    total
}

/// Verified, budgeted bundle ready to consume: no cross-project
/// facts, no out-of-role kinds, no other-chunk facts, every required
/// fact intact, and every dropped optional fact named.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScopedContextBundle {
    pub project_id: ProjectId,
    pub role: ProductionRoleKind,
    pub facts: Vec<ContextFact>,
    pub required_ids: Vec<String>,
    pub dropped_optional_ids: Vec<String>,
    pub excluded_cross_project_ids: Vec<String>,
    pub required_tokens: u64,
    pub total_tokens: u64,
    pub max_tokens: u64,
}

impl ScopedContextBundle {
    pub fn fact_ids(&self) -> Vec<&str> {
        self.facts.iter().map(|f| f.id.as_str()).collect()
    }

    pub fn contains_id(&self, id: &str) -> bool {
        self.facts.iter().any(|f| f.id == id)
    }

    pub fn requirement_of(&self, id: &str) -> Option<ContextRequirement> {
        if !self.contains_id(id) {
            return None;
        }
        Some(if self.required_ids.iter().any(|r| r == id) {
            ContextRequirement::Required
        } else {
            ContextRequirement::Optional
        })
    }

    /// Artifact refs pinned by retained facts, in bundle order.
    /// Ready for `ScopedContext.allowed_refs` on a role request.
    pub fn allowed_refs(&self) -> Vec<ArtifactRef> {
        self.facts
            .iter()
            .filter_map(|f| f.artifact_ref.clone())
            .collect()
    }

    /// Deterministic instruction block for the ADK role runner.
    /// Contains only retained facts; dropped and excluded facts
    /// contribute neither text nor ids beyond the dropped list.
    pub fn to_adk_instruction_block(&self) -> String {
        let mut out = format!(
            "[Scoped context role={} project={} tokens={}/{} required_tokens={}]\n",
            self.role.as_str(),
            self.project_id.as_str(),
            self.total_tokens,
            self.max_tokens,
            self.required_tokens,
        );
        for fact in &self.facts {
            let requirement = self
                .requirement_of(&fact.id)
                .unwrap_or(ContextRequirement::Optional);
            let label = match requirement {
                ContextRequirement::Required => "required",
                ContextRequirement::Optional => "optional",
            };
            out.push_str(&format!(
                "- [{}:{}] {}: {}\n",
                fact.kind.as_str(),
                label,
                fact.id,
                fact.text,
            ));
        }
        if !self.dropped_optional_ids.is_empty() {
            out.push_str(&format!(
                "[Dropped optional facts: {}]\n",
                self.dropped_optional_ids.join(", ")
            ));
        }
        out
    }

    /// Adapt to the port-level scoped context consumed by
    /// `RoleRequest` / `AdkRoleRunner`. The premise carries the
    /// verified instruction block; refs carry only retained pins.
    pub fn to_port_scoped_context(
        &self,
        short_id: ShortId,
        allowed_skill_refs: Vec<PinnedSkillRef>,
        audience: impl Into<String>,
    ) -> ScopedContext {
        ScopedContext {
            project_id: self.project_id.clone(),
            short_id,
            allowed_refs: self.allowed_refs(),
            allowed_skill_refs,
            premise: self.to_adk_instruction_block(),
            audience: audience.into(),
        }
    }
}

/// Builds scoped context bundles. Stateless: all inputs arrive per
/// call, so one provider serves every role and project safely.
#[derive(Clone, Copy, Debug, Default)]
pub struct RoleContextProvider;

impl RoleContextProvider {
    pub fn new() -> Self {
        Self
    }

    /// Select, classify, and budget context for `request`.
    ///
    /// Order matters: project isolation first, then role-kind and
    /// chunk scoping, then the required-fact presence check, then
    /// the required-token budget check, and only then optional
    /// retention. No path truncates a required fact.
    pub fn build(&self, catalog: &ContextCatalog, request: &ContextRequest) -> ContextBuildOutcome {
        let allowed: HashSet<FactKind> = allowed_kinds(request.role).iter().copied().collect();

        // Resolve required speaker facts by subject id (same
        // project only; a cross-project speaker fact is missing).
        let mut speaker_fact_ids: Vec<String> = Vec::new();
        let mut missing: Vec<String> = Vec::new();
        for speaker_id in &request.speaker_ids {
            let found = catalog.facts().iter().find(|f| {
                f.kind == FactKind::SpeakerIdentity
                    && f.subject_id.as_deref() == Some(speaker_id.as_str())
                    && f.project_id == request.project_id
            });
            match found {
                Some(fact) => speaker_fact_ids.push(fact.id.clone()),
                None => missing.push(speaker_id.clone()),
            }
        }

        let mut required_id_set: HashSet<String> = HashSet::new();
        for id in request
            .required_ids
            .iter()
            .chain(request.assigned_beat_ids.iter())
            .chain(request.boundary_fact_ids.iter())
            .chain(speaker_fact_ids.iter())
        {
            required_id_set.insert(id.clone());
        }

        let in_scope = |fact: &ContextFact| -> bool {
            fact.project_id == request.project_id
                && allowed.contains(&fact.kind)
                && match (&fact.chunk_id, &request.assigned_chunk_id) {
                    (Some(fact_chunk), Some(want_chunk)) => fact_chunk == want_chunk,
                    _ => true,
                }
        };

        // Any required id not resolvable in scope is missing —
        // absent, cross-project, wrong-role-kind, and other-chunk
        // facts alike. Nothing is fabricated to fill the gap.
        for id in &required_id_set {
            let present = catalog.facts().iter().any(|f| &f.id == id && in_scope(f));
            if !present && !missing.contains(id) {
                missing.push(id.clone());
            }
        }
        if !missing.is_empty() {
            missing.sort();
            missing.dedup();
            return ContextBuildOutcome::NeedsSmallerWorkRequest(ContextReductionDirective {
                project_id: request.project_id.clone(),
                role: request.role,
                suggested_action: format!(
                    "supply the missing required facts ({}) before dispatch; do not dispatch a partial {} context",
                    missing.join(", "),
                    request.role.as_str(),
                ),
                reason: ContextReductionReason::MissingRequiredFacts {
                    missing_ids: missing,
                },
            });
        }

        let required_facts: Vec<&ContextFact> = catalog
            .facts()
            .iter()
            .filter(|f| required_id_set.contains(&f.id) && in_scope(f))
            .collect();
        let required_tokens = checked_token_sum(&required_facts);
        let max_tokens = request.budget.max_tokens;

        if required_tokens > max_tokens {
            let beat_facts: Vec<&ContextFact> = required_facts
                .iter()
                .copied()
                .filter(|f| f.kind == FactKind::AssignedBeat)
                .collect();
            let beat_tokens = checked_token_sum(&beat_facts);
            let non_beat_tokens = required_tokens.saturating_sub(beat_tokens);
            let suggested =
                suggested_max_beats(non_beat_tokens, beat_tokens, beat_facts.len(), max_tokens);
            return ContextBuildOutcome::NeedsSmallerWorkRequest(ContextReductionDirective {
                project_id: request.project_id.clone(),
                role: request.role,
                suggested_action: format!(
                    "split the work into at most {suggested} beat(s) per request (required {required_tokens} tokens exceed budget {max_tokens}); required facts are never truncated"
                ),
                reason: ContextReductionReason::BudgetOverflow {
                    required_tokens,
                    max_tokens,
                    suggested_max_beats: suggested,
                },
            });
        }

        // Optional facts: retain highest priority first (ties by
        // id) while they fit; the rest are dropped explicitly.
        let mut optional: Vec<&ContextFact> = catalog
            .facts()
            .iter()
            .filter(|f| in_scope(f) && !required_id_set.contains(&f.id))
            .collect();
        optional.sort_by(|a, b| b.priority.cmp(&a.priority).then_with(|| a.id.cmp(&b.id)));
        let mut total_tokens = required_tokens;
        let mut retained_optional: Vec<&ContextFact> = Vec::new();
        let mut dropped: Vec<&ContextFact> = Vec::new();
        for fact in optional {
            let cost = fact_tokens(fact);
            match total_tokens.checked_add(cost) {
                Some(next) if next <= max_tokens => {
                    total_tokens = next;
                    retained_optional.push(fact);
                }
                _ => dropped.push(fact),
            }
        }
        dropped.sort_by(|a, b| a.priority.cmp(&b.priority).then_with(|| a.id.cmp(&b.id)));

        let mut facts: Vec<ContextFact> = required_facts
            .iter()
            .map(|f| (*f).clone())
            .chain(retained_optional.iter().map(|f| (*f).clone()))
            .collect();
        facts.sort_by(|a, b| a.kind.cmp(&b.kind).then_with(|| a.id.cmp(&b.id)));

        let mut required_sorted: Vec<String> = required_id_set.into_iter().collect();
        required_sorted.sort();

        let mut excluded_cross_project_ids: Vec<String> = catalog
            .facts()
            .iter()
            .filter(|f| f.project_id != request.project_id && allowed.contains(&f.kind))
            .map(|f| f.id.clone())
            .collect();
        excluded_cross_project_ids.sort();
        excluded_cross_project_ids.dedup();

        ContextBuildOutcome::Ready(ScopedContextBundle {
            project_id: request.project_id.clone(),
            role: request.role,
            facts,
            required_ids: required_sorted,
            dropped_optional_ids: dropped.iter().map(|f| f.id.clone()).collect(),
            excluded_cross_project_ids,
            required_tokens,
            total_tokens,
            max_tokens,
        })
    }
}

/// Largest beat count whose estimated tokens fit the budget:
/// non-beat required tokens plus that many average beats. Zero
/// when beats alone cannot fit, meaning the fixed required facts
/// already overflow and beats must shrink to none under this budget.
fn suggested_max_beats(
    non_beat_tokens: u64,
    beat_tokens: u64,
    beat_count: usize,
    max_tokens: u64,
) -> u32 {
    let count = u32::try_from(beat_count).unwrap_or(u32::MAX);
    if beat_count == 0 || beat_tokens == 0 {
        return 0;
    }
    let avg = beat_tokens.div_ceil(u64::try_from(beat_count).unwrap_or(1));
    if avg == 0 {
        return count;
    }
    let available = max_tokens.saturating_sub(non_beat_tokens);
    let fit = available / avg;
    u32::try_from(fit).unwrap_or(u32::MAX).min(count)
}

/// Convenience wrapper around [`RoleContextProvider::build`].
pub fn build_scoped_context(
    catalog: &ContextCatalog,
    request: &ContextRequest,
) -> ContextBuildOutcome {
    RoleContextProvider::new().build(catalog, request)
}
