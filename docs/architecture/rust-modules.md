# Rust module boundaries

**Status: proposal under SLA-29.** The product rules in
[foundations.md](../foundations.md) are the v0.1 baseline. This document records the
proposed Cargo workspace, the dependency rules, and the local-first deployment shape.
It does not report software runs. Compiling-ready trait signatures live in
[ports-and-contracts.md](./ports-and-contracts.md).

## 1. Principles

Slate is one modular Rust application on one machine. AI makes creative decisions.
Rust enforces correctness, state, permissions, budgets, and recovery. So the code
splits into a pure domain core, port traits, workflow orchestration, and adapters
at the edges. Dependencies point inward only. Adapters depend on ports. Ports
depend on the domain. Nothing in the core knows about SQLite, Blender, FFmpeg,
a model provider, or the network.

The entry point uses Laravel Rust `0.3.0` with the `database-sqlite` feature.
That pin is the starting point for the SLA-35 spike. It is not a production lock-in.
The domain, ports, and workflow crates must compile and test with no Laravel Rust,
no database, and no network. If the framework trial fails, only the app crate and
the agent adapter change. The core does not change.

## 2. Workspace layout

```text
Cargo.toml                     workspace manifest, one version pin set
crates/
  slate-domain/                pure types and rules, zero framework/DB/network deps
    src/lib.rs
    src/identity.rs            ids, pinned revisions, content hashes
    src/time.rs                FrameRange [start, end), fps, duration limits
    src/project.rs             project, short, run, artifact value types
    src/continuity.rs          beat coverage, speaker, prop-state rules
    src/permissions.rs         tool allowlists, default-deny checks
    src/spend.rs               spend reservations and settlement states
    src/publication.rs         validation and publish gates
  slate-ports/                 port traits and error/result contracts
    src/lib.rs
    src/run_store.rs
    src/artifact_store.rs
    src/role_runner.rs
    src/renderer.rs
    src/sound.rs
    src/encoder.rs
    src/skill_registry.rs
  slate-workflow/              stage orchestration and recovery
    src/lib.rs
    src/orchestrator.rs        run loop, split and join
    src/checkpoint.rs          checkpoint transitions
    src/reconcile.rs           idempotency and unknown-outcome recovery
  slate-storage/               SQLite + local content-addressed store
    src/lib.rs
    src/run_store.rs           SQLite implementation of RunStore
    src/artifact_store.rs      filesystem implementation of ArtifactStore
    src/skills.rs              filesystem skill registry, if not in-process data
  slate-agents/                RoleRunner adapter + skill loading/policy
    src/lib.rs
    src/role_runner.rs         ADK-Rust first, Rig behind the same port
    src/skill_loader.rs        loads and validates pinned skill packages
    src/policy.rs              default-deny tool and context enforcement
  slate-media/                 bounded child-process media adapters
    src/lib.rs
    src/renderer.rs            Blender headless
    src/sound.rs               local TTS / cached clips / mix
    src/encoder.rs             FFmpeg encode + decoded verification
app/                           Laravel Rust entry point (binary crate)
  Cargo.toml                   laravel-rust 0.3.0, features = ["database-sqlite"]
  src/main.rs                  CLI / non-interactive runner wiring only
  src/config.rs                config loading
  src/wiring.rs                dependency injection (the only place adapters meet)
```

The binary crate is named `slate-app` in the workspace members list. Its directory
is `app/` at the repository root, per the SLA-29 brief. It is the only crate that
depends on Laravel Rust.

## 3. Crate responsibilities and allowed dependencies

Arrows in this document mean "depends on", not execution order. "Internal deps"
means other Slate crates. External utility crates (for example `serde` for skill
package data in `slate-agents`) are allowed only where the table says so. They
must never appear in `slate-domain`.

