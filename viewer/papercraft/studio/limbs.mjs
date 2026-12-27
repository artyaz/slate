import * as T from './vendor/three.module.min.js';
import {clamp,sin,cos,PI,tau,loft,mix,group} from './mesh.mjs';
import {grid,profile,smooth} from './surface.mjs';

export function bone(parent,name,x,y){
 const joint=new T.Bone();joint.name=name;
 joint.position.set(x,y,0);parent.add(joint);
 return joint;
}

// One continuous envelope per layer, bound in the character's rest space.
// Blend above and below each hinge. Stiffer edges retain the printed cuff.
function bind(rig,kit,name,upper,lower,color,rows,blend,uvMap){
 const g=loft(rows,32),pos=g.attributes.position,uv=g.attributes.uv;
 const weights=[],indices=[];
 for(let i=0;i<pos.count;i++){
  const y=pos.getY(i);
  const t=smooth(.5+(lower.position.y-y)/(2*blend));
  weights.push(1-t,t,0,0);indices.push(0,t>0?1:0,0,0);
  if(uvMap)uv.setY(i,uvMap(y));
 }
 g.setAttribute('skinWeight',new T.Float32BufferAttribute(weights,4));
 g.setAttribute('skinIndex',new T.Uint16BufferAttribute(indices,4));
 upper.updateWorldMatrix(true,true);
 g.applyMatrix4(upper.matrixWorld);
 const object=new T.SkinnedMesh(g,kit.material(color));
 object.name=name;object.frustumCulled=false;
 object.castShadow=object.receiveShadow=true;
 rig.root.add(object);
 object.bind(new T.Skeleton([upper,lower]));
 return object;
}
function sections(shape,start,end,steps){
 const dims=profile(shape);
 return Array.from({length:steps+1},(_,i)=>{
  const y=start+(end-start)*i/steps;
  return [y,...dims(y).slice(1)];
 });
}

export function legSurface(rig,kit,thigh,knee,s,radius,socket,waist=.5,bottom=-.04){
 const {leg:L,p}=rig,end=p.skirt?.18:.333+.61*(1-p.shorts);
 const limit=-L*end,skin=.102+.038*p.build;
 const forms=(r,cloth)=>[
  [-L*1.05,r*.74,r*.76,-.022],[-L*.91,r*(cloth?.81:.72),r*.81,-.015],
  [-L*.71,r*(.864+.149*p.calf),r*(.885+.208*p.calf),-.008-.027*p.calf],[-L*.59,r*.922,r*.956,-.006],
  [-L*.50,r*.913,r*.939,.013],[-L*.41,r*.92,r*.94,.009],
  [-L*.23,r*1.01,r*1.08,-.003],[-L*.07,r*1.02,r*1.13,-.014],[.1,r*.97,r*1.03,-.01]
 ];
 if(end<.9){
  bind(rig,kit,'Leg'+s,thigh,knee,kit.skin(p.skin),sections(forms(skin,false),-L,limit+.062,25),L*.185);
 }
 const rows=sections(forms(radius,true),limit,.084,32);
 // Inner thigh joins the seat, outer thigh follows the hip, and waist tucks
 // strictly inside the sweater hem so slim tops never clip on the back.
 const swW=.935*waist,swD=.705*waist;
 const xCenter=socket-.04;
 const swBackAtHip=swD*Math.sqrt(Math.max(.18,1-(xCenter/swW)**2));
 for(const row of rows){
  const u=smooth((row[0]+L*.26)/(L*.27));
  row[1]+=(socket-row[1]+.022)*u;
  row[2]+=(.267+.038*p.build-row[2])*u;
  row[4]=-s*.04*u;
  const tuck=smooth((row[0]-(bottom-.035))/.075);
  if(tuck>0){
   const maxZ=Math.min(row[2],swBackAtHip-.028);
   row[2]=row[2]*(1-tuck)+maxZ*tuck;
   row[1]=row[1]*(1-.14*tuck);
   row[3]+=tuck*.022;
  }
 }
 bind(rig,kit,'Trouser'+s,thigh,knee,kit.cloth(p.pants),rows,L*.19);
 if(p.cuff && !p.skirt){
  const H=.018+p.cuff*.082;
  const cuff=sections(forms(radius,true),limit-.014,limit+H,6);
  for(const [i,row] of cuff.entries()){
   const scale=1.036+.035*sin(PI*i/6);
   row[1]*=scale;row[2]*=scale;
  }
  bind(rig,kit,'Hem'+s,thigh,knee,kit.cloth(mix(p.pants,'#fbeddc',.125)),cuff,L*.19);
 }
 const sock=.062+p.sockH*L*.34;
 const top=Math.min(sock,L*(1-end)+.02);
 if(top>.03){
  // Follow the leg/calf profile with uniform knit thickness and shared knee skinning
  // so full calves never poke through the back of the sock while staying inside trousers.
  const skinShape=forms(skin,false);
  const sockRows=sections(skinShape,-L,-L+top,12);
  for(const row of sockRows){row[1]+=.015;row[2]+=.015}
  bind(rig,kit,'Sock'+s,thigh,knee,kit.cloth(p.sock),sockRows,L*.185);
  if(p.sockBands)for(const [i,y] of [.023,.055].entries()){
   if(top<y+.01)continue;
   const h=-L+top-y,hTop=Math.min(-L+top-.001,h+.022*p.sockBands);
   if(hTop<=h+.002)continue;
   const band=sections(skinShape,h,hTop,3);
   for(const row of band){row[1]+=.018;row[2]+=.018}
   bind(rig,kit,'SockBand'+i+'_'+s,thigh,knee,kit.cloth(p.accent),band,L*.185);
  }
 }
}

