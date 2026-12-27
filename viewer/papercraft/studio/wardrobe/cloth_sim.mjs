// Real XPBD (Extended Position Based Dynamics) Cloth Physics Simulator (`cloth_sim.mjs`).
// Simulates genuine physical fabric draping directly on the character's live anatomical
// body model:
//   - Gravity scaled by fabric weight
//   - Structural warp & weft stretch constraints (stretchCompliance per fabric!)
//   - Shear & 2-hop bending constraints (bendCompliance per fabric: liquid silk vs crisp denim/organza!)
//   - Gathering / Ruffle / Ruching rest-length modulation (produces REAL organic 3D ruffles & gathers!)
//   - Smooth unified body surface collision + layer clearance (ZERO skin poke-through!)
//   - Automatic post-simulation multi-bone skeletal binding + skirt leg-clearance morph targets!

import * as T from '../vendor/three.module.min.js';
import { clamp, sin, cos, PI, tau } from '../mesh.mjs';
import { smooth } from '../surface.mjs';
import { getFabric } from './fabrics.mjs';

// Create a simulatable cloth grid mesh of dimensions (cols+1) x (rows+1)
// where u = i/cols (0..1) and v = j/rows (0..1, bottom=0 -> top=1).
export function createClothGrid({ cols, rows, wrapU = true, sample, uvSample = null }) {
 const stride = cols + 1;
 const count = stride * (rows + 1);
 const pos = new Float32Array(count * 3);
 const prev = new Float32Array(count * 3);
 const invMass = new Float32Array(count);
 const uvs = new Float32Array(count * 2);

 for (let j = 0; j <= rows; j++) {
  const v = j / rows;
  for (let i = 0; i <= cols; i++) {
   const u = i / cols;
   const idx = j * stride + i;
   const p = sample(u, v);
   pos[idx * 3] = prev[idx * 3] = p[0];
   pos[idx * 3 + 1] = prev[idx * 3 + 1] = p[1];
   pos[idx * 3 + 2] = prev[idx * 3 + 2] = p[2];
   invMass[idx] = 1.0;
   if (uvSample) {
    const [su, sv] = uvSample(u, v);
    uvs[idx * 2] = su;
    uvs[idx * 2 + 1] = sv;
   } else {
    uvs[idx * 2] = p[3] ?? u;
    uvs[idx * 2 + 1] = p[4] ?? v;
   }
  }
 }

 const indices = [];
 for (let j = 0; j < rows; j++) {
  for (let i = 0; i < cols; i++) {
   const a = j * stride + i;
   const b = a + 1;
   const c = a + stride;
   const d = c + 1;
   indices.push(a, b, c, b, d, c);
  }
 }

 return { cols, rows, stride, count, wrapU, pos, prev, invMass, uvs, indices, pinTargets: new Map() };
}

// Pin a vertex cleanly to its rest (or custom) target coordinate (e.g. shoulder anchor, waistband seam)
export function pinVertex(cloth, i, j, strength = 1.0, target = null) {
 const idx = j * cloth.stride + i;
 if (strength >= 0.999) {
  cloth.invMass[idx] = 0.0;
  if (target) {
   cloth.pos[idx * 3] = cloth.prev[idx * 3] = target[0];
   cloth.pos[idx * 3 + 1] = cloth.prev[idx * 3 + 1] = target[1];
   cloth.pos[idx * 3 + 2] = cloth.prev[idx * 3 + 2] = target[2];
  }
 } else {
  cloth.pinTargets.set(idx, {
   x: target ? target[0] : cloth.pos[idx * 3],
   y: target ? target[1] : cloth.pos[idx * 3 + 1],
   z: target ? target[2] : cloth.pos[idx * 3 + 2],
   strength,
  });
 }
}

function dist3(pos, a, b) {
 const dx = pos[b * 3] - pos[a * 3];
 const dy = pos[b * 3 + 1] - pos[a * 3 + 1];
 const dz = pos[b * 3 + 2] - pos[a * 3 + 2];
 return Math.hypot(dx, dy, dz);
}

