// Missy's One-Shoulder Monarch Butterfly Mini Dress (`monarch_butterfly_dress.mjs`)
// Two-Layer Architecture:
//   Layer 1 (Base Cloth + Blueprint): Sculptural asymmetric one-shoulder mini dress with
//     exact body-adapted diagonal neckline, wide draped right shoulder bridge, fluted
//     butterfly-wing flutter cap sleeve (bound to right shoulder bone), 3D horizontal
//     gathered left-hip ruching, 9-lobe scalloped diagonal mini hem, dynamic Walk leg
//     clearance morphs, and sculpted 3D shoulder & left-hip drawstring bows.
//   Layer 2 (referencePaint): 1536x1536 hand-crafted monarch butterfly wing anatomy
//     painted onto lustrous stretch satin — velvety black wing borders & tapering veins,
//     vibrant flame-orange bust wing cells, dramatic vertical-diagonal golden-sunflower
//     skirt hindwings, and double-row organic cream-white margin spots wrapping 360 deg.

import * as T from '../../vendor/three.module.min.js';
import { clamp, sin, cos, PI, tau, group } from '../../mesh.mjs';
import { grid, smooth, tones } from '../../surface.mjs';
import { rng } from '../../design.mjs';
import { addSubtleFabricGrain } from '../materials.mjs';

// Shortest wrapped circular distance in [0, 0.5] for periodic u in [0, 1]
function cdist(u, u0) {
 let d = Math.abs(u - u0);
 if (d > 0.5) d = 1 - d;
 return d;
}

// Exact monotonic inverse of body.coreProfile(v)[1] so body.torsoPoint(u, v)
// lands at the exact requested world Y with zero bust/chest poke-through.
function vFromY(body, yTarget) {
 let lo = 0.0;
 let hi = 1.0;
 for (let i = 0; i < 14; i++) {
  const mid = 0.5 * (lo + hi);
  if (body.coreProfile(mid)[1] < yTarget) lo = mid;
  else hi = mid;
 }
 return 0.5 * (lo + hi);
}

// Diagonal one-shoulder neckline height vTop(u) on the anatomical torso:
//   u = 0.50 -> center front (+Z)
//   u = 0.25 -> performer's RIGHT side (-X, viewer's left: high shoulder + clean armhole)
//   u = 0.75 -> performer's LEFT side (+X, viewer's right: bare shoulder & low armpit)
//   u = 0/1  -> center back (-Z)
function vTopNeckline(u) {
 const a = tau * (u - 0.5);
 const rightSweep = 0.5 * (1 - sin(a)); // 1 on right side, 0 on left side
 const diag = 0.706 + 0.096 * Math.pow(rightSweep, 0.90);
 const frontLift = 0.018 * Math.max(0, cos(a));
 const backDip = -0.012 * Math.max(0, -cos(a));
 // High front-right & back-right shoulder strap rises flanking a clean right armhole
 const strapFront = 0.104 * Math.exp(-((cdist(u, 0.362) / 0.080) ** 2));
 const strapBack = 0.100 * Math.exp(-((cdist(u, 0.138) / 0.080) ** 2));
 const armNotch = -0.086 * Math.exp(-((cdist(u, 0.25) / 0.055) ** 2));
 return clamp(diag + frontLift + backDip + strapFront + strapBack + armNotch, 0.680, 0.892);
}

// Asymmetric diagonal scalloped butterfly-wing hem delta in world Y (negative = longer!)
function hemDeltaY(u, legLen) {
 const a = tau * (u - 0.5);
 // Sweeps dramatically lower down right thigh (u ~ 0.30..0.40) and higher at ruched left hip (u ~ 0.75)
 const diagTilt = legLen * 0.135 * sin(a + 0.16);
 // Graceful elongated butterfly wingtip sweep down right outer-front thigh
 const wingTip = -legLen * 0.036 * Math.exp(-((cdist(u, 0.33) / 0.15) ** 2));
 // Crisp 9-lobe rounded butterfly-wing scallops along entire 360-degree hem
 const scallops = -legLen * 0.025 * Math.abs(sin(PI * 9 * (u - 0.25)));
 return diagTilt + wingTip + scallops;
}

// ---------------------------------------------------------------------------
// Painterly Monarch Butterfly Wing Canvas Utilities (Layer 2)
// ---------------------------------------------------------------------------

function traceSmoothClosed(c, pts) {
 const n = pts.length;
 if (n < 3) return;
 const mid = (a, b) => [(a[0] + b[0]) * 0.5, (a[1] + b[1]) * 0.5];
 const start = mid(pts[n - 1], pts[0]);
 c.beginPath();
 c.moveTo(start[0], start[1]);
 for (let i = 0; i < n; i++) {
  const curr = pts[i];
  const next = pts[(i + 1) % n];
  const m = mid(curr, next);
  c.quadraticCurveTo(curr[0], curr[1], m[0], m[1]);
 }
 c.closePath();
}

function paintWingCell(c, pts, gradLine, stops, opts = {}) {
 const {
  striationColor = 'rgba(255, 250, 210, 0.26)',
  darkStriation = 'rgba(135, 42, 6, 0.16)',
  edgeHalo = 'rgba(18, 12, 10, 0.44)',
  haloWidth = 10,
  striations = 16,
  seed = 1,
 } = opts;

 const r = rng(seed);
 c.save();
 traceSmoothClosed(c, pts);
 const g = c.createLinearGradient(gradLine[0], gradLine[1], gradLine[2], gradLine[3]);
 for (const [t, col] of stops) g.addColorStop(t, col);
 c.fillStyle = g;
 c.fill();

 c.clip();

 // Delicate directional butterfly-wing scale striations along the cell length
 const dx = gradLine[2] - gradLine[0];
 const dy = gradLine[3] - gradLine[1];
 const len = Math.hypot(dx, dy) || 1;
 const nx = -dy / len;
 const ny = dx / len;
 const cx = (gradLine[0] + gradLine[2]) * 0.5;
 const cy = (gradLine[1] + gradLine[3]) * 0.5;

 for (let i = 0; i < striations; i++) {
  const frac = ((i + 0.5) / striations - 0.5) * 1.15;
  const spread = len * 0.48;
  const off = frac * spread;
  const jit = (r() - 0.5) * 10;
  c.strokeStyle = i % 3 === 0 ? darkStriation : striationColor;
  c.lineWidth = 2.0 + r() * 4.2;
  c.beginPath();
  c.moveTo(gradLine[0] + nx * (off * 0.55 + jit), gradLine[1] + ny * (off * 0.55 + jit));
  c.quadraticCurveTo(
   cx + nx * (off * 0.90), cy + ny * (off * 0.90),
   gradLine[2] + nx * (off * 1.12 - jit), gradLine[3] + ny * (off * 1.12 - jit)
  );
  c.stroke();
 }

 // Soft velvety inner margin shading so wing cells nest organically into black veins
 c.strokeStyle = edgeHalo;
 c.lineWidth = haloWidth;
 traceSmoothClosed(c, pts);
 c.stroke();
 c.restore();
}

