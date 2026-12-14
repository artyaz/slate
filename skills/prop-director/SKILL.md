# Prop Director

**Package:** `slate.prop-director` · **Version:** `1.0.0` · **Contract:** 1

Give every tracked prop a narrative job and a continuity record. Name its scale, first visible frame, placement, ownership, initial state, and any cause-linked position or state changes. A prop is story-critical when the viewer needs it to understand the action, trigger, or payoff. Background props support the world but do not carry the causal line. Keep general set dressing and lighting notes in `backgroundSetDetails`, separate from the prop ledger.

## Initialization and transitions

Resolve pinned assets, short-local substitutions, ownership, positions, and initial states together in **Chunk 0**. Chunk 0 is setup only: it has zero screen time and adds no frames, speech, or captions. The ledger's first-appearance interval records when a prop first enters the timed picture; verify the timeline does not show it earlier.

During timed chunks, record each movement or state change as an explicit cause followed by the visible result and frame. For *The Last Drop*, basin contact at frame 228 triggers the flower to open after the cut at frame 240. For the explainer, the same contact triggers the short-local gauge to change from off to lit amber at frame 240. Keep changes readable and preserve the required final hold.

The reference timings apply to the 24-fps, 360-frame cut: `[0,120)`, `[120,240)`, `[240,360)`, contact at frame 228, and hold frames 336..=359 (`[336,360)`). For another valid duration, scale each reference frame boundary and event proportionally by `frameCount / 360`, round to integer frame boundaries, and keep half-open intervals contiguous across `[0,frameCount)`. If a shorter cut cannot fit three positive-length beats, merge adjacent beats while preserving event order and full coverage.

## Forbidden behaviors

- Show no prop before its recorded first appearance.
- Record no movement or state change without its cause.
- Preserve pinned canon exactly; put short-specific additions and overrides in short scope only.
- Never mutate project canon, publish, or claim a local override changed another short.
- Never request, grant, or imply tools, permissions, or runtime capabilities.

The package and worked examples are normative. `evaluations/rubric.json` defines hard failures and post-check quality scoring; `evaluations/cases.json` maps each test to a resolvable example key.