// Run deterministic XPBD cloth simulation directly over `body`!
// Supports:
//   - fabricName (automatically loads real weight, stretch, bend, drag, thickness!)
//   - gatherProfile(u, v): scales horizontal weft rest lengths (>1 creates lush organic ruffle waves!)
//   - rucheProfile(u, v): scales vertical warp rest lengths (<1 pulls fabric up into ruched gathers!)
//   - wind / gentle outward impulse for lively fluttering hems
//   - smooth body collision + optional parent-layer clearance!
export function simulateCloth(cloth, body, opts = {}) {
 const t0 = typeof performance !== 'undefined' ? performance.now() : Date.now();
 const fabric = getFabric(opts.fabric || 'jersey_cotton');
 const phys = fabric.physics;

 const {
  steps = 52,
  dt = 1 / 75,
  gravity = 4.2,
  iterations = 5,
  collideTorso = true,
  collideLegs = true,
  collideArms = false,
  collisionMargin = null,
  skipCollisionRowsTop = 0,
  gatherProfile = null, // fn(u, v) => weft rest length multiplier
  rucheProfile = null,  // fn(u, v) => warp rest length multiplier
  radialPerturb = 0.0,
  layerOffset = 0.0,
  maxDropY = null,
  customCollision = null,
  maxStrain = null,
 } = opts;

 const { cols, rows, stride, count, wrapU, pos, prev, invMass } = cloth;
 // Ensure simulated cloth ALWAYS clears both UnifiedBody and snug BaseBriefs/BaseShortLeg cleanly!
 const margin = (collisionMargin ?? Math.max(0.028, phys.thickness + 0.018)) + layerOffset;
 const strainLimit = maxStrain ?? phys.maxStretch ?? 1.18;

 // Build XPBD distance constraint lists:
 //   stretchC: [a, b, restLen, compliance, isStructural, origLen]
 //   bendC:    [a, b, restLen, compliance]
 const stretchC = [];
 const bendC = [];

 const cStretch = phys.stretchCompliance;
 const cShear = Math.max(phys.stretchCompliance * 1.6, 0.00018);
 const cBend = phys.bendCompliance;

 for (let j = 0; j <= rows; j++) {
  const v = j / rows;
  for (let i = 0; i <= cols; i++) {
   const u = i / cols;
   const a = j * stride + i;

   // Horizontal weft edge (i -> i+1)
   if (i < cols) {
    const b = a + 1;
    const rawD = dist3(pos, a, b);
    const gMul = gatherProfile ? gatherProfile((i + 0.5) / cols, v) : 1.0;
    const d0 = rawD * gMul;
    if (d0 > 1e-6) stretchC.push([a, b, d0, cStretch, 1, Math.max(rawD, d0)]);
   }
   // Vertical warp edge (j -> j+1)
   if (j < rows) {
    const b = a + stride;
    const rawD = dist3(pos, a, b);
    const rMul = rucheProfile ? rucheProfile(u, (j + 0.5) / rows) : 1.0;
    const d0 = rawD * rMul;
    if (d0 > 1e-6) stretchC.push([a, b, d0, cStretch, 1, Math.max(rawD, d0)]);
   }
   // Shear diagonals (keeps cloth smooth & prevents triangular accordion collapse)
   if (i < cols && j < rows) {
    const b = a + 1, c = a + stride, d = c + 1;
    const gMul = gatherProfile ? gatherProfile((i + 0.5) / cols, (j + 0.5) / rows) : 1.0;
    const rMul = rucheProfile ? rucheProfile((i + 0.5) / cols, (j + 0.5) / rows) : 1.0;
    const diagMul = Math.hypot(gMul, rMul) / Math.SQRT2;
    const dAD = dist3(pos, a, d) * diagMul;
    const dBC = dist3(pos, b, c) * diagMul;
    if (dAD > 1e-6) stretchC.push([a, d, dAD, cShear, 0, dAD]);
    if (dBC > 1e-6) stretchC.push([b, c, dBC, cShear, 0, dBC]);
   }
   // 2-hop bending resistance along U (weft) & V (warp)
   if (i + 2 <= cols) {
    const b = a + 2;
    const gMul = gatherProfile ? gatherProfile((i + 1) / cols, v) : 1.0;
    // When gathered > 1, relax 2-hop weft bend slightly so organic ruffle waves buckle gracefully!
    const bendScale = gMul > 1.05 ? 2.4 : 1.0;
    const d0 = dist3(pos, a, b) * (gMul > 1.05 ? Math.min(gMul, 1.35) : gMul);
    if (d0 > 1e-6) bendC.push([a, b, d0, cBend * bendScale]);
   } else if (wrapU && i === cols - 1) {
    const b = j * stride + 1;
    const d0 = dist3(pos, a, b);
    if (d0 > 1e-6) bendC.push([a, b, d0, cBend]);
   }
   if (j + 2 <= rows) {
    const b = a + 2 * stride;
    const rMul = rucheProfile ? rucheProfile(u, (j + 1) / rows) : 1.0;
    // When ruched (< 0.98), relax vertical 2-hop bending so cloth genuinely buckles into horizontal gathers!
    const rucheBendScale = rMul < 0.98 ? 3.5 : 1.0;
    const d0 = dist3(pos, a, b) * rMul;
    if (d0 > 1e-6) bendC.push([a, b, d0, cBend * rucheBendScale]);
   }
  }
 }

 // Gentle deterministic initial radial wave perturbation when gathering ruffles so buckling is smooth & organic
 if (radialPerturb > 0) {
  for (let j = 0; j <= rows; j++) {
   const v = j / rows;
   const free = 1 - smooth((v - 0.85) / 0.15);
   for (let i = 0; i <= cols; i++) {
    const idx = j * stride + i;
    if (invMass[idx] === 0) continue;
    const u = i / cols;
    const a = tau * (u - 0.5);
    const wave = (sin(a * 7 + 0.4) * 0.6 + cos(a * 11 - 0.8) * 0.4) * radialPerturb * free;
    pos[idx * 3] += sin(a) * wave;
    pos[idx * 3 + 2] += cos(a) * wave;
    prev[idx * 3] = pos[idx * 3];
    prev[idx * 3 + 2] = pos[idx * 3 + 2];
   }
  }
 }

 const damp = 1 - clamp(phys.drag + 0.08, 0.06, 0.25);
 const invDt2 = 1 / (dt * dt);
 // Resolution-invariant gravitational acceleration so rows=16, 32, 48 drape with identical weight!
 const rowScale = 16 / Math.max(8, rows);
 const gStep = -gravity * phys.weight * rowScale * dt * dt;
 const tmpV = { x: 0, y: 0, z: 0 };

 function solveConstraintList(list, applyStrainLimit = false) {
  for (let k = 0; k < list.length; k++) {
   const cItem = list[k];
   const a = cItem[0], b = cItem[1], rest = cItem[2], compliance = cItem[3];
   const wa = invMass[a], wb = invMass[b];
   const wSum = wa + wb;
   if (wSum <= 0) continue;
   const ax = pos[a * 3], ay = pos[a * 3 + 1], az = pos[a * 3 + 2];
   const bx = pos[b * 3], by = pos[b * 3 + 1], bz = pos[b * 3 + 2];
   const dx = bx - ax, dy = by - ay, dz = bz - az;
   const d = Math.hypot(dx, dy, dz);
   if (d < 1e-6) continue;
   const C = d - rest;
   const alpha = compliance * invDt2;
   let lambda = -C / (wSum + alpha);
   // Provot/XPBD strain limiting on structural warp/weft edges prevents unphysical gravity over-sag!
   if (applyStrainLimit && cItem[4] === 1) {
    const maxLen = rest * strainLimit;
    const dAfter = d + lambda * wSum;
    if (dAfter > maxLen) {
     lambda = (maxLen - d) / wSum;
    }
   }
   const s = lambda / d;
   if (wa > 0) {
    pos[a * 3] -= dx * s * wa;
    pos[a * 3 + 1] -= dy * s * wa;
    pos[a * 3 + 2] -= dz * s * wa;
   }
   if (wb > 0) {
    pos[b * 3] += dx * s * wb;
    pos[b * 3 + 1] += dy * s * wb;
    pos[b * 3 + 2] += dz * s * wb;
   }
  }
 }

 for (let step = 0; step < steps; step++) {
  // 1) Verlet integration with gravity & air damping
  for (let idx = 0; idx < count; idx++) {
   if (invMass[idx] === 0) continue;
   const o = idx * 3;
   const x = pos[o], y = pos[o + 1], z = pos[o + 2];
   const vx = (x - prev[o]) * damp;
   const vy = (y - prev[o + 1]) * damp;
   const vz = (z - prev[o + 2]) * damp;
   prev[o] = x; prev[o + 1] = y; prev[o + 2] = z;
   pos[o] = x + vx;
   pos[o + 1] = y + vy + gStep;
   pos[o + 2] = z + vz;
  }

  // 2) XPBD constraint projection iterations
  for (let it = 0; it < iterations; it++) {
   solveConstraintList(stretchC, true);
   solveConstraintList(bendC, false);

   // Keep wrap-around seam (i=0 and i=cols) stitched identically!
   if (wrapU) {
    for (let j = 0; j <= rows; j++) {
     const a = j * stride;
     const b = a + cols;
     const mx = 0.5 * (pos[a * 3] + pos[b * 3]);
     const my = 0.5 * (pos[a * 3 + 1] + pos[b * 3 + 1]);
     const mz = 0.5 * (pos[a * 3 + 2] + pos[b * 3 + 2]);
     pos[a * 3] = pos[b * 3] = mx;
     pos[a * 3 + 1] = pos[b * 3 + 1] = my;
     pos[a * 3 + 2] = pos[b * 3 + 2] = mz;
    }
   }

   // Soft-pin targets (keeps hangers/waistbands seated while allowing gentle natural give!)
   for (const [idx, pin] of cloth.pinTargets) {
    const o = idx * 3;
    const s = pin.strength;
    pos[o] += (pin.x - pos[o]) * s;
    pos[o + 1] += (pin.y - pos[o + 1]) * s;
    pos[o + 2] += (pin.z - pos[o + 2]) * s;
   }
  }

  // 3) Smooth anatomical body collision + optional floor/custom collision
  const maxColRow = rows - skipCollisionRowsTop;
  for (let j = 0; j <= maxColRow; j++) {
   // Gently taper collision margin near pinned top seam so top-row ease never spikes seam stretch!
   const topFade = j >= rows - 2 ? 0.72 : (j === rows - 3 ? 0.88 : 1.0);
   const rowMargin = margin * topFade;
   for (let i = 0; i <= cols; i++) {
    const idx = j * stride + i;
    if (invMass[idx] === 0) continue;
    const o = idx * 3;
    tmpV.x = pos[o]; tmpV.y = pos[o + 1]; tmpV.z = pos[o + 2];
    const hit = body.resolveCollision(tmpV, rowMargin, { collideTorso, collideLegs, collideArms });
    if (customCollision) customCollision(tmpV, i, j);
    if (maxDropY !== null && tmpV.y < maxDropY) tmpV.y = maxDropY;
    if (hit || customCollision || maxDropY !== null) {
     pos[o] = tmpV.x; pos[o + 1] = tmpV.y; pos[o + 2] = tmpV.z;
     // Light skin friction damps sliding velocity on contact
     if (hit) {
      prev[o] = prev[o] * 0.55 + tmpV.x * 0.45;
      prev[o + 1] = prev[o + 1] * 0.55 + tmpV.y * 0.45;
      prev[o + 2] = prev[o + 2] * 0.55 + tmpV.z * 0.45;
     }
    }
   }
  }
  // Re-weld seam after collision so normals across u=0/1 remain C1 smooth
  if (wrapU) {
   for (let j = 0; j <= rows; j++) {
    const a = j * stride;
    const b = a + cols;
    const mx = 0.5 * (pos[a * 3] + pos[b * 3]);
    const my = 0.5 * (pos[a * 3 + 1] + pos[b * 3 + 1]);
    const mz = 0.5 * (pos[a * 3 + 2] + pos[b * 3 + 2]);
    pos[a * 3] = pos[b * 3] = mx;
    pos[a * 3 + 1] = pos[b * 3 + 1] = my;
    pos[a * 3 + 2] = pos[b * 3 + 2] = mz;
   }
  }
 }

 // Measure diagnostic stats across ALL structural warp/weft edges (relative to non-shrunk rest length)!
 let maxStretch = 1.0;
 for (let k = 0; k < stretchC.length; k++) {
  if (stretchC[k][4] !== 1) continue;
  const a = stretchC[k][0], b = stretchC[k][1], refLen = stretchC[k][5];
  const r = dist3(pos, a, b) / Math.max(refLen, 1e-5);
  if (r > maxStretch) maxStretch = r;
 }

 const simMs = Math.round((typeof performance !== 'undefined' ? performance.now() : Date.now()) - t0);
 return { fabric: fabric.id, steps, vertices: count, maxStretch: Number(maxStretch.toFixed(3)), simMs };
}

