# Ports and integration contracts

**Status: proposal under SLA-29.** This document defines the port traits in
`crates/slate-ports`. Each signature is compiling-ready Rust: a real adapter in
`slate-storage`, `slate-agents`, or `slate-media` can implement it as written,
and a fake in a test can implement it without any external binary or credential.
Module ownership and dependency rules are in
[rust-modules.md](./rust-modules.md). Product rules are in
[foundations.md](../foundations.md).

## 1. Conventions for every port

1. **Async traits, generic dispatch.** Ports use native `async fn` in traits.
   They are not object-safe, by design. `slate-workflow` is generic over concrete
   adapter types. `slate-app` wires one concrete adapter per port. No `dyn`
   dispatch, so typed role input/output stays typed end to end.
2. **Ports depend only on `slate-domain` internally.** Every type below is either
   defined in this document or is a `slate-domain` type pinned in section 2.
   Framework types (ADK-Rust, Rig, Laravel Rust, SQLite drivers) never appear in
   a port signature.
3. **Wait-before-dispatch rule.** Before any paid or external dispatch, the
   workflow records attempt intent, a stable `RequestKey`, and a spend
   reservation durably through `RunStore`. Only then does it call an adapter.
   After a crash it reconciles by `RequestKey` or provider job ID. It resubmits
   only when idempotency is verified.
4. **Cancellation is future drop.** Adapters must stop issuing new external calls
   when their future is dropped. No new call and no output may appear after
   cancellation. The workflow records the stop as a typed outcome.
5. **Errors are typed and carry the workflow action.** Each error enum states
   whether the failure is retryable, repairable, terminal, or unknown. Section 10
   maps every variant to the automatic action from foundations section 2.
6. **Money and time are integers.** Costs are minor units (`amount_micros: u64`
   plus a currency code) inside a spend reservation. Time is frames
   (`FrameRange`, `Fps`), never wall-clock floats.

## 2. Domain types the ports rely on

These types live in `slate-domain`. They are listed here so every port signature
below is self-contained. Constructors validate invariants in the domain crate
(non-empty IDs, `end >= start`, hash shape). Invalid construction fails in the
domain, before any port is called.

```rust
// slate-domain — pinned shapes used by slate-ports.
use std::collections::HashSet;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ProjectId(pub String);
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ShortId(pub String);
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct RunId(pub String);
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Revision(pub u64);
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct StageId(pub String);
/// Identifies one unit of work: run + stage + subject + input revision.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SubjectKey(pub String);
/// Deterministic idempotency key, derived before dispatch and recorded durably.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct RequestKey(pub String);
/// SHA-256 of content, lowercase hex. The only identity a blob has.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ContentHash(pub String);
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SpeakerId(pub String);
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct VoiceRevision(pub Revision);

/// Half-open frame interval [start, end). Last displayed frame is end - 1.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameRange { pub start: u32, pub end: u32 }
impl FrameRange {
    pub fn len(self) -> u32 { self.end - self.start }
    pub fn is_empty(self) -> bool { self.start == self.end }
    pub fn contains(self, frame: u32) -> bool { frame >= self.start && frame < self.end }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fps(pub u32); // invariant: > 0, enforced by constructor

/// Immutable reference to stored bytes. Hash decides identity.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ArtifactRef {
    pub hash: ContentHash,
    pub size_bytes: u64,
    pub media_type: String,
    pub producing_stage: StageId,
}
/// Exact pinned skill identity. There is no mutable "latest" reference.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PinnedSkillRef {
    pub skill_id: String,
    pub version: String,
    pub content_hash: ContentHash,
}
/// Spend reservation states owned by the domain spend rules.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReservationState {
    Reserved,
    Settled { actual_micros: u64 },
    Released,
    /// A paid request may have happened. Retain the reservation. Stop resumably.
    UnknownOutcomeRetained,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CostEstimate { pub amount_micros: u64, pub currency: String }
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpendReservation {
    pub reservation_id: String,
    pub request_key: RequestKey,
    pub run_id: RunId,
    pub stage: StageId,
    pub subject: SubjectKey,
    pub max_cost: CostEstimate,
    pub state: ReservationState,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StageStatus { Pending, Running, Succeeded, Failed, UnknownOutcome }
pub fn assert_full_coverage(ranges: &[FrameRange]) -> Result<(), String> {
    // Domain rule (foundations §1): sorted ranges must tile [0, total) with
    // no gaps, no overlaps, no duplicate beat IDs, duration within limit.
    let mut covered: HashSet<u32> = HashSet::new();
    for r in ranges {
        if r.end < r.start { return Err("range end before start".into()); }
        for f in r.start..r.end {
            if !covered.insert(f) { return Err("overlapping frame ranges".into()); }
        }
    }
    Ok(())
}
```

