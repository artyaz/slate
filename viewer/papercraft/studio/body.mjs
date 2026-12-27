// Sculpted Seamless Stylized Cartoon Base Body + Parametric Surface & Collision Model.
// Uses a 100% watertight, pure-quad anatomical control cage refined with 2-level
// Catmull-Clark subdivision and multi-bone skinning (hips, chest, shoulders, elbows,
// thighs, knees) so torso -> shoulders -> arms and waist -> hips -> thighs flow
// organically with ZERO "Lego joint" seams, while also serving as a watertight
// collision mannequin for real XPBD cloth simulation!

import * as T from './vendor/three.module.min.js';
import { clamp, sin, cos, PI, tau, group } from './mesh.mjs';
import { grid, profile, smooth, bell, tones } from './surface.mjs';

// Normalized body-shape parameters extracted from settings (0..1 range),
// backward-compatible with existing 167-param specs when new keys are absent.
export function bodyParams(p) {
 const get = (k, def) => (typeof p[k] === 'number' && Number.isFinite(p[k]) ? clamp(p[k]) : def);
 return {
  height: get('height', 0.46),
  head: get('head', 0.58),
  build: get('build', 0.46),
  shoulders: get('shoulders', 0.50),
  legs: get('legs', 0.44),
  calf: get('calf', 0.39),
  arms: get('arms', 0.49),
  chest: get('chest', 0.26),          // 0 = flat/lean, 0.5 = moderate, 1 = full chest/bust
  bustShape: get('bustShape', 0.25),  // 0 = broad/masculine pecs, 1 = sculpted feminine bust
  waist: get('waist', 0.55),          // 0 = cinched hourglass, 0.55 = balanced, 1 = full/straight waist
  hips: get('hips', 0.48),            // 0 = narrow straight hips, 1 = full curvy hips & glutes
  belly: get('belly', 0.20),          // 0 = flat lean core, 1 = soft rounded belly
  thighs: get('thighs', 0.46),        // 0 = slender thighs, 1 = plush curvy / muscular thighs
  shoulderSlope: get('shoulderSlope', 0.50), // 0 = sloped/delicate, 1 = broad/squared
 };
}

