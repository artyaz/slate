// Slate Filmmaking & Papercraft Web Studio UI Controller.
// Orchestrates all 5 workspaces against the Laravel Rust backend API.

import { api } from './api.mjs';
import { operateCamera } from './camera-operator.mjs';
import { analyzeCameraSegments } from './cinematography.mjs';
import { evaluateTerrainHeight } from './terrain.mjs';
import { actingBrief, actorStart, cameraBrief, describeSet } from './shot-direction.mjs';
import { CharacterStage, FacialStage, FilmStage, ObjectStage, evaluateFacialTrack } from './stage3d.mjs';
import { sections, defaults, normalize, shuffle, pick } from '/papercraft/studio/design.mjs';
import { families as ARKIT_FAMILIES } from '/papercraft/studio/expressions.mjs';
import { actions as STUDIO_ACTIONS } from '/papercraft/studio/motion.mjs';

const $ = (sel) => document.querySelector(sel);
const $$ = (sel) => Array.from(document.querySelectorAll(sel));
const el = (tag, cls = '', text = '') => {
  const n = document.createElement(tag);
  if (cls) n.className = cls;
  if (text !== '') n.textContent = text;
  return n;
};

let toastTimer;
function toast(msg, isError = false) {
  clearTimeout(toastTimer);
  const t = $('#toast');
  t.textContent = msg;
  t.style.borderColor = isError ? '#f06565' : '#8b6eff';
  t.hidden = false;
  toastTimer = setTimeout(() => (t.hidden = true), 3800);
}

const FACIAL_PRESETS = {
  Neutral: { expr: {}, stretch: 0 },
  'Warm Smile': {
    expr: { mouthSmileLeft: 0.85, mouthSmileRight: 0.82, cheekSquintLeft: 0.55, cheekSquintRight: 0.52, browOuterUpLeft: 0.25, browOuterUpRight: 0.25 },
    stretch: 0.02,
  },
  'Crooked Wink': {
    expr: { jawOpen: 0.2, eyeBlinkLeft: 1.0, mouthSmileLeft: 0.95, mouthDimpleLeft: 0.5, browOuterUpRight: 0.9 },
    stretch: 0.03,
  },
  'Shocked Gasp': {
    expr: { jawOpen: 0.85, mouthFunnel: 0.65, eyeWideLeft: 0.92, eyeWideRight: 0.92, browInnerUp: 0.9, browOuterUpLeft: 0.72, browOuterUpRight: 0.72 },
    stretch: 0.1,
  },
  'Skeptical': {
    expr: { browDownLeft: 0.72, browOuterUpRight: 0.78, eyeSquintLeft: 0.42, mouthPressLeft: 0.5, mouthRight: 0.35 },
    stretch: -0.02,
  },
  'Soft Worry': {
    expr: { browInnerUp: 0.85, mouthFrownLeft: 0.6, mouthFrownRight: 0.58, mouthShrugLower: 0.45, eyeLookDownLeft: 0.35, eyeLookDownRight: 0.35 },
    stretch: -0.03,
  },
  'Playful Grin': {
    expr: { jawOpen: 0.45, mouthSmileLeft: 0.9, mouthSmileRight: 0.7, cheekSquintLeft: 0.5, noseSneerLeft: 0.25, tongueOut: 0.45 },
    stretch: 0.04,
  },
  'Focused Look': {
    expr: { browDownLeft: 0.48, browDownRight: 0.48, eyeSquintLeft: 0.38, eyeSquintRight: 0.38, eyeLookOutLeft: 0.42, eyeLookInRight: 0.42 },
    stretch: 0,
  },
  'Speech "Ooh"': {
    expr: { jawOpen: 0.42, mouthFunnel: 0.82, mouthPucker: 0.55, browInnerUp: 0.2 },
    stretch: 0.02,
  },
};

const state = {
  tab: 'movies',
  projects: [],
  project: null,
  activeMovieId: null,
  activeShotId: null,
  activeCharId: null,
  activeObjId: null,

  // Movie playback
  movieFrame: 0,
  moviePlaying: false,

  // Person generator editor state
  charTab: 'Body',
  charDraft: { name: 'Milo', settings: { ...defaults } },
  charUndo: [],
  charRedo: [],
  charSavedSnap: '',

  // Facial acting editor state
  facialCharId: null,
  facialBeatIdx: 0,
  facialPlaying: false,
  facialFrame: 0,

  // Choreography editor state
  choreoActorIdx: 0,
  choreoPlaying: false,
  choreoFrame: 0,

  // Object UV workshop state
  uvView: 'uv-template.png',
};

// Lazy-instantiated Three.js WebGL2 stages (only created when their tab is opened
// so initial boot stays fast and GPU memory stays minimal).
let _movieStage = null;
let _charStage = null;
let _facialStage = null;
let _choreoStage = null;
let _objStage = null;

function getMovieStage() {
  if (!_movieStage) _movieStage = new FilmStage($('#movieViewport'), false);
  return _movieStage;
}
function getCharStage() {
  if (!_charStage) _charStage = new CharacterStage($('#charViewport'));
  return _charStage;
}
function getFacialStage() {
  if (!_facialStage) _facialStage = new FacialStage($('#facialViewport'));
  return _facialStage;
}
function getChoreoStage() {
  if (!_choreoStage) _choreoStage = new FilmStage($('#choreoViewport'), true);
  return _choreoStage;
}
function getObjStage() {
  if (!_objStage) _objStage = new ObjectStage($('#objectViewport'));
  return _objStage;
}

// ============================================================================
// Helpers for Active Movie / Shot / Character / Object
// ============================================================================

function getActiveMovie() {
  if (!state.project?.movies?.length) return null;
  return state.project.movies.find((m) => m.id === state.activeMovieId) || state.project.movies[0];
}

function getAllShots(movie) {
  if (!movie) return [];
  const out = [];
  for (const act of movie.acts || []) {
    for (const scene of act.scenes || []) {
      for (const shot of scene.shots || []) {
        out.push({ act, scene, shot });
      }
    }
  }
  return out;
}

function getActiveShotEntry() {
  const shots = getAllShots(getActiveMovie());
  if (!shots.length) return null;
  return shots.find((e) => e.shot.id === state.activeShotId) || shots[0];
}

function getActiveCharacter() {
  if (!state.project?.characters?.length) return null;
  return state.project.characters.find((c) => c.id === state.activeCharId) || state.project.characters[0];
}

function getActiveObject() {
  if (!state.project?.objects?.length) return null;
  return state.project.objects.find((o) => o.id === state.activeObjId) || state.project.objects[0];
}

function switchTab(nextTab) {
  state.tab = nextTab;
  for (const btn of $$('.tab-btn')) {
    btn.setAttribute('aria-selected', String(btn.dataset.tab === nextTab));
  }
  for (const ws of $$('.workspace')) {
    ws.classList.toggle('active', ws.id === `ws-${nextTab}`);
  }
  _movieStage?.setActive(nextTab === 'movies');
  _charStage?.setActive(nextTab === 'characters');
  _facialStage?.setActive(nextTab === 'facial');
  _choreoStage?.setActive(nextTab === 'choreography');
  _objStage?.setActive(nextTab === 'objects');

  if (nextTab === 'movies') {
    getMovieStage().setActive(true);
    refreshMovieStage();
  }
  if (nextTab === 'characters') {
    const cs = getCharStage();
    cs.setActive(true);
    cs.setSettings(state.charDraft.settings, !cs.rig);
  }
  if (nextTab === 'facial') {
    getFacialStage().setActive(true);
    refreshFacialWorkspace();
  }
  if (nextTab === 'choreography') {
    getChoreoStage().setActive(true);
    refreshChoreographyWorkspace();
  }
  if (nextTab === 'objects') {
    getObjStage().setActive(true);
    refreshObjectWorkshop();
  }
}

for (const btn of $$('.tab-btn')) {
  btn.onclick = () => switchTab(btn.dataset.tab);
}

// ============================================================================
// Project Loading & Switching
// ============================================================================

async function loadProjectsAndSelect(selectId = null) {
  const { projects } = await api.listProjects();
  state.projects = projects;
  const sel = $('#projectSelect');
  sel.replaceChildren();
  for (const p of projects) {
    sel.add(new Option(`${p.title} (${p.characters_count}c · ${p.objects_count}o)`, p.id));
  }
  const targetId = selectId || state.project?.id || projects[0]?.id;
  if (targetId) {
    sel.value = targetId;
    await openProject(targetId);
  }
}

async function openProject(projectId) {
  const { project } = await api.getProject(projectId);
  state.project = project;
  state.activeMovieId = project.movies[0]?.id || null;
  const firstShot = getAllShots(getActiveMovie())[0];
  state.activeShotId = firstShot?.shot?.id || null;
  state.activeCharId = project.characters[0]?.id || null;
  state.activeObjId = project.objects[0]?.id || null;
  state.facialCharId = state.activeCharId;
  state.choreoActorIdx = 0;
  state.choreoFrame = 0;
  state.choreoPlaying = false;
  $('#choreoPlayBtn').textContent = '▶ Play Blocking';

  loadCharDraftFromActive(false);
  renderAllUi();
  if (state.tab === 'movies') await refreshMovieStage();
  if (state.tab === 'choreography') await refreshChoreographyWorkspace();
  if (state.tab === 'characters') getCharStage().setSettings(state.charDraft.settings, true);
  if (state.tab === 'objects') await refreshObjectWorkshop();
}

$('#projectSelect').onchange = (e) => openProject(e.target.value);

$('#newProjectBtn').onclick = async () => {
  const title = prompt('New filmmaking project title:', 'Paper Skies Feature');
  if (!title || !title.trim()) return;
  try {
    const { project } = await api.createProject({ title: title.trim(), aspect_ratio: '16:9', fps: 24 });
    toast(`Created project "${project.title}"`);
    await loadProjectsAndSelect(project.id);
  } catch (err) {
    toast(err.message, true);
  }
};

function renderAllUi() {
  renderMovieTree();
  renderShotInspector();
  renderMovieTimeline();
  renderCastList();
  renderCharControls();
  renderObjectList();
}

// ============================================================================
// WORKSPACE 1: MOVIES & LONG-FORM TIMELINE
// ============================================================================

