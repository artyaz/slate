#!/usr/bin/env node
// Headless Papercraft Character -> Unified 25-bone SMPL-H .glb + character_meta.json exporter.
// Zero Chromium, zero browser: runs directly in Node.js using pure-JS PNG texture generation.
//
// Usage:
//   node viewer/papercraft/tools/export-character-glb.mjs <character-record.json> <output-dir>

import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { register } from 'node:module';

const threeUrl = new URL('../studio/vendor/three.module.min.js', import.meta.url).href;
register(
  'data:text/javascript,' +
    encodeURIComponent(`export async function resolve(s, c, next) {
      if (s === 'three') return { shortCircuit: true, url: ${JSON.stringify(threeUrl)} };
      return next(s, c);
    }`),
);

// Minimal Node.js FileReader polyfill for Three.js GLTFExporter
if (typeof globalThis.FileReader === 'undefined') {
  globalThis.FileReader = class FileReader {
    readAsArrayBuffer(blob) {
      blob.arrayBuffer().then(buf => {
        this.result = buf;
        this.onloadend?.({ target: this });
        this.onload?.({ target: this });
      }).catch(err => this.onerror?.(err));
    }
    readAsDataURL(blob) {
      blob.arrayBuffer().then(buf => {
        const mime = blob.type || 'application/octet-stream';
        this.result = `data:${mime};base64,${Buffer.from(buf).toString('base64')}`;
        this.onloadend?.({ target: this });
        this.onload?.({ target: this });
      }).catch(err => this.onerror?.(err));
    }
  };
}

const T = await import('../studio/vendor/three.module.min.js');
const { GLTFExporter } = await import('../studio/vendor/GLTFExporter.js');
const { dispose } = await import('../studio/mesh.mjs');
const { createHeadlessCanvas } = await import('../studio/headless_canvas.mjs');
const { SMPL_BONE_NAMES } = await import('../studio/smpl_rig.mjs');
const { buildFilmRig } = await import('../../slate-studio/actor-performance.mjs');

export async function exportCharacterGlb(characterRecord, outputDir) {
  fs.mkdirSync(outputDir, { recursive: true });
  globalThis.__slateHeadlessCanvasFactory = (w, h) => createHeadlessCanvas(w, h);

  let rig;
  try {
    rig = buildFilmRig(characterRecord, { smplRig: true });
    rig.root.updateMatrixWorld(true);

    // Write crisp headless PNG textures for Blender Principled BSDF shaders
    let faceTexFile = null;
    let irisTexFile = null;
    if (rig.faceTexturePng) {
      faceTexFile = 'face_albedo.png';
      fs.writeFileSync(path.join(outputDir, faceTexFile), rig.faceTexturePng);
    }
    if (rig.irisTexturePng) {
      irisTexFile = 'iris_albedo.png';
      fs.writeFileSync(path.join(outputDir, irisTexFile), rig.irisTexturePng);
    }

    // Strip DataTexture maps before GLTFExporter so Node never needs HTMLCanvasElement.toDataURL;
    // Blender loads face_albedo.png / iris_albedo.png directly from character_meta.json.
    const savedMaps = [];
    rig.root.traverse(obj => {
      if (obj.isMesh && obj.material) {
        const mats = Array.isArray(obj.material) ? obj.material : [obj.material];
        for (const m of mats) {
          if (m.map && m.map.isDataTexture) {
            savedMaps.push([m, m.map]);
            m.map = null;
          }
        }
      }
    });

    // Ensure all SkinnedMeshes sit directly under scene root alongside the single bone hierarchy
    const exportScene = new T.Scene();
    exportScene.add(rig.root);
    for (const ch of [...rig.root.children]) {
      if (ch.isSkinnedMesh) exportScene.add(ch);
    }
    exportScene.updateMatrixWorld(true);

    const exporter = new GLTFExporter();
    const glbArrayBuf = await exporter.parseAsync(exportScene, {
      binary: true,
      onlyVisible: true,
      includeCustomExtensions: false,
    });
    for (const [m, map] of savedMaps) m.map = map;

    // Deduplicate identical 25-bone skins in the GLB JSON chunk so Blender imports
    // exactly ONE unified Armature shared by body, portrait, and all garments.
    const rawGlb = Buffer.from(glbArrayBuf);
    const glbPath = path.join(outputDir, 'character.glb');
    fs.writeFileSync(glbPath, deduplicateGlbSkins(rawGlb));

    // Transform hair guides from skull-local space into head-bone local space,
    // pushing points radially outside the ear capsules so strands never pierce ears.
    const skullObj = rig.head?.children?.find(c => c.name === 'Skull') || null;
    const skullPos = skullObj ? skullObj.position : new T.Vector3();
    const skullScale = skullObj ? skullObj.scale : new T.Vector3(1, 1, 1);
    const hairGuides = (rig.hairGuides || []).map(g => ({
      pts: g.pts.map(([x, y, z]) => {
        let hx = x * skullScale.x + skullPos.x;
        let hy = y * skullScale.y + skullPos.y;
        let hz = z * skullScale.z + skullPos.z;
        if (Math.abs(hx) > 0.30 && Math.abs(hy) < 0.28 && Math.abs(hz) < 0.28) {
          const r = Math.hypot(hx, hz) || 1;
          hx += (hx / r) * 0.10;
          hz += (hz / r) * 0.10;
        }
        return [
          Number(hx.toFixed(5)),
          Number(hy.toFixed(5)),
          Number(hz.toFixed(5)),
        ];
      }),
      root_width: g.root_width,
      tip_width: g.tip_width,
      rgb: g.rgb,
      follow_amp: g.follow_amp,
    }));

    const morphNames = rig.portrait?.geometry?.morphAttributes?.position?.map(a => a.name) || [];
    const jawRest = rig.jaw
      ? [rig.jaw.position.x, rig.jaw.position.y, rig.jaw.position.z]
      : [0, 0, 0];
    const headRestEntry = (rig.smplRestPose || []).find(b => b.name === 'head');
    const headRestY = headRestEntry?.rest_position?.[1] ?? (rig.hipY + rig.trunk + 0.65);
    const rawHeight = headRestY + (rig.headSize || 1.0) * 0.72;
    const safeRawHeight = Number.isFinite(rawHeight) && rawHeight > 1.0 ? rawHeight : 3.55;
    const meterScale = Number((1.70 / safeRawHeight).toFixed(5));
    const hipHeightM = Number((rig.hipY * meterScale).toFixed(4));
    const eyeHeightM = Number((headRestY * meterScale).toFixed(4));

    const meta = {
      format: 'slate-character-rig-v1',
      character_id: characterRecord.id || 'lead',
      name: characterRecord.spec?.name || 'Character',
      bone_names: SMPL_BONE_NAMES,
      smpl_rest_pose: rig.smplRestPose || [],
      hip_height: rig.hipY,
      meter_scale: meterScale,
      height_m: 1.70,
      hip_height_m: hipHeightM,
      eye_height_m: eyeHeightM,
      head_scale: rig.headSize,
      jaw_rest_local: jawRest,
      morph_targets: morphNames,
      face_texture_png: faceTexFile,
      iris_texture_png: irisTexFile,
      skin_hex: characterRecord.spec?.settings?.skin || '#e79b6a',
      hair_hex: characterRecord.spec?.settings?.hair || '#502d26',
      hair_config: rig.hairConfig || null,
      hair_guides: hairGuides,
      garment_meta: rig.garmentMeta || [],
    };
    const metaPath = path.join(outputDir, 'character_meta.json');
    fs.writeFileSync(metaPath, JSON.stringify(meta, null, 2) + '\n');
    return { glbPath, metaPath, meta };
  } finally {
    delete globalThis.__slateHeadlessCanvasFactory;
    if (rig) dispose(rig.root);
  }
}

