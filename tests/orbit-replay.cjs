// Build with a local --nocapture trace (see docs/preview-effects.md).
// This is an original offline demo, not a general-purpose session recorder.
const fs = require('node:fs');
const path = require('node:path');
const assert = require('node:assert/strict');

function recording(log) {
    const [,end]=JSON.parse(log.match(/ROVE_TEST_EFFECT_FRAMES (\[.*\])/)[1]);
    const steps=Array.from(log.matchAll(/ROVE_ORBIT_FRAME (\[.*\])/g),m=>JSON.parse(m[1]));
    assert.ok(steps.length===90,'incomplete Perihelion motion trace');
    // Preserve the final trail aging between the last two Heartbeats.
    assert.deepEqual(steps.at(-1).filter(e=>e.kind==='particles'),end.effects.filter(e=>e.kind==='particles'));
    steps[steps.length-1]=end.effects;
    const {camera,lighting,viewport,localImages}=end;
    assert.deepEqual(viewport,[800,600]);
    assert.equal(Object.keys(localImages).length,2);
    const gui=end.gui.map(({id,box,paintOrder,clip,clipsDescendants})=>({id,box,paintOrder,clip,clipsDescendants}));
    const fixed=end.effects.filter(e=>e.kind==='beam'||e.kind==='gui');
    const tracks=end.effects.filter(e=>e.kind==='trail'||e.kind==='particles');
    assert.equal(fixed.length,7);
    assert.equal(tracks.length,7);
    const motion=steps.map(step=>{
        const sprites=step.filter(e=>e.kind==='particles');
        assert.equal(sprites.length,5);
        return tracks.map(({id,kind})=>{
            const e=step.find(row=>row.id===id&&row.kind===kind);
            if(!e){assert.equal(kind,'trail');return null;}
            assert.equal(Buffer.from(e.data,'base64').length,e.count*(kind==='trail'?32:44));
            return [e.count,e.data];
        });
    });
    const headers=tracks.map(({count,data,...fields})=>fields);
    return {base:{camera,lighting,viewport,localImages,gui,parts:[],effects:fixed},headers,motion};
}

function play({base,headers,motion}){
    const get=id=>document.getElementById(id);
    const stage=get('stage'),toggle=get('toggle'),timeline=get('timeline'),speed=get('speed');
    const readout=get('readout'),status=get('backend'),viewport=get('viewport');
    const fit=()=>stage.style.transform='scale('+(viewport.clientWidth/800)+')';
    fit();
    new ResizeObserver(fit).observe(viewport);
    const viewer=RoveWorld.mount(get('world'),{
        immutableFrames:true,
        onBackendChange:value=>status.textContent=value==='webgl'?'WebGL':'Software'
    });
    viewer.setMode('script');
    const gui=new RoveWorld.GuiEffects(get('sky'),()=>null);
    gui.update(base);
    const last=motion.length-1;
    let index=-1,playing=false,raf=null,t0=0,anchor=0;
    const pad=i=>String(i).padStart(2,'0');
    timeline.max=last;
    function display(i){
        i=Math.min(last,Math.max(0,Math.round(i)));
        if(index===i)return;
        index=i;
        const effects=base.effects.slice();
        motion[i].forEach((sample,n)=>{
            if(sample)effects.push({...headers[n],count:sample[0],data:sample[1]});
        });
        effects.sort((a,b)=>a.id<b.id?-1:a.id>b.id?1:0);
        viewer.frame({...base,effects});
        readout.textContent=pad(i+1)+' / '+motion.length;
        timeline.value=i;
        timeline.setAttribute('aria-valuetext','Frame '+(i+1)+' of '+motion.length);
        timeline.style.setProperty('--done',100*i/last+'%');
    }
    function move(now){
        if(!playing)return;
        display(anchor+(now-t0)*.03*Number(speed.value));
        if(index===last)pause();
        else raf=requestAnimationFrame(move);
    }
    function pause(){
        if(raf!=null)cancelAnimationFrame(raf);
        raf=null;playing=false;toggle.textContent=index===last?'Replay':'Play';
    }
    function resume(){
        pause();
        if(index===last)display(0);
        anchor=index;t0=performance.now();
        playing=true;toggle.textContent='Pause';raf=requestAnimationFrame(move);
    }
    toggle.onclick=()=>playing?pause():resume();
    timeline.oninput=()=>{display(Number(timeline.value));pause();};
    speed.onchange=()=>{if(playing)resume();};
    get('restart').onclick=()=>{display(0);resume();};
    document.addEventListener('visibilitychange',()=>{if(document.hidden)pause();});
    document.addEventListener('keydown',event=>{
        if(event.altKey||event.ctrlKey||event.metaKey||event.target.matches('button,input,select'))return;
        if(event.code==='Space'){event.preventDefault();toggle.click();}
        if(event.key==='ArrowLeft'||event.key==='ArrowRight'){
            event.preventDefault();
            display(index+(event.key==='ArrowLeft'?-1:1));pause();
        }
    });
    display(last);
    pause();
    window.addEventListener('pagehide',e=>{
        pause();
        if(!e.persisted){viewer.dispose();gui.clear();}
    });
}

function build(dest){
    assert.ok(dest?.endsWith('.html'),'choose a new .html file');
    const data=recording(fs.readFileSync(0,'utf8'));
    const library=fs.readFileSync(path.resolve(__dirname,'../ui/world-viewer.js'),'utf8');
    const license=fs.readFileSync(path.resolve(__dirname,'../ui/node_modules/three/LICENSE'),'utf8');
    const page=fs.readFileSync(path.join(__dirname,'orbit-replay.html'),'utf8');
    assert.ok(!/<\/script/i.test(library));
    const json=JSON.stringify(data).replaceAll('<','\\u003c');
    const html=page+'\n<!--\n'+license+'\n-->\n<script>'+library+'\n</script>\n<script>('+play.toString()+')('+json+')</script>\n</html>\n';
    fs.writeFileSync(dest,html,{flag:'wx'});
    console.log('Perihelion:',data.motion.length,'frames,',Buffer.byteLength(html),'bytes');
}
build(process.argv[2]);
