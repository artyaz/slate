// Material presets, procedural fabric weaves/bumps, and the Two-Layer Base-Cloth /
// Tailor-Blueprint / Painted-Skin surface factory for Slate's Wardrobe System.

import * as T from '../vendor/three.module.min.js';
import { rng } from '../design.mjs';
import { clamp, tau } from '../mesh.mjs';
import { getFabricNormalMap, getFabricRoughnessMap } from './fabrics.mjs';

// Convert garment UV (u: 0..1 with 0.5=front, v: 0..1 with 0=bottom, 1=top)
// into HTML5 2D Canvas pixels (accounting for Three.js flipY=true default).
export function uvToPx(u, v, w, h) {
 return { x: u * w, y: (1 - v) * h };
}

export function uvRectToPx([u0, v0, u1, v1], w, h) {
 const x = u0 * w;
 const y = (1 - v1) * h;
 const rw = (u1 - u0) * w;
 const rh = (v1 - v0) * h;
 return { x, y, w: rw, h: rh };
}

// Calibrated physical material presets tuned for Slate's warm playful 3D cartoon studio lighting.
export const MATERIAL_PRESETS = {
 cotton_jersey: {
  roughness: 0.91, metalness: 0.0, specularIntensity: 0.15, sheen: 0.28, sheenRoughness: 0.84, sheenColor: '#ffe9dc',
  normalScale: 0.24, bumpScale: 0.004, grain: 'jersey', repeat: 7,
 },
 ribbed_knit: {
  roughness: 0.92, metalness: 0.0, specularIntensity: 0.15, sheen: 0.30, sheenRoughness: 0.84, sheenColor: '#fff0e4',
  normalScale: 0.46, bumpScale: 0.014, grain: 'rib', repeat: 5,
 },
 knit_wool: {
  roughness: 0.95, metalness: 0.0, specularIntensity: 0.12, sheen: 0.40, sheenRoughness: 0.88, sheenColor: '#fff2e6',
  normalScale: 0.56, bumpScale: 0.018, grain: 'knit', repeat: 5,
 },
 cable_knit: {
  roughness: 0.96, metalness: 0.0, specularIntensity: 0.12, sheen: 0.42, sheenRoughness: 0.90, sheenColor: '#fff4e8',
  normalScale: 0.65, bumpScale: 0.026, grain: 'cable', repeat: 4,
 },
 mohair_fuzzy: {
  roughness: 0.96, metalness: 0.0, specularIntensity: 0.10, sheen: 0.90, sheenRoughness: 0.72, sheenColor: '#ffe7c4',
  normalScale: 0.48, bumpScale: 0.022, grain: 'mohair', repeat: 5,
 },
 denim: {
  roughness: 0.90, metalness: 0.0, specularIntensity: 0.18, sheen: 0.22, sheenRoughness: 0.82, sheenColor: '#d7e3f5',
  normalScale: 0.44, bumpScale: 0.014, grain: 'twill', repeat: 7,
 },
 cotton_twill: {
  roughness: 0.87, metalness: 0.0, specularIntensity: 0.18, sheen: 0.22, sheenRoughness: 0.78, sheenColor: '#fff4ea',
  normalScale: 0.34, bumpScale: 0.008, grain: 'twill', repeat: 7,
 },
 tweed_boucle: {
  roughness: 0.94, metalness: 0.0, specularIntensity: 0.14, sheen: 0.36, sheenRoughness: 0.86, sheenColor: '#f8fff8',
  normalScale: 0.56, bumpScale: 0.024, grain: 'tweed', repeat: 5,
 },
 crochet_openwork: {
  roughness: 0.95, metalness: 0.0, specularIntensity: 0.12, sheen: 0.34, sheenRoughness: 0.86, sheenColor: '#fff9eb',
  normalScale: 0.56, bumpScale: 0.022, grain: 'knit', repeat: 5, alphaTest: 0.36, side: T.DoubleSide,
 },
 crinkle_gauze: {
  roughness: 0.93, metalness: 0.0, specularIntensity: 0.14, sheen: 0.26, sheenRoughness: 0.82, sheenColor: '#eef2ee',
  normalScale: 0.50, bumpScale: 0.019, grain: 'crinkle', repeat: 5, side: T.DoubleSide,
 },
 satin_silk: {
  roughness: 0.44, metalness: 0.0, specularIntensity: 0.52, sheen: 0.78, sheenRoughness: 0.34, sheenColor: '#ffffff',
  normalScale: 0.14, bumpScale: 0.003, grain: 'fine', repeat: 7,
 },
 stretch_satin: {
  roughness: 0.56, metalness: 0.0, specularIntensity: 0.44, sheen: 0.62, sheenRoughness: 0.44, sheenColor: '#fff0da',
  normalScale: 0.16, bumpScale: 0.004, grain: 'fine', repeat: 7,
 },
 nylon_track: {
  roughness: 0.78, metalness: 0.0, specularIntensity: 0.26, sheen: 0.38, sheenRoughness: 0.72, sheenColor: '#e4ecda',
  normalScale: 0.30, bumpScale: 0.008, grain: 'ripstop', repeat: 8,
 },
 leather: {
  roughness: 0.36, metalness: 0.04, specularIntensity: 0.72, clearcoat: 0.38, clearcoatRoughness: 0.34,
  normalScale: 0.32, bumpScale: 0.009, grain: 'leather', repeat: 5,
 },
 pvc_translucent: {
  roughness: 0.09, metalness: 0.0, specularIntensity: 1.0, clearcoat: 1.0, clearcoatRoughness: 0.06,
  transparent: true, opacity: 0.48, side: T.DoubleSide, depthWrite: false,
  ior: 1.48, reflectivity: 0.92, normalScale: 0.0, bumpScale: 0.001, grain: 'none',
 },
 pvc_opaque: {
  roughness: 0.14, metalness: 0.02, specularIntensity: 1.0, clearcoat: 0.95, clearcoatRoughness: 0.10,
  normalScale: 0.0, bumpScale: 0.002, grain: 'none',
 },
 webbing_tape: {
  roughness: 0.85, metalness: 0.0, specularIntensity: 0.18, sheen: 0.22, sheenRoughness: 0.74, sheenColor: '#edf1f7',
  normalScale: 0.38, bumpScale: 0.012, grain: 'twill', repeat: 6,
 },
 hardware_metal: {
  roughness: 0.24, metalness: 0.82, specularIntensity: 1.0, clearcoat: 0.35, clearcoatRoughness: 0.18,
  normalScale: 0.0, bumpScale: 0.0, grain: 'none',
 },
 hardware_crystal: {
  roughness: 0.08, metalness: 0.25, specularIntensity: 1.0, clearcoat: 1.0, clearcoatRoughness: 0.05,
  emissive: '#d8e8ff', emissiveIntensity: 0.16, normalScale: 0.0, bumpScale: 0.0, grain: 'none',
 },
 hardware_plastic: {
  roughness: 0.26, metalness: 0.02, specularIntensity: 0.88, clearcoat: 0.58, clearcoatRoughness: 0.18,
  normalScale: 0.0, bumpScale: 0.0, grain: 'none',
 },
};

