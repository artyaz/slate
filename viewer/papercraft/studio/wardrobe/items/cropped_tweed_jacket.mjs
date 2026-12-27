// Amerie's Emerald Bouclé Tweed Cropped Jacket (Heartbreak High S2E8)
// 90s Clueless / Parisian-mod tailored cropped emerald & ivory bouclé tweed blazer
// with oversized sculpted ivory-white satin wide lapel collar, 3 jeweled crystal flower
// buttons, structured cropped boxy waist, and tailored long tweed sleeves.

import * as T from '../../vendor/three.module.min.js';
import { clamp, sin, cos, PI, tau, group } from '../../mesh.mjs';
import { grid, profile, smooth, tones } from '../../surface.mjs';
import { rng } from '../../design.mjs';
import { addSubtleFabricGrain } from '../materials.mjs';

const FIT_PROFILE = {
 mode: 'structured',
 ease: 0.028,
 waistBridge: 0.34,
 bustBridge: 0.56,
 summary: 'Structured boxy-tailored cropped waist · fitted long sleeves',
};

// Bodice hem & deep tailored V-neckline curve in torso (u, v) space
// u = 0.5 is center front, u = 0.25/0.75 sides, u = 0/1 center back.
function bodiceVBottom(u) {
 const du = Math.abs(u - 0.5);
 // Crisp horizontal tailored crop above navel, subtle 0.006 lift toward sides/back
 return 0.376 + 0.006 * smooth((du - 0.08) / 0.24);
}

function bodiceVTop(u) {
 const du = Math.abs(u - 0.5);
 // Crisp, sharp tailored blazer V-neck hugging close to neck sides (du = 0.112)
 // and plunging straight down to v = 0.618 right above the top crystal button!
 const duNeck = 0.112;
 if (du < duNeck) {
  const f = clamp(du / duNeck, 0, 1);
  return 0.618 + (0.922 - 0.618) * Math.pow(f, 0.92);
 }
 return 0.922 - 0.010 * smooth((du - 0.14) / 0.24);
}

