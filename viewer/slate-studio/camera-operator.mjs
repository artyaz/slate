// Shared by Studio and offline production. The operator picks editorial timing,
// perspective, support and relative marks. Resolve marks on the same path and
// height field the performer uses, then save ordinary editable CameraBeats.
import { sampleActor } from './locomotion.mjs';
import { describeSet } from './shot-direction.mjs';

const vec = v => Array.isArray(v) && v.length === 3 && v.every(Number.isFinite);
const mix = (a,b,t) => a.map((v,i) => v + (b[i]-v)*t);
const add = (a,b) => a.map((v,i) => v + b[i]);
const distinct = (a,b) => Math.hypot(...a.map((v,i)=>v-b[i])) >= 0.05;
const sizes = new Set(['wide','full','medium_wide','medium','medium_close','close_up','over_shoulder','insert','establishing']);
const supports = new Set(['locked','dolly','handheld','running']);

export function operatorRequest({project,movie,scene,shot,brief}) {
  const plan=shot.choreography;
  if (!plan?.actors?.length || plan.actors.some(a=>!a.waypoints?.length)) throw Error('Block the actors before choosing camera coverage');
  const {set,existingActing}=JSON.parse(describeSet(scene,shot));
  return {
    brief, fps:movie.fps, duration_frames:shot.duration_frames, aspect_ratio:movie.aspect_ratio,
    staging:plan.staging_summary, set, water_level:scene.water_level, existingActing,
    marks:shot.prop_placements?.map(p=>({name:project.objects.find(o=>o.id===p.object_id)?.title,
      position:p.position,scale:p.scale})),
    actors:plan.actors.map(({actor_id,waypoints,stops})=>({
      actor_id, physical_summary:project.characters.find(c=>c.id===actor_id)?.silhouette_summary,stops,
      waypoints:waypoints.map(({frame,position,facing_deg,action,pose_offsets:p,note})=>({
        frame,position,facing_deg,action,note,
        face_yaw_deg:facing_deg+(p?.torso_twist_deg||0)+(p?.head_yaw_deg||0),
        head_pitch_deg:p?.head_pitch_deg,
      })),
    })),
  };
}

// Minimum camera Y for a clear ray from an ankle to the lens. A margin
// for low vegetation grows with distance from the planted foot.
export function ankleClearanceY([x,y,z], lens, groundAt) {
  const dx = lens[0]-x, dz = lens[2]-z;
  const reach = Math.hypot(dx, dz);
  let height = -Infinity;
  for (let i=1; i<24; i++) {
    const t=i/24, distance=t*reach;
    if (distance < .6) continue;
    const slopeTop = groundAt(x+t*dx,z+t*dz) + Math.min(.42, .12*distance);
    height = Math.max(height, y+(slopeTop-y)/t);
  }
  return height;
}

// Check sightlines once, before committing a full-body tripod setup. Lifting
// the camera during playback would turn a hold into a tracking move.
function tripodHeight(actor, setup, end, lens, groundAt) {
  const frames = new Set([setup.start, setup.anchor_frame, end]);
  for (const stop of actor.stops || []) {
    for (const f of [stop.plant_frame, stop.skid_end_frame, stop.catch_frame, stop.settle_frame]) {
      if (f >= setup.start && f <= end) frames.add(f);
    }
  }
  let height = lens[1];
  for (const frame of frames) {
    const [x,y,z] = sampleActor(actor, frame).position;
    const ankle = groundAt(x,z) + y + .12;
    height = Math.max(height,ankleClearanceY([x,ankle,z],lens,groundAt));
  }
  // Avoid turning a low shot into a top view to see over a whole mountain.
  return Math.min(height, lens[1]+2);
}

export function compileCoverage(plan, shot, fps, groundAt=()=>0) {
  const actors=new Map(shot.choreography.actors.map(a=>[a.actor_id,a]));
  const setups=plan?.setups;
  if (!Array.isArray(setups) || setups[0]?.start!==0) throw Error('Coverage must start at frame zero');
  const cues=[];
  for (const [i,s] of setups.entries()) {
    const actor=actors.get(s.actor_id);
    const end=(i+1<setups.length ? setups[i+1].start : shot.duration_frames)-1;
    const fixed=s.support==='locked';
    if (!actor || !Number.isInteger(s.start) || !Number.isInteger(end) || end<=s.start || end>=shot.duration_frames ||
        !sizes.has(s.shot_size) || !supports.has(s.support) || !Number.isFinite(s.lens_mm) || s.lens_mm<12 || s.lens_mm>200 ||
        !Number.isFinite(s.intensity) || s.intensity<0 || s.intensity>1 || typeof s.note!=='string' || !s.note.trim() ||
        !vec(s.offset) || !vec(s.aim) || !vec(s.end_offset??s.offset) || !vec(s.end_aim??s.aim) ||
        (fixed ? !Number.isInteger(s.anchor_frame) || s.anchor_frame<s.start || s.anchor_frame>end || s.end_offset || s.end_aim
               : s.anchor_frame!=null))
      throw Error('Invalid camera setup '+i);
    // Distribute keys evenly. A leftover one-frame span would read as a cut.
    const spans=fixed ? 1 : Math.max(1, Math.min(Math.floor((end-s.start)/2),
      Math.ceil((end-s.start)/Math.max(3,fps/4))));
    let tripodY;
    for(let j=0;j<=spans;j++){
      const frame=Math.round(s.start+(end-s.start)*j/spans);
      const u=(frame-s.start)/(end-s.start);
      const t=u*u*(3-2*u);
      const mark=sampleActor(actor,fixed?s.anchor_frame:frame).position.slice();
      mark[1]+=groundAt(mark[0],mark[2]);
      const position=add(mark,mix(s.offset,s.end_offset??s.offset,t));
      const target=add(mark,mix(s.aim,s.end_aim??s.aim,t));
      position[1]=Math.max(position[1],groundAt(position[0],position[2])+0.12);
      if (fixed && (s.shot_size==='full' || s.shot_size==='wide')) {
        tripodY ??= tripodHeight(actor,s,end,position,groundAt);
        position[1]=tripodY;
      }
      if(!vec(position)||!vec(target)||!distinct(position,target)) throw Error('Degenerate lens at frame '+frame);
      cues.push({frame,position,target,lens_mm:s.lens_mm,shot_size:s.shot_size,support:s.support,
        intensity:s.intensity,note:s.note,subject_ids:[s.actor_id]});
    }
  }
  return cues;
}

export async function operateCamera(generate, context) {
  const request=operatorRequest(context);
  const snapshot=JSON.stringify(request);
  const result=await generate(request);
  const {scene,shot,movie,evaluateTerrainHeight}=context;
  // Discard stale coverage if the user re-blocked the actor during inference.
  if (snapshot!==JSON.stringify(operatorRequest(context))) throw Error('Blocking changed while directing the camera. Rehearse again.');
  const ground=scene.terrain ? (x,z)=>evaluateTerrainHeight(scene.terrain,x,z) : ()=>0;
  const cues=compileCoverage(result.plan,shot,movie.fps,ground);
  shot.choreography.camera_cues=cues;
  return result;
}
