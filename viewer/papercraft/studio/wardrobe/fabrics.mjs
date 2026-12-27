// Comprehensive Real-World Textile & Hardware Material Library (`fabrics.mjs`).
// Each fabric entry unifies:
//   1) Real XPBD cloth physics parameters (weight, stretchCompliance, bendCompliance, drag, thickness)
//   2) Calibrated Three.js MeshPhysicalMaterial PBR optics (roughness, sheen, clearcoat, opacity, ior)
//   3) Procedural weave/bump grain & default openwork behavior
// So AI agents simply reference fabrics by semantic name (e.g. "silk_chiffon",
// "silk_organza", "pointelle_knit", "crochet", "cargo_nylon", "denim", "pvc_clear")!

import * as T from '../vendor/three.module.min.js';
import { rng } from '../design.mjs';
import { clamp, tau } from '../mesh.mjs';

export const FABRICS = {
 // --- SILKS & TRANSPARENT SHEERS ---
 silk_satin: {
  label: 'Silk Satin',
  category: 'silk',
  description: 'Liquid-drape bias silk satin with luminous sheen and soft fluid folds',
  physics: { weight: 0.68, stretchCompliance: 0.00005, maxStretch: 1.12, bendCompliance: 0.060, drag: 0.035, thickness: 0.008 },
  pbr: { roughness: 0.44, metalness: 0.0, specularIntensity: 0.52, sheen: 0.78, sheenRoughness: 0.34, sheenColor: '#ffffff' },
  normalScale: 0.14, bumpScale: 0.003, grain: 'fine', repeat: 7,
 },
 silk_chiffon: {
  label: 'Silk Chiffon (Soft Sheer Silk)',
  category: 'sheer_silk',
  description: 'Whisper-light soft transparent silk that floats airily into delicate ripples',
  physics: { weight: 0.42, stretchCompliance: 0.00007, maxStretch: 1.14, bendCompliance: 0.095, drag: 0.060, thickness: 0.006 },
  pbr: { roughness: 0.64, metalness: 0.0, specularIntensity: 0.24, sheen: 0.52, sheenRoughness: 0.58, sheenColor: '#fff8fc', transparent: true, opacity: 0.56, side: T.DoubleSide, depthWrite: false },
  normalScale: 0.18, bumpScale: 0.004, grain: 'fine', repeat: 8,
 },
 silk_organza: {
  label: 'Silk Organza (Crisp Sheer Silk)',
  category: 'sheer_silk',
  description: 'Crisp, translucent, lightly structured sheer silk that holds sculptural volume and ruffles',
  physics: { weight: 0.46, stretchCompliance: 0.00002, maxStretch: 1.07, bendCompliance: 0.012, drag: 0.055, thickness: 0.007 },
  pbr: { roughness: 0.36, metalness: 0.0, specularIntensity: 0.64, sheen: 0.72, sheenRoughness: 0.30, sheenColor: '#f8f4ff', clearcoat: 0.24, clearcoatRoughness: 0.28, transparent: true, opacity: 0.50, side: T.DoubleSide, depthWrite: false },
  normalScale: 0.14, bumpScale: 0.003, grain: 'fine', repeat: 8,
 },
 stretch_satin: {
  label: 'Stretch Satin Jersey',
  category: 'silk',
  description: 'Body-skimming luminous stretch satin ideal for draped club dresses and halter tops',
  physics: { weight: 0.74, stretchCompliance: 0.00018, maxStretch: 1.16, bendCompliance: 0.048, drag: 0.035, thickness: 0.009 },
  pbr: { roughness: 0.56, metalness: 0.0, specularIntensity: 0.44, sheen: 0.62, sheenRoughness: 0.44, sheenColor: '#fff2de' },
  normalScale: 0.16, bumpScale: 0.004, grain: 'fine', repeat: 7,
 },
 tulle: {
  label: 'Tulle Net',
  category: 'sheer',
  description: 'Crisp airy translucent net fabric that holds bouncy layered volume',
  physics: { weight: 0.36, stretchCompliance: 0.00004, maxStretch: 1.10, bendCompliance: 0.014, drag: 0.065, thickness: 0.006 },
  pbr: { roughness: 0.74, metalness: 0.0, specularIntensity: 0.20, sheen: 0.38, sheenRoughness: 0.58, sheenColor: '#ffffff', transparent: true, opacity: 0.62, side: T.DoubleSide, depthWrite: false },
  normalScale: 0.28, bumpScale: 0.006, grain: 'mesh', repeat: 6,
 },
 sheer_mesh: {
  label: 'Sheer Stretch Mesh',
  category: 'sheer',
  description: 'Clingy semi-transparent Y2K powermesh / club net',
  physics: { weight: 0.52, stretchCompliance: 0.00024, maxStretch: 1.20, bendCompliance: 0.065, drag: 0.045, thickness: 0.007 },
  pbr: { roughness: 0.80, metalness: 0.0, specularIntensity: 0.18, sheen: 0.28, sheenRoughness: 0.68, sheenColor: '#f5f2ff', transparent: true, opacity: 0.66, side: T.DoubleSide },
  normalScale: 0.34, bumpScale: 0.009, grain: 'mesh', repeat: 6,
 },
 lace: {
  label: 'Floral Openwork Lace',
  category: 'sheer',
  description: 'Delicate translucent floral lace with openwork cutout alpha texture',
  physics: { weight: 0.54, stretchCompliance: 0.00012, maxStretch: 1.14, bendCompliance: 0.055, drag: 0.050, thickness: 0.008 },
  pbr: { roughness: 0.88, metalness: 0.0, specularIntensity: 0.16, sheen: 0.34, sheenRoughness: 0.76, sheenColor: '#fff8f5', alphaTest: 0.30, side: T.DoubleSide },
  normalScale: 0.42, bumpScale: 0.014, grain: 'knit', repeat: 6,
 },

 // --- KNITS, CROCHET & YARNS ---
 crochet: {
  label: 'Hand Crochet (Openwork Yarn)',
  category: 'knit',
  description: 'Tactile open-stitch hand-crocheted cotton yarn with soft drape and airy eyelet holes',
  physics: { weight: 1.08, stretchCompliance: 0.00019, maxStretch: 1.18, bendCompliance: 0.036, drag: 0.042, thickness: 0.014 },
  pbr: { roughness: 0.94, metalness: 0.0, specularIntensity: 0.12, sheen: 0.34, sheenRoughness: 0.86, sheenColor: '#fff9ef', alphaTest: 0.32, side: T.DoubleSide },
  normalScale: 0.56, bumpScale: 0.022, grain: 'knit', repeat: 5,
 },
 crochet_granny: {
  label: 'Granny-Square Openwork Crochet',
  category: 'knit',
  description: 'Chunky 70s floral granny-square crochet with openwork eyelets and artisanal yarn loft',
  physics: { weight: 1.18, stretchCompliance: 0.00016, maxStretch: 1.16, bendCompliance: 0.030, drag: 0.042, thickness: 0.015 },
  pbr: { roughness: 0.95, metalness: 0.0, specularIntensity: 0.12, sheen: 0.36, sheenRoughness: 0.88, sheenColor: '#fff9eb', alphaTest: 0.34, side: T.DoubleSide },
  normalScale: 0.60, bumpScale: 0.024, grain: 'knit', repeat: 5,
 },
 pointelle_knit: {
  label: 'Pointelle Eyelet Knit',
  category: 'knit',
  description: 'Fine airy diamond-eyelet crochet/pointelle knitwear with delicate see-through holes and soft ruffle drape',
  physics: { weight: 0.82, stretchCompliance: 0.00020, maxStretch: 1.18, bendCompliance: 0.052, drag: 0.044, thickness: 0.011 },
  pbr: { roughness: 0.92, metalness: 0.0, specularIntensity: 0.14, sheen: 0.30, sheenRoughness: 0.84, sheenColor: '#f5fcff', alphaTest: 0.30, side: T.DoubleSide },
  normalScale: 0.44, bumpScale: 0.016, grain: 'knit', repeat: 6,
 },
 jersey_cotton: {
  label: 'Cotton Jersey',
  category: 'knit',
  description: 'Soft matte everyday stretchy cotton knit for tees, tanks, and casual dresses',
  physics: { weight: 0.85, stretchCompliance: 0.00019, maxStretch: 1.18, bendCompliance: 0.045, drag: 0.038, thickness: 0.010 },
  pbr: { roughness: 0.91, metalness: 0.0, specularIntensity: 0.15, sheen: 0.28, sheenRoughness: 0.84, sheenColor: '#ffe9dc' },
  normalScale: 0.24, bumpScale: 0.005, grain: 'jersey', repeat: 7,
 },
 ribbed_knit: {
  label: 'Ribbed Stretch Knit',
  category: 'knit',
  description: 'Vertical-ribbed clingy knit with high horizontal stretch and crisp waistbands/cuffs',
  physics: { weight: 0.92, stretchCompliance: 0.00022, maxStretch: 1.20, bendCompliance: 0.038, drag: 0.036, thickness: 0.012 },
  pbr: { roughness: 0.92, metalness: 0.0, specularIntensity: 0.15, sheen: 0.30, sheenRoughness: 0.84, sheenColor: '#fff0e4' },
  normalScale: 0.46, bumpScale: 0.015, grain: 'rib', repeat: 5,
 },
 chunky_knit: {
  label: 'Chunky Wool Knit',
  category: 'knit',
  description: 'Heavyweight cozy sweater wool that drapes in plush thick folds',
  physics: { weight: 1.42, stretchCompliance: 0.00013, maxStretch: 1.15, bendCompliance: 0.018, drag: 0.040, thickness: 0.020 },
  pbr: { roughness: 0.95, metalness: 0.0, specularIntensity: 0.12, sheen: 0.40, sheenRoughness: 0.88, sheenColor: '#fff2e6' },
  normalScale: 0.56, bumpScale: 0.020, grain: 'knit', repeat: 5,
 },
 cable_knit: {
  label: 'Braided Cable Knit',
  category: 'knit',
  description: 'Thick sculptural braided cable-knit sweater panel',
  physics: { weight: 1.52, stretchCompliance: 0.00011, maxStretch: 1.14, bendCompliance: 0.015, drag: 0.042, thickness: 0.022 },
  pbr: { roughness: 0.96, metalness: 0.0, specularIntensity: 0.12, sheen: 0.42, sheenRoughness: 0.90, sheenColor: '#fff4e8' },
  normalScale: 0.65, bumpScale: 0.026, grain: 'cable', repeat: 4,
 },
 mohair_fuzzy: {
  label: 'Brushed Fuzzy Mohair',
  category: 'knit',
  description: 'Soft hazy 90s grunge brushed mohair knit with lush warm velvet-like halo sheen',
  physics: { weight: 1.08, stretchCompliance: 0.00016, maxStretch: 1.16, bendCompliance: 0.036, drag: 0.045, thickness: 0.016 },
  pbr: { roughness: 0.96, metalness: 0.0, specularIntensity: 0.10, sheen: 0.90, sheenRoughness: 0.72, sheenColor: '#ffe7c4' },
  normalScale: 0.48, bumpScale: 0.022, grain: 'mohair', repeat: 5,
 },
 fleece: {
  label: 'Heavy Sweatshirt Fleece',
  category: 'knit',
  description: 'Thick cozy brushed cotton fleece for structured hoodies and crewneck sweatshirts',
  physics: { weight: 1.32, stretchCompliance: 0.00010, maxStretch: 1.12, bendCompliance: 0.016, drag: 0.038, thickness: 0.018 },
  pbr: { roughness: 0.95, metalness: 0.0, specularIntensity: 0.12, sheen: 0.28, sheenRoughness: 0.88, sheenColor: '#fff0e6' },
  normalScale: 0.30, bumpScale: 0.010, grain: 'jersey', repeat: 6,
 },

 // --- STRUCTURED WOVENS, UTILITY & TECHNICAL ---
 denim: {
  label: 'Heavy Structured Denim',
  category: 'woven',
  description: 'Sturdy diagonal-twill cotton denim holding crisp corset/jacket/jean structure',
  physics: { weight: 1.48, stretchCompliance: 0.000015, maxStretch: 1.06, bendCompliance: 0.009, drag: 0.035, thickness: 0.016 },
  pbr: { roughness: 0.90, metalness: 0.0, specularIntensity: 0.18, sheen: 0.22, sheenRoughness: 0.82, sheenColor: '#d7e3f5' },
  normalScale: 0.44, bumpScale: 0.015, grain: 'twill', repeat: 7,
 },
 cotton_twill: {
  label: 'Crisp Cotton Twill',
  category: 'woven',
  description: 'Medium-weight tailored twill for chinos, workwear jackets, and sailor blouses',
  physics: { weight: 1.05, stretchCompliance: 0.000025, maxStretch: 1.08, bendCompliance: 0.018, drag: 0.035, thickness: 0.012 },
  pbr: { roughness: 0.87, metalness: 0.0, specularIntensity: 0.18, sheen: 0.22, sheenRoughness: 0.78, sheenColor: '#fff4ea' },
  normalScale: 0.34, bumpScale: 0.009, grain: 'twill', repeat: 7,
 },
 cargo_nylon: {
  label: 'Technical Cargo Nylon',
  category: 'technical',
  description: 'Crisp matte-woven ripstop street-utility track/cargo nylon with soft fabric sheen and sweeping wide-leg folds',
  physics: { weight: 0.86, stretchCompliance: 0.00002, maxStretch: 1.08, bendCompliance: 0.024, drag: 0.040, thickness: 0.011 },
  pbr: { roughness: 0.78, metalness: 0.0, specularIntensity: 0.26, sheen: 0.38, sheenRoughness: 0.72, sheenColor: '#e4ecda' },
  normalScale: 0.30, bumpScale: 0.008, grain: 'ripstop', repeat: 8,
 },
 tweed_boucle: {
  label: 'Woven Bouclé Tweed',
  category: 'woven',
  description: 'Tailored nubby Chanel-style slub woven tweed with crisp boxy silhouette hold',
  physics: { weight: 1.38, stretchCompliance: 0.00002, maxStretch: 1.07, bendCompliance: 0.011, drag: 0.038, thickness: 0.017 },
  pbr: { roughness: 0.94, metalness: 0.0, specularIntensity: 0.14, sheen: 0.36, sheenRoughness: 0.86, sheenColor: '#f8fff8' },
  normalScale: 0.56, bumpScale: 0.024, grain: 'tweed', repeat: 5,
 },
 crinkle_gauze: {
  label: 'Washed Crinkle Gauze',
  category: 'woven',
  description: 'Lightweight textured fairy-grunge crinkled cotton gauze with organic fluttering drape',
  physics: { weight: 0.64, stretchCompliance: 0.00008, maxStretch: 1.14, bendCompliance: 0.072, drag: 0.048, thickness: 0.009 },
  pbr: { roughness: 0.93, metalness: 0.0, specularIntensity: 0.14, sheen: 0.26, sheenRoughness: 0.82, sheenColor: '#eef2ee', side: T.DoubleSide },
  normalScale: 0.50, bumpScale: 0.020, grain: 'crinkle', repeat: 5,
 },
 velvet: {
  label: 'Plush Velvet',
  category: 'luxury',
  description: 'Deep moody plush velvet with high directional sheen and rich heavy drape',
  physics: { weight: 1.15, stretchCompliance: 0.00010, maxStretch: 1.13, bendCompliance: 0.042, drag: 0.040, thickness: 0.014 },
  pbr: { roughness: 0.86, metalness: 0.0, specularIntensity: 0.14, sheen: 0.94, sheenRoughness: 0.38, sheenColor: '#ffe0f2' },
  normalScale: 0.24, bumpScale: 0.007, grain: 'jersey', repeat: 7,
 },

 // --- LEATHER, VINYL & HARDWARE ---
 leather: {
  label: 'Supple Leather',
  category: 'leather_vinyl',
  description: 'Structured semi-gloss hide with crisp architectural folds',
  physics: { weight: 1.55, stretchCompliance: 0.000015, maxStretch: 1.06, bendCompliance: 0.008, drag: 0.035, thickness: 0.016 },
  pbr: { roughness: 0.36, metalness: 0.04, specularIntensity: 0.72, clearcoat: 0.38, clearcoatRoughness: 0.34 },
  normalScale: 0.32, bumpScale: 0.009, grain: 'leather', repeat: 5,
 },
 vinyl_pvc: {
  label: 'Glossy Patent Vinyl (Opaque)',
  category: 'leather_vinyl',
  description: 'Mirror-gloss opaque PVC vinyl for belts, piping, and cyber-pop trims',
  physics: { weight: 1.28, stretchCompliance: 0.000015, maxStretch: 1.06, bendCompliance: 0.007, drag: 0.035, thickness: 0.013 },
  pbr: { roughness: 0.13, metalness: 0.02, specularIntensity: 1.0, clearcoat: 0.96, clearcoatRoughness: 0.09 },
  normalScale: 0.0, bumpScale: 0.002, grain: 'none', repeat: 4,
 },
 pvc_clear: {
  label: 'Translucent Glossy Clear PVC',
  category: 'leather_vinyl',
  description: 'See-through tinted clearcoat shiny vinyl holding stiff flared A-line geometry',
  physics: { weight: 1.24, stretchCompliance: 0.000015, maxStretch: 1.06, bendCompliance: 0.007, drag: 0.035, thickness: 0.012 },
  pbr: { roughness: 0.08, metalness: 0.0, specularIntensity: 1.0, clearcoat: 1.0, clearcoatRoughness: 0.06, transparent: true, opacity: 0.46, side: T.DoubleSide, depthWrite: false, ior: 1.48, reflectivity: 0.92 },
  normalScale: 0.0, bumpScale: 0.001, grain: 'none', repeat: 4,
 },
 webbing_tape: {
  label: 'Woven Webbing Tape',
  category: 'trim',
  description: 'Flat woven cotton/nylon harness strap, drawstring, or grosgrain trim',
  physics: { weight: 0.95, stretchCompliance: 0.000015, maxStretch: 1.06, bendCompliance: 0.015, drag: 0.035, thickness: 0.010 },
  pbr: { roughness: 0.85, metalness: 0.0, specularIntensity: 0.18, sheen: 0.22, sheenRoughness: 0.74, sheenColor: '#edf1f7' },
  normalScale: 0.38, bumpScale: 0.012, grain: 'twill', repeat: 6,
 },
 hardware_metal: {
  label: 'Polished Metal Hardware',
  category: 'hardware',
  description: 'Metallic zippers, grommets, rivets, aglets, and buckles',
  physics: { weight: 2.0, stretchCompliance: 0.0, bendCompliance: 0.0, drag: 0.05, thickness: 0.012 },
  pbr: { roughness: 0.24, metalness: 0.84, specularIntensity: 1.0, clearcoat: 0.35, clearcoatRoughness: 0.18 },
  normalScale: 0.0, bumpScale: 0.0, grain: 'none', repeat: 1,
 },
 hardware_plastic: {
  label: 'Molded Glossy Plastic Hardware',
  category: 'hardware',
  description: 'Chunky molded tactical snap buckles and matte/gloss buttons',
  physics: { weight: 1.2, stretchCompliance: 0.0, bendCompliance: 0.0, drag: 0.05, thickness: 0.014 },
  pbr: { roughness: 0.26, metalness: 0.02, specularIntensity: 0.88, clearcoat: 0.58, clearcoatRoughness: 0.18 },
  normalScale: 0.0, bumpScale: 0.0, grain: 'none', repeat: 1,
 },
 hardware_crystal: {
  label: 'Faceted Crystal Button',
  category: 'hardware',
  description: 'Sparkling jeweled crystal / rhinestone embellishments',
  physics: { weight: 1.8, stretchCompliance: 0.0, bendCompliance: 0.0, drag: 0.05, thickness: 0.012 },
  pbr: { roughness: 0.08, metalness: 0.25, specularIntensity: 1.0, clearcoat: 1.0, clearcoatRoughness: 0.05, emissive: '#d8e8ff', emissiveIntensity: 0.18 },
  normalScale: 0.0, bumpScale: 0.0, grain: 'none', repeat: 1,
 },
 hardware_pearl: {
  label: 'Luminous Pearl',
  category: 'hardware',
  description: 'Warm iridescent pearl buttons and accents',
  physics: { weight: 1.5, stretchCompliance: 0.0, bendCompliance: 0.0, drag: 0.05, thickness: 0.012 },
  pbr: { roughness: 0.18, metalness: 0.12, specularIntensity: 0.92, clearcoat: 0.90, clearcoatRoughness: 0.12, sheen: 0.60, sheenColor: '#fff5fb' },
  normalScale: 0.0, bumpScale: 0.0, grain: 'none', repeat: 1,
 },
};

