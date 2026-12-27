// Shared Three.js r182 3D rendering stages for Slate Studio:
// 1. CharacterStage — exact Papercraft Person Generator (167 params, 52 ARKit, 6-angle turnaround)
// 2. FacialStage    — close-up portrait acting stage driving perform(rig, expr, stretch)
// 3. FilmStage      — multi-actor + papercraft GLB environment/prop + choreography + hand pickup + facial acting
// 4. ObjectStage    — papercraft object GLB viewer with live UV texture hot-reload

import * as T from 'three';
import { OrbitControls } from 'three/OrbitControls';
import { GLTFLoader } from 'three/GLTFLoader';
import { GLTFExporter } from 'three/GLTFExporter';
import { character } from '/papercraft/studio/character.mjs';
import { pose, clips } from '/papercraft/studio/motion.mjs';
import { perform, channels as ARKIT_CHANNELS } from '/papercraft/studio/expressions.mjs';
import { dispose, clamp } from '/papercraft/studio/mesh.mjs';
import {
  evaluateTerrainHeight,
  buildTerrainGroup,
  updateTerrain,
  buildAtmosphereGroup,
  applyLightingMood,
} from './terrain.mjs';

import { createWater } from './water.mjs';
import { shapeCastLighting, addSoleShadows } from './film-lighting.mjs';
import { createSkidEffects } from './skid-effects.mjs';
import { animateActor, buildFilmRig } from './actor-performance.mjs';
import { directCamera } from './cinematography.mjs';
import { prepareProp, animateProp } from './prop-performance.mjs';
export { evaluateFacialTrack } from './facial-performance.mjs';

const DEG = Math.PI / 180;

function makeStudioLights(scene, soft = true) {
  const hemi = new T.HemisphereLight(0xfffaff, soft ? 0xffd9c6 : 0x5c6684, soft ? 1.64 : 1.1);
  const key = new T.DirectionalLight(0xfff3e5, soft ? 1.96 : 2.1);
  key.position.set(-3.2, 7.2, 4.4);
  key.castShadow = true;
  key.shadow.mapSize.set(1024, 1024);
  Object.assign(key.shadow.camera, { left: -6, right: 6, bottom: -4, top: 6, near: 0.1, far: 24 });
  key.shadow.bias = -0.0003;
  key.shadow.normalBias = 0.018;
  key.shadow.radius = 5;
  const rim = new T.DirectionalLight(0xffedd7, soft ? 2.0 : 1.7);
  rim.position.set(1.5, 3.4, -4.5);
  const fill = new T.DirectionalLight(0xfaf5ff, 0.55);
  fill.position.set(4.2, 2.2, 4.2);
  scene.add(hemi, key, rim, fill);
  return { hemi, key, rim, fill };
}

function makeContactShadow(w, d, opacity) {
  const c = document.createElement('canvas');
  c.width = c.height = 128;
  const ctx = c.getContext('2d');
  const g = ctx.createRadialGradient(64, 64, 0, 64, 64, 64);
  g.addColorStop(0, '#42283b');
  g.addColorStop(0.6, '#42283b55');
  g.addColorStop(1, '#42283b00');
  ctx.fillStyle = g;
  ctx.fillRect(0, 0, 128, 128);
  const m = new T.Mesh(
    new T.PlaneGeometry(w, d),
    new T.MeshBasicMaterial({ map: new T.CanvasTexture(c), transparent: true, opacity, depthWrite: false })
  );
  m.rotation.x = -Math.PI / 2;
  return m;
}

// ============================================================================
// 1. CharacterStage (Exact Papercraft Person Generator + 6-Angle Turnaround)
// ============================================================================

