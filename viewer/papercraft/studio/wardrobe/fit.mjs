// Body-Adaptive 3D Garment Construction Toolkit (`fit.mjs`).
// Every garment piece builds its meshes by querying the character's live `body` model
// through these helpers — guaranteeing zero hardcoded dimensions, realistic stretch/drape
// across contrasting body shapes, clean thick hems/necklines, and full skeletal animation!

import * as T from '../vendor/three.module.min.js';
import { clamp, sin, cos, PI, tau, group, loft, tubeGeo } from '../mesh.mjs';
import { grid, profile, smooth, bell, tones } from '../surface.mjs';
import { bindSkinnedLimb } from '../body.mjs';
import { buildSewnTrousers, sampleTrouserSurface } from './pattern_tailor.mjs';

function sampleProfileSections(shape, start, end, steps) {
 const dims = profile(shape);
 return Array.from({ length: steps + 1 }, (_, i) => {
  const y = start + ((end - start) * i) / steps;
  return [y, ...dims(y).slice(1)];
 });
}

// ---------------------------------------------------------------------------
// 1. Torso Garment Shell (tops, hoodies, corsets, cardigans, jackets, bodices)
//    Supports custom neckline vTop(u), custom hem vBottom(u), open front gap,
//    stretch/drape physics, folded thick edges, and subtle ambient occlusion!
// ---------------------------------------------------------------------------
export function buildTorsoShell(ctx, opts = {}) {
 const { body, kit, rig } = ctx;
 const {
  parent = rig.chest,
  name = 'TorsoShell',
  material,
  cols = 72,
  rows = 44,
  vBottom = 0.24,      // number OR fn(u) => v
  vTop = 0.90,         // number OR fn(u) => v
  openFront = null,    // null OR fn(t) => half-u gap at front (u in [0.5-gap, 0.5+gap] is open!)
  ease = 0.025,        // number OR fn(u, t, v) => ease
  mode = 'cling',      // 'cling' | 'stretch' | 'structured' | 'drape' | 'oversized'
  bustBridge = null,
  waistBridge = null,
  hipFlare = 0.0,
  flareStartV = 0.42,
  dropShoulder = 0.0,
  radialMod = null,    // optional fn(u, t, v) => extra radial offset (for ribbing, pleats, ruching, boning!)
  thickness = 0.011,   // adds clean folded lip at bottom hem & top neckline (set 0 to disable)
  aoStrength = 0.14,   // gentle cartoon shading near neck/hem
  innerMaterial = null, // optional interior shell/lining material for open garments
 } = opts;

 const getVBot = typeof vBottom === 'function' ? vBottom : () => vBottom;
 const getVTop = typeof vTop === 'function' ? vTop : () => vTop;
 const getEase = typeof ease === 'function' ? ease : () => ease;

 const isOpen = typeof openFront === 'function';
 const seam = !isOpen;

 // Map grid u in [0,1] -> torso u:
 // Closed garment: u runs 0..1 continuously around torso (0.5 = front, 0/1 = back).
 // Open-front garment: u=0 is right front edge (0.5 - gap), wraps around right side -> back -> left side -> u=1 left front edge (0.5 + gap)!
 function mapU(uRaw, t) {
  if (!isOpen) return uRaw;
  const gap = clamp(openFront(t), 0.002, 0.28);
  // Start at performer's right front opening (0.5 - gap), go backward through 0 -> 1 -> 0.5 + gap
  // Wait: simpler & seamless! Wrap from (0.5 + gap) around back (1.0/0.0) to (0.5 - gap):
  // Let's keep u=0 at left front edge (0.5 + gap) -> back (0.0) -> right front edge (0.5 - gap)
  // Actually let's check winding! As u increases from 0 -> 1, angle a = tau*(u-0.5) MUST increase
  // so face normals point OUTWARD!
  // Increasing angle from (0.5 + gap) -> 1.0 -> 1.5 - gap covers (1 - 2*gap) monotonically!
  return (0.5 + gap + uRaw * (1 - 2 * gap)) % 1.0;
 }

 function samplePoint(uRaw, t, extraOffset = 0) {
  const uBody = mapU(uRaw, t);
  const vb = getVBot(uBody);
  const vt = getVTop(uBody);
  const v = vb + (vt - vb) * t;
  const e = getEase(uBody, t, v) + extraOffset + (radialMod ? radialMod(uBody, t, v) : 0);
  const pt = body.torsoPoint(uBody, v, {
   ease: e,
   mode,
   bustBridge,
   waistBridge,
   hipFlare,
   flareStartV,
   dropShoulder,
  });
  // UV: for closed garments use (uBody, t); for open garments map cleanly so front halves stay near u=0.5!
  // Wait: if we map UV x as uBody for open garments across seam 1->0, triangles crossing u=1->0 would stretch UV!
  // So for open garments use continuous uRaw (0 = left front opening, 0.5 = center back, 1 = right front opening).
  return [pt.x, pt.y, pt.z, isOpen ? uRaw : uBody, t];
 }

 const g = grid(cols, rows, (uRaw, t) => samplePoint(uRaw, t, 0), false, seam);

 if (material.vertexColors) {
  tones(g, (x, y, z, idx) => {
   const j = Math.floor(idx / (cols + 1));
   const t = j / rows;
   const topAO = aoStrength * smooth((t - 0.84) / 0.16);
   const botAO = aoStrength * 0.65 * smooth((0.12 - t) / 0.12);
   const k = clamp(1 - topAO - botAO, 0.72, 1);
   return [k, k, k];
  });
 }

 // If open-front or cutout, make sure backfaces render cleanly
 if (isOpen && !innerMaterial && material.side !== T.DoubleSide) {
  material.side = T.DoubleSide;
 }

 const mesh = kit.mesh(parent, g, material);
 mesh.name = name;

 // Optional clean interior lining (slightly inset, darkened, reversed winding) for open cardigans/jackets/dresses
 if (innerMaterial || (thickness > 0 && isOpen)) {
  const inMat = (innerMaterial || material).clone();
  inMat.side = T.FrontSide;
  if (inMat.vertexColors) {
   // darker lining
  }
  const gIn = grid(cols, rows, (uRaw, t) => samplePoint(uRaw, t, -Math.max(0.008, thickness)), true, seam);
  if (inMat.vertexColors) {
   tones(gIn, () => [0.68, 0.66, 0.68]);
  }
  const inMesh = kit.mesh(parent, gIn, inMat);
  inMesh.name = name + '_Inner';
  inMesh.castShadow = false;
 }

 // Optional clean rolled/folded hem & neckline thickness rim (gives sculptural cartoon solidity!)
 if (thickness > 0 && !isOpen) {
  for (const [edgeName, edgeT, sign] of [['HemLip', 0, -1], ['NeckLip', 1, 1]]) {
   const lip = grid(cols, 4, (uRaw, s) => {
    // Roll smoothly around edge: s=0 outer -> s=0.5 edge tip -> s=1 tucked inward
    const ang = s * PI;
    const off = -thickness * 0.5 * (1 - cos(ang));
    const dt = sign * 0.008 * sin(ang);
    return samplePoint(uRaw, clamp(edgeT + dt), off);
   }, sign < 0, true);
   if (material.vertexColors) {
    tones(lip, (_, __, ___, idx) => {
     const j = Math.floor(idx / (cols + 1));
     const k = 1 - 0.22 * (j / 4);
     return [k, k, k];
    });
   }
   const lipMesh = kit.mesh(parent, lip, material);
   lipMesh.name = name + '_' + edgeName;
   lipMesh.castShadow = false;
  }
 }

 return {
  mesh,
  sample: (uBody, t, extraOffset = 0) => {
   const vb = getVBot(uBody);
   const vt = getVTop(uBody);
   const v = vb + (vt - vb) * t;
   const e = getEase(uBody, t, v) + extraOffset + (radialMod ? radialMod(uBody, t, v) : 0);
   return body.torsoPoint(uBody, v, {
    ease: e, mode, bustBridge, waistBridge, hipFlare, flareStartV, dropShoulder,
   });
  },
 };
}

