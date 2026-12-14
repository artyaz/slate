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
(see Limits).

## Observed behavior

| Scenario | Observation |
| --- | --- |
| A: fan-out, stop, restart, join | `shot-01` body ran **1** time in total; after dropping the whole `Application` and rebuilding it on the same file, the journal showed `shot-01` completed with 1 try before any new advance. `shot-02` ran **2** times (1 transient failure, 1 success on recovery). `join` ran **1** time and the run output was `shot-01-output\|shot-02-output`. |
| B1: crash window, no guard | Step body performed the external effect, then failed before journaling. On retry the body ran again: external effects = **2**. The store alone does **not** prevent this duplicate. |
| B2: crash window, durable claim | Same crash, but the step claimed a durable key before the effect (stand-in for Slate's SQLite `RequestKey` claim). Retry returned the cached output; external effects = **1**. |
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
   (`Preparing` → `Dispatched`) taken before any provider call, so a
   replayed step returns the cached output instead of re-calling (B2).
2. **Durable output cache** keyed by `RequestKey`, written with the claim,
   so recovery can return the original provider result.
3. **Spend reservation and settlement** around paid calls: reserve before
   dispatch, settle on journaled success, release on terminal failure —
   the crash window otherwise leaks or double-charges budget.
4. **Unknown-outcome reconciliation** — a claim left in `Dispatched`
   after a crash means the provider may or may not have executed; query
   the provider by idempotency key before deciding to retry or reuse.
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
  (clean drop, not `kill -9`); execution counters model the external
  provider and claim store living outside the worker.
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
