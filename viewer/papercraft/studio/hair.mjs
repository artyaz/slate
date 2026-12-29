import * as T from './vendor/three.module.min.js';
import { sin, cos, sqrt, PI, tau, clamp } from './mesh.mjs';
import { bell, tint, smooth, tones } from './surface.mjs';
import {
 makeRng,
 noise3,
 curlNoise3,
 zWave,
 wrapAngle,
 resolveHairParams,
 createSkullField,
 GroomBuffer,
 computeGuideFrames,
 buildChildStrandPts,
} from './hair_math.mjs';

function hexToRgb01(hex) {
 const c = new T.Color(hex);
 return [c.r, c.g, c.b];
}

function blendRgb(a, b, t) {
 const k = clamp(t, 0, 1);
 return [
  clamp(a[0] + (b[0] - a[0]) * k, 0.012, 1),
  clamp(a[1] + (b[1] - a[1]) * k, 0.012, 1),
  clamp(a[2] + (b[2] - a[2]) * k, 0.012, 1),
 ];
}

function lockColor(baseRgb, rand, depthShift = 0) {
 const lum = 0.90 + 0.20 * rand() + depthShift;
 const warm = (rand() - 0.48) * 0.06;
 return [
  clamp(baseRgb[0] * lum + warm * 0.035, 0.015, 1),
  clamp(baseRgb[1] * lum + warm * 0.018, 0.015, 1),
  clamp(baseRgb[2] * lum - warm * 0.015, 0.015, 1),
 ];
}

// Non-plastic keratin hair material calibrated for film-scale readability:
// matte-to-silk roughness, zero clearcoat, warm soft sheen that catches key & moonlight rims cleanly.
function createRealHairMaterial(p, cfg) {
 const { curlSpec, shine } = cfg;
 if (cfg.hairBase === 'tapered_crop' && curlSpec.family === 4) {
  // Tight 4A-4C short coils: velvet-matte keratin with restrained warm sheen (no glittery rim sparks)
  // and front-facing solid cluster/cap geometry.
  const roughness = clamp(0.90 - 0.05 * shine, 0.84, 0.94);
  const spec = clamp(0.032 + 0.022 * shine, 0.03, 0.06);
  const sheen = clamp(0.18 + 0.08 * shine, 0.16, 0.27);
  const sheenColor = new T.Color(tint(p.hair, '#ffebd6', 0.16));
  return new T.MeshPhysicalMaterial({
   color: 0xffffff,
   vertexColors: true,
   roughness,
   metalness: 0.0,
   specularIntensity: spec,
   sheen,
   sheenRoughness: 0.90,
   sheenColor,
   clearcoat: 0.0,
   side: T.FrontSide,
  });
 }

 const roughness = clamp(curlSpec.roughness - 0.10 * shine, 0.48, 0.90);
 const spec = clamp(curlSpec.spec * (0.82 + 0.36 * shine), 0.05, 0.22);
 const sheen = clamp(curlSpec.sheen * (0.88 + 0.32 * shine), 0.22, 0.54);
 const sheenColor = new T.Color(tint(p.hair, '#ffebd6', 0.48));

 return new T.MeshPhysicalMaterial({
  color: 0xffffff,
  vertexColors: true,
  roughness,
  metalness: 0.0,
  specularIntensity: spec,
  sheen,
  sheenRoughness: clamp(0.60 + 0.26 * curlSpec.intensity, 0.54, 0.90),
  sheenColor,
  clearcoat: 0.0,
  side: T.DoubleSide,
 });
}

// Natural skull-hugging-to-gravity-plumb guide trajectory
function traceNaturalDrape(skull, root, opts) {
 const {
  steps = 12,
  targetTipY = -0.85,
  minDrop = 0.18,
  lift = 0.045,
  partAz = 0,
  partStrength = 0.58,
  sweep = 0,
  clearance = 0.018,
  tuckIn = 0.04,
  spreadOut = 0.0,
  protectFace = true,
  curlShrink = 0,
  rand = makeRng(11),
 } = opts;

 const y0 = root.y;
 const rawDrop = Math.max(minDrop, y0 - targetTipY);
 const effDrop = Math.max(minDrop, rawDrop * (1 - 0.30 * curlShrink));
 const yEnd = y0 - effDrop;

 const dPart = wrapAngle(root.az - partAz);
 const sideSign = dPart >= 0 ? 1 : -1;
 const frontFactor = smooth((cos(root.az) + 0.15) / 0.85);
 let azHang = root.az;

 // Only apply parting push on front & top-front crown (never split the back of the head)
 const nearPart = bell(dPart / 0.52);
 const partWeight = smooth((cos(root.az) + 0.32) / 0.72);
 azHang += sideSign * partStrength * partWeight * (0.18 + 0.36 * nearPart) * smooth((y0 - 0.25) / 0.50);

 if (protectFace && frontFactor > 0.15) {
  const minClearAz = 1.00 + 0.16 * rand();
  const absHang = Math.abs(wrapAngle(azHang));
  if (absHang < minClearAz) {
   const dir = Math.abs(dPart) > 0.02 ? sideSign : (root.az >= 0 ? 1 : -1);
   azHang = azHang + wrapAngle(dir * minClearAz - azHang) * (0.72 + 0.22 * frontFactor);
  }
 }
 azHang = wrapAngle(azHang + sweep * 0.24 * frontFactor);

 const yEq = clamp(Math.min(y0 - 0.05, 0.06), -0.35, 0.22);
 const sEq = skull.surface(yEq, azHang);
 const eqCushion = clearance + lift * 0.72;
 const eqX = sEq.x + sEq.nx * eqCushion;
 const eqZ = sEq.z + sEq.nz * eqCushion;

 const pts = new Array(steps + 1);
 const crownBoost = smooth((y0 - 0.40) / 0.38);
 const archH = lift * 0.52 * crownBoost;

 for (let i = 0; i <= steps; i++) {
  const t = i / steps;
  const u = Math.pow(t, 1.08);
  const y = y0 + (yEnd - y0) * u + archH * sin(Math.min(1, t * 2.6) * PI) * (1 - t);

  if (i === 0) {
   pts[0] = [root.x + root.nx * 0.003, root.y + root.ny * 0.003, root.z + root.nz * 0.003];
   continue;
  }

  let x, z;
  if (y >= yEq) {
   const azT = wrapAngle(root.az + wrapAngle(azHang - root.az) * smooth(t / 0.45));
   const s = skull.surface(clamp(y, -0.66, 0.804), azT);
   const env = smooth(t / 0.16);
   const rad = 0.010 + (clearance + lift * (0.45 + 0.55 * sin(Math.min(1, t * 1.4) * PI * 0.65))) * env;
   x = s.x + s.nx * rad;
   z = s.z + s.nz * rad;
  } else {
   const dropBelow = clamp((yEq - y) / Math.max(0.25, yEq - yEnd), 0, 1);
   const sLocal = skull.surface(clamp(y, -0.66, 0.804), azHang);
   const flare = 1 - tuckIn * sin(dropBelow * PI * 0.85) + spreadOut * dropBelow * dropBelow;
   const [cnX, , cnZ] = curlNoise3(eqX * 2.0, y * 2.0, eqZ * 2.0);
   const sway = 0.020 * dropBelow;
   x = eqX * flare + cnX * sway + sweep * 0.05 * dropBelow;
   z = eqZ * flare + cnZ * sway - 0.024 * dropBelow * (1 - frontFactor);
   if (y > -0.66) {
    const minX = sLocal.x + sLocal.nx * clearance;
    const minZ = sLocal.z + sLocal.nz * clearance;
    if (Math.hypot(x, z) < Math.hypot(minX, minZ)) {
     x = minX; z = minZ;
    }
   }
  }
  pts[i] = skull.projectOutside([x, y, z], clearance * 0.88, protectFace);
 }
 return pts;
}

// Sculpted chunky 3D coil / spiral tuft cluster (3-vert arched ribbon) for readable Type 3C/4A-4C silhouettes.
function addCoilTuft(groom, origin, dir, opts, baseRgb, rand) {
 const {
  length = 0.14,
  coilR = 0.024,
  turns = 2.2,
  zigzag = 0.78,
  steps = 7,
  rootWidth = 0.026,
  midWidth = 0.024,
  tipWidth = 0.005,
  archHeight = 0.009,
  depthShift = 0,
  followAmp = 0.05,
 } = opts;

 let [nx, ny, nz] = dir;
 const nl = Math.hypot(nx, ny, nz) || 1;
 nx /= nl; ny /= nl; nz /= nl;
 const ref = Math.abs(ny) < 0.85 ? [0, 1, 0] : [1, 0, 0];
 let ux = ref[1] * nz - ref[2] * ny, uy = ref[2] * nx - ref[0] * nz, uz = ref[0] * ny - ref[1] * nx;
 const ul = Math.hypot(ux, uy, uz) || 1;
 ux /= ul; uy /= ul; uz /= ul;
 const vx = ny * uz - nz * uy, vy = nz * ux - nx * uz, vz = nx * uy - ny * ux;

 const ph0 = rand() * tau;
 const tiltA = rand() * tau;
 const tiltAmt = (0.14 + 0.22 * rand()) * length;
 const pts = new Array(steps + 1);
 const ox = origin[0], oy = origin[1], oz = origin[2];

 for (let i = 0; i <= steps; i++) {
  const t = i / steps;
  const h = length * (t * (1.10 - 0.14 * t));
  const ang = ph0 + tau * turns * t;
  const rEnv = i === 0 ? 0.12 : (0.55 + 0.50 * sin(t * PI * 0.86));
  const r = coilR * rEnv;
  const c1 = (1 - zigzag * 0.52) * cos(ang) + zigzag * 0.64 * zWave(ang);
  const c2 = (1 - zigzag * 0.52) * sin(ang) + zigzag * 0.64 * zWave(ang + PI * 0.5);
  const du = r * c1 + tiltAmt * t * cos(tiltA);
  const dv = r * c2 + tiltAmt * t * sin(tiltA);
  pts[i] = [
   ox + nx * h + ux * du + vx * dv,
   oy + ny * h + uy * du + vy * dv,
   oz + nz * h + uz * du + vz * dv,
  ];
 }

 groom.addRibbonLock(pts, [ux, uy, uz], {
  rootWidth,
  midWidth,
  tipWidth,
  archHeight,
  rgb: lockColor(baseRgb, rand, depthShift),
  rootDark: 0.52,
  tipWarm: 1.09,
  edgeDark: 0.80,
  followAmp,
  followStart: 0.16,
  uSeed: rand(),
 });
}

// Helper: shared part-aware sculpted base cap for draped_flow and layered_fringe
function addPartedCrownCap(groom, skull, baseRgb, cfg) {
 const { volume, part, partStyle, curlSpec, seed } = cfg;
 const partAz = partStyle === 'center' ? 0 : (part - 0.5) * 1.08;
 const enforcePart = partStyle !== 'none';
 const capThick = 0.018 + 0.030 * volume + 0.014 * curlSpec.volumeBoost;
 const waveAmt = curlSpec.family >= 2 ? 0.008 + 0.006 * curlSpec.intensity : 0.003;

 groom.addSculptedCap(skull, {
  uSegs: 56,
  vSegs: 22,
  hlMode: 'natural',
  minY: -0.45,
  maxY: 0.804,
  offsetFn: (s, az, v) => {
   const edge = smooth(v / 0.14);
   const localPart = partStyle === 'zigzag' ? partAz + 0.08 * zWave(s.y * 12) : partAz;
   const dP = wrapAngle(az - localPart);
   const frontTop = smooth((cos(az) + 0.25) / 0.75) * smooth((s.y - 0.22) / 0.45);
   const groove = enforcePart ? bell(dP / 0.14) * frontTop : 0;
   const n = noise3(s.x * 5.2 + seed * 0.1, s.y * 5.2, s.z * 5.2);
   const off = -0.003 * (1 - edge) + edge * (capThick * (0.65 + 0.35 * sin(v * PI * 0.85)) + waveAmt * n - 0.013 * groove);
   return { off, crest: clamp(0.50 + 0.35 * n - 0.45 * groove, 0, 1) };
  },
  colorFn: (s, az, v, hl, crest) => {
   const shade = (0.58 + 0.30 * smooth(v / 0.25)) * (0.80 + 0.28 * crest);
   return [baseRgb[0] * shade, baseRgb[1] * shade, baseRgb[2] * shade];
  },
 });
}

