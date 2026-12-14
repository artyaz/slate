//! SLA-81: one global story before any local dialogue.
//!
//! The story room runs the pinned Creative Director, the three
//! independent writers, and the Pitch Critic against one immutable
//! [`RunSkillSnapshot`], validates the single selected outline
//! fail-closed (exactly one premise and ending, no unsupported
//! explainer claims, beat order and duration budget, rejected
//! alternatives preserved), and persists one versioned, content-hashed
//! handoff that local chunk writers consume. Live ADK runs and offline
//! deterministic recorded replays share this exact orchestration,
//! validation, and persistence path through [`StoryRoomBackend`].

use crate::skill_proposals::RunSkillSnapshot;
use crate::versioned_registry::canonical_json_string;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use slate_domain::{ContentHash, PinnedSkillRef, ProjectId, RunId, ShortId};
use std::collections::{BTreeMap, BTreeSet, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Pinned built-in Creative Director skill.
pub const DIRECTOR_SKILL_ID: &str = "slate.creative-director";
/// Pinned built-in independent writer skills (writers-room strategies).
pub const WRITER_SKILL_IDS: [&str; 3] = [
    "slate.writer-narrative",
    "slate.writer-visual",
    "slate.writer-experimental",
];
/// Pinned built-in Pitch Critic skill.
pub const CRITIC_SKILL_ID: &str = "slate.pitch-critic";
/// Every skill the story room requires in the run snapshot, in run order.
pub const REQUIRED_STORY_SKILL_IDS: [&str; 5] = [
    DIRECTOR_SKILL_ID,
    WRITER_SKILL_IDS[0],
    WRITER_SKILL_IDS[1],
    WRITER_SKILL_IDS[2],
    CRITIC_SKILL_ID,
];
/// Hard product ceiling for one short, in seconds.
pub const MAX_DURATION_SECONDS: u32 = 300;
/// Maximum raw JSONL bytes accepted by [`StoryRoomStore`] import/export.
pub const MAX_STORY_ROOM_STORE_BYTES: usize = 2 * 1024 * 1024;
/// Maximum JSON nesting depth accepted by the duplicate-key scanner.
pub const MAX_STORY_ROOM_JSON_DEPTH: usize = 64;

/// Short format the story room develops.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShortFormat {
    NarrativeStory,
    Explainer,
}

impl ShortFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NarrativeStory => "narrative_story",
            Self::Explainer => "explainer",
        }
    }
}

/// One stage of the story-room pipeline.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum StoryRoomStage {
    CreativeDirector,
    IndependentWriters,
    PitchCritic,
}

impl StoryRoomStage {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::CreativeDirector => "creative_director",
            Self::IndependentWriters => "independent_writers",
            Self::PitchCritic => "pitch_critic",
        }
    }
}

/// Fail-closed story-room errors. A failed run produces no handoff.
#[derive(Debug)]
pub enum StoryRoomError {
    InvalidBrief {
        reason: String,
    },
    InvalidDirectorBrief {
        reason: String,
    },
    InvalidPitch {
        reason: String,
    },
    InvalidCritic {
        reason: String,
    },
    ProjectMismatch {
        snapshot_project_id: String,
        brief_project_id: String,
    },
    MissingPinnedSkill {
        skill_id: String,
    },
    UnsupportedClaim {
        claim_id: String,
        fact_id: Option<String>,
    },
    ContradictoryEnding {
        detail: String,
    },
    ConflictingNarrativeFact {
        detail: String,
    },
    UnknownNarrativeFact {
        fact_id: String,
    },
    DurationBudgetExceeded {
        total_seconds: u32,
        budget_seconds: u32,
    },
    InvalidBeatOrder {
        detail: String,
    },
    MissingRejectedAlternative {
        pitch_id: String,
    },
    DuplicatePitchId {
        pitch_id: String,
    },
    Backend {
        stage: StoryRoomStage,
        reason: String,
    },
    InvalidArtifact {
        reason: String,
    },
    DuplicateArtifact {
        detail: String,
    },
    VersionConflict {
        detail: String,
    },
    VersionExhausted {
        detail: String,
    },
    ArtifactNotFound {
        detail: String,
    },
    StoreIo {
        path: PathBuf,
        reason: String,
    },
    LockPoisoned,
}

impl std::fmt::Display for StoryRoomError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidBrief { reason } => write!(f, "invalid story brief: {reason}"),
            Self::InvalidDirectorBrief { reason } => {
                write!(f, "invalid director brief output: {reason}")
            }
            Self::InvalidPitch { reason } => write!(f, "invalid writer pitch: {reason}"),
            Self::InvalidCritic { reason } => write!(f, "invalid critic evaluation: {reason}"),
            Self::ProjectMismatch { snapshot_project_id, brief_project_id } => write!(
                f,
                "run snapshot belongs to project {snapshot_project_id}, brief is for {brief_project_id}"
            ),
            Self::MissingPinnedSkill { skill_id } => {
                write!(f, "required pinned skill missing from run snapshot: {skill_id}")
            }
            Self::UnsupportedClaim { claim_id, fact_id } => match fact_id {
                Some(fact_id) => write!(
                    f,
                    "claim {claim_id} cites unknown or unverified fact {fact_id}"
                ),
                None => write!(f, "claim {claim_id} has no fact citation"),
            },
            Self::ContradictoryEnding { detail } => {
                write!(f, "contradictory ending in global outline: {detail}")
            }
            Self::ConflictingNarrativeFact { detail } => {
                write!(f, "conflicting narrative fact in global outline: {detail}")
            }
            Self::UnknownNarrativeFact { fact_id } => {
                write!(f, "reference to unknown narrative fact {fact_id}")
            }
            Self::DurationBudgetExceeded { total_seconds, budget_seconds } => write!(
                f,
                "outline duration {total_seconds}s exceeds budget {budget_seconds}s"
            ),
            Self::InvalidBeatOrder { detail } => write!(f, "invalid beat order: {detail}"),
            Self::MissingRejectedAlternative { pitch_id } => {
                write!(f, "non-selected pitch {pitch_id} has no rejected alternative record")
            }
            Self::DuplicatePitchId { pitch_id } => write!(f, "duplicate pitch id: {pitch_id}"),
            Self::Backend { stage, reason } => {
                write!(f, "story-room backend failed at {}: {reason}", stage.as_str())
            }
            Self::InvalidArtifact { reason } => write!(f, "invalid story-room artifact: {reason}"),
            Self::DuplicateArtifact { detail } => write!(f, "duplicate story-room artifact: {detail}"),
            Self::VersionConflict { detail } => write!(f, "outline version conflict: {detail}"),
            Self::VersionExhausted { detail } => write!(f, "outline version exhausted: {detail}"),
            Self::ArtifactNotFound { detail } => write!(f, "story-room artifact not found: {detail}"),
            Self::StoreIo { path, reason } => write!(f, "cannot access {}: {reason}", path.display()),
            Self::LockPoisoned => write!(f, "story-room store lock poisoned"),
        }
    }
}
impl std::error::Error for StoryRoomError {}

fn invalid_brief<T>(reason: impl Into<String>) -> Result<T, StoryRoomError> {
    Err(StoryRoomError::InvalidBrief {
        reason: reason.into(),
    })
}

/// Serializable mirror of a pinned skill ref (domain types carry no serde).
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct PinnedSkillRefRecord {
    pub skill_id: String,
    pub version: String,
    pub content_hash: String,
}

impl PinnedSkillRefRecord {
    pub fn from_pinned(pinned: &PinnedSkillRef) -> Self {
        Self {
            skill_id: pinned.skill_id.clone(),
            version: pinned.version.clone(),
            content_hash: pinned.content_hash.as_str().to_string(),
        }
    }
    pub fn into_pinned(self) -> Result<PinnedSkillRef, StoryRoomError> {
        Ok(PinnedSkillRef {
            skill_id: self.skill_id,
            version: self.version,
            content_hash: ContentHash::new(self.content_hash).map_err(|e| {
                StoryRoomError::InvalidArtifact {
                    reason: format!("bad content hash: {e}"),
                }
            })?,
        })
    }
}

fn has_forbidden_separator(s: &str) -> bool {
    s.chars()
        .any(|c| c == '\u{2028}' || c == '\u{2029}' || (c.is_control() && c != '\n' && c != '\t'))
}

fn check_text(
    value: &str,
    field: &'static str,
    map: impl Fn(String) -> StoryRoomError,
) -> Result<(), StoryRoomError> {
    if value.trim().is_empty() {
        return Err(map(format!("{field} must be non-empty")));
    }
    if has_forbidden_separator(value) {
        return Err(map(format!(
            "{field} contains a Unicode line/paragraph separator or control character"
        )));
    }
    if value.len() > 16 * 1024 {
        return Err(map(format!("{field} exceeds 16384 bytes")));
    }
    Ok(())
}

fn normalize_text(s: &str) -> String {
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// One verified source fact an explainer claim may cite.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerifiedFact {
    pub fact_id: String,
    pub statement: String,
}

/// Project-scoped input to one story-room run.
#[derive(Clone, Debug)]
pub struct StoryBrief {
    pub project_id: ProjectId,
    pub short_id: ShortId,
    pub run_id: RunId,
    pub format: ShortFormat,
    pub premise: String,
    pub audience: String,
    pub duration_budget_seconds: u32,
    pub fps: u32,
    pub canon_refs: Vec<String>,
    pub verified_facts: Vec<VerifiedFact>,
}

impl StoryBrief {
    pub fn validate(&self) -> Result<(), StoryRoomError> {
        check_text(&self.premise, "premise", |r| StoryRoomError::InvalidBrief {
            reason: r,
        })?;
        check_text(&self.audience, "audience", |r| {
            StoryRoomError::InvalidBrief { reason: r }
        })?;
        if self.duration_budget_seconds == 0 || self.duration_budget_seconds > MAX_DURATION_SECONDS
        {
            return invalid_brief(format!(
                "duration_budget_seconds {} outside 1..={MAX_DURATION_SECONDS}",
                self.duration_budget_seconds
            ));
        }
        if self.fps == 0 {
            return invalid_brief("fps must be positive");
        }
        let mut seen: HashSet<&str> = HashSet::new();
        for fact in &self.verified_facts {
            check_text(&fact.fact_id, "verified fact_id", |r| {
                StoryRoomError::InvalidBrief { reason: r }
            })?;
            check_text(&fact.statement, "verified fact statement", |r| {
                StoryRoomError::InvalidBrief { reason: r }
            })?;
            if fact.fact_id.contains('\n') {
                return invalid_brief("verified fact_id must be single-line");
            }
            if !seen.insert(fact.fact_id.as_str()) {
                return invalid_brief(format!("duplicate verified fact_id {}", fact.fact_id));
            }
        }
        if self.format == ShortFormat::Explainer && self.verified_facts.is_empty() {
            return invalid_brief("explainer brief requires at least one verified fact");
        }
        for canon_ref in &self.canon_refs {
            check_text(canon_ref, "canon_ref", |r| StoryRoomError::InvalidBrief {
                reason: r,
            })?;
        }
        Ok(())
    }
    pub fn verified_fact_ids(&self) -> HashSet<&str> {
        self.verified_facts
            .iter()
            .map(|f| f.fact_id.as_str())
            .collect()
    }
}

