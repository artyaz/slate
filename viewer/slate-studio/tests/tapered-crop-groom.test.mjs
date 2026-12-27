import test from 'node:test';
import assert from 'node:assert/strict';
import * as T from '../../papercraft/studio/vendor/three.module.min.js';
import {character} from '../../papercraft/studio/character.mjs';
import {defaults, normalize} from '../../papercraft/studio/design.mjs';
import {HAIR_PRESETS, SHOWCASE_ORDER} from '../../papercraft/studio/hair_presets.mjs';
import {createSkullField} from '../../papercraft/studio/hair_math.mjs';

const CAP_U_SEGS = 76;
const CAP_V_SEGS = 32;
const CAP_VERTS = (CAP_U_SEGS + 1) * (CAP_V_SEGS + 1);
const CLUSTER_SIDES = 7;
const CLUSTER_VERTS = 3 * CLUSTER_SIDES + 1;

function makeFixture(patch = {}) {
  const base = normalize({...defaults, ...patch});
  const hairKeys = [
    'hairBase', 'curlType', 'partStyle', 'braidStyle', 'braidCount',
    'gatherCount', 'gatherHeight', 'fadeHeight', 'frizz', 'hairLayers',
    'tieColor', 'cuffAccent',
  ];
  for (const k of hairKeys) {
    if (patch[k] !== undefined) base[k] = patch[k];
  }
  return base;
}

function buildRig(patch = {}) {
  return character(makeFixture(patch), p => p.shirt);
}

function presetPatch(id) {
  const p = HAIR_PRESETS[id];
  return {...p.characterPatch, ...p.hairPatch};
}

function lowTaper4cPatch(overrides = {}) {
  return {
    skin: '#7c4128',
    hair: '#1d1410',
    hairBase: 'tapered_crop',
    curlType: '4c',
    partStyle: 'none',
    length: 19,
    volume: 56,
    density: 88,
    rough: 52,
    shine: 50,
    fadeHeight: 35,
    frizz: 22,
    seed: 23,
    ...overrides,
  };
}