// ============================================================================
// BASE 1: DRAPED_FLOW — Coherent Parted Mass + Sculpted Layered Ribbon Locks (1A–3C)
// ============================================================================
function buildDrapedFlow(groom, baseRgb, cfg, skull, rand) {
 const { curlSpec, length, volume, bangs, density, taper, sweep, part, partStyle, rough, frizz, hairLayers } = cfg;
 const partAz = partStyle === 'center' ? 0 : (part - 0.5) * 1.08;
 const enforcePart = partStyle !== 'none';
 const sweepVal = (sweep - 0.5) * 1.2;
 const baseTipY = 0.14 - 1.56 * smooth(length);
 const baseLift = 0.024 + 0.082 * volume + 0.042 * curlSpec.volumeBoost;
 const steps = curlSpec.family >= 3 ? 13 : 11;

 // Stage 1: Coherent sculpted scalp under-cap (eliminates all crown/part/back scalp gaps!)
 addPartedCrownCap(groom, skull, baseRgb, cfg);

 // Stage 2: Deep backing lock curtain (~54 wide sculpted locks sealing 360° silhouette & neck depth)
 const backGuides = skull.sampleFollicles(54, { minY: -0.42, maxY: 0.78, jitter: 0.026, apexBoost: 0.18 }, rand);
 for (const f of backGuides) {
  const localPart = partStyle === 'zigzag' ? partAz + 0.08 * zWave(f.y * 12) : partAz;
  const guide = traceNaturalDrape(skull, f, {
   steps: 9,
   targetTipY: Math.max(baseTipY + 0.08, f.y - 0.78),
   minDrop: 0.24,
   lift: baseLift * 0.46,
   partAz: localPart,
   partStrength: enforcePart ? 0.46 : 0.08,
   sweep: sweepVal * 0.45,
   clearance: 0.015,
   tuckIn: 0.04,
   curlShrink: curlSpec.shrinkage * 0.55,
   rand,
  });
  const frames = computeGuideFrames(guide, [f.nx, f.ny, f.nz]);
  const pts = buildChildStrandPts(guide, frames, [f.x + f.nx * 0.002, f.y + f.ny * 0.002, f.z + f.nz * 0.002], curlSpec, skull, {
   clumpStrength: 0.85,
   phase: f.az * 2.5 + cfg.seed,
   ampScale: curlSpec.family >= 3 ? 0.45 : 0.60,
   freqScale: 0.85,
   twistDir: f.az >= 0 ? 1 : -1,
   frizzAmp: 0.003,
   strandSpread: 0.004,
   clearance: 0.013,
   protectFace: true,
  });
  groom.addRibbonLock(pts, [f.nx, f.ny, f.nz], {
   rootWidth: 0.056,
   midWidth: 0.062,
   tipWidth: 0.012,
   archHeight: 0.012,
   rgb: lockColor(baseRgb, rand, -0.14),
   rootDark: 0.54,
   tipWarm: 1.03,
   edgeDark: 0.82,
   followAmp: 0.12 + 0.20 * length,
   followStart: 0.24,
   uSeed: rand(),
  });
 }

 // Stage 3: Hero sculpted layered locks (~92–118 readable arched ribbons + restrained accent wisps)
 const heroCount = Math.round(90 + 28 * density);
 const guides = skull.sampleFollicles(heroCount, { minY: -0.36, maxY: 0.804, jitter: 0.028, apexBoost: 0.22 }, rand);
 for (const f of guides) {
  const isFrontFringe = cos(f.az) > 0.58 && f.y < 0.56;
  if (isFrontFringe && bangs > 0.30) continue;

  const localPart = partStyle === 'zigzag' ? partAz + 0.10 * zWave(f.y * 12) : partAz;
  const layerLiftY = hairLayers * 0.34 * f.elev;
  const tipY = baseTipY + layerLiftY + (rand() - 0.5) * 0.14;
  const guide = traceNaturalDrape(skull, f, {
   steps,
   targetTipY: tipY,
   lift: baseLift * (0.85 + 0.28 * rand()),
   partAz: localPart,
   partStrength: enforcePart ? 0.68 : 0.12,
   sweep: sweepVal * (0.55 + 0.35 * rand()),
   clearance: 0.020 + 0.018 * volume,
   tuckIn: curlSpec.family === 1 ? 0.05 : 0.01,
   spreadOut: curlSpec.family >= 2 ? 0.04 * volume : 0,
   curlShrink: curlSpec.shrinkage,
   rand,
  });
  const frames = computeGuideFrames(guide, [f.nx, f.ny, f.nz]);
  const lockPhase = rand() * tau;
  const twistDir = (f.az >= 0 ? 1 : -1) * (rand() < 0.78 ? 1 : -1);
  const lockTone = (rand() - 0.5) * 0.08;

  const rootPt = [f.x + f.nx * 0.004, f.y + f.ny * 0.004, f.z + f.nz * 0.004];
  const pts = buildChildStrandPts(guide, frames, rootPt, curlSpec, skull, {
   clumpStrength: 0.78,
   phase: lockPhase,
   ampScale: (0.85 + 0.24 * rand()) * (0.85 + 0.30 * volume),
   freqScale: 0.90 + 0.16 * rand(),
   twistDir,
   frizzAmp: 0.004 + 0.006 * frizz,
   strandSpread: 0.006,
   spreadAngle: rand() * tau,
   clearance: 0.018,
   protectFace: true,
  });

  const wScale = 0.88 + 0.26 * rand();
  groom.addRibbonLock(pts, [f.nx, f.ny, f.nz], {
   rootWidth: 0.036 * wScale,
   midWidth: (curlSpec.family >= 3 ? 0.034 : 0.044) * wScale,
   tipWidth: 0.003 + 0.004 * (1 - taper),
   archHeight: 0.011 + 0.004 * curlSpec.intensity,
   rgb: lockColor(baseRgb, rand, lockTone + 0.02),
   rootDark: 0.58,
   tipWarm: 1.08,
   edgeDark: 0.84,
   followAmp: 0.15 + 0.25 * length,
   followStart: 0.22,
   uSeed: rand(),
  });

  // Restrained accent wisp on ~28% of outer locks for lively silhouette edges without shimmer
  if (rand() < 0.24 + 0.18 * (rough + frizz) * 0.5) {
   const wPts = buildChildStrandPts(guide, frames, rootPt, curlSpec, skull, {
    clumpStrength: 0.45,
    phase: lockPhase + 0.7,
    ampScale: 1.12,
    freqScale: 1.04,
    twistDir,
    frizzAmp: 0.012 + 0.008 * frizz,
    strandSpread: 0.022,
    spreadAngle: rand() * tau,
    clearance: 0.024,
    protectFace: true,
   });
   groom.addRibbonLock(wPts, [f.nx, f.ny, f.nz], {
    rootWidth: 0.018,
    midWidth: 0.018,
    tipWidth: 0.002,
    archHeight: 0.006,
    rgb: lockColor(baseRgb, rand, lockTone + 0.06),
    rootDark: 0.62,
    tipWarm: 1.10,
    edgeDark: 0.86,
    followAmp: (0.18 + 0.28 * length),
    followStart: 0.20,
    uSeed: rand(),
   });
  }
 }

 // Stage 4: Sculpted curtain bangs / forehead fringe
 if (bangs > 0.14) {
  const bCount = Math.round(13 + 9 * bangs);
  for (let i = 0; i < bCount; i++) {
   const u = (i + 0.5) / bCount;
   const az = (u - 0.5) * 1.68;
   const dP = wrapAngle(az - partAz);
   const sideSign = dP >= 0 ? 1 : -1;
   const yStart = 0.52 + 0.20 * (1 - Math.abs(az) / 1.15) + (rand() - 0.5) * 0.03;
   const root = skull.surface(clamp(yStart, 0.44, 0.74), az);
   const bangLen = (0.18 + 0.24 * bangs) * (0.78 + 0.36 * Math.abs(az));
   const minY = skull.browLimitY + 0.02 - 0.035 * bangs * (1 - Math.abs(az) * 0.35);
   const bSteps = 9;
   const gPts = new Array(bSteps + 1);
   for (let j = 0; j <= bSteps; j++) {
    const t = j / bSteps;
    const sw = (partStyle === 'center' ? sideSign * 0.30 : (sweepVal * 0.30 + sideSign * 0.18)) * t * t;
    const aCurr = az + sw;
    const yCurr = Math.max(minY, root.y - bangLen * t * (0.85 + 0.24 * t));
    const sCurr = skull.surface(yCurr, aCurr);
    const out = j === 0 ? 0.003 : (0.016 + (0.024 + 0.030 * volume) * sin(t * PI * 0.85));
    gPts[j] = [sCurr.x + sCurr.nx * out, yCurr, sCurr.z + sCurr.nz * out + 0.010 * sin(t * PI)];
   }
   const frames = computeGuideFrames(gPts, [root.nx, root.ny, root.nz]);
   const pts = buildChildStrandPts(gPts, frames, gPts[0], curlSpec, skull, {
    clumpStrength: 0.74,
    phase: i * 1.1,
    ampScale: 0.36,
    freqScale: 0.82,
    frizzAmp: 0.004,
    strandSpread: 0.006,
    clearance: 0.012,
    protectFace: false,
   });
   groom.addRibbonLock(pts, [root.nx, root.ny, root.nz], {
    rootWidth: 0.032,
    midWidth: 0.036,
    tipWidth: 0.003,
    archHeight: 0.009,
    rgb: lockColor(baseRgb, rand, 0.04),
    rootDark: 0.62,
    tipWarm: 1.08,
    edgeDark: 0.86,
    followAmp: 0.08 + 0.08 * bangs,
    followStart: 0.32,
    uSeed: rand(),
   });
  }
 }
}