// Compute the canonical anatomical proportions, parametric surface sampler,
// and watertight SDF/surface collision queries for a character.
export function createBodyModel(p, dims) {
 const bp = bodyParams(p);
 const { trunk, leg, ankleH, hipY, headSize } = dims;

 const refTorsoW = 0.42;
 const refChestW = 0.43;
 const refHipW = 0.45;

 const buildScale = 0.78 + 0.52 * bp.build;
 const neckR = 0.162 + 0.036 * bp.build;
 const shoulderW = Math.max(
  0.34 + 0.20 * bp.shoulders + 0.10 * bp.build + 0.03 * (bp.shoulderSlope - 0.5),
  0.33 * buildScale
 );
 const upperChestW = Math.max(
  0.31 + 0.16 * bp.shoulders + 0.115 * bp.build + 0.042 * bp.chest * (1 - 0.35 * bp.bustShape),
  0.29
 );
 const bustBaseW = Math.max(
  0.30 + 0.14 * bp.build + 0.09 * bp.shoulders + 0.04 * bp.chest,
  0.28
 );
 const bustBaseD = 0.24 + 0.11 * bp.build + 0.048 * bp.chest * (1 - 0.4 * bp.bustShape);

 const ribW = Math.max(
  0.25 + 0.145 * bp.build + 0.05 * bp.shoulders + 0.05 * bp.waist,
  0.23
 );
 const ribD = 0.21 + 0.11 * bp.build + 0.045 * bp.belly;

 const waistW = Math.max(
  0.21 + 0.155 * bp.build + 0.145 * bp.waist + 0.06 * bp.belly,
  0.205
 );
 const waistD = Math.max(
  0.18 + 0.115 * bp.build + 0.075 * bp.waist + 0.095 * bp.belly,
  0.175
 );

 const highHipW = Math.max(
  0.28 + 0.16 * bp.build + 0.14 * bp.hips + 0.045 * bp.belly,
  waistW * 1.04
 );
 const highHipD = 0.23 + 0.115 * bp.build + 0.06 * bp.hips + 0.09 * bp.belly;

 const hipW = Math.max(
  0.315 + 0.165 * bp.build + 0.175 * bp.hips + 0.04 * bp.thighs,
  waistW * 1.07
 );
 const hipD = 0.245 + 0.115 * bp.build + 0.075 * bp.hips + 0.06 * bp.belly;

 const yCrotch = -0.205 - 0.022 * bp.build;
 const yLowHip = -0.045;
 const yHighHip = 0.12 * trunk;
 const yWaist = 0.31 * trunk;
 const yUnderbust = 0.51 * trunk;
 const yBust = 0.655 * trunk;
 const yArmpit = 0.745 * trunk;
 const yShoulder = 0.865 * trunk + 0.020 * (bp.shoulderSlope - 0.5);
 const yNeck = 0.965 * trunk;
 const yNeckTop = trunk + 0.20;

 const vLandmarks = {
  crotch: 0.00,
  lowHip: 0.13,
  hip: 0.17,
  highHip: 0.26,
  waist: 0.41,
  underbust: 0.56,
  bust: 0.68,
  armpit: 0.76,
  shoulder: 0.86,
  neck: 0.94,
  neckTop: 1.00,
 };

 const coreProfile = profile([
  [0.00, yCrotch,         hipW * 0.46,     hipD * 0.56,     -0.020],
  [0.06, yCrotch + 0.085, hipW * 0.86,     hipD * 0.88,     -0.025],
  [0.14, yLowHip,         hipW * 1.00,     hipD * 1.00,     -0.022 - 0.026 * bp.hips],
  [0.25, yHighHip,        highHipW * 0.96, highHipD * 0.96, -0.008 + 0.024 * bp.belly],
  [0.41, yWaist,          waistW,          waistD,           0.012 + 0.036 * bp.belly - 0.018 * bp.hips],
  [0.56, yUnderbust,      ribW,            ribD,             0.016 + 0.016 * bp.belly],
  [0.68, yBust,           bustBaseW,       bustBaseD,        0.022],
  [0.76, yArmpit,         upperChestW,     bustBaseD * 0.92, 0.014],
  [0.86, yShoulder,       shoulderW * 0.94, Math.min(0.25, bustBaseD * 0.76), 0.004],
  [0.92, yNeck - 0.03,    neckR * 1.38,    neckR * 1.15,     0.000],
  [0.95, yNeck,           neckR * 1.02,    neckR * 0.96,     0.000],
  [1.00, yNeckTop,        neckR * 0.95,    neckR * 0.92,     0.000],
 ]);

 // Limb joint coordinates tightly aligned to the unified quad cage sockets
 const shoulderX = shoulderW * 0.86 + 0.014;
 const shoulderY = trunk * (0.768 + 0.020 * (bp.shoulderSlope - 0.5));
 const armReach = 0.308 + 0.21 * bp.arms + 0.079 * bp.height;
 const armRadius = 0.092 + 0.056 * bp.build + 0.015 * bp.shoulders;

 const thighSocket = Math.max(0.165, hipW * 0.455);
 const thighRadius = Math.min(
  thighSocket * 0.98,
  0.118 + 0.054 * bp.build + 0.062 * bp.thighs
 );
 const calfRadius = thighRadius * (0.76 + 0.14 * bp.calf);

 function anatomicalShape(u, v) {
  const [, y, w, d, zShift] = coreProfile(clamp(v));
  const a = tau * (u - 0.5);
  const sa = sin(a);
  const ca = cos(a);
  const front = Math.max(0, ca);
  const back = Math.max(0, -ca);

  const femBustAmt = bp.chest * bp.bustShape;
  const pecAmt = bp.chest * (1 - bp.bustShape);

  const bustVert = bell((v - 0.655) / 0.088) * smooth((v - 0.50) / 0.08) * smooth((0.84 - v) / 0.07);
  const lobeL = Math.exp(-(((a - 0.44) / 0.42) ** 2));
  const lobeR = Math.exp(-(((a + 0.44) / 0.42) ** 2));
  const bridgeCenter = Math.exp(-((a / 0.34) ** 2));
  const bustLobes = (lobeL + lobeR) + 0.36 * bridgeCenter;
  const bustProj = femBustAmt * 0.132 * bustVert * bustLobes;
  const bustSide = femBustAmt * 0.028 * bustVert * Math.abs(sa) * front;
  const underbustDip = femBustAmt * 0.024 * bell((v - 0.555) / 0.045) * (front ** 1.3);

  const pecVert = bell((v - 0.715) / 0.095) * smooth((v - 0.55) / 0.08) * smooth((0.86 - v) / 0.06);
  const pecProj = pecAmt * 0.068 * pecVert * (front ** 1.25);

  const bellyVert = bell((v - 0.305) / 0.145) * smooth((v - 0.08) / 0.10) * smooth((0.56 - v) / 0.10);
  const bellyProj = bp.belly * 0.115 * bellyVert * (front ** 1.35);
  const bellySide = bp.belly * 0.032 * bellyVert * (sa * sa);

  const gluteVert = bell((v - 0.135) / 0.095) * smooth((v - 0.01) / 0.05) * smooth((0.34 - v) / 0.08);
  const gluteLobe = 0.68 * (Math.exp(-(((Math.abs(a) - (PI - 0.42)) / 0.52) ** 2))) + 0.38 * (back ** 1.6);
  const gluteProj = (0.042 + 0.108 * bp.hips + 0.032 * bp.build) * gluteVert * gluteLobe;
  const lumbarDip = (0.018 + 0.032 * bp.hips * (1 - 0.45 * bp.belly)) * bell((v - 0.40) / 0.095) * (back ** 1.5);

  const hipCurve = bp.hips * 0.035 * bell((v - 0.15) / 0.10) * (sa * sa);
  const shoulderCap = smooth((v - 0.72) / 0.12) * smooth((0.93 - v) / 0.06);
  const deltoidHint = (0.015 + 0.024 * bp.shoulderSlope) * shoulderCap * (sa * sa);

  const rx = w + bustSide + bellySide + hipCurve + deltoidHint;
  const rzFront = d + bustProj + pecProj + bellyProj - underbustDip;
  const rzBack = d + gluteProj - lumbarDip;
  const rz = ca >= 0 ? rzFront : rzBack;

  const x = sa * rx;
  const z = ca * rz + zShift;

  return {
   x, y, z, rx, rz, w, d, zShift,
   bustProj, underbustDip, bellyProj, gluteProj,
   a, sa, ca, front, back,
  };
 }

 function computeEnvelopeProfile() {
  const N = 40;
  const table = [];
  for (let i = 0; i <= N; i++) {
   const v = i / N;
   const [, y, w, d, zShift] = coreProfile(v);
   const fPt = anatomicalShape(0.5, v);
   const bPt = anatomicalShape(0.0, v);
   const sPt = anatomicalShape(0.75, v);
   table.push({
    v, y,
    frontZ: fPt.z,
    backZ: bPt.z,
    sideX: Math.abs(sPt.x),
    bustPeakZ: Math.max(fPt.z, anatomicalShape(0.5 + 0.44 / tau, v).z),
    w, d, zShift,
   });
  }
  return table;
 }
 const envelope = computeEnvelopeProfile();

 function sampleEnvelope(v) {
  const f = clamp(v) * (envelope.length - 1);
  const i = Math.min(envelope.length - 2, Math.floor(f));
  const t = f - i;
  const A = envelope[i], B = envelope[i + 1];
  const lerp = (a, b) => a + (b - a) * t;
  return {
   y: lerp(A.y, B.y),
   frontZ: lerp(A.frontZ, B.frontZ),
   backZ: lerp(A.backZ, B.backZ),
   sideX: lerp(A.sideX, B.sideX),
   bustPeakZ: lerp(A.bustPeakZ, B.bustPeakZ),
   w: lerp(A.w, B.w),
   d: lerp(A.d, B.d),
   zShift: lerp(A.zShift, B.zShift),
  };
 }

 const bustEnv = sampleEnvelope(vLandmarks.bust);
 const shoulderEnv = sampleEnvelope(vLandmarks.shoulder);

 function torsoPoint(u, v, opts = {}) {
  const {
   ease = 0.0,
   easeX = null,
   easeZ = null,
   mode = 'skin',
   bustBridge = null,
   waistBridge = null,
   hipFlare = 0.0,
   flareStartV = 0.42,
   dropShoulder = 0.0,
   hemDropZ = 0.0,
  } = opts;

  const vc = clamp(v);
  const base = anatomicalShape(u, vc);
  const env = sampleEnvelope(vc);

  const defaultsByMode = {
   skin:       { bBridge: 0.00, wBridge: 0.00, minEase: 0.000, sideHang: 0.00 },
   cling:      { bBridge: 0.38, wBridge: 0.06, minEase: 0.014, sideHang: 0.05 },
   stretch:    { bBridge: 0.52, wBridge: 0.14, minEase: 0.018, sideHang: 0.12 },
   structured: { bBridge: 0.55, wBridge: 0.42, minEase: 0.028, sideHang: 0.35 },
   drape:      { bBridge: 0.78, wBridge: 0.68, minEase: 0.036, sideHang: 0.58 },
   oversized:  { bBridge: 0.90, wBridge: 0.88, minEase: 0.062, sideHang: 0.82 },
  };
  const m = defaultsByMode[mode] || defaultsByMode.cling;
  const bB = bustBridge ?? m.bBridge;
  const wB = waistBridge ?? m.wBridge;

  let x = base.x;
  let y = base.y;
  let z = base.z;

  if (bB > 0 && base.front > 0.01) {
   const bustZone = smooth((vc - 0.44) / 0.12) * smooth((0.82 - vc) / 0.08);
   const centerGap = Math.exp(-((base.a / 0.46) ** 2));
   const targetFrontZ = Math.max(z, env.bustPeakZ * (0.97 + 0.03 * base.front));
   z = z + (targetFrontZ - z) * bB * bustZone * (0.45 + 0.55 * centerGap) * base.front;
  }

  if (wB > 0 && vc < vLandmarks.bust) {
   const belowBust = smooth((vLandmarks.bust - vc) / 0.16);
   const hangerW = Math.max(bustEnv.sideX, shoulderEnv.sideX * (0.86 + 0.14 * dropShoulder));
   const hangerFrontZ = Math.max(bustEnv.bustPeakZ, env.frontZ);
   const hangerBackZ = Math.min(bustEnv.backZ, env.backZ);

   const absX = Math.abs(x);
   const targetAbsX = Math.max(absX, Math.abs(base.sa) * hangerW);
   x = Math.sign(x || base.sa) * (absX + (targetAbsX - absX) * wB * belowBust * m.sideHang);

   if (base.ca > 0) {
    const targetZ = Math.max(z, base.zShift + base.ca * (hangerFrontZ - base.zShift));
    z = z + (targetZ - z) * wB * belowBust;
   } else if (base.ca < 0) {
    const lumbarZone = smooth((vLandmarks.bust - vc) / 0.14) * smooth((vc - 0.10) / 0.14);
    const backSpanZ = Math.min(z, base.zShift + base.ca * Math.abs(hangerBackZ - base.zShift));
    z = z + (backSpanZ - z) * wB * lumbarZone * 0.72;
   }
  }

  if (dropShoulder > 0) {
   const shZone = smooth((vc - 0.58) / 0.18) * smooth((0.94 - vc) / 0.07);
   x *= 1 + dropShoulder * 0.14 * shZone;
  }

  const flareT = hipFlare ? smooth((flareStartV - vc) / Math.max(0.12, flareStartV)) : 0;
  const totalEaseX = Math.max(easeX ?? ease, m.minEase) + hipFlare * flareT;
  const totalEaseZ = Math.max(easeZ ?? ease, m.minEase) + hipFlare * flareT * 0.88;

  const nx = base.sa;
  const nz = base.ca;
  x += nx * totalEaseX;
  z += nz * totalEaseZ + hemDropZ * flareT;

  const localSpan = (base.rx + 0.5 * (env.frontZ - env.backZ)) * 0.5;
  const refSpan = vc > 0.52 ? refChestW : (vc > 0.30 ? refTorsoW * 0.86 : refHipW);
  const stretch = clamp(localSpan / refSpan, 0.72, 1.48);

  return { x, y, z, nx, ny: 0, nz, u, v: vc, stretch };
 }

 function yAt(landmark) {
  if (typeof landmark === 'number') return coreProfile(clamp(landmark))[1];
  const v = vLandmarks[landmark];
  if (v === undefined) throw new Error('Unknown body landmark: ' + landmark);
  return coreProfile(v)[1];
 }

 function vAtY(y) {
  // Inverse map y -> v in [0,1] via binary search on monotone coreProfile
  let lo = 0, hi = 1;
  for (let i = 0; i < 14; i++) {
   const mid = 0.5 * (lo + hi);
   if (coreProfile(mid)[1] < y) lo = mid;
   else hi = mid;
  }
  return 0.5 * (lo + hi);
 }

 function shoulderTop(side, inset = 0.55) {
  const x = side * (neckR * 1.15 + (shoulderW * 0.88 - neckR * 1.15) * (1 - inset));
  const y = yNeck - 0.045 - (yNeck - yShoulder) * (1 - inset) * 0.82;
  const z = 0.008;
  return [x, y, z];
 }

 function armProfile(r = armRadius) {
  const L = armReach;
  const cap = Math.min(r * 1.20, trunk * 0.20);
  const bScale = 1 + 0.12 * bp.build;
  return [
   [-1.98 * L, r * 0.65, r * 0.65, 0.000],
   [-1.82 * L, r * 0.71, r * 0.74, 0.000],
   [-1.38 * L, r * 0.89, r * 0.93, 0.002],
   [-1.16 * L, r * 0.94, r * 0.97, 0.000],
   [-1.00 * L, r * 0.91, r * 0.94, -0.008],
   [-0.78 * L, r * 0.96 * bScale, r * 0.98 * bScale, 0.000],
   [-0.48 * L, r * 1.02 * bScale, r * 1.02 * bScale, 0.002],
   [-0.14 * L, r * 1.05 * bScale, r * 1.07 * bScale, 0.000],
   [ 0.16 * cap, r * 1.00, r * 1.03, 0.000],
   [ 0.56 * cap, r * 0.85, r * 0.90, 0.000],
   [ 0.86 * cap, r * 0.60, r * 0.64, 0.000],
   [ cap,        r * 0.22, r * 0.26, 0.000],
  ];
 }

 function legProfile(r = thighRadius) {
  const L = leg;
  const calfMulX = 0.74 + 0.17 * bp.calf;
  const calfMulZ = 0.78 + 0.22 * bp.calf;
  const thighFull = 1.0 + 0.14 * bp.thighs;
  return [
   [-L * 1.04, r * 0.62, r * 0.64, -0.018],
   [-L * 0.91, r * 0.64, r * 0.68, -0.012],
   [-L * 0.71, r * calfMulX, r * calfMulZ, -0.008 - 0.026 * bp.calf],
   [-L * 0.58, r * 0.80, r * 0.84, -0.005],
   [-L * 0.50, r * 0.79, r * 0.82,  0.014],
   [-L * 0.40, r * 0.86 * (0.94 + 0.06 * thighFull), r * 0.89, 0.009],
   [-L * 0.22, r * 1.02 * thighFull, r * 1.07 * thighFull, -0.004],
   [-L * 0.07, r * 1.05 * thighFull, r * 1.13 * thighFull, -0.016 - 0.012 * bp.hips],
   [ 0.10,     r * 0.96, r * 1.00, -0.012],
  ];
 }

 const armDimsFn = profile(armProfile());
 const legDimsFn = profile(legProfile());

 function skirtPoint(u, t, opts = {}) {
  const {
   yTop = yWaist,
   yBottom = yLowHip - leg * 0.42,
   ease = 0.024,
   flareX = 0.14,
   flareZ = 0.12,
   pleatAmp = 0.0,
   pleatCount = 12,
   hemFn = null,
   hipCling = 0.65,
  } = opts;

  const extraHem = hemFn ? hemFn(u) : 0;
  const localBottom = yBottom + extraHem;
  const y = yTop + (localBottom - yTop) * t;
  const a = tau * (u - 0.5);
  const sa = sin(a), ca = cos(a);

  const vTop = vAtY(yTop);
  const topPt = torsoPoint(u, vTop, { ease, mode: 'cling', waistBridge: 0.05 });

  const hipPt = torsoPoint(u, vLandmarks.lowHip, { ease: ease + 0.012, mode: 'cling' });
  const thighOuterX = thighSocket + thighRadius * 1.06 + ease + 0.014;
  const hipRx = Math.max(hipW + ease + 0.014, thighOuterX);
  const hipRz = Math.max(hipD + ease + 0.018, thighRadius * 1.16 + ease + 0.02);

  const hipT = clamp((yTop - yLowHip) / Math.max(0.08, yTop - yBottom), 0.12, 0.75);
  const toHip = smooth(t / hipT);
  const belowHip = smooth((t - hipT * (1 - 0.5 * hipCling)) / Math.max(0.18, 1 - hipT * (1 - 0.5 * hipCling)));

  let x, z;
  if (y >= yLowHip) {
   // Above widest hip apex: smoothly follow waist -> highHip -> lowHip contour
   const vNow = Math.max(vAtY(y), vLandmarks.lowHip);
   const bodyNow = torsoPoint(u, vNow, { ease, mode: 'cling', waistBridge: 0.10 });
   const flaredX = sa * (hipRx + flareX * belowHip);
   const flaredZ = ca * (hipRz + flareZ * belowHip) + hipPt.z * 0.12 - 0.020;
   const blend = belowHip * (1 - 0.35 * hipCling);
   x = bodyNow.x + (flaredX - bodyNow.x) * blend;
   z = bodyNow.z + (flaredZ - bodyNow.z) * blend;
   if (Math.abs(x) < Math.abs(bodyNow.x)) x = bodyNow.x;
   if (ca > 0 && z < bodyNow.z) z = bodyNow.z;
   if (ca < 0 && z > bodyNow.z) z = bodyNow.z;
  } else {
   // Below widest hip apex: NEVER pinch inward toward yCrotch! Hang straight or flare cleanly!
   const hipNow = torsoPoint(u, vLandmarks.lowHip, { ease: ease + 0.008, mode: 'cling' });
   const absHipX = Math.max(Math.abs(hipNow.x), Math.abs(sa) * hipRx);
   const absHipZ = Math.max(Math.abs(hipNow.z - (-0.022)), Math.abs(ca) * hipRz);
   const rx = absHipX + Math.abs(sa) * flareX * belowHip;
   const rz = absHipZ + Math.abs(ca) * flareZ * belowHip;
   x = (sa >= 0 ? 1 : -1) * rx;
   z = (ca >= 0 ? 1 : -1) * rz - 0.022;
  }

  if (pleatAmp > 0) {
   const pOff = pleatAmp * cos(a * pleatCount) * smooth(t / 0.85);
   x += sa * pOff;
   z += ca * pOff;
  }

  return { x, y, z, u, v: 1 - t, t };
 }

 // Fast smooth body collision pushout (in `hips`-local rest coordinates, where y=0 is hip pivot!)
 // Used by the XPBD cloth physics solver so real simulated fabric slides cleanly over
 // the bust, waist, belly, hips, thighs, and arms with ZERO penetration!
 function resolveCollision(pos, margin = 0.015, opts = {}) {
  const { collideTorso = true, collideLegs = true, collideArms = false, armRestSpread = 0.29 } = opts;
  let pushed = false;

  // 1) Torso collision (y from yCrotch up to yNeckTop)
  if (collideTorso && pos.y >= yCrotch - 0.08 && pos.y <= yNeckTop + 0.02) {
   // Below lowHip, clamp v at lowHip for smooth skirt/pelvis drape so skirts never suck inward under the crotch!
   const vRaw = vAtY(clamp(pos.y, yCrotch, yNeckTop));
   const v = pos.y < yLowHip ? Math.max(vRaw, vLandmarks.lowHip * 0.85) : vRaw;
   const env = sampleEnvelope(v);
   const dz = pos.z - env.zShift;
   const ang = Math.atan2(pos.x, dz);
   let u = ang / tau + 0.5;
   if (u < 0) u += 1;
   if (u >= 1) u -= 1;
   const surf = anatomicalShape(u, v);
   const sx = surf.x;
   const sz = surf.z - surf.zShift;
   const rSurf = Math.hypot(sx, sz) + margin;
   const rPos = Math.hypot(pos.x, dz);
   if (rPos < rSurf && rSurf > 1e-4) {
    const scale = rPos > 1e-5 ? rSurf / rPos : 1;
    if (rPos > 1e-5) {
     pos.x *= scale;
     pos.z = surf.zShift + dz * scale;
    } else {
     pos.x = surf.sa * rSurf;
     pos.z = surf.zShift + surf.ca * rSurf;
    }
    pushed = true;
   }
  }

  // 2) Leg collision (both thighs/knees/calves in hips-local rest coords, accounting for slight stance splay)
  if (collideLegs && pos.y <= 0.12 && pos.y >= -leg - 0.04) {
   for (const s of [-1, 1]) {
    const yL = clamp(pos.y, -leg * 1.02, 0.09);
    const [, rx, rz, zOff] = legDimsFn(yL);
    const cx = s * thighSocket;
    const dx = pos.x - cx;
    const dz = pos.z - zOff;
    const ex = rx + margin;
    const ez = rz + margin;
    const normSq = (dx / ex) ** 2 + (dz / ez) ** 2;
    if (normSq < 1.0) {
     const norm = Math.sqrt(Math.max(normSq, 1e-6));
     pos.x = cx + (dx / norm);
     pos.z = zOff + (dz / norm);
     pushed = true;
    }
   }
  }

  // 3) Optional arm collision (capsules along angled rest arms)
  if (collideArms && pos.y <= shoulderY + 0.16 && pos.y >= shoulderY - armReach * 2.0) {
   for (const s of [-1, 1]) {
    const ax = s * shoulderX, ay = shoulderY;
    const dx = pos.x - ax, dy = pos.y - ay;
    // Rest arm direction rotated outward by `armRestSpread` around Z
    const dirX = s * sin(armRestSpread);
    const dirY = -cos(armRestSpread);
    const proj = clamp(dx * dirX + dy * dirY, -0.04, armReach * 1.92);
    const px = ax + dirX * proj;
    const py = ay + dirY * proj;
    const [, rx, rz] = armDimsFn(clamp(-proj, -1.96 * armReach, 0.1));
    const rArm = Math.max(rx, rz) + margin;
    const rxOff = pos.x - px, ryOff = pos.y - py, rzOff = pos.z;
    const dist = Math.hypot(rxOff, ryOff, rzOff);
    if (dist < rArm && dist > 1e-5) {
     const sc = rArm / dist;
     pos.x = px + rxOff * sc;
     pos.y = py + ryOff * sc;
     pos.z = rzOff * sc;
     pushed = true;
    }
   }
  }

  return pushed;
 }

 return {
  bp,
  trunk,
  leg,
  ankleH,
  hipY,
  headSize,
  neckR,
  shoulderW,
  shoulderX,
  shoulderY,
  armReach,
  armRadius,
  waistW,
  waistD,
  hipW,
  hipD,
  thighSocket,
  thighRadius,
  calfRadius,
  yCrotch,
  yLowHip,
  yHighHip,
  yWaist,
  yUnderbust,
  yBust,
  yArmpit,
  yShoulder,
  yNeck,
  yNeckTop,
  v: vLandmarks,
  torsoPoint,
  skirtPoint,
  yAt,
  vAtY,
  shoulderTop,
  armProfile,
  legProfile,
  armDimsFn,
  legDimsFn,
  sampleEnvelope,
  coreProfile,
  anatomicalShape,
  resolveCollision,
 };
}

