#!/usr/bin/env node
// Automated end-to-end multi-agent filmmaking pipeline for Slate Studio (macOS GPUI).
//
// Orchestrates all Slate creative agents together automatically:
//   - mode "new-film"     : Create project + generate Scene 1 (Director, Character,
//                           Garments, Hair, Terrain, Props, Continuity, Layout,
//                           Choreography, Camera Operator + audit, Facial Acting)
//   - mode "next-scene"   : Generate Scene 2, 3, ... reusing the project's cast,
//                           wardrobe, hair, and style bible for full continuity
//   - mode "revise-scene" : Automatically revise the active scene from the user's
//                           timestamped timeline review comments
//
// Emits newline-delimited JSON progress events on stdout so the native GPUI UI
// displays calm real-time status while agents collaborate in the background.

import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { production, planFilm, costume, buildSet, continuity } from './film-production.mjs';
import { directAndCheckCoverage } from './coverage-review.mjs';
import { actingBrief, describeSet } from '../../slate-studio/shot-direction.mjs';

function emit(obj) {
  process.stdout.write(JSON.stringify(obj) + '\n');
}

function progress(step, total, label) {
  emit({ type: 'progress', step, total, label });
}

function check(ok, msg) {
  if (!ok) throw Error(msg);
}

const vector = v => Array.isArray(v) && v.length === 3 && v.every(Number.isFinite);

async function runNewFilm(payload, outDir) {
  const { title, premise, scene_prompt, auto_scene, aspect_ratio = '16:9', fps = 24, duration_frames = 144 } = payload;
  const run = production(outDir);
  const total = 7;

  const sceneBriefText = auto_scene || !scene_prompt?.trim()
    ? `Opening Scene 1 of "${title}". Story premise: ${premise}. Establish the lead character, setting, and opening dramatic beat.`
    : `Scene 1 of "${title}" (${premise}). Scene action: ${scene_prompt.trim()}`;

  const brief = { title, brief: sceneBriefText, aspect_ratio, fps, duration_frames };

  progress(1, total, 'Director planning film style, story beats & shot score…');
  const plan = await planFilm(run, brief);

  progress(2, total, 'Designing lead character, 3D hair, cloth wardrobe, terrain & props…');
  const [{ project, lead, terrain, assets }, look] = await Promise.all([
    buildSet(run, brief, plan),
    costume(run, plan),
  ]);

  const movie = project.movies[0];
  const scene = movie.acts[0].scenes[0];
  const shot = scene.shots[0];
  const pid = project.id;

  progress(3, total, 'Equipping character with sculpted wardrobe & hair simulation…');
  const { character: actor } = await run.api(
    `projects/${pid}/characters/${project.characters[0].id}`,
    { role: 'Lead', bio: plan.character, spec: lead.character, ...look },
    'PUT',
  );

  movie.title = title;
  movie.logline = premise || sceneBriefText;
  movie.acts[0].summary = premise || sceneBriefText;
  Object.assign(scene, { title: terrain.title || 'Scene 1', lighting_mood: plan.lighting, terrain });
  Object.assign(shot, {
    title: 'Scene 1 — Opening',
    duration_frames,
    notes: sceneBriefText,
    background_hex: terrain.atmosphere?.sky_top_hex || '#141926',
    cast_character_ids: [actor.id],
  });

  progress(4, total, 'Continuity checking terrain sightlines & placing set props…');
  const review = await continuity(run, brief, plan, terrain);
  if (review.water_level !== null) scene.water_level = review.water_level;

  const props = [];
  if (assets.length) {
    const marks = assets.map(({ object }, i) => ({
      id: object.id,
      title: object.title,
      place: plan.assets[i].placement,
      clips: object.clip_names,
    }));
    const layout = await run.ai('layout', 'scene-compose', {
      project_id: pid,
      scene_id: scene.id,
      frame_start: 0,
      frame_end: duration_frames,
      fps,
      prompt: [
        aspect_ratio,
        plan.path,
        plan.lighting,
        JSON.stringify(marks),
        review.staging,
        'Use each asset_id exactly once. Set ground bases at y=0 to follow terrain. Keep performance and camera lanes clear.',
        JSON.stringify(plan.score.map(b => b.camera)),
      ].join('\n'),
    });
    for (const { object } of assets) {
      const pl = layout.plan.placements.find(p => p.asset_id === object.id);
      if (!pl) continue;
      const placement = {
        object_id: object.id,
        position: pl.position,
        rotation_deg: pl.rotation_deg,
        scale: pl.scale,
        active_clip: pl.active_clip || null,
      };
      shot.prop_placements.push(placement);
      props.push({ prop_id: object.id, title: object.title, starting_position: pl.position, grasp_hint: object.description });
    }
  }

  progress(5, total, 'Choreographing movement, braking stops & camera coverage…');
  const { choreography } = await run.ai('blocking', 'choreography', {
    shot_id: shot.id,
    fps,
    frame_start: 0,
    frame_end: duration_frames,
    actors: [{ actor_id: actor.id, name: actor.spec.name, physical_summary: actor.silhouette_summary, starting_position: plan.start }],
    props,
    camera_style: `${aspect_ratio} Separate camera operator assigned. Return camera_cues: [].`,
    environment_notes: describeSet(scene, shot),
    action_brief: [sceneBriefText, plan.path, JSON.stringify(plan.score), review.staging].join('\n'),
  });
  shot.choreography = choreography;

  await import('./audit_film_shot.mjs');
  const { evaluateTerrainHeight } = await import('../../slate-studio/terrain.mjs');
  await directAndCheckCoverage(run, {
    project: { characters: [actor], objects: props.map(p => ({ id: p.prop_id, title: p.title })) },
    movie: { fps, aspect_ratio },
    scene,
    shot,
    evaluateTerrainHeight,
    brief: [sceneBriefText, JSON.stringify(plan.score), review.staging].join('\n'),
  });

  progress(6, total, 'Scoring 52-channel ARKit facial acting performance…');
  const { track } = await run.ai('acting', 'facial-acting', {
    character_id: actor.id,
    character_summary: plan.character,
    shot_id: shot.id,
    fps,
    duration_frames,
    performance_brief: actingBrief([sceneBriefText, JSON.stringify(plan.score.map(({ frame, thought }) => [frame, thought]))].join('\n'), shot, actor.id),
    dialogue_lines: [],
  });
  shot.facial_tracks = [track];

  progress(7, total, 'Saving completed film scene to Slate…');
  await run.api(`projects/${pid}/movies/${movie.id}`, movie, 'PUT');
  emit({ type: 'done', project_id: pid, movie_id: movie.id, scene_index: 0, message: `Generated "${title}" — Scene 1 ready for review on Apple Metal.` });
}

