# 52-Channel Apple ARKit Facial Acting Reference

Mirrors `crates/slate-media/src/papercraft/character.rs` (`ARKIT_CHANNELS`, `FacialPerformanceTrack`), `viewer/papercraft/studio/expressions.mjs` (`families`, `perform()`), and `viewer/slate-studio/facial-performance.mjs` (`evaluateFacialTrack()`, `applyFacialPerformance()`).

- **All weights**: `0.0..=1.0`
- **Elastic `head_stretch`**: `-0.10..=0.14`
- **Chirality**: `Left` = performer's left (`+X`), `Right` = performer's right (`-X`).

---

## Complete 7-Family, 52-Channel Catalog

### 1. Jaw and Tongue (5)
| Channel | Effect on Portrait Rig | Typical Range |
|---|---|---|
| `jawOpen` | Rotates `Jaw` bone open (`+0.34 rad` max) and drops lower oral vertices | `0.08–0.85` |
| `jawForward` | Translates `Jaw` bone forward (`+0.049u`) for underbite/determination | `0.10–0.65` |
| `jawLeft` | Shifts jaw toward performer-left (`+X`) | `0.10–0.55` |
| `jawRight` | Shifts jaw toward performer-right (`-X`) | `0.10–0.55` |
| `tongueOut` | Extends sculpted tongue forward (`+0.189u` Z); solver enforces `jawOpen >= 0.72 * tongueOut` | `0.25–0.90` |

### 2. Brows (5)
| Channel | Effect on Portrait Rig | Typical Range |
|---|---|---|
| `browInnerUp` | Lifts inner brows upward (empathy, worry, wonder, pleading) | `0.20–0.90` |
| `browOuterUpLeft` | Lifts performer-left outer brow arch (curiosity, wink counterpoint) | `0.15–0.85` |
| `browOuterUpRight` | Lifts performer-right outer brow arch | `0.15–0.85` |
| `browDownLeft` | Lowers & furrows performer-left brow (focus, sternness, exertion); subtly engages lower lid | `0.15–0.80` |
| `browDownRight` | Lowers & furrows performer-right brow | `0.15–0.80` |

### 3. Lids (6)
| Channel | Effect on Portrait Rig | Typical Range |
|---|---|---|
| `eyeBlinkLeft` | Closes performer-left eyelids with automatic `LidArcLeft` bulge (`4*b*(1-b)`) | `0.95–1.0` (blink/wink) |
| `eyeBlinkRight` | Closes performer-right eyelids with automatic `LidArcRight` bulge | `0.95–1.0` |
| `eyeSquintLeft` | Raises lower lid & narrows performer-left eye (warmth, focus, scrutiny, effort) | `0.15–0.65` |
| `eyeSquintRight` | Raises lower lid & narrows performer-right eye | `0.15–0.65` |
| `eyeWideLeft` | Lifts upper lid around performer-left eye (reserve `>0.65` for brief peak shock/delight) | `0.15–0.92` |
| `eyeWideRight` | Lifts upper lid around performer-right eye | `0.15–0.92` |

### 4. Gaze (8)
Rotates `EyeAimLeft` / `EyeAimRight` (`-0.34 rad` vertical, `±0.39 rad` horizontal, with subtle nasal focal convergence `~0.024 rad` so neutral gaze focuses instead of staring parallel into infinity) and shifts upper/lower lid follow-through (upper lid tracks downward strongly on `eyeLookDown`). Always pair eyes conjugately unless cross-eyed comedy is intended:
- **Look performer-left (`+X`)**: `eyeLookOutLeft` + `eyeLookInRight`
- **Look performer-right (`-X`)**: `eyeLookInLeft` + `eyeLookOutRight`
- **Look up**: `eyeLookUpLeft` + `eyeLookUpRight`
- **Look down**: `eyeLookDownLeft` + `eyeLookDownRight`

| Channel | Direction |
|---|---|
| `eyeLookUpLeft` / `eyeLookUpRight` | Eyes rotate up, upper lids lift smoothly |
| `eyeLookDownLeft` / `eyeLookDownRight` | Eyes rotate down, upper lids track downward over cornea |
| `eyeLookInLeft` / `eyeLookInRight` | Eye rotates nasally (inward toward nose bridge) |
| `eyeLookOutLeft` / `eyeLookOutRight` | Eye rotates temporally (outward toward ear) |

### 5. Cheeks and Nose (5)
| Channel | Effect on Portrait Rig | Typical Range |
|---|---|---|
| `cheekPuff` | Inflates both cheeks outward (`+Z` and `±X`) for breath-hold or pout | `0.20–0.85` |
| `cheekSquintLeft` | Lifts performer-left cheek under lower lid (essential for real smiles!) | `0.20–0.65` |
| `cheekSquintRight` | Lifts performer-right cheek under lower lid | `0.20–0.65` |
| `noseSneerLeft` | Wrinkles performer-left nose wing & lifts upper lip edge | `0.15–0.70` |
| `noseSneerRight` | Wrinkles performer-right nose wing & lifts upper lip edge | `0.15–0.70` |