function renderMovieTree() {
  const box = $('#movieTree');
  box.replaceChildren();
  if (!state.project) return;
  for (const movie of state.project.movies || []) {
    const allShots = getAllShots(movie);
    const totalFrames = allShots.reduce((acc, s) => acc + (s.shot.duration_frames || 0), 0);
    const sec = (totalFrames / Math.max(1, movie.fps || 24)).toFixed(1);
    const card = el('div', 'card-item' + (movie.id === getActiveMovie()?.id ? ' active' : ''));
    const head = el('div', 'card-item-head');
    head.append(el('span', '', movie.title), el('span', 'badge', `${movie.aspect_ratio} · ${sec}s`));
    card.append(head, el('div', 'card-item-meta', movie.logline || 'Long-form animation cut'));
    card.onclick = () => {
      state.activeMovieId = movie.id;
      const first = getAllShots(movie)[0];
      state.activeShotId = first?.shot?.id || null;
      state.movieFrame = 0;
      renderMovieTree();
      renderShotInspector();
      renderMovieTimeline();
      refreshMovieStage();
    };
    box.append(card);

    if (movie.id === getActiveMovie()?.id) {
      for (const act of movie.acts || []) {
        const actHead = el('div', 'group-box');
        actHead.append(el('h3', '', act.title));
        for (const sc of act.scenes || []) {
          const scTitle = el('div', 'muted', sc.title);
          scTitle.style.marginBottom = '6px';
          actHead.append(scTitle);
          for (const sh of sc.shots || []) {
            const sItem = el('div', 'card-item' + (sh.id === getActiveShotEntry()?.shot?.id ? ' active' : ''));
            const sHead = el('div', 'card-item-head');
            sHead.append(
              el('span', '', sh.title),
              el('span', 'badge teal', `${(sh.duration_frames / (movie.fps || 24)).toFixed(1)}s`)
            );
            const badges = [];
            if (sh.choreography) badges.push(`Choreo (${sh.choreography.prop_interactions?.length || 0} pickups)`);
            if (sh.facial_tracks?.length) badges.push(`Facial (${sh.facial_tracks.length})`);
            if (sh.dialogue_cues?.length) badges.push(`Lines (${sh.dialogue_cues.length})`);
            sItem.append(sHead, el('div', 'card-item-meta', badges.join(' · ') || sh.notes || 'Ready for blocking'));
            sItem.onclick = (e) => {
              e.stopPropagation();
              state.activeShotId = sh.id;
              state.movieFrame = 0;
              renderMovieTree();
              renderShotInspector();
              renderMovieTimeline();
              refreshMovieStage();
            };
            actHead.append(sItem);
          }
        }
        box.append(actHead);
      }
    }
  }
}

async function refreshMovieStage() {
  const movie = getActiveMovie();
  const entry = getActiveShotEntry();
  if (!movie || !entry) return;
  const { shot } = entry;
  $('#movieShotBadge').textContent = shot.title;
  $('#movieScrubber').max = String(Math.max(0, shot.duration_frames - 1));
  $('#movieScrubber').value = String(Math.min(state.movieFrame, shot.duration_frames - 1));
  await getMovieStage().loadShot(state.project, shot, movie.fps, entry.scene, movie.aspect_ratio);
  updateMovieFrame(Math.min(state.movieFrame, shot.duration_frames - 1));
}

function updateMovieFrame(frame) {
  const movie = getActiveMovie();
  const entry = getActiveShotEntry();
  if (!movie || !entry) return;
  const fps = movie.fps || 24;
  const dur = entry.shot.duration_frames || 120;
  state.movieFrame = clampNum(frame, 0, dur - Number.EPSILON * dur);
  const displayedFrame = Math.floor(state.movieFrame);
  $('#movieScrubber').value = String(displayedFrame);
  const secs = state.movieFrame / fps;
  $('#movieTimecode').textContent = `${formatTc(secs)} · f${displayedFrame}`;
  $('#movieFrameLabel').textContent = `${displayedFrame} / ${dur}f (${(dur / fps).toFixed(1)}s)`;
  getMovieStage().evaluateFrame(state.movieFrame);

  // Subtitle overlay
  const activeDlg = (entry.shot.dialogue_cues || []).find(
    (d) => state.movieFrame >= d.start_frame && state.movieFrame <= d.end_frame
  );
  const sub = $('#movieSubtitle');
  if (activeDlg) {
    const spk = state.project.characters.find((c) => c.id === activeDlg.speaker_character_id)?.spec?.name || 'Actor';
    sub.textContent = `${spk}: “${activeDlg.text}”`;
    sub.hidden = false;
  } else {
    sub.hidden = true;
  }

  for (const ph of $$('#movieTimelineTracks .playhead-line')) {
    ph.style.left = `${(state.movieFrame / Math.max(1, dur)) * 100}%`;
  }
}

function renderMovieTimeline() {
  const dock = $('#movieTimelineTracks');
  dock.replaceChildren();
  const movie = getActiveMovie();
  const entry = getActiveShotEntry();
  if (!movie || !entry) return;
  const { shot } = entry;
  const dur = Math.max(1, shot.duration_frames);

  const addLane = (label, clipsData) => {
    const row = el('div', 'track-row');
    row.append(el('div', 'track-label', label));
    const lane = el('div', 'track-lane');
    for (const c of clipsData) {
      const chip = el('div', `track-clip ${c.cls}`, c.text);
      chip.style.left = `${(c.start / dur) * 100}%`;
      chip.style.width = `${Math.max(4, ((c.end - c.start) / dur) * 100)}%`;
      if (c.onClick) chip.onclick = c.onClick;
      lane.append(chip);
    }
    const ph = el('div', 'playhead-line');
    ph.style.left = `${(state.movieFrame / dur) * 100}%`;
    lane.append(ph);
    row.append(lane);
    dock.append(row);
  };

  // Lane 1: All shots overview
  const allShots = getAllShots(movie);
  const totalMovieFrames = Math.max(1, allShots.reduce((s, e) => s + e.shot.duration_frames, 0));
  const shotRow = el('div', 'track-row');
  shotRow.append(el('div', 'track-label', 'Movie Cut'));
  const shotLane = el('div', 'track-lane');
  let cursor = 0;
  for (const e of allShots) {
    const chip = el('div', 'track-clip shot' + (e.shot.id === shot.id ? ' active' : ''), e.shot.title);
    chip.style.left = `${(cursor / totalMovieFrames) * 100}%`;
    chip.style.width = `${Math.max(6, (e.shot.duration_frames / totalMovieFrames) * 100)}%`;
    chip.onclick = () => {
      state.activeShotId = e.shot.id;
      state.movieFrame = 0;
      renderMovieTree();
      renderShotInspector();
      renderMovieTimeline();
      refreshMovieStage();
    };
    shotLane.append(chip);
    cursor += e.shot.duration_frames;
  }
  shotRow.append(shotLane);
  dock.append(shotRow);

  // Lane 2+: One choreography blocking lane per actor
  for (const act of shot.choreography?.actors || []) {
    const name = state.project.characters.find((c) => c.id === act.actor_id)?.spec?.name || act.actor_id;
    const wps = act.waypoints || [];
    const actorClips = [];
    for (let i = 0; i < wps.length; i++) {
      const start = wps[i].frame;
      const end = wps[i + 1]?.frame ?? dur;
      actorClips.push({
        start,
        end,
        cls: 'choreo',
        text: `${wps[i].action}${wps[i].note ? ` · ${wps[i].note}` : ''}`,
        onClick: () => updateMovieFrame(start),
      });
    }
    addLane(`Block · ${name}`, actorClips);
  }

  // Lane 3: Prop pickups & holds
  const pickupClips = (shot.choreography?.prop_interactions || []).map((pi) => {
    const propName = state.project.objects.find((o) => o.id === pi.prop_id)?.title || pi.prop_id;
    return {
      start: pi.start_frame,
      end: Math.max(pi.start_frame + 6, pi.end_frame),
      cls: 'pickup',
      text: `${pi.phase}: ${propName} (${pi.hand.replace('_hand', '')})`,
      onClick: () => updateMovieFrame(pi.start_frame),
    };
  });
  addLane('Prop Pickups', pickupClips);

  // Lane 4: Facial acting beats
  const facialClips = [];
  for (const ft of shot.facial_tracks || []) {
    const name = state.project.characters.find((c) => c.id === ft.character_id)?.spec?.name || ft.character_id;
    for (let i = 0; i < (ft.beats || []).length; i++) {
      const b = ft.beats[i];
      const nextF = ft.beats[i + 1]?.frame ?? dur;
      facialClips.push({
        start: b.frame,
        end: nextF,
        cls: 'facial',
        text: `${name}: ${b.label} (${b.emotion})`,
        onClick: () => updateMovieFrame(b.frame),
      });
    }
  }
  addLane('Facial Acting', facialClips);

  // Lane 5: Dialogue
  const dlgClips = (shot.dialogue_cues || []).map((d) => ({
    start: d.start_frame,
    end: d.end_frame,
    cls: 'dialogue',
    text: d.text,
    onClick: () => updateMovieFrame(d.start_frame),
  }));
  addLane('Dialogue', dlgClips);
}

function renderShotInspector() {
  const box = $('#shotInspector');
  box.replaceChildren();
  const movie = getActiveMovie();
  const entry = getActiveShotEntry();
  if (!movie || !entry) return;
  const { shot } = entry;

  const form = el('div', 'form-stack');
  const titleIn = el('input');
  titleIn.type = 'text';
  titleIn.value = shot.title;
  titleIn.onchange = () => {
    shot.title = titleIn.value;
    renderMovieTree();
    renderMovieTimeline();
  };
  const durIn = el('input');
  durIn.type = 'number';
  durIn.min = 24;
  durIn.max = 7200;
  durIn.value = shot.duration_frames;
  durIn.onchange = () => {
    shot.duration_frames = Math.max(24, Number(durIn.value) || 120);
    $('#movieScrubber').max = String(Math.max(0, shot.duration_frames - 1));
    renderMovieTimeline();
    renderMovieTree();
  };
  const notesIn = el('textarea');
  notesIn.rows = 3;
  notesIn.value = shot.notes || '';
  notesIn.onchange = () => (shot.notes = notesIn.value);

  const l1 = el('label', '', 'Shot Title');
  l1.append(titleIn);
  const l2 = el('label', '', `Duration (frames @ ${movie.fps}fps)`);
  l2.append(durIn);
  const l3 = el('label', '', 'Director Notes');
  l3.append(notesIn);
  form.append(l1, l2, l3);

  // Cast checkboxes
  const castBox = el('div', 'group-box');
  castBox.append(el('h3', '', 'Shot Cast'));
  for (const ch of state.project.characters || []) {
    const row = el('label', 'inline-check');
    row.style.marginBottom = '4px';
    row.style.display = 'flex';
    const cb = el('input');
    cb.type = 'checkbox';
    cb.checked = (shot.cast_character_ids || []).includes(ch.id);
    cb.onchange = () => {
      const set = new Set(shot.cast_character_ids || []);
      if (cb.checked) set.add(ch.id);
      else set.delete(ch.id);
      shot.cast_character_ids = [...set];
      refreshMovieStage();
    };
    row.append(cb, el('span', '', `${ch.spec.name} (${ch.role})`));
    castBox.append(row);
  }
  form.append(castBox);

  // Props checkboxes
  const propBox = el('div', 'group-box');
  propBox.append(el('h3', '', 'Placed Papercraft Props & Sets'));
  for (const obj of state.project.objects || []) {
    const row = el('label', 'inline-check');
    row.style.marginBottom = '4px';
    row.style.display = 'flex';
    const cb = el('input');
    cb.type = 'checkbox';
    cb.checked = (shot.prop_placements || []).some((p) => p.object_id === obj.id);
    cb.onchange = () => {
      if (cb.checked) {
        shot.prop_placements.push({
          object_id: obj.id,
          position: [0, obj.kind === 'environment' ? 0 : 1.0, -0.4],
          rotation_deg: [0, 0, 0],
          scale: [1, 1, 1],
          active_clip: obj.clip_names?.[0] || null,
        });
      } else {
        shot.prop_placements = shot.prop_placements.filter((p) => p.object_id !== obj.id);
      }
      refreshMovieStage();
    };
    row.append(cb, el('span', '', `${obj.title} (${obj.kind})`));
    propBox.append(row);
  }
  form.append(propBox);

  // Quick jump buttons to Facial Acting & Choreography
  const quick = el('div', 'row-gap');
  const goChoreo = el('button', 'btn accent sm', 'Edit Choreography →');
  goChoreo.onclick = () => switchTab('choreography');
  const goFacial = el('button', 'btn accent sm', 'Edit Facial Acting →');
  goFacial.onclick = () => switchTab('facial');
  quick.append(goChoreo, goFacial);
  form.append(quick);

  box.append(form);
}