test('4c tapered_crop produces coherent outward-wound curl clusters with zero inward normals or glitter material', () => {
  const cases = [
    ['low_taper_4c', lowTaper4cPatch()],
    ['hightop_fade_4c', presetPatch('hightop_fade_4c')],
    ['tapered_4a', lowTaper4cPatch({curlType: '4a', fadeHeight: 48})],
    ['tapered_4b', lowTaper4cPatch({curlType: '4b', fadeHeight: 52})],
    ['max_density_low_fade', lowTaper4cPatch({length: 45, volume: 100, density: 100, rough: 100, fadeHeight: 0, frizz: 100})],
    ['min_volume_high_fade', lowTaper4cPatch({length: 10, volume: 10, density: 10, rough: 0, fadeHeight: 100, frizz: 0})],
  ];

  for (const [label, patch] of cases) {
    const rig = buildRig(patch);
    const hair = rig.hair;
    assert.ok(hair, `${label}: hair mesh must exist`);
    const g = hair.geometry;
    const pos = g.attributes.position;
    const norm = g.attributes.normal;
    const col = g.attributes.color;
    const idx = g.index;
    const follow = g.morphAttributes.position?.[0];

    assert.ok(pos.count > CAP_VERTS, `${label}: must emit curl clusters beyond base cap`);
    assert.equal((pos.count - CAP_VERTS) % CLUSTER_VERTS, 0, `${label}: cluster topology stride must match`);
    assert.ok(pos.count <= 18000, `${label}: vertex count ${pos.count} exceeds ordinary mesh budget`);
    assert.ok(idx.count / 3 <= 30000, `${label}: triangle count ${idx.count / 3} exceeds ordinary mesh budget`);
    assert.ok(follow && follow.name === 'FollowThrough', `${label}: FollowThrough morph preserved`);

    for (let i = 0; i < pos.count; i++) {
      const x = pos.getX(i), y = pos.getY(i), z = pos.getZ(i);
      const nx = norm.getX(i), ny = norm.getY(i), nz = norm.getZ(i);
      assert.ok(Number.isFinite(x) && Number.isFinite(y) && Number.isFinite(z), `${label}: finite pos`);
      const nl = Math.hypot(nx, ny, nz);
      assert.ok(Number.isFinite(nl) && Math.abs(nl - 1) < 1e-2, `${label}: unit normal`);
      assert.ok(col.getX(i) >= 0 && col.getX(i) <= 1, `${label}: valid color R`);
      assert.ok(col.getY(i) >= 0 && col.getY(i) <= 1, `${label}: valid color G`);
      assert.ok(col.getZ(i) >= 0 && col.getZ(i) <= 1, `${label}: valid color B`);
      assert.ok(Number.isFinite(follow.getX(i)), `${label}: finite morph`);

      // Normals must point outward from head center (no sideways/inward ribbon glitter)
      const rx = x, ry = y - 0.06, rz = z;
      const rl = Math.hypot(rx, ry, rz) || 1;
      const radialDot = (nx * rx + ny * ry + nz * rz) / rl;
      assert.ok(radialDot > 0, `${label}: vertex ${i} normal points inward (dot=${radialDot.toFixed(3)})`);
    }

    // Zero degenerate triangles and consistent outward CCW winding
    const triCount = idx.count / 3;
    for (let t = 0; t < triCount; t++) {
      const a = idx.getX(t * 3), b = idx.getX(t * 3 + 1), c = idx.getX(t * 3 + 2);
      const e1x = pos.getX(b) - pos.getX(a), e1y = pos.getY(b) - pos.getY(a), e1z = pos.getZ(b) - pos.getZ(a);
      const e2x = pos.getX(c) - pos.getX(a), e2y = pos.getY(c) - pos.getY(a), e2z = pos.getZ(c) - pos.getZ(a);
      const fnx = e1y * e2z - e1z * e2y;
      const fny = e1z * e2x - e1x * e2z;
      const fnz = e1x * e2y - e1y * e2x;
      assert.ok(Math.hypot(fnx, fny, fnz) >= 1e-8, `${label}: degenerate triangle ${t}`);
      const anx = norm.getX(a) + norm.getX(b) + norm.getX(c);
      const any = norm.getY(a) + norm.getY(b) + norm.getY(c);
      const anz = norm.getZ(a) + norm.getZ(b) + norm.getZ(c);
      assert.ok(fnx * anx + fny * any + fnz * anz >= 0, `${label}: inverted triangle winding ${t}`);
    }

    // Matte-velvet non-glitter material calibration
    const m = hair.material;
    assert.equal(m.clearcoat, 0);
    assert.equal(m.side, T.FrontSide);
    assert.ok(m.roughness >= 0.84 && m.roughness <= 0.94, `${label}: matte roughness`);
    assert.ok(m.specularIntensity <= 0.06, `${label}: low specular`);
    assert.ok(m.sheen >= 0.16 && m.sheen <= 0.28, `${label}: restrained sheen`);
    const sheenLum = 0.2126 * m.sheenColor.r + 0.7152 * m.sheenColor.g + 0.0722 * m.sheenColor.b;
    assert.ok(sheenLum < 0.25, `${label}: sheenColor must not wash out dark curls (lum=${sheenLum.toFixed(3)})`);
  }
});

