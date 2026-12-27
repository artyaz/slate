import assert from 'node:assert/strict';
import * as T from '../papercraft/studio/vendor/three.module.min.js';
import { character } from '../papercraft/studio/character.mjs';
import { defaults, normalize, rng, shuffle } from '../papercraft/studio/design.mjs';
import { pose } from '../papercraft/studio/motion.mjs';
import { dispose } from '../papercraft/studio/mesh.mjs';
import { sampleActor, poseActor, ACTION_DURATIONS } from './locomotion.mjs';

const DEG = Math.PI / 180;

// Mirrors stage3d.mjs::applyPoseOffsets exactly
function applyPoseOffsets(rig, po) {
  if (!po) return;
  if (po.torso_lean_deg) rig.chest.rotation.x += po.torso_lean_deg * DEG;
  if (po.torso_twist_deg) rig.chest.rotation.y += po.torso_twist_deg * DEG;
  if (po.head_pitch_deg) rig.neck.rotation.x += po.head_pitch_deg * DEG;
  if (po.head_yaw_deg) rig.neck.rotation.y += po.head_yaw_deg * DEG;
  if (po.head_tilt_deg) rig.neck.rotation.z += po.head_tilt_deg * DEG;
  if (po.crouch) {
    rig.hips.position.y -= po.crouch * 0.22;
  }
  for (const arm of rig.arms || []) {
    const isLeft = arm.s > 0;
    const raise = isLeft ? po.left_arm_raise || 0 : po.right_arm_raise || 0;
    const reach = isLeft ? po.left_arm_reach || 0 : po.right_arm_reach || 0;
    const bend = isLeft ? po.left_elbow_bend || 0 : po.right_elbow_bend || 0;
    if (raise) arm.upper.rotation.x -= raise * 1.15;
    if (reach) arm.upper.rotation.z += arm.s * reach * 0.65;
    if (bend) arm.elbow.rotation.x -= bend * 1.15;
  }
}

function makeTestRig(settings = defaults, options = null) {
  const rig = character(normalize(settings), (p) => p.shirt, options);
  const holder = new T.Group();
  holder.add(rig.root);
  return { rig, holder };
}

function evalActorFrame({ actor, frame, fps = 24, rig, holder, groundAt = () => 0 }) {
  const wp = sampleActor(actor, frame);
  const gy = groundAt(wp.position[0], wp.position[2]);
  holder.position.set(wp.position[0], gy + wp.position[1], wp.position[2]);
  holder.rotation.set(0, (wp.facing_deg || 0) * DEG, 0);
  const info = poseActor({
    actor,
    frame,
    fps,
    rig,
    holder,
    wp,
    groundAt,
    pose,
    applyPoseOffsets,
  });
  return { wp, info };
}

// Compute actual world-space lowest sole point and per-vertex terrain clearance across the Sneaker sole mesh
function measureSoleWorldBounds(rig, legIndex, groundAt = () => 0) {
  const { ankle } = rig.legs[legIndex];
  const anklePos = new T.Vector3();
  ankle.getWorldPosition(anklePos);
  const shoe = ankle.children[0];
  let minY = Infinity;
  let minClearance = Infinity;
  const v = new T.Vector3();
  if (shoe) {
    shoe.traverse((n) => {
      if (n.isMesh && /Sole/i.test(n.name)) {
        const pos = n.geometry.attributes.position;
        for (let i = 0; i < pos.count; i += 4) {
          v.fromBufferAttribute(pos, i).applyMatrix4(n.matrixWorld);
          if (v.y < minY) minY = v.y;
          const clr = v.y - groundAt(v.x, v.z);
          if (clr < minClearance) minClearance = clr;
        }
      }
    });
  }
  if (!Number.isFinite(minY)) {
    minY = anklePos.y - rig.ankleH;
    minClearance = minY - groundAt(anklePos.x, anklePos.z);
  }
  return { anklePos, soleMinY: minY, minClearance };
}

function captureJointState(rig) {
  const out = [
    ...rig.hips.position.toArray(),
    ...rig.hips.quaternion.toArray(),
    ...rig.chest.quaternion.toArray(),
    ...rig.neck.quaternion.toArray(),
  ];
  for (const l of rig.legs) {
    out.push(...l.thigh.quaternion.toArray(), ...l.knee.quaternion.toArray(), ...l.ankle.quaternion.toArray());
  }
  for (const a of rig.arms) {
    out.push(...a.upper.quaternion.toArray(), ...a.elbow.quaternion.toArray(), ...a.wrist.quaternion.toArray());
  }
  return out;
}