// Friendly aliases so smaller AI models never trip on natural fabric synonyms!
export const FABRIC_ALIASES = {
 silk: 'silk_satin',
 satin: 'silk_satin',
 chiffon: 'silk_chiffon',
 sheer_silk: 'silk_chiffon',
 transparent_silk: 'silk_chiffon',
 organza: 'silk_organza',
 mesh: 'sheer_mesh',
 net: 'tulle',
 knit: 'jersey_cotton',
 cotton: 'jersey_cotton',
 jersey: 'jersey_cotton',
 rib: 'ribbed_knit',
 ribbed: 'ribbed_knit',
 wool: 'chunky_knit',
 sweater: 'chunky_knit',
 mohair: 'mohair_fuzzy',
 tweed: 'tweed_boucle',
 gauze: 'crinkle_gauze',
 nylon: 'cargo_nylon',
 track_nylon: 'cargo_nylon',
 twill: 'cotton_twill',
 pvc: 'vinyl_pvc',
 clear_pvc: 'pvc_clear',
 transparent_pvc: 'pvc_clear',
 vinyl: 'vinyl_pvc',
 metal: 'hardware_metal',
 plastic: 'hardware_plastic',
 crystal: 'hardware_crystal',
 pearl: 'hardware_pearl',
 pointelle: 'pointelle_knit',
 eyelet_knit: 'pointelle_knit',
};

