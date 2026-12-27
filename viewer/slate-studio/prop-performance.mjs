// Reusable Slate Prop Performance Engine:
// - prepareProp({ group, object, placement }): local-bounds base seating (prevents GLB float/sink),
//   scale/footprint diagnostics, and asset-justified motivated emission + single local PointLight.
// - animateProp({ group, objectId, placement, choreo, frame, fps, groundAt }): deterministic
//   prop_tracks interpolation (position, shortest-angle rotation, scale), terrain/slope contact
//   grounding, scale-aware light range, and deterministic flame/beacon/steady modulation.

import * as T from '../papercraft/studio/vendor/three.module.min.js';

const DEG = Math.PI / 180;
const REFERENCE_ACTOR_HEIGHT = 3.6;

// Reusable scratch objects to keep per-frame animateProp allocation-free.
const _tmpVec3 = new T.Vector3();
const _identityMat4 = new T.Matrix4();

const STRUCTURAL_TOKENS = new Set([
  'base', 'foot', 'feet', 'cap', 'hood', 'brim', 'roof', 'chimney', 'strut',
  'cage', 'frame', 'handle', 'bail', 'chain', 'ring', 'finial', 'collar',
  'bracket', 'bolt', 'post', 'pole', 'stake', 'timber', 'wood', 'bark',
  'trunk', 'bough', 'limb', 'branch', 'crown', 'root', 'stone', 'rock',
  'plinth', 'spire', 'strata', 'buttress', 'mound', 'soil', 'dirt', 'rope',
  'fray', 'board', 'plank', 'slat', 'stripe', 'badge', 'band',
  'mist', 'fog', 'spray', 'ribbon', 'leaf', 'leaves', 'needle', 'stem',
  'petal', 'pot', 'leg', 'shelf', 'arch', 'mat', 'arm', 'stand', 'holder',
  'mount', 'hook', 'nail', 'rivet', 'screw', 'metal', 'iron', 'brass',
  'bronze', 'steel', 'copper', 'tank', 'fuel', 'reservoir', 'cross', 'swing',
  'socket', 'hinge', 'latch', 'plate', 'trim', 'rim', 'back', 'wall', 'door', 'stick',
]);

const CORE_EMITTER_TOKENS = new Set([
  'flame', 'ember', 'embers', 'fire', 'wick', 'bulb', 'filament', 'neon',
  'led', 'glow', 'glowing', 'luminous', 'incandescent', 'beacon', 'hearth',
]);

const LIGHT_FIXTURE_TOKENS = new Set([
  'lantern', 'lamp', 'torch', 'candle', 'campfire', 'firepit', 'brazier',
  'sconce', 'beacon', 'lighthouse', 'chandelier', 'headlight', 'streetlight',
  'lamppost', 'bonfire', 'hearth', 'fireplace', 'spotlight', 'floodlight',
  'neon', 'glowstick',
]);

const PANE_TOKENS = new Set([
  'glass', 'globe', 'pane', 'panes', 'chamber', 'lens', 'shade', 'body',
  'window', 'diffuser', 'crystal', 'core', 'lamp', 'gem',
]);

const LOCAL_LIGHT_TOKENS = new Set([
  'flame', 'ember', 'embers', 'fire', 'bulb', 'filament', 'lantern', 'lamp',
  'torch', 'candle', 'campfire', 'brazier', 'sconce', 'beacon', 'lighthouse',
  'hearth', 'fireplace', 'neon', 'streetlight', 'lamppost', 'headlight',
  'spotlight', 'floodlight',
]);

function clamp(x, lo, hi) {
  return Math.max(lo, Math.min(hi, x));
}

function finiteOr(v, fallback) {
  return typeof v === 'number' && Number.isFinite(v) ? v : fallback;
}

function sanitizeVec3(arr, fallback = [0, 0, 0]) {
  if (!Array.isArray(arr) || arr.length < 3) return [fallback[0], fallback[1], fallback[2]];
  return [
    finiteOr(arr[0], fallback[0]),
    finiteOr(arr[1], fallback[1]),
    finiteOr(arr[2], fallback[2]),
  ];
}

function sanitizeScaleVec3(arr, fallback = [1, 1, 1]) {
  const s = sanitizeVec3(arr, fallback);
  return [
    Math.max(1e-4, Math.abs(s[0]) < 1e-4 ? fallback[0] : s[0]),
    Math.max(1e-4, Math.abs(s[1]) < 1e-4 ? fallback[1] : s[1]),
    Math.max(1e-4, Math.abs(s[2]) < 1e-4 ? fallback[2] : s[2]),
  ];
}

function lerpNum(a, b, t) {
  return a + (b - a) * t;
}

function lerpAngleDeg(a, b, t) {
  const diff = ((((b - a) % 360) + 540) % 360) - 180;
  return a + diff * t;
}

function applyEasing(raw, easing) {
  const x = clamp(raw, 0, 1);
  if (easing === 'linear') return x;
  if (easing === 'snap') return 1 - (1 - x) ** 3;
  if (easing === 'hold' || easing === 'step') return x < 0.999 ? 0 : 1;
  if (easing === 'ease_in') return x * x;
  if (easing === 'ease_out') return 1 - (1 - x) * (1 - x);
  return x * x * (3 - 2 * x);
}

