import test from 'node:test';
import assert from 'node:assert/strict';
import * as T from '../../papercraft/studio/vendor/three.module.min.js';
import { character } from '../../papercraft/studio/character.mjs';
import { defaults, normalize } from '../../papercraft/studio/design.mjs';
import { pose } from '../../papercraft/studio/motion.mjs';
import { applyHandGrip } from '../../papercraft/studio/limbs.mjs';
import { dispose } from '../../papercraft/studio/mesh.mjs';
import { sampleActor, poseActor } from '../locomotion.mjs';
import { animateActor, applyPoseOffsets, buildFilmRig } from '../actor-performance.mjs';
import {
  applyUpperBodyPerformance,
  normalizeStopEvents,
} from '../upper-body-performance.mjs';

const DEG = Math.PI / 180;

// Stress the original failure: a sustained sprint with a baked-in arm pose.
// This fixture runs on a clean checkout without studio credentials or renders.
function sprintFixture() {
  const devon = {id:'runner',spec:{settings:normalize({...defaults,height:82,legs:78,head:65})}};
  const sprint={left_arm_raise:0.46,right_arm_raise:-0.36,left_elbow_bend:1.06,
    right_elbow_bend:0.7,left_hand_grip:0.22,right_hand_grip:0.48};
  const actorPlan={actor_id:devon.id,waypoints:[
    [0,-12,{}],[27,-6.65,{head_yaw_deg:73,torso_twist_deg:17,left_arm_reach:0.9}],
    [46,-4.4,sprint],[72,0.9,sprint],[90,5.2,sprint],[98,6.7,{head_pitch_deg:12,torso_lean_deg:-3,crouch:0.38}],
    [104,7,{head_pitch_deg:16,torso_lean_deg:-5,crouch:0.56}],[112,7.55,{head_pitch_deg:18,torso_lean_deg:8,crouch:0.63}],[120,8,{head_pitch_deg:24,torso_lean_deg:14,crouch:0.72}],
    [136,8,{head_pitch_deg:30,torso_lean_deg:16,crouch:0.78}],[191,8,{}],
  ].map(([frame,x,pose_offsets])=>({frame,position:[x,0,0],facing_deg:90,
    action:frame<112?'Run':frame<136?'Walk':'Idle',energy:frame<104?1.2:0.6,speed:1,pose_offsets}))};
  const facialTrack={character_id:devon.id,beats:[
    {frame:0,expression:{jawOpen:0.1}},{frame:104,expression:{eyeWideLeft:0.6,jawOpen:0.45}},
    {frame:191,expression:{mouthPressLeft:0.3}},
  ]};
  return {devon,actorPlan,facialTrack,fps:24};
}

function makeDevonRig(rec) {
  const rig = buildFilmRig(rec);
  const holder = new T.Group();
  holder.add(rig.root);
  return { rig, holder };
}

function makeDefaultRig() {
  const rig = character(normalize(defaults), (p) => p.shirt);
  const holder = new T.Group();
  holder.add(rig.root);
  return { rig, holder };
}

function captureFullRigState(rig) {
  const out = [
    ...rig.hips.position.toArray(),
    ...rig.hips.quaternion.toArray(),
    ...rig.chest.quaternion.toArray(),
    ...rig.neck.quaternion.toArray(),
    rig.hands?.left?.grip ?? 0,
    rig.hands?.right?.grip ?? 0,
  ];
  for (const l of rig.legs || []) {
    out.push(...l.thigh.quaternion.toArray(), ...l.knee.quaternion.toArray(), ...l.ankle.quaternion.toArray());
  }
  for (const a of rig.arms || []) {
    out.push(...a.upper.quaternion.toArray(), ...a.elbow.quaternion.toArray(), ...a.wrist.quaternion.toArray());
  }
  for (const e of rig.eyes || []) {
    out.push(e.rotation.x, e.rotation.y, e.rotation.z);
  }
  if (rig.portrait?.morphTargetInfluences) {
    out.push(...rig.portrait.morphTargetInfluences);
  }
  return out;
}

function maxAbsDiff(a, b) {
  assert.equal(a.length, b.length);
  let m = 0;
  for (let i = 0; i < a.length; i++) {
    m = Math.max(m, Math.abs(a[i] - b[i]));
  }
  return m;
}

function pearsonCorr(xs, ys) {
  const n = xs.length;
  let mx = 0;
  let my = 0;
  for (let i = 0; i < n; i++) {
    mx += xs[i];
    my += ys[i];
  }
  mx /= n;
  my /= n;
  let num = 0;
  let dx2 = 0;
  let dy2 = 0;
  for (let i = 0; i < n; i++) {
    const dx = xs[i] - mx;
    const dy = ys[i] - my;
    num += dx * dy;
    dx2 += dx * dx;
    dy2 += dy * dy;
  }
  const den = Math.sqrt(dx2 * dy2);
  return den < 1e-9 ? 0 : num / den;
}

function measureMinArmToHeadClearance(rig) {
  const headPos = rig.head.getWorldPosition(new T.Vector3());
  let minClear = Infinity;
  const tmp = new T.Vector3();
  for (const arm of rig.arms || []) {
    for (const joint of [arm.elbow, arm.wrist]) {
      joint.getWorldPosition(tmp);
      minClear = Math.min(minClear, tmp.distanceTo(headPos));
    }
    if (arm.hand?.root) {
      arm.hand.root.getWorldPosition(tmp);
      minClear = Math.min(minClear, tmp.distanceTo(headPos));
    }
  }
  return minClear;
}

// ============================================================================
// 1. Sprint arm range, counter-swing, dynamic elbow pump, and natural hands
// ============================================================================