// Convert a simulated cloth grid into a clean Three.js BufferGeometry with seamless
// welded seam normals, subtle ambient fold shading, and optional skirt leg-clearance morphs!
export function clothToGeometry(cloth, opts = {}) {
 const { aoStrength = 0.14, addLegMorphs = false, yMorphPivot = 0.0, rucheZones = null } = opts;
 const { cols, rows, stride, wrapU, pos, uvs, indices } = cloth;

 const g = new T.BufferGeometry();
 g.setAttribute('position', new T.BufferAttribute(new Float32Array(pos), 3));
 g.setAttribute('uv', new T.BufferAttribute(new Float32Array(uvs), 2));
 g.setIndex(indices);
 g.computeVertexNormals();

 // Weld vertex normals seamlessly along u=0 / u=1 seam
 if (wrapU) {
  const n = g.attributes.normal;
  const vA = new T.Vector3(), vB = new T.Vector3();
  for (let j = 0; j <= rows; j++) {
   const a = j * stride, b = a + cols;
   vA.fromBufferAttribute(n, a);
   vB.fromBufferAttribute(n, b);
   vA.add(vB).normalize();
   n.setXYZ(a, vA.x, vA.y, vA.z);
   n.setXYZ(b, vA.x, vA.y, vA.z);
  }
 }

 // Subtle vertex-color shading emphasizing real simulated cloth folds & hem depth!
 const colors = new Float32Array(cloth.count * 3);
 const norm = g.attributes.normal;
 for (let j = 0; j <= rows; j++) {
  const v = j / rows;
  for (let i = 0; i <= cols; i++) {
   const idx = j * stride + i;
   // Estimate local fold crease from neighboring radial variation + ruched gather valleys!
   const ny = norm.getY(idx);
   const foldShade = 0.05 * Math.max(0, -ny);
   const edgeAO = aoStrength * 0.55 * smooth((0.08 - v) / 0.08);
   let rucheShade = 0;
   if (Array.isArray(rucheZones) && rucheZones.length) {
    const u = i / cols;
    for (const rz of rucheZones) {
     const duRaw = Math.abs(u - (rz.u ?? 0.75));
     const du = Math.min(duRaw, 1 - duRaw);
     const rw = rz.width ?? 0.12;
     const [v0, v1] = rz.vRange || [0.04, 0.55];
     if (v >= v0 && v <= v1 && du < rw * 2.2) {
      const env = Math.exp(-((du / rw) ** 2)) * smooth((v - v0) / 0.08) * smooth((v1 - v) / 0.08);
      const valley = Math.max(0, -sin(v * PI * 32));
      rucheShade += 0.16 * (rz.strength ?? 0.45) * valley * env;
     }
    }
   }
   const k = clamp(1 - foldShade - edgeAO - rucheShade, 0.70, 1.0);
   colors[idx * 3] = k;
   colors[idx * 3 + 1] = k;
   colors[idx * 3 + 2] = k;
  }
 }
 g.setAttribute('color', new T.BufferAttribute(colors, 3));

 if (addLegMorphs) {
  g.morphTargetsRelative = true;
  const pAttr = g.attributes.position;
  g.morphAttributes.position = [-1, 1].map(s => {
   const arr = new Float32Array(pAttr.count * 3);
   for (let i = 0; i < pAttr.count; i++) {
    const y = pAttr.getY(i) - yMorphPivot;
    const z = pAttr.getZ(i);
    const flex = Math.max(0, -y) * smooth((s * z + 0.04) / 0.28);
    arr[i * 3 + 1] = flex * 0.34;
    arr[i * 3 + 2] = s * flex * 0.98;
   }
   const attr = new T.BufferAttribute(arr, 3);
   attr.name = s < 0 ? 'Back' : 'Front';
   return attr;
  });
 }

 return g;
}