/// Creative Director output: normalized constraints for the writers.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DirectorBriefOutput {
    pub intent: String,
    pub premise_constraints: Vec<String>,
    pub duration_budget_seconds: u32,
    pub recurring_cast: Vec<String>,
    pub verified_facts: Vec<VerifiedFact>,
}

/// One narrative fact inside a pitch or the selected outline. Two facts
/// sharing a `key` must agree; a fact whose `contradicts_fact_id` names
/// another fact in the same outline is self-contradictory.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NarrativeFact {
    pub fact_id: String,
    pub key: String,
    pub statement: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contradicts_fact_id: Option<String>,
}

/// One factual claim and its evidence citation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaimCitation {
    pub claim_id: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fact_id: Option<String>,
}

/// One ordered beat of a pitch or the selected outline.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutlineBeat {
    pub beat_id: String,
    pub order: u32,
    pub summary: String,
    pub duration_seconds: u32,
    pub outcome: String,
    #[serde(default)]
    pub fact_ids: Vec<String>,
    #[serde(default)]
    pub claims: Vec<ClaimCitation>,
}

/// One independent writer's candidate pitch. Writers never see peers.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WriterPitch {
    pub pitch_id: String,
    pub writer_skill_ref: PinnedSkillRefRecord,
    pub premise: String,
    pub summary: String,
    pub beats: Vec<OutlineBeat>,
    pub beat_order: Vec<String>,
    pub narrative_facts: Vec<NarrativeFact>,
    pub recurring_cast: Vec<String>,
    pub ending: String,
    #[serde(default)]
    pub alternate_endings: Vec<String>,
    pub duration_seconds: u32,
    #[serde(default)]
    pub claims: Vec<ClaimCitation>,
}

impl WriterPitch {
    pub fn derived_beat_order(&self) -> Vec<String> {
        let mut beats: Vec<&OutlineBeat> = self.beats.iter().collect();
        beats.sort_by_key(|b| b.order);
        beats.iter().map(|b| b.beat_id.clone()).collect()
    }
    pub fn beat_duration_total(&self) -> Option<u32> {
        self.beats
            .iter()
            .try_fold(0u32, |acc, b| acc.checked_add(b.duration_seconds))
    }
}

/// Per-pitch critic scores on the rubric's integer 1..=5 scale.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CriticScore {
    pub clarity: u8,
    pub originality: u8,
    pub visual_storytelling: u8,
    pub feasibility: u8,
    pub continuity: u8,
    pub weighted_total: f64,
}

impl CriticScore {
    pub fn validate(&self, pitch_id: &str) -> Result<(), StoryRoomError> {
        let dims = [
            ("clarity", self.clarity),
            ("originality", self.originality),
            ("visual_storytelling", self.visual_storytelling),
            ("feasibility", self.feasibility),
            ("continuity", self.continuity),
        ];
        for (name, value) in dims {
            if !(1..=5).contains(&value) {
                return Err(StoryRoomError::InvalidCritic {
                    reason: format!("pitch {pitch_id} score {name}={value} outside 1..=5"),
                });
            }
        }
        if !self.weighted_total.is_finite() || !(0.0..=5.0).contains(&self.weighted_total) {
            return Err(StoryRoomError::InvalidCritic {
                reason: format!(
                    "pitch {pitch_id} weighted_total {} is not finite or outside 0..=5",
                    self.weighted_total
                ),
            });
        }
        Ok(())
    }
}

/// Pitch Critic output: exactly one selected pitch plus rejections.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CriticEvaluation {
    pub selected_pitch_id: String,
    pub rationale: String,
    #[serde(default)]
    pub scores: BTreeMap<String, CriticScore>,
    #[serde(default)]
    pub rejection_reasons: BTreeMap<String, String>,
    #[serde(default)]
    pub unsupported_claim_ids: Vec<String>,
    #[serde(default)]
    pub flagged_contradictions: Vec<String>,
}

/// One preserved non-winning pitch and why it was rejected.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RejectedAlternative {
    pub pitch_id: String,
    pub writer_skill_ref: PinnedSkillRefRecord,
    pub summary: String,
    pub rejection_reason: String,
}

/// The single selected, versioned global outline handed to local writers.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct VersionedGlobalOutline {
    pub outline_version: u64,
    pub project_id: String,
    pub short_id: String,
    pub run_id: String,
    pub format: ShortFormat,
    pub selected_pitch_id: String,
    pub premise: String,
    pub beats: Vec<OutlineBeat>,
    pub beat_order: Vec<String>,
    pub narrative_facts: Vec<NarrativeFact>,
    pub recurring_cast: Vec<String>,
    pub ending: String,
    pub duration_seconds: u32,
    pub duration_budget_seconds: u32,
    #[serde(default)]
    pub claims: Vec<ClaimCitation>,
    pub pinned_skill_refs: Vec<PinnedSkillRefRecord>,
    pub content_hash: String,
}

impl VersionedGlobalOutline {
    pub fn compute_content_hash(&self) -> String {
        canonical_content_hash(self, "content_hash")
    }
    pub fn finalize_content_hash(&mut self) {
        self.content_hash = self.compute_content_hash();
    }
    pub fn final_beat(&self) -> Option<&OutlineBeat> {
        self.beats.iter().max_by_key(|b| b.order)
    }
}

/// Immutable handoff: exactly one versioned outline for local writers.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LocalWriterOutlineHandoff {
    pub project_id: String,
    pub short_id: String,
    pub run_id: String,
    pub outline_version: u64,
    pub content_hash: String,
    pub outline: VersionedGlobalOutline,
}

impl LocalWriterOutlineHandoff {
    /// Local writers receive this one outline and nothing else.
    pub fn outlines(&self) -> [&VersionedGlobalOutline; 1] {
        [&self.outline]
    }
    pub fn ending(&self) -> &str {
        &self.outline.ending
    }
}

/// Full persisted story-room result for one run.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StoryRoomArtifact {
    pub project_id: String,
    pub short_id: String,
    pub run_id: String,
    pub format: ShortFormat,
    pub director: DirectorBriefOutput,
    pub critic: CriticEvaluation,
    pub outline: VersionedGlobalOutline,
    pub rejected_alternatives: Vec<RejectedAlternative>,
    pub pinned_skill_refs: Vec<PinnedSkillRefRecord>,
    pub content_hash: String,
}

impl StoryRoomArtifact {
    pub fn compute_content_hash(&self) -> String {
        canonical_content_hash(self, "content_hash")
    }
    pub fn finalize_content_hash(&mut self) {
        self.content_hash = self.compute_content_hash();
    }
    pub fn handoff(&self) -> LocalWriterOutlineHandoff {
        LocalWriterOutlineHandoff {
            project_id: self.project_id.clone(),
            short_id: self.short_id.clone(),
            run_id: self.run_id.clone(),
            outline_version: self.outline.outline_version,
            content_hash: self.outline.content_hash.clone(),
            outline: self.outline.clone(),
        }
    }
}

fn canonical_content_hash<T: Serialize>(value: &T, omit_field: &str) -> String {
    let mut json = serde_json::to_value(value).unwrap_or(serde_json::Value::Null);
    if let serde_json::Value::Object(map) = &mut json {
        map.remove(omit_field);
    }
    let canonical = canonical_json_string(&json);
    let digest = Sha256::digest(canonical.as_bytes());
    format!(
        "sha256:{}",
        digest
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    )
}

/// One role invocation: exact pinned skill plus its scoped prompt.
#[derive(Clone, Debug)]
pub struct StoryRoleRequest {
    pub stage: StoryRoomStage,
    pub project_id: String,
    pub short_id: String,
    pub run_id: String,
    pub skill_ref: PinnedSkillRefRecord,
    pub skill_instructions: String,
    pub prompt: String,
}

/// Typed role response; the variant must match the requested stage.
#[derive(Clone, Debug)]
pub enum StoryRoleResponse {
    Director(DirectorBriefOutput),
    Writer(WriterPitch),
    Critic(CriticEvaluation),
}

/// Role backend shared by live ADK runs and recorded replays alike.
pub trait StoryRoomBackend {
    fn run_role(&mut self, request: StoryRoleRequest) -> Result<StoryRoleResponse, StoryRoomError>;
}

/// Deterministic offline backend replaying recorded responses in order.
///
/// Every request is recorded so tests can prove writer isolation: a
/// writer prompt is built only from the brief and director output and
/// contains no sibling pitch id, premise, or summary.
#[derive(Debug, Default)]
pub struct RecordedStoryRoomBackend {
    queues: BTreeMap<(StoryRoomStage, String), VecDeque<StoryRoleResponse>>,
    requests: Vec<StoryRoleRequest>,
}

impl RecordedStoryRoomBackend {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn queue(
        &mut self,
        stage: StoryRoomStage,
        skill_id: &str,
        response: StoryRoleResponse,
    ) -> &mut Self {
        self.queues
            .entry((stage, skill_id.to_string()))
            .or_default()
            .push_back(response);
        self
    }
    pub fn with_director(&mut self, output: DirectorBriefOutput) -> &mut Self {
        self.queue(
            StoryRoomStage::CreativeDirector,
            DIRECTOR_SKILL_ID,
            StoryRoleResponse::Director(output),
        )
    }
    pub fn with_writer(&mut self, skill_id: &str, pitch: WriterPitch) -> &mut Self {
        self.queue(
            StoryRoomStage::IndependentWriters,
            skill_id,
            StoryRoleResponse::Writer(pitch),
        )
    }
    pub fn with_critic(&mut self, evaluation: CriticEvaluation) -> &mut Self {
        self.queue(
            StoryRoomStage::PitchCritic,
            CRITIC_SKILL_ID,
            StoryRoleResponse::Critic(evaluation),
        )
    }
    pub fn requests(&self) -> &[StoryRoleRequest] {
        &self.requests
    }
    pub fn requests_for(&self, stage: StoryRoomStage, skill_id: &str) -> Vec<&StoryRoleRequest> {
        self.requests
            .iter()
            .filter(|r| r.stage == stage && r.skill_ref.skill_id == skill_id)
            .collect()
    }
}