// ---------------------------------------------------------------------------
// Procedural Chanel-style Emerald & Ivory Woven Bouclé Tweed Painter
// Seamlessly tiles horizontally across u=0..1 and matches physical check scale
// across both torso (`primary`) and sleeves (`sleeves`).
// ---------------------------------------------------------------------------
function paintBoucleTweed(c, w, h, opts = {}) {
 const {
  cols = 18,
  rows = 6,
  seed = 407,
  baseIvory = '#f6f3ec',
  emeraldMain = '#0e804b',
  emeraldBright = '#19a362',
  emeraldDeep = '#085631',
  charcoalForest = '#12261c',
  isTorso = false,
 } = opts;

 const r = rng(seed);
 const cellW = w / cols;
 const cellH = h / rows;

 // Helper for seamless horizontal wrapping across u=0 / u=1 seam
 function fillRectWrap(x, y, rw, rh) {
  c.fillRect(x, y, rw, rh);
  if (x < 0) c.fillRect(x + w, y, rw, rh);
  if (x + rw > w) c.fillRect(x - w, y, rw, rh);
 }

 // 1) Warm ivory-cream woven yarn ground with subtle warp/weft slubbing
 c.fillStyle = baseIvory;
 c.fillRect(0, 0, w, h);

 const yarnPitchX = Math.max(3, cellW / 18);
 const yarnPitchY = Math.max(3, cellH / 18);

 for (let y = 0; y < h; y += yarnPitchY) {
  const shade = r() < 0.48 ? '#fbf9f4' : (r() < 0.72 ? '#ede8de' : '#e4ded2');
  c.fillStyle = shade;
  c.globalAlpha = 0.58;
  c.fillRect(0, y, w, yarnPitchY * (0.55 + r() * 0.35));
 }
 for (let x = 0; x < w; x += yarnPitchX) {
  const shade = r() < 0.5 ? '#fcfaf5' : '#e6e0d4';
  c.fillStyle = shade;
  c.globalAlpha = 0.44;
  c.fillRect(x, 0, yarnPitchX * (0.5 + r() * 0.35), h);
 }
 c.globalAlpha = 1.0;

 // 2) Crisp charcoal-forest secondary window-check accent threads bisecting ivory windows
 c.save();
 for (let col = 0; col < cols; col++) {
  const wx = (col + 0.02) * cellW;
  for (let y = 0; y < h; y += yarnPitchY * 1.35) {
   const dash = ((Math.floor(y / (yarnPitchY * 1.35)) + col) % 2 === 0);
   c.fillStyle = dash ? charcoalForest : '#244535';
   c.globalAlpha = dash ? 0.66 : 0.30;
   fillRectWrap(wx + (r() - 0.5) * 1.6, y, Math.max(2.0, cellW * 0.040), yarnPitchY * 1.15);
  }
 }
 for (let row = 0; row < rows; row++) {
  const wy = (row + 0.02) * cellH;
  for (let x = 0; x < w; x += yarnPitchX * 1.35) {
   const dash = ((Math.floor(x / (yarnPitchX * 1.35)) + row) % 2 === 0);
   c.fillStyle = dash ? charcoalForest : '#244535';
   c.globalAlpha = dash ? 0.66 : 0.30;
   fillRectWrap(x, wy + (r() - 0.5) * 1.6, yarnPitchX * 1.15, Math.max(2.0, cellH * 0.040));
  }
 }
 c.restore();

 // 3) Intersecting Emerald-Green & Charcoal-Forest Plaid Warp & Weft Bands
 const bandW = cellW * 0.43;
 const bandH = cellH * 0.43;

 // 3a) Horizontal emerald weft bands
 for (let row = 0; row < rows; row++) {
  const cy = (row + 0.5) * cellH;
  const y0 = cy - bandH * 0.5;

  // High-contrast charcoal-forest flanking accent stitches
  for (const edgeSign of [-1, 1]) {
   const ey = cy + edgeSign * (bandH * 0.54);
   for (let x = 0; x < w; x += yarnPitchX * 1.48) {
    const on = (Math.floor(x / (yarnPitchX * 1.48)) % 2 === 0);
    c.fillStyle = on ? charcoalForest : emeraldDeep;
    c.globalAlpha = on ? 0.90 : 0.50;
    fillRectWrap(x, ey + (r() - 0.5) * 1.4, yarnPitchX * 1.25, Math.max(2.4, bandH * 0.10));
   }
  }

  // Woven emerald horizontal yarn dashes with cream over-threads peeking through
  const strandCount = 6;
  for (let s = 0; s < strandCount; s++) {
   const sy = y0 + ((s + 0.5) / strandCount) * bandH;
   const stepX = cellW / 9;
   for (let k = 0; k < cols * 9; k++) {
    const sx = k * stepX;
    const isOver = ((k + s) % 2 === 0);
    if (isOver) {
     const pick = r();
     c.fillStyle = pick < 0.44 ? emeraldMain : (pick < 0.74 ? emeraldBright : emeraldDeep);
     c.globalAlpha = 0.92;
     const sw = stepX * (0.74 + r() * 0.30);
     const sh = (bandH / strandCount) * (0.80 + r() * 0.34);
     fillRectWrap(sx + (r() - 0.5) * 1.4, sy - sh * 0.5, sw, sh);
    } else if (r() < 0.46) {
     c.fillStyle = charcoalForest;
     c.globalAlpha = 0.56;
     fillRectWrap(sx, sy - 1.5, stepX * 0.55, Math.max(2.2, bandH * 0.10));
    }
   }
  }
 }

 // 3b) Vertical emerald warp bands (interlaced over/under the weft)
 for (let col = 0; col < cols; col++) {
  const cx = (col + 0.5) * cellW;
  const x0 = cx - bandW * 0.5;

  for (const edgeSign of [-1, 1]) {
   const ex = cx + edgeSign * (bandW * 0.54);
   for (let y = 0; y < h; y += yarnPitchY * 1.48) {
    const on = (Math.floor(y / (yarnPitchY * 1.48)) % 2 === 0);
    c.fillStyle = on ? charcoalForest : emeraldDeep;
    c.globalAlpha = on ? 0.90 : 0.50;
    fillRectWrap(ex + (r() - 0.5) * 1.4, y, Math.max(2.4, bandW * 0.10), yarnPitchY * 1.25);
   }
  }

  const strandCount = 6;
  for (let s = 0; s < strandCount; s++) {
   const sx = x0 + ((s + 0.5) / strandCount) * bandW;
   const stepY = cellH / 9;
   for (let k = 0; k < rows * 9; k++) {
    const sy = k * stepY;
    const isOver = ((k + s) % 2 === 0);
    if (isOver) {
     const pick = r();
     c.fillStyle = pick < 0.44 ? emeraldMain : (pick < 0.74 ? emeraldBright : emeraldDeep);
     c.globalAlpha = 0.92;
     const sw = (bandW / strandCount) * (0.80 + r() * 0.34);
     const sh = stepY * (0.74 + r() * 0.30);
     fillRectWrap(sx - sw * 0.5, sy + (r() - 0.5) * 1.4, sw, sh);
    } else if (r() < 0.45) {
     c.fillStyle = baseIvory;
     c.globalAlpha = 0.74;
     fillRectWrap(sx - 1.6, sy, Math.max(2.0, bandW * 0.11), stepY * 0.52);
    }
   }
  }
 }
 c.globalAlpha = 1.0;

 // 4) Lush Chunky Nubby Emerald Bouclé Intersection Squares
 for (let row = 0; row < rows; row++) {
  const cy = (row + 0.5) * cellH;
  for (let col = 0; col < cols; col++) {
   const cx = (col + 0.5) * cellW;
   const sqW = bandW * 0.96;
   const sqH = bandH * 0.96;

   // Rich deep emerald woven knot base
   c.fillStyle = emeraldDeep;
   c.globalAlpha = 0.92;
   fillRectWrap(cx - sqW * 0.5, cy - sqH * 0.5, sqW, sqH);

   // Crisp charcoal-forest drop shadow under bottom/right edge of chunky bouclé knot
   c.fillStyle = charcoalForest;
   c.globalAlpha = 0.72;
   fillRectWrap(cx - sqW * 0.52, cy + sqH * 0.38, sqW * 1.04, sqH * 0.15);
   fillRectWrap(cx + sqW * 0.38, cy - sqH * 0.52, sqW * 0.15, sqH * 1.04);

   // Chunky looped bouclé emerald yarn nubs across intersection square
   const nubs = 20;
   for (let n = 0; n < nubs; n++) {
    const nx = cx + (r() - 0.5) * sqW * 0.86;
    const ny = cy + (r() - 0.5) * sqH * 0.86;
    const nw = sqW * (0.18 + r() * 0.24);
    const nh = sqH * (0.16 + r() * 0.22);
    const p = r();
    c.fillStyle = p < 0.40 ? emeraldBright : (p < 0.78 ? emeraldMain : '#22b870');
    c.globalAlpha = 0.90;
    fillRectWrap(nx - nw * 0.5, ny - nh * 0.5, nw, nh);
   }

   // Occasional crisp cream yarn loop threading through the green knot
   for (let n = 0; n < 3; n++) {
    const nx = cx + (r() - 0.5) * sqW * 0.76;
    const ny = cy + (r() - 0.5) * sqH * 0.76;
    c.fillStyle = '#faf7f1';
    c.globalAlpha = 0.76;
    fillRectWrap(nx - 2, ny - 1.5, Math.max(3, sqW * 0.13), Math.max(2.5, sqH * 0.10));
   }
  }
 }
 c.globalAlpha = 1.0;

 // 5) Raised Nubby Cream Bouclé Slubs & Tiny Sparkling Silver-White Lurex Flecks
 const slubCount = Math.round(cols * rows * 28);
 for (let i = 0; i < slubCount; i++) {
  const sx = r() * w;
  const sy = r() * h;
  const horiz = r() < 0.52;
  const len = (horiz ? cellW : cellH) * (0.04 + r() * 0.08);
  const thick = Math.max(1.8, Math.min(cellW, cellH) * (0.018 + r() * 0.022));
  const pick = r();
  if (pick < 0.54) {
   c.fillStyle = 'rgba(18, 38, 26, 0.26)';
   fillRectWrap(sx + 1, sy + 1.2, horiz ? len : thick, horiz ? thick : len);
   c.fillStyle = '#fdfbf6';
   c.globalAlpha = 0.86;
   fillRectWrap(sx, sy, horiz ? len : thick, horiz ? thick : len);
  } else if (pick < 0.80) {
   c.fillStyle = '#ffffff';
   c.globalAlpha = 0.94;
   fillRectWrap(sx, sy, thick * 1.2, thick * 1.1);
  } else {
   c.fillStyle = r() < 0.55 ? emeraldBright : charcoalForest;
   c.globalAlpha = 0.78;
   fillRectWrap(sx, sy, horiz ? len * 0.8 : thick, horiz ? thick : len * 0.8);
  }
 }
 c.globalAlpha = 1.0;

 // 6) Tailored Construction Details (center-front overlap shadow, cropped hem fold, cuff hem)
 if (isTorso) {
  const cx = w * 0.5;
  const seamGrad = c.createLinearGradient(cx - 12, 0, cx + 14, 0);
  seamGrad.addColorStop(0.0, 'rgba(12, 30, 20, 0)');
  seamGrad.addColorStop(0.42, 'rgba(12, 30, 20, 0.34)');
  seamGrad.addColorStop(0.54, 'rgba(255, 253, 248, 0.22)');
  seamGrad.addColorStop(1.0, 'rgba(12, 30, 20, 0)');
  c.fillStyle = seamGrad;
  c.fillRect(cx - 12, 0, 26, h);

  // Subtle hem turn-under shadow at bottom edge
  const hemH = Math.round(h * 0.044);
  const hemGrad = c.createLinearGradient(0, h - hemH, 0, h);
  hemGrad.addColorStop(0, 'rgba(12, 30, 20, 0)');
  hemGrad.addColorStop(0.65, 'rgba(12, 30, 20, 0.18)');
  hemGrad.addColorStop(1, 'rgba(12, 30, 20, 0.36)');
  c.fillStyle = hemGrad;
  c.fillRect(0, h - hemH, w, hemH);
 } else {
  const cuffH = Math.round(h * 0.055);
  const cuffGrad = c.createLinearGradient(0, h - cuffH, 0, h);
  cuffGrad.addColorStop(0, 'rgba(12, 30, 20, 0)');
  cuffGrad.addColorStop(0.6, 'rgba(12, 30, 20, 0.16)');
  cuffGrad.addColorStop(1, 'rgba(12, 30, 20, 0.34)');
  c.fillStyle = cuffGrad;
  c.fillRect(0, h - cuffH, w, cuffH);
 }

 addSubtleFabricGrain(c, w, h, 0.042, seed + 19);
}