The helper above is a shape sketch for the coverage rule. The real check lives
in `slate-domain` and also rejects gaps, empty cuts, unknown speakers, and
durations over 300 seconds (7,200 frames at 24 fps passes, 7,201 fails).

## 3. `RunStore`: durable runs, checkpoints, attempts, spend

Implemented by `slate-storage` on SQLite. Owns run records, directory revisions
for future runs, durable stage checkpoints, per-attempt records, and spend
reservation persistence. Every checkpoint write is compare-and-swap on an
expected revision. A stale writer receives `Conflict` and must reload. It never
overwrites newer state.

```rust
// slate-ports::run_store — depends only on slate-domain types.
use slate_domain::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewRun {
    pub run_id: RunId,
    pub project_id: ProjectId,
    pub short_id: ShortId,
    pub short_revision: Revision,
    pub pinned_directory_revision: Revision,
    pub pinned_skill_refs: Vec<PinnedSkillRef>,
    pub policy_ref: String,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunRecord {
    pub run_id: RunId,
    pub project_id: ProjectId,
    pub short_id: ShortId,
    pub short_revision: Revision,
    pub pinned_directory_revision: Revision,
    pub revision: Revision, // CAS version, bumped by every commit
    pub status: StageStatus,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Checkpoint {
    pub run_id: RunId,
    pub stage: StageId,
    pub subject: SubjectKey,
    pub input_revision: Revision,
    pub output_refs: Vec<ArtifactRef>,
    pub status: StageStatus,
    pub request_keys: Vec<RequestKey>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckpointCommit {
    pub run_id: RunId,
    pub expected_revision: Revision, // optimistic concurrency token
    pub checkpoint: Checkpoint,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommittedCheckpoint {
    pub run_id: RunId,
    pub stage: StageId,
    pub subject: SubjectKey,
    pub new_revision: Revision,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AttemptState { IntentRecorded, Dispatched, Succeeded, Failed, UnknownOutcome }
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttemptRecord {
    pub attempt_id: String,
    pub request_key: RequestKey,
    pub run_id: RunId,
    pub stage: StageId,
    pub subject: SubjectKey,
    pub input_revision: Revision,
    pub provider_job_id: Option<String>,
    pub state: AttemptState,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AttemptOutcome {
    Succeeded { provider_job_id: Option<String> },
    Failed { provider_job_id: Option<String>, reason: String },
    UnknownOutcome { provider_job_id: Option<String>, reason: String },
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SpendSettlement {
    Settled { actual_micros: u64 },
    Released,
    RetainUnknownOutcome,
}
#[derive(Debug)]
pub enum RunStoreError {
    NotFound { run_id: RunId },
    /// Expected revision did not match. Reload and retry the transition.
    Conflict { expected: Revision, actual: Revision },
    /// Same RequestKey already reserved with different terms.
    ReservationConflict { request_key: RequestKey },
    DomainRejected { rule: String },
    StorageFailed { reason: String },
}
```

```rust
pub trait RunStore: Send + Sync {
    async fn create_run(&self, run: NewRun) -> Result<RunRecord, RunStoreError>;
    async fn load_run(&self, run_id: &RunId) -> Result<RunRecord, RunStoreError>;
    /// Atomically verify expected_revision, persist the checkpoint, and bump
    /// the run revision. Returns Conflict on a stale expectation.
    async fn commit_checkpoint(
        &self, commit: CheckpointCommit,
    ) -> Result<CommittedCheckpoint, RunStoreError>;
    async fn load_checkpoint(
        &self, run_id: &RunId, stage: &StageId, subject: &SubjectKey,
    ) -> Result<Option<Checkpoint>, RunStoreError>;
    /// Record dispatch intent BEFORE any external or paid call.
    async fn record_attempt(&self, attempt: AttemptRecord)
        -> Result<AttemptRecord, RunStoreError>;
    async fn update_attempt(
        &self, attempt_id: &str, outcome: AttemptOutcome,
    ) -> Result<AttemptRecord, RunStoreError>;
    /// Reconciliation source after a crash: all attempts for one request key.
    async fn list_attempts(
        &self, run_id: &RunId, request_key: &RequestKey,
    ) -> Result<Vec<AttemptRecord>, RunStoreError>;
    /// Idempotent by RequestKey: reserving twice returns the first reservation.
    async fn reserve_spend(
        &self, reservation: SpendReservation,
    ) -> Result<SpendReservation, RunStoreError>;
    async fn settle_spend(
        &self, reservation_id: &str, settlement: SpendSettlement,
    ) -> Result<SpendReservation, RunStoreError>;
    async fn load_reservation(
        &self, request_key: &RequestKey,
    ) -> Result<Option<SpendReservation>, RunStoreError>;
}
```

