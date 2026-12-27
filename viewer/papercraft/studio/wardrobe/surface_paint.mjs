// Declarative Multi-Layer Canvas Surface & Artwork Painter (`surface_paint.mjs`).
// Renders BOTH:
//   1) Base Cloth / Tailor Blueprint Mode (unpainted muslin + crisp dashed anchor guides)
//   2) Full Painted Reference Mode from pure declarative JSON `paint` layers —
//      supporting real alpha-cutout openwork crochet/pointelle/lace, rich fabric weaves,
//      strictly bounded outer-leg athletic stripes, organic monarch butterfly wings,
//      seam topstitching, patchwork, motifs, polygons, and varsity text!

import * as T from '../vendor/three.module.min.js';
import { rng } from '../design.mjs';
import { clamp, sin, cos, PI, tau } from '../mesh.mjs';
import { createFabricMaterial, getFabric } from './fabrics.mjs';
import { BASE_CLOTH_TONES, drawBlueprintAnchors, addSubtleFabricGrain, uvToPx, uvRectToPx } from './materials.mjs';

function hexToRgb(hex) {
 const m = /^#?([0-9a-f]{6})$/i.exec(hex || '#cccccc');
 if (!m) return [200, 200, 200];
 const n = parseInt(m[1], 16);
 return [(n >> 16) & 255, (n >> 8) & 255, n & 255];
}
function rgba(hex, a) {
 const [r, g, b] = hexToRgb(hex);
 return `rgba(${r},${g},${b},${clamp(a)})`;
}

// Check whether a layer should apply on this leg/side filter
function matchesSideFilter(layer, sideCtx) {
 const f = layer.sideFilter || 'all';
 if (f === 'all') return true;
 if (!sideCtx) return true;
 // sideCtx.side === 0 is the trouser pelvis/seat mesh: NEVER paint leg-only filters on it!
 if (sideCtx.side === 0) return false;
 if (f === 'left_only' || f === 'outer_front_left') return sideCtx.side > 0;
 if (f === 'right_only' || f === 'outer_front_right') return sideCtx.side < 0;
 return true;
}

// Translate logical `uRange` for outer/inner trouser leg seamlessly:
// On our trouser leg UV: u=0.5 is front, u=0.75 is +X (outer for LEFT leg s=+1),
// u=0.25 is -X (outer for RIGHT leg s=-1), u=0/1 is back!
function resolveURangeForSide(uRange, sideFilter, sideCtx) {
 if (!sideCtx || !sideCtx.side) return uRange || [0, 1];
 if (sideFilter === 'outer_leg') {
  const halfW = uRange ? Math.abs(uRange[1] - uRange[0]) * 0.5 : 0.065;
  const center = sideCtx.side > 0 ? 0.75 : 0.25;
  return [clamp(center - halfW), clamp(center + halfW)];
 }
 if (sideFilter === 'inner_leg') {
  const halfW = uRange ? Math.abs(uRange[1] - uRange[0]) * 0.5 : 0.065;
  const center = sideCtx.side > 0 ? 0.25 : 0.75;
  return [clamp(center - halfW), clamp(center + halfW)];
 }
 return uRange || [0, 1];
}