export function resolveFabricId(name) {
 if (!name || typeof name !== 'string') return 'jersey_cotton';
 const clean = name.trim().toLowerCase().replace(/[\s-]+/g, '_');
 if (FABRICS[clean]) return clean;
 if (FABRIC_ALIASES[clean]) return FABRIC_ALIASES[clean];
 return null;
}

export function getFabric(name) {
 const id = resolveFabricId(name) || 'jersey_cotton';
 return { id, ...FABRICS[id] };
}

export function listFabricNames() {
 return Object.keys(FABRICS);
}

// Procedural tileable height-field weaver -> generates matched Normal Map,
// Roughness Map, and Bump Map per textile grain so curved surfaces read as real
// interlaced woven/knit cloth rather than smooth glossy plastic!
const heightCache = new Map();
const normalCache = new Map();
const roughCache = new Map();
const bumpCache = new Map();

function buildWeaveHeightField(grain, S = 256) {
 if (heightCache.has(grain)) return heightCache.get(grain);
 const h = new Float32Array(S * S);
 const r = rng(grain.length * 47 + grain.charCodeAt(0) * 13);

 if (grain === 'ripstop') {
  // Authentic technical ripstop weave: fine interlaced warp/weft plain weave
  // + crisp raised reinforcing ripstop grid boxes every 16px!
  for (let y = 0; y < S; y++) {
   const py = y % 16;
   const ripY = py === 0 ? 0.24 : (py === 1 || py === 15 ? 0.08 : 0.0);
   for (let x = 0; x < S; x++) {
    const px = x % 16;
    const ripX = px === 0 ? 0.24 : (px === 1 || px === 15 ? 0.08 : 0.0);
    const warp = Math.sin((x / 4) * tau);
    const weft = Math.sin((y / 4) * tau);
    const phase = (((x >> 1) + (y >> 1)) & 1) ? 1 : -1;
    const plain = 0.50 + 0.16 * warp * phase + 0.16 * weft * (-phase);
    const slub = (r() - 0.5) * 0.08;
    h[y * S + x] = clamp(plain + Math.max(ripX, ripY) * 0.85 + slub, 0.05, 0.98);
   }
  }
 } else if (grain === 'twill') {
  // Crisp 3/1 diagonal cotton twill / denim weave with warp/weft micro-twist
  for (let y = 0; y < S; y++) {
   for (let x = 0; x < S; x++) {
    const d = (x + y) % 8;
    const ridge = d < 5 ? Math.sin((d / 5) * Math.PI) * 0.34 : -0.18;
    const yarn = 0.10 * Math.sin(((x - y) / 4) * tau);
    const slub = (r() - 0.5) * 0.10;
    h[y * S + x] = clamp(0.50 + ridge + yarn + slub, 0.05, 0.98);
   }
  }
 } else if (grain === 'rib') {
  // Vertical ribbed knit channels with fine interlocking knit loops inside each rib
  for (let y = 0; y < S; y++) {
   const loopY = Math.sin((y / 6) * tau) * 0.09;
   for (let x = 0; x < S; x++) {
    const rib = Math.sin((x / S) * tau * 32) * 0.36;
    const vLoop = Math.sin((x / 4) * tau + (y % 6) * 0.4) * 0.06;
    h[y * S + x] = clamp(0.50 + rib + loopY + vLoop + (r() - 0.5) * 0.05, 0.05, 0.98);
   }
  }
 } else if (grain === 'jersey') {
  // Fine vertical cotton jersey V-wales
  for (let y = 0; y < S; y++) {
   const fy = (y % 6) / 6;
   for (let x = 0; x < S; x++) {
    const fx = (x % 6) / 6;
    const vArm = 1.0 - Math.min(1.0, Math.abs(Math.abs(fx - 0.5) * 2.0 - fy) * 2.6);
    const wale = Math.sin((x / 6) * tau) * 0.14;
    h[y * S + x] = clamp(0.42 + 0.26 * vArm + wale + (r() - 0.5) * 0.09, 0.05, 0.98);
   }
  }
 } else if (grain === 'knit') {
  // Tactile chunky hand-knit / crochet V-stitches
  for (let y = 0; y < S; y++) {
   const fy = (y % 8) / 8;
   for (let x = 0; x < S; x++) {
    const fx = (x % 8) / 8;
    const dx = Math.abs(fx - 0.5) * 2.0;
    const stitch = Math.max(0, 1.0 - Math.abs(dx - (1.0 - fy)) * 2.4);
    const course = Math.sin((y / 8) * tau) * 0.12;
    h[y * S + x] = clamp(0.32 + 0.46 * stitch + course + (r() - 0.5) * 0.08, 0.05, 0.98);
   }
  }
 } else if (grain === 'cable') {
  // Chunky braided cable-knit ropes
  for (let y = 0; y < S; y++) {
   for (let x = 0; x < S; x++) {
    const col = Math.floor(x / 32);
    const lx = (x % 32) - 16;
    const wave = Math.sin((y / S) * tau * 6 + col * 0.7) * 6.5;
    const d1 = Math.abs(lx - wave);
    const d2 = Math.abs(lx + wave);
    const rope1 = Math.max(0, 1 - d1 / 6.5);
    const rope2 = Math.max(0, 1 - d2 / 5.5) * 0.75;
    const purl = Math.sin((y / 6) * tau) * 0.08;
    h[y * S + x] = clamp(0.24 + 0.56 * Math.max(rope1, rope2) + purl + (r() - 0.5) * 0.05, 0.04, 0.98);
   }
  }
 } else if (grain === 'mohair') {
  // Soft directional brushed mohair fibers
  for (let i = 0; i < h.length; i++) h[i] = 0.48 + (r() - 0.5) * 0.12;
  for (let i = 0; i < 3600; i++) {
   const sx = r() * S, sy = r() * S;
   const len = 4 + r() * 9;
   const ang = (r() - 0.5) * 1.4;
   const delta = r() < 0.5 ? 0.22 : -0.18;
   for (let t = 0; t < len; t++) {
    const px = ((Math.round(sx + Math.cos(ang) * t) % S) + S) % S;
    const py = ((Math.round(sy + Math.sin(ang) * t) % S) + S) % S;
    h[py * S + px] = clamp(h[py * S + px] + delta * (1 - t / len), 0.05, 0.98);
   }
  }
 } else if (grain === 'tweed') {
  // Nubby Chanel-style slub bouclé weave
  const warpSlub = new Float32Array(S);
  const weftSlub = new Float32Array(S);
  for (let i = 0; i < S; i++) {
   warpSlub[i] = (r() - 0.5) * 0.24;
   weftSlub[i] = (r() - 0.5) * 0.24;
  }
  for (let y = 0; y < S; y++) {
   for (let x = 0; x < S; x++) {
    const check = (((x >> 2) + (y >> 2)) & 1) ? 0.24 : -0.22;
    const slub = warpSlub[x] + weftSlub[y];
    h[y * S + x] = clamp(0.50 + check + slub + (r() - 0.5) * 0.14, 0.05, 0.98);
   }
  }
 } else if (grain === 'crinkle') {
  // Organic wavy vertical crinkle gauze creases
  const phases = new Float32Array(S);
  for (let x = 0; x < S; x++) phases[x] = Math.sin((x / S) * tau * 14) * 1.6;
  for (let y = 0; y < S; y++) {
   for (let x = 0; x < S; x++) {
    const wave = Math.sin((x / S) * tau * 22 + Math.sin((y / S) * tau * 3 + phases[x]) * 1.8);
    const fine = Math.sin((x / 4) * tau) * 0.08 + Math.sin((y / 4) * tau) * 0.08;
    h[y * S + x] = clamp(0.50 + 0.34 * wave + fine + (r() - 0.5) * 0.06, 0.05, 0.98);
   }
  }
 } else if (grain === 'mesh') {
  // Interlaced diagonal net mesh filaments
  for (let y = 0; y < S; y++) {
   for (let x = 0; x < S; x++) {
    const d1 = Math.abs(((x + y) % 8) - 4) / 4;
    const d2 = Math.abs((((x - y) % 8 + 8) % 8) - 4) / 4;
    const net = Math.max(1 - d1 * 2.2, 1 - d2 * 2.2, 0);
    h[y * S + x] = clamp(0.28 + 0.56 * net + (r() - 0.5) * 0.05, 0.05, 0.98);
   }
  }
 } else if (grain === 'leather') {
  // Organic pebbled hide grain
  for (let i = 0; i < h.length; i++) h[i] = 0.45;
  for (let i = 0; i < 1600; i++) {
   const cx = Math.floor(r() * S), cy = Math.floor(r() * S);
   const rad = 2 + Math.floor(r() * 3);
   const amp = 0.18 + r() * 0.18;
   for (let dy = -rad; dy <= rad; dy++) {
    for (let dx = -rad; dx <= rad; dx++) {
     const dist = Math.hypot(dx, dy) / rad;
     if (dist >= 1) continue;
     const px = ((cx + dx) % S + S) % S;
     const py = ((cy + dy) % S + S) % S;
     h[py * S + px] = clamp(h[py * S + px] + amp * (1 - dist * dist) * 0.5, 0.05, 0.98);
    }
   }
  }
 } else {
  // Fine high-thread-count woven satin/poplin warp-weft interlock
  for (let y = 0; y < S; y++) {
   for (let x = 0; x < S; x++) {
    const warp = Math.sin((x / 4) * tau);
    const weft = Math.sin((y / 4) * tau);
    const phase = (((x >> 1) + (y >> 1)) & 1) ? 1 : -1;
    const plain = 0.50 + 0.14 * warp * phase + 0.14 * weft * (-phase);
    h[y * S + x] = clamp(plain + (r() - 0.5) * 0.08, 0.08, 0.92);
   }
  }
 }

 heightCache.set(grain, h);
 return h;
}