export function armSurface(rig,kit,upper,elbow,s,L,radius,sleeve,bottom,ht,rib,highlight){
 const {p,trunk}=rig;
 const end=-(.34+p.sleeve*1.58)*L;
 const cap=Math.min(radius*1.16,trunk*.197);
 function forms(r){return [
  [-2*L,r*.70,r*.70,0],[-1.85*L,r*.74,r*.77,0],
  [-1.4*L,r*.91,r*.95,0],[-1.18*L,r*.96,r*.99,0],
  [-L,r*.936,r*.967,-.009],[-.82*L,r*.95,r*.968,0],
  [-.52*L,r*.984,r,0],[-.15*L,r*.964,r*1.01,0],[.15*cap,r*.949,r,0],
  [.55*cap,r*.841,r*.89,0],[.85*cap,r*.617,r*.658,0],[cap,r*.213,r*.27,0]
 ]}
 if(end>-1.9*L){
  bind(rig,kit,'Arm'+s,upper,elbow,kit.skin(p.skin),sections(forms(.112),-L*1.97,end+.073,24),.32*L);
 }
 const cloth=sections(forms(radius),end,0,25).concat(sections(forms(radius),0,cap,9).slice(1));
 for(const row of cloth)row[4]=-s*radius*.68*smooth((row[0]+.34*L)/(cap+.34*L));
 bind(rig,kit,'Sleeve'+s,upper,elbow,sleeve,cloth,.38*L,y=>clamp((trunk*.738+y-bottom)/ht));
 const cuff=sections(forms(radius),end-.027,end+.071,8);
 for(const row of cuff){row[1]*=1.035;row[2]*=1.035}
 bind(rig,kit,'Cuff'+s,upper,elbow,rib,cuff,.38*L);
 if(p.stripe)for(const [i,h] of [.002,.043].entries()){
  const rows=sections(forms(radius),end+h-.015*p.stripe,end+h+.015*p.stripe,3);
  for(const row of rows){row[1]*=1.056;row[2]*=1.056}
  bind(rig,kit,'CuffLine'+i+'_'+s,upper,elbow,highlight,rows,.38*L);
 }
}

function phalanxGeo(len,rBase,rTip,padTip=0){
 // Smooth tapered rounded-end phalanx with a centered knuckle sphere at y=0
 // so joint bends never crack or gap from open splay through clenched fist.
 const rings=9,segs=10;
 const topH=rBase*.76,botH=rTip*.86;
 const rows=[];
 for(let i=0;i<=rings;i++){
  const u=i/rings;
  let y,rx,rz,zOff=0;
  if(u<.22){
   const t=u/.22;
   const a=t*PI*.5;
   y=topH*cos(a);
   const r=rBase*Math.max(.004,sin(a));
   rx=r*1.03;rz=r*.94;
  }else if(u<.78){
   const t=(u-.22)/.56;
   y=-len*t;
   const r=rBase+(rTip-rBase)*t;
   rx=r*1.02;rz=r*(.92+.06*padTip*sin(t*PI));
   zOff=-padTip*r*.16*sin(t*PI);
  }else{
   const t=(u-.78)/.22;
   const a=t*PI*.5;
   y=-len-botH*sin(a);
   const r=rTip*Math.max(.004,cos(a));
   rx=r*1.0;rz=r*.90;
   zOff=-padTip*r*.12*cos(a);
  }
  rows.push([y,rx,rz,zOff]);
 }
 return grid(segs,rings,(u,v)=>{
  const idx=v*rings;
  const i0=Math.min(rings-1,Math.floor(idx)),t=idx-i0;
  const A=rows[i0],B=rows[i0+1];
  const y=A[0]+(B[0]-A[0])*t;
  const rx=A[1]+(B[1]-A[1])*t;
  const rz=A[2]+(B[2]-A[2])*t;
  const zOff=A[3]+(B[3]-A[3])*t;
  const a=tau*(u-.5);
  return [sin(a)*rx,y,cos(a)*rz+zOff];
 },true);
}

