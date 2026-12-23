import {Matrix4, Matrix3, Box3, Color, Vector3, NearestFilter} from 'three';
import {illuminate} from './world-lights.js';

// Clip in homogeneous space before perspective division. This keeps large
// ground planes and triangles crossing the camera from exploding on screen.
export function clipTriangle(vertices) {
    let polygon=vertices;
    for(let plane=0;plane<6&&polygon.length;plane++) {
        const axis=plane>>1,sign=plane%2? -1:1;
        const distance=v=>v[3]+sign*v[axis];
        const next=[];let previous=polygon.at(-1),a=distance(previous);
        for(const current of polygon) {
            const b=distance(current);
            if((a>=0)!==(b>=0)) {
                const t=a/(a-b);next.push(previous.map((value,i)=>value+(current[i]-value)*t));
            }
            if(b>=0)next.push(current);
            previous=current;a=b;
        }
        polygon=next;
    }
    return polygon;
}

const littleEndian=new Uint8Array(new Uint32Array([1]).buffer)[0]===1;
export const packedColor=(r,g,b)=>littleEndian?(255<<24|b<<16|g<<8|r)>>>0:(r<<24|g<<16|b<<8|255)>>>0;
const toLinear=v=>v<=.04045?v/12.92:((v+.055)/1.055)**2.4;
const linear=Float32Array.from({length:256},(_,i)=>toLinear(i/255));
// A 1/4096 linear interval crosses at most one 8-bit sRGB rounding
// boundary (max slope 12.92 * 255). One compare corrects the lookup
// without a per-pixel power function or banding in dark gradients.
const boundary=Float64Array.from({length:256},(_,i)=>toLinear((i+.5)/255));
const bands=new Uint8Array(4096);
for(let i=0,n=0;i<bands.length;i++){
    if(i/4096>=boundary[n])n++;
    bands[i]=n;
}
export function channel(value) {
    if(!(value>0))return 0;
    if(value>=1)return 255;
    const n=bands[(value*4096)|0];
    return value>=boundary[n]?n+1:n;
}

const coord=(n,size,wrap)=>wrap===1000?((n%size)+size)%size:Math.max(0,Math.min(size-1,n));
export function sampleTexture(texture,u,v,out=[0,0,0,0],mask=false) {
    const {data,width,height}=texture.image;
    u=u*(texture.repeat?.x??1)+(texture.offset?.x??0);v=v*(texture.repeat?.y??1)+(texture.offset?.y??0);
    if(texture.flipY)v=1-v;
    if(texture.magFilter===NearestFilter){
        const x=coord(Math.floor(u*width),width,texture.wrapS);
        const y=coord(Math.floor(v*height),height,texture.wrapT);
        const offset=(y*width+x)*4;
        if(mask)return data[offset]/255;
        for(let i=0;i<3;i++)out[i]=linear[data[offset+i]];
        out[3]=data[offset+3]/255;
        return out;
    }
    const x=u*width-.5,y=v*height-.5,x0=Math.floor(x),y0=Math.floor(y),fx=x-x0,fy=y-y0;
    const x1=coord(x0,width,texture.wrapS)*4,x2=coord(x0+1,width,texture.wrapS)*4;
    const y1=coord(y0,height,texture.wrapT)*width*4,y2=coord(y0+1,height,texture.wrapT)*width*4;
    const a=x1+y1,b=x2+y1,c=x1+y2,d=x2+y2;
    const wa=(1-fx)*(1-fy),wb=fx*(1-fy),wc=(1-fx)*fy,wd=fx*fy;
    if(mask)return (data[a]*wa+data[b]*wb+data[c]*wc+data[d]*wd)/255;
    for(let i=0;i<3;i++)out[i]=linear[data[a+i]]*wa+linear[data[b+i]]*wb+linear[data[c+i]]*wc+linear[data[d+i]]*wd;
    out[3]=(data[a+3]*wa+data[b+3]*wb+data[c+3]*wc+data[d+3]*wd)/255;
    return out;
}