function maxDiff(a, b) {
  assert.equal(a.length, b.length);
  let m = 0;
  for (let i = 0; i < a.length; i++) m = Math.max(m, Math.abs(a[i] - b[i]));
  return m;
}

let passed = 0;
function test(name, fn) {
  fn();
  passed++;
  console.log(`  ok  ${name}`);
}

console.log('Running locomotion.mjs standalone Node tests...');

// ----------------------------------------------------------------------------
// 1. Continuous trajectory sampling, holds, wraparound, and edge cases
// ----------------------------------------------------------------------------
test('continuous velocity through intermediate walk waypoints (no zero-velocity dip)', () => {
  const actor = {
    actor_id: 'a1',
    waypoints: [
      { frame: 0, position: [0, 0, 0], facing_deg: 0, action: 'Walk', energy: 0.6, speed: 1 },
      { frame: 24, position: [0, 0, 1.2], facing_deg: 0, action: 'Walk', energy: 0.6, speed: 1 },
      { frame: 48, position: [0, 0, 2.4], facing_deg: 0, action: 'Walk', energy: 0.6, speed: 1 },
      { frame: 72, position: [0, 0, 3.6], facing_deg: 0, action: 'Walk', energy: 0.6, speed: 1 },
    ],
  };
  const expectedVz = 1.2 / 24;
  for (let f = 0; f <= 72; f += 3) {
    const wp = sampleActor(actor, f);
    assert(Math.abs(wp.position[2] - expectedVz * f) < 1e-4, `drift at f=${f}: ${wp.position[2]}`);
    assert(Math.abs(wp.velocity[2] - expectedVz) < 1e-4, `velocity dip at f=${f}: ${wp.velocity[2]}`);
  }
});

test('zero overshoot on stationary holds and clean braking into a stop', () => {
  const actor = {
    actor_id: 'a2',
    waypoints: [
      { frame: 0, position: [0, 0, 0], facing_deg: 0, action: 'Run', energy: 0.9, speed: 1 },
      { frame: 36, position: [0, 0, 4.5], facing_deg: 0, action: 'Gasp', energy: 0.8, speed: 1 },
      { frame: 72, position: [0, 0, 4.5], facing_deg: 170, action: 'Gasp', energy: 0.7, speed: 1 },
    ],
  };
  // Never overshoots past z = 4.5 during approach or hold
  for (let f = 0; f <= 72; f++) {
    const wp = sampleActor(actor, f);
    assert(wp.position[2] <= 4.5 + 1e-6, `overshoot at f=${f}: z=${wp.position[2]}`);
  }
  // Exact stationary hold during 36..72
  for (let f = 36; f <= 72; f++) {
    const wp = sampleActor(actor, f);
    assert(Math.abs(wp.position[2] - 4.5) < 1e-9, `hold drift at f=${f}`);
    assert(Math.hypot(wp.velocity[0], wp.velocity[2]) < 1e-9, `hold non-zero vel at f=${f}`);
  }
  // Braking velocity decreases approaching f=36
  const vMid = sampleActor(actor, 18).velocity[2];
  const vLate = sampleActor(actor, 33).velocity[2];
  assert(vMid > vLate && vLate > 0, `expected smooth braking: vMid=${vMid}, vLate=${vLate}`);
});

test('shortest-arc facing wrap across ±180° and monotone pose_offsets', () => {
  const actor = {
    waypoints: [
      { frame: 0, position: [0, 0, 0], facing_deg: 170, action: 'Idle', pose_offsets: { crouch: 0, right_arm_raise: 0 } },
      { frame: 24, position: [0, 0, 0], facing_deg: -170, action: 'Idle', pose_offsets: { crouch: 0.6, right_arm_raise: 0.9 } },
      { frame: 48, position: [0, 0, 0], facing_deg: -170, action: 'Idle', pose_offsets: { crouch: 0.6, right_arm_raise: 0.9 } },
    ],
  };
  const mid = sampleActor(actor, 12);
  assert(Math.abs(Math.abs(mid.facing_deg) - 180) < 1e-3, `expected ±180°, got ${mid.facing_deg}`);
  for (let f = 0; f <= 48; f++) {
    const wp = sampleActor(actor, f);
    assert(wp.pose_offsets.crouch >= -1e-6 && wp.pose_offsets.crouch <= 0.6 + 1e-6, `crouch overshoot at f=${f}`);
    assert(wp.pose_offsets.right_arm_raise >= -1e-6 && wp.pose_offsets.right_arm_raise <= 0.9 + 1e-6);
  }
});

