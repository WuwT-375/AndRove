const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const {webcrypto} = require('node:crypto');

class Element {
  constructor() {
    this.hidden=false;this.value='follow';this.children=[];this.style={};this.dataset={};
    this.clientWidth=900;this.clientHeight=600;this.textContent='';
    this.classList={add(){},remove(){},toggle(){}};
    this.listeners={};
  }
  addEventListener(kind,listener){(this.listeners[kind]??=[]).push(listener);}
  fire(type,extra={}){for(const listener of this.listeners[type]||[])listener({type,isTrusted:true,button:0,pointerId:7,stopPropagation(){},...extra});}
  contains(item){return this===item;}
  setAttribute(){} append(...items){this.children.push(...items);}
  remove(){} replaceChildren(...items){this.children=items;} querySelector(){return new Element();}
}
const elements=new Map(),events=new Map(),documentEvents=new Map(),timers=[],frames=[],requests=[],moves=[],renderRequests=[],captures=[],completedCaptures=[];
const get=id=>{if(!elements.has(id))elements.set(id,new Element());return elements.get(id);};
let now=10000,online=true;
const layer=(id,z,paintOrder)=>({id,name:id,class:'ImageButton',box:[0,0,80,40,0],displayOrder:1,z,paintOrder,
  pointerTarget:id,interactive:true});
const guiActions=[];
let delayedPress;
const frame={parts:[{id:'part'}],gui:[layer('nested',2000,0),layer('modal',2,1)],players:[],skippedParts:0};
const timeout=Object.assign(new Error('signal timed out'),{name:'TimeoutError'});
const replies=[{ok:true,pending:true},{ok:true,frame,sample:1,screenshotRequests:[{id:41}]},timeout,
               {ok:true,frame:{...frame,parts:[{id:'new-part'}],
                 gui:[layer('nested',2000,1),layer('modal',2,0),layer('old-frame',5)]},sample:2}];
const context=vm.createContext({
  document:{getElementById:get,querySelector:()=>({content:'test-key'}),createElement:()=>new Element(),
            addEventListener:(name,fn)=>documentEvents.set(name,fn),hidden:false,visibilityState:'visible',activeElement:null},
  window:{addEventListener:(name,fn)=>events.set(name,fn),dispatchEvent(){}},
  location:{search:''},crypto:webcrypto,URLSearchParams,AbortSignal,Event,
  performance:{now:()=>now},Date:{now:()=>now},
  setTimeout:(fn,delay)=>{timers.push({fn,delay});return timers.length;},setInterval(){},
  createKeyboardControls:()=>({setConnected(){},destroy(){}}),createChatControls(){},
  RoveWorld:{mount:()=>({frame:f=>frames.push(f),capture:()=>{captures.push(41);return 'actual-png-bytes';},setMode(){},dispose(){},direction:(x,z)=>[x,0,z],backend:'webgl',fps:60,
    stats:{ready:0,pending:0,failed:0,meshBounds:0}})},
  fetch:async (url,options)=>{
    requests.push(url);
    if(url==='/api/runtime/status')return {ok:true,json:async()=>({connected:online,session:online?'one':null})};
    if(url==='/api/runtime/display')return new Promise(()=>{});
    if(url==='/api/runtime/capture'){completedCaptures.push(JSON.parse(options.body));return {ok:true,json:async()=>({ok:true})};}
    if(url==='/api/runtime/gui'){
      guiActions.push(JSON.parse(options.body));
      if(guiActions.at(-1).kind==='pointer_cancel')assert.equal(options.keepalive,true);
      if(delayedPress)await delayedPress;
      return {ok:true,json:async()=>({ok:true})};
    }
    if(url==='/api/runtime/move')return new Promise(resolve=>moves.push({
      ...JSON.parse(options.body),keepalive:options.keepalive,complete:()=>resolve({ok:true,json:async()=>({ok:true})})
    }));
    assert.equal(url,'/api/runtime/render');
    renderRequests.push(JSON.parse(options.body));
    const reply=replies.shift();assert(reply,'Unexpected frame request');
    if(reply instanceof Error)throw reply;
    return {ok:true,json:async()=>reply};
  }
});
const flush=()=>new Promise(setImmediate);
const next=async()=>{now+=200;const tick=timers.shift();assert(tick);await tick.fn();await flush();};
const key=(name,code,repeat=false)=>documentEvents.get(name)({code,repeat,isTrusted:true});

