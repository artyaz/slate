// Sweetheart Boned Denim Corset — Sculpted Y2K / 2020s Vintage-Wash Tailored Bodice.
// Two-Layer Architecture:
//   Layer 1 (Base Cloth): Body-adaptive sweetheart neckline, dramatic pointed basque front hem,
//                         wide flat structured shoulder straps, 9 sculpted 3D vertical boning
//                         seam channels, bound neckline/hem piping, and exposed center-back zipper.
//   Layer 2 (Reference Paint): Medium-wash vintage indigo denim twill with sunlit faded seam
//                              roping along every boning ridge, deep indigo shadow creases,
//                              and crisp double-row golden-ochre topstitching.

import { clamp, sin, cos, PI } from '../../mesh.mjs';
import { smooth, bell } from '../../surface.mjs';
import { rng } from '../../design.mjs';
import { addSubtleFabricGrain } from '../materials.mjs';

// ---------------------------------------------------------------------------
// Shared Tailoring Geometry Curves (shared by 3D meshes & 2D denim painter
// so every painted seam fade & topstitch locks 100% to its 3D boning ridge!)
// ---------------------------------------------------------------------------

// Sculpted sweetheart neckline vTop(u):
//   u = 0.50 (center front): crisp heart V-dip at cleavage
//   u = 0.50 ± 0.09..0.14 (bust cup -> strap corner): single smooth couture balconette swell
//   u = 0.50 ± 0.245 (underarm): clean scoop clear of arm joint
//   u = 0.00 / 1.00 (center back): straight structured corset back neckline
function sweetheartVTop(u) {
 const du = Math.abs(u - 0.5); // 0 = center front, 0.25 = side, 0.5 = center back
 const base = 0.732;
 // Crisp sweetheart V-notch plunge at center front (du = 0)
 const vNotch = -0.044 * Math.exp(-Math.pow(du / 0.058, 1.48));
 // Single smooth continuous bust-cup arch sweeping cleanly into the wide strap root
 const cupBalconette = 0.025 * bell((du - 0.118) / 0.064);
 // Clean underarm clearance sweep
 const armScoop = -0.022 * bell((du - 0.245) / 0.064);
 // Slight clean dip at center back zipper top
 const backDip = -0.006 * bell((0.5 - du) / 0.065);
 return clamp(base + vNotch + cupBalconette + armScoop + backDip, 0.675, 0.785);
}

// Dramatic pointed basque / V-curved corset bottom hem vBottom(u):
//   u = 0.50 (center front): refined corset V-point dipping low to high-hip (~0.242)
//   u = 0.50 ± 0.24 (side waist): arches high (~0.384) to reveal flattering side waist triangles
//   u = 0.00 / 1.00 (back): structured straight-curved corset back hem (~0.356)
function basqueVBottom(u) {
 const du = Math.abs(u - 0.5);
 const sideHigh = 0.384;
 // Pointed front basque V-curve (crisp tip at du=0, sweeping cleanly up toward sides)
 const frontDip = -0.142 * Math.exp(-Math.pow(du / 0.132, 1.52));
 // Slight structural softening across the back bodice
 const backCurve = -0.028 * smooth((du - 0.26) / 0.16);
 return clamp(sideHigh + frontDip + backCurve, 0.235, 0.40);
}

