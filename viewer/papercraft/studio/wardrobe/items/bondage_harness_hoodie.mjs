// Sasha's Y2K Harness Zip Hoodie (`bondage_harness_hoodie`)
// Iconic fitted oatmeal-cream ribbed zip hoodie with sculpted curved corset-dipped hem,
// 3D raised dusty blue-grey bondage/harness strapping grid across chest & princess seams,
// full-length contrast zipper with elongated ribbon pull, snug cowl hood with flat contrast
// drawstrings & silver aglets, extra-long slim sleeves, left-bicep 3D bellows cargo pocket,
// and tiny black woven brand label tag at the lower-left seam.

import * as T from '../../vendor/three.module.min.js';
import { clamp, sin, cos, PI, tau, group } from '../../mesh.mjs';
import { grid, smooth, tones } from '../../surface.mjs';
import { addSubtleFabricGrain } from '../materials.mjs';

// Shared silhouette curve helpers so geometry and surface painting stay 100% registered
function hemV(u) {
 const a = tau * (u - 0.5);
 const front = Math.max(0, cos(a));
 const back = Math.max(0, -cos(a));
 // Pronounced curved corset/basque dip at center front (~0.198), sweeping cleanly up
 // over the hips (~0.296), with a cohesive gentle dip in back (~0.238) meeting low-rise pants cleanly.
 return 0.296 - 0.098 * (front ** 1.42) - 0.058 * (back ** 1.55);
}

function neckV(u) {
 const a = tau * (u - 0.5);
 const front = Math.max(0, cos(a));
 return 0.916 - 0.036 * (front ** 1.55);
}

// Subtle fine-ribbed knit + oatmeal heather texture helper
function paintRibbedOatmeal(c, w, h, baseColor, ribCount = 148, seed = 23) {
 c.fillStyle = baseColor;
 c.fillRect(0, 0, w, h);

 // Soft fine vertical knit ribbing
 const ribW = w / ribCount;
 for (let i = 0; i < ribCount; i++) {
  const x = i * ribW;
  c.fillStyle = 'rgba(255, 252, 246, 0.22)';
  c.fillRect(x, 0, ribW * 0.42, h);
  c.fillStyle = 'rgba(128, 118, 108, 0.14)';
  c.fillRect(x + ribW * 0.52, 0, ribW * 0.34, h);
 }

 // Gentle oatmeal marl grain
 addSubtleFabricGrain(c, w, h, 0.065, seed);
}

