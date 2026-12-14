# Production data and handoffs: versioned contracts (Contract v1)

**Status:** SLA-39 design artifact. This document and its examples specify
the versioned production data and handoff contracts for Slate. They are
formalised from [foundations.md](../foundations.md) and the
[product contract](../specs/product-contract.md) (SLA-26); the worked
*Last Drop* timing comes from the story and explainer storyboards in
`fixtures/last-drop/`. This document defines data contracts only: no
storage, framework, or model-profile behaviour is specified here.

## 1. Purpose

Slate hands production data between stages — outline to setup, setup to
timed chunks, chunks to shots and sound, shots to render and mix, and the
finished cut to its provenance record. Each handoff is a **bundle** that
names exactly what it pins, what it was derived from, and which contract
version describes it. A bundle that cannot be validated is never handed
on: the smallest invalid part is reported with a structured error code so
it can be repaired, and nothing invalid is published.

The contract lives under
`docs/architecture/examples/production-data/`:

| File | Role |
| --- | --- |
| `production-handoff.v1.schema.json` | JSON Schema for a Contract v1 production handoff bundle (`schemaVersion: 1`) |
| `valid-two-chunk-handoff.json` | Valid two-chunk example for *The Last Drop*: `[0, 120)` + `[120, 360)` at 24 fps, untimed Chunk 0, three shots |
| `invalid-duplicate-ids.json` | Duplicate `beatId` across chunks; rejected with `DUPLICATE_BEAT_ID` |
| `invalid-dangling-speaker.json` | Line attributed to a speaker resolved nowhere; rejected with `UNKNOWN_SPEAKER` |
| `invalid-unsupported-version.json` | `schemaVersion: 99`; rejected at version dispatch before v1 schema validation |
| `invalid-timed-setup.json` | Chunk 0 wrongly carrying a `frameRange`; rejected with `TIMED_SETUP` |
| `expected-outcomes.json` | Each fixture mapped to its exact pass/fail result, pipeline stage, and structured error code |

## 2. Stable typed identifiers

Every entity in a bundle carries a stable, typed identifier. IDs never
change meaning between revisions, are never reused for a different thing,
and are matched by exact string equality — never by prefix, family, or
case-folded similarity.

