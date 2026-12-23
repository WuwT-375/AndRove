const {test}=require('node:test');
const assert=require('node:assert/strict');
const vm=require('node:vm');
const path=require('node:path');
const esbuild=require('../../ui/node_modules/esbuild');

const bundle=esbuild.buildSync({
    entryPoints:[path.join(__dirname,'../../desktop/src/lib/uipreview/scene.ts')],
    bundle:true,format:'cjs',write:false,logLevel:'silent',
}).outputFiles[0].text;
const flush=()=>new Promise(setImmediate);

class Element {
    constructor(tag='div'){
        this.tagName=tag.toUpperCase();this.children=[];this.listeners=new Map();
        this.dataset={};this.style={};this.classList={toggle(){}};
    }
    setAttribute(){}
    setPointerCapture(){}
    matches(selector){return selector===':disabled'&&this.disabled;}
    append(child){this.children.push(child);}
    contains(child){return this===child||this.children.includes(child);}
    remove(){}
    addEventListener(name,fn){this.listeners.set(name,fn);}
    removeEventListener(name){this.listeners.delete(name);}
    fire(type,data={}){this.listeners.get(type)?.({type,button:0,pointerId:5,clientX:10,clientY:15,stopPropagation(){},...data});}
}

function setup(send){
    const root=new Element(),window=new Element(),actions=[],errors=[];
    let under=null;
    const document={createElement:tag=>new Element(tag),elementFromPoint:()=>under};
    const context=vm.createContext({module:{exports:{}},window,document});
    vm.runInContext(bundle,context);
    const {GuiScene,clipping}=context.module.exports;
    const scene=new GuiScene({root,enabled:()=>true,onError:e=>errors.push(e),
        send:async action=>{actions.push(action.kind);await send?.(action);}});
    const update=props=>scene.update({gui:props===null?[]:[{
        id:'b',class:'ImageButton',interactive:true,pointerTarget:'b',box:[0,0,80,40,0],
        z:2000,paintOrder:0,...props,
    }]});
    update({});
    const button=root.children[0];under=button;
    return {scene,window,button,actions,errors,update,clipping,hover:el=>under=el};
}

test('desktop release uses the actual clipped element, not pointer capture',async()=>{
    const {scene,button,window,actions,hover,update}=setup();
    assert.equal(button.style.zIndex,'0');
    const image=new Element('img');
    button.append(image);
    hover(image);
    button.fire('pointerdown');
    window.fire('pointerup',{pointerId:6});
    window.fire('pointerup');
    button.fire('lostpointercapture');
    update({paintOrder:2});
    assert.equal(button.style.zIndex,'2');
    button.fire('pointerdown');
    hover(null);
    window.fire('pointerup');
    await flush();
    assert.deepEqual(actions,['pointer_down','pointer_up','pointer_down','pointer_cancel']);
    scene.dispose();
});

test('desktop cancellation, removal, focus loss and hiding never activate the button',async()=>{
    for(const reason of ['pointercancel','lostpointercapture','removed','blur','disabled','clip','clear']){
        const {scene,button,window,actions,update}=setup();
        button.fire('pointerdown');
        if(reason==='removed')update(null);
        else if(reason==='disabled')update({buttonEnabled:false,pointerTarget:''});
        else if(reason==='clip')update({clipPolygon:[]});
        else if(reason==='blur')scene.releasePointer();
        else if(reason==='clear')scene.clear();
        else (reason==='lostpointercapture'?button:window).fire(reason);
        window.fire('pointerup');
        await flush();
        assert.deepEqual(actions,['pointer_down','pointer_cancel'],reason);
        scene.dispose();
    }
});

test('desktop teardown completes an in-flight press but never releases a rejected one',async()=>{
    let finish;
    const waiting=setup(()=>new Promise(resolve=>{finish=resolve;}));
    waiting.button.fire('pointerdown');
    await flush();
    waiting.scene.dispose();
    finish();
    await flush();
    assert.deepEqual(waiting.actions,['pointer_down','pointer_cancel']);
    finish();
    const rejected=setup(()=>{throw new Error('disabled');});
    rejected.button.fire('pointerdown');
    rejected.window.fire('pointerup');
    await flush();
    assert.deepEqual(rejected.actions,['pointer_down']);
    assert.deepEqual(rejected.errors,['disabled']);
    rejected.scene.dispose();
});

test('desktop and browser compute the same visible polygon',()=>{
    const {scene,clipping}=setup();
    const web=vm.createContext({window:{}});
    vm.runInContext(require('node:fs').readFileSync(path.join(__dirname,'../../ui/gui-clip.js'),'utf8'),web);
    const polygon=[[50,0],[100,50],[50,100],[0,50]];
    for(const box of [[0,0,16,20,0],[10,15,60,40,-42],[30,15,20,80,90]]){
        for(const shape of [polygon,[],null]){
            const args=[box,[0,0,100,50],shape];
            assert.deepEqual({...clipping(...args)},{...web.window.RoveGuiClip.clipping(...args)});
        }
    }
    scene.dispose();
});
