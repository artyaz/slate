// Canonical 25-bone SMPL-H + Facial unified skeleton contract for HY-Motion 1.0
// and headless Blender assembly.
//
// Bone indices 0..21 match the exact SMPL-H 22-joint body ordering expected by
// HY-Motion 1.0; indices 22..24 add the articulated Papercraft facial bones.

import * as T from './vendor/three.module.min.js';

export const SMPL_BONE_NAMES = [
  'pelvis',          // 0
  'left_hip',        // 1
  'right_hip',       // 2
  'spine1',          // 3
  'left_knee',       // 4
  'right_knee',      // 5
  'spine2',          // 6
  'left_ankle',      // 7
  'right_ankle',     // 8
  'spine3',          // 9
  'left_foot',       // 10
  'right_foot',      // 11
  'neck',            // 12
  'left_collar',     // 13
  'right_collar',    // 14
  'head',            // 15
  'left_shoulder',   // 16
  'right_shoulder',  // 17
  'left_elbow',      // 18
  'right_elbow',     // 19
  'left_wrist',      // 20
  'right_wrist',     // 21
  'jaw',             // 22
  'eye_left',        // 23
  'eye_right',       // 24
];

export const SMPL_BONE_INDEX = Object.fromEntries(SMPL_BONE_NAMES.map((n, i) => [n, i]));

const smooth = x => {
  const t = Math.max(0, Math.min(1, x));
  return t * t * (3 - 2 * t);
};

export function makeBone(parent, name, x = 0, y = 0, z = 0) {
  const b = new T.Bone();
  b.name = name;
  b.position.set(x, y, z);
  if (parent) parent.add(b);
  return b;
}

// Compute smooth torso weight split across pelvis (0), spine1 (3), spine2 (6), spine3 (9), neck (12)
// given vertex Y in character-root space.
function distributeTorsoWeights(y, hipY, trunk) {
  const h = (y - hipY) / Math.max(0.1, trunk);
  const wPelvis = 1 - smooth((h - 0.04) / 0.24);
  const wNeck = smooth((h - 0.80) / 0.18);
  const mid = Math.max(0, 1 - wPelvis - wNeck);
  const b1 = smooth((h - 0.14) / 0.24) * (1 - smooth((h - 0.40) / 0.22));
  const b2 = smooth((h - 0.36) / 0.22) * (1 - smooth((h - 0.62) / 0.20));
  const b3 = smooth((h - 0.56) / 0.20);
  const sum = b1 + b2 + b3 || 1;
  return [
    [0, wPelvis],
    [3, mid * (b1 / sum)],
    [6, mid * (b2 / sum)],
    [9, mid * (b3 / sum)],
    [12, wNeck],
  ];
}

