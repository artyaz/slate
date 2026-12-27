// Reusable, seek-deterministic upper-body performance layer for Slate Studio rigs.
//
// Layers AFTER `poseActor()` and BEFORE `applyFacialPerformance()` / final world-matrix update:
// 1. Sprint arm range, contralateral counter-swing, dynamic elbow pumping, humeral sweep,
//    wrist follow-through, and natural athletic sprint hands (fixing static pose_offsets
//    that otherwise bias/mute sprint arm swing and clamp elbows rigid).
// 2. Authored strong stops (`actorPlan.stops`): danger recognition right before heel plant,
//    visible backward chest recoil on plant/skid, forward overshoot tip over the near edge
//    at catch with head counteraction preserving facial gaze, asymmetric windmilling arms
//    in readable face-cleared arcs with delayed elbow & wrist follow-through, open-splay
//    balance hands, and smooth damping/blend-out by settle_frame.
//
// Zero external imports so it runs natively in both browser ES modules and Node tests.
// Never mutates `rig.hips` or `rig.legs` (lower body is owned by locomotion).

const TAU = Math.PI * 2;
const HALF_PI = Math.PI * 0.5;
const DEG = Math.PI / 180;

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

function softClamp(x, lo, hi, margin = 0.12) {
  if (x > hi - margin) {
    const d = (x - (hi - margin)) / margin;
    return hi - margin + margin * Math.tanh(d);
  }
  if (x < lo + margin) {
    const d = ((lo + margin) - x) / margin;
    return lo + margin - margin * Math.tanh(d);
  }
  return x;
}

// ============================================================================
// Pure-JS 3D Rotation & Chest-Local Arm Kinematics (for exact clearance guard)
// ============================================================================

function rotateXYZ(x, y, z, rx, ry, rz) {
  // Three.js Euler 'XYZ' applies R = Rx * Ry * Rz
  const cz = Math.cos(rz), sz = Math.sin(rz);
  const x1 = x * cz - y * sz;
  const y1 = x * sz + y * cz;
  const z1 = z;

  const cy = Math.cos(ry), sy = Math.sin(ry);
  const x2 = x1 * cy + z1 * sy;
  const y2 = y1;
  const z2 = -x1 * sy + z1 * cy;

  const cx = Math.cos(rx), sx = Math.sin(rx);
  return [
    x2,
    y2 * cx - z2 * sx,
    y2 * sx + z2 * cx,
  ];
}

function rotateXYZInverse(x, y, z, rx, ry, rz) {
  // Inverse of Three.js Euler 'XYZ' (R = Rx * Ry * Rz) is Rz(-rz) * Ry(-ry) * Rx(-rx)
  const cx = Math.cos(-rx), sx = Math.sin(-rx);
  const x1 = x;
  const y1 = y * cx - z * sx;
  const z1 = y * sx + z * cx;

  const cy = Math.cos(-ry), sy = Math.sin(-ry);
  const x2 = x1 * cy + z1 * sy;
  const y2 = y1;
  const z2 = -x1 * sy + z1 * cy;

  const cz = Math.cos(-rz), sz = Math.sin(-rz);
  return [
    x2 * cz - y2 * sz,
    x2 * sz + y2 * cz,
    z2,
  ];
}

function rotateByQuat(vx, vy, vz, q) {
  const qx = q?.x || 0;
  const qy = q?.y || 0;
  const qz = q?.z || 0;
  const qw = isFiniteNum(q?.w) ? q.w : 1;
  const tx = 2 * (qy * vz - qz * vy);
  const ty = 2 * (qz * vx - qx * vz);
  const tz = 2 * (qx * vy - qy * vx);
  return [
    vx + qw * tx + (qy * tz - qz * ty),
    vy + qw * ty + (qz * tx - qx * tz),
    vz + qw * tz + (qx * ty - qy * tx),
  ];
}

function distToSegment3(p, a, b) {
  const abx = b[0] - a[0];
  const aby = b[1] - a[1];
  const abz = b[2] - a[2];
  const apx = p[0] - a[0];
  const apy = p[1] - a[1];
  const apz = p[2] - a[2];
  const lenSq = abx * abx + aby * aby + abz * abz;
  const t = lenSq > 1e-12 ? clamp((apx * abx + apy * aby + apz * abz) / lenSq, 0, 1) : 0;
  const cx = a[0] + abx * t;
  const cy = a[1] + aby * t;
  const cz = a[2] + abz * t;
  return Math.hypot(p[0] - cx, p[1] - cy, p[2] - cz);
}

function rotateZXY(x, y, z, rx, ry, rz) {
  // Three.js Euler 'ZXY' applies R = Rz * Rx * Ry
  const cy = Math.cos(ry), sy = Math.sin(ry);
  const x1 = x * cy + z * sy;
  const y1 = y;
  const z1 = -x * sy + z * cy;

  const cx = Math.cos(rx), sx = Math.sin(rx);
  const x2 = x1;
  const y2 = y1 * cx - z1 * sx;
  const z2 = y1 * sx + z1 * cx;

  const cz = Math.cos(rz), sz = Math.sin(rz);
  return [
    x2 * cz - y2 * sz,
    x2 * sz + y2 * cz,
    z2,
  ];
}

// Convert a unit upper-arm direction (shoulder -> elbow, rest = (0, -1, 0)) into
// ZXY Euler (rx, rz) without gimbal flip. Keeps |rx| <= 1.38 so cos(rx) > 0.19.
function dirToUpperZXY(ux, uy, uz) {
  const len = Math.hypot(ux, uy, uz) || 1;
  const nx = ux / len;
  const ny = uy / len;
  const nz = uz / len;
  const rx = Math.asin(clamp(-nz, -0.98, 0.98));
  const rz = Math.atan2(nx, -ny);
  return { rx: clamp(rx, -1.38, 1.38), rz };
}

// Compute elbow, wrist, and palm-tip positions in chest-local space.
function computeArmPointsChestLocal(arm, rx, ry, rz, ex, ey, ez, handLen) {
  const sx = arm.upper.position?.x || 0;
  const sy = arm.upper.position?.y || 0;
  const sz = arm.upper.position?.z || 0;
  const l1 = Math.abs(arm.elbow.position?.y || 0.45);
  const l2 = Math.abs(arm.wrist.position?.y || 0.40);

  const [eDx, eDy, eDz] = rotateZXY(0, -l1, 0, rx, ry, rz);
  const elbowPt = [sx + eDx, sy + eDy, sz + eDz];

  const [fLocalX, fLocalY, fLocalZ] = rotateXYZ(0, -l2, 0, ex, ey, ez);
  const [fDx, fDy, fDz] = rotateZXY(fLocalX, fLocalY, fLocalZ, rx, ry, rz);
  const wristPt = [elbowPt[0] + fDx, elbowPt[1] + fDy, elbowPt[2] + fDz];

  const [hLocalX, hLocalY, hLocalZ] = rotateXYZ(0, -(l2 + handLen), 0, ex, ey, ez);
  const [hDx, hDy, hDz] = rotateZXY(hLocalX, hLocalY, hLocalZ, rx, ry, rz);
  const handPt = [elbowPt[0] + hDx, elbowPt[1] + hDy, elbowPt[2] + hDz];

  return { elbowPt, wristPt, handPt };
}

