# Blocking, Scale Math, Reach Envelopes, Camera Cuts & Prop-Interaction Reference

Mirrors `crates/slate-media/src/papercraft/character.rs` (`ChoreographyScript`, `ChoreographyAction`, `PoseOffsets`, `PropInteraction`, `HandBinding`, `InteractionPhase`), `viewer/papercraft/studio/character.mjs`, `viewer/papercraft/studio/motion.mjs`, and `viewer/slate-studio/stage3d.mjs`.

---

## 1. Stage Coordinate System & Ground Rules

- **Up axis**: `+Y`. Floor ground plane is **`y = 0.0`**.
  - Validator rejects any actor waypoint with `y < -0.05`.
  - Keep grounded walking/running/standing waypoints at `y = 0.0`. Raise `y > 0.0` only when standing on an explicit step, bench, or raised platform.
  - When `scene.terrain` (`slate-terrain-v1`) is active, `FilmStage` evaluates `worldY = evaluateTerrainHeight(terrain, x, z) + waypoint.position[1]`, so floor waypoints remain at `y = 0.0` and automatically follow terrain elevation.
- **Front axis**: `+Z` (toward front camera).
  - From a `+Z` camera looking toward origin: `-X` is screen-left (stage right), `+X` is screen-right (stage left).
- **Facing yaw (`facing_deg`)**:
  - `0°` -> facing `+Z` (toward camera)
  - `+90°` -> facing `+X` (moving screen-right)
  - `-90°` -> facing `-X` (moving screen-left)
  - `180°` -> facing `-Z` (away from camera)
  - **Staging readability**: Favor three-quarter orientations (`±20°..±55°`), diagonal entries, and depth arcs over flat 90° profiles or straight `z = 0` walks so torso twist, arm gestures, and facial acting read cleanly across every aspect ratio.

---

## 2. Exact Actor Physical Dimensions & Reach Envelopes

From `PapercraftCharacterSpec::physical_summary()` and `character.mjs` (sliders normalized `0..1`):
- `shoe_scale = 0.79 + 0.41 * feet`
- `ankle_h = (0.214 + 0.084 * soleHeight) * shoe_scale`
- `leg = 0.666 + 0.52 * height + 0.405 * legs`
- `trunk = 0.783 + 0.36 * height + 0.13 * (1 - legs)`
- `head_size = 0.812 + 0.342 * head`
- `hip_y = leg + ankle_h` — typical **`1.15–1.60u`** (Milo default: **`1.33u`**)
- `shoulder_y = hip_y + trunk * 0.738` — typical **`1.90–2.45u`** (Milo default: **`2.09u`**)
- `head_center_y / eye_y = hip_y + trunk - 0.02 + 0.16 + 0.616 * head_size` — typical **`2.85–3.50u`** (Milo default: **`3.12u`**)
- `standing_height = hip_y + trunk + 1.55 * head_size` — typical **`3.45–4.45u`** (Milo default: **`3.92u`**)
- `arm_reach = (0.308 + 0.21 * arms + 0.079 * height) * 1.87` — typical **`0.75–1.05u`** (Milo default: **`0.84u`**)

Always read each actor's supplied `physical_summary` before setting camera targets or prop distances; use the Milo defaults above only when `physical_summary` omits numeric heights.

### Comfortable Interaction Distances
| Task | Horizontal distance (actor center -> prop) | Recommended `crouch` / `torso_lean_deg` |
|---|---|---|
| Tabletop pickup (`y ≈ 0.85–1.10u`) | `0.45–0.68u` (`~0.55–0.75 * arm_reach`) | `torso_lean_deg: 12..18`, `crouch: 0.06..0.14` |
| Chest-height inspection / hand-off (`y ≈ 1.50–2.05u`) | `0.42–0.65u` (actor-to-actor `0.85–1.15u`) | `torso_lean_deg: 2..8`, `crouch: 0.0` |
| Low shelf / knee-height pickup (`y ≈ 0.40–0.75u`) | `0.45–0.65u` | `torso_lean_deg: 20..28`, `crouch: 0.35..0.55` |
| Floor pickup (`y ≈ 0.05–0.30u`) | `0.40–0.60u` | `torso_lean_deg: 28..35`, `crouch: 0.65..0.85` |

