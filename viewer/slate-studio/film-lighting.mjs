// On dark sets the large soft sky is missing from direct light alone. Give
// matte surfaces a grazing reflection and wrap the cross-light onto skin.
// Both directions stay in set coordinates through a cut or an orbit.
const shaded = new WeakSet();
const output = '#include <opaque_fragment>';
const lighting = `
  vec3 filmKey = normalize(mat3(viewMatrix) * filmMoon);
  vec3 filmCross = normalize(mat3(viewMatrix) * filmBounce);
  float filmFacing = clamp(dot(normal, normalize(vViewPosition)), 0., 1.);
  float filmEdge = pow(1. - filmFacing, 2.4);
  float filmSky = smoothstep(-.12, .92, dot(normal, filmKey));
  float filmSoft = smoothstep(-.58, 1., dot(normal, filmCross));
  outgoingLight += filmStrength * (
    filmEdge * (.018 + .26 * filmSky) * filmSkyColor +
    filmSoft * filmSoft * diffuseColor.rgb * vec3(.41, .245, .152)
  );
`;

export function shapeCastLighting(root, lights, sky) {
  if (!sky?.isColor) return;
  const luminance = .2126 * sky.r + .7152 * sky.g + .0722 * sky.b;
  const strength = Math.min(1, Math.max(0, (.15 - luminance) / .09));
  if (!strength) return;
  const uniforms = {
    filmMoon: {value: lights.key.position},
    filmBounce: {value: lights.fill.position},
    filmSkyColor: {value: lights.key.color},
    filmStrength: {value: strength},
  };
  root.traverse(node => {
    if (!node.isMesh || node.parent?.name?.startsWith('EyeAim')) return;
    for (const m of [node.material].flat()) {
      // Keep eyes, glints, alpha cards and already-polished surfaces intact.
      if (!m?.isMeshStandardMaterial || m.transparent || m.roughness < .47 || shaded.has(m)) continue;
      shaded.add(m);
      const prior = m.onBeforeCompile;
      const key = m.customProgramCacheKey();
      m.onBeforeCompile = function (shader, renderer) {
        prior.call(this, shader, renderer);
        if (!shader.fragmentShader.includes(output)) return;
        Object.assign(shader.uniforms, uniforms);
        shader.fragmentShader = 'uniform vec3 filmMoon, filmBounce, filmSkyColor;\nuniform float filmStrength;\n'
          + shader.fragmentShader.replace(output, lighting + output);
      };
      m.customProgramCacheKey = () => key + ':slate-skylight-v1';
      m.needsUpdate = true;
    }
  });
}

// Field of soft contact shadows evaluated on the actual receiving surface.
// Each segment runs from the heel to the ball of one shoe. Measuring height
// at the closest part of that segment lets a raised toe admit light during
// heel braking, without a floating quad across the edge of a drop.
export function addSoleShadows(terrain, actors) {
  const surface=terrain?.getObjectByName('TerrainSurface');
  if (!surface) return null;
  const feet=[];
  for (const {rig} of actors.values()) {
    const size=.79+.41*(rig.p?.feet??.5);
    for (const {ankle} of rig.legs) {
      const y=-rig.ankleH;
      const width=(.177+.042*(rig.p?.toeBox??.5))*size;
      feet.push({ankle,size,y,width,heel:ankle.position.clone(),ball:ankle.position.clone()});
    }
  }
  if (!feet.length) return null;
  // Bound the fragment uniform budget even on ensemble shots. Use feet
  // nearest the film camera for casts larger than eight.
  const count=Math.min(feet.length,16);
  const heels=new Float32Array(count*4),balls=new Float32Array(count*3);
  const mat=surface.material;
  const prior=mat.onBeforeCompile;
  const key=mat.customProgramCacheKey();
  mat.onBeforeCompile=function(shader,renderer){
    prior.call(this,shader,renderer);
    shader.uniforms.soleHeel={value:heels};
    shader.uniforms.soleBall={value:balls};
    const varying='varying vec3 surfacePoint;\n';
    shader.vertexShader=varying+shader.vertexShader.replace('#include <begin_vertex>',
      '#include <begin_vertex>\nsurfacePoint = (modelMatrix * vec4(transformed, 1.)).xyz;');
    const uniforms='uniform vec4 soleHeel['+count+']; uniform vec3 soleBall['+count+'];\n';
    const shading=`
      float shoeShade=0.;
      for (int i=0;i<${count};++i) {
        vec3 heel=soleHeel[i].xyz;
        vec3 axis=soleBall[i]-heel;
        vec3 rel=surfacePoint-heel;
        float u=clamp(dot(rel.xz,axis.xz)/max(.0001,dot(axis.xz,axis.xz)),0.,1.);
        vec3 delta=rel-u*axis;
        float gap=abs(delta.y);
        float reach=soleHeel[i].w*(1.+.25*u)+.45*gap;
        float distSq=dot(delta.xz,delta.xz)/(reach*reach);
        float shadow=exp(-1.28*distSq-6.8*gap)*.70 + exp(-.35*distSq-3.*gap)*.20;
        shoeShade=max(shoeShade,shadow);
      }
      outgoingLight *= 1. - shoeShade;
    `;
    shader.fragmentShader=varying+uniforms+shader.fragmentShader.replace(output,shading+output);
  };
  mat.customProgramCacheKey=()=>key+':sole-contact-'+count;
  mat.needsUpdate=true;
  return camera=>{
    for(const f of feet){
      f.heel.set(0,f.y,-.17*f.size).applyMatrix4(f.ankle.matrixWorld);
      f.ball.set(0,f.y,.25*f.size).applyMatrix4(f.ankle.matrixWorld);
    }
    if(feet.length>count) feet.sort((a,b)=>a.heel.distanceToSquared(camera.position)-b.heel.distanceToSquared(camera.position));
    for(let i=0;i<count;i++){
      const f=feet[i];
      f.heel.toArray(heels,i*4);
      heels[i*4+3]=f.width;
      f.ball.toArray(balls,i*3);
    }
  };
}
