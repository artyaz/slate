// Reusable deterministic locomotion, trajectory sampling, clip blending,
// secondary weight-transfer dynamics, and ground-contact 2-bone leg IK
// for Slate Studio Papercraft rigs.
//
// Zero external imports: works natively in both browser ES modules (with or
// without importmap) and standalone Node.js test harnesses.

import {
  normalizeStops,
  stopLocomotionDampAt,
  stopPhaseBreaks,
  evaluateDirectedStop,
} from './braking-stop.mjs';

const DEG = Math.PI / 180;
const RAD = 180 / Math.PI;
const TAU = Math.PI * 2;

export const ACTION_DURATIONS = Object.freeze({
  Idle: 4.0,
  Wave: 3.2,
  Walk: 1.24,
  Run: 0.68,
  Dance: 2.6,
  Jump: 1.65,
  Curious: 4.4,
  Story: 5.2,
  Gasp: 3.4,
  Wink: 2.6,
});

const LOCOMOTION_ACTIONS = new Set(['Walk', 'Run']);

// 8-point Gauss-Legendre quadrature nodes and weights on [0, 1]
// (exact for polynomials up to degree 15).
const GL8_T = [
  0.019855071751231884,
  0.10166676129318663,
  0.2372337950418355,
  0.4082826787521751,
  0.5917173212478249,
  0.7627662049581645,
  0.8983332387068134,
  0.9801449282487681,
];
const GL8_W = [
  0.05061426814518813,
  0.11119051722668723,
  0.15685332293894364,
  0.18134189168918098,
  0.18134189168918098,
  0.15685332293894364,
  0.11119051722668723,
  0.05061426814518813,
];

// ============================================================================
// Pure Math & 3D Quaternion / Matrix Utilities
// ============================================================================

function clamp(x, lo = 0, hi = 1) {
  return Math.max(lo, Math.min(hi, x));
}

function lerp(a, b, t) {
  return a + (b - a) * t;
}

function smoothstep(x) {
  const t = clamp(x, 0, 1);
  return t * t * (3 - 2 * t);
}

function isFiniteNum(v) {
  return typeof v === 'number' && Number.isFinite(v);
}

function wrapAngleDeg(deg) {
  let a = ((deg + 180) % 360 + 360) % 360 - 180;
  if (a <= -180) a += 360;
  return a;
}

function deltaAngleDeg(fromDeg, toDeg) {
  return ((toDeg - fromDeg + 540) % 360 + 360) % 360 - 180;
}

export function isLocomotionAction(name) {
  return LOCOMOTION_ACTIONS.has(name);
}

function resolveActionName(name) {
  return name && Object.prototype.hasOwnProperty.call(ACTION_DURATIONS, name) ? name : 'Idle';
}

function qNorm(q) {
  const l = Math.hypot(q[0], q[1], q[2], q[3]);
  if (l < 1e-12) return [0, 0, 0, 1];
  return [q[0] / l, q[1] / l, q[2] / l, q[3] / l];
}

function qMul(a, b) {
  const [ax, ay, az, aw] = a;
  const [bx, by, bz, bw] = b;
  return [
    aw * bx + ax * bw + ay * bz - az * by,
    aw * by - ax * bz + ay * bw + az * bx,
    aw * bz + ax * by - ay * bx + az * bw,
    aw * bw - ax * bx - ay * by - az * bz,
  ];
}

function qConj(q) {
  return [-q[0], -q[1], -q[2], q[3]];
}

function qFromAxisAngle(ax, ay, az, rad) {
  const half = rad * 0.5;
  const s = Math.sin(half);
  return [ax * s, ay * s, az * s, Math.cos(half)];
}

function qSlerp(a, b, t) {
  let [ax, ay, az, aw] = a;
  let [bx, by, bz, bw] = b;
  let dot = ax * bx + ay * by + az * bz + aw * bw;
  if (dot < 0) {
    dot = -dot;
    bx = -bx;
    by = -by;
    bz = -bz;
    bw = -bw;
  }
  if (dot > 0.9995) {
    return qNorm([
      ax + (bx - ax) * t,
      ay + (by - ay) * t,
      az + (bz - az) * t,
      aw + (bw - aw) * t,
    ]);
  }
  const theta = Math.acos(clamp(dot, -1, 1));
  const sinT = Math.sin(theta);
  const w0 = Math.sin((1 - t) * theta) / sinT;
  const w1 = Math.sin(t * theta) / sinT;
  return [
    ax * w0 + bx * w1,
    ay * w0 + by * w1,
    az * w0 + bz * w1,
    aw * w0 + bw * w1,
  ];
}

// Convert right-handed orthonormal basis columns (X, Y, Z) to unit quaternion [x, y, z, w].
function qFromBasis(xAxis, yAxis, zAxis) {
  const m00 = xAxis[0], m01 = yAxis[0], m02 = zAxis[0];
  const m10 = xAxis[1], m11 = yAxis[1], m12 = zAxis[1];
  const m20 = xAxis[2], m21 = yAxis[2], m22 = zAxis[2];
  const trace = m00 + m11 + m22;
  let x, y, z, w;
  if (trace > 0) {
    const s = 0.5 / Math.sqrt(trace + 1.0);
    w = 0.25 / s;
    x = (m21 - m12) * s;
    y = (m02 - m20) * s;
    z = (m10 - m01) * s;
  } else if (m00 > m11 && m00 > m22) {
    const s = 2.0 * Math.sqrt(Math.max(1e-12, 1.0 + m00 - m11 - m22));
    w = (m21 - m12) / s;
    x = 0.25 * s;
    y = (m01 + m10) / s;
    z = (m02 + m20) / s;
  } else if (m11 > m22) {
    const s = 2.0 * Math.sqrt(Math.max(1e-12, 1.0 + m11 - m00 - m22));
    w = (m02 - m20) / s;
    x = (m01 + m10) / s;
    y = 0.25 * s;
    z = (m12 + m21) / s;
  } else {
    const s = 2.0 * Math.sqrt(Math.max(1e-12, 1.0 + m22 - m00 - m11));
    w = (m10 - m01) / s;
    x = (m02 + m20) / s;
    y = (m12 + m21) / s;
    z = 0.25 * s;
  }
  return qNorm([x, y, z, w]);
}

function v3Cross(a, b) {
  return [
    a[1] * b[2] - a[2] * b[1],
    a[2] * b[0] - a[0] * b[2],
    a[0] * b[1] - a[1] * b[0],
  ];
}

function v3Norm(v, fallback = [0, 1, 0]) {
  const l = Math.hypot(v[0], v[1], v[2]);
  if (l < 1e-12) return fallback;
  return [v[0] / l, v[1] / l, v[2] / l];
}

function mat4Pos(obj) {
  const e = obj.matrixWorld.elements;
  return [e[12], e[13], e[14]];
}

// Extract unit world rotation quaternion from an Object3D's matrixWorld (handles scale).
function mat4Quat(obj) {
  const e = obj.matrixWorld.elements;
  const sx = Math.hypot(e[0], e[1], e[2]) || 1;
  const sy = Math.hypot(e[4], e[5], e[6]) || 1;
  const sz = Math.hypot(e[8], e[9], e[10]) || 1;
  // Detect reflection
  const det =
    e[0] * (e[5] * e[10] - e[6] * e[9]) -
    e[4] * (e[1] * e[10] - e[2] * e[9]) +
    e[8] * (e[1] * e[6] - e[2] * e[5]);
  const signX = det < 0 ? -sx : sx;
  return qFromBasis(
    [e[0] / signX, e[1] / signX, e[2] / signX],
    [e[4] / sy, e[5] / sy, e[6] / sy],
    [e[8] / sz, e[9] / sz, e[10] / sz]
  );
}

// Transform a world point into an Object3D's local space using inverse(matrixWorld).
function worldToLocalPoint(obj, worldPt) {
  const e = obj.matrixWorld.elements;
  const px = worldPt[0] - e[12];
  const py = worldPt[1] - e[13];
  const pz = worldPt[2] - e[14];
  // Invert upper-left 3x3 (supports rotation + arbitrary scale)
  const a00 = e[0], a01 = e[4], a02 = e[8];
  const a10 = e[1], a11 = e[5], a12 = e[9];
  const a20 = e[2], a21 = e[6], a22 = e[10];
  const c00 = a11 * a22 - a12 * a21;
  const c01 = -(a10 * a22 - a12 * a20);
  const c02 = a10 * a21 - a11 * a20;
  const det = a00 * c00 + a01 * c01 + a02 * c02;
  if (Math.abs(det) < 1e-12) return [px, py, pz];
  const invDet = 1 / det;
  const c10 = -(a01 * a22 - a02 * a21);
  const c11 = a00 * a22 - a02 * a20;
  const c12 = -(a00 * a21 - a01 * a20);
  const c20 = a01 * a12 - a02 * a11;
  const c21 = -(a00 * a12 - a02 * a10);
  const c22 = a00 * a11 - a01 * a10;
  return [
    (c00 * px + c10 * py + c20 * pz) * invDet,
    (c01 * px + c11 * py + c21 * pz) * invDet,
    (c02 * px + c12 * py + c22 * pz) * invDet,
  ];
}

// ============================================================================
// Cubic Hermite & Monotone PCHIP Interpolation
// ============================================================================

function evalHermite(p0, p1, m0, m1, h, u) {
  const u2 = u * u;
  const u3 = u2 * u;
  const h00 = 2 * u3 - 3 * u2 + 1;
  const h10 = u3 - 2 * u2 + u;
  const h01 = -2 * u3 + 3 * u2;
  const h11 = u3 - u2;
  return h00 * p0 + h10 * h * m0 + h01 * p1 + h11 * h * m1;
}

function evalHermiteDeriv(p0, p1, m0, m1, h, u) {
  if (h <= 1e-9) return 0;
  const u2 = u * u;
  const dh00 = 6 * u2 - 6 * u;
  const dh10 = 3 * u2 - 4 * u + 1;
  const dh01 = -6 * u2 + 6 * u;
  const dh11 = 3 * u2 - 2 * u;
  return (dh00 * p0 + dh01 * p1) / h + dh10 * m0 + dh11 * m1;
}

