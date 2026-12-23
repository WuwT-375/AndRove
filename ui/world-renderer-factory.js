import {WebGLRenderer} from 'three';
import {SoftwareWorldRenderer} from './software-world-renderer.js';

// Three resets info before shadowMap.render, then adds scene draws to the
// same counters. Measure the actual pass, including culling and instancing.
export function shadowCounter(renderer) {
    const map=renderer.shadowMap, info=renderer.info?.render;
    if(renderer.roveBackend!=='webgl'||!info||typeof map?.render!=='function')return null;
    const original=map.render;
    let calls=0, triangles=0;
    map.render=function(...args){
        const beforeCalls=info.calls, beforeTriangles=info.triangles;
        const result=original.apply(this,args);
        calls=info.calls-beforeCalls;
        triangles=info.triangles-beforeTriangles;
        return result;
    };
    return {
        counts(){
            const shadowDrawCalls=Math.min(info.calls,Math.max(0,calls));
            const shadowTriangles=Math.min(info.triangles,Math.max(0,triangles));
            return {drawCalls:info.calls-shadowDrawCalls,triangles:info.triangles-shadowTriangles,
                shadowDrawCalls,shadowTriangles};
        },
        dispose(){map.render=original;}
    };
}

export function createWorldRenderer({forceSoftware=false,canvasFactory=()=>document.createElement('canvas'),webGLFactory=options=>new WebGLRenderer(options)}={}) {
    if(!forceSoftware)for(const attributes of [
        {antialias:true,powerPreference:'default',alpha:false,depth:true,stencil:false,failIfMajorPerformanceCaveat:false},
        {antialias:false,powerPreference:'low-power',alpha:false,depth:true,stencil:false,failIfMajorPerformanceCaveat:false}
    ]) {
        const canvas=canvasFactory();let context;
        try {
            context=canvas.getContext('webgl2',attributes);
            if(!context||context.isContextLost())continue;
            const renderer=webGLFactory({canvas,context,...attributes});renderer.roveBackend='webgl';return renderer;
        }catch{/* The next attempt uses a new canvas and lighter settings. */}
        finally{if(context&&context.isContextLost?.())context=null;}
        // A failed constructor must not retain an allocated GPU context.
        try{context?.getExtension('WEBGL_lose_context')?.loseContext();}catch{}
    }
    return new SoftwareWorldRenderer({canvas:canvasFactory()});
}