// Procedural tangent-space Normal Map derived via Sobel gradient from the tileable weave height field
export function getFabricNormalMap(grain, repeat = 6) {
 if (!grain || grain === 'none' || typeof document === 'undefined') return null;
 const key = `${grain}|${repeat}`;
 if (normalCache.has(key)) return normalCache.get(key);

 const S = 256;
 const h = buildWeaveHeightField(grain, S);
 const c = document.createElement('canvas');
 c.width = c.height = S;
 const ctx = c.getContext('2d');
 const img = ctx.createImageData(S, S);
 const data = img.data;
 const strength = 3.2;

 const at = (x, y) => h[(((y % S) + S) % S) * S + (((x % S) + S) % S)];

 for (let y = 0; y < S; y++) {
  for (let x = 0; x < S; x++) {
   const tl = at(x - 1, y - 1), t = at(x, y - 1), tr = at(x + 1, y - 1);
   const l = at(x - 1, y),                        ri = at(x + 1, y);
   const bl = at(x - 1, y + 1), b = at(x, y + 1), br = at(x + 1, y + 1);
   const dx = (tr + 2 * ri + br) - (tl + 2 * l + bl);
   const dy = (bl + 2 * b + br) - (tl + 2 * t + tr);
   let nx = -dx * strength;
   let ny = -dy * strength;
   let nz = 1.0;
   const inv = 1 / Math.hypot(nx, ny, nz);
   nx *= inv; ny *= inv; nz *= inv;
   const idx = (y * S + x) * 4;
   data[idx] = Math.round((nx * 0.5 + 0.5) * 255);
   data[idx + 1] = Math.round((ny * 0.5 + 0.5) * 255);
   data[idx + 2] = Math.round((nz * 0.5 + 0.5) * 255);
   data[idx + 3] = 255;
  }
 }
 ctx.putImageData(img, 0, 0);

 const tex = new T.CanvasTexture(c);
 tex.colorSpace = T.NoColorSpace;
 tex.wrapS = tex.wrapT = T.RepeatWrapping;
 tex.repeat.set(repeat, repeat);
 tex.anisotropy = 4;
 normalCache.set(key, tex);
 return tex;
}

