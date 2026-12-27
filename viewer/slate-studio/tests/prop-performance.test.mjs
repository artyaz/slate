import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import * as T from '../../papercraft/studio/vendor/three.module.min.js';
import {
  prepareProp,
  animateProp,
  evaluatePropTrack,
  inspectPropEmission,
} from '../prop-performance.mjs';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(__dirname, '../../..');

function worldBoundsY(group) {
  group.updateMatrixWorld(true);
  const box = new T.Box3();
  const v = new T.Vector3();
  group.traverse((n) => {
    if (!n.isMesh || !n.geometry?.attributes?.position) return;
    const pos = n.geometry.attributes.position;
    for (let i = 0; i < pos.count; i++) {
      v.fromBufferAttribute(pos, i).applyMatrix4(n.matrixWorld);
      box.expandByPoint(v);
    }
  });
  return { minY: box.min.y, maxY: box.max.y, height: box.max.y - box.min.y };
}

function makeSimplePropGroup({ name = 'Prop_Test', width = 0.6, height = 1.0, depth = 0.6, offsetY = 0, meshName = 'Body' } = {}) {
  const group = new T.Group();
  group.name = name;
  const gltfScene = new T.Group();
  gltfScene.name = 'GLTF_Scene';
  const mat = new T.MeshStandardMaterial({ color: 0x776655, roughness: 1, metalness: 0 });
  const mesh = new T.Mesh(new T.BoxGeometry(width, height, depth), mat);
  mesh.name = meshName;
  mesh.position.y = offsetY;
  gltfScene.add(mesh);
  group.add(gltfScene);
  return { group, gltfScene, mesh, mat };
}

function loadGlbAsGroup(glbPath, propId) {
  const buf = fs.readFileSync(glbPath);
  const jsonLen = buf.readUInt32LE(12);
  const json = JSON.parse(buf.subarray(20, 20 + jsonLen).toString('utf8'));
  const bin = buf.subarray(20 + jsonLen + 8);

  const sharedMat = new T.MeshStandardMaterial({
    name: json.materials?.[0]?.name || 'Paper',
    roughness: json.materials?.[0]?.pbrMetallicRoughness?.roughnessFactor ?? 1,
    metalness: json.materials?.[0]?.pbrMetallicRoughness?.metallicFactor ?? 0,
  });

  const nodes = (json.nodes || []).map((n) => {
    let obj;
    if (n.mesh !== undefined) {
      const mDef = json.meshes[n.mesh];
      const prim = mDef.primitives[0];
      const acc = json.accessors[prim.attributes.POSITION];
      const bv = json.bufferViews[acc.bufferView];
      const byteOff = (bv.byteOffset || 0) + (acc.byteOffset || 0);
      const posArr = new Float32Array(bin.buffer, bin.byteOffset + byteOff, acc.count * 3);
      const geo = new T.BufferGeometry();
      geo.setAttribute('position', new T.BufferAttribute(new Float32Array(posArr), 3));
      geo.computeBoundingBox();
      obj = new T.Mesh(geo, sharedMat);
    } else {
      obj = new T.Group();
    }
    obj.name = n.name || '';
    if (n.translation) obj.position.fromArray(n.translation);
    if (n.rotation) obj.quaternion.fromArray(n.rotation);
    if (n.scale) obj.scale.fromArray(n.scale);
    return obj;
  });

  (json.nodes || []).forEach((n, idx) => {
    for (const c of n.children || []) nodes[idx].add(nodes[c]);
  });

  const gltfScene = new T.Group();
  for (const r of json.scenes?.[0]?.nodes || [0]) gltfScene.add(nodes[r]);
  const group = new T.Group();
  group.name = 'Prop_' + propId;
  group.add(gltfScene);
  return { group, sharedMat };
}

function collectLights(root) {
  const lights = [];
  root.traverse((n) => {
    if (n.isLight) lights.push(n);
  });
  return lights;
}

// ============================================================================
// 1. Contact Grounding & Scale Awareness (Fixes Floating & Sinking GLBs)
// ============================================================================

