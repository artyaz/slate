import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

import * as T from '../papercraft/studio/vendor/three.module.min.js';
import { character } from '../papercraft/studio/character.mjs';
import { defaults, normalize } from '../papercraft/studio/design.mjs';
import { pose } from '../papercraft/studio/motion.mjs';
import { directCamera, classifyShotCue, analyzeCameraSegments } from './cinematography.mjs';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(__dirname, '../..');
const DEG = Math.PI / 180;

const ASPECTS = [
  { name: '16:9', aspect: 16 / 9 },
  { name: '9:16 portrait', aspect: 9 / 16 },
  { name: '2.82:1 ultrawide', aspect: 2.82 },
];

function makeCamera(aspect = 16 / 9) {
  const camera = new T.PerspectiveCamera(34, aspect, 0.05, 220);
  camera.filmGauge = 36;
  camera.position.set(0, 2.85, 11.4);
  camera.lookAt(0, 1.85, 0);
  camera.updateMatrixWorld(true);
  return camera;
}

function makeControlsSpy() {
  let updateCalls = 0;
  return {
    target: new T.Vector3(0, 1.85, 0),
    update() {
      updateCalls += 1;
    },
    get updateCalls() {
      return updateCalls;
    },
  };
}

function makeActor(id, settingsOverrides = {}, { x = 0, y = 0, z = 0, facingDeg = 0 } = {}) {
  const settings = normalize({ ...defaults, ...settingsOverrides });
  const rig = character(settings, () => '#d8c8b8');
  const holder = new T.Group();
  holder.name = 'Actor_' + id;
  holder.add(rig.root);
  holder.position.set(x, y, z);
  holder.rotation.y = facingDeg * DEG;
  pose(rig, 0, 'Idle', false, rig.p);
  holder.updateMatrixWorld(true);
  return { id, rig, holder };
}

function applyPoseOffsets(rig, po) {
  if (!po) return;
  if (po.torso_lean_deg) rig.chest.rotation.x += po.torso_lean_deg * DEG;
  if (po.torso_twist_deg) rig.chest.rotation.y += po.torso_twist_deg * DEG;
  if (po.head_pitch_deg) rig.neck.rotation.x += po.head_pitch_deg * DEG;
  if (po.head_yaw_deg) rig.neck.rotation.y += po.head_yaw_deg * DEG;
  if (po.head_tilt_deg) rig.neck.rotation.z += po.head_tilt_deg * DEG;
  if (po.crouch) rig.hips.position.y -= po.crouch * 0.22;
}

function projectPoint(camera, vec3) {
  const p = vec3.clone().project(camera);
  // Also compute camera-space depth (+Z in front along forward direction)
  const camDir = new T.Vector3();
  camera.getWorldDirection(camDir);
  const depth = vec3.clone().sub(camera.position).dot(camDir);
  return { x: p.x, y: p.y, z: p.z, depth };
}

function actorWorldBoxes(rig) {
  rig.root.updateMatrixWorld(true);
  const headBox = new T.Box3().setFromObject(rig.head);
  const fullBox = new T.Box3().setFromObject(rig.root);
  const headCenter = new T.Vector3();
  rig.head.getWorldPosition(headCenter);
  const crownPoint = new T.Vector3(headCenter.x, headBox.max.y, headCenter.z);
  return { headBox, fullBox, headCenter, crownPoint };
}

// ---------------------------------------------------------------------------
// 1. Manual camera autonomy & strict non-side-effect guarantees
// ---------------------------------------------------------------------------

test('preserves manual camera autonomy and never invokes controls.update', () => {
  const camera = makeCamera(16 / 9);
  const controls = makeControlsSpy();
  camera.position.set(3.2, 4.1, 9.7);
  controls.target.set(1.1, 2.2, -0.5);
  const initPos = camera.position.clone();
  const initTgt = controls.target.clone();
  const initFov = camera.fov;

  // Empty cues
  let res = directCamera({ camera, controls, cues: [], frame: 10, fps: 24, actors: new Map() });
  assert.equal(res.applied, false);
  assert.deepEqual(camera.position.toArray(), initPos.toArray());
  assert.deepEqual(controls.target.toArray(), initTgt.toArray());
  assert.equal(camera.fov, initFov);
  assert.equal(controls.updateCalls, 0);

  // Explicit manual cue
  const manualCues = [
    { frame: 0, position: [0, 2, 6], target: [0, 2, 0], lens_mm: 50, shot_size: 'manual' },
  ];
  res = directCamera({ camera, controls, cues: manualCues, frame: 5, fps: 24, actors: new Map() });
  assert.equal(res.applied, false);
  assert.equal(res.reason, 'manual_cue');
  assert.deepEqual(camera.position.toArray(), initPos.toArray());
  assert.deepEqual(controls.target.toArray(), initTgt.toArray());
  assert.equal(camera.fov, initFov);
  assert.equal(controls.updateCalls, 0);

  // Active cue sets camera & controls.target without calling controls.update()
  const activeCues = [
    { frame: 0, position: [0, 3, 8], target: [0, 2.5, 0], lens_mm: 35, shot_size: 'establishing' },
  ];
  res = directCamera({ camera, controls, cues: activeCues, frame: 0, fps: 24, actors: new Map() });
  assert.equal(res.applied, true);
  assert.equal(controls.updateCalls, 0);
  assert.deepEqual(camera.position.toArray(), [0, 3, 8]);
  assert.deepEqual(controls.target.toArray(), [0, 2.5, 0]);

  // Works cleanly when controls is null
  res = directCamera({ camera, controls: null, cues: activeCues, frame: 0, fps: 24, actors: new Map() });
  assert.equal(res.applied, true);
});