// Fritsch-Carlson monotone cubic Hermite (PCHIP) tangents for scalar channels.
// Guarantees zero overshoot, exact flatness on holds, and C1 continuity on arcs.
function computePchipTangents(times, values, zeroEndpoints = true) {
  const n = times.length;
  const m = new Array(n).fill(0);
  if (n < 2) return m;

  const h = new Array(n - 1);
  const d = new Array(n - 1);
  for (let i = 0; i < n - 1; i++) {
    h[i] = Math.max(1e-6, times[i + 1] - times[i]);
    d[i] = (values[i + 1] - values[i]) / h[i];
  }

  for (let i = 1; i < n - 1; i++) {
    if (d[i - 1] * d[i] <= 0 || Math.abs(d[i - 1]) < 1e-9 || Math.abs(d[i]) < 1e-9) {
      m[i] = 0;
    } else {
      const w1 = 2 * h[i] + h[i - 1];
      const w2 = h[i] + 2 * h[i - 1];
      m[i] = (w1 + w2) / (w1 / d[i - 1] + w2 / d[i]);
    }
  }

  if (!zeroEndpoints) {
    if (n === 2) {
      m[0] = d[0];
      m[1] = d[0];
    } else {
      let m0 = ((2 * h[0] + h[1]) * d[0] - h[0] * d[1]) / (h[0] + h[1]);
      if (m0 * d[0] <= 0) m0 = 0;
      else if (d[0] * d[1] <= 0 && Math.abs(m0) > 3 * Math.abs(d[0])) m0 = 3 * d[0];
      m[0] = m0;

      let mn = ((2 * h[n - 2] + h[n - 3]) * d[n - 2] - h[n - 2] * d[n - 3]) / (h[n - 2] + h[n - 3]);
      if (mn * d[n - 2] <= 0) mn = 0;
      else if (d[n - 2] * d[n - 3] <= 0 && Math.abs(mn) > 3 * Math.abs(d[n - 2])) mn = 3 * d[n - 2];
      m[n - 1] = mn;
    }
  }

  // Enforce Fritsch-Carlson monotonicity bound per segment
  for (let i = 0; i < n - 1; i++) {
    if (Math.abs(d[i]) < 1e-12) {
      m[i] = 0;
      m[i + 1] = 0;
      continue;
    }
    const alpha = m[i] / d[i];
    const beta = m[i + 1] / d[i];
    const r2 = alpha * alpha + beta * beta;
    if (r2 > 9) {
      const tau = 3 / Math.sqrt(r2);
      m[i] = tau * alpha * d[i];
      m[i + 1] = tau * beta * d[i];
    }
  }
  return m;
}

// Vector-aware C1 tangents for horizontal XZ trajectory:
// - Keeps constant-speed and curved multi-waypoint paths smooth with NO velocity dips
// - Zeroes velocity cleanly on holds and sharp reversals (no overshoot/drift)
// - Enters/exits continuously on locomotion endpoints, brakes smoothly to 0 on stops
function computeHorizTangents(wps) {
  const n = wps.length;
  const vx = new Array(n).fill(0);
  const vz = new Array(n).fill(0);
  if (n < 2) return { vx, vz };

  const h = new Array(n - 1);
  const sx = new Array(n - 1);
  const sz = new Array(n - 1);
  const spd = new Array(n - 1);
  const dist = new Array(n - 1);

  for (let i = 0; i < n - 1; i++) {
    h[i] = Math.max(1e-6, wps[i + 1].frame - wps[i].frame);
    const dx = wps[i + 1].position[0] - wps[i].position[0];
    const dz = wps[i + 1].position[2] - wps[i].position[2];
    dist[i] = Math.hypot(dx, dz);
    sx[i] = dx / h[i];
    sz[i] = dz / h[i];
    spd[i] = dist[i] / h[i];
  }

  const HOLD_EPS = 1e-4;

  // Interior knots
  for (let i = 1; i < n - 1; i++) {
    if (dist[i - 1] < HOLD_EPS || dist[i] < HOLD_EPS) {
      vx[i] = 0;
      vz[i] = 0;
      continue;
    }
    const s0 = spd[i - 1];
    const s1 = spd[i];
    const ux0 = sx[i - 1] / s0;
    const uz0 = sz[i - 1] / s0;
    const ux1 = sx[i] / s1;
    const uz1 = sz[i] / s1;
    const dot = clamp(ux0 * ux1 + uz0 * uz1, -1, 1);

    // Sharp backtrack reversal: physically brake through zero
    if (dot <= -0.35) {
      vx[i] = 0;
      vz[i] = 0;
      continue;
    }

    // Non-uniform quadratic derivative: exact constant velocity when s0 === s1
    const w0 = h[i] / (h[i - 1] + h[i]);
    const w1 = h[i - 1] / (h[i - 1] + h[i]);
    let tx = w0 * sx[i - 1] + w1 * sx[i];
    let tz = w0 * sz[i - 1] + w1 * sz[i];

    // If direction bends noticeably, attenuate smoothly so turns stay tight without looping
    const turnScale = dot < 0.2 ? smoothstep((dot + 0.35) / 0.55) : 1.0;
    tx *= turnScale;
    tz *= turnScale;

    // Prevent overshoot when adjacent segment speeds differ sharply
    const tMag = Math.hypot(tx, tz);
    const minSpd = Math.min(s0, s1);
    const maxAllowed = minSpd * 1.95;
    if (tMag > maxAllowed && tMag > 1e-12) {
      const k = maxAllowed / tMag;
      tx *= k;
      tz *= k;
    }
    vx[i] = tx;
    vz[i] = tz;
  }

  // Endpoints: continuous entry/exit when endpoint is a moving locomotion action;
  // zero velocity when starting from or stopping into a stationary/pose action.
  if (dist[0] >= HOLD_EPS && isLocomotionAction(wps[0].action)) {
    if (n === 2) {
      vx[0] = sx[0];
      vz[0] = sz[0];
    } else {
      // Natural quadratic boundary tangent clamped to prevent overshoot
      let tx = 1.5 * sx[0] - 0.5 * vx[1];
      let tz = 1.5 * sz[0] - 0.5 * vz[1];
      const proj = (tx * sx[0] + tz * sz[0]) / (spd[0] * spd[0]);
      if (proj <= 0.15) {
        tx = sx[0];
        tz = sz[0];
      } else {
        const mag = Math.hypot(tx, tz);
        if (mag > spd[0] * 1.35) {
          tx *= (spd[0] * 1.35) / mag;
          tz *= (spd[0] * 1.35) / mag;
        }
      }
      vx[0] = tx;
      vz[0] = tz;
    }
  }

  const lastSeg = n - 2;
  if (dist[lastSeg] >= HOLD_EPS && isLocomotionAction(wps[n - 1].action)) {
    if (n === 2) {
      vx[n - 1] = sx[lastSeg];
      vz[n - 1] = sz[lastSeg];
    } else {
      let tx = 1.5 * sx[lastSeg] - 0.5 * vx[n - 2];
      let tz = 1.5 * sz[lastSeg] - 0.5 * vz[n - 2];
      const proj = (tx * sx[lastSeg] + tz * sz[lastSeg]) / (spd[lastSeg] * spd[lastSeg]);
      if (proj <= 0.15) {
        tx = sx[lastSeg];
        tz = sz[lastSeg];
      } else {
        const mag = Math.hypot(tx, tz);
        if (mag > spd[lastSeg] * 1.35) {
          tx *= (spd[lastSeg] * 1.35) / mag;
          tz *= (spd[lastSeg] * 1.35) / mag;
        }
      }
      vx[n - 1] = tx;
      vz[n - 1] = tz;
    }
  }

  // Per-segment anti-overshoot guard along segment direction
  for (let i = 0; i < n - 1; i++) {
    if (dist[i] < HOLD_EPS) {
      vx[i] = 0;
      vz[i] = 0;
      vx[i + 1] = 0;
      vz[i + 1] = 0;
      continue;
    }
    const s = spd[i];
    const ux = sx[i] / s;
    const uz = sz[i] / s;
    const p0 = (vx[i] * ux + vz[i] * uz) / s;
    const p1 = (vx[i + 1] * ux + vz[i + 1] * uz) / s;
    const r2 = Math.max(0, p0) ** 2 + Math.max(0, p1) ** 2;
    if (r2 > 8.5) {
      const k = Math.sqrt(8.5 / r2);
      vx[i] *= k;
      vz[i] *= k;
      vx[i + 1] *= k;
      vz[i + 1] *= k;
    }
  }

  return { vx, vz };
}

// ============================================================================
// Track Preparation & Deterministic Trajectory Sampling
// ============================================================================

function normalizeWaypoint(raw, idx) {
  const pos = Array.isArray(raw?.position) ? raw.position : [0, 0, 0];
  const po = {};
  if (raw?.pose_offsets && typeof raw.pose_offsets === 'object') {
    for (const [k, v] of Object.entries(raw.pose_offsets)) {
      if (isFiniteNum(v)) po[k] = v;
    }
  }
  return {
    frame: isFiniteNum(raw?.frame) ? raw.frame : idx,
    position: [
      isFiniteNum(pos[0]) ? pos[0] : 0,
      isFiniteNum(pos[1]) ? pos[1] : 0,
      isFiniteNum(pos[2]) ? pos[2] : 0,
    ],
    facing_deg: isFiniteNum(raw?.facing_deg) ? raw.facing_deg : 0,
    action: resolveActionName(raw?.action),
    energy: isFiniteNum(raw?.energy) ? clamp(raw.energy, 0, 1.5) : 0.56,
    speed: isFiniteNum(raw?.speed) ? Math.max(0, raw.speed) : 1.0,
    pose_offsets: po,
  };
}