test('edge cases: empty, null, unsorted, duplicate frames, unknown actions', () => {
  const emptyWp = sampleActor(null, 10);
  assert.deepEqual(emptyWp.position, [0, 0, 0]);
  assert.equal(emptyWp.action, 'Idle');

  const unsorted = {
    waypoints: [
      { frame: 24, position: [2, 0, 0], facing_deg: 90, action: 'NotARealAction' },
      { frame: 0, position: [0, 0, 0], facing_deg: 0, action: 'Walk' },
      { frame: 24, position: [2, 0, 0], facing_deg: 90, action: 'Idle' },
    ],
  };
  const mid = sampleActor(unsorted, 12);
  assert(mid.position[0] > 0.5 && mid.position[0] < 1.5);
  assert.equal(sampleActor(unsorted, 24).action, 'Idle');
});

// ----------------------------------------------------------------------------
// 2. Natural monotonic phase (no reversal or freeze when speed drops) & FPS invariance
// ----------------------------------------------------------------------------
test('phase never reverses or freezes when speed drops sharply late in shot', () => {
  const { rig, holder } = makeTestRig();
  try {
    const actor = {
      waypoints: [
        { frame: 0, position: [0, 0, 0], facing_deg: 0, action: 'Walk', energy: 0.7, speed: 1.5 },
        { frame: 120, position: [0, 0, 6.0], facing_deg: 0, action: 'Walk', energy: 0.7, speed: 1.5 },
        { frame: 180, position: [0, 0, 7.5], facing_deg: 0, action: 'Walk', energy: 0.6, speed: 0.25 },
      ],
    };
    let prevPhase = -1;
    for (let f = 100; f <= 180; f++) {
      const { info } = evalActorFrame({ actor, frame: f, fps: 24, rig, holder });
      assert(info.phase >= prevPhase - 1e-9, `phase reversed at f=${f}: ${prevPhase} -> ${info.phase}`);
      if (f > 100) assert(info.phase > prevPhase + 1e-5, `phase froze at f=${f}`);
      prevPhase = info.phase;
    }
  } finally {
    dispose(rig.root);
  }
});

test('FPS invariance: doubling fps and waypoint frames produces identical pose & phase', () => {
  const { rig: rig24, holder: h24 } = makeTestRig();
  const { rig: rig48, holder: h48 } = makeTestRig();
  try {
    const actor24 = {
      waypoints: [
        { frame: 0, position: [0, 0, 0], facing_deg: 0, action: 'Run', energy: 0.85, speed: 1.0 },
        { frame: 24, position: [1.5, 0, 3.0], facing_deg: 25, action: 'Run', energy: 0.85, speed: 1.0 },
        { frame: 48, position: [2.0, 0, 5.2], facing_deg: 0, action: 'Gasp', energy: 0.75, speed: 1.0, pose_offsets: { crouch: 0.3 } },
      ],
    };
    const actor48 = {
      waypoints: actor24.waypoints.map((w) => ({ ...w, frame: w.frame * 2 })),
    };
    const terrain = (x, z) => 0.15 * Math.sin(0.5 * x) + 0.12 * Math.cos(0.4 * z);
    for (const f24 of [0, 10, 24, 36, 44, 48]) {
      const r24 = evalActorFrame({ actor: actor24, frame: f24, fps: 24, rig: rig24, holder: h24, groundAt: terrain });
      const r48 = evalActorFrame({ actor: actor48, frame: f24 * 2, fps: 48, rig: rig48, holder: h48, groundAt: terrain });
      assert(Math.abs(r24.info.phase - r48.info.phase) < 1e-3, `phase mismatch at f24=${f24}`);
      const d = maxDiff(captureJointState(rig24), captureJointState(rig48));
      assert(d < 2e-3, `FPS invariance joint diff=${d} at f24=${f24}`);
    }
  } finally {
    dispose(rig24.root);
    dispose(rig48.root);
  }
});

