// Slate FilmStage Cinematography Engine (`directCamera`).
// Pure ES module (zero external imports) compatible with both browser FilmStage
// and Node tests using real Three.js PerspectiveCamera and Papercraft rigs.
//
// Design goals:
// 1. Intentional interpolation (monotone cubic Hermite on continuous moves,
//    spherical/cylindrical arcs on explicit orbits, clean holds & hard cuts on
//    adjacent-frame cuts or unmotivated setup jumps).
// 2. Prime-lens discipline (no lens pumping or per-frame zoom breathing; lens
//    changes only on cuts, explicit zoom tokens, or stationary tripod zooms).
// 3. Aspect-aware safe composition (16:9, 9:16 portrait, 2.82:1 ultrawide, etc.)
//    using O(1) rig bone matrices with stride-bob deadband (zero mesh traversal,
//    zero per-frame jitter).
// 4. Multi-subject support with smooth subject-weight transitions.
// 5. Strict preservation of deliberate inserts, establishing/abyss shots, and
//    manual camera autonomy.

const DEG = Math.PI / 180;
const RAD = 180 / Math.PI;
const DEFAULT_FILM_GAUGE = 36;
const DEFAULT_LENS_MM = 35;
const MIN_LENS_MM = 12;
const MAX_LENS_MM = 200;

const VALID_SUPPORTS = new Set(['handheld', 'running', 'dolly', 'locked']);
const DEFAULT_SUPPORT_INTENSITY = {
  running: 0.65,
  handheld: 0.5,
  dolly: 0.25,
  locked: 0,
};

function normalizeSupport(raw) {
  if (typeof raw !== 'string') return null;
  const norm = raw.trim().toLowerCase();
  return VALID_SUPPORTS.has(norm) ? norm : null;
}

function normalizeIntensity(raw, support) {
  if (!support || support === 'locked') return 0;
  if (raw === null || raw === undefined || raw === '') {
    return DEFAULT_SUPPORT_INTENSITY[support];
  }
  const n = Number(raw);
  return Number.isFinite(n) ? clamp(n, 0, 1) : DEFAULT_SUPPORT_INTENSITY[support];
}

// ---------------------------------------------------------------------------
// Minimal 3D vector & math utilities (no Three.js import required)
// ---------------------------------------------------------------------------

function clamp(v, lo, hi) {
  return v < lo ? lo : v > hi ? hi : v;
}

function lerp(a, b, t) {
  return a + (b - a) * t;
}

function v3(a) {
  return [Number(a[0]) || 0, Number(a[1]) || 0, Number(a[2]) || 0];
}

function isValidVec3(a) {
  return (
    Array.isArray(a) &&
    a.length >= 3 &&
    Number.isFinite(a[0]) &&
    Number.isFinite(a[1]) &&
    Number.isFinite(a[2])
  );
}

function add(a, b) {
  return [a[0] + b[0], a[1] + b[1], a[2] + b[2]];
}

function sub(a, b) {
  return [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
}

function scale(a, s) {
  return [a[0] * s, a[1] * s, a[2] * s];
}

function dot(a, b) {
  return a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
}

function cross(a, b) {
  return [
    a[1] * b[2] - a[2] * b[1],
    a[2] * b[0] - a[0] * b[2],
    a[0] * b[1] - a[1] * b[0],
  ];
}

function vlen(a) {
  return Math.hypot(a[0], a[1], a[2]);
}

function normalize(a, fallback = [0, 0, -1]) {
  const l = vlen(a);
  if (l < 1e-8) return [...fallback];
  return [a[0] / l, a[1] / l, a[2] / l];
}

function lerpVec3(a, b, t) {
  return [lerp(a[0], b[0], t), lerp(a[1], b[1], t), lerp(a[2], b[2], t)];
}

function distXZ(a, b) {
  return Math.hypot(a[0] - b[0], a[2] - b[2]);
}

function angleDeg(a, b) {
  const na = normalize(a, [0, 0, -1]);
  const nb = normalize(b, [0, 0, -1]);
  return Math.acos(clamp(dot(na, nb), -1, 1)) * RAD;
}

function shortestAngleDeltaRad(a, b) {
  let d = (b - a) % (Math.PI * 2);
  if (d > Math.PI) d -= Math.PI * 2;
  if (d < -Math.PI) d += Math.PI * 2;
  return d;
}

// C1-continuous smooth max: exact max(a, b) when |a - b| >= k,
// quadratic C1 blend (>= max(a, b)) inside |a - b| < k so safety constraints
// engage without velocity kinks while leaving well-framed shots untouched.
function smoothMax(a, b, k = 0.28) {
  const diff = Math.abs(a - b);
  if (diff >= k) return a > b ? a : b;
  const h = (k - diff) / k;
  return (a > b ? a : b) + 0.25 * k * h * h;
}

// C1-continuous deadband: identically 0 within [-deadband, +deadband],
// smoothly ramps into linear displacement beyond it.
function softDeadband(v, deadband, ramp = 0.14) {
  const a = Math.abs(v);
  if (a <= deadband) return 0;
  const ex = a - deadband;
  return Math.sign(v) * ((ex * ex) / (ex + ramp));
}

function cameraBasis(pos, target) {
  const raw = sub(target, pos);
  let dist = vlen(raw);
  let F;
  if (dist < 1e-4) {
    F = [0, 0, -1];
    dist = 1;
  } else {
    F = scale(raw, 1 / dist);
  }
  const rawR = cross(F, [0, 1, 0]);
  const R = vlen(rawR) > 1e-5 ? normalize(rawR) : [1, 0, 0];
  const U = normalize(cross(R, F), [0, 1, 0]);
  return { R, U, F, dist };
}

function filmTangents(aspect, lensMm, filmGauge = DEFAULT_FILM_GAUGE) {
  const safeAspect = Number.isFinite(aspect) && aspect > 0.05 ? aspect : 16 / 9;
  const safeLens = clamp(Number.isFinite(lensMm) ? lensMm : DEFAULT_LENS_MM, MIN_LENS_MM, MAX_LENS_MM);
  const filmH = filmGauge / Math.max(safeAspect, 1);
  const filmW = filmGauge * Math.min(safeAspect, 1);
  const tanHalfV = (0.5 * filmH) / safeLens;
  const tanHalfH = (0.5 * filmW) / safeLens;
  return { aspect: safeAspect, lensMm: safeLens, tanHalfV, tanHalfH };
}

// ---------------------------------------------------------------------------
// Shot-size & intent classification
// ---------------------------------------------------------------------------

// Framing profiles indexed by shotClass.
// bottomRatio maps onto actor anatomy:
//   0.00 = feet, 0.25 = knees, 0.45 = hips/waist, 0.62 = chest,
//   0.72 = shoulders, 0.85 = chin
const SHOT_PROFILES = {
  ecu: {
    bottomRatio: 0.84,
    topMargin: 0.07,
    botMargin: 0.07,
    sideMargin: 0.10,
    singleSubject: true,
    autoFrame: true,
  },
  cu: {
    bottomRatio: 0.72,
    topMargin: 0.10,
    botMargin: 0.07,
    sideMargin: 0.11,
    singleSubject: true,
    autoFrame: true,
  },
  mcu: {
    bottomRatio: 0.61,
    topMargin: 0.11,
    botMargin: 0.07,
    sideMargin: 0.11,
    singleSubject: true,
    autoFrame: true,
  },
  medium: {
    bottomRatio: 0.45,
    topMargin: 0.11,
    botMargin: 0.08,
    sideMargin: 0.10,
    singleSubject: false,
    autoFrame: true,
  },
  medium_wide: {
    bottomRatio: 0.25,
    topMargin: 0.11,
    botMargin: 0.08,
    sideMargin: 0.09,
    singleSubject: false,
    autoFrame: true,
  },
  full: {
    bottomRatio: 0.0,
    topMargin: 0.11,
    botMargin: 0.07,
    sideMargin: 0.09,
    singleSubject: false,
    autoFrame: true,
  },
  wide: {
    bottomRatio: 0.0,
    topMargin: 0.11,
    botMargin: 0.07,
    sideMargin: 0.09,
    singleSubject: false,
    autoFrame: true,
  },
  default: {
    bottomRatio: 0.45,
    topMargin: 0.11,
    botMargin: 0.08,
    sideMargin: 0.10,
    singleSubject: false,
    autoFrame: true,
  },
  insert: {
    bottomRatio: 0.5,
    topMargin: 0.1,
    botMargin: 0.1,
    sideMargin: 0.1,
    singleSubject: false,
    autoFrame: false,
  },
  establishing: {
    bottomRatio: 0.0,
    topMargin: 0.1,
    botMargin: 0.08,
    sideMargin: 0.08,
    singleSubject: false,
    autoFrame: false,
  },
  manual: {
    bottomRatio: 0.0,
    topMargin: 0.1,
    botMargin: 0.08,
    sideMargin: 0.08,
    singleSubject: false,
    autoFrame: false,
  },
};

function tokenizeShotSize(str) {
  const norm = String(str || '')
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, ' ')
    .trim();
  const list = norm ? norm.split(/\s+/) : [];
  return { norm, tokens: new Set(list) };
}

function hasAny(set, words) {
  for (const w of words) {
    if (set.has(w)) return true;
  }
  return false;
}

function hasPhrase(norm, phrases) {
  if (!norm) return false;
  const padded = ` ${norm} `;
  for (const p of phrases) {
    if (padded.includes(` ${p} `)) return true;
  }
  return false;
}

