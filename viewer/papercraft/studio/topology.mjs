import {sin,cos,sqrt,PI,tau} from './mesh.mjs';
import {profile,bell,smooth} from './surface.mjs';

// Coordinates are local to the skull. All variants use the same cuts and
// ring counts. Only the positions, UVs and weights depend on landmarks.
export function landmarks(p){
 const jaw=p.jaw-.5;
 const outline=profile([[-.7,.002,.003,.068],[-.673,.268+.08*jaw,.275,.068],[-.588,.512+.17*jaw,.48,.052],[-.445,.671+.15*jaw,.57,.036],[-.292,.747+.07*jaw,.627,.015],[-.13,.77,.662,0],[.06,.762,.674,0],[.24,.735,.657,0],[.45,.675,.586,0],[.62,.55,.473,0],[.74,.36,.33,0],[.806,.002,.004,0]]);
 const ew=.115+.068*p.eyeSize,eh=ew*(.63+.32*p.lid);
 const ex=.264+.105*p.gap,ey=Math.max(-.068+.132*p.eyeHeight,eh-.201);
 const nw=.083+.094*p.nose,nh=.066+.034*p.nose,ny=-.243+.09*p.noseY;
 const my=Math.min(-.412+.086*p.mouthY,ny-nh*.75-.082);
 const mw=.123+.145*p.mouth,bend=(p.smile-.5)*.177;
 const depth=.038+.073*p.tip,bridge=.11+.198*p.bridge;
 function skin(x,y){
  const [,w,d,z]=outline(y);
  const u=Math.abs(x)/nw,v=(y-ny)/nh;
  const ridge=.31*bell(u/.51)*smooth(1-(y-ny)/bridge)*smooth((v+.65)/1.62);
  const button=.86*Math.exp(-(((u/.76)**2+(v/.85)**2)**1.28));
  const wings=(.16+.15*p.wings)*bell((u-.72)/.37)*bell((v+.19)/.45);
  const chin=.018*bell(x/.28)*bell((y-my+.14)/.095);
  const cheeks=.025*bell((Math.abs(x)-.412)/.17)*bell((y+.22)/.14);
  return z+d*sqrt(Math.max(0,1-(x/w)**2))+
   (depth*(ridge+button+wings)*smooth((v+1.18)/.77)+chin+cheeks)*smooth((w-Math.abs(x))/.09);
 }
 const radius=ew*1.94;
 const eyes=[-1,1].map(s=>{
  const tilt=(p.slant-.5)*.43*s;
  const x=s*ex,y=ey,z=skin(x,y)+.021;
  const cx=x-s*radius*.35,cy=y+.012,cz=z-sqrt(radius**2-(cx-x)**2-(cy-y)**2);
  const surface=(x,y)=>cz+sqrt(Math.max(0,radius**2-(x-cx)**2-(y-cy)**2));
  return {x,y,z,cx,cy,cz,s,radius,surface,tilt};
 });
 const browY=ey+eh+.065+p.browY*.094;
 return {ex,ey,ew,eh,browY,nw,nh,ny,my,mw,bend,skin,outline,eyes};
}