$('#moviePlayBtn').onclick = () => {
  state.moviePlaying = !state.moviePlaying;
  $('#moviePlayBtn').textContent = state.moviePlaying ? '❚❚ Pause' : '▶ Play';
};
$('#movieStopBtn').onclick = () => {
  state.moviePlaying = false;
  $('#moviePlayBtn').textContent = '▶ Play';
  updateMovieFrame(0);
};
$('#movieScrubber').oninput = (e) => {
  state.moviePlaying = false;
  $('#moviePlayBtn').textContent = '▶ Play';
  updateMovieFrame(Number(e.target.value));
};
$('#movieCamReset').onclick = () => {
  const ms = getMovieStage();
  ms.autoCamera = false;
  $('#movieCamAuto').setAttribute('aria-pressed', 'false');
  ms.resetCamera();
};
$('#movieCamAuto').onclick = () => {
  const ms = getMovieStage();
  ms.autoCamera = !ms.autoCamera;
  $('#movieCamAuto').setAttribute('aria-pressed', String(ms.autoCamera));
  ms.evaluateFrame(state.movieFrame);
};
$('#saveMovieBtn').onclick = async () => {
  const movie = getActiveMovie();
  if (!movie || !state.project) return;
  try {
    await api.saveMovie(state.project.id, movie.id, movie);
    toast(`Saved movie "${movie.title}" to Laravel Rust storage`);
  } catch (err) {
    toast(err.message, true);
  }
};
$('#newMovieBtn').onclick = async () => {
  if (!state.project) return;
  const title = prompt('New movie / episode title:', 'Act II — Midnight Valley');
  if (!title || !title.trim()) return;
  try {
    const { movie } = await api.createMovie(state.project.id, { title: title.trim(), aspect_ratio: state.project.aspect_ratio, fps: state.project.fps });
    state.project.movies.push(movie);
    state.activeMovieId = movie.id;
    state.activeShotId = getAllShots(movie)[0]?.shot?.id || null;
    renderMovieTree();
    renderShotInspector();
    renderMovieTimeline();
    refreshMovieStage();
    toast(`Created movie "${movie.title}"`);
  } catch (err) {
    toast(err.message, true);
  }
};
$('#addShotBtn').onclick = () => {
  const movie = getActiveMovie();
  const entry = getActiveShotEntry();
  if (!movie || !entry) return;
  const idx = getAllShots(movie).length + 1;
  const newShot = {
    id: `shot-${Date.now().toString(36)}`,
    title: `Shot ${idx} — New Beat`,
    duration_frames: 120,
    background_hex: '#f4ede2',
    notes: 'Ready for blocking & facial performance',
    cast_character_ids: [...(entry.shot.cast_character_ids || [])],
    prop_placements: JSON.parse(JSON.stringify(entry.shot.prop_placements || [])),
    choreography: null,
    facial_tracks: [],
    dialogue_cues: [],
  };
  entry.scene.shots.push(newShot);
  state.activeShotId = newShot.id;
  state.movieFrame = 0;
  renderMovieTree();
  renderShotInspector();
  renderMovieTimeline();
  refreshMovieStage();
  toast(`Added ${newShot.title}`);
};

// ============================================================================
// WORKSPACE 2: PERSON GENERATOR (EXACT 167-PARAM CHARACTER STUDIO)
// ============================================================================

function snapshotCharDraft() {
  return JSON.stringify(state.charDraft);
}
function rememberCharHistory() {
  const now = snapshotCharDraft();
  if (now === state.charSavedSnap) return;
  if (state.charSavedSnap) state.charUndo.push(state.charSavedSnap);
  if (state.charUndo.length > 60) state.charUndo.shift();
  state.charSavedSnap = now;
  state.charRedo = [];
  $('#charUndoBtn').disabled = !state.charUndo.length;
  $('#charRedoBtn').disabled = !state.charRedo.length;
}

function loadCharDraftFromActive(rebuildNow = true) {
  const active = getActiveCharacter();
  if (active) {
    state.charDraft = {
      name: active.spec.name,
      settings: normalize(active.spec.settings),
    };
  } else {
    state.charDraft = { name: 'Milo', settings: { ...defaults } };
  }
  $('#charNameInput').value = state.charDraft.name;
  state.charUndo = [];
  state.charRedo = [];
  state.charSavedSnap = snapshotCharDraft();
  $('#charUndoBtn').disabled = true;
  $('#charRedoBtn').disabled = true;
  if (rebuildNow && _charStage) _charStage.setSettings(state.charDraft.settings, true);
}

function renderCastList() {
  const box = $('#castList');
  box.replaceChildren();
  if (!state.project) return;
  for (const ch of state.project.characters || []) {
    const card = el('div', 'card-item' + (ch.id === getActiveCharacter()?.id ? ' active' : ''));
    const head = el('div', 'card-item-head');
    head.append(el('span', '', ch.spec.name), el('span', 'badge', ch.role));
    card.append(head, el('div', 'card-item-meta', ch.bio || ch.silhouette_summary));
    card.onclick = () => {
      state.activeCharId = ch.id;
      loadCharDraftFromActive();
      renderCastList();
      renderCharControls();
    };
    box.append(card);
  }
}

function renderCharControls() {
  const tabBar = $('#charSectionTabs');
  tabBar.replaceChildren();
  for (const sec of Object.keys(sections)) {
    const b = el('button', 'sub-tab' + (sec === state.charTab ? ' active' : ''), sec);
    b.onclick = () => {
      state.charTab = sec;
      renderCharControls();
      if (sec === 'Face' || sec === 'Hair' || sec === 'Acting') getCharStage().setCameraPreset('face_closeup');
      else getCharStage().setCameraPreset('three_quarter_left');
    };
    tabBar.append(b);
  }

  $('#charShuffleSectionBtn').textContent =
    state.charTab === 'Acting' ? 'Clear All Acting Sliders' : `Shuffle ${state.charTab}`;

  const area = $('#charControls');
  area.replaceChildren();
  for (const [groupName, ...rows] of sections[state.charTab]) {
    const grp = el('div', 'group-box');
    grp.append(el('h3', '', groupName));
    for (const [key, label, , palette] of rows) {
      if (palette) {
        const wrap = el('div', 'palette-row');
        wrap.append(el('div', 'palette-label', label));
        const bar = el('div', 'swatch-bar');
        for (const col of palette) {
          const sw = el('button', 'swatch' + (state.charDraft.settings[key] === col ? ' active' : ''));
          sw.style.background = col;
          sw.title = col;
          sw.onclick = () => {
            state.charDraft.settings[key] = col;
            rememberCharHistory();
            getCharStage().setSettings(state.charDraft.settings, true);
            renderCharControls();
          };
          bar.append(sw);
        }
        const picker = el('input', 'swatch-picker');
        picker.type = 'color';
        picker.value = state.charDraft.settings[key];
        picker.oninput = () => {
          state.charDraft.settings[key] = picker.value;
          getCharStage().setSettings(state.charDraft.settings, true);
        };
        picker.onchange = rememberCharHistory;
        bar.append(picker);
        wrap.append(bar);
        grp.append(wrap);
      } else if (key === 'text') {
        const lbl = el('label', 'slider-row', label);
        const inp = el('input');
        inp.type = 'text';
        inp.maxLength = 32;
        inp.value = state.charDraft.settings[key] || '';
        inp.oninput = () => {
          state.charDraft.settings[key] = inp.value;
          getCharStage().setSettings(state.charDraft.settings, true);
        };
        inp.onchange = rememberCharHistory;
        lbl.append(inp);
        grp.append(lbl);
      } else {
        const lbl = el('label', 'slider-row');
        const out = el('output', '', String(state.charDraft.settings[key] ?? 0));
        const inp = el('input');
        inp.type = 'range';
        inp.min = 0;
        inp.max = 100;
        inp.value = state.charDraft.settings[key] ?? 0;
        inp.oninput = () => {
          const val = Number(inp.value);
          state.charDraft.settings[key] = val;
          out.textContent = String(val);
          const needsRebuild = state.charTab !== 'Acting' && state.charTab !== 'Motion';
          getCharStage().setSettings(state.charDraft.settings, needsRebuild);
        };
        inp.onchange = rememberCharHistory;
        lbl.append(el('span', '', label), out, inp);
        grp.append(lbl);
      }
    }
    area.append(grp);
  }
}

