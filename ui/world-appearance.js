import * as T from 'three';
import {ConvexGeometry} from 'three/addons/geometries/ConvexGeometry.js';
import {RoundedBoxGeometry} from 'three/addons/geometries/RoundedBoxGeometry.js';

export const finite=(v,fallback=0)=>typeof v==='number'&&Number.isFinite(v)?v:fallback;
export const clamp=(v,min,max)=>Math.max(min,Math.min(max,v));
export function vector(value,fallback=[0,0,0]) {
    const v=value?.$vector3??value;
    return Array.isArray(v)&&v.length===3&&v.every(n=>typeof n==='number'&&Number.isFinite(n)&&Math.abs(n)<1e8)?v:fallback;
}
export const enumValue=value=>value?.$enum?.value??value;
const names={256:'Plastic',272:'SmoothPlastic',288:'Neon',512:'Wood',528:'WoodPlanks',784:'Marble',788:'Basalt',800:'Slate',804:'CrackedLava',816:'Concrete',820:'Limestone',832:'Granite',836:'Pavement',848:'Brick',864:'Pebble',880:'Cobblestone',896:'Rock',912:'Sandstone',1040:'CorrodedMetal',1056:'DiamondPlate',1072:'Foil',1088:'Metal',1280:'Grass',1284:'LeafyGrass',1296:'Sand',1312:'Fabric',1328:'Snow',1344:'Mud',1360:'Ground',1376:'Asphalt',1536:'Ice',1552:'Glacier',1568:'Glass',1584:'ForceField',2048:'Water'};
export const materialName=value=>names[enumValue(value)]??(Object.values(names).includes(value?.$enum?.name??value)?value?.$enum?.name??value:'Plastic');
export function partOpacity(part){return (1-clamp(finite(part.transparency),0,1))*(1-clamp(finite(part.localTransparency),0,1));}
export function partShape(part) {
    const mesh=part.mesh;
    if(mesh?.class==='BlockMesh')return 'box';
    if(mesh?.class==='CylinderMesh')return 'verticalCylinder';
    if(mesh?.class==='SpecialMesh')return ({0:'head',1:'box',2:'wedge',3:'sphere',4:'verticalCylinder',5:'file',6:'box',7:'wedge',8:'corner',9:'wedge',10:'wedge',11:'corner'})[enumValue(mesh.type)]??'box';
    if(part.class==='WedgePart')return 'wedge';
    if(part.class==='CornerWedgePart')return 'corner';
    return ['sphere','box','cylinder','wedge','corner'][enumValue(part.shape)??1]??'box';
}
export function primitiveGeometries(){
    const hull=points=>new ConvexGeometry(points.map(p=>new T.Vector3(...p)));
    const cylinder=new T.CylinderGeometry(.5,.5,1,24);cylinder.rotateZ(Math.PI/2);
    return {box:new T.BoxGeometry(1,1,1),sphere:new T.SphereGeometry(.5,24,16),cylinder,
        verticalCylinder:new T.CylinderGeometry(.5,.5,1,24),head:new RoundedBoxGeometry(1,1,1,3,.18),
        wedge:hull([[-.5,-.5,-.5],[.5,-.5,-.5],[-.5,-.5,.5],[.5,-.5,.5],[-.5,.5,.5],[.5,.5,.5]]),
        corner:hull([[-.5,-.5,-.5],[.5,-.5,-.5],[-.5,-.5,.5],[.5,-.5,.5],[.5,.5,-.5]])};
}

