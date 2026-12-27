// Missy's Olive Cargo 3-Stripe Wide Track Pants (`cargo_stripe_track_pants`)
// Two-Layer Architecture:
//   Layer 1 (Base Cloth): High-waisted ruched elasticated waistband, sculpted relaxed pelvis/seat,
//     dual-bone skinned sweeping wide-leg trousers, and 3D sculpted bellows thigh cargo pockets
//     with overlapping flaps mounted flush on both outer thighs.
//   Layer 2 (Reference Paint): Dusty military-olive technical nylon track finish, refined 3-channel
//     elasticated gather & vertical drape fold shading, slanted hip slash pockets, signature crisp
//     triple off-white athletic stripes emerging ONLY from underneath the outer cargo pockets down
//     to the wide ankle hem, and crisp white embroidered trefoil crest above the left cargo pocket.

import * as T from '../../vendor/three.module.min.js';
import { clamp, tau, PI, sin, cos } from '../../mesh.mjs';
import { smooth } from '../../surface.mjs';
import { BASE_CLOTH_TONES, addSubtleFabricGrain, drawBlueprintAnchors, uvToPx, uvRectToPx } from '../materials.mjs';

const DEFAULT_COLORS = {
 primary: '#535b43',  // Dusty military olive technical nylon
 pockets: '#515941',  // Matching olive with crisp 3D pocket tailoring contrast
 trim: '#4f5740',     // Matching olive ruched elasticated waistband
 stripes: '#f4f2ec',  // Crisp off-white 3-stripe athletic tape
 crest: '#f7f5ef',    // Crisp white embroidered trefoil crest
 stitch: '#39402d',   // Tonal dark-olive topstitching
};

// Paint soft technical-nylon vertical drape sheen & subtle trouser creases
function paintOliveNylonBase(c, w, h, baseHex, seed = 17) {
 c.fillStyle = baseHex;
 c.fillRect(0, 0, w, h);

 // Subtle technical matte-satin sheen bands mimicking relaxed wide-leg vertical folds
 const foldGrad = c.createLinearGradient(0, 0, w, 0);
 foldGrad.addColorStop(0.00, 'rgba(32, 37, 25, 0.12)');
 foldGrad.addColorStop(0.14, 'rgba(134, 144, 112, 0.08)');
 foldGrad.addColorStop(0.26, 'rgba(34, 40, 27, 0.09)');
 foldGrad.addColorStop(0.40, 'rgba(140, 150, 116, 0.10)');
 foldGrad.addColorStop(0.50, 'rgba(150, 160, 126, 0.11)');
 foldGrad.addColorStop(0.62, 'rgba(36, 42, 28, 0.08)');
 foldGrad.addColorStop(0.75, 'rgba(134, 144, 112, 0.08)');
 foldGrad.addColorStop(0.88, 'rgba(30, 36, 24, 0.11)');
 foldGrad.addColorStop(1.00, 'rgba(32, 37, 25, 0.12)');
 c.fillStyle = foldGrad;
 c.fillRect(0, 0, w, h);

 addSubtleFabricGrain(c, w, h, 0.04, seed);
}

// Draw a crisp dashed topstitch line in pixel coordinates
function drawTopstitch(c, x0, y0, x1, y1, color, lineWidth = 1.6, dash = [6, 5]) {
 c.save();
 c.strokeStyle = color;
 c.lineWidth = lineWidth;
 c.setLineDash(dash);
 c.beginPath();
 c.moveTo(x0, y0);
 c.lineTo(x1, y1);
 c.stroke();
 c.restore();
}