// Character Studio buttons
for (const name of Object.keys(STUDIO_ACTIONS)) {
  $('#charActionSelect').add(new Option(name, name));
}
$('#charActionSelect').onchange = (e) => {
  const cs = getCharStage();
  cs.action = e.target.value;
  cs.t = 0;
};
$('#charImprovCheck').onchange = (e) => (getCharStage().improvise = e.target.checked);
$('#charPlayBtn').textContent = '▶';
$('#charPlayBtn').onclick = () => {
  const cs = getCharStage();
  cs.setRunning(!cs.running);
  $('#charPlayBtn').textContent = cs.running ? '❚❚' : '▶';
};
$('#charNameInput').onchange = () => {
  state.charDraft.name = $('#charNameInput').value.trim() || 'Milo';
  rememberCharHistory();
};
for (const b of $$('.cam-presets button')) {
  b.onclick = () => getCharStage().setCameraPreset(b.dataset.cam);
}
$('#charRandomBtn').onclick = () => {
  const nextName = pick(['Pip', 'Lou', 'Kai', 'Remy', 'Coco', 'Ari', 'Ziggy', 'Sunny', 'Indy', 'Nico', 'Juno', 'Emi']);
  state.charDraft = { name: nextName, settings: shuffle({ ...state.charDraft.settings }) };
  $('#charNameInput').value = nextName;
  rememberCharHistory();
  getCharStage().setSettings(state.charDraft.settings, true);
  renderCharControls();
};
$('#charShuffleSectionBtn').onclick = () => {
  if (state.charTab === 'Acting') {
    for (const [, ...rows] of sections.Acting) {
      for (const [id] of rows) state.charDraft.settings[id] = 0;
    }
    getCharStage().setSettings(state.charDraft.settings, false);
  } else {
    state.charDraft.settings = shuffle({ ...state.charDraft.settings }, state.charTab);
    getCharStage().setSettings(state.charDraft.settings, true);
  }
  rememberCharHistory();
  renderCharControls();
};
$('#charResetBtn').onclick = () => {
  state.charDraft = { name: 'Milo', settings: { ...defaults } };
  $('#charNameInput').value = 'Milo';
  rememberCharHistory();
  getCharStage().setSettings(state.charDraft.settings, true);
  renderCharControls();
};
$('#charUndoBtn').onclick = () => {
  if (!state.charUndo.length) return;
  state.charRedo.push(state.charSavedSnap);
  state.charSavedSnap = state.charUndo.pop();
  state.charDraft = JSON.parse(state.charSavedSnap);
  $('#charNameInput').value = state.charDraft.name;
  getCharStage().setSettings(state.charDraft.settings, true);
  renderCharControls();
  $('#charUndoBtn').disabled = !state.charUndo.length;
  $('#charRedoBtn').disabled = !state.charRedo.length;
};
$('#charRedoBtn').onclick = () => {
  if (!state.charRedo.length) return;
  state.charUndo.push(state.charSavedSnap);
  state.charSavedSnap = state.charRedo.pop();
  state.charDraft = JSON.parse(state.charSavedSnap);
  $('#charNameInput').value = state.charDraft.name;
  getCharStage().setSettings(state.charDraft.settings, true);
  renderCharControls();
  $('#charUndoBtn').disabled = !state.charUndo.length;
  $('#charRedoBtn').disabled = !state.charRedo.length;
};
$('#addCharBtn').onclick = async () => {
  if (!state.project) return;
  try {
    const { character: spec } = await api.randomizeCharacter();
    const { character: created } = await api.createCharacter(state.project.id, {
      role: 'Supporting',
      bio: 'Generated via Person Generator',
      spec,
    });
    state.project.characters.push(created);
    state.activeCharId = created.id;
    loadCharDraftFromActive();
    renderCastList();
    renderCharControls();
    toast(`Added "${created.spec.name}" to project cast`);
  } catch (err) {
    toast(err.message, true);
  }
};
$('#charSaveCastBtn').onclick = async () => {
  const active = getActiveCharacter();
  if (!state.project || !active) return;
  try {
    const { character: updated } = await api.updateCharacter(state.project.id, active.id, {
      role: active.role,
      bio: active.bio,
      spec: { format: 'papercraft-character-v1', name: state.charDraft.name, settings: state.charDraft.settings },
    });
    const idx = state.project.characters.findIndex((c) => c.id === active.id);
    if (idx >= 0) state.project.characters[idx] = updated;
    renderCastList();
    toast(`Saved "${updated.spec.name}" to cast`);
  } catch (err) {
    toast(err.message, true);
  }
};
$('#charImportBtn').onclick = () => $('#charImportFile').click();
$('#charImportFile').onchange = async (e) => {
  const file = e.target.files[0];
  if (!file) return;
  try {
    const data = JSON.parse(await file.text());
    state.charDraft = { name: data.name || 'Imported', settings: normalize(data.settings) };
    $('#charNameInput').value = state.charDraft.name;
    rememberCharHistory();
    getCharStage().setSettings(state.charDraft.settings, true);
    renderCharControls();
    toast(`Loaded character "${state.charDraft.name}"`);
  } catch (err) {
    toast(err.message, true);
  } finally {
    e.target.value = '';
  }
};
$('#charExportJsonBtn').onclick = () => {
  const blob = new Blob(
    [JSON.stringify({ format: 'papercraft-character-v1', ...state.charDraft }, null, 2)],
    { type: 'application/json' }
  );
  downloadBlob(blob, `${safeFile(state.charDraft.name)}.json`);
};
$('#charExportPngBtn').onclick = () => {
  const url = getCharStage().capturePngDataUrl(true);
  if (!url) return;
  const a = el('a');
  a.href = url;
  a.download = `${safeFile(state.charDraft.name)}.png`;
  a.click();
};
$('#charExportGlbBtn').onclick = async () => {
  try {
    toast('Baking 9 animation loops + 52 ARKit morphs into GLB...');
    const blob = await getCharStage().exportGlbBlob();
    downloadBlob(blob, `${safeFile(state.charDraft.name)}.glb`);
    toast('Exported animated GLB!');
  } catch (err) {
    toast(err.message, true);
  }
};
$('#charTurnaroundBtn').onclick = async () => {
  const shots = getCharStage().captureTurnaround();
  const strip = $('#turnaroundStrip');
  strip.replaceChildren();
  strip.hidden = false;
  const active = getActiveCharacter();
  for (const s of shots) {
    const card = el('div', 'turnaround-card');
    const img = el('img');
    img.src = s.dataUrl;
    img.alt = s.angle;
    card.append(img, el('span', '', s.angle.replaceAll('_', ' ')));
    strip.append(card);
    if (state.project && active) {
      api.saveCharacterSnapshot(state.project.id, active.id, s.angle, s.dataUrl).catch(() => {});
    }
  }
  toast(`Captured 6-angle turnaround for "${state.charDraft.name}"`);
};

$('#aiCharRunBtn').onclick = async () => {
  const promptText = $('#aiCharPrompt').value.trim();
  if (!promptText) return toast('Enter a character description first', true);
  const btn = $('#aiCharRunBtn');
  btn.disabled = true;
  btn.textContent = 'Designing with AI...';
  try {
    const res = await api.aiCharacterDesign({
      prompt: promptText,
      project_id: state.project?.id,
      base_character: { format: 'papercraft-character-v1', ...state.charDraft },
    });
    state.charDraft = { name: res.character.name, settings: normalize(res.character.settings) };
    $('#charNameInput').value = state.charDraft.name;
    rememberCharHistory();
    getCharStage().setSettings(state.charDraft.settings, true);
    renderCharControls();
    toast(`AI designed "${res.character.name}" (${res.attempts} pass · ${res.model_used})`);
  } catch (err) {
    toast(err.message, true);
  } finally {
    btn.disabled = false;
    btn.textContent = 'Design Character with AI';
  }
};

// ============================================================================
// WORKSPACE 3: FACIAL ACTING LAB (52 ARKIT CHANNELS)
// ============================================================================

function ensureFacialTrack() {
  const entry = getActiveShotEntry();
  if (!entry) return null;
  const cid = state.facialCharId || state.project?.characters[0]?.id;
  if (!cid) return null;
  let track = (entry.shot.facial_tracks || []).find((t) => t.character_id === cid);
  if (!track) {
    track = {
      character_id: cid,
      shot_id: entry.shot.id,
      fps: getActiveMovie()?.fps || 24,
      duration_frames: entry.shot.duration_frames || 120,
      acting_arc: 'Custom 52-channel ARKit facial performance',
      beats: [
        {
          frame: 0,
          label: 'opening_rest',
          emotion: 'calm',
          expression: {},
          head_stretch: 0,
          gaze_note: 'neutral forward gaze',
          easing: 'ease_in_out',
          speech_cue: null,
        },
      ],
    };
    entry.shot.facial_tracks.push(track);
  }
  return track;
}

function refreshFacialWorkspace() {
  if (!state.project) return;
  const cSel = $('#facialCharSelect');
  cSel.replaceChildren();
  for (const c of state.project.characters || []) cSel.add(new Option(c.spec.name, c.id));
  if (!state.facialCharId && state.project.characters[0]) state.facialCharId = state.project.characters[0].id;
  cSel.value = state.facialCharId || '';

  const sSel = $('#facialShotSelect');
  sSel.replaceChildren();
  for (const e of getAllShots(getActiveMovie())) sSel.add(new Option(e.shot.title, e.shot.id));
  if (state.activeShotId) sSel.value = state.activeShotId;

  const ch = state.project.characters.find((c) => c.id === state.facialCharId);
  if (ch) getFacialStage().setCharacter(ch.spec.settings);

  const track = ensureFacialTrack();
  if (track) {
    $('#facialScrubber').max = String(track.duration_frames);
    state.facialBeatIdx = Math.min(state.facialBeatIdx, Math.max(0, track.beats.length - 1));
    renderFacialBeats(track);
    renderFacialSliders(track);
    applyActiveFacialBeat(track);
  }
  renderFacialPresets();
}

$('#facialCharSelect').onchange = (e) => {
  state.facialCharId = e.target.value;
  state.facialBeatIdx = 0;
  refreshFacialWorkspace();
};
$('#facialShotSelect').onchange = (e) => {
  state.activeShotId = e.target.value;
  state.facialBeatIdx = 0;
  refreshFacialWorkspace();
};

function applyActiveFacialBeat(track) {
  const beat = track.beats[state.facialBeatIdx];
  if (!beat) return;
  state.facialFrame = beat.frame;
  $('#facialScrubber').value = String(beat.frame);
  $('#facialFrameReadout').textContent = `f${beat.frame}`;
  $('#facialBeatBadge').textContent = `${beat.label} · ${beat.emotion || 'acting'}`;
  getFacialStage().setExpression(beat.expression, beat.head_stretch);
}

function renderFacialPresets() {
  const bar = $('#facialPresetBar');
  bar.replaceChildren();
  for (const [name, preset] of Object.entries(FACIAL_PRESETS)) {
    const b = el('button', 'btn ghost xs', name);
    b.onclick = () => {
      const track = ensureFacialTrack();
      if (!track) return;
      const beat = track.beats[state.facialBeatIdx];
      if (!beat) return;
      beat.expression = { ...preset.expr };
      beat.head_stretch = preset.stretch;
      beat.emotion = name.toLowerCase();
      renderFacialBeats(track);
      renderFacialSliders(track);
      applyActiveFacialBeat(track);
    };
    bar.append(b);
  }
}

