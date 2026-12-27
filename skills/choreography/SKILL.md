---
name: choreography
description: Direct full-body actor blocking, asymmetric layered poses, anticipation and narrative rhythm, actor-to-prop pickups/carries/hand-offs/placements, and aspect/fps-matched camera staging with holds and adjacent-frame cuts (`ChoreographyScript`) for Slate's Papercraft 3D stage.
---

# Slate Choreographer (`slate.choreographer`)

Use this skill to author a validated `ChoreographyScript` JSON plan coordinating actors, brief-driven locomotion, asymmetric physical pose offsets, anticipation and settling rhythm, prop interactions, unheld prop trajectories, and aspect/fps-matched camera cues with motivated holds and cuts.

Read [the coordinate system, scale math, reach envelopes, camera cut mechanics, and prop-interaction recipes](references/blocking-and-props.md) before authoring waypoints.

## Stage Space, Scale & Rig Conventions

- **Coordinate System**: Y-up, `+Z`-front, right-handed world space.
  - **`y = 0.0`** is the ground plane. Never place floor waypoints below `y = -0.05` (validated by `ChoreographyScript::validate()`).
  - **`+X`** is stage left (viewer's right when camera sits on `+Z` looking toward `0`).
  - **`-X`** is stage right (viewer's left).
- **Facing Yaw (`facing_deg`)**:
  - `0°` = faces `+Z` (directly toward front camera)
  - `+90°` = faces `+X`
  - `-90°` = faces `-X`
  - `180°` = faces `-Z` (away from camera)
- **Exact Actor Scale & Vertical Landmarks**:
  - ALWAYS derive reach distances, prop heights, eye-lines, and vertical camera targets from each actor's supplied `physical_summary` (`standing_height`, `hip_y`, `shoulder_y`, `arm_reach`, `head_scale`).
  - Typical Papercraft human fallback when unspecified (e.g. Milo defaults): `standing_height ≈ 3.45–4.45u` (default `3.92u`), `hip_y ≈ 1.15–1.60u` (`1.33u`), `shoulder_y ≈ 1.90–2.45u` (`2.09u`), `head/eye_y ≈ 2.85–3.50u` (`3.12u`), `arm_reach ≈ 0.75–1.05u` (`0.84u`).
  - Always add local `groundY` (floor height or terrain elevation) to vertical camera targets so heads and facial acting stay cleanly framed.
- **10 Built-in Base Actions** (exact PascalCase strings ONLY from `viewer/papercraft/studio/motion.mjs`):
  `"Idle"` (`4.00s`), `"Wave"` (`3.20s`), `"Walk"` (`1.24s`), `"Run"` (`0.68s`), `"Dance"` (`2.60s`), `"Jump"` (`1.65s`), `"Curious"` (`4.40s`), `"Story"` (`5.20s`), `"Gasp"` (`3.40s`), `"Wink"` (`2.60s`).
  - Select actions strictly from the brief's physical verbs and emotional progression; never rely on canned poses or stock trajectories unrelated to the brief.
- **Layered `pose_offsets`** (exact 14 supported keys ONLY; omit zeros):
  `torso_lean_deg`, `torso_twist_deg`, `head_yaw_deg`, `head_pitch_deg`, `head_tilt_deg`, `left_arm_raise`, `right_arm_raise`, `left_arm_reach`, `right_arm_reach`, `left_elbow_bend`, `right_elbow_bend`, `left_hand_grip`, `right_hand_grip`, `crouch`.
- **Terrain-Grounded Outdoor Blocking**: When a `MovieScene` defines a procedural `terrain` (`slate-terrain-v1`), `FilmStage` automatically grounds every actor to `evaluateTerrainHeight(terrain, x, z) + waypoint.position[1]`. Keep ground waypoints at `y = 0.0` along walkable terrain paths/clearings, respect steep slopes or drop-off margins (`>= 1.0–1.5u` clearance if a drop-off exists), and add `groundY` to camera positions and targets.

## Directing Rules for Physical Believability & Editorial Rhythm

1. **Stage Purposeful Alternatives**:
   Match blocking geometry to the brief and environment (diagonals, curved paths, foreground-to-background depth, landmark/furniture interplay, over-shoulder geometry) instead of defaulting to flat left-to-right lines at `z = 0` or straight single-axis runs.
2. **Anticipation, Asymmetry & Narrative Rhythm**:
   - Structure major beats as **anticipation -> peak action -> follow-through / settling hold** scaled to `fps` and shot duration (`(frame_end - frame_start) / fps` seconds). Precede turns, stops, reaches, lifts, or jumps with a brief anticipation waypoint (~`0.15–0.40s`: slight `crouch` dip, counter-twist, or head/eye lead before hips rotate), and hold meaningful beats (~`0.6–1.5s`) so silhouettes and expressions register.
   - Avoid mirror-symmetric arms (`left_arm_raise == right_arm_raise`, equal elbow bends) unless carrying a centered load with `both_hands`. Pair active reaches/gestures with opposite-arm counterbalance plus `torso_twist_deg`, `torso_lean_deg`, and `head_yaw_deg`/`head_pitch_deg`/`head_tilt_deg`.
   - Keep travel distance physically consistent with `fps` and locomotion speed (`Walk` ~`0.85–1.35 u/s`, `Run` ~`2.4–4.2 u/s`) so actors never skate or teleport.
3. **Respect Actor Reach Envelopes & Complete Prop Chains**:
   - Move the actor within `~0.45–0.85 * arm_reach` horizontally before `grasp`, pairing `crouch` and `torso_lean_deg` to prop height.
   - Every manipulation follows physical causality:
     `approach` -> `reach` -> `grasp` -> `carry` / `use` / `hand_off` -> `place` -> `release`.
   - Holding phases (`grasp`, `carry`, `use`, `hand_off`) attach the prop to the actor's wrist socket via `attach_offset` and `attach_rotation_deg`. Non-holding phases (`approach`, `reach`, `place`, `release`) specify `world_target_position` and `world_target_rotation_deg`.
4. **Zero Conflicting Dual-Holds & Clean Hand-Offs**:
   - `ChoreographyScript::validate()` rejects any script where one actor holds two different props with overlapping hands (`left_hand`, `right_hand`, `both_hands`) on overlapping `[start_frame, end_frame)` intervals. Free a hand with `release` before grasping another prop.
   - For two-actor hand-offs, end Actor A's `hand_off` at the exact frame `F` where Actor A starts `release` and Actor B starts `grasp`, sharing matching exchange `world_target_position` coordinates.
   - Synchronize `prop_tracks` keyframes for unheld rest states before first `grasp` and at/after `release` so props never pop.
5. **Aspect/FPS-Matched Camera, Motivated Holds & Adjacent-Frame Cuts**:
   - Match framing, distance, and `lens_mm` (`12.0..=200.0`, 36mm film gauge) to the requested aspect ratio and `camera_style` — NEVER assume 9:16 unless requested (16:9 widescreen supports lateral rule-of-thirds & two-shots; 9:16 vertical narrows horizontal framing and favors depth staging or wider lenses; 1:1 balances both).
   - `FilmStage` smoothsteps between consecutive `camera_cues`, so:
     - **Camera Hold**: repeat identical `position`, `target`, and `lens_mm` at hold-start and hold-end frames.
     - **Motivated Hard Cut**: place two **adjacent-frame cues** — outgoing Shot A hold at `frame: F - 1`, incoming Shot B start at `frame: F` (strictly ascending; NEVER duplicate frame numbers; NEVER invent `cut`/`transition`/`easing` fields).
     - **Motivated Move**: interpolate only across purposeful camera moves (tracking, push-in, reveal), then settle into a hold or adjacent-frame cut.
   - Preserve 180-degree axis continuity across cuts unless crossing is intentionally motivated by blocking.
   - Vary clear `snake_case` `shot_size` tokens across beats (`extreme_wide`, `wide`, `medium_wide`, `full`, `medium_full`, `medium`, `medium_close`, `close_up`, `extreme_close_up`, `two_shot`, `over_shoulder`, `insert`, `high_angle`, `low_angle`).
6. **Strict Schema Hygiene**:
   Emit ONLY the exact supported JSON fields below — never invent unsupported fields on waypoints, `pose_offsets`, prop interactions, or `camera_cues`.

## `ChoreographyScript` Schema (`choreographyJson`)

```json
{
  "shot_id": "shot:03-lantern-pickup",
  "fps": 24,
  "frame_start": 0,
  "frame_end": 144,
  "staging_summary": "One-sentence spatial and editorial overview.",
  "actors": [
    {
      "actor_id": "char:mara@1",
      "role_note": "Lead",
      "waypoints": [
        {
          "frame": 0,
          "position": [0.0, 0.0, 0.0],
          "facing_deg": 0.0,
          "action": "Idle",
          "energy": 0.5,
          "speed": 1.0,
          "pose_offsets": {},
          "note": "Opening mark"
        }
      ]
    }
  ],
  "prop_interactions": [],
  "prop_tracks": [],
  "camera_cues": []
}
```

## Emergency stops

For an urgent brake from a run, author an actor-level stops array. Each event has integer plant_frame < skid_end_frame < catch_frame < settle_frame, lead_foot ('left' or 'right') and intensity (0..1). Use [] for ordinary movement. The root path determines actual speed. Maintain travel through recognition and into the heel strike, then travel a smaller distance during the slip, come nearly to rest by the catch and hold through recovery. Key those events in waypoints. At 24 fps allow about 5–9 frames of slip, 3–6 more to catch, then 10–18 to regain balance. Scale with fps. Avoid a late walk cycle or decelerating before the event. The rig handles heel reach, knee compression, torso recoil, forward overshoot and uneven balancing arms. Use restrained pose offsets during the event. Keep the foot and the reaching toe on firm ground. Leave sprint arms free to pump between poses.

When a separate camera operator is assigned, leave `camera_cues` empty and give the operator clear action and eyeline marks.
