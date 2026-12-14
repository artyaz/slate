//! SLA-83 acceptance tests: Chunk 0 assembly over real storage
//! adapters (SQLite directory/promotion/manifest stores and the
//! local content-addressed artifact store), offline only.

use slate_domain::{
    ArtifactRef, AttemptId, BeatId, ChunkId, ContentHash, Fps, FrameRange, ProjectId, Revision,
    RunId, ShortId, ShortTimeline, StageId, TimedChunk,
};
use slate_ports::{
    ArtifactGrant, ArtifactStore, ArtifactStoreError, PutArtifact, ReadAuthorization,
    VerifiedArtifact,
};
use slate_storage::{
    sha256_hex, AssetPromotionStore, AssetSource, DirectoryAssetKind, DirectoryEntry,
    DirectoryError, LocalArtifactStore, LocalOverride, ProjectDirectoryStore, PromotionApproval,
    PromotionPolicy, PromotionStatus, PublishWithProvenance, RunManifestStore, SharedAssetRequest,
    StagedAssetCandidate, UsagePermissions,
};
use slate_workflow::{
    assemble_chunk_zero, verify_ready_for_timed_refs, verify_ready_for_timed_work,
    verify_ready_for_timed_work_for_project, CandidatePromotionStager, CastDesignPass,
    ChunkZeroError, ChunkZeroRequest, DesignPassInput, DesignPassKind, DesignPassOutput,
    DesignedEntity, DirectoryResolver, EntityCategory, EnvironmentDesignPass, OutlineEntityNeed,
    PinnedDirectoryEntry, PropDesignPass, ResolvedSource, StagedProjectCandidate,
};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "slate-chunk-zero-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn project(id: &str) -> ProjectId {
    ProjectId::new(id.to_string()).unwrap()
}
fn short(id: &str) -> ShortId {
    ShortId::new(id.to_string()).unwrap()
}
fn run(id: &str) -> RunId {
    RunId::new(id.to_string()).unwrap()
}
fn hash_of(content: &[u8]) -> ContentHash {
    ContentHash::new(sha256_hex(content)).unwrap()
}
fn designed_hash(entity_id: &str) -> ContentHash {
    hash_of(format!("designed:{entity_id}").as_bytes())
}

struct Env {
    dir: PathBuf,
    directory: ProjectDirectoryStore,
    promotions: AssetPromotionStore,
    manifests: RunManifestStore,
    artifacts: LocalArtifactStore,
}

