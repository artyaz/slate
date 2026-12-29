import * as T from './vendor/three.module.min.js';
import { sin, cos, sqrt, PI, tau, clamp } from './mesh.mjs';
import { smooth, bell } from './surface.mjs';

export const HAIR_BASES = [
 'draped_flow',
 'textured_halo',
 'gathered_updo',
 'braided_tracks',
 'tapered_crop',
 'layered_fringe',
];

export const CURL_CODES = ['1a', '1b', '1c', '2a', '2b', '2c', '3a', '3b', '3c', '4a', '4b', '4c'];

// Deterministic fast PRNG (Mulberry32)
export function makeRng(seed) {
 let a = (Math.floor(seed * 65537) ^ 0x9e3779b9) >>> 0;
 return () => {
  a = (a + 0x6d2b79f5) >>> 0;
  let t = Math.imul(a ^ (a >>> 15), 1 | a);
  t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
  return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
 };
}

function hash3(ix, iy, iz) {
 let h = Math.imul(ix, 374761393) + Math.imul(iy, 668265263) + Math.imul(iz, 2147483647);
 h = Math.imul(h ^ (h >>> 13), 1274126177);
 return ((h ^ (h >>> 16)) >>> 0) / 4294967296;
}

export function noise3(x, y, z) {
 const ix = Math.floor(x), iy = Math.floor(y), iz = Math.floor(z);
 const fx = x - ix, fy = y - iy, fz = z - iz;
 const ux = fx * fx * (3 - 2 * fx);
 const uy = fy * fy * (3 - 2 * fy);
 const uz = fz * fz * (3 - 2 * fz);
 const n000 = hash3(ix, iy, iz), n100 = hash3(ix + 1, iy, iz);
 const n010 = hash3(ix, iy + 1, iz), n110 = hash3(ix + 1, iy + 1, iz);
 const n001 = hash3(ix, iy, iz + 1), n101 = hash3(ix + 1, iy, iz + 1);
 const n011 = hash3(ix, iy + 1, iz + 1), n111 = hash3(ix + 1, iy + 1, iz + 1);
 const nx00 = n000 + (n100 - n000) * ux;
 const nx10 = n010 + (n110 - n010) * ux;
 const nx01 = n001 + (n101 - n001) * ux;
 const nx11 = n011 + (n111 - n011) * ux;
 const nxy0 = nx00 + (nx10 - nx00) * uy;
 const nxy1 = nx01 + (nx11 - nx01) * uy;
 return (nxy0 + (nxy1 - nxy0) * uz) * 2 - 1;
}

export function curlNoise3(x, y, z, eps = 0.09) {
 const dPydz = (noise3(x + 17.3, y, z + eps) - noise3(x + 17.3, y, z - eps)) / (2 * eps);
 const dPzdy = (noise3(x - 9.1, y + eps, z + 23.4) - noise3(x - 9.1, y - eps, z + 23.4)) / (2 * eps);
 const dPzdx = (noise3(x + eps - 9.1, y, z + 23.4) - noise3(x - eps - 9.1, y, z + 23.4)) / (2 * eps);
 const dPxdz = (noise3(x, y + 31.2, z + eps) - noise3(x, y + 31.2, z - eps)) / (2 * eps);
 const dPxdy = (noise3(x, y + eps + 31.2, z) - noise3(x, y - eps + 31.2, z)) / (2 * eps);
 const dPydx = (noise3(x + eps + 17.3, y, z) - noise3(x - eps + 17.3, y, z)) / (2 * eps);
 return [dPzdy - dPydz, dPxdz - dPzdx, dPydx - dPxdy];
}

export function zWave(angle) {
 return (2 / PI) * Math.asin(Math.sin(angle) * 0.96);
}

export function wrapAngle(a) {
 return Math.atan2(sin(a), cos(a));
}

// Parse curl type ('1a'..'4c' or numeric 0..1 / 0..100) into physical parameters
// Calibrated for NON-PLASTIC matte-to-soft-sheen real keratin hair optics!
export function parseCurlType(curlType, fallbackCurl = 0.35, fallbackWaves = 0.45) {
 let idx = -1;
 if (typeof curlType === 'string') {
  idx = CURL_CODES.indexOf(curlType.trim().toLowerCase());
 } else if (typeof curlType === 'number' && Number.isFinite(curlType)) {
  const n = curlType > 1 ? curlType / 100 : curlType;
  idx = Math.round(clamp(n, 0, 1) * (CURL_CODES.length - 1));
 }
 if (idx < 0) {
  const c = clamp(0.74 * fallbackCurl + 0.26 * fallbackWaves, 0, 1);
  if (c < 0.14) idx = 0;
  else if (c < 0.23) idx = 1;
  else if (c < 0.32) idx = 2;
  else if (c < 0.42) idx = 3;
  else if (c < 0.52) idx = 4;
  else if (c < 0.61) idx = 5;
  else if (c < 0.70) idx = 6;
  else if (c < 0.77) idx = 7;
  else if (c < 0.84) idx = 8;
  else if (c < 0.90) idx = 9;
  else if (c < 0.95) idx = 10;
  else idx = 11;
 }
 const code = CURL_CODES[idx];
 const family = Math.floor(idx / 3) + 1;
 const subtype = idx % 3;
 const intensity = idx / 11;

 // Notice: high roughness + very low dielectric specular + soft warm keratin sheen = ZERO plastic look!
 const profiles = {
  '1a': { waveAmp: 0.006, waveFreq: 1.3, helixR: 0.0, helixTurns: 0, zigzag: 0, shrinkage: 0.0, volumeBoost: 0.0, roughness: 0.58, spec: 0.18, sheen: 0.26 },
  '1b': { waveAmp: 0.015, waveFreq: 1.7, helixR: 0.0, helixTurns: 0, zigzag: 0, shrinkage: 0.02, volumeBoost: 0.05, roughness: 0.60, spec: 0.17, sheen: 0.28 },
  '1c': { waveAmp: 0.026, waveFreq: 2.1, helixR: 0.0, helixTurns: 0, zigzag: 0, shrinkage: 0.04, volumeBoost: 0.10, roughness: 0.63, spec: 0.16, sheen: 0.28 },
  '2a': { waveAmp: 0.040, waveFreq: 3.0, helixR: 0.010, helixTurns: 1.0, zigzag: 0, shrinkage: 0.07, volumeBoost: 0.15, roughness: 0.65, spec: 0.15, sheen: 0.30 },
  '2b': { waveAmp: 0.055, waveFreq: 3.9, helixR: 0.018, helixTurns: 1.5, zigzag: 0, shrinkage: 0.11, volumeBoost: 0.22, roughness: 0.68, spec: 0.14, sheen: 0.31 },
  '2c': { waveAmp: 0.070, waveFreq: 4.8, helixR: 0.030, helixTurns: 2.2, zigzag: 0, shrinkage: 0.16, volumeBoost: 0.30, roughness: 0.70, spec: 0.13, sheen: 0.32 },
  '3a': { waveAmp: 0.046, waveFreq: 4.2, helixR: 0.055, helixTurns: 3.0, zigzag: 0, shrinkage: 0.22, volumeBoost: 0.40, roughness: 0.73, spec: 0.11, sheen: 0.34 },
  '3b': { waveAmp: 0.036, waveFreq: 5.2, helixR: 0.046, helixTurns: 4.5, zigzag: 0, shrinkage: 0.32, volumeBoost: 0.54, roughness: 0.76, spec: 0.10, sheen: 0.36 },
  '3c': { waveAmp: 0.024, waveFreq: 6.2, helixR: 0.036, helixTurns: 6.4, zigzag: 0.14, shrinkage: 0.44, volumeBoost: 0.68, roughness: 0.80, spec: 0.08, sheen: 0.38 },
  '4a': { waveAmp: 0.018, waveFreq: 7.4, helixR: 0.030, helixTurns: 8.5, zigzag: 0.26, shrinkage: 0.54, volumeBoost: 0.82, roughness: 0.84, spec: 0.07, sheen: 0.40 },
  '4b': { waveAmp: 0.014, waveFreq: 8.4, helixR: 0.025, helixTurns: 10.0, zigzag: 0.78, shrinkage: 0.64, volumeBoost: 0.92, roughness: 0.88, spec: 0.06, sheen: 0.42 },
  '4c': { waveAmp: 0.010, waveFreq: 9.5, helixR: 0.021, helixTurns: 11.5, zigzag: 0.92, shrinkage: 0.72, volumeBoost: 1.00, roughness: 0.91, spec: 0.05, sheen: 0.44 },
 };
 return { code, idx, family, subtype, intensity, ...profiles[code] };
}

