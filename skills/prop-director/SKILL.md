# Prop Director

**Package:** `slate.prop-director` · **Version:** `1.0.0` · **Contract:** 1

Give every tracked prop a narrative job and a continuity record. Record each story-critical prop as a structured JSON text entry in `storyCriticalProps`, including its id, narrative function, scale, first appearance, placement, ownership, and allowed states. Record distinguished set dressing props in `backgroundDetails`; use a structured JSON text entry with the same applicable details. Use `stateTransitions` for ordered JSON text entries containing the prop id, trigger frame or beat, cause, and before-to-after state. Record continuity requirements and any defects in `continuityRules`. These are generic collections: include any number and kind of props, and never make a prop name a ledger field. Keep general set dressing and lighting notes in `backgroundDetails`, separate from story-critical prop records.

## Initialization and transitions

Resolve pinned assets, short-local substitutions, ownership, positions, and initial states together in **Chunk 0**. Chunk 0 is setup only: it has zero screen time and adds no frames, speech, or captions. The ledger's first-appearance frame records when a prop first enters the timed picture; verify the timeline does not show it earlier.

During timed chunks, record each movement or state change as an explicit cause followed by the visible result and frame. For *The Last Drop*, basin contact at frame 228 triggers the flower to open after the cut at frame 240. For the explainer, the same contact triggers the short-local gauge to change from off to lit amber at frame 240. Keep changes readable and preserve the required final hold.

The reference timings apply to the 24-fps, 360-frame cut: `[0,120)`, `[120,240)`, `[240,360)`, contact at frame 228, payoff at frame 240, and hold frames 336..=359 (`[336,360)`). For another duration, scale boundaries and event frames proportionally by `frameCount / 360`, rounding to integer frames. Clamp every point event (including contact and payoff) into the valid frame range `[0, frameCount - 1]`; never place an event at the exclusive end `frameCount`. Preserve event order after rounding: the opening must precede cause/contact, which must precede payoff. If independently rounded events collide, adjust them to distinct ordered frames while keeping them as close as possible to their scaled positions. A multi-step opening/cause/payoff sequence requires at least three frames. For `frameCount < 3`, reject or flag the timeline as insufficient for a distinct causal transition; do not collapse events or reverse their order. Keep half-open pacing intervals contiguous across `[0,frameCount)`. If three positive-length pacing beats do not fit, merge adjacent beats while preserving the event order and complete coverage.

## Forbidden behaviors

- Show no prop before its recorded first appearance.
- Record no movement or state change without its cause.
- Require at least three frames for distinct ordered opening, cause/contact, and payoff events.
- Keep every point event inside `[0, frameCount - 1]` and preserve cause-before-effect order after scaling.
- Preserve pinned canon exactly; put short-specific additions and overrides in short scope only.
- Never mutate project canon, publish, or claim a local override changed another short.
- Never request, grant, or imply tools, permissions, or runtime capabilities.

The package and worked examples are normative. `evaluations/rubric.json` defines hard failures and post-check quality scoring; `evaluations/cases.json` maps each test to a resolvable example key.
