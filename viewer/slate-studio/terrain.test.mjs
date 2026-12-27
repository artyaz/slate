// Deterministic unit & cross-language parity tests for `viewer/slate-studio/terrain.mjs`.
// Run: node viewer/slate-studio/terrain.test.mjs

import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { register } from 'node:module';
import { pathToFileURL, fileURLToPath } from 'node:url';
import { execFileSync } from 'node:child_process';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(__dirname, '../..');
const threeUrl = pathToFileURL(path.resolve(__dirname, '../papercraft/studio/vendor/three.module.min.js')).href;

// Map bare 'three' specifier to the vendored Three.js module used by Slate Studio
const loaderSrc = `export async function resolve(specifier, context, nextResolve) {
  if (specifier === 'three') return { shortCircuit: true, url: ${JSON.stringify(threeUrl)} };
  return nextResolve(specifier, context);
}`;
register(`data:text/javascript;base64,${Buffer.from(loaderSrc).toString('base64')}`);

const T = await import('three');
const {
  TERRAIN_FORMAT_V1,
  NIGHT_CLIFF_TERRAIN,
  evaluateTerrain,
  evaluateTerrainHeight,
  evaluateTerrainNormal,
  buildTerrainGroup,
  buildAtmosphereGroup,
  applyLightingMood,
  updateTerrain,
} = await import('./terrain.mjs');

function makeTestLights(scene) {
  const hemi = new T.HemisphereLight(0xffffff, 0x444444, 1.0);
  const key = new T.DirectionalLight(0xffffff, 1.5);
  const rim = new T.DirectionalLight(0xffffff, 1.0);
  const fill = new T.DirectionalLight(0xffffff, 0.5);
  scene.add(hemi, key, rim, fill);
  return { hemi, key, rim, fill };
}

function collectMeshes(root) {
  const meshes = [];
  root.traverse((obj) => {
    if (obj.isMesh || obj.isPoints || obj.isSprite) meshes.push(obj);
  });
  return meshes;
}

// 1. Determinism & schema consistency with skill example JSON
{
  assert.equal(TERRAIN_FORMAT_V1, 'slate-terrain-v1');
  const exSpec = JSON.parse(
    fs.readFileSync(path.join(repoRoot, 'skills/terrain-designer/examples/night-cliff-edge.json'), 'utf8')
  );
  assert.deepEqual(exSpec, NIGHT_CLIFF_TERRAIN);

  const s1 = evaluateTerrain(NIGHT_CLIFF_TERRAIN, -2.3, 1.7);
  const s2 = evaluateTerrain(NIGHT_CLIFF_TERRAIN, -2.3, 1.7);
  assert.deepEqual(s1, s2);
  assert.equal(evaluateTerrainHeight(NIGHT_CLIFF_TERRAIN, -2.3, 1.7), s1.height);
}

// 2. Crag is asymmetric/non-conical and bounded
{
  const cragOnly = {
    ...NIGHT_CLIFF_TERRAIN,
    noise_layers: [],
    features: [{ kind: 'crag', center: [0, 0], radius: 3.0, height: 2.8, roughness: 0.6 }],
  };
  const hCenter = evaluateTerrainHeight(cragOnly, 0, 0);
  assert(hCenter > 1.5 && hCenter < 4.0, `unexpected crag height ${hCenter}`);
  const ring = [
    evaluateTerrainHeight(cragOnly, 1.5, 0),
    evaluateTerrainHeight(cragOnly, -1.5, 0),
    evaluateTerrainHeight(cragOnly, 0, 1.5),
    evaluateTerrainHeight(cragOnly, 0, -1.5),
  ];
  const spread = Math.max(...ring) - Math.min(...ring);
  assert(spread > 0.25, `crag should be asymmetric, not circular cone: ${ring}`);
  assert(Math.abs(evaluateTerrainHeight(cragOnly, 5.5, 0)) < 1e-5);
}