// Draw crisp triple off-white athletic side stripes emerging ONLY below the cargo pocket
function paintOuterTriStripes(c, w, h, centerU, vMax, stripeColor, stitchColor) {
 const yTop = (1 - vMax) * h;
 const yBot = h;
 const bandH = yBot - yTop;

 // Bold, unmistakable 3-stripe athletic ribbon band (~0.100 total u span)
 const stripeU = 0.0215;
 const gapU = 0.0175;
 const strideU = stripeU + gapU;
 const offsets = [-strideU, 0, strideU];

 // Crisp pocket-bottom overhang shadow grounding where the 3 stripes emerge!
 const shadowH = h * 0.052;
 const ovShadow = c.createLinearGradient(0, yTop - h * 0.008, 0, yTop + shadowH);
 ovShadow.addColorStop(0.0, 'rgba(18, 22, 13, 0.44)');
 ovShadow.addColorStop(0.55, 'rgba(18, 22, 13, 0.16)');
 ovShadow.addColorStop(1.0, 'rgba(18, 22, 13, 0.0)');

 for (const du of offsets) {
  const sx = (centerU + du - stripeU * 0.5) * w;
  const sw = stripeU * w;

  // Crisp stitched grosgrain ribbon shadow edge
  c.fillStyle = 'rgba(26, 31, 19, 0.38)';
  c.fillRect(sx - 1.6, yTop, sw + 3.2, bandH);

  // Main crisp off-white athletic stripe
  c.fillStyle = stripeColor;
  c.fillRect(sx, yTop, sw, bandH);

  // Subtle vertical knit sheen highlight down stripe center
  const sg = c.createLinearGradient(sx, 0, sx + sw, 0);
  sg.addColorStop(0.0, 'rgba(40, 44, 34, 0.10)');
  sg.addColorStop(0.25, 'rgba(255, 255, 252, 0.14)');
  sg.addColorStop(0.75, 'rgba(255, 255, 252, 0.12)');
  sg.addColorStop(1.0, 'rgba(40, 44, 34, 0.10)');
  c.fillStyle = sg;
  c.fillRect(sx, yTop, sw, bandH);

  // Fine inner edge stitching on each athletic tape
  drawTopstitch(c, sx + 2.0, yTop + 4, sx + 2.0, yBot - 6, 'rgba(176, 174, 164, 0.46)', 1.0, [4, 4]);
  drawTopstitch(c, sx + sw - 2.0, yTop + 4, sx + sw - 2.0, yBot - 6, 'rgba(176, 174, 164, 0.46)', 1.0, [4, 4]);
 }

 // Apply subtle pocket-bottom overhang shadow across the top of the 3-stripe band
 const bandLeft = (centerU - strideU - stripeU * 0.85) * w;
 const bandRight = (centerU + strideU + stripeU * 0.85) * w;
 c.fillStyle = ovShadow;
 c.fillRect(bandLeft, yTop - h * 0.006, bandRight - bandLeft, shadowH + h * 0.006);

 // Clean subtle seam line along outer leg above the cargo pocket (v > 0.72)
 const seamX = centerU * w;
 const yAbovePocket = (1 - 0.72) * h;
 c.strokeStyle = 'rgba(30, 35, 22, 0.26)';
 c.lineWidth = 2.0;
 c.beginPath();
 c.moveTo(seamX, 0);
 c.lineTo(seamX, yAbovePocket);
 c.stroke();
 drawTopstitch(c, seamX - 4, 0, seamX - 4, yAbovePocket, stitchColor, 1.3, [5, 5]);
 drawTopstitch(c, seamX + 4, 0, seamX + 4, yAbovePocket, stitchColor, 1.3, [5, 5]);
}

// Draw crisp white embroidered 3-leaf athletic trefoil crest above the left cargo pocket
function paintTrefoilCrest(c, rect, crestColor, baseColor) {
 const cx = rect.x + rect.w * 0.5;
 const cy = rect.y + rect.h * 0.44;
 const s = Math.min(rect.w, rect.h) * 0.45;

 c.save();
 c.translate(cx, cy);

 // Subtle dark embroidery underlay shadow for crisp edge pop
 c.save();
 c.translate(0, 1.6);
 drawTrefoilPetals(c, s, 'rgba(26, 30, 20, 0.36)');
 c.restore();

 // Crisp white embroidered 3-leaf trefoil petals
 drawTrefoilPetals(c, s, crestColor);

 // Signature 3 horizontal negative-space cut bars across lower petals
 c.fillStyle = baseColor;
 const barW = s * 2.15;
 const barH = s * 0.105;
 for (let i = 0; i < 3; i++) {
  const by = s * (0.14 + i * 0.21);
  c.fillRect(-barW * 0.5, by, barW, barH);
 }

 // Tiny crisp embroidered wordmark bar directly beneath the trefoil
 c.fillStyle = crestColor;
 const wmY = s * 0.86;
 const dots = [-0.48, -0.30, -0.13, 0.05, 0.23, 0.41];
 for (let i = 0; i < dots.length; i++) {
  c.fillRect(dots[i] * s, wmY, s * 0.12, s * 0.16);
 }
 c.restore();
}

