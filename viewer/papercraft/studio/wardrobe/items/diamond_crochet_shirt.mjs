// Darren's 70s Granny-Square Diamond Crochet Shirt (`diamond_crochet_shirt`)
// Two-layer wardrobe item:
//   Layer 1 (Base Cloth): Sculpted 70s silhouette — jagged sawtooth diamond-point hem,
//     flared bell-cuff sleeves with jagged diamond-point cuffs, deep plunging V-neck
//     front opening, oversized 3D 70s pointed dagger collar, crochet placket cords,
//     and 3 center-front buttons. Adapts cleanly across contrasting body shapes.
//   Layer 2 (Reference Paint): Hand-crocheted openwork 45-degree diamond granny-square
//     lattice with alternating textured lime-emerald solid-stitch diamonds (ribbed &
//     popcorn bobble stitches) and transparent openwork cream floral-doily lace diamonds
//     letting the sculpted 3D skin peek naturally through the eyelets.

import * as T from '../../vendor/three.module.min.js';
import { clamp, sin, cos, PI, tau, group } from '../../mesh.mjs';
import { grid, smooth, tones } from '../../surface.mjs';
import { rng } from '../../design.mjs';
import { createMaterial, addSubtleFabricGrain } from '../materials.mjs';

// ---------------------------------------------------------------------------
// Shared geometric constants aligning 3D sawtooth hem/cuffs to the 45° lattice
// ---------------------------------------------------------------------------
const TORSO_N = 8;        // 8 diamonds around the torso circumference (4 front, 4 back)
const TORSO_M = 3.5;      // 3.5 vertical diamond rows from hem peak to neck base
const TORSO_V_MIN = 0.215; // lowest downward tip of the jagged sawtooth hem
const TORSO_V_MAX = 0.915; // top neckline reference v
const TORSO_HALF_D_V = (TORSO_V_MAX - TORSO_V_MIN) / (2 * TORSO_M); // 0.100 v-units peak-to-notch!

const SLEEVE_N = 4;       // 4 diamonds around each bell-cuff sleeve
const SLEEVE_M = 4.0;     // 4 vertical diamond rows from jagged cuff tip to shoulder cap

const V_NECK_START_T = 0.45; // top button / base of the deep plunging 70s V-neck

function sawtoothDist(gCoord) {
 const frac = ((gCoord % 1) + 1) % 1;
 return Math.min(frac, 1 - frac); // 0 at integer peaks, 0.5 at half-integer notches
}

function torsoHemV(uBody) {
 // Center front is uBody = 0.5 -> align integer gx = 0 right at center front!
 const uFromFront = ((uBody - 0.5) % 1 + 1) % 1;
 const dist = sawtoothDist(uFromFront * TORSO_N);
 // Peaks (dist=0) dip down to TORSO_V_MIN; notches (dist=0.5) rise to TORSO_V_MIN + TORSO_HALF_D_V
 return TORSO_V_MIN + (dist * 2) * TORSO_HALF_D_V;
}

function torsoNeckV(uBody) {
 const a = tau * (uBody - 0.5);
 const front = Math.max(0, cos(a));
 const back = Math.max(0, -cos(a));
 const side = Math.abs(sin(a));
 // Clean shoulder seating + natural neck base ready for the 3D 70s dagger collar
 return 0.902 + 0.014 * back - 0.012 * (side ** 2) - 0.008 * (front ** 1.5);
}

function frontOpeningGap(t) {
 if (t <= V_NECK_START_T) return 0.0025;
 const s = clamp((t - V_NECK_START_T) / (1 - V_NECK_START_T));
 // Crisp 70s plunging V opening gracefully up to collarbone/dagger collar base
 return 0.0025 + 0.092 * Math.pow(s, 1.06);
}

function torsoEase(uBody, t, v) {
 // Generous waist/hip clearance so jagged hem peaks float cleanly outside mid-rise pants!
 const lowerClear = 0.018 * smooth((0.44 - v) / 0.18);
 const bustEase = 0.005 * smooth((v - 0.52) / 0.18) * smooth((0.86 - v) / 0.12);
 return 0.036 + lowerClear + bustEase;
}

// ---------------------------------------------------------------------------
// High-Craft Procedural Hand-Crocheted Openwork Diamond Granny-Square Painter
// ---------------------------------------------------------------------------
function drawYarnStroke(c, x0, y0, x1, y1, width, mainCol, hiCol, shCol, knots = 6) {
 // Subtle shadow under-strand
 c.save();
 c.lineCap = 'round';
 c.strokeStyle = shCol;
 c.lineWidth = width * 1.18;
 c.beginPath();
 c.moveTo(x0, y0 + width * 0.14);
 c.lineTo(x1, y1 + width * 0.14);
 c.stroke();

 // Main yarn body
 c.strokeStyle = mainCol;
 c.lineWidth = width;
 c.beginPath();
 c.moveTo(x0, y0);
 c.lineTo(x1, y1);
 c.stroke();

 // Braided chain-stitch yarn puffs along the strand
 const dx = x1 - x0;
 const dy = y1 - y0;
 const len = Math.hypot(dx, dy);
 if (len > 1 && knots > 0) {
  const nx = -dy / len;
  const ny = dx / len;
  for (let k = 0; k <= knots; k++) {
   const t = k / knots;
   const px = x0 + dx * t;
   const py = y0 + dy * t;
   c.fillStyle = k % 2 === 0 ? hiCol : mainCol;
   c.beginPath();
   c.arc(px + nx * width * 0.12, py + ny * width * 0.12, width * 0.42, 0, tau);
   c.fill();
  }
 }
 c.restore();
}

