// Wardrobe Registry & Companion Styling Helpers.
// Allows any character to equip modular Base-Cloth + Painted-Skin garments
// while pairing solo showcase pieces with clean, unobtrusive companion basics.

import { buildZoneMaterial, createMaterial } from './materials.mjs';
import * as fit from './fit.mjs';

const ITEMS = new Map();

export function registerWardrobeItem(item) {
 if (!item || !item.id || typeof item.build !== 'function') {
  throw new Error('Invalid wardrobe item registration');
 }
 ITEMS.set(item.id, item);
 return item;
}

export function getWardrobeItem(id) {
 return ITEMS.get(id) || null;
}

export function listWardrobeItems() {
 return Array.from(ITEMS.values());
}

// Companion minimalist bottoms / top so solo garment showcases look like real outfits
// without visually competing with the featured garment!
export function buildCompanionBasics(ctx, slotsOccupied, opts = {}) {
 const { renderMode = 'painted' } = opts;
 const isBase = renderMode === 'base' || renderMode === 'blueprint';
 const hasTop = slotsOccupied.has('top') || slotsOccupied.has('dress');
 const hasBottom = slotsOccupied.has('bottom') || slotsOccupied.has('dress');

 // Minimalist clean charcoal/slate companion trousers when showcasing a Top/Outerwear piece
 if (hasTop && !hasBottom) {
  const mat = createMaterial('cotton_twill', {
   color: isBase ? '#b8b2aa' : '#2d3340',
   vertexColors: true,
  });
  fit.buildTrousers(ctx, {
   name: 'CompanionPants',
   material: mat,
   rise: opts.companionRise || 'mid',
   lengthFrac: 0.95,
   ease: 0.022,
   baggy: 0.24,
   waistbandHeight: 0.055,
  });
 }

 // Minimalist clean fitted rib tank when showcasing Bottoms (pants / skirt)
 if (hasBottom && !hasTop) {
  const mat = createMaterial('cotton_jersey', {
   color: isBase ? '#d6cfc4' : '#f2ede4',
   vertexColors: true,
  });
  fit.buildTorsoShell(ctx, {
   name: 'CompanionTank',
   material: mat,
   cols: 56,
   rows: 28,
   vBottom: opts.companionTopVBottom ?? 0.34,
   vTop: u => {
    const a = 2 * Math.PI * (u - 0.5);
    const front = Math.max(0, Math.cos(a));
    const back = Math.max(0, -Math.cos(a));
    return 0.875 - 0.115 * (front ** 1.7) - 0.085 * (back ** 1.8) - 0.045 * (Math.abs(Math.sin(a)) ** 3);
   },
   ease: 0.024,
   mode: 'cling',
   bustBridge: 0.56,
   waistBridge: 0.16,
   thickness: 0.006,
  });
 }
}

// Equip an array of wardrobe items (or item objects directly) onto an anatomical character rig!
export function equipWardrobe(rig, kit, body, wardrobeSpec) {
 const {
  items = [],              // array of item objects OR registered item IDs
  renderMode = 'painted',  // 'base' | 'blueprint' | 'painted'
  paintOverrides = {},     // optional map { [itemId]: { colors, materials, text, stripes } }
  companionBasics = true,
  companionRise = 'mid',
  companionTopVBottom = 0.34,
 } = wardrobeSpec || {};

 const resolved = items
  .map(it => (typeof it === 'string' ? getWardrobeItem(it) : it))
  .filter(Boolean);

 const slotsOccupied = new Set(resolved.map(it => it.slot || 'top'));
 const baseCtx = { rig, kit, body, fit, renderMode };

 // Build companion neutral basics FIRST so featured garments layer cleanly over waistbands/hems
 if (companionBasics && resolved.length > 0) {
  buildCompanionBasics(baseCtx, slotsOccupied, { renderMode, companionRise, companionTopVBottom });
 }

 const equipped = [];
 for (const item of resolved) {
  const override = paintOverrides[item.id] || null;
  const itemCtx = {
   rig,
   kit,
   body,
   fit,
   item,
   renderMode,
   paintOverride: override,
   createMaterial,
   zoneMaterial: (zoneName, opts = {}) =>
    buildZoneMaterial(item, zoneName, {
     renderMode,
     paintOverride: override,
     stretch: body.torsoPoint(0.5, body.v.bust).stretch,
     ...opts,
    }),
  };
  const built = item.build(itemCtx);
  equipped.push({ item, built });
 }

 rig.wardrobe = equipped;
 return equipped;
}