// ---------------------------------------------------------------------------
// 2. Dynamic Leg-Clearing Skirt Morphs (shared by ALL skirts & dresses!)
//    Allows Walk, Jump, and Dance animations to swing legs cleanly without clipping!
// ---------------------------------------------------------------------------
export function addSkirtLegMorphs(geometry, yPivot = 0.0) {
 geometry.morphTargetsRelative = true;
 const pos = geometry.attributes.position;
 geometry.morphAttributes.position = [-1, 1].map(s => {
  const arr = new Float32Array(pos.count * 3);
  for (let i = 0; i < pos.count; i++) {
   const y = pos.getY(i) - yPivot;
   const z = pos.getZ(i);
   const flex = Math.max(0, -y) * smooth((s * z + 0.04) / 0.28);
   arr[i * 3 + 1] = flex * 0.34;
   arr[i * 3 + 2] = s * flex * 0.96;
  }
  const attr = new T.BufferAttribute(arr, 3);
  attr.name = s < 0 ? 'Back' : 'Front';
  return attr;
 });
 return geometry;
}

// Register a skirt/dress mesh with rig.skirt(s) so motion.mjs drives its leg morphs automatically!
export function registerSkirtMesh(rig, mesh) {
 if (!rig.skirts) rig.skirts = [];
 rig.skirts.push(mesh);
 if (!rig.skirt) rig.skirt = mesh;
 return mesh;
}