// ============================================================================
// BASE 2: TEXTURED_HALO — Coherent Sculpted Curly/Afro Mass + Bold Rim Coils/Ringlets
// ============================================================================
function buildTexturedHalo(groom, baseRgb, cfg, skull, rand) {
 const { curlSpec, length, volume, fadeHeight, frizz, seed } = cfg;
 const fadeFloor = fadeHeight > 0.05 ? -0.34 + 0.56 * fadeHeight : -0.44;
 const haloDepth = (0.17 + 0.24 * volume + 0.17 * length) * (0.80 + 0.24 * curlSpec.volumeBoost);

 function haloThickness(y, az) {
  const hl = Math.max(skull.hairlineY(az, 'natural'), fadeFloor);
  const edge = smooth((y - hl) / 0.16);
  const elev = clamp((y + 0.45) / 1.25, 0, 1);
  const shape = 0.80 + 0.32 * sin(elev * PI * 0.90) + 0.16 * (1 - Math.abs(cos(az)));
  const frontSoft = 1 - 0.18 * smooth((cos(az) - 0.42) / 0.58) * (1 - elev * 0.72);
  return haloDepth * edge * shape * frontSoft;
 }

 if (curlSpec.family === 4) {
  // Stage 1: Lush Sculpted Organic Billowing 4A-4C Afro Volume Shell (ZERO bald spots, ZERO spiky static!)
  groom.addSculptedCap(skull, {
   uSegs: 64,
   vSegs: 28,
   hlMode: 'natural',
   minY: fadeFloor,
   maxY: 0.804,
   offsetFn: (s, az, v) => {
    const thick = haloThickness(s.y, az);
    const edge = smooth(v / 0.10);
    const n1 = noise3(s.x * 5.0 + seed * 0.1, s.y * 5.0, s.z * 5.0);
    const n2 = noise3(s.x * 10.5 - seed * 0.1, s.y * 10.5, s.z * 10.5);
    const lobe = 0.62 * n1 + 0.38 * n2;
    const off = -0.002 * (1 - edge) + thick * (0.88 + 0.18 * lobe);
    return { off, crest: clamp(0.50 + 0.52 * lobe, 0, 1) };
   },
   colorFn: (s, az, v, hl, crest) => {
    const rimLift = 0.94 + 0.12 * smooth(v / 0.35);
    const sh = (0.56 + 0.50 * crest) * rimLift;
    return [baseRgb[0] * sh, baseRgb[1] * sh, baseRgb[2] * sh];
   },
   followFn: (s, az, v, hl, px) => {
    const free = smooth((v - 0.15) / 0.70) * (0.04 + 0.05 * length);
    return [free, free * 0.14, free * px * 0.25];
   },
  });

  // Stage 2: ~340 readable chunky 4C coil tufts breaking the rim & crown silhouette organically
  const tuftFollicles = skull.sampleFollicles(340, { fadeFloor, minY: fadeFloor, maxY: 0.804, jitter: 0.036, apexBoost: 0.18 }, rand);
  for (const f of tuftFollicles) {
   const thick = haloThickness(f.y, f.az);
   if (thick < 0.025) continue;
   const startR = thick * (0.64 + 0.24 * rand());
   const ox = f.x + f.nx * startR, oy = f.y + f.ny * startR, oz = f.z + f.nz * startR;
   const [cnX, cnY, cnZ] = curlNoise3(ox * 3.6, oy * 3.6, oz * 3.6);
   addCoilTuft(groom, [ox, oy, oz], [f.nx + cnX * 0.32, f.ny + cnY * 0.32, f.nz + cnZ * 0.32], {
    length: (0.068 + 0.048 * rand() + 0.020 * frizz) * (0.72 + 0.34 * f.edgeDist),
    coilR: 0.024 + 0.012 * rand(),
    turns: 2.2 + 0.9 * rand(),
    zigzag: curlSpec.zigzag,
    steps: 7,
    rootWidth: 0.026,
    midWidth: 0.024,
    tipWidth: 0.006,
    archHeight: 0.010,
    depthShift: 0.04,
    followAmp: 0.06 + 0.05 * length,
   }, baseRgb, rand);
  }
  return;
 }

 // Type 3A/3B/3C Bouncy Curly Halo:
 // Stage 1: Sculpted Curly Crown Cushion (100% hides scalp from ALL angles!)
 const cushionH = 0.046 + 0.068 * volume + 0.036 * length;
 groom.addSculptedCap(skull, {
  uSegs: 56,
  vSegs: 24,
  hlMode: 'natural',
  minY: fadeFloor,
  maxY: 0.804,
  offsetFn: (s, az, v) => {
   const edge = smooth(v / 0.14);
   const n1 = noise3(s.x * 5.8 + seed * 0.1, s.y * 5.8, s.z * 5.8);
   const n2 = noise3(s.x * 11.2, s.y * 11.2 + seed * 0.1, s.z * 11.2);
   const lobe = 0.60 * n1 + 0.40 * n2;
   const dome = 0.72 + 0.34 * sin(v * PI * 0.85);
   const off = -0.002 * (1 - edge) + edge * cushionH * dome * (0.82 + 0.28 * lobe);
   return { off, crest: clamp(0.50 + 0.50 * lobe, 0, 1) };
  },
  colorFn: (s, az, v, hl, crest) => {
   const sh = (0.50 + 0.44 * crest) * (0.84 + 0.18 * smooth(v / 0.30));
   return [baseRgb[0] * sh, baseRgb[1] * sh, baseRgb[2] * sh];
  },
  followFn: (s, az, v, hl, px) => {
   const free = smooth((v - 0.20) / 0.70) * (0.04 + 0.06 * length);
   return [free, free * 0.12, free * px * 0.22];
  },
 });

 // Stage 2: ~185 bold, juicy, readable 3D spiral ringlet locks bursting around the crown & sides
 const curlGuides = skull.sampleFollicles(185, { fadeFloor, minY: fadeFloor, maxY: 0.804, jitter: 0.032, apexBoost: 0.22 }, rand);
 const ringletLen = 0.24 + 0.46 * length + 0.15 * volume;
 for (const f of curlGuides) {
  const steps = 11;
  const gPts = new Array(steps + 1);
  let x = f.x + f.nx * 0.012, y = f.y + f.ny * 0.012, z = f.z + f.nz * 0.012;
  gPts[0] = [x, y, z];
  const [cnX, cnY, cnZ] = curlNoise3(x * 2.4, y * 2.4, z * 2.4);
  let vx = f.nx * 0.86 + cnX * 0.20;
  let vy = f.ny * 0.78 - 0.26 + cnY * 0.16;
  let vz = f.nz * 0.86 + cnZ * 0.20;
  const vl0 = Math.hypot(vx, vy, vz) || 1;
  vx /= vl0; vy /= vl0; vz /= vl0;
  const len = ringletLen * (0.76 + 0.40 * rand()) * (0.72 + 0.34 * f.edgeDist);
  const ds = len / steps;

  for (let i = 1; i <= steps; i++) {
   const t = i / steps;
   vy -= (0.44 + 0.62 * length) * t * 0.28;
   const l = Math.hypot(vx, vy, vz) || 1;
   vx /= l; vy /= l; vz /= l;
   x += vx * ds; y += vy * ds; z += vz * ds;
   if (z > 0.22 && Math.abs(x) < 0.44 && y < skull.browLimitY + 0.02) y = skull.browLimitY + 0.02;
   const proj = skull.projectOutside([x, y, z], 0.020, true);
   x = proj[0]; y = proj[1]; z = proj[2];
   gPts[i] = [x, y, z];
  }

  const frames = computeGuideFrames(gPts, [f.nx, f.ny, f.nz]);
  const pts = buildChildStrandPts(gPts, frames, gPts[0], curlSpec, skull, {
   clumpStrength: 0.82,
   phase: rand() * tau,
   ampScale: 0.90 + 0.26 * rand(),
   freqScale: 0.86 + 0.20 * rand(),
   twistDir: rand() < 0.5 ? 1 : -1,
   frizzAmp: 0.006,
   strandSpread: 0.005,
   clearance: 0.018,
   protectFace: true,
  });

  const wScale = 0.88 + 0.28 * rand();
  groom.addRibbonLock(pts, [f.nx, f.ny, f.nz], {
   rootWidth: 0.032 * wScale,
   midWidth: 0.036 * wScale,
   tipWidth: 0.005,
   archHeight: 0.012,
   rgb: lockColor(baseRgb, rand, 0.02),
   rootDark: 0.54,
   tipWarm: 1.09,
   edgeDark: 0.82,
   followAmp: 0.12 + 0.20 * length,
   followStart: 0.18,
   uSeed: rand(),
  });
 }
}