test('sprint restores full arm range, contralateral counter-swing, dynamic elbows, and natural hands despite static Run pose_offsets', (t) => {
  const { devon, actorPlan, facialTrack, fps } = sprintFixture();
  const { rig, holder } = makeDevonRig(devon);
  t.after(() => dispose(rig.root));

  const lArm = rig.arms.find((a) => a.s > 0);
  const rArm = rig.arms.find((a) => a.s < 0);
  const lLeg = rig.legs.find((l) => l.s > 0);
  const rLeg = rig.legs.find((l) => l.s < 0);

  const lUpperX = [];
  const rUpperX = [];
  const lElbowX = [];
  const rElbowX = [];
  const legDiff = [];
  const armDiff = [];
  const lGrips = [];
  const rGrips = [];
  let minClearance = Infinity;

  // Sustained sprint segment (frames 46..84 have strong static left/right raise & elbow_bend offsets)
  for (let f = 46; f <= 84; f++) {
    animateActor({ actorPlan, facialTrack, frame: f, fps, rig, holder, groundAt: () => 0 });
    lUpperX.push(lArm.upper.rotation.x);
    rUpperX.push(rArm.upper.rotation.x);
    lElbowX.push(lArm.elbow.rotation.x);
    rElbowX.push(rArm.elbow.rotation.x);
    legDiff.push(lLeg.thigh.rotation.x - rLeg.thigh.rotation.x);
    armDiff.push(lArm.upper.rotation.x - rArm.upper.rotation.x);
    lGrips.push(rig.hands.left.grip);
    rGrips.push(rig.hands.right.grip);
    minClearance = Math.min(minClearance, measureMinArmToHeadClearance(rig));

    // Never hyperextend or collapse elbows
    assert.ok(lArm.elbow.rotation.x <= -0.10 && lArm.elbow.rotation.x >= -1.86, `left elbow out of range at f=${f}: ${lArm.elbow.rotation.x}`);
    assert.ok(rArm.elbow.rotation.x <= -0.10 && rArm.elbow.rotation.x >= -1.86, `right elbow out of range at f=${f}: ${rArm.elbow.rotation.x}`);
  }

  const lRange = Math.max(...lUpperX) - Math.min(...lUpperX);
  const rRange = Math.max(...rUpperX) - Math.min(...rUpperX);
  assert.ok(lRange > 2.0, `expected wide athletic left arm swing (>2.0 rad), got ${lRange.toFixed(3)}`);
  assert.ok(rRange > 2.0, `expected wide athletic right arm swing (>2.0 rad), got ${rRange.toFixed(3)}`);
  assert.ok(Math.min(...lUpperX) < -0.95 && Math.max(...lUpperX) > 0.85, 'left arm must swing both forward and back behind hip');
  assert.ok(Math.min(...rUpperX) < -0.95 && Math.max(...rUpperX) > 0.85, 'right arm must swing both forward and back behind hip');

  // True contralateral counter-swing: left arm & right arm move opposite each other, and opposite same-side thigh
  const armLRCorr = pearsonCorr(lUpperX, rUpperX);
  assert.ok(armLRCorr < -0.9, `expected strong contralateral arm counter-swing (r < -0.9), got ${armLRCorr.toFixed(3)}`);
  const armLegCorr = pearsonCorr(legDiff, armDiff);
  assert.ok(armLegCorr < -0.7, `expected arms to oppose same-side legs (r < -0.7), got ${armLegCorr.toFixed(3)}`);

  // Dynamic biomechanical elbow pump: opens on backswing and flexes tighter on forward drive
  const lElbowRange = Math.max(...lElbowX) - Math.min(...lElbowX);
  const rElbowRange = Math.max(...rElbowX) - Math.min(...rElbowX);
  assert.ok(lElbowRange > 0.45, `left elbow should pump dynamically (>0.45 rad), got ${lElbowRange.toFixed(3)}`);
  assert.ok(rElbowRange > 0.45, `right elbow should pump dynamically (>0.45 rad), got ${rElbowRange.toFixed(3)}`);
  // Forward drive has smaller (more negative) upper.x and smaller (more flexed) elbow.x -> positive correlation
  const lBiomechCorr = pearsonCorr(lUpperX, lElbowX);
  assert.ok(lBiomechCorr > 0.65, `elbow should flex tighter on forward drive and open on backswing (r > 0.65), got ${lBiomechCorr.toFixed(3)}`);

  // Natural semi-curled sprint hands (no rigid splayed 0.20 paddle, no stiff fist)
  const avgLeftGrip = lGrips.reduce((a, b) => a + b, 0) / lGrips.length;
  const avgRightGrip = rGrips.reduce((a, b) => a + b, 0) / rGrips.length;
  assert.ok(avgLeftGrip > 0.32 && avgLeftGrip < 0.62, `expected natural left sprint grip, got ${avgLeftGrip.toFixed(3)}`);
  assert.ok(avgRightGrip > 0.34 && avgRightGrip < 0.64, `expected natural right sprint grip, got ${avgRightGrip.toFixed(3)}`);
  assert.ok(Math.max(...lGrips) - Math.min(...lGrips) > 0.05, 'sprint hand grip should pulse subtly with drive');

  // Clear of head/face throughout sprint
  assert.ok(minClearance > 0.72 * rig.headSize, `sprint arm encroached on head: minClear=${minClearance.toFixed(3)}`);

  // Glance beat during Run (f=27) preserves authored head yaw, torso twist, and arm_reach abduction
  animateActor({ actorPlan, facialTrack, frame: 27, fps, rig, holder, groundAt: () => 0 });
  assert.ok(rig.neck.rotation.y > 0.85, `expected glance head yaw preserved at f=27, got ${rig.neck.rotation.y.toFixed(3)}`);
  assert.ok(lArm.upper.rotation.z > 0.50, `expected glance left arm_reach preserved at f=27, got ${lArm.upper.rotation.z.toFixed(3)}`);
});

function pointToSegmentDist(pt, a, b) {
  const ab = b.clone().sub(a);
  const lenSq = ab.lengthSq();
  const t = lenSq > 1e-12 ? Math.max(0, Math.min(1, pt.clone().sub(a).dot(ab) / lenSq)) : 0;
  return pt.distanceTo(a.clone().addScaledVector(ab, t));
}

