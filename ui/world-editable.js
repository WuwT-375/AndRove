// Frame-local mesh and image packets are not downloadable asset references.
// Reuse decoded data across frames. Drop geometry and GPU textures as soon
// as the last visible user goes away, including during an asynchronous decode.
import * as T from 'three';

function bytes(data) {
    const raw=atob(data),out=new Uint8Array(raw.length);
    for(let i=0;i<raw.length;i++)out[i]=raw.charCodeAt(i);
    return out;
}

function decodeMesh(data) {
    if(data.startsWith('i1:'))return indexedMesh(bytes(data.slice(3)));
    // 3 corners per triangle, each xyz | normal | uv (f32 LE) | rgba8.
    if(!data.length||data.length>448*1024||data.length%144)return null;
    const buf=bytes(data);
    if(!buf.length||buf.length%108)return null;
    const view=new DataView(buf.buffer),count=buf.length/36;
    const attributes=new Float32Array(count*8),colors=new Uint8Array(count*4);
    let translucent=false;
    for(let i=0;i<count;i++){
        for(let j=0;j<8;j++){
            const n=view.getFloat32(i*36+j*4,true);
            if(!Number.isFinite(n)||Math.abs(n)>1e8)return null;
            attributes[i*8+j]=n;
        }
        colors.set(buf.subarray(i*36+32,i*36+36),i*4);
        if(colors[i*4+3]!==255)translucent=true;
    }
    return geometryFor(attributes,colors,translucent);
}

function indexedMesh(buf) {
    // Keep in sync with rust_host/editable/mesh/packet.rs.
    if(buf.length<44)return null;
    const view=new DataView(buf.buffer),count=view.getUint16(0,true),indices=view.getUint16(2,true);
    if(!count||!indices||indices%3||count>indices||indices>60000||buf.length!==44+18*count+indices*2)return null;
    const low=[],scale=[];
    for(let i=0;i<5;i++){
        const a=view.getFloat32(4+i*8,true),b=view.getFloat32(8+i*8,true);
        if(!Number.isFinite(a)||!Number.isFinite(b)||a>b||a< -1e8||b>1e8)return null;
        low.push(a);scale.push((b-a)/65535);
    }
    const attributes=new Float32Array(count*8),colors=new Uint8Array(count*4),faces=new Uint16Array(indices);
    let translucent=false,offset=44;
    for(let i=0;i<count;i++,offset+=18){
        const start=i*8;
        for(let j=0;j<5;j++)attributes[start+(j<3?j:j+3)]=low[j]+view.getUint16(offset+j*2,true)*scale[j];
        const qx=view.getInt16(offset+10,true),qy=view.getInt16(offset+12,true);
        if(qx!==-32768||qy!==-32768){
            if(qx===-32768||qy===-32768)return null;
            let x=qx/32767,y=qy/32767;
            const z=1-Math.abs(x)-Math.abs(y),fold=Math.max(0,-z);
            x+=x<0?fold:-fold;y+=y<0?fold:-fold;
            const length=Math.sqrt(x*x+y*y+z*z);
            attributes[start+3]=x/length;attributes[start+4]=y/length;attributes[start+5]=z/length;
        }
        colors.set(buf.subarray(offset+14,offset+18),i*4);
        if(colors[i*4+3]!==255)translucent=true;
    }
    for(let i=0;i<indices;i++){
        const index=view.getUint16(offset+i*2,true);
        if(index>=count)return null;
        faces[i]=index;
    }
    return geometryFor(attributes,colors,translucent,faces);
}

function geometryFor(attributes,colors,translucent,faces=null) {
    const geometry=new T.BufferGeometry(),buffer=new T.InterleavedBuffer(attributes,8);
    if(faces)geometry.setIndex(new T.BufferAttribute(faces,1));
    geometry.setAttribute('position',new T.InterleavedBufferAttribute(buffer,3,0));
    geometry.setAttribute('normal',new T.InterleavedBufferAttribute(buffer,3,3));
    geometry.setAttribute('uv',new T.InterleavedBufferAttribute(buffer,2,6));
    geometry.setAttribute('color',new T.BufferAttribute(colors,4,true));
    geometry.userData.editable=true;
    geometry.userData.translucent=translucent;
    geometry.computeBoundingBox();
    geometry.computeBoundingSphere();
    return geometry;
}

