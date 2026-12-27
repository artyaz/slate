import assert from 'node:assert/strict';
import { existsSync, readFileSync } from 'node:fs';
import { character } from '../../papercraft/studio/character.mjs';
import { defaults } from '../../papercraft/studio/design.mjs';
import { channels, perform } from '../../papercraft/studio/expressions.mjs';
import { dispose } from '../../papercraft/studio/mesh.mjs';
import { pose } from '../../papercraft/studio/motion.mjs';
import {
  applyFacialPerformance,
  evaluateFacialTrack,
} from '../facial-performance.mjs';

const VALID_CHANNELS = new Set(channels);
const VALID_EASINGS = new Set(['linear', 'ease_in_out', 'snap', 'hold']);

function approx(actual, expected, tol = 1e-4, msg = '') {
  assert.ok(
    Math.abs(actual - expected) <= tol,
    `${msg ? msg + ': ' : ''}expected ${actual} to be within ${tol} of ${expected}`
  );
}

function snapshotRigFace(rig) {
  return {
    morphs: Array.from(rig.portrait.morphTargetInfluences),
    jawRot: rig.jaw.rotation.toArray().slice(0, 3),
    jawPosZ: rig.jaw.position.z,
    eyeR: rig.eyes[0].rotation.toArray().slice(0, 3),
    eyeL: rig.eyes[1].rotation.toArray().slice(0, 3),
    headScale: rig.head.scale.toArray(),
  };
}

// ============================================================================
// 1. evaluateFacialTrack: compatibility, easing, eye-lead, ballistic blinks
// ============================================================================