async function runNextScene(payload, outDir) {
  const { project_id, movie_id, scene_prompt, auto_scene, duration_frames = 144 } = payload;
  const run = production(outDir);
  const total = 6;

  const { project } = await run.api(`projects/${project_id}`);
  const movie = project.movies.find(m => m.id === movie_id) || project.movies[0];
  check(movie, 'Movie not found');
  const act = movie.acts[0];
  const sceneNum = act.scenes.length + 1;
  const lead = project.characters[0];
  check(lead, 'Project has no lead character');

  const prevSummary = act.scenes
    .map((s, idx) => `Scene ${idx + 1} (${s.title}): ${s.shots.map(sh => sh.notes).join(' ')}`)
    .join('\n');

  const sceneBriefText = auto_scene || !scene_prompt?.trim()
    ? `Continue the story of "${movie.title}" (${movie.logline}). Previous scenes:\n${prevSummary}\nAuto-generate compelling Scene ${sceneNum} continuing naturally from the previous scene with the same lead character (${lead.spec.name}).`
    : `Scene ${sceneNum} of "${movie.title}" (${movie.logline}). Previous scenes:\n${prevSummary}\nRequested action for Scene ${sceneNum}: ${scene_prompt.trim()}`;

  const brief = {
    title: `${movie.title} — Scene ${sceneNum}`,
    brief: sceneBriefText,
    aspect_ratio: movie.aspect_ratio || project.aspect_ratio || '16:9',
    fps: movie.fps || project.fps || 24,
    duration_frames,
  };

  progress(1, total, `Director planning Scene ${sceneNum} & continuity from previous scenes…`);
  const plan = await planFilm(run, brief);

  const newSceneId = `scene-${Date.now().toString(36)}-${sceneNum}`;
  const newShotId = `shot-${Date.now().toString(36)}-${sceneNum}`;

  progress(2, total, `Designing terrain & set pieces for Scene ${sceneNum}…`);
  const landscapeReq = run.ai('landscape', 'terrain-design', {
    scene_id: newSceneId,
    prompt: plan.terrain,
    lighting_mood: plan.lighting,
    blocking_path_hint: plan.path,
    constraints: ['Keep all foot plants on stable ground. Match project style: ' + project.style_bible],
  });
  const assetReqs = plan.assets.slice(0, 2).map((asset, i) =>
    run.ai('asset-' + i, 'object-generate', {
      project_id,
      kind: asset.kind,
      prompt: asset.brief,
      style_notes: [project.style_bible, plan.lighting, asset.placement].join('\n'),
      enable_designer: true,
      enable_critic: true,
    }),
  );
  const [{ terrain }, ...assets] = await Promise.all([landscapeReq, ...assetReqs]);

  progress(3, total, `Checking continuity & placing props for Scene ${sceneNum}…`);
  const review = await continuity(run, brief, plan, terrain);

  const newShot = {
    id: newShotId,
    title: `Scene ${sceneNum} — ${terrain.title || 'Continuation'}`,
    duration_frames,
    background_hex: terrain.atmosphere?.sky_top_hex || '#141926',
    notes: sceneBriefText,
    cast_character_ids: [lead.id],
    prop_placements: [],
    choreography: null,
    facial_tracks: [],
    dialogue_cues: [],
  };
  const newScene = {
    id: newSceneId,
    title: `Scene ${sceneNum} — ${terrain.title || 'Next Beat'}`,
    environment_object_id: null,
    lighting_mood: plan.lighting,
    terrain,
    water_level: review.water_level ?? undefined,
    shots: [newShot],
  };

  const props = [];
  if (assets.length) {
    const marks = assets.map(({ object }, i) => ({
      id: object.id,
      title: object.title,
      place: plan.assets[i].placement,
      clips: object.clip_names,
    }));
    const layout = await run.ai('layout', 'scene-compose', {
      project_id,
      scene_id: newSceneId,
      frame_start: 0,
      frame_end: duration_frames,
      fps: brief.fps,
      prompt: [brief.aspect_ratio, plan.path, plan.lighting, JSON.stringify(marks), review.staging].join('\n'),
    });
    for (const { object } of assets) {
      const pl = layout.plan.placements.find(p => p.asset_id === object.id);
      if (!pl || !vector(pl.position)) continue;
      newShot.prop_placements.push({
        object_id: object.id,
        position: pl.position,
        rotation_deg: pl.rotation_deg,
        scale: pl.scale,
        active_clip: pl.active_clip || null,
      });
      props.push({ prop_id: object.id, title: object.title, starting_position: pl.position, grasp_hint: object.description });
    }
  }

  progress(4, total, `Choreographing ${lead.spec.name} & directing camera coverage…`);
  const { choreography } = await run.ai('blocking', 'choreography', {
    shot_id: newShotId,
    fps: brief.fps,
    frame_start: 0,
    frame_end: duration_frames,
    actors: [{ actor_id: lead.id, name: lead.spec.name, physical_summary: lead.silhouette_summary, starting_position: plan.start }],
    props,
    camera_style: `${brief.aspect_ratio} Separate camera operator assigned. Return camera_cues: [].`,
    environment_notes: describeSet(newScene, newShot),
    action_brief: [sceneBriefText, plan.path, JSON.stringify(plan.score), review.staging].join('\n'),
  });
  newShot.choreography = choreography;

  await import('./audit_film_shot.mjs');
  const { evaluateTerrainHeight } = await import('../../slate-studio/terrain.mjs');
  await directAndCheckCoverage(run, {
    project: { characters: [lead], objects: props.map(p => ({ id: p.prop_id, title: p.title })) },
    movie: { fps: brief.fps, aspect_ratio: brief.aspect_ratio },
    scene: newScene,
    shot: newShot,
    evaluateTerrainHeight,
    brief: [sceneBriefText, JSON.stringify(plan.score), review.staging].join('\n'),
  });

  progress(5, total, `Scoring facial acting for Scene ${sceneNum}…`);
  const { track } = await run.ai('acting', 'facial-acting', {
    character_id: lead.id,
    character_summary: lead.bio || lead.silhouette_summary,
    shot_id: newShotId,
    fps: brief.fps,
    duration_frames,
    performance_brief: actingBrief([sceneBriefText, JSON.stringify(plan.score.map(({ frame, thought }) => [frame, thought]))].join('\n'), newShot, lead.id),
    dialogue_lines: [],
  });
  newShot.facial_tracks = [track];

  progress(6, total, `Adding Scene ${sceneNum} to film timeline…`);
  act.scenes.push(newScene);
  await run.api(`projects/${project_id}/movies/${movie.id}`, movie, 'PUT');
  emit({
    type: 'done',
    project_id,
    movie_id: movie.id,
    scene_index: act.scenes.length - 1,
    message: `Scene ${sceneNum} generated and added to "${movie.title}".`,
  });
}

