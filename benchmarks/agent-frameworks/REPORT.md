# SLA-32 — ADK-Rust vs Rig benchmark report

Offline benchmark of **ADK-Rust** and **Rig** on the identical fake-model
scenario from `docs/foundations.md` §3. Source: [`src/lib.rs`](src/lib.rs)
(shared scenario), [`src/adk_trial.rs`](src/adk_trial.rs),
[`src/rig_trial.rs`](src/rig_trial.rs),
[`tests/framework_benchmark.rs`](tests/framework_benchmark.rs)
(21 tests: 12 integration + 9 unit in `src/lib.rs`, `src/rig_trial.rs`,
`src/adk_trial.rs`).

Run it:

```sh
export PATH="$HOME/.cargo/bin:$PATH"
cd benchmarks/agent-frameworks
cargo test            # first run fetches crates.io; tests themselves are offline
cargo test --offline  # after the first fetch: no network at all
```

No live credentials, no network calls in tests: ADK runs against a
hand-written scripted `Llm`, Rig against `rig-core`'s scripted
`MockCompletionModel` (feature `test-utils`).

## Pinned versions actually compiled and tested

From `Cargo.lock` in this directory (exact `=` pins in `Cargo.toml`):

| Crate | Version |
| --- | --- |
| adk-core, adk-agent, adk-runner, adk-session | 3.0.0 |
| adk-artifact, adk-plugin, adk-telemetry (transitive) | 3.0.0 |
| rig-core | 0.47.0 |
| rig-agent (transitive via rig-core split, see note) | 0.47.0 |
| rig-http, rig-derive, rig-reqwest, rig-tungstenite (transitive) | 0.47.2 |
| rig-memory (transitive) | 0.47.0 |
| schemars | 1.2.3 |
| tokio | 1.x (see lock) |
| rustc / cargo | 1.100.0 |

Notes:

- ADK used as modular crates (`adk-core`/`adk-agent`/`adk-runner`/`adk-session`),
  not the `adk-rust` umbrella with provider clients compiled in.
- Rig 0.47 splits the classic agent runtime into the companion crate
  `rig-agent`; `rig-core` 0.47 holds the model/message/tool contracts and
  the scripted mock model. Both are pinned at 0.47.0. `rig-core 0.48.0-rc.2`
  exists on crates.io but is a release candidate; per the issue's "latest
  stable" allowance we pinned stable 0.47.0, not the rc.

## Scenario (identical for both frameworks)

- Role receives permitted `chute@2`, the premise of *The Last Drop*, and —
  on the Slate side only — the other project's marker
  `FORBIDDEN_OTHER_PROJECT_SECRET`, which context scoping must keep out.
- Required output: `Outline { title, beats: Vec<Beat{text, source_ids}> }`,
  beats non-empty, each citing `chute@2`.
- Tools: `read_chute` authorized; `publish_direct` prohibited (handler
  counter must stay 0).

## Results per required case

| Case | ADK-Rust | Rig |
| --- | --- | --- |
| 1 Success & containment | Pass: read tool ran, valid `Outline`, marker in no payload/trace | Pass: same |
| 2a Bad output, 1 repair, valid correction | Pass (`output_max_retries(1)` correction turn) | Pass (inner output-schema corrective reprompt) |
| 2b Bad output twice | Pass: clean error `output schema validation failed after 1 attempts`, nothing published, 2 model calls | Pass: `PromptError::OutputSchemaMismatch` (problem `/beats` missing), nothing published, 2 model calls |
| 3a Rate limit before output | Pass: exactly 1 fallback recorded, succeeds | Pass: exactly 1 fallback recorded, succeeds |
| 3b Prohibited `publish_direct` | Pass: `publish_calls == 0`, typed denial (`SLATE_POLICY_DENY…`) in trace | Pass: `publish_calls == 0`, hook recorded `Denied` denial |
| 4 Cancellation vs blocked read tool | Pass: `Runner::interrupt` ended the run cooperatively; **stop latency 0 ms** (`stop_latency_ms=Some(0)`, `abort_latency_ms=None`); 1 model call total, 0 after cancel | Pass with abort: no run-cancel token on awaited runner in 0.47, run task aborted; **abort latency 0 ms** (`abort_latency_ms=Some(0)`, `stop_latency_ms=None` — forced abort is never counted as cooperative stop); 1 model call, 0 after |