export function classifyShotCue(cue) {
  const { norm, tokens } = tokenizeShotSize(cue?.shot_size);
  const transition = String(cue?.transition || '').toLowerCase();
  const mode = String(cue?.mode || '').toLowerCase();
  const framing = String(cue?.framing || '').toLowerCase();
  const lensMode = String(cue?.lens_mode || '').toLowerCase();

  let shotClass = 'default';

  if (
    cue?.manual === true ||
    mode === 'manual' ||
    hasAny(tokens, ['manual', 'freecam']) ||
    hasPhrase(norm, ['free cam', 'orbit free', 'user cam'])
  ) {
    shotClass = 'manual';
  } else if (
    hasAny(tokens, [
      'insert',
      'detail',
      'macro',
      'cutaway',
      'prop',
      'hands',
      'hand',
      'feet',
      'foot',
      'boots',
      'sneakers',
      'object',
      'pov',
    ]) ||
    hasPhrase(norm, ['ecu detail', 'prop shot', 'hand shot', 'detail shot'])
  ) {
    shotClass = 'insert';
  } else if (
    hasAny(tokens, [
      'establishing',
      'est',
      'landscape',
      'vista',
      'scenery',
      'environment',
      'aerial',
      'birdseye',
      'ews',
      'els',
    ]) ||
    hasPhrase(norm, [
      'extreme wide',
      'extreme long',
      'birds eye',
      'bird eye',
      'god view',
      'abyss only',
      'establishing shot',
    ])
  ) {
    shotClass = 'establishing';
  } else if (
    hasAny(tokens, ['ecu', 'xcu']) ||
    hasPhrase(norm, ['extreme close', 'extreme closeup', 'eyes only'])
  ) {
    shotClass = 'ecu';
  } else if (
    hasAny(tokens, ['mcu']) ||
    hasPhrase(norm, ['medium close', 'medium closeup', 'mid close', 'chest up', 'bust shot'])
  ) {
    shotClass = 'mcu';
  } else if (
    hasAny(tokens, ['cu', 'closeup', 'portrait', 'headshot', 'face']) ||
    hasPhrase(norm, ['close up', 'tight shot', 'tight on'])
  ) {
    shotClass = 'cu';
  } else if (
    hasAny(tokens, ['mws', 'cowboy', 'american']) ||
    hasPhrase(norm, ['medium wide', 'medium full', 'mid wide', 'knees up', 'three quarter shot'])
  ) {
    shotClass = 'medium_wide';
  } else if (
    hasAny(tokens, ['fs', 'full']) ||
    hasPhrase(norm, ['full body', 'full shot', 'head to toe', 'cliff profile', 'dramatic profile'])
  ) {
    shotClass = 'full';
  } else if (
    hasAny(tokens, ['ms', 'medium', 'mid', 'waist', 'ots']) ||
    hasPhrase(norm, ['over shoulder', 'over the shoulder'])
  ) {
    shotClass = 'medium';
  } else if (
    hasAny(tokens, ['ws', 'ls', 'wide', 'long', 'master', 'twoshot']) ||
    hasPhrase(norm, ['two shot', '2 shot', 'group shot'])
  ) {
    shotClass = 'wide';
  } else if (hasAny(tokens, ['group', 'ensemble'])) {
    shotClass = 'wide';
  } else if (hasAny(tokens, ['profile', 'reverse', 'tracking', 'track'])) {
    shotClass = 'medium';
  }

  const isCut =
    transition === 'cut' ||
    transition === 'hard_cut' ||
    cue?.cut === true ||
    hasAny(tokens, ['cut', 'snap']) ||
    hasPhrase(norm, ['hard cut', 'jump cut', 'smash cut', 'cut to']);

  const isHold =
    transition === 'hold' ||
    cue?.hold === true ||
    hasAny(tokens, ['hold', 'static', 'locked', 'lockoff', 'tripod']);

  const isExplicitOrbitOrCrane =
    ['orbit', 'arc', 'crane', 'jib', 'sweep', 'flythrough'].includes(transition) ||
    hasAny(tokens, ['orbit', 'arc', 'crane', 'jib', 'sweep', 'flythrough']);

  const isExplicitMove =
    ['move', 'interpolate', 'dolly', 'track', 'pan', 'tilt', 'push', 'pull'].includes(transition) ||
    isExplicitOrbitOrCrane;

  const isExplicitZoom =
    lensMode === 'zoom' ||
    cue?.zoom === true ||
    hasAny(tokens, ['zoom']) ||
    hasPhrase(norm, ['dolly zoom', 'crash zoom', 'vertigo zoom', 'push zoom', 'pull zoom']);

  const isHighAngle =
    hasAny(tokens, ['vertigo', 'lookdown', 'overhead']) ||
    hasPhrase(norm, ['high angle', 'look down', 'looking down']);

  const isMultiSubject =
    hasAny(tokens, ['twoshot', 'group', 'ensemble', 'all', 'both', 'duo']) ||
    hasPhrase(norm, ['two shot', '2 shot', 'three shot', '3 shot']);

  const isOts =
    hasAny(tokens, ['ots']) || hasPhrase(norm, ['over shoulder', 'over the shoulder']);

  const isReverse = hasAny(tokens, ['reverse']);
  const isTracking = hasAny(tokens, ['track', 'tracking', 'follow', 'chase']);
  const isRaw =
    framing === 'raw' ||
    cue?.auto_frame === false ||
    hasAny(tokens, ['raw', 'unframed']);

  const baseProfile = SHOT_PROFILES[shotClass] || SHOT_PROFILES.default;
  const profile = {
    ...baseProfile,
    singleSubject: isMultiSubject ? false : isOts ? true : baseProfile.singleSubject,
    autoFrame: isRaw ? false : baseProfile.autoFrame,
  };

  const support = normalizeSupport(cue?.support);
  const intensity = normalizeIntensity(cue?.intensity, support);

  return {
    shotClass,
    support,
    intensity,
    profile,
    flags: {
      isCut,
      isHold,
      isExplicitOrbitOrCrane,
      isExplicitMove,
      isExplicitZoom,
      isHighAngle,
      isMultiSubject,
      isOts,
      isReverse,
      isTracking,
      isRaw,
    },
  };
}

// ---------------------------------------------------------------------------
// O(1) Actor rig measurement (zero geometry/mesh traversal, stride-bob immune)
// ---------------------------------------------------------------------------

function worldOrigin(obj) {
  if (!obj) return null;
  const e = obj.matrixWorld?.elements;
  if (
    e &&
    e.length >= 16 &&
    Number.isFinite(e[12]) &&
    Number.isFinite(e[13]) &&
    Number.isFinite(e[14])
  ) {
    return [e[12], e[13], e[14]];
  }
  const p = obj.position;
  if (p && Number.isFinite(p.x) && Number.isFinite(p.y) && Number.isFinite(p.z)) {
    return [p.x, p.y, p.z];
  }
  return null;
}

function worldScale(obj) {
  const e = obj?.matrixWorld?.elements;
  if (e && e.length >= 16) {
    const sx = Math.hypot(e[0], e[1], e[2]);
    const sy = Math.hypot(e[4], e[5], e[6]);
    const sz = Math.hypot(e[8], e[9], e[10]);
    if (sx > 1e-5 && sy > 1e-5 && sz > 1e-5) return [sx, sy, sz];
  }
  const s = obj?.scale;
  if (s && Number.isFinite(s.x) && Number.isFinite(s.y) && Number.isFinite(s.z)) {
    return [Math.abs(s.x) || 1, Math.abs(s.y) || 1, Math.abs(s.z) || 1];
  }
  return [1, 1, 1];
}

export function measureActorMetrics(actorId, entry) {
  if (!entry) return null;
  const { rig, holder } = entry;
  const rootObj = rig?.root || holder;
  const feetPos = worldOrigin(rootObj) || worldOrigin(holder);
  if (!feetPos) return null;

  const [sx, sy, sz] = worldScale(rootObj || holder);
  const scaleY = sy;
  const scaleXZ = Math.max(sx, sz);

  const hasRigDims =
    rig &&
    Number.isFinite(rig.hipY) &&
    Number.isFinite(rig.trunk) &&
    Number.isFinite(rig.headSize);

  const posedHead = worldOrigin(rig?.head);
  const posedHips = worldOrigin(rig?.hips);
  const posedNeck = worldOrigin(rig?.neck);

  const headSize = (Number.isFinite(rig?.headSize) ? rig.headSize : 1.0) * scaleY;
  const hairVolume = clamp(Number.isFinite(rig?.p?.volume) ? rig.p.volume : 0.5, 0, 1);

  let hipYRel;
  let trunkRel;
  let headNom;

  if (hasRigDims) {
    hipYRel = rig.hipY * scaleY;
    trunkRel = rig.trunk * scaleY;
    const neckLocalY = hipYRel + trunkRel - 0.02 * scaleY;
    const headLocalY = neckLocalY + 0.16 * scaleY + 0.616 * headSize;
    headNom = [feetPos[0], feetPos[1] + headLocalY, feetPos[2]];
  } else if (posedHead) {
    headNom = [...posedHead];
    hipYRel = posedHips ? Math.max(0.4, posedHips[1] - feetPos[1]) : (posedHead[1] - feetPos[1]) * 0.43;
    trunkRel = posedNeck
      ? Math.max(0.4, posedNeck[1] - (feetPos[1] + hipYRel))
      : Math.max(0.5, (posedHead[1] - feetPos[1]) * 0.33);
  } else {
    hipYRel = 1.33 * scaleY;
    trunkRel = 1.02 * scaleY;
    headNom = [feetPos[0], feetPos[1] + 3.12 * scaleY, feetPos[2]];
  }

  // Stride-bob-immune anchor: nominal root/rig height plus C1-deadbanded excess
  // from real posed head. The deadband absorbs normal Walk/Run/Idle/Gasp stride
  // lean and bounce (zero per-frame jitter) while smoothly tracking deep crouches,
  // steep cliff-edge leans, or high jumps.
  let headAnchor = [...headNom];
  if (posedHead && hasRigDims) {
    const deadXZ = 0.62 * scaleXZ;
    const deadY = 0.32 * scaleY;
    headAnchor = [
      headNom[0] + softDeadband(posedHead[0] - headNom[0], deadXZ, 0.2),
      headNom[1] + softDeadband(posedHead[1] - headNom[1], deadY, 0.18),
      headNom[2] + softDeadband(posedHead[2] - headNom[2], deadXZ, 0.2),
    ];
  }

  const headShiftY = headAnchor[1] - headNom[1];
  const feetY = feetPos[1];
  const hipsY = feetY + hipYRel + Math.min(0, headShiftY * 0.45);
  const kneesY = feetY + hipYRel * 0.52;
  const chestY = hipsY + trunkRel * 0.56 + headShiftY * 0.35;
  const shouldersY = hipsY + trunkRel * 0.80 + headShiftY * 0.5;
  const chinY = headAnchor[1] - 0.70 * headSize;
  const eyeY = headAnchor[1] + 0.06 * headSize;
  // Crown margin covers full head mesh + voluminous hair + stride bounce within deadband.
  const crownSafeY =
    headAnchor[1] + (1.08 + 0.12 * hairVolume) * headSize + 0.14 * scaleY;

  const hairLength = clamp(Number.isFinite(rig?.p?.length) ? rig.p.length : 0.3, 0, 1);
  const headRadius = Math.max(
    0.78 * scaleXZ,
    (1.12 + 0.26 * hairVolume + 0.16 * hairLength) * headSize
  );
  const bodyRadius = Math.max(0.64 * scaleXZ, 0.84 * headSize);
  const height = Math.max(0.5, crownSafeY - feetY);

  return {
    id: actorId,
    feetPos,
    headAnchor,
    posedHead: posedHead || headAnchor,
    feetY,
    kneesY,
    hipsY,
    chestY,
    shouldersY,
    chinY,
    eyeY,
    crownSafeY,
    headSize,
    headRadius,
    bodyRadius,
    height,
  };
}

