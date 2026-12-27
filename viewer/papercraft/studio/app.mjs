import * as T from './vendor/three.module.min.js';
import {OrbitControls} from './vendor/OrbitControls.js';
import {sections,defaults,normalize,shuffle,pick} from './design.mjs';
import {character} from './character.mjs';
import {actions,pose,clips} from './motion.mjs';
import {dispose,clamp} from './mesh.mjs';
import {icon} from './icons.mjs';
const $=s=>document.querySelector(s),el=(tag,cls='',text='')=>{
 const n=document.createElement(tag);n.className=cls;n.textContent=text;return n;
};
for(const n of document.querySelectorAll('[data-icon]'))n.innerHTML=icon(n.dataset.icon);
let tid;
function toast(message){
 clearTimeout(tid);$('#toast').textContent=message;$('#toast').hidden=false;
 tid=setTimeout(()=>$('#toast').hidden=true,3200);
}
let value={...defaults},tab='Body',dirty=true,rig,running=true,t=0,mode='Idle',focused=false;
let saved,undo=[],redo=[];
const snapshot=()=>JSON.stringify({name:$('#name').value,settings:value});
function syncHistory(){
 $('#undo').disabled=!undo.length;$('#redo').disabled=!redo.length;
}
function remember(){
 const now=snapshot();
 if(now===saved)return;
 undo.push(saved);if(undo.length>70)undo.shift();
 saved=now;redo=[];syncHistory();
}
function apply(name,settings){
 value=normalize(settings);
 $('#name').value=name.slice(0,24);
 fitName();dirty=true;panel();speed();
}
function restore(from,to){
 if(!from.length)return;
 to.push(saved);saved=from.pop();
 const {name,settings}=JSON.parse(saved);
 apply(name,settings);syncHistory();
}
saved=snapshot();
$('#undo').onclick=()=>restore(undo,redo);
$('#redo').onclick=()=>restore(redo,undo);
window.addEventListener('keydown',e=>{
 if(e.target.matches('input[type=text],input:not([type])'))return;
 if((e.metaKey||e.ctrlKey)&&e.key.toLowerCase()==='z'){
  e.preventDefault();$(e.shiftKey?'#redo':'#undo').click();
 }
});
const measure=document.createElement('canvas').getContext('2d');
function fitName(){
 const input=$('#name'),css=getComputedStyle(input);
 measure.font=css.fontWeight+' '+css.fontSize+' '+css.fontFamily;
 input.style.width=8+measure.measureText(input.value||'Milo').width+'px';
}
$('#name').oninput=fitName;
$('#name').onchange=()=>{$('#name').value=$('#name').value.trim()||'Milo';fitName();remember()};
$('#name').onkeydown=e=>{if(e.key==='Enter')e.target.blur()};
$('#rename').onclick=()=>$('#name').select();
$('#reset').onclick=()=>{apply('Milo',defaults);remember();$('#home').click();choose('Idle')};
$('#random').onclick=()=>{
 apply(pick(['Pip','Lou','Kai','Remy','Coco','Ari','Ziggy','Sunny','Indy','Nico','Juno','Emi']),shuffle({...value}));
 remember();
};
$('#shuffle').onclick=()=>{
 if(tab==='Acting'){
  for(const [, ...rows] of sections.Acting)for(const [id] of rows)value[id]=0;
  panel();
 }else apply($('#name').value,shuffle({...value},tab));
 remember();
};
function update(key,n){
 value[key]=n;
 if(tab!=='Motion'&&tab!=='Acting')dirty=true;
 if(key==='speed')speed();
}
function paintRange(input){input.style.setProperty('--v',input.value+'%')}
function speed(){
 $('#speed').value=value.speed;paintRange($('#speed'));
 $('#rate').textContent=(.1+value.speed*.02).toFixed(2).replace(/0$/,'')+'×';
 const related=$('#fields input[name=speed]');
 if(related){related.value=value.speed;paintRange(related);related.parentNode.querySelector('output').value=value.speed}
}
$('#speed').oninput=e=>{value.speed=+e.target.value;speed()};
$('#speed').onchange=remember;
function control([key,label,initial,list]){
 const input=el('input');input.name=key;input.setAttribute('aria-label',label);
 input.onchange=remember;
 if(list){
  const area=el('div','palette',label),chips=el('div','chips');
  const custom=el('label','color');
  function mark(){
   for(const c of chips.querySelectorAll('button'))c.setAttribute('aria-pressed',c.value===value[key]);
   custom.classList.toggle('custom',!list.includes(value[key]));
   custom.style.background=list.includes(value[key])?'':value[key];
  }
  for(const color of list){
   const b=el('button');b.value=b.style.background=color;
   b.setAttribute('aria-label',label+' '+color);
   b.onclick=()=>{input.value=color;update(key,color);mark();remember()};
   chips.append(b);
  }
  input.type='color';input.value=value[key];
  input.oninput=()=>{update(key,input.value);mark()};
  custom.append(input);chips.append(custom);area.append(chips);mark();return area;
 }
 if(key==='text'){
  const row=el('label','text',label);input.type='text';input.maxLength=32;input.value=value[key];
  input.oninput=()=>update(key,input.value);row.append(input);return row;
 }
 const row=el('label','range',label),out=el('output','',value[key]);
 input.type='range';input.min=0;input.max=100;input.value=value[key];paintRange(input);
 input.oninput=()=>{out.value=input.value;paintRange(input);update(key,+input.value)};
 row.append(out,input);return row;
}
for(const label of Object.keys(sections)){
 const b=el('button');b.innerHTML=icon(label)+label;b.value=label;
 b.onclick=()=>{tab=label;panel();$('#fields').scrollTop=0;focusView(tab==='Face'||tab==='Hair'||tab==='Acting')};
 $('nav').append(b);
}
function panel(){
 for(const n of $('nav').children)n.setAttribute('aria-pressed',n.value===tab);
 const area=$('#fields'),offset=area.scrollTop;
 area.replaceChildren();
 for(const [name,...rows] of sections[tab]){
  if(tab==='Acting'&&name==='Head shape'){
   const note=el('div','actingNote','Left and right follow the character. Pause to pose, or layer controls over a clip.');
   area.append(note);
  }
  const group=el('section','group');group.append(el('h2','',name),...rows.map(control));area.append(group);
 }
 $('#shuffle').title=$('#shuffle span').textContent=tab==='Acting'?'Clear acting':'Shuffle '+tab.toLowerCase();
 $('#shuffle').setAttribute('aria-label',$('#shuffle').title);
 area.scrollTop=offset;
}
function choose(next){mode=$('#animation').value=next;t=0;if(rig)frame()}
for(const name of Object.keys(actions))$('#animation').add(new Option(name,name));
$('#animation').onchange=e=>{choose(e.target.value);play(true)};
function play(on){
 running=on;$('#play').innerHTML=icon(on?'pause':'play');
 $('#play').setAttribute('aria-label',on?'Pause':'Play');
}
$('#play').onclick=()=>play(!running);
panel();fitName();speed();play(true);