function getHeadExclusionInChest(rig) {
  const trunk = isFiniteNum(rig?.trunk) ? rig.trunk : 1.0;
  const headSize = isFiniteNum(rig?.headSize) ? rig.headSize : 1.0;
  const neckY = isFiniteNum(rig?.neck?.position?.y) ? rig.neck.position.y : trunk - 0.02;
  const hx0 = isFiniteNum(rig?.head?.position?.x) ? rig.head.position.x : 0;
  const hy0 = isFiniteNum(rig?.head?.position?.y) ? rig.head.position.y : 0.16 + 0.616 * headSize;
  const hz0 = isFiniteNum(rig?.head?.position?.z) ? rig.head.position.z : 0.038;

  const nrx = rig?.neck?.rotation?.x || 0;
  const nry = rig?.neck?.rotation?.y || 0;
  const nrz = rig?.neck?.rotation?.z || 0;
  const [rhx, rhy, rhz] = rotateXYZ(hx0, hy0, hz0, nrx, nry, nrz);

  return {
    headCenter: [rhx, neckY + rhy, rhz],
    headRadius: 0.60 * headSize,
    neckY,
    headSize,
  };
}

// Smoothly push an arm outward/externally if elbow, wrist, or hand encroaches
// on the head/face sphere or upper-torso core. Deterministic and C1 smooth.
function applyArmClearanceGuard(rig, arm, headInfo) {
  const s = arm.s >= 0 ? 1 : -1;
  const shoulderX = Math.abs(arm.upper.position?.x || 0.4);
  const handScale = 0.76 + 0.57 * (isFiniteNum(rig?.p?.hands) ? rig.p.hands : 0.5);
  const handLen = 0.22 * handScale;
  const torsoR = shoulderX * 0.72;
  const { headCenter, headRadius, neckY } = headInfo;

  let rx = arm.upper.rotation.x;
  let ry = arm.upper.rotation.y;
  let rz = arm.upper.rotation.z;
  let ex = clamp(arm.elbow.rotation.x, -1.86, -0.04);
  const ey = arm.elbow.rotation.y;
  const ez = arm.elbow.rotation.z;

  // Iterative smooth push-out (3 micro-passes converge cleanly without jumps)
  for (let pass = 0; pass < 3; pass++) {
    const { elbowPt, wristPt, handPt } = computeArmPointsChestLocal(arm, rx, ry, rz, ex, ey, ez, handLen);

    let maxPen = 0;
    let needsFacePush = false;

    for (const [pt, pad] of [
      [elbowPt, 0.06],
      [wristPt, 0.10],
      [handPt, 0.12],
    ]) {
      // 1. Head & face sphere check
      const dx = pt[0] - headCenter[0];
      const dy = pt[1] - headCenter[1];
      const dz = pt[2] - headCenter[2];
      const dist = Math.hypot(dx, dy, dz);
      const minDist = headRadius + pad;
      if (dist < minDist) {
        const pen = minDist - dist;
        if (pen > maxPen) {
          maxPen = pen;
          needsFacePush = true;
        }
      }

      // 2. Front-of-face cone (keeps hands from slicing across nose/eyes)
      const faceZ = headCenter[2] + 0.24 * headInfo.headSize;
      const fdx = pt[0] - headCenter[0];
      const fdy = pt[1] - (headCenter[1] - 0.06 * headInfo.headSize);
      const fdz = pt[2] - faceZ;
      const fDist = Math.hypot(fdx, fdy, fdz);
      const fMin = 0.44 * headInfo.headSize + pad;
      if (fDist < fMin) {
        const pen = fMin - fDist;
        if (pen > maxPen) {
          maxPen = pen;
          needsFacePush = true;
        }
      }

      // 3. Upper-torso core cylinder check (prevent arm cutting through chest)
      if (pt[1] > 0.02 && pt[1] < neckY + 0.06) {
        const cDist = Math.hypot(pt[0], pt[2] - 0.02);
        const cMin = torsoR + pad * 0.55;
        if (cDist < cMin) {
          const pen = (cMin - cDist) * 0.85;
          if (pen > maxPen) maxPen = pen;
        }
      }
    }

    if (maxPen <= 1e-4) break;

    // Push upper arm smoothly outward (+s*rz), rotate humerus externally (+s*ry),
    // and gently open an overly tight elbow if encroaching on the face.
    const push = clamp(maxPen * 1.15, 0, 0.55);
    rz += s * push * 0.85;
    ry = clamp(ry + s * push * 0.55, -0.85, 0.85);
    if (needsFacePush) {
      // Keep rx safely below -1.35 if high forward lift is causing face proximity
      if (rx < -1.15) rx = lerp(rx, -1.10, clamp(push * 1.2, 0, 0.65));
      if (ex < -1.35) ex = lerp(ex, -1.20, clamp(push * 1.1, 0, 0.55));
    }
    rz = clamp(rz, -2.55, 2.55);
  }

  arm.upper.rotation.order = 'ZXY';
  arm.upper.rotation.set(rx, ry, rz);
  arm.elbow.rotation.x = clamp(ex, -1.86, -0.04);
}

// Compute read-only anterior thigh/knee capsules in chest-local space so
// sprinting hands smoothly clear a lifted knee even under strong torso twist.
function getLegCapsulesInChest(rig) {
  const legs = rig?.legs;
  if (!Array.isArray(legs) || legs.length === 0) return [];

  const crx = rig.chest?.rotation?.x || 0;
  const cry = rig.chest?.rotation?.y || 0;
  const crz = rig.chest?.rotation?.z || 0;
  const csy = isFiniteNum(rig.chest?.scale?.y) && Math.abs(rig.chest.scale.y) > 1e-4
    ? rig.chest.scale.y
    : 1;

  const toChest = (pt) => {
    const [x, y, z] = rotateXYZInverse(pt[0], pt[1], pt[2], crx, cry, crz);
    return [x, y / csy, z];
  };

  const legR = 0.165 + 0.035 * (isFiniteNum(rig.p?.build) ? rig.p.build : 0.5)
    + 0.04 * (isFiniteNum(rig.p?.baggy) ? rig.p.baggy : 0.5);
  const out = [];

  for (const leg of legs) {
    if (!leg?.thigh || !leg?.knee) continue;
    const tx = leg.thigh.position?.x || 0;
    const ty = leg.thigh.position?.y || 0;
    const tz = leg.thigh.position?.z || 0;
    const kneeY = isFiniteNum(leg.knee.position?.y) ? leg.knee.position.y : -(rig.leg || 1.0) * 0.5;
    const q = leg.thigh.quaternion;
    const hasQuat = q && isFiniteNum(q.x) && isFiniteNum(q.y) && isFiniteNum(q.z) && isFiniteNum(q.w);

    const rotThigh = (vx, vy, vz) => (
      hasQuat
        ? rotateByQuat(vx, vy, vz, q)
        : rotateZXY(vx, vy, vz, leg.thigh.rotation?.x || 0, leg.thigh.rotation?.y || 0, leg.thigh.rotation?.z || 0)
    );

    const [mx, my, mz] = rotThigh(0, kneeY * 0.45, 0.03);
    const [kx, ky, kz] = rotThigh(0, kneeY, 0.045);
    out.push({
      a: toChest([tx + mx, ty + my, tz + mz]),
      b: toChest([tx + kx, ty + ky, tz + kz]),
      radius: legR,
    });
  }

  return out;
}

