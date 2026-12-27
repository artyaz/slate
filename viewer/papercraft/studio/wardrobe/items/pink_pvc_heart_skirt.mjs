// Quinni's Translucent Hot-Pink Belted PVC Mini Skirt (`pink_pvc_heart_skirt`)
// Late-90s / Harajuku cyber-pop translucent glossy hot-pink vinyl A-line mini skirt
// with 3D opaque bound panel seams, 3D bottom hem piping, high-waisted bound waistband,
// integrated glossy belt, sculpted belt loops (with elongated front seam tabs), and a
// chunky 3D molded tactical side-release snap buckle at center front waist.

import * as T from '../../vendor/three.module.min.js';
import { clamp, sin, cos, PI, tau, group } from '../../mesh.mjs';
import { grid, smooth, tones } from '../../surface.mjs';

// Smooth maximum helper so the architectural A-line cone smoothly clears full hips/belly
// without ever creating a crease or clipping the base body.
function softMax(a, b, k = 0.032) {
 const h = clamp(0.5 + (0.5 * (b - a)) / k, 0, 1);
 return a * (1 - h) + b * h + k * h * (1 - h);
}

// Build a seamless closed 3D piping ring following a periodic 3D curve fn(u) => [x, y, z]
function buildClosedPipeGeo(sampleFn, uSegs = 88, rSegs = 10, radius = 0.011, radialOutFn = null) {
 return grid(uSegs, rSegs, (u, v) => {
  const c = sampleFn(u);
  const eps = 1 / uSegs;
  const pPrev = sampleFn((u - eps + 1) % 1);
  const pNext = sampleFn((u + eps) % 1);
  const tang = new T.Vector3(pNext[0] - pPrev[0], pNext[1] - pPrev[1], pNext[2] - pPrev[2]).normalize();
  const out = radialOutFn
   ? radialOutFn(u)
   : new T.Vector3(c[0], 0, c[2]).normalize();
  // Orthogonalize frame around tangent
  const binorm = new T.Vector3().crossVectors(tang, out).normalize();
  const norm = new T.Vector3().crossVectors(binorm, tang).normalize();
  const ang = tau * v;
  const px = c[0] + (norm.x * cos(ang) + binorm.x * sin(ang)) * radius;
  const py = c[1] + (norm.y * cos(ang) + binorm.y * sin(ang)) * radius;
  const pz = c[2] + (norm.z * cos(ang) + binorm.z * sin(ang)) * radius;
  return [px, py, pz, u, v];
 }, false, true);
}

// Build a sculpted 3D vinyl binding seam strip running vertically along t in [0, 1]
function buildSeamBindingGeo(sampleFn, steps = 36, width = 0.019, lift = 0.0085, recess = 0.0035) {
 return grid(10, steps, (u, t) => {
  const c = sampleFn(t);
  const dt = 0.5 / steps;
  const p0 = sampleFn(clamp(t - dt, 0, 1));
  const p1 = sampleFn(clamp(t + dt, 0, 1));
  const tang = new T.Vector3(p1[0] - p0[0], p1[1] - p0[1], p1[2] - p0[2]).normalize();
  const out = new T.Vector3(c[3], 0, c[4]).normalize();
  const across = new T.Vector3().crossVectors(tang, out).normalize();
  const a = tau * (u - 0.5);
  // Plump rounded half-pill vinyl binding wrapping slightly onto both sides of the seam
  const wOff = sin(a) * width * 0.5;
  const hRaw = cos(a);
  const hOff = hRaw >= 0 ? hRaw * lift : hRaw * recess;
  // Slightly taper the very top where it tucks inside the waistband
  const topTaper = smooth(t / 0.06);
  const scale = 0.72 + 0.28 * topTaper;
  return [
   c[0] + across.x * wOff * scale + out.x * hOff * scale,
   c[1] + across.y * wOff * scale + out.y * hOff * scale,
   c[2] + across.z * wOff * scale + out.z * hOff * scale,
   u,
   t,
  ];
 }, false, true);
}

// Helper to create a softly rounded/beveled rectangular block for molded plastic buckle parts
function makeRoundedBox(w, h, d, bevel = 0.006, segs = 4) {
 const geo = new T.BoxGeometry(w, h, d, segs, segs, Math.max(2, segs - 1));
 const pos = geo.attributes.position;
 const hw = w * 0.5, hh = h * 0.5, hd = d * 0.5;
 const bx = Math.min(bevel, hw * 0.45);
 const by = Math.min(bevel, hh * 0.45);
 const bz = Math.min(bevel, hd * 0.45);
 for (let i = 0; i < pos.count; i++) {
  let x = pos.getX(i), y = pos.getY(i), z = pos.getZ(i);
  const ix = clamp(x, -(hw - bx), hw - bx);
  const iy = clamp(y, -(hh - by), hh - by);
  const iz = clamp(z, -(hd - bz), hd - bz);
  const dx = x - ix, dy = y - iy, dz = z - iz;
  const len = Math.hypot(dx / (bx || 1), dy / (by || 1), dz / (bz || 1));
  if (len > 1) {
   x = ix + dx / len;
   y = iy + dy / len;
   z = iz + dz / len;
  }
  // Gentle ergonomic curve hugging the waist contour (edges curve slightly back in -Z)
  const curveBack = -0.010 * ((x / (hw || 1)) ** 2);
  pos.setXYZ(i, x, y, z + curveBack);
 }
 geo.computeVertexNormals();
 return geo;
}