impl StoryRoomBackend for RecordedStoryRoomBackend {
    fn run_role(&mut self, request: StoryRoleRequest) -> Result<StoryRoleResponse, StoryRoomError> {
        let key = (request.stage, request.skill_ref.skill_id.clone());
        self.requests.push(request.clone());
        let queue = self
            .queues
            .get_mut(&key)
            .filter(|q| !q.is_empty())
            .ok_or_else(|| StoryRoomError::Backend {
                stage: request.stage,
                reason: format!(
                    "no recorded response for skill {} at stage {}",
                    request.skill_ref.skill_id,
                    request.stage.as_str()
                ),
            })?;
        let response = queue.pop_front().expect("queue checked non-empty");
        let matches = matches!(
            (request.stage, &response),
            (
                StoryRoomStage::CreativeDirector,
                StoryRoleResponse::Director(_)
            ) | (
                StoryRoomStage::IndependentWriters,
                StoryRoleResponse::Writer(_)
            ) | (StoryRoomStage::PitchCritic, StoryRoleResponse::Critic(_))
        );
        if !matches {
            return Err(StoryRoomError::Backend {
                stage: request.stage,
                reason: "recorded response variant does not match requested stage".to_string(),
            });
        }
        Ok(response)
    }
}

fn director_prompt(brief: &StoryBrief) -> String {
    format!(
        "You are the Creative Director for project {project} short {short} run {run}.\n\
         Format: {format}\nPremise: {premise}\nAudience: {audience}\n\
         Duration budget: {budget} seconds (hard ceiling {max} seconds)\nFPS: {fps}\n\
         Canon refs: {canon}\nVerified facts: {facts}\n\
         Produce normalized premise constraints, the duration budget, recurring cast pins, \
         and (for explainer) the allowed verified facts. Data only; no tools.",
        project = brief.project_id,
        short = brief.short_id,
        run = brief.run_id,
        format = brief.format.as_str(),
        premise = brief.premise,
        audience = brief.audience,
        budget = brief.duration_budget_seconds,
        max = MAX_DURATION_SECONDS,
        fps = brief.fps,
        canon = brief.canon_refs.join(", "),
        facts = brief
            .verified_facts
            .iter()
            .map(|f| format!("{}: {}", f.fact_id, f.statement))
            .collect::<Vec<_>>()
            .join("; "),
    )
}

fn writer_prompt(
    brief: &StoryBrief,
    director: &DirectorBriefOutput,
    writer_skill_id: &str,
) -> String {
    let effective_budget = director
        .duration_budget_seconds
        .min(brief.duration_budget_seconds);
    format!(
        "You are writer {writer} for project {project} short {short} run {run}, working in isolation. \
         You receive only the approved brief below; no other writer's pitch exists for you.\n\
         Format: {format}\nPremise: {premise}\nAudience: {audience}\n\
         Director intent: {intent}\nDirector constraints: {constraints}\n\
         Recurring cast pins: {cast}\nDuration budget: {budget} seconds (hard ceiling {max})\n\
         Verified facts: {facts}\nCanon refs: {canon}\n\
         Submit exactly one pitch with ordered beats, narrative facts, recurring cast, \
         one singular ending, total duration within budget, and cited claims for explainer facts.",
        writer = writer_skill_id,
        project = brief.project_id,
        short = brief.short_id,
        run = brief.run_id,
        format = brief.format.as_str(),
        premise = brief.premise,
        audience = brief.audience,
        intent = director.intent,
        constraints = director.premise_constraints.join("; "),
        cast = director.recurring_cast.join(", "),
        budget = effective_budget,
        max = MAX_DURATION_SECONDS,
        facts = brief
            .verified_facts
            .iter()
            .map(|f| format!("{}: {}", f.fact_id, f.statement))
            .collect::<Vec<_>>()
            .join("; "),
        canon = brief.canon_refs.join(", "),
    )
}

fn critic_prompt(brief: &StoryBrief, pitches: &[WriterPitch]) -> String {
    let mut rendered = String::new();
    for pitch in pitches {
        rendered.push_str(&format!(
            "- pitch {}: premise={} ending={} duration={}s cast={}\n",
            pitch.pitch_id,
            pitch.premise,
            pitch.ending,
            pitch.duration_seconds,
            pitch.recurring_cast.join(", ")
        ));
        for beat in &pitch.beats {
            rendered.push_str(&format!(
                "  beat {} (order {}): {} -> {}\n",
                beat.beat_id, beat.order, beat.summary, beat.outcome
            ));
        }
        for claim in pitch
            .claims
            .iter()
            .chain(pitch.beats.iter().flat_map(|b| &b.claims))
        {
            rendered.push_str(&format!(
                "  claim {} fact={:?}: {}\n",
                claim.claim_id, claim.fact_id, claim.text
            ));
        }
    }
    format!(
        "You are the Pitch Critic for project {project} short {short} run {run}. \
         Writer identity is stripped; pitch IDs are blind labels. Select exactly one pitch.\n\
         Format: {format}\nPremise: {premise}\nDuration budget: {budget} seconds\n\
         Verified facts: {facts}\nCandidates:\n{rendered}",
        project = brief.project_id,
        short = brief.short_id,
        run = brief.run_id,
        format = brief.format.as_str(),
        premise = brief.premise,
        budget = brief.duration_budget_seconds,
        facts = brief
            .verified_facts
            .iter()
            .map(|f| format!("{}: {}", f.fact_id, f.statement))
            .collect::<Vec<_>>()
            .join("; "),
        rendered = rendered,
    )
}

fn invalid_pitch<T>(reason: impl Into<String>) -> Result<T, StoryRoomError> {
    Err(StoryRoomError::InvalidPitch {
        reason: reason.into(),
    })
}
fn invalid_critic<T>(reason: impl Into<String>) -> Result<T, StoryRoomError> {
    Err(StoryRoomError::InvalidCritic {
        reason: reason.into(),
    })
}
fn invalid_director<T>(reason: impl Into<String>) -> Result<T, StoryRoomError> {
    Err(StoryRoomError::InvalidDirectorBrief {
        reason: reason.into(),
    })
}

fn check_beat_structure(
    beats: &[OutlineBeat],
    beat_order: &[String],
) -> Result<u32, StoryRoomError> {
    if beats.is_empty() {
        return Err(StoryRoomError::InvalidBeatOrder {
            detail: "outline has no beats".into(),
        });
    }
    let mut orders: Vec<u32> = beats.iter().map(|b| b.order).collect();
    orders.sort_unstable();
    let expected: Vec<u32> = (1..=beats.len() as u32).collect();
    if orders != expected {
        return Err(StoryRoomError::InvalidBeatOrder {
            detail: format!("beat orders {orders:?} are not exactly 1..={}", beats.len()),
        });
    }
    let mut ids: HashSet<&str> = HashSet::new();
    let mut total: u32 = 0;
    for beat in beats {
        check_text(&beat.beat_id, "beat_id", |r| StoryRoomError::InvalidPitch {
            reason: r,
        })?;
        if beat.beat_id.contains('\n') {
            return Err(StoryRoomError::InvalidBeatOrder {
                detail: format!("beat_id {} must be single-line", beat.beat_id),
            });
        }
        if !ids.insert(beat.beat_id.as_str()) {
            return Err(StoryRoomError::InvalidBeatOrder {
                detail: format!("duplicate beat_id {}", beat.beat_id),
            });
        }
        check_text(&beat.summary, "beat summary", |r| {
            StoryRoomError::InvalidPitch { reason: r }
        })?;
        check_text(&beat.outcome, "beat outcome", |r| {
            StoryRoomError::InvalidPitch { reason: r }
        })?;
        if beat.duration_seconds == 0 {
            return invalid_pitch(format!("beat {} has zero duration", beat.beat_id));
        }
        total = total.checked_add(beat.duration_seconds).ok_or_else(|| {
            StoryRoomError::InvalidBeatOrder {
                detail: "beat durations overflow u32".into(),
            }
        })?;
        for claim in &beat.claims {
            check_claim_shape(claim)?;
        }
    }
    let mut sorted: Vec<&OutlineBeat> = beats.iter().collect();
    sorted.sort_by_key(|b| b.order);
    let derived: Vec<String> = sorted.iter().map(|b| b.beat_id.clone()).collect();
    if derived.as_slice() != beat_order {
        return Err(StoryRoomError::InvalidBeatOrder {
            detail: format!(
                "beat_order {beat_order:?} does not match beat order fields {derived:?}"
            ),
        });
    }
    Ok(total)
}

fn check_claim_shape(claim: &ClaimCitation) -> Result<(), StoryRoomError> {
    check_text(&claim.claim_id, "claim_id", |r| {
        StoryRoomError::InvalidPitch { reason: r }
    })?;
    check_text(&claim.text, "claim text", |r| {
        StoryRoomError::InvalidPitch { reason: r }
    })?;
    // Claims are single-line: identifiers and claim text must not span
    // lines (check_text already rejects other control characters).
    if claim.claim_id.contains('\n') || claim.claim_id.contains('\r') {
        return invalid_pitch("claim_id must be single-line");
    }
    if claim.text.contains('\n') || claim.text.contains('\r') {
        return invalid_pitch("claim text must be single-line");
    }
    if let Some(fact_id) = &claim.fact_id {
        check_text(fact_id, "claim fact_id", |r| StoryRoomError::InvalidPitch {
            reason: r,
        })?;
        if fact_id.contains('\n') || fact_id.contains('\r') {
            return invalid_pitch("claim fact_id must be single-line");
        }
    }
    Ok(())
}

fn check_cast(cast: &[String]) -> Result<(), StoryRoomError> {
    let mut seen: HashSet<&str> = HashSet::new();
    for member in cast {
        check_text(member, "cast member", |r| StoryRoomError::InvalidPitch {
            reason: r,
        })?;
        if !seen.insert(member.as_str()) {
            return invalid_pitch(format!("duplicate recurring cast member {member}"));
        }
    }
    Ok(())
}

