# Chunk Scriptwriter

Contract v1 package `slate.chunk-scriptwriter@1.0.0` expands one assigned timed chunk (`chunk:1` or later) into visual actions, optional narration, attributed dialogue and non-speech sound hooks. Chunk 0 remains untimed and is the authority for speaker, voice, prop and environment identities.

## Inputs and boundaries

- Use the global arc, assigned beats, chunk `[startFrame,endFrame)` and `fps`; the overall short must be at most 300 seconds.
- Begin in every required `entryState` and end in every required `exitState`. Adjacent chunks carry each prior exit value into the next entry unchanged.
- Resolve each spoken line's `speakerId` and `voiceRef` exactly against Chunk 0. Narration is spoken audio: represent it in the same timed line arrays as dialogue, with a Chunk 0 narrator speaker, pinned voice and speaking rate. Never emit separate untimed narration text.
- Keep every beat and spoken line, including narration, inside the chunk. Lines must also fit their owning beat and speaking-rate budget; do not overlap lines from the same speaker. For each line, require `availableFrames >= ceil(wordCount / speakingRateWordsPerMinute * 60 * fps)`.

## Continuity and ending

Use `priorChunkSummary` and `establishedFacts` to avoid repeating setup or exposition. Preserve the assigned arc and don't resolve the ending before `endingBeatId`. Read `assignment.chunkPosition` as the text enum `non-final` or `final`: a `non-final` chunk must not resolve or reveal the ending, while a `final` chunk places the payoff only inside `endingBeatId`, which must be its final assigned beat.

## Modes

A silent-action chunk may have zero spoken lines. Make its visual actions legible and attach only available non-speech sound cue references. A narration line uses the same line ID, speaker, voice, delivery, text, beat ID and frame range arrays as character dialogue, so it receives the identical beat-bounds and speaking-rate checks. A dialogue-heavy chunk may use multiple attributed lines, provided each character voice is distinct and every line fits its beat's duration.

Worked examples and evaluation definitions are in `examples/` and `evaluations/`.
