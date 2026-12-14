//! SLA-89: unattended story + explainer production across shorts.
//!
//! One fully offline end-to-end evaluation against the real Slate
//! crates (no provider key, zero paid calls, zero human prompts):
//!
//! * Short 1 (*The Last Drop*): story room -> Chunk 0 bible -> chunk
//!   planner -> chunk continuity -> timed shot plan -> animatic ->
//!   benchmark frame render -> layered PCM mix -> mock-ffmpeg MP4
//!   encode -> export verification, with a pinned run manifest,
//!   project directory, skill snapshot, and cost telemetry.
//! * Between runs: a scoped creative-director skill improvement is
//!   proposed, evaluated on held-out examples, and promoted (v2), and
//!   a new gauge-callout asset is promoted into the shared project
//!   directory. Run 1's pinned snapshot, manifest, and first-cut MP4
//!   must stay byte-identical.
//! * Short 2 (gauge explainer): same shared set + new asset + v2
//!   skill, with an injected chunk:2 failure persisted in
//!   `ResumableStop` and recovered on resume without re-executing
//!   committed chunks.
//! * The exact 300 s ceiling is accepted at 7200 frames and rejected
//!   at 7201 by the timeline, chunk planner, edit timeline, and the
//!   export verifier.

#![forbid(unsafe_code)]

use slate_agents::{
    load_package_str, run_story_room, ClaimCitation, CriticEvaluation, CriticScore,
    DirectorBriefOutput, EvaluationVerdict, HeldOutExample, HeldOutSuite, NarrativeFact,
    OutlineBeat as StoryBeat, PinnedSkillRefRecord, ProductionRoleKind, ProposalExample,
    ProposalId, RecordedStoryRoomBackend, ShortFormat, SkillAcceptanceRule, SkillEvaluationError,
    SkillPromotionGate, SkillProposalDraft, SkillProposalStore, SkillSnapshot, SkillTrialOutput,
    SkillTrialRunner, StoryBrief, StoryRoomArtifact, StoryRoomStage, StoryRoomStore, VerifiedFact,
    VersionedSkillRegistry, WriterPitch, DIRECTOR_SKILL_ID, WRITER_SKILL_IDS,
};
use slate_domain::*;
use slate_media::{
    benchmark_shot_id_for_frame, build_last_drop_shots, build_last_drop_shots_at_resolution,
    decode_pcm16_wav, encode_pcm16_wav, run_animatic_preview, run_three_shot_benchmark,
    validate_benchmark_frame_ordering, verify_probed_export, AnimaticConfig, AnimaticPlan,
    AudioCuePlacement, BenchmarkConfig, BenchmarkFrameRenderer, ExpectedExportSpec,
    ExportRejectionReason, ExportVerifier, ExportVerifierConfig, FfmpegVideoEncoder,
    FrameRangeRenderer, LayeredMixRequest, PcmSoundMixer, PlannedShotExpectation, PreviewDecision,
    PreviewPolicy, ProbedExport, RecordsEncodeRequest, ShotRenderSpec, SoundMixer,
    SubjectRequirement, TrackKind,
};
use slate_ports::{
    ArtifactStore, FrameRecord, NewArtifactGrant, OutputProfile, PutArtifact, ReadAuthorization,
    RunStore, SkillPackage,
};
use slate_storage::{
    sha256_hex, ArtifactProvenanceStore, AssetPromotionStore, AssetSource, DirectoryAssetKind,
    DirectoryEntry, DirectoryError, LocalArtifactStore, LocalRunStore, ProjectDirectoryStore,
    PromotionApproval, PromotionPolicy, PromotionStatus, PublishWithProvenance, RunManifestStore,
    SharedAssetRequest, StagedAssetCandidate, UsagePermissions,
};
use slate_workflow::{
    assemble_chunk_zero, verify_ready_for_timed_work, CandidatePromotionStager, CastDesignPass,
    ChunkZeroError, ChunkZeroRequest, DesignPassInput, DesignPassKind, DesignPassOutput,
    DesignedEntity, DirectoryResolver, EntityCategory, EnvironmentDesignPass, ObservedCost,
    OutlineEntityNeed, PinnedDirectoryEntry, ProductionTelemetryLedger, PropDesignPass,
    RecoverableStageExecutor, RecoverableStageRunner, RecoveryPolicy, RunReportStatus,
    StageAttemptOutcome, StageAttemptTelemetry, StageExecutionContext, StageFailure, StageWork,
    StageWorkOutput, StagedProjectCandidate as ChunkZeroCandidate,
};
use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

const PROJECT_ID: &str = "proj:last-drop-world";
const STORY_SHORT: &str = "short:last-drop";
const EXPLAINER_SHORT: &str = "short:last-drop-gauge-explainer";
const RUN1: &str = "run-sla89-story-1";
const RUN2: &str = "run-sla89-explainer-2";
const DIRECTOR_MARKER: &str = "UNATTENDED EXPLAINER RULE: name the input, the basin contact, and the visible gauge output in every explainer director brief.";
const NEW_ASSET_ID: &str = "prop:gauge-callout";

// ---------------------------------------------------------------------------
// Small identity / hash helpers
// ---------------------------------------------------------------------------

fn project() -> ProjectId {
    ProjectId::new(PROJECT_ID.to_string()).expect("valid project id")
}
fn short(id: &str) -> ShortId {
    ShortId::new(id.to_string()).expect("valid short id")
}
fn run(id: &str) -> RunId {
    RunId::new(id.to_string()).expect("valid run id")
}
fn hash_of(content: &[u8]) -> ContentHash {
    ContentHash::new(sha256_hex(content)).expect("sha256 hex is a valid content hash")
}
fn content_hash_of(text: &str) -> ContentHash {
    let hex = text.strip_prefix("sha256:").unwrap_or(text);
    ContentHash::new(hex.to_string()).expect("artifact hash is 64 lowercase hex digits")
}
fn ids(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| (*s).to_string()).collect()
}
fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("app dir has a parent")
        .to_path_buf()
}
fn fixture_manifest() -> PathBuf {
    repo_root().join("fixtures/last-drop/production-manifest.json")
}

// ---------------------------------------------------------------------------
// Offline workspace + deterministic mock ffmpeg/ffprobe (SLA-86 pattern)
// ---------------------------------------------------------------------------

static SEQ: AtomicU64 = AtomicU64::new(0);

fn absolute_path(path: PathBuf) -> PathBuf {
    if path.is_absolute() {
        path
    } else {
        path.canonicalize().unwrap_or_else(|_| {
            std::env::current_dir()
                .map(|cwd| cwd.join(&path))
                .unwrap_or(path)
        })
    }
}

fn find_in_caller_path(name: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        let candidate = dir.join(name);
        if !candidate.is_file() {
            continue;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let executable = candidate
                .metadata()
                .map(|m| m.permissions().mode() & 0o111 != 0)
                .unwrap_or(false);
            if !executable {
                continue;
            }
        }
        return Some(absolute_path(candidate));
    }
    None
}

/// Resolves the real `python3` interpreter via the caller's `PATH`.
/// Mock media scripts embed this exact path in their shebang, so they
/// work even when `python3` lives outside any sanitized child `PATH`.
fn resolve_python3() -> PathBuf {
    if let Some(path) = find_in_caller_path("python3") {
        return path;
    }
    for candidate in [
        "/usr/bin/python3",
        "/bin/python3",
        "/usr/local/bin/python3",
        "/opt/homebrew/bin/python3",
    ] {
        let path = PathBuf::from(candidate);
        if path.is_file() {
            return path;
        }
    }
    panic!("python3 not found on PATH; mock media binaries require python3")
}

fn mock_script(body: &str) -> String {
    format!("#!{}\n{}", resolve_python3().to_string_lossy(), body)
}

const MOCK_FFMPEG: &str = r##"import glob, hashlib, os, sys
argv = sys.argv[1:]
if "-f" in argv and "null" in argv:
    sys.exit(0)
output = argv[-1]
inputs = [argv[i + 1] for i, a in enumerate(argv) if a == "-i"]
pattern = inputs[0] if inputs else ""
directory = os.path.dirname(pattern)
frames = sorted(glob.glob(os.path.join(directory, "frame_*.png")))
digest = hashlib.sha256()
for p in frames:
    with open(p, "rb") as f:
        digest.update(f.read())
if len(inputs) > 1:
    with open(inputs[1], "rb") as f:
        digest.update(f.read())
header = b"MOCKMP4 frames=%d audio_sha256=%s\n" % (len(frames), digest.hexdigest().encode())
with open(output, "wb") as f:
    f.write(header)
    f.write(digest.digest())
sys.exit(0)
"##;

const MOCK_FFPROBE: &str = r##"import json, sys
streams = [{
    "index": 0, "codec_name": "h264", "codec_type": "video",
    "width": 1080, "height": 1920, "avg_frame_rate": "24/1", "r_frame_rate": "24/1",
    "nb_frames": "360", "nb_read_frames": "360",
    "duration": "15.000000", "start_time": "0.000000",
}, {
    "index": 1, "codec_name": "aac", "codec_type": "audio",
    "nb_read_frames": "720000", "duration": "15.000000", "start_time": "0.000000",
}]
print(json.dumps({"streams": streams, "format": {"duration": "15.000000"}}))
"##;

struct Workspace {
    root: PathBuf,
    out: PathBuf,
    storage: PathBuf,
    mock_ffmpeg: PathBuf,
    mock_ffprobe: PathBuf,
}

impl Workspace {
    fn new(label: &str) -> Self {
        let mut root = PathBuf::new();
        for _ in 0..64 {
            let seq = SEQ.fetch_add(1, Ordering::SeqCst);
            let candidate = std::env::temp_dir()
                .join(format!("slate-sla89-{label}-{}-{seq}", std::process::id()));
            match std::fs::create_dir(&candidate) {
                Ok(()) => {
                    root = candidate;
                    break;
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("create workspace: {e}"),
            }
        }
        assert!(!root.as_os_str().is_empty(), "unique workspace created");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700))
                .expect("chmod workspace");
        }
        let mock_ffmpeg = write_executable(&root, "mock-ffmpeg", &mock_script(MOCK_FFMPEG));
        let mock_ffprobe = write_executable(&root, "mock-ffprobe", &mock_script(MOCK_FFPROBE));
        let out = root.join("out");
        let storage = root.join("storage");
        std::fs::create_dir_all(&out).expect("create out dir");
        std::fs::create_dir_all(&storage).expect("create storage dir");
        Self {
            root,
            out,
            storage,
            mock_ffmpeg,
            mock_ffprobe,
        }
    }

    fn runs_db(&self) -> PathBuf {
        self.storage.join("slate.db")
    }
    fn artifacts_dir(&self) -> PathBuf {
        self.storage.join("artifacts")
    }
    fn open_runs(&self) -> LocalRunStore {
        LocalRunStore::open(self.runs_db()).expect("open run store")
    }
    fn open_artifacts(&self) -> LocalArtifactStore {
        LocalArtifactStore::new(self.artifacts_dir()).expect("open artifact store")
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn write_executable(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, body).expect("write mock binary");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700))
            .expect("chmod mock binary");
    }
    path
}

/// RAII uniquely-created temp MP4 handed to the export verifier.
struct VerifyTemp {
    path: PathBuf,
}

impl VerifyTemp {
    fn create(dir: &Path, bytes: &[u8]) -> Self {
        for _ in 0..64 {
            let seq = SEQ.fetch_add(1, Ordering::SeqCst);
            let candidate = dir.join(format!(".verify-{}-{seq}.mp4", std::process::id()));
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            if let Ok(mut file) = options.open(&candidate) {
                file.write_all(bytes).expect("write verify temp");
                return Self { path: candidate };
            }
        }
        panic!("could not create a unique verify temp file");
    }
}

impl Drop for VerifyTemp {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

use std::io::Write as _;

fn blob_snapshot(artifacts_dir: &Path) -> BTreeMap<String, String> {
    let blobs = artifacts_dir.join("blobs");
    let mut snapshot = BTreeMap::new();
    if let Ok(entries) = std::fs::read_dir(&blobs) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if let Ok(bytes) = std::fs::read(entry.path()) {
                snapshot.insert(name, sha256_hex(&bytes));
            }
        }
    }
    snapshot
}

// ---------------------------------------------------------------------------
// Story-room recorded backend helpers
// ---------------------------------------------------------------------------

fn story_beat(id: &str, order: u32, summary: &str, outcome: &str) -> StoryBeat {
    StoryBeat {
        beat_id: id.to_string(),
        order,
        summary: summary.to_string(),
        duration_seconds: 5,
        outcome: outcome.to_string(),
        fact_ids: Vec::new(),
        claims: Vec::new(),
    }
}

fn ref_for(snap: &SkillSnapshot, skill_id: &str) -> PinnedSkillRefRecord {
    PinnedSkillRefRecord::from_pinned(snap.pin_for(skill_id).expect("pin present"))
}

const ENDING_B: &str = "The five amber petals open fully and hold.";
const ENDING_A: &str = "The flower opens slowly and holds its bloom.";