function drawOpenworkCrochet(c, w, h, layer, baseColor) {
 const style = layer.style || 'diamond_mesh';
 const yarn = layer.yarnColor || layer.color || baseColor || '#a4e3f2';
 const shadow = layer.shadowColor || '#68b2c4';
 const accent = layer.accentColor || '#f5eedc';
 const scale = clamp(Number(layer.scale) || 18, 4, 48);
 const holeRatio = clamp(Number(layer.holeRatio ?? 0.42), 0.12, 0.72);
 const vRange = layer.vRange || [0, 1];
 const yTop = (1 - vRange[1]) * h;
 const yBot = (1 - vRange[0]) * h;

 c.save();
 c.beginPath();
 c.rect(0, yTop, w, yBot - yTop);
 c.clip();

 const cellW = w / scale;
 const cellH = cellW * (layer.aspect ?? 0.92);
 const cols = Math.ceil(w / cellW) + 2;
 const rows = Math.ceil((yBot - yTop) / cellH) + 2;

 if (style === 'diamond_mesh' || style === 'fine_pointelle' || style === 'fishnet') {
  // 1) Base yarn fill across the clipped region
  c.fillStyle = yarn;
  c.fillRect(0, yTop, w, yBot - yTop);

  // 2) Tactile crochet rib courses + fine vertical knit wales across the entire solid yarn field
  //    (ensures tight-stitch crochet ruffles with low holeRatio read as rich yarn rather than flat plastic!)
  c.strokeStyle = rgba(shadow, 0.30);
  c.lineWidth = Math.max(1.2, cellH * 0.09);
  for (let y = yTop; y <= yBot; y += cellH * 0.5) {
   c.beginPath(); c.moveTo(0, y); c.lineTo(w, y); c.stroke();
  }
  const waleStep = Math.max(4, cellW * 0.34);
  for (let x = 0; x <= w; x += waleStep) {
   c.fillStyle = rgba(shadow, 0.13);
   c.fillRect(x, yTop, waleStep * 0.28, yBot - yTop);
   c.fillStyle = rgba('#ffffff', 0.14);
   c.fillRect(x + waleStep * 0.42, yTop, waleStep * 0.22, yBot - yTop);
  }

  // 3) Punch real transparent diamond/oval eyelet holes so real skin peeks through!
  c.save();
  c.globalCompositeOperation = 'destination-out';
  c.fillStyle = '#000000';
  for (let row = -1; row <= rows; row++) {
   const offsetX = (row % 2) * cellW * 0.5;
   const cy = yTop + row * cellH;
   for (let col = -1; col <= cols; col++) {
    const cx = col * cellW + offsetX;
    const rx = cellW * 0.5 * holeRatio * (style === 'fishnet' ? 1.25 : 1.0);
    const ry = cellH * 0.5 * holeRatio * (style === 'fine_pointelle' ? 0.78 : 1.05);
    c.beginPath();
    if (style === 'fine_pointelle') {
     c.ellipse(cx, cy, rx, ry, 0, 0, tau);
    } else {
     // Crisp soft-cornered crochet diamond eyelet
     c.moveTo(cx, cy - ry);
     c.quadraticCurveTo(cx + rx * 0.62, cy - ry * 0.35, cx + rx, cy);
     c.quadraticCurveTo(cx + rx * 0.62, cy + ry * 0.35, cx, cy + ry);
     c.quadraticCurveTo(cx - rx * 0.62, cy + ry * 0.35, cx - rx, cy);
     c.quadraticCurveTo(cx - rx * 0.62, cy - ry * 0.35, cx, cy - ry);
    }
    c.closePath();
    c.fill();
   }
  }
  c.restore();

  // 4) Twisted yarn highlight + shadow rings framing every eyelet so it reads like real yarn!
  for (let row = -1; row <= rows; row++) {
   const offsetX = (row % 2) * cellW * 0.5;
   const cy = yTop + row * cellH;
   for (let col = -1; col <= cols; col++) {
    const cx = col * cellW + offsetX;
    const rx = cellW * 0.5 * holeRatio * 1.04;
    const ry = cellH * 0.5 * holeRatio * (style === 'fine_pointelle' ? 0.82 : 1.08);
    c.strokeStyle = rgba(shadow, 0.55);
    c.lineWidth = Math.max(1.5, cellW * 0.08);
    c.beginPath();
    c.ellipse(cx, cy + 1.2, rx, ry, 0, 0, tau);
    c.stroke();
    c.strokeStyle = rgba('#ffffff', 0.38);
    c.lineWidth = Math.max(1.0, cellW * 0.05);
    c.beginPath();
    c.ellipse(cx, cy - 0.8, rx * 1.06, ry * 1.06, 0, 0, tau);
    c.stroke();
   }
  }
 } else if (style === 'granny_square' || style === 'floral_lace') {
  // Alternating textured solid crochet diamonds and openwork floral doily squares!
  c.clearRect(0, yTop, w, yBot - yTop);
  const d = cellW * 1.25;
  const nX = Math.ceil(w / d) + 2;
  const nY = Math.ceil((yBot - yTop) / d) + 2;
  for (let r = -1; r <= nY; r++) {
   for (let k = -1; k <= nX; k++) {
    const cx = (k + (r % 2) * 0.5) * d;
    const cy = yTop + r * d * 0.5;
    const isSolid = ((k + r) & 1) === 0 && style === 'granny_square';
    const rad = d * 0.48;
    if (isSolid) {
     c.fillStyle = yarn;
     c.beginPath();
     c.moveTo(cx, cy - rad); c.lineTo(cx + rad, cy); c.lineTo(cx, cy + rad); c.lineTo(cx - rad, cy);
     c.closePath();
     c.fill();
     // Yarn stitch grid texture
     c.strokeStyle = rgba(shadow, 0.45);
     c.lineWidth = Math.max(1.5, d * 0.035);
     c.stroke();
     c.strokeStyle = accent;
     c.lineWidth = Math.max(2.0, d * 0.05);
     c.stroke();
    } else {
     // Openwork floral crochet medallion with radiating spokes & clear gaps!
     c.strokeStyle = accent;
     c.lineWidth = Math.max(2.2, d * 0.055);
     c.beginPath();
     c.moveTo(cx, cy - rad); c.lineTo(cx + rad, cy); c.lineTo(cx, cy + rad); c.lineTo(cx - rad, cy);
     c.closePath();
     c.stroke();
     // 8 crochet spokes + center flower petals
     c.lineWidth = Math.max(1.6, d * 0.04);
     for (let p = 0; p < 8; p++) {
      const a = (tau * p) / 8;
      c.beginPath();
      c.moveTo(cx, cy);
      c.lineTo(cx + cos(a) * rad * 0.82, cy + sin(a) * rad * 0.82);
      c.stroke();
      c.fillStyle = accent;
      c.beginPath();
      c.ellipse(cx + cos(a) * rad * 0.36, cy + sin(a) * rad * 0.36, rad * 0.16, rad * 0.10, a, 0, tau);
      c.fill();
     }
     c.fillStyle = yarn;
     c.beginPath(); c.arc(cx, cy, rad * 0.14, 0, tau); c.fill();
    }
   }
  }
 }
 c.restore();
}

