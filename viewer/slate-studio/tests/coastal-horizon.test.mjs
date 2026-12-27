// Dedicated clean-checkout tests for coastal/cliff horizon skirt geometry,
// water plane integration, atmosphere horizon blending, and dry-scene preservation.
// Run: node --test viewer/slate-studio/tests/coastal-horizon.test.mjs

import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { register } from 'node:module';
import { pathToFileURL, fileURLToPath } from 'node:url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(__dirname, '../../..');
const threeUrl = pathToFileURL(
  path.resolve(__dirname, '../../papercraft/studio/vendor/three.module.min.js')
).href;

const loaderSrc = `export async function resolve(specifier, context, nextResolve) {
  if (specifier === 'three') return { shortCircuit: true, url: ${JSON.stringify(threeUrl)} };
  return nextResolve(specifier, context);
}`;
register(`data:text/javascript;base64,${Buffer.from(loaderSrc).toString('base64')}`);

const T = await import('three');
const {
  NIGHT_CLIFF_TERRAIN,
  evaluateTerrainHeight,
  buildTerrainGroup,
  buildAtmosphereGroup,
  updateTerrain,
} = await import('../terrain.mjs');
const { createWater } = await import('../water.mjs');

// Clean-checkout coastal headland fixture: narrow spine running +X to a sheer cliff drop
// with a descending seaward slope and coastal basins along +Z and an inland rise along -Z.
const HEADLAND_WATER_LEVEL = -8.6;
const HEADLAND_SPEC = {
  format: 'slate-terrain-v1',
  id: 'fixture-night-headland-spine',
  title: 'Fixture Night Headland Spine',
  seed: 17342,
  size_x: 36,
  size_z: 22,
  resolution_x: 96,
  resolution_z: 64,
  base_height: 0,
  noise_layers: [
    { kind: 'fbm', frequency: 0.09, amplitude: 0.38, octaves: 4, lacunarity: 2.1, gain: 0.55, domain_warp: 0.6 },
    { kind: 'ridged', frequency: 0.28, amplitude: 0.22, octaves: 3, lacunarity: 2.4, gain: 0.5, domain_warp: 0.3 },
  ],
  terrace_steps: 0,
  features: [
    { kind: 'slope', direction_xz: [0, 1], grade: -0.26, origin_xz: [0, 0] },
    { kind: 'basin', center: [-12, 6.2], radius: 6.2, depth: 2.4 },
    { kind: 'basin', center: [-6, 6.5], radius: 6.5, depth: 2.7 },
    { kind: 'basin', center: [0, 6.3], radius: 6.5, depth: 2.5 },
    { kind: 'basin', center: [6, 6.4], radius: 5.8, depth: 2.0 },
    {
      kind: 'path',
      points: [[-17, 0], [-6, 0], [5.2, 0], [9.4, 0.1]],
      width: 2.3,
      blend_width: 1.3,
      flatten: 0.88,
      depth: 0.02,
    },
    {
      kind: 'cliff_edge',
      axis: 'x',
      direction: 1,
      edge_coord: 9.4,
      drop_depth: 9.0,
      steepness: 11.0,
      edge_noise_amp: 0.1,
      edge_noise_freq: 0.45,
      lip_lift: 0.05,
    },
  ],
  biome: {
    flat_color: '#334F47',
    path_color: '#8B8F83',
    slope_color: '#38584D',
    cliff_color: '#66707A',
    low_color: '#223F42',
    high_color: '#587A68',
    slope_threshold: 0.55,
    low_elevation: -2.8,
    high_elevation: 1.1,
  },
  scatter: {
    rock_count: 28,
    tuft_count: 42,
    min_scale: 0.22,
    max_scale: 1.0,
    avoid_path: true,
    max_slope: 0.62,
    rock_color: '#4b5360',
    tuft_color: '#2c4031',
  },
  atmosphere: {
    sky_top_hex: '#0A1424',
    sky_horizon_hex: '#93A7B2',
    fog_hex: '#8CA0A8',
    fog_density: 0.02,
    moon_direction: [0.7, 0.55, 0.45],
    moon_color_hex: '#C9D9E6',
    moon_intensity: 1.4,
    rim_color_hex: '#AECFD6',
    star_density: 0.7,
  },
};

const skill = JSON.parse(fs.readFileSync(path.join(repoRoot, 'skills/terrain-designer/skill.json'), 'utf8'));
const ALPINE_DRY_SPEC = JSON.parse(skill.examples[1].output.terrainJson);

