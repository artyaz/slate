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
//!
//! The budget is measured against the ACTUAL rendered instruction
//! block ([`ScopedContextBundle::to_adk_instruction_block`]),
//! including its header and per-fact formatting, so
//! `estimate_tokens(&bundle.to_adk_instruction_block())` never
//! exceeds `max_tokens` for a ready bundle. Dropped optional ids
//! are structured metadata on the bundle only; they are never
//! serialized into the prompt body.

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

/// Configured context budget: maximum estimated tokens of the
/// ACTUAL rendered instruction block. Required facts are never
/// trimmed to fit it.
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
    /// different chunk are excluded. When `None` (a global or
    /// unassigned request), only facts with no chunk pin or the
    /// global setup pin `chunk:0` are in scope; facts pinned to a
    /// timed chunk are always excluded.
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

/// The global setup chunk pin. `chunk:0` is the untimed setup
/// identity (see `slate_domain::ChunkId::setup`), so facts pinned
/// to it are global facts: an unassigned request keeps them, while
/// facts pinned to any timed chunk require an exact assignment.
pub const GLOBAL_SETUP_CHUNK_ID: &str = "chunk:0";

/// Chunk-scope predicate. A fact with no chunk pin is in scope for
/// every request. A fact pinned to a chunk is in scope only when
/// the request is assigned that exact chunk, except the global
/// setup pin `chunk:0`, which is also in scope for an unassigned
/// (`None`) request. Crucially, `(Some(timed), None)` is EXCLUDED:
/// a global or unassigned request must never receive chunk-specific
/// facts from arbitrary chunks.
fn chunk_in_scope(fact_chunk: Option<&str>, assigned_chunk: Option<&str>) -> bool {
    match (fact_chunk, assigned_chunk) {
        (None, _) => true,
        (Some(fact_chunk), Some(want_chunk)) => fact_chunk == want_chunk,
        (Some(fact_chunk), None) => fact_chunk == GLOBAL_SETUP_CHUNK_ID,
    }
}

/// Render the instruction-block header. The header deliberately
/// carries no token counts: token accounting lives on the bundle's
/// structured fields, and a header free of self-referential counts
/// keeps the rendered cost a pure function of the facts, so the
/// budget measured during the build is exactly the cost of the
/// block the caller later renders.
fn render_header(role: ProductionRoleKind, project_id: &ProjectId) -> String {
    format!(
        "[Scoped context role={} project={}]\n",
        role.as_str(),
        project_id.as_str(),
    )
}

fn render_fact_line(fact: &ContextFact, required: bool) -> String {
    let label = if required { "required" } else { "optional" };
    format!(
        "- [{}:{}] {}: {}\n",
        fact.kind.as_str(),
        label,
        fact.id,
        fact.text,
    )
}

/// Render the exact instruction block for `facts` (in slice order)
/// with `required_ids` labelled required. This is the single
/// rendering used both to budget during the build and by
/// [`ScopedContextBundle::to_adk_instruction_block`], so the
/// measured cost and the emitted prompt cannot drift apart.
/// Dropped or excluded facts contribute nothing here.
fn render_instruction_block(
    role: ProductionRoleKind,
    project_id: &ProjectId,
    facts: &[ContextFact],
    required_ids: &HashSet<String>,
) -> String {
    let mut out = render_header(role, project_id);
    for fact in facts {
        out.push_str(&render_fact_line(fact, required_ids.contains(&fact.id)));
    }
    out
}

/// Rendered-token estimate of a candidate fact set: the estimate
/// of the actual block that would be emitted for it.
fn rendered_tokens(
    role: ProductionRoleKind,
    project_id: &ProjectId,
    facts: &[ContextFact],
    required_ids: &HashSet<String>,
) -> u64 {
    estimate_tokens(&render_instruction_block(
        role,
        project_id,
        facts,
        required_ids,
    ))
}