test('sprint hands read lightly curled, edge-on, thumb-up on drive with fore/aft elbows and minimal knee contact even when waypoints emit zero grip', (t) => {
  const courier = {
    id: 'courier',
    spec: {
      settings: normalize({
        ...defaults,
        height: 76,
        head: 64,
        build: 35,
        shoulders: 58,
        legs: 82,
        arms: 62,
        hands: 52,
        palm: 48,
        thumb: 50,
        grip: 55,
        armAngle: 36,
        baggy: 62,
      }),
    },
  };
  const actorPlan = {
    actor_id: courier.id,
    waypoints: [
      { frame: 0, position: [-12, 0, 0], facing_deg: 90, action: 'Run', speed: 5, energy: 1.35, pose_offsets: { torso_lean_deg: 11, left_arm_raise: 0.28, right_arm_raise: -0.12, left_arm_reach: -0.08, right_arm_reach: 0.12, left_elbow_bend: 1.05, right_elbow_bend: 0.72, left_hand_grip: 0, right_hand_grip: 0, crouch: 0.06 } },
      { frame: 18, position: [-7.28, 0, -0.06], facing_deg: 90, action: 'Run', speed: 5, energy: 1.3, pose_offsets: { torso_lean_deg: 7, torso_twist_deg: 27, head_yaw_deg: 79, left_arm_raise: 0.18, right_arm_raise: -0.18, left_arm_reach: 0.05, right_arm_reach: -0.12, left_elbow_bend: 0.95, right_elbow_bend: 0.65, left_hand_grip: 0, right_hand_grip: 0 } },
      { frame: 28, position: [-4.65, 0, -0.1], facing_deg: 90, action: 'Run', speed: 5, energy: 1.3, pose_offsets: { torso_lean_deg: 8, torso_twist_deg: 30, head_yaw_deg: 84, left_arm_raise: -0.1, right_arm_raise: 0.2, left_elbow_bend: 0.7, right_elbow_bend: 1.02, left_hand_grip: 0, right_hand_grip: 0 } },
      { frame: 38, position: [-2.03, 0, -0.06], facing_deg: 90, action: 'Run', speed: 5, energy: 1.35, pose_offsets: { torso_lean_deg: 11, left_arm_raise: 0.25, right_arm_raise: -0.08, left_elbow_bend: 1.0, right_elbow_bend: 0.75, left_hand_grip: 0, right_hand_grip: 0 } },
      { frame: 48, position: [0.6, 0, 0], facing_deg: 90, action: 'Run', speed: 5, energy: 1.4, pose_offsets: { torso_lean_deg: 12, left_arm_raise: -0.08, right_arm_raise: 0.26, left_elbow_bend: 0.72, right_elbow_bend: 1.05, left_hand_grip: 0, right_hand_grip: 0 } },
      { frame: 64, position: [4.8, 0, 0.04], facing_deg: 90, action: 'Run', speed: 5, energy: 1.45, pose_offsets: { torso_lean_deg: 4, left_arm_raise: 0.2, right_arm_raise: -0.05, left_elbow_bend: 0.85, right_elbow_bend: 0.8, left_hand_grip: 0, right_hand_grip: 0 } },
      { frame: 73, position: [7.16, 0, 0.06], facing_deg: 90, action: 'Run', speed: 5, energy: 1.5, pose_offsets: { torso_lean_deg: 15, left_hand_grip: 0, right_hand_grip: 0, crouch: 0.1 } },
      { frame: 84, position: [8.06, 0, 0.07], facing_deg: 90, action: 'Gasp', speed: 0.4, energy: 0.9, pose_offsets: { torso_lean_deg: 13, left_hand_grip: 0.25, right_hand_grip: 0.15, crouch: 0.22 } },
      { frame: 98, position: [8.08, 0, 0.07], facing_deg: 90, action: 'Idle', speed: 0, energy: 0.55, pose_offsets: { torso_lean_deg: 10, left_hand_grip: 0, right_hand_grip: 0, crouch: 0.12 } },
    ],
    stops: [{
      plant_frame: 73,
      skid_end_frame: 80,
      catch_frame: 84,
      settle_frame: 98,
      lead_foot: 'right',
      intensity: 0.98,
    }],
  };

  const { rig, holder } = makeDevonRig(courier);
  t.after(() => dispose(rig.root));
  const fps = 24;

  const lArm = rig.arms.find((a) => a.s > 0);
  const rArm = rig.arms.find((a) => a.s < 0);
  const lLeg = rig.legs.find((l) => l.s > 0);
  const rLeg = rig.legs.find((l) => l.s < 0);

  let minKneeClear = Infinity;
  let minPalmInward = Infinity;
  let maxPalmForward = -Infinity;
  let minThumbUpDrive = Infinity;
  let driveSamples = 0;
  const lGrips = [];
  const rGrips = [];
  const lElbX = [];
  const lElbZ = [];
  const rElbX = [];
  const rElbZ = [];
  const lTipX = [];
  const rTipX = [];

  for (let f = 0; f <= 65; f++) {
    animateActor({ actorPlan, facialTrack: null, frame: f, fps, rig, holder, groundAt: () => 0 });
    const invRoot = holder.matrixWorld.clone().invert();
    const invChest = rig.chest.matrixWorld.clone().invert();
    const qInvRoot = holder.quaternion.clone().invert();

    const lT = lLeg.thigh.getWorldPosition(new T.Vector3()).applyMatrix4(invRoot);
    const lK = lLeg.knee.getWorldPosition(new T.Vector3()).applyMatrix4(invRoot);
    const rT = rLeg.thigh.getWorldPosition(new T.Vector3()).applyMatrix4(invRoot);
    const rK = rLeg.knee.getWorldPosition(new T.Vector3()).applyMatrix4(invRoot);

    for (const arm of [lArm, rArm]) {
      const wristR = arm.wrist.getWorldPosition(new T.Vector3()).applyMatrix4(invRoot);
      const midTipR = new T.Vector3(0, -0.096, 0)
        .applyMatrix4(arm.hand.fingers[1].tip.matrixWorld)
        .applyMatrix4(invRoot);
      const d = Math.min(
        pointToSegmentDist(wristR, lT, lK),
        pointToSegmentDist(midTipR, lT, lK),
        pointToSegmentDist(wristR, rT, rK),
        pointToSegmentDist(midTipR, rT, rK),
      );
      minKneeClear = Math.min(minKneeClear, d);
    }

    lGrips.push(rig.hands.left.grip);
    rGrips.push(rig.hands.right.grip);

    // Evaluate straight-ahead sprint planes & hand axes outside the twisted glance beat (f=16..31)
    if (f < 16 || f > 31) {
      const lElbC = lArm.elbow.getWorldPosition(new T.Vector3()).applyMatrix4(invChest);
      const rElbC = rArm.elbow.getWorldPosition(new T.Vector3()).applyMatrix4(invChest);
      lElbX.push(lElbC.x);
      lElbZ.push(lElbC.z);
      rElbX.push(rElbC.x);
      rElbZ.push(rElbC.z);

      const lTipC = new T.Vector3(0, -0.096, 0).applyMatrix4(lArm.hand.fingers[1].tip.matrixWorld).applyMatrix4(invChest);
      const rTipC = new T.Vector3(0, -0.096, 0).applyMatrix4(rArm.hand.fingers[1].tip.matrixWorld).applyMatrix4(invChest);
      lTipX.push(lTipC.x);
      rTipX.push(rTipC.x);

      for (const arm of [lArm, rArm]) {
        const qH = arm.hand.root.getWorldQuaternion(new T.Quaternion()).premultiply(qInvRoot);
        const palm = new T.Vector3(0, 0, -1).applyQuaternion(qH);
        const thumb = new T.Vector3(-arm.s, 0, 0).applyQuaternion(qH);
        minPalmInward = Math.min(minPalmInward, -arm.s * palm.x);
        maxPalmForward = Math.max(maxPalmForward, palm.z);
        if (arm.upper.rotation.x < -0.5) {
          minThumbUpDrive = Math.min(minThumbUpDrive, thumb.y);
          driveSamples++;
        }
      }
    }
  }

  // 1. Lightly curled hands throughout sprint (never stuck at 0 splayed fingers)
  assert.ok(Math.min(...lGrips) >= 0.42 && Math.max(...lGrips) <= 0.72, `left sprint grip out of lightly-curled range: [${Math.min(...lGrips).toFixed(2)}, ${Math.max(...lGrips).toFixed(2)}]`);
  assert.ok(Math.min(...rGrips) >= 0.42 && Math.max(...rGrips) <= 0.72, `right sprint grip out of lightly-curled range: [${Math.min(...rGrips).toFixed(2)}, ${Math.max(...rGrips).toFixed(2)}]`);
  assert.ok(Math.max(...lGrips) - Math.min(...lGrips) > 0.06, 'sprint hands should pulse subtly with drive');

  // 2. Edge-on palms facing inward (no forward "stop sign" palms) and thumb-up on forward drive
  assert.ok(minPalmInward > 0.78, `expected edge-on inward palms throughout sprint (>0.78), got ${minPalmInward.toFixed(3)}`);
  assert.ok(maxPalmForward < 0.30, `sprint palm flashed forward like a stop sign (z=${maxPalmForward.toFixed(3)})`);
  assert.ok(driveSamples >= 10, `expected sufficient forward-drive samples, got ${driveSamples}`);
  assert.ok(minThumbUpDrive > 0.45, `expected thumb-up on forward drive (>0.45), got ${minThumbUpDrive.toFixed(3)}`);

  // 3. Elbows work fore/aft (no swimming scoop) and fingertips stay on their own side of chest midline
  const lElbSpanX = Math.max(...lElbX) - Math.min(...lElbX);
  const lElbSpanZ = Math.max(...lElbZ) - Math.min(...lElbZ);
  const rElbSpanX = Math.max(...rElbX) - Math.min(...rElbX);
  const rElbSpanZ = Math.max(...rElbZ) - Math.min(...rElbZ);
  assert.ok(lElbSpanZ / Math.max(lElbSpanX, 1e-4) > 5.0, `left elbow must pump fore/aft, not swim (spanZ=${lElbSpanZ.toFixed(3)}, spanX=${lElbSpanX.toFixed(3)})`);
  assert.ok(rElbSpanZ / Math.max(rElbSpanX, 1e-4) > 5.0, `right elbow must pump fore/aft, not swim (spanZ=${rElbSpanZ.toFixed(3)}, spanX=${rElbSpanX.toFixed(3)})`);
  assert.ok(Math.min(...lTipX) > 0.04, `left sprint fingertips crossed chest midline: minX=${Math.min(...lTipX).toFixed(3)}`);
  assert.ok(Math.max(...rTipX) < -0.04, `right sprint fingertips crossed chest midline: maxX=${Math.max(...rTipX).toFixed(3)}`);

  // 4. Minimal knee contact across all sprint frames (including frame 0 and over-shoulder twist)
  assert.ok(minKneeClear > 0.23, `sprint hand/fingertip encroached on lifted knee: minDist=${minKneeClear.toFixed(3)}`);

  // 5. Open balancing hands still trigger cleanly in the authored stop
  let minStopGrip = 1;
  for (let f = 73; f <= 84; f++) {
    animateActor({ actorPlan, facialTrack: null, frame: f, fps, rig, holder, groundAt: () => 0 });
    minStopGrip = Math.min(minStopGrip, rig.hands.left.grip, rig.hands.right.grip);
  }
  assert.ok(minStopGrip < 0.20, `expected open balancing hands during stop (<0.20), got ${minStopGrip.toFixed(3)}`);
});

