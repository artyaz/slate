# Unattended completion and failure policies for production (SLA-28)

**Status:** v0.1 proposal, grounded in [foundations.md](../foundations.md) §1–§2 and [README.md](../../README.md).
**Scope:** the `RunPolicy` chosen at launch for one Run. It replaces routine interactive permission prompts. Threshold numbers in the JSON examples are starting values to validate, not measured production limits.

A creator supplies a project, a brief, an audience, a target duration and a run policy. Slate returns one playable 9:16 MP4 with synchronized sound, plus a record of what it used, spent, changed and checked ([foundations.md](../foundations.md) §1). This document defines how a Run decides — without asking a human mid-run — whether to succeed, retry, fall back, repair, or stop resumably.

## 1. Invariants

1. **No indefinite wait.** No branch may wait indefinitely for a human prompt. Every non-success path ends in a bounded `Retry`, `Fallback`, or `Repair`, or in a checkpointed `ResumableStop` with an actionable reason and the next safe operation. Interactive prompts are never a control-flow mechanism.
2. **Default-deny tools.** A tool, path, provider or capability not explicitly allowed by the policy is denied. A skill cannot grant itself tools ([foundations.md](../foundations.md) §4).
3. **Never publish invalid output.** Schema-invalid or preview-failed artifacts are never joined or published. Repair is bounded; on exhaustion the Run stops resumably and publishes nothing invalid.
4. **Atomic stage success.** On valid completion, immutable output is verified, then provenance and stage success are committed together. A join happens only when all expected revisions exist ([foundations.md](../foundations.md) §2).
5. **No blind paid replay.** Intent, stable request key (job ID) and worst-case spend reservation (§5) are recorded before dispatch. After a crash the outcome is reconciled by job ID / key; replay only with verified idempotency. If unknowable, the reservation is retained, cost is marked unknown, and the Run stops resumably. If a verified actual ever exceeds the reservation or the caps, the actual is recorded faithfully, a `budget_overage_recorded` audit event is emitted, and paid dispatch stops immediately (§5) — a cap is never treated as satisfied by clamping settlement.
6. **Pinned inputs.** A retry uses the same pinned inputs. Changed inputs produce a new revision and a new Run; they are never silently substituted into the current Run. A completed stage is reused across an exact or superseding resume only with unchanged pinned inputs (§8).

## 2. `RunPolicy` schema

The policy is chosen before the first dispatch, pinned to the Run, and immutable for that Run. A policy change mid-Run is a new Run revision, not an in-place edit.