fn last_drop_pitches(snap: &SkillSnapshot, cited: bool) -> Vec<WriterPitch> {
    let mk =
        |pitch_id: &str, skill: &str, premise: &str, summary: &str, ending: &str, prefix: &str| {
            WriterPitch {
                pitch_id: pitch_id.to_string(),
                writer_skill_ref: ref_for(snap, skill),
                premise: premise.to_string(),
                summary: summary.to_string(),
                beats: vec![
                    story_beat(
                        "b1",
                        1,
                        "Locked opening tableau; bead poised, flower closed.",
                        "Bead poised above the chute; flower still closed.",
                    ),
                    story_beat(
                        "b2",
                        2,
                        "Bead rolls left-to-right into the basin with a click.",
                        "Bead rests in the basin after contact.",
                    ),
                    story_beat(
                        &format!("{prefix}-b3"),
                        3,
                        "Response beat after contact.",
                        ending,
                    ),
                ],
                beat_order: vec!["b1".to_string(), "b2".to_string(), format!("{prefix}-b3")],
                narrative_facts: vec![
                    NarrativeFact {
                        fact_id: format!("{prefix}-bead"),
                        key: "bead.start".to_string(),
                        statement: "The cobalt bead balances above the chute.".to_string(),
                        contradicts_fact_id: None,
                    },
                    NarrativeFact {
                        fact_id: format!("{prefix}-flower"),
                        key: "flower.state".to_string(),
                        statement: "The mechanical flower is closed.".to_string(),
                        contradicts_fact_id: None,
                    },
                ],
                recurring_cast: vec!["cobalt bead".to_string(), "mechanical flower".to_string()],
                ending: ending.to_string(),
                alternate_endings: Vec::new(),
                duration_seconds: 15,
                claims: Vec::new(),
            }
        };
    let mut pitches = vec![
        mk(
            "pitch-a",
            WRITER_SKILL_IDS[0],
            "The Last Drop as a quiet anticipation arc.",
            "NARRATIVE-SIBLING-MARKER-A",
            ENDING_A,
            "a",
        ),
        mk(
            "pitch-b",
            WRITER_SKILL_IDS[1],
            "The Last Drop as pure kinetic composition.",
            "VISUAL-SIBLING-MARKER-B",
            ENDING_B,
            "b",
        ),
        mk(
            "pitch-c",
            WRITER_SKILL_IDS[2],
            "The Last Drop told backwards from the bloom.",
            "EXPERIMENTAL-SIBLING-MARKER-C",
            "Time reverses to the poised bead, then blooms.",
            "c",
        ),
    ];
    if cited {
        pitches[0].claims = vec![
            ClaimCitation {
                claim_id: "claim-input".into(),
                text: "The bead is the input.".into(),
                fact_id: Some("vf-input".into()),
            },
            ClaimCitation {
                claim_id: "claim-contact".into(),
                text: "Contact triggers output.".into(),
                fact_id: Some("vf-contact".into()),
            },
            ClaimCitation {
                claim_id: "claim-light".into(),
                text: "One segment lights.".into(),
                fact_id: Some("vf-light".into()),
            },
        ];
        pitches[0].beats[2].claims = vec![ClaimCitation {
            claim_id: "claim-beat-light".into(),
            text: "The segment lights after contact.".into(),
            fact_id: Some("vf-light".into()),
        }];
    }
    pitches
}

fn critic(selecting: &str) -> CriticEvaluation {
    let score = |weighted: f64| CriticScore {
        clarity: 4,
        originality: 4,
        visual_storytelling: 4,
        feasibility: 4,
        continuity: 4,
        weighted_total: weighted,
    };
    let mut scores = BTreeMap::new();
    scores.insert("pitch-a".to_string(), score(3.0));
    scores.insert("pitch-b".to_string(), score(4.8));
    scores.insert("pitch-c".to_string(), score(2.5));
    let mut reasons = BTreeMap::new();
    reasons.insert(
        "pitch-a".to_string(),
        "Anticipation arc buries the contact beat.".to_string(),
    );
    reasons.insert(
        "pitch-c".to_string(),
        "Reversed structure risks hiding the causal payoff.".to_string(),
    );
    CriticEvaluation {
        selected_pitch_id: selecting.to_string(),
        rationale:
            "The selected pitch stages cause, contact, and payoff most clearly within budget."
                .to_string(),
        scores,
        rejection_reasons: reasons,
        unsupported_claim_ids: Vec::new(),
        flagged_contradictions: Vec::new(),
    }
}

fn director(facts: Vec<VerifiedFact>) -> DirectorBriefOutput {
    DirectorBriefOutput {
        intent: "One small arrival wakes the workshop in a single wordless arc.".to_string(),
        premise_constraints: vec![
            "Preserve left-to-right motion until basin contact.".to_string(),
            "Show the payoff visibly; never narrate it.".to_string(),
        ],
        duration_budget_seconds: 60,
        recurring_cast: vec!["cobalt bead".to_string(), "mechanical flower".to_string()],
        verified_facts: facts,
    }
}

fn explainer_facts() -> Vec<VerifiedFact> {
    vec![
        VerifiedFact {
            fact_id: "vf-input".into(),
            statement: "The cobalt bead is the input.".into(),
        },
        VerifiedFact {
            fact_id: "vf-contact".into(),
            statement: "Basin contact triggers the output.".into(),
        },
        VerifiedFact {
            fact_id: "vf-light".into(),
            statement: "One gauge segment lights after contact.".into(),
        },
    ]
}

fn recorded_backend(
    pitches: Vec<WriterPitch>,
    evaluation: CriticEvaluation,
    facts: Vec<VerifiedFact>,
) -> RecordedStoryRoomBackend {
    let mut backend = RecordedStoryRoomBackend::new();
    backend.with_director(director(facts));
    for (skill_id, pitch) in WRITER_SKILL_IDS.iter().zip(pitches) {
        backend.with_writer(skill_id, pitch);
    }
    backend.with_critic(evaluation);
    backend
}

// ---------------------------------------------------------------------------
// Chunk 0 adapters over the real storage stores (SLA-83 pattern)
// ---------------------------------------------------------------------------

fn category_of_kind(kind: DirectoryAssetKind) -> Result<EntityCategory, ChunkZeroError> {
    match kind {
        DirectoryAssetKind::Character => Ok(EntityCategory::Cast),
        DirectoryAssetKind::Environment => Ok(EntityCategory::SetLocation),
        DirectoryAssetKind::Prop => Ok(EntityCategory::Prop),
        other => Err(ChunkZeroError::Directory {
            reason: format!("kind {} is outside chunk zero scope", other.as_str()),
        }),
    }
}

struct DirectoryAdapter {
    store: ProjectDirectoryStore,
}

impl DirectoryResolver for DirectoryAdapter {
    fn lookup_pinned(
        &self,
        project_id: &ProjectId,
        entity_id: &str,
    ) -> Result<Option<PinnedDirectoryEntry>, ChunkZeroError> {
        match self.store.get_latest(project_id, entity_id) {
            Ok(entry) => Ok(Some(PinnedDirectoryEntry {
                project_id: entry.project_id.clone(),
                entity_id: entry.asset_id.clone(),
                category: category_of_kind(entry.kind)?,
                revision: entry.revision,
                content_hash: entry.content_hash.clone(),
                title: entry.title.clone(),
            })),
            Err(DirectoryError::NotFound { .. }) => Ok(None),
            Err(e) => Err(ChunkZeroError::Directory {
                reason: e.to_string(),
            }),
        }
    }
}

fn kind_of(category: EntityCategory) -> DirectoryAssetKind {
    match category {
        EntityCategory::Cast => DirectoryAssetKind::Character,
        EntityCategory::SetLocation => DirectoryAssetKind::Environment,
        EntityCategory::Prop => DirectoryAssetKind::Prop,
    }
}

struct StagerAdapter {
    store: AssetPromotionStore,
}

impl CandidatePromotionStager for StagerAdapter {
    fn stage_candidate(&self, candidate: &ChunkZeroCandidate) -> Result<String, ChunkZeroError> {
        let staged = StagedAssetCandidate {
            proposal_id: candidate.proposal_id.clone(),
            project_id: candidate.project_id.clone(),
            short_id: candidate.short_id.clone(),
            run_id: candidate.run_id.clone(),
            target_asset_id: candidate.entity_id.clone(),
            local_asset_id: candidate.entity_id.clone(),
            kind: kind_of(candidate.category),
            expected_base_revision: candidate.expected_base_revision,
            title: candidate.title.clone(),
            summary: if candidate.summary.is_empty() {
                "chunk zero designed asset".to_string()
            } else {
                candidate.summary.clone()
            },
            source: AssetSource {
                origin_kind: "chunk-zero-design".to_string(),
                reference: format!("runs/{}/{}", candidate.run_id.as_str(), candidate.entity_id),
                license_or_terms: "project-owned".to_string(),
            },
            usage_permissions: UsagePermissions::unrestricted(),
            tags: vec!["chunk-zero".to_string()],
            content_hash: candidate.content_hash.clone(),
            provenance_artifact_hash: candidate.provenance_artifact_hash.clone(),
            status: PromotionStatus::Staged,
        };
        let stored =
            self.store
                .stage_promotion_candidate(&staged)
                .map_err(|e| ChunkZeroError::Staging {
                    reason: e.to_string(),
                })?;
        Ok(stored.proposal_id)
    }
}

struct ScriptedDesigner {
    kind: DesignPassKind,
}

impl ScriptedDesigner {
    fn run(&self, input: &DesignPassInput) -> Result<DesignPassOutput, ChunkZeroError> {
        assert_eq!(input.category, self.kind.category());
        let pinned: BTreeSet<&str> = input
            .pinned_entities
            .iter()
            .map(|e| e.entity_id.as_str())
            .collect();
        let entities: Vec<DesignedEntity> = input
            .required_entities
            .iter()
            .filter(|need| !pinned.contains(need.entity_id.as_str()))
            .map(|need| {
                let title = if need.title.is_empty() {
                    need.entity_id.clone()
                } else {
                    need.title.clone()
                };
                DesignedEntity::new(
                    need.entity_id.clone(),
                    need.category,
                    title,
                    hash_of(format!("designed:{}", need.entity_id).as_bytes()),
                )
                .with_summary("designed in chunk zero")
            })
            .collect();
        Ok(DesignPassOutput::new(self.kind, entities))
    }
}

impl CastDesignPass for ScriptedDesigner {
    fn design_cast(&self, input: &DesignPassInput) -> Result<DesignPassOutput, ChunkZeroError> {
        self.run(input)
    }
}
impl EnvironmentDesignPass for ScriptedDesigner {
    fn design_environment(
        &self,
        input: &DesignPassInput,
    ) -> Result<DesignPassOutput, ChunkZeroError> {
        self.run(input)
    }
}
impl PropDesignPass for ScriptedDesigner {
    fn design_prop(&self, input: &DesignPassInput) -> Result<DesignPassOutput, ChunkZeroError> {
        self.run(input)
    }
}

// ---------------------------------------------------------------------------
// Continuity writer, chunk-stage executor, telemetry helpers
// ---------------------------------------------------------------------------

struct CleanWriter;

impl ChunkScriptWriter for CleanWriter {
    fn write_chunk(
        &mut self,
        request: &ChunkWriterRequest,
    ) -> Result<ChunkDraft, ChunkContinuityError> {
        let prev = &request.previous_handoff;
        Ok(ChunkDraft {
            chunk_id: request.planned_chunk.chunk_id,
            covered_beat_ids: request.planned_chunk.beat_ids.clone(),
            entry_facts: prev.ending_facts.clone(),
            entry_poses: prev.character_poses.clone(),
            entry_prop_states: prev.prop_states.clone(),
            entry_unresolved_threads: prev.unresolved_threads.clone(),
            has_screen_transition: false,
            referenced_props: prev
                .prop_states
                .iter()
                .filter(|(_, s)| s.present)
                .map(|(id, _)| id.clone())
                .collect(),
            referenced_characters: prev.character_poses.keys().cloned().collect(),
            dialogue_lines: Vec::new(),
            exit_handoff: ContinuityHandoff {
                ending_facts: prev.ending_facts.clone(),
                character_poses: prev.character_poses.clone(),
                prop_states: prev.prop_states.clone(),
                unresolved_threads: prev.unresolved_threads.clone(),
                next_required_beat_id: request.expected_next_beat_id.clone(),
            },
        })
    }
}