// Smoothly clear sprinting wrists/hands/curled fingertips away from a lifted
// thigh/knee without mutating lower-body joints or flaring arms laterally when clear.
function applySprintKneeClearanceGuard(rig, arm, legCapsules, sprintWeight) {
  if (!legCapsules.length || sprintWeight <= 1e-4) return;
  const s = arm.s >= 0 ? 1 : -1;
  const handScale = 0.76 + 0.57 * (isFiniteNum(rig?.p?.hands) ? rig.p.hands : 0.5);
  const sx = arm.upper.position?.x || 0;
  const sy = arm.upper.position?.y || 0;
  const sz = arm.upper.position?.z || 0;
  const l1 = Math.abs(arm.elbow.position?.y || 0.45);
  const l2 = Math.abs(arm.wrist.position?.y || 0.40);

  let rx = arm.upper.rotation.x;
  let ry = arm.upper.rotation.y;
  let rz = arm.upper.rotation.z;
  let ex = clamp(arm.elbow.rotation.x, -1.84, -0.10);
  const ey = arm.elbow.rotation.y;
  const ez = arm.elbow.rotation.z;
  const wx = arm.wrist.rotation.x;
  const wy = arm.wrist.rotation.y;
  const wz = arm.wrist.rotation.z;

  // Curled fingertip & palm-center offsets in wrist-local space (accounts for
  // hand socket's built-in s*0.25 rad Y rotation and inward finger curl on -Z).
  const [tipSockX, tipSockY, tipSockZ] = rotateXYZ(0, -0.285 * handScale, -0.14 * handScale, 0, s * 0.25, 0);
  const [tipWX, tipWY, tipWZ] = rotateXYZ(tipSockX, tipSockY, tipSockZ, wx, wy, wz);
  const [palmWX, palmWY, palmWZ] = rotateXYZ(0, -0.15 * handScale, -0.04 * handScale, wx, wy, wz);

  for (let pass = 0; pass < 3; pass++) {
    const [eDx, eDy, eDz] = rotateZXY(0, -l1, 0, rx, ry, rz);
    const ex0 = sx + eDx, ey0 = sy + eDy, ez0 = sz + eDz;

    const toChestFromForearm = (fx, fy, fz) => {
      const [lx, ly, lz] = rotateXYZ(fx, fy, fz, ex, ey, ez);
      const [dx, dy, dz] = rotateZXY(lx, ly, lz, rx, ry, rz);
      return [ex0 + dx, ey0 + dy, ez0 + dz];
    };

    const wristPt = toChestFromForearm(0, -l2, 0);
    const palmPt = toChestFromForearm(palmWX, -l2 + palmWY, palmWZ);
    const tipPt = toChestFromForearm(tipWX, -l2 + tipWY, tipWZ);

    let maxPen = 0;
    const softBand = 0.09;
    for (const [pt, pad] of [
      [wristPt, 0.055],
      [palmPt, 0.065],
      [tipPt, 0.075],
    ]) {
      for (const cap of legCapsules) {
        const d = distToSegment3(pt, cap.a, cap.b);
        const outerD = cap.radius + pad + softBand;
        if (d < outerD) {
          // C1-smooth quadratic onset across softBand prevents single-frame twitches.
          const rawPen = outerD - d;
          const pen = rawPen < softBand
            ? (rawPen * rawPen) / (2 * softBand)
            : rawPen - softBand * 0.5;
          if (pen > maxPen) maxPen = pen;
        }
      }
    }

    if (maxPen <= 1e-4) break;

    const push = clamp(maxPen * 1.15 * sprintWeight, 0, 0.24);
    // Gently rotate humerus externally (+s*ry) and abduct slightly (+s*rz) so
    // curled fingertips sweep smoothly outside the lifted knee without snapping.
    ry = clamp(ry + s * push * 0.80, -0.58, 0.58);
    rz = clamp(rz + s * push * 0.42, -1.85, 1.85);
    if (rx <= 0.05) {
      ex = clamp(ex - push * 0.28, -1.80, -0.18);
    }
  }

  arm.upper.rotation.order = 'ZXY';
  arm.upper.rotation.set(rx, ry, rz);
  arm.elbow.rotation.x = clamp(ex, -1.84, -0.10);
}

// ============================================================================
// Monotone PCHIP Curve Evaluator (C1 smooth, zero unintended overshoot)
// ============================================================================

function evalPchip(times, values, t) {
  const n = times.length;
  if (n === 0) return 0;
  if (n === 1 || t <= times[0]) return values[0];
  if (t >= times[n - 1]) return values[n - 1];

  const h = new Array(n - 1);
  const d = new Array(n - 1);
  for (let i = 0; i < n - 1; i++) {
    h[i] = Math.max(1e-6, times[i + 1] - times[i]);
    d[i] = (values[i + 1] - values[i]) / h[i];
  }

  const m = new Array(n).fill(0);
  for (let i = 1; i < n - 1; i++) {
    if (d[i - 1] * d[i] > 0 && Math.abs(d[i - 1]) > 1e-9 && Math.abs(d[i]) > 1e-9) {
      const w1 = 2 * h[i] + h[i - 1];
      const w2 = h[i] + 2 * h[i - 1];
      m[i] = (w1 + w2) / (w1 / d[i - 1] + w2 / d[i]);
    }
  }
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

  let seg = 0;
  while (seg + 1 < n - 1 && t > times[seg + 1]) seg++;
  const span = h[seg];
  const u = clamp((t - times[seg]) / span, 0, 1);
  const u2 = u * u;
  const u3 = u2 * u;
  return (
    (2 * u3 - 3 * u2 + 1) * values[seg] +
    (u3 - 2 * u2 + u) * span * m[seg] +
    (-2 * u3 + 3 * u2) * values[seg + 1] +
    (u3 - u2) * span * m[seg + 1]
  );
}

