# ADR: Laravel Rust workflow recovery for local execution (SLA-41)

Status: accepted for the local MVP. Prototype:
[`benchmarks/workflow-recovery/`](../../benchmarks/workflow-recovery/).
Every behavioral claim below was observed in the seven tests in
`benchmarks/workflow-recovery/tests/recovery.rs`; anything not exercised is
marked as inspected or deferred.

## Decision

Use **Laravel Rust 0.3.0 with the database workflow store on local SQLite**
as the execution backend for single-node local runs. Defer Redis, SQS, and
Temporal until a multi-node or hosted deployment is demonstrated. The one
gap the prototype demonstrates — duplicate external effects in the crash
window — is not fixed by any alternative broker (at-least-once redelivery
and replay are generic), so it stays an application-level safeguard under
every backend considered.

## What was inspected (exact versions)

All crates are `0.3.0`, read from the local registry cache:

- `laravel-rust` (facade, `default-features = false`,
  `features = ["database-sqlite"]`, exact `=0.3.0` pin) — the only direct
  dependency.
- `laravel-rust-workflow` — durable workflows: `#[workflow]` on a
  `Queueable` struct, `Run::step` with `tries`/`backoff`, journaled step
  results, lease-fenced claims, `PendingStart::unique`, `workflow:recover`.
- `laravel-rust-queue` — jobs, `sync` and `database` queue drivers, worker
  reserve/release/delete settlement.
- `laravel-rust-database-macros` — `laravel::workflow::tables!()` creates
  the five store tables (`workflow_runs`, `workflow_steps`,
  `workflow_waits`, `workflow_resumes`, `workflow_attributes`).

Facade surface findings that shaped the harness: the database/memory
stores are crate-private (reachable only through `WORKFLOW_STORE`
configuration), and `workflow::advance` is not re-exported by the facade,
so recovery is driven through the public `workflow:recover` command. Both
are workable; neither blocks adoption.

## Required backend services (observed)

One local SQLite file (`sqlite://…?mode=rwc`) holds the workflow store.
That is the entire infrastructure footprint of the passing tests: no
Redis, RabbitMQ, Temporal daemon, or network service. The restart scenario
ran advances on the `sync` queue driver (inline dispatch) plus
`workflow:recover` to wake the overdue run; the `database` queue driver is
the framework default for a real worker process but was not exercised here
(see Limits). The same file also holds the prototype's two app tables,
created alongside the five `workflow_*` tables: `app_dispatch_claims`
(one row per `request_key`: `phase`, locally journaled `local_output`)
and `app_provider_outcomes` (the mock provider's ledger, one row per
`request_key`: the real `output` and its `executions` count). Both are
written through short-lived rusqlite connections and read back through
fresh ones, so B2's claim is proven durable by reopening the file with
the `Application` dropped, not by any in-process state.

## Observed behavior

| Scenario | Observation |
| --- | --- |
| A: fan-out, stop, restart, join | `shot-01` body ran **1** time in total; after dropping the whole `Application` and rebuilding it on the same file, the journal showed `shot-01` completed with 1 try before any new advance. `shot-02` ran **2** times (1 transient failure, 1 success on recovery). `join` ran **1** time and the run output was `shot-01-output\|shot-02-output`. |
| B1: crash window, no guard | Step body performed the external effect, then failed before journaling. On retry the body ran again: external effects = **2**. The store alone does **not** prevent this duplicate. |
| B2: crash window, durable SQLite claim + `OutcomeUnknown` reconciliation | Attempt 1 durably inserted a claim row (`app_dispatch_claims`, phase `dispatched`, no local output) in the same SQLite file before calling the mock provider; the provider recorded its real output (`provider-output-1-for-…`) in its durable ledger (`app_provider_outcomes`) keyed by `request_key`; attempt 1 then crashed before journaling locally. After dropping the whole `Application`, fresh connections to the reopened file still read phase `dispatched` with `local_output` NULL and provider executions = **1**. The recovery retry surfaced `OutcomeUnknown` exactly once, did not re-invoke the provider and fabricated nothing: it reconciled by querying the provider ledger by `request_key`, journaled the recovered real output into the claim (phase `completed`), and completed with exactly that ledger output. Provider executions stayed **1** in both the observation counter and the durable ledger. |
| B3: duplicate start | Two starts with the same `PendingStart::unique` key while the run was unfinished produced `Started::New(id)` then `Started::Existing(id)` with the same ID — one saved run. Resuming its wait token completed it. |
| C1: retry then success | `shot-02` failed twice, succeeded on try 3 of `tries(3)`; `shot-01` still ran exactly once; join output stayed timeline-ordered. |
| C2: retry ceiling | Always-failing step with `tries(2)` ended the run `Failed` after exactly 2 executions; the run error names the step. |
| C3: join determinism | Two independent shot runs completed in reverse order (`shot-02` first). The join, keyed by shot ID, emitted `["shot-01-output", "shot-02-output"]` — timeline order, not completion order. Ordering is join logic, not a framework guarantee. |

