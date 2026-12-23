// Count actual presentation calls in Chromium; changing only the DOM overlay
// shouldn't cost a new rasterization of a static scene.
const assert = require('node:assert/strict');
const { chromium } = require('playwright-core');
const path = require('node:path');
const viewerPath=process.argv.slice(2).find(a=>!a.startsWith('--'))||path.resolve(__dirname,'../ui/world-viewer.js');
const measure=process.argv.includes('--measure');
async function run(){
    const browser=await chromium.launch({headless:true});
    try{
        for(const forceSoftware of [true,false]){
            const page=await browser.newPage({viewport:{width:400,height:300}});
            const errors=[];
            page.on('pageerror',e=>errors.push(e.message));
            await page.route('**/*',r=>{errors.push('network');return r.abort();});
            await page.setContent('<div id="root" style="position:relative;width:320px;height:240px"></div>');
            await page.addScriptTag({path:viewerPath});
            const result=await page.evaluate(async forceSoftware=>{
                const root=document.getElementById('root');
                let draws=0;
                const proto=forceSoftware?CanvasRenderingContext2D.prototype:WebGL2RenderingContext.prototype;
                const method=forceSoftware?'putImageData':'drawElementsInstanced',original=proto[method];
                proto[method]=function(...args){
                    if(root.contains(this.canvas))draws++;
                    return original.apply(this,args);
                };
                const viewer=RoveWorld.mount(root,{forceSoftware,immutableFrames:true});
                const backend=viewer.backend;
                const wait=async n=>{while(n--)await new Promise(requestAnimationFrame)};
                const sample=async n=>{const before=draws;await wait(n);return draws-before;};
                viewer.setMode('script');
                const scene=x=>({parts:[{id:'part',position:[x,0,0],size:[1,1,1],color:{$color3:[1,0,0]},castShadow:false}],
                    camera:{frame:{$cframe:{position:[0,0,4],rotation:[1,0,0,0,1,0,0,0,1]}},fov:60},
                    lighting:{GlobalShadows:false},gui:[],players:[]});
                viewer.frame(scene(0));
                await wait(12);
                const initial=draws, idle=await sample(30);
                const before=draws;
                for(let i=0;i<5;i++){
                    viewer.frame({...scene(0),sequence:i,gui:[{text:String(i)}],effects:[{kind:'gui',data:String(i)}]});
                    await wait(4);
                }
                const repeated=draws-before;
                viewer.frame(scene(1));
                const moving=await sample(20), settled=await sample(16);
                root.style.width='260px';
                const resized=await sample(10);
                viewer.setMode('free');
                const camera=await sample(12);
                const canvas=root.querySelector('canvas');
                canvas.dispatchEvent(new WheelEvent('wheel',{deltaY:100,bubbles:true,cancelable:true}));
                const wheel=await sample(12);
                viewer.frame(scene(-1));
                viewer.dispose();
                const disposed=await sample(4);
                proto[method]=original;
                return {backend,initial,idle,repeated,moving,settled,resized,camera,wheel,disposed};
            },forceSoftware);
            console.log(JSON.stringify(result));
            assert.deepEqual(errors,[]);
            assert.equal(result.backend,forceSoftware?'software':'webgl');
            assert.ok(result.initial>0&&result.moving>0&&result.resized>0&&result.camera>0&&result.wheel>0);
            assert.equal(result.disposed,0);
            if(!measure){
                assert.equal(result.idle,0);
                assert.equal(result.repeated,0);
                assert.equal(result.settled,0);
                assert.ok(result.resized<=2);
            }
            await page.close();
        }
    }finally{await browser.close();}
}
run().catch(e=>{console.error(e);process.exitCode=1;});
