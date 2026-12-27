// Sasha's Patchwork Crinkle-Gauze Handkerchief Skirt (`fairy_grunge_asymmetric_skirt`)
// Deconstructed 90s/00s fairy-grunge bias-cut patchwork midi skirt with snug crinkled
// upper hip yoke, C2-smooth gravity-draped silhouette, dramatic asymmetric pointed
// handkerchief tails sweeping high to mid-thigh on the right and plunging to lower shin
// on the front-left, side-left, and back-right, 3D raised raw diagonal overlock seams,
// overlapping bias flutter wings, and alternating opaque crinkled cotton-gauze +
// semi-sheer open-knit mesh panels.

import * as T from '../../vendor/three.module.min.js';
import { clamp, sin, cos, PI, tau, group } from '../../mesh.mjs';
import { grid, smooth, tones } from '../../surface.mjs';
import { rng } from '../../design.mjs';
import { addSubtleFabricGrain } from '../materials.mjs';

// Wrap angular distance on periodic u in [0, 1)
function wrapDU(u, u0) {
 let d = (u - u0) % 1;
 if (d > 0.5) d -= 1;
 if (d < -0.5) d += 1;
 return d;
}

// Sharp-yet-organic handkerchief point lobe (pointed fairy tip, not a blunt sine wave)
function pointPeak(u, center, halfW, sharp = 1.24) {
 const d = Math.abs(wrapDU(u, center)) / halfW;
 if (d >= 2.7) return 0;
 return Math.exp(-Math.pow(d, sharp));
}

// Normalized physical skirt drop below waist at angle u, in [0.43 .. 1.00]
// u=0.50 Center Front, u=0.75 Char Left (+X), u=0.25 Char Right (-X), u=0/1 Center Back
// - High mid-thigh sweep on front-right / side-right (u ≈ 0.32..0.44)
// - Plunging long pointed fluttering tails at front-left (u ≈ 0.58), side-left (u ≈ 0.81),
//   back-right (u ≈ 0.14), and stepped back-left tip (u ≈ 0.96)
function hemLengthRatio(u) {
 const uu = ((u % 1) + 1) % 1;
 let r = 0.55;

 // Sweeping high up to mid-thigh on front-right / side-right (u ≈ 0.32..0.44)
 const thighCut = Math.exp(-Math.pow(Math.abs(wrapDU(uu, 0.375)) / 0.088, 1.85));
 r -= 0.130 * thighCut;

 // Sculpted valleys separating the fluttering handkerchief tails into distinct wings
 r -= 0.042 * Math.exp(-Math.pow(Math.abs(wrapDU(uu, 0.255)) / 0.056, 1.8));
 r -= 0.042 * Math.exp(-Math.pow(Math.abs(wrapDU(uu, 0.700)) / 0.058, 1.7));
 r -= 0.032 * Math.exp(-Math.pow(Math.abs(wrapDU(uu, 0.045)) / 0.055, 1.8));

 // Dramatic plunging handkerchief tails reaching mid-calf / lower shin
 const tailFrontLeft = 0.455 * pointPeak(uu, 0.582, 0.066, 1.18); // Longest dramatic front-left point
 const tailBackRight = 0.420 * pointPeak(uu, 0.142, 0.072, 1.22); // Long plunging back-right point
 const tailSideLeft  = 0.375 * pointPeak(uu, 0.810, 0.064, 1.22); // Cascading side-left point
 const tailBackLeft  = 0.255 * pointPeak(uu, 0.960, 0.056, 1.28); // Stepped back-left point

 // Subtle organic raw lettuce-hem flutter along edge
 const rawWave = 0.011 * sin(uu * tau * 14 + 0.4) + 0.007 * cos(uu * tau * 23 - 0.8);

 return clamp(r + tailFrontLeft + tailBackRight + tailSideLeft + tailBackLeft + rawWave, 0.42, 1.00);
}

// Shared diagonal patchwork seam curves in physical drop coordinate d in [0 .. 1]
// (d = 0 at waistband, d ≈ 0.27 at low hip, d = 1.0 at longest handkerchief tip).
// Used by BOTH 3D geometry (raised overlock ridges + flap anchors) AND 2D canvas painting!
function seamCurvesAt(u) {
 const a = tau * u;
 // Seam 1: Signature V-chevron / diagonal upper hip yoke seam
 // High on front-right (u≈0.39), sweeping diagonally down across center front into front-left (u≈0.63),
 // dipping to a crisp V-apex on right side hip (u≈0.24), climbing up toward upper back!
 const s1 = 0.215
  + 0.058 * sin(tau * (u - 0.46))
  + 0.036 * cos(tau * 2 * (u - 0.24))
  - 0.026 * Math.exp(-Math.pow(wrapDU(u, 0.39) / 0.09, 2))
  + 0.038 * Math.exp(-Math.pow(wrapDU(u, 0.24) / 0.07, 2));

 // Seam 2: Bold diagonal patchwork band across lower hip / upper thigh
 const s2 = s1 + 0.155 + 0.038 * sin(a - 1.0) + 0.020 * cos(a * 2 + 0.5);

 // Seam 3: Mid-thigh / knee sweeping diagonal insert seam dividing sheer mesh & crinkled gauze
 const s3 = s2 + 0.165 + 0.044 * cos(a - 2.2) - 0.020 * sin(a * 2 - 0.4);

 // Seam 4: Deep handkerchief tail tip patchwork splice
 const s4 = s3 + 0.165 + 0.034 * sin(a * 2 + 1.3);

 return [s1, s2, s3, s4];
}

