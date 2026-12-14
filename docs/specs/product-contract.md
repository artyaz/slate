# Slate product contract: Project, Short, Run, and Artifact

**Issue:** SLA-26 — Define the project and short product contract.
**Status:** v0.1 baseline, formalised from [`docs/foundations.md`](../foundations.md).
**Machine-readable companion:** [`docs/specs/examples/project-short-revisions.json`](examples/project-short-revisions.json)
(the worked Mira example in Section 6, below).

This document is the authoritative product contract for Slate's four core
entities. It defines what each entity owns, what must stay stable, what a
finished short must deliver, and which edits are accepted or rejected. It does
not define storage, frameworks, or thresholds beyond the duration limit in
Section 3; those remain proposals to validate (see `docs/foundations.md`).

## 1. Deliverable contract

A creator supplies a project, a story or explainer brief, an audience, a
target duration, and a run policy. For each accepted short revision, Slate
returns exactly one deliverable pair:

1. **One ready-to-play 9:16 vertical MP4** — a single playable file with
   aspect ratio 9:16 and a **synchronized audio track** present in the
   decoded file. The MP4 is the film. There is one MP4 per short revision,
   not a bundle of clips the viewer must assemble.
2. **A separate provenance, cost, and audit record** — a distinct record of
   what the run used, spent, changed, and checked: pinned input revisions,
   producing stages, upstream artifact references, costs, and verification
   results. The record is separate from the MP4; the MP4 does not embed it,
   and the record is not a substitute for a playable MP4.

If either half is missing, the deliverable is incomplete. In particular, a
picture-only export with no audio track is rejected (Section 4), and a plan
or timeline that has not been decoded and verified from the actual MP4 file
is not yet a deliverable (Section 3).

## 2. The four core entities

| Entity | Owns (ownership boundary) | Must stay stable (immutability / stability guarantee) |
| -- | -- | -- |
| `Project` | Shared ideas, references, style, cast, voices, sets, props, and skills, organised as immutable directory revisions | Stable identities, revision history, and project boundaries. A published revision never changes in place. |
| `Short` | Brief, chosen outline, local overrides, setup (Chunk 0), timed chunks 1..N, and the edit | An edit to one short never changes another short, and never changes the project directory it pins. |
| `Run` | One attempt at a specific short revision: pinned inputs, budgets, tool access, stage results, and costs | A retry uses the same inputs. Changed inputs produce a new short revision, never a mutated run. |
| `Artifact` | A script, scene, recording, frame set, mix, or export produced by a stage | Immutable content hash, producing stage, and upstream revisions. Content addressed by hash never changes. |

### 2.1 Project

- **Owns:** the shared world — reusable cast (characters), voices, sets,
  lighting anchors, props and prop states, style, references, and versioned
  skills — for one project boundary. Nothing outside the project boundary
  leaks in: a short in one project cannot reference another project's
  identities.
- **Publishes immutable directory revisions.** Each revision is a complete,
  self-contained statement of the directory at that point (for example
  revision 1, then revision 2). Identities inside a revision are addressed
  by stable, versioned references such as `char:mira@1` (character Mira,
  revision 1) and `voice:mira-warm@1` (voice revision 1).
- **Immutability:** once published, a directory revision never changes in
  place. Adding a character, a voice, or a set creates a new directory
  revision for future runs. Prior revisions remain addressable and valid for
  the runs and shorts that pinned them, so an old cut can always be rebuilt
  from exactly the inputs that produced it.
- **Does not own:** any individual short's brief, overrides, chunks, or edit,
  and any run's attempts or costs. Project defaults (for example Mira's
  default blue jacket in revision 1) are defaults to inherit or override,
  not values a short can rewrite.

### 2.2 Short

- **Owns:** one film idea inside a project — the brief, the chosen outline
  and ending, the pinned project directory revision, short-local entries
  (such as a supporting character introduced only for this film), local
  overrides of pinned defaults, the untimed Chunk 0 setup, the timed story
  chunks 1..N, and the final edit (the ordered beats, shots, speech, and
  captions that appear on screen).
- **Pins, then overrides locally.** A short names the exact directory
  revision it pins (for example directory revision 1) and resolves every
  project reference against that revision. A local override — for example a
  costume override for one short — applies only inside that short. It does
  not write back to the pinned directory revision and does not affect any
  other short.