### FPS-Scaled Locomotion Pace
Scale waypoint frame intervals to the shot's `fps` (`delta_sec = delta_frames / fps`) so characters never skate or teleport:
- **`Walk`** (`1.24s` 2-step cycle): natural horizontal pace **`0.85–1.35 u/sec`** (at 24 fps, traversing `1.5u` takes ~`30–40` frames; at 30 fps, ~`38–50` frames).
- **`Run`** (`0.68s` athletic sprint cycle): brisk sprint pace **`2.4–4.2 u/sec`** (at 24 fps, traversing `4.0u` takes ~`24–40` frames; at 30 fps, ~`30–50` frames).
- **Anticipation & Settling Rhythm**:
  - Brief anticipation beat (weight shift, `crouch` dip, counter-twist, or head/eye lead): **`0.15–0.40s`** (`4–10` frames at 24 fps, `5–12` frames at 30 fps).
  - Readable dramatic/reaction hold: **`0.60–1.50s`** (`14–36` frames at 24 fps, `18–45` frames at 30 fps).

---

## 3. Built-in Actions & Blending Guide (`ChoreographyAction`)

Use ONLY these exact 10 PascalCase strings from `viewer/papercraft/studio/motion.mjs`:

| Action | Cycle Duration | Built-in Motion Signature | Best Choreography Use |
|---|---|---|---|
| `"Idle"` | `4.00s` | Gentle breathing shift, subtle head glance, grounded stance | Standing dialogue, reaches, pickups, listening, settling holds |
| `"Walk"` | `1.24s` | Opposite-arm/leg stride, hip sway, trunk counter-twist | Crossing stage, approaching tables/actors, carrying props |
| `"Run"` | `0.68s` | Athletic forward-lean sprint, high knee lift, vigorous arm pump | Urgent sprints, chases, dashes, hurried arrivals |
| `"Wave"` | `3.20s` | Raised performer-left salute wave, bright smile, head tilt | Greeting, signaling across distance, friendly farewell |
| `"Curious"` | `4.40s` | Head turn + tilt, raised right brow, attentive lean | Inspecting an object, noticing an off-screen cue |
| `"Story"` | `5.20s` | Conversational head turns, expressive mouth rhythm | Explaining, debating, gesturing during dialogue |
| `"Gasp"` | `3.40s` | Startled head lift, wide eyes, elastic head stretch | Sudden reveal, recoil beat, sharp realization |
| `"Wink"` | `2.60s` | Playful left-eye wink, crooked grin, slight head tilt | Punchline beat, conspiratorial glance |
| `"Dance"` | `2.60s` | Rhythmic bounce, hip shift, wide swinging arms | Celebration, musical beat, exuberant sway |
| `"Jump"` | `1.65s` | Anticipation crouch -> airborne lift -> landing compression | Hopping an obstacle, startled leap, victory jump |

### Waypoint Bounds
- `energy`: `0.0..=1.5` (default `0.56`; `0.32–0.48` calm holds, `0.55–0.85` purposeful locomotion, `0.90–1.30` high-energy sprint/dance/jump).
- `speed`: `0.0..=5.0` (default `1.0`; keep in `0.75–1.35` for naturalistic rhythm).

---

## 4. `pose_offsets` Reference (Exact 14 Supported Fields)

All fields default to `0.0` (omit zero fields; NEVER invent unsupported keys like `shoulder_shrug`, `hip_shift`, `knee_bend`, or `spine_roll`):

| Field | Range / Units | Effect in `stage3d.mjs` |
|---|---|---|
| `torso_lean_deg` | `-25..+40 deg` | Positive leans chest forward; negative leans chest back |
| `torso_twist_deg` | `-45..+45 deg` | Positive twists chest performer-left (`+X`); negative twists performer-right (`-X`) |
| `head_yaw_deg` | `-60..+60 deg` | Positive turns head performer-left (`+X`); negative turns head performer-right (`-X`) |
| `head_pitch_deg` | `-30..+35 deg` | Positive pitches head down; negative looks up |
| `head_tilt_deg` | `-25..+25 deg` | Rolls head ear-to-shoulder (curiosity, skepticism, empathy) |
| `left_arm_raise` / `right_arm_raise` | `-1.0..=1.5` | `0` = hanging at side; `0.45–0.65` = waist/table; `0.80–1.10` = chest/eye; `1.3+` = overhead |
| `left_arm_reach` / `right_arm_reach` | `-1.0..=1.0` | Lateral shoulder spread (`+` swings arm outward away from torso, `-` draws arm inward across chest) |
| `left_elbow_bend` / `right_elbow_bend` | `0.0..=1.5` | `0.1–0.3` = extended reach; `0.8–1.0` = ~90° carry/inspect bend; `1.2+` = tight hold near chest |
| `left_hand_grip` / `right_hand_grip` | `0.0..=1.0` | `0.15–0.25` = open palm; `0.75–0.95` = firm grasp on handle/prop |
| `crouch` | `0.0..=1.0` | Lowers hips (`-crouch * 0.22u`) for anticipation dips, braking/landing compression, and low pickups |

