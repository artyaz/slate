// Genuine 2D Sewing-Pattern Drafting & Topological Manifold Sewing (`pattern_tailor.mjs`).
// Drafts authentic anatomical 2D pattern blocks directly from the live character body
// measurements (`waistW`, `hipW`, `hipD`, `thighSocket`, `thighRadius`, `leg`, `trunk`),
// topologically sews panels into ONE continuous, watertight, crease-free cloth manifold,
// simulates drape with XPBD physics using 2D flat-pattern rest lengths, and binds the
// unified garment cleanly to multi-bone skeletal rigs.

import * as T from '../vendor/three.module.min.js';
import { clamp, sin, cos, PI, tau } from '../mesh.mjs';
import { smooth, bell } from '../surface.mjs';
import { getFabric, createFabricMaterial } from './fabrics.mjs';
import {
 createClothTopology,
 pinClothVertex,
 simulateClothMesh,
 computeWeldedNormals,
} from './cloth_sim.mjs';

function resolveRiseV(body, rise = 'high') {
 if (typeof rise === 'number' && Number.isFinite(rise)) return clamp(rise);
 if (rise === 'low') return body.v.highHip;
 if (rise === 'mid') return 0.335;
 return body.v.waist;
}

// ---------------------------------------------------------------------------
// 1. 2D Flat Trouser Pattern Block Drafting (`draftTrouserPattern`)
//    Drafts 4 authentic flat tailoring panels: Front-Left (FL), Front-Right (FR),
//    Back-Left (BL), Back-Right (BR) + Waistband strip, parameterized from live body!
// ---------------------------------------------------------------------------
export function draftTrouserPattern(body, opts = {}) {
 const {
  rise = 'high',
  lengthFrac = 0.96,
  ease = 0.026,
  baggy = 0.65,
  flare = 0.04,
  waistbandHeight = 0.08,
 } = opts;

 const riseV = resolveRiseV(body, rise);
 const yWaistTop = body.yAt(riseV);
 const wbH = Math.max(0, waistbandHeight ?? 0.08);
 const yWaistBot = wbH > 0 ? Math.max(body.yLowHip + 0.08, yWaistTop - wbH) : yWaistTop;
 const yLowHip = body.yLowHip;
 const L = body.leg;
 const yHem = -L * clamp(lengthFrac, 0.20, 1.03);

 // Tailored crotch fork depth: relaxed streetwear rise when baggy, crisp tailored rise when fitted
 const crotchDrop = 0.026 + 0.036 * clamp(baggy, 0, 1.2);
 const yFork = body.yCrotch - crotchDrop;

 // Quarter waist & hip arc measurements + authentic front/back J-curve crotch extensions
 // (back rise & crotch extension are deeper/longer than front to accommodate glutes smoothly!)
 const waistQuarter = (PI * 0.5) * Math.hypot(body.waistW + ease * 0.85, body.waistD + ease * 0.85) * 0.72;
 const hipQuarter = (PI * 0.5) * Math.hypot(body.hipW + ease, body.hipD + ease) * 0.72;
 const frontCrotchExt = (0.18 + 0.08 * baggy) * body.hipD;
 const backCrotchExt = (0.28 + 0.12 * baggy) * body.hipD;
 const riseHeight = Math.max(0.14, yWaistBot - yFork);
 const inseamLen = Math.max(0.16, yFork - yHem);
 const outseamLen = Math.max(0.30, yWaistBot - yHem);

 // Hem quarter-width from ankle radius + baggy + flare
 const [, ankleRx, ankleRz] = body.legDimsFn(clamp(yHem, -L * 1.03, 0.08));
 const hemRadius = Math.max(ankleRx, ankleRz) + ease + baggy * 0.115 + flare;
 const hemQuarter = PI * 0.5 * hemRadius;

 const makePanel = (id, side, isBack) => {
  const ext = isBack ? backCrotchExt : frontCrotchExt;
  const riseExtra = isBack ? 0.028 * (0.6 + 0.4 * body.bp.hips) : 0.0;
  const wWaist = waistQuarter * (isBack ? 1.03 : 0.97);
  const wHip = hipQuarter * (isBack ? 1.05 : 0.95);
  return {
   id,
   side, // +1 left, -1 right
   isBack,
   waistWidth: wWaist,
   hipWidth: wHip,
   crotchExtension: ext,
   riseHeight: riseHeight + riseExtra,
   inseamLength: inseamLen,
   outseamLength: outseamLen + riseExtra,
   hemWidth: hemQuarter * (isBack ? 1.04 : 0.96),
   // 2D flat pattern outline polygon in tailor coordinates (px, py) with py=0 at hem
   outline: [
    [0, 0], // inseam hem
    [hemQuarter, 0], // outseam hem
    [wHip * 0.55, inseamLen], // outseam at crotch level
    [wHip * 0.54, inseamLen + (yLowHip - yFork)], // outseam at hip apex
    [wWaist * 0.50, outseamLen + riseExtra], // outseam at waist
    [-wWaist * 0.50, outseamLen + riseExtra], // center front/back waist
    [-wHip * 0.50, inseamLen + (yLowHip - yFork)], // center front/back hip
    [-wHip * 0.50 - ext, inseamLen], // J-curve crotch fork point
   ],
  };
 };

 return {
  kind: 'trouser_4panel',
  rise,
  riseV,
  yWaistTop,
  yWaistBot,
  yLowHip,
  yFork,
  yHem,
  waistbandHeight: wbH,
  frontCrotchExt,
  backCrotchExt,
  outseamLen,
  inseamLen,
  panels: {
   FL: makePanel('FrontLeft', +1, false),
   FR: makePanel('FrontRight', -1, false),
   BL: makePanel('BackLeft', +1, true),
   BR: makePanel('BackRight', -1, true),
  },
  waistbandPanel: wbH > 0 ? { width: waistQuarter * 4, height: wbH } : null,
 };
}

// ---------------------------------------------------------------------------
// 2. 2D Bodice & Skirt Pattern Blocks (for sewn tops, dresses & paneled skirts)
// ---------------------------------------------------------------------------
export function draftBodicePattern(body, opts = {}) {
 const { vBottom = body.v.waist, vTop = body.v.shoulder, ease = 0.022 } = opts;
 const yBot = body.yAt(vBottom);
 const yTop = body.yAt(vTop);
 const height = Math.max(0.18, yTop - yBot);
 const chestQuarter = (PI * 0.5) * (body.shoulderW * 0.48 + body.waistD * 0.45 + ease);
 const waistQuarter = (PI * 0.5) * (body.waistW * 0.52 + body.waistD * 0.45 + ease);
 const bustDart = Math.max(0, chestQuarter - waistQuarter) * (0.45 + 0.35 * body.bp.bustShape);

 return {
  kind: 'bodice_2panel',
  yBot,
  yTop,
  height,
  panels: {
   Front: {
    id: 'BodiceFront',
    widthChest: chestQuarter * 2.04,
    widthWaist: waistQuarter * 2.00,
    waistDartIntake: bustDart,
    armscyeDepth: Math.max(0.10, yTop - body.yArmpit),
    shoulderSlope: body.bp.shoulderSlope,
   },
   Back: {
    id: 'BodiceBack',
    widthChest: chestQuarter * 1.96,
    widthWaist: waistQuarter * 2.00,
    waistDartIntake: bustDart * 0.65,
    armscyeDepth: Math.max(0.10, yTop - body.yArmpit),
    shoulderSlope: body.bp.shoulderSlope,
   },
  },
 };
}