| Crate | Owns | Internal deps | Must not contain |
| -- | -- | -- | -- |
| `slate-domain` | Identities, revisions, `FrameRange [start, end)`, continuity rules, permission checks, spend reservations, publication and validation rules | none | Framework, DB, network, subprocess, filesystem, clock, random |
| `slate-ports` | Port traits and typed error/result contracts for every external capability | `slate-domain` only | Adapter code, I/O, framework types |
| `slate-workflow` | Stage orchestration, checkpoint transitions, split/join recovery, idempotency reconciliation | `slate-domain`, `slate-ports` | SQLite, Blender, FFmpeg, provider clients, Laravel Rust types |
| `slate-storage` | SQLite run/directory store, local immutable content-addressed artifact store | `slate-domain`, `slate-ports` (+ SQLite driver) | Workflow decisions, render or model logic |
| `slate-agents` | Production `RoleRunner` adapter, skill loader/validator, policy enforcement | `slate-domain`, `slate-ports` (+ one agent framework behind a feature) | Workflow state, DB writes, media processes |
| `slate-media` | Bounded child-process adapters: Blender, sound/TTS/mix, FFmpeg encode and verification | `slate-domain`, `slate-ports` | Creative decisions, run-state decisions, unbounded process spawning |
| `slate-app` (`app/`) | Laravel Rust entry point, CLI/non-interactive runner wiring, config loading, dependency injection | all of the above (+ `laravel-rust` `database-sqlite`) | Domain rules, port implementations, business logic |

### `slate-domain`: the pure core

`slate-domain` holds all rules that decide what is valid. It therefore has zero
framework, database, network, subprocess, filesystem, clock, and random
dependencies. Time is integer frames. Money is integer minor units
(`MinorUnits`: `amount_minor`, `actual_minor`, and `settled_minor` in
ISO 4217 currency minor units, for example USD cents with exponent 2)
in a spend reservation. Identity is typed: `ProjectId`, `ShortId`, `RunId`, `Revision`,
`ContentHash`, `BeatId`, `SpeakerId`, `RequestKey`. A frame range is
`[start, end)` and `end` is exclusive. The last displayed frame is `end - 1`.
At 24 fps, `[0, 7200)` is 300 seconds and passes. `[0, 7201)` fails. Duration,
coverage, gap, overlap, unknown-speaker, permission, spend, and publication
checks are pure functions on these types. A unit test needs no fixture file, no
database, and no process. It constructs values and asserts a result.

### `slate-ports`: contracts only

`slate-ports` defines traits and the typed values they exchange. It depends only
on `slate-domain` internally. It contains no implementation. A second, fake
implementation of every trait must be possible without touching production code.
That is what makes offline recovery tests possible. See
[ports-and-contracts.md](./ports-and-contracts.md) for the signatures.

### `slate-workflow`: orchestration over ports