// ============================================================================
// Offset Capture Helper (used by actor-performance.mjs around applyPoseOffsets)
// ============================================================================

export function captureUpperBodyOffsets(rig, po, applyFn) {
  if (!rig || typeof applyFn !== 'function') return null;

  const preChest = rig.chest ? [rig.chest.rotation.x, rig.chest.rotation.y, rig.chest.rotation.z] : [0, 0, 0];
  const preNeck = rig.neck ? [rig.neck.rotation.x, rig.neck.rotation.y, rig.neck.rotation.z] : [0, 0, 0];
  const preArms = (rig.arms || []).map((a) => ({
    s: a.s,
    upper: [a.upper.rotation.x, a.upper.rotation.y, a.upper.rotation.z],
    elbow: [a.elbow.rotation.x, a.elbow.rotation.y, a.elbow.rotation.z],
    wrist: [a.wrist.rotation.x, a.wrist.rotation.y, a.wrist.rotation.z],
  }));

  applyFn(rig, po);

  const chestDelta = rig.chest
    ? [
        rig.chest.rotation.x - preChest[0],
        rig.chest.rotation.y - preChest[1],
        rig.chest.rotation.z - preChest[2],
      ]
    : [0, 0, 0];
  const neckDelta = rig.neck
    ? [
        rig.neck.rotation.x - preNeck[0],
        rig.neck.rotation.y - preNeck[1],
        rig.neck.rotation.z - preNeck[2],
      ]
    : [0, 0, 0];
  const armDeltas = (rig.arms || []).map((a, i) => ({
    s: a.s,
    upper: [
      a.upper.rotation.x - preArms[i].upper[0],
      a.upper.rotation.y - preArms[i].upper[1],
      a.upper.rotation.z - preArms[i].upper[2],
    ],
    elbow: [
      a.elbow.rotation.x - preArms[i].elbow[0],
      a.elbow.rotation.y - preArms[i].elbow[1],
      a.elbow.rotation.z - preArms[i].elbow[2],
    ],
  }));

  return { po: po || null, preChest, preNeck, preArms, chestDelta, neckDelta, armDeltas };
}

// ============================================================================
// Stop Event Normalization & Window Evaluation
// ============================================================================

function getQuatYaw(obj) {
  const q = obj?.quaternion;
  if (!q) return obj?.rotation?.y || 0;
  const siny = 2 * (q.w * q.y + q.x * q.z);
  const cosy = 1 - 2 * (q.y * q.y + q.z * q.z);
  return Math.atan2(siny, cosy);
}

export function normalizeStopEvents(rawStops, fps = 24) {
  if (!Array.isArray(rawStops) || rawStops.length === 0) return [];
  const safeFps = isFiniteNum(fps) && fps > 1e-3 ? fps : 24;
  const recogLead = clamp(Math.round(safeFps * 0.30), 5, 14);
  const out = [];

  for (const raw of rawStops) {
    if (!raw || typeof raw !== 'object' || !isFiniteNum(raw.plant_frame)) continue;
    const plant = raw.plant_frame;
    const skidEnd = isFiniteNum(raw.skid_end_frame)
      ? raw.skid_end_frame
      : plant + 0.35 * safeFps;
    const catchF = isFiniteNum(raw.catch_frame)
      ? raw.catch_frame
      : skidEnd + 0.30 * safeFps;
    const settle = isFiniteNum(raw.settle_frame)
      ? raw.settle_frame
      : catchF + 0.55 * safeFps;
    if (![plant, skidEnd, catchF, settle].every(isFiniteNum)) continue;
    if (!(plant < skidEnd && skidEnd < catchF && catchF < settle)) continue;

    const intensity = isFiniteNum(raw.intensity) ? clamp(raw.intensity, 0, 1) : 1.0;
    if (intensity <= 1e-4) continue;

    const footStr = typeof raw.lead_foot === 'string' ? raw.lead_foot.trim().toLowerCase() : 'right';
    const leadFoot = footStr === 'left' ? 'left' : 'right';
    out.push({
      plant_frame: plant,
      skid_end_frame: skidEnd,
      catch_frame: catchF,
      settle_frame: settle,
      recog_start_frame: plant - recogLead,
      recog_lead_frames: recogLead,
      lead_foot: leadFoot,
      lead_sign: leadFoot === 'left' ? 1 : -1,
      intensity,
    });
  }

  out.sort((a, b) => a.plant_frame - b.plant_frame);
  return out;
}

// Compute compact-support envelope weight and phase kinematics for one stop event.
function evaluateSingleStop(stop, frame, fps) {
  const {
    recog_start_frame: recogStart,
    recog_lead_frames: recogLead,
    plant_frame: plant,
    skid_end_frame: skidEnd,
    catch_frame: catchF,
    settle_frame: settle,
    lead_sign: leadSign,
    intensity,
  } = stop;

  if (frame <= recogStart || frame >= settle) return null;

  const skidSpan = Math.max(1e-4, skidEnd - plant);
  const catchSpan = Math.max(1e-4, catchF - skidEnd);
  const settleSpan = Math.max(1e-4, settle - catchF);
  const totalStopSpan = Math.max(1e-4, settle - plant);

  const entryEnv = smoothstep((frame - recogStart) / Math.max(1e-4, recogLead));
  const exitEnv = 1 - smoothstep((frame - catchF) / settleSpan);
  const masterEnv = entryEnv * exitEnv;
  if (masterEnv <= 1e-6) return null;

  // Recognition danger bump: rises right before heel plant, subsides through early skid.
  const recogIn = smoothstep((frame - recogStart) / Math.max(1e-4, 0.55 * recogLead));
  const recogOut = 1 - smoothstep((frame - (plant - 0.10 * recogLead)) / Math.max(1e-4, 0.35 * skidSpan + 0.10 * recogLead));
  const recogBell = recogIn * recogOut;

  // Heel-plant recoil bump: peaks around early skid.
  const recoilIn = smoothstep((frame - (plant - 0.35 * recogLead)) / Math.max(1e-4, 0.35 * recogLead + 0.25 * skidSpan));
  const recoilOut = 1 - smoothstep((frame - (plant + 0.30 * skidSpan)) / Math.max(1e-4, 0.70 * skidSpan));
  const recoilBell = recoilIn * recoilOut;

  // Catch overshoot bump: peaks around catch_frame.
  const catchIn = smoothstep((frame - skidEnd) / catchSpan);
  const catchOut = 1 - smoothstep((frame - catchF) / Math.max(1e-4, 0.68 * settleSpan));
  const catchBell = catchIn * catchOut;

  // Monotonic decelerating windmill phase driven by real seconds (FPS-invariant).
  const durSec = Math.max(0.35, totalStopSpan / fps);
  const baseCycles = clamp(durSec * 1.12, 0.92, 1.75) * (0.72 + 0.28 * intensity);
  const uStop = clamp((frame - plant) / totalStopSpan, 0, 1);
  // Smooth pre-plant ramp so phase has continuous derivative across plant_frame too.
  const prePlantU = clamp((frame - recogStart) / Math.max(1e-4, recogLead), 0, 1);
  const prePhaseOffset = -0.14 * (1 - smoothstep(prePlantU));
  const phaseProg = uStop * (1.28 - 0.28 * uStop * uStop) + prePhaseOffset;

  // Windmill oscillation amplitude rises cleanly from recognition -> full across skid/catch -> damps out.
  const millRampIn = smoothstep((frame - (plant - 0.30 * recogLead)) / Math.max(1e-4, 0.30 * recogLead + 0.85 * skidSpan));

  return {
    stop,
    leadSign,
    intensity,
    entryEnv,
    exitEnv,
    masterEnv,
    recogBell,
    recoilBell,
    catchBell,
    uStop,
    skidSpan,
    catchSpan,
    settleSpan,
    phaseProg,
    baseCycles,
    millRampIn,
  };
}