// 9 vertical boning seam curves u(t) around the 360° corset (t = 0 hem -> t = 1 neckline).
// Princess & outer-front seams curve gently inward toward the basque point to accentuate the waist!
const BONING_CHANNELS = [
 { id: 'center_front',    uFn: () => 0.500,                                        width: 0.017, lift: 0.0052 },
 { id: 'princess_r',      uFn: t => 0.5 - (0.056 + 0.036 * Math.pow(t, 0.85)),     width: 0.016, lift: 0.0052 },
 { id: 'princess_l',      uFn: t => 0.5 + (0.056 + 0.036 * Math.pow(t, 0.85)),     width: 0.016, lift: 0.0052 },
 { id: 'side_front_r',    uFn: t => 0.5 - (0.126 + 0.038 * Math.pow(t, 0.85)),     width: 0.015, lift: 0.0048 },
 { id: 'side_front_l',    uFn: t => 0.5 + (0.126 + 0.038 * Math.pow(t, 0.85)),     width: 0.015, lift: 0.0048 },
 { id: 'side_r',          uFn: () => 0.250,                                        width: 0.014, lift: 0.0042 },
 { id: 'side_l',          uFn: () => 0.750,                                        width: 0.014, lift: 0.0042 },
 { id: 'back_princess_r', uFn: t => 0.128 + 0.012 * t,                             width: 0.014, lift: 0.0042 },
 { id: 'back_princess_l', uFn: t => 0.872 - 0.012 * t,                             width: 0.014, lift: 0.0042 },
];

// ---------------------------------------------------------------------------
// Layer 2 Canvas Painters — Rich Medium-Wash Vintage Indigo Denim Twill
// ---------------------------------------------------------------------------

function paintDenimTwillBase(c, w, h, baseHex, seed = 42) {
 const r = rng(seed);
 c.fillStyle = baseHex;
 c.fillRect(0, 0, w, h);

 // Soft vintage denim wash tonal variation (warm sunlit bust/front, richer indigo sides)
 const frontGrad = c.createRadialGradient(w * 0.5, h * 0.42, w * 0.04, w * 0.5, h * 0.48, w * 0.44);
 frontGrad.addColorStop(0, 'rgba(130, 168, 210, 0.24)');
 frontGrad.addColorStop(0.55, 'rgba(92, 132, 178, 0.08)');
 frontGrad.addColorStop(1, 'rgba(34, 58, 88, 0.18)');
 c.fillStyle = frontGrad;
 c.fillRect(0, 0, w, h);

 // Diagonal 3/1 right-hand indigo denim twill weave + light cotton weft slubs
 c.save();
 c.strokeStyle = 'rgba(210, 228, 248, 0.075)';
 c.lineWidth = 1.2;
 const diagStep = Math.max(4, Math.round(w / 180));
 for (let x = -h; x < w + h; x += diagStep) {
  c.beginPath();
  c.moveTo(x, 0);
  c.lineTo(x + h, h);
  c.stroke();
 }

 // Characteristic indigo warp vertical slubs (subtle uneven dyed yarn threads)
 const warpCount = Math.round((w * h) / 420);
 for (let i = 0; i < warpCount; i++) {
  const x = r() * w;
  const y = r() * h;
  const len = 10 + r() * 44;
  c.fillStyle = r() < 0.46
   ? `rgba(182, 206, 232, ${0.06 + r() * 0.09})`
   : `rgba(34, 56, 84, ${0.07 + r() * 0.09})`;
  c.fillRect(x, y, 1.3 + r() * 1.1, len);
 }

 // Subtle horizontal cotton weft flecks (authentic washed-denim texture!)
 const weftCount = Math.round((w * h) / 680);
 for (let i = 0; i < weftCount; i++) {
  const x = r() * w;
  const y = r() * h;
  const len = 4 + r() * 14;
  c.fillStyle = `rgba(222, 234, 248, ${0.05 + r() * 0.08})`;
  c.fillRect(x, y, len, 1.1);
 }
 c.restore();

 addSubtleFabricGrain(c, w, h, 0.045, seed + 13);
}

