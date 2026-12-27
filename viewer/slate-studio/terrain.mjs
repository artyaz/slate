// Procedural Ground & Terrain Engine (`slate-terrain-v1`) for Slate Web Studio.
// Exact deterministic mirror of `crates/slate-media/src/papercraft/terrain.rs`
// (< 1e-4 height parity) plus contour-aligned Three.js terrain mesh, batched
// InstancedMesh rock/foliage scatter, seamless distant horizon ring, layered
// chasm/valley mist decks, directional sky/clouds/stars, and cinematic day/night lighting.

import * as T from 'three';

export const TERRAIN_FORMAT_V1 = 'slate-terrain-v1';

export const NIGHT_CLIFF_TERRAIN = {
  format: 'slate-terrain-v1',
  id: 'windswept-night-cliff',
  title: 'Windswept Moonlit Sea Cliff',
  seed: 42,
  size_x: 40.0,
  size_z: 48.0,
  resolution_x: 96,
  resolution_z: 112,
  base_height: 0.0,
  noise_layers: [
    { kind: 'fbm', frequency: 0.09, amplitude: 0.85, octaves: 4, lacunarity: 2.05, gain: 0.48, domain_warp: 0.35 },
    { kind: 'ridged', frequency: 0.22, amplitude: 0.42, octaves: 3, lacunarity: 2.2, gain: 0.5, domain_warp: 0.0 },
  ],
  terrace_steps: 0,
  features: [
    { kind: 'slope', direction_xz: [0.0, 1.0], grade: 0.06, origin_xz: [0.0, -8.0] },
    { kind: 'path', points: [[0.0, -14.0], [-0.8, -8.0], [0.4, -2.5], [0.0, 3.2]], width: 2.2, blend_width: 2.8, flatten: 0.82, depth: -0.08 },
    { kind: 'cliff_edge', axis: 'z', direction: 1, edge_coord: 4.2, drop_depth: 18.0, steepness: 2.4, edge_noise_amp: 1.35, edge_noise_freq: 0.24, lip_lift: 0.35 },
    { kind: 'crag', center: [-4.8, 1.8], radius: 2.6, height: 2.4, roughness: 0.55 },
  ],
  biome: {
    flat_color: '#243028',
    path_color: '#5c5244',
    slope_color: '#414954',
    cliff_color: '#252c36',
    low_color: '#121b2b',
    high_color: '#6a7684',
    slope_threshold: 0.45,
    low_elevation: -4.0,
    high_elevation: 3.5,
  },
  scatter: {
    rock_count: 36,
    tuft_count: 55,
    min_scale: 0.22,
    max_scale: 1.15,
    avoid_path: true,
    max_slope: 0.62,
    rock_color: '#4b5360',
    tuft_color: '#2c4031',
  },
  atmosphere: {
    sky_top_hex: '#060b18',
    sky_horizon_hex: '#243a59',
    fog_hex: '#18273f',
    fog_density: 0.020,
    moon_direction: [-0.35, 0.52, 0.78],
    moon_color_hex: '#d0e2ff',
    moon_intensity: 1.65,
    rim_color_hex: '#86b8ff',
    star_density: 0.85,
  },
};

const TAU = Math.PI * 2;

function clamp(x, lo = 0, hi = 1) {
  return Math.max(lo, Math.min(hi, x));
}

function smoothstep(x) {
  const t = clamp(x, 0, 1);
  return t * t * (3 - 2 * t);
}

function quintic(t) {
  return t * t * t * (t * (t * 6 - 15) + 10);
}

// Exact 32-bit integer hash mirroring `terrain.rs::hash2d`
function hash2d(ix, iz, seed) {
  let h = (Math.imul(ix | 0, 374761393) + Math.imul(iz | 0, 668265263) + Math.imul(seed >>> 0, 1442695041)) >>> 0;
  h = Math.imul((h ^ (h >>> 13)) >>> 0, 1274126177) >>> 0;
  h = (h ^ (h >>> 16)) >>> 0;
  return h / 4294967296.0;
}

function valueNoise2d(x, z, seed) {
  const x0 = Math.floor(x);
  const z0 = Math.floor(z);
  const ix = x0 | 0;
  const iz = z0 | 0;
  const fx = quintic(x - x0);
  const fz = quintic(z - z0);

  const a = hash2d(ix, iz, seed);
  const b = hash2d((ix + 1) | 0, iz, seed);
  const c = hash2d(ix, (iz + 1) | 0, seed);
  const d = hash2d((ix + 1) | 0, (iz + 1) | 0, seed);

  const ab = a + (b - a) * fx;
  const cd = c + (d - c) * fx;
  return ab + (cd - ab) * fz;
}

// Seamless periodic 2D value noise for tileable procedural canvas textures
function periodicValueNoise2d(x, y, period, seed) {
  const x0 = Math.floor(x);
  const y0 = Math.floor(y);
  const fx = quintic(x - x0);
  const fy = quintic(y - y0);
  const ix0 = ((x0 % period) + period) % period;
  const iy0 = ((y0 % period) + period) % period;
  const ix1 = (ix0 + 1) % period;
  const iy1 = (iy0 + 1) % period;

  const a = hash2d(ix0, iy0, seed);
  const b = hash2d(ix1, iy0, seed);
  const c = hash2d(ix0, iy1, seed);
  const d = hash2d(ix1, iy1, seed);

  const ab = a + (b - a) * fx;
  const cd = c + (d - c) * fx;
  return ab + (cd - ab) * fy;
}

function fbm1d(t, seed) {
  let sum = 0;
  let amp = 1;
  let freq = 1;
  let norm = 0;
  for (let oct = 0; oct < 3; oct++) {
    const s = (seed + Math.imul(oct, 101)) >>> 0;
    sum += valueNoise2d(t * freq, 0.37, s) * amp;
    norm += amp;
    freq *= 2.05;
    amp *= 0.5;
  }
  return norm > 0 ? sum / norm : 0.5;
}

function sampleNoiseLayer(layer, x, z, seed) {
  const octaves = clamp(Math.round(layer.octaves ?? 4), 1, 8);
  const baseFreq = Math.max(1e-4, layer.frequency ?? 0.08);
  const lac = clamp(layer.lacunarity ?? 2.05, 1.0, 4.0);
  const gain = clamp(layer.gain ?? 0.5, 0.05, 0.95);
  const warp = layer.domain_warp ?? 0;

  let sx = x;
  let sz = z;
  if (warp > 0) {
    const nx = valueNoise2d(x * baseFreq + 5.2, z * baseFreq + 1.3, (seed + 17) >>> 0) * 2 - 1;
    const nz = valueNoise2d(x * baseFreq + 9.7, z * baseFreq + 4.1, (seed + 31) >>> 0) * 2 - 1;
    const scale = warp * 2.5;
    sx = x + nx * scale;
    sz = z + nz * scale;
  }

  let sum = 0;
  let norm = 0;
  let freq = baseFreq;
  let amp = 1;
  const kind = layer.kind || 'fbm';
  for (let oct = 0; oct < octaves; oct++) {
    const octSeed = (seed + Math.imul(oct, 97)) >>> 0;
    const raw = valueNoise2d(sx * freq, sz * freq, octSeed);
    let v;
    if (kind === 'ridged') {
      const r = 1 - Math.abs(raw * 2 - 1);
      v = r * r * 2 - 1;
    } else if (kind === 'billow') {
      const b = Math.abs(raw * 2 - 1);
      v = b * 2 - 1;
    } else {
      v = raw * 2 - 1;
    }
    sum += v * amp;
    norm += amp;
    freq *= lac;
    amp *= gain;
  }
  const normalized = norm > 0 ? sum / norm : 0;
  return normalized * (layer.amplitude ?? 0.75);
}

function distToSegment2d(px, pz, a, b) {
  const vx = b[0] - a[0];
  const vz = b[1] - a[1];
  const wx = px - a[0];
  const wz = pz - a[1];
  const len2 = vx * vx + vz * vz;
  if (len2 <= 1e-9) return Math.hypot(wx, wz);
  const t = clamp((wx * vx + wz * vz) / len2, 0, 1);
  return Math.hypot(px - (a[0] + t * vx), pz - (a[1] + t * vz));
}