// Oblique bias panel-splitting seams running diagonally through the patchwork tiers
function crossSeamDistances(u, d) {
 const c1 = wrapDU(u, 0.43 + (d - 0.20) * 0.28); // Front-right -> front-left tail gusset
 const c2 = wrapDU(u, 0.72 + (d - 0.22) * 0.24); // Left hip -> side-left tail gusset
 const c3 = wrapDU(u, 0.08 + (d - 0.20) * 0.26); // Back -> back-right tail gusset
 const c4 = wrapDU(u, 0.24 - (d - 0.28) * 0.22); // Right hip chevron spine
 return [c1, c2, c3, c4];
}

// Determine which patchwork fabric panel occupies physical coordinate (u, d)
// Upper hip & glute coverage zone stays 100% OPAQUE crinkled gauze; semi-sheer voile mesh
// & open-knit ladder gauze inserts appear across lower thigh, knee & cascading handkerchief tails!
function evaluatePatchwork(u, d) {
 const [s1, s2, s3, s4] = seamCurvesAt(u);
 const [c1, c2, c3, c4] = crossSeamDistances(u, d);

 const dSeamH = Math.min(
  Math.abs(d - s1),
  Math.abs(d - s2),
  Math.abs(d - s3),
  Math.abs(d - s4)
 );

 const belowYoke = d >= s1;
 const dSeamV = belowYoke
  ? Math.min(Math.abs(c1), Math.abs(c2), Math.abs(c3), Math.abs(c4)) * 0.85
  : 1.0;

 const seamDist = Math.min(dSeamH, dSeamV);

 // Upper hip yoke (above Seam 1): 100% opaque crinkled cotton gauze
 if (d < s1) {
  const yokeSide = wrapDU(u, 0.24) > 0 && wrapDU(u, 0.76) < 0 ? 0 : 1;
  return { kind: yokeSide === 0 ? 'crinkle_light' : 'crinkle_mid', seamDist, tier: 0 };
 }

 const tier = d < s2 ? 1 : (d < s3 ? 2 : (d < s4 ? 3 : 4));
 const uBias = ((u - (d - 0.22) * 0.26) % 1 + 1) % 1;
 const sector = uBias < 0.22 ? 0 : (uBias < 0.45 ? 1 : (uBias < 0.71 ? 2 : 3));

 // Modesty & anatomical authenticity: keep the entire pelvic/glute wrap (d < 0.355)
 // 100% opaque crinkled gauze in contrasting sage tones (no accidental sheer strip over briefs!).
 // Sheer voile mesh & delicate open-knit ladder panels kick in cleanly on the lower thigh,
 // knee, and plunging calf handkerchief tails — matching the reference model photo!
 if (d < 0.355) {
  const hipKinds = ['crinkle_deep', 'crinkle_light', 'crinkle_mid', 'crinkle_deep'];
  return { kind: hipKinds[(sector + tier) % 4], seamDist, tier, sector };
 }

 const table = [
  // tier 1 (lower diagonal thigh band)
  ['crinkle_deep', 'sheer_mesh',   'crinkle_mid',   'crinkle_light'],
  // tier 2 (mid-thigh / knee diagonal inserts — sheer voile + crinkled gauze contrast!)
  ['sheer_mesh',   'crinkle_deep', 'sheer_mesh',    'crinkle_light'],
  // tier 3 (calf tails — open-knit ladder gauze + crinkled gauze!)
  ['open_knit',    'crinkle_mid',  'crinkle_deep',  'open_knit'],
  // tier 4 (deepest handkerchief tips)
  ['crinkle_deep', 'open_knit',    'sheer_mesh',    'crinkle_mid'],
 ];

 const kind = table[tier - 1][sector];
 return { kind, seamDist, tier, sector };
}