function makeTestLights(scene) {
  const hemi = new T.HemisphereLight(0xffffff, 0x444444, 1.0);
  const key = new T.DirectionalLight(0xffffff, 1.5);
  const rim = new T.DirectionalLight(0xffffff, 1.0);
  const fill = new T.DirectionalLight(0xffffff, 0.5);
  scene.add(hemi, key, rim, fill);
  return { hemi, key, rim, fill };
}

function makeCamera(pos, target, lensMm) {
  const cam = new T.PerspectiveCamera(34, 16 / 9, 0.05, 220);
  cam.filmGauge = 36;
  cam.setFocalLength(lensMm);
  cam.position.set(...pos);
  cam.lookAt(...target);
  cam.updateMatrixWorld(true);
  return cam;
}

test('coastal headland gives camera open water, sky separation, and watertight perimeter without walls', () => {
  const group = buildTerrainGroup(HEADLAND_SPEC, HEADLAND_WATER_LEVEL);
  const water = createWater(HEADLAND_SPEC, HEADLAND_WATER_LEVEL);
  assert(water, 'explicit finite waterLevel must create water mesh');
  group.add(water);
  group.updateMatrixWorld(true);

  const surface = group.getObjectByName('TerrainSurface');
  const ring = group.getObjectByName('DistantHorizonRing');
  assert(surface && ring, 'TerrainSurface and DistantHorizonRing must exist');

  // 1. Watertight inner perimeter seam (r = 0 matches exact evaluateTerrainHeight)
  const pos = ring.geometry.attributes.position;
  const cols = 321;
  const rings = pos.count / cols - 1;
  assert.equal(rings, 16);
  for (let i = 0; i < cols; i++) {
    const x = pos.getX(i);
    const y = pos.getY(i);
    const z = pos.getZ(i);
    const exact = evaluateTerrainHeight(HEADLAND_SPEC, x, z);
    assert(Math.abs(y - exact) < 1e-4, `inner ring seam mismatch at i=${i}: ${y} vs ${exact}`);
  }

  // 2. No sharp vertical radial slab wall on outer rings
  for (let r = 6; r <= rings; r++) {
    for (let i = 0; i < cols - 1; i++) {
      const a = r * cols + i;
      const b = a + 1;
      const dy = Math.abs(pos.getY(b) - pos.getY(a));
      const dx = Math.hypot(pos.getX(b) - pos.getX(a), pos.getZ(b) - pos.getZ(a));
      assert(dy < 3.0, `outer ring adjacent vertical jump too steep (${dy.toFixed(2)}m over ${dx.toFixed(2)}m at r=${r}, i=${i})`);
    }
  }

  // 3. Camera views over seaward coast & sheer cliff drop see open water + sky, never a blocking horizon wall
  const raycaster = new T.Raycaster();
  const targets = [surface, ring, water];
  const cast = (cam, nx, ny) => {
    raycaster.setFromCamera(new T.Vector2(nx, ny), cam);
    const hits = raycaster.intersectObjects(targets, false);
    return hits.length ? hits[0].object.name : 'Sky';
  };

  // Tracking view looking across the +Z coastal flank (analogous to frame_00027)
  const trackCam = makeCamera([-7.9, 3.1, -5.6], [-4.9, 2.95, -0.1], 35);
  for (const nx of [-0.7, -0.3, 0.0, 0.3, 0.7]) {
    assert.equal(cast(trackCam, nx, 0.15), 'Sky', `upper background at nx=${nx} should be open sky`);
    assert.equal(cast(trackCam, nx, -0.6), 'WaterSurface', `lower coastal vista at nx=${nx} should be open water`);
  }

  // Cliff-edge skid view looking past the lip across +Z (analogous to frame_00074 / frame_00085)
  const skidCam = makeCamera([10.45, 3.74, -8.43], [8.05, 2.14, 0.07], 28);
  for (const nx of [-0.7, -0.35, 0.0, 0.35, 0.7]) {
    assert.equal(cast(skidCam, nx, 0.55), 'Sky', `skid shot upper sky at nx=${nx} must stay unobstructed`);
    assert.equal(cast(skidCam, nx, 0.1), 'WaterSurface', `skid shot mid-horizon at nx=${nx} must show open water`);
  }

  // High-angle lookdown over the sheer +X drop (analogous to frame_00115)
  const lookdownCam = makeCamera([4.92, 5.44, -1.72], [12.92, 0.24, 0.48], 21);
  for (const ny of [0.85, 0.5, 0.15, -0.15]) {
    for (const nx of [-0.75, -0.25, 0.25, 0.75]) {
      assert.equal(
        cast(lookdownCam, nx, ny),
        'WaterSurface',
        `lookdown open-sea cell (${nx}, ${ny}) must show unobstructed water without protruding horizon blobs`
      );
    }
  }
});

