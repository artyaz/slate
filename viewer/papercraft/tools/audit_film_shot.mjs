#!/usr/bin/env node
// CPU-only preflight. Project the same posed joints and camera as FilmStage
// without shading a frame. This catches mistakes that a JSON validator misses.
import { readFileSync } from 'node:fs';
import { register } from 'node:module';
import { fileURLToPath } from 'node:url';
import * as T from '../studio/vendor/three.module.min.js';
import { dispose } from '../studio/mesh.mjs';
import { animateActor, buildFilmRig } from '../../slate-studio/actor-performance.mjs';
import { directCamera } from '../../slate-studio/cinematography.mjs';
import { ankleClearanceY } from '../../slate-studio/camera-operator.mjs';

const threeUrl = new URL('../studio/vendor/three.module.min.js',import.meta.url).href;
register('data:text/javascript,' + encodeURIComponent(`export async function resolve(s,c,next) {
  return s==='three' ? {shortCircuit:true, url:${JSON.stringify(threeUrl)}} : next(s,c);
}`));
const {evaluateTerrainHeight} = await import('../../slate-studio/terrain.mjs');

export function auditShot(project, scene, shot, fps, aspect) {
  const actors = new Map();
  const choreo = shot.choreography;
  const groundAt = (x,z) => scene.terrain ? evaluateTerrainHeight(scene.terrain,x,z) : 0;
  for (const id of new Set([...(shot.cast_character_ids || []),...(choreo?.actors || []).map(a=>a.actor_id)])) {
    const rec = project.characters.find(r=>r.id===id);
    if (!rec) throw Error('Unknown actor ' + id);
    const rig = buildFilmRig(rec), holder = new T.Group();
    holder.add(rig.root);
    holder.position.set(-1.1 + actors.size * 2.2, 0, 0.4);
    const geometry = [];
    rig.root.traverse(n => {
      if (n.isMesh) geometry.push({name:n.name || n.parent?.name, triangles:
        Math.floor((n.geometry.index?.count || n.geometry.attributes.position.count)/3)});
    });
    actors.set(id,{rig,holder,actorPlan:choreo?.actors?.find(a=>a.actor_id===id),
      facialTrack:shot.facial_tracks?.find(t=>t.character_id===id),geometry});
  }
  const camera = new T.PerspectiveCamera(34,aspect,.05,220);
  camera.filmGauge = 36;
  const rows = [];
  let previous;
  for (let frame=0; frame<shot.duration_frames; frame++) {
    for (const entry of actors.values()) animateActor({...entry,frame,fps,groundAt});
    const state = directCamera({camera,frame,fps,actors,groundAt:scene.terrain ? groundAt : null,cues:choreo?.camera_cues});
    if (!state.applied) throw Error('No automatic camera at f' + frame);
    camera.updateMatrixWorld(true);
    for (const [id,{rig,holder}] of actors) {
      const screen = p => p.clone().project(camera);
      const eyes = rig.eyes.map(o=>screen(o.getWorldPosition(new T.Vector3())));
      const head = rig.head.getWorldPosition(new T.Vector3());
      // A joint can project inside the frame even when the face points away.
      const forward = rig.head.getWorldDirection(new T.Vector3());
      const view = camera.position.clone().sub(head).normalize();
      const faceAngle = Math.acos(T.MathUtils.clamp(forward.dot(view), -1, 1)) * 180 / Math.PI;
      const height = screen(head.clone().addScaledVector(camera.up,rig.headSize)).y;
      const gaps = rig.legs.map(({ankle})=>{
        const v = ankle.getWorldPosition(new T.Vector3());
        return v.y - rig.ankleH - groundAt(v.x,v.z);
      });
      const outside = v=>Math.abs(v.x)>1 || Math.abs(v.y)>1 || Math.abs(v.z)>1;
      const offscreen = eyes.some(outside);
      const shoes = rig.legs.map(({ankle})=> {
        const v = ankle.getWorldPosition(new T.Vector3());
        v.y -= rig.ankleH;
        return screen(v);
      });
      const detail = ['insert','establishing'].includes(state.shotClass);
      const stop = choreo.actors.find(a=>a.actor_id===id)?.stops?.find(s=>
        frame>=s.plant_frame && frame<=s.catch_frame);
      const feetOutside=shoes.some(outside);
      const balance = !!stop;
      const bankRisk = balance && !!scene.terrain && rig.legs.some(({ankle})=>{
        const foot = ankle.getWorldPosition(new T.Vector3());
        foot.y += .12 - rig.ankleH;
        return ankleClearanceY(foot.toArray(),camera.position.toArray(),groundAt) > camera.position.y;
      });
      const support = state.support || 'legacy';
      const cut = previous && previous.cueIndex!==state.cueIndex && previous.mode==='cut';
      const row = {frame,id,shot:state.shotClass,cut:!!cut,offscreen,faceAngle,
        detail, feetOutside, balance, bankRisk, support, roll:state.rollDeg||0,
        crown:height, gaps, ground:holder.position.y, camera:camera.position.toArray(), lens:state.lensMm};
      if (![faceAngle,height,...gaps,...row.camera,...eyes.flatMap(v=>v.toArray())].every(Number.isFinite)) throw Error('Nonfinite pose f' + frame);
      rows.push(row);
    }
    previous = state;
  }
  const geometry = Array.from(actors.values()).flatMap(a=>a.geometry);
  const wardrobe = Array.from(actors, ([id,{rig}]) => ({
    id, pieces:(rig.wardrobe || []).flatMap(({built}) => (built?.simStats || [])
      .map(({piece,fabric,maxStretch}) => ({piece,fabric,maxStretch}))),
  }));
  for (const {rig} of actors.values()) dispose(rig.root);
  return {shot:shot.id, frames:shot.duration_frames, wardrobe,
    actorTriangles:geometry.reduce((n,g)=>n+g.triangles,0), heaviest:geometry.sort((a,b)=>b.triangles-a.triangles).slice(0,6),
    eyesOutside:rows.filter(r=>!r.detail && r.offscreen).map(r=>r.frame),
    crownOutside:rows.filter(r=>!r.detail && r.crown>1).map(r=>r.frame),
    detailFrames:rows.filter(r=>r.detail).length,
    missedPlant:rows.filter(r=>r.balance && (r.feetOutside || r.offscreen || r.cut)).map(r=>r.frame),
    plantBankRisk:rows.filter(r=>r.bankRisk).map(r=>r.frame),
    ankleBelowGround:rows.filter(r=>Math.min(...r.gaps)<-.13).map(r=>r.frame),
    facingByActor:Object.fromEntries([...actors.keys()].map(id => {
      const track = rows.filter(r=>r.id===id);
      return [id, {backToCamera:track.filter(r=>r.faceAngle>=100).length,
        frontalOrThreeQuarter:track.filter(r=>!r.offscreen && r.faceAngle<=65).length}];
    })),
    cuts:[...new Set(rows.filter(r=>r.cut).map(r=>r.frame))], rows};
}
if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const input = JSON.parse(readFileSync(process.argv[2],'utf8'));
  const project = input.project || input;
  const reports=[];
  for(const movie of project.movies) for(const act of movie.acts) for(const scene of act.scenes) for(const shot of scene.shots) {
    if(!shot.choreography?.camera_cues?.length) continue;
    const [w,h]=(movie.aspect_ratio || project.aspect_ratio || '16:9').split(':').map(Number);
    const report = auditShot(project,scene,shot,movie.fps || project.fps,w/h);
    if(!process.argv.includes('--frames')) delete report.rows;
    reports.push(report);
  }
  if(!reports.length) throw Error('No directed shots found');
  console.log(JSON.stringify(reports,null,2));
}