/// Verified, budgeted bundle ready to consume: no cross-project
/// facts, no out-of-role kinds, no other-chunk facts, every required
/// fact intact, and every dropped optional fact named in
/// `dropped_optional_ids` (structured metadata only; dropped ids
/// never appear in the rendered prompt body). Facts belonging to
/// other projects are silently ignored before any selection or
/// bookkeeping, so their ids appear in no bundle field at all:
/// `excluded_fact_ids` records only same-project facts excluded
/// for role-kind or chunk scoping.
///
/// `required_tokens` is the rendered estimate of the block holding
/// only the required facts (header included); `total_tokens` is
/// the rendered estimate of the full instruction block, so
/// `total_tokens == estimate_tokens(&bundle.to_adk_instruction_block())`
/// and `total_tokens <= max_tokens` hold by construction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScopedContextBundle {
    pub project_id: ProjectId,
    pub role: ProductionRoleKind,
    pub facts: Vec<ContextFact>,
    pub required_ids: Vec<String>,
    pub dropped_optional_ids: Vec<String>,
    /// Same-project fact ids excluded for role-kind or chunk
    /// scoping. Never contains ids of facts from another project:
    /// cross-project facts are dropped before bookkeeping.
    pub excluded_fact_ids: Vec<String>,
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
    /// Contains only retained facts. Dropped and excluded facts
    /// contribute neither text nor ids: `dropped_optional_ids` is
    /// structured metadata for callers, diagnostics, and audit,
    /// never part of the prompt body, so no unbounded dropped-id
    /// list can bypass the token budget. This rendering is the
    /// exact string the provider budgets against.
    pub fn to_adk_instruction_block(&self) -> String {
        let required: HashSet<String> = self.required_ids.iter().cloned().collect();
        render_instruction_block(self.role, &self.project_id, &self.facts, &required)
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
    /// retention. No path truncates a required fact. Every budget
    /// check measures the ACTUAL rendered instruction block, so a
    /// ready bundle always satisfies
    /// `estimate_tokens(&bundle.to_adk_instruction_block()) <= max_tokens`.
    pub fn build(&self, catalog: &ContextCatalog, request: &ContextRequest) -> ContextBuildOutcome {
        let allowed: HashSet<FactKind> = allowed_kinds(request.role).iter().copied().collect();

        // Project isolation first, structurally: facts belonging
        // to other projects are silently ignored before selection
        // or any bundle bookkeeping, so their ids can never reach
        // `facts`, `dropped_optional_ids`, `excluded_fact_ids`, or
        // the rendered block of this project's bundle.
        let same_project_facts: Vec<&ContextFact> = catalog
            .facts()
            .iter()
            .filter(|f| f.project_id == request.project_id)
            .collect();

        // Resolve required speaker facts by subject id (same
        // project and same chunk scope only; a cross-project or
        // other-chunk speaker fact is missing, and a timed-chunk
        // speaker fact is out of scope for an unassigned request).
        let mut speaker_fact_ids: Vec<String> = Vec::new();
        let mut missing: Vec<String> = Vec::new();
        for speaker_id in &request.speaker_ids {
            let found = same_project_facts.iter().find(|f| {
                f.kind == FactKind::SpeakerIdentity
                    && f.subject_id.as_deref() == Some(speaker_id.as_str())
                    && f.project_id == request.project_id
                    && chunk_in_scope(f.chunk_id.as_deref(), request.assigned_chunk_id.as_deref())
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
                && chunk_in_scope(
                    fact.chunk_id.as_deref(),
                    request.assigned_chunk_id.as_deref(),
                )
        };

        // Any required id not resolvable in scope is missing —
        // absent, cross-project, wrong-role-kind, and other-chunk
        // facts alike. Nothing is fabricated to fill the gap.
        for id in &required_id_set {
            let present = same_project_facts
                .iter()
                .any(|f| &f.id == id && in_scope(f));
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

        // Budget the ACTUAL rendered block, not a raw fact-cost
        // proxy: render the required-only block exactly as it would
        // be emitted (header included, facts in bundle order) and
        // measure it. If even that exceeds the budget, no ready
        // bundle can honour `max_tokens`, so the build overflows
        // instead of truncating.
        let mut required_facts_owned: Vec<ContextFact> = same_project_facts
            .iter()
            .copied()
            .filter(|f| required_id_set.contains(&f.id) && in_scope(f))
            .cloned()
            .collect();
        required_facts_owned.sort_by(|a, b| a.kind.cmp(&b.kind).then_with(|| a.id.cmp(&b.id)));
        let required_tokens = rendered_tokens(
            request.role,
            &request.project_id,
            &required_facts_owned,
            &required_id_set,
        );
        let max_tokens = request.budget.max_tokens;

        if required_tokens > max_tokens {
            let beat_count = required_facts_owned
                .iter()
                .filter(|f| f.kind == FactKind::AssignedBeat)
                .count();
            let non_beat_facts: Vec<ContextFact> = required_facts_owned
                .iter()
                .filter(|f| f.kind != FactKind::AssignedBeat)
                .cloned()
                .collect();
            let non_beat_tokens = rendered_tokens(
                request.role,
                &request.project_id,
                &non_beat_facts,
                &required_id_set,
            );
            let beat_tokens = required_tokens.saturating_sub(non_beat_tokens);
            let suggested =
                suggested_max_beats(non_beat_tokens, beat_tokens, beat_count, max_tokens);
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
        let mut optional: Vec<&ContextFact> = same_project_facts
            .iter()
            .copied()
            .filter(|f| in_scope(f) && !required_id_set.contains(&f.id))
            .collect();
        optional.sort_by(|a, b| b.priority.cmp(&a.priority).then_with(|| a.id.cmp(&b.id)));
        let mut retained_optional: Vec<&ContextFact> = Vec::new();
        let mut dropped: Vec<&ContextFact> = Vec::new();
        for fact in optional {
            // Retain a fact only if the ACTUAL rendered block with
            // it included still fits. Dropped ids stay out of the
            // block entirely, so they cost nothing and cannot
            // bypass the budget no matter how many there are.
            let mut candidate: Vec<ContextFact> = required_facts_owned.clone();
            candidate.extend(retained_optional.iter().map(|f| (*f).clone()));
            candidate.push((*fact).clone());
            candidate.sort_by(|a, b| a.kind.cmp(&b.kind).then_with(|| a.id.cmp(&b.id)));
            let candidate_tokens = rendered_tokens(
                request.role,
                &request.project_id,
                &candidate,
                &required_id_set,
            );
            if candidate_tokens <= max_tokens {
                retained_optional.push(fact);
            } else {
                dropped.push(fact);
            }
        }
        dropped.sort_by(|a, b| a.priority.cmp(&b.priority).then_with(|| a.id.cmp(&b.id)));

        let mut facts: Vec<ContextFact> = required_facts_owned
            .iter()
            .cloned()
            .chain(retained_optional.iter().map(|f| (*f).clone()))
            .collect();
        facts.sort_by(|a, b| a.kind.cmp(&b.kind).then_with(|| a.id.cmp(&b.id)));
        let total_tokens =
            rendered_tokens(request.role, &request.project_id, &facts, &required_id_set);
        debug_assert!(
            total_tokens <= max_tokens,
            "rendered block must fit the budget by construction"
        );

        let mut required_sorted: Vec<String> = required_id_set.into_iter().collect();
        required_sorted.sort();

        // Same-project facts excluded for role-kind or chunk
        // scoping only. Other projects' facts were dropped before
        // bookkeeping and never appear here (or in any other
        // bundle field).
        let mut excluded_fact_ids: Vec<String> = same_project_facts
            .iter()
            .filter(|f| !in_scope(f))
            .map(|f| f.id.clone())
            .collect();
        excluded_fact_ids.sort();
        excluded_fact_ids.dedup();

        ContextBuildOutcome::Ready(ScopedContextBundle {
            project_id: request.project_id.clone(),
            role: request.role,
            facts,
            required_ids: required_sorted,
            dropped_optional_ids: dropped.iter().map(|f| f.id.clone()).collect(),
            excluded_fact_ids,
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