function drawGreenSolidDiamond(c, cx, cy, rx, ry, iCell, jCell, palette, rand) {
 const { greenMain, greenLight, greenDark, greenDeep, creamMain, creamShadow, creamHi } = palette;
 const inset = 0.87;
 const irx = rx * inset;
 const iry = ry * inset;

 c.save();
 // Clip to the inner green diamond polygon
 c.beginPath();
 c.moveTo(cx, cy - iry);
 c.lineTo(cx + irx, cy);
 c.lineTo(cx, cy + iry);
 c.lineTo(cx - irx, cy);
 c.closePath();
 c.fillStyle = greenMain;
 c.fill();
 c.clip();

 // Subtle handcrafted tonal gradient across the yarn square
 const grad = c.createLinearGradient(cx - irx, cy - iry, cx + irx, cy + iry);
 grad.addColorStop(0.0, greenLight);
 grad.addColorStop(0.45, greenMain);
 grad.addColorStop(1.0, greenDark);
 c.globalAlpha = 0.48;
 c.fillStyle = grad;
 c.fillRect(cx - irx, cy - iry, irx * 2, iry * 2);
 c.globalAlpha = 1.0;

 // Match the reference shirt's two alternating emerald stitch patterns:
 //   Pattern 0: Diagonal ribbed double-crochet rows
 //   Pattern 1: Chunky 3D popcorn / bobble waffle-knit dots
 const stitchKind = Math.abs(iCell * 3 + jCell * 5) % 2;

 // Helper mapping local diamond coords (uL, vL) in [-1, 1] x [-1, 1] -> canvas (x, y)
 // uL goes along bottom-left -> top-right edge; vL goes along top-left -> bottom-right edge
 const toXY = (uL, vL) => [
  cx + (uL + vL) * 0.5 * irx,
  cy + (vL - uL) * 0.5 * iry,
 ];

 const scale = Math.min(rx, ry);

 if (stitchKind === 0) {
  // Diagonal ribbed double-crochet ridges with V-stitch notches!
  const flipDir = Math.abs(iCell + jCell * 2) % 2 === 0;
  const rows = 8;
  const cols = 10;
  for (let r = 0; r < rows; r++) {
   const f = -0.88 + (1.76 * (r + 0.5)) / rows;
   const pA = flipDir ? toXY(-1.05, f) : toXY(f, -1.05);
   const pB = flipDir ? toXY(1.05, f) : toXY(f, 1.05);

   // Deep shadow groove between crochet rows
   c.strokeStyle = greenDeep;
   c.lineWidth = Math.max(1.5, scale * 0.055);
   c.beginPath();
   c.moveTo(pA[0], pA[1] + scale * 0.022);
   c.lineTo(pB[0], pB[1] + scale * 0.022);
   c.stroke();

   // Raised ribbed ridge body
   c.strokeStyle = r % 2 === 0 ? greenMain : greenLight;
   c.lineWidth = Math.max(1.6, scale * 0.072);
   c.beginPath();
   c.moveTo(pA[0], pA[1]);
   c.lineTo(pB[0], pB[1]);
   c.stroke();

   // Tiny cross-stitch yarn loops along each rib
   for (let k = 0; k < cols; k++) {
    const g = -0.88 + (1.76 * (k + 0.5)) / cols;
    const pt = flipDir ? toXY(g, f) : toXY(f, g);
    c.fillStyle = (r + k) % 2 === 0 ? greenLight : greenDark;
    c.globalAlpha = 0.65;
    c.beginPath();
    c.ellipse(pt[0], pt[1], scale * 0.042, scale * 0.026, flipDir ? -0.78 : 0.78, 0, tau);
    c.fill();
   }
  }
  c.globalAlpha = 1.0;
 } else {
  // Chunky crochet bobble / popcorn waffle-knit grid!
  const gridN = 5;
  // Subtle woven dark green under-mesh lines
  c.strokeStyle = greenDeep;
  c.lineWidth = Math.max(1.4, scale * 0.042);
  for (let k = 0; k <= gridN; k++) {
   const f = -0.92 + (1.84 * k) / gridN;
   const a1 = toXY(-1.02, f), b1 = toXY(1.02, f);
   const a2 = toXY(f, -1.02), b2 = toXY(f, 1.02);
   c.beginPath();
   c.moveTo(a1[0], a1[1]); c.lineTo(b1[0], b1[1]);
   c.moveTo(a2[0], a2[1]); c.lineTo(b2[0], b2[1]);
   c.stroke();
  }
  // Plump raised bobble stitches in each grid pocket
  for (let r = 0; r < gridN; r++) {
   for (let k = 0; k < gridN; k++) {
    const uL = -0.82 + (1.64 * (r + 0.5)) / gridN;
    const vL = -0.82 + (1.64 * (k + 0.5)) / gridN;
    const [bx, by] = toXY(uL, vL);
    const br = scale * 0.095;
    // Shadow base
    c.fillStyle = greenDeep;
    c.beginPath();
    c.arc(bx + br * 0.14, by + br * 0.22, br * 1.02, 0, tau);
    c.fill();
    // Mid bobble yarn
    c.fillStyle = greenMain;
    c.beginPath();
    c.arc(bx, by, br * 0.94, 0, tau);
    c.fill();
    // Sunlit lime yarn loop crest
    c.fillStyle = greenLight;
    c.beginPath();
    c.arc(bx - br * 0.22, by - br * 0.24, br * 0.52, 0, tau);
    c.fill();
   }
  }
 }

 // Delicate inner dark-emerald crochet border stitch right inside the cream join
 c.strokeStyle = greenDark;
 c.lineWidth = Math.max(2, scale * 0.065);
 c.beginPath();
 c.moveTo(cx, cy - iry * 0.95);
 c.lineTo(cx + irx * 0.95, cy);
 c.lineTo(cx, cy + iry * 0.95);
 c.lineTo(cx - irx * 0.95, cy);
 c.closePath();
 c.stroke();

 // Micro yarn fiber speckles for warm tactile softness
 c.globalAlpha = 0.16;
 for (let s = 0; s < 36; s++) {
  const uL = (rand() - 0.5) * 1.85;
  const vL = (rand() - 0.5) * 1.85;
  const [sx, sy] = toXY(uL, vL);
  c.fillStyle = rand() < 0.5 ? '#c6ff9c' : '#0f501c';
  c.fillRect(sx, sy, 2, 2);
 }
 c.restore();

 // Outer cream granny-square join border framing the green diamond!
 const edgeW = Math.max(4.0, scale * 0.112);
 const corners = [
  [cx, cy - ry],
  [cx + rx, cy],
  [cx, cy + ry],
  [cx - rx, cy],
 ];
 for (let e = 0; e < 4; e++) {
  const a = corners[e];
  const b = corners[(e + 1) % 4];
  drawYarnStroke(c, a[0], a[1], b[0], b[1], edgeW, creamMain, creamHi, creamShadow, 9);
 }
}

