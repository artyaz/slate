import * as T from './vendor/three.module.min.js';
import {group,mix,sin,cos,tau,PI} from './mesh.mjs';
import {grid,profile,tones,smooth,bell,tint} from './surface.mjs';

// Keep folds, pocket and placket registered to the same garment surface.
export function sweater(rig,kit,makeFabric,waist,shoulder){
 const {chest,trunk,p}=rig;
 kit.oval(chest,kit.skin(p.skin),0,trunk+.032,0,.191,.284,.19);
 const top=group(chest,'Sweater'),bottom=.066-.228*p.hem,ht=trunk-bottom;
 // The fabric gradient is drawn in sRGB by Canvas.
 const lower=new T.Color(p.shirt).convertLinearToSRGB()
  .lerp(new T.Color(p.shirt2).convertLinearToSRGB(),p.gradient*.94).convertSRGBToLinear();
 const rib=kit.cloth(mix(lower,'#612633',.075)),highlight=kit.cloth(mix(p.shirt,'#fff6dd',.6));
 const shoulderW=shoulder*.99;
 const outline=profile([
  [0,.935*waist,.705*waist],[.075,.97*waist,.728*waist],[.17,1.04*waist,.769*waist],
  [.30,1.049*waist,.789*waist],[.57,.984*waist,.747*waist],
  [.76,shoulderW+.036,.696*waist],[.85,shoulderW,.646*waist],
  [.926,shoulderW*.87,.583*waist],[.98,.275,.238],[1,.224,.21]
 ]);
 function point(u,v,offset=0){
  const [,w,d]=outline(v),a=tau*(u-.5);
  const curve=.054*sin(PI*v)**2+.028*bell((v-.26)/.17)*smooth(v/.17);
  return [sin(a)*(w+offset),bottom+ht*v,cos(a)*(d+offset)+curve,u,v];
 }
 const cloth=kit.cloth(makeFabric(p,true)).clone();
 const jersey=grid(72,40,point);
 cloth.vertexColors=true;
 tones(jersey,(_,y)=>{
  const k=1-.19*smooth((y-trunk+.29)/.29);
  return [k,k,k];
 });
 kit.mesh(top,jersey,cloth).name='Jersey';
 kit.rings(top,rib,[[bottom-.005,.942*waist,.711*waist],[bottom+.018*ht,.962*waist,.729*waist],[bottom+.081*ht,.986*waist,.745*waist]],56);
 const collar=.029+.125*p.collar;
 // Roll inwards at the neckline rather than closing a flat disc under the chin.
 const neck=profile([[0,-.044,.283],[.21,-.008,.262],[.67,collar*.84,.242],[.8,collar,.235],[.93,collar-.006,.204],[1,collar-.032,.175]]);
 kit.mesh(top,grid(56,18,(u,v)=>{
  const [,y,r]=neck(v),a=tau*(u-.5);
  return [r*sin(a),trunk+y,.933*r*cos(a)];
 }),kit.cloth(tint(p.shirt,'#442034',.085))).name='Collar';
 if(p.hood)hood(top,kit,rig,point,collar,highlight);
 if(p.pocket){
  const width=.054+.061*p.pocket;
  const panel=cloth.clone();panel.vertexColors=true;panel.side=T.DoubleSide;
  if(p.zip){
   // Split hoodie pockets flanking the front zipper cleanly with zero clipping.
   const pg=group(top,'Pocket');
   const gap=.011+.009*p.zip;
   for(const s of [-1,1]){
    const halfMesh=grid(24,24,(u,v)=>{
     const outer=u; // 0 = inner zipper edge, 1 = outer slanted edge
     const span=Math.max(.024,(width-gap)*(1-.44*smooth((v-.24)/.76)));
     const uGarment=.5+s*(gap+outer*span);
     const h=.113+(.144+.089*p.pocket)*v+.009*outer*outer;
     const loft=.008+.019*sin(PI*v)*sin(PI*outer)+.009*bell((outer-.94)/.08);
     return point(uGarment,h,loft);
    },s<0,false);
    tones(halfMesh,(_,y,z,i)=>{
     const u=i%25/24,v=Math.floor(i/25)/24;
     const edge=Math.min(u,1-u,v,1-v);
     const k=.875-.28*bell(edge/.03)+.11*bell((edge-.07)/.035)-.07*u;
     return [k,k,k];
    });
    kit.mesh(pg,halfMesh,panel).name=s<0?'PocketRight':'PocketLeft';
   }
  }else{
   const pocket=grid(48,24,(u,v)=>{
    const side=2*u-1;
    const half=width*(1-.44*smooth((v-.24)/.76));
    const h=.113+(.144+.089*p.pocket)*v+.01*side*side;
    const loft=.009+.022*sin(PI*v)*(1-side*side)+.011*bell((Math.abs(side)-.94)/.08);
    return point(.5+side*half,h,loft);
   },false,false);
   tones(pocket,(_,y,z,i)=>{
    const side=Math.abs(i%49/24-1),v=Math.floor(i/49)/24;
    const edge=Math.min(1-side,v,1-v);
    const k=.875-.30*bell(edge/.025)+.12*bell((edge-.063)/.03)-.09*side;
    return [k,k,k];
   });
   kit.mesh(top,pocket,panel).name='Pocket';
  }
 }
 if(p.zip){
  const maxV=p.hood?.94:.96;
  const trace=Array.from({length:21},(_,i)=>point(.5,maxV*i/20,.013).slice(0,3));
  if(!p.hood)trace.push([0,trunk,.255],[0,trunk+collar,.231]);
  kit.tube(top,p.ink,trace,.01+.014*p.zip,38);
  if(p.hood){
   const [px,py,pz]=point(.5,.88,.024);
   kit.oval(top,highlight,px,py,pz,.021,.046,.018);
  }else{
   kit.oval(top,highlight,0,trunk+collar-.036,.25,.021,.051,.018);
  }
 }
 return {bottom,ht,rib,highlight};
}

