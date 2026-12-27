import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { execFile } from 'node:child_process';
import { promisify } from 'node:util';
import { fileURLToPath } from 'node:url';
import {
  createOrderedFilmEncoder,
  parseVideoArgs,
  partitionFrames,
  planRenderStrategy,
  renderRange,
} from './video-render-pipeline.mjs';

const execFileAsync = promisify(execFile);
const __dirname = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(__dirname, '../../..');
const SCRIPT_PATH = path.join(__dirname, 'render_film_video.mjs');
const PAGE_PATH = path.join(__dirname, 'render_film_video_page.html');
const NIGHT_CLIFF_PROJECT = path.join(REPO_ROOT, 'storage/scenes/night_cliff_chase_neon/project.json');
const NIGHT_CLIFF_ASSETS = path.join(REPO_ROOT, 'storage/scenes/night_cliff_chase_neon/assets');

function findFfmpeg() {
  const candidates = [
    process.env.FFMPEG_BIN,
    '/var/lib/t3-server/.cache/ms-playwright/ffmpeg-1013/ffmpeg-linux',
    '/usr/bin/ffmpeg',
    '/usr/local/bin/ffmpeg',
  ].filter(Boolean);
  return candidates.find((c) => fs.existsSync(c)) || null;
}

// Minimal valid 1x1 JPEG for unit-testing ffmpeg streaming without launching Chrome.
const TINY_JPEG_A = Buffer.from(
  '/9j/4AAQSkZJRgABAQEASABIAAD/2wBDAP//////////////////////////////////////////////////////////////////////////////////////wgALCAABAAEBAREA/8QAFBABAAAAAAAAAAAAAAAAAAAAAP/aAAgBAQABPxA=',
  'base64'
);

test('parseVideoArgs validates required options, defaults, and quality/worker/timeout flags', () => {
  const base = ['node', 'render_film_video.mjs', '--project', 'p.json', '--out', 'o.webm'];
  const parsed = parseVideoArgs(base, {});
  assert.equal(parsed.width, 1280);
  assert.equal(parsed.height, 720);
  assert.equal(parsed.start, 0);
  assert.equal(parsed.end, null);
  assert.equal(parsed.step, 1);
  assert.equal(parsed.keepFrames, false);
  assert.equal(parsed.quality, 'final');
  assert.equal(parsed.workers, 'auto');
  assert.equal(parsed.timeoutMs, 120000);

  const draft = parseVideoArgs([
    ...base, '--draft', '--workers', '3', '--timeout', '45000',
    '--start', '4', '--end', '20', '--step', '2', '--fps', '30', '--keep-frames',
    '--draft-scale', '0.5', '--jpeg-quality', '0.88', '--backend', 'swiftshader',
  ], {});
  assert.equal(draft.quality, 'draft');
  assert.equal(draft.workers, 3);
  assert.equal(draft.timeoutMs, 45000);
  assert.equal(draft.start, 4);
  assert.equal(draft.end, 20);
  assert.equal(draft.step, 2);
  assert.equal(draft.fps, 30);
  assert.equal(draft.keepFrames, true);
  assert.equal(draft.draftScale, 0.5);
  assert.equal(draft.jpegQuality, 0.88);
  assert.equal(draft.backend, 'swiftshader');

  assert.throws(() => parseVideoArgs(['node', 'x', '--project', 'p.json']), /Missing --out/);
  assert.throws(() => parseVideoArgs(['node', 'x', '--out', 'o.webm']), /Provide --project/);
  assert.throws(() => parseVideoArgs([...base, '--quality', 'ultra']), /Invalid --quality/);
  assert.throws(() => parseVideoArgs([...base, '--workers', '0']), /Invalid --workers/);
  assert.throws(() => parseVideoArgs([...base, '--timeout', '0']), /Invalid --timeout/);
  assert.throws(() => parseVideoArgs([...base, '--bogus']), /Unknown argument/);
});

test('renderRange defaults to duration_frames - 1 inclusive and respects start/end/step/fps', () => {
  const project = {
    movies: [{ fps: 24, acts: [{ scenes: [{ shots: [{ id: 's1', duration_frames: 192 }] }] }] }],
  };
  assert.deepEqual(renderRange(project, { width: 1280, height: 720, start: 0, end: null, step: 1 }), {
    last: 191, count: 192, fps: 24,
  });
  assert.deepEqual(renderRange(project, { width: 1280, height: 720, start: 10, end: 22, step: 3, fps: 30 }), {
    last: 22, count: 5, fps: 10,
  });
  assert.throws(() => renderRange(project, { width: 1280, height: 720, start: 0, end: 192, step: 1 }));
});