| Field | Type | Semantics |
| --- | --- | --- |
| `policyId` | string | Stable identifier, e.g. `slate.run-policy/offline-v1`. Recorded in provenance. |
| `version` | positive integer | Schema version of this document. Unknown versions are rejected before dispatch. |
| `mode` | `offline` \| `live-capped` | `offline` forbids paid calls. `live-capped` permits paid calls only inside the caps below. |
| `allowPaidCalls` | boolean | Must be `false` when `mode` is `offline`. Any paid adapter dispatch under `false` is a policy violation and is denied before dispatch. |
| `currency` | string (ISO 4217) | Currency for all `*Minor` amounts. Amounts are integer minor units (cents) to avoid float rounding. |
| `spend.maxTotalMinor` | integer ≥ 0 | Hard cap on total spend for the Run, including retained unknown-cost reservations. `0` in offline mode. |
| `spend.maxPerDispatchMinor` | integer ≥ 0 | Cap on the worst-case reservation for a single dispatch (see §5). A dispatch whose worst-case exposure exceeds this is denied before dispatch. |
| `spend.maxPerStageMinor` | integer ≥ 0 | Cap per stage, summed over its dispatches, fallbacks and repairs, counted at reservation (worst-case) value before dispatch and at settled actual value after settlement. |
| `spend.reservationTtlSeconds` | positive integer | How long a reservation may stay `unknown` awaiting reconciliation before the stage must stop resumably. It never auto-releases to spend. |
| `spend.reservationBasis` | `"worst-case-upper-bound"` | The only permitted value. Every reservation must cover the worst-case upper bound of exposure for its dispatch over **all billable dimensions** — exact/upper-bound input tokens (prompt + scoped context + tool schemas + cached reads/writes), enforced `maxOutputTokens`, and any per-request/tool fixed fees — enforced by request parameters and/or a provider-enforced cap (§5). An output-tokens-only bound is rejected. Estimate-only reservations are rejected at launch. |
| `spend.requireProviderEnforcedCap` | boolean | Must be `true` in `live-capped` mode: a paid dispatch is permitted only when the provider enforces a binding cap/limit for that request covering every billable dimension (e.g. input- and max-output-token limits at the reserved quantities, provider-side spend cap, fixed fees). The cap check + reservation write must additionally be a single atomic transactional/CAS operation serialized per Run and stage in the run ledger (§5); a non-atomic check-then-write path is rejected. Must be `false` in `offline` mode, where no paid dispatch and no reservation exist. |
| `tools.default` | `"deny"` | The only permitted value. Any other default is rejected at launch. |
| `tools.allowedPaths` | string[] | Project-scoped path prefixes a role may read/write. `..`, absolute escapes and other-project paths are denied even if listed. |
| `tools.byRole` | map role → `{allow[], deny[]}` | Per-role tool allowlist. `deny` wins over `allow`. Unlisted roles get no tools. |
| `tools.byStage` | map stage → `{allow[], deny[]}` | Per-stage restriction intersected with `byRole`. A tool must be allowed by both maps to run. |
| `providers.allowlist` | string[] | Provider adapter IDs permitted for this Run. Empty in offline mode except fake/local adapters. |
| `providers.fallback` | object | See §4. Fallback is disabled unless explicitly enabled. |
| `retries` | map error class → object | See §6. Every class has a ceiling; `0` means never retry. |
| `quality.requireSchemaValid` | boolean | Must be `true`. Schema-invalid output can never be committed as stage success. |
| `quality.requirePreviewPass` | boolean | Must be `true` for stages with a preview gate. |
| `quality.repair.maxAttemptsPerStage` | integer ≥ 0 | Bounded targeted-repair cap per stage. |
| `quality.repair.maxAttemptsPerRun` | integer ≥ 0 | Bounded targeted-repair cap for the whole Run. |
| `quality.repair.scope` | `"smallest-invalid-part"` | The only permitted scope. Whole-output regeneration is not repair. |
| `quality.thresholds` | object | Hard checks that must pass before commit (see §7). |
| `checkpoint.resumeWith` | `"same-pinned-inputs-or-superseding-policy-revision"` | The only legal resume contract. A checkpointed `ResumableStop` may resume either exactly (same Run revision, same policy, same pinned inputs) or by supersession (a new policy revision / new Run revision carrying the checkpoint forward). There is no third mode: neither in-place policy edit nor resume with different pinned inputs for an already-succeeded stage. |
| `checkpoint.allowSamePolicyResume` | boolean | Must be `true`. Exact resume of the same Run revision under the same pinned policy is permitted from a checkpoint. |
| `checkpoint.allowSupersedingPolicyRevision` | boolean | Must be `true`. A `ResumableStop` (e.g. `budget_exhausted`, `budget_overage_recorded`, `tool_denied`) may be superseded by a new policy revision — higher cap, amended allowlist/path scope — that resumes from the checkpoint without repeating succeeded stages. |
| `checkpoint.requireSamePinnedInputsForStageReuse` | boolean | Must be `true`. A completed stage may be reused across a superseding revision only when its pinned inputs are unchanged. Changed inputs for a stage require a new revision of that stage (and of its dependents); they are never silently substituted into a reused checkpoint (§1 invariant 6, §8). |

Unknown fields are rejected at launch. A Run whose policy fails validation never dispatches.

## 3. Allowed tools: default-deny, per role and stage, path-scoped

- Effective permission is an intersection: `roleAllow ∩ stageAllow ∩ allowedPaths ∩ ¬deny`. A request outside any one of these is denied before the tool handler runs — zero handlers invoked for a forbidden capability, matching the framework trial in [foundations.md](../foundations.md) §3.
- Denial is deterministic: `tool_denied` has a retry ceiling of `0` (see §6). Retrying the same call under the same policy will deny again.
- Path scope is the project boundary: references resolve only inside the pinned project revision. A forbidden marker from another project must appear in neither the request nor the trace (see §3 of foundations).
- Media child processes (Blender, FFmpeg) run as bounded child processes in per-run directories under the same allowlist; they are tools, not an escape from policy.