// ----------------------------------------------------------------------------
// 3. Blended transitions (zero snap across Run -> Gasp and Walk -> Run)
// ----------------------------------------------------------------------------
test('blended clip transitions eliminate single-frame snap across action boundaries', () => {
  const { rig, holder } = makeTestRig();
  try {
    const actor = {
      waypoints: [
        { frame: 0, position: [0, 0, 0], facing_deg: 0, action: 'Run', energy: 0.9, speed: 1.0 },
        { frame: 48, position: [0, 0, 6.0], facing_deg: 0, action: 'Gasp', energy: 0.8, speed: 1.0 },
        { frame: 84, position: [0, 0, 6.0], facing_deg: 0, action: 'Gasp', energy: 0.8, speed: 1.0 },
      ],
    };

    // Measure unblended raw snap at boundary 47 -> 48 for reference
    const pRun = { ...rig.p, energy: 0.9 };
    pose(rig, 47 / 24, 'Run', false, pRun);
    const rawBefore = captureJointState(rig);
    pose(rig, 48 / 24, 'Gasp', false, { ...rig.p, energy: 0.8 });
    const rawAfter = captureJointState(rig);
    const rawSnap = maxDiff(rawBefore, rawAfter);

    let maxStepDelta = 0;
    let sawBlending = false;
    let prev = null;
    for (let f = 36; f <= 60; f++) {
      const { info } = evalActorFrame({ actor, frame: f, fps: 24, rig, holder });
      if (info.blend.weight > 0.05 && info.blend.weight < 0.95) sawBlending = true;
      const cur = captureJointState(rig);
      if (prev) {
        maxStepDelta = Math.max(maxStepDelta, maxDiff(prev, cur));
      }
      prev = cur;
    }
    assert(sawBlending, 'expected non-trivial blend weight across Run -> Gasp boundary');
    assert(
      maxStepDelta < rawSnap * 0.55,
      `expected smooth transition (maxStepDelta=${maxStepDelta.toFixed(3)} vs rawSnap=${rawSnap.toFixed(3)})`
    );
  } finally {
    dispose(rig.root);
  }
});

// ----------------------------------------------------------------------------
// 4. Crouch sole preservation, anti-skate stance planting, and uneven terrain IK
// ----------------------------------------------------------------------------
test('crouch bends knees and keeps soles cleanly on ground without sinking', () => {
  const { rig, holder } = makeTestRig();
  try {
    const baseActor = {
      waypoints: [{ frame: 0, position: [0, 0, 0], facing_deg: 0, action: 'Idle', pose_offsets: { crouch: 0 } }],
    };
    evalActorFrame({ actor: baseActor, frame: 0, rig, holder });
    const standingHipY = rig.hips.position.y;

    for (const crouch of [0.25, 0.55, 0.85]) {
      const actor = {
        waypoints: [{ frame: 0, position: [0, 0, 0], facing_deg: 0, action: 'Idle', pose_offsets: { crouch } }],
      };
      evalActorFrame({ actor, frame: 0, rig, holder });
      assert(rig.hips.position.y < standingHipY - crouch * 0.15, `hips did not drop for crouch=${crouch}`);
      for (let i = 0; i < 2; i++) {
        const { soleMinY } = measureSoleWorldBounds(rig, i);
        assert(Math.abs(soleMinY) < 0.012, `crouch=${crouch} leg=${i} sole sank/floated: soleMinY=${soleMinY}`);
        assert(rig.legs[i].knee.rotation.x > 0.25, `crouch=${crouch} leg=${i} knee failed to flex`);
      }
    }
  } finally {
    dispose(rig.root);
  }
});

test('walking stance foot stays locked in world space (anti-skate)', () => {
  const { rig, holder } = makeTestRig();
  try {
    const actor = {
      waypoints: [
        { frame: 0, position: [0, 0, 0], facing_deg: 0, action: 'Walk', energy: 0.65, speed: 1.0 },
        { frame: 72, position: [0, 0, 3.6], facing_deg: 0, action: 'Walk', energy: 0.65, speed: 1.0 },
      ],
    };

    // Track continuous stance intervals where contactWeight > 0.98
    const stanceRuns = [[], []];
    let activeRun = [null, null];
    for (let f = 6; f <= 66; f++) {
      const { info } = evalActorFrame({ actor, frame: f, fps: 24, rig, holder });
      for (let i = 0; i < 2; i++) {
        const cw = info.contacts[i].contactWeight;
        const { anklePos, soleMinY } = measureSoleWorldBounds(rig, i);
        assert(soleMinY >= -0.018, `walking foot sank underground at f=${f}: soleMinY=${soleMinY}`);
        if (cw > 0.98) {
          if (!activeRun[i]) {
            activeRun[i] = [];
            stanceRuns[i].push(activeRun[i]);
          }
          activeRun[i].push({ f, x: anklePos.x, z: anklePos.z });
        } else {
          activeRun[i] = null;
        }
      }
    }

    let checkedSteps = 0;
    for (let i = 0; i < 2; i++) {
      for (const run of stanceRuns[i]) {
        if (run.length < 4) continue;
        checkedSteps++;
        const first = run[0];
        let maxSlide = 0;
        for (const pt of run) {
          maxSlide = Math.max(maxSlide, Math.hypot(pt.x - first.x, pt.z - first.z));
        }
        assert(maxSlide < 0.025, `foot ${i} skated ${maxSlide.toFixed(4)}u during ${run.length}-frame stance`);
      }
    }
    assert(checkedSteps >= 2, `expected at least 2 planted steps, got ${checkedSteps}`);
  } finally {
    dispose(rig.root);
  }
});