test('deliberate fists and strong open reaches during Run, plus non-Run reach/grip acting, are preserved', (t) => {
  const { rig, holder } = makeDefaultRig();
  t.after(() => dispose(rig.root));

  const actorPlan = {
    actor_id: 'expressive',
    waypoints: [
      {
        frame: 0,
        position: [0, 0, 0],
        facing_deg: 0,
        action: 'Run',
        energy: 1.0,
        speed: 3.5,
        pose_offsets: { left_hand_grip: 0.90, right_arm_reach: 0.90, right_hand_grip: 0.0 },
      },
      {
        frame: 24,
        position: [0, 0, 3.5],
        facing_deg: 0,
        action: 'Run',
        energy: 1.0,
        speed: 3.5,
        pose_offsets: { left_hand_grip: 0.90, right_arm_reach: 0.90, right_hand_grip: 0.0 },
      },
      {
        frame: 48,
        position: [0, 0, 3.5],
        facing_deg: 0,
        action: 'Curious',
        energy: 0.5,
        speed: 0,
        pose_offsets: { left_arm_reach: 0.85, left_hand_grip: 0.0, right_arm_raise: 0.7, right_hand_grip: 0.94 },
      },
      {
        frame: 72,
        position: [0, 0, 3.5],
        facing_deg: 0,
        action: 'Idle',
        energy: 0.4,
        speed: 0,
        pose_offsets: { left_arm_reach: 0.85, left_hand_grip: 0.0, right_arm_raise: 0.7, right_hand_grip: 0.94 },
      },
    ],
  };

  // During Run (f=12): deliberate fist (>0.78) and deliberate strong open reach stay intact
  animateActor({ actorPlan, facialTrack: null, frame: 12, fps: 24, rig, holder, groundAt: () => 0 });
  const rArm = rig.arms.find((a) => a.s < 0);
  assert.ok(rig.hands.left.grip > 0.82, `expected deliberate Run fist preserved (>0.82), got ${rig.hands.left.grip.toFixed(3)}`);
  assert.ok(rig.hands.right.grip < 0.12, `expected deliberate open reach grip preserved (<0.12), got ${rig.hands.right.grip.toFixed(3)}`);
  assert.ok(rArm.upper.rotation.z < -0.50, `expected deliberate right_arm_reach preserved, got ${rArm.upper.rotation.z.toFixed(3)}`);

  // During non-Run acting (f=60 Curious->Idle): bit-identical to baseline poseActor + applyHandGrip
  const wp = sampleActor(actorPlan, 60);
  holder.position.set(wp.position[0], wp.position[1], wp.position[2]);
  holder.rotation.set(0, (wp.facing_deg || 0) * DEG, 0);
  poseActor({ actor: actorPlan, frame: 60, fps: 24, rig, holder, wp, groundAt: () => 0, pose, applyPoseOffsets });
  applyHandGrip(rig, wp.pose_offsets?.left_hand_grip, wp.pose_offsets?.right_hand_grip);
  holder.updateMatrixWorld(true);
  const baseline = captureFullRigState(rig);

  animateActor({ actorPlan, facialTrack: null, frame: 60, fps: 24, rig, holder, groundAt: () => 0 });
  const actual = captureFullRigState(rig);
  assert.equal(maxAbsDiff(baseline, actual), 0, 'non-Run deliberate reach/grip acting must remain bit-identical');
  assert.equal(rig.hands.left.grip, 0, 'non-Run open reach hand grip must stay 0');
  assert.equal(rig.hands.right.grip, 0.94, 'non-Run firm grip must stay 0.94');
});

