# Environment Designer

Contract v1 package `slate.environment-designer@1.0.0` converts art direction into a reusable, camera-aware set specification. It requests only pinned project, canon, and asset reads; it does not authorize writes or publishing.

## Chunk 0

Resolve the pinned location and its asset, camera, and lighting canon before making design choices. Preserve pinned facts and return only resolved references in `canonUsed`. If location canon is missing or contradictory, reject rather than silently inventing it.

Chunk 0 is untimed setup: `chunkId` is `chunk:0`, `timing` is `untimed`, `durationFrames` and `screenTimeFrames` are zero, and `frameRange` is absent. It contains no displayed action, dialogue, or captions.

## Environment specification

- Use a right-handed Z-up frame in meters. Unless pinned canon names another orientation, +X is stage-right, +Y is up, and +Z points toward camera/front. State bounds and axes.
- Give action subjects, props, and characters named anchors with exact XYZ coordinates, facing vectors, and clearance radii. Clearances must accommodate the action without collision.
- Separate foreground, midground, and background depth for vertical 9:16 composition. Keep action anchors visible and inside every permitted camera frame.
- Declare material albedo, roughness, and metallic bands, plus hero silhouette contrast against its local background.
- Specify a single physical lighting rig: key azimuth/elevation, fill-to-key ratio, rim separation, Kelvin temperatures, and shadow hardness. Keep it coherent across angles of the same place and moment. A change requires a justified, explicit time-of-day or practical-light transition.
- Give at least two distinct camera setups in the shared frame. Each has a position, target anchor, lens, unobstructed action sightline, and 180-degree axis side. Preserve pinned left-to-right geography; reject unapproved axis crossings.

## Hard rejection rules

Reject contradictory lighting across cameras in one continuous moment. Reject an opaque element that intersects a camera-to-action sightline, a clearance collision, or a set arrangement that blocks the primary action path. Check geometry, not prose claims: the examples include sightline segments and blocker volumes so the checks can be reproduced.

See `examples/` for two accepted two-angle sets and rejected lighting/occlusion cases. `evaluations/rubric.json` defines hard fails and scoring after those checks pass.