export class CharacterStage {
  constructor(container) {
    this.container = container;
    this.scene = new T.Scene();
    this.camera = new T.PerspectiveCamera(26, 1, 0.05, 60);
    this.renderer = new T.WebGLRenderer({ antialias: true, alpha: true, preserveDrawingBuffer: true });
    this.renderer.setPixelRatio(Math.min(2, window.devicePixelRatio || 1));
    this.renderer.shadowMap.enabled = true;
    this.renderer.shadowMap.type = T.PCFShadowMap;
    container.replaceChildren(this.renderer.domElement);

    this.controls = new OrbitControls(this.camera, this.renderer.domElement);
    this.controls.enablePan = false;
    this.controls.enableDamping = false;
    this.controls.minPolarAngle = 0.25;
    this.controls.maxPolarAngle = Math.PI * 0.65;
    this.controls.addEventListener('change', () => {
      if (this.active && !this.running) this.renderOnce();
    });

    makeStudioLights(this.scene, true);
    this.floor = new T.Mesh(
      new T.PlaneGeometry(18, 18),
      new T.ShadowMaterial({ opacity: 0.24, color: 0x43263e })
    );
    this.floor.rotation.x = -Math.PI / 2;
    this.floor.position.y = -0.012;
    this.floor.receiveShadow = true;
    this.scene.add(this.floor);
    this.shadows = [makeContactShadow(1, 1.3, 0.39), makeContactShadow(1, 1.3, 0.39)];
    this.shadows.forEach((s) => this.scene.add(s));

    this.rig = null;
    this.settings = null;
    this.action = 'Idle';
    this.improvise = true;
    this.running = false;
    this.active = false;
    this.t = 0;
    this.lastTs = performance.now();
    this.rafId = 0;
    this.vec = new T.Vector3();
    this.resizeObserver = new ResizeObserver(() => this.resize());
    this.resizeObserver.observe(container);
    this.resize();
    this._loop = this._loop.bind(this);
  }

  setRunning(on) {
    this.running = on;
    if (on && this.active && !this.rafId) {
      this.lastTs = performance.now();
      this.rafId = requestAnimationFrame(this._loop);
    } else if (!on && this.rafId) {
      cancelAnimationFrame(this.rafId);
      this.rafId = 0;
    }
  }

  setActive(on) {
    this.active = on;
    if (on) {
      this.resize();
      this.lastTs = performance.now();
      this.renderOnce();
      if (this.running && !this.rafId) this.rafId = requestAnimationFrame(this._loop);
    } else if (this.rafId) {
      cancelAnimationFrame(this.rafId);
      this.rafId = 0;
    }
  }

  resize() {
    const w = Math.max(1, this.container.clientWidth);
    const h = Math.max(1, this.container.clientHeight);
    if (w !== this._lastW || h !== this._lastH) {
      this._lastW = w;
      this._lastH = h;
      this.renderer.setSize(w, h, false);
      this.camera.aspect = w / h;
      this.camera.updateProjectionMatrix();
    }
    if (this.active) this.renderOnce();
  }

  setSettings(settings, rebuildMesh = true) {
    this.settings = { ...settings };
    if (rebuildMesh || !this.rig) {
      const next = character(this.settings);
      if (this.rig) {
        this.scene.remove(this.rig.root);
        dispose(this.rig.root);
      }
      this.rig = next;
      this.scene.add(this.rig.root);
      if (!this._hasCameraInit) {
        this._hasCameraInit = true;
        this.setCameraPreset('three_quarter_left');
      }
    }
    this.renderOnce();
  }

  _motionParams() {
    const p = { ...this.rig.p };
    for (const [k, v] of Object.entries(this.settings || {})) {
      if (typeof v === 'number') p[k] = v / 100;
    }
    return p;
  }

  setCameraPreset(preset) {
    if (!this.rig) return;
    const headY = this.rig.hipY + this.rig.trunk + 0.14 + 0.616 * this.rig.headSize;
    const totalH = Math.max(3.8, headY + 1.12 * this.rig.headSize);
    const bodyY = totalH * 0.48;
    const dist = totalH * 2.68;
    const faceY = headY + 0.05 * this.rig.headSize;
    const faceDist = this.rig.headSize * 5.25;

    const presets = {
      front: { pos: [0, bodyY + 0.12, dist], target: [0, bodyY, 0] },
      three_quarter_left: { pos: [dist * 0.46, bodyY + 0.2, dist * 0.88], target: [0, bodyY, 0] },
      left_profile: { pos: [dist, bodyY + 0.1, 0.02], target: [0, bodyY, 0] },
      back: { pos: [0, bodyY + 0.12, -dist], target: [0, bodyY, 0] },
      right_profile: { pos: [-dist, bodyY + 0.1, 0.02], target: [0, bodyY, 0] },
      face_closeup: { pos: [faceDist * 0.16, faceY + 0.03, faceDist], target: [0, faceY, 0] },
    };
    const cfg = presets[preset] || presets.three_quarter_left;
    this.controls.target.set(...cfg.target);
    this.camera.position.set(...cfg.pos);
    this.controls.update();
    this.renderOnce();
  }

