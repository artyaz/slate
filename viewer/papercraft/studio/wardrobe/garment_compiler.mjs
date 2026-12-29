// Declarative `slate-garment-v1` Schema Validator & Real XPBD Cloth-Sim Compiler.
// Converts clean declarative JSON garment patterns into physically simulated,
// body-adaptive, animated 3D garments with automatic Base Cloth + Tailor Blueprint
// + Painted Reference rendering!

import * as T from '../vendor/three.module.min.js';
import { clamp, sin, cos, PI, tau, group } from '../mesh.mjs';
import { grid, profile, smooth, bell, tones } from '../surface.mjs';
import { FABRICS, resolveFabricId, getFabric, listFabricNames } from './fabrics.mjs';
import { createClothGrid, pinVertex, simulateCloth, clothToGeometry, sampleSimulatedCloth } from './cloth_sim.mjs';
import { buildDeclarativeZoneMaterial, renderDeclarativeZoneCanvas } from './surface_paint.mjs';
import { buildSewnTrousers, sampleTrouserSurface } from './pattern_tailor.mjs';
import * as fit from './fit.mjs';

export const GARMENT_FORMAT_V1 = 'slate-garment-v1';

const VALID_SLOTS = ['top', 'bottom', 'dress', 'outer'];
const VALID_PIECE_KINDS = [
 'bodice', 'dress', 'skirt', 'ruffle_tier', 'waistband',
 'trousers', 'sleeve', 'flutter_sleeve', 'collar',
];
const VALID_ATTACHMENT_KINDS = [
 'cargo_pocket', 'strap', 'ribbon_bow', 'zipper', 'buttons', 'strip_grid', 'belt_buckle',
];
const VALID_PAINT_TYPES = [
 'solid', 'gradient', 'openwork_crochet', 'weave', 'butterfly_wing',
 'stripe_band', 'seam_lines', 'motif', 'text', 'polygon', 'circle', 'ellipse',
];

const HEX_RE = /^#[0-9a-f]{6}$/i;

// ---------------------------------------------------------------------------
// 1. Strict, Helpful Schema Validator + Design Linter (tailored for AI agents!)
// ---------------------------------------------------------------------------
export function validateGarmentSpec(raw) {
 const errors = [];
 const warnings = [];

 if (!raw || typeof raw !== 'object' || Array.isArray(raw)) {
  return { valid: false, errors: ['Root JSON must be an object.'], warnings };
 }
 if (raw.format !== GARMENT_FORMAT_V1) {
  errors.push(`"format" must be "${GARMENT_FORMAT_V1}" (got ${JSON.stringify(raw.format)}).`);
 }
 if (!raw.id || typeof raw.id !== 'string' || !/^[a-z0-9_-]{2,64}$/i.test(raw.id)) {
  errors.push(`"id" must be a 2..64 char slug (letters, digits, _, -).`);
 }
 if (!raw.title || typeof raw.title !== 'string') {
  errors.push(`"title" must be a non-empty string.`);
 }
 if (!VALID_SLOTS.includes(raw.slot)) {
  errors.push(`"slot" must be one of ${VALID_SLOTS.join(', ')} (got ${JSON.stringify(raw.slot)}).`);
 }

 // Validate zones & fabric references
 if (!raw.zones || typeof raw.zones !== 'object' || Object.keys(raw.zones).length === 0) {
  errors.push(`"zones" must define at least one named surface zone (e.g. { "primary": { "label": "...", "fabric": "jersey_cotton", "color": "#..." } }).`);
 } else {
  for (const [zName, z] of Object.entries(raw.zones)) {
   if (!z || typeof z !== 'object') {
    errors.push(`zones.${zName} must be an object.`);
    continue;
   }
   const resolved = resolveFabricId(z.fabric);
   if (!resolved) {
    errors.push(`zones.${zName}.fabric "${z.fabric}" is unknown. Valid fabrics: ${listFabricNames().join(', ')}.`);
   }
   if (z.color && !HEX_RE.test(z.color)) {
    errors.push(`zones.${zName}.color "${z.color}" must be a 7-char #RRGGBB hex color.`);
   }
  }
 }

 const zoneNames = new Set(Object.keys(raw.zones || {}));
 const usedZones = new Set();

 // Validate anchors (for Base Cloth Blueprint mode)
 if (!raw.anchors || Object.keys(raw.anchors).length === 0) {
  warnings.push('No "anchors" declared — adding 1–3 blueprint anchors makes Base Cloth Blueprint mode clearly indicate where prints, stripes, or text can be placed.');
 } else {
  for (const [aName, a] of Object.entries(raw.anchors)) {
   if (!a?.zone || !zoneNames.has(a.zone)) {
    errors.push(`anchors.${aName}.zone "${a?.zone}" must reference a key in "zones" (${[...zoneNames].join(', ')}).`);
   } else if (!a.uvBox && !a.vRange && !a.uRange) {
    warnings.push(`anchors.${aName} has no uvBox, vRange, or uRange — specify bounds so Base Cloth Blueprint places the guide accurately.`);
   }
  }
 }

 // Validate pieces
 const pieceIds = new Set();
 const hasTrousers = Array.isArray(raw.pieces) && raw.pieces.some(p => p?.kind === 'trousers');
 if (!Array.isArray(raw.pieces) || raw.pieces.length === 0) {
  errors.push(`"pieces" must be a non-empty array of garment pieces (${VALID_PIECE_KINDS.join(', ')}).`);
 } else {
  for (let i = 0; i < raw.pieces.length; i++) {
   const pc = raw.pieces[i];
   const tag = `pieces[${i}] (${pc?.id || pc?.kind || 'unnamed'})`;
   if (!pc || typeof pc !== 'object') {
    errors.push(`${tag} must be an object.`);
    continue;
   }
   if (!VALID_PIECE_KINDS.includes(pc.kind)) {
    errors.push(`${tag}.kind "${pc.kind}" is invalid. Valid kinds: ${VALID_PIECE_KINDS.join(', ')}.`);
   }
   if (!pc.zone || !zoneNames.has(pc.zone)) {
    errors.push(`${tag}.zone "${pc.zone}" must exist in "zones" (${[...zoneNames].join(', ')}).`);
   } else {
    usedZones.add(pc.zone);
   }
   if (pc.kind === 'trousers' && pc.waistband?.zone && zoneNames.has(pc.waistband.zone)) {
    usedZones.add(pc.waistband.zone);
   }
   if (pc.kind === 'ruffle_tier') {
    if (pc.attachTo && !pieceIds.has(pc.attachTo)) {
     errors.push(`${tag}.attachTo "${pc.attachTo}" must reference an EARLIER piece id in pieces[].`);
    }
    if (pc.gather !== undefined && pc.gather < 1.25) {
     warnings.push(`${tag}.gather=${pc.gather} is very subtle — use 1.55..2.10 for expressive physics-simulated ruffle waves.`);
    }
   }
   if (pc.simulate?.enabled !== false && pc.simulate?.steps !== undefined && pc.simulate.steps < 25) {
    warnings.push(`${tag}.simulate.steps=${pc.simulate.steps} is unusually low — use 40..60 steps for settled XPBD cloth drape.`);
   }
   if (pc.id) pieceIds.add(pc.id);
  }
 }

 // Check trouser stripe anchors for missing uRange/sideFilter
 if (hasTrousers && raw.anchors) {
  for (const [aName, a] of Object.entries(raw.anchors)) {
   if (a?.type === 'stripes' && !a.uvBox && !a.uRange && !a.sideFilter) {
    warnings.push(`anchors.${aName} is a trouser stripe anchor without uRange or sideFilter — set sideFilter: "outer_leg" and uRange so it marks outer legs cleanly.`);
   }
  }
 }

 // Validate attachments
 if (raw.attachments !== undefined) {
  if (!Array.isArray(raw.attachments)) {
   errors.push('"attachments" must be an array.');
  } else {
   for (let i = 0; i < raw.attachments.length; i++) {
    const att = raw.attachments[i];
    const tag = `attachments[${i}] (${att?.kind || 'unnamed'})`;
    if (!VALID_ATTACHMENT_KINDS.includes(att?.kind)) {
     errors.push(`${tag}.kind "${att?.kind}" is invalid. Valid kinds: ${VALID_ATTACHMENT_KINDS.join(', ')}.`);
    }
    if (att?.zone && !zoneNames.has(att.zone)) {
     errors.push(`${tag}.zone "${att.zone}" must exist in "zones".`);
    } else if (att?.zone) {
     usedZones.add(att.zone);
    }
    for (const extraZ of ['buttonZone', 'pullZone', 'beltZone', 'buckleZone']) {
     if (att?.[extraZ] && zoneNames.has(att[extraZ])) usedZones.add(att[extraZ]);
    }
   }
  }
 }

 // Warn on unused zones (leaks into material summaries & indicates dead config)
 for (const zName of zoneNames) {
  if (!usedZones.has(zName)) {
   warnings.push(`zones.${zName} is never referenced by any piece or attachment — remove unused zones.`);
  }
 }

 // Warn if an openwork bottom/dress uses hardcoded briefs color instead of "none" or "skin"
 const OPENWORK_FABS = new Set(['crochet', 'crochet_granny', 'pointelle_knit', 'lace']);
 const hasOpenworkZone = [...usedZones].some(z => OPENWORK_FABS.has(resolveFabricId(raw.zones?.[z]?.fabric)));
 if (hasOpenworkZone && (raw.slot === 'bottom' || raw.slot === 'dress')) {
  const under = raw.undergarment ?? 'briefs';
  const uCol = raw.undergarmentColor;
  if (under !== 'none' && uCol && uCol !== 'skin' && /^#[a-f0-9]{6}$/i.test(uCol)) {
   const n = parseInt(uCol.slice(1), 16);
   const r = (n >> 16) & 255, g = (n >> 8) & 255, b = n & 255;
   // Skin-like beige/tan hex (warm medium-light tone) breaks on darker/lighter character skin tones!
   if (r > 150 && g > 105 && b > 70 && r >= g && g >= b && (r - b) < 110) {
    warnings.push(`Openwork garment uses hardcoded skin-like undergarmentColor "${uCol}" — use "undergarment": "none" or "undergarmentColor": "skin" so every body archetype's real skin tone shows through naturally.`);
   }
  }
 }

 // Validate paint layers
 if (raw.paint && typeof raw.paint === 'object') {
  for (const [zName, layers] of Object.entries(raw.paint)) {
   if (!zoneNames.has(zName)) {
    errors.push(`paint.${zName} references unknown zone "${zName}".`);
    continue;
   }
   if (!Array.isArray(layers)) {
    errors.push(`paint.${zName} must be an array of paint layer objects.`);
    continue;
   }
   let rawVectorCount = 0;
   for (let i = 0; i < layers.length; i++) {
    const l = layers[i];
    if (!VALID_PAINT_TYPES.includes(l?.type)) {
     errors.push(`paint.${zName}[${i}].type "${l?.type}" is invalid. Valid types: ${VALID_PAINT_TYPES.join(', ')}.`);
    }
    if (l?.type === 'polygon' || l?.type === 'ellipse' || l?.type === 'circle') rawVectorCount++;
    if (l?.type === 'stripe_band' && Array.isArray(l.uRange) && (l.uRange[0] < 0 || l.uRange[1] > 1)) {
     warnings.push(`paint.${zName}[${i}].uRange=${JSON.stringify(l.uRange)} is outside [0,1] — sideFilter: "outer_leg" automatically excludes the trouser seat, so use normal [0,1] UVs.`);
    }
   }
   if (rawVectorCount > 60) {
    warnings.push(`paint.${zName} uses ${rawVectorCount} raw polygon/ellipse primitives — prefer built-in procedural paint layers (butterfly_wing, openwork_crochet, weave, motif) plus targeted accents.`);
   }
  }
 }

 return { valid: errors.length === 0, errors, warnings };
}