// ============================================================================
// BASE 3: GATHERED_UPDO — Sleek Sculpted Combed Cap + Ponytail / Bun / Twin 4C Afro Puffs
// ============================================================================
function buildGatheredUpdo(groom, baseRgb, cfg, skull, rand, skinRgb) {
 const { curlSpec, length, volume, bangs, gatherCount, gatherHeight, tieColor, seed } = cfg;

 const attractors = [];
 if (gatherCount === 2) {
  const yTie = 0.50 + 0.18 * gatherHeight;
  const azTie = 1.46 + 0.22 * (1 - gatherHeight);
  for (const side of [-1, 1]) {
   const s = skull.surface(yTie, side * azTie);
   attractors.push({
    x: s.x + s.nx * 0.030,
    y: s.y + s.ny * 0.030,
    z: s.z + s.nz * 0.030,
    nx: s.nx, ny: s.ny, nz: s.nz,
    side,
   });
  }
 } else {
  const isPuff = curlSpec.family === 4;
  const yTie = isPuff ? (0.66 + 0.10 * gatherHeight) : (0.20 + 0.54 * gatherHeight);
  const s = skull.surface(yTie, PI);
  const nx = s.nx, ny = clamp(s.ny + (isPuff ? 0.45 : 0.38), 0.2, 1), nz = s.nz;
  const nl = Math.hypot(nx, ny, nz) || 1;
  attractors.push({
   x: s.x + s.nx * 0.034,
   y: s.y + s.ny * 0.034,
   z: s.z + s.nz * 0.034,
   nx: nx / nl, ny: ny / nl, nz: nz / nl,
   side: 0,
  });
 }

 // Stage 1: Sleek sculpted combed scalp cap (100% coverage with crisp center part for twin puffs!)
 groom.addSculptedCap(skull, {
  uSegs: 60,
  vSegs: 24,
  hlMode: 'natural',
  minY: -0.45,
  maxY: 0.804,
  offsetFn: (s, az, v) => {
   const edge = smooth(v / 0.10);
   const centerPart = gatherCount === 2 ? bell(s.x / 0.032) * smooth((s.y + 0.30) / 0.16) : 0;
   // Subtle pulled-back combed sheen ridges toward attractor
   const att = gatherCount === 2 ? (s.x >= 0 ? attractors[1] : attractors[0]) : attractors[0];
   const dAtt = Math.hypot(s.x - att.x, s.y - att.y, s.z - att.z);
   const gatherLift = 0.016 * Math.exp(-dAtt * dAtt / 0.09);
   const comb = 0.0028 * sin(az * 26 + s.y * 10);
   const off = -0.002 * (1 - edge) + edge * (0.015 + gatherLift + comb - 0.012 * centerPart);
   return { off, crest: clamp(0.55 + 0.25 * sin(az * 26 + s.y * 10) - 0.55 * centerPart, 0, 1) };
  },
  colorFn: (s, az, v, hl, crest) => {
   const centerPart = gatherCount === 2 ? bell(s.x / 0.022) * smooth((s.y + 0.30) / 0.16) : 0;
   const hairC = [
    baseRgb[0] * (0.76 + 0.28 * crest),
    baseRgb[1] * (0.76 + 0.28 * crest),
    baseRgb[2] * (0.76 + 0.28 * crest),
   ];
   if (centerPart > 0.18) {
    return blendRgb(hairC, [skinRgb[0] * 0.90, skinRgb[1] * 0.86, skinRgb[2] * 0.84], clamp((centerPart - 0.18) * 1.15, 0, 0.88));
   }
   return hairC;
  },
 });

 // Stage 2: Sculpted Hair Tie(s) + Coherent Updo Volume (Puffs / Bun / Fountain Ponytail)
 const tieRgb = tieColor ? hexToRgb01(tieColor) : [0.20, 0.15, 0.22];

 for (const att of attractors) {
  const tieR = curlSpec.family === 4 ? (0.095 + 0.024 * volume) : (0.072 + 0.020 * volume);
  groom.addHairTie([att.x, att.y, att.z], [att.nx, att.ny, att.nz], tieR, 0.022, tieRgb);

  if (curlSpec.family === 4) {
   // Organic sculpted 4C Afro Puff core + chunky perimeter coil tufts
   const puffR = (0.20 + 0.14 * volume + 0.09 * length) * (gatherCount === 2 ? 0.90 : 1.16);
   const cx = att.x + att.nx * (puffR * 0.72);
   const cy = att.y + att.ny * (puffR * 0.72);
   const cz = att.z + att.nz * (puffR * 0.72);

   groom.addSculptedVolume([cx, cy, cz], [puffR * 0.94, puffR * 0.92, puffR * 0.94], {
    uSegs: 28,
    vSegs: 16,
    lobeAmp: 0.16,
    lobeFreq: 5.4,
    seed: seed + att.side * 3.1,
    rgb: baseRgb,
    creviceDark: 0.54,
    crestLift: 1.08,
    followAmp: 0.06 + 0.06 * length,
   });

   const golden = PI * (3 - sqrt(5));
   const rimN = gatherCount === 2 ? 150 : 220;
   for (let i = 0; i < rimN; i++) {
    const u = (i + 0.5) / rimN;
    const yS = 1 - 2 * u;
    const rS = sqrt(Math.max(0, 1 - yS * yS));
    const phi = i * golden + rand() * 0.4;
    const dx = rS * cos(phi), dy = yS, dz = rS * sin(phi);
    const startR = puffR * (0.72 + 0.16 * rand());
    addCoilTuft(groom, [cx + dx * startR, cy + dy * startR, cz + dz * startR], [dx, dy, dz], {
     length: puffR * (0.26 + 0.18 * rand()),
     coilR: 0.021 + 0.010 * rand(),
     turns: 2.2 + 0.9 * rand(),
     zigzag: curlSpec.zigzag,
     steps: 6,
     rootWidth: 0.024,
     midWidth: 0.022,
     tipWidth: 0.005,
     archHeight: 0.009,
     depthShift: 0.04,
     followAmp: 0.08 + 0.06 * length,
    }, baseRgb, rand);
   }
  } else if (length < 0.26) {
   // Sculpted wrapped bun core + layered wrap ribbon bands
   const bunR = (0.14 + 0.10 * volume) * (gatherCount === 2 ? 0.88 : 1.08);
   const cx = att.x + att.nx * (bunR * 0.65);
   const cy = att.y + att.ny * (bunR * 0.65);
   const cz = att.z + att.nz * (bunR * 0.65);

   groom.addSculptedVolume([cx, cy, cz], [bunR * 0.94, bunR * 0.86, bunR * 0.94], {
    uSegs: 24,
    vSegs: 14,
    lobeAmp: 0.07,
    lobeFreq: 4.0,
    seed: seed + att.side * 2.3,
    rgb: baseRgb,
    creviceDark: 0.64,
    crestLift: 1.04,
    followAmp: 0.04,
   });

   const ref = Math.abs(att.ny) < 0.85 ? [0, 1, 0] : [1, 0, 0];
   let ux = ref[1] * att.nz - ref[2] * att.ny, uy = ref[2] * att.nx - ref[0] * att.nz, uz = ref[0] * att.ny - ref[1] * att.nx;
   const ul = Math.hypot(ux, uy, uz) || 1;
   ux /= ul; uy /= ul; uz /= ul;
   const vx = att.ny * uz - att.nz * uy, vy = att.nz * ux - att.nx * uz, vz = att.nx * uy - att.ny * ux;

   const wraps = gatherCount === 2 ? 32 : 48;
   for (let w = 0; w < wraps; w++) {
    const phi0 = (w / wraps) * tau * 5 + rand() * 0.5;
    const radScale = 0.88 + 0.20 * rand();
    const pts = new Array(11);
    for (let j = 0; j <= 10; j++) {
     const t = j / 10;
     const th = phi0 + t * tau * 1.35;
     const elev = (t - 0.5) * bunR * 1.15;
     const rad = bunR * sqrt(Math.max(0.16, 1 - (elev / (bunR * 0.92)) ** 2)) * radScale;
     pts[j] = [
      cx + att.nx * elev + (ux * cos(th) + vx * sin(th)) * rad,
      cy + att.ny * elev + (uy * cos(th) + vy * sin(th)) * rad,
      cz + att.nz * elev + (uz * cos(th) + vz * sin(th)) * rad,
     ];
    }
    groom.addRibbonLock(pts, [att.nx, att.ny, att.nz], {
     rootWidth: 0.032,
     midWidth: 0.036,
     tipWidth: 0.008,
     archHeight: 0.009,
     rgb: lockColor(baseRgb, rand, 0.02),
     rootDark: 0.68,
     followAmp: 0.04,
     uSeed: rand(),
    });
   }
  } else {
   // Lush sculpted cascading fountain ponytail (zero straw/frizz clutter!)
   const pLocks = gatherCount === 2 ? 36 : 64;
   const tailLen = (0.62 + 1.20 * length) * (1 - 0.26 * curlSpec.shrinkage);
   const steps = curlSpec.family >= 3 ? 14 : 12;
   const ref = Math.abs(att.ny) < 0.85 ? [0, 1, 0] : [1, 0, 0];
   let ux = ref[1] * att.nz - ref[2] * att.ny, uy = ref[2] * att.nx - ref[0] * att.nz, uz = ref[0] * att.ny - ref[1] * att.nx;
   const ul = Math.hypot(ux, uy, uz) || 1;
   ux /= ul; uy /= ul; uz /= ul;
   const vx = att.ny * uz - att.nz * uy, vy = att.nz * ux - att.nx * uz, vz = att.nx * uy - att.ny * ux;

   for (let i = 0; i < pLocks; i++) {
    const ring = i / pLocks;
    const phi = i * PI * (3 - sqrt(5));
    const r0 = tieR * 0.76 * sqrt(ring);
    const rx = ux * cos(phi) + vx * sin(phi);
    const ry = uy * cos(phi) + vy * sin(phi);
    const rz = uz * cos(phi) + vz * sin(phi);
    let x = att.x + rx * r0, y = att.y + ry * r0, z = att.z + rz * r0;
    const spread = 0.26 + 0.46 * volume * sqrt(ring);
    let dx = att.nx * 0.88 + rx * spread;
    let dy = att.ny * 1.04 + 0.62 + ry * spread * 0.52;
    let dz = att.nz * 0.92 - (gatherCount === 1 ? 0.34 : 0.10) + rz * spread;
    let dl = Math.hypot(dx, dy, dz) || 1;
    dx /= dl; dy /= dl; dz /= dl;

    const sLen = tailLen * (0.82 + 0.30 * rand());
    const ds = sLen / steps;
    const gPts = new Array(steps + 1);
    gPts[0] = [x, y, z];
    for (let j = 1; j <= steps; j++) {
     const t = j / steps;
     dy -= (0.46 + 0.90 * t) * 0.26;
     if (gatherCount === 1) dz -= 0.04 * (1 - t);
     dl = Math.hypot(dx, dy, dz) || 1;
     dx /= dl; dy /= dl; dz /= dl;
     x += dx * ds; y += dy * ds; z += dz * ds;
     const proj = skull.projectOutside([x, y, z], 0.036, true);
     x = proj[0]; y = proj[1]; z = proj[2];
     gPts[j] = [x, y, z];
    }
    const frames = computeGuideFrames(gPts, [rx, ry, rz]);
    const pts = buildChildStrandPts(gPts, frames, gPts[0], curlSpec, skull, {
     clumpStrength: 0.78,
     phase: phi * 2 + cfg.seed,
     ampScale: 0.88 + 0.26 * volume,
     freqScale: 0.92 + 0.14 * rand(),
     twistDir: i % 2 === 0 ? 1 : -1,
     frizzAmp: 0.005,
     strandSpread: 0.008,
     spreadAngle: phi,
     clearance: 0.028,
     protectFace: true,
    });
    const isOuter = ring > 0.45;
    groom.addRibbonLock(pts, [rx, ry, rz], {
     rootWidth: isOuter ? 0.032 : 0.044,
     midWidth: isOuter ? 0.038 : 0.050,
     tipWidth: 0.004,
     archHeight: 0.011,
     rgb: lockColor(baseRgb, rand, isOuter ? 0.03 : -0.10),
     rootDark: 0.62,
     tipWarm: 1.08,
     edgeDark: 0.84,
     followAmp: (0.18 + 0.26 * length) * (isOuter ? 1.12 : 0.94),
     followStart: 0.14,
     uSeed: rand(),
    });
   }
  }
 }

 // Stage 3: Restrained face-framing tendrils
 if (bangs > 0.16) {
  for (const side of [-1, 1]) {
   const tCount = Math.round(3 + 3 * bangs);
   for (let k = 0; k < tCount; k++) {
    const az0 = side * (0.48 + 0.42 * (k / Math.max(1, tCount)));
    const s0 = skull.surface(skull.hairlineY(az0, 'natural') + 0.025, az0);
    const tLen = curlSpec.family === 4 ? 0.12 : (0.26 + 0.34 * bangs);
    const gPts = new Array(10);
    for (let j = 0; j <= 9; j++) {
     const t = j / 9;
     const a = az0 + side * 0.22 * t;
     const y = s0.y - tLen * t;
     const s = skull.surface(clamp(y, -0.58, 0.78), a);
     const out = j === 0 ? 0.002 : (0.016 + 0.028 * sin(t * PI * 0.85));
     gPts[j] = [s.x + s.nx * out, y, s.z + s.nz * out];
    }
    const frames = computeGuideFrames(gPts, [s0.nx, s0.ny, s0.nz]);
    const pts = buildChildStrandPts(gPts, frames, gPts[0], curlSpec, skull, {
     clumpStrength: 0.76,
     phase: k * 1.5 + side,
     ampScale: 0.58,
     freqScale: 0.95,
     frizzAmp: 0.004,
     strandSpread: 0.004,
     clearance: 0.012,
     protectFace: false,
    });
    groom.addRibbonLock(pts, [s0.nx, s0.ny, s0.nz], {
     rootWidth: 0.020,
     midWidth: 0.019,
     tipWidth: 0.002,
     archHeight: 0.006,
     rgb: lockColor(baseRgb, rand, 0.04),
     rootDark: 0.64,
     followAmp: 0.12,
     followStart: 0.22,
     uSeed: rand(),
    });
   }
  }
 }
}