fn check_facts_shape(facts: &[NarrativeFact]) -> Result<(), StoryRoomError> {
    let mut ids: HashSet<&str> = HashSet::new();
    for fact in facts {
        check_text(&fact.fact_id, "fact_id", |r| StoryRoomError::InvalidPitch {
            reason: r,
        })?;
        check_text(&fact.key, "fact key", |r| StoryRoomError::InvalidPitch {
            reason: r,
        })?;
        check_text(&fact.statement, "fact statement", |r| {
            StoryRoomError::InvalidPitch { reason: r }
        })?;
        if !ids.insert(fact.fact_id.as_str()) {
            return Err(StoryRoomError::ConflictingNarrativeFact {
                detail: format!("duplicate narrative fact_id {}", fact.fact_id),
            });
        }
    }
    Ok(())
}

/// Structural validation every writer pitch must pass before the critic
/// runs: identity, beat order, duration arithmetic, and text hygiene.
/// Semantic checks (unsupported claims, contradictions) are fail-closed
/// on the selected outline by [`validate_global_outline`].
pub fn validate_writer_pitch(
    pitch: &WriterPitch,
    expected_skill_id: &str,
) -> Result<(), StoryRoomError> {
    check_text(&pitch.pitch_id, "pitch_id", |r| {
        StoryRoomError::InvalidPitch { reason: r }
    })?;
    if pitch.pitch_id.contains('\n') {
        return invalid_pitch("pitch_id must be single-line");
    }
    if pitch.writer_skill_ref.skill_id != expected_skill_id {
        return invalid_pitch(format!(
            "pitch {} was produced by {} but submitted as {expected_skill_id}",
            pitch.pitch_id, pitch.writer_skill_ref.skill_id
        ));
    }
    check_text(&pitch.premise, "pitch premise", |r| {
        StoryRoomError::InvalidPitch { reason: r }
    })?;
    check_text(&pitch.summary, "pitch summary", |r| {
        StoryRoomError::InvalidPitch { reason: r }
    })?;
    check_text(&pitch.ending, "pitch ending", |r| {
        StoryRoomError::InvalidPitch { reason: r }
    })?;
    if pitch.ending.contains('\n') || pitch.ending.contains('\r') {
        return invalid_pitch("pitch ending must be a single line");
    }
    for alt in &pitch.alternate_endings {
        check_text(alt, "alternate ending", |r| StoryRoomError::InvalidPitch {
            reason: r,
        })?;
    }
    check_beat_structure(&pitch.beats, &pitch.beat_order)?;
    let total = pitch
        .beat_duration_total()
        .ok_or_else(|| StoryRoomError::InvalidPitch {
            reason: format!("pitch {} beat durations overflow u32", pitch.pitch_id),
        })?;
    if total != pitch.duration_seconds {
        return invalid_pitch(format!(
            "pitch {} duration_seconds {} does not equal beat total {total}",
            pitch.pitch_id, pitch.duration_seconds
        ));
    }
    check_facts_shape(&pitch.narrative_facts)?;
    check_cast(&pitch.recurring_cast)?;
    for claim in &pitch.claims {
        check_claim_shape(claim)?;
    }
    Ok(())
}

fn validate_director_output(
    brief: &StoryBrief,
    director: &DirectorBriefOutput,
) -> Result<StoryBrief, StoryRoomError> {
    check_text(&director.intent, "director intent", |r| {
        StoryRoomError::InvalidDirectorBrief { reason: r }
    })?;
    if director.duration_budget_seconds == 0
        || director.duration_budget_seconds > MAX_DURATION_SECONDS
        || director.duration_budget_seconds > brief.duration_budget_seconds
    {
        return invalid_director(format!(
            "director duration budget {} exceeds brief budget {} or the {MAX_DURATION_SECONDS}s ceiling",
            director.duration_budget_seconds, brief.duration_budget_seconds
        ));
    }
    for constraint in &director.premise_constraints {
        check_text(constraint, "director constraint", |r| {
            StoryRoomError::InvalidDirectorBrief { reason: r }
        })?;
    }
    check_cast(&director.recurring_cast).map_err(|_| StoryRoomError::InvalidDirectorBrief {
        reason: "director recurring cast has empty or duplicate members".into(),
    })?;
    // Verified explainer evidence comes strictly from the caller-supplied
    // brief. The director may only echo brief facts verbatim; it can never
    // invent or alter a verified fact. Unknown or altered director facts
    // are rejected and never merged into the effective brief.
    let mut effective = brief.clone();
    effective.duration_budget_seconds = director
        .duration_budget_seconds
        .min(brief.duration_budget_seconds);
    let by_id: BTreeMap<&str, &str> = brief
        .verified_facts
        .iter()
        .map(|f| (f.fact_id.as_str(), f.statement.as_str()))
        .collect();
    for fact in &director.verified_facts {
        check_text(&fact.fact_id, "director fact_id", |r| {
            StoryRoomError::InvalidDirectorBrief { reason: r }
        })?;
        check_text(&fact.statement, "director fact statement", |r| {
            StoryRoomError::InvalidDirectorBrief { reason: r }
        })?;
        match by_id.get(fact.fact_id.as_str()) {
            Some(existing) if *existing != fact.statement => {
                return Err(StoryRoomError::ConflictingNarrativeFact {
                    detail: format!(
                        "director redefines verified fact {} with a different statement",
                        fact.fact_id
                    ),
                });
            }
            Some(_) => {}
            None => {
                return Err(StoryRoomError::InvalidDirectorBrief {
                    reason: format!(
                        "director invented verified fact {} that is not in the brief; \
                         verified facts must come from the caller-supplied brief",
                        fact.fact_id
                    ),
                });
            }
        }
    }
    Ok(effective)
}

fn check_claim_support(
    claim: &ClaimCitation,
    format: ShortFormat,
    verified_ids: &HashSet<&str>,
    narrative_fact_ids: &HashSet<&str>,
) -> Result<(), StoryRoomError> {
    match format {
        ShortFormat::Explainer => match &claim.fact_id {
            Some(fact_id) if verified_ids.contains(fact_id.as_str()) => Ok(()),
            other => Err(StoryRoomError::UnsupportedClaim {
                claim_id: claim.claim_id.clone(),
                fact_id: other.clone(),
            }),
        },
        ShortFormat::NarrativeStory => match &claim.fact_id {
            None => Ok(()),
            Some(fact_id)
                if verified_ids.contains(fact_id.as_str())
                    || narrative_fact_ids.contains(fact_id.as_str()) =>
            {
                Ok(())
            }
            Some(fact_id) => Err(StoryRoomError::UnsupportedClaim {
                claim_id: claim.claim_id.clone(),
                fact_id: Some(fact_id.clone()),
            }),
        },
    }
}

/// Fail-closed validator for the single selected global outline:
///
/// - exactly one premise and one ending (the ending must equal the
///   final beat's outcome, normalized);
/// - no conflicting narrative facts (same key with different
///   statements, duplicate ids, or an explicit `contradicts_fact_id`
///   naming a fact present in the same outline);
/// - every explainer claim cites a verified fact from the brief;
/// - strictly ordered unique beats within the brief budget and the
///   300-second ceiling, with checked duration arithmetic;
/// - all five pinned skill refs present and the content hash intact.
pub fn validate_global_outline(
    brief: &StoryBrief,
    outline: &VersionedGlobalOutline,
) -> Result<(), StoryRoomError> {
    brief.validate()?;
    if outline.outline_version == u64::MAX {
        return Err(StoryRoomError::VersionExhausted {
            detail: "outline_version u64::MAX leaves no successor version".into(),
        });
    }
    if outline.project_id != brief.project_id.as_str()
        || outline.short_id != brief.short_id.as_str()
        || outline.run_id != brief.run_id.as_str()
    {
        return Err(StoryRoomError::InvalidArtifact {
            reason: format!(
                "outline scope {}:{}/{} does not match brief {}:{}/{}",
                outline.project_id,
                outline.short_id,
                outline.run_id,
                brief.project_id,
                brief.short_id,
                brief.run_id
            ),
        });
    }
    if outline.format != brief.format {
        return Err(StoryRoomError::InvalidArtifact {
            reason: "outline format does not match brief format".into(),
        });
    }
    if outline.content_hash.is_empty() || outline.content_hash != outline.compute_content_hash() {
        return Err(StoryRoomError::InvalidArtifact {
            reason: "outline content_hash does not match recomputed canonical hash".into(),
        });
    }
    let pinned_ids: BTreeSet<&str> = outline
        .pinned_skill_refs
        .iter()
        .map(|r| r.skill_id.as_str())
        .collect();
    for required in REQUIRED_STORY_SKILL_IDS {
        if !pinned_ids.contains(required) {
            return Err(StoryRoomError::MissingPinnedSkill {
                skill_id: required.to_string(),
            });
        }
    }
    if outline.pinned_skill_refs.len() != REQUIRED_STORY_SKILL_IDS.len() {
        return Err(StoryRoomError::InvalidArtifact {
            reason: "outline pinned_skill_refs must contain exactly the five story-room skills"
                .into(),
        });
    }
    check_text(&outline.premise, "outline premise", |r| {
        StoryRoomError::InvalidArtifact { reason: r }
    })?;
    check_text(&outline.selected_pitch_id, "selected_pitch_id", |r| {
        StoryRoomError::InvalidArtifact { reason: r }
    })?;
    check_cast(&outline.recurring_cast).map_err(|_| StoryRoomError::InvalidArtifact {
        reason: "outline recurring cast has empty or duplicate members".into(),
    })?;
    check_facts_shape(&outline.narrative_facts)?;
    let total = check_beat_structure(&outline.beats, &outline.beat_order)?;
    if outline.duration_seconds != total {
        return Err(StoryRoomError::InvalidArtifact {
            reason: format!(
                "outline duration_seconds {} does not equal beat total {total}",
                outline.duration_seconds
            ),
        });
    }
    let budget = brief.duration_budget_seconds.min(MAX_DURATION_SECONDS);
    if total > budget {
        return Err(StoryRoomError::DurationBudgetExceeded {
            total_seconds: total,
            budget_seconds: budget,
        });
    }
    if outline.duration_budget_seconds != brief.duration_budget_seconds {
        return Err(StoryRoomError::InvalidArtifact {
            reason: format!(
                "outline duration_budget_seconds {} does not match brief budget {}",
                outline.duration_budget_seconds, brief.duration_budget_seconds
            ),
        });
    }
    // Exactly one ending: singular, single-line, and equal to the
    // outcome the final beat actually delivers.
    check_text(&outline.ending, "outline ending", |r| {
        StoryRoomError::ContradictoryEnding { detail: r }
    })?;
    if outline.ending.contains('\n') || outline.ending.contains('\r') {
        return Err(StoryRoomError::ContradictoryEnding {
            detail: "ending must be a single line (one ending, not several)".into(),
        });
    }
    let final_beat = outline.final_beat().expect("beats non-empty checked above");
    if normalize_text(&outline.ending) != normalize_text(&final_beat.outcome) {
        return Err(StoryRoomError::ContradictoryEnding {
            detail: format!(
                "ending {:?} contradicts final beat {} outcome {:?}",
                outline.ending, final_beat.beat_id, final_beat.outcome
            ),
        });
    }
    // Conflicting narrative facts across the whole outline.
    let fact_ids: HashSet<&str> = outline
        .narrative_facts
        .iter()
        .map(|f| f.fact_id.as_str())
        .collect();
    let mut by_key: BTreeMap<&str, &str> = BTreeMap::new();
    for fact in &outline.narrative_facts {
        if let Some(previous) = by_key.get(fact.key.as_str()) {
            if *previous != fact.statement {
                return Err(StoryRoomError::ConflictingNarrativeFact {
                    detail: format!(
                        "fact key {} has conflicting statements {:?} and {:?}",
                        fact.key, previous, fact.statement
                    ),
                });
            }
        } else {
            by_key.insert(fact.key.as_str(), fact.statement.as_str());
        }
        if let Some(target) = &fact.contradicts_fact_id {
            if fact_ids.contains(target.as_str()) {
                return Err(StoryRoomError::ConflictingNarrativeFact {
                    detail: format!(
                        "fact {} explicitly contradicts fact {} in the same outline",
                        fact.fact_id, target
                    ),
                });
            }
        }
    }
    for beat in &outline.beats {
        for fact_id in &beat.fact_ids {
            if !fact_ids.contains(fact_id.as_str()) {
                return Err(StoryRoomError::UnknownNarrativeFact {
                    fact_id: fact_id.clone(),
                });
            }
        }
    }
    // Top-level claims pass the exact same shape helper as beat claims
    // (beat claims are shape-checked inside check_beat_structure).
    for claim in &outline.claims {
        check_claim_shape(claim)?;
    }
    // Unsupported claims: explainer claims must cite verified facts.
    let verified_ids = brief.verified_fact_ids();
    for claim in outline
        .claims
        .iter()
        .chain(outline.beats.iter().flat_map(|b| &b.claims))
    {
        check_claim_support(claim, brief.format, &verified_ids, &fact_ids)?;
    }
    Ok(())
}