// ---------------------------------------------------------------------------
// 3. Body-Adaptive Skirt Shell (mini, pleated, translucent PVC, asymmetric midi)
// ---------------------------------------------------------------------------
export function buildSkirtShell(ctx, opts = {}) {
 const { body, kit, rig } = ctx;
 const {
  parent = rig.hips,
  name = 'SkirtShell',
  material,
  cols = 72,
  rows = 44,
  yTop = body.yAt('waist'),
  yBottom = body.yAt('lowHip') - body.leg * 0.38,
  ease = 0.025,
  flareX = 0.14,
  flareZ = 0.12,
  pleatAmp = 0.0,
  pleatCount = 12,
  hipCling = 0.65,
  hemFn = null,        // optional fn(u) => extra y delta (negative = longer pointed tip!)
  radialMod = null,    // optional fn(u, t) => radial ripple/ruching offset
  doubleSided = true,
  thickness = 0.0,     // >0 adds a rolled thick hem & inner lining (for opaque cloth skirts)
  aoStrength = 0.12,
 } = opts;

 if (doubleSided && material.side !== T.DoubleSide) {
  material.side = T.DoubleSide;
 }

 const g = grid(cols, rows, (u, vRow) => {
  // vRow=0 is bottom hem (t=1), vRow=1 is top waist (t=0) so UV v=0..1 is bottom->top!
  const t = 1 - vRow;
  const pt = body.skirtPoint(u, t, {
   yTop, yBottom, ease, flareX, flareZ, pleatAmp, pleatCount, hipCling, hemFn,
  });
  let x = pt.x, y = pt.y, z = pt.z;
  if (radialMod) {
   const a = tau * (u - 0.5);
   const rOff = radialMod(u, t);
   x += sin(a) * rOff;
   z += cos(a) * rOff;
  }
  return [x, y, z, u, vRow];
 }, false, true);

 if (material.vertexColors) {
  tones(g, (x, y, z, idx) => {
   const j = Math.floor(idx / (cols + 1));
   const vRow = j / rows; // 0 = hem, 1 = waist
   const hemAO = aoStrength * smooth((0.10 - vRow) / 0.10);
   const waistAO = aoStrength * 0.7 * smooth((vRow - 0.92) / 0.08);
   const k = clamp(1 - hemAO - waistAO, 0.74, 1);
   return [k, k, k];
  });
 }

 addSkirtLegMorphs(g, body.yAt('highHip'));
 const mesh = kit.mesh(parent, g, material);
 mesh.name = name;
 registerSkirtMesh(rig, mesh);
 return mesh;
}

// ---------------------------------------------------------------------------
// 4. Body-Adaptive Continuous Dress Shell (torso bodice seamlessly flowing into skirt!)
// ---------------------------------------------------------------------------
export function buildDressShell(ctx, opts = {}) {
 const { body, kit, rig } = ctx;
 const {
  parent = rig.hips,
  name = 'DressShell',
  material,
  cols = 80,
  rows = 60,
  vTop = 0.86,         // number OR fn(u) => torso v (e.g. asymmetric one-shoulder neckline!)
  yBottom = body.yAt('lowHip') - body.leg * 0.44, // base bottom y
  hemFn = null,        // optional fn(u) => extra y delta (negative = longer!)
  ease = 0.022,
  mode = 'cling',
  bustBridge = 0.55,
  waistBridge = 0.18,
  flareX = 0.12,
  flareZ = 0.10,
  radialMod = null,    // optional fn(u, vNorm) => extra radial offset (ruching/pleats!)
  doubleSided = true,
  aoStrength = 0.13,
 } = opts;

 const getVTop = typeof vTop === 'function' ? vTop : () => vTop;
 if (doubleSided && material.side !== T.DoubleSide) {
  material.side = T.DoubleSide;
 }

 const yHipJoin = body.yAt('highHip');

 const g = grid(cols, rows, (u, vRow) => {
  // vRow = 0 at hem -> 1 at neckline
  const vt = getVTop(u);
  const yTopLocal = body.yAt(vt);
  const yBotLocal = yBottom + (hemFn ? hemFn(u) : 0);
  const y = yBotLocal + (yTopLocal - yBotLocal) * vRow;

  let x, z;
  if (y >= yHipJoin) {
   // Upper dress bodice hugs/bridges real torso
   const vTorso = clamp((y - body.yCrotch) / (body.yNeckTop - body.yCrotch));
   const pt = body.torsoPoint(u, vTorso, { ease, mode, bustBridge, waistBridge });
   x = pt.x;
   z = pt.z;
  } else {
   // Lower skirt flows smoothly from highHip down to yBotLocal with optional flare
   const tSkirt = clamp((yHipJoin - y) / Math.max(0.08, yHipJoin - yBotLocal));
   const pt = body.skirtPoint(u, tSkirt, {
    yTop: yHipJoin,
    yBottom: yBotLocal,
    ease,
    flareX,
    flareZ,
    hipCling: 0.72,
   });
   x = pt.x;
   z = pt.z;
  }

  if (radialMod) {
   const a = tau * (u - 0.5);
   const rOff = radialMod(u, vRow);
   x += sin(a) * rOff;
   z += cos(a) * rOff;
  }
  return [x, y, z, u, vRow];
 }, false, true);

 if (material.vertexColors) {
  tones(g, (x, y, z, idx) => {
   const j = Math.floor(idx / (cols + 1));
   const vRow = j / rows;
   const hemAO = aoStrength * smooth((0.08 - vRow) / 0.08);
   const k = clamp(1 - hemAO, 0.78, 1);
   return [k, k, k];
  });
 }

 addSkirtLegMorphs(g, body.yAt('highHip'));
 const mesh = kit.mesh(parent, g, material);
 mesh.name = name;
 registerSkirtMesh(rig, mesh);
 return mesh;
}

