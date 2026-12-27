import test from 'node:test';
import assert from 'node:assert/strict';
import { register } from 'node:module';

const threeUrl = new URL('../../papercraft/studio/vendor/three.module.min.js', import.meta.url).href;
register(
  'data:text/javascript,' +
    encodeURIComponent(
      `export async function resolve(s, c, next) {
        return s === 'three' ? { shortCircuit: true, url: ${JSON.stringify(threeUrl)} } : next(s, c);
      }`
    )
);

const T = await import('../../papercraft/studio/vendor/three.module.min.js');
const { OrbitControls } = await import('../../papercraft/studio/vendor/OrbitControls.js');
const { character } = await import('../../papercraft/studio/character.mjs');
const { defaults, normalize } = await import('../../papercraft/studio/design.mjs');
const { pose } = await import('../../papercraft/studio/motion.mjs');
const { directCamera, classifyShotCue, analyzeCameraSegments } = await import('../cinematography.mjs');

const DEG = Math.PI / 180;
const RAD = 180 / Math.PI;

const ASPECTS = [
  { name: '16:9', aspect: 16 / 9 },
  { name: '9:16 portrait', aspect: 9 / 16 },
  { name: '2.82:1 ultrawide', aspect: 2.82 },
];

function makeCamera(aspect = 16 / 9) {
  const camera = new T.PerspectiveCamera(35, aspect, 0.05, 220);
  camera.filmGauge = 36;
  camera.position.set(0, 2.85, 11.4);
  camera.lookAt(0, 1.85, 0);
  camera.updateMatrixWorld(true);
  return camera;
}

function makeActor(id, settingsOverrides = {}, { x = 0, y = 0, z = 0, facingDeg = 90 } = {}) {
  const settings = normalize({ ...defaults, height: 76, head: 64, legs: 82, ...settingsOverrides });
  const rig = character(settings, () => '#d8c8b8');
  const holder = new T.Group();
  holder.name = 'Actor_' + id;
  holder.add(rig.root);
  holder.position.set(x, y, z);
  holder.rotation.y = facingDeg * DEG;
  pose(rig, 0, 'Idle', false, rig.p);
  holder.updateMatrixWorld(true);
  return { id, rig, holder };
}

function measureMatrixRollDeg(camera) {
  // Measure roll directly from camera.matrixWorld right/forward columns vs world +Y
  const right = new T.Vector3().setFromMatrixColumn(camera.matrixWorld, 0).normalize();
  const up = new T.Vector3().setFromMatrixColumn(camera.matrixWorld, 1).normalize();
  const fwd = new T.Vector3().setFromMatrixColumn(camera.matrixWorld, 2).negate().normalize();
  const levelRight = new T.Vector3().crossVectors(fwd, new T.Vector3(0, 1, 0));
  if (levelRight.lengthSq() < 1e-8) return 0;
  levelRight.normalize();
  const levelUp = new T.Vector3().crossVectors(levelRight, fwd).normalize();
  return Math.atan2(right.dot(levelUp), right.dot(levelRight)) * RAD;
}

function measureYawDeg(fromPos, toTarget) {
  return Math.atan2(toTarget[0] - fromPos[0], toTarget[2] - fromPos[2]) * RAD;
}

function span(arr) {
  return Math.max(...arr) - Math.min(...arr);
}

function maxSecondDiff(arr) {
  let worst = 0;
  for (let i = 1; i < arr.length - 1; i++) {
    const d2 = Math.abs(arr[i + 1] - 2 * arr[i] + arr[i - 1]);
    if (d2 > worst) worst = d2;
  }
  return worst;
}

function snapshotCamera(camera, controls = null) {
  return {
    pos: camera.position.toArray(),
    quat: camera.quaternion.toArray(),
    up: camera.up.toArray(),
    matrixWorld: camera.matrixWorld.toArray(),
    matrixWorldInverse: camera.matrixWorldInverse.toArray(),
    fov: camera.fov,
    controlsTarget: controls ? controls.target.toArray() : null,
  };
}

// ---------------------------------------------------------------------------
// 1. Contract parsing: cue.support & cue.intensity normalization
// ---------------------------------------------------------------------------

test('normalizes cue.support and cue.intensity cleanly with legacy fallback', () => {
  assert.equal(classifyShotCue({ shot_size: 'medium' }).support, null);
  assert.equal(classifyShotCue({ shot_size: 'medium', support: '' }).support, null);
  assert.equal(classifyShotCue({ shot_size: 'medium', support: '   ' }).support, null);
  assert.equal(classifyShotCue({ shot_size: 'medium', support: 'unknown_rig' }).support, null);

  assert.equal(classifyShotCue({ shot_size: 'medium', support: 'running' }).support, 'running');
  assert.equal(classifyShotCue({ shot_size: 'medium', support: ' Running ' }).support, 'running');
  assert.equal(classifyShotCue({ shot_size: 'medium', support: 'handheld' }).support, 'handheld');
  assert.equal(classifyShotCue({ shot_size: 'medium', support: 'dolly' }).support, 'dolly');
  assert.equal(classifyShotCue({ shot_size: 'medium', support: 'LOCKED' }).support, 'locked');

  // Intensity clamping and defaults
  const defRun = classifyShotCue({ shot_size: 'medium', support: 'running' });
  assert.ok(defRun.intensity > 0 && defRun.intensity <= 1);
  assert.equal(classifyShotCue({ shot_size: 'medium', support: 'running', intensity: 0 }).intensity, 0);
  assert.equal(classifyShotCue({ shot_size: 'medium', support: 'running', intensity: -0.4 }).intensity, 0);
  assert.equal(classifyShotCue({ shot_size: 'medium', support: 'running', intensity: 2.5 }).intensity, 1);
  assert.equal(classifyShotCue({ shot_size: 'medium', support: 'locked', intensity: 0.9 }).intensity, 0);
  assert.equal(classifyShotCue({ shot_size: 'medium', intensity: 0.9 }).intensity, 0);
});