// ---------------------------------------------------------------------------
// 2. Adjacent-frame cuts, same-frame cuts, explicit cut/hold tokens
// ---------------------------------------------------------------------------

test('adjacent-frame cuts and same-frame cuts snap cleanly with zero mid-cut interpolation', () => {
  const camera = makeCamera(16 / 9);
  const controls = makeControlsSpy();
  const cues = [
    { frame: 0, position: [0, 3, 10], target: [0, 2, 0], lens_mm: 24, shot_size: 'establishing' },
    { frame: 47, position: [2, 3, 10], target: [0, 2, 0], lens_mm: 24, shot_size: 'establishing' },
    { frame: 48, position: [-5, 4, -6], target: [1, 2, 2], lens_mm: 50, shot_size: 'establishing' },
    { frame: 96, position: [-4, 4, -5], target: [1, 2, 2], lens_mm: 50, shot_size: 'establishing' },
  ];

  // Fractional frame inside adjacent cut [47, 48) strictly holds frame 47
  const r47 = directCamera({ camera, controls, cues, frame: 47, fps: 24 });
  const r475 = directCamera({ camera, controls, cues, frame: 47.5, fps: 24 });
  assert.equal(r475.segmentType, 'cut');
  assert.deepEqual(r475.position, r47.position);
  assert.equal(r475.lensMm, 24);

  // Frame 48 snaps cleanly to Setup B and switches prime lens to 50mm
  const r48 = directCamera({ camera, controls, cues, frame: 48, fps: 24 });
  assert.deepEqual(r48.position, [-5, 4, -6]);
  assert.deepEqual(r48.target, [1, 2, 2]);
  assert.equal(r48.lensMm, 50);

  // Same-frame cut
  const sameFrameCues = [
    { frame: 0, position: [0, 3, 10], target: [0, 2, 0], lens_mm: 28, shot_size: 'establishing' },
    { frame: 24, position: [1, 3, 10], target: [0, 2, 0], lens_mm: 28, shot_size: 'establishing' },
    { frame: 24, position: [8, 5, 2], target: [0, 1, 0], lens_mm: 65, shot_size: 'establishing' },
  ];
  const before = directCamera({ camera, controls, cues: sameFrameCues, frame: 23.5, fps: 24 });
  assert.equal(before.lensMm, 28);
  const atCut = directCamera({ camera, controls, cues: sameFrameCues, frame: 24, fps: 24 });
  assert.deepEqual(atCut.position, [8, 5, 2]);
  assert.equal(atCut.lensMm, 65);
});

test('explicit cut and static/hold tokens hold setup A until setup B frame', () => {
  const camera = makeCamera(16 / 9);
  const cues = [
    { frame: 0, position: [0, 3, 9], target: [0, 2, 0], lens_mm: 35, shot_size: 'establishing' },
    { frame: 40, position: [3, 3, 8], target: [0, 2, 0], lens_mm: 50, shot_size: 'cut_establishing' },
  ];
  const r20 = directCamera({ camera, cues, frame: 20, fps: 24 });
  assert.equal(r20.segmentType, 'cut');
  assert.deepEqual(r20.position, [0, 3, 9]);
  assert.equal(r20.lensMm, 35);

  const r40 = directCamera({ camera, cues, frame: 40, fps: 24 });
  assert.deepEqual(r40.position, [3, 3, 8]);
  assert.equal(r40.lensMm, 50);
});

// ---------------------------------------------------------------------------
// 3. Intentional interpolation vs. mechanical-orbit prevention
// ---------------------------------------------------------------------------