function drawTrefoilPetals(c, s, fill) {
 c.fillStyle = fill;
 // Center upright leaf
 c.save();
 c.beginPath();
 c.moveTo(0, -s * 0.92);
 c.bezierCurveTo(s * 0.46, -s * 0.38, s * 0.44, s * 0.28, 0, s * 0.68);
 c.bezierCurveTo(-s * 0.44, s * 0.28, -s * 0.46, -s * 0.38, 0, -s * 0.92);
 c.closePath();
 c.fill();
 c.restore();

 // Left & right splayed athletic leaves
 for (const dir of [-1, 1]) {
  c.save();
  c.translate(dir * s * 0.12, s * 0.18);
  c.rotate(dir * 0.96);
  c.beginPath();
  c.moveTo(0, -s * 0.80);
  c.bezierCurveTo(s * 0.38, -s * 0.34, s * 0.36, s * 0.24, 0, s * 0.52);
  c.bezierCurveTo(-s * 0.36, s * 0.24, -s * 0.38, -s * 0.34, 0, -s * 0.80);
  c.closePath();
  c.fill();
  c.restore();
 }
}

// Paint full wide-leg trouser surface (shared between left & right legs with proper outer seam)
function paintLegCanvas(c, w, h, paint, anchors, helpers, side) {
 const primary = paint.colors?.primary || DEFAULT_COLORS.primary;
 const stripeCol = paint.stripes?.color || paint.colors?.stripes || DEFAULT_COLORS.stripes;
 const crestCol = paint.colors?.crest || DEFAULT_COLORS.crest;
 const stitch = paint.colors?.stitch || DEFAULT_COLORS.stitch;

 paintOliveNylonBase(c, w, h, primary, side > 0 ? 19 : 31);

 // Gentle vertical relaxation sheen near knee & pooling wide hem
 const kneeY = h * 0.52;
 const kneeFold = c.createRadialGradient(w * 0.5, kneeY, w * 0.04, w * 0.5, kneeY, w * 0.30);
 kneeFold.addColorStop(0, 'rgba(155, 165, 130, 0.10)');
 kneeFold.addColorStop(1, 'rgba(155, 165, 130, 0.0)');
 c.fillStyle = kneeFold;
 c.fillRect(0, h * 0.35, w, h * 0.35);

 // Subtle back-of-knee horizontal drape shading (around u=0 / u=1)
 c.fillStyle = 'rgba(24, 28, 18, 0.10)';
 c.fillRect(0, h * 0.48, w * 0.16, h * 0.08);
 c.fillRect(w * 0.84, h * 0.48, w * 0.16, h * 0.08);

 // Crisp wide-leg bottom hem shading & double-needle hem topstitching (v = 0..0.032)
 const hemH = h * 0.034;
 const hemGrad = c.createLinearGradient(0, h - hemH, 0, h);
 hemGrad.addColorStop(0, 'rgba(24, 28, 18, 0.0)');
 hemGrad.addColorStop(0.35, 'rgba(24, 28, 18, 0.14)');
 hemGrad.addColorStop(1, 'rgba(20, 24, 15, 0.26)');
 c.fillStyle = hemGrad;
 c.fillRect(0, h - hemH, w, hemH);
 drawTopstitch(c, 0, h - hemH * 0.78, w, h - hemH * 0.78, stitch, 1.8, [8, 6]);
 drawTopstitch(c, 0, h - hemH * 0.56, w, h - hemH * 0.56, stitch, 1.4, [8, 6]);

 // Inner inseam line (u = 0.25 on left leg, u = 0.75 on right leg)
 const inseamX = (side > 0 ? 0.25 : 0.75) * w;
 c.strokeStyle = 'rgba(26, 30, 19, 0.24)';
 c.lineWidth = 2.0;
 c.beginPath();
 c.moveTo(inseamX, 0);
 c.lineTo(inseamX, h);
 c.stroke();
 drawTopstitch(c, inseamX + (side > 0 ? 4 : -4), 0, inseamX + (side > 0 ? 4 : -4), h, stitch, 1.2, [6, 5]);

 // Signature outer triple white stripes ONLY below the cargo pocket!
 const outerU = side > 0 ? 0.75 : 0.25;
 const vMax = anchors?.outerLegStripes?.vRange?.[1] ?? 0.53;
 paintOuterTriStripes(c, w, h, outerU, vMax, stripeCol, stitch);

 // Signature white embroidered trefoil crest ONLY on LEFT upper front-outer thigh!
 if (side > 0 && anchors?.thighCrest?.uvBox) {
  const rect = helpers.uvRectToPx(anchors.thighCrest.uvBox, w, h);
  paintTrefoilCrest(c, rect, crestCol, primary);
 }

 // Upper hip gather ripples radiating softly down from waistband (top 14% of continuous half-panel!)
 const gatherCount = 24;
 for (let i = 0; i < gatherCount; i++) {
  const gx = ((i + 0.5) / gatherCount) * w;
  const gw = (w / gatherCount) * 0.36;
  const gGrad = c.createLinearGradient(0, 0, 0, h * 0.14);
  gGrad.addColorStop(0.0, 'rgba(22, 26, 17, 0.17)');
  gGrad.addColorStop(0.5, 'rgba(22, 26, 17, 0.06)');
  gGrad.addColorStop(1.0, 'rgba(22, 26, 17, 0.0)');
  c.fillStyle = gGrad;
  c.fillRect(gx - gw * 0.5, 0, gw, h * 0.14);
 }

 // Slanted hip slash hand pocket on front-outer hip (between front u=0.50 and outer seam!)
 const slashTopU = side > 0 ? 0.64 : 0.36;
 const slashBotU = side > 0 ? 0.72 : 0.28;
 const xTop = slashTopU * w, yTop = h * 0.045;
 const xBot = slashBotU * w, yBot = h * 0.175;
 c.save();
 c.strokeStyle = 'rgba(22, 26, 16, 0.34)';
 c.lineWidth = 2.6;
 c.lineCap = 'round';
 c.beginPath();
 c.moveTo(xTop, yTop);
 c.lineTo(xBot, yBot);
 c.stroke();
 drawTopstitch(c, xTop - side * 5.5, yTop + 4, xBot - side * 5.5, yBot - 4, stitch, 1.3, [5, 5]);
 c.restore();
}

