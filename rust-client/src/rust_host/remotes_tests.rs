use crate::rust_host::{
    scheduler::{self, Scheduler},
    signals,
    world::{self, World},
};
use mlua::Lua;
use serde_json::json;
use std::{
    cell::RefCell,
    rc::Rc,
    time::{Duration, Instant},
};

fn runtime() -> (Lua, world::WorldRef, scheduler::SchedulerRef) {
    let snapshot = json!({"version":1,"sequence":1,"services":{"Workspace":"ws"},"nodes":[
        {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{},"server_owned":true},
        {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{},"server_owned":true},
        {"id":"event","class_name":"RemoteEvent","name":"Event","parent":"ws","properties":{},"server_owned":true},
        {"id":"function","class_name":"RemoteFunction","name":"Function","parent":"ws","properties":{},"server_owned":true}
    ]});
    let ctx = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    let lua = Lua::new();
    let scheduler = Rc::new(RefCell::new(Scheduler::new()));
    lua.set_app_data(scheduler.clone());
    scheduler::install(&lua, &scheduler).unwrap();
    signals::install(&lua, &ctx).unwrap();
    world::install(&lua, &ctx).unwrap();
    super::install(&lua, &ctx).unwrap();
    (lua, ctx, scheduler)
}

#[test]
fn local_remote_signals_connect_without_becoming_network_endpoints() {
    let (lua, ctx, _) = runtime();
    for class in ["RemoteEvent", "UnreliableRemoteEvent"] {
        lua.globals().set("remoteClass", class).unwrap();
        lua.load(r#"
            localRemote = Instance.new(remoteClass)
            local signal = localRemote.OnClientEvent
            local connection = signal:Connect(function() error("unexpected network event") end)
            assert(connection.Connected)
            assert(not pcall(function() localRemote:FireServer(42) end))
            connection:Disconnect()
            assert(not connection.Connected)
            destroyConnection = localRemote.OnClientEvent:Connect(function() end)
        "#).exec().unwrap();
        let id = world::instance_id(&lua.globals().get("localRemote").unwrap()).unwrap();
        assert!(super::fire_client_event(&lua, &ctx, &id, &json!([42])).is_err());
        lua.load("localRemote:Destroy(); assert(not destroyConnection.Connected)").exec().unwrap();
    }
}

#[test]
fn cancelled_remote_callers_stay_cancelled_after_reply_or_destruction() {
    for destroy in [false, true] {
        let (lua, ctx, sched) = runtime();
        lua.load("cancelled_resumed=false; active_result=nil; cancelled=task.spawn(function() pcall(function() workspace.Function:InvokeServer('cancelled') end); cancelled_resumed=true end); task.spawn(function() active_result=table.pack(pcall(function() return workspace.Function:InvokeServer('active') end)) end)")
            .exec().unwrap();
        let tick = || scheduler::step(&lua, &sched, Instant::now(), Duration::from_millis(100));
        assert!(tick().errors.is_empty());
        let queued = super::drain_outbound(&ctx);
        assert_eq!(queued["remote_server_calls"].as_array().unwrap().len(), 2);
        lua.load("task.cancel(cancelled)").exec().unwrap();
        if destroy {
            super::cleanup_instance(&lua, &ctx, "function").unwrap();
        } else {
            assert_eq!(super::complete_server_results(&lua, &ctx, &[
                json!({"node":"function","request_id":1,"ok":true,"values":[1]}),
                json!({"node":"function","request_id":2,"ok":true,"values":[2,null,"done"]}),
            ]).unwrap(), 2);
        }
        let report = tick();
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert!(
            !lua.globals().get::<bool>("cancelled_resumed").unwrap(),
            "destroy={destroy}"
        );
        assert_eq!(super::active_requests(&lua).unwrap(), json!([]));
        if destroy {
            lua.load(
                "assert(active_result[1] == false and string.find(active_result[2], 'destroyed'))",
            )
            .exec()
            .unwrap();
        } else {
            lua.load("assert(active_result.n == 4 and active_result[1] == true and active_result[2] == 2 and active_result[3] == nil and active_result[4] == 'done')").exec().unwrap();
        }
    }
}

#[test]
fn cancelled_remote_callers_release_unsent_queue_capacity() {
    let (lua, ctx, sched) = runtime();
    lua.load("resumed=0; function start() caller=task.spawn(function() workspace.Function:InvokeServer('request'); resumed+=1 end) end; function cancel() task.cancel(caller) end")
        .exec().unwrap();
    let start: mlua::Function = lua.globals().get("start").unwrap();
    let cancel: mlua::Function = lua.globals().get("cancel").unwrap();
    for _ in 0..70 {
        start.call::<()>(()).unwrap();
        let report = scheduler::step(&lua, &sched, Instant::now(), Duration::from_millis(100));
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        cancel.call::<()>(()).unwrap();
    }
    start.call::<()>(()).unwrap();
    assert!(
        scheduler::step(&lua, &sched, Instant::now(), Duration::from_millis(100))
            .errors
            .is_empty()
    );
    let queued = super::drain_outbound(&ctx);
    assert_eq!(queued["remote_server_calls"].as_array().unwrap().len(), 1);
    assert_eq!(queued["remote_server_calls"][0]["request_id"], 71);
    assert_eq!(super::active_requests(&lua).unwrap(), json!([71]));
    assert_eq!(lua.globals().get::<i64>("resumed").unwrap(), 0);
}

#[test]
fn frame_releases_cancelled_remote_calls_without_a_reply_and_preserves_active_calls() {
    let (lua, ctx, sched) = runtime();
    lua.load("resumed=false; cancelled=task.spawn(function() workspace.Function:InvokeServer('cancelled'); resumed=true end); task.spawn(function() result=workspace.Function:InvokeServer('active') end)")
        .exec().unwrap();
    assert!(
        scheduler::step(&lua, &sched, Instant::now(), Duration::from_millis(100))
            .errors
            .is_empty()
    );
    lua.load("task.cancel(cancelled)").exec().unwrap();
    let report = crate::rust_host::frame_phases::step(
        &lua,
        &ctx,
        &sched,
        Instant::now(),
        1.0 / 60.0,
        Duration::from_millis(100),
    )
    .unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(super::active_requests(&lua).unwrap(), json!([2]));
    let queued = super::drain_outbound(&ctx);
    assert_eq!(queued["remote_server_calls"].as_array().unwrap().len(), 1);
    assert_eq!(queued["remote_server_calls"][0]["request_id"], 2);
    super::complete_server_results(
        &lua,
        &ctx,
        &[json!({"node":"function","request_id":2,"ok":true,"values":[42]})],
    )
    .unwrap();
    assert!(
        scheduler::step(&lua, &sched, Instant::now(), Duration::from_millis(100))
            .errors
            .is_empty()
    );
    lua.load("assert(resumed == false and result == 42)")
        .exec()
        .unwrap();
}

#[test]
fn fires_event_with_bounded_remote_table_shapes_and_drains_once() {
    let (lua, ctx, _) = runtime();
    lua.load("workspace.Event:FireServer('hi', {1, 2}, {x = true}, {})")
        .exec()
        .unwrap();
    let events = super::drain_outbound(&ctx);
    assert_eq!(
        events["remote_server_events"],
        json!([{
            "node":"event","arguments":["hi",{"$remote_array":[1.0,2.0]},
            {"$remote_map":[["x",true]]},{"$remote_array":[]}]
        }])
    );
    assert_eq!(
        super::drain_outbound(&ctx)["remote_server_events"],
        json!([])
    );
}

#[test]
fn server_invoke_parks_then_resumes_with_the_exact_result_tuple() {
    let (lua, ctx, scheduler_ref) = runtime();
    lua.load("result = {}; task.spawn(function() local a,b = workspace.Function:InvokeServer('q'); result={a,b} end)").exec().unwrap();
    scheduler::step(
        &lua,
        &scheduler_ref,
        Instant::now(),
        Duration::from_millis(50),
    );
    let queued = super::drain_outbound(&ctx);
    let call = &queued["remote_server_calls"][0];
    assert_eq!(call["node"], "function");
    assert_eq!(call["request_id"], 1);
    assert_eq!(call["arguments"], json!(["q"]));
    assert_eq!(
        super::complete_server_results(
            &lua,
            &ctx,
            &[json!({
                "node":"function","request_id":1,"ok":true,"values":[7,"done"]
            })]
        )
        .unwrap(),
        1
    );
    scheduler::step(
        &lua,
        &scheduler_ref,
        Instant::now(),
        Duration::from_millis(50),
    );
    let result: mlua::Table = lua.globals().get("result").unwrap();
    let value: (i64, String) = (result.get(1).unwrap(), result.get(2).unwrap());
    assert_eq!(value, (7, "done".into()));
}

#[test]
fn hooked_instance_namecall_forwards_remote_invoke_yield_and_error_arity() {
    let (lua, ctx, scheduler_ref) = runtime();
    // The focused runtime helper installs the world and remote bindings; add
    // the same closure hooks used by the production host before hooking the
    // actual RemoteFunction userdata below.
    crate::rust_host::closures::install(&lua).unwrap();
    lua.load(
        r#"
        hook_methods = {}
        local old
        old = hookmetamethod(workspace.Function, '__namecall', function(self, ...)
            local method = getnamecallmethod()
            hook_methods[#hook_methods + 1] = method
            return old(self, ...)
        end)
        success = table.pack()
        failure = table.pack()
        task.spawn(function()
            success = table.pack(pcall(function()
                return workspace.Function:InvokeServer('success')
            end))
        end)
        task.spawn(function()
            failure = table.pack(pcall(function()
                return workspace.Function:InvokeServer('failure')
            end))
        end)
        "#,
    )
    .exec()
    .unwrap();

    let report = scheduler::step(
        &lua,
        &scheduler_ref,
        Instant::now(),
        Duration::from_millis(50),
    );
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    let queued = super::drain_outbound(&ctx);
    let calls = queued["remote_server_calls"].as_array().unwrap();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0]["node"], "function");
    assert_eq!(calls[0]["request_id"], 1);
    assert_eq!(calls[0]["arguments"], json!(["success"]));
    assert_eq!(calls[1]["node"], "function");
    assert_eq!(calls[1]["request_id"], 2);
    assert_eq!(calls[1]["arguments"], json!(["failure"]));

    assert_eq!(
        super::complete_server_results(
            &lua,
            &ctx,
            &[
                json!({"node":"function","request_id":1,"ok":true,"values":[7,null,"done"]}),
                json!({"node":"function","request_id":2,"ok":false,"error":"server rejected"}),
            ],
        )
        .unwrap(),
        2
    );
    let resumed = scheduler::step(
        &lua,
        &scheduler_ref,
        Instant::now(),
        Duration::from_millis(50),
    );
    assert!(resumed.errors.is_empty(), "{:?}", resumed.errors);
    lua.load(
        r#"
        assert(#hook_methods == 2)
        assert(hook_methods[1] == 'InvokeServer' and hook_methods[2] == 'InvokeServer')
        assert(success.n == 4 and success[1] == true)
        assert(success[2] == 7 and success[3] == nil and success[4] == 'done')
        assert(failure.n == 2 and failure[1] == false)
        assert(string.find(failure[2], 'server rejected', 1, true) ~= nil)
        "#,
    )
    .exec()
    .unwrap();
}

#[test]
fn server_invoke_rejects_mismatched_receiver_and_fails_only_matching_pending_id() {
    let (lua, ctx, scheduler_ref) = runtime();
    lua.load("task.spawn(function() workspace.Function:InvokeServer() end)")
        .exec()
        .unwrap();
    scheduler::step(
        &lua,
        &scheduler_ref,
        Instant::now(),
        Duration::from_millis(50),
    );
    assert_eq!(
        super::complete_server_results(
            &lua,
            &ctx,
            &[json!({
                "node":"event","request_id":1,"ok":true,"values":[]
            })]
        )
        .unwrap(),
        0
    );
    assert_eq!(
        super::complete_server_results(
            &lua,
            &ctx,
            &[json!({
                "node":"function","request_id":1,"ok":false,"error":"no server reply"
            })]
        )
        .unwrap(),
        1
    );
}

#[test]
fn incoming_server_callback_runs_and_serializes_real_results() {
    let (lua, ctx, scheduler_ref) = runtime();
    lua.load("workspace.Function.OnClientInvoke = function(a, b) task.wait(0); return a+b, nil, {ok=true} end")
        .exec()
        .unwrap();
    super::queue_client_invocation(&lua, &ctx, "function", 41, json!([2, 3])).unwrap();
    super::dispatch_client_invocations(&lua, &ctx).unwrap();
    scheduler::step(
        &lua,
        &scheduler_ref,
        Instant::now(),
        Duration::from_millis(50),
    );
    scheduler::step(
        &lua,
        &scheduler_ref,
        Instant::now() + Duration::from_millis(1),
        Duration::from_millis(50),
    );
    let replies = super::collect_client_invocations(&lua, &ctx, &scheduler_ref).unwrap();
    assert_eq!(
        replies,
        vec![json!({"node":"function","request_id":41,"ok":true,
        "values":[5.0,null,{"$remote_map":[["ok",true]]}]})]
    );
}

#[test]
fn incoming_server_callback_error_preserves_raw_multiline_message() {
    let (lua, ctx, scheduler_ref) = runtime();
    lua.load("workspace.Function.OnClientInvoke = function() error('expected failure\\nsecond line') end")
        .set_name("=LocalScript")
        .exec()
        .unwrap();
    super::queue_client_invocation(&lua, &ctx, "function", 42, json!([])).unwrap();
    super::dispatch_client_invocations(&lua, &ctx).unwrap();
    scheduler::step(
        &lua,
        &scheduler_ref,
        Instant::now(),
        Duration::from_millis(50),
    );
    let replies = super::collect_client_invocations(&lua, &ctx, &scheduler_ref).unwrap();
    assert_eq!(
        replies,
        vec![json!({
            "node":"function",
            "request_id":42,
            "ok":false,
            "error":"LocalScript:1: expected failure\nsecond line"
        })]
    );
}

#[test]
fn callback_error_conversion_does_not_execute_authored_metamethods_in_host_drain() {
    let (lua, ctx, scheduler_ref) = runtime();
    lua.load(
        r#"
        tostring_called = false
        workspace.Function.OnClientInvoke = function()
            error(setmetatable({}, {__tostring = function()
                tostring_called = true
                error('must remain inside the scheduler')
            end}))
        end
    "#,
    )
    .exec()
    .unwrap();
    super::queue_client_invocation(&lua, &ctx, "function", 43, json!([])).unwrap();
    super::dispatch_client_invocations(&lua, &ctx).unwrap();
    scheduler::step(
        &lua,
        &scheduler_ref,
        Instant::now(),
        Duration::from_millis(50),
    );
    let replies = super::collect_client_invocations(&lua, &ctx, &scheduler_ref).unwrap();
    assert_eq!(replies.len(), 1);
    assert_eq!(replies[0]["ok"], false);
    assert_eq!(replies[0]["request_id"], 43);
    assert_eq!(
        replies[0]["error"],
        "RemoteFunction callback failed with a non-string error"
    );
    assert!(!lua.globals().get::<bool>("tostring_called").unwrap());
}

#[test]
fn replication_events_fire_remote_signals_and_queue_remote_function_invokes() {
    let (lua, ctx, scheduler_ref) = runtime();
    lua.load("workspace.Event.OnClientEvent:Connect(function(value) received=value end); workspace.Function.OnClientInvoke=function(x) return x+1 end")
        .exec().unwrap();
    let delta = json!({"version":1,"delta":true,"sequence":5,"actions":[
        {"sequence":4,"kind":"event","id":"event","name":"OnClientEvent","arguments":["hello"]},
        {"sequence":5,"kind":"event","id":"function","name":"RemoteOnInvokeClient","arguments":[41,[2]]}
    ]});
    let report = super::process_delta_events(&lua, &ctx, &delta, 1).unwrap();
    assert_eq!(report.received, 2);
    assert_eq!(report.queued_invocations, 1);
    super::dispatch_client_invocations(&lua, &ctx).unwrap();
    scheduler::step(
        &lua,
        &scheduler_ref,
        Instant::now(),
        Duration::from_millis(50),
    );
    let replies = super::collect_client_invocations(&lua, &ctx, &scheduler_ref).unwrap();
    assert_eq!(
        replies,
        vec![json!({"node":"function","request_id":41,"ok":true,"values":[3.0]})]
    );
    assert_eq!(lua.globals().get::<String>("received").unwrap(), "hello");
    assert_eq!(
        super::process_delta_events(&lua, &ctx, &delta, 5)
            .unwrap()
            .received,
        0
    );
}

#[test]
fn typed_remote_event_variants_are_normalized_at_the_callback_boundary() {
    let (lua, ctx, scheduler_ref) = runtime();
    lua.load("workspace.Event.OnClientEvent:Connect(function(value) received=value end)")
        .exec()
        .unwrap();
    let typed = json!({"$remote_variant":{"type":30,"value":[
        {"$remote_variant":{"type":12,"value":2.5}},
        {"$remote_variant":{"type":2,"value":"ok"}}
    ]}});
    let normalized = rove_client_core::runtime_delta::normalize_remote_variant(&typed, 0).unwrap();
    let delta = json!({"version":1,"delta":true,"sequence":3,"actions":[
        {"sequence":2,"kind":"event","id":"event","name":"OnClientEvent","arguments":[typed]},
        {"sequence":3,"kind":"event","id":"event","name":"OnClientEvent","arguments":[normalized]}
    ]});

    let report = super::process_delta_events(&lua, &ctx, &delta, 1).unwrap();
    assert_eq!(report.received, 2);
    assert_eq!(report.rejected_payloads, 0);
    let stepped = scheduler::step(
        &lua,
        &scheduler_ref,
        Instant::now(),
        Duration::from_millis(50),
    );
    assert!(stepped.errors.is_empty(), "{:?}", stepped.errors);
    lua.load("assert(type(received) == 'table' and received[1] == 2.5 and received[2] == 'ok')")
        .exec()
        .unwrap();
}

#[test]
fn early_server_events_wait_for_the_first_listener_in_order() {
    // 0.751 (sub_1040F2E98): an event with no connection is held, up to 256,
    // and the first Connect or Wait receives the backlog.
    let (lua, ctx, scheduler_ref) = runtime();
    for i in 1..=3 {
        super::fire_client_event(&lua, &ctx, "event", &json!([i])).unwrap();
    }
    lua.load("got = {}; task.spawn(function() got.first = workspace.Event.OnClientEvent:Wait() end)")
        .exec()
        .unwrap();
    scheduler::step(&lua, &scheduler_ref, Instant::now(), Duration::from_millis(50));
    scheduler::step(&lua, &scheduler_ref, Instant::now(), Duration::from_millis(50));
    assert_eq!(lua.load("return got.first").eval::<i64>().unwrap(), 1);
    // A Wait takes one; the rest went to it and are gone, so a later
    // listener starts with new events only.
    super::fire_client_event(&lua, &ctx, "event", &json!([4])).unwrap();
    super::fire_client_event(&lua, &ctx, "event", &json!([5])).unwrap();
    lua.load("seen = {}; workspace.Event.OnClientEvent:Connect(function(v) table.insert(seen, v) end)")
        .exec()
        .unwrap();
    scheduler::step(&lua, &scheduler_ref, Instant::now(), Duration::from_millis(50));
    assert_eq!(lua.load("return table.concat(seen, ',')").eval::<String>().unwrap(), "4,5");
}

#[test]
fn early_server_events_past_the_queue_limit_are_dropped_with_roblox_error() {
    let (lua, ctx, _scheduler_ref) = runtime();
    super::super::source_helpers::install(&lua, &ctx).unwrap();
    for i in 0..(256 + 4) {
        super::fire_client_event(&lua, &ctx, "event", &json!([i])).unwrap();
    }
    let errors: Vec<String> = super::super::source_helpers::drain_console(&lua)
        .into_iter()
        .map(|(_, line)| line)
        .filter(|line| line.starts_with("Remote event invocation"))
        .collect();
    let name: String = lua.load("return workspace.Event:GetFullName()").eval().unwrap();
    let line = |n: u32| format!(
        "Remote event invocation queue exhausted for {name}; did you forget to implement OnClientEvent? ({n} events dropped)");
    assert_eq!(errors, vec![line(1), line(2), line(4)]);
}

#[test]
fn unobserved_server_events_decode_arguments_only_on_delivery() {
    let (lua, ctx, scheduler_ref) = runtime();
    let unknown = json!([{"$unsupported_remote_type":7}]);
    super::fire_client_event(&lua, &ctx, "event", &unknown).unwrap();
    let delta = json!({"version":1,"delta":true,"sequence":2,"actions":[
        {"sequence":2,"kind":"event","id":"event","name":"OnClientEvent","arguments":unknown}
    ]});
    assert_eq!(
        super::process_delta_events(&lua, &ctx, &delta, 1)
            .unwrap()
            .received,
        1
    );
    lua.load(
        "received=0; connection=workspace.Event.OnClientEvent:Connect(function() received+=1 end)",
    )
    .exec()
    .unwrap();
    scheduler::step(
        &lua,
        &scheduler_ref,
        Instant::now(),
        Duration::from_millis(50),
    );
    assert_eq!(lua.globals().get::<i64>("received").unwrap(), 0);
    assert!(super::fire_client_event(&lua, &ctx, "event", &unknown).is_err());
    lua.load("connection:Disable()").exec().unwrap();
    super::fire_client_event(&lua, &ctx, "event", &unknown).unwrap();
    lua.load("connection:Enable()").exec().unwrap();
    super::fire_client_event(&lua, &ctx, "event", &json!(["delivered"])).unwrap();
    scheduler::step(
        &lua,
        &scheduler_ref,
        Instant::now(),
        Duration::from_millis(50),
    );
    assert_eq!(lua.globals().get::<i64>("received").unwrap(), 1);
    lua.load("connection:Disconnect()").exec().unwrap();
    super::fire_client_event(&lua, &ctx, "event", &unknown).unwrap();
}

#[test]
fn unsupported_remote_event_is_reported_and_does_not_block_later_event() {
    let (lua, ctx, scheduler_ref) = runtime();
    crate::rust_host::source_helpers::install(&lua, &ctx).unwrap();
    lua.load("warn=function() error('hooked warn must not run') end; received={}; workspace.Event.OnClientEvent:Connect(function(value) table.insert(received, value) end)")
        .exec().unwrap();
    let delta = json!({"version":1,"delta":true,"sequence":3,"actions":[
        {"sequence":2,"kind":"event","id":"event","name":"OnClientEvent","arguments":[["safe-prefix",{"$unsupported_remote_type":7}]]},
        {"sequence":3,"kind":"event","id":"event","name":"OnClientEvent","arguments":[["kept-going",[true,9]]]}
    ]});
    let report = super::process_delta_events(&lua, &ctx, &delta, 1).unwrap();
    assert_eq!(report.received, 2);
    assert_eq!(report.rejected_payloads, 1);
    let stepped = scheduler::step(
        &lua,
        &scheduler_ref,
        Instant::now(),
        Duration::from_millis(50),
    );
    assert!(stepped.errors.is_empty(), "{:?}", stepped.errors);
    lua.load("assert(#received == 1 and type(received[1]) == 'table' and received[1][1] == 'kept-going' and received[1][2][1] == true and received[1][2][2] == 9)")
        .exec().unwrap();
    let warnings = crate::rust_host::source_helpers::drain_console(&lua);
    assert_eq!(warnings.len(), 1);
    assert_eq!(warnings[0].0, "warn");
    assert!(warnings[0].1.contains("RemoteEvent.OnClientEvent"));
    assert!(warnings[0].1.contains("argument #1"));
    assert!(warnings[0].1.contains("$[2]"));
    assert!(warnings[0].1.contains("$unsupported_remote_type"));
    assert!(!warnings[0].1.contains("7"));
}

#[test]
fn unsupported_remote_function_result_fails_only_its_waiter() {
    let (lua, ctx, scheduler_ref) = runtime();
    crate::rust_host::source_helpers::install(&lua, &ctx).unwrap();
    lua.load(
        "bad=table.pack(); good=table.pack(); task.spawn(function() bad=table.pack(pcall(function() return workspace.Function:InvokeServer('bad') end)) end); task.spawn(function() good=table.pack(pcall(function() return workspace.Function:InvokeServer('good') end)) end)",
    )
    .exec().unwrap();
    let stepped = scheduler::step(
        &lua,
        &scheduler_ref,
        Instant::now(),
        Duration::from_millis(50),
    );
    assert!(stepped.errors.is_empty(), "{:?}", stepped.errors);
    assert_eq!(super::active_requests(&lua).unwrap(), json!([1, 2]));
    assert_eq!(
        super::complete_server_results(
            &lua,
            &ctx,
            &[
                json!({"node":"function","request_id":1,"ok":true,"values":[["safe-prefix",{"$unsupported_remote_type":7}]]}),
                json!({"node":"function","request_id":2,"ok":true,"values":[["still-alive",3]]}),
            ],
        )
        .unwrap(),
        2
    );
    let resumed = scheduler::step(
        &lua,
        &scheduler_ref,
        Instant::now(),
        Duration::from_millis(50),
    );
    assert!(resumed.errors.is_empty(), "{:?}", resumed.errors);
    lua.load(
        "assert(bad.n == 2 and bad[1] == false and string.find(bad[2], 'argument #1', 1, true)); assert(good.n == 2 and good[1] == true and type(good[2]) == 'table' and good[2][1] == 'still-alive' and good[2][2] == 3)",
    )
    .exec().unwrap();
    let warnings = crate::rust_host::source_helpers::drain_console(&lua);
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].1.contains("RemoteFunction.InvokeServer result"));
    assert!(warnings[0].1.contains("$[2]"));
    assert!(warnings[0].1.contains("$unsupported_remote_type"));
    assert!(!warnings[0].1.contains("7"));
}