// Studio muslin tones for unpainted Base Cloth mode (clean neutral tonal hierarchy!)
export const BASE_CLOTH_TONES = {
 primary:    '#ede6da',
 secondary:  '#dfd6c7',
 trim:       '#d1c7b8',
 accent:     '#cbc0b0',
 sleeves:    '#eae3d6',
 pockets:    '#e2d9ca',
 lining:     '#cfc5b6',
 hardware:   '#b5ada4',
 underlayer: '#3b3842',
};

// Cached procedural bump maps per grain kind
const bumpCache = new Map();

function makeBumpTexture(grain) {
 if (!grain || grain === 'none' || typeof document === 'undefined') return null;
 if (bumpCache.has(grain)) return bumpCache.get(grain);

 const c = document.createElement('canvas');
 const S = 256;
 c.width = c.height = S;
 const ctx = c.getContext('2d');
 ctx.fillStyle = '#808080';
 ctx.fillRect(0, 0, S, S);
 const r = rng(grain.length * 37 + grain.charCodeAt(0));

 if (grain === 'rib') {
  for (let x = 0; x < S; x++) {
   const v = Math.round(128 + 86 * Math.sin((x / S) * tau * 32));
   ctx.fillStyle = `rgb(${v},${v},${v})`;
   ctx.fillRect(x, 0, 1, S);
  }
 } else if (grain === 'twill') {
  for (let y = 0; y < S; y += 2) {
   for (let x = 0; x < S; x += 2) {
    const diag = ((x + y) % 8) < 4 ? 156 : 104;
    const n = diag + Math.round((r() - 0.5) * 18);
    ctx.fillStyle = `rgb(${n},${n},${n})`;
    ctx.fillRect(x, y, 2, 2);
   }
  }
 } else if (grain === 'knit') {
  for (let y = 0; y < S; y += 6) {
   for (let x = 0; x < S; x += 6) {
    ctx.strokeStyle = '#bcbcbc';
    ctx.lineWidth = 1.6;
    ctx.beginPath();
    ctx.moveTo(x + 1, y + 1); ctx.lineTo(x + 3, y + 5); ctx.lineTo(x + 5, y + 1);
    ctx.stroke();
   }
  }
 } else if (grain === 'cable') {
  // Chunky braided vertical cable ribs
  for (let col = 0; col < 8; col++) {
   const cx = (col + 0.5) * (S / 8);
   for (let y = 0; y < S; y += 2) {
    const wave = Math.sin((y / S) * tau * 6 + col * 0.7) * 5;
    ctx.fillStyle = '#d8d8d8';
    ctx.fillRect(cx + wave - 3, y, 6, 3);
    ctx.fillStyle = '#525252';
    ctx.fillRect(cx - wave - 2, y, 3, 2);
   }
  }
 } else if (grain === 'mohair') {
  for (let i = 0; i < 4200; i++) {
   const x = r() * S, y = r() * S;
   const len = 4 + r() * 9;
   const ang = (r() - 0.5) * 1.4;
   const v = r() < 0.5 ? 185 : 80;
   ctx.strokeStyle = `rgba(${v},${v},${v},0.45)`;
   ctx.lineWidth = 1.2;
   ctx.beginPath();
   ctx.moveTo(x, y);
   ctx.lineTo(x + Math.cos(ang) * len, y + Math.sin(ang) * len);
   ctx.stroke();
  }
 } else if (grain === 'tweed') {
  for (let y = 0; y < S; y += 4) {
   for (let x = 0; x < S; x += 4) {
    const v = ((x + y) % 8 === 0) ? 188 : 96;
    const j = Math.round((r() - 0.5) * 44);
    const val = clamp(v + j, 30, 235);
    ctx.fillStyle = `rgb(${val},${val},${val})`;
    ctx.fillRect(x, y, 3, 3);
   }
  }
 } else if (grain === 'crinkle') {
  for (let x = 0; x < S; x += 3) {
   const ph = r() * tau;
   for (let y = 0; y < S; y += 4) {
    const v = Math.round(128 + 58 * Math.sin(x * 0.45 + Math.sin(y * 0.08 + ph) * 2.2));
    ctx.fillStyle = `rgb(${v},${v},${v})`;
    ctx.fillRect(x, y, 3, 4);
   }
  }
 } else if (grain === 'leather') {
  for (let i = 0; i < 2400; i++) {
   const v = 100 + Math.round(r() * 58);
   ctx.fillStyle = `rgba(${v},${v},${v},0.4)`;
   ctx.beginPath();
   ctx.arc(r() * S, r() * S, 1.2 + r() * 2.4, 0, tau);
   ctx.fill();
  }
 } else {
  // jersey / fine
  for (let i = 0; i < 3200; i++) {
   const v = r() < 0.5 ? 155 : 102;
   ctx.fillStyle = `rgba(${v},${v},${v},0.35)`;
   ctx.fillRect(r() * S, r() * S, 1.5, 2.5);
  }
 }

 const tex = new T.CanvasTexture(c);
 tex.wrapS = tex.wrapT = T.RepeatWrapping;
 tex.repeat.set(3, 3);
 bumpCache.set(grain, tex);
 return tex;
}