test('chained tracking moves keep C1 velocity continuity without dead-stop hitch or overshoot', () => {
  const camera = makeCamera(16 / 9);
  const cues = [
    { frame: 0, position: [5, 3.2, -10], target: [0, 2.5, -10], lens_mm: 28, shot_size: 'establishing' },
    { frame: 36, position: [5, 3.2, -5], target: [0, 2.5, -5], lens_mm: 28, shot_size: 'establishing' },
    { frame: 72, position: [5, 3.2, 0], target: [0, 2.5, 0], lens_mm: 28, shot_size: 'establishing' },
  ];

  const zs = [];
  for (let f = 0; f <= 72; f++) {
    const r = directCamera({ camera, cues, frame: f, fps: 24 });
    zs.push(r.position[2]);
  }
  // Monotonically increasing with zero overshoot
  for (let i = 1; i < zs.length; i++) {
    assert.ok(zs[i] >= zs[i - 1] - 1e-6, `z must not reverse at frame ${i}`);
    assert.ok(zs[i] <= 0 + 1e-6 && zs[i] >= -10 - 1e-6);
  }
  // Velocity at interior keyframe f=36 must be non-zero and continuous (no dead-stop hitch!)
  const vBefore = zs[36] - zs[35];
  const vAfter = zs[37] - zs[36];
  assert.ok(vBefore > 0.08, `expected smooth motion into interior cue, got vBefore=${vBefore}`);
  assert.ok(vAfter > 0.08, `expected smooth motion out of interior cue, got vAfter=${vAfter}`);
  assert.ok(Math.abs(vAfter - vBefore) < 0.015, `expected C1 continuity at f=36, got ${vBefore} vs ${vAfter}`);
});

test('unmotivated setup jumps cut cleanly instead of mechanically orbiting through actor', () => {
  const actor = makeActor('runner', {}, { x: 0, y: 0, z: 2.5 });
  const actors = new Map([[actor.id, { rig: actor.rig, holder: actor.holder }]]);
  const camera = makeCamera(16 / 9);

  // Side profile -> high-angle lookdown -> 180° reverse (classic setup jumps)
  const cues = [
    { frame: 0, position: [5, 3.0, 2.5], target: [0, 2.8, 2.5], lens_mm: 28, shot_size: 'wide_profile' },
    { frame: 30, position: [2, 7.5, -1.5], target: [0, -1.0, 5.5], lens_mm: 24, shot_size: 'high_angle_wide' },
    { frame: 60, position: [1.5, 3.1, 9.5], target: [0, 2.9, 2.5], lens_mm: 35, shot_size: 'medium_reverse' },
  ];

  const analysis = analyzeCameraSegments(cues, actors);
  assert.equal(analysis.segments[0].type, 'cut');
  assert.equal(analysis.segments[1].type, 'cut');

  // Camera must NEVER fly through the actor between frames 30..59
  for (let f = 0; f <= 60; f++) {
    const r = directCamera({ camera, cues, frame: f, fps: 24, actors });
    const distToActor = Math.hypot(r.position[0] - 0, r.position[2] - 2.5);
    assert.ok(distToActor > 2.0, `frame ${f} came too close to actor (${distToActor.toFixed(2)}u)`);
  }
});

test('explicit orbit cue interpolates along a smooth arc around target without clipping subject', () => {
  const camera = makeCamera(16 / 9);
  const cues = [
    { frame: 0, position: [0, 3, 6], target: [0, 2, 0], lens_mm: 35, shot_size: 'establishing' },
    { frame: 48, position: [0, 3, -6], target: [0, 2, 0], lens_mm: 35, shot_size: 'establishing_orbit' },
  ];
  // Midpoint of linear chord would pass through [0, 3, 0] (radius 0); arc keeps radius 6!
  const mid = directCamera({ camera, cues, frame: 24, fps: 24 });
  assert.equal(mid.mode, 'orbit');
  const rad = Math.hypot(mid.position[0], mid.position[2]);
  assert.ok(Math.abs(rad - 6) < 0.05, `expected arc radius ~6, got ${rad}`);
});

// ---------------------------------------------------------------------------
// 4. Prime-lens discipline (anti-lens-pumping & intentional zoom)
// ---------------------------------------------------------------------------

test('locks prime lens during continuous tracking moves (no 24->40->24 pumping) while allowing explicit zoom', () => {
  const camera = makeCamera(16 / 9);

  // Moving camera without zoom token -> prime-locked to 24mm across entire continuous chain
  const pumpingCues = [
    { frame: 0, position: [5, 3, -10], target: [0, 2.5, -10], lens_mm: 24, shot_size: 'establishing' },
    { frame: 48, position: [4, 3, -4], target: [0, 2.5, -4], lens_mm: 40, shot_size: 'establishing' },
    { frame: 96, position: [5, 3, 2], target: [0, 2.5, 2], lens_mm: 24, shot_size: 'establishing' },
  ];
  for (let f = 0; f <= 96; f += 6) {
    const r = directCamera({ camera, cues: pumpingCues, frame: f, fps: 24 });
    assert.equal(r.lensMm, 24, `expected prime lock at 24mm on frame ${f}, got ${r.lensMm}`);
  }

  // Stationary tripod zoom -> smooth logarithmic focal interpolation allowed
  const tripodZoomCues = [
    { frame: 0, position: [0, 3, 8], target: [0, 2.5, 0], lens_mm: 24, shot_size: 'establishing' },
    { frame: 48, position: [0, 3, 8], target: [0, 2.5, 0], lens_mm: 72, shot_size: 'establishing' },
  ];
  const rMid = directCamera({ camera, cues: tripodZoomCues, frame: 24, fps: 24 });
  assert.ok(rMid.lensMm > 38 && rMid.lensMm < 46, `expected logarithmic mid-zoom ~41.5mm, got ${rMid.lensMm}`);

  // Explicit dolly-zoom token -> allowed even while moving
  const explicitZoomCues = [
    { frame: 0, position: [0, 3, 8], target: [0, 2.5, 0], lens_mm: 24, shot_size: 'establishing' },
    { frame: 48, position: [0, 3, 12], target: [0, 2.5, 0], lens_mm: 48, shot_size: 'establishing_dolly_zoom' },
  ];
  const rZoom = directCamera({ camera, cues: explicitZoomCues, frame: 24, fps: 24 });
  assert.ok(rZoom.lensMm > 31 && rZoom.lensMm < 37, `expected explicit zoom ~33.9mm, got ${rZoom.lensMm}`);
});