export function resolveHairParams(p) {
 const curlSpec = parseCurlType(p.curlType, p.curl ?? 0.39, p.waves ?? 0.46);
 const length = clamp(p.length ?? 0.21, 0, 1);
 const volume = clamp(p.volume ?? 0.57, 0, 1);
 const rough = clamp(p.rough ?? 0.6, 0, 1);
 const bangs = clamp(p.bangs ?? 0.51, 0, 1);
 const density = clamp(p.density ?? 0.55, 0, 1);
 const taper = clamp(p.taper ?? 0.66, 0, 1);
 const shine = clamp(p.shine ?? 0.53, 0, 1);
 const sweep = clamp(p.sweep ?? 0.5, 0, 1);
 const part = clamp(p.part ?? 0.5, 0, 1);

 let hairBase = typeof p.hairBase === 'string' && HAIR_BASES.includes(p.hairBase) ? p.hairBase : null;
 if (!hairBase) {
  if (length < 0.20) {
   hairBase = 'tapered_crop';
  } else if (curlSpec.idx >= 8 && volume >= 0.58 && length <= 0.68) {
   hairBase = 'textured_halo';
  } else if (length < 0.39 && (rough > 0.46 || bangs > 0.48)) {
   hairBase = 'layered_fringe';
  } else {
   hairBase = 'draped_flow';
  }
 }

 const normUnit = (v, def) => {
  if (v === undefined || v === null || !Number.isFinite(v)) return def;
  return clamp(v > 1 ? v / 100 : v, 0, 1);
 };
 const normCount = (v, def, min, max, threshold = 1.01) => {
  if (v === undefined || v === null || !Number.isFinite(v)) return def;
  const raw = v < threshold ? Math.round(v * 100) : Math.round(v);
  return clamp(raw, min, max);
 };

 const braidStyle = ['cornrows', 'box_braids', 'twists', 'locs'].includes(p.braidStyle)
  ? p.braidStyle
  : (length < 0.34 ? 'cornrows' : 'box_braids');
 const defaultBraidCount = braidStyle === 'cornrows' ? 12 : (braidStyle === 'locs' ? 42 : 52);
 const braidCount = normCount(p.braidCount, defaultBraidCount, 4, 72, 0.99);
 const gatherCount = normCount(p.gatherCount, curlSpec.family === 4 ? 2 : 1, 1, 2, 0.2);
 const gatherHeight = normUnit(p.gatherHeight, 0.74);
 const fadeHeight = normUnit(p.fadeHeight, hairBase === 'tapered_crop' ? 0.52 : 0.0);
 const frizz = normUnit(p.frizz, clamp(0.15 + 0.45 * rough + 0.25 * curlSpec.intensity, 0, 1));
 const hairLayers = normUnit(p.hairLayers, clamp(0.35 + 0.45 * rough, 0, 1));
 const partStyle = ['side', 'center', 'zigzag', 'none', 'tracks'].includes(p.partStyle)
  ? p.partStyle
  : (hairBase === 'braided_tracks' ? 'tracks' : (Math.abs(part - 0.5) < 0.09 ? 'center' : 'side'));
 const tieColor = typeof p.tieColor === 'string' ? p.tieColor : null;
 const cuffAccent = Boolean(p.cuffAccent);

 return {
  hairBase,
  curlSpec,
  length,
  volume,
  rough,
  bangs,
  density,
  taper,
  shine,
  sweep,
  part,
  partStyle,
  braidStyle,
  braidCount,
  gatherCount,
  gatherHeight,
  fadeHeight,
  frizz,
  hairLayers,
  tieColor,
  cuffAccent,
  seed: (p.seed ?? 0.34) * 100 + 7.3,
 };
}

// Skull surface, hairline SDF, equal-area follicle sampler (with guaranteed crown-apex density!),
// and smooth anatomical collision projection.
export function createSkullField(outline, p) {
 const eyeY = Math.max(-0.068 + 0.132 * (p.eyeHeight ?? 0.47), 0.02);
 const browLimitY = Math.min(0.36, eyeY + 0.22);

 function surface(y, az) {
  const yc = clamp(y, -0.68, 0.804);
  const [, rx, rz, sz] = outline(yc);
  const sa = sin(az), ca = cos(az);
  const x = rx * sa;
  const z = sz + rz * ca;
  const eps = 0.015;
  const y1 = clamp(yc + eps, -0.68, 0.804);
  const y0 = clamp(yc - eps, -0.68, 0.804);
  const [, rx1, rz1, sz1] = outline(y1);
  const [, rx0, rz0, sz0] = outline(y0);
  const dy = Math.max(1e-4, y1 - y0);
  const tx = (rx1 - rx0) * sa / dy;
  const tz = ((sz1 - sz0) + (rz1 - rz0) * ca) / dy;
  const ux = rx * ca;
  const uz = -rz * sa;
  let nx = -uz;
  let ny = uz * tx - ux * tz;
  let nz = ux;
  const len = Math.hypot(nx, ny, nz);
  if (len < 1e-5) { nx = 0; ny = 1; nz = 0; }
  else { nx /= len; ny /= len; nz /= len; }
  if (yc > 0.765) {
   const blend = smooth((yc - 0.765) / 0.039);
   nx *= (1 - blend);
   ny = ny * (1 - blend) + blend;
   nz *= (1 - blend);
   const nl = Math.hypot(nx, ny, nz) || 1;
   nx /= nl; ny /= nl; nz /= nl;
  }
  return { x, y: yc, z, nx, ny, nz, rx, rz, sz };
 }

 // Project any 3D direction/point onto the skull surface using exact spherical-latitude mapping
 function surfaceFromDir(dx, dy, dz) {
  const l = Math.hypot(dx, dy, dz) || 1;
  const ny = clamp(dy / l, -0.96, 1.0);
  const az = Math.atan2(dx, dz);
  // Map unit-sphere ny in [-0.96..1.0] smoothly onto skull y in [-0.66..0.804]
  const y = clamp(0.06 + 0.744 * ny, -0.66, 0.804);
  return { ...surface(y, az), az };
 }

 // Anatomical hairline height y(az). Points with y >= hairlineY(az) are inside the scalp.
 function hairlineY(az, mode = 'natural') {
  const a = Math.abs(az);
  const front = smooth((0.95 - a) / 0.55);
  const back = smooth((a - 1.55) / 0.75);
  const templeDip = bell((a - 1.08) / 0.24);
  const overEar = bell((a - 1.52) / 0.24);
  if (mode === 'lineup') {
   const forehead = 0.43 + 0.015 * cos(a * 2.2);
   const side = 0.24 - 0.04 * templeDip + 0.04 * overEar;
   const nape = -0.36;
   return front * forehead + (1 - front) * (1 - back) * side + back * nape;
  }
  const forehead = 0.41 + 0.032 * cos(a * 2.1) - 0.014 * bell(a / 0.26);
  const side = 0.21 - 0.07 * templeDip + 0.045 * overEar;
  const nape = -0.43;
  return front * forehead + (1 - front) * (1 - back) * side + back * nape;
 }

 // Smoothly project a point outside the skull, face, neck, and upper shoulders
 function projectOutside(pt, margin = 0.014, protectFace = true) {
  let x = pt[0], y = pt[1], z = pt[2];
  if (y >= -0.66) {
   const yc = clamp(y, -0.66, 0.804);
   const [, rx, rz, sz] = outline(yc);
   const wx = Math.max(rx + margin, 0.04);
   const wz = Math.max(rz + margin, 0.04);
   const dz = z - sz;
   const r = Math.hypot(x / wx, dz / wz);
   if (r < 1.0 && r > 1e-5) {
    const scale = 1.0 / r;
    x *= scale;
    z = sz + dz * scale;
   } else if (r <= 1e-5 && yc > 0.72) {
    y = Math.max(y, 0.805 + margin);
   }
   if (protectFace && z > 0.16 && y < browLimitY && y > -0.62) {
    const frontFactor = smooth((z - 0.16) / 0.34) * smooth((browLimitY - y) / 0.20);
    const faceHalfW = 0.47 + 0.09 * smooth((y + 0.15) / 0.35);
    const ax = Math.abs(x);
    if (ax < faceHalfW) {
     const sideDir = x >= 0 ? 1 : -1;
     x += sideDir * (faceHalfW - ax) * 0.65 * frontFactor;
     const dz2 = z - sz;
     const r2 = Math.hypot(x / wx, dz2 / wz);
     if (r2 < 1.0 && r2 > 1e-5) {
      x /= r2;
      z = sz + dz2 / r2;
     }
    }
   }
  } else {
   const down = clamp((-0.66 - y) / 0.55, 0, 1);
   const neckZ = -0.05 - 0.04 * down;
   const neckRx = 0.31 + 0.42 * smooth((down - 0.38) / 0.55) + margin;
   const neckRz = 0.30 + 0.12 * smooth((down - 0.38) / 0.55) + margin;
   const dz = z - neckZ;
   const r = Math.hypot(x / neckRx, dz / neckRz);
   if (r < 1.0 && r > 1e-5) {
    x /= r;
    z = neckZ + dz / r;
   }
  }
  return [x, y, z];
 }

 // True EQUAL-AREA Fibonacci spherical sampling across the ENTIRE scalp (including the top crown apex!)
 function sampleFollicles(count, opts = {}, rand = makeRng(17)) {
  const {
   fadeFloor = -0.50,
   mode = 'natural',
   minY = -0.50,
   maxY = 0.804,
   jitter = 0.032,
   apexBoost = 0.12, // Extra fraction concentrated on the top crown dome y > 0.64 so crown NEVER thins!
  } = opts;
  const golden = PI * (3 - sqrt(5));
  const candidates = [];
  const mainTarget = Math.round(count * (1 - apexBoost));
  const totalPts = Math.max(mainTarget * 3, 900);

  for (let i = 0; i < totalPts; i++) {
   const u = (i + 0.5) / totalPts;
   // Exact equal-area sphere latitude cosTheta in [-0.82, 1.0] -> covers y = 0.804 down to y = -0.55 uniformly!
   const cosTheta = 1 - u * 1.82;
   const sinTheta = sqrt(Math.max(0, 1 - cosTheta * cosTheta));
   const phi = i * golden;
   // Add small isotropic tangential jitter on unit sphere
   const dx = sinTheta * sin(phi) + (rand() - 0.5) * jitter;
   const dy = cosTheta + (rand() - 0.5) * jitter * 0.6;
   const dz = sinTheta * cos(phi) + (rand() - 0.5) * jitter;
   const s = surfaceFromDir(dx, dy, dz);
   if (s.y < minY || s.y > maxY) continue;
   const hl = Math.max(hairlineY(s.az, mode), fadeFloor);
   if (s.y < hl) continue;
   const edgeDist = clamp((s.y - hl) / 0.24, 0, 1);
   candidates.push({
    ...s,
    elev: clamp((s.y + 0.45) / 1.25, 0, 1),
    edgeDist,
    hl,
   });
  }

  let out;
  if (candidates.length <= mainTarget) {
   out = candidates;
  } else {
   out = [];
   const step = candidates.length / mainTarget;
   for (let k = 0; k < mainTarget; k++) {
    const idx = Math.min(candidates.length - 1, Math.floor((k + 0.5 * rand()) * step));
    out.push(candidates[idx]);
   }
  }

  // Dedicated crown-apex uniform disk fill (guarantees dense real roots right at the top pole y in [0.64..0.804]!)
  const apexCount = Math.max(0, count - out.length);
  if (apexCount > 0 && maxY > 0.66) {
   for (let k = 0; k < apexCount; k++) {
    const rDisk = sqrt((k + 0.5) / apexCount) * 0.56;
    const phi = k * golden + rand() * 0.3;
    const dx = rDisk * sin(phi);
    const dz = rDisk * cos(phi);
    const dy = sqrt(Math.max(0.05, 1 - rDisk * rDisk));
    const s = surfaceFromDir(dx, dy, dz);
    if (s.y < minY || s.y > maxY) continue;
    const hl = Math.max(hairlineY(s.az, mode), fadeFloor);
    if (s.y < hl) continue;
    out.push({
     ...s,
     elev: clamp((s.y + 0.45) / 1.25, 0, 1),
     edgeDist: clamp((s.y - hl) / 0.24, 0, 1),
     hl,
    });
   }
  }
  return out;
 }

 return { surface, surfaceFromDir, hairlineY, projectOutside, sampleFollicles, eyeY, browLimitY };
}

