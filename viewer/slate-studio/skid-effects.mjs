// Deterministic, terrain-conforming surface response for directed braking skids
// (`actorPlan.stops`) in Slate Studio FilmStage.
//
// Renders three restrained, scene-matched physical layers:
//   1. Terrain-conforming scuff furrow (darkened churned groove + subtle raised earth rim)
//   2. Small angular earth/grit flecks kicked from the lead shoe on closed-form ballistic arcs
//   3. Brief, ground-hugging wispy contact dust (no generic smoke rings or HUD)
//
// Pure function of `frame`: supports arbitrary/reverse seeks and parallel worker captures
// with bounded memory/draw-call budgets and clean GPU disposal.

import * as T from 'three';
import {
  evaluateTerrain,
  evaluateTerrainHeight,
  evaluateTerrainNormal,
} from './terrain.mjs';
import { sampleActor } from './locomotion.mjs';

const DEG = Math.PI / 180;
const TAU = Math.PI * 2;
const GRAVITY = 19.5; // Scaled to Slate rig height (~4.3u ≈ 1.8m => ~23 u/s² effective)

export const SKID_EFFECT_LIMITS = Object.freeze({
  MAX_STOPS: 8,
  MAX_PATH_SAMPLES: 17,
  SCUFF_LENGTH_SEGMENTS: 16,
  SCUFF_CROSS_COLS: 5,
  MAX_FLECKS_PER_STOP: 36,
  MAX_CATCH_FLECKS: 6,
  MAX_PUFFS_PER_STOP: 14,
  MAX_CATCH_PUFFS: 3,
  MIN_SLIP_DISTANCE: 0.06,
});

// ============================================================================
// Pure Deterministic Math & Hashing
// ============================================================================

function clamp(x, lo = 0, hi = 1) {
  return Math.max(lo, Math.min(hi, x));
}

function lerp(a, b, t) {
  return a + (b - a) * t;
}

function smoothstep(x) {
  const t = clamp(x, 0, 1);
  return t * t * (3 - 2 * t);
}

function quintic(t) {
  return t * t * t * (t * (t * 6 - 15) + 10);
}

function isFiniteNum(v) {
  return typeof v === 'number' && Number.isFinite(v);
}

function hashString(str) {
  let h = 2166136261 >>> 0;
  const s = String(str || '');
  for (let i = 0; i < s.length; i++) {
    h ^= s.charCodeAt(i);
    h = Math.imul(h, 16777619) >>> 0;
  }
  return h >>> 0;
}