function paintMonarchSpot(c, x, y, rx, ry, angle = 0, tint = '#fcf5e6', alpha = 0.97) {
 c.save();
 c.translate(x, y);
 c.rotate(angle);
 const glow = c.createRadialGradient(0, 0, Math.min(rx, ry) * 0.38, 0, 0, Math.max(rx, ry) * 1.16);
 glow.addColorStop(0, tint);
 glow.addColorStop(0.78, tint);
 glow.addColorStop(1, 'rgba(252, 244, 226, 0.0)');
 c.globalAlpha = alpha;
 c.fillStyle = glow;
 c.beginPath();
 c.ellipse(0, 0, rx * 1.10, ry * 1.10, 0, 0, tau);
 c.fill();
 c.fillStyle = tint;
 c.beginPath();
 c.ellipse(-rx * 0.04, -ry * 0.04, rx * 0.80, ry * 0.78, 0.08, 0, tau);
 c.fill();
 c.restore();
}

function drawWrapped(c, w, fn) {
 for (const ox of [0, -w, w]) {
  c.save();
  c.translate(ox, 0);
  fn();
  c.restore();
 }
}

function uvPt(u, v, w, h) {
 return [u * w, (1 - v) * h];
}

// Paint the 1536x1536 primary monarch butterfly wing dress body texture
function paintPrimaryMonarchDress(c, w, h, paint) {
 const r = rng(2805);
 const velvetBlack = paint.colors?.veinBlack || '#131116';
 const flameRed = paint.colors?.flameOrange || '#ef4714';
 const flameBright = '#ff7220';
 const monarchAmber = paint.colors?.monarchGold || '#f79c16';
 const sunflower = '#ffd347';
 const butterGlow = '#fff0a4';
 const spotCream = paint.colors?.spotCream || '#fcf6ea';

 // 1) Velvety black monarch base with rich subtle satin depth
 const bg = c.createLinearGradient(0, 0, 0, h);
 bg.addColorStop(0.0, '#18151c');
 bg.addColorStop(0.45, velvetBlack);
 bg.addColorStop(1.0, '#100e13');
 c.fillStyle = bg;
 c.fillRect(0, 0, w, h);

 const cellUV = (uvPts, g0, g1, stops, opts) => {
  drawWrapped(c, w, () => {
   const pts = uvPts.map(([u, v]) => uvPt(u, v, w, h));
   const p0 = uvPt(g0[0], g0[1], w, h);
   const p1 = uvPt(g1[0], g1[1], w, h);
   paintWingCell(c, pts, [p0[0], p0[1], p1[0], p1[1]], stops, opts);
  });
 };

 const goldStops = [
  [0.0, '#ed7712'],
  [0.24, monarchAmber],
  [0.56, sunflower],
  [0.84, butterGlow],
  [1.0, '#f7b22c'],
 ];
 const brightGoldStops = [
  [0.0, '#f49816'],
  [0.28, '#ffc938'],
  [0.66, '#fff1a6'],
  [1.0, '#f8b428'],
 ];
 const amberStops = [
  [0.0, '#e35610'],
  [0.35, '#f68d14'],
  [0.75, '#ffc634'],
  [1.0, '#ffe37a'],
 ];
 const flameStops = [
  [0.0, '#d82e0c'],
  [0.28, flameRed],
  [0.68, flameBright],
  [1.0, '#ff982e'],
 ];

 // -------------------------------------------------------------------------
 // 2) UPPER FRONT BODICE & RIGHT SHOULDER STRAP (Golden-amber monarch cells)
 // -------------------------------------------------------------------------
 cellUV(
  [[0.295, 0.965], [0.382, 0.972], [0.432, 0.885], [0.398, 0.822], [0.312, 0.832], [0.275, 0.905]],
  [0.35, 0.97], [0.36, 0.82],
  amberStops,
  { seed: 11, haloWidth: 14, striations: 12 }
 );
 cellUV(
  [[0.305, 0.808], [0.408, 0.816], [0.434, 0.742], [0.394, 0.706], [0.305, 0.718], [0.286, 0.770]],
  [0.30, 0.77], [0.43, 0.74],
  amberStops,
  { seed: 12, haloWidth: 14, striations: 10 }
 );
 cellUV(
  [[0.395, 0.928], [0.468, 0.906], [0.486, 0.848], [0.432, 0.834], [0.386, 0.880]],
  [0.39, 0.91], [0.48, 0.84],
  amberStops,
  { seed: 13, haloWidth: 13, striations: 8 }
 );

 // -------------------------------------------------------------------------
 // 3) ICONIC VIVID FLAME-ORANGE FRONT BUST WING BLOCK (u ~ 0.41..0.75, v ~ 0.55..0.81)
 // -------------------------------------------------------------------------
 // Upper sweeping flame-orange forewing cell
 cellUV(
  [[0.432, 0.772], [0.562, 0.758], [0.692, 0.708], [0.745, 0.662], [0.730, 0.628], [0.575, 0.654], [0.442, 0.680], [0.415, 0.730]],
  [0.42, 0.73], [0.74, 0.65],
  flameStops,
  { seed: 21, haloWidth: 15, striations: 16, striationColor: 'rgba(255, 212, 120, 0.24)' }
 );
 // Lower sweeping flame-orange underbust wing cell
 cellUV(
  [[0.440, 0.660], [0.588, 0.642], [0.728, 0.614], [0.748, 0.562], [0.655, 0.554], [0.508, 0.566], [0.438, 0.594], [0.425, 0.634]],
  [0.43, 0.61], [0.74, 0.57],
  [[0.0, '#de360e'], [0.42, '#f55218'], [0.80, '#ff7d22'], [1.0, '#f25814']],
  { seed: 22, haloWidth: 14, striations: 14, striationColor: 'rgba(255, 218, 132, 0.22)' }
 );
 // Upper-left warm amber/gold teardrop cell right beneath diagonal neckline
 cellUV(
  [[0.596, 0.812], [0.672, 0.798], [0.718, 0.745], [0.694, 0.720], [0.612, 0.752], [0.584, 0.788]],
  [0.59, 0.79], [0.71, 0.73],
  amberStops,
  { seed: 23, haloWidth: 12, striations: 8 }
 );

 // -------------------------------------------------------------------------
 // 4) SWEEPING VERTICAL-DIAGONAL GOLDEN-SUNFLOWER FRONT SKIRT HINDWINGS
 //    Calibrated to real 3D aspect ratio (~2:1 circumference:height) so the
 //    long golden monarch hindwing rays sweep gracefully downward like the flatlay!
 // -------------------------------------------------------------------------
 const frontSkirtCells = [
  // Cell 1: Outer-right tall sweeping golden wing cell (right side seam -> right hem)
  {
   pts: [[0.332, 0.548], [0.390, 0.548], [0.355, 0.425], [0.318, 0.295], [0.288, 0.155], [0.242, 0.160], [0.268, 0.305], [0.298, 0.435]],
   g0: [0.36, 0.55], g1: [0.26, 0.15], stops: goldStops, seed: 31,
  },
  // Cell 2: Hero front-right luminous cream-gold wing cell sweeping to longest wingtip!
  {
   pts: [[0.405, 0.552], [0.476, 0.552], [0.440, 0.422], [0.402, 0.285], [0.376, 0.148], [0.305, 0.150], [0.335, 0.292], [0.372, 0.428]],
   g0: [0.44, 0.55], g1: [0.34, 0.15], stops: brightGoldStops, seed: 32,
  },
  // Cell 3: Hero center-front tall sweeping golden-sunflower hindwing cell!
  {
   pts: [[0.492, 0.552], [0.565, 0.546], [0.526, 0.415], [0.490, 0.282], [0.468, 0.150], [0.394, 0.148], [0.422, 0.286], [0.458, 0.420]],
   g0: [0.53, 0.55], g1: [0.43, 0.15], stops: brightGoldStops, seed: 33,
  },
  // Cell 4: Center-left sweeping warm golden-amber cell curving down from gathered waist
  {
   pts: [[0.580, 0.542], [0.648, 0.526], [0.610, 0.398], [0.576, 0.275], [0.558, 0.160], [0.488, 0.156], [0.514, 0.284], [0.548, 0.412]],
   g0: [0.62, 0.53], g1: [0.52, 0.16], stops: goldStops, seed: 34,
  },
  // Cell 5: Left-hip rich honey-amber wing cell nestling into the ruched left channel!
  {
   pts: [[0.660, 0.512], [0.715, 0.480], [0.680, 0.365], [0.650, 0.258], [0.635, 0.188], [0.580, 0.194], [0.602, 0.300], [0.632, 0.412]],
   g0: [0.69, 0.49], g1: [0.60, 0.19],
   stops: [[0.0, '#e66c10'], [0.38, '#f8a51a'], [0.75, '#ffd856'], [1.0, '#ee8c16']],
   seed: 35,
  },
  // Cell 6: Compact glowing amber-orange upper-hip gather cell right at the left waist ruching
  {
   pts: [[0.706, 0.445], [0.748, 0.402], [0.732, 0.312], [0.696, 0.292], [0.676, 0.358]],
   g0: [0.73, 0.41], g1: [0.69, 0.29], stops: amberStops, seed: 36,
  },
 ];

 for (const cell of frontSkirtCells) {
  cellUV(cell.pts, cell.g0, cell.g1, cell.stops, {
   seed: cell.seed,
   haloWidth: 14,
   striations: 16,
  });
 }

 // -------------------------------------------------------------------------
 // 5) SEAMLESS 360-DEGREE BACK MONARCH WING COMPOSITION (wrapping across u = 0 / 1)
 // -------------------------------------------------------------------------
 // Back right-shoulder golden cells (u ~ 0.08..0.24)
 cellUV(
  [[0.105, 0.945], [0.188, 0.955], [0.230, 0.855], [0.195, 0.795], [0.115, 0.805], [0.082, 0.875]],
  [0.14, 0.95], [0.16, 0.79], amberStops, { seed: 41, haloWidth: 14, striations: 12 }
 );
 cellUV(
  [[0.125, 0.782], [0.228, 0.778], [0.246, 0.702], [0.205, 0.664], [0.115, 0.686], [0.095, 0.744]],
  [0.11, 0.74], [0.24, 0.68], amberStops, { seed: 42, haloWidth: 14, striations: 10 }
 );

 // Upper-back vivid flame-orange forewing cells wrapping smoothly across center back
 cellUV(
  [[-0.182, 0.675], [-0.075, 0.728], [0.048, 0.752], [0.105, 0.718], [0.085, 0.654], [-0.055, 0.638], [-0.172, 0.625]],
  [0.09, 0.72], [-0.17, 0.64], flameStops,
  { seed: 43, haloWidth: 15, striations: 16, striationColor: 'rgba(255, 212, 120, 0.22)' }
 );
 cellUV(
  [[-0.200, 0.608], [-0.065, 0.624], [0.082, 0.632], [0.108, 0.580], [0.025, 0.558], [-0.108, 0.556], [-0.206, 0.566]],
  [0.09, 0.60], [-0.19, 0.57], flameStops,
  { seed: 44, haloWidth: 14, striations: 14, striationColor: 'rgba(255, 215, 125, 0.20)' }
 );
 cellUV(
  [[-0.148, 0.782], [-0.064, 0.802], [-0.020, 0.764], [-0.055, 0.732], [-0.138, 0.742]],
  [-0.04, 0.78], [-0.14, 0.74], amberStops, { seed: 45, haloWidth: 12, striations: 8 }
 );

 // Back skirt tall sweeping vertical-diagonal golden-sunflower hindwings
 const backSkirtCells = [
  {
   pts: [[-0.205, 0.495], [-0.148, 0.525], [-0.125, 0.392], [-0.106, 0.278], [-0.096, 0.186], [-0.150, 0.194], [-0.174, 0.305], [-0.194, 0.408]],
   g0: [-0.17, 0.51], g1: [-0.12, 0.19], stops: amberStops, seed: 51,
  },
  {
   pts: [[-0.132, 0.535], [-0.064, 0.546], [-0.042, 0.415], [-0.018, 0.285], [-0.004, 0.160], [-0.072, 0.164], [-0.092, 0.292], [-0.112, 0.418]],
   g0: [-0.09, 0.54], g1: [-0.03, 0.16], stops: goldStops, seed: 52,
  },
  {
   pts: [[-0.048, 0.550], [0.028, 0.552], [0.050, 0.422], [0.072, 0.288], [0.088, 0.152], [0.016, 0.152], [-0.002, 0.288], [-0.024, 0.420]],
   g0: [-0.01, 0.55], g1: [0.05, 0.15], stops: brightGoldStops, seed: 53,
  },
  {
   pts: [[0.046, 0.550], [0.120, 0.546], [0.140, 0.418], [0.162, 0.286], [0.178, 0.152], [0.108, 0.152], [0.090, 0.288], [0.070, 0.420]],
   g0: [0.08, 0.55], g1: [0.14, 0.15], stops: brightGoldStops, seed: 54,
  },
  {
   pts: [[0.138, 0.542], [0.212, 0.532], [0.228, 0.405], [0.240, 0.280], [0.248, 0.158], [0.198, 0.156], [0.180, 0.286], [0.160, 0.412]],
   g0: [0.17, 0.54], g1: [0.22, 0.16], stops: goldStops, seed: 55,
  },
 ];

 for (const cell of backSkirtCells) {
  cellUV(cell.pts, cell.g0, cell.g1, cell.stops, {
   seed: cell.seed,
   haloWidth: 14,
   striations: 16,
  });
 }

 // -------------------------------------------------------------------------
 // 6) SCALLOPED VELVETY BLACK HEM BORDER & RUCHED LEFT-HIP MARGIN
 // -------------------------------------------------------------------------
 c.save();
 c.fillStyle = velvetBlack;
 c.beginPath();
 c.moveTo(0, h);
 for (let i = 0; i <= 180; i++) {
  const u = i / 180;
  const leftHipRise = 0.092 * Math.exp(-((cdist(u, 0.75) / 0.082) ** 2));
  const scallopEdge = 0.016 * Math.abs(sin(PI * 9 * (u - 0.25)));
  const vEdge = 0.134 + leftHipRise + scallopEdge;
  const [px, py] = uvPt(u, vEdge, w, h);
  c.lineTo(px, py);
 }
 c.lineTo(w, h);
 c.closePath();
 c.fill();
 c.restore();

 // Velvety black diagonal neckline trim band (clean frame along v = 0.90..1.0)
 c.save();
 const neckGrad = c.createLinearGradient(0, 0, 0, h * 0.12);
 neckGrad.addColorStop(0.0, velvetBlack);
 neckGrad.addColorStop(0.58, 'rgba(18, 16, 22, 0.92)');
 neckGrad.addColorStop(1.0, 'rgba(18, 16, 22, 0.0)');
 c.fillStyle = neckGrad;
 c.fillRect(0, 0, w, h * 0.105);
 c.restore();

 // Subtle painted horizontal ruching folds along the left hip seam (u ~ 0.75)
 c.save();
 const rucheX = 0.75 * w;
 for (let k = 0; k < 15; k++) {
  const vLine = 0.06 + k * 0.036;
  const yLine = (1 - vLine) * h;
  const halfSpan = w * (0.074 + 0.016 * sin(k * 0.6));
  const gShadow = c.createLinearGradient(rucheX - halfSpan, yLine, rucheX + halfSpan, yLine);
  gShadow.addColorStop(0, 'rgba(0,0,0,0)');
  gShadow.addColorStop(0.5, 'rgba(0,0,0,0.30)');
  gShadow.addColorStop(1, 'rgba(0,0,0,0)');
  c.strokeStyle = gShadow;
  c.lineWidth = 4.5;
  c.beginPath();
  c.moveTo(rucheX - halfSpan, yLine + 5);
  c.quadraticCurveTo(rucheX, yLine - 6, rucheX + halfSpan, yLine + 5);
  c.stroke();

  const gHi = c.createLinearGradient(rucheX - halfSpan * 0.85, yLine - 6, rucheX + halfSpan * 0.85, yLine - 6);
  gHi.addColorStop(0, 'rgba(255,240,200,0)');
  gHi.addColorStop(0.5, 'rgba(255,235,190,0.13)');
  gHi.addColorStop(1, 'rgba(255,240,200,0)');
  c.strokeStyle = gHi;
  c.lineWidth = 3.0;
  c.beginPath();
  c.moveTo(rucheX - halfSpan * 0.85, yLine - 4);
  c.quadraticCurveTo(rucheX, yLine - 12, rucheX + halfSpan * 0.85, yLine - 4);
  c.stroke();
 }
 c.restore();

 // -------------------------------------------------------------------------
 // 7) CRISP ORGANIC CREAM-WHITE MONARCH MARGIN SPOTS (360-degree seamless!)
 // -------------------------------------------------------------------------
 const numInner = 18;
 for (let i = 0; i < numInner; i++) {
  const u = (i + 0.35 + (r() - 0.5) * 0.14) / numInner;
  const leftRise = 0.052 * Math.exp(-((cdist(u, 0.75) / 0.082) ** 2));
  const v = 0.086 + leftRise + (r() - 0.5) * 0.013;
  const rx = (0.0128 + r() * 0.0042) * w;
  const ry = (0.0120 + r() * 0.0038) * h;
  const ang = (r() - 0.5) * 0.55;
  drawWrapped(c, w, () => {
   const [px, py] = uvPt(u, v, w, h);
   paintMonarchSpot(c, px, py, rx, ry, ang, spotCream, 0.97);
  });
 }

 const numOuter = 27;
 for (let i = 0; i < numOuter; i++) {
  const u = (i + 0.5 + (r() - 0.5) * 0.12) / numOuter;
  const leftRise = 0.024 * Math.exp(-((cdist(u, 0.75) / 0.082) ** 2));
  const v = 0.040 + leftRise + (r() - 0.5) * 0.009;
  const rx = (0.0092 + r() * 0.0028) * w;
  const ry = (0.0085 + r() * 0.0026) * h;
  const ang = (r() - 0.5) * 0.5;
  drawWrapped(c, w, () => {
   const [px, py] = uvPt(u, v, w, h);
   paintMonarchSpot(c, px, py, rx, ry, ang, spotCream, 0.95);
  });
 }

 // Climbing monarch margin spots up the ruched left hip black border
 const hipSpots = [
  [0.715, 0.192, 0.012, 0.014, -0.3],
  [0.766, 0.218, 0.013, 0.014, 0.25],
  [0.728, 0.260, 0.012, 0.013, -0.2],
  [0.778, 0.286, 0.011, 0.012, 0.3],
  [0.740, 0.328, 0.011, 0.012, -0.15],
  [0.782, 0.356, 0.010, 0.011, 0.2],
  [0.750, 0.398, 0.010, 0.011, -0.2],
  [0.772, 0.442, 0.009, 0.010, 0.15],
 ];
 for (const [u, v, rx, ry, ang] of hipSpots) {
  const [px, py] = uvPt(u, v, w, h);
  paintMonarchSpot(c, px, py, rx * w, ry * h, ang, spotCream, 0.96);
 }

 // Diagonal neckline & right-waist cream-white spots (matching both reference photos!)
 const necklineSpots = [
  [0.495, 0.928, 0.016, 0.013, 0.22, '#fff6dc'],
  [0.572, 0.892, 0.014, 0.011, 0.32, '#fff6dc'],
  [0.648, 0.875, 0.015, 0.011, 0.35, '#ffeca8'],
  [0.718, 0.896, 0.016, 0.013, 0.42, '#fff8e2'],
  [0.432, 0.946, 0.012, 0.010, 0.18, spotCream],
  // Right waist black-frame spots
  [0.368, 0.645, 0.012, 0.015, 0.12, spotCream],
  [0.355, 0.585, 0.011, 0.013, -0.10, spotCream],
  [0.292, 0.618, 0.011, 0.013, 0.20, spotCream],
  // Back diagonal neckline spots
  [0.032, 0.905, 0.015, 0.012, -0.25, '#fff6dc'],
  [0.955, 0.890, 0.014, 0.011, -0.32, '#ffeca8'],
  [0.882, 0.882, 0.015, 0.012, -0.35, '#fff8e2'],
  [0.818, 0.898, 0.012, 0.010, -0.20, spotCream],
 ];
 for (const [u, v, rx, ry, ang, col] of necklineSpots) {
  drawWrapped(c, w, () => {
   const [px, py] = uvPt(u, v, w, h);
   paintMonarchSpot(c, px, py, rx * w, ry * h, ang, col, 0.96);
  });
 }

 addSubtleFabricGrain(c, w, h, 0.032, 28);
 return true;
}