  renderOnce() {
    if (!this.rig) return;
    pose(this.rig, this.t, this.action, this.improvise, this._motionParams());
    this.rig.root.updateMatrixWorld(true);
    this.rig.legs.forEach(({ ankle }, i) => {
      ankle.getWorldPosition(this.vec);
      this.shadows[i].position.set(this.vec.x, 0.003, this.vec.z + 0.07);
      this.shadows[i].material.opacity = 0.42 * clamp(1 - (this.vec.y - this.rig.ankleH) * 3);
    });
    this.renderer.render(this.scene, this.camera);
  }

  _loop(now) {
    if (!this.active || !this.running) {
      this.rafId = 0;
      return;
    }
    this.rafId = requestAnimationFrame(this._loop);
    const dt = Math.min(0.05, Math.max(0, (now - this.lastTs) / 1000));
    this.lastTs = now;
    if (!this.rig) return;
    const spd = 0.1 + (this.settings?.speed ?? 45) * 0.02;
    this.t += dt * spd;
    this.controls.update();
    this.renderOnce();
  }

  capturePngDataUrl(transparent = true) {
    if (!this.rig) return null;
    if (transparent) {
      this.floor.visible = false;
      this.shadows.forEach((s) => (s.visible = false));
    }
    this.renderOnce();
    const url = this.renderer.domElement.toDataURL('image/png');
    if (transparent) {
      this.floor.visible = true;
      this.shadows.forEach((s) => (s.visible = true));
      this.renderOnce();
    }
    return url;
  }

  /**
   * Capture crisp 6-angle turnaround renders (Front, 3/4 Left, Left Profile,
   * Back, Right Profile, Face Close-up) with clean neutral light background
   * so human reviewers & Neon High visual QA subagents can inspect every side.
   */
  captureTurnaround(angles = ['front', 'three_quarter_left', 'left_profile', 'back', 'right_profile', 'face_closeup']) {
    if (!this.rig) return [];
    const prevRun = this.running;
    const prevImprov = this.improvise;
    const prevT = this.t;
    const prevPos = this.camera.position.clone();
    const prevTarget = this.controls.target.clone();
    const prevBg = this.scene.background;
    const prevSize = new T.Vector2();
    this.renderer.getSize(prevSize);

    this.running = false;
    this.improvise = false;
    this.t = 0;
    this.scene.background = new T.Color(0xf6f0e7);
    this.renderer.setSize(720, 840, false);
    this.camera.aspect = 720 / 840;
    this.camera.updateProjectionMatrix();

    const results = [];
    for (const angle of angles) {
      this.setCameraPreset(angle);
      this.renderOnce();
      results.push({ angle, dataUrl: this.renderer.domElement.toDataURL('image/png') });
    }

    this.scene.background = prevBg;
    this.renderer.setSize(Math.max(1, prevSize.x), Math.max(1, prevSize.y), false);
    this.camera.aspect = Math.max(1, prevSize.x) / Math.max(1, prevSize.y);
    this.camera.updateProjectionMatrix();
    this.camera.position.copy(prevPos);
    this.controls.target.copy(prevTarget);
    this.controls.update();
    this.t = prevT;
    this.improvise = prevImprov;
    this.running = prevRun;
    this.renderOnce();
    return results;
  }

  async exportGlbBlob() {
    if (!this.settings) throw new Error('No character loaded');
    const copy = character(this.settings);
    try {
      const animations = clips(copy, copy.p);
      pose(copy, 0);
      const exportScene = new T.Scene();
      exportScene.add(copy.root);
      for (const node of [...copy.root.children]) {
        if (node.isSkinnedMesh) exportScene.add(node);
      }
      copy.root = exportScene;
      const data = await new GLTFExporter().parseAsync(exportScene, { binary: true, animations });
      return new Blob([data], { type: 'model/gltf-binary' });
    } finally {
      dispose(copy.root);
    }
  }
}

// ============================================================================
// 2. FacialStage (Dedicated 52-ARKit Close-Up Portrait Acting Studio)
// ============================================================================

export class FacialStage {
  constructor(container) {
    this.container = container;
    this.scene = new T.Scene();
    this.camera = new T.PerspectiveCamera(24, 1, 0.05, 40);
    this.renderer = new T.WebGLRenderer({ antialias: true, alpha: true, preserveDrawingBuffer: true });
    this.renderer.setPixelRatio(Math.min(2, window.devicePixelRatio || 1));
    container.replaceChildren(this.renderer.domElement);

    this.controls = new OrbitControls(this.camera, this.renderer.domElement);
    this.controls.enablePan = false;
    this.controls.enableDamping = false;
    this.controls.addEventListener('change', () => {
      if (this.active) this.renderOnce();
    });
    makeStudioLights(this.scene, true);

    this.rig = null;
    this.expression = {};
    this.headStretch = 0;
    this.active = false;
    this.resizeObserver = new ResizeObserver(() => this.resize());
    this.resizeObserver.observe(container);
    this.resize();
  }

