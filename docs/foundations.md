# Slate foundations: from a shared world to a finished short

Start with a rehearsal that needs no model credentials. Turn a fixed three-shot story into one 15-second vertical film with sound, stop halfway through and resume it. Then give the same pipeline a brief instead of a finished plan. This separates a bad story decision from a broken render or an audio timing error.

**Decision record · v0.1.** The product rules below are the baseline. The storage choice, framework selection and thresholds are proposals to validate. This document is a design and test plan, not a report of software runs.

## 1. What a creator gets

A creator supplies a project, a story or explainer brief, an audience, a target duration and a run policy. Slate returns **one playable 9:16 MP4 with synchronized sound**, plus a separate record of what it used, spent, changed and checked. A short can last any positive duration up to and including 300 seconds. A silent character is fine. A missing audio track is not.

| Object | What it owns | What must stay stable |
| -- | -- | -- |
| Project | Shared ideas, references, style, cast, voices, sets, props and skills | Stable identities, revision history and project boundaries |
| Short | Brief, chosen outline, local overrides, setup, timed chunks and edits | An edit to one short never changes another |
| Run | One attempt at a specific short revision, pinned inputs, budgets, tool access, stage results and costs | A retry uses the same inputs. Changed inputs produce a new revision. |
| Artifact | A script, scene, recording, frame set, mix or export | Immutable content hash, producing stage and upstream revisions |

**Example.** Mira wears her project-default blue jacket in the first short. The second short pins the same character and voice but overrides the costume with a yellow raincoat. Neither the directory default nor the original cut changes. A new supporting character starts as a local entry. Publishing it creates a new directory revision for future runs, never an in-place edit.

### From an outline to chunks

```mermaid
flowchart TD
    A[Brief and pinned directory] --> B[Independent pitches and critiques]
    B --> C[One ordered outline and ending]
    C --> D[Chunk 0: cast, voices, sets and props]
    C --> E[Allocate beats to timed chunks]
    D --> F[Write dialogue and check continuity]
    E --> F
    F --> G[Shot plan and timed audio]
    G --> H[Preview and check]
    H --> I[Render independent shots]
    I --> J[Mix, encode and verify one film]
```

1. Ask narrative, visual and experimental writers for independent pitches. Score specific beats for clarity, distinction, feasibility and continuity. Flag unsupported explainer claims. A director selects one outline and ending before anyone writes local dialogue.
2. **Chunk 0 takes no screen time.** Resolve recurring identities, cast variations, locations, lighting anchors and prop states in parallel. Reconcile references before writing. No setup frames, speech or captions belong in the edit.
3. Split at natural beats using the model's available context after reserving room for instructions, required facts, output and repair. Account for cast, dialogue density and shot complexity. Never split a line mid-turn. If one beat is too large, break its work into smaller calls without duplicating the beat.
4. Each chunk receives its beat IDs, time budget, global ending, required entry and exit facts, and relevant assets. It returns actions, attributed lines, shots and ending state. Writers can draft in parallel against agreed boundaries. Reconcile positions, speaker knowledge and prop state in story order. Repair the earliest mismatch and only revisit dependents whose inputs changed.
5. Measure speech before locking the edit. Shorten or retime an overlong line within policy, never truncate it. Lock the approved timeline before expensive frames. A background edit rebuilds its shots and composite, not unaffected dialogue.

### Reference cut

Use integer frame ranges `[start, end)` throughout. At 24 fps, two timed chunks `[0,120)` and `[120,360)` contain three shots. The last displayed frame is 359. A chunk is neither a shot nor a model call.

| Chunk | Frames | The Last Drop | Companion explainer |
| -- | -- | -- | -- |
| 1 | 0–119 | A blue bead waits above a chute. A mechanical flower droops. | Same set, an empty gauge in place of the flower. |
| 2 | 120–239 | The bead travels left to right and lands in a basin. Click at contact. | Follow the input into the basin. |
| 2 | 240–359 | Five petals open. Hold the last pose for frames 336–359. | One segment lights after contact. Hold on the changed state. |

Reject duplicate beat IDs, time assigned to setup, unknown speakers, gaps, overlaps, an empty cut and a duration over the limit. At 24 fps, 7,200 frames pass the duration check and 7,201 fail. Verify the decoded file, not just its planned length. Check audio presence, frame coverage, the contact cue and a readable final pose.