function drawWeave(c, w, h, layer, baseColor) {
 const style = layer.style || 'denim_twill';
 const c1 = layer.color || baseColor || '#556677';
 const c2 = layer.color2 || '#dfe6ef';
 const acc = layer.accentColor || '#1e2832';
 const scale = clamp(Number(layer.scale) || 16, 4, 60);
 const r = rng(scale * 19 + style.length * 7);

 c.save();
 if (style === 'denim_twill') {
  c.fillStyle = c1;
  c.fillRect(0, 0, w, h);
  c.strokeStyle = rgba(c2, 0.18);
  c.lineWidth = 2;
  for (let i = -h; i < w + h; i += 6) {
   c.beginPath(); c.moveTo(i, 0); c.lineTo(i + h, h); c.stroke();
  }
  c.globalAlpha = 0.08;
  for (let i = 0; i < 3600; i++) {
   c.fillStyle = r() < 0.5 ? c2 : acc;
   c.fillRect(r() * w, r() * h, 2, 10 + r() * 22);
  }
 } else if (style === 'rib_lines') {
  const step = w / (scale * 3);
  for (let x = 0; x < w; x += step) {
   c.fillStyle = rgba(acc, 0.14);
   c.fillRect(x, 0, step * 0.35, h);
   c.fillStyle = rgba('#ffffff', 0.10);
   c.fillRect(x + step * 0.45, 0, step * 0.25, h);
  }
 } else if (style === 'plaid' || style === 'gingham') {
  const cell = w / scale;
  c.fillStyle = c1;
  c.fillRect(0, 0, w, h);
  c.fillStyle = rgba(c2, style === 'gingham' ? 0.52 : 0.45);
  for (let x = 0; x < w; x += cell * 2) c.fillRect(x, 0, cell, h);
  for (let y = 0; y < h; y += cell * 2) c.fillRect(0, y, w, cell);
  if (style === 'plaid') {
   c.fillStyle = rgba(acc, 0.55);
   for (let x = cell * 0.4; x < w; x += cell * 2) c.fillRect(x, 0, cell * 0.14, h);
   for (let y = cell * 0.4; y < h; y += cell * 2) c.fillRect(0, y, w, cell * 0.14);
  }
 } else if (style === 'tweed_boucle') {
  const cell = w / scale;
  c.fillStyle = c2;
  c.fillRect(0, 0, w, h);
  for (let x = 0; x < w; x += cell) {
   c.fillStyle = rgba(c1, 0.72);
   c.fillRect(x, 0, cell * 0.42, h);
   c.fillStyle = rgba(acc, 0.55);
   c.fillRect(x + cell * 0.62, 0, cell * 0.10, h);
  }
  for (let y = 0; y < h; y += cell) {
   c.fillStyle = rgba(c1, 0.66);
   c.fillRect(0, y, w, cell * 0.42);
   c.fillStyle = rgba(acc, 0.50);
   c.fillRect(0, y + cell * 0.62, w, cell * 0.10);
  }
  for (let i = 0; i < 4500; i++) {
   c.fillStyle = r() < 0.45 ? c2 : (r() < 0.75 ? c1 : acc);
   c.fillRect(r() * w, r() * h, 2 + r() * 5, 2 + r() * 5);
  }
 } else if (style === 'leopard' || style === 'mohair_fuzz') {
  c.fillStyle = c1;
  c.fillRect(0, 0, w, h);
  if (style === 'leopard') {
   const count = Math.round(scale * 14);
   for (let i = 0; i < count; i++) {
    const cx = r() * w, cy = r() * h;
    const rad = (w / scale) * (0.18 + r() * 0.24);
    // Warm honey center + broken charcoal C-rosette lobes
    c.fillStyle = rgba(c2, 0.72);
    c.beginPath(); c.ellipse(cx, cy, rad * 0.85, rad * 0.68, r() * PI, 0, tau); c.fill();
    const lobes = 3 + Math.floor(r() * 3);
    c.fillStyle = acc;
    for (let l = 0; l < lobes; l++) {
     const a = (tau * l) / lobes + (r() - 0.5) * 0.6;
     c.beginPath();
     c.ellipse(cx + cos(a) * rad * 0.68, cy + sin(a) * rad * 0.68, rad * (0.28 + r() * 0.2), rad * (0.16 + r() * 0.14), a + PI * 0.5, 0, tau);
     c.fill();
    }
   }
  }
  // Brushed fuzzy mohair strokes
  c.globalAlpha = 0.26;
  for (let i = 0; i < 5500; i++) {
   const x = r() * w, y = r() * h;
   c.strokeStyle = r() < 0.5 ? c2 : acc;
   c.lineWidth = 1.4;
   c.beginPath(); c.moveTo(x, y); c.lineTo(x + (r() - 0.5) * 14, y + 6 + r() * 14); c.stroke();
  }
 } else if (style === 'crinkle_gauze') {
  c.fillStyle = c1;
  c.fillRect(0, 0, w, h);
  for (let x = 0; x < w; x += 6) {
   const ph = r() * tau;
   c.strokeStyle = rgba(r() < 0.5 ? c2 : acc, 0.22);
   c.lineWidth = 2.5;
   c.beginPath();
   for (let y = 0; y <= h; y += 24) {
    const ox = x + sin(y * 0.03 + ph) * 5;
    if (y === 0) c.moveTo(ox, y); else c.lineTo(ox, y);
   }
   c.stroke();
  }
 } else if (style === 'checkerboard') {
  const cell = w / scale;
  for (let y = 0; y < h; y += cell) {
   for (let x = 0; x < w; x += cell) {
    const odd = (Math.floor(x / cell) + Math.floor(y / cell)) & 1;
    c.fillStyle = odd ? c1 : c2;
    c.fillRect(x, y, cell + 1, cell + 1);
   }
  }
 } else if (style === 'tie_dye') {
  c.fillStyle = c1;
  c.fillRect(0, 0, w, h);
  for (let i = 0; i < 24; i++) {
   const cx = r() * w, cy = r() * h, rad = w * (0.08 + r() * 0.20);
   const g = c.createRadialGradient(cx, cy, 2, cx, cy, rad);
   g.addColorStop(0, rgba(i % 2 === 0 ? c2 : acc, 0.72));
   g.addColorStop(1, rgba(c1, 0));
   c.fillStyle = g;
   c.beginPath(); c.arc(cx, cy, rad, 0, tau); c.fill();
  }
 }
 c.restore();
}