  setActive(on) {
    this.active = on;
    if (on) {
      this.resize();
      this.renderOnce();
    }
  }

  resize() {
    const w = Math.max(1, this.container.clientWidth);
    const h = Math.max(1, this.container.clientHeight);
    if (w !== this._lastW || h !== this._lastH) {
      this._lastW = w;
      this._lastH = h;
      this.renderer.setSize(w, h, false);
      this.camera.aspect = w / h;
      this.camera.updateProjectionMatrix();
    }
    if (this.active) this.renderOnce();
  }

  setCharacter(settings) {
    if (this.rig) {
      this.scene.remove(this.rig.root);
      dispose(this.rig.root);
    }
    this.rig = character(settings);
    this.scene.add(this.rig.root);
    const headY = this.rig.hipY + this.rig.trunk + 0.14 + 0.616 * this.rig.headSize;
    const faceY = headY + 0.05 * this.rig.headSize;
    const dist = this.rig.headSize * 5.1;
    this.controls.target.set(0, faceY, 0);
    this.camera.position.set(dist * 0.14, faceY + 0.03, dist);
    this.controls.update();
    this.renderOnce();
  }

  setExpression(expr, stretch = 0) {
    this.expression = { ...(expr || {}) };
    this.headStretch = clamp(stretch || 0, -0.1, 0.14);
    this.renderOnce();
  }

  renderOnce() {
    if (!this.rig) return;
    pose(this.rig, 0, 'Idle', false, this.rig.p);
    perform(this.rig, this.expression, this.headStretch);
    this.rig.root.updateMatrixWorld(true);
    this.renderer.render(this.scene, this.camera);
  }
}

// ============================================================================
// 3. FilmStage (Multi-Actor + Papercraft GLB Props/Envs + Choreography + Facial)
// ============================================================================

export class FilmStage {
  constructor(container, showGrid = false) {
    this.container = container;
    this.showGrid = showGrid;
    this.scene = new T.Scene();
    this.scene.background = new T.Color(0x181c26);
    this.camera = new T.PerspectiveCamera(34, 16 / 9, 0.05, 220);
    this.camera.filmGauge = 36;
    this.camera.position.set(0, 2.2, 7.6);
    this.renderer = new T.WebGLRenderer({ antialias: true, preserveDrawingBuffer: true });
    this.renderer.setPixelRatio(Math.min(2, window.devicePixelRatio || 1));
    this.renderer.shadowMap.enabled = true;
    this.renderer.shadowMap.type = T.PCFShadowMap;
    container.replaceChildren(this.renderer.domElement);

    this.controls = new OrbitControls(this.camera, this.renderer.domElement);
    this.controls.enableDamping = false;
    this.controls.target.set(0, 1.85, 0);
    this.camera.position.set(0, 2.85, 11.4);
    this.controls.update();
    this.controls.addEventListener('change', () => {
      if (this.active && !this.offline) this.renderer.render(this.scene, this.camera);
    });

    this.lights = makeStudioLights(this.scene, true);
    const floorMat = new T.MeshStandardMaterial({ color: 0xe9dfd2, roughness: 0.94 });
    this.floor = new T.Mesh(new T.PlaneGeometry(32, 32), floorMat);
    this.floor.rotation.x = -Math.PI / 2;
    this.floor.receiveShadow = true;
    this.scene.add(this.floor);

    this.grid = new T.GridHelper(16, 16, 0x8b6eff, 0xbab0a2);
    this.grid.position.y = 0.004;
    this.grid.visible = showGrid;
    this.scene.add(this.grid);

    this.terrainGroup = null;
    this.atmosphereGroup = null;
    this.skidEffects = null;
    this.terrainSpec = null;
    this.sceneData = null;
    this.stageGroup = new T.Group();
    this.scene.add(this.stageGroup);
    this.overlayGroup = new T.Group();
    this.scene.add(this.overlayGroup);

    this.loader = new GLTFLoader();
    this.actors = new Map(); // charId -> { rig, holder }
    this.props = new Map();  // objId -> { group, mixer, clips, basePlacement }
    this.shot = null;
    this.fps = 24;
    this.frame = 0;
    this.autoCamera = true;
    this.active = false;
    this._tmpVec = new T.Vector3();
    this._tmpQuat = new T.Quaternion();
    this._tmpEuler = new T.Euler();

    this.resizeObserver = new ResizeObserver(() => this.resize());
    this.resizeObserver.observe(container);
    this.resize();
  }

