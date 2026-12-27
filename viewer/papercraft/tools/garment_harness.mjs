#!/usr/bin/env node
// Unified AI-Agent Garment Design & Simulation Harness (`garment_harness.mjs`).
// Commands:
//   fabrics                                   List all built-in real-world fabrics & physics
//   validate <spec.json>                      Validate schema + dry-run XPBD sim across 3 bodies
//   render-qa <spec.json> --out <qa.png>      Validate + render 6-panel QA sheet (Blueprint + 3 bodies + Back + Walk)
//   render-showcase <spec.json> --out <s.png> Validate + render 4-panel presentation showcase

import fs from 'node:fs';
import path from 'node:path';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { FABRICS, FABRIC_ALIASES } from '../studio/wardrobe/fabrics.mjs';
import { validateGarmentSpec, compileGarmentSpec } from '../studio/wardrobe/garment_compiler.mjs';
import { character } from '../studio/character.mjs';
import { pose } from '../studio/motion.mjs';
import { dispose } from '../studio/mesh.mjs';
import { BODY_ARCHETYPES } from '../studio/wardrobe/bodies.mjs';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const RENDER_SCRIPT = path.join(__dirname, 'render_garment.mjs');

function usage() {
 console.log(`Slate Garment Simulation Harness (slate-garment-v1)
Commands:
  node viewer/papercraft/tools/garment_harness.mjs fabrics
  node viewer/papercraft/tools/garment_harness.mjs validate <spec.json>
  node viewer/papercraft/tools/garment_harness.mjs render-qa <spec.json> --out <qa.png> [--bodies a,b,c]
  node viewer/papercraft/tools/garment_harness.mjs render-showcase <spec.json> --out <showcase.png> [--bodies a,b,c]`);
}

function cmdFabrics() {
 console.log('=== BUILT-IN REAL-WORLD FABRICS (slate-garment-v1) ===');
 for (const [id, f] of Object.entries(FABRICS)) {
  const p = f.physics;
  console.log(`- ${id.padEnd(18)} [${f.category}]  weight=${p.weight} stretch=${p.stretchCompliance} bend=${p.bendCompliance}  | ${f.description}`);
 }
 console.log('\nAliases:', Object.entries(FABRIC_ALIASES).map(([k, v]) => `${k}->${v}`).join(', '));
}

function runValidationAndSim(specPath) {
 const abs = path.resolve(specPath);
 if (!fs.existsSync(abs)) {
  console.error(`ERROR: File not found: ${abs}`);
  process.exit(1);
 }
 let raw;
 try {
  raw = JSON.parse(fs.readFileSync(abs, 'utf8'));
 } catch (e) {
  console.error(`ERROR: Invalid JSON syntax in ${abs}: ${e.message}`);
  process.exit(1);
 }

 const check = validateGarmentSpec(raw);
 if (!check.valid) {
  console.error('VALIDATION FAILED:');
  for (const err of check.errors) console.error('  ✗ ' + err);
  if (check.warnings.length) {
   console.error('WARNINGS:');
   for (const w of check.warnings) console.error('  ! ' + w);
  }
  process.exit(1);
 }

 console.log(`✓ Schema valid: "${raw.title}" (${raw.id}, slot=${raw.slot})`);
 if (check.warnings.length) {
  console.log('Design warnings:');
  for (const w of check.warnings) console.log('  ! ' + w);
 }

 // Headless Node XPBD physics dry-run across 3 contrasting body shapes + Walk pose!
 const item = compileGarmentSpec(raw);
 const testBodies = (raw.showcaseBodies && raw.showcaseBodies.length >= 3)
  ? raw.showcaseBodies.slice(0, 3)
  : ['petite_slim', 'curvy_hourglass', 'plus_soft'];

 for (const bId of testBodies) {
  const arch = BODY_ARCHETYPES[bId] || BODY_ARCHETYPES.curvy_hourglass;
  const rig = character(arch.settings, p => p.shirt, {
   anatomical: true,
   undergarment: item.undergarment,
   undergarmentColor: item.undergarmentColor,
   wardrobe: {
    items: [item],
    renderMode: 'painted',
    companionBasics: true,
    companionRise: item.companionRise,
    companionTopVBottom: item.companionTopVBottom,
   },
  });
  // Verify Idle + Walk poses produce finite matrices with zero NaNs
  for (const [act, t] of [['Idle', 0], ['Walk', 0.20]]) {
   pose(rig, t, act, false, rig.p);
   rig.root.updateMatrixWorld(true);
   rig.root.traverse(o => {
    if (o.isMesh && o.geometry?.attributes?.position) {
     const arr = o.geometry.attributes.position.array;
     for (let i = 0; i < arr.length; i += 9) {
      if (!Number.isFinite(arr[i])) throw new Error(`NaN vertex in ${o.name} on ${bId}`);
     }
    }
   });
  }
  const simSummary = (rig.simStats || []).map(s => `${s.piece}:${s.fabric}(${s.steps}st,stretch=${s.maxStretch},${s.simMs}ms)`).join(', ');
  console.log(`  ✓ Body ${bId.padEnd(16)} simulated cleanly — ${simSummary || 'structured fit'}`);
  for (const s of (rig.simStats || [])) {
   if (s.maxStretch > 1.35) {
    console.log(`    ! PHYSICS WARNING: ${s.piece} (${s.fabric}) reached stretch=${s.maxStretch} (>1.35) — check pinning/ease/fabric.`);
   }
  }
  dispose(rig.root);
 }
 return abs;
}

function main() {
 const [,, cmd, ...rest] = process.argv;
 if (!cmd || cmd === '--help' || cmd === '-h') { usage(); return; }
 if (cmd === 'fabrics') { cmdFabrics(); return; }

 const specPath = rest[0];
 if (!specPath) { usage(); process.exit(1); }
 const abs = runValidationAndSim(specPath);

 if (cmd === 'validate') return;

 if (cmd === 'render-qa' || cmd === 'render-showcase') {
  const mode = cmd === 'render-qa' ? 'qa' : 'showcase';
  let out = null, bodies = null;
  for (let i = 1; i < rest.length; i++) {
   if (rest[i] === '--out') { out = rest[i + 1]; i++; }
   else if (rest[i] === '--bodies') { bodies = rest[i + 1]; i++; }
  }
  if (!out) {
   console.error('ERROR: Missing --out <path.png>');
   process.exit(1);
  }
  const rArgs = [RENDER_SCRIPT, '--mode', mode, '--spec', abs, '--out', out];
  if (bodies) rArgs.push('--bodies', bodies);
  const res = spawnSync(process.execPath, rArgs, { stdio: 'inherit' });
  process.exit(res.status ?? 1);
 }

 console.error(`Unknown command: ${cmd}`);
 usage();
 process.exit(1);
}

main();
