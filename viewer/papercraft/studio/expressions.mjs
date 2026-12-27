import * as T from './vendor/three.module.min.js';
import {clamp} from './mesh.mjs';
import {smooth,bell} from './surface.mjs';

// Left is the performer's left (+X), as in ARKit. Values use 0..1.
const pair=stem=>[stem+'Left',stem+'Right'];
export const families={
 'Jaw and tongue':['jawOpen','jawForward',...pair('jaw'),'tongueOut'],
 'Brows':['browInnerUp',...pair('browOuterUp'),...pair('browDown')],
 'Lids':[...pair('eyeBlink'),...pair('eyeSquint'),...pair('eyeWide')],
 'Gaze':['Up','Down','In','Out'].flatMap(d=>pair('eyeLook'+d)),
 'Cheeks and nose':['cheekPuff',...pair('cheekSquint'),...pair('noseSneer')],
 'Smile and frown':['Smile','Frown','Dimple','Stretch','Press'].flatMap(k=>pair('mouth'+k)),
 'Speech':['mouthClose','mouthFunnel','mouthPucker',...pair('mouth'),
  'mouthRollLower','mouthRollUpper','mouthShrugLower','mouthShrugUpper',
  ...pair('mouthUpperUp'),...pair('mouthLowerDown')]
};
export const channels=Object.values(families).flat();
const fixes=['SmileOpenLeft','SmileOpenRight','LidArcLeft','LidArcRight'];
export function buildExpressions(points,f){
 const names=[...channels,...fixes];
 const data=Object.fromEntries(names.map(k=>[k,new Float32Array(3*points.length)]));
 const {my,ny,browY,ex,ew}=f;
 for(let i=0;i<points.length;i++){
  const pt=points[i],{x,y,z,eye,u,v,oral=0,jaw=0}=pt;
  if(pt.back)continue;
  const set=(name,dx,dy,dz=0)=>{
   const a=data[name];a[i*3]=dx;a[i*3+1]=dy;a[i*3+2]=dz;
  };
  if(eye){
   const side=eye.s>0?'Left':'Right',k=pt.follow;
   const target=pt.line-.017*(1-u*u)-v*.0018;
   const dy=(target-y)*k;
   const depth=(shift,pad=.009)=>Math.max(0,eye.surface(x,y+shift)+pad-z)-
    Math.max(0,eye.surface(x,y)+.009-z);
   set('eyeBlink'+side,0,dy,depth(dy,.0115));
   set('LidArc'+side,0,0,depth(dy*.5,.0115)-depth(dy,.0115)*.5);
   const squint=dy*(v<0?.80:.44),wide=-dy*(v>0?.18:.065);
   set('eyeSquint'+side,0,squint,depth(squint));
   set('eyeWide'+side,0,wide,depth(wide));
   for(const [key,d] of [
    ['Up',v>0?.025:.014],
    ['Down',v>0?-.042:-.014],
    ['In',-.012*eye.s*u],
    ['Out',.012*eye.s*u]
   ]){
    const shift=k*d*(1-u*u);
    set('eyeLook'+key+side,0,shift,depth(shift));
   }
  }
  const front=smooth((z-.14)/.28);
  // Use the same landmarks as the painted arch. A high or wide brow should
  // still be carried by the muscle when it contracts toward the nose.
  const brow=bell((y-browY-.013)/.108)*bell((Math.abs(x)-ex)/(ew*1.65))*front*(eye?1-pt.follow:1);
  const cheek=bell((Math.abs(x)-.42)/.207)*bell((y-my-.127)/.153)*front*(eye?1-pt.follow:1);
  const mouth=oral**1.55,edge=mouth*Math.abs(u||0)**1.55;
  const top=mouth*(v>0?Math.abs(v):0),bot=mouth*(v<0?Math.abs(v):0);
  const inner=smooth((ex+.084-Math.abs(x))/.175);
  set('browInnerUp',0,.090*inner*brow,.015*inner*brow);
  set('cheekPuff',Math.sign(x)*.028*cheek,0,.074*cheek);
  set('jawOpen',0,pt.upperTooth ? -.063*Math.abs(v) : -.015*bot,.026*bot);
  set('jawForward',0,0,.018*bot);
  set('mouthClose',0,.156*bot-.03*top,.058*bot);
  set('mouthFunnel',-.32*x*mouth,.022*(top-bot),.064*mouth);
  set('mouthPucker',-.48*x*mouth,.012*(bot-top),.081*mouth);
  set('mouthRollLower',0,.015*bot,-.029*bot);
  set('mouthRollUpper',0,-.012*top,-.022*top);
  set('mouthShrugUpper',0,.035*top,.016*top);
  set('mouthShrugLower',0,.028*bot,.019*bot);
  if(pt.tongue){
   const pad=(1-1.6*u*u)*Math.sin(pt.h*1.83);
   set('tongueOut',0,.029-.038*pt.h,.189*pad);
  }
  for(const s of [-1,1]){
   const side=s>0?'Left':'Right',w=smooth(.5+s*x/.16);
   const arch=brow*w,crinkle=cheek*w;
   const sneer=bell((x-s*.124)/.092)*bell((y-ny)/.087)*front*(eye?1-pt.follow:1);
   const pull=edge*w;
   set('browDown'+side,-s*.031*arch*inner,-.102*arch*(.25+.75*inner),.019*arch);
   set('browOuterUp'+side,0,.088*arch*(1-inner),.013*arch);
   set('cheekSquint'+side,0,.037*crinkle,.034*crinkle);
   set('noseSneer'+side,0,.034*sneer+.012*top*w,.02*sneer);
   set('jaw'+side,s*.009*jaw,0);
   set('mouth'+side,s*.055*mouth,0);
   set('mouthSmile'+side,s*.048*pull,.071*pull+.018*crinkle,.017*crinkle-.013*pull);
   set('SmileOpen'+side,-s*.024*pull,-.026*pull,.019*pull+.01*crinkle);
   set('mouthFrown'+side,-s*.012*pull,-.075*pull);
   set('mouthDimple'+side,s*.018*pull,.011*pull,-.035*pull);
   set('mouthStretch'+side,s*.066*pull,-.009*pull);
   set('mouthPress'+side,0,.012*(bot-top)*w,.012*mouth*w);
   set('mouthUpperUp'+side,0,.05*top*w,.019*top*w);
   set('mouthLowerDown'+side,0,-.053*bot*w,-.012*bot*w);
  }
 }
 return names.map(name=>{
  const attribute=new T.BufferAttribute(data[name],3);attribute.name=name;return attribute;
 });
}

