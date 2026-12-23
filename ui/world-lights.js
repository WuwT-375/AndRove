import * as T from 'three';

const MAX_LIGHTS=16;
const unit=(v,fallback)=>v.lengthSq()>1e-10?v.normalize():fallback.clone();
const axisX=new T.Vector3(1,0,0),front=new T.Vector3(0,0,-1);
const vector=v=>Array.isArray(v)&&v.length===3&&v.every(x=>Number.isFinite(x)&&Math.abs(x)<=1e8);
const bounded=(v,min,max,fallback)=>Number.isFinite(v)?Math.min(max,Math.max(min,v)):fallback;

// Packed uniform records, also used by the software rasterizer. Keeping the
// light count dynamic avoids compiling new shaders as individual lamps blink.
// Four vec4 per lamp: center + range, linear radiance + cone, face normal +
// half width, tangent + half height. The second tangent is their cross product.
export class LocalLights {
    constructor(scene){
        this.scene=scene;
        this.count={value:0};
        this.data={value:null};
    }
    frame(lights){
        const old=this.count.value;
        if(!old&&!lights?.length)return;
        if(!this.data.value)this.data.value=new Float32Array(MAX_LIGHTS*16);
        let count=0;
        const data=this.data.value;
        if(Array.isArray(lights))for(const l of lights.slice(0,MAX_LIGHTS)){
            if(!l||!vector(l.at)||!vector(l.color)||!['point','spot','surface'].includes(l.kind))continue;
            const point=l.kind==='point',panel=l.kind==='surface';
            if(!point&&!vector(l.direction))continue;
            if(panel&&(!vector(l.axis)||!Array.isArray(l.half)||l.half.length!==2||!l.half.every(Number.isFinite)))continue;
            const range=bounded(l.range,0,1e5,0),intensity=bounded(l.brightness,0,100,0);
            const angle=bounded(l.angle,0,180,90);
            if(!range||!intensity||!point&&!angle)continue;
            const rgb=new T.Color().setRGB(...l.color.map(v=>bounded(v,0,1,0)),T.SRGBColorSpace).multiplyScalar(intensity);
            const normal=point?front:unit(new T.Vector3(...l.direction),front);
            const axis=panel?unit(new T.Vector3(...l.axis),axisX):axisX;
            const i=count++*16;
            data.set(l.at,i);data[i+3]=range;
            rgb.toArray(data,i+4);data[i+7]=point?-2:Math.cos(angle*Math.PI/360);
            normal.toArray(data,i+8);data[i+11]=panel?bounded(l.half[0],0,1e6,0):0;
            axis.toArray(data,i+12);data[i+15]=panel?bounded(l.half[1],0,1e6,0):0;
        }
        this.count.value=count;
        this.scene.userData.localLights=count?this:null;
        if(!count)this.data.value=null;
        if(!!old!==!!count)this.scene.traverse(obj=>{
            if(obj.material?.userData?.localProgram)obj.material.needsUpdate=true;
        });
    }
    bind(material){
        // Chain the existing texture, decal and appearance shader patches.
        const compile=material.onBeforeCompile.bind(material),program=material.customProgramCacheKey();
        material.userData.localProgram=true;
        material.customProgramCacheKey=()=>program+(this.count.value?'-localLights-v1':'');
        material.onBeforeCompile=(shader,renderer)=>{
            compile(shader,renderer);
            if(!this.count.value)return;
            shader.uniforms.roveLights=this.data;
            shader.uniforms.roveLightCount=this.count;
            shader.fragmentShader=LOCAL_UNIFORMS+'\n'+shader.fragmentShader.replace(
                '#include <lights_fragment_end>','#include <lights_fragment_end>\n'+LOCAL_IRRADIANCE);
        };
        return material;
    }
}

const LOCAL_UNIFORMS=`
uniform vec4 roveLights[${MAX_LIGHTS*4}];
uniform int roveLightCount;
`;
const LOCAL_IRRADIANCE=`
{
    // Transform the sample once per pixel, not each light. Both are in world
    // space so instanced meshes, decals and normal maps share the same math.
    vec3 surfacePos=cameraPosition - vViewPosition * mat3(viewMatrix);
    vec3 surfaceNorm=normalize(normal * mat3(viewMatrix));
    vec3 irradiance=vec3(0.);
    for(int j=0;j<roveLightCount;j++){
        int i=j*4;
        vec4 origin=roveLights[i],radiance=roveLights[i+1];
        vec4 face=roveLights[i+2],tangent=roveLights[i+3];
        vec3 delta=origin.xyz-surfacePos;
        if(face.w>0.){
            vec3 bitangent=cross(face.xyz,tangent.xyz);
            delta -= tangent.xyz * clamp(dot(delta,tangent.xyz),-face.w,face.w)
                  + bitangent * clamp(dot(delta,bitangent),-tangent.w,tangent.w);
        }
        float r2=dot(delta,delta);
        if(r2>=origin.w*origin.w || r2<1e-10)continue;
        vec3 dir=delta*inversesqrt(r2);
        float factor=max(0.,dot(surfaceNorm,dir));
        if(radiance.w>-1.){
            factor *= smoothstep(radiance.w,min(1.,radiance.w+.12*(1.-radiance.w)), -dot(face.xyz,dir));
        }
        float falloff=1.-r2/(origin.w*origin.w);
        irradiance += radiance.rgb * factor * falloff * falloff;
    }
    reflectedLight.directDiffuse += irradiance * material.diffuseColor;
}
`;

// Same range and cone attenuation as the GPU, evaluated at a visible fragment.
// a normal is supplied per face by the software fallback.
export function illuminate(lights,x,y,z,n,light){
    const data=lights.data.value;
    for(let i=0,end=lights.count.value*16;i<end;i+=16){
        let dx=data[i]-x,dy=data[i+1]-y,dz=data[i+2]-z;
        const r=data[i+3],cut=data[i+7];
        const a=data[i+8],b=data[i+9],c=data[i+10],w=data[i+11];
        if(w>0){
            const u=data[i+12],v=data[i+13],s=data[i+14],h=data[i+15];
            const q=b*s-c*v,t=c*u-a*s,j=a*v-b*u;
            const along=Math.min(w,Math.max(-w,dx*u+dy*v+dz*s));
            const across=Math.min(h,Math.max(-h,dx*q+dy*t+dz*j));
            dx-=u*along+q*across;dy-=v*along+t*across;dz-=s*along+j*across;
        }
        const r2=dx*dx+dy*dy+dz*dz;
        if(r2>=r*r||r2<1e-10)continue;
        const dot=dx*n.x+dy*n.y+dz*n.z;
        if(dot<=0)continue;
        const inv=1/Math.sqrt(r2),falloff=1-r2/(r*r);
        let factor=dot*inv*falloff*falloff;
        if(cut>-1){
            const cos=-(dx*a+dy*b+dz*c)*inv;
            if(cos<=cut)continue;
            const t=Math.min(1,(cos-cut)/(.12*(1-cut)));
            factor*=t*t*(3-2*t);
        }
        for(let k=0;k<3;k++)light[k]+=data[i+4+k]*factor;
    }
}
