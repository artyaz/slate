//! SLA-83: assemble Chunk 0 (untimed setup) without adding screen time.
//!
//! The coordinator resolves every entity the approved outline needs
//! against the pinned project directory, runs the cast, environment,
//! and prop design passes independently over only their own scope,
//! reconciles IDs, stages promotion candidates separately (never
//! mutating the live directory or this run's pinned snapshot), and
//! persists an immutable content-addressed [`ProductionBible`].
//!
//! Chunk 0 contributes zero frames, zero speech, and zero captions:
//! every design-pass output and the final bible are validated
//! fail-closed, and the bible anchors to
//! [`slate_domain::SetupChunk`] (`chunk:0`).
//!
//! Hexagonal boundary: this module depends only on `slate-domain`
//! and `slate-ports`. Concrete adapters over `slate-storage` live
//! behind the small port traits defined here
//! ([`DirectoryResolver`], [`CandidatePromotionStager`]).

use sha2::{Digest, Sha256};
use slate_domain::{
    ArtifactRef, ChunkId, ContentHash, FrameRange, ProjectId, Revision, RunId, ShortId, StageId,
    TimelineError,
};
use slate_ports::{ArtifactStore, ArtifactStoreError, NewArtifactGrant, PutArtifact};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// Which design scope an entity belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum EntityCategory {
    Cast,
    SetLocation,
    Prop,
}

impl EntityCategory {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Cast => "cast",
            Self::SetLocation => "set-location",
            Self::Prop => "prop",
        }
    }
}

/// One entity the approved outline requires.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutlineEntityNeed {
    pub entity_id: String,
    pub category: EntityCategory,
    pub title: String,
}

impl OutlineEntityNeed {
    pub fn new(entity_id: impl Into<String>, category: EntityCategory) -> Self {
        let entity_id = entity_id.into();
        Self {
            title: entity_id.clone(),
            entity_id,
            category,
        }
    }

    pub fn with_title(mut self, title: impl Into<String>) -> Self {
        self.title = title.into();
        self
    }
}

/// One pinned directory entry as resolved for Chunk 0.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PinnedDirectoryEntry {
    pub project_id: ProjectId,
    pub entity_id: String,
    pub category: EntityCategory,
    pub revision: Revision,
    pub content_hash: ContentHash,
    pub title: String,
}

/// Read-only resolution of pinned entities. Implementations must
/// scope strictly by `project_id`; another project's entry is `None`.
pub trait DirectoryResolver {
    fn lookup_pinned(
        &self,
        project_id: &ProjectId,
        entity_id: &str,
    ) -> Result<Option<PinnedDirectoryEntry>, ChunkZeroError>;
}

/// Fail-closed Chunk 0 assembly errors.
#[derive(Debug)]
pub enum ChunkZeroError {
    TimedContentInSetup {
        entity_id: Option<String>,
        frame_count: u32,
        has_frame_range: bool,
    },
    SpeechInSetup {
        entity_id: Option<String>,
        speech_lines: Vec<String>,
    },
    CaptionsInSetup {
        entity_id: Option<String>,
        caption_lines: Vec<String>,
    },
    UnresolvedEntity {
        entity_id: String,
    },
    EntityIdConflict {
        entity_id: String,
        reason: String,
    },
    CrossProjectEntity {
        entity_id: String,
        expected_project: ProjectId,
        actual_project: String,
    },
    OutOfScopeEntity {
        entity_id: String,
        pass: DesignPassKind,
        expected: EntityCategory,
        actual: EntityCategory,
    },
    BibleHashMismatch {
        expected: ContentHash,
        actual: ContentHash,
    },
    SetupTimed(TimelineError),
    InvalidInput {
        reason: String,
    },
    Directory {
        reason: String,
    },
    Staging {
        reason: String,
    },
    ArtifactStore(ArtifactStoreError),
}

fn escaped(s: &str) -> String {
    s.escape_debug().to_string()
}

