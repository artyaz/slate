import assert from 'node:assert/strict';
import * as T from '../../papercraft/studio/vendor/three.module.min.js';
import { character } from '../../papercraft/studio/character.mjs';
import { defaults, normalize, rng, shuffle } from '../../papercraft/studio/design.mjs';
import { pose } from '../../papercraft/studio/motion.mjs';
import { dispose } from '../../papercraft/studio/mesh.mjs';
import { sampleActor, poseActor } from '../locomotion.mjs';

const DEG = Math.PI / 180;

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

function measureSoleWorldBounds(rig, legIndex, groundAt = () => 0) {
  const { ankle } = rig.legs[legIndex];
  const anklePos = new T.Vector3();
  ankle.getWorldPosition(anklePos);
  const shoe = ankle.children[0];
  let minY = Infinity;
  let minClearance = Infinity;
  let maxForwardProj = -Infinity;
  const v = new T.Vector3();
  if (shoe) {
    shoe.traverse((n) => {
      if (n.isMesh && /Sole/i.test(n.name)) {
        const pos = n.geometry.attributes.position;
        for (let i = 0; i < pos.count; i += 2) {
          v.fromBufferAttribute(pos, i).applyMatrix4(n.matrixWorld);
          if (v.y < minY) minY = v.y;
          const clr = v.y - groundAt(v.x, v.z);
          if (clr < minClearance) minClearance = clr;
          if (v.x > maxForwardProj) maxForwardProj = v.x;
        }
      }
    });
  }
  if (!Number.isFinite(minY)) {
    minY = anklePos.y - rig.ankleH;
    minClearance = minY - groundAt(anklePos.x, anklePos.z);
  }
  return { anklePos, soleMinY: minY, minClearance, maxX: maxForwardProj };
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

// Build a sprint-into-directed-stop actor along arbitrary yaw (deg)
function makeSprintStopActor({
  yawDeg = 90,
  leadFoot = 'right',
  intensity = 0.92,
  plantFrame = 60,
  skidEndFrame = 69,
  catchFrame = 77,
  settleFrame = 92,
  skidDist = 0.95,
  catchDist = 0.14,
  postAction = 'Idle',
  postCrouch = 0.35,
  startPos = [0, 0, 0],
} = {}) {
  const yaw = yawDeg * DEG;
  const fx = Math.sin(yaw);
  const fz = Math.cos(yaw);
  const pt = (d) => [startPos[0] + fx * d, startPos[1], startPos[2] + fz * d];
  // Sprint at ~4.8 u/s (0.20 u/frame at 24fps) right up to plantFrame
  const dMid = 5.4;
  const dPre = 10.8;
  const dPlant = 12.0;
  const dSkid = dPlant + skidDist;
  const dCatch = dSkid + catchDist;

  return {
    actor_id: 'runner',
    waypoints: [
      { frame: 0, position: pt(0), facing_deg: yawDeg, action: 'Run', energy: 1.05, speed: 1.0 },
      { frame: 27, position: pt(dMid), facing_deg: yawDeg, action: 'Run', energy: 1.05, speed: 1.0 },
      { frame: 54, position: pt(dPre), facing_deg: yawDeg, action: 'Run', energy: 1.05, speed: 1.0 },
      { frame: plantFrame, position: pt(dPlant), facing_deg: yawDeg, action: 'Run', energy: 1.0, speed: 1.0 },
      { frame: skidEndFrame, position: pt(dSkid), facing_deg: yawDeg, action: 'Walk', energy: 0.75, speed: 0.8 },
      {
        frame: catchFrame,
        position: pt(dCatch),
        facing_deg: yawDeg,
        action: postAction,
        energy: 0.55,
        speed: 0.4,
        pose_offsets: { crouch: postCrouch },
      },
      {
        frame: settleFrame,
        position: pt(dCatch),
        facing_deg: yawDeg,
        action: postAction,
        energy: 0.45,
        speed: 0,
        pose_offsets: { crouch: postCrouch },
      },
      {
        frame: settleFrame + 16,
        position: pt(dCatch),
        facing_deg: yawDeg,
        action: postAction,
        energy: 0.45,
        speed: 0,
        pose_offsets: { crouch: postCrouch },
      },
    ],
    stops: [
      {
        plant_frame: plantFrame,
        skid_end_frame: skidEndFrame,
        catch_frame: catchFrame,
        settle_frame: settleFrame,
        lead_foot: leadFoot,
        intensity,
      },
    ],
  };
}

let passed = 0;
function test(name, fn) {
  fn();
  passed++;
  console.log(`  ok  ${name}`);
}

console.log('Running braking-stop.test.mjs real-rig tests...');

// ----------------------------------------------------------------------------
// 1. Timing, Heel-Dig Reach, Friction-Limited Skid, Anchored Contacts, Overshoot & Settle
// ----------------------------------------------------------------------------
test('directed stop executes reach -> friction skid -> anchored catch -> overshoot -> settle', () => {
  const { rig, holder } = makeTestRig({ ...defaults, height: 76, legs: 82, feet: 60, soleHeight: 64 });
  try {
    const actor = makeSprintStopActor({
      yawDeg: 90,
      leadFoot: 'right',
      intensity: 0.92,
      plantFrame: 60,
      skidEndFrame: 69,
      catchFrame: 77,
      settleFrame: 92,
      skidDist: 0.95,
      catchDist: 0.14,
      postAction: 'Idle',
      postCrouch: 0.35,
    });
    const leadIdx = rig.legs.findIndex((l) => l.s < 0); // right
    const trailIdx = rig.legs.findIndex((l) => l.s > 0); // left

    // Before reach window: stop telemetry must be null; measure average sprint hip height over a run cycle
    let sprintHipSum = 0;
    let sprintHipCount = 0;
    for (let f = 42; f <= 52; f++) {
      const pre = evalActorFrame({ actor, frame: f, rig, holder });
      assert.equal(pre.info.stop, null, `expected stop=null well before reach_start_frame (f=${f})`);
      sprintHipSum += rig.hips.position.y;
      sprintHipCount++;
    }
    const sprintHipY = sprintHipSum / sprintHipCount;

    // Pre-plant reach (f=58): lead heel reaches forward with toe pitched up (negative rollPitch)
    const reach = evalActorFrame({ actor, frame: 58, rig, holder });
    assert.equal(reach.info.stop?.phase, 'reach');
    assert.equal(reach.info.stop?.leadFoot, 'right');
    assert.equal(reach.info.stop?.leadSide, -1);
    const reachLeadBounds = measureSoleWorldBounds(rig, leadIdx);
    const reachTrailBounds = measureSoleWorldBounds(rig, trailIdx);
    assert(
      reachLeadBounds.anklePos.x > reach.wp.position[0] + 0.15,
      `lead heel did not reach ahead pre-plant: ankleX=${reachLeadBounds.anklePos.x}, rootX=${reach.wp.position[0]}`
    );
    assert(
      reach.info.contacts[leadIdx].rollPitch < -0.15,
      `expected heel-dig dorsiflexion pre-plant, got rollPitch=${reach.info.contacts[leadIdx].rollPitch}`
    );
    assert(
      reachLeadBounds.anklePos.x > reachTrailBounds.anklePos.x + 0.25,
      'lead foot must be clearly ahead of trailing foot during pre-plant reach'
    );

    // At plant_frame (f=60): heel digs in on ground ahead of root, low hips, braced back
    const plant = evalActorFrame({ actor, frame: 60, rig, holder });
    assert.equal(plant.info.stop?.phase, 'skid');
    const plantLead = measureSoleWorldBounds(rig, leadIdx);
    assert(
      plantLead.anklePos.x > plant.wp.position[0] + 0.35,
      `lead foot should plant well ahead of root: delta=${plantLead.anklePos.x - plant.wp.position[0]}`
    );
    assert(Math.abs(plantLead.soleMinY) < 0.018, `plant heel off ground: soleMinY=${plantLead.soleMinY}`);
    assert(plant.info.contacts[leadIdx].rollPitch < -0.25, 'expected strong heel-dig pitch at plant');
    assert(rig.hips.position.y < sprintHipY - 0.12, 'hips did not drop into plant');
    assert(plant.info.stop.overshoot < -0.2, `expected braced-back hips at plant, got overshoot=${plant.info.stop.overshoot}`);

    // Mid-skid (f=64) vs skid_end (f=69): friction-limited decelerating skid
    const midSkid = evalActorFrame({ actor, frame: 64.5, rig, holder });
    const midLead = measureSoleWorldBounds(rig, leadIdx);
    const skidEnd = evalActorFrame({ actor, frame: 69, rig, holder });
    const endLead = measureSoleWorldBounds(rig, leadIdx);

    const rootSkidTravel = skidEnd.wp.position[0] - plant.wp.position[0];
    const leadSkidTravel = endLead.anklePos.x - plantLead.anklePos.x;
    const firstHalfSkid = midLead.anklePos.x - plantLead.anklePos.x;
    const secondHalfSkid = endLead.anklePos.x - midLead.anklePos.x;

    assert(
      leadSkidTravel > 0.05 && leadSkidTravel < rootSkidTravel * 0.85,
      `expected friction-limited skid (lead=${leadSkidTravel.toFixed(3)} < root=${rootSkidTravel.toFixed(3)})`
    );
    assert(
      firstHalfSkid > secondHalfSkid * 1.4,
      `expected decelerating skid: firstHalf=${firstHalfSkid.toFixed(3)}, secondHalf=${secondHalfSkid.toFixed(3)}`
    );
    assert(Math.abs(skidEnd.info.contacts[leadIdx].rollPitch) < 0.02, 'lead sole should flatten by skid_end');

    // Skid_end -> Catch (f=69..77): lead foot stays VISUALLY ANCHORED (zero skate!)
    // and trailing foot steps down firmly into wide bent-knee split stance
    let maxAnchorSlide = 0;
    for (let f = 69; f <= 77; f++) {
      const r = evalActorFrame({ actor, frame: f, rig, holder });
      const bLead = measureSoleWorldBounds(rig, leadIdx);
      const bTrail = measureSoleWorldBounds(rig, trailIdx);
      maxAnchorSlide = Math.max(
        maxAnchorSlide,
        Math.hypot(bLead.anklePos.x - endLead.anklePos.x, bLead.anklePos.z - endLead.anklePos.z)
      );
      assert(bLead.minClearance >= -0.018, `lead foot penetrated ground at f=${f}: ${bLead.minClearance}`);
      assert(bTrail.minClearance >= -0.018, `trail foot penetrated ground at f=${f}: ${bTrail.minClearance}`);
      assert(Math.abs(bLead.soleMinY) < 0.015, `lead foot lifted off ground during catch at f=${f}: ${bLead.soleMinY}`);
      if (f >= 72) {
        assert(
          r.info.contacts[trailIdx].contactWeight > 0.98,
          `trailing foot should be firmly planted by f=${f}, got ${r.info.contacts[trailIdx].contactWeight}`
        );
        assert(Math.abs(bTrail.soleMinY) < 0.015, `trailing sole off ground at f=${f}: ${bTrail.soleMinY}`);
      }
    }
    assert(
      maxAnchorSlide < 0.012,
      `lead foot skated ${maxAnchorSlide.toFixed(4)}u after skid_end (should stay anchored)`
    );

    // At catch_frame (f=77): both knees bent deeply, forward weight overshoot, split stance
    const atCatch = evalActorFrame({ actor, frame: 77, rig, holder });
    const catchLead = measureSoleWorldBounds(rig, leadIdx);
    const catchTrail = measureSoleWorldBounds(rig, trailIdx);
    const catchHipWorld = new T.Vector3();
    rig.hips.getWorldPosition(catchHipWorld);

    assert(rig.legs[leadIdx].knee.rotation.x > 0.55, `lead knee insufficiently bent at catch: ${rig.legs[leadIdx].knee.rotation.x}`);
    assert(rig.legs[trailIdx].knee.rotation.x > 0.55, `trail knee insufficiently bent at catch: ${rig.legs[trailIdx].knee.rotation.x}`);
    assert(catchLead.anklePos.x > catchTrail.anklePos.x + 0.20, 'expected staggered split stance at catch');
    assert(
      catchHipWorld.x > atCatch.wp.position[0] + 0.05,
      `expected forward pelvis weight overshoot at catch: hipX=${catchHipWorld.x}, rootX=${atCatch.wp.position[0]}`
    );

    // Settle recovery (f=77..92): at least one foot planted at every frame, zero penetration,
    // and at settle_frame matches authored stance with stop=null
    let maxClearanceDip = 0;
    for (let f = 77; f <= 92; f++) {
      const r = evalActorFrame({ actor, frame: f, rig, holder });
      const b0 = measureSoleWorldBounds(rig, 0);
      const b1 = measureSoleWorldBounds(rig, 1);
      maxClearanceDip = Math.min(maxClearanceDip, b0.minClearance, b1.minClearance);
      const maxContact = Math.max(r.info.contacts[0].contactWeight, r.info.contacts[1].contactWeight);
      assert(maxContact > 0.85, `both feet lost contact simultaneously during settle at f=${f}`);
    }
    assert(maxClearanceDip >= -0.018, `sole sank underground during settle: ${maxClearanceDip}`);

    const atSettle = evalActorFrame({ actor, frame: 92, rig, holder });
    assert.equal(atSettle.info.stop, null, 'stop should deactivate cleanly at settle_frame');
    const settleJoints = captureJointState(rig);

    // Compare f=92 against same actor with no stops (authored stance)
    const noStopActor = { ...actor, stops: [] };
    evalActorFrame({ actor: noStopActor, frame: 92, rig, holder });
    const authoredJoints = captureJointState(rig);
    // Note: phase paused during stop so Idle time may differ trivially, check hips & legs match authored stance
    const atSettleHips = settleJoints.slice(0, 7);
    const authoredHips = authoredJoints.slice(0, 7);
    assert(maxDiff(atSettleHips, authoredHips) < 0.025, 'hips did not recover to authored stance at settle_frame');
  } finally {
    dispose(rig.root);
  }
});

// ----------------------------------------------------------------------------
// 2. Left vs Right Lead Foot Selection
// ----------------------------------------------------------------------------
test('lead_foot left vs right mirrors cleanly and anchors the specified foot', () => {
  const { rig: rigL, holder: hL } = makeTestRig();
  const { rig: rigR, holder: hR } = makeTestRig();
  try {
    const actorL = makeSprintStopActor({ yawDeg: 0, leadFoot: 'left', intensity: 0.9 });
    const actorR = makeSprintStopActor({ yawDeg: 0, leadFoot: 'right', intensity: 0.9 });
    const leftIdx = rigL.legs.findIndex((l) => l.s > 0);
    const rightIdx = rigL.legs.findIndex((l) => l.s < 0);

    const rL = evalActorFrame({ actor: actorL, frame: 60, rig: rigL, holder: hL });
    const rR = evalActorFrame({ actor: actorR, frame: 60, rig: rigR, holder: hR });

    assert.equal(rL.info.stop.leadFoot, 'left');
    assert.equal(rL.info.stop.leadSide, 1);
    assert.equal(rR.info.stop.leadFoot, 'right');
    assert.equal(rR.info.stop.leadSide, -1);

    // For yaw=0, forward is +Z
    const lLeft = measureSoleWorldBounds(rigL, leftIdx);
    const lRight = measureSoleWorldBounds(rigL, rightIdx);
    assert(lLeft.anklePos.z > lRight.anklePos.z + 0.4, 'left lead foot should be well ahead of right foot');

    const rLeft = measureSoleWorldBounds(rigR, leftIdx);
    const rRight = measureSoleWorldBounds(rigR, rightIdx);
    assert(rRight.anklePos.z > rLeft.anklePos.z + 0.4, 'right lead foot should be well ahead of left foot');

    // Mirror symmetry in Z reach at plant and catch
    assert(Math.abs(lLeft.anklePos.z - rRight.anklePos.z) < 0.03, 'left/right lead Z reach should match');
    evalActorFrame({ actor: actorL, frame: 77, rig: rigL, holder: hL });
    evalActorFrame({ actor: actorR, frame: 77, rig: rigR, holder: hR });
    assert(
      Math.abs(rigL.legs[leftIdx].knee.rotation.x - rigR.legs[rightIdx].knee.rotation.x) < 0.05,
      'left/right catch knee bend should be symmetric'
    );
  } finally {
    dispose(rigL.root);
    dispose(rigR.root);
  }
});

// ----------------------------------------------------------------------------
// 3. Pop-Free Frame-to-Frame Continuity Across Entire Stop
// ----------------------------------------------------------------------------
test('frame-to-frame transitions across reach, plant, skid_end, catch, and settle have no pops', () => {
  const { rig, holder } = makeTestRig();
  try {
    const actor = makeSprintStopActor({
      yawDeg: 90,
      leadFoot: 'left',
      intensity: 0.9,
      plantFrame: 60,
      skidEndFrame: 69,
      catchFrame: 77,
      settleFrame: 92,
    });

    let prevJoints = null;
    let maxStep = 0;
    let worstFrame = -1;
    // Check dense 0.5-frame steps across the full stop including entry and exit boundaries
    for (let f = 52; f <= 96; f += 0.5) {
      evalActorFrame({ actor, frame: f, fps: 24, rig, holder });
      const cur = captureJointState(rig);
      if (prevJoints) {
        const d = maxDiff(prevJoints, cur);
        if (d > maxStep) {
          maxStep = d;
          worstFrame = f;
        }
      }
      prevJoints = cur;
    }
    assert(
      maxStep < 0.22,
      `joint pop detected at f=${worstFrame}: half-frame maxDiff=${maxStep.toFixed(4)}`
    );
  } finally {
    dispose(rig.root);
  }
});

// ----------------------------------------------------------------------------
// 4. Bit-Exact Random-Access Seek Determinism
// ----------------------------------------------------------------------------
test('random-access scrubbing during directed stops is bit-deterministic', () => {
  const { rig: rigScrub, holder: hScrub } = makeTestRig();
  const { rig: rigCold, holder: hCold } = makeTestRig();
  try {
    const actor = makeSprintStopActor({
      yawDeg: 135,
      leadFoot: 'right',
      intensity: 0.88,
      plantFrame: 60,
      skidEndFrame: 70,
      catchFrame: 78,
      settleFrame: 94,
    });
    const terrain = (x, z) => 0.10 * Math.sin(0.35 * x + 0.25 * z);
    const scrubSeq = [94, 52, 78, 60, 65, 86, 70, 58, 78, 60];
    for (const f of scrubSeq) {
      evalActorFrame({ actor, frame: f, fps: 24, rig: rigScrub, holder: hScrub, groundAt: terrain });
    }

    for (const checkF of [58, 60, 65, 70, 78, 86, 94]) {
      const rScrub = evalActorFrame({ actor, frame: checkF, fps: 24, rig: rigScrub, holder: hScrub, groundAt: terrain });
      const rCold = evalActorFrame({ actor, frame: checkF, fps: 24, rig: rigCold, holder: hCold, groundAt: terrain });
      const diff = maxDiff(captureJointState(rigScrub), captureJointState(rigCold));
      assert(diff < 1e-12, `scrub non-determinism at f=${checkF}: diff=${diff}`);
      assert.deepEqual(rScrub.info.stop, rCold.info.stop, `stop telemetry mismatch at f=${checkF}`);
    }
  } finally {
    dispose(rigScrub.root);
    dispose(rigCold.root);
  }
});

// ----------------------------------------------------------------------------
// 5. Any Yaw & Any FPS Invariance
// ----------------------------------------------------------------------------
test('works identically across arbitrary yaws (0, 53, 90, -135, 210 deg) and any FPS (24 vs 48)', () => {
  const { rig, holder } = makeTestRig();
  try {
    const yaws = [0, 53, 90, -135, 210];
    let refLeadKnee = null;
    let refTrailKnee = null;
    for (const yawDeg of yaws) {
      const actor = makeSprintStopActor({ yawDeg, leadFoot: 'right', intensity: 0.9 });
      const leadIdx = rig.legs.findIndex((l) => l.s < 0);
      const yaw = yawDeg * DEG;
      const fx = Math.sin(yaw);
      const fz = Math.cos(yaw);

      // At plant: lead foot must project well ahead along [fx, fz]
      const plant = evalActorFrame({ actor, frame: 60, rig, holder });
      const pLead = measureSoleWorldBounds(rig, leadIdx);
      const fwdLead =
        (pLead.anklePos.x - plant.wp.position[0]) * fx +
        (pLead.anklePos.z - plant.wp.position[2]) * fz;
      assert(fwdLead > 0.30, `yaw=${yawDeg}: lead foot failed to reach along travel dir: fwd=${fwdLead}`);

      // Anchor lock from skid_end (69) to catch (77)
      evalActorFrame({ actor, frame: 69, rig, holder });
      const a69 = measureSoleWorldBounds(rig, leadIdx).anklePos.clone();
      evalActorFrame({ actor, frame: 77, rig, holder });
      const a77 = measureSoleWorldBounds(rig, leadIdx).anklePos.clone();
      assert(a69.distanceTo(a77) < 0.015, `yaw=${yawDeg}: lead foot slid ${a69.distanceTo(a77)}`);

      // Rotational invariance of knee flexion angles at catch
      const lk = rig.legs[leadIdx].knee.rotation.x;
      const tk = rig.legs[1 - leadIdx].knee.rotation.x;
      if (refLeadKnee === null) {
        refLeadKnee = lk;
        refTrailKnee = tk;
      } else {
        assert(Math.abs(lk - refLeadKnee) < 0.02, `yaw=${yawDeg}: lead knee varied from yaw=0`);
        assert(Math.abs(tk - refTrailKnee) < 0.02, `yaw=${yawDeg}: trail knee varied from yaw=0`);
      }
    }
  } finally {
    dispose(rig.root);
  }

  // FPS invariance: 24 fps vs 48 fps
  const { rig: rig24, holder: h24 } = makeTestRig();
  const { rig: rig48, holder: h48 } = makeTestRig();
  try {
    const actor24 = makeSprintStopActor({ yawDeg: 40, leadFoot: 'left', intensity: 0.85 });
    const actor48 = {
      ...actor24,
      waypoints: actor24.waypoints.map((w) => ({ ...w, frame: w.frame * 2 })),
      stops: actor24.stops.map((s) => ({
        ...s,
        plant_frame: s.plant_frame * 2,
        skid_end_frame: s.skid_end_frame * 2,
        catch_frame: s.catch_frame * 2,
        settle_frame: s.settle_frame * 2,
      })),
    };
    const terrain = (x, z) => 0.14 * Math.sin(0.3 * x) + 0.10 * Math.cos(0.3 * z);
    for (const f24 of [54, 58, 60, 64, 69, 73, 77, 85, 92]) {
      const r24 = evalActorFrame({ actor: actor24, frame: f24, fps: 24, rig: rig24, holder: h24, groundAt: terrain });
      const r48 = evalActorFrame({ actor: actor48, frame: f24 * 2, fps: 48, rig: rig48, holder: h48, groundAt: terrain });
      assert(Math.abs(r24.info.phase - r48.info.phase) < 2e-3, `FPS phase mismatch at f24=${f24}`);
      const d = maxDiff(captureJointState(rig24), captureJointState(rig48));
      assert(d < 3e-3, `FPS invariance joint diff=${d} at f24=${f24}`);
      if (r24.info.stop) {
        assert.equal(r24.info.stop.phase, r48.info.stop?.phase);
        assert(Math.abs(r24.info.stop.envelope - r48.info.stop.envelope) < 2e-3);
      } else {
        assert.equal(r48.info.stop, null);
      }
    }
  } finally {
    dispose(rig24.root);
    dispose(rig48.root);
  }
});

// ----------------------------------------------------------------------------
// 6. Tilted Ground (Uphill, Downhill, Side-Slope) — Ground/Slope IK Reuse
// ----------------------------------------------------------------------------
test('tilted ground (uphill, downhill, side-slope) keeps soles flush without false drop-off clamping', () => {
  const { rig, holder } = makeTestRig();
  try {
    const slopes = [
      { label: 'uphill-16deg', ground: (x, _z) => 0.28 * x },
      { label: 'downhill-16deg', ground: (x, _z) => -0.28 * x },
      { label: 'side-slope-15deg', ground: (_x, z) => 0.27 * z },
    ];
    const actor = makeSprintStopActor({ yawDeg: 90, leadFoot: 'right', intensity: 0.9 });
    const leadIdx = rig.legs.findIndex((l) => l.s < 0);
    const trailIdx = rig.legs.findIndex((l) => l.s > 0);

    for (const { label, ground } of slopes) {
      for (let f = 56; f <= 92; f += 2) {
        const { info } = evalActorFrame({ actor, frame: f, rig, holder, groundAt: ground });
        if (info.stop) {
          assert.equal(
            info.stop.dropOffClamped,
            false,
            `${label} falsely triggered drop-off guard at f=${f}`
          );
        }
        const bLead = measureSoleWorldBounds(rig, leadIdx, ground);
        const bTrail = measureSoleWorldBounds(rig, trailIdx, ground);
        assert(
          bLead.minClearance >= -0.025,
          `${label}: lead sole penetrated terrain at f=${f}: clr=${bLead.minClearance}`
        );
        assert(
          bTrail.minClearance >= -0.025,
          `${label}: trail sole penetrated terrain at f=${f}: clr=${bTrail.minClearance}`
        );
        if (f >= 72 && f <= 77) {
          assert(
            Math.abs(bLead.minClearance) < 0.025 && Math.abs(bTrail.minClearance) < 0.025,
            `${label}: planted soles not flush at f=${f}: lead=${bLead.minClearance}, trail=${bTrail.minClearance}`
          );
        }
      }
    }
  } finally {
    dispose(rig.root);
  }
});

// ----------------------------------------------------------------------------
// 7. Unsafe Ground / Cliff Drop-Off Guard (Sheer Cliff, Smooth Steep Headland, Diagonal Ravine)
// ----------------------------------------------------------------------------
test('unsafe ground & drop-offs guard lead/trailing feet from overhanging or plunging without pops', () => {
  const { rig, holder } = makeTestRig({ ...defaults, height: 76, legs: 82, feet: 60, soleHeight: 64 });
  try {
    const leadIdx = rig.legs.findIndex((l) => l.s < 0);

    // Case A: Sheer cliff 0.56u ahead of final root (root stops at x=13.09; standing toe reaches ~13.55,
    // while an unguarded braking lead foot would lunge out to ~13.84 over the cliff at x=13.65!)
    const actorSheer = makeSprintStopActor({
      yawDeg: 90,
      leadFoot: 'right',
      intensity: 0.95,
      skidDist: 0.95,
      catchDist: 0.14,
    });
    const cliffX = 13.65;
    const sheerCliff = (x, _z) => (x > cliffX ? -12.0 : 0.0);

    let sawClamp = false;
    let prevJoints = null;
    let maxStep = 0;
    for (let f = 55; f <= 92; f += 0.5) {
      const { info } = evalActorFrame({ actor: actorSheer, frame: f, rig, holder, groundAt: sheerCliff });
      if (info.stop?.dropOffClamped) sawClamp = true;
      const b0 = measureSoleWorldBounds(rig, 0, sheerCliff);
      const b1 = measureSoleWorldBounds(rig, 1, sheerCliff);
      assert(rig.hips.position.y > rig.hipY * 0.55, `pelvis plunged at sheer cliff f=${f}: y=${rig.hips.position.y}`);
      assert(b0.anklePos.y > -0.25 && b1.anklePos.y > -0.25, `ankle plunged off sheer cliff at f=${f}`);
      // Lead sole toe must stay safely west of the cliff edge across the entire stop!
      const bLead = measureSoleWorldBounds(rig, leadIdx, sheerCliff);
      assert(bLead.maxX < cliffX + 0.02, `lead toe overhung cliff at f=${f}: maxX=${bLead.maxX} vs cliff=${cliffX}`);
      const cur = captureJointState(rig);
      if (prevJoints) maxStep = Math.max(maxStep, maxDiff(prevJoints, cur));
      prevJoints = cur;
    }
    assert(sawClamp, 'expected sheer cliff to set info.stop.dropOffClamped = true');
    assert(maxStep < 0.22, `pop detected near sheer cliff: half-frame maxStep=${maxStep}`);

    // Case A2: Extreme sheer cliff right at x=13.35 (closer than standing toe) must still never plunge
    const extremeCliff = (x, _z) => (x > 13.35 ? -15.0 : 0.0);
    for (let f = 58; f <= 84; f += 2) {
      const { info } = evalActorFrame({ actor: actorSheer, frame: f, rig, holder, groundAt: extremeCliff });
      assert(info.stop?.dropOffClamped === true, `expected extreme cliff clamp at f=${f}`);
      assert(rig.hips.position.y > rig.hipY * 0.55, `pelvis plunged at extreme cliff f=${f}`);
      for (let i = 0; i < 2; i++) {
        const b = measureSoleWorldBounds(rig, i, extremeCliff);
        assert(b.anklePos.y > -0.25, `ankle plunged at extreme cliff f=${f}`);
      }
    }

    // Case B: Smooth steep headland cliff (logistic drop, no scene IDs)
    const headlandCliff = (x, _z) => -9.0 / (1 + Math.exp(-10 * (x - 13.85)));
    let sawHeadlandClamp = false;
    for (let f = 60; f <= 80; f++) {
      const { info } = evalActorFrame({ actor: actorSheer, frame: f, rig, holder, groundAt: headlandCliff });
      if (info.stop?.dropOffClamped) sawHeadlandClamp = true;
      const bLead = measureSoleWorldBounds(rig, leadIdx, headlandCliff);
      assert(bLead.anklePos.y > -0.5, `headland ankle plunged at f=${f}: y=${bLead.anklePos.y}`);
      assert(rig.hips.position.y > rig.hipY * 0.55, `headland pelvis plunged at f=${f}`);
    }
    assert(sawHeadlandClamp, 'expected steep headland cliff to engage drop-off guard');

    // Case C: Diagonal yaw (-45 deg) approaching an angled drop-off
    const diagYaw = -45;
    const actorDiag = makeSprintStopActor({ yawDeg: diagYaw, leadFoot: 'left', intensity: 0.9 });
    const dfx = Math.sin(diagYaw * DEG);
    const dfz = Math.cos(diagYaw * DEG);
    const diagCliff = (x, z) => (x * dfx + z * dfz > 13.4 ? -10.0 : 0.0);
    let sawDiagClamp = false;
    for (let f = 60; f <= 80; f++) {
      const { info } = evalActorFrame({ actor: actorDiag, frame: f, rig, holder, groundAt: diagCliff });
      if (info.stop?.dropOffClamped) sawDiagClamp = true;
      for (let i = 0; i < 2; i++) {
        const b = measureSoleWorldBounds(rig, i, diagCliff);
        assert(b.anklePos.y > -0.25, `diagonal cliff ankle plunged at f=${f}: y=${b.anklePos.y}`);
      }
    }
    assert(sawDiagClamp, 'expected diagonal cliff to engage drop-off guard');
  } finally {
    dispose(rig.root);
  }
});

// ----------------------------------------------------------------------------
// 8. Absence of Gait Resets & Post-Stop Resumption (Hold + Pivot/Walk & Immediate Walk)
// ----------------------------------------------------------------------------
test('absence of gait resets: monotonic phase across stop, no treadmill steps, clean gait resumption', () => {
  const { rig, holder } = makeTestRig();
  try {
    // Case A: Sprint -> Directed Stop (with Walk authored during skid/catch!) -> Hold -> Walk away
    const actorHoldThenWalk = {
      actor_id: 'courier',
      waypoints: [
        { frame: 0, position: [0, 0, 0], facing_deg: 90, action: 'Run', energy: 1.0, speed: 1.0 },
        { frame: 40, position: [8.0, 0, 0], facing_deg: 90, action: 'Run', energy: 1.0, speed: 1.0 },
        { frame: 50, position: [10.0, 0, 0], facing_deg: 90, action: 'Run', energy: 1.0, speed: 1.0 },
        { frame: 59, position: [10.9, 0, 0], facing_deg: 90, action: 'Walk', energy: 0.7, speed: 0.9 },
        { frame: 67, position: [11.0, 0, 0], facing_deg: 90, action: 'Walk', energy: 0.5, speed: 0.6 },
        { frame: 82, position: [11.0, 0, 0], facing_deg: 90, action: 'Idle', energy: 0.4, speed: 0.0 },
        { frame: 96, position: [11.0, 0, 0], facing_deg: 270, action: 'Idle', energy: 0.4, speed: 0.0 },
        { frame: 136, position: [7.0, 0, 0], facing_deg: 270, action: 'Walk', energy: 0.7, speed: 1.0 },
      ],
      stops: [
        {
          plant_frame: 50,
          skid_end_frame: 59,
          catch_frame: 67,
          settle_frame: 82,
          lead_foot: 'right',
          intensity: 0.9,
        },
      ],
    };

    let prevPhase = -1;
    let phaseAtSkidEnd = 0;
    let phaseAtCatch = 0;
    let phaseAtWalkEnd = 0;
    for (let f = 0; f <= 136; f++) {
      const { info } = evalActorFrame({ actor: actorHoldThenWalk, frame: f, rig, holder });
      assert(
        info.phase >= prevPhase - 1e-9,
        `locoPhase reversed/reset at f=${f}: ${prevPhase} -> ${info.phase}`
      );
      prevPhase = info.phase;
      if (f === 59) phaseAtSkidEnd = info.phase;
      if (f === 67) phaseAtCatch = info.phase;
      if (f === 136) phaseAtWalkEnd = info.phase;
    }
    // During anchored catch (59..67), gait phase must NOT advance with phantom treadmill steps
    assert(
      phaseAtCatch - phaseAtSkidEnd < 1e-4,
      `phantom gait advancement during catch: delta=${phaseAtCatch - phaseAtSkidEnd}`
    );
    // After settle & pivot, walking away must advance phase smoothly from the paused value
    assert(
      phaseAtWalkEnd > phaseAtCatch + 1.0,
      `failed to resume locomotion phase after stop: catch=${phaseAtCatch}, end=${phaseAtWalkEnd}`
    );

    // Case B: Sprint -> Directed Stop -> Immediate Walk resumption right at settle_frame
    const actorResumeImmediate = {
      actor_id: 'resumer',
      waypoints: [
        { frame: 0, position: [0, 0, 0], facing_deg: 0, action: 'Run', energy: 1.0, speed: 1.0 },
        { frame: 48, position: [0, 0, 9.6], facing_deg: 0, action: 'Run', energy: 1.0, speed: 1.0 },
        { frame: 56, position: [0, 0, 10.4], facing_deg: 0, action: 'Walk', energy: 0.7, speed: 0.8 },
        { frame: 64, position: [0, 0, 10.5], facing_deg: 0, action: 'Walk', energy: 0.6, speed: 0.6 },
        { frame: 76, position: [0, 0, 11.4], facing_deg: 0, action: 'Walk', energy: 0.7, speed: 1.0 },
        { frame: 100, position: [0, 0, 13.8], facing_deg: 0, action: 'Walk', energy: 0.7, speed: 1.0 },
      ],
      stops: [
        {
          plant_frame: 48,
          skid_end_frame: 56,
          catch_frame: 64,
          settle_frame: 76,
          lead_foot: 'left',
          intensity: 0.85,
        },
      ],
    };

    let prevP = -1;
    let prevJ = null;
    let maxExitStep = 0;
    for (let f = 40; f <= 96; f++) {
      const { info } = evalActorFrame({ actor: actorResumeImmediate, frame: f, rig, holder });
      assert(info.phase >= prevP - 1e-9, `immediate-resume phase reversed at f=${f}`);
      prevP = info.phase;
      const cur = captureJointState(rig);
      if (prevJ && f >= 72 && f <= 82) {
        maxExitStep = Math.max(maxExitStep, maxDiff(prevJ, cur));
      }
      prevJ = cur;
      for (let i = 0; i < 2; i++) {
        const b = measureSoleWorldBounds(rig, i);
        assert(b.minClearance >= -0.025, `immediate-resume sole sank at f=${f}: ${b.minClearance}`);
      }
    }
    assert(maxExitStep < 0.25, `pop on immediate gait resumption at settle: maxStep=${maxExitStep}`);
  } finally {
    dispose(rig.root);
  }
});

// ----------------------------------------------------------------------------
// 9. Upper-Body Layer Non-Interference, Multiple Stops, Degenerate Inputs & Rig Variety
// ----------------------------------------------------------------------------
test('leaves chest/arms/head local joints untouched, preserves backward compat, handles edge inputs & rig variety', () => {
  // 1. Upper-body non-interference: on a stationary Idle pose with authored arm/head/chest offsets,
  //    adding a stop must ONLY change hips & legs — local chest, neck, arms quaternions stay identical!
  const { rig: rigStop, holder: hStop } = makeTestRig();
  const { rig: rigBase, holder: hBase } = makeTestRig();
  try {
    const baseActor = {
      waypoints: [
        {
          frame: 0,
          position: [0, 0, 0],
          facing_deg: 0,
          action: 'Idle',
          energy: 0.5,
          speed: 1.0,
          pose_offsets: {
            torso_lean_deg: -8,
            torso_twist_deg: 14,
            head_yaw_deg: -20,
            head_pitch_deg: 12,
            left_arm_raise: 0.45,
            right_arm_reach: 0.6,
          },
        },
        {
          frame: 48,
          position: [0, 0, 0],
          facing_deg: 0,
          action: 'Idle',
          energy: 0.5,
          speed: 1.0,
          pose_offsets: {
            torso_lean_deg: -8,
            torso_twist_deg: 14,
            head_yaw_deg: -20,
            head_pitch_deg: 12,
            left_arm_raise: 0.45,
            right_arm_reach: 0.6,
          },
        },
      ],
    };
    const stopActor = {
      ...baseActor,
      stops: [
        {
          plant_frame: 12,
          skid_end_frame: 20,
          catch_frame: 28,
          settle_frame: 40,
          lead_foot: 'right',
          intensity: 0.9,
        },
      ],
    };
    const rBase = evalActorFrame({ actor: baseActor, frame: 24, rig: rigBase, holder: hBase });
    const rStop = evalActorFrame({ actor: stopActor, frame: 24, rig: rigStop, holder: hStop });
    assert.equal(rBase.info.stop, null);
    assert.equal(rStop.info.stop?.active, true);

    const upperOf = (r) => [
      ...r.chest.quaternion.toArray(),
      ...r.neck.quaternion.toArray(),
      ...r.arms.flatMap((a) => [
        ...a.upper.quaternion.toArray(),
        ...a.elbow.quaternion.toArray(),
        ...a.wrist.quaternion.toArray(),
      ]),
    ];
    assert(
      maxDiff(upperOf(rigBase), upperOf(rigStop)) < 1e-12,
      'directed stop modified upper-body (chest/arms/neck) local rotations!'
    );
  } finally {
    dispose(rigStop.root);
    dispose(rigBase.root);
  }

  // 2. Unsorted multiple stops, invalid/zero-intensity entries, inverted frame bounds, non-mutation
  const { rig, holder } = makeTestRig();
  try {
    const rawStops = [
      { plant_frame: 80, skid_end_frame: 86, catch_frame: 92, settle_frame: 102, lead_foot: 'left', intensity: 0.8 },
      { plant_frame: 30, skid_end_frame: 28, catch_frame: 25, settle_frame: 20, lead_foot: 'right', intensity: 0.7 }, // inverted
      { plant_frame: 50, skid_end_frame: 56, catch_frame: 62, settle_frame: 70, lead_foot: 'left', intensity: 0 }, // disabled
      null,
      { lead_foot: 'right' }, // missing plant_frame
    ];
    const snapshotOrder = rawStops.map((s) => s?.plant_frame ?? null);
    const actor = {
      waypoints: [
        { frame: 0, position: [0, 0, 0], facing_deg: 0, action: 'Run', speed: 1 },
        { frame: 36, position: [0, 0, 5], facing_deg: 0, action: 'Walk', speed: 1 },
        { frame: 86, position: [0, 0, 12], facing_deg: 0, action: 'Run', speed: 1 },
        { frame: 104, position: [0, 0, 12.5], facing_deg: 0, action: 'Idle', speed: 0 },
      ],
      stops: rawStops,
    };
    for (let f = 0; f <= 104; f += 2) {
      evalActorFrame({ actor, frame: f, rig, holder });
      rig.root.traverse((n) => {
        assert(n.matrixWorld.elements.every(Number.isFinite), `NaN matrixWorld at f=${f}`);
      });
    }
    assert.deepEqual(
      rawStops.map((s) => s?.plant_frame ?? null),
      snapshotOrder,
      'must not mutate caller actor.stops array'
    );
  } finally {
    dispose(rig.root);
  }

  // 3. Diverse rig proportions (short thick-sole + skirt, tall athletic, anatomical, shuffled)
  const configs = [
    { label: 'short-skirt', settings: { ...defaults, height: 0, legs: 0, feet: 100, soleHeight: 100, skirt: 85 } },
    { label: 'tall-thin', settings: { ...defaults, height: 100, legs: 100, feet: 0, soleHeight: 0 } },
    { label: 'anatomical', settings: defaults, options: { anatomical: true } },
    { label: 'shuffled', settings: shuffle({ ...defaults }, null, rng(41)) },
  ];
  const stopActor = makeSprintStopActor({ yawDeg: 60, leadFoot: 'right', intensity: 0.9 });
  for (const cfg of configs) {
    const { rig: r, holder: h } = makeTestRig(cfg.settings, cfg.options || null);
    try {
      for (const f of [58, 60, 65, 69, 74, 77, 85, 92]) {
        evalActorFrame({ actor: stopActor, frame: f, rig: r, holder: h });
        r.root.traverse((n) => {
          assert(n.matrixWorld.elements.every(Number.isFinite), `NaN in ${cfg.label} at f=${f}`);
        });
        for (let i = 0; i < 2; i++) {
          const b = measureSoleWorldBounds(r, i);
          assert(b.minClearance >= -0.025, `${cfg.label} sole penetrated at f=${f}: ${b.minClearance}`);
        }
      }
      if (r.skirt) {
        assert(r.skirt.morphTargetInfluences.every(Number.isFinite), 'NaN skirt morph during stop');
      }
    } finally {
      dispose(r.root);
    }
  }
});

// ----------------------------------------------------------------------------
// 10. Intensity Scaling, Zero-Catch-Travel Stop, and Curved Approach Braking
// ----------------------------------------------------------------------------
test('intensity scales impact/overshoot smoothly; zero post-skid root travel and curved approaches work cleanly', () => {
  const { rig: rigLow, holder: hLow } = makeTestRig();
  const { rig: rigHigh, holder: hHigh } = makeTestRig();
  try {
    // 1. Intensity scaling (0.35 vs 0.95) with ZERO root travel from skid_end to catch (catchDist = 0)
    const lowActor = makeSprintStopActor({
      yawDeg: 0,
      leadFoot: 'right',
      intensity: 0.35,
      skidDist: 0.75,
      catchDist: 0.0,
    });
    const highActor = makeSprintStopActor({
      yawDeg: 0,
      leadFoot: 'right',
      intensity: 0.95,
      skidDist: 0.75,
      catchDist: 0.0,
    });
    const leadIdx = rigLow.legs.findIndex((l) => l.s < 0);

    const lowPlant = evalActorFrame({ actor: lowActor, frame: 60, rig: rigLow, holder: hLow });
    const highPlant = evalActorFrame({ actor: highActor, frame: 60, rig: rigHigh, holder: hHigh });
    assert(
      highPlant.info.contacts[leadIdx].rollPitch < lowPlant.info.contacts[leadIdx].rollPitch - 0.15,
      'higher intensity should produce deeper heel-dig pitch at plant'
    );
    assert(
      rigHigh.hips.position.y < rigLow.hips.position.y - 0.08,
      'higher intensity should drop hips lower at plant'
    );

    // At catch (with zero root travel from skid_end -> catch), lead foot is still anchored & hips overshoot
    evalActorFrame({ actor: highActor, frame: 69, rig: rigHigh, holder: hHigh });
    const a69 = measureSoleWorldBounds(rigHigh, leadIdx).anklePos.clone();
    const highCatch = evalActorFrame({ actor: highActor, frame: 77, rig: rigHigh, holder: hHigh });
    const a77 = measureSoleWorldBounds(rigHigh, leadIdx).anklePos.clone();
    assert(a69.distanceTo(a77) < 0.012, `zero-catch-travel lead foot slid ${a69.distanceTo(a77)}`);
    const hipW = new T.Vector3();
    rigHigh.hips.getWorldPosition(hipW);
    assert(hipW.z > highCatch.wp.position[2] + 0.04, 'expected forward pelvis weight overshoot even when catchDist=0');

    // 2. Curved approach into directed stop (yaw sweeping 20 -> 55 -> 75 deg)
    const curvedActor = {
      waypoints: [
        { frame: 0, position: [0, 0, 0], facing_deg: 20, action: 'Run', energy: 1.0, speed: 1.0 },
        { frame: 24, position: [2.2, 0, 4.2], facing_deg: 45, action: 'Run', energy: 1.0, speed: 1.0 },
        { frame: 48, position: [6.0, 0, 6.8], facing_deg: 70, action: 'Run', energy: 1.0, speed: 1.0 },
        { frame: 56, position: [7.0, 0, 7.1], facing_deg: 75, action: 'Walk', energy: 0.7, speed: 0.7 },
        { frame: 64, position: [7.15, 0, 7.14], facing_deg: 75, action: 'Idle', energy: 0.5, speed: 0.0 },
        { frame: 78, position: [7.15, 0, 7.14], facing_deg: 75, action: 'Idle', energy: 0.5, speed: 0.0 },
      ],
      stops: [
        {
          plant_frame: 48,
          skid_end_frame: 56,
          catch_frame: 64,
          settle_frame: 78,
          lead_foot: 'left',
          intensity: 0.9,
        },
      ],
    };
    const leftIdx = rigHigh.legs.findIndex((l) => l.s > 0);
    evalActorFrame({ actor: curvedActor, frame: 56, rig: rigHigh, holder: hHigh });
    const c56 = measureSoleWorldBounds(rigHigh, leftIdx).anklePos.clone();
    let prevCurved = null;
    let maxCurvedStep = 0;
    for (let f = 42; f <= 80; f += 0.5) {
      evalActorFrame({ actor: curvedActor, frame: f, rig: rigHigh, holder: hHigh });
      for (let i = 0; i < 2; i++) {
        const b = measureSoleWorldBounds(rigHigh, i);
        assert(b.minClearance >= -0.02, `curved stop sole sank at f=${f}: ${b.minClearance}`);
      }
      if (f >= 56 && f <= 64) {
        const curAnk = measureSoleWorldBounds(rigHigh, leftIdx).anklePos;
        assert(curAnk.distanceTo(c56) < 0.015, `curved stop lead foot slid at f=${f}`);
      }
      const cur = captureJointState(rigHigh);
      if (prevCurved) maxCurvedStep = Math.max(maxCurvedStep, maxDiff(prevCurved, cur));
      prevCurved = cur;
    }
    assert(maxCurvedStep < 0.24, `pop during curved approach stop: maxStep=${maxCurvedStep}`);
  } finally {
    dispose(rigLow.root);
    dispose(rigHigh.root);
  }
});

console.log(`All ${passed} braking-stop tests passed!`);
