//! Identical public-API simulation workload before/after an engine change.
//! Measures the warm path, not world loading or rendering. The allocator
//! counts requested bytes and calls, not RSS. On Linux report CPU time and
//! process RSS separately. Run one scene per process with ROVE_STEPPER_SCENE
//! to avoid carrying allocator arenas over from another scene.
#![cfg(feature = "rust-host")]
use headless_luau::runtime_owner::{successful, Runtime};
use serde_json::json;
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::time::Instant;

struct Meter;
#[global_allocator]
static ALLOC: Meter = Meter;
static RECORD: AtomicBool = AtomicBool::new(false);
static BYTES: AtomicUsize = AtomicUsize::new(0);
static CALLS: AtomicUsize = AtomicUsize::new(0);
fn note(n: usize) {
    if RECORD.load(Relaxed) {
        CALLS.fetch_add(1, Relaxed);
        BYTES.fetch_add(n, Relaxed);
    }
}
// SAFETY: each operation forwards exactly the same arguments to System;
// the accounting above only touches atomics and never allocates.
unsafe impl GlobalAlloc for Meter {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        note(layout.size());
        unsafe { System.alloc(layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        note(layout.size());
        unsafe { System.alloc_zeroed(layout) }
    }
    unsafe fn dealloc(&self, p: *mut u8, layout: Layout) {
        unsafe { System.dealloc(p, layout) }
    }
    unsafe fn realloc(&self, p: *mut u8, layout: Layout, n: usize) -> *mut u8 {
        note(n);
        unsafe { System.realloc(p, layout, n) }
    }
}

fn scene(count: usize, obstacles: usize, sensor: bool) -> Runtime {
    let mut snapshot = json!({
        "version":1,"sequence":0,
        "services":{"Workspace":"ws","RunService":"run"},
        "nodes":[
            {"id":"game","name":"game","class_name":"DataModel"},
            {"id":"ws","name":"Workspace","class_name":"Workspace","parent":"game","properties":{"Gravity":0}},
            {"id":"run","name":"RunService","class_name":"RunService","parent":"game"},
            {"id":"sim","name":"TestScene","class_name":"WorldModel","parent":"ws"}
        ]
    });
    let nodes = snapshot["nodes"].as_array_mut().unwrap();
    for i in 0..count + obstacles {
        let fixed = i >= count;
        let name = if i == 0 {
            "First"
        } else if i + 1 == count {
            "Last"
        } else {
            "Body"
        };
        let pos = if fixed {
            [2000. + (i % 32) as f64 * 5., 100., (i / 32) as f64 * 5.]
        } else {
            [(i % 32) as f64 * 5., 100., (i / 32) as f64 * 5.]
        };
        nodes.push(json!({
            "id":format!("body-{i:06}"),"name":name,"class_name":"Part","parent":"sim",
            "received_creation_complete":true,
            "properties":{"Anchored":fixed,"CanCollide":!sensor&&!fixed,"CanTouch":true,
                "Size":{"$vector3":[2,2,2]},"Position":{"$vector3":pos},
                "CFrame":{"$cframe":{"position":pos,"rotation":[1,0,0,0,1,0,0,0,1]}},
                "AssemblyLinearVelocity":{"$vector3":[if fixed {0}else{3},0,0]},
                "AssemblyAngularVelocity":{"$vector3":[0,0,0]}}
        }));
    }
    Runtime::new(snapshot, 64).unwrap()
}

#[cfg(target_os = "linux")]
fn cpu_us() -> u64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: ts is valid writable storage for one timespec.
    let status = unsafe { libc::clock_gettime(libc::CLOCK_PROCESS_CPUTIME_ID, &mut ts) };
    assert_eq!(status, 0);
    ts.tv_sec as u64 * 1_000_000 + ts.tv_nsec as u64 / 1_000
}

#[cfg(not(target_os = "linux"))]
fn cpu_us() -> u64 {
    0
}

fn rss_kib() -> u64 {
    #[cfg(target_os = "linux")]
    if let Ok(status) = std::fs::read_to_string("/proc/self/status") {
        if let Some(line) = status.lines().find(|l| l.starts_with("VmRSS:")) {
            return line.split_whitespace().nth(1).unwrap().parse().unwrap();
        }
    }
    0
}

#[test]
fn moving_assemblies_keep_spacing_and_exclude_distant_sensors() {
    let full = std::env::var_os("ROVE_STEPPER_BENCH").is_some();
    let select = std::env::var("ROVE_STEPPER_SCENE").ok();
    let mut ran = false;
    for (mode, count, obstacles) in [
        ("sensors", 320, 0),
        ("triggers", 160, 8192),
        ("boxes", 384, 0),
    ] {
        if select.as_deref().is_some_and(|s| s != mode) {
            continue;
        }
        ran = true;
        let n = if full { count } else { 32 };
        let fixed = if full { obstacles } else { obstacles.min(128) };
        let steps = if full { 8 } else { 2 };
        let mut runtime = scene(n, fixed, mode == "sensors");
        let mut samples = Vec::new();
        let mut cpu = Vec::new();
        let mut rss = Vec::new();
        let mut last = 0.;
        for k in 0..if full { 10 } else { 3 } {
            let command = json!({"op":"execute","timeout_ms":2000,"source":format!(r#"
                local model=workspace.TestScene
                for i=1,{steps} do model:StepPhysics(1/60) end
                local a,b=model.First,model.Last
                return a.Position.X,b.Position.X-a.Position.X,b.Position.Y,#a:GetTouchingParts(),#b:GetTouchingParts()
            "#)});
            CALLS.store(0, Relaxed);
            BYTES.store(0, Relaxed);
            let before = cpu_us();
            let start = Instant::now();
            RECORD.store(true, Relaxed);
            let reply = runtime.call(command).unwrap();
            RECORD.store(false, Relaxed);
            let us = start.elapsed().as_micros();
            let ticks = cpu_us().saturating_sub(before);
            let calls = CALLS.load(Relaxed);
            let bytes = BYTES.load(Relaxed);
            successful(&reply).unwrap();
            let v = &reply["values"];
            let x = v[0]
                .as_f64()
                .unwrap_or_else(|| panic!("simulation did not finish: {:?}", reply.get("error")));
            assert!((x - last - steps as f64 * 0.05).abs() < 1e-4, "{mode}: {v}");
            assert!((v[1].as_f64().unwrap() - 155.).abs() < 0.001);
            assert_eq!(v[2], 100.);
            assert_eq!(v[3], 0.);
            assert_eq!(v[4], 0.);
            last = x;
            if k > 0 {
                samples.push((us, calls, bytes));
                cpu.push(ticks);
                rss.push(rss_kib());
            }
        }
        samples.sort_unstable();
        cpu.sort_unstable();
        rss.sort_unstable();
        let cpu = cpu[cpu.len() / 2];
        let rss = rss[rss.len() / 2];
        let (us, calls, bytes) = samples[samples.len() / 2];
        println!("STEPPER mode={mode} bodies={n} fixed={fixed} steps={steps} x={last:.4} micros={us} cpu_us={cpu} rss_kib={rss} requests={calls} bytes={bytes}");
    }
    assert!(ran, "unknown stepper scene");
}
