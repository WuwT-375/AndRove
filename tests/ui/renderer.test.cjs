const {test}=require('node:test');
const assert=require('node:assert/strict');
const path=require('node:path');
const Module=require('node:module');
const esbuild=require('../../ui/node_modules/esbuild');
const root=path.resolve(__dirname,'../../ui');
function load(source){const result=esbuild.buildSync({entryPoints:[path.join(root,source)],bundle:true,platform:'node',format:'cjs',write:false,logLevel:'silent'});const module=new Module(path.join(root,'renderer-test.cjs'));module.filename=path.join(root,'renderer-test.cjs');module.paths=Module._nodeModulePaths(root);module._compile(result.outputFiles[0].text,module.filename);return module.exports;}
const {createWorldRenderer,shadowCounter}=load('world-renderer-factory.js');
test('shadow pass counters split scene work and reset when shadows stop',()=>{
    const render={calls:1,triangles:10};
    const original=function(calls,triangles){
        assert.equal(this.enabled,true);
        render.calls+=calls;
        render.triangles+=triangles;
        return calls;
    };
    const shadowMap={enabled:true,render:original};
    const counter=shadowCounter({roveBackend:'webgl',shadowMap,info:{render}});
    assert.equal(shadowMap.render(3,120),3);
    render.calls+=6;
    render.triangles+=200;
    assert.deepEqual(counter.counts(),{drawCalls:7,triangles:210,shadowDrawCalls:3,shadowTriangles:120});
    render.calls=0;render.triangles=0;
    shadowMap.render(0,0);
    render.calls=2;render.triangles=45;
    assert.deepEqual(counter.counts(),{drawCalls:2,triangles:45,shadowDrawCalls:0,shadowTriangles:0});
    counter.dispose();
    assert.equal(shadowMap.render,original);
    assert.equal(shadowCounter({roveBackend:'software'}),null);
});
const {gpuTimer}=load('world-gpu-timer.js');

test('GPU timing never waits for a result, bounds queries, and discards disjoint samples',()=>{
    let active=null, ready=false, disjoint=false, created=0, deleted=0, ns=2250000;
    const gl={
        getExtension:()=>({TIME_ELAPSED_EXT:1,GPU_DISJOINT_EXT:2}),
        QUERY_RESULT_AVAILABLE:3, QUERY_RESULT:4, CURRENT_QUERY:5,
        isContextLost:()=>false, getQuery:()=>active,
        createQuery:()=>++created, deleteQuery:()=>deleted++,
        beginQuery:(_,query)=>{active=query;}, endQuery:()=>{active=null;},
        getParameter:()=>disjoint,
        getQueryParameter:(_,key)=>{
            if(key===3)return ready;
            assert.equal(ready,true);
            return ns;
        }
    };
    const timer=gpuTimer({roveBackend:'webgl',getContext:()=>gl});
    timer.begin(0);timer.end();
    assert.equal(timer.read(),undefined);
    timer.begin(250);timer.end();
    assert.equal(created,1);
    ready=true;
    assert.equal(timer.read(),2.25);
    timer.begin(300);
    assert.equal(created,1);
    timer.begin(500);timer.end();disjoint=true;
    assert.equal(timer.read(),undefined);
    disjoint=false;ns=1e9+1;
    timer.begin(750);timer.end();
    assert.equal(timer.read(),undefined);
    timer.begin(1000);timer.dispose();
    assert.equal(active,null);
    assert.equal(created,4);
    assert.equal(deleted,4);
    timer.begin(1250);
    assert.equal(created,4);
});

test('GPU timing is optional and yields to another active query',()=>{
    assert.equal(gpuTimer({roveBackend:'software'}),null);
    assert.equal(gpuTimer({roveBackend:'webgl',getContext:()=>({getExtension:()=>null})}),null);
    let attempts=0;
    const gl={getExtension:()=>({}),isContextLost:()=>false,getQuery:()=>({}),createQuery:()=>attempts++};
    const timer=gpuTimer({roveBackend:'webgl',getContext:()=>gl});
    timer.begin(0);timer.end();
    assert.equal(attempts,0);
    assert.equal(timer.read(),undefined);
});
const {clipTriangle,rasterTriangle,sampleTexture,packedColor,SoftwareWorldRenderer,channel}=load('software-world-renderer.js');
const THREE=load('node_modules/three/build/three.cjs');
const {partShape,partOpacity,makeMaterial,decalMaterial,materialName,primitiveGeometries,PoseTrack,transformOf}=load('world-appearance.js');
const {clothingFaces}=load('world-clothing.js');
const {WorldAssets}=load('world-assets.js');
const {sameScene}=load('world-frame.js');
class Canvas {
    constructor(gl=null){this.gl=gl;this.calls=[];this.context={createImageData:(w,h)=>({data:new Uint8ClampedArray(w*h*4)}),putImageData:image=>{this.image=image;}};}
    getContext(kind,attributes){this.calls.push({kind,attributes});return kind==='2d'?this.context:this.gl;}
}
const context=()=>({isContextLost:()=>false,getExtension:()=>({loseContext(){this.lost=true;}})});

