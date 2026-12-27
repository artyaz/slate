// General 52-channel ARKit facial track evaluator & pose-layered performance applier
// for Slate Studio (`stage3d.mjs`, `FacialStage`, `FilmStage`, and headless renderers).
//
// Design principles:
// - Deterministic scrubbing: pure function of `(track, frame)` plus current post-`pose()` rig state.
// - Artist intent first: hits exact authored keyframes, respects explicit `linear` and `hold`
//   curves, preserves authored blinks, conjugate gaze, visemes, and expressive asymmetry.
// - Living timing: breaks lockstep morph-slider drift with channel-family stagger (eye-lead ->
//   upper face/brows -> lower face/jaw follow-through), ballistic blink envelopes, and attitude holds.
// - Biomechanical pose layering: retains compatible physical exertion (e.g. Run stride breath,
//   focused brow/lid tension) from `pose()` without letting stock action emotions hijack a track.

import { perform, channels as ARKIT_CHANNELS } from '../papercraft/studio/expressions.mjs';

const VALID_CHANNELS = new Set(ARKIT_CHANNELS);
const BLINK_CHANNELS = new Set(['eyeBlinkLeft', 'eyeBlinkRight']);
const GAZE_CHANNELS = new Set([
  'eyeLookUpLeft',
  'eyeLookUpRight',
  'eyeLookDownLeft',
  'eyeLookDownRight',
  'eyeLookInLeft',
  'eyeLookInRight',
  'eyeLookOutLeft',
  'eyeLookOutRight',
]);
const UPPER_CHANNELS = new Set([
  'browInnerUp',
  'browOuterUpLeft',
  'browOuterUpRight',
  'browDownLeft',
  'browDownRight',
  'eyeWideLeft',
  'eyeWideRight',
  'eyeSquintLeft',
  'eyeSquintRight',
]);

// Symmetric expressive channel pairs eligible for subtle deterministic symmetry-breaking
// ONLY when an author supplies dead-mirrored Left === Right weights.
// Blinks, conjugate gaze, and speech visemes are deliberately excluded.
const EXPRESSIVE_PAIRS = [
  ['browDownLeft', 'browDownRight'],
  ['browOuterUpLeft', 'browOuterUpRight'],
  ['cheekSquintLeft', 'cheekSquintRight'],
  ['mouthSmileLeft', 'mouthSmileRight'],
  ['mouthFrownLeft', 'mouthFrownRight'],
  ['mouthStretchLeft', 'mouthStretchRight'],
  ['mouthDimpleLeft', 'mouthDimpleRight'],
  ['noseSneerLeft', 'noseSneerRight'],
];

const STRETCH_MIN = -0.1;
const STRETCH_MAX = 0.14;
const EPS = 1e-4;

function clamp(value, min = 0, max = 1) {
  return Math.max(min, Math.min(max, value));
}

function smoothstep(x) {
  const t = clamp(x, 0, 1);
  return t * t * (3 - 2 * t);
}

function readWeight(beat, key) {
  const v = beat?.expression?.[key];
  return Number.isFinite(v) ? clamp(v, 0, 1) : 0;
}

function readStretch(beat) {
  const v = beat?.head_stretch;
  return Number.isFinite(v) ? clamp(v, STRETCH_MIN, STRETCH_MAX) : 0;
}

function sanitizeBeat(beat) {
  const expr = {};
  const src = beat?.expression;
  if (src && typeof src === 'object') {
    for (const [k, raw] of Object.entries(src)) {
      if (!Number.isFinite(raw)) continue;
      const v = clamp(raw, 0, 1);
      if (v > EPS) expr[k] = v;
    }
  }
  return { expr, stretch: readStretch(beat) };
}

function getOrderedBeats(track) {
  const beats = track?.beats;
  if (!Array.isArray(beats) || beats.length === 0) return [];
  let sorted = true;
  for (let i = 1; i < beats.length; i++) {
    if ((beats[i]?.frame ?? 0) < (beats[i - 1]?.frame ?? 0)) {
      sorted = false;
      break;
    }
  }
  if (sorted) return beats;
  return [...beats].sort((a, b) => (a?.frame ?? 0) - (b?.frame ?? 0));
}

function deterministicHandedness(id) {
  const str = String(id || 'actor');
  let h = 2166136261;
  for (let i = 0; i < str.length; i++) {
    h ^= str.charCodeAt(i);
    h = Math.imul(h, 16777619);
  }
  return (h & 1) === 0 ? 1 : -1;
}