// Draw a crisp golden-ochre denim topstitch dashed line along a polyline [{x, y}]
function drawDenimTopstitch(c, pts, stitchHex, lineWidth = 2.0, dash = [6.5, 4.2]) {
 if (pts.length < 2) return;
 // Subtle dark needle-hole shadow just underneath stitch
 c.save();
 c.strokeStyle = 'rgba(22, 34, 52, 0.42)';
 c.lineWidth = lineWidth + 1.1;
 c.lineCap = 'round';
 c.setLineDash(dash);
 c.beginPath();
 c.moveTo(pts[0].x + 0.6, pts[0].y + 0.8);
 for (let i = 1; i < pts.length; i++) c.lineTo(pts[i].x + 0.6, pts[i].y + 0.8);
 c.stroke();

 // Crisp gold-ochre / warm wheat denim thread
 c.strokeStyle = stitchHex;
 c.lineWidth = lineWidth;
 c.beginPath();
 c.moveTo(pts[0].x, pts[0].y);
 for (let i = 1; i < pts.length; i++) c.lineTo(pts[i].x, pts[i].y);
 c.stroke();
 c.restore();
}

function paintPrimaryCorset(c, w, h, paint) {
 const baseHex = paint.colors?.primary || '#4b729c';
 const fadeHex = paint.colors?.fadeHighlight || '#84a8cf';
 const shadowHex = paint.colors?.seamShadow || '#29466a';
 const stitchHex = paint.colors?.stitch || '#d8ae72';
 const r = rng(109);

 paintDenimTwillBase(c, w, h, baseHex, 51);

 // Gentle sunlit fade across the twin bust-cup swells (matching studio reference lighting!)
 for (const s of [-1, 1]) {
  const cx = (0.5 + s * 0.082) * w;
  const cy = (1 - 0.66) * h;
  const g = c.createRadialGradient(cx, cy, w * 0.01, cx, cy, w * 0.095);
  g.addColorStop(0, 'rgba(164, 196, 228, 0.24)');
  g.addColorStop(0.6, 'rgba(130, 166, 204, 0.09)');
  g.addColorStop(1, 'rgba(75, 114, 156, 0)');
  c.fillStyle = g;
  c.fillRect(cx - w * 0.12, cy - w * 0.12, w * 0.24, w * 0.24);
 }

 // Paint every vertical boning channel with iconic vintage enzyme-wash seam roping
 // (deep indigo shadow pocket -> bright faded wash band -> twin golden-tan topstitch rows!)
 const steps = 56;
 for (const ch of BONING_CHANNELS) {
  const centerPts = [];
  const leftStitch = [];
  const rightStitch = [];
  const stitchOff = (ch.id.startsWith('back') || ch.id.startsWith('side_r') || ch.id.startsWith('side_l')) ? 7.5 : 9.2;

  for (let i = 0; i <= steps; i++) {
   const t = i / steps;
   const u = ch.uFn(t);
   const x = u * w;
   const y = (1 - t) * h;
   centerPts.push({ x, y });
   leftStitch.push({ x: x - stitchOff, y });
   rightStitch.push({ x: x + stitchOff, y });
  }

  // 1. Wide deep indigo seam shadow flanking the boning channel
  c.save();
  c.strokeStyle = shadowHex;
  c.globalAlpha = 0.52;
  c.lineWidth = 30;
  c.lineCap = 'round';
  c.beginPath();
  centerPts.forEach((p, i) => (i === 0 ? c.moveTo(p.x, p.y) : c.lineTo(p.x, p.y)));
  c.stroke();

  // 2. Crisp bright faded-indigo raised boning ridge highlight
  c.strokeStyle = fadeHex;
  c.globalAlpha = 0.66;
  c.lineWidth = 17;
  c.beginPath();
  centerPts.forEach((p, i) => (i === 0 ? c.moveTo(p.x, p.y) : c.lineTo(p.x, p.y)));
  c.stroke();

  // 3. Organic high-low enzyme-wash roping flecks along the boning ridge!
  for (let i = 0; i < steps * 2; i++) {
   const t = i / (steps * 2);
   const x = ch.uFn(t) * w;
   const y = (1 - t) * h;
   const jitter = (r() - 0.5) * 9;
   c.fillStyle = r() < 0.65
    ? `rgba(192, 218, 244, ${0.22 + r() * 0.24})`
    : `rgba(30, 52, 82, ${0.18 + r() * 0.20})`;
   c.fillRect(x + jitter - 4.5, y - 2, 8 + r() * 6, 3.4);
  }

  // 4. Fine dark center seam groove line right down the middle of the boning channel
  c.strokeStyle = shadowHex;
  c.globalAlpha = 0.52;
  c.lineWidth = 2.2;
  c.beginPath();
  centerPts.forEach((p, i) => (i === 0 ? c.moveTo(p.x, p.y) : c.lineTo(p.x, p.y)));
  c.stroke();
  c.restore();

  // 5. Crisp double-row golden-ochre topstitching flanking BOTH sides of the boning channel!
  drawDenimTopstitch(c, leftStitch, stitchHex, 2.7, [6.8, 3.8]);
  drawDenimTopstitch(c, rightStitch, stitchHex, 2.7, [6.8, 3.8]);
 }

 // Center-back zipper placket edges (at u = 0 and u = 1)
 for (const edgeX of [0, w]) {
  const dir = edgeX === 0 ? 1 : -1;
  c.save();
  c.fillStyle = 'rgba(30, 50, 78, 0.48)';
  c.fillRect(edgeX === 0 ? 0 : w - 18, 0, 18, h);
  c.fillStyle = 'rgba(138, 174, 212, 0.35)';
  c.fillRect(edgeX === 0 ? 4 : w - 12, 0, 8, h);
  c.restore();
  drawDenimTopstitch(
   c,
   [{ x: edgeX + dir * 13, y: 12 }, { x: edgeX + dir * 13, y: h - 12 }],
   stitchHex,
   2.2,
   [6.2, 3.8]
  );
 }

 // Sweetheart neckline (top, y near 0) & pointed basque hem (bottom, y near h)
 // Enzyme-wash roping + crisp parallel golden-tan hem/neckline topstitching!
 for (const isTop of [true, false]) {
  const edgeY = isTop ? 0 : h;
  const dir = isTop ? 1 : -1;

  // Soft dark crease just inside the folded edge
  const g = c.createLinearGradient(0, edgeY, 0, edgeY + dir * 32);
  g.addColorStop(0, 'rgba(154, 188, 222, 0.48)');
  g.addColorStop(0.32, 'rgba(34, 56, 86, 0.44)');
  g.addColorStop(1, 'rgba(34, 56, 86, 0)');
  c.fillStyle = g;
  c.fillRect(0, isTop ? 0 : h - 32, w, 32);

  // Subtle wash-roping texture ticks along the bound rim
  for (let x = 0; x < w; x += 9) {
   c.fillStyle = r() < 0.55 ? 'rgba(186, 212, 238, 0.22)' : 'rgba(32, 54, 82, 0.22)';
   c.fillRect(x, isTop ? 2 : h - 10, 5 + r() * 4, 8);
  }

  // Crisp parallel topstitching row tracing the neckline & basque hem!
  const sy = edgeY + dir * 18;
  drawDenimTopstitch(
   c,
   [{ x: 0, y: sy }, { x: w, y: sy }],
   stitchHex,
   2.7,
   [6.8, 3.8]
  );
 }
}

