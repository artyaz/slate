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
   workflow first acquires the atomic per-`RequestKey` dispatch claim
   (`RunStore::try_claim_dispatch`, section 3), then records attempt intent
   durably (`RunStore::record_attempt`), then reserves spend keyed by that
   attempt (`RunStore::reserve_spend(&lease, ..)`, lease-fenced: the store
   derives the reservation's `attempt_id`, `request_key`, `run_id`, `stage`,
   and `subject` from the verified active `Preparing` lease and rejects a
   stale lease with `ClaimConflict`), then — BEFORE `mark_dispatched`,
   while the claim is still `Preparing` — the workflow/dispatch guard
   MUST assert the adapter binding with `validate_request_bound_to_lease`
   (section 3), and only after it passes atomically marks the claim
   dispatched (`RunStore::mark_dispatched`, which verifies the active
   `Reserved` reservation matches `(lease.attempt_id, lease.ownership)`)
   immediately before calling an adapter. In order:
   `try_claim_dispatch` (`Preparing`, presenting the structured
   `RequestOwnership { run_id, stage, subject, input_revision }`) ->
   `record_attempt(&lease, ..)` ->
   `reserve_spend(&lease, NewSpendReservation { reservation_id, currency, amount_minor })`
   -> `validate_request_bound_to_lease` (BEFORE `mark_dispatched`) ->
   `mark_dispatched` ->
   external adapter call (with the run-scoped `CancellationToken` on
   the request) -> the holder records the outcome with
   `update_attempt(&lease, outcome)`. Before `mark_dispatched` and
   before invoking ANY adapter
   (`RoleRunner`, `Renderer`, `SoundEngine`, `VideoEncoder`), the
   workflow/dispatch guard MUST assert that the adapter request's
   `(run_id, request_key)` — and, where the request carries them,
   `stage`, `subject`, and `input_revision` — equal `lease.request_key`
   and `lease.ownership` (see `validate_request_bound_to_lease`, section 3);
   requests that do not carry a field take that identity from
   `lease.ownership` at construction, never from independent caller input.
   A mismatch fails closed while still in `Preparing` and BEFORE
   `mark_dispatched`: zero adapter calls, the claim never transitions
   to `Dispatched`, and the holder releases the undispatched claim and
   its spend with `release_undispatched_claim`. Run lifecycle changes persist only through
   `RunStore::transition_run_lifecycle` (section 3), optimistic CAS on the
   run revision.
   Only the claim holder (`Acquired`, presenting its
   `(attempt_id, lease_token)`) may record an attempt, call an adapter,
   or record an outcome; a stale lease fails each with `ClaimConflict`
   and mutates nothing. Each `RequestKey` is bound immutably to the
   first claimant's `RequestOwnership`: a later claim presenting a
   different `(run_id, stage, subject, input_revision)` fails with
   `KeyOwnershipMismatch` before any claim outcome is returned.
   `record_attempt` is append-only and `reserve_spend(&lease, ..)` is
   lease-fenced and only deduplicates accounting, so neither alone can stop two concurrent
   deliveries or two recovering workers from dispatching the same paid work
   twice; the claim is what serializes them. A claim is in phase
   `Preparing` from acquisition until `mark_dispatched` succeeds: in that
   phase no external call has happened, so a local failure, a crash, or an
   expired lease can release the claim with `release_undispatched_claim` (or
   let recovery reclaim it) with no provider reconciliation.
   `release_undispatched_claim` atomically releases both the
   `Preparing` claim and any `Reserved` spend reservation for
   `lease.attempt_id` (to `Released`) in the same transaction, and
   recovery reclaiming an expired `Preparing` claim releases the
   predecessor's reservation the same way, so no held amount is
   orphaned against spend caps and a retry under a new `AttemptId`
   reserves fresh. Both `try_claim_dispatch` (using `ownership.run_id`
   for the run owning the key) and `mark_dispatched` (using
   `lease.ownership.run_id`) atomically verify inside the store that the owning
   run is `RunLifecycle::Active`, failing closed with
   `RunStoreError::RunNotDispatchable` for a terminal, paused, or
   cancelled run. Once the phase
   is `Dispatched`, a paid call may have happened: lease expiry or a crash
   maps the claim to reconciliation (`OutcomeUnknown`), and the workflow
   reconciles by `RequestKey` or provider job ID through
   `reconcile_unknown_attempt` (section 3) and resubmits only when
   idempotency is verified. Expiry of a `Dispatched` claim never by itself
   authorizes a blind redispatch.
4. **Cancellation is future drop, within a stated race boundary.**
   Adapters must stop issuing new external calls when their future is
   dropped or when the run-scoped `CancellationToken` on the request
   fires. No new call and no output may appear after cancellation.
   The workflow records the stop as a typed outcome. Boundary:
   `try_claim_dispatch` and `mark_dispatched` atomically gate only
   against lifecycle state already committed when their transaction
   runs. A cancellation committed after `mark_dispatched` succeeds
   races the remote call itself, and a database commit is never
   atomic with a remote HTTP/provider call, so this gate cannot catch a
   cancellation committed after dispatch; that later window is closed at
   commit instead: `update_attempt` still records the factual outcome of
   the already-dispatched call for cost and audit accuracy (section 3),
   while `commit_checkpoint` atomically enforces `RunLifecycle::Active`,
   so a run cancelled in that window NEVER publishes stage outputs.
   Neither a local stop
   (future drop or token), nor a timeout, establishes that remote
   work was cancelled (foundations section 3): an attempt cancelled
   after dispatch records `UnknownOutcome`, retains its reservation,
   and reconciles before any resubmission, exactly like a crash
   after dispatch.
5. **Errors are typed and carry the workflow action.** Each error enum states
   whether the failure is retryable, repairable, terminal, or unknown. Section 10
   maps every variant to the automatic action from foundations section 2.
6. **Money and time are integers.** Costs are integer minor units
   (`MinorUnits`, carried as `amount_minor`, `actual_minor`, and
   `settled_minor`, plus an ISO 4217 currency code) inside a spend
   reservation. A minor unit is the currency's smallest standard unit:
   for USD these are cents, with exponent 2, and every currency in a
   reservation uses its own ISO 4217 minor-unit exponent the same way.
   There is one money unit everywhere in these contracts: integer minor
   units, never a finer subdivision. Time is frames
   (`FrameRange`, `Fps`), never wall-clock floats.

## 2. Domain types the ports rely on

These types live in `slate-domain`. They are listed here so every port signature
below is self-contained. Constructors validate invariants in the domain crate
(non-empty IDs, `start < end` for `FrameRange`, hash shape, nonzero `Fps`). Invalid construction fails in the
domain, before any port is called. Every newtype below has a private inner
field: the only way to build one is its validating constructor. `FrameRange::new`
enforces `start < end`, `Fps::new` enforces `value > 0`, the ID constructors
reject empty or blank strings, and `ContentHash::new` requires 64 lowercase
hex characters (SHA-256). `Revision` and `VoiceRevision` have no value
invariant, so their constructors are infallible, but their fields are private
for the same reason: no caller can bypass construction.