test('prepareProp + animateProp seats sinking centered GLB and floating GLB cleanly onto floor and terrain', () => {
  // Sinking centered BoxGeometry(1, 1, 1) has local minY = -0.5
  const sinking = makeSimplePropGroup({ name: 'Prop_Crate', height: 1.0, offsetY: 0 });
  const placement = { object_id: 'crate', position: [1.5, 0.0, -2.0], rotation_deg: [0, 30, 0], scale: [1.5, 2.5, 1.5] };
  const prep = prepareProp({ group: sinking.group, object: { id: 'crate', title: 'Wooden Crate' }, placement });
  assert.ok(Math.abs(prep.seatOffsetY - 0.5) < 1e-4);

  // Even if prepareProp is called twice, it must remain idempotent
  const prep2 = prepareProp({ group: sinking.group, object: { id: 'crate', title: 'Wooden Crate' }, placement });
  assert.equal(prep2, prep);

  animateProp({
    group: sinking.group,
    objectId: 'crate',
    placement,
    choreo: null,
    frame: 0,
    fps: 24,
    groundAt: () => 1.25,
  });
  const wb = worldBoundsY(sinking.group);
  assert.ok(Math.abs(wb.minY - 1.25) < 1e-4, `expected minY=1.25, got ${wb.minY}`);
  assert.ok(Math.abs(wb.height - 2.5) < 1e-4, `expected scaled height=2.5, got ${wb.height}`);
  assert.deepEqual(sinking.group.scale.toArray(), [1.5, 2.5, 1.5]);

  // Floating GLB (minY = +0.4)
  const floating = makeSimplePropGroup({ name: 'Prop_Post', height: 1.2, offsetY: 1.0 }); // minY = 1.0 - 0.6 = +0.4
  const flPlacement = { object_id: 'post', position: [0, 0, 0], rotation_deg: [0, 0, 0], scale: [1, 1, 1] };
  prepareProp({ group: floating.group, object: { id: 'post', title: 'Timber Post' }, placement: flPlacement });
  animateProp({
    group: floating.group,
    objectId: 'post',
    placement: flPlacement,
    choreo: null,
    frame: 0,
    fps: 24,
    groundAt: null,
  });
  const fwb = worldBoundsY(floating.group);
  assert.ok(Math.abs(fwb.minY - 0.0) < 1e-4, `expected floating prop seated at 0, got ${fwb.minY}`);
});

test('animateProp seats downhill edge gently on sloped terrain without plunging off sheer cliffs', () => {
  const { group } = makeSimplePropGroup({ name: 'Prop_Sign', width: 0.6, height: 2.0, depth: 0.6, offsetY: 1.0 });
  const placement = { object_id: 'sign', position: [0, 0, 2.8], rotation_deg: [0, 0, 0], scale: [1, 1, 1] };
  prepareProp({ group, object: { id: 'sign', title: 'Warning Sign' }, placement });

  // Gentle slope: h(x, z) = 1.0 - 0.2 * x
  const resSlope = animateProp({
    group,
    objectId: 'sign',
    placement,
    choreo: null,
    frame: 0,
    fps: 24,
    groundAt: (x) => 1.0 - 0.2 * x,
  });
  assert.equal(resSlope.grounded, true);
  assert.ok(resSlope.slopeEmbed > 0.02 && resSlope.slopeEmbed <= 0.2, `unexpected slopeEmbed=${resSlope.slopeEmbed}`);
  assert.ok(group.position.y < 1.0 && group.position.y >= 0.8);

  // Sheer cliff edge right past z = 3.0 (drops 20m!) -> must NOT drag the prop down the cliff
  const resCliff = animateProp({
    group,
    objectId: 'sign',
    placement,
    choreo: null,
    frame: 0,
    fps: 24,
    groundAt: (_x, z) => (z > 3.0 ? -19.0 : 1.0),
  });
  assert.equal(resCliff.grounded, true);
  assert.equal(resCliff.slopeEmbed, 0);
  assert.ok(Math.abs(group.position.y - 1.0) < 1e-4, `prop plunged off cliff: y=${group.position.y}`);
});