function collectActors(actors) {
  const list = [];
  if (!actors) return list;
  if (actors instanceof Map) {
    for (const [id, entry] of actors.entries()) {
      const m = measureActorMetrics(id, entry);
      if (m) list.push(m);
    }
  } else if (Array.isArray(actors)) {
    actors.forEach((entry, idx) => {
      const id = entry?.id ?? entry?.actor_id ?? `actor_${idx}`;
      const m = measureActorMetrics(id, entry);
      if (m) list.push(m);
    });
  } else if (typeof actors === 'object') {
    for (const [id, entry] of Object.entries(actors)) {
      const m = measureActorMetrics(id, entry);
      if (m) list.push(m);
    }
  }
  return list;
}

function actorLandmarkAtRatio(actor, ratio) {
  const r = clamp(ratio, 0, 1);
  // Piecewise-linear map across real anatomical landmarks:
  // 0.00 feet -> 0.25 knees -> 0.45 hips -> 0.62 chest -> 0.72 shoulders -> 0.85 chin -> 1.00 crown
  const stops = [
    [0.0, actor.feetY],
    [0.25, actor.kneesY],
    [0.45, actor.hipsY],
    [0.62, actor.chestY],
    [0.72, actor.shouldersY],
    [0.85, actor.chinY],
    [1.0, actor.crownSafeY],
  ];
  for (let i = 0; i < stops.length - 1; i++) {
    const [r0, y0] = stops[i];
    const [r1, y1] = stops[i + 1];
    if (r <= r1) {
      return lerp(y0, y1, (r - r0) / Math.max(1e-6, r1 - r0));
    }
  }
  return actor.crownSafeY;
}

// ---------------------------------------------------------------------------
// Cue normalization, segment analysis (cuts vs moves) & prime-lens chains
// ---------------------------------------------------------------------------

function normalizeCues(cues) {
  if (!Array.isArray(cues) || cues.length === 0) return [];
  const valid = [];
  for (let idx = 0; idx < cues.length; idx++) {
    const c = cues[idx];
    if (
      !c ||
      !Number.isFinite(c.frame) ||
      !isValidVec3(c.position) ||
      !isValidVec3(c.target)
    ) {
      continue;
    }
    const lensRaw = Number.isFinite(c.lens_mm) ? c.lens_mm : DEFAULT_LENS_MM;
    const classified = classifyShotCue(c);
    valid.push({
      raw: c,
      origIndex: idx,
      frame: c.frame,
      position: v3(c.position),
      target: v3(c.target),
      lens_mm: clamp(lensRaw, MIN_LENS_MM, MAX_LENS_MM),
      shot_size: c.shot_size || '',
      note: c.note || '',
      easing: c.easing || null,
      subject_ids: Array.isArray(c.subject_ids)
        ? c.subject_ids
        : Array.isArray(c.subjects)
          ? c.subjects
          : typeof c.actor_id === 'string'
            ? [c.actor_id]
            : null,
      ...classified,
    });
  }
  valid.sort((a, b) => a.frame - b.frame || a.origIndex - b.origIndex);
  return valid;
}

function classifySegment(a, b, actorList) {
  const span = b.frame - a.frame;
  // 1. Same-frame or adjacent-frame hard cut (frame[i+1] - frame[i] <= 1)
  if (span <= 1) return { type: 'cut', reason: 'adjacent_frame_cut' };

  // 2. Manual autonomy or explicit cut/hold tokens
  if (a.shotClass === 'manual' || b.shotClass === 'manual') {
    return { type: 'cut', reason: 'manual_boundary' };
  }
  if (b.flags.isCut) return { type: 'cut', reason: 'explicit_cut' };
  if (a.flags.isHold && !b.flags.isExplicitMove) {
    return { type: 'hold', reason: 'explicit_hold' };
  }

  // Locked support holds its exact tripod setup until the next shot unless an
  // explicit move was authored or the consecutive cue keeps the same locked pose
  // (e.g. multi-keyframe locked hold or stationary tripod zoom).
  if (a.support === 'locked' && !b.flags.isExplicitMove) {
    const dPos = vlen(sub(b.position, a.position));
    const dTgt = vlen(sub(b.target, a.target));
    if (dPos > 0.05 || dTgt > 0.05 || (b.support !== 'locked' && b.support !== null)) {
      return { type: 'hold', reason: 'locked_support_hold' };
    }
  }

  // 3. Entering or leaving deliberate insert / establishing shots cuts unless
  //    explicitly marked as a continuous crane/orbit/dolly move.
  const aNonActor = a.shotClass === 'insert' || a.shotClass === 'establishing';
  const bNonActor = b.shotClass === 'insert' || b.shotClass === 'establishing';
  if (aNonActor !== bNonActor && !b.flags.isExplicitMove) {
    return { type: 'cut', reason: 'framing_mode_switch' };
  }

  // 4. Geometric view-change analysis (prevent mechanical orbits between setups)
  const dirA = normalize(sub(a.target, a.position));
  const dirB = normalize(sub(b.target, b.position));
  const viewAng = angleDeg(dirA, dirB);
  const pitchA = Math.asin(clamp(dirA[1], -1, 1)) * RAD;
  const pitchB = Math.asin(clamp(dirB[1], -1, 1)) * RAD;
  const pitchDelta = Math.abs(pitchB - pitchA);

  const horizA = [dirA[0], 0, dirA[2]];
  const horizB = [dirB[0], 0, dirB[2]];
  const yawDelta =
    vlen(horizA) > 0.15 && vlen(horizB) > 0.15 ? angleDeg(horizA, horizB) : 0;

  // Explicit orbit/arc/crane/sweep allows larger view sweeps safely (using
  // cylindrical/spherical arc interpolation when yaw swings wide).
  if (b.flags.isExplicitOrbitOrCrane) {
    if (yawDelta > 35) return { type: 'orbit', reason: 'explicit_orbit_or_sweep' };
    return { type: 'move', reason: 'explicit_crane_or_sweep' };
  }

  // Angle-family switch (e.g. eye-level -> steep high-angle lookdown, or reverse flip)
  if (a.flags.isHighAngle !== b.flags.isHighAngle && pitchDelta > 20) {
    return { type: 'cut', reason: 'angle_family_cut' };
  }
  if (a.flags.isReverse !== b.flags.isReverse && yawDelta > 40) {
    return { type: 'cut', reason: 'reverse_angle_cut' };
  }

  // Unmotivated large camera rotation or pitch jump -> cut instead of robotic orbit
  if (viewAng > 48 || yawDelta > 50 || pitchDelta > 28) {
    return { type: 'cut', reason: 'setup_angle_cut' };
  }

  // Check if a linear camera chord flies through an actor or flips sides across target
  if (actorList.length > 0) {
    const chord = sub(b.position, a.position);
    const chordLenSq = dot(chord, chord);
    if (chordLenSq > 1.0) {
      for (const act of actorList) {
        const mid = [act.headAnchor[0], (act.hipsY + act.headAnchor[1]) * 0.5, act.headAnchor[2]];
        const tProj = clamp(dot(sub(mid, a.position), chord) / chordLenSq, 0.05, 0.95);
        const closest = add(a.position, scale(chord, tProj));
        if (vlen(sub(mid, closest)) < 0.85) {
          return { type: 'cut', reason: 'subject_collision_cut' };
        }
      }
    }
  }

  return { type: 'move', reason: 'continuous_move' };
}