/**
 * Evaluate a ballistic blink transition when closing into or reopening out of
 * a blink peak (`>= 0.65` <-> `< 0.25`) so eyelids never droop slowly over long spans.
 */
function evaluateBlinkProgress(va, vb, frame, aFrame, bFrame, fps, fallbackT) {
  const span = Math.max(1, bFrame - aFrame);
  // Closing into a blink peak
  if (va < 0.25 && vb >= 0.65) {
    const closeFrames = Math.min(span, clamp(Math.round(fps * 0.12), 2, 4));
    const start = bFrame - closeFrames;
    if (frame <= start) return 0;
    const u = clamp((frame - start) / Math.max(1e-6, closeFrames), 0, 1);
    return smoothstep(u);
  }
  // Reopening out of a blink peak
  if (va >= 0.65 && vb < 0.25) {
    const openFrames = Math.min(span, clamp(Math.round(fps * 0.18), 3, 6));
    const end = aFrame + openFrames;
    if (frame >= end) return 1;
    const u = clamp((frame - aFrame) / Math.max(1e-6, openFrames), 0, 1);
    return 1 - (1 - u) ** 2.2;
  }
  return fallbackT;
}

/**
 * Evaluate a `FacialPerformanceTrack` at fractional or integer `frame`.
 * Drop-in compatible with `stage3d.mjs` and `studio-ui.mjs`: returns `{ expr, stretch }`.
 *
 * Easing semantics match `crates/slate-media/src/papercraft/character.rs`:
 * `beats[i].easing` governs the transition from `beats[i]` into `beats[i + 1]`.
 */