function hood(top,kit,{trunk,p},point,collar,highlight){
 const h=p.hood,fold=kit.cloth(p.shirt).clone();fold.vertexColors=true;
 // A continuous cowl. Front ends nest into the collar, the back gathers
 // into a low central fold, then doubles over into the darker lining.
 const section=profile([
  [0,0,-.04,0,.62],[.16,.16,.025,.40,.79],[.31,.27,.11,.73,.96],
  [.49,.53,.066,.93,.87],[.72,.87,.095,1,1],[.81,1,.04,.89,1],
  [.91,.79,-.025,.51,.55],[1,.19,-.07,0,.41]
 ]);
 const g=grid(88,32,(u,v)=>{
  const a=tau*(u-.5),back=(1-cos(a))/2,side=Math.abs(sin(a));
  const [,rise,roll,spread]=section(v);
  const depth=.085+(.271+.241*h)*back**2;
  const y=trunk-depth+rise*(depth+collar*.62+.047*back+.039*side)-.035*bell(a/.42);
  const r=.236+roll*(.56+.44*h)+spread*(.047+.135*h)*side;
  const d=.235+roll+spread*back*(.118+.137*h)+back*(1-rise)*.082;
  return [sin(a)*r,y,cos(a)*d];
 });
 tones(g,(_,y,z,i)=>{
  const k=section(Math.floor(i/89)/32)[4];return [k,k,k];
 });
 kit.mesh(top,g,fold).name='Hood';
 for(const s of [-1,1]){
  const path=[[s*.119,trunk+collar*.32,.252]];
  for(let i=0;i<6;i++)path.push(point(.5+s*(.046+i*.002),.953-i*(.019+.026*h),.021).slice(0,3));
  kit.tube(top,highlight,path,.011);
  kit.oval(top,highlight,...path.at(-1),.014,.027,.014);
 }
}

export function skirt({p,hips,leg},kit,waist,socket){
 const r=Math.max(waist*.97,socket*2.12),w=r+.069+.227*p.flare,d=.364+.14*p.flare;
 const h=leg*(.18+p.skirt*.477);
 // Trace the inside down to the hem, wrap around its rolled edge and
 // return up the exterior. No fan or coincident second skirt at the hem.
 const section=profile([
  [0,.05,r-.031,.316,.32],[.31,-.71*h,w*.938-.026,d*.959-.027,.42],
  [.43,-h+.021,w-.028,d-.028,.56],[.46,-h+.002,w-.021,d-.022,.88],
  [.48,-h,w-.01,d-.01,1],[.51,-h+.014,w,d,1],[.54,-h+.03,w-.002,d-.001,.77],
  [.67,-.73*h,w*.947,d*.963,1],[.93,0,r,.353,1],[1,.075,r*.98,.313,.88]
 ]);
 const mat=kit.cloth(p.pants).clone();mat.vertexColors=true;
 const g=grid(64,48,(u,v)=>{
  const a=tau*(u-.5),[,y,x,z]=section(v);
  const fold=.009*cos(a*8)*smooth(-y/h);
  return [sin(a)*(x+fold),y,cos(a)*(z+fold)-.028*smooth(-y/h)];
 });
 tones(g,(_,y,z,i)=>{
  const k=section(Math.floor(i/65)/48)[4];return [k,k,k];
 });
 // Clear swinging thighs, while keeping the waist anchored.
 g.morphTargetsRelative=true;
 g.morphAttributes.position=[-1,1].map(s=>{
  const pos=g.attributes.position,arr=new Float32Array(pos.count*3);
  for(let i=0;i<pos.count;i++){
   const y=pos.getY(i),z=pos.getZ(i);
   const flex=Math.max(0,-y)*smooth((s*z+.04)/.28);
   arr[i*3+1]=flex*.34;
   arr[i*3+2]=s*flex*.95;
  }
  const attr=new T.BufferAttribute(arr,3);attr.name=s<0?'Back':'Front';return attr;
 });
 const mesh=kit.mesh(hips,g,mat);mesh.name='Skirt';return mesh;
}