### 6. Smile and Frown (10)
| Channel | Effect on Portrait Rig | Typical Range |
|---|---|---|
| `mouthSmileLeft` / `mouthSmileRight` | Pulls mouth corner up/out; auto-adds `SmileOpen` when jaw opens | `0.15–0.92` |
| `mouthFrownLeft` / `mouthFrownRight` | Pulls mouth corner downward (sadness, doubt, dismay) | `0.15–0.75` |
| `mouthDimpleLeft` / `mouthDimpleRight` | Pulls corner inward in Z for dimpled smirk/wink warmth | `0.15–0.55` |
| `mouthStretchLeft` / `mouthStretchRight` | Stretches mouth corners laterally (grimace, effort, wide vowels) | `0.15–0.65` |
| `mouthPressLeft` / `mouthPressRight` | Presses lips tightly together (restraint, resolve, `/M`/`/B`/`/P`) | `0.15–0.70` |

### 7. Speech (13)
| Channel | Effect on Portrait Rig | Typical Range |
|---|---|---|
| `mouthClose` | Seals lips over an open jaw (`a.mouthClose *= jawOpen`) for pursed swallow or `M/B/P` | `0.15–0.65` |
| `mouthFunnel` | Rounds & protrudes lips into an open `"O"`/`"SH"` funnel; floors `jawOpen >= 0.21*funnel` | `0.20–0.80` |
| `mouthPucker` | Draws lips tightly forward into `"OO"` / whistle / kiss | `0.20–0.85` |
| `mouthLeft` / `mouthRight` | Shifts entire mouth sideways (thinking, wry smirk, skepticism) | `0.12–0.50` |
| `mouthRollLower` / `mouthRollUpper` | Rolls lip inward between teeth (`F`/`V` for lower, nervous bite) | `0.15–0.65` |
| `mouthShrugLower` / `mouthShrugUpper` | Pushes chin/lower lip or upper lip upward (pout, doubt, shrug) | `0.15–0.65` |
| `mouthUpperUpLeft` / `mouthUpperUpRight` | Raises upper lip corners exposing upper teeth (delight, snarl, speech) | `0.15–0.65` |
| `mouthLowerDownLeft` / `mouthLowerDownRight` | Drops lower lip exposing lower teeth (wide vowel, gasp) | `0.15–0.65` |

---

## Hard Validation Rules & Solver Coupling

### Rejected by `FacialPerformanceTrack::validate()`
1. **`mouthClose > 0.70` AND `tongueOut > 0.45`** on the same beat -> **ERROR**.
2. **`eyeBlinkLeft > 0.85` AND `eyeWideLeft > 0.50`** on the same beat -> **ERROR** (same for `Right`).
3. Any channel name not in the 52 ARKit channels -> **ERROR**.
4. Any weight outside `0.0..=1.0`, or `head_stretch` outside `-0.10..=0.14` -> **ERROR**.
5. Non-ascending or duplicate beat `frame`, or `frame > duration_frames` -> **ERROR**.

### Automatic Solver Coupling in `perform()` (`expressions.mjs`)
Keep these anatomical budgets in mind so weights stay focused and clean:
- `jawOpen` effective value = `max(jawOpen, 0.72 * tongueOut, 0.21 * mouthFunnel)`.
- `mouthClose` effective value = `mouthClose * effectiveJawOpen`.
- `mouthPucker + mouthFunnel` is proportionally capped at **`1.15`**.
- `mouthClose + mouthRollLower + mouthRollUpper` is capped at **`1.0`**.
- `mouthShrugLower + mouthPressLeft + mouthPressRight` is capped at **`1.0 + effectiveJawOpen`**.
- Per side (`Left` or `Right`): `mouthSmile + mouthFrown` is capped at **`1.05`**, and `mouthSmile + mouthStretch + mouthDimple` is capped at **`1.28`**.
- Per eye: strong brow furrow (`browDown` when not countered by raised brows) tempers `eyeWide` (`1 - 0.35 * browFurrow`) and adds gentle lower-lid focus (`+0.16 * browFurrow`), downward gaze tempers `eyeWide` (`1 - 0.28 * lookDown`), `eyeWide + eyeSquint` caps at **`1.0`**, and `eyeBlink` multiplies `eyeSquint`, `eyeWide`, and `eyeLook*` by `(1 - eyeBlink)`.

---

## Emotion & Micro-Expression Recipes