## 4. Providers, fallback routing, and the offline profile

- **Allowlist first.** Only `providers.allowlist` adapters may receive a dispatch. The policy pins provider/model profile per role where required; an unlisted provider is treated exactly like a denied tool.
- **Fallback only before side effects.** `providers.fallback.enabled`, `onlyBeforeSideEffects: true`, `maxFallbacksPerDispatch`, and an ordered `chain` of allowlisted providers. Fallback is permitted only when no paid request has been accepted and no partial output has been produced for that dispatch. Once a request is accepted (job ID issued) or partial output exists, fallback is forbidden: reconcile or stop (§5, Decision Table row 5).
- **Single fallback in the live example.** `run-policy.live-capped.json` allows at most one pre-side-effect fallback per dispatch, to the next allowlisted provider in `chain`. Repeated provider failure after fallback follows the retry ceiling for that error class, then `ResumableStop`.
- **Offline profile.** `mode: "offline"` + `allowPaidCalls: false` + `spend.*Minor: 0` + allowlist containing only fake/local adapters (recorded voice/effects, fake role and media adapters). Offline is the default rehearsal path and needs no credentials ([foundations.md](../foundations.md) §2). A live adapter appearing in an offline allowlist is a launch-time validation error, not a mid-run prompt.

## 5. Spend budgets and reservation accounting

Every paid dispatch follows the same ledger lifecycle. Work is keyed by run, stage, subject and input revision; attempts are recorded separately ([foundations.md](../foundations.md) §2).

**Binding maximum exposure (pre-dispatch).** The reservation check alone does not make a cap hard: an estimate can be undershot by the actual charge. Before dispatch, the caller must therefore establish a binding maximum exposure for the dispatch and reserve that worst-case upper bound, not a point estimate:

- Compute the worst-case upper bound from enforced request parameters, covering **all billable dimensions** of the dispatch — not output tokens alone. The bound must include, at exact or upper-bound quantities priced at the maximum applicable unit price: (a) input charges — exact/upper-bound input tokens for the prompt, scoped context, tool schemas, and cached reads/writes (cache-read and cache-write tokens where the provider bills them separately); (b) output charges — enforced `maxOutputTokens` (or the provider equivalent) × the maximum applicable unit price; and (c) any per-request fees and any per-tool fixed fees the dispatch can incur. Summing only output-token exposure (`maxOutputTokens` × unit price + fixed per-request fees) understates the bound whenever input or tool charges apply, and is prohibited. This uses `spend.reservationBasis: "worst-case-upper-bound"`. The dispatch request must actually carry those enforced parameters (including the input-token ceiling / exact input-token count for the bound and `maxOutputTokens`); advisory or client-side-only limits that the provider does not enforce do not establish a bound for any dimension.
- In `live-capped` mode (`spend.requireProviderEnforcedCap: true`), the provider must enforce a cap for the request covering every billable dimension above: a provider-side spend cap, hard input- and output-token limits at the reserved quantities, or an equivalent enforced ceiling per dimension (input tokens including cached reads/writes, output tokens, and fixed fees) such that the total charge cannot exceed the reserved bound. If no enforced bound exists for any billable dimension (the provider cannot cap the request, or the worst case for input tokens, output tokens, or fixed fees cannot be computed from enforced parameters), deny before dispatch (`budget_exhausted` with an `unboundable_exposure` detail, §9) — never dispatch on an estimate and hope settlement lands under the cap.
- The reservation amount is that worst-case upper bound over all billable dimensions. Check it against `maxPerDispatchMinor`, `maxPerStageMinor` and `maxTotalMinor` together with settled spend + live reservations (including retained unknown-cost reservations). If the worst case would exceed any cap, deny before dispatch (`budget_exhausted`, §9). Only then write intent + stable request key (job ID) + reservation durably and dispatch.
- **Atomic reservation (hard-cap enforcement under concurrency).** The cap check and the reservation write must be a single atomic transactional / compare-and-swap (CAS) operation on the run ledger, serialized per Run (and per stage within the Run), so the balance read, the checks against `maxPerStageMinor` and `maxTotalMinor`, and the reservation insert commit together or not at all. Concurrent workers must never both observe the same remaining balance from a non-atomic read-then-write and then collectively exceed `maxPerStageMinor` or `maxTotalMinor`. A worker whose CAS/transaction conflicts with a concurrent reservation must retry the whole check against the updated ledger or stop (deny, `budget_exhausted`, §9) — it must not dispatch on the stale balance it first observed. A non-atomic check-then-write reservation path is a policy violation, equivalent to an estimate-only reservation.

