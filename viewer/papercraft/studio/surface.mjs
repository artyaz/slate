import * as T from './vendor/three.module.min.js';
import {geometry,clamp} from './mesh.mjs';

export const smooth=x=>clamp(x)**2*(3-2*clamp(x));
export const bell=x=>Math.exp(-x*x);
export const tint=(a,b,t)=>'#'+new T.Color(a).lerp(new T.Color(b),clamp(t)).getHexString();

// The last row/column belongs to the same surface even at UV seams.
export function grid(cols,rows,sample,reverse=false,seam=true){
 const pos=[],uv=[],index=[],stride=cols+1;
 for(let j=0;j<=rows;j++)for(let i=0;i<=cols;i++){
  const u=i/cols,v=j/rows;
  const [x,y,z,s=u,t=v]=sample(u,v);
  pos.push(x,y,z);uv.push(s,t);
  const a=j*stride+i,b=a+1,c=a+stride,d=c+1;
  if(i<cols&&j<rows){
   if(reverse)index.push(a,c,b,b,c,d);
   else index.push(a,b,c,b,d,c);
  }
 }
 const g=geometry(pos,index,uv);
 if(seam){
  const n=g.attributes.normal;
  for(let i=0;i<n.count;i+=stride){
   const normal=new T.Vector3().fromBufferAttribute(n,i).add(new T.Vector3().fromBufferAttribute(n,i+cols)).normalize();
   n.setXYZ(i,normal.x,normal.y,normal.z);
   n.setXYZ(i+cols,normal.x,normal.y,normal.z);
  }
 }
 return g;
}

// Monotone cubic interpolation through anatomical landmarks, with no overshoot.
export function profile(rows){
 const slopes=rows.map((r,j)=>r.map((v,i)=>{
  const left=rows[j-1],right=rows[j+1];
  if(!left||!right)return 0;
  const a=(v-left[i])/(r[0]-left[0]),b=(right[i]-v)/(right[0]-r[0]);
  return a*b<=0?0:2*a*b/(a+b);
 }));
 return x=>{
  let j=0;
  while(j<rows.length-2&&x>rows[j+1][0])j++;
  const a=rows[j],b=rows[j+1],h=b[0]-a[0],t=clamp((x-a[0])/h);
  return a.map((v,i)=>v+(b[i]-v)*smooth(t)+h*t*(1-t)*((1-t)*slopes[j][i]-t*slopes[j+1][i]));
 };
}

// Also permits headless mesh tests when Canvas is unavailable, and supports
// Node.js PNG texture export via globalThis.__slateHeadlessCanvasFactory.
export function ink(width,height,base,paint){
 const material=new T.MeshStandardMaterial({roughness:.89});
 let canvas=null;
 if(typeof document!=='undefined'){
  canvas=document.createElement('canvas');
  canvas.width=width;canvas.height=height;
 }else if(typeof globalThis.__slateHeadlessCanvasFactory==='function'){
  canvas=globalThis.__slateHeadlessCanvasFactory(width,height);
 }
 if(!canvas){material.color.set(base);return material}
 const c=canvas.getContext('2d');
 c.fillStyle=base;c.fillRect(0,0,width,height);
 c.lineCap=c.lineJoin='round';
 paint(c,width,height);
 if(typeof canvas.toPngBuffer==='function'){
  const pngBuf=canvas.toPngBuffer();
  const dataTex=new T.DataTexture(new Uint8Array(canvas.data),width,height,T.RGBAFormat);
  dataTex.flipY=true;
  dataTex.needsUpdate=true;
  dataTex.colorSpace=T.SRGBColorSpace;
  material.map=dataTex;
  material.userData={...(material.userData||{}),pngBuffer:pngBuf,texWidth:width,texHeight:height};
 }else{
  material.map=new T.CanvasTexture(canvas);
  material.map.colorSpace=T.SRGBColorSpace;material.map.anisotropy=4;
 }
 return material;
}
export function ellipse(c,x,y,w,h,color,angle=0){
 c.fillStyle=color;c.beginPath();c.ellipse(x,y,w,h,angle,0,Math.PI*2);c.fill();
}

// Bake soft contact tones into the mesh so they also travel with a GLB.
export function tones(g,shade){
 const pos=g.attributes.position,colors=[];
 for(let i=0;i<pos.count;i++)colors.push(...shade(pos.getX(i),pos.getY(i),pos.getZ(i),i));
 g.setAttribute('color',new T.Float32BufferAttribute(colors,3));
 return g;
}