// Procedural detail is a local approximation of Roblox's named materials;
// downloaded mesh/face textures use their own authored UVs instead.
export function materialTexture(name) {
    if(['Plastic','SmoothPlastic','Neon','Glass','ForceField','Metal','Ice','Water'].includes(name))return null;
    const size=128,data=new Uint8Array(size*size*4);
    const noise=(x,y)=>{let n=Math.imul(x+17,374761393)^Math.imul(y+73,668265263);n=Math.imul(n^(n>>>13),1274126177);return (n>>>0)/4294967295;};
    for(let y=0;y<size;y++)for(let x=0;x<size;x++) {
        const n=noise(x,y);let shade=.84+n*.16;
        if(name==='Brick'){const row=Math.floor(y/32),joint=(x+row%2*32)%64;shade=y%32<3||joint<3?.53:.78+n*.2;}
        else if(name==='Wood'||name==='WoodPlanks'){shade=.77+.13*Math.sin(x*.65+Math.sin(y*.1)*2)+n*.1;if(name==='WoodPlanks'&&x%32<2)shade=.45;}
        else if(name==='Marble')shade=.9-.17*Math.pow(Math.abs(Math.sin(x*.09+y*.08+Math.sin(y*.03)*3)),12);
        else if(name==='Grass'||name==='LeafyGrass')shade=.68+n*.32+(y%9===0?.05:0);
        else if(name==='Fabric')shade=.77+((x+y)%2)*.14+n*.07;
        else if(name==='DiamondPlate')shade=Math.abs((x+y)%32-16)<2&&x%32<18?.65:.9;
        const i=(y*size+x)*4,v=Math.round(clamp(shade,0,1)*255);data[i]=data[i+1]=data[i+2]=v;data[i+3]=255;
    }
    const texture=new T.DataTexture(data,size,size);texture.colorSpace=T.SRGBColorSpace;texture.wrapS=texture.wrapT=T.RepeatWrapping;
    texture.magFilter=T.LinearFilter;texture.minFilter=T.LinearMipmapLinearFilter;texture.generateMipmaps=true;texture.needsUpdate=true;
    return texture;
}
export function makeMaterial(part,map=null,procedural=null,maps={}) {
    const name=materialName(part.material),opacity=partOpacity(part),metal=/Metal|DiamondPlate|Foil/.test(name);
    const appearance=part.appearance,overlay=enumValue(appearance?.alphaMode)!==1;
    map=maps.color||map;
    const material=new T.MeshStandardMaterial({color:0xffffff,roughness:metal?.28:name==='Glass'||name==='Ice'?.09:name==='SmoothPlastic'?.32:.82,
        metalness:metal?.75:clamp(finite(part.reflectance),0,1)*.7,transparent:opacity<.999,opacity,depthWrite:opacity>=.999,
        map:map||procedural,alphaTest:map?.02:0,side:map?T.DoubleSide:T.FrontSide});
    if(name==='Neon'){material.emissive.setRGB(1,1,1);material.emissiveIntensity=.65;material.roughness=.25;
        material.onBeforeCompile=shader=>{shader.fragmentShader=shader.fragmentShader.replace('#include <emissivemap_fragment>','#include <emissivemap_fragment>\n#ifdef USE_INSTANCING_COLOR\n totalEmissiveRadiance *= vColor.rgb;\n#endif');};material.customProgramCacheKey=()=> 'rove-neon-v1';}
    if(procedural&&!map){
        material.userData.tileSize=name==='Brick'?8:name.startsWith('Wood')?5:6;
        material.onBeforeCompile=shader=>{
            shader.uniforms.roveTileSize={value:material.userData.tileSize};
            shader.vertexShader=shader.vertexShader.replace('#include <common>','#include <common>\nvarying vec3 vRovePosition;\nvarying vec3 vRoveNormal;');
            shader.vertexShader=shader.vertexShader.replace('#include <begin_vertex>',`#include <begin_vertex>
                vRovePosition=position;vRoveNormal=normal;
                #ifdef USE_INSTANCING
                    vRovePosition*=vec3(length(instanceMatrix[0].xyz),length(instanceMatrix[1].xyz),length(instanceMatrix[2].xyz));
                #endif`);
            shader.fragmentShader=shader.fragmentShader.replace('#include <common>','#include <common>\nvarying vec3 vRovePosition;\nvarying vec3 vRoveNormal;\nuniform float roveTileSize;');
            shader.fragmentShader=shader.fragmentShader.replace('#include <map_fragment>',`vec3 rn=abs(vRoveNormal);
                vec2 ruv=rn.y>=rn.x&&rn.y>=rn.z?vRovePosition.xz:rn.x>=rn.z?vRovePosition.zy:vRovePosition.xy;
                diffuseColor*=texture2D(map,ruv/roveTileSize);`);
        };
        material.customProgramCacheKey=()=> 'rove-surface-v1';
    }
    if(appearance){
        material.normalMap=maps.normal||null;material.roughnessMap=maps.roughness||null;material.metalnessMap=maps.metalness||null;
        material.roughness=maps.roughness?1:.5;material.metalness=maps.metalness?1:0;
        if(maps.emissive){
            material.emissiveMap=maps.emissive;
            material.emissive.setRGB(...vector(appearance.emissiveTint?.$color3,[1,1,1]),T.SRGBColorSpace);
            material.emissiveIntensity=Math.max(0,finite(appearance.emissiveStrength,1));
        }
        if(maps.color){
            const tint=new T.Color().setRGB(...vector(appearance.color?.$color3??appearance.color,[1,1,1]),T.SRGBColorSpace);
            material.userData.surfaceAppearance={tint,overlay,pixelated:appearance.pixelated===true};
            material.transparent=opacity<.999||!overlay;material.depthWrite=opacity>=.999&&overlay;material.alphaTest=overlay?0:.02;
            material.onBeforeCompile=shader=>{
                shader.uniforms.roveSurfaceTint={value:tint};
                shader.fragmentShader=shader.fragmentShader.replace('#include <common>','#include <common>\nuniform vec3 roveSurfaceTint;');
                shader.fragmentShader=shader.fragmentShader.replace('#include <map_fragment>',`vec4 surfaceTexel=texture2D(map,vMapUv);
                    vec3 baseColor=diffuseColor.rgb;
                    #if defined(USE_COLOR) || defined(USE_COLOR_ALPHA)
                        baseColor*=vColor.rgb;
                    #endif
                    #ifdef USE_COLOR_ALPHA
                        diffuseColor.a*=vColor.a;
                    #endif
                    diffuseColor.rgb=${overlay?'mix(baseColor,surfaceTexel.rgb*roveSurfaceTint,surfaceTexel.a)':'surfaceTexel.rgb*roveSurfaceTint'};
                    ${overlay?'':'diffuseColor.a*=surfaceTexel.a;'}`);
                shader.fragmentShader=shader.fragmentShader.replace('#include <color_fragment>','');
            };
            material.customProgramCacheKey=()=>`rove-appearance-${overlay?'overlay':'transparency'}-v1`;
        }
        if(maps.emissive||maps.metalness||maps.roughness||appearance.pixelated&&maps.color&&maps.normal){
            // Each scalar map is independent, unlike Three's packed G/B
            // convention. Read red directly so normal and scalar samplers
            // can use the same buffer. Emission is modulated by the albedo.
            const grid=appearance.pixelated===true&&!!maps.color;
            const compile=material.onBeforeCompile.bind(material);
            const program=material.customProgramCacheKey();
            material.onBeforeCompile=(shader,renderer)=>{
                compile(shader,renderer);
                const uv=name=>grid?'roveCell':'v'+name+'MapUv';
                let source=shader.fragmentShader;
                if(grid){
                    source=source.replace('#include <roughnessmap_fragment>',`
                        vec2 roveGrid=vec2(textureSize(map,0));
                        vec2 roveCell=(clamp(floor(vMapUv*roveGrid),vec2(0.0),roveGrid-1.0)+0.5)/roveGrid;
                        #include <roughnessmap_fragment>`);
                    // Keep the original continuous UVs for normal derivatives.
                    if(maps.normal)source=source.replace('#include <normal_fragment_maps>',
                        T.ShaderChunk.normal_fragment_maps.replaceAll('vNormalMapUv','roveCell'));
                }
                if(maps.roughness)source=source.replace('#include <roughnessmap_fragment>',
                    `float roughnessFactor = roughness * texture2D(roughnessMap,${uv('Roughness')}).r;`);
                if(maps.metalness)source=source.replace('#include <metalnessmap_fragment>',
                    `float metalnessFactor = metalness * texture2D(metalnessMap,${uv('Metalness')}).r;`);
                if(maps.emissive)source=source.replace('#include <emissivemap_fragment>',
                    `totalEmissiveRadiance *= texture2D(emissiveMap,${uv('Emissive')}).r;
                     totalEmissiveRadiance *= diffuseColor.rgb;`);
                shader.fragmentShader=source;
            };
            material.customProgramCacheKey=()=>program+(grid?'-pixel-grid':'')+'-scalar-maps-v2';
        }
    }
    return material;
}