export function analyzeCameraSegments(cues, actors) {
  const sorted = normalizeCues(cues);
  const actorList = collectActors(actors);
  const segments = [];
  const chains = [];

  for (let i = 0; i < sorted.length - 1; i++) {
    segments.push(classifySegment(sorted[i], sorted[i + 1], actorList));
  }

  // Group consecutive continuous moves into chains so prime lens stays steady
  // and interior velocities stay C1 continuous across tracking keyframes.
  let chainStart = 0;
  for (let i = 0; i < sorted.length; i++) {
    const seg = i < segments.length ? segments[i] : null;
    if (!seg || (seg.type !== 'move' && seg.type !== 'orbit')) {
      let hasZoom = false;
      for (let k = chainStart; k < i; k++) {
        const ca = sorted[k];
        const cb = sorted[k + 1];
        const dPos = vlen(sub(cb.position, ca.position));
        const lensDiff = Math.abs(cb.lens_mm - ca.lens_mm);
        if (ca.flags.isExplicitZoom || cb.flags.isExplicitZoom || (dPos < 0.25 && lensDiff >= 1.5)) {
          hasZoom = true;
          break;
        }
      }
      chains.push({
        start: chainStart,
        end: i,
        primeLensMm: sorted[chainStart].lens_mm,
        hasZoom,
      });
      chainStart = i + 1;
    }
  }

  // Map each cue index -> chain descriptor
  const cueChain = new Array(sorted.length);
  for (const ch of chains) {
    for (let i = ch.start; i <= ch.end; i++) cueChain[i] = ch;
  }

  return { sorted, segments, chains, cueChain, actorList };
}

// ---------------------------------------------------------------------------
// Monotone cubic Hermite spline (Fritsch-Butland / Fritsch-Carlson)
// C1 smooth through interior tracking cues, zero overshoot, ease-in/out ends.
// ---------------------------------------------------------------------------

function evalMonotoneHermite1D(xs, ys, segIdx, x) {
  const n = xs.length;
  const h = xs[segIdx + 1] - xs[segIdx];
  if (h <= 1e-8) return ys[segIdx];

  const slopes = new Array(n - 1);
  const hs = new Array(n - 1);
  for (let k = 0; k < n - 1; k++) {
    hs[k] = Math.max(1e-8, xs[k + 1] - xs[k]);
    slopes[k] = (ys[k + 1] - ys[k]) / hs[k];
  }

  const m = new Array(n).fill(0);
  // Zero tangents at chain boundaries -> smooth cinematic ease-in / ease-out.
  for (let k = 1; k < n - 1; k++) {
    const s0 = slopes[k - 1];
    const s1 = slopes[k];
    if (s0 * s1 <= 0) {
      m[k] = 0;
    } else {
      const w1 = 2 * hs[k] + hs[k - 1];
      const w2 = hs[k] + 2 * hs[k - 1];
      let mk = (w1 + w2) / (w1 / s0 + w2 / s1);
      const cap = 3 * Math.min(Math.abs(s0), Math.abs(s1));
      mk = clamp(mk, -cap, cap);
      m[k] = mk;
    }
  }

  const u = clamp((x - xs[segIdx]) / h, 0, 1);
  const u2 = u * u;
  const u3 = u2 * u;
  const h00 = 2 * u3 - 3 * u2 + 1;
  const h10 = u3 - 2 * u2 + u;
  const h01 = -2 * u3 + 3 * u2;
  const h11 = u3 - u2;
  return h00 * ys[segIdx] + h10 * h * m[segIdx] + h01 * ys[segIdx + 1] + h11 * h * m[segIdx + 1];
}

function evalEasing(raw, easing) {
  const u = clamp(raw, 0, 1);
  if (easing === 'linear') return u;
  if (easing === 'ease_in') return u * u * u;
  if (easing === 'ease_out') return 1 - (1 - u) ** 3;
  if (easing === 'snap') return 1 - (1 - u) ** 3;
  if (easing === 'hold') return u < 0.999 ? 0 : 1;
  return u * u * (3 - 2 * u);
}

function interpolateOrbitPos(posA, tgtA, posB, tgtB, tgtNow, t) {
  const offA = sub(posA, tgtA);
  const offB = sub(posB, tgtB);
  const rA = Math.hypot(offA[0], offA[2]);
  const rB = Math.hypot(offB[0], offB[2]);
  const azA = Math.atan2(offA[0], offA[2]);
  const azB = Math.atan2(offB[0], offB[2]);
  const r = lerp(rA, rB, t);
  const y = lerp(offA[1], offB[1], t);
  const az = azA + shortestAngleDeltaRad(azA, azB) * t;
  return [tgtNow[0] + Math.sin(az) * r, tgtNow[1] + y, tgtNow[2] + Math.cos(az) * r];
}

function resolveLensMm(a, b, chain, raw, segType) {
  // Cuts / holds: if this cue finishes a prime-locked continuous move chain
  // (no explicit zoom), keep the chain's prime lens so FOV never pops on the
  // final keyframe of a dolly/tracking move.
  if (!b || segType === 'cut' || segType === 'hold') {
    if (chain && !chain.hasZoom && chain.end > chain.start) {
      return chain.primeLensMm;
    }
    return a.lens_mm;
  }

  const dPos = vlen(sub(b.position, a.position));
  const lensDiff = Math.abs(b.lens_mm - a.lens_mm);
  const allowZoom =
    a.flags.isExplicitZoom ||
    b.flags.isExplicitZoom ||
    (dPos < 0.25 && lensDiff >= 1.5); // stationary tripod zoom

  if (allowZoom) {
    const t = evalEasing(raw, a.easing || 'ease_in_out');
    // Logarithmic focal interpolation gives perceptually uniform zoom speed.
    return clamp(a.lens_mm * Math.pow(b.lens_mm / a.lens_mm, t), MIN_LENS_MM, MAX_LENS_MM);
  }

  // Prime-lens discipline: keep focal length constant across a continuous move
  // chain so tracking shots never pump lenses or pop FOV at interior cues.
  return chain ? chain.primeLensMm : a.lens_mm;
}

// ---------------------------------------------------------------------------
// Aspect-aware safe composition
// ---------------------------------------------------------------------------

function isDeliberateNonActorFraming(pos, target, cueA, cueB, actorList, tanHalfV, tanHalfH) {
  if (actorList.length === 0) return true;
  if (!cueA.profile.autoFrame) return true;
  if (cueB && !cueB.profile.autoFrame) return true;

  const { F, dist } = cameraBasis(pos, target);
  const pitchDeg = Math.asin(clamp(F[1], -1, 1)) * RAD;

  let minFeetY = Infinity;
  let minDistXZ = Infinity;
  let minRayAngle = Infinity;
  let anyNearAuthoredFrustum = false;
  let nearestActor = null;

  for (const act of actorList) {
    if (act.feetY < minFeetY) minFeetY = act.feetY;
    const dXZ = Math.min(distXZ(act.feetPos, target), distXZ(act.headAnchor, target));
    if (dXZ < minDistXZ) {
      minDistXZ = dXZ;
      nearestActor = act;
    }
    const toMid = sub(
      [act.headAnchor[0], (act.hipsY + act.headAnchor[1]) * 0.5, act.headAnchor[2]],
      pos
    );
    const along = dot(toMid, F);
    if (along > 0.25) {
      const ang = angleDeg(toMid, F);
      if (ang < minRayAngle) minRayAngle = ang;
      const halfSpanH = along * tanHalfH * 1.15;
      const halfSpanV = along * tanHalfV * 1.15;
      const perp = sub(toMid, scale(F, along));
      if (vlen(perp) <= Math.max(halfSpanH, halfSpanV) + act.height * 0.5) {
        anyNearAuthoredFrustum = true;
      }
    }
  }

  // Steep high-angle lookdown into an abyss / floor below the actors' feet
  const highAngleFlag = cueA.flags.isHighAngle || (cueB && cueB.flags.isHighAngle);
  if (pitchDeg < -28 && (target[1] < minFeetY - 0.15 || (highAngleFlag && minDistXZ > 1.5))) {
    return true;
  }

  // Deliberate distant scenic target far away from every actor
  if (minDistXZ > 4.8 && minRayAngle > 28 && !anyNearAuthoredFrustum) {
    return true;
  }

  // Unlabeled tight prop/hands/feet insert: very close camera aimed below hips
  // when shot_size did not explicitly request a portrait/head/medium/wide shot.
  if (
    nearestActor &&
    cueA.shotClass === 'default' &&
    dist < 2.25 &&
    target[1] < nearestActor.hipsY - 0.2 &&
    minDistXZ < 2.5
  ) {
    return true;
  }

  return false;
}

