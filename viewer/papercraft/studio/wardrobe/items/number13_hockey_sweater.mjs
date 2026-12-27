// Darren's #13 Cable-Gusset Knit Hockey Sweater
// Heavyweight chunky-knit vintage oversized hockey sweater featuring:
// - Slouchy boxy oversized silhouette with dropped shoulders & blouson sleeves
// - Sculpted 3D oatmeal-cream chunky cable-knit vertical side gusset panels
// - Overlapping V-neck ribbed hockey collar + 3D raised horizontal shoulder-yoke piping
// - Thick ribbed bottom hem & ribbed wrist cuffs with triple athletic cream stripes
// - Bold fuzzy crimson chenille varsity block "13" with white felt backing on chest & sleeves
// - Woven athletic locker jock-tag patch sewn at lower-right front hem

import * as T from '../../vendor/three.module.min.js';
import { clamp, sin, cos, PI, tau, group } from '../../mesh.mjs';
import { grid, profile, smooth, bell, tones } from '../../surface.mjs';
import { rng } from '../../design.mjs';
import { addSubtleFabricGrain } from '../materials.mjs';

// ---------------------------------------------------------------------------
// Varsity Octagonal Athletic Block Numeral Paths (normalized 0..1 x 0..1)
// ---------------------------------------------------------------------------
const VARSITY_GLYPHS = {
 '1': [
  [0.34, 0.00], [0.72, 0.00], [0.72, 0.80], [0.89, 0.80],
  [0.89, 1.00], [0.11, 1.00], [0.11, 0.80], [0.34, 0.80],
  [0.34, 0.27], [0.13, 0.31], [0.13, 0.14],
 ],
 '3': [
  [0.20, 0.00], [0.78, 0.00], [0.95, 0.15],
  [0.95, 0.38], [0.80, 0.485],
  [0.96, 0.59], [0.96, 0.84], [0.78, 1.00],
  [0.20, 1.00], [0.06, 0.85], [0.06, 0.68], [0.35, 0.68],
  [0.35, 0.79], [0.64, 0.79], [0.64, 0.58],
  [0.34, 0.58], [0.34, 0.40],
  [0.64, 0.40], [0.64, 0.20], [0.35, 0.20],
  [0.35, 0.30], [0.07, 0.30], [0.07, 0.14],
 ],
 '0': {
  outer: [[0.22, 0.00], [0.78, 0.00], [0.95, 0.16], [0.95, 0.84], [0.78, 1.00], [0.22, 1.00], [0.05, 0.84], [0.05, 0.16]],
  holes: [[[0.34, 0.21], [0.66, 0.21], [0.66, 0.79], [0.34, 0.79]]],
 },
 '2': [
  [0.20, 0.00], [0.78, 0.00], [0.95, 0.15], [0.95, 0.44], [0.78, 0.58],
  [0.36, 0.79], [0.95, 0.79], [0.95, 1.00], [0.06, 1.00], [0.06, 0.74],
  [0.24, 0.58], [0.64, 0.38], [0.64, 0.20], [0.35, 0.20], [0.35, 0.32],
  [0.06, 0.32], [0.06, 0.15],
 ],
 '4': {
  outer: [[0.54, 0.00], [0.85, 0.00], [0.85, 0.58], [0.96, 0.58], [0.96, 0.78], [0.85, 0.78], [0.85, 1.00], [0.55, 1.00], [0.55, 0.78], [0.05, 0.78], [0.05, 0.58]],
  holes: [[[0.34, 0.58], [0.55, 0.58], [0.55, 0.28]]],
 },
 '5': [
  [0.08, 0.00], [0.92, 0.00], [0.92, 0.20], [0.36, 0.20], [0.36, 0.39],
  [0.78, 0.39], [0.95, 0.53], [0.95, 0.84], [0.78, 1.00], [0.20, 1.00],
  [0.06, 0.85], [0.06, 0.68], [0.35, 0.68], [0.35, 0.79], [0.64, 0.79],
  [0.64, 0.58], [0.08, 0.58],
 ],
 '6': {
  outer: [[0.22, 0.00], [0.78, 0.00], [0.94, 0.15], [0.94, 0.31], [0.65, 0.31], [0.65, 0.20], [0.35, 0.20], [0.35, 0.42], [0.78, 0.42], [0.95, 0.56], [0.95, 0.84], [0.78, 1.00], [0.22, 1.00], [0.06, 0.84], [0.06, 0.16]],
  holes: [[[0.35, 0.60], [0.65, 0.60], [0.65, 0.80], [0.35, 0.80]]],
 },
 '7': [
  [0.06, 0.00], [0.95, 0.00], [0.95, 0.21], [0.58, 1.00], [0.26, 1.00],
  [0.62, 0.21], [0.32, 0.21], [0.32, 0.33], [0.06, 0.33],
 ],
 '8': {
  outer: [[0.21, 0.00], [0.79, 0.00], [0.94, 0.14], [0.94, 0.39], [0.80, 0.49], [0.95, 0.59], [0.95, 0.85], [0.79, 1.00], [0.21, 1.00], [0.05, 0.85], [0.05, 0.59], [0.20, 0.49], [0.06, 0.39], [0.06, 0.14]],
  holes: [
   [[0.34, 0.19], [0.66, 0.19], [0.66, 0.40], [0.34, 0.40]],
   [[0.34, 0.58], [0.66, 0.58], [0.66, 0.81], [0.34, 0.81]],
  ],
 },
 '9': {
  outer: [[0.22, 0.00], [0.78, 0.00], [0.94, 0.16], [0.94, 0.84], [0.78, 1.00], [0.22, 1.00], [0.06, 0.85], [0.06, 0.69], [0.35, 0.69], [0.35, 0.80], [0.65, 0.80], [0.65, 0.58], [0.22, 0.58], [0.05, 0.44], [0.05, 0.16]],
  holes: [[[0.35, 0.20], [0.65, 0.20], [0.65, 0.40], [0.35, 0.40]]],
 },
};

function tracePoly(c, pts, x, y, gw, gh) {
 if (!pts || !pts.length) return;
 c.moveTo(x + pts[0][0] * gw, y + pts[0][1] * gh);
 for (let i = 1; i < pts.length; i++) {
  c.lineTo(x + pts[i][0] * gw, y + pts[i][1] * gh);
 }
 c.closePath();
}