```rust
// slate-domain — pinned shapes used by slate-ports.
use std::collections::HashSet;

/// Domain construction rejection. Invalid values fail here, before any port call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DomainError {
    InvalidFrameRange { start: u32, end: u32 },
    InvalidFps { value: u32 },
    EmptyIdentifier { field: &'static str },
    InvalidContentHash { hash: String },
}
/// Shared non-empty rule for every string ID newtype below.
fn non_empty_id(value: String, field: &'static str) -> Result<String, DomainError> {
    if value.trim().is_empty() { return Err(DomainError::EmptyIdentifier { field }); }
    Ok(value)
}
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ProjectId(String);
impl ProjectId {
    pub fn new(value: String) -> Result<Self, DomainError> { Ok(Self(non_empty_id(value, "project_id")?)) }
    pub fn as_str(&self) -> &str { &self.0 }
    pub fn into_string(self) -> String { self.0 }
}
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ShortId(String);
impl ShortId {
    pub fn new(value: String) -> Result<Self, DomainError> { Ok(Self(non_empty_id(value, "short_id")?)) }
    pub fn as_str(&self) -> &str { &self.0 }
    pub fn into_string(self) -> String { self.0 }
}
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct RunId(String);
impl RunId {
    pub fn new(value: String) -> Result<Self, DomainError> { Ok(Self(non_empty_id(value, "run_id")?)) }
    pub fn as_str(&self) -> &str { &self.0 }
    pub fn into_string(self) -> String { self.0 }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Revision(u64);
impl Revision {
    pub fn new(value: u64) -> Self { Self(value) }
    pub fn value(&self) -> u64 { self.0 }
}
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct StageId(String);
impl StageId {
    pub fn new(value: String) -> Result<Self, DomainError> { Ok(Self(non_empty_id(value, "stage_id")?)) }
    pub fn as_str(&self) -> &str { &self.0 }
    pub fn into_string(self) -> String { self.0 }
}
/// Identifies one unit of work: run + stage + subject + input revision.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SubjectKey(String);
impl SubjectKey {
    pub fn new(value: String) -> Result<Self, DomainError> { Ok(Self(non_empty_id(value, "subject_key")?)) }
    pub fn as_str(&self) -> &str { &self.0 }
    pub fn into_string(self) -> String { self.0 }
}
/// Deterministic idempotency key, derived before dispatch and recorded durably.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct RequestKey(String);
impl RequestKey {
    pub fn new(value: String) -> Result<Self, DomainError> { Ok(Self(non_empty_id(value, "request_key")?)) }
    pub fn as_str(&self) -> &str { &self.0 }
    pub fn into_string(self) -> String { self.0 }
}
/// SHA-256 of content, lowercase hex. The only identity a blob has.
/// Constructor invariant: exactly 64 lowercase hex characters.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ContentHash(String);
impl ContentHash {
    pub fn new(value: String) -> Result<Self, DomainError> {
        let valid = value.len() == 64
            && value.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
        if !valid { return Err(DomainError::InvalidContentHash { hash: value }); }
        Ok(Self(value))
    }
    pub fn as_str(&self) -> &str { &self.0 }
    pub fn into_string(self) -> String { self.0 }
}
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct AttemptId(String);
impl AttemptId {
    pub fn new(value: String) -> Result<Self, DomainError> { Ok(Self(non_empty_id(value, "attempt_id")?)) }
    pub fn as_str(&self) -> &str { &self.0 }
    pub fn into_string(self) -> String { self.0 }
}
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct WorkerId(String);
impl WorkerId {
    pub fn new(value: String) -> Result<Self, DomainError> { Ok(Self(non_empty_id(value, "worker_id")?)) }
    pub fn as_str(&self) -> &str { &self.0 }
    pub fn into_string(self) -> String { self.0 }
}
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SpeakerId(String);
impl SpeakerId {
    pub fn new(value: String) -> Result<Self, DomainError> { Ok(Self(non_empty_id(value, "speaker_id")?)) }
    pub fn as_str(&self) -> &str { &self.0 }
    pub fn into_string(self) -> String { self.0 }
}
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct VoiceRevision(Revision);
impl VoiceRevision {
    pub fn new(revision: Revision) -> Self { Self(revision) }
    pub fn revision(&self) -> Revision { self.0 }
}
/// Run-scoped cooperative cancellation signal. The workflow mints one
/// token per run and passes a clone into every adapter request
/// (`RoleRequest`, `RenderRequest`, `SpeechRequest`, `MixRequest`,
/// `EncodeRequest`); cancelling the run calls `cancel()` on it.
/// Adapters must check it while waiting and stop issuing new external
/// calls once it fires. Equality is token identity (same shared flag),
/// never the current cancelled value. Observing this token fire — like
/// dropping the adapter future or timing out — proves only that local
/// work stopped: it never proves remote work was cancelled (section 1,
/// rule 4; section 3 `mark_dispatched`).
#[derive(Clone, Debug)]
pub struct CancellationToken(std::sync::Arc<std::sync::atomic::AtomicBool>);
impl CancellationToken {
    pub fn new() -> Self {
        Self(std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)))
    }
    pub fn cancel(&self) {
        self.0.store(true, std::sync::atomic::Ordering::SeqCst);
    }
    pub fn is_cancelled(&self) -> bool {
        self.0.load(std::sync::atomic::Ordering::SeqCst)
    }
}
impl Default for CancellationToken {
    fn default() -> Self { Self::new() }
}
impl PartialEq for CancellationToken {
    fn eq(&self, other: &Self) -> bool { std::sync::Arc::ptr_eq(&self.0, &other.0) }
}
impl Eq for CancellationToken {}

/// Half-open frame interval [start, end). Last displayed frame is end - 1.
/// Fields are private: `new` is the only constructor, so `start < end`
/// holds by construction and `len` can never underflow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameRange { start: u32, end: u32 }
impl FrameRange {
    pub fn new(start: u32, end: u32) -> Result<Self, DomainError> {
        if start >= end { return Err(DomainError::InvalidFrameRange { start, end }); }
        Ok(Self { start, end })
    }
    pub fn start(&self) -> u32 { self.start }
    pub fn end(&self) -> u32 { self.end }
    pub fn len(&self) -> u32 { self.end.checked_sub(self.start).unwrap_or(0) }
    pub fn is_empty(&self) -> bool { self.start == self.end }
    pub fn contains(&self, frame: u32) -> bool { frame >= self.start && frame < self.end }
}
/// Frames per second. Private field: `new` is the only constructor, so the
/// `value > 0` invariant holds by construction and `Fps(0)` cannot be built.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fps(u32);
impl Fps {
    pub fn new(value: u32) -> Result<Self, DomainError> {
        if value == 0 { return Err(DomainError::InvalidFps { value }); }
        Ok(Self(value))
    }
    pub fn value(&self) -> u32 { self.0 }
}

/// Immutable reference to stored bytes. Hash decides identity. Carries no
/// project provenance: per-project grants are separate records (section 4).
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
/// Spend reservation states owned by the domain spend rules. Only
/// `Settled` and `Released` are terminal. `Reserved` (the active held
/// state) and `UnknownOutcomeRetained` are both non-terminal and both
/// count against every spend cap while held: `UnknownOutcomeRetained`
/// means a paid request may have happened, the outcome is not yet known,
/// and the run has stopped resumably, but once reconciliation resolves
/// the outcome the reservation can still settle to `Settled` or be
/// `Released` through `settle_spend`.
/// Integer amount in ISO 4217 currency minor units (for USD, cents with
/// exponent 2). This is the only money unit in these contracts: every
/// cost field below (`amount_minor`, `actual_minor`, `settled_minor`) is
/// a `MinorUnits` value in one currency's minor units.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct MinorUnits(u64);
impl MinorUnits {
    pub fn new(value: u64) -> Self { Self(value) }
    pub fn value(&self) -> u64 { self.0 }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReservationState {
    Reserved,
    Settled { actual_minor: MinorUnits },
    Released,
    /// A paid request may have happened. Non-terminal: the reservation
    /// stays held (and counted against caps) until reconciliation
    /// resolves the outcome and `settle_spend` moves it to `Settled`
    /// or `Released`.
    UnknownOutcomeRetained,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CostEstimate { pub amount_minor: MinorUnits, pub currency: String }
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpendReservation {
    pub reservation_id: String,
    pub request_key: RequestKey,
    /// The attempt this reservation funds. Reservations are keyed by
    /// `attempt_id` (section 3): every retry attempt reserves its own
    /// fresh reservation, so a settled or released reservation from a
    /// prior failed attempt is never reused by a later attempt.
    /// `reservation_id` and the lease-derived `attempt_id` are BOTH unique (section 3
    /// `reserve_spend(&lease, ..)`): a caller-supplied `reservation_id` already
    /// owned by a different `attempt_id` is rejected with
    /// `RunStoreError::ReservationConflict`, so retry spend can never
    /// alias onto a prior attempt's reservation by reusing its id.
    pub attempt_id: AttemptId,
    pub run_id: RunId,
    pub stage: StageId,
    pub subject: SubjectKey,
    pub max_cost: CostEstimate,
    pub state: ReservationState,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StageStatus { Pending, Running, Succeeded, Failed, UnknownOutcome }
/// Lifecycle of a whole run, distinct from one stage's `StageStatus`.
/// Only `Active` is dispatchable: `Succeeded` and `Cancelled` are
/// terminal, `ResumableStop` is a resumable stop that must be explicitly
/// resumed (back to `Active`) before any further dispatch, and
/// `OverageLatched` means the spend-overage latch is set, so no new paid
/// dispatch may start until the latch is explicitly cleared (back to
/// `Active`). `RunStore::try_claim_dispatch` and
/// `RunStore::mark_dispatched` verify this state atomically inside the
/// store and fail closed with `RunStoreError::RunNotDispatchable` for
/// every non-`Active` state (section 3). Lifecycle changes themselves
/// persist only through `RunStore::transition_run_lifecycle` (section 3),
/// optimistic CAS on the run `Revision`: it persists transitions to
/// `ResumableStop`, `Cancelled`, `OverageLatched`, and `Succeeded`, and
/// back to `Active` on an explicit resume or overage-latch clear.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RunLifecycle { Active, Succeeded, Cancelled, ResumableStop, OverageLatched }
impl RunLifecycle {
    pub fn is_dispatchable(self) -> bool { matches!(self, RunLifecycle::Active) }
}
pub fn assert_full_coverage(ranges: &[FrameRange]) -> Result<(), String> {
    // Domain rule (foundations §1): sorted ranges must tile [0, total) with
    // no gaps, no overlaps, no duplicate beat IDs, duration within limit.
    let mut covered: HashSet<u32> = HashSet::new();
    for r in ranges {
        for f in r.start()..r.end() {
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
overwrites newer state. Run lifecycle changes persist through
`transition_run_lifecycle` (below) under the same CAS on the run revision,
and `commit_checkpoint` enforces `RunLifecycle::Active` atomically in its
transaction, so a `Cancelled` run never publishes stage outputs even when
cancellation lands after dispatch but before the outcome commit. Dispatch rights are likewise claimed atomically: one
row per `RequestKey` under a unique constraint, claimed by transactional
compare-and-swap, so exactly one delivery or recovering worker can hold the
right to dispatch a given unit of paid work at a time. Each claim also
carries a `LeaseToken` minted by `try_claim_dispatch` (monotonic per
`RequestKey`, so every reclaim fences out the previous lease) and a
`ClaimPhase` (`Preparing` until `mark_dispatched`, then
`Dispatched`), which is what lets a pre-dispatch claim be released instead
of stranding its key, while a dispatched claim with no outcome still
requires reconciliation. The claim row also stores the immutable
`RequestOwnership` of its first claimant, and spend reservations
carry `UNIQUE(reservation_id)` alongside `UNIQUE(attempt_id)`, so a
key or a reservation id can never be silently re-pointed at
different work or a different attempt.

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
/// Stored run row. Fields are private and readable only through the
/// accessors below, so no caller can assemble a `RunRecord` field by
/// field and present it as evidence. `new` exists ONLY for a `RunStore`
/// implementation materializing a row it persisted (or just created):
/// a caller-constructed `RunRecord` is never accepted as proof of
/// anything. The only trusted source of a `RunRecord` is
/// `RunStore::load_run` (or the record returned by `create_run`), because
/// that value came from the store. Project-scope validation therefore
/// never takes a caller-supplied record or scope: it loads the record
/// from the store itself (see `validate_scoped_request_with_store`,
/// section 5).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunRecord {
    run_id: RunId,
    project_id: ProjectId,
    short_id: ShortId,
    short_revision: Revision,
    pinned_directory_revision: Revision,
    revision: Revision, // CAS version, bumped by every commit
    status: StageStatus,
    lifecycle: RunLifecycle,
}
impl RunRecord {
    /// Materialize one stored row. Called only by `RunStore`
    /// implementations when persisting or loading a run; never by
    /// workflow or adapter code to assert a run's project.
    pub fn new(
        run_id: RunId, project_id: ProjectId, short_id: ShortId,
        short_revision: Revision, pinned_directory_revision: Revision,
        revision: Revision, status: StageStatus, lifecycle: RunLifecycle,
    ) -> Self {
        Self { run_id, project_id, short_id, short_revision,
               pinned_directory_revision, revision, status, lifecycle }
    }
    pub fn run_id(&self) -> &RunId { &self.run_id }
    pub fn project_id(&self) -> &ProjectId { &self.project_id }
    pub fn short_id(&self) -> &ShortId { &self.short_id }
    pub fn short_revision(&self) -> Revision { self.short_revision }
    pub fn pinned_directory_revision(&self) -> Revision { self.pinned_directory_revision }
    pub fn revision(&self) -> Revision { self.revision }
    pub fn status(&self) -> StageStatus { self.status }
    pub fn lifecycle(&self) -> RunLifecycle { self.lifecycle }
}
/// Authoritative scope of one run: its `run_id` bound to the project that
/// run belongs to. A `RunScope` has NO public constructor: the fields are
/// private and the only constructor is the `pub(crate)`
/// `from_loaded_record` below, so no caller outside the `slate-ports`
/// crate can forge a scope pairing a `run_id` with a caller-chosen
/// `project_id`, or build one from a hand-made `RunRecord`. Inside
/// `slate-ports`, the only construction site is
/// `validate_scoped_request_with_store` (section 5, module
/// `role_runner`), which calls `from_loaded_record` on the `RunRecord`
/// that helper itself loaded via `RunStore::load_run(&request.run_id)`.
/// `pub(crate)` is required because `run_store` and `role_runner` are
/// separate modules of the same `slate-ports` crate: the private fields
/// are visible only inside `run_store`, so `role_runner` cannot use a
/// struct literal and must go through this crate-internal constructor.
/// Adapters and workflows never build a `RunScope` and never pass one in:
/// they call that helper with their `RunStore` and the request, and the
/// helper checks the loaded record's project directly. A `Checkpoint`
/// alone is not a scope source: it carries a `run_id` but no
/// `project_id`, so the loaded `RunRecord` is authoritative.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct RunScope { run_id: RunId, project_id: ProjectId }
impl RunScope {
    /// Build the scope from a record already loaded out of the store.
    /// `pub(crate)`: callable only inside `slate-ports` (by
    /// `role_runner::validate_scoped_request_with_store`), never from
    /// `slate-workflow`, `slate-agents`, or `slate-app`.
    pub(crate) fn from_loaded_record(record: &RunRecord) -> Self {
        Self { run_id: record.run_id().clone(), project_id: record.project_id().clone() }
    }
    pub fn run_id(&self) -> &RunId { &self.run_id }
    pub fn project_id(&self) -> &ProjectId { &self.project_id }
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
/// Phase of a dispatch claim. `Preparing` means the claim is held but no
/// external call has been made yet: the workflow is still recording intent
/// and reserving spend. `Dispatched` begins at the atomic
/// `mark_dispatched` transition immediately before the external adapter
/// call, so from that point a paid request may have happened. The phase is
/// what makes a pre-dispatch crash safe to abandon (release or reclaim, no
/// reconciliation) and a post-dispatch crash a reconciliation case
/// (`OutcomeUnknown`), instead of stranding the `RequestKey` either way.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClaimPhase { Preparing, Dispatched }
/// Fencing token for one dispatch lease. Minted by the `RunStore` inside
/// `try_claim_dispatch`, monotonically increasing per `RequestKey` (a
/// reclaim after expiry always mints a strictly greater token), and stored
/// with the active claim. The store compares the presented token against
/// the stored one on every fenced operation (`record_attempt`,
/// `reserve_spend`, `mark_dispatched`, `release_undispatched_claim`,
/// `update_attempt`): a match proves the
/// caller still holds the claim, a mismatch proves it was released,
/// reclaimed, superseded, or reconciled since. `new` exists only so a
/// `RunStore` implementation can materialize the token it minted; callers
/// never invent a token, they present the one `Acquired` handed them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct LeaseToken(u64);
impl LeaseToken {
    pub fn new(value: u64) -> Self { Self(value) }
    pub fn value(&self) -> u64 { self.0 }
}
/// Immutable work identity owning one `RequestKey`: the run, stage,
/// subject, and input revision the key was derived for. `RequestKey`
/// derivation is deterministic over exactly this identity, so a key
/// belongs to one `(run_id, stage, subject, input_revision)` forever:
/// the store records the ownership presented by the first claimant
/// alongside the claim row and never lets a different identity claim,
/// complete, or read outcomes under the same key. Changed inputs
/// produce a new input revision and therefore a new `RequestKey`;
/// a retry re-presents the identical ownership.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct RequestOwnership {
    pub run_id: RunId,
    pub stage: StageId,
    pub subject: SubjectKey,
    pub input_revision: Revision,
}
/// Lease held by the one caller allowed to dispatch for a `RequestKey`.
/// `lease_expires_at` is seconds since the Unix epoch (integer, section 1).
/// `lease_token` fences the lease: every later claim operation on this
/// lease must present the same `(attempt_id, lease_token)` pair the store
/// still holds as the active claim, or it fails with `ClaimConflict` and
/// changes nothing. A fresh lease is always in phase `Preparing`; the
/// stored phase flips to `Dispatched` only through `mark_dispatched`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DispatchLease {
    pub request_key: RequestKey,
    /// Immutable work identity owning `request_key`, copied by the store
    /// from the `ownership` argument of `try_claim_dispatch`.
    /// `mark_dispatched` re-verifies `ownership.run_id`'s lifecycle
    /// atomically before dispatch (section 3), and `record_attempt`
    /// rejects an attempt whose identity differs from it.
    pub ownership: RequestOwnership,
    pub attempt_id: AttemptId,
    pub lease_token: LeaseToken,
    pub owner: WorkerId,
    pub lease_expires_at: u64,
    pub phase: ClaimPhase,
}
/// Result of the atomic `try_claim_dispatch` compare-and-swap. Only
/// `Acquired` may record an attempt or call an external adapter. An
/// `Acquired` lease is in phase `Preparing`. `OutcomeUnknown` is returned
/// only for a `Dispatched` claim with no known outcome (including a
/// `Dispatched` lease that expired); an expired `Preparing` claim is
/// instead reclaimable, because no external call was ever made under it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DispatchClaim {
    Acquired(DispatchLease),
    AlreadyInFlight { active_attempt: AttemptId, lease_expires_at: u64 },
    /// Work is already done. `output_artifacts` are the verified
    /// content-addressed refs persisted durably and atomically on the
    /// succeeded `AttemptRecord` (or recorded by a `ConfirmedSuccess`
    /// reconciliation): a crash between `update_attempt(Succeeded)`
    /// and `commit_checkpoint` recovers by reading these refs here and
    /// committing the checkpoint from them, without redispatching or
    /// losing the output.
    AlreadyCompleted { attempt_id: AttemptId, output_artifacts: Vec<ArtifactRef> },
    OutcomeUnknown { attempt_id: AttemptId },
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttemptRecord {
    pub attempt_id: AttemptId,
    pub request_key: RequestKey,
    pub run_id: RunId,
    pub stage: StageId,
    pub subject: SubjectKey,
    pub input_revision: Revision,
    pub provider_job_id: Option<String>,
    /// Verified output artifact refs. Empty while the attempt is only
    /// intent/dispatched/failed/unknown. On `Succeeded` the store
    /// persists these durably and atomically, in the same transaction
    /// as the `Succeeded` state transition, so the output survives a
    /// crash before `commit_checkpoint` (see `DispatchClaim`).
    pub output_artifacts: Vec<ArtifactRef>,
    pub state: AttemptState,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AttemptOutcome {
    /// `output_artifacts` are the verified content-addressed refs for
    /// this success. The store persists them on the `AttemptRecord`
    /// atomically with the `Succeeded` transition, before any
    /// checkpoint commit, so recovery can finish the commit from the
    /// durable refs instead of losing the output.
    Succeeded { provider_job_id: Option<String>, output_artifacts: Vec<ArtifactRef> },
    Failed { provider_job_id: Option<String>, reason: String },
    UnknownOutcome { provider_job_id: Option<String>, reason: String },
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SpendSettlement {
    Settled { actual_minor: MinorUnits },
    Released,
    RetainUnknownOutcome,
}
/// Durable resolution of an attempt whose outcome was unknown. Recorded
/// by `reconcile_unknown_attempt` as an append-only row linked to the
/// `attempt_id` it resolves.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReconciliationResolution {
    /// The paid call did execute and succeed: these artifacts are the
    /// result, and `settled_minor` is the actual cost in integer minor
    /// units (`MinorUnits`, ISO 4217) to settle the attempt's
    /// reservation with.
    ConfirmedSuccess { artifact_refs: Vec<ArtifactRef>, settled_minor: MinorUnits },
    /// The paid call provably never executed (for example, the provider
    /// confirms it never received the request): a fresh retry attempt
    /// may claim the `RequestKey` again.
    ConfirmedNotExecuted,
    /// The paid call did execute and fail with this provider error code:
    /// a fresh retry attempt may claim the `RequestKey` again.
    /// `actual_minor` is the confirmed charge in integer minor units
    /// (`MinorUnits`, bound to the reservation's currency) when the
    /// provider executed and charged for the failed request: the
    /// caller settles the retained reservation to
    /// `Settled { actual_minor }` at that amount, never releasing it
    /// to zero. `None` means no charge was confirmed, so the caller
    /// settles to `Released`.
    ConfirmedFailed { error_code: String, actual_minor: Option<MinorUnits> },
}
/// One append-only reconciliation row. Replaying the identical
/// resolution for the same `(request_key, attempt_id)` returns the
/// stored record unchanged.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReconciliationRecord {
    pub request_key: RequestKey,
    pub attempt_id: AttemptId,
    pub resolution: ReconciliationResolution,
}
/// Caller-supplied part of one spend reservation, presented to
/// `reserve_spend(&lease, ..)`. It carries ONLY the caller-chosen
/// `reservation_id`, `currency`, and `amount_minor`: the store derives
/// `attempt_id` (= `lease.attempt_id`), `request_key`
/// (= `lease.request_key`), `run_id` (= `lease.ownership.run_id`),
/// `stage` (= `lease.ownership.stage`), and `subject`
/// (= `lease.ownership.subject`) directly from the verified lease, so
/// ownership can never be asserted independently of the claim that
/// proved the right to dispatch. `amount_minor` and `currency` become
/// the reservation's `max_cost: CostEstimate`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewSpendReservation {
    pub reservation_id: String,
    pub currency: String,
    pub amount_minor: MinorUnits,
}
#[derive(Debug)]
pub enum RunStoreError {
    NotFound { run_id: RunId },
    /// Expected revision did not match. Reload and retry the transition.
    Conflict { expected: Revision, actual: Revision },
    /// Spend uniqueness conflict: `reservation_id` is already owned by
    /// `existing_attempt_id` (a caller-supplied id aliasing another
    /// attempt's reservation), or `presented_attempt_id` already holds
    /// a reservation under a different `reservation_id` or different
    /// terms. Both columns are unique; nothing is inserted or changed.
    ReservationConflict {
        reservation_id: String,
        existing_attempt_id: AttemptId,
        presented_attempt_id: AttemptId,
    },
    /// Dispatch claim is not in the phase or ownership the caller expected
    /// (the claim form of `Conflict`): releasing a claim already in phase
    /// `Dispatched`, marking dispatched twice, or acting on a fenced lease.
    ClaimConflict { request_key: RequestKey, reason: String },
    /// `settle_spend` replay conflicts with the stored terminal state for
    /// this reservation (`Settled` or `Released`): a different
    /// `actual_minor`, or a different terminal settlement such as
    /// `Released` after `Settled`. Also returned when `settle_spend`
    /// requests `Released` while the reservation's owning `attempt_id`
    /// is still `Dispatched` (unreconciled): `Released` is permitted
    /// only after a verified pre-acceptance failure (`Preparing`
    /// release) or after `reconcile_unknown_attempt(..., ConfirmedNotExecuted)`.
    SettlementConflict { reservation_id: String },
    /// A different reconciliation resolution is already recorded for
    /// this `(request_key, attempt_id)` (the `Conflict` outcome for
    /// reconciliation): the stored record stands and nothing changes.
    /// Also returned when the `(key, attempt_id)` pair does not bind:
    /// no stored `AttemptRecord` for `attempt_id` belongs to `key` in
    /// `Dispatched`/`UnknownOutcome` (see `reconcile_unknown_attempt`).
    ReconciliationConflict { request_key: RequestKey, attempt_id: AttemptId },
    /// The owning run is not in a dispatchable lifecycle state:
    /// `try_claim_dispatch` (using `ownership.run_id`, the run that
    /// owns the `RequestKey`) and `mark_dispatched` (using
    /// `lease.ownership.run_id`) verify atomically inside the store that the
    /// run's `RunLifecycle` is `Active`. `Succeeded`, `Cancelled`,
    /// `ResumableStop`, and `OverageLatched` all fail closed with this
    /// error and change nothing: no claim is granted and no adapter
    /// call may follow.
    RunNotDispatchable { run_id: RunId, state: RunLifecycle },
    /// The `RequestKey` is already owned by different work identity:
    /// an existing claim or attempt row for `request_key` was recorded
    /// under `existing` `(run_id, stage, subject, input_revision)` and
    /// the caller presented `presented`. Rejected in the same
    /// transaction BEFORE any `DispatchClaim` outcome is returned —
    /// including `AlreadyCompleted`/`AlreadyInFlight`/`OutcomeUnknown`
    /// for the other identity's work. Nothing changes; the existing
    /// ownership stands permanently for this key.
    KeyOwnershipMismatch {
        request_key: RequestKey,
        existing: RequestOwnership,
        presented: RequestOwnership,
    },
    DomainRejected { rule: String },
    StorageFailed { reason: String },
}
```

