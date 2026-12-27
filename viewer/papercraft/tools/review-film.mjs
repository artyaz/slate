#!/usr/bin/env node
// A pick-up pass for a single-lead film. Retain the approved performance and
// wardrobe. Let the same director revise coverage and static set dressing.
import fs from 'node:fs';
import path from 'node:path';
import {fileURLToPath} from 'node:url';
import {production, verifyStudio} from './film-production.mjs';
import {auditShot} from './audit_film_shot.mjs';

function check(ok,msg) { if (!ok) throw Error(msg); }
const vec = v => Array.isArray(v) && v.length === 3 && v.every(Number.isFinite);
const load = file => JSON.parse(fs.readFileSync(file, 'utf8'));
const save = (file,data) => fs.writeFileSync(file, JSON.stringify(data,null,2)+'\n');

export function applyReview(shot, revision, allowed) {
  const c = shot.choreography;
  const cues = revision?.camera_cues;
  check(Array.isArray(cues) && cues.length > 1 && cues[0].frame === 0 &&
    cues.at(-1).frame === shot.duration_frames-1, 'Cover the complete shot through duration_frames - 1');
  for (const [i,q] of cues.entries()) {
    check(Number.isInteger(q.frame) && (!i || q.frame > cues[i-1].frame) &&
      vec(q.position) && vec(q.target) && q.position.some((x,k)=>x!==q.target[k]) &&
      Number.isFinite(q.lens_mm) && q.lens_mm >= 12 && q.lens_mm <= 200 &&
      typeof q.shot_size==='string' && typeof q.note==='string', 'Invalid camera cue '+i);
  }
  check(Array.isArray(revision.moves), 'Missing moves list');
  const seen = new Set();
  for (const m of revision.moves) {
    check(allowed.has(m.object_id) && !seen.has(m.object_id) && vec(m.position) && vec(m.rotation_deg),
      'Check static object IDs, positions and rotations');
    seen.add(m.object_id);
    const placement = shot.prop_placements.find(p=>p.object_id===m.object_id);
    const track = c.prop_tracks?.find(t=>t.prop_id===m.object_id);
    for (const mark of [placement,...(track?.keyframes || [])]) {
      mark.position = m.position;
      mark.rotation_deg = m.rotation_deg;
    }
  }
  c.camera_cues = cues;
}

export async function revise(source, out, notes) {
  check(path.resolve(source)!==path.resolve(out),'Use a separate take directory');
  const run = production(out);
  const project = load(path.join(source,'project.json'));
  const history = load(path.join(source,'production.json'));
  check(history.model === run.model,'Keep the entire film on the same model');
  verifyStudio(await run.api('ai/config'),run.model,run.endpoint);
  const movie = project.movies[0], scene = movie.acts[0].scenes[0], shot = scene.shots[0];
  const c = shot.choreography;
  const allowed = new Set(shot.prop_placements.filter(p => {
    const keys = c.prop_tracks?.find(t=>t.prop_id===p.object_id)?.keyframes || [];
    return !c.prop_interactions?.some(i=>i.prop_id===p.object_id) &&
      keys.every(k => ['position','rotation_deg','scale'].every(field =>
        k[field]?.every((x,i)=>Math.abs(x-p[field][i])<1e-5)));
  }).map(p=>p.object_id));
  const [w,h] = movie.aspect_ratio.split(':').map(Number);
  const audit = () => auditShot(project,scene,shot,movie.fps,w/h);
  const before = audit();
  const revision = await run.direct('review',`Revise camera coverage and static set positions for a rendered animated film, following review notes.
Return {"camera_cues":[{"frame":0,"position":[x,y,z],"target":[x,y,z],"lens_mm":35,"shot_size":"full","note":"brief"}],"moves":[{"object_id":"...","position":[x,0,z],"rotation_deg":[0,0,0]}]}.
Copy unchanged camera cues with concise notes. Only change setups that need it. Supply ALL cues including opening and last frame. Adjacent frames mean a cut. Keep fixed lenses per setup, 36mm film gauge. Use wide, full, medium, close_up, over_shoulder, or insert. Keep marks inside the terrain. Actor height about 4.4, eyes 3.3. Y up, rotation in degrees. Return changed static marks only. Do not change body or emotion. No extra fields.`,
    {notes,duration_frames:shot.duration_frames,fps:movie.fps,aspect:movie.aspect_ratio,water:scene.water_level,
      features:scene.terrain?.features,extent:[scene.terrain?.size_x,scene.terrain?.size_z],
      marks:shot.prop_placements.map(p=>({...p,name:project.objects.find(o=>o.id===p.object_id)?.title,movable:allowed.has(p.object_id)})),
      body:c.actors[0].waypoints.map(k=>[k.frame,k.position,k.facing_deg,k.pose_offsets?.head_pitch_deg]),
      cues:c.camera_cues, measured:before.rows.filter(r=>r.frame%12===0).map(r=>[r.frame,r.camera,Math.round(r.faceAngle)])},
    value=>applyReview(structuredClone(shot),value,allowed));
  applyReview(shot,revision,allowed);
  const {rows,...report} = audit();
  const assetDir=path.join(source,'assets');
  if (fs.existsSync(assetDir)) {
    fs.cpSync(assetDir,path.join(out,'assets'),{recursive:true});
    const manifest=load(path.join(assetDir,'prop_and_set_manifest.json'));
    for (const p of manifest.prop_placements) Object.assign(p,shot.prop_placements.find(q=>q.object_id===p.object_id));
    save(path.join(out,'assets','prop_and_set_manifest.json'),manifest);
  }
  save(path.join(out,'project.json'),project);
  const {result,...record}=run.completed.get('review');
  save(path.join(out,'production.json'),{...history,notes,stages:[...history.stages,record]});
  save(path.join(out,'audit.json'),report);
  console.log(JSON.stringify(report.facingByActor));
}

if (process.argv[1]===fileURLToPath(import.meta.url)) {
  const [source,out,feedback] = process.argv.slice(2);
  check(feedback,'Usage: node review-film.mjs source-dir take-dir feedback.txt');
  await revise(source,out,fs.readFileSync(feedback,'utf8'));
}