// Paint the 1024x1024 right-shoulder ruffled flutter-cap monarch wing sleeve (`accent` zone)
function paintFlutterWingSleeve(c, w, h, paint) {
 const r = rng(419);
 const velvetBlack = paint.colors?.veinBlack || '#131116';
 const spotCream = paint.colors?.spotCream || '#fcf6ea';

 c.fillStyle = velvetBlack;
 c.fillRect(0, 0, w, h);

 // 5 radiant golden-amber monarch forewing cells fanning outward from the shoulder gather
 const sleeveCells = [
  [[0.46, 0.99], [0.54, 0.99], [0.59, 0.52], [0.52, 0.35], [0.44, 0.43], [0.43, 0.72]],
  [[0.36, 0.98], [0.44, 0.98], [0.40, 0.54], [0.33, 0.39], [0.26, 0.47], [0.30, 0.76]],
  [[0.56, 0.98], [0.65, 0.98], [0.71, 0.54], [0.67, 0.39], [0.61, 0.47], [0.58, 0.76]],
  [[0.22, 0.96], [0.32, 0.96], [0.23, 0.56], [0.16, 0.46], [0.12, 0.58], [0.16, 0.80]],
  [[0.68, 0.96], [0.78, 0.96], [0.85, 0.56], [0.82, 0.46], [0.76, 0.58], [0.72, 0.80]],
 ];

 const cellStops = [
  [0.0, '#ea6c10'],
  [0.32, '#f9a318'],
  [0.72, '#ffd852'],
  [1.0, '#f59816'],
 ];

 sleeveCells.forEach((uvPts, idx) => {
  const pts = uvPts.map(([u, v]) => uvPt(u, v, w, h));
  const p0 = uvPt(0.5, 0.99, w, h);
  const p1 = uvPt(uvPts[3][0], uvPts[3][1], w, h);
  paintWingCell(c, pts, [p0[0], p0[1], p1[0], p1[1]], cellStops, {
   seed: 90 + idx,
   haloWidth: 16,
   striations: 12,
  });
 });

 // Lush double staggered row of cream-white monarch margin spots along scalloped wingtip
 for (let i = 0; i < 9; i++) {
  const u = 0.08 + (i / 8) * 0.84 + (r() - 0.5) * 0.025;
  const v = 0.24 + 0.04 * sin(u * PI) + (r() - 0.5) * 0.022;
  const [px, py] = uvPt(u, v, w, h);
  paintMonarchSpot(c, px, py, (0.028 + r() * 0.010) * w, (0.026 + r() * 0.008) * h, (r() - 0.5) * 0.6, spotCream, 0.97);
 }
 for (let i = 0; i < 12; i++) {
  const u = 0.05 + (i / 11) * 0.90 + (r() - 0.5) * 0.02;
  const v = 0.10 + 0.025 * sin(u * PI) + (r() - 0.5) * 0.018;
  const [px, py] = uvPt(u, v, w, h);
  paintMonarchSpot(c, px, py, (0.020 + r() * 0.007) * w, (0.018 + r() * 0.006) * h, (r() - 0.5) * 0.6, spotCream, 0.95);
 }

 addSubtleFabricGrain(c, w, h, 0.032, 41);
 return true;
}

