// Modular video render planning, round-robin worker sharding, and ordered
// streaming VP9 encoder for render_film_video.mjs.
import { spawn } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { renderRange } from './film-encoder.mjs';
import { graphicsBackend } from './webgl-backend.mjs';

export { renderRange };

const VALID_QUALITIES = new Set(['final', 'draft']);
const VALID_BACKENDS = new Set(['auto', 'native', 'mesa', 'swiftshader']);

export function parseVideoArgs(argv, env = process.env) {
  const args = {
    project: null,
    assetsDir: null,
    server: null,
    projectId: null,
    shot: null,
    out: null,
    width: 1280,
    height: 720,
    fps: null,
    start: 0,
    end: null,
    step: 1,
    keepFrames: false,
    quality: 'final',
    workers: 'auto',
    backend: env.SLATE_WEBGL || 'auto',
    timeoutMs: 120000,
    jpegQuality: null,
    draftScale: 0.75,
    occlusionCheck: true,
    profile: false,
  };

  const requireValue = (flag, idx) => {
    if (idx + 1 >= argv.length) throw new Error(`Missing value for ${flag}`);
    return argv[idx + 1];
  };

  for (let i = 2; i < argv.length; i++) {
    const k = argv[i];
    if (k === '--project') { args.project = requireValue(k, i); i++; }
    else if (k === '--assets-dir') { args.assetsDir = requireValue(k, i); i++; }
    else if (k === '--server') { args.server = requireValue(k, i).replace(/\/+$/, ''); i++; }
    else if (k === '--project-id') { args.projectId = requireValue(k, i); i++; }
    else if (k === '--shot') { args.shot = requireValue(k, i); i++; }
    else if (k === '--out') { args.out = requireValue(k, i); i++; }
    else if (k === '--width') { args.width = Number(requireValue(k, i)); i++; }
    else if (k === '--height') { args.height = Number(requireValue(k, i)); i++; }
    else if (k === '--fps') { args.fps = Number(requireValue(k, i)); i++; }
    else if (k === '--start') { args.start = Number(requireValue(k, i)); i++; }
    else if (k === '--end') { args.end = Number(requireValue(k, i)); i++; }
    else if (k === '--step') { args.step = Number(requireValue(k, i)); i++; }
    else if (k === '--keep-frames') { args.keepFrames = true; }
    else if (k === '--draft') { args.quality = 'draft'; }
    else if (k === '--quality') { args.quality = requireValue(k, i).toLowerCase(); i++; }
    else if (k === '--workers') {
      const raw = requireValue(k, i);
      args.workers = raw === 'auto' ? 'auto' : Number(raw);
      i++;
    }
    else if (k === '--backend') { args.backend = requireValue(k, i).toLowerCase(); i++; }
    else if (k === '--timeout') { args.timeoutMs = Number(requireValue(k, i)); i++; }
    else if (k === '--jpeg-quality') { args.jpegQuality = Number(requireValue(k, i)); i++; }
    else if (k === '--draft-scale') { args.draftScale = Number(requireValue(k, i)); i++; }
    else if (k === '--no-occlusion-check') { args.occlusionCheck = false; }
    else if (k === '--profile') { args.profile = true; }
    else {
      throw new Error(`Unknown argument: ${k}`);
    }
  }

  if (!args.out) throw new Error('Missing --out <path.webm>');
  if (!args.project && !(args.server && args.projectId)) {
    throw new Error('Provide --project <file.json> or --server <url> --project-id <id>');
  }
  if (!VALID_QUALITIES.has(args.quality)) {
    throw new Error(`Invalid --quality "${args.quality}" (expected "final" or "draft")`);
  }
  if (!VALID_BACKENDS.has(args.backend)) {
    throw new Error(`Invalid --backend "${args.backend}" (expected auto, native, mesa, or swiftshader)`);
  }
  if (args.workers !== 'auto' && (!Number.isSafeInteger(args.workers) || args.workers < 1)) {
    throw new Error(`Invalid --workers "${args.workers}" (expected "auto" or positive integer)`);
  }
  if (!Number.isFinite(args.timeoutMs) || args.timeoutMs <= 0) {
    throw new Error(`Invalid --timeout "${args.timeoutMs}" (expected positive ms)`);
  }
  if (args.jpegQuality !== null && (!Number.isFinite(args.jpegQuality) || args.jpegQuality < 0.5 || args.jpegQuality > 1)) {
    throw new Error(`Invalid --jpeg-quality "${args.jpegQuality}" (expected 0.5..1.0)`);
  }
  if (!Number.isFinite(args.draftScale) || args.draftScale < 0.25 || args.draftScale > 1) {
    throw new Error(`Invalid --draft-scale "${args.draftScale}" (expected 0.25..1.0)`);
  }
  return args;
}