// ---------------------------------------------------------------------------
// 2. Running operator: coherent asymmetric footfall, inertial sway, pan, roll
// ---------------------------------------------------------------------------

test('running support produces meaningful asymmetric footfall, inertial sway, pan, and subtle roll at film scale', () => {
  const camera = makeCamera(16 / 9);
  // Film-scale lateral tracking setup matching take3/project.json (~4.4u actor, ~6.9u cam dist)
  const makeRunCues = (intensity) => [
    {
      frame: 0,
      position: [1.2, 4.8, -3.4],
      target: [-4.4, 2.6, 0],
      lens_mm: 40,
      shot_size: 'medium',
      support: 'running',
      ...(intensity !== undefined ? { intensity } : {}),
    },
    {
      frame: 72,
      position: [12.55, 4.8, -3.28],
      target: [6.95, 2.45, 0.12],
      lens_mm: 40,
      shot_size: 'medium',
      support: 'running',
      ...(intensity !== undefined ? { intensity } : {}),
    },
  ];

  const cues = makeRunCues(0.75);
  const ys = [];
  const xs = [];
  const rolls = [];
  const matrixRolls = [];
  const yaws = [];

  for (let f = 0; f <= 72; f++) {
    const res = directCamera({ camera, cues, frame: f, fps: 24 });
    assert.equal(res.applied, true);
    assert.equal(res.support, 'running');
    assert.equal(res.intensity, 0.75);

    ys.push(res.operatorOffset.position[1]);
    xs.push(Math.hypot(res.operatorOffset.position[0], res.operatorOffset.position[2]));
    rolls.push(res.rollDeg);
    const matRoll = measureMatrixRollDeg(camera);
    matrixRolls.push(matRoll);
    assert.ok(
      Math.abs(matRoll - res.rollDeg) < 0.02,
      `camera.matrixWorld roll (${matRoll.toFixed(3)}°) must match reported roll (${res.rollDeg.toFixed(3)}°)`
    );

    const basePos = [0, 1, 2].map((k) => res.position[k] - res.operatorOffset.position[k]);
    const baseTgt = [0, 1, 2].map((k) => res.target[k] - res.operatorOffset.target[k]);
    yaws.push(measureYawDeg(res.position, res.target) - measureYawDeg(basePos, baseTgt));
  }

  // Meaningful film-scale motion (readable, restrained, never nauseating)
  const heightSpan = span(ys);
  const rollSpan = span(rolls);
  const yawSpan = span(yaws);
  const maxLat = Math.max(...xs);

  assert.ok(heightSpan >= 0.12 && heightSpan <= 0.35, `running height p2p=${heightSpan.toFixed(4)}u`);
  assert.ok(maxLat >= 0.06 && maxLat <= 0.25, `running lateral max=${maxLat.toFixed(4)}u`);
  assert.ok(rollSpan >= 1.2 && rollSpan <= 4.5, `running roll p2p=${rollSpan.toFixed(3)}°`);
  assert.ok(yawSpan >= 0.7 && yawSpan <= 3.5, `running pan yaw p2p=${yawSpan.toFixed(3)}°`);

  // Footfall periodicity + coherent L/R asymmetry: local minima occur roughly every ~7-10 frames
  // at 24fps (~2.5-3.2 steps/sec), and alternating dips have distinct depths (not symmetric sine).
  const minima = [];
  for (let i = 1; i < ys.length - 1; i++) {
    if (ys[i] < ys[i - 1] && ys[i] < ys[i + 1]) minima.push({ f: i, y: ys[i] });
  }
  assert.ok(minima.length >= 6 && minima.length <= 11, `expected 6..11 footfalls in 3s, got ${minima.length}`);

  let maxAltDiff = 0;
  for (let i = 0; i < minima.length - 1; i++) {
    const d = Math.abs(minima[i + 1].y - minima[i].y);
    if (d > maxAltDiff) maxAltDiff = d;
  }
  assert.ok(maxAltDiff >= 0.025, `expected asymmetric alternating footfall depths, got maxAltDiff=${maxAltDiff.toFixed(4)}`);

  // Smooth biomechanically paced motion without random per-frame noise
  assert.ok(maxSecondDiff(ys) < 0.085, `running vertical accel spike: ${maxSecondDiff(ys).toFixed(4)}`);
  assert.ok(maxSecondDiff(rolls) < 0.35, `running roll accel spike: ${maxSecondDiff(rolls).toFixed(4)}`);
  let yTurns = 0;
  for (let i = 1; i < ys.length - 1; i++) {
    if ((ys[i] - ys[i - 1]) * (ys[i + 1] - ys[i]) < 0) yTurns++;
  }
  assert.ok(yTurns <= 24, `running vertical wave has noisy per-frame reversals (${yTurns} turns in 72 frames)`);

  // Monotonic scaling with cue.intensity: 0 produces zero offset, 1.0 > 0.4 > 0
  const spanAt = (inten) => {
    const c = makeRunCues(inten);
    const vals = [];
    for (let f = 0; f <= 48; f++) {
      vals.push(directCamera({ camera, cues: c, frame: f, fps: 24 }).operatorOffset.position[1]);
    }
    return span(vals);
  };
  assert.equal(spanAt(0), 0);
  assert.ok(spanAt(0.4) > 0.05);
  assert.ok(spanAt(1.0) > spanAt(0.4) * 2.0);
});