async function decodeImage(data,shouldRead) {
    if(data.length>320*1024||!data.startsWith('iVBORw0KGgo'))return null;
    const png=bytes(data);
    if(png.length<33)return null;
    const view=new DataView(png.buffer),w=view.getUint32(16),h=view.getUint32(20);
    if(view.getUint32(12)!==0x49484452||!w||!h||w>1024||h>1024)return null;
    const bitmap=await createImageBitmap(new Blob([png],{type:'image/png'}));
    try {
        if(bitmap.width!==w||bitmap.height!==h||!shouldRead())return null;
        const canvas=document.createElement('canvas');
        canvas.width=w;canvas.height=h;
        const context=canvas.getContext('2d');
        context.drawImage(bitmap,0,0);
        const pixels=context.getImageData(0,0,w,h).data;
        const texture=new T.DataTexture(pixels,w,h);
        for(let i=3;i<pixels.length;i+=4)if(pixels[i]!==255){
            texture.userData.translucent=true;
            break;
        }
        texture.colorSpace=T.SRGBColorSpace;
        // Editable UV (0,0) and WritePixelsBuffer both start at the top left.
        texture.flipY=false;
        texture.magFilter=T.LinearFilter;texture.minFilter=T.LinearFilter;
        texture.needsUpdate=true;
        return texture;
    } finally {bitmap.close();}
}

export class EditableAssets {
    constructor(onChange=()=>{}) {
        this.entries=new Map();
        this.onChange=onChange;
        this.frame=0;
        this.bytes=0;
    }
    begin(){this.frame++;}
    get(kind,table,id) {
        if(typeof id!=='string'||!/^local:editable:\d+$/.test(id)||!Object.hasOwn(table||{},id))return null;
        const data=table[id];
        if(typeof data!=='string'||!data||data.length>448*1024)return null;
        const key=kind+':'+id;
        let entry=this.entries.get(key);
        if(!entry){
            if(this.entries.size>=512)return null;
            entry={value:null,data:null,size:0};
            this.entries.set(key,entry);
        }
        entry.frame=this.frame;
        if(data===entry.data)return entry.value;
        entry.data=data;
        if(kind==='mesh'){
            entry.value?.dispose();
            try{entry.value=decodeMesh(data);}catch{entry.value=null;}
        }else if(!entry.pending){
            void this.load(key,entry);
        }
        return entry.value;
    }
    // Mesh UVs and generated planes have opposite vertical conventions.
    // Normal and scalar maps share one linear sampler. Their shaders select
    // the relevant components directly, without copying the original RGBA.
    texture(table,id,channel='color',flipY=false,pixelated=false) {
        const main=this.get('image',table,id);
        if(!main||channel==='color'&&!flipY&&!pixelated)return main;
        const entry=this.entries.get('image:'+id);
        const color=channel==='color',key=(color?1:0)|(flipY?2:0)|(pixelated?4:0);
        if(entry.variants?.has(key))return entry.variants.get(key);
        const {width,height,data}=main.image;
        const texture=new T.DataTexture(data,width,height);
        texture.colorSpace=color?T.SRGBColorSpace:T.NoColorSpace;
        texture.flipY=flipY;
        texture.userData.translucent=color&&main.userData.translucent;
        texture.magFilter=texture.minFilter=pixelated?T.NearestFilter:T.LinearFilter;
        texture.needsUpdate=true;
        (entry.variants??=new Map()).set(key,texture);
        return texture;
    }
    release(entry) {
        entry.value?.dispose();
        if(entry.variants)for(const texture of entry.variants.values())texture.dispose();
        entry.variants=null;
        this.bytes-=entry.size;
        entry.value=null;entry.size=0;
    }
    async load(key,entry) {
        entry.pending=true;
        // One decoder per image. Skip an obsolete result during a short
        // burst, but keep displaying progress during continuous painting.
        // The single in-flight decode guarantees publications stay ordered.
        let skipped=false;
        while(this.entries.get(key)===entry) {
            const data=entry.data;
            const value=await decodeImage(data,()=>this.entries.get(key)===entry&&(skipped||data===entry.data)).catch(()=>null);
            if(this.entries.get(key)!==entry){value?.dispose();return;}
            const superseded=data!==entry.data;
            if(superseded&&(!skipped||!value)){
                skipped=true;value?.dispose();continue;
            }
            const size=value?.image.data.byteLength||0;
            this.release(entry);
            if(this.bytes+size<=32*1024*1024){
                entry.value=value;entry.size=size;this.bytes+=size;
            }else{
                value?.dispose();entry.value=null;entry.size=0;
            }
            skipped=false;
            entry.pending=superseded;
            this.onChange();
            if(!superseded)return;
        }
    }
    end(){
        for(const [key,entry] of this.entries)if(entry.frame!==this.frame){
            this.release(entry);
            this.entries.delete(key);
        }
    }
    dispose(){this.begin();this.end();}
}