function lerp3(openV,restV,fistV,g){
 if(g<=.35){
  const t=clamp(g/.35,0,1);
  return openV+(restV-openV)*t;
 }
 const t=clamp((g-.35)/.65,0,1);
 const e=t*(.86+.14*t);
 return restV+(fistV-restV)*e;
}

function applySingleHandGrip(handRig,grip){
 if(!handRig)return;
 const g=clamp(grip,0,1);
 const s=handRig.side;
 const thumbSpread=clamp(handRig.thumbSpread??.43,0,1);
 handRig.grip=g;

 for(const f of handRig.fingers){
  const baseX=lerp3(-.12+.02*f.curlBias,.26+.22*f.curlBias,1.32+.24*f.curlBias,g);
  const tipX=lerp3(-.04,.34+.22*f.curlBias,1.44+.18*f.curlBias,g);
  const splayZ=s*lerp3(f.splayOpen,f.splayRest,-.018*Math.sign(f.splayOpen||1),g);
  f.base.rotation.set(baseX,0,splayZ);
  f.tip.rotation.set(tipX,0,0);
 }

 const th=handRig.thumb;
 if(th){
  const baseZ=-s*lerp3(.64+.24*thumbSpread,.44+.16*thumbSpread,.16,g);
  const baseX=lerp3(.14,.38,.86,g);
  const baseY=-s*lerp3(.10,.34,.82,g);
  const tipX=lerp3(.04,.26,.72,g);
  th.base.rotation.set(baseX,baseY,baseZ);
  th.tip.rotation.set(tipX,0,0);
 }
}

function resolveGripValue(value,fallback){
 if(typeof value==='number' && Number.isFinite(value))return clamp(value,0,1);
 return clamp(fallback,0,1);
}

// Deterministically pose left and right articulated hand grips (0 = open splay,
// ~0.32 = relaxed rest, 1 = defensive fist / firm grasp). Omitted or nullish
// values fall back to the character's rest grip (`rig.p.grip`). Safe to call
// every frame without accumulating state.
export function applyHandGrip(rig,left,right){
 if(!rig)return;
 const rest=Number.isFinite(rig.p?.grip)?clamp(rig.p.grip,0,1):.32;
 const leftGrip=resolveGripValue(left,rest);
 const rightGrip=resolveGripValue(right,rest);

 const leftHand=rig.hands?.left
  || rig.arms?.find(a=>a.s>0)?.hand
  || rig.arms?.find(a=>a.s>0)?.wrist?.userData?.handRig
  || null;
 const rightHand=rig.hands?.right
  || rig.arms?.find(a=>a.s<0)?.hand
  || rig.arms?.find(a=>a.s<0)?.wrist?.userData?.handRig
  || null;

 if(leftHand)applySingleHandGrip(leftHand,leftGrip);
 if(rightHand)applySingleHandGrip(rightHand,rightGrip);
}