function prepareTrack(actor) {
  const rawList = Array.isArray(actor?.waypoints) ? actor.waypoints : [];
  if (!rawList.length) {
    return {
      wps: [
        {
          frame: 0,
          position: [0, 0, 0],
          facing_deg: 0,
          action: 'Idle',
          energy: 0.56,
          speed: 1.0,
          pose_offsets: {},
        },
      ],
      times: [0],
      unwrappedYaw: [0],
      vx: [0],
      vy: [0],
      vz: [0],
      vYaw: [0],
      vEnergy: [0],
      vSpeed: [0],
      poKeys: [],
      poValues: {},
      poTangents: {},
      transitions: [],
      segHorizDist: [],
    };
  }

  // Stable sort by frame; if duplicate frames exist, keep the last authored key at that frame
  const indexed = rawList.map((w, i) => ({ w: normalizeWaypoint(w, i), i }));
  indexed.sort((a, b) => (a.w.frame !== b.w.frame ? a.w.frame - b.w.frame : a.i - b.i));
  const wps = [];
  for (const { w } of indexed) {
    if (wps.length && Math.abs(w.frame - wps[wps.length - 1].frame) < 1e-6) {
      wps[wps.length - 1] = w;
    } else {
      wps.push(w);
    }
  }

  const n = wps.length;
  const times = wps.map((w) => w.frame);
  const ys = wps.map((w) => w.position[1]);
  const energies = wps.map((w) => w.energy);
  const speeds = wps.map((w) => w.speed);

  // Unwrap facing_deg via shortest-arc deltas
  const unwrappedYaw = new Array(n);
  unwrappedYaw[0] = wps[0].facing_deg;
  for (let i = 1; i < n; i++) {
    unwrappedYaw[i] = unwrappedYaw[i - 1] + deltaAngleDeg(unwrappedYaw[i - 1], wps[i].facing_deg);
  }

  const { vx, vz } = computeHorizTangents(wps);
  const vy = computePchipTangents(times, ys, true);
  const vYaw = computePchipTangents(times, unwrappedYaw, true);
  const vEnergy = computePchipTangents(times, energies, true);
  const vSpeed = computePchipTangents(times, speeds, true);

  // Collect and compute PCHIP tangents for all pose_offsets keys
  const poKeySet = new Set();
  for (const w of wps) {
    for (const k of Object.keys(w.pose_offsets)) poKeySet.add(k);
  }
  const poKeys = [...poKeySet];
  const poValues = {};
  const poTangents = {};
  for (const k of poKeys) {
    const arr = wps.map((w) => w.pose_offsets[k] || 0);
    poValues[k] = arr;
    poTangents[k] = computePchipTangents(times, arr, true);
  }

  const segHorizDist = new Array(Math.max(0, n - 1));
  for (let i = 0; i < n - 1; i++) {
    segHorizDist[i] = Math.hypot(
      wps[i + 1].position[0] - wps[i].position[0],
      wps[i + 1].position[2] - wps[i].position[2]
    );
  }

  // Identify action transition boundaries (where wps[i-1].action !== wps[i].action)
  const transitions = [];
  for (let i = 1; i < n; i++) {
    const fromAction = wps[i - 1].action;
    const toAction = wps[i].action;
    if (fromAction !== toAction) {
      const prevSpan = times[i] - times[i - 1];
      const nextSpan = i + 1 < n ? times[i + 1] - times[i] : 0;
      transitions.push({
        knotIndex: i,
        frame: times[i],
        from: fromAction,
        to: toAction,
        prevSpan,
        nextSpan,
        isLastKnot: i === n - 1,
      });
    }
  }

  return {
    wps,
    times,
    unwrappedYaw,
    vx,
    vy,
    vz,
    vYaw,
    vEnergy,
    vSpeed,
    poKeys,
    poValues,
    poTangents,
    transitions,
    segHorizDist,
  };
}

function findSegmentIndex(times, frame) {
  const n = times.length;
  if (n <= 1 || frame <= times[0]) return 0;
  if (frame >= times[n - 1]) return n - 2;
  let lo = 0;
  let hi = n - 2;
  while (lo <= hi) {
    const mid = (lo + hi) >> 1;
    if (frame < times[mid]) hi = mid - 1;
    else if (frame > times[mid + 1]) lo = mid + 1;
    else return mid;
  }
  return clamp(lo, 0, n - 2);
}

// Compute the active action crossfade window around transition boundaries.
// Window durations scale with fps when provided (default 24fps for sampleActor).
function evaluateActionBlend(track, frame, fps = 24) {
  const { wps, times, transitions } = track;
  const n = wps.length;
  if (n === 1) {
    return {
      primary: wps[0].action,
      from: wps[0].action,
      to: wps[0].action,
      weight: 0,
      fromStartFrame: times[0],
      toStartFrame: times[0],
    };
  }

  // Primary action follows standard waypoint ownership: wps[idx] owns [times[idx], times[idx+1])
  let ownerIdx = 0;
  if (frame >= times[n - 1]) {
    ownerIdx = n - 1;
  } else if (frame > times[0]) {
    ownerIdx = findSegmentIndex(times, frame);
    if (frame >= times[ownerIdx + 1]) ownerIdx = ownerIdx + 1;
  }
  const primary = wps[ownerIdx].action;

  // Find the start frame of the contiguous run of `action` containing knot index `k`
  const runStartFrame = (k) => {
    const act = wps[k].action;
    let j = k;
    while (j > 0 && wps[j - 1].action === act) j--;
    return times[j];
  };

  const baseBlendFrames = Math.max(2, 0.30 * fps);

  for (const tr of transitions) {
    const fromLoco = isLocomotionAction(tr.from);
    const toLoco = isLocomotionAction(tr.to);
    const toJump = tr.to === 'Jump';
    const fromJump = tr.from === 'Jump';

    let preFrac = 0.5;
    let postFrac = 0.5;
    let totalFrames = baseBlendFrames;

    if (fromLoco && !toLoco) {
      // Braking into a pose/stop: begin settling during final approach
      preFrac = tr.isLastKnot ? 1.0 : 0.68;
      postFrac = tr.isLastKnot ? 0.0 : 0.32;
      totalFrames = Math.max(2, 0.34 * fps);
    } else if (!fromLoco && toLoco) {
      // Stepping out of a hold into Walk/Run
      preFrac = 0.25;
      postFrac = 0.75;
      totalFrames = Math.max(2, 0.28 * fps);
    } else if (toJump) {
      // Preserve Jump anticipation starting crisply at the Jump waypoint
      preFrac = 0.15;
      postFrac = 0.85;
      totalFrames = Math.max(2, 0.20 * fps);
    } else if (fromJump) {
      preFrac = 0.25;
      postFrac = 0.75;
      totalFrames = Math.max(2, 0.24 * fps);
    } else if (fromLoco && toLoco) {
      // Walk <-> Run gait transition (phase-locked)
      preFrac = 0.5;
      postFrac = 0.5;
      totalFrames = Math.max(2, 0.32 * fps);
    }

    const pre = Math.min(totalFrames * preFrac, tr.prevSpan * 0.45);
    const post = tr.isLastKnot ? 0 : Math.min(totalFrames * postFrac, tr.nextSpan * 0.45);
    const span = pre + post;
    if (span < 1e-4) continue;

    const startF = tr.frame - pre;
    const endF = tr.frame + post;
    if (frame > startF && frame < endF) {
      const raw = clamp((frame - startF) / span, 0, 1);
      return {
        primary,
        from: tr.from,
        to: tr.to,
        weight: smoothstep(raw),
        fromStartFrame: runStartFrame(tr.knotIndex - 1),
        toStartFrame: tr.frame,
      };
    }
  }

  const startF = runStartFrame(ownerIdx);
  return {
    primary,
    from: primary,
    to: primary,
    weight: 0,
    fromStartFrame: startF,
    toStartFrame: startF,
  };
}

function evaluateTrackAt(track, frame, fps = 24) {
  const { wps, times, unwrappedYaw, vx, vy, vz, vYaw, vEnergy, vSpeed, poKeys, poValues, poTangents } = track;
  const n = wps.length;
  const f = isFiniteNum(frame) ? frame : 0;

  if (n === 1 || f <= times[0]) {
    const w0 = wps[0];
    const po = {};
    for (const k of Object.keys(w0.pose_offsets)) po[k] = w0.pose_offsets[k];
    return {
      frame: f,
      position: [...w0.position],
      facing_deg: wrapAngleDeg(w0.facing_deg),
      unwrapped_facing_deg: unwrappedYaw[0],
      action: w0.action,
      energy: w0.energy,
      speed: w0.speed,
      pose_offsets: po,
      velocity: n > 1 && f === times[0] ? [vx[0], vy[0], vz[0]] : [0, 0, 0],
      yaw_vel_deg: n > 1 && f === times[0] ? vYaw[0] : 0,
      segIndex: 0,
      action_blend: evaluateActionBlend(track, f, fps),
    };
  }

  if (f >= times[n - 1]) {
    const wl = wps[n - 1];
    const po = {};
    for (const k of Object.keys(wl.pose_offsets)) po[k] = wl.pose_offsets[k];
    const blend = evaluateActionBlend(track, f, fps);
    return {
      frame: f,
      position: [...wl.position],
      facing_deg: wrapAngleDeg(wl.facing_deg),
      unwrapped_facing_deg: unwrappedYaw[n - 1],
      action: wl.action,
      energy: wl.energy,
      speed: wl.speed,
      pose_offsets: po,
      velocity: f === times[n - 1] ? [vx[n - 1], vy[n - 1], vz[n - 1]] : [0, 0, 0],
      yaw_vel_deg: f === times[n - 1] ? vYaw[n - 1] : 0,
      segIndex: n - 2,
      action_blend: blend,
    };
  }

  const i = findSegmentIndex(times, f);
  const h = Math.max(1e-6, times[i + 1] - times[i]);
  const u = clamp((f - times[i]) / h, 0, 1);

  const x = evalHermite(wps[i].position[0], wps[i + 1].position[0], vx[i], vx[i + 1], h, u);
  const y = evalHermite(wps[i].position[1], wps[i + 1].position[1], vy[i], vy[i + 1], h, u);
  const z = evalHermite(wps[i].position[2], wps[i + 1].position[2], vz[i], vz[i + 1], h, u);

  const dvx = evalHermiteDeriv(wps[i].position[0], wps[i + 1].position[0], vx[i], vx[i + 1], h, u);
  const dvy = evalHermiteDeriv(wps[i].position[1], wps[i + 1].position[1], vy[i], vy[i + 1], h, u);
  const dvz = evalHermiteDeriv(wps[i].position[2], wps[i + 1].position[2], vz[i], vz[i + 1], h, u);

  const yaw = evalHermite(unwrappedYaw[i], unwrappedYaw[i + 1], vYaw[i], vYaw[i + 1], h, u);
  const dYaw = evalHermiteDeriv(unwrappedYaw[i], unwrappedYaw[i + 1], vYaw[i], vYaw[i + 1], h, u);

  const energy = clamp(evalHermite(wps[i].energy, wps[i + 1].energy, vEnergy[i], vEnergy[i + 1], h, u), 0, 1.5);
  const speed = Math.max(0, evalHermite(wps[i].speed, wps[i + 1].speed, vSpeed[i], vSpeed[i + 1], h, u));

  const po = {};
  for (const k of poKeys) {
    const vals = poValues[k];
    const tans = poTangents[k];
    const v = evalHermite(vals[i], vals[i + 1], tans[i], tans[i + 1], h, u);
    const present =
      Object.prototype.hasOwnProperty.call(wps[i].pose_offsets, k) ||
      Object.prototype.hasOwnProperty.call(wps[i + 1].pose_offsets, k);
    if (present || Math.abs(v) > 1e-6) {
      po[k] = v;
    }
  }

  const blend = evaluateActionBlend(track, f, fps);
  return {
    frame: f,
    position: [x, y, z],
    facing_deg: wrapAngleDeg(yaw),
    unwrapped_facing_deg: yaw,
    action: blend.primary,
    energy,
    speed,
    pose_offsets: po,
    velocity: [dvx, dvy, dvz],
    yaw_vel_deg: dYaw,
    segIndex: i,
    action_blend: blend,
  };
}