{
  assert.deepEqual(evaluateFacialTrack(null, 0), { expr: {}, stretch: 0 });
  assert.deepEqual(evaluateFacialTrack({ beats: [] }, 12), { expr: {}, stretch: 0 });

  // Unsorted input beats are handled safely without mutating the caller's array.
  const unsorted = {
    fps: 24,
    beats: [
      { frame: 20, easing: 'hold', expression: { mouthSmileLeft: 0.8 }, head_stretch: 0.04 },
      { frame: 0, easing: 'linear', expression: { mouthSmileLeft: 0.2 }, head_stretch: -0.02 },
    ],
  };
  const midUnsorted = evaluateFacialTrack(unsorted, 10);
  assert.equal(unsorted.beats[0].frame, 20, 'must not mutate caller beats order');
  approx(midUnsorted.expr.mouthSmileLeft, 0.5, 1e-6, 'linear midpoint on unsorted beats');
  approx(midUnsorted.stretch, 0.01, 1e-6, 'linear stretch midpoint');
  approx(evaluateFacialTrack(unsorted, -5).expr.mouthSmileLeft, 0.2, 1e-6, 'clamps before first beat');
  approx(evaluateFacialTrack(unsorted, 50).expr.mouthSmileLeft, 0.8, 1e-6, 'clamps after last beat');

  // Explicit `hold` stays strictly on beat A until beat B's frame.
  const holdTrack = {
    fps: 24,
    beats: [
      { frame: 0, easing: 'hold', expression: { jawOpen: 0.2 }, head_stretch: -0.02 },
      { frame: 24, easing: 'hold', expression: { jawOpen: 0.7 }, head_stretch: 0.06 },
    ],
  };
  approx(evaluateFacialTrack(holdTrack, 23.9).expr.jawOpen, 0.2, 1e-6, 'hold stays at beat A');
  approx(evaluateFacialTrack(holdTrack, 24).expr.jawOpen, 0.7, 1e-6, 'hold lands on beat B at b.frame');

  // Explicit `linear` ramps all channel families uniformly (e.g. smooth prop tracking / syllables).
  const linearTrack = {
    fps: 24,
    beats: [
      { frame: 0, easing: 'linear', expression: { eyeLookOutLeft: 0, browInnerUp: 0, jawOpen: 0 }, head_stretch: 0 },
      { frame: 20, easing: 'hold', expression: { eyeLookOutLeft: 0.8, browInnerUp: 0.8, jawOpen: 0.8 }, head_stretch: 0.08 },
    ],
  };
  const linMid = evaluateFacialTrack(linearTrack, 10);
  approx(linMid.expr.eyeLookOutLeft, 0.4, 1e-6, 'linear gaze midpoint');
  approx(linMid.expr.browInnerUp, 0.4, 1e-6, 'linear brow midpoint');
  approx(linMid.expr.jawOpen, 0.4, 1e-6, 'linear jaw midpoint');
  approx(linMid.stretch, 0.04, 1e-6, 'linear stretch midpoint');

  // Staggered channel families on `ease_in_out`: gaze leads upper face, which leads lower face.
  const leadTrack = {
    fps: 24,
    beats: [
      { frame: 0, easing: 'ease_in_out', expression: { eyeLookOutLeft: 0, browInnerUp: 0, jawOpen: 0 }, head_stretch: 0 },
      { frame: 10, easing: 'hold', expression: { eyeLookOutLeft: 0.8, browInnerUp: 0.8, jawOpen: 0.8 }, head_stretch: 0.06 },
    ],
  };
  const at3 = evaluateFacialTrack(leadTrack, 3);
  assert.ok(
    (at3.expr.eyeLookOutLeft || 0) > (at3.expr.browInnerUp || 0) &&
      (at3.expr.browInnerUp || 0) > (at3.expr.jawOpen || 0),
    `expected eye-lead > brow > jaw at frame 3, got ${JSON.stringify(at3.expr)}`
  );
  // Exact beat keyframes are always hit verbatim.
  approx(evaluateFacialTrack(leadTrack, 0).expr.jawOpen || 0, 0, 1e-6);
  approx(evaluateFacialTrack(leadTrack, 10).expr.jawOpen, 0.8, 1e-6);

  // `snap` departs briskly with eye-lead ahead of jaw.
  const snapTrack = {
    fps: 24,
    beats: [
      { frame: 0, easing: 'snap', expression: { eyeLookOutLeft: 0, jawOpen: 0 } },
      { frame: 8, easing: 'hold', expression: { eyeLookOutLeft: 0.8, jawOpen: 0.8 } },
    ],
  };
  const snapEarly = evaluateFacialTrack(snapTrack, 2);
  assert.ok(snapEarly.expr.eyeLookOutLeft > 0.5, 'snap gaze should dart past 50% early');
  assert.ok(snapEarly.expr.eyeLookOutLeft > snapEarly.expr.jawOpen, 'snap gaze leads jaw');

  // Long span into a blink peak does NOT slowly droop lids shut for 13 frames.
  const blinkTrack = {
    fps: 24,
    beats: [
      { frame: 0, easing: 'ease_in_out', expression: { eyeWideLeft: 0.7, eyeWideRight: 0.7 } },
      { frame: 16, easing: 'snap', expression: { eyeBlinkLeft: 0.96, eyeBlinkRight: 0.96 } },
      { frame: 30, easing: 'hold', expression: { eyeWideLeft: 0.4, eyeWideRight: 0.4 } },
    ],
  };
  assert.equal(evaluateFacialTrack(blinkTrack, 8).expr.eyeBlinkLeft || 0, 0, 'no sleepy droop 8 frames before blink');
  assert.equal(evaluateFacialTrack(blinkTrack, 12).expr.eyeBlinkLeft || 0, 0, 'still open 4 frames before blink');
  assert.ok((evaluateFacialTrack(blinkTrack, 14.5).expr.eyeBlinkLeft || 0) > 0.3, 'closes crisply right before peak');
  approx(evaluateFacialTrack(blinkTrack, 16).expr.eyeBlinkLeft, 0.96, 1e-6, 'hits exact blink peak');
  assert.ok((evaluateFacialTrack(blinkTrack, 19).expr.eyeBlinkLeft || 0) < 0.25, 'reopens quickly after blink');
  assert.equal(evaluateFacialTrack(blinkTrack, 22).expr.eyeBlinkLeft || 0, 0, 'fully reopened within 6 frames');
  // Blink/wide clash guard during closure
  const nearClose = evaluateFacialTrack(blinkTrack, 15.2);
  assert.ok(
    !((nearClose.expr.eyeBlinkLeft || 0) > 0.75 && (nearClose.expr.eyeWideLeft || 0) > 0.3),
    'eyeWide must be damped when eyelids are closing'
  );

  // Long span leading into a `snap` eye-dart holds beat A instead of drifting sideways from frame 1.
  const dartTrack = {
    fps: 24,
    beats: [
      { frame: 0, easing: 'ease_in_out', expression: { browDownLeft: 0.5, jawOpen: 0.4 } },
      { frame: 34, easing: 'snap', expression: { eyeLookOutLeft: 0.74, eyeLookInRight: 0.70, browInnerUp: 0.6 } },
      { frame: 44, easing: 'hold', expression: { eyeLookOutLeft: 0.86, eyeLookInRight: 0.82, browInnerUp: 0.8 } },
    ],
  };
  assert.equal(
    evaluateFacialTrack(dartTrack, 16).expr.eyeLookOutLeft || 0,
    0,
    'must hold forward gaze at frame 16 instead of drifting 34 frames early'
  );
  const preDart = evaluateFacialTrack(dartTrack, 29);
  assert.ok(
    (preDart.expr.eyeLookOutLeft || 0) > (preDart.expr.browInnerUp || 0),
    'gaze darts ahead of brows entering the snap eye-dart beat'
  );

  // Deterministic scrubbing across forward, reverse, and random order.
  const probeFrames = [0, 3.5, 16, 28, 29, 31, 34, 38, 44];
  const forward = probeFrames.map((f) => evaluateFacialTrack(dartTrack, f));
  const reverse = [...probeFrames].reverse().map((f) => evaluateFacialTrack(dartTrack, f)).reverse();
  const shuffledIdx = [6, 1, 8, 3, 0, 5, 2, 7, 4];
  const shuffled = Array(probeFrames.length);
  for (const i of shuffledIdx) shuffled[i] = evaluateFacialTrack(dartTrack, probeFrames[i]);
  assert.deepEqual(forward, reverse, 'reverse scrub must match forward scrub exactly');
  assert.deepEqual(forward, shuffled, 'random scrub must match forward scrub exactly');
}