  setActive(on) {
    this.active = on;
    if (on) {
      this.resize();
      this.renderer.render(this.scene, this.camera);
    }
  }

  resize() {
    let w = Math.max(1, this.container.clientWidth);
    let h = Math.max(1, this.container.clientHeight);
    if (this.filmAspect && !this.offline) {
      w = Math.max(1, Math.min(w, Math.round(h * this.filmAspect)));
      h = Math.max(1, Math.min(h, Math.round(w / this.filmAspect)));
    }
    if (w !== this._lastW || h !== this._lastH) {
      this._lastW = w;
      this._lastH = h;
      this.renderer.setSize(w, h, false);
      this.camera.aspect = w / h;
      this.camera.updateProjectionMatrix();
    }
    if (this.active) this.renderer.render(this.scene, this.camera);
  }

  resetCamera() {
    this.controls.target.set(0, 1.85, 0);
    this.camera.position.set(0, 2.85, 11.4);
    this.controls.update();
    this.renderer.render(this.scene, this.camera);
  }

  disposeSkidEffects() {
    if (!this.skidEffects) return;
    this.scene.remove(this.skidEffects.group);
    this.skidEffects.dispose();
    this.skidEffects = null;
  }

  async loadShot(project, shot, fps = 24, sceneData = null, aspect = null) {
    const loadToken = this.loadToken = Symbol();
    const [width, height] = String(aspect).split(':').map(Number);
    this.filmAspect = width > 0 && height > 0 ? width / height : null;
    if (!this.offline) this.resize();
    this.shot = shot;
    this.fps = fps || 24;
    this.sceneData = sceneData || null;
    this.terrainSpec = sceneData?.terrain || null;
    this.groundAt = this.terrainSpec ? (x,z) => evaluateTerrainHeight(this.terrainSpec, x, z) : () => 0;

    // Clear previous procedural terrain, atmosphere & skid surface effects
    this.soleShadows = null;
    this.disposeSkidEffects();
    if (this.terrainGroup) {
      this.scene.remove(this.terrainGroup);
      dispose(this.terrainGroup);
      this.terrainGroup = null;
    }
    if (this.atmosphereGroup) {
      this.scene.remove(this.atmosphereGroup);
      dispose(this.atmosphereGroup);
      this.atmosphereGroup = null;
    }

    this.water = null;
    if (this.terrainSpec) {
      this.floor.visible = false;
      this.terrainGroup = buildTerrainGroup(this.terrainSpec, sceneData.water_level);
      this.water = createWater(this.terrainSpec, sceneData.water_level);
      if (this.water) this.terrainGroup.add(this.water);
      this.scene.add(this.terrainGroup);
      this.atmosphereGroup = buildAtmosphereGroup(this.terrainSpec, this.scene, this.lights, sceneData.water_level);
      this.scene.add(this.atmosphereGroup);
    } else {
      this.floor.visible = true;
      applyLightingMood(this.scene, this.lights, sceneData?.lighting_mood || '');
      if (shot?.background_hex && !/(night|moon|dark|midnight|noir|cliff)/i.test(sceneData?.lighting_mood || '')) {
        this.scene.background = new T.Color(shot.background_hex);
      }
    }

    // Clear previous stage
    for (const { rig, holder } of this.actors.values()) {
      this.stageGroup.remove(holder);
      dispose(rig.root);
    }
    this.actors.clear();
    for (const { group } of this.props.values()) {
      this.stageGroup.remove(group);
      dispose(group);
    }
    this.props.clear();
    this.overlayGroup.clear();

    if (!project || !shot) return;

    // 1. Spawn cast human characters (supports optional sewn `wardrobe_specs` & extended `hair_style`)
    const castIds = new Set(shot.cast_character_ids || []);
    for (const a of shot.choreography?.actors || []) castIds.add(a.actor_id);
    let fallbackX = -1.1;
    for (const cid of castIds) {
      const rec = project.characters.find((c) => c.id === cid);
      if (!rec && this.offline) throw new Error('Missing cast member ' + cid);
      if (!rec) continue;
      const rig = buildFilmRig(rec);
      if (this.terrainSpec) shapeCastLighting(rig.root, this.lights, this.scene.background);
      const holder = new T.Group();
      holder.name = 'Actor_' + cid;
      holder.add(rig.root);
      holder.position.set(fallbackX, 0, 0.4);
      fallbackX += 2.2;
      this.stageGroup.add(holder);
      this.actors.set(cid, { rig, holder });
    }

    this.soleShadows=addSoleShadows(this.terrainGroup, this.actors);

    // Bake deterministic terrain skid effects only for directed `actorPlan.stops` on suitable terrain
    this.skidEffects = createSkidEffects({
      shot,
      fps: this.fps,
      terrainSpec: this.terrainSpec,
      sceneData: this.sceneData,
      actors: this.actors,
      groundAt: this.groundAt,
      sampleActorPose: ({ actorPlan, frame, rig, holder }) =>
        animateActor({ actorPlan, facialTrack: null, frame, fps: this.fps, rig, holder, groundAt: this.groundAt }),
    });
    if (this.skidEffects) this.scene.add(this.skidEffects.group);

    // Interactive previews may show the cast during loading. Offline renders wait for every asset.
    if (this.active && shot.prop_placements?.length && !this.offline) this.evaluateFrame(this.frame);

    // 2. Load Papercraft GLB props & environments in parallel (with latest custom textures!)
    await Promise.all(
      (shot.prop_placements || []).map(async (pl) => {
        const objRec = project.objects.find((o) => o.id === pl.object_id);
        if (!objRec && this.offline) throw new Error('Missing placed object ' + pl.object_id);
        if (!objRec) return;
        const url = `/api/projects/${encodeURIComponent(project.id)}/objects/${encodeURIComponent(objRec.id)}/model.glb?v=${objRec.texture_revision}`;
        try {
          const gltf = await this.loader.loadAsync(url);
          if (loadToken !== this.loadToken) {
            dispose(gltf.scene);
            return;
          }
          const group = new T.Group();
          group.name = 'Prop_' + objRec.id;
          gltf.scene.traverse((n) => {
            if (n.isMesh) {
              n.castShadow = true;
              n.receiveShadow = true;
            }
          });
          const localBox = new T.Box3().setFromObject(gltf.scene);
          const height = Math.max(0.25, localBox.max.y - localBox.min.y);
          group.add(gltf.scene);
          prepareProp({ group, object: objRec, placement: pl });
          group.position.set(...pl.position);
          group.rotation.set(pl.rotation_deg[0] * DEG, pl.rotation_deg[1] * DEG, pl.rotation_deg[2] * DEG);
          group.scale.set(...pl.scale);
          this.stageGroup.add(group);
          let mixer = null;
          if (gltf.animations && gltf.animations.length) {
            mixer = new T.AnimationMixer(gltf.scene);
            const clip =
              gltf.animations.find((c) => c.name === pl.active_clip) || gltf.animations[0];
            if (clip) mixer.clipAction(clip).play();
          }
          this.props.set(objRec.id, { group, mixer, basePlacement: pl, title: objRec.title || objRec.id, height });
        } catch (err) {
          if (this.offline) throw new Error('Unable to load ' + objRec.id + ': ' + err.message, {cause:err});
          console.warn('Could not load GLB for', objRec.id, err);
        }
      })
    );

    if (loadToken !== this.loadToken) return;

    // 3. Draw choreography waypoint paths when grid/choreography view is enabled
    if (this.showGrid && shot.choreography?.actors) {
      const colors = [0x8b6eff, 0x34c3a4, 0xf5a65b, 0xfa674b];
      shot.choreography.actors.forEach((act, idx) => {
        const pts = (act.waypoints || []).map((w) => {
          const groundY = this.terrainSpec
            ? evaluateTerrainHeight(this.terrainSpec, w.position[0], w.position[2])
            : 0;
          return new T.Vector3(w.position[0], groundY + w.position[1] + 0.05, w.position[2]);
        });
        if (pts.length >= 2) {
          const geo = new T.BufferGeometry().setFromPoints(pts);
          const line = new T.Line(geo, new T.LineBasicMaterial({ color: colors[idx % colors.length] }));
          this.overlayGroup.add(line);
        }
        for (const p of pts) {
          const marker = new T.Mesh(
            new T.CylinderGeometry(0.11, 0.11, 0.03, 18),
            new T.MeshBasicMaterial({ color: colors[idx % colors.length] })
          );
          marker.position.copy(p);
          this.overlayGroup.add(marker);
        }
      });
    }

    if (!this.offline) this.evaluateFrame(this.frame);
  }