/**
 * Deterministically sample an actor's continuous trajectory and waypoint state at `frame`.
 * Preserves C1 velocity across moving waypoints, zero overshoot on holds, shortest-arc
 * unwrapped facing interpolation, monotone pose_offsets, and action transition metadata.
 */
export function sampleActor(actor, frame) {
  const track = prepareTrack(actor);
  return evaluateTrackAt(track, frame, 24);
}

// ============================================================================
// Deterministic Phase Integration (Monotonic Action Time & Stride-Locked Gait)
// ============================================================================

function getRigMetrics(rig) {
  const p = rig?.p || {};
  const legs = rig?.legs || [];
  let l1 = (rig?.leg || 1.08) * 0.5;
  let l2 = l1;
  let socketX = 0.2;
  let ankleH = rig?.ankleH;
  let footSize = 0.79 + 0.41 * (isFiniteNum(p.feet) ? p.feet : 0.51);

  if (legs.length > 0) {
    const leg0 = legs[0];
    if (leg0.knee?.position) {
      const kLen = Math.hypot(leg0.knee.position.x, leg0.knee.position.y, leg0.knee.position.z);
      if (kLen > 1e-4) l1 = kLen;
    }
    if (leg0.ankle?.position) {
      const aLen = Math.hypot(leg0.ankle.position.x, leg0.ankle.position.y, leg0.ankle.position.z);
      if (aLen > 1e-4) l2 = aLen;
    }
    if (leg0.thigh?.position) {
      const sx = Math.abs(leg0.thigh.position.x);
      if (sx > 1e-4) socketX = sx;
    }
    const shoe = leg0.ankle?.children?.[0];
    if (shoe) {
      if (!isFiniteNum(ankleH) && isFiniteNum(shoe.position?.y) && shoe.position.y < -1e-4) {
        ankleH = -shoe.position.y;
      }
      if (isFiniteNum(shoe.scale?.x) && shoe.scale.x > 1e-4) {
        footSize = shoe.scale.x;
      }
    }
  }
  if (!isFiniteNum(ankleH)) {
    ankleH = (0.214 + 0.084 * (isFiniteNum(p.soleHeight) ? p.soleHeight : 0.42)) * footSize;
  }
  const legLen = l1 + l2;
  const hipY = isFiniteNum(rig?.hipY) ? rig.hipY : legLen + ankleH;
  const stanceAngle = 0.011 + 0.146 * (isFiniteNum(p.stance) ? p.stance : 0.52);
  const stanceHalfWidth = socketX + legLen * Math.sin(stanceAngle);
  const toeAngle = 0.55 * (isFiniteNum(p.toe) ? p.toe : 0.42);
  return {
    l1,
    l2,
    legLen,
    socketX,
    ankleH,
    hipY,
    footSize,
    heelZ: 0.23 * footSize,
    ballZ: 0.405 * footSize,
    stanceHalfWidth,
    toeAngle,
  };
}

// Instantaneous locomotion cycle rate (cycles per frame) at `frame`.
// Always >= 0: stride-locked to ground velocity when translating, or smooth cadence when in-place.
function locoCycleRatePerFrame(track, frame, fps, metrics, stops = null) {
  const st = evaluateTrackAt(track, frame, fps);
  const blend = st.action_blend;
  const fromLoco = isLocomotionAction(blend.from);
  const toLoco = isLocomotionAction(blend.to);
  const locoWeight =
    fromLoco && toLoco
      ? 1
      : fromLoco
        ? 1 - blend.weight
        : toLoco
          ? blend.weight
          : 0;

  const vHorizSec = Math.hypot(st.velocity[0], st.velocity[2]) * fps;
  if (locoWeight < 1e-4 && vHorizSec < 1e-3) return 0;

  const runRatio =
    blend.from === 'Run' && blend.to === 'Run'
      ? 1
      : blend.from === 'Run'
        ? 1 - blend.weight
        : blend.to === 'Run'
          ? blend.weight
          : 0;

  const motionEnergy = 0.36 + 1.08 * clamp(st.energy, 0, 1.4);
  const walkStepAmp = 0.43 * motionEnergy;
  const runStepAmp = 0.60 * Math.min(motionEnergy, 1.16);

  const lWalk = Math.max(0.55 * metrics.legLen, 3.35 * metrics.legLen * Math.sin(clamp(walkStepAmp, 0.16, 0.85)));
  const lRun = Math.max(0.75 * metrics.legLen, 4.15 * metrics.legLen * Math.sin(clamp(runStepAmp, 0.22, 0.95)));
  const lNom = lerp(lWalk, lRun, runRatio);
  const durNom = lerp(ACTION_DURATIONS.Walk, ACTION_DURATIONS.Run, runRatio);
  const vNom = lNom / durNom;

  const segDist = track.segHorizDist[st.segIndex] ?? 0;

  let cyclesPerSec = 0;
  if (vHorizSec > 1e-4) {
    // Stride-locked gait law: strideLen scales sub-linearly with speed so cadence and stride both adapt cleanly
    const ratio = vHorizSec / Math.max(0.1, vNom);
    const strideEff = lNom * Math.pow(clamp(ratio, 0.22, 1.6), 0.42);
    cyclesPerSec = vHorizSec / Math.max(0.1, strideEff);
    // Respect explicit speed = 0 freeze only if authored speed is truly zero
    if (st.speed <= 1e-5) cyclesPerSec = 0;
  } else if (locoWeight > 0.01 && segDist < 1e-4) {
    // Explicitly authored in-place Walk/Run (e.g., treadmill or cycle preview)
    cyclesPerSec = (Math.max(0, st.speed) / durNom) * locoWeight;
  }

  if (stops && stops.length) {
    cyclesPerSec *= 1 - stopLocomotionDampAt(stops, frame);
  }

  return Math.max(0, cyclesPerSec / fps);
}

// Integrate a non-negative per-frame rate function over [a, b] using 8-pt Gauss-Legendre per knot span.
function integrateOverTrack(track, fromFrame, toFrame, rateFn, extraBreaks = null) {
  if (toFrame <= fromFrame) return 0;
  const { times } = track;
  const n = times.length;
  let total = 0;

  // Build ordered integration intervals split at waypoint knots (and optional stop landmarks) for exactness
  const breaks = [fromFrame];
  for (let i = 0; i < n; i++) {
    if (times[i] > fromFrame && times[i] < toFrame) breaks.push(times[i]);
  }
  if (extraBreaks && extraBreaks.length) {
    for (let i = 0; i < extraBreaks.length; i++) {
      const bf = extraBreaks[i];
      if (bf > fromFrame && bf < toFrame) breaks.push(bf);
    }
    breaks.sort((a, b) => a - b);
  }
  breaks.push(toFrame);

  for (let s = 0; s < breaks.length - 1; s++) {
    const a = breaks[s];
    const b = breaks[s + 1];
    const span = b - a;
    if (span <= 1e-9) continue;
    let segSum = 0;
    for (let q = 0; q < 8; q++) {
      const f = a + span * GL8_T[q];
      segSum += GL8_W[q] * Math.max(0, rateFn(f));
    }
    total += span * segSum;
  }
  return total;
}

// Integrate speed(f)/fps from `startFrame` to `targetFrame` (monotonically non-decreasing seconds).
function integrateActionTime(track, startFrame, targetFrame, fps) {
  const f0 = Math.min(startFrame, track.times[0]);
  if (targetFrame <= startFrame) return 0;
  return integrateOverTrack(track, Math.max(f0, startFrame), targetFrame, (f) => {
    const st = evaluateTrackAt(track, f, fps);
    return Math.max(0, st.speed) / fps;
  });
}

// Precompute cumulative locomotion phase at all waypoint knots for fast exact inversion.
function buildLocoPhaseTable(track, fps, metrics, stops = null) {
  const { times } = track;
  const n = times.length;
  const knotPhase = new Array(n).fill(0);
  const stopBreaks = stopPhaseBreaks(stops);
  const rateFn = (f) => locoCycleRatePerFrame(track, f, fps, metrics, stops);
  for (let i = 0; i < n - 1; i++) {
    knotPhase[i + 1] =
      knotPhase[i] + integrateOverTrack(track, times[i], times[i + 1], rateFn, stopBreaks);
  }
  return { knotPhase, rateFn, stopBreaks };
}

function evalLocoPhase(track, frame, table) {
  const { times } = track;
  const n = times.length;
  const { knotPhase, rateFn, stopBreaks } = table;
  if (frame <= times[0]) return 0;
  if (frame >= times[n - 1]) {
    // Allow stationary in-place Walk/Run past the final keyframe if authored
    const lastRate = rateFn(times[n - 1]);
    return knotPhase[n - 1] + (frame - times[n - 1]) * lastRate;
  }
  const seg = findSegmentIndex(times, frame);
  return knotPhase[seg] + integrateOverTrack(track, times[seg], frame, rateFn, stopBreaks);
}

// Invert `evalLocoPhase(f) === targetPhase` deterministically via monotone bisection.
function findFrameForLocoPhase(track, targetPhase, table) {
  const { times } = track;
  const { knotPhase, rateFn, stopBreaks } = table;
  const n = times.length;
  if (n <= 1) return { frame: times[0], clamped: 'exact' };
  if (targetPhase <= 0) return { frame: times[0], clamped: 'before' };
  const maxPhase = knotPhase[n - 1];
  if (targetPhase >= maxPhase) return { frame: times[n - 1], clamped: 'after' };

  let seg = 0;
  while (seg + 1 < n - 1 && knotPhase[seg + 1] < targetPhase) seg++;

  let lo = times[seg];
  let hi = times[seg + 1];
  const base = knotPhase[seg];
  for (let iter = 0; iter < 16; iter++) {
    const mid = 0.5 * (lo + hi);
    const p = base + integrateOverTrack(track, times[seg], mid, rateFn, stopBreaks);
    if (p < targetPhase) lo = mid;
    else hi = mid;
  }
  return { frame: 0.5 * (lo + hi), clamped: 'inside' };
}

