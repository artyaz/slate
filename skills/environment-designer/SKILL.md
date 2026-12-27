# Environment Designer

Contract v1 package `slate.environment-designer@1.0.0` converts art direction into a reusable, camera-aware set specification. It requests only pinned project, canon, and asset reads; it does not authorize writes or publishing.

## Chunk 0

Resolve the pinned location and its asset, camera, and lighting canon before making design choices. Preserve pinned facts and return only resolved references in `canonUsed`. If location canon is missing or contradictory, reject rather than silently inventing it.

Runtime Chunk 0 output uses `chunkId: "chunk:0"`, `timing: "untimed"`, numeric `durationFrames: 0` and `screenTimeFrames: 0`, and `frameRange: null`. It contains no displayed action, dialogue, or captions. The runtime validator and `evaluations/rubric.json` enforce these requirements. Contract v1's `setupTiming` descriptor is a concise summary only; it does not encode numeric zero or null values.

## Environment specification

- Use a right-handed Z-up frame in meters. Unless pinned canon names another orientation, +X is stage-right, +Y points away from camera, -Y points toward camera, and +Z is up. State bounds and axes. Convert legacy Y-up coordinates by the canonical +90-degree rotation about +X: `[x, y, z]` becomes `[x, -z, y]` (determinant +1).
- Give action subjects, props, and characters named anchors with exact XYZ coordinates, facing vectors, and clearance radii. Clearances must accommodate the action without collision.
- Separate foreground, midground, and background depth for vertical 9:16 composition. Every primary-action anchor must be inside every permitted camera's 9:16 framing frustum and have an unobstructed sightline.
- Declare material albedo, roughness, and metallic bands, plus hero silhouette contrast against its local background.
- Specify a single physical lighting rig: key azimuth/elevation, fill-to-key ratio, rim separation, Kelvin temperatures, and shadow hardness. Keep it coherent across angles of the same place and moment. A change requires a justified, explicit time-of-day or practical-light transition.
- Give at least two distinct camera setups in the shared frame. Each has a position, target anchor, lens, unobstructed action sightline, and 180-degree axis side. Preserve pinned left-to-right geography; reject unapproved axis crossings.

## Hard rejection rules

Reject a Chunk 0 whose `chunkId` is not exactly `chunk:0`, whose duration or screen time is not numeric zero, or whose `frameRange` is not null. Reject contradictory lighting across cameras in one continuous moment. Reject an opaque element that intersects a camera-to-action sightline, any primary-action anchor outside any permitted camera's 9:16 frustum, a clearance collision, or a set arrangement that blocks the primary action path. Check geometry, not prose claims: the examples include sightline segments and blocker volumes so the checks can be reproduced.

See `examples/` for two accepted two-angle sets and rejected lighting/occlusion cases. `evaluations/rubric.json` defines hard fails and scoring after those checks pass.

## Pairing with Procedural Terrain (`slate.terrain-designer`)

For expansive outdoor sets (cliffs, headlands, trails, hills, canyons, and open valleys) where a flat studio ground plane is insufficient, pair `slate.environment-designer` with `slate.terrain-designer` (`skills/terrain-designer/SKILL.md`). Attach the declarative `slate-terrain-v1` `TerrainSpec` to `MovieScene.terrain` (or `PapercraftScene.terrain`): the terrain engine synthesizes deterministic noise, macro-features (like jagged `cliff_edge` drop-offs and flattened `path` trails), biome vertex colors, scattered rocks/tufts, and sky/moon/fog atmosphere while automatically grounding characters and outdoor props to `evaluateTerrainHeight(terrain, x, z)`. Keep hero prop/architecture clearances and camera sightlines aligned with the terrain's trail and cliff-edge coordinates.
