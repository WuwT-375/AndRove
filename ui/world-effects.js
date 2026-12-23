import * as T from 'three';
import {effectPacket, SPRITE, EDGE, bounded, isSpark, sparkAlpha} from './effect-data.ts';

// One indexed draw per emitter. Capacity grows geometrically; an emitter
// gaining or losing a particle each frame should not rebuild its GPU buffers.
function geometry(sprite, count) {
    const g=new T.BufferGeometry(), capacity=2**Math.ceil(Math.log2(count));
    const vertices=capacity*(sprite?4:2), quads=sprite?capacity:capacity-1;
    for(const [name,size] of [['position',3],['color',4],['uv',2],...(sprite?[['cellBlend',3]]:[])]) {
        g.setAttribute(name,new T.BufferAttribute(new Float32Array(vertices*size),size).setUsage(T.DynamicDrawUsage));
    }
    const indices=new Uint16Array(6*quads);
    for(let i=0;i<quads;i++) {
        const v=i*(sprite?4:2);
        indices.set([v,v+1,v+2, v+2,v+1,v+3],6*i);
    }
    g.setIndex(new T.BufferAttribute(indices,1));
    g.userData.capacity=capacity;
    return g;
}

// Normal premultiplied blending attenuates the destination by 1-alpha.
// Reducing only the output alpha after premultiplication gives a continuous
// transition to additive lighting without a second pass.
function material(sprite) {
    const m=new T.MeshBasicMaterial({side:T.DoubleSide,vertexColors:true,transparent:true,
        depthWrite:false,toneMapped:false,premultipliedAlpha:true,alphaTest:.001});
    m.forceSinglePass=true;
    const emission={value:0};
    m.userData.effect={sprite,emission};
    m.customProgramCacheKey=()=>sprite?'fx-cell':'fx-strip';
    m.onBeforeCompile=shader=>{
        shader.uniforms.roveEmission=emission;
        shader.fragmentShader='uniform float roveEmission;\n'+shader.fragmentShader.replace(
            '#include <premultiplied_alpha_fragment>',
            '#include <premultiplied_alpha_fragment>\ngl_FragColor.a *= 1.0 - roveEmission;');
        if(sprite){
            shader.vertexShader='attribute vec3 cellBlend; varying vec3 vCell;\n'+shader.vertexShader
                .replace('#include <uv_vertex>','#include <uv_vertex>\nvCell = cellBlend;');
            shader.fragmentShader='varying vec3 vCell;\n'+shader.fragmentShader;
        }
        const sample=sprite?
            'vec4 c=texture2D(map,vMapUv); if(vCell.z>0.) c=mix(c,texture2D(map,vMapUv+vCell.xy),vCell.z); diffuseColor*=c;':
            'diffuseColor *= texture2D(map,vec2(fract(vMapUv.x),vMapUv.y));';
        shader.fragmentShader=shader.fragmentShader.replace('#include <map_fragment>','#ifdef USE_MAP\n'+sample+'\n#endif');
    };
    return m;
}

function sparkTexture() {
    const size=64,pixels=new Uint8Array(size*size*4).fill(255);
    for(let i=0;i<size*size;i++)pixels[4*i+3]=sparkAlpha(i%size,Math.floor(i/size),size);
    const texture=new T.DataTexture(pixels,size,size);
    texture.colorSpace=T.SRGBColorSpace;
    texture.minFilter=texture.magFilter=T.LinearFilter;
    texture.needsUpdate=true;
    return texture;
}

const right=new T.Vector3(),up=new T.Vector3(),back=new T.Vector3(),worldUp=new T.Vector3(0,1,0);
const h=new T.Vector3(),v=new T.Vector3(),p=new T.Vector3(),temp=new T.Vector3(),normal=new T.Vector3();
const tint=new T.Color();
function read(target,view,o) {
    return target.set(view.getFloat32(o,true),view.getFloat32(o+4,true),view.getFloat32(o+8,true));
}
function writeColor(attribute,index,n,view,o) {
    tint.setRGB(view.getUint8(o)/255,view.getUint8(o+1)/255,view.getUint8(o+2)/255,T.SRGBColorSpace);
    const alpha=view.getUint8(o+3)/255;
    for(let k=0;k<n;k++)attribute.setXYZW(index+k,tint.r,tint.g,tint.b,alpha);
}

