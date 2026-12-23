// Pass the --nocapture output of the offline_roblox_api integration suite
// with ROVE_TEST_EDITABLE_FRAMES=1 on stdin. Supply an unused .png path to
// save Tide's last frame. Requires playwright-core and a local Chromium.
// See docs/editable-assets.md. This script never starts a server.
const assert=require('node:assert/strict');
const fs=require('node:fs'),path=require('node:path');
const {chromium}=require('playwright-core');
const root=path.resolve(__dirname,'..');
const log=fs.readFileSync(0,'utf8');
const frames=JSON.parse(log.match(/ROVE_TEST_EDITABLE_FRAMES (\[.*\])/)[1]);
const tide=log.match(/ROVE_TEST_TIDE_FRAME (\{.*\})/);
const output=process.argv[2];
if(output){
    assert.ok(tide,'include the Tide example test when requesting a screenshot');
    assert.ok(output.endsWith('.png')&&!fs.existsSync(output),'choose a new .png file');
}
assert.equal(frames.length,4);

async function run(){
    const browser=await chromium.launch({headless:true});
    try{
        const page=await browser.newPage({viewport:{width:320,height:320}});
        const failures=[];
        page.on('pageerror',e=>failures.push(e.message));
        page.on('console',msg=>{if(msg.type()==='error')failures.push(msg.text().slice(0,300));});
        await page.route('**/*',route=>{failures.push('unexpected network request');return route.abort();});
        await page.setContent('<div id="world" style="width:240px;height:240px;position:relative"></div><div id="icon"></div>');
        for(const file of ['gui-image.js','world-viewer.js'])await page.addScriptTag({path:path.join(root,'ui',file)});
        for(const forceSoftware of [true,false]){
            const receipt=await page.evaluate(async({frames,forceSoftware})=>{
                const world=document.getElementById('world');
                const requests=[];
                // Cache the presented pixels before WebGL discards its back
                // buffer. A static scene does not render on every animation tick.
                const canvas=document.createElement('canvas');
                const viewer=RoveWorld.mount(world,{forceSoftware,loadAsset:()=>{requests.push('asset');throw Error('unexpected request');},onPresent:source=>{
                    canvas.width=source.width;canvas.height=source.height;
                    canvas.getContext('2d').drawImage(source,0,0);
                }});
                viewer.setMode('script');
                const backend=viewer.backend;
                const entry={element:document.getElementById('icon')};
                const camera={frame:{$cframe:{position:[0,0,4],rotation:[1,0,0,0,1,0,0,0,1]}},fov:60};
                const probe=document.createElement('canvas');probe.width=probe.height=1;
                const ctx=probe.getContext('2d',{willReadFrequently:true});
                const sample=(source,dx=0)=>{
                    ctx.clearRect(0,0,1,1);
                    ctx.drawImage(source,Math.floor(source.width/2)+dx,Math.floor(source.height/2),1,1,0,0,1,1);
                    return [...ctx.getImageData(0,0,1,1).data];
                };
                const seen=[],masked=[],filters=[];
                try{
                    for(const [i,frame] of frames.entries()){
                        viewer.frame({...frame,camera});
                        if(frame.gui.length)RoveImage.apply(entry,frame.gui[0],null,()=>requests.push('receipt'),frame.localImages);
                        else RoveImage.clear(entry);
                        let center,icon,ok=false;
                        const until=performance.now()+3500;
                        while(performance.now()<until){
                            await new Promise(requestAnimationFrame);
                            center=sample(canvas);
                            const loader=entry.image?.variants.base?.loader;
                            icon=loader?.naturalWidth?sample(loader):null;
                            const expected=(p,n)=>p&&p[n]>75&&p[n]>p[2]*1.5&&p[n]>p[1-n]*1.5;
                            const painted=i===0?expected(center,0):i===1?expected(center,1):center[2]>center[0]&&center[2]>=center[1];
                            const displayed=i===3?!entry.element.children.length:expected(icon,i===0?0:1)&&entry.element.querySelector('svg use');
                            if(painted&&displayed){ok=true;break;}
                        }
                        seen.push({i,ok,center,icon});
                    }
                    // Isolate emission in darkness. Use real red and green
                    // PNGs from the fixture as full and zero red-channel masks.
                    const id=frames[0].gui[0].localImage;
                    const black={$color3:[0,0,0]};
                    const lighting={ClockTime:0,Brightness:0,Ambient:black,OutdoorAmbient:black,GlobalShadows:false};
                    const part=structuredClone(frames[0].parts[0]);
                    delete part.mesh.localTexture;
                    const colorId='local:editable:999';
                    const appearance={emissiveTint:{$color3:[0,1,0]},emissiveStrength:1,localMaps:{emissive:id}};
                    part.appearance=appearance;
                    for(const [mask,albedo,bright] of [[0,null,true],[1,null,false],[0,1,true],[0,0,false]]){
                        const localImages={...frames[mask].localImages};
                        if(albedo!==null){
                            localImages[colorId]=frames[albedo].localImages[id];
                            appearance.localMaps.color=colorId;
                        }
                        viewer.frame({...frames[0],parts:[part],lighting,camera,localImages});
                        let pixel,consecutive=0;
                        const until=performance.now()+3000;
                        while(performance.now()<until&&consecutive<3){
                            await new Promise(requestAnimationFrame);
                            pixel=sample(canvas);
                            // ACES filmic compresses linear (0,1,0) into
                            // sRGB (147,228,89); software only applies sRGB.
                            const expected=bright?(backend==='webgl'?[147,228,89]:[0,255,0]):[0,0,0];
                            const good=expected.every((v,i)=>Math.abs(pixel[i]-v)<=5);
                            consecutive=good?consecutive+1:0;
                        }
                        masked.push({mask,albedo,bright,pixel,ok:consecutive>=3});
                    }
                    // Keep both packets unchanged while toggling sampling.
                    // A 1-pixel albedo puts the bright center of the 3-pixel
                    // emissive mask under every pixel in pixelated mode.
                    const stripe=(...colors)=>{
                        const c=document.createElement('canvas');c.width=colors.length;c.height=1;
                        const paint=c.getContext('2d');
                        colors.forEach((s,i)=>{paint.fillStyle=s;paint.fillRect(i,0,1,1);});
                        return c.toDataURL().split(',')[1];
                    };
                    const pbrId='local:editable:998';
                    appearance.localMaps.normal=pbrId;
                    appearance.localMaps.roughness=appearance.localMaps.metalness=id;
                    const pbr=stripe('#8080ff'),white=stripe('white');
                    for(const shape of ['mask','color']){
                        const localImages={[id]:shape==='mask'?stripe('black','red','black'):white,
                            [colorId]:shape==='mask'?white:stripe('black','white'),[pbrId]:pbr};
                        for(const pixelated of [false,true,false]){
                            appearance.pixelated=pixelated;
                            viewer.frame({...frames[0],parts:[part],lighting,camera,localImages});
                            const until=performance.now()+3000;
                            let line,ready=0;
                            while(performance.now()<until&&ready<3){
                                await new Promise(requestAnimationFrame);
                                line=[-21,-2,2,21].map(dx=>sample(canvas,dx)[1]);
                                const [left,l,r,right]=line,lit=backend==='webgl'?228:255;
                                // The two interior probes land between 1.5 and
                                // 2.5 pixels from center, not on the center texel.
                                const correct=shape==='mask'
                                    ? pixelated?line.every(n=>Math.abs(n-lit)<=5)
                                        :Math.min(l,r)>=lit-12&&Math.min(left,right)>80&&Math.max(left,right)<lit-12
                                    : pixelated?l<=3&&r>=lit-5:l>65&&r>65&&r<lit-8&&Math.abs(r-l)<24;
                                ready=correct?ready+1:0;
                            }
                            filters.push({shape,pixelated,line,ok:ready===3});
                        }
                    }
                    if(backend!==viewer.backend)throw Error('Renderer changed during smoke test');
                }finally{viewer.dispose();entry.element.replaceChildren();}
                return {backend,requests,seen,masked,filters,remaining:world.children.length};
            },{frames,forceSoftware});
            console.log(JSON.stringify(receipt));
            assert.equal(receipt.backend,forceSoftware?'software':'webgl','unexpected fallback in pixel check');
            assert.equal(receipt.remaining,0);
            assert.deepEqual(receipt.requests,[]);
            assert.deepEqual(failures,[]);
            assert.ok(receipt.seen.every(f=>f.ok),'pixel mismatch: '+receipt.backend);
            assert.ok(receipt.masked.every(f=>f.ok),'masked light mismatch: '+receipt.backend);
            assert.ok(receipt.filters.every(f=>f.ok),'pixel grid mismatch: '+receipt.backend);
        }
        if(tide)for(const forceSoftware of [true,false]){
            await showTide(page,JSON.parse(tide[1]),failures,forceSoftware);
        }
    }finally{await browser.close();}
}
async function showTide(page,frame,failures,forceSoftware){
    await page.setViewportSize({width:1080,height:600});
    await page.addStyleTag({content:`
        body{margin:0;overflow:hidden}
        #world{width:100vw!important;height:100vh!important}
        #icon,#caption{position:absolute;z-index:2}
        #caption{text-align:center;font-family:sans-serif}
        .gui-image-layer{position:absolute;inset:0}
        .gui-image{display:block;width:100%;height:100%;overflow:hidden}
    `});
    const receipt=await page.evaluate(async({frame,forceSoftware})=>{
        const container=document.getElementById('world'),requests=[];
        const viewer=RoveWorld.mount(container,{forceSoftware,loadAsset:()=>{requests.push('asset');throw Error('unexpected request');},
            onPresent:canvas=>ctx.drawImage(canvas,0,0,160,96)});
        const label=frame.gui.find(node=>node.class==='TextLabel');
        const icon=frame.gui.find(node=>node.class==='ImageLabel');
        const caption=document.createElement('div');
        caption.id='caption';caption.textContent=label.text;
        const rgb=color=>'rgb('+color.$color3.map(c=>Math.round(c*255)).join(',')+')';
        caption.style.color=rgb(label.textColor);
        caption.style.background=rgb(label.background);
        document.body.append(caption);
        const entry={element:document.getElementById('icon')};
        for(const [el,gui] of [[entry.element,icon],[caption,label]]){
            const [x,y,w,h]=gui.box;
            Object.assign(el.style,{left:x+'px',top:y+'px',width:w+'px',height:h+'px',
                lineHeight:h+'px',fontSize:gui.textSize+'px'});
        }
        RoveImage.apply(entry,icon,null,()=>requests.push('receipt'),frame.localImages);
        viewer.setMode('script');
        const camera={frame:{$cframe:{position:[-1.33,4,5.7],rotation:[1,0,0,0,1,0,0,0,1]}},fov:46};
        viewer.frame({...frame,camera});
        const probe=document.createElement('canvas');
        probe.width=160;probe.height=96;
        const ctx=probe.getContext('2d',{willReadFrequently:true});
        const until=performance.now()+4000;
        let count=0,ready=0;
        while(performance.now()<until&&ready<3){
            await new Promise(requestAnimationFrame);
            const pixels=ctx.getImageData(0,0,160,96).data;
            count=0;
            for(let i=0;i<pixels.length;i+=4)if(pixels[i]>pixels[i+2]*1.35&&pixels[i]>75)count++;
            ready=count>=250&&entry.element.querySelector('svg use')?ready+1:0;
        }
        window.disposeTide=()=>{viewer.dispose();RoveImage.clear(entry);caption.remove();};
        return {backend:viewer.backend,caption:label.text,requests,warmPixels:count,ready};
    },{frame,forceSoftware});
    console.log(JSON.stringify(receipt));
    assert.equal(receipt.backend,forceSoftware?'software':'webgl','unexpected fallback in Tide');
    assert.deepEqual(receipt.requests,[]);
    assert.equal(receipt.caption,'Afterglow');
    assert.equal(receipt.ready,3,'Tide panel did not paint');
    assert.deepEqual(failures,[]);
    if(output&&!forceSoftware)await page.screenshot({path:output});
    await page.evaluate(()=>window.disposeTide());
}
run().catch(err=>{console.error(err);process.exitCode=1;});