// Paint sculpted pelvis/seat (soft vertical gather ripples below waistband + slanted slash pockets + fly/back seam)
function paintPelvisCanvas(c, w, h, paint) {
 const primary = paint.colors?.primary || DEFAULT_COLORS.primary;
 const stitch = paint.colors?.stitch || DEFAULT_COLORS.stitch;

 paintOliveNylonBase(c, w, h, primary, 43);

 // Soft fine vertical gather pleats radiating downward from the ruched elastic waistband
 const gatherCount = 34;
 for (let i = 0; i < gatherCount; i++) {
  const gx = ((i + 0.5) / gatherCount) * w;
  const gw = (w / gatherCount) * 0.38;
  const gGrad = c.createLinearGradient(0, 0, 0, h * 0.36);
  gGrad.addColorStop(0.0, 'rgba(22, 26, 17, 0.18)');
  gGrad.addColorStop(0.5, 'rgba(22, 26, 17, 0.07)');
  gGrad.addColorStop(1.0, 'rgba(22, 26, 17, 0.0)');
  c.fillStyle = gGrad;
  c.fillRect(gx - gw * 0.5, 0, gw, h * 0.36);

  const hGrad = c.createLinearGradient(0, 0, 0, h * 0.30);
  hGrad.addColorStop(0.0, 'rgba(155, 165, 130, 0.11)');
  hGrad.addColorStop(1.0, 'rgba(155, 165, 130, 0.0)');
  c.fillStyle = hGrad;
  c.fillRect(gx + gw * 0.42, 0, gw * 0.78, h * 0.30);
 }

 // Subtle center-front faux-fly seam & J-stitch hint (u = 0.50)
 const fx = w * 0.50;
 c.strokeStyle = 'rgba(26, 30, 19, 0.28)';
 c.lineWidth = 1.8;
 c.beginPath();
 c.moveTo(fx, h * 0.06);
 c.lineTo(fx, h * 0.64);
 c.stroke();
 c.save();
 c.strokeStyle = stitch;
 c.lineWidth = 1.5;
 c.setLineDash([6, 5]);
 c.beginPath();
 c.moveTo(fx + w * 0.022, h * 0.08);
 c.lineTo(fx + w * 0.022, h * 0.50);
 c.quadraticCurveTo(fx + w * 0.022, h * 0.60, fx, h * 0.62);
 c.stroke();
 c.restore();

 // Subtle slanted side-seam slash hand pockets on BOTH front-outer hips
 for (const dir of [-1, 1]) {
  const xTop = (0.50 + dir * 0.178) * w;
  const yTop = h * 0.14;
  const xBot = (0.50 + dir * 0.236) * w;
  const yBot = h * 0.58;

  c.save();
  c.strokeStyle = 'rgba(22, 26, 16, 0.36)';
  c.lineWidth = 2.6;
  c.lineCap = 'round';
  c.beginPath();
  c.moveTo(xTop, yTop);
  c.lineTo(xBot, yBot);
  c.stroke();

  c.strokeStyle = 'rgba(148, 158, 122, 0.20)';
  c.lineWidth = 1.8;
  c.beginPath();
  c.moveTo(xTop - dir * 3.2, yTop);
  c.lineTo(xBot - dir * 3.2, yBot);
  c.stroke();

  drawTopstitch(c, xTop - dir * 6.5, yTop + 4, xBot - dir * 6.5, yBot - 4, stitch, 1.3, [5, 5]);

  c.strokeStyle = stitch;
  c.lineWidth = 2.2;
  c.beginPath();
  c.moveTo(xTop - 4.5, yTop); c.lineTo(xTop + 4.5, yTop);
  c.moveTo(xBot - 4.5, yBot); c.lineTo(xBot + 4.5, yBot);
  c.stroke();
  c.restore();
 }

 // Clean center-back rise seam (u = 0 and u = 1)
 c.strokeStyle = 'rgba(24, 28, 18, 0.26)';
 c.lineWidth = 2.2;
 for (const bx of [2, w - 2]) {
  c.beginPath();
  c.moveTo(bx, 0);
  c.lineTo(bx, h);
  c.stroke();
 }
 drawTopstitch(c, 8, 0, 8, h, stitch, 1.3, [6, 5]);
 drawTopstitch(c, w - 8, 0, w - 8, h, stitch, 1.3, [6, 5]);
}