function selectWeightedSubjects(pos, target, cueA, cueB, tBlend, actorList, tanHalfV, tanHalfH) {
  if (actorList.length === 0) return [];

  // Explicit subject_ids override if provided on active cues
  const explicitIds = new Set([
    ...(cueA.subject_ids || []),
    ...(cueB && tBlend > 0 ? cueB.subject_ids || [] : []),
  ]);
  if (explicitIds.size > 0) {
    const matched = actorList
      .filter((a) => explicitIds.has(a.id))
      .map((actor) => {
        const inA = !cueA.subject_ids || cueA.subject_ids.includes(actor.id);
        const inB = !cueB || !cueB.subject_ids || cueB.subject_ids.includes(actor.id);
        const w = lerp(inA ? 1 : 0, inB ? 1 : 0, cueB ? tBlend : 0);
        return { actor, weight: w };
      })
      .filter((s) => s.weight > 1e-4);
    if (matched.length > 0) return matched;
  }

  if (actorList.length === 1) {
    return [{ actor: actorList[0], weight: 1 }];
  }

  const { R, U, F, dist } = cameraBasis(pos, target);

  // Score each actor by horizontal proximity to authored target and frustum alignment
  const scored = actorList.map((actor) => {
    const dXZ = Math.min(distXZ(actor.feetPos, target), distXZ(actor.headAnchor, target));
    const mid = [actor.headAnchor[0], (actor.hipsY + actor.headAnchor[1]) * 0.5, actor.headAnchor[2]];
    const rel = sub(mid, pos);
    const depth = dot(rel, F);
    const inFront = depth > 0.35;
    const ndcX = inFront ? Math.abs(dot(rel, R)) / (depth * tanHalfH) : Infinity;
    const ndcY = inFront ? Math.abs(dot(rel, U)) / (depth * tanHalfV) : Infinity;
    const inAuthoredFrustum = inFront && ndcX <= 1.25 && ndcY <= 1.45;
    const nearTarget = dXZ <= Math.max(2.6, dist * 0.45);
    return { actor, dXZ, depth, ndcX, inAuthoredFrustum, nearTarget };
  });

  scored.sort((x, y) => x.dXZ - y.dXZ);
  const primary = scored[0];

  const singleA = cueA.profile.singleSubject;
  const singleB = cueB ? cueB.profile.singleSubject : singleA;
  const multiA = cueA.flags.isMultiSubject;
  const multiB = cueB ? cueB.flags.isMultiSubject : multiA;

  // Compute each actor's inclusion weight under cue A and cue B, then blend
  // smoothly by tBlend so pushing from a two-shot into a single never pops!
  const result = [];
  for (let idx = 0; idx < scored.length; idx++) {
    const s = scored[idx];
    const isPrimary = idx === 0;
    const tiedPrimary = !isPrimary && s.dXZ - primary.dXZ < 0.35;
    const groupEligible =
      isPrimary ||
      s.inAuthoredFrustum ||
      s.nearTarget ||
      (multiA || multiB) && s.dXZ <= Math.max(5.5, dist * 0.75);

    const wA = isPrimary || tiedPrimary ? 1 : singleA ? 0 : groupEligible ? 1 : 0;
    const wB = isPrimary || tiedPrimary ? 1 : singleB ? 0 : groupEligible ? 1 : 0;
    const w = cueB ? lerp(wA, wB, tBlend) : wA;
    if (w > 1e-4) {
      result.push({ actor: s.actor, weight: w });
    }
  }

  return result;
}

function buildSubjectKeypoints(weightedSubjects, bottomRatio, camR, camF) {
  const primary = weightedSubjects[0].actor;
  const primaryBot = actorLandmarkAtRatio(primary, bottomRatio);
  const primaryCenter = [
    primary.headAnchor[0],
    0.5 * (primaryBot + primary.crownSafeY),
    primary.headAnchor[2],
  ];

  const pts = [];
  let minFeetY = Infinity;

  for (const { actor, weight } of weightedSubjects) {
    if (actor.feetY < minFeetY) minFeetY = actor.feetY;
    const yBot = actorLandmarkAtRatio(actor, bottomRatio);
    const yTop = actor.crownSafeY;
    const hx = actor.headAnchor[0];
    const hz = actor.headAnchor[2];
    const fx = actor.feetPos[0];
    const fz = actor.feetPos[2];
    const hr = actor.headRadius;
    const br = actor.bodyRadius;
    // Front/back head depth envelope so sprint lean and closer-side crown never clip
    const hd = actor.headSize * 0.65;

    const rawPts = [
      // Crown corners (left/right + front/back along camera axes)
      add([hx, yTop, hz], scale(camR, -hr)),
      add([hx, yTop, hz], scale(camR, hr)),
      add([hx, yTop, hz], scale(camF, -hd)),
      add([hx, yTop, hz], scale(camF, hd)),
      // Eye-line left/right
      add([hx, actor.eyeY, hz], scale(camR, -hr)),
      add([hx, actor.eyeY, hz], scale(camR, hr)),
      // Required bottom anchor left/right (blend XZ between feet and head for lean)
      add([lerp(fx, hx, bottomRatio), yBot, lerp(fz, hz, bottomRatio)], scale(camR, -br)),
      add([lerp(fx, hx, bottomRatio), yBot, lerp(fz, hz, bottomRatio)], scale(camR, br)),
    ];

    for (const p of rawPts) {
      pts.push(weight >= 0.999 ? p : lerpVec3(primaryCenter, p, weight));
    }
  }

  return { pts, minFeetY };
}

function solveSafeComposition({
  pos0,
  target0,
  lensMm,
  aspect,
  cueA,
  cueB,
  tBlend,
  actorList,
}) {
  const { tanHalfV, tanHalfH } = filmTangents(aspect, lensMm);

  if (isDeliberateNonActorFraming(pos0, target0, cueA, cueB, actorList, tanHalfV, tanHalfH)) {
    return {
      position: pos0,
      target: target0,
      adjusted: false,
      subjectIds: [],
    };
  }

  const weightedSubjects = selectWeightedSubjects(
    pos0,
    target0,
    cueA,
    cueB,
    tBlend,
    actorList,
    tanHalfV,
    tanHalfH
  );
  if (weightedSubjects.length === 0) {
    return { position: pos0, target: target0, adjusted: false, subjectIds: [] };
  }

  // Smoothly blend framing profile across continuous moves between shot sizes
  const pA = cueA.profile;
  const pB = cueB ? cueB.profile : pA;
  const w = cueB ? tBlend : 0;
  const bottomRatio = lerp(pA.bottomRatio, pB.bottomRatio, w);
  const topMargin = lerp(pA.topMargin, pB.topMargin, w);
  const botMargin = lerp(pA.botMargin, pB.botMargin, w);
  const sideMargin = lerp(pA.sideMargin, pB.sideMargin, w);

  const ndcTop = 1 - 2 * topMargin;
  const ndcBot = -(1 - 2 * botMargin);
  const safeX = 1 - 2 * sideMargin;

  let pos = [...pos0];
  let target = [...target0];
  let { R, U, F, dist } = cameraBasis(pos, target);

  const { pts, minFeetY } = buildSubjectKeypoints(weightedSubjects, bottomRatio, R, F);

  // Compute keypoint extrema in authored camera coordinates (R, U, F)
  let rxMin = Infinity;
  let rxMax = -Infinity;
  let ryMin = Infinity;
  let ryMax = -Infinity;
  let rzSum = 0;

  for (const p of pts) {
    const off = sub(p, target);
    const rx = dot(off, R);
    const ry = dot(off, U);
    const rz = dot(off, F);
    if (rx < rxMin) rxMin = rx;
    if (rx > rxMax) rxMax = rx;
    if (ry < ryMin) ryMin = ry;
    if (ry > ryMax) ryMax = ry;
    rzSum += rz;
  }

  // Effective average depth at authored distance (at least 0.6u in front)
  const avgDepth = Math.max(0.6, dist + rzSum / pts.length);

  // 1. Minimal continuous vertical shift along camera-up U (preserves pitch!)
  const halfH = avgDepth * tanHalfV;
  const topNeed = ryMax - ndcTop * halfH;
  const botNeed = ryMin - ndcBot * halfH;
  const idealShiftU = (ryMax * -ndcBot + ryMin * ndcTop) / (ndcTop - ndcBot);
  let shiftU = 0;
  if (topNeed > 0 && botNeed >= 0) {
    shiftU = topNeed <= botNeed ? topNeed : idealShiftU;
  } else if (botNeed < 0 && topNeed <= 0) {
    shiftU = botNeed >= topNeed ? botNeed : idealShiftU;
  } else if (topNeed > 0 && botNeed < 0) {
    shiftU = idealShiftU;
  }

  // 2. Minimal continuous horizontal shift along camera-right R (preserves lead room!)
  const halfW = avgDepth * tanHalfH;
  const rightNeed = rxMax - safeX * halfW;
  const leftNeed = rxMin + safeX * halfW;
  const idealShiftR = 0.5 * (rxMax + rxMin);
  let shiftR = 0;
  if (rightNeed > 0 && leftNeed >= 0) {
    shiftR = rightNeed <= leftNeed ? rightNeed : idealShiftR;
  } else if (leftNeed < 0 && rightNeed <= 0) {
    shiftR = leftNeed >= rightNeed ? leftNeed : idealShiftR;
  } else if (rightNeed > 0 && leftNeed < 0) {
    shiftR = idealShiftR;
  }

  // Apply minimal framing shifts to both target and pos so authored camera
  // pitch and angle stay consistent with zero discontinuities at move endpoints.
  if (Math.abs(shiftU) > 1e-5) {
    const dU = scale(U, shiftU);
    target = add(target, dU);
    pos = add(pos, dU);
  }
  if (Math.abs(shiftR) > 1e-5) {
    const dR = scale(R, shiftR);
    target = add(target, dR);
    pos = add(pos, dR);
  }

  // Recompute camera basis & exact closed-form pullback distance so EVERY
  // keypoint at its true 3D depth satisfies the aspect-aware safe box.
  ({ R, U, F, dist } = cameraBasis(pos, target));
  const computeRequiredDist = (curPos, curTarget) => {
    const b = cameraBasis(curPos, curTarget);
    const { pts: curPts } = buildSubjectKeypoints(weightedSubjects, bottomRatio, b.R, b.F);
    let dConstraint = 0.55;
    for (const p of curPts) {
      const off = sub(p, curTarget);
      const rx = dot(off, b.R);
      const ry = dot(off, b.U);
      const rz = dot(off, b.F);
      dConstraint = Math.max(dConstraint, 0.55 - rz);
      dConstraint = Math.max(dConstraint, Math.abs(rx) / (safeX * tanHalfH) - rz);
      if (ry > 0) dConstraint = Math.max(dConstraint, ry / (ndcTop * tanHalfV) - rz);
      if (ry < 0) dConstraint = Math.max(dConstraint, -ry / (-ndcBot * tanHalfV) - rz);
    }
    const dReq = smoothMax(b.dist, dConstraint, 0.28);
    return { ...b, dReq };
  };

  let solved = computeRequiredDist(pos, target);
  pos = sub(target, scale(solved.F, solved.dReq));

  // Ground clearance guard: never pull an above-ground camera below the floor plane
  const authoredAboveGround = pos0[1] >= minFeetY + 0.25;
  const minSafeCamY = minFeetY + 0.35;
  if (authoredAboveGround && pos[1] < minSafeCamY) {
    pos[1] = minSafeCamY;
    solved = computeRequiredDist(pos, target);
    pos = sub(target, scale(solved.F, solved.dReq));
    if (pos[1] < minSafeCamY) pos[1] = minSafeCamY;
  }

  const adjusted =
    vlen(sub(pos, pos0)) > 1e-3 || vlen(sub(target, target0)) > 1e-3;

  return {
    position: pos,
    target,
    adjusted,
    subjectIds: weightedSubjects.map((s) => s.actor.id),
  };
}