fn continuity_bible(explainer: bool) -> PinnedProductionBible {
    let mut poses = BTreeMap::new();
    poses.insert(
        "char:bead".to_string(),
        CharacterPoseState {
            character_id: "char:bead".to_string(),
            location_id: "loc:workshop-chute".to_string(),
            screen_side: ScreenSide::Left,
            position: [-0.82, 0.0, 0.0],
            facing: "right".to_string(),
            pose_label: "balanced above chute".to_string(),
        },
    );
    let prop = |id: &str, holder: &str, label: &str| PropState {
        prop_id: id.to_string(),
        holder_or_location: holder.to_string(),
        state_label: label.to_string(),
        present: true,
    };
    let mut props = BTreeMap::new();
    let mut entities = vec![
        ChunkBibleEntity {
            entity_id: "char:bead".to_string(),
            kind: BibleEntityKind::Character,
            label: "Cobalt bead".to_string(),
        },
        ChunkBibleEntity {
            entity_id: "loc:workshop-chute".to_string(),
            kind: BibleEntityKind::Location,
            label: "Workshop chute set".to_string(),
        },
        ChunkBibleEntity {
            entity_id: "prop:chute".to_string(),
            kind: BibleEntityKind::Prop,
            label: "Inclined chute".to_string(),
        },
        ChunkBibleEntity {
            entity_id: "prop:basin".to_string(),
            kind: BibleEntityKind::Prop,
            label: "Receiving basin".to_string(),
        },
    ];
    props.insert(
        "prop:chute".to_string(),
        prop("prop:chute", "loc:workshop-chute", "inclined"),
    );
    props.insert(
        "prop:basin".to_string(),
        prop("prop:basin", "loc:workshop-chute", "empty"),
    );
    if explainer {
        entities.push(ChunkBibleEntity {
            entity_id: "prop:gauge".to_string(),
            kind: BibleEntityKind::Prop,
            label: "One-segment gauge".to_string(),
        });
        entities.push(ChunkBibleEntity {
            entity_id: NEW_ASSET_ID.to_string(),
            kind: BibleEntityKind::Prop,
            label: "Gauge callout overlay".to_string(),
        });
        props.insert(
            "prop:gauge".to_string(),
            prop("prop:gauge", "loc:workshop-chute", "segment off"),
        );
        props.insert(
            NEW_ASSET_ID.to_string(),
            prop(NEW_ASSET_ID, "loc:workshop-chute", "callout visible"),
        );
    } else {
        entities.push(ChunkBibleEntity {
            entity_id: "prop:flower".to_string(),
            kind: BibleEntityKind::Prop,
            label: "Mechanical flower".to_string(),
        });
        props.insert(
            "prop:flower".to_string(),
            prop("prop:flower", "loc:workshop-chute", "drooping closed"),
        );
    }
    let mut facts = BTreeMap::new();
    facts.insert("bead".to_string(), "poised above chute".to_string());
    facts.insert("contact".to_string(), "pending".to_string());
    PinnedProductionBible {
        setup: SetupChunk::untimed(),
        entities,
        initial_facts: facts,
        initial_poses: poses,
        initial_prop_states: props,
        initial_unresolved_threads: BTreeSet::from(["thread:contact".to_string()]),
    }
}

#[derive(Clone, Default)]
struct ChunkStageExecutor {
    contents: BTreeMap<String, Vec<u8>>,
    fail_subjects: Arc<Mutex<BTreeSet<String>>>,
    calls: Arc<Mutex<BTreeMap<String, usize>>>,
}

impl ChunkStageExecutor {
    fn calls_for(&self, subject: &str) -> usize {
        self.calls
            .lock()
            .expect("calls lock")
            .get(subject)
            .copied()
            .unwrap_or(0)
    }
}

impl RecoverableStageExecutor for ChunkStageExecutor {
    fn execute<'a>(
        &'a self,
        ctx: StageExecutionContext,
    ) -> Pin<Box<dyn Future<Output = Result<StageWorkOutput, StageFailure>> + Send + 'a>> {
        let subject = ctx.subject.as_str().to_string();
        let contents = self.contents.clone();
        let fail_subjects = self.fail_subjects.clone();
        let calls = self.calls.clone();
        Box::pin(async move {
            *calls
                .lock()
                .expect("calls lock")
                .entry(subject.clone())
                .or_insert(0) += 1;
            if fail_subjects.lock().expect("fail lock").remove(&subject) {
                return Err(StageFailure::invalid_output(format!(
                    "injected continuity contradiction at {subject} boundary"
                )));
            }
            let content = contents
                .get(&subject)
                .cloned()
                .unwrap_or_else(|| format!("chunk stage {subject}").into_bytes());
            Ok(StageWorkOutput::new(content, "application/json"))
        })
    }
}

fn chunk_work(run_id: &RunId, proj: &ProjectId, short_id: &ShortId, subject: &str) -> StageWork {
    StageWork::new(
        run_id.clone(),
        proj.clone(),
        short_id.clone(),
        StageId::new("chunk-script".to_string()).expect("stage id"),
        SubjectKey::new(subject.to_string()).expect("subject key"),
        Revision::new(1),
    )
}

#[allow(clippy::too_many_arguments)]
fn record_attempt(
    ledger: &mut ProductionTelemetryLedger,
    proj: &ProjectId,
    run_id: &RunId,
    stage_name: &str,
    subject: &str,
    attempt: &str,
    outcome: StageAttemptOutcome,
    hashes: Vec<ContentHash>,
) {
    let request_key =
        RequestKey::new(format!("{run_id}:{stage_name}:{subject}:1")).expect("request key");
    ledger
        .record_attempt(StageAttemptTelemetry {
            project_id: proj.clone(),
            run_id: run_id.clone(),
            stage_id: StageId::new(stage_name.to_string()).expect("stage id"),
            subject_id: SubjectKey::new(subject.to_string()).expect("subject"),
            attempt_id: AttemptId::new(attempt.to_string()).expect("attempt id"),
            request_key,
            duration_ms: 1,
            reserved_cost: 0,
            actual_cost: ObservedCost::exact_zero("USD"),
            provider_usage: None,
            artifact_hashes: hashes,
            outcome,
        })
        .expect("record telemetry attempt");
}

async fn transition_lifecycle(
    store: &LocalRunStore,
    run_id: &RunId,
    to: RunLifecycle,
    expected_from: RunLifecycle,
) {
    let record = store.load_run(run_id).await.expect("load run");
    assert_eq!(
        record.lifecycle(),
        expected_from,
        "run {run_id} must be {expected_from:?} before transition to {to:?}"
    );
    store
        .transition_run_lifecycle(run_id, record.revision(), to)
        .await
        .expect("transition run lifecycle");
}

// ---------------------------------------------------------------------------
// Planner / shot-plan composition
// ---------------------------------------------------------------------------

fn plan_from_outline(artifact: &StoryRoomArtifact) -> ChunkPlan {
    let fps = Fps::new(24).expect("fps");
    let mut beats: Vec<OutlineBeat> = Vec::new();
    let mut cursor: u32 = 0;
    for beat_id in &artifact.outline.beat_order {
        let beat = artifact
            .outline
            .beats
            .iter()
            .find(|b| &b.beat_id == beat_id)
            .expect("outline beat present");
        let end = cursor + beat.duration_seconds * fps.value();
        beats.push(OutlineBeat {
            beat_id: beat_id.clone(),
            scene_id: "scene:workshop".to_string(),
            location_id: "loc:workshop-chute".to_string(),
            frame_range: FrameRange::new(cursor, end).expect("beat range"),
            dialogue_turn_group: None,
            estimated_context_tokens: 10,
            dialogue_word_count: 0,
            cast_ids: vec!["char:bead".to_string()],
            estimated_shots: 1,
            shot_complexity_score: 5,
            is_natural_boundary_after: false,
            entry_state: BTreeMap::new(),
            exit_state: BTreeMap::new(),
        });
        cursor = end;
    }
    let input = StoryOutlineInput {
        fps,
        beats,
        budget: ChunkPlanningBudget::new(15, 10_000, 10_000, 10, 10).expect("budget"),
    };
    let beat_ids: Vec<String> = input.beats.iter().map(|b| b.beat_id.clone()).collect();
    let plan = plan_chunks(&input).expect("chunk plan");
    assert_eq!(plan.total_frames(), 360, "story plan is 360 frames");
    assert_eq!(
        plan.setup.screen_time_frames(),
        0,
        "Chunk 0 adds no screen time"
    );
    assert!(plan.setup.frame_range().is_none(), "Chunk 0 is untimed");
    assert!(
        plan.every_beat_present_once(&beat_ids),
        "every story beat planned exactly once"
    );
    assert!(plan.chunks.len() >= 2, "plan has at least two timed chunks");
    plan
}

fn approved_script(
    short_id: &ShortId,
    explainer: bool,
    plan: &ChunkPlan,
) -> (ApprovedScript, PinnedEntityCatalog) {
    let action = |id: &str, desc: &str, assets: &[&str], actors: &[&str], dir: ScreenDirection| {
        ScriptAction::new(
            id.to_string(),
            desc.to_string(),
            ids(assets),
            ids(actors),
            dir,
        )
    };
    let mut chunks: Vec<ApprovedChunkScript> = Vec::new();
    for planned in &plan.chunks {
        let range = planned.frame_range;
        let beat_id = planned.beat_ids[0].clone();
        let (actions, cues): (Vec<ScriptAction>, Vec<ScriptLineCue>) = match planned.index {
            1 => (
                vec![action(
                    "action:bead-waits",
                    "Cobalt bead waits balanced above the chute",
                    &["bead@3", "chute@2"],
                    &[],
                    ScreenDirection::Stationary,
                )],
                vec![],
            ),
            2 => (
                vec![action(
                    "action:bead-rolls",
                    "Bead rolls left to right down the chute into the basin",
                    &["bead@3", "chute@2", "basin@1"],
                    &[],
                    ScreenDirection::LeftToRight,
                )],
                vec![ScriptLineCue::new(
                    "cue:contact-click".to_string(),
                    "speaker:narrator".to_string(),
                    "Click.".to_string(),
                    FrameRange::new(108, 114).expect("cue range"),
                )],
            ),
            _ => {
                if explainer {
                    (
                        vec![action(
                            "action:gauge-lights",
                            "Gauge segment lights and the callout overlay appears",
                            &["local:gauge@1", "gauge-callout@1"],
                            &[],
                            ScreenDirection::Stationary,
                        )],
                        vec![],
                    )
                } else {
                    (
                        vec![action(
                            "action:flower-blooms",
                            "Five-petaled flower unfolds to bloom and holds",
                            &["flower@1", "basin@1"],
                            &["cast:flower"],
                            ScreenDirection::Stationary,
                        )],
                        vec![],
                    )
                }
            }
        };
        chunks.push(ApprovedChunkScript::new(
            planned.chunk_id,
            range,
            vec![ApprovedBeatScript::new(
                beat_id,
                planned.chunk_id,
                "set:workshop-chute".to_string(),
                range,
                actions,
                cues,
            )],
        ));
    }
    let script = ApprovedScript::from_chunks(short_id.clone(), Fps::new(24).expect("fps"), chunks)
        .expect("approved script validates");
    let catalog = if explainer {
        PinnedEntityCatalog::new(
            ids(&["set:workshop-chute"]),
            ids(&[]),
            ids(&[]),
            ids(&[
                "bead@3",
                "chute@2",
                "basin@1",
                "local:gauge@1",
                "gauge-callout@1",
            ]),
            ids(&["speaker:narrator"]),
        )
    } else {
        PinnedEntityCatalog::new(
            ids(&["set:workshop-chute"]),
            ids(&["cast:flower"]),
            ids(&[]),
            ids(&["bead@3", "chute@2", "basin@1", "flower@1"]),
            ids(&["speaker:narrator"]),
        )
    }
    .expect("catalog validates");
    (script, catalog)
}

// ---------------------------------------------------------------------------
// Audio synthesis (deterministic recorded PCM, from audio-cues.json ranges)
// ---------------------------------------------------------------------------

fn sine_stereo(freq_hz: f64, amplitude: i16, frames: usize) -> Vec<u8> {
    let mut samples = Vec::with_capacity(frames * 2);
    for i in 0..frames {
        let t = i as f64 / 48_000.0;
        let v = (f64::from(amplitude) * (2.0 * std::f64::consts::PI * freq_hz * t).sin()).round()
            as i16;
        samples.push(v);
        samples.push(v);
    }
    encode_pcm16_wav(&samples, 2, 48_000)
}

fn click_stereo(amplitude: i16, frames: usize) -> Vec<u8> {
    let tau = 0.015 * 48_000.0;
    let mut samples = Vec::with_capacity(frames * 2);
    for i in 0..frames {
        let decay = (-(i as f64) / tau).exp();
        let osc = (2.0 * std::f64::consts::PI * 2400.0 * i as f64 / 48_000.0).cos();
        let v = (f64::from(amplitude) * decay * osc).round() as i16;
        samples.push(v);
        samples.push(v);
    }
    encode_pcm16_wav(&samples, 2, 48_000)
}

async fn put_project_wide(
    store: &LocalArtifactStore,
    proj: &ProjectId,
    stage: &str,
    media_type: &str,
    content: Vec<u8>,
) -> ArtifactRef {
    store
        .put(PutArtifact {
            content,
            media_type: media_type.to_string(),
            grant: NewArtifactGrant {
                project_id: proj.clone(),
                run_id: None,
                producing_stage: StageId::new(stage.to_string()).expect("stage id"),
            },
        })
        .await
        .expect("put artifact")
}

