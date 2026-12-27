#!/usr/bin/env node
// Headless Slate 3D Engine -> Binary Geometry Bridge for Native Apple Metal (wgpu).
//
// Zero Chromium, zero WebGL, zero browser: runs Slate's real Character Studio
// (8,005-vertex sculpted portrait + 52 ARKit morph targets, procedural 3D hair,
// pattern-compiled cloth-simulated wardrobe garments, sculpted anatomical body,
// articulated hands & shoes), locomotion, braking stops, procedural terrain,
// water, and cinematography solver in pure Node.js, streaming interleaved
// world-space triangle buffers directly into Slate Studio's Rust Apple Metal
// GPU rasterizer.

import fs from 'node:fs';
import readline from 'node:readline';
import { register } from 'node:module';

const threeUrl = new URL('../studio/vendor/three.module.min.js', import.meta.url).href;
register(
  'data:text/javascript,' +
    encodeURIComponent(`export async function resolve(s, c, next) {
      if (s === 'three') return { shortCircuit: true, url: ${JSON.stringify(threeUrl)} };
      return next(s, c);
    }`),
);

const T = await import('../studio/vendor/three.module.min.js');
const { dispose } = await import('../studio/mesh.mjs');
const { animateActor, buildFilmRig } = await import('../../slate-studio/actor-performance.mjs');
const { directCamera } = await import('../../slate-studio/cinematography.mjs');
const {
  evaluateTerrainHeight,
  buildTerrainGroup,
  updateTerrain,
} = await import('../../slate-studio/terrain.mjs');
const { createWater } = await import('../../slate-studio/water.mjs');

// Binary packet protocol (little-endian):
//   u32 magic = 0x534C4D31 ("SLM1")
//   u32 status (0 = ok, 1 = error)
//   u32 vertex_count (number of SceneVertex entries; each = 10 x f32 = 40 bytes)
//   u32 flags
//   f32[16] view_proj (column-major, OpenGL/Three -> wgpu Z in [0, 1] remapped)
//   f32[3]  camera_pos
//   f32     lens_mm
//   f32[3]  bg_rgb (linear)
//   f32[3]  sky_top_rgb (linear)
//   f32[3]  key_dir
//   f32[3]  key_color
//   f32[3]  rim_dir
//   f32[3]  rim_color
//   f32[3]  fog_params [density, start, end]
//   f32     is_night (0.0 or 1.0)
//   f32[vertex_count * 10]: [px, py, pz, nx, ny, nz, r, g, b, emissive]

const MAGIC = 0x534c4d31;
const HEADER_FLOATS = 16 + 3 + 1 + 3 + 3 + 3 + 3 + 3 + 3 + 3 + 1; // 42 floats
const HEADER_BYTES = 16 + HEADER_FLOATS * 4; // 184 bytes

const _v0 = new T.Vector3();
const _v1 = new T.Vector3();
const _v2 = new T.Vector3();
const _e1 = new T.Vector3();
const _e2 = new T.Vector3();
const _fn = new T.Vector3();
const _n0 = new T.Vector3();
const _n1 = new T.Vector3();
const _n2 = new T.Vector3();
const _tmpMat = new T.Matrix4();
const _instMat = new T.Matrix4();
const _normMat = new T.Matrix3();
const _col = new T.Color();
const _em = new T.Color();
const _instCol = new T.Color();

// Convert Three.js NDC [-1, 1] Z into wgpu/Metal NDC [0, 1] Z.
const _zRemap = new T.Matrix4().set(
  1, 0, 0, 0,
  0, 1, 0, 0,
  0, 0, 0.5, 0.5,
  0, 0, 0, 1,
);
const _vpMat = new T.Matrix4();

function srgbToLinear(c) {
  return Math.pow(Math.max(0, Math.min(1, c)), 2.2);
}