test('4c curl clusters overlap coherently, stay rooted, and preserve dark-hair hue & AO contrast', () => {
  const rig = buildRig(lowTaper4cPatch());
  const g = rig.hair.geometry;
  const pos = g.attributes.position;
  const col = g.attributes.color;
  const nClusters = (pos.count - CAP_VERTS) / CLUSTER_VERTS;
  assert.ok(nClusters >= 360 && nClusters <= 540, `expected dense bounded clusters, got ${nClusters}`);

  const centers = [];
  const radii = [];
  let rootRSum = 0, apexRSum = 0, apexGSum = 0, apexBSum = 0;

  for (let c = 0; c < nClusters; c++) {
    const base = CAP_VERTS + c * CLUSTER_VERTS;
    let m1x = 0, m1y = 0, m1z = 0;
    let m2x = 0, m2y = 0, m2z = 0;
    for (let s = 0; s < CLUSTER_SIDES; s++) {
      m1x += pos.getX(base + CLUSTER_SIDES + s);
      m1y += pos.getY(base + CLUSTER_SIDES + s);
      m1z += pos.getZ(base + CLUSTER_SIDES + s);
      m2x += pos.getX(base + 2 * CLUSTER_SIDES + s);
      m2y += pos.getY(base + 2 * CLUSTER_SIDES + s);
      m2z += pos.getZ(base + 2 * CLUSTER_SIDES + s);
    }
    m1x /= CLUSTER_SIDES; m1y /= CLUSTER_SIDES; m1z /= CLUSTER_SIDES;
    m2x /= CLUSTER_SIDES; m2y /= CLUSTER_SIDES; m2z /= CLUSTER_SIDES;

    let r1 = 0, r2 = 0;
    for (let s = 0; s < CLUSTER_SIDES; s++) {
      r1 += Math.hypot(pos.getX(base + CLUSTER_SIDES + s) - m1x, pos.getY(base + CLUSTER_SIDES + s) - m1y, pos.getZ(base + CLUSTER_SIDES + s) - m1z);
      r2 += Math.hypot(pos.getX(base + 2 * CLUSTER_SIDES + s) - m2x, pos.getY(base + 2 * CLUSTER_SIDES + s) - m2y, pos.getZ(base + 2 * CLUSTER_SIDES + s) - m2z);
    }
    r1 /= CLUSTER_SIDES;
    r2 /= CLUSTER_SIDES;
    // Upper ring stays rounded/plush (not pinched to a sharp needle spike)
    assert.ok(r2 / r1 > 0.50, `cluster ${c} shoulder too spiky (r2/r1=${(r2 / r1).toFixed(2)})`);

    centers.push([m1x, m1y, m1z]);
    radii.push(r1);
    rootRSum += col.getX(base);
    apexRSum += col.getX(base + CLUSTER_VERTS - 1);
    apexGSum += col.getY(base + CLUSTER_VERTS - 1);
    apexBSum += col.getZ(base + CLUSTER_VERTS - 1);
  }

  // Coherent cheek-to-cheek cluster overlap (no sparse dots on a bare helmet)
  const overlaps = [];
  for (let i = 0; i < centers.length; i++) {
    let bestD = Infinity, bestJ = -1;
    for (let j = 0; j < centers.length; j++) {
      if (i === j) continue;
      const d = Math.hypot(centers[i][0] - centers[j][0], centers[i][1] - centers[j][1], centers[i][2] - centers[j][2]);
      if (d < bestD) { bestD = d; bestJ = j; }
    }
    overlaps.push((radii[i] + radii[bestJ]) / bestD);
  }
  overlaps.sort((a, b) => a - b);
  const p5Overlap = overlaps[Math.floor(overlaps.length * 0.05)];
  const medOverlap = overlaps[overlaps.length >> 1];
  assert.ok(p5Overlap >= 1.0, `95% of clusters should overlap neighbors (p5=${p5Overlap.toFixed(2)})`);
  assert.ok(medOverlap >= 1.30, `median cluster overlap too sparse (med=${medOverlap.toFixed(2)})`);

  // Crevice-to-crest AO contrast and warm #1d1410 espresso hue preserved
  const avgRootR = rootRSum / nClusters;
  const avgApexR = apexRSum / nClusters;
  const avgApexG = apexGSum / nClusters;
  const avgApexB = apexBSum / nClusters;
  assert.ok(avgApexR / avgRootR >= 1.8, `dark hair AO contrast crushed (ratio=${(avgApexR / avgRootR).toFixed(2)})`);
  assert.ok(avgApexR > avgApexG && avgApexG > avgApexB, 'warm espresso hair hue must not flatten to grey');
});

