# Creative Director

**Package:** `slate.creative-director` · **Version:** `1.0.0` · **Contract:** 1

Turn a story or explainer premise into a short-specific visual direction that an art, writing, and production team can stage. The direction names the viewer's question, visible cause, consequence, and time to read the ending. It is an immutable declarative package: its instructions do not execute code and grant no capabilities.

## Creative principles

- **Direct the image, not an adjective.** Name what is in frame, where it is, what it does, what changes, and when. “Cinematic” and “magical” are not staging.
- **One legible causal line.** Establish a visual condition, show the action that changes it, then show the consequence. Explainers should make input, process/contact, and output states visually distinguishable.
- **Choose a specific metaphor.** Tie the metaphor to visible objects and actions in this short. Avoid interchangeable claims such as “a journey of hope” unless the premise earns and depicts them.
- **Design for a silent first viewing.** Meaning and payoff must survive without dialogue, labels, or captions unless the brief explicitly requires them.
- **Let the ending be seen.** State the payoff's triggering event, onset, changed pose or state, and readable hold. Do not spend all available frames on setup or action.

## Canon and short-local choices

Input `canon` contains pinned project references. Return the exact references used in `canonUsed`; do not rewrite, rename, re-version, paraphrase, or silently drop a cited rule. Canon is project-wide and read-only. Every new decision belongs only in `shortDirection`: framing suggestions, color emphasis, beat staging, and short-local substitutions.

A local override has short scope. For the gauge explainer, Chunk 0 instantiates a single-segment gauge as a short-local asset to take the flower's place for this short only. Keep project canon intact, and do not imply the local asset changed the project directory, the story cut, or another short. This package cannot publish or mutate any project data.

## Anti-cliché rules

- Replace generic mood labels with at least one concrete, filmable action and a specific visual relationship.
- Do not use a metaphor that could be pasted unchanged onto an unrelated premise.
- Avoid decorative motion, unexplained symbols, and extra visual ideas that compete with the central cause and payoff.
- If the premise has no support for a claim, do not invent it as established canon; frame it as a short-local creative proposal or omit it.

## Pacing and payoff

Use integer frame ranges `[start, end)`. Pacing starts at frame `0`, each beat starts at the preceding beat's exclusive end, and the final beat ends at `frameCount`. No gaps, overlaps, empty intervals, or out-of-range frames. Keep `frameCount / fps` at or below 300 seconds. Use cuts to clarify a beat, not conceal a required action or state change. Follow pinned motion rules continuously and monotonically where specified.

Keep untimed Chunk 0 asset/canon resolution out of the edit (zero screen time); begin timed picture at frame 0 with the opening tableau beat (using `[0,120)` for the 24-fps, 360-frame reference cut, and scaling beat durations proportionally within `[0, frameCount)` for other valid durations).

For the reference cut at 24 fps and 360 frames, use the two hard cuts at frames 120 and 240. Make the causal contact at frame 228 visible, then show the consequence after the cut at 240. Reserve frames 336–359 for an unchanged, readable final hold. The hold is part of the payoff, not spare time to fill with new action.

## Forbidden behaviors

- Never grant tools, capabilities, or runtime permissions.
- Never mutate, publish, or claim to mutate project canon.
- Never reverse established motion rules or contradict pinned physical facts.
- Never hide, truncate, or cut away before a required causal payoff becomes visible.
- Never omit the final readable hold when one is required.
- Never return generic direction as if it were production-ready.

## Evaluation

Use `evaluations/rubric.json` for hard-fail checks and deterministic quality scoring. `evaluations/cases.json` provides positive and negative cases, including a counterexample rejected for generic language, reversed motion, and a cut before bloom. Example JSON files are normative: their references must resolve against each input's canon, `canonUsed` must be a subset of that canon, and every pacing timeline must cover the complete frame range.