// ---------------------------------------------------------------------------
// 5. Aspect-aware safe composition across 16:9, 9:16 portrait, and 2.82:1
// ---------------------------------------------------------------------------

test('aspect-aware safe composition keeps real actor crown, face, and shot span inside frame across 16:9, portrait, and 2.82:1', () => {
  const actorVariants = [
    { name: 'default', opts: {} },
    { name: 'tall_big_head', opts: { height: 100, head: 100, legs: 100, volume: 90, length: 85 } },
    { name: 'short_compact', opts: { height: 0, head: 0, legs: 0 } },
  ];

  // Intentionally broken torso-aimed close cues (reproducing the user's diagnostic chase failures!)
  const brokenCues = [
    { shot_size: 'close_up', pos: [0.4, 2.0, 2.8], target: [0, 1.9, 0], lens_mm: 50 },
    { shot_size: 'medium_close_up', pos: [1.1, 2.2, 5.1], target: [0, 2.2, 0], lens_mm: 50 },
    { shot_size: 'medium shot', pos: [3.6, 2.0, 0.2], target: [0, 2.1, 0], lens_mm: 40 },
    { shot_size: 'wide shot', pos: [4.5, 2.3, 3.0], target: [0, 1.9, 0], lens_mm: 24 },
  ];

  for (const { name: aspectName, aspect } of ASPECTS) {
    for (const variant of actorVariants) {
      const actor = makeActor(variant.name, variant.opts, { x: 0, y: 0.65, z: 0 });
      const actors = new Map([[actor.id, { rig: actor.rig, holder: actor.holder }]]);
      const { headBox, headCenter, crownPoint } = actorWorldBoxes(actor.rig);

      for (const spec of brokenCues) {
        const camera = makeCamera(aspect);
        const controls = makeControlsSpy();
        const cues = [
          {
            frame: 0,
            position: spec.pos,
            target: spec.target,
            lens_mm: spec.lens_mm,
            shot_size: spec.shot_size,
          },
        ];

        const res = directCamera({ camera, controls, cues, frame: 0, fps: 24, actors });
        assert.equal(res.applied, true);

        const pCrown = projectPoint(camera, crownPoint);
        const pHead = projectPoint(camera, headCenter);
        const pHeadL = projectPoint(camera, new T.Vector3(headBox.min.x, headCenter.y, headCenter.z));
        const pHeadR = projectPoint(camera, new T.Vector3(headBox.max.x, headCenter.y, headCenter.z));

        assert.ok(pCrown.depth > 0.3, `${aspectName}/${variant.name}/${spec.shot_size}: crown behind camera`);
        assert.ok(
          pCrown.y <= 0.94 && pCrown.y >= -0.5,
          `${aspectName}/${variant.name}/${spec.shot_size}: crown clipped vertically (ndcY=${pCrown.y.toFixed(3)})`
        );
        assert.ok(
          pHead.y <= 0.80 && pHead.y >= -0.60,
          `${aspectName}/${variant.name}/${spec.shot_size}: face drifted out of safe zone (ndcY=${pHead.y.toFixed(3)})`
        );
        assert.ok(
          Math.abs(pHead.x) <= 0.85,
          `${aspectName}/${variant.name}/${spec.shot_size}: head clipped horizontally (ndcX=${pHead.x.toFixed(3)})`
        );
        // On portrait especially, verify head edges stay inside frame
        assert.ok(
          Math.abs(pHeadL.x) <= 1.0 && Math.abs(pHeadR.x) <= 1.0,
          `${aspectName}/${variant.name}/${spec.shot_size}: head edges clipped (${pHeadL.x.toFixed(2)}, ${pHeadR.x.toFixed(2)})`
        );

        // Verify eye-level pitch was preserved (never turned level shot into steep low-angle!)
        const camDir = new T.Vector3();
        camera.getWorldDirection(camDir);
        const pitchDeg = Math.asin(camDir.y) * (180 / Math.PI);
        assert.ok(
          Math.abs(pitchDeg) < 12,
          `${aspectName}/${variant.name}/${spec.shot_size}: level cue warped to pitch=${pitchDeg.toFixed(1)}°`
        );
      }
    }
  }
});