`slate-workflow` owns the run loop. It loads a run, finds the next stage,
then dispatches in exactly this order: atomically claims dispatch for
the `RequestKey` (`try_claim_dispatch`: exactly one delivery or
recovering worker wins, in phase `Preparing`), records attempt intent
durably (`record_attempt(&lease, ..)`), reserves spend keyed by that `attempt_id`
(`reserve_spend(&lease, NewSpendReservation { reservation_id, currency, amount_minor })`:
lease-fenced, the store derives `attempt_id`, `request_key`, `run_id`,
`stage`, and `subject` from the verified active `Preparing` lease and a
stale lease fails with `ClaimConflict` inserting nothing, so reclaimed
leases orphan no spend), asserts the adapter request binding
(`validate_request_bound_to_lease`: the request's `(run_id, request_key)`
and stage/subject/input revision where carried must equal
`lease.ownership`/`lease.request_key`) BEFORE `mark_dispatched`, while
still `Preparing`, for every adapter (`RoleRunner`, `Renderer`,
`SoundEngine`, `VideoEncoder`) — a mismatch fails closed with zero
adapter calls, never transitions the claim to `Dispatched`, and
releases the undispatched claim and spend with
`release_undispatched_claim` (a still-`Preparing` claim can instead be
safely reclaimed after lease expiry, with no reconciliation) — then
atomically marks the claim `Dispatched` (`mark_dispatched`, which
verifies an active `Reserved` reservation matching
`(lease.attempt_id, lease.ownership)`) immediately before the external
adapter call, validates the result with domain rules, and
commits the checkpoint with optimistic concurrency. Lifecycle changes
persist only through `RunStore::transition_run_lifecycle` (CAS on the
run revision: `ResumableStop`, `Cancelled`, `OverageLatched`,
`Succeeded`, and resume to `Active`), and `commit_checkpoint` enforces
`RunLifecycle::Active` atomically: if cancellation landed after
dispatch, `update_attempt` still records the factual dispatched
outcome for cost and audit accuracy, but a `Cancelled` run never
publishes stage outputs. Both
`try_claim_dispatch` and `mark_dispatched` are gated by the run
lifecycle inside `RunStore`: the claim verifies, using
`ownership.run_id` for the run owning the key, and `mark_dispatched` re-verifies,
using `lease.ownership.run_id`, that the owning `RunRecord` is
`RunLifecycle::Active`. A run that is `Succeeded`, `Cancelled`,
`ResumableStop`, or `OverageLatched` fails closed at claim time and
again at dispatch time with
`RunStoreError::RunNotDispatchable { run_id, state }` — no claim is
granted to a terminal, paused, or cancelled run, and no adapter call
follows a failed dispatch gate. That gate is atomic only against
already-committed lifecycle state: a cancellation committed after
`mark_dispatched` races the remote call, a database commit is never
atomic with a remote HTTP/provider call, and neither the request's
run-scoped `CancellationToken`, nor future drop, nor a timeout
establishes that remote work was cancelled — such attempts record
`UnknownOutcome` and reconcile before resubmission. On success the holder records the
outcome with verified `output_artifacts`, which the store persists
durably on the `AttemptRecord` atomically with the `Succeeded`
transition; a crash between that update and `commit_checkpoint`
recovers through `DispatchClaim::AlreadyCompleted` carrying those
durable refs, finishes the checkpoint commit from them, and never
redispatches. On recovery, when a claim was aborted or expired in
`Preparing` before dispatch, `release_undispatched_claim` atomically
releases both the claim and any `Reserved` reservation for
`lease.attempt_id` to `Released` in the same transaction (expired
`Preparing` reclaim does the same for the predecessor), so no held
spend is orphaned against caps, and a retry under a new `AttemptId`
reserves fresh.
Split creates independent shot subjects. Join publishes only when every expected
subject revision exists. On recovery it reconciles unknown paid outcomes by
request key before any resubmission. It depends only on `slate-domain` and
`slate-ports`, so it runs in tests against in-memory fakes.

### `slate-storage`: SQLite metadata, local blobs