// High-speed zero-GC TypedArray Groom Builder supporting 4,000-7,000+ ultra-thin individual strands
// with analytical cylindrical strand normals & Uint32 indices!
export class GroomBuffer {
 constructor(maxVerts = 220000, maxIndices = 660000) {
  this.capV = maxVerts;
  this.capI = maxIndices;
  this.pos = new Float32Array(maxVerts * 3);
  this.norm = new Float32Array(maxVerts * 3);
  this.col = new Float32Array(maxVerts * 3);
  this.uv = new Float32Array(maxVerts * 2);
  this.follow = new Float32Array(maxVerts * 3);
  this.idx = new Uint32Array(maxIndices);
  this.vCount = 0;
  this.iCount = 0;
  this.captureGuides = null;
  this.maxGuides = 480;
 }

 _recordGuide(pts, opts) {
  if (!this.captureGuides || this.captureGuides.length >= this.maxGuides || !Array.isArray(pts) || pts.length < 2) return;
  this.captureGuides.push({
   pts: pts.map(p => [Number(p[0].toFixed(5)), Number(p[1].toFixed(5)), Number(p[2].toFixed(5))]),
   root_width: Number((opts.rootWidth ?? 0.024).toFixed(5)),
   tip_width: Number((opts.tipWidth ?? 0.004).toFixed(5)),
   rgb: opts.rgb ? opts.rgb.map(c => Number(c.toFixed(4))) : [0.2, 0.14, 0.12],
   follow_amp: Number((opts.followAmp ?? 0.12).toFixed(4)),
  });
 }

 ensureCapacity(addV, addI) {
  if (this.vCount + addV > this.capV) {
   const newCap = Math.max(this.capV * 2, this.vCount + addV + 16384);
   const grow3 = (arr) => { const n = new Float32Array(newCap * 3); n.set(arr); return n; };
   const grow2 = (arr) => { const n = new Float32Array(newCap * 2); n.set(arr); return n; };
   this.pos = grow3(this.pos);
   this.norm = grow3(this.norm);
   this.col = grow3(this.col);
   this.follow = grow3(this.follow);
   this.uv = grow2(this.uv);
   this.capV = newCap;
  }
  if (this.iCount + addI > this.capI) {
   const newCap = Math.max(this.capI * 2, this.iCount + addI + 32768);
   const n = new Uint32Array(newCap);
   n.set(this.idx);
   this.idx = n;
   this.capI = newCap;
  }
 }

 // Add ONE ultra-thin real individual hair strand (2 verts/step with analytical cylindrical normals!)
 // pts: flat or array of [x,y,z] (length n >= 2), initB: [bx,by,bz] outward normal hint
 addThinStrand(pts, initB, opts) {
  const n = pts.length;
  if (n < 2) return;
  this._recordGuide(pts, opts);
  const {
   rootWidth = 0.011,
   midWidth = 0.0085,
   tipWidth = 0.0010,
   rgb = [0.2, 0.14, 0.12],
   rootDark = 0.50,
   tipWarm = 1.07,
   followAmp = 0.16,
   followStart = 0.22,
   uSeed = 0.5,
  } = opts;

  this.ensureCapacity(n * 2, (n - 1) * 6);
  const pos = this.pos, norm = this.norm, col = this.col, uv = this.uv, fol = this.follow, idx = this.idx;
  const baseV = this.vCount;
  const r0 = rgb[0], g0 = rgb[1], b0 = rgb[2];

  // Parallel-transport (Bishop) binormal B and lateral normal N along the thin strand
  let bx = initB[0], by = initB[1], bz = initB[2];
  let bl = Math.hypot(bx, by, bz);
  if (bl < 1e-5) { bx = 0; by = 0; bz = 1; } else { bx /= bl; by /= bl; bz /= bl; }

  let ptx = 0, pty = -1, ptz = 0;

  for (let i = 0; i < n; i++) {
   const t = i / (n - 1);
   const prev = pts[i > 0 ? i - 1 : 0];
   const next = pts[i < n - 1 ? i + 1 : n - 1];
   let tx = next[0] - prev[0], ty = next[1] - prev[1], tz = next[2] - prev[2];
   const tl = Math.hypot(tx, ty, tz);
   if (tl < 1e-6) { tx = ptx; ty = pty; tz = ptz; }
   else { tx /= tl; ty /= tl; tz /= tl; }

   if (i > 0) {
    // Rotate B minimally from prev tangent to current tangent (parallel transport)
    const ax = pty * tz - ptz * ty;
    const ay = ptz * tx - ptx * tz;
    const az = ptx * ty - pty * tx;
    const sinA = Math.hypot(ax, ay, az);
    if (sinA > 1e-5) {
     const cosA = clamp(ptx * tx + pty * ty + ptz * tz, -1, 1);
     const ux = ax / sinA, uy = ay / sinA, uz = az / sinA;
     const udb = ux * bx + uy * by + uz * bz;
     const cx = uy * bz - uz * by, cy = uz * bx - ux * bz, cz = ux * by - uy * bx;
     const omc = 1 - cosA;
     bx = bx * cosA + cx * sinA + ux * udb * omc;
     by = by * cosA + cy * sinA + uy * udb * omc;
     bz = bz * cosA + cz * sinA + uz * udb * omc;
    }
   }
   ptx = tx; pty = ty; ptz = tz;

   // Re-orthogonalize B against T
   const dotBT = bx * tx + by * ty + bz * tz;
   bx -= dotBT * tx; by -= dotBT * ty; bz -= dotBT * tz;
   bl = Math.hypot(bx, by, bz);
   if (bl < 1e-4) {
    const rx = Math.abs(ty) < 0.85 ? 0 : 1, ry = Math.abs(ty) < 0.85 ? 1 : 0;
    bx = ry * tz; by = -rx * tz; bz = rx * ty - ry * tx;
    bl = Math.hypot(bx, by, bz) || 1;
   }
   bx /= bl; by /= bl; bz /= bl;

   // Lateral width vector N = B x T
   let nx = by * tz - bz * ty;
   let ny = bz * tx - bx * tz;
   let nz = bx * ty - by * tx;
   const nl = Math.hypot(nx, ny, nz) || 1;
   nx /= nl; ny /= nl; nz /= nl;

   // Smooth width profile: rootWidth -> midWidth -> razor-fine tipWidth
   let w;
   if (t < 0.22) {
    const k = t / 0.22;
    w = rootWidth + (midWidth - rootWidth) * k;
   } else {
    const k = (t - 0.22) / 0.78;
    w = midWidth + (tipWidth - midWidth) * (k * k);
   }
   const hw = 0.5 * w;

   const p = pts[i];
   const px = p[0], py = p[1], pz = p[2];

   // Root-to-tip keratin depth shading
   const rootAO = rootDark + (1 - rootDark) * smooth(t / 0.32);
   const tipLift = 1 + (tipWarm - 1) * smooth((t - 0.58) / 0.42);
   const cr = clamp(r0 * rootAO * tipLift, 0.015, 1);
   const cg = clamp(g0 * rootAO * (1 + (tipWarm - 1) * 0.75 * smooth((t - 0.58) / 0.42)), 0.015, 1);
   const cb = clamp(b0 * rootAO * (1 + (tipWarm - 1) * 0.50 * smooth((t - 0.58) / 0.42)), 0.015, 1);

   // Dynamic FollowThrough sway (zero at root, smooth quadratic at tips)
   const free = followAmp > 0 ? Math.pow(smooth((t - followStart) / Math.max(0.05, 1 - followStart)), 1.35) : 0;
   const fx = free * followAmp;
   const fy = free * followAmp * 0.14;
   const fz = free * followAmp * px * 0.34;

   // Cylindrical curved normals across the thin strand (-42 deg left, +42 deg right)
   const lnx = bx * 0.74 - nx * 0.67, lny = by * 0.74 - ny * 0.67, lnz = bz * 0.74 - nz * 0.67;
   const rnx = bx * 0.74 + nx * 0.67, rny = by * 0.74 + ny * 0.67, rnz = bz * 0.74 + nz * 0.67;

   const vi0 = (this.vCount) * 3;
   const ui0 = (this.vCount) * 2;
   pos[vi0] = px - nx * hw; pos[vi0 + 1] = py - ny * hw; pos[vi0 + 2] = pz - nz * hw;
   norm[vi0] = lnx; norm[vi0 + 1] = lny; norm[vi0 + 2] = lnz;
   col[vi0] = cr * 0.91; col[vi0 + 1] = cg * 0.91; col[vi0 + 2] = cb * 0.91;
   fol[vi0] = fx; fol[vi0 + 1] = fy; fol[vi0 + 2] = fz;
   uv[ui0] = uSeed; uv[ui0 + 1] = t;

   const vi1 = vi0 + 3;
   const ui1 = ui0 + 2;
   pos[vi1] = px + nx * hw; pos[vi1 + 1] = py + ny * hw; pos[vi1 + 2] = pz + nz * hw;
   norm[vi1] = rnx; norm[vi1 + 1] = rny; norm[vi1 + 2] = rnz;
   col[vi1] = cr; col[vi1 + 1] = cg; col[vi1 + 2] = cb;
   fol[vi1] = fx; fol[vi1 + 1] = fy; fol[vi1 + 2] = fz;
   uv[ui1] = uSeed; uv[ui1 + 1] = t;

   this.vCount += 2;

   if (i > 0) {
    const a = baseV + (i - 1) * 2;
    const b = a + 1;
    const c = a + 2;
    const d = a + 3;
    const ii = this.iCount;
    idx[ii] = a; idx[ii + 1] = c; idx[ii + 2] = b;
    idx[ii + 3] = b; idx[ii + 4] = c; idx[ii + 5] = d;
    this.iCount += 6;
   }
  }
 }

