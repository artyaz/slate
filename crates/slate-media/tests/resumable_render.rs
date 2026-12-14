//! SLA-79 offline tests for resumable shot renders against a real
//! `LocalArtifactStore`: interrupt at frame 217, corrupt an earlier
//! frame, resume repairing only missing/damaged work, atomic
//! publication, per-shot invalidation, and profile changes.

use slate_domain::*;
use slate_media::*;
use slate_ports::*;
use slate_storage::{sha256_hex, LocalArtifactStore};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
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

fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

fn png_chunk(out: &mut Vec<u8>, chunk_type: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(chunk_type);
    out.extend_from_slice(data);
    let mut crc_data = Vec::with_capacity(4 + data.len());
    crc_data.extend_from_slice(chunk_type);
    crc_data.extend_from_slice(data);
    out.extend_from_slice(&crc32_ieee(&crc_data).to_be_bytes());
}

/// Minimal structurally valid PNG for `width` x `height`: signature,
/// `IHDR` (color type 2, bit depth 8), a `tEXt` chunk carrying `label`
/// (so each render's bytes stay distinct), an `IDAT` holding real
/// zlib-compressed scanlines (filter byte 0 plus zero pixels per row),
/// and `IEND`, all with valid CRCs.
fn minimal_png(width: u32, height: u32, label: &str) -> Vec<u8> {
    png_with_idat_payload(width, height, label, None)
}

/// PNG as above, but with `idat_payload` used verbatim as the IDAT
/// data (`None` compresses the real scanlines). For rejection tests.
fn png_with_idat_payload(
    width: u32,
    height: u32,
    label: &str,
    idat_payload: Option<Vec<u8>>,
) -> Vec<u8> {
    let mut out = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    png_chunk(&mut out, b"IHDR", &ihdr);
    let mut text = b"Comment\0".to_vec();
    text.extend_from_slice(label.as_bytes());
    png_chunk(&mut out, b"tEXt", &text);
    let idat = idat_payload.unwrap_or_else(|| {
        let row_bytes = (width as usize) * 3;
        let mut raw = Vec::with_capacity((row_bytes + 1) * height as usize);
        for _ in 0..height {
            raw.push(0u8);
            raw.extend_from_slice(&vec![0u8; row_bytes]);
        }
        miniz_oxide::deflate::compress_to_vec_zlib(&raw, 6)
    });
    png_chunk(&mut out, b"IDAT", &idat);
    png_chunk(&mut out, b"IEND", &[]);
    out
}

/// Deterministic counting renderer. Every call produces fresh bytes (so a
/// repaired corrupt blob never collides with the damaged blob still on
/// disk) and records `(shot_id, frame_index)` for exact-count asserts.
/// Bytes are real minimal PNGs at the spec dimensions.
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
        Ok(minimal_png(
            spec.width,
            spec.height,
            &format!("frame:{}:{}:gen{gen}", spec.shot_id, frame_index),
        ))
    }
}

