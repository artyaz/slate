// Reusable production stages. Every model call is pinned to one provider and
// model. A successful stage can be resumed, including after provider outages.
import fs from 'node:fs';
import path from 'node:path';
import { createHash } from 'node:crypto';
import { fileURLToPath } from 'node:url';
import { validateGarmentSpec } from '../studio/wardrobe/garment_compiler.mjs';
import { directAndCheckCoverage } from './coverage-review.mjs';
import { actingBrief, describeSet } from '../../slate-studio/shot-direction.mjs';

const root = fileURLToPath(new URL('../../../', import.meta.url));
const json = file => JSON.parse(fs.readFileSync(file, 'utf8'));
const save = (file, value) => {
  fs.writeFileSync(file + '.part', JSON.stringify(value, null, 2) + '\n');
  fs.renameSync(file + '.part', file);
};
const skill = file => fs.readFileSync(path.join(root, 'skills', file), 'utf8');
const vector = v => Array.isArray(v) && v.length === 3 && v.every(Number.isFinite);
function check(ok, reason) { if (!ok) throw Error(reason); }

export function verifyStudio(config, model, endpoint) {
  check(config.ready && config.endpoint === endpoint && config.model === model, 'Check the studio model and endpoint');
  for (const role of ['designer','critic','scene','character','facial','choreography']) {
    check((config[role + '_model'] || model) === model, 'Unexpected model override for ' + role);
  }
}

export function production(out, env = process.env) {
  const {SLATE_PROVIDER_ENDPOINT: endpoint, SLATE_PROVIDER_API_KEY: key, SLATE_PROVIDER_MODEL: model,
    SLATE_BASE_URL: studio = 'http://127.0.0.1:8795'} = env;
  check(endpoint && model, 'Set SLATE_PROVIDER_ENDPOINT and SLATE_PROVIDER_MODEL');
  const url = new URL(endpoint);
  check(url.protocol === 'https:' || ['localhost', '127.0.0.1', '[::1]'].includes(url.hostname), 'Remote inference requires HTTPS');
  fs.mkdirSync(path.join(out, 'stages'), {recursive:true});
  const completed = new Map();
  async function stage(name, input, run) {
    const file = path.join(out, 'stages', name + '.json');
    const signature = createHash('sha256').update(JSON.stringify([endpoint, model, input])).digest('hex');
    if (fs.existsSync(file)) {
      const cached = json(file);
      if (signature === cached.signature && cached.model === model) {
        completed.set(name, cached);
        return cached.result;
      }
    }
    const start = Date.now();
    console.log('Starting', name, model);
    const result = await run();
    const elapsed_ms = Date.now() - start;
    const record = {name, model, signature, elapsed_ms, result};
    save(file, record);
    completed.set(name, record);
    console.log('Finished', name, elapsed_ms, 'ms');
    return result;
  }

  async function direct(name, instruction, input, validate) {
    return stage(name, [instruction, input], async () => {
      const messages = [
        {role:'system', content:instruction + '\nReturn only a single raw JSON object. No markdown.'},
        {role:'user', content:JSON.stringify(input)},
      ];
      for (let attempt = 0; attempt < 3; attempt++) {
        const response = await fetch(endpoint.replace(/\/$/, '') + '/chat/completions', {
          method:'POST', headers:{'Content-Type':'application/json', ...(key && {Authorization:'Bearer ' + key})},
          body:JSON.stringify({model, messages, stream:false}), signal:AbortSignal.timeout(420000),
        });
        if ((response.status === 429 || response.status >= 500) && attempt < 2) {
          await response.body?.cancel();
          await new Promise(r => setTimeout(r, 3000 * (attempt+1)));
          continue;
        }
        check(response.ok, name + ' provider HTTP ' + response.status);
        const answer = await response.json();
        if (answer.model) check(answer.model === model, 'Unexpected provider model ' + answer.model);
        const content = answer.choices?.[0]?.message?.content || '';
        try {
          const value = JSON.parse(content.trim().replace(/^```(?:json)?\s*|\s*```$/gi, ''));
          validate(value);
          return value;
        } catch (error) {
          if (attempt === 2) throw error;
          messages.push({role:'assistant', content}, {role:'user', content:'Correct this validation failure and return the complete JSON. ' + error.message});
        }
      }
    });
  }
  async function api(route, body, method = body ? 'POST' : 'GET') {
    const response = await fetch(studio + '/api/' + route, {
      method, headers:{'Content-Type':'application/json'}, body:JSON.stringify(body), signal:AbortSignal.timeout(610000),
    });
    const data = await response.json();
    check(response.ok, route + ' HTTP ' + response.status + ' ' + String(data.error || '').slice(0,350));
    return data;
  }
  const ai = (name, route, input) => stage(name, [studio,route,input], async () => {
    let data;
    for (let attempt = 0; attempt < 3; attempt++) {
      verifyStudio(await api('ai/config'), model, endpoint);
      try {
        data = await api('ai/' + route, input);
        break;
      } catch (error) {
        // Only retry stateless requests. An ambiguous disconnect after an
        // object build may have already persisted a new project asset.
        if (route === 'object-generate' || attempt === 2 ||
            !/model\.unavailable|HTTP (429|503|524)|temporarily unavailable/i.test(error.message)) throw error;
        console.warn(name, 'temporarily unavailable, retrying the same model');
        await new Promise(resolve => setTimeout(resolve, 4000 * (attempt + 1)));
      }
    }
    const models = data.models_used || [data.model_used];
    check(models.length && models.every(m => m === model), 'Unexpected model for ' + name);
    return data;
  });
  return {api, stage, direct, ai, model, endpoint, studio, completed};
}