// ============================================================================
// BASE 4: BRAIDED_TRACKS — Clean Authentic Skin Tracks + Crisp Woven Braids/Twists/Locs
// ============================================================================
function buildBraidedTracks(groom, baseRgb, cfg, skull, rand) {
 const { braidStyle, braidCount, length, volume, part, partStyle, cuffAccent } = cfg;

 if (braidStyle === 'cornrows') {
  const count = clamp(braidCount, 6, 16);
  const braidR = clamp(0.052 - 0.0017 * count + 0.008 * volume, 0.024, 0.044);
  const hasTails = length > 0.36;
  const tailLen = hasTails ? (length - 0.32) * 1.15 : 0;
  const halfLane = (1.24 / count) * 0.74;

  for (let k = 0; k < count; k++) {
   const frac = (k + 0.5) / count;
   const uLat = (frac - 0.5) * 2;
   const alpha = uLat * 1.22;
   const scalpSteps = 26;
   const pts = [];

   for (let j = 0; j <= scalpSteps; j++) {
    const t = j / scalpSteps;
    const psi = -0.78 + t * 2.52;
    const sx = sin(alpha) * cos(psi * 0.25);
    const sy = cos(alpha) * cos(psi);
    const szDir = cos(alpha) * sin(psi);
    const azGeo = Math.atan2(sx, -szDir);
    const yGeo = clamp(0.06 + 0.744 * sy, -0.44, 0.802);
    const hlHere = skull.hairlineY(azGeo, 'natural');
    const yFinal = Math.max(yGeo, hlHere + 0.012);
    const s = skull.surface(yFinal, azGeo);
    const lift = braidR * 0.62 * (0.55 + 0.45 * sin(t * PI * 0.88));
    pts.push([s.x + s.nx * lift, s.y + s.ny * lift, s.z + s.nz * lift]);
   }

   // Clean tapered chevron feed-in ribbons (readable at film scale, 6x leaner than sub-pixel hairs)
   const feedCount = 46;
   for (let f = 0; f < feedCount; f++) {
    const tf = (f + 0.5) / feedCount;
    const jIdx = Math.min(scalpSteps - 1, Math.floor(tf * (scalpSteps - 1)));
    const side = f % 2 === 0 ? 1 : -1;
    const latFrac = (0.35 + 0.60 * rand()) * halfLane;
    const aRoot = alpha + side * latFrac;
    const psiRoot = -0.78 + tf * 2.46 - 0.04 * rand();
    const sx = sin(aRoot) * cos(psiRoot * 0.25);
    const sy = cos(aRoot) * cos(psiRoot);
    const szDir = cos(aRoot) * sin(psiRoot);
    const azR = Math.atan2(sx, -szDir);
    const yR = clamp(0.06 + 0.744 * sy, -0.44, 0.802);
    const hlR = skull.hairlineY(azR, 'natural');
    if (yR < hlR + 0.005) continue;
    const sRoot = skull.surface(yR, azR);
    const targetPt = pts[Math.min(scalpSteps, jIdx + 1)];
    const fPts = new Array(5);
    for (let m = 0; m <= 4; m++) {
     const mt = m / 4;
     if (m === 0) {
      fPts[0] = [sRoot.x + sRoot.nx * 0.001, sRoot.y + sRoot.ny * 0.001, sRoot.z + sRoot.nz * 0.001];
     } else {
      const lx = sRoot.x + (targetPt[0] - sRoot.x) * mt;
      const ly = sRoot.y + (targetPt[1] - sRoot.y) * mt;
      const lz = sRoot.z + (targetPt[2] - sRoot.z) * mt;
      fPts[m] = skull.projectOutside([lx, ly, lz], 0.006 + 0.008 * mt, false);
     }
    }
    groom.addThinStrand(fPts, [sRoot.nx, sRoot.ny, sRoot.nz], {
     rootWidth: 0.017,
     midWidth: 0.014,
     tipWidth: 0.009,
     rgb: lockColor(baseRgb, rand, -0.06),
     rootDark: 0.58,
     followAmp: 0.0,
     uSeed: rand(),
    });
   }

   if (hasTails) {
    const tailSteps = 12;
    const last = pts[pts.length - 1];
    let x = last[0], y = last[1], z = last[2];
    const ds = tailLen / tailSteps;
    for (let j = 1; j <= tailSteps; j++) {
     const t = j / tailSteps;
     y -= ds * 0.96;
     z -= ds * (0.14 * (1 - t));
     x += uLat * ds * 0.05;
     const proj = skull.projectOutside([x, y, z], braidR * 1.05, true);
     x = proj[0]; y = proj[1]; z = proj[2];
     pts.push([x, y, z]);
    }
   }

   const s0 = skull.surface(skull.hairlineY(uLat * 1.22, 'natural') + 0.015, uLat * 1.22);
   groom.addFibrousBraid(pts, [s0.nx, s0.ny, s0.nz], {
    style: 'braid',
    radius: braidR,
    weaveFreq: 32,
    flatten: hasTails ? 0.76 : 0.68,
    startTaper: 0.42,
    endTaper: hasTails ? 0.24 : 0.46,
    rgb: lockColor(baseRgb, rand, 0.02),
    followAmp: hasTails ? 0.14 + 0.14 * length : 0.01,
    followStart: hasTails ? 0.62 : 0.95,
    cuffAt: (cuffAccent && hasTails && k % 3 === 1) ? 0.80 : -1,
    wisps: 1,
   }, rand);
  }
  return;
 }

 // BOX BRAIDS / TWO-STRAND TWISTS / LOCS — Crisp Voronoi Box Sections + Woven Cascades
 const count = clamp(braidCount, 34, 60);
 const styleMap = { box_braids: 'braid', twists: 'twist', locs: 'loc' };
 const tubeStyle = styleMap[braidStyle] || 'braid';
 const partAz = partStyle === 'center' ? 0 : (part - 0.5) * 1.02;
 const braidR = clamp((0.245 / sqrt(count)) * (0.94 + 0.20 * volume), 0.026, 0.042);
 const targetTipY = 0.08 - 1.52 * smooth(length);

 const boxes = skull.sampleFollicles(count, { minY: -0.40, maxY: 0.802, jitter: 0.012, apexBoost: 0.16 }, rand);

 // Clean gathered root ribbons inside each box's Voronoi patch (leaving crisp skin parting lines!)
 const rootSamples = skull.sampleFollicles(count * 12, { minY: -0.43, maxY: 0.804, jitter: 0.018, apexBoost: 0.16 }, rand);
 const partGap = clamp(0.016 - 0.00010 * count, 0.009, 0.014);

 for (const f of rootSamples) {
  let b1 = null, d1 = Infinity, d2 = Infinity;
  for (let i = 0; i < boxes.length; i++) {
   const b = boxes[i];
   const d = Math.hypot(f.x - b.x, f.y - b.y, f.z - b.z);
   if (d < d1) { d2 = d1; d1 = d; b1 = b; }
   else if (d < d2) { d2 = d; }
  }
  if (!b1 || (d2 - d1) < partGap) continue;

  const kX = b1.x + b1.nx * (braidR * 0.45);
  const kY = b1.y + b1.ny * (braidR * 0.45);
  const kZ = b1.z + b1.nz * (braidR * 0.45);
  const pts = new Array(5);
  for (let j = 0; j <= 4; j++) {
   const t = j / 4;
   if (j === 0) {
    pts[0] = [f.x + f.nx * 0.002, f.y + f.ny * 0.002, f.z + f.nz * 0.002];
   } else {
    const lx = f.x + (kX - f.x) * t;
    const ly = f.y + (kY - f.y) * t;
    const lz = f.z + (kZ - f.z) * t;
    pts[j] = skull.projectOutside([lx, ly, lz], 0.006 + 0.009 * t, false);
   }
  }
  groom.addThinStrand(pts, [f.nx, f.ny, f.nz], {
   rootWidth: 0.028,
   midWidth: 0.022,
   tipWidth: 0.014,
   rgb: lockColor(baseRgb, rand, -0.06),
   rootDark: 0.58,
   followAmp: 0.0,
   uSeed: rand(),
  });
 }

 for (let idx = 0; idx < boxes.length; idx++) {
  const r = boxes[idx];
  const steps = 20;
  const elevLayer = smooth((r.y - 0.15) / 0.65);
  const tipY = targetTipY + elevLayer * 0.10 + (rand() - 0.5) * 0.10;
  const guide = traceNaturalDrape(skull, r, {
   steps,
   targetTipY: tipY,
   minDrop: 0.34,
   lift: 0.010 + elevLayer * 0.022,
   partAz,
   partStrength: 0.60,
   sweep: 0,
   clearance: braidR * (1.02 + elevLayer * 0.62),
   tuckIn: 0.05,
   spreadOut: 0.0,
   protectFace: true,
   curlShrink: tubeStyle === 'twist' ? 0.08 : 0.0,
   rand,
  });

  guide[0] = [r.x + r.nx * (braidR * 0.35), r.y + r.ny * (braidR * 0.35), r.z + r.nz * (braidR * 0.35)];

  let pts = guide;
  if (tubeStyle === 'twist' || tubeStyle === 'loc') {
   const amp = tubeStyle === 'twist' ? 0.015 : 0.012;
   const freq = tubeStyle === 'twist' ? 10 : 7;
   const ph = rand() * tau;
   pts = guide.map((pt, j) => {
    const t = j / (guide.length - 1);
    const w = amp * smooth((t - 0.20) / 0.45);
    return [pt[0] + w * sin(freq * t + ph), pt[1], pt[2] + w * cos(freq * t + ph)];
   });
  }

  groom.addFibrousBraid(pts, [r.nx, r.ny, r.nz], {
   style: tubeStyle,
   radius: braidR * (0.94 + 0.14 * rand()),
   weaveFreq: tubeStyle === 'twist' ? 24 : (tubeStyle === 'loc' ? 16 : 30),
   flatten: 1.0,
   startTaper: 0.66,
   endTaper: tubeStyle === 'loc' ? 0.65 : 0.22,
   rgb: lockColor(baseRgb, rand, elevLayer * 0.04 - 0.02),
   followAmp: 0.14 + 0.22 * length,
   followStart: 0.28,
   cuffAt: (cuffAccent && idx % 6 === 2) ? (0.48 + 0.26 * rand()) : -1,
   wisps: 1,
  }, rand);
 }
}

// ============================================================================
// Sculpted volumetric 4A-4C tight curl cluster (outward-wound twisted coiled dome rooted inside the under-cap)
// with area-weighted geometric normals smoothly blended toward the macro head outward normal to prevent
// grazing glitter while preserving tactile coiled 3D relief and crevice AO at film scale.
const _clusterPos = new Float32Array(25 * 3);
const _clusterNorm = new Float32Array(25 * 3);
const _clusterAO = new Float32Array(25);
const _clusterFollowScale = new Float32Array(25);

function blendRgbLow(a, b, t) {
 const k = clamp(t, 0, 1);
 return [
  clamp(a[0] + (b[0] - a[0]) * k, 0.002, 1),
  clamp(a[1] + (b[1] - a[1]) * k, 0.002, 1),
  clamp(a[2] + (b[2] - a[2]) * k, 0.002, 1),
 ];
}

function addCurlCluster(groom, basePos, outwardDir, macroN, opts, baseRgb, rand) {
 const {
  radius = 0.054,
  height = 0.056,
  crimp = 0.18,
  curlLean = 0.010,
  twist = 1.25,
  sides = 7,
  macroBlend = 0.45,
  rootShade = 0.44,
  tipShade = 1.22,
  rootRgb = null,
  rootTintWeight = 0.0,
  followVec = [0, 0, 0],
  uSeed = 0.5,
 } = opts;

 let [nx, ny, nz] = outwardDir;
 const nl = Math.hypot(nx, ny, nz) || 1;
 nx /= nl; ny /= nl; nz /= nl;

 let [mnx, mny, mnz] = macroN;
 const mnl = Math.hypot(mnx, mny, mnz) || 1;
 mnx /= mnl; mny /= mnl; mnz /= mnl;

 // Right-handed tangent basis (U, V, N) with U x V = +N
 const ref = Math.abs(ny) < 0.85 ? [0, 1, 0] : [1, 0, 0];
 let ux = ref[1] * nz - ref[2] * ny;
 let uy = ref[2] * nx - ref[0] * nz;
 let uz = ref[0] * ny - ref[1] * nx;
 const ul = Math.hypot(ux, uy, uz) || 1;
 ux /= ul; uy /= ul; uz /= ul;
 const vx = ny * uz - nz * uy;
 const vy = nz * ux - nx * uz;
 const vz = nx * uy - ny * ux;

 const ph0 = rand() * tau;
 const ellipPhase = rand() * tau;
 const ellip = 0.06 + 0.10 * rand();
 const leanPhase = rand() * tau;
 const twistSign = rand() < 0.5 ? 1 : -1;
 // Multiplicative warm tone variation preserves deep dark-hair hue (never flattens to grey)
 const lum = 0.88 + 0.24 * rand();
 const warm = (rand() - 0.48) * 0.16;
 const toneRgb = [
  clamp(baseRgb[0] * lum * (1 + warm * 0.18), 0.002, 1),
  clamp(baseRgb[1] * lum * (1 + warm * 0.06), 0.002, 1),
  clamp(baseRgb[2] * lum * (1 - warm * 0.14), 0.002, 1),
 ];

 const safeLean = Math.min(curlLean, Math.min(radius, height) * 0.24);
 const sink = Math.max(0.010, height * 0.22);
 const rings = [
  { h: -sink, rFrac: 1.06, twFrac: 0.0, leanFrac: 0.0, crimpAmp: crimp * 0.88, aoBase: rootShade, aoAmp: 0.05, fScale: 0.98 },
  { h: height * 0.44, rFrac: 0.98, twFrac: 0.40, leanFrac: 0.34, crimpAmp: crimp, aoBase: 0.86, aoAmp: 0.18, fScale: 1.01 },
  { h: height * 0.84, rFrac: 0.64, twFrac: 0.84, leanFrac: 0.78, crimpAmp: crimp * 0.78, aoBase: 1.06, aoAmp: 0.16, fScale: 1.05 },
 ];

 const ringCount = rings.length;
 const vLocalCount = ringCount * sides + 1;
 const apexLocal = ringCount * sides;
 const triCount = (ringCount - 1) * sides * 2 + sides;

 const bx = basePos[0], by = basePos[1], bz = basePos[2];
 let vi = 0;

 for (let r = 0; r < ringCount; r++) {
  const spec = rings[r];
  const bendA = leanPhase + twistSign * 1.40 * spec.leanFrac;
  const bendOff = safeLean * spec.leanFrac;
  const cx = bx + nx * spec.h + (ux * cos(bendA) + vx * sin(bendA)) * bendOff;
  const cy = by + ny * spec.h + (uy * cos(bendA) + vy * sin(bendA)) * bendOff;
  const cz = bz + nz * spec.h + (uz * cos(bendA) + vz * sin(bendA)) * bendOff;

  for (let s = 0; s < sides; s++) {
   const a = (tau * s) / sides;
   const aTw = a + twistSign * twist * spec.twFrac;
   const aspect = 1 + ellip * cos(2 * (a - ellipPhase));
   const groove = 0.65 * cos(2 * aTw + ph0) + 0.35 * cos(3 * aTw - ph0 * 0.65);
   const rad = radius * spec.rFrac * aspect * (1 + spec.crimpAmp * groove);
   const ca = cos(a), sa = sin(a);
   const rx = ux * ca + vx * sa;
   const ry = uy * ca + vy * sa;
   const rz = uz * ca + vz * sa;
   const k3 = vi * 3;
   _clusterPos[k3] = cx + rx * rad;
   _clusterPos[k3 + 1] = cy + ry * rad;
   _clusterPos[k3 + 2] = cz + rz * rad;
   _clusterAO[vi] = spec.aoBase + spec.aoAmp * (0.5 + 0.5 * groove);
   _clusterFollowScale[vi] = spec.fScale;
   vi++;
  }
 }

 // Rounded coiled crown apex
 {
  const bendA = leanPhase + twistSign * 1.65;
  const bendOff = safeLean * 0.96;
  const k3 = apexLocal * 3;
  _clusterPos[k3] = bx + nx * height + (ux * cos(bendA) + vx * sin(bendA)) * bendOff;
  _clusterPos[k3 + 1] = by + ny * height + (uy * cos(bendA) + vy * sin(bendA)) * bendOff;
  _clusterPos[k3 + 2] = bz + nz * height + (uz * cos(bendA) + vz * sin(bendA)) * bendOff;
  _clusterAO[apexLocal] = tipShade;
  _clusterFollowScale[apexLocal] = 1.08;
 }

 // Area-weighted exact outward face normal accumulation on the local coiled dome
 _clusterNorm.fill(0, 0, vLocalCount * 3);
 const accumTri = (i0, i1, i2) => {
  const a3 = i0 * 3, b3 = i1 * 3, c3 = i2 * 3;
  const e1x = _clusterPos[b3] - _clusterPos[a3];
  const e1y = _clusterPos[b3 + 1] - _clusterPos[a3 + 1];
  const e1z = _clusterPos[b3 + 2] - _clusterPos[a3 + 2];
  const e2x = _clusterPos[c3] - _clusterPos[a3];
  const e2y = _clusterPos[c3 + 1] - _clusterPos[a3 + 1];
  const e2z = _clusterPos[c3 + 2] - _clusterPos[a3 + 2];
  const fnx = e1y * e2z - e1z * e2y;
  const fny = e1z * e2x - e1x * e2z;
  const fnz = e1x * e2y - e1y * e2x;
  _clusterNorm[a3] += fnx; _clusterNorm[a3 + 1] += fny; _clusterNorm[a3 + 2] += fnz;
  _clusterNorm[b3] += fnx; _clusterNorm[b3 + 1] += fny; _clusterNorm[b3 + 2] += fnz;
  _clusterNorm[c3] += fnx; _clusterNorm[c3 + 1] += fny; _clusterNorm[c3 + 2] += fnz;
 };

 for (let r = 0; r < ringCount - 1; r++) {
  const row0 = r * sides;
  const row1 = (r + 1) * sides;
  for (let s = 0; s < sides; s++) {
   const sNext = (s + 1) % sides;
   accumTri(row0 + s, row0 + sNext, row1 + s);
   accumTri(row0 + sNext, row1 + sNext, row1 + s);
  }
 }
 const topRow = (ringCount - 1) * sides;
 for (let s = 0; s < sides; s++) {
  const sNext = (s + 1) % sides;
  accumTri(topRow + s, topRow + sNext, apexLocal);
 }

 // Emit into shared GroomBuffer
 groom.ensureCapacity(vLocalCount, triCount * 3);
 const baseV = groom.vCount;
 const pos = groom.pos, norm = groom.norm, col = groom.col, uv = groom.uv, fol = groom.follow, idx = groom.idx;

 for (let k = 0; k < vLocalCount; k++) {
  const k3 = k * 3;
  let gnx = _clusterNorm[k3], gny = _clusterNorm[k3 + 1], gnz = _clusterNorm[k3 + 2];
  const gl = Math.hypot(gnx, gny, gnz);
  if (gl < 1e-6) { gnx = mnx; gny = mny; gnz = mnz; }
  else { gnx /= gl; gny /= gl; gnz /= gl; }

  // Ensure local geometric normal never dips inward below the tangent plane
  const dotOut = gnx * nx + gny * ny + gnz * nz;
  if (dotOut < 0.14) {
   const push = 0.14 - dotOut;
   gnx += nx * push; gny += ny * push; gnz += nz * push;
   const gl2 = Math.hypot(gnx, gny, gnz) || 1;
   gnx /= gl2; gny /= gl2; gnz /= gl2;
  }

  // Blend local coiled relief normal toward macro head normal (cohesive light wrap, zero grazing glitter)
  let fnx = gnx * (1 - macroBlend) + mnx * macroBlend;
  let fny = gny * (1 - macroBlend) + mny * macroBlend;
  let fnz = gnz * (1 - macroBlend) + mnz * macroBlend;
  const fl = Math.hypot(fnx, fny, fnz) || 1;
  fnx /= fl; fny /= fl; fnz /= fl;

  const ao = _clusterAO[k];
  let cr = clamp(toneRgb[0] * ao, 0.002, 1);
  let cg = clamp(toneRgb[1] * ao, 0.002, 1);
  let cb = clamp(toneRgb[2] * ao, 0.002, 1);
  if (rootRgb && rootTintWeight > 0.001 && k < sides) {
   const b = blendRgbLow([cr, cg, cb], rootRgb, rootTintWeight);
   cr = b[0]; cg = b[1]; cb = b[2];
  }

  const fScale = _clusterFollowScale[k];
  const outV = groom.vCount * 3;
  const outU = groom.vCount * 2;
  pos[outV] = _clusterPos[k3];
  pos[outV + 1] = _clusterPos[k3 + 1];
  pos[outV + 2] = _clusterPos[k3 + 2];
  norm[outV] = fnx; norm[outV + 1] = fny; norm[outV + 2] = fnz;
  col[outV] = cr; col[outV + 1] = cg; col[outV + 2] = cb;
  fol[outV] = followVec[0] * fScale;
  fol[outV + 1] = followVec[1] * fScale;
  fol[outV + 2] = followVec[2] * fScale;
  uv[outU] = uSeed;
  uv[outU + 1] = k === apexLocal ? 1.0 : Math.floor(k / sides) / ringCount;
  groom.vCount++;
 }

 for (let r = 0; r < ringCount - 1; r++) {
  const row0 = baseV + r * sides;
  const row1 = baseV + (r + 1) * sides;
  for (let s = 0; s < sides; s++) {
   const sNext = (s + 1) % sides;
   const ii = groom.iCount;
   idx[ii] = row0 + s; idx[ii + 1] = row0 + sNext; idx[ii + 2] = row1 + s;
   idx[ii + 3] = row0 + sNext; idx[ii + 4] = row1 + sNext; idx[ii + 5] = row1 + s;
   groom.iCount += 6;
  }
 }
 const topBase = baseV + (ringCount - 1) * sides;
 const apexV = baseV + apexLocal;
 for (let s = 0; s < sides; s++) {
  const sNext = (s + 1) % sides;
  const ii = groom.iCount;
  idx[ii] = topBase + s; idx[ii + 1] = topBase + sNext; idx[ii + 2] = apexV;
  groom.iCount += 3;
 }
}