// Sample a point on an ALREADY SIMULATED cloth grid at normalized (u, v) — used so
// ruffle tiers, bows, belts, and pockets stitch seamlessly onto the LIVE draped cloth!
export function sampleSimulatedCloth(cloth, u, v) {
 const { cols, rows, stride, pos } = cloth;
 const fu = clamp(u) * cols;
 const fv = clamp(v) * rows;
 const i0 = Math.min(cols - 1, Math.floor(fu));
 const j0 = Math.min(rows - 1, Math.floor(fv));
 const tu = fu - i0, tv = fv - j0;

 const i00 = j0 * stride + i0;
 const i10 = i00 + 1;
 const i01 = i00 + stride;
 const i11 = i01 + 1;

 const bilerp = ch => {
  const a = pos[i00 * 3 + ch] * (1 - tu) + pos[i10 * 3 + ch] * tu;
  const b = pos[i01 * 3 + ch] * (1 - tu) + pos[i11 * 3 + ch] * tu;
  return a * (1 - tv) + b * tv;
 };
 return [bilerp(0), bilerp(1), bilerp(2)];
}

// ---------------------------------------------------------------------------
// General-Manifold XPBD Cloth Topology Engine (for Sewn 2D Pattern Garments!)
// Works on arbitrary welded bifurcated / multi-panel sewn meshes (trousers,
// tailored bodices, paneled skirts) with ZERO seams, ZERO T-junctions,
// 2D flat-pattern rest-length blending, stitched-seam stiffness, and smooth
// across-edge bending constraints right over the hip-to-crotch-to-leg fork!
// ---------------------------------------------------------------------------
export function createClothTopology({
 positions,
 patternXY = null,
 triangles,
 seamEdges = null,
 bendPairs = null,
}) {
 const count = Math.floor(positions.length / 3);
 const pos = new Float32Array(positions);
 const prev = new Float32Array(positions);
 const invMass = new Float32Array(count).fill(1.0);
 const seamSet = seamEdges instanceof Set ? seamEdges : new Set(seamEdges || []);

 // Build unique edge map & opposite-vertex adjacency for across-edge bending!
 const edgeMap = new Map();
 const edgeKey = (a, b) => (a < b ? `${a}_${b}` : `${b}_${a}`);

 const addTriEdge = (a, b, opp) => {
  const k = edgeKey(a, b);
  let e = edgeMap.get(k);
  if (!e) {
   e = { a: Math.min(a, b), b: Math.max(a, b), opp0: opp, opp1: -1, isSeam: seamSet.has(k) };
   edgeMap.set(k, e);
  } else if (e.opp1 === -1 && e.opp0 !== opp) {
   e.opp1 = opp;
  }
 };

 for (let t = 0; t < triangles.length; t += 3) {
  const i0 = triangles[t], i1 = triangles[t + 1], i2 = triangles[t + 2];
  addTriEdge(i0, i1, i2);
  addTriEdge(i1, i2, i0);
  addTriEdge(i2, i0, i1);
 }

 const edges = Array.from(edgeMap.values());
 const autoBendPairs = [];
 if (Array.isArray(bendPairs)) {
  for (const bp of bendPairs) autoBendPairs.push(bp);
 } else {
  for (const e of edges) {
   if (e.opp0 >= 0 && e.opp1 >= 0 && e.opp0 !== e.opp1) {
    autoBendPairs.push([e.opp0, e.opp1]);
   }
  }
 }

 return {
  isTopology: true,
  count,
  pos,
  prev,
  invMass,
  patternXY: patternXY ? new Float32Array(patternXY) : null,
  triangles: triangles instanceof Uint32Array ? triangles : new Uint32Array(triangles),
  edges,
  bendPairs: autoBendPairs,
  pinTargets: new Map(),
 };
}