// Paint wide structured denim shoulder straps (aligned to buildShoulderStrap UV:
// u = 0.25 is outer top face, edges sit near u = 0.04 & u = 0.46; underside centered at u = 0.75)
function paintDenimStraps(c, w, h, paint) {
 const baseHex = paint.colors?.secondary || paint.colors?.primary || '#4e75a0';
 const stitchHex = paint.colors?.stitch || '#e5bc7a';

 paintDenimTwillBase(c, w, h, baseHex, 73);

 // Faded edge highlights & deep creases along both visible sides of the flat strap
 for (const faceCenter of [0.25, 0.75]) {
  const cx = faceCenter * w;
  // Soft sunlit center fade + crisp edge wash roping
  const g = c.createLinearGradient(cx - w * 0.22, 0, cx + w * 0.22, 0);
  g.addColorStop(0, 'rgba(176, 206, 236, 0.48)');
  g.addColorStop(0.16, 'rgba(30, 52, 82, 0.40)');
  g.addColorStop(0.5, 'rgba(136, 174, 212, 0.20)');
  g.addColorStop(0.84, 'rgba(30, 52, 82, 0.40)');
  g.addColorStop(1, 'rgba(176, 206, 236, 0.48)');
  c.fillStyle = g;
  c.fillRect(cx - w * 0.22, 0, w * 0.44, h);

  // Twin crisp golden-ochre topstitching rows running along BOTH edges of the strap!
  for (const edgeOff of [-0.145, 0.145]) {
   const sx = (faceCenter + edgeOff) * w;
   drawDenimTopstitch(
    c,
    [{ x: sx, y: 0 }, { x: sx, y: h }],
    stitchHex,
    3.2,
    [8.0, 4.2]
   );
  }
 }
}