export function evaluateFacialTrack(track, frame) {
  const beats = getOrderedBeats(track);
  if (!beats.length) return { expr: {}, stretch: 0 };

  const f = Number.isFinite(frame) ? frame : 0;
  const first = beats[0];
  const last = beats[beats.length - 1];
  if (f <= first.frame) return sanitizeBeat(first);
  if (f >= last.frame) return sanitizeBeat(last);

  let idx = 0;
  while (idx + 1 < beats.length && f > beats[idx + 1].frame) idx++;
  const a = beats[idx];
  const b = beats[idx + 1];

  if (Math.abs(f - a.frame) <= 1e-9) return sanitizeBeat(a);
  if (Math.abs(f - b.frame) <= 1e-9) return sanitizeBeat(b);

  const fps = clamp(Number(track?.fps) || 24, 1, 120);
  const span = Math.max(1e-6, b.frame - a.frame);
  const raw = clamp((f - a.frame) / span, 0, 1);
  const easing = a.easing || 'ease_in_out';

  // Explicit hold: stay cleanly on beat `a` until `b.frame`.
  if (easing === 'hold') {
    return raw >= 1 - 1e-6 ? sanitizeBeat(b) : sanitizeBeat(a);
  }

  const keys = new Set([
    ...Object.keys(a.expression || {}),
    ...Object.keys(b.expression || {}),
  ]);

  // Explicit linear: exact uniform linear ramp across all channels and stretch.
  if (easing === 'linear') {
    const expr = {};
    for (const k of keys) {
      const va = readWeight(a, k);
      const vb = readWeight(b, k);
      const v = clamp(va + (vb - va) * raw, 0, 1);
      if (v > EPS) expr[k] = v;
    }
    const sa = readStretch(a);
    const sb = readStretch(b);
    return { expr, stretch: clamp(sa + (sb - sa) * raw, STRETCH_MIN, STRETCH_MAX) };
  }

  // Compute channel-family progress curves for `snap` and `ease_in_out`.
  let tGaze;
  let tUpper;
  let tLower;
  let tStretch;

  if (easing === 'snap') {
    // Crisp departure out of `a`: eyes snap first, upper face follows, lower face settles.
    tGaze = 1 - (1 - raw) ** 4;
    tUpper = 1 - (1 - raw) ** 3;
    tLower = 1 - (1 - raw) ** 2.35;
    tStretch = 1 - (1 - raw) ** 3;
  } else {
    // `ease_in_out`: hold beat `a`'s attitude on longer spans, then stagger gaze -> upper -> lower.
    let gazeDelta = 0;
    let maxExprDelta = 0;
    for (const k of keys) {
      const d = Math.abs(readWeight(b, k) - readWeight(a, k));
      if (d > maxExprDelta) maxExprDelta = d;
      if (GAZE_CHANNELS.has(k) && d > gazeDelta) gazeDelta = d;
    }

    const isBlinkTarget =
      (readWeight(a, 'eyeBlinkLeft') < 0.25 && readWeight(b, 'eyeBlinkLeft') >= 0.65) ||
      (readWeight(a, 'eyeBlinkRight') < 0.25 && readWeight(b, 'eyeBlinkRight') >= 0.65);

    const shortSpan = Math.round(fps * 0.33); // ~8 frames at 24fps
    const isSnapTarget =
      b.easing === 'snap' &&
      span > shortSpan &&
      (gazeDelta >= 0.25 || isBlinkTarget || maxExprDelta >= 0.35);

    let holdFrac = 0;
    if (span > shortSpan) {
      if (isSnapTarget) {
        // Hold `a` cleanly, then enter `b` over a brisk reaction/eye-dart onset window.
        const onsetFrames = isBlinkTarget && gazeDelta < 0.25
          ? clamp(Math.round(fps * 0.28), 5, 8)
          : clamp(Math.round(fps * 0.38), 6, 10);
        holdFrac = clamp((span - onsetFrames) / span, 0, 0.78);
      } else {
        // Gentle attitude hold so beats settle instead of sliding continuously.
        const holdFrames = Math.min(span * 0.32, (span - shortSpan) * 0.38);
        holdFrac = clamp(holdFrames / span, 0, 0.35);
      }
    }

    const u = holdFrac > 0
      ? (raw <= holdFrac ? 0 : clamp((raw - holdFrac) / Math.max(1e-6, 1 - holdFrac), 0, 1))
      : raw;

    const activeFrames = Math.max(1, span * (1 - holdFrac));
    // Ballistic eye-lead: gaze completes in the first ~35–65% of the transition window.
    const gazeFrac = clamp((fps * 0.22) / activeFrames, 0.35, 0.65);
    const uGaze = clamp(u / gazeFrac, 0, 1);
    tGaze = isSnapTarget ? 1 - (1 - uGaze) ** 2.6 : smoothstep(uGaze);

    // Brows and squint/wide lids follow gaze closely, arriving ahead of mouth/jaw.
    tUpper = smoothstep(clamp((u - 0.06) / 0.78, 0, 1));
    // Jaw, lips, cheeks, and nose follow-through and land right on `b.frame`.
    tLower = smoothstep(clamp((u - 0.14) / 0.86, 0, 1));
    tStretch = smoothstep(clamp((u - 0.08) / 0.84, 0, 1));
  }

  const expr = {};
  for (const k of keys) {
    const va = readWeight(a, k);
    const vb = readWeight(b, k);
    let t;
    if (BLINK_CHANNELS.has(k)) {
      t = evaluateBlinkProgress(va, vb, f, a.frame, b.frame, fps, tUpper);
    } else if (GAZE_CHANNELS.has(k)) {
      t = tGaze;
    } else if (UPPER_CHANNELS.has(k)) {
      t = tUpper;
    } else {
      t = tLower;
    }
    const v = clamp(va + (vb - va) * t, 0, 1);
    if (v > EPS) expr[k] = v;
  }

  // Prevent intermediate blink/wide crossfade clashes when eyelids are shutting or closed.
  for (const side of ['Left', 'Right']) {
    const blink = expr['eyeBlink' + side] || 0;
    const wideKey = 'eyeWide' + side;
    if (blink > 0.5 && (expr[wideKey] || 0) > 0) {
      const damp = clamp((0.85 - blink) / 0.35, 0, 1);
      const nextWide = expr[wideKey] * damp;
      if (nextWide > EPS) expr[wideKey] = nextWide;
      else delete expr[wideKey];
    }
  }

  const sa = readStretch(a);
  const sb = readStretch(b);
  const stretch = clamp(sa + (sb - sa) * tStretch, STRETCH_MIN, STRETCH_MAX);
  return { expr, stretch };
}

/**
 * Apply a `FacialPerformanceTrack` to `rig` AFTER `pose()` (and optional `applyPoseOffsets()`).
 *
 * - Captures the fresh post-`pose()` facial state cleanly and idempotently (re-calling at the
 *   same or another frame without re-running `pose()` will never compound layers).
 * - Preserves compatible physical exertion from `pose()` (such as `Run` stride breath,
 *   brow tension, lower-lid focus, and mouth exertion) so effort does not abruptly blank on
 *   sparse gaze/blink beats, while blocking stock `pose()` emotions (`Gasp`/`Wave`/`Wink`/
 *   `Story`/`Curious`) from hijacking the artist's authored facial track.
 * - Preserves artist-authored asymmetry and applies only a restrained deterministic break
 *   when expressive pairs are dead-mirrored (`|L - R| < 0.015`).
 */