test('GPU success uses one context and keeps it alive',()=>{
    const canvas=new Canvas(context());let options;
    const gpu={};const renderer=createWorldRenderer({canvasFactory:()=>canvas,webGLFactory:value=>{options=value;return gpu;}});
    assert.equal(renderer,gpu);assert.equal(renderer.roveBackend,'webgl');assert.equal(options.context,canvas.gl);assert.equal(options.stencil,false);assert.equal(canvas.calls.length,1);
});
test('context refusal retries without antialiasing before choosing software',()=>{
    const canvases=[new Canvas(),new Canvas(context())];let options;
    const renderer=createWorldRenderer({canvasFactory:()=>canvases.shift(),webGLFactory:value=>{options=value;return {};}});
    assert.equal(renderer.roveBackend,'webgl');assert.equal(options.antialias,false);assert.equal(options.powerPreference,'low-power');
});
test('both GPU attempts denied automatically yield a fresh Canvas 2D renderer',()=>{
    const made=[];const renderer=createWorldRenderer({canvasFactory:()=>{const canvas=new Canvas();made.push(canvas);return canvas;},webGLFactory:()=>{throw Error('Must not construct without a context');}});
    assert.equal(renderer.roveBackend,'software');assert.equal(made.length,3);assert.equal(made[2].calls[0].kind,'2d');
    renderer.setSize(3840,2160);assert.equal(renderer.width,640);assert.equal(renderer.height,360);renderer.dispose();
});
test('failed GPU construction releases allocated contexts',()=>{
    let losses=0;
    const renderer=createWorldRenderer({canvasFactory:()=>new Canvas({isContextLost:()=>false,getExtension:()=>({loseContext:()=>{losses++;}})}),webGLFactory:()=>{throw Error('Driver failed');}});
    assert.equal(renderer.roveBackend,'software');assert.equal(losses,2);renderer.dispose();
});
test('software override never allocates a GPU context',()=>{
    const canvas=new Canvas();const renderer=createWorldRenderer({forceSoftware:true,canvasFactory:()=>canvas,webGLFactory:()=>{throw Error('GPU must not be requested');}});
    assert.equal(renderer.roveBackend,'software');assert.deepEqual(canvas.calls.map(c=>c.kind),['2d']);renderer.dispose();
});
test('homogeneous clipping handles crossing and fully hidden triangles',()=>{
    assert.deepEqual(clipTriangle([[2,0,0,1],[3,1,0,1],[3,-1,0,1]]),[]);
    const polygon=clipTriangle([[-.5,-.5,-2,1],[.5,-.5,0,1],[0,.5,0,1]]);
    assert.ok(polygon.length>=3);for(const v of polygon)for(let i=0;i<3;i++)assert.ok(v[i]>=-v[3]-1e-8&&v[i]<=v[3]+1e-8);
});
test('depth buffer renders closer faces correctly in either submission order',()=>{
    const triangle=z=>[[2,2,z],[28,2,z],[2,28,z]];
    for(const order of [true,false]){
        const pixels=new Uint32Array(32*32),depth=new Float32Array(32*32);depth.fill(Infinity);
        const draw=(z,color)=>rasterTriangle(triangle(z),32,32,pixels,depth,color);
        if(order){draw(.5,[255,0,0]);draw(-.5,[0,255,0]);}else{draw(-.5,[0,255,0]);draw(.5,[255,0,0]);}
        assert.equal(pixels[10*32+10],packedColor(0,255,0));
    }
});
test('real Three instanced geometry renders pixels without WebGL',()=>{
    const canvas=new Canvas(),renderer=new SoftwareWorldRenderer({canvas});renderer.setSize(160,100);
    const scene=new THREE.Scene();scene.background=new THREE.Color('#a8c6dc');
    const camera=new THREE.PerspectiveCamera(60,1.6,.1,100);camera.position.set(0,0,5);camera.lookAt(0,0,0);
    const mesh=new THREE.InstancedMesh(new THREE.BoxGeometry(2,2,2),new THREE.MeshStandardMaterial(),1);
    mesh.setMatrixAt(0,new THREE.Matrix4());mesh.setColorAt(0,new THREE.Color(1,0,0));scene.add(mesh);
    renderer.render(scene,camera);const pixel=(50*160+80)*4;
    assert.ok(canvas.image.data[pixel]>100);assert.equal(canvas.image.data[pixel+1],0);assert.equal(canvas.image.data[pixel+2],0);
    assert.deepEqual(renderer.info.render,{calls:1,triangles:12});
    renderer.dispose();mesh.geometry.dispose();mesh.material.dispose();
});
test('software rendering bounds triangle work on large scenes',()=>{
    const renderer=new SoftwareWorldRenderer({canvas:new Canvas()});renderer.setSize(32,32);
    const scene=new THREE.Scene(),camera=new THREE.PerspectiveCamera(60,1,.1,100);
    camera.position.set(0,0,5);camera.lookAt(0,0,0);
    const mesh=new THREE.InstancedMesh(new THREE.SphereGeometry(.5,16,12),new THREE.MeshStandardMaterial(),201);
    mesh.frustumCulled=false;
    for(let i=0;i<200;i++)mesh.setMatrixAt(i,new THREE.Matrix4().makeTranslation(1000,0,0));scene.add(mesh);
    mesh.setMatrixAt(200,new THREE.Matrix4());
    renderer.render(scene,camera);
    assert.equal(renderer.truncated,false);
    assert.equal(renderer.info.render.calls,1);
    assert.equal(renderer.info.render.triangles,mesh.geometry.index.count/3);
    for(let i=0;i<200;i++)mesh.setMatrixAt(i,new THREE.Matrix4());
    renderer.render(scene,camera);assert.equal(renderer.truncated,true);
    assert.equal(renderer.info.render.triangles,50000);
    renderer.dispose();mesh.geometry.dispose();mesh.material.dispose();
});

