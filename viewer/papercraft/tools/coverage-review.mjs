// Offline production can measure a proposed edit on posed joints before the
// facial pass. Keep manual Studio direction single-shot and user controlled.
import {operateCamera} from '../../slate-studio/camera-operator.mjs';

async function measure({project,scene,shot,movie}) {
  const {auditShot}=await import('./audit_film_shot.mjs');
  const [width,height]=movie.aspect_ratio.split(':').map(Number);
  return auditShot(project,scene,shot,movie.fps,width/height);
}

function ranges(frames) {
  const result=[];
  for(const frame of [...new Set(frames)].sort((a,b)=>a-b)) {
    const prev=result.at(-1);
    if(prev && frame===prev[1]+1) prev[1]=frame;
    else result.push([frame,frame]);
  }
  return result;
}

function score(report, required) {
  // Keep the plant readable first. Renaming a missed reaction as an insert
  // does not recover that frame.
  const hidden=report.rows.filter(r=>r.detail && required.has(r.frame)).map(r=>r.frame);
  const body=new Set([...report.missedPlant,...report.plantBankRisk]);
  const face=new Set([...report.eyesOutside,...report.crownOutside,...hidden]);
  return [body.size,face.size];
}

export async function directAndCheckCoverage(run, context, inspect=measure) {
  const first='camera-operator', second='camera-operator-review';
  const result=await operateCamera(input=>run.ai(first,'camera-operator',input),context);
  const report=await inspect(context);
  const required=new Set([...report.eyesOutside,...report.crownOutside,...report.missedPlant,...report.plantBankRisk]);
  if (!required.size) return first;

  // One bounded revision. Keep the first set of camera cues intact until
  // the replacement is validated and measures better on the same blocking.
  const {shot}=context;
  const candidate={...context,shot:{...shot,choreography:{...shot.choreography}}};
  const feedback={
    previous:result.plan.setups,
    lostEyes:ranges(report.eyesOutside), lostCrown:ranges(report.crownOutside),
    cutOrCroppedPlant:ranges(report.missedPlant), bankBetweenLensAndShoes:ranges(report.plantBankRisk),
  };
  await operateCamera(input=>run.ai(second,'camera-operator',{
    ...input, review:feedback,
    brief:input.brief+'\nReview the inclusive frame ranges. Change the affected camera setups to restore clear sightlines. Keep successful beats, do not relabel lost reactions as inserts, and return a complete edit.',
  }),candidate);
  const before=score(report,required), after=score(await inspect(candidate),required);
  if (after[0]<before[0] || (after[0]===before[0] && after[1]<before[1])) {
    shot.choreography.camera_cues=candidate.shot.choreography.camera_cues;
    return second;
  }
  return first;
}