1. **Reserve before dispatch.** As above: bound the worst-case exposure over all billable dimensions (input tokens including cached reads/writes, enforced `maxOutputTokens`, per-request/tool fixed fees), verify the provider-enforced cap where required, then — in a single atomic transactional/CAS operation serialized per Run and stage in the run ledger — check all three caps against settled spend + live reservations + this worst-case reservation and write intent + stable request key + reservation durably before dispatch. On CAS/transaction conflict, retry the full check against the updated ledger or stop (`budget_exhausted`); never dispatch on a stale balance observed before a concurrent reservation (see *Atomic reservation* above).
2. **Settle on known outcome.** On a verified response, settle the reservation to the verified actual cost and release the unspent remainder. Settlement records the actual charge faithfully, even when it exceeds the reservation or a cap — the ledger is never clamped to the cap to make the books appear satisfied (see over-cap settlement below).
3. **Reconcile on recovery.** After a crash, look up the job ID / stable request key with the provider. Verified idempotency (same key ⇒ same single charge/job) is the only basis for replay.
4. **Unknowable outcome.** Retain the reservation (worst-case bound) in full, mark cost `unknown`, and stop resumably. The retained amount still counts against `maxTotalMinor`, so an unknowable charge can never be double-spent by a later dispatch. The join must not publish while any expected revision is blocked by an unknown outcome.
5. **Over-cap settlement (binding).** If the verified actual cost ever exceeds its reservation, or settled spend thereby pushes stage or total spend above `maxPerDispatchMinor` / `maxPerStageMinor` / `maxTotalMinor`, this is a budget overage, not a satisfied cap:
   - Record the actual cost faithfully in the ledger (reservation replaced by actual; no clamping, no remainder release against the overage).
   - Emit an explicit audit event `budget_overage_recorded` identifying run, stage, dispatch/job key, reserved bound, actual settled cost and the cap(s) breached. Where the overage also exhausts or breaches `maxPerStageMinor` / `maxTotalMinor`, additionally emit `budget_exhausted`. Both events are part of provenance.
   - Immediately enter `ResumableStop` (`reasonCode: budget_overage_recorded`, or `budget_exhausted` when a stage/total cap is breached/exhausted) and make no further paid dispatch under this Run revision — no retry, fallback, repair or next-stage paid call may proceed on the assumption that the cap held. A verified-valid output from the over-cap dispatch may still be committed as that stage's success (its provenance carries the overage events, and re-dispatch would risk a second charge), but the Run stops: the join must not publish until a superseding policy revision explicitly acknowledges the recorded overage and the carried-forward settled spend is re-validated against the new caps (§8, §9). Invalid output is never committed; its repair is halted by the same stop.
   - Recovery is only via supersession: launch a new policy revision that acknowledges the faithful actuals (higher caps and/or amended routing), with prior settled spend (including any overage amount) carried forward against the new caps, then resume from checkpoint (§8). Exact same-policy resume must not dispatch paid work while settled spend already breaches the pinned caps — the reservation check will deny (`budget_exhausted`) until supersession.
6. **Offline mode.** All caps are `0` and no reservation is ever created for fake/local adapters. Any code path that would reserve under `allowPaidCalls: false` is a bug and must deny before dispatch.

## 6. Retry ceilings and backoff per error class

A retry re-dispatches the *same* pinned input under a *new* attempt record and a *new* reservation (paid modes). Backoff is exponential with full jitter: `delay = min(cap, base × 2^attempt) × jitter`, additionally bounded by `maxElapsedSeconds` per dispatch sequence and by any provider `Retry-After` (capped, never exceeded downwards).