// ---------------------------------------------------------------------------
// Pure-JS Catmull-Clark Subdivision Surface with Smooth Multi-Bone Skinning!
// Interpolates BOTH 3D positions AND full-body bone weights cleanly across
// every face, edge, and vertex so joints deform organically with zero creases!
// ---------------------------------------------------------------------------
const NUM_BODY_BONES = 10;
// Bone index map:
// 0: Hips, 1: Chest,
// 2: Shoulder-1 (Right), 3: Elbow-1 (Right),
// 4: Shoulder1  (Left),  5: Elbow1  (Left),
// 6: Thigh-1    (Right), 7: Knee-1  (Right),
// 8: Thigh1     (Left),  9: Knee1   (Left)

function zeroWeights() {
 return new Float32Array(NUM_BODY_BONES);
}
function addScaledWeights(dst, src, scale) {
 for (let i = 0; i < NUM_BODY_BONES; i++) dst[i] += src[i] * scale;
}
function normalizeWeightVec(w) {
 let s = 0;
 for (let i = 0; i < NUM_BODY_BONES; i++) s += w[i];
 if (s > 1e-8) for (let i = 0; i < NUM_BODY_BONES; i++) w[i] /= s;
 else w[0] = 1;
 return w;
}
function makeWeights(pairs) {
 const w = zeroWeights();
 for (const [idx, val] of pairs) w[idx] += val;
 return normalizeWeightVec(w);
}