// Draw clean, crisp tailor's blueprint markings on unpainted Base Cloth to show
// where text, stripes, graphics, badges, and all-over prints can be placed!
export function drawBlueprintAnchors(ctx, w, h, zoneName, anchors = {}, stretch = 1, sideCtx = null) {
 const entries = Object.entries(anchors).filter(([, a]) => {
  if (!a || a.zone !== zoneName) return false;
  if (sideCtx) {
   const sf = a.sideFilter || null;
   // On trouser pelvis/seat (side === 0), skip leg-only anchors (stripes/badges targeting legs!)
   if (sideCtx.side === 0) {
    if (sf && sf !== 'all') return false;
    if (a.type === 'stripes' || a.type === 'badge') return false;
   } else {
    if ((sf === 'left_only' || sf === 'outer_front_left') && sideCtx.side < 0) return false;
    if ((sf === 'right_only' || sf === 'outer_front_right') && sideCtx.side > 0) return false;
    // Prevent single-side left hip badges (uvBox on u > 0.55 without sideFilter) from duplicating onto right inner thigh!
    if (!sf && a.type === 'badge' && Array.isArray(a.uvBox)) {
     if (a.uvBox[0] >= 0.55 && sideCtx.side < 0) return false;
     if (a.uvBox[2] <= 0.45 && sideCtx.side > 0) return false;
    }
   }
  }
  return true;
 });
 // Subtle tailor's drafting grid across the neutral muslin
 ctx.save();
 ctx.strokeStyle = 'rgba(116, 102, 92, 0.14)';
 ctx.lineWidth = 1.5;
 const step = Math.round(w / 24);
 for (let x = 0; x <= w; x += step) {
  ctx.beginPath(); ctx.moveTo(x, 0); ctx.lineTo(x, h); ctx.stroke();
 }
 for (let y = 0; y <= h; y += step) {
  ctx.beginPath(); ctx.moveTo(0, y); ctx.lineTo(w, y); ctx.stroke();
 }
 // Center front seam registration line (u = 0.5)
 ctx.strokeStyle = 'rgba(92, 114, 152, 0.38)';
 ctx.lineWidth = 2;
 ctx.setLineDash([8, 6]);
 ctx.beginPath(); ctx.moveTo(w * 0.5, 0); ctx.lineTo(w * 0.5, h); ctx.stroke();
 ctx.setLineDash([]);

 const palette = {
  text:            { fill: 'rgba(232, 93, 74, 0.15)',  stroke: '#d94d3a', tag: 'TEXT' },
  text_or_graphic: { fill: 'rgba(232, 93, 74, 0.15)',  stroke: '#d94d3a', tag: 'TEXT / GRAPHIC' },
  graphic:         { fill: 'rgba(130, 86, 214, 0.15)', stroke: '#7b4ed6', tag: 'GRAPHIC' },
  stripes:         { fill: 'rgba(38, 148, 138, 0.17)', stroke: '#1f8a80', tag: 'STRIPE ZONE' },
  badge:           { fill: 'rgba(222, 148, 32, 0.18)', stroke: '#c47f12', tag: 'BADGE' },
  pattern:         { fill: 'rgba(72, 122, 206, 0.08)', stroke: '#3c6fc2', tag: 'PATTERN FIELD' },
  trim_guide:      { fill: 'rgba(56, 136, 110, 0.16)', stroke: '#2c7a62', tag: 'TRIM' },
 };

 for (const [key, a] of entries) {
  const st = palette[a.type] || palette.graphic;
  ctx.save();
  if (a.uvBox) {
   const r = uvRectToPx(a.uvBox, w, h);
   ctx.fillStyle = st.fill;
   ctx.fillRect(r.x, r.y, r.w, r.h);
   ctx.strokeStyle = st.stroke;
   ctx.lineWidth = Math.max(2.5, w * 0.003);
   ctx.setLineDash([10, 7]);
   ctx.strokeRect(r.x, r.y, r.w, r.h);
   ctx.setLineDash([]);
   // Corner ticks
   const tk = Math.min(14, r.w * 0.18, r.h * 0.18);
   ctx.lineWidth = Math.max(3.5, w * 0.004);
   for (const [cx, cy, dx, dy] of [
    [r.x, r.y, 1, 1], [r.x + r.w, r.y, -1, 1],
    [r.x, r.y + r.h, 1, -1], [r.x + r.w, r.y + r.h, -1, -1],
   ]) {
    ctx.beginPath();
    ctx.moveTo(cx + dx * tk, cy); ctx.lineTo(cx, cy); ctx.lineTo(cx, cy + dy * tk);
    ctx.stroke();
   }
   // Crisp label pill
   const lbl = a.label || st.tag;
   const fs = clamp(Math.round(Math.min(r.w * 0.17, r.h * 0.22, w * 0.024)), 14, 30);
   ctx.font = `700 ${fs}px system-ui, -apple-system, sans-serif`;
   ctx.textAlign = 'center';
   ctx.textBaseline = 'middle';
   ctx.fillStyle = st.stroke;
   ctx.fillText(lbl.toUpperCase(), r.x + r.w * 0.5, r.y + r.h * 0.5);
  } else if (a.vRange) {
   const [v0, v1] = a.vRange;
   let u0 = a.uRange ? a.uRange[0] : 0;
   let u1 = a.uRange ? a.uRange[1] : 1;
   if (sideCtx && sideCtx.side && a.sideFilter === 'outer_leg') {
    const halfW = a.uRange ? Math.abs(a.uRange[1] - a.uRange[0]) * 0.5 : 0.065;
    const center = sideCtx.side > 0 ? 0.75 : 0.25;
    u0 = clamp(center - halfW);
    u1 = clamp(center + halfW);
   }
   const r = uvRectToPx([u0, v0, u1, v1], w, h);
   ctx.fillStyle = st.fill;
   ctx.fillRect(r.x, r.y, r.w, r.h);
   ctx.strokeStyle = st.stroke;
   ctx.lineWidth = Math.max(2.5, w * 0.0028);
   ctx.setLineDash([12, 8]);
   ctx.beginPath();
   ctx.moveTo(r.x, r.y); ctx.lineTo(r.x + r.w, r.y);
   ctx.moveTo(r.x, r.y + r.h); ctx.lineTo(r.x + r.w, r.y + r.h);
   ctx.stroke();
   ctx.setLineDash([]);
   const lbl = a.label || st.tag;
   const fs = clamp(Math.round(Math.min(r.h * 0.42, w * 0.020)), 13, 24);
   ctx.font = `700 ${fs}px system-ui, -apple-system, sans-serif`;
   ctx.textAlign = 'center';
   ctx.textBaseline = 'middle';
   ctx.fillStyle = st.stroke;
   ctx.fillText(lbl.toUpperCase(), r.x + r.w * 0.5, r.y + r.h * 0.5);
  } else if (a.uRange) {
   const [u0, u1] = a.uRange;
   const v0 = a.vRange ? a.vRange[0] : 0;
   const v1 = a.vRange ? a.vRange[1] : 1;
   const r = uvRectToPx([u0, v0, u1, v1], w, h);
   ctx.fillStyle = st.fill;
   ctx.fillRect(r.x, r.y, r.w, r.h);
   ctx.strokeStyle = st.stroke;
   ctx.lineWidth = Math.max(2.5, w * 0.0028);
   ctx.setLineDash([10, 7]);
   ctx.strokeRect(r.x, r.y, r.w, r.h);
   ctx.setLineDash([]);
  } else {
   // Default subtle front-centered zone tag when anchor declares no explicit box/range
   const r = uvRectToPx([0.34, 0.38, 0.66, 0.62], w, h);
   ctx.fillStyle = st.fill;
   ctx.fillRect(r.x, r.y, r.w, r.h);
   ctx.strokeStyle = st.stroke;
   ctx.lineWidth = Math.max(2.0, w * 0.0024);
   ctx.setLineDash([10, 7]);
   ctx.strokeRect(r.x, r.y, r.w, r.h);
   ctx.setLineDash([]);
   const lbl = a.label || st.tag;
   const fs = clamp(Math.round(Math.min(r.w * 0.14, r.h * 0.24, w * 0.020)), 13, 22);
   ctx.font = `700 ${fs}px system-ui, -apple-system, sans-serif`;
   ctx.textAlign = 'center';
   ctx.textBaseline = 'middle';
   ctx.fillStyle = st.stroke;
   ctx.fillText(lbl.toUpperCase(), r.x + r.w * 0.5, r.y + r.h * 0.5);
  }
  ctx.restore();
 }
 ctx.restore();
}

