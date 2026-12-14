# ADR: Development-agent harness evaluation — Tau vs subprocess-worktree delegation (SLA-36)

Status: accepted for the development-process MVP. Benchmark package:
[`benchmarks/dev-harnesses/`](../../benchmarks/dev-harnesses/)
(`run-eval.sh`, `results.json`, `README.md`). Every behavioral claim is
marked **observed** (measured by `./benchmarks/dev-harnesses/run-eval.sh`
on the host recorded in `results.json`), **inspected** (read from a
`--help` surface on that host), or **documented** (from
`docs/specs/work-packet.md` or `docs/architecture/dev-model-routes.md`).
No live model was dispatched for this evaluation and no credential
value was read, so no claim below asserts that any live model route
works.

## Decision

Adopt the **thin `DevHarnessAdapter`** defined in §6 — packet JSON in,
isolated `git worktree`, bounded subprocess with an explicit model,
process-group cancellation, JSONL progress log, and a validated
`ReturnEvidence`-shaped result out — with the
**subprocess-worktree adapter as the primary implementation** and Tau
(Pi-family) supported behind the same contract once a `tau` binary is
installed. This is not a lock-in to any one vendor CLI: the adapter
owns route resolution, path containment, deadlines, and result
validation, and each backend is a replaceable argv mapping (§6).

The blocking incompatibility that forces this shape is recorded in §5:
**no harness, as installed on the recording host, natively enforces
Slate's per-role model routes or `allowedPaths`**, and **`tau` and
`codex` are absent from that host**, so neither the Tau candidate nor
the skill route's configured binary could be live-verified here. The
adapter therefore enforces routes and paths itself, fail-closed, and
treats every live model string as unverified until an opt-in live
check proves it.

## 1. Evaluation scope and test packets

Both candidates were evaluated against the **same isolated packets**
that already define Slate's handoff contract
([`docs/specs/work-packet.md`](../../specs/work-packet.md) §2–§6,
schema `work-packet.v1.schema.json`):

| Packet | File | `workType` | `allowedPaths` | Expected route (documented) |
| --- | --- | --- | --- | --- |
| SLA-35 (code) | `valid-implementation-packet.json` | `implementation` | `crates/domain/src/run_store.rs`, `crates/domain/tests/run_store.rs` | `implementer` → `muse` / `muse-ember-1.1`, high |
| SLA-33 (skill) | `valid-skill-packet.json` | `skill` | `skills/creative-director/` | `skill_author` → `codex` / `gpt-6.3-astra`, high |

Both packets pass the schema plus semantic rules WP-1…WP-12
(documented in the SLA-30 examples), which is the pre-dispatch gate the
adapter reuses. Return validation reuses WR-1…WR-6: the orchestrator
recomputes `filesChanged` with
`git diff --no-renames --name-only <baseSha>..<headSha>` and requires
every entry inside `allowedPaths` (WR-2/WR-3), and rejects any
`acceptanceStatus` outside the WR-5 enum (`accepted`,
`changes-requested`, `blocked`). The benchmark's offline
shim writes one deterministic in-scope file per packet inside a
throwaway worktree; it verifies *where* work landed and how the run
was bounded and reported, never model quality.

Routes come from
[`dev-model-routes.md`](dev-model-routes.md) §3 and
`docs/architecture/examples/dev-model-routes/default-routes.json`:
skill work is GPT-6.3 Astra High (`codex` / `gpt-6.3-astra`), all other
worker roles are Muse Ember 1.1 (`muse` / `muse-ember-1.1`). Per that
document's §9 those IDs are configuration preferences until an opt-in
live check verifies an endpoint — this ADR keeps that status and
assumes **no** cross-provider model compatibility anywhere.

## 2. Candidates evaluated

### 2.1 Tau / Pi-family (`tau-adapter`)

The Tau candidate is the `tau` coding harness and its Pi family.
Observed on the recording host (Apple M4-class, macOS 27.2.1 arm64,
Python 3.9.6, git 2.50.1): **`tau` absent** (`path: null`,
`installed: false` in `results.json`); **`pi` 1.5.2 present** at
`~/.local/bin/pi` (recorded as `<HOME>/.local/bin/pi`).