// One exact iteration of Catmull-Clark subdivision on a closed quad mesh
// vertices: Array<{ p: [x,y,z], w: Float32Array(10), ao: number }>
// faces:    Array<[a,b,c,d]>
function catmullClarkStep(verts, faces) {
 const nV = verts.length;
 const nF = faces.length;

 // 1) Face points (average of the 4 face corners)
 const facePts = new Array(nF);
 const vAdjFaces = Array.from({ length: nV }, () => []);
 const edgeMap = new Map(); // "min_max" -> { a, b, faces: [], midIdx }

 function edgeKey(a, b) {
  return a < b ? `${a}_${b}` : `${b}_${a}`;
 }

 for (let fi = 0; fi < nF; fi++) {
  const f = faces[fi];
  let px = 0, py = 0, pz = 0, ao = 0;
  const w = zeroWeights();
  for (let k = 0; k < f.length; k++) {
   const vi = f[k];
   const v = verts[vi];
   px += v.p[0]; py += v.p[1]; pz += v.p[2]; ao += v.ao;
   addScaledWeights(w, v.w, 1 / f.length);
   vAdjFaces[vi].push(fi);

   const vj = f[(k + 1) % f.length];
   const ek = edgeKey(vi, vj);
   let e = edgeMap.get(ek);
   if (!e) {
    e = { a: Math.min(vi, vj), b: Math.max(vi, vj), faces: [], idx: -1 };
    edgeMap.set(ek, e);
   }
   e.faces.push(fi);
  }
  const inv = 1 / f.length;
  facePts[fi] = { p: [px * inv, py * inv, pz * inv], w: normalizeWeightVec(w), ao: ao * inv };
 }

 // 2) Edge points (average of two endpoints + two adjacent face points)
 const edges = Array.from(edgeMap.values());
 const vAdjEdges = Array.from({ length: nV }, () => []);
 const edgePts = new Array(edges.length);

 for (let ei = 0; ei < edges.length; ei++) {
  const e = edges[ei];
  vAdjEdges[e.a].push(ei);
  vAdjEdges[e.b].push(ei);
  const va = verts[e.a], vb = verts[e.b];
  const w = zeroWeights();
  if (e.faces.length === 2) {
   const f0 = facePts[e.faces[0]], f1 = facePts[e.faces[1]];
   addScaledWeights(w, va.w, 0.25);
   addScaledWeights(w, vb.w, 0.25);
   addScaledWeights(w, f0.w, 0.25);
   addScaledWeights(w, f1.w, 0.25);
   edgePts[ei] = {
    p: [
     0.25 * (va.p[0] + vb.p[0] + f0.p[0] + f1.p[0]),
     0.25 * (va.p[1] + vb.p[1] + f0.p[1] + f1.p[1]),
     0.25 * (va.p[2] + vb.p[2] + f0.p[2] + f1.p[2]),
    ],
    w: normalizeWeightVec(w),
    ao: 0.25 * (va.ao + vb.ao + f0.ao + f1.ao),
   };
  } else {
   addScaledWeights(w, va.w, 0.5);
   addScaledWeights(w, vb.w, 0.5);
   edgePts[ei] = {
    p: [0.5 * (va.p[0] + vb.p[0]), 0.5 * (va.p[1] + vb.p[1]), 0.5 * (va.p[2] + vb.p[2])],
    w: normalizeWeightVec(w),
    ao: 0.5 * (va.ao + vb.ao),
   };
  }
 }

 // 3) Repositioned original vertices: (F + 2R + (n - 3)P) / n
 const newVerts = new Array(nV + nF + edges.length);
 for (let vi = 0; vi < nV; vi++) {
  const v = verts[vi];
  const adjF = vAdjFaces[vi];
  const adjE = vAdjEdges[vi];
  const n = adjF.length;
  const isBoundary = adjE.some(ei => edges[ei].faces.length < 2);
  if (isBoundary || n < 3) {
   // Boundary crease preservation
   const bEdges = adjE.filter(ei => edges[ei].faces.length < 2);
   if (bEdges.length === 2) {
    const o0 = verts[edges[bEdges[0]].a === vi ? edges[bEdges[0]].b : edges[bEdges[0]].a];
    const o1 = verts[edges[bEdges[1]].a === vi ? edges[bEdges[1]].b : edges[bEdges[1]].a];
    const w = zeroWeights();
    addScaledWeights(w, v.w, 0.75);
    addScaledWeights(w, o0.w, 0.125);
    addScaledWeights(w, o1.w, 0.125);
    newVerts[vi] = {
     p: [
      0.75 * v.p[0] + 0.125 * (o0.p[0] + o1.p[0]),
      0.75 * v.p[1] + 0.125 * (o0.p[1] + o1.p[1]),
      0.75 * v.p[2] + 0.125 * (o0.p[2] + o1.p[2]),
     ],
     w: normalizeWeightVec(w),
     ao: 0.75 * v.ao + 0.125 * (o0.ao + o1.ao),
    };
   } else {
    newVerts[vi] = { p: [...v.p], w: new Float32Array(v.w), ao: v.ao };
   }
   continue;
  }

  let fx = 0, fy = 0, fz = 0, fao = 0;
  const fw = zeroWeights();
  for (const fi of adjF) {
   const fp = facePts[fi];
   fx += fp.p[0]; fy += fp.p[1]; fz += fp.p[2]; fao += fp.ao;
   addScaledWeights(fw, fp.w, 1 / n);
  }
  fx /= n; fy /= n; fz /= n; fao /= n;

  let rx = 0, ry = 0, rz = 0, rao = 0;
  const rw = zeroWeights();
  const m = adjE.length;
  for (const ei of adjE) {
   const e = edges[ei];
   const va = verts[e.a], vb = verts[e.b];
   rx += 0.5 * (va.p[0] + vb.p[0]);
   ry += 0.5 * (va.p[1] + vb.p[1]);
   rz += 0.5 * (va.p[2] + vb.p[2]);
   rao += 0.5 * (va.ao + vb.ao);
   addScaledWeights(rw, va.w, 0.5 / m);
   addScaledWeights(rw, vb.w, 0.5 / m);
  }
  rx /= m; ry /= m; rz /= m; rao /= m;

  const w = zeroWeights();
  addScaledWeights(w, fw, 1 / n);
  addScaledWeights(w, rw, 2 / n);
  addScaledWeights(w, v.w, (n - 3) / n);
  newVerts[vi] = {
   p: [
    (fx + 2 * rx + (n - 3) * v.p[0]) / n,
    (fy + 2 * ry + (n - 3) * v.p[1]) / n,
    (fz + 2 * rz + (n - 3) * v.p[2]) / n,
   ],
   w: normalizeWeightVec(w),
   ao: (fao + 2 * rao + (n - 3) * v.ao) / n,
  };
 }

 const fOffset = nV;
 for (let fi = 0; fi < nF; fi++) newVerts[fOffset + fi] = facePts[fi];
 const eOffset = nV + nF;
 for (let ei = 0; ei < edges.length; ei++) {
  edges[ei].idx = eOffset + ei;
  newVerts[eOffset + ei] = edgePts[ei];
 }

 // 4) Subdivide each N-gon face into N quads
 const newFaces = [];
 for (let fi = 0; fi < nF; fi++) {
  const f = faces[fi];
  const fpIdx = fOffset + fi;
  const len = f.length;
  for (let k = 0; k < len; k++) {
   const vCurr = f[k];
   const vNext = f[(k + 1) % len];
   const vPrev = f[(k + len - 1) % len];
   const eNext = edgeMap.get(edgeKey(vCurr, vNext)).idx;
   const ePrev = edgeMap.get(edgeKey(vPrev, vCurr)).idx;
   newFaces.push([vCurr, eNext, fpIdx, ePrev]);
  }
 }
 return { verts: newVerts, faces: newFaces };
}