test('elevated tabletop and submerged abyss placements are not snapped onto terrain', () => {
  const { group: benchProp } = makeSimplePropGroup({ name: 'Prop_Cup', height: 0.4, offsetY: 0.2 });
  const tabletop = { object_id: 'cup', position: [-0.25, 1.08, -0.35], rotation_deg: [0, 15, 0], scale: [1, 1, 1] };
  prepareProp({ group: benchProp, object: { id: 'cup', title: 'Clay Cup' }, placement: tabletop });
  const r1 = animateProp({
    group: benchProp,
    objectId: 'cup',
    placement: tabletop,
    choreo: null,
    frame: 0,
    fps: 24,
    groundAt: () => 5.0,
  });
  assert.equal(r1.grounded, false);
  assert.ok(Math.abs(benchProp.position.y - 1.08) < 1e-5);

  const { group: monolith } = makeSimplePropGroup({ name: 'Prop_Stack', height: 22, offsetY: 11 });
  const abyss = { object_id: 'stack', position: [-6.5, -16.0, 18.0], rotation_deg: [0, 28, 0], scale: [1.05, 1, 1.05] };
  prepareProp({ group: monolith, object: { id: 'stack', title: 'Basalt Sea Stack Monolith' }, placement: abyss });
  const r2 = animateProp({
    group: monolith,
    objectId: 'stack',
    placement: abyss,
    choreo: null,
    frame: 0,
    fps: 24,
    groundAt: () => 1.0,
  });
  assert.equal(r2.grounded, false);
  assert.ok(Math.abs(monolith.position.y - -16.0) < 1e-5);
});

// ============================================================================
// 2. prop_tracks Interpolation (Position, Shortest-Angle Rotation, Scale, Terrain)
// ============================================================================

test('evaluatePropTrack interpolates position, shortest-angle rotation, scale, clamping, sorting, and easings', () => {
  // Deliberately unsorted keyframes + wrap-around angles (350 -> 10, -170 -> 170)
  const track = {
    prop_id: 'prop-box',
    keyframes: [
      { frame: 20, position: [4, 0, 2], rotation_deg: [0, 10, 170], scale: [2, 2, 2] },
      { frame: 0, position: [0, 0, 0], rotation_deg: [0, 350, -170], scale: [1, 1, 1], easing: 'linear' },
    ],
  };

  // Clamp before start
  const pre = evaluatePropTrack(track, -10);
  assert.deepEqual(pre.position, [0, 0, 0]);
  assert.deepEqual(pre.scale, [1, 1, 1]);

  // Midpoint (linear t = 0.5):
  // Y angle: 350 -> 10 (+20 deg) => 360 deg; Z angle: -170 -> 170 (-20 deg) => -180 deg
  const mid = evaluatePropTrack(track, 10);
  assert.deepEqual(mid.position, [2, 0, 1]);
  assert.ok(Math.abs(mid.rotation_deg[1] - 360) < 1e-6, `expected shortest-path yaw 360, got ${mid.rotation_deg[1]}`);
  assert.ok(Math.abs(mid.rotation_deg[2] - -180) < 1e-6, `expected shortest-path roll -180, got ${mid.rotation_deg[2]}`);
  assert.deepEqual(mid.scale, [1.5, 1.5, 1.5]);

  // Clamp after end
  const post = evaluatePropTrack(track, 99);
  assert.deepEqual(post.position, [4, 0, 2]);
  assert.deepEqual(post.scale, [2, 2, 2]);

  // Hold easing stays at keyframe A until end of span
  const holdTrack = {
    prop_id: 'prop-hold',
    keyframes: [
      { frame: 0, position: [0, 0, 0], easing: 'hold' },
      { frame: 10, position: [10, 0, 0] },
    ],
  };
  assert.deepEqual(evaluatePropTrack(holdTrack, 5).position, [0, 0, 0]);
  assert.deepEqual(evaluatePropTrack(holdTrack, 10).position, [10, 0, 0]);
});