// Paint the 512x512 spotted black/cream/gold satin ribbon ties (`trim` zone)
function paintSpottedRibbon(c, w, h, paint) {
 const r = rng(707);
 c.fillStyle = paint.colors?.veinBlack || '#141216';
 c.fillRect(0, 0, w, h);

 for (let i = 0; i < 36; i++) {
  const x = r() * w;
  const y = (i / 36) * h + (r() - 0.5) * 10;
  const isGold = i % 3 === 0;
  const col = isGold ? '#f8ba2c' : '#fcf5e6';
  paintMonarchSpot(c, x, y, 22 + r() * 24, 11 + r() * 12, (r() - 0.5) * 0.5, col, 0.94);
 }
 addSubtleFabricGrain(c, w, h, 0.025, 70);
 return true;
}

// ---------------------------------------------------------------------------
// Custom Sculptural 3D Components (Base Cloth Layer 1)
// ---------------------------------------------------------------------------

// Wide draped one-shoulder strap bridge connecting front-right crest over right shoulder to back-right crest
function buildWideShoulderBridge(ctx, material) {
 const { body, kit, rig } = ctx;
 const ease = 0.026;
 const strapWidth = 0.086 + 0.014 * body.bp.build;

 const pFront = body.torsoPoint(0.362, 0.858, { ease, mode: 'cling', bustBridge: 0.52 });
 const pFrontHi = body.torsoPoint(0.350, 0.888, { ease: ease + 0.006, mode: 'cling' });
 const pTop = body.shoulderTop(-1, 0.42);
 const pBackHi = body.torsoPoint(0.150, 0.884, { ease: ease + 0.006, mode: 'cling' });
 const pBack = body.torsoPoint(0.138, 0.850, { ease, mode: 'cling' });

 const curve = new T.CatmullRomCurve3([
  new T.Vector3(pFront.x, pFront.y - 0.014, pFront.z),
  new T.Vector3(pFrontHi.x, pFrontHi.y + 0.010, pFrontHi.z + 0.008),
  new T.Vector3(pTop[0], pTop[1] + ease + 0.018, pTop[2] + 0.004),
  new T.Vector3(pBackHi.x, pBackHi.y + 0.010, pBackHi.z - 0.008),
  new T.Vector3(pBack.x, pBack.y - 0.014, pBack.z),
 ]);

 const steps = 28;
 const cols = 16;
 const g = grid(cols, steps, (u, v) => {
  const c = curve.getPointAt(v);
  const tang = curve.getTangentAt(v).normalize();
  const sideAxis = new T.Vector3(1, 0, 0).addScaledVector(tang, -tang.x).normalize();
  const outAxis = new T.Vector3().crossVectors(tang, sideAxis).normalize();
  if (outAxis.y < 0 && v > 0.25 && v < 0.75) outAxis.negate();

  const pinch = 1.0 - 0.24 * Math.exp(-(((v - 0.5) / 0.22) ** 2));
  const halfW = strapWidth * 0.5 * pinch;
  const across = (u - 0.5) * 2;
  const arch = 0.011 * (1 - across * across);
  const gather = 0.0045 * sin(u * PI * 3.5) * Math.exp(-(((v - 0.5) / 0.24) ** 2));

  const pt = c.clone()
   .addScaledVector(sideAxis, across * halfW)
   .addScaledVector(outAxis, arch + gather);

  const uvU = 0.30 + u * 0.11;
  const uvV = 0.83 + (1 - Math.abs(v - 0.5) * 2) * 0.13;
  return [pt.x, pt.y, pt.z, uvU, uvV];
 }, false, false);

 if (material.vertexColors) {
  tones(g, (_, __, ___, idx) => {
   const j = Math.floor(idx / (cols + 1));
   const v = j / steps;
   const k = 0.94 + 0.06 * sin(v * PI);
   return [k, k, k];
  });
 }

 const mesh = kit.mesh(rig.chest, g, material);
 mesh.name = 'OneShoulderStrap';
 return mesh;
}