// Paint refined multi-channel ruched elasticated high waistband
function paintWaistbandCanvas(c, w, h, paint) {
 const trim = paint.colors?.trim || paint.colors?.primary || DEFAULT_COLORS.trim;
 const stitch = paint.colors?.stitch || DEFAULT_COLORS.stitch;

 c.fillStyle = trim;
 c.fillRect(0, 0, w, h);
 addSubtleFabricGrain(c, w, h, 0.042, 57);

 // Fine vertical elastic shirring ripples synced to `buildTrousers` ruchedWaist geometry
 const cols = 384;
 for (let i = 0; i < cols; i++) {
  const u = i / cols;
  const wave = 0.72 * Math.sin(u * tau * 28) + 0.28 * Math.sin(u * tau * 56 + 0.6);
  const x = u * w;
  const sliceW = w / cols + 1;
  if (wave > 0) {
   c.fillStyle = `rgba(166, 176, 138, ${(wave * 0.16).toFixed(3)})`;
  } else {
   c.fillStyle = `rgba(22, 26, 16, ${(-wave * 0.21).toFixed(3)})`;
  }
  c.fillRect(x, 0, sliceW, h);
 }

 // 3 crisp horizontal elasticated tunnel stitching channels!
 const channels = [0.25, 0.50, 0.75];
 for (const f of channels) {
  const y = h * f;
  c.fillStyle = 'rgba(20, 24, 15, 0.24)';
  c.fillRect(0, y - 2.2, w, 4.4);
  c.fillStyle = 'rgba(155, 165, 128, 0.14)';
  c.fillRect(0, y + 2.2, w, 2.2);
  drawTopstitch(c, 0, y, w, y, stitch, 2.0, [7, 4]);
 }

 // Soft top edge fold shadow & clean bottom waistband seam shadow
 const topLip = c.createLinearGradient(0, 0, 0, h * 0.12);
 topLip.addColorStop(0, 'rgba(22, 26, 16, 0.20)');
 topLip.addColorStop(1, 'rgba(22, 26, 16, 0.0)');
 c.fillStyle = topLip;
 c.fillRect(0, 0, w, h * 0.12);

 const botLip = c.createLinearGradient(0, h * 0.84, 0, h);
 botLip.addColorStop(0, 'rgba(20, 24, 14, 0.0)');
 botLip.addColorStop(1, 'rgba(20, 24, 14, 0.30)');
 c.fillStyle = botLip;
 c.fillRect(0, h * 0.84, w, h * 0.16);
}