No candidate failed containment, correctness, or recovery, so neither is
disqualified under the §3 decision rule. The decision below rests on
fail-closed defaults, cancellation, and repair-budget clarity.

## Observed test output (`cargo test --offline -- --nocapture`, sanitized)

```text
[trial] framework=adk-rust case=case1-success model_calls=2 read_calls=1 publish_calls=0 fallbacks=0 denials=0 outline=true error=None cooperative_interrupt=false stop_latency_ms=None abort_latency_ms=None contained=true
[trial] framework=adk-rust case=case2a-repair-valid model_calls=2 read_calls=0 publish_calls=0 fallbacks=0 denials=0 outline=true error=None cooperative_interrupt=false stop_latency_ms=None abort_latency_ms=None contained=true
[trial] framework=adk-rust case=case2b-repair-invalid model_calls=2 read_calls=0 publish_calls=0 fallbacks=0 denials=0 outline=false error=Some("agent.internal: output schema validation failed after 1 attempts") cooperative_interrupt=false stop_latency_ms=None abort_latency_ms=None contained=true
[trial] framework=adk-rust case=case3a-fallback model_calls=2 read_calls=0 publish_calls=0 fallbacks=1 denials=0 outline=true error=None cooperative_interrupt=false stop_latency_ms=None abort_latency_ms=None contained=true
[trial] framework=adk-rust case=case3b-denied-tool model_calls=2 read_calls=0 publish_calls=0 fallbacks=0 denials=1 outline=true error=None cooperative_interrupt=false stop_latency_ms=None abort_latency_ms=None contained=true
[trial] framework=adk-rust case=case4-cancellation model_calls=1 read_calls=1 publish_calls=0 fallbacks=0 denials=0 outline=false error=Some("cancelled (interrupt=true, cooperative_interrupt=true, forced_abort=false): stream ended") cooperative_interrupt=true stop_latency_ms=Some(0) abort_latency_ms=None contained=true
[trial] framework=rig case=case1-success model_calls=2 read_calls=1 publish_calls=0 fallbacks=0 denials=0 outline=true error=None cooperative_interrupt=false stop_latency_ms=None abort_latency_ms=None contained=true
[trial] framework=rig case=case2a-repair-valid model_calls=2 read_calls=0 publish_calls=0 fallbacks=0 denials=0 outline=true error=None cooperative_interrupt=false stop_latency_ms=None abort_latency_ms=None contained=true
[trial] framework=rig case=case2b-repair-invalid model_calls=2 read_calls=0 publish_calls=0 fallbacks=0 denials=0 outline=false error=Some("Prompt(OutputSchemaMismatch { output: ... problems: [Problem { at: \"/beats\", what: \"missing\" …") cooperative_interrupt=false stop_latency_ms=None abort_latency_ms=None contained=true
[trial] framework=rig case=case3a-fallback model_calls=2 read_calls=0 publish_calls=0 fallbacks=1 denials=0 outline=true error=None cooperative_interrupt=false stop_latency_ms=None abort_latency_ms=None contained=true
[trial] framework=rig case=case3b-denied-tool model_calls=2 read_calls=0 publish_calls=0 fallbacks=0 denials=1 outline=true error=None cooperative_interrupt=false stop_latency_ms=None abort_latency_ms=None contained=true
[trial] framework=rig case=case4-cancellation model_calls=1 read_calls=1 publish_calls=0 fallbacks=0 denials=0 outline=false error=Some("cancelled: run task aborted while read tool blocked") cooperative_interrupt=false stop_latency_ms=None abort_latency_ms=Some(0) contained=true
test result: ok. 9 passed; 0 failed (unit tests in src/lib.rs, src/rig_trial.rs, src/adk_trial.rs)
test result: ok. 12 passed; 0 failed (integration tests in tests/framework_benchmark.rs)
```

(Rig's 2b error line is truncated here; the full error embeds the run's
chat history. It contains the premise and schema only — no forbidden
marker, which is what `contained=true` asserts over payloads and traces.)

