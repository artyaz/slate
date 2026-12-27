// Ant's Fuzzy Leopard Mohair Cardigan — 90s Grunge Brushed-Mohair V-Neck Button Cardigan
// Two-Layer Architecture:
//   Layer 1 (Base Cloth): True open-front plunging V-neck knit cardigan with darkened inner
//     lining, sculpted 3D ribbed button placket + continuous back neckband, chunky ribbed hem
//     & skinned ribbed wrist cuffs, and 5 dome buttons — body-adaptive via drape physics.
//   Layer 2 (referencePaint): Brushed golden-camel mohair texture with organic feathered
//     charcoal leopard rosettes & flecks, knit rib shading, and glossy dark tortoise buttons.

import * as T from '../../vendor/three.module.min.js';
import { clamp, sin, cos, PI, tau, group } from '../../mesh.mjs';
import { grid, smooth, bell, tones } from '../../surface.mjs';
import { rng } from '../../design.mjs';

// ---------------------------------------------------------------------------
// Organic Brushed Mohair Leopard Painter (seamless horizontal wrap!)
// ---------------------------------------------------------------------------
function drawWrapped(w, x, fn) {
 fn(x);
 if (x < w * 0.16) fn(x + w);
 if (x > w * 0.84) fn(x - w);
}

// Draw one organic jagged brush-dab blotch (never a rigid circle!)
function paintOrganicDab(c, cx, cy, rx, ry, ang, r, color, alpha = 1.0) {
 c.save();
 c.translate(cx, cy);
 c.rotate(ang);
 c.globalAlpha = alpha;
 c.fillStyle = color;

 // Build irregular 7..9-lobe organic contour with jittered control points
 const pts = 8;
 const verts = [];
 for (let i = 0; i < pts; i++) {
  const a = (tau * i) / pts + (r() - 0.5) * 0.28;
  const radScale = 0.72 + r() * 0.56;
  verts.push([Math.cos(a) * rx * radScale, Math.sin(a) * ry * radScale]);
 }
 c.beginPath();
 for (let i = 0; i < pts; i++) {
  const cur = verts[i];
  const nxt = verts[(i + 1) % pts];
  const mx = (cur[0] + nxt[0]) * 0.5;
  const my = (cur[1] + nxt[1]) * 0.5;
  if (i === 0) c.moveTo(mx, my);
  else c.quadraticCurveTo(cur[0], cur[1], mx, my);
 }
 const v0 = verts[0], v1 = verts[1];
 c.quadraticCurveTo(v0[0], v0[1], (v0[0] + v1[0]) * 0.5, (v0[1] + v1[1]) * 0.5);
 c.closePath();
 c.fill();
 c.restore();
}

// Paint a single multi-layered fuzzy leopard rosette (broken dark charcoal C-rings
// around a warm toasted-amber core + brushed umber halo)
function paintRosette(c, w, cx, cy, scale, r, palette) {
 const baseAng = r() * tau;
 const stretch = 0.82 + r() * 0.42;
 const coreRx = scale * (0.48 + r() * 0.22) * stretch;
 const coreRy = scale * (0.42 + r() * 0.20) / stretch;

 drawWrapped(w, cx, x => {
  // 1) Soft warm-amber inner rosette core
  paintOrganicDab(c, x, cy, coreRx * 1.15, coreRy * 1.15, baseAng, r, palette.coreHalo, 0.48);
  paintOrganicDab(c, x, cy, coreRx * 0.78, coreRy * 0.78, baseAng + 0.3, r, palette.core, 0.58);

  // 2) 2..4 broken irregular outer dark charcoal-black petals/crescents
  const petalCount = r() < 0.28 ? 2 : (r() < 0.78 ? 3 : 4);
  const gapAngle = r() * tau;
  for (let p = 0; p < petalCount; p++) {
   const frac = (p + 0.5 + (r() - 0.5) * 0.36) / petalCount;
   const a = gapAngle + frac * (tau * (0.76 + r() * 0.16));
   const dist = scale * (0.48 + r() * 0.26);
   const px = x + Math.cos(a) * dist * stretch;
   const py = cy + Math.sin(a) * dist / stretch;
   const tang = a + PI * 0.5 + (r() - 0.5) * 0.45;
   const prx = scale * (0.36 + r() * 0.28);
   const pry = scale * (0.19 + r() * 0.15);

   // Brushed dark-umber fuzzy feathering halo behind the black spot
   paintOrganicDab(c, px, py + scale * 0.04, prx * 1.38, pry * 1.48, tang, r, palette.spotHalo, 0.36);
   // Primary charcoal-black organic rosette arc
   paintOrganicDab(c, px, py, prx, pry, tang, r, palette.spotDark, 0.88);
   // Secondary offset ink-black core dab for irregular hand-knitted jacquard contour
   paintOrganicDab(
    c,
    px + (r() - 0.5) * scale * 0.16,
    py + (r() - 0.5) * scale * 0.16,
    prx * 0.68,
    pry * 0.72,
    tang + (r() - 0.5) * 0.5,
    r,
    palette.spotDeep,
    0.78
   );
  }
 });
}