Product and fixture work: SLA-26, SLA-27, SLA-28 and SLA-39.

## 2. Rust architecture and recovery

**Start on one machine.** Use a Laravel Rust entry point, one modular Rust application, local SQLite for metadata and immutable files for media. Real Blender and FFmpeg jobs run as bounded child processes in per-run directories. Live model services are external only when enabled. Test local speech separately, with recorded voice and effects as the offline baseline. Do not require a web UI, Redis, a render farm or an object storage service for the first rehearsal.

These arrows mean 'depends on', not execution order. The development orchestrator is not part of the production binary.

```mermaid
flowchart TD
    App[CLI and application wiring] --> W[Workflow]
    App --> S[Storage adapters]
    App --> A[Production agent adapter]
    App --> M[Media adapters]
    W --> P[Port traits]
    W --> D[Domain types and rules]
    A --> P
    M --> P
    S --> P
    P --> D
```

| Interface | Input -> output |
| -- | -- |
| Run store | Run, stage, expected revision and transition -> durable checkpoint or conflict |
| Artifact store | Bytes -> verified content hash, size and reference. Read only by authorized reference. |
| Role runner | Typed input, pinned skill, scoped context, allowed tools, model profile and request key -> validated output plus usage, typed error or unknown outcome |
| Renderer | Validated scene data, assets, camera and frame interval -> frame manifest or diagnostic. No model-authored executable scripts. |
| Sound | Speaker, voice revision, line and delivery -> clip and measured duration. Edit cues and tracks -> full-length mix. |
| Encoder | Timeline-ordered frames, mix, optional captions and profile -> verified file reference and decoded metadata |

**Keep business rules in Rust.** The domain owns identities, version compatibility, continuity, time, permission checks, spend reservations and publication rules. Reuse provider clients, context retrieval and workflow scheduling behind interfaces. To test the domain, inject recorded role responses, an in-memory store and fake media adapters. A separate integration test exercises real binaries.

Laravel Rust workflows document at-least-once step execution. Test a two-shot split and join on the intended durable backend before adopting it. Record the actual queue, storage and worker processes it needs. The offline application should not depend on that decision.

| Situation | Automatic action |
| -- | -- |
| Valid completion | Verify immutable output, then commit its provenance and stage success together. Join only when all expected revisions exist. |
| Missing asset or provider unavailable before dispatch | Use only an allowed substitute. Otherwise stop with an actionable reason. |
| Schema failure or failed preview | Repair the smallest invalid part within the configured cap. Never publish an invalid result. |
| Crash after a paid request | Record intent, stable request key and spend reservation before dispatch. On recovery reconcile by job ID or key. Replay only with verified idempotency. If unknowable, retain the reservation, mark cost unknown and stop resumably. |
| Budget exhausted, tool denied or retries exhausted | Deny the action and preserve a checkpoint. Return a reason and the next safe operation. Never wait for an interactive prompt. |

Key work by run, stage, subject and input revision. Record attempts separately. For the first recovery test, let shot A finish and interrupt B after a fake provider accepts it. Restart without repeating A or submitting B twice. If B cannot be reconciled, the join must not publish.

Architecture and proof: SLA-29 -> SLA-35 -> SLA-41. Recovery behavior: SLA-71.

## 3. Which framework to test first

**Trial ADK-Rust first, with Rig as the comparison.** Unattended runs make a simple default-deny policy particularly valuable. Rig's recording support could make it the better choice if access checks are equally reliable and replay is easier.

### Identical test for both candidates

Pin each library and use the same fake model transcript. Give the role a permitted chute reference, a forbidden marker from another project and the premise of *The Last Drop*. Require an outline containing a title and ordered beats with source IDs. Keep only a read tool authorized.