fn validate_critic<'a>(
    evaluation: &CriticEvaluation,
    pitches: &'a [WriterPitch],
) -> Result<&'a WriterPitch, StoryRoomError> {
    check_text(&evaluation.rationale, "critic rationale", |r| {
        StoryRoomError::InvalidCritic { reason: r }
    })?;
    for (pitch_id, score) in &evaluation.scores {
        score.validate(pitch_id)?;
    }
    for reason in evaluation.rejection_reasons.values() {
        check_text(reason, "rejection reason", |r| {
            StoryRoomError::InvalidCritic { reason: r }
        })?;
    }
    let selected = pitches
        .iter()
        .find(|p| p.pitch_id == evaluation.selected_pitch_id)
        .ok_or_else(|| StoryRoomError::InvalidCritic {
            reason: format!(
                "critic selected unknown pitch {}",
                evaluation.selected_pitch_id
            ),
        })?;
    if !evaluation
        .scores
        .contains_key(&evaluation.selected_pitch_id)
    {
        return invalid_critic(format!(
            "critic has no score for selected pitch {}",
            evaluation.selected_pitch_id
        ));
    }
    // Defense in depth: a claim the critic itself flagged as
    // unsupported on the selected pitch never reaches local writers.
    let selected_claim_ids: HashSet<&str> = selected
        .claims
        .iter()
        .map(|c| c.claim_id.as_str())
        .chain(
            selected
                .beats
                .iter()
                .flat_map(|b| b.claims.iter().map(|c| c.claim_id.as_str())),
        )
        .collect();
    for flagged in &evaluation.unsupported_claim_ids {
        if selected_claim_ids.contains(flagged.as_str()) {
            return Err(StoryRoomError::UnsupportedClaim {
                claim_id: flagged.clone(),
                fact_id: selected
                    .claims
                    .iter()
                    .chain(selected.beats.iter().flat_map(|b| &b.claims))
                    .find(|c| &c.claim_id == flagged)
                    .and_then(|c| c.fact_id.clone()),
            });
        }
    }
    if !evaluation.flagged_contradictions.is_empty() {
        return Err(StoryRoomError::ContradictoryEnding {
            detail: format!(
                "critic flagged contradictions on the selected pitch: {}",
                evaluation.flagged_contradictions.join("; ")
            ),
        });
    }
    Ok(selected)
}

/// Run the full story room: Creative Director -> three independent
/// writers -> Pitch Critic -> one validated, persisted outline.
///
/// The snapshot must belong to the brief's project and pin all five
/// required skills. Writer prompts are all built from the director
/// output before any writer runs, so no writer can see a sibling
/// pitch. On any validation failure nothing is persisted and no
/// handoff is produced.
pub fn run_story_room<B: StoryRoomBackend>(
    brief: &StoryBrief,
    snapshot: &RunSkillSnapshot,
    backend: &mut B,
    store: &StoryRoomStore,
) -> Result<StoryRoomArtifact, StoryRoomError> {
    brief.validate()?;
    if snapshot.project_id() != &brief.project_id {
        return Err(StoryRoomError::ProjectMismatch {
            snapshot_project_id: snapshot.project_id().as_str().to_string(),
            brief_project_id: brief.project_id.as_str().to_string(),
        });
    }
    let mut packages: BTreeMap<String, slate_ports::SkillPackage> = BTreeMap::new();
    let mut pinned_records: Vec<PinnedSkillRefRecord> = Vec::new();
    for skill_id in REQUIRED_STORY_SKILL_IDS {
        let package =
            snapshot
                .resolve(skill_id)
                .map_err(|_| StoryRoomError::MissingPinnedSkill {
                    skill_id: skill_id.to_string(),
                })?;
        pinned_records.push(PinnedSkillRefRecord::from_pinned(&package.pinned_ref));
        packages.insert(skill_id.to_string(), package);
    }
    pinned_records.sort();
    let request = |stage: StoryRoomStage, skill_id: &str, prompt: String| -> StoryRoleRequest {
        let package = &packages[skill_id];
        StoryRoleRequest {
            stage,
            project_id: brief.project_id.as_str().to_string(),
            short_id: brief.short_id.as_str().to_string(),
            run_id: brief.run_id.as_str().to_string(),
            skill_ref: PinnedSkillRefRecord::from_pinned(&package.pinned_ref),
            skill_instructions: package.instructions.clone(),
            prompt,
        }
    };

    // 1. Creative Director.
    let response = backend.run_role(request(
        StoryRoomStage::CreativeDirector,
        DIRECTOR_SKILL_ID,
        director_prompt(brief),
    ))?;
    let director = match response {
        StoryRoleResponse::Director(output) => output,
        _ => {
            return Err(StoryRoomError::Backend {
                stage: StoryRoomStage::CreativeDirector,
                reason: "backend returned a non-director response variant".into(),
            });
        }
    };
    let effective_brief = validate_director_output(brief, &director)?;

    // 2. Independent writers. All prompts are rendered up front from
    // the director output alone, before any pitch exists.
    let prompts: Vec<String> = WRITER_SKILL_IDS
        .iter()
        .map(|skill_id| writer_prompt(&effective_brief, &director, skill_id))
        .collect();
    let mut pitches: Vec<WriterPitch> = Vec::new();
    let mut seen_pitch_ids: HashSet<String> = HashSet::new();
    for (skill_id, prompt) in WRITER_SKILL_IDS.iter().zip(prompts) {
        // The exact pinned ref supplied in the StoryRoleRequest; the
        // returned pitch must claim precisely this ID, version, and hash.
        let expected_ref = PinnedSkillRefRecord::from_pinned(&packages[*skill_id].pinned_ref);
        let response = backend.run_role(request(
            StoryRoomStage::IndependentWriters,
            skill_id,
            prompt,
        ))?;
        let pitch = match response {
            StoryRoleResponse::Writer(pitch) => pitch,
            _ => {
                return Err(StoryRoomError::Backend {
                    stage: StoryRoomStage::IndependentWriters,
                    reason: "backend returned a non-writer response variant".into(),
                });
            }
        };
        validate_writer_pitch(&pitch, skill_id)?;
        if pitch.writer_skill_ref != expected_ref {
            return invalid_pitch(format!(
                "pitch {} writer_skill_ref {:?} does not match the exact pinned skill ref {:?} supplied in its StoryRoleRequest",
                pitch.pitch_id, pitch.writer_skill_ref, expected_ref
            ));
        }
        if !seen_pitch_ids.insert(pitch.pitch_id.clone()) {
            return Err(StoryRoomError::DuplicatePitchId {
                pitch_id: pitch.pitch_id.clone(),
            });
        }
        pitches.push(pitch);
    }

    // 3. Pitch Critic (writer identity stripped from its prompt).
    let response = backend.run_role(request(
        StoryRoomStage::PitchCritic,
        CRITIC_SKILL_ID,
        critic_prompt(&effective_brief, &pitches),
    ))?;
    let critic = match response {
        StoryRoleResponse::Critic(evaluation) => evaluation,
        _ => {
            return Err(StoryRoomError::Backend {
                stage: StoryRoomStage::PitchCritic,
                reason: "backend returned a non-critic response variant".into(),
            });
        }
    };
    let selected = validate_critic(&critic, &pitches)?;
    if !selected.alternate_endings.is_empty() {
        return Err(StoryRoomError::ContradictoryEnding {
            detail: format!(
                "selected pitch {} carries alternate endings {:?}; exactly one ending is allowed",
                selected.pitch_id, selected.alternate_endings
            ),
        });
    }

    // 4. Every non-selected pitch is preserved with a rationale.
    let selected_score = critic
        .scores
        .get(&selected.pitch_id)
        .expect("checked above");
    let mut rejected: Vec<RejectedAlternative> = Vec::new();
    for pitch in &pitches {
        if pitch.pitch_id == selected.pitch_id {
            continue;
        }
        let reason = match critic.rejection_reasons.get(&pitch.pitch_id) {
            Some(reason) if !reason.trim().is_empty() => reason.clone(),
            _ => match critic.scores.get(&pitch.pitch_id) {
                Some(score) => format!(
                    "not selected: weighted total {} below selected pitch {} ({})",
                    score.weighted_total, selected.pitch_id, selected_score.weighted_total
                ),
                None => format!("not selected in favour of pitch {}", selected.pitch_id),
            },
        };
        rejected.push(RejectedAlternative {
            pitch_id: pitch.pitch_id.clone(),
            writer_skill_ref: pitch.writer_skill_ref.clone(),
            summary: pitch.summary.clone(),
            rejection_reason: reason,
        });
    }
    if rejected.len() != pitches.len() - 1 {
        return err_missing_rejected(&pitches, &rejected);
    }

    // 5. Build the single versioned outline and validate it fail-closed.
    // The outline version is assigned atomically by the store at save
    // time (see `save_next_version`); the placeholder here is replaced
    // under the store lock together with the content hashes.
    let effective_budget = director
        .duration_budget_seconds
        .min(brief.duration_budget_seconds);
    let mut outline = VersionedGlobalOutline {
        outline_version: 0,
        project_id: brief.project_id.as_str().to_string(),
        short_id: brief.short_id.as_str().to_string(),
        run_id: brief.run_id.as_str().to_string(),
        format: brief.format,
        selected_pitch_id: selected.pitch_id.clone(),
        premise: selected.premise.clone(),
        beats: selected.beats.clone(),
        beat_order: selected.beat_order.clone(),
        narrative_facts: selected.narrative_facts.clone(),
        recurring_cast: selected.recurring_cast.clone(),
        ending: selected.ending.clone(),
        duration_seconds: selected.duration_seconds,
        duration_budget_seconds: effective_budget,
        claims: selected.claims.clone(),
        pinned_skill_refs: pinned_records.clone(),
        content_hash: String::new(),
    };
    outline.finalize_content_hash();
    validate_global_outline(&effective_brief, &outline)?;

    // 6. Persist the full artifact so local writers can reload it.
    // The persisted director carries the caller-supplied verified facts
    // (the only verified explainer evidence); the director could only
    // echo them verbatim, never add to them (checked above).
    let mut director = director;
    director.verified_facts = brief.verified_facts.clone();
    let artifact = StoryRoomArtifact {
        project_id: brief.project_id.as_str().to_string(),
        short_id: brief.short_id.as_str().to_string(),
        run_id: brief.run_id.as_str().to_string(),
        format: brief.format,
        director,
        critic,
        outline,
        rejected_alternatives: rejected,
        pinned_skill_refs: pinned_records,
        content_hash: String::new(),
    };
    store.save_next_version(artifact)
}

