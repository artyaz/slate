import { accessSync, constants, readdirSync } from 'node:fs';

function canRender() {
  try {
    return readdirSync('/dev/dri').some(name => {
      if (!/^renderD\d+$/.test(name)) return false;
      try { accessSync('/dev/dri/' + name, constants.R_OK | constants.W_OK); return true; }
      catch { return false; }
    });
  } catch { return false; }
}

function mesaDriver() {
  const dir = '/usr/share/vulkan/icd.d/';
  try {
    const file = readdirSync(dir).find(name => /^lvp_icd(\.[\w-]+)?\.json$/.test(name));
    return file && dir + file;
  } catch { return undefined; }
}

// Let Chromium use a GPU where available. On a headless Linux host, ANGLE
// can instead use Mesa's vectorized CPU driver without a display server.
export function graphicsBackend(request = process.env.SLATE_WEBGL || 'auto',
  {platform = process.platform, gpu = canRender(), mesa = mesaDriver()} = {}) {
  const mode = request === 'auto'
    ? platform !== 'linux' || gpu ? 'native' : mesa ? 'mesa' : 'swiftshader'
    : request;
  const args = ['--enable-webgl'];
  const env = {...process.env};
  if (mode === 'mesa') {
    if (!mesa) throw Error('No Mesa lavapipe Vulkan driver installed');
    env.VK_ICD_FILENAMES = mesa;
    env.VK_DRIVER_FILES = mesa;
    args.push('--ignore-gpu-blocklist', '--use-gl=angle', '--use-angle=vulkan',
      '--enable-features=Vulkan', '--use-vulkan=native', '--disable-vulkan-surface');
  } else if (mode === 'swiftshader') {
    args.push('--use-gl=angle', '--use-angle=swiftshader-webgl', '--enable-unsafe-swiftshader');
  } else if (mode !== 'native') {
    throw Error('Choose SLATE_WEBGL=auto, native, mesa or swiftshader');
  }
  return {mode, args, env};
}