// ---------------------------------------------------------------------------
// Main end-to-end evaluation
// ---------------------------------------------------------------------------

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn unattended_story_then_explainer_with_promotion_and_recovery() {
    std::env::remove_var("SLATE_PROVIDER_API_KEY");
    assert!(
        std::env::var_os("SLATE_PROVIDER_API_KEY").is_none(),
        "offline proof: provider key must be unset"
    );

    let ws = Workspace::new("sla89");
    let proj = project();
    let story_short = short(STORY_SHORT);
    let explainer_short = short(EXPLAINER_SHORT);
    let run1 = run(RUN1);
    let run2 = run(RUN2);
    let fps24 = Fps::new(24).expect("fps");

    // Shared durable stores for both shorts.
    let directory = ProjectDirectoryStore::open(ws.storage.join("project-directory.sqlite"))
        .expect("directory");
    let promotions =
        AssetPromotionStore::open(ws.storage.join("promotions.sqlite")).expect("promotions");
    let manifests =
        RunManifestStore::open(ws.storage.join("run-manifests.sqlite")).expect("manifests");
    let provenance = ArtifactProvenanceStore::open_at(
        ws.storage.join("prov-artifacts"),
        ws.storage.join("provenance.sqlite"),
    )
    .expect("provenance");

    // The shared Last Drop workshop set, pinned in the directory.
    let shared_set: [(&str, DirectoryAssetKind, &str); 5] = [
        (
            "set:workshop-chute",
            DirectoryAssetKind::Environment,
            "workshop-chute-set-v1",
        ),
        ("char:bead", DirectoryAssetKind::Character, "cobalt-bead-v1"),
        ("prop:chute", DirectoryAssetKind::Prop, "chute-v1"),
        ("prop:basin", DirectoryAssetKind::Prop, "basin-v1"),
        ("prop:flower", DirectoryAssetKind::Prop, "flower-v1"),
    ];
    for (asset_id, kind, seed) in &shared_set {
        directory
            .register(&DirectoryEntry {
                project_id: proj.clone(),
                asset_id: (*asset_id).to_string(),
                kind: *kind,
                revision: Revision::new(1),
                title: format!("title {asset_id}"),
                summary: "shared Last Drop workshop set asset".to_string(),
                source: AssetSource {
                    origin_kind: "creator-upload".to_string(),
                    reference: format!("refs/{asset_id}"),
                    license_or_terms: "project-owned".to_string(),
                },
                usage_permissions: UsagePermissions::unrestricted(),
                tags: vec!["shared-set".to_string()],
                content_hash: hash_of(seed.as_bytes()),
                created_at_ms: 1_700_000_000_000,
            })
            .expect("register shared set asset");
    }

    let registry = VersionedSkillRegistry::from_builtin_dir(&repo_root().join("skills"))
        .expect("built-in skills load");
    let snapshot1 = registry.snapshot_for_run(&proj).expect("snapshot 1");
    let director_pin1 = snapshot1
        .pin_for(DIRECTOR_SKILL_ID)
        .expect("director pin 1")
        .clone();
    assert_eq!(director_pin1.version, "1.0.0", "Run 1 pins director v1");
    assert!(
        !snapshot1
            .resolve(DIRECTOR_SKILL_ID)
            .expect("director pkg 1")
            .instructions
            .contains(DIRECTOR_MARKER),
        "Run 1 director instructions have no promoted rule yet"
    );

    let artifacts = ws.open_artifacts();

    // --- Run 1, step 1: unattended story room ------------------------------
    let brief1 = StoryBrief {
        project_id: proj.clone(),
        short_id: story_short.clone(),
        run_id: run1.clone(),
        format: ShortFormat::NarrativeStory,
        premise: "The Last Drop: a cobalt bead rolls into a basin and wakes a mechanical flower."
            .to_string(),
        audience: "Viewers who enjoy concise tactile visual stories.".to_string(),
        duration_budget_seconds: 60,
        fps: 24,
        canon_refs: vec!["set:workshop-chute@1".to_string(), "bead@3".to_string()],
        verified_facts: Vec::new(),
    };
    let mut backend1 = recorded_backend(
        last_drop_pitches(&snapshot1, false),
        critic("pitch-b"),
        Vec::new(),
    );
    let story_store1 = StoryRoomStore::new();
    let artifact1 = run_story_room(&brief1, &snapshot1, &mut backend1, &story_store1)
        .expect("Run 1 story room succeeds unattended");
    assert_eq!(artifact1.format, ShortFormat::NarrativeStory);
    assert_eq!(artifact1.outline.selected_pitch_id, "pitch-b");
    assert_eq!(artifact1.outline.duration_seconds, 15);
    let director_req1 = backend1.requests_for(StoryRoomStage::CreativeDirector, DIRECTOR_SKILL_ID);
    assert_eq!(director_req1.len(), 1);
    assert_eq!(director_req1[0].skill_ref.version, "1.0.0");
    assert!(!director_req1[0]
        .skill_instructions
        .contains(DIRECTOR_MARKER));

    // --- Run 1, step 2: pinned manifest (shared set + v1 skills) -----------
    let shared_requests1: Vec<SharedAssetRequest> = shared_set
        .iter()
        .map(|(asset_id, _, _)| SharedAssetRequest::latest(*asset_id))
        .collect();
    let manifest1 = manifests
        .pin_run_manifest(
            &directory,
            &proj,
            &story_short,
            &run1,
            &shared_requests1,
            &[],
            &snapshot1.pins(),
        )
        .expect("pin Run 1 manifest");
    assert_eq!(manifest1.shared_entries.len(), shared_set.len());
    assert_eq!(manifest1.skills.len(), snapshot1.len());
    assert_eq!(
        manifest1
            .skills
            .iter()
            .find(|s| s.skill_id == DIRECTOR_SKILL_ID)
            .expect("director in manifest1")
            .version,
        "1.0.0"
    );

    // --- Run 1, step 3: Chunk 0 bible over the shared directory ------------
    let needs1 = vec![
        OutlineEntityNeed::new("set:workshop-chute", EntityCategory::SetLocation),
        OutlineEntityNeed::new("char:bead", EntityCategory::Cast),
        OutlineEntityNeed::new("prop:chute", EntityCategory::Prop),
        OutlineEntityNeed::new("prop:basin", EntityCategory::Prop),
        OutlineEntityNeed::new("prop:flower", EntityCategory::Prop),
    ];
    let directory_adapter = DirectoryAdapter {
        store: directory.clone(),
    };
    let stager = StagerAdapter {
        store: promotions.clone(),
    };
    let cast_pass = ScriptedDesigner {
        kind: DesignPassKind::Cast,
    };
    let env_pass = ScriptedDesigner {
        kind: DesignPassKind::Environment,
    };
    let prop_pass = ScriptedDesigner {
        kind: DesignPassKind::Prop,
    };
    let report0_1 = assemble_chunk_zero(
        &ChunkZeroRequest::new(
            proj.clone(),
            story_short.clone(),
            run1.clone(),
            needs1.clone(),
        ),
        &directory_adapter,
        &cast_pass,
        &env_pass,
        &prop_pass,
        &stager,
        &artifacts,
    )
    .await
    .expect("Run 1 Chunk 0 assembly");
    verify_ready_for_timed_work(&report0_1.bible, &needs1).expect("Run 1 Chunk 0 ready");
    assert_eq!(report0_1.setup_chunk().screen_time_frames(), 0);
    assert_eq!(report0_1.setup_chunk().speech_in_edit_frames(), 0);
    assert_eq!(report0_1.setup_chunk().captions_in_edit(), 0);
    assert_eq!(report0_1.pinned_entity_ids.len(), needs1.len());
    artifacts
        .verify(&report0_1.artifact_ref)
        .await
        .expect("bible 1 verifies");

    // --- Run 1, step 4: planner + continuity -------------------------------
    let plan1 = plan_from_outline(&artifact1);
    let bible1 = continuity_bible(false);
    bible1.validate().expect("continuity bible 1 validates");
    let mut writer1 = CleanWriter;
    let continuity1 = ContinuityExecutionEngine::new(ChunkRepairPolicy::new(2))
        .execute(&mut writer1, &bible1, &plan1)
        .expect("Run 1 continuity executes cleanly");
    assert_eq!(continuity1.chunks.len(), plan1.chunks.len());
    for planned in &plan1.chunks {
        assert_eq!(
            continuity1.calls_for(planned.chunk_id),
            1,
            "clean chunk called once"
        );
    }
    assert_eq!(continuity1.total_repairs(), 0);

    // --- Run 1, step 5: timed shot plan compiles to the edit timeline ------
    let (script1, catalog1) = approved_script(&story_short, false, &plan1);
    let policy =
        CameraDirectionPolicy::new(CameraSide::Left, ScreenDirection::LeftToRight, 0.0, true)
            .expect("camera policy");
    let shot_plan1 =
        plan_shot_plan_deterministically(&script1, &catalog1, &policy).expect("Run 1 shot plan");
    let compiled1 = validate_and_compile_shot_plan(&script1, &catalog1, &shot_plan1)
        .expect("Run 1 shot plan compiles");
    assert_eq!(compiled1.edit_timeline.total_frames, 360);
    assert_eq!(compiled1.edit_timeline.fps, fps24);
    assert!(
        compiled1
            .edit_timeline
            .voice_cues
            .iter()
            .any(|c| c.cue_id == "cue:contact-click" && c.absolute_range.start() == 228),
        "contact cue lands at frame 228: {:?}",
        compiled1.edit_timeline.voice_cues
    );

    // --- Run 1, step 6: animatic preview auto-advances ---------------------
    let animatic_docs = build_last_drop_shots();
    let expectation = |shot_id: &str, start: i64, end: i64, subjects: &[&str]| {
        let mut e = PlannedShotExpectation::new(
            shot_id,
            start,
            end,
            subjects
                .iter()
                .map(|s| SubjectRequirement::required(*s))
                .collect(),
        );
        e.continuity_key = Some("bench".to_string());
        e
    };
    let mut shot2_expectation = expectation("shot:2", 120, 240, &["node:bead", "node:basin"]);
    shot2_expectation.expected_screen_direction = Some(ScreenDirection::LeftToRight);
    let animatic_plan = AnimaticPlan::new(vec![
        expectation("shot:1", 0, 120, &["node:bead", "node:flower"]),
        shot2_expectation,
        expectation("shot:3", 240, 360, &["node:bead", "node:flower"]),
    ])
    .expect("animatic plan");
    let animatic = run_animatic_preview(
        &animatic_docs,
        &animatic_plan,
        &AnimaticConfig::default(),
        &PreviewPolicy::default(),
    )
    .expect("animatic preview runs");
    assert_eq!(animatic.decision, PreviewDecision::AutoAdvance);
    assert!(animatic.passed(), "diagnostics: {:?}", animatic.diagnostics);
    assert_eq!(animatic.manifest.keyframes.len(), 9);
    assert_eq!(animatic.manifest.total_frames, 360);

    // --- Run 1, step 7: chunk stages through the recovery runner -----------
    let mut contents1: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    contents1.insert(
        "chunk:0".to_string(),
        format!(
            "chunk-zero bible={} pinned={}",
            report0_1.bible.content_hash.as_str(),
            report0_1.pinned_entity_ids.join(",")
        )
        .into_bytes(),
    );
    for draft in &continuity1.chunks {
        contents1.insert(
            draft.chunk_id.to_string(),
            format!(
                "run={} chunk={} beats={} dialogue_lines={} facts={:?}",
                RUN1,
                draft.chunk_id,
                draft.covered_beat_ids.join(","),
                draft.dialogue_lines.len(),
                draft.exit_handoff.ending_facts
            )
            .into_bytes(),
        );
    }
    let mut ledger1 = ProductionTelemetryLedger::new(proj.clone(), run1.clone());
    let chunk_executor1 = ChunkStageExecutor {
        contents: contents1.clone(),
        fail_subjects: Arc::new(Mutex::new(BTreeSet::new())),
        calls: Arc::new(Mutex::new(BTreeMap::new())),
    };
    let mut subjects1 = vec!["chunk:0".to_string()];
    subjects1.extend(plan1.chunks.iter().map(|c| c.chunk_id.to_string()));
    {
        let runs = ws.open_runs();
        let arts = ws.open_artifacts();
        let runner =
            RecoverableStageRunner::with_policy(runs.clone(), arts, RecoveryPolicy::new(2, 0));
        for subject in &subjects1 {
            let work = chunk_work(&run1, &proj, &story_short, subject);
            let report = runner
                .execute(&work, &chunk_executor1)
                .await
                .expect("Run 1 chunk stage executes");
            assert!(
                report.is_completed(),
                "Run 1 {subject} completed: {report:?}"
            );
            assert!(
                !report.is_reused_completed(),
                "Run 1 {subject} freshly executed"
            );
            assert_eq!(chunk_executor1.calls_for(subject), 1);
            let hashes: Vec<ContentHash> = report
                .output_refs()
                .expect("chunk outputs")
                .iter()
                .map(|r| r.hash.clone())
                .collect();
            record_attempt(
                &mut ledger1,
                &proj,
                &run1,
                "chunk-script",
                subject,
                &format!("{subject}-attempt-1"),
                StageAttemptOutcome::Succeeded,
                hashes,
            );
        }
        let _ = runs;
    }

    // --- Run 1, step 8: proven media path (benchmark + mix + encode) -------
    let manifest = slate_app::last_drop::load_production_manifest(&fixture_manifest())
        .expect("fixed Last Drop manifest loads");
    assert_eq!(manifest.title, "The Last Drop");
    assert_eq!(manifest.frame_count, 360);
    assert_eq!(manifest.audio_cues.len(), 4);

    let bench_config = BenchmarkConfig {
        width_px: 54,
        height_px: 96,
        ..BenchmarkConfig::default()
    };
    let bench = run_three_shot_benchmark(&bench_config)
        .await
        .expect("Run 1 benchmark render");
    assert_eq!(bench.frame_count(), 360);
    assert!(
        bench.pose_verification.is_ok(),
        "{:?}",
        bench.pose_verification.failures
    );
    assert_eq!(bench.preview_decision, PreviewDecision::AutoAdvance);
    validate_benchmark_frame_ordering(&bench.frames).expect("Run 1 frames ordered");
    let mut frame_records1: Vec<FrameRecord> = Vec::new();
    let mut story_frame_bytes: Vec<Vec<u8>> = Vec::new();
    for frame in &bench.frames {
        let artifact = put_project_wide(
            &artifacts,
            &proj,
            "render-frames",
            "image/png",
            frame.png_bytes.clone(),
        )
        .await;
        frame_records1.push(FrameRecord {
            frame_index: frame.frame_index,
            artifact_ref: artifact,
        });
        story_frame_bytes.push(frame.png_bytes.clone());
    }
    let contact_ref = put_project_wide(
        &artifacts,
        &proj,
        "render-frames",
        "image/png",
        bench.contact_sheet.png_bytes.clone(),
    )
    .await;
    assert!(bench
        .contact_sheet
        .png_bytes
        .starts_with(&[0x89, b'P', b'N', b'G']));

    // Layered PCM mix from the fixture cue sheet ranges.
    let cue_by_id = |id: &str| {
        manifest
            .audio_cues
            .iter()
            .find(|c| c.id == id)
            .unwrap_or_else(|| panic!("cue {id} present"))
            .clone()
    };
    let room_spec = cue_by_id("cue:room-tone");
    let roll_spec = cue_by_id("cue:bead-roll");
    let click_spec = cue_by_id("cue:contact-click");
    let bloom_spec = cue_by_id("cue:bloom-chime");
    let frames_of = |start: u32, end: u32| ((end - start) * 2000) as usize;
    let room_clip = put_project_wide(
        &artifacts,
        &proj,
        "mix-audio",
        "audio/wav",
        sine_stereo(
            110.0,
            500,
            frames_of(room_spec.start_frame, room_spec.end_frame),
        ),
    )
    .await;
    let roll_clip = put_project_wide(
        &artifacts,
        &proj,
        "mix-audio",
        "audio/wav",
        sine_stereo(
            220.0,
            1200,
            frames_of(roll_spec.start_frame, roll_spec.end_frame),
        ),
    )
    .await;
    let click_clip = put_project_wide(
        &artifacts,
        &proj,
        "mix-audio",
        "audio/wav",
        click_stereo(
            16_000,
            frames_of(click_spec.start_frame, click_spec.end_frame),
        ),
    )
    .await;
    let bloom_clip = put_project_wide(
        &artifacts,
        &proj,
        "mix-audio",
        "audio/wav",
        sine_stereo(
            880.0,
            800,
            frames_of(bloom_spec.start_frame, bloom_spec.end_frame),
        ),
    )
    .await;
    let placement = |clip: ArtifactRef, track: TrackKind, start: u32| {
        AudioCuePlacement::new(clip, track, start, 0.0).expect("cue placement")
    };
    let mixer1 = PcmSoundMixer::new(artifacts.clone(), proj.clone());
    let mix1 = mixer1
        .mix_layered(LayeredMixRequest {
            request_key: RequestKey::new(format!("{RUN1}:mix-audio:1")).expect("request key"),
            run_id: None,
            cues: vec![
                placement(room_clip, TrackKind::Ambience, room_spec.start_frame),
                placement(roll_clip, TrackKind::Sfx, roll_spec.start_frame),
                placement(click_clip, TrackKind::Sfx, click_spec.start_frame),
                placement(bloom_clip, TrackKind::Music, bloom_spec.start_frame),
            ],
            timeline: FrameRange::new(0, 360).expect("timeline"),
            fps: fps24,
            allow_silent_story: true,
            cancellation: CancellationToken::new(),
        })
        .await
        .expect("Run 1 layered mix");
    assert_eq!(mix1.metrics.sample_rate, 48_000);
    assert_eq!(mix1.metrics.channels, 2);
    assert_eq!(mix1.metrics.total_samples, 720_000);
    assert_eq!(mix1.metrics.duration_ms, 15_000);
    assert_eq!(mix1.metrics.clipped_samples, 0);
    let mix1_bytes = artifacts
        .read(
            &mix1.artifact_ref,
            &ReadAuthorization {
                project_id: proj.clone(),
                run_id: Some(run1.clone()),
            },
        )
        .await
        .expect("read Run 1 mix");
    let decoded1 = decode_pcm16_wav(&mix1_bytes).expect("Run 1 mix decodes");
    assert_eq!(decoded1.frames(), 720_000);
    let onset1 = i32::from(decoded1.samples[456_000 * 2]).abs();
    assert!(
        onset1 > 5_000,
        "contact onset at sample 456000 loud: {onset1}"
    );
    assert!(
        decoded1.samples.iter().any(|s| *s != 0),
        "Run 1 mix is not silent"
    );

    let story_frame300_hash = frame_records1[300].artifact_ref.hash.clone();
    let story_frame228_ref = frame_records1[228].artifact_ref.clone();
    let (mp4_bytes1, mp4_ref1, verified1) = encode_and_verify(
        &ws,
        &artifacts,
        &proj,
        &run1,
        frame_records1,
        mix1.artifact_ref.clone(),
    )
    .await;
    assert_eq!(verified1.frame_count, 360);
    assert!(verified1.audio_stream_count >= 1, "Run 1 export has audio");
    let story_mp4_path = ws.out.join("the-last-drop.mp4");
    std::fs::write(&story_mp4_path, &mp4_bytes1).expect("publish story MP4");
    let mp4_hash1 = sha256_hex(&mp4_bytes1);
    assert_eq!(mp4_ref1.hash.as_str(), mp4_hash1);

    // Run 1 telemetry + terminal lifecycle + run report.
    for (stage_name, subject, hash) in [
        (
            "story-room",
            STORY_SHORT,
            Some(content_hash_of(&artifact1.content_hash)),
        ),
        (
            "chunk-zero",
            "chunk:0",
            Some(report0_1.artifact_ref.hash.clone()),
        ),
        ("shot-plan", STORY_SHORT, None),
        ("animatic", "animatic-preview", None),
        ("render-frames", STORY_SHORT, Some(contact_ref.hash.clone())),
        (
            "mix-audio",
            STORY_SHORT,
            Some(mix1.artifact_ref.hash.clone()),
        ),
        ("encode-mp4", STORY_SHORT, Some(mp4_ref1.hash.clone())),
    ] {
        record_attempt(
            &mut ledger1,
            &proj,
            &run1,
            stage_name,
            subject,
            &format!("{stage_name}-attempt-1"),
            StageAttemptOutcome::Succeeded,
            hash.into_iter().collect(),
        );
    }
    ledger1.set_status(RunReportStatus::Succeeded);
    let telemetry1 = ledger1.report().expect("Run 1 telemetry report");
    assert_eq!(
        telemetry1.exact_total_minor(),
        Some(0),
        "Run 1 spends nothing"
    );
    assert_eq!(telemetry1.known_actual_minor(), 0);
    assert_eq!(telemetry1.status, RunReportStatus::Succeeded);
    {
        let runs = ws.open_runs();
        transition_lifecycle(&runs, &run1, RunLifecycle::Succeeded, RunLifecycle::Active).await;
    }
    let report_text1 = build_run_report(&RunReportSpec {
        run_id: RUN1,
        short_id: STORY_SHORT,
        director_version: "1.0.0",
        mp4_name: "the-last-drop.mp4",
        mp4_hash: &mp4_hash1,
        audio_hash: mix1.artifact_ref.hash.as_str(),
        contact_hash: Some(contact_ref.hash.as_str()),
        shared_assets: &shared_set.iter().map(|(id, _, _)| *id).collect::<Vec<_>>(),
        new_asset: None,
        recovered_chunk: None,
        reused_chunks: &[],
    });
    let report_path1 = ws.out.join(format!("{RUN1}.run-report.json"));
    std::fs::write(&report_path1, &report_text1).expect("write Run 1 report");
    assert!(report_text1.contains("\"paid_calls\":0"));
    assert!(report_text1.contains("\"prompts_requested\":0"));

    // Capture Run 1 immutables before any promotion.
    let blobs_after_run1 = blob_snapshot(&ws.artifacts_dir());
    let manifest1_reloaded = manifests
        .load_run_manifest(&proj, &run1)
        .expect("reload manifest 1");
    assert_eq!(manifest1_reloaded, manifest1);

    // --- Between runs: scoped skill proposal + evaluation + promotion -----
    let baseline_pin = registry
        .active_ref(&proj, DIRECTOR_SKILL_ID)
        .expect("baseline pin");
    assert_eq!(baseline_pin.version, "1.0.0");
    let director_raw =
        std::fs::read_to_string(repo_root().join("skills/creative-director/skill.json"))
            .expect("director skill.json");
    let candidate_raw = director_raw
        .replacen("\"version\": \"1.0.0\"", "\"version\": \"2.0.0\"", 1)
        .replacen(
            "\"instructions\": \"",
            &format!("\"instructions\": \"{DIRECTOR_MARKER} "),
            1,
        );
    assert!(candidate_raw.contains(DIRECTOR_MARKER));
    let candidate_package = load_package_str(&candidate_raw).expect("candidate v2 package loads");
    assert_eq!(candidate_package.pinned_ref.version, "2.0.0");
    let proposal_store = SkillProposalStore::new();
    let proposal = proposal_store
        .propose_against_registry(
            &registry,
            SkillProposalDraft::new(
                proj.clone(),
                run1.clone(),
                ProductionRoleKind::CreativeDirector,
                candidate_package,
            )
            .with_proposal_id(ProposalId::new("director-explainer-rule-1").expect("proposal id"))
            .with_motivation(
                "Explainer briefs must name input, contact, and visible output explicitly.",
            )
            .with_examples(vec![ProposalExample::new(
                "Gauge explainer brief that never states what lights the segment.",
                "Viewer cannot tell input from output.",
                "Candidate rule requires naming input, contact, and output.",
            )])
            .with_expected_improvement(
                "Held-out explainer briefs name input, contact, and output; quality rises at no extra cost.",
            )
            .as_revision(DIRECTOR_SKILL_ID, baseline_pin.version.clone()),
        )
        .expect("director v2 proposal stored");
    assert_eq!(proposal.candidate.pinned_ref.version, "2.0.0");
    // Proposal alone never activates.
    assert_eq!(
        registry
            .active_ref(&proj, DIRECTOR_SKILL_ID)
            .unwrap()
            .version,
        "1.0.0",
        "proposed skill must not activate before evaluation"
    );

    struct ScriptedRunner {
        by_version: BTreeMap<(String, String), SkillTrialOutput>,
    }
    impl SkillTrialRunner for ScriptedRunner {
        fn run_trial(
            &self,
            package: &SkillPackage,
            example: &HeldOutExample,
        ) -> Result<SkillTrialOutput, SkillEvaluationError> {
            self.by_version
                .get(&(
                    package.pinned_ref.version.clone(),
                    example.example_id.clone(),
                ))
                .cloned()
                .ok_or_else(|| SkillEvaluationError::TrialFailed {
                    example_id: example.example_id.clone(),
                    reason: format!(
                        "no scripted trial for version {}",
                        package.pinned_ref.version
                    ),
                })
        }
    }
    let trial = |quality: f64, cost: u64, tools: u32| {
        SkillTrialOutput::new(true, quality, cost, tools, 0, None).expect("trial output")
    };
    let mut trial_map: BTreeMap<(String, String), SkillTrialOutput> = BTreeMap::new();
    for example_id in ["held-1", "held-2"] {
        trial_map.insert(
            ("1.0.0".to_string(), example_id.to_string()),
            trial(0.50, 500, 2),
        );
        trial_map.insert(
            ("2.0.0".to_string(), example_id.to_string()),
            trial(0.75, 550, 3),
        );
    }
    let held_out = HeldOutSuite::new(
        ["held-1", "held-2"]
            .iter()
            .map(|id| {
                HeldOutExample::new(*id, format!("Held-out explainer prompt {id}"))
                    .expect("example")
            })
            .collect(),
    )
    .expect("held-out suite");
    let gate = SkillPromotionGate::new(SkillAcceptanceRule {
        min_held_out_examples: 2,
        min_quality_improvement: 0.05,
        max_single_example_quality_drop: 0.20,
        max_cost_increase_ratio: 1.20,
        max_absolute_cost_minor_when_baseline_zero: 0,
        max_tool_call_increase_ratio: 1.50,
        ..SkillAcceptanceRule::default()
    })
    .expect("promotion gate");
    let (comparison, verdict) = gate
        .evaluate_and_apply(
            &registry,
            &proposal_store,
            &proj,
            &proposal.proposal_id,
            &held_out,
            &ScriptedRunner {
                by_version: trial_map,
            },
        )
        .expect("held-out evaluation completes");
    assert!((comparison.quality_delta - 0.25).abs() < 1e-9);
    match &verdict {
        EvaluationVerdict::Promoted {
            promoted_version,
            previous_pin,
            ..
        } => {
            assert_eq!(promoted_version, "2.0.0");
            assert_eq!(previous_pin, &baseline_pin);
        }
        other => panic!("expected Promoted verdict, got {other:?}"),
    }
    assert_eq!(
        registry
            .active_ref(&proj, DIRECTOR_SKILL_ID)
            .unwrap()
            .version,
        "2.0.0",
        "promoted v2 is active for subsequent runs"
    );
    // Run 1 snapshot + manifest are untouched by the promotion.
    assert_eq!(
        snapshot1.pin_for(DIRECTOR_SKILL_ID),
        Some(&director_pin1),
        "Run 1 snapshot still pins director v1"
    );
    assert!(
        !snapshot1
            .resolve(DIRECTOR_SKILL_ID)
            .expect("snapshot1 director")
            .instructions
            .contains(DIRECTOR_MARKER),
        "Run 1 snapshot instructions unchanged"
    );
    assert_eq!(
        manifests
            .load_run_manifest(&proj, &run1)
            .expect("reload m1"),
        manifest1,
        "Run 1 manifest unchanged by skill promotion"
    );

    // --- Between runs: promote one new shared asset ------------------------
    let new_asset_content: &[u8] =
        b"gauge-callout overlay v1: amber callout card above the basin, appears after contact at frame 228";
    let published = provenance
        .publish_with_provenance(PublishWithProvenance {
            content: new_asset_content.to_vec(),
            media_type: "text/plain".to_string(),
            project_id: proj.clone(),
            short_id: story_short.clone(),
            run_id: run1.clone(),
            stage: StageId::new("asset-discovery".to_string()).expect("stage"),
            attempt_id: AttemptId::new("attempt-callout-1".to_string()).expect("attempt"),
            directory_rev: 1,
            short_rev: 1,
            upstream_artifact_hashes: Vec::new(),
            upstream_refs: Vec::new(),
            generator_settings_json: r#"{"model":"offline"}"#.to_string(),
        })
        .await
        .expect("publish new asset with provenance");
    assert_eq!(published.artifact_hash, hash_of(new_asset_content));
    promotions
        .stage_promotion_candidate(&StagedAssetCandidate {
            proposal_id: "gauge-callout-1".to_string(),
            project_id: proj.clone(),
            short_id: story_short.clone(),
            run_id: run1.clone(),
            target_asset_id: NEW_ASSET_ID.to_string(),
            local_asset_id: NEW_ASSET_ID.to_string(),
            kind: DirectoryAssetKind::Prop,
            expected_base_revision: None,
            title: "Gauge callout overlay".to_string(),
            summary: "Explainer callout announcing the gauge output after basin contact."
                .to_string(),
            source: AssetSource {
                origin_kind: "run-discovery".to_string(),
                reference: format!("runs/{RUN1}/{NEW_ASSET_ID}"),
                license_or_terms: "project-owned".to_string(),
            },
            usage_permissions: UsagePermissions::unrestricted(),
            tags: vec!["explainer".to_string()],
            content_hash: published.artifact_hash.clone(),
            provenance_artifact_hash: published.artifact_hash.clone(),
            status: PromotionStatus::Staged,
        })
        .expect("stage new asset candidate");
    let promoted_entry = promotions
        .promote_candidate(
            &directory,
            &provenance,
            "gauge-callout-1",
            &PromotionPolicy::permissive(),
            None::<&PromotionApproval>,
        )
        .expect("promote new asset into shared directory");
    assert_eq!(promoted_entry.revision, Revision::new(1));
    assert_eq!(promoted_entry.content_hash, published.artifact_hash);
    assert!(
        manifest1.resolve_asset(NEW_ASSET_ID).is_none(),
        "Run 1 manifest predates the new asset"
    );

    // --- Run 2: explainer story room on the promoted v2 skill --------------
    let snapshot2 = registry.snapshot_for_run(&proj).expect("snapshot 2");
    let director_pin2 = snapshot2
        .pin_for(DIRECTOR_SKILL_ID)
        .expect("director pin 2")
        .clone();
    assert_eq!(director_pin2.version, "2.0.0", "Run 2 pins director v2");
    assert!(
        snapshot2
            .resolve(DIRECTOR_SKILL_ID)
            .expect("director pkg 2")
            .instructions
            .contains(DIRECTOR_MARKER),
        "Run 2 director instructions carry the promoted rule"
    );

    let mut shared_requests2: Vec<SharedAssetRequest> = shared_set
        .iter()
        .map(|(asset_id, _, _)| SharedAssetRequest::latest(*asset_id))
        .collect();
    shared_requests2.push(SharedAssetRequest::latest(NEW_ASSET_ID));
    let manifest2 = manifests
        .pin_run_manifest(
            &directory,
            &proj,
            &explainer_short,
            &run2,
            &shared_requests2,
            &[],
            &snapshot2.pins(),
        )
        .expect("pin Run 2 manifest");
    for entry1 in &manifest1.shared_entries {
        let entry2 = manifest2
            .resolve_asset(&entry1.asset_id)
            .expect("shared asset reused in Run 2");
        assert_eq!(
            entry2.content_hash(),
            &entry1.content_hash,
            "shared set asset {} hash reused",
            entry1.asset_id
        );
        assert_eq!(entry2.revision(), Some(entry1.revision));
        assert!(!entry2.is_local_override());
    }
    let callout_entry = manifest2
        .resolve_asset(NEW_ASSET_ID)
        .expect("new asset pinned in Run 2");
    assert!(!callout_entry.is_local_override());
    assert_eq!(callout_entry.content_hash(), &published.artifact_hash);
    assert_eq!(
        manifest2
            .skills
            .iter()
            .find(|s| s.skill_id == DIRECTOR_SKILL_ID)
            .expect("director in manifest2")
            .version,
        "2.0.0"
    );

    let brief2 = StoryBrief {
        project_id: proj.clone(),
        short_id: explainer_short.clone(),
        run_id: run2.clone(),
        format: ShortFormat::Explainer,
        premise: "Input-to-Output Gauge: basin contact lights one gauge segment.".to_string(),
        audience: "First-time viewers.".to_string(),
        duration_budget_seconds: 60,
        fps: 24,
        canon_refs: vec![
            "bead@3".to_string(),
            "basin@1".to_string(),
            format!("{NEW_ASSET_ID}@1"),
        ],
        verified_facts: explainer_facts(),
    };
    let mut backend2 = recorded_backend(
        last_drop_pitches(&snapshot2, true),
        critic("pitch-a"),
        explainer_facts(),
    );
    let story_store2 = StoryRoomStore::new();
    let artifact2 = run_story_room(&brief2, &snapshot2, &mut backend2, &story_store2)
        .expect("Run 2 explainer story room succeeds unattended");
    assert_eq!(artifact2.format, ShortFormat::Explainer);
    assert_eq!(artifact2.outline.selected_pitch_id, "pitch-a");
    assert_eq!(artifact2.outline.claims.len(), 3);
    let director_req2 = backend2.requests_for(StoryRoomStage::CreativeDirector, DIRECTOR_SKILL_ID);
    assert_eq!(director_req2.len(), 1);
    assert_eq!(director_req2[0].skill_ref.version, "2.0.0");
    assert!(director_req2[0]
        .skill_instructions
        .contains(DIRECTOR_MARKER));

    // --- Run 2: Chunk 0 with the promoted callout + local gauge ------------
    let needs2 = vec![
        OutlineEntityNeed::new("set:workshop-chute", EntityCategory::SetLocation),
        OutlineEntityNeed::new("char:bead", EntityCategory::Cast),
        OutlineEntityNeed::new("prop:chute", EntityCategory::Prop),
        OutlineEntityNeed::new("prop:basin", EntityCategory::Prop),
        OutlineEntityNeed::new(NEW_ASSET_ID, EntityCategory::Prop),
        OutlineEntityNeed::new("prop:gauge", EntityCategory::Prop),
    ];
    let report0_2 = assemble_chunk_zero(
        &ChunkZeroRequest::new(
            proj.clone(),
            explainer_short.clone(),
            run2.clone(),
            needs2.clone(),
        ),
        &directory_adapter,
        &cast_pass,
        &env_pass,
        &prop_pass,
        &stager,
        &artifacts,
    )
    .await
    .expect("Run 2 Chunk 0 assembly");
    verify_ready_for_timed_work(&report0_2.bible, &needs2).expect("Run 2 Chunk 0 ready");
    assert_eq!(report0_2.setup_chunk().screen_time_frames(), 0);
    let callout_bible = report0_2
        .bible
        .resolve(NEW_ASSET_ID)
        .expect("callout resolves in Run 2 bible");
    assert!(
        callout_bible.is_pinned(),
        "callout is a pinned shared asset in Run 2"
    );
    assert_eq!(callout_bible.revision, Some(Revision::new(1)));
    let gauge_bible = report0_2
        .bible
        .resolve("prop:gauge")
        .expect("gauge resolves run-locally");
    assert!(
        gauge_bible.is_run_local(),
        "gauge stays a run-local override"
    );

    // --- Run 2: planner + continuity + shot plan ---------------------------
    let plan2 = plan_from_outline(&artifact2);
    let bible2 = continuity_bible(true);
    bible2.validate().expect("continuity bible 2 validates");
    let mut writer2 = CleanWriter;
    let continuity2 = ContinuityExecutionEngine::new(ChunkRepairPolicy::new(2))
        .execute(&mut writer2, &bible2, &plan2)
        .expect("Run 2 continuity executes cleanly");
    assert_eq!(continuity2.chunks.len(), plan2.chunks.len());

    let (script2, catalog2) = approved_script(&explainer_short, true, &plan2);
    let shot_plan2 =
        plan_shot_plan_deterministically(&script2, &catalog2, &policy).expect("Run 2 shot plan");
    assert!(
        shot_plan2
            .shots_in_timeline_order()
            .iter()
            .any(|s| s.asset_ids.iter().any(|a| a == "gauge-callout@1")),
        "Run 2 shot plan references the newly promoted asset"
    );
    let compiled2 = validate_and_compile_shot_plan(&script2, &catalog2, &shot_plan2)
        .expect("Run 2 shot plan compiles");
    assert_eq!(compiled2.edit_timeline.total_frames, 360);

    // --- Run 2: injected chunk:2 failure, ResumableStop, clean resume ------
    let mut contents2: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    contents2.insert(
        "chunk:0".to_string(),
        format!(
            "chunk-zero bible={} pinned={}",
            report0_2.bible.content_hash.as_str(),
            report0_2.pinned_entity_ids.join(",")
        )
        .into_bytes(),
    );
    for draft in &continuity2.chunks {
        contents2.insert(
            draft.chunk_id.to_string(),
            format!(
                "run={} chunk={} beats={} dialogue_lines={} facts={:?}",
                RUN2,
                draft.chunk_id,
                draft.covered_beat_ids.join(","),
                draft.dialogue_lines.len(),
                draft.exit_handoff.ending_facts
            )
            .into_bytes(),
        );
    }
    let mut subjects2 = vec!["chunk:0".to_string()];
    subjects2.extend(plan2.chunks.iter().map(|c| c.chunk_id.to_string()));
    let failed_subject = subjects2[2].clone();
    assert_eq!(
        failed_subject, "chunk:2",
        "the timed chunk:2 is the injected failure"
    );
    let reused_subjects: Vec<String> = subjects2[..2].to_vec();
    let later_subjects: Vec<String> = subjects2[3..].to_vec();

    let mut ledger2 = ProductionTelemetryLedger::new(proj.clone(), run2.clone());
    let phase1_calls = Arc::new(Mutex::new(BTreeMap::new()));
    let phase1_refs: BTreeMap<String, Vec<ContentHash>> = {
        let runs = ws.open_runs();
        let arts = ws.open_artifacts();
        let runner =
            RecoverableStageRunner::with_policy(runs.clone(), arts, RecoveryPolicy::new(2, 0));
        let executor = ChunkStageExecutor {
            contents: contents2.clone(),
            fail_subjects: Arc::new(Mutex::new(BTreeSet::from([failed_subject.clone()]))),
            calls: phase1_calls.clone(),
        };
        let mut refs: BTreeMap<String, Vec<ContentHash>> = BTreeMap::new();
        for subject in &reused_subjects {
            let work = chunk_work(&run2, &proj, &explainer_short, subject);
            let report = runner
                .execute(&work, &executor)
                .await
                .expect("Run 2 committed chunk executes");
            assert!(report.is_completed(), "{subject} completes: {report:?}");
            assert_eq!(executor.calls_for(subject), 1);
            let hashes: Vec<ContentHash> = report
                .output_refs()
                .expect("chunk outputs")
                .iter()
                .map(|r| r.hash.clone())
                .collect();
            record_attempt(
                &mut ledger2,
                &proj,
                &run2,
                "chunk-script",
                subject,
                &format!("{subject}-attempt-1"),
                StageAttemptOutcome::Succeeded,
                hashes.clone(),
            );
            refs.insert(subject.clone(), hashes);
        }
        let failed_work = chunk_work(&run2, &proj, &explainer_short, &failed_subject);
        let failed_report = runner
            .execute(&failed_work, &executor)
            .await
            .expect("injected failure is reported, not fatal to the harness");
        assert!(
            !failed_report.is_completed(),
            "chunk:2 must fail in phase 1: {failed_report:?}"
        );
        assert!(
            failed_report.attempts() >= 1,
            "failed chunk recorded an attempt"
        );
        assert_eq!(
            executor.calls_for(&failed_subject),
            1,
            "exactly one injected attempt"
        );
        record_attempt(
            &mut ledger2,
            &proj,
            &run2,
            "chunk-script",
            &failed_subject,
            &format!("{failed_subject}-attempt-1"),
            StageAttemptOutcome::Failed {
                class: slate_workflow::StageFailureClass::InvalidOutput,
                reason: format!("injected continuity contradiction at {failed_subject} boundary"),
            },
            Vec::new(),
        );
        // Durable stop: committed chunks + ResumableStop, then drop stores.
        transition_lifecycle(
            &runs,
            &run2,
            RunLifecycle::ResumableStop,
            RunLifecycle::Active,
        )
        .await;
        let record = runs.load_run(&run2).await.expect("load stopped run");
        assert_eq!(record.lifecycle(), RunLifecycle::ResumableStop);
        let cp = runs
            .load_checkpoint(
                &run2,
                &StageId::new("chunk-script".to_string()).expect("stage"),
                &SubjectKey::new(reused_subjects[1].clone()).expect("subject"),
            )
            .await
            .expect("load committed chunk checkpoint")
            .expect("chunk:1 checkpoint persisted at the stop");
        assert_eq!(cp.status, StageStatus::Succeeded);
        refs
    };

    // Resume on fresh store handles: committed chunks are reused with
    // zero executor calls; only the failed chunk (and later ones) run.
    let phase2_executor = ChunkStageExecutor {
        contents: contents2.clone(),
        fail_subjects: Arc::new(Mutex::new(BTreeSet::new())),
        calls: Arc::new(Mutex::new(BTreeMap::new())),
    };
    {
        let runs = ws.open_runs();
        let arts = ws.open_artifacts();
        transition_lifecycle(
            &runs,
            &run2,
            RunLifecycle::Active,
            RunLifecycle::ResumableStop,
        )
        .await;
        let runner = RecoverableStageRunner::with_policy(
            runs.clone(),
            arts.clone(),
            RecoveryPolicy::new(2, 0),
        );
        for subject in &reused_subjects {
            let work = chunk_work(&run2, &proj, &explainer_short, subject);
            let report = runner
                .execute(&work, &phase2_executor)
                .await
                .expect("resume reuses committed chunk");
            assert!(
                report.is_reused_completed(),
                "{subject} must be reused on resume: {report:?}"
            );
            assert_eq!(
                phase2_executor.calls_for(subject),
                0,
                "{subject} must NOT be re-executed on resume"
            );
            let request_key = work.request_key().expect("request key");
            ledger2
                .record_attempt(StageAttemptTelemetry::reused_from_checkpoint(
                    proj.clone(),
                    run2.clone(),
                    StageId::new("chunk-script".to_string()).expect("stage"),
                    SubjectKey::new(subject.clone()).expect("subject"),
                    request_key,
                    AttemptId::new(format!("{subject}-attempt-1")).expect("attempt"),
                    0,
                    "USD",
                    phase1_refs.get(subject).cloned().unwrap_or_default(),
                ))
                .expect("record checkpoint reuse");
        }
        for subject in std::iter::once(&failed_subject).chain(later_subjects.iter()) {
            let work = chunk_work(&run2, &proj, &explainer_short, subject);
            let report = runner
                .execute(&work, &phase2_executor)
                .await
                .expect("failed chunk recovers on resume");
            assert!(
                report.is_completed(),
                "{subject} completes on resume: {report:?}"
            );
            assert_eq!(phase2_executor.calls_for(subject), 1);
            let hashes: Vec<ContentHash> = report
                .output_refs()
                .expect("chunk outputs")
                .iter()
                .map(|r| r.hash.clone())
                .collect();
            let attempt = if subject == &failed_subject {
                format!("{subject}-attempt-2")
            } else {
                format!("{subject}-attempt-1")
            };
            record_attempt(
                &mut ledger2,
                &proj,
                &run2,
                "chunk-script",
                subject,
                &attempt,
                StageAttemptOutcome::Succeeded,
                hashes,
            );
        }
        let _ = arts;
    }
    assert_eq!(
        phase1_calls
            .lock()
            .expect("phase1 calls")
            .get(&failed_subject)
            .copied()
            .unwrap_or(0),
        1,
        "chunk:2 dispatched once before the injected failure"
    );

    // --- Run 2: explainer frames on the shared set (gauge + callout) -------
    let mut explainer_shots = build_last_drop_shots_at_resolution(54, 96)
        .expect("explainer base shots build from the shared set");
    for shot in &mut explainer_shots {
        if shot.shot_id == "shot:2" {
            continue;
        }
        shot.nodes.retain(|n| {
            !matches!(
                n.node_id.as_str(),
                "node:flower" | "node:flower-stem" | "node:flower-hub"
            )
        });
        shot.channels
            .retain(|c| c.property != AnimProperty::PetalOpeningAngleDeg);
        shot.asset_manifest.retain(|a| a.asset_ref != "flower@1");
        shot.asset_manifest.push(AssetDeclaration {
            asset_ref: "local:gauge@1".to_string(),
            revision: 1,
        });
        shot.asset_manifest.push(AssetDeclaration {
            asset_ref: NEW_ASSET_ID.to_string(),
            revision: 1,
        });
        let mk_node = |node_id: &str, asset: &str, size: [f64; 3], loc: [f64; 3]| SceneNode {
            node_id: node_id.to_string(),
            asset_ref: Some(asset.to_string()),
            geometry: Some(GeometryDef::Box { size }),
            material_ref: Some("mat:amber".to_string()),
            parent_node_id: None,
            transform: Transform3D {
                location: loc,
                rotation_euler_deg: [0.0, 0.0, 0.0],
                scale: [1.0, 1.0, 1.0],
            },
        };
        shot.nodes.push(mk_node(
            "node:gauge",
            "local:gauge@1",
            [0.45, 0.6, 0.08],
            [0.95, 0.0, -0.4],
        ));
        shot.nodes.push(mk_node(
            "node:gauge-callout",
            NEW_ASSET_ID,
            [0.45, 0.18, 0.06],
            [0.62, 0.0, -0.15],
        ));
    }
    let explainer_renderer = BenchmarkFrameRenderer {
        shots: explainer_shots,
    };
    let mut frame_records2: Vec<FrameRecord> = Vec::new();
    for frame_index in 0..360u32 {
        let shot_id = benchmark_shot_id_for_frame(frame_index)
            .expect("frame belongs to a shot")
            .to_string();
        let (start, end) = match shot_id.as_str() {
            "shot:1" => (0, 120),
            "shot:2" => (120, 240),
            _ => (240, 360),
        };
        let spec = ShotRenderSpec::new(
            shot_id.clone(),
            FrameRange::new(start, end).expect("shot range"),
            Revision::new(1),
            "benchmark-offline-v1".to_string(),
            54,
            96,
            fps24,
            hash_of(format!("explainer-{shot_id}").as_bytes()),
        )
        .expect("shot render spec");
        let png = explainer_renderer
            .render_frame(&spec, frame_index)
            .await
            .expect("render explainer frame");
        assert!(
            png.starts_with(&[0x89, b'P', b'N', b'G']),
            "frame {frame_index} is PNG"
        );
        if (120..240).contains(&frame_index) {
            assert_eq!(
                png, story_frame_bytes[frame_index as usize],
                "shared-set shot:2 frame {frame_index} is byte-identical to Run 1"
            );
        }
        let artifact = put_project_wide(&artifacts, &proj, "render-frames", "image/png", png).await;
        frame_records2.push(FrameRecord {
            frame_index,
            artifact_ref: artifact,
        });
    }
    assert!(
        frame_records2[300].artifact_ref.hash != story_frame300_hash,
        "explainer shot:3 differs by the gauge + callout override"
    );

    // --- Run 2: narration mix (relay tone instead of bloom) ----------------
    let room_clip2 = put_project_wide(
        &artifacts,
        &proj,
        "mix-audio",
        "audio/wav",
        sine_stereo(
            110.0,
            500,
            frames_of(room_spec.start_frame, room_spec.end_frame),
        ),
    )
    .await;
    let roll_clip2 = put_project_wide(
        &artifacts,
        &proj,
        "mix-audio",
        "audio/wav",
        sine_stereo(
            220.0,
            1200,
            frames_of(roll_spec.start_frame, roll_spec.end_frame),
        ),
    )
    .await;
    let click_clip2 = put_project_wide(
        &artifacts,
        &proj,
        "mix-audio",
        "audio/wav",
        click_stereo(
            16_000,
            frames_of(click_spec.start_frame, click_spec.end_frame),
        ),
    )
    .await;
    let relay_clip = put_project_wide(
        &artifacts,
        &proj,
        "mix-audio",
        "audio/wav",
        sine_stereo(660.0, 900, frames_of(240, 336)),
    )
    .await;
    let narration_clip = put_project_wide(
        &artifacts,
        &proj,
        "mix-audio",
        "audio/wav",
        sine_stereo(180.0, 2500, frames_of(240, 288)),
    )
    .await;
    let mixer2 = PcmSoundMixer::new(artifacts.clone(), proj.clone());
    let mix2 = mixer2
        .mix_layered(LayeredMixRequest {
            request_key: RequestKey::new(format!("{RUN2}:mix-audio:1")).expect("request key"),
            run_id: None,
            cues: vec![
                placement(room_clip2, TrackKind::Ambience, room_spec.start_frame),
                placement(roll_clip2, TrackKind::Sfx, roll_spec.start_frame),
                placement(click_clip2, TrackKind::Sfx, click_spec.start_frame),
                placement(relay_clip, TrackKind::Music, 240),
                placement(narration_clip, TrackKind::Narration, 240),
            ],
            timeline: FrameRange::new(0, 360).expect("timeline"),
            fps: fps24,
            allow_silent_story: false,
            cancellation: CancellationToken::new(),
        })
        .await
        .expect("Run 2 layered narration mix");
    assert_eq!(mix2.metrics.duration_ms, 15_000);
    assert_eq!(mix2.metrics.clipped_samples, 0);
    assert!(mix2.metrics.ducking_applied, "narration ducks the bed");
    let mix2_bytes = artifacts
        .read(
            &mix2.artifact_ref,
            &ReadAuthorization {
                project_id: proj.clone(),
                run_id: Some(run2.clone()),
            },
        )
        .await
        .expect("read Run 2 mix");
    let decoded2 = decode_pcm16_wav(&mix2_bytes).expect("Run 2 mix decodes");
    assert!(
        decoded2
            .samples
            .iter()
            .map(|s| i32::from(*s).abs())
            .max()
            .unwrap_or(0)
            > 8_000,
        "Run 2 mix is audibly non-silent"
    );

    let (mp4_bytes2, mp4_ref2, verified2) = encode_and_verify(
        &ws,
        &artifacts,
        &proj,
        &run2,
        frame_records2,
        mix2.artifact_ref.clone(),
    )
    .await;
    assert_eq!(verified2.frame_count, 360);
    assert!(verified2.audio_stream_count >= 1, "Run 2 export has sound");
    let explainer_mp4_path = ws.out.join("gauge-explainer.mp4");
    std::fs::write(&explainer_mp4_path, &mp4_bytes2).expect("publish explainer MP4");
    let mp4_hash2 = sha256_hex(&mp4_bytes2);
    assert_ne!(
        mp4_hash2, mp4_hash1,
        "explainer cut differs from the story cut"
    );

    for (stage_name, subject, hash) in [
        (
            "story-room",
            EXPLAINER_SHORT,
            Some(content_hash_of(&artifact2.content_hash)),
        ),
        (
            "chunk-zero",
            "chunk:0",
            Some(report0_2.artifact_ref.hash.clone()),
        ),
        ("shot-plan", EXPLAINER_SHORT, None),
        (
            "render-frames",
            EXPLAINER_SHORT,
            Some(mp4_ref2.hash.clone()),
        ),
        (
            "mix-audio",
            EXPLAINER_SHORT,
            Some(mix2.artifact_ref.hash.clone()),
        ),
        ("encode-mp4", EXPLAINER_SHORT, Some(mp4_ref2.hash.clone())),
        (
            "verify-export",
            EXPLAINER_SHORT,
            Some(mp4_ref2.hash.clone()),
        ),
    ] {
        record_attempt(
            &mut ledger2,
            &proj,
            &run2,
            stage_name,
            subject,
            &format!("{stage_name}-attempt-1"),
            StageAttemptOutcome::Succeeded,
            hash.into_iter().collect(),
        );
    }
    ledger2.set_status(RunReportStatus::Succeeded);
    let telemetry2 = ledger2.report().expect("Run 2 telemetry report");
    assert_eq!(
        telemetry2.exact_total_minor(),
        Some(0),
        "Run 2 spends nothing"
    );
    assert_eq!(telemetry2.status, RunReportStatus::Succeeded);
    assert!(
        telemetry2.reused_checkpoint_count >= 2,
        "resume reuses committed chunks: {}",
        telemetry2.reused_checkpoint_count
    );
    let telemetry2_json = telemetry2.to_json();
    assert!(
        telemetry2_json.contains(&failed_subject),
        "telemetry names the recovered failed chunk: {telemetry2_json}"
    );
    assert!(
        telemetry2_json.contains("\"status\":\"succeeded\""),
        "telemetry status succeeded: {telemetry2_json}"
    );
    {
        let runs = ws.open_runs();
        transition_lifecycle(&runs, &run2, RunLifecycle::Succeeded, RunLifecycle::Active).await;
        let record = runs.load_run(&run2).await.expect("load finished run 2");
        assert_eq!(record.lifecycle(), RunLifecycle::Succeeded);
    }

    let shared_ids2: Vec<&str> = shared_set.iter().map(|(id, _, _)| *id).collect();
    let report_text2 = build_run_report(&RunReportSpec {
        run_id: RUN2,
        short_id: EXPLAINER_SHORT,
        director_version: "2.0.0",
        mp4_name: "gauge-explainer.mp4",
        mp4_hash: &mp4_hash2,
        audio_hash: mix2.artifact_ref.hash.as_str(),
        contact_hash: None,
        shared_assets: &shared_ids2,
        new_asset: Some((NEW_ASSET_ID, published.artifact_hash.as_str())),
        recovered_chunk: Some(&failed_subject),
        reused_chunks: &reused_subjects,
    });
    std::fs::write(
        ws.out.join(format!("{RUN2}.run-report.json")),
        &report_text2,
    )
    .expect("write Run 2 report");
    assert!(report_text2.contains("\"paid_calls\":0"));
    assert!(report_text2.contains("\"prompts_requested\":0"));
    assert!(report_text2.contains("\"director_version\":\"2.0.0\""));
    assert!(report_text2.contains(NEW_ASSET_ID));

    // --- Run 1 immutability after promotion + Run 2 -------------------------
    assert_eq!(
        std::fs::read(&story_mp4_path).expect("reread story MP4"),
        mp4_bytes1,
        "Run 1 first cut is byte-identical after promotion and Run 2"
    );
    assert_eq!(
        manifests
            .load_run_manifest(&proj, &run1)
            .expect("reload m1 final"),
        manifest1,
        "Run 1 pinned manifest untouched"
    );
    assert_eq!(
        snapshot1.pin_for(DIRECTOR_SKILL_ID),
        Some(&director_pin1),
        "Run 1 snapshot still resolves only v1"
    );
    let blobs_final = blob_snapshot(&ws.artifacts_dir());
    for (name, hash) in &blobs_after_run1 {
        assert_eq!(
            blobs_final.get(name),
            Some(hash),
            "Run 1 blob {name} preserved byte-for-byte"
        );
    }
    artifacts
        .verify(&story_frame228_ref)
        .await
        .expect("Run 1 frame artifact still verifies");
    artifacts
        .verify(&mp4_ref1)
        .await
        .expect("Run 1 MP4 artifact still verifies");
    assert_eq!(
        field(&report_text1, "output_mp4_hash"),
        Some(mp4_hash1.as_str()),
        "Run 1 report hash still covers the first cut"
    );
}

