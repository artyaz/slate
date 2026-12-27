#!/usr/bin/env node
// Headless WebGL Three.js Film-Shot Renderer for Slate (`FilmStage` + Procedural Terrain).
// Renders either a multi-frame storyboard contact sheet PNG OR individual frames from
// a local project JSON, a live `slate-app serve` server, or the built-in night cliff QA demo.
//
// Usage:
//   node viewer/papercraft/tools/render_film_shot.mjs --demo-night-cliff --out storage/terrain_qa/night_cliff_terrain_qa.png
//   node viewer/papercraft/tools/render_film_shot.mjs --project path/to/project.json --shot shot-01 --out sheet.png
//   node viewer/papercraft/tools/render_film_shot.mjs --server http://127.0.0.1:8795 --project-id proj-greenhouse --shot shot-01 --out sheet.png
//   node viewer/papercraft/tools/render_film_shot.mjs --project path/to/project.json --shot shot-01 --mode frame --frame 48 --out frame_048.png
//   node viewer/papercraft/tools/render_film_shot.mjs --project path/to/project.json --shot shot-01 --mode frames --frames 0,24,48,72 --out-dir frames/

import http from 'node:http';
import { graphicsBackend } from './webgl-backend.mjs';
import fs from 'node:fs';
import path from 'node:path';
import { spawn } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const PAPERCRAFT_ROOT = path.resolve(__dirname, '..');
const VIEWER_ROOT = path.resolve(PAPERCRAFT_ROOT, '..');
const STUDIO_ROOT = path.resolve(VIEWER_ROOT, 'slate-studio');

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
  const args = {
    mode: 'sheet',
    project: null,
    server: null,
    projectId: null,
    shot: null,
    frame: null,
    frames: null,
    out: null,
    outDir: null,
    width: null,
    height: null,
    demoNightCliff: false,
  };
  for (let i = 2; i < argv.length; i++) {
    const k = argv[i];
    const v = argv[i + 1];
    if (k === '--mode') { args.mode = v; i++; }
    else if (k === '--project') { args.project = v; i++; }
    else if (k === '--server') { args.server = v.replace(/\/+$/, ''); i++; }
    else if (k === '--project-id') { args.projectId = v; i++; }
    else if (k === '--shot') { args.shot = v; i++; }
    else if (k === '--frame') { args.frame = Number(v); i++; }
    else if (k === '--frames') { args.frames = v; i++; }
    else if (k === '--out') { args.out = v; i++; }
    else if (k === '--out-dir') { args.outDir = v; i++; }
    else if (k === '--width') { args.width = Number(v); i++; }
    else if (k === '--height') { args.height = Number(v); i++; }
    else if (k === '--demo-night-cliff') { args.demoNightCliff = true; }
  }
  if (!args.demoNightCliff && !args.project && !(args.server && args.projectId)) {
    throw new Error('Provide --project <file.json>, --server <url> --project-id <id>, or --demo-night-cliff');
  }
  if (args.mode === 'frames' && !args.outDir) {
    throw new Error('Missing --out-dir <dir> for --mode frames');
  }
  if (args.mode !== 'frames' && !args.out) {
    throw new Error('Missing --out <path.png>');
  }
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
  '.glb': 'model/gltf-binary',
};

async function loadProjectJson(args) {
  if (args.demoNightCliff) return null;
  if (args.project) {
    const raw = fs.readFileSync(path.resolve(args.project), 'utf8');
    const parsed = JSON.parse(raw);
    return parsed.project || parsed;
  }
  const resp = await fetch(`${args.server}/api/projects/${encodeURIComponent(args.projectId)}`);
  if (!resp.ok) throw new Error(`Server returned HTTP ${resp.status} for project ${args.projectId}`);
  const data = await resp.json();
  return data.project || data;
}

function serveFile(res, rootDir, relPath) {
  const cleanRel = relPath.replace(/^\/+/, '');
  const fp = path.resolve(rootDir, cleanRel);
  if (!fp.startsWith(rootDir)) {
    res.writeHead(403);
    res.end('Forbidden');
    return;
  }
  if (fs.existsSync(fp) && fs.statSync(fp).isFile()) {
    res.writeHead(200, { 'Content-Type': MIME[path.extname(fp)] || 'application/octet-stream' });
    fs.createReadStream(fp).pipe(res);
  } else {
    res.writeHead(404);
    res.end('Not found: ' + cleanRel);
  }
}