// Paint 3D bellows cargo pocket pouch with crisp flap overhang shadow & double-needle stitching
function paintPocketPouchCanvas(c, w, h, paint) {
 const base = paint.colors?.pockets || paint.colors?.primary || DEFAULT_COLORS.pockets;
 const stitch = paint.colors?.stitch || DEFAULT_COLORS.stitch;

 c.fillStyle = base;
 c.fillRect(0, 0, w, h);

 // Subtle utility fabric vertical sheen + soft bellows gusset side shading
 const g = c.createLinearGradient(0, 0, w, 0);
 g.addColorStop(0.0, 'rgba(22, 26, 16, 0.22)');
 g.addColorStop(0.16, 'rgba(140, 150, 116, 0.08)');
 g.addColorStop(0.50, 'rgba(152, 162, 126, 0.13)');
 g.addColorStop(0.84, 'rgba(140, 150, 116, 0.08)');
 g.addColorStop(1.0, 'rgba(22, 26, 16, 0.22)');
 c.fillStyle = g;
 c.fillRect(0, 0, w, h);

 // Crisp dark shadow right underneath the overlapping cargo pocket flap
 const flapSh = c.createLinearGradient(0, h * 0.24, 0, h * 0.44);
 flapSh.addColorStop(0.0, 'rgba(14, 18, 10, 0.46)');
 flapSh.addColorStop(0.40, 'rgba(16, 20, 12, 0.18)');
 flapSh.addColorStop(1.0, 'rgba(16, 20, 12, 0.0)');
 c.fillStyle = flapSh;
 c.fillRect(0, h * 0.24, w, h * 0.20);

 // Soft bottom gusset grounding shadow
 const botSh = c.createLinearGradient(0, h * 0.86, 0, h);
 botSh.addColorStop(0.0, 'rgba(18, 22, 13, 0.0)');
 botSh.addColorStop(1.0, 'rgba(18, 22, 13, 0.24)');
 c.fillStyle = botSh;
 c.fillRect(0, h * 0.86, w, h * 0.14);

 addSubtleFabricGrain(c, w, h, 0.045, 73);

 // Crisp double-needle perimeter topstitching around pouch face
 const m1 = w * 0.052;
 const m2 = w * 0.078;
 for (const m of [m1, m2]) {
  drawTopstitch(c, m, h - m, w - m, h - m, stitch, 2.2, [8, 5]);
  drawTopstitch(c, m, m, m, h - m, stitch, 2.2, [8, 5]);
  drawTopstitch(c, w - m, m, w - m, h - m, stitch, 2.2, [8, 5]);
 }
}

// Paint dedicated overlapping cargo pocket flap with crisp top fold sheen & bottom double-needle hem
function paintPocketFlapCanvas(c, w, h, paint) {
 const base = paint.colors?.pockets || paint.colors?.primary || DEFAULT_COLORS.pockets;
 const stitch = paint.colors?.stitch || DEFAULT_COLORS.stitch;

 c.fillStyle = base;
 c.fillRect(0, 0, w, h);

 // Crisp upper fold highlight + subtle bottom overhang edge darkening
 const g = c.createLinearGradient(0, 0, 0, h);
 g.addColorStop(0.0, 'rgba(162, 172, 136, 0.18)');
 g.addColorStop(0.35, 'rgba(142, 152, 118, 0.05)');
 g.addColorStop(0.82, 'rgba(24, 28, 18, 0.10)');
 g.addColorStop(1.0, 'rgba(18, 22, 13, 0.28)');
 c.fillStyle = g;
 c.fillRect(0, 0, w, h);

 addSubtleFabricGrain(c, w, h, 0.042, 89);

 // Double-needle rectangular perimeter stitching along flap edges
 const mx = w * 0.048;
 const my = h * 0.11;
 drawTopstitch(c, mx, h - my, w - mx, h - my, stitch, 2.4, [8, 5]);
 drawTopstitch(c, mx, h - my * 1.55, w - mx, h - my * 1.55, stitch, 1.8, [8, 5]);
 drawTopstitch(c, mx, my, mx, h - my, stitch, 2.2, [7, 5]);
 drawTopstitch(c, w - mx, my, w - mx, h - my, stitch, 2.2, [7, 5]);
 drawTopstitch(c, mx, my, w - mx, my, stitch, 1.8, [8, 5]);
}

// Gently curve a bellows pocket sub-mesh to hug the cylindrical curvature of the trouser leg
function curvePocketToLeg(mesh, width, sag, curveFactor = 0.60) {
 const geo = mesh.geometry;
 const pos = geo.attributes.position;
 const halfW = Math.max(0.04, width * 0.5);
 for (let i = 0; i < pos.count; i++) {
  const x = pos.getX(i);
  const z = pos.getZ(i);
  const nx = clamp(x / halfW, -1.08, 1.08);
  pos.setZ(i, z - sag * curveFactor * (nx * nx));
 }
 pos.needsUpdate = true;
 geo.computeVertexNormals();
}