// ---------------------------------------------------------------------------
// Encode + verify helpers
// ---------------------------------------------------------------------------

async fn encode_and_verify(
    ws: &Workspace,
    artifacts: &LocalArtifactStore,
    proj: &ProjectId,
    run_id: &RunId,
    records: Vec<FrameRecord>,
    audio_mix: ArtifactRef,
) -> (Vec<u8>, ArtifactRef, slate_media::VerifiedExportReport) {
    let fps = Fps::new(24).expect("fps");
    let encoder = FfmpegVideoEncoder::with_ffmpeg_and_ffprobe_binary(
        artifacts.clone(),
        proj.clone(),
        ws.mock_ffmpeg.clone(),
        ws.mock_ffprobe.clone(),
    );
    let film = encoder
        .encode_records(RecordsEncodeRequest {
            request_key: RequestKey::new(format!("{run_id}:encode-mp4:1")).expect("request key"),
            run_id: run_id.clone(),
            records,
            expected_range: FrameRange::new(0, 360).expect("range"),
            timeline_fps: fps,
            audio_mix,
            captions: None,
            profile: OutputProfile {
                width: 1080,
                height: 1920,
                fps,
                video_codec: "libx264".to_string(),
                audio_codec: "aac".to_string(),
            },
            timeout_secs: 300,
            cancellation: CancellationToken::new(),
        })
        .await
        .expect("mock ffmpeg encode succeeds");
    assert_eq!(film.decoded.width, 1080);
    assert_eq!(film.decoded.height, 1920);
    assert_eq!(film.decoded.frame_count, 360);
    assert_eq!(film.decoded.fps, fps);
    assert!(
        film.decoded.has_audio_track,
        "encoded MP4 carries an audio stream"
    );

    let bytes = artifacts
        .read(
            &film.artifact_ref,
            &ReadAuthorization {
                project_id: proj.clone(),
                run_id: Some(run_id.clone()),
            },
        )
        .await
        .expect("read encoded MP4");
    let temp = VerifyTemp::create(&ws.out, &bytes);
    let spec = ExpectedExportSpec::new(1080, 1920, fps, 360);
    let config =
        ExportVerifierConfig::with_binaries(ws.mock_ffmpeg.clone(), ws.mock_ffprobe.clone());
    let verified = ExportVerifier::new(config)
        .verify_file(&temp.path, &spec)
        .await
        .expect("export verifier accepts the encoded MP4");
    (bytes, film.artifact_ref, verified)
}

