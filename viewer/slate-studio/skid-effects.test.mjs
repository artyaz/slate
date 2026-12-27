// Dedicated deterministic unit & integration tests for `viewer/slate-studio/skid-effects.mjs`
// and its `FilmStage` integration in `viewer/slate-studio/stage3d.mjs`.
// Run: node --test viewer/slate-studio/skid-effects.test.mjs

import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { register } from 'node:module';
import { pathToFileURL, fileURLToPath } from 'node:url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const threeUrl = pathToFileURL(
  path.resolve(__dirname, '../papercraft/studio/vendor/three.module.min.js')
).href;

// Map bare 'three' specifier to the vendored Three.js module used by Slate Studio
const loaderSrc = `export async function resolve(specifier, context, nextResolve) {
  if (specifier === 'three') return { shortCircuit: true, url: ${JSON.stringify(threeUrl)} };
  return nextResolve(specifier, context);
}`;
register(`data:text/javascript;base64,${Buffer.from(loaderSrc).toString('base64')}`);

const T = await import('three');
const { evaluateTerrainHeight, NIGHT_CLIFF_TERRAIN } = await import('./terrain.mjs');
const { animateActor, buildFilmRig } = await import('./actor-performance.mjs');
const {
  SKID_EFFECT_LIMITS,
  normalizeStopEvent,
  evaluateTerrainSuitability,
  createSkidEffects,
} = await import('./skid-effects.mjs');

// A path crossing a steep, wet drop. Keep the test independent of local
// render output, the configured provider and the generated actor wardrobe.
const fixtureScene = {
  water_level: -7,
  terrain: {
    ...NIGHT_CLIFF_TERRAIN, noise_layers: [],
    biome: {...NIGHT_CLIFF_TERRAIN.biome, path_color:'#8b8f83'},
    features: [
      {kind:'path',points:[[-6,0],[9.4,0.1]],width:2.3,blend_width:1.3,flatten:0.88,depth:0.02},
      {kind:'cliff_edge',axis:'x',direction:1,edge_coord:9.4,drop_depth:9,steepness:11,
        edge_noise_amp:0,edge_noise_freq:0.45,lip_lift:0.05},
    ],
  },
};
const {defaults}=await import('../papercraft/studio/design.mjs');
const fixtureChar = {id:'runner',spec:{settings:defaults}};
const fixtureShot = {duration_frames:192,choreography:{actors:[{
  actor_id:fixtureChar.id,waypoints:[[80,2],[104,6.75],[112,7.65],[116,7.7],[191,7.7]]
    .map(([frame,x])=>({frame,position:[x,0,0.12],facing_deg:90,action:frame<112?'Run':'Idle'})),
}]}};

function cloneShotWithStops(stops) {
  const cloned = structuredClone(fixtureShot);
  cloned.choreography.actors[0].stops = stops;
  return cloned;
}

function makeRigActorMap() {
  const rig = buildFilmRig(fixtureChar);
  const holder = new T.Group();
  holder.add(rig.root);
  return new Map([[fixtureChar.id, { rig, holder }]]);
}

function snapshotStopVisuals(fx) {
  const result = [];
  for (const stopGroup of fx.group.children) {
    const scuff = stopGroup.children.find((c) => c.name.startsWith('SkidScuff_'));
    const grit = stopGroup.children.find((c) => c.name.startsWith('SkidGrit_'));
    const dustGroup = stopGroup.children.find((c) => c.name.startsWith('SkidDust_'));
    result.push({
      scuffVisible: scuff.visible,
      scuffOpacity: scuff.material.opacity,
      scuffPositions: scuff.visible ? Array.from(scuff.geometry.attributes.position.array) : [],
      gritVisible: grit.visible,
      gritMatrices: Array.from(grit.instanceMatrix.array),
      puffs: dustGroup.children.map((m) => ({
        visible: m.visible,
        opacity: m.material.opacity,
        pos: m.position.toArray(),
        rot: [m.rotation.x, m.rotation.y, m.rotation.z],
        scale: m.scale.toArray(),
      })),
    });
  }
  return result;
}