export function sculpt(p,f){
 const {skin,outline,eyes,my,mw,ew,eh,bend}=f;
 const positions=[],indices=[],uv=[],points=[],weights=[],joints=[];
 const vertex=(x,y,z,detail={})=>{
  const id=points.length;
  points.push({x,y,z,...detail});positions.push(x,y,z);
  if(detail.swatch!==undefined)uv.push((detail.swatch+.5)/8,.987);
  else uv.push(.5+(detail.back?(detail.dir||Math.sign(x)||1)*.874:x)/1.76,.5+y/1.76);
  const j=detail.jaw??(smooth((my+.043-y)/.212)*smooth((z+.15)/.48));
  weights.push(1-j,j,0,0);joints.push(0,j>0?1:0,0,0);
  return id;
 };
 // Excise three fixed windows, keeping the boundary indices for the
 // transition rings. The central strip carries the bridge and nasal tip.
 const windows=[[12,38,26,46],[42,68,26,46],[20,60,8,26]];
 const rowY=j=>j<8?-.70+.11*j/8:j<26?-.59+.355*(j-8)/18:j<46?-.235+.525*(j-26)/20:.29+.516*(j-46)/14;
 const ids=[];
 // Duplicate the back meridian (i=0 and i=80) so UV never spans across the face atlas.
 for(let j=0;j<=60;j++){
  const y=rowY(j),[,w,d,b]=outline(y);
  const row=ids[j]=[];
  for(let i=0;i<=80;i++){
   if(windows.some(([l,r,a,h])=>i>l&&i<r&&j>a&&j<h))continue;
   const q=i-40,dir=q<0?-1:1;
   const longitude=Math.abs(q)<=30?Math.asin(.0218*q/.77):
    dir*(1.015+(PI-1.015)*(Math.abs(q)-30)/10);
   const x=w*sin(longitude),back=cos(longitude)<0;
   row[i]=vertex(x,y,back?b+d*cos(longitude):skin(x,y),{back,dir});
  }
 }
 for(let j=0;j<60;j++)for(let i=0;i<80;i++){
  const n=i+1;
  const a=ids[j][i],b=ids[j][n],c=ids[j+1][i],d=ids[j+1][n];
  if([a,b,c,d].every(Number.isInteger))indices.push(a,b,c,b,d,c);
 }
 for(const j of [0,60])for(let i=1;i<80;i++){
  const r=ids[j];indices.push(r[0],r[j?i+1:i],r[j?i:i+1]);
 }
 // Walk each border counterclockwise, then join complete circular bands.
 function inset([l,r,b,t],rings,point){
  const border=[];
  for(let i=l;i<r;i++)border.push(ids[b][i]);
  for(let j=b;j<t;j++)border.push(ids[j][r]);
  for(let i=r;i>l;i--)border.push(ids[t][i]);
  for(let j=t;j>b;j--)border.push(ids[j][l]);
  const count=border.length;
  let last=border;
  for(let k=1;k<=rings;k++){
   const next=border.map((id,i)=>point(tau*(i-(r-l)/2)/count-PI/2,k,points[id]));
   for(let i=0;i<count;i++){
    const n=(i+1)%count;
    indices.push(last[i],last[n],next[i],last[n],next[n],next[i]);
   }
   last=next;
  }
  return last;
 }
 for(const [index,e] of eyes.entries()){
  inset(windows[index],10,(a,k,b)=>{
   const u=cos(a),v=sin(a),upper=v>0;
   const rim=(upper?.012+.023*p.lash:.007)*(k===10?0:k===9?.997:1);
   const t=Math.min(k/8,1);
   const x=b.x*(1-t)+(e.x+(ew+rim*.48)*u)*t;
   const line=e.y+e.tilt*ew*u;
   const y=b.y*(1-t)+(line+(eh+rim)*v)*t;
   const sphere=e.surface(x,y),socket=skin(x,y);
   const edge=sphere+.008;
   // Round the union with the globe locally, without imprinting the
   // rectangular boundary of the transition patch on the cheek.
   const blend=.5*(edge-socket+Math.hypot(edge-socket,.014));
   const z=socket+blend*smooth(k/2)+.004*bell((Math.min(k,8)-6)/1.4);
   const outside=Math.hypot((x-e.x)/ew,(y-line)/eh)-1;
   const follow=k>=8?1:smooth((k-1)/6)*smooth((.48-outside)/.34);
   return vertex(x,y,z,{eye:e,follow,line:line+rim*v*.7,u,v,swatch:k>=9?0:undefined,jaw:0});
  });
 }
 // Outer rings run up the nasolabial arc. The innermost rings turn
 // back into the skull to form a closed, recessed oral cavity.
 const bag=inset(windows[2],19,(a,k,b)=>{
  const u=cos(a),v=sin(a),top=v>0;
  const t=Math.min(1,k/13);
  const x0=mw*u,y0=my+bend*(u*u-.27)+v*(.003+p.lip*.006+(top?.005:.069)*p.open);
  const x=b.x*(1-t)+x0*t;
  const y=b.y*(1-t)+y0*t;
  const corner=smooth((Math.abs(u)-.56)/.44);
  const lipWeight=(top?0:1)*(1-corner)+.39*corner;
  const jaw=smooth((my+.039-y)/.18)*(1-t)+t*lipWeight;
  const z=skin(x,y)+.007*bell((k-12)/1.52);
  const detail={oral:t,u,v,jaw,swatch:k>=14?1:undefined};
  if(k<=13)return vertex(x,y,z,detail);
  const depth=[.00001,.015,.037,.081,.134,.18][k-14];
  const shrink=[.99997,1,1.04,1.07,.91,.50][k-14];
  return vertex(x*shrink,y+v*depth*.27,z-depth,detail);
 });
 const mid=vertex(0,my,skin(0,my)-.23,{jaw:.43,swatch:1,oral:.7,u:0,v:0});
 for(let i=0;i<bag.length;i++)indices.push(bag[i],bag[(i+1)%bag.length],mid);
 // Rounded dental bands and tongue follow the same jaw weights and
 // expression fields as the lips. Recess the edges behind the oral rim.
 for(const type of ['upper','lower','tongue']){
  const tongue=type==='tongue',upper=type==='upper';

  for(let j=0;j<=6;j++)for(let i=0;i<=32;i++){
   const h=j/6,u=(i/16-1)*(tongue?.66:.89),v=sqrt(1-u*u)*(upper?1:-1);
   const x=mw*u;
   const line=my+bend*(u*u-.27)+v*(.003+p.lip*.006+(upper?.005:.069)*p.open);
   // At rest the ivory band belongs behind the lip, not across the seam.
   // The bottom incisors sit behind the upper ones and below the lower
   // lip. Otherwise a forward jaw exposes an ivory stripe on a lip press.
   const y=line+(upper?.067-.046*h:tongue?.012+.064*h:.015*h-.033)*Math.abs(v);
   const z=skin(x,line)-(tongue?.079:upper?.034:.046)+.006*sin(h*PI)-.019*u*u;
   const jaw=(upper?0:1)*(.99-.54*smooth((Math.abs(u)-.56)/.44));
   const n=vertex(x,y,z,{jaw,oral:1,u,v,swatch:tongue?3:2,tongue,upperTooth:upper,h});
   if(i&&j)indices.push(n-34,n-33,n,n-34,n,n-1);
  }
 }
 const seam=ids.map(r=>[r[0],r[80]]);
 return {positions,indices,uv,points,weights,joints,seam};
}