function hashStringToPhase(str) {
  const s = String(str || 'prop');
  let h = 2166136261 >>> 0;
  for (let i = 0; i < s.length; i++) {
    h ^= s.charCodeAt(i);
    h = Math.imul(h, 16777619) >>> 0;
  }
  return (h / 4294967296) * Math.PI * 2;
}

function tokenizeName(str) {
  if (!str) return [];
  return String(str)
    .replace(/([a-z0-9])([A-Z])/g, '$1 $2')
    .replace(/([A-Z]+)([A-Z][a-z])/g, '$1 $2')
    .toLowerCase()
    .split(/[^a-z0-9]+/)
    .filter(Boolean);
}

function stripFalseLightWords(text) {
  return String(text || '')
    .toLowerCase()
    .replace(
      /\b(moonlit|sunlit|starlit|moonlight|sunlight|starlight|daylight|twilight|highlight|highlights|backlight|rimlight|lightweight|slight|slightly|flight|plight|blight|delight|non-?emissive|unlit|extinguished)\b/g,
      ' '
    );
}

function isExplicitlyUnlit(text, placement) {
  if (placement?.lit === false || placement?.emissive === false) return true;
  const raw = String(text || '').toLowerCase();
  if (!/\b(unlit|extinguished|switched\s+off|turned\s+off|powered\s+off|burnt\s+out|dead\s+bulb)\b/.test(raw)) {
    return false;
  }
  // If the text explicitly contrasts unlit with a lit/glowing active state, allow the lit state.
  const stripped = stripFalseLightWords(raw);
  return !/\b(glowing|luminous|incandescent|flicker|flame\s+core)\b/.test(stripped);
}

function parseSpecSafe(object) {
  if (!object) return null;
  if (object.spec && typeof object.spec === 'object') return object.spec;
  if (typeof object.spec_json === 'string' && object.spec_json.trim()) {
    try {
      return JSON.parse(object.spec_json);
    } catch {
      return null;
    }
  }
  return null;
}