export function draftSkirtPattern(body, opts = {}) {
 const { rise = 'mid', lengthFrac = 0.38, ease = 0.026, flare = 0.12 } = opts;
 const riseV = resolveRiseV(body, rise);
 const yTop = body.yAt(riseV);
 const yBot = body.yLowHip - body.leg * clamp(lengthFrac, 0.10, 1.02);
 const waistHalf = PI * (body.waistW + body.waistD) * 0.5 + ease * PI;
 const hipHalf = PI * (body.hipW + body.hipD) * 0.5 + ease * PI;
 const hemHalf = hipHalf + PI * flare;
 const dartIntake = Math.max(0, (hipHalf - waistHalf) * 0.42);
 return {
  kind: 'skirt_2panel',
  riseV,
  yTop,
  yBot,
  length: Math.max(0.14, yTop - yBot),
  panels: {
   Front: { id: 'SkirtFront', waistWidth: waistHalf, hipWidth: hipHalf, hemWidth: hemHalf, dartIntake: dartIntake * 0.42 },
   Back: { id: 'SkirtBack', waistWidth: waistHalf, hipWidth: hipHalf, hemWidth: hemHalf, dartIntake: dartIntake * 0.58 },
  },
 };
}

// ---------------------------------------------------------------------------
// 3. Sewn 4-Panel Unified Manifold Bifurcated Trouser Cloth (`createSewnTrouserCloth`)
//    ZERO separate pelvis pill! ZERO detached Lego leg tubes!
//    Constructs ONE 100% continuous, pure-quad orientable manifold from waistband ->
//    waist -> hip -> glute drape -> J-curve crotch saddle -> left & right legs -> hems.
// ---------------------------------------------------------------------------
export function createSewnTrouserCloth(body, opts = {}) {
 const {
  rise = 'high',
  lengthFrac = 0.96,
  ease = 0.026,
  baggy = 0.65,
  flare = 0.04,
  waistbandHeight = 0.08,
  ruchedWaist = false,
  rucheDepth = 0.011,
  fabric = 'cargo_nylon',
  simulate = true,
  simSteps = 32,
  legEaseFn = null,
 } = opts;

 const pattern = draftTrouserPattern(body, { rise, lengthFrac, ease, baggy, flare, waistbandHeight });
 const { yWaistTop, yWaistBot, yLowHip, yFork, yHem, waistbandHeight: wbH } = pattern;
 const L = body.leg;
 const skinDims = body.legDimsFn;

 // Manifold topology resolution:
 //   M = 24 segments per half-hip -> N_hip = 48 segments around full waist/hip
 //   B = 8 segments along crotch bridge (7 interior vertices) -> N_leg = M + B = 32 segments per leg!
 const M = 24;
 const N_hip = M * 2; // 48
 const B = 8;
 const N_leg = M + B; // 32
 const R_hip = 14;    // rings from fork (0) up to yWaistBot (R_hip)
 const R_wb = wbH > 0 ? 8 : 0; // rings from yWaistBot (0) up to yWaistTop (R_wb)
 const R_leg = 28;    // rings per leg from fork (0) down to yHem (R_leg)

 const positions = [];
 const patternXY = [];
 const vertMeta = []; // per welded vertex: { region, yInit, side, uHip, uLeg, isSeam, isBridge, isWaistband, r, k }

 function addVert(x, y, z, px, py, meta) {
  const idx = positions.length / 3;
  positions.push(x, y, z);
  patternXY.push(px, py);
  vertMeta.push(meta);
  return idx;
 }

 // Pre-sample the real body's widest hip/glute ring at yLowHip (with clean tailored ease — NO pill inflation!)
 const hipEase = Math.max(0.022, ease);
 const hipApexAt = u => body.torsoPoint(u, body.v.lowHip, { ease: hipEase, mode: 'cling', waistBridge: 0.05 });

 // Compute leg cross-section helper for a given side (+1 left, -1 right), leg angle `a = tau*(uLeg - 0.5)`,
 // and normalized descent `t` (0 at fork -> 1 at ankle hem).
 // Crucially ensures:
 //   - Smooth continuous drape from hip/glute apex down the outer/front/back leg (ZERO pill shelf!)
 //   - Clean inner-thigh clearance so left & right legs never interpenetrate!
 const hipOuterApexX = Math.max(
  Math.abs(hipApexAt(0.75).x),
  body.thighSocket + body.thighRadius * 1.12 + hipEase
 );
 const hipBackApexZ = Math.min(
  hipApexAt(0.0).z,
  hipApexAt(0.92).z,
  hipApexAt(0.08).z
 );
 const hipFrontApexZ = Math.max(
  hipApexAt(0.5).z,
  hipApexAt(0.42).z,
  hipApexAt(0.58).z
 );

 function idealLegSection(side, uLeg, t) {
  const a = tau * (uLeg - 0.5);
  const sa = sin(a), ca = cos(a);
  const y = yFork + (yHem - yFork) * t;
  const [, sx, sz, zOff] = skinDims(clamp(y, -L * 1.03, 0.08));

  // Baggy & flare leg fullness: wide-leg pants hang cleanly down from the widest hip/glute apex!
  const baggyExtra = baggy * (0.044 + 0.072 * (0.48 + 0.52 * t));
  const flareExtra = flare * smooth((t - 0.45) / 0.55);
  const customExtra = legEaseFn ? legEaseFn(1 - t) : 0;

  // Inner thigh stays cleanly on its side of X = 0; outer/front/back get full generous drape!
  const isInner = Math.max(0, -side * sa);
  const isOuter = Math.max(0, side * sa);
  const isBack = Math.max(0, -ca);

  const rxFull = sx + ease + baggyExtra + flareExtra + customExtra;
  const rzFull = sz + ease + baggyExtra * 1.04 + flareExtra + customExtra;

  // Keep inner edge cleanly separated from X=0 (tiny natural gap between wide legs)
  const maxInnerSpan = Math.max(sx + ease * 0.65, body.thighSocket - 0.014);
  const rxInner = Math.min(rxFull, maxInnerSpan);
  const rx = rxFull * (1 - isInner) + rxInner * isInner;

  // Wide legs center slightly outward on curvy bodies so outer seam drops straight down from hip!
  const cxBase = side * body.thighSocket;
  const desiredOuterX = Math.max(body.thighSocket + rxFull, hipOuterApexX * (0.90 + 0.12 * clamp(baggy, 0, 1)) + flareExtra * 0.6);
  const outerBoost = Math.max(0, desiredOuterX - (body.thighSocket + rxFull)) * isOuter * (0.65 + 0.35 * clamp(baggy, 0, 1));

  // Back of wide leg retains smooth glute drape (gradual taper on fitted pants, nearly vertical on wide/baggy!)
  const gluteRetention = (0.36 + 0.56 * clamp(baggy, 0, 1)) * (1 - 0.38 * smooth((t - 0.15) / 0.85));
  const curBackZ = zOff - rzFull;
  const backDrapeZ = Math.min(curBackZ, curBackZ + (hipBackApexZ - curBackZ) * gluteRetention);
  const backBoost = Math.max(0, curBackZ - backDrapeZ) * isBack;

  // Subtle natural vertical fabric drape ripples on wide legs (never bulbous!)
  const drapeWave = baggy > 0.35
   ? 0.006 * baggy * (0.6 * sin(a * 5 + side * 0.7) + 0.4 * cos(a * 3 - t * 2.0)) * smooth(t / 0.35) * (1 - 0.6 * isInner)
   : 0;

  let x = cxBase + sa * (rx + outerBoost + drapeWave);
  // Guarantee leg vertex never crosses midline X=0
  const minAbsX = 0.008 + 0.008 * smooth(t / 0.25);
  if (side > 0 && x < minAbsX) x = minAbsX;
  if (side < 0 && x > -minAbsX) x = -minAbsX;

  const z = zOff + ca * (rzFull + drapeWave) - backBoost;
  return { x, y, z };
 }

 // -------------------------------------------------------------------------
 // A. UPPER PELVIS / HIP RINGS (r = 0 at crotch fork .. R_hip at yWaistBot)
 //    Above yLowHip: follows real waist-to-hip anatomy cleanly.
 //    Between yLowHip and yFork: drapes smoothly DOWNWARD from hip/glute apex
 //    with ZERO inward pill-pinch under the buttocks — only curving gently at
 //    the center-front fly (CF) & center-back rise (CB) into the crotch fork!
 // -------------------------------------------------------------------------
 const hipRing = Array.from({ length: R_hip + 1 }, () => new Array(N_hip));

 // Compute the target fork-ring outer perimeter (`r = 0`) cleanly blended from hip apex & leg top!
 const forkOuterPos = new Array(N_hip);
 for (let m = 0; m < N_hip; m++) {
  const uHip = m / N_hip;
  const a = tau * (uHip - 0.5);
  const sa = sin(a), ca = cos(a);
  const side = (m === 0 || m === M) ? 0 : (m > M ? +1 : -1);
  const apex = hipApexAt(uHip);

  // Center-front (m=24) & Center-back (m=0) curve gently inward along the real trouser J-curve!
  const distToCenterX = Math.abs(sa); // 0 at CF/CB, 1 at outer hips!
  const centerMask = Math.exp(-((distToCenterX / 0.26) ** 2));

  // Target leg-top silhouette for this angle (so the hip ring flows C1 smoothly into both legs!)
  let legTopX = apex.x;
  let legTopZ = apex.z;
  if (side !== 0) {
   // Map hip index m -> exact leg uLeg at fork!
   const kLeg = side > 0 ? ((m - 12 + N_leg) % N_leg) : ((m - 4 + N_leg) % N_leg);
   const pLeg = idealLegSection(side, kLeg / N_leg, 0.0);
   legTopX = pLeg.x;
   legTopZ = pLeg.z;
  }

  // Outer hip X: maintain smooth full drape from hip apex down into leg (never pinch narrower than leg!)
  const rawX = side === 0 ? 0 : (side * Math.max(Math.abs(apex.x) * (0.93 + 0.07 * clamp(baggy, 0, 1)), Math.abs(legTopX)));
  // Keep x smoothly near 0 approaching CF/CB
  const x = rawX * (1 - centerMask) + apex.x * 0.22 * centerMask * (side === 0 ? 0 : 1);

  // Front & Back Z:
  //   - Over left/right thighs & glutes (away from X=0): hang smoothly straight down from hip/glute apex
  //     blended seamlessly with legTopZ!
  //   - Right at CF (m=24) & CB (m=0): pull gently inward along the tailored J-curve crotch rise
  //     so there is a realistic trouser crotch contour WITHOUT a tight diaper crease!
  const frontCrotchZ = Math.min(hipFrontApexZ * (0.80 + 0.08 * clamp(baggy, 0, 1)), Math.max(0.12, body.hipD * 0.62 + ease * 0.9));
  const backCrotchZ = Math.min(hipBackApexZ * (0.76 + 0.14 * clamp(baggy, 0, 1)), -Math.max(0.16, body.hipD * 0.74 + ease * 0.9));
  const centerZ = ca >= 0 ? frontCrotchZ : backCrotchZ;
  const centerSoft = Math.exp(-((distToCenterX / 0.34) ** 2));

  // Blend smoothly between full hanging glute/front drape and legTopZ
  const outerZ = ca < 0
   ? Math.min(legTopZ, apex.z * (0.88 + 0.09 * clamp(baggy, 0, 1)))
   : Math.max(legTopZ, apex.z * (0.89 + 0.08 * clamp(baggy, 0, 1)));
  const z = outerZ * (1 - centerSoft) + centerZ * centerSoft;

  // Subtle rise contour at the fork ring: slightly higher on outer hip than right at CF/CB saddle
  const y = yFork + 0.016 * (1 - centerSoft) + (ca >= 0 ? 0.014 : 0.008) * centerSoft;
  forkOuterPos[m] = [x, y, z];
 }

 // Gentle 2-pass circular Laplacian smoothing on forkOuterPos Z/Y to eliminate any local seat dimple!
 for (let pass = 0; pass < 2; pass++) {
  const prevF = forkOuterPos.map(p => [p[0], p[1], p[2]]);
  for (let m = 0; m < N_hip; m++) {
   const mp = (m - 1 + N_hip) % N_hip;
   const mn = (m + 1) % N_hip;
   forkOuterPos[m][1] = 0.50 * prevF[m][1] + 0.25 * (prevF[mp][1] + prevF[mn][1]);
   forkOuterPos[m][2] = 0.50 * prevF[m][2] + 0.25 * (prevF[mp][2] + prevF[mn][2]);
  }
 }

 for (let r = 0; r <= R_hip; r++) {
  const s = r / R_hip; // 0 = fork, 1 = waist seam (yWaistBot)
  for (let m = 0; m < N_hip; m++) {
   const uHip = m / N_hip;
   const a = tau * (uHip - 0.5);
   const [fx, fy, fz] = forkOuterPos[m];
   const y = fy + (yWaistBot - fy) * s;

   let x, z;
   if (y >= yLowHip) {
    // Upper hip to waist: follows real body waist -> highHip -> lowHip with tailored ease!
    const vB = body.vAtY(y);
    const waistFade = smooth((y - yLowHip) / Math.max(0.08, yWaistBot - yLowHip));
    const localEase = hipEase * (1.0 - 0.14 * waistFade);
    const pt = body.torsoPoint(uHip, vB, { ease: localEase, mode: 'cling', waistBridge: 0.05 });
    x = pt.x;
    z = pt.z;
   } else {
    // Lower hip apex (`yLowHip`) down to crotch fork (`fy`):
    // Smooth cubic Hermite interpolation from `hipApexAt(uHip)` (vertical tangent!) down to `forkOuterPos[m]`!
    // ZERO inward bulge/pinch — one silky unbroken curve from hip into leg!
    const uDown = clamp((yLowHip - y) / Math.max(0.06, yLowHip - fy));
    const h = smooth(uDown);
    const apex = hipApexAt(uHip);
    x = apex.x + (fx - apex.x) * h;
    z = apex.z + (fz - apex.z) * h;
   }

   // Subtle micro-puckering & vertical gather falloff right beneath ruched waistband
   if (ruchedWaist && s > 0.65) {
    const gFade = smooth((s - 0.65) / 0.35);
    const gatherRipple = rucheDepth * 0.42 * sin(uHip * tau * 28) * gFade;
    x += sin(a) * gatherRipple;
    z += cos(a) * gatherRipple;
   }

   // 2D flat-pattern coordinate `(px, py)`
   const px = (uHip - 0.5) * (pattern.panels.FL.hipWidth * 4);
   const py = y - yHem;
   const isSeam = (m === 0 || m === M || m === 12 || m === 36 || r === R_hip);
   hipRing[r][m] = addVert(x, y, z, px, py, {
    region: 'hip',
    yInit: y,
    side: m === 0 || m === M ? 0 : (m > M ? +1 : -1),
    uHip,
    isSeam,
    isBridge: false,
    isWaistband: false,
    r,
    k: m,
   });
  }
 }

 // -------------------------------------------------------------------------
 // B. INTEGRATED SEWN WAISTBAND (rw = 0 shares hipRing[R_hip] -> rw = R_wb at yWaistTop)
 // -------------------------------------------------------------------------
 const wbRing = [];
 if (R_wb > 0) {
  wbRing.push(hipRing[R_hip]);
  for (let rw = 1; rw <= R_wb; rw++) {
   const t = rw / R_wb; // 0 = waist seam, 1 = top waistband edge
   const ring = new Array(N_hip);
   for (let m = 0; m < N_hip; m++) {
    const uHip = m / N_hip;
    const a = tau * (uHip - 0.5);
    const y = yWaistBot + (yWaistTop - yWaistBot) * t;
    const vB = body.vAtY(y);
    const ruche = ruchedWaist ? rucheDepth * (0.52 + 0.48 * sin(uHip * tau * 28)) * sin(t * PI) : 0;
    const channelIndent = ruchedWaist ? -0.0018 * Math.pow(Math.abs(sin(t * PI * 3)), 6) : 0;
    const lip = 0.007 + 0.004 * sin(t * PI) + ruche + channelIndent;
    const pt = body.torsoPoint(uHip, vB, { ease: hipEase * 0.94 + lip, mode: 'cling', waistBridge: 0.04 });
    const px = (uHip - 0.5) * (pattern.panels.FL.waistWidth * 4);
    const py = y - yHem;
    ring[m] = addVert(pt.x, y, pt.z, px, py, {
     region: 'waistband',
     yInit: y,
     side: 0,
     uHip,
     isSeam: rw === R_wb,
     isBridge: false,
     isWaistband: true,
     r: rw,
     k: m,
    });
   }
   wbRing.push(ring);
  }
 }

 // -------------------------------------------------------------------------
 // C. CROTCH SADDLE BRIDGE (bridge[0] = CF .. bridge[8] = CB along x = 0)
 //    Smooth parabolic J-curve saddle underneath the perineum connecting front fly
 //    and back seat seam — bifurcates the single 48-edge hip ring cleanly into
 //    two 32-edge leg loops with 100% manifold shared vertices!
 // -------------------------------------------------------------------------
 const bridge = new Array(B + 1);
 bridge[0] = hipRing[0][M]; // CF (m = 24)
 bridge[B] = hipRing[0][0]; // CB (m = 0)
 const cfP = [positions[bridge[0] * 3], positions[bridge[0] * 3 + 1], positions[bridge[0] * 3 + 2]];
 const cbP = [positions[bridge[B] * 3], positions[bridge[B] * 3 + 1], positions[bridge[B] * 3 + 2]];

 for (let b = 1; b < B; b++) {
  const s = b / B; // 0 = CF -> 1 = CB
  const x = 0.0;
  const z = cfP[2] * (1 - s) + cbP[2] * s;
  // Smooth U-shaped crotch curve dipping slightly below body.yCrotch so skin never clips
  const dip = 0.022 * sin(s * PI);
  const y = Math.min(cfP[1] * (1 - s) + cbP[1] * s - dip, yFork - 0.008);
  bridge[b] = addVert(x, y, z, 0, y - yHem, {
   region: 'bridge',
   yInit: y,
   side: 0,
   uHip: s < 0.5 ? 0.5 : 0.0,
   isSeam: true,
   isBridge: true,
   isWaistband: false,
   r: 0,
   k: b,
  });
 }

 // -------------------------------------------------------------------------
 // D. LEFT & RIGHT SEWN LEG TUBES (rl = 0 shares exact fork ring + bridge -> rl = R_leg at yHem)
 // -------------------------------------------------------------------------
 const legRingL = Array.from({ length: R_leg + 1 }, () => new Array(N_leg));
 const legRingR = Array.from({ length: R_leg + 1 }, () => new Array(N_leg));

 // Exact fork-ring vertex bindings (verified 100% manifold opposite half-edges!)
 for (let k = 0; k < N_leg; k++) {
  // Left leg (s = +1):
  //   k=0..3 -> hipRing[0][44..47], k=4 -> CB (hipRing[0][0]), k=5..11 -> bridge[7..1],
  //   k=12 -> CF (hipRing[0][24]), k=13..31 -> hipRing[0][25..43]
  if (k <= 3) legRingL[0][k] = hipRing[0][44 + k];
  else if (k === 4) legRingL[0][k] = bridge[B];
  else if (k <= 11) legRingL[0][k] = bridge[B - (k - 4)];
  else if (k === 12) legRingL[0][k] = bridge[0];
  else legRingL[0][k] = hipRing[0][24 + (k - 12)];

  // Right leg (s = -1):
  //   k=0..19 -> hipRing[0][4..23], k=20 -> CF (hipRing[0][24]), k=21..27 -> bridge[1..7],
  //   k=28 -> CB (hipRing[0][0]), k=29..31 -> hipRing[0][1..3]
  if (k <= 19) legRingR[0][k] = hipRing[0][4 + k];
  else if (k === 20) legRingR[0][k] = bridge[0];
  else if (k <= 27) legRingR[0][k] = bridge[k - 20];
  else if (k === 28) legRingR[0][k] = bridge[B];
  else legRingR[0][k] = hipRing[0][k - 28];
 }

 function extrudeLegRings(side, legRings) {
  const forkPos = new Array(N_leg);
  const isBridgeK = new Array(N_leg);
  for (let k = 0; k < N_leg; k++) {
   const vi = legRings[0][k];
   forkPos[k] = [positions[vi * 3], positions[vi * 3 + 1], positions[vi * 3 + 2]];
   isBridgeK[k] = side > 0 ? (k >= 4 && k <= 12) : (k >= 20 && k <= 28);
  }

  for (let rl = 1; rl <= R_leg; rl++) {
   const t = rl / R_leg; // 0 = fork -> 1 = ankle hem
   for (let k = 0; k < N_leg; k++) {
    const uLeg = k / N_leg;
    const target = idealLegSection(side, uLeg, t);
    const [fx, fy, fz] = forkPos[k];

    // Bridge vertices separate smoothly off the midline over top 18% of leg;
    // outer/front/back vertices blend gently over top 46% so hip/glute drape flows straight down!
    const wXZ = isBridgeK[k] ? (1 - smooth(t / 0.18)) : (1 - smooth(t / 0.46));
    const wY = 1 - smooth(t / 0.22);

    const x = fx * wXZ + target.x * (1 - wXZ);
    const z = fz * wXZ + target.z * (1 - wXZ);
    const y = (fy + (yHem - fy) * t) * wY + target.y * (1 - wY);

    // 2D flat-pattern coordinate `(px, py)`
    const legCirc = pattern.panels.FL.hemWidth * 4;
    const px = (uLeg - 0.5) * legCirc;
    const py = y - yHem;
    const isOuterSeam = (side > 0 && k === 24) || (side < 0 && k === 8);
    const isInnerSeam = (side > 0 && k === 8) || (side < 0 && k === 24);

    legRings[rl][k] = addVert(x, y, z, px, py, {
     region: side > 0 ? 'legL' : 'legR',
     yInit: y,
     side,
     uLeg,
     isSeam: isOuterSeam || isInnerSeam || rl === R_leg,
     isBridge: false,
     isWaistband: false,
     r: rl,
     k,
    });
   }
  }
 }

 extrudeLegRings(+1, legRingL);
 extrudeLegRings(-1, legRingR);

 // -------------------------------------------------------------------------
 // E. ASSEMBLE PURE-QUAD MANIFOLD TRIANGLES & STITCHED SEAM EDGES
 // -------------------------------------------------------------------------
 const triangles = [];
 const seamEdges = new Set();
 const edgeKey = (a, b) => (a < b ? `${a}_${b}` : `${b}_${a}`);

 const pushQuad = (a, b, c, d) => {
  triangles.push(a, b, c, a, c, d);
 };

 // Pelvis/hip quads
 for (let r = 0; r < R_hip; r++) {
  for (let m = 0; m < N_hip; m++) {
   const mn = (m + 1) % N_hip;
   const a = hipRing[r][m], b = hipRing[r][mn], c = hipRing[r + 1][mn], d = hipRing[r + 1][m];
   pushQuad(a, b, c, d);
   if (m === 0 || m === M || m === 12 || m === 36) seamEdges.add(edgeKey(a, d));
   if (r === R_hip - 1) seamEdges.add(edgeKey(d, c)); // waist seam
  }
 }

 // Waistband quads
 for (let rw = 0; rw < R_wb; rw++) {
  for (let m = 0; m < N_hip; m++) {
   const mn = (m + 1) % N_hip;
   pushQuad(wbRing[rw][m], wbRing[rw][mn], wbRing[rw + 1][mn], wbRing[rw + 1][m]);
  }
 }

 // Crotch bridge seam edges
 for (let b = 0; b < B; b++) seamEdges.add(edgeKey(bridge[b], bridge[b + 1]));

 // Left & Right leg quads (rl+1 is below rl -> outward winding verified!)
 for (const [side, legRings] of [[+1, legRingL], [-1, legRingR]]) {
  const outerK = side > 0 ? 24 : 8;
  const innerK = side > 0 ? 8 : 24;
  for (let rl = 0; rl < R_leg; rl++) {
   for (let k = 0; k < N_leg; k++) {
    const kn = (k + 1) % N_leg;
    const a = legRings[rl + 1][k], b = legRings[rl + 1][kn], c = legRings[rl][kn], d = legRings[rl][k];
    pushQuad(a, b, c, d);
    if (k === outerK || k === innerK) seamEdges.add(edgeKey(a, d));
    if (rl === R_leg - 1) seamEdges.add(edgeKey(a, b)); // hem topstitch
   }
  }
 }

 // -------------------------------------------------------------------------
 // F. REAL XPBD CLOTH PHYSICS SIMULATION ON THE UNIFIED WELDED MANIFOLD!
 // -------------------------------------------------------------------------
 const cloth = createClothTopology({
  positions: new Float32Array(positions),
  patternXY: new Float32Array(patternXY),
  triangles,
  seamEdges,
 });

 // Pin waistband & waist seam firmly so trousers stay anchored at the exact rise
 for (let rw = 0; rw <= R_wb; rw++) {
  const ring = wbRing[rw] || hipRing[R_hip];
  for (let m = 0; m < N_hip; m++) pinClothVertex(cloth, ring[m], 1.0);
 }
 // Softly anchor upper pelvis & crotch saddle so fabric settles with organic folds
 // without sagging off the waist or stretching the crotch!
 for (let r = 0; r < R_hip; r++) {
  const s = r / R_hip; // 0 = fork, 1 = waist
  const str = 0.24 + 0.60 * smooth(s);
  for (let m = 0; m < N_hip; m++) pinClothVertex(cloth, hipRing[r][m], str);
 }
 for (let b = 1; b < B; b++) {
  pinClothVertex(cloth, bridge[b], 0.62);
 }
 // Light upper-thigh settling anchor fading to 0 below upper thigh so wide legs drape freely!
 for (const legRings of [legRingL, legRingR]) {
  const anchorRows = Math.round(R_leg * 0.28);
  for (let rl = 1; rl <= anchorRows; rl++) {
   const str = 0.22 * (1 - smooth(rl / anchorRows));
   for (let k = 0; k < N_leg; k++) pinClothVertex(cloth, legRings[rl][k], str);
  }
 }

 let simStats = null;
 if (simulate) {
  simStats = simulateClothMesh(cloth, body, {
   fabric,
   steps: simSteps,
   gravity: 1.9,
   iterations: 5,
   patternBlend: 0.20,
   collisionMargin: Math.max(0.026, ease * 0.96),
   maxDropY: -L * 1.02,
   collisionMask: idx => {
    const md = vertMeta[idx];
    if (md.region === 'legL' || md.region === 'legR') {
     return { torso: false, legs: true, marginScale: 1.0 };
    }
    if (md.region === 'bridge') {
     return { torso: false, legs: false, marginScale: 1.0 };
    }
    // Upper pelvis/hip collides with torso only (above crotch) so it never gets pushed by thigh sockets!
    return { torso: md.yInit >= yLowHip - 0.04, legs: false, marginScale: 0.96 };
   },
   customCollision: (v, idx) => {
    const md = vertMeta[idx];
    // Prevent inner trouser legs from ever crossing the midline X=0 during simulation!
    if (md.region === 'legL' && v.x < 0.007) {
     v.x = 0.007;
     return true;
    }
    if (md.region === 'legR' && v.x > -0.007) {
     v.x = -0.007;
     return true;
    }
    return false;
   },
  });
 }

 // Compute exact C1 smooth welded vertex normals across the ENTIRE unified manifold!
 const weldedNormals = computeWeldedNormals(cloth.pos, cloth.triangles);

 // Subtle cloth fold-valley & seam AO computed on the welded manifold
 const vertAO = new Float32Array(cloth.count);
 for (let i = 0; i < cloth.count; i++) {
  const md = vertMeta[i];
  const ny = weldedNormals[i * 3 + 1];
  const foldShade = 0.04 * Math.max(0, -ny);
  let ao = 1.0 - foldShade;
  if (md.region === 'waistband') {
   const t = md.r / Math.max(1, R_wb);
   ao *= 0.93 + 0.07 * sin(t * PI);
  } else if (md.region === 'bridge') {
   ao *= 0.90;
  } else if (md.region === 'legL' || md.region === 'legR') {
   const t = md.r / R_leg;
   ao *= 1.0 - 0.09 * smooth((t - 0.90) / 0.10);
  }
  vertAO[i] = clamp(ao, 0.78, 1.0);
 }

 return {
  pattern,
  cloth,
  weldedNormals,
  vertAO,
  vertMeta,
  hipRing,
  wbRing,
  bridge,
  legRingL,
  legRingR,
  M,
  N_hip,
  B,
  N_leg,
  R_hip,
  R_wb,
  R_leg,
  simStats,
 };
}