// Subtle cloth micro-fiber grain overlay so painted textures never look flat/plastic
export function addSubtleFabricGrain(ctx, w, h, alpha = 0.06, seed = 11) {
 const r = rng(seed);
 ctx.save();
 ctx.globalAlpha = alpha;
 const count = Math.min(18000, Math.round((w * h) / 60));
 for (let i = 0; i < count; i++) {
  ctx.fillStyle = r() < 0.5 ? '#ffffff' : '#2d1e26';
  ctx.fillRect(r() * w, r() * h, 1.3, 2.2);
 }
 ctx.restore();
}

// Create a MeshPhysicalMaterial from a preset name + optional color/canvas texture + overrides
export function createMaterial(presetName = 'cotton_jersey', opts = {}) {
 const preset = MATERIAL_PRESETS[presetName] || MATERIAL_PRESETS.cotton_jersey;
 const mat = new T.MeshPhysicalMaterial({
  color: opts.map ? '#ffffff' : (opts.color ?? '#ede6da'),
  roughness: opts.roughness ?? preset.roughness ?? 0.9,
  metalness: opts.metalness ?? preset.metalness ?? 0.0,
  specularIntensity: opts.specularIntensity ?? preset.specularIntensity ?? 0.18,
  sheen: opts.sheen ?? preset.sheen ?? 0.0,
  sheenRoughness: opts.sheenRoughness ?? preset.sheenRoughness ?? 0.8,
  clearcoat: opts.clearcoat ?? preset.clearcoat ?? 0.0,
  clearcoatRoughness: opts.clearcoatRoughness ?? preset.clearcoatRoughness ?? 0.3,
  transparent: opts.transparent ?? preset.transparent ?? false,
  opacity: opts.opacity ?? preset.opacity ?? 1.0,
  alphaTest: opts.alphaTest ?? preset.alphaTest ?? 0.0,
  depthWrite: opts.depthWrite ?? preset.depthWrite ?? true,
  side: opts.side ?? preset.side ?? T.FrontSide,
  vertexColors: opts.vertexColors ?? false,
 });
 if (preset.sheenColor) mat.sheenColor.set(opts.sheenColor ?? preset.sheenColor);
 if (preset.emissive) {
  mat.emissive.set(opts.emissive ?? preset.emissive);
  mat.emissiveIntensity = opts.emissiveIntensity ?? preset.emissiveIntensity ?? 0.15;
 }
 if (preset.ior) mat.ior = preset.ior;
 if (preset.reflectivity) mat.reflectivity = preset.reflectivity;

 if (opts.map) {
  mat.map = opts.map;
 }
 if (opts.alphaMap) {
  mat.alphaMap = opts.alphaMap;
 }

 const grain = opts.grain ?? preset.grain;
 const repeat = opts.repeat ?? preset.repeat ?? 6;
 const normalScale = opts.normalScale ?? preset.normalScale ?? 0;
 if (grain && grain !== 'none' && !opts.noBump) {
  if (normalScale > 0) {
   const nMap = getFabricNormalMap(grain, repeat);
   if (nMap) {
    mat.normalMap = nMap;
    mat.normalScale.set(normalScale, normalScale);
   }
  }
  const rMap = getFabricRoughnessMap(grain, repeat);
  if (rMap && !(preset.clearcoat >= 0.5)) {
   mat.roughnessMap = rMap;
  }
 }
 return mat;
}