// ============================================================================
// 2. expressions.mjs rig & solver behavior (anti-glassy lids, vergence, caps)
// ============================================================================

const rig = character(defaults, (p) => p.shirt);
try {
  const dict = rig.portrait.morphTargetDictionary;
  assert.equal(rig.portrait.morphTargetInfluences.length, 57);

  // Furrowing contracts the two arches toward the bridge. The direction
  // should mirror even though each side has its own performance weight.
  const morphs = rig.portrait.geometry.morphAttributes.position;
  for (const [side,sign] of [['Left',1],['Right',-1]]) {
    const furrow = morphs[dict['browDown'+side]];
    let peak=0;
    for (let i=1;i<furrow.count;i++) if (furrow.getY(i)<furrow.getY(peak)) peak=i;
    assert.ok(furrow.getY(peak)<-.06 && sign*furrow.getX(peak)<-.015);
  }
  perform(rig,{eyeBlinkLeft:.96,eyeBlinkRight:.5});
  approx(rig.portrait.morphTargetInfluences[dict.eyeBlinkLeft],1);
  approx(rig.portrait.morphTargetInfluences[dict.eyeBlinkRight],.5);
  approx(rig._facialState.input.eyeBlinkLeft,.96);

  // Light bilateral pressure hides the teeth on a set jaw. Preserve
  // one-sided speech and a held-open gasp.
  for (const [jawOpen, mouthPressRight, sealed] of [[.16,.4,true],[.16,0,false],[.6,.4,false]]) {
    perform(rig,{jawOpen,mouthPressLeft:.42,mouthPressRight});
    const weights=rig.portrait.morphTargetInfluences;
    assert.equal(weights[dict.mouthClose]>.1,sealed);
    approx(weights[dict.jawOpen],jawOpen);
  }

  // Verify eyeWide lifts upper lid more than it drops lower lid (no bug-eyed lower-sclera ring).
  const posAttr = rig.portrait.geometry.attributes.position;
  const wideAttr = rig.portrait.geometry.morphAttributes.position[dict.eyeWideLeft];
  const downAttr = rig.portrait.geometry.morphAttributes.position[dict.eyeLookDownLeft];
  let maxUpperWide = 0;
  let maxLowerWide = 0;
  let maxUpperLookDown = 0;
  let maxLowerLookDown = 0;
  for (let i = 0; i < posAttr.count; i++) {
    const wy = wideAttr.getY(i);
    if (wy > maxUpperWide) maxUpperWide = wy;
    if (-wy > maxLowerWide) maxLowerWide = -wy;
    const dy = downAttr.getY(i);
    if (dy < 0) {
      // Upper lid vertices have y above eye center (~ey)
      if (posAttr.getY(i) > rig.landmarks.ey) maxUpperLookDown = Math.max(maxUpperLookDown, -dy);
      else maxLowerLookDown = Math.max(maxLowerLookDown, -dy);
    }
  }
  assert.ok(
    maxUpperWide > maxLowerWide * 2.0,
    `eyeWide should lift upper lid (>2x) more than lowering bottom lid (upper=${maxUpperWide.toFixed(4)}, lower=${maxLowerWide.toFixed(4)})`
  );
  assert.ok(
    maxUpperLookDown > maxLowerLookDown * 2.0,
    `eyeLookDown should track upper lid strongly downward (upper=${maxUpperLookDown.toFixed(4)}, lower=${maxLowerLookDown.toFixed(4)})`
  );

  // Neutral gaze has subtle nasal focal convergence (non-parallel focus), not wall-eyed stare.
  perform(rig, {}, 0);
  assert.ok(rig.eyes[1].rotation.y < -0.015 && rig.eyes[1].rotation.y > -0.04, 'left eye focuses slightly nasally (-Y)');
  assert.ok(rig.eyes[0].rotation.y > 0.015 && rig.eyes[0].rotation.y < 0.04, 'right eye focuses slightly nasally (+Y)');

  // Gaze authority remains clear on lateral look.
  perform(rig, { eyeLookOutLeft: 1, eyeLookInRight: 1 }, 0);
  assert.ok(rig.eyes[1].rotation.y > 0.35 && rig.eyes[0].rotation.y > 0.35, 'conjugate left gaze rotates both eyes');

  // Brow furrow tempers excessive eyeWide and engages subtle lower-lid focus; pure shock keeps eyeWide strong.
  perform(rig, { browDownLeft: 0.65, browDownRight: 0.65, eyeWideLeft: 0.8, eyeWideRight: 0.8 }, 0);
  const furrowedWide = rig.portrait.morphTargetInfluences[dict.eyeWideLeft];
  const furrowedSquint = rig.portrait.morphTargetInfluences[dict.eyeSquintLeft];
  assert.ok(furrowedWide < 0.65, `furrowed brow should temper glassy eyeWide, got ${furrowedWide}`);
  assert.ok(furrowedSquint > 0.05, `furrowed brow should add subtle lid focus, got ${furrowedSquint}`);

  perform(rig, { browInnerUp: 0.9, browOuterUpLeft: 0.75, eyeWideLeft: 0.9 }, 0);
  approx(rig.portrait.morphTargetInfluences[dict.eyeWideLeft], 0.9, 1e-4, 'pure shock preserves full eyeWide');

  // Steep downward gaze moderates conflicting eyeWide.
  perform(rig, { eyeLookDownLeft: 0.9, eyeWideLeft: 0.8 }, 0);
  assert.ok(rig.portrait.morphTargetInfluences[dict.eyeWideLeft] < 0.65, 'downward gaze tempers glassy eyeWide');

  // Opposing lid and mouth caps hold cleanly.
  perform(rig, { eyeWideLeft: 0.9, eyeSquintLeft: 0.9, mouthSmileLeft: 0.9, mouthFrownLeft: 0.9 }, 0);
  assert.ok(
    rig.portrait.morphTargetInfluences[dict.eyeWideLeft] + rig.portrait.morphTargetInfluences[dict.eyeSquintLeft] <= 1.0001,
    'eyeWide + eyeSquint capped at 1.0'
  );
  assert.ok(
    rig.portrait.morphTargetInfluences[dict.mouthSmileLeft] + rig.portrait.morphTargetInfluences[dict.mouthFrownLeft] <= 1.0501,
    'mouthSmile + mouthFrown capped at 1.05'
  );

  // ============================================================================
  // 3. applyFacialPerformance: post-pose layering, idempotency, artist intent
  // ============================================================================

  // Empty track leaves pose() untouched.
  pose(rig, 0.25, 'Run', false, rig.p);
  const runBefore = snapshotRigFace(rig);
  applyFacialPerformance(rig, null, 6);
  assert.deepEqual(snapshotRigFace(rig), runBefore, 'null track must not wipe pose()');

  // Sparse eye-dart beat during Run preserves physical effort instead of abruptly blanking it.
  const sparseRunTrack = {
    character_id: 'char-runner',
    fps: 24,
    beats: [
      { frame: 0, easing: 'hold', expression: { eyeLookOutLeft: 0.7, eyeLookInRight: 0.68, jawOpen: 0.42 } },
      { frame: 24, easing: 'hold', expression: { eyeLookOutLeft: 0.7, eyeLookInRight: 0.68, jawOpen: 0.42 } },
    ],
  };
  pose(rig, 0.1, 'Run', false, rig.p);
  const runAppliedA = applyFacialPerformance(rig, sparseRunTrack, 4);
  assert.ok((runAppliedA.expr.browDownLeft || 0) > 0.15, 'Run brow effort survives sparse gaze beat');
  assert.ok((runAppliedA.expr.eyeSquintLeft || 0) > 0.08, 'Run lower-lid focus survives sparse gaze beat');
  approx(runAppliedA.expr.eyeLookOutLeft, 0.7, 1e-4, 'artist gaze is preserved');

  // Idempotency: calling applyFacialPerformance twice without re-running pose() must not compound.
  const snapOnce = snapshotRigFace(rig);
  applyFacialPerformance(rig, sparseRunTrack, 4);
  assert.deepEqual(snapshotRigFace(rig), snapOnce, 'repeated applyFacialPerformance without pose() must be idempotent');

  // Stride-synced breath modulates sustained open jaw during Run (no frozen static jaw).
  const jawSamples = [];
  for (const tSec of [0.0, 0.085, 0.17, 0.255, 0.34, 0.425, 0.51, 0.595]) {
    pose(rig, tSec, 'Run', false, rig.p);
    const res = applyFacialPerformance(rig, sparseRunTrack, Math.round(tSec * 24));
    jawSamples.push(res.expr.jawOpen);
  }
  const jawSpread = Math.max(...jawSamples) - Math.min(...jawSamples);
  assert.ok(jawSpread > 0.04 && jawSpread < 0.14, `expected gentle stride breath variation, got spread=${jawSpread.toFixed(4)}`);

  // Closed/sealed lips and speech visemes are NEVER forced open by Run stride breath!
  const sealedTrack = {
    character_id: 'char-runner',
    fps: 24,
    beats: [
      { frame: 0, easing: 'hold', expression: { mouthPressLeft: 0.55, mouthPressRight: 0.52, jawOpen: 0 } },
      { frame: 24, easing: 'hold', expression: { mouthPucker: 0.72, jawOpen: 0.26 } },
    ],
  };
  pose(rig, 0.17, 'Run', false, rig.p);
  const sealedRes = applyFacialPerformance(rig, sealedTrack, 0);
  assert.equal(sealedRes.expr.jawOpen || 0, 0, 'sealed mouthPress must not be forced open by Run');
  pose(rig, 0.17, 'Run', false, rig.p);
  const visemeRes = applyFacialPerformance(rig, sealedTrack, 24);
  approx(visemeRes.expr.jawOpen, 0.26, 1e-4, 'pucker viseme jawOpen stays exact');
  approx(visemeRes.expr.mouthPucker, 0.72, 1e-4, 'pucker viseme stays exact');

  // Stock `pose()` emotion (`Gasp`) must NOT hijack an authored fierce glare track!
  const fierceTrack = {
    character_id: 'char-hero',
    fps: 24,
    beats: [
      {
        frame: 0,
        easing: 'hold',
        expression: {
          browDownLeft: 0.62,
          browDownRight: 0.54,
          jawForward: 0.34,
          jawOpen: 0.22,
          mouthFrownLeft: 0.44,
          mouthFrownRight: 0.36,
        },
        head_stretch: 0.02,
      },
    ],
  };
  pose(rig, 1.7, 'Gasp', false, rig.p); // peak gasp in motion.mjs!
  const fierceRes = applyFacialPerformance(rig, fierceTrack, 0);
  assert.equal(fierceRes.expr.mouthFunnel || 0, 0, 'stock Gasp mouthFunnel must not leak into fierce track');
  assert.equal(fierceRes.expr.browInnerUp || 0, 0, 'stock Gasp browInnerUp must not leak into fierce track');
  approx(fierceRes.expr.jawOpen, 0.22, 1e-4, 'stock Gasp jawOpen must not overwrite track');
  approx(fierceRes.stretch, 0.02, 1e-4, 'stock Gasp head stretch must not overwrite track');

  // Authored blinks suppress `pose()`'s periodic blink completely.
  const authoredBlinkTrack = {
    character_id: 'char-hero',
    fps: 24,
    beats: [
      { frame: 0, easing: 'hold', expression: { mouthSmileLeft: 0.4, mouthSmileRight: 0.3 } },
      { frame: 48, easing: 'snap', expression: { eyeBlinkLeft: 0.96, eyeBlinkRight: 0.96 } },
      { frame: 52, easing: 'hold', expression: { mouthSmileLeft: 0.4, mouthSmileRight: 0.3 } },
    ],
  };
  // Find a time where Idle pose() itself blinks.
  let poseBlinkTime = null;
  for (let i = 0; i < 200; i++) {
    const t = i * 0.02;
    pose(rig, t, 'Idle', false, rig.p);
    if ((rig._facialState.input.eyeBlinkLeft || 0) > 0.5) {
      poseBlinkTime = t;
      break;
    }
  }
  assert.ok(poseBlinkTime !== null, 'Idle pose should produce a periodic blink');
  pose(rig, poseBlinkTime, 'Idle', false, rig.p);
  const suppressedBlink = applyFacialPerformance(rig, authoredBlinkTrack, 10);
  assert.equal(suppressedBlink.expr.eyeBlinkLeft || 0, 0, 'pose blink must be suppressed when track authors blinks');

  // Expressive asymmetry: authored L/R offset preserved verbatim; dead-mirrored expressive pair gets subtle deterministic offset; blinks stay symmetric.
  const asymTrack = {
    character_id: 'char-asymmetry',
    fps: 24,
    beats: [
      {
        frame: 0,
        easing: 'hold',
        expression: {
          mouthSmileLeft: 0.68,
          mouthSmileRight: 0.50, // authored asymmetry -> preserve verbatim!
          browDownLeft: 0.50,
          browDownRight: 0.50, // dead-mirrored -> subtle deterministic break
          eyeBlinkLeft: 0.96,
          eyeBlinkRight: 0.96, // blinks -> stay symmetric!
        },
      },
    ],
  };
  pose(rig, 0, 'Idle', false, rig.p);
  const asymRes = applyFacialPerformance(rig, asymTrack, 0);
  approx(asymRes.expr.mouthSmileLeft, 0.68, 1e-6, 'authored smileLeft preserved');
  approx(asymRes.expr.mouthSmileRight, 0.50, 1e-6, 'authored smileRight preserved');
  approx(asymRes.expr.eyeBlinkLeft, asymRes.expr.eyeBlinkRight, 1e-6, 'blinks stay symmetric');
  const browDiff = Math.abs(asymRes.expr.browDownLeft - asymRes.expr.browDownRight);
  assert.ok(browDiff > 0.02 && browDiff <= 0.08, `dead-mirrored browDown gets restrained asymmetry, got diff=${browDiff}`);

  // Deterministic scrubbing across pose() + applyFacialPerformance()
  const scrubFrames = [0, 7, 15, 22, 34, 48, 52];
  const fwdSnaps = scrubFrames.map((f) => {
    pose(rig, f / 24, 'Run', false, rig.p);
    applyFacialPerformance(rig, authoredBlinkTrack, f);
    return snapshotRigFace(rig);
  });
  const revSnaps = [...scrubFrames].reverse().map((f) => {
    pose(rig, f / 24, 'Run', false, rig.p);
    applyFacialPerformance(rig, authoredBlinkTrack, f);
    return snapshotRigFace(rig);
  }).reverse();
  assert.deepEqual(fwdSnaps, revSnaps, 'post-pose scrubbing must be bit-for-bit deterministic');

  // ============================================================================
  // 4. Read-only regression check against night_cliff_chase_neon facial track
  // ============================================================================
  const chaseTrackPath = new URL(
    '../../../storage/scenes/night_cliff_chase_neon/performance/facial_track.json',
    import.meta.url
  );
  if (existsSync(chaseTrackPath)) {
    const chaseTrack = JSON.parse(readFileSync(chaseTrackPath, 'utf8'));
    // No premature sideways gaze drift at f=16 before f=34 eye-dart.
    assert.equal(evaluateFacialTrack(chaseTrack, 16).expr.eyeLookOutLeft || 0, 0, 'chase f16 holds forward sprint gaze');
    // Gaze leads brows entering f=34 eye-dart.
    const f30 = evaluateFacialTrack(chaseTrack, 30);
    assert.ok((f30.expr.eyeLookOutLeft || 0) > 0.25, 'chase f30 begins crisp eye-dart lead-in');
    // No 13-frame sleepy droop at f=144 before f=151 blink.
    assert.equal(evaluateFacialTrack(chaseTrack, 144).expr.eyeBlinkLeft || 0, 0, 'chase f144 stays open before f151 blink');
    approx(evaluateFacialTrack(chaseTrack, 151).expr.eyeBlinkLeft, 0.96, 1e-6, 'chase f151 hits blink peak');
    // Every integer frame 0..192 evaluates cleanly and deterministically on the real rig.
    for (let f = 0; f <= chaseTrack.duration_frames; f++) {
      pose(rig, f / 24, f < 100 ? 'Run' : 'Idle', false, rig.p);
      const { expr, stretch } = applyFacialPerformance(rig, chaseTrack, f);
      assert.ok(Number.isFinite(stretch) && stretch >= -0.10 && stretch <= 0.14);
      for (const [k, v] of Object.entries(expr)) {
        assert.ok(VALID_CHANNELS.has(k), `invalid channel ${k}`);
        assert.ok(Number.isFinite(v) && v >= 0 && v <= 1, `out-of-range ${k}=${v} at f=${f}`);
      }
      assert.ok(rig.portrait.morphTargetInfluences.every(Number.isFinite));
    }
  }
} finally {
  dispose(rig.root);
}