// ---------------------------------------------------------------------------
// 6. Zero per-frame jitter & zero zoom breathing during real Run cycle
// ---------------------------------------------------------------------------

test('zero stride jitter and zero zoom breathing during Run cycle while keeping real crown framed', () => {
  for (const { name: aspectName, aspect } of ASPECTS) {
    const actor = makeActor('sprinter', {}, { x: 0, y: 0, z: -6 });
    const actors = new Map([[actor.id, { rig: actor.rig, holder: actor.holder }]]);
    const camera = makeCamera(aspect);
    const controls = makeControlsSpy();

    const cues = [
      { frame: 0, position: [4.2, 2.2, -9], target: [0, 2.0, -6], lens_mm: 28, shot_size: 'medium_tracking' },
      { frame: 72, position: [4.2, 2.2, 3], target: [0, 2.0, 6], lens_mm: 42, shot_size: 'medium_tracking' },
    ];

    const posYs = [];
    const fovs = [];

    for (let f = 0; f <= 72; f++) {
      const u = f / 72;
      const s = u * u * (3 - 2 * u); // matches FilmStage evaluateActorWaypoint
      const z = -6 + 12 * s;
      actor.holder.position.set(0, 0, z);
      pose(actor.rig, f / 24, 'Run', false, actor.rig.p);
      actor.holder.updateMatrixWorld(true);

      const rRun = directCamera({ camera, controls, cues, frame: f, fps: 24, actors });
      posYs.push(camera.position.y);
      fovs.push(camera.fov);

      const { crownPoint, headCenter } = actorWorldBoxes(actor.rig);
      const pCrown = projectPoint(camera, crownPoint);
      const pHead = projectPoint(camera, headCenter);
      assert.ok(pCrown.y <= 0.92, `${aspectName} f=${f}: crown clipped during Run (ndcY=${pCrown.y.toFixed(3)})`);
      assert.ok(Math.abs(pHead.x) <= 0.90, `${aspectName} f=${f}: head clipped horizontally (ndcX=${pHead.x.toFixed(3)})`);

      // Direct invariance check: Run stride oscillation must produce identical camera
      // position to Idle at the same world waypoint (zero stride bob transmission!)
      pose(actor.rig, 0, 'Idle', false, actor.rig.p);
      actor.holder.updateMatrixWorld(true);
      const rIdle = directCamera({ camera, controls, cues, frame: f, fps: 24, actors });
      const diff = Math.hypot(
        rRun.position[0] - rIdle.position[0],
        rRun.position[1] - rIdle.position[1],
        rRun.position[2] - rIdle.position[2]
      );
      assert.ok(diff < 1e-6, `${aspectName} f=${f}: Run stride leaked into camera pos (diff=${diff})`);
    }

    // Zero zoom breathing: FOV strictly constant across all 73 frames!
    const fovSpan = Math.max(...fovs) - Math.min(...fovs);
    assert.ok(fovSpan < 1e-6, `${aspectName}: zoom breathing detected (Δfov=${fovSpan})`);

    // Zero vertical stride jitter: pos.y must stay rock-steady (max 2nd difference < 0.002)!
    let maxAccelY = 0;
    for (let i = 1; i < posYs.length - 1; i++) {
      const accel = Math.abs(posYs[i + 1] - 2 * posYs[i] + posYs[i - 1]);
      if (accel > maxAccelY) maxAccelY = accel;
    }
    assert.ok(maxAccelY < 0.002, `${aspectName}: vertical stride jitter detected (maxAccelY=${maxAccelY.toFixed(5)})`);
  }
});

test('deadband smoothly adapts when actor deeply crouches or leans forward', () => {
  const actor = makeActor('leaner', {}, { x: 0, y: 0, z: 0 });
  const actors = new Map([[actor.id, { rig: actor.rig, holder: actor.holder }]]);
  const camera = makeCamera(16 / 9);
  const cues = [
    { frame: 0, position: [0, 3.0, 4.0], target: [0, 3.0, 0], lens_mm: 50, shot_size: 'close_up' },
  ];

  // Deep crouch + forward lean
  pose(actor.rig, 0, 'Idle', false, actor.rig.p);
  applyPoseOffsets(actor.rig, { torso_lean_deg: 34, crouch: 0.85, head_pitch_deg: 20 });
  actor.holder.updateMatrixWorld(true);

  directCamera({ camera, cues, frame: 0, fps: 24, actors });
  const { crownPoint, headCenter } = actorWorldBoxes(actor.rig);
  const pCrown = projectPoint(camera, crownPoint);
  const pHead = projectPoint(camera, headCenter);
  assert.ok(pCrown.y <= 0.94 && pHead.y >= -0.75, `crouched/leaning head not framed: crown=${pCrown.y.toFixed(2)}, head=${pHead.y.toFixed(2)}`);
});