test('older movies without actorPlan.stops or without terrain produce zero skid effects', () => {
  const groundAt = (x, z) => evaluateTerrainHeight(fixtureScene.terrain, x, z);

  // Original fixture shot has no `stops` field -> must return null
  assert.equal(
    createSkidEffects({
      shot: fixtureShot,
      fps: 24,
      terrainSpec: fixtureScene.terrain,
      sceneData: fixtureScene,
      groundAt,
    }),
    null
  );

  // Empty stops array -> null
  assert.equal(
    createSkidEffects({
      shot: cloneShotWithStops([]),
      fps: 24,
      terrainSpec: fixtureScene.terrain,
      sceneData: fixtureScene,
      groundAt,
    }),
    null
  );

  // Directed stop present, but no terrain (indoor studio floor) -> null
  const withStop = cloneShotWithStops([
    { plant_frame: 104, skid_end_frame: 112, catch_frame: 116, settle_frame: 122, lead_foot: 'right', intensity: 0.85 },
  ]);
  assert.equal(
    createSkidEffects({
      shot: withStop,
      fps: 24,
      terrainSpec: null,
      sceneData: { lighting_mood: 'warm studio' },
      groundAt: () => 0,
    }),
    null
  );
});

test('normalizeStopEvent validates timing, intensity, lead_foot, and defaults', () => {
  assert.equal(normalizeStopEvent(null), null);
  assert.equal(normalizeStopEvent({ plant_frame: 10, skid_end_frame: 10, intensity: 0.8 }), null);
  assert.equal(normalizeStopEvent({ plant_frame: 12, skid_end_frame: 10, intensity: 0.8 }), null);
  assert.equal(normalizeStopEvent({ plant_frame: 10, skid_end_frame: 18, intensity: 0 }), null);
  assert.equal(normalizeStopEvent({ plant_frame: NaN, skid_end_frame: 18, intensity: 0.5 }), null);

  const norm = normalizeStopEvent({
    plant_frame: 104,
    skid_end_frame: 112,
    lead_foot: 'LEFT',
    intensity: 1.8,
  });
  assert.equal(norm.plant_frame, 104);
  assert.equal(norm.skid_end_frame, 112);
  assert.equal(norm.lead_foot, 'left');
  assert.equal(norm.intensity, 1.0);
  assert.ok(norm.catch_frame > norm.skid_end_frame);
  assert.ok(norm.settle_frame > norm.catch_frame);
});

test('terrain suitability accepts dry path/turf and rejects cliff face, underwater, and out-of-bounds', () => {
  const pathSuit = evaluateTerrainSuitability(fixtureScene.terrain, 7.25, 0.14, fixtureScene);
  assert.equal(pathSuit.suitable, true);
  assert.equal(pathSuit.isDarkScene, true);
  assert.ok(pathSuit.pathWeight > 0.7);
  assert.equal(pathSuit.gritPalette.length, 4);

  // Steep cliff face (dry, no water_level) -> rejected as too_steep
  const cliffSuit = evaluateTerrainSuitability(fixtureScene.terrain, 9.28, 0.1, {
    ...fixtureScene,
    water_level: null,
  });
  assert.equal(cliffSuit.suitable, false);
  assert.equal(cliffSuit.reason, 'too_steep');

  // Submerged under water_level (cliff base sea floor & explicit high water)
  const seaFloorSuit = evaluateTerrainSuitability(fixtureScene.terrain, 9.55, 0.1, fixtureScene);
  assert.equal(seaFloorSuit.suitable, false);
  assert.equal(seaFloorSuit.reason, 'submerged');
  const wetSuit = evaluateTerrainSuitability(fixtureScene.terrain, 7.25, 0.14, { water_level: 2.0 });
  assert.equal(wetSuit.suitable, false);
  assert.equal(wetSuit.reason, 'submerged');

  // Out of bounds
  const oobSuit = evaluateTerrainSuitability(fixtureScene.terrain, 95, 0, fixtureScene);
  assert.equal(oobSuit.suitable, false);
  assert.equal(oobSuit.reason, 'out_of_bounds');
});