// Sculpted ruffled butterfly-wing flutter cap sleeve on the RIGHT shoulder (s = -1),
// parented directly to the right upper arm bone so it animates naturally in Walk with zero clipping!
function buildFlutterWingSleeve(ctx, material) {
 const { body, kit, rig } = ctx;
 const rightArm = rig.arms.find(a => a.s === -1);
 if (!rightArm) return null;

 const { upper } = rightArm;
 const armR = body.armRadius;
 const L = body.armReach;
 const cap = Math.min(armR * 1.18, body.trunk * 0.19);

 const shTop = body.shoulderTop(-1, 0.36);
 const innerX = body.shoulderX + shTop[0];
 const crestY = (shTop[1] - body.shoulderY) + 0.040;
 const crestZ = shTop[2] + 0.004;

 const cols = 48;
 const rows = 30;
 const g = grid(cols, rows, (u, vRow) => {
  const drop = 1 - vRow; // 0 at top gather -> 1 at scalloped free wingtip

  const phi = (u - 0.5) * PI * 1.10;
  const outDirX = -cos(phi);
  const outDirZ = -sin(phi);

  const wingSpan = 0.54 + 0.46 * Math.pow(Math.max(0, cos(phi * 0.85)), 0.72);
  const frontBias = 1.0 + 0.10 * Math.max(0, outDirZ);

  // Sculpted butterfly-wing scallops & lush cascading flutter flutes
  const scallopDrop = 0.028 * Math.abs(sin(u * PI * 5.0)) * Math.pow(drop, 1.35);
  const fluteAmp = (0.036 + 0.014 * wingSpan) * Math.pow(drop, 1.28);
  const flute = fluteAmp * sin(u * PI * 5.0 + 0.35);

  const topX = innerX * 0.78 + outDirX * 0.020;
  const topY = crestY - 0.014 * (1 - cos(phi));
  const topZ = crestZ + outDirZ * (0.050 + 0.012 * body.bp.build);

  // Draped silkily over deltoid cap & cascading softly down upper arm
  const rClear = armR + 0.038 + (0.122 * wingSpan * frontBias) * Math.pow(drop, 1.08) + flute;
  const targetX = -armR * 0.08 + outDirX * rClear;
  const targetZ = crestZ * (1 - drop * 0.45) + outDirZ * (rClear * 0.88);

  // Silky cascading flutter drape down ~48-62% of upper arm (matching flatlay!)
  const yEnd = -(0.26 + 0.48 * wingSpan * frontBias) * L - scallopDrop;
  const deltoidArch = (cap * 0.48 + 0.020) * sin(drop * PI * 0.82) * (1 - drop * 0.42);
  const y = topY + (yEnd - topY) * Math.pow(drop, 1.15) + deltoidArch;

  const blend = smooth(drop / 0.30);
  const x = topX + (targetX - topX) * blend;
  const z = topZ + (targetZ - topZ) * blend;

  return [x, y, z, u, vRow];
 }, false, false);

 if (material.vertexColors) {
  tones(g, (_, __, ___, idx) => {
   const i = idx % (cols + 1);
   const j = Math.floor(idx / (cols + 1));
   const u = i / cols;
   const vRow = j / rows;
   const fluteShade = 0.09 * sin(u * PI * 5.0 + 0.35) * (1 - vRow);
   const gatherAO = 0.10 * smooth((vRow - 0.82) / 0.18);
   const k = clamp(0.96 - gatherAO + fluteShade, 0.78, 1.0);
   return [k, k, k];
  });
 }

 const mesh = kit.mesh(upper, g, material);
 mesh.name = 'RightFlutterWingSleeve';
 return mesh;
}

