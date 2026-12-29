import * as T from './vendor/three.module.min.js';
import {geometry} from './mesh.mjs';
import {landmarks,sculpt} from './topology.mjs';
import {buildExpressions} from './expressions.mjs';
import {rng} from './design.mjs';
import {ink,ellipse,tint,smooth} from './surface.mjs';

function drawFace(c,n,p,f){
 const {ex,ey,ew,eh,ny,nw,nh,my}=f,random=rng(317);
 // The front half of the head has a planar unwrap in skull coordinates.
 // Reserve an off-face strip of the UV atlas for the lid line, mouth,
 // teeth and tongue. Vertex order stays identical across all palettes.
 ['#35202a','#551b2b','#fff7e2','#f27986'].forEach((col,i)=>{
  c.fillStyle=col;c.fillRect(i*n/8,0,n/8,n*.027);
 });
 c.translate(n/2,n/2);c.scale(n/1.76,-n/1.76);

 const wash=(x,y,w,h,color,alpha)=>{
  c.save();c.translate(x,y);c.scale(w,h);
  const g=c.createRadialGradient(0,0,0,0,0,1);
  g.addColorStop(0,color);g.addColorStop(1,color+'00');
  c.globalAlpha=alpha;c.fillStyle=g;c.fillRect(-1,-1,2,2);c.restore();
 };
 if(p.beard){
  const beard=tint(p.hair,p.skin,.23*(1-p.beard)),depth=my-.106-(1-p.beard)*.166;
  const alpha=smooth(p.beard/.24);
  const traceBeard=(inset=0)=>{
   c.beginPath();
   c.moveTo(-.64+inset,-.12-inset*.3);
   c.bezierCurveTo(-.52+inset,depth,-.28,depth+.125-inset*.2,-.22,depth+.042-inset*.15);
   c.quadraticCurveTo(0,depth-.072-inset*.1,.22,depth+.042-inset*.15);
   c.bezierCurveTo(.28,depth+.125-inset*.2,.52-inset,depth,.64-inset,-.12-inset*.3);
   c.quadraticCurveTo(.58-inset,-.48,.48-inset,-.74);
   c.lineTo(-.48+inset,-.74);
   c.quadraticCurveTo(-.58+inset,-.48,-.64+inset,-.12-inset*.3);
   c.closePath();
  };
  c.save();
  // Soft feathered jaw contour stays inside the front-hemisphere UV boundary in profile.
  c.fillStyle=beard;
  for(const [inset,a] of [[-.035,.16],[-.015,.34],[.005,.62],[.025,1]]){
   c.globalAlpha=alpha*a;
   traceBeard(inset);
   c.fill();
  }
  c.globalAlpha=alpha;
  traceBeard(0);
  c.clip();
  const stubble=rng(411);
  c.lineWidth=.004;
  // Harmonize stubble grain with hair & skin tone (never bright cream on dark beards).
  for(const [col,a,count] of [[tint(p.hair,p.skin,.42),.26,700],[tint(p.hair,'#1a0d14',.35),.24,700]]){
   c.strokeStyle=col;c.globalAlpha=alpha*a;
   for(let i=0;i<count;i++){
    const x=(stubble()-.5)*1.24,y=-.7+.56*stubble();
    c.beginPath();c.moveTo(x,y);c.lineTo(x*.981,y-.013);c.stroke();
   }
  }
  c.restore();
 }
 for(const s of [-1,1]){
  const cx=s*(.38+.18*p.gap),cy=ey-eh-.101;
  wash(cx,cy,.184,.095,'#f1434a',p.blush*.76);
  for(let i=0;i<Math.round(p.freckles*20);i++){
   const x=cx+s*(random()-.5)*.215,y=cy+(random()-.5)*.071,r=.005+.008*random();
   ellipse(c,x,y,r,r*.91,tint(p.skin,'#651f17',.45+random()*.44));
  }
  c.save();c.translate(s*ex,f.browY);c.scale(s,1);c.rotate((p.browTilt-.5)*.77);
  const w=ew*1.1,t=.009+.038*p.brow,a=p.arch*.066;
  c.fillStyle=tint(p.hair,'#2e1725',.34);
  c.beginPath();c.moveTo(-w,-t*.54);
  c.quadraticCurveTo(-w*1.14,t,-w*.76,t*1.08);
  c.bezierCurveTo(-w*.1,a*1.58+t,w*.79,a+t,w*1.04,-.006);
  c.bezierCurveTo(w*.44,a*.94-t*.7,-w*.01,a*1.08-t,-w*.79,-t);
  c.closePath();c.fill();c.restore();
 }
 // Blush and nostril ink follow the same landmarks as the raised bridge.
 wash(0,ny,nw*1.2,nh*1.35,'#c75334',.29);
 wash(-.013,ny+.015,nw*.4,nh*.43,'#ffecbb',.29);
 for(const s of [-1,1])ellipse(c,s*nw*.545,ny-.40*nh,nw*.136,nh*.076,tint(p.skin,'#581d1c',.69),s*.26);
 if(p.stache>0.16)for(const s of [-1,1]){
  c.save();c.translate(0,(my+ny-nh*.46)*.5);c.scale(s*(.105+p.stache*.139),.067*p.stache);
  c.beginPath();c.moveTo(0,.35);c.bezierCurveTo(.53,1.58,.81,-.43,1.08,-.43);
  c.bezierCurveTo(.8,-.94,.27,-.8,0,-.16);c.fillStyle=p.hair;c.fill();c.restore();
 }
}