  evaluateFrame(frame) {
    this.frame = frame;
    if (!this.shot) return;
    const tSec = frame / Math.max(1, this.fps);
    const choreo = this.shot.choreography;
    if (this.water) this.water.material.uniforms.uTime.value = tSec;
    updateTerrain(this.terrainGroup, tSec);
    updateTerrain(this.atmosphereGroup, tSec);
    const groundAt = this.groundAt;

    // 1. Evaluate actors (blocking + action clip + pose_offsets + 52-ARKit facial acting)
    for (const [cid, { rig, holder }] of this.actors.entries()) {
      const actorPlan = choreo?.actors?.find((a) => a.actor_id === cid);
      const facialTrack = this.shot.facial_tracks?.find(ft => ft.character_id === cid);
      animateActor({ actorPlan, facialTrack, frame, fps: this.fps, rig, holder, groundAt });
    }
    if (this.skidEffects) this.skidEffects.update(frame);

    // 2. Evaluate props (default placement, GLB clip time, OR physical hand attachment!)
    for (const [objId, { group, mixer, basePlacement, title, height }] of this.props.entries()) {
      if (mixer) mixer.setTime(tSec);

      animateProp({ group, objectId: objId, placement: basePlacement, choreo, frame, fps: this.fps, groundAt });

      // Check prop interactions from choreography
      const interactions = (choreo?.prop_interactions || []).filter((pi) => pi.prop_id === objId);
      const holding = interactions.find(
        (pi) =>
          ['grasp', 'carry', 'use', 'hand_off'].includes(pi.phase) &&
          frame >= pi.start_frame &&
          frame < pi.end_frame
      );
      if (holding && this.actors.has(holding.actor_id)) {
        const { rig, holder } = this.actors.get(holding.actor_id);
        const wristName = holding.hand === 'left_hand' ? 'Wrist1' : 'Wrist-1';
        const wrist = rig.root.getObjectByName(wristName);
        if (wrist) {
          wrist.getWorldPosition(this._tmpVec);
          wrist.getWorldQuaternion(this._tmpQuat);
          const rot = holding.attach_rotation_deg || [0, 0, 0];
          const isHangingProp = /lantern|bucket|basket|pail|bag|bell/i.test(title || '');
          if (isHangingProp) {
            // Hang carried lanterns/buckets upright by their top bail handle from the palm grip.
            const palmOffset = new T.Vector3(0, -0.15, 0.03).applyQuaternion(this._tmpQuat);
            const gripPos = this._tmpVec.clone().add(palmOffset);
            const propH = (height || 0.68) * (group.scale.y || 1);
            const sway = Math.sin(tSec * 2.6) * 0.06;
            group.position.set(gripPos.x, gripPos.y - propH * 0.88, gripPos.z);
            group.rotation.set(
              rot[0] * DEG + sway * 0.5,
              holder.rotation.y + rot[1] * DEG,
              rot[2] * DEG + sway
            );
          } else {
            const off = holding.attach_offset || [0, -0.2, 0.08];
            const localOff = new T.Vector3(off[0], off[1], off[2]).applyQuaternion(this._tmpQuat);
            group.position.copy(this._tmpVec).add(localOff);
            group.quaternion.copy(this._tmpQuat);
            this._tmpEuler.set(rot[0] * DEG, rot[1] * DEG, rot[2] * DEG);
            group.quaternion.multiply(new T.Quaternion().setFromEuler(this._tmpEuler));
          }
        }
      } else {
        // Check if released/placed earlier in the shot -> stay at last world_target_position
        const placed = [...interactions]
          .filter((pi) => ['place', 'release'].includes(pi.phase) && frame >= pi.start_frame && pi.world_target_position)
          .sort((a, b) => b.start_frame - a.start_frame)[0];
        if (placed) {
          group.position.set(...placed.world_target_position);
          if (placed.world_target_rotation_deg) {
            group.rotation.set(
              placed.world_target_rotation_deg[0] * DEG,
              placed.world_target_rotation_deg[1] * DEG,
              placed.world_target_rotation_deg[2] * DEG
            );
          }
        }
      }
    }

    // 3. Evaluate camera cues if autoCamera is enabled
    if (this.autoCamera && choreo?.camera_cues?.length) {
      directCamera({
        camera: this.camera, controls: this.controls, cues: choreo.camera_cues,
        frame, fps: this.fps, actors: this.actors, groundAt: this.terrainSpec ? groundAt : null,
      });
    }

    this.soleShadows?.(this.camera);
    this.renderer.render(this.scene, this.camera);
  }
}