export function decalMaterial(texture,opacity,uvRect=[1,1,0,0],repeat=false) {
    const material=new T.MeshStandardMaterial({map:texture,transparent:true,opacity,depthWrite:false,roughness:.85,side:T.DoubleSide,polygonOffset:true,polygonOffsetFactor:-2,polygonOffsetUnits:-2});
    material.userData.uvRect=uvRect;material.userData.repeatTexture=repeat;
    material.onBeforeCompile=shader=>{
        shader.uniforms.roveUvRect={value:new T.Vector4(...uvRect)};
        shader.vertexShader=shader.vertexShader.replace('#include <common>','#include <common>\nuniform vec4 roveUvRect;');
        shader.vertexShader=shader.vertexShader.replace('#include <uv_vertex>','#include <uv_vertex>\nvMapUv=vMapUv*roveUvRect.xy+roveUvRect.zw;');
        if(repeat)shader.fragmentShader=shader.fragmentShader.replace('#include <map_fragment>','diffuseColor *= texture2D(map, fract(vMapUv));');
    };
    material.customProgramCacheKey=()=>repeat?'rove-decal-repeat-v1':'rove-decal-crop-v1';
    return material;
}

export function transformOf(part) {
    const position=new T.Vector3(...vector(part.position)),scale=new T.Vector3(...vector(part.size,[1,1,1])).clampScalar(.001,1e6),rotation=new T.Quaternion();
    const r=part.frame?.$cframe?.rotation;
    if(Array.isArray(r)&&r.length===9&&r.every(n=>Number.isFinite(n))){const m=new T.Matrix4().set(r[0],r[1],r[2],0,r[3],r[4],r[5],0,r[6],r[7],r[8],0,0,0,0,1);rotation.setFromRotationMatrix(m).normalize();}
    return {position,scale,rotation};
}

