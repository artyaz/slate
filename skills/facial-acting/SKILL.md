---
name: facial-acting
description: Direct believable 52-channel Apple ARKit facial acting performances (`FacialPerformanceTrack`) for Slate's 8,005-vertex Papercraft portrait rig with eye-dart lead-ins, blink cadence, asymmetry, speech visemes, and elastic head stretch.
---

# Slate Facial Acting Director (`slate.facial-acting`)

Use this skill to author a timed `FacialPerformanceTrack` JSON sequence that drives the 8,005-vertex Papercraft Character Studio portrait mesh (`viewer/papercraft/studio/expressions.mjs`) via `viewer/slate-studio/facial-performance.mjs`.

Read [the 52-channel ARKit reference, recipes, and visemes](references/arkit-expressions.md) before authoring weights.

## Core Rig & Chirality Rules

- **Portrait Rig**: 8,005-vertex skinned mesh bound to `Cranium` and `Jaw` bones, plus independent `EyeAimLeft` and `EyeAimRight` eyeballs and 52 Apple ARKit morph targets (`0.0..=1.0`).
- **Performer-Relative Left / Right**:
  - **`Left`** = performer's left (`+X`, appears on the **viewer's right** when facing camera).
  - **`Right`** = performer's right (`-X`, appears on the **viewer's left** when facing camera).
  - To look **performer-left** (toward `+X`), raise `eyeLookOutLeft` + `eyeLookInRight`.
  - To look **performer-right** (toward `-X`), raise `eyeLookInLeft` + `eyeLookOutRight`.
- **Elastic `head_stretch`**: `-0.10..=0.14` (volume-preserving X/Z compensation in `perform()`). Use `+0.04..+0.12` for shock/wonder/inhalation and `-0.02..-0.08` for blink anticipation, compression, or comedic squash.

## Critical Schema & Easing Semantics

- **`beats[i].easing` governs the outgoing transition FROM `beats[i]` INTO `beats[i + 1]`** (both in Rust `FacialPerformanceTrack::evaluate_at_frame()` and JS `evaluateFacialTrack()`).
- Putting `"easing": "snap"` on an eye-dart or blink beat does **not** snap *into* that beat—it snaps *out* of it into the following beat!
- **Anchor-Then-Snap Pattern (Required for Crisp Eye-Darts & Blinks)**:
  - For a **3–5 frame eye-dart** after a long hold/beat: place a pre-dart anchor beat 3–5 frames before the dart peak (holding the current face) with `"easing": "snap"`, and set the preceding beat's easing to `"hold"` or `"ease_in_out"`.
  - For a **4–6 frame blink**: place a pre-blink anchor beat 2–3 frames before the closed peak with `"easing": "snap"`, set the closed peak (`eyeBlinkLeft/Right: 0.96+`) to `"easing": "snap"`, and place the reopen beat 3–4 frames later.
- **Runtime Evaluation & Pose Layering** (`viewer/slate-studio/facial-performance.mjs`):
  - `evaluateFacialTrack(track, frame)` hits every beat keyframe verbatim, honors `"linear"` and `"hold"` strictly, and on `"ease_in_out"` / `"snap"` spans staggers channel families so **gaze leads -> brows/lids follow -> jaw/mouth settle**, with physically timed blink envelopes.
  - `applyFacialPerformance(rig, track, frame)` runs after `pose()` and preserves compatible physical exertion (e.g. `Run` stride breath and brow/lid focus) beneath sparse beats without letting stock action emotions (`Gasp`/`Wave`/`Wink`) overwrite your track.

## Directing Principles for Living Performances

1. **Focused Eyes—Never Glassy Wide-Eyed Stares**:
   Reserve high `eyeWide*` (`0.65–0.92`) strictly for brief shock peaks, double-takes, or sudden terror hits (~6–18 frames). For sprinting, effort, focus, or fierce determination, keep `eyeWide*` low (`0.0–0.28`) and anchor the eyes with `browDown*` (`0.35–0.65`) and `eyeSquint*` (`0.18–0.42`). Avoid stacking high `eyeWide*` (`> 0.55`) over steep downward gaze (`eyeLookDown* > 0.45`).