const bondageHarnessHoodie = {
 id: 'bondage_harness_hoodie',
 title: "Sasha's Y2K Harness Zip Hoodie",
 slot: 'top',
 subcultureEra: 'Y2K Grunge / Cyber-Streetwear Corset Hoodie',
 materialSummary: 'Warm oatmeal-cream fine-ribbed jersey knit with dusty blue-grey contrast webbing harness tape, silver metal zip & aglets',
 fitProfile: 'Fitted sculpted corset-hem zip hoodie with snug stretch across bust & waist, extra-long slim sleeves, and zero-clip low-rise hem clearance',
 showcaseBodies: ['petite_slim', 'curvy_hourglass', 'plus_soft'],
 companionRise: 'low',

 zones: {
  primary: {
   label: 'Body & Hood Ribbed Knit',
   defaultMaterial: 'ribbed_knit',
   baseMaterial: 'ribbed_knit',
  },
  sleeves: {
   label: 'Extra-Long Fitted Sleeves',
   defaultMaterial: 'ribbed_knit',
   baseMaterial: 'ribbed_knit',
  },
  trim: {
   label: 'Harness Tape, Zip Tape & Drawstrings',
   defaultMaterial: 'webbing_tape',
   baseMaterial: 'webbing_tape',
  },
  pockets: {
   label: 'Left-Sleeve Bellows Cargo Pocket',
   defaultMaterial: 'ribbed_knit',
   baseMaterial: 'ribbed_knit',
  },
  hardware: {
   label: 'Silver Zip Teeth, Aglets & Rivets',
   defaultMaterial: 'hardware_metal',
   baseMaterial: 'hardware_metal',
  },
  accent: {
   label: 'Woven Side-Seam Brand Tag',
   defaultMaterial: 'webbing_tape',
   baseMaterial: 'webbing_tape',
  },
 },

 anchors: {
  harnessGrid: {
   zone: 'primary',
   type: 'trim_guide',
   uvBox: [0.32, 0.57, 0.68, 0.78],
   label: 'Chest Harness Grid',
  },
  chestPanel: {
   zone: 'primary',
   type: 'graphic',
   uvBox: [0.40, 0.24, 0.60, 0.54],
   label: 'Corset Front Panel',
  },
  hemTag: {
   zone: 'primary',
   type: 'badge',
   uvBox: [0.635, 0.06, 0.685, 0.18],
   label: 'Tag',
  },
  backGraphic: {
   zone: 'primary',
   type: 'graphic',
   uvBox: [0.88, 0.30, 0.99, 0.68],
   label: 'Back Panel',
  },
  sleevePocket: {
   zone: 'sleeves',
   type: 'badge',
   uvBox: [0.64, 0.56, 0.86, 0.80],
   label: 'Cargo Pocket',
  },
 },

 referencePaint: {
  colors: {
   primary: '#dbd4ca',
   sleeves: '#dbd4ca',
   trim: '#9aa4ae',
   pockets: '#d8d1c7',
   hardware: '#d6dbe2',
   accent: '#1a1a1e',
  },
  materials: {
   primary: 'ribbed_knit',
   sleeves: 'ribbed_knit',
   trim: 'webbing_tape',
   pockets: 'ribbed_knit',
   hardware: 'hardware_metal',
   accent: 'webbing_tape',
  },

  paintZone(zoneName, c, w, h, paint, anchors, helpers) {
   const primaryCol = paint.colors.primary || '#d8d1c7';
   const sleeveCol = paint.colors.sleeves || primaryCol;
   const trimCol = paint.colors.trim || '#a9b1b8';
   const pocketCol = paint.colors.pockets || primaryCol;
   const accentCol = paint.colors.accent || '#1b1b1e';

   if (zoneName === 'hardware') {
    return false; // Pure metallic MeshPhysicalMaterial
   }

   if (zoneName === 'primary') {
    paintRibbedOatmeal(c, w, h, primaryCol, 176, 31);

    // Subtle soft contact shadow along center zipper channel & hem coverstitching
    c.save();
    const cx = w * 0.5;
    const zipGrad = c.createLinearGradient(cx - w * 0.028, 0, cx + w * 0.028, 0);
    zipGrad.addColorStop(0, 'rgba(90, 92, 98, 0)');
    zipGrad.addColorStop(0.5, 'rgba(84, 88, 96, 0.16)');
    zipGrad.addColorStop(1, 'rgba(90, 92, 98, 0)');
    c.fillStyle = zipGrad;
    c.fillRect(cx - w * 0.028, 0, w * 0.056, h);

    // Delicate double-needle coverstitch along bottom curved corset hem (v near 0 -> canvas bottom)
    const hemY1 = h * 0.962;
    const hemY2 = h * 0.974;
    c.strokeStyle = 'rgba(130, 124, 118, 0.36)';
    c.lineWidth = Math.max(1.5, h * 0.0022);
    c.setLineDash([6, 4]);
    for (const yy of [hemY1, hemY2]) {
     c.beginPath();
     c.moveTo(0, yy);
     c.lineTo(w, yy);
     c.stroke();
    }
    c.setLineDash([]);

    // Soft subtle side-seam shading at u = 0.25 and u = 0.75
    for (const uSeam of [0.25, 0.75]) {
     const sx = uSeam * w;
     c.strokeStyle = 'rgba(122, 114, 106, 0.20)';
     c.lineWidth = 2;
     c.beginPath();
     c.moveTo(sx, 0);
     c.lineTo(sx, h);
     c.stroke();
    }
    c.restore();
    return true;
   }

   if (zoneName === 'sleeves') {
    paintRibbedOatmeal(c, w, h, sleeveCol, 96, 47);

    // Neat ribbed wrist cuff band & fine double coverstitch at bottom edge (vRow = 0 -> canvas bottom)
    c.save();
    const cuffH = h * 0.055;
    c.fillStyle = 'rgba(120, 112, 104, 0.07)';
    c.fillRect(0, h - cuffH, w, cuffH);
    c.strokeStyle = 'rgba(132, 126, 120, 0.38)';
    c.lineWidth = 2;
    c.setLineDash([6, 4]);
    c.beginPath();
    c.moveTo(0, h - cuffH);
    c.lineTo(w, h - cuffH);
    c.moveTo(0, h - cuffH * 0.82);
    c.lineTo(w, h - cuffH * 0.82);
    c.stroke();
    c.setLineDash([]);
    c.restore();
    return true;
   }

   if (zoneName === 'trim') {
    // Cool dusty blue-grey contrast webbing/jersey harness tape with crisp twin topstitching!
    c.fillStyle = trimCol;
    c.fillRect(0, 0, w, h);

    // Subtle fine twill/weave shading along the tape length
    c.save();
    for (let y = 0; y < h; y += 6) {
     c.fillStyle = (y % 12 === 0) ? 'rgba(255,255,255,0.08)' : 'rgba(48,58,70,0.08)';
     c.fillRect(0, y, w, 3);
    }

    // Subtle darker outer edge seam line so each 3D harness strap pops crisply against oatmeal knit
    c.fillStyle = 'rgba(72, 82, 94, 0.24)';
    c.fillRect(0, 0, w * 0.14, h);
    c.fillRect(w * 0.86, 0, w * 0.14, h);

    // Crisp twin contrast topstitch rails near both edges of the strip UV
    const edgeA = w * 0.22;
    const edgeB = w * 0.78;
    c.strokeStyle = 'rgba(238, 243, 248, 0.62)';
    c.lineWidth = Math.max(2.5, w * 0.011);
    c.setLineDash([10, 7]);
    for (const ex of [edgeA, edgeB]) {
     c.beginPath();
     c.moveTo(ex, 0);
     c.lineTo(ex, h);
     c.stroke();
    }
    c.strokeStyle = 'rgba(64, 74, 86, 0.42)';
    c.lineWidth = Math.max(1.8, w * 0.007);
    for (const ex of [edgeA + w * 0.028, edgeB - w * 0.028]) {
     c.beginPath();
     c.moveTo(ex, 0);
     c.lineTo(ex, h);
     c.stroke();
    }
    c.setLineDash([]);
    c.restore();
    addSubtleFabricGrain(c, w, h, 0.045, 59);
    return true;
   }

   if (zoneName === 'pockets') {
    paintRibbedOatmeal(c, w, h, pocketCol, 64, 71);
    // Crisp contrast dusty blue-grey topstitching border around pocket & flap
    c.save();
    const pad = Math.round(w * 0.055);
    c.strokeStyle = 'rgba(116, 126, 138, 0.72)';
    c.lineWidth = Math.max(3, w * 0.009);
    c.setLineDash([10, 7]);
    c.strokeRect(pad, pad, w - pad * 2, h - pad * 2);
    c.setLineDash([]);
    c.restore();
    return true;
   }

   if (zoneName === 'accent') {
    // Matte black woven brand label tag with tiny crisp white woven lettering
    c.fillStyle = accentCol;
    c.fillRect(0, 0, w, h);
    c.save();
    c.strokeStyle = 'rgba(255, 255, 255, 0.14)';
    c.lineWidth = 4;
    c.strokeRect(w * 0.08, h * 0.06, w * 0.84, h * 0.88);
    c.translate(w * 0.5, h * 0.5);
    c.rotate(-PI * 0.5);
    c.fillStyle = 'rgba(244, 242, 238, 0.86)';
    c.font = `700 ${Math.round(w * 0.22)}px system-ui, -apple-system, sans-serif`;
    c.textAlign = 'center';
    c.textBaseline = 'middle';
    c.fillText('KOYO', 0, 0);
    c.restore();
    return true;
   }

   return true;
  },
 },

 build(ctx) {
  const { body, kit, rig, fit } = ctx;

  // Build zone materials (automatically handles 'base', 'blueprint', and 'painted' modes!)
  const primaryMat = ctx.zoneMaterial('primary', { uvWidth: 1024, uvHeight: 1024 });
  const sleevesMat = ctx.zoneMaterial('sleeves', { uvWidth: 512, uvHeight: 1024 });
  const trimMat = ctx.zoneMaterial('trim', { uvWidth: 256, uvHeight: 1024 });
  const pocketsMat = ctx.zoneMaterial('pockets', { uvWidth: 512, uvHeight: 512 });
  const hardwareMat = ctx.zoneMaterial('hardware', { vertexColors: false });
  const accentMat = ctx.zoneMaterial('accent', { uvWidth: 256, uvHeight: 512, vertexColors: false });

  const hoodieGroup = group(rig.chest, 'BondageHarnessHoodie');

  // -------------------------------------------------------------------------
  // 1. Fitted Ribbed Torso Shell with Sculpted Curved Corset-Dipped Hem
  // -------------------------------------------------------------------------
  // Generous lower-hem clearance ramps smoothly below v=0.38 so the dipped corset hem
  // layers cleanly OVER low-rise companion trousers with zero clipping across all bodies!
  const shell = fit.buildTorsoShell(ctx, {
   parent: hoodieGroup,
   name: 'HoodieTorso',
   material: primaryMat,
   cols: 84,
   rows: 48,
   vBottom: hemV,
   vTop: neckV,
   ease: (u, t, v) => 0.030 + 0.020 * smooth((0.38 - v) / 0.16),
   mode: 'stretch',
   bustBridge: 0.42,
   waistBridge: 0.12,
   radialMod: (u, t, v) => {
    const fineRib = 0.0014 * cos(u * tau * 44);
    const hemBead = 0.0024 * smooth((0.035 - t) / 0.035);
    return fineRib + hemBead;
   },
   thickness: 0.0075,
   aoStrength: 0.12,
  });

  // Helper: sample a point directly on the fitted torso shell at absolute (u, v)
  // with an extra outward clearance so 3D harness webbing strips never z-fight!
  const wrapU = u => ((u % 1) + 1) % 1;
  const sampleShellUV = (uRaw, v, extraOffset = 0.006) => {
   const u = wrapU(uRaw);
   const vb = hemV(u);
   const vt = neckV(u);
   const t = clamp((v - vb) / Math.max(0.05, vt - vb));
   return shell.sample(u, t, extraOffset);
  };

  // -------------------------------------------------------------------------
  // 2. 3D Raised Contrast Bondage / Harness Webbing Grid (`trim` zone)
  // -------------------------------------------------------------------------
  const harnessGroup = group(hoodieGroup, 'HarnessStrapping');

  // 2a) Center Full-Length Contrast Zipper Backing Tape (u = 0.5)
  fit.buildTorsoStrip(ctx, {
   parent: harnessGroup,
   name: 'CenterZipTape',
   material: trimMat,
   samplePoint: t => shell.sample(0.5, 0.005 + 0.985 * t, 0.006),
   width: 0.042,
   lift: 0.0080,
   steps: 34,
  });

  // 2b) Two Crisp Parallel Horizontal Chest Harness Bands (Front)
  const frontBandVs = [
   ['ChestHarnessUpper', 0.740, 0.290, 0.710],
   ['ChestHarnessLower', 0.654, 0.282, 0.718],
  ];
  for (const [bName, bV, uStart, uEnd] of frontBandVs) {
   fit.buildTorsoStrip(ctx, {
    parent: harnessGroup,
    name: bName,
    material: trimMat,
    samplePoint: t => {
     const u = uStart + (uEnd - uStart) * t;
     const a = tau * (u - 0.5);
     const vLocal = bV - 0.006 * (1 - cos(a));
     return sampleShellUV(u, vLocal, 0.0076);
    },
    width: 0.029,
    lift: 0.0102,
    steps: 32,
   });
  }

  // 2c) Two Parallel Horizontal Upper-Back Harness Bands (positioned cleanly below the hood cowl!)
  const backBandVs = [
   ['BackHarnessUpper', 0.710, -0.215, 0.215],
   ['BackHarnessLower', 0.625, -0.205, 0.205],
  ];
  for (const [bName, bV, uStart, uEnd] of backBandVs) {
   fit.buildTorsoStrip(ctx, {
    parent: harnessGroup,
    name: bName,
    material: trimMat,
    samplePoint: t => {
     const u = uStart + (uEnd - uStart) * t;
     return sampleShellUV(u, bV, 0.0072);
    },
    width: 0.027,
    lift: 0.0095,
    steps: 28,
   });
  }

  // 2d) Four Curved Front Princess-Seam Bondage Panels (Inner & Outer pair on each side!)
  for (const s of [-1, 1]) {
   const sideTag = s < 0 ? 'R' : 'L';

   // Inner curved princess-seam tape: angles gently from shoulder seam down through
   // both chest bars and contours along waist cinch right to the curved corset hem!
   fit.buildTorsoStrip(ctx, {
    parent: harnessGroup,
    name: 'FrontPrincessInner_' + sideTag,
    material: trimMat,
    samplePoint: t => {
     const tSpan = 0.008 + 0.982 * t;
     const u = 0.5 + s * (0.062 + 0.018 * tSpan + 0.038 * (tSpan ** 2.3));
     return shell.sample(u, tSpan, 0.0066);
    },
    width: 0.028,
    lift: 0.0096,
    steps: 34,
   });

   // Outer curved front-side princess tape: sweeps from upper armhole/shoulder corner
   // cleanly down past both chest bars to the high-swept outer corner of the corset hem!
   fit.buildTorsoStrip(ctx, {
    parent: harnessGroup,
    name: 'FrontPrincessOuter_' + sideTag,
    material: trimMat,
    samplePoint: t => {
     const tSpan = 0.008 + 0.875 * t;
     const u = 0.5 + s * (0.142 + 0.015 * tSpan + 0.036 * (tSpan ** 2.1));
     return shell.sample(u, tSpan, 0.0066);
    },
    width: 0.027,
    lift: 0.0094,
    steps: 32,
   });

   // Back vertical princess-seam bondage tape (echoes front corset architecture in 360°!)
   fit.buildTorsoStrip(ctx, {
    parent: harnessGroup,
    name: 'BackPrincess_' + sideTag,
    material: trimMat,
    samplePoint: t => {
     const tSpan = 0.012 + 0.960 * t;
     const u = wrapU(s * (0.082 + 0.036 * (tSpan ** 1.85)));
     return shell.sample(u, tSpan, 0.0062);
    },
    width: 0.026,
    lift: 0.0090,
    steps: 30,
   });
  }

  // -------------------------------------------------------------------------
  // 3. Center Full-Length Silver Zipper + Slider + Elongated Contrast Fabric Pull
  // -------------------------------------------------------------------------
  const zipPullT = 0.905;
  fit.buildZipper(ctx, {
   parent: hoodieGroup,
   name: 'CenterZipper',
   material: hardwareMat,
   pullMaterial: hardwareMat,
   samplePoint: t => shell.sample(0.5, 0.012 + 0.960 * t, 0.0145),
   radius: 0.0072,
   pullT: zipPullT,
   steps: 34,
  });

  // Sculpted elongated folded blue-grey fabric/cord zipper pull tab dangling cleanly from slider!
  const pullAnchor = shell.sample(0.5, 0.012 + 0.960 * zipPullT, 0.028);
  const pullTabGroup = group(hoodieGroup, 'ZipFabricPull', pullAnchor.x, pullAnchor.y - 0.008, pullAnchor.z + 0.012);
  const pullGeo = new T.BoxGeometry(0.022, 0.086, 0.009, 2, 6, 1);
  const pullPos = pullGeo.attributes.position;
  for (let i = 0; i < pullPos.count; i++) {
   const py = pullPos.getY(i);
   const frac = clamp((0.043 - py) / 0.086);
   pullPos.setX(i, pullPos.getX(i) * (0.72 + 0.36 * frac));
   pullPos.setZ(i, pullPos.getZ(i) + 0.012 * (frac ** 1.4));
  }
  pullGeo.computeVertexNormals();
  if (trimMat.vertexColors) tones(pullGeo, () => [1, 1, 1]);
  kit.mesh(pullTabGroup, pullGeo, trimMat, 0, -0.044, 0).name = 'ZipFabricPull_Tab';
  kit.oval(pullTabGroup, hardwareMat, 0, -0.003, 0.003, 0.010, 0.011, 0.009);

  // -------------------------------------------------------------------------
  // 4. Snug Draped Ribbed Hood Cowl + Wide Flat Contrast Drawstrings & Silver Aglets
  // -------------------------------------------------------------------------
  const hoodCollarY = body.yAt('neck') - 0.052;
  const hoodGroup = fit.buildHood(ctx, {
   parent: hoodieGroup,
   name: 'HoodCowl',
   material: primaryMat,
   volume: 0.42,
   collarY: hoodCollarY,
   drawstrings: false,
  });

  // Compute front cowl lip Z so drawstrings exit CLEANLY in front of the hood cowl rim
  // and drape proudly over the chest & harness bands with shiny metallic silver aglets!
  const neckScale = body.neckR / 0.185;
  const cowlFrontZ = 0.222 * neckScale + 0.112;
  const eyeletY = hoodCollarY - 0.042;

  for (const s of [-1, 1]) {
   const sTag = s < 0 ? 'R' : 'L';
   const exitX = s * (0.068 * neckScale);

   // Crisp silver metal grommet eyelet seated right on the outer front hood cowl rim
   const eyeletGeo = new T.TorusGeometry(0.0115, 0.0038, 8, 16);
   const eyelet = kit.mesh(hoodGroup, eyeletGeo, hardwareMat, exitX, eyeletY, cowlFrontZ + 0.004);
   eyelet.rotation.y = s * 0.20;
   eyelet.name = 'HoodEyelet_' + sTag;

   // Smooth body-adaptive flat contrast drawstring ribbon draping from hood eyelet down past
   // BOTH horizontal chest harness bands (ending cleanly around v = 0.59 with a bright silver aglet!)
   const steps = 20;
   const pts = [];
   const outs = [];
   for (let i = 0; i <= steps; i++) {
    const f = i / steps; // 0 = hood eyelet -> 1 = aglet tip below lower chest bar
    const vNow = 0.855 - 0.270 * f; // drapes down to v = 0.585 (right below lower bar 0.654!)
    const uNow = 0.5 + s * (0.046 + 0.012 * smooth(f / 0.72));
    // Stay cleanly proud of BOTH the front hood cowl at the top AND bust/harness bars below!
    const sp = sampleShellUV(uNow, vNow, 0.028 + 0.010 * sin(f * PI));
    const blendTop = smooth((0.28 - f) / 0.28);
    const x = sp.x * (1 - blendTop) + exitX * blendTop;
    const y = sp.y * (1 - blendTop) + (eyeletY - 0.01 * f) * blendTop;
    const z = Math.max(sp.z, cowlFrontZ * blendTop + sp.z * (1 - blendTop)) + 0.006 * blendTop;
    pts.push(new T.Vector3(x, y, z));
    outs.push(new T.Vector3(sp.nx * 0.5, 0.08, Math.max(0.85, sp.nz)).normalize());
   }
   const strCurve = new T.CatmullRomCurve3(pts);

   // Sculpted wide flat contrast woven tape drawstring (~0.025 wide x 0.0085 thick)
   const ribbonW = 0.025;
   const ribbonT = 0.0085;
   const ribGeo = grid(6, steps, (u, v) => {
    const cPt = strCurve.getPointAt(v);
    const tang = strCurve.getTangentAt(v).normalize();
    const out = outs[Math.min(steps, Math.round(v * steps))];
    const across = new T.Vector3().crossVectors(out, tang).normalize();
    const a = tau * (u - 0.5);
    const pt = cPt.clone()
     .addScaledVector(across, sin(a) * ribbonW * 0.5)
     .addScaledVector(out, cos(a) * ribbonT * 0.5);
    return [pt.x, pt.y, pt.z, u, v];
   }, false, true);
   if (trimMat.vertexColors) tones(ribGeo, () => [1, 1, 1]);
   kit.mesh(hoodGroup, ribGeo, trimMat).name = 'FlatDrawstring_' + sTag;

   // Crisp bright silver metallic cylindrical aglet capping the drawstring tip
   const tip = pts[pts.length - 1];
   const agletGroup = group(hoodGroup, 'Aglet_' + sTag, tip.x, tip.y - 0.017, tip.z + 0.002);
   const agletCyl = new T.CylinderGeometry(0.010, 0.0092, 0.036, 14);
   kit.mesh(agletGroup, agletCyl, hardwareMat, 0, 0, 0);
   kit.oval(agletGroup, hardwareMat, 0, -0.018, 0, 0.0092, 0.006, 0.0092);
  }

  // -------------------------------------------------------------------------
  // 5. Tiny Black Woven Brand Label Tag at Lower-Left Front Side Seam (`accent` zone)
  // -------------------------------------------------------------------------
  const tagU = 0.658; // Performer's lower-left side seam (viewer's right, matching flatlay!)
  const tagV = hemV(tagU) + 0.064;
  const tagPt = sampleShellUV(tagU, tagV, 0.0085);
  const tagGroup = group(hoodieGroup, 'WovenBrandTag', tagPt.x, tagPt.y, tagPt.z);
  const tagNorm = new T.Vector3(tagPt.nx, 0, tagPt.nz).normalize();
  tagGroup.quaternion.setFromUnitVectors(new T.Vector3(0, 0, 1), tagNorm);
  const tagGeo = new T.BoxGeometry(0.023, 0.054, 0.0075);
  kit.mesh(tagGroup, tagGeo, accentMat, 0, 0, 0.003).name = 'BrandTag_Mesh';

  // -------------------------------------------------------------------------
  // 6. Slim Extra-Long Fitted Sleeves (`sleeves` zone)
  // -------------------------------------------------------------------------
  const sleeveEase = 0.022;
  const sleeves = {};
  for (const side of [-1, 1]) {
   sleeves[side] = fit.buildSleeve(ctx, side, {
    name: 'HoodieSleeve_' + (side < 0 ? 'R' : 'L'),
    material: sleevesMat,
    lengthFrac: 1.01, // Extra-long slim Y2K sleeves reaching cleanly to hand base
    ease: sleeveEase,
    easeFn: vRow => 0.004 * smooth((vRow - 0.68) / 0.32),
    cuffFlare: 0.0085, // Subtle Y2K bell-edge cuff finish
    tuckShoulder: true,
    steps: 32,
    radialSegs: 32,
   });
  }

  // -------------------------------------------------------------------------
  // 7. Mini 3D Bellows Cargo Pocket on Performer's LEFT Upper Sleeve (`side = +1`)
  // -------------------------------------------------------------------------
  // Mounted directly on `rig.arms` left upper bone (`side = +1`) so it swings cleanly in Walk!
  const leftSleeve = sleeves[1];
  const yPocket = -0.52 * leftSleeve.L;
  const [, sxArm, szArm, zOffArm] = leftSleeve.skinDims(yPocket);
  const outerSleeveR = sxArm + sleeveEase;

  const pocketW = clamp(sxArm * 0.96, 0.105, 0.155);
  const pocketH = clamp(leftSleeve.L * 0.40, 0.155, 0.195);
  const pocketD = 0.040;

  const cargoPocket = fit.buildBellowsPocket(
   ctx,
   leftSleeve.upper,
   [outerSleeveR - 0.009, yPocket, zOffArm + szArm * 0.16],
   [0, PI * 0.5 - 0.28, 0],
   {
    name: 'LeftSleeveCargoPocket',
    material: pocketsMat,
    flapMaterial: pocketsMat,
    width: pocketW,
    height: pocketH,
    depth: pocketD,
    flapRatio: 0.33,
    buttonMaterial: hardwareMat,
   }
  );

  // Subtle vertical center bellows pleat & contrast flap edge pipings
  const pleatGeo = new T.BoxGeometry(pocketW * 0.14, pocketH * 0.64, 0.009);
  if (pocketsMat.vertexColors) tones(pleatGeo, () => [0.91, 0.91, 0.91]);
  kit.mesh(cargoPocket, pleatGeo, pocketsMat, 0, -pocketH * 0.12, pocketD * 0.94).name = 'SleevePocket_Pleat';

  // Slim contrast blue-grey taped trim along the bottom lip of the cargo pocket flap
  const flapTrimGeo = new T.BoxGeometry(pocketW * 1.06, 0.011, pocketD * 0.44);
  if (trimMat.vertexColors) tones(flapTrimGeo, () => [1, 1, 1]);
  kit.mesh(cargoPocket, flapTrimGeo, trimMat, 0, pocketH * 0.5 - pocketH * 0.33 + 0.003, pocketD * 0.95).name = 'SleevePocket_FlapTrim';

  // Tiny metallic silver rivet stud on the lower front corner of the cargo pouch (matching flatlay!)
  kit.oval(
   cargoPocket,
   hardwareMat,
   pocketW * 0.28,
   -pocketH * 0.34,
   pocketD * 1.01,
   0.009,
   0.009,
   0.007
  );

  return {
   hoodieGroup,
   shell,
   harnessGroup,
   hoodGroup,
   sleeves,
   cargoPocket,
  };
 },
};

export default bondageHarnessHoodie;