export function planFilm(run, brief) {
  return run.direct('direction', `Direct an original stylized 3D short with one visible lead for Slate FilmStage.
Compare two genuinely different ways to stage the action before choosing one. Preserve the requested story and duration.
Give one precise frame-based performance score for body, eyes, camera, light and props. Each beat needs a change of thought,
an observable action and a reason to cut or stay. Vary quick impulses, sustained movement, recoveries and holds.
The actor stands about 4.4 units tall with eyes at 3.3. Y up, +Z front. Design an uncluttered performance corridor.
Return {"style":"palette, light and silhouettes","character":"identity and physical design","costume":"top and bottom",
"terrain":"terrain and atmosphere","path":"world coordinates, playable corridor and stops","start":[x,0,z],
"lighting":"lighting directions","score":[{"frame":0,"action":"...","thought":"...","camera":"..."}],
"assets":[{"kind":"prop or environment","brief":"single detailed asset including scale and motion","placement":"world mark and orientation"}]}.
Limit set dressing to at most 3 purposeful hero assets, combine fixtures into a single model, leave extras out.
Use supported rig motion: head and torso pitch and yaw, arm spread, raise, grip, elbow bend, crouch, Walk/Run/Idle/Gasp/Jump.
Do not use intertitles. Keep simple compositions, motivated edits, and dramatic facial reactions.`, brief, p => {
    for (const k of ['style','character','costume','terrain','path','lighting']) check(typeof p[k] === 'string' && p[k], 'Missing ' + k);
    check(vector(p.start) && p.start[1] === 0, 'start must be [x,0,z]');
    check(Array.isArray(p.assets) && p.assets.length <= 3 && p.assets.every(a => ['prop','environment'].includes(a.kind) && a.brief && a.placement), 'Invalid set dressing');
    check(p.score?.length >= 2 && p.score.every((b,i) => Number.isInteger(b.frame) && b.frame >= 0 &&
      b.frame <= brief.duration_frames && (!i || b.frame > p.score[i-1].frame) && b.action && b.thought && b.camera), 'Score must use ascending frames and complete beats');
  });
}

