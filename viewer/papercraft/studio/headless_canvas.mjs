// Pure-JS headless 2D canvas rasterizer + PNG encoder (zero native deps, zero Chromium).
// Supports the exact Canvas2D drawing subset used by portrait.mjs (drawFace & eyeball)
// and shoes.mjs so headless GLB exports preserve crisp eyes, brows, lips, blush,
// freckles, beards, and shoe artwork as real RGBA PNG textures.

import zlib from 'node:zlib';

const CRC_TABLE = (() => {
  const t = new Uint32Array(256);
  for (let i = 0; i < 256; i++) {
    let c = i;
    for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    t[i] = c >>> 0;
  }
  return t;
})();

function crc32(buf) {
  let c = 0xffffffff;
  for (let i = 0; i < buf.length; i++) c = CRC_TABLE[(c ^ buf[i]) & 0xff] ^ (c >>> 8);
  return (c ^ 0xffffffff) >>> 0;
}

function pngChunk(type, data) {
  const len = Buffer.alloc(4);
  len.writeUInt32BE(data.length, 0);
  const typeBuf = Buffer.from(type, 'ascii');
  const crc = Buffer.alloc(4);
  crc.writeUInt32BE(crc32(Buffer.concat([typeBuf, data])), 0);
  return Buffer.concat([len, typeBuf, data, crc]);
}

export function encodePngRgba(width, height, rgba) {
  const stride = width * 4;
  const raw = Buffer.alloc((stride + 1) * height);
  for (let y = 0; y < height; y++) {
    raw[y * (stride + 1)] = 0; // filter: none
    const srcOff = y * stride;
    for (let i = 0; i < stride; i++) {
      raw[y * (stride + 1) + 1 + i] = rgba[srcOff + i];
    }
  }
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(width, 0);
  ihdr.writeUInt32BE(height, 4);
  ihdr[8] = 8; // bit depth
  ihdr[9] = 6; // RGBA
  ihdr[10] = 0;
  ihdr[11] = 0;
  ihdr[12] = 0;
  const idat = zlib.deflateSync(raw, { level: 6 });
  const sig = Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]);
  return Buffer.concat([sig, pngChunk('IHDR', ihdr), pngChunk('IDAT', idat), pngChunk('IEND', Buffer.alloc(0))]);
}

function parseColor(color) {
  if (typeof color !== 'string') return [0, 0, 0, 255];
  const s = color.trim();
  if (s.startsWith('#')) {
    const h = s.slice(1);
    if (h.length === 3) {
      return [
        parseInt(h[0] + h[0], 16),
        parseInt(h[1] + h[1], 16),
        parseInt(h[2] + h[2], 16),
        255,
      ];
    }
    if (h.length === 4) {
      return [
        parseInt(h[0] + h[0], 16),
        parseInt(h[1] + h[1], 16),
        parseInt(h[2] + h[2], 16),
        parseInt(h[3] + h[3], 16),
      ];
    }
    if (h.length === 6 || h.length === 8) {
      return [
        parseInt(h.slice(0, 2), 16),
        parseInt(h.slice(2, 4), 16),
        parseInt(h.slice(4, 6), 16),
        h.length === 8 ? parseInt(h.slice(6, 8), 16) : 255,
      ];
    }
  }
  const m = s.match(/rgba?\(\s*([\d.]+)\s*,\s*([\d.]+)\s*,\s*([\d.]+)(?:\s*,\s*([\d.]+))?\s*\)/i);
  if (m) {
    return [
      Math.round(Number(m[1])),
      Math.round(Number(m[2])),
      Math.round(Number(m[3])),
      m[4] !== undefined ? Math.round(Number(m[4]) * 255) : 255,
    ];
  }
  return [128, 128, 128, 255];
}

function mulMat(a, b) {
  return [
    a[0] * b[0] + a[2] * b[1],
    a[1] * b[0] + a[3] * b[1],
    a[0] * b[2] + a[2] * b[3],
    a[1] * b[2] + a[3] * b[3],
    a[0] * b[4] + a[2] * b[5] + a[4],
    a[1] * b[4] + a[3] * b[5] + a[5],
  ];
}

function applyMat(m, x, y) {
  return [m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5]];
}