const scene=new T.Scene(),camera=new T.PerspectiveCamera(26,1,.05,60);
const viewport=$('#viewport');
let renderer;
try{renderer=new T.WebGLRenderer({antialias:true,alpha:true,preserveDrawingBuffer:true})}
catch(e){$('#status').textContent='Enable WebGL 2 to display the character.';throw e}
renderer.setPixelRatio(Math.min(2,window.devicePixelRatio));
renderer.shadowMap.enabled=true;
renderer.shadowMap.type=T.PCFShadowMap;
viewport.append(renderer.domElement);
const controls=new OrbitControls(camera,renderer.domElement);
controls.enablePan=false;controls.enableDamping=true;
controls.minPolarAngle=.36;controls.maxPolarAngle=Math.PI*.62;
const light=new T.DirectionalLight(0xfff3e5,1.96);
light.position.set(-3,7,4);light.castShadow=true;
light.shadow.mapSize.set(1536,1536);
Object.assign(light.shadow.camera,{left:-3,right:3,bottom:-2,top:5,near:.1,far:16});
light.shadow.bias=-.0003;light.shadow.normalBias=.018;light.shadow.radius=7;light.shadow.intensity=.22;
const rim=new T.DirectionalLight(0xffedd7,2.1);rim.position.set(1,3,-4);
const fill=new T.DirectionalLight(0xfaf5ff,.53);fill.position.set(4,2,4);
scene.add(new T.HemisphereLight(0xfffaff,0xffd9c6,1.64),light,rim,fill);
const floor=new T.Mesh(new T.PlaneGeometry(18,18),new T.ShadowMaterial({opacity:.24,color:0x43263e}));
floor.rotation.x=-Math.PI/2;floor.position.y=-.012;floor.receiveShadow=true;scene.add(floor);
function contact(w,d,opacity){
 const el=document.createElement('canvas');el.width=el.height=128;
 const ctx=el.getContext('2d'),g=ctx.createRadialGradient(64,64,0,64,64,64);
 g.addColorStop(0,'#42283b');g.addColorStop(.6,'#42283b55');g.addColorStop(1,'#42283b00');
 ctx.fillStyle=g;ctx.fillRect(0,0,128,128);
 const m=new T.Mesh(new T.PlaneGeometry(w,d),new T.MeshBasicMaterial({map:new T.CanvasTexture(el),transparent:true,opacity,depthWrite:false}));
 m.rotation.x=-Math.PI/2;scene.add(m);return m;
}
const shadow=[contact(1,1.3,.39),contact(1,1.3,.39),contact(3,2,.14)];
let zoom=1,dist=10,aim=1.98;
function frame(){
 const w=viewport.clientWidth,h=viewport.clientHeight;
 const portrait=focused,small=matchMedia('(max-width:820px)').matches;
 const extent=portrait?2.72*rig.headSize:Math.max(4.05,rig.hipY+rig.trunk+1.79*rig.headSize);
 const room=h-(small?98:165)-(mode==='Jump'?h*.09:0);
 dist=extent/(2*Math.tan(camera.fov*Math.PI/360))*Math.max(h/Math.max(1,room),h/(w*.91)*(portrait?1:.64));
 aim=portrait?rig.hipY+rig.trunk+.64*rig.headSize:extent*.50+(mode==='Jump'?.17:0);
 camera.aspect=w/h;
 camera.setViewOffset(w,h,0,small?24:35,w,h);
 camera.updateProjectionMatrix();
}
function focusView(state){
 focused=state;$('#focus').setAttribute('aria-pressed',state);zoom=1;frame();
}
function reset(){
 focusView(false);
 controls.target.set(0,aim,0);
 camera.position.set(.31,.094,1).setLength(dist).add(controls.target);controls.update();
}
$('#plus').onclick=()=>zoom=clamp(zoom*.82,.42,1.65);
$('#minus').onclick=()=>zoom=clamp(zoom/.82,.42,1.65);
$('#home').onclick=reset;$('#focus').onclick=()=>focusView(!focused);
controls.addEventListener('start',()=>{zoom=camera.position.distanceTo(controls.target)/dist});
let interacting=false;
controls.addEventListener('start',()=>interacting=true);
controls.addEventListener('end',()=>{interacting=false;zoom=camera.position.distanceTo(controls.target)/dist});
const vector=new T.Vector3(),timer=new T.Timer();timer.connect(document);
function rebuild(){
 const next=character(value);
 if(rig){scene.remove(rig.root);dispose(rig.root)}
 rig=next;scene.add(rig.root);dirty=false;frame();
}
function resize(){renderer.setSize(viewport.clientWidth,viewport.clientHeight,false);frame();fitName()}
rebuild();resize();reset();new ResizeObserver(resize).observe(viewport);
function motionSettings(){
 const p={...rig.p};
 for(const [, ...rows] of [...sections.Motion,...sections.Acting])for(const [id] of rows)p[id]=value[id]/100;
 return p;
}
function animate(time){
 timer.update(time);
 if(dirty)rebuild();
 const dt=Math.min(.05,timer.getDelta());
 if(running)t+=dt*(.1+value.speed*.02);
 pose(rig,t,mode,$('#live').checked,motionSettings());
 const factor=1-Math.exp(-dt*13);
 if(!interacting){
  vector.subVectors(camera.position,controls.target);
  controls.target.y+=(aim-controls.target.y)*factor;
  camera.position.copy(vector.setLength(T.MathUtils.lerp(vector.length(),dist*zoom,factor))).add(controls.target);
 }
 controls.minDistance=dist*.4;controls.maxDistance=dist*1.7;controls.update();
 rig.legs.forEach(({ankle},i)=>{
  ankle.getWorldPosition(vector);
  shadow[i].position.set(vector.x,.003,vector.z+.07);
  shadow[i].material.opacity=.45*clamp(1-(vector.y-rig.ankleH)*3);
 });
 renderer.render(scene,camera);
}
renderer.setAnimationLoop(animate);
$('#status').hidden=true;