2. **True Eye-Dart Lead-In (3–5 frames)**:
   Shift conjugate gaze 3–5 frames *before* a head turn, surprise, or emotional pivot using the **Anchor-Then-Snap** pattern (`anchor beat ["snap"] -> 3–5 frames -> dart beat`).
3. **Purposeful Blink Cadence**:
   Space blinks roughly every 2.5–4.5 seconds (`60–108` frames at 24 fps), lasting 4–6 frames (`pre-blink anchor ["snap"] -> closed 0.96+ ["snap"] -> reopen`). Place blinks at thought shifts, head whips, or right before a comedic take.
4. **Carry Ongoing Effort Across Blinks & Gaze Darts (No Abrupt Blanking)**:
   When inserting a blink or eye-dart beat mid-action (such as during a sprint or tense standoff), **carry over** the active effort channels (`browDown*`, `noseSneer*`, `mouthFrown*`, `mouthStretch*`, `jawForward`) instead of dropping them to `0`. Clear only channels that physically conflict (e.g., clear `eyeWide*` on a closed blink beat).
5. **Vary Jaw & Mouth Silhouettes (No Frozen Open Jaw)**:
   Avoid repeating the same static `jawOpen` (`0.40–0.46`) + `mouthStretch` across consecutive beats. Contrast ragged inhales (`jawOpen` + light `mouthFunnel`), clenched exertion (`jawOpen: 0.08–0.18`, `mouthPress*`, `jawForward`), grimaces (`mouthStretch*` + `mouthLowerDown*`/`mouthUpperUp*`), and closed-lip restraint (`mouthPress*` / `mouthRollLower`).
6. **Asymmetry & Duchenne Eyes**:
   Offset paired Left/Right expressive weights (`mouthSmile`, `browOuterUp`, `browDown`, `cheekSquint`, `mouthDimple`, `mouthFrown`) by `0.08–0.25` (keep blinks symmetrical and gaze conjugate). Whenever `mouthSmile* > 0.35`, pair it with `cheekSquint*` (`0.25–0.55`) and gentle `eyeSquint*` (`0.15–0.32`).
7. **Respect Hard Mutual-Exclusion & Solver Limits**:
   - **FORBIDDEN**: `mouthClose > 0.70` with `tongueOut > 0.45` (rejected by `FacialPerformanceTrack::validate()`).
   - **FORBIDDEN**: `eyeBlinkLeft > 0.85` with `eyeWideLeft > 0.50` (same for `Right`) on the same beat (rejected by `validate()`).
   - Solver couplings in `perform()`: `eyeBlink` attenuates `eyeSquint`/`eyeWide`/`eyeLook*` by `(1 - eyeBlink)`; `browDown` and downward gaze temper excessive `eyeWide`; `eyeWide + eyeSquint` caps at `1.0` per eye; `jawOpen` floors to `max(jawOpen, 0.72*tongueOut, 0.21*mouthFunnel)`; `mouthClose` scales by `jawOpen`.
8. **Clean Timeline Hygiene**:
   - Beats MUST have strictly ascending integer `frame` values in `0..=duration_frames`.
   - Start at frame `0` (or the shot's opening beat) and finish cleanly with an explicit end beat at `duration_frames` (often holding the final beat with `"easing": "hold"`).
   - Omit channels with weight `0.0` from each beat's `expression` map to keep keyframes readable.

## `FacialPerformanceTrack` Schema (`trackJson`)

```json
{
  "character_id": "char:mara@1",
  "shot_id": "shot:02-lantern-glow",
  "fps": 24,
  "duration_frames": 96,
  "acting_arc": "Concise start -> pivot -> landing emotional arc.",
  "beats": [
    {
      "frame": 0,
      "label": "beat label",
      "emotion": "absorbed",
      "expression": { "eyeLookDownLeft": 0.4, "eyeLookDownRight": 0.4 },
      "head_stretch": 0.0,
      "gaze_note": "where eyes are focused",
      "easing": "hold",
      "speech_cue": null
    }
  ]
}
```
Valid `easing` tokens: `"linear"`, `"ease_in_out"`, `"snap"`, `"hold"`.