// Rich organic Monarch / Swallowtail Butterfly Wing Artwork Generator!
// Maps cleanly around cylindrical garment UVs (u=0.5 front, u=0.25 right, u=0.75 left, u=0/1 back)
// Supports `mode: "dress"` (default) and `mode: "sleeve_wing"` (for flutter shoulder capelets!)
function drawButterflyWing(c, w, h, layer) {
 const primary = layer.primaryColor || '#ef4c16';     // vivid flame orange-red
 const secondary = layer.secondaryColor || '#f79c1d'; // warm monarch amber
 const tip = layer.tipColor || '#ffd94a';             // bright golden-yellow lower wing cells
 const border = layer.borderColor || '#151218';       // deep velvety butterfly black
 const vein = layer.veinColor || '#17131a';
 const dotCol = layer.dotColor || '#fffdf7';
 const asymmetric = layer.asymmetricSweep !== false;
 const mode = layer.mode || 'dress';
 const topBorder = layer.topBorder === true; // default false so one-shoulder necklines don't get a flat black collar bar!

 c.save();
 // 1) Deep velvety black base (so every seam, neckline, and scalloped edge reads as rich butterfly border!)
 c.fillStyle = border;
 c.fillRect(0, 0, w, h);

 if (mode === 'sleeve_wing') {
  // Dedicated Monarch Butterfly Wing Capelet layout for flutter_sleeve:
  // Bold golden-amber radiating cells fanning from shoulder top (y=0) into a spotted black wing edge (y=h)!
  const cellCount = 4;
  for (let i = 0; i < cellCount; i++) {
   const t = (i + 0.5) / cellCount;
   const x0 = w * (0.14 + t * 0.72);
   const x1 = w * (0.08 + t * 0.84);
   const cellW = w * 0.16;
   const g = c.createLinearGradient(x0, h * 0.04, x1, h * 0.72);
   g.addColorStop(0.0, primary);
   g.addColorStop(0.4, secondary);
   g.addColorStop(1.0, tip);
   c.fillStyle = g;
   c.beginPath();
   c.moveTo(x0 - cellW * 0.35, h * 0.03);
   c.quadraticCurveTo(x1 - cellW * 0.58, h * 0.42, x1 - cellW * 0.36, h * 0.70);
   c.quadraticCurveTo(x1, h * 0.78, x1 + cellW * 0.36, h * 0.70);
   c.quadraticCurveTo(x1 + cellW * 0.58, h * 0.42, x0 + cellW * 0.35, h * 0.03);
   c.closePath();
   c.fill();
   c.strokeStyle = vein;
   c.lineWidth = Math.max(8, w * 0.016);
   c.stroke();
  }
  // Organic cream-white spots along the lower scalloped flutter wing border
  const rS = rng(73);
  c.fillStyle = dotCol;
  for (let i = 0; i < 14; i++) {
   const x = w * (0.06 + (i / 13) * 0.88);
   const y = h * (0.81 + (i % 2) * 0.085 + (rS() - 0.5) * 0.02);
   c.beginPath();
   c.ellipse(x, y, w * (0.020 + rS() * 0.012), h * (0.026 + rS() * 0.014), (rS() - 0.5) * 0.5, 0, tau);
   c.fill();
  }
  c.restore();
  return;
 }

 // 2) Upper Forewing glowing flame-orange-to-gold sweeping panels (bust & torso)
 //    Painted across front (u=0.5) & wrapping cleanly around back (u=0/1)
 const centers = asymmetric ? [0.52, 0.02, 1.02] : [0.50, 0.00, 1.00];
 for (const uCenter of centers) {
  const cx = uCenter * w;
  const isFront = Math.abs(uCenter - 0.5) < 0.2;

  // Upper vibrant flame-orange forewing cell band (chest / bust region: y ~ 0.12h .. 0.44h)
  const foreCells = [
   { dx: -0.15, dy: 0.13, rx: 0.11, ry: 0.048, ang: -0.34, colA: secondary, colB: tip },
   { dx: -0.05, dy: 0.20, rx: 0.13, ry: 0.050, ang: -0.22, colA: primary,   colB: secondary },
   { dx:  0.05, dy: 0.28, rx: 0.16, ry: 0.058, ang: -0.08, colA: primary,   colB: '#ff6d1f' },
   { dx:  0.03, dy: 0.37, rx: 0.17, ry: 0.054, ang:  0.06, colA: primary,   colB: secondary },
   { dx: -0.11, dy: 0.33, rx: 0.12, ry: 0.050, ang: -0.18, colA: secondary, colB: tip },
  ];
  for (const cell of foreCells) {
   const x = cx + cell.dx * w;
   const y = cell.dy * h;
   const grad = c.createLinearGradient(x - cell.rx * w, y, x + cell.rx * w, y);
   grad.addColorStop(0, cell.colA);
   grad.addColorStop(1, cell.colB);
   c.save();
   c.translate(x, y);
   c.rotate(cell.ang);
   c.fillStyle = grad;
   c.beginPath();
   c.ellipse(0, 0, cell.rx * w, cell.ry * h, 0, 0, tau);
   c.fill();
   c.strokeStyle = vein;
   c.lineWidth = Math.max(5, w * 0.010);
   c.stroke();
   c.restore();
  }

  // Lower Hindwing dramatic radiating golden-amber-to-sunflower fan rays (waist down to hem!)
  const rayOriginX = cx + (isFront ? 0.14 : -0.04) * w;
  const rayOriginY = 0.43 * h;
  const rayCount = 8;
  for (let i = 0; i < rayCount; i++) {
   const t = i / (rayCount - 1);
   const angle = 0.35 + t * 2.15;
   const len = h * (0.45 + 0.12 * sin(t * PI));
   const spread = 0.11;
   const x1 = rayOriginX + cos(angle - spread) * len * 0.14;
   const y1 = rayOriginY + sin(angle - spread) * len * 0.14;
   const x2 = rayOriginX + cos(angle - spread * 0.92) * len;
   const y2 = rayOriginY + sin(angle - spread * 0.92) * len;
   const x3 = rayOriginX + cos(angle + spread * 0.92) * len;
   const y3 = rayOriginY + sin(angle + spread * 0.92) * len;
   const x4 = rayOriginX + cos(angle + spread) * len * 0.14;
   const y4 = rayOriginY + sin(angle + spread) * len * 0.14;

   const g = c.createLinearGradient(rayOriginX, rayOriginY, (x2 + x3) * 0.5, (y2 + y3) * 0.5);
   g.addColorStop(0.0, primary);
   g.addColorStop(0.32, secondary);
   g.addColorStop(0.84, tip);
   g.addColorStop(1.0, '#ffe878');

   c.fillStyle = g;
   c.beginPath();
   c.moveTo(x1, y1);
   c.quadraticCurveTo((x1 + x2) * 0.52, (y1 + y2) * 0.48, x2, y2);
   c.quadraticCurveTo((x2 + x3) * 0.5, (y2 + y3) * 0.5 + h * 0.025, x3, y3);
   c.quadraticCurveTo((x3 + x4) * 0.48, (y3 + y4) * 0.52, x4, y4);
   c.closePath();
   c.fill();

   // Crisp bold black tapering wing veins between golden cells!
   c.strokeStyle = vein;
   c.lineWidth = Math.max(8, w * 0.015);
   c.lineJoin = 'round';
   c.stroke();
  }
 }

 // 3) Iconic velvety black outer wing border along scalloped hem (and optional top border)
 const hemBorderH = h * 0.12;
 c.fillStyle = border;
 c.fillRect(0, h - hemBorderH, w, hemBorderH);
 if (topBorder) c.fillRect(0, 0, w, h * 0.085);

 // Double staggered rows of organic creamy-white butterfly border spots along hem!
 const r = rng(42);
 c.fillStyle = dotCol;
 for (let i = 0; i < 32; i++) {
  const x = (i + 0.5 + (r() - 0.5) * 0.25) * (w / 32);
  const rx = w * (0.008 + r() * 0.0055);
  const ry = h * (0.011 + r() * 0.0065);
  c.beginPath();
  c.ellipse(x, h - hemBorderH * 0.36 + (i % 2) * 7 + (r() - 0.5) * 4, rx, ry, (r() - 0.5) * 0.45, 0, tau);
  c.fill();
  if (i % 2 === 0) {
   c.beginPath();
   c.ellipse(x + w / 64, h - hemBorderH * 0.72 + (r() - 0.5) * 5, rx * 0.82, ry * 0.78, (r() - 0.5) * 0.35, 0, tau);
   c.fill();
  }
  if (topBorder && i % 2 === 1) {
   c.beginPath();
   c.ellipse(x, h * 0.044 + (i % 3) * 4, rx * 0.85, ry * 0.80, 0, 0, tau);
   c.fill();
  }
 }
 // Organic diagonal-edge cream spots near upper chest margin (matches monarch forewing tips!)
 const upperSpots = [
  [0.44, 0.08, 0.016, 0.012, -0.35],
  [0.54, 0.11, 0.014, 0.010, -0.25],
  [0.64, 0.15, 0.018, 0.012, -0.15],
  [0.36, 0.06, 0.015, 0.011, -0.45],
 ];
 for (const [su, sv, rx, ry, ang] of upperSpots) {
  c.fillStyle = dotCol;
  c.beginPath();
  c.ellipse(su * w, sv * h, rx * w, ry * h, ang, 0, tau);
  c.fill();
 }
 // Additional dramatic white spots along the ruched side edge (u ≈ 0.72..0.78)
 for (let j = 0; j < 10; j++) {
  const x = w * (0.725 + (j % 2) * 0.028);
  const y = h * (0.14 + j * 0.075);
  c.fillStyle = border;
  c.beginPath(); c.arc(x, y, w * 0.022, 0, tau); c.fill();
  c.fillStyle = dotCol;
  c.beginPath(); c.ellipse(x, y, w * 0.009, h * 0.012, 0.2, 0, tau); c.fill();
 }
 c.restore();
}

