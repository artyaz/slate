#!/usr/bin/env node
// Optimized Headless WebGL Video Renderer for Slate FilmStage shots.
// - Single-session GPU rendering on real GPUs (pipelined capture + multi-threaded VP9)
// - Round-robin multi-worker rendering with deterministic frame ordering on CPU software WebGL
// - Streams frames directly to ffmpeg (zero temp frame disk writes unless --keep-frames)
// - Supports full-fidelity final (default) and optional faster draft (--draft / --quality draft)
//
// Usage:
//   node viewer/papercraft/tools/render_film_video.mjs \
//     --project storage/scenes/night_cliff_chase_neon/project.json \
//     --assets-dir storage/scenes/night_cliff_chase_neon/assets \
//     --out /tmp/night_cliff_chase.webm \
//     [--width 1280] [--height 720] [--fps 24] [--start 0] [--end 191] [--step 1] \
//     [--quality final|draft] [--workers auto|N] [--keep-frames] [--profile]

import http from 'node:http';
import fs from 'node:fs';
import path from 'node:path';
import { spawn } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import {
  createOrderedFilmEncoder,
  parseVideoArgs,
  partitionFrames,
  planRenderStrategy,
  renderRange,
} from './video-render-pipeline.mjs';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const PAPERCRAFT_ROOT = path.resolve(__dirname, '..');
const VIEWER_ROOT = path.resolve(PAPERCRAFT_ROOT, '..');
const STUDIO_ROOT = path.resolve(VIEWER_ROOT, 'slate-studio');

function findChrome() {
  const candidates = [
    process.env.CHROME_BIN,
    '/var/lib/t3-server/.cache/ms-playwright/chromium_headless_shell-1248/chrome-headless-shell-linux-arm64/chrome-headless-shell',
    '/var/lib/t3-server/.cache/ms-playwright/chromium_headless_shell-1248/chrome-headless-shell-linux64/chrome-headless-shell',
    '/var/lib/t3-server/.cache/ms-playwright/chromium-1248/chrome-linux-arm64/chrome',
    '/var/lib/t3-server/.cache/ms-playwright/chromium-1248/chrome-linux64/chrome',
    '/usr/bin/chromium',
    '/usr/bin/google-chrome',
  ].filter(Boolean);
  for (const c of candidates) {
    if (fs.existsSync(c)) return c;
  }
  throw new Error('No headless Chromium binary found.');
}