// Smooth, C2-continuous bias-cut skirt surface anchored cleanly to the real body!
// Hugs waist -> high hip -> low hip smoothly, then hangs with natural gravity & subtle
// progressive bias flare (ZERO horizontal step/pinch at crotch, ZERO lampshade flare!).
function sampleBiasSkirtPoint(body, u, y, opts) {
 const { ease, flareX, flareZ } = opts;
 const a = tau * (u - 0.5);
 const sa = sin(a);
 const ca = cos(a);
 const yLowHip = body.yAt('lowHip');

 // Above low hip: hug the real anatomical waist/hip/glute contour cleanly
 if (y >= yLowHip) {
  const vNow = clamp((y - body.yCrotch) / (body.yNeckTop - body.yCrotch));
  const pt = body.torsoPoint(u, vNow, { ease, mode: 'cling', waistBridge: 0.06 });
  return { x: pt.x, y: pt.y, z: pt.z, a, sa, ca };
 }

 // Reference hip contour at lowHip (exact match at y = yLowHip -> guaranteed C1/C2 continuity!)
 const hipPt = body.torsoPoint(u, body.v.lowHip, { ease, mode: 'cling', waistBridge: 0.06 });

 // Normalized drop below lowHip (0 at lowHip -> ~0.5 at knee -> ~0.83 at lower shin)
 const drop = Math.max(0, (yLowHip - y) / Math.max(0.3, body.leg));

 // Silky-smooth progressive bias A-line fall (zero derivative at drop=0 -> zero hip kink!)
 const flareCurve = smooth(drop / 0.72) * (0.28 + 0.72 * drop);

 // Ensure thighs & knees always have generous clean clearance on curvy & plus-size builds
 const thighClearX = body.thighSocket + body.thighRadius * (1.06 + 0.10 * body.bp.thighs) + ease + 0.016;
 const thighClearZ = body.thighRadius * (1.14 + 0.10 * body.bp.thighs) + ease + 0.020;

 const baseRx = Math.max(Math.abs(hipPt.x), Math.abs(sa) * thighClearX * 0.96);
 const hipSignX = hipPt.x >= 0 ? 1 : -1;
 // Smoothly carry full hip contour downward into graceful bias-cut flare
 const x = (Math.abs(hipPt.x) < baseRx ? hipSignX * (Math.abs(hipPt.x) + (baseRx - Math.abs(hipPt.x)) * smooth(drop / 0.25)) : hipPt.x)
  + sa * flareX * flareCurve;

 // Gentle downward gravity plumb + subtle front/back stride room
 const zBackTarget = Math.min(hipPt.z, -thighClearZ);
 const zFrontTarget = Math.max(hipPt.z, thighClearZ);
 const zAnchor = ca >= 0
  ? hipPt.z + (zFrontTarget - hipPt.z) * smooth(drop / 0.30) * 0.45
  : hipPt.z + (zBackTarget - hipPt.z) * smooth(drop / 0.30) * 0.45;
 const z = zAnchor + ca * flareZ * flareCurve;

 return { x, y, z, a, sa, ca };
}

// Compute 3D radial offset for organic gravity-draped ruffle folds + crisp raised diagonal overlock seams
function skirtRadialMod(u, t, dropScale = 1.0) {
 const hLen = hemLengthRatio(u);
 const d = t * hLen;
 const [s1] = seamCurvesAt(u);

 // 1) Fluid gravity-draped vertical bias-cut folds growing gently below the hip yoke
 //    (kept restrained near the hips so the silhouette stays sleek & draped, not ballooned!)
 const drapeMask = smooth((d - 0.30) / 0.42);
 const hemFlutter = smooth((t - 0.52) / 0.48);
 const a = tau * (u - 0.5);

 const broadDrape = (
  0.022 * sin(a * 6 + d * 3.8)
  + 0.016 * cos(a * 9 - d * 4.6 + 0.7)
  + 0.010 * sin(a * 4 - d * 2.4)
 ) * drapeMask;

 // Lively organic lettuce-hem wave along the lower handkerchief points
 const tipRipple = (
  0.013 * sin(a * 16 + 0.5)
  + 0.007 * cos(a * 25 - 1.1)
 ) * hemFlutter * (0.50 + 0.50 * hLen);

 // Fine vertical micro-crinkle texture across the cloth
 const microCrinkle = 0.0018 * sin(a * 52 + sin(d * 18) * 1.4);

 // 2) Crisp 3D raised raw overlock / lettuce seam ridges along EVERY diagonal patchwork seam!
 const { seamDist } = evaluatePatchwork(u, d);
 const ridgeBell = Math.exp(-Math.pow(seamDist / 0.010, 2));
 const lettuceCurl = 0.82 + 0.24 * sin(u * tau * 64 + d * 28);
 const seamRidge = 0.0080 * ridgeBell * lettuceCurl * smooth((d - 0.04) / 0.06);

 // Extra crisp definition on the upper hip chevron seam (reads clearly even in Base Cloth mode!)
 const yokeRidge = 0.0042 * Math.exp(-Math.pow((d - s1) / 0.012, 2));

 return (broadDrape + tipRipple) * dropScale + microCrinkle + seamRidge + yokeRidge;
}