// ---------------------------------------------------------------------------
// Deterministic camera operator motion (running, handheld, dolly, locked)
// ---------------------------------------------------------------------------

function computeShotSeed(startCue, fps) {
  // Hash start cue geometry + physical start timestamp (ms) so phase is
  // deterministic on seek, independent across cuts, and FPS-invariant.
  const tMs = Math.round((startCue.frame / fps) * 1000);
  const vals = [
    tMs,
    Math.round(startCue.position[0] * 100),
    Math.round(startCue.position[1] * 100),
    Math.round(startCue.position[2] * 100),
    Math.round(startCue.target[0] * 100),
    Math.round(startCue.target[1] * 100),
    Math.round(startCue.target[2] * 100),
  ];
  let h = 2166136261;
  for (const v of vals) {
    h ^= v & 0xffffffff;
    h = Math.imul(h, 16777619);
  }
  return ((h >>> 0) / 4294967296) * Math.PI * 2;
}

function evalChainPoseAt(sorted, segments, chain, frame) {
  if (chain.start === chain.end) {
    const c = sorted[chain.start];
    return { pos: [...c.position], target: [...c.target] };
  }
  const startFrame = sorted[chain.start].frame;
  const endFrame = sorted[chain.end].frame;
  const fc = clamp(frame, startFrame, endFrame);

  let idx = chain.start;
  while (idx + 1 < chain.end && sorted[idx + 1].frame <= fc) {
    idx++;
  }
  const a = sorted[idx];
  const b = sorted[idx + 1];
  const seg = segments[idx];
  const span = Math.max(1e-6, b.frame - a.frame);
  const raw = clamp((fc - a.frame) / span, 0, 1);
  const t = evalEasing(raw, a.easing || 'ease_in_out');

  if (seg && seg.type === 'orbit') {
    const target = lerpVec3(a.target, b.target, t);
    const pos = interpolateOrbitPos(a.position, a.target, b.position, b.target, target, t);
    return { pos, target };
  }
  if (a.easing) {
    return {
      pos: lerpVec3(a.position, b.position, t),
      target: lerpVec3(a.target, b.target, t),
    };
  }
  const chainCues = sorted.slice(chain.start, chain.end + 1);
  const xs = chainCues.map((c) => c.frame);
  const localIdx = idx - chain.start;
  const pos = [0, 1, 2].map((k) =>
    evalMonotoneHermite1D(
      xs,
      chainCues.map((c) => c.position[k]),
      localIdx,
      fc
    )
  );
  const target = [0, 1, 2].map((k) =>
    evalMonotoneHermite1D(
      xs,
      chainCues.map((c) => c.target[k]),
      localIdx,
      fc
    )
  );
  return { pos, target };
}

function measureChainKinematics(sorted, segments, chain, frame, fps) {
  const zero = {
    vel: [0, 0, 0],
    accel: [0, 0, 0],
    targetVel: [0, 0, 0],
    avgSpeedXZ: 0,
  };
  if (chain.start === chain.end) return zero;

  const startFrame = sorted[chain.start].frame;
  const endFrame = sorted[chain.end].frame;
  const totalSec = (endFrame - startFrame) / fps;
  if (totalSec <= 1e-4) return zero;

  let pathXZ = 0;
  let path3D = 0;
  let targetPath3D = 0;
  for (let k = chain.start; k < chain.end; k++) {
    pathXZ += distXZ(sorted[k].position, sorted[k + 1].position);
    path3D += vlen(sub(sorted[k + 1].position, sorted[k].position));
    targetPath3D += vlen(sub(sorted[k + 1].target, sorted[k].target));
  }
  if (path3D < 1e-6 && targetPath3D < 1e-6) return zero;
  const avgSpeedXZ = pathXZ / totalSec;

  const dt = 0.04;
  const h = dt * fps;
  const f0 = clamp(frame, startFrame, endFrame);
  const fLo = Math.max(startFrame, f0 - h);
  const fHi = Math.min(endFrame, f0 + h);

  const p0 = evalChainPoseAt(sorted, segments, chain, f0);
  const pLo = evalChainPoseAt(sorted, segments, chain, fLo);
  const pHi = evalChainPoseAt(sorted, segments, chain, fHi);

  const dtSpan = (fHi - fLo) / fps;
  const vel = dtSpan > 1e-4 ? scale(sub(pHi.pos, pLo.pos), 1 / dtSpan) : [0, 0, 0];
  const targetVel = dtSpan > 1e-4 ? scale(sub(pHi.target, pLo.target), 1 / dtSpan) : [0, 0, 0];

  let accel = [0, 0, 0];
  const dL = (f0 - fLo) / fps;
  const dR = (fHi - f0) / fps;
  if (dL > 1e-4 && dR > 1e-4) {
    const vR = scale(sub(pHi.pos, p0.pos), 1 / dR);
    const vL = scale(sub(p0.pos, pLo.pos), 1 / dL);
    accel = scale(sub(vR, vL), 2 / (dL + dR));
  } else if (endFrame - startFrame >= 2 * h) {
    if (dL <= 1e-4) {
      const p1 = evalChainPoseAt(sorted, segments, chain, startFrame + h);
      const p2 = evalChainPoseAt(sorted, segments, chain, startFrame + 2 * h);
      accel = scale(add(sub(p2.pos, scale(p1.pos, 2)), p0.pos), 1 / (dt * dt));
    } else {
      const p1 = evalChainPoseAt(sorted, segments, chain, endFrame - h);
      const p2 = evalChainPoseAt(sorted, segments, chain, endFrame - 2 * h);
      accel = scale(add(sub(p0.pos, scale(p1.pos, 2)), p2.pos), 1 / (dt * dt));
    }
  }

  return { vel, accel, targetVel, avgSpeedXZ };
}