function save(blob,ext){
 const a=el('a');a.href=URL.createObjectURL(blob);
 a.download=($('#name').value.replace(/[^\p{L}\p{N} _-]/gu,'').trim()||'Character')+'.'+ext;
 a.click();setTimeout(()=>URL.revokeObjectURL(a.href),30000);
}
$('#settings').onclick=()=>{
 $('#saveMenu').hidePopover();
 save(new Blob([JSON.stringify({format:'papercraft-character-v1',...JSON.parse(snapshot())},null,2)],{type:'application/json'}),'json');
};
$('#load').onclick=()=>$('#file').click();
$('#file').onchange=async e=>{
 const file=e.target.files[0];if(!file)return;
 try{
  if(file.size>65536)throw Error('Choose a small character settings file.');
  const data=JSON.parse(await file.text());
  if(data.format!=='papercraft-character-v1'||typeof data.name!=='string')throw Error('Choose a Character Studio settings JSON.');
  apply(data.name,data.settings);remember();rebuild();reset();
 }catch(error){toast(error.message)}
 finally{e.target.value=''}
};
$('#png').onclick=()=>{
 $('#saveMenu').hidePopover();
 floor.visible=false;shadow.forEach(o=>o.visible=false);
 renderer.render(scene,camera);
 renderer.domElement.toBlob(blob=>save(blob,'png'));
 floor.visible=true;shadow.forEach(o=>o.visible=true);
};
$('#glb').onclick=async()=>{
 $('#saveMenu').hidePopover();$('#glb').disabled=true;
 let copy;
 try{
  const {GLTFExporter}=await import('./vendor/GLTFExporter.js');
  copy=character(value);
  const animations=clips(copy,copy.p);
  pose(copy,0);
  // glTF skinning ignores any transforms above a skinned mesh. Keep
  // meshes at scene level and preserve the separate named joint tree.
  const scene=new T.Scene();
  scene.add(copy.root);
  for(const node of [...copy.root.children])if(node.isSkinnedMesh)scene.add(node);
  copy.root=scene;
  const data=await new GLTFExporter().parseAsync(scene,{binary:true,animations});
  save(new Blob([data],{type:'model/gltf-binary'}),'glb');
 }catch(e){toast(e.message);console.error(e)}
 finally{if(copy)dispose(copy.root);$('#glb').disabled=false}
};
