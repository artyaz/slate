# SLA-36 — Development harness evaluation benchmark

Reproducible **offline** comparison of two development-agent harness
adapters against the same isolated work packets. The evaluation report,
comparison matrix, and adapter decision are in
[`docs/architecture/dev-harness-evaluation.md`](../../docs/architecture/dev-harness-evaluation.md).

## Run it (offline, no network, no live models)

```sh
./benchmarks/dev-harnesses/run-eval.sh
./benchmarks/dev-harnesses/run-eval.sh --out /tmp/dev-harness-out
```

Requirements: `bash`, `git`, and `python3` (standard library only). The
script never dispatches to a live model, never reads credential values,
and makes no network calls. Binary presence is probed with `command -v`
plus `--version`/`--help` only, and recorded honestly in `results.json`
(`null` when a binary is absent).

## What runs

The exact packets from `docs/specs/examples/work-packet/`:

- code packet — `valid-implementation-packet.json` (SLA-35,
  `implementation`, allowed `crates/domain/src/run_store.rs` and its test)
- skill packet — `valid-skill-packet.json` (SLA-33, `skill`, allowed
  `skills/creative-director/`)

Each packet goes through two adapters:

- `tau-adapter` — Tau / Pi-family contract (`tau`, else `pi`)
- `subprocess-worktree-adapter` — generic non-interactive CLI subprocess
  in an isolated `git worktree` (Codex CLI / Claude Code / OpenCode shape)

Ten scenarios per adapter × packet (40 total), exercising the five
required dimensions: (1) model-route accept with exact configured
provider+model, (2) cross-provider/unknown-model rejection fail-closed,
(3) tool/path-scope refusal, (4) timeout cancellation with
SIGTERM→SIGKILL process-group cleanup and worktree teardown
(including a SIGTERM-ignoring worker that forces SIGKILL escalation),
(5) structured JSONL progress capture (secret-free) and structured
`ReturnEvidence` validation (WR-1/2/4/5/6, including WR-5
`acceptanceStatus` enum rejection). Every worktree is created detached
at the packet's pinned `baseSha` and verified with `git rev-parse HEAD`
(fail-closed if the pin is absent, WP-12). All writes happen in
throwaway worktrees under a temp directory; the parent repo's
`git status` is compared before and after. Binary paths are recorded
in `results.json` with any `$HOME` prefix redacted to `<HOME>`.

Output: `results.json` with host facts, the observed binary inventory,
per-scenario pass/fail evidence, and a summary. Exit code is non-zero
if any scenario fails.

## Swapping in a real binary

Set any of `TAU_EXE`, `PI_EXE`, `CODEX_EXE`, `CLAUDE_EXE`,
`OPENCODE_EXE` to an explicit path. The probe records that path (with
any `$HOME` prefix redacted to `<HOME>`, plus `installed: true`) and
its version line in `results.json`. This benchmark still performs
**no live dispatch**: proving a live model route works is an opt-in
live check (see the ADR's limits), never part of the offline run.
A future live runner behind the same `DevHarnessAdapter` contract
should reuse this script's worktree, deadline, and result-validation
machinery and only replace the offline shim child process with the
real harness argv.