```rust
pub trait RunStore: Send + Sync {
    async fn create_run(&self, run: NewRun) -> Result<RunRecord, RunStoreError>;
    async fn load_run(&self, run_id: &RunId) -> Result<RunRecord, RunStoreError>;
    /// Persist one run lifecycle transition by optimistic CAS on the run
    /// revision: in one transaction the store verifies the stored run
    /// revision equals `expected_rev`, sets its lifecycle to
    /// `new_lifecycle`, bumps the revision, and returns the updated
    /// `RunRecord`. A stale `expected_rev` fails with
    /// `RunStoreError::Conflict` and changes nothing; an unknown
    /// `run_id` fails with `NotFound`. This is the ONLY way lifecycle
    /// changes persist: transitions to `ResumableStop`, `Cancelled`,
    /// `OverageLatched`, and `Succeeded`, and back to `Active` on an
    /// explicit resume of a `ResumableStop` run or clear of an
    /// `OverageLatched` latch. `Succeeded` and `Cancelled` are terminal:
    /// no transition out of them is requested, and dispatch stays gated
    /// off for every non-`Active` state regardless.
    async fn transition_run_lifecycle(
        &self, run_id: &RunId, expected_rev: Revision, new_lifecycle: RunLifecycle,
    ) -> Result<RunRecord, RunStoreError>;
    /// Atomically verify expected_revision, persist the checkpoint, and bump
    /// the run revision. Returns Conflict on a stale expectation.
    /// Lifecycle gate: in the SAME transaction the store also verifies
    /// the run's lifecycle is `RunLifecycle::Active` and otherwise fails
    /// closed with `RunStoreError::RunNotDispatchable { run_id, state }`,
    /// persisting nothing. So if a run transitioned to `Cancelled` (via
    /// `transition_run_lifecycle`) while an already-dispatched adapter
    /// finished, its factual outcome is still recorded by
    /// `update_attempt` for cost and audit accuracy, but this commit
    /// NEVER publishes stage outputs for the `Cancelled` run: no
    /// checkpoint is written, whatever `output_artifacts` the attempt
    /// recorded. The caller reloads the run and stops.
    async fn commit_checkpoint(
        &self, commit: CheckpointCommit,
    ) -> Result<CommittedCheckpoint, RunStoreError>;
    async fn load_checkpoint(
        &self, run_id: &RunId, stage: &StageId, subject: &SubjectKey,
    ) -> Result<Option<Checkpoint>, RunStoreError>;
    /// Atomically claim the right to dispatch one `RequestKey` (unique row
    /// per key, transactional CAS in SQLite). Call this BEFORE
    /// `record_attempt`, `reserve_spend(&lease, ..)`, and any adapter call, on every
    /// dispatch and every recovery path. `Acquired` is the only outcome that
    /// may proceed to dispatch, and its lease starts in phase `Preparing`.
    /// Ownership binding: in the same transaction, the store binds
    /// `key` to `ownership` immutably on first claim. If any existing
    /// claim or attempt row for `key` belongs to a different
    /// `(run_id, stage, subject, input_revision)`, the call fails
    /// immediately with `RunStoreError::KeyOwnershipMismatch`,
    /// BEFORE any `DispatchClaim` outcome (`Acquired`,
    /// `AlreadyInFlight`, `AlreadyCompleted`, `OutcomeUnknown`) is
    /// returned for the other identity's work, and changes nothing.
    /// Precedence inside the transaction: `KeyOwnershipMismatch`
    /// first, then the lifecycle gate, then the claim outcome.
    /// Lifecycle gate: the store loads the `RunRecord` for
    /// `ownership.run_id` (the run owning `key`) and requires
    /// `lifecycle == RunLifecycle::Active`. A terminal, paused, or
    /// cancelled run (`Succeeded`, `Cancelled`, `ResumableStop`, or
    /// `OverageLatched`) fails closed with
    /// `RunStoreError::RunNotDispatchable { run_id, state }`, grants
    /// no claim, and changes nothing; the gate runs before any
    /// claim outcome below is returned for a non-`Active` run.
    /// `AlreadyInFlight` means another delivery or worker holds a live lease:
    /// do not dispatch. `AlreadyCompleted` means the work is done: do not
    /// dispatch again; read its durable `output_artifacts` and finish
    /// `commit_checkpoint` from them (a crash between
    /// `update_attempt(Succeeded)` and the checkpoint commit loses
    /// nothing, because the refs were persisted atomically with the
    /// `Succeeded` outcome on the `AttemptRecord`).
    /// `OutcomeUnknown` means a prior attempt in phase
    /// `Dispatched` may have reached the provider with no known outcome
    /// (including a `Dispatched` claim whose lease expired): reconcile by
    /// `RequestKey` first; expiry never authorizes a blind redispatch. An
    /// expired claim still in phase `Preparing` is different: no external
    /// call was made under it, so recovery may safely reclaim the key under
    /// a new lease (the old lease is fenced) with no provider
    /// reconciliation, or the holder may have released it first with
    /// `release_undispatched_claim`.
    async fn try_claim_dispatch(
        &self, ownership: &RequestOwnership, key: &RequestKey, attempt_id: AttemptId, owner: WorkerId,
        lease_ttl_secs: u64,
    ) -> Result<DispatchClaim, RunStoreError>;
    /// Record dispatch intent while the claim is still in phase `Preparing`,
    /// BEFORE `mark_dispatched` and before any external or paid call. Only
    /// the `DispatchClaim::Acquired` holder for this `RequestKey` may call
    /// this, and only presenting its lease: atomically, in the same
    /// transaction, the store verifies the stored active `Preparing`
    /// claim for `lease.request_key` still matches
    /// `(lease.attempt_id, lease.lease_token)` — a stale, released,
    /// reclaimed, or superseded lease fails with
    /// `RunStoreError::ClaimConflict` and persists nothing — and that
    /// `attempt` belongs to this lease (`attempt.attempt_id ==
    /// lease.attempt_id`, `attempt.request_key == lease.request_key`,
    /// and `(attempt.run_id, attempt.stage, attempt.subject,
    /// attempt.input_revision) == lease.ownership`; an identity
    /// mismatch fails with `KeyOwnershipMismatch`). Recording intent
    /// alone does not dispatch anything: until `mark_dispatched`
    /// succeeds, the claim can still be released.
    async fn record_attempt(
        &self, lease: &DispatchLease, attempt: AttemptRecord,
    ) -> Result<AttemptRecord, RunStoreError>;
    /// Atomically transition this lease's claim from `Preparing` to
    /// `Dispatched`, immediately before invoking the external adapter,
    /// after `record_attempt` and `reserve_spend(&lease, ..)` are durable
    /// AND after `validate_request_bound_to_lease` has passed for this
    /// lease. Validation happens BEFORE `mark_dispatched`, while the
    /// claim is still `Preparing`: a binding mismatch fails cleanly in
    /// `Preparing`, releases the undispatched claim and its spend via
    /// `release_undispatched_claim`, and never transitions the claim to
    /// `Dispatched` (nor invokes any adapter).
    /// As part of the same transition the store verifies that an active
    /// (`Reserved`) spend reservation exists AND matches this lease:
    /// `reservation.attempt_id == lease.attempt_id`,
    /// `reservation.request_key == lease.request_key`, and
    /// `(reservation.run_id, reservation.stage, reservation.subject) ==
    /// (lease.ownership.run_id, lease.ownership.stage,
    /// lease.ownership.subject)` — every attempt, including every retry
    /// under the same `RequestKey`, must hold its own fresh reservation
    /// bound to its lease ownership before it may dispatch — and fails
    /// with `ClaimConflict` (changing nothing) when none exists, when the
    /// reservation for that `attempt_id` is already settled or released,
    /// when the active reservation belongs to a different attempt or
    /// ownership, or when paid mode is active but no reservation was made. From this
    /// point the claim can no longer be released as undispatched, and a
    /// crash with no recorded outcome reads as `OutcomeUnknown`. Fails with
    /// `ClaimConflict` if the claim is already `Dispatched` or the lease has
    /// been fenced (released or reclaimed after expiry); a caller that gets
    /// `ClaimConflict` here must not call the adapter. The transition is
    /// fenced by `(lease.attempt_id, lease.lease_token)`: it succeeds only
    /// while the stored active claim for `lease.request_key` still belongs
    /// to that pair. Lifecycle gate: in the same transaction the store
    /// also re-verifies, using `lease.ownership.run_id`, that the owning run is
    /// still `RunLifecycle::Active`; a run that became `Succeeded`,
    /// `Cancelled`, `ResumableStop`, or `OverageLatched` since the claim
    /// fails closed with `RunStoreError::RunNotDispatchable
    /// { run_id, state }`, changes nothing (the claim stays
    /// `Preparing` and can still be released with
    /// `release_undispatched_claim`), and the caller must not call the
    /// adapter.
    /// Cancellation race boundary: this gate is atomic only against
    /// lifecycle state already COMMITTED when the transaction runs.
    /// A cancellation committed AFTER `mark_dispatched` succeeds —
    /// after dispatch, or in the window before the adapter issues the
    /// remote call — cannot be retracted by the store: a database
    /// commit is never atomic with a remote HTTP/provider call, and
    /// no outcome here claims otherwise. For that race the workflow
    /// passes the run-scoped `CancellationToken` carried on the
    /// adapter request into the adapter, which stops issuing new
    /// calls when it fires; but neither the token, nor dropping the
    /// adapter future, nor a timeout establishes that remote work
    /// was cancelled. An attempt cancelled in this window therefore
    /// records `UnknownOutcome` (reservation retained
    /// `UnknownOutcomeRetained`) and is reconciled per foundations
    /// section 3 before any resubmission.
    async fn mark_dispatched(
        &self, lease: &DispatchLease,
    ) -> Result<(), RunStoreError>;
    /// Release a claim that never dispatched, freeing its `RequestKey` for a
    /// later claim, and release its spend in the same transaction.
    /// This is an atomic compare-and-swap on the stored phase:
    /// it succeeds ONLY while the claim is still in phase `Preparing` (no
    /// external call has been made under it yet). In that same SQLite
    /// transaction the store transitions any `Reserved` spend
    /// reservation for `lease.attempt_id` to `Released`, so a
    /// pre-dispatch error path never leaves orphaned spend quota held
    /// (a reservation not yet made is simply absent; the claim release
    /// still succeeds). Use it when preparation
    /// fails locally after `try_claim_dispatch` and before
    /// `mark_dispatched`, so a pre-dispatch crash or local error does not
    /// strand the key until lease expiry. Recovery reclaiming an
    /// expired `Preparing` claim releases the predecessor's `Reserved`
    /// reservation the same way, atomically with the takeover. Once the phase is `Dispatched`
    /// it always fails with `ClaimConflict` (the `Conflict` outcome for
    /// claims): the request may have reached the provider and must go
    /// through `update_attempt` or reconciliation instead. Fenced by
    /// `(lease.attempt_id, lease.lease_token)` like `mark_dispatched`:
    /// only the current holder of a `Preparing` claim may release it.
    async fn release_undispatched_claim(
        &self, lease: &DispatchLease,
    ) -> Result<(), RunStoreError>;
    /// Record the outcome for a claimed attempt, fenced by the dispatch
    /// lease. The store atomically verifies, in the same transaction,
    /// that the stored active claim for `lease.request_key` STILL belongs
    /// to `(lease.attempt_id, lease.lease_token)` AND that
    /// `lease.attempt_id` has not already been reconciled or superseded
    /// (no `ReconciliationRecord` exists for it and no newer lease owns
    /// the key). Only then may it record the outcome. On `Succeeded`
    /// the store persists `output_artifacts` (verified
    /// content-addressed refs) durably on the `AttemptRecord`,
    /// atomically in the same transaction as the `Succeeded`
    /// transition and the claim clear, before any `commit_checkpoint`:
    /// a crash in that window recovers through
    /// `DispatchClaim::AlreadyCompleted { attempt_id, output_artifacts }`
    /// and finishes the checkpoint commit from those durable refs,
    /// with no output lost and no redispatch. `Succeeded` and
    /// proven `Failed` outcomes clear the dispatch claim so a later claim
    /// reads the recorded state above. An `UnknownOutcome` outcome does
    /// NOT resolve the claim: the attempt stays `UnknownOutcome`, the
    /// claim keeps reading `OutcomeUnknown`, and no later attempt may
    /// dispatch for the `RequestKey` until `reconcile_unknown_attempt`
    /// durably resolves it. A `Preparing` claim with no dispatched call
    /// is released with `release_undispatched_claim` instead of recorded
    /// here. A stale lease — released, reclaimed after expiry, taken over
    /// by another worker's lease, or already reconciled — fails with
    /// `RunStoreError::ClaimConflict` and mutates NOTHING: it neither
    /// overwrites the attempt's recorded or reconciled state nor clears
    /// or alters the current holder's active claim. This is what stops a
    /// late callback from Worker A (after reconciliation plus Worker B's
    /// takeover) from erasing A's reconciled state or clearing B's claim.
    /// Cancellation race: if the run transitioned to `Cancelled` (via
    /// `transition_run_lifecycle`) while this already-dispatched adapter
    /// call finished, this method STILL records the factual attempt
    /// outcome (`Succeeded` with its verified `output_artifacts`,
    /// `Failed`, or `UnknownOutcome` exactly as the dispatched call
    /// ended) for cost and audit accuracy — the work happened, and the
    /// books must say so — but it publishes nothing: the run stays
    /// `Cancelled`, and `commit_checkpoint` atomically enforces
    /// `RunLifecycle::Active`, so the recorded outputs of a `Cancelled`
    /// run are never published as stage outputs. Cancellation never
    /// rewrites a factual outcome into a fabricated one, and a factual
    /// outcome never resurrects a cancelled run.
    async fn update_attempt(
        &self, lease: &DispatchLease, outcome: AttemptOutcome,
    ) -> Result<AttemptRecord, RunStoreError>;
    /// Durably reconcile an attempt recorded as `UnknownOutcome` (or a
    /// `Dispatched` claim recovered with no outcome). The
    /// `(key, attempt_id)` pair is bound atomically: in the same
    /// transaction the store verifies the stored `AttemptRecord` for
    /// `attempt_id` belongs to `key` (`attempt.request_key == *key`)
    /// and is still `Dispatched` or `UnknownOutcome`
    /// (`AttemptState::Dispatched` / `AttemptState::UnknownOutcome`,
    /// with no resolution recorded yet except an identical replay).
    /// Any mismatched `(key, attempt_id)` — an `attempt_id` owned by a
    /// different `RequestKey`, an unknown `attempt_id` for `key`, or an
    /// attempt no longer `Dispatched`/`UnknownOutcome` — fails with
    /// `RunStoreError::ReconciliationConflict` (the reconciliation form
    /// of `ClaimConflict`) and records nothing; no other key's attempt
    /// can be reconciled under `key`. Records an
    /// append-only `ReconciliationRecord` linked to `attempt_id` and, in
    /// the same transaction, updates the `RequestKey` claim state:
    /// `ConfirmedSuccess` makes later claims read
    /// `AlreadyCompleted { attempt_id, output_artifacts }` with the
    /// reconciled `artifact_refs` as the durable `output_artifacts`
    /// (also persisted on the `AttemptRecord`), while
    /// `ConfirmedNotExecuted` and `ConfirmedFailed` clear the claim
    /// so a fresh retry attempt may claim the key again under a new
    /// `AttemptId`. Replaying the identical resolution for the same
    /// `(key, attempt_id)` returns `Ok(existing)` with no second effect;
    /// a conflicting resolution fails with `ReconciliationConflict` (the
    /// `Conflict` outcome for reconciliation) and changes nothing. The
    /// caller then settles the unknown attempt's reservation with
    /// `settle_spend` (`Settled` at the confirmed cost, or `Released`),
    /// which is permitted from `UnknownOutcomeRetained` — subject to
    /// the `settle_spend` `Released` guard below: `Released` is
    /// permitted only for this verified `ConfirmedNotExecuted` outcome
    /// (or `ConfirmedFailed` with `actual_minor: None` confirming no
    /// charge), never while the attempt is still unreconciled
    /// `Dispatched`. For
    /// `ConfirmedFailed` the confirmed charge decides: `Some(actual)`
    /// (in the reservation's currency) settles to
    /// `Settled { actual_minor: actual }` so a failed-but-charged paid
    /// call is never released to zero; `None` settles to `Released`.
    async fn reconcile_unknown_attempt(
        &self, key: &RequestKey, attempt_id: &AttemptId,
        resolution: ReconciliationResolution,
    ) -> Result<ReconciliationRecord, RunStoreError>;
    /// Reconciliation source after a crash: all attempts for one request key.
    async fn list_attempts(
        &self, run_id: &RunId, request_key: &RequestKey,
    ) -> Result<Vec<AttemptRecord>, RunStoreError>;
    /// Reserve spend for the lease holder's attempt, fenced by the
    /// dispatch lease, BEFORE `mark_dispatched` and before any external
    /// or paid call. `reservation` (`NewSpendReservation`) carries ONLY
    /// `reservation_id`, `currency`, and `amount_minor`: the store
    /// derives `attempt_id` (= `lease.attempt_id`), `request_key`
    /// (= `lease.request_key`), `run_id` (= `lease.ownership.run_id`),
    /// `stage` (= `lease.ownership.stage`), and `subject`
    /// (= `lease.ownership.subject`) directly from the presented lease
    /// — ownership is never caller-asserted independently of the claim.
    /// Lease fence, atomic in the same transaction: the store verifies
    /// the stored active `Preparing` claim for `lease.request_key`
    /// still matches `(lease.attempt_id, lease.lease_token)`; a stale,
    /// released, reclaimed, or superseded lease fails with
    /// `RunStoreError::ClaimConflict` and inserts NOTHING, so an expired
    /// `Preparing` lease reclaimed by a successor can never orphan a
    /// reserved spend hold against the caps, and never fund the
    /// successor's dispatch. Idempotent per the derived `attempt_id`,
    /// with BOTH `UNIQUE(reservation_id)` and `UNIQUE(attempt_id)`
    /// enforced in the same transaction: reserving twice for the same
    /// attempt with the same `reservation_id` and terms returns the
    /// first reservation, while a second reserve for the same
    /// `attempt_id` with a different `reservation_id` or different terms
    /// fails with `ReservationConflict`. A caller-supplied
    /// `reservation_id` already owned by a DIFFERENT `attempt_id` also
    /// fails with `ReservationConflict` and inserts nothing, so a retry
    /// can never alias its spend onto a prior attempt's reservation by
    /// reusing that reservation's id; a retry must mint a fresh
    /// `reservation_id` for its fresh `attempt_id`. A retry under a
    /// new `AttemptId` for the same `RequestKey` always creates its
    /// own fresh reservation; a prior attempt's settled or released
    /// reservation is never reused.
    async fn reserve_spend(
        &self, lease: &DispatchLease, reservation: NewSpendReservation,
    ) -> Result<SpendReservation, RunStoreError>;
    /// Settle one reservation as an idempotent compare-and-swap keyed by
    /// `ReservationId` (`reservation_id`). Allowed transitions: from
    /// `Reserved` to `Settled { actual_minor }`, `Released` (guarded
    /// below), or `UnknownOutcomeRetained` (via
    /// `SpendSettlement::RetainUnknownOutcome`); and from
    /// `UnknownOutcomeRetained` to `Settled { actual_minor }` or
    /// `Released` (guarded below) once reconciliation has resolved the
    /// outcome. Only `Settled` and `Released` are terminal; while a
    /// reservation sits in `Reserved` or `UnknownOutcomeRetained` it
    /// stays held and counts against every spend cap. Settlement is
    /// safe to retry after a storage timeout: replaying the exact same
    /// settlement returns `Ok(existing)` with the stored
    /// `SpendReservation` and applies no accounting delta a second time
    /// (including replaying `RetainUnknownOutcome` against an
    /// already-retained reservation). Submitting a conflicting terminal
    /// transition instead (a different `actual_minor`, or `Released`
    /// after `Settled`, or any settlement after a different terminal
    /// state) fails with `SettlementConflict` and changes nothing.
    /// `Released` guard: the store loads the reservation's owning
    /// `attempt_id` and its stored `AttemptRecord` in the same
    /// transaction and rejects `SpendSettlement::Released` with
    /// `RunStoreError::SettlementConflict` while that attempt is still
    /// `Dispatched` (unreconciled) — including a reservation merely
    /// retained as `UnknownOutcomeRetained` with no reconciliation
    /// recorded — because a paid call may have happened and releasing
    /// to zero would erase the charge. `Released` is permitted ONLY
    /// after a verified pre-acceptance failure (the `Preparing`
    /// release path: `release_undispatched_claim` atomically moves
    /// `Reserved` to `Released` before any dispatch) or after
    /// `reconcile_unknown_attempt(..., ConfirmedNotExecuted)` (and, for
    /// `ConfirmedFailed`, only when `actual_minor` is `None` confirming
    /// no charge). Replaying an already-stored `Released` settlement
    /// still returns `Ok(existing)`; only a fresh `Released` request
    /// against a still-`Dispatched` attempt conflicts.
    /// Overage latch: if `Settled { actual_minor }` has
    /// `actual_minor > reservation.max_cost.amount_minor` (the
    /// reservation's `amount_minor`), or the settlement otherwise
    /// pushes stage or run settled-plus-held spend over its caps, the
    /// store atomically transitions the owning run
    /// (`reservation.run_id`) to `RunLifecycle::OverageLatched` in the
    /// same transaction as the settlement (bumping the run revision,
    /// exactly as `transition_run_lifecycle` would; matching SLA-28's
    /// overage latch). The settlement itself still applies — the books
    /// must record the actual charge — but the latched run stays
    /// non-dispatchable (`RunNotDispatchable` at claim and dispatch)
    /// until the latch is explicitly cleared back to `Active` via
    /// `transition_run_lifecycle`.
    async fn settle_spend(
        &self, reservation_id: &str, settlement: SpendSettlement,
    ) -> Result<SpendReservation, RunStoreError>;
    /// Load the reservation funding one attempt, by its `attempt_id`.
    async fn load_reservation(
        &self, attempt_id: &AttemptId,
    ) -> Result<Option<SpendReservation>, RunStoreError>;
}
/// Adapter-request binding check for the workflow/dispatch guard. The
/// guard MUST run this check BEFORE `mark_dispatched` (while the claim
/// is still `Preparing`) and before invoking ANY adapter
/// (`RoleRunner`, `Renderer`, `SoundEngine`, `VideoEncoder`): it
/// asserts the request being dispatched is
/// the work this lease owns: `request_key == lease.request_key` and
/// `(run_id, stage, subject, input_revision) == lease.ownership`. Pass
/// the identity fields the request type carries (every `RoleRequest`
/// carries all of them); for a request that carries only some, build it
/// from `lease.ownership` at construction and assert the carried fields
/// against the lease here — never let a request assert an identity the
/// lease does not own. A mismatch fails closed with
/// `KeyOwnershipMismatch` while still in `Preparing` and BEFORE
/// `mark_dispatched`: the guard MUST NOT invoke the adapter and MUST
/// NOT mark dispatched; the holder releases the undispatched claim
/// and its `Reserved` spend with `release_undispatched_claim`, and
/// the claim never transitions to `Dispatched`.
pub fn validate_request_bound_to_lease(
    lease: &DispatchLease, request_key: &RequestKey, run_id: &RunId,
    stage: &StageId, subject: &SubjectKey, input_revision: Revision,
) -> Result<(), RunStoreError> {
    let presented = RequestOwnership {
        run_id: run_id.clone(), stage: stage.clone(),
        subject: subject.clone(), input_revision,
    };
    if &lease.request_key != request_key || lease.ownership != presented {
        return Err(RunStoreError::KeyOwnershipMismatch {
            request_key: request_key.clone(),
            existing: lease.ownership.clone(),
            presented,
        });
    }
    Ok(())
}
```

Contract notes. A valid completion verifies immutable output first, then commits
provenance and stage success together in one `commit_checkpoint` transaction.
Join reads every expected subject checkpoint. If any expected revision is
missing, the join must not publish. Attempts are append-only history. A retry
adds a new attempt row. It never edits the old row into a success.

Dispatch-claim notes. Observing "no prior attempt" is not a claim: two
concurrent workflow deliveries, or two workers recovering the same unfinished
`RequestKey`, can both observe that and still dispatch twice if they only
append attempts and reserve spend. So every dispatch and recovery path must
call `try_claim_dispatch` first and proceed only on `Acquired`. The SQLite
implementation keeps one claim row per `RequestKey` (unique constraint,
including its `ClaimPhase`) and fences the insert or takeover in a single
transaction, so exactly one caller wins. A loser that gets `AlreadyInFlight`
stops without dispatching and without recording its own attempt.

The phase split is what keeps a pre-dispatch crash from stranding the key.
The required order is: claim (`Preparing`, with `RequestOwnership`),
`record_attempt(&lease, ..)` (fenced by `(lease.attempt_id,
lease.lease_token)` like every other claim operation; a stale lease
fails with `ClaimConflict` and persists no attempt),
`reserve_spend(&lease, NewSpendReservation { reservation_id, currency, amount_minor })`
(lease-fenced the same way: the store atomically verifies the active
`Preparing` claim still matches `(lease.attempt_id, lease.lease_token)`
and derives `attempt_id`, `request_key`, `run_id`, `stage`, and
`subject` from the lease itself; a stale or reclaimed lease fails with
`ClaimConflict` and inserts no reservation, so no spend is orphaned
after reclaim), then the workflow/dispatch guard asserts the adapter
request is bound to this lease — `validate_request_bound_to_lease`
BEFORE `mark_dispatched`, while the claim is still `Preparing` (a
mismatch dispatches nothing, never transitions the claim to
`Dispatched`, and releases the undispatched claim and spend with
`release_undispatched_claim`) — then `mark_dispatched` (which
additionally verifies the active `Reserved` reservation matches
`(lease.attempt_id, lease.ownership)`), then the external adapter call
(section 3) for requests carrying `run_id`, `stage`, `subject`, and
`input_revision`, and the carried-field equivalent (`request_key`, and
`run_id` where present, taken from `lease.ownership` at construction)
for `Renderer`, `SoundEngine`, and `VideoEncoder` requests: every
adapter request's `(run_id, request_key)` (and stage/subject/input
revision where carried) equals `lease.ownership`/`lease.request_key`
before any of `RoleRunner`, `Renderer`, `SoundEngine`, or
`VideoEncoder` is invoked, and a mismatch dispatches nothing. The first claimant's ownership is stored immutably with the
claim row: any later `try_claim_dispatch` for the same `RequestKey`
presenting a different `(run_id, stage, subject, input_revision)`
fails with `KeyOwnershipMismatch` before `AlreadyCompleted`,
`AlreadyInFlight`, `OutcomeUnknown`, or `Acquired` is ever returned
for the owning identity's work — a key derived for one unit of work
can never be claimed, completed, or harvested for outputs by
another run, stage, subject, or input revision, even after the
owner's attempt succeeded. A
crash or local failure anywhere before `mark_dispatched` succeeds has made
no external call, so the holder releases the claim with
`release_undispatched_claim` (atomic CAS that succeeds only in
`Preparing`) and a later claim proceeds under a new `AttemptId`.
That release atomically transitions any `Reserved` reservation for
`lease.attempt_id` to `Released` in the same transaction, so the
held amount no longer counts against spend caps and no spend is
orphaned; recovery reclaiming an expired `Preparing` claim does the
same for the predecessor's reservation atomically with the takeover.
Both `try_claim_dispatch` (via `ownership.run_id`) and
`mark_dispatched` (via `lease.ownership.run_id`) atomically re-verify inside
the store that the owning run is still `RunLifecycle::Active`:
a run that is `Succeeded`, `Cancelled`, `ResumableStop`, or
`OverageLatched` fails closed with
`RunStoreError::RunNotDispatchable { run_id, state }` at claim time
and at dispatch time, so a terminal run can never dispatch again.
That gate covers only lifecycle state committed before the gate's
transaction. A cancellation that commits after `mark_dispatched`
succeeds — including in the window before the adapter issues the
remote call — races the call itself: the store cannot retract a
committed `Dispatched` transition, and a database commit is never
atomic with a remote HTTP/provider call. The workflow passes the
run-scoped `CancellationToken` from the adapter request so the
adapter stops issuing new calls locally, but neither that stop, nor
future drop, nor a timeout establishes that remote work was
cancelled (foundations section 3). Such an attempt records
`UnknownOutcome`, retains spend as `UnknownOutcomeRetained`, and
reconciles through `reconcile_unknown_attempt` before any
resubmission; no path claims the remote side saw the cancellation.
A cancellation committed after dispatch but before the outcome and
checkpoint commit is the normal end of that race, and the two commits
split it deliberately: `update_attempt(&lease, outcome)` still records
the factual attempt outcome for cost and audit accuracy (the dispatched
call happened; erasing it would corrupt the books), while
`commit_checkpoint` atomically enforces `RunLifecycle::Active` in its
transaction and fails with `RunNotDispatchable` for a `Cancelled` run,
persisting nothing — so stage outputs from a run cancelled in that
window are retained on the attempt record for audit but NEVER published,
and no later claim revives them (`try_claim_dispatch` gates non-`Active`
runs before any outcome, including `AlreadyCompleted`). Lifecycle
changes themselves persist only through `transition_run_lifecycle`
(CAS on the run revision: `ResumableStop`, `Cancelled`,
`OverageLatched`, `Succeeded`, and back to `Active` on resume or latch
clear). If the
lease of a still-`Preparing` claim expires instead, recovery reclaims the
key under a new lease with no provider reconciliation; the old lease is
fenced, so its `mark_dispatched` and release both fail with
`ClaimConflict`. Lease expiry frees a `Dispatched` claim for nothing: an
expired `Dispatched` claim with no recorded outcome reads as
`OutcomeUnknown`, `release_undispatched_claim` on it always fails with
`ClaimConflict`, and the next caller must reconcile by `RequestKey` or
provider job ID before any resubmission. Only a recorded `Succeeded` or
proven `Failed` outcome (recorded by the current lease holder through
the fenced `update_attempt(&lease, outcome)`) clears a `Dispatched` claim
for that lease's `RequestKey` — and only that holder's: a late
`update_attempt` presenting a stale lease (its `(attempt_id, lease_token)`
no longer the stored active claim, or its attempt already reconciled or
superseded) fails with `ClaimConflict` and mutates nothing, so it can
neither overwrite a reconciled attempt nor clear a successor's claim:
success makes later claims read
`AlreadyCompleted { attempt_id, output_artifacts }`, where
`output_artifacts` are the verified refs persisted atomically on the
`AttemptRecord` by `update_attempt(Succeeded)` — so a crash between
that update and `commit_checkpoint` recovers by committing the
checkpoint from those durable refs, never by redispatching — and a
proven failure lets a retry claim again under a new `AttemptId`. An `UnknownOutcome`
outcome is not a resolution: the claim keeps reading `OutcomeUnknown`
until `reconcile_unknown_attempt` durably records a
`ReconciliationResolution` for that attempt — `ConfirmedSuccess` makes
later claims read `AlreadyCompleted`, while `ConfirmedNotExecuted` and
`ConfirmedFailed` clear the claim so a fresh retry attempt may claim the
key again. Every retry attempt reserves spend under its own `AttemptId` and its
own `reservation_id` (`reserve_spend(&lease, ..)` enforces both
`UNIQUE(attempt_id)` and `UNIQUE(reservation_id)`: replaying the
same attempt and id returns the stored reservation, while reusing a
`reservation_id` owned by a different attempt — or a second
`reservation_id` for the same attempt — fails with
`ReservationConflict` and inserts nothing, so retry spend can never
alias a prior attempt's reservation; never per `RequestKey`
alone), and `mark_dispatched` refuses to dispatch unless an active
(`Reserved`) reservation matching `(lease.attempt_id, lease.ownership)`
exists for that attempt, so a retry can never ride on a prior attempt's
already-settled or released reservation.

Spend-settlement notes. `settle_spend` is an idempotent compare-and-swap
keyed by `ReservationId`: from `Reserved` it may move to `Settled`,
`Released`, or `UnknownOutcomeRetained` (via
`SpendSettlement::RetainUnknownOutcome`), and from
`UnknownOutcomeRetained` — a non-terminal held state that still counts
against every spend cap — it may still move to `Settled` or `Released`
once reconciliation resolves the outcome. Only `Settled` and `Released`
are terminal. Replaying the settlement that is already stored returns the
stored `SpendReservation` unchanged (`Ok(existing)`, no second accounting
delta), while a different terminal settlement for the same reservation
fails with `SettlementConflict` and changes nothing. `settle_spend(Released)` is rejected with `SettlementConflict` while
the reservation's owning attempt is still `Dispatched` (unreconciled):
`Released` is permitted only after the `Preparing` release (verified
pre-acceptance failure) or after
`reconcile_unknown_attempt(..., ConfirmedNotExecuted)`. A `Settled`
charge over `reservation.max_cost.amount_minor` (or over stage/run
caps) atomically latches the owning run to `RunLifecycle::OverageLatched`
in the same transaction. Terminal states never
transition again, in either direction.

## 4. `ArtifactStore`: content-addressed immutable blobs

Implemented by `slate-storage` on the local filesystem. Two different stores
sit behind this port and must not be conflated. The immutable blob store is
keyed by `ContentHash` alone and holds pure bytes: `put` writes to a temp
file, hashes the bytes, verifies the hash, fsyncs, and renames to the
content-addressed path. Deduplication is global at this layer because bytes
are bytes: identical content is stored once, and writing it again reuses the
same blob. Separately, a grant table keyed by `(ProjectId, ContentHash)`
holds per-project provenance (`ArtifactGrant`): which project produced or
was granted this hash, in which run and stage. When Project B stores bytes
identical to Project A's, the blob bytes are reused but Project B gets its
own grant row; Project A's provenance is neither overwritten, merged, nor
exposed. Reads verify `(auth.project_id, artifact.hash)` against the grant
table first and return the shared bytes only if that project's grant exists,
so a caller cannot read a blob from another project by guessing its hash,
cannot read Project A's bytes through Project B's grant, and cannot enumerate
blobs by listing a directory through this port. There is no overwrite and no
delete in this trait. That absence is the immutability guarantee.

```rust
// slate-ports::artifact_store
use slate_domain::*;