`slate-storage` implements `RunStore` on SQLite and `ArtifactStore` on the local
filesystem. The run store persists runs, directory revisions, checkpoints,
attempts, and spend reservations. Writers use compare-and-swap on an expected
revision, so a stale writer gets a conflict instead of overwriting newer state.
`transition_run_lifecycle` persists lifecycle changes (`ResumableStop`,
`Cancelled`, `OverageLatched`, `Succeeded`, and resume to `Active`) under
that same CAS, and `commit_checkpoint` enforces `RunLifecycle::Active`
atomically in its transaction, so a `Cancelled` run never publishes.
Dispatch claims sit in the same store: one row per `RequestKey` under a unique
constraint (including its `ClaimPhase`), won by exactly one caller through a
transactional compare-and-swap, so concurrent deliveries and concurrent recovery
cannot both dispatch paid work. The dispatch sequence is identical in
both documents: `try_claim_dispatch` (`Preparing`, with the immutable
`RequestOwnership` binding the key to its first claimant's
`(run_id, stage, subject, input_revision)`; a different identity fails
with `KeyOwnershipMismatch` before any claim outcome) -> `record_attempt(&lease, ..)`
(durable attempt intent) -> `reserve_spend(&lease, NewSpendReservation { .. })`
(lease-fenced against the active `Preparing` claim; `attempt_id`,
`request_key`, `run_id`, `stage`, and `subject` derived from the lease,
stale lease `ClaimConflict` with nothing inserted) ->
`validate_request_bound_to_lease` (dispatch guard asserts the request's
`(run_id, request_key)` and stage/subject/input revision where carried
equals the lease — BEFORE `mark_dispatched`, while still `Preparing`;
a mismatch releases the undispatched claim and spend, never transitions
to `Dispatched`, and dispatches nothing) -> `mark_dispatched` (verifies
an active `Reserved` reservation matching `(lease.attempt_id,
lease.ownership)`) -> external adapter call. `try_claim_dispatch` and `mark_dispatched` each atomically
verify inside the store that the owning run (`ownership.run_id` at
claim time, `lease.ownership.run_id` at dispatch time) is
`RunLifecycle::Active`, failing closed with
`RunStoreError::RunNotDispatchable { run_id, state }` for `Succeeded`,
`Cancelled`, `ResumableStop`, or `OverageLatched` runs.
`mark_dispatched` flips `Preparing` to
`Dispatched` atomically right before dispatch; `release_undispatched_claim`
succeeds only while still `Preparing`, and in that same transaction
atomically transitions any `Reserved` reservation for
`lease.attempt_id` to `Released` (expired `Preparing` reclaim does
the same for the predecessor), so a pre-dispatch failure never leaves
spend held. A succeeded attempt's verified `output_artifacts` are
persisted on the `AttemptRecord` atomically with the `Succeeded`
transition and returned on `DispatchClaim::AlreadyCompleted`, so
recovery finishes `commit_checkpoint` from the durable refs.
Spend reservations are keyed per
`AttemptId` under both `UNIQUE(attempt_id)` and
`UNIQUE(reservation_id)` — a reservation id owned by another attempt
fails with `ReservationConflict`, so retry spend never aliases a
prior attempt (each retry reserves fresh under its own ids;
`mark_dispatched` requires an active `Reserved` reservation matching
`(lease.attempt_id, lease.ownership)` for the attempt), unknown outcomes are resolved durably through
`reconcile_unknown_attempt` (which atomically binds `(key, attempt_id)`:
the stored attempt must belong to `key` and still be `Dispatched`/
`UnknownOutcome`, else `ReconciliationConflict`), and spend settlement
is an idempotent transition by `ReservationId` whose only terminal
states are `Settled` and `Released` (`UnknownOutcomeRetained` stays
held and countable until reconciliation settles it; exact replay
returns the stored record, conflicting replay fails; `Released` while
the owning attempt is still `Dispatched` fails with
`SettlementConflict` — permitted only after `Preparing` release or
`ConfirmedNotExecuted` — and an over-reserved or over-cap `Settled`
charge atomically latches the run to `OverageLatched`), so retries
after timeouts apply no delta twice.
The artifact store writes bytes to a temporary file, hashes them, verifies the
hash, fsyncs, and renames into a content-addressed immutable path. It never
overwrites an existing blob and exposes no delete operation. Blob bytes are
keyed by content hash alone and shared across projects, while provenance lives
in a separate grant table keyed by `(ProjectId, ContentHash)`: a second project
writing identical bytes reuses the blob and records its own grant, without
touching or exposing the first project's row. Reads happen only by authorized
reference against the caller's own grant, not by scanning a directory.

### `slate-agents`: framework behind the port