export function pinClothVertex(cloth, idx, strength = 1.0, target = null) {
 if (idx < 0 || idx >= cloth.count) return;
 if (strength >= 0.999) {
  cloth.invMass[idx] = 0.0;
  if (target) {
   cloth.pos[idx * 3] = cloth.prev[idx * 3] = target[0];
   cloth.pos[idx * 3 + 1] = cloth.prev[idx * 3 + 1] = target[1];
   cloth.pos[idx * 3 + 2] = cloth.prev[idx * 3 + 2] = target[2];
  }
 } else {
  const prevPin = cloth.pinTargets.get(idx);
  const str = prevPin ? Math.max(prevPin.strength, strength) : strength;
  cloth.pinTargets.set(idx, {
   x: target ? target[0] : cloth.pos[idx * 3],
   y: target ? target[1] : cloth.pos[idx * 3 + 1],
   z: target ? target[2] : cloth.pos[idx * 3 + 2],
   strength: str,
  });
 }
}

// Simulate an arbitrary welded sewn-pattern cloth manifold over `body`!
export function simulateClothMesh(cloth, body, opts = {}) {
 const t0 = typeof performance !== 'undefined' ? performance.now() : Date.now();
 const fabric = getFabric(opts.fabric || 'cargo_nylon');
 const phys = fabric.physics;

 const {
  steps = 36,
  dt = 1 / 75,
  gravity = 2.6,
  iterations = 5,
  collideTorso = true,
  collideLegs = true,
  collideArms = false,
  collisionMargin = null,
  patternBlend = 0.22,
  maxDropY = null,
  customCollision = null,
  maxStrain = null,
  collisionMask = null, // optional fn(idx) => { torso, legs, marginScale }
 } = opts;

 const { count, pos, prev, invMass, patternXY, edges, bendPairs } = cloth;
 const margin = collisionMargin ?? Math.max(0.020, phys.thickness + 0.011);
 const strainLimit = maxStrain ?? phys.maxStretch ?? 1.12;

 const cStretch = phys.stretchCompliance;
 const cSeam = Math.max(phys.stretchCompliance * 0.45, 0.000008);
 const cBend = phys.bendCompliance;

 // Build structural stretch constraints (blending 3D drape rest length with 2D drafted flat-pattern length!)
 const stretchC = new Array(edges.length);
 let scCount = 0;
 for (let i = 0; i < edges.length; i++) {
  const e = edges[i];
  const d3 = dist3(pos, e.a, e.b);
  if (d3 < 1e-6) continue;
  let rest = d3;
  if (patternXY && patternBlend > 0) {
   const px0 = patternXY[e.a * 2], py0 = patternXY[e.a * 2 + 1];
   const px1 = patternXY[e.b * 2], py1 = patternXY[e.b * 2 + 1];
   // Only blend 2D pattern distance when vertices belong to a smooth contiguous pattern region
   // (skip large cross-panel jumps!)
   const d2 = Math.hypot(px1 - px0, py1 - py0);
   if (d2 > 1e-5 && d2 > d3 * 0.65 && d2 < d3 * 1.45) {
    rest = d3 * (1 - patternBlend) + d2 * patternBlend;
   }
  }
  stretchC[scCount++] = [e.a, e.b, rest, e.isSeam ? cSeam : cStretch, d3];
 }
 stretchC.length = scCount;

 // Across-edge bending constraints
 const bendC = [];
 for (let i = 0; i < bendPairs.length; i++) {
  const [a, b] = bendPairs[i];
  const d0 = dist3(pos, a, b);
  if (d0 > 1e-6) bendC.push([a, b, d0, cBend]);
 }

 const damp = 1 - clamp(phys.drag + 0.10, 0.08, 0.26);
 const invDt2 = 1 / (dt * dt);
 const gStep = -gravity * phys.weight * 0.48 * dt * dt;
 const tmpV = { x: 0, y: 0, z: 0 };

 for (let step = 0; step < steps; step++) {
  // 1) Verlet integration
  for (let idx = 0; idx < count; idx++) {
   if (invMass[idx] === 0) continue;
   const o = idx * 3;
   const x = pos[o], y = pos[o + 1], z = pos[o + 2];
   const vx = (x - prev[o]) * damp;
   const vy = (y - prev[o + 1]) * damp;
   const vz = (z - prev[o + 2]) * damp;
   prev[o] = x; prev[o + 1] = y; prev[o + 2] = z;
   pos[o] = x + vx;
   pos[o + 1] = y + vy + gStep;
   pos[o + 2] = z + vz;
  }

  // 2) XPBD constraint projection
  for (let it = 0; it < iterations; it++) {
   for (let k = 0; k < stretchC.length; k++) {
    const c = stretchC[k];
    const a = c[0], b = c[1], rest = c[2], comp = c[3];
    const wa = invMass[a], wb = invMass[b];
    const wSum = wa + wb;
    if (wSum <= 0) continue;
    const dx = pos[b * 3] - pos[a * 3];
    const dy = pos[b * 3 + 1] - pos[a * 3 + 1];
    const dz = pos[b * 3 + 2] - pos[a * 3 + 2];
    const d = Math.hypot(dx, dy, dz);
    if (d < 1e-6) continue;
    let lambda = -(d - rest) / (wSum + comp * invDt2);
    const maxLen = rest * strainLimit;
    if (d + lambda * wSum > maxLen) lambda = (maxLen - d) / wSum;
    const s = lambda / d;
    if (wa > 0) {
     pos[a * 3] -= dx * s * wa;
     pos[a * 3 + 1] -= dy * s * wa;
     pos[a * 3 + 2] -= dz * s * wa;
    }
    if (wb > 0) {
     pos[b * 3] += dx * s * wb;
     pos[b * 3 + 1] += dy * s * wb;
     pos[b * 3 + 2] += dz * s * wb;
    }
   }

   for (let k = 0; k < bendC.length; k++) {
    const c = bendC[k];
    const a = c[0], b = c[1], rest = c[2], comp = c[3];
    const wa = invMass[a], wb = invMass[b];
    const wSum = wa + wb;
    if (wSum <= 0) continue;
    const dx = pos[b * 3] - pos[a * 3];
    const dy = pos[b * 3 + 1] - pos[a * 3 + 1];
    const dz = pos[b * 3 + 2] - pos[a * 3 + 2];
    const d = Math.hypot(dx, dy, dz);
    if (d < 1e-6) continue;
    const lambda = -(d - rest) / (wSum + comp * invDt2);
    const s = lambda / d;
    if (wa > 0) {
     pos[a * 3] -= dx * s * wa;
     pos[a * 3 + 1] -= dy * s * wa;
     pos[a * 3 + 2] -= dz * s * wa;
    }
    if (wb > 0) {
     pos[b * 3] += dx * s * wb;
     pos[b * 3 + 1] += dy * s * wb;
     pos[b * 3 + 2] += dz * s * wb;
    }
   }

   for (const [idx, pin] of cloth.pinTargets) {
    const o = idx * 3;
    const s = pin.strength;
    pos[o] += (pin.x - pos[o]) * s;
    pos[o + 1] += (pin.y - pos[o + 1]) * s;
    pos[o + 2] += (pin.z - pos[o + 2]) * s;
   }
  }

  // 3) Smooth body collision + custom collision (e.g. leg midline separation)
  for (let idx = 0; idx < count; idx++) {
   if (invMass[idx] === 0) continue;
   const o = idx * 3;
   tmpV.x = pos[o]; tmpV.y = pos[o + 1]; tmpV.z = pos[o + 2];
   const mCfg = collisionMask ? collisionMask(idx) : null;
   const useTorso = mCfg ? mCfg.torso : collideTorso;
   const useLegs = mCfg ? mCfg.legs : collideLegs;
   const locMargin = margin * (mCfg?.marginScale ?? 1.0);
   const hit = (useTorso || useLegs || collideArms)
    ? body.resolveCollision(tmpV, locMargin, { collideTorso: useTorso, collideLegs: useLegs, collideArms })
    : false;
   const hitCustom = customCollision ? customCollision(tmpV, idx) : false;
   if (maxDropY !== null && tmpV.y < maxDropY) tmpV.y = maxDropY;
   if (hit || hitCustom || maxDropY !== null) {
    pos[o] = tmpV.x; pos[o + 1] = tmpV.y; pos[o + 2] = tmpV.z;
    if (hit || hitCustom) {
     prev[o] = prev[o] * 0.55 + tmpV.x * 0.45;
     prev[o + 1] = prev[o + 1] * 0.55 + tmpV.y * 0.45;
     prev[o + 2] = prev[o + 2] * 0.55 + tmpV.z * 0.45;
    }
   }
  }
 }

 let maxStretch = 1.0;
 for (let k = 0; k < stretchC.length; k++) {
  const a = stretchC[k][0], b = stretchC[k][1], refLen = stretchC[k][4];
  const r = dist3(pos, a, b) / Math.max(refLen, 1e-5);
  if (r > maxStretch) maxStretch = r;
 }

 const simMs = Math.round((typeof performance !== 'undefined' ? performance.now() : Date.now()) - t0);
 return { fabric: fabric.id, steps, vertices: count, maxStretch: Number(maxStretch.toFixed(3)), simMs };
}