impl fmt::Display for ChunkZeroError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TimedContentInSetup {
                entity_id,
                frame_count,
                has_frame_range,
            } => write!(
                f,
                "timed content in untimed Chunk 0 (entity={}, frame_count={frame_count}, has_frame_range={has_frame_range})",
                entity_id.as_deref().map_or_else(|| "pass".to_string(), escaped)
            ),
            Self::SpeechInSetup {
                entity_id,
                speech_lines,
            } => write!(
                f,
                "speech in untimed Chunk 0 (entity={}, lines={})",
                entity_id.as_deref().map_or_else(|| "pass".to_string(), escaped),
                speech_lines.len()
            ),
            Self::CaptionsInSetup {
                entity_id,
                caption_lines,
            } => write!(
                f,
                "captions in untimed Chunk 0 (entity={}, lines={})",
                entity_id.as_deref().map_or_else(|| "pass".to_string(), escaped),
                caption_lines.len()
            ),
            Self::UnresolvedEntity { entity_id } => write!(
                f,
                "outline entity {} is unresolved before timed work",
                escaped(entity_id)
            ),
            Self::EntityIdConflict { entity_id, reason } => write!(
                f,
                "entity id conflict for {}: {}",
                escaped(entity_id),
                escaped(reason)
            ),
            Self::CrossProjectEntity {
                entity_id,
                expected_project,
                actual_project,
            } => write!(
                f,
                "entity {} belongs to project {} not {expected_project}",
                escaped(entity_id),
                escaped(actual_project)
            ),
            Self::OutOfScopeEntity {
                entity_id,
                pass,
                expected,
                actual,
            } => write!(
                f,
                "entity {} returned by the {pass:?} design pass is out of scope (expected category {}, actual {})",
                escaped(entity_id),
                expected.as_str(),
                actual.as_str()
            ),
            Self::BibleHashMismatch { expected, actual } => {
                write!(f, "production bible hash mismatch: expected {expected}, actual {actual}")
            }
            Self::SetupTimed(e) => write!(f, "chunk 0 setup is timed: {e}"),
            Self::InvalidInput { reason } => write!(f, "invalid chunk zero input: {}", escaped(reason)),
            Self::Directory { reason } => write!(f, "directory resolution failed: {}", escaped(reason)),
            Self::Staging { reason } => write!(f, "candidate staging failed: {}", escaped(reason)),
            Self::ArtifactStore(e) => write!(f, "artifact store failed: {e}"),
        }
    }
}
impl std::error::Error for ChunkZeroError {}
impl From<ArtifactStoreError> for ChunkZeroError {
    fn from(e: ArtifactStoreError) -> Self {
        Self::ArtifactStore(e)
    }
}
impl From<TimelineError> for ChunkZeroError {
    fn from(e: TimelineError) -> Self {
        Self::SetupTimed(e)
    }
}

fn invalid(reason: impl Into<String>) -> ChunkZeroError {
    ChunkZeroError::InvalidInput {
        reason: reason.into(),
    }
}

/// One entity produced by a design pass. Any timed field left
/// non-empty/non-zero makes Chunk 0 assembly fail closed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesignedEntity {
    pub entity_id: String,
    pub category: EntityCategory,
    pub title: String,
    pub summary: String,
    pub content_hash: ContentHash,
    pub promote_candidate: bool,
    pub frame_count: u32,
    pub frame_range: Option<FrameRange>,
    pub speech_lines: Vec<String>,
    pub caption_lines: Vec<String>,
    pub timed_actions: Vec<String>,
    pub provenance_artifact_hash: Option<ContentHash>,
}

impl DesignedEntity {
    pub fn new(
        entity_id: impl Into<String>,
        category: EntityCategory,
        title: impl Into<String>,
        content_hash: ContentHash,
    ) -> Self {
        Self {
            entity_id: entity_id.into(),
            category,
            title: title.into(),
            summary: String::new(),
            content_hash,
            promote_candidate: false,
            frame_count: 0,
            frame_range: None,
            speech_lines: Vec::new(),
            caption_lines: Vec::new(),
            timed_actions: Vec::new(),
            provenance_artifact_hash: None,
        }
    }

    pub fn with_summary(mut self, summary: impl Into<String>) -> Self {
        self.summary = summary.into();
        self
    }

    pub fn with_promote_candidate(mut self, promote: bool) -> Self {
        self.promote_candidate = promote;
        self
    }

    pub fn provenance_hash(&self) -> &ContentHash {
        self.provenance_artifact_hash
            .as_ref()
            .unwrap_or(&self.content_hash)
    }

    fn validate_untimed(&self) -> Result<(), ChunkZeroError> {
        if self.frame_count > 0 || self.frame_range.is_some() || !self.timed_actions.is_empty() {
            return Err(ChunkZeroError::TimedContentInSetup {
                entity_id: Some(self.entity_id.clone()),
                frame_count: self.frame_count,
                has_frame_range: self.frame_range.is_some(),
            });
        }
        if !self.speech_lines.is_empty() {
            return Err(ChunkZeroError::SpeechInSetup {
                entity_id: Some(self.entity_id.clone()),
                speech_lines: self.speech_lines.clone(),
            });
        }
        if !self.caption_lines.is_empty() {
            return Err(ChunkZeroError::CaptionsInSetup {
                entity_id: Some(self.entity_id.clone()),
                caption_lines: self.caption_lines.clone(),
            });
        }
        Ok(())
    }
}

/// Which independent design pass produced an output.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum DesignPassKind {
    Cast,
    Environment,
    Prop,
}

