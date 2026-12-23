// Feed the --nocapture output of the perihelion integration test on stdin
// with ROVE_TEST_EFFECT_FRAMES=1. No server or downloaded assets.
const assert=require('node:assert/strict');
const fs=require('node:fs'),path=require('node:path');
const {chromium}=require('playwright-core');
const log=fs.readFileSync(0,'utf8');
const frames=JSON.parse(log.match(/ROVE_TEST_EFFECT_FRAMES (\[.*\])/)[1]);
const lamps=JSON.parse(log.match(/ROVE_TEST_LAMP_FRAMES (\[.*\])/)[1]);
const output=process.argv[2];
if(output)assert.ok(output.endsWith('.png')&&!fs.existsSync(output),'choose an unused .png name');
assert.equal(frames.length,3);
async function run(){
    const browser=await chromium.launch({headless:true});
    try {
        const page=await browser.newPage({viewport:{width:800,height:600}});
        const errors=[];
        page.on('pageerror',e=>errors.push(e.message));
        page.on('console',msg=>{if(msg.type()==='error')errors.push(msg.text().slice(0,550));});
        await page.route('**/*',r=>{errors.push('unexpected network request');return r.abort();});
        await page.setContent('<style>*{margin:0}#world,#overlay{position:absolute;inset:0}canvas{display:block}#world canvas{width:100%;height:100%}</style><div id="world"></div><div id="overlay"></div>');
        await page.addScriptTag({path:path.resolve(__dirname,'../ui/world-viewer.js')});

        for(const forceSoftware of [true,false]){
            const result=await page.evaluate(async ({frames,forceSoftware})=>{
                const root=document.getElementById('world'),overlay=document.getElementById('overlay');
                const requests=[];
                const noFetch=()=>{requests.push('unexpected asset');return null;};
                // WebGL may discard the drawing buffer once the browser
                // presents. Read at paint time, never by forcing extra draws.
                let current;
                const viewer=RoveWorld.mount(root,{forceSoftware,loadAsset:noFetch,onPresent:()=>{current=capture();}});
                viewer.setMode('script');
                const gui=new RoveWorld.GuiEffects(overlay,noFetch);
                const canvas=root.querySelector('canvas'),probe=document.createElement('canvas');
                probe.width=800;probe.height=600;
                const ctx=probe.getContext('2d',{willReadFrequently:true});
                const step=()=>new Promise(done=>requestAnimationFrame(done));
                const capture=()=>{
                    ctx.clearRect(0,0,800,600);
                    ctx.drawImage(canvas,0,0,800,600);
                    return ctx.getImageData(0,0,800,600).data;
                };
                const metrics=data=>{
                    let cyan=0,red=0,gold=0,nonBlack=0;
                    for(let i=0;i<data.length;i+=4){
                        const r=data[i],g=data[i+1],b=data[i+2];
                        if(g>95&&b>130&&r<g*.85)cyan++;
                        if(r>134&&b<r*.8)red++;
                        if(r>175&&g>126&&b<g*.91)gold++;
                        if(b>5)nonBlack++;
                    }
                    return {cyan,red,gold,nonBlack};
                };
                const show=frame=>{viewer.frame(frame);gui.update(frame);};
                show(frames[0]);
                let initial;
                for(let i=0;i<90;i++){
                    await step();
                    initial=current;
                    if(!initial)continue;
                    if(metrics(initial).red>3000&&overlay.querySelector('canvas')&&viewer.stats.pending===0)break;
                }
                const layer=overlay.querySelector('canvas');
                show(frames[1]);
                for(let i=0;i<4;i++)await step();
                const final=current,stats=metrics(final);
                let changed=0;
                for(let i=0;i<final.length;i+=4)if(Math.abs(final[i]-initial[i])+Math.abs(final[i+1]-initial[i+1])>58)changed++;
                const sky=overlay.querySelector('canvas');
                let stars=0;
                if(sky){
                    const rgba=sky.getContext('2d').getImageData(0,0,sky.width,sky.height).data;
                    for(let i=3;i<rgba.length;i+=4)if(rgba[i]>64)stars++;
                }
                window.testClear=async()=>{
                    show(frames[2]);
                    for(let i=0;i<4;i++)await step();
                    const clear=metrics(current);
                    gui.clear();viewer.dispose();
                    return {clear,children:overlay.children.length+root.children.length};
                };
                return {backend:viewer.backend,initial:metrics(initial),stats,changed,stars,
                    reused:layer===sky,layers:overlay.children.length,requests};
            },{frames,forceSoftware});
            if(output&&!forceSoftware)await page.screenshot({path:output});
            const blank=await page.evaluate(()=>window.testClear());
            console.log(JSON.stringify({...result,...blank}));
            assert.deepEqual(errors,[]);
            assert.equal(result.backend,forceSoftware?'software':'webgl');
            assert.deepEqual(result.requests,[]);
            assert.equal(result.layers,1);
            assert.equal(result.reused,true);
            assert.ok(result.stars>125);
            assert.ok(result.stats.red>3000&&result.stats.cyan>100&&result.stats.gold>100);
            assert.ok(result.changed>125);
            assert.equal(blank.clear.red+blank.clear.cyan,0);
            assert.equal(blank.children,0);
        }
        if(lamps)for(const forceSoftware of [true,false]){
            const result=await page.evaluate(async({lamps,forceSoftware})=>{
                const root=document.getElementById('world');
                const viewer=RoveWorld.mount(root,{forceSoftware,onPresent:canvas=>{
                    ctx.clearRect(0,0,800,600);
                    ctx.drawImage(canvas,0,0,800,600);
                }});
                viewer.setMode('script');
                const probe=document.createElement('canvas');
                probe.width=800;probe.height=600;
                const samples=[],ctx=probe.getContext('2d',{willReadFrequently:true});
                for(const frame of [...lamps,lamps[1]]){
                    viewer.frame(frame);
                    for(let i=0;i<5;i++)await new Promise(done=>requestAnimationFrame(done));
                    samples.push([400,525,738].map(x=>[...ctx.getImageData(x,300,1,1).data].slice(0,3)));
                }
                viewer.dispose();
                return {lights:viewer.backend,samples};
            },{lamps,forceSoftware});
            console.log(JSON.stringify(result));
            assert.deepEqual(errors,[]);
            const [dark,red,green,turned,blue,off]=result.samples;
            assert.equal(result.lights,forceSoftware?'software':'webgl');
            assert.ok(red[0][0]>dark[0][0]+60&&red[1][0]>dark[1][0]+20);
            assert.ok(green[0][1]>dark[0][1]+60&&green[1][1]<=dark[1][1]+3);
            assert.ok(blue[0][2]>dark[0][2]+60&&blue[1][2]>dark[1][2]+60);
            assert.deepEqual(turned,dark);
            assert.deepEqual(off,dark);
            assert.deepEqual(result.samples.at(-1),red);
        }
        const layers=await page.evaluate(()=>{
            const overlay=document.getElementById('overlay');
            const gui=new RoveWorld.GuiEffects(overlay,()=>null);
            const sprite=(id,z,rgb)=>{
                const data=new Uint8Array(44),view=new DataView(data.buffer);
                for(const [i,n] of [[0,60],[4,50],[24,64],[28,20]])view.setFloat32(i,n,true);
                data.set([...rgb,255],36);
                return {id,parent:'frame',kind:'gui',z,count:1,data:btoa(String.fromCharCode(...data))};
            };
            let effects=[sprite('near',3,[0,255,0]),sprite('far',1,[255,0,0])];
            const draw=extra=>gui.update({gui:[{id:'frame',box:[40,42,40,16,90],...extra}],viewport:[800,600],effects});
            draw({clipsDescendants:true});
            const layer=overlay.querySelector('canvas');
            const pixel=(x,y)=>[...layer.getContext('2d').getImageData(x-parseInt(layer.style.left),y-parseInt(layer.style.top),1,1).data];
            const center=pixel(60,50), outside=pixel(45,50);
            effects=[{...effects[0],z:0},effects[1]];
            draw({clip:[44,34,20,32],paintOrder:6});
            const red=pixel(45,50),clipped=pixel(70,50),z=layer.style.zIndex;
            draw({clipPolygon:[[20,25],[60,25],[60,75],[20,75]]});
            const polygon=pixel(61,50),inside=pixel(59,50);
            const reused=layer===overlay.querySelector('canvas');
            effects=[{...effects[0],data:'invalid'}];
            draw({});
            const children=overlay.children.length;
            gui.clear();
            return {center,outside,red,clipped,z,polygon,inside,reused,children};
        });
        const empty=[0,0,0,0],red=[255,0,0,255];
        assert.deepEqual(layers,{center:[0,255,0,255],outside:empty,red,clipped:empty,
            z:'6',polygon:empty,inside:red,reused:true,children:0});
        assert.deepEqual(errors,[]);
        console.log('GUI rotation, both clip modes, order, reuse and cleanup passed');
    } finally { await browser.close(); }
}
run().catch(e=>{console.error(e);process.exitCode=1;});