// Sculpted shoulder bow + outer cascading long spotted ties (prominent loops, zero arm clipping!)
function buildShoulderWingBow(ctx, material) {
 const { body, kit, rig } = ctx;
 const sh = body.shoulderTop(-1, 0.26);
 const bowPos = [sh[0] - 0.028, sh[1] + 0.068, sh[2] + 0.022];

 // Prominent airy double-loop ribbon bow perched cleanly atop the right shoulder crest
 const bow = ctx.fit.buildRibbonBow(ctx, rig.chest, bowPos, [0.18, 0.14, 0.24], {
  name: 'ShoulderRibbonBow',
  material,
  scale: 1.32,
  tailLen: 0.001,
  thickness: 0.0085,
 });

 // Two long, graceful, outward-cascading spotted ties draping freely past the flutter sleeve
 const rightArm = rig.arms.find(a => a.s === -1);
 const tailParent = rightArm ? rightArm.upper : rig.chest;
 const armR = body.armRadius;
 const L = body.armReach;

 if (rightArm) {
  const localOriginX = body.shoulderX + bowPos[0];
  const localOriginY = bowPos[1] - body.shoulderY;
  const localOriginZ = bowPos[2];
  const tg = group(tailParent, 'ShoulderBowTails');

  const tailSpecs = [
   { zOff: 0.040, xOut: -(armR + 0.175), drop: 0.98 * L, sway: 0.026 },
   { zOff: -0.022, xOut: -(armR + 0.154), drop: 0.85 * L, sway: -0.022 },
  ];

  for (const t of tailSpecs) {
   const pts = [
    [localOriginX, localOriginY, localOriginZ],
    [localOriginX - 0.06, localOriginY + 0.012, localOriginZ + t.zOff * 0.5],
    [t.xOut * 0.86, 0.02, localOriginZ + t.zOff],
    [t.xOut, -t.drop * 0.36, localOriginZ + t.zOff + t.sway],
    [t.xOut - 0.016, -t.drop * 0.72, localOriginZ + t.zOff - t.sway * 0.6],
    [t.xOut + 0.010, -t.drop, localOriginZ + t.zOff + t.sway * 0.8],
   ];
   kit.tube(tg, material, pts, 0.0072, 22, 8);
  }
 }
 return bow;
}

