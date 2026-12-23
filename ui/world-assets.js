import * as T from 'three';

export class WorldAssets {
    constructor(load,onChange=()=>{},{anisotropy=1}={}){this.load=load;this.onChange=onChange;this.entries=new Map();this.queue=[];this.active=0;this.disposed=false;this.bytes=0;this.anisotropy=Math.max(1,Math.min(8,anisotropy));}
    get(kind,reference,linear=false,pixelated=false){
        if(this.disposed||typeof reference!=='string'||!reference||!this.load)return null;
        reference=reference.trim();
        const key=kind+':'+reference,entry=this.entries.get(key);
        if(entry){
            if(entry.status==='failed'&&entry.retryReady){
                entry.status='pending';
                this.queue.push({key,kind,reference,attempt:entry.attempt+1});this.pump();
            }
            if(!entry.value||kind!=='texture'||!linear&&!pixelated)return entry.value;
            // Fetch and decode once. A shared map can be a sharp color on
            // one surface and a smooth mask or a decal on another.
            const variant=(linear?1:0)|(pixelated?2:0);
            if(entry.variants?.has(variant))return entry.variants.get(variant);
            const texture=entry.value.clone();
            if(linear)texture.colorSpace=T.NoColorSpace;
            if(pixelated){
                texture.minFilter=texture.magFilter=T.NearestFilter;
                texture.anisotropy=1;
                texture.generateMipmaps=false;
            }
            texture.needsUpdate=true;
            (entry.variants??=new Map()).set(variant,texture);
            return texture;
        }
        if(this.entries.size>=256)return null;
        this.entries.set(key,{value:null,status:'pending'});this.queue.push({key,kind,reference,attempt:1});this.pump();return null;
    }
    pump(){while(!this.disposed&&this.active<3&&this.queue.length){const task=this.queue.shift();this.active++;void this.resolve(task).finally(()=>{this.active--;this.pump();});}}
    async resolve({key,kind,reference,attempt}){
        try{
            const response=await this.load(kind,reference);if(this.disposed)return;
            let value,size=0;
            if(kind==='mesh'){
                const mesh=response.mesh;
                if(!mesh||mesh.positions.length>300000||mesh.indices.length>600000)throw Error('Mesh budget exceeded');
                value=new T.BufferGeometry();value.setAttribute('position',new T.Float32BufferAttribute(mesh.positions,3));
                value.setAttribute('normal',new T.Float32BufferAttribute(mesh.normals,3));value.setAttribute('uv',new T.Float32BufferAttribute(mesh.uv,2));value.setIndex(mesh.indices);
                value.computeBoundingBox();value.computeBoundingSphere();value.userData.skinned=mesh.skinned;
                size=mesh.positions.length*8+mesh.uv.length*4+mesh.indices.length*4;
            }else{
                const bytes=Uint8Array.from(atob(response.data),c=>c.charCodeAt(0));
                const bitmap=await createImageBitmap(new Blob([bytes],{type:response.mime}));
                try{
                    if(this.disposed)return;
                    if(bitmap.width>8192||bitmap.height>8192)throw Error('Texture dimensions exceed budget');
                    const ratio=Math.min(1,2048/bitmap.width,2048/bitmap.height);
                    const w=Math.max(1,Math.round(bitmap.width*ratio)),h=Math.max(1,Math.round(bitmap.height*ratio));
                    if(this.bytes+w*h*4>64*1024*1024)throw Error('Visual asset memory budget reached');
                    const canvas=document.createElement('canvas');canvas.width=w;canvas.height=h;
                    const context=canvas.getContext('2d');context.drawImage(bitmap,0,0,w,h);
                    const pixels=context.getImageData(0,0,w,h);
                    value=new T.DataTexture(pixels.data,w,h);value.colorSpace=T.SRGBColorSpace;value.flipY=true;value.anisotropy=this.anisotropy;
                    value.magFilter=T.LinearFilter;value.minFilter=T.LinearMipmapLinearFilter;value.generateMipmaps=true;value.needsUpdate=true;size=pixels.data.byteLength;
                }finally{bitmap.close();}
            }
            if(this.disposed||this.bytes+size>64*1024*1024){value.dispose();throw Error('Visual asset memory budget reached');}
            this.bytes+=size;this.entries.set(key,{status:'ready',value});this.onChange();
        }catch(error){if(!this.disposed){
            const retry=attempt<3&&/busy|timeout|timed.?out|temporar|http[_ ]?(?:429|5\d\d)|fetch_failed/i.test(error.message);
            const entry={status:'failed',value:null,error:error.message,attempt};
            this.entries.set(key,entry);
            // A static frame may never be resent. Ask the viewer to recheck
            // its latest scene; get() retries only references still in use.
            if(retry)entry.timer=setTimeout(()=>{
                if(this.disposed||this.entries.get(key)!==entry)return;
                entry.timer=null;entry.retryReady=true;this.onChange();
            },attempt*2000);
            this.onChange();
        }}
    }
    get stats(){let pending=0,failed=0,ready=0;for(const entry of this.entries.values()){pending+=entry.status==='pending';failed+=entry.status==='failed';ready+=entry.status==='ready';}return {pending,failed,ready};}
    dispose(){
        this.disposed=true;this.queue=[];
        for(const entry of this.entries.values()){
            if(entry.timer!=null)clearTimeout(entry.timer);
            entry.value?.dispose();
            if(entry.variants)for(const texture of entry.variants.values())texture.dispose();
        }
        this.entries.clear();this.bytes=0;
    }
}