(async()=>{
  vm.runInContext(fs.readFileSync(path.join(__dirname,'../../ui/font-loader.js'),'utf8'),context);
  context.RoveFonts=context.window.RoveFonts;
  vm.runInContext(fs.readFileSync(path.join(__dirname,'../../ui/text-layout.js'),'utf8'),context);
  context.RoveText=context.window.RoveText;
  vm.runInContext(fs.readFileSync(path.join(__dirname,'../../ui/gui-scroll.js'),'utf8'),context);
  context.RoveGuiScroll=context.window.RoveGuiScroll;
  vm.runInContext(fs.readFileSync(path.join(__dirname,'../../ui/gui-clip.js'),'utf8'),context);
  context.RoveGuiClip=context.window.RoveGuiClip;
  vm.runInContext(fs.readFileSync(path.join(__dirname,'../../ui/workspace.js'),'utf8'),context);
  events.get('rove:workspace')();await flush();
  assert.equal(get('game-connection').textContent,'Preparing game view');
  assert.equal(requests.filter(p=>p==='/api/runtime/display').length,1);
  assert(requests.includes('/api/runtime/render'),'A pending resize must not block frames');
  assert.equal(timers[0].delay,50,'Check a pending initial frame sooner');
  context.document.activeElement=get('game-surface');
  key('keydown','KeyW');
  key('keydown','KeyW',true);
  key('keydown','KeyA');
  key('keyup','KeyW');
  assert.equal(moves.length,1,'Only one movement request may be in flight');
  assert.deepEqual(moves[0].direction,[0,0,-1]);
  await next();
  assert.equal(timers[0].delay,50,'Check for frames sooner while a move is in flight');
  assert.equal(get('game-waiting').hidden,true);
  assert.equal(frames.at(-1).parts[0].id,'part');
  assert.deepEqual(captures,[41]);
  assert.deepEqual(completedCaptures,[{id:41,data:'actual-png-bytes'}]);
  const [nested,modal]=get('game-game-gui').children;
  assert.equal(nested.style.zIndex,'0','respect a zero paint order even on a high-ZIndex child');
  assert.equal(modal.style.zIndex,'1');
  context.document.elementFromPoint=()=>modal;
  const release=(type='pointerup')=>events.get(type)({type,isTrusted:true,pointerId:7,clientX:30,clientY:20});
  modal.fire('pointerdown');
  await flush();
  assert.deepEqual(guiActions,[{kind:'pointer_down',id:'modal'}],'press is visible before the mouse is released');
  release();
  modal.fire('click',{detail:1});
  await flush();
  assert.deepEqual(guiActions.map(a=>a.kind),['pointer_down','pointer_up'],'native click is not sent twice');
  modal.fire('pointerdown');
  context.document.elementFromPoint=()=>nested;
  release();
  modal.fire('pointerdown');
  release('pointercancel');
  modal.fire('click',{detail:0});
  await flush();
  assert.deepEqual(guiActions.slice(2).map(a=>a.kind),['pointer_down','pointer_cancel','pointer_down','pointer_cancel','click']);
  modal.fire('pointerdown',{isTrusted:false});
  modal.fire('click',{detail:0,isTrusted:false});
  await flush();
  assert.equal(guiActions.length,7);
  modal.fire('pointerdown');
  moves[0].complete();await flush();
  assert.deepEqual(moves[1].direction,[-1,0,0],'Send the latest direction without waiting for the heartbeat');
  events.get('blur')();
  moves[1].complete();await flush();
  assert.deepEqual(guiActions.slice(7).map(a=>a.kind),['pointer_down','pointer_cancel']);
  assert.deepEqual(moves[2].direction,[0,0,0],'A blur during a request must still stop movement');
  assert.equal(moves[2].keepalive,true);
  assert.deepEqual(moves.map(move=>move.sequence),[1,2,3]);
  moves[2].complete();await flush();
  const count=frames.length;
  await next();
  assert.deepEqual(renderRequests,[{},{},{after:1}],'Do not request the same frame payload twice');
  assert.equal(frames.length,count,'A timeout must preserve the visible frame');
  assert.equal(get('game-waiting').hidden,true);
  assert(!get('game-waiting-text').textContent.includes('signal timed out'));
  await next();assert.equal(frames.at(-1).parts[0].id,'new-part');
  assert.equal(nested.style.zIndex,'1','an existing element follows the new stacking order');
  assert.equal(modal.style.zIndex,'0');
  assert.equal(get('game-game-gui').children[2].style.zIndex,'1005','old frames still use display order and ZIndex');
  assert.equal(get('game-connection').textContent,'● Live · same session');
  let completeDown;
  delayedPress=new Promise(resolve=>{completeDown=resolve;});
  nested.fire('pointerdown');
  release();
  await flush();
  assert.equal(guiActions.at(-1).kind,'pointer_down');
  online=false;now+=2000;await next();
  completeDown();await flush();
  assert.equal(guiActions.length,10,'never deliver a delayed release after a disconnect');
  assert.equal(frames.at(-1).parts.length,0,'A disconnected session must clear the old world');
  assert.equal(get('game-waiting').hidden,false);
  console.log('Workspace: pointer ordering, cancel, keyboard, layers, timeout, recovery and disconnect passed.');
})().catch(error=>{console.error(error);process.exitCode=1;});