fn err_missing_rejected<T>(
    pitches: &[WriterPitch],
    rejected: &[RejectedAlternative],
) -> Result<T, StoryRoomError> {
    let kept: HashSet<&str> = rejected.iter().map(|r| r.pitch_id.as_str()).collect();
    let missing = pitches
        .iter()
        .find(|p| !kept.contains(p.pitch_id.as_str()))
        .map(|p| p.pitch_id.clone())
        .unwrap_or_default();
    Err(StoryRoomError::MissingRejectedAlternative { pitch_id: missing })
}

/// Validate every semantic invariant the store persists against.
///
/// A correct content hash alone is not enough: a hand-crafted artifact
/// with a recomputed hash but empty beats, a contradictory ending, an
/// uncited explainer claim, or broken pinned-skill/rejected-alternative
/// records must never enter the store. The persisted verified facts
/// are `artifact.director.verified_facts`, which `run_story_room`
/// fills strictly from the caller-supplied brief.
fn validate_artifact_for_store(artifact: &StoryRoomArtifact) -> Result<(), StoryRoomError> {
    if artifact.content_hash.is_empty() || artifact.content_hash != artifact.compute_content_hash()
    {
        return Err(StoryRoomError::InvalidArtifact {
            reason: "artifact content_hash does not match recomputed canonical hash".into(),
        });
    }
    let outline = &artifact.outline;
    if outline.content_hash.is_empty() || outline.content_hash != outline.compute_content_hash() {
        return Err(StoryRoomError::InvalidArtifact {
            reason: "outline content_hash does not match recomputed canonical hash".into(),
        });
    }
    if artifact.project_id != outline.project_id
        || artifact.short_id != outline.short_id
        || artifact.run_id != outline.run_id
        || artifact.format != outline.format
    {
        return Err(StoryRoomError::InvalidArtifact {
            reason: "artifact scope does not match its outline scope".into(),
        });
    }
    if outline.outline_version == 0 {
        return Err(StoryRoomError::InvalidArtifact {
            reason: "outline_version must be positive".into(),
        });
    }
    if outline.outline_version == u64::MAX {
        return Err(StoryRoomError::VersionExhausted {
            detail: "outline_version u64::MAX leaves no successor version".into(),
        });
    }
    // Pinned skill refs: well-formed hashes, and the artifact-level set
    // must be exactly the outline-level set.
    for record in artifact
        .pinned_skill_refs
        .iter()
        .chain(outline.pinned_skill_refs.iter())
    {
        record.clone().into_pinned()?;
    }
    let artifact_pins: BTreeSet<&PinnedSkillRefRecord> =
        artifact.pinned_skill_refs.iter().collect();
    let outline_pins: BTreeSet<&PinnedSkillRefRecord> = outline.pinned_skill_refs.iter().collect();
    if artifact_pins != outline_pins {
        return Err(StoryRoomError::InvalidArtifact {
            reason: "artifact pinned_skill_refs do not match outline pinned_skill_refs".into(),
        });
    }
    // Director shape (budget is cross-checked against the outline below).
    check_text(&artifact.director.intent, "director intent", |r| {
        StoryRoomError::InvalidArtifact { reason: r }
    })?;
    if artifact.director.duration_budget_seconds == 0
        || artifact.director.duration_budget_seconds > MAX_DURATION_SECONDS
    {
        return Err(StoryRoomError::InvalidArtifact {
            reason: format!(
                "director duration budget {} outside 1..={MAX_DURATION_SECONDS}",
                artifact.director.duration_budget_seconds
            ),
        });
    }
    for constraint in &artifact.director.premise_constraints {
        check_text(constraint, "director constraint", |r| {
            StoryRoomError::InvalidArtifact { reason: r }
        })?;
    }
    check_cast(&artifact.director.recurring_cast).map_err(|_| StoryRoomError::InvalidArtifact {
        reason: "director recurring cast has empty or duplicate members".into(),
    })?;
    let mut seen_facts: HashSet<&str> = HashSet::new();
    for fact in &artifact.director.verified_facts {
        check_text(&fact.fact_id, "verified fact_id", |r| {
            StoryRoomError::InvalidArtifact { reason: r }
        })?;
        check_text(&fact.statement, "verified fact statement", |r| {
            StoryRoomError::InvalidArtifact { reason: r }
        })?;
        if !seen_facts.insert(fact.fact_id.as_str()) {
            return Err(StoryRoomError::InvalidArtifact {
                reason: format!("duplicate verified fact_id {}", fact.fact_id),
            });
        }
    }
    // Critic must have selected exactly the persisted outline's pitch.
    check_text(&artifact.critic.rationale, "critic rationale", |r| {
        StoryRoomError::InvalidArtifact { reason: r }
    })?;
    if artifact.critic.selected_pitch_id != outline.selected_pitch_id {
        return Err(StoryRoomError::InvalidArtifact {
            reason: "critic selected_pitch_id does not match outline selected_pitch_id".into(),
        });
    }
    let selected_score = artifact
        .critic
        .scores
        .get(&outline.selected_pitch_id)
        .ok_or_else(|| StoryRoomError::InvalidArtifact {
            reason: "critic has no score for the selected pitch".into(),
        })?;
    selected_score
        .validate(&outline.selected_pitch_id)
        .map_err(|e| StoryRoomError::InvalidArtifact {
            reason: format!("invalid critic score for selected pitch: {e}"),
        })?;
    // Rejected alternatives: well-formed, unique, never the winner.
    let writer_pins: Vec<&PinnedSkillRefRecord> = artifact
        .pinned_skill_refs
        .iter()
        .filter(|r| WRITER_SKILL_IDS.contains(&r.skill_id.as_str()))
        .collect();
    let mut seen_rejected: HashSet<&str> = HashSet::new();
    let mut seen_rejected_writers: HashSet<&PinnedSkillRefRecord> = HashSet::new();
    for rejected in &artifact.rejected_alternatives {
        check_text(&rejected.pitch_id, "rejected pitch_id", |r| {
            StoryRoomError::InvalidArtifact { reason: r }
        })?;
        if rejected.pitch_id.contains('\n') || rejected.pitch_id.contains('\r') {
            return Err(StoryRoomError::InvalidArtifact {
                reason: "rejected pitch_id must be single-line".into(),
            });
        }
        check_text(&rejected.summary, "rejected summary", |r| {
            StoryRoomError::InvalidArtifact { reason: r }
        })?;
        check_text(&rejected.rejection_reason, "rejection reason", |r| {
            StoryRoomError::InvalidArtifact { reason: r }
        })?;
        check_text(
            &rejected.writer_skill_ref.skill_id,
            "rejected writer skill_id",
            |r| StoryRoomError::InvalidArtifact { reason: r },
        )?;
        check_text(
            &rejected.writer_skill_ref.version,
            "rejected writer skill version",
            |r| StoryRoomError::InvalidArtifact { reason: r },
        )?;
        rejected.writer_skill_ref.clone().into_pinned()?;
        if rejected.pitch_id == outline.selected_pitch_id {
            return Err(StoryRoomError::InvalidArtifact {
                reason: format!(
                    "selected pitch {} also recorded as rejected alternative",
                    rejected.pitch_id
                ),
            });
        }
        if !seen_rejected.insert(rejected.pitch_id.as_str()) {
            return Err(StoryRoomError::InvalidArtifact {
                reason: format!("duplicate rejected alternative {}", rejected.pitch_id),
            });
        }
        // Every rejected writer ref must be an exact pinned writer ref.
        if !writer_pins.is_empty() && !writer_pins.contains(&&rejected.writer_skill_ref) {
            return Err(StoryRoomError::InvalidArtifact {
                reason: format!(
                    "rejected pitch {} writer_skill_ref {:?} is not one of the pinned writer skill refs",
                    rejected.pitch_id, rejected.writer_skill_ref
                ),
            });
        }
        if !seen_rejected_writers.insert(&rejected.writer_skill_ref) {
            return Err(StoryRoomError::InvalidArtifact {
                reason: format!(
                    "duplicate rejected writer {} for pitch {}",
                    rejected.writer_skill_ref.skill_id, rejected.pitch_id
                ),
            });
        }
    }
    // With multiple pinned writers, rejected alternatives must cover
    // every non-selected writer: exactly one writer pin (the selected
    // pitch's writer) may remain uncovered.
    if writer_pins.len() > 1 {
        if artifact.rejected_alternatives.len() != writer_pins.len() - 1 {
            return Err(StoryRoomError::MissingRejectedAlternative {
                pitch_id: writer_pins
                    .iter()
                    .find(|pin| !seen_rejected_writers.contains(*pin))
                    .map(|pin| pin.skill_id.clone())
                    .unwrap_or_default(),
            });
        }
        let uncovered = writer_pins
            .iter()
            .filter(|pin| !seen_rejected_writers.contains(*pin))
            .count();
        if uncovered != 1 {
            return Err(StoryRoomError::InvalidArtifact {
                reason: format!(
                    "rejected alternatives must cover all but the selected writer; {uncovered} writer pins uncovered"
                ),
            });
        }
    }
    // Full semantic outline validation against a brief synthesized from
    // the persisted artifact: the persisted verified facts are the only
    // explainer evidence, and the effective budget is the tighter of
    // the director and outline budgets (equality is then enforced).
    let synthetic_brief = StoryBrief {
        project_id: ProjectId::new(artifact.project_id.clone()).map_err(|e| {
            StoryRoomError::InvalidArtifact {
                reason: format!("bad project_id: {e}"),
            }
        })?,
        short_id: ShortId::new(artifact.short_id.clone()).map_err(|e| {
            StoryRoomError::InvalidArtifact {
                reason: format!("bad short_id: {e}"),
            }
        })?,
        run_id: RunId::new(artifact.run_id.clone()).map_err(|e| {
            StoryRoomError::InvalidArtifact {
                reason: format!("bad run_id: {e}"),
            }
        })?,
        format: artifact.format,
        premise: outline.premise.clone(),
        audience: "story room audience".to_string(),
        duration_budget_seconds: artifact
            .director
            .duration_budget_seconds
            .min(outline.duration_budget_seconds),
        fps: 24,
        canon_refs: Vec::new(),
        verified_facts: artifact.director.verified_facts.clone(),
    };
    validate_global_outline(&synthetic_brief, outline)
}

