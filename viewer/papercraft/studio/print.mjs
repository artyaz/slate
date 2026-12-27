import * as T from './vendor/three.module.min.js';
import {rng} from './design.mjs';
import {tau} from './mesh.mjs';
// Retain the last two canvases across unrelated shape edits.
const cache=new Map();
export function fabric(p,withPrint){
 const key=[p.shirt,p.shirt2,p.gradient,p.angle,p.pattern,p.repeat,p.dots,p.ink,
  ...(withPrint?[p.printY,p.typeSize,p.text,p.emblem,p.pocket]:[])].join('|');
 if(cache.get(withPrint)?.key!==key)cache.set(withPrint,{key,image:paint(p,withPrint)});
 const texture=new T.CanvasTexture(cache.get(withPrint).image);
 texture.colorSpace=T.SRGBColorSpace;texture.anisotropy=4;
 return new T.MeshStandardMaterial({map:texture,roughness:1});
}
function paint(p,withPrint){
 const el=document.createElement('canvas');
 const w=el.width=1536,h=el.height=512,c=el.getContext('2d');
 c.fillStyle=p.shirt;c.fillRect(0,0,w,h);
 const fade=c.createLinearGradient(0,0,0,h);
 fade.addColorStop(0,p.shirt);fade.addColorStop(1,p.shirt2);
 c.globalAlpha=p.gradient;c.fillStyle=fade;c.fillRect(0,0,w,h);
 if(p.pattern && withPrint){
  // Integer-period orthogonal lattice wraps seamlessly across u=0..1 on the back seam.
  const N=9+p.repeat*45,theta=(p.angle-.5)*Math.PI;
  let pi=Math.round(N*Math.cos(theta)),qi=Math.round(N*Math.sin(theta));
  if(pi===0 && qi===0)pi=Math.round(N);
  const denom=pi*pi+qi*qi;
  const spacing=w/Math.sqrt(denom);
  const exactAngle=Math.atan2(-qi,pi);
  c.save();c.translate(w/2,h/2);c.rotate(exactAngle);
  c.fillStyle=p.ink;
  const extent=Math.ceil((w+h)/spacing)+2;
  for(let j=-extent;j<=extent;j++){
   const y=j*spacing;
   c.globalAlpha=p.pattern*(1-p.dots);
   c.fillRect(-extent*spacing,y-spacing*.18,extent*2*spacing,spacing*.36);
   c.globalAlpha=p.pattern*p.dots;
   for(let i=-extent;i<=extent;i++){
    c.beginPath();c.arc(i*spacing,y,spacing*.26,0,tau);c.fill();
   }
  }
  c.restore();
 }
 // Soften the print as the fabric turns in towards the collar.
 const fadeNeck=c.createLinearGradient(0,0,0,h*.18);
 fadeNeck.addColorStop(0,p.shirt);fadeNeck.addColorStop(1,p.shirt+'00');
 c.globalAlpha=1;c.fillStyle=fadeNeck;c.fillRect(0,0,w,h*.18);
 if(withPrint){
  c.save();c.globalAlpha=1;
  c.translate(w*.5,h*(.50+(.5-p.printY)*.36-.064*p.pocket));
  const size=35+82*p.typeSize;
  if(p.text){
   c.font='1000 '+size+'px Arial Black, Arial, sans-serif';c.textAlign='center';c.textBaseline='middle';
   const glyphs=Array.from(p.text),widths=glyphs.map(ch=>c.measureText(ch).width+2),total=widths.reduce((x,y)=>x+y);
   let pen=-total/2;
   const scale=Math.min(1,(250+170*p.typeSize)/total);
   c.save();c.scale(scale,Math.min(1,scale*1.6));c.fillStyle=c.strokeStyle=p.ink;c.lineWidth=2;
   for(const [i,ch] of glyphs.entries()){
    const x=pen+widths[i]/2,u=2*x/total;
    c.save();c.translate(x,(p.emblem? -83: -12)+u*u*32);c.rotate(u*.27);
    c.strokeText(ch,0,0);c.fillText(ch,0,0);c.restore();pen+=widths[i];
   }
   c.restore();
  }
  if(p.emblem){
   c.translate(0,p.text?43:0);c.scale(p.emblem,p.emblem);
   c.fillStyle='#fffae5';c.strokeStyle=p.ink;c.lineCap='round';c.lineWidth=7;
   for(let i=0;i<12;i++){
    c.rotate(tau/12);c.beginPath();c.moveTo(98,0);c.lineTo(119,0);c.stroke();
   }
   c.beginPath();c.arc(0,0,78,0,tau);c.fill();c.stroke();
   c.fillStyle=p.ink;
   for(const s of [-1,1]){c.beginPath();c.ellipse(s*23,-12,7,15,0,0,tau);c.fill()}
   c.beginPath();c.arc(0,0,44,.37,Math.PI-.37);c.stroke();
  }
  c.restore();
 }
 // Sparse fiber marks keep the printed garment matte at close range.
 const r=rng(5);
 c.globalAlpha=.085;
 for(let i=0;i<22000;i++){c.fillStyle=r()<.5?'white':'#442631';c.fillRect(r()*w,r()*h,1.3,2.2)}
 return el;
}
