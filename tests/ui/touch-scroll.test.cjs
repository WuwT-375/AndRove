const {test}=require('node:test');
const assert=require('node:assert/strict');
const path=require('node:path');
const vm=require('node:vm');
const bundle=require('../../ui/node_modules/esbuild').buildSync({
    entryPoints:[path.resolve(__dirname,'../../ui/touch-scroll.ts')], bundle:true, format:'cjs',write:false
}).outputFiles[0].text;
const context=vm.createContext({module:{exports:{}}});
vm.runInContext(bundle,context);
const {TouchScroll}=context.module.exports;
const tick=()=>new Promise(setImmediate);

function harness(options={}) {
    const listeners=new Map();
    const win={addEventListener:(k,f)=>listeners.set(k,f),removeEventListener:k=>listeners.delete(k)};
    const surface={...win,ownerDocument:{defaultView:win}},button={dataset:{},style:{},parentElement:surface,tagName:'BUTTON'};
    const actions=[],cancelled=[],errors=[];
    const scroll=new TouchScroll({
        surface,enabled:()=>true,send:async a=>actions.push(JSON.parse(JSON.stringify(a))),
        cancelButton:p=>cancelled.push(p),onError:e=>errors.push(e.message),...options
    });
    scroll.update(button,'list');
    const fire=(type,y,ms,extra={})=>{
        let blocked=false;
        listeners.get(type)?.({type,isTrusted:true,pointerType:'touch',pointerId:2,isPrimary:true,target:button,
            clientX:80,clientY:y,button:0,timeStamp:ms,cancelable:true,preventDefault(){blocked=true;},...extra});
        return blocked;
    };
    return {scroll,actions,errors,cancelled,fire,listeners,button};
}

test('small tap or a second contact never swallows the button or supplies momentum',async()=>{
    const h=harness();
    for(const options of [{isPrimary:false},{button:1},{pointerType:'mouse'},{isTrusted:false},{clientX:NaN}])
        h.fire('pointerdown',100,0,options);
    assert.equal(h.actions.length,0);
    h.fire('pointerdown',100,0);
    assert.equal(h.fire('pointermove',30,10,{pointerId:3}),false);
    assert.equal(h.fire('pointermove',98,10),false);
    h.fire('pointerup',98,20);
    await tick();
    assert.deepEqual(h.actions,[{id:'list',kind:'scroll',delta:[0,0]}]);
    assert.deepEqual(h.cancelled,[]);
    assert.deepEqual([...h.listeners.keys()],['pointerdown']);
    h.scroll.destroy();
    assert.equal(h.listeners.size,0);
});

test('a scaled drag cancels once, combines pending motion and uses event time, not transport time',async()=>{
    const h=harness({toLocal:(x,y)=>[x*2,y*2]});
    h.fire('pointerdown',150,0);
    assert.equal(h.fire('pointermove',130,20),true);
    h.fire('pointermove',110,40);
    h.fire('pointermove',90,60);
    h.fire('pointerup',90,65);
    await tick();
    assert.deepEqual(h.cancelled,[2]);
    assert.deepEqual(h.actions,[
        {id:'list',kind:'scroll',delta:[0,0]},
        {id:'list',kind:'scroll',delta:[0,120]},
        {id:'list',kind:'scroll_release',velocity:[0,2000]}
    ]);
    h.scroll.destroy();
});

test('reversal, a hold before lift, cancellation and focus loss prevent unwanted coasting',async()=>{
    for (const type of ['pointerup','pointercancel','blur']) {
        const h=harness();
        h.fire('pointerdown',150,0);
        h.fire('pointermove',110,20);
        h.fire('pointermove',120,40);
        h.fire(type,120,type==='pointerup'?160:44);
        await tick();
        assert.deepEqual(h.actions.map(a=>a.delta),[[0,0],[0,40],[0,-10]]);
        assert.deepEqual(h.cancelled,[2]);
        assert.equal(h.listeners.has('pointermove'),false);
        h.scroll.destroy();
    }
});
test('stale drag packets are dropped on reset or transport failure; text selection is untouched',async()=>{
    for(const reset of [false,true]){
        let reject;
        const sent=[];
        const h=harness({send:action=>{sent.push(action);return new Promise((_,r)=>{reject=r;});}});
        h.scroll.update(h.button,null);
        h.fire('pointerdown',100,0);
        h.button.tagName='TEXTAREA';
        h.scroll.update(h.button,'inner');
        h.fire('pointerdown',100,0);
        assert.equal(sent.length,0);
        h.button.tagName='BUTTON';
        h.scroll.update(h.button,'inner');
        h.fire('pointerdown',100,0);
        h.fire('pointermove',60,20);
        h.fire('pointerup',60,20);
        if(reset)h.scroll.reset();
        reject(new Error('reset'));
        await tick();
        assert.equal(sent.length,1);
        assert.deepEqual(h.errors,reset?[]:['reset']);
        h.scroll.destroy();
    }
});