// Interpolate rendering only. Never predict motion, modify the VM, or turn
// missing gravity/animation replication into invented character movement.
export class PoseTrack {
    constructor(pose,time){this.from=pose;this.to=pose;this.time=time;this.duration=0;this.received=time;}
    moving(time){return time<this.time+this.duration;}
    // Internal, read-only view: keep settled poses by reference and reuse one
    // interpolation scratch object per moving track. Followers must not add
    // their camera offsets to this position in place.
    view(time){
        if(!this.moving(time))return this.to;
        const out=this.scratch??={position:new T.Vector3(),scale:new T.Vector3(),rotation:new T.Quaternion()};
        const t=clamp((time-this.time)/this.duration,0,1);
        out.position.lerpVectors(this.from.position,this.to.position,t);
        out.scale.lerpVectors(this.from.scale,this.to.scale,t);
        out.rotation.slerpQuaternions(this.from.rotation,this.to.rotation,t);
        return out;
    }
    sample(time){
        const pose=this.view(time);
        return {position:pose.position.clone(),scale:pose.scale.clone(),rotation:pose.rotation.clone()};
    }
    update(pose,time,maxDuration=180){
        if(pose.position.equals(this.to.position)&&pose.rotation.angleTo(this.to.rotation)<1e-5&&pose.scale.equals(this.to.scale))return;
        const current=this.sample(time),teleport=current.position.distanceToSquared(pose.position)>64*64;
        this.from=teleport?pose:current;this.to=pose;this.duration=teleport?0:clamp(time-this.received,50,maxDuration);this.time=time;this.received=time;
    }
}