// ============================================================================
// BASE 5: TAPERED_CROP — Seamless Skin-to-Hair Fade Shell + Coherent Sculpted Crown + Bold Curls/Coils
// ============================================================================
function buildTaperedCrop(groom, baseRgb, cfg, skull, rand, skinRgb) {
 const { curlSpec, length, volume, fadeHeight, density, sweep, rough, bangs, frizz, seed } = cfg;

 // Type 4A–4C Tapered Crop & High-Top Fade:
 // Seamless skin-to-stubble anatomical temple/nape fade + recessed dark root cushion +
 // densely packed, outward-wound sculpted tight curl clusters (zero spiky flyaways, zero sticker edge).
 if (curlSpec.family === 4) {
  const hlMode = 'lineup';
  const highTopW = smooth((fadeHeight - 0.46) / 0.18);
  const crownTotal = 0.105 + 0.115 * volume + 0.100 * length;
  const coreDepth = crownTotal * 0.66;
  const clusterFullH = (0.044 + 0.028 * volume + 0.022 * length) * (0.94 + 0.10 * curlSpec.intensity);
  const htTopY = 0.805 + (0.16 + 0.15 * volume + 0.11 * length);
  const stubbleRgb = blendRgbLow(skinRgb, baseRgb, 0.50);
  const buzzRgb = blendRgbLow(skinRgb, baseRgb, 0.84);

  function fadeTopY(az, hl) {
   const absAz = Math.abs(az);
   const sideW = smooth((absAz - 0.52) / 0.52);
   const backW = smooth((absAz - 1.65) / 0.72);
   const sideCeiling = 0.27 + 0.30 * fadeHeight - 0.14 * backW;
   const frontCeiling = hl + 0.032 + 0.018 * fadeHeight;
   return frontCeiling * (1 - sideW) + Math.max(hl + 0.075, sideCeiling) * sideW;
  }

  function evalFadeState(y, az, hl, v) {
   const fTop = fadeTopY(az, hl);
   const span = Math.max(0.04, fTop - hl);
   const fadeT = clamp((y - hl) / span, 0, 1);
   const absAz = Math.abs(az);
   const sideW = smooth((absAz - 0.52) / 0.52);
   const rampStart = fTop - (0.020 + 0.042 * sideW);
   const rampWidth = 0.072 + 0.098 * sideW;
   const edgeEnv = smooth(v / (0.06 + 0.06 * sideW));
   const crownW = smooth((y - rampStart) / rampWidth) * edgeEnv;
   return { fTop, fadeT, sideW, crownW, edgeEnv };
  }

  function evalCropCore(s, az, v, hl) {
   const st = evalFadeState(s.y, az, hl, v);
   const edge = smooth(v / 0.07);
   const dome = 0.56 + 0.44 * smooth((s.y - 0.24) / 0.48);
   const fadePad = 0.002 + 0.010 * st.fadeT * st.fadeT;
   const macroLobe = noise3(s.x * 4.4 + seed * 0.13, s.y * 4.4, s.z * 4.4);

   // Rounded short tapered crop core
   const roundOff = -0.0015 * (1 - edge) + edge * (fadePad + coreDepth * dome * st.crownW) + 0.006 * st.crownW * macroLobe;
   const rx = s.x + s.nx * roundOff;
   const ry = s.y + s.ny * roundOff;
   const rz = s.z + s.nz * roundOff;

   if (highTopW <= 0.001) {
    return { x: rx, y: ry, z: rz, st, macroLobe, topBlend: 0 };
   }

   // Sculpted high-top fade core (blended smoothly with fadeHeight)
   const topBlend = smooth((s.y - 0.46) / 0.26);
   const htSidePad = -0.0015 * (1 - edge) + edge * (fadePad + (0.036 + 0.038 * volume) * st.crownW);
   const hx0 = s.x + s.nx * htSidePad;
   const hz0 = s.z + s.nz * htSidePad;
   const radial = Math.hypot(hx0, hz0);
   const targetTopY = htTopY - 0.045 * radial * radial;
   const hy0 = s.y * (1 - topBlend * st.crownW) + Math.max(s.y + 0.035, targetTopY) * topBlend * st.crownW;
   const disp = 0.007 * st.crownW * macroLobe;
   const hx = hx0 + s.nx * disp;
   const hy = hy0 + s.ny * disp;
   const hz = hz0 + s.nz * disp;

   return {
    x: rx + (hx - rx) * highTopW,
    y: ry + (hy - ry) * highTopW,
    z: rz + (hz - rz) * highTopW,
    st,
    macroLobe,
    topBlend,
   };
  }

  function evalFollow(px, crownW) {
   const free = crownW * (0.016 + 0.022 * length);
   return [free, free * 0.10, free * px * 0.18];
  }

  // Stage 1: Seamless Barber Fade Shell + Dark Recessed Root Cushion
  const capStartV = groom.vCount;
  const trueCapColors = [];
  groom.addSculptedCap(skull, {
   uSegs: 76,
   vSegs: 32,
   hlMode,
   minY: -0.45,
   maxY: 0.804,
   offsetFn: (s, az, v, hl) => {
    const c = evalCropCore(s, az, v, hl);
    return { x: c.x, y: c.y, z: c.z, crest: clamp(0.44 + 0.24 * c.macroLobe, 0, 1) };
   },
   colorFn: (s, az, v, hl, crest) => {
    const st = evalFadeState(s.y, az, hl, v);
    const stipple = 0.96 + 0.08 * noise3(s.x * 22 + seed, s.y * 22, s.z * 22);
    // Side/temple/nape barber fade melts cleanly from skin tone -> stubble -> close buzz
    const sideLower = st.fadeT < 0.45
     ? blendRgbLow(skinRgb, stubbleRgb, smooth(st.fadeT / 0.45))
     : blendRgbLow(stubbleRgb, buzzRgb, smooth((st.fadeT - 0.45) / 0.55));
    // Forehead lineup feathers gently right at the flush rim so there is zero hard sticker line
    const frontEdge = blendRgbLow(blendRgbLow(skinRgb, baseRgb, 0.56), baseRgb, smooth(v / 0.055));
    const lowerC = blendRgbLow(frontEdge, sideLower, st.sideW);
    // Recessed crown under-cap sits darker than cluster tops so gaps read as rich natural root AO
    const rootShade = (0.40 + 0.22 * crest) * stipple;
    const crownCoreC = [
     clamp(baseRgb[0] * rootShade, 0.002, 1),
     clamp(baseRgb[1] * rootShade, 0.002, 1),
     clamp(baseRgb[2] * rootShade, 0.002, 1),
    ];
    const finalC = blendRgbLow(
     [clamp(lowerC[0] * stipple, 0.002, 1), clamp(lowerC[1] * stipple, 0.002, 1), clamp(lowerC[2] * stipple, 0.002, 1)],
     crownCoreC,
     st.crownW
    );
    trueCapColors.push(finalC);
    return finalC;
   },
   followFn: (s, az, v, hl, px) => {
    const st = evalFadeState(s.y, az, hl, v);
    return evalFollow(px, st.crownW);
   },
  });

  // Restore deep dark-hair crevice tones (addSculptedCap clamps at 0.012 linear, which flattens dark espresso hues)
  for (let i = 0; i < trueCapColors.length; i++) {
   const c = trueCapColors[i];
   const ci = (capStartV + i) * 3;
   groom.col[ci] = c[0];
   groom.col[ci + 1] = c[1];
   groom.col[ci + 2] = c[2];
  }

  // Stage 2: Densely Packed Equal-Area Tight 4A–4C Curl Clusters (bounded budget, zero disconnected spikes)
  const golden = PI * (3 - sqrt(5));
  const totalSphereSamples = Math.round(780 + 180 * density);
  const cosMin = -0.34;
  const maxClusters = 540;
  const baseRadius = (0.052 + 0.008 * volume) * (1.02 - 0.08 * curlSpec.intensity);
  const crimpAmt = 0.14 + 0.08 * curlSpec.zigzag + 0.04 * rough;
  const placedCenters = [];
  let emitted = 0;

  for (let i = 0; i < totalSphereSamples && emitted < maxClusters; i++) {
   const u = (i + 0.5) / totalSphereSamples;
   const cosT = 1 - u * (1 - cosMin);
   const sinT = sqrt(Math.max(0, 1 - cosT * cosT));
   const phi = i * golden;
   const dx = sinT * sin(phi) + (rand() - 0.5) * 0.028;
   const dy = cosT + (rand() - 0.5) * 0.018;
   const dz = sinT * cos(phi) + (rand() - 0.5) * 0.028;
   const s = skull.surfaceFromDir(dx, dy, dz);
   const hl = Math.max(skull.hairlineY(s.az, hlMode), -0.45);
   if (s.y < hl + 0.006) continue;

   const yFrac = clamp((s.y - hl) / Math.max(0.02, 0.804 - hl), 0, 1);
   const v = 1 - Math.pow(1 - yFrac, 1 / 1.18);
   const core = evalCropCore(s, s.az, v, hl);
   const cw = core.st.crownW;
   if (cw < 0.06) continue;
   if (core.z > 0.28 && core.y < skull.browLimitY + 0.04) continue;

   // Graduated barber shoulder-to-crown scaling: tiny tight baby coils emerging out of the fade -> full crown curls
   const shoulderScale = 0.30 + 0.70 * smooth((cw - 0.06) / 0.58);
   const rScale = (0.68 + 0.32 * shoulderScale) * (0.86 + 0.28 * rand());
   const hScale = shoulderScale * (0.82 + 0.34 * rand()) * (0.94 + 0.14 * core.macroLobe);
   const clusterR = baseRadius * rScale;
   const clusterH = clusterFullH * hScale * (1 + 0.08 * frizz);

   // Smooth outward direction (tilted gently upward on flat high-top crown table + subtle curl-field flow)
   const upLift = 0.38 * core.topBlend * highTopW;
   const [cnX, cnY, cnZ] = curlNoise3(core.x * 3.8 + seed * 0.1, core.y * 3.8, core.z * 3.8);
   let odx = s.nx * (1 - upLift) + cnX * 0.14;
   let ody = s.ny * (1 - upLift) + upLift + cnY * 0.12;
   let odz = s.nz * (1 - upLift) + cnZ * 0.14;
   const odl = Math.hypot(odx, ody, odz) || 1;
   odx /= odl; ody /= odl; odz /= odl;

   let mnx = s.nx * (1 - upLift * 0.85);
   let mny = s.ny * (1 - upLift * 0.85) + upLift * 0.85;
   let mnz = s.nz * (1 - upLift * 0.85);
   const mnl = Math.hypot(mnx, mny, mnz) || 1;
   mnx /= mnl; mny /= mnl; mnz /= mnl;

   const rootTint = (1 - smooth((cw - 0.06) / 0.36)) * core.st.sideW * 0.65;
   addCurlCluster(groom, [core.x, core.y, core.z], [odx, ody, odz], [mnx, mny, mnz], {
    radius: clusterR,
    height: clusterH,
    crimp: crimpAmt,
    curlLean: clusterR * (0.18 + 0.14 * rand()),
    twist: 1.05 + 0.55 * rand(),
    sides: 7,
    macroBlend: 0.46,
    rootShade: 0.42,
    tipShade: 1.24,
    rootRgb: buzzRgb,
    rootTintWeight: rootTint,
    followVec: evalFollow(core.x, cw),
    uSeed: rand(),
   }, baseRgb, rand);
   placedCenters.push([core.x, core.y, core.z]);
   emitted++;
  }

  // Extra wall-band curl clusters for tall sculpted high-top sides (only filling sparse vertical gaps)
  if (highTopW > 0.15 && emitted < maxClusters) {
   const wallBands = highTopW > 0.60 ? 2 : 1;
   const perBand = Math.round(30 + 12 * highTopW);
   const minWallDistSq = 0.048 * 0.048;
   for (let b = 0; b < wallBands && emitted < maxClusters; b++) {
    const vBand = 0.46 + 0.22 * b;
    for (let k = 0; k < perBand && emitted < maxClusters; k++) {
     const az = ((k + 0.5 * (b % 2) + (rand() - 0.5) * 0.32) / perBand - 0.5) * tau;
     const hl = Math.max(skull.hairlineY(az, hlMode), -0.45);
     const vLat = 1 - Math.pow(1 - vBand, 1.18);
     const y = clamp(hl + (0.804 - hl) * vLat, -0.45, 0.804);
     const s = skull.surface(y, az);
     const core = evalCropCore(s, az, vBand, hl);
     const cw = core.st.crownW;
     if (cw < 0.28) continue;
     let tooClose = false;
     for (let pIdx = 0; pIdx < placedCenters.length; pIdx++) {
      const pc = placedCenters[pIdx];
      const ddx = core.x - pc[0], ddy = core.y - pc[1], ddz = core.z - pc[2];
      if (ddx * ddx + ddy * ddy + ddz * ddz < minWallDistSq) { tooClose = true; break; }
     }
     if (tooClose) continue;
     const clusterR = baseRadius * (0.84 + 0.24 * rand());
     const clusterH = clusterFullH * (0.72 + 0.26 * rand()) * (0.72 + 0.28 * highTopW);
     addCurlCluster(groom, [core.x, core.y, core.z], [s.nx, s.ny * 0.65 + 0.15, s.nz], [s.nx, s.ny, s.nz], {
      radius: clusterR,
      height: clusterH,
      crimp: crimpAmt,
      curlLean: clusterR * (0.16 + 0.12 * rand()),
      twist: 1.05 + 0.50 * rand(),
      sides: 7,
      macroBlend: 0.46,
      rootShade: 0.42,
      tipShade: 1.22,
      followVec: evalFollow(core.x, cw),
      uSeed: rand(),
     }, baseRgb, rand);
     placedCenters.push([core.x, core.y, core.z]);
     emitted++;
    }
   }
  }
  return;
 }

 // Type 1A–3C Tapered Crop / Curly Crop / Textured Quiff (preserved behavior)
 const hlMode = 'natural';
 const fadeBaseY = -0.22 + 0.62 * fadeHeight;

 function localFadeY(az) {
  return fadeBaseY + 0.08 * cos(az) - 0.10 * smooth((Math.abs(az) - 1.8) / 1.2);
 }

 const curlyCushion = 0.048 + 0.064 * volume + 0.036 * length;
 const stubbleRgb = blendRgb(skinRgb, baseRgb, 0.56);

 // Stage 1: Unified Seamless Barber Fade + Sculpted Crown Mass Cap
 groom.addSculptedCap(skull, {
  uSegs: 88,
  vSegs: 36,
  hlMode,
  minY: -0.45,
  maxY: 0.804,
  offsetFn: (s, az, v, hl) => {
   const fy = localFadeY(az);
   const span = Math.max(0.10, fy - hl);
   const fadeT = clamp((s.y - hl) / span, 0, 1);
   const above = smooth((s.y - (fy - 0.03)) / 0.15) * smooth(v / 0.27);
   const edge = smooth(v / 0.08);
   const n1 = noise3(s.x * 6.2 + seed * 0.1, s.y * 6.2, s.z * 6.2);
   const n2 = noise3(s.x * 12.0 - seed * 0.1, s.y * 12.0, s.z * 12.0);
   const lobe = 0.62 * n1 + 0.38 * n2;

   if (curlSpec.family === 3) {
    // Coherent curly crown cushion rising smoothly above the clean barber fade
    const dome = 0.72 + 0.36 * smooth((s.y - 0.28) / 0.48);
    const pad = 0.002 + 0.014 * fadeT + curlyCushion * dome * above * (0.84 + 0.28 * lobe);
    return { off: -0.001 * (1 - edge) + pad, crest: clamp(0.50 + 0.50 * lobe, 0, 1) };
   }

   // Type 1A-2C sleek tapered crop / quiff cap
   const pad = 0.002 + 0.013 * fadeT + (0.022 + 0.028 * volume) * above + 0.005 * above * lobe;
   return { off: -0.001 * (1 - edge) + pad, crest: clamp(0.50 + 0.30 * lobe, 0, 1) };
  },
  colorFn: (s, az, v, hl, crest) => {
   const fy = localFadeY(az);
   const span = Math.max(0.10, fy - hl);
   const fadeT = clamp((s.y - hl) / span, 0, 1);
   const above = smooth((s.y - (fy - 0.02)) / 0.14);
   const grain = 0.96 + 0.08 * noise3(s.x * 16 + seed, s.y * 16, s.z * 16);

   // Smooth barber gradient: skin -> soft stubble -> full deep crown hair
   const lowerC = fadeT < 0.48
    ? blendRgb(skinRgb, stubbleRgb, smooth(fadeT / 0.48))
    : blendRgb(stubbleRgb, [baseRgb[0] * 0.88, baseRgb[1] * 0.88, baseRgb[2] * 0.88], smooth((fadeT - 0.48) / 0.52));
   const crownShade = (0.56 + 0.48 * crest) * grain;
   const crownC = [baseRgb[0] * crownShade, baseRgb[1] * crownShade, baseRgb[2] * crownShade];
   return blendRgb([lowerC[0] * grain, lowerC[1] * grain, lowerC[2] * grain], crownC, above);
  },
  followFn: (s, az, v, hl, px) => {
   const fy = localFadeY(az);
   const above = smooth((s.y - fy) / 0.22);
   const free = above * (0.02 + 0.03 * length);
   return [free, free * 0.10, free * px * 0.18];
  },
 });

 // Type 3A-3C Curly Tapered Crop OR Type 1A-2C Textured Quiff
 const sweepVal = (sweep - 0.5) * 1.4;
 const guideCount = curlSpec.family === 3 ? 175 : 105;
 const topGuides = skull.sampleFollicles(guideCount, { fadeFloor: fadeBaseY - 0.03, minY: fadeBaseY - 0.04, maxY: 0.804, jitter: 0.030, apexBoost: 0.26 }, rand);

 for (const f of topGuides) {
  const fy = localFadeY(f.az);
  if (f.y < fy - 0.01) continue;
  const above = smooth((f.y - fy) / 0.18);
  const frontBoost = smooth((cos(f.az) + 0.20) / 0.90);
  const topLen = (0.14 + 0.22 * length + 0.13 * volume) * (0.48 + 0.62 * above) * (1 + 0.24 * frontBoost * bangs);
  const steps = curlSpec.family === 3 ? 9 : 8;
  const gPts = new Array(steps + 1);
  const startOff = curlSpec.family === 3 ? (0.026 + 0.030 * above) : 0.012;
  let x = f.x + f.nx * startOff, y = f.y + f.ny * startOff, z = f.z + f.nz * startOff;
  gPts[0] = [x, y, z];
  const ds = topLen / steps;
  const liftDir = curlSpec.family === 3 ? 0.72 : (0.42 + 0.44 * volume * frontBoost);
  let vx = f.nx * liftDir + sweepVal * 0.46 * (0.4 + 0.6 * above) + (rand() - 0.5) * 0.18 * rough;
  let vy = f.ny * (0.56 + 0.40 * volume) + 0.26 * frontBoost * volume;
  let vz = f.nz * liftDir + 0.32 * frontBoost * bangs - 0.08 * (1 - frontBoost);
  let vl = Math.hypot(vx, vy, vz) || 1;
  vx /= vl; vy /= vl; vz /= vl;

  for (let i = 1; i <= steps; i++) {
   const t = i / steps;
   vy -= (0.28 + 0.34 * t) * 0.16;
   vl = Math.hypot(vx, vy, vz) || 1;
   vx /= vl; vy /= vl; vz /= vl;
   x += vx * ds; y += vy * ds; z += vz * ds;
   if (z > 0.24 && Math.abs(x) < 0.44 && y < skull.browLimitY + 0.03) y = skull.browLimitY + 0.03;
   const proj = skull.projectOutside([x, y, z], 0.018, true);
   x = proj[0]; y = proj[1]; z = proj[2];
   gPts[i] = [x, y, z];
  }

  const frames = computeGuideFrames(gPts, [f.nx, f.ny, f.nz]);
  const pts = buildChildStrandPts(gPts, frames, gPts[0], curlSpec, skull, {
   clumpStrength: 0.80,
   phase: rand() * tau,
   ampScale: curlSpec.family === 3 ? (0.86 + 0.26 * rough) : (0.76 + 0.24 * rough),
   freqScale: 0.90 + 0.18 * rand(),
   twistDir: rand() < 0.5 ? 1 : -1,
   frizzAmp: 0.005,
   strandSpread: 0.004,
   clearance: 0.015,
   protectFace: true,
  });

  const wScale = 0.86 + 0.28 * rand();
  groom.addRibbonLock(pts, [f.nx, f.ny, f.nz], {
   rootWidth: (curlSpec.family === 3 ? 0.028 : 0.034) * wScale,
   midWidth: (curlSpec.family === 3 ? 0.032 : 0.040) * wScale,
   tipWidth: curlSpec.family === 3 ? 0.005 : 0.004,
   archHeight: curlSpec.family === 3 ? 0.011 : 0.010,
   rgb: lockColor(baseRgb, rand, 0.03),
   rootDark: 0.56,
   tipWarm: 1.09,
   edgeDark: 0.82,
   followAmp: 0.06 + 0.09 * length,
   followStart: 0.20,
   uSeed: rand(),
  });
 }
}