test('coastal mist stays strictly above waterLevel and animates deterministically', () => {
  const group = buildTerrainGroup(HEADLAND_SPEC, HEADLAND_WATER_LEVEL);
  const mist = group.getObjectByName('AbyssMistLayers');
  assert(mist && mist.children.length >= 1, 'coastal cliff should retain subtle sea-spray mist decks');
  for (const deck of mist.children) {
    assert(
      deck.position.y > HEADLAND_WATER_LEVEL + 0.3,
      `mist deck ${deck.name} at y=${deck.position.y} must stay above waterLevel=${HEADLAND_WATER_LEVEL}`
    );
    assert(deck.material.opacity <= 0.3, `coastal mist opacity should stay light so sea remains legible: ${deck.material.opacity}`);
  }
  const deck0 = mist.getObjectByName('AbyssMistDeck_0');
  const x0 = deck0.position.x;
  updateTerrain(group, 3.0);
  const x3 = deck0.position.x;
  assert(Math.abs(x3 - x0) > 1e-4, 'coastal mist must still animate with updateTerrain');
  updateTerrain(group, 0);
  assert(Math.abs(deck0.position.x - x0) < 1e-6, 'updateTerrain(group, 0) must restore initial position');
});

test('water.mjs creates circular horizon-reaching sea with night exposure adaptation', () => {
  assert.equal(createWater(HEADLAND_SPEC, null), null);
  assert.equal(createWater(HEADLAND_SPEC, undefined), null);

  const nightWater = createWater(HEADLAND_SPEC, HEADLAND_WATER_LEVEL);
  assert.equal(nightWater.name, 'WaterSurface');
  assert.equal(nightWater.position.y, HEADLAND_WATER_LEVEL);
  assert(nightWater.geometry.parameters.radius >= 146 && nightWater.geometry.parameters.radius < 180);

  // Under starry night sky with bright silver horizon hex (#93A7B2), sky uniform must be exposure-adapted
  const nightSky = nightWater.material.uniforms.sky.value;
  const nightSkyLum = 0.2126 * nightSky.r + 0.7152 * nightSky.g + 0.0722 * nightSky.b;
  assert(nightSkyLum < 0.10, `night water sky reflection should match nocturnal exposure, got lum=${nightSkyLum.toFixed(4)}`);
  assert.equal(nightWater.material.uniforms.uNight.value, 1.0);

  // Daylight ocean keeps bright sky tint
  const dayWater = createWater(ALPINE_DRY_SPEC, -4.0);
  const daySky = dayWater.material.uniforms.sky.value;
  const daySkyLum = 0.2126 * daySky.r + 0.7152 * daySky.g + 0.0722 * daySky.b;
  assert(daySkyLum > 0.35, `daylight water sky tint should remain bright, got lum=${daySkyLum.toFixed(4)}`);
  assert.equal(dayWater.material.uniforms.uNight.value, 0.0);

  nightWater.geometry.dispose();
  nightWater.material.dispose();
  dayWater.geometry.dispose();
  dayWater.material.dispose();
});

test('buildAtmosphereGroup(spec, scene, lights, waterLevel) preserves lights and blends sea horizon to fog', () => {
  const dryScene = new T.Scene();
  const dryLights = makeTestLights(dryScene);
  const dryAtmo = buildAtmosphereGroup(HEADLAND_SPEC, dryScene, dryLights);

  const wetScene = new T.Scene();
  const wetLights = makeTestLights(wetScene);
  const wetAtmo = buildAtmosphereGroup(HEADLAND_SPEC, wetScene, wetLights, HEADLAND_WATER_LEVEL);

  // Actor/scene lighting must remain untouched between dry and wet calls
  for (const k of ['hemi', 'key', 'rim', 'fill']) {
    assert.equal(wetLights[k].intensity, dryLights[k].intensity, `${k} intensity must not change`);
    assert.deepEqual(wetLights[k].color.toArray(), dryLights[k].color.toArray(), `${k} color must not change`);
    assert.deepEqual(wetLights[k].position.toArray(), dryLights[k].position.toArray(), `${k} position must not change`);
  }

  // Coastal SkyDome horizon (y ~ 0) anchors cleanly to scene.fog.color to avoid horizon seam
  const wetDome = wetAtmo.getObjectByName('SkyDome');
  const pos = wetDome.geometry.attributes.position;
  const col = wetDome.geometry.attributes.color;
  const fog = wetScene.fog.color;
  let horizonSamples = 0;
  let maxDelta = 0;
  for (let i = 0; i < pos.count; i++) {
    const dirY = pos.getY(i) / Math.hypot(pos.getX(i), pos.getY(i), pos.getZ(i));
    if (Math.abs(dirY) < 0.01) {
      horizonSamples++;
      const d = Math.max(
        Math.abs(col.getX(i) - fog.r),
        Math.abs(col.getY(i) - fog.g),
        Math.abs(col.getZ(i) - fog.b)
      );
      if (d > maxDelta) maxDelta = d;
    }
  }
  assert(horizonSamples > 0, 'SkyDome must have vertices near the equator');
  assert(maxDelta < 0.04, `coastal SkyDome equator should align with scene.fog.color, maxDelta=${maxDelta.toFixed(4)}`);
  assert(dryAtmo.getObjectByName('SkyDome'), 'dry SkyDome must still exist');
});