test('running support includes restrained inertial sway on accelerating tracking moves', () => {
  const camera = makeCamera(16 / 9);
  const staticCues = [
    { frame: 0, position: [1.2, 4.8, -3.4], target: [-4.4, 2.6, 0], lens_mm: 40, shot_size: 'medium', support: 'running', intensity: 0.7 },
    { frame: 48, position: [1.2, 4.8, -3.4], target: [-4.4, 2.6, 0], lens_mm: 40, shot_size: 'medium', support: 'running', intensity: 0.7 },
  ];
  const accelCues = [
    { frame: 0, position: [1.2, 4.8, -3.4], target: [-4.4, 2.6, 0], lens_mm: 40, shot_size: 'medium', support: 'running', intensity: 0.7 },
    { frame: 48, position: [15.2, 4.8, -3.4], target: [9.6, 2.6, 0], lens_mm: 40, shot_size: 'medium', support: 'running', intensity: 0.7 },
  ];

  // Early acceleration phase (f=4) should exhibit measurable inertial offset difference vs static
  const rStatic = directCamera({ camera, cues: staticCues, frame: 4, fps: 24 });
  const rAccel = directCamera({ camera, cues: accelCues, frame: 4, fps: 24 });
  const delta = Math.hypot(
    rAccel.operatorOffset.position[0] - rStatic.operatorOffset.position[0],
    rAccel.operatorOffset.position[1] - rStatic.operatorOffset.position[1],
    rAccel.operatorOffset.position[2] - rStatic.operatorOffset.position[2]
  );
  assert.ok(delta > 0.015 && delta < 0.25, `expected restrained inertial delta, got ${delta.toFixed(4)}u`);
});

// ---------------------------------------------------------------------------
// 3. Handheld body drift vs steady dolly vs running hierarchy
// ---------------------------------------------------------------------------

test('handheld body drift and steady dolly are physically distinct and properly ordered in stability', () => {
  const camera = makeCamera(16 / 9);
  const makeMoving = (support, intensity) => [
    { frame: 0, position: [1.2, 4.0, -4.0], target: [-4.0, 2.5, 0], lens_mm: 40, shot_size: 'medium', support, intensity },
    { frame: 96, position: [11.2, 4.0, -4.0], target: [6.0, 2.5, 0], lens_mm: 40, shot_size: 'medium', support, intensity },
  ];

  const statsFor = (cues) => {
    const ys = [];
    const xs = [];
    const rolls = [];
    let yTurns = 0;
    for (let f = 0; f <= 96; f++) {
      const r = directCamera({ camera, cues, frame: f, fps: 24 });
      ys.push(r.operatorOffset.position[1]);
      xs.push(r.operatorOffset.position[0]);
      rolls.push(r.rollDeg);
    }
    for (let i = 1; i < ys.length - 1; i++) {
      if ((ys[i] - ys[i - 1]) * (ys[i + 1] - ys[i]) < 0) yTurns++;
    }
    return {
      ySpan: span(ys),
      xSpan: span(xs),
      rollSpan: span(rolls),
      maxAbsRoll: Math.max(...rolls.map(Math.abs)),
      yTurns,
      yJerk: maxSecondDiff(ys),
    };
  };

  const dolly = statsFor(makeMoving('dolly', 0.5));
  const handheld = statsFor(makeMoving('handheld', 0.6));
  const running = statsFor(makeMoving('running', 0.7));

  // Dolly: strictly zero roll, rock-steady compared to handheld & running
  assert.equal(dolly.maxAbsRoll, 0, 'dolly must maintain strictly level horizon (zero roll)');
  assert.ok(dolly.ySpan < handheld.ySpan * 0.25, `dolly (${dolly.ySpan.toFixed(4)}) must be much steadier than handheld (${handheld.ySpan.toFixed(4)})`);
  assert.ok(dolly.xSpan < handheld.xSpan * 0.65, `dolly lateral (${dolly.xSpan.toFixed(4)}) must stay restrained vs handheld (${handheld.xSpan.toFixed(4)})`);

  // Handheld: clearly alive organic body drift, slower and gentler than running footfall
  assert.ok(handheld.ySpan >= 0.04 && handheld.ySpan < running.ySpan * 0.75);
  assert.ok(handheld.rollSpan >= 0.35 && handheld.rollSpan < running.rollSpan * 0.7);
  assert.ok(handheld.yTurns < running.yTurns, `handheld slow drift (${handheld.yTurns} turns) must be lower cadence than running (${running.yTurns} turns)`);
  assert.ok(handheld.yJerk < 0.015, `handheld must be smooth without noise (jerk=${handheld.yJerk.toFixed(5)})`);

  // Parked handheld still breathes organically, whereas parked dolly is completely steady
  const parkedHandheld = [
    { frame: 0, position: [0, 3.1, -4.0], target: [0, 3.2, 0], lens_mm: 50, shot_size: 'close_up', support: 'handheld', intensity: 0.6 },
    { frame: 72, position: [0, 3.1, -4.0], target: [0, 3.2, 0], lens_mm: 50, shot_size: 'close_up', support: 'handheld', intensity: 0.6 },
  ];
  const parkedDolly = parkedHandheld.map((c) => ({ ...c, support: 'dolly', intensity: 0.6 }));
  const hhParked = statsFor(parkedHandheld);
  const dlParked = statsFor(parkedDolly);
  assert.ok(hhParked.xSpan > 0.035 && hhParked.ySpan > 0.025, 'parked handheld must show organic body drift');
  assert.equal(dlParked.xSpan, 0, 'parked dolly must remain rock-steady');
  assert.equal(dlParked.ySpan, 0, 'parked dolly must remain rock-steady');
  assert.equal(dlParked.maxAbsRoll, 0);
});