// 3. Batched CPU-friendly geometry, contour-aligned triangles, no unconditional ocean, and distant atmosphere
{
  const group = buildTerrainGroup(NIGHT_CLIFF_TERRAIN);
  const surface = group.getObjectByName('TerrainSurface');
  assert(surface && surface.isMesh, 'TerrainSurface mesh must exist');
  assert(surface.geometry.index, 'TerrainSurface must use indexed contour-aligned triangles');

  // Verify all vertex attributes are finite and colors in [0, 1]
  for (const attr of ['position', 'normal', 'color']) {
    const arr = surface.geometry.attributes[attr].array;
    for (let i = 0; i < arr.length; i++) {
      assert(Number.isFinite(arr[i]), `non-finite ${attr} at ${i}`);
      if (attr === 'color') assert(arr[i] >= 0 && arr[i] <= 1, `out-of-range color ${arr[i]}`);
    }
  }

  // Verify draw-call batching: all rocks + tufts must be InstancedMesh, keeping total draw calls compact
  const meshes = collectMeshes(group);
  const instanced = meshes.filter((m) => m.isInstancedMesh);
  assert(instanced.length >= 2 && instanced.length <= 6, `expected batched InstancedMesh scatter, got ${instanced.length}`);
  assert(meshes.length <= 12, `expected <= 12 total meshes in terrain group for CPU efficiency, got ${meshes.length}`);

  // Verify distant horizon ring & abyss mist exist for cliff scene, with NO unconditional ocean mesh
  assert(group.getObjectByName('DistantHorizonRing'), 'DistantHorizonRing should eliminate flat cliff void');
  assert(group.getObjectByName('AbyssMistLayers'), 'AbyssMistLayers should add depth under cliff drop');
  group.traverse((o) => {
    assert(!/ocean|water|sea_plane/i.test(o.name), `must not add unconditional ocean mesh: ${o.name}`);
  });

  // Verify flat/gentle meadow without drop-off does NOT spawn abyss mist decks
  const flatMeadow = {
    ...NIGHT_CLIFF_TERRAIN,
    id: 'gentle-meadow',
    features: [{ kind: 'path', points: [[0, -10], [0, 10]], width: 2.4, blend_width: 2.0, flatten: 0.9, depth: -0.05 }],
    noise_layers: [{ kind: 'fbm', frequency: 0.06, amplitude: 0.5, octaves: 3, lacunarity: 2.0, gain: 0.5, domain_warp: 0 }],
    atmosphere: { ...NIGHT_CLIFF_TERRAIN.atmosphere, fog_density: 0.01 },
  };
  const meadowGroup = buildTerrainGroup(flatMeadow);
  assert.equal(meadowGroup.getObjectByName('AbyssMistLayers'), undefined, 'flat meadow should not spawn chasm mist');
  assert(meadowGroup.getObjectByName('DistantHorizonRing'), 'meadow should still get seamless distant horizon ring');
}

// 4. Readable path contrast even on dark nocturnal palettes
{
  const darkSpec = {
    ...NIGHT_CLIFF_TERRAIN,
    biome: {
      ...NIGHT_CLIFF_TERRAIN.biome,
      flat_color: '#222c28',
      path_color: '#3a342c', // Very close dark values (diagnostic night chase case)
    },
  };
  const group = buildTerrainGroup(darkSpec);
  const surface = group.getObjectByName('TerrainSurface');
  const pos = surface.geometry.attributes.position;
  const col = surface.geometry.attributes.color;

  let pathSum = 0;
  let pathCount = 0;
  let turfSum = 0;
  let turfCount = 0;
  for (let i = 0; i < pos.count; i++) {
    const x = pos.getX(i);
    const z = pos.getZ(i);
    if (z < -10 || z > 1.5) continue;
    const sample = evaluateTerrain(darkSpec, x, z);
    const lum = 0.2126 * col.getX(i) + 0.7152 * col.getY(i) + 0.0722 * col.getZ(i);
    if (sample.pathWeight > 0.85) {
      pathSum += lum;
      pathCount++;
    } else if (sample.pathWeight < 0.01 && Math.abs(x) < 4.5 && Math.abs(x) > 2.8) {
      turfSum += lum;
      turfCount++;
    }
  }
  assert(pathCount > 10 && turfCount > 10);
  const avgPath = pathSum / pathCount;
  const avgTurf = turfSum / turfCount;
  assert(
    avgPath > avgTurf * 1.35,
    `path crown must separate clearly from adjacent turf even in dark specs: path=${avgPath.toFixed(4)}, turf=${avgTurf.toFixed(4)}`
  );
}