Contract notes. A valid completion verifies immutable output first, then commits
provenance and stage success together in one `commit_checkpoint` transaction.
Join reads every expected subject checkpoint. If any expected revision is
missing, the join must not publish. Attempts are append-only history. A retry
adds a new attempt row. It never edits the old row into a success.

## 4. `ArtifactStore`: content-addressed immutable blobs

Implemented by `slate-storage` on the local filesystem. `put` writes to a temp
file, hashes the bytes, verifies the hash, fsyncs, and renames to the
content-addressed path. Writing identical bytes twice returns the same
reference and succeeds. There is no overwrite and no delete in this trait. That
absence is the immutability guarantee. Reads require an authorization context
whose project owns the stored provenance. A caller cannot read a blob from
another project by guessing its hash, and cannot enumerate blobs by listing a
directory through this port.

```rust
// slate-ports::artifact_store
use slate_domain::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArtifactProvenance {
    pub project_id: ProjectId,
    pub run_id: Option<RunId>,
    pub producing_stage: StageId,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PutArtifact {
    pub content: Vec<u8>,
    pub media_type: String,
    pub provenance: ArtifactProvenance,
}
/// Who may read. Checked against stored provenance on every read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReadAuthorization {
    pub project_id: ProjectId,
    pub run_id: Option<RunId>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiedArtifact {
    pub artifact_ref: ArtifactRef,
    pub size_bytes: u64,
}
#[derive(Debug)]
pub enum ArtifactStoreError {
    NotFound { hash: ContentHash },
    Unauthorized { hash: ContentHash },
    /// Stored bytes no longer match the hash in the reference.
    HashMismatch { expected: ContentHash, actual: ContentHash },
    SizeMismatch { expected: u64, actual: u64 },
    StorageFailed { reason: String },
}
pub trait ArtifactStore: Send + Sync {
    /// Hash, verify, fsync, publish immutably. Idempotent for identical bytes.
    async fn put(&self, put: PutArtifact) -> Result<ArtifactRef, ArtifactStoreError>;
    /// Re-read and re-hash. Workflow calls this before trusting an output.
    async fn verify(&self, artifact: &ArtifactRef)
        -> Result<VerifiedArtifact, ArtifactStoreError>;
    /// Authorized reference read only. Never a directory scan.
    async fn read(
        &self, artifact: &ArtifactRef, auth: &ReadAuthorization,
    ) -> Result<Vec<u8>, ArtifactStoreError>;
    async fn provenance(
        &self, artifact: &ArtifactRef, auth: &ReadAuthorization,
    ) -> Result<ArtifactProvenance, ArtifactStoreError>;
}
```

## 5. `RoleRunner`: typed model roles behind the port

Implemented by `slate-agents`. ADK-Rust is tried first and Rig is the comparison
(foundations section 3). Both plug in behind this one trait. The framework is a
dependency of `slate-agents` only. Framework request, trace, and tool types never
cross this port.

The trait is generic over typed input `I` and typed output `O`. Each production
role is one typed instantiation. For example, the outline role is
`RoleRunner<OutlineInput, OutlineOutput>`. The same trait shape covers writers,
art department, preview critics, and the director. Validation happens twice.
The adapter validates output against the pinned skill contract before returning
`Validated`. The workflow then applies domain publication rules. A schema-valid
but domain-invalid output is still never published.

`UnknownOutcome` is a successful return value, not an error. It means: a paid
request may have been accepted, and the outcome is unknowable right now. The
workflow must retain the spend reservation, mark cost unknown, and stop
resumably. It must not resubmit until reconciliation proves idempotency.