// ============================================================================
// 4. ObjectStage (Papercraft GLB Preview + Live Textured UV Map Hot-Reload)
// ============================================================================

export class ObjectStage {
  constructor(container) {
    this.container = container;
    this.scene = new T.Scene();
    this.camera = new T.PerspectiveCamera(32, 1, 0.05, 100);
    this.renderer = new T.WebGLRenderer({ antialias: true, alpha: true, preserveDrawingBuffer: true });
    this.renderer.setPixelRatio(Math.min(2, window.devicePixelRatio || 1));
    this.renderer.shadowMap.enabled = true;
    container.replaceChildren(this.renderer.domElement);

    this.controls = new OrbitControls(this.camera, this.renderer.domElement);
    this.controls.enableDamping = false;
    this.controls.addEventListener('change', () => {
      if (this.active) this.renderer.render(this.scene, this.camera);
    });
    makeStudioLights(this.scene, true);

    this.floor = new T.Mesh(
      new T.PlaneGeometry(16, 16),
      new T.ShadowMaterial({ opacity: 0.22, color: 0x3b2c38 })
    );
    this.floor.rotation.x = -Math.PI / 2;
    this.floor.receiveShadow = true;
    this.scene.add(this.floor);

    this.loader = new GLTFLoader();
    this.modelRoot = null;
    this.mixer = null;
    this.clips = [];
    this.activeAction = null;
    this.active = false;
    this.rafId = 0;
    this.lastTs = performance.now();

    this.resizeObserver = new ResizeObserver(() => this.resize());
    this.resizeObserver.observe(container);
    this.resize();
    this._loop = this._loop.bind(this);
  }