test('uneven terrain IK: side-slope standing, wavy hill walking, and cliff-edge safety', () => {
  const { rig, holder } = makeTestRig();
  try {
    // 1. Standing on a 18° side slope (left foot +X higher than right foot -X)
    const sideSlope = (x, _z) => 0.32 * x;
    const standActor = {
      waypoints: [{ frame: 0, position: [0, 0, 0], facing_deg: 0, action: 'Idle' }],
    };
    evalActorFrame({ actor: standActor, frame: 0, rig, holder, groundAt: sideSlope });
    const leftIdx = rig.legs.findIndex((l) => l.s > 0);
    const rightIdx = rig.legs.findIndex((l) => l.s < 0);
    const leftBounds = measureSoleWorldBounds(rig, leftIdx, sideSlope);
    const rightBounds = measureSoleWorldBounds(rig, rightIdx, sideSlope);

    assert(Math.abs(leftBounds.minClearance) < 0.015, `uphill sole not flush on slope: clearance=${leftBounds.minClearance}`);
    assert(Math.abs(rightBounds.minClearance) < 0.015, `downhill sole not flush on slope: clearance=${rightBounds.minClearance}`);
    assert(
      rig.legs[leftIdx].knee.rotation.x > rig.legs[rightIdx].knee.rotation.x + 0.08,
      'uphill knee should bend more than downhill knee'
    );

    // 2. Walking across wavy terrain: feet never sink below local ground
    const wavy = (x, z) => 0.22 * Math.sin(0.65 * z) + 0.14 * Math.cos(0.55 * x);
    const walkActor = {
      waypoints: [
        { frame: 0, position: [0, 0, -2], facing_deg: 0, action: 'Walk', energy: 0.65, speed: 1.0 },
        { frame: 72, position: [0.6, 0, 2.5], facing_deg: 8, action: 'Walk', energy: 0.65, speed: 1.0 },
      ],
    };
    for (let f = 0; f <= 72; f += 2) {
      evalActorFrame({ actor: walkActor, frame: f, fps: 24, rig, holder, groundAt: wavy });
      for (let i = 0; i < 2; i++) {
        const { minClearance } = measureSoleWorldBounds(rig, i, wavy);
        assert(minClearance >= -0.025, `foot ${i} penetrated wavy terrain at f=${f}: clearance=${minClearance}`);
      }
    }

    // 3. Sheer cliff drop safety: overhanging cliff edge must not plunge legs 18u down
    const cliff = (_x, z) => (z > 4.0 ? -18.0 : 0.0);
    const cliffActor = {
      waypoints: [{ frame: 0, position: [0, 0, 3.92], facing_deg: 0, action: 'Gasp' }],
    };
    evalActorFrame({ actor: cliffActor, frame: 0, rig, holder, groundAt: cliff });
    assert(rig.hips.position.y > rig.hipY * 0.45, `pelvis plunged off cliff: y=${rig.hips.position.y}`);
    for (let i = 0; i < 2; i++) {
      const { anklePos } = measureSoleWorldBounds(rig, i);
      assert(anklePos.y > -0.6, `ankle plunged off cliff: y=${anklePos.y}`);
    }
  } finally {
    dispose(rig.root);
  }
});