impl DesignPassKind {
    pub fn category(&self) -> EntityCategory {
        match self {
            Self::Cast => EntityCategory::Cast,
            Self::Environment => EntityCategory::SetLocation,
            Self::Prop => EntityCategory::Prop,
        }
    }
}

/// Output of one design pass. Pass-level timed fields are validated
/// exactly like per-entity fields.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DesignPassOutput {
    pub pass: Option<DesignPassKind>,
    pub entities: Vec<DesignedEntity>,
    pub frame_count: u32,
    pub frame_range: Option<FrameRange>,
    pub speech_lines: Vec<String>,
    pub caption_lines: Vec<String>,
    pub timed_actions: Vec<String>,
}

impl DesignPassOutput {
    pub fn new(pass: DesignPassKind, entities: Vec<DesignedEntity>) -> Self {
        Self {
            pass: Some(pass),
            entities,
            frame_count: 0,
            frame_range: None,
            speech_lines: Vec::new(),
            caption_lines: Vec::new(),
            timed_actions: Vec::new(),
        }
    }

    pub fn validate_untimed(&self) -> Result<(), ChunkZeroError> {
        if self.frame_count > 0 || self.frame_range.is_some() || !self.timed_actions.is_empty() {
            return Err(ChunkZeroError::TimedContentInSetup {
                entity_id: None,
                frame_count: self.frame_count,
                has_frame_range: self.frame_range.is_some(),
            });
        }
        if !self.speech_lines.is_empty() {
            return Err(ChunkZeroError::SpeechInSetup {
                entity_id: None,
                speech_lines: self.speech_lines.clone(),
            });
        }
        if !self.caption_lines.is_empty() {
            return Err(ChunkZeroError::CaptionsInSetup {
                entity_id: None,
                caption_lines: self.caption_lines.clone(),
            });
        }
        for entity in &self.entities {
            entity.validate_untimed()?;
        }
        Ok(())
    }
}

/// Scoped input handed to exactly one design pass: only the approved
/// outline needs and pinned entries in that pass's category.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesignPassInput {
    pub project_id: ProjectId,
    pub short_id: ShortId,
    pub run_id: RunId,
    pub category: EntityCategory,
    pub required_entities: Vec<OutlineEntityNeed>,
    pub pinned_entities: Vec<PinnedDirectoryEntry>,
}

impl DesignPassInput {
    pub fn missing_entity_ids(&self) -> Vec<String> {
        let pinned: BTreeSet<&str> = self
            .pinned_entities
            .iter()
            .map(|e| e.entity_id.as_str())
            .collect();
        self.required_entities
            .iter()
            .filter(|n| !pinned.contains(n.entity_id.as_str()))
            .map(|n| n.entity_id.clone())
            .collect()
    }
}

/// Independent cast design pass. Receives only cast scope.
pub trait CastDesignPass {
    fn design_cast(&self, input: &DesignPassInput) -> Result<DesignPassOutput, ChunkZeroError>;
}

/// Independent environment / set-location design pass.
pub trait EnvironmentDesignPass {
    fn design_environment(
        &self,
        input: &DesignPassInput,
    ) -> Result<DesignPassOutput, ChunkZeroError>;
}

/// Independent prop design pass.
pub trait PropDesignPass {
    fn design_prop(&self, input: &DesignPassInput) -> Result<DesignPassOutput, ChunkZeroError>;
}

/// A newly designed entity staged separately from the live
/// directory, for later promotion through the asset promotion store.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StagedProjectCandidate {
    pub proposal_id: String,
    pub project_id: ProjectId,
    pub short_id: ShortId,
    pub run_id: RunId,
    pub entity_id: String,
    pub category: EntityCategory,
    pub title: String,
    pub summary: String,
    pub content_hash: ContentHash,
    pub provenance_artifact_hash: ContentHash,
    pub expected_base_revision: Option<Revision>,
}

/// Stages promotion candidates without touching the project directory.
pub trait CandidatePromotionStager {
    fn stage_candidate(&self, candidate: &StagedProjectCandidate)
        -> Result<String, ChunkZeroError>;
}

/// How a bible entity was resolved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResolvedSource {
    PinnedDirectory,
    RunLocalDesigned,
}

impl ResolvedSource {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::PinnedDirectory => "pinned-directory",
            Self::RunLocalDesigned => "run-local-designed",
        }
    }
}

/// One resolved entity row in the production bible.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedBibleEntity {
    pub entity_id: String,
    pub category: EntityCategory,
    pub title: String,
    pub content_hash: ContentHash,
    pub revision: Option<Revision>,
    pub source: ResolvedSource,
    pub run_local_override: bool,
    pub staged_proposal_id: Option<String>,
}

