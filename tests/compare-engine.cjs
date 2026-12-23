#!/usr/bin/env node
// Paired CPU and memory measurements from the ordinary offline gameplay runner.
// Run from the checkout root on Linux. Alternate the order to reduce clock drift.
'use strict';
const assert = require('node:assert/strict');
const {execFileSync} = require('node:child_process');
const {resolve} = require('node:path');
const [scene,oldWorker,newWorker,n='6'] = process.argv.slice(2);
const rounds = Number(n);
const stages = {
    'engine-rigs':'animated', 'engine-faces':'animated', 'engine-camera':'projected',
    'engine-rafts':'idle', 'engine-pool':'idle', 'engine-gauges':'reads', 'engine-picking':'picked'
};
if (!Object.hasOwn(stages,scene) || !oldWorker || !newWorker || !Number.isInteger(rounds) || rounds<1 || rounds>40) {
    throw Error('usage: node tests/compare-engine.cjs SCENE OLD_WORKER NEW_WORKER [1-40 PAIRS]');
}
assert.equal(process.platform, 'linux', 'requires /proc');
const hz = Number(execFileSync('getconf',['CLK_TCK'],{encoding:'utf8'}));
assert(Number.isFinite(hz) && hz>0);
const runner = resolve('tests/offline-engine.cjs');
const bins = [resolve(oldWorker),resolve(newWorker)];
assert.notEqual(bins[0],bins[1],'same worker supplied twice');
const hashes = [];
let script, counts;
const runs = [];
for (let i=0; i<rounds; i++) {
    for (const version of [i%2, 1-i%2]) {
        const lines = execFileSync(process.execPath,[runner,bins[version],scene],{
            encoding:'utf8',stdio:['ignore','pipe','inherit']
        }).trim().split('\n').map(line=>JSON.parse(line));
        assert.equal(lines.length,4);
        const [a,b,c,done] = lines;
        assert.deepEqual([a.label,b.label,c.label],['start 1',stages[scene]+' 1','cleared 1']);
        assert.equal(done.name,scene);
        assert(a.cpu_ticks <= b.cpu_ticks && b.cpu_ticks <= c.cpu_ticks, 'backwards CPU counter');
        assert(a.ms < b.ms && b.ms <= c.ms, 'invalid sample times');
        hashes[version] ??= done.worker;
        script ??= done.script;
        counts ??= done.counts;
        assert.equal(done.worker,hashes[version]);
        assert.equal(done.script,script);
        assert.deepEqual(done.counts,counts);
        const sample = {
            version, pair:i+1,
            stage_cpu_s:(b.cpu_ticks-a.cpu_ticks)/hz,
            total_cpu_s:c.cpu_ticks/hz,
            peak_mib:c.high_kib/1024,
            rss_mib:b.rss_kib/1024,
            anon_mib:b.anon_kib/1024,
            elapsed_s:(b.ms-a.ms)/1000
        };
        assert(Object.values(sample).every(Number.isFinite));
        runs.push(sample);
        console.error(scene, i+1, version?'after':'before', sample.stage_cpu_s,'CPU s');
    }
}
assert.notEqual(hashes[0],hashes[1],'same worker supplied twice');
function median(values) {
    values.sort((a,b)=>a-b);
    return (values[Math.floor((values.length-1)/2)]+values[Math.floor(values.length/2)])/2;
}
const metrics = {};
for (const key of Object.keys(runs[0]).slice(2)) {
    const [before,after]=[0,1].map(v=>median(runs.filter(x=>x.version===v).map(x=>x[key])));
    metrics[key]={before,after,percent:before?100*(after/before-1):null};
}
console.log(JSON.stringify({scene,hashes,script,counts,hz,rounds,metrics,runs},null,2));
