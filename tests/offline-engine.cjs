#!/usr/bin/env node
// Re-run the engine's offline gameplay fixtures with a local release worker.
// No network, user config or third party packages. Run from the checkout root.
'use strict';
const assert = require('node:assert/strict');
const {spawn} = require('node:child_process');
const {createHash, randomBytes} = require('node:crypto');
const {readFileSync, mkdtempSync, rmdirSync} = require('node:fs');
const {tmpdir} = require('node:os');
const {resolve} = require('node:path');
const {createInterface} = require('node:readline');
const [bin, ...scenes] = process.argv.slice(2);
if (!bin) throw Error('usage: node tests/offline-engine.cjs PATH_TO_ROVE_TERMINAL [SCENE ...]');
const worker = resolve(bin);
const checks = {
    'engine-water': {"frames":180,"checks":10},
    'engine-swim': {"frames":136,"checks":12},
    'engine-pool': {"frames":194,"checks":384},
    'engine-rafts': {"frames":194,"checks":384},
    'engine-gauges': {"frames":160,"checks":81920},
    'engine-rigs': {"frames":321,"checks":3840,"hits":320,"checksum":67200},
    'engine-faces': {"frames":321,"checks":3840},
    'engine-camera': {"frames":168,"checks":43008},
    'engine-picking': {"frames":168,"checks":43008,"hits":32256},
    'engine-support': {"frames":126,"checks":3},
    'engine-links': {"frames":126,"checks":17},
    'engine-nav-load': {"frames":208,"checks":32},
    'engine-platform': {"frames":80,"checks":8},
    'engine-clones': {"frames":342,"checks":12288,"checksum":37754880},
    'engine-reposition': {"events":128,"frames":156,"checks":24576,"checksum":75509760},
    'map-resident': {"frames":261,"checks":12288,"checksum":75503616},
    'engine-walk': {"frames":97,"checks":14},
    'engine-crowd': {"frames":180,"checks":576,"checksum":27936},
    'map-lifetime': {"frames":1494,"created":24576,"rounds":3},
    'engine-movers': {"frames":60,"checks":84,"checksum":1524},
    'loose-boxes': {"frames":300,"contacts":768,"checksum":769536},
    'moving-decor': {"frames":360,"touches":141,"checksum":300600},
    'scene-churn': {"frames":360,"touches":300,"checksum":64980},
    'large-physics-workload': {"frames":1200,"checksum":6075,"scenery":8192,"values":16384},
    'gameplay-regressions': {"frames":218,"checksum":8037},
    'roblox-api': {"checks":126,"checksum":119},
    'engine-fleet': {"frames":180,"checks":1920,"checksum":308160},
    'passive-sensors': {"frames":180,"contacts":270,"checksum":23760},
};
const hash = b => createHash('sha256').update(b).digest('hex');
const id = hash(readFileSync(worker));
function check(name) {
    const expected = checks[name];
    const source = readFileSync('rust-client/tests/fixtures/offline-' + name + '.luau', 'utf8');
    // A top-level return in the fixture must not suppress the completion marker.
    const tag = 'ENGINE_COMPLETE_' + randomBytes(12).toString('hex');
    const wrapper = 'local function run()\n' + source + '\nend\nrun()\nprint("' + tag + '")';
    const create = 'local s=Instance.new("Script")\ns.Name="OfflineEngineCheck"\n' +
        's.RunContext=Enum.RunContext.Client\ns.Source=' + JSON.stringify(wrapper) +
        '\ns.Parent=workspace';
    const cwd = mkdtempSync(resolve(tmpdir(),'rove-engine-check-'));
    const child = spawn(worker, ['--worker','--offline','--seconds','70','--lua-memory-mib','128'],
        {cwd,env:{LANG:'C.UTF-8'},stdio:['pipe','pipe','ignore']});
    return new Promise((accept,reject) => {
        let started = false, job = false, done = false, leaving = false, counts, report, failure;
        const fail = err => {
            if (!failure) failure = err;
            if (child.exitCode === null && child.pid) child.kill('SIGKILL');
        };
        const timer = setTimeout(() => fail(Error(name+': timed out')), 75000);
        child.on('error', fail);
        child.stdin.on('error', fail);
        function sample(label) {
            if (process.platform !== 'linux') return;
            const status = readFileSync('/proc/'+child.pid+'/status','utf8');
            // Field 2 is the process name, which can itself contain spaces.
            const proc = readFileSync('/proc/'+child.pid+'/stat','utf8');
            const stat = proc.slice(proc.lastIndexOf(')')+2).split(' ');
            const kib = name => Number(status.match(new RegExp(name+':\\s+(\\d+)'))[1]);
            console.log(JSON.stringify({
                label, ms:Date.now(), rss_kib:kib('VmRSS'), high_kib:kib('VmHWM'),
                anon_kib:kib('RssAnon'), cpu_ticks:+stat[11]+(+stat[12])
            }));
        }
        function send(message) { child.stdin.write(JSON.stringify(message) + '\n'); }
        function output(value) {
            if (typeof value !== 'string') return;
            for (const line of value.split(/\r?\n/)) {
                if (/^MAP_STAGE [a-z]+ [0-9]+$/.test(line)) sample(line.slice(10));
                if (line === tag) done = true;
                if (line.startsWith('ROVE_BENCH_WORK ')) {
                    counts = JSON.parse(line.slice('ROVE_BENCH_WORK '.length));
                    assert.deepEqual(counts, expected, name + ': work mismatch');
                }
                assert(!line.startsWith('WARN: '), name+': script warning');
            }
        }
        function reply(r) {
            assert(r.ok !== false && !r.error && !r.task_errors?.length &&
                !r.output_truncated && !r.details_omitted, name + ': runtime error or lost output ' + JSON.stringify(r.task_errors||r.error)?.slice(0,260));
            if (started && Number.isInteger(r.job_id) && (r.completed || r.state === 'completed')) job = true;
            output(r.output);
            for (const event of r.console_events || []) {
                assert(!['error','warn','warning'].includes(event.level), name + ': console error');
                output(event.text ?? event.message);
            }
            for (const other of r.completed_jobs || []) reply(other);
        }
        const lines = createInterface({input:child.stdout});
        lines.on('error',fail);
        lines.on('line', line => {
            try {
                const e = JSON.parse(line);
                assert(e.kind !== 'error' && !['warn','warning','error'].includes(e.level),name+': worker error');
                if (e.kind==='telemetry') {
                    const d = e.data;
                    assert(!d.network_used && !d.error && !d.task_errors?.length && d.phase !== 'error' &&
                        !d.warning && !d.warnings?.length, name + ': unexpected telemetry');
                    if (d.luau_ready) {
                        assert(d.network_used === false && d.phase === 'sandbox',name + ': not offline');
                        if (!started) { started=true; send({op:'execute',source:create}); }
                    }
                }
                if (e.reply) reply(e.reply);
                if (done && counts && job && !leaving) { leaving=true; send({op:'leave'}); }
                if (e.kind==='finished') report = e.report;
            } catch(err) { fail(err); }
        });
        child.on('close', code => {
            clearTimeout(timer);
            try {
                try { rmdirSync(cwd); } catch { /* never remove files produced by the worker */ }
                if (failure) throw failure;
                assert(code === 0 && leaving && report?.ok === true && report.network_used === false &&
                    report.stopped_by_user === true, name + ': missing work, completion or clean offline exit');
                assert.deepEqual(counts, expected);
                console.log(JSON.stringify({name,worker:id,script:hash(source),counts}));
                accept();
            } catch(err) { reject(err); }
        });
    });
}
(async () => {
    const tasks = scenes.length ? scenes : Object.keys(checks);
    for (const name of tasks) assert(Object.hasOwn(checks,name),'unknown fixture: '+name);
    for (const name of tasks) await check(name);
    assert.equal(hash(readFileSync(worker)),id,'worker changed during checks');
})().catch(err => { console.error(err.message); process.exitCode=1; });