function drawCreamFloralDoilyDiamond(c, cx, cy, rx, ry, palette, opts = {}) {
 const { denseCollar = false } = opts;
 const { creamMain, creamShadow, creamDeep, creamHi } = palette;
 const scale = Math.min(rx, ry);
 const corners = [
  [cx, cy - ry],      // top
  [cx + rx, cy],      // right
  [cx, cy + ry],      // bottom
  [cx - rx, cy],      // left
 ];
 const mids = [
  [cx + rx * 0.5, cy - ry * 0.5],
  [cx + rx * 0.5, cy + ry * 0.5],
  [cx - rx * 0.5, cy + ry * 0.5],
  [cx - rx * 0.5, cy - ry * 0.5],
 ];

 // NOTE: Background stays TRANSPARENT (alpha = 0) so the character's 3D skin peeks
 // naturally through the openwork lace mesh between the flower & radiating spokes!

 // 1) Radiating openwork crochet yarn chains from center to all 4 corners + 4 edge midpoints
 const spokeW = Math.max(2.8, scale * (denseCollar ? 0.088 : 0.070));
 for (const pt of corners) {
  drawYarnStroke(c, cx, cy, pt[0], pt[1], spokeW, creamMain, creamHi, creamShadow, 7);
 }
 for (const pt of mids) {
  drawYarnStroke(c, cx, cy, pt[0], pt[1], spokeW * 0.90, creamMain, creamHi, creamShadow, 5);
 }

 // 2) Delicate lacy crochet garland arches bridging between adjacent spokes (outer lace ring!)
 c.save();
 c.lineCap = 'round';
 const ringPts = [];
 for (let k = 0; k < 8; k++) {
  const isCorner = k % 2 === 0;
  const target = isCorner ? corners[k >> 1] : mids[k >> 1];
  const frac = isCorner ? 0.58 : 0.72;
  ringPts.push([cx + (target[0] - cx) * frac, cy + (target[1] - cy) * frac]);
 }
 const archMul = denseCollar ? 1.28 : 1.0;
 for (const [col, lw] of [[creamShadow, scale * 0.072 * archMul], [creamMain, scale * 0.058 * archMul], [creamHi, scale * 0.025 * archMul]]) {
  c.strokeStyle = col;
  c.lineWidth = Math.max(1.6, lw);
  for (let k = 0; k < 8; k++) {
   const p0 = ringPts[k];
   const p1 = ringPts[(k + 1) % 8];
   // Arch curves slightly inward toward the flower for classic crocheted scalloped mesh!
   const mx = (p0[0] + p1[0]) * 0.5;
   const my = (p0[1] + p1[1]) * 0.5;
   const qx = mx + (cx - mx) * 0.24;
   const qy = my + (cy - my) * 0.24;
   c.beginPath();
   c.moveTo(p0[0], p0[1]);
   c.quadraticCurveTo(qx, qy, p1[0], p1[1]);
   c.stroke();
  }
 }
 // Little crocheted corner-eyelet loops nestled inside each of the 4 diamond tips!
 for (const pt of corners) {
  const lx = cx + (pt[0] - cx) * 0.74;
  const ly = cy + (pt[1] - cy) * 0.74;
  c.strokeStyle = creamMain;
  c.lineWidth = Math.max(2.2, scale * (denseCollar ? 0.068 : 0.054));
  c.beginPath();
  c.arc(lx, ly, scale * 0.088, 0, tau);
  c.stroke();
 }
 c.restore();

 // 3) Central 8-Petal Crocheted Flower Medallion!
 c.save();
 const pMul = denseCollar ? 1.14 : 1.0;
 const petalOrbitX = rx * 0.255 * pMul;
 const petalOrbitY = ry * 0.255 * pMul;
 const petalLen = scale * 0.218 * pMul;
 const petalWid = scale * 0.135 * pMul;

 for (let p = 0; p < 8; p++) {
  const ang = (tau * p) / 8 + PI / 8;
  const px = cx + Math.cos(ang) * petalOrbitX;
  const py = cy + Math.sin(ang) * petalOrbitY;

  c.save();
  c.translate(px, py);
  c.rotate(ang);

  // Petal shadow rim
  c.fillStyle = creamShadow;
  c.beginPath();
  c.ellipse(0, scale * 0.012, petalLen * 1.04, petalWid * 1.04, 0, 0, tau);
  c.fill();

  // Plump cream crocheted petal body
  c.fillStyle = creamMain;
  c.beginPath();
  c.ellipse(0, 0, petalLen, petalWid, 0, 0, tau);
  c.fill();

  // Raised treble-crochet stitch ribs inside each petal
  c.strokeStyle = creamDeep;
  c.lineWidth = Math.max(1.2, scale * 0.022);
  c.beginPath();
  c.moveTo(-petalLen * 0.55, 0);
  c.lineTo(petalLen * 0.65, 0);
  c.moveTo(-petalLen * 0.42, -petalWid * 0.42);
  c.lineTo(petalLen * 0.48, -petalWid * 0.34);
  c.moveTo(-petalLen * 0.42, petalWid * 0.42);
  c.lineTo(petalLen * 0.48, petalWid * 0.34);
  c.stroke();

  // Bright ivory scalloped outer edge highlight
  c.strokeStyle = creamHi;
  c.lineWidth = Math.max(1.4, scale * 0.028);
  c.beginPath();
  c.arc(0, 0, petalWid * 0.85, -PI * 0.45, PI * 0.45);
  c.stroke();

  c.restore();
 }

 // Center flower ring + authentic crocheted pinhole eyelet right in the middle!
 const centerR = scale * 0.145 * pMul;
 c.fillStyle = creamShadow;
 c.beginPath();
 c.arc(cx, cy + scale * 0.01, centerR * 1.12, 0, tau);
 c.fill();

 c.fillStyle = creamMain;
 c.beginPath();
 c.arc(cx, cy, centerR, 0, tau);
 c.fill();

 // Dainty bead ring around center eyelet
 for (let b = 0; b < 8; b++) {
  const a = (tau * b) / 8;
  c.fillStyle = creamHi;
  c.beginPath();
  c.arc(cx + Math.cos(a) * centerR * 0.72, cy + Math.sin(a) * centerR * 0.72, scale * 0.028, 0, tau);
  c.fill();
 }

 // Punch real transparent center eyelet pinhole!
 c.globalCompositeOperation = 'destination-out';
 c.fillStyle = '#000000';
 c.beginPath();
 c.arc(cx, cy, scale * (denseCollar ? 0.044 : 0.056), 0, tau);
 c.fill();
 c.restore();

 // 4) Outer Cream Granny-Square Border Frame + Scalloped Inner Picots
 const edgeW = Math.max(4.2, scale * (denseCollar ? 0.135 : 0.118));
 for (let e = 0; e < 4; e++) {
  const a = corners[e];
  const b = corners[(e + 1) % 4];
  drawYarnStroke(c, a[0], a[1], b[0], b[1], edgeW, creamMain, creamHi, creamShadow, 10);

  // Tiny picot loops along the inside edge of the cream diamond border
  const dx = b[0] - a[0];
  const dy = b[1] - a[1];
  const inX = (cx - (a[0] + b[0]) * 0.5);
  const inY = (cy - (a[1] + b[1]) * 0.5);
  const inLen = Math.hypot(inX, inY) || 1;
  const nx = inX / inLen;
  const ny = inY / inLen;
  c.fillStyle = creamMain;
  for (let p = 1; p <= 5; p++) {
   const t = p / 6;
   const px = a[0] + dx * t + nx * edgeW * 0.58;
   const py = a[1] + dy * t + ny * edgeW * 0.58;
   c.beginPath();
   c.arc(px, py, Math.max(2.0, scale * 0.038), 0, tau);
   c.fill();
  }
 }
}