function renderFacialBeats(track) {
  const box = $('#facialBeatList');
  box.replaceChildren();
  track.beats.forEach((b, idx) => {
    const card = el('div', 'card-item' + (idx === state.facialBeatIdx ? ' active' : ''));
    const head = el('div', 'card-item-head');
    head.append(el('span', '', `f${b.frame} · ${b.label}`), el('span', 'badge warm', b.emotion || 'beat'));
    const activeChannels = Object.entries(b.expression || {})
      .filter(([, v]) => v > 0.01)
      .slice(0, 4)
      .map(([k, v]) => `${k}:${v.toFixed(2)}`)
      .join(', ');
    card.append(head, el('div', 'card-item-meta', activeChannels || 'neutral resting face'));
    card.onclick = () => {
      state.facialBeatIdx = idx;
      renderFacialBeats(track);
      renderFacialSliders(track);
      applyActiveFacialBeat(track);
    };
    box.append(card);
  });
}

function renderFacialSliders(track) {
  const area = $('#facialSliders');
  area.replaceChildren();
  const beat = track.beats[state.facialBeatIdx];
  if (!beat) return;

  // Beat metadata editor
  const meta = el('div', 'group-box');
  meta.append(el('h3', '', 'Selected Beat Timing'));
  const g = el('div', 'form-grid');
  const frameIn = el('input');
  frameIn.type = 'number';
  frameIn.min = 0;
  frameIn.max = track.duration_frames;
  frameIn.value = beat.frame;
  frameIn.onchange = () => {
    beat.frame = clampNum(Number(frameIn.value) || 0, 0, track.duration_frames);
    track.beats.sort((a, b) => a.frame - b.frame);
    renderFacialBeats(track);
  };
  const labelIn = el('input');
  labelIn.type = 'text';
  labelIn.value = beat.label;
  labelIn.onchange = () => {
    beat.label = labelIn.value.trim() || 'beat';
    renderFacialBeats(track);
  };
  const lf = el('label', '', 'Frame');
  lf.append(frameIn);
  const ll = el('label', '', 'Beat Label');
  ll.append(labelIn);
  g.append(lf, ll);
  meta.append(g);

  // Head stretch
  const stRow = el('label', 'slider-row');
  stRow.style.marginTop = '8px';
  const stOut = el('output', '', (beat.head_stretch || 0).toFixed(2));
  const stIn = el('input');
  stIn.type = 'range';
  stIn.min = -10;
  stIn.max = 14;
  stIn.value = Math.round((beat.head_stretch || 0) * 100);
  stIn.oninput = () => {
    beat.head_stretch = Number(stIn.value) / 100;
    stOut.textContent = beat.head_stretch.toFixed(2);
    getFacialStage().setExpression(beat.expression, beat.head_stretch);
  };
  stRow.append(el('span', '', 'Head Stretch (-0.10..0.14)'), stOut, stIn);
  meta.append(stRow);
  area.append(meta);

  // All 7 ARKit families (52 channels)
  for (const [familyName, chList] of Object.entries(ARKIT_FAMILIES)) {
    const grp = el('div', 'group-box');
    grp.append(el('h3', '', familyName));
    for (const ch of chList) {
      const val = beat.expression?.[ch] || 0;
      const row = el('label', 'slider-row');
      const out = el('output', '', val.toFixed(2));
      const inp = el('input');
      inp.type = 'range';
      inp.min = 0;
      inp.max = 100;
      inp.value = Math.round(val * 100);
      inp.oninput = () => {
        const v = Number(inp.value) / 100;
        if (v > 0.005) beat.expression[ch] = v;
        else delete beat.expression[ch];
        out.textContent = v.toFixed(2);
        getFacialStage().setExpression(beat.expression, beat.head_stretch);
      };
      row.append(el('span', '', ch), out, inp);
      grp.append(row);
    }
    area.append(grp);
  }
}

$('#addFacialBeatBtn').onclick = () => {
  const track = ensureFacialTrack();
  if (!track) return;
  const lastF = track.beats[track.beats.length - 1]?.frame ?? 0;
  const nextF = Math.min(track.duration_frames, lastF + 24);
  track.beats.push({
    frame: nextF,
    label: `beat_${track.beats.length + 1}`,
    emotion: 'expressive',
    expression: {},
    head_stretch: 0,
    gaze_note: '',
    easing: 'ease_in_out',
    speech_cue: null,
  });
  state.facialBeatIdx = track.beats.length - 1;
  renderFacialBeats(track);
  renderFacialSliders(track);
  applyActiveFacialBeat(track);
};
$('#facialClearBtn').onclick = () => {
  const track = ensureFacialTrack();
  if (!track) return;
  const beat = track.beats[state.facialBeatIdx];
  if (!beat) return;
  beat.expression = {};
  beat.head_stretch = 0;
  renderFacialSliders(track);
  applyActiveFacialBeat(track);
};
$('#facialScrubber').oninput = (e) => {
  const track = ensureFacialTrack();
  if (!track) return;
  state.facialPlaying = false;
  $('#facialPlayBtn').textContent = '▶ Play Track';
  state.facialFrame = Number(e.target.value);
  $('#facialFrameReadout').textContent = `f${Math.round(state.facialFrame)}`;
  const { expr, stretch } = evaluateFacialTrack(track, state.facialFrame);
  getFacialStage().setExpression(expr, stretch);
};
$('#facialPlayBtn').onclick = () => {
  state.facialPlaying = !state.facialPlaying;
  $('#facialPlayBtn').textContent = state.facialPlaying ? '❚❚ Pause' : '▶ Play Track';
};
$('#facialSaveBtn').onclick = async () => {
  const movie = getActiveMovie();
  if (!movie || !state.project) return;
  try {
    await api.saveMovie(state.project.id, movie.id, movie);
    renderMovieTimeline();
    toast('Saved 52-channel facial acting track to shot');
  } catch (err) {
    toast(err.message, true);
  }
};
$('#aiFacialRunBtn').onclick = async () => {
  const brief = $('#aiFacialPrompt').value.trim();
  const entry = getActiveShotEntry();
  const ch = state.project?.characters.find((c) => c.id === state.facialCharId);
  if (!brief || !entry || !ch) return toast('Enter a facial acting brief first', true);
  const btn = $('#aiFacialRunBtn');
  btn.disabled = true;
  btn.textContent = 'Directing 52 ARKit Shapes...';
  try {
    const dlg = $('#aiFacialDialogue').value.trim();
    const res = await api.aiFacialActing({
      character_id: ch.id,
      character_summary: `${ch.spec.name}: ${ch.bio || ch.silhouette_summary}`,
      shot_id: entry.shot.id,
      fps: getActiveMovie()?.fps || 24,
      duration_frames: entry.shot.duration_frames,
      performance_brief: actingBrief(brief, entry.shot, ch.id),
      dialogue_lines: dlg ? [dlg] : [],
    });
    const idx = entry.shot.facial_tracks.findIndex((t) => t.character_id === ch.id);
    if (idx >= 0) entry.shot.facial_tracks[idx] = res.track;
    else entry.shot.facial_tracks.push(res.track);
    state.facialBeatIdx = 0;
    refreshFacialWorkspace();
    toast(`AI Facial Acting directed ${res.track.beats.length} beats (${res.model_used})`);
  } catch (err) {
    toast(err.message, true);
  } finally {
    btn.disabled = false;
    btn.textContent = 'Direct 52-ARKit Performance';
  }
};

// ============================================================================
// WORKSPACE 4: CHOREOGRAPHY STAGE (MOVEMENT & OBJECT PICKUPS)
// ============================================================================

function ensureChoreography() {
  const entry = getActiveShotEntry();
  if (!entry) return null;
  if (!entry.shot.choreography) {
    const leadId = entry.shot.cast_character_ids?.[0] || state.project?.characters[0]?.id || 'char-kai';
    entry.shot.choreography = {
      shot_id: entry.shot.id,
      fps: getActiveMovie()?.fps || 24,
      frame_start: 0,
      frame_end: entry.shot.duration_frames || 120,
      staging_summary: 'Custom blocking & prop interaction script',
      actors: [
        {
          actor_id: leadId,
          role_note: 'Lead',
          waypoints: [
            { frame: 0, position: [-1, 0, 0.5], facing_deg: 45, action: 'Walk', energy: 0.6, speed: 1, pose_offsets: {}, note: 'Start' },
            { frame: entry.shot.duration_frames || 120, position: [0.4, 0, 0.5], facing_deg: 0, action: 'Idle', energy: 0.5, speed: 1, pose_offsets: {}, note: 'Arrive' },
          ],
        },
      ],
      prop_interactions: [],
      prop_tracks: [],
      camera_cues: [],
    };
  }
  return entry.shot.choreography;
}

async function refreshChoreographyWorkspace() {
  if (!state.project) return;
  const sSel = $('#choreoShotSelect');
  sSel.replaceChildren();
  for (const e of getAllShots(getActiveMovie())) sSel.add(new Option(e.shot.title, e.shot.id));
  if (state.activeShotId) sSel.value = state.activeShotId;

  const entry = getActiveShotEntry();
  if (!entry) return;
  const choreo = ensureChoreography();
  const last = Math.max(0, entry.shot.duration_frames-1);
  state.choreoFrame = Math.min(last, state.choreoFrame);
  $('#choreoScrubber').max = String(last);
  $('#choreoScrubber').value = String(Math.round(state.choreoFrame));
  $('#choreoFrameReadout').textContent = 'f'+Math.round(state.choreoFrame);
  const cs = getChoreoStage();
  setCoveragePreview(cs, $('#previewCoverage').checked);
  await cs.loadShot(state.project, entry.shot, getActiveMovie()?.fps || 24, entry.scene,
    cs.autoCamera ? getActiveMovie()?.aspect_ratio : null);
  cs.evaluateFrame(state.choreoFrame);
  renderChoreoSidebar(choreo);
  renderChoreoInspector(choreo);
}

$('#choreoShotSelect').onchange = (e) => {
  state.activeShotId = e.target.value;
  state.choreoActorIdx = 0;
  state.choreoFrame = 0;
  refreshChoreographyWorkspace();
};

