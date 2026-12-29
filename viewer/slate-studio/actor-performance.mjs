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

function synthesizeDefaultSmplWardrobe(settings) {
  const shirtHex = /^#[0-9a-f]{6}$/i.test(settings.shirt || '') ? settings.shirt : '#ffad22';
  const pantsHex = /^#[0-9a-f]{6}$/i.test(settings.pants || '') ? settings.pants : '#354d70';
  const sleeveFrac = typeof settings.sleeve === 'number'
    ? Math.max(0.18, Math.min(0.95, settings.sleeve / 100))
    : 0.45;
  const topSpec = {
    format: 'slate-garment-v1',
    id: 'default_top',
    title: 'Default Top',
    slot: 'top',
    zones: {
      primary: { label: 'Primary', fabric: 'jersey_cotton', color: shirtHex },
    },
    pieces: [
      {
        id: 'default_bodice',
        kind: 'bodice',
        zone: 'primary',
        neckline: 'crew',
        neckDepth: 0.09,
        fit: { ease: 0.028, mode: 'drape' },
      },
      {
        id: 'default_sleeve',
        kind: 'sleeve',
        zone: 'primary',
        sides: ['left', 'right'],
        length: sleeveFrac,
        ease: 0.028,
      },
    ],
  };
  const useSkirt = (settings.skirt || 0) > 10;
  const bottomSpec = {
    format: 'slate-garment-v1',
    id: 'default_bottom',
    title: useSkirt ? 'Default Skirt' : 'Default Trousers',
    slot: 'bottom',
    zones: {
      primary: { label: 'Primary', fabric: 'cotton_twill', color: pantsHex },
    },
    pieces: [
      useSkirt
        ? {
            id: 'default_skirt',
            kind: 'skirt',
            zone: 'primary',
            rise: 'mid',
            length: 0.42,
            fit: { ease: 0.032, flare: 0.14, hipCling: 0.65 },
            simulate: { enabled: true, steps: 36 },
          }
        : {
            id: 'default_trousers',
            kind: 'trousers',
            zone: 'primary',
            rise: 'mid',
            length: (settings.shorts || 0) > 30 ? 0.36 : 0.96,
            baggy: typeof settings.baggy === 'number' ? Math.max(0.15, Math.min(0.36, settings.baggy / 100)) : 0.32,
            ease: 0.026,
            simulate: { enabled: true, steps: 28 },
          },
    ],
  };
  return [topSpec, bottomSpec].map(compileGarmentSpec);
}

export function buildFilmRig(rec, extraOptions = null) {
  const settings = { ...rec.spec?.settings, ...rec.hair_style };
  const makeFabric = typeof document === 'undefined' ? p => p.shirt : undefined;
  const smplRig = Boolean(extraOptions?.smplRig);
  if (!rec.wardrobe_specs?.length) {
    if (!smplRig) return character(settings, makeFabric, null);
    const items = synthesizeDefaultSmplWardrobe(settings);
    return character(settings, makeFabric, {
      anatomical: true,
      smplRig: true,
      undergarment: 'briefs',
      undergarmentColor: '#28252d',
      wardrobe: {
        items,
        renderMode: 'painted',
        companionBasics: false,
      },
    });
  }
  const items = rec.wardrobe_specs.map(compileGarmentSpec);
  const bottom = items.find(item => item.slot === 'bottom') || items[0];
  return character(settings, makeFabric, {
    anatomical: true,
    smplRig,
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