// ============================================================================
// 2. Authored strong stop: recognition, recoil, catch overshoot, asymmetric windmill
// ============================================================================

for (const leadFoot of ['right', 'left']) {
  test(`authored strong stop (${leadFoot} lead foot) delivers recognition, recoil, edge overshoot, head counteraction, and asymmetric windmilling`, (t) => {
    const { devon, actorPlan, facialTrack, fps } = sprintFixture();
    const { rig, holder } = makeDevonRig(devon);
    t.after(() => dispose(rig.root));

    const stopEvent = {
      plant_frame: 104,
      skid_end_frame: 112,
      catch_frame: 120,
      settle_frame: 136,
      lead_foot: leadFoot,
      intensity: 0.95,
    };
    const actorWithStop = { ...actorPlan, stops: [stopEvent] };
    const lArm = rig.arms.find((a) => a.s > 0);
    const rArm = rig.arms.find((a) => a.s < 0);

    const chestX = new Map();
    const neckX = new Map();
    const lWristLocal = [];
    const rWristLocal = [];
    const lWristY = [];
    const rWristY = [];
    const lWristZ = [];
    const rWristZ = [];
    const lWristRotX = [];
    const rWristRotX = [];
    let minClearance = Infinity;
    let maxLocalStepL = 0;
    let maxLocalStepR = 0;
    let prevL = null;
    let prevR = null;
    let minGripCatch = 1;

    for (let f = 94; f <= 140; f++) {
      animateActor({ actorPlan: actorWithStop, facialTrack, frame: f, fps, rig, holder, groundAt: () => 0 });
      chestX.set(f, rig.chest.rotation.x);
      neckX.set(f, rig.neck.rotation.x);

      const invChest = rig.chest.matrixWorld.clone().invert();
      const lw = lArm.wrist.getWorldPosition(new T.Vector3()).applyMatrix4(invChest);
      const rw = rArm.wrist.getWorldPosition(new T.Vector3()).applyMatrix4(invChest);

      if (f >= 104 && f <= 130) {
        lWristLocal.push(lw.clone());
        rWristLocal.push(rw.clone());
        lWristY.push(lw.y);
        rWristY.push(rw.y);
        lWristZ.push(lw.z);
        rWristZ.push(rw.z);
        lWristRotX.push(lArm.wrist.rotation.x);
        rWristRotX.push(rArm.wrist.rotation.x);
      }

      if (f >= 102 && f <= 120) {
        minGripCatch = Math.min(minGripCatch, rig.hands.left.grip, rig.hands.right.grip);
      }

      if (prevL) {
        maxLocalStepL = Math.max(maxLocalStepL, lw.distanceTo(prevL));
        maxLocalStepR = Math.max(maxLocalStepR, rw.distanceTo(prevR));
      }
      prevL = lw.clone();
      prevR = rw.clone();

      minClearance = Math.min(minClearance, measureMinArmToHeadClearance(rig));

      // No broken elbows or non-finite values
      for (const arm of rig.arms) {
        assert.ok(arm.elbow.rotation.x <= -0.04 && arm.elbow.rotation.x >= -1.86, `elbow.x out of bounds at f=${f}: ${arm.elbow.rotation.x}`);
        assert.ok(Math.abs(arm.elbow.rotation.z) <= 0.36, `broken lateral elbow.z at f=${f}: ${arm.elbow.rotation.z}`);
        for (const v of [
          arm.upper.rotation.x, arm.upper.rotation.y, arm.upper.rotation.z,
          arm.elbow.rotation.x, arm.elbow.rotation.y, arm.elbow.rotation.z,
          arm.wrist.rotation.x, arm.wrist.rotation.y, arm.wrist.rotation.z,
        ]) {
          assert.ok(Number.isFinite(v), `non-finite arm rotation at f=${f}`);
        }
      }
    }

    // 1. Pre-plant danger recognition: head pitches down to register edge before plant
    assert.ok(neckX.get(102) > neckX.get(97) + 0.12, `expected pre-plant head danger check: f97=${neckX.get(97).toFixed(3)}, f102=${neckX.get(102).toFixed(3)}`);

    // 2. Heel-plant recoil: chest visibly recoils backward behind vertical
    const recoilMinChestX = Math.min(chestX.get(104), chestX.get(105), chestX.get(106), chestX.get(107));
    assert.ok(recoilMinChestX < -0.10, `expected backward chest recoil at heel plant (<-0.10 rad), got ${recoilMinChestX.toFixed(3)}`);

    // 3. Forward overshoot over near edge at catch_frame (120)
    const catchChestX = chestX.get(120);
    assert.ok(catchChestX > 0.42, `expected visible forward chest overshoot at catch (>0.42 rad), got ${catchChestX.toFixed(3)}`);
    assert.ok(catchChestX - recoilMinChestX > 0.58, `expected strong recoil-to-overshoot whip (>0.58 rad), got ${(catchChestX - recoilMinChestX).toFixed(3)}`);

    // 4. Head counteraction: neck counter-pitches upward during forward catch tip vs heel recoil & settle
    assert.ok(neckX.get(120) < neckX.get(106) - 0.20, `head should counter-pitch upward at catch vs recoil: f120=${neckX.get(120).toFixed(3)}, f106=${neckX.get(106).toFixed(3)}`);
    assert.ok(neckX.get(120) < neckX.get(136) - 0.20, `head should counter-pitch upward at catch vs settled peer: f120=${neckX.get(120).toFixed(3)}, f136=${neckX.get(136).toFixed(3)}`);

    // 5. Readable dramatic windmill arcs (both vertical and fore-aft sweep in chest space)
    const lSpanY = Math.max(...lWristY) - Math.min(...lWristY);
    const rSpanY = Math.max(...rWristY) - Math.min(...rWristY);
    const lSpanZ = Math.max(...lWristZ) - Math.min(...lWristZ);
    const rSpanZ = Math.max(...rWristZ) - Math.min(...rWristZ);
    assert.ok(lSpanY > 0.65 && rSpanY > 0.65, `expected readable vertical windmill arcs (>0.65u), got L=${lSpanY.toFixed(3)}, R=${rSpanY.toFixed(3)}`);
    assert.ok(lSpanZ > 0.70 && rSpanZ > 0.70, `expected readable fore-aft windmill arcs (>0.70u), got L=${lSpanZ.toFixed(3)}, R=${rSpanZ.toFixed(3)}`);

    // 6. Asymmetric, NOT overly synchronized swings (neither in-phase twins nor identical mirror cycles)
    const corrY = pearsonCorr(lWristY, rWristY);
    const corrZ = pearsonCorr(lWristZ, rWristZ);
    assert.ok(corrY < 0.55 && corrZ < 0.55, `left/right windmill swings too synchronized in-phase (rY=${corrY.toFixed(3)}, rZ=${corrZ.toFixed(3)})`);
    assert.ok(Math.abs(corrY) < 0.70, `left/right vertical swings locked in metronome phase (|rY|=${Math.abs(corrY).toFixed(3)})`);
    const peakYIdxL = lWristY.indexOf(Math.max(...lWristY));
    const peakYIdxR = rWristY.indexOf(Math.max(...rWristY));
    assert.ok(Math.abs(peakYIdxL - peakYIdxR) >= 4, `expected staggered vertical arm peaks, got idx L=${peakYIdxL}, R=${peakYIdxR}`);

    // 7. Wrist follow-through actively articulates during windmill and hands splay open for balance
    const wristSpanL = Math.max(...lWristRotX) - Math.min(...lWristRotX);
    const wristSpanR = Math.max(...rWristRotX) - Math.min(...rWristRotX);
    assert.ok(wristSpanL > 0.28 && wristSpanR > 0.28, `expected active wrist follow-through (>0.28 rad), got L=${wristSpanL.toFixed(3)}, R=${wristSpanR.toFixed(3)}`);
    assert.ok(minGripCatch < 0.22, `expected splayed-open balance hands during stop (<0.22), got ${minGripCatch.toFixed(3)}`);

    // 8. Smooth continuity (no crazy spins or single-frame snaps) and strict head/face clearance
    assert.ok(maxLocalStepL < 0.42 && maxLocalStepR < 0.42, `wrist step per frame too large (crazy spin/snap): L=${maxLocalStepL.toFixed(3)}, R=${maxLocalStepR.toFixed(3)}`);
    assert.ok(minClearance > 0.75 * rig.headSize, `arm encroached on head/face during stop: minClear=${minClearance.toFixed(3)}`);
  });
}