function renderChoreoSidebar(choreo) {
  const box = $('#choreoSidebar');
  box.replaceChildren();
  const actGrp = el('div', 'group-box');
  actGrp.append(el('h3', '', 'Blocked Actors'));
  (choreo.actors || []).forEach((a, idx) => {
    const ch = state.project.characters.find((c) => c.id === a.actor_id);
    const card = el('div', 'card-item' + (idx === state.choreoActorIdx ? ' active' : ''));
    const head = el('div', 'card-item-head');
    head.append(el('span', '', ch?.spec?.name || a.actor_id), el('span', 'badge teal', `${a.waypoints.length} pts`));
    card.append(head, el('div', 'card-item-meta', a.role_note || 'Actor blocking track'));
    card.onclick = () => {
      state.choreoActorIdx = idx;
      renderChoreoSidebar(choreo);
      renderChoreoInspector(choreo);
    };
    actGrp.append(card);
  });
  box.append(actGrp);

  const {sorted,segments} = analyzeCameraSegments(choreo.camera_cues || []);
  if (sorted.length) {
    const coverage = el('div','group-box');
    coverage.append(el('h3','','Camera setups'));
    for (const [i,cue] of sorted.entries()) {
      if (i && segments[i-1].type !== 'cut' && segments[i-1].reason !== 'locked_support_hold') continue;
      const card = el('button','card-item camera-setup');
      card.type = 'button';
      card.dataset.frame = String(cue.frame);
      const head = el('span','card-item-head');
      const size = (cue.shot_size || 'Shot').replaceAll('_',' ');
      head.append(el('span','',size), el('span','badge','f'+cue.frame));
      card.append(head,el('span','card-item-meta',
        [cue.support,Math.round(cue.lens_mm)+' mm',cue.note].filter(Boolean).join(' · ')));
      card.onclick = () => {
        $('#previewCoverage').checked = true;
        setCoveragePreview(getChoreoStage(), true);
        $('#choreoScrubber').value = String(cue.frame);
        $('#choreoScrubber').dispatchEvent(new Event('input'));
      };
      coverage.append(card);
    }
    box.append(coverage);
  }

  const intGrp = el('div', 'group-box');
  intGrp.append(el('h3', '', 'Object Pickups & Interactions'));
  for (const [idx, pi] of (choreo.prop_interactions || []).entries()) {
    const actorName = state.project.characters.find((c) => c.id === pi.actor_id)?.spec?.name || pi.actor_id;
    const propName = state.project.objects.find((o) => o.id === pi.prop_id)?.title || pi.prop_id;
    const card = el('div', 'card-item');
    const head = el('div', 'card-item-head');
    head.append(el('span', '', `${pi.phase.toUpperCase()} · ${propName}`), el('span', 'badge warm', `f${pi.start_frame}-${pi.end_frame}`));
    const del = el('button', 'btn danger xs', 'Remove');
    del.style.marginTop = '6px';
    del.onclick = () => {
      choreo.prop_interactions.splice(idx, 1);
      renderChoreoSidebar(choreo);
      getChoreoStage().evaluateFrame(state.choreoFrame);
    };
    card.append(head, el('div', 'card-item-meta', `${actorName} (${pi.hand}) — ${pi.note || ''}`), del);
    intGrp.append(card);
  }
  box.append(intGrp);
}

function renderChoreoInspector(choreo) {
  const box = $('#choreoInspector');
  box.replaceChildren();
  const actor = choreo.actors?.[state.choreoActorIdx];
  if (!actor) return;

  actor.waypoints.forEach((wp, idx) => {
    const card = el('div', 'card-item');
    const head = el('div', 'card-item-head');
    head.append(el('span', '', `Waypoint #${idx + 1} · f${wp.frame}`), el('span', 'badge', wp.action));
    card.append(head);

    const grid = el('div', 'form-grid');
    grid.style.marginTop = '8px';
    const mkNum = (label, val, step, cb) => {
      const l = el('label', '', label);
      const inp = el('input');
      inp.type = 'number';
      inp.step = step;
      inp.value = Number.isFinite(val) ? String(Number(val.toFixed(2))) : '0';
      inp.onchange = () => {
        cb(Number(inp.value) || 0);
        getChoreoStage().evaluateFrame(state.choreoFrame);
      };
      l.append(inp);
      return l;
    };
    const actSel = el('select');
    for (const a of Object.keys(STUDIO_ACTIONS)) actSel.add(new Option(a, a));
    actSel.value = wp.action;
    actSel.onchange = () => {
      wp.action = actSel.value;
      getChoreoStage().evaluateFrame(state.choreoFrame);
    };
    const lAct = el('label', '', 'Action');
    lAct.append(actSel);

    grid.append(
      mkNum('Frame', wp.frame, 1, (v) => (wp.frame = Math.max(0, Math.round(v)))),
      lAct,
      mkNum('Pos X', wp.position[0], 0.1, (v) => (wp.position[0] = v)),
      mkNum('Pos Z', wp.position[2], 0.1, (v) => (wp.position[2] = v)),
      mkNum('Facing°', wp.facing_deg || 0, 5, (v) => (wp.facing_deg = v)),
      mkNum('R Arm Raise', wp.pose_offsets?.right_arm_raise || 0, 0.1, (v) => {
        wp.pose_offsets = wp.pose_offsets || {};
        wp.pose_offsets.right_arm_raise = v;
      }),
      mkNum('L Arm Raise', wp.pose_offsets?.left_arm_raise || 0, 0.1, (v) => {
        wp.pose_offsets = wp.pose_offsets || {};
        wp.pose_offsets.left_arm_raise = v;
      }),
      mkNum('Torso Lean°', wp.pose_offsets?.torso_lean_deg || 0, 2, (v) => {
        wp.pose_offsets = wp.pose_offsets || {};
        wp.pose_offsets.torso_lean_deg = v;
      })
    );
    card.append(grid);
    box.append(card);
  });
}

$('#addWaypointBtn').onclick = () => {
  const choreo = ensureChoreography();
  const actor = choreo?.actors?.[state.choreoActorIdx];
  if (!actor) return;
  const last = actor.waypoints[actor.waypoints.length - 1];
  const nextF = Math.min(choreo.frame_end, (last?.frame ?? 0) + 24);
  actor.waypoints.push({
    frame: nextF,
    position: last ? [last.position[0] + 0.5, 0, last.position[2]] : [0, 0, 0],
    facing_deg: last?.facing_deg || 0,
    action: 'Idle',
    energy: 0.55,
    speed: 1,
    pose_offsets: {},
    note: 'New waypoint',
  });
  renderChoreoSidebar(choreo);
  renderChoreoInspector(choreo);
};
$('#addInteractionBtn').onclick = () => {
  const choreo = ensureChoreography();
  if (!choreo || !state.project?.objects?.length) return toast('Add a prop object first', true);
  const actor = choreo.actors[state.choreoActorIdx] || choreo.actors[0];
  const prop = state.project.objects.find((o) => o.kind === 'prop') || state.project.objects[0];
  choreo.prop_interactions.push({
    interaction_id: `pi-${Date.now().toString(36)}`,
    actor_id: actor.actor_id,
    prop_id: prop.id,
    hand: 'right_hand',
    phase: 'carry',
    start_frame: Math.round(state.choreoFrame),
    end_frame: Math.min(choreo.frame_end, Math.round(state.choreoFrame) + 48),
    attach_offset: [0, -0.25, 0.1],
    attach_rotation_deg: [0, 0, 0],
    world_target_position: null,
    world_target_rotation_deg: null,
    note: 'Actor picks up and carries prop',
  });
  renderChoreoSidebar(choreo);
  getChoreoStage().evaluateFrame(state.choreoFrame);
  toast(`Attached ${prop.title} to right hand`);
};
$('#choreoScrubber').oninput = (e) => {
  state.choreoPlaying = false;
  $('#choreoPlayBtn').textContent = '▶ Play Blocking';
  state.choreoFrame = Number(e.target.value);
  $('#choreoFrameReadout').textContent = `f${Math.round(state.choreoFrame)}`;
  getChoreoStage().evaluateFrame(state.choreoFrame);
};
$('#choreoPlayBtn').onclick = () => {
  state.choreoPlaying = !state.choreoPlaying;
  $('#choreoPlayBtn').textContent = state.choreoPlaying ? '❚❚ Pause' : '▶ Play Blocking';
};
$('#choreoSaveBtn').onclick = async () => {
  const movie = getActiveMovie();
  if (!movie || !state.project) return;
  try {
    await api.saveMovie(state.project.id, movie.id, movie);
    renderMovieTimeline();
    toast('Saved choreography & prop pickups to movie');
  } catch (err) {
    toast(err.message, true);
  }
};
function setCoveragePreview(stage, enabled) {
  stage.autoCamera = enabled;
  stage.grid.visible = stage.overlayGroup.visible = !enabled;
  stage.controls.enabled = !enabled;
  const [w,h] = (getActiveMovie()?.aspect_ratio || '16:9').split(':').map(Number);
  stage.filmAspect = enabled && w>0 && h>0 ? w/h : null;
  stage.resize();
}
$('#previewCoverage').onchange = e => {
  const stage = getChoreoStage();
  setCoveragePreview(stage, e.target.checked);
  if (!e.target.checked) stage.resetCamera();
  stage.evaluateFrame(state.choreoFrame);
};

$('#planCameraBtn').onclick = async () => {
  const entry = getActiveShotEntry();
  if (!entry?.shot.choreography?.actors?.length) return toast('Block a performance first', true);
  const btn = $('#planCameraBtn');
  btn.disabled = true;
  btn.textContent = 'Planning coverage…';
  try {
    const {shot, scene} = entry;
    const brief = [shot.notes, $('#aiChoreoPrompt').value, $('#cameraNotes').value].filter(Boolean).join('\n');
    const result = await operateCamera(api.aiCameraOperator, {
      project: state.project, movie: getActiveMovie(), scene, shot, brief, evaluateTerrainHeight,
    });
    if (getActiveShotEntry()?.shot === shot) {
      $('#previewCoverage').checked = true;
      await refreshChoreographyWorkspace();
    }
    toast(`${result.plan.setups.length} camera setups ready to preview. Save Choreography to keep them.`);
  } catch (err) {
    toast(err.message, true);
  } finally {
    btn.disabled = false;
    btn.textContent = 'Direct camera from blocking';
  }
};