function parseHexLinear(hex, fallback) {
  if (typeof hex !== 'string') return fallback;
  const s = hex.trim().replace(/^#/, '');
  if (!/^[0-9a-fA-F]{6}$/.test(s)) return fallback;
  const n = parseInt(s, 16);
  return [
    srgbToLinear(((n >> 16) & 255) / 255),
    srgbToLinear(((n >> 8) & 255) / 255),
    srgbToLinear((n & 255) / 255),
  ];
}

// Tint subtle anatomical lips, brows & blush into the headless portrait mesh so
// sculpted facial features read richly on Metal without needing a DOM 2D canvas.
function paintPortraitHeadlessVertexColors(rig, rec) {
  const face = rig?.portrait;
  if (!face || !face.geometry || !rig.landmarks) return;
  const g = face.geometry;
  const pos = g.attributes.position;
  const idMorph = g.morphAttributes?.position?.[0];
  const f = rig.landmarks;
  const p = rig.p || {};
  const skinCol = new T.Color(p.skin || '#e79b6a');
  const hairCol = new T.Color(p.hair || '#201a24');
  const lipCol = skinCol.clone().lerp(new T.Color('#b84552'), 0.42);
  const blushCol = skinCol.clone().lerp(new T.Color('#e05660'), 0.24 * (p.blush ?? 0.5));
  const browCol = skinCol.clone().lerp(hairCol, 0.72);
  const mouthInterior = new T.Color('#3b1822');

  const colors = new Float32Array(pos.count * 3);
  const tmp = new T.Color();
  const { ex, ey, ew, eh, my } = f;

  for (let i = 0; i < pos.count; i++) {
    const x = pos.getX(i) + (idMorph ? idMorph.getX(i) : 0);
    const y = pos.getY(i) + (idMorph ? idMorph.getY(i) : 0);
    const z = pos.getZ(i) + (idMorph ? idMorph.getZ(i) : 0);
    tmp.copy(skinCol);

    if (z > 0.15) {
      // Soft cheek blush
      const dxC = (Math.abs(x) - (ex + 0.12)) / 0.22;
      const dyC = (y - (ey - eh - 0.11)) / 0.13;
      const cheekD = dxC * dxC + dyC * dyC;
      if (cheekD < 1.0) {
        tmp.lerp(blushCol, (1.0 - cheekD) * 0.55);
      }
      // Sculpted eyebrows above eye socket
      const dxB = (Math.abs(x) - ex) / (ew * 1.15);
      const dyB = (y - (ey + eh + 0.085)) / 0.036;
      const browD = dxB * dxB + dyB * dyB;
      if (browD < 1.0) {
        tmp.lerp(browCol, (1.0 - browD) * 0.82);
      }
      // Lips around mouth landmark
      const dxL = x / 0.175;
      const dyL = (y - my) / 0.055;
      const lipD = dxL * dxL + dyL * dyL;
      if (lipD < 1.0) {
        tmp.lerp(lipCol, (1.0 - lipD) * 0.78);
      }
      if (lipD < 0.22 && z < 0.52) {
        tmp.lerp(mouthInterior, 0.75);
      }
    }
    colors[i * 3] = tmp.r;
    colors[i * 3 + 1] = tmp.g;
    colors[i * 3 + 2] = tmp.b;
  }
  g.setAttribute('color', new T.Float32BufferAttribute(colors, 3));
  if (face.material) {
    face.material.vertexColors = true;
    face.material.color.setHex(0xffffff);
  }
}

// Growable Float32 vertex builder (10 floats per vertex).
class VertexSink {
  constructor(initialVerts = 131072) {
    this.data = new Float32Array(initialVerts * 10);
    this.count = 0;
  }
  reset() {
    this.count = 0;
  }
  ensure(extraVerts) {
    const needed = (this.count + extraVerts) * 10;
    if (needed <= this.data.length) return;
    let nextCap = this.data.length * 2;
    while (nextCap < needed) nextCap *= 2;
    const grown = new Float32Array(nextCap);
    grown.set(this.data.subarray(0, this.count * 10));
    this.data = grown;
  }
  pushTri(p0, p1, p2, n0, n1, n2, c0, c1, c2, emissive) {
    this.ensure(3);
    let o = this.count * 10;
    const d = this.data;
    d[o++] = p0.x; d[o++] = p0.y; d[o++] = p0.z;
    d[o++] = n0.x; d[o++] = n0.y; d[o++] = n0.z;
    d[o++] = c0[0]; d[o++] = c0[1]; d[o++] = c0[2];
    d[o++] = emissive;

    d[o++] = p1.x; d[o++] = p1.y; d[o++] = p1.z;
    d[o++] = n1.x; d[o++] = n1.y; d[o++] = n1.z;
    d[o++] = c1[0]; d[o++] = c1[1]; d[o++] = c1[2];
    d[o++] = emissive;

    d[o++] = p2.x; d[o++] = p2.y; d[o++] = p2.z;
    d[o++] = n2.x; d[o++] = n2.y; d[o++] = n2.z;
    d[o++] = c2[0]; d[o++] = c2[1]; d[o++] = c2[2];
    d[o++] = emissive;
    this.count += 3;
  }
}

function resolveMaterial(mat) {
  const m = Array.isArray(mat) ? mat[0] : mat;
  if (!m) return { r: 0.75, g: 0.72, b: 0.68, emissive: 0.0, useVertexColors: false, visible: true };
  if (m.visible === false || m.isShadowMaterial || (m.transparent && m.opacity !== undefined && m.opacity < 0.08)) {
    return { r: 0, g: 0, b: 0, emissive: 0, useVertexColors: false, visible: false };
  }
  _col.setRGB(0.75, 0.72, 0.68);
  if (m.color && m.color.isColor) {
    _col.copy(m.color);
  }
  let em = 0.0;
  if (m.emissive && m.emissive.isColor) {
    _em.copy(m.emissive);
    const intensity = m.emissiveIntensity ?? 1.0;
    const lum = (_em.r * 0.299 + _em.g * 0.587 + _em.b * 0.114) * intensity;
    em = Math.min(1.5, lum);
    if (em > 0.25 && _col.r + _col.g + _col.b < 0.05) {
      _col.copy(_em);
    }
  }
  return {
    r: _col.r,
    g: _col.g,
    b: _col.b,
    emissive: em,
    useVertexColors: Boolean(m.vertexColors),
    visible: true,
  };
}

// Compute deformed vertex position in local mesh space (morph targets + bone skinning).
function evalMeshVertex(mesh, posAttr, morphAttrs, influences, index, outVec) {
  outVec.fromBufferAttribute(posAttr, index);
  if (morphAttrs && influences) {
    for (let m = 0; m < morphAttrs.length; m++) {
      const w = influences[m];
      if (w && Math.abs(w) > 1e-4) {
        const ma = morphAttrs[m];
        outVec.x += ma.getX(index) * w;
        outVec.y += ma.getY(index) * w;
        outVec.z += ma.getZ(index) * w;
      }
    }
  }
  if (mesh.isSkinnedMesh && mesh.skeleton) {
    mesh.applyBoneTransform(index, outVec);
  }
}

function appendObjectTree(rootObj, sink) {
  rootObj.traverse(node => {
    if (!node.visible || !node.isMesh || !node.geometry) return;
    const matInfo = resolveMaterial(node.material);
    if (!matInfo.visible) return;

    const geom = node.geometry;
    const posAttr = geom.attributes?.position;
    if (!posAttr || posAttr.count < 3) return;
    const normAttr = geom.attributes?.normal;
    const colAttr = matInfo.useVertexColors ? geom.attributes?.color : null;
    const idxAttr = geom.index;
    const triCount = Math.floor((idxAttr ? idxAttr.count : posAttr.count) / 3);
    if (triCount <= 0) return;

    const morphAttrs = geom.morphAttributes?.position || null;
    const influences = node.morphTargetInfluences || null;
    const isSkinned = Boolean(node.isSkinnedMesh && node.skeleton);
    if (isSkinned) {
      node.skeleton.update();
    }

    const baseR = matInfo.r;
    const baseG = matInfo.g;
    const baseB = matInfo.b;
    const emissive = matInfo.emissive;

    // InstancedMesh (e.g. grass tufts, rocks, trees on procedural terrain)
    if (node.isInstancedMesh) {
      const instCount = node.count || 0;
      const hasInstColor = Boolean(node.instanceColor);
      for (let inst = 0; inst < instCount; inst++) {
        node.getMatrixAt(inst, _instMat);
        _tmpMat.multiplyMatrices(node.matrixWorld, _instMat);
        _normMat.getNormalMatrix(_tmpMat);
        let ir = baseR, ig = baseG, ib = baseB;
        if (hasInstColor) {
          node.getColorAt(inst, _instCol);
          ir *= _instCol.r;
          ig *= _instCol.g;
          ib *= _instCol.b;
        }
        for (let t = 0; t < triCount; t++) {
          const i0 = idxAttr ? idxAttr.getX(t * 3) : t * 3;
          const i1 = idxAttr ? idxAttr.getX(t * 3 + 1) : t * 3 + 1;
          const i2 = idxAttr ? idxAttr.getX(t * 3 + 2) : t * 3 + 2;
          _v0.fromBufferAttribute(posAttr, i0).applyMatrix4(_tmpMat);
          _v1.fromBufferAttribute(posAttr, i1).applyMatrix4(_tmpMat);
          _v2.fromBufferAttribute(posAttr, i2).applyMatrix4(_tmpMat);
          if (normAttr) {
            _n0.fromBufferAttribute(normAttr, i0).applyMatrix3(_normMat).normalize();
            _n1.fromBufferAttribute(normAttr, i1).applyMatrix3(_normMat).normalize();
            _n2.fromBufferAttribute(normAttr, i2).applyMatrix3(_normMat).normalize();
          } else {
            _e1.subVectors(_v1, _v0);
            _e2.subVectors(_v2, _v0);
            _fn.crossVectors(_e1, _e2).normalize();
            _n0.copy(_fn); _n1.copy(_fn); _n2.copy(_fn);
          }
          const c0 = colAttr ? [ir * colAttr.getX(i0), ig * colAttr.getY(i0), ib * colAttr.getZ(i0)] : [ir, ig, ib];
          const c1 = colAttr ? [ir * colAttr.getX(i1), ig * colAttr.getY(i1), ib * colAttr.getZ(i1)] : [ir, ig, ib];
          const c2 = colAttr ? [ir * colAttr.getX(i2), ig * colAttr.getY(i2), ib * colAttr.getZ(i2)] : [ir, ig, ib];
          sink.pushTri(_v0, _v1, _v2, _n0, _n1, _n2, c0, c1, c2, emissive);
        }
      }
      return;
    }

    // Standard Mesh or SkinnedMesh (with morph targets!)
    const worldMat = node.matrixWorld;
    _normMat.getNormalMatrix(worldMat);

    // Pre-deform vertices once per mesh when morphed or skinned so shared indices aren't recomputed 6x!
    const needsDeform = Boolean((morphAttrs && influences) || isSkinned);
    let deformed = null;
    if (needsDeform) {
      deformed = new Float32Array(posAttr.count * 3);
      for (let i = 0; i < posAttr.count; i++) {
        evalMeshVertex(node, posAttr, morphAttrs, influences, i, _v0);
        _v0.applyMatrix4(worldMat);
        deformed[i * 3] = _v0.x;
        deformed[i * 3 + 1] = _v0.y;
        deformed[i * 3 + 2] = _v0.z;
      }
    }

    for (let t = 0; t < triCount; t++) {
      const i0 = idxAttr ? idxAttr.getX(t * 3) : t * 3;
      const i1 = idxAttr ? idxAttr.getX(t * 3 + 1) : t * 3 + 1;
      const i2 = idxAttr ? idxAttr.getX(t * 3 + 2) : t * 3 + 2;

      if (deformed) {
        _v0.set(deformed[i0 * 3], deformed[i0 * 3 + 1], deformed[i0 * 3 + 2]);
        _v1.set(deformed[i1 * 3], deformed[i1 * 3 + 1], deformed[i1 * 3 + 2]);
        _v2.set(deformed[i2 * 3], deformed[i2 * 3 + 1], deformed[i2 * 3 + 2]);
        _e1.subVectors(_v1, _v0);
        _e2.subVectors(_v2, _v0);
        _fn.crossVectors(_e1, _e2);
        const len = _fn.length();
        if (len > 1e-8) _fn.divideScalar(len);
        else _fn.set(0, 1, 0);
        _n0.copy(_fn); _n1.copy(_fn); _n2.copy(_fn);
      } else {
        _v0.fromBufferAttribute(posAttr, i0).applyMatrix4(worldMat);
        _v1.fromBufferAttribute(posAttr, i1).applyMatrix4(worldMat);
        _v2.fromBufferAttribute(posAttr, i2).applyMatrix4(worldMat);
        if (normAttr) {
          _n0.fromBufferAttribute(normAttr, i0).applyMatrix3(_normMat).normalize();
          _n1.fromBufferAttribute(normAttr, i1).applyMatrix3(_normMat).normalize();
          _n2.fromBufferAttribute(normAttr, i2).applyMatrix3(_normMat).normalize();
        } else {
          _e1.subVectors(_v1, _v0);
          _e2.subVectors(_v2, _v0);
          _fn.crossVectors(_e1, _e2).normalize();
          _n0.copy(_fn); _n1.copy(_fn); _n2.copy(_fn);
        }
      }

      const c0 = colAttr ? [baseR * colAttr.getX(i0), baseG * colAttr.getY(i0), baseB * colAttr.getZ(i0)] : [baseR, baseG, baseB];
      const c1 = colAttr ? [baseR * colAttr.getX(i1), baseG * colAttr.getY(i1), baseB * colAttr.getZ(i1)] : [baseR, baseG, baseB];
      const c2 = colAttr ? [baseR * colAttr.getX(i2), baseG * colAttr.getY(i2), baseB * colAttr.getZ(i2)] : [baseR, baseG, baseB];
      sink.pushTri(_v0, _v1, _v2, _n0, _n1, _n2, c0, c1, c2, emissive);
    }
  });
}

// Persistent active shot context so rigs & terrain build ONCE and scrub at high FPS!
let activeKey = '';
let activeCtx = null;
const sink = new VertexSink();

function disposeActive() {
  if (!activeCtx) return;
  for (const entry of activeCtx.actors.values()) {
    try { dispose(entry.rig.root); } catch {}
  }
  if (activeCtx.terrainGroup) {
    try { dispose(activeCtx.terrainGroup); } catch {}
  }
  activeCtx = null;
  activeKey = '';
}

function buildShotContext(project, scene, shot, fps) {
  const root = new T.Group();
  const actors = new Map();
  const choreo = shot.choreography || null;
  const groundAt = (x, z) => (scene.terrain ? evaluateTerrainHeight(scene.terrain, x, z) : 0);

  // 1. Build terrain + scatter + optional water using Slate's exact terrain.mjs & water.mjs
  let terrainGroup = null;
  let waterObj = null;
  if (scene.terrain) {
    try {
      terrainGroup = buildTerrainGroup(scene.terrain, scene.water_level ?? null);
      root.add(terrainGroup);
    } catch (e) {
      process.stderr.write(`metal-bridge terrain warning: ${e.message}\n`);
    }
    if (typeof scene.water_level === 'number') {
      try {
        waterObj = createWater(scene.terrain, scene.water_level);
        if (waterObj?.mesh) root.add(waterObj.mesh);
      } catch {}
    }
  } else {
    // Clean tactile studio cyclorama floor
    const bgHex = shot.background_hex || '#f4ede2';
    const floorMat = new T.MeshStandardMaterial({ color: bgHex, roughness: 0.92 });
    floorMat.color.multiplyScalar(0.55);
    const floor = new T.Mesh(new T.PlaneGeometry(24, 24), floorMat);
    floor.rotation.x = -Math.PI / 2;
    floor.position.y = 0;
    root.add(floor);
  }

  // 2. Build REAL sculpted 3D characters (8,005-vertex portrait, hair, cloth wardrobe, body, shoes!)
  const castIds = new Set([
    ...(shot.cast_character_ids || []),
    ...(choreo?.actors || []).map(a => a.actor_id),
  ]);
  for (const id of castIds) {
    const rec = (project.characters || []).find(c => c.id === id);
    if (!rec) continue;
    const rig = buildFilmRig(rec);
    paintPortraitHeadlessVertexColors(rig, rec);
    const holder = new T.Group();
    holder.add(rig.root);
    holder.position.set(-1.1 + actors.size * 2.2, 0, 0.4);
    root.add(holder);
    actors.set(id, {
      id,
      rig,
      holder,
      actorPlan: choreo?.actors?.find(a => a.actor_id === id) || null,
      facialTrack: (shot.facial_tracks || []).find(t => t.character_id === id) || null,
    });
  }

  return { project, scene, shot, fps, root, actors, terrainGroup, waterObj, groundAt };
}

function evaluateFramePacket(req) {
  const { project, scene, shot, fps = 24, local_frame = 0, width = 960, height = 540, cache_key = '' } = req;
  if (!activeCtx || activeKey !== cache_key) {
    disposeActive();
    activeCtx = buildShotContext(project, scene, shot, fps);
    activeKey = cache_key;
  }

  const ctx = activeCtx;
  const aspect = Math.max(0.2, width / Math.max(1, height));
  const camera = new T.PerspectiveCamera(35, aspect, 0.05, 220);
  camera.filmGauge = 36;

  // Pose all actors via Slate's real locomotion, braking, upper-body & 52-channel ARKit facial engine
  for (const entry of ctx.actors.values()) {
    animateActor({
      actorPlan: entry.actorPlan,
      facialTrack: entry.facialTrack,
      frame: local_frame,
      fps,
      rig: entry.rig,
      holder: entry.holder,
      groundAt: ctx.groundAt,
    });
  }

  // Direct camera via Slate's real cinematography engine
  let lensMm = 35.0;
  const cues = shot.choreography?.camera_cues;
  let camApplied = false;
  if (cues?.length) {
    const state = directCamera({
      camera,
      frame: local_frame,
      fps,
      actors: ctx.actors,
      groundAt: scene.terrain ? ctx.groundAt : null,
      cues,
    });
    if (state?.applied) {
      camApplied = true;
      lensMm = state.lensMm || 35.0;
    }
  }
  if (!camApplied) {
    // Framing fallback centered nicely on the lead actor's sculpted upper body & head
    const first = ctx.actors.values().next().value;
    const focus = first ? first.holder.position.clone() : new T.Vector3(0, 0, 0);
    const t = local_frame / Math.max(1, fps);
    const angle = Math.sin(t * 0.35) * 0.28;
    camera.position.set(focus.x + Math.sin(angle) * 5.2, focus.y + 3.0, focus.z + Math.cos(angle) * 5.2);
    camera.lookAt(focus.x, focus.y + 2.35, focus.z);
    camera.setFocalLength(38);
    lensMm = 38.0;
  }

  if (ctx.terrainGroup) {
    try { updateTerrain(ctx.terrainGroup, local_frame / Math.max(1, fps)); } catch {}
  }

  ctx.root.updateMatrixWorld(true);
  camera.updateMatrixWorld(true);
  camera.updateProjectionMatrix();

  // Extract all world-space triangles (real characters, hair, cloth garments, terrain, water!)
  sink.reset();
  appendObjectTree(ctx.root, sink);

  // Build wgpu/Metal View-Projection matrix (Z remapped from [-1,1] to [0,1])
  _vpMat.multiplyMatrices(camera.projectionMatrix, camera.matrixWorldInverse);
  _vpMat.premultiply(_zRemap);

  const mood = String(scene.lighting_mood || '').toLowerCase();
  const isNight = mood.includes('night') || mood.includes('moon') || mood.includes('dusk');
  const bgRgb = scene.terrain
    ? parseHexLinear(scene.terrain.atmosphere?.sky_horizon_hex, [0.10, 0.13, 0.20])
    : isNight
      ? [0.08, 0.11, 0.18]
      : parseHexLinear(shot.background_hex, [0.76, 0.72, 0.66]);
  const skyTop = scene.terrain
    ? parseHexLinear(scene.terrain.atmosphere?.sky_top_hex, [0.05, 0.08, 0.16])
    : isNight
      ? [0.04, 0.06, 0.14]
      : [Math.min(1, bgRgb[0] * 0.85), Math.min(1, bgRgb[1] * 0.90), Math.min(1, bgRgb[2] * 1.04)];

  const keyDir = isNight ? [0.45, 0.75, 0.50] : [-0.45, 0.85, 0.55];
  const keyColor = isNight ? [0.95, 0.82, 0.68] : [1.08, 1.0, 0.92];
  const rimDir = [0.40, 0.55, -0.75];
  const rimColor = isNight ? [0.48, 0.68, 1.0] : [0.92, 0.84, 0.72];
  const fogDensity = scene.terrain ? (scene.terrain.atmosphere?.fog_density ?? 0.45) : 0.18;
  const fogStart = scene.terrain ? 14.0 : 18.0;
  const fogEnd = scene.terrain ? 72.0 : 60.0;

  const vertBytes = sink.count * 10 * 4;
  const buf = Buffer.allocUnsafe(HEADER_BYTES + vertBytes);
  let off = 0;
  buf.writeUInt32LE(MAGIC, off); off += 4;
  buf.writeUInt32LE(0, off); off += 4;
  buf.writeUInt32LE(sink.count, off); off += 4;
  buf.writeUInt32LE(0, off); off += 4;

  const writeF32 = v => { buf.writeFloatLE(v, off); off += 4; };
  for (let i = 0; i < 16; i++) writeF32(_vpMat.elements[i]);
  writeF32(camera.position.x); writeF32(camera.position.y); writeF32(camera.position.z);
  writeF32(lensMm);
  writeF32(bgRgb[0]); writeF32(bgRgb[1]); writeF32(bgRgb[2]);
  writeF32(skyTop[0]); writeF32(skyTop[1]); writeF32(skyTop[2]);
  writeF32(keyDir[0]); writeF32(keyDir[1]); writeF32(keyDir[2]);
  writeF32(keyColor[0]); writeF32(keyColor[1]); writeF32(keyColor[2]);
  writeF32(rimDir[0]); writeF32(rimDir[1]); writeF32(rimDir[2]);
  writeF32(rimColor[0]); writeF32(rimColor[1]); writeF32(rimColor[2]);
  writeF32(fogDensity); writeF32(fogStart); writeF32(fogEnd);
  writeF32(isNight ? 1.0 : 0.0);

  if (sink.count > 0) {
    const vView = Buffer.from(sink.data.buffer, 0, vertBytes);
    vView.copy(buf, off);
  }
  return buf;
}

// Write full buffer synchronously (handles EAGAIN on non-blocking pipes cleanly).
function writeAllStdout(buf) {
  let offset = 0;
  while (offset < buf.length) {
    try {
      const n = fs.writeSync(1, buf, offset, buf.length - offset);
      offset += n;
    } catch (e) {
      if (e && (e.code === 'EAGAIN' || e.code === 'EWOULDBLOCK')) {
        // Brief spin-wait when pipe buffer is momentarily full
        const arr = new Int32Array(new SharedArrayBuffer(4));
        Atomics.wait(arr, 0, 0, 1);
        continue;
      }
      throw e;
    }
  }
}

// Stdin line-delimited JSON RPC -> Binary frame packet on stdout
const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on('line', line => {
  const trimmed = line.trim();
  if (!trimmed) return;
  try {
    const req = JSON.parse(trimmed);
    if (req.cmd === 'quit') {
      disposeActive();
      process.exit(0);
    }
    const packet = evaluateFramePacket(req);
    writeAllStdout(packet);
  } catch (err) {
    process.stderr.write(`metal-scene-bridge error: ${err?.stack || err}\n`);
    const errBuf = Buffer.alloc(HEADER_BYTES);
    errBuf.writeUInt32LE(MAGIC, 0);
    errBuf.writeUInt32LE(1, 4);
    writeAllStdout(errBuf);
  }
});