test('software visibility follows parent, layers, material and changing geometry',()=>{
    const renderer=new SoftwareWorldRenderer({canvas:new Canvas()});renderer.setSize(32,32);
    const scene=new THREE.Scene(),camera=new THREE.PerspectiveCamera(60,1,.1,100);
    camera.position.z=5;
    const group=new THREE.Group(),mesh=new THREE.Mesh(new THREE.BoxGeometry(),new THREE.MeshStandardMaterial());
    scene.add(group);group.add(mesh);
    const calls=()=>{renderer.render(scene,camera);return renderer.info.render.calls;};
    assert.equal(calls(),1);
    group.visible=false;assert.equal(calls(),0);group.visible=true;
    mesh.layers.set(1);assert.equal(calls(),0);mesh.layers.set(0);
    mesh.material.visible=false;assert.equal(calls(),0);mesh.material.visible=true;
    mesh.geometry.translate(100,0,0);assert.equal(calls(),0);
    mesh.geometry.translate(-100,0,0);assert.equal(calls(),1);
    mesh.position.z=10;assert.equal(calls(),0);
    mesh.position.z=0;mesh.scale.set(-100,1,1);
    assert.equal(calls(),1);assert.ok(renderer.info.render.triangles>0);
    renderer.dispose();mesh.geometry.dispose();mesh.material.dispose();
});