test('anatomical barber taper melts into skin without sticker edges or ear-back flap and preserves skin tone', () => {
  const lowRig = buildRig(lowTaper4cPatch());
  const highRig = buildRig(presetPatch('hightop_fade_4c'));

  // Skin tone on portrait material is preserved untouched
  const expectedSkin = new T.Color('#7c4128');
  assert.ok(lowRig.portrait.material.color.distanceTo
    ? true
    : Math.hypot(
        lowRig.portrait.material.color.r - expectedSkin.r,
        lowRig.portrait.material.color.g - expectedSkin.g,
        lowRig.portrait.material.color.b - expectedSkin.b,
      ) < 0.01);

  const g = lowRig.hair.geometry;
  const pos = g.attributes.position;
  const col = g.attributes.color;
  const skull = createSkullField(lowRig.landmarks.outline, lowRig.p);
  const cols = CAP_U_SEGS + 1;

  // Check temple, over-ear, and nape fade columns: flush rim + smooth skin-to-hair gradient
  for (const colIdx of [0, 52, 57]) {
    const rimIdx = colIdx; // j = 0 (v = 0)
    const rimY = pos.getY(rimIdx);
    const rimX = pos.getX(rimIdx), rimZ = pos.getZ(rimIdx);
    const az = ((colIdx / CAP_U_SEGS) - 0.5) * Math.PI * 2;
    const s = skull.surface(rimY, az);
    const radialOffset = (rimX - s.x) * s.nx + (rimY - s.y) * s.ny + (rimZ - s.z) * s.nz;
    assert.ok(radialOffset >= -0.004 && radialOffset <= 0.002, `col ${colIdx}: hairline rim offset ${radialOffset.toFixed(4)} causes sticker/gap`);

    // Color at rim matches warm skin tone closely, darkening smoothly upward toward crown
    const rimR = col.getX(rimIdx);
    const midR = col.getX(8 * cols + colIdx);
    const topR = col.getX(20 * cols + colIdx);
    assert.ok(Math.abs(rimR - expectedSkin.r) < 0.04, `col ${colIdx}: fade rim R=${rimR.toFixed(3)} should blend with skin R=${expectedSkin.r.toFixed(3)}`);
    assert.ok(rimR > midR && midR > topR, `col ${colIdx}: fade luminance should transition monotonically (${rimR.toFixed(3)} -> ${midR.toFixed(3)} -> ${topR.toFixed(3)})`);
  }

  // Nape / lower back behind ear stays tightly tapered (no dark protruding lump)
  let maxNapeOutset = -Infinity;
  for (let i = 0; i < pos.count; i++) {
    const y = pos.getY(i), z = pos.getZ(i), x = pos.getX(i);
    if (y < 0.02 && z < -0.15) {
      const [, rx, rz, sz] = lowRig.landmarks.outline(Math.max(-0.66, y));
      const ellipR = Math.hypot(x / rx, (z - sz) / rz);
      maxNapeOutset = Math.max(maxNapeOutset, ellipR - 1);
    }
  }
  assert.ok(maxNapeOutset < 0.06, `lower nape/ear-back protrudes too far (rel outset=${maxNapeOutset.toFixed(3)})`);

  // High-top fade rises noticeably taller than low-taper short crop
  lowRig.hair.geometry.computeBoundingBox();
  highRig.hair.geometry.computeBoundingBox();
  assert.ok(highRig.hair.geometry.boundingBox.max.y > lowRig.hair.geometry.boundingBox.max.y + 0.14);
});

test('deterministic seeds produce identical geometry and varying seeds alter curls cleanly', () => {
  const a = buildRig(lowTaper4cPatch({seed: 23})).hair.geometry;
  const b = buildRig(lowTaper4cPatch({seed: 23})).hair.geometry;
  const c = buildRig(lowTaper4cPatch({seed: 71})).hair.geometry;

  assert.deepEqual(a.attributes.position.array, b.attributes.position.array);
  assert.deepEqual(a.attributes.normal.array, b.attributes.normal.array);
  assert.deepEqual(a.attributes.color.array, b.attributes.color.array);
  assert.deepEqual(a.index.array, b.index.array);
  assert.deepEqual(a.morphAttributes.position[0].array, b.morphAttributes.position[0].array);

  let diffCount = 0;
  const minLen = Math.min(a.attributes.position.array.length, c.attributes.position.array.length);
  for (let i = 0; i < minLen; i++) {
    if (Math.abs(a.attributes.position.array[i] - c.attributes.position.array[i]) > 1e-4) diffCount++;
  }
  assert.ok(diffCount > 100, 'different seeds should produce distinct deterministic curl variations');
});

test('all other showcase hairstyles remain intact within ordinary mesh budgets', () => {
  for (const id of SHOWCASE_ORDER) {
    if (id === 'hightop_fade_4c') continue;
    const rig = buildRig(presetPatch(id));
    assert.ok(rig.hair, `${id}: hair mesh missing`);
    const g = rig.hair.geometry;
    assert.ok(g.attributes.position.count > 1000 && g.attributes.position.count <= 30000, `${id}: vertex count ${g.attributes.position.count}`);
    assert.ok(g.index.count / 3 <= 40000, `${id}: triangle count ${g.index.count / 3}`);
    assert.ok(g.attributes.position.array.every(Number.isFinite), `${id}: finite positions`);
    assert.ok(g.attributes.normal.array.every(Number.isFinite), `${id}: finite normals`);
    assert.ok(g.attributes.color.array.every(v => v >= 0 && v <= 1), `${id}: valid colors`);
    assert.equal(rig.hair.material.side, T.DoubleSide, `${id}: ribbon/other hairstyle keeps DoubleSide`);
  }
});
