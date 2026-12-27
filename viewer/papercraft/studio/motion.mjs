import * as T from './vendor/three.module.min.js';
import {sin,cos,PI,tau,clamp} from './mesh.mjs';
import {perform} from './expressions.mjs';
import {rng} from './design.mjs';

export const actions={Idle:4,Wave:3.2,Walk:1.24,Run:0.68,Dance:2.6,Jump:1.65,Curious:4.4,Story:5.2,Gasp:3.4,Wink:2.6};
const smooth=x=>clamp(x)**2*(3-2*clamp(x));
const pulse=(x,a,b,d)=>smooth((x-a)/d)*smooth((b-x)/d);

// Stable in time, so pauses and slider edits never reroll a gesture.
export function behavior(t,p){
 const slot=8-5.2*p.chance,part=Math.floor(t/slot),f=(t/slot)%1;
 const r=rng(part+583*p.motionSeed),level=pulse(f,.05,.97,.22);
 return {look:(r()-.5)*level*p.look,tilt:(r()-.5)*level*.28,
  nod:level*sin(f*tau*2)*r()*.12,raise:r(),side:r()<.5?-1:1,level,
  smile:level*r()};
}
export function pose(rig,t,action='Idle',live=false,params=rig.p){
 const {hips,leg,chest,neck,hipY}=rig,p=params;
 const u=t/actions[action]%1,a=tau*u,b=sin(a),c=cos(a);
 const extra=live?behavior(t,p):null;
 const energy=.36+1.08*p.energy, swing=energy*p.swing, bounce=p.bounce*energy;
 const idle=action==='Idle',walk=action==='Walk',run=action==='Run',wave=action==='Wave',dance=action==='Dance',jump=action==='Jump',look=action==='Curious';
 const runScale=Math.min(energy,1.16);
 const runFlight=run?(0.085+0.075*p.bounce)*(.5-.5*cos(a*2))*runScale:0;
 const reach=wave?pulse(u,.03,.94,.21):0;
 const watch=look?pulse(u,.12,.87,.19):0;
 const lift=jump?Math.max(0,-cos(a*1.34-1.11)):0;
 const prep=jump?(pulse(u,.02,.38,.14)+pulse(u,.63,.94,.14)):0;
 const story=action==='Story'?pulse(u,.025,.942,.09):0;
 const gasp=action==='Gasp'?pulse(u,.20,.82,.16):0;
 const wink=action==='Wink'?pulse(u,.21,.56,.082):0;
 const syllable=story*(.5+.5*sin(a*7+.9*sin(a*3)));
 const turn=(extra?.look||0)+watch*.59+story*.23*sin(a)+wink*.11;
 const bob=sin(a*2);
 const stance=.011+.146*p.stance;
 const crouch=.05+.036*bounce*(1+b)+(run?.11+.04*p.bounce*(1+cos(a*2)):0)+(dance?.32*bounce*(1+bob):0)+.78*prep+.52*lift;
 const shift=dance?.115*energy*b:idle?.023*b:0;
 const step=run?.60*runScale*b:walk?.43*energy*b:0;
 hips.position.set(shift,hipY-leg*(1-cos(stance)*cos(crouch)*cos(step))+lift*(.23+.6*bounce)+runFlight,0);
 hips.rotation.y=run?.22*runScale*b:walk?.12*b:dance?.19*b:0;
 chest.rotation.set((p.lean-.5)*.49+(run?.33+.045*bob:0)+(dance?.086:.028)*bob+.16*prep,
   (run?-.34*runScale*b:walk?-.27*b:dance?.22*b:idle?.046*b:-.07*reach),-shift*.95-.064*reach-.08*watch);
 chest.scale.y=1+.016*energy*b;
 neck.rotation.set((run?-.22:0)+p.nod*(.053*bob+.19*prep-.17*lift+.23*watch-.24*gasp+.13*syllable+(extra?.nod||0)),
  turn+(run?.04*b:idle?.072*c:.08*b), (p.tilt-.5)*.73+.05*b+.13*reach-.22*watch+.16*wink+(extra?.tilt||0));
 for(const {s,thigh,knee,ankle} of rig.legs){
  const runFold=run?(.64*Math.max(0,c*s)+.34*Math.max(0,-b*s))*runScale:0;
  const fold=Math.min(1.32,crouch+(walk?.48*Math.max(0,c*s)*energy:0)+runFold);
  const tilt=s*stance+shift/leg;
  thigh.rotation.order='ZXY';
  thigh.rotation.set(-fold-step*s,0,tilt);
  knee.rotation.x=fold*2;
  ankle.quaternion.copy(thigh.quaternion).multiply(knee.quaternion).invert()
    .multiply(new T.Quaternion().setFromAxisAngle(new T.Vector3(0,1,0),s*p.toe*.55));
 }
 if(rig.skirt || rig.skirts?.length){
  const angles=rig.legs.map(({thigh})=>thigh.rotation.x);
  const backInf=smooth(Math.max(...angles)/1.07);
  const frontInf=smooth(-Math.min(...angles)/1.07);
  const targets=rig.skirts?.length?rig.skirts:[rig.skirt];
  for(const sk of targets){
   if(sk?.morphTargetInfluences?.length>=2){
    sk.morphTargetInfluences[0]=backInf;
    sk.morphTargetInfluences[1]=frontInf;
   }
  }
 }
 for(const {s,upper,elbow,wrist} of rig.arms){
  const salute=s===1?reach:0;
  const spont=extra && extra.side===s && extra.raise>.44?extra.level:0;
  const spread=run?.15+.22*p.armAngle:.18+.49*p.armAngle+.037*b;
  const runSwing=Math.min(swing,1.15);
  upper.rotation.order='ZXY';
  upper.rotation.set((run?s*b*1.28*runSwing-.14:walk?s*b*1.04*swing:0)+prep*.48-.18*lift-.42*spont-.12*salute,
    0,s*(spread+salute*(1.01+.13*swing)+lift*1.69+spont*.42+(dance?swing*(1.17+.77*s*b):0)));
  elbow.rotation.set(run?-1.34-.22*s*b*runSwing:-.18-(walk?.14:.025)*energy-.62*spont-(dance?.43+.23*bob:0),
    0,s*(-.041+salute*(1.0+.57*sin(a*3)*swing)+spont*.37+(dance?.39*bob:0)));
  wrist.rotation.set(-.065+salute*.16,-s*(.22*salute+.12*spont),s*salute*sin(a*3-.55)*.34);
 }
 const interval=live?5.8-4*p.blink:actions[action];
 const progress=(t/interval+.27)%1;
 const closed=p.blink?pulse(progress,.46,.46+.17/interval,.073/interval):0;
 const drive={...p};
 const add=(name,amount)=>drive[name]=clamp((drive[name]||0)+amount);
 const both=(name,amount)=>{add(name+'Left',amount);add(name+'Right',amount)};
 both('eyeBlink',closed);
 add('eyeBlinkLeft',wink);
 both('eyeWide',.91*gasp+.46*lift+.28*watch+(run?.18:0));
 both('eyeSquint',.4*prep+.21*reach+(run?.22:0));
 both('browDown',run?.42:0);
 both('cheekSquint',.40*reach+.28*wink);
 both('mouthSmile',.42*reach+.39*lift+.48*(extra?.smile||0));
 add('mouthSmileLeft',wink*.92);add('mouthDimpleLeft',wink*.49);
 both('browOuterUp',.52*reach+.68*gasp);
 add('browOuterUpRight',.76*watch+.82*wink+story*.61);
 add('browDownLeft',watch*.42+story*.37*(1-syllable));
 add('browInnerUp',.89*gasp+.25*lift+.24*syllable);
 add('jawOpen',.82*gasp+.64*syllable+.20*lift+.11*reach+(run?.32+.12*(.5+.5*bob):0));
 add('mouthFunnel',.67*gasp+.4*syllable*(1+sin(a*3)));
 add('mouthPucker',.45*story*smooth(sin(a*5)));
 add('mouthUpperUpLeft',story*.35*syllable);
 add('mouthStretchLeft',run?.22:0);
 add('mouthStretchRight',.28*story*(1-syllable)+(run?.22:0));
 const gaze=turn*.81+(idle?.13*sin(a):0);
 add('eyeLookOutLeft',gaze);add('eyeLookInRight',gaze);
 add('eyeLookInLeft',-gaze);add('eyeLookOutRight',-gaze);
 both('eyeLookUp',.45*gasp+.35*lift);
 perform(rig,drive,.115*gasp-.07*prep+.044*lift+.034*syllable+.12*(p.stretch||0)-.09*(p.squash||0));
 if(rig.hair)rig.hair.morphTargetInfluences[0]=energy*((dance?.52:run?.46:walk?.31:.105)*sin(a-.96)+(run?.22:0)-watch*.28-reach*.21)+.21*turn;
}
// Bake the same local joint transforms used in the live editor into glTF.
export function clips(rig,params){
 const joints=[];
 rig.root.traverse(node=>{if((node.isGroup||node.isBone) && node.name && node!==rig.root)joints.push(node)});
 return Object.entries(actions).map(([name,duration])=>{
  const count=Math.ceil(duration*24),times=[],curves=[];
  for(const node of joints)for(const property of ['position','quaternion','scale'])
   curves.push({node,property,values:[]});
  const expressions=[],hair=[],skirt=[];
  for(let i=0;i<=count;i++){
   const t=i/count*duration;
   times.push(t);pose(rig,i===count?0:t,name,false,params);
   expressions.push(...rig.portrait.morphTargetInfluences);
   if(rig.skirt)skirt.push(...rig.skirt.morphTargetInfluences);
   if(rig.hair)hair.push(rig.hair.morphTargetInfluences[0]);
   for(const track of curves)track.values.push(...track.node[track.property].toArray());
  }
  const tracks=[new T.NumberKeyframeTrack('Portrait.morphTargetInfluences',times,expressions)];
  if(rig.skirt)tracks.push(new T.NumberKeyframeTrack('Skirt.morphTargetInfluences',times,skirt));
  if(rig.hair && params.length>.21)tracks.push(new T.NumberKeyframeTrack('Hair.morphTargetInfluences',times,hair));
  for(const {node,property,values} of curves){
   const rotation=property==='quaternion',n=rotation?4:3;
   // Constant transforms can differ between actions, so each clip must
   // restore them on playback as well.
   const Track=rotation?T.QuaternionKeyframeTrack:T.VectorKeyframeTrack;
   if(values.some((v,i)=>Math.abs(v-values[i%n])>1e-6))
    tracks.push(new Track(node.name+'.'+property,times,values));
   else tracks.push(new Track(node.name+'.'+property,[0,duration],[...values.slice(0,n),...values.slice(0,n)]));
  }
  return new T.AnimationClip(name,duration,tracks);
 });
}