function integrateTurnArc(track, targetFrame) {
  const f0 = track.times[0];
  if (targetFrame <= f0) return 0;
  return integrateOverTrack(track, f0, targetFrame, (f) => {
    const st = evaluateTrackAt(track, f, 24);
    return Math.abs(st.yaw_vel_deg) * DEG;
  });
}

// ============================================================================
// Rig Pose Snapshot & Quaternion Slerp Blending
// ============================================================================

function copyQuat(obj) {
  return [obj.quaternion.x, obj.quaternion.y, obj.quaternion.z, obj.quaternion.w];
}

function setQuat(obj, q) {
  obj.quaternion.set(q[0], q[1], q[2], q[3]);
}

function copyVec3(v) {
  return [v.x, v.y, v.z];
}

function snapshotRig(rig) {
  const snap = {
    hipsPos: copyVec3(rig.hips.position),
    hipsQuat: copyQuat(rig.hips),
    chestQuat: copyQuat(rig.chest),
    chestScale: copyVec3(rig.chest.scale),
    neckQuat: copyQuat(rig.neck),
    headScale: rig.head ? copyVec3(rig.head.scale) : null,
    jawRot: rig.jaw ? [rig.jaw.rotation.x, rig.jaw.rotation.y, rig.jaw.rotation.z] : null,
    jawPosZ: rig.jaw ? rig.jaw.position.z : null,
    eyesRot: (rig.eyes || []).map((e) => [e.rotation.x, e.rotation.y, e.rotation.z]),
    legs: (rig.legs || []).map(({ thigh, knee, ankle }) => ({
      thighQuat: copyQuat(thigh),
      kneeQuat: copyQuat(knee),
      ankleQuat: copyQuat(ankle),
    })),
    arms: (rig.arms || []).map(({ upper, elbow, wrist }) => ({
      upperQuat: copyQuat(upper),
      elbowQuat: copyQuat(elbow),
      wristQuat: copyQuat(wrist),
    })),
    portraitMorphs: rig.portrait?.morphTargetInfluences ? [...rig.portrait.morphTargetInfluences] : null,
    hairMorphs: rig.hair?.morphTargetInfluences ? [...rig.hair.morphTargetInfluences] : null,
    skirtMorphs: null,
  };
  const skirts = rig.skirts?.length ? rig.skirts : rig.skirt ? [rig.skirt] : [];
  if (skirts.length) {
    snap.skirtMorphs = skirts.map((sk) => (sk?.morphTargetInfluences ? [...sk.morphTargetInfluences] : null));
  }
  return snap;
}

function applyBlendedSnapshot(rig, a, b, t) {
  rig.hips.position.set(
    lerp(a.hipsPos[0], b.hipsPos[0], t),
    lerp(a.hipsPos[1], b.hipsPos[1], t),
    lerp(a.hipsPos[2], b.hipsPos[2], t)
  );
  setQuat(rig.hips, qSlerp(a.hipsQuat, b.hipsQuat, t));
  setQuat(rig.chest, qSlerp(a.chestQuat, b.chestQuat, t));
  rig.chest.scale.set(
    lerp(a.chestScale[0], b.chestScale[0], t),
    lerp(a.chestScale[1], b.chestScale[1], t),
    lerp(a.chestScale[2], b.chestScale[2], t)
  );
  setQuat(rig.neck, qSlerp(a.neckQuat, b.neckQuat, t));
  if (rig.head && a.headScale && b.headScale) {
    rig.head.scale.set(
      lerp(a.headScale[0], b.headScale[0], t),
      lerp(a.headScale[1], b.headScale[1], t),
      lerp(a.headScale[2], b.headScale[2], t)
    );
  }
  if (rig.jaw && a.jawRot && b.jawRot) {
    rig.jaw.rotation.set(
      lerp(a.jawRot[0], b.jawRot[0], t),
      lerp(a.jawRot[1], b.jawRot[1], t),
      lerp(a.jawRot[2], b.jawRot[2], t)
    );
    if (a.jawPosZ !== null && b.jawPosZ !== null) {
      rig.jaw.position.z = lerp(a.jawPosZ, b.jawPosZ, t);
    }
  }
  if (rig.eyes) {
    for (let i = 0; i < rig.eyes.length; i++) {
      if (a.eyesRot[i] && b.eyesRot[i]) {
        rig.eyes[i].rotation.set(
          lerp(a.eyesRot[i][0], b.eyesRot[i][0], t),
          lerp(a.eyesRot[i][1], b.eyesRot[i][1], t),
          lerp(a.eyesRot[i][2], b.eyesRot[i][2], t),
          rig.eyes[i].rotation.order || 'YXZ'
        );
      }
    }
  }
  for (let i = 0; i < (rig.legs || []).length; i++) {
    const leg = rig.legs[i];
    setQuat(leg.thigh, qSlerp(a.legs[i].thighQuat, b.legs[i].thighQuat, t));
    setQuat(leg.knee, qSlerp(a.legs[i].kneeQuat, b.legs[i].kneeQuat, t));
    setQuat(leg.ankle, qSlerp(a.legs[i].ankleQuat, b.legs[i].ankleQuat, t));
  }
  for (let i = 0; i < (rig.arms || []).length; i++) {
    const arm = rig.arms[i];
    setQuat(arm.upper, qSlerp(a.arms[i].upperQuat, b.arms[i].upperQuat, t));
    setQuat(arm.elbow, qSlerp(a.arms[i].elbowQuat, b.arms[i].elbowQuat, t));
    setQuat(arm.wrist, qSlerp(a.arms[i].wristQuat, b.arms[i].wristQuat, t));
  }
  if (rig.portrait?.morphTargetInfluences && a.portraitMorphs && b.portraitMorphs) {
    const dst = rig.portrait.morphTargetInfluences;
    for (let i = 0; i < dst.length; i++) {
      dst[i] = lerp(a.portraitMorphs[i] || 0, b.portraitMorphs[i] || 0, t);
    }
  }
  if (rig.hair?.morphTargetInfluences && a.hairMorphs && b.hairMorphs) {
    const dst = rig.hair.morphTargetInfluences;
    for (let i = 0; i < dst.length; i++) {
      dst[i] = lerp(a.hairMorphs[i] || 0, b.hairMorphs[i] || 0, t);
    }
  }
  const skirts = rig.skirts?.length ? rig.skirts : rig.skirt ? [rig.skirt] : [];
  if (skirts.length && a.skirtMorphs && b.skirtMorphs) {
    for (let j = 0; j < skirts.length; j++) {
      const dst = skirts[j]?.morphTargetInfluences;
      if (dst && a.skirtMorphs[j] && b.skirtMorphs[j]) {
        for (let i = 0; i < dst.length; i++) {
          dst[i] = lerp(a.skirtMorphs[j][i] || 0, b.skirtMorphs[j][i] || 0, t);
        }
      }
    }
  }
}

function resetRigJoints(rig) {
  if (rig.hips) rig.hips.rotation.set(0, 0, 0);
  if (rig.chest) {
    rig.chest.rotation.set(0, 0, 0);
    rig.chest.scale.set(1, 1, 1);
  }
  if (rig.neck) rig.neck.rotation.set(0, 0, 0);
  for (const leg of rig.legs || []) {
    leg.thigh.rotation.order = 'ZXY';
    leg.thigh.rotation.set(0, 0, 0);
    leg.knee.rotation.set(0, 0, 0);
    leg.ankle.quaternion.set(0, 0, 0, 1);
  }
}

// ============================================================================
// Terrain Normal & Analytical 2-Bone Leg IK Solver
// ============================================================================

function sampleTerrainNormal(groundAt, x, z, eps) {
  const hx0 = groundAt(x - eps, z);
  const hx1 = groundAt(x + eps, z);
  const hz0 = groundAt(x, z - eps);
  const hz1 = groundAt(x, z + eps);
  const dhdx = (hx1 - hx0) / (2 * eps);
  const dhdz = (hz1 - hz0) / (2 * eps);
  return v3Norm([-dhdx, 1, -dhdz], [0, 1, 0]);
}

function clampNormalTilt(normal, maxRad) {
  const ny = clamp(normal[1], -1, 1);
  const ang = Math.acos(ny);
  if (ang <= maxRad || ang < 1e-6) return normal;
  const horizLen = Math.hypot(normal[0], normal[2]);
  if (horizLen < 1e-6) return [0, 1, 0];
  const s = Math.sin(maxRad) / horizLen;
  return [normal[0] * s, Math.cos(maxRad), normal[2] * s];
}

// Solve 2-bone analytical leg IK in hips-local space, placing ankle at `targetWorld`
// with knee pointing forward (+Z, slightly outward for natural stance).
function solveLegTwoBoneIK(rig, leg, targetWorld, ikWeight, metrics) {
  if (ikWeight <= 1e-4) return;
  const { s, thigh, knee } = leg;
  const { l1, l2 } = metrics;

  const targetHips = worldToLocalPoint(rig.hips, targetWorld);
  const dx = targetHips[0] - thigh.position.x;
  const dy = targetHips[1] - thigh.position.y;
  const dz = targetHips[2] - thigh.position.z;

  const rawDist = Math.hypot(dx, dy, dz);
  if (rawDist < 1e-6) return;

  const minD = Math.max(Math.abs(l1 - l2) + 1e-3, (l1 + l2) * 0.22);
  const maxD = (l1 + l2) * 0.9985;
  const d = clamp(rawDist, minD, maxD);

  const dir = [dx / rawDist, dy / rawDist, dz / rawDist];

  // Law of cosines
  const cosAlpha = clamp((l1 * l1 + d * d - l2 * l2) / (2 * l1 * d), -1, 1);
  const alpha = Math.acos(cosAlpha);
  const cosBeta = clamp((l1 * l1 + l2 * l2 - d * d) / (2 * l1 * l2), -1, 1);
  const kneeBend = Math.PI - Math.acos(cosBeta);

  // Build orthonormal aim basis where -Y aligns with `dir` and +Z faces knee pole
  const pole = v3Norm([s * (0.08 + 0.14 * (rig.p?.toe ?? 0.42)), 0.04, 1.0], [0, 0, 1]);
  const yAxis = [-dir[0], -dir[1], -dir[2]];
  const dotPY = pole[0] * yAxis[0] + pole[1] * yAxis[1] + pole[2] * yAxis[2];
  let zProj = [pole[0] - dotPY * yAxis[0], pole[1] - dotPY * yAxis[1], pole[2] - dotPY * yAxis[2]];
  if (Math.hypot(zProj[0], zProj[1], zProj[2]) < 1e-5) {
    zProj = [0, 0, 1];
  }
  const zAxis = v3Norm(zProj, [0, 0, 1]);
  const xAxis = v3Norm(v3Cross(yAxis, zAxis), [1, 0, 0]);
  const zOrtho = v3Norm(v3Cross(xAxis, yAxis), [0, 0, 1]);

  const qAim = qFromBasis(xAxis, yAxis, zOrtho);
  const qThighSolved = qMul(qAim, qFromAxisAngle(1, 0, 0, -alpha));
  const qKneeSolved = qFromAxisAngle(1, 0, 0, kneeBend);

  if (ikWeight >= 0.999) {
    setQuat(thigh, qThighSolved);
    knee.rotation.set(kneeBend, 0, 0);
  } else {
    setQuat(thigh, qSlerp(copyQuat(thigh), qThighSolved, ikWeight));
    setQuat(knee, qSlerp(copyQuat(knee), qKneeSolved, ikWeight));
  }
}