test('animateProp applies choreo.prop_tracks with continuous terrain contact and animated scale', () => {
  // Centered box (minY = -0.5) scaling from 1x to 3x while rolling along sloped terrain
  const { group } = makeSimplePropGroup({ name: 'Prop_Boulder', height: 1.0, offsetY: 0 });
  const placement = { object_id: 'boulder', position: [0, 0, 0], rotation_deg: [0, 0, 0], scale: [1, 1, 1] };
  prepareProp({ group, object: { id: 'boulder', title: 'Stone Boulder' }, placement });

  const choreo = {
    prop_tracks: [
      {
        prop_id: 'boulder',
        keyframes: [
          { frame: 0, position: [0, 0, 0], rotation_deg: [0, 0, 0], scale: [1, 1, 1], easing: 'linear' },
          { frame: 12, position: [2, 0.5, 0], rotation_deg: [0, 90, 0], scale: [2, 2, 2], easing: 'linear' },
          { frame: 24, position: [4, 0, 0], rotation_deg: [0, 180, 0], scale: [3, 3, 3] },
        ],
      },
    ],
  };

  const terrainH = (x) => 1.0 + 0.1 * x;

  // Frame 0: grounded at x=0 -> terrainH(0) = 1.0
  const r0 = animateProp({ group, objectId: 'boulder', placement, choreo, frame: 0, fps: 24, groundAt: terrainH });
  assert.equal(r0.appliedTrack, true);
  assert.equal(r0.grounded, true);
  assert.ok(Math.abs(worldBoundsY(group).minY - (1.0 - r0.slopeEmbed)) < 1e-4);

  // Frame 12: hopping arc y=0.5 above terrainH(2)=1.2 => world y = 1.7 (smooth, no pop at y=0.25!)
  const r12 = animateProp({ group, objectId: 'boulder', placement, choreo, frame: 12, fps: 24, groundAt: terrainH });
  assert.equal(r12.grounded, true);
  assert.equal(r12.slopeEmbed, 0);
  assert.ok(Math.abs(group.position.x - 2.0) < 1e-5);
  assert.ok(Math.abs(group.position.y - 1.7) < 1e-5, `expected smooth arc y=1.7, got ${group.position.y}`);
  assert.ok(Math.abs(worldBoundsY(group).minY - 1.7) < 1e-4);

  // Frame 24: landed at x=4 with scale=3 -> bottom remains seated at terrainH(4)=1.4 (grew UPWARD, never sank!)
  const r24 = animateProp({ group, objectId: 'boulder', placement, choreo, frame: 24, fps: 24, groundAt: terrainH });
  assert.ok(Math.abs(group.scale.y - 3.0) < 1e-5);
  const wb24 = worldBoundsY(group);
  assert.ok(Math.abs(wb24.minY - (1.4 - r24.slopeEmbed)) < 1e-4, `scaled prop sank or floated: minY=${wb24.minY}`);
  assert.ok(Math.abs(wb24.height - 3.0) < 1e-4);
});

test('animateProp supports SceneNodeTrack fallback when choreo.tracks is supplied', () => {
  const { group } = makeSimplePropGroup({ name: 'Prop_Sign', height: 2.0, offsetY: 1.0 });
  const placement = { object_id: 'sign', position: [1, 0, 2], rotation_deg: [0, -20, 0], scale: [1, 1, 1] };
  prepareProp({ group, object: { id: 'sign', title: 'Sign' }, placement });

  const choreo = {
    tracks: [
      {
        asset_id: 'sign',
        path: 'rotation',
        keyframes: [
          { frame: 0, value: [0, -20, 0], easing: 'linear' },
          { frame: 20, value: [0, -20, 10] },
        ],
      },
    ],
  };

  const res = animateProp({ group, objectId: 'sign', placement, choreo, frame: 10, fps: 24, groundAt: null });
  assert.equal(res.appliedTrack, true);
  assert.ok(Math.abs((group.rotation.z * 180) / Math.PI - 5) < 1e-4);
});

// ============================================================================
// 3. Motivated Emission & Local Light (Strictly Asset-Justified)
// ============================================================================

