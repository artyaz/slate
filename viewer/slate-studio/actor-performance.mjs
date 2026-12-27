// The offscreen evaluator and the live stage share the exact pose order.
import { character } from '../papercraft/studio/character.mjs';
import { compileGarmentSpec } from '../papercraft/studio/wardrobe/garment_compiler.mjs';
import { pose } from '../papercraft/studio/motion.mjs';
import { applyHandGrip } from '../papercraft/studio/limbs.mjs';
import { sampleActor, poseActor } from './locomotion.mjs';
import { applyFacialPerformance } from './facial-performance.mjs';
import {
  applyUpperBodyPerformance,
  captureUpperBodyOffsets,
} from './upper-body-performance.mjs';

const DEG = Math.PI / 180;

export function buildFilmRig(rec) {
  const settings = { ...rec.spec?.settings, ...rec.hair_style };
  const makeFabric = typeof document === 'undefined' ? p => p.shirt : undefined;
  if (!rec.wardrobe_specs?.length) return character(settings, makeFabric);
  const items = rec.wardrobe_specs.map(compileGarmentSpec);
  const bottom = items.find(item => item.slot === 'bottom') || items[0];
  return character(settings, makeFabric, {
    anatomical: true,
    undergarment: bottom.undergarment ?? 'briefs',
    undergarmentColor: bottom.undergarmentColor ?? '#28252d',
    wardrobe: {
      items, renderMode: 'painted', companionBasics: rec.companion_basics ?? true,
      companionRise: bottom.companionRise || 'mid',
      companionTopVBottom: bottom.companionTopVBottom ?? 0.36,
    },
  });
}

export function applyPoseOffsets(rig, po) {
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
    const isLeft = arm.s > 0; // +X is performer's left
    const raise = isLeft ? po.left_arm_raise || 0 : po.right_arm_raise || 0;
    const reach = isLeft ? po.left_arm_reach || 0 : po.right_arm_reach || 0;
    const bend = isLeft ? po.left_elbow_bend || 0 : po.right_elbow_bend || 0;
    if (raise) arm.upper.rotation.x -= raise * 1.15;
    if (reach) arm.upper.rotation.z += arm.s * reach * 0.65;
    if (bend) {
      // Running already flexes the elbow by about 75 degrees. Spend only
      // the remaining range, so a pump never folds the forearm into the neck.
      const room = Math.max(0, 1.88 + arm.elbow.rotation.x);
      arm.elbow.rotation.x -= bend * (bend > 0 ? Math.min(1.15, room) : 1.15);
    }
  }
}

export function animateActor({ actorPlan, facialTrack, frame, fps, rig, holder, groundAt }) {
  let wp;
  let poseInfo = null;
  let offsetCapture = null;
  if (actorPlan?.waypoints?.length) {
    wp = sampleActor(actorPlan, frame);
    const [x, y, z] = wp.position;
    holder.position.set(x, groundAt(x, z) + y, z);
    holder.rotation.y = (wp.facing_deg || 0) * DEG;
    poseInfo = poseActor({
      actor: actorPlan,
      frame,
      fps,
      rig,
      holder,
      wp,
      groundAt,
      pose,
      applyPoseOffsets: (targetRig, po) => {
        offsetCapture = captureUpperBodyOffsets(targetRig, po, applyPoseOffsets);
      },
    });
  } else {
    holder.position.y = groundAt(holder.position.x, holder.position.z);
    pose(rig, frame / fps, 'Idle', false, rig.p);
  }
  const upper = applyUpperBodyPerformance({
    rig,
    actorPlan,
    wp,
    poseInfo,
    frame,
    fps,
    offsetCapture,
  });
  applyHandGrip(rig, upper.leftGrip, upper.rightGrip);
  if (facialTrack) applyFacialPerformance(rig, facialTrack, frame);
  holder.updateMatrixWorld(true);
  return wp;
}