// ---------------------------------------------------------------------------
// 4. FPS awareness & seek determinism (no random noise, no stateful drift)
// ---------------------------------------------------------------------------

test('operator motion is FPS-aware and bit-for-bit seek deterministic', () => {
  const cam24 = makeCamera(16 / 9);
  const cam60 = makeCamera(16 / 9);

  for (const support of ['running', 'handheld', 'dolly']) {
    const cues24 = [
      { frame: 0, position: [1, 4.2, -4], target: [-4, 2.5, 0], lens_mm: 35, shot_size: 'medium', support, intensity: 0.7 },
      { frame: 48, position: [11, 4.2, -4], target: [6, 2.5, 0], lens_mm: 35, shot_size: 'medium', support, intensity: 0.7 },
    ];
    const cues60 = [
      { frame: 0, position: [1, 4.2, -4], target: [-4, 2.5, 0], lens_mm: 35, shot_size: 'medium', support, intensity: 0.7 },
      { frame: 120, position: [11, 4.2, -4], target: [6, 2.5, 0], lens_mm: 35, shot_size: 'medium', support, intensity: 0.7 },
    ];

    // Matching physical timestamps t = 0.25s, 0.5s, 1.0s, 1.5s, 2.0s must match across 24fps and 60fps
    for (const sec of [0.25, 0.5, 1.0, 1.5, 2.0]) {
      const r24 = directCamera({ camera: cam24, cues: cues24, frame: sec * 24, fps: 24 });
      const r60 = directCamera({ camera: cam60, cues: cues60, frame: sec * 60, fps: 60 });
      for (let k = 0; k < 3; k++) {
        assert.ok(
          Math.abs(r24.position[k] - r60.position[k]) < 1e-4,
          `${support} t=${sec}s pos[${k}] differed across 24fps vs 60fps: ${r24.position[k]} vs ${r60.position[k]}`
        );
        assert.ok(
          Math.abs(r24.target[k] - r60.target[k]) < 1e-4,
          `${support} t=${sec}s tgt[${k}] differed across 24fps vs 60fps`
        );
      }
      assert.ok(
        Math.abs(r24.rollDeg - r60.rollDeg) < 1e-4,
        `${support} t=${sec}s roll differed across 24fps vs 60fps: ${r24.rollDeg} vs ${r60.rollDeg}`
      );
    }

    // Linear sequential playback vs scrambled seek order must be bit-for-bit identical
    const controls = new OrbitControls(cam24, null);
    const linear = new Map();
    for (let f = 0; f <= 48; f++) {
      directCamera({ camera: cam24, controls, cues: cues24, frame: f, fps: 24 });
      linear.set(f, snapshotCamera(cam24, controls));
    }

    const seekOrder = [48, 0, 31, 12, 47, 5, 24, 19, 31, 0, 48, 12];
    for (const f of seekOrder) {
      directCamera({ camera: cam24, controls, cues: cues24, frame: f, fps: 24 });
      assert.deepEqual(
        snapshotCamera(cam24, controls),
        linear.get(f),
        `${support}: seek to frame ${f} did not match linear playback`
      );
    }
  }
});

