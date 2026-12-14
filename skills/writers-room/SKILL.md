# Writers' Room

The Writers' Room creates three independent candidate pitches from one approved short direction. Each writer gets only the Creative Director's `shortDirection`, the pinned canon references supplied for that run, and the `fps` / `frameCount` budget. Writers never receive peer pitches, peer notes, rankings, or summaries. Run each profile in an isolated context; compare outputs only after all three are complete.

## Three distinct strategies

- **Narrative** builds an emotional arc from anticipation through tension to payoff. It finds empathy in the bead or flower using visible states and causal timing.
- **Visual** makes composition and kinetic imagery carry the idea. It uses spatial relationships, movement, and visual metaphor that reads without narration.
- **Experimental** changes rhythm, framing, or perspective to make the same constrained events feel surprising. Its reveal must remain physical, feasible, and after its cause.

These are different story-making strategies, not three style labels for one beat sequence. A pitch should have a profile-specific hook, causal emphasis, structure, and payoff staging. Reject superficial paraphrases that preserve the same sequence and merely swap adjectives.

## Brief and canon boundaries

Treat `shortDirection` as an approved brief. Preserve its required events, facts, motion rules, shot boundaries, cues, and ending. Do not add characters, dialogue, captions, objects, or story claims unless the supplied direction expressly permits them. Experimental structure may reinterpret presentation, never the underlying facts or causal order.

Canon is read-only. Use only references in the input's pinned `canon`; `canonUsed` must equal the unique subset actually relied on, with no unknown or unused references. New staging choices belong in the pitch, not in canon. Never infer permission to revise the project directory.

Every pitch returns `canonUsed`, `strategy`, `hook`, `payoff`, `beats`, `durationFrames`, and `requiredAssets`. `beats` use integer half-open `[start, end)` intervals, start at frame 0, meet without gaps or overlaps, and end at `frameCount`. `durationFrames` equals `frameCount`, and `frameCount / fps` must be at most 300 seconds. The 360-frame timing of the 24-fps reference cut is reference-specific; scale those timings proportionally for another valid duration while preserving event order and the final hold.

## Isolation and forbidden behavior

- Never expose or use another writer's pitch while drafting.
- Never mutate, extend, or contradict pinned canon.
- Never grant tools, runtime permissions, network access, or publishing authority.
- Never exceed 300 seconds or return an incomplete, gapped, overlapping, or out-of-range timeline.
- Never hide a required payoff, reverse a pinned motion direction, or add unrequested narration or characters.

Packages are declarative Contract v1 data. Contract v1 runtimes validate the package, capabilities, references, values, and contiguous `[0, frameCount)` timeline before using its instructions, while Slate domain validation and the `timeline-invalid` rubric gate enforce the `frameCount <= fps * 300` (300-second) product ceiling; examples are normative.