// A small depth-buffer rasterizer, independent of WebGL. The Canvas 2D surface
// only presents the finished pixels; nearer triangles win regardless of order.
export function rasterTriangle(vertices,width,height,pixels,depth,color,opacity=1,texture=null,surface=null) {
    const [a,b,c]=vertices;
    const area=(b[0]-a[0])*(c[1]-a[1])-(b[1]-a[1])*(c[0]-a[0]);
    if(!Number.isFinite(area)||Math.abs(area)<1e-8)return;
    const minX=Math.max(0,Math.floor(Math.min(a[0],b[0],c[0]))),maxX=Math.min(width-1,Math.ceil(Math.max(a[0],b[0],c[0])));
    const minY=Math.max(0,Math.floor(Math.min(a[1],b[1],c[1]))),maxY=Math.min(height-1,Math.ceil(Math.max(a[1],b[1],c[1])));
    if(minX>maxX||minY>maxY)return;
    const inverse=1/area;
    const stepA=(b[1]-c[1])*inverse,stepB=(c[1]-a[1])*inverse;
    const packed=packedColor(...color);
    const texel=[0,0,0,0],base=surface?.albedo||color.map(v=>linear[v]);
    const textured=!!texture?.image?.data&&a.length>=6,colored=a.length>=10;
    const effect=surface?.effect,blend=effect?.emission.value||0;
    const lights=surface?.lamps,lit=lights?[0,0,0]:null;
    const mix=textured&&surface?.cell?.[2]>0?surface.cell:null,other=mix?[0,0,0,0]:null;
    const masked=!!surface?.mask?.image?.data&&a.length>=6;
    const alignMask=masked&&textured&&surface.pixelated&&
        (texture.image.width!==surface.mask.image.width||texture.image.height!==surface.mask.image.height);
    const shade=color.slice();
    for(let y=minY;y<=maxY;y++) {
        const py=y+.5,px=minX+.5;
        let wa=((b[0]-px)*(c[1]-py)-(b[1]-py)*(c[0]-px))*inverse;
        let wb=((c[0]-px)*(a[1]-py)-(c[1]-py)*(a[0]-px))*inverse;
        for(let x=minX;x<=maxX;x++,wa+=stepA,wb+=stepB) {
            const wc=1-wa-wb;if(wa< -1e-7||wb< -1e-7||wc< -1e-7)continue;
            const z=wa*a[2]+wb*b[2]+wc*c[2],index=y*width+x;
            if(z< -1||z>1||z>=depth[index])continue;
            let alpha=opacity,output=packed;
            if(textured||colored||masked||lit){
                const reciprocal=wa*a[3]+wb*b[3]+wc*c[3];if(Math.abs(reciprocal)<1e-12)continue;
                if(colored)alpha*=(wa*a[9]+wb*b[9]+wc*c[9])/reciprocal;
                let emission=0;
                if(textured||masked){
                    const u=(wa*a[4]+wb*b[4]+wc*c[4])/reciprocal,v=(wa*a[5]+wb*b[5]+wc*c[5])/reciprocal;
                    if(textured){
                        sampleTexture(texture,u,v,texel);
                        if(mix){
                            sampleTexture(texture,u+mix[0],v+mix[1],other);
                            for(let k=0;k<4;k++)texel[k]+=(other[k]-texel[k])*mix[2];
                        }
                        if(!surface?.overlay)alpha*=texel[3];
                    }
                    if(alignMask){
                        // Other maps follow the centers of the color map's
                        // pixels, even when their resolutions differ.
                        const {width,height}=texture.image;
                        const s=coord(Math.floor(u*width),width,texture.wrapS);
                        const t=coord(Math.floor((texture.flipY?1-v:v)*height),height,texture.wrapT);
                        const center=(t+.5)/height;
                        emission=sampleTexture(surface.mask,(s+.5)/width,texture.flipY?1-center:center,null,true);
                    }else if(masked)emission=sampleTexture(surface.mask,u,v,null,true);
                }
                if(alpha<.02)continue;
                if(lit){
                    const m=surface.unproject,px=(x+.5)*surface.dx-1,py=1-(y+.5)*surface.dy;
                    const w=1/(m[3]*px+m[7]*py+m[11]*z+m[15]);
                    lit[0]=lit[1]=lit[2]=0;
                    illuminate(lights,(m[0]*px+m[4]*py+m[8]*z+m[12])*w,
                        (m[1]*px+m[5]*py+m[9]*z+m[13])*w,(m[2]*px+m[6]*py+m[10]*z+m[14])*w,surface.normal,lit);
                }
                for(let i=0;i<3;i++){
                    const factor=colored?(wa*a[i+6]+wb*b[i+6]+wc*c[i+6])/reciprocal:1;
                    let value=base[i]*factor;
                    if(textured&&surface?.tint){
                        const mapped=texel[i]*surface.tint[i];
                        value=surface.overlay?value*(1-texel[3])+mapped*texel[3]:mapped;
                    }else if(textured)value*=texel[i];
                    if(surface)value*=surface.light[i]+(masked?surface.emissive[i]*emission:0)+(lit?lit[i]*surface.exposure:0);
                    shade[i]=channel(value);
                }
                output=packedColor(shade[0],shade[1],shade[2]);
            }
            if(alpha>=.999&&!blend){pixels[index]=output;if(!effect)depth[index]=z;}
            else {
                const old=pixels[index],r=littleEndian?old&255:old>>>24,g=littleEndian?old>>>8&255:old>>>16&255,b=littleEndian?old>>>16&255:old>>>8&255;
                const keep=1-alpha*(1-blend);
                pixels[index]=packedColor(Math.min(255,Math.round(r*keep+shade[0]*alpha)),Math.min(255,Math.round(g*keep+shade[1]*alpha)),Math.min(255,Math.round(b*keep+shade[2]*alpha)));
            }
        }
    }
}

