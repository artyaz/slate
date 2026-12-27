// Reusable deterministic lower-body directed emergency stop for Slate Studio rigs.
// Drives pre-plant heel reach, friction-limited skid anchoring, trailing catch step,
// bent-knee weight overshoot, drop-off safety guards, and smooth recovery to authored
// stance/gait — while leaving chest, arms, and head layers to downstream controllers.
//
// Zero external imports: works natively in both browser ES modules and Node.js.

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

function qFromYXZ(yaw, pitch, roll) {
  const qY = qFromAxisAngle(0, 1, 0, yaw);
  const qX = qFromAxisAngle(1, 0, 0, pitch);
  const qZ = qFromAxisAngle(0, 0, 1, roll);
  return qNorm(qMul(qMul(qY, qX), qZ));
}

// ============================================================================
// Stop Normalization & Locomotion Phase Damping
// ============================================================================

/**
 * Validate, sanitize, and non-mutatingly sort `actor.stops` into deterministic
 * stop windows scaled cleanly for any `fps`.
 */
export function normalizeStops(actor, fps = 24) {
  const rawList = actor?.stops;
  if (!Array.isArray(rawList) || rawList.length === 0) return [];
  const safeFps = isFiniteNum(fps) && fps > 1e-3 ? fps : 24;

  const out = [];
  for (let i = 0; i < rawList.length; i++) {
    const raw = rawList[i];
    if (!raw || typeof raw !== 'object' || !isFiniteNum(raw.plant_frame)) continue;

    const intensity = isFiniteNum(raw.intensity) ? clamp(raw.intensity, 0, 1) : 1.0;
    if (intensity <= 1e-4) continue;

    const footStr = typeof raw.lead_foot === 'string' ? raw.lead_foot.trim().toLowerCase() : 'right';
    const leadFoot = footStr === 'left' ? 'left' : 'right';
    const leadSide = leadFoot === 'left' ? 1 : -1;

    const plant = raw.plant_frame;
    const skidEnd = isFiniteNum(raw.skid_end_frame)
      ? Math.max(plant + 0.01, raw.skid_end_frame)
      : plant + 0.35 * safeFps;
    const catchF = isFiniteNum(raw.catch_frame)
      ? Math.max(skidEnd + 0.01, raw.catch_frame)
      : skidEnd + 0.30 * safeFps;
    const settle = isFiniteNum(raw.settle_frame)
      ? Math.max(catchF + 0.01, raw.settle_frame)
      : catchF + 0.55 * safeFps;

    const preLead = lerp(0.18, 0.26, intensity) * safeFps;
    const reachStart = plant - preLead;

    out.push({
      index: i,
      leadFoot,
      leadSide,
      intensity,
      reach_start_frame: reachStart,
      plant_frame: plant,
      skid_end_frame: skidEnd,
      catch_frame: catchF,
      settle_frame: settle,
    });
  }

  out.sort((a, b) =>
    a.plant_frame !== b.plant_frame ? a.plant_frame - b.plant_frame : a.index - b.index
  );

  // Prevent adjacent stop windows from overlapping
  for (let i = 1; i < out.length; i++) {
    const prev = out[i - 1];
    const cur = out[i];
    if (cur.reach_start_frame < prev.settle_frame) {
      cur.reach_start_frame = Math.min(cur.plant_frame - 0.01, prev.settle_frame);
    }
  }
  return out;
}

const STOP_DAMP_IN_FRAC = 0.55;
const STOP_DAMP_OUT_START = 0.35;

/**
 * Smooth 0..1 damping factor applied to `locoCycleRatePerFrame` during a directed stop.
 * Keeps `locoPhase` strictly monotonically non-decreasing (never reverses or resets)
 * while suppressing phantom gait/treadmill steps while the feet are skidding or anchored.
 */
export function stopLocomotionDampAt(stops, frame) {
  if (!stops || stops.length === 0) return 0;
  for (let i = 0; i < stops.length; i++) {
    const s = stops[i];
    if (frame <= s.plant_frame || frame >= s.settle_frame) continue;
    const intensityScale = smoothstep(s.intensity / 0.25);
    if (frame <= s.skid_end_frame) {
      const u = (frame - s.plant_frame) / Math.max(0.01, s.skid_end_frame - s.plant_frame);
      return smoothstep(u / STOP_DAMP_IN_FRAC) * intensityScale;
    }
    if (frame <= s.catch_frame) {
      return intensityScale;
    }
    const u = (frame - s.catch_frame) / Math.max(0.01, s.settle_frame - s.catch_frame);
    return (1 - smoothstep((u - STOP_DAMP_OUT_START) / (1 - STOP_DAMP_OUT_START))) * intensityScale;
  }
  return 0;
}

/**
 * Return exact piecewise-smooth breakpoints of `stopLocomotionDampAt` for exact quadrature.
 */
export function stopPhaseBreaks(stops) {
  if (!stops || stops.length === 0) return null;
  const out = [];
  for (let i = 0; i < stops.length; i++) {
    const s = stops[i];
    out.push(
      s.plant_frame,
      s.plant_frame + STOP_DAMP_IN_FRAC * (s.skid_end_frame - s.plant_frame),
      s.skid_end_frame,
      s.catch_frame,
      s.catch_frame + STOP_DAMP_OUT_START * (s.settle_frame - s.catch_frame),
      s.settle_frame
    );
  }
  return out;
}

// ============================================================================
// Terrain Drop-Off & Slope Safety Probing
// ============================================================================