// ---------------------------------------------------------------------------
// 2. Parametric Contour Evaluators (Necklines & Hems from declarative JSON!)
// ---------------------------------------------------------------------------
function resolveLandmarkV(body, val, fallback = 0.30) {
 if (typeof val === 'number' && Number.isFinite(val)) return clamp(val);
 if (typeof val === 'string' && body.v[val] !== undefined) return body.v[val];
 return fallback;
}

function riseToV(body, rise = 'mid') {
 if (typeof rise === 'number') return clamp(rise);
 if (rise === 'high') return body.v.waist;
 if (rise === 'low') return body.v.highHip;
 return 0.335; // mid
}

function makeNecklineFn(piece) {
 const kind = piece.neckline || 'crew';
 const depth = piece.neckDepth ?? 0.12;
 return u => {
  const a = tau * (u - 0.5);
  const front = Math.max(0, cos(a));
  const back = Math.max(0, -cos(a));
  const sX = sin(a); // +1 = performer's LEFT, -1 = performer's RIGHT

  if (kind === 'one_shoulder_right') {
   // Sweeps high over performer's RIGHT shoulder (sX = -1, u ≈ 0.25),
   // plunges smoothly diagonally across chest to under LEFT armpit (sX = +1, u ≈ 0.75)!
   const rightBoost = smooth((-sX + 0.15) / 1.15);
   const base = 0.715 + 0.155 * rightBoost;
   const frontDip = 0.035 * front * (1 - rightBoost * 0.7);
   const backDip = 0.032 * back * (1 - rightBoost * 0.6);
   return clamp(base - frontDip - backDip, 0.65, 0.885);
  }
  if (kind === 'one_shoulder_left') {
   const leftBoost = smooth((sX + 0.15) / 1.15);
   const base = 0.715 + 0.155 * leftBoost;
   return clamp(base - 0.035 * front * (1 - leftBoost * 0.7) - 0.032 * back * (1 - leftBoost * 0.6), 0.65, 0.885);
  }
  if (kind === 'sweetheart') {
   const centerDip = Math.exp(-((a / 0.24) ** 2)) * (depth * 0.65);
   const cupSw = (Math.exp(-(((a - 0.42) / 0.34) ** 2)) + Math.exp(-(((a + 0.42) / 0.34) ** 2))) * 0.048;
   return clamp(0.745 + cupSw - centerDip - 0.02 * back, 0.62, 0.86);
  }
  if (kind === 'v_neck' || kind === 'deep_v') {
   const d = kind === 'deep_v' ? Math.max(depth, 0.22) : depth;
   const vDip = Math.max(0, 1 - Math.abs(a) / 0.78) * d;
   return clamp(0.91 - vDip - 0.04 * back, 0.56, 0.92);
  }
  if (kind === 'scoop') {
   return clamp(0.89 - depth * (front ** 1.5) - 0.06 * (back ** 1.6), 0.65, 0.91);
  }
  if (kind === 'square') {
   const inBox = smooth((0.55 - Math.abs(a)) / 0.12);
   return clamp(0.88 - depth * inBox - 0.05 * back, 0.68, 0.90);
  }
  if (kind === 'strapless') {
   return clamp(0.755 + 0.015 * front - 0.015 * back, 0.68, 0.80);
  }
  if (kind === 'halter') {
   const halterPeak = Math.exp(-((a / 0.55) ** 2)) * 0.14;
   return clamp(0.74 + halterPeak - 0.05 * back, 0.66, 0.90);
  }
  if (kind === 'custom' && Array.isArray(piece.neckPoints) && piece.neckPoints.length >= 2) {
   const pts = [...piece.neckPoints].sort((p, q) => p[0] - q[0]);
   const pf = profile(pts);
   return clamp(pf(u)[1], 0.55, 0.94);
  }
  // crew default
  return clamp(0.92 - 0.045 * (front ** 1.8) - 0.02 * back, 0.80, 0.94);
 };
}