impl ResolvedBibleEntity {
    pub fn is_pinned(&self) -> bool {
        matches!(self.source, ResolvedSource::PinnedDirectory)
    }
    pub fn is_run_local(&self) -> bool {
        self.run_local_override
    }
}

/// Immutable Chunk 0 production bible anchored to untimed setup.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProductionBible {
    pub project_id: ProjectId,
    pub short_id: ShortId,
    pub run_id: RunId,
    pub setup_chunk: slate_domain::SetupChunk,
    pub entities: BTreeMap<String, ResolvedBibleEntity>,
    pub staged_candidate_ids: BTreeMap<String, String>,
    pub content_hash: ContentHash,
    pub artifact_ref: Option<ArtifactRef>,
}

fn push_field(out: &mut String, name: &str, value: &str) {
    out.push_str(name);
    out.push('=');
    out.push_str(&value.len().to_string());
    out.push(':');
    out.push_str(value);
    out.push('\n');
}

impl ProductionBible {
    pub fn chunk_id(&self) -> ChunkId {
        ChunkId::setup()
    }

    pub fn setup(&self) -> &slate_domain::SetupChunk {
        &self.setup_chunk
    }

    pub fn resolve(&self, entity_id: &str) -> Option<&ResolvedBibleEntity> {
        self.entities.get(entity_id)
    }

    pub fn validate(&self) -> Result<(), ChunkZeroError> {
        self.setup_chunk
            .validate()
            .map_err(ChunkZeroError::SetupTimed)?;
        if !self.setup_chunk.chunk_id().is_setup() {
            return Err(invalid("bible chunk id is not chunk:0 setup"));
        }
        for (id, entity) in &self.entities {
            if id != &entity.entity_id {
                return Err(ChunkZeroError::EntityIdConflict {
                    entity_id: id.clone(),
                    reason: "bible map key does not match entity id".to_string(),
                });
            }
            if entity.entity_id.trim().is_empty() {
                return Err(invalid("bible entity id is empty"));
            }
        }
        let computed = self.compute_hash()?;
        if computed != self.content_hash {
            return Err(ChunkZeroError::BibleHashMismatch {
                expected: self.content_hash.clone(),
                actual: computed,
            });
        }
        Ok(())
    }

    /// Canonical deterministic bytes. Excludes `content_hash` and
    /// `artifact_ref`, so `sha256(canonical_bytes()) == content_hash`
    /// and the stored artifact hash equals the bible hash.
    pub fn canonical_bytes(&self) -> Vec<u8> {
        let mut out = String::new();
        out.push_str("slate-production-bible/v1\n");
        push_field(&mut out, "project_id", self.project_id.as_str());
        push_field(&mut out, "short_id", self.short_id.as_str());
        push_field(&mut out, "run_id", self.run_id.as_str());
        push_field(
            &mut out,
            "chunk_id",
            self.setup_chunk.chunk_id().to_string().as_str(),
        );
        push_field(
            &mut out,
            "setup_frame_range",
            self.setup_chunk
                .frame_range()
                .map_or("none".to_string(), |r| format!("{}-{}", r.start(), r.end()))
                .as_str(),
        );
        push_field(
            &mut out,
            "setup_screen_time_frames",
            self.setup_chunk.screen_time_frames().to_string().as_str(),
        );
        push_field(
            &mut out,
            "setup_speech_in_edit_frames",
            self.setup_chunk
                .speech_in_edit_frames()
                .to_string()
                .as_str(),
        );
        push_field(
            &mut out,
            "setup_captions_in_edit",
            self.setup_chunk.captions_in_edit().to_string().as_str(),
        );
        for entity in self.entities.values() {
            push_field(&mut out, "entity", entity.entity_id.as_str());
            push_field(&mut out, "category", entity.category.as_str());
            push_field(&mut out, "title", entity.title.as_str());
            push_field(&mut out, "content_hash", entity.content_hash.as_str());
            push_field(
                &mut out,
                "revision",
                entity
                    .revision
                    .map_or("none".to_string(), |r| r.value().to_string())
                    .as_str(),
            );
            push_field(&mut out, "source", entity.source.as_str());
            push_field(
                &mut out,
                "run_local_override",
                if entity.run_local_override {
                    "true"
                } else {
                    "false"
                },
            );
            push_field(
                &mut out,
                "staged_proposal_id",
                entity.staged_proposal_id.as_deref().unwrap_or(""),
            );
        }
        for (entity_id, proposal_id) in &self.staged_candidate_ids {
            push_field(&mut out, "staged_entity", entity_id.as_str());
            push_field(&mut out, "staged_proposal", proposal_id.as_str());
        }
        out.into_bytes()
    }