// ----------------------------------------------------------------------------
// 5. Braking, turn banking, and turning-in-place weight transfer
// ----------------------------------------------------------------------------
test('braking and turning-in-place produce smooth weight transfer without pops', () => {
  const { rig, holder } = makeTestRig();
  try {
    // Braking into a cliff stop then turning 180° in place
    const actor = {
      waypoints: [
        { frame: 0, position: [0, 0, 0], facing_deg: 0, action: 'Run', energy: 0.9, speed: 1.0 },
        { frame: 36, position: [0, 0, 4.8], facing_deg: 0, action: 'Gasp', energy: 0.8, speed: 1.0 },
        { frame: 44, position: [0, 0, 4.8], facing_deg: 0, action: 'Gasp', energy: 0.8, speed: 1.0 },
        { frame: 80, position: [0, 0, 4.8], facing_deg: 180, action: 'Gasp', energy: 0.75, speed: 1.0 },
        { frame: 96, position: [0, 0, 4.8], facing_deg: 180, action: 'Idle', energy: 0.56, speed: 1.0 },
      ],
    };

    let peakBrake = 0;
    let peakTurnLift = 0;
    let peakTurnHeadLead = 0;
    for (let f = 20; f <= 40; f++) {
      const { info } = evalActorFrame({ actor, frame: f, fps: 24, rig, holder });
      peakBrake = Math.max(peakBrake, info.dynamics.brakeIntensity);
    }
    assert(peakBrake > 0.25, `expected measurable braking intensity, got ${peakBrake}`);

    for (let f = 48; f <= 76; f++) {
      evalActorFrame({ actor, frame: f, fps: 24, rig, holder });
      const b0 = measureSoleWorldBounds(rig, 0);
      const b1 = measureSoleWorldBounds(rig, 1);
      peakTurnLift = Math.max(peakTurnLift, Math.abs(b0.anklePos.y - b1.anklePos.y));
      peakTurnHeadLead = Math.max(peakTurnHeadLead, Math.abs(rig.neck.rotation.y));
    }
    assert(peakTurnLift > 0.02, `expected alternating stepping foot lift during 180° turn, got ${peakTurnLift}`);
    assert(peakTurnHeadLead > 0.12, `expected head lead during 180° turn, got ${peakTurnHeadLead}`);

    // After turn finishes at f=96, both soles are settled back cleanly on ground
    evalActorFrame({ actor, frame: 96, fps: 24, rig, holder });
    for (let i = 0; i < 2; i++) {
      const { soleMinY } = measureSoleWorldBounds(rig, i);
      assert(Math.abs(soleMinY) < 0.015, `post-turn foot ${i} did not settle: soleMinY=${soleMinY}`);
    }
  } finally {
    dispose(rig.root);
  }
});

// ----------------------------------------------------------------------------
// 6. Preservation: Jump airborne lift, Idle/pose_offsets/props, arbitrary rigs, scrubbing determinism
// ----------------------------------------------------------------------------
test('Jump preserves airborne height while grounding anticipation and landing', () => {
  const { rig, holder } = makeTestRig();
  try {
    const actor = {
      waypoints: [
        { frame: 0, position: [0, 0, 0], facing_deg: 0, action: 'Jump', energy: 0.85, speed: 1.0 },
        { frame: 48, position: [0, 0, 0], facing_deg: 0, action: 'Jump', energy: 0.85, speed: 1.0 },
      ],
    };
    let maxAirClearance = 0;
    for (let f = 0; f <= 42; f++) {
      evalActorFrame({ actor, frame: f, fps: 24, rig, holder });
      const b0 = measureSoleWorldBounds(rig, 0);
      const b1 = measureSoleWorldBounds(rig, 1);
      const minSole = Math.min(b0.soleMinY, b1.soleMinY);
      assert(minSole >= -0.015, `Jump foot sank underground at f=${f}: ${minSole}`);
      maxAirClearance = Math.max(maxAirClearance, minSole);
    }
    assert(maxAirClearance > 0.18, `Jump airborne height was flattened: maxAirClearance=${maxAirClearance}`);
  } finally {
    dispose(rig.root);
  }
});

test('pose_offsets and wrist prop attachment transforms are preserved faithfully', () => {
  const { rig, holder } = makeTestRig();
  try {
    let poseCalled = 0;
    let offsetsCalled = 0;
    const actor = {
      waypoints: [
        {
          frame: 0,
          position: [0.5, 0, 0.2],
          facing_deg: 30,
          action: 'Idle',
          energy: 0.5,
          speed: 1.0,
          pose_offsets: { right_arm_raise: 0.85, right_elbow_bend: 0.9, torso_lean_deg: 12 },
        },
      ],
    };
    const wp = sampleActor(actor, 0);
    holder.position.set(...wp.position);
    holder.rotation.set(0, wp.facing_deg * DEG, 0);
    poseActor({
      actor,
      frame: 0,
      fps: 24,
      rig,
      holder,
      wp,
      groundAt: () => 0,
      pose: (...args) => {
        poseCalled++;
        pose(...args);
      },
      applyPoseOffsets: (...args) => {
        offsetsCalled++;
        applyPoseOffsets(...args);
      },
    });
    assert.equal(poseCalled, 1);
    assert.equal(offsetsCalled, 1);
    const wristR = rig.root.getObjectByName('Wrist-1');
    const wristL = rig.root.getObjectByName('Wrist1');
    const posR = new T.Vector3();
    const posL = new T.Vector3();
    wristR.getWorldPosition(posR);
    wristL.getWorldPosition(posL);
    // Raised right wrist must sit well above hanging left wrist
    assert(posR.y > posL.y + 0.35, `right arm raise not preserved: wristR.y=${posR.y}, wristL.y=${posL.y}`);
  } finally {
    dispose(rig.root);
  }
});