// ---------------------------------------------------------------------------
// 7. Multiple subjects (two-shots, height mismatch, OTS, push-in to single)
// ---------------------------------------------------------------------------

test('handles multiple subjects cleanly across 16:9, portrait, and 2.82:1 plus smooth push-in to single', () => {
  const tall = makeActor('tall', { height: 100, head: 90 }, { x: -1.3, y: 0, z: 0 });
  const short = makeActor('short', { height: 0, head: 10 }, { x: 1.3, y: 0, z: 0.2 });
  const actors = new Map([
    [tall.id, { rig: tall.rig, holder: tall.holder }],
    [short.id, { rig: short.rig, holder: short.holder }],
  ]);

  const twoShotCues = [
    { frame: 0, position: [0, 2.2, 6.2], target: [0, 1.85, 0], lens_mm: 35, shot_size: 'two_shot' },
  ];

  for (const { name: aspectName, aspect } of ASPECTS) {
    const camera = makeCamera(aspect);
    const res = directCamera({ camera, cues: twoShotCues, frame: 0, fps: 24, actors });
    assert.deepEqual(new Set(res.subjectIds), new Set(['tall', 'short']));

    for (const act of [tall, short]) {
      const { crownPoint, headCenter } = actorWorldBoxes(act.rig);
      const pCrown = projectPoint(camera, crownPoint);
      const pHead = projectPoint(camera, headCenter);
      assert.ok(pCrown.y <= 0.94, `${aspectName}/${act.id}: crown clipped (${pCrown.y.toFixed(3)})`);
      assert.ok(Math.abs(pHead.x) <= 0.92, `${aspectName}/${act.id}: clipped horizontally (${pHead.x.toFixed(3)})`);
    }
  }

  // Single-subject OTS/close-up focuses on the targeted actor without pulling back for both
  const camera = makeCamera(16 / 9);
  const cuCues = [
    { frame: 0, position: [-1.3, 3.0, 5.2], target: [-1.3, 3.0, 0], lens_mm: 50, shot_size: 'close_up' },
  ];
  const cuRes = directCamera({ camera, cues: cuCues, frame: 0, fps: 24, actors });
  assert.deepEqual(cuRes.subjectIds, ['tall']);

  // Continuous push-in from two-shot -> single close-up on tall actor must have zero framing pop!
  const pushCues = [
    { frame: 0, position: [0, 2.5, 9.0], target: [0, 2.4, 0], lens_mm: 35, shot_size: 'two_shot' },
    { frame: 48, position: [-1.3, 3.2, 5.4], target: [-1.3, 3.1, 0], lens_mm: 35, shot_size: 'close_up' },
  ];
  let prevPos = null;
  for (let f = 0; f <= 48; f++) {
    const r = directCamera({ camera, cues: pushCues, frame: f, fps: 24, actors });
    if (prevPos) {
      const step = Math.hypot(
        r.position[0] - prevPos[0],
        r.position[1] - prevPos[1],
        r.position[2] - prevPos[2]
      );
      assert.ok(step < 0.35, `framing pop detected at frame ${f}: step=${step.toFixed(3)}u`);
    }
    prevPos = r.position;
  }
});

// ---------------------------------------------------------------------------
// 8. Deliberate inserts, establishing shots, and vertigo lookdowns preserved
// ---------------------------------------------------------------------------

test('preserves deliberate inserts, establishing shots, and high-angle abyss lookdowns untouched', () => {
  const actor = makeActor('kai', {}, { x: 0, y: 0, z: 0 });
  const actors = new Map([[actor.id, { rig: actor.rig, holder: actor.holder }]]);
  const camera = makeCamera(16 / 9);

  const preservedCases = [
    { shot_size: 'insert', position: [0.6, 1.1, 1.4], target: [0.2, 0.9, 0.3], lens_mm: 65 },
    { shot_size: 'prop_detail', position: [1.2, 0.8, 1.5], target: [0.5, 0.7, 0.2], lens_mm: 85 },
    { shot_size: 'hands_insert', position: [0.3, 1.3, 1.2], target: [0.0, 1.2, 0.3], lens_mm: 50 },
    { shot_size: 'establishing', position: [0, 6.0, 18.0], target: [0, 1.0, -4.0], lens_mm: 24 },
    { shot_size: 'extreme_wide', position: [-10, 8.0, 20.0], target: [0, 0.5, 0], lens_mm: 20 },
    // Steep high-angle lookdown into abyss (like diagnostic chase f=136)
    { shot_size: 'high-angle wide shot', position: [2.6, 5.6, -1.0], target: [0.3, -1.0, 5.8], lens_mm: 28 },
  ];

  for (const c of preservedCases) {
    const res = directCamera({
      camera,
      cues: [{ frame: 0, ...c }],
      frame: 0,
      fps: 24,
      actors,
    });
    assert.equal(res.applied, true);
    assert.equal(res.adjusted, false, `${c.shot_size} must NOT be retargeted onto actor`);
    assert.deepEqual(res.position, c.position);
    assert.deepEqual(res.target, c.target);
    assert.equal(res.lensMm, c.lens_mm);
  }
});