function deduplicateGlbSkins(glb) {
  if (glb.length < 28 || glb.subarray(0, 4).toString('ascii') !== 'glTF') return glb;
  const jsonLen = glb.readUInt32LE(12);
  const jsonType = glb.readUInt32LE(16);
  if (jsonType !== 0x4e4f534a) return glb;
  const gltf = JSON.parse(glb.subarray(20, 20 + jsonLen).toString('utf8'));
  if (!Array.isArray(gltf.skins) || gltf.skins.length <= 1) return glb;

  const uniqueSkins = [];
  const remap = new Map();
  const keyMap = new Map();
  for (let i = 0; i < gltf.skins.length; i++) {
    const s = gltf.skins[i];
    const key = (s.joints || []).join(',');
    if (keyMap.has(key)) {
      remap.set(i, keyMap.get(key));
    } else {
      const idx = uniqueSkins.length;
      keyMap.set(key, idx);
      remap.set(i, idx);
      uniqueSkins.push(s);
    }
  }
  if (uniqueSkins.length === gltf.skins.length) return glb;
  gltf.skins = uniqueSkins;
  for (const n of gltf.nodes || []) {
    if (typeof n.skin === 'number' && remap.has(n.skin)) {
      n.skin = remap.get(n.skin);
    }
  }

  let jsonBuf = Buffer.from(JSON.stringify(gltf), 'utf8');
  const pad = (4 - (jsonBuf.length % 4)) % 4;
  if (pad) jsonBuf = Buffer.concat([jsonBuf, Buffer.alloc(pad, 0x20)]);
  const rest = glb.subarray(20 + jsonLen);
  const totalLen = 12 + 8 + jsonBuf.length + rest.length;
  const header = Buffer.alloc(20);
  header.write('glTF', 0, 4, 'ascii');
  header.writeUInt32LE(2, 4);
  header.writeUInt32LE(totalLen, 8);
  header.writeUInt32LE(jsonBuf.length, 12);
  header.writeUInt32LE(0x4e4f534a, 16);
  return Buffer.concat([header, jsonBuf, rest]);
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const inputPath = process.argv[2];
  const outputDir = process.argv[3];
  if (!inputPath || !outputDir) {
    console.error('Usage: node export-character-glb.mjs <character-record.json> <output-dir>');
    process.exit(2);
  }
  const raw = JSON.parse(fs.readFileSync(inputPath, 'utf8'));
  const record = raw.spec ? raw : { id: 'character', spec: raw };
  exportCharacterGlb(record, outputDir)
    .then(({ glbPath, metaPath }) => {
      console.log(JSON.stringify({ ok: true, glbPath, metaPath }));
    })
    .catch(err => {
      console.error(err?.stack || String(err));
      process.exit(1);
    });
}