// Compute foot world orientation aligned to terrain normal + heading + toe-out + heel/toe pitch roll.
function solveFootAnkleOrientation(
  leg,
  holderYawRad,
  groundNormal,
  slopeAlignWeight,
  rollPitchRad,
  toeAngleRad,
  extraYawRad = 0
) {
  const { s, knee, ankle } = leg;
  const yaw = holderYawRad + s * toeAngleRad + extraYawRad;
  const fwdFlat = [Math.sin(yaw), 0, Math.cos(yaw)];

  const clampedNormal = clampNormalTilt(groundNormal, 28 * DEG);
  const up = v3Norm(
    [
      lerp(0, clampedNormal[0], slopeAlignWeight),
      lerp(1, clampedNormal[1], slopeAlignWeight),
      lerp(0, clampedNormal[2], slopeAlignWeight),
    ],
    [0, 1, 0]
  );

  // Project forward heading onto terrain tangent plane
  const dotFU = fwdFlat[0] * up[0] + fwdFlat[1] * up[1] + fwdFlat[2] * up[2];
  const fwdProj = v3Norm(
    [fwdFlat[0] - dotFU * up[0], fwdFlat[1] - dotFU * up[1], fwdFlat[2] - dotFU * up[2]],
    fwdFlat
  );
  const xAxis = v3Norm(v3Cross(up, fwdProj), [Math.cos(yaw), 0, -Math.sin(yaw)]);
  const zAxis = v3Norm(v3Cross(xAxis, up), fwdProj);

  const qSlope = qFromBasis(xAxis, up, zAxis);
  const qFootWorld =
    Math.abs(rollPitchRad) > 1e-5 ? qMul(qSlope, qFromAxisAngle(1, 0, 0, rollPitchRad)) : qSlope;

  const qKneeWorld = mat4Quat(knee);
  const qAnkleLocal = qNorm(qMul(qConj(qKneeWorld), qFootWorld));
  setQuat(ankle, qAnkleLocal);
}

function updateSkirtMorphs(rig) {
  const skirts = rig.skirts?.length ? rig.skirts : rig.skirt ? [rig.skirt] : [];
  if (!skirts.length || !rig.legs?.length) return;
  const angles = rig.legs.map(({ thigh }) => thigh.rotation.x);
  const backInf = smoothstep(Math.max(...angles) / 1.07);
  const frontInf = smoothstep(-Math.min(...angles) / 1.07);
  for (const sk of skirts) {
    if (sk?.morphTargetInfluences?.length >= 2) {
      sk.morphTargetInfluences[0] = backInf;
      sk.morphTargetInfluences[1] = frontInf;
    }
  }
}

// ============================================================================
// Smoothed Dynamics (Acceleration, Braking, Banking, Turn Weight Transfer)
// ============================================================================

function computeSmoothedDynamics(track, frame, fps) {
  const st = evaluateTrackAt(track, frame, fps);
  const vxSec = st.velocity[0] * fps;
  const vzSec = st.velocity[2] * fps;
  const speedHoriz = Math.hypot(vxSec, vzSec);

  // Symmetric short window (~0.10s) eliminates discontinuous acceleration pops at stops
  const w = Math.max(0.5, 0.10 * fps);
  const stPrev = evaluateTrackAt(track, frame - w, fps);
  const stNext = evaluateTrackAt(track, frame + w, fps);
  const dtSec = (2 * w) / fps;

  const axSec = ((stNext.velocity[0] - stPrev.velocity[0]) * fps) / dtSec;
  const azSec = ((stNext.velocity[2] - stPrev.velocity[2]) * fps) / dtSec;

  const yawVelRad =
    ((0.25 * stPrev.yaw_vel_deg + 0.5 * st.yaw_vel_deg + 0.25 * stNext.yaw_vel_deg) * DEG) * fps;

  const yaw = st.facing_deg * DEG;
  const fwdX = Math.sin(yaw);
  const fwdZ = Math.cos(yaw);
  const leftX = Math.cos(yaw);
  const leftZ = -Math.sin(yaw);

  const vFwd = vxSec * fwdX + vzSec * fwdZ;
  const vLat = vxSec * leftX + vzSec * leftZ;
  const aFwd = axSec * fwdX + azSec * fwdZ;
  const aLat = axSec * leftX + azSec * leftZ;

  // Brake intensity: decelerating against travel direction (or catching momentum right as speed -> 0)
  const prevFwdSpeed =
    (stPrev.velocity[0] * fwdX + stPrev.velocity[2] * fwdZ) * fps;
  const recentForwardMotion = smoothstep(Math.max(vFwd, prevFwdSpeed * 0.75) / 0.35);
  const brakeIntensity = clamp((-aFwd) / 4.2, 0, 1) * recentForwardMotion;
  const accelIntensity = clamp(aFwd / 4.2, 0, 1) * smoothstep((speedHoriz + 0.08) / 0.35);

  // In-place turn activity
  const turnInPlace =
    smoothstep((Math.abs(yawVelRad) - 0.25) / 0.75) *
    (1 - smoothstep((speedHoriz - 0.15) / 0.30));

  return {
    vxSec,
    vzSec,
    speedHoriz,
    vFwd,
    vLat,
    aFwd,
    aLat,
    yawVelRad,
    brakeIntensity,
    accelIntensity,
    turnInPlace,
  };
}

// ============================================================================
// Main Export: poseActor
// ============================================================================

/**
 * Pose an actor deterministically at `frame` with:
 * - Natural monotonic phase (stride-locked locomotion + speed-integrated poses)
 * - Smooth quaternion-slerp clip transitions
 * - Passed-in `pose` and `applyPoseOffsets` calls
 * - Braking, banking, stance, and turning weight transfer
 * - World-space anti-skate foot planting, uneven-terrain pelvis drop,
 *   analytical 2-bone leg IK, and terrain-slope/roll ankle alignment.
 *
 * Caller sets `holder.position` and `holder.rotation.y` from `wp` before calling.
 */