test('planRenderStrategy optimizes separately for real GPU vs ARM software and final vs draft', () => {
  const gpuBackend = { mode: 'native', args: ['--enable-webgl'], env: {} };
  const gpuFinal = planRenderStrategy({
    backendInfo: gpuBackend, quality: 'final', count: 192, width: 1280, height: 720,
    cpus: 8, freeMemBytes: 16e9, env: {},
  });
  assert.equal(gpuFinal.workers, 1);
  assert.equal(gpuFinal.antialias, true);
  assert.equal(gpuFinal.shadowMode, 'default');
  assert.equal(gpuFinal.renderWidth, 1280);
  assert.equal(gpuFinal.renderHeight, 720);
  assert.equal(gpuFinal.scaleFilter, null);
  assert.ok(gpuFinal.chromeArgs.includes('--disable-gpu-vsync'));
  assert.equal(gpuFinal.ffmpegVideoArgs[gpuFinal.ffmpegVideoArgs.indexOf('-threads') + 1], '8');
  assert.equal(gpuFinal.ffmpegVideoArgs[gpuFinal.ffmpegVideoArgs.indexOf('-crf') + 1], '24');

  const mesaBackend = { mode: 'mesa', args: ['--enable-webgl', '--use-angle=vulkan'], env: {} };
  const mesaSmall = planRenderStrategy({
    backendInfo: mesaBackend, quality: 'final', count: 8, width: 1280, height: 720,
    cpus: 4, freeMemBytes: 16e9, env: {},
  });
  assert.equal(mesaSmall.workers, 1);
  assert.equal(mesaSmall.workerEnv.LP_NUM_THREADS, '4');
  assert.ok(mesaSmall.workerEnv.MESA_SHADER_CACHE_DIR);

  const mesaFull = planRenderStrategy({
    backendInfo: mesaBackend, quality: 'final', count: 192, width: 1280, height: 720,
    cpus: 4, freeMemBytes: 16e9, env: {},
  });
  assert.equal(mesaFull.workers, 4);
  assert.equal(mesaFull.workerEnv.LP_NUM_THREADS, '1');
  assert.equal(mesaFull.antialias, true);
  assert.equal(mesaFull.shadowMode, 'default');
  assert.equal(mesaFull.scaleFilter, null);

  // Respects low-memory ARM hosts by capping worker count.
  const mesaLowMem = planRenderStrategy({
    backendInfo: mesaBackend, quality: 'final', count: 192, width: 1280, height: 720,
    cpus: 8, freeMemBytes: 1300 * 1024 * 1024, env: {},
  });
  assert.equal(mesaLowMem.workers, 2);

  // Draft mode accelerates rendering while preserving output dimensions via ffmpeg scale.
  const mesaDraft = planRenderStrategy({
    backendInfo: mesaBackend, quality: 'draft', count: 192, width: 1280, height: 720,
    cpus: 4, freeMemBytes: 16e9, draftScale: 0.75, env: {},
  });
  assert.equal(mesaDraft.antialias, false);
  assert.equal(mesaDraft.shadowMode, 'basic');
  assert.equal(mesaDraft.renderWidth, 960);
  assert.equal(mesaDraft.renderHeight, 540);
  assert.equal(mesaDraft.scaleFilter, 'scale=1280:720:flags=bilinear');
  assert.equal(mesaDraft.ffmpegVideoArgs[mesaDraft.ffmpegVideoArgs.indexOf('-crf') + 1], '30');
  assert.equal(mesaDraft.ffmpegVideoArgs[mesaDraft.ffmpegVideoArgs.indexOf('-cpu-used') + 1], '8');
});

test('partitionFrames yields disjoint exhaustive round-robin shards', () => {
  for (const [start, last, step, workers] of [
    [0, 191, 1, 4],
    [5, 29, 3, 4],
    [0, 2, 1, 6],
    [10, 10, 1, 3],
  ]) {
    const expected = [];
    for (let f = start; f <= last; f += step) expected.push(f);
    const shards = partitionFrames(start, last, step, workers);
    const got = [];
    for (const s of shards) {
      let c = 0;
      for (let f = s.start; f <= s.end; f += s.step) { got.push(f); c++; }
      assert.equal(c, s.expectedCount);
    }
    got.sort((a, b) => a - b);
    assert.deepEqual(got, expected);
  }
});