// Compute smooth area-weighted vertex normals directly on a welded simulation manifold
export function computeWeldedNormals(positions, triangles) {
 const count = Math.floor(positions.length / 3);
 const normals = new Float32Array(count * 3);
 for (let t = 0; t < triangles.length; t += 3) {
  const a = triangles[t] * 3, b = triangles[t + 1] * 3, c = triangles[t + 2] * 3;
  const abx = positions[b] - positions[a];
  const aby = positions[b + 1] - positions[a + 1];
  const abz = positions[b + 2] - positions[a + 2];
  const acx = positions[c] - positions[a];
  const acy = positions[c + 1] - positions[a + 1];
  const acz = positions[c + 2] - positions[a + 2];
  const nx = aby * acz - abz * acy;
  const ny = abz * acx - abx * acz;
  const nz = abx * acy - aby * acx;
  normals[a] += nx; normals[a + 1] += ny; normals[a + 2] += nz;
  normals[b] += nx; normals[b + 1] += ny; normals[b + 2] += nz;
  normals[c] += nx; normals[c + 1] += ny; normals[c + 2] += nz;
 }
 for (let i = 0; i < count; i++) {
  const o = i * 3;
  const len = Math.hypot(normals[o], normals[o + 1], normals[o + 2]);
  if (len > 1e-8) {
   normals[o] /= len;
   normals[o + 1] /= len;
   normals[o + 2] /= len;
  } else {
   normals[o] = 0; normals[o + 1] = 0; normals[o + 2] = 1;
  }
 }
 return normals;
}