struct RunReportSpec<'a> {
    run_id: &'a str,
    short_id: &'a str,
    director_version: &'a str,
    mp4_name: &'a str,
    mp4_hash: &'a str,
    audio_hash: &'a str,
    contact_hash: Option<&'a str>,
    shared_assets: &'a [&'a str],
    new_asset: Option<(&'a str, &'a str)>,
    recovered_chunk: Option<&'a str>,
    reused_chunks: &'a [String],
}

fn json_string_list(items: &[&str]) -> String {
    let inner: Vec<String> = items.iter().map(|i| format!("\"{i}\"")).collect();
    format!("[{}]", inner.join(","))
}

fn build_run_report(spec: &RunReportSpec<'_>) -> String {
    let mut s = String::from("{");
    s.push_str(&format!("\"run_id\":\"{}\",", spec.run_id));
    s.push_str(&format!("\"short_id\":\"{}\",", spec.short_id));
    s.push_str("\"status\":\"succeeded\",");
    s.push_str("\"prompts_requested\":0,");
    s.push_str("\"paid_calls\":0,");
    s.push_str(&format!(
        "\"director_skill\":\"{}\",\"director_version\":\"{}\",",
        DIRECTOR_SKILL_ID, spec.director_version
    ));
    s.push_str("\"frame_count\":360,\"width_px\":1080,\"height_px\":1920,\"fps\":24,");
    s.push_str(&format!("\"output_mp4\":\"{}\",", spec.mp4_name));
    s.push_str(&format!("\"output_mp4_hash\":\"{}\",", spec.mp4_hash));
    s.push_str(&format!("\"audio_mix_hash\":\"{}\",", spec.audio_hash));
    match spec.contact_hash {
        Some(hash) => s.push_str(&format!("\"contact_sheet_hash\":\"{hash}\",")),
        None => s.push_str("\"contact_sheet_hash\":null,"),
    }
    s.push_str(&format!(
        "\"shared_assets\":{},",
        json_string_list(spec.shared_assets)
    ));
    s.push_str("\"shared_set_reused\":true,");
    match spec.new_asset {
        Some((id, hash)) => s.push_str(&format!(
            "\"new_asset_id\":\"{id}\",\"new_asset_hash\":\"{hash}\","
        )),
        None => s.push_str("\"new_asset_id\":null,\"new_asset_hash\":null,"),
    }
    match spec.recovered_chunk {
        Some(chunk) => s.push_str(&format!(
            "\"recovered_chunk\":\"{chunk}\",\"resumed_from_resumable_stop\":true,"
        )),
        None => s.push_str("\"recovered_chunk\":null,\"resumed_from_resumable_stop\":false,"),
    }
    let reused: Vec<&str> = spec.reused_chunks.iter().map(String::as_str).collect();
    s.push_str(&format!("\"reused_chunks\":{},", json_string_list(&reused)));
    s.push_str("\"known_actual_minor\":0,\"telemetry_status\":\"succeeded\"");
    s.push('}');
    s
}