// ---------------------------------------------------------------------------
// 5. Cuts, adjacent-frame cuts, multi-keyframe chains & zero cross-cut drift
// ---------------------------------------------------------------------------

test('adjacent-frame cuts reset cleanly with zero cross-cut drift and smooth multi-keyframe continuity', () => {
  const camera = makeCamera(16 / 9);
  const shot1 = [
    { frame: 0, position: [1.2, 4.8, -3.4], target: [-4.4, 2.6, 0], lens_mm: 40, shot_size: 'medium', support: 'running', intensity: 0.85 },
    { frame: 24, position: [6.5, 4.8, -3.4], target: [0.9, 2.6, 0], lens_mm: 40, shot_size: 'medium', support: 'running', intensity: 0.85 },
    { frame: 47, position: [11.8, 4.8, -3.3], target: [6.2, 2.5, 0.1], lens_mm: 40, shot_size: 'medium', support: 'running', intensity: 0.85 },
  ];
  const shot2 = [
    { frame: 48, position: [10.0, 3.0, 7.4], target: [8.15, 2.15, 0.15], lens_mm: 28, shot_size: 'wide', support: 'locked' },
    { frame: 71, position: [10.0, 3.0, 7.4], target: [8.15, 2.15, 0.15], lens_mm: 28, shot_size: 'wide', support: 'locked' },
  ];
  const shot3 = [
    { frame: 72, position: [4.5, 3.45, -1.0], target: [8.0, 3.42, 0], lens_mm: 55, shot_size: 'close_up', support: 'handheld', intensity: 0.5 },
    { frame: 96, position: [4.5, 3.45, -1.0], target: [8.0, 3.42, 0], lens_mm: 55, shot_size: 'close_up', support: 'handheld', intensity: 0.5 },
  ];

  const fullCues = [...shot1, ...shot2, ...shot3];

  // Continuous running chain across interior cue f=24 and outgoing frame f=47 has zero phase jump
  const r23 = directCamera({ camera, cues: fullCues, frame: 23, fps: 24 });
  const r24 = directCamera({ camera, cues: fullCues, frame: 24, fps: 24 });
  const r25 = directCamera({ camera, cues: fullCues, frame: 25, fps: 24 });
  assert.ok(Math.abs(r24.rollDeg - r23.rollDeg) < 0.6, 'no roll jump at interior keyframe f=24');
  assert.ok(Math.abs(r25.rollDeg - r24.rollDeg) < 0.6, 'no roll jump leaving interior keyframe f=24');

  const r46 = directCamera({ camera, cues: fullCues, frame: 46, fps: 24 });
  const r47 = directCamera({ camera, cues: fullCues, frame: 47, fps: 24 });
  assert.ok(Math.abs(r47.rollDeg - r46.rollDeg) < 0.6, 'outgoing cut frame f=47 stays continuous with f=46');

  // Fractional frame inside adjacent-frame cut [47, 48) strictly holds f=47
  const r475 = directCamera({ camera, cues: fullCues, frame: 47.5, fps: 24 });
  assert.equal(r475.segmentType, 'cut');
  assert.deepEqual(r475.position, r47.position);
  assert.deepEqual(r475.target, r47.target);
  assert.equal(r475.rollDeg, r47.rollDeg);

  // Frame 48 snaps immediately to locked shot 2 with zero residual roll or offset
  const r48 = directCamera({ camera, cues: fullCues, frame: 48, fps: 24 });
  assert.equal(r48.support, 'locked');
  assert.equal(r48.rollDeg, 0);
  assert.ok(Math.abs(measureMatrixRollDeg(camera)) < 1e-6, 'locked frame after rolled running cut must have zero matrix roll');
  assert.deepEqual(r48.position, [10.0, 3.0, 7.4]);
  assert.deepEqual(r48.target, [8.15, 2.15, 0.15]);
  assert.deepEqual(camera.up.toArray(), [0, 1, 0]);

  // Zero cross-cut drift: Shot 3 evaluated in fullCues vs standalone shot3 produces identical poses
  for (let f = 72; f <= 96; f += 4) {
    const inSequence = directCamera({ camera, cues: fullCues, frame: f, fps: 24 });
    const standalone = directCamera({ camera, cues: shot3, frame: f, fps: 24 });
    assert.deepEqual(inSequence.position, standalone.position, `cross-cut drift on shot 3 position at f=${f}`);
    assert.deepEqual(inSequence.target, standalone.target, `cross-cut drift on shot 3 target at f=${f}`);
    assert.equal(inSequence.rollDeg, standalone.rollDeg, `cross-cut drift on shot 3 roll at f=${f}`);
  }
});