function evaluateSingleOperatorSupport({
  support,
  intensity,
  t,
  phase0,
  basis,
  tanHalfV,
  tanHalfH,
  kinematics,
}) {
  const zero = { dPos: [0, 0, 0], dTarget: [0, 0, 0], rollRad: 0 };
  if (!support || support === 'locked' || intensity <= 1e-6) {
    return zero;
  }

  const { R, U, F, dist } = basis;
  const halfH = dist * tanHalfV;
  const halfW = dist * tanHalfH;
  const aimScaleR = Math.min(halfW, dist * 0.45);
  const aimScaleU = Math.min(halfH, dist * 0.35);

  const { vel, accel, targetVel, avgSpeedXZ } = kinematics;
  const aR = dot(accel, R);
  const aU = dot(accel, U);
  const aF = dot(accel, F);
  const lagR = -Math.tanh(aR / 10.0);
  const lagU = -Math.tanh(aU / 10.0);
  const lagF = -Math.tanh(aF / 12.0);
  const speedXZ = Math.hypot(vel[0], vel[2]);
  const panVelR = dot(sub(targetVel, vel), R);
  const panLag = -Math.tanh(panVelR / 6.0);

  let offR = 0;
  let offU = 0;
  let offF = 0;
  let tgtOffR = 0;
  let tgtOffU = 0;
  let rollRad = 0;

  if (support === 'running') {
    // Coherent running-operator footfall: asymmetric L/R strike depth, sharper
    // ground-contact dip with rounder flight apex, coupled lateral weight shift,
    // restrained inertial sway, active pan/tilt stabilization, and subtle roll.
    const strideHz = clamp(1.28 + 0.042 * avgSpeedXZ, 1.25, 1.62);
    const phi = 2 * Math.PI * strideHz * t + phase0;
    const distScale = clamp(dist / 5.5, 0.52, 1.15);

    const footfallY =
      -0.60 * Math.cos(2 * phi) -
      0.10 * Math.cos(4 * phi - 0.35) -
      0.22 * Math.cos(phi + 0.22) +
      0.16 * Math.sin(0.37 * phi + 0.8);

    const strideX =
      0.68 * Math.sin(phi - 0.42) +
      0.14 * Math.sin(2 * phi + 0.3) +
      0.28 * Math.sin(0.41 * phi + 1.35);

    const strideF =
      0.55 * Math.sin(2 * phi - 0.55) +
      0.25 * Math.sin(phi + 0.6) +
      0.20 * Math.cos(0.33 * phi + 0.4);

    offU = (0.145 * distScale * footfallY + 0.035 * lagU) * intensity;
    offR = (0.115 * distScale * strideX + 0.085 * lagR) * intensity;
    offF = (0.055 * distScale * strideF + 0.065 * lagF) * intensity;

    const aimPanWave =
      0.55 * Math.sin(phi + 0.25) +
      0.22 * Math.sin(2 * phi - 0.45) +
      0.38 * Math.sin(0.31 * phi + 2.05) +
      0.30 * (panLag + 0.5 * lagR);

    const aimTiltWave =
      -0.58 * Math.cos(2 * phi - 0.4) -
      0.18 * Math.cos(phi + 0.15) +
      0.28 * Math.sin(0.29 * phi + 0.55) +
      0.25 * lagU;

    tgtOffR =
      clamp(0.048 * intensity * aimPanWave, -0.065 * intensity, 0.065 * intensity) * aimScaleR;
    tgtOffU =
      clamp(0.042 * intensity * aimTiltWave, -0.055 * intensity, 0.055 * intensity) * aimScaleU;

    const rollWave =
      0.68 * Math.sin(phi - 0.3) +
      0.20 * Math.cos(2 * phi + 0.45) +
      0.24 * Math.sin(0.34 * phi + 1.65) +
      0.18 * lagR;
    const rollDeg = clamp(1.65 * intensity * rollWave, -2.2 * intensity, 2.2 * intensity);
    rollRad = rollDeg * DEG;
  } else if (support === 'handheld') {
    // Organic shoulder-rig / handheld breathing and slow weight-transfer drift
    // using low incommensurate frequencies (no running footfall, no noise).
    const w = 2 * Math.PI * t;
    const p = phase0;
    const distScale = clamp(dist / 5.0, 0.48, 1.15);

    const driftY =
      0.56 * Math.sin(0.24 * w + p * 0.7) +
      0.30 * Math.sin(0.57 * w + p * 1.3 + 1.1) +
      0.14 * Math.sin(1.03 * w + p * 1.9 + 2.4);
    const driftX =
      0.52 * Math.sin(0.19 * w + p * 1.1 + 0.6) +
      0.34 * Math.sin(0.43 * w + p * 0.8 + 2.1) +
      0.14 * Math.sin(0.89 * w + p * 1.6 + 0.3);
    const driftF =
      0.60 * Math.sin(0.27 * w + p * 0.9 + 1.7) +
      0.40 * Math.cos(0.51 * w + p * 1.4 + 0.5);

    offU = (0.068 * distScale * driftY + 0.025 * lagU) * intensity;
    offR = (0.088 * distScale * driftX + 0.055 * lagR) * intensity;
    offF = (0.042 * distScale * driftF + 0.040 * lagF) * intensity;

    const panWave =
      0.55 * Math.sin(0.21 * w + p * 1.2 + 1.4) +
      0.32 * Math.sin(0.47 * w + p * 0.6 + 2.8) +
      0.13 * Math.sin(0.95 * w + p * 1.7 + 0.9) +
      0.22 * panLag;
    const tiltWave =
      0.58 * Math.sin(0.26 * w + p * 0.8 + 0.4) +
      0.30 * Math.sin(0.53 * w + p * 1.5 + 1.9) +
      0.12 * Math.sin(1.01 * w + p * 1.1 + 2.7) +
      0.18 * lagU;

    tgtOffR =
      clamp(0.032 * intensity * panWave, -0.045 * intensity, 0.045 * intensity) * aimScaleR;
    tgtOffU =
      clamp(0.026 * intensity * tiltWave, -0.038 * intensity, 0.038 * intensity) * aimScaleU;

    const rollWave =
      0.62 * Math.sin(0.22 * w + p * 0.9 + 2.2) +
      0.38 * Math.sin(0.49 * w + p * 1.3 + 0.7) +
      0.10 * lagR;
    const rollDeg = clamp(0.62 * intensity * rollWave, -0.85 * intensity, 0.85 * intensity);
    rollRad = rollDeg * DEG;
  } else if (support === 'dolly') {
    // Steady track dolly: strictly level horizon (zero roll), motionless when
    // parked, and restrained carriage inertia + subtle rail glide while moving.
    const w = 2 * Math.PI * t;
    const p = phase0;
    const moveFactor = clamp(speedXZ / 0.6, 0, 1);

    offR = (0.042 * lagR + 0.008 * moveFactor * Math.sin(0.32 * w + p + 1.1)) * intensity;
    offU = (0.014 * lagU + 0.006 * moveFactor * Math.sin(0.45 * w + p)) * intensity;
    offF = 0.042 * lagF * intensity;
    tgtOffR = 0.010 * panLag * intensity * aimScaleR;
    tgtOffU = 0.005 * lagU * intensity * aimScaleU;
    rollRad = 0;
  }

  const dPos = add(add(scale(R, offR), scale(U, offU)), scale(F, offF));
  const dTarget = add(scale(R, tgtOffR), scale(U, tgtOffU));
  return { dPos, dTarget, rollRad };
}

function evaluateOperatorOperation({
  cueA,
  cueB,
  tBlend,
  sorted,
  segments,
  chain,
  opFrame,
  fps,
  basePos,
  baseTarget,
  lensMm,
  aspect,
  groundAt,
}) {
  const suppA = cueA.support;
  const suppB = cueB ? cueB.support : suppA;
  const hasAnySupport = Boolean(suppA || suppB);

  if (!hasAnySupport) {
    return {
      support: null,
      intensity: 0,
      position: basePos,
      target: baseTarget,
      rollRad: 0,
      dPos: [0, 0, 0],
      dTarget: [0, 0, 0],
    };
  }

  const isLocked = suppA === 'locked' && (!cueB || suppB === 'locked');
  if (isLocked) {
    return {
      support: 'locked',
      intensity: 0,
      position: basePos,
      target: baseTarget,
      rollRad: 0,
      dPos: [0, 0, 0],
      dTarget: [0, 0, 0],
    };
  }

  const startCue = sorted[chain.start];
  const t = Math.max(0, (opFrame - startCue.frame) / fps);
  const phase0 = computeShotSeed(startCue, fps);
  const basis = cameraBasis(basePos, baseTarget);
  const { tanHalfV, tanHalfH } = filmTangents(aspect, lensMm);
  const kinematics = measureChainKinematics(sorted, segments, chain, opFrame, fps);

  let dPos;
  let dTarget;
  let rollRad;
  let activeSupport;
  let activeIntensity;

  if (!cueB || suppA === suppB) {
    activeSupport = suppA;
    activeIntensity = cueB ? lerp(cueA.intensity, cueB.intensity, tBlend) : cueA.intensity;
    ({ dPos, dTarget, rollRad } = evaluateSingleOperatorSupport({
      support: activeSupport,
      intensity: activeIntensity,
      t,
      phase0,
      basis,
      tanHalfV,
      tanHalfH,
      kinematics,
    }));
  } else {
    const opA = evaluateSingleOperatorSupport({
      support: suppA,
      intensity: cueA.intensity,
      t,
      phase0,
      basis,
      tanHalfV,
      tanHalfH,
      kinematics,
    });
    const opB = evaluateSingleOperatorSupport({
      support: suppB,
      intensity: cueB.intensity,
      t,
      phase0,
      basis,
      tanHalfV,
      tanHalfH,
      kinematics,
    });
    dPos = lerpVec3(opA.dPos, opB.dPos, tBlend);
    dTarget = lerpVec3(opA.dTarget, opB.dTarget, tBlend);
    rollRad = lerp(opA.rollRad, opB.rollRad, tBlend);
    activeSupport = tBlend < 0.5 ? suppA : suppB;
    activeIntensity = lerp(cueA.intensity, cueB.intensity, tBlend);
  }

  const finalPos = add(basePos, dPos);
  const finalTarget = add(baseTarget, dTarget);

  // Prevent operator footfall / sway from dipping an above-ground camera below terrain
  if (groundAt) {
    const gBase = groundAt(basePos[0], basePos[2]);
    if (Number.isFinite(gBase) && basePos[1] >= gBase + 0.15) {
      const gFinal = groundAt(finalPos[0], finalPos[2]);
      if (Number.isFinite(gFinal) && finalPos[1] < gFinal + 0.12) {
        finalPos[1] = gFinal + 0.12;
        dPos = sub(finalPos, basePos);
      }
    }
  }

  return {
    support: activeSupport,
    intensity: activeIntensity,
    position: finalPos,
    target: finalTarget,
    rollRad,
    dPos,
    dTarget,
  };
}

// ---------------------------------------------------------------------------
// Apply state to Three.js camera & controls target (no render / controls.update)
// ---------------------------------------------------------------------------

