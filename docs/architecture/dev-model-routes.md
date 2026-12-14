# Development model routes (`dev-model-routes`)

**Status:** SLA-31 design artifact. This document and its examples define
*development* model routing only. They are not production configuration and
they are not verified endpoint IDs (see [foundations.md](../foundations.md),
"Development is separate").

## 1. Purpose

Slate is built by agents before it is run by the production pipeline. Those
development agents — the orchestrator that picks up issues, the worker that
authors skill packages, the workers that implement, test, research and
integrate, and the reviewer that checks their output — each need a model
route. This config makes those bindings **replaceable data**: changing which
model serves a development role is a config edit, never a code change and
never a production change.

The routing config lives under `docs/architecture/examples/dev-model-routes/`:

| File | Role |
| --- | --- |
| `dev-routes.v1.schema.json` | JSON Schema (v1) for a `dev-model-routes` config |
| `default-routes.json` | Default bindings conforming to that schema |
| `dry-run-transcript.json` | Worked dry-run traces, cases (a)–(e) |

## 2. Strict separation from production

This is the load-bearing rule of SLA-31:

- **Development routes are completely separate from production
  video-making model profiles.** `dev-model-routes` binds *development
  roles* (`orchestrator`, `skill_author`, …). Production `RunPolicy` binds
  *story roles* inside a `Run`. The two namespaces never share a config
  file, a type, or a lookup path.
- **The development routing config MUST NOT be imported into, or coupled
  with, the production `RunPolicy` or the production `RoleRunner`.** No
  production code path may read `dev-model-routes`, resolve a development
  role, or fall back to a development route. If a production profile is
  missing, that is a production configuration error — it is never papered
  over with a development model.
- Conversely, production profiles are never consulted when dispatching a
  development job. The development orchestrator is not part of the
  production binary (foundations §2).
- The schema encodes this rule (`separation.productionCoupling: "forbidden"`,
  `separation.forbiddenConsumers: ["RunPolicy", "RoleRunner"]`) so a config
  that claims production coupling is schema-invalid, and reviewers can grep
  for the coupling instead of trusting intent.
- `separation` is **required** at the top level of the schema: a config that
  omits the guard entirely is schema-invalid and must fail closed at load
  time. There is no valid `dev-model-routes` config without it.

## 3. Default role bindings

Defaults are preferences in `default-routes.json`, not hardcoding. Any role
binding can be replaced by editing the config value (and re-validating
against the schema); no source change is needed.

| Development role | Provider instance | Model | Reasoning | Notes |
| --- | --- | --- | --- | --- |
| `orchestrator` | `antigravity` | `gemini-4-neon` | — | Neon; coordinates issue pickup and dispatch |
| `skill_author` | `codex` | `gpt-6.3-astra` | `high` | GPT Astra; authors development skill packages |
| `implementer` | `muse` | `muse-ember-1.1` | `high` | Muse Ember |
| `architect` | `muse` | `muse-ember-1.1` | `high` | Muse Ember |
| `tester` | `muse` | `muse-ember-1.1` | `high` | Muse Ember |
| `researcher` | `muse` | `muse-ember-1.1` | `high` | Muse Ember |
| `integrator` | `muse` | `muse-ember-1.1` | `high` | Muse Ember |
| `reviewer` | `antigravity` | `gemini-4-neon` | — | Independent reviewer route; see §6 |

Every primary route and every fallback route **must** name a
`credentialRef` of the form `env:<VAR_NAME>`; the schema requires it on both
route definitions, so a route without one is schema-invalid. Only the
variable *name* is stored in config — never a secret value (see §4).

## 4. Pre-dispatch validation

No live dispatch happens until **all** of the following pass for the exact
route that will be used. A failure at any step is a pre-dispatch failure:
nothing has been sent, nothing has been spent, and the failure semantics of
§5 apply.

1. **Role resolves.** The requested role exists in `routes`. An unknown role
   is `ROUTE_UNAVAILABLE`, not a guess at a similar role.
