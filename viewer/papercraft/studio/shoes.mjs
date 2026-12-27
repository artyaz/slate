import {group,cos,sin,tau} from './mesh.mjs';
import {grid,ink,profile,tint,ellipse} from './surface.mjs';

// Unwrap from heel to heel, with the lacing and toe at the center. V follows
// the vamp's slope rather than world height, keeping print off the sidewalls.
function upperArtwork(p,c,w,h){
 const accent=p.accent,stitch=tint(p.sole,'#ffffff',.4);
 c.translate(w/2,h);c.scale(w/2,-h);
 c.fillStyle=accent;c.fillRect(-1,0,2,.054);
 for(const side of [-1,1]){
  c.save();c.scale(side,1);
  c.beginPath();c.moveTo(.74,0);c.lineTo(.79,.43);
  c.quadraticCurveTo(.83,.69,1,.74);c.lineTo(1,0);c.fill();
  c.save();c.globalAlpha=.74;c.strokeStyle=stitch;c.lineWidth=.004;c.setLineDash([.009,.008]);
  c.beginPath();c.moveTo(.753,.04);c.lineTo(.809,.47);c.quadraticCurveTo(.85,.68,1,.704);c.stroke();c.restore();
  if(p.trim){
   c.lineWidth=.085*p.trim;c.strokeStyle=accent;
   for(const base of [.366,.482]){
    c.beginPath();c.moveTo(base,.155);c.lineTo(base+.135,.594);c.stroke();
   }
  }
  c.restore();
 }
 c.fillStyle=accent;
 c.beginPath();c.moveTo(-.29,.032);c.bezierCurveTo(-.21,.34,-.13,.37,0,.37);
 c.bezierCurveTo(.13,.37,.21,.34,.29,.032);c.fill();
 c.strokeStyle=stitch;c.lineWidth=.005;c.setLineDash([.01,.007]);
 c.beginPath();c.moveTo(-.247,.05);c.bezierCurveTo(-.162,.44,.162,.44,.247,.05);c.stroke();
 c.setLineDash([]);
 for(let j=0;j<2;j++)for(let i=-2;i<=2;i++)
  ellipse(c,i*.031,.204+.052*j-.009*i*i,.005,.011,tint(p.accent,'#422a28',.53));
 c.fillStyle=tint(p.shoe,'#322339',.15);c.fillRect(-.128,.399,.256,.52);
 c.fillStyle=p.accent;c.fillRect(-.084,.794,.168,.085);
 c.fillStyle=stitch;c.fillRect(-.041,.824,.082,.021);
 const count=Math.round(p.laces*6);
 for(let i=0;i<count;i++){
  const y=.38+.402*(i+1)/(count+1);
  for(const s of [-1,1])ellipse(c,s*.122,y,.019,.036,accent);
  for(const [dy,col] of [[-.015,'#38253872'],[0,stitch]]){
   c.strokeStyle=col;c.lineWidth=.031;
   c.beginPath();c.moveTo(-.121,y+dy);c.quadraticCurveTo(0,y+.021+dy,.121,y+dy);c.stroke();
  }
 }
 c.fillStyle=accent;c.fillRect(-1,.94,2,.06);
}

export function sneaker(p,ankle,s,kit,upper){
 const shoe=group(ankle,'Sneaker'+s);
 const size=.79+.41*p.feet;
 shoe.scale.setScalar(size);
 const sole=.065+.084*p.soleHeight,r=.177+.042*p.toeBox;
 shoe.position.y=-(sole+.149)*size;
 const high=p.high*.14;
 const section=profile([
  [0,0,r,.345,.087],[.16,.061,r,.339,.084],[.34,.116,r*.958,.302,.058],
  [.54,.153,r*.887,.245,.01],[.73,.19,r*.828,.206,-.024],
  [.94,.208+high,r*.797,.18,-.034],[1,.211+high,r*.743,.16,-.036]
 ]);
 const point=(u,width,depth,shift)=>{
  const a=tau*(u-.5),q=x=>Math.sign(x)*Math.abs(x)**(.82+.145*p.toeBox);
  return [q(sin(a))*width*(1+.045*cos(a)),q(cos(a))*depth+shift];
 };
 const g=grid(56,24,(u,v)=>{
  const [,y,w,d,z]=section(v),[X,Z]=point(u,w,d,z);
  return [X,sole+y,Z];
 });
 kit.mesh(shoe,g,upper).name='Upper'+s;
 const bottom=profile([[0,.001,.915],[.16,.014,1.022],[.30,.027,1.057],[.85,sole*.96,1.05],[1,sole+.012,1.016]]);
 const rubber=grid(56,12,(u,v)=>{
  const [,y,f]=bottom(v),[x,z]=point(u,r*f,.345*f,.087);return [x,y,z];
 });
 const edge=ink(128,128,p.sole,(c,w,h)=>{
  c.fillStyle=tint(p.sole,'#a16a38',.38);c.fillRect(0,h*.79,w,h*.21);
  c.fillStyle=p.accent;c.fillRect(0,27,w,9);
 });
 edge.roughness=.37;
 kit.mesh(shoe,rubber,edge).name='Sole'+s;
 for(const top of [false,true]){
  const g=grid(56,1,(u,t)=>{
   const [x,z]=top?point(u,r*.743,.16,0):point(u,r*.915,.345*.915,0);
   return [x*t,top?sole+.211+high:.001,z*t+(top?-.036:.087)];
  },top);
  kit.mesh(shoe,g,top?tint(p.shoe,'#332130',.55):kit.gloss(p.sole));
 }
}
export const shoePaint=p=>ink(1024,512,p.shoe,(...args)=>upperArtwork(p,...args));