function makeSkirtHemFn(piece, body) {
 const shape = piece.hemShape || 'straight';
 const hp = piece.hemParams || {};
 const L = body.leg;
 return u => {
  const a = tau * (u - 0.5);
  const sX = sin(a); // +1 = performer LEFT, -1 = performer RIGHT
  const front = cos(a);

  if (shape === 'asymmetric_diagonal') {
   // Default: longer on right thigh (sX = -1), shorter/pulled up on ruched left hip (sX = +1)!
   const slopeDir = hp.slopeSide === 'right_short' ? -1 : 1;
   const slopeAmt = (hp.slopeAmount ?? 0.22) * L;
   let dy = slopeDir * sX * slopeAmt * 0.52;
   if (hp.scallopCount) {
    const amp = (hp.scallopDepth ?? 0.032) * L;
    dy += Math.abs(sin(u * PI * hp.scallopCount)) * amp;
   }
   return dy;
  }
  if (shape === 'scalloped') {
   const n = hp.scallopCount ?? 14;
   const amp = (hp.scallopDepth ?? 0.038) * L;
   return Math.abs(sin(u * PI * n)) * amp;
  }
  if (shape === 'handkerchief') {
   // Dramatic 4-point uneven fluttering fairy-grunge handkerchief tips!
   const amp = (hp.pointDepth ?? 0.26) * L;
   const liftRight = smooth((0.18 - Math.abs(u - 0.36)) / 0.18) * (hp.slitLift ?? 0.22) * L;
   const points = -amp * (0.5 + 0.5 * cos(tau * (u * 3.0 - 0.22))) * 0.72
                  - amp * 0.35 * (0.5 + 0.5 * sin(tau * (u * 2.0 + 0.15)));
   return points + liftRight;
  }
  if (shape === 'sawtooth') {
   const peaks = hp.peaks ?? 10;
   const depth = (hp.depth ?? 0.065) * L;
   const tri = Math.abs(((u * peaks) % 1) * 2 - 1);
   return -tri * depth;
  }
  if (shape === 'high_low') {
   const diff = (hp.diff ?? 0.18) * L;
   return front * diff * 0.5;
  }
  if (shape === 'custom' && Array.isArray(hp.points) && hp.points.length >= 2) {
   const pts = [...hp.points].sort((p, q) => p[0] - q[0]);
   const pf = profile(pts);
   return pf(u)[1] * L;
  }
  return 0;
 };
}

function makeBodiceHemFn(piece, body) {
 const vBase = resolveLandmarkV(body, piece.vBottom, 0.24);
 const shape = piece.hemShape || 'straight';
 const hp = piece.hemParams || {};
 return u => {
  const a = tau * (u - 0.5);
  const front = Math.max(0, cos(a));
  const side = Math.abs(sin(a));
  if (shape === 'curved_corset' || shape === 'basque_point') {
   const dip = hp.dip ?? 0.075;
   const rise = hp.sideRise ?? 0.065;
   const frontDip = (shape === 'basque_point' ? Math.exp(-((a / 0.58) ** 2)) : front ** 1.6) * dip;
   return clamp(vBase - frontDip + (side ** 1.7) * rise, 0.06, 0.56);
  }
  if (shape === 'sawtooth') {
   const peaks = hp.peaks ?? 10;
   const depth = hp.depth ?? 0.065;
   const tri = Math.abs(((u * peaks) % 1) * 2 - 1);
   return clamp(vBase - tri * depth, 0.06, 0.56);
  }
  return vBase;
 };
}

// Build rucheProfile(u, v) from declarative piece.rucheZones:
// [{ u: 0.75, vRange: [0.05, 0.55], strength: 0.45, width: 0.14 }]
function makeRucheProfile(rucheZones) {
 if (!Array.isArray(rucheZones) || rucheZones.length === 0) return null;
 return (u, v) => {
  let mul = 1.0;
  for (const rz of rucheZones) {
   const duRaw = Math.abs(u - (rz.u ?? 0.75));
   const du = Math.min(duRaw, 1 - duRaw);
   const w = rz.width ?? 0.12;
   const [v0, v1] = rz.vRange || [0.05, 0.55];
   if (v >= v0 && v <= v1 && du < w * 2.2) {
    const horiz = Math.exp(-((du / w) ** 2));
    const vert = smooth((v - v0) / 0.08) * smooth((v1 - v) / 0.08);
    mul *= 1 - clamp(rz.strength ?? 0.35, 0, 0.65) * horiz * vert;
   }
  }
  return mul;
 };
}