 // Add fine fibrous braided / twisted / loc strand built from tightly woven thin tubular sub-strands
 // PLUS delicate micro-fibers spiraling along the outer weave so it reads as real braided hair, not plastic rope!
 addFibrousBraid(centerPts, initB, opts, rand) {
  const {
   style = 'braid', // 'braid' | 'twist' | 'loc'
   radius = 0.024,
   weaveFreq = 32,
   flatten = 1.0,
   startTaper = 0.58,
   endTaper = 0.22,
   rgb = [0.16, 0.12, 0.11],
   followAmp = 0.16,
   followStart = 0.26,
   cuffAt = -1,
   cuffRgb = [0.92, 0.74, 0.34],
   wisps = 4,
  } = opts;
  const n = centerPts.length;
  if (n < 3) return;
  this._recordGuide(centerPts, {
   rootWidth: (opts.radius ?? 0.024) * 2,
   tipWidth: (opts.radius ?? 0.024) * 0.5,
   rgb: opts.rgb,
   followAmp: opts.followAmp,
  });

  // Compute parallel-transport frames along centerline
  const Ns = new Array(n);
  const Bs = new Array(n);
  const Ts = new Array(n);
  let bx = initB[0], by = initB[1], bz = initB[2];
  let bl = Math.hypot(bx, by, bz) || 1;
  bx /= bl; by /= bl; bz /= bl;
  let ptx = 0, pty = -1, ptz = 0;

  const arc = new Float32Array(n);
  for (let i = 0; i < n; i++) {
   if (i > 0) {
    arc[i] = arc[i - 1] + Math.hypot(
     centerPts[i][0] - centerPts[i - 1][0],
     centerPts[i][1] - centerPts[i - 1][1],
     centerPts[i][2] - centerPts[i - 1][2]
    );
   }
   const prev = centerPts[i > 0 ? i - 1 : 0];
   const next = centerPts[i < n - 1 ? i + 1 : n - 1];
   let tx = next[0] - prev[0], ty = next[1] - prev[1], tz = next[2] - prev[2];
   const tl = Math.hypot(tx, ty, tz);
   if (tl < 1e-6) { tx = ptx; ty = pty; tz = ptz; } else { tx /= tl; ty /= tl; tz /= tl; }
   if (i > 0) {
    const ax = pty * tz - ptz * ty, ay = ptz * tx - ptx * tz, az = ptx * ty - pty * tx;
    const sinA = Math.hypot(ax, ay, az);
    if (sinA > 1e-5) {
     const cosA = clamp(ptx * tx + pty * ty + ptz * tz, -1, 1);
     const ux = ax / sinA, uy = ay / sinA, uz = az / sinA;
     const udb = ux * bx + uy * by + uz * bz;
     const cx = uy * bz - uz * by, cy = uz * bx - ux * bz, cz = ux * by - uy * bx;
     const omc = 1 - cosA;
     bx = bx * cosA + cx * sinA + ux * udb * omc;
     by = by * cosA + cy * sinA + uy * udb * omc;
     bz = bz * cosA + cz * sinA + uz * udb * omc;
    }
   }
   ptx = tx; pty = ty; ptz = tz;
   const d = bx * tx + by * ty + bz * tz;
   bx -= d * tx; by -= d * ty; bz -= d * tz;
   bl = Math.hypot(bx, by, bz) || 1;
   bx /= bl; by /= bl; bz /= bl;
   let nx = by * tz - bz * ty, ny = bz * tx - bx * tz, nz = bx * ty - by * tx;
   const nl = Math.hypot(nx, ny, nz) || 1;
   Ts[i] = [tx, ty, tz];
   Ns[i] = [nx / nl, ny / nl, nz / nl];
   Bs[i] = [bx, by, bz];
  }

  // Build woven sub-strands (3 Lissajous strands for braid, 2 helical for twist, 1 organic for loc)
  const subCount = style === 'loc' ? 1 : (style === 'twist' ? 2 : 3);
  const sides = style === 'loc' ? 6 : 4;

  for (let k = 0; k < subCount; k++) {
   const phi = (tau * k) / subCount;
   const subShade = 0.88 + 0.12 * (k / Math.max(1, subCount - 1));
   this.ensureCapacity(n * (sides + 1), (n - 1) * sides * 6);
   const baseV = this.vCount;
   const pos = this.pos, norm = this.norm, col = this.col, uv = this.uv, fol = this.follow, idx = this.idx;

   for (let i = 0; i < n; i++) {
    const t = i / (n - 1);
    const s = arc[i];
    const env = (startTaper + (1 - startTaper) * smooth(t / 0.10)) * (1 - (1 - endTaper) * smooth((t - 0.84) / 0.16));
    const r = radius * env;
    const p = centerPts[i], N = Ns[i], B = Bs[i];
    const th = s * weaveFreq + phi;
    let uOff = 0, vOff = 0, sr = r;
    if (style === 'braid') {
     uOff = r * 0.78 * sin(th);
     vOff = r * 0.42 * sin(2 * th) * flatten;
     sr = r * 0.50;
    } else if (style === 'twist') {
     uOff = r * 0.50 * cos(th);
     vOff = r * 0.50 * sin(th) * flatten;
     sr = r * 0.56;
    }
    const cx = p[0] + uOff * N[0] + vOff * B[0];
    const cy = p[1] + uOff * N[1] + vOff * B[1];
    const cz = p[2] + uOff * N[2] + vOff * B[2];

    const free = Math.pow(smooth((t - followStart) / Math.max(0.05, 1 - followStart)), 1.3);
    const fx = free * followAmp, fy = free * followAmp * 0.12, fz = free * followAmp * p[0] * 0.32;
    const weaveAO = style === 'loc' ? 0.90 : (0.70 + 0.30 * clamp(0.5 + vOff / Math.max(r * 0.45, 0.003), 0, 1));
    const shade = subShade * weaveAO * (0.78 + 0.22 * smooth(t / 0.16));

    for (let j = 0; j <= sides; j++) {
     const a = tau * (j / sides);
     const ca = cos(a), sa = sin(a);
     const bump = style === 'loc' ? (1 + 0.15 * sin(s * 22 + a) + 0.08 * cos(s * 41 - 2 * a)) : 1;
     const dirX = ca * N[0] + sa * flatten * B[0];
     const dirY = ca * N[1] + sa * flatten * B[1];
     const dirZ = ca * N[2] + sa * flatten * B[2];
     const dl = Math.hypot(dirX, dirY, dirZ) || 1;
     const vi = this.vCount * 3;
     const ui = this.vCount * 2;
     pos[vi] = cx + sr * bump * dirX;
     pos[vi + 1] = cy + sr * bump * dirY;
     pos[vi + 2] = cz + sr * bump * dirZ;
     norm[vi] = dirX / dl; norm[vi + 1] = dirY / dl; norm[vi + 2] = dirZ / dl;
     const sideS = shade * (0.86 + 0.14 * (0.5 + 0.5 * sa));
     col[vi] = clamp(rgb[0] * sideS, 0.015, 1);
     col[vi + 1] = clamp(rgb[1] * sideS, 0.015, 1);
     col[vi + 2] = clamp(rgb[2] * sideS, 0.015, 1);
     fol[vi] = fx; fol[vi + 1] = fy; fol[vi + 2] = fz;
     uv[ui] = j / sides; uv[ui + 1] = (s * 4.5) % 1;
     this.vCount++;
    }
    if (i > 0) {
     const row0 = baseV + (i - 1) * (sides + 1);
     const row1 = baseV + i * (sides + 1);
     for (let j = 0; j < sides; j++) {
      const ii = this.iCount;
      idx[ii] = row0 + j; idx[ii + 1] = row1 + j; idx[ii + 2] = row0 + j + 1;
      idx[ii + 3] = row0 + j + 1; idx[ii + 4] = row1 + j; idx[ii + 5] = row1 + j + 1;
      this.iCount += 6;
     }
    }
   }
  }

  // Add ultra-thin individual hair fibers wrapping along the braid/twist so silhouette looks genuinely fibrous!
  for (let w = 0; w < wisps; w++) {
   const phiW = (tau * w) / Math.max(1, wisps) + rand() * 0.8;
   const wPts = new Array(n);
   const rJitter = 0.92 + 0.24 * rand();
   const toneLift = 0.90 + 0.22 * rand();
   for (let i = 0; i < n; i++) {
    const t = i / (n - 1);
    const s = arc[i];
    const env = (startTaper + (1 - startTaper) * smooth(t / 0.10)) * (1 - (1 - endTaper) * smooth((t - 0.84) / 0.16));
    const r = radius * env * rJitter;
    const th = s * weaveFreq + phiW;
    const p = centerPts[i], N = Ns[i], B = Bs[i];
    const uO = style === 'braid' ? r * 0.95 * sin(th) : r * 0.88 * cos(th);
    const vO = (style === 'braid' ? r * 0.65 * sin(2 * th) : r * 0.88 * sin(th)) * flatten;
    wPts[i] = [p[0] + uO * N[0] + vO * B[0], p[1] + uO * N[1] + vO * B[1], p[2] + uO * N[2] + vO * B[2]];
   }
   this.addThinStrand(wPts, initB, {
    rootWidth: 0.0065,
    midWidth: 0.0055,
    tipWidth: 0.0012,
    rgb: [clamp(rgb[0] * toneLift, 0.02, 1), clamp(rgb[1] * toneLift, 0.02, 1), clamp(rgb[2] * toneLift, 0.02, 1)],
    rootDark: 0.72,
    tipWarm: 1.06,
    followAmp,
    followStart,
    uSeed: rand(),
   });
  }

  // Optional subtle gold cuff accent
  if (cuffAt > 0.12 && cuffAt < 0.90) {
   const ci = Math.min(n - 2, Math.max(1, Math.round(cuffAt * (n - 1))));
   const p = centerPts[ci], Tvec = Ts[ci], N = Ns[ci], B = Bs[ci];
   const cSides = 8, cLen = radius * 1.45, cRad = radius * 1.16;
   const free = Math.pow(smooth((cuffAt - followStart) / Math.max(0.05, 1 - followStart)), 1.3);
   const fx = free * followAmp, fy = free * followAmp * 0.12, fz = free * followAmp * p[0] * 0.32;
   this.ensureCapacity((cSides + 1) * 2, cSides * 6);
   const baseV = this.vCount;
   const pos = this.pos, norm = this.norm, col = this.col, uv = this.uv, fol = this.follow, idx = this.idx;
   for (let row = 0; row <= 1; row++) {
    const off = (row - 0.5) * cLen;
    for (let j = 0; j <= cSides; j++) {
     const a = tau * (j / cSides), ca = cos(a), sa = sin(a);
     const dx = ca * N[0] + sa * B[0], dy = ca * N[1] + sa * B[1], dz = ca * N[2] + sa * B[2];
     const vi = this.vCount * 3, ui = this.vCount * 2;
     pos[vi] = p[0] + Tvec[0] * off + cRad * dx;
     pos[vi + 1] = p[1] + Tvec[1] * off + cRad * dy;
     pos[vi + 2] = p[2] + Tvec[2] * off + cRad * dz;
     norm[vi] = dx; norm[vi + 1] = dy; norm[vi + 2] = dz;
     col[vi] = cuffRgb[0]; col[vi + 1] = cuffRgb[1]; col[vi + 2] = cuffRgb[2];
     fol[vi] = fx; fol[vi + 1] = fy; fol[vi + 2] = fz;
     uv[ui] = 0.5; uv[ui + 1] = 0.5;
     this.vCount++;
    }
   }
   for (let j = 0; j < cSides; j++) {
    const ii = this.iCount;
    idx[ii] = baseV + j; idx[ii + 1] = baseV + cSides + 1 + j; idx[ii + 2] = baseV + j + 1;
    idx[ii + 3] = baseV + j + 1; idx[ii + 4] = baseV + cSides + 1 + j; idx[ii + 5] = baseV + cSides + 2 + j;
    this.iCount += 6;
   }
  }
 }