// Paint an irregular split/kidney charcoal spot (mixes naturally with rosettes)
function paintIrregularSpot(c, w, cx, cy, scale, r, palette) {
 const ang = r() * tau;
 const rx = scale * (0.44 + r() * 0.34);
 const ry = scale * (0.28 + r() * 0.24);
 drawWrapped(w, cx, x => {
  paintOrganicDab(c, x, cy + scale * 0.05, rx * 1.4, ry * 1.45, ang, r, palette.spotHalo, 0.34);
  paintOrganicDab(c, x, cy, rx, ry, ang, r, palette.spotDark, 0.88);
  // Second slightly offset lobe for authentic non-circular kidney silhouette
  const offA = ang + (r() - 0.5) * 1.2;
  paintOrganicDab(
   c,
   x + Math.cos(offA) * rx * 0.42,
   cy + Math.sin(offA) * ry * 0.42,
   rx * 0.62,
   ry * 0.64,
   ang + 0.4,
   r,
   palette.spotDeep,
   0.76
  );
 });
}

// Paint a small filler fleck / knitted jacquard speckle
function paintFleck(c, w, cx, cy, scale, r, palette) {
 const ang = r() * tau;
 const rx = scale * (0.24 + r() * 0.22);
 const ry = scale * (0.16 + r() * 0.16);
 drawWrapped(w, cx, x => {
  paintOrganicDab(c, x, cy, rx * 1.32, ry * 1.35, ang, r, palette.spotHalo, 0.28);
  paintOrganicDab(c, x, cy, rx, ry, ang, r, palette.spotDark, 0.80);
 });
}