`slate-agents` implements `RoleRunner`. The agent framework (ADK-Rust first, Rig
as comparison, per foundations section 3) is a dependency of this crate only,
behind a Cargo feature such as `adk-rust` or `rig`. Framework types must not leak
into `slate-ports` or `slate-workflow` signatures. The adapter sends only scoped
context: pinned references the role may see, nothing else. Role input is the
closed `RoleInput` enum (structured variants with explicit pins, no raw caller
bytes, no caller-implementable input trait). Before resolving the skill or
dispatching, the workflow/adapter calls
`validate_scoped_request_with_store(&run_store, &request)`, which loads
the authoritative run record from `RunStore` itself
(`RunStore::load_run(&request.run_id)`), builds the `RunScope`
internally from that loaded record, and checks the record's project
directly — no caller-supplied `RunRecord` or `RunScope` is ever
accepted (`RunScope` has no public constructor — only the
`pub(crate)` `RunScope::from_loaded_record` inside `slate-ports`; a
forged record proves nothing because the helper never looks at one):
`request.run_id` must equal the loaded record's `run_id` and
`request.context.project_id` must equal the loaded record's
`project_id`, the
input project must equal the context project, every referenced pin must
be in `allowed_refs`, and `request.skill` must appear in
`allowed_skill_refs`, failing closed with `UnauthorizedContext` so
unauthorized cross-project data cannot ride inside the input, one
project's context cannot ride on another project's run, and no skill
bypasses the scoped directory authorization. It enforces a
default-deny tool allowlist. A skill cannot grant itself tools. The skill loader
in this crate loads a pinned skill package, checks its contract version and
capabilities against run policy, and rejects invalid packages without falling
back to unvalidated instructions. Which framework wins is decided by the SLA-32
trial on identical fake transcripts. `slate-workflow` does not care which wins.

### `slate-media`: bounded child processes

`slate-media` implements `Renderer`, `SoundEngine`, and `VideoEncoder`. Each
adapter runs a named external binary (Blender headless, a local TTS/mix tool,
FFmpeg) as a bounded child process in a per-run directory. Bounded means: fixed
argument list built in Rust (never a shell string from model output), a timeout,
a CPU/memory limit where the platform allows it, captured stdout/stderr capped
in size, and a non-zero exit mapped to a typed diagnostic. The renderer receives
validated declarative scene data only. It never receives a model-authored
executable script. The encoder adapter also decodes the finished MP4 and returns
decoded metadata. The planned length alone never proves a film is valid.

### `slate-app`: wiring only

`app/` is the Laravel Rust binary. It parses CLI/non-interactive arguments,
loads config, constructs the SQLite store, the artifact store, the agent adapter,
and the media adapters, and injects them into `slate-workflow`. It contains no
domain rules and no port implementations. In Phase 1 the CLI runner drives the
workflow in-process. Laravel Rust durable workflow/queue execution is adopted
only after SLA-41 proves a two-shot split and join on the intended backend. If
adopted, a worker process hosts the same `slate-workflow` code behind the same
ports. The offline application does not depend on that decision.

## 4. Dependency diagram

Arrows mean "depends on". Every arrow points inward toward `slate-domain`.
No path leads back out. The graph is acyclic by construction.

```mermaid
flowchart TD
    App[slate-app: Laravel Rust entry, CLI, config, wiring]
    W[slate-workflow: orchestration, checkpoints, recovery]
    P[slate-ports: port traits and contracts]
    D[slate-domain: pure types and rules]
    S[slate-storage: SQLite run store, local artifact store]
    A[slate-agents: RoleRunner adapter, skill loader, policy]
    M[slate-media: Blender, sound/TTS/mix, FFmpeg adapters]

    App --> W
    App --> S
    App --> A
    App --> M
    W --> P
    W --> D
    S --> P
    A --> P
    M --> P
    P --> D
```

Read the diagram as a build order as well as a boundary proof. `slate-domain`
builds first and knows nothing. `slate-ports` builds next. `slate-workflow`,
`slate-storage`, `slate-agents`, and `slate-media` build in parallel against the
ports. Only `slate-app` sees the whole graph. There is no arrow from
`slate-workflow` to any adapter, and no arrow from `slate-ports` to any adapter.
Adapters satisfy ports; the workflow never names a concrete adapter type.

## 5. Dependency rules and enforcement

1. `slate-domain` has no internal dependencies and no external dependencies
   beyond `std`. This is the strictest rule in the workspace.