test('dry scenes and radial island cliffs behave cleanly across both wet and dry modes', () => {
  // Dry NIGHT_CLIFF_TERRAIN: 1-arg and explicit null produce identical geometry, zero water assumed
  const dry1 = buildTerrainGroup(NIGHT_CLIFF_TERRAIN);
  const dryNull = buildTerrainGroup(NIGHT_CLIFF_TERRAIN, null);
  const p1 = dry1.getObjectByName('DistantHorizonRing').geometry.attributes.position.array;
  const p2 = dryNull.getObjectByName('DistantHorizonRing').geometry.attributes.position.array;
  assert.deepEqual(p1, p2, '1-arg and null waterLevel must produce identical dry horizon ring');
  assert.equal(dry1.getObjectByName('AbyssMistLayers').children.length, 3, 'dry cliff keeps all 3 chasm mist decks');

  // Wet NIGHT_CLIFF_TERRAIN (+Z cliff drop with water_level = -14): +Z open sea stays submerged, -Z inland stays above water
  const wetCliff = buildTerrainGroup(NIGHT_CLIFF_TERRAIN, -14.0);
  const ringPos = wetCliff.getObjectByName('DistantHorizonRing').geometry.attributes.position;
  const cols = 321;
  const outerOffset = 14 * cols;
  let seawardSubmerged = 0;
  let seawardTotal = 0;
  let inlandAbove = 0;
  let inlandTotal = 0;
  for (let i = 0; i < cols - 1; i++) {
    const x = ringPos.getX(outerOffset + i);
    const y = ringPos.getY(outerOffset + i);
    const z = ringPos.getZ(outerOffset + i);
    if (z > 40 && Math.abs(x) < 40) {
      seawardTotal++;
      if (y < -14.0) seawardSubmerged++;
    } else if (z < -40 && Math.abs(x) < 40) {
      inlandTotal++;
      if (y > -5.0) inlandAbove++;
    }
  }
  assert(seawardTotal > 10 && seawardSubmerged === seawardTotal, `seaward +Z outer ring must stay submerged (${seawardSubmerged}/${seawardTotal})`);
  assert(inlandTotal > 10 && inlandAbove === inlandTotal, `inland -Z outer ring must stay land (${inlandAbove}/${inlandTotal})`);

  // Radial island cliff with explicit waterLevel: 360-degree open sea on outer rings
  const islandSpec = {
    ...NIGHT_CLIFF_TERRAIN,
    id: 'radial-island',
    features: [
      {
        kind: 'cliff_edge',
        axis: 'radial',
        direction: 1,
        edge_coord: 11,
        radius: 11,
        center: [0, 0],
        drop_depth: 14,
        steepness: 2.5,
        edge_noise_amp: 1.0,
        edge_noise_freq: 0.25,
      },
    ],
  };
  const islandGroup = buildTerrainGroup(islandSpec, -10.0);
  const islandPos = islandGroup.getObjectByName('DistantHorizonRing').geometry.attributes.position;
  for (let i = 0; i < cols; i++) {
    assert(islandPos.getY(outerOffset + i) < -10.0, `radial island outer ring must stay submerged at i=${i}`);
  }

  // Dry alpine plateau preserves elevated distant ridges
  const alpineGroup = buildTerrainGroup(ALPINE_DRY_SPEC, null);
  const alpinePos = alpineGroup.getObjectByName('DistantHorizonRing').geometry.attributes.position;
  let maxAlpineY = -Infinity;
  for (let i = 0; i < alpinePos.count; i++) {
    if (alpinePos.getY(i) > maxAlpineY) maxAlpineY = alpinePos.getY(i);
  }
  assert(maxAlpineY > 4.0, `dry alpine horizon should preserve elevated distant ridges, got maxY=${maxAlpineY.toFixed(2)}`);
});