test('random-access scrubbing is bit-deterministic across arbitrary frame jumps', () => {
  const { rig: rigScrub, holder: hScrub } = makeTestRig();
  const { rig: rigCold, holder: hCold } = makeTestRig();
  try {
    const actor = {
      waypoints: [
        { frame: 0, position: [-2, 0, -3], facing_deg: 15, action: 'Walk', energy: 0.6, speed: 1.0 },
        { frame: 30, position: [0, 0, 0], facing_deg: 40, action: 'Run', energy: 0.9, speed: 1.1 },
        { frame: 60, position: [2, 0, 3.5], facing_deg: 10, action: 'Gasp', energy: 0.8, speed: 1.0, pose_offsets: { crouch: 0.35 } },
        { frame: 90, position: [2, 0, 3.5], facing_deg: -160, action: 'Idle', energy: 0.5, speed: 1.0 },
      ],
    };
    const terrain = (x, z) => 0.12 * Math.sin(0.5 * x + 0.3 * z);
    const scrubOrder = [0, 75, 18, 60, 42, 88, 18, 42, 60];
    for (const f of scrubOrder) {
      evalActorFrame({ actor, frame: f, fps: 24, rig: rigScrub, holder: hScrub, groundAt: terrain });
    }
    // Now compare f=60 after chaotic scrubbing vs cold evaluation of f=60 on a fresh rig
    evalActorFrame({ actor, frame: 60, fps: 24, rig: rigCold, holder: hCold, groundAt: terrain });
    const diff = maxDiff(captureJointState(rigScrub), captureJointState(rigCold));
    assert(diff < 1e-12, `scrubbing non-determinism detected: diff=${diff}`);
  } finally {
    dispose(rigScrub.root);
    dispose(rigCold.root);
  }
});

test('arbitrary rigs (anatomical, skirt, extreme body/leg/sole proportions) stay finite and grounded', () => {
  const configs = [
    { label: 'short-thick-sole', settings: { ...defaults, height: 0, legs: 0, feet: 100, soleHeight: 100, skirt: 80 } },
    { label: 'tall-thin-sole', settings: { ...defaults, height: 100, legs: 100, feet: 0, soleHeight: 0 } },
    { label: 'anatomical', settings: defaults, options: { anatomical: true } },
    { label: 'shuffled', settings: shuffle({ ...defaults }, null, rng(19)) },
  ];
  const actor = {
    waypoints: [
      { frame: 0, position: [0, 0, 0], facing_deg: 0, action: 'Walk', energy: 0.7, speed: 1.0 },
      { frame: 36, position: [0.5, 0, 2.2], facing_deg: 20, action: 'Idle', energy: 0.5, speed: 1.0, pose_offsets: { crouch: 0.5 } },
    ],
  };
  const terrain = (x, z) => 0.18 * x + 0.1 * z;
  for (const cfg of configs) {
    const { rig, holder } = makeTestRig(cfg.settings, cfg.options || null);
    try {
      for (const f of [0, 12, 24, 36]) {
        evalActorFrame({ actor, frame: f, fps: 24, rig, holder, groundAt: terrain });
        rig.root.traverse((n) => {
          assert(n.matrixWorld.elements.every(Number.isFinite), `NaN matrixWorld in ${cfg.label} at f=${f}`);
        });
        if (f === 36) {
          for (let i = 0; i < 2; i++) {
            const { minClearance } = measureSoleWorldBounds(rig, i, terrain);
            assert(
              Math.abs(minClearance) < 0.02,
              `${cfg.label} crouched sole off terrain: clearance=${minClearance.toFixed(4)}`
            );
          }
        }
      }
      if (rig.skirt) {
        assert(rig.skirt.morphTargetInfluences.every(Number.isFinite), 'NaN skirt morph');
      }
    } finally {
      dispose(rig.root);
    }
  }
});