// Procedural micro-variation Roughness Map: crevices between threads are rougher,
// breaking up smooth plastic highlights across curved areas!
export function getFabricRoughnessMap(grain, repeat = 6) {
 if (!grain || grain === 'none' || typeof document === 'undefined') return null;
 const key = `${grain}|${repeat}`;
 if (roughCache.has(key)) return roughCache.get(key);

 const S = 256;
 const h = buildWeaveHeightField(grain, S);
 const c = document.createElement('canvas');
 c.width = c.height = S;
 const ctx = c.getContext('2d');
 const img = ctx.createImageData(S, S);
 const data = img.data;
 const r = rng(grain.length * 71 + 19);

 for (let i = 0; i < S * S; i++) {
  // Higher height (thread crown) -> slightly lower roughness factor (~0.90),
  // deeper crevice -> higher roughness factor (~1.00) so matte cloth never glares!
  const f = clamp(0.98 - (h[i] - 0.45) * 0.16 + (r() - 0.5) * 0.05, 0.84, 1.0);
  const v = Math.round(f * 255);
  const idx = i * 4;
  data[idx] = data[idx + 1] = data[idx + 2] = v;
  data[idx + 3] = 255;
 }
 ctx.putImageData(img, 0, 0);

 const tex = new T.CanvasTexture(c);
 tex.colorSpace = T.NoColorSpace;
 tex.wrapS = tex.wrapT = T.RepeatWrapping;
 tex.repeat.set(repeat, repeat);
 tex.anisotropy = 4;
 roughCache.set(key, tex);
 return tex;
}