// ---------------------------------------------------------------------------
// 4. Sample the LIVE Simulated Unified Trouser Surface (`sampleTrouserSurface`)
//    Used for flush mounting of 3D cargo pockets, patches, and hardware on ANY body!
// ---------------------------------------------------------------------------
export function sampleTrouserSurface(trouserData, side, uLeg, vLeg) {
 const { cloth, weldedNormals, legRingL, legRingR, hipRing, M, N_hip, N_leg, R_hip, R_leg, pattern } = trouserData;
 const { yHem, yWaistBot, yFork } = pattern;
 const yTarget = yHem + clamp(vLeg) * (yWaistBot - yHem);

 // Determine whether yTarget lies on the leg rings or upper hip rings
 const legRings = side > 0 ? legRingL : legRingR;
 const uWrap = ((uLeg % 1) + 1) % 1;

 function readV(vi) {
  return [
   cloth.pos[vi * 3], cloth.pos[vi * 3 + 1], cloth.pos[vi * 3 + 2],
   weldedNormals[vi * 3], weldedNormals[vi * 3 + 1], weldedNormals[vi * 3 + 2],
  ];
 }

 function bilerp6(v00, v10, v01, v11, tu, tv) {
  const out = new Array(6);
  for (let c = 0; c < 6; c++) {
   const a = v00[c] * (1 - tu) + v10[c] * tu;
   const b = v01[c] * (1 - tu) + v11[c] * tu;
   out[c] = a * (1 - tv) + b * tv;
  }
  const nLen = Math.hypot(out[3], out[4], out[5]) || 1;
  return {
   x: out[0], y: out[1], z: out[2],
   nx: out[3] / nLen, ny: out[4] / nLen, nz: out[5] / nLen,
  };
 }

 if (yTarget <= yFork) {
  const tDown = clamp((yFork - yTarget) / Math.max(0.05, yFork - yHem));
  const fr = tDown * R_leg;
  const r0 = Math.min(R_leg - 1, Math.floor(fr));
  const tr = fr - r0;
  const fk = uWrap * N_leg;
  const k0 = Math.floor(fk) % N_leg;
  const k1 = (k0 + 1) % N_leg;
  const tk = fk - Math.floor(fk);
  return bilerp6(
   readV(legRings[r0][k0]), readV(legRings[r0][k1]),
   readV(legRings[r0 + 1][k0]), readV(legRings[r0 + 1][k1]),
   tk, tr
  );
 }

 // Above fork: map leg uWrap -> hip m index smoothly
 const tUp = clamp((yTarget - yFork) / Math.max(0.05, yWaistBot - yFork));
 const fr = tUp * R_hip;
 const r0 = Math.min(R_hip - 1, Math.floor(fr));
 const tr = fr - r0;
 // Left outer seam uLeg=0.75 -> uHip=0.75; Right outer seam uLeg=0.25 -> uHip=0.25
 const fm = uWrap * N_hip;
 const m0 = Math.floor(fm) % N_hip;
 const m1 = (m0 + 1) % N_hip;
 const tm = fm - Math.floor(fm);
 return bilerp6(
  readV(hipRing[r0][m0]), readV(hipRing[r0][m1]),
  readV(hipRing[r0 + 1][m0]), readV(hipRing[r0 + 1][m1]),
  tm, tr
 );
}