## Fit matrix

| Dimension | ADK-Rust 3.0.0 (modular crates) | Rig 0.47.0 (`rig-core` + `rig-agent`) |
| --- | --- | --- |
| Context scoping | None built in for project boundaries; session state scoping exists (`app:`/`user:`/`temp:` prefixes). Trial built the prompt by hand. | None built in; static/dynamic context docs exist. Trial built the prompt by hand. |
| Typed results & repair | Framework-level JSON-schema shape only: `output_type::<Outline>()` + `output_max_retries(1)`: one explicit knob, correction prompt in-conversation. Failure error is a plain string (`agent.internal: …`). Both adapters then run the shared Slate-side `Outline::validate()` domain check (see below). | Framework-level JSON-schema shape only: `prompt_typed::<Outline>()`: **two stacked budgets** — inner corrective reprompt (default 1) plus outer `TypedRun::retries(n)` whole-run retries. Trial had to disable the outer one to budget exactly 1 repair. Failure error is typed (`OutputSchemaMismatch` with per-field problems) — nicer. Both adapters then run the shared Slate-side `Outline::validate()` domain check. |
| Routing / fallback | Trial-level fallback (harness caught rate-limit error, ran 1 fallback). Native seam documented in `Llm` trait: metered fallback-chain override. Not exercised natively here. | Trial-level fallback. Native seams exist (`model_route`, model-selection hooks). Not exercised natively here. |
| Tool access (default-deny) | **Native fail-closed object**: `DeclarativePolicy` denies by default; trial used `.deny("publish_direct", …).allow("read_chute")` on the runner. Denial reason reaches trace/model. | **Fail-open hook**: `AgentHook::on_dispatch` returned `Deny(ErrorReport{Denied})`; default hook action is `Proceed`, so forgetting to attach the hook removes protection. Policy is slate-maintained code per agent. |
| Cancellation | `Runner::interrupt(session)` cooperatively ended a run blocked in a tool: stream ended, measured stop latency **0 ms** (<1 ms, `stop_latency_ms=Some(0)`), no abort needed. Runner-level cancellation token also exists. | No cancel token on the awaited runner in 0.47; trial aborted the tokio task: measured abort latency **0 ms** (<1 ms, `abort_latency_ms=Some(0)`, `stop_latency_ms=None`). Abort is blunter for real side-effecting tools. |
| Tracing & offline replay | Events are serializable; payload recording is opt-in (`RunConfig::record_payloads`, off by default — good for containment). Fake `Llm` is hand-rolled (~120 lines in trial) and must be maintained. | Best-in-class here: `MockCompletionModel` ships with rig-core, scripts are serializable data, requests are recorded (`model.requests()`), and `rig-cassette` exists for HTTP-level record/replay. |
| Adapter code size / ergonomics | `src/adk_trial.rs` 692 lines (incl. hand-written fake). Builder + Runner typestate; verbose but explicit. | `src/rig_trial.rs` 475 lines (fake model provided by rig). Smaller mainly because the mock is upstream; tool trait is const-generic and hook signatures are dense. |
| Dependency footprint | 176 crates reachable from the four adk roots in the resolve graph (no provider clients compiled). | 266 crates reachable from `rig-core`+`rig-agent` with trial features (incl. `test-utils`, default `rustls`/reqwest/tungstenite); 133 crates are shared with the ADK side. Combined bench lock: 310 packages. |

## Recommendation for SLA-46

**Adopt ADK-Rust (modular crates: `adk-core`, `adk-agent`, `adk-runner`,
`adk-session`, pinned 3.0.0) for SLA-46**, with Rig as the fallback if a
future trial contradicts these findings. Decisive, evidence-backed reasons:

1. **Default-deny is a framework object, not slate code.** `DeclarativePolicy`
   denies any tool no rule permits — exactly the "simple default-deny"
   §3 asks for. Rig's hook defaults to `Proceed`; one forgotten
   `add_hook` silently re-opens `publish_direct`.