// Upgrade an existing anatomical Papercraft rig (built by character(..., { anatomical: true }))
// into ONE unified 25-bone SMPL-H + Facial THREE.Skeleton rooted at `pelvis` (`rig.smplBones`).
// Every SkinnedMesh and garment mesh is rebound cleanly to that single skeleton so Blender
// imports ONE Armature driving body, head, hands, feet, and all garments together.
export function upgradeRigToSmplH(rig, body) {
  const { root, hips, chest, neck, head, hipY, trunk, leg, ankleH, headSize } = rig;
  const armL = rig.arms.find(a => a.s > 0);
  const armR = rig.arms.find(a => a.s < 0);
  const legL = rig.legs.find(l => l.s > 0);
  const legR = rig.legs.find(l => l.s < 0);
  const skull = head.children.find(c => c.name === 'Skull') || head;

  // Capture world/local rest offsets before reparenting
  root.updateMatrixWorld(true);
  const worldPosOf = obj => {
    const p = new T.Vector3();
    obj.getWorldPosition(p);
    root.worldToLocal(p);
    return p;
  };

  // Build exact 25-bone hierarchy using real THREE.Bone nodes
  const pelvis = makeBone(null, 'pelvis', 0, hipY, 0);
  const spine1 = makeBone(pelvis, 'spine1', 0, trunk * 0.22, 0);
  const spine2 = makeBone(spine1, 'spine2', 0, trunk * 0.28, 0);
  const spine3 = makeBone(spine2, 'spine3', 0, trunk * 0.26, 0);

  const neckW = worldPosOf(neck);
  const spine3W = new T.Vector3(0, hipY + trunk * 0.76, 0);
  const neckBone = makeBone(spine3, 'neck', neckW.x - spine3W.x, neckW.y - spine3W.y, neckW.z - spine3W.z);

  const headW = worldPosOf(head);
  const headBone = makeBone(neckBone, 'head', headW.x - neckW.x, headW.y - neckW.y, headW.z - neckW.z);
  headBone.scale.copy(head.scale);

  // Arms: collar -> shoulder -> elbow -> wrist
  const buildArm = (side, srcArm) => {
    const shW = worldPosOf(srcArm.upper);
    const elW = worldPosOf(srcArm.elbow);
    const wrW = worldPosOf(srcArm.wrist);
    const prefix = side > 0 ? 'left' : 'right';
    const collarX = side * Math.max(0.06, Math.abs(shW.x) * 0.36);
    const collarY = spine3W.y + trunk * 0.08;
    const collar = makeBone(spine3, `${prefix}_collar`, collarX, collarY - spine3W.y, 0);
    const shoulder = makeBone(collar, `${prefix}_shoulder`, shW.x - collarX, shW.y - collarY, shW.z);
    const elbow = makeBone(shoulder, `${prefix}_elbow`, elW.x - shW.x, elW.y - shW.y, elW.z - shW.z);
    const wrist = makeBone(elbow, `${prefix}_wrist`, wrW.x - elW.x, wrW.y - elW.y, wrW.z - elW.z);
    return { collar, shoulder, elbow, wrist, srcArm };
  };
  const sArmL = buildArm(+1, armL);
  const sArmR = buildArm(-1, armR);

  // Legs: hip -> knee -> ankle -> foot
  const buildLeg = (side, srcLeg) => {
    const hiW = worldPosOf(srcLeg.thigh);
    const knW = worldPosOf(srcLeg.knee);
    const anW = worldPosOf(srcLeg.ankle);
    const prefix = side > 0 ? 'left' : 'right';
    const hip = makeBone(pelvis, `${prefix}_hip`, hiW.x, hiW.y - hipY, hiW.z);
    const knee = makeBone(hip, `${prefix}_knee`, knW.x - hiW.x, knW.y - hiW.y, knW.z - hiW.z);
    const ankle = makeBone(knee, `${prefix}_ankle`, anW.x - knW.x, anW.y - knW.y, anW.z - knW.z);
    const foot = makeBone(ankle, `${prefix}_foot`, 0, -ankleH * 0.55, 0.14);
    return { hip, knee, ankle, foot, srcLeg };
  };
  const sLegL = buildLeg(+1, legL);
  const sLegR = buildLeg(-1, legR);

  // Facial bones under head
  const jawW = rig.jaw ? worldPosOf(rig.jaw) : new T.Vector3(headW.x, headW.y - 0.1, headW.z + 0.1);
  const jawBone = makeBone(headBone, 'jaw', (jawW.x - headW.x) / headSize, (jawW.y - headW.y) / headSize, (jawW.z - headW.z) / headSize);
  const eyeLeftSrc = rig.eyes?.[1] || null;
  const eyeRightSrc = rig.eyes?.[0] || null;
  const eyeLW = eyeLeftSrc ? worldPosOf(eyeLeftSrc) : new T.Vector3(headW.x + 0.18, headW.y, headW.z + 0.4);
  const eyeRW = eyeRightSrc ? worldPosOf(eyeRightSrc) : new T.Vector3(headW.x - 0.18, headW.y, headW.z + 0.4);
  const eyeLeftBone = makeBone(headBone, 'eye_left', (eyeLW.x - headW.x) / headSize, (eyeLW.y - headW.y) / headSize, (eyeLW.z - headW.z) / headSize);
  const eyeRightBone = makeBone(headBone, 'eye_right', (eyeRW.x - headW.x) / headSize, (eyeRW.y - headW.y) / headSize, (eyeRW.z - headW.z) / headSize);

  const bones = [
    pelvis,          // 0
    sLegL.hip,       // 1
    sLegR.hip,       // 2
    spine1,          // 3
    sLegL.knee,      // 4
    sLegR.knee,      // 5
    spine2,          // 6
    sLegL.ankle,     // 7
    sLegR.ankle,     // 8
    spine3,          // 9
    sLegL.foot,      // 10
    sLegR.foot,      // 11
    neckBone,        // 12
    sArmL.collar,    // 13
    sArmR.collar,    // 14
    headBone,        // 15
    sArmL.shoulder,  // 16
    sArmR.shoulder,  // 17
    sArmL.elbow,     // 18
    sArmR.elbow,     // 19
    sArmL.wrist,     // 20
    sArmR.wrist,     // 21
    jawBone,         // 22
    eyeLeftBone,     // 23
    eyeRightBone,    // 24
  ];

  // Collect hair metadata saved on skull before moving children
  const hairGuides = skull.userData?.hairGuides || head.userData?.hairGuides || [];
  const hairConfig = skull.userData?.hairConfig || head.userData?.hairConfig || null;

  // Move rigid attached children (hands, shoes, skull props, eyes) cleanly onto the SMPL-H bones
  const reparentPreserveChildren = (src, dst) => {
    for (const ch of [...src.children]) {
      if (ch.isBone || ch.isSkinnedMesh) continue;
      dst.add(ch);
    }
  };
  for (const sA of [sArmL, sArmR]) reparentPreserveChildren(sA.srcArm.wrist, sA.wrist);
  for (const sL of [sLegL, sLegR]) reparentPreserveChildren(sL.srcLeg.ankle, sL.ankle);
  if (eyeLeftSrc) reparentPreserveChildren(eyeLeftSrc, eyeLeftBone);
  if (eyeRightSrc) reparentPreserveChildren(eyeRightSrc, eyeRightBone);
  // Move non-bone head children (Ears, Glasses, Hair) preserving Skull scale
  const skullClone = new T.Group();
  skullClone.name = 'Skull';
  skullClone.scale.copy(skull.scale);
  skullClone.position.copy(skull.position);
  skullClone.rotation.copy(skull.rotation);
  for (const ch of [...skull.children]) {
    if (ch.isBone || ch.isSkinnedMesh) continue;
    skullClone.add(ch);
  }
  headBone.add(skullClone);

  // Build map from old bone object -> SMPL-H bone index before detaching old rig
  const oldBoneToSmpl = new Map();
  oldBoneToSmpl.set(hips, 0);
  oldBoneToSmpl.set(chest, 6);
  oldBoneToSmpl.set(neck, 12);
  oldBoneToSmpl.set(head, 15);
  oldBoneToSmpl.set(armL.upper, 16);
  oldBoneToSmpl.set(armL.elbow, 18);
  oldBoneToSmpl.set(armL.wrist, 20);
  oldBoneToSmpl.set(armR.upper, 17);
  oldBoneToSmpl.set(armR.elbow, 19);
  oldBoneToSmpl.set(armR.wrist, 21);
  oldBoneToSmpl.set(legL.thigh, 1);
  oldBoneToSmpl.set(legL.knee, 4);
  oldBoneToSmpl.set(legL.ankle, 7);
  oldBoneToSmpl.set(legR.thigh, 2);
  oldBoneToSmpl.set(legR.knee, 5);
  oldBoneToSmpl.set(legR.ankle, 8);
  if (rig.jaw) {
    oldBoneToSmpl.set(rig.jaw, 22);
    if (rig.jaw.parent) oldBoneToSmpl.set(rig.jaw.parent, 15); // Cranium -> head
  }
  if (eyeLeftSrc) oldBoneToSmpl.set(eyeLeftSrc, 23);
  if (eyeRightSrc) oldBoneToSmpl.set(eyeRightSrc, 24);

  // Gather ALL existing meshes (SkinnedMesh & rigid garment meshes attached to hips/chest)
  const skinnedMeshes = [];
  const staticGarmentMeshes = [];
  root.traverse(obj => {
    if (!obj.isMesh) return;
    if (obj.isSkinnedMesh) {
      skinnedMeshes.push(obj);
    } else if (obj.parent === hips || obj.parent === chest) {
      staticGarmentMeshes.push({ mesh: obj, oldParent: obj.parent });
    }
  });

  // Compute world-to-root matrix while old rig is still in bind pose
  root.updateMatrixWorld(true);
  const rootInv = root.matrixWorld.clone().invert();

  // Attach unified skeleton bones at root so all bind matrices resolve cleanly
  root.add(pelvis);
  root.updateMatrixWorld(true);
  const unifiedSkeleton = new T.Skeleton(bones);
  unifiedSkeleton.calculateInverses();

  const remapToRootSpace = (mesh, oldBoneMap) => {
    const g = mesh.geometry;
    const isPortrait = mesh.name === 'Portrait';
    const meshToRoot = isPortrait && mesh.skeleton?.bones?.[0]
      ? new T.Matrix4().multiplyMatrices(rootInv, mesh.skeleton.bones[0].matrixWorld)
      : new T.Matrix4().multiplyMatrices(rootInv, mesh.matrixWorld);
    const pos = g.attributes.position;
    const v = new T.Vector3();
    const isIdentity = meshToRoot.elements.every((e, i) => Math.abs(e - (i % 5 === 0 ? 1 : 0)) < 1e-6);
    if (!isIdentity) {
      for (let i = 0; i < pos.count; i++) {
        v.fromBufferAttribute(pos, i).applyMatrix4(meshToRoot);
        pos.setXYZ(i, v.x, v.y, v.z);
      }
      if (g.attributes.normal) {
        const nMat = new T.Matrix3().getNormalMatrix(meshToRoot);
        const nAttr = g.attributes.normal;
        for (let i = 0; i < nAttr.count; i++) {
          v.fromBufferAttribute(nAttr, i).applyMatrix3(nMat).normalize();
          nAttr.setXYZ(i, v.x, v.y, v.z);
        }
      }
      if (g.morphAttributes?.position) {
        const rMat = new T.Matrix3().setFromMatrix4(meshToRoot);
        for (const ma of g.morphAttributes.position) {
          for (let i = 0; i < ma.count; i++) {
            v.fromBufferAttribute(ma, i).applyMatrix3(rMat);
            ma.setXYZ(i, v.x, v.y, v.z);
          }
        }
      }
      pos.needsUpdate = true;
    }

    const sIdx = g.attributes.skinIndex;
    const sWt = g.attributes.skinWeight;
    const isBodyOrTorso = mesh.name === 'UnifiedBody' || mesh.name === 'BaseBriefs' || mesh.name === 'BaseBandeau';

    for (let i = 0; i < pos.count; i++) {
      const py = pos.getY(i);
      const px = pos.getX(i);

      if (isPortrait) {
        // Keep exact jaw vs head bone weights
        const oldBones = mesh.skeleton.bones;
        for (let k = 0; k < 4; k++) {
          const w = k === 0 ? sWt.getX(i) : k === 1 ? sWt.getY(i) : k === 2 ? sWt.getZ(i) : sWt.getW(i);
          const oi = k === 0 ? sIdx.getX(i) : k === 1 ? sIdx.getY(i) : k === 2 ? sIdx.getZ(i) : sIdx.getW(i);
          const mapped = w > 0 ? (oldBoneMap.get(oldBones[oi]) ?? 15) : 0;
          if (k === 0) sIdx.setX(i, mapped);
          else if (k === 1) sIdx.setY(i, mapped);
          else if (k === 2) sIdx.setZ(i, mapped);
          else sIdx.setW(i, mapped);
        }
        continue;
      }

      // Accumulate remapped weights in a 25-bone buffer so we can smoothly split spine/collar/ankle
      const acc = new Float32Array(SMPL_BONE_NAMES.length);
      const oldBones = mesh.skeleton.bones;
      for (let k = 0; k < 4; k++) {
        const w = k === 0 ? sWt.getX(i) : k === 1 ? sWt.getY(i) : k === 2 ? sWt.getZ(i) : sWt.getW(i);
        if (w <= 1e-6) continue;
        const oi = k === 0 ? sIdx.getX(i) : k === 1 ? sIdx.getY(i) : k === 2 ? sIdx.getZ(i) : sIdx.getW(i);
        const mapped = oldBoneMap.get(oldBones[oi]) ?? 0;

        if ((mapped === 0 || mapped === 6) && isBodyOrTorso) {
          for (const [ti, tw] of distributeTorsoWeights(py, hipY, trunk)) acc[ti] += w * tw;
        } else if (mapped === 16 || mapped === 17) {
          // Split upper shoulder slightly onto collar bone for smooth shrugs / raises
          const collarIdx = mapped === 16 ? 13 : 14;
          const distFromSh = Math.abs(Math.abs(px) - (body?.shoulderX ?? 0.45));
          const collarW = 0.25 * smooth(1 - distFromSh / 0.25);
          acc[collarIdx] += w * collarW;
          acc[mapped] += w * (1 - collarW);
        } else if (mapped === 4 || mapped === 5) {
          // Blend ankle vertices onto ankle bone smoothly
          const ankleIdx = mapped === 4 ? 7 : 8;
          const ankleT = smooth((ankleH + leg * 0.14 - py) / Math.max(0.05, leg * 0.14));
          acc[ankleIdx] += w * ankleT;
          acc[mapped] += w * (1 - ankleT);
        } else {
          acc[mapped] += w;
        }
      }

      const pairs = [];
      for (let b = 0; b < acc.length; b++) if (acc[b] > 1e-5) pairs.push([b, acc[b]]);
      pairs.sort((a, b) => b[1] - a[1]);
      const top = pairs.slice(0, 4);
      let sum = 0;
      for (const [, wt] of top) sum += wt;
      for (let k = 0; k < 4; k++) {
        const bi = k < top.length && sum > 1e-6 ? top[k][0] : 0;
        const bw = k < top.length && sum > 1e-6 ? top[k][1] / sum : (k === 0 && sum <= 1e-6 ? 1 : 0);
        if (k === 0) { sIdx.setX(i, bi); sWt.setX(i, bw); }
        else if (k === 1) { sIdx.setY(i, bi); sWt.setY(i, bw); }
        else if (k === 2) { sIdx.setZ(i, bi); sWt.setZ(i, bw); }
        else { sIdx.setW(i, bi); sWt.setW(i, bw); }
      }
    }
    sIdx.needsUpdate = true;
    sWt.needsUpdate = true;

    root.add(mesh);
    mesh.position.set(0, 0, 0);
    mesh.rotation.set(0, 0, 0);
    mesh.scale.set(1, 1, 1);
    mesh.updateMatrixWorld(true);
    mesh.bind(unifiedSkeleton, new T.Matrix4());
  };

  for (const sm of skinnedMeshes) {
    remapToRootSpace(sm, oldBoneToSmpl);
  }

  // Extract finalized UnifiedBody positions + 25-bone weights for nearest-surface
  // weight transfer onto tight garments (prevents chest/ribcage clipping).
  const unifiedBodyMesh = skinnedMeshes.find(sm => sm.name === 'UnifiedBody') || null;
  let bodyRef = null;
  if (unifiedBodyMesh) {
    const bp = unifiedBodyMesh.geometry.attributes.position;
    const bi = unifiedBodyMesh.geometry.attributes.skinIndex;
    const bw = unifiedBodyMesh.geometry.attributes.skinWeight;
    const n = bp.count;
    const xyz = new Float32Array(n * 3);
    const idx4 = new Uint16Array(n * 4);
    const wt4 = new Float32Array(n * 4);
    for (let i = 0; i < n; i++) {
      xyz[i * 3] = bp.getX(i);
      xyz[i * 3 + 1] = bp.getY(i);
      xyz[i * 3 + 2] = bp.getZ(i);
      idx4[i * 4] = bi.getX(i);
      idx4[i * 4 + 1] = bi.getY(i);
      idx4[i * 4 + 2] = bi.getZ(i);
      idx4[i * 4 + 3] = bi.getW(i);
      wt4[i * 4] = bw.getX(i);
      wt4[i * 4 + 1] = bw.getY(i);
      wt4[i * 4 + 2] = bw.getZ(i);
      wt4[i * 4 + 3] = bw.getW(i);
    }
    bodyRef = { n, xyz, idx4, wt4 };
  }

  const TROUSER_BONES = new Set([0, 1, 2, 3, 4, 5, 7, 8, 10, 11]);
  const BODICE_BONES = new Set([0, 3, 6, 9, 12, 13, 14]);
  const LEFT_SLEEVE_BONES = new Set([9, 13, 16, 18, 20]);
  const RIGHT_SLEEVE_BONES = new Set([9, 14, 17, 19, 21]);

  const allowedBonesForGarment = (name, g) => {
    const n = (name || '').toLowerCase();
    if (/trouser|pants|short/.test(n)) return { set: TROUSER_BONES, isBodice: false };
    if (/sleeve/.test(n)) {
      if (/-1|right/.test(n)) return { set: RIGHT_SLEEVE_BONES, isBodice: false };
      if (/1|left/.test(n)) return { set: LEFT_SLEEVE_BONES, isBodice: false };
      const pos = g.attributes.position;
      let sumX = 0;
      for (let i = 0; i < pos.count; i++) sumX += pos.getX(i);
      return { set: sumX < 0 ? RIGHT_SLEEVE_BONES : LEFT_SLEEVE_BONES, isBodice: false };
    }
    if (/bodice|tank|shirt|sweater|jacket|cardigan|hoodie/.test(n)) {
      return { set: BODICE_BONES, isBodice: true };
    }
    return null;
  };

  const transferNearestBodyWeights = (g, filter) => {
    if (!bodyRef || bodyRef.n === 0) return false;
    const pos = g.attributes.position;
    const sIdx = g.attributes.skinIndex;
    const sWt = g.attributes.skinWeight;
    const { n, xyz, idx4, wt4 } = bodyRef;
    const shX = (body?.shoulderX ?? 0.45) * 0.72;
    const shYMin = hipY + trunk * 0.68;
    const allowedSet = filter?.set || null;
    const isBodice = Boolean(filter?.isBodice);

    const isAllowed = j => {
      if (!allowedSet) return true;
      const primary = idx4[j * 4];
      if (allowedSet.has(primary)) return true;
      if (isBodice && (primary === 16 || primary === 17)) {
        const bx = xyz[j * 3];
        const by = xyz[j * 3 + 1];
        return by > shYMin && Math.abs(bx) > shX;
      }
      return false;
    };

    for (let i = 0; i < pos.count; i++) {
      const x = pos.getX(i);
      const y = pos.getY(i);
      const z = pos.getZ(i);
      let best = -1;
      let bestD = Infinity;
      for (let j = 0; j < n; j++) {
        if (!isAllowed(j)) continue;
        const dx = x - xyz[j * 3];
        const dy = y - xyz[j * 3 + 1];
        const dz = z - xyz[j * 3 + 2];
        const d = dx * dx + dy * dy + dz * dz;
        if (d < bestD) {
          bestD = d;
          best = j;
        }
      }
      if (best < 0) {
        best = 0;
        for (let j = 0; j < n; j++) {
          const dx = x - xyz[j * 3];
          const dy = y - xyz[j * 3 + 1];
          const dz = z - xyz[j * 3 + 2];
          const d = dx * dx + dy * dy + dz * dz;
          if (d < bestD) {
            bestD = d;
            best = j;
          }
        }
      }
      const o = best * 4;
      sIdx.setXYZW(i, idx4[o], idx4[o + 1], idx4[o + 2], idx4[o + 3]);
      sWt.setXYZW(i, wt4[o], wt4[o + 1], wt4[o + 2], wt4[o + 3]);
    }
    sIdx.needsUpdate = true;
    sWt.needsUpdate = true;
    return true;
  };

  const applySkirtWeightsAndClearance = (g) => {
    const pos = g.attributes.position;
    const sIdx = new Uint16Array(pos.count * 4);
    const sWt = new Float32Array(pos.count * 4);
    for (let i = 0; i < pos.count; i++) {
      let px = pos.getX(i);
      const py = pos.getY(i);
      let pz = pos.getZ(i);
      const drop = Math.max(0, hipY - py);
      if (drop > 0.01) {
        const r = Math.hypot(px, pz) || 1;
        const pad = 0.022 * smooth(drop / 0.18);
        px += (px / r) * pad;
        pz += (pz / r) * pad;
        pos.setXYZ(i, px, py, pz);
      }
      const thighBlend = smooth((hipY - 0.02 - py) / Math.max(0.12, leg * 0.35));
      const hipBone = px >= 0 ? 1 : 2; // left_hip=+X, right_hip=-X
      const midBlend = smooth(1 - Math.abs(px) / 0.09) * 0.5;
      if (midBlend > 0.05) {
        const otherHip = px >= 0 ? 2 : 1;
        const wHipA = thighBlend * (1 - midBlend);
        const wHipB = thighBlend * midBlend;
        const wPelv = 1 - thighBlend;
        sIdx[i * 4] = 0; sWt[i * 4] = wPelv;
        sIdx[i * 4 + 1] = hipBone; sWt[i * 4 + 1] = wHipA;
        sIdx[i * 4 + 2] = otherHip; sWt[i * 4 + 2] = wHipB;
      } else {
        sIdx[i * 4] = 0; sWt[i * 4] = 1 - thighBlend;
        sIdx[i * 4 + 1] = hipBone; sWt[i * 4 + 1] = thighBlend;
      }
    }
    pos.needsUpdate = true;
    g.setAttribute('skinIndex', new T.Uint16BufferAttribute(sIdx, 4));
    g.setAttribute('skinWeight', new T.Float32BufferAttribute(sWt, 4));
  };

  const isSkirtLike = name => /skirt|dress|ruffle/i.test(name || '');
  const isTightGarment = name => /bodice|sleeve|trouser|pants|short|tank|shirt|sweater|jacket|cardigan|hoodie/i.test(name || '');

  // Transfer body weights onto already-skinned tight garments
  for (const sm of skinnedMeshes) {
    if (sm === unifiedBodyMesh || sm.name === 'Portrait' || sm.name === 'BaseBriefs' || sm.name === 'BaseBandeau') continue;
    if (isSkirtLike(sm.name)) {
      applySkirtWeightsAndClearance(sm.geometry);
    } else if (isTightGarment(sm.name)) {
      transferNearestBodyWeights(sm.geometry, allowedBonesForGarment(sm.name, sm.geometry));
    }
  }

  // Convert garment meshes attached directly to hips/chest (skirts, dresses, bodices, collars)
  // into SkinnedMeshes bound to the exact same unified 25-bone skeleton!
  for (const { mesh } of staticGarmentMeshes) {
    const g = mesh.geometry;
    const meshToRoot = new T.Matrix4().multiplyMatrices(rootInv, mesh.matrixWorld);
    const pos = g.attributes.position;
    const v = new T.Vector3();
    for (let i = 0; i < pos.count; i++) {
      v.fromBufferAttribute(pos, i).applyMatrix4(meshToRoot);
      pos.setXYZ(i, v.x, v.y, v.z);
    }
    if (g.attributes.normal) {
      const nMat = new T.Matrix3().getNormalMatrix(meshToRoot);
      const nAttr = g.attributes.normal;
      for (let i = 0; i < nAttr.count; i++) {
        v.fromBufferAttribute(nAttr, i).applyMatrix3(nMat).normalize();
        nAttr.setXYZ(i, v.x, v.y, v.z);
      }
    }
    pos.needsUpdate = true;
    if (isSkirtLike(mesh.name)) {
      applySkirtWeightsAndClearance(g);
    } else {
      const sIdx = new Uint16Array(pos.count * 4);
      const sWt = new Float32Array(pos.count * 4);
      for (let i = 0; i < pos.count; i++) {
        const py = pos.getY(i);
        const tw = distributeTorsoWeights(py, hipY, trunk);
        tw.sort((a, b) => b[1] - a[1]);
        const top = tw.slice(0, 4);
        let sum = 0;
        for (const [, w] of top) sum += w;
        for (let k = 0; k < top.length; k++) {
          sIdx[i * 4 + k] = top[k][0];
          sWt[i * 4 + k] = sum > 1e-6 ? top[k][1] / sum : (k === 0 ? 1 : 0);
        }
      }
      g.setAttribute('skinIndex', new T.Uint16BufferAttribute(sIdx, 4));
      g.setAttribute('skinWeight', new T.Float32BufferAttribute(sWt, 4));
      if (isTightGarment(mesh.name)) {
        transferNearestBodyWeights(g, allowedBonesForGarment(mesh.name, g));
      }
    }
    const skMesh = new T.SkinnedMesh(g, mesh.material);
    skMesh.name = mesh.name;
    skMesh.castShadow = mesh.castShadow;
    skMesh.receiveShadow = mesh.receiveShadow;
    skMesh.frustumCulled = false;
    skMesh.morphTargetInfluences = mesh.morphTargetInfluences;
    skMesh.morphTargetDictionary = mesh.morphTargetDictionary;
    root.add(skMesh);
    skMesh.bind(unifiedSkeleton, new T.Matrix4());
    mesh.parent?.remove(mesh);
  }

  // Remove legacy Group rig hierarchy now that everything lives under `pelvis`
  root.remove(hips);

  // Update rig references to point to the SMPL-H bones
  rig.hips = pelvis;
  rig.chest = spine3;
  rig.neck = neckBone;
  rig.head = headBone;
  rig.jaw = jawBone;
  rig.eyes = [eyeRightBone, eyeLeftBone];
  rig.smplBones = bones;
  rig.smplSkeleton = unifiedSkeleton;
  rig.smplRestPose = captureSmplRestPose(rig, bones);
  rig.hairGuides = hairGuides;
  rig.hairConfig = hairConfig;
  rig.arms = [
    { s: -1, upper: sArmR.shoulder, elbow: sArmR.elbow, wrist: sArmR.wrist, hand: armR.hand },
    { s: 1, upper: sArmL.shoulder, elbow: sArmL.elbow, wrist: sArmL.wrist, hand: armL.hand },
  ];
  rig.legs = [
    { s: -1, thigh: sLegR.hip, knee: sLegR.knee, ankle: sLegR.ankle, foot: sLegR.foot },
    { s: 1, thigh: sLegL.hip, knee: sLegL.knee, ankle: sLegL.ankle, foot: sLegL.foot },
  ];

  root.updateMatrixWorld(true);
  return rig;
}

// Compute canonical rest pose metadata (bone world positions + local quaternions/translations)
// for HY-Motion 1.0 -> Blender retargeting.
export function captureSmplRestPose(rig, bones) {
  rig.root.updateMatrixWorld(true);
  const rootInv = rig.root.matrixWorld.clone().invert();
  const worldPos = new T.Vector3();
  const worldQuat = new T.Quaternion();
  const localMat = new T.Matrix4();
  const entryList = [];
  for (const b of bones) {
    localMat.multiplyMatrices(rootInv, b.matrixWorld);
    worldPos.setFromMatrixPosition(localMat);
    worldQuat.setFromRotationMatrix(localMat);
    entryList.push({
      name: b.name,
      parent: b.parent?.isBone ? b.parent.name : null,
      rest_position: [worldPos.x, worldPos.y, worldPos.z].map(n => Number(n.toFixed(6))),
      local_position: [b.position.x, b.position.y, b.position.z].map(n => Number(n.toFixed(6))),
      rest_quat_xyzw: [worldQuat.x, worldQuat.y, worldQuat.z, worldQuat.w].map(n => Number(n.toFixed(6))),
    });
  }
  return entryList;
}