 // Sculpted hairband / tie wrap around gathered hair (ponytail, afro puffs, buns)
 addHairTie(center, axis, majorR, minorR, rgb = [0.22, 0.16, 0.24]) {
  const [cx, cy, cz] = center;
  let [ax, ay, az] = axis;
  const al = Math.hypot(ax, ay, az) || 1;
  ax /= al; ay /= al; az /= al;
  const ref = Math.abs(ay) < 0.85 ? [0, 1, 0] : [1, 0, 0];
  let ux = ref[1] * az - ref[2] * ay, uy = ref[2] * ax - ref[0] * az, uz = ref[0] * ay - ref[1] * ax;
  const ul = Math.hypot(ux, uy, uz) || 1;
  ux /= ul; uy /= ul; uz /= ul;
  const vx = ay * uz - az * uy, vy = az * ux - ax * uz, vz = ax * uy - ay * ux;

  const segs = 18, tube = 8;
  this.ensureCapacity((segs + 1) * (tube + 1), segs * tube * 6);
  const baseV = this.vCount;
  const pos = this.pos, norm = this.norm, col = this.col, uv = this.uv, fol = this.follow, idx = this.idx;

  for (let i = 0; i <= segs; i++) {
   const th = tau * (i / segs), ct = cos(th), st = sin(th);
   const rx = ux * ct + vx * st, ry = uy * ct + vy * st, rz = uz * ct + vz * st;
   for (let j = 0; j <= tube; j++) {
    const ph = tau * (j / tube), cp = cos(ph), sp = sin(ph);
    const r = majorR + minorR * cp;
    const nx = rx * cp + ax * sp, ny = ry * cp + ay * sp, nz = rz * cp + az * sp;
    const vi = this.vCount * 3, ui = this.vCount * 2;
    pos[vi] = cx + rx * r + ax * minorR * sp;
    pos[vi + 1] = cy + ry * r + ay * minorR * sp;
    pos[vi + 2] = cz + rz * r + az * minorR * sp;
    norm[vi] = nx; norm[vi + 1] = ny; norm[vi + 2] = nz;
    const sh = 0.84 + 0.16 * (0.5 + 0.5 * cp);
    col[vi] = clamp(rgb[0] * sh, 0, 1); col[vi + 1] = clamp(rgb[1] * sh, 0, 1); col[vi + 2] = clamp(rgb[2] * sh, 0, 1);
    fol[vi] = 0; fol[vi + 1] = 0; fol[vi + 2] = 0;
    uv[ui] = 0.5; uv[ui + 1] = 0.5;
    this.vCount++;
   }
   if (i > 0) {
    const r0 = baseV + (i - 1) * (tube + 1);
    const r1 = baseV + i * (tube + 1);
    for (let j = 0; j < tube; j++) {
     const ii = this.iCount;
     idx[ii] = r0 + j; idx[ii + 1] = r1 + j; idx[ii + 2] = r0 + j + 1;
     idx[ii + 3] = r0 + j + 1; idx[ii + 4] = r1 + j; idx[ii + 5] = r1 + j + 1;
     this.iCount += 6;
    }
   }
  }
 }