// The same solver drives interactive previews and baked glTF clips.
export function perform(rig,input,stretch=0){
 const {portrait,jaw,eyes,head,headSize}=rig;
 const raw={};
 const a=Object.fromEntries(channels.map(k=>{
  const v=Number.isFinite(input?.[k])?clamp(input[k]):0;
  if(v>1e-4)raw[k]=v;
  return [k,v];
 }));
 const open=Math.max(a.jawOpen,.72*a.tongueOut,.21*a.mouthFunnel);
 a.jawOpen=open;
 // A bilateral lip press can seal the lips even with a little space between
 // the teeth. Keep one-sided acting, breath, speech shapes and open jaws free.
 const press=smooth(Math.min(a.mouthPressLeft,a.mouthPressRight)/.45)
  *(1-smooth((open-.16)/.22))*(1-Math.max(a.mouthFunnel,a.mouthPucker,a.tongueOut));
 a.mouthClose=open*Math.max(a.mouthClose,.92*press);
 const travel=a.jawLeft-a.jawRight;
 // Opposing inputs share a finite movement budget around each hinge.
 const cap=(keys,max)=>{
  const sum=keys.reduce((total,k)=>total+a[k],0);
  if(sum>max)for(const k of keys)a[k]*=max/sum;
 };
 cap(['mouthPucker','mouthFunnel'],1.15);
 cap(['mouthClose','mouthRollLower','mouthRollUpper'],1);
 cap(['mouthShrugLower','mouthPressLeft','mouthPressRight'],1+open);
 jaw.rotation.set(.34*open,travel*.085,0);
 jaw.position.z=rig.landmarks.skin(0,rig.landmarks.my)-.435+.049*a.jawForward;
 for(let i=0;i<2;i++){
  const side=i?'Left':'Right',s=i?1:-1;
  // Close the final slit of sclera smoothly on near-complete blinks. Leave
  // half blinks and individual eye timing alone. Keep the input keys intact.
  const lid=a['eyeBlink'+side];
  const blink=a['eyeBlink'+side]=lid+(1-lid)*smooth((lid-.84)/.12);
  cap(['mouthSmile'+side,'mouthFrown'+side],1.05);
  cap(['mouthSmile'+side,'mouthStretch'+side,'mouthDimple'+side],1.28);
  a['SmileOpen'+side]=open*a['mouthSmile'+side];
  a['LidArc'+side]=4*blink*(1-blink);
  const up=a['eyeLookUp'+side]-a['eyeLookDown'+side];
  const out=a['eyeLookOut'+side]-a['eyeLookIn'+side];
  const lookDown=Math.max(0,-up);
  // Subtle nasal focal convergence prevents parallel infinity ("glassy") stare.
  const vergence=.024*(1-.6*Math.abs(out))*(1-blink);
  eyes[i].rotation.set(-.34*up,s*(.39*out-vergence),0,'YXZ');
  // Furrowed brows and downward gaze naturally engage lids and temper glassy eyeWide.
  const browFurrow=a['browDown'+side]*(1-.55*Math.max(a.browInnerUp,a['browOuterUp'+side]));
  a['eyeWide'+side]*=(1-.35*browFurrow)*(1-.28*lookDown);
  a['eyeSquint'+side]=clamp(a['eyeSquint'+side]+.16*browFurrow*(1-.7*a['eyeWide'+side]));
  cap(['eyeWide'+side,'eyeSquint'+side],1);
  for(const key of ['eyeSquint','eyeWide','eyeLookUp','eyeLookDown','eyeLookIn','eyeLookOut'])a[key+side]*=1-blink;
 }
 const clampedStretch=clamp(Number.isFinite(stretch)?stretch:0,-.10,.14);
 const scale=1+clampedStretch;
 head.scale.set(headSize/Math.sqrt(scale),headSize*scale,headSize/Math.sqrt(scale));
 for(const [name,index] of Object.entries(portrait.morphTargetDictionary))
  portrait.morphTargetInfluences[index]=name==='Identity'?1:a[name];
 rig._facialState={input:raw,stretch:clampedStretch,fromPerformance:false};
}