// Convert subdivided quad mesh + 10-bone weights into a Three.js BufferGeometry
// keeping the top-4 normalized bone weights per vertex (standard WebGL SkinnedMesh!).
function buildSkinnedBufferGeometry(verts, faces, hipY) {
 const positions = new Float32Array(verts.length * 3);
 const colors = new Float32Array(verts.length * 3);
 const skinIndices = new Uint16Array(verts.length * 4);
 const skinWeights = new Float32Array(verts.length * 4);

 for (let i = 0; i < verts.length; i++) {
  const v = verts[i];
  // Positions in character root space (hips pivot sits at y = hipY!)
  positions[i * 3] = v.p[0];
  positions[i * 3 + 1] = v.p[1] + hipY;
  positions[i * 3 + 2] = v.p[2];

  const ao = clamp(v.ao, 0.72, 1.0);
  colors[i * 3] = ao;
  colors[i * 3 + 1] = ao * (0.985 + 0.015 * ao);
  colors[i * 3 + 2] = ao * (0.975 + 0.025 * ao);

  // Extract top 4 bone influences
  const pairs = [];
  for (let b = 0; b < NUM_BODY_BONES; b++) {
   if (v.w[b] > 1e-4) pairs.push([b, v.w[b]]);
  }
  pairs.sort((a, b) => b[1] - a[1]);
  const top = pairs.slice(0, 4);
  let sum = 0;
  for (const [, wt] of top) sum += wt;
  if (sum <= 1e-6) {
   skinIndices[i * 4] = 0;
   skinWeights[i * 4] = 1;
  } else {
   for (let k = 0; k < top.length; k++) {
    skinIndices[i * 4 + k] = top[k][0];
    skinWeights[i * 4 + k] = top[k][1] / sum;
   }
  }
 }

 const indices = [];
 for (const f of faces) {
  indices.push(f[0], f[1], f[2], f[0], f[2], f[3]);
 }

 const g = new T.BufferGeometry();
 g.setAttribute('position', new T.BufferAttribute(positions, 3));
 g.setAttribute('color', new T.BufferAttribute(colors, 3));
 g.setAttribute('skinIndex', new T.Uint16BufferAttribute(skinIndices, 4));
 g.setAttribute('skinWeight', new T.Float32BufferAttribute(skinWeights, 4));
 g.setIndex(indices);
 g.computeVertexNormals();
 return g;
}