// Sculpted 3D molded side-release tactical snap buckle (authentic Harajuku / Dolls Kill PVC belt hardware!)
function buildTacticalBuckle(ctx, parent, pos, normalVec, scale, hardwareMat, accentMat, shadowMat) {
 const { kit } = ctx;
 const bg = group(parent, 'TacticalSnapBuckle', pos[0], pos[1], pos[2]);
 const n = new T.Vector3(...normalVec).normalize();
 bg.quaternion.setFromUnitVectors(new T.Vector3(0, 0, 1), n);
 bg.scale.setScalar(scale);

 // Bold, chunky molded plastic proportions matching the iconic reference product photo
 const totalW = 0.168;
 const bodyH = 0.108;
 const bodyD = 0.034;

 // Dark recessed interior backing plate so the U-notches, snap seam, and strap slots read razor-sharp!
 const recessBackGeo = makeRoundedBox(totalW * 0.86, bodyH * 0.74, bodyD * 0.48, 0.004, 3);
 if (shadowMat.vertexColors) tones(recessBackGeo, () => [0.72, 0.68, 0.72]);
 kit.mesh(bg, recessBackGeo, shadowMat, 0, 0, bodyD * 0.18).name = 'BuckleRecessBack';

 // 1) Central Female Receiver Shell (left-to-center, with bold sculpted top/bottom U-cutouts)
 const shellW = totalW * 0.55;
 const shellCenterX = -totalW * 0.055;
 const shellGeo = makeRoundedBox(shellW, bodyH * 0.96, bodyD, 0.009, 6);
 const sPos = shellGeo.attributes.position;
 for (let i = 0; i < sPos.count; i++) {
  const x = sPos.getX(i), y = sPos.getY(i), z = sPos.getZ(i);
  // Deep scalloped finger-release cutout arch along top & bottom edges of receiver
  const archT = Math.exp(-(((x - shellW * 0.18) / (shellW * 0.27)) ** 2));
  const ySign = Math.sign(y);
  const edgeMask = smooth((Math.abs(y) - bodyH * 0.18) / (bodyH * 0.24));
  const yCarved = y - ySign * 0.017 * archT * edgeMask;
  const zCrown = z > 0 ? 0.004 * (1 - ((y / (bodyH * 0.5)) ** 2)) : 0;
  sPos.setXYZ(i, x, yCarved, z + zCrown);
 }
 shellGeo.computeVertexNormals();
 if (hardwareMat.vertexColors) {
  tones(shellGeo, (_, y, z) => {
   const k = clamp(0.92 + 0.08 * smooth((z + bodyD * 0.5) / bodyD) - 0.06 * Math.abs(y / bodyH), 0.80, 1);
   return [k, k, k];
  });
 }
 kit.mesh(bg, shellGeo, hardwareMat, shellCenterX, 0, bodyD * 0.46).name = 'BuckleReceiver';

 // 2) Raised Center Sculpted Face Plate with crisp beveled edges
 const plateGeo = makeRoundedBox(shellW * 0.64, bodyH * 0.62, bodyD * 0.36, 0.005, 4);
 if (hardwareMat.vertexColors) tones(plateGeo, () => [1.0, 1.0, 1.0]);
 kit.mesh(bg, plateGeo, hardwareMat, shellCenterX - 0.005, 0, bodyD * 0.92).name = 'BuckleFacePlate';

 // Crisp recessed snap-joint groove between female receiver & male plug
 const seamSlotGeo = makeRoundedBox(0.009, bodyH * 0.78, bodyD * 0.86, 0.002, 2);
 if (shadowMat.vertexColors) tones(seamSlotGeo, () => [0.68, 0.65, 0.68]);
 kit.mesh(bg, seamSlotGeo, shadowMat, shellCenterX + shellW * 0.50, 0, bodyD * 0.46).name = 'BuckleSnapSeam';

 // 3) Side-Release Male Prong Pinch Tabs (iconic top & bottom curved pinch-release buttons!)
 for (const sy of [-1, 1]) {
  const tabGeo = makeRoundedBox(0.038, 0.025, bodyD * 0.80, 0.006, 4);
  if (hardwareMat.vertexColors) tones(tabGeo, () => [0.98, 0.98, 0.98]);
  const tab = kit.mesh(bg, tabGeo, hardwareMat, shellCenterX + shellW * 0.21, sy * (bodyH * 0.45), bodyD * 0.46);
  tab.rotation.z = sy * 0.09;
  tab.name = 'BuckleReleaseTab_' + (sy > 0 ? 'Top' : 'Bot');

  // Tactile grip ribs along the pinch edge
  for (const gx of [-0.009, 0, 0.009]) {
   const ribGeo = makeRoundedBox(0.0036, 0.006, bodyD * 0.62, 0.001, 2);
   if (accentMat.vertexColors) tones(ribGeo, () => [0.82, 0.82, 0.82]);
   kit.mesh(bg, ribGeo, accentMat, shellCenterX + shellW * 0.21 + gx, sy * (bodyH * 0.565), bodyD * 0.46);
  }
 }

 // 4) Male Plug Shoulder Block (right side of buckle)
 const maleGeo = makeRoundedBox(totalW * 0.21, bodyH * 0.88, bodyD * 0.92, 0.006, 4);
 if (hardwareMat.vertexColors) tones(maleGeo, () => [0.97, 0.97, 0.97]);
 kit.mesh(bg, maleGeo, hardwareMat, totalW * 0.30, 0, bodyD * 0.40).name = 'BuckleMaleBlock';

 // 5) Left & Right Slotted Strap-Feed Frame Loops (open outer bars where the glossy belt threads through!)
 for (const sx of [-1, 1]) {
  const outerX = sx * (totalW * 0.485);
  const barGeo = makeRoundedBox(0.017, bodyH * 0.96, bodyD * 0.82, 0.004, 3);
  if (hardwareMat.vertexColors) tones(barGeo, () => [0.96, 0.96, 0.96]);
  kit.mesh(bg, barGeo, hardwareMat, outerX, 0, bodyD * 0.28).name = 'BuckleEndBar_' + sx;

  const armSpan = sx < 0 ? 0.042 : 0.036;
  const armCenterX = sx < 0 ? outerX + armSpan * 0.45 : outerX - armSpan * 0.45;
  for (const sy of [-1, 1]) {
   const armGeo = makeRoundedBox(armSpan, 0.016, bodyD * 0.80, 0.003, 3);
   if (hardwareMat.vertexColors) tones(armGeo, () => [0.94, 0.94, 0.94]);
   kit.mesh(bg, armGeo, hardwareMat, armCenterX, sy * (bodyH * 0.40), bodyD * 0.30);
  }
 }

 return bg;
}