// ============================================================================
// BASE 6: LAYERED_FRINGE — Coherent Parted Mass + Multi-Tier Windswept Sculpted Locks
// ============================================================================
function buildLayeredFringe(groom, baseRgb, cfg, skull, rand) {
 const { curlSpec, length, volume, bangs, sweep, part, partStyle, rough, taper, hairLayers } = cfg;
 const partAz = partStyle === 'center' ? 0 : (part - 0.5) * 1.08;
 const enforcePart = partStyle !== 'none';
 const sweepVal = (sweep - 0.5) * 1.50;
 const baseLift = 0.026 + 0.074 * volume;
 const napeTipY = -0.32 - 0.62 * smooth(length);

 // Stage 1: Coherent sculpted parted scalp cap
 addPartedCrownCap(groom, skull, baseRgb, cfg);

 // Stage 2: 3 Graduated Multi-Tier Bands of bold windswept arched ribbon locks (~116 locks total)
 const bands = [
  { count: 42, minY: -0.42, maxY: 0.44, tipY: napeTipY, lift: baseLift * 0.56, kick: 0.12 * rough, toneLift: -0.07, w: 0.048 },
  { count: 42, minY: 0.10, maxY: 0.68, tipY: napeTipY + 0.24 + 0.18 * hairLayers, lift: baseLift * 0.90, kick: 0.16 * (0.4 + rough), toneLift: 0.01, w: 0.042 },
  { count: 34, minY: 0.46, maxY: 0.804, tipY: napeTipY + 0.46 + 0.18 * hairLayers, lift: baseLift * 1.12, kick: 0.20 * (0.5 + rough), toneLift: 0.05, w: 0.036 },
 ];

 for (let bi = 0; bi < bands.length; bi++) {
  const b = bands[bi];
  const guides = skull.sampleFollicles(b.count, { minY: b.minY, maxY: b.maxY, jitter: 0.030, apexBoost: bi === 2 ? 0.30 : 0.06 }, rand);
  for (const f of guides) {
   const isFront = cos(f.az) > 0.44 && f.y < 0.62;
   if (isFront && bi > 0 && bangs > 0.24) continue;
   const guide = traceNaturalDrape(skull, f, {
    steps: 11,
    targetTipY: b.tipY + (rand() - 0.5) * 0.14,
    minDrop: 0.20 + 0.08 * bi,
    lift: b.lift,
    partAz,
    partStrength: enforcePart ? 0.58 : 0.12,
    sweep: sweepVal * (bi === 2 ? 0.92 : 0.64),
    clearance: 0.016 + bi * 0.010,
    tuckIn: 0.02,
    spreadOut: 0.05 * rough,
    curlShrink: curlSpec.shrinkage * 0.5,
    rand,
   });
   const kicked = guide.map((pt, j) => {
    const t = j / (guide.length - 1);
    const k = Math.pow(smooth((t - 0.60) / 0.40), 1.4) * b.kick;
    const radLen = Math.hypot(pt[0], pt[2]) || 1;
    return [
     pt[0] + (pt[0] / radLen) * k * 0.40 + sweepVal * k * 0.28,
     pt[1] + k * 0.07,
     pt[2] + (pt[2] / radLen) * k * 0.40 - k * 0.12,
    ];
   });
   const frames = computeGuideFrames(kicked, [f.nx, f.ny, f.nz]);
   const pts = buildChildStrandPts(kicked, frames, kicked[0], curlSpec, skull, {
    clumpStrength: 0.78,
    phase: rand() * tau,
    ampScale: 0.70 + 0.26 * rough,
    freqScale: 0.94,
    frizzAmp: 0.005,
    strandSpread: 0.006,
    clearance: 0.014 + bi * 0.006,
    protectFace: true,
   });
   const wScale = 0.88 + 0.24 * rand();
   groom.addRibbonLock(pts, [f.nx, f.ny, f.nz], {
    rootWidth: b.w * 0.84 * wScale,
    midWidth: b.w * wScale,
    tipWidth: 0.003 + 0.003 * (1 - taper),
    archHeight: 0.011,
    rgb: lockColor(baseRgb, rand, b.toneLift),
    rootDark: 0.56,
    tipWarm: 1.09,
    edgeDark: 0.84,
    followAmp: 0.14 + 0.22 * length + 0.05 * bi,
    followStart: 0.22,
    uSeed: rand(),
   });
  }
 }

 // Stage 3: Sweeping directional sculpted fringe locks
 const bangCount = Math.round(14 + 8 * Math.max(0.25, bangs));
 for (let i = 0; i < bangCount; i++) {
  const u = (i + 0.5) / bangCount;
  const az = (u - 0.5) * 1.82;
  const dP = wrapAngle(az - partAz);
  const sideSign = dP >= 0 ? 1 : -1;
  const rootY = 0.54 + 0.20 * (1 - Math.abs(az) / 1.15) + (rand() - 0.5) * 0.03;
  const root = skull.surface(clamp(rootY, 0.44, 0.76), az);
  const len = (0.19 + 0.25 * Math.max(0.25, bangs)) * (0.76 + 0.36 * Math.abs(az));
  const minY = skull.browLimitY + 0.015 - 0.040 * bangs;
  const gPts = new Array(10);
  for (let j = 0; j <= 9; j++) {
   const t = j / 9;
   const sw = (partStyle === 'center' ? sideSign * 0.28 : sweepVal * 0.38 + sideSign * 0.16) * t * t;
   const aCurr = az + sw;
   const yCurr = Math.max(minY, root.y - len * t * (0.84 + 0.26 * t));
   const sCurr = skull.surface(yCurr, aCurr);
   const out = j === 0 ? 0.003 : (0.016 + (0.026 + 0.034 * volume) * sin(t * PI * 0.85) + 0.014 * rough * t * t);
   gPts[j] = [sCurr.x + sCurr.nx * out, yCurr, sCurr.z + sCurr.nz * out + 0.014 * sin(t * PI)];
  }
  const frames = computeGuideFrames(gPts, [root.nx, root.ny, root.nz]);
  const pts = buildChildStrandPts(gPts, frames, gPts[0], curlSpec, skull, {
   clumpStrength: 0.76,
   phase: i * 1.1,
   ampScale: 0.42,
   freqScale: 0.85,
   frizzAmp: 0.004,
   strandSpread: 0.005,
   clearance: 0.012,
   protectFace: false,
  });
  groom.addRibbonLock(pts, [root.nx, root.ny, root.nz], {
   rootWidth: 0.030,
   midWidth: 0.034,
   tipWidth: 0.003,
   archHeight: 0.009,
   rgb: lockColor(baseRgb, rand, 0.05),
   rootDark: 0.60,
   tipWarm: 1.09,
   edgeDark: 0.86,
   followAmp: 0.12 + 0.12 * bangs,
   followStart: 0.26,
   uSeed: rand(),
  });
 }
}