// ---------------------------------------------------------------------------
// 5. Build Multi-Bone Skinned Unified Trouser Geometry with Seamless UV Atlas
//    Every UV seam split copies IDENTICAL position, welded smooth normal, AO color,
//    and 5-bone skinning weights from `simIdx` -> ZERO geometric cracks, ZERO shading seams!
// ---------------------------------------------------------------------------
export const TROUSER_ATLAS_LAYOUT = {
 left:      { u0: 0.004, u1: 0.494, v0: 0.004, v1: 0.816 },
 right:     { u0: 0.506, u1: 0.996, v0: 0.004, v1: 0.816 },
 waistband: { u0: 0.004, u1: 0.996, v0: 0.834, v1: 0.996 },
};

function buildUnifiedTrouserGeometry(trouserData, body, rig, useAtlas = true) {
 const {
  pattern, cloth, weldedNormals, vertAO,
  hipRing, wbRing, legRingL, legRingR,
  M, N_hip, N_leg, R_hip, R_wb, R_leg,
 } = trouserData;
 const { yHem, yWaistBot, yFork } = pattern;
 const ySpan = Math.max(0.10, yWaistBot - yHem);
 const L = body.leg;
 const yHighHip = body.yHighHip;
 const legR = rig.legs.find(l => l.s === -1);
 const legL = rig.legs.find(l => l.s === +1);
 const kneeY = legL ? legL.knee.position.y : -L * 0.5;
 const kneeBlend = L * 0.19;

 // Precompute exact 5-bone skinning weights per welded simulation vertex:
 //   0: rig.hips, 1: legR.thigh, 2: legR.knee, 3: legL.thigh, 4: legL.knee
 const simBoneIdx = new Uint16Array(cloth.count * 4);
 const simBoneWgt = new Float32Array(cloth.count * 4);

 for (let i = 0; i < cloth.count; i++) {
  const x = cloth.pos[i * 3];
  const y = cloth.pos[i * 3 + 1];
  const md = trouserData.vertMeta[i];

  let w0 = 1, w1 = 0, w2 = 0, w3 = 0, w4 = 0;

  if (md.region === 'waistband' || (md.region === 'hip' && y >= yHighHip)) {
   w0 = 1.0;
  } else if (md.region === 'hip') {
   const sideF = smooth(Math.abs(x) / Math.max(0.08, body.thighSocket * 0.78));
   const downF = smooth((yHighHip - y) / Math.max(0.08, yHighHip - yFork));
   const wThigh = 0.56 * downF * sideF;
   w0 = 1.0 - wThigh;
   if (x >= 0) w3 = wThigh;
   else w1 = wThigh;
  } else if (md.region === 'bridge') {
   w0 = 0.72;
   w1 = 0.14;
   w3 = 0.14;
  } else {
   // Left or right leg: match UnifiedBody's rapid upper-thigh hip decay so mid-thigh & knee
   // move 100% in lockstep with [thigh, knee] during Walk/Run (ZERO front-thigh poke-through!)
   const isLeft = md.region === 'legL';
   const distBelowFork = Math.max(0, yFork - y);
   const sideF = smooth(Math.abs(x) / Math.max(0.08, body.thighSocket * 0.78));
   const forkHipW = 1.0 - 0.56 * sideF; // matches hip/bridge boundary continuously!
   // Rapid decay over top 11% of leg length so by upper-mid thigh w0 === 0!
   w0 = forkHipW * (1.0 - smooth(distBelowFork / Math.max(0.07, L * 0.11)));
   const legRem = 1.0 - w0;
   const kneeT = smooth(0.5 + (kneeY - y) / (2 * kneeBlend));
   if (isLeft) {
    w3 = legRem * (1 - kneeT);
    w4 = legRem * kneeT;
   } else {
    w1 = legRem * (1 - kneeT);
    w2 = legRem * kneeT;
   }
  }

  // Pack top-4 weights cleanly
  const pairs = [[0, w0], [1, w1], [2, w2], [3, w3], [4, w4]].filter(p => p[1] > 1e-5);
  pairs.sort((a, b) => b[1] - a[1]);
  const top = pairs.slice(0, 4);
  let sum = 0;
  for (const p of top) sum += p[1];
  for (let k = 0; k < 4; k++) {
   simBoneIdx[i * 4 + k] = k < top.length ? top[k][0] : 0;
   simBoneWgt[i * 4 + k] = k < top.length && sum > 1e-6 ? top[k][1] / sum : (k === 0 ? 1 : 0);
  }
 }

 // Render vertex emission (copies position, welded normal, AO, and skinning from `simIdx`,
 // differing ONLY in atlas UV `(u, v)` along seam cuts!)
 const rPos = [];
 const rNorm = [];
 const rUV = [];
 const rCol = [];
 const rSkinIdx = [];
 const rSkinWgt = [];
 const rTris = [];
 const vertMap = new Map();

 const mapAtlas = (rect, u, v) => {
  if (!useAtlas) return [u, v];
  return [
   rect.u0 + clamp(u) * (rect.u1 - rect.u0),
   rect.v0 + clamp(v) * (rect.v1 - rect.v0),
  ];
 };

 function emitVert(simIdx, rectKey, u, v) {
  const [au, av] = mapAtlas(TROUSER_ATLAS_LAYOUT[rectKey], u, v);
  const key = `${simIdx}|${rectKey}|${Math.round(au * 10000)}|${Math.round(av * 10000)}`;
  const existing = vertMap.get(key);
  if (existing !== undefined) return existing;

  const outIdx = rPos.length / 3;
  // Convert hips-local Y -> character-root Y (`+ body.hipY`) for 5-bone SkinnedMesh in `rig.root`!
  rPos.push(cloth.pos[simIdx * 3], cloth.pos[simIdx * 3 + 1] + body.hipY, cloth.pos[simIdx * 3 + 2]);
  rNorm.push(weldedNormals[simIdx * 3], weldedNormals[simIdx * 3 + 1], weldedNormals[simIdx * 3 + 2]);
  rUV.push(au, av);
  const ao = vertAO[simIdx];
  rCol.push(ao, ao, ao);
  for (let k = 0; k < 4; k++) {
   rSkinIdx.push(simBoneIdx[simIdx * 4 + k]);
   rSkinWgt.push(simBoneWgt[simIdx * 4 + k]);
  }
  vertMap.set(key, outIdx);
  return outIdx;
 }

 const emitQuad = (va, vb, vc, vd) => {
  rTris.push(va, vb, vc, va, vc, vd);
 };

 const vLegOf = simIdx => clamp((trouserData.vertMeta[simIdx].yInit - yHem) / ySpan);

 // 1) Upper Hip / Pelvis Quads -> mapped seamlessly into Left Half (m = 24..47) and Right Half (m = 0..23)!
 for (let r = 0; r < R_hip; r++) {
  for (let m = 0; m < N_hip; m++) {
   const mn = (m + 1) % N_hip;
   const a = hipRing[r][m], b = hipRing[r][mn], c = hipRing[r + 1][mn], d = hipRing[r + 1][m];
   const isLeft = m >= M;
   const rectKey = isLeft ? 'left' : 'right';

   let u0, u1;
   if (isLeft) {
    // m=24 (CF) -> u=12/32, m=36 (Left Outer) -> u=24/32=0.75, m=44 -> seam 1.0/0.0, m=47->0 (CB) -> u=4/32
    if (m < 44) {
     u0 = (m - 12) / N_leg;
     u1 = (m + 1 - 12) / N_leg;
    } else {
     u0 = (m - 44) / N_leg;
     u1 = (m + 1 - 44) / N_leg;
    }
   } else {
    // m=0 (CB) -> u=28/32, m=4 -> seam 1.0/0.0, m=12 (Right Outer) -> u=8/32=0.25, m=24 (CF) -> u=20/32
    if (m < 4) {
     u0 = (28 + m) / N_leg;
     u1 = (28 + m + 1) / N_leg;
    } else {
     u0 = (m - 4) / N_leg;
     u1 = (m + 1 - 4) / N_leg;
    }
   }

   emitQuad(
    emitVert(a, rectKey, u0, vLegOf(a)),
    emitVert(b, rectKey, u1, vLegOf(b)),
    emitVert(c, rectKey, u1, vLegOf(c)),
    emitVert(d, rectKey, u0, vLegOf(d))
   );
  }
 }

 // 2) Left & Right Leg Quads -> continuous UV right from the fork down to ankle hem!
 for (const [rectKey, legRings] of [['left', legRingL], ['right', legRingR]]) {
  for (let rl = 0; rl < R_leg; rl++) {
   for (let k = 0; k < N_leg; k++) {
    const kn = (k + 1) % N_leg;
    const a = legRings[rl + 1][k], b = legRings[rl + 1][kn], c = legRings[rl][kn], d = legRings[rl][k];
    const u0 = k / N_leg;
    const u1 = (k + 1) / N_leg;
    emitQuad(
     emitVert(a, rectKey, u0, vLegOf(a)),
     emitVert(b, rectKey, u1, vLegOf(b)),
     emitVert(c, rectKey, u1, vLegOf(c)),
     emitVert(d, rectKey, u0, vLegOf(d))
    );
   }
  }
 }

 // 3) Integrated Waistband Quads -> top waistband strip of atlas!
 for (let rw = 0; rw < R_wb; rw++) {
  const v0 = rw / R_wb;
  const v1 = (rw + 1) / R_wb;
  for (let m = 0; m < N_hip; m++) {
   const mn = (m + 1) % N_hip;
   const u0 = m / N_hip;
   const u1 = (m + 1) / N_hip;
   emitQuad(
    emitVert(wbRing[rw][m], 'waistband', u0, v0),
    emitVert(wbRing[rw][mn], 'waistband', u1, v0),
    emitVert(wbRing[rw + 1][mn], 'waistband', u1, v1),
    emitVert(wbRing[rw + 1][m], 'waistband', u0, v1)
   );
  }
 }

 const geo = new T.BufferGeometry();
 geo.setAttribute('position', new T.Float32BufferAttribute(rPos, 3));
 geo.setAttribute('normal', new T.Float32BufferAttribute(rNorm, 3));
 geo.setAttribute('uv', new T.Float32BufferAttribute(rUV, 2));
 geo.setAttribute('color', new T.Float32BufferAttribute(rCol, 3));
 geo.setAttribute('skinIndex', new T.Uint16BufferAttribute(rSkinIdx, 4));
 geo.setAttribute('skinWeight', new T.Float32BufferAttribute(rSkinWgt, 4));
 geo.setIndex(rTris);
 return geo;
}