test('primitive and SpecialMesh enums select the right geometry',()=>{
    assert.equal(partShape({shape:{$enum:{type:'PartType',value:0}}}),'sphere');
    for(const [value,shape] of [[0,'head'],[1,'box'],[2,'wedge'],[3,'sphere'],[4,'verticalCylinder'],[5,'file'],[6,'box']])assert.equal(partShape({mesh:{class:'SpecialMesh',type:{$enum:{value}}}}),shape);
    assert.equal(partShape({class:'CornerWedgePart'}),'corner');
});
test('part alpha and local alpha are preserved instead of one shared translucent value',()=>{
    assert.equal(partOpacity({transparency:.2,localTransparency:.5}),.4);
    assert.equal(partOpacity({transparency:1}),0);
    const a=makeMaterial({transparency:.2,material:1568}),b=makeMaterial({transparency:.8,material:1568});
    assert.equal(a.opacity,.8);assert.ok(Math.abs(b.opacity-.2)<1e-8);assert.equal(a.depthWrite,false);a.dispose();b.dispose();
    assert.equal(materialName({$enum:{name:'Metal',value:1088}}),'Metal');assert.equal(materialName('unbounded custom name'),'Plastic');
});
test('wedge hulls have finite normals and stay in their unit bounds',()=>{
    const geometries=primitiveGeometries();
    for(const name of ['wedge','corner']){const g=geometries[name];g.computeBoundingBox();assert.deepEqual(g.boundingBox.min.toArray(),[-.5,-.5,-.5]);assert.deepEqual(g.boundingBox.max.toArray(),[.5,.5,.5]);assert.ok(Array.from(g.attributes.normal.array).every(Number.isFinite));}
    Object.values(geometries).forEach(g=>g.dispose());
});
test('render poses interpolate translation and quaternion without modifying snapshots',()=>{
    const a={position:{$vector3:[0,0,0]},size:{$vector3:[1,1,1]}},b={position:{$vector3:[10,0,0]},size:{$vector3:[1,1,1]}};
    const track=new PoseTrack(transformOf(a),0);track.update(transformOf(b),100);
    assert.equal(track.sample(150).position.x,5);assert.equal(track.sample(250).position.x,10);
    assert.deepEqual(a.position.$vector3,[0,0,0]);assert.deepEqual(b.position.$vector3,[10,0,0]);
    track.update(transformOf({position:[200,0,0]}),300);assert.equal(track.sample(300).position.x,200);
});
test('the local pose can catch up sooner after a gap between samples',()=>{
    const start=transformOf({position:[0,0,0]}),end=transformOf({position:[10,0,0]});
    const local=new PoseTrack(start,0),remote=new PoseTrack(start,0);
    local.update(end,200,100);remote.update(end,200);
    assert.equal(local.sample(250).position.x,5);
    assert.equal(local.sample(300).position.x,10);
    assert.ok(remote.sample(300).position.x<10);
    assert.equal(remote.sample(380).position.x,10);
});
test('settled poses reuse their source and a moving view never aliases returned snapshots',()=>{
    const start=transformOf({position:[1,3,5]}),end=transformOf({position:[11,6,7]});
    const track=new PoseTrack(start,0);
    assert.equal(track.view(40),start);
    track.update(end,100);
    const mid=track.sample(150),scratch=track.view(150);
    assert.equal(scratch,track.view(175));
    assert.equal(mid.position.x,6);assert.equal(scratch.position.x,8.5);
    assert.equal(track.view(205),end);
    track.sample(215).position.x=0;
    assert.equal(track.view(300).position.x,11);
    track.update(start,400);track.update(end,480);
    const interrupted=track.view(480).position.x;
    assert.ok(interrupted>1&&interrupted<11);
    assert.equal(track.view(520).position.x,(interrupted+11)/2);
});
test('GUI-only samples can be skipped without suppressing a world change',()=>{
    const scene={sequence:1,parts:[{id:'p',size:[2,1,4],mesh:{offset:[0,0,0]}}],
        gui:[{text:'a'}],camera:{fov:65},localImages:{i:'pixels'},localMeshes:{m:'mesh'},
        effects:[{kind:'gui',data:'a'},{kind:'beam',data:'a'}],lights:[{angle:22}],
        focus:[1,2,3],lighting:{ClockTime:14}};
    const copy=()=>JSON.parse(JSON.stringify(scene));
    const next=copy();next.sequence++;next.gui[0].text='b';next.effects.shift();
    assert.ok(sameScene(scene,next,'script'));
    for(const edit of [
        s=>s.camera.fov++,s=>s.focus[0]++,s=>s.lighting.ClockTime--,s=>s.lights[0].angle++,
        s=>s.effects[1].data+='x',s=>s.localImages.i+='x',s=>delete s.localMeshes.m,
        s=>s.parts[0].mesh.offset[1]++,s=>s.parts[0].color=[1,1,0],s=>s.parts.pop(),
    ]){
        const draft=copy();edit(draft);
        assert.equal(sameScene(scene,draft,'script'),false,String(edit));
        assert.equal(sameScene(draft,scene,'script'),false,String(edit));
    }
    assert.ok(sameScene(scene,{...scene,camera:{fov:78}},'follow'));
});
test('classic clothing maps front torso and both limbs to different template regions',()=>{
    const torso=clothingFaces({characterPart:'Torso',clothing:{shirt:'shirt',pants:'pants',graphic:'graphic'}});
    assert.equal(torso.length,13);assert.deepEqual(torso.find(d=>d.face===5&&d.texture==='shirt').crop,[231,74,128,128]);
    const right=clothingFaces({characterPart:'Right Arm',clothing:{shirt:'shirt'}}),left=clothingFaces({characterPart:'Left Arm',clothing:{shirt:'shirt'}});
    assert.notDeepEqual(right.find(d=>d.face===5).crop,left.find(d=>d.face===5).crop);
    assert.deepEqual(clothingFaces({characterPart:'UpperTorso',clothing:{shirt:'shirt'}}),[]);
});
test('software rasterizer applies texture UVs, alpha, and clothing crop transforms',()=>{
    const pixels=new Uint32Array(16*16),depth=new Float32Array(16*16);depth.fill(Infinity);
    const map={image:{width:2,height:1,data:new Uint8Array([255,0,0,255,0,255,0,255])},repeat:{x:.5,y:1},offset:{x:.75,y:0},flipY:true};
    rasterTriangle([[0,0,0,1,0,0],[16,0,0,1,0,0],[0,16,0,1,0,0]],16,16,pixels,depth,[255,255,255],1,map);
    assert.equal(pixels[2*16+2],packedColor(0,255,0));
    depth.fill(Infinity);map.image.data[7]=0;pixels.fill(packedColor(0,0,255));
    rasterTriangle([[0,0,0,1,0,0],[16,0,0,1,0,0],[0,16,0,1,0,0]],16,16,pixels,depth,[255,255,255],1,map);
    assert.equal(pixels[2*16+2],packedColor(0,0,255));
});
test('software textures filter between texels in linear color and clamp their edges',()=>{
    const map={image:{width:2,height:1,data:new Uint8Array([255,0,0,255,0,255,0,255])}};
    assert.deepEqual(sampleTexture(map,.5,.5),[.5,.5,0,1]);
    assert.deepEqual(sampleTexture(map,0,.5),[1,0,0,1]);
    map.wrapS=1000;assert.deepEqual(sampleTexture(map,0,.5),[.5,.5,0,1]);
});
test('pixelated sampling keeps sharp boundaries, mask values, orientation and repetition',()=>{
    const sharp={image:{width:2,height:2,data:new Uint8Array([
        255,0,0,255,0,255,0,255, 0,0,255,255,128,32,16,64])},magFilter:THREE.NearestFilter};
    assert.deepEqual(sampleTexture(sharp,.49,.49),[1,0,0,1]);
    assert.deepEqual(sampleTexture(sharp,.51,.49),[0,1,0,1]);
    assert.equal(sampleTexture(sharp,1,1,null,true),128/255);
    assert.equal(sampleTexture(sharp,.9,.9)[3],64/255);
    sharp.wrapS=THREE.RepeatWrapping;sharp.flipY=true;
    assert.deepEqual(sampleTexture(sharp,1.2,.1),[0,0,1,1]);
    assert.deepEqual(sampleTexture(sharp,-.2,.9),[0,1,0,1]);
    assert.deepEqual(sampleTexture({...sharp,magFilter:THREE.LinearFilter},.5,.9),[.5,.5,0,1]);
});
test('an emissive mask with more texels than the pixelated color map follows the color grid',()=>{
    const make=data=>({image:{width:data.length,height:1,data:new Uint8Array(data.flatMap(r=>[r,255,255,255]))},
        magFilter:THREE.NearestFilter});
    const map=make([255,255]),mask=make([0,255,0,255,0,255]);
    const pixels=new Uint32Array(16*16),depth=new Float32Array(16*16);
    const surface={tint:[1,1,1],light:[0,0,0],mask,emissive:[0,1,0],overlay:true,pixelated:true};
    const at=u=>{
        depth.fill(Infinity);pixels.fill(0);
        rasterTriangle([[0,0,0,1,u,0],[16,0,0,1,u,0],[0,16,0,1,u,0]],16,16,
            pixels,depth,[255,255,255],1,map,surface);
        return pixels[2*16+2];
    };
    for(const u of [0,.1,.3,.49])assert.equal(at(u),packedColor(0,255,0));
    for(const u of [.51,.65,.85,1])assert.equal(at(u),packedColor(0,0,0));
    surface.pixelated=false;
    mask.magFilter=map.magFilter=THREE.LinearFilter;
    assert.equal(at(0),packedColor(0,0,0));
    assert.equal(at(1),packedColor(0,255,0));
});
test('software sRGB matches direct encoding across dark gradients and rounding boundaries',()=>{
    const encode=v=>Math.round(Math.max(0,Math.min(1,v<=.0031308?12.92*v:1.055*v**(1/2.4)-.055))*255);
    for(let i=-1;i<=65536;i++){
        const v=i/65535;
        assert.equal(channel(v),encode(v));
    }
    for(let n=0;n<255;n++){
        const u=(n+.5)/255,boundary=u<=.04045?u/12.92:((u+.055)/1.055)**2.4;
        for(const delta of [-1e-10,1e-10])assert.equal(channel(boundary+delta),encode(boundary+delta));
    }
});
test('SurfaceAppearance uses its PBR maps and preserves the part under overlay alpha',()=>{
    const texture=new THREE.DataTexture(new Uint8Array([255,0,0,0]),1,1);
    const maps={color:texture,normal:texture,roughness:texture,metalness:texture};
    const overlay=makeMaterial({appearance:{alphaMode:0,color:{$color3:[1,1,1]}}},null,null,maps);
    assert.equal(overlay.normalMap,texture);assert.equal(overlay.roughness,1);assert.equal(overlay.metalness,1);
    assert.equal(overlay.transparent,false);assert.equal(overlay.alphaTest,0);
    const pixels=new Uint32Array(16*16),depth=new Float32Array(16*16);depth.fill(Infinity);
    const triangle=[[0,0,0,1,0,0],[16,0,0,1,0,0],[0,16,0,1,0,0]];
    rasterTriangle(triangle,16,16,pixels,depth,[0,0,255],1,texture,{tint:[1,1,1],light:[1,1,1],overlay:true});
    assert.equal(pixels[2*16+2],packedColor(0,0,255));assert.equal(depth[2*16+2],0);
    const cutout=makeMaterial({appearance:{alphaMode:1}},null,null,maps);assert.equal(cutout.transparent,true);
    pixels.fill(0);depth.fill(Infinity);
    rasterTriangle(triangle,16,16,pixels,depth,[0,0,255],1,texture,{tint:[1,1,1],light:[1,1,1],overlay:false});
    assert.equal(pixels[2*16+2],0);assert.equal(depth[2*16+2],Infinity);
    overlay.dispose();cutout.dispose();texture.dispose();
});
test('software scene lighting respects a dark environment and colored ambient light',()=>{
    const canvas=new Canvas(),renderer=new SoftwareWorldRenderer({canvas});renderer.setSize(80,80);
    const scene=new THREE.Scene(),camera=new THREE.PerspectiveCamera(60,1,.1,100);camera.position.z=5;
    const mesh=new THREE.Mesh(new THREE.BoxGeometry(2,2,2),new THREE.MeshStandardMaterial());scene.add(mesh);
    scene.userData.lighting={sky:new THREE.Color(0,0,0),ground:new THREE.Color(0,0,0),sun:new THREE.Color(0,0,0),exposure:1};
    renderer.render(scene,camera);const i=(40*80+40)*4;assert.deepEqual([...canvas.image.data.slice(i,i+3)],[0,0,0]);
    scene.userData.lighting.sky.setRGB(1,0,0);scene.userData.lighting.ground.setRGB(1,0,0);
    renderer.render(scene,camera);assert.deepEqual([...canvas.image.data.slice(i,i+3)],[255,0,0]);
    renderer.dispose();mesh.geometry.dispose();mesh.material.dispose();
});
test('visual assets deduplicate loads and contain failures without retry storms',async()=>{
    let calls=0,finish;const loaded=new Promise(resolve=>finish=resolve);
    const assets=new WorldAssets(async()=>{calls++;await loaded;throw Error('Unavailable');});
    for(let i=0;i<20;i++)assets.get('mesh','rbxassetid://1');assert.equal(calls,1);finish();
    await new Promise(resolve=>setImmediate(resolve));assert.equal(assets.stats.failed,1);assets.get('mesh','rbxassetid://1');assert.equal(calls,1);assets.dispose();
});
test('transient visual loads wake a static scene, deduplicate and cancel on disposal',async t=>{
    const timers=new Map(),origSet=global.setTimeout,origClear=global.clearTimeout;
    let next=0,calls=0,changes=0;
    global.setTimeout=(fn,ms)=>{timers.set(++next,{fn,ms});return next;};
    global.clearTimeout=id=>timers.delete(id);
    t.after(()=>{global.setTimeout=origSet;global.clearTimeout=origClear;});
    const assets=new WorldAssets(async()=>{calls++;throw Error('busy');},()=>{changes++;});
    const read=()=>assets.get('mesh','rbxassetid://10');
    read();await new Promise(setImmediate);
    assert.equal(calls,1);assert.equal(changes,1);
    read();assert.equal(calls,1);
    const [[id,task]]=timers;timers.delete(id);assert.equal(task.ms,2000);
    task.fn();assert.equal(changes,2);
    read();read();await new Promise(setImmediate);
    assert.equal(calls,2);assert.equal(timers.size,1);
    assert.equal([...timers.values()][0].ms,4000);
    assets.dispose();assert.equal(timers.size,0);
});
test('color, normal and sharp views share one visual asset decode and retire all samplers',async t=>{
    const origDocument=global.document,origBitmap=global.createImageBitmap;
    t.after(()=>{global.document=origDocument;global.createImageBitmap=origBitmap;});
    let loads=0,closed=0,disposed=0;
    const data=new Uint8ClampedArray([12,25,201,255,19,250,4,255]);
    global.createImageBitmap=async()=>({width:2,height:1,close(){closed++;}});
    global.document={createElement:()=>({getContext:()=>({drawImage(){},getImageData:()=>({data})})})};
    const assets=new WorldAssets(async()=>{loads++;return {data:'AAAA',mime:'image/png'};},()=>{},{anisotropy:4});
    const read=(linear,sharp)=>assets.get('texture','paint',linear,sharp);
    for(const linear of [false,true])for(const sharp of [false,true])assert.equal(read(linear,sharp),null);
    await new Promise(resolve=>setImmediate(resolve));
    const textures=new Set();
    for(const linear of [false,true])for(const sharp of [false,true]){
        const texture=read(linear,sharp);
        assert.equal(read(linear,sharp),texture);
        assert.equal(texture.image.data,data);
        assert.equal(texture.colorSpace,linear?THREE.NoColorSpace:THREE.SRGBColorSpace);
        assert.equal(texture.magFilter,sharp?THREE.NearestFilter:THREE.LinearFilter);
        assert.equal(texture.anisotropy,sharp?1:4);
        assert.equal(texture.generateMipmaps,!sharp);
        texture.addEventListener('dispose',()=>disposed++);
        textures.add(texture);
    }
    assert.equal(textures.size,4);assert.equal(loads,1);assert.equal(closed,1);
    assert.equal(assets.stats.ready,1);assert.equal(assets.bytes,data.byteLength);
    assets.dispose();assets.dispose();
    assert.equal(disposed,4);assert.equal(assets.bytes,0);
    assert.equal(read(false,false),null);assert.equal(loads,1);
});
test('the viewer releases decoded bitmaps on canvas failures and skips over-budget readback',async t=>{
    const origDocument=global.document,origBitmap=global.createImageBitmap;
    t.after(()=>{global.document=origDocument;global.createImageBitmap=origBitmap;});
    let closed=0,canvases=0;
    global.createImageBitmap=async()=>({width:1024,height:1024,close(){closed++;}});
    global.document={createElement:()=>{canvases++;throw Error('no canvas');}};
    const assets=new WorldAssets(async()=>({data:'AAAA',mime:'image/png'}));
    const settle=()=>new Promise(resolve=>setImmediate(resolve));
    assets.get('texture','broken');
    await settle();
    assert.equal(assets.stats.failed,1);assert.equal(closed,1);assert.equal(canvases,1);
    assets.bytes=62*1024*1024;
    assets.get('texture','too-large');
    await settle();
    assert.equal(assets.stats.failed,2);assert.equal(closed,2);assert.equal(canvases,1);
    assets.dispose();
});
test('clothing faces share image memory while retaining independent UV rectangles',()=>{
    const texture=new THREE.DataTexture(new Uint8Array([255,255,255,255]),1,1);
    const front=decalMaterial(texture,1,[.2,.4,.1,.3]),back=decalMaterial(texture,1,[.2,.4,.6,.3]);
    assert.equal(front.map,texture);assert.equal(back.map,texture);
    assert.notDeepEqual(front.userData.uvRect,back.userData.uvRect);
    const shader={uniforms:{},vertexShader:'#include <common>\n#include <uv_vertex>',fragmentShader:'#include <map_fragment>'};
    const tiled=decalMaterial(texture,1,[4,3,0,0],true);tiled.onBeforeCompile(shader);
    assert.deepEqual(shader.uniforms.roveUvRect.value.toArray(),[4,3,0,0]);
    assert.match(shader.fragmentShader,/fract\(vMapUv\)/);
    front.dispose();back.dispose();tiled.dispose();texture.dispose();
});