function isGroundFootSafe({
  wx,
  wz,
  footYaw,
  rootGroundY,
  metrics,
  ground,
  sampleNormal,
  normalEps,
}) {
  const hAnkle = ground(wx, wz);
  const dRoot = hAnkle - rootGroundY;
  // Allow real slopes (~28 deg over half-leg reach) while rejecting sheer drops or walls
  if (dRoot < -0.28 * metrics.legLen || dRoot > 0.34 * metrics.legLen) return false;

  const nAnkle = sampleNormal(wx, wz, normalEps);
  if (nAnkle[1] < 0.78) return false; // > ~38.7 deg tilt

  const ffx = Math.sin(footYaw);
  const ffz = Math.cos(footYaw);

  // Check toe support & local slope under front of shoe
  const toeX = wx + ffx * metrics.ballZ;
  const toeZ = wz + ffz * metrics.ballZ;
  const hToe = ground(toeX, toeZ);
  if (hToe - hAnkle < -0.28 * metrics.footSize || hToe - rootGroundY < -0.34 * metrics.legLen) {
    return false;
  }
  const nToe = sampleNormal(toeX, toeZ, normalEps);
  if (nToe[1] < 0.76) return false;

  // Check a small safety margin just past the toe tip to avoid hanging over a cliff lip
  const lipDist = metrics.ballZ + 0.08 * metrics.footSize;
  const hLip = ground(wx + ffx * lipDist, wz + ffz * lipDist);
  if (hLip - hAnkle < -0.34 * metrics.footSize) return false;

  // Check heel support behind ankle
  const hHeel = ground(wx - ffx * metrics.heelZ, wz - ffz * metrics.heelZ);
  if (hHeel - hAnkle < -0.28 * metrics.footSize) return false;

  return true;
}

/**
 * Deterministically scan outward from `(originX, originZ)` along `(dirX, dirZ)` up to
 * `desiredDist` (>= 0), pulling back cleanly before any drop-off or steep unsafe slope.
 */
function probeSafeDistance({
  originX,
  originZ,
  dirX,
  dirZ,
  desiredDist,
  footYaw,
  rootGroundY,
  metrics,
  ground,
  sampleNormal,
  normalEps,
}) {
  if (desiredDist <= 1e-4) {
    const safeOrigin = isGroundFootSafe({
      wx: originX,
      wz: originZ,
      footYaw,
      rootGroundY,
      metrics,
      ground,
      sampleNormal,
      normalEps,
    });
    return { dist: 0, clamped: !safeOrigin };
  }

  const STEPS = 20;
  let firstUnsafe = -1;
  for (let k = 1; k <= STEPS; k++) {
    const d = (k / STEPS) * desiredDist;
    const ok = isGroundFootSafe({
      wx: originX + dirX * d,
      wz: originZ + dirZ * d,
      footYaw,
      rootGroundY,
      metrics,
      ground,
      sampleNormal,
      normalEps,
    });
    if (!ok) {
      firstUnsafe = k;
      break;
    }
  }
  if (firstUnsafe === -1) {
    return { dist: desiredDist, clamped: false };
  }

  let lo = ((firstUnsafe - 1) / STEPS) * desiredDist;
  let hi = (firstUnsafe / STEPS) * desiredDist;
  for (let iter = 0; iter < 8; iter++) {
    const mid = 0.5 * (lo + hi);
    const ok = isGroundFootSafe({
      wx: originX + dirX * mid,
      wz: originZ + dirZ * mid,
      footYaw,
      rootGroundY,
      metrics,
      ground,
      sampleNormal,
      normalEps,
    });
    if (ok) lo = mid;
    else hi = mid;
  }

  const margin = 0.05 * metrics.footSize;
  return { dist: Math.max(0, lo - margin), clamped: true };
}

// ============================================================================
// Deterministic Stop Anchor Solver & Per-Frame Evaluation
// ============================================================================

function resolveBrakingBasis(evalTrack, stop, fps) {
  const fPlant = stop.plant_frame;
  const fSkidEnd = stop.skid_end_frame;
  const fCatch = stop.catch_frame;
  const fSettle = stop.settle_frame;

  const stPre = evalTrack(fPlant - 0.14 * fps);
  const stPlant = evalTrack(fPlant);
  const stSkidEnd = evalTrack(fSkidEnd);
  const stCatch = evalTrack(fCatch);
  const stSettle = evalTrack(fSettle);

  // Instantaneous velocity into plant + pre-plant displacement establish the world momentum axis
  const vPlantX = stPlant.velocity[0] * fps;
  const vPlantZ = stPlant.velocity[2] * fps;
  const vPreX = stPre.velocity[0] * fps;
  const vPreZ = stPre.velocity[2] * fps;
  const spdPlant = Math.hypot(vPlantX, vPlantZ);
  const spdPre = Math.hypot(vPreX, vPreZ);

  const dSkidX = stSkidEnd.position[0] - stPlant.position[0];
  const dSkidZ = stSkidEnd.position[2] - stPlant.position[2];
  const dSkidLen = Math.hypot(dSkidX, dSkidZ);

  const yawPlant = (stPlant.facing_deg || 0) * DEG;
  const faceFwdX = Math.sin(yawPlant);
  const faceFwdZ = Math.cos(yawPlant);

  let dirX = faceFwdX;
  let dirZ = faceFwdZ;
  if (spdPlant > 0.15) {
    dirX = vPlantX / spdPlant;
    dirZ = vPlantZ / spdPlant;
  } else if (spdPre > 0.15) {
    dirX = vPreX / spdPre;
    dirZ = vPreZ / spdPre;
  } else if (dSkidLen > 0.04) {
    dirX = dSkidX / dSkidLen;
    dirZ = dSkidZ / dSkidLen;
  }

  const approachSpeed = Math.max(spdPlant, spdPre * 0.92, dSkidLen / Math.max(0.05, (fSkidEnd - fPlant) / fps));

  // Right-handed Y-up basis: left = up x fwd = (fwdZ, 0, -fwdX)
  const leftX = dirZ;
  const leftZ = -dirX;

  return {
    stPlant,
    stSkidEnd,
    stCatch,
    stSettle,
    fwdX: dirX,
    fwdZ: dirZ,
    leftX,
    leftZ,
    approachSpeed,
  };
}