function drawMotif(c, w, h, layer, sideCtx) {
 if (!matchesSideFilter(layer, sideCtx)) return;
 let u = layer.u ?? 0.5;
 const v = layer.v ?? 0.5;
 // Support outer_leg / outer_front_left automatic mirroring for left/right trouser legs
 if (layer.sideFilter === 'outer_leg' && sideCtx?.side) {
  const baseU = (layer.u !== undefined && layer.u > 0.5 && layer.u < 0.95) ? layer.u : 0.72;
  u = sideCtx.side > 0 ? baseU : (1 - baseU);
 } else if (layer.sideFilter === 'outer_front_left' && sideCtx?.side) {
  if (sideCtx.side < 0) return;
  u = (layer.u !== undefined && layer.u >= 0.50 && layer.u <= 0.85) ? layer.u : 0.68;
 } else if (layer.sideFilter === 'outer_front_right' && sideCtx?.side) {
  if (sideCtx.side > 0) return;
  u = (layer.u !== undefined && layer.u >= 0.15 && layer.u <= 0.50) ? layer.u : 0.32;
 }
 const { x, y } = uvToPx(u, v, w, h);
 const sz = (layer.size ?? 0.06) * Math.min(w, h);
 const col = layer.color || '#ffffff';
 const shape = layer.shape || 'star';

 c.save();
 c.translate(x, y);
 if (layer.rotation) c.rotate((layer.rotation * PI) / 180);
 c.fillStyle = col;
 c.strokeStyle = layer.strokeColor || col;
 c.lineWidth = layer.strokeWidth || Math.max(2, sz * 0.06);

 if (shape === 'trefoil') {
  // Classic 3-leaf athletic crest with 3 crisp horizontal bars cut across bottom!
  for (const ang of [-0.62, 0, 0.62]) {
   c.save();
   c.rotate(ang);
   c.beginPath();
   c.ellipse(0, -sz * 0.22, sz * 0.24, sz * 0.50, 0, 0, tau);
   c.fill();
   c.restore();
  }
  // Cut 3 subtle horizontal bars through the lower half of the trefoil
  c.fillStyle = layer.cutColor || layer.bgColor || '#535b43';
  for (let b = 0; b < 3; b++) {
   c.fillRect(-sz * 0.8, sz * (-0.06 + b * 0.14), sz * 1.6, sz * 0.055);
  }
 } else if (shape === 'heart') {
  c.beginPath();
  c.moveTo(0, sz * 0.42);
  c.bezierCurveTo(-sz * 0.68, sz * 0.05, -sz * 0.62, -sz * 0.55, 0, -sz * 0.16);
  c.bezierCurveTo(sz * 0.62, -sz * 0.55, sz * 0.68, sz * 0.05, 0, sz * 0.42);
  c.fill();
  if (layer.strokeColor) c.stroke();
 } else if (shape === 'star') {
  c.beginPath();
  for (let i = 0; i < 10; i++) {
   const r = i % 2 === 0 ? sz * 0.5 : sz * 0.22;
   const a = (PI * i) / 5 - PI / 2;
   if (i === 0) c.moveTo(cos(a) * r, sin(a) * r); else c.lineTo(cos(a) * r, sin(a) * r);
  }
  c.closePath();
  c.fill();
  if (layer.strokeColor) c.stroke();
 } else if (shape === 'flower') {
  for (let i = 0; i < 6; i++) {
   const a = (tau * i) / 6;
   c.beginPath();
   c.ellipse(cos(a) * sz * 0.28, sin(a) * sz * 0.28, sz * 0.22, sz * 0.15, a, 0, tau);
   c.fill();
  }
  c.fillStyle = layer.centerColor || '#ffd24c';
  c.beginPath(); c.arc(0, 0, sz * 0.18, 0, tau); c.fill();
 } else if (shape === 'jock_tag') {
  c.fillStyle = col;
  c.fillRect(-sz * 0.7, -sz * 0.42, sz * 1.4, sz * 0.84);
  c.strokeStyle = layer.strokeColor || '#222026';
  c.lineWidth = Math.max(2, sz * 0.06);
  c.strokeRect(-sz * 0.62, -sz * 0.34, sz * 1.24, sz * 0.68);
  c.fillStyle = layer.strokeColor || '#222026';
  c.fillRect(-sz * 0.48, -sz * 0.16, sz * 0.28, sz * 0.32);
  c.fillRect(-sz * 0.10, -sz * 0.12, sz * 0.56, sz * 0.08);
  c.fillRect(-sz * 0.10,  sz * 0.06, sz * 0.42, sz * 0.08);
 } else if (shape === 'butterfly') {
  for (const s of [-1, 1]) {
   c.beginPath();
   c.ellipse(s * sz * 0.28, -sz * 0.14, sz * 0.30, sz * 0.22, s * -0.35, 0, tau);
   c.ellipse(s * sz * 0.22,  sz * 0.18, sz * 0.22, sz * 0.16, s * 0.35, 0, tau);
   c.fill();
  }
  c.fillStyle = layer.strokeColor || '#1a151d';
  c.fillRect(-sz * 0.05, -sz * 0.30, sz * 0.10, sz * 0.62);
 }
 c.restore();
}