// Create a zone material automatically honoring renderMode ('base' | 'blueprint' | 'painted'),
// custom paint overrides, declared anchors, and headless Node fallback (no document)!
export function buildZoneMaterial(item, zoneName, opts = {}) {
 const {
  renderMode = 'painted', // 'base' | 'blueprint' | 'painted'
  paintOverride = null,
  uvWidth = 1024,
  uvHeight = 1024,
  vertexColors = true,
  side = null,
  materialPreset = null,
  wrapS = T.RepeatWrapping,
  wrapT = T.ClampToEdgeWrapping,
  stretch = 1.0,
  extra = {},
 } = opts;

 const zoneDef = item.zones?.[zoneName] || {};
 const refPaint = item.referencePaint || {};
 const paint = {
  ...refPaint,
  colors: { ...(refPaint.colors || {}), ...(paintOverride?.colors || {}) },
  materials: { ...(refPaint.materials || {}), ...(paintOverride?.materials || {}) },
  text: { ...(refPaint.text || {}), ...(paintOverride?.text || {}) },
  stripes: { ...(refPaint.stripes || {}), ...(paintOverride?.stripes || {}) },
 };

 const isBase = renderMode === 'base' || renderMode === 'blueprint';
 const presetName = isBase
  ? (zoneName === 'hardware' ? 'hardware_metal' : (zoneDef.baseMaterial || zoneDef.defaultMaterial || 'cotton_jersey'))
  : (materialPreset || paint.materials?.[zoneName] || zoneDef.defaultMaterial || 'cotton_jersey');

 // In Base Cloth / Blueprint mode, keep PVC slightly frosted-neutral translucent if its core form is translucent,
 // or clean warm studio muslin for opaque cloth zones!
 const baseColor = BASE_CLOTH_TONES[zoneName] || BASE_CLOTH_TONES.primary;
 const finalColor = isBase ? baseColor : (paint.colors?.[zoneName] || baseColor);

 // Headless Node test environment (no DOM Canvas)
 if (typeof document === 'undefined') {
  return createMaterial(presetName, {
   color: finalColor,
   vertexColors,
   side: side ?? undefined,
   ...extra,
  });
 }

 const hasBlueprintAnchors = renderMode === 'blueprint' &&
  Object.values(item.anchors || {}).some(a => a && a.zone === zoneName);
 const hasPainter = !isBase && typeof refPaint.paintZone === 'function';

 // Use procedural CanvasTexture when blueprint guides are needed OR custom zone painter exists
 if (hasBlueprintAnchors || hasPainter) {
  const canvas = document.createElement('canvas');
  canvas.width = uvWidth;
  canvas.height = uvHeight;
  const c = canvas.getContext('2d');

  if (isBase) {
   c.fillStyle = baseColor;
   c.fillRect(0, 0, uvWidth, uvHeight);
   addSubtleFabricGrain(c, uvWidth, uvHeight, 0.045, 7 + zoneName.length);
   if (renderMode === 'blueprint') {
    drawBlueprintAnchors(c, uvWidth, uvHeight, zoneName, item.anchors, stretch);
   }
  } else {
   // Default fill before item painter runs
   c.fillStyle = finalColor;
   c.fillRect(0, 0, uvWidth, uvHeight);
   const painted = refPaint.paintZone(zoneName, c, uvWidth, uvHeight, paint, item.anchors || {}, { stretch, uvToPx, uvRectToPx });
   // If paintZone returned false, skip texture and fall back to solid color
   if (painted === false) {
    return createMaterial(presetName, { color: finalColor, vertexColors, side: side ?? undefined, ...extra });
   }
  }

  const tex = new T.CanvasTexture(canvas);
  tex.colorSpace = T.SRGBColorSpace;
  tex.wrapS = wrapS;
  tex.wrapT = wrapT;
  tex.anisotropy = 4;

  // In Base Cloth / Blueprint mode, suppress translucent alpha cutoff if crochet/sheer so silhouette reads cleanly,
  // while keeping PVC subtly frosted-clear!
  const modeExtra = isBase && presetName === 'pvc_translucent'
   ? { color: '#f2ece4', opacity: 0.62, transparent: true }
   : {};

  return createMaterial(presetName, {
   map: tex,
   vertexColors,
   side: side ?? undefined,
   ...extra,
   ...modeExtra,
  });
 }

 // Solid material zone (still honors base cloth neutral muslin in base/blueprint mode)
 const solidExtra = isBase && presetName === 'pvc_translucent'
  ? { opacity: 0.62 }
  : {};
 return createMaterial(presetName, {
  color: finalColor,
  vertexColors,
  side: side ?? undefined,
  ...extra,
  ...solidExtra,
 });
}
