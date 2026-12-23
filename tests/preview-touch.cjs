// Exercise real browser pointer capture and the exact web/desktop scroll bridge
// against a local empty document. No worker, account or external requests.
const {chromium}=require('playwright-core');
const esbuild=require('../ui/node_modules/esbuild');
const path=require('node:path');
const assert=require('node:assert/strict');

async function check(browser,desktop) {
    const page=await browser.newPage({viewport:{width:360,height:500},hasTouch:true});
    const errors=[];
    page.on('pageerror',e=>errors.push(e.message));
    await page.route('**/*',r=>{errors.push('unexpected network');return r.abort();});
    await page.setContent('<style>body{margin:0}#root{position:relative;width:360px;height:500px}button{position:absolute;top:0;left:0;width:300px;height:380px}</style><div id="root"></div>');
    if (desktop) {
        const code=esbuild.buildSync({entryPoints:[path.join(__dirname,'../desktop/src/lib/uipreview/scene.ts')],
            write:false,bundle:true,format:'iife',globalName:'UiPreview'}).outputFiles[0].text;
        await page.addScriptTag({content:code});
    } else {
        for(const file of ['world-viewer.js','gui-scroll.js'])await page.addScriptTag({path:path.join(__dirname,'../ui',file)});
    }
    await page.evaluate(desktop=>{
        const root=document.querySelector('#root');
        window.packets=[];
        const frame={id:'button',class:'ImageButton',name:'Slide',interactive:true,pointerTarget:'button',
            scrollTarget:'list',box:[0,0,300,380,0],z:1};
        const send=async a=>{packets.push(a);};
        if(desktop) {
            const scene=new UiPreview.GuiScene({root,enabled:()=>true,toLocal:(x,y)=>[x,y],send,
                onError:e=>{throw new Error(e);}});
            scene.update({gui:[frame]});
            window.dispose=()=>scene.dispose();
        }else {
            const button=document.createElement('button');
            button.dataset.instance='button';
            root.append(button);
            const hover=new RoveWorld.GuiHover(root,()=>true,send);
            const scroll=RoveGuiScroll.create({surface:root,send,cancelButton:()=>send({kind:'pointer_cancel'})});
            scroll.update(button,frame);
            window.dispose=()=>{hover.destroy();scroll.destroy();};
        }
    },desktop);
    await page.mouse.move(32,25);
    await page.mouse.move(200,90,{steps:12});
    await page.mouse.move(331,92);
    const boundaries=await page.evaluate(()=>packets.splice(0));
    assert.deepEqual(boundaries.map(a=>a.kind),['pointer_enter','pointer_leave']);
    assert.deepEqual(boundaries.map(a=>a.position),[[32,25],[331,92]]);
    await page.touchscreen.tap(100,240);
    const tap=await page.evaluate(()=>packets.splice(0));
    assert.ok(!tap.some(p=>p.kind==='scroll_release'||p.kind==='pointer_cancel'));
    if(desktop) assert.ok(tap.some(p=>p.kind==='pointer_up'));
    const dev=await page.context().newCDPSession(page);
    const contact=(type,y)=>dev.send('Input.dispatchTouchEvent',{
        type,touchPoints:y===null?[]:[{x:120,y}],modifiers:0
    });
    await contact('touchStart',310);
    for(let i=1;i<=6;i++)await contact('touchMove',310-i*30);
    await contact('touchEnd',null);
    const actions=await page.evaluate(()=>{dispose();return packets;});
    assert.deepEqual(errors,[]);
    assert.equal(actions.filter(p=>p.kind==='pointer_cancel').length,1);
    assert.equal(actions.filter(p=>p.kind==='pointer_up').length,0);
    const distance=actions.reduce((n,p)=>n+(p.delta?.[1]||0),0);
    assert.ok(Math.abs(distance-180)<0.1, JSON.stringify(actions));
    const releases=actions.filter(p=>p.kind==='scroll_release');
    assert.equal(releases.length,1,JSON.stringify(actions));
    assert.equal(releases[0].id,'list');
    assert.ok(releases[0].velocity[1]>0&&releases[0].velocity[1]<=8192);
    console.log(JSON.stringify({frontend:desktop?'desktop':'web',distance,coast:true,cancelled:true,tap:true,boundaries:boundaries.length}));
    await page.close();
}

(async()=>{
    const browser=await chromium.launch({headless:true});
    try{for(const desktop of [false,true]) await check(browser,desktop);}
    finally{await browser.close();}
})().catch(e=>{console.error(e);process.exitCode=1;});
