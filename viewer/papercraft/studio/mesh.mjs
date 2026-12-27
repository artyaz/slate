import * as T from './vendor/three.module.min.js';
export const {sin,cos,sqrt,pow,PI}=Math, tau=2*PI;
export const clamp=(n,min=0,max=1)=>Math.max(min,Math.min(max,n));
export const mix=(a,b,t)=>new T.Color(a).lerp(new T.Color(b),t);
export function group(parent,name,x=0,y=0,z=0){
 const g=new T.Group();g.name=name;parent.add(g);g.position.set(x,y,z);return g;
}
export function geometry(pos,idx,uv){
 const g=new T.BufferGeometry();
 g.setAttribute('position',new T.Float32BufferAttribute(pos,3));
 if(uv)g.setAttribute('uv',new T.Float32BufferAttribute(uv,2));
 g.setIndex(idx);g.computeVertexNormals();return g;
}
// Elliptical sections [height, radius X, radius Z, shift Z, shift X].
// The seam sits on the back of the garment. U=.5 faces the camera.
export function loft(rows,n=32){
 const p=[],uv=[],ix=[];
 for(const [j,[y,w,d,z=0,x=0]] of rows.entries()){
  for(let i=0;i<=n;i++){
   const a=tau*(i/n-.5);
   p.push(x+sin(a)*w,y,z+cos(a)*d);
   uv.push(i/n,(y-rows[0][0])/(rows.at(-1)[0]-rows[0][0]));
   const k=j*(n+1)+i;
   if(j && i)ix.push(k-n-2,k-n-1,k,k-n-2,k,k-1);
  }
 }
 for(const [j,rev] of [[0,true],[rows.length-1,false]]){
  const [y,,,z=0,x=0]=rows[j],c=p.length/3,base=j*(n+1);
  p.push(x,y,z);uv.push(.5,j?1:0);
  for(let i=0;i<n;i++)ix.push(c,base+i+Number(rev),base+i+Number(!rev));
 }
 const geo=geometry(p,ix,uv),normal=geo.attributes.normal;
 for(let j=0;j<rows.length;j++){
  const k=j*(n+1),v=new T.Vector3().fromBufferAttribute(normal,k).add(new T.Vector3().fromBufferAttribute(normal,k+n)).normalize();
  for(const a of [k,k+n])normal.setXYZ(a,v.x,v.y,v.z);
 }
 return geo;
}
// Parallel-transport the cross-section down a spline. Vary radius along
// each path to create locks, tapered eyebrows and rounded fabric piping.
export function tubeGeo(points,r,steps=16,sides=10){
 const path=new T.CatmullRomCurve3(points.map(v=>new T.Vector3(...v)));
 const frames=path.computeFrenetFrames(steps,false),p=[],idx=[];
 for(let i=0;i<=steps;i++){
  const u=i/steps,c=path.getPointAt(u),radius=typeof r==='function'?r(u):r;
  for(let j=0;j<sides;j++){
   const a=tau*j/sides;
   const v=c.clone().addScaledVector(frames.normals[i],radius*cos(a)).addScaledVector(frames.binormals[i],radius*sin(a));
   p.push(...v.toArray());
   const k=i*sides+j,h=i*sides+(j+1)%sides;
   if(i)idx.push(k-sides,h-sides,h,k-sides,h,k);
  }
 }
 for(let i=1;i<sides-1;i++){
  const k=steps*sides;idx.push(0,i+1,i,k,k+i,k+i+1);
 }
 return geometry(p,idx);
}
export function tools(){
 const materials=new Map(), sphere=new T.SphereGeometry(1,28,18);
 function material(color){
  if(color?.isMaterial)return color;
  const key=color.isColor?color.getHexString():color;
  if(!materials.has(key))materials.set(key,new T.MeshStandardMaterial({color,roughness:.88}));
  return materials.get(key);
 }
 // Separate finishes even if the user picks identical swatches.
 const finishes=new Map();
 function finish(source,kind){
  const key=source.isMaterial?source:kind+new T.Color(source).getHexString();
  if(finishes.has(key))return finishes.get(key);
  const cloth=kind==='cloth';
  const m=cloth?new T.MeshPhysicalMaterial():new T.MeshStandardMaterial();
  if(source.isMaterial)T.MeshStandardMaterial.prototype.copy.call(m,source);
  else m.color.set(source);
  if(cloth){
   m.roughness=.91;m.sheen=.22;m.sheenRoughness=.8;
   m.sheenColor.set(0xffe6d9);
  }else if(kind==='skin'){
   m.roughness=.78;
   m.emissive.copy(m.color).multiply(new T.Color(1,.52,.34)).multiplyScalar(.073);
  }else m.roughness=.33;
  finishes.set(key,m);return m;
 }
 function mesh(parent,g,color,x=0,y=0,z=0){
  const m=new T.Mesh(g,material(color));m.position.set(x,y,z);
  m.castShadow=true;m.receiveShadow=true;parent.add(m);return m;
 }
 function oval(parent,c,x,y,z,w,h,d){
  const m=mesh(parent,sphere,c,x,y,z);m.scale.set(w,h,d);return m;
 }
 const tube=(parent,c,p,r,steps,sides)=>mesh(parent,tubeGeo(p,r,steps,sides),c);
 const rings=(parent,c,rows,n)=>mesh(parent,loft(rows,n),c);
 return {mesh,oval,tube,rings,material,cloth:c=>finish(c,'cloth'),skin:c=>finish(c,'skin'),gloss:c=>finish(c,'gloss')};
}
export function dispose(root){
 const geo=new Set(),mats=new Set();
 root.traverse(o=>{if(o.isMesh){o.skeleton?.dispose();geo.add(o.geometry);mats.add(o.material)}});
 for(const g of geo)g.dispose();
 for(const m of mats){m.map?.dispose();m.dispose()}
}