| Field | Pattern (schema `$defs`) | Meaning |
| --- | --- | --- |
| `projectId` | `proj:<slug>` | One project boundary, e.g. `proj:last-drop-world` |
| `shortId` | `short:<slug>` | One short inside the project, e.g. `short:last-drop` |
| `runId` | `run:<slug>` | One attempt at a specific short revision |
| `setupId` | `setup:<slug>` | The Chunk 0 setup record; pinned references to it are `<setupId>@<setup.revision>` exactly, matched by §8 step 13 |
| `chunkId` | `chunk:0` (setup only); `chunk:<n>` with `n >= 1` (timed only) | Role-locked: `setup.chunkId` is exactly `chunk:0`, a timed chunk's `chunkId` is a nonzero `chunk:<n>`; timed chunks in array order must form the exact sequence `1..=N` with `chunks[i].index == i + 1` and `chunks[i].chunkId == "chunk:<i + 1>"` (§8 step 11) |
| `beatId` | `beat:<slug>` | One story beat; unique across the whole short (`DUPLICATE_BEAT_ID`, §8 step 4) |
| `shotId` | `shot:<n>` | One shot on the timeline; unique bundle-wide (`DUPLICATE_ENTITY_ID`, §8 step 4) |
| `lineId` | `line:<slug>` | One attributed line inside a shot; unique bundle-wide (`DUPLICATE_ENTITY_ID`, §8 step 4) |
| `attemptId` | `attempt:<slug>` | One model attempt on the Run; unique across `run.modelAttempts[]` (`DUPLICATE_ATTEMPT_ID`, §8 step 4) |
| `speakerId` | `speaker:<slug>` | One speaker identity resolved by Chunk 0 or the pinned directory; globally unique across the union of `pinnedDirectory.speakers[]` and `setup.resolvedSpeakers[]` (Chunk 0's local speakers) — a repeat across or within sources emits `DUPLICATE_ENTITY_ID` (§8 step 4) |
| `artifactId` | `artifact:<slug>` | One immutable artifact, always paired with its `contentHash` and project-scoped `grantRef`; unique across `artifacts[]` (`DUPLICATE_ARTIFACT_ID`, §8 step 4) |

Two identifier rules apply to **every** ID and reference field in the
schema, without exception:

- **No line terminators.** Each typed ID, pinned reference, grant
  reference, and content hash carries
  `"not": { "pattern": "[\\r\\n\\u2028\\u2029]" }`, so a value containing
  CR, LF, U+2028, or U+2029 anywhere — including a trailing terminator
  smuggled in by a text pipeline — is schema-invalid. IDs are single-line
  tokens; they are never trimmed, escaped, or repaired into validity.
  The same ban applies to `entryState` and `exitState` map keys (see
  below).
- **Typed patterns; fixed-shape objects are closed, keyed state maps
  are not.** Each ID has its own anchored pattern. Every fixed-shape
  object in the schema sets `"additionalProperties": false`: an unknown
  field on a fixed-shape object is invalid in v1, and additive fields
  arrive only with a new schema version (§7). The only exceptions are
  the keyed state maps `entryState` and `exitState` on timed chunks:
  they are not fixed-shape objects, so they do not set
  `"additionalProperties": false`. Instead they allow only validated
  pinned subject-reference keys via
  `"propertyNames"` — `pinnedRef` syntax (e.g. `bead@3`) plus
  `"not": { "pattern": "[\\r\\n\\u2028\\u2029]" }`, so a key containing
  a line terminator is schema-invalid — and string values via
  `"additionalProperties": { "type": "string" }`. Both maps are
  **required on every timed chunk** (`timedChunk.required` in the
  schema): a chunk that declares no facts at a boundary carries the
  empty object `{}`, never an omitted map, so no chunk can silently
  skip the continuity reconciliation of §8 step 14. Schema shape is
  not resolution: step 14 additionally requires every such key to be
  a **stateful scene subject** declared by Chunk 0 — a prop, asset,
  cast member, or `localOverrides` subject — not merely any entry of
  `setup.resolvedRefs`: stateless rules and rigs resolved there
  (e.g. `camera:*`, `motion-*`, `light:*`, `sfx:*`) carry no
  chunk-boundary story state and must never appear as state keys (§8).

An `artifact` object bundles its `artifactId` with a `contentHash` of the
form `sha256:` plus 64 lowercase hex digits, a positive `sizeBytes`, the
`producingStage`, a `grantRef` of the form
`grant:proj:<slug>@<revision>` scoping read authorization to the project,
and pinned `upstreamRefs`. The same hash always denotes the same bytes;
correcting content produces a new artifact with a new hash, never an
in-place edit. An `artifactId` is declared **once** in `artifacts[]`: a
second declaration of the same `artifactId` — even a byte-identical
repeat, and a fortiori a conflicting repeat with a different
`contentHash`, grant, or `upstreamRefs` — selects neither object
deterministically downstream, so step 4 (§8) rejects **any** duplicate
`artifactId` with `DUPLICATE_ARTIFACT_ID` before publication.

**Artifact grants are bound to the pinned project (mandatory semantic
rule).** The schema pattern on `grantRef` checks shape only; JSON Schema
cannot compare one field against another. Every artifact's `grantRef`
MUST therefore also match the handoff's pinned project scope exactly,
as `grant:<projectId>@<projectRevision>` using the top-level
`projectId` and `projectRevision` (for example
`grant:proj:last-drop-world@1` on `proj:last-drop-world` revision 1).
Validation step 10 (§8) enforces this cross-field equality for every
artifact. A cross-project grant such as `grant:proj:another-project@7`,
or a grant for the right project at the wrong revision, is rejected
with the structured error code `ARTIFACT_GRANT_PROJECT_MISMATCH` —
never silently accepted, rewritten, or scoped down to the pinned
project.

## 3. Chunk boundaries are story boundaries, not model calls

Story and chunk boundaries are **strictly independent of model calls**.
A chunk is a span of story work — a set of beats split at natural points
in the timeline — and is neither a shot nor a model call (foundations §1;
product contract §3). Concretely:

- Timed chunks `1..N` split at natural beats, never mid-line and never
  duplicating a beat. If one beat is too large for one call, its *work*
  is broken into smaller calls without duplicating the beat; the chunk
  boundaries do not move.
- Model attempts and calls are recorded **separately, on the `Run`**
  (`run.modelAttempts[]`, each with an `attemptId`, role, pinned
  `modelRef`, outcome, and required non-empty pinned `upstreamRefs`). One chunk may be drafted by several attempts
  (parallel shot writes plus a repair, as in the valid fixture's
  `chunk:2`), and one attempt may draft only part of a chunk. An attempt
  may name a `chunkId` for traceability (resolved at step 15, §8);
  that link never makes the chunk a call boundary and never derives
  chunk boundaries from the attempt list. Each `attemptId` is declared
  once per run: a repeat in `run.modelAttempts[]` is rejected at
  step 4 with `DUPLICATE_ATTEMPT_ID` (§2, §8).
- A retry of a run reuses the same pinned inputs. Changed inputs produce
  a new short revision, never a mutated run or a silently re-cut chunk.

## 4. Chunk 0 (`setup`) has no time range

Chunk 0 is untimed setup: it resolves recurring identities, cast
variations, voices, sets, lighting anchors, and prop states, and
reconciles references before dialogue is written. It occupies **zero
screen time** — zero frames, zero speech, and zero captions belong to
the edit from Chunk 0 (product contract §5).

The v1 schema enforces this three ways, and the invalid fixture proves
each is load-bearing:

1. `setup.frameRange` is forbidden by an always-false property schema
   (`"not": {}`) and by an explicit
   `allOf: [{ "not": { "required": ["frameRange"] } }]` clause.
2. `setup.durationFrames` and `setup.durationSeconds` are likewise
   forbidden: setup may not carry any duration, only the constant-zero
   counters `screenTimeFrames: 0`, `speechInEditFrames: 0`, and
   `captionsInEdit: 0`.
3. Setup is a separate top-level object, never an entry in `chunks[]`,
   so it cannot enter the timeline coverage calculation at all.

Assigning any frame range, duration, screen time, speech, or captions
to Chunk 0 is rejected with the structured code `TIMED_SETUP` (§8). The
classification is 1-to-1 with the schema and pipeline: **any**
schema or semantic failure on `setup.frameRange`,
`setup.durationFrames` (likewise `setup.durationSeconds`),
`setup.screenTimeFrames`, a nonzero `setup.speechInEditFrames`, or a
nonzero `setup.captionsInEdit` — that is, any timing, screen-time,
edit-speech, or caption violation on `setup` — is classified as
`TIMED_SETUP`, never as the generic `SCHEMA_INVALID`. The setup chunk
identifier is likewise role-locked: `setup.chunkId` must be exactly
`chunk:0`, and a timed chunk must never carry `chunk:0` (§2, §8).

## 5. Time: integer frames `[start, end)` at positive `fps`

All timing is integer frame ranges `[start, end)`: `start` is included,
`end` is exclusive, the frame count is `end - start`, and the last
displayed frame is `end - 1`. Every `frameRange` in the schema requires
`start >= 0`, `end >= 1`, and `"endExclusive": true`.

- `fps` is a positive integer (`minimum: 1`). A string such as `"24"` is
  schema-invalid; values are never coerced (§7).
- Duration must satisfy `0 < totalFrames <= fps * 300` — strictly
  positive, at most 300 seconds inclusive. At 24 fps, `[0, 7200)` passes
  and 7,201 frames fail. Both bounds live in the one semantic duration
  check (step 7, `DURATION_OUT_OF_RANGE`): the schema sets
  `"minimum": 0` on `totalFrames` (integer type only), so
  `totalFrames: 0` passes schema validation and reaches step 7, where
  it is rejected as `DURATION_OUT_OF_RANGE` exactly like an overlong
  cut — not as a step-3 `SCHEMA_INVALID`.
- Timed chunks `1..N` must cover `[0, totalFrames)` exactly, with no
  gaps and no overlaps. `[0, 120)` followed by `[120, 360)` is exact
  coverage: frame 120 belongs only to the second range.
- Nested ranges stay inside their parents: every shot and beat inside
  a timed chunk MUST satisfy
  `chunk.start <= item.start < item.end <= chunk.end`, the shots
  inside each chunk MUST partition the chunk's `[start, end)` with no
  gaps and no overlaps, and every beat and line MUST stay inside its
  enclosing shot (and thereby its chunk) and within
  `[0, totalFrames)`. Escapes are rejected at step 9 (§8) with
  `TIMELINE_RANGE_OUT_OF_BOUNDS` (containment) or
  `TIMELINE_COVERAGE_INVALID` (shot partition), never silently
  re-cut or clamped into the chunk.
- An empty cut (`totalFrames` of 0, or `[0, 0)`) is rejected.
- A synchronized audio track is required (`audioTrack.present: true`).
  Silent characters are valid and need no lines; a missing audio track
  is rejected. Non-speech foley and ambient sound satisfy the track
  requirement, as in the valid fixture's `foley-ambient` track.

The valid fixture is the reference cut at 24 fps: chunk `chunk:1`
covers `[0, 120)`, chunk `chunk:2` covers `[120, 360)` with shots
`shot:2` `[120, 240)` and `shot:3` `[240, 360)`, contact click at frame
228 inside `beat:contact-click`, final hold `beat:final-hold`
`[336, 360)`, last displayed frame 359.

## 6. Revision pinning and parent references

Nothing in a bundle floats at "latest". Every cross-reference is pinned
either by an integer revision field or by an `@rev` reference with a
positive integer revision (`pinnedRef`: `name@<revision>`, e.g.
`proj:last-drop-world@1`, `short:last-drop@1`, `sound:contact-click@1`,
`bead@3`):

- The bundle pins `projectId` + `projectRevision` + `projectRef` and
  `shortId` + `shortRevision` + `shortRef`. The short resolves every
  project reference against exactly that directory revision. The
  three-part pins MUST agree exactly (mandatory semantic rule):
  `projectRef` MUST equal `"<projectId>@<projectRevision>"` and
  `shortRef` MUST equal `"<shortId>@<shortRevision>"` (for example
  `proj:last-drop-world@1` on `proj:last-drop-world` revision 1, and
  `short:last-drop@1` on `short:last-drop` revision 1). Where the pins
  repeat — `run.projectRef` and `run.shortRef`, and
  `pinnedDirectory.projectRef` with `pinnedDirectory.revision` against
  `projectRevision` — the repeats MUST equal the top-level pins
  exactly. JSON Schema checks each field's shape only and cannot
  compare across fields, so validation step 12 (§8) enforces this
  equality; any contradiction is rejected with
  `REVISION_PIN_MISMATCH`, never silently accepted or rewritten.
- `pinnedDirectory` records the pinned directory revision and the
  speakers it defines.
- Every derived thing names its parents in `upstreamRefs`: the bundle,
  the setup, each timed chunk, each model attempt, and each artifact.
  Upstream entries are pinned references, so a handoff always states the
  exact input revisions it was derived from. A model attempt's
  `upstreamRefs` is required with at least one entry (schema-enforced).
  Any `setup:*` upstream reference MUST name the declared Chunk 0 setup
  record exactly, as `"<setupId>@<setup.revision>"` built from the
  declared `setup.setupId` and the declared authoritative
  `setup.revision` (a required positive integer): with
  `setup.setupId: "setup:last-drop-chunk0"` and `setup.revision: 1`
  every setup parent reference is `"setup:last-drop-chunk0@1"`, never a
  similarly-prefixed id such as `"setup:last-drop@1"` and never a
  different revision such as `"setup:last-drop-chunk0@999"` (matched by
  exact string equality against the declared revision, §8 step 13,
  `SETUP_REFERENCE_MISMATCH`).
- Short-local overrides (`setup.localOverrides[]`) live only inside the
  short. Publishing a local entry upward creates a new directory
  revision for future runs; it never mutates the pinned revision
  (product contract §6).
- **Every reference resolves (mandatory semantic rule).** Pinned shape
  is not resolution. Step 15 (§8) requires **every** reference-bearing
  field — every `upstreamRefs` array (bundle, setup, timed chunks,
  model attempts, artifacts), `shots[].subjectRefs`,
  `shots[].audioCueRefs`, `run.modelAttempts[].chunkId`,
  `run.modelAttempts[].outputArtifactIds`, and the declaration fields
  listed in §8 — to resolve, by exact string equality, to an entity
  declared in this bundle (the pinned `projectRef`/`shortRef`,
  `"<setupId>@<setup.revision>"`, the declared chunks, shots, beats,
  lines, speakers, attempts and artifacts, `setup.resolvedRefs`, or
  `setup.localOverrides` `with`/`replaces`) or to an entry of the
  pinned project directory revision brought into the bundle by a
  declaration field. An imported directory reference
  (`setup.resolvedRefs`, a speaker's `speakerRef`/`voiceRef`, etc.)
  MUST resolve against the **authoritative `pinnedDirectory` catalog
  for `projectRef`** at the pinned revision: the catalog entry at
  exactly that pinned ref must exist and be owned by `projectRef`.
  String-prefix matching is never sufficient — an entry that merely
  shares the `proj:` prefix (or any other prefix) with the pinned
  project, or that Chunk 0 merely declares, is rejected when the
  authoritative catalog does not own it for `projectRef` (§8 step 15).
  A dangling reference such as
  `artifact:missing@1`, and a cross-project reference such as
  `set:other-project@1` in `subjectRefs`, resolve nowhere and are
  rejected with `UNRESOLVED_REFERENCE`, never silently dropped,
  rewritten, or read outside the pinned project.

## 7. Schema versioning and upgrade policy

- **Explicit version.** Every bundle carries an integer `schemaVersion`.
  Contract v1 is `schemaVersion: 1` with
  `contract: "slate.production-handoff"`, described by
  `production-handoff.v1.schema.json`.
- **Dispatch before validation.** Readers read `schemaVersion` first and
  select the schema for that version. An unsupported version — `99`, a
  string, a missing field — is rejected with
  `UNSUPPORTED_SCHEMA_VERSION` **before** the v1 schema runs. The schema's
  own `"const": 1` is a backstop, never the dispatch mechanism.
- **Strict rejection, never silent coercion.** Unknown versions are
  refused outright. Within v1, wrong types (string `fps`), unknown
  fields on fixed-shape objects (`additionalProperties: false`; the
  keyed `entryState`/`exitState` maps are the §2 exception, admitting
  only `propertyNames`-validated keys), unpinned references where a
  pinned reference is required, and line terminators in IDs and
  state-map keys are all invalid. No reader may default, coerce, trim,
  drop, or guess its way from an invalid bundle to a valid one.
- **Additive migrations only, via documented migrators.** Schema change
  means a new `schemaVersion` plus a documented, tested migrator
  (`v1 -> v2`, then chained in order). A migrator is a pure, named
  transform: it states exactly which fields it adds, renames, or maps,
  and upgrades are additive — v2 may add fields, but dropping or
  redefining a v1 field's meaning belongs in the migrator's contract,
  never in silent reader behaviour. A v1 reader rejects v2 bundles at
  dispatch; a v2 reader reads v1 bundles only through the migrator
  chain. There is no implicit forward or backward compatibility.

## 8. Validation pipeline and structured error codes

Validation is a fixed, ordered pipeline. Earlier stages run first, and
the first failure stops the pipeline with that stage's structured error
code, so every invalid bundle produces exactly one declared code:

| Step | Stage | Error code | Rule |
| --- | --- | --- | --- |
| 1 | `json-parse` | `INVALID_JSON` | The file parses as JSON |
| 2 | `version-dispatch` | `UNSUPPORTED_SCHEMA_VERSION` | `schemaVersion` is the integer 1, checked before any v1 schema work |
| 3 | `schema` | `SCHEMA_INVALID` (or `TIMED_SETUP` for any timing/screen-time/edit-speech/caption failure on `setup`) | Validates against `production-handoff.v1.schema.json`; `setup.chunkId` must be `chunk:0`, each timed `chunkId` must match `^chunk:[1-9][0-9]*$`, and every timed chunk must carry both `entryState` and `exitState` (required; an empty object declares no facts, omission is schema-invalid) |
| 4 | `semantic-duplicate-entity-ids` | `DUPLICATE_BEAT_ID` / `DUPLICATE_ARTIFACT_ID` / `DUPLICATE_ATTEMPT_ID` / `DUPLICATE_ENTITY_ID` | Entity IDs unique bundle-wide, checked in this sub-order: (a) `beatId` across all chunks/shots — duplicate emits `DUPLICATE_BEAT_ID` (the `invalid-duplicate-ids.json` outcome); (b) `artifactId` across `artifacts[]` — any repeat, conflicting or identical, emits `DUPLICATE_ARTIFACT_ID`; (c) `attemptId` across `run.modelAttempts[]` — any repeat emits `DUPLICATE_ATTEMPT_ID`; (d) `shotId` bundle-wide, `lineId` bundle-wide, and `speakerId` **globally across the union of both speaker sources** (`pinnedDirectory.speakers[]` ∪ `setup.resolvedSpeakers[]`, Chunk 0's local speakers) — any repeat within either source or across the two sources, whether the two definitions are identical or conflicting, emits `DUPLICATE_ENTITY_ID`; a `speakerId` is declared in exactly one source. Timed `chunkId`/`index` uniqueness is step 11 (`CHUNK_ID_INDEX_MISMATCH`), not this step |
| 5 | `semantic-unknown-speaker` | `UNKNOWN_SPEAKER` | Every line `speakerId` resolves in Chunk 0 or the pinned directory |
| 6 | `semantic-run-id` | `RUN_ID_MISMATCH` | Top-level `runId` equals `run.runId` |
| 7 | `semantic-duration` | `DURATION_OUT_OF_RANGE` | `0 < totalFrames <= fps * 300` |
| 8 | `semantic-frame-range` | `FRAME_RANGE_INVALID` | Every `frameRange` has `end > start` |
| 9 | `semantic-timeline` | `TIMELINE_GAP` / `TIMELINE_OVERLAP` / `TIMELINE_RANGE_OUT_OF_BOUNDS` / `TIMELINE_COVERAGE_INVALID` | Timed chunks cover `[0, totalFrames)` exactly; every shot and beat inside a timed chunk satisfies `chunk.start <= item.start < item.end <= chunk.end`, shots partition each chunk's `[start, end)`, and every beat/line stays inside its enclosing shot/chunk and within `[0, totalFrames)` |
| 10 | `semantic-artifact-grant` | `ARTIFACT_GRANT_PROJECT_MISMATCH` | Every artifact `grantRef` equals `grant:<projectId>@<projectRevision>` (§2) |
| 11 | `semantic-chunk-id-index` | `CHUNK_ID_INDEX_MISMATCH` | Timed chunks in array order form the exact unique contiguous sequence `1..=N`: for every position `i` (0-based), `chunks[i].index == i + 1` and `chunks[i].chunkId == "chunk:<i + 1>"`. Duplicate or non-contiguous indexes (e.g. two chunks with `index: 1`, or indexes `1, 3`) are rejected, never renumbered |
| 12 | `semantic-revision-pins` | `REVISION_PIN_MISMATCH` | `projectRef` equals `"<projectId>@<projectRevision>"` and `shortRef` equals `"<shortId>@<shortRevision>"`; repeated pins `run.projectRef`/`run.shortRef` and `pinnedDirectory.projectRef` (with `pinnedDirectory.revision` vs `projectRevision`) equal the top-level pins exactly (§6) |
| 13 | `semantic-setup-reference` | `SETUP_REFERENCE_MISMATCH` | Every `setup:*` upstream reference equals the exact declared `"<setup.setupId>@<setup.revision>"` by exact string equality (§6) |
| 14 | `semantic-chunk-continuity` | `UNKNOWN_STATE_SUBJECT` / `CHUNK_CONTINUITY_MISMATCH` | Two ordered parts. (1) Subject resolution: every key in every timed chunk's `entryState` and `exitState` must resolve by exact string equality to a **stateful scene subject** declared in `setup.resolvedRefs` or `setup.localOverrides` (`with`/`replaces`) — a prop, asset, cast member, or local override carrying story state across a chunk boundary (in the valid fixture, only the props `bead@3` and `flower@1`). Stateless rules/rigs resolved in `setup.resolvedRefs` — `camera:*`, `motion-*`, `light:*`, `sfx:*` (and sound cues) — are **not** state subjects and must never be state-map keys, even though they resolve as imports. An unresolved/typo key such as `bead@4`, or a stateless key such as `camera:vertical-9x16@1` or `motion-ltr@1`, is rejected with `UNKNOWN_STATE_SUBJECT` **before** any boundary comparison. (2) Full carryover: for every adjacent timed chunk pair `(chunks[i], chunks[i + 1])` in array order, `chunks[i].exitState.keys() ⊆ chunks[i + 1].entryState.keys()` and every carried value must be exactly equal (`chunks[i].exitState[k] == chunks[i + 1].entryState[k]`); an omitted key — including an empty `{}` `entryState` after a non-empty `exitState` — is rejected with `CHUNK_CONTINUITY_MISMATCH`. In v1 Chunk 0 declares no initial-state map, so `chunks[0].entryState` is the initial timed state and no Chunk 0 comparison applies (its keys must still resolve) |
| 15 | `semantic-referential-integrity` | `UNRESOLVED_REFERENCE` | Every reference-bearing field resolves by exact string equality to an entity declared in this bundle or to an entry of the pinned project directory revision brought in by a declaration field. Every imported directory ref (`setup.resolvedRefs`, `speakerRef`, `voiceRef`, `modelRef`, etc.) MUST resolve against the **authoritative `pinnedDirectory` catalog for `projectRef`** at the pinned revision — the exact pinned ref must be a catalog entry owned by `projectRef`; any entry not owned by `projectRef` (or absent at that revision) is rejected, never accepted on mere `proj:` string-prefix matching or on Chunk 0's say-so (§8 precise statement below). Fields already owned by an earlier specific step keep that step's code (`speakerId` step 5, `grantRef` step 10, revision pins step 12, `setup:*` upstream refs step 13, state keys step 14); this step owns every remaining reference and emits `UNRESOLVED_REFERENCE` for a dangling or cross-project reference such as `artifact:missing@1` or `set:other-project@1` |

Two classification rules matter for the fixtures. First, the
`TIMED_SETUP` classification matches the schema and this pipeline
1-to-1: **any** schema or semantic failure on `setup.frameRange` (the
always-false property or the `not`-required clause),
`setup.durationFrames` (likewise `setup.durationSeconds`),
`setup.screenTimeFrames`, a nonzero `setup.speechInEditFrames`, or a
nonzero `setup.captionsInEdit` is reported as the specific code
`TIMED_SETUP`, not the generic `SCHEMA_INVALID` — that is, any timing,
screen-time, edit-speech, or caption violation on `setup`, at whichever
pipeline stage it is detected. The `invalid-timed-setup.json` fixture
proves the `frameRange` case; the same rule covers a nonzero
`speechInEditFrames` or a nonzero `captionsInEdit` identically. Second,
steps 4–15 are semantic because JSON Schema cannot express them
(bundle-wide entity-ID uniqueness, speaker resolution against two sources,
duration arithmetic over two fields, exact chunk coverage and nested
range containment, artifact grant binding to the pinned project,
positional timed-chunk `index`/`chunkId` contiguity, top-level
revision-pin consistency, setup-reference matching, cross-chunk
state continuity, and resolution of every remaining reference against
the declared entities and the pinned directory revision). Step 7 owns both duration bounds
because the schema sets `"minimum": 0` on `totalFrames`, so zero and
overlong durations alike reach step 7 and emit `DURATION_OUT_OF_RANGE`
rather than a step-3 `SCHEMA_INVALID`. Each semantic
step runs only if every earlier step passed, which is why the duplicate
and dangling-speaker fixtures — both schema-valid — surface their own
codes instead of a generic schema error.

Unknown speakers deserve one precise statement: a line's `speakerId`
must match a `speakerId` in `setup.resolvedSpeakers` **or** in
`pinnedDirectory.speakers`. A speaker defined in neither place is
rejected with `UNKNOWN_SPEAKER`, never silently dropped or reassigned.
A silent cut needs no speakers at all: with no lines, both sources may
be empty, as in the valid fixture.

Artifact grants likewise deserve one precise statement: every
`artifacts[].grantRef` must equal
`grant:<projectId>@<projectRevision>` built from the top-level pinned
`projectId` and `projectRevision`. A grant naming any other project or
revision is rejected at step 10 with `ARTIFACT_GRANT_PROJECT_MISMATCH`;
the schema pattern alone never authorizes a cross-project read (§2).

Timed chunk identifiers deserve one precise statement: the schema
role-locks the two `chunkId` fields — `setup.chunkId` must be exactly
`chunk:0` (with the line-terminator ban), and a timed chunk's `chunkId`
must match `^chunk:[1-9][0-9]*$` (a nonzero positive chunk number, never
`chunk:0`). JSON Schema cannot compare across fields or across array
positions, so step 11 additionally requires the timed chunks, **in
array order**, to form the exact unique contiguous sequence `1..=N`:
for every position `i` (0-based), `chunks[i].index == i + 1` and
`chunks[i].chunkId == "chunk:<i + 1>"`. A chunk with `index: 2` and
`chunkId: "chunk:3"` is schema-valid in shape but is rejected at
step 11 with `CHUNK_ID_INDEX_MISMATCH`, never silently renumbered or
accepted — and so is a second chunk carrying `index: 1` with
`chunkId: "chunk:1"`, which satisfies the old per-chunk equality in
isolation but duplicates an index and breaks the positional sequence
`[1, 1] != 1..=2`, as do non-contiguous indexes `[1, 3]`. By contrast
`setup.chunkId: "chunk:7"` and a timed `chunkId: "chunk:0"` already
fail the step-3 schema role locks and never reach step 11.

Revision pins deserve one precise statement: step 12 requires
`projectRef` to equal `"<projectId>@<projectRevision>"` and `shortRef`
to equal `"<shortId>@<shortRevision>"`, built from the top-level fields
by exact string equality, and requires every repeated pin —
`run.projectRef`, `run.shortRef`, `pinnedDirectory.projectRef`, and
`pinnedDirectory.revision` against `projectRevision` — to equal the
top-level pin exactly. A contradictory pin such as
`projectRef: "proj:customer-b@9"` on `proj:last-drop-world` revision 1
is schema-valid in shape but is rejected at step 12 with
`REVISION_PIN_MISMATCH`, never silently accepted or rewritten to the
pinned project (§6).

Setup references deserve one precise statement: step 13 requires every
`setup:*` entry in any `upstreamRefs` array (bundle, setup, timed
chunks, model attempts, artifacts) to equal the exact declared
`"<setup.setupId>@<setup.revision>"`, by exact string equality with
the declared Chunk 0 record and its authoritative `setup.revision`.
With `setupId: "setup:last-drop-chunk0"` and `revision: 1` the only
valid setup parent reference is `"setup:last-drop-chunk0@1"`; a
similarly-prefixed but different id such as `"setup:last-drop@1"`, and
the same id at any other revision such as
`"setup:last-drop-chunk0@999"`, resolve nowhere and are rejected at
step 13 with `SETUP_REFERENCE_MISMATCH` (§6).

Chunk continuity deserves one precise statement: step 14
(`semantic-chunk-continuity`) reconciles story state across every
adjacent timed chunk boundary in two ordered parts. First, subject
resolution: every key in every timed chunk's `entryState` and
`exitState` must resolve, by exact string equality, to a declared
**stateful scene subject** in Chunk 0 — a prop, asset, cast member,
or `localOverrides` subject carrying story state across a boundary.
In v1 such a subject is identified among the members of
`setup.resolvedRefs` and the `with`/`replaces` references of
`setup.localOverrides[]` entries (v1 `setup` is a closed object with
no separate `cast`/`props` array; the class of a resolved ref is
what matters, not its mere presence in `resolvedRefs`). Membership
in `setup.resolvedRefs` alone is therefore **not sufficient**: a
stateless rule or rig resolved there — `camera:*`, `motion-*`,
`light:*`, `sfx:*`, or a sound cue — carries no per-chunk story
state, so it must never appear as a state-map key, even though it
resolves perfectly well as an import for `subjectRefs`/`audioCueRefs`
or a beat description. This part runs **before** any boundary
comparison: an unresolved or typo key such as `bead@4` (`bead@3` is
declared; `bead@4` is declared nowhere), and equally a stateless
key such as `camera:vertical-9x16@1` or `motion-ltr@1` (both
declared in the valid fixture's `resolvedRefs`, neither a stateful
subject), is rejected with `UNKNOWN_STATE_SUBJECT`, never silently
dropped or ignored because the neighbouring chunk never mentioned it. Second,
full carryover: for every adjacent pair `(chunks[i], chunks[i + 1])`
in array order, **every** subject key in `chunks[i].exitState` MUST
also be present in `chunks[i + 1].entryState` — formally
`chunks[i].exitState.keys() ⊆ chunks[i + 1].entryState.keys()` —
with the exact same value
(`chunks[i].exitState[k] == chunks[i + 1].entryState[k]`) by
**exact string equality**, no trimming, case-folding, or semantic
equivalence of differently phrased values. An omitted key is
rejected with `CHUNK_CONTINUITY_MISMATCH`: an empty
`chunk:2.entryState` (`{}`) after a `chunk:1` that exited with
`bead@3` does not waive the boundary, it fails it. A key the next
chunk enters that the previous chunk never exited imposes no
equality (its subject must still resolve, per the first part). For
the first chunk, every key in `chunks[0].entryState` must likewise
resolve; in v1 `setup` declares no initial-state map (its
`resolvedRefs` are pinned references, not state values), so
`chunks[0].entryState` is itself the initial timed state and no
Chunk 0 comparison applies. Because both state maps are required
on every timed chunk (§2, step 3), no chunk can opt out by omitting
a map, and because carryover is exit-driven, no chunk can opt out
by entering with fewer keys either. The valid fixture satisfies
both parts exactly: every state key (`bead@3`, `flower@1`) is a
stateful prop declared in `setup.resolvedRefs` — the fixture's only
state-map keys anywhere are those two, while its stateless imports
(`camera:vertical-9x16@1`, `motion-ltr@1`, the `sound:*@1` cues)
never appear in `entryState`/`exitState` — and both `chunk:1.exitState`
keys are present in `chunk:2.entryState` with identical values —
`bead@3` is `"balanced above chute at [-0.82, 0.62, 0]"` and
`flower@1` is `"drooping, petal opening angle 0 deg"` on both
sides. Mutating either side — for example setting
`chunk:2.entryState["bead@3"]` to
`"resting in basin at [0.62, -0.56, 0]"` while `chunk:1.exitState`
still reports the bead balanced above the chute — is schema-valid
and passes steps 1–13 but is rejected at step 14 with
`CHUNK_CONTINUITY_MISMATCH`, never silently repaired by copying one
side over the other; deleting `flower@1` from
`chunk:2.entryState` (or emptying that map) likewise fails
carryover, and renaming a key to the undeclared `bead@4` fails
subject resolution first with `UNKNOWN_STATE_SUBJECT`.

Nested timeline ranges deserve one precise statement: step 9 first
requires the timed chunks to cover `[0, totalFrames)` exactly
(`TIMELINE_GAP` / `TIMELINE_OVERLAP`), then requires containment —
every shot and beat inside a timed chunk MUST satisfy
`chunk.start <= item.start < item.end <= chunk.end`, every beat and
line MUST stay inside its enclosing shot, and every range MUST stay
within `[0, totalFrames)` — rejecting any escape with
`TIMELINE_RANGE_OUT_OF_BOUNDS`, and finally requires the shots inside
each chunk, sorted by start, to partition the chunk's `[start, end)`
with no gaps and no overlaps, rejecting any failure with
`TIMELINE_COVERAGE_INVALID`. A `shot:3` mutated to `[360, 361)` inside
chunk `chunk:2` `[120, 360)` escapes both its chunk and
`[0, totalFrames)`, so it is rejected with
`TIMELINE_RANGE_OUT_OF_BOUNDS` (§5), never clamped into the cut.

Entity-ID uniqueness deserves one precise statement: step 4
(`semantic-duplicate-entity-ids`) collects every declared ID of each
kind bundle-wide and checks kinds in the sub-order beat, artifact,
attempt, shot, line, speaker, so the first duplicated kind owns the
code. A repeated `beatId` — `beat:bead-waits` in `chunk:1` `shot:1`
and again in `chunk:2` `shot:3`, as in `invalid-duplicate-ids.json` —
emits `DUPLICATE_BEAT_ID` and the fixture outcome is unchanged. A
repeated `artifactId` in `artifacts[]` emits `DUPLICATE_ARTIFACT_ID`
whether the repeat is byte-identical or conflicting (different
`contentHash`, `sizeBytes`, `producingStage`, `grantRef`, or
`upstreamRefs`): there is exactly one declaration per artifact, so a
consumer resolving `artifact:last-drop-frames@1` never has to choose
between two objects. A repeated `attemptId` in
`run.modelAttempts[]` — for example renaming `attempt:chunk2-repair`
to the already-used `attempt:chunk2-shot3-write` — emits
`DUPLICATE_ATTEMPT_ID`, so retry and spend reconciliation keyed by
`attemptId` can never merge two distinct pieces of model work. A
repeated `shotId` or `lineId` anywhere in the bundle emits
`DUPLICATE_ENTITY_ID`, as does a repeated `speakerId` anywhere in
the **union** of the two speaker sources, `pinnedDirectory.speakers[]`
and `setup.resolvedSpeakers[]` (Chunk 0's local speakers): a
`speakerId` declared in both sources — conflicting definitions
(different `speakerRef`/`voiceRef`) or byte-identical ones — is a
duplicate and emits `DUPLICATE_ENTITY_ID` at step 4, before step 5
ever resolves a line against either source. There is exactly one
declaration per `speakerId`, in exactly one source, so a line's
`speakerId` can never select between a directory speaker and a
conflicting local speaker of the same name. (The valid fixture's
two speaker lists are both empty, so its union is trivially unique.) Timed chunk identity
is the one deliberate exception to this step: duplicate or
non-contiguous timed `index`/`chunkId` values are rejected at step 11
with `CHUNK_ID_INDEX_MISMATCH`, never with a step-4 code.

Referential integrity deserves one precise statement: step 15
(`semantic-referential-integrity`, `UNRESOLVED_REFERENCE`) is the
catch-all resolution pass for every reference-bearing field the
earlier specific steps do not already own, and it runs last so the
more specific codes keep precedence (`speakerId` step 5, `grantRef`
step 10, top-level and repeated revision pins step 12, `setup:*`
entries in `upstreamRefs` step 13, `entryState`/`exitState` keys
step 14). The field inventory is exhaustive for v1 — no
reference-bearing field is exempt:

- **Use fields (must resolve against the resolution universe below):**
  bundle `upstreamRefs[]`; `setup.upstreamRefs[]`;
  `chunks[].upstreamRefs[]`; `chunks[].shots[].subjectRefs[]`;
  `chunks[].shots[].audioCueRefs[]`;
  `run.modelAttempts[].upstreamRefs[]`;
  `run.modelAttempts[].chunkId` (unpinned: must be the declared
  `chunk:0` or a declared timed `chunkId`);
  `run.modelAttempts[].outputArtifactIds[]` (unpinned: each must be a
  declared `artifactId` in `artifacts[]`);
  `artifacts[].upstreamRefs[]`.
- **Declaration fields (bring a pinned-directory entry into the
  bundle; checked against the authoritative catalog below, then
  available as resolution targets):** `setup.resolvedRefs[]`;
  `setup.localOverrides[].replaces` and `.with`;
  `setup.resolvedSpeakers[].speakerRef` and `.voiceRef`;
  `pinnedDirectory.speakers[].speakerRef` and `.voiceRef`;
  `run.modelAttempts[].modelRef`. A declaration field is how an entry
  of the pinned directory revision — sets, camera and sound
  references in `resolvedRefs`, speaker and voice identities, model
  catalogue entries in `modelRef` — enters the bundle. Declaring the
  entry is a **claim, not proof**: step 15 verifies the claim by
  lookup in the authoritative `pinnedDirectory` catalog identified by
  the `projectRef`/`revision` pair step 12 already bound to the
  top-level pins. Declaration fields are not exempt from project
  isolation: see the authoritative-lookup rule below.

The **resolution universe** for a use field is exactly, by exact
string equality (never prefix, family, or case-folded similarity):
(1) the pinned `projectRef` and `shortRef`; (2) the declared setup
pin `"<setupId>@<setup.revision>"` (already step 13 for `setup:*`
upstream entries); (3) every entry of `setup.resolvedRefs[]`; (4)
every `setup.localOverrides[]` `with` and `replaces` reference;
(5) every `speakerRef`/`voiceRef` declared by a speaker in
`setup.resolvedSpeakers[]` or `pinnedDirectory.speakers[]`; and
(6) the constructed v1 pinned form `"<declaredId>@1"` of every
bundle-declared chunk (`chunk:0`, timed `chunk:<n>`), shot, beat,
line, speaker, attempt, and artifact ID — v1 declares no per-entity
revision for chunks, shots, beats, lines, attempts, or artifacts, so
`@1` is the only pinned spelling a bundle-internal reference to such
an entity may take (for example `chunk:1@1`, `attempt:<id>@1`, and
`artifact:<id>@1` in the valid fixture resolve this way). Anything
else — a name declared nowhere, a declared ID at any other revision,
a `proj:`/`short:`/`setup:` pin for a different project, short, or
setup — resolves nowhere and is rejected at step 15 with
`UNRESOLVED_REFERENCE`. The **authoritative directory lookup** for
declaration (imported) fields applies the same isolation by catalog
lookup, not by string shape: every imported ref —
`setup.resolvedRefs[]` entries, `localOverrides[]` `with`/`replaces`,
speaker `speakerRef`/`voiceRef` values, `modelRef`, etc. — MUST
resolve against the authoritative `pinnedDirectory` catalog for
`projectRef` at the pinned revision (the catalog step 12 bound via
`pinnedDirectory.projectRef` + `pinnedDirectory.revision`). The
validator looks up the exact pinned ref (name `@` revision) in that
catalog and requires an entry **owned by `projectRef`** there. Any
entry not owned by `projectRef`, or absent at that revision, is
rejected at step 15 with `UNRESOLVED_REFERENCE` — even if it is
declared in `resolvedRefs`, matches the `pinnedRef` shape, or merely
shares the `proj:` string prefix with the pinned project (as would
a hypothetical `proj:last-drop-world-2@1` or another project's
`set:other-project@1` imported into this bundle). Exact-equality
base checks are necessary but not sufficient: a declaration whose
base is `proj:` MUST equal the pinned `projectRef` exactly, a base
of `short:` MUST equal the pinned `shortRef`, and a base of `setup:`
MUST equal the declared setup pin — and every other pinned base
(`set:`, `sound:`, `camera:`, `model:`, `speaker:` voice references,
unnamespaced subjects such as `bead@3`) MUST additionally be found,
owned by `projectRef`, in the authoritative catalog at the pinned
revision. No prefix match, family match, or Chunk 0 declaration
substitutes for that lookup.

The valid fixture passes step 15 cleanly, field by field: bundle
and setup `upstreamRefs` are the two top-level pins; chunk
`upstreamRefs` are the declared setup pin and the project pin; every
`subjectRefs` entry (`bead@3`, `chute@2`, `basin@1`, `flower@1`) and
every `audioCueRefs` entry (`sound:room-tone@1`,
`sound:bead-roll@1`, `sound:contact-click@1`, `sound:bloom-chime@1`)
is an entry of `setup.resolvedRefs`; model-attempt `upstreamRefs`
resolve to the project pin, `set:workshop-chute@1` (a `resolvedRefs`
entry), the setup pin, `chunk:1@1` (constructed form of the declared
`chunk:1`), and `attempt:chunk2-shot3-write@1` (constructed form of
that declared attempt); every model-attempt `chunkId` is `chunk:0`,
`chunk:1`, or `chunk:2` as declared; artifact `upstreamRefs` resolve
to the short and project pins and to `artifact:last-drop-storyboard@1`
and `artifact:last-drop-frames@1` (constructed forms of the declared
artifacts); and every declaration field resolves against the
authoritative `pinnedDirectory` catalog for `proj:last-drop-world@1`
at revision 1 (`pinnedDirectory.projectRef`/`revision` are exactly
that pin, bound at step 12; `resolvedRefs` leads with the pinned
project pin itself, and each remaining import — `set:workshop-chute@1`,
`camera:vertical-9x16@1`, `motion-ltr@1`, `chute@2`, `basin@1`,
`bead@3`, `flower@1`, the `sound:*@1` cues, and each `modelRef` such
as `model:example-writer@1` — is an entry of that catalog owned by
`proj:last-drop-world@1`; with no speakers declared, there are no
`speakerRef`/`voiceRef` imports to check). Mutations
that pass steps 1–14 fail here instead: an artifact `upstreamRefs`
of `artifact:missing@1` names no declared artifact, a
`subjectRefs` of `set:other-project@1` is declared in no
`resolvedRefs`, `localOverrides`, speaker, or pinned form, and a
`resolvedRefs` import such as `set:other-project@1` (or a
`speakerRef`/`voiceRef` owned by another project) is absent from —
or not owned by `projectRef` in — the authoritative catalog for
`proj:last-drop-world@1` even though Chunk 0 declared it and its
shape is a valid pinned ref: that import is likewise rejected with
`UNRESOLVED_REFERENCE`, never accepted on a `proj:` prefix match and
never repaired by dropping the entry or by reading the other
project's asset.

## 9. Fixtures and expected outcomes

`expected-outcomes.json` is normative for the fixture set: it lists the
validation order above and maps each fixture to its exact result.

| Fixture | Expected | Stage | Error code |
| --- | --- | --- | --- |
| `valid-two-chunk-handoff.json` | pass | — | — |
| `invalid-duplicate-ids.json` | fail | `semantic-duplicate-entity-ids` | `DUPLICATE_BEAT_ID` |
| `invalid-dangling-speaker.json` | fail | `semantic-unknown-speaker` | `UNKNOWN_SPEAKER` |
| `invalid-unsupported-version.json` | fail | `version-dispatch` | `UNSUPPORTED_SCHEMA_VERSION` |
| `invalid-timed-setup.json` | fail | `schema` | `TIMED_SETUP` |

Each invalid fixture differs from the valid bundle by exactly the one
mutation its `$comment` names, so the declared code is attributable to
that mutation alone. The unsupported-version fixture is the order proof:
its body is otherwise valid v1, so only dispatch-before-schema yields
`UNSUPPORTED_SCHEMA_VERSION` rather than a downstream schema failure.

## 10. Verification

All JSON artifacts must parse cleanly:

```sh
python3 -m json.tool docs/architecture/examples/production-data/production-handoff.v1.schema.json > /dev/null
python3 -m json.tool docs/architecture/examples/production-data/valid-two-chunk-handoff.json > /dev/null
python3 -m json.tool docs/architecture/examples/production-data/invalid-duplicate-ids.json > /dev/null
python3 -m json.tool docs/architecture/examples/production-data/invalid-dangling-speaker.json > /dev/null
python3 -m json.tool docs/architecture/examples/production-data/invalid-unsupported-version.json > /dev/null
python3 -m json.tool docs/architecture/examples/production-data/invalid-timed-setup.json > /dev/null
python3 -m json.tool docs/architecture/examples/production-data/expected-outcomes.json > /dev/null
```

Fixture outcomes are proven by running the §8 pipeline (version
dispatch, then JSON Schema validation, then the semantic steps in
order) over each fixture and comparing pass/fail, stage, and error code
against `expected-outcomes.json`. The check used for SLA-39 additionally
probes that a trailing line terminator in `projectId` and a string
`fps` are both schema-invalid, proving the terminator ban and the
no-coercion rule bite; that a cross-project `grantRef`
(`grant:proj:another-project@7`) passes the schema pattern but is
rejected semantically with `ARTIFACT_GRANT_PROJECT_MISMATCH`; that a
line terminator in an `entryState` key (`bead@3` followed by LF) is
schema-invalid via `propertyNames`; and that both `totalFrames: 0` and
`totalFrames: 7201` at 24 fps pass the schema and emit
`DURATION_OUT_OF_RANGE` at step 7; that `setup.chunkId: "chunk:7"` and
a timed `chunkId: "chunk:0"` are schema-invalid at step 3 while
`index: 2` with `chunkId: "chunk:3"` passes the schema shape but is
rejected at step 11 with `CHUNK_ID_INDEX_MISMATCH`, that a second
chunk mutated to a duplicate `index: 1` with `chunkId: "chunk:1"` is
likewise rejected at step 11 (positional sequence `[1, 1]`, not
`1..=2`), and that a timed chunk with `entryState` omitted is
schema-invalid at step 3 (`entryState` and `exitState` are required on
every timed chunk, while all five bundle fixtures carry both maps on
every timed chunk and so still pass the schema); and that failures
on `setup.frameRange`, `setup.durationFrames`, a nonzero
`setup.speechInEditFrames`, and a nonzero `setup.captionsInEdit` each
classify as `TIMED_SETUP`; that a contradictory top-level
`projectRef: "proj:customer-b@9"` passes the schema pattern but is
rejected at step 12 with `REVISION_PIN_MISMATCH`; that a model attempt
with its `upstreamRefs` removed is schema-invalid at step 3 (the
field is required with `minItems: 1`); that `shot:3` mutated to
`[360, 361)` inside chunk `chunk:2` `[120, 360)` is rejected at step 9
with `TIMELINE_RANGE_OUT_OF_BOUNDS`; and that a setup parent reference
`"setup:last-drop@1"` against declared
`setupId: "setup:last-drop-chunk0"`, and a parent reference
`"setup:last-drop-chunk0@999"` against declared `setup.revision: 1`,
are each rejected at step 13 with `SETUP_REFERENCE_MISMATCH`; and
that `chunk:2.entryState["bead@3"]` mutated to contradict
`chunk:1.exitState["bead@3"]` passes steps 1–13 but is rejected at
step 14 with `CHUNK_CONTINUITY_MISMATCH`, while the unmutated boundary
(`"balanced above chute at [-0.82, 0.62, 0]"` on both sides) passes;
that a state key renamed to the undeclared `bead@4` is rejected at
step 14 with `UNKNOWN_STATE_SUBJECT` before any boundary comparison;
and that `chunk:2.entryState` emptied to `{}` after `chunk:1` exited
with `bead@3` and `flower@1` is rejected at step 14 with
`CHUNK_CONTINUITY_MISMATCH` (every exited key must be carried into
the next chunk's entry state); that a second declaration of
`artifact:last-drop-frames` in `artifacts[]` (conflicting `contentHash`
or identical) passes the schema but is rejected at step 4 with
`DUPLICATE_ARTIFACT_ID`; that renaming `attempt:chunk2-repair` to the
already-used `attempt:chunk2-shot3-write` passes the schema but is
rejected at step 4 with `DUPLICATE_ATTEMPT_ID`; that a repeated
`shotId` or `lineId` is likewise rejected at step 4 with
`DUPLICATE_ENTITY_ID`, while the duplicate-`beatId` fixture still
emits `DUPLICATE_BEAT_ID` at that step; that an artifact
`upstreamRefs` entry mutated to the dangling `artifact:missing@1`
passes steps 1–14 but is rejected at step 15 with
`UNRESOLVED_REFERENCE`; that a `subjectRefs` entry mutated to the
cross-project `set:other-project@1` is likewise rejected at step 15
with `UNRESOLVED_REFERENCE`; that a `speakerId` declared in both
`pinnedDirectory.speakers[]` and `setup.resolvedSpeakers[]`
(conflicting or identical definitions) is rejected at step 4 with
`DUPLICATE_ENTITY_ID` under the union rule; that a state-map key
renamed to the stateless-but-resolved `camera:vertical-9x16@1` or
`motion-ltr@1` is rejected at step 14 with `UNKNOWN_STATE_SUBJECT`
despite being present in `setup.resolvedRefs`; that a declaration
import (e.g. a `resolvedRefs` entry or a `speakerRef`/`voiceRef`)
absent from, or not owned by `projectRef` in, the authoritative
`pinnedDirectory` catalog for `proj:last-drop-world@1` is rejected
at step 15 with `UNRESOLVED_REFERENCE` even though Chunk 0 declares
it — mere `proj:` prefix matching never suffices; and that the
unmutated valid fixture
passes every step-15 resolution check, including every
`upstreamRefs`, `subjectRefs`, `audioCueRefs`, `modelAttempts[].chunkId`
and `modelAttempts[].outputArtifactIds` entry (§8), satisfies all
three clarified rules (its speaker union is empty, its only state
keys are the stateful props `bead@3`/`flower@1`, and its imports sit
under the pinned `proj:last-drop-world@1` catalog at revision 1).
Schema validation of a bundle is
the receiving stage's job at handoff time; the commands above prove
the artifacts themselves are well-formed and behave as declared.

## 11. Non-goals

- No storage layout, database schema, wire protocol, or transport is
  defined here; the bundle is data, and any carrier must preserve it
  byte-for-byte, hashes included.
- No production model profiles, `RunPolicy` fields, or `RoleRunner`
  behaviour are defined or modified here. `modelRef` values in fixtures
  are example pinned references, not endpoint assignments.
- No decoded-file verification (aspect ratio, decoded duration, audio
  presence in the MP4) is replaced by this contract: schema and semantic
  validation judge the planned bundle, and the finished short is still
  verified against the decoded file (product contract §8).
- Artifact `contentHash` values in fixtures are well-formed example
  hashes, not hashes of real media.