function sprites({item,view,mesh},offset,flip) {
    const {position,color,uv,cellBlend}=mesh.geometry.attributes;
    const [cols,rows]=item.grid||[1,1];
    for(let i=0;i<item.count;i++) {
        const o=i*SPRITE,index=4*i;
        read(p,view,o).addScaledVector(back,offset);
        h.copy(right);v.copy(up);
        if(item.orientation===1){
            h.crossVectors(worldUp,back);
            if(h.lengthSq()<1e-10)h.copy(right);
            else h.normalize();
            v.crossVectors(back,h);
        }else if(item.orientation===2||item.orientation===3){
            read(temp,view,o+12);
            if(temp.lengthSq()>1e-10){
                temp.normalize();
                h.crossVectors(temp,back);
                if(h.lengthSq()<1e-10)h.copy(right);
                else h.normalize();
                if(item.orientation===2)v.copy(temp);
                else v.crossVectors(temp,h);
            }
        }
        const theta=view.getFloat32(o+32,true),sin=Math.sin(theta),cos=Math.cos(theta);
        temp.copy(h);
        h.multiplyScalar(cos).addScaledVector(v,-sin).multiplyScalar(.5*view.getFloat32(o+24,true));
        v.multiplyScalar(cos).addScaledVector(temp,sin).multiplyScalar(.5*view.getFloat32(o+28,true));
        const a=view.getUint8(o+40),b=view.getUint8(o+41),mix=view.getUint8(o+42)/255;
        const du=(b%cols-a%cols)/cols,dv=(Math.floor(b/cols)-Math.floor(a/cols))/rows;
        for(let k=0;k<4;k++){
            const x=k>>1,y=k&1;
            temp.copy(p).addScaledVector(h,2*x-1).addScaledVector(v,1-2*y);
            position.setXYZ(index+k,temp.x,temp.y,temp.z);
            const u=(a%cols+x)/cols,t=(Math.floor(a/cols)+y)/rows;
            uv.setXY(index+k,u,flip?1-t:t);
            cellBlend.setXYZ(index+k,du,flip?-dv:dv,mix);
        }
        writeColor(color,index,4,view,o+36);
    }
}
function ribbon({item,view,mesh},offset,flip) {
    const {position,color,uv}=mesh.geometry.attributes;
    for(let i=0;i<item.count;i++){
        const o=i*EDGE,index=i*2;
        read(p,view,o).addScaledVector(back,offset);
        read(v,view,o+12);
        if(item.faceCamera){
            read(temp,view,Math.min(item.count-1,i+1)*EDGE);
            read(h,view,Math.max(0,i-1)*EDGE);
            temp.sub(h).cross(back);
            if(temp.lengthSq()<1e-10)temp.copy(i?normal:up);
            else temp.normalize();
            if(i&&temp.dot(normal)<0)temp.negate();
            normal.copy(temp);
            v.copy(temp.multiplyScalar(v.length()));
        }
        position.setXYZ(index,p.x+v.x,p.y+v.y,p.z+v.z);
        position.setXYZ(index+1,p.x-v.x,p.y-v.y,p.z-v.z);
        const u=view.getFloat32(o+24,true);
        uv.setXY(index,u,flip?1:0);uv.setXY(index+1,u,flip?0:1);
        writeColor(color,index,2,view,o+28);
    }
}