// Paint 3D raised boning seam ridges & sweetheart/basque piping (buildTorsoStrip UV: u = 0.5 crest)
function paintDenimTrim(c, w, h, paint) {
 const baseHex = paint.colors?.trim || '#668eba';
 const stitchHex = paint.colors?.stitch || '#e8c284';

 paintDenimTwillBase(c, w, h, baseHex, 91);

 // Sunlit faded crest highlight right along u = 0.5, deeper indigo tucked into sides
 const g = c.createLinearGradient(0, 0, w, 0);
 g.addColorStop(0, 'rgba(26, 46, 72, 0.56)');
 g.addColorStop(0.26, 'rgba(38, 62, 94, 0.30)');
 g.addColorStop(0.5, 'rgba(186, 214, 242, 0.54)');
 g.addColorStop(0.74, 'rgba(38, 62, 94, 0.30)');
 g.addColorStop(1, 'rgba(26, 46, 72, 0.56)');
 c.fillStyle = g;
 c.fillRect(0, 0, w, h);

 // Delicate double topstitch highlight flanking the raised denim ridge
 for (const uPos of [0.35, 0.65]) {
  drawDenimTopstitch(
   c,
   [{ x: uPos * w, y: 0 }, { x: uPos * w, y: h }],
   stitchHex,
   2.5,
   [6.8, 4.0]
  );
 }
}