function traceGlyph(c, glyph, x, y, gw, gh) {
 c.beginPath();
 if (Array.isArray(glyph)) {
  tracePoly(c, glyph, x, y, gw, gh);
 } else {
  tracePoly(c, glyph.outer, x, y, gw, gh);
  for (const h of glyph.holes || []) {
   tracePoly(c, h, x, y, gw, gh);
  }
 }
}

// Render fuzzy crimson chenille varsity block numerals with double-layered white felt backing
function drawChenilleVarsityText(c, text, cx, cy, totalW, totalH, opts = {}) {
 const str = String(text || '13').trim() || '13';
 const {
  chenilleColor = '#be2529',
  feltColor = '#f4efe6',
  seed = 1313,
 } = opts;

 const chars = Array.from(str);
 const n = chars.length;
 const gapFrac = 0.12;
 const gw = totalW / (n + Math.max(0, n - 1) * gapFrac);
 const gap = gw * gapFrac;
 const startX = cx - totalW * 0.5;
 const startY = cy - totalH * 0.5;
 const r = rng(seed);

 const feltStrokeW = Math.max(6, Math.min(gw, totalH) * 0.175);
 const outerEdgeW = feltStrokeW + Math.max(2, feltStrokeW * 0.16);

 for (let idx = 0; idx < n; idx++) {
  const ch = chars[idx].toUpperCase();
  const gx = startX + idx * (gw + gap);
  const gy = startY;
  const glyph = VARSITY_GLYPHS[ch];

  c.save();
  if (glyph) {
   // 1) Soft stitched shadow under the felt patch
   c.save();
   c.translate(Math.max(2, gw * 0.025), Math.max(3, totalH * 0.018));
   traceGlyph(c, glyph, gx, gy, gw, totalH);
   c.lineJoin = 'miter';
   c.miterLimit = 3.2;
   c.lineWidth = outerEdgeW * 1.06;
   c.strokeStyle = 'rgba(20, 12, 24, 0.42)';
   c.stroke();
   c.fillStyle = 'rgba(20, 12, 24, 0.35)';
   c.fill('evenodd');
   c.restore();

   // 2) Subtle dark wool border seam framing the cream felt outline
   traceGlyph(c, glyph, gx, gy, gw, totalH);
   c.lineJoin = 'miter';
   c.miterLimit = 3.2;
   c.lineWidth = outerEdgeW;
   c.strokeStyle = '#332838';
   c.stroke();

   // 3) Crisp warm white/cream felt backing outline
   traceGlyph(c, glyph, gx, gy, gw, totalH);
   c.lineWidth = feltStrokeW;
   c.strokeStyle = feltColor;
   c.stroke();

   // Tiny satin embroidery stitch marks along the felt border
   c.save();
   traceGlyph(c, glyph, gx, gy, gw, totalH);
   c.lineWidth = Math.max(1.2, feltStrokeW * 0.16);
   c.setLineDash([2.5, 4.5]);
   c.strokeStyle = 'rgba(182, 168, 152, 0.65)';
   c.stroke();
   c.setLineDash([]);
   c.restore();

   // 4) Vivid crimson chenille base fill
   traceGlyph(c, glyph, gx, gy, gw, totalH);
   c.fillStyle = chenilleColor;
   c.fill('evenodd');

   // 5) Tactile fuzzy chenille fleece yarn-loop texture clipped inside the numeral
   c.save();
   traceGlyph(c, glyph, gx, gy, gw, totalH);
   c.clip('evenodd');

   // Subtle top-left pillow highlight & bottom-right bevel shade for plush chenille thickness
   const grad = c.createLinearGradient(gx, gy, gx + gw, gy + totalH);
   grad.addColorStop(0.0, 'rgba(255, 198, 190, 0.22)');
   grad.addColorStop(0.45, 'rgba(255, 255, 255, 0.0)');
   grad.addColorStop(1.0, 'rgba(72, 8, 12, 0.24)');
   c.fillStyle = grad;
   c.fillRect(gx - 4, gy - 4, gw + 8, totalH + 8);

   // Fuzzy chenille looped yarn tufts
   const area = gw * totalH;
   const tuftCount = clamp(Math.round(area * 0.075), 220, 1400);
   const tuftR = Math.max(1.4, Math.min(gw, totalH) * 0.022);
   for (let t = 0; t < tuftCount; t++) {
    const tx = gx + r() * gw;
    const ty = gy + r() * totalH;
    const pick = r();
    if (pick < 0.34) c.fillStyle = 'rgba(138, 18, 22, 0.58)';
    else if (pick < 0.68) c.fillStyle = 'rgba(222, 54, 58, 0.52)';
    else if (pick < 0.90) c.fillStyle = 'rgba(176, 28, 34, 0.48)';
    else c.fillStyle = 'rgba(248, 146, 138, 0.32)';
    c.beginPath();
    c.arc(tx, ty, tuftR * (0.65 + 0.8 * r()), 0, tau);
    c.fill();
   }

   // Subtle darker inner felt-edge stitch contour
   traceGlyph(c, glyph, gx, gy, gw, totalH);
   c.lineWidth = Math.max(2.0, feltStrokeW * 0.26);
   c.strokeStyle = 'rgba(116, 14, 18, 0.46)';
   c.stroke();
   c.restore();
  } else {
   // Clean varsity fallback for custom letters
   const fs = Math.round(totalH * 0.96);
   c.font = `900 ${fs}px "Arial Black", Impact, system-ui, sans-serif`;
   c.textAlign = 'center';
   c.textBaseline = 'middle';
   c.lineJoin = 'round';
   c.lineWidth = feltStrokeW;
   c.strokeStyle = feltColor;
   c.strokeText(ch, gx + gw * 0.5, gy + totalH * 0.53);
   c.fillStyle = chenilleColor;
   c.fillText(ch, gx + gw * 0.5, gy + totalH * 0.53);
  }
  c.restore();
 }
}