test('lantern gets motivated emission ONLY on luminous parts and one non-shadow PointLight', () => {
  const group = new T.Group();
  group.name = 'Prop_field_lantern';
  const gltfScene = new T.Group();
  const sharedPaper = new T.MeshStandardMaterial({ color: 0xffffff, roughness: 1, metalness: 0 });

  const base = new T.Mesh(new T.BoxGeometry(0.18, 0.05, 0.18), sharedPaper);
  base.name = 'Base_Foot';
  base.position.y = 0.025;

  const strut = new T.Mesh(new T.BoxGeometry(0.02, 0.16, 0.02), sharedPaper);
  strut.name = 'Cage_Strut_FL';
  strut.position.set(0.06, 0.13, 0.06);

  const glass = new T.Mesh(new T.BoxGeometry(0.12, 0.14, 0.12), sharedPaper);
  glass.name = 'Glass_Chamber';
  glass.position.y = 0.13;

  const flame = new T.Mesh(new T.BoxGeometry(0.05, 0.08, 0.05), sharedPaper);
  flame.name = 'Flame_Gem';
  flame.position.y = 0.12;

  gltfScene.add(base, strut, glass, flame);
  group.add(gltfScene);

  const placement = { object_id: 'field_lantern', position: [-1.9, 0, 2.5], rotation_deg: [0, 18, 0], scale: [1, 1, 1] };
  const state = prepareProp({
    group,
    object: { id: 'field_lantern', title: 'Coastal Field Brass Lantern', kind: 'prop' },
    placement,
  });

  assert.equal(state.emission.enabled, true);
  assert.equal(state.emission.lightStyle, 'flame');
  assert.equal(state.emission.hasLocalLight, true);

  // Structural brass/iron parts keep the original un-cloned matte material untouched
  assert.equal(base.material, sharedPaper);
  assert.equal(strut.material, sharedPaper);
  assert.equal(sharedPaper.emissive.r + sharedPaper.emissive.g + sharedPaper.emissive.b, 0);

  // Luminous parts receive cloned emissive materials
  assert.notEqual(flame.material, sharedPaper);
  assert.notEqual(glass.material, sharedPaper);
  assert.ok(flame.material.emissiveIntensity > 1.0);
  assert.ok(glass.material.emissiveIntensity > 0.8);
  assert.equal(glass.material.transparent, true, 'glass chamber enclosing Flame_Gem should become gently translucent');
  assert.equal(flame.castShadow, false);
  assert.equal(glass.castShadow, false);

  // Exactly one PointLight, attached to Flame_Gem, non-shadow-casting
  const lights = collectLights(group);
  assert.equal(lights.length, 1);
  assert.equal(lights[0].isPointLight, true);
  assert.equal(lights[0].castShadow, false);
  assert.equal(lights[0].parent, flame);
  assert.ok(lights[0].distance >= 5.0, `small lantern must still project readable pool, got distance=${lights[0].distance}`);

  // Deterministic frame-driven flame flicker
  const f10a = animateProp({ group, objectId: 'field_lantern', placement, choreo: null, frame: 10, fps: 24, groundAt: null });
  const e10a = flame.material.emissiveIntensity;
  const f37 = animateProp({ group, objectId: 'field_lantern', placement, choreo: null, frame: 37, fps: 24, groundAt: null });
  assert.notEqual(f10a.lightIntensity, f37.lightIntensity, 'flame should visibly flicker across frames');
  const f10b = animateProp({ group, objectId: 'field_lantern', placement, choreo: null, frame: 10, fps: 24, groundAt: null });
  assert.equal(f10b.lightIntensity, f10a.lightIntensity, 'scrubbing back must be bit-identical');
  assert.equal(flame.material.emissiveIntensity, e10a);
});