2. `slate-ports` depends internally only on `slate-domain`. It has no I/O.
3. `slate-workflow` depends internally only on `slate-domain` and `slate-ports`.
4. `slate-storage`, `slate-agents`, and `slate-media` depend internally only on
   `slate-domain` and `slate-ports`. Each implements ports. None depends on
   another adapter crate. Storage must not call the renderer. Agents must not
   write the run store directly. Media must not decide creative content.
5. Only `slate-app` depends on all crates and on Laravel Rust.
6. Only `slate-agents` depends on an agent framework crate (ADK-Rust or Rig),
   behind a feature flag. Only `slate-storage` depends on a SQLite driver.
   Only `slate-app` enables `laravel-rust` with `database-sqlite`.
7. Test fakes live in test code (`#[cfg(test)]`, `tests/`, or dev-dependencies).
   The recorded-transcript runner is the one exception: `slate-app` may wire it
   only for `RunMode::Offline` rehearsal (section 8), never for live dispatch.

Enforcement is mechanical, not by convention alone:

- `cargo tree -p slate-domain` must show no framework, database, network, or
  process crate. A CI check fails the build if a forbidden dependency appears.
- The workspace manifest lists internal dependencies explicitly. Adding an
  internal edge that points outward (for example domain becoming dependent on
  ports) is a review-blocking change.