fn field<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    let needle = format!("\"{key}\":\"");
    let start = text.find(&needle)? + needle.len();
    let rest = &text[start..];
    let end = rest.find('"')?;
    Some(&rest[..end])
}

// ---------------------------------------------------------------------------
// Five-minute boundary (low-cost fixtures, no rasterization)
// ---------------------------------------------------------------------------

fn boundary_timed(index: u32, start: u32, end: u32) -> TimedChunk {
    TimedChunk::new(
        ChunkId::timed(index).expect("chunk id"),
        index,
        FrameRange::new(start, end).expect("range"),
        vec![BeatSegment::new(
            BeatId::new(format!("beat:boundary-{index}")).expect("beat id"),
            FrameRange::new(start, end).expect("range"),
        )],
        ChunkState::new(),
        ChunkState::new(),
        1,
    )
    .expect("timed chunk")
}

#[test]
fn five_minute_boundary_accepted_at_7200_and_rejected_at_7201() {
    let fps = Fps::new(24).expect("fps");

    // Timeline: exactly 300.0 s accepted with an untimed Chunk 0.
    let setup = SetupChunk::untimed();
    assert_eq!(setup.screen_time_frames(), 0);
    assert!(setup.frame_range().is_none());
    let ok_chunks = vec![boundary_timed(1, 0, 3600), boundary_timed(2, 3600, 7200)];
    let timeline = ShortTimeline::with_setup(setup, fps, ok_chunks.clone()).expect("7200 accepted");
    assert_eq!(timeline.total_frames(), 7200);
    assert_eq!(timeline.duration_ms(), 300_000);
    assert_eq!(timeline.duration_secs(), 300);
    assert!(timeline.is_exactly_max_duration());
    assert_eq!(
        timeline.setup().screen_time_frames(),
        0,
        "Chunk 0 adds no screen time"
    );
    assert_eq!(
        timeline.max_frames(),
        7200,
        "24 fps x 300 s ceiling is 7200 frames"
    );
    assert!(
        matches!(
            ShortTimeline::with_setup(
                setup,
                fps,
                vec![boundary_timed(1, 0, 3600), boundary_timed(2, 3600, 7201)],
            ),
            Err(TimelineError::ExceedsMaxDuration {
                total_frames: 7201,
                ..
            })
        ),
        "7201 frames must be rejected by the domain timeline"
    );

    // Chunk planner: same boundary through adaptive planning.
    let domain_beat = |id: &str, start: u32, end: u32| OutlineBeat {
        beat_id: id.to_string(),
        scene_id: "scene:boundary".to_string(),
        location_id: "loc:set".to_string(),
        frame_range: FrameRange::new(start, end).expect("range"),
        dialogue_turn_group: None,
        estimated_context_tokens: 10,
        dialogue_word_count: 0,
        cast_ids: Vec::new(),
        estimated_shots: 1,
        shot_complexity_score: 5,
        is_natural_boundary_after: false,
        entry_state: BTreeMap::new(),
        exit_state: BTreeMap::new(),
    };
    let budget = ChunkPlanningBudget::new(15, 10_000, 10_000, 10, 10).expect("budget");
    let plan = plan_chunks(&StoryOutlineInput {
        fps,
        beats: vec![
            domain_beat("beat:boundary-a", 0, 3600),
            domain_beat("beat:boundary-b", 3600, 7200),
        ],
        budget,
    })
    .expect("7200-frame plan accepted");
    assert_eq!(plan.total_frames(), 7200);
    assert_eq!(plan.setup.screen_time_frames(), 0);
    assert!(
        matches!(
            plan_chunks(&StoryOutlineInput {
                fps,
                beats: vec![
                    domain_beat("beat:boundary-a", 0, 3600),
                    domain_beat("beat:boundary-b", 3600, 7201),
                ],
                budget: ChunkPlanningBudget::new(15, 10_000, 10_000, 10, 10).expect("budget"),
            }),
            Err(ChunkPlanError::DurationExceeded {
                total_frames: 7201,
                ..
            })
        ),
        "7201 frames must be rejected by the chunk planner"
    );

    // Edit timeline assembly: identical boundary, no frames materialized.
    let chunk_output = |index: u32, start: u32, end: u32| {
        ChunkOutput::new(
            ChunkId::timed(index).expect("chunk id"),
            FrameRange::new(start, end).expect("range"),
            vec![LocalShotInterval::new(
                format!("shot:boundary-{index}"),
                format!("beat:boundary-{index}"),
                FrameRange::new(0, end - start).expect("local range"),
                None,
            )],
            Vec::new(),
            Vec::new(),
            Vec::new(),
        )
    };
    let assemble = |outputs: Vec<ChunkOutput>| {
        assemble_edit_timeline(&EditAssemblyRequest {
            expected_chunk_count: 2,
            fps,
            edit_revision: Revision::new(1),
            short_id: ShortId::new("short:boundary".to_string()).expect("short id"),
            chunk_outputs: outputs,
        })
    };
    let edit = assemble(vec![chunk_output(1, 0, 3600), chunk_output(2, 3600, 7200)])
        .expect("7200-frame edit accepted");
    assert_eq!(edit.total_frames, 7200);
    assert_eq!(
        assemble(vec![chunk_output(1, 0, 3600), chunk_output(2, 3600, 7201)]),
        Err(EditTimelineError::ExceedsMaxDuration {
            total_frames: 7201,
            fps: 24,
            max_frames: 7200,
        }),
        "7201 frames must be rejected by the edit timeline"
    );

    // Export verifier (pure probe check, 300.0 s ceiling): accepted at
    // exactly 7200 frames / 300000 ms, rejected one frame over.
    let spec = ExpectedExportSpec::new(1080, 1920, fps, 7200);
    assert_eq!(
        spec.max_duration_ms, 300_000,
        "300.0 s ceiling in milliseconds"
    );
    assert_eq!(spec.max_frames(), 7200);
    let probed = |frames: u32, duration_ms: u64| ProbedExport {
        width: 1080,
        height: 1920,
        frame_count: frames,
        fps: Some(fps),
        video_duration_ms: duration_ms,
        audio_duration_ms: Some(duration_ms),
        container_duration_ms: duration_ms,
        video_stream_count: 1,
        audio_stream_count: 1,
        video_start_ms: 0,
        audio_start_ms: 0,
        decode_errors: Vec::new(),
        last_frame_decoded: true,
        size_bytes: 12345,
    };
    let verified = verify_probed_export(&probed(7200, 300_000), &spec)
        .expect("exactly 300 s export accepted by ExportVerifier");
    assert_eq!(verified.frame_count, 7200);
    assert_eq!(verified.video_duration_ms, 300_000);
    assert_eq!(verified.audio_stream_count, 1);
    let rejected = verify_probed_export(&probed(7201, 300_042), &spec)
        .expect_err("one frame over the ceiling must be rejected");
    assert!(
        rejected.iter().any(|r| matches!(
            r,
            ExportRejectionReason::OverlengthExport {
                actual_frames: 7201,
                max_frames: 7200,
                max_duration_ms: 300_000,
                ..
            }
        )),
        "overlength rejection must name the ceiling: {rejected:?}"
    );
}