// ---------------------------------------------------------------------------
// 9. Zero heavy geometry traversal (O(1) bone matrices only)
// ---------------------------------------------------------------------------

test('never traverses actor scene graph or mesh geometry', () => {
  const actor = makeActor('perf', {}, { x: 0, y: 0, z: 0 });
  let traverseCalls = 0;
  const origTraverse = actor.rig.root.traverse;
  actor.rig.root.traverse = function (...args) {
    traverseCalls += 1;
    return origTraverse.apply(this, args);
  };
  const actors = new Map([[actor.id, { rig: actor.rig, holder: actor.holder }]]);
  const camera = makeCamera(16 / 9);
  const cues = [
    { frame: 0, position: [0, 2.0, 4.5], target: [0, 2.0, 0], lens_mm: 35, shot_size: 'medium' },
  ];
  directCamera({ camera, cues, frame: 0, fps: 24, actors });
  assert.equal(traverseCalls, 0, 'directCamera must not call traverse() on actor rig');
});

// ---------------------------------------------------------------------------
// 10. Real diagnostic chase regression test (live_project.json if present)
// ---------------------------------------------------------------------------

test('fixes all framing, cut, and lens-pump failures on the diagnostic chase across 16:9, portrait, and 2.82:1', (t) => {
  const projPath = path.join(REPO_ROOT, 'storage/live_muse_run/live_project.json');
  if (!fs.existsSync(projPath)) {
    t.skip('storage/live_muse_run/live_project.json not present');
    return;
  }

  const project = JSON.parse(fs.readFileSync(projPath, 'utf8'));
  const scene = project.movies[0].acts[0].scenes[0];
  const shot = scene.shots[0];
  const choreo = shot.choreography;
  const actorPlan = choreo.actors[0];
  const charRec = project.characters.find((c) => c.id === actorPlan.actor_id);
  const actor = makeActor(actorPlan.actor_id, charRec?.spec?.settings || {});
  const actors = new Map([[actor.id, { rig: actor.rig, holder: actor.holder }]]);

  // Helper replicating FilmStage waypoint interpolation
  function evalWaypoint(frame) {
    const wps = actorPlan.waypoints;
    if (frame <= wps[0].frame) return wps[0];
    if (frame >= wps[wps.length - 1].frame) return wps[wps.length - 1];
    let i = 0;
    while (i + 1 < wps.length && frame > wps[i + 1].frame) i++;
    const a = wps[i], b = wps[i + 1];
    const raw = (frame - a.frame) / Math.max(1, b.frame - a.frame);
    const s = raw * raw * (3 - 2 * raw);
    const po = {};
    for (const k of new Set([...Object.keys(a.pose_offsets || {}), ...Object.keys(b.pose_offsets || {})])) {
      po[k] = (a.pose_offsets?.[k] || 0) + ((b.pose_offsets?.[k] || 0) - (a.pose_offsets?.[k] || 0)) * s;
    }
    return {
      position: [0, 1, 2].map((k) => a.position[k] + (b.position[k] - a.position[k]) * s),
      facing_deg: a.facing_deg + (((b.facing_deg - a.facing_deg + 540) % 360) - 180) * s,
      action: a.action,
      energy: a.energy + (b.energy - a.energy) * s,
      speed: a.speed + (b.speed - a.speed) * s,
      pose_offsets: po,
    };
  }

  // Verify setup transitions: f110->f136 and f136->f160 must be cuts (not orbits!)
  const segInfo = analyzeCameraSegments(choreo.camera_cues, actors);
  assert.equal(segInfo.segments[0].type, 'move', 'f0->f48 should smoothly track');
  assert.equal(segInfo.segments[1].type, 'move', 'f48->f110 should smoothly track');
  assert.equal(segInfo.segments[2].type, 'cut', 'f110->f136 should cut to high-angle');
  assert.equal(segInfo.segments[3].type, 'cut', 'f136->f160 should cut to reverse over abyss');
  assert.equal(segInfo.segments[4].type, 'move', 'f160->f168 should smoothly push in');

  for (const { name: aspectName, aspect } of ASPECTS) {
    const camera = makeCamera(aspect);
    const controls = makeControlsSpy();

    // Check every 4th frame + exact cue frames
    const sampleFrames = new Set([0, 24, 48, 72, 96, 110, 124, 135, 136, 148, 159, 160, 164, 168]);
    for (let f = 0; f <= 168; f += 4) sampleFrames.add(f);
    const ordered = [...sampleFrames].sort((a, b) => a - b);

    const lensesAct1 = new Set();
    const lensesAct3 = new Set();

    for (const f of ordered) {
      const wp = evalWaypoint(f);
      // Simulate gentle sloped terrain elevation (grade 0.06 along Z)
      const groundY = (wp.position[2] + 8) * 0.06;
      actor.holder.position.set(wp.position[0], groundY + wp.position[1], wp.position[2]);
      actor.holder.rotation.y = wp.facing_deg * DEG;
      pose(actor.rig, (f / 24) * wp.speed, wp.action, false, { ...actor.rig.p, energy: wp.energy });
      applyPoseOffsets(actor.rig, wp.pose_offsets);
      actor.holder.updateMatrixWorld(true);

      const res = directCamera({
        camera,
        controls,
        cues: choreo.camera_cues,
        frame: f,
        fps: 24,
        actors,
      });

      if (f <= 109) lensesAct1.add(res.lensMm);
      if (f >= 160) lensesAct3.add(res.lensMm);

      // High-angle vertigo abyss beat (136..159) must stay preserved!
      if (f >= 136 && f < 160) {
        assert.equal(res.adjusted, false, `${aspectName} f=${f}: abyss lookdown should stay preserved`);
        continue;
      }

      // On ALL emotional actor beats (0..135 and 160..168), crown and face must be safely in frame!
      const { crownPoint, headCenter } = actorWorldBoxes(actor.rig);
      const pCrown = projectPoint(camera, crownPoint);
      const pHead = projectPoint(camera, headCenter);
      assert.ok(pCrown.depth > 0.4, `${aspectName} f=${f}: crown behind camera`);
      assert.ok(
        pCrown.y <= 0.94 && pCrown.y >= -0.65,
        `${aspectName} f=${f}: head crown lost (ndcY=${pCrown.y.toFixed(3)})`
      );
      assert.ok(
        pHead.y <= 0.85 && pHead.y >= -0.75 && Math.abs(pHead.x) <= 0.92,
        `${aspectName} f=${f}: face lost (ndc=${pHead.x.toFixed(2)}, ${pHead.y.toFixed(2)})`
      );
    }

    // Zero lens pumping within continuous takes!
    assert.equal(lensesAct1.size, 1, `${aspectName}: tracking shot pumped lenses: ${[...lensesAct1]}`);
    assert.equal(lensesAct3.size, 1, `${aspectName}: reverse push-in pumped lenses: ${[...lensesAct3]}`);
  }
});