/// Durable project-isolated store for story-room artifacts.
///
/// Artifacts are keyed by (project, short, run, outline version);
/// outline versions increase monotonically per (project, short).
/// JSONL export/import and bounded file persistence let local chunk
/// writers reload the exact versioned outline across restarts. Import
/// rejects oversized input, duplicate JSON keys, hash mismatches, and
/// semantically invalid outlines.
type ArtifactKey = (String, String, String, u64);
type ArtifactMap = BTreeMap<ArtifactKey, StoryRoomArtifact>;

#[derive(Debug, Default)]
pub struct StoryRoomStore {
    artifacts: Mutex<ArtifactMap>,
}

impl StoryRoomStore {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn len(&self) -> Result<usize, StoryRoomError> {
        Ok(self.lock()?.len())
    }
    pub fn is_empty(&self) -> Result<bool, StoryRoomError> {
        Ok(self.len()? == 0)
    }
    fn lock(&self) -> Result<std::sync::MutexGuard<'_, ArtifactMap>, StoryRoomError> {
        self.artifacts
            .lock()
            .map_err(|_| StoryRoomError::LockPoisoned)
    }
    fn key_for(artifact: &StoryRoomArtifact) -> ArtifactKey {
        (
            artifact.project_id.clone(),
            artifact.short_id.clone(),
            artifact.run_id.clone(),
            artifact.outline.outline_version,
        )
    }
    fn max_version_in(map: &ArtifactMap, project_id: &str, short_id: &str) -> u64 {
        map.values()
            .filter(|a| a.project_id == project_id && a.short_id == short_id)
            .map(|a| a.outline.outline_version)
            .max()
            .unwrap_or(0)
    }
    pub fn next_outline_version(
        &self,
        project_id: &ProjectId,
        short_id: &ShortId,
    ) -> Result<u64, StoryRoomError> {
        let map = self.lock()?;
        Self::max_version_in(&map, project_id.as_str(), short_id.as_str())
            .checked_add(1)
            .ok_or_else(|| StoryRoomError::VersionExhausted {
                detail: format!(
                    "no successor outline version for {}:{} at u64::MAX",
                    project_id.as_str(),
                    short_id.as_str()
                ),
            })
    }
    pub fn save(&self, artifact: &StoryRoomArtifact) -> Result<(), StoryRoomError> {
        validate_artifact_for_store(artifact)?;
        let key = Self::key_for(artifact);
        let mut map = self.lock()?;
        if map.contains_key(&key) {
            return Err(StoryRoomError::DuplicateArtifact {
                detail: format!(
                    "artifact {}:{}:{} v{} already persisted",
                    key.0, key.1, key.2, key.3
                ),
            });
        }
        let previous_max = Self::max_version_in(&map, &key.0, &key.1);
        if artifact.outline.outline_version <= previous_max {
            return Err(StoryRoomError::VersionConflict {
                detail: format!(
                    "outline_version {} is not greater than existing version {previous_max} for {}:{}",
                    artifact.outline.outline_version, key.0, key.1
                ),
            });
        }
        map.insert(key, artifact.clone());
        Ok(())
    }
    /// Atomically assign the next outline version, hash, validate, and
    /// insert under one lock acquisition. Concurrent story-room runs
    /// for the same (project, short) therefore receive distinct
    /// sequential versions (`1`, `2`, ...) instead of racing on one
    /// version and discarding a valid result.
    pub fn save_next_version(
        &self,
        mut artifact: StoryRoomArtifact,
    ) -> Result<StoryRoomArtifact, StoryRoomError> {
        let mut map = self.lock()?;
        let next = Self::max_version_in(
            &map,
            &artifact.project_id.clone(),
            &artifact.short_id.clone(),
        )
        .checked_add(1)
        .ok_or_else(|| StoryRoomError::VersionExhausted {
            detail: format!(
                "no successor outline version for {}:{} at u64::MAX",
                artifact.project_id, artifact.short_id
            ),
        })?;
        artifact.outline.outline_version = next;
        artifact.outline.finalize_content_hash();
        artifact.finalize_content_hash();
        validate_artifact_for_store(&artifact)?;
        let key = Self::key_for(&artifact);
        if map.contains_key(&key) {
            return Err(StoryRoomError::DuplicateArtifact {
                detail: format!(
                    "artifact {}:{}:{} v{} already persisted",
                    key.0, key.1, key.2, key.3
                ),
            });
        }
        map.insert(key, artifact.clone());
        Ok(artifact)
    }
    pub fn get(
        &self,
        project_id: &ProjectId,
        short_id: &ShortId,
        run_id: &RunId,
    ) -> Result<StoryRoomArtifact, StoryRoomError> {
        let map = self.lock()?;
        map.values()
            .filter(|a| {
                a.project_id == project_id.as_str()
                    && a.short_id == short_id.as_str()
                    && a.run_id == run_id.as_str()
            })
            .max_by_key(|a| a.outline.outline_version)
            .cloned()
            .ok_or_else(|| StoryRoomError::ArtifactNotFound {
                detail: format!(
                    "{}:{}:{}",
                    project_id.as_str(),
                    short_id.as_str(),
                    run_id.as_str()
                ),
            })
    }
    pub fn get_handoff(
        &self,
        project_id: &ProjectId,
        short_id: &ShortId,
        run_id: &RunId,
    ) -> Result<LocalWriterOutlineHandoff, StoryRoomError> {
        Ok(self.get(project_id, short_id, run_id)?.handoff())
    }
    pub fn export_jsonl(&self, project_id: &ProjectId) -> Result<String, StoryRoomError> {
        let map = self.lock()?;
        // Sort by version before run_id so each (project, short) lists
        // its outlines in strictly ascending version order and the
        // export always round-trips through import_jsonl (the map key
        // orders by run_id first, which would interleave versions).
        let mut artifacts: Vec<&StoryRoomArtifact> = map
            .values()
            .filter(|a| a.project_id == project_id.as_str())
            .collect();
        artifacts.sort_by(|a, b| {
            (
                a.project_id.as_str(),
                a.short_id.as_str(),
                a.outline.outline_version,
                a.run_id.as_str(),
            )
                .cmp(&(
                    b.project_id.as_str(),
                    b.short_id.as_str(),
                    b.outline.outline_version,
                    b.run_id.as_str(),
                ))
        });
        let mut out = String::new();
        for artifact in artifacts {
            let line =
                serde_json::to_string(artifact).map_err(|e| StoryRoomError::InvalidArtifact {
                    reason: format!("cannot serialize artifact: {e}"),
                })?;
            out.push_str(&line);
            out.push('\n');
        }
        if out.len() > MAX_STORY_ROOM_STORE_BYTES {
            return Err(StoryRoomError::InvalidArtifact {
                reason: format!("export exceeds {MAX_STORY_ROOM_STORE_BYTES} bytes"),
            });
        }
        Ok(out)
    }
    pub fn import_jsonl(&self, raw: &str) -> Result<usize, StoryRoomError> {
        if raw.len() > MAX_STORY_ROOM_STORE_BYTES {
            return Err(StoryRoomError::InvalidArtifact {
                reason: format!("import exceeds {MAX_STORY_ROOM_STORE_BYTES} bytes"),
            });
        }
        reject_duplicate_json_keys(raw)?;
        // Stage and fully validate the whole batch first; nothing is
        // committed until every line is valid, so a failure on line 2
        // leaves line 1 out of the store.
        let mut staged: Vec<StoryRoomArtifact> = Vec::new();
        for line in raw.lines() {
            if line.trim().is_empty() {
                continue;
            }
            let artifact: StoryRoomArtifact =
                serde_json::from_str(line).map_err(|e| StoryRoomError::InvalidArtifact {
                    reason: format!("invalid artifact JSONL line: {e}"),
                })?;
            validate_artifact_for_store(&artifact)?;
            staged.push(artifact);
        }
        // Check duplicates and version conflicts within the batch and
        // against the store under one lock acquisition, then commit.
        let mut map = self.lock()?;
        let mut staged_keys: HashSet<ArtifactKey> = HashSet::new();
        let mut staged_max: BTreeMap<(String, String), u64> = BTreeMap::new();
        for artifact in &staged {
            let key = Self::key_for(artifact);
            if map.contains_key(&key) || !staged_keys.insert(key.clone()) {
                return Err(StoryRoomError::DuplicateArtifact {
                    detail: format!(
                        "artifact {}:{}:{} v{} already persisted",
                        key.0, key.1, key.2, key.3
                    ),
                });
            }
            let scope = (key.0.clone(), key.1.clone());
            let previous_max = staged_max
                .get(&scope)
                .copied()
                .unwrap_or_else(|| Self::max_version_in(&map, &key.0, &key.1));
            if artifact.outline.outline_version <= previous_max {
                return Err(StoryRoomError::VersionConflict {
                    detail: format!(
                        "outline_version {} is not greater than existing version {previous_max} for {}:{}",
                        artifact.outline.outline_version, key.0, key.1
                    ),
                });
            }
            staged_max.insert(scope, artifact.outline.outline_version);
        }
        let count = staged.len();
        for artifact in staged {
            let key = Self::key_for(&artifact);
            map.insert(key, artifact);
        }
        Ok(count)
    }
    pub fn save_to_file(&self, path: &Path, project_id: &ProjectId) -> Result<(), StoryRoomError> {
        let data = self.export_jsonl(project_id)?;
        std::fs::write(path, data).map_err(|e| StoryRoomError::StoreIo {
            path: path.to_path_buf(),
            reason: e.to_string(),
        })
    }
    pub fn load_from_file(&self, path: &Path) -> Result<usize, StoryRoomError> {
        use std::io::Read;
        let file = std::fs::File::open(path).map_err(|e| StoryRoomError::StoreIo {
            path: path.to_path_buf(),
            reason: e.to_string(),
        })?;
        let mut raw = String::new();
        file.take(MAX_STORY_ROOM_STORE_BYTES as u64 + 1)
            .read_to_string(&mut raw)
            .map_err(|e| StoryRoomError::StoreIo {
                path: path.to_path_buf(),
                reason: e.to_string(),
            })?;
        if raw.len() > MAX_STORY_ROOM_STORE_BYTES {
            return Err(StoryRoomError::InvalidArtifact {
                reason: format!("file exceeds {MAX_STORY_ROOM_STORE_BYTES} bytes"),
            });
        }
        self.import_jsonl(&raw)
    }
    pub fn contains(
        &self,
        project_id: &ProjectId,
        short_id: &ShortId,
        run_id: &RunId,
    ) -> Result<bool, StoryRoomError> {
        Ok(self.get(project_id, short_id, run_id).is_ok())
    }
}