// Crisp luminous ivory-white duchesse satin lapel texture with delicate tailored pick-stitching
function paintSatinLapel(c, w, h, baseColor = '#fbf9f5') {
 c.fillStyle = baseColor;
 c.fillRect(0, 0, w, h);

 c.save();
 // Subtle diagonal silk-satin micro-luster
 c.strokeStyle = 'rgba(255, 255, 255, 0.42)';
 c.lineWidth = 1.2;
 for (let y = 0; y < h; y += 6) {
  c.beginPath();
  c.moveTo(0, y);
  c.lineTo(w, y + 10);
  c.stroke();
 }

 // Gentle inner neckline fold shadow near top of visible lapel face (w ≈ 0 -> canvas y near 0)
 const topFold = c.createLinearGradient(0, 0, 0, h * 0.10);
 topFold.addColorStop(0, 'rgba(178, 170, 158, 0.22)');
 topFold.addColorStop(1, 'rgba(178, 170, 158, 0)');
 c.fillStyle = topFold;
 c.fillRect(0, 0, w, h * 0.10);

 // Crisp tailored pick-stitching just inside the outer folded lapel perimeter (w ≈ 0.415)
 const stitchY = h * 0.412;
 c.strokeStyle = 'rgba(170, 162, 150, 0.40)';
 c.lineWidth = 1.6;
 c.setLineDash([7, 6]);
 c.beginPath();
 c.moveTo(0, stitchY);
 c.lineTo(w, stitchY);
 c.stroke();
 c.setLineDash([]);

 // Soft shadowed underside of the 3D solid lapel so the edge casts crisp separation onto tweed
 const underGrad = c.createLinearGradient(0, h * 0.50, 0, h * 0.92);
 underGrad.addColorStop(0, 'rgba(155, 148, 138, 0.14)');
 underGrad.addColorStop(0.45, 'rgba(130, 124, 116, 0.36)');
 underGrad.addColorStop(1, 'rgba(155, 148, 138, 0.18)');
 c.fillStyle = underGrad;
 c.fillRect(0, h * 0.50, w, h * 0.46);
 c.restore();

 addSubtleFabricGrain(c, w, h, 0.015, 91);
}