// Complete brushed mohair leopard surface painter
function paintMohairLeopardSurface(c, w, h, opts = {}) {
 const {
  seed = 101,
  cols = 22,
  rows = 12,
  spotScale = 24,
  baseHex = '#d5a157',
  honeyHex = '#e6be7b',
  camelHex = '#b57b38',
  spotDark = '#1c1514',
  spotDeep = '#120d0d',
  spotHalo = '#5b391e',
  coreHex = '#a6682a',
  coreHalo = '#be8240',
  fuzzCount = 12000,
  ribBottomFrac = 0.0,
  ribCount = 110,
  allOverRib = false,
  knitWaleCount = 140,
 } = opts;

 const r = rng(seed);
 const palette = {
  core: coreHex,
  coreHalo,
  spotDark,
  spotDeep,
  spotHalo,
 };

 // 1) Warm golden-camel base coat
 c.fillStyle = baseHex;
 c.fillRect(0, 0, w, h);

 // 2) Soft melange tonal mottling (warm honey highlights + deeper toasted caramel shadows)
 for (let i = 0; i < 110; i++) {
  const mx = r() * w;
  const my = r() * h;
  const rad = (0.04 + r() * 0.11) * Math.max(w, h);
  const col = r() < 0.52 ? honeyHex : camelHex;
  drawWrapped(w, mx, x => {
   const grad = c.createRadialGradient(x, my, rad * 0.08, x, my, rad);
   grad.addColorStop(0, col);
   grad.addColorStop(1, 'rgba(204,142,64,0)');
   c.save();
   c.globalAlpha = 0.18 + r() * 0.15;
   c.fillStyle = grad;
   c.beginPath();
   c.arc(x, my, rad, 0, tau);
   c.fill();
   c.restore();
  });
 }

 // 3) Subtle knitted sweater wale & course structure underneath the leopard print
 c.save();
 const waleStep = w / knitWaleCount;
 for (let i = 0; i < knitWaleCount; i++) {
  const x = i * waleStep;
  c.fillStyle = i % 2 === 0 ? 'rgba(255,232,190,0.065)' : 'rgba(58,32,12,0.07)';
  c.fillRect(x, 0, waleStep * 0.55, h);
 }
 for (let y = 0; y < h; y += 6) {
  c.fillStyle = (y % 12 === 0) ? 'rgba(255,236,198,0.045)' : 'rgba(56,30,10,0.05)';
  c.fillRect(0, y, w, 2);
 }
 c.restore();

 // 4) Organic jittered leopard rosettes, irregular kidney spots & filler flecks
 const cellW = w / cols;
 const cellH = h / rows;
 for (let gy = 0; gy < rows; gy++) {
  for (let gx = 0; gx < cols; gx++) {
   // Organic offset (half-brick stagger + strong jitter so zero grid alignment shows!)
   const stagger = (gy % 2) * 0.48;
   const cx = ((gx + stagger + 0.10 + r() * 0.80) % cols) * cellW;
   const cy = (gy + 0.10 + r() * 0.80) * cellH;
   const s = spotScale * (0.76 + r() * 0.54);

   const roll = r();
   if (roll < 0.56) {
    paintRosette(c, w, cx, cy, s, r, palette);
   } else if (roll < 0.88) {
    paintIrregularSpot(c, w, cx, cy, s * 0.92, r, palette);
   } else {
    paintFleck(c, w, cx, cy, s * 0.82, r, palette);
   }

   // Scatter 1..2 secondary small irregular flecks around the main cluster for dense mohair rhythm
   const extraFlecks = r() < 0.35 ? 2 : 1;
   for (let k = 0; k < extraFlecks; k++) {
    const fx = (cx + (r() - 0.5) * cellW * 0.94 + w) % w;
    const fy = clamp(cy + (r() - 0.5) * cellH * 0.94, 2, h - 2);
    paintFleck(c, w, fx, fy, s * (0.52 + r() * 0.38), r, palette);
   }
  }
 }

 // 5) Brushed Mohair Feathering & Halo Fiber Pass!
 //    Fine directional hair strokes soften the leopard print edges and veil black spots
 //    with luminous golden-cream brushed mohair guard hairs (signature grunge mohair texture!).
 c.save();
 c.lineCap = 'round';
 for (let i = 0; i < fuzzCount; i++) {
  const x = r() * w;
  const y = r() * h;
  const len = 4.0 + r() * 12.5;
  // Predominantly softly brushed downward-diagonal with organic curl variance
  const ang = PI * 0.5 + (r() - 0.5) * 1.95;
  const dx = Math.cos(ang) * len;
  const dy = Math.sin(ang) * len;

  const pick = r();
  if (pick < 0.32) {
   c.strokeStyle = 'rgba(246, 212, 152, 0.27)'; // luminous warm honey mohair fuzz
  } else if (pick < 0.62) {
   c.strokeStyle = 'rgba(210, 148, 68, 0.28)';  // rich golden camel yarn hair
  } else if (pick < 0.82) {
   c.strokeStyle = 'rgba(122, 74, 30, 0.24)';   // warm umber blend fiber
  } else {
   c.strokeStyle = 'rgba(24, 16, 14, 0.22)';    // brushed charcoal halo wisp
  }
  c.lineWidth = 0.85 + r() * 1.15;
  c.beginPath();
  c.moveTo(x, y);
  c.lineTo(x + dx, y + dy);
  c.stroke();
 }
 c.restore();

 // 6) Optional Chunky Knit Ribbing Band (bottom hem, cuffs, or full ribbed placket)
 if (allOverRib || ribBottomFrac > 0) {
  const yStart = allOverRib ? 0 : Math.round(h * (1 - ribBottomFrac));
  const bandH = h - yStart;
  c.save();
  // Slight cozy tonal deepening on ribbed knit trim
  c.fillStyle = 'rgba(62, 34, 12, 0.14)';
  c.fillRect(0, yStart, w, bandH);

  // Crisp knit join seam where ribbing meets body jersey
  if (!allOverRib && yStart > 2) {
   c.fillStyle = 'rgba(28, 16, 10, 0.40)';
   c.fillRect(0, yStart - 2, w, 3);
   c.fillStyle = 'rgba(255, 224, 174, 0.24)';
   c.fillRect(0, yStart + 1, w, 2);
  }

  // Crisp vertical knit rib channels (ridge highlight + valley shadow)
  const rStep = w / ribCount;
  for (let i = 0; i < ribCount; i++) {
   const rx = i * rStep;
   c.fillStyle = 'rgba(30, 16, 10, 0.38)';
   c.fillRect(rx, yStart, rStep * 0.42, bandH);
   c.fillStyle = 'rgba(255, 226, 178, 0.22)';
   c.fillRect(rx + rStep * 0.44, yStart, rStep * 0.34, bandH);
  }

  // Horizontal knit stitch purls inside the rib band
  for (let y = yStart + 4; y < h; y += 7) {
   c.fillStyle = 'rgba(30, 16, 10, 0.13)';
   c.fillRect(0, y, w, 1.5);
  }
  c.restore();
 }
}