export function poseActor({
  actor,
  frame = 0,
  fps = 24,
  rig,
  holder,
  wp,
  groundAt,
  pose,
  applyPoseOffsets,
} = {}) {
  if (!rig) return null;

  const safeFps = isFiniteNum(fps) && fps > 1e-3 ? fps : 24;
  const ground = typeof groundAt === 'function' ? groundAt : () => 0;
  const track = prepareTrack(actor);
  const trackSample = evaluateTrackAt(track, frame, safeFps);
  const sampled = wp || trackSample;
  const blend = trackSample.action_blend;

  // If caller passed a custom wp.action different from trackSample (e.g., standalone call without actor),
  // honor wp.action cleanly when actor has no waypoints.
  const hasActorWaypoints = Array.isArray(actor?.waypoints) && actor.waypoints.length > 0;
  const activeFrom = hasActorWaypoints ? blend.from : resolveActionName(sampled.action);
  const activeTo = hasActorWaypoints ? blend.to : activeFrom;
  const blendWeight = hasActorWaypoints ? blend.weight : 0;

  const metrics = getRigMetrics(rig);
  const stops = hasActorWaypoints ? normalizeStops(actor, safeFps) : [];
  const dyn = hasActorWaypoints
    ? computeSmoothedDynamics(track, frame, safeFps)
    : {
        vxSec: 0,
        vzSec: 0,
        speedHoriz: 0,
        vFwd: 0,
        vLat: 0,
        aFwd: 0,
        aLat: 0,
        yawVelRad: 0,
        brakeIntensity: 0,
        accelIntensity: 0,
        turnInPlace: 0,
      };

  // Locomotion phase table & current monotonic phase
  const locoTable = hasActorWaypoints ? buildLocoPhaseTable(track, safeFps, metrics, stops) : null;
  const locoPhase = locoTable
    ? evalLocoPhase(track, frame, locoTable)
    : Math.max(0, (frame / safeFps) * (sampled.speed ?? 1)) / ACTION_DURATIONS[activeFrom];

  const fromIsLoco = isLocomotionAction(activeFrom);
  const toIsLoco = isLocomotionAction(activeTo);
  const locoWeight =
    fromIsLoco && toIsLoco
      ? 1
      : fromIsLoco
        ? 1 - blendWeight
        : toIsLoco
          ? blendWeight
          : 0;
  const runRatio =
    activeFrom === 'Run' && activeTo === 'Run'
      ? 1
      : activeFrom === 'Run'
        ? 1 - blendWeight
        : activeTo === 'Run'
          ? blendWeight
          : 0;
  const jumpWeight =
    activeFrom === 'Jump' && activeTo === 'Jump'
      ? 1
      : activeFrom === 'Jump'
        ? 1 - blendWeight
        : activeTo === 'Jump'
          ? blendWeight
          : 0;

  // Compute per-action evaluation time (always >= 0, monotonically non-decreasing)
  const timeForAction = (actName, startFrame) => {
    if (isLocomotionAction(actName)) {
      return locoPhase * (ACTION_DURATIONS[actName] || ACTION_DURATIONS.Walk);
    }
    if (!hasActorWaypoints) {
      return Math.max(0, (frame / safeFps) * Math.max(0, sampled.speed ?? 1));
    }
    return integrateActionTime(track, startFrame, frame, safeFps);
  };

  // Gently scale locomotion gait amplitude when braking to a stop so stride shortens naturally,
  // while keeping full energy for authored in-place locomotion and all non-locomotion actions.
  const segDist = track.segHorizDist[trackSample.segIndex] ?? 0;
  const movingLocomotion = hasActorWaypoints && (segDist > 1e-4 || dyn.speedHoriz > 0.05);
  const baseEnergy = clamp(sampled.energy ?? rig.p?.energy ?? 0.56, 0, 1.4);
  const locoSpeedDamp = movingLocomotion ? lerp(0.32, 1.0, smoothstep(dyn.speedHoriz / 0.55)) : 1.0;

  const paramsForAction = (actName) => ({
    ...(rig.p || {}),
    // A portrait's preferred tilt is a resting pose. An authored performance
    // needs room to tilt both ways without a permanent lean to one side.
    tilt: sampled.pose_offsets ? 0.5 + ((rig.p?.tilt ?? 0.5) - 0.5) * 0.2 : rig.p?.tilt ?? 0.5,
    energy: clamp(isLocomotionAction(actName) ? baseEnergy * locoSpeedDamp : baseEnergy, 0, 1.4),
  });

  // 1. Reset non-overwritten joints and evaluate base pose(s) with smooth clip blending
  resetRigJoints(rig);
  if (typeof pose === 'function') {
    if (blendWeight > 1e-4 && blendWeight < 0.9999 && activeFrom !== activeTo) {
      const tA = timeForAction(activeFrom, blend.fromStartFrame);
      pose(rig, tA, activeFrom, false, paramsForAction(activeFrom));
      const snapA = snapshotRig(rig);

      resetRigJoints(rig);
      const tB = timeForAction(activeTo, blend.toStartFrame);
      pose(rig, tB, activeTo, false, paramsForAction(activeTo));
      const snapB = snapshotRig(rig);

      applyBlendedSnapshot(rig, snapA, snapB, blendWeight);
    } else {
      const act = blendWeight >= 0.9999 ? activeTo : activeFrom;
      const startF = blendWeight >= 0.9999 ? blend.toStartFrame : blend.fromStartFrame;
      pose(rig, timeForAction(act, startF), act, false, paramsForAction(act));
    }
  }

  // 2. Apply layered choreography pose_offsets via passed-in callback
  const po = sampled.pose_offsets || null;
  if (typeof applyPoseOffsets === 'function') {
    applyPoseOffsets(rig, po);
  }

  // 3. Apply smooth, gentle braking / banking / turn / stance weight-transfer dynamics
  //    (attenuated during Jump airborne phases and when heavy authored torso offsets exist)
  const groundActivity = 1 - jumpWeight * 0.7;
  const authoredTorso =
    po && (Math.abs(po.torso_lean_deg || 0) > 15 || Math.abs(po.torso_twist_deg || 0) > 20) ? 0.55 : 1.0;

  // Braking counter-lean & drop vs acceleration forward drive
  const dynPitch =
    (dyn.accelIntensity * 0.10 - dyn.brakeIntensity * 0.14) * groundActivity * authoredTorso;
  const dynHipDrop = (dyn.brakeIntensity * 0.065 + dyn.accelIntensity * 0.025 + dyn.turnInPlace * 0.03) * metrics.legLen * groundActivity;

  // Centripetal banking during curved movement (negative Z tilts +Y toward +X left)
  const bankTarget = clamp(
    -(dyn.aLat * 0.045 + dyn.yawVelRad * dyn.speedHoriz * 0.028),
    -0.18,
    0.18
  ) * groundActivity * authoredTorso;

  // Turn anticipation (head leads chest leads hips)
  const turnLead = clamp(dyn.yawVelRad * 0.13, -0.32, 0.32) * groundActivity;
  const chestTurnLead = clamp(dyn.yawVelRad * 0.065, -0.16, 0.16) * groundActivity * authoredTorso;

  // Turning-in-place weight-transfer step phase
  const turnArc = hasActorWaypoints ? integrateTurnArc(track, frame) : 0;
  const turnStepPhase = turnArc / 2.0; // 1 full L+R cycle per ~115 deg turn
  const turnShiftSign = Math.sin(turnStepPhase * TAU);
  const turnLateralShift = dyn.turnInPlace * 0.055 * metrics.legLen * turnShiftSign;

  // Subtle pelvis lateral weight shift during walking toward the stance foot
  const walkWeightShift =
    locoWeight *
    (1 - runRatio * 0.55) *
    (movingLocomotion ? smoothstep(dyn.speedHoriz / 0.25) : 1) *
    -Math.sin(locoPhase * TAU) *
    0.028 *
    metrics.legLen;

  rig.hips.position.x += turnLateralShift + walkWeightShift;
  rig.hips.position.y -= dynHipDrop;
  rig.hips.rotation.z += bankTarget * 0.35 + (walkWeightShift / Math.max(0.3, metrics.legLen)) * 0.35;
  rig.chest.rotation.x += dynPitch;
  rig.chest.rotation.y += chestTurnLead;
  rig.chest.rotation.z += bankTarget * 0.65;
  rig.neck.rotation.y += turnLead;

  // 4. Update world matrices to inspect FK ankle positions before leg IK
  const rootObj = holder || rig.root;
  rootObj.updateMatrixWorld(true);

  const holderX = holder ? holder.position.x : 0;
  const holderY = holder ? holder.position.y : 0;
  const holderZ = holder ? holder.position.z : 0;
  const holderYawRad = holder ? holder.rotation.y : (sampled.facing_deg || 0) * DEG;

  const rootGroundY = ground(holderX, holderZ);
  const maxTerrainDelta = metrics.legLen * 0.44;
  const normalEps = Math.max(0.08, metrics.footSize * 0.16);
  const supportYAt = (wx, wz) => {
    const delta = clamp(ground(wx, wz) - rootGroundY, -maxTerrainDelta, maxTerrainDelta);
    return holderY + delta;
  };
  // Exact vertical offset from terrain surface to ankle so a slope-aligned sole sits flush
  const slopeAnkleHeightAt = (wx, wz, alignW) => {
    if (alignW <= 1e-3) return metrics.ankleH;
    const n = clampNormalTilt(sampleTerrainNormal(ground, wx, wz, normalEps), 28 * DEG);
    const cosSlope = lerp(1, Math.max(0.86, n[1]), alignW);
    return metrics.ankleH / cosSlope;
  };

  // 5. Compute per-leg ground contact, deterministic anti-skate plant targets, and roll
  const legs = rig.legs || [];
  const legPlans = [];
  const moveLockFactor = movingLocomotion ? smoothstep((dyn.speedHoriz - 0.04) / 0.22) : 0;
  const stanceStart = lerp(0.22, 0.31, runRatio);
  const stanceEnd = lerp(0.78, 0.69, runRatio);
  const stanceRamp = 0.065;

  for (const leg of legs) {
    const { s, ankle } = leg;
    const fkPos = mat4Pos(ankle);
    const fkSupportY = supportYAt(fkPos[0], fkPos[2]);
    const fkAnkleGroundY = fkSupportY + metrics.ankleH;
    // Animation-intended lift relative to the actor's own floor plane (terrain-independent!)
    const localFkLift = fkPos[1] - (holderY + metrics.ankleH);

    let targetX = fkPos[0];
    let targetZ = fkPos[2];
    let targetY = fkPos[1];
    let contactWeight = 0;
    let ikWeight = 0;
    let rollPitch = 0;
    let slopeAlign = 0;

    // A. Locomotion gait contact & deterministic world-space foot plant
    if (locoWeight > 1e-3 && locoTable && moveLockFactor > 1e-3) {
      // Left leg (s = +1) mid-stance at frac = 0.50; Right leg (s = -1) shifted by +0.50
      const phi = s > 0 ? locoPhase : locoPhase + 0.5;
      const cycleIdx = Math.floor(phi);
      const frac = phi - cycleIdx;

      const enterW = smoothstep((frac - stanceStart) / stanceRamp);
      const exitW = 1 - smoothstep((frac - (stanceEnd - stanceRamp)) / stanceRamp);
      const stanceW = enterW * exitW;

      // Deterministic mid-stance phase for this step
      const uMid = cycleIdx + 0.5 - (s > 0 ? 0 : 0.5);
      const { frame: fMid, clamped } = findFrameForLocoPhase(track, uMid, locoTable);
      const midSt = evaluateTrackAt(track, fMid, safeFps);

      // Compute world-space plant position at mid-stance
      let plantBaseX = midSt.position[0];
      let plantBaseZ = midSt.position[2];
      const midYaw = midSt.facing_deg * DEG;
      const midLeftX = Math.cos(midYaw);
      const midLeftZ = -Math.sin(midYaw);
      const midFwdX = Math.sin(midYaw);
      const midFwdZ = Math.cos(midYaw);

      // If mid-stance falls slightly before track start, project backward cleanly along entry velocity
      if (clamped === 'before') {
        const curRate = Math.max(
          0.05,
          locoCycleRatePerFrame(track, track.times[0], safeFps, metrics, stops)
        );
        const df = clamp((uMid - 0) / curRate, -safeFps * 0.5, 0);
        plantBaseX += midSt.velocity[0] * df;
        plantBaseZ += midSt.velocity[2] * df;
      }

      // Slight forward reach of braking lead foot
      const brakeLead = dyn.brakeIntensity * 0.08 * metrics.legLen;
      let plantX = plantBaseX + s * metrics.stanceHalfWidth * midLeftX + brakeLead * midFwdX;
      let plantZ = plantBaseZ + s * metrics.stanceHalfWidth * midLeftZ + brakeLead * midFwdZ;

      // Guard against unreachable plant distances on extreme scripted sprints
      const hipWorldX = holderX + s * metrics.socketX * Math.cos(holderYawRad);
      const hipWorldZ = holderZ - s * metrics.socketX * Math.sin(holderYawRad);
      const maxHorizReach = metrics.legLen * 0.78;
      const pdx = plantX - hipWorldX;
      const pdz = plantZ - hipWorldZ;
      const pHoriz = Math.hypot(pdx, pdz);
      if (pHoriz > maxHorizReach) {
        const k = maxHorizReach / pHoriz;
        plantX = hipWorldX + pdx * k;
        plantZ = hipWorldZ + pdz * k;
      }

      const plantLock = stanceW * locoWeight * moveLockFactor;
      targetX = lerp(fkPos[0], plantX, plantLock);
      targetZ = lerp(fkPos[2], plantZ, plantLock);

      // Heel-strike (negative X pitch = toe up) -> flat foot -> toe-off (positive X pitch = heel up)
      const sp = clamp((frac - stanceStart) / Math.max(1e-4, stanceEnd - stanceStart), 0, 1);
      const heelPhase = 1 - smoothstep(sp / 0.24);
      const toePhase = smoothstep((sp - 0.72) / 0.28);
      const rollAmp = lerp(0.20, 0.26, runRatio) * moveLockFactor;
      rollPitch = (-heelPhase * 0.85 + toePhase * 1.0) * rollAmp * stanceW * locoWeight;

      // Pivot-aware ankle height so heel/toe never dips below sloped or flat ground during roll
      const tSupportY = supportYAt(targetX, targetZ);
      const effAnkleH = slopeAnkleHeightAt(targetX, targetZ, stanceW * locoWeight);
      const pivotLift =
        metrics.ankleH * (Math.cos(rollPitch) - 1) +
        (rollPitch < 0 ? metrics.heelZ : metrics.ballZ) * Math.abs(Math.sin(rollPitch));
      const groundedAnkleY = tSupportY + effAnkleH + pivotLift;

      // During swing, clear terrain under ankle, toe, AND heel so swinging toes never stab into uphill slopes
      const footYaw = holderYawRad + s * metrics.toeAngle;
      const fFwdX = Math.sin(footYaw);
      const fFwdZ = Math.cos(footYaw);
      const toeSupportY = supportYAt(targetX + fFwdX * metrics.ballZ, targetZ + fFwdZ * metrics.ballZ);
      const heelSupportY = supportYAt(targetX - fFwdX * metrics.heelZ, targetZ - fFwdZ * metrics.heelZ);
      const swingClearFloorY = Math.max(tSupportY, toeSupportY, heelSupportY);
      const swingMinY = swingClearFloorY + metrics.ankleH + 0.03 * metrics.legLen;
      const safeFkY = Math.max(fkPos[1], swingMinY);

      contactWeight = stanceW * locoWeight;
      const nonLocoWeight = 1 - locoWeight;

      // Blend with non-locomotion ground contact if transitioning (e.g. Run -> Gasp)
      if (nonLocoWeight > 1e-3) {
        const nonLocoContact = jumpWeight > 0.5
          ? 1 - smoothstep((localFkLift - 0.02) / 0.08)
          : 1 - smoothstep((localFkLift - 0.05) / 0.10);
        contactWeight = clamp(contactWeight + nonLocoWeight * nonLocoContact, 0, 1);
      }

      targetY = lerp(safeFkY, groundedAnkleY, contactWeight);
      // Always clamp against terrain penetration even during swing
      if (targetY < groundedAnkleY - 1e-4) {
        targetY = groundedAnkleY;
        contactWeight = Math.max(contactWeight, 0.85);
      }
      const needsSwingLift = fkPos[1] < swingMinY;
      ikWeight = Math.max(contactWeight, plantLock, needsSwingLift ? 1 : 0);
      slopeAlign = Math.max(contactWeight, needsSwingLift ? 0.65 : 0);
    } else {
      // B. Stationary / Pose / Jump / Dance / In-Place Turn / In-Place Walk
      let turnStepLift = 0;
      if (dyn.turnInPlace > 0.05 && jumpWeight < 0.25) {
        // Alternate foot lift while turning in place so feet step instead of grinding rigidly
        const stepWave = Math.max(0, s * Math.sin(turnStepPhase * TAU));
        turnStepLift = dyn.turnInPlace * 0.075 * metrics.legLen * smoothstep(stepWave);
      }

      if (jumpWeight > 0.01) {
        // Preserve Jump airborne lift completely; lock anticipation & landing soles to ground
        const groundProximity = 1 - smoothstep((localFkLift - 0.025) / 0.09);
        contactWeight = lerp(1 - smoothstep((localFkLift - 0.05) / 0.10), groundProximity, jumpWeight);
      } else if (locoWeight > 0.01) {
        // In-place Walk/Run: contact follows stance phase, never penetrates floor
        const phi = s > 0 ? locoPhase : locoPhase + 0.5;
        const frac = phi - Math.floor(phi);
        const enterW = smoothstep((frac - stanceStart) / stanceRamp);
        const exitW = 1 - smoothstep((frac - (stanceEnd - stanceRamp)) / stanceRamp);
        contactWeight = enterW * exitW * locoWeight + (1 - locoWeight) * (1 - smoothstep((localFkLift - 0.05) / 0.10));
      } else {
        // Idle, Gasp, Wave, Story, Curious, Wink, Dance, Crouch:
        // Firmly grounded whenever animation intends foot on floor (fixes crouch & downhill slopes!)
        contactWeight = 1 - smoothstep((localFkLift - 0.06) / 0.10);
      }

      const groundedAnkleY = fkSupportY + slopeAnkleHeightAt(fkPos[0], fkPos[2], contactWeight);

      if (turnStepLift > 1e-4) {
        contactWeight *= 1 - smoothstep(turnStepLift / (0.04 * metrics.legLen));
        targetY = groundedAnkleY + turnStepLift;
        ikWeight = Math.max(contactWeight, smoothstep(turnStepLift / (0.015 * metrics.legLen)));
      } else {
        targetY = lerp(Math.max(fkPos[1], groundedAnkleY), groundedAnkleY, contactWeight);
        ikWeight = Math.max(contactWeight, fkPos[1] < groundedAnkleY ? 1 : 0);
      }
      slopeAlign = contactWeight;
    }

    legPlans.push({
      leg,
      target: [targetX, targetY, targetZ],
      contactWeight,
      ikWeight,
      rollPitch,
      slopeAlign,
      extraFootYaw: 0,
    });
  }

  // 5.5 Optional directed emergency stop (lower-body hips + lead/trailing foot override)
  //     Evaluated AFTER standard FK legPlans so blending in/out at reachStart & settle is
  //     completely uncontaminated and pop-free, while leaving chest/arms/head untouched.
  const stopEval =
    stops.length > 0
      ? evaluateDirectedStop({
          stops,
          evalTrack: (f) => evaluateTrackAt(track, f, safeFps),
          frame,
          fps: safeFps,
          metrics,
          ground,
          supportYAt,
          slopeAnkleHeightAt,
          sampleNormal: (wx, wz, eps) => sampleTerrainNormal(ground, wx, wz, eps),
          normalEps,
          holderX,
          holderZ,
          holderYawRad,
          baseHipsPos: copyVec3(rig.hips.position),
          baseHipsQuat: copyQuat(rig.hips),
          authoredCrouch: po?.crouch || 0,
          isLocomotionAction,
        })
      : null;

  if (stopEval) {
    rig.hips.position.set(stopEval.hipsPos[0], stopEval.hipsPos[1], stopEval.hipsPos[2]);
    setQuat(rig.hips, stopEval.hipsQuat);
    rootObj.updateMatrixWorld(true);
    for (let i = 0; i < legPlans.length; i++) {
      legPlans[i] = stopEval.blendLegPlan(legPlans[i].leg, legPlans[i]);
    }
  }

  // 6. Pelvis vertical adaptation for uneven terrain & leg reachability
  //    Lower pelvis just enough so the lowest grounded stance foot is reachable without
  //    stretching; raise pelvis slightly if extreme crouch + uphill would crush knees past limit.
  let pelvisDrop = 0;
  let pelvisLift = 0;
  const maxComfortReach = metrics.legLen * 0.995;
  const minComfortReach = metrics.legLen * 0.30;

  for (const plan of legPlans) {
    if (plan.contactWeight < 0.25) continue;
    const thighWorld = mat4Pos(plan.leg.thigh);
    const dx = plan.target[0] - thighWorld[0];
    const dy = plan.target[1] - thighWorld[1];
    const dz = plan.target[2] - thighWorld[2];
    const horiz = Math.hypot(dx, dz);
    const dist = Math.hypot(dx, dy, dz);

    if (dist > maxComfortReach && horiz < maxComfortReach) {
      // Required vertical span below hip to achieve maxComfortReach
      const maxVert = Math.sqrt(Math.max(0, maxComfortReach * maxComfortReach - horiz * horiz));
      const neededDrop = Math.max(0, (thighWorld[1] - plan.target[1]) - maxVert);
      pelvisDrop = Math.max(pelvisDrop, neededDrop * plan.contactWeight);
    }

    if (dist < minComfortReach) {
      const neededLift = minComfortReach - dist;
      pelvisLift = Math.max(pelvisLift, neededLift * plan.contactWeight);
    }
  }

  pelvisDrop = clamp(pelvisDrop, 0, metrics.legLen * 0.42);
  pelvisLift = clamp(pelvisLift, 0, metrics.legLen * 0.25);
  const netPelvisY = pelvisLift - pelvisDrop;
  if (Math.abs(netPelvisY) > 1e-5) {
    rig.hips.position.y += netPelvisY;
    rootObj.updateMatrixWorld(true);
  }

  // 7. Solve analytical 2-bone leg IK and terrain/roll ankle alignment per leg
  const contacts = [];
  for (const plan of legPlans) {
    if (plan.ikWeight > 1e-4) {
      solveLegTwoBoneIK(rig, plan.leg, plan.target, plan.ikWeight, metrics);
    }
    plan.leg.thigh.updateMatrixWorld(true);

    if (
      plan.slopeAlign > 1e-3 ||
      Math.abs(plan.rollPitch) > 1e-4 ||
      Math.abs(plan.extraFootYaw || 0) > 1e-4
    ) {
      const anklePos = mat4Pos(plan.leg.ankle);
      const gNormal = sampleTerrainNormal(ground, anklePos[0], anklePos[2], normalEps);
      solveFootAnkleOrientation(
        plan.leg,
        holderYawRad,
        gNormal,
        plan.slopeAlign,
        plan.rollPitch,
        metrics.toeAngle,
        plan.extraFootYaw || 0
      );
    }

    contacts.push({
      side: plan.leg.s,
      contactWeight: plan.contactWeight,
      target: plan.target,
      rollPitch: plan.rollPitch,
    });
  }

  // Keep skirt morphs synced with IK-solved thigh pitch angles
  updateSkirtMorphs(rig);

  // 8. Final matrix update so downstream facial acting and hand-prop attachment read exact transforms
  rootObj.updateMatrixWorld(true);

  return {
    phase: locoPhase,
    blend: { from: activeFrom, to: activeTo, weight: blendWeight },
    contacts,
    pelvisDrop: pelvisDrop - pelvisLift,
    dynamics: dyn,
    stop: stopEval ? stopEval.telemetry : null,
  };
}