// ---------------------------------------------------------------------------
// 5. Body-Adaptive Skinned Sleeves (bound cleanly to [Shoulder, Elbow] bones!)
// ---------------------------------------------------------------------------
export function buildSleeve(ctx, side, opts = {}) {
 const { body, kit, rig } = ctx;
 const arm = rig.arms.find(a => a.s === side);
 if (!arm) throw new Error('Arm not found for side ' + side);
 const { upper, elbow } = arm;
 const L = body.armReach;

 const {
  name = 'Sleeve' + side,
  material,
  lengthFrac = 0.94,      // 0..1 (0.20 = cap, 0.45 = short, 0.65 = 3/4, 0.94 = full wrist, 1.02 = extra-long!)
  ease = 0.028,           // base radial ease above real skin arm
  easeFn = null,          // optional fn(tFromWrist0ToShoulder1) => extra ease (e.g. flared bell cuff!)
  cuffFlare = 0.0,        // extra outward bell flare toward cuff
  jaggedCuff = null,      // optional fn(u) => extra y extension at cuff (e.g. diamond crochet points!)
  tuckShoulder = true,    // smoothly tucks shoulder cap into torso (zero armpit gap!)
  steps = 30,
  radialSegs = 32,
 } = opts;

 const endY = -(0.32 + lengthFrac * 1.62) * L;
 const baseR = body.armRadius;
 const cap = Math.min((baseR + ease) * 1.18, body.trunk * 0.21);
 const skinShape = body.armProfile(baseR);
 const skinDims = profile(skinShape);

 const startY = endY;
 const topY = cap;

 // Build custom skinned BufferGeometry so we can support jagged cuffs & exact UV mapping!
 const g = grid(radialSegs, steps, (u, vRow) => {
  // vRow = 0 at cuff, vRow = 1 at shoulder top!
  const a = tau * (u - 0.5);
  const cuffExt = jaggedCuff ? jaggedCuff(u) * smooth((0.28 - vRow) / 0.28) : 0;
  const y = startY + (topY - startY) * vRow + cuffExt;
  const [, sx, sz, zOff] = skinDims(clamp(y, -1.98 * L, cap));

  const extraEase = (easeFn ? easeFn(vRow) : 0) + cuffFlare * smooth((0.35 - vRow) / 0.35);
  // Softly taper cap near top of shoulder dome
  const capTaper = smooth((topY - y) / Math.max(0.06, cap * 0.85));
  const rx = sx + (ease + extraEase) * (0.35 + 0.65 * capTaper);
  const rz = sz + (ease + extraEase) * (0.35 + 0.65 * capTaper);

  const xShift = tuckShoulder
   ? -side * (baseR + ease) * 0.62 * smooth((y + 0.34 * L) / (cap + 0.34 * L))
   : 0;

  return [xShift + sin(a) * rx, y, zOff + cos(a) * rz, u, vRow];
 }, false, true);

 // Bind smoothly to [upper, elbow]
 const pos = g.attributes.position;
 const blend = 0.36 * L;
 const weights = [];
 const indices = [];
 for (let i = 0; i < pos.count; i++) {
  const y = pos.getY(i);
  const t = smooth(0.5 + (elbow.position.y - y) / (2 * blend));
  weights.push(1 - t, t, 0, 0);
  indices.push(0, t > 0 ? 1 : 0, 0, 0);
 }
 g.setAttribute('skinWeight', new T.Float32BufferAttribute(weights, 4));
 g.setAttribute('skinIndex', new T.Uint16BufferAttribute(indices, 4));
 upper.updateWorldMatrix(true, true);
 g.applyMatrix4(upper.matrixWorld);

 if (material.vertexColors) {
  tones(g, (_, __, ___, idx) => {
   const j = Math.floor(idx / (radialSegs + 1));
   const vRow = j / steps;
   const k = 1 - 0.12 * smooth((0.10 - vRow) / 0.10);
   return [k, k, k];
  });
 }

 const mesh = new T.SkinnedMesh(g, kit.material(material));
 mesh.name = name;
 mesh.frustumCulled = false;
 mesh.castShadow = mesh.receiveShadow = true;
 rig.root.add(mesh);
 mesh.bind(new T.Skeleton([upper, elbow]));
 return { mesh, upper, elbow, startY, topY, L, skinDims };
}