async function runReviseScene(payload, outDir) {
  const { project_id, movie_id, scene_index = 0, notes = '' } = payload;
  const run = production(outDir);
  const total = 4;

  const { project } = await run.api(`projects/${project_id}`);
  const movie = project.movies.find(m => m.id === movie_id) || project.movies[0];
  check(movie, 'Movie not found');
  const scene = movie.acts[0]?.scenes[scene_index] || movie.acts[0]?.scenes[0];
  const shot = scene?.shots[0];
  check(shot, 'Scene shot not found');

  const leadId = shot.cast_character_ids?.[0] || project.characters[0]?.id;
  const lead = project.characters.find(c => c.id === leadId) || project.characters[0];
  check(lead, 'Lead character not found');

  const fps = movie.fps || project.fps || 24;
  const duration_frames = shot.duration_frames || 144;
  const startPos = shot.choreography?.actors?.[0]?.waypoints?.[0]?.position || [0, 0, 0];
  const props = (shot.prop_placements || []).map(p => ({
    prop_id: p.object_id,
    starting_position: p.position,
    title: project.objects.find(o => o.id === p.object_id)?.title || p.object_id,
    grasp_hint: 'Existing set prop',
  }));
  const combinedBrief = [shot.notes || '', 'DIRECTOR REVIEW NOTES TO ADDRESS:', notes].join('\n');

  progress(1, total, 'Re-choreographing blocking from your timeline review notes…');
  const { choreography } = await run.ai('rehearsal', 'choreography', {
    shot_id: shot.id,
    fps,
    frame_start: 0,
    frame_end: duration_frames,
    actors: [{ actor_id: lead.id, name: lead.spec.name, physical_summary: lead.silhouette_summary, starting_position: startPos }],
    props,
    environment_notes: describeSet(scene, shot),
    camera_style: `${movie.aspect_ratio || '16:9'} Separate camera operator assigned. Return camera_cues: [].`,
    action_brief: combinedBrief,
  });
  shot.choreography = { ...choreography, prop_tracks: shot.choreography?.prop_tracks || [] };

  progress(2, total, 'Camera operator revising coverage & checking sightlines…');
  await import('./audit_film_shot.mjs');
  const { evaluateTerrainHeight } = await import('../../slate-studio/terrain.mjs');
  await directAndCheckCoverage(run, {
    project: { characters: [lead], objects: props.map(p => ({ id: p.prop_id, title: p.title })) },
    movie: { fps, aspect_ratio: movie.aspect_ratio || '16:9' },
    scene,
    shot,
    evaluateTerrainHeight,
    brief: combinedBrief,
  });

  progress(3, total, 'Updating 52-channel facial acting performance…');
  const { track } = await run.ai('reaction', 'facial-acting', {
    character_id: lead.id,
    character_summary: lead.bio || lead.silhouette_summary,
    shot_id: shot.id,
    fps,
    duration_frames,
    performance_brief: actingBrief(combinedBrief, shot, lead.id),
    dialogue_lines: [],
  });
  shot.facial_tracks = [track];

  progress(4, total, 'Saving revised scene & refreshing Metal render…');
  await run.api(`projects/${project_id}/movies/${movie.id}`, movie, 'PUT');
  emit({
    type: 'done',
    project_id,
    movie_id: movie.id,
    scene_index,
    message: 'Revised scene from your timestamped review notes — rendering updated frames on Metal.',
  });
}

async function main() {
  const reqFile = process.argv[2];
  const outDir = process.argv[3];
  check(reqFile && outDir, 'Usage: node studio-scene-pipeline.mjs <request.json> <out-dir>');
  const payload = JSON.parse(fs.readFileSync(reqFile, 'utf8'));
  fs.mkdirSync(outDir, { recursive: true });
  if (payload.mode === 'new-film') {
    await runNewFilm(payload, outDir);
  } else if (payload.mode === 'next-scene') {
    await runNextScene(payload, outDir);
  } else if (payload.mode === 'revise-scene') {
    await runReviseScene(payload, outDir);
  } else {
    throw Error('Unknown pipeline mode: ' + payload.mode);
  }
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  main().catch(err => {
    emit({ type: 'error', error: err?.message || String(err) });
    process.exit(1);
  });
}