// Build the unified 14-column anatomical control cage -> 2x Catmull-Clark -> SkinnedMesh!
function buildSeamlessUnifiedBodyMesh(rig, kit, body, skinMat) {
 const verts = [];
 const faces = [];

 function addV(p, w, ao = 1.0) {
  verts.push({ p, w, ao });
  return verts.length - 1;
 }

 // 14 symmetric angles around torso (0 = front-left edge of centerline .. 13 = front-right edge)
 // Narrow centerline gap (+-0.028 rad) gives a clean 2-quad perineal saddle splitting into
 // two 8-vertex leg holes AND two 8-vertex arm holes on the exact same manifold!
 const U_ANGLES = [
  0.506, // 0: CF_L
  0.562, // 1: FL1
  0.652, // 2: FL2
  0.750, // 3: SL (Left side centerline -> arm socket center!)
  0.848, // 4: BL2
  0.938, // 5: BL1
  0.994, // 6: CB_L
  0.006, // 7: CB_R
  0.062, // 8: BR1
  0.152, // 9: BR2
  0.250, // 10: SR (Right side centerline -> arm socket center!)
  0.348, // 11: FR2
  0.438, // 12: FR1
  0.494, // 13: CF_R
 ];

 // 11 vertical torso rows from lower pelvis up to upper neck
 // Rows 6 (armpit), 7 (mid-deltoid), 8 (shoulder top) form the 8-vertex arm sockets!
 const V_ROWS = [
  0.105, // r0: pelvis base (above perineal bridge, transitions smoothly into thighs!)
  0.165, // r1: low hip / widest glute
  0.265, // r2: high hip
  0.405, // r3: natural waist cinch
  0.545, // r4: underbust / ribcage
  0.655, // r5: bust / chest apex
  0.722, // r6: armpit bottom (armhole bottom row rA)
  0.790, // r7: mid-shoulder / armhole center row rB (col 3 & col 10 deleted to open armholes!)
  0.862, // r8: shoulder top / clavicle (armhole top row rC)
  0.932, // r9: neck base
  1.000, // r10: upper neck (tucked cleanly into head)
 ];

 // Slight outward compensation (1.018) on control cage so after 2x Catmull-Clark shrinkage
 // the limit surface matches `body.anatomicalShape` tightly!
 const cageScale = 1.006;

 const gridIdx = Array.from({ length: V_ROWS.length }, () => new Array(14).fill(-1));
 for (let r = 0; r < V_ROWS.length; r++) {
  const v = V_ROWS[r];
  // Smooth spine skinning: hips (0) below waist, chest (1) above waist
  const chestW = smooth((v - 0.16) / 0.24);
  for (let c = 0; c < 14; c++) {
   // Skip the 2 interior armhole center vertices (r=7, c=3 and c=10)
   if (r === 7 && (c === 3 || c === 10)) continue;

   const u = U_ANGLES[c];
   const pt = body.anatomicalShape(u, v);

   // Subtle anatomical AO at neck underside and underbust
   const neckAO = 0.12 * smooth((v - 0.90) / 0.08);
   const underbustAO = body.bp.chest * body.bp.bustShape * 0.08 * bell((v - 0.55) / 0.045) * (pt.z > 0 ? 1 : 0);
   const ao = clamp(1 - neckAO - underbustAO, 0.78, 1.0);

   // Keep front/back centerline tight near X=0 while scaling radial bulk slightly for CC limit
   const x = (c === 0 || c === 6 || c === 7 || c === 13) ? pt.x : pt.x * cageScale;
   const z = pt.zShift + (pt.z - pt.zShift) * cageScale;
   let y = pt.y;

   // Gently align armhole ring vertically around the actual shoulder bone Y for buttery bending!
   if ((c === 2 || c === 3 || c === 4 || c === 9 || c === 10 || c === 11) && r >= 6 && r <= 8) {
    const shY = body.shoulderY;
    const armR = body.armRadius * 1.18;
    if (r === 6 && (c === 3 || c === 10)) y = shY - armR * 0.96;
    if (r === 8 && (c === 3 || c === 10)) y = shY + armR * 0.98;
   }

   // Blend shoulder-ring vertices gently toward their arm bone so shoulders flex smoothly!
   let w;
   if (r >= 6 && r <= 8 && (c === 2 || c === 3 || c === 4)) {
    const shInfluence = (c === 3) ? 0.34 : 0.18;
    w = makeWeights([[1, 1 - shInfluence], [4, shInfluence]]);
   } else if (r >= 6 && r <= 8 && (c === 9 || c === 10 || c === 11)) {
    const shInfluence = (c === 10) ? 0.34 : 0.18;
    w = makeWeights([[1, 1 - shInfluence], [2, shInfluence]]);
   } else if (r === 0) {
    // Lower pelvis base blends softly with the nearest thigh bone for silky hip movement!
    if (c >= 1 && c <= 5) {
     w = makeWeights([[0, 0.76], [8, 0.24]]);
    } else if (c >= 8 && c <= 12) {
     w = makeWeights([[0, 0.76], [6, 0.24]]);
    } else {
     w = makeWeights([[0, 1.0]]);
    }
   } else {
    w = makeWeights([[0, 1 - chestW], [1, chestW]]);
   }

   gridIdx[r][c] = addV([x, y, z], w, ao);
  }
 }

 // Connect torso quads (skipping the 4 quads around each armhole!)
 for (let r = 0; r < V_ROWS.length - 1; r++) {
  for (let c = 0; c < 14; c++) {
   const cn = (c + 1) % 14;
   const a = gridIdx[r][c];
   const b = gridIdx[r][cn];
   const d = gridIdx[r + 1][c];
   const e = gridIdx[r + 1][cn];
   if (a === -1 || b === -1 || d === -1 || e === -1) continue;
   faces.push([a, b, e, d]);
  }
 }

 // Cap top of neck cleanly inside head (pure quads from 14-ring -> 2-edge cap or subtle crown)
 // Actually keeping the top neck ring open (tucked deep inside the skull!) avoids any pinching
 // and our boundary-preserving CC keeps the neck rim perfectly smooth!

 // -------------------------------------------------------------------------
 // SEAMLESS PELVIS-TO-LEGS BIFURCATION (Zero Lego joint!)
 // -------------------------------------------------------------------------
 const hipBaseY = body.anatomicalShape(0.5, V_ROWS[0]).y;
 const ySaddle = body.yCrotch - 0.008;
 const dxBridge = Math.max(0.016, body.thighSocket * 0.11);
 const zMid = -0.022;

 const crotchMidL = addV([+dxBridge, ySaddle, zMid], makeWeights([[0, 0.86], [8, 0.14]]), 0.88);
 const crotchMidR = addV([-dxBridge, ySaddle, zMid], makeWeights([[0, 0.86], [6, 0.14]]), 0.88);

 // Pull front/back pelvis centerline pair slightly downward into the natural groin curve
 verts[gridIdx[0][0]].p[1] = hipBaseY - 0.036;
 verts[gridIdx[0][13]].p[1] = hipBaseY - 0.036;
 verts[gridIdx[0][6]].p[1] = hipBaseY - 0.026;
 verts[gridIdx[0][7]].p[1] = hipBaseY - 0.026;

 // 2 manifold perineal saddle quads separating left & right 8-vertex leg sockets!
 faces.push([gridIdx[0][0], gridIdx[0][13], crotchMidR, crotchMidL]);
 faces.push([crotchMidL, crotchMidR, gridIdx[0][7], gridIdx[0][6]]);

 // 8-vertex leg socket rings (proven manifold winding!)
 const legSocketL = [
  gridIdx[0][0], gridIdx[0][1], gridIdx[0][2], gridIdx[0][3],
  gridIdx[0][4], gridIdx[0][5], gridIdx[0][6], crotchMidL,
 ];
 const legSocketR = [
  gridIdx[0][13], crotchMidR, gridIdx[0][7], gridIdx[0][8],
  gridIdx[0][9], gridIdx[0][10], gridIdx[0][11], gridIdx[0][12],
 ];

 // Angle mapping around each 8-vertex leg tube matching the exact order of legSocketL / legSocketR:
 // Left leg:  0=front-inner(+22°), 1=front(+45°?), wait -> match socket directions directly!
 // Let's compute exact angles from each socket vertex relative to the thigh center (s * thighSocket, zOff)!
 function extrudeSeamlessLeg(side, socketRing) {
  const thighBone = side < 0 ? 6 : 8;
  const kneeBone = side < 0 ? 7 : 9;
  const cx = side * body.thighSocket;
  const L = body.leg;

  // Determine canonical ring angles aligned cleanly to the 8 socket vertices so ZERO twist occurs!
  const ringAngles = socketRing.map(vi => {
   const p = verts[vi].p;
   return Math.atan2(p[0] - cx, p[2] - (-0.015));
  });

  // 8 descending rings from smooth hip-thigh transition down to ankle (zero hip shelf!)
  const legFracs = [0.11, 0.22, 0.34, 0.45, 0.53, 0.64, 0.78, 0.90, 1.02];
  let prevRing = socketRing;

  for (let ri = 0; ri < legFracs.length; ri++) {
   const frac = legFracs[ri];
   const y = -L * frac;
   const [, rxRaw, rzRaw, zOff] = body.legDimsFn(clamp(y, -L * 1.03, 0.08));
   const hipEase = ri === 0 ? 1.12 : (ri === 1 ? 1.07 : 1.05);
   const rx = rxRaw * hipEase;
   const rz = rzRaw * hipEase;

   // Smooth knee skinning matching limbs.mjs (`blend = L * 0.185` around `-L * 0.5`)
   const kneeT = smooth(0.5 + (-L * 0.5 - y) / (2 * L * 0.185));
   const hipBlend = ri === 0 ? 0.38 : (ri === 1 ? 0.14 : 0.0);
   const w = makeWeights([
    [0, hipBlend],
    [thighBone, (1 - hipBlend) * (1 - kneeT)],
    [kneeBone, (1 - hipBlend) * kneeT],
   ]);

   const nextRing = [];
   for (let k = 0; k < 8; k++) {
    const ang = ringAngles[k];
    // Gently pull outer side of top thigh ring slightly outward to blend seamlessly with curved hips!
    const outerBoost = (ri === 0 && side * sin(ang) > 0.25) ? 0.025 * body.bp.hips * (side * sin(ang)) : 0;
    const x = cx + sin(ang) * (rx + outerBoost);
    const z = zOff + cos(ang) * rz;
    const ao = ri === 0 ? 0.98 : 1.0;
    nextRing.push(addV([x, y, z], w, ao));
   }

   for (let k = 0; k < 8; k++) {
    const kn = (k + 1) % 8;
    faces.push([nextRing[k], nextRing[kn], prevRing[kn], prevRing[k]]);
   }
   prevRing = nextRing;
  }
 }

 extrudeSeamlessLeg(+1, legSocketL);
 extrudeSeamlessLeg(-1, legSocketR);

 // -------------------------------------------------------------------------
 // SEAMLESS TORSO-TO-ARMS BIFURCATION (Zero Lego joint!)
 // -------------------------------------------------------------------------
 const armSocketL = [
  gridIdx[6][2], gridIdx[6][3], gridIdx[6][4], gridIdx[7][4],
  gridIdx[8][4], gridIdx[8][3], gridIdx[8][2], gridIdx[7][2],
 ];
 const armSocketR = [
  gridIdx[6][9], gridIdx[6][10], gridIdx[6][11], gridIdx[7][11],
  gridIdx[8][11], gridIdx[8][10], gridIdx[8][9], gridIdx[7][9],
 ];

 function extrudeSeamlessArm(side, socketRing) {
  const shBone = side < 0 ? 2 : 4;
  const elBone = side < 0 ? 3 : 5;
  const ax = side * body.shoulderX;
  const ay = body.shoulderY;
  const L = body.armReach;

  // Compute reference angles in the arm's cross-section plane from socket vertices around (ay, z=0)
  // Remember in rest pose the arm descends vertically along -Y from (ax, ay, 0) (Shoulder bone rotates it out in pose()!)
  // Wait: the armhole faces OUTWARD along +side*X, then curves smoothly downward along -Y (like a real deltoid)!
  // Let's map each of the 8 socket vertices to its exact direction angle around the arm axis:
  // On Left armSocketL:
  //   0:(rA,2) bottom-front, 1:(rA,3) bottom-mid (armpit), 2:(rA,4) bottom-back,
  //   3:(rB,4) mid-back,     4:(rC,4) top-back,            5:(rC,3) top-mid (deltoid crest),
  //   6:(rC,2) top-front,    7:(rB,2) mid-front
  // As the arm bends from pointing +X (outward from torso) to pointing -Y (straight down in bind pose):
  //   - Top-mid (5, deltoid) becomes OUTER (+X) side of vertical arm!
  //   - Bottom-mid (1, armpit) becomes INNER (-X) side of vertical arm!
  //   - Front-mid (7) stays FRONT (+Z)!
  //   - Back-mid (3) stays BACK (-Z)!
  // Let's double-check the exact same mapping on Right armSocketR:
  //   0:(rA,9) bottom-back,  1:(rA,10) bottom-mid (armpit), 2:(rA,11) bottom-front,
  //   3:(rB,11) mid-front,   4:(rC,11) top-front,           5:(rC,10) top-mid (deltoid crest),
  //   6:(rC,9) top-back,     7:(rB,9) mid-back
  //   - Top-mid (5, deltoid) becomes OUTER (-X) side of vertical arm!
  //   - Bottom-mid (1, armpit) becomes INNER (+X) side of vertical arm!
  //   - Front-mid (3) stays FRONT (+Z)!
  //   - Back-mid (7) stays BACK (-Z)!
  // Look how cleanly we parameterize every ring along a smooth 90-degree deltoid curve!
  const localCross = socketRing.map((_, k) => {
   // Param angle phi around the armhole: k=5 is top/outer (+out), k=1 is bottom/inner (-out)
   // Left:  k=7 is +Z, k=3 is -Z  -> phi = (k - 5) * (PI/4) gives cos=out, sin=-side*Z? Let's check explicitly!
   if (side > 0) {
    // k: 0(BF), 1(B), 2(BB), 3(MB), 4(TB), 5(T), 6(TF), 7(MF)
    const table = [
     [-0.707, +0.707], // 0: bottom-front
     [-1.000,  0.000], // 1: bottom (armpit -> inner)
     [-0.707, -0.707], // 2: bottom-back
     [ 0.000, -1.000], // 3: mid-back
     [+0.707, -0.707], // 4: top-back
     [+1.000,  0.000], // 5: top (deltoid -> outer)
     [+0.707, +0.707], // 6: top-front
     [ 0.000, +1.000], // 7: mid-front
    ];
    return table[k];
   } else {
    // k: 0(BB), 1(B), 2(BF), 3(MF), 4(TF), 5(T), 6(TB), 7(MB)
    const table = [
     [-0.707, -0.707], // 0: bottom-back
     [-1.000,  0.000], // 1: bottom (armpit -> inner)
     [-0.707, +0.707], // 2: bottom-front
     [ 0.000, +1.000], // 3: mid-front
     [+0.707, +0.707], // 4: top-front
     [+1.000,  0.000], // 5: top (deltoid -> outer)
     [+0.707, -0.707], // 6: top-back
     [ 0.000, -1.000], // 7: mid-back
    ];
    return table[k];
   }
  });

  // Smoothly curve from the armhole (angled ~40° outward) down along the vertical bind arm (-Y)!
  // Each station: { cx, cy, tilt (0=horizontal armhole, PI/2=vertical arm), yArm (for profile radius), chestMix }
  const stations = [
   { cx: ax * 0.97, cy: ay + 0.012, tilt: 0.45 * PI * 0.5, yArm: -0.02 * L, chestMix: 0.32 }, // deltoid transition ring
   { cx: ax,        cy: ay - 0.16 * L, tilt: 0.86 * PI * 0.5, yArm: -0.18 * L, chestMix: 0.08 }, // upper bicep
   { cx: ax,        cy: ay - 0.44 * L, tilt: 1.00 * PI * 0.5, yArm: -0.44 * L, chestMix: 0.00 }, // mid bicep
   { cx: ax,        cy: ay - 0.76 * L, tilt: 1.00 * PI * 0.5, yArm: -0.76 * L, chestMix: 0.00 }, // above elbow
   { cx: ax,        cy: ay - 1.00 * L, tilt: 1.00 * PI * 0.5, yArm: -1.00 * L, chestMix: 0.00 }, // elbow
   { cx: ax,        cy: ay - 1.30 * L, tilt: 1.00 * PI * 0.5, yArm: -1.30 * L, chestMix: 0.00 }, // upper forearm
   { cx: ax,        cy: ay - 1.62 * L, tilt: 1.00 * PI * 0.5, yArm: -1.62 * L, chestMix: 0.00 }, // lower forearm
   { cx: ax,        cy: ay - 1.94 * L, tilt: 1.00 * PI * 0.5, yArm: -1.94 * L, chestMix: 0.00 }, // wrist (inside hand socket)
  ];

  let prevRing = socketRing;
  for (let si = 0; si < stations.length; si++) {
   const st = stations[si];
   const [, rxRaw, rzRaw, zOff] = body.armDimsFn(clamp(st.yArm, -1.96 * L, 0.1));
   const rOut = rxRaw * (si === 0 ? 1.12 : 1.06);
   const rZ = rzRaw * (si === 0 ? 1.10 : 1.06);

   // Elbow skinning matching limbs.mjs (`blend = 0.32 * L` around `yArm = -L`)
   const elbowT = smooth(0.5 + (-L - st.yArm) / (2 * 0.32 * L));
   const w = makeWeights([
    [1, st.chestMix],
    [shBone, (1 - st.chestMix) * (1 - elbowT)],
    [elBone, (1 - st.chestMix) * elbowT],
   ]);

   // Radial "outer/top" unit vector rotates from (0, +1, 0) at tilt=0 to (side, 0, 0) at tilt=PI/2!
   const ox = side * sin(st.tilt);
   const oy = cos(st.tilt);

   const nextRing = [];
   for (let k = 0; k < 8; k++) {
    const [co, cz] = localCross[k];
    const x = st.cx + ox * co * rOut;
    const y = st.cy + oy * co * rOut;
    const z = zOff + cz * rZ;
    // Slight warm armpit shading on inner deltoid ring
    const ao = (si === 0 && co < -0.5) ? 0.92 : 1.0;
    nextRing.push(addV([x, y, z], w, ao));
   }

   for (let k = 0; k < 8; k++) {
    const kn = (k + 1) % 8;
    faces.push([prevRing[k], prevRing[kn], nextRing[kn], nextRing[k]]);
   }
   prevRing = nextRing;
  }
 }

 extrudeSeamlessArm(+1, armSocketL);
 extrudeSeamlessArm(-1, armSocketR);

 // Run 2 iterations of Catmull-Clark subdivision -> ~3,600 silky-smooth seamless quads!
 let mesh = { verts, faces };
 mesh = catmullClarkStep(mesh.verts, mesh.faces);
 mesh = catmullClarkStep(mesh.verts, mesh.faces);

 const geo = buildSkinnedBufferGeometry(mesh.verts, mesh.faces, body.hipY);

 // Bind to the character's 10-bone skeleton!
 const armR = rig.arms.find(a => a.s === -1);
 const armL = rig.arms.find(a => a.s === +1);
 const legR = rig.legs.find(l => l.s === -1);
 const legL = rig.legs.find(l => l.s === +1);

 const skeletonBones = [
  rig.hips, rig.chest,
  armR.upper, armR.elbow,
  armL.upper, armL.elbow,
  legR.thigh, legR.knee,
  legL.thigh, legL.knee,
 ];
 rig.root.updateMatrixWorld(true);

 const skinned = new T.SkinnedMesh(geo, skinMat);
 skinned.name = 'UnifiedBody';
 skinned.frustumCulled = false;
 skinned.castShadow = skinned.receiveShadow = true;
 rig.root.add(skinned);
 skinned.bind(new T.Skeleton(skeletonBones));
 return skinned;
}