// ---------------------------------------------------------------------------
// 3D Sculpted Oversized Wide Satin Lapel / Shawl-Pointed Collar
// Crisp, flat-pressed, bold 90s Clueless / Parisian wide white satin lapels
// built as a closed solid 3D slab hovering 0.016-0.023 proud of the tweed bodice!
// ---------------------------------------------------------------------------
function buildOversizedSatinLapel(ctx, material) {
 const { body, kit, rig } = ctx;

 // Monotone cubic profiles indexed by dFront ∈ [0, 0.5]
 // dFront = 0 at center-front V apex, 0.112 at side of neck, 0.24 shoulder crest, 0.50 center back.
 // Columns: [dFront, duInner, vInner, duOuter, vOuter, liftOuter, standLiftY]
 const lapelProfile = profile([
  [0.000, 0.001, 0.620, 0.004, 0.614, 0.014, 0.000], // Razor-crisp V-point right above top crystal button
  [0.024, 0.023, 0.686, 0.116, 0.654, 0.021, 0.002], // Dramatic diagonal outer sweep from V-apex
  [0.058, 0.056, 0.778, 0.182, 0.714, 0.024, 0.005], // Broad flat lapel wing across upper bust/chest
  [0.092, 0.088, 0.866, 0.205, 0.766, 0.024, 0.010], // Iconic wide sculpted outer lapel peak/corner
  [0.122, 0.114, 0.930, 0.206, 0.834, 0.022, 0.015], // Wide collarbone/shoulder drape (inboard of sleeve!)
  [0.190, 0.188, 0.934, 0.218, 0.858, 0.020, 0.018], // Resting cleanly on shoulder top inboard of sleeve cap
  [0.280, 0.280, 0.934, 0.288, 0.802, 0.020, 0.016], // Sweeping smoothly onto upper back shoulder blades
  [0.390, 0.390, 0.932, 0.390, 0.778, 0.020, 0.014], // Wide crisp Parisian flat back collar
  [0.500, 0.500, 0.930, 0.500, 0.772, 0.020, 0.013], // Center back collar hem
 ]);

 const halfThick = 0.0040; // Crisp flat-pressed 0.008 tailored duchesse satin slab
 const fitOptsBase = {
  mode: FIT_PROFILE.mode,
  bustBridge: FIT_PROFILE.bustBridge,
  waistBridge: FIT_PROFILE.waistBridge,
 };

 function sampleMid(s, r) {
  const isLeft = s <= 0.5;
  const side = isLeft ? 1 : -1;
  const dFront = isLeft ? s : (1 - s);
  const [, duIn, vIn, duOut, vOut, liftOut, standY] = lapelProfile(dFront);

  const du = duIn + (duOut - duIn) * r;
  const v = vIn + (vOut - vIn) * r;
  const uBody = ((0.5 + side * du) % 1 + 1) % 1;

  // Flat-pressed tailored plane hovering cleanly 0.016-0.024 proud of the tweed bodice,
  // with just a tiny crisp fold arch right at the neck seam (r ≈ 0.12)
  const collarFold = Math.sin(Math.min(1, r / 0.35) * PI) * (0.004 + 0.004 * smooth((dFront - 0.08) / 0.14));
  const baseLift = 0.012 + (liftOut - 0.012) * smooth(r / 0.28) + collarFold;

  // Subtle upright collar stand right around the neck base so it frames the neck gracefully
  const yStand = standY * Math.sin(Math.min(1, r / 0.45) * PI) * (1 - 0.45 * r);

  // Clean pinch right at the V-apex so both lapels meet crisply
  const tipTaper = smooth(dFront / 0.015);
  const easeTotal = FIT_PROFILE.ease + baseLift * (0.58 + 0.42 * tipTaper);

  const pt = body.torsoPoint(uBody, v, { ...fitOptsBase, ease: easeTotal });
  const shoulderTiltY = 0.42 * smooth((v - 0.83) / 0.09);
  const nx = pt.nx;
  const ny = shoulderTiltY;
  const nz = pt.nz;
  const nLen = Math.hypot(nx, ny, nz) || 1;

  return {
   x: pt.x,
   y: pt.y + yStand,
   z: pt.z,
   nx: nx / nLen,
   ny: ny / nLen,
   nz: nz / nLen,
   tipTaper,
  };
 }

 // Closed watertight flat-pressed lapel cross-section w ∈ [0, 1]
 const cols = 104;
 const rows = 24;
 const g = grid(cols, rows, (s, w) => {
  let r, nOff;
  if (w <= 0.44) {
   r = w / 0.44;
   nOff = halfThick;
  } else if (w <= 0.54) {
   const t = (w - 0.44) / 0.10;
   r = 1.0;
   nOff = Math.cos(t * PI) * halfThick;
  } else if (w <= 0.94) {
   r = 1.0 - (w - 0.54) / 0.40;
   nOff = -halfThick;
  } else {
   const t = (w - 0.94) / 0.06;
   r = 0.0;
   nOff = Math.cos(PI + t * PI) * halfThick;
  }

  const m = sampleMid(s, r);
  const thickScale = 0.45 + 0.55 * m.tipTaper;
  const x = m.x + m.nx * (nOff * thickScale);
  const y = m.y + m.ny * (nOff * thickScale);
  const z = m.z + m.nz * (nOff * thickScale);

  // UV: u = s, v = 1 - w (top face sits cleanly in v ∈ [0.56, 1.0])
  return [x, y, z, s, 1 - w];
 }, true, false);

 if (material.vertexColors) {
  tones(g, (_, __, ___, idx) => {
   const j = Math.floor(idx / (cols + 1));
   const w = j / rows;
   let k = 1.0;
   if (w < 0.06) k = 0.94 + 0.06 * (w / 0.06);
   else if (w > 0.48 && w < 0.94) k = 0.80;
   else if (w >= 0.94) k = 0.90;
   return [k, k, k];
  });
 }

 const mesh = kit.mesh(rig.chest, g, material);
 mesh.name = 'OversizedSatinLapel';
 return mesh;
}