function defaultMesaShaderCacheDir(env = process.env) {
  if (env.MESA_SHADER_CACHE_DIR) return env.MESA_SHADER_CACHE_DIR;
  const home = env.HOME || os.homedir();
  if (home) return path.join(home, '.cache', 'mesa_shader_cache');
  return path.join(os.tmpdir(), 'slate-mesa-shader-cache');
}

export function planRenderStrategy({
  backendRequest = 'auto',
  backendInfo = null,
  quality = 'final',
  count,
  width,
  height,
  cpus = os.availableParallelism ? os.availableParallelism() : os.cpus().length,
  freeMemBytes = os.freemem(),
  requestedWorkers = 'auto',
  draftScale = 0.75,
  jpegQuality = null,
  env = process.env,
}) {
  const backend = backendInfo || graphicsBackend(backendRequest);
  const isSoftware = backend.mode === 'mesa' || backend.mode === 'swiftshader';
  const isDraft = quality === 'draft';
  const cpuCount = Math.max(1, Number(cpus) || 1);

  // Choose worker count:
  // - On a real GPU ('native'), a single WebGL context saturates the GPU without
  //   redundant browser boot or GPU context-switching overhead.
  // - On software renderers (Mesa lavapipe / SwiftShader), single-threaded ANGLE,
  //   vertex/binning, and JPEG encode bottlenecks mean sharding frames across
  //   multiple Chromium processes with LP_NUM_THREADS=floor(cpus/workers) scales
  //   significantly better once frame count amortizes startup cost.
  let workers = 1;
  if (requestedWorkers !== 'auto') {
    workers = Math.max(1, Math.min(requestedWorkers, Math.max(1, count)));
  } else if (isSoftware) {
    const maxByCpu = Math.max(1, Math.min(cpuCount, 6));
    const maxByMem = Number.isFinite(freeMemBytes) && freeMemBytes > 0
      ? Math.max(1, Math.floor(freeMemBytes / (600 * 1024 * 1024)))
      : maxByCpu;
    const cap = Math.min(maxByCpu, maxByMem, Math.max(1, count));
    if (count >= 36) workers = Math.min(cap, Math.min(cpuCount, 4));
    else if (count >= 16) workers = Math.min(cap, 2);
    else workers = 1;
  }

  const effectiveScale = isDraft ? draftScale : 1;
  const renderWidth = isDraft && effectiveScale < 1
    ? Math.max(2, Math.round((width * effectiveScale) / 2) * 2)
    : width;
  const renderHeight = isDraft && effectiveScale < 1
    ? Math.max(2, Math.round((height * effectiveScale) / 2) * 2)
    : height;
  const scaleFilter = (renderWidth !== width || renderHeight !== height)
    ? `scale=${width}:${height}:flags=bilinear`
    : null;

  const antialias = !isDraft;
  const shadowMode = isDraft ? 'basic' : 'default';
  const effectiveJpegQuality = jpegQuality ?? (isDraft ? 0.85 : 0.94);
  const maxInFlight = isSoftware ? 2 : 4;

  // Tune Chromium flags for deterministic, unthrottled headless capture.
  const extraChromeArgs = [
    '--disable-gpu-vsync',
    '--disable-extensions',
    '--disable-background-networking',
    '--disable-component-update',
    '--disable-default-apps',
    '--disable-sync',
    '--no-first-run',
    '--mute-audio',
    '--disable-background-timer-throttling',
    '--disable-renderer-backgrounding',
    '--disable-ipc-flooding-protection',
  ];

  const workerEnv = { ...backend.env };
  if (backend.mode === 'mesa') {
    if (!env.LP_NUM_THREADS) {
      workerEnv.LP_NUM_THREADS = String(Math.max(1, Math.floor(cpuCount / workers)));
    }
    const cacheDir = defaultMesaShaderCacheDir(env);
    workerEnv.MESA_SHADER_CACHE_DIR = cacheDir;
  }

  // Tune libvpx-vp9 streaming encoder:
  // - On real GPU, give ffmpeg plenty of threads + realtime deadline so VP9
  //   encoding runs faster than real time (>35-100 fps) and never bottlenecks GPU.
  // - On software rendering, realtime deadline + cpu-used 5 (final, crf 24) keeps
  //   visual fidelity while slashing CPU contention with llvmpipe/SwiftShader by ~4x.
  const tileColumns = width >= 1280 ? 2 : width >= 640 ? 1 : 0;
  const ffmpegThreads = isSoftware
    ? Math.min(4, Math.max(2, Math.ceil(cpuCount / 2)))
    : Math.min(8, Math.max(2, cpuCount));
  const crf = isDraft ? 30 : 24;
  const cpuUsed = isDraft ? 8 : 5;

  const ffmpegVideoArgs = [
    ...(scaleFilter ? ['-vf', scaleFilter] : []),
    '-c:v', 'libvpx-vp9',
    '-pix_fmt', 'yuv420p',
    '-b:v', '0',
    '-crf', String(crf),
    '-deadline', 'realtime',
    '-cpu-used', String(cpuUsed),
    '-tile-columns', String(tileColumns),
    '-frame-parallel', '1',
    '-row-mt', '1',
    '-threads', String(ffmpegThreads),
  ];

  return {
    backend,
    quality,
    isSoftware,
    isDraft,
    workers,
    renderWidth,
    renderHeight,
    outputWidth: width,
    outputHeight: height,
    scaleFilter,
    antialias,
    preserveDrawingBuffer: false,
    shadowMode,
    jpegQuality: effectiveJpegQuality,
    maxInFlight,
    chromeArgs: [...backend.args, ...extraChromeArgs],
    workerEnv,
    ffmpegVideoArgs,
    maxBufferedFrames: Math.max(16, workers * 6),
  };
}

