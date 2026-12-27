// A single depth-tested, world-space water disc. Explicit elevation keeps a
// dry canyon or valley dry even when it has the same shape as a coastal cliff.
import * as T from '../papercraft/studio/vendor/three.module.min.js';

export function createWater(terrain, level) {
  if (!Number.isFinite(level)) return null;
  const atmosphere = terrain?.atmosphere || {};
  const skyTop = new T.Color(atmosphere.sky_top_hex || '#060b18');
  const skyHor = new T.Color(atmosphere.sky_horizon_hex || '#7195a8');
  const key = new T.Color(atmosphere.moon_color_hex || '#dceefa');
  const light = new T.Vector3(...(atmosphere.moon_direction || [-0.3, 0.6, 0.8]));
  if (light.lengthSq() < 1e-6) light.set(-0.3, 0.6, 0.8);
  light.normalize();

  // Match terrain.mjs nocturnal exposure adaptation so moonlit sea reflections
  // stay balanced against the sky horizon and fog instead of blowing out bright gray.
  const topLum = 0.2126 * skyTop.r + 0.7152 * skyTop.g + 0.0722 * skyTop.b;
  const horLum = 0.2126 * skyHor.r + 0.7152 * skyHor.g + 0.0722 * skyHor.b;
  const starDensity = atmosphere.star_density ?? 0;
  const isNight = topLum < 0.055 && (horLum < 0.14 || (topLum < 0.018 && starDensity > 0.25));
  const tint = skyHor.clone();
  if (isNight) {
    if (horLum > 0.085) tint.multiplyScalar(0.055 / horLum).lerp(skyTop, 0.48);
    tint.lerp(skyTop.clone().multiplyScalar(3), 0.35);
    const horBoost = Math.max(0, Math.min(0.28, (0.085 - horLum) * 2.4));
    if (horBoost > 0) tint.lerp(key.clone().multiplyScalar(0.55), horBoost);
  }
  const deep = isNight ? new T.Color(0.003, 0.012, 0.024) : new T.Color(0.010, 0.036, 0.062);

  // Circular sea disc reaching cleanly to the SkyDome horizon in every direction
  // without square corners or clipping against the 220u camera far plane.
  const span = Math.max(terrain?.size_x || 40, terrain?.size_z || 48);
  const radius = Math.max(146, Math.min(176, span * 3.1));
  const geometry = new T.CircleGeometry(radius, 72);
  geometry.rotateX(-Math.PI / 2);

  const material = new T.ShaderMaterial({
    fog: true,
    uniforms: {
      ...T.UniformsUtils.clone(T.UniformsLib.fog),
      uTime: { value: 0 },
      sky: { value: tint },
      deep: { value: deep },
      source: { value: key },
      lightDir: { value: light },
      uNight: { value: isNight ? 1.0 : 0.0 },
    },
    vertexShader: `
      varying vec3 world;
      #include <fog_pars_vertex>
      void main(){
        world = (modelMatrix * vec4(position, 1.)).xyz;
        vec4 mvPosition = viewMatrix * vec4(world, 1.);
        gl_Position = projectionMatrix * mvPosition;
        #include <fog_vertex>
      }`,
    fragmentShader: `
      uniform float uTime, uNight;
      uniform vec3 sky, deep, source, lightDir;
      varying vec3 world;
      #include <fog_pars_fragment>
      void main(){
        vec3 toCam = cameraPosition - world;
        float dist = length(toCam);
        vec3 viewDir = toCam / max(dist, 1e-4);
        vec2 p = world.xz;
        // Broad ocean swell + cross-chop + distance-damped wind ripples give
        // legible cliff altitude scale without noisy close-up stripes or distant aliasing.
        float fw = length(fwidth(p));
        float midDetail = (1. - smoothstep(.18, .95, fw)) * (1. - smoothstep(45., 125., dist));
        float fineDetail = (1. - smoothstep(.07, .38, fw)) * (1. - smoothstep(22., 78., dist));
        vec2 q = p + .48*vec2(sin(p.y*.52 + p.x*.18 + uTime*.48),
                              cos(p.x*.41 - p.y*.31 - uTime*.36));
        float swell = sin(dot(q, vec2(.55, .28)) - uTime*.72);
        float swell2 = cos(dot(q, vec2(-.24, .64)) + uTime*.58);
        float a = cos(q.y*2.15 + q.x*.65 + 1.35*swell - uTime*1.18);
        float b = sin(q.x*1.85 - q.y*3.4 + 1.1*a + uTime*1.48) * midDetail;
        float c = cos(q.x*4.2 + q.y*7.8 + b*1.4 - uTime*2.05) * fineDetail;
        vec3 normal = normalize(vec3(
          .045*swell + .032*swell2 + .036*b + .018*c,
          1.,
          .068*a + .046*b + .026*c
        ));
        float ndv = clamp(dot(normal, viewDir), 0., 1.);
        float fresnel = pow(1. - ndv, 3.2);
        float glint = pow(max(dot(reflect(-lightDir, normal), viewDir), 0.), mix(56., 78., uNight));
        float crest = smoothstep(1.32, 2.05, a + .55*b + .35*c) * (.35 + .65*midDetail);
        vec3 skyRefl = mix(sky * .82, sky * 1.05, uNight);
        vec3 sea = mix(deep, skyRefl, .12 + .84*fresnel);
        float sparkleScale = mix(1.0, 0.58, uNight);
        sea += source * sparkleScale * (.004*(swell + a + 2.) + .022*crest + .42*glint);
        gl_FragColor = vec4(sea, 1.);
        #include <tonemapping_fragment>
        #include <colorspace_fragment>
        #include <fog_fragment>
      }`,
  });
  const mesh = new T.Mesh(geometry, material);
  mesh.position.y = level;
  mesh.name = 'WaterSurface';
  return mesh;
}