| Error class | Retry ceiling (live example) | Backoff | Notes |
| --- | --- | --- | --- |
| `provider_unavailable` (503/transport, before acceptance) | 2 same-provider retries, then fallback if authorized | base 1s, cap 30s, max elapsed 120s | Only before side effects / partial output. After acceptance this class does not apply — see `outcome_unknown`. |
| `rate_limited` (429, before acceptance) | 2 same-provider retries, then fallback if authorized | honor `Retry-After` up to 60s cap; else base 2s | A 429 after acceptance is unknowable, not retryable blindly. |
| `transient_io` (local child/process/network blip, known not accepted) | 2 retries | base 1s, cap 15s | Offline adapters use the same ceilings with zero spend. |
| `schema_invalid` | 0 blind retries | — | Handled as bounded `Repair` (§7), never as a same-input retry. |
| `preview_failed` | 0 blind retries | — | Handled as bounded `Repair` (§7). |
| `tool_denied` | 0 | — | Deterministic under this policy. Next safe operation is a new policy revision. |
| `budget_exhausted` / `budget_overage_recorded` | 0 | — | Deterministic against the pinned caps and the reserved worst-case bound (§5). Pre-dispatch denial and post-settlement overage both stop paid dispatch; recovery requires a superseding revision (§8). |
| `outcome_unknown` (crash after acceptance, unreconciled) | 0 blind retries | — | Reconcile first (§5). Blind replay would double-charge and double-submit. |

Exhausting a ceiling never loops and never prompts: fall back if authorized and still pre-side-effect, otherwise `ResumableStop` with reason `retries_exhausted` (or the class-specific reason in §9).

## 7. Quality thresholds and bounded repair

- **Commit gates (all must pass):** output validates against its schema; preview passes where gated; immutable content hash recorded; frame coverage is complete with no gaps/overlaps for `[start, end)` ranges; duration ≤ 300s (7,200 frames at 24 fps; 7,201 fails); decoded-file checks pass (audio track present, synchronized sound, readable final pose where required). Live example thresholds: `minPreviewScore: 0.8` is illustrative — the binding gates are the boolean hard checks above, which have no numeric slack.
- **Repair the smallest invalid part.** On schema failure or failed preview, repair only the invalid field/segment and its direct dependents whose inputs changed; rebuild only missing or corrupt work. Unaffected shots/dialogue are not regenerated. Repair still runs under the same tool/provider/budget authority and consumes the per-stage and per-Run repair caps.
- **Never publish invalid output.** If repair succeeds, the repaired artifact goes through the same commit gates before stage success. If the cap is exhausted, the stage stops resumably and nothing invalid is joined or published.

## 8. Non-interactive terminal and resumable states

Per-dispatch/stage decisions are exactly five: **`Success`**, **`Retry`**, **`Fallback`**, **`Repair`**, **`ResumableStop`**. Run-level states derived from them:

| Run state | Terminal? | Meaning |
| --- | --- | --- |
| `Succeeded` | Yes | All stages committed atomically; join published only with every expected revision present. |
| `ResumableStop` | No | Checkpoint durable; no dispatch in flight (or in-flight outcome reconciled/retained-unknown). Carries `reasonCode`, human-readable `reason`, and `nextSafeOperation`. Resume re-runs only incomplete stages — never repeats a succeeded stage, never re-submits an accepted paid job. Two legal resume modes (`checkpoint.resumeWith: "same-pinned-inputs-or-superseding-policy-revision"`): **(a) exact resume** — same Run revision, same pinned policy, same pinned inputs (`allowSamePolicyResume`); **(b) superseding resume** — a new policy revision (new Run revision) carrying the checkpoint forward (`allowSupersedingPolicyRevision`), e.g. higher caps after `budget_exhausted`/`budget_overage_recorded` or an amended allowlist after `tool_denied`. Under (b), completed stages are reused only when their pinned inputs are unchanged (`requireSamePinnedInputsForStageReuse`); settled spend, retained unknown reservations and any faithful overage actuals carry forward and are re-validated against the new caps before any new paid dispatch. Neither mode repeats a succeeded stage. |
| `Cancelled` | Yes | Operator cancelled. No new calls or output after cancellation. Distinct from failure: costs settle/retain per §5, checkpoint preserved for inspection. |