// ---------------------------------------------------------------------------
// Procedural Chunky Wool Knit & Ribbed Texture Helpers
// ---------------------------------------------------------------------------
function drawChunkyStockinetteKnit(c, w, h, baseHex, seed = 41) {
 const r = rng(seed);
 c.fillStyle = baseHex;
 c.fillRect(0, 0, w, h);

 // Soft mottled wool heathering (organic yarn flecks — zero grid/plaid striping!)
 const fleckCount = Math.round((w * h) / 280);
 for (let i = 0; i < fleckCount; i++) {
  const fx = r() * w;
  const fy = r() * h;
  const fw = 2 + r() * 5;
  const fh = 1.5 + r() * 3.5;
  c.fillStyle = r() < 0.48 ? 'rgba(255, 240, 234, 0.036)' : 'rgba(24, 16, 30, 0.048)';
  c.fillRect(fx, fy, fw, fh);
 }

 // Uniform, fine stockinette V-stitch knit wales (consistent warm highlight + subtle purl shadow)
 const colStep = Math.max(7, Math.round(w / 128));
 const rowStep = Math.max(7, Math.round(h / 124));
 c.lineCap = 'round';
 c.lineWidth = Math.max(1.2, colStep * 0.22);

 for (let x = 0; x < w; x += colStep) {
  // Subtle left-leg highlight & right-leg shadow on every knit V-loop
  c.strokeStyle = 'rgba(255, 242, 236, 0.062)';
  c.beginPath();
  for (let y = 0; y < h; y += rowStep) {
   c.moveTo(x + colStep * 0.20, y + rowStep * 0.14);
   c.lineTo(x + colStep * 0.50, y + rowStep * 0.84);
  }
  c.stroke();

  c.strokeStyle = 'rgba(20, 12, 26, 0.095)';
  c.beginPath();
  for (let y = 0; y < h; y += rowStep) {
   c.moveTo(x + colStep * 0.50, y + rowStep * 0.84);
   c.lineTo(x + colStep * 0.80, y + rowStep * 0.14);
  }
  c.stroke();
 }
 addSubtleFabricGrain(c, w, h, 0.052, seed + 7);
}

function drawRibbedBand(c, x0, y0, bw, bh, baseHex, ribCount = 68, isLight = false) {
 c.save();
 c.fillStyle = baseHex;
 c.fillRect(x0, y0, bw, bh);
 if (!isLight) {
  c.fillStyle = 'rgba(22, 14, 28, 0.14)';
  c.fillRect(x0, y0, bw, bh);
 }

 const ribW = bw / ribCount;
 for (let i = 0; i < ribCount; i++) {
  const rx = x0 + i * ribW;
  // Raised knit ridge
  c.fillStyle = isLight ? 'rgba(255, 252, 246, 0.34)' : 'rgba(255, 244, 236, 0.11)';
  c.fillRect(rx + ribW * 0.12, y0, ribW * 0.44, bh);
  // Purl valley
  c.fillStyle = isLight ? 'rgba(136, 108, 82, 0.24)' : 'rgba(18, 12, 24, 0.28)';
  c.fillRect(rx + ribW * 0.64, y0, ribW * 0.30, bh);
 }
 if (!isLight) {
  // Crisp knitted transition welt at top of dark rib band
  c.fillStyle = 'rgba(18, 12, 24, 0.26)';
  c.fillRect(x0, y0, bw, Math.max(2.5, bh * 0.08));
 }
 c.restore();
}

function drawKnittedHorizontalStripe(c, x0, y0, bw, bh, stripeHex, seed = 77) {
 const r = rng(seed);
 c.save();
 c.fillStyle = stripeHex;
 c.fillRect(x0, y0, bw, bh);

 // Subtle horizontal yarn courses + knitted V-loop texture over the cream stripe
 const colStep = Math.max(6, Math.round(bw / 130));
 const rowStep = Math.max(5, Math.round(bh / 5));
 for (let y = y0; y < y0 + bh; y += rowStep) {
  c.fillStyle = r() < 0.5 ? 'rgba(140, 118, 96, 0.07)' : 'rgba(255, 252, 246, 0.10)';
  c.fillRect(x0, y, bw, Math.max(1.5, rowStep * 0.45));
 }
 c.strokeStyle = 'rgba(130, 108, 86, 0.14)';
 c.lineWidth = 1.25;
 for (let x = x0; x < x0 + bw; x += colStep) {
  for (let y = y0; y < y0 + bh; y += rowStep) {
   c.beginPath();
   c.moveTo(x + colStep * 0.2, y + rowStep * 0.15);
   c.lineTo(x + colStep * 0.5, y + rowStep * 0.85);
   c.lineTo(x + colStep * 0.8, y + rowStep * 0.15);
   c.stroke();
  }
 }
 // Soft knitted interlock edge top & bottom (authentic colorwork join!)
 c.fillStyle = 'rgba(54, 42, 60, 0.22)';
 for (let x = x0; x < x0 + bw; x += colStep) {
  c.fillRect(x + colStep * 0.32, y0, colStep * 0.34, 2.2);
  c.fillRect(x + colStep * 0.32, y0 + bh - 2.2, colStep * 0.34, 2.2);
 }
 c.restore();
}