function findFfmpeg() {
  const candidates = [
    process.env.FFMPEG_BIN,
    '/var/lib/t3-server/.cache/ms-playwright/ffmpeg-1013/ffmpeg-linux',
    '/usr/bin/ffmpeg',
    '/usr/local/bin/ffmpeg',
  ].filter(Boolean);
  for (const c of candidates) {
    if (fs.existsSync(c)) return c;
  }
  throw new Error('No ffmpeg binary found.');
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

function serveFile(res, rootDir, relPath) {
  const cleanRel = relPath.replace(/^\/+/, '');
  const fp = path.resolve(rootDir, cleanRel);
  if (!fp.startsWith(rootDir + path.sep)) {
    res.writeHead(403);
    res.end('Forbidden');
    return;
  }
  if (fs.existsSync(fp) && fs.statSync(fp).isFile()) {
    res.writeHead(200, {
      'Content-Type': MIME[path.extname(fp)] || 'application/octet-stream',
      'Cache-Control': 'public, max-age=60',
    });
    fs.createReadStream(fp).pipe(res);
  } else {
    res.writeHead(404);
    res.end('Not found: ' + cleanRel);
  }
}

function buildLocalGlbMap(assetsDir) {
  const map = new Map();
  if (!assetsDir) return map;
  const manifestPath = path.join(path.resolve(assetsDir), 'prop_and_set_manifest.json');
  if (fs.existsSync(manifestPath)) {
    const manifest = JSON.parse(fs.readFileSync(manifestPath, 'utf8'));
    for (const pl of manifest.prop_placements || []) {
      const fp = path.join(path.resolve(assetsDir), pl.asset_glb);
      if (fs.existsSync(fp)) map.set(pl.object_id, fp);
    }
  }
  return map;
}

async function readBody(req) {
  const chunks = [];
  for await (const chunk of req) chunks.push(chunk);
  return Buffer.concat(chunks);
}

async function main() {
  const args = parseVideoArgs(process.argv);
  const chrome = findChrome();
  const ffmpeg = findFfmpeg();

  let projectObj;
  if (args.project) {
    const parsed = JSON.parse(fs.readFileSync(path.resolve(args.project), 'utf8'));
    projectObj = parsed.project || parsed;
  } else {
    const r = await fetch(`${args.server}/api/projects/${encodeURIComponent(args.projectId)}`);
    if (!r.ok) throw new Error(`HTTP ${r.status} fetching project`);
    const parsed = await r.json();
    projectObj = parsed.project || parsed;
  }
  const projectBytes = Buffer.from(JSON.stringify(projectObj), 'utf8');
  const glbMap = buildLocalGlbMap(args.assetsDir);
  // Preload local GLBs once into memory so multiple workers never contend on disk I/O.
  const glbCache = new Map();
  const remoteGlbPromises = new Map();
  for (const [objId, fp] of glbMap.entries()) {
    glbCache.set(objId, fs.readFileSync(fp));
  }

  const range = renderRange(projectObj, args);
  const strategy = planRenderStrategy({
    backendRequest: args.backend,
    quality: args.quality,
    count: range.count,
    width: args.width,
    height: args.height,
    requestedWorkers: args.workers,
    draftScale: args.draftScale,
    jpegQuality: args.jpegQuality,
  });
  const shards = partitionFrames(args.start, range.last, args.step, strategy.workers);

  if (strategy.workerEnv.MESA_SHADER_CACHE_DIR) {
    try {
      fs.mkdirSync(strategy.workerEnv.MESA_SHADER_CACHE_DIR, { recursive: true });
    } catch {
      // Ignore non-writable cache path; Mesa will fall back cleanly.
    }
  }

  let encoder;
  let timer;
  let frameCount = 0;
  let settled = false;
  let resolveDone;
  let rejectDone;
  const donePromise = new Promise((res, rej) => {
    resolveDone = (val) => { if (!settled) { settled = true; res(val); } };
    rejectDone = (err) => { if (!settled) { settled = true; rej(err); } };
  });

  // Completion of the last browser does not guarantee the encoder will exit.
  let abortEncoding;
  const failRender = err => {
    if (abortEncoding) abortEncoding(err);
    else rejectDone(err);
  };
  const heartbeat = () => {
    clearTimeout(timer);
    timer = setTimeout(() => {
      failRender(new Error(`No render progress for ${(args.timeoutMs / 1000).toFixed(1)}s`));
    }, args.timeoutMs);
  };

  const workerResults = new Map();

  const srv = http.createServer(async (req, res) => {
    const rawUrl = req.url || '/';
    const u = rawUrl.split('?')[0];

    if (u === '/__project.json') {
      res.writeHead(200, { 'Content-Type': 'application/json; charset=utf-8' });
      res.end(projectBytes);
      return;
    }

    if (u.startsWith('/__frame/') && req.method === 'POST') {
      try {
        const body = await readBody(req);
        const frameNum = Number(u.slice('/__frame/'.length));
        await encoder.write(frameNum, body);
        heartbeat();
        frameCount++;
        if (frameCount === 1 || frameCount % 24 === 0 || frameCount === range.count) {
          console.log(`Captured frame ${frameCount}/${range.count} (${body.length} bytes)...`);
        }
        res.writeHead(200, { 'Content-Type': 'text/plain' });
        res.end('ok');
      } catch (e) {
        rejectDone(e);
        res.writeHead(500);
        res.end(String(e));
      }
      return;
    }

    if (u === '/__done' && req.method === 'POST') {
      const body = await readBody(req);
      res.writeHead(200, { 'Content-Type': 'text/plain' });
      res.end('ok');
      try {
        const info = JSON.parse(body.toString('utf8'));
        if (info.status !== 'ok') {
          rejectDone(new Error(info.message || `Worker ${info.workerId ?? '?'} render error`));
          return;
        }
        const wid = Number(info.workerId ?? 0);
        workerResults.set(wid, info);
        heartbeat();
        if (workerResults.size >= shards.length) {
          resolveDone(Array.from(workerResults.values()).sort((a, b) => (a.workerId ?? 0) - (b.workerId ?? 0)));
        }
      } catch (e) {
        rejectDone(e);
      }
      return;
    }

    if (u.startsWith('/api/')) {
      const m = u.match(/^\/api\/projects\/[^/]+\/objects\/([^/]+)\/model\.glb$/);
      if (m) {
        const objId = decodeURIComponent(m[1]);
        const cached = glbCache.get(objId);
        if (cached) {
          res.writeHead(200, { 'Content-Type': 'model/gltf-binary', 'Cache-Control': 'public, max-age=60' });
          res.end(cached);
          return;
        }
      }
      if (args.server) {
        try {
          let pending = remoteGlbPromises.get(rawUrl);
          if (!pending) {
            pending = fetch(`${args.server}${rawUrl}`).then(async (up) => ({
              status: up.status,
              contentType: up.headers.get('content-type') || 'application/octet-stream',
              buf: Buffer.from(await up.arrayBuffer()),
            }));
            remoteGlbPromises.set(rawUrl, pending);
          }
          const { status, contentType, buf } = await pending;
          if (status >= 400) remoteGlbPromises.delete(rawUrl);
          res.writeHead(status, { 'Content-Type': contentType, 'Cache-Control': 'public, max-age=60' });
          res.end(buf);
        } catch (err) {
          remoteGlbPromises.delete(rawUrl);
          res.writeHead(502);
          res.end(String(err));
        }
        return;
      }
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

  console.log(
    `WebGL backend: ${strategy.backend.mode} | quality: ${strategy.quality} | ` +
    `workers: ${shards.length} | render: ${strategy.renderWidth}x${strategy.renderHeight}` +
    (strategy.scaleFilter ? ` -> ${args.width}x${args.height}` : '') +
    ` | frames: ${range.count} (${args.start}..${range.last} step ${args.step} @ ${range.fps} fps)`
  );

  const t0 = Date.now();
  encoder = createOrderedFilmEncoder(ffmpeg, args, range, strategy, failRender);
  const onSignal = (sig) => failRender(new Error(`Interrupted by ${sig}`));
  process.once('SIGINT', onSignal);
  process.once('SIGTERM', onSignal);
  heartbeat();

  const children = [];
  for (const shard of shards) {
    const q = new URLSearchParams({
      worker: String(shard.id),
      start: String(shard.start),
      end: String(shard.end),
      step: String(shard.step),
      w: String(strategy.renderWidth),
      h: String(strategy.renderHeight),
      aa: strategy.antialias ? '1' : '0',
      pdb: strategy.preserveDrawingBuffer ? '1' : '0',
      shadow: strategy.shadowMode,
      jq: String(strategy.jpegQuality),
      inflight: String(strategy.maxInFlight),
      occ: args.occlusionCheck ? '1' : '0',
    });
    if (args.shot) q.set('shot', args.shot);
    const pageUrl = `http://127.0.0.1:${port}/tools/render_film_video_page.html?${q.toString()}`;

    const chromeArgs = [
      '--no-sandbox',
      '--disable-dev-shm-usage',
      '--disable-gpu-sandbox',
      ...strategy.chromeArgs,
      `--window-size=${strategy.renderWidth},${strategy.renderHeight}`,
      '--remote-debugging-port=0',
      pageUrl,
    ];
    if (chrome.endsWith('/chrome')) chromeArgs.unshift('--headless=new');

    const child = spawn(chrome, chromeArgs, {
      env: strategy.workerEnv,
      stdio: ['ignore', 'pipe', 'pipe'],
    });
    let stderr = '';
    child.on('error', rejectDone);
    child.stderr.on('data', (d) => { stderr = (stderr + d).slice(-2000); });
    child.on('exit', (code, signal) => {
      if (!workerResults.has(shard.id)) {
        rejectDone(new Error(`Chrome worker ${shard.id} exited before capture completed (${code ?? signal}): ${stderr}`));
      }
    });
    children.push(child);
  }

  let finishedOk = false;
  try {
    const infos = await donePromise;
    const blocked = infos
      .flatMap((info) => info.blocked || [])
      .sort((a, b) => a.frame - b.frame || String(a.actor).localeCompare(String(b.actor)));
    if (blocked.length) {
      console.warn('Check possible prop occlusion:', JSON.stringify(blocked));
    }
    for (const child of children) {
      if (child.exitCode === null && !child.signalCode) child.kill('SIGTERM');
    }
    const elapsed = () => ((Date.now() - t0) / 1000).toFixed(2);
    console.log(`Captured ${frameCount} frames in ${elapsed()} seconds`);
    const aborted = new Promise((_, reject) => { abortEncoding = reject; });
    await Promise.race([encoder.finish(), aborted]);
    finishedOk = true;
    console.log(`Encoded ${args.out} ${args.width}x${args.height} ${range.fps} fps in ${elapsed()} seconds total`);
    if (args.profile) {
      console.log('Profile:', JSON.stringify({
        backend: strategy.backend.mode,
        quality: strategy.quality,
        workers: shards.length,
        renderer: infos[0]?.unmaskedRenderer || infos[0]?.renderer || null,
        antialias: infos[0]?.antialias ?? strategy.antialias,
        totalSeconds: Number(elapsed()),
        effectiveFps: +(range.count / ((Date.now() - t0) / 1000)).toFixed(2),
        perWorker: infos.map((info) => ({ workerId: info.workerId, renderedCount: info.renderedCount, ...info.timings })),
      }, null, 2));
    }
  } finally {
    process.off('SIGINT', onSignal);
    process.off('SIGTERM', onSignal);
    clearTimeout(timer);
    for (const child of children) {
      if (child.exitCode === null && !child.signalCode) child.kill('SIGKILL');
    }
    if (!finishedOk) encoder.dispose();
    srv.close();
    srv.closeAllConnections();
  }
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