function drawStripeBand(c, w, h, layer, sideCtx) {
 if (!matchesSideFilter(layer, sideCtx)) return;
 const orient = layer.orientation || 'horizontal';
 const uRange = resolveURangeForSide(layer.uRange, layer.sideFilter, sideCtx);
 const vRange = layer.vRange || [0, 1];
 const count = clamp(Math.round(layer.count ?? 3), 1, 12);
 const gapRatio = clamp(Number(layer.gapRatio ?? 0.45), 0.1, 0.85);
 const col = layer.color || '#f4f2ec';
 const rect = uvRectToPx([uRange[0], vRange[0], uRange[1], vRange[1]], w, h);

 c.save();
 c.fillStyle = col;
 if (orient === 'vertical') {
  const totalSlots = count + (count - 1) * gapRatio;
  const stripeW = rect.w / totalSlots;
  const gapW = stripeW * gapRatio;
  for (let i = 0; i < count; i++) {
   const sx = rect.x + i * (stripeW + gapW);
   c.fillRect(sx, rect.y, stripeW, rect.h);
   if (layer.edgeColor) {
    c.strokeStyle = layer.edgeColor;
    c.lineWidth = Math.max(1, stripeW * 0.08);
    c.strokeRect(sx, rect.y, stripeW, rect.h);
   }
  }
 } else {
  const totalSlots = count + (count - 1) * gapRatio;
  const stripeH = rect.h / totalSlots;
  const gapH = stripeH * gapRatio;
  for (let i = 0; i < count; i++) {
   const sy = rect.y + i * (stripeH + gapH);
   c.fillRect(rect.x, sy, rect.w, stripeH);
   if (layer.edgeColor) {
    c.strokeStyle = layer.edgeColor;
    c.lineWidth = Math.max(1, stripeH * 0.08);
    c.strokeRect(rect.x, sy, rect.w, stripeH);
   }
  }
 }
 c.restore();
}