test('continuous support transition (running -> handheld) blends without pop', () => {
  const camera = makeCamera(16 / 9);
  const cues = [
    { frame: 0, position: [1, 3.8, -4], target: [-3, 2.5, 0], lens_mm: 35, shot_size: 'medium', support: 'running', intensity: 0.7 },
    { frame: 48, position: [7, 3.8, -4], target: [3, 2.5, 0], lens_mm: 35, shot_size: 'medium', support: 'handheld', intensity: 0.4 },
  ];
  let prev = null;
  for (let f = 0; f <= 48; f++) {
    const r = directCamera({ camera, cues, frame: f, fps: 24 });
    if (prev) {
      const step = Math.hypot(
        r.position[0] - prev.position[0],
        r.position[1] - prev.position[1],
        r.position[2] - prev.position[2]
      );
      assert.ok(step < 0.35, `pop detected during running->handheld blend at f=${f}: step=${step.toFixed(3)}`);
      assert.ok(Math.abs(r.rollDeg - prev.rollDeg) < 0.7, `roll pop at f=${f}`);
    }
    prev = r;
  }
});

// ---------------------------------------------------------------------------
// 6. Truly fixed locked lens: pass-by shots & low inserts (no recenter/lift)
// ---------------------------------------------------------------------------

test('locked lens stays truly fixed on intentional subject pass-by without recentering or lifting', () => {
  const actor = makeActor('runner', {}, { x: -10, y: 0, z: 0, facingDeg: 90 });
  const actors = new Map([[actor.id, { rig: actor.rig, holder: actor.holder }]]);
  const groundAt = (x, z) => (z > 1.0 ? 0.45 + 0.08 * Math.sin(x) : 0);

  // Roadside locked pass-by with shot_size='full' (which would normally auto-frame and chase!)
  const passByCues = [
    { frame: 0, position: [0.0, 2.1, 4.2], target: [0.0, 2.0, 0.0], lens_mm: 35, shot_size: 'full', support: 'locked' },
    { frame: 48, position: [0.0, 2.1, 4.2], target: [0.0, 2.0, 0.0], lens_mm: 35, shot_size: 'full', support: 'locked' },
  ];

  for (const { name: aspectName, aspect } of ASPECTS) {
    const camera = makeCamera(aspect);
    const controls = new OrbitControls(camera, null);
    let baseline = null;

    for (let f = 0; f <= 48; f += 3) {
      // Actor sprints from x = -10 (off-screen left) past x = 0 to x = +10 (off-screen right)
      const x = -10 + (20 * f) / 48;
      actor.holder.position.set(x, 0, 0);
      pose(actor.rig, f / 24, 'Run', false, actor.rig.p);
      actor.holder.updateMatrixWorld(true);

      const res = directCamera({ camera, controls, cues: passByCues, frame: f, fps: 24, actors, groundAt });
      assert.equal(res.applied, true);
      assert.equal(res.support, 'locked');
      assert.equal(res.adjusted, false, `${aspectName} f=${f}: locked pass-by must not auto-frame`);
      assert.deepEqual(res.position, [0.0, 2.1, 4.2]);
      assert.deepEqual(res.target, [0.0, 2.0, 0.0]);
      assert.equal(res.rollDeg, 0);

      const snap = snapshotCamera(camera, controls);
      if (!baseline) baseline = snap;
      else assert.deepEqual(snap, baseline, `${aspectName} f=${f}: locked camera drifted during pass-by`);
    }
  }

  // Low-to-ground locked insert (boots/gravel at y=0.22u) with sloped foreground terrain & nearby actor
  const lowInsertCues = [
    { frame: 0, position: [0.6, 0.22, 1.9], target: [0.0, 0.18, 0.0], lens_mm: 50, shot_size: 'close_up', support: 'locked', intensity: 1.0 },
  ];
  const camera = makeCamera(16 / 9);
  actor.holder.position.set(0.0, 0.0, 0.0);
  actor.holder.updateMatrixWorld(true);
  for (const f of [0, 12, 24]) {
    const res = directCamera({ camera, cues: lowInsertCues, frame: f, fps: 24, actors, groundAt });
    assert.equal(res.support, 'locked');
    assert.equal(res.adjusted, false);
    assert.deepEqual(res.position, [0.6, 0.22, 1.9], 'low locked insert must keep exact low height');
    assert.deepEqual(res.target, [0.0, 0.18, 0.0]);
    assert.equal(res.rollDeg, 0);
  }
});

test('locked shot holds fixed until a different subsequent setup even without an adjacent cut cue', () => {
  const camera = makeCamera(16 / 9);
  const cues = [
    { frame: 0, position: [10, 3, 7.4], target: [8.15, 2.15, 0.15], lens_mm: 28, shot_size: 'wide', support: 'locked' },
    { frame: 36, position: [4.5, 3.45, -1], target: [8.0, 3.42, 0], lens_mm: 55, shot_size: 'close_up', support: 'handheld', intensity: 0.5 },
  ];

  const analysis = analyzeCameraSegments(cues);
  assert.equal(analysis.segments[0].type, 'hold');

  for (const f of [0, 12, 24, 35]) {
    const r = directCamera({ camera, cues, frame: f, fps: 24 });
    assert.equal(r.support, 'locked');
    assert.deepEqual(r.position, [10, 3, 7.4]);
    assert.deepEqual(r.target, [8.15, 2.15, 0.15]);
    assert.equal(r.rollDeg, 0);
  }

  const r36 = directCamera({ camera, cues, frame: 36, fps: 24 });
  assert.equal(r36.support, 'handheld');
});