// ============================================================================
// 3. Facial gaze preservation & lower-body/hips isolation
// ============================================================================

test('stop preserves requested facial gaze morphs/eyes and never mutates hips or legs', (t) => {
  const { devon, actorPlan, facialTrack, fps } = sprintFixture();
  const { rig, holder } = makeDevonRig(devon);
  t.after(() => dispose(rig.root));

  const stopEvent = {
    plant_frame: 104,
    skid_end_frame: 112,
    catch_frame: 120,
    settle_frame: 136,
    lead_foot: 'right',
    intensity: 0.95,
  };
  const actorWithStop = { ...actorPlan, stops: [stopEvent] };

  // A. Verify applyUpperBodyPerformance itself never mutates rig.hips or rig.legs
  for (const f of [100, 104, 112, 120, 128]) {
    const wp = sampleActor(actorWithStop, f);
    holder.position.set(wp.position[0], wp.position[1], wp.position[2]);
    holder.rotation.set(0, (wp.facing_deg || 0) * DEG, 0);
    const poseInfo = poseActor({
      actor: actorWithStop, frame: f, fps, rig, holder, wp, groundAt: () => 0, pose, applyPoseOffsets,
    });

    const hipsBefore = [...rig.hips.position.toArray(), ...rig.hips.quaternion.toArray()];
    const legsBefore = rig.legs.flatMap((l) => [
      ...l.thigh.quaternion.toArray(),
      ...l.knee.quaternion.toArray(),
      ...l.ankle.quaternion.toArray(),
    ]);

    applyUpperBodyPerformance({ rig, actorPlan: actorWithStop, wp, poseInfo, frame: f, fps });

    const hipsAfter = [...rig.hips.position.toArray(), ...rig.hips.quaternion.toArray()];
    const legsAfter = rig.legs.flatMap((l) => [
      ...l.thigh.quaternion.toArray(),
      ...l.knee.quaternion.toArray(),
      ...l.ankle.quaternion.toArray(),
    ]);

    assert.equal(maxAbsDiff(hipsBefore, hipsAfter), 0, `upper-body layer must not touch hips at f=${f}`);
    assert.equal(maxAbsDiff(legsBefore, legsAfter), 0, `upper-body layer must not touch legs at f=${f}`);
  }

  // B. Verify facial performance eyes & portrait morphs are faithfully preserved across the stop
  const customGazeTrack = {
    character_id: devon.id,
    fps,
    beats: [
      { frame: 96, easing: 'linear', expression: { eyeLookDownLeft: 0.65, eyeLookDownRight: 0.65, eyeWideLeft: 0.55, eyeWideRight: 0.55 } },
      { frame: 120, easing: 'linear', expression: { eyeLookDownLeft: 0.80, eyeLookDownRight: 0.80, eyeLookOutLeft: 0.42, eyeLookInRight: 0.42, eyeWideLeft: 0.70, eyeWideRight: 0.70 } },
      { frame: 136, easing: 'hold', expression: { eyeLookDownLeft: 0.75, eyeLookDownRight: 0.75 } },
    ],
  };

  for (const f of [104, 112, 120, 128]) {
    animateActor({ actorPlan, facialTrack: customGazeTrack, frame: f, fps, rig, holder, groundAt: () => 0 });
    const baseEyes = rig.eyes.flatMap((e) => [e.rotation.x, e.rotation.y, e.rotation.z]);
    const baseHeadFwd = rig.head.getWorldDirection(new T.Vector3());

    animateActor({ actorPlan: actorWithStop, facialTrack: customGazeTrack, frame: f, fps, rig, holder, groundAt: () => 0 });
    const stopEyes = rig.eyes.flatMap((e) => [e.rotation.x, e.rotation.y, e.rotation.z]);
    const stopHeadFwd = rig.head.getWorldDirection(new T.Vector3());

    // Eye socket gaze rotations match requested facial track tightly
    assert.ok(maxAbsDiff(baseEyes, stopEyes) < 0.02, `facial gaze eyes diverged at f=${f}: diff=${maxAbsDiff(baseEyes, stopEyes).toFixed(4)}`);

    // World head yaw stays within 12 deg of requested direction thanks to neck counter-yaw
    const yawDiffDeg = Math.abs(Math.atan2(stopHeadFwd.x, stopHeadFwd.z) - Math.atan2(baseHeadFwd.x, baseHeadFwd.z)) * 180 / Math.PI;
    assert.ok(yawDiffDeg < 12, `world head yaw drifted too far from gaze at f=${f}: ${yawDiffDeg.toFixed(1)} deg`);
  }
});