test('skips stops when actor is airborne or has negligible horizontal slip', () => {
  const groundAt = (x, z) => evaluateTerrainHeight(fixtureScene.terrain, x, z);

  // Airborne stop
  const airborneShot = cloneShotWithStops([
    { plant_frame: 10, skid_end_frame: 18, catch_frame: 22, settle_frame: 28, lead_foot: 'right', intensity: 0.9 },
  ]);
  airborneShot.choreography.actors[0].waypoints = [
    { frame: 10, position: [0, 1.4, 0], facing_deg: 90, action: 'Jump', speed: 2 },
    { frame: 18, position: [2, 1.4, 0], facing_deg: 90, action: 'Jump', speed: 2 },
  ];
  assert.equal(
    createSkidEffects({ shot: airborneShot, fps: 24, terrainSpec: fixtureScene.terrain, sceneData: fixtureScene, groundAt }),
    null
  );

  // Stationary / zero-slip stop
  const staticShot = cloneShotWithStops([
    { plant_frame: 10, skid_end_frame: 18, catch_frame: 22, settle_frame: 28, lead_foot: 'right', intensity: 0.9 },
  ]);
  staticShot.choreography.actors[0].waypoints = [
    { frame: 10, position: [4, 0, 0], facing_deg: 90, action: 'Idle', speed: 0 },
    { frame: 18, position: [4.01, 0, 0], facing_deg: 90, action: 'Idle', speed: 0 },
  ];
  assert.equal(
    createSkidEffects({ shot: staticShot, fps: 24, terrainSpec: fixtureScene.terrain, sceneData: fixtureScene, groundAt }),
    null
  );
});

