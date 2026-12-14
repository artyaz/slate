//! SLA-79 offline tests for resumable shot renders against a real
//! `LocalArtifactStore`: interrupt at frame 217, corrupt an earlier
//! frame, resume repairing only missing/damaged work, atomic
//! publication, per-shot invalidation, and profile changes.

use slate_domain::*;
use slate_media::*;
use slate_ports::*;
use slate_storage::{sha256_hex, LocalArtifactStore};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

static SEQ: AtomicU64 = AtomicU64::new(0);

fn test_store(tag: &str) -> (LocalArtifactStore, PathBuf) {
    let seq = SEQ.fetch_add(1, Ordering::SeqCst);
    let root = std::env::temp_dir().join(format!(
        "slate-resumable-render-{}-{tag}-{seq}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    let store_root = root.join("store");
    let store = LocalArtifactStore::new(&store_root).expect("artifact store");
    (store, store_root)
}

fn project(id: &str) -> ProjectId {
    ProjectId::new(id.to_string()).unwrap()
}

fn auth(project_id: &ProjectId) -> ReadAuthorization {
    ReadAuthorization {
        project_id: project_id.clone(),
        run_id: None,
    }
}

fn scene_hash(seed: &str) -> ContentHash {
    ContentHash::new(sha256_hex(seed.as_bytes())).unwrap()
}

fn spec(
    shot_id: &str,
    start: u32,
    end: u32,
    revision: u64,
    profile: &str,
    scene_seed: &str,
) -> ShotRenderSpec {
    ShotRenderSpec::new(
        shot_id.to_string(),
        FrameRange::new(start, end).unwrap(),
        Revision::new(revision),
        profile.to_string(),
        540,
        960,
        Fps::new(24).unwrap(),
        scene_hash(scene_seed),
    )
    .unwrap()
}

fn shot01() -> ShotRenderSpec {
    spec("shot-01", 0, 120, 1, "profile-v1", "scene-shot-01")
}
fn shot02() -> ShotRenderSpec {
    spec("shot-02", 120, 240, 1, "profile-v1", "scene-shot-02")
}
fn shot03() -> ShotRenderSpec {
    spec("shot-03", 240, 360, 1, "profile-v1", "scene-shot-03")
}

/// Deterministic counting renderer. Every call produces fresh bytes (so a
/// repaired corrupt blob never collides with the damaged blob still on
/// disk) and records `(shot_id, frame_index)` for exact-count asserts.
#[derive(Default)]
struct CountingRenderer {
    calls: Arc<Mutex<Vec<(String, u32)>>>,
    seq: AtomicU64,
    fail_at: Option<u32>,
    cancel_token: Option<CancellationToken>,
    cancel_at: Option<u32>,
}
impl CountingRenderer {
    fn new() -> Self {
        Self::default()
    }
    fn failing_at(frame: u32) -> Self {
        Self {
            fail_at: Some(frame),
            ..Self::default()
        }
    }
    fn cancelling_at(frame: u32, token: CancellationToken) -> Self {
        Self {
            cancel_at: Some(frame),
            cancel_token: Some(token),
            ..Self::default()
        }
    }
    fn calls_for(&self, shot_id: &str) -> Vec<u32> {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|(shot, _)| shot == shot_id)
            .map(|(_, frame)| *frame)
            .collect()
    }
    fn total_calls(&self) -> usize {
        self.calls.lock().unwrap().len()
    }
}

#[allow(async_fn_in_trait)]
impl FrameRangeRenderer for CountingRenderer {
    async fn render_frame(
        &self,
        spec: &ShotRenderSpec,
        frame_index: u32,
    ) -> Result<Vec<u8>, FrameRenderError> {
        if self.fail_at == Some(frame_index) {
            return Err(FrameRenderError::new(format!(
                "simulated crash at frame {frame_index}"
            )));
        }
        if self.cancel_at == Some(frame_index) {
            if let Some(token) = &self.cancel_token {
                token.cancel();
            }
            return Err(FrameRenderError::new("interruption requested"));
        }
        self.calls
            .lock()
            .unwrap()
            .push((spec.shot_id.clone(), frame_index));
        let gen = self.seq.fetch_add(1, Ordering::SeqCst);
        Ok(format!("frame:{}:{}:gen{gen}", spec.shot_id, frame_index).into_bytes())
    }
}

struct EmptyRenderer;
#[allow(async_fn_in_trait)]
impl FrameRangeRenderer for EmptyRenderer {
    async fn render_frame(
        &self,
        _spec: &ShotRenderSpec,
        _frame_index: u32,
    ) -> Result<Vec<u8>, FrameRenderError> {
        Ok(Vec::new())
    }
}

fn blob_path(store_root: &Path, artifact: &ArtifactRef) -> PathBuf {
    store_root.join("blobs").join(artifact.hash.as_str())
}

/// Flip one byte in the on-disk blob (same size, wrong hash).
fn corrupt_blob(store_root: &Path, artifact: &ArtifactRef) {
    let path = blob_path(store_root, artifact);
    let mut bytes = std::fs::read(&path).expect("read blob to corrupt");
    assert!(!bytes.is_empty());
    bytes[0] ^= 0xFF;
    std::fs::write(&path, bytes).expect("write corrupted blob");
}

/// Truncate the on-disk blob (wrong size).
fn truncate_blob(store_root: &Path, artifact: &ArtifactRef) {
    let path = blob_path(store_root, artifact);
    let bytes = std::fs::read(&path).expect("read blob to truncate");
    std::fs::write(&path, &bytes[..bytes.len() / 2]).expect("truncate blob");
}

fn entry_for(ledger: &FrameRenderLedger, shot_id: &str, frame_index: u32) -> FrameManifestEntry {
    ledger
        .entry(shot_id, frame_index)
        .expect("ledger entry exists")
}

/// Exact SLA-79 acceptance scenario: complete `shot-01`, interrupt
/// `shot-02` at frame 217, corrupt earlier frame 150, then resume —
/// only frame 150 and frames `217..240` (24 frames) are re-rendered and
/// `shot-02` publishes atomically only once all 120 frames verify.
#[tokio::test]
async fn interrupt_at_217_and_corrupt_frame_resume_repairs_only_missing_and_corrupt() {
    let (store, store_root) = test_store("acceptance");
    let project_id = project("proj-sla79");
    let renderer =
        ResumableShotRenderer::with_fresh_ledger(store.clone(), project_id.clone(), None);
    let ledger = renderer.ledger().clone();
    let auth = auth(&project_id);
    let token = CancellationToken::new();

    // 1. shot-01 [0, 120) renders completely and publishes.
    let counting = CountingRenderer::new();
    let out1 = renderer
        .render_shot(&shot01(), &counting, &auth, &token)
        .await
        .expect("shot-01 renders");
    assert_eq!(out1.rendered_count(), 120);
    assert_eq!(out1.published.len(), 120);
    assert_eq!(out1.published.frame_range, FrameRange::new(0, 120).unwrap());
    assert!(renderer.published_sequence("shot-01").is_some());

    // 2. shot-02 [120, 240) is interrupted at frame 217.
    let crashing = CountingRenderer::failing_at(217);
    let err = renderer
        .render_shot(&shot02(), &crashing, &auth, &token)
        .await
        .expect_err("shot-02 interrupted at 217");
    assert_eq!(
        err,
        ResumableRenderError::RendererFailed {
            shot_id: "shot-02".to_string(),
            frame_index: 217,
            reason: "simulated crash at frame 217".to_string(),
            retryable: true,
            completed_this_call: 97,
        }
    );
    // Frames 120..217 are persisted; 217..240 are missing; NOT published.
    assert_eq!(ledger.entry_count("shot-02"), 97);
    assert!(ledger.entry("shot-02", 216).is_some());
    assert!(ledger.entry("shot-02", 217).is_none());
    assert!(renderer.published_sequence("shot-02").is_none());
    assert_eq!(
        renderer
            .try_publish(&shot02(), &auth)
            .await
            .expect("try_publish"),
        None
    );

    // 3. Corrupt the on-disk blob of earlier frame 150.
    let corrupted_ref = entry_for(&ledger, "shot-02", 150).artifact_ref.clone();
    corrupt_blob(&store_root, &corrupted_ref);
    assert!(store.verify(&corrupted_ref).await.is_err());

    let plan = renderer
        .plan_frame_work(&shot02(), &auth)
        .await
        .expect("plan after corruption");
    assert_eq!(plan.reused_count(), 96);
    assert_eq!(plan.corrupt_count(), 1);
    assert_eq!(plan.missing_count(), 23);
    assert_eq!(plan.invalidated_count(), 0);
    assert_eq!(plan.disposition_of(150), Some(FrameDisposition::Corrupt));
    assert_eq!(plan.disposition_of(151), Some(FrameDisposition::Reused));
    assert_eq!(plan.disposition_of(217), Some(FrameDisposition::Missing));
    let mut expected: Vec<u32> = vec![150];
    expected.extend(217..240);
    assert_eq!(plan.scheduled_frames(), expected);
    // shot-01 is untouched by shot-02's damage.
    let plan1 = renderer
        .plan_frame_work(&shot01(), &auth)
        .await
        .expect("plan shot-01");
    assert!(plan1.is_complete());

    // 4. Resume: exactly 1 corrupted + 23 missing = 24 frames render.
    let resume = CountingRenderer::new();
    let out2 = renderer
        .render_shot(&shot02(), &resume, &auth, &token)
        .await
        .expect("shot-02 resumes");
    assert_eq!(out2.rendered_frames, expected);
    assert_eq!(out2.rendered_count(), 24);
    assert_eq!(out2.reused_count(), 96);
    assert_eq!(resume.calls_for("shot-02"), expected);
    assert_eq!(resume.total_calls(), 24);
    // Atomic publication only now, with exactly 120 verified frames.
    let published = renderer
        .published_sequence("shot-02")
        .expect("shot-02 published after resume");
    assert_eq!(published.len(), 120);
    assert_eq!(published.frames.first().unwrap().frame_index, 120);
    assert_eq!(published.frames.last().unwrap().frame_index, 239);
    assert_eq!(published.input_fingerprint, shot02().input_fingerprint());
    assert_eq!(published.shot_revision, Revision::new(1));
    // The repaired frame 150 carries a new verified artifact.
    let repaired = entry_for(&ledger, "shot-02", 150);
    assert_ne!(repaired.artifact_ref.hash, corrupted_ref.hash);
    assert!(store.verify(&repaired.artifact_ref).await.is_ok());
    for record in &published.frames {
        assert!(store.verify(&record.artifact_ref).await.is_ok());
    }

    // A further run reuses everything: zero renders.
    let again = CountingRenderer::new();
    let out2b = renderer
        .render_shot(&shot02(), &again, &auth, &CancellationToken::new())
        .await
        .expect("shot-02 fully reusable");
    assert_eq!(out2b.rendered_count(), 0);
    assert_eq!(again.total_calls(), 0);
    let _ = std::fs::remove_dir_all(store_root.parent().unwrap());
}

/// Editing one shot (`shot_revision` + `scene_input_hash`) invalidates
/// only that shot; unaffected shots render zero frames.
#[tokio::test]
async fn editing_one_shot_leaves_unaffected_shots_valid() {
    let (store, store_root) = test_store("edit-one");
    let project_id = project("proj-edit");
    let renderer = ResumableShotRenderer::with_fresh_ledger(store, project_id.clone(), None);
    let auth = auth(&project_id);
    let token = CancellationToken::new();

    let counting = CountingRenderer::new();
    for s in [shot01(), shot02(), shot03()] {
        let out = renderer
            .render_shot(&s, &counting, &auth, &token)
            .await
            .expect("initial render");
        assert_eq!(out.rendered_count(), 120);
    }
    assert_eq!(counting.total_calls(), 360);
    for shot in ["shot-01", "shot-02", "shot-03"] {
        assert!(renderer.published_sequence(shot).is_some());
    }

    // Bump shot-02 only: revision 2 with a new scene input hash.
    let edited = spec("shot-02", 120, 240, 2, "profile-v1", "scene-shot-02-v2");
    assert_ne!(edited.input_fingerprint(), shot02().input_fingerprint());
    let plan = renderer
        .plan_frame_work(&edited, &auth)
        .await
        .expect("plan edited shot-02");
    assert_eq!(plan.invalidated_count(), 120);
    assert_eq!(plan.reused_count(), 0);
    // Stale publication is dropped as soon as the new spec is planned.
    assert!(renderer.published_sequence("shot-02").is_none());
    assert!(renderer.published_sequence("shot-01").is_some());
    assert!(renderer.published_sequence("shot-03").is_some());

    let counting2 = CountingRenderer::new();
    let token2 = CancellationToken::new();
    let o1 = renderer
        .render_shot(&shot01(), &counting2, &auth, &token2)
        .await
        .expect("shot-01 rerun");
    let o2 = renderer
        .render_shot(&edited, &counting2, &auth, &token2)
        .await
        .expect("shot-02 rerun");
    let o3 = renderer
        .render_shot(&shot03(), &counting2, &auth, &token2)
        .await
        .expect("shot-03 rerun");
    assert_eq!(o1.rendered_count(), 0, "shot-01 unaffected");
    assert_eq!(o2.rendered_count(), 120, "shot-02 fully invalidated");
    assert_eq!(o3.rendered_count(), 0, "shot-03 unaffected");
    assert_eq!(counting2.calls_for("shot-01").len(), 0);
    assert_eq!(counting2.calls_for("shot-02").len(), 120);
    assert_eq!(counting2.calls_for("shot-03").len(), 0);
    let published = renderer
        .published_sequence("shot-02")
        .expect("edited shot-02 republished");
    assert_eq!(published.shot_revision, Revision::new(2));
    assert_eq!(published.input_fingerprint, edited.input_fingerprint());
    assert_eq!(published.len(), 120);
    let _ = std::fs::remove_dir_all(store_root.parent().unwrap());
}

/// A truncated blob in `shot-01` (frame 42) is repaired alone: resume
/// renders exactly that one frame and leaves the other shots untouched.
#[tokio::test]
async fn truncated_blob_in_shot01_repairs_only_that_frame() {
    let (store, store_root) = test_store("truncate42");
    let project_id = project("proj-trunc");
    let renderer = ResumableShotRenderer::with_fresh_ledger(store, project_id.clone(), None);
    let auth = auth(&project_id);
    let token = CancellationToken::new();
    let counting = CountingRenderer::new();
    for s in [shot01(), shot02(), shot03()] {
        renderer
            .render_shot(&s, &counting, &auth, &token)
            .await
            .expect("initial render");
    }
    let broken = entry_for(renderer.ledger(), "shot-01", 42)
        .artifact_ref
        .clone();
    truncate_blob(&store_root, &broken);

    let resume = CountingRenderer::new();
    let token2 = CancellationToken::new();
    let o1 = renderer
        .render_shot(&shot01(), &resume, &auth, &token2)
        .await
        .expect("shot-01 repair");
    assert_eq!(o1.rendered_frames, vec![42]);
    assert_eq!(o1.reused_count(), 119);
    let o2 = renderer
        .render_shot(&shot02(), &resume, &auth, &token2)
        .await
        .expect("shot-02 rerun");
    let o3 = renderer
        .render_shot(&shot03(), &resume, &auth, &token2)
        .await
        .expect("shot-03 rerun");
    assert_eq!(o2.rendered_count(), 0);
    assert_eq!(o3.rendered_count(), 0);
    assert_eq!(resume.total_calls(), 1);
    assert_eq!(renderer.published_sequence("shot-01").unwrap().len(), 120);
    let _ = std::fs::remove_dir_all(store_root.parent().unwrap());
}

/// Changing `renderer_profile_id` invalidates and re-renders cleanly.
#[tokio::test]
async fn renderer_profile_change_invalidates_and_rerenders() {
    let (store, store_root) = test_store("profile");
    let project_id = project("proj-profile");
    let renderer = ResumableShotRenderer::with_fresh_ledger(store, project_id.clone(), None);
    let auth = auth(&project_id);
    let token = CancellationToken::new();
    renderer
        .render_shot(&shot01(), &CountingRenderer::new(), &auth, &token)
        .await
        .expect("v1 render");

    let v2 = spec("shot-01", 0, 120, 1, "profile-v2", "scene-shot-01");
    let plan = renderer
        .plan_frame_work(&v2, &auth)
        .await
        .expect("plan profile v2");
    assert_eq!(plan.invalidated_count(), 120);
    assert_eq!(plan.reused_count(), 0);
    assert!(renderer.published_sequence("shot-01").is_none());

    let counting = CountingRenderer::new();
    let out = renderer
        .render_shot(&v2, &counting, &auth, &CancellationToken::new())
        .await
        .expect("v2 render");
    assert_eq!(out.rendered_count(), 120);
    assert_eq!(out.published.renderer_profile_id, "profile-v2");
    // Entries now carry the new profile and fingerprint.
    let entry = entry_for(renderer.ledger(), "shot-01", 0);
    assert_eq!(entry.renderer_profile_id, "profile-v2");
    assert_eq!(entry.input_fingerprint, v2.input_fingerprint());
    assert!(entry.matches_spec(&v2));
    assert!(!entry.matches_spec(&shot01()));
    let _ = std::fs::remove_dir_all(store_root.parent().unwrap());
}

/// Cancellation mid-shot keeps completed frames, publishes nothing, and
/// resumes with only the remaining frames.
#[tokio::test]
async fn cancellation_mid_shot_resumes_with_remaining_frames() {
    let (store, store_root) = test_store("cancel");
    let project_id = project("proj-cancel");
    let renderer = ResumableShotRenderer::with_fresh_ledger(store, project_id.clone(), None);
    let auth = auth(&project_id);
    let token = CancellationToken::new();
    let small = spec("shot-small", 0, 10, 1, "profile-v1", "scene-small");
    let cancelling = CountingRenderer::cancelling_at(5, token.clone());
    let err = renderer
        .render_shot(&small, &cancelling, &auth, &token)
        .await
        .expect_err("cancelled at frame 5");
    assert_eq!(
        err,
        ResumableRenderError::Interrupted {
            shot_id: "shot-small".to_string(),
            next_frame: 5,
            completed_this_call: 5,
        }
    );
    assert_eq!(renderer.ledger().entry_count("shot-small"), 5);
    assert!(renderer.published_sequence("shot-small").is_none());

    let counting = CountingRenderer::new();
    let out = renderer
        .render_shot(&small, &counting, &auth, &CancellationToken::new())
        .await
        .expect("resume after cancel");
    assert_eq!(out.rendered_frames, vec![5, 6, 7, 8, 9]);
    assert_eq!(out.reused_count(), 5);
    assert_eq!(out.published.len(), 10);
    let _ = std::fs::remove_dir_all(store_root.parent().unwrap());
}

/// Reuse requires the caller's project grant: planning as another
/// project classifies verified frames as not reusable.
#[tokio::test]
async fn reuse_requires_project_grant() {
    let (store, store_root) = test_store("grant");
    let project_id = project("proj-owner");
    let renderer = ResumableShotRenderer::with_fresh_ledger(store, project_id.clone(), None);
    renderer
        .render_shot(
            &shot01(),
            &CountingRenderer::new(),
            &auth(&project_id),
            &CancellationToken::new(),
        )
        .await
        .expect("render");
    let foreign = auth(&project("proj-other"));
    let plan = renderer
        .plan_frame_work(&shot01(), &foreign)
        .await
        .expect("foreign plan");
    assert_eq!(plan.reused_count(), 0);
    assert_eq!(plan.corrupt_count(), 120);
    assert_eq!(
        renderer
            .try_publish(&shot01(), &foreign)
            .await
            .expect("foreign publish"),
        None
    );
    let plan = renderer
        .plan_frame_work(&shot01(), &auth(&project_id))
        .await
        .expect("owner plan");
    assert!(plan.is_complete());
    let _ = std::fs::remove_dir_all(store_root.parent().unwrap());
}

/// Fingerprint covers every input; invalid specs are rejected; an empty
/// rendered frame is a renderer failure that ledgers nothing.
#[tokio::test]
async fn fingerprint_covers_all_inputs_and_specs_validate() {
    let base = shot01();
    let fp = base.input_fingerprint();
    assert_eq!(fp, base.input_fingerprint());
    assert_eq!(
        fp,
        compute_input_fingerprint(
            "shot-01",
            Revision::new(1),
            "profile-v1",
            540,
            960,
            Fps::new(24).unwrap(),
            &scene_hash("scene-shot-01"),
        )
    );
    let variants = [
        spec("shot-01", 0, 120, 2, "profile-v1", "scene-shot-01"),
        spec("shot-01", 0, 120, 1, "profile-v2", "scene-shot-01"),
        spec("shot-01", 0, 120, 1, "profile-v1", "scene-other"),
        spec("shot-09", 0, 120, 1, "profile-v1", "scene-shot-01"),
        ShotRenderSpec::new(
            "shot-01".to_string(),
            FrameRange::new(0, 120).unwrap(),
            Revision::new(1),
            "profile-v1".to_string(),
            1080,
            960,
            Fps::new(24).unwrap(),
            scene_hash("scene-shot-01"),
        )
        .unwrap(),
        ShotRenderSpec::new(
            "shot-01".to_string(),
            FrameRange::new(0, 120).unwrap(),
            Revision::new(1),
            "profile-v1".to_string(),
            540,
            960,
            Fps::new(30).unwrap(),
            scene_hash("scene-shot-01"),
        )
        .unwrap(),
    ];
    for variant in variants {
        assert_ne!(variant.input_fingerprint(), fp);
    }

    // end_frame 7201 > 24*300: rejected.
    assert!(matches!(
        ShotRenderSpec::new(
            "shot-x".to_string(),
            FrameRange::new(0, 7201).unwrap(),
            Revision::new(1),
            "profile-v1".to_string(),
            540,
            960,
            Fps::new(24).unwrap(),
            scene_hash("scene-x"),
        ),
        Err(ResumableRenderError::InvalidSpec { .. })
    ));
    // Empty shot id and zero width: rejected.
    for bad in [spec_raw("", 540), spec_raw("shot-x", 0)] {
        assert!(matches!(bad, Err(ResumableRenderError::InvalidSpec { .. })));
    }

    // Empty frame bytes: RendererFailed on frame 0, nothing ledgered.
    let (store, store_root) = test_store("empty");
    let project_id = project("proj-empty");
    let renderer = ResumableShotRenderer::with_fresh_ledger(store, project_id, None);
    let small = spec("shot-small", 0, 3, 1, "profile-v1", "scene-small");
    let err = renderer
        .render_shot(
            &small,
            &EmptyRenderer,
            &auth(&project("proj-empty")),
            &CancellationToken::new(),
        )
        .await
        .expect_err("empty frame rejected");
    assert!(matches!(
        err,
        ResumableRenderError::RendererFailed {
            frame_index: 0,
            completed_this_call: 0,
            ..
        }
    ));
    assert_eq!(renderer.ledger().total_entries(), 0);
    assert!(renderer.published_sequence("shot-small").is_none());
    let _ = std::fs::remove_dir_all(store_root.parent().unwrap());
}

fn spec_raw(shot_id: &str, width: u32) -> Result<ShotRenderSpec, ResumableRenderError> {
    ShotRenderSpec::new(
        shot_id.to_string(),
        FrameRange::new(0, 10).unwrap(),
        Revision::new(1),
        "profile-v1".to_string(),
        width,
        960,
        Fps::new(24).unwrap(),
        scene_hash("scene-raw"),
    )
}