const {EditableAssets}=load('world-editable.js');
function editableTriangle(offset=0){
    const block=Buffer.alloc(108);
    [[-1,-1],[1,-1],[0,1]].forEach(([x,y],i)=>{
        [x+offset,y,0, 0,0,1, (x+1)/2,(1-y)/2].forEach((n,j)=>block.writeFloatLE(n,36*i+j*4));
        block.set([0,255,0,255],36*i+32);
    });
    return block.toString('base64');
}
test('editable packet renders green pixels, reuses a shared geometry, and disposes edits and removals',()=>{
    const assets=new EditableAssets(),id='local:editable:9',data={[id]:editableTriangle()};
    assets.begin();
    const g=assets.get('mesh',data,id);
    assert.equal(g,assets.get('mesh',{...data},id));
    assert.deepEqual(g.boundingBox.min.toArray(),[-1,-1,0]);
    assert.equal(g.attributes.uv.getY(2),0);
    assert.equal(g.attributes.normal.getZ(2),1);
    assert.equal(g.attributes.color.getY(0),1);
    assets.end();
    const canvas=new Canvas(),renderer=new SoftwareWorldRenderer({canvas});
    renderer.setSize(64,64);
    const scene=new THREE.Scene(),camera=new THREE.PerspectiveCamera(60,1,.1,100);
    camera.position.set(0,0,4);camera.lookAt(0,0,0);
    const mat=makeMaterial({});mat.vertexColors=true;
    const mesh=new THREE.InstancedMesh(g,mat,1);
    mesh.setMatrixAt(0,new THREE.Matrix4());mesh.setColorAt(0,new THREE.Color(1,1,1));scene.add(mesh);
    renderer.render(scene,camera);
    const pixel=(32*64+32)*4;
    assert.equal(canvas.image.data[pixel],0);assert.ok(canvas.image.data[pixel+1]>130);assert.equal(canvas.image.data[pixel+2],0);
    renderer.dispose();mesh.dispose();mat.dispose();
    let disposed=0;
    g.addEventListener('dispose',()=>disposed++);
    assets.begin();assert.equal(assets.get('mesh',data,id),g);assets.end();
    assert.equal(disposed,0);
    assets.begin();
    const replacement=assets.get('mesh',{[id]:editableTriangle(2)},id);
    assets.end();
    assert.equal(disposed,1);assert.notEqual(g,replacement);assert.equal(replacement.boundingBox.min.x,1);
    replacement.addEventListener('dispose',()=>disposed++);
    assets.begin();assets.end();
    assert.equal(disposed,2);assert.equal(assets.entries.size,0);
    for(const packet of ['AAAA','?'.repeat(144),'x'.repeat(448*1024+1),editableTriangle(NaN),editableTriangle(Infinity)]){
        assert.equal(assets.get('mesh',{[id]:packet},id),null);
    }
    assert.equal(assets.get('mesh',{'rbxassetid://9':data[id]},'rbxassetid://9'),null);
    assets.dispose();
});