function eyeball(p,f,e,kit,skull){
 const aim=new T.Bone();aim.name='EyeAim'+(e.s>0?'Left':'Right');
 aim.position.set(e.cx,e.cy,e.cz);skull.add(aim);
 const g=new T.SphereGeometry(e.radius,56,40),{position,uv}=g.attributes;
 for(let i=0;i<position.count;i++){
  const front=position.getZ(i)>0;
  uv.setXY(i,front?.5+position.getX(i)/(2*e.radius):.01,front?.5+position.getY(i)/(2*e.radius):.01);
 }
 const mat=ink(512,512,'#fffaea',(c,n)=>{
  c.translate(n/2,n/2);
  const r=n*.5*Math.min(f.ew,f.eh*1.23)/e.radius*(.53+.405*p.irisSize);
  const pupil=r*(.43+.42*p.pupil);
  const paint=c.createLinearGradient(0,-r,0,r);
  paint.addColorStop(0,'#2b1d2b');paint.addColorStop(.58,p.iris);
  paint.addColorStop(1,tint(p.iris,'#ffb15c',.32));
  ellipse(c,0,0,r,r,'#32202b');
  ellipse(c,0,0,r*.93,r*.93,paint);
  ellipse(c,0,-.045*r,pupil,pupil,'#241925');
  ellipse(c,-r*.30,-r*.34,r*.207,r*.207,'#ffffff');
  ellipse(c,r*.35,r*.34,r*.081,r*.081,'#fff9e3');
 });
 mat.roughness=.55;
 const ball=kit.mesh(aim,g,mat);
 ball.name='Eye'+e.s;
 ball.rotation.set(.012/e.radius,e.s*.344,0);
 ball.castShadow=ball.receiveShadow=false;
 if(mat.userData?.pngBuffer)ball.userData={...(ball.userData||{}),irisPngBuffer:mat.userData.pngBuffer};
 return aim;
}

let master;
export function portrait(p,skull,kit,rig){
 const f=landmarks(p);
 const model=sculpt(p,f);
 const g=geometry(model.positions,model.indices,model.uv);
 const nAttr=g.attributes.normal;
 for(const [a,b] of model.seam){
  const n=new T.Vector3().fromBufferAttribute(nAttr,a).add(new T.Vector3().fromBufferAttribute(nAttr,b)).normalize();
  nAttr.setXYZ(a,n.x,n.y,n.z);nAttr.setXYZ(b,n.x,n.y,n.z);
 }
 // The neutral master is generated once. In legacy mode, the identity delta
 // stays active at index 0. In smplRig mode, Identity is baked directly into
 // base positions so exported glTFs carry only the 52 ARKit + 4 corrective keys.
 if(!master){
  const neutral=Object.fromEntries(Object.keys(p).map(k=>[k,.5]));
  master=new Float32Array(sculpt(neutral,landmarks(neutral)).positions);
 }
 const exprAttrs=buildExpressions(model.points,f);
 if(rig._smplRig){
  g.morphTargetsRelative=true;
  g.morphAttributes.position=exprAttrs;
 }else{
  const shape=g.attributes.position.array.map((x,i)=>x-master[i]);
  g.setAttribute('position',new T.BufferAttribute(master,3));
  g.morphTargetsRelative=true;
  const identity=new T.BufferAttribute(shape,3);identity.name='Identity';
  g.morphAttributes.position=[identity,...exprAttrs];
 }
 g.setAttribute('skinWeight',new T.Float32BufferAttribute(model.weights,4));
 g.setAttribute('skinIndex',new T.Uint16BufferAttribute(model.joints,4));
 const mat=ink(1024,1024,p.skin,(c,n)=>drawFace(c,n,p,f));
 mat.side=T.DoubleSide;mat.roughness=.78;
 if(mat.userData?.pngBuffer)rig.faceTexturePng=mat.userData.pngBuffer;
 const face=new T.SkinnedMesh(g,mat);
 face.name='Portrait';face.frustumCulled=false;face.castShadow=true;
 if(!rig._smplRig)face.morphTargetInfluences[0]=1;
 const base=new T.Bone(),jaw=new T.Bone();
 base.name='Cranium';jaw.name='Jaw';
 skull.add(base);base.add(jaw);
 jaw.position.set(0,f.my+.218,f.skin(0,f.my)-.435);
 const inverse=new T.Matrix4().makeTranslation(...jaw.position.clone().negate().toArray());
 // Like the limbs, keep the skinned mesh at scene level for glTF.
 rig.root.add(face);
 face.bind(new T.Skeleton([base,jaw],[new T.Matrix4(),inverse]),new T.Matrix4());
 rig.portrait=face;rig.jaw=jaw;rig.landmarks=f;
 rig.eyes=f.eyes.map(e=>eyeball(p,f,e,kit,base));
 if(rig.eyes[0]?.children?.[0]?.userData?.irisPngBuffer){
  rig.irisTexturePng=rig.eyes[0].children[0].userData.irisPngBuffer;
 }
 return f;
}