// ============================================================================
// 4. Bit-exact seek-determinism (out-of-order scrubbing)
// ============================================================================

test('random-access and out-of-order frame evaluation is bit-identical to sequential playback', (t) => {
  const { devon, actorPlan, facialTrack, fps } = sprintFixture();
  const { rig, holder } = makeDevonRig(devon);
  t.after(() => dispose(rig.root));

  const actorWithStop = {
    ...actorPlan,
    stops: [{
      plant_frame: 104,
      skid_end_frame: 112,
      catch_frame: 120,
      settle_frame: 136,
      lead_foot: 'left',
      intensity: 0.9,
    }],
  };

  const sampleFrames = [0, 12, 27, 46, 55, 72, 97, 100, 104, 108, 112, 116, 120, 126, 132, 136, 150, 174, 191];
  const sequential = new Map();
  for (let f = 0; f <= 191; f++) {
    animateActor({ actorPlan: actorWithStop, facialTrack, frame: f, fps, rig, holder, groundAt: () => 0 });
    if (sampleFrames.includes(f)) {
      sequential.set(f, captureFullRigState(rig));
    }
  }

  // Scrub in scrambled / reversed / repeated order
  const scrambled = [120, 55, 191, 104, 0, 136, 112, 27, 108, 97, 174, 126, 46, 116, 12, 132, 72, 100, 150, 120, 104];
  for (const f of scrambled) {
    animateActor({ actorPlan: actorWithStop, facialTrack, frame: f, fps, rig, holder, groundAt: () => 0 });
    const actual = captureFullRigState(rig);
    const diff = maxAbsDiff(sequential.get(f), actual);
    assert.equal(diff, 0, `seek non-determinism detected at f=${f}: maxDiff=${diff}`);
  }
});

// ============================================================================
// 5. Normal scenes without stops or Run are completely unaffected
// ============================================================================

test('normal non-Run scenes without explicit stops are bit-identical to baseline poseActor + applyHandGrip', (t) => {
  const { rig, holder } = makeDefaultRig();
  t.after(() => dispose(rig.root));

  const normalActor = {
    actor_id: 'milo',
    waypoints: [
      { frame: 0, position: [0, 0, 0], facing_deg: 0, action: 'Walk', energy: 0.6, speed: 1.0, pose_offsets: { torso_lean_deg: 5, left_arm_raise: 0.25, left_hand_grip: 0.4 } },
      { frame: 24, position: [0, 0, 2.2], facing_deg: 20, action: 'Idle', energy: 0.5, speed: 0.0, pose_offsets: { head_yaw_deg: -18, right_arm_raise: 0.5, right_elbow_bend: 0.6, right_hand_grip: 0.7 } },
      { frame: 48, position: [0, 0, 2.2], facing_deg: -30, action: 'Wave', energy: 0.7, speed: 1.0, pose_offsets: { head_tilt_deg: 8 } },
      { frame: 72, position: [0, 0, 2.2], facing_deg: 0, action: 'Gasp', energy: 0.8, speed: 1.0, pose_offsets: { crouch: 0.2 } },
    ],
  };

  for (const f of [0, 8, 16, 24, 36, 48, 60, 72]) {
    // Baseline without upper-body layer
    const wp = sampleActor(normalActor, f);
    holder.position.set(wp.position[0], wp.position[1], wp.position[2]);
    holder.rotation.set(0, (wp.facing_deg || 0) * DEG, 0);
    poseActor({ actor: normalActor, frame: f, fps: 24, rig, holder, wp, groundAt: () => 0, pose, applyPoseOffsets });
    applyHandGrip(rig, wp.pose_offsets?.left_hand_grip, wp.pose_offsets?.right_hand_grip);
    holder.updateMatrixWorld(true);
    const baseline = captureFullRigState(rig);

    // Full animateActor
    animateActor({ actorPlan: normalActor, facialTrack: null, frame: f, fps: 24, rig, holder, groundAt: () => 0 });
    const actual = captureFullRigState(rig);
    assert.equal(maxAbsDiff(baseline, actual), 0, `normal non-Run scene was altered at f=${f}`);
  }
});