test('local texture replacements close stale decodes and never revive retired entries',async t=>{
    const waiting=[],closed=[];
    let changes=0;
    const assets=new EditableAssets(()=>changes++),id='local:editable:3';
    const packet='iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+x5ZkAAAAASUVORK5CYII=';
    const first={[id]:packet},second={[id]:packet.replace('8/x8','8zw8')};
    const origDocument=global.document,origBitmap=global.createImageBitmap;
    t.after(()=>{global.document=origDocument;global.createImageBitmap=origBitmap;});
    global.createImageBitmap=async blob=>new Promise(resolve=>{
        assert.equal(blob.type,'image/png');
        waiting.push(i=>resolve({width:1,height:1,close:()=>closed.push(i)}));
    });
    global.document={createElement:()=>({getContext:()=>({drawImage(){},getImageData:()=>({data:new Uint8ClampedArray([20,30,40,255])})})})};
    const tick=()=>new Promise(resolve=>setImmediate(resolve));
    assets.begin();
    assert.equal(assets.get('image',first,id),null);
    assert.equal(assets.get('image',second,id),null);
    assert.equal(waiting.length,1);
    assets.end();
    waiting.shift()(1);await tick();
    assert.deepEqual(closed,[1]);assert.equal(changes,0);
    waiting.shift()(2);await tick();
    assert.deepEqual(closed,[1,2]);assert.equal(changes,1);
    const map=assets.get('image',second,id);
    assert.deepEqual([...map.image.data],[20,30,40,255]);
    assert.equal(map.flipY,false);assert.equal(assets.bytes,4);
    const mask=assets.texture(second,id,'roughness');
    assert.equal(mask,assets.texture(second,id,'metalness'));
    assert.equal(mask,assets.texture(second,id,'emissive'));
    assert.equal(mask.image.data,map.image.data);
    const normal=assets.texture(second,id,'normal');
    assert.equal(normal.colorSpace,THREE.NoColorSpace);
    assert.equal(normal.image.data,map.image.data);
    assert.equal(normal,mask);
    const decal=assets.texture(second,id,'color',true);
    assert.equal(decal.flipY,true);assert.equal(map.flipY,false);
    assert.equal(decal.image.data,map.image.data);
    const sharp=assets.texture(second,id,'color',false,true);
    assert.equal(sharp.image.data,map.image.data);
    assert.notEqual(sharp,map);
    assert.equal(sharp,assets.texture(second,id,'color',false,true));
    assert.equal(map.magFilter,THREE.LinearFilter);
    assert.equal(sharp.magFilter,THREE.NearestFilter);
    assert.equal(sharp.minFilter,THREE.NearestFilter);
    assert.equal(assets.bytes,4);
    const mat=makeMaterial({appearance:{emissiveStrength:2,emissiveTint:{$color3:[0,1,0]}}},null,null,{emissive:mask,roughness:mask,normal});
    assert.equal(mat.emissiveMap,mask);assert.equal(mat.emissiveIntensity,2);
    assert.deepEqual(mat.emissive.toArray(),[0,1,0]);
    mat.dispose();
    let variants=0;
    for(const v of [decal,mask,sharp])v.addEventListener('dispose',()=>variants++);
    let released=false;map.addEventListener('dispose',()=>released=true);
    assets.get('image',first,id);
    assets.dispose();assert.equal(released,true);
    assert.equal(variants,3);
    waiting.shift()(3);await tick();
    assert.equal(changes,1);assert.equal(assets.bytes,0);assert.deepEqual(closed,[1,2,3]);
});

