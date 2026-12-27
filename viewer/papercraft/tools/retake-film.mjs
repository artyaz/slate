#!/usr/bin/env node
// Rehearse again on an approved set. Keep previous model provenance and never
// overwrite the source project. The chosen take can be imported separately.
import fs from 'node:fs';
import path from 'node:path';
import {fileURLToPath} from 'node:url';
import {production,verifyStudio} from './film-production.mjs';
import {describeSet,actingBrief} from '../../slate-studio/shot-direction.mjs';
import {auditShot} from './audit_film_shot.mjs';

const read = file => JSON.parse(fs.readFileSync(file,'utf8'));
const save = (file,value) => fs.writeFileSync(file,JSON.stringify(value,null,2)+'\n');

export async function retake(source,out,notes,{cameraOnly=false,blockingOnly=false}={}) {
  if (path.resolve(source) === path.resolve(out)) throw Error('Choose a separate take directory');
  const run=production(out);
  const project=read(path.join(source,'project.json'));
  const history=read(path.join(source,'production.json'));
  if (history.model !== run.model || history.stages.some(s=>s.model && s.model!==run.model))
    throw Error('Keep all takes on the original model');
  verifyStudio(await run.api('ai/config'),run.model,run.endpoint);
  const movie=project.movies[0],scene=movie.acts[0].scenes[0],shot=scene.shots[0];
  const {fps}=movie, {duration_frames, id:shot_id}=shot;
  const prev=shot.choreography;
  if (prev?.actors?.length!==1 || prev.prop_interactions?.length) throw Error('A single lead with no existing hand attachments is required');
  const lead=project.characters.find(c=>c.id===prev.actors[0].actor_id);
  const brief=[shot.notes,notes].join('\n');
  if (!cameraOnly) {
    shot.facial_tracks=[];
    const {choreography}=await run.ai('rehearsal','choreography',{
      shot_id,fps,frame_start:0,frame_end:duration_frames,action_brief:brief,
      actors:[{actor_id:lead.id,name:lead.spec.name,physical_summary:lead.silhouette_summary,
        starting_position:prev.actors[0].waypoints[0].position}],
      props:shot.prop_placements.map(p=>({prop_id:p.object_id,starting_position:p.position,
        title:project.objects.find(o=>o.id===p.object_id)?.title||p.object_id,grasp_hint:'Existing set dressing, leave untouched'})),
      environment_notes:describeSet(scene,shot),
      camera_style:movie.aspect_ratio+' Separate camera operator assigned. Return camera_cues: [] and concentrate on the physical performance.',
    });
    if (choreography.prop_interactions?.length) throw Error('Rehearsal unexpectedly changed prop interactions');
    shot.choreography={...choreography,prop_tracks:prev.prop_tracks};
    if (blockingOnly) return;
  }
  const {directAndCheckCoverage}=await import('./coverage-review.mjs');
  const {evaluateTerrainHeight}=await import('../../slate-studio/terrain.mjs');
  const coverageStage=await directAndCheckCoverage(run,
    {project,movie,scene,shot,brief,evaluateTerrainHeight});
  if (!cameraOnly) {
    const {track}=await run.ai('reaction','facial-acting',{
      character_id:lead.id,character_summary:lead.silhouette_summary,shot_id,fps,duration_frames,
      performance_brief:actingBrief(brief,shot,lead.id),dialogue_lines:[],
    });
    shot.facial_tracks=[track];
  }
  const [w,h]=movie.aspect_ratio.split(':').map(Number);
  const {rows,...audit}=auditShot(project,scene,shot,fps,w/h);
  if(fs.existsSync(path.join(source,'assets'))) fs.cpSync(path.join(source,'assets'),path.join(out,'assets'),{recursive:true});
  save(path.join(out,'project.json'),project);
  save(path.join(out,'production.json'),{...history,notes,coverageStage,stages:[...history.stages,
    ...Array.from(run.completed.values(),({result,...record})=>({...record,attempts:result.attempts,usage:result.usage}))]});
  save(path.join(out,'audit.json'),audit);
  console.log(JSON.stringify(audit));
}
if(process.argv[1]===fileURLToPath(import.meta.url)){
  const [source,out,notes,...flags]=process.argv.slice(2);
  if(!notes) throw Error('Usage: node retake-film.mjs source-dir take-dir notes.txt [--camera-only]');
  await retake(source,out,fs.readFileSync(notes,'utf8'),{cameraOnly:flags.includes('--camera-only'),blockingOnly:flags.includes('--blocking-only')});
}