test('compound warning post with hanging lantern lights ONLY LanternBody, while plain non-luminous props get zero emission/lights', () => {
  // Compound prop: sign post + hanging LanternBody
  const compound = new T.Group();
  const sharedMat = new T.MeshStandardMaterial({ roughness: 1, metalness: 0 });
  const post = new T.Mesh(new T.BoxGeometry(0.3, 2.6, 0.24), sharedMat);
  post.name = 'Post';
  const sign = new T.Mesh(new T.BoxGeometry(1.15, 0.44, 0.07), sharedMat);
  sign.name = 'SignBoardUpper';
  const cap = new T.Mesh(new T.BoxGeometry(0.2, 0.1, 0.2), sharedMat);
  cap.name = 'LanternCap';
  const body = new T.Mesh(new T.BoxGeometry(0.4, 0.44, 0.4), sharedMat);
  body.name = 'LanternBody';
  compound.add(post, sign, cap, body);

  const compState = prepareProp({
    group: compound,
    object: { id: 'sign-with-lantern', title: 'Weathered Cliff-Edge Warning Sign Post' },
    placement: { position: [0, 0, 0], rotation_deg: [0, 0, 0], scale: [1, 1, 1] },
  });
  assert.equal(compState.emission.enabled, true);
  assert.equal(compState.emission.hasLocalLight, true);
  assert.equal(post.material, sharedMat);
  assert.equal(sign.material, sharedMat);
  assert.equal(cap.material, sharedMat);
  assert.notEqual(body.material, sharedMat);
  assert.equal(collectLights(compound).length, 1);
  assert.equal(collectLights(compound)[0].parent, body);

  // Non-luminous props MUST NOT receive emission or lights
  const nonLuminousCases = [
    {
      object: { id: 'cliff_warning_post', title: 'Cliff Edge Warning Post' },
      meshes: ['Base_Stone_Left', 'Post_Lower', 'Sign_Board_Main', 'Sign_Center_Badge', 'Rope_Upper_Seg'],
    },
    {
      object: { id: 'sea_stack_monolith', title: 'Basalt Sea Stack Monolith', description: 'Moonlit basalt spires with sea mist' },
      meshes: ['Base_Plinth', 'Main_Spire', 'Main_Spire_MoonCap', 'Twin_Spire_Cap', 'Mist_Ribbon_A'],
    },
    {
      object: { id: 'windswept_pine', title: 'Windswept Coastal Cliff Pine' },
      meshes: ['Trunk_Lower', 'Bough_Low_Pad_Rim', 'Crown_Pad_Crest'],
    },
    {
      object: { id: 'glass_bottle', title: 'Clear Glass Bottle', description: 'Empty glass bottle on bench' },
      meshes: ['Bottle_Base', 'Glass_Body', 'Bottle_Neck'],
    },
    {
      object: { id: 'extinguished_lantern', title: 'Unlit Brass Lantern', description: 'Extinguished cold storm lantern' },
      meshes: ['Base_Foot', 'Glass_Chamber', 'Flame_Gem'],
    },
  ];

  for (const tc of nonLuminousCases) {
    const g = new T.Group();
    const m = new T.MeshStandardMaterial({ roughness: 1, metalness: 0 });
    for (const mn of tc.meshes) {
      const mesh = new T.Mesh(new T.BoxGeometry(0.5, 0.5, 0.5), m);
      mesh.name = mn;
      g.add(mesh);
    }
    const st = prepareProp({ group: g, object: tc.object, placement: { position: [0, 0, 0], rotation_deg: [0, 0, 0], scale: [1, 1, 1] } });
    assert.equal(st.emission.enabled, false, `unexpected emission on ${tc.object.id}`);
    assert.equal(st.emission.hasLocalLight, false, `unexpected light on ${tc.object.id}`);
    assert.equal(collectLights(g).length, 0, `expected 0 lights on ${tc.object.id}`);
    g.traverse((n) => {
      if (n.isMesh) assert.equal(n.material, m, `material should not be cloned on ${tc.object.id}:${n.name}`);
    });
  }
});

test('lit indicator gauge gets emission without spawning an oversized room light', () => {
  const g = new T.Group();
  const mat = new T.MeshStandardMaterial({ roughness: 1, metalness: 0 });
  const housing = new T.Mesh(new T.BoxGeometry(0.8, 0.4, 0.2), mat);
  housing.name = 'Gauge_Frame';
  const seg = new T.Mesh(new T.BoxGeometry(0.4, 0.16, 0.05), mat);
  seg.name = 'Gauge_Segment';
  g.add(housing, seg);

  const spec = {
    title: 'Output Status Gauge',
    palette: {
      FRAME: { color: '#3a3f4a', paint: 'matte slate metal housing' },
      INDICATOR: { color: '#f5a623', paint: 'single segment lit amber indicator' },
    },
    parts: [
      { name: 'Gauge_Frame', uv_island: 'FRAME', paint: 'matte housing' },
      { name: 'Gauge_Segment', uv_island: 'INDICATOR', paint: 'lit amber indicator bar' },
    ],
  };

  const inspect = inspectPropEmission({
    group: g,
    object: { id: 'local:gauge@1', title: 'Output Status Gauge', spec },
  });
  assert.equal(inspect.justified, true);
  assert.equal(inspect.shouldSpawnLight, false);
  assert.equal(inspect.emitters.length, 1);
  assert.equal(inspect.emitters[0].mesh, seg);
});

// ============================================================================
// 4. Performance & Real Packed Papercraft GLB Verification (Read-Only)
// ============================================================================