// ---------------------------------------------------------------------------
// 6. Compose Unified Single-Material Trouser Atlas Texture (`composeTrouserAtlasTexture`)
//    Blits Left Half, Right Half, and Waistband canvases into ONE crisp 2048x2048
//    texture with 6px gutter bleed + optional subtle tailor's seam topstitching!
// ---------------------------------------------------------------------------
function blitWithBleed(ctx, src, dx, dy, dw, dh, pad = 6) {
 ctx.drawImage(src, dx, dy, dw, dh);
 // 4-edge pixel bleed prevents mipmap bleeding across atlas boundaries
 ctx.drawImage(src, 0, 0, 2, src.height, dx - pad, dy, pad, dh);
 ctx.drawImage(src, src.width - 2, 0, 2, src.height, dx + dw, dy, pad, dh);
 ctx.drawImage(src, 0, 0, src.width, 2, dx, dy - pad, dw, pad);
 ctx.drawImage(src, 0, src.height - 2, src.width, 2, dx, dy + dh, dw, pad);
}

// Draw subtle, realistic sewn construction seams (center-front fly J-stitch, center-back rise,
// outseams, inseams) onto a trouser half canvas!
export function drawTrouserTailorSeams(ctx, w, h, side, opts = {}) {
 const {
  isBlueprint = false,
  seamColor = isBlueprint ? 'rgba(84, 102, 134, 0.42)' : 'rgba(22, 26, 17, 0.24)',
  stitchColor = isBlueprint ? 'rgba(110, 96, 86, 0.42)' : 'rgba(38, 44, 30, 0.42)',
  vFork = 0.72,
 } = opts;

 const outerU = side > 0 ? 0.75 : 0.25;
 const innerU = side > 0 ? 0.25 : 0.75;
 const cfU = side > 0 ? 0.375 : 0.625;
 const cbU = side > 0 ? 0.125 : 0.875;
 const yForkPx = (1 - vFork) * h;

 ctx.save();
 // Inseam (below crotch fork down to ankle hem)
 ctx.strokeStyle = seamColor;
 ctx.lineWidth = Math.max(1.6, w * 0.0020);
 ctx.beginPath();
 ctx.moveTo(innerU * w, yForkPx);
 ctx.lineTo(innerU * w, h);
 ctx.stroke();

 ctx.strokeStyle = stitchColor;
 ctx.lineWidth = Math.max(1.1, w * 0.0014);
 ctx.setLineDash([6, 5]);
 ctx.beginPath();
 ctx.moveTo((innerU + (side > 0 ? 0.005 : -0.005)) * w, yForkPx + 4);
 ctx.lineTo((innerU + (side > 0 ? 0.005 : -0.005)) * w, h - 4);
 ctx.stroke();

 // Outseam subtle stitch above pocket / along full side seam
 ctx.setLineDash([]);
 ctx.strokeStyle = seamColor;
 ctx.lineWidth = Math.max(1.4, w * 0.0018);
 ctx.beginPath();
 ctx.moveTo(outerU * w, 0);
 ctx.lineTo(outerU * w, yForkPx * 1.12);
 ctx.stroke();

 // Center-Front fly seam & subtle faux-fly J-stitch (above fork up to waistband!)
 ctx.strokeStyle = seamColor;
 ctx.lineWidth = Math.max(1.6, w * 0.0020);
 ctx.beginPath();
 ctx.moveTo(cfU * w, 0);
 ctx.lineTo(cfU * w, yForkPx);
 ctx.stroke();
 if (side > 0) {
  // Subtle J-stitch on Left Front fly panel
  ctx.strokeStyle = stitchColor;
  ctx.lineWidth = Math.max(1.3, w * 0.0016);
  ctx.setLineDash([6, 4]);
  ctx.beginPath();
  ctx.moveTo((cfU + 0.022) * w, h * 0.015);
  ctx.lineTo((cfU + 0.022) * w, yForkPx * 0.72);
  ctx.quadraticCurveTo((cfU + 0.022) * w, yForkPx * 0.88, cfU * w, yForkPx * 0.90);
  ctx.stroke();
 }

 // Center-Back rise seam (above fork up to waistband!)
 ctx.setLineDash([]);
 ctx.strokeStyle = seamColor;
 ctx.lineWidth = Math.max(1.6, w * 0.0020);
 ctx.beginPath();
 ctx.moveTo(cbU * w, 0);
 ctx.lineTo(cbU * w, yForkPx);
 ctx.stroke();
 ctx.strokeStyle = stitchColor;
 ctx.lineWidth = Math.max(1.2, w * 0.0014);
 ctx.setLineDash([6, 5]);
 ctx.beginPath();
 ctx.moveTo((cbU + (side > 0 ? -0.006 : 0.006)) * w, 4);
 ctx.lineTo((cbU + (side > 0 ? -0.006 : 0.006)) * w, yForkPx - 4);
 ctx.stroke();

 ctx.restore();
}

