import {families} from './expressions.mjs';
const humanize=key=>key.replace(/([A-Z])/g,' $1').replace(/^./,s=>s.toUpperCase()).replace(/ Left$/,' · L').replace(/ Right$/,' · R');
// Each slider has a normalized creative range. The mesh builder maps it into
// local units so adjacent pieces share a common landmark.
export const skin=['#ffdbbd','#f4bd91','#e79b6a','#cd8052','#a86240','#81452f','#573021','#392623'];
export const hair=['#201a24','#422631','#693d2d','#ae5031','#d5894c','#f6d491','#c5adf3','#de648a'];
export const cloth=['#ffb937','#fa674b','#f699b0','#a489e7','#4774cd','#329b91','#273855','#fff4d8'];
const colors=(key,label,value,list=cloth)=>[key,label,value,list];
export const sections={
 Body:[
  ['Shape',['height','Height',46],['head','Head size',58],['build','Build',46],['shoulders','Shoulder width',50],['legs','Leg length',44],['calf','Calf fullness',39],['arms','Arm length',49],['hands','Hand size',48],['palm','Palm width',50],['thumb','Thumb spread',43],['grip','Finger curl',32]],
  ['Skin',colors('skin','Skin tone',skin[2],skin),['blush','Rosy cheeks',50],['freckles','Freckles',44]],
  ['Stance',['stance','Foot spacing',52],['toe','Toe angle',42],['armAngle','Arm spread',22],['tilt','Head tilt',45]]
 ],
 Face:[
  ['Contours',['width','Face width',52],['jaw','Jaw fullness',56],['chin','Chin length',50],['ears','Ear size',50],['earring','Earrings',0]],
  ['Eyes',colors('iris','Iris','#553325',hair),['eyeSize','Eye size',53],['eyeHeight','Eye height',47],['gap','Spacing',48],['lid','Openness',65],['slant','Outer tilt',49],['irisSize','Iris size',68],['pupil','Pupil size',60],['lash','Lash weight',35],['brow','Brow thickness',45],['arch','Brow arch',58],['browTilt','Brow angle',53],['browY','Brow lift',50]],
  ['Nose',['nose','Width',40],['bridge','Length',36],['tip','Projection',36],['wings','Nostril width',47],['noseY','Placement',46]],
  ['Mouth',['smile','Smile',78],['mouth','Width',46],['mouthY','Placement',48],['open','Openness',8],['lip','Lip thickness',38]],
  ['Glasses',['frames','Frame weight',0],['lens','Lens size',51],['square','Squareness',40],colors('frameColor','Frames','#352539',hair)]
 ],
 Hair:[
  ['Hair',colors('hair','Hair color','#502d26',hair),['length','Length',21],['volume','Volume',57],['curl','Curl',39],['waves','Wave frequency',46],['sweep','Sweep',84],['part','Part position',28],['bangs','Fringe',51],['density','Strand grouping',55],['taper','Tip taper',66],['rough','Tousle',60],['shine','Highlights',53],['seed','Growth seed',34]],
  ['Facial hair',['beard','Beard length',0],['stache','Moustache',0]]
 ],
 Outfit:[
  ['Top',colors('shirt','Fabric','#ffad22'),colors('shirt2','Gradient end','#ef672c'),['gradient','Gradient',44],['fit','Oversize',50],['hem','Shirt length',48],['sleeve','Sleeve length',94],['collar','Collar height',35],['stripe','Cuff stripes',66],['hood','Hood volume',0],['zip','Front zipper',0],['pocket','Pouch pocket',0]],
  ['Print',['text','Lettering','SUN CLUB'],colors('ink','Ink','#512d31'),['typeSize','Text size',60],['printY','Placement',48],['emblem','Sun graphic',72],['pattern','Pattern coverage',0],['repeat','Repeat density',47],['angle','Stripe angle',50],['dots','Stripes to dots',0]],
  ['Pants',colors('pants','Fabric','#354d70'),['baggy','Leg width',52],['shorts','Shorten legs',5],['cuff','Rolled cuffs',46],['skirt','Skirt length',0],['flare','Skirt flare',55]]
 ],
 Shoes:[
  ['Sneakers',colors('shoe','Uppers','#fcf0d7'),colors('accent','Panels','#ed5937'),colors('sole','Soles','#ffe7bf'),['feet','Shoe size',51],['high','High tops',23],['soleHeight','Sole thickness',42],['toeBox','Toe roundness',60],['trim','Side stripes',63],['laces','Lace count',56]],
  ['Socks',colors('sock','Socks','#fff7dc'),['sockH','Sock height',51],['sockBands','Stripes',72]]
 ],
 Acting:[
  ['Head shape',['stretch','Stretch',0],['squash','Squash',0]],
  ...Object.entries(families).map(([name,keys])=>[name,...keys.map(k=>[k,humanize(k),0])])
 ],
 Motion:[
  ['Performance',['speed','Playback speed',45],['energy','Energy',56],['bounce','Bounce',50],['swing','Arm swing',55],['lean','Forward lean',49],['nod','Head movement',44]],
  ['Spontaneous gestures',['chance','Frequency',44],['look','Looking around',56],['blink','Blink rate',50],['motionSeed','Behavior seed',31]]
 ]
};
export const fields = Object.values(sections).flatMap(groups=>groups.flatMap(([, ...rows])=>rows));
export const defaults=Object.fromEntries(fields.map(([key,,v])=>[key,v]));
export const pick=(arr,r=Math.random)=>arr[Math.floor(r()*arr.length)];
export function rng(seed){
 let x=Math.floor(seed*1009)+13;
 return ()=>{x=(Math.imul(x,1664525)+1013904223)>>>0;return x/4294967296};
}
export function normalize(raw){
 if(!raw || typeof raw!=='object' || Array.isArray(raw)) throw Error('Expected character settings.');
 const v={};
 for(const [key,,def,list] of fields){
  const n=raw[key]??def;
  if(list ? typeof n!=='string'||!/^#[0-9a-f]{6}$/i.test(n) :
     key==='text'? typeof n!=='string'||n.length>32 : !Number.isFinite(n)||n<0||n>100)
    throw Error('Invalid setting: '+key);
  v[key]=n;
 }
 return v;
}
export function shuffle(v,tab,r=Math.random){
 const random=(a,b)=>Math.round(a+(b-a)*r());
 for(const key of tab?[tab]:Object.keys(sections).filter(k=>k!=='Motion'&&k!=='Acting')){
  for(const [, ...rows] of sections[key])for(const [id,,def,list] of rows){
   if(list)v[id]=pick(list,r);
   else if(id!=='text')v[id]=random(14,86);
  }
  switch(key){
   case 'Body': v.freckles=random(0,68);v.tilt=random(31,69);break;
   case 'Face': v.smile=random(40,98);v.open=random(0,32);v.frames=r()<.68?0:random(14,65);v.earring=r()<.55?0:random(20,80);break;
   case 'Hair': v.beard=r()<.9?0:random(10,55);v.stache=r()<.86?0:random(12,65);v.seed=random(0,100);break;
   case 'Outfit':v.skirt=r()<.2?random(25,85):0;v.hood=r()<.4?random(35,90):0;v.pocket=r()<.25?random(50,90):0;v.zip=r()<.15?random(35,95):0;v.pattern=r()<.6?0:random(10,55);v.ink=['#273855','#4774cd','#329b91','#a489e7'].includes(v.shirt)?'#fff5d5':'#392543';
    v.text=pick(['SUN CLUB','LOCAL','STUDIO','HEY!','', '1998','GOOD DAY','Nº 07'],r);v.emblem=r()<.42?0:random(30,85);if(v.zip){v.text='';v.emblem=0}break;
   case 'Shoes':v.sole=pick(['#fff1d2','#fffbf6','#372c39'],r);break;
  }
 }
 return v;
}