test('animateProp stays fast and allocation-free across 1000 frames', () => {
  const { group } = makeSimplePropGroup({ name: 'Prop_Perf', height: 0.6, offsetY: 0, meshName: 'Flame_Gem' });
  const placement = { object_id: 'perf-lantern', position: [0, 0, 0], rotation_deg: [0, 0, 0], scale: [1, 1, 1] };
  prepareProp({ group, object: { id: 'perf-lantern', title: 'Brass Lantern' }, placement });

  const choreo = {
    prop_tracks: [
      {
        prop_id: 'perf-lantern',
        keyframes: [
          { frame: 0, position: [-2, 0, 0], rotation_deg: [0, 0, 0], scale: [1, 1, 1] },
          { frame: 500, position: [2, 0, 2], rotation_deg: [0, 180, 0], scale: [1.5, 1.5, 1.5] },
          { frame: 1000, position: [0, 0, -1], rotation_deg: [0, 360, 0], scale: [1, 1, 1] },
        ],
      },
    ],
  };

  const lightCountBefore = collectLights(group).length;
  const start = performance.now();
  for (let f = 0; f < 1000; f++) {
    animateProp({
      group,
      objectId: 'perf-lantern',
      placement,
      choreo,
      frame: f,
      fps: 24,
      groundAt: (x, z) => 0.2 * Math.sin(x) + 0.1 * Math.cos(z),
    });
  }
  const elapsedMs = performance.now() - start;
  assert.equal(collectLights(group).length, lightCountBefore);
  assert.ok(elapsedMs < 250, `1000 animateProp evaluations took too long: ${elapsedMs.toFixed(1)}ms`);
});

test('real packed papercraft GLBs seat cleanly and classify emission/lights accurately (read-only)', () => {
  const realAssets = [
    {
      rel: 'storage/scenes/night_cliff_chase_neon/assets/props/field_lantern.glb',
      object: { id: 'field_lantern', title: 'Coastal Field Brass Lantern', kind: 'prop' },
      expectEmission: true,
      expectLight: true,
    },
    {
      rel: 'storage/scenes/night_cliff_chase_neon/assets/props/cliff_warning_post.glb',
      object: { id: 'cliff_warning_post', title: 'Cliff Edge Warning Post', kind: 'prop' },
      expectEmission: false,
      expectLight: false,
    },
    {
      rel: 'storage/scenes/night_cliff_chase_neon/assets/background/windswept_pine.glb',
      object: { id: 'windswept_pine', title: 'Windswept Coastal Cliff Pine', kind: 'environment' },
      expectEmission: false,
      expectLight: false,
    },
    {
      rel: 'storage/scenes/night_cliff_chase_neon/assets/background/sea_stack_monolith.glb',
      object: { id: 'sea_stack_monolith_west', title: 'Basalt Sea Stack Monolith (West)', kind: 'environment' },
      expectEmission: false,
      expectLight: false,
    },
    {
      rel: 'storage/studio/objects/proj-greenhouse/obj-lantern/model.glb',
      object: { id: 'obj-lantern', title: 'Brass Paper Lantern', kind: 'prop' },
      expectEmission: true,
      expectLight: true,
    },
    {
      rel: 'storage/studio/objects/proj-greenhouse/obj-workbench/model.glb',
      object: { id: 'obj-workbench', title: 'Greenhouse Potting Bench', kind: 'environment' },
      expectEmission: false,
      expectLight: false,
    },
    {
      rel: 'storage/studio/objects/proj-greenhouse/obj-plant/model.glb',
      object: { id: 'obj-plant', title: 'Blooming Paper Plant', kind: 'prop' },
      expectEmission: false,
      expectLight: false,
    },
  ];

  let checked = 0;
  for (const item of realAssets) {
    const abs = path.join(REPO_ROOT, item.rel);
    if (!fs.existsSync(abs)) continue;
    checked++;
    const { group } = loadGlbAsGroup(abs, item.object.id);
    const placement = { object_id: item.object.id, position: [0, 0, 0], rotation_deg: [0, 0, 0], scale: [1, 1, 1] };
    const st = prepareProp({ group, object: item.object, placement });
    assert.equal(st.emission.enabled, item.expectEmission, `emission mismatch for ${item.object.id}`);
    assert.equal(st.emission.hasLocalLight, item.expectLight, `local light mismatch for ${item.object.id}`);
    assert.equal(collectLights(group).length, item.expectLight ? 1 : 0);

    animateProp({ group, objectId: item.object.id, placement, choreo: null, frame: 24, fps: 24, groundAt: () => 1.0 });
    const wb = worldBoundsY(group);
    assert.ok(Math.abs(wb.minY - 1.0) < 1e-3, `${item.object.id} failed floor contact at y=1.0: minY=${wb.minY}`);
  }
  assert.ok(checked > 0, 'expected at least one real GLB fixture to be inspected');
});