// ============================================================================
// Sprint Upper-Body Correction (Arm Range, Counter-Swing, Dynamic Elbow, Hands)
// ============================================================================

function computeRunWeight(wp, poseInfo) {
  const blend = poseInfo?.blend || wp?.action_blend;
  if (blend && blend.from && blend.to) {
    const w = clamp(isFiniteNum(blend.weight) ? blend.weight : 0, 0, 1);
    if (blend.from === 'Run' && blend.to === 'Run') return 1;
    if (blend.from === 'Run') return 1 - w;
    if (blend.to === 'Run') return w;
    return 0;
  }
  return wp?.action === 'Run' ? 1 : 0;
}

function applySprintCorrection({
  rig,
  wp,
  poseInfo,
  frame,
  fps,
  offsetCapture,
  runWeight,
  stopSuppression,
  handGripOut,
}) {
  const sprintW = clamp(runWeight * (1 - stopSuppression), 0, 1);
  if (sprintW <= 1e-4 || !rig?.arms?.length) return;

  const safeFps = isFiniteNum(fps) && fps > 1e-3 ? fps : 24;
  const phase = isFiniteNum(poseInfo?.phase)
    ? poseInfo.phase
    : Math.max(0, (frame / safeFps) * Math.max(0, wp?.speed ?? 1)) / 0.68;

  const angle = (phase % 1) * TAU;
  const b = Math.sin(angle);
  const c = Math.cos(angle);

  // Speed & energy scaling so full sprints get full athletic range, slow jogs stay proportional.
  const speedHoriz = isFiniteNum(poseInfo?.dynamics?.speedHoriz)
    ? poseInfo.dynamics.speedHoriz
    : wp?.velocity
      ? Math.hypot(wp.velocity[0] || 0, wp.velocity[2] || 0) * safeFps
      : 3.0;
  const energy = clamp(isFiniteNum(wp?.energy) ? wp.energy : rig.p?.energy ?? 0.62, 0.2, 1.4);
  const speedFactor = speedHoriz > 1e-3 ? lerp(0.58, 1.08, smoothstep((speedHoriz - 0.8) / 3.4)) : 0.85;
  const driveScale = clamp(speedFactor * (0.72 + 0.34 * Math.min(energy, 1.2)), 0.52, 1.15);

  const po = offsetCapture?.po || wp?.pose_offsets || null;

  // Subtle athletic chest counter-roll synced to stride (gentle, bounded).
  if (rig.chest) {
    rig.chest.rotation.z += 0.048 * b * driveScale * sprintW;
  }

  for (let i = 0; i < rig.arms.length; i++) {
    const arm = rig.arms[i];
    const s = arm.s >= 0 ? 1 : -1;
    const isLeft = s > 0;

    // 1. Recover clean pre-offset Run arm rotations so static layered pose_offsets
    //    cannot pin one arm forward/back or lock elbows at -1.88.
    const delta = offsetCapture?.armDeltas?.[i];
    const curUpperX = arm.upper.rotation.x;
    const curUpperY = arm.upper.rotation.y;
    const curUpperZ = arm.upper.rotation.z;
    const curElbowX = arm.elbow.rotation.x;

    // Preserve intentional lateral arm_reach (e.g. glance balance) and strong intentional raises (>0.65),
    // while attenuating static small/moderate arm_raise & positive elbow_bend bias that mute Run cycling.
    const rawRaise = po ? (isLeft ? po.left_arm_raise || 0 : po.right_arm_raise || 0) : 0;
    const rawReach = po ? (isLeft ? po.left_arm_reach || 0 : po.right_arm_reach || 0) : 0;
    const rawBend = po ? (isLeft ? po.left_elbow_bend || 0 : po.right_elbow_bend || 0) : 0;

    const raiseKeep = Math.abs(rawRaise) > 0.65
      ? lerp(0.18, 0.58, smoothstep((Math.abs(rawRaise) - 0.65) / 0.55))
      : 0.12;
    const bendKeep = rawBend >= 0 ? 0.12 : 0.45;

    const baseUpperX = delta ? curUpperX - delta.upper[0] * (1 - raiseKeep) * sprintW : curUpperX;
    const baseElbowX = delta ? curElbowX - delta.elbow[0] * (1 - bendKeep) * sprintW : curElbowX;

    // 2. Contralateral sprint drive:
    //    drive = +1 when arm swings FORWARD (opposite leg forward); -1 when swinging BACK.
    //    driveVel = +1 when whipping fastest forward past hip; -1 swinging fastest back.
    const drive = -s * b;
    const driveVel = -s * c;
    // Slight deterministic handedness asymmetry (~2%) avoids robotic twin pistons.
    const sideAsym = isLeft ? 1.02 : 0.98;

    // Target athletic shoulder sagittal arc: crisp fore/aft piston (~-1.22 forward to ~+1.14 back)
    // without hard flat-topping at the apex.
    const targetSwingAmp = 1.08 * driveScale * sideAsym;
    const rawTargetUpperX = -drive * targetSwingAmp - 0.02 + rawRaise * raiseKeep * -0.45;
    const targetUpperX = softClamp(rawTargetUpperX, -1.28, 1.20, 0.14);

    // Dynamic biomechanical elbow pump with true inertial lag:
    // Flexes tighter on forward drive (~-1.68 rad), stays compact (~-1.44 rad) while
    // passing the lifted same-side knee/hip, and opens behind the hip on backswing (~-1.02 rad).
    const elbowWave = 0.92 * drive - 0.22 * driveVel;
    const elbowAmp = 0.34 * driveScale;
    const targetElbowX = clamp(-1.36 - elbowAmp * elbowWave + (rawBend < 0 ? -rawBend * 0.42 : 0), -1.78, -0.58);

    // Tight fore/aft sagittal shoulder plane (eliminates wide lateral "swimming" scoops):
    // subtle inward convergence only on forward up-drive (never crossing chest midline),
    // and a smooth continuous hip-pass external clearance as the arm sweeps past the lifted knee.
    const hipPass = Math.max(0, -driveVel);
    const targetUpperY = s * (-0.065 * Math.max(0, drive) + 0.04 + 0.095 * hipPass + 0.05 * Math.max(0, -drive)) * driveScale;

    // Rib-skimming shoulder abduction for elbows working fore/aft, while preserving
    // any authored arm_reach offset (e.g. glance balance) intact.
    const authoredReachZ = delta ? delta.upper[2] : 0;
    const baseSpreadZ = curUpperZ - authoredReachZ;
    const orientScale = clamp(0.86 + 0.14 * driveScale, 0.86, 1.04);
    const targetSpreadZ = s * (0.165 + 0.045 * hipPass + 0.025 * Math.max(0, -drive)) * orientScale;

    // Edge-on, thumb-up running hand alignment:
    // Hand socket has built-in +s*0.25 rad Y rotation with palm on -Z and thumb on -s*X.
    // Splitting ~+s*1.28 rad across gentle forearm supination (elbow.y, no sleeve pinch)
    // and wrist axial alignment (wrist.y) brings total Y to ~+s*1.53 rad (~88 deg):
    // palms face inward (edge-on to front camera) and thumbs point up on forward drive.
    const targetElbowY = s * (0.42 + 0.05 * drive) * orientScale;
    const targetWristY = s * (0.85 + 0.06 * drive) * orientScale;
    const targetWristX = (0.06 + 0.12 * drive - 0.11 * driveVel) * driveScale;
    const targetWristZ = -s * (0.06 + 0.06 * Math.max(0, drive) - 0.07 * driveVel) * driveScale;

    // Blend smoothly by sprintW (so Walk/Idle transitions never pop).
    arm.upper.rotation.order = 'ZXY';
    arm.upper.rotation.x = lerp(baseUpperX, targetUpperX, sprintW);
    arm.upper.rotation.y = lerp(curUpperY, targetUpperY, sprintW);
    arm.upper.rotation.z = lerp(baseSpreadZ, targetSpreadZ, sprintW) + authoredReachZ;

    arm.elbow.rotation.x = clamp(lerp(baseElbowX, targetElbowX, sprintW), -1.84, -0.10);
    arm.elbow.rotation.y = lerp(arm.elbow.rotation.y, targetElbowY, sprintW);

    arm.wrist.rotation.x = lerp(arm.wrist.rotation.x, targetWristX, sprintW);
    arm.wrist.rotation.y = lerp(arm.wrist.rotation.y, targetWristY, sprintW);
    arm.wrist.rotation.z = lerp(arm.wrist.rotation.z, targetWristZ, sprintW);

    // 3. Natural lightly-curled athletic sprint hands (~0.48..0.64):
    //    Treats 0 (default unset blocking grip) as needing natural runner curl so hands
    //    never freeze in a stiff splayed open-palm stop sign during Run, while still
    //    preserving deliberate fists (>0.78) and deliberate strong open reaches.
    const key = isLeft ? 'left' : 'right';
    const curGrip = handGripOut[key];
    const deliberateFist = curGrip > 0.78;
    const deliberateReachOpen = curGrip < 0.06 && (Math.abs(rawReach) > 0.65 || Math.abs(rawRaise) > 0.75);
    if (deliberateFist || deliberateReachOpen) {
      handGripOut[key] = clamp(curGrip + 0.03 * drive * sprintW, 0, 1);
    } else {
      const naturalTarget = clamp(0.55 + 0.07 * drive * driveScale + (isLeft ? -0.015 : 0.015), 0.42, 0.70);
      const gripBlendW = curGrip < 0.06 ? sprintW : sprintW * 0.82;
      handGripOut[key] = lerp(curGrip, naturalTarget, gripBlendW);
    }
  }
}