// Paint high-resolution (1536x1536) deconstructed fairy-grunge patchwork crinkle-gauze
// + semi-sheer open-knit mesh + exposed raw diagonal overlock stitching!
function paintPatchworkSkirt(ctx, w, h, paint, opts = {}) {
 const isFlap = Boolean(opts.isFlap);
 const r = rng(isFlap ? 409 : 271);

 const palette = {
  crinkle_light: [132, 145, 139], // #84918b washed light sage-eucalyptus
  crinkle_mid:   [110, 123, 117], // #6e7b75 signature dusty sage-grey
  crinkle_deep:  [92,  105, 99],  // #5c6963 deeper eucalyptus charcoal
  sheer_thread:  [106, 120, 114], // #6a7872 sheer voile gauze weave
  knit_yarn:     [115, 129, 123], // #73817b open-knit ladder yarn
  seam_dark:     [56,  66,  62],  // #38423e raw dark sage overlock thread
  seam_light:    [148, 161, 154], // #94a19a curled lettuce edge highlight
 };

 const img = ctx.createImageData(w, h);
 const data = img.data;

 const colPhase = new Float32Array(w);
 const colVar = new Float32Array(w);
 for (let x = 0; x < w; x++) {
  const u = x / w;
  colPhase[x] = sin(u * tau * 17) * 1.6 + cos(u * tau * 31) * 0.9;
  colVar[x] = 0.5 + 0.5 * sin(u * tau * 9 + 0.7);
 }

 for (let y = 0; y < h; y++) {
  const vRow = 1 - y / (h - 1);
  const t = 1 - vRow;

  for (let x = 0; x < w; x++) {
   const u = x / w;
   const hLen = isFlap ? 0.56 : hemLengthRatio(u);
   const d = isFlap ? (0.24 + t * 0.54) : (t * hLen);

   const pw = isFlap
    ? {
       kind: (t < 0.36 ? 'crinkle_light' : (t < 0.70 ? 'crinkle_deep' : (sin(u * tau * 2.5 + t * 3.5) > 0.25 ? 'open_knit' : 'crinkle_mid'))),
       seamDist: Math.min(Math.abs(t - 0.36), Math.abs(t - 0.70)) * 0.55,
      }
    : evaluatePatchwork(u, d);

   const uPhys = u;
   const dPhys = d;

   // Fine organic vertical crinkled cotton-gauze pleats (wavy vertical ribs + soft wash)
   const crinkleWave = sin(uPhys * tau * 116 + sin(dPhys * 28 + colPhase[x]) * 2.1);
   const crinkleFine = sin(uPhys * tau * 248 + cos(dPhys * 56) * 1.3);
   const washMottle = sin(uPhys * tau * 7 + dPhys * 11) * cos(uPhys * tau * 11 - dPhys * 9);
   const slub = ((x * 37 + y * 91) ^ (x * 13 - y * 29)) & 255;
   const grain = (slub / 255 - 0.5) * 13;

   let R, G, B, A = 255;

   if (pw.kind === 'sheer_mesh') {
    // Semi-sheer open-weave voile / gauze mesh: fine cross-hatched threads with soft translucency
    const warp = Math.abs(sin((uPhys * 210 + dPhys * 38) * PI));
    const weft = Math.abs(sin((dPhys * 190 - uPhys * 34) * PI));
    const ribBand = 0.5 + 0.5 * sin(dPhys * 68 + uPhys * 18);
    const thread = Math.max(Math.pow(warp, 3.0), Math.pow(weft, 3.2));
    const base = palette.sheer_thread;
    const shade = (thread - 0.5) * 24 + (ribBand - 0.5) * 13 + washMottle * 7 + grain * 0.65;
    R = base[0] + shade;
    G = base[1] + shade;
    B = base[2] + shade;
    // Soft translucent sage voile (leg & light peek gently through!)
    A = Math.round(255 * clamp(0.38 + 0.44 * thread + 0.08 * ribBand, 0.34, 0.88));
   } else if (pw.kind === 'open_knit') {
    // Delicate fairy-grunge open-knit ladder / grid crochet-gauze (fine vertical knit columns
    // bridged by horizontal ladder bars — matching the see-through lower tail in reference!)
    const colWave = (uPhys * 114 + sin(dPhys * 14) * 0.38) % 1;
    const colDist = Math.abs((colWave + 1) % 1 - 0.5) * 2;
    const rowWave = (dPhys * 144 + sin(uPhys * 28) * 0.25) % 1;
    const rowDist = Math.abs((rowWave + 1) % 1 - 0.5) * 2;

    const isCol = smooth((0.52 - colDist) / 0.18);
    const isRung = smooth((0.40 - rowDist) / 0.16) * (0.78 + 0.22 * sin(uPhys * 260));
    const yarnMask = Math.max(isCol, isRung * 0.90);
    const yarnTwist = sin(dPhys * 360 + uPhys * 180) * 9;

    const base = palette.knit_yarn;
    const shade = (isCol - 0.4) * 20 + yarnTwist * yarnMask + washMottle * 7 + grain * 0.65;
    R = base[0] + shade;
    G = base[1] + shade;
    B = base[2] + shade;
    // Crisp open-knit ladder pores (tiny transparent windows between delicate sage knit ribs!)
    A = Math.round(255 * clamp(0.02 + 0.94 * yarnMask, 0.01, 0.97));
   } else {
    // Opaque crinkled cotton-gauze panels (crinkle_light / crinkle_mid / crinkle_deep)
    const base = palette[pw.kind] || palette.crinkle_mid;
    const pleatShade = crinkleWave * 13.5 + crinkleFine * 5.5 + washMottle * 9 + (colVar[x] - 0.5) * 6 + grain * 0.6;
    const edgeFade = smooth((0.16 - vRow) / 0.16) * 7;
    R = base[0] + pleatShade + edgeFade * 0.7;
    G = base[1] + pleatShade + edgeFade * 0.8;
    B = base[2] + pleatShade + edgeFade * 0.75;
    A = 255;
   }

   // Subtle tension gather shadows radiating slightly away from diagonal patchwork seams
   if (pw.seamDist < 0.034) {
    const nearT = 1 - pw.seamDist / 0.034;
    const pucker = sin(uPhys * tau * 98 + dPhys * 72) * 10 * nearT;
    const shadowDip = -21 * Math.pow(nearT, 1.8);
    R += shadowDip + pucker;
    G += shadowDip + pucker;
    B += shadowDip + pucker;
    if (pw.seamDist < 0.014) {
     A = Math.max(A, Math.round(255 * clamp(0.72 + (1 - pw.seamDist / 0.014) * 0.28, 0, 1)));
    }
   }

   // Exposed raw diagonal overlock / merrow lettuce stitching right on the seam line!
   if (pw.seamDist < 0.0082) {
    const core = 1 - pw.seamDist / 0.0082;
    const stitchTick = 0.5 + 0.5 * sin((uPhys * 360 + dPhys * 320) * PI);
    const sr = palette.seam_dark[0] * (1 - 0.36 * stitchTick) + palette.seam_light[0] * (0.36 * stitchTick);
    const sg = palette.seam_dark[1] * (1 - 0.36 * stitchTick) + palette.seam_light[1] * (0.36 * stitchTick);
    const sb = palette.seam_dark[2] * (1 - 0.36 * stitchTick) + palette.seam_light[2] * (0.36 * stitchTick);
    const blend = smooth(core * 1.15);
    R = R * (1 - blend) + sr * blend;
    G = G * (1 - blend) + sg * blend;
    B = B * (1 - blend) + sb * blend;
    A = Math.max(A, Math.round(255 * clamp(0.88 + 0.12 * blend, 0, 1)));
   }

   // Raw curled lettuce-edge merrow stitch along the bottom handkerchief hem (vRow near 0)
   if (vRow < 0.022) {
    const hemT = 1 - vRow / 0.022;
    const merrow = 0.5 + 0.5 * sin(uPhys * tau * 290);
    const hr = palette.seam_dark[0] * 0.72 + palette.seam_light[0] * 0.28 * merrow;
    const hg = palette.seam_dark[1] * 0.72 + palette.seam_light[1] * 0.28 * merrow;
    const hb = palette.seam_dark[2] * 0.72 + palette.seam_light[2] * 0.28 * merrow;
    const blend = smooth(hemT * 1.25);
    R = R * (1 - blend) + hr * blend;
    G = G * (1 - blend) + hg * blend;
    B = B * (1 - blend) + hb * blend;
    A = vRow < 0.004 ? Math.round(A * clamp(vRow / 0.004, 0.75, 1)) : Math.max(A, 238);
   }

   // Subtle top waistband shadow crease right at vRow near 1
   if (!isFlap && vRow > 0.96) {
    const topSh = smooth((vRow - 0.96) / 0.04) * 17;
    R -= topSh;
    G -= topSh;
    B -= topSh;
   }

   const idx = (y * w + x) * 4;
   data[idx]     = clamp(Math.round(R), 0, 255);
   data[idx + 1] = clamp(Math.round(G), 0, 255);
   data[idx + 2] = clamp(Math.round(B), 0, 255);
   data[idx + 3] = clamp(A, 0, 255);
  }
 }

 ctx.putImageData(img, 0, 0);

 // Delicate hand-overlocked loose thread wisps along main diagonal seams
 ctx.save();
 ctx.lineWidth = 1.5;
 for (let i = 0; i < 380; i++) {
  const u = r();
  const seams = seamCurvesAt(u);
  const sD = seams[Math.floor(r() * seams.length)];
  const hLen = isFlap ? 0.56 : hemLengthRatio(u);
  const vRow = isFlap ? (1 - (sD - 0.24) / 0.54) : (1 - sD / hLen);
  if (vRow <= 0.03 || vRow >= 0.96) continue;
  const px = u * w;
  const py = (1 - vRow) * h;
  const ang = (r() - 0.5) * 1.6;
  const len = 4 + r() * 7;
  ctx.strokeStyle = r() < 0.5 ? 'rgba(54, 64, 60, 0.42)' : 'rgba(154, 168, 160, 0.38)';
  ctx.beginPath();
  ctx.moveTo(px, py);
  ctx.lineTo(px + Math.cos(ang) * len, py + Math.sin(ang) * len);
  ctx.stroke();
 }
 ctx.restore();
}