export function evaluateTerrain(spec, x, z) {
  if (!spec) return { height: 0, pathWeight: 0 };
  const seed = (spec.seed ?? 42) >>> 0;
  let macroH = spec.base_height ?? 0;
  let pathWeight = 0;
  let pathFlatten = 0;
  let pathDepth = 0;

  const features = spec.features || [];
  for (let fi = 0; fi < features.length; fi++) {
    const feat = features[fi];
    const fseed = (seed + Math.imul(fi, 131)) >>> 0;
    switch (feat.kind) {
      case 'slope': {
        const [dx, dz] = feat.direction_xz || [0, 1];
        const [ox, oz] = feat.origin_xz || [0, 0];
        const len = Math.max(1e-6, Math.hypot(dx, dz));
        const proj = ((x - ox) * dx + (z - oz) * dz) / len;
        macroH += proj * (feat.grade ?? 0);
        break;
      }
      case 'mound': {
        const [cx, cz] = feat.center || [0, 0];
        const r = Math.max(0.05, feat.radius ?? 2.5);
        const dist = Math.hypot(x - cx, z - cz);
        if (dist < r) macroH += (feat.height ?? 2.0) * smoothstep(1 - dist / r);
        break;
      }
      case 'basin': {
        const [cx, cz] = feat.center || [0, 0];
        const r = Math.max(0.05, feat.radius ?? 5.0);
        const dist = Math.hypot(x - cx, z - cz);
        if (dist < r) macroH -= (feat.depth ?? 2.0) * smoothstep(1 - dist / r);
        break;
      }
      case 'plateau': {
        const [cx, cz] = feat.center || [0, 0];
        const r = Math.max(0.1, feat.radius ?? 5.0);
        const rim = Math.max(0.05, feat.rim_width ?? 1.8);
        const r0 = Math.max(0, r - rim);
        const dist = Math.hypot(x - cx, z - cz);
        const t = 1 - smoothstep((dist - r0) / rim);
        macroH += (feat.height ?? 2.0) * t;
        break;
      }
      case 'ridge': {
        const w = Math.max(0.05, feat.width ?? 3.0);
        const dist = distToSegment2d(x, z, feat.start || [0, 0], feat.end || [1, 0]);
        if (dist < w) {
          const u = clamp(1 - dist / w, 0, 1);
          macroH += (feat.height ?? 2.0) * Math.pow(u, clamp(feat.sharpness ?? 1.6, 0.5, 4.0));
        }
        break;
      }
      case 'crag': {
        const [cx, cz] = feat.center || [0, 0];
        const r = Math.max(0.1, feat.radius ?? 2.5);
        const dx = x - cx;
        const dz = z - cz;
        const maxR = r * 1.65;
        if (dx * dx + dz * dz < maxR * maxR) {
          const rough = clamp(feat.roughness ?? 0.5, 0, 2);
          const ang = hash2d(17, 31, fseed) * TAU;
          const sinA = Math.sin(ang);
          const cosA = Math.cos(ang);
          const stretchX = 1.12 + hash2d(41, 53, fseed) * 0.34;
          const stretchZ = 0.64 + hash2d(67, 79, fseed) * 0.24;
          const lx = dx * cosA + dz * sinA;
          const lz = -dx * sinA + dz * cosA;

          const offX1 = (hash2d(83, 97, fseed) - 0.5) * 0.24 * r;
          const offZ1 = (hash2d(101, 107, fseed) - 0.5) * 0.18 * r;
          const n1 = valueNoise2d(x * (1.5 / r) + 3.1, z * (1.5 / r) + 7.4, (fseed + 211) >>> 0);
          const rEff1 = r * (0.86 + rough * (n1 - 0.45) * 0.52);
          const d1 = Math.hypot((lx - offX1) / stretchX, (lz - offZ1) / stretchZ);
          let h1 = 0;
          if (d1 < rEff1) {
            const u1 = 1 - d1 / rEff1;
            const shoulder = smoothstep(Math.min(1, u1 * 1.28));
            const crown = smoothstep(u1);
            const profile = 0.48 * shoulder + 0.52 * crown;
            const f1 = valueNoise2d(lx * (2.6 / r) + 1.7, lz * (2.6 / r) + 4.3, (fseed + 307) >>> 0);
            const ridgeGrain = 1 - Math.abs(f1 * 2 - 1);
            const scaled = profile * 3.0;
            const stepBase = Math.floor(scaled);
            const stepped = (stepBase + smoothstep((scaled - stepBase) * 1.45)) / 3.0;
            const stepMix = clamp(rough * 0.32, 0, 0.55);
            const blended = profile * (1 - stepMix) + stepped * stepMix;
            h1 = (feat.height ?? 2.0) * blended * (0.76 + 0.34 * rough * ridgeGrain);
          }

          const sideSign = hash2d(113, 127, fseed) < 0.5 ? -1 : 1;
          const offX2 = sideSign * (0.42 + hash2d(131, 137, fseed) * 0.22) * r;
          const offZ2 = (hash2d(149, 151, fseed) - 0.5) * 0.38 * r;
          const d2 = Math.hypot((lx - offX2) / (stretchX * 0.68), (lz - offZ2) / (stretchZ * 0.72));
          const rEff2 = r * 0.68 * (0.88 + rough * (n1 - 0.5) * 0.4);
          let h2 = 0;
          if (d2 < rEff2) {
            const u2 = 1 - d2 / rEff2;
            h2 = (feat.height ?? 2.0) * 0.56 * smoothstep(u2) * (0.82 + 0.25 * rough * n1);
          }

          macroH += Math.max(h1, h2) + 0.12 * Math.min(h1, h2);
        }
        break;
      }
      case 'path': {
        const pts = feat.points || [];
        if (pts.length >= 2) {
          let minD = Infinity;
          for (let i = 0; i < pts.length - 1; i++) {
            minD = Math.min(minD, distToSegment2d(x, z, pts[i], pts[i + 1]));
          }
          const hw = (feat.width ?? 2.0) * 0.5;
          const bw = Math.max(0.05, feat.blend_width ?? 2.5);
          const w = minD <= hw ? 1.0 : 1.0 - smoothstep((minD - hw) / bw);
          if (w > 0) {
            pathWeight = Math.max(pathWeight, w);
            pathFlatten = Math.max(pathFlatten, w * (feat.flatten ?? 0.8));
            pathDepth += (feat.depth ?? 0) * w;
          }
        }
        break;
      }
      default:
        break;
    }
  }

  let noiseH = 0;
  const layers = spec.noise_layers || [];
  for (let li = 0; li < layers.length; li++) {
    const lseed = (seed + Math.imul(li, 521)) >>> 0;
    noiseH += sampleNoiseLayer(layers[li], x, z, lseed);
  }

  let h = macroH + noiseH * (1 - pathFlatten) + pathDepth;

  const terraceSteps = spec.terrace_steps ?? 0;
  if (terraceSteps > 0) {
    const scaled = h * terraceSteps * 0.25;
    const base = Math.floor(scaled);
    const frac = scaled - base;
    h = (base + smoothstep((frac - 0.15) / 0.7)) / (terraceSteps * 0.25);
  }

  for (let fi = 0; fi < features.length; fi++) {
    const feat = features[fi];
    if (feat.kind !== 'cliff_edge') continue;
    const fseed = (seed + Math.imul(fi, 173)) >>> 0;
    const dirSign = (feat.direction ?? 1) < 0 ? -1 : 1;
    const edgeCoord = feat.edge_coord ?? 4.0;
    const edgeAmp = feat.edge_noise_amp ?? 1.2;
    const edgeFreq = feat.edge_noise_freq ?? 0.22;
    let signedDist;
    let alongCoord;
    if (feat.axis === 'x') {
      const jagged = (fbm1d(z * edgeFreq, (fseed + 701) >>> 0) * 2 - 1) * edgeAmp;
      signedDist = (x - (edgeCoord + jagged)) * dirSign;
      alongCoord = z;
    } else if (feat.axis === 'radial') {
      const [cx, cz] = feat.center || [0, 0];
      const r = feat.radius ?? Math.max(4.0, Math.abs(edgeCoord));
      const ang = Math.atan2(z - cz, x - cx);
      alongCoord = ang * 4.0;
      const jagged = (fbm1d(alongCoord * Math.max(0.1, edgeFreq), (fseed + 701) >>> 0) * 2 - 1) * edgeAmp;
      const dist = Math.hypot(x - cx, z - cz);
      signedDist = (dist - (r + jagged)) * dirSign;
    } else {
      const jagged = (fbm1d(x * edgeFreq, (fseed + 701) >>> 0) * 2 - 1) * edgeAmp;
      signedDist = (z - (edgeCoord + jagged)) * dirSign;
      alongCoord = x;
    }

    const lipLift = feat.lip_lift ?? 0;
    if (lipLift !== 0) {
      const lip = Math.exp(-Math.pow((signedDist + 0.95) / 1.85, 2)) * lipLift;
      h += lip;
    }

    const steepness = clamp(feat.steepness ?? 2.4, 0.4, 8.0);
    const span = 4.2 / steepness;
    const dropZone = smoothstep((signedDist + 0.4) / span);
    if (dropZone > 0) {
      const dropDepth = feat.drop_depth ?? 16.0;
      const dropCurve = dropZone * (0.28 + 0.72 * dropZone);
      const ledgeWarp = fbm1d(alongCoord * 0.14 + 2.3, (fseed + 829) >>> 0) - 0.5;
      const ledgePhase = dropZone * TAU + ledgeWarp * 1.1;
      const strataEnv = Math.sin(dropZone * Math.PI);
      const strata = Math.sin(ledgePhase) * 0.018 * dropDepth * strataEnv * strataEnv;
      h -= dropDepth * dropCurve + strata;
    }
  }

  return { height: h, pathWeight: clamp(pathWeight, 0, 1) };
}

export function evaluateTerrainHeight(spec, x, z) {
  return evaluateTerrain(spec, x, z).height;
}

export function evaluateTerrainNormal(spec, x, z) {
  const eps = 0.15;
  const hl = evaluateTerrainHeight(spec, x - eps, z);
  const hr = evaluateTerrainHeight(spec, x + eps, z);
  const hd = evaluateTerrainHeight(spec, x, z - eps);
  const hu = evaluateTerrainHeight(spec, x, z + eps);
  const nx = hl - hr;
  const ny = 2 * eps;
  const nz = hd - hu;
  const len = Math.max(1e-6, Math.hypot(nx, ny, nz));
  return [nx / len, ny / len, nz / len];
}