// Backward-compatible bump map accessor derived from the same height field
export function getFabricBumpMap(grain) {
 if (!grain || grain === 'none' || typeof document === 'undefined') return null;
 if (bumpCache.has(grain)) return bumpCache.get(grain);

 const S = 256;
 const h = buildWeaveHeightField(grain, S);
 const c = document.createElement('canvas');
 c.width = c.height = S;
 const ctx = c.getContext('2d');
 const img = ctx.createImageData(S, S);
 const data = img.data;
 for (let i = 0; i < S * S; i++) {
  const v = Math.round(clamp(h[i]) * 255);
  data[i * 4] = data[i * 4 + 1] = data[i * 4 + 2] = v;
  data[i * 4 + 3] = 255;
 }
 ctx.putImageData(img, 0, 0);

 const tex = new T.CanvasTexture(c);
 tex.wrapS = tex.wrapT = T.RepeatWrapping;
 tex.repeat.set(6, 6);
 bumpCache.set(grain, tex);
 return tex;
}

// Create a Three.js MeshPhysicalMaterial directly from a fabric ID + color/map/overrides
export function createFabricMaterial(fabricName, opts = {}) {
 const fab = getFabric(fabricName);
 const pbr = fab.pbr || {};
 const mat = new T.MeshPhysicalMaterial({
  color: opts.map ? '#ffffff' : (opts.color ?? '#ede6da'),
  roughness: opts.roughness ?? pbr.roughness ?? 0.90,
  metalness: opts.metalness ?? pbr.metalness ?? 0.0,
  specularIntensity: opts.specularIntensity ?? pbr.specularIntensity ?? 0.18,
  sheen: opts.sheen ?? pbr.sheen ?? 0.0,
  sheenRoughness: opts.sheenRoughness ?? pbr.sheenRoughness ?? 0.80,
  clearcoat: opts.clearcoat ?? pbr.clearcoat ?? 0.0,
  clearcoatRoughness: opts.clearcoatRoughness ?? pbr.clearcoatRoughness ?? 0.30,
  transparent: opts.transparent ?? pbr.transparent ?? false,
  opacity: opts.opacity ?? pbr.opacity ?? 1.0,
  alphaTest: opts.alphaTest ?? pbr.alphaTest ?? 0.0,
  depthWrite: opts.depthWrite ?? pbr.depthWrite ?? true,
  side: opts.side ?? pbr.side ?? T.DoubleSide,
  vertexColors: opts.vertexColors ?? true,
 });
 if (pbr.sheenColor || opts.sheenColor) mat.sheenColor.set(opts.sheenColor ?? pbr.sheenColor);
 if (pbr.emissive || opts.emissive) {
  mat.emissive.set(opts.emissive ?? pbr.emissive);
  mat.emissiveIntensity = opts.emissiveIntensity ?? pbr.emissiveIntensity ?? 0.15;
 }
 if (pbr.ior) mat.ior = pbr.ior;
 if (pbr.reflectivity) mat.reflectivity = pbr.reflectivity;
 if (opts.map) mat.map = opts.map;

 const grain = opts.grain ?? fab.grain;
 const repeat = opts.repeat ?? fab.repeat ?? 6;
 const normalScale = opts.normalScale ?? fab.normalScale ?? 0;
 if (grain && grain !== 'none' && !opts.noBump) {
  if (normalScale > 0) {
   const nMap = getFabricNormalMap(grain, repeat);
   if (nMap) {
    mat.normalMap = nMap;
    mat.normalScale.set(normalScale, normalScale);
   }
  }
  const rMap = getFabricRoughnessMap(grain, repeat);
  if (rMap && !(pbr.clearcoat >= 0.5)) {
   mat.roughnessMap = rMap;
  }
 }
 return mat;
}