function invertMat(m) {
  const det = m[0] * m[3] - m[1] * m[2];
  if (Math.abs(det) < 1e-12) return [1, 0, 0, 1, 0, 0];
  const inv = 1 / det;
  return [
    m[3] * inv,
    -m[1] * inv,
    -m[2] * inv,
    m[0] * inv,
    (m[2] * m[5] - m[3] * m[4]) * inv,
    (m[1] * m[4] - m[0] * m[5]) * inv,
  ];
}

class Gradient {
  constructor(kind, params) {
    this.kind = kind;
    this.params = params;
    this.stops = [];
  }
  addColorStop(offset, color) {
    this.stops.push({ offset: Math.max(0, Math.min(1, offset)), rgba: parseColor(color) });
    this.stops.sort((a, b) => a.offset - b.offset);
  }
  sample(t) {
    if (!this.stops.length) return [0, 0, 0, 0];
    if (t <= this.stops[0].offset) return this.stops[0].rgba;
    const last = this.stops[this.stops.length - 1];
    if (t >= last.offset) return last.rgba;
    for (let i = 0; i < this.stops.length - 1; i++) {
      const a = this.stops[i];
      const b = this.stops[i + 1];
      if (t >= a.offset && t <= b.offset) {
        const u = (t - a.offset) / Math.max(1e-6, b.offset - a.offset);
        return [
          a.rgba[0] + (b.rgba[0] - a.rgba[0]) * u,
          a.rgba[1] + (b.rgba[1] - a.rgba[1]) * u,
          a.rgba[2] + (b.rgba[2] - a.rgba[2]) * u,
          a.rgba[3] + (b.rgba[3] - a.rgba[3]) * u,
        ];
      }
    }
    return last.rgba;
  }
}

