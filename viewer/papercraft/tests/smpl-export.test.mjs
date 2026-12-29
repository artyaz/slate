import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { exportCharacterGlb } from '../tools/export-character-glb.mjs';
import { SMPL_BONE_NAMES } from '../studio/smpl_rig.mjs';

const examplePath = new URL('../examples/Milo-v2.json', import.meta.url);
const milo = JSON.parse(fs.readFileSync(examplePath, 'utf8'));
const record = {
  id: 'char-milo',
  spec: milo,
  hair_style: { hairBase: 'layered_fringe', curlType: '2b', partStyle: 'side', fadeHeight: 10, frizz: 15, hairLayers: 40 },
  wardrobe_specs: [],
};

const outDir = fs.mkdtempSync(path.join(os.tmpdir(), 'slate-smpl-export-'));
try {
  const { glbPath, metaPath, meta } = await exportCharacterGlb(record, outDir);
  assert(fs.existsSync(glbPath), 'character.glb must exist');
  assert(fs.existsSync(metaPath), 'character_meta.json must exist');

  const glb = fs.readFileSync(glbPath);
  assert.equal(glb.subarray(0, 4).toString('ascii'), 'glTF', 'GLB must start with glTF magic');
  assert.equal(glb.readUInt32LE(4), 2, 'GLB version must be 2');
  const jsonLen = glb.readUInt32LE(12);
  const jsonType = glb.readUInt32LE(16);
  assert.equal(jsonType, 0x4e4f534a, 'first chunk must be JSON');
  const gltf = JSON.parse(glb.subarray(20, 20 + jsonLen).toString('utf8'));

  // Exactly 1 unified skin with 25 SMPL-H + Facial bones
  assert.equal(gltf.skins.length, 1, 'expected exactly 1 unified skin');
  assert.equal(gltf.skins[0].joints.length, 25, 'expected 25 joints in unified SMPL-H skeleton');
  const jointNames = gltf.skins[0].joints.map(ji => gltf.nodes[ji].name);
  assert.deepEqual(jointNames, SMPL_BONE_NAMES, 'joint names must match canonical SMPL-H ordering');

  // Portrait mesh must have 56 morph targets (52 ARKit + 4 corrective, NO Identity!)
  const portraitMesh = gltf.meshes.find(m => m.name === 'Portrait' || m.extras?.targetNames?.includes('jawOpen'));
  assert(portraitMesh, 'Portrait mesh must exist in GLB');
  const targetNames = portraitMesh.extras?.targetNames || [];
  assert.equal(targetNames.length, 56, `expected 56 morph targets (no Identity), got ${targetNames.length}`);
  assert(!targetNames.includes('Identity'), 'Identity morph must be baked into base mesh');
  assert(targetNames.includes('jawOpen'), 'jawOpen ARKit key must exist');
  assert(targetNames.includes('SmileOpenLeft'), 'corrective SmileOpenLeft must exist');

  // Metadata checks
  assert(meta.hair_guides.length > 0, 'hair_guides must be non-empty');
  assert(meta.meter_scale > 0.2 && meta.meter_scale < 1.0, `meter_scale out of range: ${meta.meter_scale}`);
  assert(meta.eye_height_m > 1.0 && meta.eye_height_m < 1.7, `eye_height_m out of range: ${meta.eye_height_m}`);
  assert(meta.face_texture_png && fs.existsSync(path.join(outDir, meta.face_texture_png)), 'face_albedo.png must exist');
  assert(meta.iris_texture_png && fs.existsSync(path.join(outDir, meta.iris_texture_png)), 'iris_albedo.png must exist');
  const facePng = fs.readFileSync(path.join(outDir, meta.face_texture_png));
  assert.equal(facePng.subarray(1, 4).toString('ascii'), 'PNG', 'face texture must be valid PNG');

  console.log(`PASS smpl-export: 1 skin, 25 SMPL-H bones, 56 morphs, ${meta.hair_guides.length} hair guides, scale=${meta.meter_scale}, eye=${meta.eye_height_m}m, GLB=${glb.length}B`);
} finally {
  fs.rmSync(outDir, { recursive: true, force: true });
}