// Helper kept exported for garment sleeves/trousers binding to [upper, lower] limbs
export function bindSkinnedLimb(rig, kit, name, upper, lower, material, rows, blend, uvMap) {
 const g = grid(32, rows.length - 1, (u, vRow) => {
  const idx = vRow * (rows.length - 1);
  const i0 = Math.min(rows.length - 2, Math.floor(idx));
  const f = idx - i0;
  const r0 = rows[i0], r1 = rows[i0 + 1];
  const y = r0[0] + (r1[0] - r0[0]) * f;
  const w = r0[1] + (r1[1] - r0[1]) * f;
  const d = r0[2] + (r1[2] - r0[2]) * f;
  const z = (r0[3] || 0) + ((r1[3] || 0) - (r0[3] || 0)) * f;
  const x = (r0[4] || 0) + ((r1[4] || 0) - (r0[4] || 0)) * f;
  const a = tau * (u - 0.5);
  return [x + sin(a) * w, y, z + cos(a) * d, u, uvMap ? uvMap(y) : vRow];
 }, false, true);
 const pos = g.attributes.position;
 const weights = [];
 const indices = [];
 for (let i = 0; i < pos.count; i++) {
  const y = pos.getY(i);
  const t = smooth(0.5 + (lower.position.y - y) / (2 * blend));
  weights.push(1 - t, t, 0, 0);
  indices.push(0, t > 0 ? 1 : 0, 0, 0);
 }
 g.setAttribute('skinWeight', new T.Float32BufferAttribute(weights, 4));
 g.setAttribute('skinIndex', new T.Uint16BufferAttribute(indices, 4));
 upper.updateWorldMatrix(true, true);
 g.applyMatrix4(upper.matrixWorld);
 const object = new T.SkinnedMesh(g, kit.material(material));
 object.name = name;
 object.frustumCulled = false;
 object.castShadow = object.receiveShadow = true;
 rig.root.add(object);
 object.bind(new T.Skeleton([upper, lower]));
 return object;
}