export default {
 id: 'cargo_stripe_track_pants',
 title: "Missy's Olive Cargo 3-Stripe Wide Track Pants",
 slot: 'bottom',
 subcultureEra: '2020s Street-Utility Athleisure',
 materialSummary:
  'Dusty military-olive technical track nylon · Ruched 3-channel elastic high waistband · 3D bellows thigh cargo pockets · Triple off-white lower-leg side stripes',
 fitProfile: {
  mode: 'relaxed_wide',
  rise: 'high',
  silhouette: 'wide_leg_cargo_track',
  summary: 'Snug ruched high elastic waist expanding into generous wide-leg street-utility sweep',
 },
 showcaseBodies: ['curvy_hourglass', 'tall_lanky', 'plus_soft'],
 companionTopVBottom: 0.42,
 undergarment: 'briefs',
 undergarmentColor: '#2d3126',

 zones: {
  primary: {
   label: 'Wide Track Nylon Legs & Pelvis',
   defaultMaterial: 'nylon_track',
   baseMaterial: 'nylon_track',
  },
  pockets: {
   label: '3D Bellows Cargo Pockets & Flaps',
   defaultMaterial: 'nylon_track',
   baseMaterial: 'nylon_track',
  },
  trim: {
   label: 'Ruched Elastic High Waistband',
   defaultMaterial: 'nylon_track',
   baseMaterial: 'nylon_track',
  },
 },

 anchors: {
  outerLegStripes: {
   zone: 'primary',
   type: 'stripes',
   uRange: [0.685, 0.815],
   vRange: [0.0, 0.53],
   label: '3-Stripe Band',
  },
  thighCrest: {
   zone: 'primary',
   type: 'badge',
   sideFilter: 'outer_front_left',
   uvBox: [0.585, 0.725, 0.705, 0.820],
   label: 'Hip Crest',
  },
 },

 referencePaint: {
  colors: { ...DEFAULT_COLORS },
  materials: {
   primary: 'nylon_track',
   pockets: 'nylon_track',
   trim: 'nylon_track',
  },
  stripes: {
   color: DEFAULT_COLORS.stripes,
  },
  paintZone(zoneName, c, w, h, paint, anchors, helpers) {
   if (zoneName === 'primary') {
    paintLegCanvas(c, w, h, paint, anchors, helpers, +1);
    return true;
   }
   if (zoneName === 'leg_right') {
    paintLegCanvas(c, w, h, paint, anchors, helpers, -1);
    return true;
   }
   if (zoneName === 'pelvis') {
    paintPelvisCanvas(c, w, h, paint);
    return true;
   }
   if (zoneName === 'trim') {
    paintWaistbandCanvas(c, w, h, paint);
    return true;
   }
   if (zoneName === 'pockets') {
    paintPocketPouchCanvas(c, w, h, paint);
    return true;
   }
   if (zoneName === 'pocket_flap') {
    paintPocketFlapCanvas(c, w, h, paint);
    return true;
   }
   return false;
  },
 },

 build(ctx) {
  const { body, fit } = ctx;
  const isBase = ctx.renderMode === 'base' || ctx.renderMode === 'blueprint';
  const refPaint = this.referencePaint;
  const paint = {
   ...refPaint,
   colors: { ...(refPaint.colors || {}), ...(ctx.paintOverride?.colors || {}) },
   stripes: { ...(refPaint.stripes || {}), ...(ctx.paintOverride?.stripes || {}) },
  };
  const helpers = { uvToPx, uvRectToPx };

  // Build unified Left Half, Right Half, and Waistband canvases for the single sewn trouser atlas!
  let leftCanvas = null, rightCanvas = null, waistbandCanvas = null;
  if (typeof document !== 'undefined') {
   const makePanelCanvas = (w, h, drawFn) => {
    const cv = document.createElement('canvas');
    cv.width = w; cv.height = h;
    drawFn(cv.getContext('2d'), w, h);
    return cv;
   };
   if (isBase) {
    leftCanvas = makePanelCanvas(1024, 1664, (c, w, h) => {
     c.fillStyle = BASE_CLOTH_TONES.primary;
     c.fillRect(0, 0, w, h);
     addSubtleFabricGrain(c, w, h, 0.045, 19);
     if (ctx.renderMode === 'blueprint') {
      drawBlueprintAnchors(c, w, h, 'primary', this.anchors, 1.0, { side: +1 });
     }
    });
    rightCanvas = makePanelCanvas(1024, 1664, (c, w, h) => {
     c.fillStyle = BASE_CLOTH_TONES.primary;
     c.fillRect(0, 0, w, h);
     addSubtleFabricGrain(c, w, h, 0.045, 31);
     if (ctx.renderMode === 'blueprint') {
      drawBlueprintAnchors(c, w, h, 'primary', this.anchors, 1.0, { side: -1 });
     }
    });
    waistbandCanvas = makePanelCanvas(1024, 256, (c, w, h) => {
     c.fillStyle = BASE_CLOTH_TONES.trim;
     c.fillRect(0, 0, w, h);
     addSubtleFabricGrain(c, w, h, 0.045, 57);
    });
   } else {
    leftCanvas = makePanelCanvas(1024, 1664, (c, w, h) => paintLegCanvas(c, w, h, paint, this.anchors, helpers, +1));
    rightCanvas = makePanelCanvas(1024, 1664, (c, w, h) => paintLegCanvas(c, w, h, paint, this.anchors, helpers, -1));
    waistbandCanvas = makePanelCanvas(1024, 256, (c, w, h) => paintWaistbandCanvas(c, w, h, paint));
   }
  }

  const fallbackMat = ctx.zoneMaterial('primary', { uvWidth: 512, uvHeight: 512, side: T.DoubleSide });
  const pocketMat = ctx.zoneMaterial('pockets', { uvWidth: 512, uvHeight: 512 });
  const flapMat = ctx.zoneMaterial('pocket_flap', {
   uvWidth: 512,
   uvHeight: 256,
   materialPreset: 'nylon_track',
  });
  if (isBase) flapMat.color.set('#e2d9ca');

  // 1) Unified 4-Panel Sewn-Pattern Bifurcated Wide-Leg Track Trousers (ONE continuous mesh!)
  const ease = 0.028;
  const baggy = 0.86;
  const flare = 0.065;
  const lengthFrac = 0.99;

  const trousers = fit.buildTrousers(ctx, {
   name: 'CargoTrackPants',
   material: fallbackMat,
   fabric: 'cargo_nylon',
   leftCanvas,
   rightCanvas,
   waistbandCanvas,
   rise: 'high',
   lengthFrac,
   ease,
   baggy,
   flare,
   waistbandHeight: 0.092,
   ruchedWaist: true,
   rucheDepth: 0.013,
   simulate: true,
   simSteps: 32,
   addTailorSeams: true,
   isBlueprint: ctx.renderMode === 'blueprint',
  });

  // 2) 3D Sculpted Bellows Cargo Pockets mounted FLUSH onto the LIVE simulated unified outer thighs!
  const L = body.leg;
  const pocketV = 0.575;
  const pocketH = clamp(0.255 * L, 0.245, 0.32);
  const pockets = [];

  for (const { s, thigh } of trousers.legMeshes) {
   const uOuter = s > 0 ? 0.75 : 0.25;
   const mid = trousers.sampleSurface(s, uOuter, pocketV);
   const top = trousers.sampleSurface(s, uOuter, clamp(pocketV + 0.09));
   const bot = trousers.sampleSurface(s, uOuter, clamp(pocketV - 0.09));

   const legCx = s * body.thighSocket;
   const localR = Math.hypot(mid.x - legCx, mid.z);
   const pocketW = clamp(localR * 0.96, 0.205, 0.275);
   const widthRatio = clamp((pocketW * 0.5) / Math.max(0.14, localR), 0, 0.84);
   const sag = localR * (1 - Math.sqrt(1 - widthRatio * widthRatio));
   const protrude = 0.048;
   const pocketDepth = protrude + sag + 0.014;

   const radTop = Math.hypot(top.x - legCx, top.z);
   const radBot = Math.hypot(bot.x - legCx, bot.z);
   const pitch = -Math.atan2(radTop - radBot, Math.max(0.05, top.y - bot.y));
   const yaw = Math.atan2(mid.nx, mid.nz);

   const dx = mid.x - legCx;
   const dz = mid.z;
   const rLen = Math.hypot(dx, dz) || 1;
   const localPos = [
    dx - (dx / rLen) * (sag + 0.008),
    mid.y,
    dz - (dz / rLen) * (sag + 0.008),
   ];

   const pg = fit.buildBellowsPocket(ctx, thigh, localPos, [0, yaw, 0], {
    name: 'CargoPocket' + (s > 0 ? '_L' : '_R'),
    material: pocketMat,
    flapMaterial: flapMat,
    width: pocketW,
    height: pocketH,
    depth: pocketDepth,
    flapRatio: 0.31,
   });

   pg.rotation.order = 'YXZ';
   pg.rotation.set(pitch, yaw, 0);

   const pouchMesh = pg.getObjectByName(pg.name + '_Pouch');
   const flapMesh = pg.getObjectByName(pg.name + '_Flap');
   if (pouchMesh) curvePocketToLeg(pouchMesh, pocketW, sag, 0.56);
   if (flapMesh) curvePocketToLeg(flapMesh, pocketW * 1.05, sag, 0.60);

   pockets.push(pg);
  }

  return { trousers, pockets };
 },
};