function hexToRgb01(hex, fallback = [0.2, 0.22, 0.24]) {
  const c = String(hex || '').replace(/^#/, '');
  if (!/^[0-9a-fA-F]{6}$/.test(c)) return fallback;
  const n = parseInt(c, 16);
  return [((n >> 16) & 255) / 255, ((n >> 8) & 255) / 255, (n & 255) / 255];
}

function rgbLum(c) {
  return 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
}

function lerpRgb(a, b, t) {
  const u = clamp(t, 0, 1);
  return [a[0] + (b[0] - a[0]) * u, a[1] + (b[1] - a[1]) * u, a[2] + (b[2] - a[2]) * u];
}

function classifyAtmosphere(atmo) {
  const skyTop = new T.Color(atmo.sky_top_hex || '#060b18');
  const skyHor = new T.Color(atmo.sky_horizon_hex || '#243a59');
  const fogCol = new T.Color(atmo.fog_hex || '#18273f');
  const celestialColor = new T.Color(atmo.moon_color_hex || '#d0e2ff');
  const rimColor = new T.Color(atmo.rim_color_hex || '#86b8ff');

  const topLum = 0.2126 * skyTop.r + 0.7152 * skyTop.g + 0.0722 * skyTop.b;
  const horLum = 0.2126 * skyHor.r + 0.7152 * skyHor.g + 0.0722 * skyHor.b;
  // Moonlit mist can be silver even under a very dark, star-filled sky.
  // Keep its hue while adapting it to the exposure of the rest of the scene.
  const isNight = topLum < 0.055 && (horLum < 0.14 ||
    (topLum < 0.018 && atmo.star_density > 0.25));
  const isTwilight = !isNight && (topLum < 0.14 || horLum < 0.28);
  const isDay = !isNight && !isTwilight;

  // Lift ultra-dark navy horizons & fog slightly into luminous atmospheric mist so silhouettes separate
  const liftedHor = skyHor.clone();
  if (isNight) {
    if (horLum > 0.085) liftedHor.multiplyScalar(0.055 / horLum).lerp(skyTop, 0.48);
    liftedHor.lerp(skyTop.clone().multiplyScalar(3), 0.35);
    const horBoost = clamp((0.085 - horLum) * 2.4, 0, 0.28);
    if (horBoost > 0) {
      liftedHor.lerp(celestialColor.clone().multiplyScalar(0.55), horBoost);
    }
  }

  const effectiveFog = fogCol.clone();
  if (isNight) {
    const fogLum = 0.2126 * effectiveFog.r + 0.7152 * effectiveFog.g + 0.0722 * effectiveFog.b;
    if (fogLum > 0.085) effectiveFog.multiplyScalar(0.065 / fogLum).lerp(liftedHor, 0.50);
    const targetMix = fogLum < 0.03 ? 0.34 : 0.20;
    effectiveFog.lerp(liftedHor, targetMix);
  } else if (isTwilight) {
    effectiveFog.lerp(liftedHor, 0.16);
  }

  return { skyTop, skyHor, liftedHor, fogCol, effectiveFog, celestialColor, rimColor, isNight, isTwilight, isDay, topLum, horLum };
}

function makeRng(seed) {
  let state = (seed >>> 0) || 1337;
  return () => {
    state = (Math.imul(state, 1664525) + 1013904223) >>> 0;
    return state / 4294967296.0;
  };
}

function makeTerrainDetailTextures(seed, sizeX, sizeZ) {
  if (typeof document === 'undefined') return { map: null, bumpMap: null, roughnessMap: null };
  const size = 256;
  const albedoCanvas = document.createElement('canvas');
  albedoCanvas.width = albedoCanvas.height = size;
  const aCtx = albedoCanvas.getContext('2d');
  const aImg = aCtx.createImageData(size, size);

  const bumpCanvas = document.createElement('canvas');
  bumpCanvas.width = bumpCanvas.height = size;
  const bCtx = bumpCanvas.getContext('2d');
  const bImg = bCtx.createImageData(size, size);

  const roughCanvas = document.createElement('canvas');
  roughCanvas.width = roughCanvas.height = size;
  const rCtx = roughCanvas.getContext('2d');
  const rImg = rCtx.createImageData(size, size);

  const p1 = 8;
  const p2 = 16;
  const p3 = 32;

  for (let y = 0; y < size; y++) {
    const vNorm = y / size;
    for (let x = 0; x < size; x++) {
      const uNorm = x / size;
      const n1 = periodicValueNoise2d(uNorm * p1, vNorm * p1, p1, (seed + 911) >>> 0);
      const n2 = periodicValueNoise2d(uNorm * p2, vNorm * p2, p2, (seed + 1319) >>> 0);
      const n3 = periodicValueNoise2d(uNorm * p3, vNorm * p3, p3, (seed + 1907) >>> 0);
      // Periodic rock grain + subtle sedimentary strata
      const strata = 0.5 + 0.5 * Math.sin(vNorm * TAU * 3.0 + (n1 - 0.5) * 2.4);
      const fracture = 1 - Math.abs(n2 * 2 - 1);
      const h = clamp(0.36 * n1 + 0.28 * fracture + 0.22 * n3 + 0.14 * strata, 0, 1);

      // Fine mineral flecks at shoe scale. The periodic tile and its mips
      // keep the grain attached to the path when the lens skims the surface.
      const grit = periodicValueNoise2d(uNorm*96,vNorm*96,96,(seed+1931)>>>0);
      const grain = clamp(.75 + h*.32 - (1-fracture)*.07 + (grit-.5)*.24, .54, 1);
      const av = Math.round(grain * 255);
      const bv = Math.round(h * 255);
      // Mineral facets & packed grit catch faint grazing sheen; hollows stay rougher
      const rv = Math.round(clamp(0.68 + (1 - h) * 0.28, 0.58, 0.98) * 255);

      const idx = (y * size + x) * 4;
      aImg.data[idx] = av;
      aImg.data[idx + 1] = av;
      aImg.data[idx + 2] = av;
      aImg.data[idx + 3] = 255;

      bImg.data[idx] = bImg.data[idx + 1] = bImg.data[idx + 2] = bv;
      bImg.data[idx + 3] = 255;

      rImg.data[idx] = rImg.data[idx + 1] = rImg.data[idx + 2] = rv;
      rImg.data[idx + 3] = 255;
    }
  }
  aCtx.putImageData(aImg, 0, 0);
  bCtx.putImageData(bImg, 0, 0);
  rCtx.putImageData(rImg, 0, 0);

  const repX = clamp(Math.round(sizeX / 2.6), 6, 36);
  const repZ = clamp(Math.round(sizeZ / 2.6), 6, 36);

  const map = new T.CanvasTexture(albedoCanvas);
  map.wrapS = map.wrapT = T.RepeatWrapping;
  map.repeat.set(repX, repZ);
  map.anisotropy = 8;
  map.colorSpace = T.SRGBColorSpace;

  const bumpMap = new T.CanvasTexture(bumpCanvas);
  bumpMap.wrapS = bumpMap.wrapT = T.RepeatWrapping;
  bumpMap.repeat.set(repX, repZ);

  const roughnessMap = new T.CanvasTexture(roughCanvas);
  roughnessMap.wrapS = roughnessMap.wrapT = T.RepeatWrapping;
  roughnessMap.repeat.set(repX, repZ);

  return { map, bumpMap, roughnessMap };
}

function makeWispyMistTexture(seed) {
  if (typeof document === 'undefined') return null;
  const size = 256;
  const canvas = document.createElement('canvas');
  canvas.width = canvas.height = size;
  const ctx = canvas.getContext('2d');
  const img = ctx.createImageData(size, size);

  for (let y = 0; y < size; y++) {
    const ny = (y / (size - 1)) * 2 - 1;
    const v = y / size;
    for (let x = 0; x < size; x++) {
      const nx = (x / (size - 1)) * 2 - 1;
      const u = x / size;
      const r = Math.hypot(nx, ny);
      const radial = 1 - smoothstep((r - 0.18) / 0.80);

      // Multi-octave billowing wispy mist tendrils
      const w1 = periodicValueNoise2d(u * 4, v * 4, 4, (seed + 4111) >>> 0);
      const w2 = periodicValueNoise2d(u * 8 + w1 * 1.4, v * 8 - w1 * 0.9, 8, (seed + 5231) >>> 0);
      const w3 = periodicValueNoise2d(u * 16, v * 16, 16, (seed + 6317) >>> 0);
      const cloud = clamp(w1 * 0.50 + w2 * 0.34 + w3 * 0.16, 0, 1);
      const shaped = smoothstep((cloud - 0.22) / 0.72);
      const alpha = clamp(radial * shaped, 0, 1);

      const idx = (y * size + x) * 4;
      img.data[idx] = 255;
      img.data[idx + 1] = 255;
      img.data[idx + 2] = 255;
      img.data[idx + 3] = Math.round(alpha * 255);
    }
  }
  ctx.putImageData(img, 0, 0);
  const tex = new T.CanvasTexture(canvas);
  tex.wrapS = tex.wrapT = T.ClampToEdgeWrapping;
  return tex;
}

function makeSkyCloudTexture(seed) {
  if (typeof document === 'undefined') return null;
  const w = 512;
  const h = 256;
  const canvas = document.createElement('canvas');
  canvas.width = w;
  canvas.height = h;
  const ctx = canvas.getContext('2d');
  const img = ctx.createImageData(w, h);

  for (let y = 0; y < h; y++) {
    const v = y / (h - 1);
    // Concentrate wind-swept clouds in mid-to-upper sky band, fading softly near horizon & zenith
    const latBand = smoothstep((v - 0.08) / 0.22) * (1 - smoothstep((v - 0.78) / 0.22));
    for (let x = 0; x < w; x++) {
      const u = x / w;
      const n1 = periodicValueNoise2d(u * 6, v * 5, 6, (seed + 8111) >>> 0);
      const n2 = periodicValueNoise2d(u * 14 + n1 * 1.8, v * 10, 14, (seed + 9203) >>> 0);
      const n3 = periodicValueNoise2d(u * 28, v * 18, 28, (seed + 10301) >>> 0);
      const wisp = clamp(n1 * 0.48 + n2 * 0.36 + n3 * 0.16, 0, 1);
      const density = smoothstep((wisp - 0.44) / 0.42) * latBand;
      // Subtle top-lit cloud brightness variation
      const lit = Math.round(clamp(0.75 + n2 * 0.25, 0, 1) * 255);
      const idx = (y * w + x) * 4;
      img.data[idx] = lit;
      img.data[idx + 1] = lit;
      img.data[idx + 2] = lit;
      img.data[idx + 3] = Math.round(density * 210);
    }
  }
  ctx.putImageData(img, 0, 0);
  const tex = new T.CanvasTexture(canvas);
  tex.wrapS = T.RepeatWrapping;
  tex.wrapT = T.ClampToEdgeWrapping;
  return tex;
}

function makeLunarDiscTexture(seed) {
  if (typeof document === 'undefined') return null;
  const size = 128;
  const canvas = document.createElement('canvas');
  canvas.width = canvas.height = size;
  const ctx = canvas.getContext('2d');
  const img = ctx.createImageData(size, size);
  for (let y = 0; y < size; y++) {
    const ny = (y / (size - 1)) * 2 - 1;
    for (let x = 0; x < size; x++) {
      const nx = (x / (size - 1)) * 2 - 1;
      const r = Math.hypot(nx, ny);
      const limb = clamp(1 - r * r * 0.22, 0.72, 1.0);
      const m1 = valueNoise2d(nx * 2.4 + 3.1, ny * 2.4 + 1.7, (seed + 11411) >>> 0);
      const m2 = valueNoise2d(nx * 5.2 + 7.4, ny * 5.2 + 2.9, (seed + 12503) >>> 0);
      const maria = clamp(0.76 + 0.24 * (m1 * 0.65 + m2 * 0.35), 0.72, 1.0);
      const shade = Math.round(clamp(limb * maria, 0, 1) * 255);
      const idx = (y * size + x) * 4;
      img.data[idx] = shade;
      img.data[idx + 1] = shade;
      img.data[idx + 2] = Math.min(255, Math.round(shade * 1.02));
      img.data[idx + 3] = 255;
    }
  }
  ctx.putImageData(img, 0, 0);
  const tex = new T.CanvasTexture(canvas);
  tex.colorSpace = T.SRGBColorSpace;
  return tex;
}

// Sculpted angular geological rock archetypes (planar bevel cuts + flat grounded base, NOT lumpy spheres)
function makeRockGeometry(seed, style = 0) {
  const baseRadius = style === 1 ? 0.62 : style === 2 ? 0.50 : 0.56;
  const geo = new T.IcosahedronGeometry(baseRadius, 1);
  const pos = geo.attributes.position;
  const rand = makeRng((seed + style * 997) >>> 0);

  // Generate 4-5 deterministic cleavage planes to carve crisp angular rock facets
  const planes = [];
  const planeCount = style === 1 ? 5 : 4;
  for (let p = 0; p < planeCount; p++) {
    const dir = new T.Vector3(rand() * 2 - 1, 0.15 + rand() * 0.95, rand() * 2 - 1).normalize();
    const cut = baseRadius * (0.58 + rand() * 0.34);
    planes.push({ dir, cut });
  }

  const v = new T.Vector3();
  for (let i = 0; i < pos.count; i++) {
    v.fromBufferAttribute(pos, i);
    const n = valueNoise2d(v.x * 2.8 + 1.3, v.z * 2.8 + v.y * 2.1, (seed + 313) >>> 0);
    const scale = 0.80 + n * 0.38;
    v.multiplyScalar(scale);

    // Style shaping: 0 = angular boulder, 1 = wide stratified slab, 2 = upright jagged block
    if (style === 1) {
      v.x *= 1.32;
      v.y *= 0.48;
      v.z *= 1.08;
    } else if (style === 2) {
      v.x *= 0.86;
      v.y *= 1.18;
      v.z *= 0.82;
      // Slight directional geological shear
      v.x += v.y * 0.18;
    } else {
      v.x *= 1.14;
      v.y *= 0.72;
      v.z *= 0.94;
    }

    // Apply cleavage bevel cuts for authentic fractured stone planes
    for (let p = 0; p < planes.length; p++) {
      const { dir, cut } = planes[p];
      const d = v.dot(dir);
      if (d > cut) {
        v.addScaledVector(dir, -(d - cut) * 0.72);
      }
    }

    // Flatten bottom so rocks embed cleanly into hillsides
    if (v.y < -baseRadius * 0.28) {
      v.y = -baseRadius * 0.28 + (v.y + baseRadius * 0.28) * 0.25;
    }
    pos.setXYZ(i, v.x, v.y, v.z);
  }
  geo.computeVertexNormals();
  return geo;
}

// Batched multi-blade arched ribbon foliage geometry (ZERO cones!) with root-to-tip vertex shading
function makeArchedTuftGeometry(seed, style = 0) {
  const rand = makeRng((seed + style * 1423) >>> 0);
  const bladeCount = style === 0 ? 11 : 13;
  const segs = 3; // 3 height segments -> smooth wind-bent arc
  const positions = [];
  const colors = [];
  const indices = [];

  // Cohesive prevailing wind direction (+X/+Z coastal/ridge breeze)
  const windX = 0.62;
  const windZ = 0.78;
  let vertOffset = 0;

  for (let b = 0; b < bladeCount; b++) {
    const ang = (b / bladeCount) * TAU + (rand() - 0.5) * 0.55;
    const rad = (style === 0 ? 0.04 : 0.06) + rand() * (style === 0 ? 0.14 : 0.20);
    const bx = Math.cos(ang) * rad;
    const bz = Math.sin(ang) * rad;

    const h = style === 0 ? 0.28 + rand() * 0.34 : 0.16 + rand() * 0.20;
    const baseW = style === 0 ? 0.036 + rand() * 0.022 : 0.052 + rand() * 0.030;
    const splay = style === 0 ? 0.14 + rand() * 0.22 : 0.24 + rand() * 0.26;
    const windBend = (style === 0 ? 0.16 : 0.09) + rand() * 0.14;

    const dirX = Math.cos(ang);
    const dirZ = Math.sin(ang);
    // Blade ribbon width tangent perpendicular to radial direction
    const sideX = -dirZ;
    const sideZ = dirX;
    // Slight per-blade brightness tint
    const tint = 0.88 + rand() * 0.24;

    for (let s = 0; s <= segs; s++) {
      const t = s / segs;
      const arch = t * t;
      const cx = bx + (dirX * splay + windX * windBend) * arch;
      const cz = bz + (dirZ * splay + windZ * windBend) * arch;
      const cy = h * (t - 0.16 * arch * t);

      // Root-to-tip linear shading: grounded dark base -> luminous wind-caught tip
      const shade = (0.44 + 0.84 * Math.pow(t, 0.85)) * tint;

      if (s < segs) {
        const w = baseW * (1 - t * 0.78);
        positions.push(cx - sideX * w, cy, cz - sideZ * w);
        positions.push(cx + sideX * w, cy, cz + sideZ * w);
        colors.push(shade, shade, shade, shade, shade, shade);
      } else {
        // Tapered pointed tip
        positions.push(cx, cy, cz);
        colors.push(shade, shade, shade);
      }
    }

    for (let s = 0; s < segs - 1; s++) {
      const r0 = vertOffset + s * 2;
      const r1 = r0 + 2;
      indices.push(r0, r0 + 1, r1, r0 + 1, r1 + 1, r1);
    }
    const lastRow = vertOffset + (segs - 1) * 2;
    const tip = lastRow + 2;
    indices.push(lastRow, lastRow + 1, tip);
    vertOffset = tip + 1;
  }

  const geo = new T.BufferGeometry();
  geo.setAttribute('position', new T.Float32BufferAttribute(positions, 3));
  geo.setAttribute('color', new T.Float32BufferAttribute(colors, 3));
  geo.setIndex(indices);
  geo.computeVertexNormals();
  return geo;
}

function smoothCyclic(values, radius = 6) {
  const n = values.length;
  if (n === 0 || radius <= 0) return values.slice();
  const out = new Float32Array(n);
  const sigma = radius * 0.55;
  const inv2s2 = 1 / (2 * sigma * sigma);
  const weights = new Float32Array(radius * 2 + 1);
  let wSum = 0;
  for (let k = -radius; k <= radius; k++) {
    const w = Math.exp(-(k * k) * inv2s2);
    weights[k + radius] = w;
    wSum += w;
  }
  for (let i = 0; i < n; i++) {
    let acc = 0;
    for (let k = -radius; k <= radius; k++) {
      acc += values[(i + k + n) % n] * weights[k + radius];
    }
    out[i] = acc / wSum;
  }
  return out;
}

// Seamless distant horizon ring extending past playable bounds.
// Dry scenes preserve rolling foothills & hazy chasm drops without hard cliff-cut seams;
// coastal scenes (explicit finite `waterLevel`) plunge seaward/descending flanks cleanly
// beneath sea level for open moonlit water and naturally broken headland silhouettes.
function buildDistantHorizonRing(spec, biome, atmoInfo, halfX, halfZ, waterLevel = null) {
  const seed = (spec.seed ?? 42) >>> 0;
  const baseH = spec.base_height ?? 0;
  const lowElev = biome.low_elevation ?? -4.0;
  const hasWater = Number.isFinite(waterLevel);
  // Keep distant ridges and coastal headlands soft even under a long lens.
  const segPerSide = 80;
  const perimCount = segPerSide * 4;
  const rings = 16;
  const maxHalf = Math.max(halfX, halfZ);
  const outerRadius = hasWater
    ? Math.min(134, Math.max(106, maxHalf * 5.2))
    : Math.min(136, Math.max(maxHalf * 4.4, 88));

  const flatC = hexToRgb01(biome.flat_color, [0.14, 0.19, 0.16]);
  const cliffC = hexToRgb01(biome.cliff_color, [0.15, 0.17, 0.21]);
  const lowC = hexToRgb01(biome.low_color, [0.07, 0.11, 0.17]);
  const highC = hexToRgb01(biome.high_color, [0.42, 0.46, 0.52]);

  const nearProbeD = clamp(maxHalf * 0.45, 5.0, 10.0);
  const farProbeD = clamp(maxHalf * 1.45, 18.0, 36.0);
  const landRef = hasWater ? Math.max(baseH, waterLevel + 4.0) : baseH;
  const relief = hasWater ? Math.max(3.5, landRef - waterLevel) : 6.0;

  // Precompute perimeter inner boundary samples (clockwise around rectangle)
  const innerPts = [];
  const rawOpenWeights = new Float32Array(perimCount);
  const rawHeights = new Float32Array(perimCount);

  for (let i = 0; i < perimCount; i++) {
    const side = Math.floor(i / segPerSide);
    const u = (i % segPerSide) / segPerSide;
    let x;
    let z;
    let ex;
    let ez;
    if (side === 0) {
      x = -halfX + u * halfX * 2;
      z = -halfZ;
      ex = 0;
      ez = -1;
    } else if (side === 1) {
      x = halfX;
      z = -halfZ + u * halfZ * 2;
      ex = 1;
      ez = 0;
    } else if (side === 2) {
      x = halfX - u * halfX * 2;
      z = halfZ;
      ex = 0;
      ez = 1;
    } else {
      x = -halfX;
      z = halfZ - u * halfZ * 2;
      ex = -1;
      ez = 0;
    }
    const sample = evaluateTerrain(spec, x, z);
    const len = Math.max(1e-6, Math.hypot(x, z));
    const nx = x / len;
    const nz = z / len;
    rawHeights[i] = sample.height;

    if (hasWater) {
      // 1) Low/dropped coastal edge already near or below sea level
      const lowBandHi = waterLevel + relief * 0.55;
      const lowBandLo = waterLevel + relief * 0.26;
      const wLow = smoothstep((lowBandHi - sample.height) / Math.max(0.5, lowBandHi - lowBandLo));

      // 2) Outward-descending coastal flank that projects down into the sea
      // Probe both mid and far macro distances so local perimeter basins/crags cannot mask a coastal slope.
      const hNearEdge = evaluateTerrainHeight(spec, x + ex * nearProbeD, z + ez * nearProbeD);
      const hNearRad = evaluateTerrainHeight(spec, x + nx * nearProbeD, z + nz * nearProbeD);
      const hFarEdge = evaluateTerrainHeight(spec, x + ex * farProbeD, z + ez * farProbeD);
      const hFarRad = evaluateTerrainHeight(spec, x + nx * farProbeD, z + nz * farProbeD);
      const nearSlope = Math.min((hNearEdge - sample.height) / nearProbeD, (hNearRad - sample.height) / nearProbeD);
      const farSlope = Math.min((hFarEdge - sample.height) / farProbeD, (hFarRad - sample.height) / farProbeD);
      const macroSlope = Math.min(nearSlope, farSlope);
      let wSlope = 0;
      if (macroSlope < -0.025) {
        const projectedH = Math.min(hFarEdge, hFarRad, sample.height + macroSlope * farProbeD);
        const slopeBandHi = waterLevel + relief * 0.26;
        const slopeBandLo = waterLevel - relief * 0.14;
        wSlope = smoothstep((slopeBandHi - projectedH) / Math.max(0.8, slopeBandHi - slopeBandLo));
      }
      rawOpenWeights[i] = Math.max(wLow, wSlope);
    } else {
      // Dry chasm/cliff abyss transition (continuous to eliminate hard radial slab seams)
      const abyssHi = Math.min(lowElev - 0.4, baseH - 2.8);
      const abyssLo = Math.min(lowElev - 2.8, baseH - 6.2);
      rawOpenWeights[i] = smoothstep((abyssHi - sample.height) / Math.max(0.8, abyssHi - abyssLo));
    }

    innerPts.push({ x, z, h: sample.height, nx, nz });
  }

  // Smooth transition weights & outer-ring anchor heights cyclically around the perimeter
  // so cliff edges relax into organic coastal shoulders instead of sharp radial slab walls.
  const smoothRad = Math.max(7, Math.round(segPerSide * 0.14));
  const openWeights = smoothCyclic(rawOpenWeights, smoothRad);
  const smoothHeights = smoothCyclic(rawHeights, smoothRad);

  const ringCols = perimCount + 1;
  const vertCount = (rings + 1) * ringCols;
  const positions = new Float32Array(vertCount * 3);
  const colors = new Float32Array(vertCount * 3);
  const indices = [];
  const tmpColor = new T.Color();

  // Compute outer horizon target color (softly blends terrain biome into atmospheric horizon haze)
  const fogRgb = [atmoInfo.effectiveFog.r, atmoInfo.effectiveFog.g, atmoInfo.effectiveFog.b];

  for (let r = 0; r <= rings; r++) {
    const t = r / rings;
    // Non-linear radial spacing: fine near playable border, expansive toward horizon
    const radialGrow = Math.pow(t, 1.55);
    const relaxH = smoothstep(t / 0.28);
    for (let i = 0; i <= perimCount; i++) {
      const idx = i % perimCount;
      const p = innerPts[idx];
      const outX = p.nx * outerRadius;
      const outZ = p.nz * outerRadius;
      const x = p.x + (outX - p.x) * radialGrow;
      const z = p.z + (outZ - p.z) * radialGrow;

      const openW = openWeights[idx];
      const startH = p.h + (smoothHeights[idx] - p.h) * relaxH;
      let y;
      let localOpen = openW;

      if (r === 0) {
        y = p.h;
      } else {
        const nMacro = valueNoise2d(x * 0.022 + 4.3, z * 0.022 + 1.9, (seed + 15013) >>> 0) * 2 - 1;
        const nRidge1Raw = valueNoise2d(x * 0.048 + 9.1, z * 0.048 + 6.7, (seed + 16127) >>> 0);
        const nRidge1 = 1 - Math.abs(nRidge1Raw * 2 - 1);
        const nRidge2Raw = valueNoise2d(x * 0.112 + 3.7, z * 0.112 + 11.3, (seed + 17291) >>> 0);
        const nRidge2 = 1 - Math.abs(nRidge2Raw * 2 - 1);
        const ridgeShape = smoothstep(nRidge1) * nRidge1 * 0.56 + nRidge2 * nRidge2 * 0.30;

        if (hasWater) {
          // Break headland-to-sea boundary organically with macro coastal coves (no straight radial seams)
          const shoreJitter = (nRidge1 - 0.5) * 0.24 + nMacro * 0.14;
          const coastOpen = clamp(openW + shoreJitter * smoothstep(t / 0.30) * (1 - Math.abs(openW * 2 - 1) * 0.85), 0, 1);
          localOpen = coastOpen;

          // Seaward profile: plunge smoothly below waterLevel so open ocean remains clear & unobstructed
          const seabedY = Math.min(startH, waterLevel) - 4.8;
          const plungeSpan = startH <= waterLevel + 0.5 ? 0.18 : 0.32;
          const plungeT = smoothstep(t / plungeSpan);
          const shoreCrag = (nRidge2 * 1.45 + nMacro * 0.75) * Math.sin(plungeT * Math.PI) * 0.85;
          const ySea = startH + (seabedY - startH) * plungeT + shoreCrag;

          // Inland profile: restrained, naturally broken coastal moorland/headland ridges (never a tall square wall)
          const hillGain = smoothstep((t - 0.06) / 0.54) * (1 - 0.38 * smoothstep((t - 0.72) / 0.28));
          const hillH = (nMacro * 2.1 + ridgeShape * 4.8) * hillGain;
          const yLand = startH * (1 - t * 0.42) + baseH * (t * 0.42) + hillH;

          y = yLand * (1 - coastOpen) + ySea * coastOpen;
          // Smoothly cap fully open ocean sectors strictly beneath waterLevel beyond the shoreline apron
          const seaCapBlend = smoothstep((openW - 0.62) / 0.24) * smoothstep((t - 0.28) / 0.14);
          const seaCap = waterLevel - 2.4;
          if (seaCapBlend > 0 && y > seaCap) {
            y += (seaCap - y) * seaCapBlend;
          }
        } else {
          // Dry scene: deep open chasm on drop sides, undulating broken ridges on inland sides
          const abyssFloor = startH - 3.5 * smoothstep(t * 2.2);
          const farSilhouette = smoothstep((t - 0.56) / 0.42);
          const distantRidge = (ridgeShape * 10.8 + Math.max(0, nMacro) * 4.2) * farSilhouette;
          const yAbyss = abyssFloor + distantRidge;

          const hillGain = smoothstep((t - 0.05) / 0.75);
          const hillH = (nMacro * 3.6 + ridgeShape * 8.0) * hillGain;
          const yLand = startH * (1 - t * 0.35) + baseH * (t * 0.35) + hillH;

          y = yLand * (1 - openW) + yAbyss * openW;
        }
      }

      const vi = r * ringCols + i;
      positions[vi * 3] = x;
      positions[vi * 3 + 1] = y;
      positions[vi * 3 + 2] = z;

      // Color smoothly from local perimeter biome into dark wet basalt near waterline & atmospheric haze
      const landCol = lerpRgb(flatC, cliffC, 0.46);
      const seaCol = lerpRgb(lowC, cliffC, 0.36);
      let baseCol = lerpRgb(landCol, seaCol, localOpen);
      if (hasWater) {
        const wetRock = smoothstep((waterLevel + 2.6 - y) / 3.4);
        baseCol = lerpRgb(baseCol, lerpRgb(lowC, cliffC, 0.28), wetRock * 0.78);
      }
      const crestLift = y > baseH + 2.4 ? clamp((y - (baseH + 2.4)) / 8.5, 0, 0.42) : 0;
      let col = lerpRgb(baseCol, highC, crestLift);
      tmpColor.setRGB(col[0], col[1], col[2], T.SRGBColorSpace);
      // Gradually veil outer horizon into atmospheric haze color
      const veil = smoothstep((t - 0.20) / 0.78) * 0.90;
      tmpColor.r += (fogRgb[0] - tmpColor.r) * veil;
      tmpColor.g += (fogRgb[1] - tmpColor.g) * veil;
      tmpColor.b += (fogRgb[2] - tmpColor.b) * veil;

      colors[vi * 3] = clamp(tmpColor.r, 0, 1);
      colors[vi * 3 + 1] = clamp(tmpColor.g, 0, 1);
      colors[vi * 3 + 2] = clamp(tmpColor.b, 0, 1);
    }
  }

  for (let r = 0; r < rings; r++) {
    for (let i = 0; i < perimCount; i++) {
      const a = r * ringCols + i;
      const b = a + 1;
      const c = (r + 1) * ringCols + i;
      const d = c + 1;
      indices.push(a, b, c, b, d, c);
    }
  }

  const geo = new T.BufferGeometry();
  geo.setAttribute('position', new T.BufferAttribute(positions, 3));
  geo.setAttribute('color', new T.BufferAttribute(colors, 3));
  geo.setIndex(indices);
  geo.computeVertexNormals();

  const mat = new T.MeshStandardMaterial({
    vertexColors: true,
    roughness: 0.96,
    metalness: 0.0,
    fog: true,
  });
  const mesh = new T.Mesh(geo, mat);
  mesh.name = 'DistantHorizonRing';
  mesh.castShadow = false;
  mesh.receiveShadow = false;
  return mesh;
}

// Layered translucent chasm / valley mist decks (generalized for cliffs, canyons, & deep valleys)
function buildAbyssMistLayers(spec, biome, atmoInfo, stats, waterLevel = null) {
  const atmo = spec.atmosphere || NIGHT_CLIFF_TERRAIN.atmosphere;
  const fogDensity = clamp(atmo.fog_density ?? 0.02, 0, 0.5);
  const dropSpan = stats.maxH - stats.minH;
  const hasCliff = (spec.features || []).some((f) => f.kind === 'cliff_edge');
  const hasDeepBasin = (spec.features || []).some((f) => f.kind === 'basin' && (f.depth ?? 0) >= 3.0);
  const hasWater = Number.isFinite(waterLevel);

  if (fogDensity <= 0.001 || (!hasCliff && !hasDeepBasin && dropSpan < 6.0)) {
    return null;
  }

  const mistGroup = new T.Group();
  mistGroup.name = 'AbyssMistLayers';

  const seed = (spec.seed ?? 42) >>> 0;
  const mistTex = makeWispyMistTexture(seed);
  const sizeX = spec.size_x ?? 40;
  const sizeZ = spec.size_z ?? 48;
  const span = Math.max(sizeX, sizeZ);

  // Luminous atmospheric mist tint: slightly brighter than shadowed cliff faces so abyss reads as depth
  const mistBase = atmoInfo.effectiveFog.clone().lerp(atmoInfo.liftedHor, atmoInfo.isNight ? 0.55 : 0.40);
  const mistTop = mistBase.clone().lerp(atmoInfo.celestialColor, atmoInfo.isNight ? 0.24 : 0.14);

  const lipRef = Math.min(stats.highRef, (biome.low_elevation ?? -4.0) + 2.0);
  const floorRef = hasWater ? Math.max(stats.minH, waterLevel + 0.55) : stats.minH;
  const depthRange = Math.max(hasWater ? 2.4 : 4.0, lipRef - floorRef);

  const cx = stats.lowCount > 0 ? stats.lowSumX / stats.lowCount : 0;
  const cz = stats.lowCount > 0 ? stats.lowSumZ / stats.lowCount : 0;
  // Bias mist plane slightly further out over the drop side so it fills the distant vista too
  const outLen = Math.hypot(cx, cz);
  const dirX = outLen > 1.0 ? cx / outLen : 0;
  const dirZ = outLen > 1.0 ? cz / outLen : 0;

  // On coastal water scenes keep sea-spray haze lighter and strictly above waterLevel so open sea stays legible
  const layers = hasWater
    ? [
        { frac: 0.48, scale: 1.75, opacity: atmoInfo.isNight ? 0.13 : 0.11, color: mistTop, drift: [0.35, 0.12], offset: 0.30 },
        { frac: 0.78, scale: 2.45, opacity: atmoInfo.isNight ? 0.19 : 0.15, color: mistBase, drift: [-0.24, 0.18], offset: 0.52 },
      ]
    : [
        { frac: 0.28, scale: 1.55, opacity: atmoInfo.isNight ? 0.24 : 0.18, color: mistTop, drift: [0.35, 0.12], offset: 0.22 },
        { frac: 0.54, scale: 2.15, opacity: atmoInfo.isNight ? 0.36 : 0.26, color: mistBase, drift: [-0.24, 0.18], offset: 0.42 },
        { frac: 0.80, scale: 2.85, opacity: atmoInfo.isNight ? 0.50 : 0.34, color: mistBase.clone().multiplyScalar(0.85), drift: [0.16, -0.10], offset: 0.62 },
      ];

  const fogFactor = clamp(fogDensity / 0.022, 0.45, 1.35);

  layers.forEach((cfg, idx) => {
    const planeW = span * cfg.scale;
    const planeD = span * cfg.scale;
    const geo = new T.PlaneGeometry(planeW, planeD, 1, 1);
    geo.rotateX(-Math.PI / 2);

    const mat = new T.MeshBasicMaterial({
      color: cfg.color,
      map: mistTex,
      transparent: true,
      opacity: clamp(cfg.opacity * fogFactor, 0.06, hasWater ? 0.28 : 0.62),
      depthWrite: false,
      side: T.DoubleSide,
      fog: true,
    });

    const mesh = new T.Mesh(geo, mat);
    mesh.name = `AbyssMistDeck_${idx}`;
    const rawY = lipRef - depthRange * cfg.frac;
    const y = hasWater ? Math.max(waterLevel + 0.55 + (layers.length - 1 - idx) * 1.15, rawY) : rawY;
    const bx = cx + dirX * span * cfg.offset;
    const bz = cz + dirZ * span * cfg.offset;
    mesh.position.set(bx, y, bz);
    mesh.rotation.y = idx * 1.15;
    mesh.userData.terrainAnim = {
      kind: 'mist',
      baseX: bx,
      baseY: y,
      baseZ: bz,
      baseRotY: idx * 1.15,
      baseOpacity: mat.opacity,
      driftX: cfg.drift[0],
      driftZ: cfg.drift[1],
      phase: idx * 2.1,
    };
    mistGroup.add(mesh);
  });

  return mistGroup;
}

/**
 * Build the complete Three.js procedural terrain mesh, seamless distant horizon
 * ring, layered abyss/valley mist decks, and batched InstancedMesh rock/foliage scatter.
 * Pass explicit `waterLevel` (world Y) for coastal/sea scenes; omit or pass null for dry scenes.
 */
export function buildTerrainGroup(spec, waterLevel = null) {
  const group = new T.Group();
  group.name = 'ProceduralTerrain_' + (spec.id || 'ground');

  const sizeX = spec.size_x ?? 40;
  const sizeZ = spec.size_z ?? 48;
  const halfX = sizeX * 0.5;
  const halfZ = sizeZ * 0.5;
  const resX = clamp(Math.round(spec.resolution_x ?? 96), 4, 256);
  const resZ = clamp(Math.round(spec.resolution_z ?? 112), 4, 256);
  const seed = (spec.seed ?? 42) >>> 0;

  const biome = spec.biome || NIGHT_CLIFF_TERRAIN.biome;
  const atmo = spec.atmosphere || NIGHT_CLIFF_TERRAIN.atmosphere;
  const atmoInfo = classifyAtmosphere(atmo);

  const flatC = hexToRgb01(biome.flat_color, [0.14, 0.19, 0.16]);
  const pathC = hexToRgb01(biome.path_color, [0.36, 0.32, 0.27]);
  const slopeC = hexToRgb01(biome.slope_color, [0.25, 0.29, 0.33]);
  const cliffC = hexToRgb01(biome.cliff_color, [0.15, 0.17, 0.21]);
  const lowC = hexToRgb01(biome.low_color, [0.07, 0.11, 0.17]);
  const highC = hexToRgb01(biome.high_color, [0.42, 0.46, 0.52]);
  const slopeThresh = clamp(biome.slope_threshold ?? 0.45, 0.08, 0.9);
  const lowElev = biome.low_elevation ?? -4.0;
  const highElev = biome.high_elevation ?? 3.5;

  // Ensure path has readable value contrast against flat ground (even in dark night specs)
  const flatLum = rgbLum(flatC);
  const pathLum = rgbLum(pathC);
  let pathCrownC = pathC;
  if (Math.abs(pathLum - flatLum) < 0.14) {
    // Lift worn mineral earth/gravel center cleanly relative to biome palette
    const liftTarget = [
      clamp(Math.max(pathC[0] * 1.48 + 0.06, highC[0] * 0.95), 0, 1),
      clamp(Math.max(pathC[1] * 1.42 + 0.05, highC[1] * 0.88), 0, 1),
      clamp(Math.max(pathC[2] * 1.32 + 0.04, highC[2] * 0.78), 0, 1),
    ];
    pathCrownC = lerpRgb(pathC, liftTarget, 0.68);
  } else {
    pathCrownC = lerpRgb(pathC, highC, 0.18);
  }

  const vx = resX + 1;
  const vz = resZ + 1;
  const vertCount = vx * vz;

  const positions = new Float32Array(vertCount * 3);
  const uvs = new Float32Array(vertCount * 2);
  const heights = new Float32Array(vertCount);
  const pathWeights = new Float32Array(vertCount);
  const colors = new Float32Array(vertCount * 3);

  const stats = {
    minH: Infinity,
    maxH: -Infinity,
    highRef: spec.base_height ?? 0,
    lowSumX: 0,
    lowSumZ: 0,
    lowCount: 0,
  };

  // Pass 1: evaluate exact grid vertex heights and UVs
  for (let iz = 0; iz < vz; iz++) {
    const tz = iz / resZ;
    const z = -halfZ + tz * sizeZ;
    for (let ix = 0; ix < vx; ix++) {
      const tx = ix / resX;
      const x = -halfX + tx * sizeX;
      const idx = iz * vx + ix;
      const { height, pathWeight } = evaluateTerrain(spec, x, z);

      positions[idx * 3] = x;
      positions[idx * 3 + 1] = height;
      positions[idx * 3 + 2] = z;
      uvs[idx * 2] = tx;
      uvs[idx * 2 + 1] = tz;
      heights[idx] = height;
      pathWeights[idx] = pathWeight;

      if (height < stats.minH) stats.minH = height;
      if (height > stats.maxH) stats.maxH = height;
      if (height < lowElev) {
        stats.lowSumX += x;
        stats.lowSumZ += z;
        stats.lowCount++;
      }
    }
  }

  // Pass 2: contour-aligned quad triangulation (eliminates stair-stepped diagonal aliasing on cliff lips & ridges)
  const indices = new Uint32Array(resX * resZ * 6);
  let ptr = 0;
  for (let iz = 0; iz < resZ; iz++) {
    for (let ix = 0; ix < resX; ix++) {
      const a = iz * vx + ix;
      const b = a + 1;
      const c = (iz + 1) * vx + ix;
      const d = c + 1;
      const diagAD = Math.abs(heights[a] - heights[d]);
      const diagBC = Math.abs(heights[b] - heights[c]);
      if (diagAD <= diagBC) {
        indices[ptr++] = a;
        indices[ptr++] = c;
        indices[ptr++] = d;
        indices[ptr++] = a;
        indices[ptr++] = d;
        indices[ptr++] = b;
      } else {
        indices[ptr++] = a;
        indices[ptr++] = c;
        indices[ptr++] = b;
        indices[ptr++] = b;
        indices[ptr++] = c;
        indices[ptr++] = d;
      }
    }
  }

  // Pass 3: rich landscape vertex coloring (readable path + verge, crevice AO, ridge highlight, rock strata)
  const dxStep = sizeX / resX;
  const dzStep = sizeZ / resZ;
  const cellSpan = (dxStep + dzStep) * 0.5;
  const detailTex = makeTerrainDetailTextures(seed, sizeX, sizeZ);
  // Compensate slightly for neutral detail albedo map averaging ~0.91
  const detailGain = detailTex.map ? 1.09 : 1.0;
  const tmpColor = new T.Color();

  for (let iz = 0; iz < vz; iz++) {
    const izM = Math.max(0, iz - 1);
    const izP = Math.min(resZ, iz + 1);
    for (let ix = 0; ix < vx; ix++) {
      const ixM = Math.max(0, ix - 1);
      const ixP = Math.min(resX, ix + 1);
      const idx = iz * vx + ix;

      const x = positions[idx * 3];
      const height = heights[idx];
      const z = positions[idx * 3 + 2];
      const pathWeight = pathWeights[idx];

      // Fast grid finite-difference normal + curvature (Laplacian)
      const hL = heights[iz * vx + ixM];
      const hR = heights[iz * vx + ixP];
      const hD = heights[izM * vx + ix];
      const hU = heights[izP * vx + ix];
      const spanX = (ixP - ixM) * dxStep;
      const spanZ = (izP - izM) * dzStep;
      const gx = (hR - hL) / Math.max(1e-5, spanX);
      const gz = (hU - hD) / Math.max(1e-5, spanZ);
      const ny = 1 / Math.hypot(gx, 1, gz);

      const steep = clamp(1 - clamp(ny, 0, 1), 0, 1);
      const slopeBlend = clamp((steep - slopeThresh * 0.45) / Math.max(0.05, slopeThresh * 0.75), 0, 1);
      const cliffBlend = clamp((steep - slopeThresh) / Math.max(0.08, 1 - slopeThresh), 0, 1);

      const laplacian = (hL + hR + hD + hU) * 0.25 - height;
      const concavity = clamp(laplacian / (cellSpan * 0.38), 0, 1);
      const convexity = clamp(-laplacian / (cellSpan * 0.36), 0, 1);

      // Macro organic biome patches so broad meadows/moors never look flat plastic
      const macroPatch = valueNoise2d(x * 0.14 + 2.1, z * 0.14 + 5.7, (seed + 331) >>> 0);
      const dryTurf = lerpRgb(flatC, highC, 0.16);
      const dampTurf = [flatC[0] * 0.84, flatC[1] * 0.90, flatC[2] * 0.92];
      const baseTurf = lerpRgb(dampTurf, dryTurf, macroPatch);

      // Readable path crown + darkened verge shoulder, protected from moderate slope erasure
      const corePath = smoothstep((pathWeight - 0.38) / 0.56);
      const verge = smoothstep(pathWeight * 2.6) * (1 - corePath);
      const treadNoise = (valueNoise2d(x * 1.45, z * 1.45, (seed + 617) >>> 0) - 0.5) * 0.08;
      const pathTread = lerpRgb(pathC, pathCrownC, 0.35 + corePath * 0.65);

      let col = lerpRgb(baseTurf, pathTread, pathWeight * (1 - cliffBlend));
      if (verge > 0.01) {
        const vergeCol = [baseTurf[0] * 0.76, baseTurf[1] * 0.78, baseTurf[2] * 0.80];
        col = lerpRgb(col, vergeCol, verge * 0.52 * (1 - cliffBlend));
      }
      if (corePath > 0.01) {
        col = [col[0] + treadNoise * corePath, col[1] + treadNoise * corePath, col[2] + treadNoise * 0.85 * corePath];
      }

      const slopeWeight = slopeBlend * 0.85 * (1 - pathWeight * 0.84);
      col = lerpRgb(col, slopeC, slopeWeight);
      col = lerpRgb(col, cliffC, cliffBlend);

      // Sedimentary / basalt geological strata bands on steep rock walls
      if (cliffBlend > 0.08 || slopeBlend > 0.35) {
        const rockFactor = Math.max(cliffBlend, (slopeBlend - 0.35) * 0.8);
        const strataWarp = valueNoise2d(x * 0.22 + 1.5, z * 0.22 + 3.9, (seed + 739) >>> 0);
        const band1 = Math.sin(height * 1.85 + strataWarp * 2.8);
        const band2 = Math.sin(height * 4.2 + strataWarp * 1.4);
        const strataDelta = (band1 * 0.065 + band2 * 0.032) * rockFactor;
        const veinMix = clamp(band1 * 0.5 + 0.5, 0, 1) * rockFactor * 0.22;
        col = lerpRgb(col, highC, veinMix);
        col = [col[0] + strataDelta, col[1] + strataDelta, col[2] + strataDelta * 1.1];
      }

      // Elevation shading
      if (height < lowElev) {
        const t = clamp((lowElev - height) / 6.0, 0, 1);
        col = lerpRgb(col, lowC, t * 0.82);
      } else if (height > highElev) {
        const t = clamp((height - highElev) / 4.0, 0, 1);
        col = lerpRgb(col, highC, t * 0.58);
      }

      // Curvature AO in crevices + weathered highlight along convex ridges & cliff brows
      const ao = 1 - concavity * 0.24;
      col = [col[0] * ao, col[1] * ao, col[2] * ao];
      if (convexity > 0.02) {
        col = lerpRgb(col, highC, convexity * 0.32);
      }

      const micro = (valueNoise2d(x * 0.78, z * 0.78, (seed + 443) >>> 0) - 0.5) * 0.05;
      tmpColor.setRGB(
        clamp((col[0] + micro) * detailGain, 0, 1),
        clamp((col[1] + micro) * detailGain, 0, 1),
        clamp((col[2] + micro) * detailGain, 0, 1),
        T.SRGBColorSpace
      );
      colors[idx * 3] = tmpColor.r;
      colors[idx * 3 + 1] = tmpColor.g;
      colors[idx * 3 + 2] = tmpColor.b;
    }
  }

  const geo = new T.BufferGeometry();
  geo.setAttribute('position', new T.BufferAttribute(positions, 3));
  geo.setAttribute('uv', new T.BufferAttribute(uvs, 2));
  geo.setAttribute('color', new T.BufferAttribute(colors, 3));
  geo.setIndex(new T.BufferAttribute(indices, 1));
  geo.computeVertexNormals();

  const terrainMat = new T.MeshStandardMaterial({
    vertexColors: true,
    roughness: 0.88,
    metalness: 0.05,
    map: detailTex.map,
    bumpMap: detailTex.bumpMap,
    bumpScale: 0.22,
    roughnessMap: detailTex.roughnessMap,
    flatShading: false,
  });

  const terrainMesh = new T.Mesh(geo, terrainMat);
  terrainMesh.name = 'TerrainSurface';
  terrainMesh.receiveShadow = true;
  terrainMesh.castShadow = true;
  group.add(terrainMesh);

  // Seamless distant horizon landscape surround (eliminates abrupt cut-off slab without assuming ocean)
  const horizonRing = buildDistantHorizonRing(spec, biome, atmoInfo, halfX, halfZ, waterLevel);
  group.add(horizonRing);

  // Layered chasm / valley atmospheric mist decks when terrain has drop-off relief
  const mistLayers = buildAbyssMistLayers(spec, biome, atmoInfo, stats, waterLevel);
  if (mistLayers) {
    group.add(mistLayers);
  }

  // Batched InstancedMesh rock & arched foliage scatter (low CPU/SwiftShader draw calls!)
  const scatter = spec.scatter || {};
  const rockCount = Math.min(400, Math.max(0, scatter.rock_count ?? 32));
  const tuftCount = Math.min(600, Math.max(0, scatter.tuft_count ?? 48));
  const minScale = scatter.min_scale ?? 0.22;
  const maxScale = Math.max(minScale, scatter.max_scale ?? 1.15);
  const avoidPath = scatter.avoid_path !== false;
  const maxSlope = scatter.max_slope ?? 0.62;

  const rand = makeRng((seed ^ 0x9e3779b9) >>> 0);
  const scatterHalfX = sizeX * 0.44;
  const scatterHalfZ = sizeZ * 0.44;
  const hasPath = (spec.features || []).some((f) => f.kind === 'path');
  const rockAnchors = [];

  const dummy = new T.Object3D();
  const upVec = new T.Vector3(0, 1, 0);
  const normVec = new T.Vector3();
  const alignQuat = new T.Quaternion();
  const spinQuat = new T.Quaternion();
  const instColor = new T.Color();

  const hasWater = Number.isFinite(waterLevel);
  const minRockElev = hasWater ? Math.max(lowElev - 1.2, waterLevel + 0.35) : lowElev - 1.2;
  const minTuftElev = hasWater ? Math.max(lowElev, waterLevel + 0.65) : lowElev;

  if (rockCount > 0) {
    const rockBase = new T.Color(scatter.rock_color || '#4b5360');
    const rockSlope = new T.Color(biome.slope_color || '#414954');
    const rockHigh = new T.Color(biome.high_color || '#6a7684');
    const rockDark = new T.Color(biome.cliff_color || '#252c36');

    const rockBuckets = [[], [], []];
    const targetAnchors = Math.max(1, Math.round(rockCount * 0.68));
    let totalPlaced = 0;
    let guard = 0;

    const tryAddRock = (rx, rz, scaleScale, styleOverride = -1, allowLip = false) => {
      if (Math.abs(rx) > scatterHalfX || Math.abs(rz) > scatterHalfZ) return false;
      const sample = evaluateTerrain(spec, rx, rz);
      if (avoidPath && sample.pathWeight > 0.24) return false;
      if (sample.height < minRockElev) return false;
      const n = evaluateTerrainNormal(spec, rx, rz);
      const steep = 1 - clamp(n[1], 0, 1);
      if (steep > (allowLip ? Math.min(0.82, maxSlope + 0.16) : maxSlope)) return false;

      const s = (minScale + Math.pow(rand(), 1.35) * (maxScale - minScale)) * scaleScale;
      const style = styleOverride >= 0 ? styleOverride : totalPlaced % 3;
      const sx = s * (0.85 + rand() * 0.48);
      const sy = s * (0.62 + rand() * 0.52);
      const sz = s * (0.85 + rand() * 0.48);

      // Align partially to surface normal & embed base cleanly into slope
      normVec.set(n[0], n[1], n[2]).lerp(upVec, 0.55).normalize();
      alignQuat.setFromUnitVectors(upVec, normVec);
      spinQuat.setFromAxisAngle(upVec, rand() * TAU);
      alignQuat.multiply(spinQuat);

      dummy.position.set(rx, sample.height + sy * 0.08 - steep * s * 0.14, rz);
      dummy.quaternion.copy(alignQuat);
      dummy.scale.set(sx, sy, sz);
      dummy.updateMatrix();

      // Natural tonal variety per rock instance
      const tintPick = rand();
      instColor.copy(rockBase);
      if (tintPick < 0.35) instColor.lerp(rockSlope, 0.35);
      else if (tintPick < 0.68) instColor.lerp(rockHigh, 0.25);
      else instColor.lerp(rockDark, 0.30);
      instColor.offsetHSL((rand() - 0.5) * 0.03, (rand() - 0.5) * 0.05, (rand() - 0.5) * 0.08);

      rockBuckets[style].push({ matrix: dummy.matrix.clone(), color: instColor.clone() });
      totalPlaced++;
      return { rx, rz, s };
    };

    // Pass A: anchor boulders + companion scree clusters
    while (totalPlaced < targetAnchors && guard < rockCount * 12) {
      guard++;
      const rx = (rand() * 2 - 1) * scatterHalfX;
      const rz = (rand() * 2 - 1) * scatterHalfZ;
      const placed = tryAddRock(rx, rz, 1.0, -1, false);
      if (placed) {
        rockAnchors.push(placed);
        // Cluster 1-2 smaller companion scree stones around larger boulders
        const companions = placed.s > (minScale + maxScale) * 0.42 ? 2 : 1;
        for (let c = 0; c < companions && totalPlaced < rockCount; c++) {
          const ang = rand() * TAU;
          const dist = placed.s * (0.65 + rand() * 0.85);
          tryAddRock(rx + Math.cos(ang) * dist, rz + Math.sin(ang) * dist, 0.42 + rand() * 0.32, 1, false);
        }
      }
    }

    // Pass B: subtle trail-verge framing stones (visual leading lines along path edges, never blocking center!)
    if (hasPath && totalPlaced < rockCount) {
      let pathGuard = 0;
      const pathBudget = Math.min(rockCount - totalPlaced, Math.max(4, Math.round(rockCount * 0.28)));
      let pathAdded = 0;
      while (pathAdded < pathBudget && pathGuard < pathBudget * 28) {
        pathGuard++;
        const rx = (rand() * 2 - 1) * scatterHalfX;
        const rz = (rand() * 2 - 1) * scatterHalfZ;
        const sample = evaluateTerrain(spec, rx, rz);
        if (sample.pathWeight < 0.04 || sample.pathWeight > 0.22) continue;
        if (tryAddRock(rx, rz, 0.48 + rand() * 0.26, 1, false)) {
          pathAdded++;
        }
      }
    }

    // Pass C: fill any remaining rock quota naturally
    while (totalPlaced < rockCount && guard < rockCount * 20) {
      guard++;
      const rx = (rand() * 2 - 1) * scatterHalfX;
      const rz = (rand() * 2 - 1) * scatterHalfZ;
      tryAddRock(rx, rz, 0.78 + rand() * 0.32, -1, true);
    }

    const rockMat = new T.MeshStandardMaterial({
      color: 0xffffff,
      roughness: 0.86,
      metalness: 0.06,
      flatShading: true,
    });

    for (let style = 0; style < 3; style++) {
      const list = rockBuckets[style];
      if (!list.length) continue;
      const rockGeo = makeRockGeometry((seed + 1009 + style * 1009) >>> 0, style);
      const inst = new T.InstancedMesh(rockGeo, rockMat, list.length);
      inst.name = `TerrainRocks_${style}`;
      inst.castShadow = true;
      inst.receiveShadow = true;
      for (let i = 0; i < list.length; i++) {
        inst.setMatrixAt(i, list[i].matrix);
        inst.setColorAt(i, list[i].color);
      }
      inst.instanceMatrix.needsUpdate = true;
      if (inst.instanceColor) inst.instanceColor.needsUpdate = true;
      group.add(inst);
    }
  }

  if (tuftCount > 0) {
    const tuftBase = new T.Color(scatter.tuft_color || '#2c4031');
    // Lift very dark nocturnal foliage subtly so arched wind-caught tips read cleanly against ground
    const tuftLum = 0.2126 * tuftBase.r + 0.7152 * tuftBase.g + 0.0722 * tuftBase.b;
    if (atmoInfo.isNight && tuftLum < 0.04) {
      tuftBase.offsetHSL(0, 0.02, 0.07);
    }
    const tuftDry = tuftBase.clone().offsetHSL(-0.07, -0.06, 0.11);
    const tuftCool = tuftBase.clone().lerp(new T.Color(biome.high_color || '#6a7684'), 0.22);

    const tuftBuckets = [[], []];
    let totalPlaced = 0;

    const tryAddTuft = (tx, tz, scaleMult = 1.0) => {
      if (Math.abs(tx) > scatterHalfX || Math.abs(tz) > scatterHalfZ) return false;
      const sample = evaluateTerrain(spec, tx, tz);
      if (avoidPath && sample.pathWeight > 0.20) return false;
      if (sample.height < minTuftElev) return false;
      const n = evaluateTerrainNormal(spec, tx, tz);
      const steep = 1 - clamp(n[1], 0, 1);
      if (steep > maxSlope * 0.78) return false;

      const style = rand() < 0.62 ? 0 : 1;
      const s = (0.72 + rand() * 0.92) * scaleMult;

      normVec.set(n[0], n[1], n[2]).lerp(upVec, 0.72).normalize();
      alignQuat.setFromUnitVectors(upVec, normVec);
      spinQuat.setFromAxisAngle(upVec, rand() * TAU);
      alignQuat.multiply(spinQuat);

      dummy.position.set(tx, sample.height - 0.03, tz);
      dummy.quaternion.copy(alignQuat);
      dummy.scale.set(s * (0.85 + rand() * 0.35), s * (0.80 + rand() * 0.45), s * (0.85 + rand() * 0.35));
      dummy.updateMatrix();

      const pick = rand();
      instColor.copy(tuftBase);
      if (pick < 0.36) instColor.lerp(tuftDry, 0.42);
      else if (pick < 0.65) instColor.lerp(tuftCool, 0.30);
      instColor.offsetHSL((rand() - 0.5) * 0.04, (rand() - 0.5) * 0.06, (rand() - 0.5) * 0.07);

      tuftBuckets[style].push({ matrix: dummy.matrix.clone(), color: instColor.clone() });
      totalPlaced++;
      return true;
    };

    // Cluster tufts near boulder bases so rocks feel rooted in the landscape
    for (let i = 0; i < rockAnchors.length && totalPlaced < Math.round(tuftCount * 0.35); i++) {
      const anchor = rockAnchors[i];
      const countNear = 1 + (rand() < 0.5 ? 1 : 0);
      for (let k = 0; k < countNear && totalPlaced < tuftCount; k++) {
        const ang = rand() * TAU;
        const dist = anchor.s * (0.55 + rand() * 0.75);
        tryAddTuft(anchor.rx + Math.cos(ang) * dist, anchor.rz + Math.sin(ang) * dist, 0.92);
      }
    }

    // Frame trail shoulders with soft grass/heather tussocks for visual path guidance
    if (hasPath && totalPlaced < tuftCount) {
      const vergeTarget = Math.min(tuftCount, totalPlaced + Math.round(tuftCount * 0.25));
      let vGuard = 0;
      while (totalPlaced < vergeTarget && vGuard < tuftCount * 16) {
        vGuard++;
        const tx = (rand() * 2 - 1) * scatterHalfX;
        const tz = (rand() * 2 - 1) * scatterHalfZ;
        const sample = evaluateTerrain(spec, tx, tz);
        if (sample.pathWeight < 0.04 || sample.pathWeight > 0.20) continue;
        tryAddTuft(tx, tz, 0.85 + rand() * 0.25);
      }
    }

    // Natural clumped organic patches across remaining ground
    let guard = 0;
    while (totalPlaced < tuftCount && guard < tuftCount * 14) {
      guard++;
      const cx = (rand() * 2 - 1) * scatterHalfX;
      const cz = (rand() * 2 - 1) * scatterHalfZ;
      if (tryAddTuft(cx, cz, 1.0)) {
        const cluster = 1 + Math.floor(rand() * 3);
        for (let k = 0; k < cluster && totalPlaced < tuftCount; k++) {
          const ang = rand() * TAU;
          const dist = 0.35 + rand() * 1.15;
          tryAddTuft(cx + Math.cos(ang) * dist, cz + Math.sin(ang) * dist, 0.78 + rand() * 0.35);
        }
      }
    }

    const tuftMat = new T.MeshStandardMaterial({
      color: 0xffffff,
      vertexColors: true,
      roughness: 0.84,
      metalness: 0.02,
      side: T.DoubleSide,
    });

    const foliageGroup = new T.Group();
    foliageGroup.name = 'TerrainFoliage';
    for (let style = 0; style < 2; style++) {
      const list = tuftBuckets[style];
      if (!list.length) continue;
      const tuftGeo = makeArchedTuftGeometry((seed + 5003 + style * 1103) >>> 0, style);
      const inst = new T.InstancedMesh(tuftGeo, tuftMat, list.length);
      inst.name = `TerrainTufts_${style}`;
      inst.castShadow = true;
      inst.receiveShadow = true;
      for (let i = 0; i < list.length; i++) {
        inst.setMatrixAt(i, list[i].matrix);
        inst.setColorAt(i, list[i].color);
      }
      inst.instanceMatrix.needsUpdate = true;
      if (inst.instanceColor) inst.instanceColor.needsUpdate = true;
      foliageGroup.add(inst);
    }
    if (foliageGroup.children.length) {
      group.add(foliageGroup);
    }
  }

  return group;
}

/**
 * Build directional gradient sky dome, high-altitude wind-streaked clouds,
 * varied-magnitude starfield, moon/sun disc + color-matched atmospheric halo,
 * balanced fog, and cinematic scene lighting for day, twilight, or night.
 */
export function buildAtmosphereGroup(spec, scene, lights, waterLevel = null) {
  const atmo = spec?.atmosphere || NIGHT_CLIFF_TERRAIN.atmosphere;
  const seed = (spec?.seed ?? 42) >>> 0;
  const hasWater = Number.isFinite(waterLevel);
  const group = new T.Group();
  group.name = 'TerrainAtmosphere';

  const info = classifyAtmosphere(atmo);
  const { skyTop, liftedHor, effectiveFog, celestialColor, rimColor, isNight, isTwilight, isDay } = info;
  const abyssCol = effectiveFog.clone().multiplyScalar(isNight ? 0.58 : 0.72);

  const mDir = atmo.moon_direction || [-0.35, 0.52, 0.78];
  const moonVec = new T.Vector3(mDir[0], mDir[1], mDir[2]);
  if (moonVec.lengthSq() < 1e-6) moonVec.set(-0.35, 0.52, 0.78);
  moonVec.normalize();

  // Horizontal azimuth vector toward moon/sun for directional horizon scatter
  const horizCel = new T.Vector3(moonVec.x, 0, moonVec.z);
  if (horizCel.lengthSq() > 1e-6) horizCel.normalize();

  // 1. Directional Gradient Sky Dome with Luminous Horizon Band & Celestial Scatter
  const span = Math.max(spec?.size_x ?? 40, spec?.size_z ?? 48);
  const domeRadius = Math.max(148, Math.min(180, span * 3.2));
  const domeGeo = new T.SphereGeometry(domeRadius, 40, 24);
  const pos = domeGeo.attributes.position;
  const cols = new Float32Array(pos.count * 3);
  const cTmp = new T.Color();
  const dirTmp = new T.Vector3();
  const glowTint = celestialColor.clone().lerp(liftedHor, 0.35);

  for (let i = 0; i < pos.count; i++) {
    dirTmp.set(pos.getX(i), pos.getY(i), pos.getZ(i)).normalize();
    const yNorm = clamp(dirTmp.y, -1, 1);

    if (yNorm >= 0) {
      // Multi-stop vertical transition: luminous horizon band -> mid-sky -> rich zenith
      const midSky = liftedHor.clone().lerp(skyTop, 0.56);
      if (yNorm < 0.24) {
        cTmp.copy(liftedHor).lerp(midSky, smoothstep(yNorm / 0.24));
      } else {
        cTmp.copy(midSky).lerp(skyTop, Math.pow((yNorm - 0.24) / 0.76, 0.72));
      }

      // Narrow luminous atmospheric horizon haze strip for silhouette separation
      const horBand = Math.exp(-Math.pow((yNorm - 0.03) / 0.11, 2));
      const azDot = clamp(dirTmp.x * horizCel.x + dirTmp.z * horizCel.z, -1, 1);
      const azFactor = 0.55 + 0.45 * (azDot * 0.5 + 0.5);
      const baseHorGlow = isNight ? (hasWater ? 0.14 : 0.075) : isTwilight ? 0.30 : 0.14;
      const horGlowAmt = baseHorGlow * horBand * azFactor;
      cTmp.lerp(glowTint, clamp(horGlowAmt, 0, 0.45));

      // Directional Mie scattering bloom around moon/sun
      const sunDot = clamp(dirTmp.dot(moonVec), 0, 1);
      const broadScatter = Math.pow(sunDot, 5.0) * (isNight ? 0.22 : isTwilight ? 0.35 : 0.28);
      const tightScatter = Math.pow(sunDot, 28.0) * (isNight ? 0.34 : 0.45);
      cTmp.lerp(celestialColor, clamp(broadScatter + tightScatter, 0, 0.65));

      // On coastal water scenes anchor the lowest sea horizon seamlessly to scene fog
      if (hasWater && yNorm < 0.05) {
        cTmp.lerp(effectiveFog, 1 - smoothstep(yNorm / 0.05));
      }
    } else {
      // Smooth descent below horizon into deep atmospheric haze (seam-free against ocean edge)
      const lowerAnchor = hasWater ? effectiveFog : liftedHor;
      cTmp.copy(lowerAnchor).lerp(abyssCol, smoothstep(clamp(-yNorm * 2.4, 0, 1)));
    }

    cols[i * 3] = clamp(cTmp.r, 0, 1);
    cols[i * 3 + 1] = clamp(cTmp.g, 0, 1);
    cols[i * 3 + 2] = clamp(cTmp.b, 0, 1);
  }
  domeGeo.setAttribute('color', new T.BufferAttribute(cols, 3));
  const dome = new T.Mesh(
    domeGeo,
    new T.MeshBasicMaterial({ vertexColors: true, side: T.BackSide, fog: false, depthWrite: false })
  );
  dome.name = 'SkyDome';
  group.add(dome);

  // 2. Subtle High-Altitude Wind-Streaked Cloud Veil (1 draw call)
  const cloudTex = makeSkyCloudTexture(seed);
  if (cloudTex) {
    const cloudGeo = new T.SphereGeometry(132, 32, 14, 0, TAU, 0.06, Math.PI * 0.45);
    const cloudColor = isNight
      ? liftedHor.clone().lerp(celestialColor, 0.42)
      : isTwilight
      ? liftedHor.clone().lerp(celestialColor, 0.55)
      : new T.Color('#ffffff').lerp(celestialColor, 0.20);
    const cloudMat = new T.MeshBasicMaterial({
      color: cloudColor,
      map: cloudTex,
      transparent: true,
      opacity: isNight ? 0.24 : isTwilight ? 0.34 : 0.32,
      side: T.BackSide,
      depthWrite: false,
      fog: false,
    });
    const clouds = new T.Mesh(cloudGeo, cloudMat);
    clouds.name = 'SkyCloudVeil';
    clouds.userData.terrainAnim = { kind: 'clouds', baseRotY: 0, speed: 0.0045 };
    group.add(clouds);
  }

  // 3. Varied-Magnitude Procedural Starfield (attenuated naturally near horizon & moon glare)
  const starDensity = clamp(atmo.star_density ?? (isNight ? 0.85 : 0), 0, 2);
  const starCount = Math.round(starDensity * 440);
  if (starCount > 0) {
    const rand = makeRng((seed + 7777) >>> 0);
    const starPos = new Float32Array(starCount * 3);
    const starCol = new Float32Array(starCount * 3);
    const sDir = new T.Vector3();
    for (let i = 0; i < starCount; i++) {
      const theta = rand() * TAU;
      const phi = Math.acos(0.10 + rand() * 0.90);
      const r = 122 + rand() * 8;
      const sx = r * Math.sin(phi) * Math.cos(theta);
      const sy = r * Math.cos(phi);
      const sz = r * Math.sin(phi) * Math.sin(theta);
      starPos[i * 3] = sx;
      starPos[i * 3 + 1] = sy;
      starPos[i * 3 + 2] = sz;

      sDir.set(sx, sy, sz).normalize();
      const horizonFade = smoothstep((sDir.y - 0.08) / 0.22);
      const moonGlare = 1 - smoothstep((sDir.dot(moonVec) - 0.92) / 0.07) * 0.75;
      // Power-law star magnitude distribution (mostly subtle stars + crisp hero stars)
      const mag = 0.25 + Math.pow(rand(), 2.2) * 0.75;
      const lum = mag * horizonFade * moonGlare;

      // Subtle astrophysical color temperature variation (cool blue-white, ivory, pale amber)
      const temp = rand();
      const cr = temp > 0.75 ? 1.0 : 0.84 + rand() * 0.14;
      const cg = temp > 0.75 ? 0.92 : 0.90 + rand() * 0.09;
      const cb = temp > 0.75 ? 0.82 : 1.0;

      starCol[i * 3] = lum * cr;
      starCol[i * 3 + 1] = lum * cg;
      starCol[i * 3 + 2] = lum * cb;
    }
    const starGeo = new T.BufferGeometry();
    starGeo.setAttribute('position', new T.BufferAttribute(starPos, 3));
    starGeo.setAttribute('color', new T.BufferAttribute(starCol, 3));
    const stars = new T.Points(
      starGeo,
      new T.PointsMaterial({
        size: 1.35,
        sizeAttenuation: false,
        vertexColors: true,
        fog: false,
        transparent: true,
        // A star attenuated to zero should disappear into the sky.
        blending: T.AdditiveBlending,
        depthWrite: false,
        opacity: isDay ? 0.14 : 0.72,
      })
    );
    stars.name = 'Starfield';
    group.add(stars);
  }

  // 4. Celestial Disc (Moon or Sun) + Color-Matched Atmospheric Glow Halo
  if (moonVec.y > 0.03) {
    const moonDist = 114;
    const discRadius = isNight ? 4.3 : 5.0;
    const lunarTex = isNight ? makeLunarDiscTexture(seed) : null;
    const discColor = celestialColor.clone().lerp(new T.Color(0xffffff), isNight ? 0.45 : 0.68);
    const moonMesh = new T.Mesh(
      new T.SphereGeometry(discRadius, 24, 18),
      new T.MeshBasicMaterial({ color: discColor, map: lunarTex, fog: false })
    );
    moonMesh.position.copy(moonVec).multiplyScalar(moonDist);
    moonMesh.name = 'MoonDisc';
    group.add(moonMesh);

    if (typeof document !== 'undefined') {
      const c = document.createElement('canvas');
      c.width = c.height = 128;
      const ctx = c.getContext('2d');
      const core = celestialColor.clone().lerp(new T.Color(0xffffff), 0.55);
      const mid = celestialColor.clone().lerp(liftedHor, 0.25);
      const toRgba = (col, a) =>
        `rgba(${Math.round(clamp(col.r, 0, 1) * 255)}, ${Math.round(clamp(col.g, 0, 1) * 255)}, ${Math.round(
          clamp(col.b, 0, 1) * 255
        )}, ${a})`;
      const g = ctx.createRadialGradient(64, 64, 6, 64, 64, 64);
      g.addColorStop(0, toRgba(core, isNight ? 0.72 : 0.80));
      g.addColorStop(0.28, toRgba(mid, isNight ? 0.30 : 0.38));
      g.addColorStop(0.65, toRgba(mid, isNight ? 0.09 : 0.12));
      g.addColorStop(1, toRgba(mid, 0.0));
      ctx.fillStyle = g;
      ctx.fillRect(0, 0, 128, 128);
      const halo = new T.Sprite(
        new T.SpriteMaterial({
          map: new T.CanvasTexture(c),
          transparent: true,
          blending: T.AdditiveBlending,
          depthWrite: false,
          fog: false,
        })
      );
      halo.name = 'CelestialHalo';
      halo.position.copy(moonMesh.position);
      const haloScale = isNight ? 32 : 42;
      halo.scale.set(haloScale, haloScale, 1);
      group.add(halo);
    }
  }

  // 5. Scene Fog & Background (cleaner atmospheric value for aerial perspective separation)
  scene.background = effectiveFog.clone();
  const fogDensity = clamp(atmo.fog_density ?? 0.02, 0, 0.5);
  scene.fog = fogDensity > 0 ? new T.FogExp2(effectiveFog, fogDensity) : null;

  // 6. Cinematic High-Contrast Scene Lighting Rig (Day / Twilight / Night + Crisp Silhouette Rim)
  if (lights) {
    const sizeSpan = Math.max(spec?.size_x ?? 40, spec?.size_z ?? 48);
    const shadowHalf = clamp(sizeSpan * 0.44, 15, 28);
    const baseKeyIntensity = atmo.moon_intensity ?? (isNight ? 1.6 : 1.75);

    // Cross-axis perpendicular vector for fill light so side/profile shots always retain form
    const perpX = moonVec.z;
    const perpZ = -moonVec.x;
    const perpLen = Math.max(1e-4, Math.hypot(perpX, perpZ));
    const fx = (perpX / perpLen) * 14;
    const fz = (perpZ / perpLen) * 14;

    if (isNight) {
      // Lower hemisphere ambient fill -> real shadow depth instead of uniform murky navy!
      lights.hemi.color.copy(liftedHor.clone().lerp(celestialColor, 0.42));
      lights.hemi.groundColor.copy(new T.Color(spec?.biome?.low_color || '#121b2b').lerp(new T.Color('#231e1c'), 0.22));
      lights.hemi.intensity = 0.62;

      // Crisp directional moonlight key
      lights.key.color.copy(celestialColor.clone().lerp(new T.Color('#eef5ff'), 0.18));
      lights.key.intensity = clamp(baseKeyIntensity * 1.42, 1.55, 3.1);
      lights.key.position.copy(moonVec).multiplyScalar(24);

      // Strong low-raking rim light for unmistakable character & crag silhouette separation
      lights.rim.color.copy(rimColor.clone().lerp(new T.Color('#d8ebff'), 0.25));
      lights.rim.intensity = 3.05;
      lights.rim.position.set(-moonVec.x * 16, clamp(moonVec.y * 8.5, 4.0, 7.6), -moonVec.z * 16);

      // Subtle neutral-warm pewter cross-axis bounce fill so faces & dark outfits remain legible
      lights.fill.color.set('#e6d3c2');
      lights.fill.intensity = 0.68;
      lights.fill.position.set(fx, 4.8, fz);
    } else if (isTwilight) {
      lights.hemi.color.copy(liftedHor.clone().lerp(celestialColor, 0.25));
      lights.hemi.groundColor.copy(new T.Color(spec?.biome?.low_color || '#222838'));
      lights.hemi.intensity = 0.88;

      lights.key.color.copy(celestialColor);
      lights.key.intensity = clamp(baseKeyIntensity * 1.32, 1.6, 3.0);
      lights.key.position.copy(moonVec).multiplyScalar(24);

      lights.rim.color.copy(rimColor);
      lights.rim.intensity = 2.35;
      lights.rim.position.set(-moonVec.x * 15, clamp(moonVec.y * 9, 4.5, 9.0), -moonVec.z * 15);

      lights.fill.color.copy(skyTop.clone().lerp(new T.Color('#b8cbe0'), 0.55));
      lights.fill.intensity = 0.54;
      lights.fill.position.set(fx, 5.5, fz);
    } else {
      // Crisp Daylight / Alpine Sun
      lights.hemi.color.copy(skyTop.clone().lerp(new T.Color('#e8f2ff'), 0.45));
      lights.hemi.groundColor.copy(new T.Color(spec?.biome?.path_color || '#7d6e58').lerp(new T.Color('#4d463c'), 0.35));
      lights.hemi.intensity = 1.02;

      lights.key.color.copy(celestialColor);
      lights.key.intensity = clamp(baseKeyIntensity * 1.25, 1.7, 3.1);
      lights.key.position.copy(moonVec).multiplyScalar(26);

      lights.rim.color.copy(rimColor);
      lights.rim.intensity = 1.75;
      lights.rim.position.set(-moonVec.x * 16, Math.max(5.5, moonVec.y * 10), -moonVec.z * 16);

      lights.fill.color.copy(liftedHor.clone().lerp(new T.Color('#eef4ff'), 0.55));
      lights.fill.intensity = 0.52;
      lights.fill.position.set(fx, 6.0, fz);
    }

    Object.assign(lights.key.shadow.camera, {
      left: -shadowHalf,
      right: shadowHalf,
      bottom: -shadowHalf,
      top: shadowHalf,
      near: 1,
      far: 80,
    });
    lights.key.shadow.camera.updateProjectionMatrix();
  }

  return group;
}

/**
 * Deterministic animation updater for terrain & atmosphere groups.
 * Safe to invoke on `terrainGroup`, `atmosphereGroup`, or a parent `Scene`/`Group`.
 * Pure function of `seconds` (idempotent at `seconds = 0`, supports scrubbing).
 */
export function updateTerrain(group, seconds = 0) {
  if (!group || !Number.isFinite(seconds)) return;
  group.traverse((obj) => {
    const anim = obj.userData?.terrainAnim;
    if (!anim) return;
    if (anim.kind === 'mist') {
      const sway = Math.sin(seconds * 0.28 + anim.phase);
      const swell = Math.cos(seconds * 0.19 + anim.phase * 1.3);
      obj.position.set(
        anim.baseX + anim.driftX * sway * 2.4,
        anim.baseY + swell * 0.22,
        anim.baseZ + anim.driftZ * sway * 2.4
      );
      obj.rotation.y = anim.baseRotY + seconds * 0.012 * (anim.driftX >= 0 ? 1 : -1);
      if (obj.material && typeof anim.baseOpacity === 'number') {
        obj.material.opacity = clamp(anim.baseOpacity * (0.93 + 0.07 * swell), 0.04, 0.72);
      }
    } else if (anim.kind === 'clouds') {
      obj.rotation.y = anim.baseRotY + seconds * anim.speed;
    }
  });
}

/**
 * Configure nocturnal moonlight, twilight, or warm daytime studio lighting when a
 * scene specifies a `lighting_mood` without a full `TerrainSpec`.
 */
export function applyLightingMood(scene, lights, lightingMood) {
  if (!lights) return;
  const mood = String(lightingMood || '').toLowerCase();
  const isNight = /(night|moon|dark|midnight|noir|cliff)/.test(mood);
  const isTwilight = !isNight && /(dusk|dawn|sunset|sunrise|twilight|golden)/.test(mood);

  if (isNight) {
    scene.background = new T.Color(0x132036);
    scene.fog = new T.FogExp2(0x16243b, 0.019);
    lights.hemi.color.setHex(0x5272a8);
    lights.hemi.groundColor.setHex(0x181c26);
    lights.hemi.intensity = 0.62;
    lights.key.color.setHex(0xd4e6ff);
    lights.key.intensity = 2.25;
    lights.key.position.set(-7, 11, 14);
    lights.rim.color.setHex(0x90c2ff);
    lights.rim.intensity = 2.95;
    lights.rim.position.set(6, 5.5, -12);
    lights.fill.color.setHex(0x96a4b8);
    lights.fill.intensity = 0.48;
    lights.fill.position.set(11, 4.8, 5);
  } else if (isTwilight) {
    scene.background = new T.Color(0x3a3248);
    scene.fog = new T.FogExp2(0x4b3f54, 0.014);
    lights.hemi.color.setHex(0xd8a894);
    lights.hemi.groundColor.setHex(0x28293b);
    lights.hemi.intensity = 0.88;
    lights.key.color.setHex(0xffcb96);
    lights.key.intensity = 2.2;
    lights.key.position.set(-10, 6.5, 10);
    lights.rim.color.setHex(0x9cb8ef);
    lights.rim.intensity = 2.3;
    lights.rim.position.set(8, 5.5, -9);
    lights.fill.color.setHex(0x889ec4);
    lights.fill.intensity = 0.52;
    lights.fill.position.set(9, 4.5, 8);
  } else {
    scene.fog = null;
    lights.hemi.color.setHex(0xfffaff);
    lights.hemi.groundColor.setHex(0xffd9c6);
    lights.hemi.intensity = 1.64;
    lights.key.color.setHex(0xfff3e5);
    lights.key.intensity = 1.96;
    lights.key.position.set(-3.2, 7.2, 4.4);
    Object.assign(lights.key.shadow.camera, { left: -6, right: 6, bottom: -4, top: 6, near: 0.1, far: 24 });
    lights.key.shadow.camera.updateProjectionMatrix();
    lights.rim.color.setHex(0xffedd7);
    lights.rim.intensity = 2.0;
    lights.rim.position.set(1.5, 3.4, -4.5);
    lights.fill.color.setHex(0xfaf5ff);
    lights.fill.intensity = 0.55;
    lights.fill.position.set(4.2, 2.2, 4.2);
  }
}