```rust
// slate-ports::role_runner
use slate_domain::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RoleKind { PitchWriter, Critic, Director, ChunkWriter, ArtDepartment, PreviewCritic }
/// Default-deny tool list. Empty means no tools. A skill cannot extend this.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolAllowlist { pub tools: Vec<String> }
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelProfile {
    pub profile_id: String,
    pub provider: String,
    pub model: String,
    pub fallback_profile_ids: Vec<String>,
    pub max_cost: CostEstimate,
}
/// Everything the role may see. Anything not listed here must be absent from
/// the provider request and from the trace (containment test, foundations §3).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScopedContext {
    pub project_id: ProjectId,
    pub short_id: ShortId,
    pub allowed_refs: Vec<ArtifactRef>,
    pub allowed_directory_refs: Vec<PinnedSkillRef>,
    pub premise: String,
    pub audience: String,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoleRequest<I> {
    pub request_key: RequestKey, // idempotency key, reserved before dispatch
    pub run_id: RunId,
    pub stage: StageId,
    pub subject: SubjectKey,
    pub input_revision: Revision,
    pub role: RoleKind,
    pub skill: PinnedSkillRef, // exact pinned version, never "latest"
    pub context: ScopedContext,
    pub allowed_tools: ToolAllowlist,
    pub model_profile: ModelProfile,
    pub input: I,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoleUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cost: CostEstimate,
    pub provider_job_id: Option<String>,
    pub model_used: String,
}
#[derive(Debug)]
pub enum RoleOutcome<O> {
    Validated { output: O, usage: RoleUsage, transcript_ref: ArtifactRef },
    /// Paid request accepted, result unknowable. Do not resubmit blindly.
    UnknownOutcome { request_key: RequestKey, reason: String,
                     provider_job_id: Option<String> },
}
#[derive(Debug)]
pub enum RoleRunnerError {
    /// Tool or context denied by policy. Zero handlers were invoked.
    Denied { tool: Option<String>, reason: String },
    /// Output failed schema or contract checks. Repairable within the cap.
    SchemaRejected { violations: Vec<String>, repairable: bool },
    /// No output was produced before dispatch. Safe to retry by request key.
    ProviderUnavailable { retryable: bool, reason: String },
    RateLimited { retry_after_hint: Option<String> },
    BudgetExceeded { reserved: CostEstimate },
    Cancelled,
    /// Reconciliation by request key is required before any resubmission.
    ReconciliationRequired { request_key: RequestKey },
}
pub trait RoleRunner<I, O>: Send + Sync
where I: Send, O: Send + std::fmt::Debug {
    async fn run_role(
        &self, request: RoleRequest<I>,
    ) -> Result<RoleOutcome<O>, RoleRunnerError>;
}
```

Contract notes. A request to publish directly must invoke zero handlers. The
adapter enforces the allowlist before dispatch, and the domain permission check
in `slate-domain` independently rejects any tool outside the run policy. A rate
limit before output records one authorized fallback profile at most, per run
policy. Recorded transcripts are stored through `ArtifactStore` and referenced
by `transcript_ref`, so a run can be replayed offline from the transcript alone.

## 6. `Renderer`: declarative scene in, frames out

Implemented by `slate-media` with Blender headless as a bounded child process.
The input is validated declarative scene data from `slate-domain`: positions,
objects, materials, lighting anchors, prop states, camera. There is no script
field, no command field, and no path field that model output can fill. The
adapter builds a fixed argument list in Rust and materializes the scene through
its own checked code. **Model-authored executable scripts are forbidden by
construction** because the request type has nowhere to put one. A workflow test
asserts this by attempting to construct a request from raw model text: there is
no constructor for it.

```rust
// slate-ports::renderer
use slate_domain::*;

/// Declarative scene data only. Data enums and numbers, never code.
#[derive(Clone, Debug, PartialEq)]
pub struct ValidatedScene {
    pub scene_id: String,
    pub objects: Vec<SceneObject>,
    pub lighting_anchor: String,
    pub prop_states: Vec<(String, String)>, // prop id -> state id
}
#[derive(Clone, Debug, PartialEq)]
pub struct SceneObject {
    pub object_id: String,
    pub asset_ref: Option<ArtifactRef>,
    pub position: [f32; 3],
    pub rotation_euler: [f32; 3],
    pub scale: [f32; 3],
}
#[derive(Clone, Debug, PartialEq)]
pub struct CameraSpec {
    pub position: [f32; 3],
    pub look_at: [f32; 3],
    pub lens_mm: f32,
    pub aspect: String, // "9:16" for Phase 1 shorts
}
#[derive(Clone, Debug, PartialEq)]
pub struct RenderRequest {
    pub request_key: RequestKey,
    pub run_id: RunId,
    pub scene: ValidatedScene,
    pub assets: Vec<ArtifactRef>,
    pub camera: CameraSpec,
    pub frame_range: FrameRange, // [start, end), end exclusive
    pub fps: Fps,
    pub width: u32,
    pub height: u32,
    pub timeout_secs: u64,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrameRecord {
    pub frame_index: u32,
    pub artifact_ref: ArtifactRef,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrameManifest {
    pub request_key: RequestKey,
    pub frame_range: FrameRange,
    pub frames: Vec<FrameRecord>, // one record per frame in [start, end)
    pub renderer_version: String,
}
/// Failure is a value the workflow can act on, not a log line.
#[derive(Debug)]
pub struct RenderDiagnostic {
    pub request_key: RequestKey,
    pub frame_range: FrameRange,
    pub kind: RenderDiagnosticKind,
    pub message: String,
    pub retryable: bool,
    pub stderr_tail: String, // capped by the adapter, never unbounded
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RenderDiagnosticKind { MissingAsset, InvalidScene, ProcessFailed, TimedOut, OutputCorrupt }
pub trait Renderer: Send + Sync {
    async fn render(
        &self, request: RenderRequest,
    ) -> Result<FrameManifest, RenderDiagnostic>;
}
```