export function createHeadlessCanvas(width, height) {
  const data = new Uint8ClampedArray(width * height * 4);
  let mat = [1, 0, 0, 1, 0, 0];
  let clipMask = null; // Uint8Array(width * height) or null
  const stack = [];
  let subpaths = [];
  let curPath = null;

  const ctx = {
    fillStyle: '#000000',
    strokeStyle: '#000000',
    lineWidth: 1,
    globalAlpha: 1,
    lineCap: 'butt',
    lineJoin: 'miter',
    _dash: [],
    setLineDash(arr) {
      this._dash = Array.isArray(arr) ? arr.slice() : [];
    },
    save() {
      stack.push({
        mat: mat.slice(),
        fillStyle: this.fillStyle,
        strokeStyle: this.strokeStyle,
        lineWidth: this.lineWidth,
        globalAlpha: this.globalAlpha,
        clipMask: clipMask ? clipMask.slice() : null,
        dash: this._dash.slice(),
      });
    },
    restore() {
      const s = stack.pop();
      if (!s) return;
      mat = s.mat;
      this.fillStyle = s.fillStyle;
      this.strokeStyle = s.strokeStyle;
      this.lineWidth = s.lineWidth;
      this.globalAlpha = s.globalAlpha;
      clipMask = s.clipMask;
      this._dash = s.dash;
    },
    translate(tx, ty) {
      mat = mulMat(mat, [1, 0, 0, 1, tx, ty]);
    },
    scale(sx, sy) {
      mat = mulMat(mat, [sx, 0, 0, sy, 0, 0]);
    },
    rotate(angle) {
      const c = Math.cos(angle);
      const s = Math.sin(angle);
      mat = mulMat(mat, [c, s, -s, c, 0, 0]);
    },
    createLinearGradient(x0, y0, x1, y1) {
      return new Gradient('linear', { x0, y0, x1, y1 });
    },
    createRadialGradient(x0, y0, r0, x1, y1, r1) {
      return new Gradient('radial', { x0, y0, r0, x1, y1, r1 });
    },
    beginPath() {
      subpaths = [];
      curPath = null;
    },
    moveTo(x, y) {
      curPath = [applyMat(mat, x, y)];
      subpaths.push(curPath);
    },
    lineTo(x, y) {
      const p = applyMat(mat, x, y);
      if (!curPath) {
        curPath = [p];
        subpaths.push(curPath);
      } else {
        curPath.push(p);
      }
    },
    quadraticCurveTo(cpx, cpy, x, y) {
      if (!curPath) this.moveTo(cpx, cpy);
      const [x0, y0] = curPath[curPath.length - 1];
      const [x1, y1] = applyMat(mat, cpx, cpy);
      const [x2, y2] = applyMat(mat, x, y);
      const steps = 16;
      for (let i = 1; i <= steps; i++) {
        const t = i / steps;
        const u = 1 - t;
        curPath.push([u * u * x0 + 2 * u * t * x1 + t * t * x2, u * u * y0 + 2 * u * t * y1 + t * t * y2]);
      }
    },
    bezierCurveTo(cp1x, cp1y, cp2x, cp2y, x, y) {
      if (!curPath) this.moveTo(cp1x, cp1y);
      const [x0, y0] = curPath[curPath.length - 1];
      const [x1, y1] = applyMat(mat, cp1x, cp1y);
      const [x2, y2] = applyMat(mat, cp2x, cp2y);
      const [x3, y3] = applyMat(mat, x, y);
      const steps = 20;
      for (let i = 1; i <= steps; i++) {
        const t = i / steps;
        const u = 1 - t;
        curPath.push([
          u * u * u * x0 + 3 * u * u * t * x1 + 3 * u * t * t * x2 + t * t * t * x3,
          u * u * u * y0 + 3 * u * u * t * y1 + 3 * u * t * t * y2 + t * t * t * y3,
        ]);
      }
    },
    ellipse(cx, cy, rx, ry, rotation = 0, startAngle = 0, endAngle = Math.PI * 2) {
      const segs = 36;
      const cr = Math.cos(rotation);
      const sr = Math.sin(rotation);
      const pts = [];
      for (let i = 0; i <= segs; i++) {
        const a = startAngle + ((endAngle - startAngle) * i) / segs;
        const lx = rx * Math.cos(a);
        const ly = ry * Math.sin(a);
        const px = cx + lx * cr - ly * sr;
        const py = cy + lx * sr + ly * cr;
        pts.push(applyMat(mat, px, py));
      }
      curPath = pts;
      subpaths.push(curPath);
    },
    arc(cx, cy, r, startAngle, endAngle) {
      this.ellipse(cx, cy, r, r, 0, startAngle, endAngle);
    },
    closePath() {
      if (curPath && curPath.length > 2) curPath.push(curPath[0]);
    },
    fillRect(x, y, w, h) {
      const saved = subpaths;
      const savedCur = curPath;
      this.beginPath();
      this.moveTo(x, y);
      this.lineTo(x + w, y);
      this.lineTo(x + w, y + h);
      this.lineTo(x, y + h);
      this.closePath();
      this.fill();
      subpaths = saved;
      curPath = savedCur;
    },
    clip() {
      const next = new Uint8Array(width * height);
      rasterizePaths(subpaths, width, height, (px, py) => {
        next[py * width + px] = 1;
      });
      if (clipMask) {
        for (let i = 0; i < clipMask.length; i++) clipMask[i] = clipMask[i] & next[i];
      } else {
        clipMask = next;
      }
    },
    fill() {
      const style = this.fillStyle;
      const alpha = Math.max(0, Math.min(1, this.globalAlpha));
      const invMat = style instanceof Gradient ? invertMat(mat) : null;
      const solid = style instanceof Gradient ? null : parseColor(style);
      rasterizePaths(subpaths, width, height, (px, py) => {
        const pIdx = py * width + px;
        if (clipMask && !clipMask[pIdx]) return;
        let col = solid;
        if (!col) {
          const [lx, ly] = applyMat(invMat, px + 0.5, py + 0.5);
          const pr = style.params;
          let t = 0;
          if (style.kind === 'linear') {
            const dx = pr.x1 - pr.x0;
            const dy = pr.y1 - pr.y0;
            const len2 = dx * dx + dy * dy;
            t = len2 > 1e-8 ? ((lx - pr.x0) * dx + (ly - pr.y0) * dy) / len2 : 0;
          } else {
            const dx = lx - pr.x1;
            const dy = ly - pr.y1;
            const d = Math.hypot(dx, dy);
            t = (d - pr.r0) / Math.max(1e-6, pr.r1 - pr.r0);
          }
          col = style.sample(Math.max(0, Math.min(1, t)));
        }
        blendPixel(data, pIdx * 4, col, alpha);
      });
    },
    stroke() {
      const style = this.strokeStyle;
      const col = style instanceof Gradient ? [128, 128, 128, 255] : parseColor(style);
      const alpha = Math.max(0, Math.min(1, this.globalAlpha));
      const scaleAvg = 0.5 * (Math.hypot(mat[0], mat[1]) + Math.hypot(mat[2], mat[3]));
      const r = Math.max(0.5, this.lineWidth * scaleAvg * 0.5);
      const r2 = r * r;
      for (const path of subpaths) {
        for (let i = 0; i < path.length - 1; i++) {
          const [x0, y0] = path[i];
          const [x1, y1] = path[i + 1];
          const minX = Math.max(0, Math.floor(Math.min(x0, x1) - r));
          const maxX = Math.min(width - 1, Math.ceil(Math.max(x0, x1) + r));
          const minY = Math.max(0, Math.floor(Math.min(y0, y1) - r));
          const maxY = Math.min(height - 1, Math.ceil(Math.max(y0, y1) + r));
          const dx = x1 - x0;
          const dy = y1 - y0;
          const len2 = dx * dx + dy * dy;
          for (let py = minY; py <= maxY; py++) {
            for (let px = minX; px <= maxX; px++) {
              const pIdx = py * width + px;
              if (clipMask && !clipMask[pIdx]) continue;
              const t = len2 > 1e-8 ? Math.max(0, Math.min(1, ((px + 0.5 - x0) * dx + (py + 0.5 - y0) * dy) / len2)) : 0;
              const cx = x0 + t * dx;
              const cy = y0 + t * dy;
              const d2 = (px + 0.5 - cx) ** 2 + (py + 0.5 - cy) ** 2;
              if (d2 <= r2) blendPixel(data, pIdx * 4, col, alpha);
            }
          }
        }
      }
    },
  };

  return {
    width,
    height,
    data,
    getContext: () => ctx,
    toPngBuffer: () => encodePngRgba(width, height, data),
  };
}