Inspected `pi --help` surface (Pi 1.5.2): non-interactive
`--print`/`-p`; output `--mode text|json|rpc`; model selection via
`--provider` + `--model provider/id[:thinking]`; tool control via
`--tools` allowlist, `--exclude-tools`, `--no-tools`. Pi has no
concept of Slate roles, work packets, `allowedPaths`, deadlines, or
`ReturnEvidence`: its JSON mode streams harness events, which are not
a Slate result, and its tool allowlist names *tools*, not writable
*paths*. The adapter must therefore resolve the route, bound the run,
contain writes, and synthesize/validate the result — exactly what the
benchmark's `TauAdapter` exercises offline.

### 2.2 Subprocess-worktree delegation (`subprocess-worktree-adapter`)

The compatible alternative is a generic non-interactive CLI subprocess
run inside an isolated git worktree — the shape shared by Codex CLI,
Claude Code `-p`, and `opencode run`. Observed on this host:
**`codex` absent**, **`gemini` absent**, **`claude` 2.1.325 present**,
**`opencode` v2.3.0 present**.

Inspected surfaces:

- `claude --help`: `-p/--print`, `--model`,
  `--output-format text|json|stream-json`, `--json-schema`,
  `--allowedTools`, `--permission-mode`, `--add-dir`. This is the
  closest native fit for structured progress and result validation,
  but its model IDs are Anthropic-side; nothing observed shows it
  accepting Slate's configured `muse-ember-1.1` string, and it cannot
  serve the `gpt-6.3-astra` skill route.
- `opencode run --help`: `--model provider/model#variant`,
  `--format default|json`, native `--worktree` creation, `--auto`
  permission approval. OpenCode can select a model per run and create
  a worktree itself, but still knows nothing of roles, packets, or
  `allowedPaths` containment.
- `codex`: **absent on this host**, so its non-interactive flags are
  unverified here. The skill route (`gpt-6.3-astra` on instance
  `codex`) is documented configuration only; this evaluation does not
  claim Codex accepts that model string.

### 2.3 Comparison across the five required dimensions

Cell marks: ● native, ◐ partial/help-surface only, ○ absent — adapter
must supply. All marks are inspected/documented, not live-verified.

| Dimension | Tau / Pi-family | Subprocess-worktree (Codex/Claude/OpenCode) |
| --- | --- | --- |
| Model selection & route enforcement | ◐ `--model provider/id` selects one model; no role→route rules, no fail-closed route table | ◐ per-CLI `--model` (Claude/OpenCode inspected; Codex unverified, binary absent); no Slate role routing |
| Tool & permission limits | ◐ tool-name allowlist (`--tools`); no path containment, no read-only packet mode | ◐ Claude `--allowedTools`/`--permission-mode`, OpenCode `--auto`; tool-level, not `allowedPaths` |
| Cancellation & timeout | ○ no documented run deadline or process-group kill contract | ○ adapter-owned: spawn in own session, SIGTERM→SIGKILL group (benchmark-observed) |
| Progress capture | ◐ `--mode json` event stream; needs mapping to Slate JSONL, secret scrubbing is adapter's job | ◐ Claude `stream-json`, OpenCode `--format json`; Pi/Codex shapes differ per backend |
| Structured results | ○ harness events ≠ `ReturnEvidence`; adapter synthesizes from git diff + checks | ◐ Claude `--json-schema` can constrain output; still not `ReturnEvidence`/WR rules — adapter validates |

The decisive row is the first: **neither candidate natively enforces
per-role routing** (GPT-6.3 Astra High only for skill packets, Muse
Ember 1.1 for code packets), so route enforcement cannot be delegated
to the harness in either case. It belongs in the adapter, in front of
whichever binary a route names.

## 3. Reproducible offline benchmark results (observed)

Command: `./benchmarks/dev-harnesses/run-eval.sh` (see the benchmark
`README.md`). Host inventory recorded in `results.json`:
`tau: null`, `pi: 1.5.2`, `codex: null`, `claude: 2.1.325`,
`gemini: null`, `opencode: v2.3.0`. Mode is `offline-shim` with
`liveDispatch: false`; no network calls and no credential reads occur.

All **40 scenarios passed (40/40)**: ten per adapter × packet —
model-route accept, parent-repo-untouched, pinned-`baseSha` checkout,
model-route reject (cross-provider swap, unknown model, unknown
provider instance), tool/path-limit refusal, timeout-cancellation
cleanup, timeout SIGKILL escalation, progress JSONL capture,
structured-result validation (valid result accepted; tampered
`filesChanged` rejected), and invalid-`acceptanceStatus` rejection.
Binary paths in `results.json` are recorded with any `$HOME` prefix
redacted to `<HOME>` (plus an `installed` flag), so no local username
or home path is committed. Representative observed evidence from
`results.json`:

- SLA-35 + `tau-adapter` timeout: deadline 2 s against a sleeper with
  a grandchild heartbeat; elapsed about 2.0 s, signals `[SIGTERM]`
  (process group), leader dead, grandchild dead, heartbeat stable,
  worktree removed, parent repo clean.
- SIGKILL escalation (all four adapter × packet combinations): the
  worker and its grandchild both ignore `SIGTERM`, so the harness
  records signals `[SIGTERM, SIGKILL]`
  (`sigkillEscalated: true`, `stubbornSigtermIgnored: true`), with
  zero lingering processes (`zeroLingeringProcesses: true`), a stable
  grandchild heartbeat, the worktree removed, and the parent repo
  clean.
- Pinned `baseSha` (all four combinations): every worktree is created
  detached at the packet's pinned
  `baseSha` (`2571a0bd9b6c704b0c6c6675c44e1c1d5935cd0c`, the
  repository's initial commit) and `git rev-parse HEAD` in the
  worktree equals that SHA exactly (`matchesPinned: true`); a bogus
  `baseSha` (`ffffffff…`, 40 hex) is rejected fail-closed before any
  worktree is created (WP-12).
- Invalid `acceptanceStatus` (all four combinations): a result with
  `acceptanceStatus: "unknown_status"` is rejected with
  `WR-5 invalid acceptanceStatus`; the permitted enum is exactly
  `accepted`, `changes-requested`, `blocked`
  (`docs/specs/work-packet.md` §3/§5).
- SLA-33 + `subprocess-worktree-adapter`: the Muse Ember pairing is
  rejected `ROUTE_UNAVAILABLE` for the skill packet, and the GPT
  Astra pairing is rejected for the implementation packet — the
  cross-provider swap fails closed in both directions, before any
  file is written.
- Path refusal: writing `outside-the-allowlist/evil.txt` raises
  `PathRejected` for both packets under both adapters and nothing
  lands on disk in the worktree.
- Progress events are JSON objects with `event` + `ts`, at least two
  per happy run, and contain no secret-shaped substrings.

These results prove the **adapter contract** is implementable and
testable offline with local processes and real git worktrees. They do
not prove any live harness/model pairing works; that remains an
opt-in live check per backend and route.

## 4. Unavailable features (candid gaps)

- **Tau itself is unavailable on the recording host** (`tau` absent).
  Only its Pi-family relative (`pi` 1.5.2) could be inspected.
  Anything Tau-specific beyond the Pi surface is unverified here.
- **Codex CLI is unavailable on the recording host**, and the
  `gemini` CLI is too. The skill route's configured instance has no
  installed binary to probe, let alone live-verify.
- **No installed binary was shown to accept Slate's exact configured
  model strings.** `pi`, `claude`, and `opencode` were inspected via
  `--help`/`--version` only. Whether `claude` accepts
  `muse-ember-1.1`, whether any backend accepts `gpt-6.3-astra`, and
  whether `pi`'s provider catalog contains either ID are all
  **unverified**. Cross-provider compatibility is never assumed:
  an Anthropic-side CLI does not inherit an OpenAI-side model ID, or
  vice versa, by family resemblance (`dev-model-routes.md` §4 rules
  2–3 require exact instance + exact model).
- **Neither candidate enforces `allowedPaths`.** Pi allowlists tool
  names; Claude allowlists tools and permission modes; OpenCode
  auto-approves permissions. None of these is a writable-path
  containment check against a work packet, so the adapter must
  pre-check every write and post-check with `git diff` (WR-2/WR-3).
- **Neither candidate defines the cancellation contract.** Run
  deadlines, process-group teardown, and worktree cleanup after a
  kill are adapter responsibilities; harness death mid-run must
  never leave the parent branch dirty (benchmark-observed for the
  adapter's own child processes).
- **Harness event streams are not Slate progress or results.** Pi
  `--mode json`, Claude `stream-json`, and OpenCode `--format json`
  have different shapes, none carries `ReturnEvidence` fields, and
  none scrubs credential-shaped strings to Slate's standard. The
  adapter normalizes all three into one JSONL progress log and one
  validated result.

## 5. Blocking incompatibilities

1. **Skill route has no verifiable backend on this host.** The
   configured route is `codex` / `gpt-6.3-astra` (high). `codex` is
   absent; no other installed CLI (`claude`, `opencode`, `pi`) was
   shown to serve that exact model on that exact instance without
   silently switching providers — which `dev-model-routes.md` §5
   forbids. Until a `codex` binary is installed and an opt-in live
   check passes §4 validation end-to-end (exact model, capability,
   credential presence), skill-packet dispatch must fail closed with
   `ROUTE_UNAVAILABLE`, exactly as the benchmark's swapped-route
   scenarios demonstrate.
2. **Code route's exact model string is unverified on installed
   CLIs.** Muse Ember 1.1 is configured on instance `muse`; no
   standalone `muse` binary was probed on this host, and the present
   `claude`/`pi`/`opencode` surfaces were not live-tested against
   that ID. The adapter must not substitute a "similar" Claude or Pi
   model silently; substitution is a visible route-config change
   (new fallback entry, §5 of `dev-model-routes.md`), never adapter
   improvisation.
3. **Tau cannot be selected today.** With `tau` absent, selecting
   Tau would mean selecting Pi under a different name. The adapter
   records the actual binary used (`tau` vs `pi` paths are separate
   inventory fields) so a future Tau install can be adopted by
   config, not by re-deciding this ADR.

These incompatibilities block *live dispatch*, not adoption of the
adapter pattern: the offline contract paths (both packets, both
adapters, all ten scenarios) pass, and the subprocess-worktree
implementation runs on binaries already present for its mechanics
(process groups, worktrees, JSONL) once a route's binary+model pair
is live-verified.

## 6. Smallest adapter design (`DevHarnessAdapter`)

One thin adapter wraps Tau/Pi, Codex, Claude, and OpenCode behind a
single contract. Backend choice is data (the route's
`providerInstanceId`), never code branching on packet content.

**Inputs** — a `WorkPacket` JSON file (same schema as §1), a role
whose route is resolved from `dev-model-routes` config, an absolute
deadline, and a progress-log path. **Outputs** — one structured
result JSON on stdout/file plus a JSONL progress log; the result
carries `issueRef`, `branch`, `headSha`, `filesChanged` (recomputed
by the adapter via `git diff --no-renames <baseSha>..<headSha>`, not
copied from harness prose), `checksRun` (exact commands + exit
codes), `acceptanceStatus`, skill fields iff `workType == "skill"`
(WR-6), `exitCode`, `adapter`, `providerInstanceId`, and `model` —
the exact `providerInstanceId`/`model` pair that was dispatched, so
route provenance is auditable after the fact.

**Steps** (each fail-closed; nothing is dispatched before step 2
passes, mirroring `dev-model-routes.md` §4 and WP-1…WP-12):

1. Validate the packet (JSON Schema + semantic WP rules, including
   pinned `baseSha`/`relevantContracts` existence — WP-8/WP-12).
2. Resolve the role's route exactly: configured instance + exact
   model + reasoning effort; verify the named binary exists and the
   `credentialRef` env var is present (presence only — the value is
   never read into logs; the harness performs its own auth). Any
   miss → structured `ROUTE_UNAVAILABLE`, exit 2, `dispatched: false`.
3. Snapshot parent `git status`; create the worker branch worktree
   detached at `packet.baseSha`
   (`git worktree add --detach <tmp> <baseSha>`), cwd for all child
   work set to that worktree. Verify fail-closed (WP-12): the pinned
   commit must exist (`git cat-file -e <baseSha>^{commit}` — a missing
   `baseSha` rejects before any worktree is created) and
   `git rev-parse HEAD` inside the new worktree must equal
   `packet.baseSha` exactly; a floating `HEAD` is never substituted
   for the pin. The benchmark records both SHAs and
   `matchesPinned` per scenario (§3).
4. Spawn the backend in its own session/process group
   (`start_new_session`), stdin from the packet-derived prompt file,
   stdout/stderr captured (bounded). Per-backend argv:
   - Pi/Tau: `pi --print --mode json --no-session --provider <P> --model <M[:high]> --tools <allowlist>`
   - Claude: `claude -p --model <M> --output-format stream-json --json-schema <result-schema> --permission-mode <mode>`
   - OpenCode: `opencode run --model <P/M#variant> --format json`
   - Codex: `codex exec --model <M> …` — **unverified on the
     recording host (binary absent)**; fill in after a live probe.
   The adapter manages the worktree itself for every backend
   (uniform teardown), even where a CLI offers one (OpenCode `-w`).
5. Stream child stdout line-by-line into the JSONL progress log,
   normalizing each backend's events to `{ts, event, ...}` and
   dropping any secret-shaped substrings. Enforce the deadline:
   SIGTERM the process group, grace period, then SIGKILL the group;
   wait until leader *and* grandchildren are dead before touching
   the worktree (benchmark §3 proves this teardown locally, including
   a SIGTERM-ignoring worker and grandchild that survive SIGTERM and
   are stopped only by the SIGKILL escalation, leaving zero lingering
   processes).
6. After exit/kill: verify the parent repo status is unchanged,
   recompute `filesChanged` from git, check WR-2 containment for
   every path (including both sides of any rename, per WR-3), and
   validate the assembled result (WR-1…WR-6). A result that fails
   validation is rejected whole — rewritten prose never rescues it.
7. Remove the worktree (`git worktree remove` + `prune`) and emit
   the result. Exit codes: `0` valid accepted result, `2`
   `ROUTE_UNAVAILABLE`, `3` path-scope violation, `4`
   timeout/cancelled, `5` invalid structured result.

Token/spend ceilings sit beside the deadline in step 4–5: the
adapter passes the route's limits to the backend where supported
and otherwise enforces wall-clock + captured-output bounds, killing
the group on breach exactly as in step 5. Read-only review packets
run step 4 with tools restricted to read/search and a post-run
requirement that `git status` in the worktree is clean.

## 7. Recommendation, fallback boundaries, and limits

**Recommendation:** implement `DevHarnessAdapter` as specified, with
the subprocess-worktree backend first (its mechanics — worktree
isolation, process-group kill, JSONL capture — are benchmark-proven
offline today) and Tau/Pi behind the identical contract. Select the
backend per route from config; adding Tau later is a config +
live-probe change, not a redesign.

**Fallback / incompatibility boundaries (explicit):**

- Route unavailable (binary absent, exact model unproven, credential
  missing) → fail closed `ROUTE_UNAVAILABLE`; never substitute a
  same-family model or another role's route. Configured fallbacks
  only, walked in order (`dev-model-routes.md` §5).
- Skill packets stay blocked from live dispatch until a `codex`
  binary + `gpt-6.3-astra` live check passes; code packets until
  the exact Muse Ember pairing is live-verified on an installed
  backend. Offline/shim runs (this benchmark) remain the CI path.
- Any result failing WR validation, any path outside
  `allowedPaths`, or any parent-repo dirtiness after a run rejects
  the whole handoff; the orchestrator re-dispatches or escalates,
  it does not patch evidence.

**Limits of this evaluation:**

- No live dispatch: provider/tool/model behavior of `pi`, `claude`,
  and `opencode` beyond `--help`/`--version` surfaces is untested;
  `tau`, `codex`, and `gemini` could not even be probed (absent).
  Model quality, latency, and cost are out of scope and unclaimed.
- The offline shim child processes prove adapter mechanics (routes,
  paths, kill/cleanup, JSONL, result validation) with real git
  worktrees on one host (macOS arm64); multi-host process-group and
  worktree behavior is assumed portable POSIX, not re-proven here.
- Token-usage accounting per backend is delegated to a future live
  runner; the offline benchmark bounds wall-clock and output only.

## 8. Verification (observed)

```bash
./benchmarks/dev-harnesses/run-eval.sh
# [eval] host: tau=absent pi=... codex=absent claude=... gemini=absent opencode=...
# [eval] scenarios passed 40/40; wrote .../benchmarks/dev-harnesses/results.json

python3 -m json.tool benchmarks/dev-harnesses/results.json > /dev/null  # clean

CARGO_TARGET_DIR="/tmp/slate-target-sla36" ./scripts/ci-offline.sh
# full offline gate green; target dir removed afterwards
git diff --check   # clean; only docs/architecture/ and
                   # benchmarks/dev-harnesses/ touched
```

The benchmark package is standalone (stdlib-only Python + bash + git,
no Cargo crate), mirroring `benchmarks/speech-evaluation`; the root
`Cargo.toml`/`Cargo.lock` and all `crates/`/`app/` files are
untouched.