fn reject_duplicate_json_keys(raw: &str) -> Result<(), StoryRoomError> {
    if raw.len() > MAX_STORY_ROOM_STORE_BYTES {
        return Err(StoryRoomError::InvalidArtifact {
            reason: format!("JSON exceeds {MAX_STORY_ROOM_STORE_BYTES} bytes"),
        });
    }
    struct Scanner {
        chars: Vec<char>,
        pos: usize,
    }
    impl Scanner {
        fn peek(&self) -> Option<char> {
            self.chars.get(self.pos).copied()
        }
        fn bump(&mut self) -> Option<char> {
            let c = self.peek();
            if c.is_some() {
                self.pos += 1;
            }
            c
        }
        fn skip_ws(&mut self) {
            while self.peek().is_some_and(|c| c.is_whitespace()) {
                self.pos += 1;
            }
        }
        fn err(&self, reason: &str) -> StoryRoomError {
            StoryRoomError::InvalidArtifact {
                reason: format!("malformed JSON at {}: {reason}", self.pos),
            }
        }
        fn value(&mut self, depth: usize) -> Result<(), StoryRoomError> {
            if depth > MAX_STORY_ROOM_JSON_DEPTH {
                return Err(self.err("nesting too deep"));
            }
            self.skip_ws();
            match self.peek() {
                Some('{') => {
                    self.bump();
                    let mut keys: HashSet<String> = HashSet::new();
                    self.skip_ws();
                    if self.peek() == Some('}') {
                        self.bump();
                        return Ok(());
                    }
                    loop {
                        self.skip_ws();
                        let key = self.string()?;
                        if !keys.insert(key.clone()) {
                            return Err(StoryRoomError::InvalidArtifact {
                                reason: format!("duplicate JSON key {key:?}"),
                            });
                        }
                        self.skip_ws();
                        if self.bump() != Some(':') {
                            return Err(self.err("expected ':'"));
                        }
                        self.value(depth + 1)?;
                        self.skip_ws();
                        match self.bump() {
                            Some(',') => {}
                            Some('}') => return Ok(()),
                            other => {
                                return Err(
                                    self.err(&format!("expected ',' or '}}', found {other:?}"))
                                )
                            }
                        }
                    }
                }
                Some('[') => {
                    self.bump();
                    self.skip_ws();
                    if self.peek() == Some(']') {
                        self.bump();
                        return Ok(());
                    }
                    loop {
                        self.value(depth + 1)?;
                        self.skip_ws();
                        match self.bump() {
                            Some(',') => {}
                            Some(']') => return Ok(()),
                            other => {
                                return Err(
                                    self.err(&format!("expected ',' or ']', found {other:?}"))
                                )
                            }
                        }
                    }
                }
                Some('"') => {
                    self.string()?;
                    Ok(())
                }
                Some(',' | '}' | ']') => {
                    // A delimiter where a value is expected is malformed;
                    // fail immediately instead of returning without
                    // advancing (which would loop forever at top level).
                    Err(self.err("unexpected delimiter where a value was expected"))
                }
                Some(_) => {
                    let start = self.pos;
                    while self
                        .peek()
                        .is_some_and(|c| !c.is_whitespace() && !matches!(c, ',' | '}' | ']'))
                    {
                        self.bump();
                    }
                    if self.pos == start {
                        return Err(self.err("primitive value did not advance scanner"));
                    }
                    Ok(())
                }
                None => Err(self.err("unexpected end of input")),
            }
        }
        fn hex4(&mut self) -> Result<u32, StoryRoomError> {
            let mut value: u32 = 0;
            for _ in 0..4 {
                match self.bump().and_then(|c| c.to_digit(16)) {
                    Some(d) => value = value * 16 + d,
                    None => return Err(self.err("bad \\u escape")),
                }
            }
            Ok(value)
        }
        fn string(&mut self) -> Result<String, StoryRoomError> {
            if self.bump() != Some('"') {
                return Err(self.err("expected string"));
            }
            let mut out = String::new();
            loop {
                match self.bump() {
                    Some('"') => return Ok(out),
                    Some('\\') => match self.bump() {
                        Some('"') => out.push('"'),
                        Some('\\') => out.push('\\'),
                        Some('/') => out.push('/'),
                        Some('b') => out.push('\u{8}'),
                        Some('f') => out.push('\u{c}'),
                        Some('n') => out.push('\n'),
                        Some('r') => out.push('\r'),
                        Some('t') => out.push('\t'),
                        Some('u') => {
                            let cp = self.hex4()?;
                            if (0xD800..0xDC00).contains(&cp) {
                                if self.bump() != Some('\\') || self.bump() != Some('u') {
                                    return Err(self.err("bad surrogate pair"));
                                }
                                let lo = self.hex4()?;
                                if !(0xDC00..=0xDFFF).contains(&lo) {
                                    return Err(self.err("bad surrogate pair"));
                                }
                                let combined = 0x10000 + ((cp - 0xD800) << 10) + (lo - 0xDC00);
                                out.push(
                                    char::from_u32(combined)
                                        .ok_or_else(|| self.err("bad \\u escape"))?,
                                );
                            } else if (0xDC00..0xE000).contains(&cp) {
                                return Err(self.err("lone surrogate"));
                            } else {
                                out.push(
                                    char::from_u32(cp).ok_or_else(|| self.err("bad \\u escape"))?,
                                );
                            }
                        }
                        Some(other) => return Err(self.err(&format!("bad escape {other:?}"))),
                        None => return Err(self.err("unterminated escape")),
                    },
                    Some(c) => out.push(c),
                    None => return Err(self.err("unterminated string")),
                }
            }
        }
    }
    let mut scanner = Scanner {
        chars: raw.chars().collect(),
        pos: 0,
    };
    loop {
        scanner.skip_ws();
        if scanner.peek().is_none() {
            return Ok(());
        }
        let before = scanner.pos;
        scanner.value(0)?;
        if scanner.pos == before {
            return Err(scanner.err("scanner did not advance"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{reject_duplicate_json_keys, StoryRoomError};

    #[test]
    fn scanner_rejects_leading_delimiters_immediately() {
        for raw in [",", "}", "]", "{,}"] {
            let err = reject_duplicate_json_keys(raw)
                .expect_err("leading delimiter must be rejected, not hang");
            assert!(
                matches!(err, StoryRoomError::InvalidArtifact { .. }),
                "{raw:?} gave unexpected error: {err}"
            );
        }
    }

    #[test]
    fn scanner_rejects_escaped_duplicate_keys() {
        let raw = r#"{"content_hash":"a","content_\u0068ash":"b"}"#;
        let err =
            reject_duplicate_json_keys(raw).expect_err("escaped duplicate key must be rejected");
        assert!(
            matches!(err, StoryRoomError::InvalidArtifact { .. }),
            "unexpected: {err}"
        );
        // Plain duplicates are still rejected.
        assert!(reject_duplicate_json_keys(r#"{"a":1,"a":2}"#).is_err());
        // Distinct keys, including surrogate-pair escapes, pass.
        assert!(reject_duplicate_json_keys(r#"{"a":"\uD800\uDC00","b":1}"#).is_ok());
        // Lone/bad surrogates are malformed.
        assert!(reject_duplicate_json_keys(r#"{"a":"\uD800x"}"#).is_err());
        assert!(reject_duplicate_json_keys(r#"{"a":"\uDC00"}"#).is_err());
    }
}