    pub fn compute_hash(&self) -> Result<ContentHash, ChunkZeroError> {
        let digest = Sha256::digest(self.canonical_bytes());
        let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        ContentHash::new(hex).map_err(|e| invalid(e.to_string()))
    }
}

/// Identity, scope, and approved-outline needs for one assembly.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChunkZeroRequest {
    pub project_id: ProjectId,
    pub short_id: ShortId,
    pub run_id: RunId,
    pub required_entities: Vec<OutlineEntityNeed>,
    pub producing_stage: StageId,
}

impl ChunkZeroRequest {
    pub fn new(
        project_id: ProjectId,
        short_id: ShortId,
        run_id: RunId,
        required_entities: Vec<OutlineEntityNeed>,
    ) -> Self {
        Self {
            project_id,
            short_id,
            run_id,
            required_entities,
            producing_stage: StageId::new("chunk-zero".to_string())
                .expect("static stage id is valid"),
        }
    }

    pub fn with_producing_stage(mut self, stage: StageId) -> Self {
        self.producing_stage = stage;
        self
    }

    fn validate(&self) -> Result<(), ChunkZeroError> {
        if self.required_entities.is_empty() {
            return Err(invalid("approved outline requires at least one entity"));
        }
        let mut seen: BTreeMap<&str, EntityCategory> = BTreeMap::new();
        for need in &self.required_entities {
            if need.entity_id.trim().is_empty()
                || need.entity_id.trim() != need.entity_id
                || need
                    .entity_id
                    .chars()
                    .any(|c| c.is_control() || c.is_whitespace())
            {
                return Err(invalid(format!(
                    "outline entity id is invalid: {}",
                    need.entity_id
                )));
            }
            if seen.contains_key(need.entity_id.as_str()) {
                return Err(ChunkZeroError::EntityIdConflict {
                    entity_id: need.entity_id.clone(),
                    reason: "duplicate outline entity need".to_string(),
                });
            }
            seen.insert(need.entity_id.as_str(), need.category);
        }
        Ok(())
    }
}

/// Result of a successful Chunk 0 assembly.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChunkZeroAssemblyReport {
    pub bible: ProductionBible,
    pub artifact_ref: ArtifactRef,
    pub pinned_entity_ids: Vec<String>,
    pub designed_entity_ids: Vec<String>,
    pub staged_candidate_ids: BTreeMap<String, String>,
}

impl ChunkZeroAssemblyReport {
    pub fn setup_chunk(&self) -> &slate_domain::SetupChunk {
        &self.bible.setup_chunk
    }
}

/// Prove every required entity resolves in `bible` before timed work.
pub fn verify_ready_for_timed_work(
    bible: &ProductionBible,
    required_refs: &[OutlineEntityNeed],
) -> Result<(), ChunkZeroError> {
    verify_ready_for_timed_work_for_project(bible, &bible.project_id.clone(), required_refs)
}

/// Project-scoped form of [`verify_ready_for_timed_work`].
pub fn verify_ready_for_timed_work_for_project(
    bible: &ProductionBible,
    project_id: &ProjectId,
    required_refs: &[OutlineEntityNeed],
) -> Result<(), ChunkZeroError> {
    if &bible.project_id != project_id {
        return Err(ChunkZeroError::CrossProjectEntity {
            entity_id: required_refs
                .first()
                .map_or(String::new(), |r| r.entity_id.clone()),
            expected_project: project_id.clone(),
            actual_project: bible.project_id.as_str().to_string(),
        });
    }
    bible.validate()?;
    for need in required_refs {
        match bible.entities.get(&need.entity_id) {
            Some(entity) if entity.category == need.category => {}
            Some(_) => {
                return Err(ChunkZeroError::EntityIdConflict {
                    entity_id: need.entity_id.clone(),
                    reason: "bible entity category does not match the outline need".to_string(),
                });
            }
            None => {
                return Err(ChunkZeroError::UnresolvedEntity {
                    entity_id: need.entity_id.clone(),
                });
            }
        }
    }
    Ok(())
}

/// String-ref form of [`verify_ready_for_timed_work`].
pub fn verify_ready_for_timed_refs(
    bible: &ProductionBible,
    required_refs: &[String],
) -> Result<(), ChunkZeroError> {
    bible.validate()?;
    for entity_id in required_refs {
        if !bible.entities.contains_key(entity_id) {
            return Err(ChunkZeroError::UnresolvedEntity {
                entity_id: entity_id.clone(),
            });
        }
    }
    Ok(())
}

fn scoped_input(
    request: &ChunkZeroRequest,
    category: EntityCategory,
    pinned: &BTreeMap<String, PinnedDirectoryEntry>,
) -> DesignPassInput {
    DesignPassInput {
        project_id: request.project_id.clone(),
        short_id: request.short_id.clone(),
        run_id: request.run_id.clone(),
        category,
        required_entities: request
            .required_entities
            .iter()
            .filter(|n| n.category == category)
            .cloned()
            .collect(),
        pinned_entities: pinned
            .values()
            .filter(|e| e.category == category)
            .cloned()
            .collect(),
    }
}