Contract notes. The manifest must contain exactly one record per frame in
`[start, end)`. The workflow checks coverage with the domain rule before
trusting it. A missing or corrupt frame yields `OutputCorrupt` or a manifest
the domain check rejects. Recovery then rebuilds only the missing or corrupt
frames, never the whole range.

## 7. `SoundEngine`: measured speech and mixing

Implemented by `slate-media`. Speech is synthesized or served from cache by an
exact key (speaker, voice revision, line, delivery). The adapter measures the
clip duration in frames. The workflow locks the edit only after measured
durations exist. It never truncates an overlong line. It shortens or retimes
the line within policy instead. Mixing places clips and cues on a frame
timeline and returns one full-length mix at the planned duration.

```rust
// slate-ports::sound
use slate_domain::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpeechRequest {
    pub request_key: RequestKey,
    pub speaker: SpeakerId,
    pub voice_revision: VoiceRevision,
    pub line_id: String,
    pub line_text: String,
    pub delivery: String,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpeechClip {
    pub request_key: RequestKey,
    pub artifact_ref: ArtifactRef,
    pub measured_duration_frames: u32, // measured, never estimated from text
    pub sample_rate_hz: u32,
    pub from_cache: bool,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CuePlacement {
    pub clip: ArtifactRef,
    pub start_frame: u32,
    pub gain_milli: u32, // 1000 = unity gain
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MixRequest {
    pub request_key: RequestKey,
    pub cues: Vec<CuePlacement>,
    pub timeline: FrameRange, // full planned length, e.g. [0, 360)
    pub fps: Fps,
    pub has_speech: bool, // false only for an intentionally silent character
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioMix {
    pub request_key: RequestKey,
    pub artifact_ref: ArtifactRef,
    pub duration_frames: u32,
    pub has_audio_track: bool, // a missing audio track is never success
}
#[derive(Debug)]
pub enum SoundError {
    VoiceNotFound { speaker: SpeakerId, voice_revision: VoiceRevision },
    SynthesisFailed { reason: String, retryable: bool },
    MixFailed { reason: String },
    SilentMixRejected, // domain: speech exists but the mix has no audio track
    Cancelled,
}
pub trait SoundEngine: Send + Sync {
    /// Synthesize, or return the cached clip for the same exact key.
    async fn synthesize_speech(
        &self, request: SpeechRequest,
    ) -> Result<SpeechClip, SoundError>;
    async fn mix(&self, request: MixRequest) -> Result<AudioMix, SoundError>;
}
```

Contract notes. A silent character is fine. A missing audio track is not. The
offline baseline uses recorded voice and effects: the fake engine in section 11
returns recorded clips with genuinely measured fixture durations. A cue at a
contact frame (for example the click at the bead landing) is placed by frame
number, so sync is checkable frame by frame.

## 8. `VideoEncoder`: timeline frames in, verified MP4 out

Implemented by `slate-media` with FFmpeg. Inputs are timeline-ordered frame
references covering the full planned range, one audio mix, and optional
captions. The adapter encodes, then decodes the result and measures it. The
returned decoded metadata is part of the contract, not an optional extra. The
workflow compares decoded metadata against the planned timeline with domain
rules before publishing. Planned length alone never proves anything.

```rust
// slate-ports::encoder
use slate_domain::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimelineFrames {
    pub frame_range: FrameRange,
    pub fps: Fps,
    /// Exactly frame_range.len() references, in display order.
    pub frames: Vec<ArtifactRef>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutputProfile {
    pub width: u32,      // 9:16 vertical for Phase 1
    pub height: u32,
    pub fps: Fps,
    pub video_codec: String,
    pub audio_codec: String,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EncodeRequest {
    pub request_key: RequestKey,
    pub run_id: RunId,
    pub frames: TimelineFrames,
    pub audio_mix: ArtifactRef,
    pub captions: Option<ArtifactRef>,
    pub profile: OutputProfile,
    pub timeout_secs: u64,
}
/// Measured from the decoded file, not copied from the request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecodedMetadata {
    pub duration_frames: u32,
    pub frame_count: u32,
    pub width: u32,
    pub height: u32,
    pub fps: Fps,
    pub has_audio_track: bool,
    pub audio_stream_count: u32,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EncodedFilm {
    pub request_key: RequestKey,
    pub artifact_ref: ArtifactRef,
    pub decoded: DecodedMetadata,
}
#[derive(Debug)]
pub enum EncoderError {
    /// Gap, overlap, or wrong frame count in the timeline input.
    InvalidTimeline { reason: String },
    EncodeFailed { reason: String, retryable: bool },
    /// Decoded file disagrees with the plan. The film must not publish.
    VerificationFailed { expected_frames: u32, decoded: DecodedMetadata },
    MissingAudioTrack,
    Cancelled,
}
pub trait VideoEncoder: Send + Sync {
    async fn encode(
        &self, request: EncodeRequest,
    ) -> Result<EncodedFilm, EncoderError>;
}
```