// ============================================================================
// MAIN ENTRYPOINT: hairdo(p, parent, tools, portrait, outline)
// Coherent film-scale hair mass + restrained readable lock/curl clusters (1 draw call).
// ============================================================================
export function hairdo(p, parent, tools, portrait, outline) {
 if (p.length === 0) return;

 const cfg = resolveHairParams(p);
 const rand = makeRng(cfg.seed);
 const skull = createSkullField(outline, p);
 const baseRgb = hexToRgb01(p.hair);
 const skinRgb = hexToRgb01(p.skin || '#d89b72');
 const groom = new GroomBuffer(28000, 84000);
 if (p.__captureHairGuides) {
  groom.captureGuides = [];
 }

 switch (cfg.hairBase) {
  case 'textured_halo':
   buildTexturedHalo(groom, baseRgb, cfg, skull, rand);
   break;
  case 'gathered_updo':
   buildGatheredUpdo(groom, baseRgb, cfg, skull, rand, skinRgb);
   break;
  case 'braided_tracks':
   buildBraidedTracks(groom, baseRgb, cfg, skull, rand);
   break;
  case 'tapered_crop':
   buildTaperedCrop(groom, baseRgb, cfg, skull, rand, skinRgb);
   break;
  case 'layered_fringe':
   buildLayeredFringe(groom, baseRgb, cfg, skull, rand);
   break;
  case 'draped_flow':
  default:
   buildDrapedFlow(groom, baseRgb, cfg, skull, rand);
   break;
 }

 const shape = groom.buildGeometry();
 const hairMat = createRealHairMaterial(p, cfg);
 if (groom.captureGuides) {
  parent.userData = {
   ...(parent.userData || {}),
   hairGuides: groom.captureGuides,
   hairConfig: {
    hair_base: cfg.hairBase,
    curl_type: cfg.curlType || '2a',
    color_hex: p.hair,
    frizz: cfg.frizz ?? 0,
    rough: cfg.rough ?? 0.5,
    shine: cfg.shine ?? 0.5,
    length: cfg.length ?? 0.3,
    taper: cfg.taper ?? 0.5,
    volume: cfg.volume ?? 0.5,
   },
  };
 }

 // Soft baked forehead contact shadow on portrait (stays attached through head turns & glTF export)
 const growth = smooth(cfg.length / 0.22);
 const posAttr = shape.attributes.position;
 const frontSamples = [];
 const step = Math.max(1, Math.floor(posAttr.count / 220));
 for (let i = 0; i < posAttr.count; i += step) {
  const x = posAttr.getX(i), y = posAttr.getY(i), z = posAttr.getZ(i);
  if (z > 0.20 && y > 0.12 && y < 0.72) frontSamples.push([x, y, z]);
 }
 const identity = portrait.geometry.morphAttributes.position[0];
 const shadowStrength = cfg.hairBase === 'braided_tracks' && cfg.braidStyle === 'cornrows' ? 0.42 : 0.72;
 tones(portrait.geometry, (x, y, z, i) => {
  x += identity.getX(i); y += identity.getY(i); z += identity.getZ(i);
  let min = 0.0256;
  if (y > 0.10 && z > 0.05 && frontSamples.length) {
   for (const [a, b, c] of frontSamples) {
    const d = (a - x) ** 2 + (b - y) ** 2 + 0.42 * (c - z) ** 2;
    if (d < min) min = d;
   }
  }
  const shade = Math.exp(-min / 0.0046) * growth * shadowStrength;
  return [1 - 0.14 * shade, 1 - 0.21 * shade, 1 - 0.22 * shade];
 });
 portrait.material.vertexColors = true;

 const layer = tools.mesh(parent, shape, hairMat);
 layer.name = 'Hair';
 return layer;
}
