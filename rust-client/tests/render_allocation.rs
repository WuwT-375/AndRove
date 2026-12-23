//! Isolated projection measurement: counts Rust allocator requests, not
//! process RSS, native allocations or memory held by the browser. Warm the
//! indexes and compare identical frames. Never gate correctness on wall time.
use headless_luau::runtime_owner::{successful, Runtime};
use serde_json::{json, Value};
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
fn measured(runtime: &mut Runtime) -> (Value, usize, usize, u128) {
    let request = json!({"op":"render","parts":true});
    BYTES.store(0, Relaxed);
    CALLS.store(0, Relaxed);
    let start = Instant::now();
    RECORD.store(true, Relaxed);
    let mut reply = runtime.call(request).unwrap();
    RECORD.store(false, Relaxed);
    let us = start.elapsed().as_micros();
    successful(&reply).unwrap();
    (
        reply["frame"].take(),
        CALLS.load(Relaxed),
        BYTES.load(Relaxed),
        us,
    )
}

#[test]
fn warm_preview_preserves_character_priority_with_many_passive_instances() {
    let full = std::env::var_os("ROVE_RENDER_BENCH").is_some();
    for dense in [false, true] {
        let size = if full { 40_000 } else { 2_040 };
        let mut snapshot = json!({
            "version":1,"sequence":10,"local_player":"p",
            "display":{"size":[800,600]},
            "services":{"Workspace":"ws","Players":"players"},
            "nodes":[
                {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{}},
                {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{}},
                {"id":"players","class_name":"Players","name":"Players","parent":"game","properties":{"LocalPlayer":{"$ref":"p"}}},
                {"id":"p","class_name":"Player","name":"Test","parent":"players","properties":{"Character":{"$ref":"char"}}},
                {"id":"char","class_name":"Model","name":"Test","parent":"ws","properties":{}},
                {"id":"folder","class_name":"Folder","name":"Set","parent":"ws","properties":{}}
            ]
        });
        let rows = snapshot["nodes"].as_array_mut().unwrap();
        let shape=json!({"Position":{"$vector3":[1,2,3]},"Size":{"$vector3":[4,1,2]},"Anchored":true});
        for i in 0..size {
            let part = dense || i < 96;
            rows.push(json!({"id":format!("preview:{i:08}"),"name":"Passive","class_name":if part{"Part"}else{"Folder"},
                "parent":"folder","received_creation_complete":true,
                "properties":if part {shape.clone()}else{json!({})}}));
        }
        for (id, name) in [("head", "Head"), ("hrp", "HumanoidRootPart")] {
            rows.push(
                json!({"id":id,"name":name,"class_name":"Part","parent":"char",
                    "received_creation_complete":true,"properties":shape}),
            );
        }
        let mut runtime = Runtime::new(snapshot, 32).unwrap();
        let (frame, _, _, _) = measured(&mut runtime);
        let parts = frame["parts"].as_array().unwrap();
        assert_eq!(parts[0]["id"], "head");
        assert_eq!(parts[1]["id"], "hrp");
        assert!(parts[..2].iter().all(|p| p["own"] == true));
        assert_eq!(parts[2]["id"], "preview:00000000");
        assert!(frame["focus"].is_object());
        assert_eq!(
            parts.len() + frame["skippedParts"].as_u64().unwrap() as usize,
            if dense { size + 2 } else { 98 }
        );
        let mut sample = Vec::new();
        for _ in 0..if full { 9 } else { 1 } {
            let (next, calls, bytes, us) = measured(&mut runtime);
            assert_eq!(next, frame);
            sample.push((us, calls, bytes));
        }
        sample.sort_unstable();
        let (us, calls, bytes) = sample[sample.len() / 2];
        let hash = serde_json::to_vec(&frame)
            .unwrap()
            .into_iter()
            .fold(0u64, |h, x| h.wrapping_mul(257) + x as u64);
        println!("PREVIEW dense={dense} n={size} parts={} hash={hash:016x} micros={us} requests={calls} bytes={bytes}",parts.len());
    }
}