export async function costume(run, plan) {
  const subject = {character:plan.character, palette:plan.style, costume:plan.costume, lighting:plan.lighting};
  const instructions = skill('garment-designer/references/schema.md') + '\n' + skill('garment-designer/references/fabrics.md');
  const garments = await Promise.all(['top','bottom'].map(slot =>
    run.direct('garment-' + slot, `Design a distinctive readable garment for the requested role and lighting. Return one slate-garment-v1 spec, slot "${slot}".
    Favor a clear cut and one deliberate accent that shows joints in movement, plausible fabric, and a few functional seams or attachments. Keep moving joints clear.
    The two garments render together. Include all required pieces and zones for your slot alone. No unreferenced zones.\n` + instructions,
    subject, g => {
      const report = validateGarmentSpec(g);
      check(report.valid, report.errors.join('; '));
      check(g.slot === slot, 'Expected garment slot ' + slot);
    })));
  const hair = await run.direct('hair', `Respond with a hair patch matching the brief. Keep expressive brows and ears readable.
    {"hairBase":"draped_flow|textured_halo|gathered_updo|braided_tracks|tapered_crop|layered_fringe","curlType":"1a to 4c",
    "partStyle":"none|center|side","fadeHeight":0,"frizz":0,"hairLayers":0}. Sliders are integers 0 to 100.`,subject,h => {
    check(['draped_flow','textured_halo','gathered_updo','braided_tracks','tapered_crop','layered_fringe'].includes(h.hairBase),'Unknown hairBase');
    check(/^[1-4][abc]$/.test(h.curlType) && ['none','center','side'].includes(h.partStyle), 'Unknown curl or part');
    for (const k of ['fadeHeight','frizz','hairLayers']) check(Number.isInteger(h[k]) && h[k]>=0 && h[k]<=100, 'Invalid ' + k);
    check(Object.keys(h).every(k => ['hairBase','curlType','partStyle','fadeHeight','frizz','hairLayers'].includes(k)), 'Unexpected hair parameter');
  });
  return {wardrobe_specs:garments, hair_style:hair, companion_basics:false};
}

export async function buildSet(run, brief, plan) {
  const {api, stage, ai, model, endpoint, studio} = run;
  verifyStudio(await api('ai/config'), model, endpoint);
  const {project} = await stage('project', [brief,studio], () => api('projects',{
    title:brief.title, description:brief.brief, style_bible:plan.style, fps:brief.fps, aspect_ratio:brief.aspect_ratio,
  }));
  const id = project.id;
  const scene = project.movies[0].acts[0].scenes[0];
  const character = ai('character','character-design',{
    project_id:id, prompt:plan.character, style_notes:[plan.costume,plan.style].join('\n'),
    constraints:['The lead must read distinctly in this lighting: ' + plan.lighting,
      'Use the resting face as a neutral starting point. Avoid permanent smile, wide eyes and jaw opening.'],
  });
  const landscape = ai('landscape','terrain-design',{
    scene_id:scene.id, prompt:plan.terrain, lighting_mood:plan.lighting, blocking_path_hint:plan.path,
    constraints:['Keep all foot plants on stable ground. Allow a sole-length margin from the start of any drop. Frame set pieces: ' +
      plan.assets.map(a => a.placement).join(' / '), 'Protect local color contrast, especially along the playable path.'],
  });
  const objects = plan.assets.map((asset,i) => ai('asset-' + i, 'object-generate', {
    project_id:id, kind:asset.kind, prompt:asset.brief,
    style_notes:[plan.style, plan.lighting, asset.placement,
      'Model at local origin with base y=0. Placement is applied separately. Use compact geometry, a readable silhouette and at most one meaningful animated clip. Keep design, critic and build concise.'].join('\n'),
    enable_designer:true, enable_critic:true,
  }));
  const results = await Promise.allSettled([character, landscape, ...objects]);
  const failures = results.filter(r => r.status === 'rejected');
  if (failures.length) throw new AggregateError(failures.map(f => f.reason), 'Production incomplete. Resume with the same output directory.');
  const [lead, {terrain}, ...assets] = results.map(r => r.value);
  return {project, lead, terrain, assets};
}