2. **Exact provider instance.** The configured `providerInstanceId` must
   match a registered provider instance **exactly** (string equality). A
   route registered for instance `antigravity` does not silently run on any
   other instance that happens to serve a similar family.
3. **Exact model.** The configured `model` must be the exact model string
   the provider instance will be asked for (e.g. `muse-ember-1.1`). Family
   similarity, prefix matches and "latest" aliases do not count.
4. **Options.** `reasoningEffort` and any `options` object are validated
   against the schema (effort is an enum) and passed through verbatim. An
   option the target instance does not support is a pre-dispatch failure,
   discovered here — not a provider error after dispatch.
5. **Capability.** Every capability the route declares (for example
   `tool-use`, `structured-output`) must be supported by the exact
   provider instance + model pair.
6. **Credential availability.** The environment variable named by
   `credentialRef` must be present and non-empty. The check verifies
   availability only: the secret value is never read into logs, traces,
   transcripts, or the config file. A missing credential makes the route
   *unavailable before dispatch* (foundations §2: "provider unavailable
   before dispatch"). In dry-run mode this step is reported as
   `present`/`missing` from a simulated availability map; it never reads a
   real secret.
7. **Reviewer independence.** For `role: "reviewer"`, §6 is checked in
   addition: the route must declare `independence` explicitly, and the
   safeguards that mode requires (see §6) must be present and true. A
   reviewer route without an explicit mode, or with the wrong safeguard for
   its mode, is a pre-dispatch failure.

## 5. Resolution, fallback, and failure semantics

Resolution for a role is a short, deterministic walk:

1. Validate the primary route (§4). If it passes, dispatch to it.
2. If the primary is unavailable **before dispatch**, try each entry of
   that route's `fallbacks[]` **in order**, applying the same §4 validation
   to each. The first fallback that passes is dispatched to, and the trace
   records that a fallback was used and why the primary was skipped.
3. If the primary is unavailable and no configured fallback passes (or
   `fallbacks[]` is empty), **fail closed** with a structured error:

   ```json
   {
     "errorType": "RouteUnavailable",
     "code": "ROUTE_UNAVAILABLE",
     "role": "tester",
     "reason": "primary route unavailable before dispatch and no configured fallback is available",
     "dispatched": false
   }
   ```

Hard rules:

- **Never silently switch providers.** A model, provider instance, or
  credential may only be used if it is named in the role's route or in its
  `fallbacks[]`. There is no implicit "any model that works" behaviour, no
  family substitution, and no reuse of another role's route.
- **Fail closed, not fail weird.** `ROUTE_UNAVAILABLE` means *no* request
  was dispatched. The caller surfaces the error (with role, reason, and the
  next safe operation, e.g. "set `env:MUSE_API_KEY` or configure a
  fallback") and picks the work up again later. It must never wait for an
  interactive prompt or quietly continue on a different model.
- **Fallbacks are explicit config, shipped empty by default.** In
  `default-routes.json` the worker roles carry `"fallbacks": []` (fail
  closed). The reviewer carries fallbacks because §6 needs them. Adding a
  fallback is a visible config change a reviewer can approve or reject.
- A failure **after** dispatch (mid-stream error, schema-invalid reply) is
  not a routing fallback decision: it belongs to the caller's retry/repair
  policy, and any re-dispatch re-runs §4 validation from scratch.

## 6. Reviewer independence

The reviewer must not simply be the author wearing a different hat:

- The reviewer dispatch names the **author route** (the provider instance +
  model that produced the work under review).
- The reviewer route must declare its independence mode **explicitly**.
  `independence` is required on the reviewer route definition in the schema
  (enum: `"distinct-route"` | `"independent-step"`); a reviewer route
  without it is schema-invalid. Exactly one mode applies, and each mode
  carries its own mandatory safeguards, enforced by conditional schema
  constraints (`if`/`then`) and re-checked at resolution time (§4 step 7):
  - **`independence: "distinct-route"`** — the selected reviewer route must
    **differ** from the author route (provider instance or model).
    `mustDifferFromAuthorRoute` is required and must be `true`. At
    resolution, if the primary reviewer route equals the author route, the
    resolver walks the reviewer's `fallbacks[]` in order and selects the
    first configured fallback that differs from the author route (each
    fallback still passes §4 in full, including a required `credentialRef`).
    If no configured route differs, resolution fails closed with
    `ROUTE_UNAVAILABLE`.
  - **`independence: "independent-step"`** — the review runs as a recorded
    independent step, even if the route coincides with the author route.
    `freshSession: true` and `noAuthorContextCarryover: true` are both
    required. At resolution, the runtime must start the review in a fresh
    session, must not carry over the author transcript or scratch context,
    and must record the independence basis in the trace. If either flag is
    absent or not `true`, resolution fails closed before dispatch.
- The runtime validation/resolution rule is therefore: read `independence`
  first; branch on its value; enforce that branch's safeguards; in
  `distinct-route` mode also compare provider instance and model against
  the author route and walk `fallbacks[]` as above. There is no implicit
  or inferred mode — an absent or unrecognised `independence` value never
  resolves to a dispatch.
- With the shipped defaults this is satisfied mechanically: the reviewer
  primary is Neon (`antigravity` / `gemini-4-neon`) with
  `independence: "distinct-route"` and `mustDifferFromAuthorRoute: true`,
  which differs from both Muse Ember implementers and GPT Astra skill
  authors; reviewing Neon orchestrator output falls through to the
  configured Astra fallback.

## 7. Dry-run transcript

`dry-run-transcript.json` records resolution traces with **no live
dispatch and no credential reads**. Simulated availability is stated per
case. The five required cases:

| Case | Scenario | Outcome |
| --- | --- | --- |
| (a) | Skill change → `skill_author` | Routed to GPT Astra (`codex` / `gpt-6.3-astra`, high) |
| (b) | Implementation task → `implementer` | Routed to Muse Ember (`muse` / `muse-ember-1.1`, high) |
| (c) | Independent review → `reviewer` | Routed to the reviewer route; independence check vs. the Muse Ember author passes |
| (d) | Primary unavailable, fallback configured | Primary skipped pre-dispatch; explicitly configured fallback selected and recorded |
| (e) | Route unavailable, no fallback | Structured `ROUTE_UNAVAILABLE` error; `dispatched: false` (fail closed) |

## 8. Replacing a route

1. Edit only the route's `providerInstanceId`, `model`,
   `reasoningEffort`/`options`, `capabilities`, `credentialRef`, or
   `fallbacks[]` in the config. No code change, and no production file is
   touched.
2. Validate the file against `dev-routes.v1.schema.json`.
3. Re-run a dry-run trace for the affected role and confirm the selected
   route, the §4 checks, and any fallback behaviour read as intended.
4. If the replacement makes `reviewer` coincide with an authoring route,
   confirm the §6 walk still yields an independent reviewer.

## 9. Validation

All JSON artifacts in this directory must parse cleanly:

```sh
python3 -m json.tool docs/architecture/examples/dev-model-routes/dev-routes.v1.schema.json > /dev/null
python3 -m json.tool docs/architecture/examples/dev-model-routes/default-routes.json > /dev/null
python3 -m json.tool docs/architecture/examples/dev-model-routes/dry-run-transcript.json > /dev/null
```

Schema validation of a config against `dev-routes.v1.schema.json` is the
dispatcher's job at load time; the command above proves the artifacts
themselves are well-formed JSON. Provider instance and model IDs above are
configuration preferences until an opt-in live check verifies an endpoint
(SLA-32); they are never production assignments.

## 10. Non-goals

- No production model profiles, production `RunPolicy` fields, or
  `RoleRunner` behaviour are defined or modified here.
- No secret values, endpoint keys, or account identifiers are stored in
  these files — `credentialRef` names an environment variable only.
- No provider is contacted by the dry-run transcript; it is a fixture for
  reviewing routing decisions offline, consistent with the offline-first
  verification rule in `README.md`.