fn push_length_prefixed(hasher: &mut Sha256, value: &str) {
    hasher.update((value.len() as u64).to_be_bytes());
    hasher.update(value.as_bytes());
}

/// Deterministic proposal id: a SHA-256 hex prefix over the
/// length-prefixed `(project_id, run_id, entity_id)` fields. Length
/// prefixing each field makes the encoding unambiguous, so distinct
/// `(run_id, entity_id)` pairs containing `:` (for example
/// `("a:b", "c")` and `("a", "b:c")`) can never collide the way raw
/// `:` concatenation could.
fn staged_proposal_id_for(project_id: &str, run_id: &str, entity_id: &str) -> String {
    let mut hasher = Sha256::new();
    for field in [project_id, run_id, entity_id] {
        push_length_prefixed(&mut hasher, field);
    }
    let hex: String = hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    format!("prop-c0-{hex}")
}

fn staged_proposal_id(request: &ChunkZeroRequest, entity_id: &str) -> String {
    staged_proposal_id_for(
        request.project_id.as_str(),
        request.run_id.as_str(),
        entity_id,
    )
}

/// Validate one precomputed staging candidate before any candidate is
/// staged, so a malformed later candidate cannot leave earlier ones
/// staged behind it.
fn validate_staged_candidate(candidate: &StagedProjectCandidate) -> Result<(), ChunkZeroError> {
    for (field, value) in [
        ("proposal_id", candidate.proposal_id.as_str()),
        ("entity_id", candidate.entity_id.as_str()),
    ] {
        if value.trim().is_empty()
            || value.trim() != value
            || value.chars().any(|c| c.is_control() || c.is_whitespace())
        {
            return Err(invalid(format!(
                "staged candidate {field} is invalid: {value}"
            )));
        }
    }
    if candidate.title.trim().is_empty() || candidate.title.chars().any(|c| c.is_control()) {
        return Err(invalid(format!(
            "staged candidate {} has an invalid title",
            candidate.entity_id
        )));
    }
    if candidate.summary.chars().any(|c| c.is_control()) {
        return Err(invalid(format!(
            "staged candidate {} has an invalid summary",
            candidate.entity_id
        )));
    }
    Ok(())
}