// ---------------------------------------------------------------------------
// Wardrobe Item Module Export
// ---------------------------------------------------------------------------
export default {
 id: 'sweetheart_denim_corset',
 title: 'Sweetheart Boned Denim Corset',
 slot: 'top',
 subcultureEra: 'Y2K Revival · Modern Street Couture',
 materialSummary: 'Vintage Medium-Wash Indigo Denim · 9 Raised Boning Seam Channels · Contrast Gold Topstitching · Exposed Silver Back Zipper',
 fitProfile: {
  mode: 'structured',
  bustBridge: 0.22,
  waistBridge: 0.08,
  summary: 'Structured boned corset cinching waist & sculpting bust with arched basque hem',
 },
 showcaseBodies: ['curvy_hourglass', 'petite_slim', 'plus_soft'],
 companionRise: 'low',
 undergarment: 'briefs',
 undergarmentColor: '#242129',

 zones: {
  primary: {
   label: 'Denim Corset Bodice',
   defaultMaterial: 'denim',
   baseMaterial: 'cotton_twill',
  },
  secondary: {
   label: 'Wide Denim Shoulder Straps',
   defaultMaterial: 'denim',
   baseMaterial: 'cotton_twill',
  },
  trim: {
   label: '3D Boning Ridges & Neck/Hem Binding',
   defaultMaterial: 'denim',
   baseMaterial: 'cotton_twill',
  },
  hardware: {
   label: 'Exposed Silver Back Zipper',
   defaultMaterial: 'hardware_metal',
   baseMaterial: 'hardware_metal',
  },
 },

 anchors: {
  centerPanel: {
   zone: 'primary',
   type: 'graphic',
   label: 'Center Panel',
   uvBox: [0.445, 0.16, 0.555, 0.85],
  },
  boningChannels: {
   zone: 'primary',
   type: 'stripes',
   label: 'Boning Channels',
   uRange: [0.32, 0.68],
   vRange: [0.06, 0.94],
  },
  sweetheartTrim: {
   zone: 'primary',
   type: 'trim_guide',
   label: 'Sweetheart Trim',
   uRange: [0.34, 0.66],
   vRange: [0.89, 0.99],
  },
  basqueHem: {
   zone: 'primary',
   type: 'trim_guide',
   label: 'Basque Point Hem',
   uRange: [0.34, 0.66],
   vRange: [0.01, 0.12],
  },
  allOverDenim: {
   zone: 'primary',
   type: 'pattern',
   label: 'All-Over Denim Wash',
   uvBox: [0.05, 0.16, 0.28, 0.84],
  },
 },

 referencePaint: {
  colors: {
   primary: '#4a719c',
   secondary: '#4e75a1',
   trim: '#648db9',
   hardware: '#d8e0ea',
   fadeHighlight: '#8eb3da',
   seamShadow: '#264366',
   stitch: '#e6bc7a',
  },
  materials: {
   primary: 'denim',
   secondary: 'denim',
   trim: 'denim',
   hardware: 'hardware_metal',
  },
  paintZone(zoneName, c, w, h, paint) {
   if (zoneName === 'primary') {
    paintPrimaryCorset(c, w, h, paint);
    return true;
   }
   if (zoneName === 'secondary') {
    paintDenimStraps(c, w, h, paint);
    return true;
   }
   if (zoneName === 'trim') {
    paintDenimTrim(c, w, h, paint);
    return true;
   }
   return false;
  },
 },

 // -------------------------------------------------------------------------
 // Layer 1 (Base Cloth): 100% Body-Adaptive 3D Corset Geometry Construction
 // -------------------------------------------------------------------------
 build(ctx) {
  const { fit, kit, rig } = ctx;

  const bodiceMat = ctx.zoneMaterial('primary', { uvWidth: 1024, uvHeight: 1024, vertexColors: true });
  const strapMat = ctx.zoneMaterial('secondary', { uvWidth: 512, uvHeight: 512, vertexColors: true });
  const trimMat = ctx.zoneMaterial('trim', { uvWidth: 512, uvHeight: 512, vertexColors: true });
  const hardwareMat = ctx.zoneMaterial('hardware', { vertexColors: false });

  // 1. Main Sculpted Boned Corset Torso Shell
  //    Subtle radial panel puff between boning channels + crisp structured cinch!
  const shell = fit.buildTorsoShell(ctx, {
   name: 'DenimCorset_Bodice',
   material: bodiceMat,
   cols: 96,
   rows: 52,
   vBottom: basqueVBottom,
   vTop: sweetheartVTop,
   // Slight extra clearance at bottom point so center basque tip layers cleanly over low-rise trousers
   ease: (u, t) => 0.030 + 0.007 * (1 - t),
   mode: 'structured',
   bustBridge: 0.22,
   waistBridge: 0.08,
   thickness: 0.012,
   aoStrength: 0.13,
   radialMod: (u, t) => {
    // Subtle sculptural boning-seam channeling: delicate ridge at each boning line,
    // soft tucked seam crease right beside it, and gentle tailored panel fullness between!
    let mod = 0;
    for (const ch of BONING_CHANNELS) {
     const d = Math.abs(u - ch.uFn(t));
     if (d < 0.022) {
      const ridge = 0.0022 * Math.exp(-Math.pow(d / 0.005, 2));
      const crease = -0.0014 * Math.exp(-Math.pow((d - 0.009) / 0.005, 2));
      mod += ridge + crease;
     }
    }
    return mod;
   },
  });

  // 2. Nine 3D Raised Vertical Boning Seam Channels glued smoothly to the corset shell
  const boningStrips = [];
  for (const ch of BONING_CHANNELS) {
   const strip = fit.buildTorsoStrip(ctx, {
    name: `CorsetBoning_${ch.id}`,
    material: trimMat,
    width: ch.width,
    lift: ch.lift,
    steps: 32,
    samplePoint: t => {
     // Trim slightly inside top/bottom edges so strips seat cleanly inside neckline & hem binding
     const tt = 0.02 + 0.96 * t;
     return shell.sample(ch.uFn(tt), tt, 0.0012);
    },
   });
   boningStrips.push(strip);
  }

  // 3. Crisp 3D Denim Edge Binding tracing BOTH the Sweetheart Neckline & Pointed Basque Hem
  const neckBinding = fit.buildTorsoStrip(ctx, {
   name: 'CorsetNecklineBinding',
   material: trimMat,
   width: 0.017,
   lift: 0.0062,
   steps: 76,
   samplePoint: t => {
    // Trace continuously around torso from center back (0.005) -> front sweetheart (0.5) -> back (0.995)
    const u = 0.005 + 0.990 * t;
    return shell.sample(u, 0.992, 0.0015);
   },
  });

  const hemBinding = fit.buildTorsoStrip(ctx, {
   name: 'CorsetBasqueHemBinding',
   material: trimMat,
   width: 0.019,
   lift: 0.0068,
   steps: 76,
   samplePoint: t => {
    const u = 0.005 + 0.990 * t;
    return shell.sample(u, 0.008, 0.0018);
   },
  });

  // 4. Wide Structured Flat Denim Shoulder Straps seated cleanly on front balconette corners
  //    and hugging body.shoulderTop snugly into the back bodice (zero hover gap)!
  const straps = [];
  for (const side of [-1, 1]) {
   const uFront = 0.5 + side * 0.136;
   const uBack = 0.5 + side * 0.364;
   const strap = fit.buildShoulderStrap(ctx, side, {
    name: `CorsetStrap_${side < 0 ? 'R' : 'L'}`,
    material: strapMat,
    uFront,
    vFront: sweetheartVTop(uFront) - 0.026,
    uBack,
    vBack: sweetheartVTop(uBack) - 0.026,
    shoulderInset: 0.46,
    width: 0.074,
    thickness: 0.015,
    ease: 0.015,
    steps: 32,
   });
   straps.push(strap);
  }

  // 5. Exposed Metallic Silver Center-Back Zipper + Outward-Facing Back Pull Tab
  const zipperSample = t => {
   const tt = 0.03 + 0.94 * t;
   return shell.sample(0.0, tt, 0.0055);
  };
  const backZipper = fit.buildZipper(ctx, {
   name: 'CorsetBackZipper',
   material: hardwareMat,
   pullMaterial: hardwareMat,
   samplePoint: zipperSample,
   radius: 0.010,
   pullT: 0.91,
   steps: 26,
  });

  // Add crisp outward-facing (-Z) metallic slider body & dangling teardrop pull on the back face
  // (since buildZipper's built-in slider offsets in +Z for front zippers!)
  const pullPt = zipperSample(0.91);
  kit.oval(backZipper, hardwareMat, pullPt.x, pullPt.y, pullPt.z - 0.009, 0.014, 0.017, 0.009);
  kit.oval(backZipper, hardwareMat, pullPt.x, pullPt.y - 0.030, pullPt.z - 0.014, 0.010, 0.024, 0.006);

  // Subtle horizontal metallic zipper teeth ticks along the exposed silver center-back track
  for (let i = 1; i <= 14; i++) {
   const p = zipperSample(i / 15);
   kit.oval(backZipper, hardwareMat, p.x, p.y, p.z - 0.004, 0.015, 0.004, 0.005);
  }

  return {
   shell,
   boningStrips,
   neckBinding,
   hemBinding,
   straps,
   backZipper,
   root: rig.chest,
  };
 },
};
