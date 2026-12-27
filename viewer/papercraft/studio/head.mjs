import {group,sin,cos,tau,PI} from './mesh.mjs';
import {portrait} from './portrait.mjs';
import {hairdo} from './hair.mjs';
import {bell,grid,tones} from './surface.mjs';

export function face(p,parent,tools,rig){
 const {oval,tube}=tools;
 const skull=group(parent,'Skull');
 skull.scale.set(.84+.30*p.width,.9+.2*p.chin,1);
 const {ex:eyeX,ey:eyeY,ew,eh}=portrait(p,skull,tools,rig);
 const skin=tools.skin(p.skin);
 rig.portrait.material.emissive.copy(skin.emissive);
 const earSkin=skin.clone();earSkin.vertexColors=true;
 // Keep exact legacy ear-hide rule when hairBase is unset (tests/studio.mjs contract),
 // while keeping ears & earrings visible for updos, braids, fades, halos & layered cuts!
 const hideEars=!p.hairBase
  ? p.length>=.43
  : (p.hairBase==='draped_flow' && p.length>=.48);
 for(const s of [-1,1]){
  if(hideEars)continue;
  const ear=group(skull,'Ear'+s,s*.729,-.106,.054);
  ear.rotation.set(-.19,s*.31,-s*.10);ear.scale.setScalar((.60+p.ears*.79));
  // A rounded helix rolling into a shallow, warmly tinted bowl.
  const bowl=(x,y)=>bell((x-s*.048)/.069)*bell((y-.011)/.115);
  const shell=grid(40,26,(u,v)=>{
   const a=tau*(u-.5),t=(v-.5)*(PI-.002),y=.197*sin(t);
   const x=.148*cos(t)*sin(a)*(1+.12*sin(t)),z=.122*cos(t)*cos(a);
   return [x,y,z*(1-.45*bowl(x,y)*(z>0?1:0))];
  });
  tones(shell,(x,y,z)=>{
   const k=z>0?bowl(x,y):0;
   return [1-k*.19,1-k*.54,1-k*.49];
  });
  tools.mesh(ear,shell,earSkin);
  if(p.earring)oval(ear,tools.gloss('#ffd168'),s*.038,-.142,.092,.08*p.earring,.085*p.earring,.052);
 }
 if(p.frames){
  const glasses=group(skull,'Glasses'),frame=tools.gloss(p.frameColor);
  const w=Math.min(eyeX-.034,ew+.032+p.lens*.082),h=eh+.031+.053*p.lens,r=.008+p.frames*.024;
  for(const s of [-1,1]){
   const pts=[];
   for(let i=0;i<=40;i++){
    const q=v=>Math.sign(v)*Math.abs(v)**(1-p.square*.62);
    const x=s*eyeX+w*q(cos(tau*i/40));
    pts.push([x,eyeY+h*q(sin(tau*i/40)),.753-.24*x*x]);
   }
   tube(glasses,frame,pts,r,64);
   const hx=eyeX+w,hz=.753-.24*hx*hx;
   const templeX=Math.max(hx+.032,hideEars?.67:.712);
   const earY=Math.min(eyeY,.022);
   const armPts=hideEars
    ? [[s*hx,eyeY,hz],[s*templeX,eyeY,.42],[s*.702,earY,.12]]
    : [[s*hx,eyeY,hz],[s*templeX,eyeY,.42],[s*.724,earY,.05],[s*.712,earY-.072,-.055]];
   tube(glasses,frame,armPts,r*.74);
  }
  const span=eyeX-w;
  tube(glasses,frame,[[-span,eyeY,.753-.24*span**2],[0,eyeY+.02,.767],[span,eyeY,.753-.24*span**2]],r*.77);
  glasses.traverse(o=>o.castShadow=false);
 }
 rig.hair=hairdo(p,skull,tools,rig.portrait,rig.landmarks.outline);
}