async function directPerformance(run, brief, plan, scene, actor, props, notes) {
  const shot = scene.shots[0];
  const {fps, duration_frames:frame_end} = brief;
  const shot_id = shot.id;
  const {choreography} = await run.ai('blocking', 'choreography', {
    shot_id, fps, frame_start:0, frame_end,
    actors:[{actor_id:actor.id, name:actor.spec.name, physical_summary:actor.silhouette_summary, starting_position:plan.start}],
    props, camera_style:brief.aspect_ratio+' Separate camera operator assigned. Return camera_cues: [].',
    environment_notes:describeSet(scene,shot),
    action_brief:[brief.brief, plan.path, JSON.stringify(plan.score),
      'Treat the score as dramatic intent. Adjust unsafe marks to terrain. Keep planted soles on level ground with margin for the foot and terrain noise. ' +
      'Do not walk in place for a held beat. Establish a braking foot and staggered arms, delay the chest after the eyes. Keep gestures asymmetric. ' +
      'Keep the sightlines clear. Leave camera placement and editing to the camera operator.',
      notes].join('\n'),
  });
  shot.choreography = choreography;
  // Register the same Three.js resolution used by the offline audit before
  // importing the shared terrain sampler.
  await import('./audit_film_shot.mjs');
  const {evaluateTerrainHeight}=await import('../../slate-studio/terrain.mjs');
  const movie = {fps,aspect_ratio:brief.aspect_ratio};
  const project = {characters:[actor],objects:props.map(p=>({id:p.prop_id,title:p.title}))};
  const coverageStage=await directAndCheckCoverage(run, {
    project,movie,scene,shot,evaluateTerrainHeight,
    brief:[brief.brief,JSON.stringify(plan.score),notes].join('\n'),
  });
  const {track} = await run.ai('acting', 'facial-acting', {
    character_id:actor.id, character_summary:plan.character, shot_id, fps, duration_frames:frame_end,
    performance_brief:actingBrief([brief.brief, JSON.stringify(plan.score.map(({frame,thought}) => [frame,thought])), notes].join('\n'),shot,actor.id),
    dialogue_lines:[],
  });
  shot.facial_tracks = [track];
  return coverageStage;
}

export async function continuity(run, brief, plan, terrain) {
  return run.direct('continuity', `Review the blocking against the actual generated terrain. Return
    {"water_level":null,"staging":"constraints on safe marks, lens side, and pose continuity"}.
    Only if the brief calls for visible water, give water_level as a numeric world Y near the bottom
    of the drop but above the sea bed; dry environments must use null. The camera and props have
    to allow for the body and 0.55-unit shoes. A cliff starts descending 0.4 units BEFORE edge_coord,
    plus or minus edge_noise_amp. Keep the actor pivot at least 1.15 units plus edge_noise_amp before
    the drop coordinate, lean with the torso to see over it. Protect the face in the frame and avoid
    occlusion by set pieces. Check the sign of rotations (positive yaw turns +Z toward +X).
    Make any corrections explicit as priority overrides, in under 220 words.`,
    {brief, path:plan.path, assets:plan.assets, terrain}, value => {
      check(value.water_level === null || Number.isFinite(value.water_level), 'Invalid water elevation');
      check(typeof value.staging === 'string' && value.staging, 'Missing staging feedback');
    });
}