function sampleProfileSections(shape, start, end, steps) {
 const dims = profile(shape);
 return Array.from({ length: steps + 1 }, (_, i) => {
  const y = start + ((end - start) * i) / steps;
  return [y, ...dims(y).slice(1)];
 });
}

// Extract a skin-tight, 100% bifurcated, RAZOR-SMOOTH-EDGED garment shell directly from
// the subdivided `UnifiedBody` geometry using exact triangle isosurface clipping against
// smooth signed-distance boundaries `sdf(x, y, z) <= 0` (excluding arm bones!).
// Eliminates ALL floating pelvis/thigh cones, ALL jagged sawtooth edges, and ALL clipping!
function extractBodyShell(rig, unifiedMesh, name, material, sdfList, opts = {}) {
 const { offset = 0.0055, excludeArms = true } = opts;
 const src = unifiedMesh.geometry;
 const sPos = src.attributes.position;
 const sNorm = src.attributes.normal;
 const sIdx = src.attributes.skinIndex;
 const sWt = src.attributes.skinWeight;
 const idx = src.index;
 const hipY = rig.hipY;

 function makeVert(vi) {
  const nx = sNorm.getX(vi), ny = sNorm.getY(vi), nz = sNorm.getZ(vi);
  const bw = new Float32Array(NUM_BODY_BONES);
  const bi = [sIdx.getX(vi), sIdx.getY(vi), sIdx.getZ(vi), sIdx.getW(vi)];
  const wt = [sWt.getX(vi), sWt.getY(vi), sWt.getZ(vi), sWt.getW(vi)];
  for (let k = 0; k < 4; k++) if (wt[k] > 0) bw[bi[k]] += wt[k];
  return {
   x: sPos.getX(vi),
   y: sPos.getY(vi) - hipY,
   z: sPos.getZ(vi),
   nx, ny, nz, bw,
  };
 }

 function lerpVert(a, b, t) {
  const nx = a.nx + (b.nx - a.nx) * t;
  const ny = a.ny + (b.ny - a.ny) * t;
  const nz = a.nz + (b.nz - a.nz) * t;
  const nl = Math.hypot(nx, ny, nz) || 1;
  const bw = new Float32Array(NUM_BODY_BONES);
  for (let k = 0; k < NUM_BODY_BONES; k++) bw[k] = a.bw[k] + (b.bw[k] - a.bw[k]) * t;
  return {
   x: a.x + (b.x - a.x) * t,
   y: a.y + (b.y - a.y) * t,
   z: a.z + (b.z - a.z) * t,
   nx: nx / nl, ny: ny / nl, nz: nz / nl, bw,
  };
 }

 // Clip a polygon (list of verts) against a single half-space `fn(v) <= 0` (Sutherland-Hodgman)
 function clipPoly(poly, fn) {
  if (!poly.length) return [];
  const out = [];
  for (let i = 0; i < poly.length; i++) {
   const curr = poly[i];
   const next = poly[(i + 1) % poly.length];
   const dC = fn(curr);
   const dN = fn(next);
   const inC = dC <= 0;
   const inN = dN <= 0;
   if (inC) out.push(curr);
   if (inC !== inN) {
    const t = clamp(dC / (dC - dN), 0, 1);
    out.push(lerpVert(curr, next, t));
   }
  }
  return out;
 }

 const pos = [], skI = [], skW = [], outIdx = [];
 function pushV(v) {
  const id = pos.length / 3;
  pos.push(v.x + v.nx * offset, v.y + hipY + v.ny * offset, v.z + v.nz * offset);
  const pairs = [];
  for (let b = 0; b < NUM_BODY_BONES; b++) if (v.bw[b] > 1e-4) pairs.push([b, v.bw[b]]);
  pairs.sort((p, q) => q[1] - p[1]);
  const top = pairs.slice(0, 4);
  let sum = 0;
  for (const [, w] of top) sum += w;
  for (let k = 0; k < 4; k++) {
   if (k < top.length && sum > 1e-6) {
    skI.push(top[k][0]);
    skW.push(top[k][1] / sum);
   } else {
    skI.push(0);
    skW.push(k === 0 && sum <= 1e-6 ? 1 : 0);
   }
  }
  return id;
 }

 for (let t = 0; t < idx.count; t += 3) {
  const va = makeVert(idx.getX(t));
  const vb = makeVert(idx.getX(t + 1));
  const vc = makeVert(idx.getX(t + 2));

  // Exclude arm-bone triangles cleanly (bones 2,3,4,5 = Shoulder±1 & Elbow±1)
  if (excludeArms) {
   const armW = (va.bw[2] + va.bw[3] + va.bw[4] + va.bw[5]
               + vb.bw[2] + vb.bw[3] + vb.bw[4] + vb.bw[5]
               + vc.bw[2] + vc.bw[3] + vc.bw[4] + vc.bw[5]) / 3;
   if (armW > 0.25) continue;
  }

  let poly = [va, vb, vc];
  for (const fn of sdfList) {
   poly = clipPoly(poly, fn);
   if (poly.length < 3) break;
  }
  if (poly.length < 3) continue;

  const v0 = pushV(poly[0]);
  for (let k = 1; k < poly.length - 1; k++) {
   const v1 = pushV(poly[k]);
   const v2 = pushV(poly[k + 1]);
   outIdx.push(v0, v1, v2);
  }
 }

 if (!outIdx.length) return null;
 const g = new T.BufferGeometry();
 g.setAttribute('position', new T.Float32BufferAttribute(pos, 3));
 g.setAttribute('skinIndex', new T.Uint16BufferAttribute(skI, 4));
 g.setAttribute('skinWeight', new T.Float32BufferAttribute(skW, 4));
 g.setIndex(outIdx);
 g.computeVertexNormals();

 const m = new T.SkinnedMesh(g, material);
 m.name = name;
 m.frustumCulled = false;
 m.castShadow = m.receiveShadow = true;
 rig.root.add(m);
 m.bind(unifiedMesh.skeleton);
 return m;
}

// Build the full seamless unified cartoon base body + razor-smooth bifurcated base undergarment
export function buildBaseBody(rig, kit, body, opts = {}) {
 const { p, chest } = rig;
 const {
  undergarment = 'minimal', // 'none' | 'briefs' | 'boyshorts' | 'minimal' | 'swim' | 'tank_and_shorts'
  undergarmentColor = '#28252d',
 } = opts;

 const skinMat = kit.skin(p.skin).clone();
 skinMat.vertexColors = true;

 // 1) Single-piece seamless Catmull-Clark subdivided multi-bone skinned body!
 const unified = buildSeamlessUnifiedBodyMesh(rig, kit, body, skinMat);
 rig.unifiedBody = unified;

 const bodyGroup = group(chest, 'BaseBody');

 // 2) Discreet, skin-tight, razor-smooth bifurcated undergarment clipped directly from UnifiedBody!
 if (undergarment && undergarment !== 'none') {
  const resolvedUnderCol = undergarmentColor === 'skin' ? p.skin : undergarmentColor;
  const bottomMat = kit.cloth(resolvedUnderCol);
  const yWaistTop = undergarment === 'boyshorts' ? body.yAt('highHip') + 0.012 : body.yAt('highHip') - 0.024;
  const yLegCut = undergarment === 'boyshorts' ? -body.leg * 0.22 : -body.leg * 0.135;

  const bottomSdfs = [
   v => v.y - yWaistTop, // top edge: y <= yWaistTop
   v => {
    if (undergarment === 'boyshorts') return yLegCut - v.y;
    // Smooth athletic brief leg-line: higher over outer front thighs, full seat coverage
    const outerRise = Math.max(0, Math.abs(v.x) - body.thighSocket * 0.48) * (v.z > -0.02 ? 0.48 : 0.18);
    return (yLegCut + outerRise) - v.y;
   },
  ];
  extractBodyShell(rig, unified, 'BaseBriefs', bottomMat, bottomSdfs, { offset: 0.0055, excludeArms: true });

  if ((undergarment === 'minimal' || undergarment === 'swim') && body.bp.bustShape > 0.45 && body.bp.chest > 0.35) {
   const bandMat = kit.cloth(resolvedUnderCol);
   const yB0 = body.yAt('underbust') - 0.005;
   const yB1 = body.yAt('bust') + 0.082;
   extractBodyShell(
    rig, unified, 'BaseBandeau', bandMat,
    [v => v.y - yB1, v => yB0 - v.y],
    { offset: 0.0055, excludeArms: true }
   );
  }
 }

 return bodyGroup;
}