/// Per-project provenance for one content hash. Stored in a grant table
/// keyed by `(project_id, hash)`, never on the shared immutable blob: many
/// projects can hold grants for the same hash, each seeing only its own row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArtifactGrant {
    pub project_id: ProjectId,
    pub hash: ContentHash,
    pub run_id: Option<RunId>,
    pub producing_stage: StageId,
}
/// Grant fields a caller supplies on `put`; the hash is computed by `put`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewArtifactGrant {
    pub project_id: ProjectId,
    pub run_id: Option<RunId>,
    pub producing_stage: StageId,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PutArtifact {
    pub content: Vec<u8>,
    pub media_type: String,
    pub grant: NewArtifactGrant,
}
/// Who may read. Checked against the `(project_id, hash)` grant on every read.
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
    /// Hash, verify, fsync, publish the immutable blob (reused if identical
    /// bytes already exist), and record the caller's own per-project grant.
    /// Idempotent per `(project_id, hash)` grant; bytes are shared by hash.
    async fn put(&self, put: PutArtifact) -> Result<ArtifactRef, ArtifactStoreError>;
    /// Re-read and re-hash the shared blob bytes. Integrity only: this
    /// grants no read access and discloses no project's provenance.
    async fn verify(&self, artifact: &ArtifactRef)
        -> Result<VerifiedArtifact, ArtifactStoreError>;
    /// Authorized reference read only. Verified against the caller's own
    /// `(project_id, hash)` grant before any bytes are returned. Never a
    /// directory scan, and never another project's grant.
    async fn read(
        &self, artifact: &ArtifactRef, auth: &ReadAuthorization,
    ) -> Result<Vec<u8>, ArtifactStoreError>;
    /// The caller's own grant for this hash. Another project's grant is
    /// never returned; without a caller grant this is `Unauthorized`.
    async fn grant(
        &self, artifact: &ArtifactRef, auth: &ReadAuthorization,
    ) -> Result<ArtifactGrant, ArtifactStoreError>;
}
```

## 5. `RoleRunner`: typed model roles behind the port

Implemented by `slate-agents`. ADK-Rust is tried first and Rig is the comparison
(foundations section 3). Both plug in behind this one trait. The framework is a
dependency of `slate-agents` only. Framework request, trace, and tool types never
cross this port.

The trait is generic over typed output `O` only. Each production
role is one typed instantiation. For example, the outline role is
`RoleRunner<OutlineOutput>`, called with a `RoleRequest` whose `input` is
the `RoleInput::Outline` variant. The same trait shape covers writers,
art department, preview critics, and the director. Input is not free-form
and not caller-extensible: `RoleInput` is a closed enum defined here, whose
variants hold only structured domain fields and explicit `ArtifactRef`
pins. There is deliberately no caller-implementable input trait, so no
caller struct can hide cross-project bytes behind an empty pin list. The
adapter verifies the enum input against `ScopedContext` before dispatch
and resolves any referenced bytes itself from `ArtifactStore` (or the
skill package itself from `SkillRegistry`) through those authorized refs;
unverified raw caller content never reaches provider dispatch (see the
contract notes after the code). Validation happens twice.
The adapter validates output against the pinned skill contract before returning
`Validated`. The workflow then applies domain publication rules. A schema-valid
but domain-invalid output is still never published.

`UnknownOutcome` is a successful return value, not an error. It means: a paid
request may have been accepted, and the outcome is unknowable right now. The
workflow must retain the spend reservation, mark cost unknown, and stop
resumably. It must not resubmit until reconciliation proves idempotency.

```rust
// slate-ports::role_runner
use crate::run_store::{RunScope, RunStore};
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
/// `allowed_skill_refs` is the directory authorization for skills: a
/// request's `skill` resolves only if it appears here (finding: no skill
/// bypass around the scoped context).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScopedContext {
    pub project_id: ProjectId,
    pub short_id: ShortId,
    pub allowed_refs: Vec<ArtifactRef>,
    pub allowed_skill_refs: Vec<PinnedSkillRef>,
    pub premise: String,
    pub audience: String,
}
/// Brief-direction role input. Structured domain fields and explicit pins
/// only: no raw content bytes. The adapter resolves both pins itself from
/// `ArtifactStore` under the context project before dispatch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BriefDirectionInput {
    pub project_id: ProjectId,
    pub premise_ref: ArtifactRef,
    pub audience_ref: ArtifactRef,
}
/// Outline role input: the brief to outline, plus any direction pins.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutlineInput {
    pub project_id: ProjectId,
    pub brief_ref: ArtifactRef,
    pub direction_refs: Vec<ArtifactRef>,
}
/// Chunk-script role input: the outline chunk to script, plus direction pins.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChunkScriptInput {
    pub project_id: ProjectId,
    pub outline_ref: ArtifactRef,
    pub chunk_subject: SubjectKey,
    pub direction_refs: Vec<ArtifactRef>,
}
/// Shot-plan role input: the chunk script to plan shots from, plus pins.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShotPlanInput {
    pub project_id: ProjectId,
    pub chunk_script_ref: ArtifactRef,
    pub shot_subject: SubjectKey,
    pub direction_refs: Vec<ArtifactRef>,
}
/// Closed role-input type. This enum replaces any caller-implementable
/// input trait: callers can only ever supply one of these four structured
/// variants, each holding domain fields and explicit `PinnedRef`-style
/// `ArtifactRef` pins and no raw bytes. There is no variant a caller can
/// fill with untrusted payload content, and no way to declare an empty pin
/// list while carrying hidden bytes. `project_id` and `referenced_pins`
/// are matched exhaustively here in `slate-ports`, not implemented by
/// callers, so every pin any input can reference is enumerable by the
/// adapter before dispatch. The adapter serializes only these validated
/// enum fields plus bytes it resolves itself via `ArtifactStore` /
/// `SkillRegistry` through authorized `ScopedContext` refs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RoleInput {
    BriefDirection(BriefDirectionInput),
    Outline(OutlineInput),
    ChunkScript(ChunkScriptInput),
    ShotPlan(ShotPlanInput),
}
impl RoleInput {
    pub fn project_id(&self) -> &ProjectId {
        match self {
            RoleInput::BriefDirection(i) => &i.project_id,
            RoleInput::Outline(i) => &i.project_id,
            RoleInput::ChunkScript(i) => &i.project_id,
            RoleInput::ShotPlan(i) => &i.project_id,
        }
    }
    /// Every artifact reference whose content this input points at. Each
    /// one must appear in `ScopedContext::allowed_refs`.
    pub fn referenced_pins(&self) -> Vec<ArtifactRef> {
        match self {
            RoleInput::BriefDirection(i) => vec![i.premise_ref.clone(), i.audience_ref.clone()],
            RoleInput::Outline(i) => {
                let mut pins = vec![i.brief_ref.clone()];
                pins.extend(i.direction_refs.iter().cloned());
                pins
            }
            RoleInput::ChunkScript(i) => {
                let mut pins = vec![i.outline_ref.clone()];
                pins.extend(i.direction_refs.iter().cloned());
                pins
            }
            RoleInput::ShotPlan(i) => {
                let mut pins = vec![i.chunk_script_ref.clone()];
                pins.extend(i.direction_refs.iter().cloned());
                pins
            }
        }
    }
}
/// Input containment check: input project must equal context project, and
/// every pin the (closed) input references must be authorized in the
/// scoped context.
pub fn validate_scoped_input(
    input: &RoleInput, context: &ScopedContext,
) -> Result<(), RoleRunnerError> {
    if input.project_id() != &context.project_id {
        return Err(RoleRunnerError::UnauthorizedContext {
            reason: "role input project does not match scoped context".into(),
        });
    }
    for pin in input.referenced_pins() {
        if !context.allowed_refs.contains(&pin) {
            return Err(RoleRunnerError::UnauthorizedContext {
                reason: "role input references an artifact outside allowed_refs".into(),
            });
        }
    }
    Ok(())
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoleRequest {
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
    pub input: RoleInput,
    /// Run-scoped cooperative cancellation (section 1, rule 4). The
    /// adapter stops issuing new calls when it fires; it does not
    /// prove remote cancellation after dispatch.
    pub cancellation: CancellationToken,
}
/// The synchronous core of the pre-dispatch check: run-scope binding,
/// input containment (`validate_scoped_input`), and skill authorization.
/// Prefer `validate_scoped_request_with_store` (below) everywhere: it is
/// the only supported entry point, because it builds the `RunScope`
/// itself from a record loaded out of the store. This function takes a
/// `RunScope` only so the store-loading helper can reuse the checks; a
/// `RunScope` cannot be constructed outside `slate-ports` at all (no
/// public constructor, private fields; only the `pub(crate)`
/// `RunScope::from_loaded_record` inside `slate-ports` builds one, from
/// a store-loaded record), so no caller can supply a forged scope or
/// build one from a hand-made `RunRecord`. Fails closed with `UnauthorizedContext` unless
/// `request.run_id == run_scope.run_id()` and
/// `request.context.project_id == run_scope.project_id()` (on top of
/// `input.project_id() == context.project_id`, the pin allowlist, and
/// the skill allowlist below), and unless `request.skill` appears
/// explicitly in `context.allowed_skill_refs`, so an unauthorized skill
/// ref can never bypass the scoped directory authorization by resolving
/// first and asking later, and one project's context can never ride on
/// another project's run.
pub fn validate_scoped_request(
    request: &RoleRequest, run_scope: &RunScope,
) -> Result<(), RoleRunnerError> {
    if &request.run_id != run_scope.run_id() {
        return Err(RoleRunnerError::UnauthorizedContext {
            reason: "role request run_id does not match authoritative run scope".into(),
        });
    }
    if &request.context.project_id != run_scope.project_id() {
        return Err(RoleRunnerError::UnauthorizedContext {
            reason: "role request context project does not match authoritative run scope project".into(),
        });
    }
    validate_scoped_input(&request.input, &request.context)?;
    if !request.context.allowed_skill_refs.contains(&request.skill) {
        return Err(RoleRunnerError::UnauthorizedContext {
            reason: "role skill is not authorized in scoped context allowed_skill_refs".into(),
        });
    }
    Ok(())
}
/// The pre-dispatch check every `RoleRunner` adapter must run (and fakes
/// must mirror) BEFORE `SkillRegistry::resolve` and before any provider
/// call. This is the ONLY supported entry point: it takes the `RunStore`
/// and the request, loads the authoritative run record itself with
/// `store.load_run(&request.run_id)`, builds the `RunScope` internally
/// from that loaded record, and checks `record.project_id() ==
/// request.context.project_id()` (plus `record.run_id() ==
/// request.run_id`) directly against store data. No caller-supplied
/// `RunRecord`, `RunScope`, or request field can influence the scope:
/// a caller who forges a `RunRecord` (fields are private; `new` is for
/// store implementations materializing stored rows) gets
/// nothing, because this helper never accepts either, and the only
/// scope constructor, `pub(crate) RunScope::from_loaded_record`, is
/// not callable outside `slate-ports`. Fails closed with
/// `UnauthorizedContext` before any resolution or dispatch when the run
/// record cannot be loaded (unknown `run_id` or a store error), when the
/// loaded record's project differs from `request.context.project_id`,
/// or when any check in `validate_scoped_request` fails. Generic over
/// the concrete `RunStore` (`S: RunStore + ?Sized`, so `&dyn`-free
/// concrete stores and `&S` both work); `RoleRunner` adapters hold their
/// store and call this helper at the top of `run_role`.
pub async fn validate_scoped_request_with_store<S: RunStore + ?Sized>(
    store: &S, request: &RoleRequest,
) -> Result<(), RoleRunnerError> {
    let record = match store.load_run(&request.run_id).await {
        Ok(record) => record,
        Err(_) => {
            return Err(RoleRunnerError::UnauthorizedContext {
                reason: "authoritative run record for request run_id could not be loaded from RunStore".into(),
            });
        }
    };
    if record.project_id() != &request.context.project_id {
        return Err(RoleRunnerError::UnauthorizedContext {
            reason: "role request context project does not match authoritative run scope project".into(),
        });
    }
    // `pub(crate)` constructor: `RunScope`'s private fields are visible
    // only in `run_store`, so this separate `role_runner` module of the
    // same `slate-ports` crate cannot use a struct literal here.
    let run_scope = RunScope::from_loaded_record(&record);
    validate_scoped_request(request, &run_scope)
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
    /// Request failed scoped-context containment
    /// (`validate_scoped_request_with_store`): the `RunStore`-loaded run
    /// record missing, `run_id` or context project not matching it,
    /// wrong project, a referenced pin outside `allowed_refs`,
    /// or a `skill` outside `allowed_skill_refs`. Raised before skill
    /// resolution and before dispatch; zero provider calls and zero tool
    /// handlers ran.
    UnauthorizedContext { reason: String },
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
pub trait RoleRunner<O>: Send + Sync
where O: Send + std::fmt::Debug {
    async fn run_role(
        &self, request: RoleRequest,
    ) -> Result<RoleOutcome<O>, RoleRunnerError>;
}
```

Contract notes. Containment is checked before dispatch, not assumed from the
caller's good behaviour, and it does not rely on a caller honestly
enumerating its references: there is no caller-implementable input trait to
lie through. `RoleInput` is the closed enum above, so the only pins any
input can reference are the ones its variant fields name, and
`referenced_pins()` is matched exhaustively in `slate-ports`. The
workflow/adapter never binds a scope itself and never supplies one: it
calls `validate_scoped_request_with_store(&run_store, &request)`, and
that helper loads the authoritative record directly with
`RunStore::load_run(&request.run_id)`, builds the `RunScope` internally
from the loaded record, and checks `record.project_id() ==
request.context.project_id` against store data. No caller-supplied
`RunRecord` or `RunScope` is ever accepted (`RunScope` has no public
constructor — only the `pub(crate)` `RunScope::from_loaded_record`
inside `slate-ports`, applied to the loaded record — and a
hand-made `RunRecord` proves nothing because the helper never looks at
one): no request field, `context` included, may supply either half of
the scope. The adapter must, before resolving the skill and before any
provider call, run `validate_scoped_request_with_store`: fail closed
with `RoleRunnerError::UnauthorizedContext` (zero skill resolutions,
zero provider calls, zero tool handlers) unless all of the following
hold: the loaded record's `run_id` equals `request.run_id` and
`request.context.project_id` equals the loaded record's `project_id`
(the context is
bound to the project its run actually belongs to, so Project A's
context on Project B's run fails even when input and context agree
with each other), `input.project_id() == context.project_id`, every
pin in `input.referenced_pins()` appears in `context.allowed_refs`,
and `request.skill` appears explicitly in
`context.allowed_skill_refs`. Only
then may the adapter call `SkillRegistry::resolve(&request.skill)`, and
only for that authorized ref. The adapter then serializes only the
validated enum fields plus content it resolves itself through those
authorized refs (for example `ArtifactStore::read` under the context
project for each referenced pin, and the resolved skill package), never
bytes or references the caller merely asserts; unverified raw caller
content has no field to travel in and must never reach provider dispatch.
A request to publish directly must invoke zero handlers. The adapter
enforces the allowlist before dispatch, and the domain permission check in
`slate-domain` independently rejects any tool outside the run policy. A rate
limit before output records one authorized fallback profile at most, per run
policy. Recorded transcripts are stored through `ArtifactStore` and referenced
by `transcript_ref`, so a run can be replayed offline from the transcript alone.
Before `mark_dispatched` (while still `Preparing`) and before
`run_role` is invoked, the workflow/dispatch guard MUST also bind
this request to the dispatch lease: `(request.run_id, request.request_key)`
and `(request.stage, request.subject, request.input_revision)` must equal
`lease.request_key` and `lease.ownership`
(`validate_request_bound_to_lease`, section 3), failing closed with zero
provider calls on any mismatch — a `RoleRequest` built for other work
never rides on this lease.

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
    /// Run-scoped cooperative cancellation (section 1, rule 4).
    pub cancellation: CancellationToken,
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
frames, never the whole range. Before `render` is invoked, the
workflow/dispatch guard MUST assert `request.request_key ==
lease.request_key` and `request.run_id == lease.ownership.run_id`; the
`stage`, `subject`, and `input_revision` behind the derived `RequestKey`
are `lease.ownership`, taken from the lease at construction and never
asserted independently by the request, and a mismatch dispatches nothing.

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
    /// Run-scoped cooperative cancellation (section 1, rule 4).
    pub cancellation: CancellationToken,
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
    /// Run-scoped cooperative cancellation (section 1, rule 4).
    pub cancellation: CancellationToken,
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
number, so sync is checkable frame by frame. Before `synthesize_speech` or
`mix` is invoked, the workflow/dispatch guard MUST assert
`request.request_key == lease.request_key` (these requests carry no
`run_id`, `stage`, `subject`, or `input_revision` of their own: that
identity is `lease.ownership`, taken from the lease at construction and
never asserted independently), and a mismatch dispatches nothing.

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
    /// Run-scoped cooperative cancellation (section 1, rule 4).
    pub cancellation: CancellationToken,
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
the encoder exits successfully. Before `encode` is invoked, the
workflow/dispatch guard MUST assert `request.request_key ==
lease.request_key` and `request.run_id == lease.ownership.run_id`; the
`stage`, `subject`, and `input_revision` behind the derived `RequestKey`
are `lease.ownership`, taken from the lease at construction and never
asserted independently by the request, and a mismatch dispatches nothing.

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
capability against the run policy before a role runs. Resolution is also
gated on scoped context: `resolve` may be called for a role request's
`skill` only after
`validate_scoped_request_with_store(&run_store, &request)` proves that
exact `PinnedSkillRef` is in the request context's `allowed_skill_refs`
and that the context project matches the authoritative run record the
helper loaded from `RunStore` itself (section 5); an unauthorized skill
ref (or a
cross-project context) fails closed with `UnauthorizedContext`
before this registry is ever consulted. A skill cannot give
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
| Crash after a paid request | `RoleOutcome::UnknownOutcome`, `DispatchClaim::OutcomeUnknown`, or a `Dispatched`-phase claim with no recorded outcome | Reconcile by `RequestKey` or provider job ID and record the result with `reconcile_unknown_attempt`. Replay only with verified idempotency. If unknowable, retain the reservation (`UnknownOutcomeRetained`), mark cost unknown, stop resumably; the hold stays non-terminal and counted against caps until a later reconciliation settles it. Lease expiry of a `Dispatched` claim alone never authorizes redispatch. |
| Crash or local failure before dispatch | Claim still in phase `Preparing`; `release_undispatched_claim` succeeds, or its lease expired unclaimed | No external call was made: release the claim, or let recovery reclaim the key under a new lease. No provider reconciliation. `release_undispatched_claim` atomically releases the claim and any `Reserved` reservation for `lease.attempt_id` to `Released` in the same transaction, so no spend quota is orphaned. Releasing (or marking dispatched) any other phase fails with `ClaimConflict`. |
| Concurrent delivery or recovery for same `RequestKey` | `DispatchClaim::AlreadyInFlight` or `AlreadyCompleted { attempt_id, output_artifacts }` | Do not dispatch, do not record a new attempt. The in-flight holder (or the recorded completion) owns the work; wait, reload, or reconcile. On `AlreadyCompleted`, finish `commit_checkpoint` from the durable `output_artifacts` persisted atomically with the `Succeeded` outcome — a crash before the checkpoint commit loses no output and dispatches nothing. |
| Terminal, paused, or cancelled run dispatch attempt | `RunStoreError::RunNotDispatchable { run_id, state }` from `try_claim_dispatch` or `mark_dispatched` | Fail closed: no claim is granted and no adapter call follows. Reload the run; dispatch only after it returns to `RunLifecycle::Active` (explicit resume or overage-latch clear, persisted only through `transition_run_lifecycle` CAS), never for `Succeeded`, `Cancelled`, `ResumableStop`, or `OverageLatched` runs. |
| `RequestKey` presented under different work identity | `RunStoreError::KeyOwnershipMismatch { request_key, existing, presented }` from `try_claim_dispatch` (or identity mismatch in `record_attempt(&lease, ..)`) | Fail closed before any claim outcome, including `AlreadyCompleted` for the owning identity's work. The key is permanently bound to its first claimant's `(run_id, stage, subject, input_revision)`; different work must derive its own key. Never harvest `output_artifacts` or dispatch under a mismatched ownership. |
| Cancellation commits after `mark_dispatched`, before the remote call completes | `CancellationToken` fires / future dropped; outcome recorded as `UnknownOutcome` | Stop issuing new calls locally, but never claim the remote work was cancelled: neither a local stop nor a timeout establishes that (foundations section 3). Retain the reservation (`UnknownOutcomeRetained`), reconcile by `RequestKey`/provider job ID, and resubmit only on verified idempotency. A database commit is never atomic with a remote call. |
| Cancellation commits after the dispatched adapter finished, before `update_attempt` / `commit_checkpoint` | `update_attempt` records the factual outcome; `commit_checkpoint` fails `RunNotDispatchable` | `update_attempt` records what the dispatched call actually did (`Succeeded`/`Failed`/`UnknownOutcome`) for cost and audit accuracy and publishes nothing; `commit_checkpoint` atomically enforces `RunLifecycle::Active`, so a `Cancelled` run NEVER publishes stage outputs, whatever the attempt recorded. Lifecycle persists only via `transition_run_lifecycle` CAS. |
| Adapter request not bound to the dispatch lease | Guard assertion (`validate_request_bound_to_lease`) runs BEFORE `mark_dispatched` (still `Preparing`) and fails with `KeyOwnershipMismatch` before invocation | Fail closed before `mark_dispatched` and before ANY adapter (`RoleRunner`, `Renderer`, `SoundEngine`, `VideoEncoder`) is invoked: zero adapter calls, the claim never transitions to `Dispatched`; release the undispatched claim and spend with `release_undispatched_claim`. Rebuild the request from `lease.ownership`/`lease.request_key`; never dispatch a request whose `(run_id, request_key)` (and stage/subject/input revision where carried) differs from the lease. |
| Reservation id aliasing another attempt | `RunStoreError::ReservationConflict { reservation_id, existing_attempt_id, presented_attempt_id }` from `reserve_spend(&lease, ..)`; stale lease: `RunStoreError::ClaimConflict` | Both `UNIQUE(reservation_id)` and `UNIQUE(attempt_id)` hold: insert nothing, alias nothing. Ownership is derived from the verified active `Preparing` lease, so a stale/reclaimed lease inserts nothing and orphans no spend. Retry under its own fresh `attempt_id` AND fresh `reservation_id`. |
| Role input or skill outside scoped context, or context project not matching the authoritative `RunScope` for `request.run_id` | `RoleRunnerError::UnauthorizedContext` from `validate_scoped_request_with_store(&run_store, &request)` | Fail closed before skill resolution and before dispatch. Zero resolutions, zero provider calls, zero tool handlers. Fix the workflow input construction; never widen `allowed_refs` or `allowed_skill_refs` to fit the input. There is no caller-supplied scope or record to supply: the helper loads the authoritative run record from `RunStore::load_run(&request.run_id)` itself, so a forged `RunRecord`/`RunScope` is never consulted. |
| Late attempt callback from a superseded worker | `RunStoreError::ClaimConflict` from `update_attempt(&stale_lease, outcome)` | Change nothing. The stale `(attempt_id, lease_token)` no longer owns the stored active claim (released, reclaimed, taken over, or already reconciled), so the store rejects the update without mutating the reconciled attempt or the current holder's claim. The current holder records its outcome with its own lease; the stale worker drops its late result and reconciles from the stored record instead. |
| Spend settlement retried after a storage timeout | `Ok(existing)` replay, or `RunStoreError::SettlementConflict` | Replaying the stored settlement returns the stored reservation with no second delta. A conflicting terminal settlement changes nothing; treat it as already settled and reconcile the caller's books from the stored record. A reservation held in `UnknownOutcomeRetained` is not terminal: after `reconcile_unknown_attempt` resolves the outcome, `settle_spend` can still move it to `Settled` or `Released`. `settle_spend(Released)` while the owning attempt is still `Dispatched` (unreconciled) fails with `SettlementConflict` — `Released` only after `Preparing` release or `ConfirmedNotExecuted`; a `Settled` overage (`actual_minor` over `amount_minor` or over caps) atomically latches the run to `OverageLatched`. |
| Budget exhausted, tool denied, retries exhausted | `BudgetExceeded`, `Denied`, repeated `SchemaRejected` | Deny the action. Preserve the checkpoint. Return a reason and the next safe operation. |
| Corrupt or missing output frame | `HashMismatch`, `OutputCorrupt`, domain coverage rejection | Rebuild only the missing or corrupt work. Never rerun unaffected dialogue or frames. |
| Decoded film disagrees with plan | `EncoderError::VerificationFailed`, `MissingAudioTrack` | Do not publish. Keep the checkpoint before encode. Report expected vs decoded values. |

Idempotency rules that bind all ports:

1. `RequestKey` is derived deterministically from run, stage, subject, and
   input revision before dispatch. The same work always derives the same key.
2. `reserve_spend(&lease, NewSpendReservation { reservation_id, currency, amount_minor })`
   is lease-fenced and idempotent per the lease-derived `attempt_id`
   under both `UNIQUE(attempt_id)` and `UNIQUE(reservation_id)`: the
   store derives `attempt_id`, `request_key`, `run_id`, `stage`, and
   `subject` from the verified active `Preparing` lease
   (`(lease.attempt_id, lease.lease_token)`), and a stale lease fails
   with `ClaimConflict` inserting nothing, so reclaimed leases orphan
   no spend. Replaying the same attempt with the same
   `reservation_id` and terms returns the existing reservation; a
   `reservation_id` already owned by a different attempt, or a
   different `reservation_id` for the same attempt, fails with
   `ReservationConflict` and inserts nothing.
   A retry under a new
   `AttemptId` for the same `RequestKey` always gets its own fresh
   reservation, never a prior attempt's settled or released one, and
   `mark_dispatched` refuses to dispatch without an active (`Reserved`)
   reservation matching `(lease.attempt_id, lease.ownership)`. `settle_spend` is idempotent
   by `ReservationId`: from `Reserved` it applies `Settled { actual_minor }`,
   `Released`, or `RetainUnknownOutcome` (state `UnknownOutcomeRetained`)
   once, and from `UnknownOutcomeRetained` it can still apply `Settled` or
   `Released` after reconciliation. Replaying the exact same settlement
   returns `Ok(existing)` — the stored `SpendReservation` — and applies no
   accounting delta again, so a retry after a storage timeout is safe. A
   conflicting terminal transition (different `actual_minor`, `Released`
   after `Settled`, or any settlement after a different terminal state)
   returns `Err(RunStoreError::SettlementConflict)` and changes nothing.
   Only `Settled` and `Released` are terminal; `UnknownOutcomeRetained`
   stays held and counted against caps until reconciliation settles it.
   `settle_spend(Released)` against a still-`Dispatched` (unreconciled)
   owning attempt fails with `SettlementConflict`: `Released` only
   after the `Preparing` release or after
   `reconcile_unknown_attempt(..., ConfirmedNotExecuted)`. Over-reserved
   or over-cap `Settled` charges atomically latch the owning run to
   `RunLifecycle::OverageLatched` in the settlement transaction.
3. `ArtifactStore::put` reuses immutable blob bytes by content hash and
   records the caller's own `(ProjectId, ContentHash)` grant. Identical
   bytes from a second project reuse the bytes and gain that project's
   grant; no project's provenance is overwritten or exposed to another.
4. Dispatch is claimed atomically per `RequestKey`: `try_claim_dispatch`
   must return `Acquired` (phase `Preparing`) before any role, render,
   sound, or encode call, on first dispatch and on every recovery, and
   Before `mark_dispatched` (while still `Preparing`) and immediately
   before invoking any adapter (`RoleRunner`, `Renderer`,
   `SoundEngine`, `VideoEncoder`), the workflow/dispatch guard MUST
   assert the request's `(run_id, request_key)` — and stage, subject,
   and input revision where the request carries them — equals
   `lease.ownership`/`lease.request_key`
   (`validate_request_bound_to_lease`, section 3); a mismatch dispatches
   nothing, never transitions the claim to `Dispatched`, and releases
   the undispatched claim and spend. Only after validation passes may
   `mark_dispatched` atomically flip the claim to `Dispatched`
   immediately before that call, confirming the active `Reserved`
   reservation matches `(lease.attempt_id, lease.ownership)`. Both calls atomically verify inside
   the store that the owning run is `RunLifecycle::Active` (claim via
   `ownership.run_id`, dispatch via `lease.ownership.run_id`), and the
   claim is ownership-bound: a different `(run_id, stage, subject,
   input_revision)` for the same key fails with `KeyOwnershipMismatch`
   before any claim outcome. Any other
   lifecycle (`Succeeded`, `Cancelled`, `ResumableStop`,
   `OverageLatched`) fails closed with
   `RunStoreError::RunNotDispatchable { run_id, state }` and changes
   nothing. `AlreadyCompleted { attempt_id, output_artifacts }` or
   `AlreadyInFlight` means must-not-dispatch — on `AlreadyCompleted`
   the durable `output_artifacts`, persisted atomically with the
   `Succeeded` outcome on the `AttemptRecord`, are read to finish
   `commit_checkpoint` after a crash in that window, with no
   redispatch. `OutcomeUnknown` (an expired or crashed
   `Dispatched` claim with no outcome) means reconcile by `RequestKey`
   first — durably, through `reconcile_unknown_attempt`, whose
   `ConfirmedSuccess` resolution makes later claims read
   `AlreadyCompleted` with its `artifact_refs` as `output_artifacts`
   and whose `ConfirmedNotExecuted` and `ConfirmedFailed`
   resolutions permit a fresh retry claim (a `ConfirmedFailed` with
   `actual_minor: Some(..)` settles its reservation to `Settled` at
   that confirmed charge, never to zero) — and
   `release_undispatched_claim` on it fails with
   `ClaimConflict`. A claim still in `Preparing` — released explicitly, or
   reclaimed by recovery after its lease expires — was never dispatched,
   so reclaiming it needs no reconciliation and the fenced old lease can
   neither mark dispatched nor release; `release_undispatched_claim`
   (and expired-`Preparing` reclaim) atomically releases any
   `Reserved` reservation for the old `attempt_id` to `Released` in
   the same transaction, so no spend quota is left held.
   `record_attempt(&lease, ..)` is fenced by the same
   `(lease.attempt_id, lease.lease_token)` pair and must present the
   lease's ownership identity. The holder records the outcome
   with `update_attempt(&lease, outcome)`, fenced by
   `(lease.attempt_id, lease.lease_token)`: the store atomically verifies
   that lease still owns the active claim for `lease.request_key` and
   that the attempt was not already reconciled or superseded, and a stale
   lease fails with `ClaimConflict` while mutating nothing (neither the
   reconciled attempt nor the successor's active claim). Lifecycle
   changes persist only through `transition_run_lifecycle` CAS, and
   `commit_checkpoint` enforces `RunLifecycle::Active` atomically: a
   cancellation after dispatch but before commit still lets
   `update_attempt` record the factual outcome for cost and audit, but
   the `Cancelled` run never publishes stage outputs. Loading attempts
   or reserving spend alone is not a claim and must never be treated as
   permission to dispatch.
5. Changed inputs produce a new input revision, hence a new `RequestKey`.
   A retry uses the same inputs and the same key. This is how a retry stays a
   retry instead of becoming a second, different job.
6. Role dispatch is contained by construction: `RoleInput` is a closed
   enum of structured variants (no caller-implementable input type, no raw
   payload bytes), and `validate_scoped_request_with_store(&run_store,
   &request)` must pass — `run_id` and context project matching the
   authoritative run record the helper itself loaded via
   `RunStore::load_run(&request.run_id)` (no caller-supplied record or
   scope is accepted; there is no public `RunScope` constructor to forge
   one with — only `pub(crate) RunScope::from_loaded_record` inside
   `slate-ports`), input
   project and every referenced pin authorized in `ScopedContext`, and
   `skill` present in `allowed_skill_refs` — before the skill is
   resolved or anything is dispatched. A retry that fails this check
   fails closed with `UnauthorizedContext` and records no dispatch.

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
real adapter type is constructed anywhere in the workflow test binary. This is
also a wiring rule, not only a test rule: `RunMode::Offline` wires the
recorded-transcript runner (and recorded or fake media if configured) and must
never require live model credentials, while `RunMode::LiveCapped` requires live
provider credentials only because live mode was explicitly enabled. See
[rust-modules.md](./rust-modules.md) section 8.

### 11.2 Domain tests (`slate-domain` only)

Pure functions, in-memory values, no fixtures on disk. Minimum cases:

- Frame ranges: `[0,120)` and `[120,240)` tile without gap or overlap. Last
  frame of `[0,360)` at 24 fps is 359. `FrameRange::new(1, 0)` and
  `FrameRange::new(5, 5)` return `DomainError::InvalidFrameRange`; no invalid
  range can be constructed, so `len()` cannot underflow.
- Newtype invariants: `Fps::new(0)` returns `DomainError::InvalidFps` and
  `Fps::new(24).value()` is 24 (the field is private, so `Fps(0)` cannot be
  constructed at all). Empty or blank IDs (for example
  `ProjectId::new("".to_string())`) return `DomainError::EmptyIdentifier`.
  A non-SHA-256 `ContentHash` (wrong length, uppercase, non-hex) returns
  `DomainError::InvalidContentHash`. Valid values round-trip through
  `as_str()` / `value()`.
- Duration limit: `[0,7200)` at 24 fps passes. `[0,7201)` fails.
- Continuity rejection: duplicate beat ID, gap, overlap, empty cut, time
  assigned to Chunk 0, unknown speaker. Each returns the domain rejection.
- Permissions: empty allowlist denies every tool. A `publish` request against a
  read-only allowlist is denied by the domain check alone.
- Spend: reserve then settle with actual cost. Reserve then retain unknown
  outcome (`UnknownOutcomeRetained`, non-terminal, still counted against
  caps), reconcile, then settle to `Settled` or `Released`. Overspend beyond
  the reservation is rejected. A retry attempt under the same `RequestKey`
  reserves independently per `attempt_id` and never reuses a settled or
  released reservation. Settlement replay:
  settling again with the same settlement returns the stored
  reservation unchanged (no second delta); settling with a different
  `actual_minor`, or `Released` after `Settled`, is a `SettlementConflict`.
- Publication: an outline missing ordered beats with source IDs cannot pass
  the publish gate, even if it is schema-valid JSON.

### 11.3 Fake adapters (test code only)

Fakes live in `#[cfg(test)]` modules and `tests/` support files. They never
ship in the production binary. Each fake implements the real port trait, so a
signature change breaks the fake loudly instead of silently.

| Fake | Implements | Behaviour |
| -- | -- | -- |
| `InMemoryRunStore` | `RunStore` | HashMaps behind a mutex. Same CAS semantics: stale `expected_revision` returns `Conflict`; `transition_run_lifecycle` persists lifecycle changes (`ResumableStop`, `Cancelled`, `OverageLatched`, `Succeeded`, resume to `Active`) under the same CAS, and `commit_checkpoint` enforces `RunLifecycle::Active` atomically so a `Cancelled` run publishes nothing. Same lease-fenced idempotent `reserve_spend(&lease, ..)` per lease-derived `attempt_id` under both `UNIQUE(attempt_id)` and `UNIQUE(reservation_id)` (a `reservation_id` owned by a different attempt fails with `ReservationConflict`; a retry under a new `AttemptId` gets a fresh reservation under its own fresh id) and idempotent `settle_spend` by `ReservationId` (exact replay returns the stored record; conflicting terminal settlement returns `SettlementConflict`; `UnknownOutcomeRetained` is non-terminal and can still settle after `reconcile_unknown_attempt`). Same durable `reconcile_unknown_attempt`: identical replay returns the stored record, conflicting resolution returns `ReconciliationConflict`. Same atomic `try_claim_dispatch`: a claim map keyed by `RequestKey` (with its `ClaimPhase`) lets exactly one caller win `Acquired` in phase `Preparing`, and only when the owning run (by `ownership.run_id`) is `RunLifecycle::Active` — otherwise `RunNotDispatchable` — after the ownership check: a key already bound to a different `(run_id, stage, subject, input_revision)` fails with `KeyOwnershipMismatch` before any outcome, including `AlreadyCompleted`; losers get `AlreadyInFlight`, `AlreadyCompleted { attempt_id, output_artifacts }` (durable refs from the succeeded attempt), or `OutcomeUnknown` exactly as the SQLite store returns; expired `Preparing` claims are reclaimable, expired `Dispatched` claims read `OutcomeUnknown`; `record_attempt(&lease, ..)` is lease-fenced like `mark_dispatched` (stale lease: `ClaimConflict`, nothing persisted); `reserve_spend(&lease, NewSpendReservation { .. })` is lease-fenced the same way (active `Preparing` claim must still match `(lease.attempt_id, lease.lease_token)`, stale lease: `ClaimConflict`, nothing inserted) and derives `attempt_id`/`request_key`/`run_id`/`stage`/`subject` from the lease itself; `mark_dispatched` additionally confirms the active `Reserved` reservation matches `(lease.attempt_id, lease.ownership)`. `mark_dispatched` flips the phase atomically (re-verifying `lease.ownership.run_id` is still `Active`, else `RunNotDispatchable`) and `release_undispatched_claim` succeeds only in `Preparing` (else `ClaimConflict`) and atomically releases any `Reserved` reservation for `lease.attempt_id` to `Released` in the same step. `update_attempt` on `Succeeded` persists `output_artifacts` on the attempt record atomically with the success transition. `update_attempt(&lease, outcome)` is fenced the same way: it atomically verifies the stored active claim still belongs to `(lease.attempt_id, lease.lease_token)` and the attempt was not reconciled or superseded; a stale lease fails with `ClaimConflict` and mutates nothing (successor's claim and reconciled attempt intact). |
| `InMemoryArtifactStore` | `ArtifactStore` | Two maps, mirroring production: hash to shared immutable bytes, and `(ProjectId, ContentHash)` to `ArtifactGrant`. `put` hashes with a test-only hashing helper (dev-dependency, never in `slate-domain`), reuses existing bytes, and always records the caller's own grant. `read` and `grant` enforce the caller's grant only. No filesystem. |
| `RecordedRoleRunner<O>` | `RoleRunner<O>` | Map from `RequestKey` to a scripted outcome: `Validated` output plus usage, a repairable `SchemaRejected`, a rate limit, or `UnknownOutcome`. Runs `validate_scoped_request_with_store(&fake_store, &request)` (the helper loads the authoritative `RunRecord` from the fake store itself via `load_run(&request.run_id)` and checks its project directly — the fake accepts no caller-supplied record or scope — plus closed-`RoleInput` containment and `allowed_skill_refs` membership) before resolving any skill, returning, or recording anything, so unauthorized input, a cross-project context, or an unauthorized skill fails with `UnauthorizedContext`, resolves nothing, and records no dispatch. Captures every accepted `RoleRequest` for containment assertions. |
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
   dropped after `try_claim_dispatch`, `record_attempt`, `reserve_spend(&lease, ..)`,
   and `mark_dispatched`, before any outcome is recorded. Restart loads the
   checkpoint and reclaims or reconciles the same key. Assertions: A is not
   resubmitted (its fake call count stays 1). B is reconciled by `RequestKey`
   instead of blindly resubmitted. If B cannot be reconciled, the join
   publishes nothing. **Pre-dispatch variant:** the workflow is dropped
   after `try_claim_dispatch` (phase `Preparing`) but before
   `mark_dispatched`. Assertions: no provider call happened (count stays
   0 for B); recovery releases the undispatched claim with
   `release_undispatched_claim` or, after lease expiry, reclaims the key
   with no provider reconciliation; that release atomically moves B's
   `Reserved` reservation (if one was made) to `Released`, so no spend
   stays held; `release_undispatched_claim` on A's
   completed claim (or on B after `mark_dispatched`) fails with
   `ClaimConflict`.
2. **Unknown paid outcome.** The recorded runner returns `UnknownOutcome` for
   shot B. Assertions: the spend reservation is retained with state
   `UnknownOutcomeRetained` (non-terminal, still counted against caps).
   Cost is recorded as unknown, not zero. The run
   stops resumably. A second submission never happens (call count stays 1).
   **Reconciliation variant:** reconciliation then proves shot B never
   executed. Assertions: `reconcile_unknown_attempt` with
   `ConfirmedNotExecuted` permits a fresh retry claim; the retained
   reservation settles to `Released` via `settle_spend`; the retry reserves
   spend under its own new `AttemptId` and dispatches exactly once more.
   A `ConfirmedSuccess` variant instead makes later claims read
   `AlreadyCompleted { attempt_id, output_artifacts }` carrying the
   reconciled artifact refs and settles the retained reservation to
   `Settled`. A `ConfirmedFailed` variant with
   `actual_minor: Some(..)` (provider executed and charged) settles
   the retained reservation to `Settled { actual_minor }` at the
   confirmed charge — never `Released` to zero — while
   `actual_minor: None` settles it to `Released`; both permit a fresh
   retry claim under a new `AttemptId`. A crash-window variant
   records `AttemptOutcome::Succeeded` with verified
   `output_artifacts` through `update_attempt`, drops the workflow
   before `commit_checkpoint`, and asserts recovery reads
   `AlreadyCompleted.output_artifacts`, commits the checkpoint from
   those durable refs, dispatches nothing new (call count stays 1),
   and loses no output.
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
   attempt invokes zero tool handlers. **Unauthorized-input variant:** the
   test builds the closed `RoleInput::Outline` variant with another
   project's `project_id` (or with a `direction_refs` pin that is the
   forbidden project's artifact ref, absent from `allowed_refs`) and sends
   it through `RecordedRoleRunner`. There is no caller-defined input type
   to build instead: any attempt to add one does not compile against
   `RoleRequest`, whose `input` field is the sealed `RoleInput` enum.
   Assertions: the runner returns `Err(RoleRunnerError::UnauthorizedContext)`,
   its provider call count stays 0, no transcript is recorded, and no tool
   handler runs. This proves containment rejects unauthorized input refs
   themselves, not only clean requests that happen to omit the marker.
   **Unauthorized-skill variant:** the input is fully authorized, but
   `request.skill` is a pinned ref absent from
   `context.allowed_skill_refs`. Assertions:
   `validate_scoped_request_with_store(&store, &request)`
   fails with `Err(RoleRunnerError::UnauthorizedContext)` before any
   `SkillRegistry::resolve` call (the fake registry's resolve count stays
   0), the provider call count stays 0, no transcript is recorded, and no
   tool handler runs. **Cross-project variant:** the store holds
   Project B's run (loaded record: Project B's `run_id` and
   `project_id`), and the test sends a request whose `run_id` is
   Project B's run but whose `context.project_id` and
   `input.project_id` are Project A's, with A's pins in
   `context.allowed_refs` and A's skill in `context.allowed_skill_refs`
   — input and context agree with each other, so the old check alone
   would pass it. Assertions:
   `validate_scoped_request_with_store(&store, &request)` fails with
   `Err(RoleRunnerError::UnauthorizedContext)` (the helper loaded B's
   record itself and the context project does not match the loaded
   record's project), the fake registry's resolve count stays 0, the
   provider call count stays 0, no transcript is recorded, and no tool
   handler runs. The mirrored case (a `request.run_id` whose loaded
   record belongs to another project, or no record at all) fails the
   same way. **Forged-record variant:** the test fabricates evidence
   instead of relying on the store — a hand-built `RunRecord` (via the
   store-implementation-only `RunRecord::new`) pairing Project B's
   `run_id` with Project A's `project_id`. Assertions: the forged
   record is never consulted (validation still loads B's record from
   the store and fails exactly as above), and no scope can be built
   from it outside `slate-ports`: `RunScope` has no public constructor
   (only `pub(crate) RunScope::from_loaded_record` inside
   `slate-ports`), so workflow or adapter code attempting to forge a
   scope does not compile.
8. **Cancellation.** The fake tool waits. The test cancels. Assertions: no new
   call and no output appears after cancellation. Stop latency is recorded.
   **After-dispatch race variant:** the workflow claims, records,
   reserves, and marks dispatched; cancellation then commits before
   the fake provider completes. Assertions: the adapter observes the
   request's `CancellationToken` and stops locally, the outcome is
   recorded `UnknownOutcome` with spend retained
   `UnknownOutcomeRetained` (never recorded as remotely cancelled —
   neither the token, nor future drop, nor a timeout establishes
   that), no resubmission happens until reconciliation, and a
   reconciliation proving non-execution then permits one retry under
   a new `AttemptId` and fresh `reservation_id`.
   **Ownership variant:** a second caller presents the same
   `RequestKey` under a different `(run_id, stage, subject,
   input_revision)`. Assertions: `try_claim_dispatch` fails with
   `KeyOwnershipMismatch` before `AlreadyCompleted` is returned even
   after the owner succeeded, no attempt is recorded for the
   mismatched identity, and the provider call count is unchanged.
   **Reservation-alias variant:** a retry reuses a prior attempt's
   `reservation_id` under a new `attempt_id`. Assertions:
   `reserve_spend(&lease, NewSpendReservation { .. })` fails with
   `ReservationConflict`, inserts nothing, and `mark_dispatched` for
   that retry fails until it reserves under a fresh `reservation_id`.
   **Stale-lease reserve variant:** worker 1's `Preparing` claim expires
   and worker 2 reclaims it; worker 1 then calls
   `reserve_spend(&stale_lease, ..)`. Assertions: it fails with
   `ClaimConflict`, inserts no reservation, and holds no spend against
   the caps; worker 2's `reserve_spend(&lease_b, ..)` derives ownership
   from `lease_b` alone and succeeds. **Cancelled-before-commit
   variant:** cancellation commits (`transition_run_lifecycle` to
   `Cancelled`) after the adapter finished but before
   `update_attempt`/`commit_checkpoint`. Assertions: `update_attempt`
   records the factual outcome for cost and audit, `commit_checkpoint`
   fails with `RunNotDispatchable`, and no stage output is published.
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
12. **Concurrent deliveries dispatch once.** Two workflow deliveries race the
    same `RequestKey` with distinct `AttemptId`s and no prior attempt.
    Assertions: exactly one `try_claim_dispatch` returns `Acquired`; the
    other returns `AlreadyInFlight`, records no attempt, and never reaches
    the adapter. The fake provider call count stays 1.
13. **Concurrent recovery dispatches once.** Worker 1 claims a `RequestKey`,
    marks it dispatched, calls the provider, then crashes before recording
    an outcome. Worker 2 (and a simultaneous retry of worker 1's delivery)
    recovers and claims the same key. Assertions: while the lease is live
    the claimants get `AlreadyInFlight`; after the `Dispatched` lease
    expires with no outcome they get `OutcomeUnknown` and reconcile instead
    of dispatching; `release_undispatched_claim` on that claim fails with
    `ClaimConflict`. The provider call count stays 1 throughout, and a
    redispatch happens only if reconciliation proves the first call never
    dispatched. **Preparing-expiry variant:** worker 1 crashes after
    claiming but before `mark_dispatched`. Assertions: after its
    `Preparing` lease expires, worker 2 reclaims the key with a fresh
    `Acquired` lease (strictly greater `lease_token`) and no provider
    reconciliation; worker 1's fenced lease then fails
    `reserve_spend(&stale_lease, ..)` (inserting no reservation),
    `mark_dispatched`, `release_undispatched_claim`, and `update_attempt` with
    `ClaimConflict` and never reaches the provider (call count stays 0
    until worker 2 dispatches).
14. **Late attempt callback cannot clear a successor's claim.** Worker A
    claims a `RequestKey` (lease token `t1`), records its attempt,
    reserves spend, marks it dispatched, and calls the provider, then
    crashes (or stalls past its lease) before recording any outcome;
    after the `Dispatched` lease expires the key reads
    `OutcomeUnknown`. Reconciliation proves A's call never executed
    (`reconcile_unknown_attempt` with `ConfirmedNotExecuted`), A's spend
    reservation settles to `Released`, and the claim clears. Worker B
    then takes over: fresh `Acquired` lease (token `t2 > t1`, new
    `AttemptId`), records its attempt, reserves spend via
    `reserve_spend(&lease_b, NewSpendReservation { .. })` under its own
    `AttemptId` (ownership derived from `lease_b`), marks dispatched,
    and calls the provider — after the guard asserts the request
    carries `lease_b`'s `(run_id, request_key)` and ownership identity.
    Only now
    does A's late callback arrive: `update_attempt(&lease_a,
    AttemptOutcome::Succeeded { provider_job_id: Some(..), output_artifacts: vec![..] })`.
    Assertions: the stale update fails with
    `Err(RunStoreError::ClaimConflict)` (stored active claim belongs to
    `(attempt_b, t2)`, and `attempt_a` is already reconciled); B's
    active claim is intact (a concurrent claim still reads
    `AlreadyInFlight` under B, and B can still record its own outcome
    through `update_attempt(&lease_b, ..)`); A's reconciled state is
    unchanged (the `ConfirmedNotExecuted` reconciliation record and
    A's attempt row stand; no success was written over them); and the
    provider call count stays 2 (A's original call plus B's). The same
    stale callback arriving after reconciliation but before B's
    takeover likewise fails with `ClaimConflict` and re-clears nothing.

### 11.5 Contract tests shared by fake and real stores

The same `RunStore` and `ArtifactStore` test cases run against
`InMemoryRunStore` in workflow tests and against the SQLite and filesystem
implementations in `slate-storage` tests. One trait, two implementations, one
behaviour specification. Cases cover: CAS conflict, idempotent reserve
per `attempt_id` under both `UNIQUE(attempt_id)` and
`UNIQUE(reservation_id)` (retry under a new `AttemptId` gets a fresh
reservation under its own fresh id; a `reservation_id` owned by a
different attempt, or a second id for the same attempt, fails with
`ReservationConflict` and inserts nothing; lease-fenced
`reserve_spend(&lease, ..)` derives ownership from the verified active
`Preparing` lease and a stale lease fails with `ClaimConflict`
inserting nothing; `mark_dispatched` without an active reservation
matching `(lease.attempt_id, lease.ownership)` fails; lifecycle CAS
(`transition_run_lifecycle` persists `ResumableStop`, `Cancelled`,
`OverageLatched`, `Succeeded`, and resume to `Active`; stale revision
fails with `Conflict`) and the `commit_checkpoint` gate (a `Cancelled`
run fails with `RunNotDispatchable` and publishes nothing, while
`update_attempt` still records the factual dispatched outcome)), key-ownership binding
(`try_claim_dispatch` under a different `(run_id, stage, subject,
input_revision)` for an owned key fails with `KeyOwnershipMismatch`
before `AlreadyCompleted` or any other outcome; lease-fenced
`record_attempt(&lease, ..)` persists no attempt for a stale lease),
idempotent settlement (exact replay returns the stored record
with no second delta; conflicting terminal settlement returns
`SettlementConflict`; settlement from non-terminal
`UnknownOutcomeRetained` to `Settled` or `Released` after reconciliation),
durable reconciliation (identical replay returns the stored record;
conflicting resolution returns `ReconciliationConflict`;
`ConfirmedSuccess` reads `AlreadyCompleted` with its refs as
`output_artifacts`, `ConfirmedNotExecuted` and
`ConfirmedFailed` permit a fresh claim, and `ConfirmedFailed` with
`actual_minor: Some(..)` settles the retained reservation to
`Settled` at that charge instead of `Released`), succeed-then-crash
recovery (`update_attempt(Succeeded)` persists `output_artifacts`
atomically on the attempt record; a claim after dropping before
`commit_checkpoint` reads `AlreadyCompleted` with those durable refs
and redispatches nothing), terminal-run gate (`try_claim_dispatch`
and `mark_dispatched` on a `Succeeded`, `Cancelled`,
`ResumableStop`, or `OverageLatched` run fail with
`RunNotDispatchable` and grant no dispatch), undispatched release
(`release_undispatched_claim` in `Preparing` atomically releases the
claim and any `Reserved` reservation for the attempt to `Released`),
atomic dispatch claim (concurrent claimants,
exactly one `Acquired`; `mark_dispatched` flips `Preparing` to
`Dispatched` exactly once; `release_undispatched_claim` succeeds only in
`Preparing` and fails with `ClaimConflict` once `Dispatched`; expired
`Preparing` claims reclaimable, expired `Dispatched` claims read
`OutcomeUnknown`; fenced `update_attempt(&lease, outcome)` — the current
holder's `(attempt_id, lease_token)` records its outcome and clears only
its own claim, while a stale lease (released, reclaimed, superseded, or
already reconciled) fails with `ClaimConflict` and mutates nothing,
leaving the successor's active claim and the reconciled attempt intact),
idempotent put, hash verification, cross-project read denial, checkpoint
visibility after a simulated restart (drop and reopen the SQLite file), and
the shared-blob case: Project A puts bytes, Project B puts identical bytes
and reads them back through B's own grant, a project with no grant is denied,
and neither project's `grant()` ever returns the other project's row.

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