test('fixture rig integration conforms scuff to terrain, tracks lead_foot side, and stays physically restrained', () => {
  const groundAt = (x, z) => evaluateTerrainHeight(fixtureScene.terrain, x, z);
  const actorsRight = makeRigActorMap();
  const actorsLeft = makeRigActorMap();

  const stopRight = {
    plant_frame: 104,
    skid_end_frame: 112,
    catch_frame: 116,
    settle_frame: 122,
    lead_foot: 'right',
    intensity: 0.85,
  };
  const stopLeft = { ...stopRight, lead_foot: 'left' };

  const fxRight = createSkidEffects({
    shot: cloneShotWithStops([stopRight]),
    fps: 24,
    terrainSpec: fixtureScene.terrain,
    sceneData: fixtureScene,
    actors: actorsRight,
    groundAt,
    sampleActorPose: ({ actorPlan, frame, rig, holder }) =>
      animateActor({ actorPlan, facialTrack: null, frame, fps: 24, rig, holder, groundAt }),
  });
  const fxLeft = createSkidEffects({
    shot: cloneShotWithStops([stopLeft]),
    fps: 24,
    terrainSpec: fixtureScene.terrain,
    sceneData: fixtureScene,
    actors: actorsLeft,
    groundAt,
    sampleActorPose: ({ actorPlan, frame, rig, holder }) =>
      animateActor({ actorPlan, facialTrack: null, frame, fps: 24, rig, holder, groundAt }),
  });

  assert.ok(fxRight && fxLeft, 'both right and left directed stops should activate on fixture path');
  assert.equal(fxRight.stops.length, 1);
  assert.equal(fxRight.stops[0].lead_foot, 'right');
  assert.ok(fxRight.stops[0].length > 0.35, `expected meaningful slip length, got ${fxRight.stops[0].length}`);

  // 1. Before plant_frame: completely inactive
  fxRight.update(103);
  const pre = fxRight.getDebugState()[0];
  assert.equal(pre.scuffVisible, false);
  assert.equal(pre.activeFlecks, 0);
  assert.equal(pre.activePuffs, 0);

  // 2. Mid-skid: scuff partially carved, grit flecks & dust active and physically restrained
  fxRight.update(108);
  const mid = fxRight.getDebugState()[0];
  assert.equal(mid.scuffVisible, true);
  assert.ok(mid.scuffProgress > 0.45 && mid.scuffProgress < 0.55);
  assert.ok(mid.activeFlecks >= 4, `expected active flecks mid-skid, got ${mid.activeFlecks}`);
  assert.ok(mid.activePuffs >= 2, `expected active dust puffs mid-skid, got ${mid.activePuffs}`);

  // Check restrained heights of active flecks & dust (ankle/shin height, never billowing over torso)
  const stopGroupR = fxRight.group.children[0];
  const scuffR = stopGroupR.children.find((c) => c.name.startsWith('SkidScuff_'));
  const gritR = stopGroupR.children.find((c) => c.name.startsWith('SkidGrit_'));
  const dustGroupR = stopGroupR.children.find((c) => c.name.startsWith('SkidDust_'));

  const m4 = new T.Matrix4();
  const pos = new T.Vector3();
  const quat = new T.Quaternion();
  const scl = new T.Vector3();
  for (let i = 0; i < gritR.count; i++) {
    gritR.getMatrixAt(i, m4);
    const col0Len = Math.hypot(m4.elements[0], m4.elements[1], m4.elements[2]);
    if (col0Len > 1e-6) {
      m4.decompose(pos, quat, scl);
      const gy = groundAt(pos.x, pos.z);
      assert.ok(pos.y >= gy - 0.01, `fleck ${i} sank below ground (${pos.y} vs ${gy})`);
      assert.ok(pos.y - gy < 0.65, `fleck ${i} flew too high (${pos.y - gy}u)`);
      assert.ok(Math.max(scl.x, scl.y, scl.z) < 0.12, `fleck ${i} scale too large`);
    }
  }
  for (const puff of dustGroupR.children) {
    if (puff.visible) {
      const gy = groundAt(puff.position.x, puff.position.z);
      assert.ok(puff.position.y - gy < 0.75, `dust puff rose too high (${puff.position.y - gy}u)`);
      assert.ok(puff.material.opacity <= 0.31, `dust opacity too heavy (${puff.material.opacity})`);
    }
  }

  // 3. Full skid at skid_end_frame: verify terrain conformance, upward normals, and lead_foot lateral separation
  fxRight.update(112);
  fxLeft.update(112);
  const scuffL = fxLeft.group.children[0].children.find((c) => c.name.startsWith('SkidScuff_'));

  const posR = scuffR.geometry.attributes.position;
  const normR = scuffR.geometry.attributes.normal;
  let meanZR = 0;
  for (let i = 0; i < posR.count; i++) {
    const vx = posR.getX(i);
    const vy = posR.getY(i);
    const vz = posR.getZ(i);
    const gy = groundAt(vx, vz);
    assert.ok(Number.isFinite(vx) && Number.isFinite(vy) && Number.isFinite(vz));
    assert.ok(vy - gy >= 0.004 && vy - gy <= 0.055, `scuff vertex ${i} lift out of range: ${vy - gy}`);
    assert.ok(normR.getY(i) > 0.5, `scuff normal ${i} must point upward, got ny=${normR.getY(i)}`);
    meanZR += vz;
  }
  meanZR /= posR.count;

  const posL = scuffL.geometry.attributes.position;
  let meanZL = 0;
  for (let i = 0; i < posL.count; i++) meanZL += posL.getZ(i);
  meanZL /= posL.count;

  // Facing east (+X): right foot is south (+Z) and left foot is north (-Z)
  assert.ok(
    meanZR > meanZL + 0.12,
    `expected right lead foot scuff (+Z, ${meanZR.toFixed(3)}) south of left lead foot (${meanZL.toFixed(3)})`
  );

  // 4. Long after settle: flecks & dust fully cleared, scuff scar stays imprinted on earth
  fxRight.update(170);
  const late = fxRight.getDebugState()[0];
  assert.equal(late.activeFlecks, 0);
  assert.equal(late.activePuffs, 0);
  assert.equal(late.scuffVisible, true);
  assert.equal(late.scuffProgress, 1);

  fxRight.dispose();
  fxLeft.dispose();
});