// ---------------------------------------------------------------------------
// Wardrobe Item Module Export Contract
// ---------------------------------------------------------------------------
export default {
 id: 'monarch_butterfly_dress',
 title: "Missy's One-Shoulder Monarch Butterfly Mini Dress",
 slot: 'dress',
 subcultureEra: 'Y2K Fairycore / Pop Rave',
 materialSummary: 'Stretch satin one-shoulder mini dress · Flutter wing ruffle · Ruched drawstring hip · Spotted ties',
 fitProfile: {
  mode: 'cling',
  summary: 'Body-hugging asymmetric mini dress with smooth bust bridge, gathered left-hip ruching & Walk leg clearance',
 },
 showcaseBodies: ['curvy_hourglass', 'petite_slim', 'plus_soft'],
 undergarment: 'briefs',
 undergarmentColor: '#19161c',
 showcaseBackYaw: 152,

 zones: {
  primary: {
   label: 'Monarch Wing Body',
   defaultMaterial: 'stretch_satin',
   baseMaterial: 'cotton_jersey',
  },
  accent: {
   label: 'Flutter Wing Sleeve',
   defaultMaterial: 'stretch_satin',
   baseMaterial: 'cotton_jersey',
  },
  trim: {
   label: 'Spotted Ribbon Ties',
   defaultMaterial: 'satin_silk',
   baseMaterial: 'cotton_twill',
  },
 },

 anchors: {
  allOverWingArt: {
   zone: 'primary',
   type: 'pattern',
   uvBox: [0.22, 0.15, 0.78, 0.89],
   label: 'Monarch Wing Print',
  },
  hemBorder: {
   zone: 'primary',
   type: 'trim_guide',
   vRange: [0.0, 0.14],
   label: 'Scalloped Wing Margin',
  },
  ruchedSide: {
   zone: 'primary',
   type: 'stripes',
   uvBox: [0.69, 0.05, 0.81, 0.56],
   label: 'Ruched Hip Channel',
  },
  shoulderFlutter: {
   zone: 'accent',
   type: 'graphic',
   uvBox: [0.06, 0.08, 0.94, 0.92],
   label: 'Wing Flutter Ruffle',
  },
 },

 referencePaint: {
  colors: {
   primary: '#f79c16',
   accent: '#f79c16',
   trim: '#141216',
   veinBlack: '#131116',
   flameOrange: '#ef4714',
   monarchGold: '#f79c16',
   spotCream: '#fcf6ea',
  },
  materials: {
   primary: 'stretch_satin',
   accent: 'stretch_satin',
   trim: 'satin_silk',
  },
  paintZone(zoneName, c, w, h, paint) {
   if (zoneName === 'primary') return paintPrimaryMonarchDress(c, w, h, paint);
   if (zoneName === 'accent') return paintFlutterWingSleeve(c, w, h, paint);
   if (zoneName === 'trim') return paintSpottedRibbon(c, w, h, paint);
   return false;
  },
 },

 build(ctx) {
  const { body, kit, rig } = ctx;

  // High-res zone materials honoring both Base Cloth / Blueprint and Painted modes!
  const bodyMat = ctx.zoneMaterial('primary', {
   uvWidth: 1536,
   uvHeight: 1536,
   side: T.DoubleSide,
   wrapS: T.RepeatWrapping,
   wrapT: T.ClampToEdgeWrapping,
  });

  const flutterMat = ctx.zoneMaterial('accent', {
   uvWidth: 1024,
   uvHeight: 1024,
   side: T.DoubleSide,
   wrapS: T.ClampToEdgeWrapping,
   wrapT: T.ClampToEdgeWrapping,
  });

  const ribbonMat = ctx.zoneMaterial('trim', {
   uvWidth: 512,
   uvHeight: 512,
   vertexColors: false,
   wrapS: T.RepeatWrapping,
   wrapT: T.RepeatWrapping,
  });

  // 1) Continuous C1-Smooth Asymmetric One-Shoulder Mini Dress Shell
  //    Uses exact monotonic vFromY() above yLowHip (zero bust/chest poke-through!)
  //    and C1-smooth drape from yLowHip down to the scalloped mini hem (zero crotch pinch/hip shelf!)
  //    plus automatic Walk leg-clearance morphs via addSkirtLegMorphs + registerSkirtMesh!
  const ease = 0.026;
  const flareX = 0.056;
  const flareZ = 0.052;
  const yHip = body.yAt('lowHip');
  const yBottomBase = yHip - body.leg * 0.40;
  const hipZCenter = -0.024 - 0.028 * body.bp.hips;

  // Minimum outer thigh envelope to prevent any upper-thigh clipping on curvy/plus builds
  const minThighRx = body.thighSocket + body.thighRadius * 1.07 + ease + 0.018;
  const minThighRz = body.thighRadius * 1.15 + ease + 0.022;

  function sampleDressPoint(u, vRow) {
   const a = tau * (u - 0.5);
   const sa = sin(a);
   const ca = cos(a);

   const yTopLocal = body.yAt(vTopNeckline(u));
   const yBotLocal = yBottomBase + hemDeltaY(u, body.leg);
   const y = yBotLocal + (yTopLocal - yBotLocal) * vRow;

   let x, z;
   if (y >= yHip) {
    // Exact anatomical torso fit across bust, waist, belly & high hip (zero poke-through!)
    const vExact = vFromY(body, y);
    const pt = body.torsoPoint(u, vExact, {
     ease,
     mode: 'cling',
     bustBridge: 0.52,
     waistBridge: 0.14,
    });
    x = pt.x;
    z = pt.z;
   } else {
    // Smooth C1 drape below widest hip/glute contour down to scalloped mini hem (zero crotch pinch!)
    const hipPt = body.torsoPoint(u, body.v.lowHip, {
     ease,
     mode: 'cling',
     bustBridge: 0.52,
     waistBridge: 0.14,
    });
    const sDrop = clamp((yHip - y) / Math.max(0.08, yHip - yBotLocal));
    const flareT = smooth(sDrop);
    const clearT = smooth(sDrop / 0.45);

    // Ensure radial clearance cleanly exceeds outer thighs without ever stepping abruptly
    const targetMinX = sa * minThighRx;
    const targetMinZ = ca * minThighRz + hipZCenter;
    const baseX = Math.abs(targetMinX) > Math.abs(hipPt.x)
     ? hipPt.x + (targetMinX - hipPt.x) * clearT
     : hipPt.x;
    const baseZ = (ca >= 0 ? targetMinZ > hipPt.z : targetMinZ < hipPt.z)
     ? hipPt.z + (targetMinZ - hipPt.z) * clearT
     : hipPt.z;

    x = baseX + sa * (flareX * flareT);
    z = baseZ + ca * (flareZ * flareT);
   }

   // Sculpted 3D horizontal gathered ruching waves along the LEFT hip seam (u = 0.75, viewer's right!)
   const uDist = cdist(u, 0.75);
   const sideMask = Math.exp(-((uDist / 0.086) ** 2));
   const vertMask = smooth((vRow - 0.02) / 0.06) * smooth((0.58 - vRow) / 0.12);
   const rucheWave = 0.0155 * (0.5 + 0.5 * sin(vRow * tau * 14.5)) * sideMask * vertMask;
   const channelTuck = -0.0055 * Math.exp(-((uDist / 0.016) ** 2)) * vertMask;
   // Delicate satin hem flutter ripples matching the 9 butterfly-wing scallops
   const hemWave = 0.0075 * sin(u * tau * 9) * smooth((0.18 - vRow) / 0.18);
   const rMod = rucheWave + channelTuck + hemWave;

   x += sa * rMod;
   z += ca * rMod;
   return { x, y, z, u, vRow };
  }

  const cols = 96;
  const rows = 76;
  const dressGeo = grid(cols, rows, (u, vRow) => {
   const pt = sampleDressPoint(u, vRow);
   return [pt.x, pt.y, pt.z, u, vRow];
  }, false, true);

  if (bodyMat.vertexColors) {
   tones(dressGeo, (_, __, ___, idx) => {
    const j = Math.floor(idx / (cols + 1));
    const vRow = j / rows;
    const hemAO = 0.11 * smooth((0.08 - vRow) / 0.08);
    const k = clamp(1 - hemAO, 0.80, 1);
    return [k, k, k];
   });
  }

  ctx.fit.addSkirtLegMorphs(dressGeo, body.yAt('highHip'));
  const dressMesh = kit.mesh(rig.hips, dressGeo, bodyMat);
  dressMesh.name = 'MonarchDressShell';
  ctx.fit.registerSkirtMesh(rig, dressMesh);

  // 2) Wide Sculpted One-Shoulder Strap Panel bridging over the right shoulder crest (s = -1)
  const strapMesh = buildWideShoulderBridge(ctx, bodyMat);

  // 3) Sculpted Ruffled Butterfly-Wing Flutter Cap Sleeve on the right shoulder (s = -1)
  const flutterMesh = buildFlutterWingSleeve(ctx, flutterMat);

  // 4) Sculpted 3D Right Shoulder Ribbon Bow & Outer-Draping Long Spotted Ties (s = -1)
  const shoulderBow = buildShoulderWingBow(ctx, ribbonMat);

  // 5) Sculpted 3D Left-Hip Ruched Drawstring Bow & Long Dangling Tails (s = +1, viewer's right!)
  //    Anchored slightly forward of the hanging left hand (u = 0.715) so the bow loops read crisply!
  const hipAnchor = sampleDressPoint(0.715, 0.13);
  const hipBowPos = [hipAnchor.x + 0.018, hipAnchor.y + 0.016, hipAnchor.z + 0.026];
  const hipBow = ctx.fit.buildRibbonBow(ctx, rig.hips, hipBowPos, [0.06, PI * 0.34, -0.16], {
   name: 'LeftHipDrawstringBow',
   material: ribbonMat,
   scale: 1.28,
   tailLen: 0.44,
   thickness: 0.0082,
  });

  return {
   dressMesh,
   strapMesh,
   flutterMesh,
   shoulderBow,
   hipBow,
  };
 },
};