export class WorldEffects {
    constructor(scene) {
        this.scene=scene;
        this.batches=new Map();
        this.rotation=new T.Quaternion();
    }
    drop(batch) {
        const {mesh}=batch;
        this.scene.remove(mesh);
        mesh.geometry.dispose();
        mesh.material.dispose();
        this.batches.delete(batch.item.id);
    }
    frame(frame,editable,assets) {
        if(!this.batches.size&&!frame.effects?.length)return;
        for(const batch of this.batches.values())batch.seen=false;
        let particles=0,edges=0,usesSpark=false;
        for(const item of (Array.isArray(frame.effects)?frame.effects.slice(0,96):[])) {
            if(!item||item.kind==='gui')continue;
            let batch=this.batches.get(item.id);
            if(batch?.seen)continue;
            const sprite=item.kind==='particles',prev=batch?.item;
            const same=prev&&prev.kind===item.kind&&prev.data===item.data&&prev.count===item.count&&
                prev.grid?.[0]===item.grid?.[0]&&prev.grid?.[1]===item.grid?.[1];
            const view=same?batch.view:effectPacket(item);
            if(!view)continue;
            if(sprite?(particles+=item.count)>1536:(edges+=item.count)>1024)continue;
            let map=null;
            if(item.localTexture)map=editable.texture(frame.localImages,item.localTexture,'color',false);
            else if(isSpark(item.texture)){map=this.spark??=sparkTexture();usesSpark=true;}
            else if(item.texture)map=assets.get('texture',item.texture);
            if((item.localTexture||item.texture)&&!map)continue;
            if(batch&&batch.sprite!==sprite){this.drop(batch);batch=null;}
            if(!batch){
                const mesh=new T.Mesh(geometry(sprite,item.count),material(sprite));
                mesh.frustumCulled=false;
                // Keep particles behind GUI but after normal transparent meshes.
                mesh.renderOrder=1;
                this.scene.add(mesh);
                batch={mesh,sprite,dirty:true};
                this.batches.set(item.id,batch);
            }
            const {mesh}=batch,m=mesh.material;
            if(mesh.geometry.userData.capacity<item.count){
                mesh.geometry.dispose();
                mesh.geometry=geometry(sprite,item.count);
            }
            if(!same||prev.orientation!==item.orientation||prev.faceCamera!==item.faceCamera||
                prev.zOffset!==item.zOffset||m.map?.flipY!==map?.flipY)batch.dirty=true;
            if(!!m.map!==!!map)m.needsUpdate=true;
            m.map=map;
            m.userData.effect.emission.value=bounded(item.blend);
            const influence=bounded(item.influence),light=this.scene.userData.lighting;
            m.color.setScalar(bounded(item.brightness,100,1));
            if(light&&influence)m.color.lerp(tint.copy(light.sky).lerp(light.ground,.5).multiplyScalar(light.exposure),influence);
            batch.item=item;batch.view=view;batch.seen=true;
        }
        for(const batch of this.batches.values())if(!batch.seen)this.drop(batch);
        if(this.spark&&!usesSpark){this.spark.dispose();this.spark=null;}
    }
    update(camera) {
        if(!this.batches.size)return;
        const moved=!this.rotation.equals(camera.quaternion);
        this.rotation.copy(camera.quaternion);
        right.set(1,0,0).applyQuaternion(this.rotation);
        up.set(0,1,0).applyQuaternion(this.rotation);
        back.set(0,0,1).applyQuaternion(this.rotation);
        for(const batch of this.batches.values()){
            const {mesh,item,sprite}=batch;
            if(!batch.dirty&&!(moved&&(sprite||item.faceCamera||item.zOffset)))continue;
            const g=mesh.geometry;
            const offset=Number.isFinite(item.zOffset)?T.MathUtils.clamp(item.zOffset,-1e4,1e4):0;
            (sprite?sprites:ribbon)(batch,offset,mesh.material.map?.flipY);
            g.setDrawRange(0,(sprite?item.count:item.count-1)*6);
            g.userData.activeVertices=item.count*(sprite?4:2);
            for(const attr of Object.values(g.attributes))attr.needsUpdate=true;
            batch.dirty=false;
        }
    }
    dispose() {
        for(const batch of this.batches.values())this.drop(batch);
        this.spark?.dispose();this.spark=null;
    }
}