### Focused Sprint / Physical Exertion (Anti-Glassy, Varied Mouth)
```json
{
  "browDownLeft": 0.54, "browDownRight": 0.46, "browInnerUp": 0.24,
  "eyeSquintLeft": 0.28, "eyeSquintRight": 0.22,
  "eyeWideLeft": 0.14, "eyeWideRight": 0.16,
  "noseSneerLeft": 0.24, "noseSneerRight": 0.18,
  "jawOpen": 0.30, "mouthStretchLeft": 0.34, "mouthStretchRight": 0.26,
  "mouthLowerDownLeft": 0.24, "mouthLowerDownRight": 0.18
}
```
`head_stretch: 0.01` *(Vary adjacent exertion beats with clenched teeth `jawOpen: 0.14, mouthPressLeft: 0.26, jawForward: 0.22` or ragged breath `jawOpen: 0.44, mouthFunnel: 0.20` so the jaw never freezes in one shape.)*

### Cornered Determined Glare (Focused Intensity, Not Bug-Eyed)
```json
{
  "browDownLeft": 0.64, "browDownRight": 0.54, "browInnerUp": 0.32,
  "eyeSquintLeft": 0.34, "eyeSquintRight": 0.28,
  "eyeWideLeft": 0.20, "eyeWideRight": 0.24,
  "jawForward": 0.36, "jawOpen": 0.14,
  "mouthFrownLeft": 0.42, "mouthFrownRight": 0.34,
  "mouthPressLeft": 0.32, "mouthPressRight": 0.26,
  "noseSneerLeft": 0.28, "noseSneerRight": 0.20
}
```
`head_stretch: -0.02`

### Warm Genuine Relief (Asymmetric Duchenne Smile)
```json
{
  "eyeSquintLeft": 0.28, "eyeSquintRight": 0.22,
  "cheekSquintLeft": 0.50, "cheekSquintRight": 0.40,
  "browOuterUpLeft": 0.20, "browOuterUpRight": 0.14,
  "mouthSmileLeft": 0.66, "mouthSmileRight": 0.52,
  "mouthDimpleLeft": 0.26, "mouthDimpleRight": 0.16
}
```
`head_stretch: 0.01`

### Quiet Wonder / Soft Discovery
```json
{
  "browInnerUp": 0.58, "browOuterUpLeft": 0.36, "browOuterUpRight": 0.28,
  "eyeWideLeft": 0.44, "eyeWideRight": 0.40,
  "jawOpen": 0.22, "mouthFunnel": 0.32
}
```
`head_stretch: 0.05`

### Comedic Double-Take Gasp (Brief Peak Only)
```json
{
  "browInnerUp": 0.86, "browOuterUpLeft": 0.68, "browOuterUpRight": 0.74,
  "eyeWideLeft": 0.88, "eyeWideRight": 0.90,
  "eyeLookUpLeft": 0.20, "eyeLookUpRight": 0.20,
  "jawOpen": 0.78, "mouthFunnel": 0.58
}
```
`head_stretch: 0.11`

### Crooked Playful Wink (Performer-Left Eye)
```json
{
  "eyeBlinkLeft": 0.98, "eyeWideRight": 0.22,
  "cheekSquintLeft": 0.54, "cheekSquintRight": 0.18,
  "browDownLeft": 0.28, "browOuterUpRight": 0.78,
  "mouthSmileLeft": 0.84, "mouthSmileRight": 0.26,
  "mouthDimpleLeft": 0.44, "mouthLeft": 0.20
}
```
`head_stretch: 0.03`

### Skeptical / Thinking Side-Glance
```json
{
  "browDownLeft": 0.48, "browOuterUpRight": 0.54,
  "eyeSquintLeft": 0.32, "eyeLookOutLeft": 0.52, "eyeLookInRight": 0.50,
  "mouthRight": 0.28, "mouthPressLeft": 0.34, "mouthPressRight": 0.24,
  "mouthShrugLower": 0.26
}
```
`head_stretch: -0.02`

### Tender Concern / Empathy
```json
{
  "browInnerUp": 0.72, "browDownLeft": 0.18, "browDownRight": 0.22,
  "eyeSquintLeft": 0.18, "eyeSquintRight": 0.20,
  "mouthFrownLeft": 0.34, "mouthFrownRight": 0.28,
  "mouthPressLeft": 0.22, "mouthPressRight": 0.20
}
```
`head_stretch: -0.02`

### Cheeky Mischief (Tongue-Out Peek)
```json
{
  "jawOpen": 0.42, "tongueOut": 0.55,
  "eyeSquintLeft": 0.30, "eyeSquintRight": 0.20,
  "browOuterUpRight": 0.46, "mouthSmileLeft": 0.52, "mouthSmileRight": 0.38
}
```
*(Notice `mouthClose` is `0.0`—never pair `tongueOut > 0.45` with `mouthClose > 0.70`!)*