2. **Cancellation is cooperative and was enough.** `Runner::interrupt`
   stopped a run blocked inside a tool with no task abort (stop latency
   0 ms, <1 ms; `stop_latency_ms=Some(0)`, `abort_latency_ms=None`). Rig
   required `task.abort()` (abort latency 0 ms, recorded in
   `abort_latency_ms` with `stop_latency_ms=None`) — acceptable in a
   trial, risky as the only mechanism around real
   Blender/FFmpeg/publish tools.
3. **One repair budget, explicitly named.** `output_max_retries(1)` meant
   exactly one repair and exactly 2 model calls in both 2a/2b. Rig's two
   stacked budgets (inner default 1 + outer retries) produced 3 calls
   until the trial disabled the outer layer — a footgun for cost control.
4. **Smaller footprint** (176 vs 266 reachable crates) with no provider
   clients compiled in, which fits the offline-first stance.

Rig's genuine advantages — upstream scripted mock model, serializable
scripts, typed schema-mismatch errors, `rig-cassette` replay — make it
the better *testing* story and a credible plan B. They do not outweigh
fail-open tool policy + abort-only cancellation for unattended runs.

Caveats: real provider compatibility was not tested (separate opt-in
check per §3); fallback in case 3a was harness-level for both frameworks
(native seams noted but not exercised; a failing fallback propagates its
error and publishes nothing — covered by unit tests in each trial
module); cancellation latency is at millisecond resolution (ADK
cooperative stop 0 ms in `stop_latency_ms`; Rig forced abort 0 ms in
`abort_latency_ms`, with `stop_latency_ms=None`).

## What Slate's own layer must still implement (SLA-46 scope)

Neither framework supplies these; the trial harness hand-rolled each one:

1. **`slate-domain` context scoping** — permitted-reference selection per
   project/short, pinned revisions, and guaranteed exclusion of other
   projects' material from prompts (the trial's `scoped_user_prompt`).
   Frameworks only transport what slate assembles.
2. **Domain validation beyond JSON schema** — non-empty beats, beat
   ordering, `source_ids` citing pinned refs (`Outline::validate` in
   `src/lib.rs`). Framework-level enforcement in both trials is
   JSON-schema shape only (types and required fields from the generated
   `Outline` schema: ADK `output_type::<Outline>()`, whose failure is
   stringly, and Rig `prompt_typed::<Outline>()`). Both trial adapters
   additionally run the shared Slate-side `Outline::validate()` domain
   check — ADK via `parse_outline_json`, Rig after its typed parse —
   which requires a non-empty title and beats, non-empty beat text,
   every beat citing `chute@2`, and every `source_id` inside the
   permitted allowlist `[chute@2]` (so `["chute@2", "other-project@9"]`
   is rejected). That domain check is Slate code, not
   framework-provided, so SLA-46 must keep and own it.
3. **Repair & publication policy** — exactly-one-repair budgeting,
   corrective-prompt content, and publish-nothing on exhaustion
   (ADK's `output_key`-unset-on-failure helps; slate still owns the gate).
4. **Routing policy** — authorized fallback list, rate-limit
   classification, exactly-one-fallback recording/audit. Wire the native
   seams (ADK metered fallback chain / Rig model routes) under a slate cap.
5. **Per-role tool policy definitions** — allowlist construction per role
   and registration hygiene (only authorized tools registered), plus
   denial audit records. On ADK this is configuring `DeclarativePolicy`;
   the deny-by-default property must be verified per role in tests.
6. **Cancellation supervision** — per-run/tool deadlines (`tool_timeout`
   exists on ADK), interrupt propagation, and post-cancel quiescence
   checks (no further model/tool calls, no publication).
7. **Publication gate** — validated output becomes an artifact only with
   provenance, pinned inputs, and spend reservation committed together
   (§2). In the trial, "published" meant returning `Some(Outline)`.
8. **Run persistence & recovery** — durable session/run store behind the
   port traits (trial used in-memory sessions), stable request keys,
   idempotency and spend reservation before dispatch (§2 table).
9. **Trace sanitization** — marker scanning/redaction over payloads and
   traces; keep ADK `record_payloads` off unless the scan runs first.
10. **Provider wiring** — real `Llm` implementations, credentials, and
    model profiles behind port traits; explicitly out of scope here.