// ---------------------------------------------------------------------------
// 3. Main Declarative Compiler: `compileGarmentSpec(spec)` -> Wardrobe Item!
// ---------------------------------------------------------------------------
export function compileGarmentSpec(rawSpec) {
 const check = validateGarmentSpec(rawSpec);
 if (!check.valid) {
  throw new Error(`Invalid slate-garment-v1 spec:\n - ${check.errors.join('\n - ')}`);
 }
 const spec = rawSpec;

 // Derive materialSummary automatically from USED zones only (avoiding nested parentheses!)
 const referencedZones = new Set();
 for (const pc of (spec.pieces || [])) {
  if (pc.zone) referencedZones.add(pc.zone);
  if (pc.waistband?.zone) referencedZones.add(pc.waistband.zone);
 }
 for (const att of (spec.attachments || [])) {
  for (const k of ['zone', 'buttonZone', 'pullZone', 'beltZone', 'buckleZone']) {
   if (att[k]) referencedZones.add(att[k]);
  }
 }
 const materialSummary = spec.materialSummary || Object.entries(spec.zones)
  .filter(([zName]) => referencedZones.size === 0 || referencedZones.has(zName))
  .map(([, z]) => {
   const fabLabel = getFabric(z.fabric).label.replace(/\s*\([^)]*\)/g, '');
   return z.label ? `${z.label} [${fabLabel}]` : fabLabel;
  })
  .slice(0, 4)
  .join(' · ');

 return {
  id: spec.id,
  title: spec.title,
  slot: spec.slot,
  subcultureEra: spec.subcultureEra || 'Stylized Fashion',
  materialSummary,
  fitProfile: spec.fitProfile || { mode: 'xpbd_cloth_sim', summary: 'Real XPBD Fabric Physics Simulation' },
  showcaseBodies: spec.showcaseBodies || ['petite_slim', 'curvy_hourglass', 'plus_soft'],
  companionRise: spec.companionRise || 'mid',
  companionTopVBottom: spec.companionTopVBottom ?? 0.38,
  undergarment: spec.undergarment ?? 'briefs',
  undergarmentColor: spec.undergarmentColor ?? '#242129',
  showcaseBackYaw: spec.showcaseBackYaw ?? 150,
  zones: spec.zones,
  anchors: spec.anchors || {},
  spec,

  build(ctx) {
   const { rig, kit, body, renderMode } = ctx;
   const simStats = [];
   const garmentMeta = rig._smplRig ? (rig.garmentMeta ||= []) : null;
   const serializeFabricMeta = (meshName, pieceKind, zDef, fabricId, fabric, cloth, isLooseCloth) => {
    if (!garmentMeta) return;
    const pbr = {};
    for (const [k, v] of Object.entries(fabric.pbr || {})) {
     if (k === 'side' || k === 'depthWrite') continue;
     pbr[k] = v;
    }
    let pinWeights = null;
    if (cloth && cloth.invMass) {
     pinWeights = [];
     for (let i = 0; i < cloth.invMass.length; i++) {
      if (cloth.invMass[i] === 0) pinWeights.push(1.0);
      else if (cloth.pinTargets?.has(i)) pinWeights.push(Number(cloth.pinTargets.get(i).strength.toFixed(3)));
      else pinWeights.push(0.0);
     }
    }
    garmentMeta.push({
     mesh_name: meshName,
     slot: spec.slot,
     piece_kind: pieceKind,
     fabric_id: fabricId,
     color_hex: zDef?.color || '#d0cbc4',
     physics: { ...(fabric.physics || {}) },
     pbr,
     is_loose_cloth: Boolean(isLooseCloth),
     pin_weights: pinWeights,
    });
   };
   const pieceState = new Map(); // pieceId -> { cloth, mesh, info }
   const matCache = new Map();

   function getZoneMat(zoneName, extraOpts = {}) {
    const sideKey = extraOpts.sideCtx ? String(extraOpts.sideCtx.side) : 'none';
    const key = zoneName + '|' + sideKey + '|' + (extraOpts.uvWidth || 1024);
    if (matCache.has(key)) return matCache.get(key);
    const m = buildDeclarativeZoneMaterial(spec, zoneName, {
     renderMode,
     uvWidth: extraOpts.uvWidth || 1024,
     uvHeight: extraOpts.uvHeight || 1024,
     sideCtx: extraOpts.sideCtx || null,
    });
    matCache.set(key, m);
    return m;
   }

   // ---- BUILD ALL DECLARATIVE PIECES ----
   for (const pc of spec.pieces) {
    const zDef = spec.zones[pc.zone];
    const fabricId = resolveFabricId(zDef.fabric) || 'jersey_cotton';
    const fabric = getFabric(fabricId);
    const mat = getZoneMat(pc.zone, { uvWidth: pc.uvSize || 1024, uvHeight: pc.uvSize || 1024 });

    // --- 1. WAISTBAND ---
    if (pc.kind === 'waistband') {
     const riseV = riseToV(body, pc.rise || 'mid');
     const wbH = pc.height ?? 0.068;
     const vBot = clamp(riseV - wbH / body.trunk, 0.14, riseV - 0.02);
     const ease = pc.ease ?? 0.022;
     const ruched = Boolean(pc.ruched);
     const rucheDepth = pc.rucheDepth ?? 0.009;
     const g = grid(64, 10, (u, t) => {
      const v = vBot + (riseV - vBot) * t;
      const ripple = ruched ? rucheDepth * sin(u * tau * 28) * sin(t * PI) : 0;
      const lip = 0.007 * sin(t * PI) + ripple;
      const pt = body.torsoPoint(u, v, { ease: ease + lip, mode: 'cling', waistBridge: 0.04 });
      return [pt.x, pt.y, pt.z, u, t];
     });
     tones(g, (_, __, ___, idx) => {
      const t = Math.floor(idx / 65) / 10;
      const k = 0.93 + 0.07 * sin(t * PI);
      return [k, k, k];
     });
     const m = kit.mesh(rig.hips, g, mat);
     m.name = pc.id || 'Waistband';
     pieceState.set(pc.id || 'waistband', { mesh: m, riseV, yTop: body.yAt(riseV), yBot: body.yAt(vBot) });
    }

    // --- 2. SKIRT (Real XPBD Fabric Simulation!) ---
    else if (pc.kind === 'skirt') {
     const riseV = riseToV(body, pc.rise || 'mid');
     const yTop = body.yAt(riseV) - (pc.yTopOffset || 0);
     const lengthFrac = clamp(pc.length ?? 0.36, 0.10, 1.02);
     const yBottom = body.yAt('lowHip') - body.leg * lengthFrac;
     const f = pc.fit || {};
     const ease = Math.max(f.ease ?? 0.030, 0.028);
     const flare = f.flare ?? 0.12;
     const hipCling = f.hipCling ?? 0.65;
     const hemFn = makeSkirtHemFn(pc, body);
     const pleatCount = pc.pleats?.count ?? 0;
     const pleatDepth = pc.pleats?.depth ?? 0;

     const cols = 64, rows = 32;
     const cloth = createClothGrid({
      cols, rows, wrapU: true,
      sample: (u, vRow) => {
       const t = 1 - vRow; // t=0 at top waistband, t=1 at bottom hem
       const pt = body.skirtPoint(u, t, {
        yTop, yBottom, ease, flareX: flare, flareZ: flare * 0.88,
        pleatAmp: pleatDepth, pleatCount: pleatCount || 12,
        hipCling, hemFn,
       });
       return [pt.x, pt.y, pt.z, u, vRow];
      },
     });

     // Pin waistband top 2 rows firmly to the body waist/hip!
     for (let i = 0; i <= cols; i++) {
      pinVertex(cloth, i, rows, 1.0);
      pinVertex(cloth, i, rows - 1, 0.85);
     }
     // Softly hug upper hip yoke if hipCling is high
     if (hipCling > 0.72) {
      const hugRows = Math.round(rows * 0.30);
      for (let j = rows - hugRows; j < rows - 1; j++) {
       const str = 0.22 * smooth((j - (rows - hugRows)) / hugRows);
       for (let i = 0; i <= cols; i++) pinVertex(cloth, i, j, str);
      }
     }

     const simCfg = pc.simulate || { enabled: true };
     if (simCfg.enabled !== false) {
      const stats = simulateCloth(cloth, body, {
       fabric: fabricId,
       steps: simCfg.steps ?? 48,
       collideTorso: true,
       collideLegs: true,
       layerOffset: (pc.layer || 0) * 0.012,
       rucheProfile: makeRucheProfile(pc.rucheZones),
       radialPerturb: simCfg.perturb ?? 0.004,
       maxDropY: -body.leg * 1.01,
      });
      simStats.push({ piece: pc.id || 'skirt', ...stats });
     }

     const geo = clothToGeometry(cloth, { addLegMorphs: true, yMorphPivot: body.yAt('highHip'), rucheZones: pc.rucheZones });
     const mesh = kit.mesh(rig.hips, geo, mat);
     mesh.name = pc.id || 'Skirt';
     fit.registerSkirtMesh(rig, mesh);
     serializeFabricMeta(mesh.name, 'skirt', zDef, fabricId, fabric, cloth, true);
     pieceState.set(pc.id || 'skirt', { cloth, mesh, yTop, yBottom, riseV });
    }

    // --- 3. RUFFLE TIER (Physics-Simulated Gathered Organic Flounce!) ---
    else if (pc.kind === 'ruffle_tier') {
     const parentSt = pc.attachTo ? pieceState.get(pc.attachTo) : null;
     const attachV = clamp(pc.attachV ?? 0.15, 0.0, 1.0);
     const drop = (pc.drop ?? 0.16) * body.leg;
     const gather = clamp(pc.gather ?? 1.75, 1.10, 2.50);
     const flare = pc.flare ?? 0.14;
     const layerIdx = pc.layer ?? 1;
     const layerOff = 0.014 + layerIdx * 0.015;
     const cols = 72, rows = 16;

     // Sample the LIVE simulated parent anchor curve at `attachV` (or directly on body!)
     const topRing = [];
     for (let i = 0; i <= cols; i++) {
      const u = i / cols;
      let ax, ay, az;
      if (parentSt?.cloth) {
       [ax, ay, az] = sampleSimulatedCloth(parentSt.cloth, u, attachV);
      } else {
       const riseV = riseToV(body, pc.rise || 'low');
       const pt = body.torsoPoint(u, riseV, { ease: 0.024, mode: 'cling' });
       ax = pt.x; ay = pt.y; az = pt.z;
      }
      // Push attachment seam cleanly proud of parent cloth by layerOff so top seam matches collision margin!
      const rad = Math.hypot(ax, az) || 1;
      topRing.push([ax + (ax / rad) * layerOff * 0.92, ay, az + (az / rad) * layerOff * 0.92]);
     }

     const hemShape = pc.hemShape || 'wavy';
     const cloth = createClothGrid({
      cols, rows, wrapU: true,
      sample: (u, vRow) => {
       // vRow = 1 is stitched top seam, vRow = 0 is fluttering lower ruffle hem!
       const t = 1 - vRow;
       const [tx, ty, tz] = topRing[Math.round(u * cols)];
       const a = tau * (u - 0.5);
       const sa = sin(a), ca = cos(a);
       // Natural downward-draping vertical ruffle pleats seeded directly from `gather` fullness!
       const waveFreq = Math.round(9 + (gather - 1.0) * 5);
       const waveAmp = (gather - 1.0) * 0.036 * smooth(t / 0.72);
       const ripple = (sin(a * waveFreq + layerIdx * 1.1) * 0.68 + cos(a * (waveFreq + 5) - layerIdx) * 0.32) * waveAmp;
       const hemWave = hemShape === 'scalloped' ? Math.abs(sin(u * PI * 18)) * 0.018 : 0;
       // Gentle outward drape cone (scaled modestly so ruffles hang downward naturally instead of sticking out horizontally!)
       const outR = (flare * 0.52) * t + layerOff * (0.45 + 0.45 * t) + ripple;
       return [tx + sa * outR, ty - drop * t + hemWave * t, tz + ca * outR, u, vRow];
      },
     });

     // Stitch top row tightly to parent seam
     for (let i = 0; i <= cols; i++) {
      pinVertex(cloth, i, rows, 1.0);
      pinVertex(cloth, i, rows - 1, 0.55);
     }

     // Real XPBD physics simulation: subtle extra weft fullness lets gravity pull waves naturally downward!
     const simCfg = pc.simulate || { enabled: true };
     if (simCfg.enabled !== false) {
      const stats = simulateCloth(cloth, body, {
       fabric: fabricId,
       steps: simCfg.steps ?? 55,
       gravity: 4.8,
       collideTorso: true,
       collideLegs: true,
       layerOffset: layerOff,
       gatherProfile: (u, vRow) => {
        const t = 1 - vRow;
        return 1.0 + (gather - 1.0) * 0.14 * smooth(t / 0.75);
       },
       radialPerturb: (gather - 1.0) * 0.008,
       maxDropY: -body.leg * 0.99,
      });
      simStats.push({ piece: pc.id || 'ruffle_tier', ...stats });
     }

     const geo = clothToGeometry(cloth, { addLegMorphs: true, yMorphPivot: body.yAt('highHip'), aoStrength: 0.16 });
     const mesh = kit.mesh(rig.hips, geo, mat);
     mesh.name = pc.id || 'RuffleTier';
     fit.registerSkirtMesh(rig, mesh);
     serializeFabricMeta(mesh.name, 'ruffle_tier', zDef, fabricId, fabric, cloth, true);
     pieceState.set(pc.id || 'ruffle_' + layerIdx, { cloth, mesh });
    }

    // --- 4. DRESS (Continuous Bodice-to-Skirt with Real XPBD Drape & Ruching!) ---
    else if (pc.kind === 'dress') {
     const vTopFn = makeNecklineFn(pc);
     const lengthFrac = clamp(pc.length ?? 0.42, 0.12, 1.02);
     const yBottom = body.yAt('lowHip') - body.leg * lengthFrac;
     const hemFn = makeSkirtHemFn(pc, body);
     const f = pc.fit || {};
     const ease = f.ease ?? 0.022;
     const mode = f.mode || 'cling';
     const bustBridge = f.bustBridge ?? 0.50;
     const waistBridge = f.waistBridge ?? 0.14;
     const flare = f.flare ?? 0.10;
     const hipCling = f.hipCling ?? 0.72;
     const yHipJoin = body.yAt('highHip');

     const cols = 72, rows = 48;
     const cloth = createClothGrid({
      cols, rows, wrapU: true,
      sample: (u, vRow) => {
       const vt = vTopFn(u);
       const yTopLocal = body.yAt(vt);
       const yBotLocal = yBottom + hemFn(u);
       const y = yBotLocal + (yTopLocal - yBotLocal) * vRow;

       let x, z;
       if (y >= yHipJoin) {
        const vT = body.vAtY(y);
        const pt = body.torsoPoint(u, vT, { ease, mode, bustBridge, waistBridge });
        x = pt.x; z = pt.z;
       } else {
        const tSk = clamp((yHipJoin - y) / Math.max(0.08, yHipJoin - yBotLocal));
        const pt = body.skirtPoint(u, tSk, {
         yTop: yHipJoin, yBottom: yBotLocal, ease,
         flareX: flare, flareZ: flare * 0.88, hipCling,
        });
        x = pt.x; z = pt.z;
       }
       // Expressive 3D physical horizontal gathering waves inside any declared rucheZones!
       if (Array.isArray(pc.rucheZones)) {
        const a = tau * (u - 0.5);
        for (const rz of pc.rucheZones) {
         const duRaw = Math.abs(u - (rz.u ?? 0.75));
         const du = Math.min(duRaw, 1 - duRaw);
         const rw = rz.width ?? 0.12;
         const [v0, v1] = rz.vRange || [0.04, 0.55];
         if (vRow >= v0 && vRow <= v1 && du < rw * 2.2) {
          const env = Math.exp(-((du / rw) ** 2)) * smooth((vRow - v0) / 0.08) * smooth((v1 - vRow) / 0.08);
          const wave = 0.024 * (rz.strength ?? 0.45) * sin(vRow * PI * 32) * env;
          x += sin(a) * wave;
          z += cos(a) * wave;
         }
        }
       }
       return [x, y, z, u, vRow];
      },
     });

     // Pin upper neckline & anchor bodice softly while letting lower skirt + ruched zones simulate freely!
     for (let i = 0; i <= cols; i++) {
      pinVertex(cloth, i, rows, 1.0);
      pinVertex(cloth, i, rows - 1, 0.90);
     }
     for (let j = Math.round(rows * 0.56); j < rows - 1; j++) {
      const str = 0.30 * smooth((j - rows * 0.56) / (rows * 0.42));
      for (let i = 0; i <= cols; i++) pinVertex(cloth, i, j, str);
     }

     const simCfg = pc.simulate || { enabled: true };
     if (simCfg.enabled !== false) {
      const stats = simulateCloth(cloth, body, {
       fabric: fabricId,
       steps: simCfg.steps ?? 52,
       collideTorso: true,
       collideLegs: true,
       rucheProfile: makeRucheProfile(pc.rucheZones),
       radialPerturb: 0.004,
       maxDropY: -body.leg * 1.00,
      });
      simStats.push({ piece: pc.id || 'dress', ...stats });
     }

     const geo = clothToGeometry(cloth, { addLegMorphs: true, yMorphPivot: body.yAt('highHip'), rucheZones: pc.rucheZones });
     const mesh = kit.mesh(rig.hips, geo, mat);
     mesh.name = pc.id || 'Dress';
     fit.registerSkirtMesh(rig, mesh);
     serializeFabricMeta(mesh.name, 'dress', zDef, fabricId, fabric, cloth, true);
     pieceState.set(pc.id || 'dress', { cloth, mesh, vTopFn, yBottom, hemFn });
    }

    // --- 5. BODICE (Tops, Hoodies, Corsets, Cardigans, Jackets, Sweaters) ---
    else if (pc.kind === 'bodice') {
     const vTopFn = makeNecklineFn(pc);
     const vBotFn = makeBodiceHemFn(pc, body);
     const f = pc.fit || {};
     const openF = pc.openFront
      ? (t => {
       const st = pc.openFront.startT ?? 0.55;
       const gTop = pc.openFront.gapTop ?? 0.085;
       const gBot = pc.openFront.gapBottom ?? 0.008;
       return t >= st ? gBot + (gTop - gBot) * smooth((t - st) / Math.max(0.05, 1 - st)) : gBot;
      })
      : null;

     const built = fit.buildTorsoShell(ctx, {
      name: pc.id || 'Bodice',
      material: mat,
      cols: 72, rows: 44,
      vBottom: vBotFn,
      vTop: vTopFn,
      openFront: openF,
      ease: f.ease ?? 0.025,
      mode: f.mode || 'cling',
      bustBridge: f.bustBridge ?? null,
      waistBridge: f.waistBridge ?? null,
      hipFlare: f.hipFlare ?? 0,
      dropShoulder: f.dropShoulder ?? 0,
      thickness: pc.thickness ?? 0.010,
     });
     serializeFabricMeta(built.mesh.name, 'bodice', zDef, fabricId, fabric, null, false);
     pieceState.set(pc.id || 'bodice', { mesh: built.mesh, sample: built.sample, vTopFn, vBotFn });
    }

    // --- 6. TROUSERS (Unified 4-Panel Sewn Pattern Manifold + XPBD Cloth Drape!) ---
    else if (pc.kind === 'trousers') {
     const rise = pc.rise || 'high';
     const lengthFrac = clamp(pc.length ?? 0.96, 0.20, 1.02);
     const baggy = clamp(pc.baggy ?? 0.60, 0, 1.15);
     const flare = clamp(pc.flare ?? 0.04, 0, 0.30);
     const ease = pc.ease ?? 0.026;
     const wb = pc.waistband || { height: 0.08, ruched: false };
     const wbZone = (wb.zone && spec.zones[wb.zone]) ? wb.zone : pc.zone;

     // Render Left Half (+1), Right Half (-1), and Waistband canvases for the unified trouser atlas
     const leftRes = renderDeclarativeZoneCanvas(spec, pc.zone, {
      renderMode, uvWidth: 1024, uvHeight: 1664, sideCtx: { side: +1 }, forceCanvas: true,
     });
     const rightRes = renderDeclarativeZoneCanvas(spec, pc.zone, {
      renderMode, uvWidth: 1024, uvHeight: 1664, sideCtx: { side: -1 }, forceCanvas: true,
     });
     const wbRes = renderDeclarativeZoneCanvas(spec, wbZone, {
      renderMode, uvWidth: 1024, uvHeight: 256, sideCtx: null, forceCanvas: true,
     });

     const simCfg = pc.simulate || { enabled: true };
     const built = buildSewnTrousers(ctx, {
      name: pc.id || 'Trousers',
      material: mat,
      fabric: fabricId,
      leftCanvas: leftRes?.canvas || null,
      rightCanvas: rightRes?.canvas || null,
      waistbandCanvas: wbRes?.canvas || null,
      rise,
      lengthFrac,
      ease,
      baggy,
      flare,
      waistbandHeight: wb.height ?? 0.075,
      ruchedWaist: Boolean(wb.ruched),
      rucheDepth: wb.rucheDepth ?? 0.011,
      simulate: simCfg.enabled !== false,
      simSteps: simCfg.steps ?? 32,
      addTailorSeams: true,
      isBlueprint: renderMode === 'blueprint',
     });
     if (built.simStats) simStats.push({ piece: pc.id || 'trousers', ...built.simStats });
     serializeFabricMeta(built.mesh.name, 'trousers', zDef, fabricId, fabric, built.trouserData?.cloth || null, false);

     pieceState.set(pc.id || 'trousers', {
      mesh: built.mesh,
      trouserData: built.trouserData,
      legMeshes: built.legMeshes,
      riseV: built.riseV,
      baggy,
      flare,
      ease,
      legEnd: built.pattern.yHem,
      legTop: built.pattern.yWaistBot,
     });
    }

    // --- 7. SLEEVE ---
    else if (pc.kind === 'sleeve') {
     const sides = (pc.sides || ['left', 'right']).map(x => x === 'left' ? 1 : -1);
     for (const side of sides) {
      const jaggedFn = pc.jaggedCuff
       ? (u => -Math.abs(((u * (pc.jaggedCuff.peaks ?? 4)) % 1) * 2 - 1) * (pc.jaggedCuff.depth ?? 0.08))
       : null;
      fit.buildSleeve(ctx, side, {
       name: (pc.id || 'Sleeve') + side,
       material: mat,
       lengthFrac: pc.length ?? 0.94,
       ease: pc.ease ?? 0.028,
       cuffFlare: pc.cuffFlare ?? 0,
       jaggedCuff: jaggedFn,
      });
      serializeFabricMeta((pc.id || 'Sleeve') + side, 'sleeve', zDef, fabricId, fabric, null, false);
     }
    }

    // --- 8. FLUTTER SLEEVE (Physics-Simulated Ruffled Cap/Wing Sleeve with Chest+Arm Skinning!) ---
    else if (pc.kind === 'flutter_sleeve') {
     const sides = pc.side === 'both' ? [-1, 1] : [pc.side === 'left' ? 1 : -1];
     const drop = (pc.drop ?? 0.34) * body.armReach * 1.45;
     const gather = clamp(pc.gather ?? 1.85, 1.2, 2.5);
     const cols = 32, rows = 16;

     for (const side of sides) {
      const arm = rig.arms.find(a => a.s === side);
      const sh = body.shoulderTop(side, 0.28);
      const armR = body.armRadius;

      // Drape a generous curved wing capelet cleanly OVER & OUTSIDE the deltoid ridge!
      const shoulderApexY = Math.max(sh[1] + 0.045, body.shoulderY + armR + 0.032);
      const cloth = createClothGrid({
       cols, rows, wrapU: false,
       sample: (u, vRow) => {
        // u=0 front chest edge -> u=0.5 outer shoulder crest -> u=1 back shoulder edge
        // vRow=1 anchored on shoulder ridge -> vRow=0 fluttering wing hem!
        const t = 1 - vRow;
        const arc = (u - 0.5) * PI * (pc.arcSpan ?? 1.20);
        const capX = sh[0] + side * (armR * 0.72 + 0.038 + t * drop * 0.72) * (0.64 + 0.36 * cos(arc));
        const capY = shoulderApexY - t * drop * (0.74 + 0.26 * cos(arc)) - Math.abs(sin(arc)) * 0.018;
        const capZ = sin(arc) * (armR * 1.32 + 0.028 + t * drop * 0.54) + 0.012;
        const ruffle = (gather - 1.0) * 0.022 * sin(u * PI * 7) * smooth(t / 0.72);
        return [capX + side * ruffle, capY, capZ + ruffle * 0.45, u, vRow];
       },
      });
      for (let i = 0; i <= cols; i++) {
       pinVertex(cloth, i, rows, 1.0);
       pinVertex(cloth, i, rows - 1, 0.65);
      }
      const stats = simulateCloth(cloth, body, {
       fabric: fabricId,
       steps: pc.simulate?.steps ?? 45,
       gravity: 3.4,
       collideTorso: true,
       collideLegs: false,
       collideArms: true,
       collisionMargin: 0.016,
       skipCollisionRowsTop: 3,
       gatherProfile: (u, vRow) => 1.0 + (gather - 1.0) * 0.22 * smooth((1 - vRow) / 0.75),
       radialPerturb: 0.008,
      });
      simStats.push({ piece: (pc.id || 'flutter_sleeve') + side, ...stats });

      const geo = clothToGeometry(cloth, { aoStrength: 0.14 });
      if (arm) {
       // Dual-bone skin to [rig.chest, arm.upper] so the flutter wing moves organically with arm swing!
       const posAttr = geo.attributes.position;
       const weights = [];
       const indices = [];
       for (let i = 0; i < posAttr.count; i++) {
        const j = Math.floor(i / (cols + 1));
        const t = 1 - j / rows; // 0 at shoulder ridge -> 1 at lower flutter hem
        const wArm = 0.15 + 0.52 * smooth(t / 0.85);
        weights.push(1 - wArm, wArm, 0, 0);
        indices.push(0, 1, 0, 0);
        posAttr.setY(i, posAttr.getY(i) + body.hipY);
       }
       geo.setAttribute('skinWeight', new T.Float32BufferAttribute(weights, 4));
       geo.setAttribute('skinIndex', new T.Uint16BufferAttribute(indices, 4));
       rig.root.updateMatrixWorld(true);
       const m = new T.SkinnedMesh(geo, kit.material(mat));
       m.name = (pc.id || 'FlutterSleeve') + side;
       m.frustumCulled = false;
       m.castShadow = m.receiveShadow = true;
       rig.root.add(m);
       m.bind(new T.Skeleton([rig.chest, arm.upper]));
      } else {
       const m = kit.mesh(rig.chest, geo, mat);
       m.name = (pc.id || 'FlutterSleeve') + side;
      }
     }
    }

    // --- 9. COLLAR / HOOD ---
    else if (pc.kind === 'collar') {
     if (pc.style === 'hood') {
      fit.buildHood(ctx, {
       name: pc.id || 'Hood',
       material: mat,
       volume: pc.volume ?? 0.55,
       drawstrings: pc.drawstrings !== false,
      });
     } else {
      // Sculpted collar band / wide lapel / 70s dagger collar
      const isWide = pc.style === 'wide_lapel' || pc.style === 'dagger_70s' || pc.style === 'sailor_flap';
      // Spread is an allowance in body units. A normalized slider value
      // applied as radial ease produces a floating disc wider than the head.
      const spread = clamp(pc.spread ?? (isWide ? 0.095 : 0.03), 0, isWide ? 0.16 : 0.07);
      const height = clamp(pc.height ?? 0.07, 0.015, 0.16);
      const g = grid(56, 12, (u, t) => {
       const a = tau * (u - 0.5);
       const front = Math.max(0, cos(a));
       const lapel = bell((Math.abs(a) - 0.46) / 0.35);
       const fall = pc.style === 'dagger_70s' ? 0.20 : 0.13;
       const vNeck = body.v.neck - 0.02 - (isWide ? (0.033 + fall * lapel + 0.04 * front) * t : 0.105 * (1-t));
       const pt = body.torsoPoint(u, clamp(vNeck, 0.55, 0.96), {
        ease: 0.035 + spread * t * (isWide ? 0.32 + 0.56 * lapel : 1),
        mode: 'structured',
       });
       return [pt.x, pt.y + (isWide ? height * (1 - t * 1.4) : height * t), pt.z, u, t];
      });
      tones(g, () => [0.96, 0.96, 0.96]);
      const m = kit.mesh(rig.chest, g, mat);
      m.name = pc.id || 'Collar';
     }
    }
   }

   // ---- BUILD ALL DECLARATIVE 3D ATTACHMENTS ----
   for (const att of (spec.attachments || [])) {
    const mat = att.zone ? getZoneMat(att.zone) : getZoneMat(Object.keys(spec.zones)[0]);

    if (att.kind === 'cargo_pocket') {
     const mount = att.mount || 'leg_outer';
     const sides = (att.sides || ['left', 'right']).map(x => x === 'left' ? 1 : -1);
     const btnMat = att.buttonZone ? getZoneMat(att.buttonZone) : null;

     if (mount === 'leg_outer') {
      // Locate trouser info so pocket sits 100% FLUSH on the LIVE simulated unified outer trouser surface!
      const tr = Array.from(pieceState.values()).find(st => st.legMeshes || st.trouserData);
      const vPos = clamp(att.vPos ?? 0.60, 0.25, 0.85);
      const yawFwd = att.yawForward ?? 0.24;
      const pWidthRaw = att.width ?? 0.19;
      const pHeight = att.height ?? 0.23;
      const pDepthBase = att.depth ?? 0.052;
      const L = body.leg;
      for (const side of sides) {
       const legRec = tr?.legMeshes?.find(l => l.s === side) || rig.legs.find(l => l.s === side);
       let px, py, pz;
       let yaw = side * (PI * 0.5 - yawFwd);
       let pitch = 0;
       let pWidth = pWidthRaw;
       let pDepth = pDepthBase;
       let sag = 0;

       if (tr?.trouserData) {
        const uTarget = side > 0 ? (0.75 - yawFwd / tau) : (0.25 + yawFwd / tau);
        const pt = sampleTrouserSurface(tr.trouserData, side, uTarget, vPos);
        const ptTop = sampleTrouserSurface(tr.trouserData, side, uTarget, clamp(vPos + 0.08));
        const ptBot = sampleTrouserSurface(tr.trouserData, side, uTarget, clamp(vPos - 0.08));
        const legCx = side * body.thighSocket;
        const dx = pt.x - legCx;
        const dz = pt.z;
        const localR = Math.hypot(dx, dz) || 0.22;

        // Adapt pocket width modestly on very slender thighs so corners wrap cleanly without floating!
        pWidth = Math.min(pWidthRaw, localR * 1.12);
        const widthRatio = clamp((pWidth * 0.5) / Math.max(0.14, localR), 0, 0.84);
        sag = localR * (1 - Math.sqrt(1 - widthRatio * widthRatio));
        pDepth = pDepthBase + sag + 0.008;

        // Embed pocket back cleanly inside simulated cloth by (sag + 0.014) along outward radial!
        const embed = sag + 0.014;
        px = dx - (dx / localR) * embed;
        py = pt.y;
        pz = dz - (dz / localR) * embed;
        yaw = Math.atan2(pt.nx, pt.nz);
        const radTop = Math.hypot(ptTop.x - legCx, ptTop.z);
        const radBot = Math.hypot(ptBot.x - legCx, ptBot.z);
        pitch = -Math.atan2(radTop - radBot, Math.max(0.04, ptTop.y - ptBot.y));
       } else {
        const legEnd = tr?.legEnd ?? -L * 0.96;
        const legTop = tr?.legTop ?? 0.088;
        const yLocal = legEnd + (legTop - legEnd) * vPos;
        const [, sx, , zOff] = body.legDimsFn(clamp(yLocal, -L * 1.02, 0.08));
        const baggyExtra = (tr?.baggy ?? 0.65) * (0.048 + 0.088 * (1 - vPos * 0.42));
        const outerR = sx + (tr?.ease ?? 0.028) + baggyExtra;
        px = side * (outerR - 0.008) * cos(yawFwd);
        py = yLocal;
        pz = zOff + outerR * sin(yawFwd) * 0.72 + (att.zOffset ?? 0.010);
       }

       const pg = fit.buildBellowsPocket(
        ctx,
        legRec.thigh,
        [px, py, pz],
        [0, yaw, 0],
        {
         name: (att.id || 'CargoPocket') + side,
         material: mat,
         width: pWidth,
         height: pHeight,
         depth: pDepth,
         flapRatio: att.flapRatio ?? 0.30,
         buttonMaterial: btnMat,
        }
       );
       pg.rotation.order = 'YXZ';
       pg.rotation.set(pitch, yaw, 0);

       // Gently curve pouch & flap around the cylindrical thigh so pocket edges sit 100% flush!
       if (sag > 0.002) {
        for (const [childSuffix, wScale, cFac] of [['_Pouch', 1.0, 0.58], ['_Flap', 1.07, 0.62]]) {
         const sub = pg.getObjectByName(pg.name + childSuffix);
         if (!sub) continue;
         const pos = sub.geometry.attributes.position;
         const halfW = Math.max(0.04, pWidth * wScale * 0.5);
         for (let i = 0; i < pos.count; i++) {
          const lx = pos.getX(i);
          const lz = pos.getZ(i);
          const nx = clamp(lx / halfW, -1.08, 1.08);
          pos.setZ(i, lz - sag * cFac * (nx * nx));
         }
         pos.needsUpdate = true;
         sub.geometry.computeVertexNormals();
        }
       }
      }
     } else if (mount === 'arm_outer') {
      const vPos = clamp(att.vPos ?? 0.68, 0.30, 0.88);
      for (const side of sides) {
       const arm = rig.arms.find(a => a.s === side);
       const yLocal = -body.armReach * (1 - vPos) * 1.4;
       const [, sx] = body.armDimsFn(clamp(yLocal, -body.armReach * 1.8, 0.08));
       fit.buildBellowsPocket(
        ctx,
        arm.upper,
        [side * (sx + 0.028), yLocal, 0.01],
        [0, side * PI * 0.5, 0],
        {
         name: (att.id || 'SleevePocket') + side,
         material: mat,
         width: att.width ?? 0.10,
         height: att.height ?? 0.13,
         depth: att.depth ?? 0.030,
         flapRatio: att.flapRatio ?? 0.32,
         buttonMaterial: btnMat,
        }
       );
      }
     }
    } else if (att.kind === 'strap') {
     const sides = (att.sides || ['left', 'right']).map(x => x === 'left' ? 1 : -1);
     for (const side of sides) {
      fit.buildShoulderStrap(ctx, side, {
       name: (att.id || 'Strap') + side,
       material: mat,
       uFront: att.uFront ?? (0.5 + side * 0.135),
       vFront: att.vFront ?? 0.74,
       uBack: att.uBack ?? (0.5 + side * 0.365),
       vBack: att.vBack ?? 0.76,
       shoulderInset: att.shoulderInset ?? 0.45,
       width: att.width ?? 0.052,
       thickness: att.thickness ?? 0.014,
       ease: att.ease ?? 0.022,
      });
     }
    } else if (att.kind === 'ribbon_bow') {
     const mount = att.mount || 'hip_left';
     let pos, rot, parent = rig.hips, outwardLift = 0.032;
     if (mount === 'shoulder_right' || mount === 'shoulder_left') {
      const s = mount === 'shoulder_left' ? 1 : -1;
      const sh = body.shoulderTop(s, 0.26);
      pos = [sh[0] + s * 0.068, sh[1] + 0.052, sh[2] + 0.048];
      rot = [0.14, s * 0.62, -s * 0.22];
      parent = rig.chest;
      outwardLift = 0.044;
     } else if (mount === 'hip_left' || mount === 'hip_right') {
      const s = mount === 'hip_left' ? 1 : -1;
      const u = s > 0 ? 0.74 : 0.26;
      const dressSt = Array.from(pieceState.values()).find(st => st.cloth);
      if (dressSt?.cloth) {
       const p = sampleSimulatedCloth(dressSt.cloth, u, att.v ?? 0.28);
       pos = [p[0] + s * 0.034, p[1], p[2] + 0.024];
      } else {
       const pt = body.torsoPoint(u, body.v.lowHip, { ease: 0.046, mode: 'cling' });
       pos = [pt.x, pt.y, pt.z];
      }
      rot = [0, s * 1.18, 0];
      outwardLift = 0.042;
     } else {
      const pt = body.torsoPoint(att.u ?? 0.5, att.v ?? body.v.waist, { ease: 0.038, mode: 'cling' });
      pos = [pt.x, pt.y, pt.z];
      rot = [0, (att.u ?? 0.5 - 0.5) * tau, 0];
     }
     fit.buildRibbonBow(ctx, parent, pos, rot, {
      name: att.id || 'RibbonBow_' + mount,
      material: mat,
      scale: att.scale ?? 1.0,
      loopScale: att.loopScale ?? 1.28,
      tailLen: att.tailLen ?? 0.30,
      tailSpread: att.tailSpread ?? 0.044,
      outwardLift,
      thickness: att.thickness ?? 0.011,
     });
    } else if (att.kind === 'zipper') {
     const uZip = att.side === 'back' ? 0.0 : 0.5;
     const v0 = att.vStart ?? 0.24, v1 = att.vEnd ?? 0.88;
     const pullMat = att.pullZone ? getZoneMat(att.pullZone) : mat;
     fit.buildZipper(ctx, {
      name: att.id || 'Zipper',
      material: mat,
      pullMaterial: pullMat,
      radius: att.radius ?? 0.012,
      pullT: att.pullT ?? 0.90,
      samplePoint: t => body.torsoPoint(uZip, v0 + (v1 - v0) * t, { ease: att.ease ?? 0.032, mode: 'cling' }),
     });
    } else if (att.kind === 'buttons') {
     const count = clamp(Math.round(att.count ?? 4), 1, 12);
     const v0 = att.vStart ?? 0.30, v1 = att.vEnd ?? 0.65;
     const uBtn = att.u ?? 0.5;
     for (let i = 0; i < count; i++) {
      const v = count === 1 ? (v0 + v1) * 0.5 : v0 + ((v1 - v0) * i) / (count - 1);
      const pt = body.torsoPoint(uBtn, v, { ease: att.ease ?? 0.036, mode: 'structured' });
      fit.buildButton(ctx, [pt.x, pt.y, pt.z], [pt.nx, 0, pt.nz], {
       name: (att.id || 'Button') + '_' + i,
       material: mat,
       radius: att.radius ?? 0.020,
       style: att.style || 'dome',
      });
     }
    } else if (att.kind === 'belt_buckle') {
     const riseV = riseToV(body, att.rise || 'high');
     const beltMat = att.beltZone ? getZoneMat(att.beltZone) : mat;
     const buckleMat = att.buckleZone ? getZoneMat(att.buckleZone) : mat;
     const bg = group(rig.hips, att.id || 'BeltBuckle');
     const v0 = riseV - 0.042, v1 = riseV;
     const bGeo = grid(56, 6, (u, t) => {
      const pt = body.torsoPoint(u, v0 + (v1 - v0) * t, { ease: 0.038 + 0.005 * sin(t * PI), mode: 'cling' });
      return [pt.x, pt.y, pt.z, u, t];
     });
     tones(bGeo, () => [0.98, 0.98, 0.98]);
     kit.mesh(bg, bGeo, beltMat).name = 'BeltStrap';
     // Tactical snap buckle right at center front waist
     const fPt = body.torsoPoint(0.5, (v0 + v1) * 0.5, { ease: 0.048, mode: 'cling' });
     const bkGeo = new T.BoxGeometry(0.125, 0.078, 0.028);
     tones(bkGeo, () => [1, 1, 1]);
     kit.mesh(bg, bkGeo, buckleMat, fPt.x, fPt.y, fPt.z + 0.010).name = 'BuckleBody';
    } else if (att.kind === 'strip_grid') {
     for (const [si, st] of (att.strips || []).entries()) {
      fit.buildTorsoStrip(ctx, {
       name: (att.id || 'Strip') + '_' + si,
       material: mat,
       width: st.width ?? 0.022,
       lift: st.lift ?? 0.009,
       samplePoint: t => {
        const u = st.u0 + (st.u1 - st.u0) * t;
        const v = st.v0 + (st.v1 - st.v0) * t;
        return body.torsoPoint(u, v, { ease: st.ease ?? 0.032, mode: 'cling' });
       },
      });
     }
    }
   }

   rig.simStats = simStats;
   return { pieceState, simStats };
  },
 };
}