// ---------------------------------------------------------------------------
// 11. Classifier token sanity checks
// ---------------------------------------------------------------------------

test('classifyShotCue accurately parses standard and compound shot_size tokens', () => {
  assert.equal(classifyShotCue({ shot_size: 'medium_close_up' }).shotClass, 'mcu');
  assert.equal(classifyShotCue({ shot_size: 'medium close-up' }).shotClass, 'mcu');
  assert.equal(classifyShotCue({ shot_size: 'close_up' }).shotClass, 'cu');
  assert.equal(classifyShotCue({ shot_size: 'ecu' }).shotClass, 'ecu');
  assert.equal(classifyShotCue({ shot_size: 'medium_wide' }).shotClass, 'medium_wide');
  assert.equal(classifyShotCue({ shot_size: 'cowboy' }).shotClass, 'medium_wide');
  assert.equal(classifyShotCue({ shot_size: 'full_body' }).shotClass, 'full');
  assert.equal(classifyShotCue({ shot_size: 'wide_tracking' }).shotClass, 'wide');
  assert.equal(classifyShotCue({ shot_size: 'establishing' }).shotClass, 'establishing');
  assert.equal(classifyShotCue({ shot_size: 'prop_insert' }).shotClass, 'insert');
  assert.equal(classifyShotCue({ shot_size: 'manual' }).shotClass, 'manual');
  assert.equal(classifyShotCue({ shot_size: 'cut_close_up' }).flags.isCut, true);
  assert.equal(classifyShotCue({ shot_size: 'cut_close_up' }).shotClass, 'cu');
  assert.equal(classifyShotCue({ shot_size: 'two_shot' }).flags.isMultiSubject, true);
  assert.equal(classifyShotCue({ shot_size: 'ots_medium' }).flags.isOts, true);
  assert.equal(classifyShotCue({ shot_size: 'ots_medium' }).profile.singleSubject, true);
});

test('a hillside lifts a continuous tracking shot without following each bump', () => {
  const camera=makeCamera();
  const actor=makeActor('lead');
  const actors=new Map([['lead',actor]]);
  const cues=[0,24].map(frame=>({frame,position:[frame/12,2,8],
    target:[frame/12,2,0],lens_mm:32,shot_size:'full'}));
  const groundAt=(x,z)=>z>5 ? 3.1+0.12*Math.sin(13*x) : 0;
  const heights=[];
  for (let frame=0;frame<=24;frame++) {
    actor.holder.position.x = frame/12;
    actor.holder.updateMatrixWorld(true);
    const result=directCamera({camera,actors,cues,frame,groundAt});
    assert(result.position[1]>3.2);
    heights.push(result.position[1]);
  }
  assert(Math.max(...heights)-Math.min(...heights)<0.05);
});
