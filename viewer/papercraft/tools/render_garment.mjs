#!/usr/bin/env node
// Fast headless WebGL renderer for Slate Papercraft Base Bodies & Wardrobe Items (.mjs OR .json!).
// Usage:
//   node viewer/papercraft/tools/render_garment.mjs --mode bodies --out /abs/path/bodies.png
//   node viewer/papercraft/tools/render_garment.mjs --mode qa --spec /abs/path/garment.json --out /abs/path/qa.png
//   node viewer/papercraft/tools/render_garment.mjs --mode showcase --spec /abs/path/garment.json --out /abs/path/showcase.png
//   node viewer/papercraft/tools/render_garment.mjs --mode showcase --item wardrobe/items/foo.mjs --out /abs/path/showcase.png

import http from 'node:http';
import fs from 'node:fs';
import path from 'node:path';
import { spawn } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const PAPERCRAFT_ROOT = path.resolve(__dirname, '..');

function findChrome() {
 const candidates = [
  process.env.CHROME_BIN,
  '/var/lib/t3-server/.cache/ms-playwright/chromium_headless_shell-1248/chrome-headless-shell-linux-arm64/chrome-headless-shell',
  '/var/lib/t3-server/.cache/ms-playwright/chromium-1248/chrome-linux-arm64/chrome',
  '/usr/bin/chromium',
  '/usr/bin/google-chrome',
 ].filter(Boolean);
 for (const c of candidates) {
  if (fs.existsSync(c)) return c;
 }
 throw new Error('No headless Chromium binary found.');
}

function parseArgs(argv) {
 const args = { mode: 'showcase', out: null, item: null, spec: null, bodies: null, width: null, height: null };
 for (let i = 2; i < argv.length; i++) {
  const k = argv[i];
  const v = argv[i + 1];
  if (k === '--mode') { args.mode = v; i++; }
  else if (k === '--out') { args.out = v; i++; }
  else if (k === '--item') { args.item = v; i++; }
  else if (k === '--spec') { args.spec = v; i++; }
  else if (k === '--bodies') { args.bodies = v; i++; }
  else if (k === '--width') { args.width = Number(v); i++; }
  else if (k === '--height') { args.height = Number(v); i++; }
 }
 if (!args.out) throw new Error('Missing --out <path.png>');
 return args;
}

const MIME = {
 '.html': 'text/html; charset=utf-8',
 '.mjs': 'application/javascript; charset=utf-8',
 '.js': 'application/javascript; charset=utf-8',
 '.css': 'text/css; charset=utf-8',
 '.json': 'application/json; charset=utf-8',
 '.png': 'image/png',
 '.jpg': 'image/jpeg',
 '.svg': 'image/svg+xml',
};

async function main() {
 const args = parseArgs(process.argv);
 const chrome = findChrome();
 fs.mkdirSync(path.dirname(path.resolve(args.out)), { recursive: true });

 // Support passing any .json spec path via --spec (or via --item if ending with .json)
 let specPath = args.spec;
 if (!specPath && args.item && args.item.endsWith('.json')) {
  specPath = args.item;
  args.item = null;
 }
 if (specPath) {
  specPath = path.resolve(specPath);
  if (!fs.existsSync(specPath)) throw new Error('Spec JSON not found: ' + specPath);
 }

 const srv = http.createServer((req, res) => {
  const u = (req.url || '/').split('?')[0];
  if (u === '/__spec.json' && specPath) {
   res.writeHead(200, { 'Content-Type': 'application/json; charset=utf-8' });
   fs.createReadStream(specPath).pipe(res);
   return;
  }
  const rel = u.replace(/^\/+/, '');
  const fp = path.resolve(PAPERCRAFT_ROOT, rel);
  if (!fp.startsWith(PAPERCRAFT_ROOT)) {
   res.writeHead(403); res.end('Forbidden'); return;
  }
  if (fs.existsSync(fp) && fs.statSync(fp).isFile()) {
   res.writeHead(200, { 'Content-Type': MIME[path.extname(fp)] || 'application/octet-stream' });
   fs.createReadStream(fp).pipe(res);
  } else {
   res.writeHead(404); res.end('Not found: ' + rel);
  }
 });

 await new Promise(resolve => srv.listen(0, '127.0.0.1', resolve));
 const { port } = srv.address();

 const q = new URLSearchParams();
 q.set('mode', args.mode);
 if (specPath) {
  q.set('spec', '/__spec.json');
 } else if (args.item) {
  let itemUrl = args.item;
  if (path.isAbsolute(itemUrl)) {
   itemUrl = '/' + path.relative(PAPERCRAFT_ROOT, itemUrl).replace(/\\/g, '/');
  } else if (!itemUrl.startsWith('/') && !itemUrl.startsWith('.')) {
   itemUrl = itemUrl.startsWith('studio/') ? '/' + itemUrl : '/studio/' + itemUrl;
  }
  q.set('item', itemUrl);
 }
 if (args.bodies) q.set('bodies', args.bodies);

 const defaultDims = args.mode === 'qa'
  ? [1560, 1180]
  : (args.mode === 'bodies' ? [1860, 620] : [1840, 740]);
 const width = args.width || defaultDims[0];
 const height = args.height || defaultDims[1];

 const pageUrl = `http://127.0.0.1:${port}/tools/render_page.html?${q.toString()}`;
 const chromeArgs = [
  '--no-sandbox',
  '--disable-dev-shm-usage',
  '--disable-gpu-sandbox',
  '--use-gl=angle',
  '--use-angle=swiftshader-webgl',
  '--enable-webgl',
  '--enable-unsafe-swiftshader',
  `--window-size=${width},${height}`,
  '--virtual-time-budget=500',
  `--screenshot=${path.resolve(args.out)}`,
  pageUrl,
 ];
 if (chrome.endsWith('/chrome')) chromeArgs.unshift('--headless=new');

 const child = spawn(chrome, chromeArgs, { stdio: ['ignore', 'pipe', 'pipe'] });
 let stderr = '';
 child.stderr.on('data', d => { stderr += d.toString(); });

 const code = await new Promise(resolve => child.on('close', resolve));
 srv.close();

 if (code !== 0 || !fs.existsSync(args.out)) {
  console.error('Render failed! Exit:', code);
  console.error(stderr.slice(-1500));
  process.exit(1);
 }
 const size = fs.statSync(args.out).size;
 console.log(`Rendered ${args.out} (${width}x${height}, ${size} bytes)`);
}

main().catch(err => {
 console.error(err);
 process.exit(1);
});