const SEAM_US = [0.115, 0.25, 0.385, 0.615, 0.75, 0.885];

const pinkPvcHeartSkirt = {
 id: 'pink_pvc_heart_skirt',
 title: "Quinni's Translucent Hot-Pink Belted PVC Mini Skirt",
 slot: 'bottom',
 subcultureEra: 'Late-90s / Harajuku Cyber-Pop PVC',
 materialSummary: 'Translucent glossy clearcoat hot-pink PVC vinyl · Opaque bound panel seams & hem piping · Chunky tactical snap-buckle belt',
 fitProfile: {
  mode: 'structured',
  summary: 'Snug high-waisted belted waistband flaring into a crisp stiff A-line translucent PVC mini cone over dark fitted boyshorts',
 },
 showcaseBodies: ['petite_slim', 'curvy_hourglass', 'plus_soft'],
 companionTopVBottom: 0.44,
 undergarment: 'boyshorts',
 undergarmentColor: '#1b1822',

 zones: {
  primary: {
   label: 'Translucent PVC Skirt Panels',
   defaultMaterial: 'pvc_translucent',
   baseMaterial: 'pvc_translucent',
  },
  trim: {
   label: 'Opaque Vinyl Seam Binding, Hem Piping & Belt',
   defaultMaterial: 'pvc_opaque',
   baseMaterial: 'pvc_opaque',
  },
  hardware: {
   label: 'Molded Tactical Snap Buckle',
   defaultMaterial: 'hardware_plastic',
   baseMaterial: 'hardware_plastic',
  },
 },

 anchors: {
  panelBody: {
   zone: 'primary',
   type: 'pattern',
   uvBox: [0.40, 0.22, 0.60, 0.72],
   label: 'PVC Panel',
  },
  seamBinding: {
   zone: 'primary',
   type: 'trim_guide',
   uRange: [0.365, 0.405],
   vRange: [0.12, 0.88],
   label: 'Seam',
  },
  beltHardware: {
   zone: 'primary',
   type: 'badge',
   uvBox: [0.43, 0.75, 0.57, 0.90],
   label: 'Belt / Buckle',
  },
  hemTrim: {
   zone: 'primary',
   type: 'trim_guide',
   vRange: [0.0, 0.11],
   label: 'Bound Hem',
  },
 },

 referencePaint: {
  colors: {
   primary: '#ff3b9a',
   trim: '#f51f85',
   hardware: '#ff78c0',
  },
  materials: {
   primary: 'pvc_translucent',
   trim: 'pvc_opaque',
   hardware: 'hardware_plastic',
  },
  paintZone(zoneName, c, w, h, paint) {
   if (zoneName !== 'primary') {
    // Crisp solid clearcoat vinyl / molded plastic for opaque trim & tactical hardware
    return false;
   }

   const basePink = paint.colors?.primary || '#ff3b9a';
   // 1) Luminous translucent bubblegum hot-pink PVC base with subtle top-to-hem vinyl richness
   const bgGrad = c.createLinearGradient(0, 0, 0, h);
   bgGrad.addColorStop(0.0, '#ff268d');
   bgGrad.addColorStop(0.20, basePink);
   bgGrad.addColorStop(0.84, '#ff46a3');
   bgGrad.addColorStop(1.0, '#ff228b');
   c.fillStyle = bgGrad;
   c.fillRect(0, 0, w, h);

   // 2) Subtle thicker-vinyl edge tint hugging each of the 6 bound panel seams & center-back seam
   const allSeams = [0.0, ...SEAM_US, 1.0];
   for (const su of allSeams) {
    const sx = su * w;
    const sw = w * 0.022;
    const g = c.createLinearGradient(sx - sw, 0, sx + sw, 0);
    g.addColorStop(0.0, 'rgba(215, 10, 110, 0.00)');
    g.addColorStop(0.36, 'rgba(232, 16, 122, 0.28)');
    g.addColorStop(0.50, 'rgba(255, 58, 156, 0.48)');
    g.addColorStop(0.64, 'rgba(232, 16, 122, 0.28)');
    g.addColorStop(1.0, 'rgba(215, 10, 110, 0.00)');
    c.fillStyle = g;
    c.fillRect(sx - sw, 0, sw * 2, h);
   }

   // Subtle deeper magenta refraction band along the bottom hem binding
   const hemGrad = c.createLinearGradient(0, h * 0.87, 0, h);
   hemGrad.addColorStop(0.0, 'rgba(225, 12, 114, 0.0)');
   hemGrad.addColorStop(0.68, 'rgba(225, 12, 114, 0.24)');
   hemGrad.addColorStop(1.0, 'rgba(248, 30, 132, 0.48)');
   c.fillStyle = hemGrad;
   c.fillRect(0, h * 0.87, w, h * 0.13);

   // 3) Crisp glossy clear-vinyl specular highlight ribbons (signature shiny PVC studio reflection!)
   const glossStreaks = [
    // Iconic sleek curved vinyl gloss highlight on center front panel
    { u: 0.478, v0: 0.10, v1: 0.90, rx: 0.020, alpha: 0.64, skew: -0.012 },
    { u: 0.556, v0: 0.16, v1: 0.84, rx: 0.010, alpha: 0.44, skew: 0.006 },
    // Crisp side-wing clear vinyl studio streaks (just like the reference product photo!)
    { u: 0.312, v0: 0.10, v1: 0.88, rx: 0.015, alpha: 0.54, skew: -0.014 },
    { u: 0.688, v0: 0.10, v1: 0.88, rx: 0.015, alpha: 0.52, skew: 0.014 },
    // Outer side & back panel glossy catches
    { u: 0.184, v0: 0.14, v1: 0.84, rx: 0.013, alpha: 0.40, skew: -0.008 },
    { u: 0.816, v0: 0.14, v1: 0.84, rx: 0.013, alpha: 0.40, skew: 0.008 },
    { u: 0.056, v0: 0.16, v1: 0.82, rx: 0.012, alpha: 0.34, skew: 0.005 },
    { u: 0.944, v0: 0.16, v1: 0.82, rx: 0.012, alpha: 0.34, skew: -0.005 },
   ];

   c.save();
   for (const st of glossStreaks) {
    const cx = st.u * w;
    const yTop = (1 - st.v1) * h;
    const yBot = (1 - st.v0) * h;
    const midY = (yTop + yBot) * 0.5;
    const rh = (yBot - yTop) * 0.5;
    const rw = st.rx * w;

    c.save();
    c.translate(cx, midY);
    c.transform(1, 0, st.skew * 4.5, 1, 0, 0);
    // Crisp high-gloss core with clean liquid-plastic edge falloff
    const rad = c.createRadialGradient(0, 0, rw * 0.18, 0, 0, Math.max(rw, rh));
    rad.addColorStop(0.0, `rgba(255, 252, 255, ${st.alpha})`);
    rad.addColorStop(0.42, `rgba(255, 232, 246, ${st.alpha * 0.68})`);
    rad.addColorStop(0.72, `rgba(255, 198, 232, ${st.alpha * 0.24})`);
    rad.addColorStop(1.0, 'rgba(255, 185, 224, 0.0)');
    c.scale(1, rh / rw);
    c.fillStyle = rad;
    c.beginPath();
    c.arc(0, 0, rw, 0, tau);
    c.fill();
    c.restore();
   }
   c.restore();

   return true;
  },
 },

 build(ctx) {
  const { body, kit, rig, fit, renderMode } = ctx;
  const isBase = renderMode === 'base' || renderMode === 'blueprint';
  const skirtGroup = group(rig.hips, 'PinkPVCHeartSkirt');

  // --- Materials (Two-Layer Base Cloth / Blueprint vs Reference Paint) ---
  const pvcMat = ctx.zoneMaterial('primary', {
   uvWidth: 1024,
   uvHeight: 512,
   vertexColors: false,
   side: T.DoubleSide,
   extra: isBase
    ? {
       roughness: 0.14,
       clearcoat: 0.85,
       clearcoatRoughness: 0.10,
       depthWrite: false,
      }
    : {
       opacity: 0.48,
       roughness: 0.05,
       clearcoat: 1.0,
       clearcoatRoughness: 0.035,
       reflectivity: 1.0,
       ior: 1.52,
       depthWrite: false,
      },
  });

  const trimMat = ctx.zoneMaterial('trim', {
   vertexColors: true,
   extra: isBase
    ? { roughness: 0.34, clearcoat: 0.45, clearcoatRoughness: 0.25 }
    : { roughness: 0.10, clearcoat: 1.0, clearcoatRoughness: 0.07 },
  });

  // Slightly deeper candy-magenta opaque material for belt strap & buckle grip contrast
  const trimDeepMat = trimMat.clone();
  if (!isBase) {
   trimDeepMat.color.set('#d2146e');
  }

  // Deep berry-magenta shadow recess material so buckle cutouts & snap seams pop cleanly!
  const buckleShadowMat = trimMat.clone();
  if (!isBase) {
   buckleShadowMat.color.set('#9c0a52');
   buckleShadowMat.roughness = 0.38;
   buckleShadowMat.clearcoat = 0.3;
  } else {
   buckleShadowMat.color.set('#847c74');
  }

  const hardwareMat = ctx.zoneMaterial('hardware', {
   vertexColors: true,
   extra: isBase
    ? { roughness: 0.30, clearcoat: 0.55, clearcoatRoughness: 0.22 }
    : { roughness: 0.20, clearcoat: 0.78, clearcoatRoughness: 0.14 },
  });

  // --- Parametric Landmarks & Unified A-Line Cone Surface ---
  const vWBTop = body.v.waist;           // 0.41 (snug natural high waist, cleanly below companionTopVBottom=0.44)
  const vWBBot = 0.315;                  // crisp ~3" belted high waistband
  const vBeltMid = (vWBTop + vWBBot) * 0.5;
  const vBeltHalf = (vWBTop - vWBBot) * 0.32;

  const yTop = body.yAt(vWBTop);
  const yWBBot = body.yAt(vWBBot);
  const ySkirtStart = yWBBot + 0.014;    // tucked cleanly inside lower edge of opaque waistband
  const yBottom = body.yAt('lowHip') - body.leg * 0.30;
  const yPivot = body.yAt('highHip');

  // Exact monotone inverse of body.yAt(v) so our torso clearance check NEVER under-clears
  // curvy glutes or full bellies at any vertical height!
  function vForY(yTarget) {
   let lo = 0.0, hi = 0.50;
   for (let iter = 0; iter < 8; iter++) {
    const mid = (lo + hi) * 0.5;
    if (body.yAt(mid) < yTarget) lo = mid;
    else hi = mid;
   }
   return (lo + hi) * 0.5;
  }

  const hemOpts = {
   yTop,
   yBottom,
   ease: 0.028,
   flareX: 0.175,
   flareZ: 0.155,
   hipCling: 0.15,
  };
  const safeOpts = {
   yTop,
   yBottom,
   ease: 0.042,
   flareX: 0.05,
   flareZ: 0.055,
   hipCling: 0.90,
  };

  // Unified architectural A-line cone sampler (t=0 at waistband join, t=1 at bottom hem).
  // Every PVC panel vertex, vertical seam binding, and hem pipe samples THIS exact surface!
  function sampleSkirt(u, t, extraOut = 0) {
   const a = tau * (u - 0.5);
   const sa = sin(a), ca = cos(a);
   const pStart = body.torsoPoint(u, vWBBot + 0.014, { ease: 0.024, mode: 'cling', waistBridge: 0.04 });
   const pHem = body.skirtPoint(u, 1.0, hemOpts);

   const y = ySkirtStart + (yBottom - ySkirtStart) * t;
   // Crisp geometric stiff-vinyl A-line expansion from waistband to hem
   const tLine = Math.pow(clamp(t), 0.88);
   let x = pStart.x + (pHem.x - pStart.x) * tLine;
   let z = pStart.z + (pHem.z - pStart.z) * tLine;

   // Guarantee generous airy clearance over curvy hips, sculpted glutes, and soft belly!
   const tFull = clamp((yTop - y) / Math.max(0.08, yTop - yBottom));
   const pSafe = body.skirtPoint(u, tFull, safeOpts);
   const zCenter = -0.018 * tFull;
   let rSafe = Math.hypot(pSafe.x, pSafe.z - zCenter);

   // Exact anatomical torso check above crotch so glutes on curvy_hourglass / plus_soft
   // ALWAYS have a clean translucent air cushion inside the vinyl cone!
   if (y >= body.yCrotch - 0.02) {
    const vExact = vForY(clamp(y, body.yCrotch, yTop));
    const backExtra = ca < 0 ? 0.014 * (-ca) : 0.0;
    const pBody = body.torsoPoint(u, vExact, { ease: 0.036 + backExtra, mode: 'cling', waistBridge: 0.08 });
    rSafe = Math.max(rSafe, Math.hypot(pBody.x, pBody.z - zCenter));
   }

   const rCone = Math.hypot(x, z - zCenter);
   if (rSafe > rCone - 0.036) {
    const rFinal = softMax(rCone, rSafe + 0.006, 0.036);
    const scale = rCone > 1e-5 ? rFinal / rCone : 1;
    x *= scale;
    z = zCenter + (z - zCenter) * scale;
   }

   x += sa * extraOut;
   z += ca * extraOut;
   return [x, y, z, sa, ca];
  }

  // --- 1. Translucent Glossy Clearcoat PVC A-Line Mini Skirt Shell ---
  const skirtCols = 88;
  const skirtRows = 44;
  const skirtGeo = grid(skirtCols, skirtRows, (u, vRow) => {
   const t = 1 - vRow; // vRow=0 hem, vRow=1 top waistband join
   const [x, y, z] = sampleSkirt(u, t, 0);
   return [x, y, z, u, vRow];
  }, false, true);
  fit.addSkirtLegMorphs(skirtGeo, yPivot);
  const skirtMesh = kit.mesh(skirtGroup, skirtGeo, pvcMat);
  skirtMesh.name = 'PVC_SkirtShell';
  skirtMesh.castShadow = false;
  skirtMesh.receiveShadow = false;
  skirtMesh.renderOrder = 2;
  fit.registerSkirtMesh(rig, skirtMesh);

  // --- 2. 3D Opaque Bound Bottom Hem Piping (synced with Walk morphs!) ---
  const hemPipeGeo = buildClosedPipeGeo(
   u => {
    const [x, y, z] = sampleSkirt(u, 1.0, 0.0025);
    return [x, y, z];
   },
   88,
   10,
   0.0115,
   u => {
    const a = tau * (u - 0.5);
    return new T.Vector3(sin(a), 0, cos(a));
   }
  );
  if (trimMat.vertexColors) {
   tones(hemPipeGeo, () => [0.98, 0.98, 0.98]);
  }
  fit.addSkirtLegMorphs(hemPipeGeo, yPivot);
  const hemPipeMesh = kit.mesh(skirtGroup, hemPipeGeo, trimMat);
  hemPipeMesh.name = 'PVC_HemPiping';
  fit.registerSkirtMesh(rig, hemPipeMesh);

  // --- 3. 6 Crisp 3D Opaque Vertical Panel Seam Bindings + Back Zipper Seam (synced with Walk!) ---
  for (let idx = 0; idx < SEAM_US.length; idx++) {
   const su = SEAM_US[idx];
   const seamGeo = buildSeamBindingGeo(
    t => sampleSkirt(su, t, 0.002),
    36,
    0.0185,
    0.0082,
    0.0032
   );
   if (trimMat.vertexColors) {
    tones(seamGeo, (_, __, ___, vi) => {
     const j = Math.floor(vi / 11);
     const t = j / 36;
     const k = 0.95 + 0.05 * Math.sin(t * PI);
     return [k, k, k];
    });
   }
   fit.addSkirtLegMorphs(seamGeo, yPivot);
   const seamMesh = kit.mesh(skirtGroup, seamGeo, trimMat);
   seamMesh.name = `PVC_SeamBinding_${idx}`;
   fit.registerSkirtMesh(rig, seamMesh);
  }

  // Center-back opaque seam binding + discreet back zipper pull tab (clean 360° back tailoring!)
  const backSeamGeo = buildSeamBindingGeo(
   t => sampleSkirt(0.0, t, 0.002),
   32,
   0.016,
   0.007,
   0.003
  );
  if (trimMat.vertexColors) tones(backSeamGeo, () => [0.94, 0.94, 0.94]);
  fit.addSkirtLegMorphs(backSeamGeo, yPivot);
  const backSeamMesh = kit.mesh(skirtGroup, backSeamGeo, trimMat);
  backSeamMesh.name = 'PVC_BackZipSeam';
  fit.registerSkirtMesh(rig, backSeamMesh);

  const pBackZip = body.torsoPoint(0.0, vWBTop - 0.018, { ease: 0.036, mode: 'cling', waistBridge: 0.04 });
  kit.oval(skirtGroup, hardwareMat, pBackZip.x, pBackZip.y - 0.016, pBackZip.z - 0.006, 0.009, 0.020, 0.005).name = 'BackZipPull';

  // --- 4. High-Waisted Opaque Glossy Vinyl Waistband + Top & Bottom Piping Rims ---
  const wbGeo = grid(72, 14, (u, t) => {
   const v = vWBBot + (vWBTop - vWBBot) * t;
   // Slight convex vinyl thickness bulge
   const bulge = 0.0035 * Math.sin(t * PI);
   const pt = body.torsoPoint(u, v, { ease: 0.026 + bulge, mode: 'cling', waistBridge: 0.04 });
   return [pt.x, pt.y, pt.z, u, t];
  }, false, true);
  if (trimMat.vertexColors) {
   tones(wbGeo, (_, __, ___, vi) => {
    const j = Math.floor(vi / 73);
    const t = j / 14;
    const k = 0.90 + 0.10 * Math.sin(t * PI);
    return [k, k, k];
   });
  }
  kit.mesh(skirtGroup, wbGeo, trimMat).name = 'PVC_Waistband';

  // Top rolled inner lip of waistband so looking slightly down never shows a paper-thin edge
  const wbLipGeo = grid(72, 4, (u, s) => {
   const ang = s * PI;
   const eOff = -0.014 * 0.5 * (1 - cos(ang));
   const vOff = 0.006 * sin(ang);
   const pt = body.torsoPoint(u, vWBTop + vOff, { ease: 0.026 + eOff, mode: 'cling', waistBridge: 0.04 });
   return [pt.x, pt.y, pt.z, u, s];
  }, false, true);
  if (trimMat.vertexColors) tones(wbLipGeo, () => [0.85, 0.85, 0.85]);
  kit.mesh(skirtGroup, wbLipGeo, trimMat).name = 'PVC_WaistbandLip';

  // Crisp opaque piping beads framing top & bottom edges of the waistband (signature detail on product shot!)
  for (const [rimName, vRim, rPipe] of [
   ['PVC_WaistTopPiping', vWBTop, 0.0085],
   ['PVC_WaistBotPiping', vWBBot, 0.0090],
  ]) {
   const rimGeo = buildClosedPipeGeo(
    u => {
     const pt = body.torsoPoint(u, vRim, { ease: 0.029, mode: 'cling', waistBridge: 0.04 });
     return [pt.x, pt.y, pt.z];
    },
    72,
    8,
    rPipe,
    u => {
     const a = tau * (u - 0.5);
     return new T.Vector3(sin(a), 0, cos(a));
    }
   );
   if (trimMat.vertexColors) tones(rimGeo, () => [1.0, 1.0, 1.0]);
   kit.mesh(skirtGroup, rimGeo, trimMat).name = rimName;
  }

  // --- 5. Integrated Glossy Vinyl Belt Strap ---
  const beltGeo = grid(72, 12, (u, t) => {
   const v = (vBeltMid - vBeltHalf) + (2 * vBeltHalf) * t;
   // Crisp beveled strap cross-section sitting proudly outside the waistband
   const edgeBevel = Math.sin(t * PI) ** 0.35;
   const pt = body.torsoPoint(u, v, { ease: 0.031 + 0.0105 * edgeBevel, mode: 'cling', waistBridge: 0.04 });
   return [pt.x, pt.y, pt.z, u, t];
  }, false, true);
  if (trimDeepMat.vertexColors) {
   tones(beltGeo, (_, __, ___, vi) => {
    const j = Math.floor(vi / 73);
    const t = j / 12;
    const k = 0.92 + 0.08 * Math.sin(t * PI);
    return [k, k, k];
   });
  }
  kit.mesh(skirtGroup, beltGeo, trimDeepMat).name = 'PVC_BeltStrap';

  // --- 6. Sculpted 3D Belt Loops (6 seam-aligned loops + 2 front buckle keepers!) ---
  // Front princess loops (0.385 & 0.615) extend slightly below the waistband with cute rounded tabs
  // matching the exact product reference!
  const beltLoops = [
   { u: 0.385, halfW: 0.0155, vBot: vWBBot - 0.036, vTop: vWBTop + 0.003, isFrontTab: true },
   { u: 0.615, halfW: 0.0155, vBot: vWBBot - 0.036, vTop: vWBTop + 0.003, isFrontTab: true },
   { u: 0.428, halfW: 0.0095, vBot: vWBBot - 0.003, vTop: vWBTop + 0.002, isFrontTab: false },
   { u: 0.572, halfW: 0.0095, vBot: vWBBot - 0.003, vTop: vWBTop + 0.002, isFrontTab: false },
   { u: 0.250, halfW: 0.0135, vBot: vWBBot - 0.006, vTop: vWBTop + 0.002, isFrontTab: false },
   { u: 0.750, halfW: 0.0135, vBot: vWBBot - 0.006, vTop: vWBTop + 0.002, isFrontTab: false },
   { u: 0.115, halfW: 0.0135, vBot: vWBBot - 0.004, vTop: vWBTop + 0.002, isFrontTab: false },
   { u: 0.885, halfW: 0.0135, vBot: vWBBot - 0.004, vTop: vWBTop + 0.002, isFrontTab: false },
  ];

  // Scale angular loop width inversely with waist width so physical loop width stays crisp on all bodies
  const loopUScale = clamp(0.32 / Math.max(0.20, body.waistW), 0.72, 1.25);

  for (let i = 0; i < beltLoops.length; i++) {
   const lp = beltLoops[i];
   const dU = lp.halfW * loopUScale;
   const lGeo = grid(8, 14, (uLocal, t) => {
    const ang = tau * (uLocal - 0.5);
    // Pill cross-section wrapped boldly over the belt strap
    const uBody = (lp.u + sin(ang) * dU + 1) % 1;
    const v = lp.vBot + (lp.vTop - lp.vBot) * t;
    const arch = Math.sin(clamp((v - vWBBot) / (vWBTop - vWBBot)) * PI);
    const frontFace = Math.max(-0.25, cos(ang));
    const baseEase = v < vWBBot
     ? 0.036 + 0.006 * smooth((v - lp.vBot) / Math.max(0.005, vWBBot - lp.vBot))
     : 0.035 + 0.0175 * arch;
    const pt = body.torsoPoint(uBody, v, {
     ease: baseEase + 0.0075 * frontFace,
     mode: 'cling',
     waistBridge: 0.04,
    });
    return [pt.x, pt.y, pt.z, uLocal, t];
   }, false, true);
   if (trimMat.vertexColors) {
    tones(lGeo, (_, __, ___, vi) => {
     const j = Math.floor(vi / 9);
     const t = j / 14;
     const k = 0.94 + 0.06 * Math.sin(t * PI);
     return [k, k, k];
    });
   }
   kit.mesh(skirtGroup, lGeo, trimMat).name = `PVC_BeltLoop_${i}`;

   // Cute rounded tab tip on the two elongated front princess loops (signature reference detail!)
   if (lp.isFrontTab) {
    const pTip = body.torsoPoint(lp.u, lp.vBot, { ease: 0.040, mode: 'cling', waistBridge: 0.04 });
    const a = tau * (lp.u - 0.5);
    const tip = kit.oval(skirtGroup, trimMat, pTip.x, pTip.y, pTip.z, 0.020, 0.018, 0.010);
    tip.rotation.y = a;
    tip.name = `PVC_BeltLoopTip_${i}`;
   }
  }

  // --- 7. Chunky 3D Molded Side-Release Tactical Snap Buckle at Center Front Waist ---
  const pBuckle = body.torsoPoint(0.5, vBeltMid, { ease: 0.042, mode: 'cling', waistBridge: 0.04 });
  const pTopF = body.torsoPoint(0.5, vBeltMid + vBeltHalf, { ease: 0.042, mode: 'cling', waistBridge: 0.04 });
  const pBotF = body.torsoPoint(0.5, vBeltMid - vBeltHalf, { ease: 0.042, mode: 'cling', waistBridge: 0.04 });
  // Compute exact front waist surface normal (automatically tilts gracefully on curvy/plus-size bellies!)
  const dyF = pTopF.y - pBotF.y;
  const dzF = pTopF.z - pBotF.z;
  const frontNormal = [0, -dzF, dyF];
  const buckleScale = clamp(body.waistW / 0.29, 0.94, 1.22);

  buildTacticalBuckle(
   ctx,
   skirtGroup,
   [pBuckle.x, pBuckle.y, pBuckle.z],
   frontNormal,
   buckleScale,
   hardwareMat,
   trimDeepMat,
   buckleShadowMat
  );

  return {
   group: skirtGroup,
   skirtMesh,
   hemPipeMesh,
  };
 },
};

export default pinkPvcHeartSkirt;