  setActive(on) {
    this.active = on;
    if (on) {
      this.resize();
      this.lastTs = performance.now();
      this.renderer.render(this.scene, this.camera);
    } else if (this.rafId) {
      cancelAnimationFrame(this.rafId);
      this.rafId = 0;
    }
  }

  resize() {
    const w = Math.max(1, this.container.clientWidth);
    const h = Math.max(1, this.container.clientHeight);
    if (w !== this._lastW || h !== this._lastH) {
      this._lastW = w;
      this._lastH = h;
      this.renderer.setSize(w, h, false);
      this.camera.aspect = w / h;
      this.camera.updateProjectionMatrix();
    }
    if (this.active) this.renderer.render(this.scene, this.camera);
  }

  async loadGlb(url) {
    const gltf = await this.loader.loadAsync(url);
    if (this.modelRoot) {
      this.scene.remove(this.modelRoot);
      dispose(this.modelRoot);
    }
    this.modelRoot = gltf.scene;
    this.modelRoot.traverse((n) => {
      if (n.isMesh) {
        n.castShadow = true;
        n.receiveShadow = true;
      }
    });
    this.scene.add(this.modelRoot);

    const box = new T.Box3().setFromObject(this.modelRoot);
    const size = box.getSize(new T.Vector3());
    const center = box.getCenter(new T.Vector3());
    const maxDim = Math.max(size.x, size.y, size.z, 0.5);
    this.controls.target.copy(center);
    this.camera.position.set(center.x + maxDim * 1.35, center.y + maxDim * 0.75, center.z + maxDim * 2.1);
    this.controls.update();

    this.clips = gltf.animations || [];
    this.mixer = this.clips.length ? new T.AnimationMixer(this.modelRoot) : null;
    this.playClip(this.clips[0]?.name || null);
    this.renderer.render(this.scene, this.camera);
    return this.clips.map((c) => c.name);
  }

  playClip(name) {
    if (!this.mixer) return;
    this.mixer.stopAllAction();
    const clip = this.clips.find((c) => c.name === name) || this.clips[0];
    if (clip) {
      this.activeAction = this.mixer.clipAction(clip);
      this.activeAction.play();
    }
  }

  _loop(now) {
    if (!this.active) {
      this.rafId = 0;
      return;
    }
    this.rafId = requestAnimationFrame(this._loop);
    const dt = Math.min(0.05, Math.max(0, (now - this.lastTs) / 1000));
    this.lastTs = now;
    if (this.mixer) this.mixer.update(dt);
    this.controls.update();
    this.renderer.render(this.scene, this.camera);
  }
}

export { ARKIT_CHANNELS };