// Paint soft folded stretch crinkled waistband texture
function paintWaistband(ctx, w, h) {
 ctx.fillStyle = '#6f7c76';
 ctx.fillRect(0, 0, w, h);

 for (let x = 0; x < w; x++) {
  const u = x / w;
  const pleat = sin(u * tau * 88) * 0.5 + 0.5;
  const fine = sin(u * tau * 176 + 1.1) * 0.5 + 0.5;
  const v = Math.round(101 + pleat * 22 + fine * 8);
  ctx.fillStyle = `rgb(${v - 6}, ${v + 5}, ${v + 1})`;
  ctx.fillRect(x, 0, 1, h);
 }

 const grad = ctx.createLinearGradient(0, 0, 0, h);
 grad.addColorStop(0.00, 'rgba(38, 45, 42, 0.24)');
 grad.addColorStop(0.24, 'rgba(225, 236, 230, 0.14)');
 grad.addColorStop(0.75, 'rgba(0, 0, 0, 0.00)');
 grad.addColorStop(1.00, 'rgba(34, 41, 38, 0.34)');
 ctx.fillStyle = grad;
 ctx.fillRect(0, 0, w, h);

 ctx.strokeStyle = 'rgba(54, 64, 60, 0.52)';
 ctx.lineWidth = Math.max(1.5, h * 0.014);
 ctx.setLineDash([7, 4]);
 ctx.beginPath();
 ctx.moveTo(0, h * 0.82);
 ctx.lineTo(w, h * 0.82);
 ctx.stroke();
 ctx.setLineDash([]);

 addSubtleFabricGrain(ctx, w, h, 0.055, 83);
}