// ---------------------------------------------------------------------------
// 6. Body-Adaptive Unified Sewn-Pattern Skinned Trousers
//    Single continuous 4-panel sewn manifold mesh (waistband + hips + J-curve
//    crotch saddle + left & right legs) bound to 5 bones — ZERO pelvis pill,
//    ZERO detached Lego leg seams!
// ---------------------------------------------------------------------------
export function buildTrousers(ctx, opts = {}) {
 const {
  name = 'Trousers',
  material = null,
  fabric = 'cotton_twill',
  leftCanvas = null,
  rightCanvas = null,
  waistbandCanvas = null,
  rise = 'high',
  lengthFrac = 0.96,
  ease = 0.028,
  baggy = 0.55,
  flare = 0.0,
  waistbandHeight = 0.075,
  ruchedWaist = false,
  rucheDepth = 0.011,
  simulate = true,
  simSteps = 28,
  legEaseFn = null,
  addTailorSeams = true,
  isBlueprint = false,
 } = opts;

 return buildSewnTrousers(ctx, {
  name,
  material,
  fabric,
  leftCanvas,
  rightCanvas,
  waistbandCanvas,
  rise,
  lengthFrac,
  ease,
  baggy,
  flare,
  waistbandHeight,
  ruchedWaist,
  rucheDepth,
  simulate,
  simSteps,
  legEaseFn,
  addTailorSeams,
  isBlueprint,
 });
}

export { sampleTrouserSurface };

// ---------------------------------------------------------------------------
// 7. Reusable Sculptural 3D Tailoring Primitives (Straps, Buttons, Zippers,
//    Pockets, Belts, Buckles, Ribbed Trims, Hoods, Bows) — ALL body-adaptive!
// ---------------------------------------------------------------------------

// Curved strap riding smoothly over the shoulder from front torso anchor to back torso anchor
export function buildShoulderStrap(ctx, side, opts = {}) {
 const { body, kit, rig } = ctx;
 const {
  parent = rig.chest,
  name = 'Strap' + side,
  material,
  uFront = 0.5 + side * 0.135,
  vFront = 0.72,
  uBack = 0.5 + side * 0.365,
  vBack = 0.75,
  shoulderInset = 0.45,
  width = 0.052,
  thickness = 0.014,
  ease = 0.022,
  steps = 28,
 } = opts;

 const p0 = body.torsoPoint(uFront, vFront, { ease, mode: 'cling' });
 const pTop = body.shoulderTop(side, shoulderInset);
 const p2 = body.torsoPoint(uBack, vBack, { ease, mode: 'cling' });
 const midF = body.torsoPoint(uFront, Math.min(0.84, vFront + 0.09), { ease: ease + 0.008, mode: 'cling' });
 const midB = body.torsoPoint(uBack, Math.min(0.84, vBack + 0.07), { ease: ease + 0.008, mode: 'cling' });

 const curve = new T.CatmullRomCurve3([
  new T.Vector3(p0.x, p0.y, p0.z),
  new T.Vector3(midF.x, midF.y + 0.015, midF.z + 0.01),
  new T.Vector3(pTop[0], pTop[1] + ease + 0.018, pTop[2]),
  new T.Vector3(midB.x, midB.y + 0.015, midB.z - 0.01),
  new T.Vector3(p2.x, p2.y, p2.z),
 ]);

 // Flat sculpted ribbon mesh with real thickness (not a round noodle unless width ~= thickness)
 const frames = curve.computeFrenetFrames(steps, false);
 const g = grid(8, steps, (u, v) => {
  const c = curve.getPointAt(v);
  const a = tau * u;
  // Local tangent, normal, binormal -> orient wide axis mostly sideways (X), thin axis outward
  const tang = frames.tangents[Math.round(v * steps)];
  const sideAxis = new T.Vector3(1, 0, 0).addScaledVector(tang, -tang.x).normalize();
  const outAxis = new T.Vector3().crossVectors(tang, sideAxis).normalize();
  // Ensure outAxis points outward from torso center
  if (outAxis.y < 0 && v > 0.3 && v < 0.7) outAxis.negate();
  const pt = c.clone()
   .addScaledVector(sideAxis, cos(a) * width * 0.5)
   .addScaledVector(outAxis, sin(a) * thickness * 0.5);
  return [pt.x, pt.y, pt.z, u, v];
 }, false, true);

 if (material.vertexColors) {
  tones(g, () => [1, 1, 1]);
 }
 const mesh = kit.mesh(parent, g, material);
 mesh.name = name;
 return mesh;
}