async function runChromeScreenshot(chrome, pageUrl, outPath, width, height) {
  fs.mkdirSync(path.dirname(path.resolve(outPath)), { recursive: true });
  const backend = graphicsBackend();
  const chromeArgs = [
    '--no-sandbox',
    '--disable-dev-shm-usage',
    '--disable-gpu-sandbox',
    ...backend.args,
    `--window-size=${width},${height}`,
    '--virtual-time-budget=2500',
    `--screenshot=${path.resolve(outPath)}`,
    pageUrl,
  ];
  if (chrome.endsWith('/chrome')) chromeArgs.unshift('--headless=new');

  const child = spawn(chrome, chromeArgs, { env: backend.env, stdio: ['ignore', 'pipe', 'pipe'] });
  let stderr = '';
  child.stderr.on('data', (d) => { stderr += d.toString(); });
  const code = await new Promise((resolve) => child.on('close', resolve));
  if (code !== 0 || !fs.existsSync(outPath)) {
    throw new Error(`Chromium render failed (exit ${code}):\n${stderr.slice(-1500)}`);
  }
  return fs.statSync(outPath).size;
}

async function main() {
  const args = parseArgs(process.argv);
  const chrome = findChrome();
  const projectObj = await loadProjectJson(args);
  const projectJsonBytes = projectObj ? Buffer.from(JSON.stringify(projectObj), 'utf8') : null;

  const srv = http.createServer(async (req, res) => {
    const rawUrl = req.url || '/';
    const u = rawUrl.split('?')[0];

    if (u === '/__project.json' && projectJsonBytes) {
      res.writeHead(200, { 'Content-Type': 'application/json; charset=utf-8' });
      res.end(projectJsonBytes);
      return;
    }

    // Proxy live /api/* requests (e.g. GLB models & custom textures) when --server is supplied
    if (u.startsWith('/api/') && args.server) {
      try {
        const up = await fetch(`${args.server}${rawUrl}`);
        const buf = Buffer.from(await up.arrayBuffer());
        res.writeHead(up.status, { 'Content-Type': up.headers.get('content-type') || 'application/octet-stream' });
        res.end(buf);
      } catch (err) {
        res.writeHead(502);
        res.end(String(err));
      }
      return;
    }

    if (u.startsWith('/studio-app/')) {
      serveFile(res, STUDIO_ROOT, u.slice('/studio-app/'.length));
      return;
    }
    if (u.startsWith('/papercraft/')) {
      serveFile(res, PAPERCRAFT_ROOT, u.slice('/papercraft/'.length));
      return;
    }
    serveFile(res, PAPERCRAFT_ROOT, u);
  });

  await new Promise((resolve) => srv.listen(0, '127.0.0.1', resolve));
  const { port } = srv.address();

  try {
    if (args.mode === 'frames') {
      const frameList = (args.frames || '0,24,48,72')
        .split(',')
        .map((s) => Number(s.trim()))
        .filter((n) => Number.isFinite(n));
      const width = args.width || 1280;
      const height = args.height || 720;
      fs.mkdirSync(path.resolve(args.outDir), { recursive: true });
      for (const f of frameList) {
        const q = new URLSearchParams({ mode: 'frame', frame: String(f) });
        if (args.shot) q.set('shot', args.shot);
        if (args.demoNightCliff) q.set('demo', 'night-cliff');
        const url = `http://127.0.0.1:${port}/tools/render_film_page.html?${q.toString()}`;
        const outFile = path.join(args.outDir, `frame_${String(f).padStart(4, '0')}.png`);
        const sz = await runChromeScreenshot(chrome, url, outFile, width, height);
        console.log(`Rendered ${outFile} (${width}x${height}, ${sz} bytes)`);
      }
    } else {
      const q = new URLSearchParams({ mode: args.mode });
      if (args.shot) q.set('shot', args.shot);
      if (args.frame !== null) q.set('frame', String(args.frame));
      if (args.frames) q.set('frames', args.frames);
      if (args.demoNightCliff) q.set('demo', 'night-cliff');

      const width = args.width || (args.mode === 'frame' ? 1280 : 1920);
      const height = args.height || (args.mode === 'frame' ? 720 : 1140);
      const url = `http://127.0.0.1:${port}/tools/render_film_page.html?${q.toString()}`;
      const sz = await runChromeScreenshot(chrome, url, args.out, width, height);
      console.log(`Rendered ${args.out} (${width}x${height}, ${sz} bytes)`);
    }
  } finally {
    srv.close();
  }
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