// Build an overlapping bias-cut asymmetric flutter wing stitched seamlessly into Seam 1
// that floats smoothly outward with independent organic ruffle drape & matching leg morphs!
function buildBiasFlutterWing(ctx, opts) {
 const { body, kit, rig, fit } = ctx;
 const {
  parent,
  name,
  material,
  uStart,
  uEnd,
  tipU,
  tipDropRatio,
  yTop,
  yMinBottom,
  ease,
  flareX,
  flareZ,
  wavePhase = 0,
 } = opts;

 const cols = 40;
 const rows = 32;
 const spanU = uEnd - uStart;
 const fullDrop = yTop - yMinBottom;

 const g = grid(cols, rows, (uLocal, vRow) => {
  const u = ((uStart + uLocal * spanU) % 1 + 1) % 1;
  const t = 1 - vRow;

  // Taper cleanly to zero at left/right seam attachment corners, peaking sharply at tipU
  const edgeFade = smooth(uLocal / 0.24) * smooth((1 - uLocal) / 0.24);
  const tipFocus = Math.exp(-Math.pow(Math.abs(wrapDU(u, tipU)) / (Math.abs(spanU) * 0.40), 1.25));

  // Anchor top edge flush along Seam 1
  const [s1] = seamCurvesAt(u);
  const wingTopY = yTop - s1 * fullDrop;
  const wingLen = fullDrop * (0.04 + Math.max(0.05, tipDropRatio - s1) * (0.24 * edgeFade + 0.76 * tipFocus * edgeFade));
  const wingBotY = wingTopY - wingLen;

  const yNow = wingTopY - (wingTopY - wingBotY) * t;
  const mainBotY = yTop - hemLengthRatio(u) * fullDrop;
  const tMain = clamp((yTop - yNow) / Math.max(0.08, yTop - mainBotY), 0, 1);

  const pt = sampleBiasSkirtPoint(body, u, yNow, { ease, flareX, flareZ });
  const baseMod = skirtRadialMod(u, tMain, 1.0);

  // Flush at seam anchor (t=0 -> +0.002), then lifting gracefully outward toward the fluttering tip!
  const liftRamp = Math.pow(smooth(t / 0.80), 1.35) * edgeFade;
  const liftOut = 0.0025 + 0.025 * liftRamp
   + 0.014 * sin(uLocal * PI * 4.0 + t * 3.6 + wavePhase) * smooth((t - 0.30) / 0.70) * edgeFade;

  const rTotal = baseMod + liftOut;
  const x = pt.x + pt.sa * rTotal;
  const z = pt.z + pt.ca * rTotal;
  return [x, yNow, z, uLocal, vRow];
 }, false, false);

 if (material.vertexColors) {
  tones(g, (_, __, ___, idx) => {
   const j = Math.floor(idx / (cols + 1));
   const vRow = j / rows;
   const k = clamp(0.92 + 0.08 * vRow - 0.07 * smooth((0.16 - vRow) / 0.16), 0.80, 1.0);
   return [k, k, k];
  });
 }

 fit.addSkirtLegMorphs(g, body.yAt('highHip'));
 const mesh = kit.mesh(parent || rig.hips, g, material);
 mesh.name = name;
 fit.registerSkirtMesh(rig, mesh);
 return mesh;
}