#[test]
fn malformed_remote_event_envelope_remains_an_error() {
    let (lua, ctx, _) = runtime();
    let delta = json!({"version":1,"delta":true,"sequence":2,"actions":[
        {"sequence":2,"kind":"event","id":"event","name":"OnClientEvent","arguments":"not-a-tuple"}
    ]});
    assert!(super::process_delta_events(&lua, &ctx, &delta, 1).is_err());
}

#[test]
fn incoming_remote_event_still_resumes_a_waiter_without_a_callback() {
    let (lua, ctx, scheduler_ref) = runtime();
    lua.load("task.spawn(function() received=workspace.Event.OnClientEvent:Wait() end)")
        .exec()
        .unwrap();
    scheduler::step(
        &lua,
        &scheduler_ref,
        Instant::now(),
        Duration::from_millis(50),
    );
    super::fire_client_event(&lua, &ctx, "event", &json!(["wake"])).unwrap();
    scheduler::step(
        &lua,
        &scheduler_ref,
        Instant::now(),
        Duration::from_millis(50),
    );
    assert_eq!(lua.globals().get::<String>("received").unwrap(), "wake");
}

#[test]
fn cleanup_cancels_pending_and_incoming_calls_after_local_destruction() {
    let (lua, ctx, sched) = runtime();
    lua.load(r#"
        remote=workspace.Function
        remote.OnClientInvoke=function() error('destroyed callback must not run') end
        task.spawn(function() ok,message=pcall(function() return remote:InvokeServer('pending') end) end)
    "#).exec().unwrap();
    scheduler::step(&lua, &sched, Instant::now(), Duration::from_millis(50));
    super::queue_client_invocation(&lua, &ctx, "function", 91, json!([])).unwrap();
    assert_eq!(super::active_requests(&lua).unwrap(), json!([1]));
    world::destroy_instance(&lua, &ctx, "function").unwrap();
    // Local destruction releases the outbound caller immediately. The incoming
    // request stays queued only so the host can return its destruction error.
    assert_eq!(super::active_requests(&lua).unwrap(), json!([]));
    assert!(super::app_state(&lua)
        .unwrap()
        .borrow()
        .callbacks
        .is_empty());
    assert_eq!(
        super::drain_outbound(&ctx)["remote_server_calls"],
        json!([])
    );
    assert_eq!(super::cleanup_destroyed_instances(&lua, &ctx).unwrap(), 1);
    super::dispatch_client_invocations(&lua, &ctx).unwrap();
    let step = scheduler::step(&lua, &sched, Instant::now(), Duration::from_millis(50));
    assert!(step.errors.is_empty(), "{:?}", step.errors);
    assert_eq!(lua.globals().get::<bool>("ok").unwrap(), false);
    assert!(lua
        .globals()
        .get::<String>("message")
        .unwrap()
        .contains("destroyed"));
    assert_eq!(super::active_requests(&lua).unwrap(), json!([]));
    assert!(super::app_state(&lua)
        .unwrap()
        .borrow()
        .callbacks
        .is_empty());
    let replies = super::collect_client_invocations(&lua, &ctx, &sched).unwrap();
    assert_eq!(replies.len(), 1);
    assert_eq!(replies[0]["ok"], false);
    assert_eq!(replies[0]["request_id"], 91);
    assert_eq!(super::cleanup_destroyed_instances(&lua, &ctx).unwrap(), 0);
}

#[test]
fn cleanup_preserves_live_callbacks_and_releases_callbacks_for_purged_nodes() {
    let (lua, ctx, _) = runtime();
    lua.load("workspace.Function.OnClientInvoke=function(value) return value end")
        .exec()
        .unwrap();
    assert_eq!(super::cleanup_destroyed_instances(&lua, &ctx).unwrap(), 0);
    assert!(super::app_state(&lua)
        .unwrap()
        .borrow()
        .callbacks
        .contains_key("function"));
    ctx.borrow_mut().nodes.remove("function");
    super::cleanup_destroyed_instances(&lua, &ctx).unwrap();
    assert!(super::app_state(&lua)
        .unwrap()
        .borrow()
        .callbacks
        .is_empty());
}

#[test]
fn deferred_client_callback_preserves_its_registrars_budget_and_default_cap() {
    for extended in [false, true] {
        let (lua, ctx, sched) = runtime();
        lua.globals()
            .set(
                "callback_work",
                lua.create_function(|_, ()| {
                    std::thread::sleep(Duration::from_millis(300));
                    Ok(())
                })
                .unwrap(),
            )
            .unwrap();
        let registration = lua.load("workspace.Function.OnClientInvoke=function() callback_work(); local sum=0; for i=1,10000 do sum+=i end; return sum end").into_function().unwrap();
        // A registrar's own budget carries over to its callback: a small cap
        // stops the 300 ms callback, a larger one lets it finish.
        let mut policy = scheduler::TaskPolicy::default();
        policy.total = if extended { Duration::from_secs(2) } else { Duration::from_millis(250) };
        scheduler::enqueue_with_policy(&lua, registration, mlua::MultiValue::new(), policy)
            .unwrap();
        scheduler::step(&lua, &sched, Instant::now(), Duration::from_millis(50));
        // Invocation happens after the registering thread has completed.
        super::queue_client_invocation(&lua, &ctx, "function", 17, json!([])).unwrap();
        super::dispatch_client_invocations(&lua, &ctx).unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        let reply = loop {
            scheduler::step(&lua, &sched, Instant::now(), Duration::from_millis(5));
            let replies = super::collect_client_invocations(&lua, &ctx, &sched).unwrap();
            if let Some(reply) = replies.first() {
                break reply.clone();
            }
            assert!(Instant::now() < deadline, "callback did not complete");
        };
        assert_eq!(reply["ok"], extended, "{reply}");
        if extended {
            assert_eq!(reply["values"][0].as_f64(), Some(50005000.0));
        } else {
            assert!(
                reply["error"].as_str().unwrap().contains("CPU budget"),
                "{reply}"
            );
        }
    }
}

#[test]
fn json_encoded_len_matches_serde_json_string_len_across_all_shapes() {
    let samples = [
        json!(null),
        json!(true),
        json!(false),
        json!(0),
        json!(-2147483648i64),
        json!(3.141592653589793f64),
        json!(-1e-30f64),
        json!(""),
        json!("plain-ascii"),
        json!("escaped \"quotes\"\n\t\r\\ and control \u{0001} plus UTF-8 🦀🚀"),
        json!({"$remote_array": [1.0, null, "ok", {"$vector3": [1.5, -2.0, 0.25]}]}),
        json!({"$remote_map": [["alpha", true], [{"$bytes_hex": "ff00fe"}, 42]]}),
        json!({"$cframe": {"position": [1.0, 2.0, 3.0], "rotation": [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0]}}),
        json!({"$remote_variant": {"type": 30, "value": [{"$remote_variant": {"type": 2, "value": "nested"}}]}}),
    ];
    for sample in &samples {
        assert_eq!(
            super::json_encoded_len(sample),
            sample.to_string().len(),
            "mismatch for {sample:?}"
        );
    }
}

#[test]
fn remote_queue_bytes_follow_mixed_appends_and_same_length_refills() {
    let (lua, ctx, _sched) = runtime();
    let events = "remote_server_events";
    let calls = "remote_server_calls";
    let verify = |key: &str| {
        let expected: usize = ctx.borrow().effects[key].as_array().unwrap().iter()
            .map(|row| row.to_string().len()).sum();
        assert_eq!(super::effect_bytes(&ctx, key), expected);
        assert_eq!(super::effect_bytes(&ctx, key), expected);
    };
    for n in [90, 2, 600] {
        super::world::emit(&ctx, events, json!({"event":"x".repeat(n)}));
        super::world::emit(&ctx, calls, json!({"arguments":["y".repeat(n)]}));
        verify(events);
        verify(calls);
        lua.load("workspace.Event:FireServer('mixed')").exec().unwrap();
        verify(events);
        if n == 2 {
            ctx.borrow_mut().take_all_effects();
        } else {
            super::drain_outbound(&ctx);
        }
    }
}

#[test]
fn zero_alloc_byte_counters_enforce_exact_argument_and_queue_budgets() {
    let (lua, ctx, sched) = runtime();
    crate::rust_host::reflected_signals::install(&lua, &ctx).unwrap();
    ctx.borrow_mut().snapshot["persistent"] = json!(true);
    ctx.borrow_mut().snapshot["class_event_signatures"] =
        json!({"RemoteEvent": {"CustomReflected": [2]}});

    // A FireServer may take SEND_WIRE_BYTES on the wire: the tuple's count (5)
    // and a string's type byte and length (6) count with its bytes.
    let exact_send = "a".repeat(super::SEND_WIRE_BYTES - 11);
    let over_send = "a".repeat(super::SEND_WIRE_BYTES - 10);
    lua.globals().set("exact_send", exact_send.as_str()).unwrap();
    lua.globals().set("over_send", over_send.as_str()).unwrap();
    lua.load("workspace.Event:FireServer(exact_send)").exec().unwrap();
    let message: String = lua
        .load("local ok, e = pcall(function() workspace.Event:FireServer(over_send) end) return tostring(e)")
        .eval()
        .unwrap();
    assert!(message.contains("Remote argument exceeds byte limit"), "{message}");
    let _ = super::drain_outbound(&ctx);
    lua.globals().set("exact_send", mlua::Value::Nil).unwrap();
    lua.globals().set("over_send", mlua::Value::Nil).unwrap();

    // Queue accumulation up to MAX_EVENT_QUEUE_BYTES (128 MiB) for FireServer:
    // 19 events of ~7 MB fit, the next one is over.
    let big_chunk = "b".repeat(7_000_000);
    lua.globals().set("big_chunk", big_chunk.as_str()).unwrap();
    for _ in 0..19 {
        lua.load("workspace.Event:FireServer(big_chunk)").exec().unwrap();
    }
    assert!(lua
        .load("return not pcall(function() workspace.Event:FireServer(big_chunk) end)")
        .eval::<bool>()
        .unwrap());
    let _ = super::drain_outbound(&ctx);

    // InvokeServer queue byte overflow (MAX_QUEUE_BYTES, 64 MiB) rolls back
    // its pending request entry cleanly: 9 calls of ~7 MB fit.
    lua.load(
        r#"
        invoke_errors = 0
        for i = 1, 10 do
            task.spawn(function()
                local ok = pcall(function() workspace.Function:InvokeServer(big_chunk) end)
                if not ok then invoke_errors += 1 end
            end)
        end
        "#,
    )
    .exec()
    .unwrap();
    let report = scheduler::step(&lua, &sched, Instant::now(), Duration::from_millis(100));
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(lua.globals().get::<i64>("invoke_errors").unwrap(), 1);
    assert_eq!(
        super::active_requests(&lua).unwrap().as_array().unwrap().len(),
        9
    );
    let _ = super::drain_outbound(&ctx);
    lua.globals().set("big_chunk", mlua::Value::Nil).unwrap();
    let chunk = "b".repeat(60_000);
    lua.globals().set("chunk", chunk.as_str()).unwrap();
    let exact_str = "a".repeat(65_534);
    let over_str = "a".repeat(65_535);

    // Incoming OnClientEvent & $remote_variant byte limits.
    lua.load("received_len = 0; workspace.Event.OnClientEvent:Connect(function(s) received_len = #s end)")
        .exec()
        .unwrap();
    super::fire_client_event(&lua, &ctx, "event", &json!([exact_str])).unwrap();
    scheduler::step(&lua, &sched, Instant::now(), Duration::from_millis(50));
    assert_eq!(lua.globals().get::<i64>("received_len").unwrap(), 65_534);
    // Server data larger than the outgoing cap is delivered (Roblox servers
    // send big tables); only pathological sizes are refused.
    super::fire_client_event(&lua, &ctx, "event", &json!([over_str])).unwrap();
    let huge = "c".repeat(super::MAX_RECEIVED_BYTES);
    assert!(super::fire_client_event(&lua, &ctx, "event", &json!([huge.clone()])).is_err());
    let oversized_variant = json!([{"$remote_variant": {"type": 2, "value": huge}}]);
    assert!(super::fire_client_event(&lua, &ctx, "event", &oversized_variant).is_err());

    // reflected_signals::queue byte accumulation cap (256 KiB).
    for _ in 0..4 {
        lua.load("replicatesignal(workspace.Event.CustomReflected, chunk)")
            .exec()
            .unwrap();
    }
    assert!(!lua
        .load("return pcall(replicatesignal, workspace.Event.CustomReflected, chunk)")
        .eval::<bool>()
        .unwrap());
    let _ = super::drain_outbound(&ctx);
}

#[test]
fn server_sent_binary_values_are_not_held_to_the_outgoing_argument_limit() {
    // Pet Simulator 99 returns binary strings over 64 KiB from InvokeServer; a Roblox
    // client takes them. Outgoing values keep Rove's own argument bound.
    let big = serde_json::json!({"$bytes_hex": "ab".repeat(200_000)});
    let mut items = super::MAX_RECEIVED_ITEMS;
    assert!(super::validate_remote_json_detailed(&big, 0, &mut items, "$".to_owned(), true).is_ok());
    let mut items = super::MAX_ITEMS;
    assert!(super::validate_remote_json_detailed(&big, 0, &mut items, "$".to_owned(), false).is_err());
}

#[test]
fn invoke_server_is_one_native_method_for_every_remote_function() {
    // Roblox: rf.InvokeServer is the same C function for every RemoteFunction
    // and acts on the self it is given; a hookfunction on it sees every call
    // made through it (not `rf:InvokeServer()`, see the namecall test below).
    let (lua, ctx, sched) = runtime();
    lua.load(
        r#"
        local a = workspace.Function
        local first = a.InvokeServer
        local made = Instance.new("RemoteFunction")
        same = first == a.InvokeServer and first == workspace.Function.InvokeServer and made.InvokeServer == first
        local_ok, local_err = pcall(function() return made:InvokeServer() end)
        native = debug.info(a.InvokeServer, "s") == "[C]"
            and debug.info(a.InvokeServer, "n") == "InvokeServer"
        dot_ok, dot_err = pcall(a.InvokeServer, "not an instance")
        task.spawn(function() pcall(a.InvokeServer, a, "via method") end)
        task.spawn(function() pcall(function() return a:InvokeServer("via namecall") end) end)
        "#,
    )
    .exec()
    .unwrap();
    let report = scheduler::step(&lua, &sched, Instant::now(), Duration::from_millis(100));
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert!(lua.globals().get::<bool>("same").unwrap());
    assert!(lua.globals().get::<bool>("native").unwrap());
    assert!(!lua.globals().get::<bool>("dot_ok").unwrap());
    // Calling it on a RemoteFunction the server never sent still fails.
    assert!(!lua.globals().get::<bool>("local_ok").unwrap());
    let calls = super::drain_outbound(&ctx);
    let calls = calls["remote_server_calls"].as_array().unwrap();
    assert_eq!(calls.len(), 2);
    assert!(calls.iter().all(|c| c["node"] == "function"));
    assert_eq!(calls[0]["arguments"][0], json!("via method"));
    assert_eq!(calls[1]["arguments"][0], json!("via namecall"));
}

#[test]
fn references_to_instances_the_client_lacks_arrive_as_nil() {
    // Roblox delivers nil for an Instance the receiver does not have (streamed out,
    // parented to nil, or in ServerStorage) and keeps the rest of the call.
    let (lua, ctx, scheduler_ref) = runtime();
    lua.load("calls={}; workspace.Event.OnClientEvent:Connect(function(...) table.insert(calls, table.pack(...)) end)")
        .exec()
        .unwrap();
    let delta = json!({"version":1,"delta":true,"sequence":4,"actions":[
        {"sequence":2,"kind":"event","id":"event","name":"OnClientEvent","arguments":[
            {"$ref":"missing"}, "after", {"$ref":"function"}]},
        {"sequence":3,"kind":"event","id":"event","name":"OnClientEvent","arguments":[
            "map", {"$remote_map":[["gone",{"$ref":"missing"}],["kept",{"$ref":"function"}],["n",5]]}]},
        {"sequence":4,"kind":"event","id":"event","name":"OnClientEvent","arguments":[
            {"$remote_array":[{"$ref":"function"},{"$ref":"missing"},{"$ref":"event"}]}]}
    ]});
    let report = super::process_delta_events(&lua, &ctx, &delta, 1).unwrap();
    assert_eq!(report.received, 3);
    assert_eq!(report.rejected_payloads, 0);
    let stepped = scheduler::step(&lua, &scheduler_ref, Instant::now(), Duration::from_millis(50));
    assert!(stepped.errors.is_empty(), "{:?}", stepped.errors);
    lua.load(r#"
        assert(#calls == 3, #calls)
        local a = calls[1]
        assert(a.n == 3 and a[1] == nil and a[2] == "after" and a[3] == workspace.Function)
        local m = calls[2][2]
        assert(m.gone == nil and m.kept == workspace.Function and m.n == 5)
        local arr = calls[3][1]
        assert(arr[1] == workspace.Function and arr[2] == nil and arr[3] == workspace.Event)
    "#)
    .exec()
    .unwrap();
    // RemoteFunction calls from the server get nil the same way.
    lua.load("workspace.Function.OnClientInvoke=function(a, b) got = {a == nil, b} return 1 end").exec().unwrap();
    super::queue_client_invocation(&lua, &ctx, "function", 9, json!([{"$ref":"missing"}, "b"])).unwrap();
    super::dispatch_client_invocations(&lua, &ctx).unwrap();
    scheduler::step(&lua, &scheduler_ref, Instant::now(), Duration::from_millis(50));
    let replies = super::collect_client_invocations(&lua, &ctx, &scheduler_ref).unwrap();
    assert_eq!(replies, vec![json!({"node":"function","request_id":9,"ok":true,"values":[1.0]})]);
    lua.load("assert(got[1] == true and got[2] == 'b')").exec().unwrap();
}

#[test]
fn many_arguments_with_tables_fail_in_the_call_as_roblox_converts_them() {
    let (lua, ctx, sched) = runtime();
    let _ = crate::session_control::take_send_error();
    // sUNC's poooop call: 2,109 arguments, 2,100 of them a table holding a
    // table of 2,100 strings of 476 newlines. A Roblox client fails it as it
    // converts the arguments (2,110 values are on the stack before the first
    // table item is pushed; the limit is 301), so InvokeServer errors at once
    // and nothing is sent.
    lua.load(
        r#"
        local s = string.rep("\n", 476)
        local args = {}
        for i = 1, 2100 do args[i] = {table.create(2100, s)} end
        for i = 2101, 2109 do args[i] = {} end
        result = nil
        task.spawn(function()
            result = table.pack(pcall(workspace.Function.InvokeServer, workspace.Function, table.unpack(args)))
        end)
        "#,
    )
    .exec()
    .unwrap();
    let report = scheduler::step(&lua, &sched, Instant::now(), Duration::from_millis(50));
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    let checks: (bool, String) = lua
        .load("return result[1], result[2]")
        .eval()
        .unwrap();
    assert_eq!(checks, (false, "Max lua stack size reached".to_owned()));
    assert_eq!(super::active_requests(&lua).unwrap().as_array().unwrap().len(), 0);
    assert_eq!(super::drain_outbound(&ctx)["remote_server_calls"], json!([]));

    // The thresholds measured on a Roblox server (self + arguments + one
    // slot per array level, two per dictionary level, failing at 301).
    let error = |code: &str| -> String {
        lua.load(format!(
            "local function mk(n, v) local a = table.create(n) for i = 1, n do a[i] = v() end return a end \
             local ok, e = pcall(function() {code} end) return ok and 'ok' or tostring(e)"
        ))
        .eval()
        .unwrap()
    };
    let stack = "Max lua stack size reached";
    assert_eq!(error("workspace.Event:FireServer(table.unpack(mk(299, function() return {1} end)))"), stack);
    assert_eq!(error("workspace.Event:FireServer(table.unpack(mk(298, function() return {x = 1} end)))"), stack);
    assert_eq!(error("workspace.Event:FireServer(table.unpack(mk(298, function() return {{1}} end)))"), stack);
    assert_eq!(error("workspace.Event:FireServer(table.unpack(mk(297, function() return {{{1}}} end)))"), stack);
    assert_eq!(error("local t = {1} for i = 1, 298 do t = {t} end workspace.Event:FireServer(t)"), stack);
    assert_eq!(error("workspace.Event.FireServer(workspace.Event, table.unpack(mk(299, function() return {1} end)))"), stack);
    // Below the thresholds, or with only plain values and empty tables,
    // Roblox sends, and so does Rove (all checked on a Roblox server).
    let _ = super::drain_outbound(&ctx);
    for (code, count) in [
        ("workspace.Event:FireServer(table.unpack(mk(298, function() return {1} end)))", 298),
        ("workspace.Event:FireServer(table.unpack(mk(297, function() return {x = 1} end)))", 297),
        ("workspace.Event:FireServer(table.unpack(mk(2109, function() return {} end)))", 2109),
        ("workspace.Event:FireServer(table.unpack(mk(300, function() return 1 end)))", 300),
        ("workspace.Event:FireServer(table.unpack(mk(301, function() return 1 end)))", 301),
        ("local a = mk(250, function() return 1 end) a[250] = table.create(100, 7) workspace.Event:FireServer(table.unpack(a))", 250),
        ("local a = mk(250, function() return 1 end) a[1] = table.create(100, 7) workspace.Event:FireServer(table.unpack(a))", 250),
        ("local d = {} for i = 1, 100 do d['k' .. i] = i end local a = mk(250, function() return 1 end) a[250] = d workspace.Event:FireServer(table.unpack(a))", 250),
        ("local t = {1} for i = 1, 98 do t = {t} end local a = mk(100, function() return 1 end) a[101] = t workspace.Event:FireServer(table.unpack(a))", 101),
    ] {
        assert_eq!(error(code), "ok", "{code}");
        let sent = super::drain_outbound(&ctx)["remote_server_events"].clone();
        let sent = sent.as_array().unwrap();
        assert_eq!(sent.len(), 1, "{code}");
        assert_eq!(sent[0]["arguments"].as_array().unwrap().len(), count, "{code}");
    }
    // 100 plain arguments and a table nested 199 deep: Roblox's stack limit.
    assert_eq!(
        error("local t = {1} for i = 1, 198 do t = {t} end local a = mk(100, function() return 1 end) a[101] = t workspace.Event:FireServer(table.unpack(a))"),
        stack
    );
    // Nesting Roblox converts but deeper than Rove's encoder follows.
    let message = error("local t = {1} for i = 1, 297 do t = {t} end workspace.Event:FireServer(t)");
    assert!(message != "ok" && message != stack, "{message}");
    assert_eq!(super::drain_outbound(&ctx)["remote_server_events"], json!([]));
    assert_eq!(crate::session_control::take_send_error(), None);
}

#[test]
fn a_call_over_roblox_send_limits_waits_and_ends_the_session_with_the_replicator_error() {
    let (lua, ctx, sched) = runtime();
    let _ = crate::session_control::take_send_error();
    // Roblox converts these and queues the call (InvokeServer waits, FireServer
    // returns); its replicator throws once the strings written pass
    // 100,000,000 bytes or the values 5,000,000, and the client disconnects.
    lua.load(
        r#"
        local s = string.rep("a", 40000000)
        resumed = false
        task.spawn(function()
            pcall(workspace.Function.InvokeServer, workspace.Function, {s, s, s})
            resumed = true
        end)
        "#,
    )
    .exec()
    .unwrap();
    let report = scheduler::step(&lua, &sched, Instant::now(), Duration::from_millis(50));
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert!(!lua.globals().get::<bool>("resumed").unwrap());
    assert_eq!(super::active_requests(&lua).unwrap().as_array().unwrap().len(), 1);
    assert_eq!(super::drain_outbound(&ctx)["remote_server_calls"], json!([]));
    assert_eq!(
        crate::session_control::take_send_error().as_deref(),
        Some("Replicator send variant: Total string data size exceed limit! (120000000)")
    );

    lua.load("workspace.Event:FireServer(table.create(5000000, true))").exec().unwrap();
    assert_eq!(super::drain_outbound(&ctx)["remote_server_events"], json!([]));
    assert_eq!(
        crate::session_control::take_send_error().as_deref(),
        Some("Replicator send variant: Variant count exceeded limit! (5000001)")
    );

    // Within Roblox's limits, only a call over Rove's frame-sized wire budget
    // gets Rove's own error, and it ends nothing; smaller ones are sent.
    assert!(lua
        .load("return pcall(function() workspace.Event:FireServer(string.rep('a', 70000)) end)")
        .eval::<bool>()
        .unwrap());
    assert!(lua
        .load("return not pcall(function() workspace.Event:FireServer(string.rep('a', 9000000)) end)")
        .eval::<bool>()
        .unwrap());
    // Cyclic tables still fail as the call is made.
    assert!(lua
        .load("local t = {}; t[1] = t; return not pcall(function() workspace.Event:FireServer(t) end)")
        .eval::<bool>()
        .unwrap());
    assert_eq!(crate::session_control::take_send_error(), None);
}

#[test]
fn a_method_call_never_reaches_a_hookfunction_on_the_method() {
    // On Roblox an Instance's __namecall finds the member by name and calls its
    // implementation: `remote:FireServer()` never runs a hookfunction placed on
    // RemoteEvent.FireServer, only calling that function does, and a
    // __namecall hook sees the namecall. MacSploit captures (6-7 Dec 2026,
    // probes v4/v5/v8): the game's FireServer/InvokeServer namecalls reached
    // the probe's __namecall hook and never its hookfunction on the same
    // methods, which saw every direct call. Rove ran the hook for both.
    let (lua, ctx, sched) = runtime();
    crate::rust_host::closures::install(&lua).unwrap();
    crate::rust_host::source_helpers::executor_chunk_name(&lua);
    lua.load(
        r#"
        local event, func = workspace.Event, workspace.Function
        hooked = {}
        local oldFire
        oldFire = hookfunction(event.FireServer, function(self, ...)
            table.insert(hooked, "fire " .. tostring((...)))
            return oldFire(self, ...)
        end)
        local oldInvoke
        oldInvoke = hookfunction(func.InvokeServer, function(self, ...)
            table.insert(hooked, "invoke " .. tostring((...)))
            return oldInvoke(self, ...)
        end)
        local oldFind
        oldFind = hookfunction(workspace.FindFirstChild, function(self, ...)
            table.insert(hooked, "find " .. tostring((...)))
            return oldFind(self, ...)
        end)

        event:FireServer("namecall")
        event.FireServer(event, "direct")
        local fire = event.FireServer
        fire(event, "local")
        found = workspace:FindFirstChild("Event") == event and workspace.FindFirstChild(workspace, "Function") == func
        task.spawn(function() pcall(function() return func:InvokeServer("namecall") end) end)
        task.spawn(function() pcall(func.InvokeServer, func, "direct") end)

        -- a __namecall hook sees the namecall, and its original runs the method
        -- itself, not the hookfunction on it
        seen = {}
        local oldNamecall
        oldNamecall = hookmetamethod(game, "__namecall", function(self, ...)
            local method = getnamecallmethod()
            if method == "FireServer" or method == "FindFirstChild" then table.insert(seen, method) end
            return oldNamecall(self, ...)
        end)
        event:FireServer("through namecall hook")
        workspace:FindFirstChild("Event")
        hookmetamethod(game, "__namecall", oldNamecall)

        -- restored: nothing hooked any more
        restorefunction(event.FireServer)
        event.FireServer(event, "restored")
        "#,
    )
    .exec()
    .unwrap();
    let report = scheduler::step(&lua, &sched, Instant::now(), Duration::from_millis(100));
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    let hooked: Vec<String> = lua.load("return hooked").eval().unwrap();
    assert_eq!(hooked, ["fire direct", "fire local", "find Function", "invoke direct"]);
    let seen: Vec<String> = lua.load("return seen").eval().unwrap();
    assert_eq!(seen, ["FireServer", "FindFirstChild"]);
    assert!(lua.globals().get::<bool>("found").unwrap());
    // Every call still reached the server, hooked or not.
    let queued = super::drain_outbound(&ctx);
    let fired: Vec<String> = queued["remote_server_events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["arguments"][0].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(fired, ["namecall", "direct", "local", "through namecall hook", "restored"]);
    let invoked: Vec<String> = queued["remote_server_calls"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["arguments"][0].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(invoked, ["namecall", "direct"]);
}