$('#aiChoreoRunBtn').onclick = async () => {
  const brief = $('#aiChoreoPrompt').value.trim();
  const entry = getActiveShotEntry();
  if (!brief || !entry || !state.project) return toast('Describe the choreography action first', true);
  const btn = $('#aiChoreoRunBtn');
  btn.disabled = true;
  btn.textContent = 'Choreographing...';
  try {
    const actors = (entry.shot.cast_character_ids.length ? entry.shot.cast_character_ids : [state.project.characters[0]?.id])
      .map((cid, i) => {
        const c = state.project.characters.find((x) => x.id === cid);
        return c
          ? {
              actor_id: c.id,
              name: c.spec.name,
              physical_summary: c.silhouette_summary,
              starting_position: actorStart(entry.shot, c.id, i),
            }
          : null;
      })
      .filter(Boolean);
    const props = (entry.shot.prop_placements || []).map((pl) => {
      const o = state.project.objects.find((x) => x.id === pl.object_id);
      return {
        prop_id: pl.object_id,
        title: o?.title || pl.object_id,
        starting_position: pl.position,
        grasp_hint: o?.description || 'Center grasp',
      };
    });
    const res = await api.aiChoreography({
      shot_id: entry.shot.id,
      fps: getActiveMovie()?.fps || 24,
      frame_start: 0,
      frame_end: entry.shot.duration_frames,
      action_brief: brief,
      actors,
      props,
      environment_notes: describeSet(entry.scene, entry.shot),
      camera_style: cameraBrief(getActiveMovie()?.aspect_ratio),
    });
    entry.shot.choreography = res.choreography;
    await refreshChoreographyWorkspace();
    toast(`AI Choreographer blocked ${res.choreography.actors.length} actor(s) (${res.model_used})`);
  } catch (err) {
    toast(err.message, true);
  } finally {
    btn.disabled = false;
    btn.textContent = 'Choreograph Blocking & Pickups';
  }
};

// ============================================================================
// WORKSPACE 5: OBJECTS & UV TEXTURE MAP EXPORT / REIMPORT WORKSHOP
// ============================================================================

function renderObjectList() {
  const box = $('#objectList');
  box.replaceChildren();
  if (!state.project) return;
  for (const obj of state.project.objects || []) {
    const card = el('div', 'card-item' + (obj.id === getActiveObject()?.id ? ' active' : ''));
    const head = el('div', 'card-item-head');
    head.append(
      el('span', '', obj.title),
      el('span', 'badge ' + (obj.has_custom_texture ? 'teal' : 'warm'), obj.has_custom_texture ? 'Custom Tex' : obj.kind)
    );
    card.append(
      head,
      el('div', 'card-item-meta', `${obj.uv_islands.length} UV islands · clips: ${(obj.clip_names || []).join(', ')}`)
    );
    card.onclick = () => {
      state.activeObjId = obj.id;
      renderObjectList();
      refreshObjectWorkshop();
    };
    box.append(card);
  }
}

async function refreshObjectWorkshop() {
  const obj = getActiveObject();
  if (!state.project || !obj) return;
  const base = `/api/projects/${encodeURIComponent(state.project.id)}/objects/${encodeURIComponent(obj.id)}`;
  const rev = obj.texture_revision || 1;
  $('#objTitleBadge').textContent = obj.title;
  $('#objTexStatusBadge').textContent = obj.has_custom_texture
    ? `Custom Textured Map (rev ${rev})`
    : `Paper Proof (rev ${rev})`;
  $('#uvPreviewImg').src = `${base}/${state.uvView}?v=${rev}`;
  $('#uvDownloadBtn').href = `${base}/uv-template.png?v=${rev}`;
  $('#uvDownloadBtn').download = `${safeFile(obj.title)}_uv_template.png`;
  $('#uvMapJsonBtn').href = `${base}/uv-map.json?v=${rev}`;
  $('#uvMapJsonBtn').download = `${safeFile(obj.title)}_uv_map.json`;
  $('#objDownloadGlbBtn').href = `${base}/model.glb?v=${rev}`;
  $('#objDownloadGlbBtn').download = `${safeFile(obj.title)}.glb`;
  $('#objSpecEditor').value = obj.spec_json;

  try {
    const [clipNames, briefData] = await Promise.all([
      getObjStage().loadGlb(`${base}/model.glb?v=${rev}`),
      api.getPaintBrief(state.project.id, obj.id),
    ]);
    const cSel = $('#objClipSelect');
    cSel.replaceChildren();
    if (!clipNames.length) cSel.add(new Option('Static Pose', ''));
    for (const c of clipNames) cSel.add(new Option(c, c));
    $('#uvBriefText').textContent = briefData.brief || '';
  } catch (err) {
    toast(err.message, true);
  }
}

$('#objClipSelect').onchange = (e) => getObjStage().playClip(e.target.value);

for (const b of $$('.uv-mode-bar button')) {
  b.onclick = () => {
    state.uvView = b.dataset.uvview;
    for (const x of $$('.uv-mode-bar button')) x.classList.toggle('active', x === b);
    const obj = getActiveObject();
    if (state.project && obj) {
      $('#uvPreviewImg').src = `/api/projects/${encodeURIComponent(state.project.id)}/objects/${encodeURIComponent(obj.id)}/${state.uvView}?v=${obj.texture_revision}`;
    }
  };
}

$('#uvCopyBriefBtn').onclick = async () => {
  const txt = $('#uvBriefText').textContent;
  try {
    await navigator.clipboard.writeText(txt);
    toast('Copied UV paint brief prompt to clipboard!');
  } catch {
    toast('Paint brief is open in the panel below');
  }
};

async function reimportTextureFile(file) {
  const obj = getActiveObject();
  if (!state.project || !obj || !file) return;
  const reader = new FileReader();
  reader.onload = async () => {
    try {
      toast('Applying textured PNG & repacking animated GLB...');
      const res = await api.uploadObjectTexture(state.project.id, obj.id, reader.result);
      const idx = state.project.objects.findIndex((o) => o.id === obj.id);
      if (idx >= 0) state.project.objects[idx] = res.object;
      state.uvView = 'texture.png';
      for (const x of $$('.uv-mode-bar button')) x.classList.toggle('active', x.dataset.uvview === 'texture.png');
      renderObjectList();
      await refreshObjectWorkshop();
      toast(`Applied ${res.width}×${res.height} textured map to "${obj.title}"!`);
    } catch (err) {
      toast(err.message, true);
    }
  };
  reader.readAsDataURL(file);
}

$('#uvUploadInput').onchange = (e) => {
  if (e.target.files[0]) reimportTextureFile(e.target.files[0]);
  e.target.value = '';
};

const dropZone = $('#uvDropZone');
dropZone.ondragover = (e) => {
  e.preventDefault();
  dropZone.classList.add('dragover');
};
dropZone.ondragleave = () => dropZone.classList.remove('dragover');
dropZone.ondrop = (e) => {
  e.preventDefault();
  dropZone.classList.remove('dragover');
  const file = e.dataTransfer?.files?.[0];
  if (file) reimportTextureFile(file);
};
window.addEventListener('paste', (e) => {
  if (state.tab !== 'objects') return;
  const imgItem = Array.from(e.clipboardData?.items || []).find((i) => i.type === 'image/png');
  if (imgItem) reimportTextureFile(imgItem.getAsFile());
});

$('#uvAiGenerateBtn').onclick = async () => {
  const obj = getActiveObject();
  if (!state.project || !obj) return;
  const btn = $('#uvAiGenerateBtn');
  btn.disabled = true;
  btn.textContent = 'Painting 1024×1024 UV Map via AI...';
  try {
    const res = await api.generateObjectTexture(state.project.id, obj.id, $('#uvAiExtraPrompt').value.trim());
    const idx = state.project.objects.findIndex((o) => o.id === obj.id);
    if (idx >= 0) state.project.objects[idx] = res.object;
    state.uvView = 'texture.png';
    renderObjectList();
    await refreshObjectWorkshop();
    toast(`AI painted texture with ${res.image_model} and repacked GLB!`);
  } catch (err) {
    toast(err.message, true);
  } finally {
    btn.disabled = false;
    btn.textContent = 'Generate & Apply Texture (OpenAI /images/generations)';
  }
};

$('#objResetTexBtn').onclick = async () => {
  const obj = getActiveObject();
  if (!state.project || !obj) return;
  try {
    const res = await api.resetObjectTexture(state.project.id, obj.id);
    const idx = state.project.objects.findIndex((o) => o.id === obj.id);
    if (idx >= 0) state.project.objects[idx] = res.object;
    renderObjectList();
    await refreshObjectWorkshop();
    toast('Restored clean paper proof texture');
  } catch (err) {
    toast(err.message, true);
  }
};

$('#objSaveSpecBtn').onclick = async () => {
  const obj = getActiveObject();
  if (!state.project || !obj) return;
  try {
    const res = await api.updateObject(state.project.id, obj.id, {
      title: obj.title,
      kind: obj.kind,
      description: obj.description,
      spec_json: $('#objSpecEditor').value,
    });
    const idx = state.project.objects.findIndex((o) => o.id === obj.id);
    if (idx >= 0) state.project.objects[idx] = res.object;
    renderObjectList();
    await refreshObjectWorkshop();
    toast('Rebuilt Papercraft geometry, UV map & GLB');
  } catch (err) {
    toast(err.message, true);
  }
};

$('#newObjectBtn').onclick = () => {
  $('#newObjJson').value = JSON.stringify(
    {
      title: 'Paper Whistling Teapot',
      style: 'Folded colored craft paper',
      palette: {
        BODY: { color: '#c96a42', paint: 'Warm terracotta craft paper' },
        LID: { color: '#e5b95c', paint: 'Brushed brass paper' },
      },
      parts: [
        { name: 'Body', parent: null, shape: 'oval', size: [0.65, 0.55, 0.65], pivot: [0, 0, 0], uv_island: 'BODY', role: 'torso', paint: 'Terracotta body' },
        { name: 'Lid', parent: 'Body', shape: 'cylinder', size: [0.22, 0.08, 0.18], pivot: [0, 0.52, 0], uv_island: 'LID', role: 'detail', paint: 'Hinged brass lid' },
      ],
      clips: [
        { name: 'Whistle_Rock', duration: 1.0, loop: true, tracks: [{ part: 'Lid', path: 'rotation', keys: [[0, 0, 0, 0], [0.5, -22, 0, 0], [1, 0, 0, 0]] }] },
      ],
    },
    null,
    2
  );
  $('#newObjectModal').showModal();
};
$('#newObjectModalClose').onclick = () => $('#newObjectModal').close();
$('#newObjCreateBtn').onclick = async () => {
  if (!state.project) return;
  try {
    const { object } = await api.createObject(state.project.id, {
      title: $('#newObjTitle').value.trim() || undefined,
      kind: $('#newObjKind').value,
      spec_json: $('#newObjJson').value,
    });
    state.project.objects.push(object);
    state.activeObjId = object.id;
    $('#newObjectModal').close();
    renderObjectList();
    await refreshObjectWorkshop();
    toast(`Created "${object.title}" with UV template & GLB!`);
  } catch (err) {
    toast(err.message, true);
  }
};