test('render_film_video_page.html sets stage.offline=true and stage.active=false before loadShot', () => {
  const html = fs.readFileSync(PAGE_PATH, 'utf8');
  const idxOffline = html.indexOf('stage.offline = true');
  const idxActive = html.indexOf('stage.active = false');
  const idxLoad = html.indexOf('stage.loadShot(');
  assert.ok(idxOffline > 0 && idxActive > 0 && idxLoad > 0);
  assert.ok(idxOffline < idxLoad, 'stage.offline = true must precede stage.loadShot');
  assert.ok(idxActive < idxLoad, 'stage.active = false must precede stage.loadShot');
  const evalMatches = html.match(/stage\.evaluateFrame\(/g) || [];
  assert.equal(evalMatches.length, 1, 'should render each frame once without redundant evaluateFrame calls');
});

test('createOrderedFilmEncoder reorders out-of-order frames, avoids deadlock, and cleans up on failure', async (t) => {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'slate-enc-test-'));
  t.after(() => fs.rmSync(tmp, { recursive: true, force: true }));

  // Use a tiny node script as a mock ffmpeg to verify exact byte-order delivery and failure handling.
  const mockBin = path.join(tmp, 'mock-ffmpeg.mjs');
  const logFile = path.join(tmp, 'received.bin');
  fs.writeFileSync(mockBin, `#!/usr/bin/env node
import fs from 'node:fs';
const out = process.argv.at(-1);
if (process.env.MOCK_FAIL === '1') {
  process.stderr.write('simulated encoder crash');
  process.exit(2);
}
const chunks = [];
for await (const c of process.stdin) chunks.push(c);
const all = Buffer.concat(chunks);
fs.writeFileSync(${JSON.stringify(logFile)}, all);
fs.writeFileSync(out, all);
`, { mode: 0o755 });

  const outPath = path.join(tmp, 'ordered.webm');
  const strategy = {
    ffmpegVideoArgs: [],
    maxBufferedFrames: 3, // Deliberately tiny to exercise deadlock-free out-of-order backpressure!
  };
  let asyncErr = null;
  const enc = createOrderedFilmEncoder(
    mockBin,
    { out: outPath, start: 10, step: 2, keepFrames: true },
    { last: 20, count: 6, fps: 12 },
    strategy,
    (e) => { asyncErr = e; }
  );

  // Send slots 1..5 first (exceeding maxBufferedFrames=3), then slot 0 last!
  const makeBuf = (slot) => Buffer.from(`FRAME_${slot}_`);
  const writes = [
    enc.write(12, makeBuf(1)),
    enc.write(14, makeBuf(2)),
    enc.write(16, makeBuf(3)),
    enc.write(18, makeBuf(4)),
    enc.write(20, makeBuf(5)),
  ];
  // Slot 0 MUST NOT deadlock even though slots 1..5 arrived first.
  await enc.write(10, makeBuf(0));
  await Promise.all(writes);
  await enc.finish();

  assert.equal(asyncErr, null);
  assert.equal(fs.readFileSync(outPath, 'utf8'), 'FRAME_0_FRAME_1_FRAME_2_FRAME_3_FRAME_4_FRAME_5_');
  const kept = fs.readdirSync(enc.framesDir).sort();
  assert.deepEqual(kept, [
    'frame_00000.jpg', 'frame_00001.jpg', 'frame_00002.jpg',
    'frame_00003.jpg', 'frame_00004.jpg', 'frame_00005.jpg',
  ]);
  assert.equal(fs.readFileSync(path.join(enc.framesDir, 'frame_00003.jpg'), 'utf8'), 'FRAME_3_');

  // Verify no temp frame dirs when keepFrames=false and atomic preservation on failure.
  const prevContents = fs.readFileSync(outPath);
  const encFail = createOrderedFilmEncoder(
    mockBin,
    { out: outPath, start: 0, step: 1, keepFrames: false },
    { last: 1, count: 2, fps: 24 },
    strategy,
    () => {}
  );
  assert.equal(encFail.framesDir, null);
  await assert.rejects(() => encFail.write(99, TINY_JPEG_A), /Unexpected frame/);
  await encFail.write(0, makeBuf(0));
  await assert.rejects(() => encFail.write(0, makeBuf(0)), /Duplicate/);
  await assert.rejects(() => encFail.finish(), /Incomplete capture/);
  encFail.dispose();
  // Existing output untouched and no .part.webm left behind.
  assert.deepEqual(fs.readFileSync(outPath), prevContents);
  assert.equal(fs.readdirSync(tmp).filter((f) => f.includes('.part.webm')).length, 0);
});