test('compact indexed meshes keep seam records, signed normals and alpha and reject invalid indices',()=>{
    const packet=Buffer.alloc(44+18*4+2*6),id='local:editable:80';
    packet.writeUInt16LE(4,0);packet.writeUInt16LE(6,2);
    [-1,1, -2,2, 0,0, 0,2, -.5,1.5].forEach((v,i)=>packet.writeFloatLE(v,4+4*i));
    for(let i=0;i<4;i++){
        const offset=44+i*18;
        packet.writeUInt16LE(i===1?65535:0,offset);
        packet.writeUInt16LE(i===2?65535:0,offset+2);
        packet.writeUInt16LE(i===3?65535:0,offset+6);
        packet.writeInt16LE(i===3?-32767:0,offset+10);
        packet.writeInt16LE(i===3?32767:0,offset+12);
        packet.set([0,255,0,i===3?128:255],offset+14);
    }
    [0,1,2,3,2,1].forEach((i,j)=>packet.writeUInt16LE(i,116+2*j));
    const assets=new EditableAssets();
    const decode=()=>assets.get('mesh',{[id]:'i1:'+packet.toString('base64')},id);
    const g=decode(),{position,normal,color,uv}=g.attributes;
    assert.equal(g.index.count,6);assert.equal(position.count,4);
    assert.equal(position.getX(3),position.getX(0));assert.equal(uv.getX(3),2);
    assert.equal(uv.getX(0),0);assert.equal(uv.getY(3),-.5);
    assert.equal(normal.getZ(3),-1);assert.equal(normal.getZ(0),1);
    assert.equal(g.userData.translucent,true);assert.ok(Math.abs(color.getW(3)-128/255)<1e-6);
    packet.writeUInt16LE(4,116);assert.equal(decode(),null);
    packet.writeUInt16LE(0,116);packet.writeUInt16LE(60000,2);assert.equal(decode(),null);
    packet.writeUInt16LE(6,2);packet.writeFloatLE(NaN,4);assert.equal(decode(),null);
    assets.dispose();
});