Contract notes. At 24 fps a 360-frame plan must decode as 360 frames with an
audio track. A 7,201-frame plan must be rejected by the domain duration rule
before encoding, and a file that decodes short must fail verification even if
the encoder exits successfully.

## 9. `SkillRegistry`: immutable pinned skill packages

Implemented in `slate-agents` (loader) over local pinned package files. A skill
package is data, not executable code. Resolution takes an exact
`PinnedSkillRef` and returns exactly that package. There is no "latest" lookup.
If the pinned revision is absent, resolution fails. It never falls back to
unvalidated instructions or to a different version.

```rust
// slate-ports::skill_registry
use slate_domain::*;

/// Contract 1 package shape (foundations §4). Schema text is data here.
/// Typed parsing and capability checks happen in the slate-agents loader.
#[derive(Clone, Debug, PartialEq)]
pub struct SkillPackage {
    pub pinned_ref: PinnedSkillRef,
    pub contract: u32, // contract version, 1 for the v0.1 baseline
    pub requires_capabilities: Vec<String>,
    pub instructions: String,
    pub input_schema: String,  // declared input shape, as data
    pub output_schema: String, // declared output shape, as data
    pub examples: Vec<String>,
    pub evaluations: Vec<String>,
}
#[derive(Debug)]
pub enum SkillRegistryError {
    NotFound { pinned_ref: PinnedSkillRef },
    HashMismatch { expected: ContentHash, actual: ContentHash },
    /// Package requests a capability the run policy does not allow, for
    /// example the unsupported `publish` capability.
    CapabilityDenied { capability: String },
    /// Contract version or schema is incompatible with this runtime.
    IncompatibleContract { found: u32, supported: Vec<u32> },
    InvalidPackage { reason: String },
}
pub trait SkillRegistry: Send + Sync {
    /// Resolve one exact pinned revision. Never resolves "latest".
    async fn resolve(
        &self, pinned: &PinnedSkillRef,
    ) -> Result<SkillPackage, SkillRegistryError>;
    /// Discovery only: list pinned revisions that exist. Resolution still
    /// requires an exact PinnedSkillRef, usually from the run record.
    async fn list_versions(
        &self, skill_id: &str,
    ) -> Result<Vec<PinnedSkillRef>, SkillRegistryError>;
}
```

Contract notes. The runtime checks the contract version and every required
capability against the run policy before a role runs. A skill cannot give
itself tools. Tool access comes only from the run policy allowlist in section
5. A promoted skill revision is a new pinned ref for later runs of that project
only. The prior version stays resolvable for rollback and for replay of old
runs.

## 10. Error and idempotency rules

Every port error maps to one automatic workflow action. No error is handled by
waiting for an interactive prompt. No invalid result is ever published.

| Situation | Port signal | Automatic action |
| -- | -- | -- |
| Valid completion | `Ok` from adapter, then `ArtifactStore::verify` passes | Commit provenance and stage success together. Join only when all expected revisions exist. |
| Stale checkpoint writer | `RunStoreError::Conflict` | Reload the run. Retry the transition against the new revision, or stop if inputs moved. |
| Missing asset, provider unavailable before dispatch | `RenderDiagnosticKind::MissingAsset`, `RoleRunnerError::ProviderUnavailable` | Use only an allowed substitute. Otherwise stop resumably with an actionable reason. |
| Schema failure, failed preview | `RoleRunnerError::SchemaRejected { repairable: true }` | Repair the smallest invalid part within the configured cap. A repeated failure publishes nothing. |
| Crash after a paid request | `RoleOutcome::UnknownOutcome`, or an `IntentRecorded` attempt with no outcome | Reconcile by `RequestKey` or provider job ID. Replay only with verified idempotency. If unknowable, retain the reservation, mark cost unknown, stop resumably. |
| Budget exhausted, tool denied, retries exhausted | `BudgetExceeded`, `Denied`, repeated `SchemaRejected` | Deny the action. Preserve the checkpoint. Return a reason and the next safe operation. |
| Corrupt or missing output frame | `HashMismatch`, `OutputCorrupt`, domain coverage rejection | Rebuild only the missing or corrupt work. Never rerun unaffected dialogue or frames. |
| Decoded film disagrees with plan | `EncoderError::VerificationFailed`, `MissingAudioTrack` | Do not publish. Keep the checkpoint before encode. Report expected vs decoded values. |

