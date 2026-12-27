#!/usr/bin/env node
// Headless WebGL Hair Showcase Renderer for Slate Papercraft Studio.
// Usage:
//   node viewer/papercraft/tools/render_hair_showcase.mjs --view front --out storage/hair_showcase/hair_types_front.png
//   node viewer/papercraft/tools/render_hair_showcase.mjs --view back  --out storage/hair_showcase/hair_types_back.png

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
 const args = { view: 'front', out: null, width: 1920, height: 1380 };
 for (let i = 2; i < argv.length; i++) {
  const k = argv[i], v = argv[i + 1];
  if (k === '--view') { args.view = v; i++; }
  else if (k === '--out') { args.out = v; i++; }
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
};

async function main() {
 const args = parseArgs(process.argv);
 const chrome = findChrome();
 fs.mkdirSync(path.dirname(path.resolve(args.out)), { recursive: true });

 const srv = http.createServer((req, res) => {
  const u = (req.url || '/').split('?')[0];
  const rel = u.replace(/^\/+/, '');
  const fp = path.resolve(PAPERCRAFT_ROOT, rel);
  if (!fp.startsWith(PAPERCRAFT_ROOT)) { res.writeHead(403); res.end('Forbidden'); return; }
  if (fs.existsSync(fp) && fs.statSync(fp).isFile()) {
   res.writeHead(200, { 'Content-Type': MIME[path.extname(fp)] || 'application/octet-stream' });
   fs.createReadStream(fp).pipe(res);
  } else {
   res.writeHead(404); res.end('Not found: ' + rel);
  }
 });

 await new Promise(resolve => srv.listen(0, '127.0.0.1', resolve));
 const { port } = srv.address();

 const pageUrl = `http://127.0.0.1:${port}/tools/render_hair_page.html?view=${encodeURIComponent(args.view)}`;
 const chromeArgs = [
  '--no-sandbox',
  '--disable-dev-shm-usage',
  '--disable-gpu-sandbox',
  '--use-gl=angle',
  '--use-angle=swiftshader-webgl',
  '--enable-webgl',
  '--enable-unsafe-swiftshader',
  `--window-size=${args.width},${args.height}`,
  '--virtual-time-budget=4000',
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
 console.log(`Rendered ${args.out} (${args.width}x${args.height}, ${size} bytes)`);
}

main().catch(err => {
 console.error(err);
 process.exit(1);
});