test('continuous texture edits make progress with one decode at a time and end on the latest pixels',async t=>{
    const waiting=[],closed=[],updates=[];
    const id='local:editable:5';
    const sample='iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+x5ZkAAAAASUVORK5CYII=';
    const frame=i=>({[id]:sample.replace('8/x8','8/'+String(i).padStart(2,'0'))});
    const origDocument=global.document,origBitmap=global.createImageBitmap;
    t.after(()=>{global.document=origDocument;global.createImageBitmap=origBitmap;});
    global.createImageBitmap=()=>new Promise(resolve=>waiting.push(i=>resolve({
        width:1,height:1,index:i,close(){closed.push(i);}
    })));
    global.document={createElement:()=>({getContext:()=>{
        let pixel;
        return {drawImage(b){pixel=b.index;},getImageData:()=>({data:new Uint8ClampedArray([pixel,0,0,255])})};
    }})};
    const assets=new EditableAssets(()=>updates.push(assets.entries.get('image:'+id).value.image.data[0]));
    const tick=()=>new Promise(resolve=>setImmediate(resolve));
    assets.get('image',frame(0),id);
    for(let i=1;i<=8;i++){
        assets.get('image',frame(i),id);
        assert.equal(waiting.length,1);
        waiting.shift()(i-1);
        await tick();
    }
    const intermediate=updates.length;
    waiting.shift()(8);await tick();
    assert.ok(intermediate>=2,'painting froze until all edits stopped');
    assert.equal(updates.at(-1),8);
    assert.deepEqual(updates,[...new Set(updates)].sort((a,b)=>a-b));
    assert.deepEqual(closed,[0,1,2,3,4,5,6,7,8]);
    assert.equal(assets.bytes,4);
    assets.dispose();
    assert.equal(assets.bytes,0);
});

test('software and shader paths keep emissive lighting under the mask, multiplied by tint and albedo',()=>{
    const canvas=new Canvas(),renderer=new SoftwareWorldRenderer({canvas});renderer.setSize(120,120);
    const camera=new THREE.OrthographicCamera(-1,1,1,-1,.1,10);camera.position.z=2;
    const scene=new THREE.Scene();
    scene.userData.lighting={sky:new THREE.Color(0,0,0),ground:new THREE.Color(0,0,0),sun:new THREE.Color(0,0,0),exposure:1};
    const mask=new THREE.DataTexture(new Uint8Array([0,0,0,255,128,128,128,255,255,255,255,255]),3,1);
    mask.magFilter=mask.minFilter=THREE.LinearFilter;
    const color=new THREE.DataTexture(new Uint8Array([255,255,255,255]),1,1);
    const geometry=new THREE.PlaneGeometry(2,2);
    for(const hasColor of [false,true]){
        const material=makeMaterial({appearance:{emissiveStrength:1,emissiveTint:{$color3:[0,1,0]}}},null,null,
            {emissive:mask,color:hasColor?color:null});
        const part=new THREE.Mesh(geometry,material);
        scene.add(part);
        renderer.render(scene,camera);
        const pixel=x=>[...canvas.image.data.slice((60*120+x)*4,(60*120+x)*4+3)];
        assert.deepEqual(pixel(8),[0,0,0]);
        assert.deepEqual(pixel(112),[0,255,0]);
        const half=pixel(60);
        assert.ok(half[1]>=185&&half[1]<194,JSON.stringify(half));
        assert.equal(half[0]+half[2],0);
        if(hasColor)color.image.data[1]=0;else material.color.setRGB(1,0,1);
        renderer.render(scene,camera);
        assert.deepEqual(pixel(112),[0,0,0]);
        const shader={uniforms:{},fragmentShader:'#include <common>\n#include <map_fragment>\n#include <color_fragment>\n#include <emissivemap_fragment>'};
        material.onBeforeCompile(shader);
        assert.match(shader.fragmentShader,/totalEmissiveRadiance\s*\*=\s*diffuseColor\.rgb/);
        scene.remove(part);material.dispose();
    }
    geometry.dispose();color.dispose();mask.dispose();renderer.dispose();
});
