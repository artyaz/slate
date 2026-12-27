import test from 'node:test';
import assert from 'node:assert/strict';
import * as T from '../../papercraft/studio/vendor/three.module.min.js';
import {shapeCastLighting,addSoleShadows} from '../film-lighting.mjs';

const lights={key:new T.DirectionalLight(),fill:new T.DirectionalLight()};
test('night fill preserves prior shading, shares materials and leaves eyes alone',()=>{
  const matte=new T.MeshPhysicalMaterial({roughness:.85});
  const glass=new T.MeshStandardMaterial({roughness:.1});
  const alpha=new T.MeshStandardMaterial({transparent:true});
  const root=new T.Group();
  root.add(new T.Mesh(undefined,[matte,glass,alpha]),new T.Mesh(undefined,matte));
  const keys=[matte,glass,alpha].map(m=>m.customProgramCacheKey());
  let count=0;
  matte.onBeforeCompile=()=>{count++};
  shapeCastLighting(root,lights,new T.Color('#16212c'));
  const shader={uniforms:{},fragmentShader:T.ShaderLib.physical.fragmentShader};
  matte.onBeforeCompile(shader);
  assert.equal(count,1);
  assert.equal(shader.fragmentShader.match(/float filmEdge/g).length,1);
  assert.equal(shader.uniforms.filmMoon.value,lights.key.position);
  assert.equal(shader.uniforms.filmStrength.value,1);
  assert.notEqual(matte.customProgramCacheKey(),keys[0]);
  assert.equal(glass.customProgramCacheKey(),keys[1]);
  assert.equal(alpha.customProgramCacheKey(),keys[2]);
});

test('bright daylight preserves the ordinary film material',()=>{
  const root=new T.Mesh(undefined,new T.MeshStandardMaterial());
  const prior=root.material.onBeforeCompile;
  shapeCastLighting(root,lights,new T.Color('#adbfd5'));
  assert.equal(root.material.onBeforeCompile,prior);
});

test('sole shade follows the posed heel and ball, including after a seek',()=>{
  const terrain=new T.Group();
  assert.equal(addSoleShadows(terrain,new Map()),null);
  const surface=new T.Mesh(new T.PlaneGeometry(),new T.MeshStandardMaterial());
  surface.name='TerrainSurface';
  terrain.add(surface);
  const ankle=new T.Bone();
  const rig={p:{feet:.5},ankleH:.25,legs:[{ankle}]};
  const update=addSoleShadows(terrain,new Map([['actor',{rig}]]));
  const shader={uniforms:{},...Object.fromEntries(['vertexShader','fragmentShader'].map(k=>[k,T.ShaderLib.standard[k]]))};
  surface.material.onBeforeCompile(shader);
  const {soleHeel:{value:heel},soleBall:{value:ball}}=shader.uniforms;
  const pose=(x,angle)=>{
    ankle.position.set(x,.25,0);
    ankle.rotation.x=angle;
    ankle.updateMatrixWorld(true);
    update(new T.PerspectiveCamera());
  };
  pose(1,0);
  assert.equal(heel[1],0);
  assert.equal(ball[1],0);
  assert.ok(heel[2]<0 && ball[2]>0 && heel[3]>.15);
  const held=[...heel,...ball];
  pose(2,-.36);
  assert.ok(heel[1]<ball[1] && heel[0]===2);
  pose(1,0);
  assert.deepEqual([...heel,...ball],held);
});