test('render_film_video.mjs handles timeout cleanly without leaving partial output', async (t) => {
  if (!fs.existsSync(NIGHT_CLIFF_PROJECT)) return t.skip('night_cliff_chase_neon fixture absent');
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'slate-timeout-test-'));
  t.after(() => fs.rmSync(tmp, { recursive: true, force: true }));
  const out = path.join(tmp, 'timeout.webm');

  await assert.rejects(
    execFileAsync(process.execPath, [
      SCRIPT_PATH,
      '--project', NIGHT_CLIFF_PROJECT,
      '--assets-dir', NIGHT_CLIFF_ASSETS,
      '--out', out,
      '--width', '320', '--height', '180',
      '--start', '0', '--end', '1',
      '--timeout', '50',
    ], { timeout: 30000 }),
    (err) => {
      assert.notEqual(err.code, 0);
      assert.match(String(err.stderr || err.message), /No render progress/);
      return true;
    }
  );
  assert.equal(fs.existsSync(out), false);
  assert.equal(fs.readdirSync(tmp).filter((f) => f.includes('.part.webm')).length, 0);
});

test('render_film_video.mjs streams real frames to valid WebM without writing frame files by default', async (t) => {
  if (!fs.existsSync(NIGHT_CLIFF_PROJECT) || !findFfmpeg()) return t.skip('fixture or ffmpeg absent');
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'slate-e2e-test-'));
  t.after(() => fs.rmSync(tmp, { recursive: true, force: true }));
  const out = path.join(tmp, 'smoke.webm');

  const { stdout } = await execFileAsync(process.execPath, [
    SCRIPT_PATH,
    '--project', NIGHT_CLIFF_PROJECT,
    '--assets-dir', NIGHT_CLIFF_ASSETS,
    '--out', out,
    '--width', '640', '--height', '360',
    '--start', '0', '--end', '2', '--step', '2',
    '--workers', '1',
  ], { timeout: 60000 });

  assert.match(stdout, /Captured 2 frames/);
  assert.match(stdout, /Encoded .* 640x360 12 fps/);
  assert.ok(fs.existsSync(out));
  const buf = fs.readFileSync(out);
  assert.ok(buf.length > 1000, 'WebM output should be non-empty');
  // EBML magic header for WebM/Matroska: 1A 45 DF A3
  assert.deepEqual([...buf.subarray(0, 4)], [0x1a, 0x45, 0xdf, 0xa3]);
  // Zero temp frame dirs or .part.webm left behind
  assert.deepEqual(fs.readdirSync(tmp), ['smoke.webm']);
});

test('the progress timeout also covers a stalled encoder after the last frame', async t => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'slate-finalize-'));
  t.after(() => fs.rmSync(dir, {recursive:true, force:true}));
  const project = path.join(dir, 'project.json');
  const out = path.join(dir, 'take.webm');
  const chrome = path.join(dir, 'capture.mjs');
  const ffmpeg = path.join(dir, 'encoder.mjs');
  const marker = path.join(dir, 'encoder-saw-eof');
  fs.writeFileSync(out, 'approved take');
  fs.writeFileSync(project, JSON.stringify({movies:[{acts:[{scenes:[{shots:[{duration_frames:1}]}]}]}]}));
  fs.writeFileSync(chrome, `#!/usr/bin/env node
    const {origin} = new URL(process.argv.at(-1));
    await fetch(origin + '/__frame/0', {method:'POST', body:'image'});
    await fetch(origin + '/__done', {method:'POST', body:JSON.stringify({status:'ok',workerId:0})});
  `, {mode:0o755});
  fs.writeFileSync(ffmpeg, `#!/usr/bin/env node
    import fs from 'node:fs';
    for await (const chunk of process.stdin) {}
    fs.writeFileSync(process.argv.at(-1), 'partial');
    fs.writeFileSync(${JSON.stringify(marker)}, 'done');
    setInterval(() => {}, 10000);
  `, {mode:0o755});
  await assert.rejects(execFileAsync(process.execPath, [SCRIPT_PATH,'--project',project,
    '--out',out,'--timeout','2000'], {
    env:{...process.env, CHROME_BIN:chrome, FFMPEG_BIN:ffmpeg}, timeout:10000,
  }), /No render progress/);
  assert.ok(fs.existsSync(marker));
  assert.equal(fs.readFileSync(out,'utf8'),'approved take');
  assert.ok(!fs.readdirSync(dir).some(name=>name.endsWith('.part.webm')));
});