- **Success:** Produce one valid outline. The forbidden marker appears in neither the request nor the trace.
- **Bad output:** Omit the beats, allow one repair, then test both a valid correction and a repeated failure. The latter must publish nothing.
- **Routing and access:** Simulate a rate limit before output. Record one authorized fallback. A request to publish directly must invoke zero handlers.
- **Cancellation:** Stop while a fake tool is waiting. No new calls or output may appear after cancellation. Record the stop latency.
- **Decision:** Disqualify candidates that fail containment, correctness or recovery. Compare the remaining adapter code, dependencies and replay effort. Save the versions, sanitized traces, outcomes and remaining gaps before selecting one. Real provider compatibility is a separate opt-in check.

**Development is separate.** Neon coordinates issue pickup, GPT Astra authors development skill packages and Muse Ember handles other worker jobs. Treat these as configurable preferences, not verified endpoint IDs or production assignments. See SLA-31, SLA-32 and SLA-46.

## 4. A portable creative director skill

The package is data, not executable code. A compatible runtime loads the exact pinned version, checks its contract and capabilities against the run policy, and validates input and output. A skill cannot give itself tools. The director chooses a visible cause and payoff. The art department resolves physical details, and a later writer expands dialogue without changing the ending.

**Contract 1 notation.** All listed fields are required. `text` is a nonempty string, `positiveInteger` is greater than zero, `ref` identifies a pinned revision, `[]` denotes a list, and `story|explainer` is an enum. A `beat` has integer `start`, exclusive `end` and a nonempty `beat` description. Require full frame coverage, known references and a compatible contract version. Store immutable instructions, examples and evaluation IDs together.

```json
{
  "id": "slate.creative-director",
  "version": "1.0.0",
  "contract": 1,
  "requires": [],
  "instructions": "Translate the premise into one visible cause and effect. Preserve every cited project fact. Put new choices only in shortDirection. Specify a visible opening, a payoff and time for the viewer to read it. Return only the declared output.",
  "input": {
    "kind": "story|explainer",
    "premise": "text",
    "audience": "text",
    "canon": "ref[]",
    "fps": "positiveInteger",
    "frameCount": "positiveInteger"
  },
  "output": {
    "canonUsed": "ref[]",
    "shortDirection": {
      "intent": "text",
      "hook": "text",
      "payoff": "text",
      "metaphor": "text",
      "palette": "text[]",
      "pacing": "beat[]",
      "constraints": "text[]"
    }
  },
  "examples": [
    "story",
    "explainer"
  ],
  "evaluations": [
    "story-visible-payoff",
    "explainer-visible-gauge",
    "reject-reversal"
  ]
}
```

### Evaluation and safe improvement

| Case | Expected result |
| -- | -- |
| `story-visible-payoff` | Show the bead before movement, preserve direction and let the viewer see the flower open after impact. |
| `explainer-visible-gauge` | The gauge visibly changes after the input arrives. The flower is replaced only for this short. |
| `reject-reversal` | Reject "make it cinematic, reverse direction and cut before the bloom". It conflicts with the motion rule and hides the payoff. |
| Invalid package | Reject `fps: intish`, an empty evaluations list or a request for the unsupported `publish` capability. Do not fall back to unvalidated instructions. |

When a production role notices that the output indicator disappears too early, it may propose "hold the changed indicator through the final beat." Store the candidate with its source run, examples, expected improvement and requested capabilities. Evaluate against the pinned baseline on held-out stories and explainers. Promote only if there is a demonstrated improvement, no hard-check regression and no extra permissions or budget overrun. Otherwise keep the baseline. A promoted revision is available to later runs of that project only. Preserve the prior version for rollback.

Skill contract and examples: SLA-33 and SLA-40. Candidate isolation and promotion: SLA-80 and SLA-85.

## What to demonstrate first

1. **Offline recovery.** Start with fake role and media adapters. Reconcile an interrupted request and prove a second submission never happens. In parallel, run the two framework trials and keep their traces.
2. **One real film.** Use the fixed manifest, real Blender frames, recorded sound and FFmpeg. Interrupt at frame 217, corrupt one earlier frame, and rebuild only missing or corrupt work. Compare against a clean 360-frame run on the same renderer. Verify a final MP4 with synchronized sound. (SLA-86)
3. **Two briefs, one world.** Produce the story and gauge explainer unattended. Introduce one reusable asset and one evaluated skill revision. Confirm the first cut is unchanged and recover one failed chunk. Use cheap fixtures for the five-minute boundary. (SLA-89)
