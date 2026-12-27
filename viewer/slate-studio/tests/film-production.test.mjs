import test from 'node:test';
import assert from 'node:assert/strict';
import { mkdtempSync, rmSync, readdirSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { production, verifyStudio } from '../../papercraft/tools/film-production.mjs';
import { actingBrief, actorStart, describeSet, cameraBrief } from '../shot-direction.mjs';
import { createWater } from '../water.mjs';

const endpoint = 'https://example.invalid/v1';
const model = 'test-model';

test('model pin includes role overrides and actual upstream answers', async t => {
  const config = {ready:true, endpoint, model};
  verifyStudio(config, model, endpoint);
  for (const role of ['character','choreography','designer','facial','critic','scene']) {
    assert.throws(() => verifyStudio({...config,[role+'_model']:'unexpected'}, model, endpoint), /override/);
  }
  const out = mkdtempSync(join(tmpdir(), 'slate-prod-'));
  t.after(() => rmSync(out, {recursive:true, force:true}));
  const run = production(out, {SLATE_PROVIDER_ENDPOINT:endpoint,SLATE_PROVIDER_MODEL:model});
  t.mock.method(globalThis, 'fetch', async url => Response.json(
    url.endsWith('ai/config') ? config : {model:'unexpected', models_used:[model, 'unexpected']}));
  await assert.rejects(run.ai('asset','object-generate',{}), /Unexpected model/);
  await assert.rejects(run.direct('hair','style',{},()=>{}), /Unexpected provider model/);
  assert.deepEqual(readdirSync(join(out,'stages')), []);
});

test('resume checks both the model and creative input', async t => {
  const out = mkdtempSync(join(tmpdir(), 'slate-cache-'));
  t.after(() => rmSync(out, {recursive:true, force:true}));
  const make = m => production(out, {SLATE_PROVIDER_ENDPOINT:endpoint,SLATE_PROVIDER_MODEL:m});
  let calls = 0;
  const run = () => ++calls;
  assert.equal(await make(model).stage('direction', 'hold', run), 1);
  assert.equal(await make(model).stage('direction', 'hold', run), 1);
  assert.equal(await make(model).stage('direction', 'cut', run), 2);
  assert.equal(await make('new').stage('direction', 'cut', run), 3);
});

test('direction carries current marks, aspect, terrain and eye timing across stages', () => {
  const shot = {prop_placements:[{object_id:'bench',position:[4,0,1]}],
    choreography:{actors:[{actor_id:'one',waypoints:[{frame:0,position:[7,0,2],pose_offsets:{head_yaw_deg:23}}]}],
      camera_cues:[{frame:45,shot_size:'close_up'}]},
    facial_tracks:[{character_id:'one',beats:[{frame:44,gaze_note:'look over shoulder'}]}]};
  const set = JSON.parse(describeSet({terrain:{title:'Alpine trail',features:[{kind:'slope'}]}},shot));
  assert.equal(set.set.features[0].kind,'slope');
  assert.equal(set.placements[0].object_id,'bench');
  assert.equal(set.existingActing[0].beats[0][2],'look over shoulder');
  assert.deepEqual(actorStart(shot,'one',0),[7,0,2]);
  assert.match(cameraBrief('9:16'),/^9:16/);
  assert.match(actingBrief('Wait', shot, 'one'), /"headYaw":23.*45,"close_up"/);
  assert.equal(actingBrief('Wait', shot, 'two'),'Wait');
});

test('only explicit sea level creates water, including zero', () => {
  assert.equal(createWater({},null),null);
  assert.equal(createWater({},undefined),null);
  const plane = createWater({},0);
  assert.equal(plane.position.y,0);
  assert.equal(plane.material.uniforms.uTime.value,0);
  plane.geometry.dispose();
  plane.material.dispose();
});

test('graphics selection prefers a usable GPU, then Mesa, then SwiftShader', async () => {
  const {graphicsBackend} = await import('../../papercraft/tools/webgl-backend.mjs');
  const system = {platform:'linux',gpu:true,mesa:'/fake/lvp_icd.json'};
  assert.equal(graphicsBackend('auto', system).mode,'native');
  system.gpu = false;
  const mesa = graphicsBackend('auto',system);
  assert.equal(mesa.env.VK_DRIVER_FILES, system.mesa);
  assert.ok(mesa.args.includes('--use-angle=vulkan'));
  assert.equal(graphicsBackend('swiftshader', system).mode,'swiftshader');
  system.mesa = null;
  assert.equal(graphicsBackend('auto', system).mode,'swiftshader');
  assert.throws(()=>graphicsBackend('mesa', system),/No Mesa/);
});

test('video range treats duration as a count and preserves timing on sparse captures', async () => {
  const {renderRange} = await import('../../papercraft/tools/film-encoder.mjs');
  const project = {movies:[{fps:24, acts:[{scenes:[{shots:[{id:'a',duration_frames:192}]}]}]}]};
  const args = {width:960,height:540,step:1,start:0};
  assert.deepEqual(renderRange(project,args), {last:191,count:192,fps:24});
  assert.deepEqual(renderRange(project,{...args,step:8}), {last:191,count:24,fps:3});
  assert.deepEqual(renderRange(project,{...args,step:3,start:5,end:14,fps:30}), {last:14,count:4,fps:10});
  for (const change of [{end:192},{step:0},{start:-1},{start:2,end:1},{shot:'missing'}])
    assert.throws(()=>renderRange(project,{...args,...change}));
});

test('coverage revision moves matching static keys and refuses unapproved objects', async () => {
  const {applyReview} = await import('../../papercraft/tools/review-film.mjs');
  const shot = {duration_frames:24,prop_placements:[{object_id:'tree'}],choreography:{
    prop_tracks:[{prop_id:'tree',keyframes:[{frame:0},{frame:23}]}]}};
  const revision = {moves:[{object_id:'tree',position:[4,0,3],rotation_deg:[0,90,0]}],
    camera_cues:[0,23].map(frame=>({frame,position:[0,2,8],target:[0,2,0],lens_mm:32,shot_size:'full',note:'hold'}))};
  assert.throws(()=>applyReview(shot,revision,new Set()),/static object/);
  applyReview(shot,revision,new Set(['tree']));
  assert.deepEqual(shot.prop_placements[0].position,[4,0,3]);
  for(const key of shot.choreography.prop_tracks[0].keyframes) assert.deepEqual(key.position,[4,0,3]);
});