// ---------------------------------------------------------------------------
// Sparkly 3D Jeweled Crystal Flower Buttons (faceted 5-petal rhinestone brooches
// set in crisp rhodium-silver scalloped bezels for high-contrast jewelry sparkle!)
// ---------------------------------------------------------------------------
function buildJeweledFlowerButtons(ctx, torsoShell, crystalMat, bezelMat, prongMat) {
 const { kit, rig, fit } = ctx;
 const btnGroup = group(rig.chest, 'CrystalFlowerButtons');

 // 3 prominent jeweled crystal flower buttons down center-front placket
 const buttonVs = [0.568, 0.488, 0.408];
 const vBot0 = bodiceVBottom(0.5);
 const vTop0 = bodiceVTop(0.5);

 for (let idx = 0; idx < buttonVs.length; idx++) {
  const vBtn = buttonVs[idx];
  const tBtn = clamp((vBtn - vBot0) / Math.max(0.05, vTop0 - vBot0), 0.05, 0.95);
  const p = torsoShell.sample(0.5, tBtn, 0.007);

  // Exact surface normal at button site via tangent finite differences
  const pUp = torsoShell.sample(0.5, clamp(tBtn + 0.03, 0, 1), 0.007);
  const pDn = torsoShell.sample(0.5, clamp(tBtn - 0.03, 0, 1), 0.007);
  const pL = torsoShell.sample(0.515, tBtn, 0.007);
  const pR = torsoShell.sample(0.485, tBtn, 0.007);
  const tVert = new T.Vector3(pUp.x - pDn.x, pUp.y - pDn.y, pUp.z - pDn.z);
  const tHoriz = new T.Vector3(pL.x - pR.x, pL.y - pR.y, pL.z - pR.z);
  const normal = new T.Vector3().crossVectors(tHoriz, tVert).normalize();
  if (normal.z < 0) normal.negate();

  const radius = 0.0285;
  const depth = 0.0155;

  const btn = fit.buildButton(ctx, [p.x, p.y, p.z], [normal.x, normal.y, normal.z], {
   parent: btnGroup,
   name: `CrystalFlowerButton_${idx + 1}`,
   material: crystalMat,
   radius,
   depth,
   style: 'flower_crystal',
  });

  // Recessed rhodium-silver floral bezel backing so every sparkling petal pops against ivory tweed!
  const backDisc = new T.CylinderGeometry(radius * 0.98, radius * 0.90, 0.0055, 18);
  backDisc.rotateX(PI * 0.5);
  const backing = kit.mesh(btn, backDisc, bezelMat, 0, 0, 0.0022);
  backing.castShadow = false;

  // Fine metallic bezel halo ring + 5 dark-silver prong dots framing the center crystal gem
  const halo = new T.TorusGeometry(radius * 0.86, 0.0024, 8, 20);
  const haloMesh = kit.mesh(btn, halo, bezelMat, 0, 0, 0.0055);
  haloMesh.castShadow = false;

  // Crisp center setting ring around the central solitaire crystal
  const centerRing = new T.TorusGeometry(radius * 0.36, 0.0022, 8, 16);
  const cRingMesh = kit.mesh(btn, centerRing, prongMat, 0, 0, depth * 0.62);
  cRingMesh.castShadow = false;

  // 5 outer sparkling rhinestone micro-beads nestled between the 5 main flower petals
  for (let k = 0; k < 5; k++) {
   const a = (tau * (k + 0.5)) / 5;
   kit.oval(
    btn, crystalMat,
    cos(a) * radius * 0.68, sin(a) * radius * 0.68, depth * 0.52,
    radius * 0.21, radius * 0.21, depth * 0.38
   );
  }
 }

 return btnGroup;
}