test('strictly deterministic and frame-independent across reverse seeks and parallel workers', () => {
  const groundAt = (x, z) => evaluateTerrainHeight(fixtureScene.terrain, x, z);
  const shot = cloneShotWithStops([
    { plant_frame: 104, skid_end_frame: 112, catch_frame: 116, settle_frame: 122, lead_foot: 'right', intensity: 0.85 },
  ]);

  const makeWorker = () => {
    const actors = makeRigActorMap();
    return createSkidEffects({
      shot,
      fps: 24,
      terrainSpec: fixtureScene.terrain,
      sceneData: fixtureScene,
      actors,
      groundAt,
      sampleActorPose: ({ actorPlan, frame, rig, holder }) =>
        animateActor({ actorPlan, facialTrack: null, frame, fps: 24, rig, holder, groundAt }),
    });
  };

  const workerForward = makeWorker();
  const workerReverse = makeWorker();
  const checkFrames = [103, 105, 108, 112, 117, 126, 170];
  const forwardSnaps = new Map();

  for (let f = 0; f <= 175; f++) {
    workerForward.update(f);
    if (checkFrames.includes(f)) forwardSnaps.set(f, snapshotStopVisuals(workerForward));
  }

  // Arbitrary + reverse seek sequence on independent worker
  const seekOrder = [170, 112, 105, 126, 103, 117, 108, 112, 103, 108, 170];
  for (const f of seekOrder) {
    workerReverse.update(f);
    if (forwardSnaps.has(f)) {
      assert.deepEqual(
        snapshotStopVisuals(workerReverse),
        forwardSnaps.get(f),
        `frame ${f} diverged under arbitrary/reverse seek`
      );
    }
  }

  workerForward.dispose();
  workerReverse.dispose();
});