function drawSeamLines(c, w, h, layer) {
 const lines = layer.lines || [];
 c.save();
 for (const ln of lines) {
  const a = uvToPx(ln.from[0], ln.from[1], w, h);
  const b = uvToPx(ln.to[0], ln.to[1], w, h);
  if (layer.fadeWidth && layer.fadeColor) {
   c.strokeStyle = rgba(layer.fadeColor, 0.42);
   c.lineWidth = layer.fadeWidth * w;
   c.setLineDash([]);
   c.beginPath(); c.moveTo(a.x, a.y); c.lineTo(b.x, b.y); c.stroke();
  }
  c.strokeStyle = layer.color || '#d8b06c';
  c.lineWidth = Math.max(1.5, (layer.width ?? 0.003) * w);
  if (layer.dashed !== false) c.setLineDash([8, 5]); else c.setLineDash([]);
  c.beginPath(); c.moveTo(a.x, a.y); c.lineTo(b.x, b.y); c.stroke();
 }
 c.restore();
}

function drawTextLayer(c, w, h, layer, anchors) {
 const txt = String(layer.value ?? '').trim();
 if (!txt) return;
 let cx = (layer.u ?? 0.5) * w;
 let cy = (1 - (layer.v ?? 0.55)) * h;
 let fontSize = (layer.size ?? 0.12) * h;

 if (layer.anchor && anchors?.[layer.anchor]?.uvBox) {
  const r = uvRectToPx(anchors[layer.anchor].uvBox, w, h);
  cx = r.x + r.w * 0.5;
  cy = r.y + r.h * 0.5;
  fontSize = Math.min(r.h * 0.78, (r.w / Math.max(1, txt.length * 0.62)));
 }

 c.save();
 const weight = layer.style === 'serif' ? '900' : '900';
 const family = layer.style === 'serif' ? 'Georgia, serif' : 'Impact, "Arial Black", sans-serif';
 c.font = `${weight} ${Math.round(fontSize)}px ${family}`;
 c.textAlign = 'center';
 c.textBaseline = 'middle';
 if (layer.outlineColor) {
  c.strokeStyle = layer.outlineColor;
  c.lineWidth = Math.max(4, fontSize * (layer.outlineWidth ?? 0.14));
  c.lineJoin = 'round';
  c.strokeText(txt, cx, cy);
 }
 c.fillStyle = layer.color || '#c42428';
 c.fillText(txt, cx, cy);
 c.restore();
}