function applyCameraState(camera, controls, position, target, lensMm, rollRad = 0) {
  let pos = position;
  const tgt = target;
  if (vlen(sub(tgt, pos)) < 0.05) {
    pos = [tgt[0], tgt[1], tgt[2] + 1.0];
  }

  if (camera.position?.set) {
    camera.position.set(pos[0], pos[1], pos[2]);
  } else if (camera.position) {
    camera.position.x = pos[0];
    camera.position.y = pos[1];
    camera.position.z = pos[2];
  }

  // Keep camera.up strictly world +Y so lookAt() and OrbitControls stay level
  // across cuts, seeks, and live manual handoff; roll is applied cleanly around
  // the local view axis after lookAt().
  if (camera.up?.set) {
    camera.up.set(0, 1, 0);
  } else if (camera.up) {
    camera.up.x = 0;
    camera.up.y = 1;
    camera.up.z = 0;
  }

  if (controls?.target) {
    if (controls.target.set) {
      controls.target.set(tgt[0], tgt[1], tgt[2]);
    } else {
      controls.target.x = tgt[0];
      controls.target.y = tgt[1];
      controls.target.z = tgt[2];
    }
  }

  camera.filmGauge = DEFAULT_FILM_GAUGE;
  const safeLens = clamp(lensMm, MIN_LENS_MM, MAX_LENS_MM);
  if (typeof camera.setFocalLength === 'function') {
    camera.setFocalLength(safeLens);
  } else {
    const { tanHalfV } = filmTangents(camera.aspect, safeLens, DEFAULT_FILM_GAUGE);
    camera.fov = 2 * RAD * Math.atan(tanHalfV);
    if (typeof camera.updateProjectionMatrix === 'function') {
      camera.updateProjectionMatrix();
    }
  }

  if (typeof camera.lookAt === 'function') {
    camera.lookAt(tgt[0], tgt[1], tgt[2]);
  }

  if (Math.abs(rollRad) > 1e-7) {
    if (typeof camera.rotateZ === 'function') {
      camera.rotateZ(rollRad);
    } else if (camera.quaternion) {
      const half = rollRad * 0.5;
      const s = Math.sin(half);
      const c = Math.cos(half);
      const q = camera.quaternion;
      const qx = q.x;
      const qy = q.y;
      const qz = q.z;
      const qw = q.w;
      q.x = qx * c + qy * s;
      q.y = qy * c - qx * s;
      q.z = qz * c + qw * s;
      q.w = qw * c - qz * s;
    }
  }

  if (typeof camera.updateMatrix === 'function') {
    camera.updateMatrix();
  }
  if (typeof camera.updateMatrixWorld === 'function') {
    camera.updateMatrixWorld(true);
  }
}

// ---------------------------------------------------------------------------
// Main entry point: directCamera({ camera, controls, cues, frame, fps, actors })
// ---------------------------------------------------------------------------

// A safe frame can still put the lens inside a hillside after a dolly back.
// Solve a single clearance slope for the full continuous move. Sampling just
// the current frame would bounce the camera over every blade and rock.
const terrainProfiles = new WeakMap();
function clearForeground(groundAt, chain, sorted, composed) {
  if (!groundAt || !composed.subjectIds.length) return;
  const path = sorted.slice(chain.start,chain.end+1);
  const key = JSON.stringify(path.map(c=>[c.position,c.target,c.shotClass]));
  if (!terrainProfiles.has(groundAt)) terrainProfiles.set(groundAt,new Map());
  const profiles = terrainProfiles.get(groundAt);
  if (!profiles.has(key)) {
    let slope = -Infinity;
    for (let k=0; k<path.length; k++) {
      const a=path[k], b=path[k+1] || a;
      const steps = Math.max(1,Math.ceil(distXZ(a.position,b.position)/1.25));
      for (let j=0; j<Math.min(steps,48); j++) {
        const t = j/Math.min(steps,48);
        const lens = lerpVec3(a.position,b.position,t);
        const aim = lerpVec3(a.target,b.target,t);
        const reach = distXZ(lens,aim);
        if (reach < 0.5) continue;
        const floor = groundAt(aim[0],aim[2]);
        const low = floor + Math.max(0.12, a.profile.bottomRatio * (aim[1]-floor));
        for (let i=4; i<=18; i++) {
          const p = lerpVec3(aim,lens,i/10);
          const d = reach*i/10;
          const h = groundAt(p[0],p[2]) + Math.min(0.88,d*0.10);
          slope = Math.max(slope,(h-low)/d);
        }
      }
    }
    if (profiles.size >= 64) profiles.clear();
    profiles.set(key,slope);
  }
  const slope = profiles.get(key);
  if (!Number.isFinite(slope)) return;
  const {position:p,target:a} = composed;
  const base = groundAt(a[0],a[2]);
  const minY = base + Math.max(0.12,path[0].profile.bottomRatio*(a[1]-base)) +
    distXZ(p,a)*Math.min(0.65,slope);
  const raised = smoothMax(p[1],minY,0.3);
  if (raised > p[1]) { p[1] = raised; composed.adjusted = true; }
}

export function directCamera({
  camera,
  controls = null,
  cues = null,
  frame = 0,
  fps = 24,
  actors = null,
  groundAt = null,
  autoCamera = true,
} = {}) {
  // Preserve manual camera autonomy when disabled or no camera/cues exist
  if (!autoCamera || !camera || !Array.isArray(cues) || cues.length === 0) {
    return { applied: false, reason: !autoCamera ? 'manual_mode' : 'no_cues' };
  }

  const { sorted, segments, cueChain, actorList } = analyzeCameraSegments(cues, actors);
  if (sorted.length === 0) {
    return { applied: false, reason: 'no_valid_cues' };
  }

  const safeFrame = Number.isFinite(frame) ? frame : 0;
  const safeFps = Number.isFinite(fps) && fps > 0 ? fps : 24;

  // Locate active cue index: last cue with cue.frame <= frame (handles same-frame cuts)
  let cueIdx = 0;
  let mode = 'hold';
  let segType = 'hold';
  let cueA;
  let cueB = null;
  let raw = 0;
  let tBlend = 0;

  let nextCueRaw = null;

  if (safeFrame < sorted[0].frame) {
    cueIdx = 0;
    cueA = sorted[0];
    mode = 'hold';
    segType = 'hold';
  } else {
    while (cueIdx + 1 < sorted.length && sorted[cueIdx + 1].frame <= safeFrame) {
      cueIdx++;
    }
    cueA = sorted[cueIdx];
    if (cueIdx + 1 < sorted.length) {
      nextCueRaw = sorted[cueIdx + 1];
      cueB = nextCueRaw;
      const seg = segments[cueIdx];
      segType = seg.type;
      const span = Math.max(1e-6, cueB.frame - cueA.frame);
      raw = clamp((safeFrame - cueA.frame) / span, 0, 1);
      if (segType === 'cut' || segType === 'hold') {
        mode = segType;
        cueB = null; // Strictly hold cueA until cueB.frame, then cut cleanly
        tBlend = 0;
      } else {
        mode = segType; // 'move' or 'orbit'
        tBlend = evalEasing(raw, cueA.easing || 'ease_in_out');
      }
    } else {
      mode = 'hold';
      segType = 'hold';
    }
  }

  // Respect explicit manual camera cues without mutating camera/controls
  if (cueA.shotClass === 'manual') {
    return {
      applied: false,
      reason: 'manual_cue',
      cueIndex: cueIdx,
      shotClass: 'manual',
    };
  }

  const chain = cueChain[cueIdx];
  let pos0;
  let target0;

  if (!cueB || mode === 'cut' || mode === 'hold') {
    pos0 = [...cueA.position];
    target0 = [...cueA.target];
  } else if (mode === 'orbit') {
    target0 = lerpVec3(cueA.target, cueB.target, tBlend);
    pos0 = interpolateOrbitPos(cueA.position, cueA.target, cueB.position, cueB.target, target0, tBlend);
  } else if (cueA.easing) {
    // Explicit easing override on cue A
    pos0 = lerpVec3(cueA.position, cueB.position, tBlend);
    target0 = lerpVec3(cueA.target, cueB.target, tBlend);
  } else {
    // Monotone cubic Hermite spline across the continuous move chain
    const chainCues = sorted.slice(chain.start, chain.end + 1);
    const localIdx = cueIdx - chain.start;
    const xs = chainCues.map((c) => c.frame);
    pos0 = [0, 1, 2].map((k) =>
      evalMonotoneHermite1D(
        xs,
        chainCues.map((c) => c.position[k]),
        localIdx,
        safeFrame
      )
    );
    target0 = [0, 1, 2].map((k) =>
      evalMonotoneHermite1D(
        xs,
        chainCues.map((c) => c.target[k]),
        localIdx,
        safeFrame
      )
    );
  }

  const lensMm = resolveLensMm(cueA, cueB, chain, raw, segType);
  const isLockedShot =
    cueA.support === 'locked' && (!cueB || cueB.support === 'locked');

  const composed = isLockedShot
    ? {
        position: [...pos0],
        target: [...target0],
        adjusted: false,
        subjectIds: [],
      }
    : solveSafeComposition({
        pos0,
        target0,
        lensMm,
        aspect: camera.aspect,
        cueA,
        cueB,
        tBlend,
        actorList,
      });

  if (!isLockedShot) {
    clearForeground(groundAt, chain, sorted, composed);
  }

  // Adjacent-frame cuts strictly freeze fractional frames inside [cueA.frame, cueA.frame + 1)
  // onto cueA.frame so outgoing frames never drift past the cut boundary.
  const isAdjacentCut =
    segType === 'cut' && nextCueRaw !== null && nextCueRaw.frame - cueA.frame <= 1;
  const opFrame = isAdjacentCut ? cueA.frame : safeFrame;

  const operated = evaluateOperatorOperation({
    cueA,
    cueB,
    tBlend,
    sorted,
    segments,
    chain,
    opFrame,
    fps: safeFps,
    basePos: composed.position,
    baseTarget: composed.target,
    lensMm,
    aspect: camera.aspect,
    groundAt: isLockedShot ? null : groundAt,
  });

  applyCameraState(
    camera,
    controls,
    operated.position,
    operated.target,
    lensMm,
    operated.rollRad
  );

  const rollDeg = operated.rollRad * RAD;

  return {
    applied: true,
    mode,
    segmentType: segType,
    shotClass: cueA.shotClass,
    support: operated.support,
    intensity: operated.intensity,
    cueIndex: cueIdx,
    fps: safeFps,
    position: operated.position,
    target: operated.target,
    lensMm,
    rollDeg,
    operatorOffset: {
      position: operated.dPos,
      target: operated.dTarget,
      rollDeg,
    },
    adjusted: composed.adjusted,
    subjectIds: composed.subjectIds,
  };
}
