//! Agent adapters: offline recorded `RoleRunner`, the ADK-Rust 3.0.0
//! typed production `RoleRunner` (SLA-46), default-deny policy, and
//! pinned skill validation. The ADK runner runs the exact same role
//! through a configured `Arc<dyn Llm>` provider or the deterministic
//! offline [`RecordedLlm`]; tests stay fully offline either way.

#![deny(warnings)]

pub mod adk_runner;
pub mod context_provider;
pub mod gemini_tts;
pub mod openai_llm;
pub mod papercraft_agents;
pub mod policy;
pub mod role_runner;
pub mod skill_evaluation;
pub mod skill_loader;
pub mod skill_proposals;
pub mod story_room;
pub mod versioned_registry;
pub mod vision_critic;

pub use adk_runner::{
    AdkRoleRunner, ConfiguredProviderConfig, RecordedLlm, RecordedTurn, RoleOutputValidator,
    TokenPricing, DEFAULT_MAX_REPAIR_ATTEMPTS, MAX_REPAIR_ATTEMPTS_CAP,
};
pub use context_provider::{
    allowed_kinds, build_scoped_context, estimate_tokens, ContextBudget, ContextBuildOutcome,
    ContextCatalog, ContextCatalogError, ContextFact, ContextReductionDirective,
    ContextReductionReason, ContextRequest, ContextRequirement, FactKind, ProductionRoleKind,
    RoleContextProvider, ScopedContextBundle, DEFAULT_MAX_CONTEXT_TOKENS,
};
pub use gemini_tts::{
    decode_mono_pcm16_wav, encode_mono_pcm16_wav, sanitize_aligned_turns, slice_speaker_stems,
    AlignedSpeakerTurn, DialogueTurn, GeminiAccount, GeminiAccountPool, GeminiTtsClient,
    GeminiTtsError, MultiSpeakerTtsRequest, SpeakerVoice, SynthesizedDialogueWav,
    DEFAULT_GEMINI_ALIGN_MODEL, DEFAULT_GEMINI_BASE_URL, DEFAULT_GEMINI_TTS_MODEL,
    GEMINI_PCM_SAMPLE_RATE_HZ,
};
pub use openai_llm::{
    OpenAiCompatibleConfig, OpenAiCompatibleLlm, OpenAiConfigError, OpenAiJsonMode,
    DEFAULT_OPENAI_TIMEOUT_SECS, MAX_OPENAI_TIMEOUT_SECS,
};
pub use papercraft_agents::{
    strip_json_fences, AssetGenerationRequest, AssetKind, AvailableAssetSummary, CameraPlan,
    CameraSetup, CharacterDesignPlan, CharacterDesignRequest, CharacterDesignSubAgentTool,
    ChoreographyActorSummary, ChoreographyPropSummary, ChoreographyRequest,
    ChoreographySubAgentTool, CriticFinding, CriticReport, CriticSubAgentTool, DesignStudy,
    DesignSubAgentTool, FacialActingRequest, FacialActingSubAgentTool, GeneratedAssetResult,
    GeneratedCharacterResult, GeneratedChoreographyResult, GeneratedFacialActingResult,
    GeneratedSceneResult, GeneratedTerrainResult, PapercraftStudio, SceneCompositionRequest,
    SceneDirectorKeyframe, SceneDirectorLight, SceneDirectorPlacement, SceneDirectorPlan,
    SceneDirectorTrack, StudioError, TerrainDesignRequest, CHARACTER_DESIGN_GUIDE,
    CHOREOGRAPHY_GUIDE, DEFAULT_STUDIO_MAX_REPAIRS, FACIAL_ACTING_GUIDE, MAX_STUDIO_REPAIRS_CAP,
    PAPERCRAFT_CONSTRUCTION_GUIDE, TERRAIN_DESIGN_GUIDE,
};
pub use policy::{check_tool_policy, enforce_default_deny};
pub use role_runner::OfflineRecordedRoleRunner;
pub use skill_evaluation::{
    EvaluationVerdict, ExampleComparison, HeldOutExample, HeldOutSuite, InconclusiveReason,
    RejectionReason, SkillAcceptanceRule, SkillComparisonReport, SkillEvalMetrics,
    SkillEvaluationError, SkillEvaluationResult, SkillPromotionGate, SkillTrialOutput,
    SkillTrialRunner, StaleBaselineConflict, MAX_EXAMPLE_ID_BYTES, MAX_HELD_OUT_EXAMPLES,
    MAX_HELD_OUT_METADATA_BYTES, MAX_HELD_OUT_PROMPT_BYTES,
};
pub use skill_loader::{
    canonical_skill_content_hash, canonicalize_skill_package, validate_skill_package,
    InMemorySkillRegistry, SUPPORTED_CAPABILITIES,
};
pub use skill_proposals::{
    candidate_package_to_raw_json, replay_candidate_in_isolation, CandidateReplayHarness,
    CandidateReplayReport, CapabilityVerdict, IsolatedReplaySnapshot, ProposalError,
    ProposalExample, ProposalId, ProposalResult, ProposalStatus, RunSkillSnapshot, SkillProposal,
    SkillProposalDraft, SkillProposalStore,
};
pub use story_room::{
    run_story_room, validate_global_outline, validate_writer_pitch, ClaimCitation,
    CriticEvaluation, CriticScore, DirectorBriefOutput, LocalWriterOutlineHandoff, NarrativeFact,
    OutlineBeat, PinnedSkillRefRecord, RecordedStoryRoomBackend, RejectedAlternative, ShortFormat,
    StoryBrief, StoryRoleRequest, StoryRoleResponse, StoryRoomArtifact, StoryRoomBackend,
    StoryRoomError, StoryRoomStage, StoryRoomStore, VerifiedFact, VersionedGlobalOutline,
    WriterPitch, CRITIC_SKILL_ID, DIRECTOR_SKILL_ID, MAX_DURATION_SECONDS,
    MAX_STORY_ROOM_JSON_DEPTH, MAX_STORY_ROOM_STORE_BYTES, REQUIRED_STORY_SKILL_IDS,
    WRITER_SKILL_IDS,
};
pub use versioned_registry::{
    canonical_json_string, load_package_file, load_package_str, ActivePinConflict, RevisionKind,
    SkillRevisionRecord, SkillSnapshot, VersionedResult, VersionedSkillRegistry,
    VersionedSkillRegistryError,
};
pub use vision_critic::{
    critique_rendered_keyframes, CritiqueKeyframe, VisionCritiqueReport, VisionCritiqueRequest,
    VisionFinding,
};