// Render a declarative `slate-garment-v1` zone onto an HTML5 2D Canvas (returns `{ canvas, hasAlphaCutout }` or `null` when headless/solid).
export function renderDeclarativeZoneCanvas(spec, zoneName, opts = {}) {
 if (typeof document === 'undefined') return null;
 const {
  renderMode = 'painted',
  uvWidth = 1024,
  uvHeight = 1024,
  sideCtx = null,
  forceCanvas = false,
 } = opts;

 const zoneDef = spec.zones?.[zoneName] || { fabric: 'jersey_cotton', color: '#e6ded2' };
 const fabric = getFabric(zoneDef.fabric || 'jersey_cotton');
 const isBase = renderMode === 'base' || renderMode === 'blueprint';
 const baseColor = isBase
  ? (BASE_CLOTH_TONES[zoneName] || '#eae3d7')
  : (zoneDef.color || '#e6ded2');

 const layers = (!isBase && Array.isArray(spec.paint?.[zoneName])) ? spec.paint[zoneName] : [];
 const hasBlueprintAnchors = renderMode === 'blueprint' &&
  Object.values(spec.anchors || {}).some(a => a && a.zone === zoneName);
 const isOpenworkFabric = ['crochet', 'crochet_granny', 'pointelle_knit', 'lace', 'tulle'].includes(fabric.id);

 if (!forceCanvas && !hasBlueprintAnchors && layers.length === 0 && (isBase || !isOpenworkFabric)) {
  return null;
 }

 const canvas = document.createElement('canvas');
 canvas.width = uvWidth;
 canvas.height = uvHeight;
 const c = canvas.getContext('2d');

 c.fillStyle = baseColor;
 c.fillRect(0, 0, uvWidth, uvHeight);

 let hasAlphaCutout = false;

 if (isBase) {
  addSubtleFabricGrain(c, uvWidth, uvHeight, 0.045, 13 + zoneName.length);
  if (renderMode === 'blueprint') {
   drawBlueprintAnchors(c, uvWidth, uvHeight, zoneName, spec.anchors || {}, 1.0, sideCtx);
  }
 } else {
  const hasExplicitOpenwork = layers.some(l => l.type === 'openwork_crochet');
  if (isOpenworkFabric && !hasExplicitOpenwork) {
   const defaultStyle = fabric.id === 'pointelle_knit' ? 'fine_pointelle'
    : (fabric.id === 'crochet_granny' ? 'granny_square'
    : (fabric.id === 'lace' ? 'floral_lace'
    : (fabric.id === 'tulle' ? 'fishnet' : 'diamond_mesh')));
   drawOpenworkCrochet(c, uvWidth, uvHeight, {
    style: defaultStyle,
    yarnColor: baseColor,
    scale: fabric.id === 'pointelle_knit' ? 22 : 16,
    holeRatio: fabric.id === 'tulle' ? 0.56 : 0.40,
   }, baseColor);
   hasAlphaCutout = true;
  }

  for (const layer of layers) {
   if (!layer || typeof layer !== 'object') continue;
   const t = layer.type;
   if (t === 'solid') {
    c.fillStyle = layer.color || baseColor;
    c.fillRect(0, 0, uvWidth, uvHeight);
   } else if (t === 'gradient') {
    const dir = layer.direction || 'vertical';
    const g = dir === 'horizontal'
     ? c.createLinearGradient(0, 0, uvWidth, 0)
     : (dir === 'diagonal'
      ? c.createLinearGradient(0, 0, uvWidth, uvHeight)
      : c.createLinearGradient(0, 0, 0, uvHeight));
    for (const [stop, col] of (layer.stops || [[0, baseColor], [1, '#ffffff']])) {
     g.addColorStop(clamp(Number(stop)), col);
    }
    c.fillStyle = g;
    c.fillRect(0, 0, uvWidth, uvHeight);
   } else if (t === 'openwork_crochet') {
    drawOpenworkCrochet(c, uvWidth, uvHeight, layer, baseColor);
    hasAlphaCutout = true;
   } else if (t === 'weave') {
    drawWeave(c, uvWidth, uvHeight, layer, baseColor);
   } else if (t === 'butterfly_wing') {
    drawButterflyWing(c, uvWidth, uvHeight, layer);
   } else if (t === 'stripe_band') {
    drawStripeBand(c, uvWidth, uvHeight, layer, sideCtx);
   } else if (t === 'seam_lines') {
    drawSeamLines(c, uvWidth, uvHeight, layer);
   } else if (t === 'motif') {
    drawMotif(c, uvWidth, uvHeight, layer, sideCtx);
   } else if (t === 'text') {
    drawTextLayer(c, uvWidth, uvHeight, layer, spec.anchors || {});
   } else if (t === 'polygon') {
    if (!matchesSideFilter(layer, sideCtx) || !Array.isArray(layer.points) || layer.points.length < 3) continue;
    c.save();
    c.globalAlpha = clamp(layer.alpha ?? 1);
    c.beginPath();
    layer.points.forEach((pt, idx) => {
     const px = uvToPx(pt[0], pt[1], uvWidth, uvHeight);
     if (idx === 0) c.moveTo(px.x, px.y); else c.lineTo(px.x, px.y);
    });
    c.closePath();
    if (layer.fill) { c.fillStyle = layer.fill; c.fill(); }
    if (layer.stroke) { c.strokeStyle = layer.stroke; c.lineWidth = Math.max(2, (layer.strokeWidth ?? 0.005) * uvWidth); c.stroke(); }
    c.restore();
   } else if (t === 'circle' || t === 'ellipse') {
    if (!matchesSideFilter(layer, sideCtx)) continue;
    const px = uvToPx(layer.u ?? 0.5, layer.v ?? 0.5, uvWidth, uvHeight);
    c.save();
    c.globalAlpha = clamp(layer.alpha ?? 1);
    c.beginPath();
    c.ellipse(px.x, px.y, (layer.rx ?? layer.r ?? 0.04) * uvWidth, (layer.ry ?? layer.r ?? 0.04) * uvHeight, ((layer.rotation ?? 0) * PI) / 180, 0, tau);
    if (layer.fill) { c.fillStyle = layer.fill; c.fill(); }
    if (layer.stroke) { c.strokeStyle = layer.stroke; c.lineWidth = Math.max(2, (layer.strokeWidth ?? 0.004) * uvWidth); c.stroke(); }
    c.restore();
   }
  }

  // Subtle woven micro-grain so painted cloth reads as real tactile textile
  if (!fabric.pbr?.clearcoat) {
   if (hasAlphaCutout) {
    c.save();
    c.globalCompositeOperation = 'source-atop';
    addSubtleFabricGrain(c, uvWidth, uvHeight, 0.065, 29 + zoneName.length);
    c.restore();
   } else {
    addSubtleFabricGrain(c, uvWidth, uvHeight, 0.048, 29 + zoneName.length);
   }
  }
 }

 return { canvas, hasAlphaCutout };
}

// Build the Three.js Material for a declarative `slate-garment-v1` zone!
// Automatically handles 'base', 'blueprint', and 'painted' render modes AND
// per-leg `sideCtx` for automatic outer-seam stripes/crests!
export function buildDeclarativeZoneMaterial(spec, zoneName, opts = {}) {
 const {
  renderMode = 'painted',
  uvWidth = 1024,
  uvHeight = 1024,
  sideCtx = null,
  vertexColors = true,
 } = opts;

 const zoneDef = spec.zones?.[zoneName] || { fabric: 'jersey_cotton', color: '#e6ded2' };
 const fabric = getFabric(zoneDef.fabric || 'jersey_cotton');
 const isBase = renderMode === 'base' || renderMode === 'blueprint';
 const baseColor = isBase
  ? (BASE_CLOTH_TONES[zoneName] || '#eae3d7')
  : (zoneDef.color || '#e6ded2');

 const rendered = renderDeclarativeZoneCanvas(spec, zoneName, { renderMode, uvWidth, uvHeight, sideCtx });
 if (!rendered) {
  const matExtra = isBase && fabric.pbr?.transparent
   ? { color: '#f0eae2', opacity: 0.65, transparent: true }
   : (isBase && fabric.pbr?.alphaTest ? { alphaTest: 0 } : {});
  return createFabricMaterial(fabric.id, {
   color: baseColor,
   vertexColors,
   ...matExtra,
  });
 }

 const tex = new T.CanvasTexture(rendered.canvas);
 tex.colorSpace = T.SRGBColorSpace;
 tex.wrapS = T.RepeatWrapping;
 tex.wrapT = T.ClampToEdgeWrapping;
 tex.anisotropy = 4;

 const matExtra = {};
 if (isBase) {
  matExtra.alphaTest = 0;
  if (fabric.pbr?.transparent) {
   matExtra.transparent = true;
   matExtra.opacity = 0.65;
  }
 } else if (rendered.hasAlphaCutout) {
  matExtra.alphaTest = 0.28;
  matExtra.side = T.DoubleSide;
 }

 return createFabricMaterial(fabric.id, {
  map: tex,
  vertexColors,
  ...matExtra,
 });
}