function paintDiamondCrochetField(c, w, h, N, M, paint, seed = 42, opts = {}) {
 const { solidBorderBottom = false, solidEdges = false, denseCollar = false } = opts;
 const rand = rng(seed);

 const palette = {
  greenMain:   paint.colors?.greenMain   || '#38b54a',
  greenLight:  paint.colors?.greenLight  || '#5cd662',
  greenDark:   paint.colors?.greenDark   || '#238e38',
  greenDeep:   paint.colors?.greenDeep   || '#176627',
  creamMain:   paint.colors?.creamMain   || '#f3ebd5',
  creamHi:     paint.colors?.creamHi     || '#fcf8ec',
  creamShadow: paint.colors?.creamShadow || '#d6c7a8',
  creamDeep:   paint.colors?.creamDeep   || '#bcae8e',
 };

 // Start completely transparent so openwork lace cutouts show real 3D skin underneath!
 c.clearRect(0, 0, w, h);

 const rx = (0.5 / N) * w;
 const ry = (0.5 / M) * h;

 // Enumerate all 45° diamond cells (i, j) whose bounds overlap gx in [-0.6, N+0.6], gy in [-0.6, M+0.6].
 const iMin = Math.floor(-1.5);
 const iMax = Math.ceil(N + M + 1.5);
 const jMin = Math.floor(-M - 1.5);
 const jMax = Math.ceil(N + 1.5);

 // Pass 1: Draw openwork cream floral doily diamonds FIRST (so green frames join seamlessly over edges)
 for (let i = iMin; i <= iMax; i++) {
  for (let j = jMin; j <= jMax; j++) {
   if (((i + j) & 1) !== 0) continue; // Even = Cream Floral Doily
   const gxC = (i + j) * 0.5;
   const gyC = (i - j + 1) * 0.5;
   if (gxC < -0.6 || gxC > N + 0.6 || gyC < -0.6 || gyC > M + 0.6) continue;
   const cx = (gxC / N) * w;
   const cy = (1 - gyC / M) * h;
   drawCreamFloralDoilyDiamond(c, cx, cy, rx, ry, palette, { denseCollar });
  }
 }

 // Pass 2: Draw solid-stitch lime-emerald crochet diamonds
 for (let i = iMin; i <= iMax; i++) {
  for (let j = jMin; j <= jMax; j++) {
   if (((i + j) & 1) === 0) continue; // Odd = Lime-Emerald Solid Stitch
   const gxC = (i + j) * 0.5;
   const gyC = (i - j + 1) * 0.5;
   if (gxC < -0.6 || gxC > N + 0.6 || gyC < -0.6 || gyC > M + 0.6) continue;
   const cx = (gxC / N) * w;
   const cy = (1 - gyC / M) * h;
   drawGreenSolidDiamond(c, cx, cy, rx, ry, i, j, palette, rand);
  }
 }

 // Crisp scalloped cream crochet border along the outer collar rim & front dagger edges!
 if (solidBorderBottom) {
  const bw = Math.max(14, h * 0.068);
  drawYarnStroke(c, 0, h - bw * 0.42, w, h - bw * 0.42, bw, palette.creamMain, palette.creamHi, palette.creamShadow, 54);
  // Subtle emerald picot trim accent line inside the cream border so the collar silhouette pops cleanly!
  c.strokeStyle = palette.greenMain;
  c.lineWidth = Math.max(4, h * 0.018);
  c.beginPath();
  c.moveTo(0, h - bw * 0.96);
  c.lineTo(w, h - bw * 0.96);
  c.stroke();
 }
 if (solidEdges) {
  const ew = Math.max(14, w * 0.022);
  drawYarnStroke(c, ew * 0.45, 0, ew * 0.45, h, ew, palette.creamMain, palette.creamHi, palette.creamShadow, 26);
  drawYarnStroke(c, w - ew * 0.45, 0, w - ew * 0.45, h, ew, palette.creamMain, palette.creamHi, palette.creamShadow, 26);
 }

 // Very subtle cloth yarn micro-grain ONLY onto opaque pixels (preserves alpha cutouts!)
 c.save();
 c.globalCompositeOperation = 'source-atop';
 addSubtleFabricGrain(c, w, h, 0.055, seed + 17);
 c.restore();
}