fn open_env(tag: &str) -> Env {
    let dir = temp_dir(tag);
    Env {
        directory: ProjectDirectoryStore::open(dir.join("directory.sqlite")).unwrap(),
        promotions: AssetPromotionStore::open(dir.join("promotions.sqlite")).unwrap(),
        manifests: RunManifestStore::open(dir.join("manifests.sqlite")).unwrap(),
        artifacts: LocalArtifactStore::new(dir.join("artifacts")).unwrap(),
        dir,
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn directory_entry(
    proj: &ProjectId,
    asset_id: &str,
    kind: DirectoryAssetKind,
    revision: u64,
    hash_seed: &str,
) -> DirectoryEntry {
    DirectoryEntry {
        project_id: proj.clone(),
        asset_id: asset_id.to_string(),
        kind,
        revision: Revision::new(revision),
        title: format!("title {asset_id}"),
        summary: "catalogued asset".to_string(),
        source: AssetSource {
            origin_kind: "creator-upload".to_string(),
            reference: format!("refs/{asset_id}"),
            license_or_terms: "project-owned".to_string(),
        },
        usage_permissions: UsagePermissions::unrestricted(),
        tags: vec!["catalog".to_string()],
        content_hash: hash_of(hash_seed.as_bytes()),
        created_at_ms: 1_700_000_000_000,
    }
}

fn pin_basic(env: &Env, proj: &ProjectId) {
    env.directory
        .register(&directory_entry(
            proj,
            "char:mara",
            DirectoryAssetKind::Character,
            1,
            "mara-v1",
        ))
        .unwrap();
    env.directory
        .register(&directory_entry(
            proj,
            "loc:courtyard",
            DirectoryAssetKind::Environment,
            1,
            "courtyard-v1",
        ))
        .unwrap();
}

fn needs4() -> Vec<OutlineEntityNeed> {
    vec![
        OutlineEntityNeed::new("char:mara", EntityCategory::Cast),
        OutlineEntityNeed::new("loc:courtyard", EntityCategory::SetLocation),
        OutlineEntityNeed::new("prop:brass-key", EntityCategory::Prop),
        OutlineEntityNeed::new("char:courier", EntityCategory::Cast),
    ]
}

// --- hexagonal adapters over the real storage stores ---

struct DirectoryAdapter {
    store: ProjectDirectoryStore,
}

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

struct StagerAdapter {
    store: AssetPromotionStore,
}

fn kind_of(category: EntityCategory) -> DirectoryAssetKind {
    match category {
        EntityCategory::Cast => DirectoryAssetKind::Character,
        EntityCategory::SetLocation => DirectoryAssetKind::Environment,
        EntityCategory::Prop => DirectoryAssetKind::Prop,
    }
}

impl CandidatePromotionStager for StagerAdapter {
    fn stage_candidate(
        &self,
        candidate: &StagedProjectCandidate,
    ) -> Result<String, ChunkZeroError> {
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

// --- scripted independent designers ---

#[derive(Clone, Debug)]
enum Inject {
    TimedFrames,
    Speech,
    Captions,
}

#[derive(Clone)]
struct ScriptedDesigner {
    kind: DesignPassKind,
    promote: BTreeSet<String>,
    omit: BTreeSet<String>,
    inject: Option<Inject>,
    extra: Vec<DesignedEntity>,
    calls: Arc<Mutex<Vec<EntityCategory>>>,
}

impl ScriptedDesigner {
    fn new(kind: DesignPassKind, calls: Arc<Mutex<Vec<EntityCategory>>>) -> Self {
        Self {
            kind,
            promote: BTreeSet::new(),
            omit: BTreeSet::new(),
            inject: None,
            extra: Vec::new(),
            calls,
        }
    }

    fn run(&self, input: &DesignPassInput) -> Result<DesignPassOutput, ChunkZeroError> {
        assert_eq!(input.category, self.kind.category());
        self.calls.lock().unwrap().push(input.category);
        let mut entities: Vec<DesignedEntity> = Vec::new();
        for need in &input.required_entities {
            if self.omit.contains(&need.entity_id) {
                continue;
            }
            let pinned_ids: BTreeSet<&str> = input
                .pinned_entities
                .iter()
                .map(|e| e.entity_id.as_str())
                .collect();
            if pinned_ids.contains(need.entity_id.as_str()) {
                continue;
            }
            entities.push(
                DesignedEntity::new(
                    need.entity_id.clone(),
                    need.category,
                    need.title.clone(),
                    designed_hash(&need.entity_id),
                )
                .with_summary("designed in chunk zero")
                .with_promote_candidate(self.promote.contains(&need.entity_id)),
            );
        }
        if let Some(inject) = &self.inject {
            if let Some(first) = entities.first_mut() {
                match inject {
                    Inject::TimedFrames => first.frame_count = 24,
                    Inject::Speech => first.speech_lines = vec!["hello".to_string()],
                    Inject::Captions => first.caption_lines = vec!["[hello]".to_string()],
                }
            }
        }
        entities.extend(self.extra.iter().cloned());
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

fn designers(
    calls: Arc<Mutex<Vec<EntityCategory>>>,
) -> (ScriptedDesigner, ScriptedDesigner, ScriptedDesigner) {
    (
        ScriptedDesigner::new(DesignPassKind::Cast, calls.clone()),
        ScriptedDesigner::new(DesignPassKind::Environment, calls.clone()),
        ScriptedDesigner::new(DesignPassKind::Prop, calls),
    )
}

fn request_for(
    proj: &ProjectId,
    short_id: &ShortId,
    run_id: &RunId,
    needs: Vec<OutlineEntityNeed>,
) -> ChunkZeroRequest {
    ChunkZeroRequest::new(proj.clone(), short_id.clone(), run_id.clone(), needs)
}

fn assert_no_bible_blob(env: &Env) {
    let blobs = env.dir.join("artifacts").join("blobs");
    let count = match std::fs::read_dir(&blobs) {
        Ok(mut rd) => rd.next().is_some(),
        Err(_) => false,
    };
    assert!(!count, "no bible blob may be persisted on failure");
}

#[tokio::test]
async fn full_chunk_zero_assembly_with_new_supporting_character() {
    let env = open_env("full");
    let proj = project("proj-1");
    let short1 = short("short-1");
    let run1 = run("run-1");
    pin_basic(&env, &proj);

    // short-1's pinned manifest predates promotion: shared mara and
    // courtyard, run-local brass-key and courier.
    // (Pinned before assembly; promotion must never mutate it.)
    let manifest1 = env
        .manifests
        .pin_run_manifest(
            &env.directory,
            &proj,
            &short1,
            &run1,
            &[
                SharedAssetRequest::latest("char:mara"),
                SharedAssetRequest::latest("loc:courtyard"),
            ],
            &[
                LocalOverride::new(
                    "prop:brass-key",
                    None,
                    DirectoryAssetKind::Prop,
                    designed_hash("prop:brass-key"),
                    "run local prop",
                ),
                LocalOverride::new(
                    "char:courier",
                    None,
                    DirectoryAssetKind::Character,
                    designed_hash("char:courier"),
                    "run local courier",
                ),
            ],
            &[],
        )
        .unwrap();
    assert_eq!(manifest1.short_id, short1);

    let calls = Arc::new(Mutex::new(Vec::new()));
    let (mut cast, env_pass, prop_pass) = designers(calls.clone());
    cast.promote.insert("char:courier".to_string());
    let directory = DirectoryAdapter {
        store: env.directory.clone(),
    };
    let stager = StagerAdapter {
        store: env.promotions.clone(),
    };
    let needs = needs4();
    let request = request_for(&proj, &short1, &run1, needs.clone());
    let report = assemble_chunk_zero(
        &request,
        &directory,
        &cast,
        &env_pass,
        &prop_pass,
        &stager,
        &env.artifacts,
    )
    .await
    .unwrap();

    // All three independent passes ran, each scoped to its category.
    assert_eq!(
        *calls.lock().unwrap(),
        vec![
            EntityCategory::Cast,
            EntityCategory::SetLocation,
            EntityCategory::Prop
        ]
    );

    // All four entities resolve; pinned keep revision 1, designed are
    // run-local, and the courier carries its staged proposal id.
    verify_ready_for_timed_work(&report.bible, &needs).unwrap();
    verify_ready_for_timed_refs(
        &report.bible,
        &[
            "char:mara".to_string(),
            "loc:courtyard".to_string(),
            "prop:brass-key".to_string(),
            "char:courier".to_string(),
        ],
    )
    .unwrap();
    let mara = report.bible.resolve("char:mara").unwrap();
    assert!(mara.is_pinned());
    assert_eq!(mara.revision, Some(Revision::new(1)));
    assert!(!mara.run_local_override);
    let courier = report.bible.resolve("char:courier").unwrap();
    assert!(courier.is_run_local());
    assert_eq!(courier.source, ResolvedSource::RunLocalDesigned);
    assert_eq!(courier.revision, None);
    assert_eq!(courier.content_hash, designed_hash("char:courier"));
    let proposal_id = courier.staged_proposal_id.clone().unwrap();
    assert_eq!(
        report.staged_candidate_ids.get("char:courier"),
        Some(&proposal_id)
    );
    assert_eq!(report.pinned_entity_ids, vec!["char:mara", "loc:courtyard"]);
    assert!(report
        .designed_entity_ids
        .iter()
        .any(|id| id == "char:courier"));
    assert!(report
        .designed_entity_ids
        .iter()
        .any(|id| id == "prop:brass-key"));

    // Bible persisted and verified in the real artifact store.
    let bytes = env
        .artifacts
        .read(
            &report.artifact_ref,
            &ReadAuthorization {
                project_id: proj.clone(),
                run_id: Some(run1.clone()),
            },
        )
        .await
        .unwrap();
    assert_eq!(sha256_hex(&bytes), report.bible.content_hash.as_str());
    assert_eq!(report.artifact_ref.hash, report.bible.content_hash);
    let text = String::from_utf8(bytes).unwrap();
    assert!(text.contains("char:courier"));
    assert!(text.contains("prop:brass-key"));
    env.artifacts.verify(&report.artifact_ref).await.unwrap();

    // Courier is staged separately, NOT yet in the live directory.
    let staged = env.promotions.get_candidate(&proposal_id).unwrap();
    assert_eq!(staged.status, PromotionStatus::Staged);
    assert_eq!(staged.target_asset_id, "char:courier");
    assert!(env
        .directory
        .get_latest(&proj, "char:courier")
        .is_err_and(|e| matches!(e, DirectoryError::NotFound { .. })));

    // Promote through the real provenance + directory path.
    let provenance = slate_storage::ArtifactProvenanceStore::open_at(
        env.dir.join("artifacts-prov"),
        env.dir.join("provenance.sqlite"),
    )
    .unwrap();
    let record = provenance
        .publish_with_provenance(PublishWithProvenance {
            content: b"designed:char:courier".to_vec(),
            media_type: "text/plain".to_string(),
            project_id: proj.clone(),
            short_id: short1.clone(),
            run_id: run1.clone(),
            stage: StageId::new("chunk-zero-design".to_string()).unwrap(),
            attempt_id: AttemptId::new("attempt-courier-1".to_string()).unwrap(),
            directory_rev: 1,
            short_rev: 1,
            upstream_artifact_hashes: Vec::new(),
            upstream_refs: Vec::new(),
            generator_settings_json: r#"{"model":"offline"}"#.to_string(),
        })
        .await
        .unwrap();
    assert_eq!(record.artifact_hash, designed_hash("char:courier"));
    let published = env
        .promotions
        .promote_candidate(
            &env.directory,
            &provenance,
            &proposal_id,
            &PromotionPolicy::permissive(),
            None::<&PromotionApproval>,
        )
        .unwrap();
    assert_eq!(published.revision, Revision::new(1));
    assert_eq!(published.kind, DirectoryAssetKind::Character);
    let promoted = env.promotions.get_candidate(&proposal_id).unwrap();
    assert!(promoted.status.is_promoted());

    // Later short resolves the promoted courier from the directory.
    let short2 = short("short-2");
    let run2 = run("run-2");
    let manifest2 = env
        .manifests
        .pin_run_manifest(
            &env.directory,
            &proj,
            &short2,
            &run2,
            &[
                SharedAssetRequest::latest("char:mara"),
                SharedAssetRequest::latest("char:courier"),
            ],
            &[],
            &[],
        )
        .unwrap();
    let resolved = manifest2.resolve_asset("char:courier").unwrap();
    assert!(!resolved.is_local_override());
    assert_eq!(resolved.revision(), Some(Revision::new(1)));

    // short-1's pinned manifest is unchanged and still valid.
    let manifest1_after = env.manifests.load_run_manifest(&proj, &run1).unwrap();
    assert_eq!(manifest1_after, manifest1);
    let mara1 = manifest1_after.resolve_asset("char:mara").unwrap();
    assert_eq!(mara1.revision(), Some(Revision::new(1)));
    assert!(manifest1_after
        .resolve_asset("char:courier")
        .unwrap()
        .is_local_override());

    // Chunk 0 contributes zero frames, speech, and captions.
    let fps = Fps::new(24).unwrap();
    let chunk1 = TimedChunk::new(
        ChunkId::timed(1).unwrap(),
        1,
        FrameRange::new(0, 48).unwrap(),
        vec![slate_domain::BeatSegment::new(
            BeatId::new("beat-1".to_string()).unwrap(),
            FrameRange::new(0, 48).unwrap(),
        )],
        Default::default(),
        Default::default(),
        7,
    )
    .unwrap();
    let timeline = ShortTimeline::with_setup(report.bible.setup_chunk, fps, vec![chunk1]).unwrap();
    assert_eq!(timeline.total_frames(), 48);
    assert_eq!(timeline.setup().screen_time_frames(), 0);
    assert_eq!(timeline.setup().speech_in_edit_frames(), 0);
    assert_eq!(timeline.setup().captions_in_edit(), 0);
    assert!(timeline.setup().frame_range().is_none());
    assert!(timeline.setup().chunk_id().is_setup());
    assert_eq!(timeline.setup().chunk_id(), ChunkId::setup());
}

async fn assemble_with_inject(
    tag: &str,
    inject_kind: DesignPassKind,
    inject: Inject,
) -> (Env, ChunkZeroError) {
    let env = open_env(tag);
    let proj = project("proj-1");
    pin_basic(&env, &proj);
    let calls = Arc::new(Mutex::new(Vec::new()));
    let (mut cast, mut env_pass, mut prop_pass) = designers(calls);
    cast.promote.insert("char:courier".to_string());
    match inject_kind {
        DesignPassKind::Cast => cast.inject = Some(inject),
        DesignPassKind::Environment => env_pass.inject = Some(inject),
        DesignPassKind::Prop => prop_pass.inject = Some(inject),
    }
    let directory = DirectoryAdapter {
        store: env.directory.clone(),
    };
    let stager = StagerAdapter {
        store: env.promotions.clone(),
    };
    let request = request_for(&proj, &short("short-1"), &run("run-1"), needs4());
    let err = assemble_chunk_zero(
        &request,
        &directory,
        &cast,
        &env_pass,
        &prop_pass,
        &stager,
        &env.artifacts,
    )
    .await
    .unwrap_err();
    (env, err)
}

#[tokio::test]
async fn untimed_guard_rejects_frames_speech_and_captions() {
    let (env, err) =
        assemble_with_inject("frames", DesignPassKind::Cast, Inject::TimedFrames).await;
    assert!(
        matches!(err, ChunkZeroError::TimedContentInSetup { .. }),
        "frames: {err:?}"
    );
    assert_no_bible_blob(&env);

    let (env, err) = assemble_with_inject("speech", DesignPassKind::Cast, Inject::Speech).await;
    assert!(
        matches!(err, ChunkZeroError::SpeechInSetup { .. }),
        "speech: {err:?}"
    );
    assert_no_bible_blob(&env);

    let (env, err) = assemble_with_inject("captions", DesignPassKind::Prop, Inject::Captions).await;
    assert!(
        matches!(err, ChunkZeroError::CaptionsInSetup { .. }),
        "captions: {err:?}"
    );
    assert_no_bible_blob(&env);
}

#[tokio::test]
async fn unresolved_entity_and_id_collision_are_rejected() {
    // Prop designer omits a required prop.
    let env = open_env("unresolved");
    let proj = project("proj-1");
    pin_basic(&env, &proj);
    let calls = Arc::new(Mutex::new(Vec::new()));
    let (cast, env_pass, mut prop_pass) = designers(calls);
    prop_pass.omit.insert("prop:missing-lantern".to_string());
    let directory = DirectoryAdapter {
        store: env.directory.clone(),
    };
    let stager = StagerAdapter {
        store: env.promotions.clone(),
    };
    let mut needs = needs4();
    needs.push(OutlineEntityNeed::new(
        "prop:missing-lantern",
        EntityCategory::Prop,
    ));
    let request = request_for(&proj, &short("short-1"), &run("run-1"), needs);
    let err = assemble_chunk_zero(
        &request,
        &directory,
        &cast,
        &env_pass,
        &prop_pass,
        &stager,
        &env.artifacts,
    )
    .await
    .unwrap_err();
    assert!(
        matches!(err, ChunkZeroError::UnresolvedEntity { ref entity_id } if entity_id == "prop:missing-lantern"),
        "unresolved: {err:?}"
    );
    assert_no_bible_blob(&env);

    // Cast and prop passes emit the colliding id prop:brass-key.
    let env = open_env("collision");
    let proj = project("proj-1");
    pin_basic(&env, &proj);
    let calls = Arc::new(Mutex::new(Vec::new()));
    let (mut cast, env_pass, prop_pass) = designers(calls);
    cast.extra = vec![DesignedEntity::new(
        "prop:brass-key",
        EntityCategory::Cast,
        "clash".to_string(),
        hash_of(b"clash-entity"),
    )];
    let directory = DirectoryAdapter {
        store: env.directory.clone(),
    };
    let stager = StagerAdapter {
        store: env.promotions.clone(),
    };
    let request = request_for(&proj, &short("short-1"), &run("run-1"), needs4());
    let err = assemble_chunk_zero(
        &request,
        &directory,
        &cast,
        &env_pass,
        &prop_pass,
        &stager,
        &env.artifacts,
    )
    .await
    .unwrap_err();
    assert!(
        matches!(err, ChunkZeroError::EntityIdConflict { ref entity_id, .. } if entity_id == "prop:brass-key"),
        "collision: {err:?}"
    );
    assert_no_bible_blob(&env);
}

#[tokio::test]
async fn project_isolation_never_resolves_cross_project_entries() {
    let env = open_env("isolation");
    let proj_a = project("proj-a");
    let proj_b = project("proj-b");
    pin_basic(&env, &proj_a);

    let directory = DirectoryAdapter {
        store: env.directory.clone(),
    };
    // proj-b never sees proj-a's pinned mara.
    assert!(directory
        .lookup_pinned(&proj_b, "char:mara")
        .unwrap()
        .is_none());
    assert!(directory
        .lookup_pinned(&proj_a, "char:mara")
        .unwrap()
        .is_some());

    let stager = StagerAdapter {
        store: env.promotions.clone(),
    };
    let needs = needs4();

    // A valid proj-a bible fails verification scoped to proj-b.
    let calls = Arc::new(Mutex::new(Vec::new()));
    let (mut cast, env_pass, prop_pass) = designers(calls.clone());
    cast.promote.insert("char:courier".to_string());
    let request_a = request_for(&proj_a, &short("short-1"), &run("run-1"), needs.clone());
    let report = assemble_chunk_zero(
        &request_a,
        &directory,
        &cast,
        &env_pass,
        &prop_pass,
        &stager,
        &env.artifacts,
    )
    .await
    .unwrap();
    let cross =
        verify_ready_for_timed_work_for_project(&report.bible, &proj_b, &needs).unwrap_err();
    assert!(
        matches!(cross, ChunkZeroError::CrossProjectEntity { .. }),
        "cross-project verify: {cross:?}"
    );

    // Assembling for proj-b cannot resolve proj-a's mara: with the
    // cast designer omitting it, assembly fails unresolved and no
    // bible is persisted for proj-b.
    let calls2 = Arc::new(Mutex::new(Vec::new()));
    let (mut cast_b, env_b, prop_b) = designers(calls2);
    cast_b.omit.insert("char:mara".to_string());
    cast_b.omit.insert("char:courier".to_string());
    let request_b = request_for(&proj_b, &short("short-1"), &run("run-b"), needs);
    let err = assemble_chunk_zero(
        &request_b,
        &directory,
        &cast_b,
        &env_b,
        &prop_b,
        &stager,
        &env.artifacts,
    )
    .await
    .unwrap_err();
    assert!(
        matches!(err, ChunkZeroError::UnresolvedEntity { ref entity_id } if entity_id == "char:mara"),
        "proj-b assembly: {err:?}"
    );

    // Map lookups stay scoped too (no leaked manifest for proj-b).
    assert!(env
        .manifests
        .load_run_manifest(&proj_b, &run("run-1"))
        .is_err());
}

// --- pass-1 review regression tests ---

/// Stager that records every candidate handed to it, then delegates
/// to the real promotion store.
struct CountingStager {
    inner: StagerAdapter,
    staged: Arc<Mutex<Vec<StagedProjectCandidate>>>,
}

impl CandidatePromotionStager for CountingStager {
    fn stage_candidate(
        &self,
        candidate: &StagedProjectCandidate,
    ) -> Result<String, ChunkZeroError> {
        self.staged.lock().unwrap().push(candidate.clone());
        self.inner.stage_candidate(candidate)
    }
}

/// Artifact store whose bible persistence fails, either at `put` or
/// at `verify` (delegating the other half to the real store).
struct FailingArtifacts {
    inner: Option<LocalArtifactStore>,
    fail_verify: bool,
}

fn storage_failed(reason: &str) -> ArtifactStoreError {
    ArtifactStoreError::StorageFailed {
        reason: reason.to_string(),
    }
}

#[allow(async_fn_in_trait)]
impl ArtifactStore for FailingArtifacts {
    async fn put(&self, put: PutArtifact) -> Result<ArtifactRef, ArtifactStoreError> {
        match &self.inner {
            Some(inner) => inner.put(put).await,
            None => Err(storage_failed("forced bible put failure")),
        }
    }

    async fn verify(&self, artifact: &ArtifactRef) -> Result<VerifiedArtifact, ArtifactStoreError> {
        if self.fail_verify {
            return Err(storage_failed("forced bible verify failure"));
        }
        match &self.inner {
            Some(inner) => inner.verify(artifact).await,
            None => Err(storage_failed("forced bible verify failure")),
        }
    }

    async fn read(
        &self,
        artifact: &ArtifactRef,
        auth: &ReadAuthorization,
    ) -> Result<Vec<u8>, ArtifactStoreError> {
        match &self.inner {
            Some(inner) => inner.read(artifact, auth).await,
            None => Err(storage_failed("forced bible read failure")),
        }
    }

    async fn grant(
        &self,
        artifact: &ArtifactRef,
        auth: &ReadAuthorization,
    ) -> Result<ArtifactGrant, ArtifactStoreError> {
        match &self.inner {
            Some(inner) => inner.grant(artifact, auth).await,
            None => Err(storage_failed("forced bible grant failure")),
        }
    }
}

#[tokio::test]
async fn failed_bible_persistence_stages_zero_candidates() {
    for (tag, fail_verify) in [("put-fails", false), ("verify-fails", true)] {
        let env = open_env(tag);
        let proj = project("proj-1");
        pin_basic(&env, &proj);
        let calls = Arc::new(Mutex::new(Vec::new()));
        let (mut cast, env_pass, prop_pass) = designers(calls);
        cast.promote.insert("char:courier".to_string());
        let directory = DirectoryAdapter {
            store: env.directory.clone(),
        };
        let staged = Arc::new(Mutex::new(Vec::new()));
        let stager = CountingStager {
            inner: StagerAdapter {
                store: env.promotions.clone(),
            },
            staged: staged.clone(),
        };
        let artifacts = if fail_verify {
            FailingArtifacts {
                inner: Some(env.artifacts.clone()),
                fail_verify: true,
            }
        } else {
            FailingArtifacts {
                inner: None,
                fail_verify: false,
            }
        };
        let request = request_for(&proj, &short("short-1"), &run("run-1"), needs4());
        let err = assemble_chunk_zero(
            &request, &directory, &cast, &env_pass, &prop_pass, &stager, &artifacts,
        )
        .await
        .unwrap_err();
        assert!(
            matches!(err, ChunkZeroError::ArtifactStore(_)),
            "{tag}: {err:?}"
        );
        assert!(
            staged.lock().unwrap().is_empty(),
            "{tag}: bible persistence failed, so zero candidates may be staged"
        );
    }
}

#[tokio::test]
async fn prop_pass_emitting_cast_entity_is_rejected_out_of_scope() {
    let env = open_env("out-of-scope");
    let proj = project("proj-1");
    pin_basic(&env, &proj);
    let calls = Arc::new(Mutex::new(Vec::new()));
    let (cast, env_pass, mut prop_pass) = designers(calls);
    prop_pass.extra = vec![DesignedEntity::new(
        "char:stray",
        EntityCategory::Cast,
        "stray cast entity".to_string(),
        hash_of(b"stray-cast-entity"),
    )];
    let directory = DirectoryAdapter {
        store: env.directory.clone(),
    };
    let staged = Arc::new(Mutex::new(Vec::new()));
    let stager = CountingStager {
        inner: StagerAdapter {
            store: env.promotions.clone(),
        },
        staged: staged.clone(),
    };
    let request = request_for(&proj, &short("short-1"), &run("run-1"), needs4());
    let err = assemble_chunk_zero(
        &request,
        &directory,
        &cast,
        &env_pass,
        &prop_pass,
        &stager,
        &env.artifacts,
    )
    .await
    .unwrap_err();
    assert!(
        matches!(
            err,
            ChunkZeroError::OutOfScopeEntity {
                ref entity_id,
                pass: DesignPassKind::Prop,
                expected: EntityCategory::Prop,
                actual: EntityCategory::Cast,
            } if entity_id == "char:stray"
        ),
        "out-of-scope: {err:?}"
    );
    assert!(staged.lock().unwrap().is_empty());
    assert_no_bible_blob(&env);
}