// ---------------------------------------------------------------------------
// 7. Preservation of manual mode, legacy/old shots & normal safety framing
// ---------------------------------------------------------------------------

test('preserves manual autonomy and leaves legacy/old shots (including take3) completely unchanged', () => {
  const camera = makeCamera(16 / 9);
  const controls = new OrbitControls(camera, null);
  camera.position.set(2.5, 3.3, 8.8);
  controls.target.set(0.4, 1.9, -0.2);
  controls.update();
  const initSnap = snapshotCamera(camera, controls);

  // autoCamera=false ignores cues even with support='running'
  const runCues = [
    { frame: 0, position: [1, 4, -3], target: [-4, 2.5, 0], lens_mm: 35, shot_size: 'medium', support: 'running', intensity: 0.9 },
  ];
  let res = directCamera({ camera, controls, cues: runCues, frame: 10, fps: 24, autoCamera: false });
  assert.equal(res.applied, false);
  assert.deepEqual(snapshotCamera(camera, controls), initSnap);

  // shot_size='manual' ignores support='running'
  const manualCues = [{ ...runCues[0], shot_size: 'manual' }];
  res = directCamera({ camera, controls, cues: manualCues, frame: 10, fps: 24 });
  assert.equal(res.applied, false);
  assert.equal(res.reason, 'manual_cue');
  assert.deepEqual(snapshotCamera(camera, controls), initSnap);

  // Missing support vs empty string support produce identical legacy output with zero roll/offset
  const legacyMissing = [
    { frame: 0, position: [1.2, 4.8, -3.4], target: [-4.4, 2.6, 0], lens_mm: 40, shot_size: 'medium' },
    { frame: 48, position: [9.2, 4.8, -3.4], target: [3.6, 2.6, 0], lens_mm: 40, shot_size: 'medium' },
  ];
  const legacyEmpty = legacyMissing.map((c) => ({ ...c, support: '', intensity: 0.9 }));

  for (const f of [0, 12, 24, 36, 48]) {
    const rA = directCamera({ camera, cues: legacyMissing, frame: f, fps: 24 });
    const rB = directCamera({ camera, cues: legacyEmpty, frame: f, fps: 24 });
    assert.equal(rA.support, null);
    assert.equal(rB.support, null);
    assert.equal(rA.rollDeg, 0);
    assert.deepEqual(rA.operatorOffset.position, [0, 0, 0]);
    assert.deepEqual(rA.operatorOffset.target, [0, 0, 0]);
    assert.deepEqual(rA.position, rB.position);
    assert.deepEqual(rA.target, rB.target);
    assert.equal(rA.lensMm, rB.lensMm);
  }

  // An old edit can include an adjacent-frame hard cut, with no support
  // metadata on either side of it. Test it even on a fresh checkout.
  const cues = [...legacyMissing,
    { frame: 49, position: [-3,3.4,7], target: [0,2.4,0], lens_mm: 35, shot_size: 'close_up' },
    { frame: 92, position: [-3,3.4,5], target: [0,2.4,0], lens_mm: 35, shot_size: 'close_up' },
  ];
  for (const f of [0, 10, 47, 48, 49, 50, 78, 92]) {
    const r = directCamera({ camera, cues, frame: f, fps: 24 });
    assert.equal(r.applied, true);
    assert.equal(r.support, null);
    assert.equal(r.intensity, 0);
    assert.equal(r.rollDeg, 0);
    assert.deepEqual(r.operatorOffset.position, [0, 0, 0]);
    assert.deepEqual(r.operatorOffset.target, [0, 0, 0]);
  }
});

test('normal tracking with running, handheld, and dolly respects aspect-aware safety framing', () => {
  const actor = makeActor('devon', { height: 85, head: 70, legs: 82 }, { x: 0, y: 0, z: -6, facingDeg: 0 });
  const actors = new Map([[actor.id, { rig: actor.rig, holder: actor.holder }]]);

  for (const { name: aspectName, aspect } of ASPECTS) {
    for (const support of ['running', 'handheld', 'dolly']) {
      const camera = makeCamera(aspect);
      const cues = [
        { frame: 0, position: [4.2, 2.2, -9], target: [0, 2.0, -6], lens_mm: 35, shot_size: 'medium_tracking', support, intensity: 1.0 },
        { frame: 48, position: [4.2, 2.2, 3], target: [0, 2.0, 6], lens_mm: 35, shot_size: 'medium_tracking', support, intensity: 1.0 },
      ];

      for (let f = 0; f <= 48; f += 4) {
        const u = f / 48;
        const s = u * u * (3 - 2 * u);
        actor.holder.position.set(0, 0, -6 + 12 * s);
        pose(actor.rig, f / 24, 'Run', false, actor.rig.p);
        actor.holder.updateMatrixWorld(true);

        const res = directCamera({ camera, cues, frame: f, fps: 24, actors });
        assert.equal(res.lensMm, 35, `${aspectName}/${support}: prime lens must stay locked`);

        const headBox = new T.Box3().setFromObject(actor.rig.head);
        const headCenter = new T.Vector3();
        actor.rig.head.getWorldPosition(headCenter);
        const crown = new T.Vector3(headCenter.x, headBox.max.y, headCenter.z);
        const pCrown = crown.clone().project(camera);
        const pHead = headCenter.clone().project(camera);

        assert.ok(
          pCrown.y <= 0.94 && pCrown.y >= -0.65,
          `${aspectName}/${support} f=${f}: crown clipped (ndcY=${pCrown.y.toFixed(3)})`
        );
        assert.ok(
          Math.abs(pHead.x) <= 0.92 && pHead.y <= 0.85 && pHead.y >= -0.75,
          `${aspectName}/${support} f=${f}: face out of safe box (ndc=${pHead.x.toFixed(2)}, ${pHead.y.toFixed(2)})`
        );
      }
    }
  }
});