Idempotency rules that bind all ports:

1. `RequestKey` is derived deterministically from run, stage, subject, and
   input revision before dispatch. The same work always derives the same key.
2. `reserve_spend` is idempotent by `RequestKey`. A second reserve with the
   same key returns the existing reservation.
3. `ArtifactStore::put` is idempotent by content hash.
4. A role, render, sound, or encode call with an already-succeeded
   `RequestKey` must not dispatch again. The workflow first loads attempts for
   the key and reconciles.
5. Changed inputs produce a new input revision, hence a new `RequestKey`.
   A retry uses the same inputs and the same key. This is how a retry stays a
   retry instead of becoming a second, different job.

## 11. Offline & Fake-Provider Testing Strategy

The domain and workflow crates must prove recovery with zero external binaries
and zero paid credentials. Foundations section 2 requires exactly this split:
inject recorded role responses, an in-memory store, and fake media adapters for
the fast tests. A separate integration test exercises real binaries.

### 11.1 What runs where

| Suite | Command | Needs network | Needs binaries | Needs credentials |
| -- | -- | -- | -- | -- |
| Domain unit tests | `cargo test -p slate-domain` | No | No | No |
| Workflow unit and recovery tests | `cargo test -p slate-workflow` | No | No | No |
| Storage contract tests (SQLite) | `cargo test -p slate-storage` | No | No | No |
| Real media integration tests | `cargo test -p slate-media --features real-media -- --ignored` | No | Yes: Blender, FFmpeg | No |
| Live provider checks | opt-in, separate from CI defaults | Yes | No | Yes |

The first three rows are the offline gate. They must pass in CI with provider
API keys unset and Blender/FFmpeg absent from `PATH`. The fake adapters assert
this themselves: they record every call they receive, and a test fails if a
real adapter type is constructed anywhere in the workflow test binary.

### 11.2 Domain tests (`slate-domain` only)

Pure functions, in-memory values, no fixtures on disk. Minimum cases:

- Frame ranges: `[0,120)` and `[120,240)` tile without gap or overlap. Last
  frame of `[0,360)` at 24 fps is 359.
- Duration limit: `[0,7200)` at 24 fps passes. `[0,7201)` fails.
- Continuity rejection: duplicate beat ID, gap, overlap, empty cut, time
  assigned to Chunk 0, unknown speaker. Each returns the domain rejection.
- Permissions: empty allowlist denies every tool. A `publish` request against a
  read-only allowlist is denied by the domain check alone.
- Spend: reserve then settle with actual cost. Reserve then retain unknown
  outcome. Overspend beyond the reservation is rejected.
- Publication: an outline missing ordered beats with source IDs cannot pass
  the publish gate, even if it is schema-valid JSON.

### 11.3 Fake adapters (test code only)

Fakes live in `#[cfg(test)]` modules and `tests/` support files. They never
ship in the production binary. Each fake implements the real port trait, so a
signature change breaks the fake loudly instead of silently.

| Fake | Implements | Behaviour |
| -- | -- | -- |
| `InMemoryRunStore` | `RunStore` | HashMaps behind a mutex. Same CAS semantics: stale `expected_revision` returns `Conflict`. Same idempotent `reserve_spend` by `RequestKey`. |
| `InMemoryArtifactStore` | `ArtifactStore` | HashMap from hash to bytes plus provenance. `put` hashes with a test-only hashing helper (dev-dependency, never in `slate-domain`). `read` enforces `ReadAuthorization`. No filesystem. |
| `RecordedRoleRunner<I, O>` | `RoleRunner<I, O>` | Map from `RequestKey` to a scripted outcome: `Validated` output plus usage, a repairable `SchemaRejected`, a rate limit, or `UnknownOutcome`. Captures every `RoleRequest` for containment assertions. |
| `FakeRenderer` | `Renderer` | Deterministic bytes per frame index. Scriptable per range: success, `MissingAsset`, `TimedOut`, or a manifest with one corrupt frame. Spawns no process. |
| `FakeSoundEngine` | `SoundEngine` | Recorded fixture clips. Measured duration comes from the fixture, keyed by speaker, voice revision, and line. Mix returns the planned duration or a scripted silent mix. |
| `FakeVideoEncoder` | `VideoEncoder` | Records frame order and audio reference. Decoded metadata is derived from the request, or scripted to mismatch (short decode, missing audio) for verification-failure tests. Spawns no process. |
| `FakeSkillRegistry` | `SkillRegistry` | Map from `PinnedSkillRef` to a package. Unknown refs return `NotFound`. A scripted `publish` capability returns `CapabilityDenied`. |