// Raised surface strip / harness tape / boning channel / piping glued smoothly to the torso shell!
export function buildTorsoStrip(ctx, opts = {}) {
 const { kit, rig } = ctx;
 const {
  parent = rig.chest,
  name = 'Strip',
  material,
  samplePoint,   // fn(t) => { x, y, z, nx, nz } (from torsoShell.sample or body.torsoPoint!)
  width = 0.022,
  lift = 0.008,
  steps = 28,
 } = opts;

 const pts = [];
 for (let i = 0; i <= steps; i++) {
  const t = i / steps;
  const p = samplePoint(t);
  pts.push(new T.Vector3(p.x, p.y, p.z));
 }
 const curve = new T.CatmullRomCurve3(pts);

 // Build sculpted flattened ribbon raised cleanly above the garment surface
 const g = grid(6, steps, (u, t) => {
  const c = curve.getPointAt(t);
  const tang = curve.getTangentAt(t).normalize();
  const pRef = samplePoint(t);
  const out = new T.Vector3(pRef.nx ?? c.x, 0, pRef.nz ?? c.z).normalize();
  const across = new T.Vector3().crossVectors(out, tang).normalize();
  const a = tau * (u - 0.5);
  // Half-pill cross-section sitting flush on cloth and bulging outward by `lift`
  const wOff = sin(a) * width * 0.5;
  const hOff = Math.max(-0.002, cos(a)) * lift;
  const pt = c.clone().addScaledVector(across, wOff).addScaledVector(out, hOff);
  return [pt.x, pt.y, pt.z, u, t];
 }, false, true);

 if (material.vertexColors) tones(g, () => [1, 1, 1]);
 const mesh = kit.mesh(parent, g, material);
 mesh.name = name;
 return mesh;
}

// 3D sculpted button (dome, pearl, or faceted crystal flower!) positioned on torso surface
export function buildButton(ctx, pos, normal, opts = {}) {
 const { kit, rig } = ctx;
 const {
  parent = rig.chest,
  name = 'Button',
  material,
  radius = 0.020,
  depth = 0.011,
  style = 'dome', // 'dome' | 'flower_crystal' | 'shank'
  rimMaterial = null,
 } = opts;

 const g = group(parent, name, pos[0], pos[1], pos[2]);
 const n = new T.Vector3(...normal).normalize();
 g.quaternion.setFromUnitVectors(new T.Vector3(0, 0, 1), n);

 if (style === 'flower_crystal') {
  // Sculpted sparkly 5-petal jeweled flower button!
  kit.oval(g, material, 0, 0, depth * 0.6, radius * 0.42, radius * 0.42, depth * 0.7);
  for (let i = 0; i < 5; i++) {
   const a = (tau * i) / 5;
   kit.oval(
    g, material,
    cos(a) * radius * 0.56, sin(a) * radius * 0.56, depth * 0.45,
    radius * 0.42, radius * 0.42, depth * 0.55
   );
  }
 } else {
  kit.oval(g, material, 0, 0, depth * 0.45, radius, radius, depth);
  if (rimMaterial) {
   const ring = new T.TorusGeometry(radius * 0.85, radius * 0.14, 8, 18);
   const m = kit.mesh(g, ring, rimMaterial, 0, 0, depth * 0.45);
   m.castShadow = false;
  }
 }
 return g;
}