function solveStopAnchors({ stop, basis, metrics, ground, sampleNormal, normalEps }) {
  const { stPlant, stSkidEnd, stCatch, fwdX, fwdZ, leftX, leftZ, approachSpeed } = basis;
  const { leadSide, intensity } = stop;
  const trailSide = -leadSide;
  const legLen = metrics.legLen;

  const pPlant = stPlant.position;
  const pSkid = stSkidEnd.position;
  const pCatch = stCatch.position;

  const speedScale = lerp(0.58, 1.0, smoothstep(approachSpeed / Math.max(0.8, 1.8 * legLen)));

  // Forward and lateral root displacements relative to P_plant
  const dSkid = (pSkid[0] - pPlant[0]) * fwdX + (pSkid[2] - pPlant[2]) * fwdZ;
  const dCatch = (pCatch[0] - pPlant[0]) * fwdX + (pCatch[2] - pPlant[2]) * fwdZ;
  const latDriftSkid = (pSkid[0] - pPlant[0]) * leftX + (pSkid[2] - pPlant[2]) * leftZ;
  const latDriftCatch = (pCatch[0] - pPlant[0]) * leftX + (pCatch[2] - pPlant[2]) * leftZ;

  // Athletic widened stance during braking
  const leadLat = leadSide * (metrics.stanceHalfWidth + lerp(0.03, 0.085, intensity) * legLen);
  const trailLatStart = trailSide * metrics.stanceHalfWidth;
  const trailLatLand = trailSide * (metrics.stanceHalfWidth + lerp(0.04, 0.10, intensity) * legLen);

  // Subtle outward hockey/trail brake angle on lead foot
  const leadBraceYaw = leadSide * (0.20 * intensity);
  const leadPlantYaw = (stPlant.facing_deg || 0) * DEG + leadSide * metrics.toeAngle + leadBraceYaw;
  const leadEndYaw = (stSkidEnd.facing_deg || 0) * DEG + leadSide * metrics.toeAngle + leadBraceYaw * 0.65;
  const trailLandYaw = (stCatch.facing_deg || 0) * DEG + trailSide * metrics.toeAngle;

  // Lead foot desired plant reach & friction-limited skid end coordinate along `fwd`
  const rPlantDesired = lerp(0.24, 0.44, intensity) * legLen * speedScale;
  const braceAheadCatch = lerp(0.12, 0.21, intensity) * legLen * speedScale;
  const maxAheadSkid = 0.52 * legLen;

  const sEndFromCatch = Math.min(dCatch + braceAheadCatch, dSkid + maxAheadSkid);
  const minSkidSlip = Math.min(Math.max(0, dSkid) * 0.30, 0.075 * legLen * intensity * speedScale);
  let sEndDesired = Math.max(rPlantDesired + minSkidSlip, sEndFromCatch);
  sEndDesired = Math.min(sEndDesired, Math.max(rPlantDesired, dSkid + maxAheadSkid));

  // Drop-off / unsafe-ground safety checks (terrain-agnostic, yaw-agnostic)
  let dropOffClamped = false;

  const rootGPlant = ground(pPlant[0], pPlant[2]);
  const rootGSkid = ground(pSkid[0], pSkid[2]);
  const rootGCatch = ground(pCatch[0], pCatch[2]);

  // 1. Guard lead-foot end position against drop-offs ahead of P_catch and P_skidEnd
  let sEndSafe = sEndDesired;
  if (sEndSafe > dCatch) {
    const probeCatch = probeSafeDistance({
      originX: pCatch[0] + leftX * leadLat,
      originZ: pCatch[2] + leftZ * leadLat,
      dirX: fwdX,
      dirZ: fwdZ,
      desiredDist: sEndSafe - dCatch,
      footYaw: leadEndYaw,
      rootGroundY: rootGCatch,
      metrics,
      ground,
      sampleNormal,
      normalEps,
    });
    if (probeCatch.clamped) {
      sEndSafe = Math.min(sEndSafe, dCatch + probeCatch.dist);
      dropOffClamped = true;
    }
  }
  if (sEndSafe > dSkid) {
    const probeSkid = probeSafeDistance({
      originX: pSkid[0] + leftX * leadLat,
      originZ: pSkid[2] + leftZ * leadLat,
      dirX: fwdX,
      dirZ: fwdZ,
      desiredDist: sEndSafe - dSkid,
      footYaw: leadEndYaw,
      rootGroundY: rootGSkid,
      metrics,
      ground,
      sampleNormal,
      normalEps,
    });
    if (probeSkid.clamped) {
      sEndSafe = Math.min(sEndSafe, dSkid + probeSkid.dist);
      dropOffClamped = true;
    }
  }

  // 2. Guard lead-foot plant position ahead of P_plant (never ahead of sEndSafe)
  const rPlantCap = Math.max(0, Math.min(rPlantDesired, sEndSafe));
  const probePlant = probeSafeDistance({
    originX: pPlant[0] + leftX * leadLat,
    originZ: pPlant[2] + leftZ * leadLat,
    dirX: fwdX,
    dirZ: fwdZ,
    desiredDist: rPlantCap,
    footYaw: leadPlantYaw,
    rootGroundY: rootGPlant,
    metrics,
    ground,
    sampleNormal,
    normalEps,
  });
  let rPlantSafe = probePlant.dist;
  if (probePlant.clamped) dropOffClamped = true;

  // Keep monotonic forward skid (never skid backwards)
  if (sEndSafe < rPlantSafe) {
    rPlantSafe = Math.max(0, sEndSafe);
  }

  const leadPlantXZ = [
    pPlant[0] + leftX * leadLat + fwdX * rPlantSafe,
    pPlant[2] + leftZ * leadLat + fwdZ * rPlantSafe,
  ];
  const latEnd = leadLat + lerp(latDriftSkid, latDriftCatch, 0.5);
  const leadEndXZ = [
    pPlant[0] + leftX * latEnd + fwdX * sEndSafe,
    pPlant[2] + leftZ * latEnd + fwdZ * sEndSafe,
  ];

  // 3. Trailing foot start (behind P_plant) & catch landing (staggered behind lead foot)
  const rTrailStartDesired = lerp(0.18, 0.30, intensity) * legLen * speedScale;
  const probeTrailStart = probeSafeDistance({
    originX: pPlant[0] + leftX * trailLatStart,
    originZ: pPlant[2] + leftZ * trailLatStart,
    dirX: -fwdX,
    dirZ: -fwdZ,
    desiredDist: rTrailStartDesired,
    footYaw: (stPlant.facing_deg || 0) * DEG + trailSide * metrics.toeAngle,
    rootGroundY: rootGPlant,
    metrics,
    ground,
    sampleNormal,
    normalEps,
  });
  const trailStartXZ = [
    pPlant[0] + leftX * trailLatStart - fwdX * probeTrailStart.dist,
    pPlant[2] + leftZ * trailLatStart - fwdZ * probeTrailStart.dist,
  ];

  const rTrailLandBackDesired = lerp(0.07, 0.15, intensity) * legLen * speedScale;
  // Ensure trailing foot stays behind the lead foot for a clear split-stance catch
  const maxTrailS = sEndSafe - 0.16 * legLen;
  const desiredTrailS = Math.min(dCatch - rTrailLandBackDesired, maxTrailS);
  const trailOffsetFromCatch = desiredTrailS - dCatch;
  let safeTrailOffset = trailOffsetFromCatch;
  const probeTrailLand = probeSafeDistance({
    originX: pCatch[0] + leftX * trailLatLand,
    originZ: pCatch[2] + leftZ * trailLatLand,
    dirX: trailOffsetFromCatch >= 0 ? fwdX : -fwdX,
    dirZ: trailOffsetFromCatch >= 0 ? fwdZ : -fwdZ,
    desiredDist: Math.abs(trailOffsetFromCatch),
    footYaw: trailLandYaw,
    rootGroundY: rootGCatch,
    metrics,
    ground,
    sampleNormal,
    normalEps,
  });
  if (probeTrailLand.clamped) {
    safeTrailOffset = Math.sign(trailOffsetFromCatch) * probeTrailLand.dist;
    dropOffClamped = true;
  }
  const trailLandXZ = [
    pCatch[0] + leftX * trailLatLand + fwdX * safeTrailOffset,
    pCatch[2] + leftZ * trailLatLand + fwdZ * safeTrailOffset,
  ];

  return {
    leadPlantXZ,
    leadEndXZ,
    trailStartXZ,
    trailLandXZ,
    leadBraceYaw,
    speedScale,
    dropOffClamped,
    skidDist: Math.hypot(leadEndXZ[0] - leadPlantXZ[0], leadEndXZ[1] - leadPlantXZ[1]),
  };
}