function parseHexColor(hex) {
  if (typeof hex !== 'string') return null;
  const clean = hex.trim();
  if (!/^#[0-9a-fA-F]{6}$/.test(clean)) return null;
  return new T.Color(clean);
}

function inferEmissiveColor(text, tier) {
  const s = String(text || '').toLowerCase();
  if (/\b(cyan|teal|ice|frost|cerulean|aqua|blue)\b/.test(s)) return new T.Color('#6bd6ff');
  if (/\b(emerald|green|lime|jade|mint)\b/.test(s)) return new T.Color('#66e68a');
  if (/\b(crimson|ruby|scarlet|alarm|red)\b/.test(s)) return new T.Color('#ff5a45');
  if (/\b(magenta|violet|purple|pink|ultraviolet)\b/.test(s)) return new T.Color('#e06bff');
  if (/\b(cool\s+white|fluorescent|daylight|white\s+led|white\s+bulb)\b/.test(s)) {
    return new T.Color('#e6f0ff');
  }
  return tier === 'core' ? new T.Color('#ffdd8a') : new T.Color('#ffa83a');
}

function isNonBlackColor(color) {
  return Boolean(color && (color.r + color.g + color.b) > 0.05);
}

/**
 * Compute exact geometry bounds in `group`'s local coordinate space without
 * depending on `group.position`, `group.rotation`, `group.scale`, or parent transforms.
 */
function computeLocalMetrics(group) {
  const box = new T.Box3();
  const basePoints = [];
  let meshCount = 0;

  function visit(node, parentMat) {
    node.updateMatrix();
    const localMat = new T.Matrix4().multiplyMatrices(parentMat, node.matrix);
    if (node.isMesh && node.geometry) {
      meshCount++;
      const geo = node.geometry;
      const posAttr = geo.attributes?.position;
      if (posAttr && posAttr.count > 0 && posAttr.count <= 8192) {
        const v = _tmpVec3;
        for (let i = 0; i < posAttr.count; i++) {
          v.fromBufferAttribute(posAttr, i).applyMatrix4(localMat);
          box.expandByPoint(v);
        }
      } else {
        if (!geo.boundingBox) geo.computeBoundingBox();
        if (geo.boundingBox && !geo.boundingBox.isEmpty()) {
          const b = geo.boundingBox;
          const xs = [b.min.x, b.max.x];
          const ys = [b.min.y, b.max.y];
          const zs = [b.min.z, b.max.z];
          for (const x of xs) {
            for (const y of ys) {
              for (const z of zs) {
                _tmpVec3.set(x, y, z).applyMatrix4(localMat);
                box.expandByPoint(_tmpVec3);
              }
            }
          }
        }
      }
    }
    for (const child of node.children || []) {
      visit(child, localMat);
    }
  }

  for (const child of group.children || []) {
    visit(child, _identityMat4);
  }

  if (box.isEmpty()) {
    return {
      meshCount: 0,
      localBox: new T.Box3(new T.Vector3(0, 0, 0), new T.Vector3(0, 0, 0)),
      localSize: [0, 0, 0],
      localCenter: [0, 0, 0],
      localMinY: 0,
      localMaxY: 0,
      localHeight: 0,
      footprintRadius: 0.15,
    };
  }

  const size = box.getSize(new T.Vector3());
  const center = box.getCenter(new T.Vector3());
  const localHeight = Math.max(1e-4, size.y);
  const baseBandTop = box.min.y + Math.max(0.12, localHeight * 0.18);

  // Measure horizontal footprint near the resting base (ignores wide overhanging canopies).
  function collectBaseRadius(node, parentMat) {
    const localMat = new T.Matrix4().multiplyMatrices(parentMat, node.matrix);
    if (node.isMesh && node.geometry) {
      const posAttr = node.geometry.attributes?.position;
      if (posAttr && posAttr.count > 0 && posAttr.count <= 8192) {
        for (let i = 0; i < posAttr.count; i++) {
          _tmpVec3.fromBufferAttribute(posAttr, i).applyMatrix4(localMat);
          if (_tmpVec3.y <= baseBandTop) {
            basePoints.push(Math.hypot(_tmpVec3.x - center.x, _tmpVec3.z - center.z));
          }
        }
      }
    }
    for (const child of node.children || []) {
      collectBaseRadius(child, localMat);
    }
  }
  for (const child of group.children || []) {
    collectBaseRadius(child, _identityMat4);
  }

  let footprintRadius = 0.5 * Math.hypot(size.x, size.z);
  if (basePoints.length > 0) {
    let maxBaseR = 0;
    for (let i = 0; i < basePoints.length; i++) {
      if (basePoints[i] > maxBaseR) maxBaseR = basePoints[i];
    }
    if (maxBaseR > 1e-3) footprintRadius = maxBaseR;
  }

  return {
    meshCount,
    localBox: box,
    localSize: [size.x, size.y, size.z],
    localCenter: [center.x, center.y, center.z],
    localMinY: box.min.y,
    localMaxY: box.max.y,
    localHeight,
    footprintRadius: clamp(footprintRadius, 0.04, 4.0),
  };
}

/**
 * Pure inspection of whether a prop asset justifies motivated emission and/or a local PointLight.
 * Never invents glow on structural wood/rock/foliage/metal/non-luminous props.
 */
export function inspectPropEmission({ group, object = null, placement = null } = {}) {
  if (!group) {
    return {
      justified: false,
      shouldSpawnLight: false,
      lightStyle: 'none',
      emitters: [],
    };
  }

  const spec = parseSpecSafe(object);
  const partMap = new Map();
  if (Array.isArray(spec?.parts)) {
    for (const part of spec.parts) {
      if (!part?.name) continue;
      partMap.set(part.name, {
        part,
        paletteEntry: part.uv_island ? spec.palette?.[part.uv_island] || null : null,
      });
    }
  }

  const assetTitleText = [object?.id, object?.title, spec?.title].filter(Boolean).join(' ');
  const assetContextText = [
    assetTitleText,
    object?.description,
    spec?.style,
    spec?.design?.focal,
    spec?.design?.silhouette,
  ]
    .filter(Boolean)
    .join(' ');

  if (isExplicitlyUnlit(assetContextText, placement)) {
    return {
      justified: false,
      shouldSpawnLight: false,
      lightStyle: 'none',
      emitters: [],
    };
  }

  const titleTokens = tokenizeName(assetTitleText);
  const contextTokens = tokenizeName(stripFalseLightWords(assetContextText));
  const isLightFixtureAsset = titleTokens.some((tok) => LIGHT_FIXTURE_TOKENS.has(tok));
  const hasLightFixtureContext =
    isLightFixtureAsset || contextTokens.some((tok) => LIGHT_FIXTURE_TOKENS.has(tok));

  const candidates = [];
  group.traverse((node) => {
    if (!node.isMesh || !node.material) return;
    const meshTokens = tokenizeName(node.name);
    const partInfo = partMap.get(node.name) || null;
    const hasCoreToken = meshTokens.some((tok) => CORE_EMITTER_TOKENS.has(tok));
    const hasStructuralToken = meshTokens.some((tok) => STRUCTURAL_TOKENS.has(tok));
    const hasPaneToken = meshTokens.some((tok) => PANE_TOKENS.has(tok));
    const hasLanternToken = meshTokens.includes('lantern') || meshTokens.includes('lamp');

    // Criterion 1: Existing non-black glTF emissive material on the mesh itself.
    const mats = Array.isArray(node.material) ? node.material : [node.material];
    const existingEmissiveMat = mats.find(
      (m) => m && ((isNonBlackColor(m.emissive) && (m.emissiveIntensity ?? 1) > 0.05) || m.emissiveMap)
    );
    if (existingEmissiveMat) {
      const color = isNonBlackColor(existingEmissiveMat.emissive)
        ? existingEmissiveMat.emissive.clone()
        : inferEmissiveColor(node.name + ' ' + assetContextText, 'core');
      candidates.push({
        mesh: node,
        tier: 'core',
        color,
        reason: 'gltf_emissive',
        isGlassHousing: false,
        motivatesLocalLight: hasLightFixtureContext || hasCoreToken || meshTokens.some((t) => LOCAL_LIGHT_TOKENS.has(t)),
      });
      return;
    }

    // Criterion 2: Explicit Papercraft spec part / palette luminous paint description.
    if (partInfo && (!hasStructuralToken || hasCoreToken)) {
      const rawPartText = [
        partInfo.part.name,
        partInfo.part.role,
        partInfo.part.uv_island,
        partInfo.part.paint,
        partInfo.paletteEntry?.paint,
      ]
        .filter(Boolean)
        .join(' ');
      if (!isExplicitlyUnlit(rawPartText, null)) {
        const cleanedPartText = stripFalseLightWords(rawPartText);
        if (/\b(glow|glowing|luminous|incandescent|emissive|flame|fire|ember|wick|bulb|filament|neon|led|radiant|lit|beacon)\b/i.test(cleanedPartText)) {
          const isCore =
            hasCoreToken ||
            /\b(flame|ember|fire|wick|bulb|filament|core|neon|led)\b/i.test(cleanedPartText);
          const color =
            parseHexColor(partInfo.paletteEntry?.color) ||
            inferEmissiveColor(rawPartText + ' ' + assetContextText, isCore ? 'core' : 'pane');
          const partTokens = tokenizeName(rawPartText);
          const motivatesLocalLight =
            hasLightFixtureContext ||
            partTokens.some((t) => LOCAL_LIGHT_TOKENS.has(t));
          candidates.push({
            mesh: node,
            tier: isCore ? 'core' : 'pane',
            color,
            reason: 'spec_luminous_part',
            isGlassHousing: meshTokens.some((t) => t === 'glass' || t === 'globe' || t === 'chamber'),
            motivatesLocalLight,
          });
          return;
        }
      }
    }

    // Criterion 3: Intrinsic self-luminous mesh name (works even without spec_json).
    if (hasCoreToken && !hasStructuralToken) {
      const color =
        parseHexColor(partInfo?.paletteEntry?.color) ||
        inferEmissiveColor(node.name + ' ' + assetContextText, 'core');
      candidates.push({
        mesh: node,
        tier: 'core',
        color,
        reason: 'mesh_core_name',
        isGlassHousing: false,
        motivatesLocalLight: meshTokens.some((t) => LOCAL_LIGHT_TOKENS.has(t)) || hasLightFixtureContext,
      });
      return;
    }

    // Criterion 4: Light-fixture glass/globe/pane/body mesh (never plain bottles or non-fixtures).
    if (!hasStructuralToken && hasPaneToken) {
      const compoundLanternBody =
        hasLanternToken &&
        meshTokens.some((t) =>
          t === 'body' || t === 'glass' || t === 'globe' || t === 'pane' || t === 'chamber' || t === 'lens' || t === 'shade'
        );
      if (isLightFixtureAsset || compoundLanternBody) {
        const color =
          parseHexColor(partInfo?.paletteEntry?.color) ||
          inferEmissiveColor(node.name + ' ' + assetContextText, 'pane');
        candidates.push({
          mesh: node,
          tier: 'pane',
          color,
          reason: compoundLanternBody ? 'compound_fixture_pane' : 'fixture_pane',
          isGlassHousing: meshTokens.some((t) => t === 'glass' || t === 'globe' || t === 'chamber'),
          motivatesLocalLight: true,
        });
      }
    }
  });

  if (candidates.length === 0) {
    return {
      justified: false,
      shouldSpawnLight: false,
      lightStyle: 'none',
      emitters: [],
    };
  }

  const combinedLuminousText = [
    assetContextText,
    ...candidates.map((c) => c.mesh.name),
  ].join(' ');
  const cleanedCombined = stripFalseLightWords(combinedLuminousText);

  let lightStyle = 'steady';
  if (/\b(flame|fire|ember|wick|candle|torch|campfire|hearth|fireplace|lantern|brazier|flicker)\b/i.test(cleanedCombined)) {
    lightStyle = 'flame';
  } else if (/\b(beacon|lighthouse|alarm|strobe|signal)\b/i.test(cleanedCombined)) {
    lightStyle = 'beacon';
  }

  const shouldSpawnLight =
    placement?.local_light !== false &&
    (isLightFixtureAsset ||
      lightStyle === 'flame' ||
      lightStyle === 'beacon' ||
      candidates.some((c) => c.motivatesLocalLight));

  return {
    justified: true,
    shouldSpawnLight,
    lightStyle,
    emitters: candidates,
  };
}

function computeLightParams(worldHeight, lightStyle) {
  const h = Math.max(0.15, finiteOr(worldHeight, 0.5));
  if (lightStyle === 'beacon') {
    return {
      baseIntensity: clamp(2.4 + h * 0.7, 2.5, 5.2),
      distance: clamp(Math.max(7.0, h * 10.0), 6.5, 18.0),
    };
  }
  if (lightStyle === 'flame') {
    return {
      baseIntensity: clamp(1.9 + h * 0.65, 2.0, 4.2),
      distance: clamp(Math.max(5.5, h * 8.5), 5.0, 14.0),
    };
  }
  return {
    baseIntensity: clamp(1.4 + h * 0.5, 1.5, 3.6),
    distance: clamp(Math.max(4.5, h * 7.5), 4.0, 12.0),
  };
}

/**
 * Prepare a loaded prop GLB group (called once at GLB load after mesh traversal).
 * - Measures local geometry bounds & base footprint independent of group's world transform.
 * - Seats the prop's resting bottom cleanly at local y = 0 (fixing floating/sinking GLBs)
 *   via a neutral `__PropSeat` child group that preserves AnimationMixer bindings and scales cleanly.
 * - Applies motivated emission and at most one non-shadow-casting local PointLight ONLY where
 *   justified by the asset's meshes/spec/metadata (cloning shared materials only on glowing parts).
 * Idempotent: safe if called more than once on the same group.
 */
export function prepareProp({ group, object = null, placement = null } = {}) {
  if (!group) return null;
  if (group.userData?.propPerformance?.prepared) {
    return group.userData.propPerformance;
  }

  const objectId = object?.id || placement?.object_id || group.name?.replace(/^Prop_/, '') || 'prop';
  const metrics = computeLocalMetrics(group);

  // Seat GLB local resting bottom cleanly to local y = 0 so it never floats or sinks
  // regardless of placement scale, terrain height, prop_tracks, or hand/place interactions.
  let seatOffsetY = 0;
  let seatGroup = null;
  const preserveOrigin = placement?.preserve_origin === true;
  if (!preserveOrigin && metrics.meshCount > 0 && Math.abs(metrics.localMinY) > 1e-4) {
    seatOffsetY = -metrics.localMinY;
    seatGroup = new T.Group();
    seatGroup.name = '__PropSeat';
    seatGroup.position.y = seatOffsetY;
    const existingChildren = [...group.children];
    for (const child of existingChildren) {
      seatGroup.add(child);
    }
    group.add(seatGroup);
  }

  // Optional explicit target_height support (preserves placement.scale untouched when omitted).
  let fitScale = 1;
  if (
    typeof placement?.target_height === 'number' &&
    Number.isFinite(placement.target_height) &&
    placement.target_height > 0 &&
    metrics.localHeight > 1e-4
  ) {
    fitScale = placement.target_height / metrics.localHeight;
    if (!seatGroup) {
      seatGroup = new T.Group();
      seatGroup.name = '__PropSeat';
      const existingChildren = [...group.children];
      for (const child of existingChildren) {
        seatGroup.add(child);
      }
      group.add(seatGroup);
    }
    seatGroup.scale.setScalar(fitScale);
    seatGroup.position.y = seatOffsetY * fitScale;
  }

  const effectiveLocalHeight = metrics.localHeight * fitScale;
  const effectiveFootprintRadius = metrics.footprintRadius * fitScale;
  const initialScale = sanitizeScaleVec3(placement?.scale, [
    group.scale?.x || 1,
    group.scale?.y || 1,
    group.scale?.z || 1,
  ]);
  const worldHeight = effectiveLocalHeight * initialScale[1];

  // Motivated emission & local light (strictly justified by asset).
  const inspection = inspectPropEmission({ group, object, placement });
  const emitterRecords = [];
  let localLight = null;

  if (inspection.justified) {
    const hasCore = inspection.emitters.some((e) => e.tier === 'core');

    for (const em of inspection.emitters) {
      const mesh = em.mesh;
      const isArray = Array.isArray(mesh.material);
      const origMats = isArray ? mesh.material : [mesh.material];
      const clonedMats = origMats.map((m) => (m && typeof m.clone === 'function' ? m.clone() : m));
      mesh.material = isArray ? clonedMats : clonedMats[0];
      mesh.castShadow = false;

      const baseEmissiveIntensity =
        em.tier === 'core' ? 1.65 : hasCore ? 1.05 : 1.25;

      for (const mat of clonedMats) {
        if (!mat || !mat.emissive) continue;
        mat.emissive.copy(em.color);
        mat.emissiveIntensity = baseEmissiveIntensity;
        if (typeof mat.roughness === 'number') {
          mat.roughness = Math.min(mat.roughness, em.tier === 'core' ? 0.4 : 0.55);
        }
        // When an opaque paper glass chamber encloses an inner flame core, give it subtle
        // translucency so both the glowing glass and bright inner flame read cleanly.
        if (em.tier === 'pane' && hasCore && em.isGlassHousing) {
          mat.transparent = true;
          mat.opacity = 0.78;
        }
        mat.needsUpdate = true;
        emitterRecords.push({
          meshName: mesh.name,
          tier: em.tier,
          material: mat,
          baseEmissiveIntensity,
        });
      }
    }

    if (inspection.shouldSpawnLight) {
      const anchor =
        inspection.emitters.find((e) => e.tier === 'core') || inspection.emitters[0];
      const anchorMesh = anchor.mesh;
      const lightColor =
        inspection.emitters.find((e) => e.tier === 'pane')?.color || anchor.color;
      const { baseIntensity, distance } = computeLightParams(worldHeight, inspection.lightStyle);

      localLight = new T.PointLight(lightColor, baseIntensity, distance, 2);
      localLight.name = '__PropLocalLight';
      localLight.castShadow = false;

      // Center light inside the luminous mesh's local geometry bounding box.
      if (anchorMesh.geometry) {
        if (!anchorMesh.geometry.boundingBox) anchorMesh.geometry.computeBoundingBox();
        if (anchorMesh.geometry.boundingBox && !anchorMesh.geometry.boundingBox.isEmpty()) {
          anchorMesh.geometry.boundingBox.getCenter(_tmpVec3);
          localLight.position.copy(_tmpVec3);
        }
      }
      anchorMesh.add(localLight);
    }
  }

  const state = {
    prepared: true,
    objectId,
    phase: hashStringToPhase(objectId),
    localMinY: metrics.localMinY,
    localMaxY: metrics.localMaxY,
    localHeight: effectiveLocalHeight,
    localSize: [
      metrics.localSize[0] * fitScale,
      metrics.localSize[1] * fitScale,
      metrics.localSize[2] * fitScale,
    ],
    seatOffsetY: seatOffsetY * fitScale,
    fitScale,
    footprintRadius: effectiveFootprintRadius,
    worldHeight,
    characterScaleRatio: worldHeight / REFERENCE_ACTOR_HEIGHT,
    isTinyRelativeToActor: metrics.meshCount > 0 && worldHeight > 0 && worldHeight < 0.45,
    emission: {
      enabled: inspection.justified,
      lightStyle: inspection.lightStyle,
      emitters: emitterRecords,
      light: localLight,
      hasLocalLight: Boolean(localLight),
    },
  };

  group.userData = group.userData || {};
  group.userData.propPerformance = state;
  return state;
}

function getSortedKeyframes(keyframes) {
  if (!Array.isArray(keyframes) || keyframes.length === 0) return [];
  let sorted = true;
  for (let i = 1; i < keyframes.length; i++) {
    if (keyframes[i].frame < keyframes[i - 1].frame) {
      sorted = false;
      break;
    }
  }
  return sorted ? keyframes : [...keyframes].sort((a, b) => a.frame - b.frame);
}

/**
 * Pure deterministic evaluator for one `PropMotionTrack` at `frame`.
 * Interpolates position, shortest-angle Euler rotation_deg, and positive scale.
 */
export function evaluatePropTrack(track, frame, fallback = null) {
  const fbPos = sanitizeVec3(fallback?.position, [0, 0, 0]);
  const fbRot = sanitizeVec3(fallback?.rotation_deg, [0, 0, 0]);
  const fbScale = sanitizeScaleVec3(fallback?.scale, [1, 1, 1]);

  const kfs = getSortedKeyframes(track?.keyframes);
  if (kfs.length === 0) {
    return { position: fbPos, rotation_deg: fbRot, scale: fbScale };
  }

  const first = kfs[0];
  if (frame <= first.frame) {
    return {
      position: sanitizeVec3(first.position, fbPos),
      rotation_deg: sanitizeVec3(first.rotation_deg, fbRot),
      scale: sanitizeScaleVec3(first.scale, fbScale),
    };
  }

  const last = kfs[kfs.length - 1];
  if (frame >= last.frame) {
    return {
      position: sanitizeVec3(last.position, fbPos),
      rotation_deg: sanitizeVec3(last.rotation_deg, fbRot),
      scale: sanitizeScaleVec3(last.scale, fbScale),
    };
  }

  let idx = 0;
  while (idx + 1 < kfs.length && frame > kfs[idx + 1].frame) idx++;
  const a = kfs[idx];
  const b = kfs[idx + 1];

  const posA = sanitizeVec3(a.position, fbPos);
  const posB = sanitizeVec3(b.position, fbPos);
  const rotA = sanitizeVec3(a.rotation_deg, fbRot);
  const rotB = sanitizeVec3(b.rotation_deg, fbRot);
  const sclA = sanitizeScaleVec3(a.scale, fbScale);
  const sclB = sanitizeScaleVec3(b.scale, fbScale);

  const span = b.frame - a.frame;
  if (span <= 0) {
    return { position: posB, rotation_deg: rotB, scale: sclB };
  }

  const raw = clamp((frame - a.frame) / span, 0, 1);
  const t = applyEasing(raw, a.easing || 'ease_in_out');

  return {
    position: [
      lerpNum(posA[0], posB[0], t),
      lerpNum(posA[1], posB[1], t),
      lerpNum(posA[2], posB[2], t),
    ],
    rotation_deg: [
      lerpAngleDeg(rotA[0], rotB[0], t),
      lerpAngleDeg(rotA[1], rotB[1], t),
      lerpAngleDeg(rotA[2], rotB[2], t),
    ],
    scale: [
      lerpNum(sclA[0], sclB[0], t),
      lerpNum(sclA[1], sclB[1], t),
      lerpNum(sclA[2], sclB[2], t),
    ],
  };
}

function evaluateSceneNodeTrack(keyframes, frame, fallback, isAngle = false) {
  const kfs = getSortedKeyframes(keyframes);
  if (kfs.length === 0) return fallback;
  if (frame <= kfs[0].frame) return sanitizeVec3(kfs[0].value, fallback);
  const last = kfs[kfs.length - 1];
  if (frame >= last.frame) return sanitizeVec3(last.value, fallback);
  let idx = 0;
  while (idx + 1 < kfs.length && frame > kfs[idx + 1].frame) idx++;
  const a = kfs[idx];
  const b = kfs[idx + 1];
  const va = sanitizeVec3(a.value, fallback);
  const vb = sanitizeVec3(b.value, fallback);
  const span = b.frame - a.frame;
  if (span <= 0) return vb;
  const t = applyEasing((frame - a.frame) / span, a.easing || 'ease_in_out');
  if (isAngle) {
    return [
      lerpAngleDeg(va[0], vb[0], t),
      lerpAngleDeg(va[1], vb[1], t),
      lerpAngleDeg(va[2], vb[2], t),
    ];
  }
  return [
    lerpNum(va[0], vb[0], t),
    lerpNum(va[1], vb[1], t),
    lerpNum(va[2], vb[2], t),
  ];
}

function isTrackGroundRelative(track, placement) {
  if (track?.ground_relative === true) return true;
  if (track?.ground_relative === false) return false;
  const kfs = track?.keyframes;
  if (!Array.isArray(kfs) || kfs.length === 0) {
    return Math.abs(placement?.position?.[1] ?? 0) < 0.25;
  }
  let minY = Infinity;
  let maxY = -Infinity;
  for (let i = 0; i < kfs.length; i++) {
    const y = finiteOr(kfs[i]?.position?.[1], placement?.position?.[1] ?? 0);
    if (y < minY) minY = y;
    if (y > maxY) maxY = y;
  }
  if (!Number.isFinite(minY)) return false;
  // Ground-relative when the track rests on/near the ground plane (including smooth arcs up from it),
  // while leaving tabletop (minY >= 0.25) and submerged/abyss (minY <= -0.25) placements in world Y.
  return Math.abs(minY) < 0.25 && maxY < 8.0;
}

/**
 * Evaluate one prop for `frame` immediately after base placement & GLB AnimationMixer,
 * and before choreography hand-pickup/place interactions.
 */
export function animateProp({
  group,
  objectId = null,
  placement = null,
  choreo = null,
  frame = 0,
  fps = 24,
  groundAt = null,
} = {}) {
  if (!group) return null;

  let state = group.userData?.propPerformance;
  if (!state?.prepared) {
    state = prepareProp({
      group,
      object: objectId ? { id: objectId } : null,
      placement,
    });
  }

  const id = objectId || state.objectId || placement?.object_id || group.name?.replace(/^Prop_/, '') || 'prop';
  const safeFps = typeof fps === 'number' && Number.isFinite(fps) && fps > 0 ? fps : 24;
  const safeFrame = typeof frame === 'number' && Number.isFinite(frame) ? frame : 0;
  const tSec = safeFrame / safeFps;

  const basePos = sanitizeVec3(placement?.position, [
    group.position.x,
    group.position.y,
    group.position.z,
  ]);
  const baseRot = sanitizeVec3(placement?.rotation_deg, [
    group.rotation.x / DEG,
    group.rotation.y / DEG,
    group.rotation.z / DEG,
  ]);
  const baseScale = sanitizeScaleVec3(placement?.scale, [
    group.scale.x || 1,
    group.scale.y || 1,
    group.scale.z || 1,
  ]);

  let rawPos = basePos;
  let rawRot = baseRot;
  let rawScale = baseScale;
  let appliedTrack = false;
  let shouldGround =
    typeof groundAt === 'function' && Boolean(placement) && Math.abs(basePos[1]) < 0.25;

  // 1. Apply ChoreographyScript `prop_tracks` if present for this prop.
  const propTracks = choreo?.prop_tracks;
  const matchingTrack = Array.isArray(propTracks)
    ? propTracks.find(
        (tr) =>
          tr &&
          (tr.prop_id === id || tr.object_id === id || tr.asset_id === id) &&
          Array.isArray(tr.keyframes) &&
          tr.keyframes.length > 0
      )
    : null;

  if (matchingTrack) {
    const evaluated = evaluatePropTrack(matchingTrack, safeFrame, {
      position: basePos,
      rotation_deg: baseRot,
      scale: baseScale,
    });
    rawPos = evaluated.position;
    rawRot = evaluated.rotation_deg;
    rawScale = evaluated.scale;
    appliedTrack = true;
    shouldGround = typeof groundAt === 'function' && isTrackGroundRelative(matchingTrack, placement);
  } else if (Array.isArray(choreo?.tracks)) {
    // Graceful fallback for SceneNodeTrack (`{ asset_id, path, keyframes }`) format.
    const nodeTracks = choreo.tracks.filter(
      (tr) => tr && (tr.asset_id === id || tr.prop_id === id) && Array.isArray(tr.keyframes) && tr.keyframes.length > 0
    );
    if (nodeTracks.length > 0) {
      appliedTrack = true;
      for (const tr of nodeTracks) {
        if (tr.path === 'position') {
          rawPos = evaluateSceneNodeTrack(tr.keyframes, safeFrame, rawPos, false);
        } else if (tr.path === 'rotation') {
          rawRot = evaluateSceneNodeTrack(tr.keyframes, safeFrame, rawRot, true);
        } else if (tr.path === 'scale') {
          rawScale = sanitizeScaleVec3(
            evaluateSceneNodeTrack(tr.keyframes, safeFrame, rawScale, false),
            rawScale
          );
        }
      }
      shouldGround = typeof groundAt === 'function' && Math.abs(rawPos[1]) < 0.25;
    }
  }

  // 2. Apply scale, rotation, and terrain/slope-aware grounded contact.
  group.scale.set(rawScale[0], rawScale[1], rawScale[2]);
  group.rotation.set(rawRot[0] * DEG, rawRot[1] * DEG, rawRot[2] * DEG);

  let grounded = false;
  let groundY = 0;
  let slopeEmbed = 0;
  let worldY = rawPos[1];

  if (shouldGround) {
    const hCenter = groundAt(rawPos[0], rawPos[2]);
    if (typeof hCenter === 'number' && Number.isFinite(hCenter)) {
      grounded = true;
      groundY = hCenter;
      if (Math.abs(rawPos[1]) <= 0.06) {
        const horizScale = Math.max(Math.abs(rawScale[0]), Math.abs(rawScale[2]));
        const sampleR = clamp(state.footprintRadius * horizScale, 0.05, 0.85);
        const worldH = Math.max(0.15, state.localHeight * Math.abs(rawScale[1]));
        const maxSlopeDrop = Math.min(0.45, worldH * 0.22);

        let minValidH = hCenter;
        const h1 = groundAt(rawPos[0] + sampleR, rawPos[2]);
        const h2 = groundAt(rawPos[0] - sampleR, rawPos[2]);
        const h3 = groundAt(rawPos[0], rawPos[2] + sampleR);
        const h4 = groundAt(rawPos[0], rawPos[2] - sampleR);
        if (Number.isFinite(h1) && hCenter - h1 <= maxSlopeDrop && h1 < minValidH) minValidH = h1;
        if (Number.isFinite(h2) && hCenter - h2 <= maxSlopeDrop && h2 < minValidH) minValidH = h2;
        if (Number.isFinite(h3) && hCenter - h3 <= maxSlopeDrop && h3 < minValidH) minValidH = h3;
        if (Number.isFinite(h4) && hCenter - h4 <= maxSlopeDrop && h4 < minValidH) minValidH = h4;

        slopeEmbed = clamp(hCenter - minValidH, 0, Math.min(0.2, worldH * 0.14));
      }
      worldY = hCenter + rawPos[1] - slopeEmbed;
    }
  }

  if (placement || appliedTrack) {
    group.position.set(rawPos[0], worldY, rawPos[2]);
  }

  // 3. Deterministic motivated emission & local light modulation.
  let lightIntensity = 0;
  if (state.emission?.enabled) {
    const phase = state.phase;
    const style = state.emission.lightStyle;
    let lightFactor = 1;
    let emissiveFactor = 1;

    if (style === 'flame') {
      const wave =
        0.11 * Math.sin(tSec * 7.3 + phase) +
        0.065 * Math.sin(tSec * 13.7 + phase * 1.9) +
        0.035 * Math.sin(tSec * 23.1 + phase * 0.6);
      lightFactor = clamp(1 + wave, 0.76, 1.24);
      emissiveFactor = clamp(1 + wave * 0.85, 0.8, 1.22);
    } else if (style === 'beacon') {
      const pulse = 0.5 + 0.5 * Math.sin(tSec * 2.8 + phase);
      lightFactor = 0.68 + 0.48 * pulse;
      emissiveFactor = 0.72 + 0.44 * pulse;
    } else {
      const hum = 0.02 * Math.sin(tSec * 3.1 + phase);
      lightFactor = 1 + hum;
      emissiveFactor = 1 + hum;
    }

    const emitters = state.emission.emitters;
    for (let i = 0; i < emitters.length; i++) {
      emitters[i].material.emissiveIntensity = emitters[i].baseEmissiveIntensity * emissiveFactor;
    }

    if (state.emission.light) {
      const worldH = Math.max(0.15, state.localHeight * Math.abs(rawScale[1]));
      const { baseIntensity, distance } = computeLightParams(worldH, style);
      state.emission.light.intensity = baseIntensity * lightFactor;
      state.emission.light.distance = distance;
      lightIntensity = state.emission.light.intensity;
    }
  }

  return {
    appliedTrack,
    grounded,
    groundY,
    slopeEmbed,
    lightIntensity,
  };
}