- **Stability:** an edit to one short never changes another short. Revising
  a short's outline, beats, or edit produces a new revision of that short;
  the superseded revision remains the stable record of what it contained.
- **Promotion is the only path upward.** A short-local character or asset may
  be promoted (published) into the project directory, which creates a new
  directory revision for future runs. Promotion never mutates the directory
  revision the short pinned, and never retroactively changes any short that
  pinned an earlier revision (Section 6).

### 2.3 Run

- **Owns:** a single attempt to produce a specific short revision — the
  pinned inputs (short revision, directory revision, skill revisions, asset
  and voice revisions), budgets and spend reservations, tool access, stage
  results, and costs for that attempt.
- **Stability:** a retry of a run uses the same pinned inputs and produces
  comparable results. If any input changes — brief, outline, override,
  directory revision, voice, or skill — that is a changed input, and it
  produces a new short revision (and therefore a new run), never a silent
  mutation of an existing run. Attempts are recorded separately from the
  run they belong to.
- **Does not own:** the project's shared directory, other shorts, or the
  content of artifacts it references. A run records which immutable
  artifacts it produced and consumed; it does not rewrite them.

### 2.4 Artifact

- **Owns:** the bytes and metadata of one produced thing — a script, a
  scene, a recording, a frame set, a mix, or the exported MP4 — together
  with its content hash, size, producing stage, and the upstream revisions
  it was derived from.
- **Immutability:** an artifact is immutable and content-addressed by its
  content hash. The same hash always denotes the same bytes. Correcting a
  frame, a line reading, or a mix produces a new artifact with a new hash;
  it never alters bytes another run or short already references.
- **Does not own:** the edit decision that selected it, the short that
  requested it, or any later artifact derived from it. Those relationships
  live in the short revision, the run, and the provenance record — which is
  why the deliverable pair in Section 1 keeps the MP4 (an artifact) separate
  from the provenance, cost, and audit record that describes it.

## 3. Time, duration, and frame ranges

- **Integer frame ranges `[start, end)` throughout.** Every timed element —
  beat, chunk, shot, speech, and caption — is located by an integer frame
  range `[start, end)`: `start` is included, `end` is exclusive. The number
  of frames is `end - start`, and the last displayed frame is `end - 1`.
  Example at 24 fps: chunks `[0, 120)` and `[120, 360)` are contiguous with
  no gap and no overlap, and frame 359 is the last displayed frame.
- **Duration rule:** a short's duration must be **strictly greater than 0**
  and **at most 300 seconds** (5 minutes), inclusive of the 300-second
  boundary. In frames, `0 < frameCount <= fps * 300`.
- **At 24 fps:** the maximum is `24 * 300 = 7,200` frames. The range
  `[0, 7200)` — exactly 7,200 frames, exactly 300 seconds — **passes**.
  `7201` frames (any range whose length is 7,201 frames, i.e. more than
  300 seconds) **fails**.
- **Empty cut:** `0` frames (`[0, 0)`, or any range with `end <= start` used
  as the whole cut) is rejected. A short with no screen time is not a short.
- **Full, exact coverage:** the timed chunks 1..N must cover `[0, totalFrames)`
  exactly — no gaps and no overlaps (Section 7). A chunk is neither a shot
  nor a model call; it is a span of the timeline.
- **Verify the decoded file, not just the plan.** The duration, frame
  coverage, and audio presence checks (Sections 4 and 7) run against the
  decoded MP4, not merely against its planned length or manifest.

## 4. Audio rules

- **A synchronized audio track is required.** The delivered MP4 must contain
  an audio track, synchronized to the picture, verifiable in the decoded
  file. Speech timing is measured before the edit is locked; lines are
  shortened or retimed within policy, never truncated mid-line.
- **Silent characters are valid.** A character who does not speak — who has
  no attributed lines, or whose lines are silent performance — is valid and
  needs no voice work. Silence for a *character* is a creative choice.
- **A missing audio track is rejected.** The distinction matters: a silent
  *character* never causes rejection, but an export with **no audio track at
  all** is rejected, even if the picture is complete and correctly timed.
  Non-speech sound satisfies the track requirement: a valid foley and
  ambient track (footsteps, room tone, contact cues, music) counts as the
  synchronized audio track for a cut whose characters are silent.
- **Unknown speakers are rejected.** Every attributed line must name a known
  speaker reference resolved in Chunk 0 (Section 5) or in the pinned
  directory. A line attributed to a speaker that cannot be resolved is
  rejected, not silently dropped or reassigned.