// ---------------------------------------------------------------------------
// Custom Skinned 3D Ribbed Knit Sleeve Cuff (locked 100% to [upper, elbow])
// ---------------------------------------------------------------------------
function buildSkinnedRibCuff(ctx, side, sleeveInfo, material, opts = {}) {
 const { body, kit, rig } = ctx;
 const { upper, elbow, startY, L, skinDims } = sleeveInfo;
 const {
  name = 'RibCuff' + side,
  cuffHeightFrac = 0.19,
  baseEase = 0.032,
  ribProud = 0.006,
  ribAmp = 0.0028,
  ribCount = 24,
  radialSegs = 40,
  steps = 12,
 } = opts;

 const y0 = startY - 0.018 * L;
 const y1 = startY + cuffHeightFrac * L;
 const cap = Math.min((body.armRadius + baseEase) * 1.18, body.trunk * 0.21);

 // Outer ribbed cuff cylinder + smooth rolled bottom cuff lip tucked toward skin
 const g = grid(radialSegs, steps + 4, (u, vRow) => {
  const a = tau * (u - 0.5);
  const ribWave = ribAmp * cos(a * ribCount);
  let y, radOff, uvV;

  if (vRow < 0.22) {
   // Rolled thick bottom knit edge curving smoothly inward toward wrist
   const s = vRow / 0.22; // 0 = inner tucked lip, 1 = outer bottom corner
   const ang = (1 - s) * PI * 0.85;
   y = y0 - 0.010 * sin(ang);
   radOff = baseEase + ribProud * cos(ang) + ribWave * s;
   uvV = 0.05 * s;
  } else {
   const s = (vRow - 0.22) / 0.78; // 0 = bottom outer edge, 1 = top join into sleeve
   y = y0 + (y1 - y0) * s;
   // Softly bevel top edge into the main sleeve so zero harsh shelf appears
   const topTaper = 1 - 0.65 * smooth((s - 0.78) / 0.22);
   radOff = baseEase + (ribProud + ribWave) * topTaper;
   uvV = 0.05 + 0.95 * s;
  }

  const [, sx, sz, zOff] = skinDims(clamp(y, -1.98 * L, cap));
  const rx = sx + radOff;
  const rz = sz + radOff;
  return [sin(a) * rx, y, zOff + cos(a) * rz, u, uvV];
 }, false, true);

 // Bind with the EXACT same dual-bone weight formula as fit.buildSleeve!
 const pos = g.attributes.position;
 const blend = 0.36 * L;
 const weights = [];
 const indices = [];
 for (let i = 0; i < pos.count; i++) {
  const y = pos.getY(i);
  const t = smooth(0.5 + (elbow.position.y - y) / (2 * blend));
  weights.push(1 - t, t, 0, 0);
  indices.push(0, t > 0 ? 1 : 0, 0, 0);
 }
 g.setAttribute('skinWeight', new T.Float32BufferAttribute(weights, 4));
 g.setAttribute('skinIndex', new T.Uint16BufferAttribute(indices, 4));
 upper.updateWorldMatrix(true, true);
 g.applyMatrix4(upper.matrixWorld);

 if (material.vertexColors) {
  tones(g, (_, __, ___, idx) => {
   const j = Math.floor(idx / (radialSegs + 1));
   const vRow = j / (steps + 4);
   const lipAO = 0.22 * smooth((0.22 - vRow) / 0.22);
   const topAO = 0.08 * smooth((vRow - 0.85) / 0.15);
   const k = clamp(1 - lipAO - topAO, 0.74, 1);
   return [k, k, k];
  });
 }

 const mesh = new T.SkinnedMesh(g, kit.material(material));
 mesh.name = name;
 mesh.frustumCulled = false;
 mesh.castShadow = mesh.receiveShadow = true;
 rig.root.add(mesh);
 mesh.bind(new T.Skeleton([upper, elbow]));
 return mesh;
}