// ---------------------------------------------------------------------------
// 8. Three.js camera matrices & OrbitControls settling (live & offline films)
// ---------------------------------------------------------------------------

test('settles Three.js camera matrices and OrbitControls cleanly for live and offline films', () => {
  const camera = makeCamera(16 / 9);
  const controls = new OrbitControls(camera, null);
  let changeEvents = 0;
  controls.addEventListener('change', () => {
    changeEvents += 1;
  });

  // Deliberately tilt camera.up beforehand to verify directCamera resets it cleanly
  camera.up.set(0.3, 0.95, 0.1).normalize();

  const cues = [
    { frame: 0, position: [2, 4.0, -5], target: [-3, 2.5, 0], lens_mm: 40, shot_size: 'medium', support: 'running', intensity: 0.9 },
    { frame: 23, position: [7, 4.0, -5], target: [2, 2.5, 0], lens_mm: 40, shot_size: 'medium', support: 'running', intensity: 0.9 },
    { frame: 24, position: [0, 3.0, 8], target: [0, 2.2, 0], lens_mm: 50, shot_size: 'close_up', support: 'locked' },
  ];

  // Live playback frame with active roll
  const r10 = directCamera({ camera, controls, cues, frame: 10, fps: 24 });
  assert.equal(changeEvents, 0, 'directCamera must not trigger OrbitControls change loop');
  assert.deepEqual(camera.up.toArray(), [0, 1, 0], 'camera.up must stay world +Y');
  assert.deepEqual(controls.target.toArray(), r10.target);
  assert.deepEqual(camera.position.toArray(), r10.position);

  // Verify actual Three.js matrices (matrix, matrixWorld, matrixWorldInverse, projectionMatrix)
  const expectedInv = camera.matrixWorld.clone().invert();
  for (let i = 0; i < 16; i++) {
    assert.ok(
      Math.abs(camera.matrixWorldInverse.elements[i] - expectedInv.elements[i]) < 1e-6,
      `matrixWorldInverse[${i}] stale after directCamera`
    );
  }
  const tgtProjected = new T.Vector3(...r10.target).project(camera);
  assert.ok(Math.abs(tgtProjected.x) < 1e-5 && Math.abs(tgtProjected.y) < 1e-5, 'target must project to screen center');
  assert.ok(Math.abs(measureMatrixRollDeg(camera) - r10.rollDeg) < 0.02);

  // Live handoff to OrbitControls.update() settles cleanly from exact camera/target without jump or stale tilt
  const posBefore = camera.position.clone();
  const tgtBefore = controls.target.clone();
  controls.update();
  // OrbitControls.update() updates camera.quaternion via lookAt() and relies on the next render() for matrixWorld
  const handoffRight = new T.Vector3(1, 0, 0).applyQuaternion(camera.quaternion);
  assert.ok(Math.abs(handoffRight.y) < 1e-5, 'OrbitControls.update should settle camera.quaternion to level horizon');
  camera.updateMatrixWorld(true);
  assert.ok(camera.position.distanceTo(posBefore) < 1e-6, 'OrbitControls.update jumped camera position on handoff');
  assert.ok(controls.target.distanceTo(tgtBefore) < 1e-6, 'OrbitControls.update jumped controls target on handoff');
  assert.deepEqual(camera.up.toArray(), [0, 1, 0]);
  assert.ok(Math.abs(measureMatrixRollDeg(camera)) < 1e-5, 'OrbitControls.update should settle to level horizon');

  // Offline mode (controls=null) on cut to locked frame 24 settles exact matrices
  const offlineCam = makeCamera(16 / 9);
  directCamera({ camera: offlineCam, controls: null, cues, frame: 10, fps: 24 });
  const r24 = directCamera({ camera: offlineCam, controls: null, cues, frame: 24, fps: 24 });
  assert.deepEqual(offlineCam.position.toArray(), [0, 3.0, 8]);
  assert.equal(r24.rollDeg, 0);
  assert.ok(Math.abs(measureMatrixRollDeg(offlineCam)) < 1e-6);
  const offlineProj = new T.Vector3(0, 2.2, 0).project(offlineCam);
  assert.ok(Math.abs(offlineProj.x) < 1e-5 && Math.abs(offlineProj.y) < 1e-5);
});