// Woven athletic locker jock-tag patch sewn over the lower-right front hem stripes
function drawJockTag(c, rect) {
 const { x, y, w, h } = rect;
 // Position cleanly on the inner half of the anchor box right next to the right cable-knit gusset seam!
 const padLeft = w * 0.22;
 const padRight = w * 0.02;
 const padY = h * 0.17;
 const tx = x + padLeft;
 const ty = y + padY;
 const tw = w - padLeft - padRight;
 const th = h - padY * 2;

 c.save();
 // Soft stitched shadow
 c.fillStyle = 'rgba(20, 14, 24, 0.42)';
 c.fillRect(tx + 2, ty + 2.5, tw, th);

 // Warm cream-white woven satin-cotton tag base
 c.fillStyle = '#efe9df';
 c.fillRect(tx, ty, tw, th);

 // Subtle woven horizontal sheen lines
 c.fillStyle = 'rgba(180, 170, 158, 0.18)';
 for (let sy = ty + 2; sy < ty + th - 2; sy += 3) {
  c.fillRect(tx + 2, sy, tw - 4, 1);
 }

 // Crisp dark stitched outer border frame
 c.strokeStyle = '#2b2430';
 c.lineWidth = Math.max(2, th * 0.055);
 c.strokeRect(tx + 1.5, ty + 1.5, tw - 3, th - 3);

 // Inner fine dashed sewing stitches
 c.strokeStyle = 'rgba(72, 64, 78, 0.55)';
 c.lineWidth = 1.2;
 c.setLineDash([3, 2.5]);
 c.strokeRect(tx + 4.5, ty + 4.5, tw - 9, th - 9);
 c.setLineDash([]);

 // Left emblem dark square badge (matching the reference locker tag!)
 const boxPad = th * 0.17;
 const boxSize = th - boxPad * 2;
 const bx = tx + boxPad * 1.15;
 const by = ty + boxPad;
 c.fillStyle = '#25202b';
 c.fillRect(bx, by, boxSize, boxSize);

 // Tiny crisp white athletic crest / "13" / "K" block mark inside the dark square
 c.strokeStyle = '#f4efe6';
 c.lineWidth = Math.max(1.5, boxSize * 0.08);
 c.strokeRect(bx + boxSize * 0.14, by + boxSize * 0.14, boxSize * 0.72, boxSize * 0.72);
 c.fillStyle = '#f4efe6';
 c.fillRect(bx + boxSize * 0.28, by + boxSize * 0.28, boxSize * 0.14, boxSize * 0.44);
 c.fillRect(bx + boxSize * 0.48, by + boxSize * 0.28, boxSize * 0.24, boxSize * 0.13);
 c.fillRect(bx + boxSize * 0.48, by + boxSize * 0.45, boxSize * 0.20, boxSize * 0.12);
 c.fillRect(bx + boxSize * 0.48, by + boxSize * 0.60, boxSize * 0.24, boxSize * 0.12);

 // Right woven athletic spec typography bars (crisp micro-label rows)
 const rx = bx + boxSize + tw * 0.06;
 const rw = tx + tw - rx - boxPad * 1.1;
 c.fillStyle = '#2c2633';
 c.fillRect(rx, by + boxSize * 0.10, rw * 0.78, Math.max(2.2, boxSize * 0.16));
 c.fillStyle = '#6c6375';
 c.fillRect(rx, by + boxSize * 0.40, rw * 0.94, Math.max(1.6, boxSize * 0.10));
 c.fillRect(rx, by + boxSize * 0.60, rw * 0.64, Math.max(1.6, boxSize * 0.10));
 c.fillStyle = '#be2529';
 c.fillRect(rx, by + boxSize * 0.80, rw * 0.44, Math.max(1.8, boxSize * 0.11));

 c.restore();
}

// Chunky vertical braided cable-knit texture for the oatmeal-cream side gusset panels
function drawCableKnitGusset(c, w, h, baseHex) {
 c.fillStyle = baseHex;
 c.fillRect(0, 0, w, h);

 // Warm purl-knit background ground slightly deeper than raised cable ropes
 c.fillStyle = 'rgba(136, 114, 92, 0.18)';
 c.fillRect(0, 0, w, h);

 // Vertical flanking purl ribs + 3 chunky braided vertical cable columns
 const braids = 3;
 const colW = w / braids;
 const twists = 10;

 for (let b = 0; b < braids; b++) {
  const cx = (b + 0.5) * colW;
  // Deep valley shadow framing each cable braid for unmistakable chunky knit read!
  const vg = c.createLinearGradient(b * colW, 0, (b + 1) * colW, 0);
  vg.addColorStop(0.00, 'rgba(84, 62, 44, 0.44)');
  vg.addColorStop(0.16, 'rgba(84, 62, 44, 0.12)');
  vg.addColorStop(0.50, 'rgba(255, 250, 242, 0.14)');
  vg.addColorStop(0.84, 'rgba(84, 62, 44, 0.12)');
  vg.addColorStop(1.00, 'rgba(84, 62, 44, 0.44)');
  c.fillStyle = vg;
  c.fillRect(b * colW, 0, colW, h);

  // Two interwoven braided yarn strands per column
  const amp = colW * 0.25;
  const strandW = colW * 0.28;
  for (let pass = 0; pass < 2; pass++) {
   const phase = pass * PI;
   const steps = 160;
   for (let i = 0; i < steps; i++) {
    const t0 = i / steps;
    const t1 = (i + 1) / steps;
    const y0 = t0 * h;
    const y1 = t1 * h;
    const ang = t0 * tau * twists + phase;
    const x0 = cx + Math.sin(ang) * amp;
    const x1 = cx + Math.sin(t1 * tau * twists + phase) * amp;
    const depth = Math.cos(ang); // +1 on top of crossover, -1 tucked under

    // Dark shadow tucked beneath strand
    c.strokeStyle = `rgba(92, 68, 48, ${0.28 + 0.22 * (1 - depth * 0.5)})`;
    c.lineWidth = strandW * 1.22;
    c.lineCap = 'round';
    c.beginPath();
    c.moveTo(x0 + 2.5, y0 + 2.5);
    c.lineTo(x1 + 2.5, y1 + 2.5);
    c.stroke();

    // Raised warm oatmeal yarn strand
    const lit = depth > 0 ? '#f6ecdd' : '#d8c5ac';
    c.strokeStyle = lit;
    c.lineWidth = strandW * 0.90;
    c.beginPath();
    c.moveTo(x0, y0);
    c.lineTo(x1, y1);
    c.stroke();

    // Fine yarn twist highlight rib
    c.strokeStyle = depth > 0 ? 'rgba(255, 253, 248, 0.62)' : 'rgba(126, 102, 80, 0.28)';
    c.lineWidth = strandW * 0.24;
    c.beginPath();
    c.moveTo(x0 - strandW * 0.14, y0);
    c.lineTo(x1 - strandW * 0.14, y1);
    c.stroke();
   }
  }
 }

 // Crisp stitched vertical seam edges where gusset joins the plum sweater body
 c.fillStyle = 'rgba(64, 48, 64, 0.42)';
 c.fillRect(0, 0, Math.max(5, w * 0.032), h);
 c.fillRect(w - Math.max(5, w * 0.032), 0, Math.max(5, w * 0.032), h);

 addSubtleFabricGrain(c, w, h, 0.045, 91);
}