// ============================================================================
// 6. Bounded overrides under extreme conflicting offsets, FPS invariance, & edge cases
// ============================================================================

test('extreme conflicting impact pose_offsets remain bounded, safe, and face-cleared', (t) => {
  const { rig, holder } = makeDefaultRig();
  t.after(() => dispose(rig.root));

  const extremeActor = {
    actor_id: 'stress',
    waypoints: [
      { frame: 0, position: [0, 0, 0], facing_deg: 0, action: 'Run', energy: 1.2, speed: 4.5 },
      {
        frame: 24,
        position: [0, 0, 4.0],
        facing_deg: 0,
        action: 'Run',
        energy: 1.1,
        speed: 1.5,
        pose_offsets: {
          torso_lean_deg: 55,
          torso_twist_deg: 60,
          head_pitch_deg: 45,
          left_arm_raise: 1.8,
          right_arm_raise: 1.8,
          left_elbow_bend: 2.0,
          right_elbow_bend: 2.0,
        },
      },
      { frame: 48, position: [0, 0, 4.5], facing_deg: 0, action: 'Idle', energy: 0.4, speed: 0 },
    ],
    stops: [{
      plant_frame: 22,
      skid_end_frame: 30,
      catch_frame: 36,
      settle_frame: 48,
      lead_foot: 'right',
      intensity: 1.0,
    }],
  };

  for (let f = 14; f <= 48; f++) {
    animateActor({ actorPlan: extremeActor, facialTrack: null, frame: f, fps: 24, rig, holder, groundAt: () => 0 });
    if (f >= 18 && f <= 44) {
      assert.ok(rig.chest.rotation.x >= -0.45 && rig.chest.rotation.x <= 0.74, `chest.x exceeded bound during stop at f=${f}: ${rig.chest.rotation.x}`);
      assert.ok(rig.neck.rotation.x >= -0.64 && rig.neck.rotation.x <= 0.74, `neck.x exceeded bound during stop at f=${f}: ${rig.neck.rotation.x}`);
    }
    for (const arm of rig.arms) {
      assert.ok(arm.elbow.rotation.x <= -0.04 && arm.elbow.rotation.x >= -1.86, `elbow.x broke under extreme offsets at f=${f}`);
    }
    const clr = measureMinArmToHeadClearance(rig);
    assert.ok(clr > 0.68 * rig.headSize, `extreme offset arm clipped head at f=${f}: clr=${clr.toFixed(3)}`);
  }
});

test('stop normalization handles edge cases and FPS scaling stays consistent', (t) => {
  // Invalid/zero-intensity/reversed stops are cleanly ignored without mutating input
  const raw = [
    null,
    { plant_frame: 20, skid_end_frame: 10, catch_frame: 30, settle_frame: 40, intensity: 1 },
    { plant_frame: 10, skid_end_frame: 18, catch_frame: 24, settle_frame: 36, intensity: 0 },
    { plant_frame: 50, skid_end_frame: 58, catch_frame: 66, settle_frame: 80, lead_foot: 'LEFT', intensity: 0.8 },
    { plant_frame: 12, skid_end_frame: 20, catch_frame: 28, settle_frame: 42, lead_foot: 'right', intensity: 0.6 },
  ];
  const norm = normalizeStopEvents(raw, 24);
  assert.equal(norm.length, 2);
  assert.equal(norm[0].plant_frame, 12);
  assert.equal(norm[0].lead_foot, 'right');
  assert.equal(norm[1].plant_frame, 50);
  assert.equal(norm[1].lead_foot, 'left');
  assert.equal(raw[3].plant_frame, 50, 'caller stops array must not be mutated');

  // FPS invariance: 24fps at frame F vs 48fps at frame 2*F produce closely matching stop poses
  const { rig: rig24, holder: holder24 } = makeDefaultRig();
  const { rig: rig48, holder: holder48 } = makeDefaultRig();
  t.after(() => {
    dispose(rig24.root);
    dispose(rig48.root);
  });

  const makeActor = (scale) => ({
    actor_id: 'fps-test',
    waypoints: [
      { frame: 0, position: [0, 0, 0], facing_deg: 0, action: 'Run', energy: 1.0, speed: 4.0 },
      { frame: 24 * scale, position: [0, 0, 3.8], facing_deg: 0, action: 'Run', energy: 0.9, speed: 1.2 },
      { frame: 36 * scale, position: [0, 0, 4.4], facing_deg: 0, action: 'Idle', energy: 0.4, speed: 0 },
      { frame: 52 * scale, position: [0, 0, 4.4], facing_deg: 0, action: 'Idle', energy: 0.4, speed: 0 },
    ],
    stops: [{
      plant_frame: 24 * scale,
      skid_end_frame: 30 * scale,
      catch_frame: 36 * scale,
      settle_frame: 50 * scale,
      lead_foot: 'right',
      intensity: 0.9,
    }],
  });

  const a24 = makeActor(1);
  const a48 = makeActor(2);
  for (const f24 of [24, 28, 30, 36, 42, 50]) {
    animateActor({ actorPlan: a24, facialTrack: null, frame: f24, fps: 24, rig: rig24, holder: holder24, groundAt: () => 0 });
    animateActor({ actorPlan: a48, facialTrack: null, frame: f24 * 2, fps: 48, rig: rig48, holder: holder48, groundAt: () => 0 });
    assert.ok(Math.abs(rig24.chest.rotation.x - rig48.chest.rotation.x) < 0.02, `chest.x FPS mismatch at f=${f24}`);
    assert.ok(Math.abs(rig24.neck.rotation.x - rig48.neck.rotation.x) < 0.02, `neck.x FPS mismatch at f=${f24}`);
    for (let i = 0; i < 2; i++) {
      assert.ok(Math.abs(rig24.arms[i].upper.rotation.x - rig48.arms[i].upper.rotation.x) < 0.03, `upper.x FPS mismatch at f=${f24}`);
      assert.ok(Math.abs(rig24.arms[i].elbow.rotation.x - rig48.arms[i].elbow.rotation.x) < 0.03, `elbow.x FPS mismatch at f=${f24}`);
    }
  }
});