/// Assemble Chunk 0: resolve pinned entities, run the three design
/// passes independently, reconcile IDs, persist the production bible
/// artifact, and only then stage promotion candidates separately.
///
/// No bible artifact is persisted when any validation fails (timed
/// content, speech, captions, ID conflict, or unresolved entity).
/// No promotion candidate is staged unless the bible artifact has
/// been persisted and verified first: if `ArtifactStore::put` or
/// `verify` fails, zero candidates are staged.
#[allow(clippy::too_many_arguments)]
#[allow(clippy::result_large_err)]
pub async fn assemble_chunk_zero<D, C, E, P, S, A>(
    request: &ChunkZeroRequest,
    directory: &D,
    cast_pass: &C,
    environment_pass: &E,
    prop_pass: &P,
    stager: &S,
    artifacts: &A,
) -> Result<ChunkZeroAssemblyReport, ChunkZeroError>
where
    D: DirectoryResolver,
    C: CastDesignPass,
    E: EnvironmentDesignPass,
    P: PropDesignPass,
    S: CandidatePromotionStager,
    A: ArtifactStore,
{
    request.validate()?;

    // 1. Resolve pinned entities, strictly inside this project.
    let mut pinned: BTreeMap<String, PinnedDirectoryEntry> = BTreeMap::new();
    for need in &request.required_entities {
        if let Some(entry) = directory.lookup_pinned(&request.project_id, &need.entity_id)? {
            if entry.project_id != request.project_id {
                return Err(ChunkZeroError::CrossProjectEntity {
                    entity_id: need.entity_id.clone(),
                    expected_project: request.project_id.clone(),
                    actual_project: entry.project_id.as_str().to_string(),
                });
            }
            if entry.entity_id != need.entity_id {
                return Err(ChunkZeroError::EntityIdConflict {
                    entity_id: need.entity_id.clone(),
                    reason: "directory resolver returned a different entity id".to_string(),
                });
            }
            if entry.category != need.category {
                return Err(ChunkZeroError::EntityIdConflict {
                    entity_id: need.entity_id.clone(),
                    reason: "pinned entity category does not match the outline need".to_string(),
                });
            }
            pinned.insert(entry.entity_id.clone(), entry);
        }
    }

    // 2. Run each design pass independently over its own scope.
    let cast_out = cast_pass.design_cast(&scoped_input(request, EntityCategory::Cast, &pinned))?;
    let env_out = environment_pass.design_environment(&scoped_input(
        request,
        EntityCategory::SetLocation,
        &pinned,
    ))?;
    let prop_out = prop_pass.design_prop(&scoped_input(request, EntityCategory::Prop, &pinned))?;

    // 3. Fail closed on any timed content in any pass output, and
    // reject any entity returned outside its design pass scope.
    for (output, kind) in [
        (&cast_out, DesignPassKind::Cast),
        (&env_out, DesignPassKind::Environment),
        (&prop_out, DesignPassKind::Prop),
    ] {
        output.validate_untimed()?;
        if let Some(declared) = output.pass {
            if declared != kind {
                return Err(invalid("design pass output declared the wrong pass kind"));
            }
        }
        let expected = kind.category();
        for entity in &output.entities {
            if entity.category != expected {
                return Err(ChunkZeroError::OutOfScopeEntity {
                    entity_id: entity.entity_id.clone(),
                    pass: kind,
                    expected,
                    actual: entity.category,
                });
            }
        }
    }

    // 4. Reconcile IDs across passes and against pinned entries.
    let required: BTreeMap<&str, &OutlineEntityNeed> = request
        .required_entities
        .iter()
        .map(|n| (n.entity_id.as_str(), n))
        .collect();
    let mut designed: BTreeMap<String, DesignedEntity> = BTreeMap::new();
    for output in [&cast_out, &env_out, &prop_out] {
        for entity in &output.entities {
            if entity.entity_id.trim().is_empty() {
                return Err(invalid("designed entity id is empty"));
            }
            if let Some(need) = required.get(entity.entity_id.as_str()) {
                if entity.category != need.category {
                    return Err(ChunkZeroError::EntityIdConflict {
                        entity_id: entity.entity_id.clone(),
                        reason: "designed entity category does not match the outline need"
                            .to_string(),
                    });
                }
            }
            if let Some(pinned_entry) = pinned.get(&entity.entity_id) {
                if pinned_entry.category != entity.category
                    || pinned_entry.content_hash != entity.content_hash
                {
                    return Err(ChunkZeroError::EntityIdConflict {
                        entity_id: entity.entity_id.clone(),
                        reason: "designed entity collides with a pinned entity".to_string(),
                    });
                }
                // Identical echo of a pinned entity: already resolved.
                continue;
            }
            if designed
                .insert(entity.entity_id.clone(), entity.clone())
                .is_some()
            {
                return Err(ChunkZeroError::EntityIdConflict {
                    entity_id: entity.entity_id.clone(),
                    reason: "duplicate entity id across design passes".to_string(),
                });
            }
        }
    }

    // 5. Every outline entity must resolve before timed work starts.
    for need in &request.required_entities {
        if !pinned.contains_key(&need.entity_id) && !designed.contains_key(&need.entity_id) {
            return Err(ChunkZeroError::UnresolvedEntity {
                entity_id: need.entity_id.clone(),
            });
        }
    }

    // 6. Precompute the deterministic proposal ids and build every
    // promotion candidate up front (never the directory), then
    // validate all candidate inputs before any staging happens, so a
    // malformed later candidate cannot leave earlier ones staged.
    let mut candidates: Vec<StagedProjectCandidate> = Vec::new();
    let mut staged_candidate_ids: BTreeMap<String, String> = BTreeMap::new();
    let mut seen_proposal_ids: BTreeSet<String> = BTreeSet::new();
    for entity in designed.values() {
        if !entity.promote_candidate
            || pinned.contains_key(&entity.entity_id)
            || !required.contains_key(entity.entity_id.as_str())
        {
            continue;
        }
        let proposal_id = staged_proposal_id(request, &entity.entity_id);
        if !seen_proposal_ids.insert(proposal_id.clone()) {
            return Err(ChunkZeroError::EntityIdConflict {
                entity_id: entity.entity_id.clone(),
                reason: "duplicate deterministic staged proposal id".to_string(),
            });
        }
        candidates.push(StagedProjectCandidate {
            proposal_id: proposal_id.clone(),
            project_id: request.project_id.clone(),
            short_id: request.short_id.clone(),
            run_id: request.run_id.clone(),
            entity_id: entity.entity_id.clone(),
            category: entity.category,
            title: entity.title.clone(),
            summary: entity.summary.clone(),
            content_hash: entity.content_hash.clone(),
            provenance_artifact_hash: entity.provenance_hash().clone(),
            expected_base_revision: None,
        });
        staged_candidate_ids.insert(entity.entity_id.clone(), proposal_id);
    }
    for candidate in &candidates {
        validate_staged_candidate(candidate)?;
    }

    // 7. Build the immutable bible anchored to untimed Chunk 0.
    let mut entities: BTreeMap<String, ResolvedBibleEntity> = BTreeMap::new();
    for need in &request.required_entities {
        let resolved = if let Some(entry) = pinned.get(&need.entity_id) {
            ResolvedBibleEntity {
                entity_id: entry.entity_id.clone(),
                category: entry.category,
                title: entry.title.clone(),
                content_hash: entry.content_hash.clone(),
                revision: Some(entry.revision),
                source: ResolvedSource::PinnedDirectory,
                run_local_override: false,
                staged_proposal_id: None,
            }
        } else {
            let entity = &designed[&need.entity_id];
            ResolvedBibleEntity {
                entity_id: entity.entity_id.clone(),
                category: entity.category,
                title: entity.title.clone(),
                content_hash: entity.content_hash.clone(),
                revision: None,
                source: ResolvedSource::RunLocalDesigned,
                run_local_override: true,
                staged_proposal_id: staged_candidate_ids.get(&entity.entity_id).cloned(),
            }
        };
        entities.insert(resolved.entity_id.clone(), resolved);
    }

    let setup_chunk = slate_domain::SetupChunk::untimed();
    setup_chunk.validate().map_err(ChunkZeroError::SetupTimed)?;
    let mut bible = ProductionBible {
        project_id: request.project_id.clone(),
        short_id: request.short_id.clone(),
        run_id: request.run_id.clone(),
        setup_chunk,
        entities,
        staged_candidate_ids: staged_candidate_ids.clone(),
        // Placeholder replaced below; canonical bytes exclude this field.
        content_hash: ContentHash::new(
            "0000000000000000000000000000000000000000000000000000000000000000".to_string(),
        )
        .map_err(|e| invalid(e.to_string()))?,
        artifact_ref: None,
    };
    bible.content_hash = bible.compute_hash()?;
    verify_ready_for_timed_work(&bible, &request.required_entities)?;

    // 8. Persist and verify the content-addressed bible artifact
    // BEFORE staging any promotion candidate, so a failed `put` or
    // `verify` leaves zero candidates staged.
    let bytes = bible.canonical_bytes();
    let artifact_ref = artifacts
        .put(PutArtifact {
            content: bytes,
            media_type: "text/plain".to_string(),
            grant: NewArtifactGrant {
                project_id: request.project_id.clone(),
                run_id: Some(request.run_id.clone()),
                producing_stage: request.producing_stage.clone(),
            },
        })
        .await?;
    if artifact_ref.hash != bible.content_hash {
        return Err(ChunkZeroError::BibleHashMismatch {
            expected: bible.content_hash.clone(),
            actual: artifact_ref.hash.clone(),
        });
    }
    artifacts.verify(&artifact_ref).await?;
    bible.artifact_ref = Some(artifact_ref.clone());

    // 9. Stage the prevalidated promotion candidates separately,
    // now that the bible recording their deterministic proposal ids
    // is persisted and verified. The stager must honour the
    // precomputed proposal id it was handed, or the bible would
    // point at a candidate that was never staged under that id.
    for candidate in &candidates {
        let proposal_id = stager.stage_candidate(candidate)?;
        if proposal_id.trim().is_empty() {
            return Err(ChunkZeroError::Staging {
                reason: "stager returned an empty proposal id".to_string(),
            });
        }
        if proposal_id != candidate.proposal_id {
            return Err(ChunkZeroError::Staging {
                reason: format!(
                    "stager returned proposal id {proposal_id} for entity {}, expected the precomputed {}",
                    candidate.entity_id, candidate.proposal_id
                ),
            });
        }
    }

    Ok(ChunkZeroAssemblyReport {
        bible,
        artifact_ref,
        pinned_entity_ids: pinned.keys().cloned().collect(),
        designed_entity_ids: designed.keys().cloned().collect(),
        staged_candidate_ids,
    })
}

#[cfg(test)]
mod tests {
    use super::staged_proposal_id_for;

    #[test]
    fn staged_proposal_ids_do_not_collide_on_delimiter_splits() {
        // Raw ":" concatenation would alias both pairs to "a:b:c".
        let left = staged_proposal_id_for("proj-1", "a:b", "c");
        let right = staged_proposal_id_for("proj-1", "a", "b:c");
        assert_ne!(left, right);
        assert!(left.starts_with("prop-c0-"));
        assert!(right.starts_with("prop-c0-"));
        // Deterministic: identical inputs reproduce identical ids.
        assert_eq!(left, staged_proposal_id_for("proj-1", "a:b", "c"));
        assert_eq!(right, staged_proposal_id_for("proj-1", "a", "b:c"));
    }
}