 // Sculpted 3-vertex arched ribbon lock (left edge, raised center spine, right edge)
 // with curved cylindrical normals, subtle edge AO, and zero sub-pixel shimmer at film scale.
 addRibbonLock(pts, initB, opts = {}) {
  const n = pts.length;
  if (n < 2) return;
  this._recordGuide(pts, opts);
  const {
   rootWidth = 0.036,
   midWidth = 0.044,
   tipWidth = 0.004,
   archHeight = 0.011,
   rgb = [0.2, 0.14, 0.12],
   rootDark = 0.56,
   tipWarm = 1.08,
   edgeDark = 0.84,
   followAmp = 0.16,
   followStart = 0.22,
   uSeed = 0.5,
  } = opts;

  this.ensureCapacity(n * 3, (n - 1) * 12);
  const pos = this.pos, norm = this.norm, col = this.col, uv = this.uv, fol = this.follow, idx = this.idx;
  const baseV = this.vCount;
  const r0 = rgb[0], g0 = rgb[1], b0 = rgb[2];

  let bx = initB[0], by = initB[1], bz = initB[2];
  let bl = Math.hypot(bx, by, bz);
  if (bl < 1e-5) { bx = 0; by = 0; bz = 1; } else { bx /= bl; by /= bl; bz /= bl; }
  let ptx = 0, pty = -1, ptz = 0;

  for (let i = 0; i < n; i++) {
   const t = i / (n - 1);
   const prev = pts[i > 0 ? i - 1 : 0];
   const next = pts[i < n - 1 ? i + 1 : n - 1];
   let tx = next[0] - prev[0], ty = next[1] - prev[1], tz = next[2] - prev[2];
   const tl = Math.hypot(tx, ty, tz);
   if (tl < 1e-6) { tx = ptx; ty = pty; tz = ptz; }
   else { tx /= tl; ty /= tl; tz /= tl; }

   if (i > 0) {
    const ax = pty * tz - ptz * ty, ay = ptz * tx - ptx * tz, az = ptx * ty - pty * tx;
    const sinA = Math.hypot(ax, ay, az);
    if (sinA > 1e-5) {
     const cosA = clamp(ptx * tx + pty * ty + ptz * tz, -1, 1);
     const ux = ax / sinA, uy = ay / sinA, uz = az / sinA;
     const udb = ux * bx + uy * by + uz * bz;
     const cx = uy * bz - uz * by, cy = uz * bx - ux * bz, cz = ux * by - uy * bx;
     const omc = 1 - cosA;
     bx = bx * cosA + cx * sinA + ux * udb * omc;
     by = by * cosA + cy * sinA + uy * udb * omc;
     bz = bz * cosA + cz * sinA + uz * udb * omc;
    }
   }
   ptx = tx; pty = ty; ptz = tz;
   const d = bx * tx + by * ty + bz * tz;
   bx -= d * tx; by -= d * ty; bz -= d * tz;
   bl = Math.hypot(bx, by, bz);
   if (bl < 1e-4) {
    const rx = Math.abs(ty) < 0.85 ? 0 : 1, ry = Math.abs(ty) < 0.85 ? 1 : 0;
    bx = ry * tz; by = -rx * tz; bz = rx * ty - ry * tx;
    bl = Math.hypot(bx, by, bz) || 1;
   }
   bx /= bl; by /= bl; bz /= bl;

   let nx = by * tz - bz * ty;
   let ny = bz * tx - bx * tz;
   let nz = bx * ty - by * tx;
   const nl = Math.hypot(nx, ny, nz) || 1;
   nx /= nl; ny /= nl; nz /= nl;

   let w;
   if (t < 0.24) {
    const k = t / 0.24;
    w = rootWidth + (midWidth - rootWidth) * smooth(k);
   } else {
    const k = (t - 0.24) / 0.76;
    w = midWidth + (tipWidth - midWidth) * (k * k);
   }
   const hw = 0.5 * w;
   const arch = archHeight * (0.25 + 0.75 * sin(t * PI * 0.92)) * (1 - 0.72 * t * t);

   const p = pts[i];
   const px = p[0], py = p[1], pz = p[2];

   const rootAO = rootDark + (1 - rootDark) * smooth(t / 0.30);
   const tipLift = 1 + (tipWarm - 1) * smooth((t - 0.55) / 0.45);
   const cr = clamp(r0 * rootAO * tipLift, 0.015, 1);
   const cg = clamp(g0 * rootAO * (1 + (tipWarm - 1) * 0.78 * smooth((t - 0.55) / 0.45)), 0.015, 1);
   const cb = clamp(b0 * rootAO * (1 + (tipWarm - 1) * 0.55 * smooth((t - 0.55) / 0.45)), 0.015, 1);

   const free = followAmp > 0 ? Math.pow(smooth((t - followStart) / Math.max(0.05, 1 - followStart)), 1.35) : 0;
   const fx = free * followAmp;
   const fy = free * followAmp * 0.14;
   const fz = free * followAmp * px * 0.34;

   const lnx = bx * 0.72 - nx * 0.69, lny = by * 0.72 - ny * 0.69, lnz = bz * 0.72 - nz * 0.69;
   const rnx = bx * 0.72 + nx * 0.69, rny = by * 0.72 + ny * 0.69, rnz = bz * 0.72 + nz * 0.69;

   // Left edge
   let vi = this.vCount * 3, ui = this.vCount * 2;
   pos[vi] = px - nx * hw; pos[vi + 1] = py - ny * hw; pos[vi + 2] = pz - nz * hw;
   norm[vi] = lnx; norm[vi + 1] = lny; norm[vi + 2] = lnz;
   col[vi] = clamp(cr * edgeDark, 0.012, 1); col[vi + 1] = clamp(cg * edgeDark, 0.012, 1); col[vi + 2] = clamp(cb * edgeDark, 0.012, 1);
   fol[vi] = fx; fol[vi + 1] = fy; fol[vi + 2] = fz;
   uv[ui] = uSeed; uv[ui + 1] = t;

   // Raised center ridge
   vi += 3; ui += 2;
   pos[vi] = px + bx * arch; pos[vi + 1] = py + by * arch; pos[vi + 2] = pz + bz * arch;
   norm[vi] = bx; norm[vi + 1] = by; norm[vi + 2] = bz;
   col[vi] = clamp(cr * 1.05, 0.015, 1); col[vi + 1] = clamp(cg * 1.05, 0.015, 1); col[vi + 2] = clamp(cb * 1.05, 0.015, 1);
   fol[vi] = fx; fol[vi + 1] = fy; fol[vi + 2] = fz;
   uv[ui] = uSeed; uv[ui + 1] = t;

   // Right edge
   vi += 3; ui += 2;
   pos[vi] = px + nx * hw; pos[vi + 1] = py + ny * hw; pos[vi + 2] = pz + nz * hw;
   norm[vi] = rnx; norm[vi + 1] = rny; norm[vi + 2] = rnz;
   col[vi] = clamp(cr * (edgeDark + 0.04), 0.012, 1); col[vi + 1] = clamp(cg * (edgeDark + 0.04), 0.012, 1); col[vi + 2] = clamp(cb * (edgeDark + 0.04), 0.012, 1);
   fol[vi] = fx; fol[vi + 1] = fy; fol[vi + 2] = fz;
   uv[ui] = uSeed; uv[ui + 1] = t;

   this.vCount += 3;

   if (i > 0) {
    const a0 = baseV + (i - 1) * 3, a1 = a0 + 1, a2 = a0 + 2;
    const b0 = a0 + 3, b1 = b0 + 1, b2 = b0 + 2;
    const ii = this.iCount;
    idx[ii] = a0; idx[ii + 1] = b0; idx[ii + 2] = a1;
    idx[ii + 3] = a1; idx[ii + 4] = b0; idx[ii + 5] = b1;
    idx[ii + 6] = a1; idx[ii + 7] = b1; idx[ii + 8] = a2;
    idx[ii + 9] = a2; idx[ii + 10] = b1; idx[ii + 11] = b2;
    this.iCount += 12;
   }
  }
 }

