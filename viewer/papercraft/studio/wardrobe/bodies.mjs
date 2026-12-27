// Six curated, expressive character & body-shape archetypes for testing and showcasing
// flexible, body-adaptive clothing across diverse silhouettes, heights, and builds.

import { defaults } from '../design.mjs';

function makePreset(id, label, shortTag, description, patch) {
 return {
  id,
  label,
  shortTag,
  description,
  settings: { ...defaults, ...patch },
 };
}

export const BODY_ARCHETYPES = {
 // 1. Curvy Hourglass — defined bust, cinched waist, full curved hips & thighs
 curvy_hourglass: makePreset(
  'curvy_hourglass',
  'Curvy Hourglass',
  'Curvy Hourglass',
  'Defined sculpted bust, cinched narrow waist, full curved hips & thighs, warm brown skin, wavy dark hair',
  {
   height: 52, head: 42, build: 54, shoulders: 46, legs: 54, calf: 52, arms: 50,
   chest: 84, bustShape: 92, waist: 16, hips: 88, belly: 26, thighs: 78, shoulderSlope: 36,
   skin: '#a86240', blush: 48, freckles: 15,
   iris: '#3d241b', eyeSize: 58, lash: 64, arch: 66, smile: 76, lip: 62,
   hair: '#201a24', length: 42, volume: 64, curl: 58, waves: 56, bangs: 35, shine: 62,
   shoe: '#fff4d8', accent: '#fa674b', sole: '#fff1d2', high: 25,
  }
 ),

 // 2. Petite Slim — compact stature, delicate narrow frame, flat/small chest, slim straight hips
 petite_slim: makePreset(
  'petite_slim',
  'Petite Slim',
  'Petite Slim',
  'Compact stature, narrow sloped shoulders, slim straight frame & slender limbs, fair skin, choppy bob',
  {
   height: 28, head: 50, build: 18, shoulders: 26, legs: 44, calf: 24, arms: 42,
   chest: 22, bustShape: 76, waist: 28, hips: 26, belly: 8, thighs: 22, shoulderSlope: 26,
   skin: '#f4bd91', blush: 62, freckles: 52,
   iris: '#422631', eyeSize: 60, lash: 56, arch: 62, smile: 80, lip: 46,
   hair: '#ae5031', length: 38, volume: 60, curl: 36, bangs: 64, rough: 58, shine: 58,
   shoe: '#273855', accent: '#f699b0', sole: '#fff4d8', high: 48,
  }
 ),

 // 3. Broad Athletic / Masculine — tall, squared broad shoulders, fuller muscular chest & arms, narrow straight hips
 broad_athletic: makePreset(
  'broad_athletic',
  'Broad Athletic',
  'Broad Athletic',
  'Tall muscular build, wide squared shoulders, broad pectoral chest, narrower straight hips, deep warm skin',
  {
   height: 76, head: 38, build: 62, shoulders: 88, legs: 58, calf: 64, arms: 64,
   chest: 66, bustShape: 6, waist: 56, hips: 30, belly: 14, thighs: 64, shoulderSlope: 88,
   skin: '#81452f', blush: 24, freckles: 10,
   iris: '#201a24', eyeSize: 48, lash: 22, brow: 66, arch: 44, browTilt: 44, jaw: 70, smile: 64, lip: 52,
   hair: '#201a24', length: 16, volume: 68, curl: 82, waves: 78, bangs: 24, rough: 72,
   shoe: '#fff4d8', accent: '#329b91', sole: '#fff4d8', high: 64,
  }
 ),

 // 4. Plus-Size Full-Figured — soft full rounded torso, plush bust, warm rounded belly, generous hips & thighs
 plus_soft: makePreset(
  'plus_soft',
  'Plus-Size Curvy',
  'Plus-Size Curvy',
  'Full-figured cozy silhouette, generous bust, soft rounded belly, plush hips & thighs, medium-tan olive skin',
  {
   height: 56, head: 39, build: 86, shoulders: 62, legs: 50, calf: 78, arms: 54,
   chest: 88, bustShape: 84, waist: 82, hips: 92, belly: 84, thighs: 92, shoulderSlope: 44,
   skin: '#e79b6a', blush: 54, freckles: 32,
   iris: '#693d2d', eyeSize: 56, lash: 58, arch: 60, smile: 84, lip: 58, width: 64, jaw: 68,
   hair: '#422631', length: 40, volume: 70, curl: 68, waves: 62, bangs: 48, shine: 56,
   shoe: '#fff4d8', accent: '#a489e7', sole: '#ffe7bf', high: 36,
  }
 ),

 // 5. Tall Lanky / Lean — tallest stature, long limbs, narrow waist & ribcage, flat lean chest, straight hips
 tall_lanky: makePreset(
  'tall_lanky',
  'Tall Lanky',
  'Tall Lanky',
  'Tall slender build, long legs & arms, narrow ribcage & waist, flat chest, straight hips, golden-beige skin',
  {
   height: 82, head: 36, build: 24, shoulders: 44, legs: 72, calf: 28, arms: 70,
   chest: 18, bustShape: 12, waist: 34, hips: 24, belly: 8, thighs: 24, shoulderSlope: 58,
   skin: '#cd8052', blush: 30, freckles: 24,
   iris: '#553325', eyeSize: 50, lash: 30, brow: 54, arch: 50, jaw: 48, smile: 68, lip: 48,
   hair: '#201a24', length: 28, volume: 64, curl: 70, waves: 64, bangs: 42, rough: 70,
   shoe: '#352539', accent: '#ffb937', sole: '#fff4d8', high: 58,
  }
 ),

 // 6. Neutral Studio Mannequin (for Base Cloth + Blueprint panel — clean balanced mid-frame)
 studio_neutral: makePreset(
  'studio_neutral',
  'Base Cloth Blueprint',
  'Base Cloth',
  'Balanced neutral proportions for cleanly inspecting unpainted base cloth tailoring & anchor zones',
  {
   height: 54, head: 42, build: 44, shoulders: 48, legs: 52, calf: 42, arms: 50,
   chest: 52, bustShape: 62, waist: 40, hips: 56, belly: 18, thighs: 48, shoulderSlope: 48,
   skin: '#e4b89c', blush: 22, freckles: 0,
   iris: '#4a3d4f', eyeSize: 52, lash: 34, arch: 54, smile: 60, lip: 40,
   hair: '#5e5363', length: 24, volume: 50, curl: 30, bangs: 42, rough: 35, shine: 42,
   shoe: '#e8e2d8', accent: '#9e95a3', sole: '#f5f1ea', high: 20,
  }
 ),
};

export const ARCHETYPE_ORDER = [
 'petite_slim',
 'curvy_hourglass',
 'broad_athletic',
 'plus_soft',
 'tall_lanky',
 'studio_neutral',
];