test('scene lighting/material matching, organic non-ring dust texture, bounded cost, and clean disposal', () => {
  const groundAtNight = (x, z) => evaluateTerrainHeight(fixtureScene.terrain, x, z);
  const daylightTerrain = {
    ...NIGHT_CLIFF_TERRAIN,
    seed: 99,
    biome: {
      flat_color: '#8f9b5e',
      path_color: '#c9a675',
      slope_color: '#8a7e6b',
      cliff_color: '#7a7268',
      low_color: '#5a6244',
      high_color: '#d8ccb6',
      slope_threshold: 0.5,
      low_elevation: -4,
      high_elevation: 4,
    },
    atmosphere: {
      sky_top_hex: '#3b7dd8',
      sky_horizon_hex: '#c4def5',
      fog_hex: '#c4def5',
      fog_density: 0.008,
      moon_direction: [0.4, 0.7, 0.5],
      moon_color_hex: '#fff4dc',
      moon_intensity: 1.9,
      rim_color_hex: '#ffe6b8',
      star_density: 0,
    },
  };

  const nightSuit = evaluateTerrainSuitability(fixtureScene.terrain, 7.2, 0.14, fixtureScene);
  const daySuit = evaluateTerrainSuitability(daylightTerrain, 0.0, 0.0, null);
  assert.equal(nightSuit.isDarkScene, true);
  assert.equal(daySuit.isDarkScene, false);
  // Warm sandy daylight dust should differ distinctly from cool night coastal dust
  assert.ok(
    Math.hypot(
      daySuit.dustRgb[0] - nightSuit.dustRgb[0],
      daySuit.dustRgb[1] - nightSuit.dustRgb[1],
      daySuit.dustRgb[2] - nightSuit.dustRgb[2]
    ) > 0.18
  );

  // Stress bounded cost: 20 stops requested -> strictly capped at MAX_STOPS
  const manyStops = Array.from({ length: 20 }, (_, idx) => ({
    plant_frame: 104,
    skid_end_frame: 112,
    catch_frame: 116,
    settle_frame: 122,
    lead_foot: idx % 2 === 0 ? 'right' : 'left',
    intensity: 1.0,
  }));
  const fx = createSkidEffects({
    shot: cloneShotWithStops(manyStops),
    fps: 24,
    terrainSpec: fixtureScene.terrain,
    sceneData: fixtureScene,
    groundAt: groundAtNight,
  });
  assert.ok(fx);
  assert.equal(fx.stops.length, SKID_EFFECT_LIMITS.MAX_STOPS);

  // Verify scene-lit materials and organic solid-core (non-ring) wispy dust DataTexture
  const stopGroup = fx.group.children[0];
  const scuff = stopGroup.children.find((c) => c.name.startsWith('SkidScuff_'));
  const grit = stopGroup.children.find((c) => c.name.startsWith('SkidGrit_'));
  const dustGroup = stopGroup.children.find((c) => c.name.startsWith('SkidDust_'));
  assert.equal(scuff.material.isMeshStandardMaterial, true);
  assert.equal(grit.material.isMeshStandardMaterial, true);
  assert.equal(dustGroup.children[0].material.isMeshStandardMaterial, true);

  const dustTex = dustGroup.children[0].material.map;
  assert.ok(dustTex && dustTex.image && dustTex.image.data);
  const { width, height, data } = dustTex.image;
  const alphaAt = (x, y) => data[(y * width + x) * 4 + 3];
  const centerAlpha = alphaAt(width >> 1, height >> 1);
  const midRingAlpha = alphaAt(Math.round(width * 0.78), height >> 1);
  const borderAlpha = alphaAt(0, height >> 1);
  assert.equal(borderAlpha, 0, 'dust texture border must be zero alpha (no hard quad edges)');
  assert.ok(centerAlpha > midRingAlpha, `dust texture must be soft filled wisp, not a hollow smoke ring (center=${centerAlpha}, ring=${midRingAlpha})`);

  // Track GPU disposals cleanly
  const geometries = new Set();
  const materials = new Set();
  const textures = new Set();
  fx.group.traverse((obj) => {
    if (obj.geometry) geometries.add(obj.geometry);
    if (obj.material) {
      materials.add(obj.material);
      if (obj.material.map) textures.add(obj.material.map);
      if (obj.material.alphaMap) textures.add(obj.material.alphaMap);
    }
  });
  const disposed = { geo: 0, mat: 0, tex: 0 };
  for (const g of geometries) {
    const orig = g.dispose.bind(g);
    g.dispose = () => { disposed.geo++; orig(); };
  }
  for (const m of materials) {
    const orig = m.dispose.bind(m);
    m.dispose = () => { disposed.mat++; orig(); };
  }
  for (const tx of textures) {
    const orig = tx.dispose.bind(tx);
    tx.dispose = () => { disposed.tex++; orig(); };
  }

  fx.dispose();
  assert.equal(disposed.geo, geometries.size);
  assert.equal(disposed.mat, materials.size);
  assert.equal(disposed.tex, textures.size);
  assert.equal(fx.group.children.length, 0);

  // Idempotent second dispose & safe post-dispose update
  fx.dispose();
  assert.equal(disposed.geo, geometries.size);
  fx.update(108);
});

test('stage3d.mjs cleanly integrates createSkidEffects, update, and disposal', () => {
  const src = fs.readFileSync(path.join(__dirname, 'stage3d.mjs'), 'utf8');
  assert.match(src, /import\s*\{\s*createSkidEffects\s*\}\s*from\s*'\.\/skid-effects\.mjs'/);
  assert.match(src, /this\.disposeSkidEffects\(\)/);
  assert.match(src, /this\.skidEffects\s*=\s*createSkidEffects\(/);
  assert.match(src, /if\s*\(this\.skidEffects\)\s*this\.skidEffects\.update\(frame\)/);
});