// ---------------------------------------------------------------------------
// Sculpted 3D Oversized 70s Pointed Dagger Collar + Raised Scalloped Rim
// ---------------------------------------------------------------------------
function buildDaggerCollar(ctx, material, rimMat) {
 const { body, kit, rig } = ctx;
 const cols = 88;
 const rows = 20;
 const gapNeck = frontOpeningGap(1.0); // ~0.0945

 // Helper computing any point (uRaw, s) on the oversized 70s pointed dagger collar:
 //   uRaw in [0, 1]: 0 = left front lapel edge, 0.5 = center back neck, 1 = right front lapel edge
 //   s in [0, 1]:    0 = outer pointed collar edge (bottom), 1 = inner neck seam (top)
 function collarSample(uRaw, s) {
  const uUnwrapped = 0.5 + gapNeck + uRaw * (1 - 2 * gapNeck);
  const uBodyBase = uUnwrapped % 1.0;

  const frontSide = uRaw < 0.5 ? 1 : -1; // +1 = character's left (+X), -1 = character's right (-X)
  // Wide sweeping 70s dagger lapels! Peak sharply toward uRaw = 0 and uRaw = 1, staying broad across front!
  const dEdge = Math.min(uRaw, 1 - uRaw); // 0 at front lapel edges, 0.5 at center back
  const lapelEnvelope = smooth((0.28 - dEdge) / 0.28);
  const daggerTip = Math.pow(smooth((0.22 - dEdge) / 0.22), 1.15);

  // Folded blade progression: tBlade = 0 at neck seam (s=1), tBlade = 1 at outer pointed dagger tip (s=0)
  const tBlade = 1 - s;

  // Structured standing collar roll rising around the neck (0 -> 0.24), then folding dramatically over chest!
  const standArch = Math.sin(clamp(tBlade / 0.26) * PI);
  const foldT = smooth((tBlade - 0.14) / 0.86);

  // Dramatic 70s dagger length: back depth ~0.115 v-units, front dagger tips plunging ~0.255 v-units!
  const dropV = (0.112 + 0.025 * lapelEnvelope + 0.155 * daggerTip) * foldT;
  const vNeckBase = torsoNeckV(uBodyBase);
  const standRiseV = (0.048 - 0.018 * daggerTip) * standArch;
  const vNow = clamp(vNeckBase + standRiseV - dropV, 0.54, 0.972);

  // Winged outward splay of the oversized 70s dagger tips across collarbone & upper chest!
  const splayU = frontSide * (0.072 * daggerTip + 0.018 * lapelEnvelope) * Math.pow(foldT, 1.15);
  const uBlade = (uUnwrapped + splayU) % 1.0;

  // Lift cleanly proud of the crochet shirt so the collar reads with unmistakable 3D depth & crisp shadow!
  const baseShirtEase = torsoEase(uBlade, 0.85, vNow);
  const rollLift = 0.024 * standArch + 0.024 * foldT + 0.018 * daggerTip * Math.pow(foldT, 1.5);
  const pt = body.torsoPoint(uBlade, vNow, {
   ease: baseShirtEase + rollLift,
   mode: 'drape',
   bustBridge: 0.62,
   waistBridge: 0.35,
  });

  // Sculpted forward projection & subtle retro point kick at the 70s dagger tips
  const tipLiftY = 0.010 * standArch - 0.008 * daggerTip * foldT;
  const tipForwardZ = (0.042 * daggerTip + 0.010 * lapelEnvelope) * Math.pow(foldT, 1.35);

  return [pt.x, pt.y + tipLiftY, pt.z + tipForwardZ, uRaw, s];
 }

 const g = grid(cols, rows, collarSample, false, false);

 if (material.vertexColors) {
  tones(g, (_, __, ___, idx) => {
   const j = Math.floor(idx / (cols + 1));
   const s = j / rows; // 0 = outer edge, 1 = neck seam
   const seamAO = 0.16 * smooth((s - 0.82) / 0.18);
   const foldHi = 0.04 * smooth((0.35 - Math.abs(s - 0.65)) / 0.35);
   const k = clamp(1.0 - seamAO + foldHi, 0.80, 1.03);
   return [k, k, k];
  });
 }

 const collarGroup = group(rig.chest, 'DaggerCollar70sGroup');
 const mesh = kit.mesh(collarGroup, g, material);
 mesh.name = 'DaggerCollar70s';

 // Crisp sculpted cream crochet piping around the entire outer edge + both front dagger lapel edges!
 // Makes the oversized 70s pointed dagger collar silhouette unmistakable in BOTH Base Cloth & Painted modes!
 const outerRimPts = [];
 for (let i = 0; i <= 48; i++) {
  const p = collarSample(i / 48, 0.0);
  outerRimPts.push([p[0], p[1], p[2]]);
 }
 kit.tube(collarGroup, rimMat, outerRimPts, 0.0095, 56, 8).name = 'DaggerCollarOuterPiping';

 for (const edgeU of [0.0, 1.0]) {
  const frontEdgePts = [];
  for (let j = 0; j <= 14; j++) {
   const p = collarSample(edgeU, j / 14);
   frontEdgePts.push([p[0], p[1], p[2]]);
  }
  kit.tube(collarGroup, rimMat, frontEdgePts, 0.009, 18, 8).name = edgeU === 0 ? 'DaggerLapelEdgeL' : 'DaggerLapelEdgeR';
 }

 return collarGroup;
}