### Asymmetric Body Acting Rules
- Avoid mirror-symmetric arm values (`left_arm_raise == right_arm_raise`, `left_elbow_bend == right_elbow_bend`) except when carrying a centered load with `both_hands`.
- Counterbalance an active reaching or gesturing arm with a contrasting opposite arm (e.g. slightly trailing or braced near the waist), paired with `torso_twist_deg` and `head_tilt_deg` to create a living line of action.
- Lead physical turns with `head_yaw_deg` and `torso_twist_deg` one beat before `facing_deg` completes the rotation.

---

## 5. Prop-Interaction Phases & Attachment Recipes

### Exact Enum Tokens
- **`hand`** (`HandBinding`): `"left_hand"`, `"right_hand"`, `"both_hands"`
- **`phase`** (`InteractionPhase`):
  - **Non-holding**: `"approach"`, `"reach"`, `"place"`, `"release"`
  - **Holding** (`holds_prop() == true`): `"grasp"`, `"carry"`, `"use"`, `"hand_off"`

### Non-Conflicting Hold Rule (`ChoreographyScript::validate()`)
One actor CANNOT have two holding phases (`grasp`, `carry`, `use`, `hand_off`) for two **different** `prop_id`s with overlapping hands (`left_hand` overlaps `left_hand` & `both_hands`; `right_hand` overlaps `right_hand` & `both_hands`) during overlapping `[start_frame, end_frame)` intervals.

### Recipe A: Asymmetric Single-Hand Pickup, Inspect & Set-Down
1. `approach`: Actor `Walk`s on a slight diagonal to within `0.55u` of the prop; `prop_tracks` holds rest pose `[px, py, pz]`.
2. Anticipation + `reach`: Actor plants feet (`Idle`), dips briefly (`crouch: 0.08`), leads with head/gaze (`head_pitch_deg: 16`), twists chest toward the prop (`torso_twist_deg: -10`), extends right arm (`right_arm_raise: 0.54`, `right_elbow_bend: 0.30`) while left arm counterbalances (`left_arm_raise: 0.14`, `left_arm_reach: 0.18`, `left_elbow_bend: 0.42`).
3. `grasp`: Prop attaches to `right_hand` with `attach_offset: [0.0, -0.14, 0.06]` (hanging bail) or `[0.0, -0.04, 0.10]` (gripped body).
4. `use`: Actor turns three-quarter toward the camera (`Curious`), raising the prop toward chest height (`right_arm_raise: 0.78`, `right_elbow_bend: 0.96`) with asymmetric head tilt (`head_tilt_deg: 10`).
5. `place` -> `release`: Actor leans back over the surface, lowers prop to `world_target_position`, opens grip, and settles into a clean hold while `prop_tracks` locks the new rest pose from the release frame onward.

### Recipe B: Two-Handed Carry & Exact-Frame Hand-Off
1. **Actor A** `carry` -> `hand_off` (`F_handoff..F_transfer`): extends prop to shared center `world_target_position` at chest height (`y ≈ 0.5 * (A.shoulder_y + B.shoulder_y) - 0.35u`, typically `~1.55–1.75u`).
2. **Actor B** `reach` (`..F_transfer`): anticipates with slight `crouch: 0.06` and open palms beneath the exchange point.
3. **Exact Transfer at `F_transfer`**:
   - Actor A enters `release` at `F_transfer` (no longer holding).
   - Actor B enters `grasp` at `F_transfer` -> `carry` -> `place` -> `release`.
   - Zero frame gaps, zero overlapping dual ownership!

---

## 6. Aspect/FPS-Matched Camera Staging, Holds & Adjacent-Frame Cuts

### How `FilmStage` Evaluates `camera_cues`
`CameraBeat` has ONLY 6 supported fields: `frame`, `position`, `target`, `lens_mm` (`12.0..=200.0`, 36mm film gauge), `shot_size`, `note`. NEVER invent `cut`, `transition`, `easing`, `fov_deg`, or `roll_deg`.