 // Coherent sculpted scalp/crown/fade base mass directly inside the single GroomBuffer.
 // Eliminates bald scalp bleed-through and sub-pixel shimmering while preserving organic relief.
 addSculptedCap(skull, opts = {}) {
  const {
   uSegs = 56,
   vSegs = 22,
   hlMode = 'natural',
   minY = -0.46,
   maxY = 0.804,
   offsetFn = () => 0.014,
   colorFn = () => [0.2, 0.14, 0.12],
   followFn = null,
   skipQuadFn = null,
  } = opts;

  const cols = uSegs + 1, rows = vSegs + 1;
  const gridP = new Float32Array(cols * rows * 3);
  const gridC = new Float32Array(cols * rows * 3);
  const gridF = new Float32Array(cols * rows * 3);
  const gridAz = new Float32Array(cols);
  const gridV = new Float32Array(rows);

  for (let i = 0; i <= uSegs; i++) gridAz[i] = ((i / uSegs) - 0.5) * tau;
  for (let j = 0; j <= vSegs; j++) gridV[j] = j / vSegs;

  for (let j = 0; j <= vSegs; j++) {
   const v = gridV[j];
   const vLat = 1 - Math.pow(1 - v, 1.18);
   for (let i = 0; i <= uSegs; i++) {
    const az = gridAz[i];
    const hl = Math.max(skull.hairlineY(az, hlMode), minY);
    const y = clamp(hl + (maxY - hl) * vLat, -0.66, maxY);
    const s = skull.surface(y, az);
    const res = offsetFn(s, az, v, hl);
    let px, py, pz, crest = 0.5;
    if (typeof res === 'number') {
     px = s.x + s.nx * res;
     py = s.y + s.ny * res;
     pz = s.z + s.nz * res;
    } else {
     px = res.x ?? (s.x + s.nx * (res.off ?? 0.014));
     py = res.y ?? (s.y + s.ny * (res.off ?? 0.014));
     pz = res.z ?? (s.z + s.nz * (res.off ?? 0.014));
     crest = res.crest ?? 0.5;
    }
    const c = colorFn(s, az, v, hl, crest);
    const fl = followFn ? followFn(s, az, v, hl, px, py, pz) : [0, 0, 0];
    const k = (j * cols + i) * 3;
    gridP[k] = px; gridP[k + 1] = py; gridP[k + 2] = pz;
    gridC[k] = clamp(c[0], 0.012, 1); gridC[k + 1] = clamp(c[1], 0.012, 1); gridC[k + 2] = clamp(c[2], 0.012, 1);
    gridF[k] = fl[0]; gridF[k + 1] = fl[1]; gridF[k + 2] = fl[2];
   }
  }

  // Compute smooth outward normals from displaced grid neighbors (captures sculpted lobe relief!)
  const gridN = new Float32Array(cols * rows * 3);
  for (let j = 0; j <= vSegs; j++) {
   const jm = Math.max(0, j - 1), jp = Math.min(vSegs, j + 1);
   for (let i = 0; i <= uSegs; i++) {
    const im = i === 0 ? uSegs - 1 : i - 1;
    const ip = i === uSegs ? 1 : i + 1;
    const ku0 = (j * cols + im) * 3, ku1 = (j * cols + ip) * 3;
    const kv0 = (jm * cols + i) * 3, kv1 = (jp * cols + i) * 3;
    const ux = gridP[ku1] - gridP[ku0], uy = gridP[ku1 + 1] - gridP[ku0 + 1], uz = gridP[ku1 + 2] - gridP[ku0 + 2];
    const vx = gridP[kv1] - gridP[kv0], vy = gridP[kv1 + 1] - gridP[kv0 + 1], vz = gridP[kv1 + 2] - gridP[kv0 + 2];
    let nx = uy * vz - uz * vy;
    let ny = uz * vx - ux * vz;
    let nz = ux * vy - uy * vx;
    const nl = Math.hypot(nx, ny, nz);
    const k = (j * cols + i) * 3;
    if (nl < 1e-5 || j === vSegs) {
     nx = 0; ny = 1; nz = 0;
    } else {
     nx /= nl; ny /= nl; nz /= nl;
    }
    gridN[k] = nx; gridN[k + 1] = ny; gridN[k + 2] = nz;
   }
  }

  this.ensureCapacity(cols * rows, uSegs * vSegs * 6);
  const baseV = this.vCount;
  const pos = this.pos, norm = this.norm, col = this.col, uv = this.uv, fol = this.follow, idx = this.idx;

  for (let j = 0; j <= vSegs; j++) {
   const v = gridV[j];
   for (let i = 0; i <= uSegs; i++) {
    const k = (j * cols + i) * 3;
    const vi = this.vCount * 3, ui = this.vCount * 2;
    pos[vi] = gridP[k]; pos[vi + 1] = gridP[k + 1]; pos[vi + 2] = gridP[k + 2];
    norm[vi] = gridN[k]; norm[vi + 1] = gridN[k + 1]; norm[vi + 2] = gridN[k + 2];
    col[vi] = gridC[k]; col[vi + 1] = gridC[k + 1]; col[vi + 2] = gridC[k + 2];
    fol[vi] = gridF[k]; fol[vi + 1] = gridF[k + 1]; fol[vi + 2] = gridF[k + 2];
    uv[ui] = i / uSegs; uv[ui + 1] = v;
    this.vCount++;
   }
  }

  for (let j = 0; j < vSegs; j++) {
   const vMid = (j + 0.5) / vSegs;
   for (let i = 0; i < uSegs; i++) {
    const azMid = ((i + 0.5) / uSegs - 0.5) * tau;
    if (skipQuadFn && skipQuadFn(azMid, vMid)) continue;
    const a = baseV + j * cols + i;
    const b = a + 1;
    const c = a + cols;
    const d = c + 1;
    const ii = this.iCount;
    idx[ii] = a; idx[ii + 1] = b; idx[ii + 2] = c;
    idx[ii + 3] = b; idx[ii + 4] = d; idx[ii + 5] = c;
    this.iCount += 6;
   }
  }
 }

 // Organic noise-tufted 3D sculpted volume core (for 4C afro puffs, buns, crown volume cores)
 addSculptedVolume(center, radii, opts = {}) {
  const {
   uSegs = 28,
   vSegs = 16,
   lobeAmp = 0.14,
   lobeFreq = 5.2,
   seed = 1.7,
   rgb = [0.18, 0.13, 0.15],
   creviceDark = 0.58,
   crestLift = 1.08,
   followAmp = 0.06,
  } = opts;

  const [cx, cy, cz] = center;
  const [rx, ry, rz] = Array.isArray(radii) ? radii : [radii, radii, radii];
  const cols = uSegs + 1, rows = vSegs + 1;
  const gridP = new Float32Array(cols * rows * 3);
  const gridC = new Float32Array(cols * rows * 3);

  for (let j = 0; j <= vSegs; j++) {
   const v = j / vSegs;
   const theta = (1 - v) * PI;
   const st = sin(theta), ct = cos(theta);
   for (let i = 0; i <= uSegs; i++) {
    const phi = (i / uSegs) * tau;
    const dx = st * sin(phi), dy = ct, dz = st * cos(phi);
    const n1 = noise3(dx * lobeFreq + seed, dy * lobeFreq + seed * 1.3, dz * lobeFreq - seed * 0.7);
    const n2 = noise3(dx * lobeFreq * 2.1 - seed, dy * lobeFreq * 2.1 + seed, dz * lobeFreq * 2.1);
    const lobe = 0.65 * n1 + 0.35 * n2;
    const rScale = 1 + lobeAmp * lobe;
    const k = (j * cols + i) * 3;
    gridP[k] = cx + dx * rx * rScale;
    gridP[k + 1] = cy + dy * ry * rScale;
    gridP[k + 2] = cz + dz * rz * rScale;
    const crest = clamp(0.5 + 0.5 * lobe, 0, 1);
    const sh = creviceDark + (crestLift - creviceDark) * crest;
    gridC[k] = clamp(rgb[0] * sh, 0.012, 1);
    gridC[k + 1] = clamp(rgb[1] * sh, 0.012, 1);
    gridC[k + 2] = clamp(rgb[2] * sh, 0.012, 1);
   }
  }

  this.ensureCapacity(cols * rows, uSegs * vSegs * 6);
  const baseV = this.vCount;
  const pos = this.pos, norm = this.norm, col = this.col, uv = this.uv, fol = this.follow, idx = this.idx;

  for (let j = 0; j <= vSegs; j++) {
   const jm = Math.max(0, j - 1), jp = Math.min(vSegs, j + 1);
   for (let i = 0; i <= uSegs; i++) {
    const im = i === 0 ? uSegs - 1 : i - 1;
    const ip = i === uSegs ? 1 : i + 1;
    const ku0 = (j * cols + im) * 3, ku1 = (j * cols + ip) * 3;
    const kv0 = (jm * cols + i) * 3, kv1 = (jp * cols + i) * 3;
    const ux = gridP[ku1] - gridP[ku0], uy = gridP[ku1 + 1] - gridP[ku0 + 1], uz = gridP[ku1 + 2] - gridP[ku0 + 2];
    const vx = gridP[kv1] - gridP[kv0], vy = gridP[kv1 + 1] - gridP[kv0 + 1], vz = gridP[kv1 + 2] - gridP[kv0 + 2];
    let nx = uy * vz - uz * vy, ny = uz * vx - ux * vz, nz = ux * vy - uy * vx;
    const nl = Math.hypot(nx, ny, nz);
    const k = (j * cols + i) * 3;
    if (nl < 1e-5) {
     nx = 0; ny = j === vSegs ? 1 : -1; nz = 0;
    } else {
     nx /= nl; ny /= nl; nz /= nl;
    }
    const vi = this.vCount * 3, ui = this.vCount * 2;
    pos[vi] = gridP[k]; pos[vi + 1] = gridP[k + 1]; pos[vi + 2] = gridP[k + 2];
    norm[vi] = nx; norm[vi + 1] = ny; norm[vi + 2] = nz;
    col[vi] = gridC[k]; col[vi + 1] = gridC[k + 1]; col[vi + 2] = gridC[k + 2];
    fol[vi] = followAmp; fol[vi + 1] = followAmp * 0.14; fol[vi + 2] = followAmp * gridP[k] * 0.28;
    uv[ui] = i / uSegs; uv[ui + 1] = j / vSegs;
    this.vCount++;
   }
  }

  for (let j = 0; j < vSegs; j++) {
   for (let i = 0; i < uSegs; i++) {
    const a = baseV + j * cols + i;
    const b = a + 1;
    const c = a + cols;
    const d = c + 1;
    const ii = this.iCount;
    idx[ii] = a; idx[ii + 1] = b; idx[ii + 2] = c;
    idx[ii + 3] = b; idx[ii + 4] = d; idx[ii + 5] = c;
    this.iCount += 6;
   }
  }
 }

