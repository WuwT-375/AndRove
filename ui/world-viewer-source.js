import * as T from 'three';
import {OrbitControls} from 'three/addons/controls/OrbitControls.js';
import {createWorldRenderer,shadowCounter} from './world-renderer-factory.js';
import {gpuTimer} from './world-gpu-timer.js';
import {WorldAssets} from './world-assets.js';
import {EditableAssets} from './world-editable.js';
import {WorldEffects} from './world-effects.js';
import {LocalLights} from './world-lights.js';
import {sameScene} from './world-frame.js';
export {GuiEffects} from './gui-effects.ts';
export {TouchScroll} from './touch-scroll.ts';
export {GuiHover} from './gui-hover.ts';
import {clothingFaces} from './world-clothing.js';
import {compositeScreenCapture} from './screen-capture.js';
import {finite,clamp,vector,enumValue,materialName,partOpacity,partShape,primitiveGeometries,materialTexture,makeMaterial,decalMaterial,transformOf,PoseTrack} from './world-appearance.js';

const OWN_POSE_BLEND_MS=100;

export function mount(container,{forceSoftware=false,onBackendChange=()=>{},onPresent=null,loadAsset=null,immutableFrames=false}={}) {
    let renderer=createWorldRenderer({forceSoftware});
    let timer=gpuTimer(renderer);
    let shadows=shadowCounter(renderer);
    const stage=document.createElement('div');stage.className='world-stage';stage.style.cssText='position:absolute;inset:0;z-index:0';container.prepend(stage);
    const scene=new T.Scene(),camera=new T.PerspectiveCamera(70,1,.1,10000);camera.position.set(12,10,18);
    const controls=new OrbitControls(camera,stage);controls.enableDamping=true;controls.dampingFactor=.12;controls.maxDistance=3000;controls.minDistance=.5;
    controls.mouseButtons={LEFT:null,MIDDLE:T.MOUSE.DOLLY,RIGHT:T.MOUSE.ROTATE};controls.maxPolarAngle=Math.PI*.96;
    const hemisphere=new T.HemisphereLight(0xdceaff,0x7a746e,1.2),sun=new T.DirectionalLight(0xfff3dc,2);
    sun.castShadow=true;sun.shadow.mapSize.set(2048,2048);sun.shadow.normalBias=.035;sun.shadow.bias=-.00015;sun.shadow.camera.near=.5;sun.shadow.camera.far=500;
    Object.assign(sun.shadow.camera,{left:-70,right:70,top:70,bottom:-70});sun.shadow.camera.updateProjectionMatrix();scene.add(hemisphere,sun,sun.target);
    const geometry=primitiveGeometries();geometry.decal=new T.PlaneGeometry(1,1);
    const batches=new Map(),tracks=new Map(),textures=new Map(),matrix=new T.Matrix4(),color=new T.Color(),offset=new T.Vector3(),size=new T.Vector3(),rotation=new T.Quaternion();
    let destroyed=false,mode='follow',lastFocus=null,focusTrack=null,ready=false,lastFrame=null,dirty=false,lightingKey='',sky=null,pmrem=null,environment=null;
    let last=performance.now(),frames=0,fps=0,clock=14,shadowEnabled=true,meshBounds=0,skinnedMeshes=0,renderStats=null;
    // Request a draw only for new data, input, layout, or unfinished motion.
    // The software path keeps its 24 fps limit even under continuous input.
    let pending=null,previous=-Infinity,needsPoses=false;
    function request(){
        if(!destroyed&&!document.hidden&&pending===null)pending=requestAnimationFrame(draw);
    }
    function changed(){dirty=true;request();}
    const assets=new WorldAssets(loadAsset,changed,{anisotropy:renderer.capabilities?.getMaxAnisotropy?.()||1});
    const editable=new EditableAssets(changed);
    const effects=new WorldEffects(scene);
    const lamps=new LocalLights(scene);
    const renderMetrics=(extended=false)=>{
        const gpuFrameMs=timer?.read();
        if(!renderStats)return null;
        const render={...renderStats};
        if(gpuFrameMs!==undefined)render.gpuFrameMs=gpuFrameMs;
        if(!extended){
            delete render.shadowDrawCalls;
            delete render.shadowTriangles;
        }
        return render;
    };
    const stats=()=>({...assets.stats,meshBounds,skinnedMeshes,render:renderMetrics()});
    function setupRenderer(){
        renderer.setPixelRatio(Math.min(devicePixelRatio,2));renderer.outputColorSpace=T.SRGBColorSpace;
        if(renderer.roveBackend==='webgl'){renderer.shadowMap.enabled=shadowEnabled;renderer.shadowMap.type=T.PCFShadowMap;renderer.toneMapping=T.ACESFilmicToneMapping;renderer.toneMappingExposure=1;pmrem=new T.PMREMGenerator(renderer);}
        stage.replaceChildren(renderer.domElement);renderer.domElement.setAttribute('aria-label','Replicated game world and character');renderer.domElement.dataset.renderer=renderer.roveBackend;onBackendChange(renderer.roveBackend);
    }
    setupRenderer();
    const resize=()=>{const w=container.clientWidth,h=container.clientHeight;renderer.setSize(w,h,false);camera.aspect=Math.max(w,1)/Math.max(h,1);camera.updateProjectionMatrix();request();};
    const observer=new ResizeObserver(resize);observer.observe(container);resize();
    const rgb=(value,fallback)=>new T.Color().setRGB(...(vector(value?.$color3,fallback)),T.SRGBColorSpace);
    let skyLevel=-1;
    function lighting(data={}) {
        const signature=JSON.stringify(data);if(signature===lightingKey)return;lightingKey=signature;
        clock=finite(data.ClockTime,14);if(typeof data.TimeOfDay==='string'&&data.ClockTime===undefined){const values=data.TimeOfDay.split(':').map(Number);if(values.length>=2&&values.every(Number.isFinite))clock=values[0]+values[1]/60;}
        const angle=(clock-6)/24*Math.PI*2,day=clamp(Math.sin(angle)*2,0,1);
        // Ambient and fog may animate every frame. Only regenerate the more
        // expensive environment map when the sky itself visibly changes.
        const level=Math.round(day*128),skyDay=level/128;
        const top=new T.Color().setRGB(.035+.30*skyDay,.045+.53*skyDay,.09+.72*skyDay,T.SRGBColorSpace);
        if(level!==skyLevel||renderer.roveBackend==='webgl'&&!environment){
            skyLevel=level;
            const horizon=new T.Color().setRGB(.08+.7*skyDay,.09+.77*skyDay,.15+.72*skyDay,T.SRGBColorSpace);
            scene.userData.sky={top:top.clone(),horizon:horizon.clone()};scene.background=horizon.clone();
            if(renderer.roveBackend==='webgl'){
                const skyData=new Uint8Array(128*64*4),tmp=new T.Color();
                for(let y=0;y<64;y++)for(let x=0;x<128;x++){const t=Math.pow(clamp(y/32,0,1),.7);tmp.copy(top).lerp(horizon,t).convertLinearToSRGB();const i=(y*128+x)*4;skyData[i]=tmp.r*255;skyData[i+1]=tmp.g*255;skyData[i+2]=tmp.b*255;skyData[i+3]=255;}
                sky?.dispose();sky=new T.DataTexture(skyData,128,64);sky.colorSpace=T.SRGBColorSpace;sky.mapping=T.EquirectangularReflectionMapping;sky.magFilter=T.LinearFilter;sky.needsUpdate=true;
                scene.background=sky;environment?.dispose();environment=pmrem.fromEquirectangular(sky);scene.environment=environment.texture;
            }
        }
        const diffuseScale=clamp(finite(data.EnvironmentDiffuseScale,0),0,1),specularScale=clamp(finite(data.EnvironmentSpecularScale,0),0,1);
        hemisphere.color.copy(rgb(data.OutdoorAmbient,[.5,.5,.5])).add(top.clone().multiplyScalar(diffuseScale*.6));
        hemisphere.groundColor.copy(rgb(data.Ambient,[.25,.25,.25]));hemisphere.intensity=1.35;
        scene.environmentIntensity=specularScale;
        sun.color.copy(rgb(data.ColorShift_Top,[1,.96,.88]));if(sun.color.r+sun.color.g+sun.color.b<.05)sun.color.set(0xfff4df);
        sun.intensity=clamp(finite(data.Brightness,2),0,10)*day;shadowEnabled=data.GlobalShadows!==false;
        sun.castShadow=shadowEnabled;sun.shadow.radius=1+clamp(finite(data.ShadowSoftness,.2),0,1)*3;
        if(renderer.shadowMap)renderer.shadowMap.enabled=shadowEnabled;
        renderer.toneMappingExposure=Math.pow(2,clamp(finite(data.ExposureCompensation),-4,4));
        const fogStart=clamp(finite(data.FogStart,1000),0,100000),fogEnd=clamp(finite(data.FogEnd,100000),fogStart+1,100001);
        scene.fog=new T.Fog(rgb(data.FogColor,[.75,.82,.9]),fogStart,fogEnd);
        scene.userData.sunDirection=new T.Vector3(...vector(data.sunDirection,[Math.cos(angle),Math.max(.05,Math.sin(angle)),.35])).normalize();
        scene.userData.sunIntensity=sun.intensity;
        scene.userData.lighting={sky:hemisphere.color.clone().multiplyScalar(hemisphere.intensity),ground:hemisphere.groundColor.clone().multiplyScalar(hemisphere.intensity),sun:sun.color.clone().multiplyScalar(sun.intensity),exposure:renderer.toneMappingExposure};
    }
    lighting();
    function frame(data){
        if(destroyed)return;
        // Live preview receipts are immutable JSON. Tools editing a frame
        // in place keep the default behaviour and can resubmit that object.
        if(immutableFrames&&!dirty&&lastFrame&&sameScene(data,lastFrame,mode)){
            lastFrame=data;
            return;
        }
        lastFrame=data;dirty=false;lighting(data.lighting);
        lamps.frame(data.lights);
        editable.begin();
        const now=performance.now(),seen=new Set(),next=new Map();meshBounds=0;skinnedMeshes=0;
        const add=(key,g,p,material,extra={})=>{if(!next.has(key))next.set(key,{geometry:g,part:p,material,entries:[]});next.get(key).entries.push({part:p,...extra});};
        for(const part of (data.parts||[]).slice(0,1800)){
            if(!vector(part.position,null)||!vector(part.size,null))continue;
            seen.add(part.id);const pose=transformOf(part);
            if(tracks.has(part.id))tracks.get(part.id).update(pose,now,part.own?OWN_POSE_BLEND_MS:undefined);else tracks.set(part.id,new PoseTrack(pose,now));
            if(partOpacity(part)<.001)continue;
            const shape=partShape(part),file=part.mesh?.localMesh?editable.get('mesh',data.localMeshes,part.mesh.localMesh):part.mesh?.id?assets.get('mesh',part.mesh.id):null;
            const map=part.mesh?.localTexture?editable.texture(data.localImages,part.mesh.localTexture,'color',!part.mesh.localMesh):part.mesh?.texture?assets.get('texture',part.mesh.texture):null;
            const maps={},pixelated=part.appearance?.pixelated===true;
            if(part.appearance)for(const channel of ['color','normal','roughness','metalness','emissive']){
                const local=part.appearance.localMaps?.[channel],reference=part.appearance[channel+'Map'];
                if(local)maps[channel]=editable.texture(data.localImages,local,channel,!part.mesh?.localMesh,pixelated);
                else if(reference)maps[channel]=assets.get('texture',reference,channel!=='color',pixelated);
            }
            let g=file||geometry[shape]||geometry.box;
            if((part.class==='MeshPart'||part.class==='UnionOperation'||shape==='file')&&!file)meshBounds++;
            if(file?.userData.skinned)skinnedMeshes++;
            const name=materialName(part.material);
            if(!textures.has(name))textures.set(name,materialTexture(name));
            const key=[file?'mesh:'+file.uuid:shape,name,partOpacity(part).toFixed(3),finite(part.reflectance).toFixed(2),part.castShadow!==false,map?.uuid||'',JSON.stringify(part.appearance||null),...Object.values(maps).map(map=>map?.uuid||'')].join('|');
            add(key,g,part,()=>{
                const material=makeMaterial(part,map,textures.get(name),maps);
                if(file?.userData.editable)material.vertexColors=true;
                if(file?.userData.translucent||map?.userData.translucent&&!maps.color){
                    material.transparent=true;material.depthWrite=false;
                }
                return material;
            },{file:!!file});
            let layer=0;
            for(const decal of [...(part.decals||[]),...clothingFaces(part)]){
                const sharp=decal.pixelated===true;
                const texture=decal.localTexture?editable.texture(data.localImages,decal.localTexture,'color',true,sharp):assets.get('texture',decal.texture,false,sharp);if(!texture)continue;
                let uvRect=[1,1,0,0];const repeat=decal.class==='Texture';
                if(decal.crop){const [x,y,w,h]=decal.crop;uvRect=[w/585,h/559,x/585,1-(y+h)/559];}
                else if(repeat){const s=vector(part.size,[1,1,1]),axis=(enumValue(decal.face)??5)%3,u=axis===0?s[2]:s[0],v=axis===1?s[2]:s[1];uvRect=[u/Math.max(.01,finite(decal.tileU,2)),v/Math.max(.01,finite(decal.tileV,2)),0,0];}
                const mapKey=texture.uuid+'|'+JSON.stringify(uvRect)+'|'+repeat;
                const opacity=partOpacity(part)*(1-clamp(finite(decal.transparency),0,1));if(opacity<.001)continue;
                const key='decal|'+mapKey+'|'+opacity.toFixed(3);
                add(key,geometry.decal,part,()=>decalMaterial(texture,opacity,uvRect,repeat),{decal:{...decal,layer:layer++}});
            }
        }
        effects.frame(data,editable,assets);
        editable.end();
        for(const id of tracks.keys())if(!seen.has(id))tracks.delete(id);
        for(const [key,batch] of batches)if(!next.has(key)){scene.remove(batch.mesh);batch.mesh.dispose();batch.mesh.material.dispose();batches.delete(key);}
        for(const [key,nextBatch] of next){
            let batch=batches.get(key);
            if(!batch||batch.mesh.instanceMatrix.count<nextBatch.entries.length||batch.mesh.geometry!==nextBatch.geometry){
                if(batch){scene.remove(batch.mesh);batch.mesh.dispose();batch.mesh.material.dispose();}
                const mesh=new T.InstancedMesh(nextBatch.geometry,lamps.bind(nextBatch.material()),Math.max(4,nextBatch.entries.length));mesh.instanceMatrix.setUsage(T.DynamicDrawUsage);mesh.frustumCulled=false;
                mesh.castShadow=nextBatch.part.castShadow!==false&&!key.startsWith('decal')&&partOpacity(nextBatch.part)>.8;mesh.receiveShadow=true;scene.add(mesh);batch={mesh};batches.set(key,batch);
            }
            batch.entries=nextBatch.entries;batch.mesh.count=batch.entries.length;
            batch.entries.forEach(({part,decal},i)=>{color.copy(rgb(decal?.color||part.color,[.64,.64,.64]));if(!decal&&part.mesh?.vertexColor)color.multiply(new T.Color(...vector(part.mesh.vertexColor,[1,1,1])));batch.mesh.setColorAt(i,color);});batch.mesh.instanceColor.needsUpdate=true;
        }
        const focus=vector(data.focus,null);
        if(focus){const pose=transformOf({position:focus,size:[1,1,1]});if(focusTrack)focusTrack.update(pose,now,OWN_POSE_BLEND_MS);else focusTrack=new PoseTrack(pose,now);}
        else if(!data.parts?.length){focusTrack=null;lastFocus=null;ready=false;}
        if(mode==='script'&&data.camera?.frame?.$cframe){const cf=data.camera.frame.$cframe,pose=transformOf({position:cf.position,frame:data.camera.frame});camera.position.copy(pose.position);camera.quaternion.copy(pose.rotation);camera.fov=clamp(finite(data.camera.fov,70),1,120);camera.updateProjectionMatrix();}
        // Coalesce deliveries between two paints. A resolved texture and a
        // new snapshot arriving together should not upload two matrix sets.
        needsPoses=true;
        request();
    }
    function updatePoses(now){
        needsPoses=false;
        for(const track of tracks.values()){
            track.current=track.view(now);
            if(track.moving(now))needsPoses=true;
        }
        for(const batch of batches.values()){
            batch.entries.forEach(({part,file,decal},i)=>{
                const pose=tracks.get(part.id)?.current;if(!pose)return;offset.set(0,0,0);size.copy(pose.scale);rotation.copy(pose.rotation);
                if(decal){
                    const face=enumValue(decal.face)??5;const q=new T.Quaternion(),half=pose.scale.clone().multiplyScalar(.5);
                    if(face===0){q.setFromAxisAngle(new T.Vector3(0,1,0),Math.PI/2);offset.x=half.x+.005;size.set(pose.scale.z,pose.scale.y,1);}
                    else if(face===3){q.setFromAxisAngle(new T.Vector3(0,1,0),-Math.PI/2);offset.x=-half.x-.005;size.set(pose.scale.z,pose.scale.y,1);}
                    else if(face===1||face===4){q.setFromAxisAngle(new T.Vector3(1,0,0),face===1?-Math.PI/2:Math.PI/2);offset.y=(face===1?1:-1)*(half.y+.005);size.set(pose.scale.x,pose.scale.z,1);}
                    else{if(face===5)q.setFromAxisAngle(new T.Vector3(0,1,0),Math.PI);offset.z=(face===5?-1:1)*(half.z+.005);size.set(pose.scale.x,pose.scale.y,1);}
                    rotation.multiply(q);
                    offset.multiplyScalar(1+(decal.layer||0)*.001);
                    if(decal.graphic)size.multiplyScalar(.8);
                }else if(part.mesh){
                    offset.fromArray(vector(part.mesh.offset));
                    if(file&&part.mesh.localMesh&&part.mesh.localCenter){
                        const extent=vector(part.mesh.size,[1,1,1]),center=vector(part.mesh.localCenter);
                        size.set(pose.scale.x/Math.max(.001,extent[0]),pose.scale.y/Math.max(.001,extent[1]),pose.scale.z/Math.max(.001,extent[2]));
                        offset.set(-center[0]*size.x,-center[1]*size.y,-center[2]*size.z);
                    }else if(file&&part.mesh.class==='MeshPart'){
                        const box=batch.mesh.geometry.boundingBox,extent=box.getSize(new T.Vector3()),center=box.getCenter(new T.Vector3());
                        size.set(pose.scale.x/Math.max(.00001,extent.x),pose.scale.y/Math.max(.00001,extent.y),pose.scale.z/Math.max(.00001,extent.z));offset.sub(center.multiply(size));
                    }else if(file){size.fromArray(vector(part.mesh.scale,[1,1,1]));}
                    else size.multiply(new T.Vector3(...vector(part.mesh.scale,[1,1,1])));
                }
                offset.applyQuaternion(pose.rotation).add(pose.position);matrix.compose(offset,rotation,size);batch.mesh.setMatrixAt(i,matrix);
            });batch.mesh.instanceMatrix.needsUpdate=true;
        }
        if(mode==='follow'&&focusTrack){
            if(focusTrack.moving(now))needsPoses=true;
            const target=focusTrack.view(now).position.clone();target.y+=1.7;
            if(!ready){controls.target.copy(target);camera.position.copy(target).add(new T.Vector3(9,6,14));ready=true;}
            else if(lastFocus){const delta=target.clone().sub(lastFocus);camera.position.add(delta);controls.target.add(delta);}lastFocus=target;
        }
    }
    function release(value){try{value.setAnimationLoop(null);value.dispose();if(!value.getContext?.().isContextLost?.())value.forceContextLoss?.();}catch{}}
    function useSoftware(){
        if(destroyed||renderer.roveBackend==='software')return;const previous=renderer;renderer=createWorldRenderer({forceSoftware:true});
        timer?.dispose();timer=null;renderStats=null;
        shadows?.dispose();shadows=null;
        environment?.dispose();environment=null;pmrem?.dispose();pmrem=null;scene.environment=null;skyLevel=-1;lightingKey='';lighting(lastFrame?.lighting);frames=0;fps=0;last=performance.now();setupRenderer();resize();release(previous);request();
    }
    function draw(time){
        if(destroyed||document.hidden){pending=null;return;}
        if(renderer.roveBackend==='software'&&time-previous<1000/24){
            pending=requestAnimationFrame(draw);
            return;
        }
        previous=time;
        if(dirty&&lastFrame)frame(lastFrame);
        pending=null;
        const now=performance.now();
        if(needsPoses)updatePoses(now);
        if(mode!=='script')controls.update();
        if(needsPoses)request();
        const center=controls.target;
        sun.target.position.copy(center);
        sun.position.copy(center).addScaledVector(scene.userData.sunDirection,140);
        effects.update(camera);
        timer?.begin(now);
        const renderStarted=performance.now();
        try{
            renderer.render(scene,camera);
            const info=renderer.info?.render, cpuFrameMs=performance.now()-renderStarted;
            renderStats={backend:renderer.roveBackend,...(cpuFrameMs>=0&&cpuFrameMs<=1000?{cpuFrameMs}:{}),
                ...(shadows?shadows.counts():info?{drawCalls:info.calls,triangles:info.triangles}:{})};
        }catch(error){if(renderer.roveBackend==='webgl')return useSoftware();throw error;}
        finally{timer?.end();}
        onPresent?.(renderer.domElement);
        frames++;if(now-last>1000){fps=Math.round(frames*1000/(now-last));frames=0;last=now;}
    }
    const gpuCanvas=renderer.roveBackend==='webgl'?renderer.domElement:null,lost=event=>{event.preventDefault();useSoftware();};gpuCanvas?.addEventListener('webglcontextlost',lost);
    controls.addEventListener('change',request);
    document.addEventListener('visibilitychange',request);
    return {frame,async capture(guiRoot,fontCss=''){if(pending!==null)cancelAnimationFrame(pending);pending=null;previous=-Infinity;draw(performance.now());const url=await compositeScreenCapture({worldCanvas:renderer.domElement,guiRoot,fontCss}),prefix='data:image/png;base64,';if(!url.startsWith(prefix)||url.length===prefix.length)throw new Error('The renderer did not produce a PNG');return url.slice(prefix.length);},setMode(value){mode=value;controls.enabled=mode!=='script';lastFocus=null;ready=false;changed();},direction(x,z){const forward=new T.Vector3();camera.getWorldDirection(forward);forward.y=0;forward.normalize();const right=new T.Vector3().crossVectors(forward,camera.up).normalize(),v=right.multiplyScalar(x).addScaledVector(forward,-z);if(v.length()>1)v.normalize();return [v.x,0,v.z];},
        renderMetrics,
        get fps(){return fps;},get backend(){return renderer.roveBackend;},get reducedDetail(){return renderer.truncated===true;},get stats(){return stats();},
        dispose(){
            if(destroyed)return;
            destroyed=true;
            timer?.dispose();timer=null;
            shadows?.dispose();shadows=null;
            if(pending!==null)cancelAnimationFrame(pending);
            controls.removeEventListener('change',request);
            document.removeEventListener('visibilitychange',request);
            gpuCanvas?.removeEventListener('webglcontextlost',lost);observer.disconnect();controls.dispose();effects.dispose();assets.dispose();editable.dispose();for(const batch of batches.values()){batch.mesh.dispose();batch.mesh.material.dispose();}Object.values(geometry).forEach(g=>g.dispose());for(const texture of textures.values())texture?.dispose();environment?.dispose();pmrem?.dispose();sky?.dispose();sun.shadow.dispose();release(renderer);stage.remove();}};
}
