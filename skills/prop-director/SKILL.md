# Prop Director

**Package:** `slate.prop-director` · **Version:** `1.0.0` · **Contract:** 1

Give every tracked prop a narrative job and a continuity record. Record each story-critical prop as a structured JSON text entry in `storyCriticalProps`, including its id, narrative function, scale, first appearance, placement, ownership, and allowed states. Record distinguished set dressing props in `backgroundDetails`; use a structured JSON text entry with the same applicable details. Use `stateTransitions` for ordered JSON text entries containing the prop id, trigger frame or beat, cause, and before-to-after state. Record continuity requirements and any defects in `continuityRules`. These are generic collections: include any number and kind of props, and never make a prop name a ledger field. Keep general set dressing and lighting notes in `backgroundDetails`, separate from story-critical prop records.

## Initialization and transitions

Resolve pinned assets, short-local substitutions, ownership, positions, and initial states together in **Chunk 0**. Chunk 0 is setup only: it has zero screen time and adds no frames, speech, or captions. The ledger's first-appearance frame records when a prop first enters the timed picture; verify the timeline does not show it earlier.

During timed chunks, record each movement or state change as an explicit cause followed by the visible result and frame. For *The Last Drop*, basin contact at frame 228 triggers the flower to open after the cut at frame 240. For the explainer, the same contact triggers the short-local gauge to change from off to lit amber at frame 240. Keep changes readable and preserve the required final hold.

The reference timings apply to the 24-fps, 360-frame cut: `[0,120)`, `[120,240)`, `[240,360)`, contact at frame 228, payoff at frame 240, and hold frames 336..=359 (`[336,360)`). For another duration, scale boundaries and event frames proportionally by `frameCount / 360`, rounding to integer frames. Clamp every point event (including contact and payoff) into the valid frame range `[0, frameCount - 1]`; never place an event at the exclusive end `frameCount`. Preserve event order after rounding: the opening must precede cause/contact, which must precede payoff. If independently rounded events collide, adjust them to distinct ordered frames while keeping them as close as possible to their scaled positions. A multi-step opening/cause/payoff sequence requires at least three frames. For `frameCount < 3`, reject or flag the timeline as insufficient for a distinct causal transition; do not collapse events or reverse their order. Keep half-open pacing intervals contiguous across `[0,frameCount)`. If three positive-length pacing beats do not fit, merge adjacent beats while preserving the event order and complete coverage.

## Practical staging: silhouette, scale, placement, and materials

Design and stage props so they read immediately at shot distance rather than disappearing into the set:

- **Scale against the Papercraft actor rig (3.2–4.0 stage units tall).** Slate's character rigs stand roughly `3.2–4.0` scene units tall (about `2.0` stage units per real-world meter). Never author outdoor or character-stage props in raw 1:1 meters without checking their ratio against the cast:
  - Handheld hero props (lantern, mug, tool, compass): **`0.55–0.85u`** tall so they remain readable in medium and wide frames (a `0.35u` lantern is smaller than a character's boot and vanishes at wide distance).
  - Tabletop and bench surfaces: **`1.0–1.25u`** surface height for standing characters; miniature tabletop/macro sets (such as a bench-only cut with no standing cast) declare their own consistent miniature scale.
  - Standing signs, warning posts, bollards, lamp posts: **`2.4–3.4u`** tall with a bold graphic board (`>= 1.0u` wide) so hazard graphics read above waist height.
  - Trees, arches, and background landmarks: **`6.0–10.0u`** for midground trees/structures and proportionally larger distant landmarks sized for camera distance.
- **Silhouette clarity and non-duplicate scenery.** Give each hero prop one unmistakable outer contour and open negative space (e.g., an overhanging sign arm, hanging bail, or offset slat). Never populate a frame with crude duplicate copies of the same scenery silhouette side by side: if reusing an asset is unavoidable, vary silhouette orientation, non-uniform aspect, elevation, and framing depth so two instances never read as clones—better yet, specify distinct companion silhouettes in `backgroundDetails`.
- **Grounded placement, facing, and `prop_tracks`.** Seat standing props with their resting base cleanly on local `y = 0` (avoid floating gaps or centered origins that sink half the mesh underground). Keep terrain-grounded props at local `y = 0` (`|y| < 0.25`) so the stage snaps them to terrain height and seats them onto gentle slopes; use explicit world `y` (`|y| >= 0.25`) only for tabletops, shelves, hanging fixtures, or submerged abyss landmarks. Orient sign boards, gauges, and focal faces toward the active camera side or action sightline—never edge-on or facing away from the lens. Keep active sprint/walk corridors unobstructed, and coordinate unheld prop rest poses and trajectories with `prop_tracks` keyframes so props never pop or teleport.
- **Materials, value separation, and motivated practical light.** Ensure every story-critical prop separates in value and hue from the backdrop behind it—especially in nocturnal or foggy scenes where dark timber, rust iron, and muted paint merge into the sky or ground unless anchored by high-value contrast faces (bone/cream stripes, warm brass rims, or motivated practical light). Reserve emissive glow and local practical lights strictly for props whose narrative function justifies light emission (lit lanterns, flames, candles, beacons, lit gauges); keep structural wood, stone, metal hardware, foliage, and unlit props matte and non-emissive.

## Forbidden behaviors

- Show no prop before its recorded first appearance.
- Record no movement or state change without its cause.
- Require at least three frames for distinct ordered opening, cause/contact, and payoff events.
- Keep every point event inside `[0, frameCount - 1]` and preserve cause-before-effect order after scaling.
- Preserve pinned canon exactly; put short-specific additions and overrides in short scope only.
- Never mutate project canon, publish, or claim a local override changed another short.
- Never request, grant, or imply tools, permissions, or runtime capabilities.

The package and worked examples are normative. `evaluations/rubric.json` defines hard failures and post-check quality scoring; `evaluations/cases.json` maps each test to a resolvable example key.