 buildGeometry() {
  const g = new T.BufferGeometry();
  const vc = this.vCount;
  const ic = this.iCount;
  if (vc === 0 || ic === 0) {
   this.pos[0] = 0; this.pos[1] = 0.8; this.pos[2] = 0;
   this.pos[3] = 0.001; this.pos[4] = 0.8; this.pos[5] = 0;
   this.pos[6] = 0; this.pos[7] = 0.801; this.pos[8] = 0;
   this.norm[1] = 1; this.norm[4] = 1; this.norm[7] = 1;
   this.col.fill(1, 0, 9);
   this.idx[0] = 0; this.idx[1] = 1; this.idx[2] = 2;
   this.vCount = 3; this.iCount = 3;
  }
  const v3 = this.vCount * 3;
  const v2 = this.vCount * 2;
  const pArr = this.pos.subarray(0, v3);
  const nArr = this.norm.subarray(0, v3);
  const cArr = this.col.subarray(0, v3);
  const uArr = this.uv.subarray(0, v2);
  const fArr = this.follow.subarray(0, v3);
  const iArr = this.idx.subarray(0, this.iCount);

  // Sanitize finite safety (guaranteed by math, double-checked cleanly)
  for (let i = 0; i < v3; i++) {
   if (!Number.isFinite(pArr[i])) pArr[i] = 0;
   if (!Number.isFinite(nArr[i])) nArr[i] = i % 3 === 1 ? 1 : 0;
   if (!Number.isFinite(fArr[i])) fArr[i] = 0;
  }

  g.setAttribute('position', new T.BufferAttribute(pArr.slice(), 3));
  g.setAttribute('normal', new T.BufferAttribute(nArr.slice(), 3));
  g.setAttribute('color', new T.BufferAttribute(cArr.slice(), 3));
  g.setAttribute('uv', new T.BufferAttribute(uArr.slice(), 2));
  g.setIndex(new T.BufferAttribute(iArr.slice(), 1));
  g.morphTargetsRelative = true;
  const sway = new T.BufferAttribute(fArr.slice(), 3);
  sway.name = 'FollowThrough';
  g.morphAttributes.position = [sway];
  return g;
 }
}

// Compute parallel-transport frame arrays along a guide curve for fast child-strand clumping & curling
export function computeGuideFrames(pts, initB) {
 const n = pts.length;
 const Ns = new Array(n);
 const Bs = new Array(n);
 const arc = new Float32Array(n);
 let bx = initB[0], by = initB[1], bz = initB[2];
 let bl = Math.hypot(bx, by, bz) || 1;
 bx /= bl; by /= bl; bz /= bl;
 let ptx = 0, pty = -1, ptz = 0;

 for (let i = 0; i < n; i++) {
  if (i > 0) {
   arc[i] = arc[i - 1] + Math.hypot(
    pts[i][0] - pts[i - 1][0],
    pts[i][1] - pts[i - 1][1],
    pts[i][2] - pts[i - 1][2]
   );
  }
  const prev = pts[i > 0 ? i - 1 : 0];
  const next = pts[i < n - 1 ? i + 1 : n - 1];
  let tx = next[0] - prev[0], ty = next[1] - prev[1], tz = next[2] - prev[2];
  const tl = Math.hypot(tx, ty, tz);
  if (tl < 1e-6) { tx = ptx; ty = pty; tz = ptz; } else { tx /= tl; ty /= tl; tz /= tl; }
  if (i > 0) {
   const ax = pty * tz - ptz * ty, ay = ptz * tx - ptx * tz, az = ptx * ty - pty * tx;
   const sinA = Math.hypot(ax, ay, az);
   if (sinA > 1e-5) {
    const cosA = clamp(ptx * tx + pty * ty + ptz * tz, -1, 1);
    const ux = ax / sinA, uy = ay / sinA, uz = az / sinA;
    const udb = ux * bx + uy * by + uz * bz;
    const cx = uy * bz - uz * by, cy = uz * bx - ux * bz, cz = ux * by - uy * bx;
    const omc = 1 - cosA;
    bx = bx * cosA + cx * sinA + ux * udb * omc;
    by = by * cosA + cy * sinA + uy * udb * omc;
    bz = bz * cosA + cz * sinA + uz * udb * omc;
   }
  }
  ptx = tx; pty = ty; ptz = tz;
  const d = bx * tx + by * ty + bz * tz;
  bx -= d * tx; by -= d * ty; bz -= d * tz;
  bl = Math.hypot(bx, by, bz);
  if (bl < 1e-4) {
   const rx = Math.abs(ty) < 0.85 ? 0 : 1, ry = Math.abs(ty) < 0.85 ? 1 : 0;
   bx = ry * tz; by = -rx * tz; bz = rx * ty - ry * tx;
   bl = Math.hypot(bx, by, bz) || 1;
  }
  bx /= bl; by /= bl; bz /= bl;
  let nx = by * tz - bz * ty, ny = bz * tx - bx * tz, nz = bx * ty - by * tx;
  const nl = Math.hypot(nx, ny, nz) || 1;
  Ns[i] = [nx / nl, ny / nl, nz / nl];
  Bs[i] = [bx, by, bz];
 }
 return { Ns, Bs, arc, totalLen: Math.max(arc[n - 1], 0.01) };
}

// Spawn ONE ultra-thin child hair strand from a guide curve + local root offset + curl/wave/helix operator!
// Roots spread evenly across the skin cell (100% scalp coverage!), then smoothly clump along the lock!
export function buildChildStrandPts(guidePts, guideFrames, childRoot, curlSpec, skull, opts) {
 const {
  clumpStrength = 0.62,
  phase = 0,
  ampScale = 1.0,
  freqScale = 1.0,
  twistDir = 1,
  frizzAmp = 0.014,
  strandSpread = 0.016,
  spreadAngle = 0,
  clearance = 0.012,
  protectFace = true,
 } = opts;

 const n = guidePts.length;
 const out = new Array(n);
 const { Ns, Bs, arc, totalLen } = guideFrames;

 // Root offset vector from guide[0] to child's actual follicle on the skin
 const g0 = guidePts[0];
 const rx = childRoot[0] - g0[0];
 const ry = childRoot[1] - g0[1];
 const rz = childRoot[2] - g0[2];
 const spCos = cos(spreadAngle), spSin = sin(spreadAngle);

 for (let i = 0; i < n; i++) {
  const t = i / (n - 1);
  const s = arc[i] / totalLen;
  const g = guidePts[i];
  const N = Ns[i], B = Bs[i];

  // Root-to-tip clump attraction: stays spread across skin at t=0, smoothly joins guide clump toward tip!
  const rootCarry = 1 - clumpStrength * smooth(t / 0.55);
  // Subtle organic spread within the lock so individual thin hairs stay visibly separate!
  const intraSpread = strandSpread * (0.35 + 0.65 * smooth(t / 0.35)) * (1 - 0.30 * t * t);
  let x = g[0] + rx * rootCarry + (spCos * N[0] + spSin * B[0]) * intraSpread;
  let y = g[1] + ry * rootCarry + (spCos * N[1] + spSin * B[1]) * intraSpread;
  let z = g[2] + rz * rootCarry + (spCos * N[2] + spSin * B[2]) * intraSpread;

  // Apply Type 1A-4C curl/wave/helix/zigzag math
  const env = smooth(s / 0.14) * (1 - 0.14 * smooth((s - 0.86) / 0.14));
  let offN = 0, offB = 0;
  if (curlSpec.family === 1) {
   const w = curlSpec.waveAmp * ampScale * env;
   offN = w * sin(curlSpec.waveFreq * freqScale * PI * s + phase);
   offB = w * 0.4 * cos(curlSpec.waveFreq * freqScale * PI * s * 0.7 + phase);
  } else if (curlSpec.family === 2) {
   const ang = (curlSpec.waveFreq * freqScale * totalLen * 2.1) * s + phase;
   const wa = curlSpec.waveAmp * ampScale * env;
   offN = wa * sin(ang);
   offB = (wa * 0.46 + curlSpec.helixR * ampScale * env) * cos(ang * 0.94);
  } else if (curlSpec.family === 3) {
   const turns = Math.max(1.5, curlSpec.helixTurns * freqScale * clamp(totalLen * 0.95, 0.45, 1.8));
   const ang = twistDir * tau * turns * s + phase;
   const r = curlSpec.helixR * ampScale * env * (0.72 + 0.36 * s);
   offN = r * cos(ang);
   offB = r * sin(ang);
   if (curlSpec.zigzag > 0) offN += r * curlSpec.zigzag * 0.35 * zWave(ang * 1.5);
  } else {
   const turns = Math.max(2.2, curlSpec.helixTurns * freqScale * clamp(totalLen * 1.05, 0.5, 2.0));
   const ang = twistDir * tau * turns * s + phase;
   const r = curlSpec.helixR * ampScale * env;
   const zz = curlSpec.zigzag;
   offN = r * ((1 - zz * 0.65) * cos(ang) + zz * 0.85 * zWave(ang));
   offB = r * ((1 - zz * 0.65) * sin(ang) + zz * 0.85 * zWave(ang + PI * 0.5));
  }

  // Fine organic frizz micro-variation
  if (frizzAmp > 0.001 && i > 0) {
   const fEnv = frizzAmp * smooth(t / 0.25);
   offN += fEnv * sin(t * 17.3 + phase * 2.7);
   offB += fEnv * cos(t * 14.1 - phase * 1.9);
  }

  x += offN * N[0] + offB * B[0];
  y += offN * N[1] + offB * B[1];
  z += offN * N[2] + offB * B[2];

  out[i] = i === 0 ? [childRoot[0], childRoot[1], childRoot[2]] : skull.projectOutside([x, y, z], clearance, protectFace);
 }
 return out;
}