export function applyFacialPerformance(rig, track, frame) {
  if (!rig) return { expr: {}, stretch: 0 };

  // Snapshot the clean post-`pose()` baseline once per pose evaluation so scrubbing
  // or repeated calls stay strictly idempotent.
  if (rig._facialState && !rig._facialState.fromPerformance) {
    rig._facialPoseBase = {
      expr: { ...rig._facialState.input },
      stretch: Number.isFinite(rig._facialState.stretch) ? rig._facialState.stretch : 0,
    };
  }
  const poseBase = rig._facialPoseBase || { expr: {}, stretch: 0 };
  const poseExpr = poseBase.expr || {};

  const beats = getOrderedBeats(track);
  if (!beats.length) {
    return { expr: { ...poseExpr }, stretch: poseBase.stretch || 0 };
  }

  const { expr: trackExpr, stretch: trackStretch } = evaluateFacialTrack(track, frame);
  const out = {};
  for (const [k, v] of Object.entries(trackExpr)) {
    if (VALID_CHANNELS.has(k) && Number.isFinite(v) && v > EPS) out[k] = clamp(v, 0, 1);
  }
  let stretch = trackStretch;

  // 1. Expressive asymmetry: preserve any authored L/R offset verbatim; only apply a subtle
  //    deterministic handedness offset when an expressive pair is dead-mirrored.
  const dom = deterministicHandedness(track?.character_id);
  for (const [leftKey, rightKey] of EXPRESSIVE_PAIRS) {
    const vL = out[leftKey] || 0;
    const vR = out[rightKey] || 0;
    if (vL > 0.12 && vR > 0.12 && Math.abs(vL - vR) < 0.015) {
      const offset = Math.min(0.035, 0.06 * Math.min(vL, vR));
      out[leftKey] = clamp(vL + dom * offset, 0, 1);
      out[rightKey] = clamp(vR - dom * offset, 0, 1);
    }
  }

  // 2. Subtle Duchenne cheek support when a warm smile omits `cheekSquint` completely.
  for (const side of ['Left', 'Right']) {
    const smile = out['mouthSmile' + side] || 0;
    const cheek = out['cheekSquint' + side] || 0;
    const frown = out['mouthFrown' + side] || 0;
    const mouthStretch = out['mouthStretch' + side] || 0;
    if (smile > 0.45 && cheek < 0.05 && frown < 0.15 && mouthStretch < 0.45) {
      out['cheekSquint' + side] = clamp((smile - 0.35) * 0.32, 0, 0.22);
    }
  }

  // 3. Layer compatible biomechanical effort from `pose()` underneath the facial track.
  //    Stock action emotions (Gasp/Wave/Wink/Story/Curious) are excluded so they cannot
  //    override an artist's facial acting track.
  const poseBrowEffort = Math.min(poseExpr.browDownLeft || 0, poseExpr.browDownRight || 0);
  const poseSmile = Math.max(poseExpr.mouthSmileLeft || 0, poseExpr.mouthSmileRight || 0);
  const poseFunnel = poseExpr.mouthFunnel || 0;
  const poseSquintEffort =
    Math.min(poseExpr.eyeSquintLeft || 0, poseExpr.eyeSquintRight || 0) *
    (1 - clamp(poseSmile * 2, 0, 1));
  const poseStretchEffort = Math.min(poseExpr.mouthStretchLeft || 0, poseExpr.mouthStretchRight || 0);
  const isRunExertion =
    poseBrowEffort > 0.2 && poseSquintEffort > 0.1 && poseFunnel < 0.05 && poseSmile < 0.05;

  // 3a. Brow effort floor (suppressed whenever the track raises brows for surprise/wonder).
  if (poseBrowEffort > 0.05) {
    for (const side of ['Left', 'Right']) {
      const raise = Math.max(out.browInnerUp || 0, out['browOuterUp' + side] || 0);
      const suppress = 1 - clamp(raise * 0.9, 0, 0.85);
      const floor = poseBrowEffort * 0.48 * suppress;
      if (floor > (out['browDown' + side] || 0)) out['browDown' + side] = floor;
    }
  }

  // 3b. Lower-lid focus effort floor (suppressed during blinks and peak wide shock).
  if (poseSquintEffort > 0.05) {
    for (const side of ['Left', 'Right']) {
      if ((out['eyeBlink' + side] || 0) >= 0.4) continue;
      const wide = out['eyeWide' + side] || 0;
      const suppress = 1 - clamp(wide * 0.75, 0, 0.8);
      const floor = poseSquintEffort * 0.58 * suppress;
      if (floor > (out['eyeSquint' + side] || 0)) out['eyeSquint' + side] = floor;
    }
  }

  // 3c. Stride-synced breath modulation & mouth exertion (never fights closed lips or visemes).
  const mouthSealed =
    (out.mouthClose || 0) > 0.3 ||
    Math.max(out.mouthPressLeft || 0, out.mouthPressRight || 0) > 0.3 ||
    (out.mouthRollLower || 0) > 0.4 ||
    (out.mouthRollUpper || 0) > 0.4;
  const visemeLocked =
    (out.tongueOut || 0) > 0.2 ||
    (out.mouthPucker || 0) > 0.4 ||
    (out.mouthFunnel || 0) > 0.45;

  if (isRunExertion && !mouthSealed && !visemeLocked) {
    const poseJaw = poseExpr.jawOpen || 0;
    const breathDelta = clamp(poseJaw - 0.38, -0.07, 0.07);
    const curJaw = out.jawOpen || 0;
    if (curJaw >= 0.14) {
      out.jawOpen = clamp(
        curJaw + breathDelta * 0.85,
        Math.max(0.1, curJaw * 0.75),
        Math.min(0.95, curJaw + 0.065)
      );
    } else if (poseJaw > 0.1) {
      out.jawOpen = Math.max(curJaw, poseJaw * 0.32);
    }
  }

  if (poseStretchEffort > 0.05 && !mouthSealed && !visemeLocked) {
    const smileSuppress = 1 - clamp(Math.max(out.mouthSmileLeft || 0, out.mouthSmileRight || 0) * 1.4, 0, 1);
    const floor = poseStretchEffort * 0.5 * smileSuppress;
    for (const side of ['Left', 'Right']) {
      if (floor > (out['mouthStretch' + side] || 0)) out['mouthStretch' + side] = floor;
    }
  }

  // 3d. Subtle gaze fallback ONLY when the track leaves gaze neutral on this frame.
  let trackGazeMag = 0;
  for (const k of GAZE_CHANNELS) {
    const v = out[k] || 0;
    if (v > trackGazeMag) trackGazeMag = v;
  }
  if (trackGazeMag < 0.12) {
    const gazeFade = 1 - trackGazeMag / 0.12;
    for (const k of GAZE_CHANNELS) {
      const pv = poseExpr[k] || 0;
      if (pv > EPS) {
        out[k] = clamp((out[k] || 0) + pv * 0.55 * gazeFade, 0, 0.45);
      }
    }
  }

  // 3e. Blink fallback ONLY when the track authored zero blink beats across the entire shot.
  const trackHasAuthoredBlinks = beats.some(
    (b) => readWeight(b, 'eyeBlinkLeft') >= 0.35 || readWeight(b, 'eyeBlinkRight') >= 0.35
  );
  if (!trackHasAuthoredBlinks) {
    for (const side of ['Left', 'Right']) {
      const pBlink = poseExpr['eyeBlink' + side] || 0;
      const tWide = out['eyeWide' + side] || 0;
      if (pBlink > 0.01 && tWide < 0.55) {
        out['eyeBlink' + side] = Math.max(out['eyeBlink' + side] || 0, pBlink * (1 - tWide));
      }
    }
  }

  // 3f. Restrained pose head-stretch support when track stretch is neutral and pose isn't stock Gasp.
  if (Math.abs(stretch) < 0.005 && Math.abs(poseBase.stretch || 0) > 0.005 && poseFunnel < 0.1) {
    stretch = clamp((poseBase.stretch || 0) * 0.35, -0.04, 0.04);
  }

  // Prune negligible values before driving the rig.
  for (const k of Object.keys(out)) {
    if (out[k] <= EPS) delete out[k];
  }

  perform(rig, out, stretch);
  if (rig._facialState) rig._facialState.fromPerformance = true;
  return { expr: out, stretch };
}