/// Strictly deterministic renderer: frame N always produces
/// byte-for-byte identical PNG output on every render, so a repaired
/// corrupt blob hashes to exactly the original content hash.
struct DeterministicRenderer;
#[allow(async_fn_in_trait)]
impl FrameRangeRenderer for DeterministicRenderer {
    async fn render_frame(
        &self,
        spec: &ShotRenderSpec,
        frame_index: u32,
    ) -> Result<Vec<u8>, FrameRenderError> {
        Ok(minimal_png(
            spec.width,
            spec.height,
            &format!("frame:{}:{frame_index}", spec.shot_id),
        ))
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

/// Renderer returning fixed (invalid) bytes, for PNG rejection tests.
struct BadRenderer {
    bytes: Vec<u8>,
}
#[allow(async_fn_in_trait)]
impl FrameRangeRenderer for BadRenderer {
    async fn render_frame(
        &self,
        _spec: &ShotRenderSpec,
        _frame_index: u32,
    ) -> Result<Vec<u8>, FrameRenderError> {
        Ok(self.bytes.clone())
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
            0,
            120,
        )
    );
    let variants = [
        spec("shot-01", 0, 60, 1, "profile-v1", "scene-shot-01"),
        spec("shot-01", 10, 120, 1, "profile-v1", "scene-shot-01"),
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

/// Changing `frame_range` changes the fingerprint and invalidates the
/// overlapping frames rendered under the old range.
#[tokio::test]
async fn frame_range_change_invalidates_overlapping_frames() {
    let (store, store_root) = test_store("range");
    let project_id = project("proj-range");
    let renderer = ResumableShotRenderer::with_fresh_ledger(store, project_id.clone(), None);
    let auth = auth(&project_id);
    let small = spec("shot-r", 0, 10, 1, "profile-v1", "scene-r");
    renderer
        .render_shot(
            &small,
            &CountingRenderer::new(),
            &auth,
            &CancellationToken::new(),
        )
        .await
        .expect("initial render");

    // Extended range: same shot/revision/profile/scene, new end.
    let extended = spec("shot-r", 0, 20, 1, "profile-v1", "scene-r");
    assert_ne!(extended.input_fingerprint(), small.input_fingerprint());
    let plan = renderer
        .plan_frame_work(&extended, &auth)
        .await
        .expect("plan extended");
    assert_eq!(plan.invalidated_count(), 10);
    assert_eq!(plan.missing_count(), 10);
    assert_eq!(plan.reused_count(), 0);
    for frame in 0..10 {
        assert_eq!(
            plan.disposition_of(frame),
            Some(FrameDisposition::Invalidated),
            "overlapping frame {frame}"
        );
    }
    for frame in 10..20 {
        assert_eq!(
            plan.disposition_of(frame),
            Some(FrameDisposition::Missing),
            "new frame {frame}"
        );
    }
    assert!(renderer.published_sequence("shot-r").is_none());

    // Shifted range: overlapping frames 5..10 are invalidated, unseen
    // frames are missing.
    let shifted = spec("shot-r", 5, 15, 1, "profile-v1", "scene-r");
    assert_ne!(shifted.input_fingerprint(), small.input_fingerprint());
    assert_ne!(shifted.input_fingerprint(), extended.input_fingerprint());
    let plan = renderer
        .plan_frame_work(&shifted, &auth)
        .await
        .expect("plan shifted");
    assert_eq!(plan.invalidated_count(), 5);
    assert_eq!(plan.missing_count(), 5);
    assert_eq!(plan.reused_count(), 0);
    let _ = std::fs::remove_dir_all(store_root.parent().unwrap());
}

/// Store wrapper whose `grant` fails with `StorageFailed` while armed:
/// publication must propagate the outage, not collapse it to `None`.
#[derive(Clone)]
struct GrantFailingStore {
    inner: LocalArtifactStore,
    armed: Arc<AtomicBool>,
}
#[allow(async_fn_in_trait)]
impl ArtifactStore for GrantFailingStore {
    async fn put(&self, put: PutArtifact) -> Result<ArtifactRef, ArtifactStoreError> {
        self.inner.put(put).await
    }
    async fn verify(&self, artifact: &ArtifactRef) -> Result<VerifiedArtifact, ArtifactStoreError> {
        self.inner.verify(artifact).await
    }
    async fn read(
        &self,
        artifact: &ArtifactRef,
        auth: &ReadAuthorization,
    ) -> Result<Vec<u8>, ArtifactStoreError> {
        self.inner.read(artifact, auth).await
    }
    async fn grant(
        &self,
        artifact: &ArtifactRef,
        _auth: &ReadAuthorization,
    ) -> Result<ArtifactGrant, ArtifactStoreError> {
        if self.armed.load(Ordering::SeqCst) {
            return Err(ArtifactStoreError::StorageFailed {
                reason: "simulated grant storage outage".to_string(),
            });
        }
        self.inner.grant(artifact, _auth).await
    }
}

#[tokio::test]
async fn grant_storage_failure_propagates_from_try_publish() {
    let (store, store_root) = test_store("grant-outage");
    let project_id = project("proj-grant-outage");
    let ledger = FrameRenderLedger::new();
    let auth = auth(&project_id);
    let small = spec("shot-g", 0, 4, 1, "profile-v1", "scene-g");
    let renderer =
        ResumableShotRenderer::new(store.clone(), project_id.clone(), None, ledger.clone());
    renderer
        .render_shot(
            &small,
            &CountingRenderer::new(),
            &auth,
            &CancellationToken::new(),
        )
        .await
        .expect("initial render");
    assert!(renderer.published_sequence("shot-g").is_some());

    let armed = Arc::new(AtomicBool::new(true));
    let failing = ResumableShotRenderer::new(
        GrantFailingStore {
            inner: store,
            armed,
        },
        project_id.clone(),
        None,
        ledger,
    );
    let err = failing
        .try_publish(&small, &auth)
        .await
        .expect_err("grant outage must propagate");
    assert!(
        matches!(err, ResumableRenderError::StorageFailed { .. }),
        "expected StorageFailed, got {err:?}"
    );
    assert!(
        err.to_string().contains("simulated grant storage outage"),
        "outage reason must survive: {err}"
    );
    let _ = std::fs::remove_dir_all(store_root.parent().unwrap());
}

/// Store wrapper that, on its first `verify`, records a different
/// artifact for one frame in the shared ledger — simulating a
/// concurrent ledger update landing while `try_publish` verifies.
#[derive(Clone)]
struct MutatingStore {
    inner: LocalArtifactStore,
    ledger: FrameRenderLedger,
    shot_id: String,
    frame_index: u32,
    replacement_ref: ArtifactRef,
    triggered: Arc<AtomicBool>,
}
#[allow(async_fn_in_trait)]
impl ArtifactStore for MutatingStore {
    async fn put(&self, put: PutArtifact) -> Result<ArtifactRef, ArtifactStoreError> {
        self.inner.put(put).await
    }
    async fn verify(&self, artifact: &ArtifactRef) -> Result<VerifiedArtifact, ArtifactStoreError> {
        let result = self.inner.verify(artifact).await;
        if !self.triggered.swap(true, Ordering::SeqCst) {
            if let Some(mut entry) = self.ledger.entry(&self.shot_id, self.frame_index) {
                entry.artifact_ref = self.replacement_ref.clone();
                self.ledger.record(entry);
            }
        }
        result
    }
    async fn read(
        &self,
        artifact: &ArtifactRef,
        auth: &ReadAuthorization,
    ) -> Result<Vec<u8>, ArtifactStoreError> {
        self.inner.read(artifact, auth).await
    }
    async fn grant(
        &self,
        artifact: &ArtifactRef,
        auth: &ReadAuthorization,
    ) -> Result<ArtifactGrant, ArtifactStoreError> {
        self.inner.grant(artifact, auth).await
    }
}

#[tokio::test]
async fn concurrent_ledger_update_during_publish_is_not_published() {
    let (store, store_root) = test_store("concurrent");
    let project_id = project("proj-concurrent");
    let ledger = FrameRenderLedger::new();
    let auth = auth(&project_id);
    let small = spec("shot-c", 0, 4, 1, "profile-v1", "scene-c");
    let renderer =
        ResumableShotRenderer::new(store.clone(), project_id.clone(), None, ledger.clone());
    renderer
        .render_shot(
            &small,
            &CountingRenderer::new(),
            &auth,
            &CancellationToken::new(),
        )
        .await
        .expect("initial render");
    let original_ref = entry_for(&ledger, "shot-c", 1).artifact_ref.clone();

    // A distinct verified artifact becomes the concurrent replacement.
    let replacement_ref = store
        .put(PutArtifact {
            content: minimal_png(small.width, small.height, "concurrent-replacement"),
            media_type: FRAME_ARTIFACT_MEDIA_TYPE.to_string(),
            grant: NewArtifactGrant {
                project_id: project_id.clone(),
                run_id: None,
                producing_stage: StageId::new(FRAME_RENDER_STAGE.to_string()).expect("stage"),
            },
        })
        .await
        .expect("replacement put");
    assert_ne!(replacement_ref.hash, original_ref.hash);

    let mutating = ResumableShotRenderer::new(
        MutatingStore {
            inner: store,
            ledger: ledger.clone(),
            shot_id: "shot-c".to_string(),
            frame_index: 1,
            replacement_ref: replacement_ref.clone(),
            triggered: Arc::new(AtomicBool::new(false)),
        },
        project_id,
        None,
        ledger.clone(),
    );
    let result = mutating
        .try_publish(&small, &auth)
        .await
        .expect("try_publish");
    assert_eq!(
        entry_for(&ledger, "shot-c", 1).artifact_ref.hash,
        replacement_ref.hash,
        "concurrent update landed during verification"
    );
    assert_eq!(result, None, "stale snapshot must not publish");
    let published = mutating.published_sequence("shot-c");
    assert!(
        published.is_none()
            || published
                .as_ref()
                .is_some_and(|p| p.frame_ref(1) != Some(&original_ref)),
        "stale sequence must not be the published one: {published:?}"
    );
    let _ = std::fs::remove_dir_all(store_root.parent().unwrap());
}

/// Non-PNG, truncated, and wrong-dimension renderer bytes are rejected
/// before storage: `RendererFailed`, nothing ledgered or published.
#[tokio::test]
async fn non_png_and_wrong_dimension_frames_rejected_before_storage() {
    let small = spec("shot-p", 0, 3, 1, "profile-v1", "scene-p");
    let valid = minimal_png(small.width, small.height, "valid");
    let mut truncated = valid.clone();
    truncated.truncate(valid.len() / 2);
    let cases: Vec<(&str, Vec<u8>)> = vec![
        ("not-an-image", b"not an image".to_vec()),
        ("truncated", truncated),
        ("wrong-dimensions", minimal_png(8, 8, "tiny")),
        (
            "bogus-idat",
            png_with_idat_payload(
                small.width,
                small.height,
                "bogus",
                Some(b"not zlib".to_vec()),
            ),
        ),
        (
            "empty-idat",
            png_with_idat_payload(small.width, small.height, "empty", Some(Vec::new())),
        ),
    ];
    for (tag, bytes) in cases {
        let (store, store_root) = test_store(tag);
        let project_id = project("proj-png");
        let renderer = ResumableShotRenderer::with_fresh_ledger(store, project_id.clone(), None);
        let err = renderer
            .render_shot(
                &small,
                &BadRenderer { bytes },
                &auth(&project_id),
                &CancellationToken::new(),
            )
            .await
            .expect_err("invalid PNG bytes must be rejected");
        assert!(
            matches!(
                err,
                ResumableRenderError::RendererFailed {
                    frame_index: 0,
                    completed_this_call: 0,
                    ..
                }
            ),
            "{tag}: expected RendererFailed at frame 0, got {err:?}"
        );
        assert!(
            err.to_string().contains("PNG"),
            "{tag}: reason must name PNG validation: {err}"
        );
        assert_eq!(
            renderer.ledger().total_entries(),
            0,
            "{tag}: nothing ledgered"
        );
        assert!(
            renderer.published_sequence("shot-p").is_none(),
            "{tag}: nothing published"
        );
        let _ = std::fs::remove_dir_all(store_root.parent().unwrap());
    }
}

/// With a strictly deterministic renderer, a corrupt frame blob is
/// healed on resume: re-rendering frame 150 produces byte-identical
/// output, the store replaces the corrupt blob under the same content
/// hash, and the full shot publishes with the exact original hashes.
#[tokio::test]
async fn deterministic_corrupt_frame_heals_and_publishes_original_hashes() {
    let (store, store_root) = test_store("deterministic-heal");
    let project_id = project("proj-det-heal");
    let renderer =
        ResumableShotRenderer::with_fresh_ledger(store.clone(), project_id.clone(), None);
    let auth = auth(&project_id);
    let det = spec("shot-det", 0, 180, 1, "profile-v1", "scene-det");
    let out = renderer
        .render_shot(
            &det,
            &DeterministicRenderer,
            &auth,
            &CancellationToken::new(),
        )
        .await
        .expect("deterministic initial render");
    assert_eq!(out.rendered_count(), 180);
    let original_hashes: Vec<ContentHash> = out
        .published
        .frames
        .iter()
        .map(|f| f.artifact_ref.hash.clone())
        .collect();
    let frame150_ref = entry_for(renderer.ledger(), "shot-det", 150)
        .artifact_ref
        .clone();
    let original_150 = frame150_ref.hash.clone();

    corrupt_blob(&store_root, &frame150_ref);
    assert!(store.verify(&frame150_ref).await.is_err());

    let resumed = renderer
        .render_shot(
            &det,
            &DeterministicRenderer,
            &auth,
            &CancellationToken::new(),
        )
        .await
        .expect("deterministic resume heals frame 150");
    assert_eq!(resumed.rendered_frames, vec![150]);
    assert_eq!(resumed.reused_count(), 179);
    // Healed in place: same content hash, blob verifies again.
    let healed_ref = entry_for(renderer.ledger(), "shot-det", 150)
        .artifact_ref
        .clone();
    assert_eq!(healed_ref.hash, original_150);
    assert!(store.verify(&healed_ref).await.is_ok());
    assert_eq!(
        std::fs::read(blob_path(&store_root, &healed_ref)).unwrap(),
        minimal_png(det.width, det.height, "frame:shot-det:150")
    );
    // The full sequence publishes with the exact original content hashes.
    let resumed_hashes: Vec<ContentHash> = resumed
        .published
        .frames
        .iter()
        .map(|f| f.artifact_ref.hash.clone())
        .collect();
    assert_eq!(resumed_hashes, original_hashes);
    assert_eq!(resumed.published.len(), 180);
    let _ = std::fs::remove_dir_all(store_root.parent().unwrap());
}

/// An fps of 1,000,000 is rejected by `validate()` and by
/// `plan_frame_work()` before any frame-plan allocation happens.
#[tokio::test]
async fn extreme_fps_spec_rejected_before_planning() {
    assert!(matches!(
        ShotRenderSpec::new(
            "shot-fps".to_string(),
            FrameRange::new(0, 10).unwrap(),
            Revision::new(1),
            "profile-v1".to_string(),
            16,
            16,
            Fps::new(1_000_000).unwrap(),
            scene_hash("scene-fps"),
        ),
        Err(ResumableRenderError::InvalidSpec { .. })
    ));

    let (store, store_root) = test_store("fps-ceiling");
    let project_id = project("proj-fps");
    let renderer = ResumableShotRenderer::with_fresh_ledger(store, project_id.clone(), None);
    // Bypass `new` via the public fields so `plan_frame_work` itself is
    // the gate under test.
    let hostile = ShotRenderSpec {
        shot_id: "shot-fps".to_string(),
        frame_range: FrameRange::new(0, 10).unwrap(),
        shot_revision: Revision::new(1),
        renderer_profile_id: "profile-v1".to_string(),
        width: 16,
        height: 16,
        fps: Fps::new(1_000_000).unwrap(),
        scene_input_hash: scene_hash("scene-fps"),
    };
    assert!(matches!(
        hostile.validate(),
        Err(ResumableRenderError::InvalidSpec { .. })
    ));
    let err = renderer
        .plan_frame_work(&hostile, &auth(&project_id))
        .await
        .expect_err("plan must reject extreme fps");
    assert!(
        matches!(err, ResumableRenderError::InvalidSpec { .. }),
        "expected InvalidSpec, got {err:?}"
    );
    let _ = std::fs::remove_dir_all(store_root.parent().unwrap());
}