// Sculpted flattened palm plus 5 articulated two-joint digits (thumb + 4 fingers)
// that read clearly in both open-balance splay and clenched defensive grip.
export function hand(p,wrist,s,kit){
 const socket=group(wrist,'Hand'+s);
 socket.rotation.y=s*.25;
 const scale=.76+.57*p.hands;
 socket.scale.setScalar(scale);
 const skinMat=kit.skin(p.skin);
 const palmScale=.84+.32*(p.palm??.5);
 const palmW=.114*palmScale;

 // Sculpted ergonomic palm: slender wrist widening to a flattened metacarpal body
 // with a subtle palmar thenar pad on the thumb side (-s*X, -Z) and a clean
 // rounded closure inside the knuckle bridge (preserving Palm's closed end-cap).
 const pad=profile([
  [0,.052,.060,.052],[.20,.008,.066,.048],[.42,-.048,.098,.048],
  [.68,-.108,.114,.050],[.86,-.150,.106,.044],[.95,-.166,.064,.030],[1,-.172,.001,.001]
 ]);
 const g=grid(56,20,(u,v)=>{
  const [,y,w,d]=pad(v),a=tau*(u-.5);
  const palm=smooth((v-.16)/.28);
  const wEff=w*((1-palm)/scale+palm*palmScale);
  const dEff=d*((1-palm)/scale+palm);
  const sa=sin(a),ca=cos(a);
  // Subtle palmar cup on -Z and rounded thenar muscle pad beneath the thumb root.
  const alongThenar=(v-.44)/.22;
  const radial=Math.max(0,-s*sa);
  const palmar=Math.max(0,-ca);
  const thenar=Math.exp(-alongThenar*alongThenar)*radial*radial*(.35+.65*palmar)*(.018+.012*(p.thumb??.43));
  const cup=-.008*palmar*smooth((v-.32)/.45)*(1-smooth((v-.86)/.14))*(1-radial*radial);
  const arch=-.006*s*sa*smooth((v-.55)/.45)*(1-smooth((v-.94)/.06));
  const X=sa*(wEff+thenar)+s*.004*v;
  const Y=y+arch;
  const Z=ca*(dEff+thenar*.75)+cup;
  return [X,Y,Z];
 },true);
 kit.mesh(socket,g,skinMat).name='Palm'+s;

 // Articulated opposable thumb rooted on the radial-palmar edge (-s*X, -Z).
 const thumbBase=group(socket,'ThumbBase'+s,-s*palmW*.88,-.068,-.018);
 thumbBase.rotation.order='YXZ';
 kit.mesh(thumbBase,phalanxGeo(.084,.027,.0235,0),skinMat).name='ThumbProx'+s;
 const thumbTip=group(thumbBase,'ThumbTip'+s,0,-.084,0);
 kit.mesh(thumbTip,phalanxGeo(.074,.023,.0175,.8),skinMat).name='ThumbDist'+s;

 // Four distinct articulated fingers with natural length cascade & knuckle arch.
 const fingerSpecs=[
  {id:'Index', x:-s*palmW*.70,y:-.148,z:-.003,len1:.094,len2:.088,r0:.0225,r1:.0195,r2:.0150,splayOpen:-.23,splayRest:-.06,curlBias:-.06},
  {id:'Middle',x:-s*palmW*.21,y:-.158,z: .000,len1:.106,len2:.096,r0:.0235,r1:.0205,r2:.0155,splayOpen:-.06,splayRest:-.01,curlBias: .00},
  {id:'Ring',  x: s*palmW*.28,y:-.152,z:-.003,len1:.096,len2:.088,r0:.0220,r1:.0190,r2:.0145,splayOpen: .09,splayRest: .03,curlBias: .06},
  {id:'Pinky', x: s*palmW*.74,y:-.136,z:-.009,len1:.076,len2:.070,r0:.0195,r1:.0170,r2:.0130,splayOpen: .25,splayRest: .08,curlBias: .12},
 ];
 const fingers=fingerSpecs.map(spec=>{
  const base=group(socket,spec.id+'Base'+s,spec.x,spec.y,spec.z);
  base.rotation.order='ZXY';
  kit.mesh(base,phalanxGeo(spec.len1,spec.r0,spec.r1,0),skinMat).name=spec.id+'Prox'+s;
  const tip=group(base,spec.id+'Tip'+s,0,-spec.len1,0);
  kit.mesh(tip,phalanxGeo(spec.len2,spec.r1*.98,spec.r2,.75),skinMat).name=spec.id+'Dist'+s;
  return {id:spec.id,base,tip,splayOpen:spec.splayOpen,splayRest:spec.splayRest,curlBias:spec.curlBias};
 });

 const restGrip=Number.isFinite(p.grip)?clamp(p.grip,0,1):.32;
 const handRig={
  side:s,
  root:socket,
  thumb:{base:thumbBase,tip:thumbTip},
  fingers,
  thumbSpread:Number.isFinite(p.thumb)?clamp(p.thumb,0,1):.43,
  restGrip,
  grip:restGrip,
 };
 wrist.userData.handRig=handRig;
 applySingleHandGrip(handRig,restGrip);
 return handRig;
}