// ---------------------------------------------------------------------------
// Wardrobe Item Module Export
// ---------------------------------------------------------------------------
export default {
 id: 'diamond_crochet_shirt',
 title: "Darren's 70s Granny-Square Diamond Crochet Shirt",
 slot: 'top',
 subcultureEra: '70s Revival · Hand-Crochet',
 materialSummary: 'Openwork Cream Floral-Doily & Lime-Emerald Granny-Square Crochet · 70s Dagger Collar',
 fitProfile: {
  mode: 'drape',
  ease: 0.028,
  waistBridge: 0.35,
  bustBridge: 0.62,
  summary: 'Relaxed 70s drape with deep V plunge, sawtooth diamond hem & flared jagged bell cuffs',
 },
 showcaseBodies: ['tall_lanky', 'curvy_hourglass', 'broad_athletic'],
 companionRise: 'mid',
 undergarment: 'briefs',

 zones: {
  primary: {
   label: 'Torso Crochet Shell',
   defaultMaterial: 'crochet_openwork',
   baseMaterial: 'cotton_jersey',
  },
  sleeves: {
   label: 'Flared Bell-Cuff Sleeves',
   defaultMaterial: 'crochet_openwork',
   baseMaterial: 'cotton_jersey',
  },
  trim: {
   label: '70s Pointed Dagger Collar & Placket',
   defaultMaterial: 'crochet_openwork',
   baseMaterial: 'cotton_jersey',
  },
  hardware: {
   label: 'Emerald Placket Buttons',
   defaultMaterial: 'hardware_plastic',
   baseMaterial: 'hardware_metal',
  },
 },

 anchors: {
  diamondMotif: {
   zone: 'primary',
   type: 'pattern',
   label: 'Diamond Motif',
   uvBox: [0.02, 0.24, 0.26, 0.82],
  },
  diamondMotifRight: {
   zone: 'primary',
   type: 'pattern',
   label: 'Granny Lace',
   uvBox: [0.74, 0.24, 0.98, 0.82],
  },
  jaggedHemBorder: {
   zone: 'primary',
   type: 'trim_guide',
   label: 'Sawtooth Point Hem',
   vRange: [0.00, 0.18],
  },
  sleeveMotif: {
   zone: 'sleeves',
   type: 'pattern',
   label: 'Bell-Cuff Lace',
   uvBox: [0.22, 0.12, 0.78, 0.82],
  },
  collarAccent: {
   zone: 'trim',
   type: 'trim_guide',
   label: '70s Dagger Collar',
   uvBox: [0.02, 0.08, 0.24, 0.88],
  },
 },

 referencePaint: {
  colors: {
   primary:     '#f3ebd5',
   sleeves:     '#f3ebd5',
   trim:        '#f3ebd5',
   hardware:    '#29bd47',
   greenMain:   '#38b54a',
   greenLight:  '#58d460',
   greenDark:   '#228d37',
   greenDeep:   '#166526',
   creamMain:   '#f3ebd5',
   creamHi:     '#fcf8ec',
   creamShadow: '#d8c9aa',
   creamDeep:   '#beae8e',
  },
  materials: {
   primary:  'crochet_openwork',
   sleeves:  'crochet_openwork',
   trim:     'crochet_openwork',
   hardware: 'hardware_plastic',
  },
  paintZone(zoneName, c, w, h, paint) {
   if (zoneName === 'primary') {
    paintDiamondCrochetField(c, w, h, TORSO_N, TORSO_M, paint, 71);
    return true;
   }
   if (zoneName === 'sleeves') {
    paintDiamondCrochetField(c, w, h, SLEEVE_N, SLEEVE_M, paint, 137);
    return true;
   }
   if (zoneName === 'trim') {
    // 70s Dagger Collar: matching bold diamond scale + slightly fuller cream doily petals + crisp scalloped rim!
    paintDiamondCrochetField(c, w, h, 5, 1.15, paint, 211, {
     solidBorderBottom: true,
     solidEdges: true,
     denseCollar: true,
    });
    return true;
   }
   return false;
  },
 },

 build(ctx) {
  const { body, fit, rig, kit, renderMode, zoneMaterial } = ctx;
  const isBase = renderMode === 'base' || renderMode === 'blueprint';

  // Zone materials (high-res 1536x1536 for crisp crochet stitches & lacy openwork eyelets!)
  const torsoMat = zoneMaterial('primary', {
   uvWidth: 1536,
   uvHeight: 1536,
   wrapS: T.RepeatWrapping,
   wrapT: T.ClampToEdgeWrapping,
   side: T.DoubleSide,
  });
  const sleeveMat = zoneMaterial('sleeves', {
   uvWidth: 1024,
   uvHeight: 1024,
   wrapS: T.RepeatWrapping,
   wrapT: T.ClampToEdgeWrapping,
   side: T.DoubleSide,
  });
  const collarMat = zoneMaterial('trim', {
   uvWidth: 1536,
   uvHeight: 512,
   wrapS: T.ClampToEdgeWrapping,
   wrapT: T.ClampToEdgeWrapping,
   side: T.DoubleSide,
  });
  const buttonMat = zoneMaterial('hardware', {
   uvWidth: 256,
   uvHeight: 256,
   vertexColors: false,
  });

  // Solid crocheted yarn cord material for V-neck placket edging & button loops
  const cordMat = createMaterial(isBase ? 'cotton_jersey' : 'knit_wool', {
   color: isBase ? '#d4cab9' : '#f1e7cf',
   vertexColors: true,
  });
  const buttonRimMat = createMaterial(isBase ? 'hardware_metal' : 'hardware_plastic', {
   color: isBase ? '#9a9288' : '#18782d',
   vertexColors: false,
  });

  // -------------------------------------------------------------------------
  // 1) Torso Shell: Jagged Sawtooth Diamond-Point Hem + Deep Plunging V-Neck
  // -------------------------------------------------------------------------
  const torsoCols = 96; // 8 diamonds * 12 cols -> vertices hit every sawtooth peak & notch!
  const torsoRows = 48;
  const torso = fit.buildTorsoShell(ctx, {
   name: 'CrochetTorso',
   material: torsoMat,
   cols: torsoCols,
   rows: torsoRows,
   vBottom: torsoHemV,
   vTop: torsoNeckV,
   openFront: frontOpeningGap,
   ease: torsoEase,
   mode: 'drape',
   bustBridge: 0.62,
   waistBridge: 0.35,
   hipFlare: 0.016,
   flareStartV: 0.44,
   thickness: 0, // Single double-sided openwork lace shell (zero offset inner ghosting!)
   aoStrength: 0.12,
  });

  // Remap torso UVs to undistorted physical (uFromFront, vNorm) so every 45° diamond is
  // razor-sharp and every physical 3D jagged hem triangle matches an intact cream doily diamond!
  if (!isBase) {
   const uvAttr = torso.mesh.geometry.attributes.uv;
   const stride = torsoCols + 1;
   for (let j = 0; j <= torsoRows; j++) {
    const t = j / torsoRows;
    const gap = frontOpeningGap(t);
    for (let i = 0; i <= torsoCols; i++) {
     const uRaw = i / torsoCols;
     const uFromFront = gap + uRaw * (1 - 2 * gap); // continuous [gap .. 1-gap], 0/1 = center front, 0.5 = back
     const uBody = (0.5 + uFromFront) % 1.0;
     const vb = torsoHemV(uBody);
     const vt = torsoNeckV(uBody);
     const v = vb + (vt - vb) * t;
     const vNorm = clamp((v - TORSO_V_MIN) / (TORSO_V_MAX - TORSO_V_MIN), 0.001, 0.999);
     uvAttr.setXY(j * stride + i, uFromFront, vNorm);
    }
   }
   uvAttr.needsUpdate = true;
  }

  // -------------------------------------------------------------------------
  // 2) Sculpted Crocheted V-Neck & Center-Front Placket Edge Cords
  // -------------------------------------------------------------------------
  const trimGroup = group(rig.chest, 'CrochetPlacketAndButtons');
  for (const side of [-1, 1]) {
   fit.buildTorsoStrip(ctx, {
    parent: trimGroup,
    name: side > 0 ? 'PlacketCordLeft' : 'PlacketCordRight',
    material: cordMat,
    width: 0.019,
    lift: 0.009,
    steps: 32,
    samplePoint: t => {
     const gap = frontOpeningGap(t);
     const uBody = (0.5 + side * gap + 1) % 1;
     return torso.sample(uBody, t, 0.004);
    },
   });
  }

  // -------------------------------------------------------------------------
  // 3) Three Bright Emerald-Green Buttons on Lower Front Placket
  // -------------------------------------------------------------------------
  const buttonTs = [0.44, 0.34, 0.24]; // closely spaced right below plunging V-neck, freeing bottom diamond peak!
  for (let b = 0; b < buttonTs.length; b++) {
   const bt = buttonTs[b];
   const pt = torso.sample(0.5, bt, 0.011);
   fit.buildButton(ctx, [pt.x, pt.y, pt.z], [pt.nx, 0.04, pt.nz], {
    parent: trimGroup,
    name: `EmeraldButton_${b + 1}`,
    material: buttonMat,
    rimMaterial: buttonRimMat,
    radius: 0.0195,
    depth: 0.011,
    style: 'dome',
   });
  }

  // -------------------------------------------------------------------------
  // 4) Oversized 3D 70s Pointed Dagger Collar + Raised Crochet Border Piping
  // -------------------------------------------------------------------------
  const collar = buildDaggerCollar(ctx, collarMat, cordMat);

  // -------------------------------------------------------------------------
  // 5) Flared Bell-Cuff Sleeves with Dramatic Jagged Diamond-Point Cuffs
  // -------------------------------------------------------------------------
  const sleeveRadial = 48; // 4 diamonds * 12 -> vertices land dead-on all 4 jagged cuff points!
  const sleeveSteps = 34;
  const L = body.armReach;
  const sleeveLenFrac = 0.96;
  const startY = -(0.32 + sleeveLenFrac * 1.62) * L;
  const baseSleeveEase = 0.030;
  const topY = Math.min((body.armRadius + baseSleeveEase) * 1.18, body.trunk * 0.21);
  // Exact half-diamond drop so jagged cuff points align 1:1 with the bottom row of cream diamonds!
  const cuffDrop = (topY - startY) / (2 * SLEEVE_M - 1);
  const yCuffTip = startY - cuffDrop;

  const jaggedCuffFn = u => {
   const dist = sawtoothDist(u * SLEEVE_N); // 0 at 4 peaks, 0.5 at 4 notches
   return -cuffDrop * (1 - 2 * dist);
  };

  const sleeves = [];
  for (const side of [-1, 1]) {
   const sl = fit.buildSleeve(ctx, side, {
    name: side > 0 ? 'BellCrochetSleeveL' : 'BellCrochetSleeveR',
    material: sleeveMat,
    lengthFrac: sleeveLenFrac,
    ease: baseSleeveEase,
    cuffFlare: 0.072, // dramatic 70s flared bell cuff!
    easeFn: vRow => 0.012 * smooth((0.55 - vRow) / 0.55),
    jaggedCuff: jaggedCuffFn,
    tuckShoulder: true,
    steps: sleeveSteps,
    radialSegs: sleeveRadial,
   });

   // Align sleeve UVs to physical sleeve Y so every jagged bell-cuff point is an intact cream diamond!
   if (!isBase) {
    const uvAttr = sl.mesh.geometry.attributes.uv;
    const stride = sleeveRadial + 1;
    for (let j = 0; j <= sleeveSteps; j++) {
     const vRow = j / sleeveSteps;
     const cuffFade = smooth((0.28 - vRow) / 0.28);
     for (let i = 0; i <= sleeveRadial; i++) {
      const u = i / sleeveRadial;
      const y = startY + (topY - startY) * vRow + jaggedCuffFn(u) * cuffFade;
      const vNorm = clamp((y - yCuffTip) / (topY - yCuffTip), 0.001, 0.999);
      uvAttr.setXY(j * stride + i, u, vNorm);
     }
    }
    uvAttr.needsUpdate = true;
   }
   sleeves.push(sl);
  }

  return { torso, collar, sleeves, trimGroup };
 },
};
