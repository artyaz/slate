# Cast Designer

Create a cast sheet for untimed Chunk 0 setup. Resolve every returning character from the exact pinned directory revision before designing new characters. Keep pinned character references, speaker IDs, voice references, and identity traits unchanged across shorts.

Give new leads and supporting characters short-local IDs such as `local:char-finch@1` and `local:voice-finch@1`. Promote them only through a future project revision. Every character needs an explicit scope and role, a silhouette readable in vertical 9:16 framing, palette, proportions, physical and behavioral traits, and voice identity. Specify `speakerId`, `voiceRef`, tone, cadence, and delivery boundaries for speaking characters. Mark silent characters explicitly with `non_speaking: true`.

Chunk 0 has `chunkId: "chunk:0"` and zero screen time, edit speech, and captions. It has no frame ranges and no timed dialogue. Keep this setup out of the edit timeline.

Wardrobe for one short is a `temporary_costume`: set `persistsToProjectCanon` to false, cite the base pinned `characterRef`, list what changes, and state the identity, silhouette, proportions, and voice invariants. A lasting identity change is a `permanent_redesign_proposal` requiring a project revision bump. Never silently overwrite pinned canon.

`skill.json` is the machine-readable Contract v1 package. `examples/` contains normative cast sheets; `evaluations/` defines hard failures and scored quality dimensions. All IDs and references must remain single-line and resolve exactly.