export function composeTrouserAtlasTexture(leftCanvas, rightCanvas, waistbandCanvas, size = 2048) {
 if (typeof document === 'undefined') return null;
 const atlas = document.createElement('canvas');
 atlas.width = atlas.height = size;
 const ctx = atlas.getContext('2d');
 ctx.fillStyle = '#5e6544';
 ctx.fillRect(0, 0, size, size);

 const blitRect = (src, rect) => {
  if (!src) return;
  const dx = Math.round(rect.u0 * size);
  const dy = Math.round((1 - rect.v1) * size);
  const dw = Math.round((rect.u1 - rect.u0) * size);
  const dh = Math.round((rect.v1 - rect.v0) * size);
  blitWithBleed(ctx, src, dx, dy, dw, dh, 6);
 };

 blitRect(leftCanvas, TROUSER_ATLAS_LAYOUT.left);
 blitRect(rightCanvas, TROUSER_ATLAS_LAYOUT.right);
 blitRect(waistbandCanvas || leftCanvas, TROUSER_ATLAS_LAYOUT.waistband);

 const tex = new T.CanvasTexture(atlas);
 tex.colorSpace = T.SRGBColorSpace;
 tex.wrapS = T.ClampToEdgeWrapping;
 tex.wrapT = T.ClampToEdgeWrapping;
 tex.anisotropy = 4;
 return tex;
}