/**
 * Evaluate the active directed emergency stop (if any) at `frame`.
 * Pure & deterministic: depends only on `stops`, `evalTrack`, `frame`, `fps`, `metrics`,
 * and `ground`, producing identical results under arbitrary random-access seeking.
 */
export function evaluateDirectedStop({
  stops,
  evalTrack,
  frame,
  fps,
  metrics,
  ground,
  supportYAt,
  slopeAnkleHeightAt,
  sampleNormal,
  normalEps,
  holderX,
  holderZ,
  holderYawRad,
  baseHipsPos,
  baseHipsQuat,
  authoredCrouch = 0,
  isLocomotionAction,
}) {
  if (!stops || stops.length === 0) return null;

  let stop = null;
  for (let i = 0; i < stops.length; i++) {
    const s = stops[i];
    if (frame > s.reach_start_frame && frame < s.settle_frame) {
      stop = s;
      break;
    }
  }
  if (!stop) return null;

  const {
    reach_start_frame: fReach,
    plant_frame: fPlant,
    skid_end_frame: fSkidEnd,
    catch_frame: fCatch,
    settle_frame: fSettle,
    leadFoot,
    leadSide,
    intensity,
  } = stop;
  const legLen = metrics.legLen;

  const basis = resolveBrakingBasis(evalTrack, stop, fps);
  const anchors = solveStopAnchors({ stop, basis, metrics, ground, sampleNormal, normalEps });
  const { fwdX, fwdZ, leftX, leftZ, stSettle } = basis;

  // Determine whether actor resumes moving locomotion at settle_frame
  const settleSpd = Math.hypot(stSettle.velocity[0], stSettle.velocity[2]) * fps;
  const resumingGait =
    typeof isLocomotionAction === 'function' &&
    isLocomotionAction(stSettle.action) &&
    settleSpd > 0.25;

  // Phase classification & local progress
  let phase = 'reach';
  let phaseProgress = 0;
  if (frame < fPlant) {
    phase = 'reach';
    phaseProgress = clamp((frame - fReach) / Math.max(0.01, fPlant - fReach), 0, 1);
  } else if (frame < fSkidEnd) {
    phase = 'skid';
    phaseProgress = clamp((frame - fPlant) / Math.max(0.01, fSkidEnd - fPlant), 0, 1);
  } else if (frame < fCatch) {
    phase = 'catch';
    phaseProgress = clamp((frame - fSkidEnd) / Math.max(0.01, fCatch - fSkidEnd), 0, 1);
  } else {
    phase = 'settle';
    phaseProgress = clamp((frame - fCatch) / Math.max(0.01, fSettle - fCatch), 0, 1);
  }

  const overallProgress = clamp(
    (frame - fReach) / Math.max(0.01, fSettle - fReach),
    0,
    1
  );

  // Smooth C1 master envelope (0 at reachStart & settle, 1 across plant..catch)
  const reachW = phase === 'reach' ? smoothstep(phaseProgress) : 1;
  const settleOutW = phase === 'settle' ? 1 - smoothstep(phaseProgress) : 1;
  const envelope = phase === 'reach' ? reachW : phase === 'settle' ? settleOutW : 1;

  // ==========================================================================
  // 1. Lower-Body Pelvis (Hips) Curves: Drop, Brace, Weight Overshoot, Settle
  // ==========================================================================
  const dropAtPlant = 0.19 * legLen * intensity;
  const dropAtSkidEnd = 0.23 * legLen * intensity;
  const dropAtCatch = 0.26 * legLen * intensity;

  const braceBackMag = 0.085 * legLen * intensity * anchors.speedScale;
  const overshootFwdMag = 0.095 * legLen * intensity * anchors.speedScale;

  let targetStopDrop = 0;
  let foreAftShift = 0; // signed along brakeDir: - = braced back, + = forward weight overshoot
  let latShift = 0;     // signed along leftDir
  let extraSettleLatShift = 0; // added directly (not multiplied by settleOutW) during recovery steps
  let pelvisYaw = 0;
  let pelvisPitch = 0;
  let pelvisRoll = 0;
  let skidWeight = 0;
  let impactPulse = 0;

  if (phase === 'reach') {
    // Hold plant-entry targets directly; master `envelope` (reachW) performs single C1 blend in
    targetStopDrop = dropAtPlant;
    foreAftShift = -braceBackMag * 0.65;
    latShift = leadSide * 0.025 * legLen * intensity;
    pelvisYaw = -leadSide * 0.20 * intensity;
    pelvisPitch = -0.035 * intensity;
    pelvisRoll = -leadSide * 0.03 * intensity;
    skidWeight = reachW * 0.35;
    impactPulse = Math.pow(phaseProgress, 3) * 0.45;
  } else if (phase === 'skid') {
    const u = smoothstep(phaseProgress);
    targetStopDrop = lerp(dropAtPlant, dropAtSkidEnd, u);
    // Sit back behind the skidding heel, starting to transfer forward near skid_end
    const backCurve = 0.65 + 0.35 * Math.sin(Math.PI * phaseProgress);
    foreAftShift = -braceBackMag * lerp(backCurve, 0.30, smoothstep((phaseProgress - 0.55) / 0.45));
    latShift = leadSide * lerp(0.025, 0.045, u) * legLen * intensity;
    pelvisYaw = -leadSide * lerp(0.20, 0.23, Math.sin(Math.PI * 0.5 * phaseProgress)) * intensity;
    pelvisPitch = -0.035 * intensity * (1 - 0.5 * u);
    pelvisRoll = -leadSide * 0.035 * intensity;
    skidWeight = lerp(1.0, 0.72, u);
    // Sharp heel-strike shock pulse peaking right after plant
    impactPulse = Math.exp(-Math.pow((phaseProgress - 0.14) / 0.26, 2));
  } else if (phase === 'catch') {
    const u = smoothstep(phaseProgress);
    // Deepest knee compression + forward center-of-mass weight overshoot peaking at catch_frame
    targetStopDrop = lerp(dropAtSkidEnd, dropAtCatch, u);
    foreAftShift = lerp(-braceBackMag * 0.30, overshootFwdMag, u);
    latShift = leadSide * lerp(0.045, -0.02, u) * legLen * intensity;
    pelvisYaw = -leadSide * lerp(0.23, 0.14, u) * intensity;
    pelvisPitch = lerp(-0.018, 0.048, u) * intensity;
    pelvisRoll = leadSide * lerp(-0.035, 0.02, u) * intensity;
    skidWeight = lerp(0.72, 0.0, u);
    impactPulse = 0;
  } else {
    // Settle phase: hold catch-peak targets and let master `envelope` (settleOutW) perform
    // a single smooth C1 recovery back to authored stance (avoids squared fast snap-back)
    targetStopDrop = dropAtCatch;
    foreAftShift = overshootFwdMag;
    latShift = -leadSide * 0.02 * legLen * intensity;
    pelvisYaw = -leadSide * 0.14 * intensity;
    pelvisPitch = 0.048 * intensity;
    pelvisRoll = leadSide * 0.02 * intensity;
    skidWeight = 0;
    impactPulse = 0;

    // Subtle complementary lateral weight shift over the planted foot during staggered recovery steps
    if (!resumingGait) {
      const trailLiftEnv =
        phaseProgress > 0.06 && phaseProgress < 0.56
          ? Math.sin(Math.PI * clamp((phaseProgress - 0.06) / 0.50, 0, 1))
          : 0;
      const leadLiftEnv =
        phaseProgress > 0.46 && phaseProgress < 0.96
          ? Math.sin(Math.PI * clamp((phaseProgress - 0.46) / 0.50, 0, 1))
          : 0;
      extraSettleLatShift = (leadSide * trailLiftEnv - leadSide * leadLiftEnv) * 0.035 * legLen * intensity;
    }
  }

  // Combine stop pelvis drop cleanly with authored pose_offsets.crouch without crushing knees
  const authoredDrop = Math.max(0, authoredCrouch) * 0.22;
  const combinedDrop =
    targetStopDrop + authoredDrop * (1 - 0.55 * smoothstep(targetStopDrop / Math.max(0.05, 0.22 * legLen)));
  const totalStopDrop = Math.min(0.36 * legLen, Math.max(authoredDrop, combinedDrop));
  const stopHipY = metrics.hipY - 0.015 * legLen - totalStopDrop;

  // Convert world-space fore-aft + lateral pelvis shift into holder-local (X, Z)
  const worldShiftX = fwdX * foreAftShift + leftX * latShift;
  const worldShiftZ = fwdZ * foreAftShift + leftZ * latShift;
  const cosY = Math.cos(holderYawRad);
  const sinY = Math.sin(holderYawRad);
  const localShiftX = worldShiftX * cosY - worldShiftZ * sinY;
  const localShiftZ = worldShiftX * sinY + worldShiftZ * cosY;

  const extraWorldX = leftX * extraSettleLatShift;
  const extraWorldZ = leftZ * extraSettleLatShift;
  const extraLocalX = extraWorldX * cosY - extraWorldZ * sinY;
  const extraLocalZ = extraWorldX * sinY + extraWorldZ * cosY;

  const stopHipsPos = [localShiftX, stopHipY, localShiftZ];
  const stopHipsQuat = qFromYXZ(pelvisYaw, pelvisPitch, pelvisRoll);

  const hipsPos = [
    lerp(baseHipsPos[0], stopHipsPos[0], envelope) + extraLocalX,
    lerp(baseHipsPos[1], stopHipsPos[1], envelope),
    lerp(baseHipsPos[2], stopHipsPos[2], envelope) + extraLocalZ,
  ];
  const hipsQuat = qSlerp(baseHipsQuat, stopHipsQuat, envelope);
  const effectiveHipDrop = Math.max(0, baseHipsPos[1] - hipsPos[1]);

  // ==========================================================================
  // 2. Per-Leg Stop Plans (Lead Heel-Dig/Skid/Anchor & Trailing Come-Through)
  // ==========================================================================
  const heelDigPitch = -0.40 * intensity; // negative X pitch = toe UP, heel digging in
  const trailStartLift = 0.055 * legLen * intensity;
  const fTrailLand = lerp(fSkidEnd, fCatch, 0.25);

  const clampHorizReach = (tx, tz, s) => {
    const hipWX = holderX + s * metrics.socketX * Math.cos(holderYawRad);
    const hipWZ = holderZ - s * metrics.socketX * Math.sin(holderYawRad);
    const maxR = legLen * 0.68;
    const dx = tx - hipWX;
    const dz = tz - hipWZ;
    const h = Math.hypot(dx, dz);
    if (h > maxR && h > 1e-6) {
      const k = maxR / h;
      return [hipWX + dx * k, hipWZ + dz * k];
    }
    return [tx, tz];
  };

  const computeGroundedAnkleY = (tx, tz, rollPitch, slopeAlign) => {
    const tSupportY = supportYAt(tx, tz);
    const effAnkleH = slopeAnkleHeightAt(tx, tz, slopeAlign);
    const pivotLift =
      metrics.ankleH * (Math.cos(rollPitch) - 1) +
      (rollPitch < 0 ? metrics.heelZ : metrics.ballZ) * Math.abs(Math.sin(rollPitch));
    return tSupportY + effAnkleH + pivotLift;
  };

  function blendLegPlan(leg, standardPlan) {
    const isLead = leg.s === leadSide;

    if (isLead) {
      // --- LEAD FOOT ---
      let tx = anchors.leadEndXZ[0];
      let tz = anchors.leadEndXZ[1];
      let lift = 0;
      let rollPitch = 0;
      let contactWeight = 1;
      let slopeAlign = 1;
      let extraFootYaw = 0;
      let blendW = 1;

      if (phase === 'reach') {
        const u = phaseProgress;
        tx = anchors.leadPlantXZ[0];
        tz = anchors.leadPlantXZ[1];
        lift = 0.08 * legLen * intensity * Math.sin(Math.PI * u);
        rollPitch = heelDigPitch * smoothstep(u);
        contactWeight = smoothstep((u - 0.78) / 0.22);
        slopeAlign = smoothstep(u);
        extraFootYaw = anchors.leadBraceYaw * smoothstep(u);
        blendW = reachW;
      } else if (phase === 'skid') {
        const u = phaseProgress;
        // Friction-limited decelerating skid: fast slip right after impact, 0 velocity at skid_end
        const skidFrac = 1 - Math.pow(1 - u, 2.2);
        tx = lerp(anchors.leadPlantXZ[0], anchors.leadEndXZ[0], skidFrac);
        tz = lerp(anchors.leadPlantXZ[1], anchors.leadEndXZ[1], skidFrac);
        lift = 0;
        // Hold heel-dig through first half of skid, then forefoot slaps flat as friction bites
        const flatU = smoothstep((u - 0.42) / 0.58);
        rollPitch = heelDigPitch * (1 - flatU);
        contactWeight = 1;
        slopeAlign = 1;
        extraFootYaw = anchors.leadBraceYaw * lerp(1.0, 0.65, flatU);
        blendW = 1;
      } else if (phase === 'catch') {
        // Visually anchored dead-still in world space!
        tx = anchors.leadEndXZ[0];
        tz = anchors.leadEndXZ[1];
        lift = 0;
        rollPitch = 0;
        contactWeight = 1;
        slopeAlign = 1;
        extraFootYaw = anchors.leadBraceYaw * 0.65;
        blendW = 1;
      } else {
        // Settle phase
        const u = phaseProgress;
        if (resumingGait) {
          tx = anchors.leadEndXZ[0];
          tz = anchors.leadEndXZ[1];
          lift = 0;
          rollPitch = 0;
          contactWeight = 1;
          slopeAlign = 1;
          extraFootYaw = anchors.leadBraceYaw * 0.65 * (1 - smoothstep(u));
          blendW = 1 - smoothstep(u);
        } else {
          // Stay 100% locked while trailing foot recovers (0..0.46), then take crisp recovery step (0.46..0.94)
          const stepU = clamp((u - 0.46) / 0.48, 0, 1);
          const sL = smoothstep(stepU);
          tx = lerp(anchors.leadEndXZ[0], standardPlan.target[0], sL);
          tz = lerp(anchors.leadEndXZ[1], standardPlan.target[2], sL);
          const stepDist = Math.hypot(
            standardPlan.target[0] - anchors.leadEndXZ[0],
            standardPlan.target[2] - anchors.leadEndXZ[1]
          );
          const stepLiftAmp =
            clamp(stepDist * 0.24, 0, 0.065 * legLen) * smoothstep(stepDist / (0.04 * legLen));
          lift = stepLiftAmp * Math.sin(Math.PI * sL);
          rollPitch = 0;
          const liftFade = stepLiftAmp > 1e-4 ? Math.sin(Math.PI * sL) : 0;
          contactWeight = lerp(1, standardPlan.contactWeight, sL) * (1 - 0.85 * liftFade);
          slopeAlign = lerp(1, standardPlan.slopeAlign, sL);
          extraFootYaw = anchors.leadBraceYaw * 0.65 * (1 - sL);
          blendW = 1 - smoothstep((u - 0.92) / 0.08);
        }
      }

      const [clampedX, clampedZ] = clampHorizReach(tx, tz, leg.s);
      const stopY = computeGroundedAnkleY(clampedX, clampedZ, rollPitch, slopeAlign) + lift;

      if (blendW >= 0.9999) {
        return {
          leg,
          target: [clampedX, stopY, clampedZ],
          contactWeight,
          ikWeight: 1,
          rollPitch,
          slopeAlign,
          extraFootYaw,
        };
      }
      const outX = lerp(standardPlan.target[0], clampedX, blendW);
      const outZ = lerp(standardPlan.target[2], clampedZ, blendW);
      const outRoll = lerp(standardPlan.rollPitch, rollPitch, blendW);
      const outSlope = lerp(standardPlan.slopeAlign, slopeAlign, blendW);
      const minFloorY = computeGroundedAnkleY(outX, outZ, outRoll, outSlope);
      const outY = Math.max(minFloorY, lerp(standardPlan.target[1], stopY, blendW));
      return {
        leg,
        target: [outX, outY, outZ],
        contactWeight: lerp(standardPlan.contactWeight, contactWeight, blendW),
        ikWeight: Math.max(standardPlan.ikWeight, smoothstep(blendW / 0.55)),
        rollPitch: outRoll,
        slopeAlign: outSlope,
        extraFootYaw: extraFootYaw * blendW,
      };
    }

    // --- TRAILING FOOT ---
    let tx = anchors.trailLandXZ[0];
    let tz = anchors.trailLandXZ[1];
    let lift = 0;
    let rollPitch = 0;
    let contactWeight = 1;
    let slopeAlign = 1;
    let blendW = 1;

    if (phase === 'reach') {
      const u = phaseProgress;
      tx = anchors.trailStartXZ[0];
      tz = anchors.trailStartXZ[1];
      lift = trailStartLift * smoothstep(u);
      rollPitch = 0.22 * intensity * smoothstep(u); // trailing toe-off pitch
      contactWeight = 1 - smoothstep(u);
      slopeAlign = 1 - 0.5 * smoothstep(u);
      blendW = reachW;
    } else if (frame < fTrailLand) {
      // Come through: swing forward from behind P_plant and step down firmly at fTrailLand
      const uSwing = clamp((frame - fPlant) / Math.max(0.01, fTrailLand - fPlant), 0, 1);
      const su = smoothstep(uSwing);
      tx = lerp(anchors.trailStartXZ[0], anchors.trailLandXZ[0], su);
      tz = lerp(anchors.trailStartXZ[1], anchors.trailLandXZ[1], su);
      lift = trailStartLift * (1 - uSwing) + 0.085 * legLen * intensity * Math.sin(Math.PI * uSwing);
      // Toe-off -> slight heel-first catch prep -> flat plant
      if (uSwing < 0.65) {
        rollPitch = lerp(0.22, -0.10, smoothstep(uSwing / 0.65)) * intensity;
      } else {
        rollPitch = lerp(-0.10, 0.0, smoothstep((uSwing - 0.65) / 0.35)) * intensity;
      }
      contactWeight = smoothstep((uSwing - 0.80) / 0.20);
      slopeAlign = lerp(0.5, 1.0, smoothstep(uSwing));
      blendW = 1;
    } else if (phase === 'catch' || phase === 'skid') {
      // Firmly planted in wide staggered split stance!
      tx = anchors.trailLandXZ[0];
      tz = anchors.trailLandXZ[1];
      lift = 0;
      rollPitch = 0;
      contactWeight = 1;
      slopeAlign = 1;
      blendW = 1;
    } else {
      // Settle phase
      const u = phaseProgress;
      if (resumingGait) {
        tx = anchors.trailLandXZ[0];
        tz = anchors.trailLandXZ[1];
        lift = 0;
        rollPitch = 0;
        contactWeight = 1;
        slopeAlign = 1;
        blendW = 1 - smoothstep(u);
      } else {
        // Trailing foot steps first (0.08..0.54) while lead foot stays locked, then holds planted (0.54..1.0)
        const stepU = clamp((u - 0.08) / 0.46, 0, 1);
        const sT = smoothstep(stepU);
        tx = lerp(anchors.trailLandXZ[0], standardPlan.target[0], sT);
        tz = lerp(anchors.trailLandXZ[1], standardPlan.target[2], sT);
        const stepDist = Math.hypot(
          standardPlan.target[0] - anchors.trailLandXZ[0],
          standardPlan.target[2] - anchors.trailLandXZ[1]
        );
        const stepLiftAmp =
          clamp(stepDist * 0.24, 0, 0.065 * legLen) * smoothstep(stepDist / (0.04 * legLen));
        lift = stepLiftAmp * Math.sin(Math.PI * sT);
        rollPitch = 0;
        const liftFade = stepLiftAmp > 1e-4 ? Math.sin(Math.PI * sT) : 0;
        contactWeight = lerp(1, standardPlan.contactWeight, sT) * (1 - 0.85 * liftFade);
        slopeAlign = lerp(1, standardPlan.slopeAlign, sT);
        blendW = 1 - smoothstep((u - 0.56) / 0.14);
      }
    }

    const [clampedX, clampedZ] = clampHorizReach(tx, tz, leg.s);
    const stopY = computeGroundedAnkleY(clampedX, clampedZ, rollPitch, slopeAlign) + lift;

    if (blendW >= 0.9999) {
      return {
        leg,
        target: [clampedX, stopY, clampedZ],
        contactWeight,
        ikWeight: 1,
        rollPitch,
        slopeAlign,
        extraFootYaw: 0,
      };
    }
    const outX = lerp(standardPlan.target[0], clampedX, blendW);
    const outZ = lerp(standardPlan.target[2], clampedZ, blendW);
    const outRoll = lerp(standardPlan.rollPitch, rollPitch, blendW);
    const outSlope = lerp(standardPlan.slopeAlign, slopeAlign, blendW);
    const minFloorY = computeGroundedAnkleY(outX, outZ, outRoll, outSlope);
    const outY = Math.max(minFloorY, lerp(standardPlan.target[1], stopY, blendW));
    return {
      leg,
      target: [outX, outY, outZ],
      contactWeight: lerp(standardPlan.contactWeight, contactWeight, blendW),
      ikWeight: Math.max(standardPlan.ikWeight, smoothstep(blendW / 0.55)),
      rollPitch: outRoll,
      slopeAlign: outSlope,
      extraFootYaw: 0,
    };
  }

  // Normalized signed overshoot (-1..+1) for downstream upper-body recoil/whip layers
  const effectiveForeAft = foreAftShift * envelope;
  const overshootNorm =
    effectiveForeAft >= 0
      ? clamp(effectiveForeAft / Math.max(1e-4, overshootFwdMag), 0, 1)
      : -clamp(-effectiveForeAft / Math.max(1e-4, braceBackMag), 0, 1);

  const telemetry = {
    active: true,
    index: stop.index,
    phase,
    phaseProgress,
    overallProgress,
    envelope,
    leadFoot,
    leadSide,
    intensity,
    skidWeight,
    impactPulse,
    overshoot: overshootNorm,
    hipDrop: effectiveHipDrop,
    pelvisYawRad: pelvisYaw * envelope,
    brakeDir: [fwdX, fwdZ],
    dropOffClamped: anchors.dropOffClamped,
    frames: {
      reach_start_frame: fReach,
      plant_frame: fPlant,
      skid_end_frame: fSkidEnd,
      catch_frame: fCatch,
      settle_frame: fSettle,
    },
  };

  return {
    envelope,
    hipsPos,
    hipsQuat,
    blendLegPlan,
    telemetry,
  };
}