// Test the local box against the six clip planes pulled back through the
// instance transform. This stays conservative under shear and negative scale.
// Whole-batch frustum culling is disabled for moving instances in the viewer.
function outsideClip(box,m) {
    const {min,max}=box;
    for(let axis=0;axis<3;axis++)for(let sign=-1;sign<=1;sign+=2){
        const x=m[3]+sign*m[axis],y=m[7]+sign*m[4+axis],z=m[11]+sign*m[8+axis];
        const far=m[15]+sign*m[12+axis]+x*(x<0?min.x:max.x)+y*(y<0?min.y:max.y)+z*(z<0?min.z:max.z);
        if(far < -1e-7)return true;
    }
    return false;
}

export class SoftwareWorldRenderer {
    constructor({canvas=document.createElement('canvas')}={}) {
        this.domElement=canvas;this.context=canvas.getContext('2d',{alpha:false});
        if(!this.context)throw new Error('Neither WebGL 2 nor Canvas 2D is available');
        this.roveBackend='software';this.width=0;this.height=0;this.disposed=false;this.loop=null;this.animation=null;this.info={render:{calls:0,triangles:0}};
        this.instance=new Matrix4();this.model=new Matrix4();this.mvp=new Matrix4();this.viewProjection=new Matrix4();
        this.normal=new Matrix3();this.color=new Color();this.direction=new Vector3();
        this.unproject=new Matrix4();
        this.bounds=new WeakMap();
        this.light=new Vector3(.3,.8,.45).normalize();
    }
    setPixelRatio() {} // Deliberately bounded resolution on the CPU path.
    setSize(width,height) {
        const scale=Math.min(1,640/Math.max(width,1),480/Math.max(height,1));
        this.width=Math.max(1,Math.round(width*scale));this.height=Math.max(1,Math.round(height*scale));
        this.domElement.width=this.width;this.domElement.height=this.height;
        this.image=this.context.createImageData(this.width,this.height);
        this.pixels=new Uint32Array(this.image.data.buffer);this.depth=new Float32Array(this.width*this.height);
    }
    setAnimationLoop(callback) {
        if(this.animation!==null)cancelAnimationFrame(this.animation);
        this.animation=null;this.loop=callback;
        if(!callback||this.disposed)return;
        let previous=-Infinity;
        const tick=time=>{
            if(this.disposed||this.loop!==callback)return;
            // Limit CPU rendering to 24 fps; input and the GUI remain separate.
            if(time-previous>=1000/24){previous=time;callback(time);}
            if(!this.disposed&&this.loop===callback)this.animation=requestAnimationFrame(tick);
        };
        this.animation=requestAnimationFrame(tick);
    }
    render(scene,camera) {
        if(this.disposed||!this.pixels)return;
        this.info.render.calls=0;this.info.render.triangles=0;
        const bg=scene.background;
        this.pixels.fill(bg?.isColor?packedColor(channel(bg.r),channel(bg.g),channel(bg.b)):packedColor(168,198,220));this.depth.fill(Infinity);
        if(scene.userData.sky){const {top,horizon}=scene.userData.sky;
            for(let y=0;y<this.height;y++){const t=Math.min(1,y/this.height*1.7),c=top.clone().lerp(horizon,t);this.pixels.fill(packedColor(channel(c.r),channel(c.g),channel(c.b)),y*this.width,(y+1)*this.width);}}
        if(scene.userData.sunDirection)this.light.copy(scene.userData.sunDirection);
        scene.updateMatrixWorld();camera.updateMatrixWorld();
        this.viewProjection.multiplyMatrices(camera.projectionMatrix,camera.matrixWorldInverse);
        const lamps=scene.userData.localLights;
        if(lamps)this.unproject.copy(this.viewProjection).invert();
        const opaque=[],transparent=[];
        scene.traverseVisible(object=>{
            if(!object.isMesh||!object.geometry||!object.layers.test(camera.layers))return;
            const material=Array.isArray(object.material)?object.material[0]:object.material;
            if(material?.visible)(material.transparent?transparent:opaque).push(object);
        });
        if(transparent.some(m=>m.renderOrder))transparent.sort((a,b)=>a.renderOrder-b.renderOrder);
        let triangles=0;this.truncated=false;
        objects:for(const object of [...opaque,...transparent]) {
            const geometry=object.geometry,positions=geometry.getAttribute('position'),normals=geometry.getAttribute('normal'),uv=geometry.getAttribute('uv'),indices=geometry.index;
            const colors=object.material?.vertexColors&&geometry.getAttribute('color');
            if(!positions)continue;
            const start=geometry.drawRange?.start||0,end=Math.min(indices?indices.count:positions.count,start+(geometry.drawRange?.count??Infinity));
            if(start+2>=end)continue;
            // Streamed effect buffers have a changing active prefix and
            // unused capacity. Leave those to the per-triangle clipper.
            let box=null;
            if(geometry.userData?.activeVertices==null){
                const version=positions.isInterleavedBufferAttribute?positions.data.version:positions.version;
                let cached=this.bounds.get(positions);
                if(!cached||cached.version!==version){
                    cached={version,box:(cached?.box??new Box3()).setFromBufferAttribute(positions)};
                    this.bounds.set(positions,cached);
                }
                box=cached.box;
            }
            const material=Array.isArray(object.material)?object.material[0]:object.material;
            const appearance=material.userData?.surfaceAppearance;
            const effect=material.userData?.effect,cells=geometry.getAttribute('cellBlend');
            const mask=material.emissiveIntensity>0&&material.emissiveMap?.image?.data?material.emissiveMap:null;
            const emissive=mask?material.emissive.toArray().map(v=>v*material.emissiveIntensity*(scene.userData.lighting?.exposure??1)):null;
            const tint=appearance?.tint.toArray();
            let samplingMap=material.map;
            if(samplingMap&&effect&&!effect.sprite)samplingMap={image:samplingMap.image,flipY:samplingMap.flipY,magFilter:samplingMap.magFilter,wrapS:1000};
            if(samplingMap&&material.userData?.uvRect){const [x,y,u,v]=material.userData.uvRect;
                samplingMap={image:samplingMap.image,flipY:samplingMap.flipY,magFilter:samplingMap.magFilter,repeat:{x,y},offset:{x:u,y:v},wrapS:material.userData.repeatTexture?1000:samplingMap.wrapS,wrapT:material.userData.repeatTexture?1000:samplingMap.wrapT};}
            const count=object.isInstancedMesh?object.count:1;
            for(let instance=0;instance<count;instance++) {
                if(object.isInstancedMesh){object.getMatrixAt(instance,this.instance);this.model.multiplyMatrices(object.matrixWorld,this.instance);}else this.model.copy(object.matrixWorld);
                this.mvp.multiplyMatrices(this.viewProjection,this.model);
                if(box&&outsideClip(box,this.mvp.elements))continue;
                if(triangles>=50000){this.truncated=true;break objects;}
                this.info.render.calls++;
                this.normal.getNormalMatrix(this.model);
                if(object.isInstancedMesh&&object.instanceColor)object.getColorAt(instance,this.color);else this.color.copy(material?.color||new Color(.64,.64,.64));
                const surface=appearance||mask||effect||lamps?{tint,overlay:appearance?.overlay,pixelated:appearance?.pixelated,albedo:this.color.toArray(),mask,emissive,effect,cell:cells?[0,0,0]:null}:null;
                if(lamps&&!effect)Object.assign(surface,{lamps,unproject:this.unproject.elements,normal:this.direction,
                    dx:2/this.width,dy:2/this.height,exposure:scene.userData.lighting?.exposure??1});
                const tile=material.userData?.tileSize,me=this.model.elements;
                const sx=Math.hypot(me[0],me[1],me[2]),sy=Math.hypot(me[4],me[5],me[6]),sz=Math.hypot(me[8],me[9],me[10]);
                const m=this.mvp.elements,vertices=new Array(geometry.userData?.activeVertices??positions.count);
                for(let i=0;i<vertices.length;i++) {
                    const x=positions.getX(i),y=positions.getY(i),z=positions.getZ(i);
                    vertices[i]=[m[0]*x+m[4]*y+m[8]*z+m[12],m[1]*x+m[5]*y+m[9]*z+m[13],m[2]*x+m[6]*y+m[10]*z+m[14],m[3]*x+m[7]*y+m[11]*z+m[15],uv?.getX(i)||0,uv?.getY(i)||0];
                    if(colors)vertices[i].push(colors.getX(i),colors.getY(i),colors.getZ(i),colors.itemSize===4?colors.getW(i):1);
                    if(tile&&normals){const nx=Math.abs(normals.getX(i)),ny=Math.abs(normals.getY(i)),nz=Math.abs(normals.getZ(i));vertices[i][4]=(ny>=nx&&ny>=nz?x*sx:nx>=nz?z*sz:x*sx)/tile;vertices[i][5]=(ny>=nx&&ny>=nz?z*sz:y*sy)/tile;}
                }
                for(let i=start;i+2<end;i+=3) {
                    if(++triangles>50000){this.truncated=true;break objects;}
                    const a=indices?indices.getX(i):i,b=indices?indices.getX(i+1):i+1,c=indices?indices.getX(i+2):i+2;
                    if(cells){surface.cell[0]=cells.getX(a);surface.cell[1]=cells.getY(a);surface.cell[2]=cells.getZ(a);}
                    const clipped=clipTriangle([vertices[a],vertices[b],vertices[c]]);if(clipped.length<3)continue;
                    this.direction.set(0,1,0);
                    if(normals)this.direction.set(normals.getX(a)+normals.getX(b)+normals.getX(c),normals.getY(a)+normals.getY(b)+normals.getY(c),normals.getZ(a)+normals.getZ(b)+normals.getZ(c)).applyMatrix3(this.normal).normalize();
                    const lambert=Math.max(0,this.direction.dot(this.light)),lighting=scene.userData.lighting,hemi=(this.direction.y+1)/2;
                    const light=effect?[1,1,1]:lighting?['r','g','b'].map(c=>(lighting.ground[c]*(1-hemi)+lighting.sky[c]*hemi+lighting.sun[c]*lambert/Math.PI)*lighting.exposure):[1,1,1].map(()=>.5+.5*lambert);
                    if(!material.emissiveMap&&material.emissiveIntensity&&material.emissive?.r+material.emissive?.g+material.emissive?.b>0)for(let c=0;c<3;c++)light[c]+=material.emissiveIntensity;
                    const color=[channel(this.color.r*light[0]),channel(this.color.g*light[1]),channel(this.color.b*light[2])];
                    if(surface)surface.light=light;
                    const projected=clipped.map(v=>[(v[0]/v[3]*.5+.5)*this.width,(-v[1]/v[3]*.5+.5)*this.height,v[2]/v[3],1/v[3],v[4]/v[3],v[5]/v[3]]);
                    if(colors)clipped.forEach((v,j)=>projected[j].push(v[6]/v[3],v[7]/v[3],v[8]/v[3],v[9]/v[3]));
                    this.info.render.triangles+=projected.length-2;
                    for(let triangle=1;triangle+1<projected.length;triangle++)rasterTriangle([projected[0],projected[triangle],projected[triangle+1]],this.width,this.height,this.pixels,this.depth,color,material?.opacity??1,samplingMap,surface);
                }
            }
        }
        this.context.putImageData(this.image,0,0);
    }
    dispose(){this.disposed=true;this.setAnimationLoop(null);this.image=null;this.pixels=null;this.depth=null;}
}