// ---------------------------------------------------------------------------
// Garment Export Contract
// ---------------------------------------------------------------------------
export default {
 id: 'leopard_mohair_cardigan',
 title: "Ant's Fuzzy Leopard Mohair Cardigan",
 slot: 'top',
 subcultureEra: '90s Grunge Knit',
 materialSummary: 'Brushed fuzzy mohair leopard knit · 3D ribbed button placket, hem & cuffs · 5 dark tortoise dome buttons',
 fitProfile: {
  mode: 'drape',
  waistBridge: 0.58,
  bustBridge: 0.72,
  ease: 0.036,
  summary: 'Relaxed 90s drape — deep V-neck buttoned from mid-chest down, softly skimming waist & hips',
 },
 showcaseBodies: ['broad_athletic', 'curvy_hourglass', 'tall_lanky'],
 companionRise: 'mid',
 undergarment: 'briefs',

 // Layer 1 customizable material zones
 zones: {
  primary: {
   label: 'Brushed Mohair Body',
   defaultMaterial: 'mohair_fuzzy',
   baseMaterial: 'knit_wool',
  },
  sleeves: {
   label: 'Relaxed Knit Sleeves',
   defaultMaterial: 'mohair_fuzzy',
   baseMaterial: 'knit_wool',
  },
  trim: {
   label: 'Ribbed Placket, Hem & Cuffs',
   defaultMaterial: 'ribbed_knit',
   baseMaterial: 'ribbed_knit',
  },
  hardware: {
   label: 'Tortoise Dome Buttons',
   defaultMaterial: 'hardware_plastic',
   baseMaterial: 'hardware_metal',
  },
 },

 // Layer 1 Tailor Blueprint anchors (for open-front torso UV: u=0 left front, u=0.5 back, u=1 right front)
 anchors: {
  allOverPattern: {
   zone: 'primary',
   type: 'pattern',
   label: 'Mohair Print',
   vRange: [0.11, 0.94],
   uRange: [0.02, 0.98],
  },
  chestBadge: {
   zone: 'primary',
   type: 'badge',
   label: 'Chest Crest',
   uvBox: [0.06, 0.42, 0.20, 0.60],
  },
  placketTrim: {
   zone: 'trim',
   type: 'trim_guide',
   label: 'Ribbed Placket',
   vRange: [0.04, 0.96],
   uRange: [0.08, 0.92],
  },
  cuffRib: {
   zone: 'sleeves',
   type: 'trim_guide',
   label: 'Ribbed Cuff',
   vRange: [0.0, 0.16],
   uRange: [0.0, 1.0],
  },
 },

 // Layer 2 Reference Paint (Brushed Golden-Camel Fuzzy Mohair Leopard + Dark Buttons)
 referencePaint: {
  colors: {
   primary: '#cc8e40',
   sleeves: '#cc8e40',
   trim: '#bf8237',
   hardware: '#1a1316',
  },
  materials: {
   primary: 'mohair_fuzzy',
   sleeves: 'mohair_fuzzy',
   trim: 'mohair_fuzzy',
   hardware: 'hardware_plastic',
  },
  paintZone(zoneName, c, w, h, paint) {
   const baseHex = paint.colors?.primary || '#cc8e40';

   if (zoneName === 'primary') {
    // 2:1 aspect canvas (1536x768) for isotropic leopard rosettes across torso!
    paintMohairLeopardSurface(c, w, h, {
     seed: 314,
     cols: 24,
     rows: 13,
     spotScale: Math.round(h * 0.041),
     baseHex,
     honeyHex: '#e2ae60',
     camelHex: '#a56625',
     spotDark: '#171110',
     spotDeep: '#0d0909',
     spotHalo: '#543419',
     coreHex: '#995b20',
     coreHalo: '#b47533',
     fuzzCount: 22000,
     ribBottomFrac: 0.115,
     ribCount: 148,
     knitWaleCount: 180,
    });
    return true;
   }

   if (zoneName === 'sleeves') {
    // 3:4 aspect canvas (768x1024) calibrated to match torso leopard rosette scale 1:1!
    paintMohairLeopardSurface(c, w, h, {
     seed: 729,
     cols: 12,
     rows: 17,
     spotScale: Math.round(w * 0.035),
     baseHex: paint.colors?.sleeves || baseHex,
     honeyHex: '#e2ae60',
     camelHex: '#a56625',
     spotDark: '#171110',
     spotDeep: '#0d0909',
     spotHalo: '#543419',
     coreHex: '#995b20',
     coreHalo: '#b47533',
     fuzzCount: 15500,
     ribBottomFrac: 0.15,
     ribCount: 64,
     knitWaleCount: 84,
    });
    return true;
   }

   if (zoneName === 'trim') {
    // Brushed leopard mohair with crisp ribbed knit channels for front placket, neckband & cuffs
    paintMohairLeopardSurface(c, w, h, {
     seed: 519,
     cols: 9,
     rows: 15,
     spotScale: Math.round(w * 0.048),
     baseHex: paint.colors?.trim || '#c18439',
     honeyHex: '#dda85a',
     camelHex: '#9d6022',
     spotDark: '#181210',
     spotDeep: '#0e0a0a',
     spotHalo: '#503117',
     coreHex: '#92551d',
     coreHalo: '#ab6d2d',
     fuzzCount: 9500,
     allOverRib: true,
     ribCount: 44,
     knitWaleCount: 60,
    });
    // Subtle dark knit edge piping along placket seam border for crisp cardigan tailoring
    c.save();
    c.fillStyle = 'rgba(26, 15, 10, 0.28)';
    c.fillRect(0, 0, Math.max(4, Math.round(w * 0.04)), h);
    c.fillRect(w - Math.max(4, Math.round(w * 0.04)), 0, Math.max(4, Math.round(w * 0.04)), h);
    c.restore();
    return true;
   }

   if (zoneName === 'hardware') {
    // Glossy dark espresso-black tortoise shell dome button texture
    c.fillStyle = '#1b1417';
    c.fillRect(0, 0, w, h);
    const r = rng(88);
    // Subtle dark amber-tortoise marbling flecks
    for (let i = 0; i < 42; i++) {
     c.fillStyle = r() < 0.55 ? 'rgba(84, 46, 22, 0.32)' : 'rgba(130, 74, 34, 0.20)';
     c.beginPath();
     c.ellipse(r() * w, r() * h, 8 + r() * 22, 5 + r() * 14, r() * PI, 0, tau);
     c.fill();
    }
    // Subtle center bevel ring & stitched thread cross
    c.strokeStyle = 'rgba(255, 228, 196, 0.14)';
    c.lineWidth = Math.max(2, w * 0.018);
    c.beginPath();
    c.arc(w * 0.5, h * 0.5, w * 0.34, 0, tau);
    c.stroke();
    return true;
   }

   return false;
  },
 },

 // -------------------------------------------------------------------------
 // Layer 1+2 Body-Adaptive 3D Construction
 // -------------------------------------------------------------------------
 build(ctx) {
  const { body, kit, rig, fit, renderMode } = ctx;
  const isBase = renderMode === 'base' || renderMode === 'blueprint';

  // Zone materials (honor base / blueprint / painted automatically!)
  const bodyMat = ctx.zoneMaterial('primary', {
   uvWidth: 1536,
   uvHeight: 768,
   vertexColors: true,
   extra: isBase ? {} : { sheen: 0.90, sheenRoughness: 0.68, sheenColor: '#ffe7be', bumpScale: 0.022 },
  });

  const sleevesMat = ctx.zoneMaterial('sleeves', {
   uvWidth: 768,
   uvHeight: 1024,
   vertexColors: true,
   extra: isBase ? {} : { sheen: 0.90, sheenRoughness: 0.68, sheenColor: '#ffe7be', bumpScale: 0.022 },
  });

  const trimMat = ctx.zoneMaterial('trim', {
   uvWidth: 512,
   uvHeight: 768,
   vertexColors: true,
   extra: isBase
    ? { bumpScale: 0.016 }
    : { sheen: 0.76, sheenRoughness: 0.74, sheenColor: '#ffdfb2', bumpScale: 0.024 },
  });

  const buttonMat = ctx.zoneMaterial('hardware', {
   uvWidth: 256,
   uvHeight: 256,
   vertexColors: false,
   extra: isBase
    ? { roughness: 0.30, metalness: 0.55 }
    : { roughness: 0.16, metalness: 0.04, clearcoat: 0.92, clearcoatRoughness: 0.12 },
  });

  const buttonRimMat = ctx.createMaterial('hardware_plastic', {
   color: isBase ? '#968d84' : '#120d10',
   roughness: 0.22,
   clearcoat: 0.75,
  });

  // Darkened warm brushed inner lining (visible inside deep V-neck & hem opening!)
  const innerMat = ctx.createMaterial('mohair_fuzzy', {
   color: isBase ? '#c8beb0' : '#35251d',
   roughness: 0.97,
   sheen: 0.42,
   sheenColor: '#9c7858',
   vertexColors: true,
  });

  // Plunging classic 90s V-neck cardigan parameters
  const tVApex = 0.585;       // Crisp deep V down to mid-chest (right at top button!)
  const vBottomBase = 0.155;  // Authentic hip-length 90s cardigan hem overlapping trouser waistband
  const fitOpts = {
   mode: 'drape',
   waistBridge: 0.58,
   bustBridge: 0.72,
   ease: 0.038,
   hipFlare: 0.015,
   flareStartV: 0.42,
   dropShoulder: 0.14,
  };

  // Front opening half-gap in torso U (0.5 ± gap):
  // Buttoned closed below tVApex (tiny seam covered by overlapping 3D ribbed plackets),
  // then opening cleanly in a tailored deep V up to the sides of the neck!
  const openFrontGap = t => {
   const hemSplit = 0.003 * smooth((0.045 - t) / 0.045);
   if (t <= tVApex - 0.015) {
    return 0.0045 + hemSplit;
   }
   // Softly ease out of the V apex over 0.03 so the ribbed placket curves cleanly with zero kink
   const sRaw = clamp((t - (tVApex - 0.015)) / (1 - (tVApex - 0.015)));
   const sSmooth = sRaw * smooth(sRaw / 0.09);
   return 0.0045 + 0.084 * (sSmooth ** 0.96);
  };

  // Anatomical neckline vTop(u): sits snugly next to the neck base & curves cleanly over shoulders
  const vTopFn = u => {
   const a = tau * (u - 0.5);
   const front = Math.max(0, cos(a));
   const back = Math.max(0, -cos(a));
   const side = Math.abs(sin(a));
   return 0.918 + 0.017 * (back ** 1.4) + 0.008 * (front ** 1.6) - 0.016 * (side ** 2.6);
  };

  // Subtle hem curve (ever so slightly longer in back for authentic knit cardigan hang)
  const vBottomFn = u => {
   const a = tau * (u - 0.5);
   const back = Math.max(0, -cos(a));
   return vBottomBase - 0.008 * (back ** 1.5);
  };

  // 1) Main Open-Front Cardigan Torso Shell + Darkened Cozy Interior Lining
  const torso = fit.buildTorsoShell(ctx, {
   name: 'CardiganTorso',
   material: bodyMat,
   innerMaterial: innerMat,
   cols: 84,
   rows: 48,
   vBottom: vBottomFn,
   vTop: vTopFn,
   openFront: openFrontGap,
   ...fitOpts,
   thickness: 0.012,
   aoStrength: 0.14,
   radialMod: (u, t) => {
    // Chunky 3D vertical rib fluting + slight cuff proudness on bottom hem band (t < 0.115)
    const hemZone = smooth((0.12 - t) / 0.035);
    const ribFlute = 0.0040 * cos(u * tau * 46) * hemZone;
    const hemBandBulk = 0.0052 * hemZone;
    // Soft relaxed cardigan knit drape ripple along lower sides
    const drapeRipple = 0.0028 * sin(u * tau * 6) * bell((t - 0.28) / 0.24);
    return ribFlute + hemBandBulk + drapeRipple;
   },
  });

  // 2) Rolled Chunky Knit Bottom Hem Lip (seals bottom thickness cleanly on open-front shell!)
  const hemLipCols = 80;
  const hemLipGeo = grid(hemLipCols, 5, (uRaw, s) => {
   const gap = openFrontGap(0);
   const uBody = (0.5 + gap + uRaw * (1 - 2 * gap)) % 1.0;
   const ang = s * PI; // 0 = outer hem, 0.5 = bottom edge, 1 = inner lining edge
   const radialOff = 0.0060 - 0.0090 * (1 - cos(ang)) + 0.0032 * cos(uBody * tau * 46) * (1 - s);
   const dt = -0.009 * sin(ang);
   const vb = vBottomFn(uBody);
   const vt = vTopFn(uBody);
   const v = clamp(vb + (vt - vb) * Math.max(0, dt) + dt * 0.65, 0.06, 0.95);
   const pt = body.torsoPoint(uBody, v, {
    ...fitOpts,
    ease: fitOpts.ease + radialOff,
   });
   return [pt.x, pt.y, pt.z, uRaw, s];
  }, true, false);
  if (trimMat.vertexColors) {
   tones(hemLipGeo, (_, __, ___, idx) => {
    const j = Math.floor(idx / (hemLipCols + 1));
    const k = 0.96 - 0.24 * (j / 5);
    return [k, k, k];
   });
  }
  const hemLipMesh = kit.mesh(rig.chest, hemLipGeo, trimMat);
  hemLipMesh.name = 'CardiganHemLip';
  hemLipMesh.castShadow = false;

  // 3) Thick Sculpted 3D Ribbed Knit Front Button Placket (both sides of opening + V-neck!)
  //    Wearer's LEFT placket (+X, buttonhole side) overlaps slightly prouder below the V apex,
  //    while wearer's RIGHT placket (-X) tucks cleanly beneath — real tailored cardigan depth!
  const placketGroup = group(rig.chest, 'CardiganPlacket');
  for (const side of [-1, 1]) {
   const isOverlapSide = side === 1;
   fit.buildTorsoStrip(ctx, {
    parent: placketGroup,
    name: isOverlapSide ? 'PlacketLeft_Overlap' : 'PlacketRight_Under',
    material: trimMat,
    width: 0.046,
    lift: isOverlapSide ? 0.016 : 0.013,
    steps: 46,
    samplePoint: t => {
     const gap = openFrontGap(t);
     const belowV = smooth((tVApex + 0.02 - t) / 0.05);
     // Below V apex: overlap side centers near centerline (0.502), under side tucks at 0.489!
     // Above V apex: both strips trace cleanly right along the angled V-neck edges!
     const edgeU = side === 1
      ? (0.5 + gap + 0.0050 * (1 - belowV) - 0.0025 * belowV)
      : (0.5 - gap - 0.0050 * (1 - belowV) - 0.0055 * belowV);
     const extraLift = isOverlapSide ? (0.0038 * belowV + 0.0018) : (0.0006);
     return torso.sample(edgeU, t, extraLift);
    },
   });
  }

  // 4) Continuous Sculpted 3D Ribbed Back Neckband (bridges left & right V-neck plackets cleanly!)
  const topGap = openFrontGap(1.0);
  fit.buildTorsoStrip(ctx, {
   parent: placketGroup,
   name: 'BackNeckband',
   material: trimMat,
   width: 0.046,
   lift: 0.0145,
   steps: 36,
   samplePoint: s => {
    // s = 0 at left front V top -> s = 0.5 at center back neck -> s = 1 at right front V top
    const uStart = 0.5 + topGap + 0.0035;
    const span = 1 - 2 * (topGap + 0.0035);
    const uBody = (uStart + s * span) % 1.0;
    return torso.sample(uBody, 0.996, 0.0020);
   },
  });

  // 5) 5 Glossy Dark Tortoise/Black 3D Dome Buttons neatly spaced along lower front placket!
  const buttonsGroup = group(rig.chest, 'CardiganButtons');
  const buttonTs = [0.562, 0.435, 0.308, 0.180, 0.055];
  for (let i = 0; i < buttonTs.length; i++) {
   const tBtn = buttonTs[i];
   const pt = torso.sample(0.502, tBtn, 0.0205);
   fit.buildButton(ctx, [pt.x, pt.y, pt.z], [pt.nx, 0.04, pt.nz], {
    parent: buttonsGroup,
    name: `CardiganButton_${i + 1}`,
    material: buttonMat,
    rimMaterial: buttonRimMat,
    radius: 0.026,
    depth: 0.014,
    style: 'dome',
   });
  }

  // 6) Relaxed Long Mohair Knit Sleeves + 3D Proud Skinned Ribbed Wrist Cuffs!
  const sleeves = [];
  for (const side of [-1, 1]) {
   const sleeve = fit.buildSleeve(ctx, side, {
    name: 'CardiganSleeve' + side,
    material: sleevesMat,
    lengthFrac: 0.97,
    ease: 0.036,
    // Gentle 90s grunge knit slouch above the wrist cuff, tapering softly into the rib cuff!
    easeFn: vRow => {
     const slouch = 0.014 * bell((vRow - 0.26) / 0.22);
     const cuffTaper = -0.006 * smooth((0.15 - vRow) / 0.15);
     const shoulderLoft = 0.006 * smooth((vRow - 0.72) / 0.24);
     return slouch + cuffTaper + shoulderLoft;
    },
    tuckShoulder: true,
    steps: 34,
    radialSegs: 36,
   });

   const cuff = buildSkinnedRibCuff(ctx, side, sleeve, trimMat, {
    name: 'CardiganRibCuff' + side,
    cuffHeightFrac: 0.21,
    baseEase: 0.031,
    ribProud: 0.0075,
    ribAmp: 0.0032,
    ribCount: 24,
   });
   sleeves.push({ side, sleeve, cuff });
  }

  return {
   torso,
   hemLipMesh,
   placketGroup,
   buttonsGroup,
   sleeves,
  };
 },
};