function blendPixel(data, off, rgba, globalAlpha) {
  const srcA = (rgba[3] / 255) * globalAlpha;
  if (srcA <= 1e-4) return;
  const invA = 1 - srcA;
  const dstA = data[off + 3] / 255;
  const outA = srcA + dstA * invA;
  if (outA <= 1e-6) return;
  data[off] = Math.round((rgba[0] * srcA + data[off] * dstA * invA) / outA);
  data[off + 1] = Math.round((rgba[1] * srcA + data[off + 1] * dstA * invA) / outA);
  data[off + 2] = Math.round((rgba[2] * srcA + data[off + 2] * dstA * invA) / outA);
  data[off + 3] = Math.round(outA * 255);
}

function rasterizePaths(subpaths, width, height, plot) {
  let minY = height;
  let maxY = 0;
  const edges = [];
  for (const path of subpaths) {
    if (path.length < 2) continue;
    for (let i = 0; i < path.length; i++) {
      const a = path[i];
      const b = path[(i + 1) % path.length];
      if (Math.abs(a[1] - b[1]) < 1e-6) continue;
      const y0 = Math.min(a[1], b[1]);
      const y1 = Math.max(a[1], b[1]);
      if (y1 < 0 || y0 >= height) continue;
      minY = Math.min(minY, Math.max(0, Math.floor(y0)));
      maxY = Math.max(maxY, Math.min(height - 1, Math.ceil(y1)));
      edges.push(a[1] < b[1] ? [a[0], a[1], b[0], b[1]] : [b[0], b[1], a[0], a[1]]);
    }
  }
  if (!edges.length) return;
  const xs = [];
  for (let py = minY; py <= maxY; py++) {
    const sy = py + 0.5;
    xs.length = 0;
    for (let i = 0; i < edges.length; i++) {
      const e = edges[i];
      if (sy >= e[1] && sy < e[3]) {
        xs.push(e[0] + ((sy - e[1]) * (e[2] - e[0])) / (e[3] - e[1]));
      }
    }
    if (xs.length < 2) continue;
    xs.sort((a, b) => a - b);
    for (let k = 0; k + 1 < xs.length; k += 2) {
      const xStart = Math.max(0, Math.floor(xs[k]));
      const xEnd = Math.min(width - 1, Math.ceil(xs[k + 1] - 0.5));
      for (let px = xStart; px <= xEnd; px++) plot(px, py);
    }
  }
}