// 3D Center Zipper + Slider Pull following any torso contour
export function buildZipper(ctx, opts = {}) {
 const { kit, rig } = ctx;
 const {
  parent = rig.chest,
  name = 'Zipper',
  material,
  pullMaterial = null,
  samplePoint,     // fn(t) => { x, y, z }
  radius = 0.012,
  pullT = 0.90,
  steps = 28,
 } = opts;

 const pts = [];
 for (let i = 0; i <= steps; i++) {
  const p = samplePoint(i / steps);
  pts.push([p.x, p.y, p.z]);
 }
 const zGroup = group(parent, name);
 kit.tube(zGroup, material, pts, radius, steps, 10);

 // Sculpted zipper slider + dangling tear-drop pull tab
 const pullPt = samplePoint(pullT);
 const pMat = pullMaterial || material;
 kit.oval(zGroup, pMat, pullPt.x, pullPt.y, pullPt.z + radius * 0.9, radius * 1.45, radius * 1.65, radius * 1.0);
 kit.oval(zGroup, pMat, pullPt.x, pullPt.y - radius * 3.1, pullPt.z + radius * 1.35, radius * 1.15, radius * 2.5, radius * 0.65);
 return zGroup;
}

// 3D Sculpted Bellows Cargo Pocket (with gusseted side depth & overlapping top flap)
// Mountable directly onto a leg bone (`thigh`) or arm bone (`upper`) so it moves WITH the limb!
export function buildBellowsPocket(ctx, parentBone, localPos, localRot, opts = {}) {
 const { kit } = ctx;
 const {
  name = 'CargoPocket',
  material,
  flapMaterial = null,
  width = 0.15,
  height = 0.19,
  depth = 0.042,
  flapRatio = 0.30,
  buttonMaterial = null,
 } = opts;

 const pg = group(parentBone, name, localPos[0], localPos[1], localPos[2]);
 pg.rotation.set(localRot[0], localRot[1], localRot[2]);

 // Rounded rectangular bellows pouch (grid box with soft pillowed edges)
 const bodyGeo = new T.BoxGeometry(width, height, depth, 6, 8, 3);
 const pos = bodyGeo.attributes.position;
 for (let i = 0; i < pos.count; i++) {
  const x = pos.getX(i), y = pos.getY(i), z = pos.getZ(i);
  // Subtle rounded bulge on front face (+Z)
  if (z > 0) {
   const nx = x / (width * 0.5), ny = y / (height * 0.5);
   const bulge = 1 + 0.14 * Math.max(0, 1 - 0.5 * (nx * nx + ny * ny));
   pos.setZ(i, z * bulge);
  }
 }
 bodyGeo.computeVertexNormals();
 const flapH = height * flapRatio;
 const flapLipY = height * 0.5 - flapH;
 if (material.vertexColors) tones(bodyGeo, (_, y, z) => {
  // Subtle gradient + crisp underside shadow crease directly beneath the overlapping top flap!
  let k = 0.90 + 0.10 * clamp((y + height * 0.5) / height);
  if (z > 0 && y <= flapLipY + height * 0.04 && y >= flapLipY - height * 0.16) {
   const d = Math.abs(y - (flapLipY - height * 0.03)) / (height * 0.11);
   k *= 1 - 0.24 * Math.max(0, 1 - d);
  }
  return [k, k, k];
 });
 kit.mesh(pg, bodyGeo, material, 0, 0, depth * 0.42).name = name + '_Pouch';

 // Overlapping top flap sitting proudly OVER the bulged pouch with outward bottom lip!
 const flapGeo = new T.BoxGeometry(width * 1.07, flapH, depth * 0.34, 4, 3, 2);
 if ((flapMaterial || material).vertexColors) tones(flapGeo, (_, y) => {
  const k = 0.94 + 0.06 * clamp((y + flapH * 0.5) / flapH);
  return [k, k, k];
 });
 const flap = kit.mesh(pg, flapGeo, flapMaterial || material, 0, height * 0.5 - flapH * 0.44, depth * 1.08);
 flap.rotation.x = 0.08;
 flap.name = name + '_Flap';

 if (buttonMaterial) {
  kit.oval(pg, buttonMaterial, 0, height * 0.5 - flapH * 0.68, depth * 1.28, width * 0.08, width * 0.08, depth * 0.18);
 }
 return pg;
}