// 5. Night vs Daylight atmosphere & lighting contrast (key-to-ambient ratio, rim separation, star count)
{
  // Night scene
  const nightScene = new T.Scene();
  const nightLights = makeTestLights(nightScene);
  const nightAtmo = buildAtmosphereGroup(NIGHT_CLIFF_TERRAIN, nightScene, nightLights);
  assert(nightAtmo.getObjectByName('SkyDome'));
  assert(nightAtmo.getObjectByName('Starfield'));
  assert(nightAtmo.getObjectByName('MoonDisc'));
  assert.equal(nightAtmo.getObjectByName('Starfield').material.blending, T.AdditiveBlending);
  const mistScene = new T.Scene();
  const mistLights = makeTestLights(mistScene);
  buildAtmosphereGroup({...NIGHT_CLIFF_TERRAIN, atmosphere:{
    ...NIGHT_CLIFF_TERRAIN.atmosphere, sky_top_hex:'#09152a', sky_horizon_hex:'#b5c6d8',
    star_density:0.8, fog_hex:'#bacada'
  }}, mistScene, mistLights);
  assert.equal(mistLights.hemi.intensity, nightLights.hemi.intensity);
  assert(mistScene.fog.color.g < 0.15, 'moonlit silver mist stays below daylight exposure');
  assert(nightLights.hemi.intensity < 0.8, `night hemi must stay restrained for shadow depth, got ${nightLights.hemi.intensity}`);
  assert(nightLights.key.intensity / nightLights.hemi.intensity > 2.5, 'night key/hemi ratio must give clear contrast');
  assert(nightLights.rim.intensity >= 2.5, 'night rim must strongly separate hero silhouettes');

  // Daylight scene (from skill.json second example)
  const skill = JSON.parse(fs.readFileSync(path.join(repoRoot, 'skills/terrain-designer/skill.json'), 'utf8'));
  const daySpec = JSON.parse(skill.examples[1].output.terrainJson);
  const dayScene = new T.Scene();
  const dayLights = makeTestLights(dayScene);
  const dayAtmo = buildAtmosphereGroup(daySpec, dayScene, dayLights);
  assert(dayAtmo.getObjectByName('SkyDome'));
  assert.equal(dayAtmo.getObjectByName('Starfield'), undefined, 'daylight scene with star_density=0 must not create stars');
  assert(dayLights.hemi.intensity > nightLights.hemi.intensity, 'daylight hemi should be brighter than night');
  assert(dayLights.key.color.r > 0.9, 'daylight sun key should stay warm');

  // applyLightingMood handles night, twilight, and day cleanly
  const moodScene = new T.Scene();
  const moodLights = makeTestLights(moodScene);
  applyLightingMood(moodScene, moodLights, 'midnight moonlit cliff');
  assert(moodScene.fog && moodLights.hemi.intensity < 0.8 && moodLights.rim.intensity >= 2.5);
  applyLightingMood(moodScene, moodLights, 'golden sunset twilight');
  assert(moodScene.fog && moodLights.key.color.r > moodLights.key.color.b);
  applyLightingMood(moodScene, moodLights, 'bright studio afternoon');
  assert.equal(moodScene.fog, null);
}

// 6. Deterministic updateTerrain(group, seconds) animation
{
  const scene = new T.Scene();
  const lights = makeTestLights(scene);
  const tGroup = buildTerrainGroup(NIGHT_CLIFF_TERRAIN);
  const aGroup = buildAtmosphereGroup(NIGHT_CLIFF_TERRAIN, scene, lights);
  scene.add(tGroup, aGroup);

  const deck0 = tGroup.getObjectByName('AbyssMistDeck_0');
  assert(deck0, 'AbyssMistDeck_0 must exist');
  const initX = deck0.position.x;
  const initRotY = deck0.rotation.y;

  updateTerrain(scene, 4.5);
  const xAt45 = deck0.position.x;
  const rotAt45 = deck0.rotation.y;
  assert(Math.abs(xAt45 - initX) > 1e-4 || Math.abs(rotAt45 - initRotY) > 1e-4, 'updateTerrain must animate mist');

  // Calling again with same seconds must be identical (pure function, no drift)
  updateTerrain(scene, 4.5);
  assert.equal(deck0.position.x, xAt45);
  assert.equal(deck0.rotation.y, rotAt45);

  // Calling at 0 restores exact initial orientation/position
  updateTerrain(scene, 0);
  assert(Math.abs(deck0.position.x - initX) < 1e-6);
  assert(Math.abs(deck0.rotation.y - initRotY) < 1e-6);
}