// ============================================================================
// Authored Strong Stop Upper-Body Performance
// ============================================================================

function computeStopPoseForEvent(ev, rig, baseChest, baseNeck) {
  const {
    stop,
    leadSign,
    intensity,
    entryEnv,
    exitEnv,
    masterEnv,
    recogBell,
    recoilBell,
    catchBell,
    skidSpan,
    settleSpan,
    phaseProg,
    baseCycles,
    millRampIn,
  } = ev;

  const {
    recog_start_frame: recogStart,
    recog_lead_frames: recogLead,
    plant_frame: plant,
    skid_end_frame: skidEnd,
    catch_frame: catchF,
    settle_frame: settle,
  } = stop;

  // --- 1. Chest pitch curve (PCHIP through recognition -> backward recoil -> forward overshoot -> recovery) ---
  const tCheck = plant - 0.32 * recogLead;
  const tRecoil = plant + 0.26 * skidSpan;
  const tRebound = catchF + 0.50 * settleSpan;

  const pitchTimes = [recogStart, tCheck, tRecoil, skidEnd, catchF, tRebound, settle];
  const pitchVals = [
    baseChest[0],
    lerp(baseChest[0], 0.02, 0.65 * intensity),
    -0.27 * intensity,
    0.16 * intensity,
    0.58 * intensity,
    lerp(baseChest[0], 0.12 * intensity, 0.45),
    baseChest[0],
  ];
  const targetChestX = evalPchip(pitchTimes, pitchVals, ev.frame);
  const chestPitchW = clamp(masterEnv * (0.48 + 0.44 * intensity), 0, 0.92);
  const nextChestX = clamp(lerp(baseChest[0], targetChestX, chestPitchW), -0.44, 0.72);

  // --- 2. Asymmetric windmill arm kinematics (lead counterweight vs trailing counter-catch) ---
  const armTargets = [];
  const windmillCos = [0, 0];
  const windmillSin = [0, 0];

  for (let i = 0; i < (rig.arms || []).length; i++) {
    const arm = rig.arms[i];
    const s = arm.s >= 0 ? 1 : -1;
    const isLead = s === leadSign;

    // Non-commensurate frequency & ~92 deg quadrature phase split prevent both
    // mirrored synchronization (0 deg) and metronome propeller lockstep (180 deg).
    const cycles = baseCycles * (isLead ? 0.90 : 1.24);
    const phase0 = isLead ? 0.35 : 1.96;
    const theta = phase0 + phaseProg * cycles * TAU;

    // Staggered settle so trailing arm recovers slightly ahead of lead counterweight arm.
    const settleFrac = isLead ? 1.0 : 0.88;
    const armExitEnv = 1 - smoothstep(clamp((ev.frame - catchF) / Math.max(1e-4, settleFrac * settleSpan), 0, 1));
    const armMasterW = entryEnv * armExitEnv;

    // Windmill radius ramps smoothly from recognition flare -> full wide arcs at catch -> damped out.
    const millAmp = (0.36 + 0.64 * millRampIn) * (0.30 + 0.70 * armExitEnv) * (0.58 + 0.42 * intensity);

    // Forward windmill direction (back -> up -> forward -> down) generates real backward torque on torso!
    const centerY = isLead ? 0.18 : 0.03;
    const ampY = (isLead ? 0.66 : 0.58) * millAmp;
    const centerZ = isLead ? -0.04 : 0.14;
    const ampZ = (isLead ? 0.68 : 0.62) * millAmp;
    const minOut = (isLead ? 0.58 : 0.54) + 0.08 * recoilBell;
    const outMod = (isLead ? 0.16 : 0.18) * millAmp;

    const sinT = Math.sin(theta);
    const cosT = Math.cos(theta);
    windmillSin[i] = sinT * millAmp;
    windmillCos[i] = cosT * millAmp;

    // ux strictly outward (+s), uy sweeps up/down, uz sweeps back (-cosT) -> forward (+cosT)
    const ux = s * (minOut + outMod * (0.5 + 0.5 * cosT));
    const uy = centerY + ampY * sinT + 0.12 * recogBell * (isLead ? 1 : 0.65);
    const uz = centerZ - ampZ * cosT;

    const { rx, rz } = dirToUpperZXY(ux, uy, uz);
    // Gentle external humeral rotation keeps bent forearm opening clear of face & torso.
    const ry = s * (0.20 + 0.18 * Math.max(0, -cosT) * millAmp);

    // Delayed elbow follow-through (~36 deg lag): opens straighter when flung high/back, flexes on forward scoop.
    const elbowPhase = theta - 0.62;
    const ex = clamp(
      -0.66 + 0.28 * Math.cos(elbowPhase) * millAmp + 0.16 * Math.sin(elbowPhase) * millAmp,
      -1.38,
      -0.22
    );
    const ey = s * (0.10 + 0.16 * Math.sin(elbowPhase) * millAmp);
    const ez = 0;

    // Delayed wrist follow-through (~68 deg lag behind shoulder, ~32 deg behind elbow).
    const wristPhase = theta - 1.18;
    const wx = clamp((-0.26 + 0.36 * Math.sin(wristPhase)) * millAmp - 0.14 * recogBell, -0.68, 0.34);
    const wy = clamp(s * (0.22 * Math.cos(wristPhase) * millAmp), -0.42, 0.42);
    const wz = clamp(s * (0.30 * Math.cos(wristPhase + 0.42) * millAmp), -0.44, 0.44);

    // Instinctive splayed-open balance hand during panic/catch, releasing back to authored grip by settle.
    const openGripTarget = isLead ? 0.08 : 0.14;
    const armBlend = clamp(armMasterW * (0.42 + 0.52 * intensity), 0, 0.94);
    const handBlend = clamp(armMasterW * (0.55 + 0.38 * intensity), 0, 0.92);

    armTargets.push({
      s,
      rx,
      ry,
      rz,
      ex,
      ey,
      ez,
      wx,
      wy,
      wz,
      openGripTarget,
      armBlend,
      handBlend,
      millAmp,
    });
  }

  // --- 3. Chest twist & lateral roll (bracing recoil + windmill reaction) ---
  const millAsymTwist = (windmillCos[0] - windmillCos[1]) * 0.5;
  const millAsymRoll = (windmillSin[0] - windmillSin[1]) * 0.5;

  const dChestY = clamp(
    (leadSign * 0.24 * recoilBell + 0.16 * millAsymTwist * masterEnv) * intensity,
    -0.34,
    0.34
  );
  const dChestZ = clamp(
    (leadSign * 0.085 * recoilBell - 0.10 * millAsymRoll * masterEnv + leadSign * 0.05 * catchBell) * intensity,
    -0.22,
    0.22
  );

  const nextChestY = clamp(baseChest[1] + dChestY, -0.85, 0.85);
  const nextChestZ = clamp(baseChest[2] + dChestZ, -0.34, 0.34);

  // --- 4. Head/neck danger recognition + counteraction preserving requested facial gaze ---
  const actualDChestX = nextChestX - baseChest[0];
  const actualDChestY = nextChestY - baseChest[1];
  const actualDChestZ = nextChestZ - baseChest[2];

  // Right before heel plant, brief downward recognition check (attenuated if head already pitches down strongly).
  const downHeadroom = clamp(1 - Math.max(0, baseNeck[0] - 0.12) / 0.45, 0.25, 1);
  const recogHeadDip = 0.15 * intensity * recogBell * downHeadroom;

  // Counter-pitch against chest recoil (look down/forward) and against forward overshoot at catch (lift head!).
  const counterPitchRatio = actualDChestX >= 0 ? 0.72 : 0.66;
  const dNeckX = clamp(-counterPitchRatio * actualDChestX + recogHeadDip, -0.52, 0.42);
  // Counter-yaw against both chest stop twist and lower-body pelvis stop yaw so requested facial gaze stays locked!
  const hipsYaw = getQuatYaw(rig.hips);
  const stopYawToCounter = actualDChestY + clamp(hipsYaw, -0.35, 0.35) * masterEnv;
  const dNeckY = clamp(-0.78 * stopYawToCounter, -0.36, 0.36);
  const dNeckZ = clamp(-0.58 * actualDChestZ, -0.22, 0.22);

  const nextNeckX = clamp(baseNeck[0] + dNeckX, -0.62, 0.72);
  const nextNeckY = clamp(baseNeck[1] + dNeckY, -1.22, 1.22);
  const nextNeckZ = clamp(baseNeck[2] + dNeckZ, -0.42, 0.42);

  return {
    weight: masterEnv * intensity,
    chest: [nextChestX, nextChestY, nextChestZ],
    neck: [nextNeckX, nextNeckY, nextNeckZ],
    arms: armTargets,
  };
}

