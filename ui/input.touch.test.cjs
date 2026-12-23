const test = require('node:test');
const assert = require('node:assert/strict');
const vm = require('node:vm');
const fs = require('node:fs');
const flush = () => new Promise(resolve => setImmediate(resolve));

test('independent touch identities, delayed movement and focus cleanup', async () => {
    const target = () => {
        const listeners = new Map();
        return {
            addEventListener(name, fn) {
                if (!listeners.has(name)) listeners.set(name, new Set());
                listeners.get(name).add(fn);
            },
            removeEventListener(name, fn) { listeners.get(name).delete(fn); },
            send(name, pointerId, clientX) {
                const e = {pointerId, pointerType:'touch', clientX, clientY:50, isTrusted:true, preventDefault() {}};
                for (const fn of listeners.get(name) || []) fn(e);
            }
        };
    };
    const document = Object.assign(target(), {visibilityState:'visible'});
    const surface = Object.assign(target(), {
        style:{touchAction:'auto'}, classList:{toggle() {}}, setAttribute() {},
        focus() { document.activeElement = this; this.send('focus'); },
        blur() { document.activeElement = null; this.send('blur'); }
    });
    const requests = [];
    let unblock;
    const blocked = new Promise(resolve => { unblock = resolve; });
    const sandbox = {
        crypto:require('node:crypto').webcrypto, window:target(), document,
        AbortController, setTimeout, clearTimeout, setInterval() {}, clearInterval() {},
        async fetch(_, opts) {
            const request = JSON.parse(opts.body);
            requests.push(request);
            if (request.events) await blocked;
            return {ok:true, json:async () => ({ok:true,lease:'test'})};
        }
    };
    vm.runInNewContext(fs.readFileSync(__dirname+'/input.js','utf8'),sandbox);
    const controls = sandbox.createKeyboardControls({surface,label:{},codes:{}});
    controls.setConnected(true);
    surface.send('pointerdown',1,2);
    document.send('pointerup',1,2);
    await flush();
    assert.deepEqual(requests.map(r=>r.action),['attach']);
    surface.send('pointerdown',3,0);
    surface.send('pointerdown',7,100);
    for (let i=1;i<=80;i++) {
        document.send('pointermove',3,i);
        document.send('pointermove',7,100+i);
    }
    document.send('pointerup',3,81);
    document.send('pointercancel',7,0);
    surface.send('lostpointercapture',7,0);
    unblock();
    await flush();
    const events = requests.flatMap(r=>r.events || []);
    assert.deepEqual(events.map(e=>[e.pointer_id,e.phase,e.position[0]]),[
        [3,'begin',0],[7,'begin',100],[3,'change',80],[7,'change',180],
        [3,'end',81],[7,'cancel',180]
    ]);
    surface.send('pointerdown',9,55);
    await flush();
    surface.blur();
    document.send('pointerup',9,56);
    await flush();
    assert.equal(requests.at(-1).action,'release');
    controls.destroy();
    assert.equal(surface.style.touchAction,'auto');
});
