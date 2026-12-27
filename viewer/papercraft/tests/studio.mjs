import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import * as T from '../studio/vendor/three.module.min.js';
import {character} from '../studio/character.mjs';
import {fields,defaults,normalize,rng,shuffle} from '../studio/design.mjs';
import {actions,clips,pose,behavior} from '../studio/motion.mjs';
import {channels,perform} from '../studio/expressions.mjs';
import {dispose} from '../studio/mesh.mjs';

const previous=JSON.parse(readFileSync(new URL('../examples/Milo.json',import.meta.url),'utf8'));
const current=JSON.parse(readFileSync(new URL('../examples/Milo-v2.json',import.meta.url),'utf8'));
assert.deepEqual(normalize(previous.settings),normalize(current.settings));
for(const [key,value] of Object.entries(current.settings))assert.equal(normalize(previous.settings)[key],value);
assert.equal(new Set(channels).size,52);
let base,topology;
const make=config=>character(config,p=>p.shirt);
assert.equal(Object.keys(defaults).length,fields.length);
assert.throws(()=>normalize({height:NaN}));
assert.throws(()=>normalize({shirt:'not a color'}));
assert.deepEqual(shuffle({},'Hair',rng(47)),shuffle({},'Hair',rng(47)));
const variations=[defaults,...[0,100].map(n=>Object.fromEntries(fields.map(([k,,v])=>[k,typeof v==='number'?n:v])))];
for(let i=1;i<=16;i++)variations.push(shuffle({...defaults},null,rng(i)));
for(const raw of variations){
 const rig=make(normalize(raw));
 const part=name=>rig.root.getObjectByName(name);
 assert(!rig.portrait.receiveShadow);
 assert.equal(!!part('Glasses'),raw.frames>0);
 part('Glasses')?.traverse(o=>{
  if(o.isMesh){
   assert(!o.castShadow);
   assert(o.material.roughness<=.4);
  }
 });
 for(const key of ['Hood','Pocket','Skirt'])assert.equal(!!part(key),raw[key.toLowerCase()]>0);
 if(rig.skirt){
  // A fan closing the hem would intersect the central axis.
  const skirt=rig.skirt;
  const ray=new T.Raycaster(new T.Vector3(0,-2,0),new T.Vector3(0,1,0));
  skirt.updateWorldMatrix(true,false);
  assert.equal(ray.intersectObject(skirt).length,0);
  assert.equal(skirt.morphTargetInfluences.length,2);
  assert(skirt.material.vertexColors);
  if(raw.skirt===100){
   const jump=clips(rig,rig.p).find(c=>c.name==='Jump');
   assert(jump.tracks.find(t=>t.name==='Skirt.morphTargetInfluences').values.some(n=>n>.5));
  }
 }
 for(const id of ['Jersey','Sleeve1','Trouser-1']){
  const m=part(id).material;
  assert(m.sheen>0 && m.roughness>=.85 && m.roughness<=.95);
 }
 assert(part('Sole1').material.roughness<=.4);
 for(const side of [-1,1]){
  const palm=part('Palm'+side).geometry.attributes.position;
  // Hand ends in a tiny round tip with a level edge even at full curl.
  const last=new T.Vector3().fromBufferAttribute(palm,palm.count-1);
  for(let i=palm.count-57;i<palm.count;i++)
   assert(new T.Vector3().fromBufferAttribute(palm,i).distanceTo(last)<.003);
 }
 const groups=new Set();
 rig.root.traverse(n=>{
  if(n.isMesh){
   assert(n.geometry.attributes.position.array.every(Number.isFinite));
   assert(n.geometry.attributes.normal.array.every(Number.isFinite));
   const colors=n.geometry.attributes.color;
   if(colors)assert(colors.array.every(k=>k>=0 && k<=1));
   for(const delta of n.geometry.morphAttributes.position||[])assert(delta.array.every(Number.isFinite));
   if(n.isSkinnedMesh){
    const {skinWeight:w,skinIndex:k}=n.geometry.attributes;
    assert.equal(n.skeleton.bones.length,2);
    for(let i=0;i<w.count;i++){
     assert(Math.abs(w.getX(i)+w.getY(i)-1)<1e-6);
     if(w.getY(i)===0)assert.equal(k.getY(i),0);
    }
   }
  }
  if(n.isGroup||n.isBone||n.morphTargetInfluences){
   assert(!groups.has(n.name),'Duplicate group name '+n.name);groups.add(n.name);
  }
 });
 const portrait=rig.portrait,g=portrait.geometry;
 assert(portrait.isSkinnedMesh && rig.jaw.isBone);
 assert.equal(portrait.morphTargetInfluences.length,57);
 assert.equal(portrait.morphTargetInfluences[0],1);
 base??=g.attributes.position.array.slice();topology??=g.index.array.slice();
 assert.deepEqual(g.attributes.position.array,base);
 assert.deepEqual(g.index.array,topology);
 for(const name of channels){
  const n=portrait.morphTargetDictionary[name];
  assert(g.morphAttributes.position[n].array.some(x=>x!==0),name);
 }
 perform(rig,{jawOpen:1,mouthSmileLeft:1,eyeBlinkRight:1,eyeLookOutLeft:1});
 assert(rig.jaw.rotation.x>.3 && rig.eyes[1].rotation.y>.3);
 assert.equal(portrait.morphTargetInfluences[portrait.morphTargetDictionary.SmileOpenLeft],1);
 assert.equal(portrait.morphTargetInfluences[portrait.morphTargetDictionary.SmileOpenRight],0);
 if(raw.length>=43)assert(!part('Ear1'));

 assert.equal(!!rig.hair,raw.length>0);
 for(const side of [-1,1]){
  for(const id of ['Upper','Palm','Trouser','Sleeve'])assert(rig.root.getObjectByName(id+side).isMesh);
  assert(part('Eye'+side).parent.isBone);
 }
 for(const [name,seconds] of Object.entries(actions)){
  for(let i=0;i<16;i++){
   pose(rig,i*seconds/16,name,true);
   rig.root.updateMatrixWorld(true);
   rig.root.traverse(n=>assert(n.matrixWorld.elements.every(Number.isFinite)));
   for(const {ankle} of rig.legs){
    const y=ankle.getWorldPosition(new T.Vector3()).y;
    assert(y>rig.ankleH-.045, name+' sank into floor');
   }
  }
 }
 if(raw.length===100){
  const swing=clips(rig,rig.p).find(c=>c.name==='Dance').tracks.find(t=>t.name==='Hair.morphTargetInfluences');
  assert(swing.values.some(v=>Math.abs(v)>.15));
 }
 if(raw===defaults){
  assert.deepEqual(behavior(2,rig.p),behavior(2,rig.p));
  assert.notDeepEqual(behavior(2,rig.p),behavior(2,{...rig.p,motionSeed:.7}));
  for(const clip of clips(rig,rig.p)){
   assert(clip.validate());
   const values=clip.tracks.find(track=>track.name==='Portrait.morphTargetInfluences').values;
   assert(values.some((n,i)=>i%57!==0&&n>.5));
   if(clip.name==='Story')assert(clip.tracks.find(t=>t.name==='Jaw.quaternion').times.length>20);
   for(const track of clip.tracks){
    const n=track.getValueSize();
    assert.deepEqual(track.values.slice(0,n),track.values.slice(-n));
    assert(groups.has(track.name.split('.')[0]));
   }
  }
 }
 dispose(rig.root);
}
console.log(variations.length+' rigs, '+Object.keys(actions).length+' motions, '+fields.length+' editable parameters passed');