- `cargo test -p slate-domain -p slate-workflow --offline` must pass with no
  credentials, no binaries, and no network. See the testing section in
  [ports-and-contracts.md](./ports-and-contracts.md#11-offline--fake-provider-testing-strategy).

## 6. Development orchestration stays outside production

The development orchestrator is not part of the production workspace or binary.
Issue pickup, development skill authoring, and worker job handling (foundations
section 3: Neon, GPT Astra, Muse Ember as configurable preferences) run in
separate tooling with separate credentials. No development-orchestrator crate
exists in `crates/`. No production crate imports one. No production binary can
pick up development issues, and no development tool runs inside a creator run.
The boundary is a directory boundary and a dependency boundary at once. This
keeps unattended creator runs free of development credentials and keeps
development tooling free of production run state.

## 7. Local-first deployment decision

**Decision: Phase 1 rehearsal runs on a single machine.** Metadata lives in
SQLite. Media lives as local immutable content-addressed blobs. Blender and
FFmpeg run as bounded child processes in per-run directories. Live model
services are external only when enabled. No Redis, S3, web UI, or render farm
is required for Phase 1.

| Component | Runs as | Why |
| -- | -- | -- |
| `slate-domain`, `slate-ports`, `slate-workflow` | In-process (compiled into the binary) | Pure logic and orchestration. Needs no isolation. Must test offline with fakes. |
| `slate-app` CLI / non-interactive runner | In-process entry point | One operator starts one run. No server, no queue required for Phase 1. |
| SQLite run/directory store | In-process library, local database file | Single-machine metadata with transactions and optimistic concurrency. No separate database server. |
| Content-addressed artifact store | In-process code, local filesystem | Immutable verified blobs by hash. Local disk is enough for one machine. No object storage service. |
| `RoleRunner` adapter (`slate-agents`) | In-process client; model provider is external only when enabled | The adapter is small Rust code. The paid model call leaves the machine only by config. Offline runs use recorded transcripts instead. |
| Skill registry / loader | In-process; pinned local skill packages | Packages are data files resolved by exact pinned revision. No service needed. |
| Blender renderer (`slate-media`) | Separate OS child process, per-run directory | Blender can crash, leak, or run long. Process isolation bounds it. Timeout and limits apply per render. |
| Sound / local TTS and mix (`slate-media`) | Separate OS child process when a local binary is used; recorded clips in-process data when offline | Local TTS is an external binary with its own limits. Recorded voice/effects are fixture files for the offline baseline. |
| FFmpeg encoder + decoder (`slate-media`) | Separate OS child processes, per-run directory | Encoding is CPU-heavy and long-running. Decode verification is a second bounded invocation, so planned length never stands in for proof. |
| Laravel Rust durable workflow/queue | Not required in Phase 1; separate worker process only if SLA-41 adopts it | The CLI runner drives the workflow directly. Any future queue/worker sits behind the same ports and never enters the domain. |
| Redis, S3/object storage, web UI, render farm | Not present in Phase 1 | None is needed to prove one film on one machine. Adding one later is an adapter change behind a port, not a core change. |
| Development orchestrator | Outside the production binary entirely | Separate tooling, separate credentials, separate state. See section 6. |

Two consequences follow. First, a crash in Blender or FFmpeg cannot corrupt run
state. The child dies, the adapter returns a typed diagnostic, and the workflow
keeps its last durable checkpoint. Second, every expensive or external action
(modeled run, render, encode) has a named process or service boundary where
timeout, budget, and idempotency controls apply. Cheap validation stays
in-process in `slate-domain`, where it costs no process spawn and needs no
credential.

## 8. Wiring sketch

Only `slate-app` performs dependency injection. The sketch below is illustrative
wiring, not the final API. Final signatures are in
[ports-and-contracts.md](./ports-and-contracts.md).

```rust
// app/src/wiring.rs — the only place concrete adapters meet the workflow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunMode { Offline, LiveCapped }

let run_store = SqliteRunStore::open(&config.database_path)?;
let artifacts = LocalArtifactStore::new(&config.artifact_dir)?;
let skills = FilesystemSkillRegistry::new(&config.skills_dir)?;

// Branch on run mode. Offline rehearsal wires recorded-transcript and
// recorded/fake adapters and never reads live provider credentials.
// LiveCapped is the only path that requires a live provider credential.
let roles = match config.run_mode {
    RunMode::Offline => RecordedRoleRunner::new(skills.clone(), /* transcripts */ &config.transcripts_dir)?,
    RunMode::LiveCapped => AdkRoleRunner::new(
        skills.clone(), config.model_profiles.clone(), config.require_provider_credentials()?,
    )?,
};
let renderer = match config.run_mode {
    RunMode::Offline if config.use_recorded_media => RecordedRenderer::new(&config.recorded_media_dir)?,
    _ => BlenderRenderer::new(config.blender_binary.clone())?,
};
let sound = match config.run_mode {
    RunMode::Offline if config.use_recorded_media => RecordedSoundEngine::new(&config.recorded_media_dir)?,
    _ => LocalSoundEngine::new(config.sound_binary.clone())?,
};
let encoder = match config.run_mode {
    RunMode::Offline if config.use_recorded_media => RecordedVideoEncoder::new(&config.recorded_media_dir)?,
    _ => FfmpegEncoder::new(config.ffmpeg_binary.clone())?,
};

let services = WorkflowServices {
    run_store: &run_store,
    artifacts: &artifacts,
    roles: &roles,
    renderer: &renderer,
    sound: &sound,
    encoder: &encoder,
    skills: &skills,
};
slate_workflow::run_once(&services, &run_request)?;
```

Wiring branches on run mode (`RunMode::Offline` vs `RunMode::LiveCapped`)
before constructing any provider-backed adapter. In offline mode it wires the
recorded-transcript `RoleRunner` (and recorded or fake media when configured)
and never requires live model credentials, so a no-credential rehearsal reaches
`run_once` with provider keys unset. Live provider credentials are required only
when live mode is explicitly enabled (`LiveCapped`); then they are checked at
wiring time, before any paid dispatch. A missing binary likewise fails at wiring
time only for the adapter actually selected for the chosen mode: a missing
Blender or FFmpeg path must not block an offline recorded-media run. Config
supplies paths, binary locations, model profiles, and budgets. Config never
supplies domain rules.

## 9. Related work

- Product baseline: [foundations.md](../foundations.md) sections 1-2.
- Trait signatures and offline testing: [ports-and-contracts.md](./ports-and-contracts.md).
- Workspace bootstrap: SLA-35.
- Agent framework trial (ADK-Rust vs Rig): SLA-32.
- Workflow split/join and offline recovery proof: SLA-41, SLA-71. One real film: SLA-86.