Recorded role transcripts are JSON fixtures keyed by `RequestKey`. Each fixture
stores the role input digest, the output, the usage, and the transcript hash.
The same fixtures feed the ADK-Rust vs Rig trial (foundations section 3), so
both frameworks replay identical transcripts and neither needs a live provider
to be compared.

### 11.4 Workflow recovery tests (`slate-workflow` with fakes only)

Each test wires `slate-workflow` generically over the fakes above. The
production adapters are never constructed.

1. **Two-shot split and join, interrupted shot B.** Shot A completes. The fake
   provider accepts shot B, then the test simulates a crash: the workflow is
   dropped after `record_attempt` and `reserve_spend`, before any outcome is
   recorded. Restart loads the checkpoint. Assertions: A is not resubmitted
   (its fake call count stays 1). B is reconciled by `RequestKey` instead of
   blindly resubmitted. If B cannot be reconciled, the join publishes nothing.
2. **Unknown paid outcome.** The recorded runner returns `UnknownOutcome` for
   shot B. Assertions: the spend reservation is retained with state
   `UnknownOutcomeRetained`. Cost is recorded as unknown, not zero. The run
   stops resumably. A second submission never happens (call count stays 1).
3. **Verified completion commits atomically.** A stage output is verified,
   then committed. Assertions: checkpoint and provenance appear together. A
   `HashMismatch` output produces no checkpoint and no publish.
4. **Join requires all subjects.** Only shot A exists. The join refuses to
   publish and reports the missing expected revision.
5. **Stale writer conflict.** Two workflow handles commit against the same
   expected revision. The second receives `Conflict`, reloads, and does not
   overwrite the first checkpoint.
6. **Schema repair cap.** The recorded runner fails schema once, then returns a
   valid correction after the smallest repair. The run succeeds and publishes
   only the corrected output. Variant: repeated failure. The run stops,
   publishes nothing, and preserves the checkpoint.
7. **Containment.** The outline role receives a permitted chute reference and a
   forbidden marker from another project is present in the test setup but
   absent from `ScopedContext`. Assertions: the marker string appears in
   neither the captured request nor the recorded transcript. A direct publish
   attempt invokes zero tool handlers.
8. **Cancellation.** The fake tool waits. The test cancels. Assertions: no new
   call and no output appears after cancellation. Stop latency is recorded.
9. **Measured speech locks the edit.** An overlong line is shortened or
   retimed within policy. Assertions: measured durations, not text estimates,
   decide the timeline. No line is truncated. A silent character passes. A
   silent mix with speech present is rejected.
10. **Corrupt frame rebuild.** One frame in range `[0,360)` verifies as corrupt.
    Recovery re-renders only missing or corrupt frames. Unaffected frames and
    dialogue keep their existing artifact references.
11. **Endpoint verification.** The fake encoder returns decoded metadata for a
    360-frame plan. Assertions: 360 frames and an audio track pass. A 7,201
    frame plan is rejected before encode. A scripted short decode fails
    verification and publishes nothing.

### 11.5 Contract tests shared by fake and real stores

The same `RunStore` and `ArtifactStore` test cases run against
`InMemoryRunStore` in workflow tests and against the SQLite and filesystem
implementations in `slate-storage` tests. One trait, two implementations, one
behaviour specification. Cases cover: CAS conflict, idempotent reserve,
idempotent put, hash verification, cross-project read denial, and checkpoint
visibility after a simulated restart (drop and reopen the SQLite file).

### 11.6 Real-binary integration tests (separate, opt-in)

Real Blender and FFmpeg adapters are exercised only in `slate-media` tests
behind the `real-media` feature and `#[ignore]`. They use the fixed reference
manifest (*The Last Drop*, 360 frames), interrupt at frame 217, corrupt one
earlier frame, and rebuild only missing or corrupt work (SLA-86). These tests
never run in the offline gate. A machine without Blender or FFmpeg still runs
100% of the domain, workflow, and storage suites.

## 12. Related work

- Module boundaries and deployment: [rust-modules.md](./rust-modules.md).
- Product baseline: [foundations.md](../foundations.md) sections 1-2.
- Framework trial and durable split/join proof: SLA-35.
- Offline recovery proof: SLA-41, SLA-71. One real film: SLA-86.