There is no `AwaitingHuman` state. Needing a human (new budget, new provider, missing asset, policy change) is expressed as a `ResumableStop` plus the exact next safe operation, to be executed by launching a new Run revision — not by prompting inside this one. Relaunching as a superseding revision is a resume of the checkpoint under mode (b) above, not a restart: it must present the checkpoint's committed stages (reusable only with unchanged pinned inputs), the carried-forward ledger (settled actuals including any `budget_overage_recorded` amounts, plus retained unknown reservations), and the new policy caps/allowlist against which that ledger is re-validated before dispatch. A validator must accept both mode (a) exact resume and mode (b) approved superseding continuation, and must reject any resume that repeats a succeeded stage, re-submits an accepted paid job, or reuses a stage whose pinned inputs changed.

## 9. Decision Table

One row per situation from [foundations.md](../foundations.md) §2. `ResumableStop` always carries an actionable `reasonCode` + `nextSafeOperation`; the Run resumes from checkpoint, never by repeating succeeded stages.

| # | Situation | Decision | Rule | `ResumableStop` reason / next safe operation |
| --- | --- | --- | --- | --- |
| 1 | Valid completion | **Success** | Verify immutable output (hash, schema, gates §7), then commit provenance + stage success atomically. Join only when all expected revisions exist; a missing expected revision blocks the join without failing completed stages. | — (join blocked ⇒ `join_incomplete`; next: resume only the missing stage) |
| 2 | Missing asset before dispatch | **Fallback** if an allowed substitute is pinned in policy; else **ResumableStop** | Substitute only if explicitly allowed for that asset/stage. Never fetch outside `allowedPaths` or another project. | `missing_asset_no_substitute`; next: pin/provide the asset (or an allowed substitute) in a new revision, then resume from this stage |
| 3 | Provider unavailable / rate-limited before dispatch | **Retry** (same provider, §6 ceilings) → **Fallback** (one authorized pre-side-effect hop, §4) → **ResumableStop** | Fallback/retry only while no request has been accepted and no partial output exists. | `provider_unavailable_no_fallback` / `rate_limited_no_fallback`; next: resume this dispatch when provider capacity returns, or launch a new revision with an amended allowlist |
| 4 | Schema validation failure or failed preview | **Repair** (smallest invalid part, §7 caps) → **Success** if gates pass; else **ResumableStop** | Repair consumes per-stage/per-Run caps. Repaired output re-enters the same commit gates. Invalid output is never published. | `repair_exhausted` (with `schema_invalid` / `preview_failed` detail); next: inspect the invalid part in checkpoint, fix input/skill revision, resume this stage |
| 5 | Crash after paid request accepted | Reconcile by job ID / stable request key → **Success**/**Retry** only if idempotency verified; else **ResumableStop** | Record intent + key + reservation before dispatch (§5). Replay only with verified idempotency (no second submission, no second charge). If unknowable: retain reservation, mark cost unknown. Join must NOT publish. | `outcome_unknown`; next: reconcile job `<key>` with provider, then either adopt its result or launch a new revision accepting the retained unknown cost |
| 6 | Budget exhausted (pre-dispatch) | **ResumableStop** (deny before dispatch) | Worst-case reservation (§5 binding maximum exposure) fails against total/stage/dispatch caps, including retained unknown reservations; or exposure cannot be bound by enforced request parameters / a provider-enforced cap (`unboundable_exposure`). No reservation is relied on as an estimate, no partial dispatch. | `budget_exhausted` (+ `unboundable_exposure` detail where applicable); next: approve a higher cap (or an enforceable bound) in a superseding policy revision, then resume from checkpoint (§8 mode b) without repeating succeeded stages |
| 7 | Tool denied by policy | **ResumableStop** (deny before handler runs) | Default-deny intersection (§3) fails, or `allowPaidCalls: false` would be violated. Zero handlers invoked; retry ceiling 0. | `tool_denied`; next: amend role/stage allowlist or path scope in a superseding policy revision, then resume from checkpoint (§8 mode b) without repeating succeeded stages |
| 8 | Retries exhausted | **ResumableStop** | §6 ceiling reached for the error class and no authorized fallback remains (or fallback also exhausted). Succeeded stages stay committed. | `retries_exhausted` (+ last error class); next: resume the failed stage from checkpoint (fresh attempt budget under a superseding revision if inputs/policy change, §8) |
| 9 | Actual charge exceeds reservation / caps (over-cap settlement) | **ResumableStop** (immediately, after faithful settlement) | Verified actual cost exceeds its worst-case reservation, or pushes settled stage/total spend above `maxPerDispatchMinor` / `maxPerStageMinor` / `maxTotalMinor` (§5). Record actual faithfully (never clamp), emit `budget_overage_recorded` audit event (+ `budget_exhausted` if stage/total caps breached/exhausted), stop all further paid dispatches in this revision. Valid output may commit as stage success with overage in provenance; join must not publish until supersession acknowledges the overage. | `budget_overage_recorded` / `budget_exhausted`; next: review recorded actuals, approve a superseding policy revision with caps re-validated against carried-forward settled spend (including the overage), then resume from checkpoint (§8 mode b) without repeating succeeded stages |

Reading the table: `Retry` and `Fallback` are transient decisions inside one stage attempt; `Repair` is a bounded loop inside the stage; `Success` commits the stage atomically; `ResumableStop` is the only failure exit, and it is always checkpointed, reasoned, and resumable without repeating completed work.

## 10. Examples

- [`examples/run-policy.offline.json`](examples/run-policy.offline.json) — zero paid calls, strict default-deny, fake/local adapters only. The rehearsal and CI profile.
- [`examples/run-policy.live-capped.json`](examples/run-policy.live-capped.json) — explicit spend cap, bounded retries, single pre-side-effect fallback, quality thresholds. Adapter IDs there are placeholders to pin at launch.

Both files must parse with `python3 -m json.tool`. Field semantics are defined in §2; per-file notes are in §11.

## 11. Validation checklist for a `RunPolicy` at launch

Reject the policy (no dispatch, no prompt) unless all hold:

- [ ] `version` supported; no unknown fields; `tools.default` is `"deny"`.
- [ ] `offline` ⇒ `allowPaidCalls: false`, all `spend.*Minor` are `0`, `spend.reservationBasis` is `"worst-case-upper-bound"`, `spend.requireProviderEnforcedCap` is `false`, allowlist is fake/local only.
- [ ] `live-capped` ⇒ `maxTotalMinor > 0` and `maxPerDispatchMinor ≤ maxPerStageMinor ≤ maxTotalMinor`; `spend.reservationBasis` is `"worst-case-upper-bound"` and `spend.requireProviderEnforcedCap` is `true` (every paid dispatch must carry enforced request parameters and/or a provider-enforced cap bounding its worst-case exposure over all billable dimensions — input tokens incl. cached reads/writes and tool schemas, enforced `maxOutputTokens`, per-request/tool fixed fees — and the reservation cap check + write must be atomic transactional/CAS, serialized per Run and stage, §5); fallback `chain ⊆ allowlist`.
- [ ] `checkpoint.resumeWith` is `"same-pinned-inputs-or-superseding-policy-revision"` with `allowSamePolicyResume: true`, `allowSupersedingPolicyRevision: true` and `requireSamePinnedInputsForStageReuse: true` (§8); any other resume contract is a launch error.
- [ ] Every error class in §6 has an explicit ceiling (missing class ⇒ launch error, not an implicit infinite retry).
- [ ] Repair caps are finite; `quality.requireSchemaValid` and `requirePreviewPass` are `true`; `repair.scope` is `"smallest-invalid-part"`.
- [ ] Every provider/tool named exists in the allowlists; `allowedPaths` stay inside the project boundary.

## 12. Non-goals and open validation

- This spec does not choose the workflow framework (ADK-Rust vs Rig trial, foundations §3), the queue/storage backend, or concrete provider/model IDs — those are pinned per Run at launch.
- Numeric thresholds (caps, backoff, `minPreviewScore`) are starting values. Validate against the offline recovery rehearsal and the framework trials before treating them as production limits.
- Pricing lookup, tax/VAT handling, and multi-currency Runs are out of scope for v0.1; single-currency integer minor units only.