// ---------------------------------------------------------------------------
// Garment Definition & Two-Layer Architecture
// ---------------------------------------------------------------------------
const item = {
 id: 'number13_hockey_sweater',
 title: "Darren's #13 Cable-Gusset Knit Hockey Sweater",
 slot: 'top',
 subcultureEra: '90s Vintage Hockey / Collegiate Knit',
 materialSummary: 'Chunky Plum Wool Knit · Oatmeal Cable-Knit Side Gussets · Crimson Chenille #13',
 fitProfile: {
  mode: 'oversized',
  waistBridge: 0.90,
  bustBridge: 0.92,
  dropShoulder: 0.68,
  ease: 0.068,
  summary: 'Oversized slouchy boxy hockey silhouette with dropped shoulders & blouson sleeves',
 },
 showcaseBodies: ['tall_lanky', 'plus_soft', 'broad_athletic'],
 showcaseBackYaw: 148,
 companionRise: 'mid',
 undergarment: 'briefs',

 zones: {
  primary: {
   label: 'Body Chunky Knit',
   defaultMaterial: 'knit_wool',
   baseMaterial: 'knit_wool',
  },
  secondary: {
   label: 'Cable-Knit Side Gussets',
   defaultMaterial: 'cable_knit',
   baseMaterial: 'cable_knit',
  },
  sleeves: {
   label: 'Blouson Knit Sleeves',
   defaultMaterial: 'knit_wool',
   baseMaterial: 'knit_wool',
  },
  trim: {
   label: 'V-Neck Rib Collar & Yoke Piping',
   defaultMaterial: 'ribbed_knit',
   baseMaterial: 'ribbed_knit',
  },
 },

 anchors: {
  chestNumber: { zone: 'primary', type: 'text_or_graphic', uvBox: [0.36, 0.34, 0.64, 0.70], label: 'Chest Number' },
  hemStripes: { zone: 'primary', type: 'stripes', vRange: [0.06, 0.24], label: 'Hem Stripes' },
  jockTag: { zone: 'primary', type: 'badge', uvBox: [0.30, 0.06, 0.39, 0.14], label: 'Jock Tag' },
  sleeveNumber: { zone: 'sleeves', type: 'text_or_graphic', uvBox: [0.34, 0.56, 0.66, 0.80], label: 'Sleeve Num' },
  cuffStripes: { zone: 'sleeves', type: 'stripes', vRange: [0.08, 0.34], label: 'Cuff Stripes' },
 },

 referencePaint: {
  colors: {
   primary: '#524656',
   secondary: '#e6d8c5',
   sleeves: '#524656',
   trim: '#e6d8c5',
  },
  materials: {
   primary: 'knit_wool',
   secondary: 'cable_knit',
   sleeves: 'knit_wool',
   trim: 'ribbed_knit',
  },
  text: {
   chestNumber: '13',
   sleeveNumber: '13',
  },
  stripes: {
   hem: '#e6d8c5',
   cuff: '#e6d8c5',
  },
  chenilleColor: '#be2529',
  feltOutlineColor: '#f4efe6',

  paintZone(zoneName, c, w, h, paint, anchors, { uvRectToPx }) {
   const plum = paint.colors?.primary || '#524656';
   const cream = paint.colors?.trim || '#e6d8c5';
   const sleeveBase = paint.colors?.sleeves || plum;
   const gussetCream = paint.colors?.secondary || cream;
   const chenille = paint.chenilleColor || '#be2529';
   const felt = paint.feltOutlineColor || '#f4efe6';

   if (zoneName === 'primary') {
    // 1) Dusty plum-charcoal chunky wool stockinette base
    drawChunkyStockinetteKnit(c, w, h, plum, 13);

    // 2) Thick dark plum vertical ribbed bottom hem band (v = 0.00..0.06)
    const hemRibRect = uvRectToPx([0, 0.0, 1, 0.06], w, h);
    drawRibbedBand(c, hemRibRect.x, hemRibRect.y, hemRibRect.w, hemRibRect.h, plum, 84);

    // 3) Horizontal athletic oatmeal-cream stripes inside hemStripes anchor [0.06..0.24]
    //    Matches reference photo: 3 crisp cream stripes alternating with 2 plum stripes above the ribbed hem
    const [hv0, hv1] = anchors.hemStripes?.vRange || [0.06, 0.24];
    const hSpan = hv1 - hv0;
    const stripeCream = paint.stripes?.hem || cream;
    const hemBands = [
     [hv0 + hSpan * 0.02, hv0 + hSpan * 0.24],
     [hv0 + hSpan * 0.40, hv0 + hSpan * 0.62],
     [hv0 + hSpan * 0.78, hv0 + hSpan * 1.00],
    ];
    for (let i = 0; i < hemBands.length; i++) {
     const r = uvRectToPx([0, hemBands[i][0], 1, hemBands[i][1]], w, h);
     drawKnittedHorizontalStripe(c, r.x, r.y, r.w, r.h, stripeCream, 200 + i * 19);
    }

    // 4) Subtle vertical seam shadow lines where the 3D cable side gussets attach (u ≈ 0.182, 0.320, 0.680, 0.818)
    c.save();
    c.fillStyle = 'rgba(26, 16, 32, 0.28)';
    for (const uEdge of [0.182, 0.320, 0.680, 0.818]) {
     c.fillRect(uEdge * w - 2.5, h * 0.14, 5, h * 0.80);
    }
    c.restore();

    // 5) Bold fuzzy crimson chenille "13" with double white felt outline centered in chestNumber anchor
    //    Aspect-ratio compensated: torso circumference (~2.64) vs height (~0.98) expands UV width ~2.35x in 3D,
    //    so occupying ~70% of the anchor's UV width yields bold, crisp, well-proportioned athletic numerals!
    const chestBox = uvRectToPx(anchors.chestNumber?.uvBox || [0.36, 0.34, 0.64, 0.70], w, h);
    const chestNum = paint.text?.chestNumber ?? '13';
    drawChenilleVarsityText(
     c,
     chestNum,
     chestBox.x + chestBox.w * 0.5,
     chestBox.y + chestBox.h * 0.49,
     chestBox.w * 0.70,
     chestBox.h * 0.94,
     { chenilleColor: chenille, feltColor: felt, seed: 1301 }
    );

    // 6) Woven athletic jock-tag patch sewn over the lower-right front hem stripes
    const tagRect = uvRectToPx(anchors.jockTag?.uvBox || [0.30, 0.06, 0.39, 0.14], w, h);
    drawJockTag(c, tagRect);

    return true;
   }

   if (zoneName === 'secondary') {
    // Signature oatmeal-cream chunky braided cable-knit side gusset panels
    drawCableKnitGusset(c, w, h, gussetCream);
    return true;
   }

   if (zoneName === 'sleeves') {
    // 1) Matching dusty plum-charcoal chunky wool stockinette knit
    drawChunkyStockinetteKnit(c, w, h, sleeveBase, 29);

    // 2) Thick plum ribbed wrist cuff band (vRow = 0.00..0.085)
    const cuffRib = uvRectToPx([0, 0.0, 1, 0.085], w, h);
    drawRibbedBand(c, cuffRib.x, cuffRib.y, cuffRib.w, cuffRib.h, sleeveBase, 42);

    // 3) TRIPLE horizontal oatmeal-cream athletic stripes inside cuffStripes anchor [0.08..0.34]
    const [cv0, cv1] = anchors.cuffStripes?.vRange || [0.08, 0.34];
    const cSpan = cv1 - cv0;
    const stripeCream = paint.stripes?.cuff || cream;
    const cuffBands = [
     [cv0 + cSpan * 0.04, cv0 + cSpan * 0.25],
     [cv0 + cSpan * 0.41, cv0 + cSpan * 0.62],
     [cv0 + cSpan * 0.78, cv0 + cSpan * 1.00],
    ];
    for (let i = 0; i < cuffBands.length; i++) {
     const r = uvRectToPx([0, cuffBands[i][0], 1, cuffBands[i][1]], w, h);
     drawKnittedHorizontalStripe(c, r.x, r.y, r.w, r.h, stripeCream, 310 + i * 23);
    }

    // 4) Matching smaller crimson chenille "13" numerals centered cleanly below upper sleeve yoke piping
    const slBox = uvRectToPx(anchors.sleeveNumber?.uvBox || [0.34, 0.56, 0.66, 0.80], w, h);
    const slNum = paint.text?.sleeveNumber ?? paint.text?.chestNumber ?? '13';
    drawChenilleVarsityText(
     c,
     slNum,
     slBox.x + slBox.w * 0.5,
     slBox.y + slBox.h * 0.58,
     slBox.w * 0.70,
     slBox.h * 0.76,
     { chenilleColor: chenille, feltColor: felt, seed: 1309 }
    );

    return true;
   }

   if (zoneName === 'trim') {
    // Rich warm oatmeal-cream ribbed knit for V-neck collar & raised yoke piping (matching stripes & cable gussets!)
    drawRibbedBand(c, 0, 0, w, h, '#eadbc6', 76, true);
    addSubtleFabricGrain(c, w, h, 0.035, 61);
    return true;
   }

   return false;
  },
 },

 build(ctx) {
  const { body, kit, rig, fit, renderMode } = ctx;
  const rootGroup = group(rig.chest, 'Number13HockeySweater');

  // Materials (Layer 1 Base Cloth / Blueprint automatically honored via ctx.zoneMaterial!)
  const primaryMat = ctx.zoneMaterial('primary', { uvWidth: 1024, uvHeight: 1024 });
  const gussetMat = ctx.zoneMaterial('secondary', { uvWidth: 512, uvHeight: 1024 });
  const sleeveMat = ctx.zoneMaterial('sleeves', { uvWidth: 1024, uvHeight: 1024 });
  const trimMat = ctx.zoneMaterial('trim', { uvWidth: 512, uvHeight: 256 });

  // Oversized boxy vintage hockey sweater fit parameters (slouchy low hip-covering length!)
  const vBottom = 0.072;
  const vTopRef = 0.922;
  const baseEase = 0.072;
  const fitOpts = {
   mode: 'oversized',
   waistBridge: 0.90,
   bustBridge: 0.92,
   dropShoulder: 0.68,
   hipFlare: 0.022,
   flareStartV: 0.42,
  };

  // V-neck top contour: crisp athletic V dipping to v = 0.785 at center front (u = 0.5)
  const vNeckHalfU = 0.106;
  const vTopFn = (u) => {
   const du = Math.abs(u - 0.5);
   const frontV = du < vNeckHalfU ? (1 - du / vNeckHalfU) : 0;
   const backDip = Math.max(0, -cos(tau * (u - 0.5)));
   return vTopRef - 0.136 * Math.pow(frontV, 1.06) - 0.014 * Math.pow(backDip, 1.8);
  };

  // Sculptural bottom rib knit grooves + subtle cozy hem gather (still clears pants cleanly!)
  const torsoRadialMod = (u, t, v) => {
   const vNorm = clamp((v - vBottom) / (vTopRef - vBottom));
   const ribZone = smooth((0.064 - vNorm) / 0.022);
   const ribWave = 0.0042 * Math.sin(u * tau * 52) * ribZone;
   const ribGather = -0.0085 * smooth((0.058 - vNorm) / 0.058);
   return ribWave + ribGather;
  };

  // 1) Main Oversized Knit Torso Shell
  const torsoShell = fit.buildTorsoShell(ctx, {
   parent: rootGroup,
   name: 'HockeySweater_Torso',
   material: primaryMat,
   cols: 84,
   rows: 48,
   vBottom,
   vTop: vTopFn,
   ease: baseEase,
   ...fitOpts,
   radialMod: torsoRadialMod,
   thickness: 0.013,
   aoStrength: 0.13,
  });

  // Remap torso UV.y linearly to true torso height so hem stripes, jock tag, & chest "13"
  // stay 100% dead-level horizontal with zero dip underneath the V-neck opening!
  const remapTorsoUV = (mesh) => {
   if (!mesh?.geometry?.attributes?.uv) return;
   const uv = mesh.geometry.attributes.uv;
   for (let i = 0; i < uv.count; i++) {
    const u = uv.getX(i);
    const t = uv.getY(i);
    const vt = vTopFn(u);
    const v = vBottom + (vt - vBottom) * t;
    uv.setY(i, clamp((v - vBottom) / (vTopRef - vBottom), 0, 1));
   }
   uv.needsUpdate = true;
  };
  remapTorsoUV(torsoShell.mesh);
  for (const child of rootGroup.children) {
   if (child.name.startsWith('HockeySweater_Torso_')) remapTorsoUV(child);
  }

  // 2) Signature Sculpted 3D Cream CABLE-KNIT SIDE GUSSET PANELS (Left & Right underarms to hem!)
  //    Generous width wrapping around the outer silhouette edge so the chunky braided cable-knit
  //    frames BOTH sides unmistakably in Front, 3/4, Back, AND Base Cloth views (just like the flatlay!).
  const gussetConfigs = [
   { side: -1, uCenter: 0.252, uHalf: 0.070, name: 'HockeySweater_CableGusset_R' },
   { side: 1, uCenter: 0.748, uHalf: 0.070, name: 'HockeySweater_CableGusset_L' },
  ];
  const gussetVBot = vBottom + (vTopRef - vBottom) * 0.058; // sits cleanly right on top of the plum ribbed hem!
  const gussetVTop = 0.770; // meets the horizontal yoke piping seam right under the arm!

  for (const gc of gussetConfigs) {
   const gPanel = grid(26, 44, (sU, sV) => {
    const u = gc.uCenter + (sU - 0.5) * 2 * gc.uHalf;
    const v = gussetVBot + (gussetVTop - gussetVBot) * sV;

    // Smoothly feather edges into the plum torso shell so there is zero floating gap or z-fighting
    const edgeU = smooth(Math.min(sU, 1 - sU) / 0.13);
    const edgeV = smooth(Math.min(sV, 1 - sV) / 0.05);
    const edgeMask = edgeU * edgeV;

    // Sculptural 3D chunky braided cable-knit relief across 3 bold vertical cable columns
    const cableCol = Math.abs(Math.sin(sU * PI * 3));
    const braidTwist = 0.5 + 0.5 * Math.sin(sV * tau * 10 + Math.floor(sU * 3) * 1.1);
    const cableRelief = 0.0068 * cableCol * (0.40 + 0.60 * braidTwist);

    const proud = -0.0015 + edgeMask * (0.012 + cableRelief);
    const pt = body.torsoPoint(u, v, {
     ease: baseEase + proud + torsoRadialMod(u, 0, v),
     ...fitOpts,
    });
    return [pt.x, pt.y, pt.z, sU, sV];
   }, false, false);

   if (gussetMat.vertexColors) {
    tones(gPanel, (_, __, ___, idx) => {
     const i = idx % 27;
     const j = Math.floor(idx / 27);
     const sU = i / 26;
     const sV = j / 44;
     const edgeShade = 0.86 + 0.14 * smooth(Math.min(sU, 1 - sU) / 0.16);
     const topAO = 1 - 0.10 * smooth((sV - 0.86) / 0.14);
     const k = clamp(edgeShade * topAO, 0.78, 1.0);
     return [k, k, k];
    });
   }
   kit.mesh(rootGroup, gPanel, gussetMat).name = gc.name;
  }

  // 3) Crisp Overlapping 3D V-NECK RIBBED HOCKEY COLLAR (contrast cream ribbed knit!)
  const collarCols = 96;
  const collarRows = 12;
  const collarGeo = grid(collarCols, collarRows, (u, s) => {
   // s = 0 outer bottom border sitting over plum knit -> s = 0.55 upper collar crest -> s = 1.0 tucked inside neck
   const vt = vTopFn(u);
   const du = Math.abs(u - 0.5);
   const isFrontV = smooth((vNeckHalfU + 0.04 - du) / 0.04);

   // Collar width slightly bolder at the front V legs
   const bandSpanV = 0.036 + 0.010 * isFrontV;
   let vOffset;
   let radialLift;
   if (s <= 0.62) {
    const f = s / 0.62;
    vOffset = -bandSpanV * (1 - f) + 0.014 * f;
    radialLift = 0.006 + 0.014 * Math.sin(f * PI * 0.85);
   } else {
    // Fold smoothly over top edge and tuck neatly inside the neck opening
    const f = (s - 0.62) / 0.38;
    vOffset = 0.014 * (1 - f) - 0.018 * f;
    radialLift = 0.014 * (1 - f) - 0.014 * f;
   }

   // Crisp knitted vertical ribbing undulations around the collar
   const ribBump = 0.0028 * Math.sin(u * tau * 64) * Math.sin(clamp(s / 0.72) * PI);
   const v = clamp(vt + vOffset, vBottom + 0.05, 0.965);
   const pt = body.torsoPoint(u, v, {
    ease: baseEase + radialLift + ribBump,
    ...fitOpts,
   });
   return [pt.x, pt.y, pt.z, u * 2.0, s];
  }, false, true);

  if (trimMat.vertexColors) {
   tones(collarGeo, (_, __, ___, idx) => {
    const j = Math.floor(idx / (collarCols + 1));
    const s = j / collarRows;
    const innerShade = s > 0.65 ? 0.78 : (0.92 + 0.08 * Math.sin((s / 0.65) * PI));
    return [innerShade, innerShade, innerShade];
   });
  }
  kit.mesh(rootGroup, collarGeo, trimMat).name = 'HockeySweater_VNeckCollar';

  // Signature hockey V-neck overlapping crossover tabs sitting seamlessly flush into a sharp chevron tip!
  for (const sSide of [-1, 1]) {
   const overlapGeo = grid(10, 14, (wT, lT) => {
    const uStart = 0.5 + sSide * 0.054;
    const uEnd = 0.5 - sSide * 0.008;
    const u = uStart + (uEnd - uStart) * lT;
    const vCenter = vTopFn(u) - 0.011 - 0.005 * lT;
    const halfBandV = 0.018 * (1 - 0.18 * lT);
    const v = vCenter + (wT - 0.5) * 2 * halfBandV;
    const endFade = smooth(Math.min(lT, 1 - lT) / 0.18);
    // Left ribbed band overlaps cleanly over right band at the sharp V chevron!
    const baseLift = sSide > 0 ? 0.0145 : 0.0115;
    const pillow = (0.0042 + 0.0025 * endFade) * Math.sin(wT * PI);
    const pt = body.torsoPoint(u, clamp(v, 0.65, 0.94), {
     ease: baseEase + baseLift + pillow,
     ...fitOpts,
    });
    return [pt.x, pt.y, pt.z, lT, wT];
   }, false, false);
   if (trimMat.vertexColors) {
    tones(overlapGeo, (_, __, ___, idx) => {
     const i = idx % 11;
     const wT = i / 10;
     const k = 0.93 + 0.07 * Math.sin(wT * PI);
     return [k, k, k];
    });
   }
   kit.mesh(rootGroup, overlapGeo, trimMat).name = 'HockeySweater_VOverlap_' + (sSide > 0 ? 'L' : 'R');
  }

  // Interior subtle back-neck dark knit placket + tiny woven neck tag (visible through the front V opening!)
  if (renderMode === 'painted') {
   const tagMat = ctx.createMaterial('webbing_tape', { color: '#241e29', vertexColors: false });
   const pTag = body.torsoPoint(0.0, 0.896, { ease: baseEase - 0.010, ...fitOpts });
   const tagGeo = new T.BoxGeometry(0.095, 0.026, 0.008);
   kit.mesh(rootGroup, tagGeo, tagMat, pTag.x, pTag.y, pTag.z + 0.018).name = 'HockeySweater_BackNeckLabel';
  }

  // 4) 3D Raised Horizontal SHOULDER-YOKE PIPING SEAM (Front chest + Upper back!)
  //    Classic vintage hockey sweater yoke seam running from the V-neck apex out to both armholes & across back!
  const sampleYoke = (u) => {
   const du = Math.abs(u - 0.5);
   const isFront = du < 0.25;
   let vYoke;
   if (isFront) {
    // Gently curves from V-neck apex (v = 0.772) out to top of cable gussets at armpits (v = 0.764)
    const f = clamp(du / 0.21);
    vYoke = 0.772 - 0.010 * Math.sin(f * PI * 0.5);
   } else {
    // Continues smoothly across upper back yoke (v = 0.764 at side gussets -> 0.784 at center back)
    const b = clamp((du - 0.25) / 0.25);
    vYoke = 0.764 + 0.020 * Math.sin(b * PI * 0.5);
   }
   return body.torsoPoint(u, vYoke, {
    ease: baseEase + 0.004,
    ...fitOpts,
   });
  };

  // Front yoke piping left & right of V-apex out to armhole/cable-gusset top
  fit.buildTorsoStrip(ctx, {
   parent: rootGroup,
   name: 'HockeySweater_YokePiping_FrontL',
   material: trimMat,
   samplePoint: (t) => sampleYoke(0.502 + t * 0.215),
   width: 0.016,
   lift: 0.011,
   steps: 24,
  });
  fit.buildTorsoStrip(ctx, {
   parent: rootGroup,
   name: 'HockeySweater_YokePiping_FrontR',
   material: trimMat,
   samplePoint: (t) => sampleYoke(0.498 - t * 0.215),
   width: 0.016,
   lift: 0.011,
   steps: 24,
  });
  // Back yoke piping running cleanly across upper shoulder blades from left gusset to right gusset
  fit.buildTorsoStrip(ctx, {
   parent: rootGroup,
   name: 'HockeySweater_YokePiping_Back',
   material: trimMat,
   samplePoint: (t) => {
    // Wrap u smoothly from 0.785 -> 1.0 -> 0.215 across center back (u = 0 / 1)
    const u = (0.785 + t * 0.430) % 1.0;
    return sampleYoke(u);
   },
   width: 0.016,
   lift: 0.011,
   steps: 32,
  });

  // 5) Wide Oversized Blouson Sleeves + Ribbed Cuffs + Upper-Sleeve Yoke Piping Rings!
  const sleeveEase = 0.052;
  const sleeveEaseFn = (vRow) => {
   // Cozy blouson volume in forearm/mid-sleeve, gentle tapered ribbed cuff at wrist, plush dropped shoulder cap
   const blouson = 0.018 * bell((vRow - 0.30) / 0.24);
   const shoulderPuff = 0.016 * bell((vRow - 0.80) / 0.18);
   const cuffGather = -0.022 * smooth((0.088 - vRow) / 0.088);
   return blouson + shoulderPuff + cuffGather;
  };

  for (const s of [-1, 1]) {
   const sl = fit.buildSleeve(ctx, s, {
    name: 'HockeySweater_Sleeve' + (s > 0 ? '_L' : '_R'),
    material: sleeveMat,
    lengthFrac: 0.98,
    ease: sleeveEase,
    easeFn: sleeveEaseFn,
    tuckShoulder: true,
    steps: 34,
    radialSegs: 36,
   });

   // Rotate sleeve UV.x outward by +-0.140 (~50 deg toward outer arm!) WITHOUT seam wrap jump,
   // placing the "13" sleeve numerals cleanly on the outer-front upper bicep (100% readable left-to-right!)
   const slUv = sl.mesh.geometry.attributes.uv;
   for (let i = 0; i < slUv.count; i++) {
    slUv.setX(i, slUv.getX(i) - s * 0.140);
   }
   slUv.needsUpdate = true;

   // 3D raised cream horizontal yoke-piping ring around the upper sleeve cap cleanly above the "13"!
   const { upper, elbow, startY, topY, L, skinDims } = sl;
   const baseR = body.armRadius;
   const cap = Math.min((baseR + sleeveEase) * 1.18, body.trunk * 0.21);
   const pipeV = 0.840; // clean margin above sleeveNumber!
   const pipeHalfV = 0.012;

   const pipeGeo = grid(32, 6, (u, rT) => {
    const vRow = pipeV + (rT - 0.5) * 2 * pipeHalfV;
    const a = tau * (u - 0.5);
    const y = startY + (topY - startY) * vRow;
    const [, sx, sz, zOff] = skinDims(clamp(y, -1.98 * L, cap));
    const extraE = sleeveEaseFn(vRow);
    const capTaper = smooth((topY - y) / Math.max(0.06, cap * 0.85));
    const lift = 0.002 + 0.009 * Math.sin(rT * PI);
    const rx = sx + (sleeveEase + extraE) * (0.35 + 0.65 * capTaper) + lift;
    const rz = sz + (sleeveEase + extraE) * (0.35 + 0.65 * capTaper) + lift;
    const xShift = -s * (baseR + sleeveEase) * 0.62 * smooth((y + 0.34 * L) / (cap + 0.34 * L));
    return [xShift + sin(a) * rx, y, zOff + cos(a) * rz, u, rT];
   }, false, true);

   // Bind sleeve yoke piping ring to [upper, elbow] identically to the sleeve mesh!
   const pPos = pipeGeo.attributes.position;
   const blend = 0.36 * L;
   const weights = [];
   const indices = [];
   for (let i = 0; i < pPos.count; i++) {
    const y = pPos.getY(i);
    const t = smooth(0.5 + (elbow.position.y - y) / (2 * blend));
    weights.push(1 - t, t, 0, 0);
    indices.push(0, t > 0 ? 1 : 0, 0, 0);
   }
   pipeGeo.setAttribute('skinWeight', new T.Float32BufferAttribute(weights, 4));
   pipeGeo.setAttribute('skinIndex', new T.Uint16BufferAttribute(indices, 4));
   upper.updateWorldMatrix(true, true);
   pipeGeo.applyMatrix4(upper.matrixWorld);
   if (trimMat.vertexColors) tones(pipeGeo, () => [1, 1, 1]);

   const pipeMesh = new T.SkinnedMesh(pipeGeo, kit.material(trimMat));
   pipeMesh.name = 'HockeySweater_SleeveYokePiping' + (s > 0 ? '_L' : '_R');
   pipeMesh.frustumCulled = false;
   pipeMesh.castShadow = pipeMesh.receiveShadow = true;
   rig.root.add(pipeMesh);
   pipeMesh.bind(new T.Skeleton([upper, elbow]));
  }

  return rootGroup;
 },
};

export default item;
