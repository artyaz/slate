import * as T from './vendor/three.module.min.js';
import {tools,group} from './mesh.mjs';
import {sweater,skirt} from './garments.mjs';
import {fabric} from './print.mjs';
import {face} from './head.mjs';
import {bone,armSurface,legSurface,hand,applyHandGrip} from './limbs.mjs';
import {sneaker,shoePaint} from './shoes.mjs';
import {createBodyModel,buildBaseBody} from './body.mjs';
import {equipWardrobe} from './wardrobe/registry.mjs';
import {upgradeRigToSmplH} from './smpl_rig.mjs';

export function character(settings,makeFabric=fabric,options=null){
 const smplRig=Boolean(options?.smplRig);
 const p=Object.fromEntries(Object.entries(settings).map(([k,v])=>[k,typeof v==='number'?v/100:v]));
 if(smplRig)p.__captureHairGuides=true;
 const root=new T.Group();root.name='Character';
 const kit=tools();
 const size=.79+.41*p.feet,ankleH=(.214+.084*p.soleHeight)*size;
 const leg=.666+.52*p.height+.405*p.legs;
 const trunk=.783+.36*p.height+.13*(1-p.legs);
 const headSize=.812+.342*p.head;
 const hipY=leg+ankleH;
 const hips=group(root,'Hips',0,hipY);
 const chest=group(hips,'Chest'),neck=group(chest,'Neck',0,trunk-.02);
 const head=group(neck,'Head',0,.16+.616*headSize,.038);head.scale.setScalar(headSize);
 const rig={root,hips,chest,neck,head,hipY,ankleH,leg,trunk,headSize,legs:[],arms:[],hands:{left:null,right:null},p,_smplRig:smplRig};
 face(p,head,kit,rig);

 const wardrobe=options?.wardrobe || settings?.wardrobe || null;
 const useAnatomical=Boolean(smplRig || options?.anatomical || settings?.anatomical || wardrobe);

 if(useAnatomical){
  const body=createBodyModel(p,{trunk,leg,ankleH,hipY,headSize});
  rig.body=body;
  const leather=shoePaint(p);
  for(const s of [-1,1]){
   const upper=bone(chest,'Shoulder'+s,s*body.shoulderX,body.shoulderY);
   const reach=body.armReach;
   const elbow=bone(upper,'Elbow'+s,0,-reach);
   const wrist=group(elbow,'Wrist'+s,0,-reach*.87);
   const handRig=hand(p,wrist,s,kit);
   rig.arms.push({s,upper,elbow,wrist,hand:handRig});
   if(s>0)rig.hands.left=handRig;else rig.hands.right=handRig;
   const thigh=bone(hips,'Thigh'+s,s*body.thighSocket,0);
   const knee=bone(thigh,'Knee'+s,0,-leg*.5);
   const ankle=group(knee,'Ankle'+s,0,-leg*.5);
   sneaker(p,ankle,s,kit,leather);
   rig.legs.push({s,thigh,knee,ankle});
  }
  const defaultUnder=wardrobe?'briefs':'minimal';
  const underOpt=options?.undergarment ?? wardrobe?.undergarment ?? defaultUnder;
  buildBaseBody(rig,kit,body,{
   undergarment:underOpt,
   undergarmentColor:options?.undergarmentColor ?? wardrobe?.undergarmentColor ?? '#28252d',
   topUndergarmentColor:options?.topUndergarmentColor ?? wardrobe?.topUndergarmentColor ?? '#f2ede4',
  });
  if(wardrobe)equipWardrobe(rig,kit,body,wardrobe);
  applyHandGrip(rig);
  if(smplRig)upgradeRigToSmplH(rig,body);
  return rig;
 }

 const waist=.368+.182*p.build+.096*p.fit;
 const shoulder=Math.max(.268+.159*p.shoulders+.106*p.build+.07*p.fit,waist*.77);
 const {bottom,ht,rib,highlight}=sweater(rig,kit,makeFabric,waist,shoulder);
 const sleeve=kit.cloth(makeFabric(p,false)),leather=shoePaint(p);
 const socket=.181+.063*p.build+.04*p.baggy;
 const hipCap=y=>y>bottom-.02?waist*.62:1;
 kit.rings(hips,kit.cloth(p.pants),[
  [-.194,socket*.94,.168,-.032],
  [-.162,socket*1.53,Math.min(.242,hipCap(-.162)),-.026],
  [-.054,Math.min(socket*1.89,waist*.91),Math.min(.282,hipCap(-.054)),-.018],
  [.093,Math.min(socket*1.76,waist*.84),Math.min(.248,hipCap(.093)),-.004]
 ]);
 if(p.skirt)rig.skirt=skirt(rig,kit,waist,socket);
 for(const s of [-1,1]){
  const upper=bone(chest,'Shoulder'+s,s*(shoulder*.92+.022),trunk*.738);
  const reach=.308+.21*p.arms+.079*p.height;
  const elbow=bone(upper,'Elbow'+s,0,-reach);
  const wrist=group(elbow,'Wrist'+s,0,-reach*.87);
  const radius=.128+.058*p.fit+.036*p.build;
  armSurface(rig,kit,upper,elbow,s,reach,radius,sleeve,bottom,ht,rib,highlight);
  const handRig=hand(p,wrist,s,kit);
  rig.arms.push({s,upper,elbow,wrist,hand:handRig});
  if(s>0)rig.hands.left=handRig;else rig.hands.right=handRig;
  const thigh=bone(hips,'Thigh'+s,s*socket,0);
  const knee=bone(thigh,'Knee'+s,0,-leg*.5);
  const ankle=group(knee,'Ankle'+s,0,-leg*.5);
  const pr=Math.min(socket+.012,.147+p.baggy*.109+p.build*.033);
  legSurface(rig,kit,thigh,knee,s,pr,socket,waist,bottom);
  sneaker(p,ankle,s,kit,leather);
  rig.legs.push({s,thigh,knee,ankle});
 }
 applyHandGrip(rig);
 return rig;
}