// ============================================================================
// Main Export: applyUpperBodyPerformance
// ============================================================================

/**
 * Apply reusable, seek-deterministic upper-body performance AFTER `poseActor()`
 * and BEFORE `applyFacialPerformance()` / `holder.updateMatrixWorld(true)`.
 *
 * Returns `{ leftGrip, rightGrip, sprintWeight, stopWeight }` so the caller can
 * pass the resolved natural hand grips straight to `applyHandGrip()`.
 */
export function applyUpperBodyPerformance({
  rig,
  actorPlan,
  wp,
  poseInfo,
  frame = 0,
  fps = 24,
  offsetCapture = null,
} = {}) {
  const restGrip = isFiniteNum(rig?.p?.grip) ? clamp(rig.p.grip, 0, 1) : 0.32;
  const offsets = wp?.pose_offsets;
  const handGripOut = {
    left: isFiniteNum(offsets?.left_hand_grip) ? clamp(offsets.left_hand_grip, 0, 1) : restGrip,
    right: isFiniteNum(offsets?.right_hand_grip) ? clamp(offsets.right_hand_grip, 0, 1) : restGrip,
  };

  if (!rig) {
    return { leftGrip: handGripOut.left, rightGrip: handGripOut.right, sprintWeight: 0, stopWeight: 0 };
  }

  const safeFps = isFiniteNum(fps) && fps > 1e-3 ? fps : 24;
  const safeFrame = isFiniteNum(frame) ? frame : 0;

  // Evaluate any active authored stops first (to know exact sprint suppression weight).
  const stops = normalizeStopEvents(actorPlan?.stops, safeFps);
  const activeStops = [];
  let maxStopEnv = 0;
  for (const st of stops) {
    const ev = evaluateSingleStop(st, safeFrame, safeFps);
    if (ev) {
      ev.frame = safeFrame;
      activeStops.push(ev);
      if (ev.masterEnv > maxStopEnv) maxStopEnv = ev.masterEnv;
    }
  }

  // 1. Sprint upper-body correction (ONLY active during Run; smoothly yields to active stops).
  const runWeight = computeRunWeight(wp, poseInfo);
  const stopSuppression = clamp(maxStopEnv * 1.15, 0, 1);
  if (runWeight > 1e-4 && stopSuppression < 0.999) {
    applySprintCorrection({
      rig,
      wp,
      poseInfo,
      frame: safeFrame,
      fps: safeFps,
      offsetCapture,
      runWeight,
      stopSuppression,
      handGripOut,
    });
  }

  // 2. Authored strong stops upper-body layer (zero effect on scenes without `actorPlan.stops`).
  let stopWeight = 0;
  if (activeStops.length > 0 && rig.chest && rig.neck) {
    const baseChest = [rig.chest.rotation.x, rig.chest.rotation.y, rig.chest.rotation.z];
    const baseNeck = [rig.neck.rotation.x, rig.neck.rotation.y, rig.neck.rotation.z];

    // Evaluate all active stops and blend cleanly if multiple ever overlap.
    const solved = activeStops.map((ev) => computeStopPoseForEvent(ev, rig, baseChest, baseNeck));
    let chosen = solved[0];
    if (solved.length > 1) {
      let wSum = 0;
      for (const s of solved) wSum += s.weight;
      const invW = wSum > 1e-6 ? 1 / wSum : 1 / solved.length;
      const mixChest = [0, 0, 0];
      const mixNeck = [0, 0, 0];
      const mixArms = (rig.arms || []).map((_, idx) => ({
        s: solved[0].arms[idx].s,
        rx: 0, ry: 0, rz: 0,
        ex: 0, ey: 0, ez: 0,
        wx: 0, wy: 0, wz: 0,
        openGripTarget: 0,
        armBlend: 0,
        handBlend: 0,
      }));
      for (const sol of solved) {
        const k = sol.weight * invW;
        for (let c = 0; c < 3; c++) {
          mixChest[c] += sol.chest[c] * k;
          mixNeck[c] += sol.neck[c] * k;
        }
        for (let i = 0; i < mixArms.length; i++) {
          const a = sol.arms[i];
          const dst = mixArms[i];
          dst.rx += a.rx * k;
          dst.ry += a.ry * k;
          dst.rz += a.rz * k;
          dst.ex += a.ex * k;
          dst.ey += a.ey * k;
          dst.ez += a.ez * k;
          dst.wx += a.wx * k;
          dst.wy += a.wy * k;
          dst.wz += a.wz * k;
          dst.openGripTarget += a.openGripTarget * k;
          dst.armBlend = Math.max(dst.armBlend, a.armBlend);
          dst.handBlend = Math.max(dst.handBlend, a.handBlend);
        }
      }
      chosen = { weight: clamp(wSum, 0, 1), chest: mixChest, neck: mixNeck, arms: mixArms };
    }

    stopWeight = clamp(chosen.weight, 0, 1);

    // Apply torso & head counteraction
    rig.chest.rotation.set(chosen.chest[0], chosen.chest[1], chosen.chest[2]);
    rig.neck.rotation.set(chosen.neck[0], chosen.neck[1], chosen.neck[2]);

    // Apply asymmetric windmilling arms & wrist follow-through (bounded ZXY blend -> always outward!)
    for (let i = 0; i < (rig.arms || []).length; i++) {
      const arm = rig.arms[i];
      const tgt = chosen.arms[i];
      if (!tgt || tgt.armBlend <= 1e-5) continue;

      const b = tgt.armBlend;
      arm.upper.rotation.order = 'ZXY';
      arm.upper.rotation.x = lerp(arm.upper.rotation.x, tgt.rx, b);
      arm.upper.rotation.y = lerp(arm.upper.rotation.y, tgt.ry, b);
      arm.upper.rotation.z = lerp(arm.upper.rotation.z, tgt.rz, b);

      arm.elbow.rotation.x = clamp(lerp(arm.elbow.rotation.x, tgt.ex, b), -1.84, -0.06);
      arm.elbow.rotation.y = clamp(lerp(arm.elbow.rotation.y, tgt.ey, b), -0.65, 0.65);
      arm.elbow.rotation.z = clamp(lerp(arm.elbow.rotation.z, tgt.ez, b), -0.32, 0.32);

      arm.wrist.rotation.x = clamp(lerp(arm.wrist.rotation.x, tgt.wx, b), -0.82, 0.68);
      arm.wrist.rotation.y = clamp(lerp(arm.wrist.rotation.y, tgt.wy, b), -0.65, 0.65);
      arm.wrist.rotation.z = clamp(lerp(arm.wrist.rotation.z, tgt.wz, b), -0.65, 0.65);

      const key = arm.s >= 0 ? 'left' : 'right';
      handGripOut[key] = lerp(handGripOut[key], tgt.openGripTarget, tgt.handBlend);
    }
  }

  // 3. Geometric head/face, torso & lifted-knee clearance guards (ONLY when sprint or stop modified the arms).
  const sprintWeight = clamp(runWeight * (1 - stopSuppression), 0, 1);
  if (sprintWeight > 1e-4 || stopWeight > 1e-4) {
    const headInfo = getHeadExclusionInChest(rig);
    const legCapsules = sprintWeight > 1e-4 ? getLegCapsulesInChest(rig) : [];
    for (const arm of rig.arms || []) {
      applyArmClearanceGuard(rig, arm, headInfo);
      if (legCapsules.length > 0) {
        applySprintKneeClearanceGuard(rig, arm, legCapsules, sprintWeight);
      }
    }
  }

  return {
    leftGrip: handGripOut.left,
    rightGrip: handGripOut.right,
    sprintWeight,
    stopWeight,
  };
}