// 7. Live Rust vs JS Exact Height & Path-Weight Parity (< 1e-4)
{
  const cargoBin = process.env.CARGO || path.join(process.env.HOME || '', '.cargo/bin/cargo');
  const out = execFileSync(
    cargoBin,
    ['test', '-p', 'slate-media', '--lib', 'papercraft::terrain::tests::golden_parity_samples_match_js_terrain_engine', '--', '--nocapture'],
    {
      cwd: repoRoot,
      env: { ...process.env, SLATE_PRINT_TERRAIN_PARITY: '1' },
      encoding: 'utf8',
    }
  );

  const parseSamples = (tag) => {
    const m = out.match(new RegExp(`${tag}=\\[(.+)\\]`));
    assert(m, `missing ${tag} in Rust test output`);
    return [...m[1].matchAll(/\(([^,]+),\s*([^,]+),\s*([^,]+),\s*([^)]+)\)/g)].map((r) => [
      Number(r[1]),
      Number(r[2]),
      Number(r[3]),
      Number(r[4]),
    ]);
  };

  const nightSamples = parseSamples('PARITY_NIGHT');
  const multiSamples = parseSamples('PARITY_MULTI');
  assert(nightSamples.length === 12 && multiSamples.length === 12);

  for (const [x, z, rustH, rustPw] of nightSamples) {
    const js = evaluateTerrain(NIGHT_CLIFF_TERRAIN, x, z);
    assert(
      Math.abs(js.height - rustH) < 1e-4,
      `NIGHT height parity mismatch at (${x},${z}): js=${js.height} rust=${rustH}`
    );
    assert(
      Math.abs(js.pathWeight - rustPw) < 1e-4,
      `NIGHT pathWeight parity mismatch at (${x},${z}): js=${js.pathWeight} rust=${rustPw}`
    );
  }

  const multiSpec = {
    ...NIGHT_CLIFF_TERRAIN,
    seed: 777,
    terrace_steps: 4,
    features: [
      { kind: 'slope', direction_xz: [0.6, 0.8], grade: 0.04, origin_xz: [-2.0, -3.0] },
      { kind: 'plateau', center: [0.0, 0.0], radius: 5.0, height: 1.8, rim_width: 1.5 },
      { kind: 'crag', center: [-4.0, 2.0], radius: 2.4, height: 2.6, roughness: 0.7 },
      { kind: 'ridge', start: [3.0, -4.0], end: [8.0, 3.0], width: 3.2, height: 2.2, sharpness: 1.7 },
      { kind: 'basin', center: [5.0, -6.0], radius: 4.5, depth: 2.0 },
      { kind: 'path', points: [[-6.0, -6.0], [0.0, 0.0], [4.0, 4.0]], width: 2.2, blend_width: 2.4, flatten: 0.85, depth: -0.06 },
      { kind: 'cliff_edge', axis: 'radial', direction: 1, edge_coord: 12.0, drop_depth: 14.0, steepness: 2.5, edge_noise_amp: 1.0, edge_noise_freq: 0.25, lip_lift: 0.3, center: [0.0, 0.0], radius: 11.0 },
    ],
  };

  for (const [x, z, rustH, rustPw] of multiSamples) {
    const js = evaluateTerrain(multiSpec, x, z);
    assert(
      Math.abs(js.height - rustH) < 1e-4,
      `MULTI height parity mismatch at (${x},${z}): js=${js.height} rust=${rustH}`
    );
    assert(
      Math.abs(js.pathWeight - rustPw) < 1e-4,
      `MULTI pathWeight parity mismatch at (${x},${z}): js=${js.pathWeight} rust=${rustPw}`
    );
  }
}

// 8. Normal consistency check
{
  const n = evaluateTerrainNormal(NIGHT_CLIFF_TERRAIN, 0, -4);
  const len = Math.hypot(n[0], n[1], n[2]);
  assert(Math.abs(len - 1) < 1e-5 && n[1] > 0.75);
}

console.log('All terrain determinism, batching, readability, atmosphere, animation, and Rust/JS parity tests passed!');