// Round-robin frame striding gives:
// 1. O(workers) bounded reorder memory even on long shots,
// 2. Smooth contiguous streaming to ffmpeg from frame 0,
// 3. Balanced easy/hard frame mix across all workers,
// 4. Strictly disjoint, exhaustive deterministic coverage.
export function partitionFrames(start, last, step, workers) {
  const n = Math.max(1, workers);
  const shards = [];
  for (let i = 0; i < n; i++) {
    const wStart = start + i * step;
    if (wStart > last) break;
    const wStep = step * n;
    const expectedCount = Math.floor((last - wStart) / wStep) + 1;
    shards.push({
      id: i,
      start: wStart,
      end: last,
      step: wStep,
      expectedCount,
    });
  }
  return shards;
}

// Ordered streaming encoder with bounded memory queue and atomic publish.
// Zero temp frame files are written unless args.keepFrames is enabled.
export function createOrderedFilmEncoder(executable, args, range, strategy, fail) {
  const output = path.resolve(args.out);
  fs.mkdirSync(path.dirname(output), { recursive: true });
  const pending = `${output}.${randomUUID()}.part.webm`;
  const framesDir = args.keepFrames
    ? fs.mkdtempSync(path.join(path.dirname(output), 'slate-video-'))
    : null;
  if (framesDir) console.log('Keeping frames in', framesDir);

  const ffmpegArgs = [
    '-hide_banner',
    '-loglevel', 'error',
    '-y',
    '-f', 'image2pipe',
    '-vcodec', 'mjpeg',
    '-framerate', String(range.fps),
    '-i', 'pipe:0',
    ...strategy.ffmpegVideoArgs,
    pending,
  ];

  const proc = spawn(executable, ffmpegArgs, { stdio: ['pipe', 'ignore', 'pipe'] });
  let ffmpegStderr = '';
  let failed = false;
  let disposed = false;
  let firstError = null;

  const triggerFail = (err) => {
    const e = err instanceof Error ? err : new Error(String(err));
    if (!firstError) firstError = e;
    if (!failed) {
      failed = true;
      fail(e);
    }
    notifyDrainWaiters();
  };

  proc.stderr.on('data', (d) => {
    ffmpegStderr = (ffmpegStderr + d.toString()).slice(-2000);
  });
  proc.stdin.on('error', (err) => {
    if (!disposed) triggerFail(new Error(`FFmpeg stdin error: ${err.message}${ffmpegStderr ? ' — ' + ffmpegStderr : ''}`));
  });
  proc.on('error', (err) => triggerFail(err));

  const closed = new Promise((resolve) => {
    proc.once('close', (code, signal) => {
      if (!disposed && code !== 0) {
        triggerFail(new Error(`Video encoder exited with ${code ?? signal}${ffmpegStderr ? ': ' + ffmpegStderr : ''}`));
      }
      resolve(code);
    });
  });

  const readyBySlot = new Map();
  const seenSlots = new Set();
  const writeQueue = [];
  let nextSlotToQueue = 0;
  let receivedCount = 0;
  let writtenCount = 0;
  let pumping = false;
  let pumpPromise = Promise.resolve();
  const drainWaiters = [];

  function notifyDrainWaiters() {
    while (drainWaiters.length) {
      const fn = drainWaiters.shift();
      fn();
    }
  }

  let cancelDrain;

  function waitForDrainOrEnd() {
    return new Promise((resolve, reject) => {
      const cleanup = () => {
        cancelDrain = undefined;
        proc.stdin.off('drain', onDrain);
        proc.stdin.off('close', onClose);
        proc.stdin.off('error', onErr);
      };
      const onDrain = () => { cleanup(); resolve(); };
      const onClose = () => { cleanup(); resolve(); };
      const onErr = (err) => { cleanup(); reject(err); };
      proc.stdin.once('drain', onDrain);
      proc.stdin.once('close', onClose);
      proc.stdin.once('error', onErr);
      cancelDrain = onClose;
    });
  }

  function startPump() {
    if (pumping || failed || disposed) return;
    pumping = true;
    pumpPromise = (async () => {
      try {
        while (writeQueue.length > 0 && !failed && !disposed) {
          const item = writeQueue.shift();
          if (readyBySlot.size + writeQueue.length < strategy.maxBufferedFrames) {
            notifyDrainWaiters();
          }
          if (framesDir) {
            const fp = path.join(framesDir, `frame_${String(item.slot).padStart(5, '0')}.jpg`);
            await fs.promises.writeFile(fp, item.buffer);
          }
          if (failed || disposed) break;
          writtenCount++;
          if (!proc.stdin.write(item.buffer)) {
            await waitForDrainOrEnd();
          }
          if (readyBySlot.size + writeQueue.length < strategy.maxBufferedFrames) {
            notifyDrainWaiters();
          }
        }
      } catch (err) {
        if (!disposed) triggerFail(err);
      } finally {
        pumping = false;
        notifyDrainWaiters();
      }
    })();
  }

  return {
    framesDir,
    ffmpegArgs,
    async write(frame, buffer) {
      if (failed || disposed) throw firstError || new Error('Encoder is closed');
      if (!Number.isSafeInteger(frame) || frame < args.start || frame > range.last || (frame - args.start) % args.step !== 0) {
        throw new Error(`Unexpected frame ${frame}`);
      }
      const slot = (frame - args.start) / args.step;
      if (slot < 0 || slot >= range.count || seenSlots.has(slot) || !buffer?.length) {
        throw new Error(`Duplicate, out-of-range, or empty frame ${frame}`);
      }

      // Never block the exact next slot needed to drain readyBySlot (prevents
      // head-of-line deadlock when out-of-order workers fill the reorder buffer).
      while (
        !failed &&
        !disposed &&
        (writeQueue.length >= strategy.maxBufferedFrames ||
          (slot !== nextSlotToQueue && readyBySlot.size + writeQueue.length >= strategy.maxBufferedFrames))
      ) {
        await new Promise((r) => drainWaiters.push(r));
      }
      if (failed || disposed) throw firstError || new Error('Encoder failed while waiting for buffer space');

      seenSlots.add(slot);
      receivedCount++;
      readyBySlot.set(slot, buffer);

      while (readyBySlot.has(nextSlotToQueue)) {
        const nextBuf = readyBySlot.get(nextSlotToQueue);
        readyBySlot.delete(nextSlotToQueue);
        writeQueue.push({ slot: nextSlotToQueue, buffer: nextBuf });
        nextSlotToQueue++;
      }
      startPump();
    },

    async finish() {
      while (pumping || writeQueue.length > 0) {
        if (disposed) throw new Error('Encoder was stopped');
        if (failed) throw firstError;
        await pumpPromise;
        if (writeQueue.length > 0 && !pumping && !failed) startPump();
      }
      if (failed) throw firstError;
      if (receivedCount !== range.count || writtenCount !== range.count || nextSlotToQueue !== range.count) {
        throw new Error(`Incomplete capture: received ${receivedCount}, written ${writtenCount}/${range.count}`);
      }
      proc.stdin.end();
      const code = await closed;
      if (disposed || code !== 0 || !fs.existsSync(pending) || !fs.statSync(pending).size) {
        throw new Error(`Video encoding failed (exit ${code})${ffmpegStderr ? ': ' + ffmpegStderr : ''}`);
      }
      fs.renameSync(pending, output);
    },

    dispose() {
      disposed = true;
      cancelDrain?.();
      notifyDrainWaiters();
      if (proc.exitCode === null && !proc.signalCode) {
        proc.kill('SIGKILL');
      }
      fs.rmSync(pending, { force: true });
    },
  };
}
