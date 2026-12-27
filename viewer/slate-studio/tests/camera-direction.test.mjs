import test from 'node:test';
import assert from 'node:assert/strict';
import {compileCoverage, operateCamera, operatorRequest} from '../camera-operator.mjs';
import {analyzeCameraSegments} from '../cinematography.mjs';

function fixture() {
  const actor={actor_id:'a',waypoints:[0,47].map(frame=>({
    frame,position:[frame/6,0,0],action:'Run',facing_deg:90,pose_offsets:{head_yaw_deg:17},
  }))};
  const shot={duration_frames:48,choreography:{actors:[actor],camera_cues:[]}};
  const base={actor_id:'a',start:0,lens_mm:28,offset:[5,2,-1],aim:[0,2.8,0],note:'Run with her',
    support:'running',intensity:0.6,shot_size:'medium'};
  const tripod={...base,start:27,anchor_frame:41,support:'locked',intensity:0,
    offset:[0,0.2,-0.84],aim:[-1.1,0.4,0],shot_size:'insert',note:'A boot passes'};
  return {plan:{setups:[base,tripod]},shot,project:{characters:[],objects:[]},movie:{fps:24},scene:{}};
}

test('moving camera follows terrain while a locked insert lets the runner leave the frame',()=>{
  const {plan,shot}=fixture();
  const cues=compileCoverage(plan,shot,24,(x,z)=>x*0.1+Math.abs(z)*0.05);
  const {segments}=analyzeCameraSegments(cues);
  assert.deepEqual(segments.flatMap((s,i)=>s.type==='cut'?[cues[i+1].frame]:[]),[27]);
  assert.deepEqual(cues.at(-1).position,cues.at(-2).position);
  assert.deepEqual(cues.at(-1).target,cues.at(-2).target);
  assert.ok(Math.abs(cues.at(-1).position[0]-41/6)<1e-5);
  assert.equal(cues.at(-1).frame,47);
  assert.ok(cues[1].position[1]>cues[0].position[1]);
  assert.equal(cues[0].subject_ids[0],'a');
});

test('operator request sees actual gaze and preserves all blocking',async()=>{
  const ctx=fixture();
  assert.equal(operatorRequest(ctx).actors[0].waypoints[0].face_yaw_deg,107);
  const before=structuredClone(ctx.shot.choreography.actors);
  await operateCamera(async()=>({plan:ctx.plan}),ctx);
  assert.deepEqual(ctx.shot.choreography.actors,before);
  const saved=structuredClone(ctx.shot.choreography.camera_cues);
  await assert.rejects(operateCamera(async()=>{
    ctx.shot.choreography.actors[0].waypoints[0].position[0]+=1;
    return {plan:ctx.plan};
  },ctx),/Blocking changed/);
  assert.deepEqual(ctx.shot.choreography.camera_cues,saved);
});

test('rejects invalid marks and lenses before replacing an edit',()=>{
  for(const patch of [{start:1},{start:47},{support:'free'},{anchor_frame:26},{end_offset:[1,2,3]},
      {intensity:1.01},{lens_mm:220},{actor_id:'unknown'},{aim:[NaN,2,3]}]){
    const {shot,plan}=fixture();
    Object.assign(plan.setups[1],patch);
    assert.throws(()=>compileCoverage(plan,shot,24), /Invalid/);
  }
});

test('a locked full shot clears a foreground bank once and the insert stays low',()=>{
  const {plan,shot}=fixture();
  const tripod=plan.setups[1];
  tripod.offset=[0,1.4,-8];
  tripod.aim=[0,2.1,0];
  const bank=(x,z)=>Math.abs(z+4)<.32 ? .88 : 0;
  const insert=compileCoverage(plan,shot,24,bank);
  assert.equal(insert.at(-1).position[1],1.4);
  for (const shot_size of ['full','wide']) {
    tripod.shot_size=shot_size;
    const cues=compileCoverage(plan,shot,24,bank);
    assert.ok(cues.at(-1).position[1]>2.4);
    assert.deepEqual(cues.at(-2).position,cues.at(-1).position);
    assert.deepEqual(cues.at(-2).target,cues.at(-1).target);
    assert.equal(compileCoverage(plan,shot,24).at(-1).position[1],1.4);
  }
});

test('minimum length moving setup still yields finite keys',()=>{
  const {plan,shot}=fixture();
  plan.setups[1].start=2;
  const cues=compileCoverage(plan,shot,24);
  assert.deepEqual(cues.map(c=>c.frame),[0,1,2,47]);
  assert.ok(cues.every(c=>c.position.every(Number.isFinite)));
});

test('offline review makes one targeted revision and retains the clearer edit',async()=>{
  const {directAndCheckCoverage}=await import('../../papercraft/tools/coverage-review.mjs');
  const ok={eyesOutside:[],crownOutside:[],plantBankRisk:[],missedPlant:[],rows:[]};
  for (const [original,revision,expected,callCount] of [
    [ok,null,'camera-operator',1],
    [{...ok,plantBankRisk:[5,6,7,12]},ok,'camera-operator-review',2],
    [{...ok,plantBankRisk:[5,6,7,12]},{...ok,missedPlant:[2,3,4,5,6]},'camera-operator',2],
    [{...ok,eyesOutside:[5]},{...ok,rows:[{frame:5,detail:true}]},'camera-operator',2],
  ]) {
    const ctx=fixture(), calls=[], reports=[original,revision];
    const run={ai:async(name,role,request)=>{
      assert.equal(role,'camera-operator');
      const plan=structuredClone(ctx.plan);
      if (calls.length) {
        if(original.plantBankRisk.length) assert.deepEqual(request.review.bankBetweenLensAndShoes,[[5,7],[12,12]]);
        assert.deepEqual(request.review.previous,ctx.plan.setups);
        plan.setups[0].lens_mm=36;
      }
      calls.push(name);
      return {plan};
    }};
    const chosen=await directAndCheckCoverage(run,{...ctx,brief:'Test coverage'},async()=>reports.shift());
    assert.equal(chosen,expected);
    assert.equal(calls.length,callCount);
    assert.equal(ctx.shot.choreography.camera_cues[0].lens_mm,expected.endsWith('-review')?36:28);
  }
});