// ---------------------------------------------------------------------------
// 7. High-Level Unified Sewn Trouser Builder (`buildSewnTrousers`)
//    Drop-in replacement for the old 3-piece pelvis+legs approach!
//    Produces ONE SINGLE welded 5-bone SkinnedMesh with ONE Material.
// ---------------------------------------------------------------------------
export function buildSewnTrousers(ctx, opts = {}) {
 const { body, kit, rig } = ctx;
 const {
  name = 'Trousers',
  material = null,
  fabric = 'cargo_nylon',
  leftCanvas = null,
  rightCanvas = null,
  waistbandCanvas = null,
  rise = 'high',
  lengthFrac = 0.96,
  ease = 0.026,
  baggy = 0.65,
  flare = 0.04,
  waistbandHeight = 0.08,
  ruchedWaist = false,
  rucheDepth = 0.011,
  simulate = true,
  simSteps = 32,
  legEaseFn = null,
  addTailorSeams = true,
  isBlueprint = false,
 } = opts;

 const trouserData = createSewnTrouserCloth(body, {
  rise,
  lengthFrac,
  ease,
  baggy,
  flare,
  waistbandHeight,
  ruchedWaist,
  rucheDepth,
  fabric,
  simulate,
  simSteps,
  legEaseFn,
 });

 const hasAtlas = Boolean(typeof document !== 'undefined' && (leftCanvas || rightCanvas || waistbandCanvas));
 const geo = buildUnifiedTrouserGeometry(trouserData, body, rig, hasAtlas);

 let finalMat = material;
 if (hasAtlas) {
  const vFork = clamp(
   (trouserData.pattern.yFork - trouserData.pattern.yHem) /
   Math.max(0.10, trouserData.pattern.yWaistBot - trouserData.pattern.yHem)
  );
  if (addTailorSeams) {
   if (leftCanvas) drawTrouserTailorSeams(leftCanvas.getContext('2d'), leftCanvas.width, leftCanvas.height, +1, { isBlueprint, vFork });
   if (rightCanvas) drawTrouserTailorSeams(rightCanvas.getContext('2d'), rightCanvas.width, rightCanvas.height, -1, { isBlueprint, vFork });
  }
  const atlasTex = composeTrouserAtlasTexture(leftCanvas, rightCanvas || leftCanvas, waistbandCanvas, 2048);
  const fabObj = getFabric(fabric);
  finalMat = createFabricMaterial(fabric, {
   map: atlasTex,
   vertexColors: true,
   repeat: Math.round((fabObj.repeat ?? 7) * 1.8),
   side: T.DoubleSide,
  });
 } else if (!finalMat) {
  finalMat = createFabricMaterial(fabric, { vertexColors: true, side: T.DoubleSide });
 }

 const legR = rig.legs.find(l => l.s === -1);
 const legL = rig.legs.find(l => l.s === +1);
 const skeletonBones = [rig.hips, legR.thigh, legR.knee, legL.thigh, legL.knee];
 rig.root.updateMatrixWorld(true);

 const mesh = new T.SkinnedMesh(geo, kit.material(finalMat));
 mesh.name = name;
 mesh.frustumCulled = false;
 mesh.castShadow = mesh.receiveShadow = true;
 rig.root.add(mesh);
 mesh.bind(new T.Skeleton(skeletonBones));

 // Build backward-compatible leg records for pocket/attachment mounting!
 const legMeshes = rig.legs.map(({ s, thigh, knee }) => ({
  s,
  mesh,
  thigh,
  knee,
  legEnd: trouserData.pattern.yHem,
  legTop: trouserData.pattern.yWaistBot,
  baggy,
  flare,
  ease,
  skinDims: body.legDimsFn,
  trouserData,
 }));

 return {
  mesh,
  trouserData,
  pattern: trouserData.pattern,
  simStats: trouserData.simStats,
  legMeshes,
  yWaistTop: trouserData.pattern.yWaistTop,
  riseV: trouserData.pattern.riseV,
  sampleSurface: (side, uLeg, vLeg) => sampleTrouserSurface(trouserData, side, uLeg, vLeg),
 };
}