function makeRng(seed) {
  let a = (seed >>> 0) || 1;
  return () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = Math.imul(a ^ (a >>> 15), 1 | a);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

function hash2d(ix, iy, seed) {
  let h = (Math.imul(ix | 0, 374761393) + Math.imul(iy | 0, 668265263) + Math.imul(seed >>> 0, 1442695041)) >>> 0;
  h = Math.imul((h ^ (h >>> 13)) >>> 0, 1274126177) >>> 0;
  h = (h ^ (h >>> 16)) >>> 0;
  return h / 4294967296;
}

function valueNoise2d(x, y, seed) {
  const x0 = Math.floor(x);
  const y0 = Math.floor(y);
  const fx = quintic(x - x0);
  const fy = quintic(y - y0);
  const a = hash2d(x0, y0, seed);
  const b = hash2d(x0 + 1, y0, seed);
  const c = hash2d(x0, y0 + 1, seed);
  const d = hash2d(x0 + 1, y0 + 1, seed);
  return lerp(lerp(a, b, fx), lerp(c, d, fx), fy);
}

function hexToRgb01(hex, fallback = [0.35, 0.34, 0.31]) {
  const c = String(hex || '').replace(/^#/, '');
  if (!/^[0-9a-fA-F]{6}$/.test(c)) return fallback;
  const n = parseInt(c, 16);
  return [((n >> 16) & 255) / 255, ((n >> 8) & 255) / 255, (n & 255) / 255];
}

function rgbLum(rgb) {
  return 0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2];
}

function lerpRgb(a, b, t) {
  const u = clamp(t, 0, 1);
  return [a[0] + (b[0] - a[0]) * u, a[1] + (b[1] - a[1]) * u, a[2] + (b[2] - a[2]) * u];
}

function scaleRgb(rgb, k) {
  return [clamp(rgb[0] * k, 0, 1), clamp(rgb[1] * k, 0, 1), clamp(rgb[2] * k, 0, 1)];
}

function rgbToThreeColor(rgb) {
  const col = new T.Color();
  col.setRGB(clamp(rgb[0], 0, 1), clamp(rgb[1], 0, 1), clamp(rgb[2], 0, 1), T.SRGBColorSpace);
  return col;
}

// ============================================================================
// Stop Event Normalization & Terrain Suitability
// ============================================================================

/**
 * Validate and normalize a single directed stop event from `actorPlan.stops`.
 * Returns `null` for malformed or zero-intensity events.
 */
export function normalizeStopEvent(raw) {
  if (!raw || typeof raw !== 'object') return null;
  const plantFrame = Number(raw.plant_frame);
  const skidEndFrame = Number(raw.skid_end_frame);
  if (!isFiniteNum(plantFrame) || !isFiniteNum(skidEndFrame)) return null;
  if (skidEndFrame <= plantFrame) return null;

  const rawIntensity = raw.intensity === undefined || raw.intensity === null ? 0.75 : Number(raw.intensity);
  if (!isFiniteNum(rawIntensity) || rawIntensity <= 0) return null;
  const intensity = clamp(rawIntensity, 0.05, 1.0);

  const skidSpan = skidEndFrame - plantFrame;
  const rawCatch = raw.catch_frame !== undefined && raw.catch_frame !== null ? Number(raw.catch_frame) : NaN;
  const catchFrame = isFiniteNum(rawCatch) && rawCatch >= skidEndFrame
    ? rawCatch
    : skidEndFrame + Math.max(2, Math.round(skidSpan * 0.45));

  const rawSettle = raw.settle_frame !== undefined && raw.settle_frame !== null ? Number(raw.settle_frame) : NaN;
  const settleFrame = isFiniteNum(rawSettle) && rawSettle >= catchFrame
    ? rawSettle
    : catchFrame + Math.max(4, Math.round(skidSpan * 0.75));

  const footStr = String(raw.lead_foot || 'right').toLowerCase().trim();
  const leadFoot = footStr === 'left' ? 'left' : 'right';

  return {
    plant_frame: plantFrame,
    skid_end_frame: skidEndFrame,
    catch_frame: catchFrame,
    settle_frame: settleFrame,
    lead_foot: leadFoot,
    intensity,
  };
}

/**
 * Inspect terrain spec & scene data at `(x, z)` to decide whether a ground skid
 * is physically appropriate and derive scene-matched earth/grit/dust colors.
 */
export function evaluateTerrainSuitability(terrainSpec, x, z, sceneData = null) {
  if (!terrainSpec || typeof terrainSpec !== 'object') {
    return { suitable: false, reason: 'no_terrain' };
  }
  if (!isFiniteNum(x) || !isFiniteNum(z)) {
    return { suitable: false, reason: 'invalid_coords' };
  }

  const sizeX = isFiniteNum(terrainSpec.size_x) ? terrainSpec.size_x : 40;
  const sizeZ = isFiniteNum(terrainSpec.size_z) ? terrainSpec.size_z : 48;
  if (Math.abs(x) > sizeX * 0.52 || Math.abs(z) > sizeZ * 0.52) {
    return { suitable: false, reason: 'out_of_bounds' };
  }

  const sample = evaluateTerrain(terrainSpec, x, z);
  const normal = evaluateTerrainNormal(terrainSpec, x, z);
  const height = sample.height;
  const pathWeight = clamp(sample.pathWeight, 0, 1);
  if (!isFiniteNum(height) || !normal.every(isFiniteNum)) {
    return { suitable: false, reason: 'non_finite_terrain' };
  }

  const waterLevel = sceneData?.water_level;
  if (isFiniteNum(waterLevel) && height <= waterLevel + 0.04) {
    return { suitable: false, reason: 'submerged', height, normal, pathWeight };
  }

  const biome = terrainSpec.biome || {};
  const scatter = terrainSpec.scatter || {};
  const atmo = terrainSpec.atmosphere || {};
  const slopeThresh = clamp(biome.slope_threshold ?? 0.45, 0.08, 0.9);
  const steepness = clamp(1 - clamp(normal[1], 0, 1), 0, 1);
  const maxSkidSteep = Math.min(0.58, slopeThresh + 0.14);
  if (steepness > maxSkidSteep) {
    return { suitable: false, reason: 'too_steep', height, normal, pathWeight, steepness };
  }

  // Sample local surface RGB matching `terrain.mjs` biome blending
  const flatC = hexToRgb01(biome.flat_color, [0.18, 0.24, 0.20]);
  const pathC = hexToRgb01(biome.path_color, [0.44, 0.41, 0.36]);
  const slopeC = hexToRgb01(biome.slope_color, [0.28, 0.32, 0.34]);
  const cliffC = hexToRgb01(biome.cliff_color, [0.20, 0.23, 0.28]);
  const lowC = hexToRgb01(biome.low_color, [0.10, 0.16, 0.22]);
  const highC = hexToRgb01(biome.high_color, [0.46, 0.52, 0.54]);
  const rockC = hexToRgb01(scatter.rock_color, lerpRgb(slopeC, highC, 0.35));

  const flatLum = rgbLum(flatC);
  const pathLum = rgbLum(pathC);
  let pathCrownC = pathC;
  if (Math.abs(pathLum - flatLum) < 0.14) {
    const liftTarget = [
      clamp(Math.max(pathC[0] * 1.48 + 0.06, highC[0] * 0.95), 0, 1),
      clamp(Math.max(pathC[1] * 1.42 + 0.05, highC[1] * 0.88), 0, 1),
      clamp(Math.max(pathC[2] * 1.32 + 0.04, highC[2] * 0.78), 0, 1),
    ];
    pathCrownC = lerpRgb(pathC, liftTarget, 0.68);
  } else {
    pathCrownC = lerpRgb(pathC, highC, 0.18);
  }

  const slopeBlend = clamp((steepness - slopeThresh * 0.45) / Math.max(0.05, slopeThresh * 0.75), 0, 1);
  const cliffBlend = clamp((steepness - slopeThresh) / Math.max(0.08, 1 - slopeThresh), 0, 1);
  const corePath = smoothstep((pathWeight - 0.38) / 0.56);
  const pathTread = lerpRgb(pathC, pathCrownC, 0.35 + corePath * 0.65);

  let surfaceRgb = lerpRgb(flatC, pathTread, pathWeight * (1 - cliffBlend));
  surfaceRgb = lerpRgb(surfaceRgb, slopeC, slopeBlend * 0.85 * (1 - pathWeight * 0.84));
  surfaceRgb = lerpRgb(surfaceRgb, cliffC, cliffBlend);

  const lowElev = biome.low_elevation ?? -4.0;
  const highElev = biome.high_elevation ?? 3.5;
  if (height < lowElev) {
    surfaceRgb = lerpRgb(surfaceRgb, lowC, clamp((lowElev - height) / 6.0, 0, 1) * 0.82);
  } else if (height > highElev) {
    surfaceRgb = lerpRgb(surfaceRgb, highC, clamp((height - highElev) / 4.0, 0, 1) * 0.58);
  }

  // Classify dark/nocturnal lighting using linear luminance (matching `terrain.mjs::classifyAtmosphere`)
  // so flecks and dust remain subtly legible against dark earth/night scenes.
  const skyTopRgb = hexToRgb01(atmo.sky_top_hex, [0.04, 0.07, 0.14]);
  const skyHorRgb = hexToRgb01(atmo.sky_horizon_hex, [0.22, 0.31, 0.42]);
  const skyTopLin = rgbToThreeColor(skyTopRgb);
  const skyHorLin = rgbToThreeColor(skyHorRgb);
  const topLinLum = 0.2126 * skyTopLin.r + 0.7152 * skyTopLin.g + 0.0722 * skyTopLin.b;
  const horLinLum = 0.2126 * skyHorLin.r + 0.7152 * skyHorLin.g + 0.0722 * skyHorLin.b;
  const moonRgb = hexToRgb01(atmo.moon_color_hex, [0.80, 0.86, 0.92]);
  const rimRgb = hexToRgb01(atmo.rim_color_hex, [0.66, 0.78, 0.86]);
  const moodStr = String(sceneData?.lighting_mood || '');
  const isDarkScene =
    (topLinLum < 0.055 && (horLinLum < 0.14 || (topLinLum < 0.018 && (atmo.star_density ?? 0) > 0.25))) ||
    /(night|moon|dark|midnight|noir)/i.test(moodStr);

  // Scuff groove: darkened damp churned earth under surface crust
  const umberBias = [0.24, 0.20, 0.17];
  const grooveRgb = lerpRgb(scaleRgb(surfaceRgb, isDarkScene ? 0.46 : 0.42), umberBias, 0.18);

  // Scuff displaced rim / toe berm: lighter crushed mineral earth catching directional light
  const mineralBase = lerpRgb(pathCrownC, rockC, 0.35);
  const rimLightTarget = isDarkScene
    ? lerpRgb(mineralBase, moonRgb, 0.22)
    : lerpRgb(mineralBase, highC, 0.28);
  const rimRgbCol = lerpRgb(surfaceRgb, rimLightTarget, isDarkScene ? 0.54 : 0.42);

  // Grit fleck palette: varied earth clods + mineral stone chips
  const darkClod = lerpRgb(scaleRgb(surfaceRgb, 0.58), umberBias, 0.22);
  const midEarth = lerpRgb(surfaceRgb, pathC, 0.45);
  const mineralChip = lerpRgb(rockC, pathCrownC, 0.5);
  const lightPebble = isDarkScene
    ? lerpRgb(mineralChip, moonRgb, 0.28)
    : lerpRgb(mineralChip, [0.85, 0.82, 0.76], 0.22);

  // Contact dust: dry pulverized mineral earth harmonized with scene light
  const dryEarth = lerpRgb(lerpRgb(surfaceRgb, pathCrownC, 0.62), rockC, 0.22);
  const dustRgb = isDarkScene
    ? lerpRgb(dryEarth, lerpRgb(moonRgb, rimRgb, 0.45), 0.30)
    : lerpRgb(dryEarth, [0.88, 0.85, 0.79], 0.22);

  // Dry mineral paths produce slightly clearer dust; mossy/grassy turf produces slightly more clod/less dust
  const dustFactor = clamp(0.68 + 0.34 * pathWeight - 0.18 * slopeBlend, 0.45, 1.05);

  return {
    suitable: true,
    reason: 'ok',
    height,
    normal,
    pathWeight,
    steepness,
    isDarkScene,
    dustFactor,
    surfaceRgb,
    grooveRgb,
    rimRgb: rimRgbCol,
    gritPalette: [darkClod, midEarth, mineralChip, lightPebble],
    dustRgb,
  };
}

// ============================================================================
// Procedural Zero-DOM DataTextures & Sculpted Low-Poly Geometries
// ============================================================================

// Soft organic feathered earth-furrow alpha mask with subtle shoe-drag streaks (no hard edges)
function makeScuffAlphaTexture(seed) {
  const size = 64;
  const data = new Uint8Array(size * size * 4);
  for (let y = 0; y < size; y++) {
    const u = y / (size - 1); // along scuff length: 0 = heel entry, 1 = toe stop
    // Smooth tapered ends (sharper entry, snubbed crescent stop)
    const entryEnv = smoothstep(u / 0.16);
    const exitEnv = 1 - smoothstep((u - 0.84) / 0.16);
    const lenEnv = entryEnv * exitEnv;
    for (let x = 0; x < size; x++) {
      const v = (x / (size - 1)) * 2 - 1; // across width: -1..+1
      const absV = Math.abs(v);
      // Organic edge wobble
      const edgeNoise = (valueNoise2d(u * 9.5 + 1.3, v * 3.2 + 4.1, (seed + 211) >>> 0) - 0.5) * 0.22;
      const crossEnv = 1 - smoothstep((absV + edgeNoise - 0.56) / 0.44);
      // Longitudinal sole-tread drag striations
      const streak = valueNoise2d(v * 14.0 + 2.7, u * 4.5 + 0.9, (seed + 509) >>> 0);
      const grain = valueNoise2d(v * 24.0 + 7.1, u * 18.0 + 3.3, (seed + 827) >>> 0);
      // Subtle deeper core groove + disturbed outer edge
      const grooveMask = 0.72 + 0.28 * (streak * 0.65 + grain * 0.35);
      const alpha = clamp(lenEnv * crossEnv * grooveMask, 0, 1);
      const byte = Math.round(alpha * 255);
      const idx = (y * size + x) * 4;
      data[idx] = byte;
      data[idx + 1] = byte;
      data[idx + 2] = byte;
      data[idx + 3] = 255;
    }
  }
  const tex = new T.DataTexture(data, size, size, T.RGBAFormat);
  tex.magFilter = T.LinearFilter;
  tex.minFilter = T.LinearFilter;
  tex.wrapS = T.ClampToEdgeWrapping;
  tex.wrapT = T.ClampToEdgeWrapping;
  tex.needsUpdate = true;
  return tex;
}

// Soft asymmetric wispy dust-mote cloud texture (strictly zero at border, NO hollow smoke rings)
function makeDustWispTexture(seed) {
  const size = 64;
  const data = new Uint8Array(size * size * 4);
  for (let y = 0; y < size; y++) {
    const ny = (y / (size - 1)) * 2 - 1;
    for (let x = 0; x < size; x++) {
      const nx = (x / (size - 1)) * 2 - 1;
      // Subtle asymmetric elongation so dust never reads like a circular stamp or ring
      const warpX = (valueNoise2d(nx * 2.4 + 4.1, ny * 2.4 + 1.7, (seed + 1103) >>> 0) - 0.5) * 0.38;
      const warpY = (valueNoise2d(nx * 2.4 + 8.3, ny * 2.4 + 5.9, (seed + 1427) >>> 0) - 0.5) * 0.34;
      const r = Math.hypot((nx + warpX * 0.45) * 0.96, (ny + warpY * 0.45) * 1.12);
      const radial = Math.pow(clamp(1 - r, 0, 1), 1.85);
      // Border clamp ensures zero quad outline
      const border = clamp(1 - Math.max(Math.abs(nx), Math.abs(ny)), 0, 1);
      const borderFade = smoothstep(border / 0.14);

      const n1 = valueNoise2d(nx * 3.2 + 2.5, ny * 3.2 + 6.1, (seed + 1777) >>> 0);
      const n2 = valueNoise2d(nx * 7.0 + 5.1, ny * 7.0 + 2.3, (seed + 2111) >>> 0);
      const wisp = 0.42 + 0.58 * (n1 * 0.65 + n2 * 0.35);
      const alpha = clamp(radial * borderFade * wisp, 0, 1);

      // Subtle internal self-shadow tint (slightly brighter upper half)
      const lum = Math.round(clamp(0.86 + (0.14 * (1 - ny * 0.5)), 0.72, 1.0) * 255);
      const idx = (y * size + x) * 4;
      data[idx] = lum;
      data[idx + 1] = lum;
      data[idx + 2] = lum;
      data[idx + 3] = Math.round(alpha * 255);
    }
  }
  const tex = new T.DataTexture(data, size, size, T.RGBAFormat);
  tex.magFilter = T.LinearFilter;
  tex.minFilter = T.LinearFilter;
  tex.wrapS = T.ClampToEdgeWrapping;
  tex.wrapT = T.ClampToEdgeWrapping;
  tex.needsUpdate = true;
  return tex;
}

// Sculpted faceted earth-clod / gravel chip geometry (angular, non-spherical, flat-shaded)
function makeGritGeometry(seed) {
  const geo = new T.IcosahedronGeometry(0.5, 0);
  const pos = geo.attributes.position;
  const rand = makeRng((seed + 3037) >>> 0);

  const planes = [];
  for (let p = 0; p < 4; p++) {
    const dir = new T.Vector3(rand() * 2 - 1, rand() * 2 - 1, rand() * 2 - 1).normalize();
    planes.push({ dir, cut: 0.28 + rand() * 0.16 });
  }

  const v = new T.Vector3();
  for (let i = 0; i < pos.count; i++) {
    v.fromBufferAttribute(pos, i);
    const n = valueNoise2d(v.x * 3.6 + 1.4, v.z * 3.6 + v.y * 2.5, (seed + 3571) >>> 0);
    v.multiplyScalar(0.76 + n * 0.44);
    v.x *= 1.18;
    v.y *= 0.74;
    v.z *= 0.94;
    for (let p = 0; p < planes.length; p++) {
      const d = v.dot(planes[p].dir);
      if (d > planes[p].cut) {
        v.addScaledVector(planes[p].dir, -(d - planes[p].cut) * 0.68);
      }
    }
    pos.setXYZ(i, v.x, v.y, v.z);
  }
  geo.computeVertexNormals();
  return geo;
}

// Soft 3D crossed-arch double-ribbon wisp geometry: reads smoothly from both side-profile
// and high over-shoulder cameras without billboard popping or dark edge-on artifacts.
function makeDustWispGeometry() {
  const positions = [];
  const normals = [];
  const uvs = [];
  const indices = [];
  let baseVert = 0;

  // Two gently cambered planes at crossed angles (~0° and ~72°) with upward-biased normals
  const planes = [
    { yaw: 0, tilt: 0.34, arch: 0.14, scaleX: 1.0, scaleY: 0.72 },
    { yaw: 1.24, tilt: -0.28, arch: 0.12, scaleX: 0.92, scaleY: 0.68 },
  ];

  for (const cfg of planes) {
    const cy = Math.cos(cfg.yaw);
    const sy = Math.sin(cfg.yaw);
    const ct = Math.cos(cfg.tilt);
    const st = Math.sin(cfg.tilt);

    for (let iy = 0; iy <= 2; iy++) {
      const v = iy / 2;
      const ly = (v - 0.5) * cfg.scaleY;
      for (let ix = 0; ix <= 2; ix++) {
        const u = ix / 2;
        const lx = (u - 0.5) * cfg.scaleX;
        const r2 = (u - 0.5) * (u - 0.5) + (v - 0.5) * (v - 0.5);
        const lz = cfg.arch * (0.25 - r2);

        // Tilt around X then rotate around Y
        const ty = ly * ct - lz * st;
        const tz = ly * st + lz * ct;
        const wx = lx * cy + tz * sy;
        const wz = -lx * sy + tz * cy;

        positions.push(wx, ty, wz);
        // Soft dome-like upward-biased normal so directional/moon/rim lighting stays natural
        const nx = wx * 0.35;
        const ny = 0.88;
        const nz = wz * 0.35;
        const nl = Math.hypot(nx, ny, nz) || 1;
        normals.push(nx / nl, ny / nl, nz / nl);
        uvs.push(u, v);
      }
    }

    for (let iy = 0; iy < 2; iy++) {
      for (let ix = 0; ix < 2; ix++) {
        const a = baseVert + iy * 3 + ix;
        const b = a + 1;
        const c = a + 3;
        const d = c + 1;
        indices.push(a, b, c, b, d, c);
      }
    }
    baseVert += 9;
  }

  const geo = new T.BufferGeometry();
  geo.setAttribute('position', new T.Float32BufferAttribute(positions, 3));
  geo.setAttribute('normal', new T.Float32BufferAttribute(normals, 3));
  geo.setAttribute('uv', new T.Float32BufferAttribute(uvs, 2));
  geo.setIndex(indices);
  return geo;
}

// ============================================================================
// Lead-Shoe / Foot Path Sampling
// ============================================================================

const _heelLocal = new T.Vector3();
const _midLocal = new T.Vector3();
const _ballLocal = new T.Vector3();
const _heelWorld = new T.Vector3();
const _midWorld = new T.Vector3();
const _ballWorld = new T.Vector3();

function readFootSoleContact(rig, sideSign) {
  const leg = rig?.legs?.find((l) => (sideSign > 0 ? l.s > 0 : l.s < 0));
  if (!leg?.ankle) return null;

  const p = rig.p || {};
  const footSize = 0.79 + 0.41 * (p.feet ?? 0.5);
  const soleH = (0.065 + 0.084 * (p.soleHeight ?? 0.5)) * footSize;
  const ankleH = isFiniteNum(rig.ankleH) ? rig.ankleH : (soleH + 0.149 * footSize);
  const shoeHalfWidth = (0.177 + 0.042 * (p.toeBox ?? 0.5)) * footSize;

  _heelLocal.set(0, -ankleH, -0.17 * footSize);
  _midLocal.set(0, -ankleH, 0.06 * footSize);
  _ballLocal.set(0, -ankleH, 0.25 * footSize);

  _heelWorld.copy(_heelLocal).applyMatrix4(leg.ankle.matrixWorld);
  _midWorld.copy(_midLocal).applyMatrix4(leg.ankle.matrixWorld);
  _ballWorld.copy(_ballLocal).applyMatrix4(leg.ankle.matrixWorld);

  // Weight strongly toward whichever part of the sole sits lowest (heel dig vs flat slide)
  const minY = Math.min(_heelWorld.y, _midWorld.y, _ballWorld.y);
  const wHeel = Math.exp(-Math.max(0, _heelWorld.y - minY) * 18);
  const wMid = Math.exp(-Math.max(0, _midWorld.y - minY) * 18) * 0.85;
  const wBall = Math.exp(-Math.max(0, _ballWorld.y - minY) * 18) * 0.65;
  const wSum = Math.max(1e-6, wHeel + wMid + wBall);

  return {
    x: (_heelWorld.x * wHeel + _midWorld.x * wMid + _ballWorld.x * wBall) / wSum,
    y: minY,
    z: (_heelWorld.z * wHeel + _midWorld.z * wMid + _ballWorld.z * wBall) / wSum,
    shoeHalfWidth,
    footSize,
  };
}

function fallbackFootSample(actorPlan, frame, sideSign, groundAt) {
  const wp = sampleActor(actorPlan, frame);
  const pos = wp?.position || [0, 0, 0];
  const yaw = (wp?.facing_deg || 0) * DEG;
  const leftX = Math.cos(yaw);
  const leftZ = -Math.sin(yaw);
  const fwdX = Math.sin(yaw);
  const fwdZ = Math.cos(yaw);

  const lateral = sideSign * 0.18;
  const forward = 0.14;
  const x = pos[0] + lateral * leftX + forward * fwdX;
  const z = pos[2] + lateral * leftZ + forward * fwdZ;
  const gy = groundAt(x, z);
  return {
    x,
    y: gy + (pos[1] || 0),
    z,
    rootX: pos[0],
    rootY: pos[1] || 0,
    rootZ: pos[2],
    shoeHalfWidth: 0.20,
    footSize: 1.0,
  };
}

function sampleStopTrack({
  actorPlan,
  stop,
  actorEntry,
  terrainSpec,
  sceneData,
  groundAt,
  sampleActorPose,
}) {
  if (!actorPlan?.waypoints?.length) return null;

  const sideSign = stop.lead_foot === 'left' ? 1 : -1;
  const span = stop.skid_end_frame - stop.plant_frame;
  const sampleCount = span <= SKID_EFFECT_LIMITS.MAX_PATH_SAMPLES - 1
    ? Math.max(2, Math.round(span) + 1)
    : SKID_EFFECT_LIMITS.MAX_PATH_SAMPLES;

  const useRig = Boolean(sampleActorPose && actorEntry?.rig && actorEntry?.holder);
  const rawSamples = [];
  let airborneCount = 0;
  let shoeHalfWidth = 0.20;
  let footSize = 1.0;

  for (let i = 0; i < sampleCount; i++) {
    const u = i / (sampleCount - 1);
    const f = lerp(stop.plant_frame, stop.skid_end_frame, u);
    let sx, sy, sz, rootX, rootY, rootZ;

    if (useRig) {
      const wp = sampleActorPose({
        actorPlan,
        frame: f,
        rig: actorEntry.rig,
        holder: actorEntry.holder,
      });
      const sole = readFootSoleContact(actorEntry.rig, sideSign);
      const pos = wp?.position || [actorEntry.holder.position.x, 0, actorEntry.holder.position.z];
      rootX = pos[0];
      rootY = pos[1] || 0;
      rootZ = pos[2];
      if (sole) {
        sx = sole.x;
        sy = sole.y;
        sz = sole.z;
        shoeHalfWidth = sole.shoeHalfWidth;
        footSize = sole.footSize;
      } else {
        const fb = fallbackFootSample(actorPlan, f, sideSign, groundAt);
        sx = fb.x;
        sy = fb.y;
        sz = fb.z;
      }
    } else {
      const fb = fallbackFootSample(actorPlan, f, sideSign, groundAt);
      sx = fb.x;
      sy = fb.y;
      sz = fb.z;
      rootX = fb.rootX;
      rootY = fb.rootY;
      rootZ = fb.rootZ;
      shoeHalfWidth = fb.shoeHalfWidth;
      footSize = fb.footSize;
    }

    const gy = groundAt(sx, sz);
    const clearance = Math.max(rootY, sy - gy);
    if (rootY > 0.35 || clearance > 0.62) airborneCount++;

    rawSamples.push({ frame: f, u, sx, sy, sz, gy, rootX, rootY, rootZ });
  }

  // Reject stops where the character is airborne (e.g. jump)
  if (airborneCount > sampleCount * 0.5) return null;

  const first = rawSamples[0];
  const last = rawSamples[rawSamples.length - 1];
  const footDx = last.sx - first.sx;
  const footDz = last.sz - first.sz;
  const footDist = Math.hypot(footDx, footDz);
  const rootDx = last.rootX - first.rootX;
  const rootDz = last.rootZ - first.rootZ;
  const rootDist = Math.hypot(rootDx, rootDz);

  if (Math.max(footDist, rootDist) < SKID_EFFECT_LIMITS.MIN_SLIP_DISTANCE) {
    return null;
  }

  // Establish coherent forward slip axis
  let dirX, dirZ;
  if (footDist >= SKID_EFFECT_LIMITS.MIN_SLIP_DISTANCE) {
    dirX = footDx / footDist;
    dirZ = footDz / footDist;
  } else {
    dirX = rootDx / rootDist;
    dirZ = rootDz / rootDist;
  }
  const rightX = -dirZ;
  const rightZ = dirX;

  // Enforce monotonic progression along slip axis so the scuff ribbon can never fold back
  const startX = first.sx;
  const startZ = first.sz;
  const monoPoints = [];
  let maxAlong = 0;

  for (let i = 0; i < rawSamples.length; i++) {
    const s = rawSamples[i];
    const relX = s.sx - startX;
    const relZ = s.sz - startZ;
    let along = relX * dirX + relZ * dirZ;
    let across = relX * rightX + relZ * rightZ;

    // If raw gait swung backward against net skid motion, blend monotonically along root travel
    if (along < maxAlong) {
      const rootAlong = (s.rootX - first.rootX) * dirX + (s.rootZ - first.rootZ) * dirZ;
      along = Math.max(maxAlong, rootAlong);
    } else {
      maxAlong = along;
    }
    // Clamp lateral jitter to stay physically tight around the braking line
    across = clamp(across, -0.35 * footSize, 0.35 * footSize);

    const x = startX + dirX * along + rightX * across;
    const z = startZ + dirZ * along + rightZ * across;
    const y = groundAt(x, z);
    const n = evaluateTerrainNormal(terrainSpec, x, z);
    monoPoints.push({ frame: s.frame, u: s.u, x, y, z, nx: n[0], ny: n[1], nz: n[2], arc: 0, tx: dirX, tz: dirZ });
  }

  // Compute cumulative arc length and smooth tangents
  let totalLength = 0;
  for (let i = 1; i < monoPoints.length; i++) {
    const prev = monoPoints[i - 1];
    const curr = monoPoints[i];
    totalLength += Math.hypot(curr.x - prev.x, curr.z - prev.z);
    curr.arc = totalLength;
  }
  if (totalLength < SKID_EFFECT_LIMITS.MIN_SLIP_DISTANCE) return null;

  for (let i = 0; i < monoPoints.length; i++) {
    const p0 = monoPoints[Math.max(0, i - 1)];
    const p1 = monoPoints[Math.min(monoPoints.length - 1, i + 1)];
    const dx = p1.x - p0.x;
    const dz = p1.z - p0.z;
    const dl = Math.hypot(dx, dz);
    if (dl > 1e-5) {
      monoPoints[i].tx = dx / dl;
      monoPoints[i].tz = dz / dl;
    } else {
      monoPoints[i].tx = dirX;
      monoPoints[i].tz = dirZ;
    }
  }

  // Verify terrain suitability across start, mid, and end of the skid
  const midPt = monoPoints[Math.floor(monoPoints.length / 2)];
  const startSuit = evaluateTerrainSuitability(terrainSpec, monoPoints[0].x, monoPoints[0].z, sceneData);
  const midSuit = evaluateTerrainSuitability(terrainSpec, midPt.x, midPt.z, sceneData);
  const endSuit = evaluateTerrainSuitability(terrainSpec, monoPoints[monoPoints.length - 1].x, monoPoints[monoPoints.length - 1].z, sceneData);

  if (!midSuit.suitable) return null;
  if (!startSuit.suitable && !endSuit.suitable) return null;

  // Sample optional catch-foot contact point at `catch_frame`
  let catchContact = null;
  if (stop.catch_frame > stop.skid_end_frame) {
    const catchSide = -sideSign;
    let cx, cy, cz, cRootY = 0;
    if (useRig) {
      const cwp = sampleActorPose({
        actorPlan,
        frame: stop.catch_frame,
        rig: actorEntry.rig,
        holder: actorEntry.holder,
      });
      const cSole = readFootSoleContact(actorEntry.rig, catchSide);
      cRootY = cwp?.position?.[1] || 0;
      if (cSole) {
        cx = cSole.x;
        cy = cSole.y;
        cz = cSole.z;
      } else {
        const fb = fallbackFootSample(actorPlan, stop.catch_frame, catchSide, groundAt);
        cx = fb.x;
        cy = fb.y;
        cz = fb.z;
      }
    } else {
      const fb = fallbackFootSample(actorPlan, stop.catch_frame, catchSide, groundAt);
      cx = fb.x;
      cy = fb.y;
      cz = fb.z;
      cRootY = fb.rootY;
    }
    const catchSuit = evaluateTerrainSuitability(terrainSpec, cx, cz, sceneData);
    if (catchSuit.suitable && cRootY <= 0.35 && cy - catchSuit.height <= 0.55) {
      catchContact = {
        x: cx,
        y: catchSuit.height,
        z: cz,
        nx: catchSuit.normal[0],
        ny: catchSuit.normal[1],
        nz: catchSuit.normal[2],
        tx: dirX,
        tz: dirZ,
      };
    }
  }

  return {
    points: monoPoints,
    totalLength,
    dirX,
    dirZ,
    shoeHalfWidth,
    footSize,
    palette: midSuit,
    catchContact,
  };
}

function interpolateTrackAtArc(points, targetArc) {
  const n = points.length;
  if (targetArc <= 0) return points[0];
  const last = points[n - 1];
  if (targetArc >= last.arc) return last;

  let lo = 0;
  let hi = n - 1;
  while (hi - lo > 1) {
    const mid = (lo + hi) >> 1;
    if (points[mid].arc <= targetArc) lo = mid;
    else hi = mid;
  }
  const a = points[lo];
  const b = points[hi];
  const span = Math.max(1e-6, b.arc - a.arc);
  const t = clamp((targetArc - a.arc) / span, 0, 1);

  const tx = lerp(a.tx, b.tx, t);
  const tz = lerp(a.tz, b.tz, t);
  const tl = Math.hypot(tx, tz) || 1;
  const nx = lerp(a.nx, b.nx, t);
  const ny = lerp(a.ny, b.ny, t);
  const nz = lerp(a.nz, b.nz, t);
  const nl = Math.hypot(nx, ny, nz) || 1;

  return {
    x: lerp(a.x, b.x, t),
    y: lerp(a.y, b.y, t),
    z: lerp(a.z, b.z, t),
    tx: tx / tl,
    tz: tz / tl,
    nx: nx / nl,
    ny: ny / nl,
    nz: nz / nl,
  };
}

// ============================================================================
// Per-Stop Effect Builder (Scuff Ribbon + Grit Flecks + Contact Dust Wisps)
// ============================================================================

const CROSS_V = [-1.0, -0.52, 0.0, 0.52, 1.0];

function buildStopEffect({
  actorId,
  stopIndex,
  stop,
  track,
  fps,
  terrainSpec,
  groundAt,
  shared,
}) {
  const seed = hashString(
    `${terrainSpec.seed ?? 42}|${actorId}|${stopIndex}|${stop.plant_frame}|${stop.skid_end_frame}|${stop.lead_foot}`
  );
  const rand = makeRng(seed);
  const { palette, totalLength, shoeHalfWidth, footSize } = track;
  const intensity = stop.intensity;
  const skidDurSec = Math.max(1 / fps, (stop.skid_end_frame - stop.plant_frame) / fps);
  const slipSpeed = clamp(totalLength / skidDurSec, 1.1, 8.5);

  const stopGroup = new T.Group();
  stopGroup.name = `SkidStop_${actorId}_${stopIndex}`;
  const disposables = { geometries: [], materials: [] };

  // --------------------------------------------------------------------------
  // 1. Terrain-Conforming Scuff Furrow Ribbon
  // --------------------------------------------------------------------------
  const rows = SKID_EFFECT_LIMITS.SCUFF_LENGTH_SEGMENTS + 1;
  const cols = SKID_EFFECT_LIMITS.SCUFF_CROSS_COLS;
  const vertCount = rows * cols;
  const positions = new Float32Array(vertCount * 3);
  const colors = new Float32Array(vertCount * 3);
  const uvs = new Float32Array(vertCount * 2);
  const indices = [];

  const grooveCol = rgbToThreeColor(palette.grooveRgb);
  const rimCol = rgbToThreeColor(palette.rimRgb);
  const surfaceCol = rgbToThreeColor(palette.surfaceRgb);
  const tmpCol = new T.Color();

  // Deterministic edge roughness profile along the furrow
  const edgeJitter = new Float32Array(rows * 2);
  for (let r = 0; r < rows; r++) {
    edgeJitter[r * 2] = 0.90 + rand() * 0.22;
    edgeJitter[r * 2 + 1] = 0.90 + rand() * 0.22;
  }

  for (let r = 0; r < rows; r++) {
    const u = r / (rows - 1);
    const bermWeight = smoothstep((u - 0.78) / 0.22);
    for (let c = 0; c < cols; c++) {
      const idx = r * cols + c;
      uvs[idx * 2] = c / (cols - 1);
      uvs[idx * 2 + 1] = u;

      const grain = 0.94 + rand() * 0.12;
      if (c === 2) {
        // Center furrow: dark churned earth, blending to pushed toe-berm at leading edge
        tmpCol.copy(grooveCol).lerp(rimCol, bermWeight * 0.55);
      } else if (c === 1 || c === 3) {
        // Raised flanking ridge: slightly lighter disturbed mineral earth catching light
        tmpCol.copy(rimCol).lerp(grooveCol, 0.22 * (1 - bermWeight));
      } else {
        // Outer verge: smoothly blends into surrounding ground tone
        tmpCol.copy(surfaceCol).lerp(rimCol, 0.35);
      }
      colors[idx * 3] = clamp(tmpCol.r * grain, 0, 1);
      colors[idx * 3 + 1] = clamp(tmpCol.g * grain, 0, 1);
      colors[idx * 3 + 2] = clamp(tmpCol.b * grain, 0, 1);
    }
  }

  // Upward-facing winding: (a, b, c) and (b, d, c) with +R = (-tz, tx) and +T = (tx, tz)
  for (let r = 0; r < rows - 1; r++) {
    for (let c = 0; c < cols - 1; c++) {
      const a = r * cols + c;
      const b = a + 1;
      const cIdx = a + cols;
      const d = cIdx + 1;
      indices.push(a, b, cIdx, b, d, cIdx);
    }
  }

  const scuffGeo = new T.BufferGeometry();
  scuffGeo.setAttribute('position', new T.BufferAttribute(positions, 3));
  scuffGeo.setAttribute('color', new T.BufferAttribute(colors, 3));
  scuffGeo.setAttribute('uv', new T.BufferAttribute(uvs, 2));
  scuffGeo.setIndex(indices);

  const scuffBaseOpacity = clamp(0.54 + 0.24 * intensity, 0.42, 0.80);
  const scuffMat = new T.MeshStandardMaterial({
    vertexColors: true,
    alphaMap: shared.scuffAlphaTex,
    transparent: true,
    opacity: 0,
    roughness: 0.93,
    metalness: 0.02,
    depthWrite: false,
    polygonOffset: true,
    polygonOffsetFactor: -2,
    polygonOffsetUnits: -2,
    fog: true,
  });

  const scuffMesh = new T.Mesh(scuffGeo, scuffMat);
  scuffMesh.name = `SkidScuff_${actorId}_${stopIndex}`;
  scuffMesh.castShadow = false;
  scuffMesh.receiveShadow = true;
  scuffMesh.frustumCulled = false;
  scuffMesh.visible = false;
  stopGroup.add(scuffMesh);
  disposables.geometries.push(scuffGeo);
  disposables.materials.push(scuffMat);

  const baseHalfWidth = clamp(shoeHalfWidth * (0.86 + 0.24 * intensity), 0.14, 0.34);

  function rebuildScuffGeometry(progress) {
    const activeLen = Math.max(0.04, totalLength * progress);
    const posAttr = scuffGeo.attributes.position;
    const arr = posAttr.array;

    for (let r = 0; r < rows; r++) {
      const u = r / (rows - 1);
      const sample = interpolateTrackAtArc(track.points, u * activeLen);
      const rx = -sample.tz;
      const rz = sample.tx;

      // Natural sole-drag width taper: narrower heel bite -> full mid sole -> slightly flared toe berm
      const widthEnv = 0.70 + 0.34 * Math.sin(u * Math.PI * 0.85) + 0.10 * smoothstep((u - 0.72) / 0.28);
      const halfWLeft = baseHalfWidth * widthEnv * edgeJitter[r * 2];
      const halfWRight = baseHalfWidth * widthEnv * edgeJitter[r * 2 + 1];
      const bermBoost = smoothstep((u - 0.80) / 0.20) * (0.014 * intensity);

      for (let c = 0; c < cols; c++) {
        const v = CROSS_V[c];
        const hw = v < 0 ? halfWLeft : halfWRight;
        const wx = sample.x + rx * v * hw;
        const wz = sample.z + rz * v * hw;
        const gy = groundAt(wx, wz);

        // Micro relief above terrain normal: center slightly recessed vs outer displaced earth ridge
        let lift;
        if (c === 2) lift = 0.011 + bermBoost * 0.85;
        else if (c === 1 || c === 3) lift = 0.019 + bermBoost * 1.15;
        else lift = 0.008 + bermBoost * 0.35;

        const vi = (r * cols + c) * 3;
        arr[vi] = wx + sample.nx * lift;
        arr[vi + 1] = gy + sample.ny * lift;
        arr[vi + 2] = wz + sample.nz * lift;
      }
    }
    posAttr.needsUpdate = true;
    scuffGeo.computeVertexNormals();
    scuffGeo.computeBoundingSphere();
  }

  // --------------------------------------------------------------------------
  // 2. Ballistic Small Earth / Grit Flecks (1 InstancedMesh per stop)
  // --------------------------------------------------------------------------
  const mainFleckCount = Math.min(
    SKID_EFFECT_LIMITS.MAX_FLECKS_PER_STOP,
    Math.round(14 + 20 * intensity)
  );
  const catchFleckCount = track.catchContact
    ? Math.min(SKID_EFFECT_LIMITS.MAX_CATCH_FLECKS, Math.round(3 + 3 * intensity))
    : 0;
  const totalFlecks = mainFleckCount + catchFleckCount;

  const gritMat = new T.MeshStandardMaterial({
    color: 0xffffff,
    roughness: palette.isDarkScene ? 0.82 : 0.88,
    metalness: 0.04,
    flatShading: true,
    fog: true,
  });
  const gritMesh = new T.InstancedMesh(shared.gritGeo, gritMat, totalFlecks);
  gritMesh.name = `SkidGrit_${actorId}_${stopIndex}`;
  gritMesh.castShadow = false;
  gritMesh.receiveShadow = true;
  gritMesh.frustumCulled = false;
  gritMesh.visible = false;
  stopGroup.add(gritMesh);
  disposables.materials.push(gritMat);

  const flecks = [];
  const instColor = new T.Color();

  function addFleck(index, cfg) {
    const { ox, oy, oz, vx, vy, vz, emitFrame, radius, isCatch } = cfg;
    // Estimate flight time & refine landing height against actual terrain
    const tApprox = (vy + Math.sqrt(Math.max(0, vy * vy + 2 * GRAVITY * 0.03))) / GRAVITY;
    const landX0 = ox + vx * tApprox;
    const landZ0 = oz + vz * tApprox;
    const landY = groundAt(landX0, landZ0);
    const dy = oy - landY;
    const disc = Math.max(0, vy * vy + 2 * GRAVITY * Math.max(-0.02, dy));
    const tLand = Math.max(0.05, (vy + Math.sqrt(disc)) / GRAVITY);

    const hitX = ox + vx * tLand;
    const hitZ = oz + vz * tLand;
    const hitGroundY = groundAt(hitX, hitZ);

    const impactVy = Math.abs(vy - GRAVITY * tLand);
    const bounceRest = 0.18 + rand() * 0.14;
    const bvy = clamp(impactVy * bounceRest, 0.25, 0.95);
    const bvx = vx * (0.34 + rand() * 0.16);
    const bvz = vz * (0.34 + rand() * 0.16);
    const tBounce = Math.max(0.04, (2 * bvy) / GRAVITY);

    const restX = hitX + bvx * tBounce;
    const restZ = hitZ + bvz * tBounce;
    const restGroundY = groundAt(restX, restZ);

    const restHold = 0.14 + rand() * 0.22;
    const fadeDur = 0.16 + rand() * 0.08;
    const totalLife = tLand + tBounce + restHold + fadeDur;

    // Non-uniform natural chip proportions
    const sx = radius * (0.82 + rand() * 0.56);
    const sy = radius * (0.52 + rand() * 0.48);
    const sz = radius * (0.76 + rand() * 0.50);

    // Pick terrain-matched color (slightly brighter mineral chips ~40% of the time in dark scenes)
    const pal = palette.gritPalette;
    const roll = rand();
    let pick;
    if (roll < 0.24) pick = pal[0];
    else if (roll < 0.56) pick = pal[1];
    else if (roll < 0.84) pick = pal[2];
    else pick = pal[3];
    const tint = 0.88 + rand() * 0.24;
    instColor.setRGB(
      clamp(pick[0] * tint, 0, 1),
      clamp(pick[1] * tint, 0, 1),
      clamp(pick[2] * tint, 0, 1),
      T.SRGBColorSpace
    );
    gritMesh.setColorAt(index, instColor);

    flecks.push({
      emitFrame,
      ox,
      oy,
      oz,
      vx,
      vy,
      vz,
      tLand,
      hitX,
      hitGroundY,
      hitZ,
      bvx,
      bvy,
      bvz,
      tBounce,
      restX,
      restGroundY,
      restZ,
      restHold,
      fadeDur,
      totalLife,
      sx,
      sy,
      sz,
      rx0: rand() * TAU,
      ry0: rand() * TAU,
      rz0: rand() * TAU,
      wx: (rand() * 2 - 1) * (isCatch ? 11 : 16),
      wy: (rand() * 2 - 1) * (isCatch ? 10 : 14),
      wz: (rand() * 2 - 1) * (isCatch ? 11 : 16),
    });
  }

  for (let i = 0; i < mainFleckCount; i++) {
    // Concentrate initial burst in first half of braking skid, tapering cleanly to skid_end
    const uEmit = Math.pow(rand(), 1.32);
    const emitFrame = lerp(stop.plant_frame, stop.skid_end_frame, uEmit);
    const pt = interpolateTrackAtArc(track.points, uEmit * totalLength);
    const rx = -pt.tz;
    const rz = pt.tx;

    const sideSign = rand() < 0.5 ? -1 : 1;
    const isForwardPlow = rand() < 0.42;
    const latOff = sideSign * (0.07 + rand() * (shoeHalfWidth * 0.95));
    const alongOff = isForwardPlow ? (0.04 + rand() * 0.16) : (-0.08 + rand() * 0.14);

    const ox = pt.x + rx * latOff + pt.tx * alongOff;
    const oz = pt.z + rz * latOff + pt.tz * alongOff;
    const oy = groundAt(ox, oz) + 0.025 + rand() * 0.035;

    const speedScale = clamp(slipSpeed / 3.0, 0.72, 1.32);
    const fwdFactor = isForwardPlow ? (0.34 + rand() * 0.56) : (-0.28 + rand() * 0.58);
    const fwdVel = slipSpeed * fwdFactor * (0.72 + 0.35 * intensity);
    const latVel = sideSign * (0.42 + rand() * 1.15) * (0.65 + 0.45 * intensity);

    const vx = pt.tx * fwdVel + rx * latVel;
    const vz = pt.tz * fwdVel + rz * latVel;
    // Restrained ankle-to-low-shin arc (peak height ~0.05..0.32u)
    const vy = (1.15 + rand() * 2.05) * (0.68 + 0.40 * intensity) * speedScale;

    // Small physically legible clod/grit size (~1.8–5.2cm relative to 4.35u human)
    const radius = (0.022 + Math.pow(rand(), 1.55) * 0.042) * clamp(footSize, 0.8, 1.25) * (0.86 + 0.22 * intensity);

    addFleck(i, { ox, oy, oz, vx, vy, vz, emitFrame, radius, isCatch: false });
  }

  for (let j = 0; j < catchFleckCount; j++) {
    const c = track.catchContact;
    const ang = rand() * TAU;
    const radOff = 0.05 + rand() * 0.13;
    const ox = c.x + Math.cos(ang) * radOff;
    const oz = c.z + Math.sin(ang) * radOff;
    const oy = groundAt(ox, oz) + 0.02 + rand() * 0.025;

    const outSpd = (0.35 + rand() * 0.75) * (0.6 + 0.4 * intensity);
    const vx = Math.cos(ang) * outSpd + c.tx * 0.25;
    const vz = Math.sin(ang) * outSpd + c.tz * 0.25;
    const vy = (0.85 + rand() * 1.15) * (0.65 + 0.35 * intensity);
    const radius = (0.018 + rand() * 0.026) * clamp(footSize, 0.8, 1.25);

    addFleck(mainFleckCount + j, {
      ox,
      oy,
      oz,
      vx,
      vy,
      vz,
      emitFrame: stop.catch_frame + rand() * 1.2,
      radius,
      isCatch: true,
    });
  }

  if (gritMesh.instanceColor) gritMesh.instanceColor.needsUpdate = true;

  // --------------------------------------------------------------------------
  // 3. Brief Ground-Hugging Contact Dust Wisps (No Smoke Rings!)
  // --------------------------------------------------------------------------
  const mainPuffCount = Math.min(
    SKID_EFFECT_LIMITS.MAX_PUFFS_PER_STOP,
    Math.round(6 + 8 * intensity)
  );
  const catchPuffCount = track.catchContact
    ? Math.min(SKID_EFFECT_LIMITS.MAX_CATCH_PUFFS, Math.round(1 + 2 * intensity))
    : 0;
  const dustColor = rgbToThreeColor(palette.dustRgb);

  const puffs = [];
  const dustGroup = new T.Group();
  dustGroup.name = `SkidDust_${actorId}_${stopIndex}`;
  stopGroup.add(dustGroup);

  function addPuff(cfg) {
    const mat = new T.MeshStandardMaterial({
      color: dustColor.clone().offsetHSL((rand() - 0.5) * 0.02, (rand() - 0.5) * 0.04, (rand() - 0.5) * 0.06),
      map: shared.dustTex,
      transparent: true,
      opacity: 0,
      roughness: 0.98,
      metalness: 0.0,
      depthWrite: false,
      side: T.DoubleSide,
      fog: true,
    });
    const mesh = new T.Mesh(shared.dustGeo, mat);
    mesh.castShadow = false;
    mesh.receiveShadow = false;
    mesh.frustumCulled = false;
    mesh.visible = false;
    dustGroup.add(mesh);
    disposables.materials.push(mat);

    puffs.push({ mesh, mat, ...cfg });
  }

  for (let i = 0; i < mainPuffCount; i++) {
    const uEmit = clamp((i + 0.15 + rand() * 0.7) / Math.max(1, mainPuffCount), 0, 1);
    const emitFrame = lerp(stop.plant_frame, stop.skid_end_frame, uEmit);
    const pt = interpolateTrackAtArc(track.points, uEmit * totalLength);
    const rx = -pt.tz;
    const rz = pt.tx;

    const sideSign = (i % 2 === 0 ? 1 : -1) * (0.45 + rand() * 0.55);
    const ox = pt.x + rx * sideSign * (shoeHalfWidth * 0.78) + pt.tx * ((rand() - 0.35) * 0.14);
    const oz = pt.z + rz * sideSign * (shoeHalfWidth * 0.78) + pt.tz * ((rand() - 0.35) * 0.14);
    const oy = groundAt(ox, oz) + 0.06 + rand() * 0.05;

    // Gentle decelerating drift hugging ground around ankle/low-shin height
    const driftFwd = slipSpeed * (0.12 + rand() * 0.24);
    const driftLat = sideSign * (0.24 + rand() * 0.42);
    const driftUp = 0.28 + rand() * 0.38;

    const lifeSec = 0.44 + rand() * 0.38;
    const startScale = (0.18 + rand() * 0.09) * clamp(footSize, 0.85, 1.2);
    const endScale = startScale * (2.15 + rand() * 0.95);
    // Restrained subtlety: soft readable veil against dark scene without white-out blobs
    const peakOpacity = clamp(
      (0.14 + 0.12 * intensity) * palette.dustFactor * (0.82 + rand() * 0.32),
      0.08,
      0.30
    );

    addPuff({
      emitFrame,
      lifeSec,
      ox,
      oy,
      oz,
      vx: pt.tx * driftFwd + rx * driftLat,
      vy: driftUp,
      vz: pt.tz * driftFwd + rz * driftLat,
      startScale,
      endScale,
      peakOpacity,
      baseYaw: Math.atan2(pt.tx, pt.tz) + (rand() - 0.5) * 1.4,
      spinYaw: (rand() * 2 - 1) * 0.55,
      tiltX: (rand() - 0.5) * 0.28,
      tiltZ: (rand() - 0.5) * 0.28,
    });
  }

  for (let j = 0; j < catchPuffCount; j++) {
    const c = track.catchContact;
    const ang = (j / Math.max(1, catchPuffCount)) * TAU + rand() * 0.8;
    const ox = c.x + Math.cos(ang) * 0.09;
    const oz = c.z + Math.sin(ang) * 0.09;
    const oy = groundAt(ox, oz) + 0.05 + rand() * 0.04;
    const startScale = 0.14 + rand() * 0.06;

    addPuff({
      emitFrame: stop.catch_frame + rand() * 0.8,
      lifeSec: 0.36 + rand() * 0.24,
      ox,
      oy,
      oz,
      vx: Math.cos(ang) * 0.24 + c.tx * 0.14,
      vy: 0.20 + rand() * 0.20,
      vz: Math.sin(ang) * 0.24 + c.tz * 0.14,
      startScale,
      endScale: startScale * 2.0,
      peakOpacity: clamp((0.08 + 0.07 * intensity) * palette.dustFactor, 0.05, 0.17),
      baseYaw: rand() * TAU,
      spinYaw: (rand() * 2 - 1) * 0.4,
      tiltX: (rand() - 0.5) * 0.22,
      tiltZ: (rand() - 0.5) * 0.22,
    });
  }

  // Scratch objects (zero per-frame heap allocations)
  const dummyPos = new T.Vector3();
  const dummyQuat = new T.Quaternion();
  const dummyEuler = new T.Euler();
  const dummyScale = new T.Vector3();
  const dummyMat = new T.Matrix4();
  const zeroMat = new T.Matrix4().makeScale(0, 0, 0);
  for (let i = 0; i < totalFlecks; i++) gritMesh.setMatrixAt(i, zeroMat);
  gritMesh.instanceMatrix.needsUpdate = true;

  let lastScuffProgress = -1;
  let debugState = {
    scuffVisible: false,
    scuffProgress: 0,
    scuffOpacity: 0,
    activeFlecks: 0,
    activePuffs: 0,
  };

  function update(frame) {
    // 1. Update Scuff Furrow (progressive reveal during slip, persistent earth scar after)
    if (frame < stop.plant_frame) {
      scuffMesh.visible = false;
      scuffMat.opacity = 0;
      debugState.scuffVisible = false;
      debugState.scuffProgress = 0;
      debugState.scuffOpacity = 0;
    } else {
      const progress = clamp(
        (frame - stop.plant_frame) / Math.max(1e-4, stop.skid_end_frame - stop.plant_frame),
        0,
        1
      );
      if (Math.abs(progress - lastScuffProgress) > 1e-4) {
        rebuildScuffGeometry(progress);
        lastScuffProgress = progress;
      }
      const entryFade = smoothstep((frame - stop.plant_frame + 0.35) / 1.85);
      const settleAge = Math.max(0, frame - stop.settle_frame);
      const settleEase = 1 - 0.12 * smoothstep(settleAge / Math.max(8, fps));
      const opacity = scuffBaseOpacity * entryFade * settleEase;
      scuffMat.opacity = opacity;
      scuffMesh.visible = opacity > 1e-3;
      debugState.scuffVisible = scuffMesh.visible;
      debugState.scuffProgress = progress;
      debugState.scuffOpacity = opacity;
    }

    // 2. Update Grit Flecks (exact closed-form ballistic + single damped terrain bounce)
    let activeFlecks = 0;
    for (let i = 0; i < flecks.length; i++) {
      const fl = flecks[i];
      const dt = (frame - fl.emitFrame) / fps;
      if (dt < 0 || dt >= fl.totalLife) {
        gritMesh.setMatrixAt(i, zeroMat);
        continue;
      }

      let x, y, z, spinT;
      if (dt < fl.tLand) {
        x = fl.ox + fl.vx * dt;
        z = fl.oz + fl.vz * dt;
        y = fl.oy + fl.vy * dt - 0.5 * GRAVITY * dt * dt;
        spinT = dt;
      } else if (dt < fl.tLand + fl.tBounce) {
        const bt = dt - fl.tLand;
        x = fl.hitX + fl.bvx * bt;
        z = fl.hitZ + fl.bvz * bt;
        y = fl.hitGroundY + fl.bvy * bt - 0.5 * GRAVITY * bt * bt;
        spinT = fl.tLand + bt * 0.45;
      } else {
        x = fl.restX;
        y = fl.restGroundY;
        z = fl.restZ;
        spinT = fl.tLand + fl.tBounce * 0.45;
      }

      const floorY = dt >= fl.tLand + fl.tBounce ? fl.restGroundY : groundAt(x, z);
      const minY = floorY + fl.sy * 0.35;
      if (y < minY) y = minY;

      const fadeIn = smoothstep(dt / 0.025);
      const restAge = dt - (fl.tLand + fl.tBounce + fl.restHold);
      const fadeOut = restAge > 0 ? 1 - smoothstep(restAge / fl.fadeDur) : 1;
      const scaleK = fadeIn * fadeOut;

      if (scaleK <= 1e-3) {
        gritMesh.setMatrixAt(i, zeroMat);
        continue;
      }

      dummyPos.set(x, y, z);
      dummyEuler.set(fl.rx0 + fl.wx * spinT, fl.ry0 + fl.wy * spinT, fl.rz0 + fl.wz * spinT);
      dummyQuat.setFromEuler(dummyEuler);
      dummyScale.set(fl.sx * scaleK, fl.sy * scaleK, fl.sz * scaleK);
      dummyMat.compose(dummyPos, dummyQuat, dummyScale);
      gritMesh.setMatrixAt(i, dummyMat);
      activeFlecks++;
    }
    const wasGritVisible = gritMesh.visible;
    gritMesh.visible = activeFlecks > 0;
    if (activeFlecks > 0 || wasGritVisible) gritMesh.instanceMatrix.needsUpdate = true;
    debugState.activeFlecks = activeFlecks;

    // 3. Update Contact Dust Wisps (decelerating ground-hugging drift + gentle dissipation)
    let activePuffs = 0;
    for (let i = 0; i < puffs.length; i++) {
      const pf = puffs[i];
      const age = (frame - pf.emitFrame) / fps;
      if (age <= 0 || age >= pf.lifeSec) {
        pf.mesh.visible = false;
        pf.mat.opacity = 0;
        pf.mesh.position.set(0, 0, 0);
        pf.mesh.rotation.set(0, 0, 0);
        pf.mesh.scale.set(1, 1, 1);
        continue;
      }
      const u = age / pf.lifeSec;
      const drag = (1 - Math.exp(-3.4 * age)) / 3.4;
      const x = pf.ox + pf.vx * drag;
      const z = pf.oz + pf.vz * drag;
      const rise = pf.vy * drag * 0.85;
      const gy = groundAt(x, z);
      const y = Math.max(pf.oy + rise, gy + 0.04);

      const s = lerp(pf.startScale, pf.endScale, Math.pow(u, 0.65));
      const opacity = pf.peakOpacity * smoothstep(u / 0.16) * Math.pow(1 - u, 1.75);

      if (opacity <= 1e-3) {
        pf.mesh.visible = false;
        pf.mat.opacity = 0;
        pf.mesh.position.set(0, 0, 0);
        pf.mesh.rotation.set(0, 0, 0);
        pf.mesh.scale.set(1, 1, 1);
        continue;
      }

      pf.mesh.position.set(x, y, z);
      pf.mesh.rotation.set(pf.tiltX, pf.baseYaw + pf.spinYaw * age, pf.tiltZ);
      pf.mesh.scale.set(s * 1.24, s * 0.78, s * 1.12);
      pf.mat.opacity = opacity;
      pf.mesh.visible = true;
      activePuffs++;
    }
    debugState.activePuffs = activePuffs;
  }

  return {
    actorId,
    stop,
    trackSummary: {
      length: totalLength,
      sampleCount: track.points.length,
      hasCatchContact: Boolean(track.catchContact),
      isDarkScene: palette.isDarkScene,
      fleckCount: totalFlecks,
      puffCount: puffs.length,
    },
    group: stopGroup,
    update,
    getDebugState: () => ({ ...debugState }),
    dispose() {
      for (const g of disposables.geometries) g.dispose();
      for (const m of disposables.materials) m.dispose();
      disposables.geometries.length = 0;
      disposables.materials.length = 0;
      stopGroup.clear();
    },
  };
}

// ============================================================================
// Public Entry Point for FilmStage
// ============================================================================

/**
 * Create a deterministic terrain skid-effects controller for a shot.
 * Returns `null` when the shot has no directed `actorPlan.stops` on suitable
 * terrain, guaranteeing zero overhead and zero change to older movies.
 */
export function createSkidEffects({
  shot,
  fps = 24,
  terrainSpec,
  sceneData = null,
  actors = null,
  groundAt = null,
  sampleActorPose = null,
} = {}) {
  if (!shot || !terrainSpec || typeof terrainSpec !== 'object') return null;

  const choreoActors = shot.choreography?.actors;
  if (!Array.isArray(choreoActors) || choreoActors.length === 0) return null;

  // Quick scan: do not allocate shared textures/geometries unless at least one valid stop exists
  const candidateStops = [];
  for (const actorPlan of choreoActors) {
    if (!Array.isArray(actorPlan?.stops) || actorPlan.stops.length === 0) continue;
    for (let si = 0; si < actorPlan.stops.length; si++) {
      if (candidateStops.length >= SKID_EFFECT_LIMITS.MAX_STOPS) break;
      const stop = normalizeStopEvent(actorPlan.stops[si]);
      if (!stop) continue;
      candidateStops.push({ actorPlan, stopIndex: si, stop });
    }
    if (candidateStops.length >= SKID_EFFECT_LIMITS.MAX_STOPS) break;
  }
  if (candidateStops.length === 0) return null;

  const safeFps = isFiniteNum(fps) && fps > 1e-3 ? fps : 24;
  const ground = typeof groundAt === 'function'
    ? groundAt
    : (x, z) => evaluateTerrainHeight(terrainSpec, x, z);

  // Sample & validate all stops against actual terrain and actor/foot paths
  const prepared = [];
  for (const item of candidateStops) {
    const actorId = item.actorPlan.actor_id || 'actor';
    const actorEntry = actors instanceof Map ? actors.get(actorId) : actors?.[actorId] || null;
    const track = sampleStopTrack({
      actorPlan: item.actorPlan,
      stop: item.stop,
      actorEntry,
      terrainSpec,
      sceneData,
      groundAt: ground,
      sampleActorPose,
    });
    if (!track) continue;
    prepared.push({ actorId, stopIndex: item.stopIndex, stop: item.stop, track });
  }

  if (prepared.length === 0) return null;

  const baseSeed = (terrainSpec.seed ?? 42) >>> 0;
  const shared = {
    scuffAlphaTex: makeScuffAlphaTexture(baseSeed),
    dustTex: makeDustWispTexture(baseSeed),
    gritGeo: makeGritGeometry(baseSeed),
    dustGeo: makeDustWispGeometry(),
  };

  const group = new T.Group();
  group.name = 'SkidEffects';

  const effects = [];
  for (const p of prepared) {
    const fx = buildStopEffect({
      actorId: p.actorId,
      stopIndex: p.stopIndex,
      stop: p.stop,
      track: p.track,
      fps: safeFps,
      terrainSpec,
      groundAt: ground,
      shared,
    });
    group.add(fx.group);
    effects.push(fx);
  }

  let disposed = false;

  return {
    group,
    stops: effects.map((e) => ({
      actorId: e.actorId,
      ...e.stop,
      ...e.trackSummary,
    })),
    update(frame) {
      if (disposed || !isFiniteNum(frame)) return;
      for (let i = 0; i < effects.length; i++) {
        effects[i].update(frame);
      }
    },
    getDebugState() {
      return effects.map((e) => ({
        actorId: e.actorId,
        plant_frame: e.stop.plant_frame,
        skid_end_frame: e.stop.skid_end_frame,
        ...e.getDebugState(),
      }));
    },
    dispose() {
      if (disposed) return;
      disposed = true;
      for (const fx of effects) fx.dispose();
      effects.length = 0;
      shared.scuffAlphaTex.dispose();
      shared.dustTex.dispose();
      shared.gritGeo.dispose();
      shared.dustGeo.dispose();
      group.clear();
    },
  };
}