// Remap torso mesh vertical UV to absolute anatomical Y height so horizontal tweed plaid
// stays 100% crisp, straight, and tailored across the deep V-neckline (zero upward bending!).
function applyStraightPlaidUVs(mesh, yBotMin, yTopMax) {
 const geo = mesh.geometry;
 const pos = geo.attributes.position;
 const uv = geo.attributes.uv;
 if (!pos || !uv) return;
 const spanY = Math.max(0.05, yTopMax - yBotMin);
 for (let i = 0; i < pos.count; i++) {
  uv.setY(i, clamp((pos.getY(i) - yBotMin) / spanY, 0, 1));
 }
 uv.needsUpdate = true;
}

// ---------------------------------------------------------------------------
// Default Exported Wardrobe Item Definition
// ---------------------------------------------------------------------------
export default {
 id: 'cropped_tweed_jacket',
 title: "Amerie's Emerald Bouclé Tweed Cropped Jacket",
 slot: 'top',
 subcultureEra: '90s Clueless / Parisian Mod',
 materialSummary: 'Emerald & Ivory Bouclé Tweed · Ivory Satin Wide Lapel · Crystal Flower Buttons',
 fitProfile: FIT_PROFILE,
 showcaseBodies: ['curvy_hourglass', 'petite_slim', 'plus_soft'],
 companionRise: 'low',
 undergarment: 'briefs',

 zones: {
  primary: {
   label: 'Bouclé Tweed Bodice',
   defaultMaterial: 'tweed_boucle',
   baseMaterial: 'tweed_boucle',
  },
  sleeves: {
   label: 'Tailored Tweed Sleeves',
   defaultMaterial: 'tweed_boucle',
   baseMaterial: 'tweed_boucle',
  },
  trim: {
   label: 'Oversized Satin Lapel Collar',
   defaultMaterial: 'satin_silk',
   baseMaterial: 'satin_silk',
  },
  hardware: {
   label: 'Crystal Flower Buttons',
   defaultMaterial: 'hardware_crystal',
   baseMaterial: 'hardware_metal',
  },
 },

 anchors: {
  tweedPattern: {
   zone: 'primary',
   type: 'pattern',
   uvBox: [0.27, 0.14, 0.45, 0.68],
   label: 'Bouclé Tweed Weave',
  },
  lapelCollar: {
   zone: 'trim',
   type: 'trim_guide',
   uvBox: [0.02, 0.58, 0.22, 0.96],
   label: 'Oversized Satin Lapel',
  },
  buttonPlacket: {
   zone: 'primary',
   type: 'trim_guide',
   uvBox: [0.472, 0.05, 0.528, 0.46],
   label: 'Button Placket',
  },
  hemTrim: {
   zone: 'primary',
   type: 'trim_guide',
   vRange: [0.0, 0.10],
   label: 'Cropped Hem Trim',
  },
  sleeveWeave: {
   zone: 'sleeves',
   type: 'pattern',
   uvBox: [0.18, 0.16, 0.82, 0.84],
   label: 'Sleeve Tweed Weave',
  },
 },

 referencePaint: {
  colors: {
   primary: '#f6f3ec',
   sleeves: '#f6f3ec',
   trim: '#fbf9f5',
   hardware: '#e6eef8',
  },
  materials: {
   primary: 'tweed_boucle',
   sleeves: 'tweed_boucle',
   trim: 'satin_silk',
   hardware: 'hardware_crystal',
  },
  paintZone(zoneName, c, w, h, paint) {
   if (zoneName === 'primary') {
    paintBoucleTweed(c, w, h, {
     cols: 18,
     rows: 6,
     seed: 407,
     baseIvory: paint.colors?.primary || '#f6f3ec',
     isTorso: true,
    });
    return true;
   }
   if (zoneName === 'sleeves') {
    paintBoucleTweed(c, w, h, {
     cols: 8,
     rows: 7,
     seed: 521,
     baseIvory: paint.colors?.sleeves || '#f6f3ec',
     isTorso: false,
    });
    return true;
   }
   if (zoneName === 'trim') {
    paintSatinLapel(c, w, h, paint.colors?.trim || '#fbf9f5');
    return true;
   }
   return false;
  },
 },

 build(ctx) {
  const { body, fit, rig, zoneMaterial, createMaterial, renderMode } = ctx;
  const isBase = renderMode === 'base' || renderMode === 'blueprint';

  // Zone materials (honor 'base', 'blueprint', and 'painted' modes automatically!)
  const bodiceMat = zoneMaterial('primary', {
   uvWidth: 1536,
   uvHeight: 1536,
   wrapS: T.RepeatWrapping,
   wrapT: T.ClampToEdgeWrapping,
   vertexColors: true,
  });

  const sleeveMat = zoneMaterial('sleeves', {
   uvWidth: 1024,
   uvHeight: 1024,
   wrapS: T.RepeatWrapping,
   wrapT: T.ClampToEdgeWrapping,
   vertexColors: true,
  });

  const lapelMat = zoneMaterial('trim', {
   uvWidth: 1024,
   uvHeight: 512,
   wrapS: T.ClampToEdgeWrapping,
   wrapT: T.ClampToEdgeWrapping,
   vertexColors: true,
   extra: isBase ? {} : {
    roughness: 0.30,
    sheen: 0.72,
    sheenRoughness: 0.24,
    sheenColor: '#ffffff',
    clearcoat: 0.28,
   },
  });

  const crystalMat = zoneMaterial('hardware', {
   vertexColors: false,
   extra: isBase ? {} : {
    color: '#edf4ff',
    emissive: '#d6e8ff',
    emissiveIntensity: 0.20,
    roughness: 0.05,
    metalness: 0.45,
    clearcoat: 1.0,
    clearcoatRoughness: 0.04,
   },
  });

  const bezelMat = createMaterial('hardware_metal', {
   color: isBase ? '#9a928a' : '#586576',
   roughness: 0.22,
   metalness: 0.92,
   vertexColors: false,
  });

  const prongMat = createMaterial('hardware_metal', {
   color: isBase ? '#aba39a' : '#8594a8',
   roughness: 0.18,
   metalness: 0.94,
   vertexColors: false,
  });

  // 1) Structured boxy-tailored cropped tweed bodice
  const torsoShell = fit.buildTorsoShell(ctx, {
   name: 'TweedCroppedBodice',
   material: bodiceMat,
   cols: 76,
   rows: 46,
   vBottom: bodiceVBottom,
   vTop: bodiceVTop,
   ease: (u, t) => {
    const hemBoxy = 0.005 * smooth((0.35 - t) / 0.35);
    const shStruct = 0.007 * smooth((t - 0.72) / 0.24) * (Math.abs(sin(tau * (u - 0.5))) ** 2);
    return FIT_PROFILE.ease + hemBoxy + shStruct;
   },
   mode: FIT_PROFILE.mode,
   bustBridge: FIT_PROFILE.bustBridge,
   waistBridge: FIT_PROFILE.waistBridge,
   thickness: 0.012,
   aoStrength: 0.13,
  });

  // Align torso & hem/neck lip UVs to true constant-Y horizontal planes so cut-and-sew tweed plaid
  // runs laser-straight horizontally across the deep V-neck!
  const yBotMin = body.yAt(0.376);
  const yTopMax = body.yAt(0.922);
  applyStraightPlaidUVs(torsoShell.mesh, yBotMin, yTopMax);
  for (const child of rig.chest.children) {
   if (child.name === 'TweedCroppedBodice_HemLip' || child.name === 'TweedCroppedBodice_NeckLip') {
    applyStraightPlaidUVs(child, yBotMin, yTopMax);
   }
  }

  // 2) Crisp tailored vertical center-front placket overlap lip (pattern-matched seamlessly to bodice!)
  const placketStrip = fit.buildTorsoStrip(ctx, {
   name: 'CenterFrontPlacket',
   material: bodiceMat,
   samplePoint: t => torsoShell.sample(0.5, t, 0.004),
   width: 0.038,
   lift: 0.0065,
   steps: 24,
  });
  {
   const geo = placketStrip.geometry;
   const pos = geo.attributes.position;
   const uv = geo.attributes.uv;
   const spanY = Math.max(0.05, yTopMax - yBotMin);
   for (let i = 0; i < pos.count; i++) {
    const uOrig = uv.getX(i);
    uv.setXY(i, 0.5 + (uOrig - 0.5) * 0.022, clamp((pos.getY(i) - yBotMin) / spanY, 0, 1));
   }
   uv.needsUpdate = true;
  }

  // 3) Iconic Oversized Sculpted 3D Ivory-White Satin Wide Lapel Collar
  const lapel = buildOversizedSatinLapel(ctx, lapelMat);

  // 4) 3 Sparkly 3D Jeweled Crystal Flower Buttons down the center front
  const buttons = buildJeweledFlowerButtons(ctx, torsoShell, crystalMat, bezelMat, prongMat);

  // 5) Tailored fitted long tweed sleeves (slightly structured blazer shoulder cap + clean straight cuff)
  const sleeves = [-1, 1].map(side =>
   fit.buildSleeve(ctx, side, {
    name: `TweedSleeve_${side > 0 ? 'L' : 'R'}`,
    material: sleeveMat,
    lengthFrac: 0.96,
    ease: 0.028,
    easeFn: vRow => {
     const shCap = 0.013 * smooth((vRow - 0.72) / 0.16) * smooth((0.98 - vRow) / 0.08);
     const cuffRoll = 0.0035 * smooth((0.06 - vRow) / 0.06);
     return shCap + cuffRoll;
    },
    cuffFlare: 0.004,
    tuckShoulder: true,
    steps: 32,
    radialSegs: 34,
   })
  );

  return { torsoShell, placketStrip, lapel, buttons, sleeves };
 },
};