## 5. Chunk 0 (untimed setup) versus timed story chunks 1..N

Work is split into one untimed setup chunk and one or more timed story
chunks. The split is a contract rule, not an implementation detail.

| | Chunk 0 | Timed chunks 1..N |
| -- | -- | -- |
| Purpose | Setup: resolve cast, voices, sets, lighting anchors, and prop states | Story: the ordered beats that appear on screen |
| Screen time | **Zero screen time** | All of the screen time: contiguous ranges covering `[0, totalFrames)` |
| Frames, speech, captions in the edit | **Zero frames, zero speech, zero captions** belong to the edit from Chunk 0 | Shots, speech, and captions occur only inside these ranges |
| Outputs | Recurring identities, cast variations, locations, lighting anchors, prop states, and voice assignments, reconciled before dialogue is locked | Actions, attributed lines, shots, and ending state, written against agreed entry and exit facts |

Rules that follow from the table:

- Chunk 0 resolves identities in parallel and reconciles references before
  writing. Every timed chunk and every line depends on Chunk 0 having
  resolved its speakers, voices, sets, and props — but none of that setup
  occupies timeline frames.
- **Assigning any time or frames to Chunk 0 is rejected** — including a
  non-empty frame range, a duration, speech, or captions attributed to
  Chunk 0 in the edit. Chunk 0 has no `[start, end)` range on the timeline.
- Timed chunks are numbered 1..N in story order, split at natural beats
  (never mid-line, never duplicating a beat). Each timed chunk receives its
  beat IDs, time budget, the global ending, and required entry and exit
  facts, and returns its ending state for reconciliation in story order.

## 6. Worked example: Mira, two shorts, and one promotion

The following example is normative for Sections 2 and 5. The same example is
given in machine-readable form in
[`docs/specs/examples/project-short-revisions.json`](examples/project-short-revisions.json).

### 6.1 Project directory revision 1

The creator publishes **project directory revision 1** for the project. It
defines one character:

- `char:mira@1` — Mira, with project-default costume: **blue jacket**.
- `voice:mira-warm@1` — Mira's warm voice, revision 1, paired with
  `char:mira@1` as her default voice in this revision.

Revision 1 is now immutable. Future changes publish revision 2, revision 3,
and so on; revision 1 keeps defining Mira exactly as above, forever, for
every short and run that pinned it.

### 6.2 Short 1 pins revision 1 and uses the blue jacket

**Short 1** pins directory revision 1. It inherits Mira's pinned identity
`char:mira@1` and voice `voice:mira-warm@1`, and because it declares no
costume override, Mira wears her project-default **blue jacket** in Short 1.
Short 1's Chunk 0 resolves cast, voice (`voice:mira-warm@1`), set, lighting
anchor, and prop states with zero screen time; its timed chunks 1..N carry
the film. Short 1's run pins these exact inputs, so a retry of Short 1
reproduces the same blue-jacket film from the same inputs.

### 6.3 Short 2 pins the same revisions and overrides the costume locally

**Short 2** also pins directory revision 1 — the same character revision
`char:mira@1` and the same voice revision `voice:mira-warm@1`. Short 2
declares one short-local override: Mira's costume in Short 2 is a **yellow
raincoat**, in place of the default blue jacket.

This proves the two stability guarantees of Section 2:

- **The project directory default does not change.** Directory revision 1
  still defines Mira (`char:mira@1`) with the default blue jacket and
  `voice:mira-warm@1`. Short 2's override lives only in Short 2; it is not
  written back to revision 1.
- **Short 1 does not change.** Short 1 still pins revision 1 with no costume
  override, so Mira still wears the blue jacket in Short 1. Short 2's yellow
  raincoat neither edits Short 1 nor forces a new revision of it.

### 6.4 Short 2 introduces a local supporting character, then promotes it

Short 2 introduces a new supporting character, Theo, who exists first as a
**short-local entry** of Short 2 only (`local:theo` in the JSON example). He
is not in directory revision 1, and no other short can reference him until
he is published.

Short 2 then **promotes (publishes) Theo to the project**. Promotion creates
**project directory revision 2**, in which Theo appears as `char:theo@1`,
alongside Mira unchanged (`char:mira@1`, default blue jacket,
`voice:mira-warm@1`). Revision 2 is available to future runs and future
shorts that pin it. Crucially:

- **Revision 1 is not mutated in place.** Revision 1 still contains only
  Mira exactly as published in Section 6.1; Theo's promotion added revision
  2, it did not edit revision 1.
- **Short 1 and Short 2 are not retroactively changed.** Both pinned
  revision 1 (Short 2 with its local Theo entry and its yellow-raincoat
  override). Their pinned inputs, and therefore their runs and cuts, remain
  exactly as they were. Only future work that pins revision 2 inherits Theo
  as a project character.

## 7. Acceptance and rejection matrix

Every case below is a contract case. "Accept" means the cut (and its
deliverable pair, Section 1) may be published; "Reject" means it must not be
published, and the failure is reported with the rule violated so the
smallest invalid part can be repaired.

| ID | Case | Input summary | Expected | Rule |
| -- | -- | -- | -- | -- |
| A1 | Valid 15-second cut, silent characters | 360 frames at 24 fps (`[0, 360)`), characters present but silent (no attributed speech), with a valid foley and ambient audio track synchronized to the picture | **Accept** | Duration `0 < 360 <= 7200` (Section 3); silent characters valid and a non-speech audio track satisfies Section 4 |
| A2 | Exact 300-second boundary | 7,200 frames at 24 fps (`[0, 7200)`), timed chunks covering the full range with no gaps or overlaps, synchronized audio track present | **Accept** | 300 seconds is inclusive: `[0, 7200)` passes at 24 fps (Section 3) |
| R1 | Overlength cut | 7,201 frames at 24 fps, or any cut longer than 300 seconds at any fps (e.g. `[0, 7201)`) | **Reject** | Duration must be at most 300 seconds; 7,201 frames at 24 fps fails (Section 3) |
| R2 | Export missing audio track | Picture-complete MP4 (any valid duration) whose decoded file has no audio track | **Reject** | A missing audio track is rejected, even though silent characters are valid (Section 4) |
| R3 | Empty cut | 0 frames (`[0, 0)`); no timed chunk occupies any frame | **Reject** | Duration must be strictly greater than 0; an empty cut is rejected (Section 3) |
| R4 | Time or frames assigned to Chunk 0 | Chunk 0 given a non-empty frame range, a duration, speech, or captions in the edit | **Reject** | Chunk 0 is untimed setup with zero screen time and zero frames, speech, and captions in the edit (Section 5) |
| R5 | Duplicate beat IDs | The same beat ID assigned in two timed chunks, or twice in one chunk | **Reject** | Beat IDs are unique across the short; duplicate beat IDs are rejected (Sections 3, 5) |
| R6 | Unknown speaker reference | A line attributed to a speaker that resolves in neither Chunk 0 nor the pinned directory revision | **Reject** | Every speaker must be a known reference; unknown speakers are rejected (Section 4) |
| R7 | Timeline gaps | Timed chunks 1..N whose ranges leave frames uncovered inside `[0, totalFrames)` (e.g. `[0, 120)` then `[240, 360)`) | **Reject** | Timed chunks must cover `[0, totalFrames)` exactly, with no gaps (Section 3) |
| R8 | Timeline overlaps | Timed chunks whose ranges share frames (e.g. `[0, 240)` then `[120, 360)`) | **Reject** | Timed chunks must cover `[0, totalFrames)` exactly, with no overlaps (Section 3) |

Notes on the matrix:

- A1 and R2 are a pair: the same silent-character picture is accepted with a
  foley and ambient track present and rejected with no audio track at all.
  The audio rule judges the track, not the characters.
- A2 and R1 are a pair: the boundary is inclusive at exactly 300 seconds
  (`[0, 7200)` at 24 fps passes) and exclusive above it (`7201` frames
  fails). The same rule at another fps is `0 < frameCount <= fps * 300`.
- R7 and R8 are judged on the half-open ranges `[start, end)`: `[0, 120)`
  followed by `[120, 360)` is neither a gap nor an overlap, because frame
  120 belongs only to the second range.

## 8. Verification of a finished short

Before a short revision is published, verify the decoded MP4 (not only its
manifest or planned timeline): 9:16 aspect ratio; duration greater than 0
and at most 300 seconds; full frame coverage `[0, totalFrames)` with no
gaps or overlaps; a synchronized audio track present; Chunk 0 contributing
no frames, speech, or captions to the edit; unique beat IDs; and every
speaker resolved. Record the results, the pinned revisions, the producing
stages, and the costs in the separate provenance, cost, and audit record
(Section 1).