---

## Speech Viseme Combos

Blend gently over emotional base layers (typically 2–4 frames per syllable peak at 24 fps):

| Sound Group | Example | ARKit Weights |
|---|---|---|
| **M / B / P** | *"map", "pop"* | `jawOpen: 0.18, mouthClose: 0.65, mouthPressLeft: 0.42, mouthPressRight: 0.42` |
| **F / V** | *"fine", "vase"* | `jawOpen: 0.14, mouthRollLower: 0.52, mouthUpperUpLeft: 0.28, mouthUpperUpRight: 0.28` |
| **OO / W** | *"ooh", "whoa"* | `jawOpen: 0.26, mouthPucker: 0.68, mouthFunnel: 0.30` |
| **OH / SH / CH** | *"oh", "shh"* | `jawOpen: 0.34, mouthFunnel: 0.58, mouthPucker: 0.22` |
| **AH / AA** | *"ah!", "haha"* | `jawOpen: 0.66, mouthLowerDownLeft: 0.36, mouthLowerDownRight: 0.36, mouthUpperUpLeft: 0.22, mouthUpperUpRight: 0.22` |
| **EE / IH** | *"see", "hey"* | `jawOpen: 0.24, mouthStretchLeft: 0.46, mouthStretchRight: 0.44, mouthSmileLeft: 0.34, mouthSmileRight: 0.34` |
| **TH / L** | *"the", "light"* | `jawOpen: 0.30, tongueOut: 0.32, mouthLowerDownLeft: 0.20, mouthLowerDownRight: 0.20` |

---

## Timing, Easing & Runtime Evaluation (`BeatEasing`)

In BOTH Rust `FacialPerformanceTrack::evaluate_at_frame()` and JS `evaluateFacialTrack()` (`viewer/slate-studio/facial-performance.mjs`), **beat `i`'s `easing` governs the outgoing transition FROM beat `i` INTO beat `i + 1`**:

| `easing` | Transition Behavior (`beats[i] -> beats[i + 1]`) | Best Used For |
|---|---|---|
| `"ease_in_out"` | Smooth attitude hold on long spans + staggered channel transition (**gaze leads -> upper face -> jaw/mouth settle**) | Emotional shifts, smiles blooming, gentle brow lifts, recovery |
| `"snap"` | Fast-out cubic departure (`1 - (1 - t)^3`, with gaze leading) | **Outgoing** beat immediately preceding a 3–5 frame eye-dart, 2–3 frame blink close, blink reopen, or comedic take |
| `"linear"` | Exact uniform rate `t` across all channels | Steady syllable ramps, slow continuous gaze tracking a moving prop |
| `"hold"` | Holds beat `i` unchanged until the exact frame of beat `i + 1` | Beat pauses, stillness before a pre-dart/pre-blink anchor, clean tail holds at `duration_frames` |

### Anchor-Then-Snap Timing Example (24 fps)
To hold a focused look from frame `0` to `14`, dart eyes performer-left over 4 frames (`14 -> 18`), then open into wonder (`18 -> 24`):
- `frame: 0`, `easing: "hold"` (absorbed downward gaze)
- `frame: 14`, `easing: "snap"` (pre-dart anchor—same absorbed face, launches crisp 4-frame saccade)
- `frame: 18`, `easing: "ease_in_out"` (eye-dart peak—`eyeLookOutLeft: 0.58, eyeLookInRight: 0.56`)
- `frame: 24`, `easing: "ease_in_out"` (wonder beat—head/brows/mouth catch up to gaze)

And for a 5-frame blink (`51 -> 54 -> 58`) without blanking active expression:
- `frame: 51`, `easing: "snap"` (pre-blink anchor—holds current brow/mouth expression)
- `frame: 54`, `easing: "snap"` (blink peak—`eyeBlinkLeft: 0.96, eyeBlinkRight: 0.96`, carries compatible brow/mouth effort, clears `eyeWide`)
- `frame: 58`, `easing: "ease_in_out"` (eyes reopened into next expression)

### Pose Layering (`applyFacialPerformance`)
When `FilmStage` evaluates a shot, `pose()` runs first and `applyFacialPerformance(rig, track, frame)` layers your track on top:
- Active physical exertion from `pose()` (such as `Run` stride-synced breath and focused brow/squint effort) softly supports sparse beats unless you seal the mouth (`mouthClose`/`mouthPress*`), lock a viseme (`mouthPucker`/`mouthFunnel`/`tongueOut`), or raise opposing surprise brows.
- Stock action emotions from `pose()` (`Gasp`, `Wave`, `Wink`, `Story`, `Curious`) never overwrite your authored facial track.
- Authored blinks disable `pose()`'s periodic blink completely so your blink cadence stays exact.