export default {
 id: 'fairy_grunge_asymmetric_skirt',
 title: "Sasha's Patchwork Crinkle-Gauze Handkerchief Skirt",
 slot: 'bottom',
 subcultureEra: '90s / 00s Fairy Grunge',
 materialSummary: 'Washed sage-grey crinkled cotton gauze, semi-sheer open-knit mesh inserts & raw diagonal overlock seams',
 fitProfile: {
  mode: 'cling',
  summary: 'Snug bias-cut hip yoke cascading into dramatic uneven pointed handkerchief tails & layered flutter drape',
 },
 showcaseBodies: ['petite_slim', 'curvy_hourglass', 'plus_soft'],
 companionTopVBottom: 0.42,
 undergarment: 'briefs',
 undergarmentColor: '#2c302e',
 showcaseBackYaw: 152,

 zones: {
  primary: {
   label: 'Patchwork Crinkle-Gauze & Sheer Mesh Skirt',
   defaultMaterial: 'crinkle_gauze',
   baseMaterial: 'crinkle_gauze',
  },
  secondary: {
   label: 'Overlapping Asymmetric Bias Flutter Wings',
   defaultMaterial: 'crinkle_gauze',
   baseMaterial: 'crinkle_gauze',
  },
  trim: {
   label: 'Folded Soft Stretch Waistband',
   defaultMaterial: 'crinkle_gauze',
   baseMaterial: 'cotton_jersey',
  },
 },

 anchors: {
  patchworkPanels: {
   zone: 'primary',
   type: 'pattern',
   uvBox: [0.22, 0.16, 0.78, 0.72],
   label: 'Patchwork Gauze & Mesh',
  },
  diagonalSeams: {
   zone: 'primary',
   type: 'stripes',
   vRange: [0.56, 0.76],
   uRange: [0.16, 0.84],
   label: 'Diagonal Overlock Seams',
  },
  handkerchiefHem: {
   zone: 'primary',
   type: 'trim_guide',
   vRange: [0.02, 0.15],
   uRange: [0.24, 0.76],
   label: 'Handkerchief Hem',
  },
  waistband: {
   zone: 'trim',
   type: 'trim_guide',
   vRange: [0.12, 0.88],
   uRange: [0.28, 0.72],
   label: 'Stretch Waistband',
  },
 },

 referencePaint: {
  colors: {
   primary: '#6b7772',
   secondary: '#5f6b66',
   trim: '#6f7c76',
  },
  materials: {
   primary: 'crinkle_gauze',
   secondary: 'crinkle_gauze',
   trim: 'crinkle_gauze',
  },
  paintZone(zoneName, ctx, w, h, paint) {
   if (zoneName === 'primary') {
    paintPatchworkSkirt(ctx, w, h, paint, { isFlap: false });
    return true;
   }
   if (zoneName === 'secondary') {
    paintPatchworkSkirt(ctx, w, h, paint, { isFlap: true });
    return true;
   }
   if (zoneName === 'trim') {
    paintWaistband(ctx, w, h);
    return true;
   }
   return false;
  },
 },

 build(ctx) {
  const { body, kit, rig, fit, renderMode } = ctx;
  const isPainted = renderMode === 'painted';

  const skirtGroup = group(rig.hips, 'FairyGrungeAsymmetricSkirt');

  // Anatomical vertical anchors derived strictly from live character body
  const vWaistTop = 0.418;
  const vWaistBot = 0.366;
  const ySkirtTop = body.yAt(vWaistBot + 0.010);

  // Full vertical drop range:
  // Longest handkerchief tails reach lower shin (~84% down the leg),
  // while the high mid-thigh cutout reveals thigh & knee cleanly while covering briefs!
  const yMinBottom = body.yAt('lowHip') - body.leg * 0.84;
  const fullDrop = ySkirtTop - yMinBottom;

  const mainMat = ctx.zoneMaterial('primary', {
   uvWidth: 1536,
   uvHeight: 1536,
   vertexColors: true,
   side: T.DoubleSide,
   wrapS: T.RepeatWrapping,
   wrapT: T.ClampToEdgeWrapping,
   extra: isPainted
    ? { transparent: true, alphaTest: 0.06, depthWrite: true, bumpScale: 0.022 }
    : { bumpScale: 0.018 },
  });

  const wingMat = ctx.zoneMaterial('secondary', {
   uvWidth: 768,
   uvHeight: 768,
   vertexColors: true,
   side: T.DoubleSide,
   wrapS: T.ClampToEdgeWrapping,
   wrapT: T.ClampToEdgeWrapping,
   extra: isPainted
    ? { transparent: true, alphaTest: 0.06, depthWrite: true, bumpScale: 0.022 }
    : { bumpScale: 0.018 },
  });

  const waistMat = ctx.zoneMaterial('trim', {
   uvWidth: 1024,
   uvHeight: 256,
   vertexColors: true,
   side: T.DoubleSide,
   wrapS: T.RepeatWrapping,
   wrapT: T.ClampToEdgeWrapping,
   extra: { bumpScale: 0.014 },
  });

  // 1) Main Sculpted C2-Smooth Asymmetric Handkerchief Skirt Shell
  //    Sleek bias-cut hip curve cascading smoothly into dramatic uneven pointed tails!
  const ease = 0.020;
  const flareX = 0.135;
  const flareZ = 0.150;
  const cols = 128;
  const rows = 68;

  const mainGeo = grid(cols, rows, (u, vRow) => {
   // vRow=0 at bottom handkerchief hem, vRow=1 at top waist join
   const t = 1 - vRow;
   const localBottom = ySkirtTop - hemLengthRatio(u) * fullDrop;
   const y = ySkirtTop + (localBottom - ySkirtTop) * t;
   const pt = sampleBiasSkirtPoint(body, u, y, { ease, flareX, flareZ });
   const rOff = skirtRadialMod(u, t, 1.0);
   return [pt.x + pt.sa * rOff, pt.y, pt.z + pt.ca * rOff, u, vRow];
  }, false, true);

  if (mainMat.vertexColors) {
   tones(mainGeo, (_, __, ___, idx) => {
    const j = Math.floor(idx / (cols + 1));
    const vRow = j / rows;
    const hemAO = 0.10 * smooth((0.10 - vRow) / 0.10);
    const waistAO = 0.07 * smooth((vRow - 0.93) / 0.07);
    const k = clamp(1 - hemAO - waistAO, 0.78, 1);
    return [k, k, k];
   });
  }

  fit.addSkirtLegMorphs(mainGeo, body.yAt('highHip'));
  const mainSkirt = kit.mesh(skirtGroup, mainGeo, mainMat);
  mainSkirt.name = 'AsymmetricHandkerchiefShell';
  fit.registerSkirtMesh(rig, mainSkirt);

  // 2) Overlapping Secondary Bias-Cut Asymmetric Flutter Wings (true layered fairy-grunge depth!)
  const frontWing = buildBiasFlutterWing(ctx, {
   parent: skirtGroup,
   name: 'FrontLeftFlutterWing',
   material: wingMat,
   uStart: 0.455,
   uEnd: 0.665,
   tipU: 0.568,
   tipDropRatio: 0.88,
   yTop: ySkirtTop,
   yMinBottom,
   ease,
   flareX,
   flareZ,
   wavePhase: 0.9,
  });

  const backWing = buildBiasFlutterWing(ctx, {
   parent: skirtGroup,
   name: 'BackRightFlutterWing',
   material: wingMat,
   uStart: 0.045,
   uEnd: 0.245,
   tipU: 0.145,
   tipDropRatio: 0.85,
   yTop: ySkirtTop,
   yMinBottom,
   ease,
   flareX,
   flareZ,
   wavePhase: 2.4,
  });

  // 3) Clean Folded Soft Stretch Crinkle-Gauze Waistband (sits smoothly at mid/high waist)
  const wbGeo = grid(84, 14, (u, t) => {
   const v = vWaistBot + (vWaistTop - vWaistBot) * t;
   const cushion = 0.0055 * sin(t * PI);
   const gather = 0.0016 * sin(u * tau * 48) * sin(t * PI);
   const pt = body.torsoPoint(u, v, {
    ease: ease + 0.003 + cushion + gather,
    mode: 'cling',
    waistBridge: 0.05,
   });
   return [pt.x, pt.y, pt.z, u, t];
  }, false, true);

  if (waistMat.vertexColors) {
   tones(wbGeo, (_, __, ___, idx) => {
    const j = Math.floor(idx / 85);
    const t = j / 14;
    const k = 0.92 + 0.08 * sin(t * PI);
    return [k, k, k];
   });
  }
  const waistband = kit.mesh(skirtGroup, wbGeo, waistMat);
  waistband.name = 'SoftStretchWaistband';

  return { skirtGroup, mainSkirt, frontWing, backWing, waistband };
 },
};