Between consecutive strictly ascending cues `a` and `b`, `FilmStage` applies smoothstep interpolation (`t = raw²(3 - 2·raw)`). Use this exact mechanic deliberately:
1. **Locked Camera Hold (`F1` -> `F2`)**:
   Repeat the exact same `position`, `target`, and `lens_mm` at `frame: F1` and `frame: F2`. The camera stays rock-steady while acting beats land.
2. **Motivated Hard Cut at Frame `F`**:
   Place two **adjacent-frame cues**:
   - Outgoing Shot A hold/end at `frame: F - 1`
   - Incoming Shot B start at `frame: F` (exactly 1 frame later!)
   Because `b.frame - a.frame == 1`, frame `F - 1` renders 100% Shot A and frame `F` renders 100% Shot B with zero floating swoop frames! NEVER duplicate `frame: F` twice.
3. **Motivated Camera Move (`F1` -> `F2`)**:
   Interpolate across a deliberate span only when movement serves the action (lateral tracking, push-in on realization, reveal), then land on a hold or an adjacent-frame cut.
4. **180-Degree Axis Continuity**:
   Keep cuts on one consistent hemisphere of the primary action/eyeline axis unless an actor's turn or movement motivates crossing it.

### Varied Clear `shot_size` Tokens
Use concise, standard `snake_case` cinematography tokens and vary shot scale across story beats:
- Establishing / spatial: `"extreme_wide"`, `"wide"`, `"medium_wide"`, `"full"`
- Action / blocking: `"medium_full"`, `"medium"`, `"two_shot"`, `"over_shoulder"`
- Reaction / detail: `"medium_close"`, `"close_up"`, `"extreme_close_up"`, `"insert"`
- Angle emphasis (when motivated): `"high_angle"`, `"low_angle"`

### Aspect-Aware Framing Distances & Exact Vertical Targets
Always compute `target.y` from `groundY` plus the actor's real landmark height (for typical `standing_height ≈ 3.92u`, `shoulder_y ≈ 2.09u`, `eye_y ≈ 3.12u`):

| Shot Size | `target.y` (above `groundY`) | 16:9 Widescreen (`lens_mm` / distance) | 9:16 Vertical (`lens_mm` / distance) |
|---|---|---|---|
| `wide` / `medium_wide` | `~0.48 * standing_height` (`~1.9–2.1u`) | `28–35mm`, `7.5–11.0u` | `24–32mm`, `7.0–10.0u` |
| `full` / `two_shot` | `~0.50 * standing_height` (`~1.9–2.2u`) | `35–45mm`, `6.5–8.8u` | `26–35mm`, `6.8–9.5u` |
| `medium` / `over_shoulder` | `~shoulder_y + 0.15u` (`~2.2–2.5u`) | `45–55mm`, `4.2–5.8u` | `35–48mm`, `4.5–6.2u` |
| `medium_close` | `~eye_y - 0.25u` (`~2.7–3.0u`) | `55–70mm`, `3.0–4.2u` | `50–65mm`, `3.2–4.4u` |
| `close_up` | `~eye_y` (`~2.9–3.3u`) | `70–90mm`, `2.2–3.2u` | `65–85mm`, `2.4–3.4u` |
| `insert` (prop detail) | `prop_y` | `50–85mm`, `1.4–2.6u` | `45–75mm`, `1.5–2.6u` |

## Emergency stops

For an urgent brake from a run, author an actor-level stops array. Each event has integer plant_frame < skid_end_frame < catch_frame < settle_frame, lead_foot ('left' or 'right') and intensity (0..1). Use [] for ordinary movement. The root path determines actual speed. Maintain travel through recognition and into the heel strike, then travel a smaller distance during the slip, come nearly to rest by the catch and hold through recovery. Key those events in waypoints. At 24 fps allow about 5–9 frames of slip, 3–6 more to catch, then 10–18 to regain balance. Scale with fps. Avoid a late walk cycle or decelerating before the event. The rig handles heel reach, knee compression, torso recoil, forward overshoot and uneven balancing arms. Use restrained pose offsets during the event. Keep the foot and the reaching toe on firm ground. Leave sprint arms free to pump between poses.

When a separate camera operator is assigned, leave `camera_cues` empty and give the operator clear action and eyeline marks.