export async function produce(brief, out, notes = '') {
  const run = production(out);
  const plan = await planFilm(run,brief);
  const [{project,lead,terrain,assets}, look] = await Promise.all([buildSet(run,brief,plan), costume(run,plan)]);
  const movie = project.movies[0], scene = movie.acts[0].scenes[0], shot = scene.shots[0];
  const pid = project.id;
  const {character:actor} = await run.api('projects/' + pid + '/characters/' + project.characters[0].id, {
    role:'Lead', bio:plan.character, spec:lead.character, ...look,
  }, 'PUT');
  check(actor.wardrobe_specs?.length === look.wardrobe_specs.length && actor.hair_style, 'Server did not retain costume and hair');
  movie.title = brief.title;
  movie.logline = brief.brief;
  movie.acts[0].summary = brief.brief;
  Object.assign(scene,{title:terrain.title, lighting_mood:plan.lighting, terrain});
  Object.assign(shot,{title:brief.title, duration_frames:brief.duration_frames, notes:brief.brief,
    background_hex:terrain.atmosphere.sky_top_hex, cast_character_ids:[actor.id]});

  const review = await continuity(run,brief,plan,terrain);
  if (review.water_level !== null) scene.water_level = review.water_level;
  const manifest = {prop_placements:[]};
  const props = [];
  if (assets.length) {
    const marks = assets.map(({object},i) => ({id:object.id,title:object.title,place:plan.assets[i].placement,clips:object.clip_names}));
    const layout = await run.ai('layout','scene-compose',{
      project_id:pid, scene_id:scene.id, frame_start:0, frame_end:brief.duration_frames, fps:brief.fps,
      prompt:[brief.aspect_ratio, plan.path, plan.lighting, JSON.stringify(marks),review.staging,
        'Use each asset_id exactly once. Each object is already at its design size. Set ground bases at y=0 to follow terrain. ' +
        'Keep performance and camera lanes clear. Adjust foreground marks away from the line between face and lens when necessary. ' +
        'Use an exact available clip or null. No extra transform tracks. Terrain and actor are handled separately.',
        JSON.stringify(plan.score.map(b => b.camera))].join('\n'),
    });
    const placements = layout.plan.placements;
    check(placements.length === assets.length, 'Set layout must account for every generated asset');
    for (const {object} of assets) {
      const pl = placements.find(p => p.asset_id === object.id);
      check(pl && vector(pl.position) && vector(pl.rotation_deg) && vector(pl.scale) && pl.scale.every(n=>n>0), 'Missing or invalid placement for ' + object.title);
      const {position,rotation_deg,scale,active_clip} = pl;
      check(!active_clip || object.clip_names.includes(active_clip), 'Unknown clip ' + active_clip);
      const placement = {object_id:object.id, position,rotation_deg,scale,active_clip};
      shot.prop_placements.push(placement);
      props.push({prop_id:object.id,title:object.title,starting_position:position,grasp_hint:object.description});
      const asset_glb = object.id + '.glb';
      const response = await fetch(run.studio + '/api/projects/' + pid + '/objects/' + object.id + '/model.glb');
      check(response.ok, 'Missing GLB for ' + object.id);
      const glb = Buffer.from(await response.arrayBuffer());
      check(glb.toString('ascii',0,4) === 'glTF', 'Invalid GLB');
      fs.mkdirSync(path.join(out,'assets'),{recursive:true});
      fs.writeFileSync(path.join(out,'assets',asset_glb),glb);
      manifest.prop_placements.push({...placement, asset_glb});
    }
    save(path.join(out,'assets','prop_and_set_manifest.json'),manifest);
  }
  const coverageStage=await directPerformance(run, brief, plan, scene, actor, props, [review.staging,notes].join('\n'));
  await run.api('projects/' + pid + '/movies/' + movie.id,movie,'PUT');
  const {project:final} = await run.api('projects/' + pid);
  save(path.join(out,'project.json'),final);
  const stages = Array.from(run.completed.values(), ({name,model,signature,elapsed_ms,result}) => {
    return {name, model:name === 'project' ? null : model, signature, elapsed_ms,
      attempts:result.attempts || result.build_attempts, usage:result.usage};
  });
  save(path.join(out,'production.json'), {brief,notes,model:run.model,coverageStage,stages});
  const {auditShot} = await import('./audit_film_shot.mjs');
  const [w,h] = movie.aspect_ratio.split(':').map(Number);
  const {rows, ...audit} = auditShot(final, scene, shot, movie.fps, w/h);
  save(path.join(out,'audit.json'),audit);
  for (const [id,view] of Object.entries(audit.facingByActor)) {
    if (view.backToCamera > audit.frames / 2) {
      console.warn('Check sightlines for', id, '— face turned away for', view.backToCamera, 'frames');
    }
  }
  return final;
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const [, , briefFile, out, feedback] = process.argv;
  check(briefFile && out, 'Usage: node film-production.mjs brief.json output-dir [feedback.txt]');
  const brief = json(briefFile);
  check(brief.title && brief.brief && brief.aspect_ratio && Number.isInteger(brief.fps) && brief.fps>=12 &&
    brief.fps<=60 && Number.isInteger(brief.duration_frames) && brief.duration_frames>=12, 'Invalid brief');
  await produce(brief, out, feedback ? fs.readFileSync(feedback,'utf8') : '');
}