$('#aiObjRunBtn').onclick = async () => {
  const promptText = $('#aiObjPrompt').value.trim();
  if (!promptText || !state.project) return toast('Describe a prop or environment first', true);
  const btn = $('#aiObjRunBtn');
  btn.disabled = true;
  btn.textContent = 'Running Designer → Builder → Critic...';
  try {
    const res = await api.aiObjectGenerate({
      project_id: state.project.id,
      kind: $('#aiObjKind').value,
      prompt: promptText,
    });
    state.project.objects.push(res.object);
    state.activeObjId = res.object.id;
    renderObjectList();
    await refreshObjectWorkshop();
    toast(`Generated "${res.object.title}" (${res.build_attempts} build pass)`);
  } catch (err) {
    toast(err.message, true);
  } finally {
    btn.disabled = false;
    btn.textContent = 'Generate Object (Designer→Builder→Critic)';
  }
};

// ============================================================================
// AI ENDPOINT & SKILLS REGISTRY MODAL
// ============================================================================

async function refreshAiStatus() {
  try {
    const cfg = await api.getAiConfig();
    $('#aiStatusDot').classList.toggle('ready', Boolean(cfg.ready));
    $('#cfgEndpoint').value = cfg.endpoint || '';
    $('#cfgModel').value = cfg.model || '';
    $('#cfgImageModel').value = cfg.image_model || 'gpt-image-1';
    $('#cfgCharModel').value = cfg.character_model || '';
    $('#cfgFacialModel').value = cfg.facial_model || '';
    $('#cfgChoreoModel').value = cfg.choreography_model || '';
    $('#cfgDesignerModel').value = cfg.designer_model || '';
    $('#cfgCriticModel').value = cfg.critic_model || '';
    $('#cfgSceneModel').value = cfg.scene_model || '';
    $('#cfgStatusText').textContent = cfg.ready
      ? `Connected (${cfg.has_api_key ? 'API key loaded' : 'loopback local'})`
      : 'Offline — add API key or use http://127.0.0.1:11434/v1';
  } catch {}
}

async function openAiModal() {
  await refreshAiStatus();
  try {
    const { skills } = await api.listSkills();
    $('#skillsCountLabel').textContent = String(skills.length);
    const list = $('#skillsRegistryList');
    list.replaceChildren();
    for (const s of skills) {
      const card = el('div', 'skill-card');
      const head = el('div', 'skill-card-head');
      head.append(el('span', '', s.id), el('span', 'badge teal', `v${s.version} · c${s.contract}`));
      card.append(
        head,
        el('div', 'skill-card-hash', `sha256:${s.content_hash.slice(0, 20)}… · ${s.examples_count} ex · ${s.evaluations_count} evals`),
        el('div', 'skill-card-desc', s.instructions.slice(0, 175) + '…')
      );
      list.append(card);
    }
  } catch {}
  $('#aiModal').showModal();
}

$('#aiSettingsBtn').onclick = openAiModal;
$('#aiModalClose').onclick = () => $('#aiModal').close();
$('#cfgSaveBtn').onclick = async () => {
  try {
    await api.saveAiConfig({
      endpoint: $('#cfgEndpoint').value,
      model: $('#cfgModel').value,
      api_key: $('#cfgApiKey').value || undefined,
      image_model: $('#cfgImageModel').value,
      character_model: $('#cfgCharModel').value,
      facial_model: $('#cfgFacialModel').value,
      choreography_model: $('#cfgChoreoModel').value,
      designer_model: $('#cfgDesignerModel').value,
      critic_model: $('#cfgCriticModel').value,
      scene_model: $('#cfgSceneModel').value,
    });
    $('#cfgApiKey').value = '';
    await refreshAiStatus();
    toast('Saved OpenAI-compatible endpoint & agent configuration');
  } catch (err) {
    toast(err.message, true);
  }
};

// ============================================================================
// Global Playback Clock (Movies, Facial Acting, Choreography)
// ============================================================================

let lastTick = performance.now();
function playbackLoop(now) {
  requestAnimationFrame(playbackLoop);
  const dt = Math.min(0.05, Math.max(0, (now - lastTick) / 1000));
  lastTick = now;

  const fps = getActiveMovie()?.fps || 24;
  if (state.tab === 'movies' && state.moviePlaying) {
    const entry = getActiveShotEntry();
    if (entry) {
      let next = state.movieFrame + dt * fps;
      if (next >= entry.shot.duration_frames) {
        if ($('#movieLoopCheck').checked) next %= entry.shot.duration_frames;
        else {
          next = entry.shot.duration_frames - 1;
          state.moviePlaying = false;
          $('#moviePlayBtn').textContent = '▶ Play';
        }
      }
      updateMovieFrame(next);
    }
  }
  if (state.tab === 'facial' && state.facialPlaying) {
    const track = ensureFacialTrack();
    if (track) {
      state.facialFrame = (state.facialFrame + dt * (track.fps || 24)) % Math.max(1, track.duration_frames);
      $('#facialScrubber').value = String(Math.round(state.facialFrame));
      $('#facialFrameReadout').textContent = `f${Math.round(state.facialFrame)}`;
      const { expr, stretch } = evaluateFacialTrack(track, state.facialFrame);
      getFacialStage().setExpression(expr, stretch);
    }
  }
  if (state.tab === 'choreography' && state.choreoPlaying) {
    const entry = getActiveShotEntry();
    if (entry) {
      state.choreoFrame = (state.choreoFrame + dt * fps) % Math.max(1, entry.shot.duration_frames);
      $('#choreoScrubber').value = String(Math.round(state.choreoFrame));
      $('#choreoFrameReadout').textContent = `f${Math.round(state.choreoFrame)}`;
      getChoreoStage().evaluateFrame(state.choreoFrame);
    }
  }
}
requestAnimationFrame(playbackLoop);

function clampNum(v, lo, hi) {
  return Math.max(lo, Math.min(hi, v));
}
function safeFile(name) {
  return (name || 'slate').replace(/[^a-zA-Z0-9_-]+/g, '_');
}
function formatTc(sec) {
  const m = Math.floor(sec / 60);
  const s = Math.floor(sec % 60);
  const cs = Math.floor((sec % 1) * 100);
  return `${String(m).padStart(2, '0')}:${String(s).padStart(2, '0')}.${String(cs).padStart(2, '0')}`;
}
function downloadBlob(blob, filename) {
  const a = el('a');
  a.href = URL.createObjectURL(blob);
  a.download = filename;
  a.click();
  setTimeout(() => URL.revokeObjectURL(a.href), 15000);
}

// ============================================================================
// Automation & Visual QA Hook (used by Neon High QA subagents & tests)
// ============================================================================

window.slateStudio = {
  switchTab,
  getState: () => ({
    tab: state.tab,
    projectId: state.project?.id,
    charName: state.charDraft.name,
    activeCharId: state.activeCharId,
    activeObjId: state.activeObjId,
  }),
  async randomizeAndCapture(seed, labelPrefix = null) {
    switchTab('characters');
    const res = await api.randomizeCharacter(seed);
    const charSpec = res.character;
    state.charDraft = { name: charSpec.name, settings: normalize(charSpec.settings) };
    $('#charNameInput').value = charSpec.name;
    const cs = getCharStage();
    cs.setSettings(state.charDraft.settings, true);
    renderCharControls();
    await new Promise((r) => setTimeout(r, 80));
    const shots = cs.captureTurnaround();
    const saved = [];
    const slug = labelPrefix || `rand_seed_${seed}_${safeFile(charSpec.name)}`;
    for (const s of shots) {
      const up = await api.saveCharacterSnapshot(state.project.id, slug, s.angle, s.dataUrl);
      saved.push({ angle: s.angle, path: up.path, url: up.url });
    }
    return { seed, name: charSpec.name, summary: res.summary, settings: charSpec.settings, snapshots: saved };
  },
  _qaJob: { status: 'idle', results: [], error: null },
  startQaBatch(seeds = [13, 29, 64, 91], roundTag = 'r1') {
    const job = { status: 'running', results: [], error: null, done: 0, total: seeds.length + 1 };
    window.slateStudio._qaJob = job;
    (async () => {
      try {
        for (const seed of seeds) {
          const item = await window.slateStudio.randomizeAndCapture(seed, `${roundTag}_seed_${seed}`);
          job.results.push({
            seed: item.seed,
            name: item.name,
            summary: item.summary,
            keyFeatures: {
              hairLen: item.settings.length,
              curl: item.settings.curl,
              frames: item.settings.frames,
              earring: item.settings.earring,
              beard: item.settings.beard,
              stache: item.settings.stache,
              hood: item.settings.hood,
              zip: item.settings.zip,
              pocket: item.settings.pocket,
              skirt: item.settings.skirt,
              shorts: item.settings.shorts,
              pattern: item.settings.pattern,
              text: item.settings.text,
            },
            snapshots: item.snapshots,
          });
          job.done++;
        }
        // Also capture an expressive ARKit acting close-up on the first seed
        const exprItem = await window.slateStudio.applyExpressionAndCapture(
          seeds[0],
          { jawOpen: 0.35, eyeBlinkLeft: 1.0, mouthSmileLeft: 0.92, mouthDimpleLeft: 0.5, browOuterUpRight: 0.88, cheekSquintLeft: 0.45 },
          0.04,
          `${roundTag}_acting_wink`
        );
        job.results.push({ type: 'acting_test', label: exprItem.label, snapshots: exprItem.snapshots });
        job.done++;
        job.status = 'done';
      } catch (err) {
        job.error = String(err?.message || err);
        job.status = 'error';
      }
    })();
    return { started: true, total: job.total };
  },
  getQaBatchStatus() {
    return window.slateStudio._qaJob;
  },
  async applyExpressionAndCapture(seedOrSettings, expr, stretch = 0, label = 'expr_test') {
    switchTab('characters');
    const settings = typeof seedOrSettings === 'number'
      ? (await api.randomizeCharacter(seedOrSettings)).character.settings
      : normalize(seedOrSettings);
    state.charDraft = { name: label, settings: { ...settings } };
    for (const [k, v] of Object.entries(expr || {})) {
      state.charDraft.settings[k] = Math.round(clampNum(v, 0, 1) * 100);
    }
    if (stretch > 0) state.charDraft.settings.stretch = Math.round(clampNum(stretch / 0.12, 0, 1) * 100);
    if (stretch < 0) state.charDraft.settings.squash = Math.round(clampNum(-stretch / 0.09, 0, 1) * 100);
    const cs = getCharStage();
    cs.setSettings(state.charDraft.settings, true);
    await new Promise((r) => setTimeout(r, 80));
    const shots = cs.captureTurnaround(['front', 'three_quarter_left', 'face_closeup']);
    const saved = [];
    for (const s of shots) {
      const up = await api.saveCharacterSnapshot(state.project.id, label, s.angle, s.dataUrl);
      saved.push({ angle: s.angle, path: up.path, url: up.url });
    }
    return { label, snapshots: saved };
  },
};

// Boot
await refreshAiStatus();
await loadProjectsAndSelect();
switchTab('movies');
