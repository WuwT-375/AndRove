const {test}=require('node:test');
const assert=require('node:assert/strict');
const path=require('node:path');
const Module=require('node:module');
const esbuild=require('../../ui/node_modules/esbuild');
const root=path.resolve(__dirname,'../../ui');
function load(source){const result=esbuild.buildSync({entryPoints:[path.join(root,source)],bundle:true,platform:'node',format:'cjs',write:false,logLevel:'silent'});const module=new Module(path.join(root,'renderer-test.cjs'));module.filename=path.join(root,'renderer-test.cjs');module.paths=Module._nodeModulePaths(root);module._compile(result.outputFiles[0].text,module.filename);return module.exports;}
const {WorldEffects}=load('world-effects.js');
const {effectPacket}=load('effect-data.ts');
const {rasterTriangle,packedColor}=load('software-world-renderer.js');
const T=load('node_modules/three/build/three.cjs');

function sprite(count=1,edit=()=>{}) {
    const bytes=Buffer.alloc(count*44);
    for(let n=0;n<count;n++){
        const o=n*44;
        bytes.writeFloatLE(n*3,o);
        bytes.writeFloatLE(1,o+12);
        bytes.writeFloatLE(2,o+24);
        bytes.writeFloatLE(4,o+28);
        bytes.set([255,128,32,255],o+36);
    }
    edit(bytes);
    return {kind:'particles',id:'s',count,data:bytes.toString('base64')};
}
function edge() {
    const bytes=Buffer.alloc(64);
    for(let i=0;i<2;i++){
        bytes.writeFloatLE(i*2,i*32);bytes.writeFloatLE(.5,i*32+16);bytes.writeFloatLE(i*2+.25,i*32+24);
        bytes.set([255,45,22,255],i*32+28);
    }
    return {id:'r',kind:'beam',count:2,data:bytes.toString('base64')};
}

test('effect packets reject unknown types, truncation, excess counts, invalid grids, NaNs and negative sizes',()=>{
    const good=sprite();
    assert.equal(effectPacket(good).byteLength,44);
    assert.equal(effectPacket(edge()).byteLength,64);
    const bad=[null,{}, {...good,kind:'other'}, {...good,count:257}, {...good,count:.5}, {...good,grid:[17,1]},
        {...good,data:good.data.slice(0,-1)}, {...good,data:'+'.repeat(60)}, {...edge(),count:1},
        sprite(1,b=>b.writeFloatLE(Infinity,8)), sprite(1,b=>b.writeFloatLE(NaN,32)),
        sprite(1,b=>b.writeFloatLE(-2,24)),sprite(1,b=>b[41]=1)];
    for(const item of bad)assert.equal(effectPacket(item),null);
});
test('a stationary camera reuses parsed packets and vertex buffers, including after a burst shrinks',()=>{
    const scene=new T.Scene(),fx=new WorldEffects(scene),camera=new T.PerspectiveCamera();
    const first=sprite(3);
    fx.frame({effects:[first]});fx.update(camera);
    const mesh=scene.children[0],g=mesh.geometry,xyz=g.attributes.position;
    const version=xyz.version;
    assert.deepEqual([...xyz.array.slice(0,6)],[-1,2,0,-1,-2,0]);
    assert.equal(g.drawRange.count,18);
    assert.equal(g.userData.capacity,4);
    fx.frame({effects:[{...first}]});fx.update(camera);
    assert.equal(xyz.version,version);
    camera.rotation.y=Math.PI/2;
    fx.update(camera);
    assert.ok(Math.abs(xyz.getZ(0)-1)<1e-6);
    assert.ok(xyz.version>version);
    fx.frame({effects:[sprite(1)]});fx.update(camera);
    assert.equal(g.drawRange.count,6);
    assert.equal(g.userData.activeVertices,4);
    assert.equal(mesh.geometry,g);
    let freed=0;
    g.addEventListener('dispose',()=>freed++);
    mesh.material.addEventListener('dispose',()=>freed++);
    fx.frame({});
    assert.equal(scene.children.length,0);
    assert.equal(freed,2);
    fx.dispose();assert.equal(freed,2);
});

test('ribbon UVs, velocity-facing particles and flipbook transitions do not mutate a shared texture',()=>{
    const scene=new T.Scene(),fx=new WorldEffects(scene),camera=new T.PerspectiveCamera();
    const texture=new T.DataTexture(),editable={texture:()=>texture};
    texture.flipY=true;let freed=false;
    texture.addEventListener('dispose',()=>freed=true);
    const p=sprite(1,b=>b.set([1,2,128],40));
    const group=[{...edge(),localTexture:'map'},{...p,localTexture:'map',grid:[2,2],orientation:2,blend:.65}];
    fx.frame({effects:group},editable);fx.update(camera);
    const [strip,s]=scene.children;
    assert.equal(strip.geometry.attributes.uv.getX(2),2.25);
    assert.equal(strip.geometry.attributes.position.getY(0),.5);
    assert.equal(s.material.map,strip.material.map);
    assert.equal(texture.wrapS,T.ClampToEdgeWrapping);
    assert.equal(s.material.userData.effect.emission.value,.65);
    const {position,uv,cellBlend}=s.geometry.attributes;
    assert.equal(position.getX(0),2);
    assert.equal(uv.getX(0),.5);assert.equal(uv.getY(0),1);
    assert.equal(cellBlend.getX(0),-.5);
    assert.equal(cellBlend.getY(0),-.5);
    assert.ok(Math.abs(cellBlend.getZ(0)-128/255)<1e-6);
    fx.dispose();assert.equal(freed,false);
});

test('software effects add light, blend flipbook cells and respect solid depth without writing depth',()=>{
    const v=[[0,0,0,1,.25,.5],[4,0,0,1,.25,.5],[0,4,0,1,.25,.5]];
    const color=[255,255,255],depth=new Float32Array(16).fill(1),px=new Uint32Array(16).fill(packedColor(0,26,0));
    const tex={image:{width:2,height:1,data:Uint8Array.from([255,0,0,255,0,0,255,255])},magFilter:T.NearestFilter};
    const surface={effect:{emission:{value:1}},light:[1,1,1],cell:[.5,0,.5]};
    depth[1]=-.1;
    rasterTriangle(v,4,4,px,depth,color,1,tex,surface);
    assert.equal(px[0],packedColor(188,26,188));assert.equal(depth[0],1);
    assert.equal(px[1],packedColor(0,26,0));
    surface.effect.emission.value=0;
    rasterTriangle(v,4,4,px,depth,color,1,tex,surface);
    assert.equal(px[0],packedColor(188,0,188));assert.equal(depth[0],1);
});