// ============================================================================
// 5. skills/facial-acting/skill.json contract & example track validation
// ============================================================================

{
  const skillPath = new URL('../../../skills/facial-acting/skill.json', import.meta.url);
  const skill = JSON.parse(readFileSync(skillPath, 'utf8'));
  assert.equal(skill.id, 'slate.facial-acting');
  assert.equal(skill.contract, 1);
  assert.ok(Array.isArray(skill.examples) && skill.examples.length >= 2);

  for (const example of skill.examples) {
    const track = JSON.parse(example.output.trackJson);
    assert.equal(track.beats.length, example.output.beatCount, `${example.key} beatCount mismatch`);
    assert.ok(track.fps >= 1 && track.fps <= 120);
    assert.ok(track.duration_frames > 0);
    let prevFrame = -1;
    for (const [idx, beat] of track.beats.entries()) {
      assert.ok(Number.isInteger(beat.frame) && beat.frame > prevFrame && beat.frame <= track.duration_frames,
        `${example.key} beat[${idx}] frame invalid`);
      prevFrame = beat.frame;
      assert.ok(typeof beat.label === 'string' && beat.label.trim().length > 0);
      assert.ok(VALID_EASINGS.has(beat.easing), `${example.key} beat[${idx}] invalid easing ${beat.easing}`);
      assert.ok(
        Number.isFinite(beat.head_stretch) && beat.head_stretch >= -0.10 && beat.head_stretch <= 0.14,
        `${example.key} beat[${idx}] invalid head_stretch`
      );
      for (const [ch, val] of Object.entries(beat.expression || {})) {
        assert.ok(VALID_CHANNELS.has(ch), `${example.key} beat[${idx}] unknown channel ${ch}`);
        assert.ok(Number.isFinite(val) && val >= 0 && val <= 1, `${example.key} beat[${idx}] invalid weight ${ch}=${val}`);
      }
      // Mutual-exclusion rules mirroring FacialPerformanceTrack::validate()
      const mouthClose = beat.expression?.mouthClose || 0;
      const tongueOut = beat.expression?.tongueOut || 0;
      assert.ok(!(mouthClose > 0.70 && tongueOut > 0.45), `${example.key} beat[${idx}] mouthClose/tongueOut conflict`);
      for (const side of ['Left', 'Right']) {
        const blink = beat.expression?.['eyeBlink' + side] || 0;
        const wide = beat.expression?.['eyeWide' + side] || 0;
        assert.ok(!(blink > 0.85 && wide > 0.50), `${example.key} beat[${idx}] eyeBlink${side}/eyeWide${side} conflict`);
      }
    }
    // Verify outgoing anchor-then-snap easing works cleanly on each example!
    for (let f = 0; f <= track.duration_frames; f++) {
      const { expr, stretch } = evaluateFacialTrack(track, f);
      assert.ok(Number.isFinite(stretch) && stretch >= -0.10 && stretch <= 0.14);
      for (const v of Object.values(expr)) assert.ok(Number.isFinite(v) && v >= 0 && v <= 1);
    }
  }
}

console.log('facial-performance: all evaluator, rig solver, post-pose layering, chase regression, and skill schema tests passed');