test('non-locomotion speed drop never reverses pose time; in-place Walk still cycles', () => {
  const { rig, holder } = makeTestRig();
  try {
    const storyActor = {
      waypoints: [
        { frame: 0, position: [0, 0, 0], facing_deg: 0, action: 'Story', speed: 1.8 },
        { frame: 120, position: [0, 0, 0], facing_deg: 0, action: 'Story', speed: 1.8 },
        { frame: 168, position: [0, 0, 0], facing_deg: 0, action: 'Story', speed: 0.2 },
      ],
    };
    let prevT = -1;
    for (let f = 100; f <= 168; f += 2) {
      let seenT = -1;
      const wp = sampleActor(storyActor, f);
      holder.position.set(...wp.position);
      holder.rotation.set(0, 0, 0);
      poseActor({
        actor: storyActor,
        frame: f,
        fps: 24,
        rig,
        holder,
        wp,
        groundAt: () => 0,
        pose: (r, t, act, live, p) => {
          seenT = t;
          pose(r, t, act, live, p);
        },
        applyPoseOffsets,
      });
      assert(seenT >= prevT - 1e-9, `non-locomotion time reversed at f=${f}: ${prevT} -> ${seenT}`);
      if (f > 100) assert(seenT > prevT + 1e-4, `non-locomotion time froze at f=${f}`);
      prevT = seenT;
    }

    const inPlaceWalk = {
      waypoints: [
        { frame: 0, position: [0, 0, 0], facing_deg: 0, action: 'Walk', speed: 1.0 },
        { frame: 48, position: [0, 0, 0], facing_deg: 0, action: 'Walk', speed: 1.0 },
      ],
    };
    const r0 = evalActorFrame({ actor: inPlaceWalk, frame: 0, fps: 24, rig, holder });
    const r24 = evalActorFrame({ actor: inPlaceWalk, frame: 24, fps: 24, rig, holder });
    const r48 = evalActorFrame({ actor: inPlaceWalk, frame: 48, fps: 24, rig, holder });
    assert(r24.info.phase > r0.info.phase + 0.5 && r48.info.phase > r24.info.phase + 0.5, 'in-place Walk did not cycle');
  } finally {
    dispose(rig.root);
  }
});

test('Walk <-> Run gait transition, curved path banking, elevated platform, and null-actor fallback', () => {
  const { rig, holder } = makeTestRig();
  try {
    // 1. Curved Walk -> Run path
    const curvedActor = {
      waypoints: [
        { frame: 0, position: [-2, 0, 0], facing_deg: 90, action: 'Walk', energy: 0.6, speed: 1.0 },
        { frame: 36, position: [0, 0, 0.8], facing_deg: 45, action: 'Run', energy: 0.9, speed: 1.0 },
        { frame: 72, position: [1.5, 0, 3.8], facing_deg: 10, action: 'Run', energy: 0.9, speed: 1.0 },
      ],
    };
    let prevPhase = -1;
    let peakBank = 0;
    for (let f = 0; f <= 72; f += 2) {
      const { wp, info } = evalActorFrame({ actor: curvedActor, frame: f, fps: 24, rig, holder });
      assert(info.phase >= prevPhase - 1e-9, `Walk->Run phase reversed at f=${f}`);
      prevPhase = info.phase;
      if (f === 36) {
        assert(Math.hypot(wp.velocity[0], wp.velocity[2]) > 0.04, 'velocity collapsed at curved Walk->Run knot');
      }
      peakBank = Math.max(peakBank, Math.abs(rig.chest.rotation.z));
      for (let i = 0; i < 2; i++) {
        const { minClearance } = measureSoleWorldBounds(rig, i);
        assert(minClearance >= -0.02, `curved Run foot ${i} sank at f=${f}: ${minClearance}`);
      }
    }
    assert(peakBank > 0.02, `expected banking on curved run, got ${peakBank}`);

    // 2. Elevated platform (wp.position[1] = 0.6) with crouch stays on platform, never stretched to y=0
    const platformActor = {
      waypoints: [
        { frame: 0, position: [0, 0.6, 0], facing_deg: 0, action: 'Idle', pose_offsets: { crouch: 0.4 } },
      ],
    };
    evalActorFrame({ actor: platformActor, frame: 0, fps: 24, rig, holder, groundAt: () => 0 });
    for (let i = 0; i < 2; i++) {
      const { soleMinY } = measureSoleWorldBounds(rig, i);
      assert(Math.abs(soleMinY - 0.6) < 0.015, `platform sole pulled off bench: soleMinY=${soleMinY}`);
    }

    // 3. Cast actor with no choreography entry (actor=null, wp=null) on sloped terrain
    const slope = (x, _z) => 0.25 * x;
    holder.position.set(1.0, slope(1.0, 0), 0);
    holder.rotation.set(0, 0, 0);
    poseActor({
      actor: null,
      frame: 12,
      fps: 24,
      rig,
      holder,
      wp: null,
      groundAt: slope,
      pose,
      applyPoseOffsets,
    });
    for (let i = 0; i < 2; i++) {
      const { minClearance } = measureSoleWorldBounds(rig, i, slope);
      assert(Math.abs(minClearance) < 0.015, `null-actor fallback foot ${i} off slope: ${minClearance}`);
    }
  } finally {
    dispose(rig.root);
  }
});

console.log(`All ${passed} locomotion tests passed!`);