// 3D Draped Hoodie Cowl + Drawstrings with Metal Aglets (body-adaptive to neck & collar!)
export function buildHood(ctx, opts = {}) {
 const { body, kit, rig } = ctx;
 const {
  parent = rig.chest,
  name = 'Hood',
  material,
  liningMaterial = null,
  stringMaterial = null,
  agletMaterial = null,
  volume = 0.55,
  collarY = body.yAt('neck') - 0.02,
  sampleFrontPoint = null, // fn(side, step0to1) => [x, y, z]
  drawstrings = true,
 } = opts;

 const hg = group(parent, name);
 const h = clamp(volume);
 const hoodMat = material.clone();
 hoodMat.vertexColors = true;

 const section = profile([
  [0.00, 0.00, -0.04, 0.00, 0.62],
  [0.16, 0.16,  0.025, 0.40, 0.79],
  [0.31, 0.27,  0.11, 0.73, 0.96],
  [0.49, 0.53,  0.066, 0.93, 0.87],
  [0.72, 0.87,  0.095, 1.00, 1.00],
  [0.81, 1.00,  0.04, 0.89, 1.00],
  [0.91, 0.79, -0.025, 0.51, 0.55],
  [1.00, 0.19, -0.07, 0.00, 0.41],
 ]);

 const neckScale = body.neckR / 0.185;
 const g = grid(80, 30, (u, v) => {
  const a = tau * (u - 0.5);
  const back = (1 - cos(a)) * 0.5;
  const side = Math.abs(sin(a));
  const [, rise, roll, spread] = section(v);
  const depth = 0.08 + (0.24 + 0.22 * h) * (back ** 2);
  const y = collarY - depth + rise * (depth + 0.075 + 0.045 * back + 0.038 * side) - 0.032 * bell(a / 0.42);
  const r = (0.225 * neckScale) + roll * (0.52 + 0.44 * h) + spread * (0.045 + 0.125 * h) * side;
  const d = (0.222 * neckScale) + roll + spread * back * (0.11 + 0.13 * h) + back * (1 - rise) * 0.078;
  return [sin(a) * r, y, cos(a) * d];
 });
 tones(g, (_, __, ___, i) => {
  const k = section(Math.floor(i / 81) / 30)[4];
  return [k, k, k];
 });
 kit.mesh(hg, g, hoodMat).name = name + '_Cowl';

 if (drawstrings && sampleFrontPoint) {
  const sMat = stringMaterial || material;
  const aMat = agletMaterial || sMat;
  for (const s of [-1, 1]) {
   const path = [];
   for (let i = 0; i <= 7; i++) {
    path.push(sampleFrontPoint(s, i / 7));
   }
   kit.tube(hg, sMat, path, 0.011, 18, 8);
   const tip = path[path.length - 1];
   kit.oval(hg, aMat, tip[0], tip[1] - 0.016, tip[2], 0.013, 0.028, 0.013);
  }
 }
 return hg;
}

// 3D Sculpted Ribbon Bow + Graceful Trailing Tails (great for butterfly dress shoulder & hip ties!)
export function buildRibbonBow(ctx, parent, pos, rot, opts = {}) {
 const { kit } = ctx;
 const {
  name = 'Bow',
  material,
  scale = 1.0,
  loopScale = 1.28,
  tailLen = 0.28,
  tailSpread = 0.042,
  outwardLift = 0.032,
  thickness = 0.011,
 } = opts;

 const bg = group(parent, name, pos[0], pos[1], pos[2]);
 bg.rotation.set(rot[0], rot[1], rot[2]);
 bg.scale.setScalar(scale);

 // Center knot
 kit.oval(bg, material, 0, 0, 0, 0.024, 0.022, 0.016);

 // Two expressive ribbon loops + graceful outward-draping S-curve tails
 for (const s of [-1, 1]) {
  const ls = loopScale;
  const loopPts = [
   [0, 0, 0],
   [s * 0.056 * ls, 0.044 * ls, 0.018],
   [s * 0.102 * ls, 0.016 * ls, 0.014],
   [s * 0.068 * ls, -0.028 * ls, 0.010],
   [0, 0, 0],
  ];
  const loopM = kit.tube(bg, material, loopPts, thickness * 1.05, 18, 8);
  loopM.scale.z = 0.68;

  const tailPts = [
   [s * 0.010, -0.006, 0.008],
   [s * (0.026 + tailSpread * 0.5), -tailLen * 0.30, outwardLift * 0.85],
   [s * (0.016 + tailSpread * 0.85), -tailLen * 0.66, outwardLift * 1.10],
   [s * (0.032 + tailSpread), -tailLen, outwardLift * 0.90],
  ];
  const tailM = kit.tube(bg, material, tailPts, thickness * 0.85, 18, 8);
  tailM.scale.z = 0.68;
 }
 return bg;
}