Mechanism behind A/C1 (inspected in `laravel-rust-workflow` and confirmed
by the counters): every advance replays `handle` from the top; a step with
a journaled result returns the stored JSON without running its body, and
the first unrecorded step does the work. Leases (`lease_token`) fence
concurrent advances, and `unique_key` is backed by a unique index.

## Backend choice and alternatives

Laravel Rust 0.3.0 + SQLite is sufficient for the local MVP: recovery,
bounded retry, unique-start dedup, and wait/resume all worked against a
single file with zero extra services. No alternative was needed for a
demonstrated gap: the B1 duplicate is an at-least-once crash window that
Redis/SQS queues and Temporal-style replay share — an activity/step that
performed an unjournaled side effect re-runs under all of them. The fix
is idempotency at the effect site (B2), which is backend-independent.

## Application-level safeguards still required

These pieces are Slate's responsibility under the chosen backend:

1. **Idempotency claim before dispatch** — durable `RequestKey` claim
   (`Preparing` → `Dispatched`) taken before any provider call. Claim
   state lives in a real SQLite table in the application database file
   (`app_dispatch_claims` in B2), never in worker memory, so it survives
   a process restart (B2's reopen proof).
2. **No fabricated or blindly cached output on the crash-window retry** —
   a claim left in `Dispatched` with no locally journaled output is
   `OutcomeUnknown`, per `ports-and-contracts.md` sections 1 and 3. The
   prototype's output column stays NULL until reconciliation journals the
   provider's real output into it (B2); there is no locally invented
   fallback value.
3. **Spend reservation and settlement** around paid calls: reserve before
   dispatch, settle on journaled success, release on terminal failure —
   the crash window otherwise leaks or double-charges budget.
4. **Unknown-outcome reconciliation** — a claim left in `Dispatched`
   after a crash means the provider may or may not have executed; query
   the provider by `request_key` (or provider job ID) before deciding to
   retry or reuse, and halt as `OutcomeUnknown` while no provider outcome
   is known. B2 covers the branch where the ledger has the outcome: the
   retry recovered it with provider executions still at **1**. The
   no-outcome-yet branch halts with an `OutcomeUnknown` error in the
   prototype step but is not separately exercised by a scenario.
5. **Deterministic timeline join** — assemble shot outputs sorted by
   timeline index (C3); never by completion order.
6. **Unique run key per logical job** (`PendingStart::unique`, B3) so a
   retried dispatch cannot start a second run for the same shot.
7. **Recovery supervision** — something must periodically run
   `workflow:recover` (or keep a database-queue worker draining) so
   overdue runs wake after a restart without manual intervention.
8. **Terminal-failure handling** — `Failed` runs (C2) need alerting and a
   dead-letter path; the framework stops retrying by design.

## Limits of this prototype

- Worker restart = dropping and rebuilding the `Application` in-process
  (clean drop, not `kill -9`). The dispatch claim and the mock provider's
  ledger are durable SQLite tables read back through fresh connections
  after the drop (B2), but the mock provider itself still runs in the
  test process; the step-body/provider execution counters are observation
  only and store no claim state.
- Advances after restart used the `sync` queue + `workflow:recover`; a
  separate `database`-queue worker process was not exercised.
- Backoff passage was simulated with the application test clock
  (`Application::travel`), not real waiting.
- Single process, single SQLite file; multi-node lease contention and
  SQLite write locking under parallel workers remain untested.

## Verification (observed)

```bash
cargo fmt --manifest-path benchmarks/workflow-recovery/Cargo.toml --all -- --check  # clean
cargo clippy --manifest-path benchmarks/workflow-recovery/Cargo.toml --all-targets -- -D warnings  # clean
cargo test --manifest-path benchmarks/workflow-recovery/Cargo.toml  # 7 passed
cargo test --workspace  # root workspace green, untouched
```

The benchmark crate is standalone (`[workspace]` in its own `Cargo.toml`,
own `Cargo.lock`, mirroring `benchmarks/agent-frameworks`); the root
`Cargo.toml` was not edited.
