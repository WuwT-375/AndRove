//! Immediate signal delivery (Workspace.SignalBehavior Default/Immediate),
//! against what a real 0.751 client does (Pizza Place, Jailbreak, 23 Dec
//! 2026): a handler or waiting thread runs before the line after the write,
//! Fire or parent that fired it.
use super::{
    immediate_signals::{self, SignalBehavior},
    scheduler::{self, Scheduler, SchedulerRef},
    world::{self, World, WorldRef},
};
use mlua::Lua;
use serde_json::{json, Value as Json};
use std::{
    cell::RefCell,
    rc::Rc,
    time::{Duration, Instant},
};

/// A runtime whose Workspace holds `behavior` as the server replicates it
/// (`None`: no value, as in a test world).
fn runtime(behavior: Option<Json>) -> (Lua, WorldRef, SchedulerRef) {
    let mut workspace = json!({"id":"workspace","class_name":"Workspace","name":"Workspace","parent":"game","properties":{}});
    if let Some(value) = behavior {
        workspace["properties"]["SignalBehavior"] = value;
    }
    let snapshot = json!({"version":1,"sequence":0,"services":{"Workspace":"workspace"},"nodes":[
        {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{}},
        workspace,
        {"id":"event","class_name":"RemoteEvent","name":"Event","parent":"workspace","properties":{},"server_owned":true},
        {"id":"animation","class_name":"Animation","name":"IncomingAnimation","parent":"workspace",
         "properties":{"AnimationId":"rbxassetid://12345","AnimationContent":""}}
    ]});
    let ctx = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    let lua = Lua::new();
    super::install_bindings(&lua, &ctx).unwrap();
    let sched = Rc::new(RefCell::new(Scheduler::new()));
    scheduler::install(&lua, &sched).unwrap();
    (lua, ctx, sched)
}

fn enum_value(value: i64) -> Json {
    json!({"$enum":{"type":"SignalBehavior","value":value}})
}

fn pump(lua: &Lua, sched: &SchedulerRef) -> scheduler::StepReport {
    scheduler::step(lua, sched, Instant::now(), Duration::from_millis(100))
}

fn text(lua: &Lua, chunk: &str) -> String {
    lua.load(chunk).eval::<String>().unwrap()
}

/// The probe that ran on the real client (sb.luau), as one chunk.
const PROBE: &str = r#"
    local out = {}
    part = Instance.new("Part")
    got = "none"
    task.spawn(function() part.Changed:Wait() got = "resumed" end)
    part.Name = "Changed1"
    out[#out + 1] = "prop=" .. got
    bindable = Instance.new("BindableEvent")
    got2 = "none"
    task.spawn(function() bindable.Event:Wait() got2 = "resumed" end)
    bindable:Fire()
    out[#out + 1] = "bindable=" .. got2
    folder = Instance.new("Folder")
    got3 = "none"
    task.spawn(function() folder.ChildAdded:Wait() got3 = "resumed" end)
    Instance.new("Part").Parent = folder
    out[#out + 1] = "childadded=" .. got3
    return table.concat(out, ",")
"#;

#[test]
fn replicated_signal_behavior_is_read_from_workspace() {
    for (value, expected) in [
        (None, SignalBehavior::Deferred),
        (Some(enum_value(0)), SignalBehavior::Default),
        (Some(enum_value(1)), SignalBehavior::Immediate),
        (Some(enum_value(2)), SignalBehavior::Deferred),
        (Some(enum_value(3)), SignalBehavior::AncestryDeferred),
        (Some(json!(1)), SignalBehavior::Immediate),
        (Some(json!({"$enum":{"type":"SignalBehavior","name":"Default"}})), SignalBehavior::Default),
    ] {
        let (_lua, ctx, _sched) = runtime(value.clone());
        assert_eq!(immediate_signals::signal_behavior(&ctx), expected, "{value:?}");
    }
}

#[test]
fn probe_resumes_before_the_next_line_under_default_and_immediate() {
    // Jailbreak's server sends Default; PS99's sends Immediate.
    for value in [0, 1] {
        let (lua, _ctx, sched) = runtime(Some(enum_value(value)));
        assert_eq!(
            text(&lua, PROBE),
            "prop=resumed,bindable=resumed,childadded=resumed",
            "SignalBehavior {value}"
        );
        assert!(pump(&lua, &sched).errors.is_empty());
        assert_eq!(immediate_signals::pending_len(&lua), 0);
    }
}

#[test]
fn deferred_places_and_unset_workspaces_still_resume_at_the_next_resumption() {
    // MM2 sends Deferred. AncestryDeferred stays fully deferred until it is
    // known which signals the client runs at once in that mode.
    for value in [Some(enum_value(2)), Some(enum_value(3)), None] {
        let (lua, _ctx, sched) = runtime(value.clone());
        assert_eq!(text(&lua, PROBE), "prop=none,bindable=none,childadded=none", "{value:?}");
        assert_eq!(immediate_signals::pending_len(&lua), 0);
        assert!(pump(&lua, &sched).errors.is_empty());
        assert_eq!(text(&lua, "return got .. ',' .. got2 .. ',' .. got3"), "resumed,resumed,resumed");
    }
}

#[test]
fn connected_handlers_run_in_their_own_thread_before_the_firing_line_continues() {
    let (lua, _ctx, sched) = runtime(Some(enum_value(0)));
    let result = text(&lua, r#"
        log = {}
        local main = coroutine.running()
        local e = Instance.new("BindableEvent")
        e.Event:Connect(function(a, b)
            table.insert(log, "h:" .. a .. b .. ":" .. tostring(coroutine.running() ~= main))
        end)
        e:Fire(1, 2)
        table.insert(log, "after")
        local v = Instance.new("IntValue")
        v.Changed:Connect(function(n) table.insert(log, "value:" .. n) end)
        v:GetPropertyChangedSignal("Name"):Connect(function() table.insert(log, "name") end)
        v.Value = 7
        v.Name = "N"
        v:SetAttribute("A", 1)
        table.insert(log, "end")
        return table.concat(log, " ")
    "#);
    assert_eq!(result, "h:12:true after value:7 name end");
    assert!(pump(&lua, &sched).errors.is_empty());
}

#[test]
fn a_handler_that_yields_hands_control_back_to_the_firing_code() {
    let (lua, _ctx, sched) = runtime(Some(enum_value(1)));
    let result = text(&lua, r#"
        log = {}
        local e = Instance.new("BindableEvent")
        e.Event:Connect(function()
            table.insert(log, "start")
            task.wait()
            table.insert(log, "resumed")
        end)
        e:Fire()
        table.insert(log, "after")
        return table.concat(log, " ")
    "#);
    assert_eq!(result, "start after");
    std::thread::sleep(Duration::from_millis(5));
    assert!(pump(&lua, &sched).errors.is_empty());
    assert_eq!(text(&lua, "return table.concat(log, ' ')"), "start after resumed");
}

#[test]
fn nested_fires_run_inside_the_handler_that_made_them_in_fifo_order() {
    let (lua, _ctx, sched) = runtime(Some(enum_value(0)));
    // Rove runs an event's handlers newest connection first (checked on
    // Roblox): `second` is connected last, so it runs first.
    let result = text(&lua, r#"
        log = {}
        local outer = Instance.new("BindableEvent")
        local inner = Instance.new("BindableEvent")
        inner.Event:Connect(function(tag)
            table.insert(log, "inner(" .. tag .. ")")
        end)
        outer.Event:Connect(function()
            table.insert(log, "first:start")
            inner:Fire("first")
            table.insert(log, "first:end")
        end)
        outer.Event:Connect(function()
            table.insert(log, "second:start")
            inner:Fire("second")
            table.insert(log, "second:end")
        end)
        outer:Fire()
        table.insert(log, "after")
        return table.concat(log, " ")
    "#);
    assert_eq!(
        result,
        "second:start inner(second) second:end first:start inner(first) first:end after"
    );
    assert!(pump(&lua, &sched).errors.is_empty());
}

#[test]
fn self_refiring_handlers_stop_at_the_reentrancy_limit_with_a_warning() {
    let (lua, _ctx, sched) = runtime(Some(enum_value(0)));
    let nested: u32 = lua.load(r#"
        warnings = {}
        real_warn = warn
        warn = function(message) table.insert(warnings, message) end
        count = 0
        local v = Instance.new("IntValue")
        v.Changed:Connect(function()
            count += 1
            v.Value += 1
        end)
        v.Value = 1
        return count
    "#).eval().unwrap();
    // Handlers nest until the native stack runs low; the rest keep their
    // place in the queue and run at the next resumption. Either way each
    // runs one level deeper, and the 80th level is the last.
    assert!(nested >= 16, "{nested}");
    for _ in 0..100 {
        assert!(pump(&lua, &sched).errors.is_empty());
    }
    let result = text(&lua, "warn = real_warn; return count .. '|' .. tostring(warnings[1]) .. '|' .. #warnings");
    assert_eq!(
        result,
        format!("{}|Maximum event re-entrancy depth exceeded for Changed|1", scheduler::MAX_REENTRY_DEPTH)
    );
    assert_eq!(immediate_signals::pending_len(&lua), 0);
}

#[test]
fn destroy_fires_removal_events_before_the_line_after_it_in_order() {
    let (lua, _ctx, sched) = runtime(Some(enum_value(0)));
    let result = text(&lua, r#"
        log = {}
        local root = Instance.new("Folder", workspace)
        local item = Instance.new("Folder", root)
        local leaf = Instance.new("Part", item)
        root.DescendantRemoving:Connect(function(d) table.insert(log, "removing:" .. d.ClassName) end)
        root.ChildRemoved:Connect(function(c) table.insert(log, "childremoved") end)
        item.AncestryChanged:Connect(function() table.insert(log, "ancestry") end)
        item.Destroying:Connect(function() table.insert(log, "destroying") end)
        item:Destroy()
        table.insert(log, "after")
        return table.concat(log, " ")
    "#);
    // Destroying first, DescendantRemoving (the item, then its leaf) before
    // ChildRemoved, all before the next line. Rove's handlers still see the
    // finished unparent (they run after Destroy returns), not the half-way
    // state a real client's DescendantRemoving handler sees.
    assert_eq!(
        result,
        "destroying removing:Folder removing:Part childremoved ancestry after"
    );
    assert!(pump(&lua, &sched).errors.is_empty());
}

#[test]
fn parent_changes_fire_child_and_descendant_events_before_the_next_line() {
    let (lua, _ctx, sched) = runtime(Some(enum_value(1)));
    let result = text(&lua, r#"
        log = {}
        local a = Instance.new("Folder", workspace)
        local b = Instance.new("Folder", workspace)
        local item = Instance.new("Part")
        a.ChildAdded:Connect(function(c) table.insert(log, "a+" .. tostring(c.Parent == a)) end)
        a.ChildRemoved:Connect(function() table.insert(log, "a-") end)
        b.DescendantAdded:Connect(function() table.insert(log, "b+desc") end)
        item.Parent = a
        table.insert(log, "|")
        item.Parent = b
        table.insert(log, "|")
        return table.concat(log, " ")
    "#);
    assert_eq!(result, "a+true | a- b+desc |");
    assert!(pump(&lua, &sched).errors.is_empty());
}

#[test]
fn handlers_disconnected_before_their_turn_do_not_run() {
    let (lua, _ctx, sched) = runtime(Some(enum_value(0)));
    let result = text(&lua, r#"
        log = {}
        local e = Instance.new("BindableEvent")
        local conns = {}
        e.Event:Connect(function() table.insert(log, "kept") end)
        conns.late = e.Event:Connect(function() table.insert(log, "late") end)
        conns.killer = e.Event:Connect(function() table.insert(log, "killer"); conns.late:Disconnect() end)
        e:Fire()
        table.insert(log, "after")
        return table.concat(log, " ")
    "#);
    // killer (newest) runs first and disconnects late, whose delivery is dropped.
    assert_eq!(result, "killer kept after");
    assert!(pump(&lua, &sched).errors.is_empty());
}

#[test]
fn engine_fires_outside_an_api_call_stay_queued_for_the_scheduler() {
    let (lua, ctx, sched) = runtime(Some(enum_value(0)));
    lua.load(r#"
        got = "none"
        bindable = Instance.new("BindableEvent")
        bindable.Event:Connect(function() got = "ran" end)
    "#).exec().unwrap();
    let id = world::instance_id(&lua.globals().get::<mlua::Value>("bindable").unwrap()).unwrap();
    // A replication delta, physics or input fire: no Lua API call is on the
    // stack, so it is delivered by the scheduler step after the engine step.
    super::signals::fire(&lua, &ctx, &id, "Event", mlua::MultiValue::new()).unwrap();
    assert_eq!(immediate_signals::pending_len(&lua), 0);
    assert_eq!(text(&lua, "return got"), "none");
    assert!(pump(&lua, &sched).errors.is_empty());
    assert_eq!(text(&lua, "return got"), "ran");
}

#[test]
fn held_remote_events_never_reach_a_connection_inside_connect() {
    // Jailbreak (Default) kicks a client whose Postie answers before the
    // game sets its callback: held events wait for the next resumption even
    // when Connect is reached inside an API call (539f1715).
    let (lua, ctx, sched) = runtime(Some(enum_value(0)));
    lua.load("ev = workspace.Event").exec().unwrap();
    for i in 1..=2 {
        super::remotes::fire_client_event(&lua, &ctx, "event", &json!([i])).unwrap();
    }
    let during = immediate_signals::api_call(&lua, || {
        lua.load("seen = {}; ev.OnClientEvent:Connect(function(v) table.insert(seen, v) end); return table.concat(seen, ',')")
            .eval::<String>()
    })
    .unwrap();
    assert_eq!(during, "");
    assert_eq!(text(&lua, "return table.concat(seen, ',')"), "");
    assert!(pump(&lua, &sched).errors.is_empty());
    assert_eq!(text(&lua, "return table.concat(seen, ',')"), "1,2");
}

#[test]
fn tween_events_fired_while_playback_state_is_borrowed_do_not_panic() {
    // The naive Immediate fix ran handlers inside signals::fire, under the
    // Tween's state borrow and the playback store: a handler that read
    // PlaybackState or called Cancel/Play panicked ("RefCell already
    // borrowed", playback.rs). They now run after Play returns.
    let (lua, ctx, sched) = runtime(Some(enum_value(0)));
    let result = text(&lua, r#"
        log = {}
        v = Instance.new("NumberValue", workspace)
        local ts = game:GetService("TweenService")
        tw = ts:Create(v, TweenInfo.new(1, Enum.EasingStyle.Linear), {Value = 10})
        tw2 = ts:Create(v, TweenInfo.new(1, Enum.EasingStyle.Linear), {Value = 5})
        tw:GetPropertyChangedSignal("PlaybackState"):Connect(function()
            table.insert(log, "tw:" .. tw.PlaybackState.Name)
            if tw.PlaybackState == Enum.PlaybackState.Playing then
                tw:Pause()
            end
        end)
        tw.Completed:Connect(function(state)
            table.insert(log, "done:" .. state.Name)
            tw:Play()
        end)
        tw:Play()
        table.insert(log, "after-play")
        tw2:Play() -- cancels tw while the store is borrowed
        table.insert(log, "after-play2")
        tw:Cancel()
        table.insert(log, "end")
        return table.concat(log, " ")
    "#);
    assert!(result.starts_with("tw:Playing tw:Paused after-play"), "{result}");
    assert!(result.ends_with("end"), "{result}");
    for _ in 0..3 {
        super::playback::step(&lua, &ctx, 0.5).unwrap();
        assert!(pump(&lua, &sched).errors.is_empty());
    }
}

#[test]
fn animation_track_events_fired_while_track_state_is_borrowed_do_not_panic() {
    let (lua, ctx, sched) = runtime(Some(enum_value(0)));
    let result = text(&lua, r#"
        log = {}
        local rig = Instance.new("Model", workspace)
        local controller = Instance.new("AnimationController", rig)
        local animator = Instance.new("Animator", controller)
        track = animator:LoadAnimation(workspace.IncomingAnimation)
        track.Changed:Connect(function(key)
            table.insert(log, key)
            -- Reads and writes of the track inside its own notification.
            local _ = track.IsPlaying, track.Speed, track.WeightTarget
            if key == "IsPlaying" and track.IsPlaying then
                track:AdjustSpeed(2)
            end
        end)
        track.Stopped:Connect(function()
            table.insert(log, "stopped")
            track:Play(0)
            track:Stop(0)
        end)
        track:Play(0)
        table.insert(log, "|")
        track:Stop(0)
        table.insert(log, "|")
        return table.concat(log, " ")
    "#);
    assert!(result.contains("IsPlaying"), "{result}");
    assert!(result.contains("Speed"), "{result}");
    for _ in 0..3 {
        super::playback::step(&lua, &ctx, 0.25).unwrap();
        assert!(pump(&lua, &sched).errors.is_empty());
    }
}

#[test]
fn parallel_connections_stay_deferred() {
    let (lua, _ctx, sched) = runtime(Some(enum_value(0)));
    // A ConnectParallel handler outside an Actor errors or is deferred; in no
    // case does it run before the next line.
    let result = text(&lua, r#"
        got = "none"
        local e = Instance.new("BindableEvent")
        local ok = pcall(function()
            e.Event:ConnectParallel(function() got = "ran" end)
        end)
        e:Fire()
        return got
    "#);
    assert_eq!(result, "none");
    let _ = pump(&lua, &sched);
}


// ---- Adversarial review (wf9/immediate-signals-reviewed) ----

/// A handler run at a safe point may call anything: tween, track, tag,
/// attribute, Destroy and reparent APIs that hold subsystem borrows while
/// they fire. None of it may panic, and the firing line still sees the
/// handlers' effects.
#[test]
fn handlers_that_reenter_borrowing_subsystems_do_not_panic() {
    let (lua, ctx, sched) = runtime(Some(enum_value(0)));
    let result = text(&lua, r#"
        log = {}
        local cs = game:GetService("CollectionService")
        local ts = game:GetService("TweenService")
        local v = Instance.new("NumberValue", workspace)
        tw = ts:Create(v, TweenInfo.new(1), {Value = 3})
        local p = Instance.new("Part", workspace)
        cs:GetInstanceAddedSignal("t"):Connect(function(inst)
            table.insert(log, "added")
            tw:Play()
            cs:RemoveTag(inst, "t")
            inst:SetAttribute("a", 1)
        end)
        cs:GetInstanceRemovedSignal("t"):Connect(function() table.insert(log, "removed"); tw:Cancel() end)
        p:GetAttributeChangedSignal("a"):Connect(function() table.insert(log, "attr"); tw:Pause() end)
        tw:GetPropertyChangedSignal("PlaybackState"):Connect(function() cs:AddTag(p, "u"); p:SetAttribute("b", tw.PlaybackState.Name) end)
        cs:AddTag(p, "t")
        table.insert(log, "|")
        local root = Instance.new("Folder", workspace)
        for i = 1, 5 do Instance.new("Folder", root).Name = "c" .. i end
        root.DescendantRemoving:Connect(function(d)
            table.insert(log, "rm:" .. d.Name)
            -- Destroy a sibling, reparent another, while root is being destroyed.
            local s = root:FindFirstChild("c3")
            if s and s ~= d then s:Destroy() end
            local m = root:FindFirstChild("c5")
            if m and m ~= d then m.Parent = workspace end
        end)
        root.ChildRemoved:Connect(function(c) c:SetAttribute("gone", true) end)
        root:Destroy()
        table.insert(log, "|")
        return table.concat(log, " ")
    "#);
    assert!(result.starts_with("added"), "{result}");
    assert!(result.contains("attr") && result.contains("removed"), "{result}");
    assert!(result.contains("rm:"), "{result}");
    for _ in 0..3 {
        super::playback::step(&lua, &ctx, 0.5).unwrap();
        assert!(pump(&lua, &sched).errors.is_empty());
    }
    assert_eq!(immediate_signals::pending_len(&lua), 0);
}

/// Mutual recursion across many objects (A.Changed sets B, B.Changed sets
/// A, ...) and BindableEvent Fire inside Fire never overflow the native
/// stack and stop at the re-entrancy limit.
#[test]
fn mutual_recursion_across_objects_is_bounded() {
    let (lua, _ctx, sched) = runtime(Some(enum_value(1)));
    lua.load(r#"
        warn = function() end
        hits = 0
        local values = {}
        for i = 1, 4 do values[i] = Instance.new("IntValue") end
        for i = 1, 4 do
            local nxt = values[i % 4 + 1]
            values[i].Changed:Connect(function(x) hits += 1; nxt.Value = x + 1 end)
        end
        values[1].Value = 1
        fires = 0
        local e = Instance.new("BindableEvent")
        e.Event:Connect(function() fires += 1; e:Fire() end)
        e:Fire()
    "#).exec().unwrap();
    for _ in 0..200 {
        assert!(pump(&lua, &sched).errors.is_empty());
    }
    let hits: u32 = lua.load("return hits").eval().unwrap();
    assert_eq!(hits as usize, scheduler::MAX_REENTRY_DEPTH as usize);
    let fires: u32 = lua.load("return fires").eval().unwrap();
    assert_eq!(fires as usize, scheduler::MAX_REENTRY_DEPTH as usize);
    assert_eq!(immediate_signals::pending_len(&lua), 0);
}

/// A handler that errors reports the error and does not stop the other
/// handlers of that fire or the firing code.
#[test]
fn an_erroring_handler_does_not_stop_the_rest() {
    let (lua, _ctx, sched) = runtime(Some(enum_value(0)));
    let result = text(&lua, r#"
        log = {}
        local e = Instance.new("BindableEvent")
        e.Event:Connect(function() table.insert(log, "first") end)
        e.Event:Connect(function() error("boom") end)
        e:Fire()
        table.insert(log, "after")
        return table.concat(log, " ")
    "#);
    assert_eq!(result, "first after");
    let _ = pump(&lua, &sched);
}

/// Deferred places: a fire inside an API call queues nothing for the safe
/// point at all (byte-for-byte the old path).
#[test]
fn deferred_places_queue_nothing_for_the_safe_point() {
    for behavior in [Some(enum_value(2)), Some(enum_value(3)), None] {
        let (lua, _ctx, sched) = runtime(behavior);
        lua.load(r#"
            got = 0
            local v = Instance.new("IntValue")
            v.Changed:Connect(function() got += 1 end)
            task.spawn(function() v.Changed:Wait() got += 10 end)
            v.Value = 5
        "#).exec().unwrap();
        assert_eq!(immediate_signals::pending_len(&lua), 0);
        assert_eq!(lua.load("return got").eval::<i64>().unwrap(), 0);
        assert!(pump(&lua, &sched).errors.is_empty());
        assert_eq!(lua.load("return got").eval::<i64>().unwrap(), 11);
    }
}

/// A coroutine.wrap coroutine waiting on an event resumes immediately too,
/// and a waiter cancelled by an earlier handler of the same fire never runs.
#[test]
fn cancelled_waiters_do_not_run_and_wrapped_waiters_resume() {
    let (lua, _ctx, sched) = runtime(Some(enum_value(0)));
    let result = text(&lua, r#"
        log = {}
        local e = Instance.new("BindableEvent")
        local waiter = task.spawn(function() e.Event:Wait(); table.insert(log, "waiter") end)
        e.Event:Connect(function() table.insert(log, "canceller"); task.cancel(waiter) end)
        e:Fire()
        table.insert(log, "after")
        return table.concat(log, " ")
    "#);
    assert!(!result.contains("waiter"), "{result}");
    assert!(result.ends_with("after"), "{result}");
    assert!(pump(&lua, &sched).errors.is_empty());
    assert!(!text(&lua, "return table.concat(log, ' ')").contains("waiter"));
}

/// Two handlers that each re-fire their own event make a binary tree of
/// deliveries. Walked inside the one Fire call it never ended, and the leaves
/// it left queued exhausted mlua's reference slots (a Rust panic, after ~4
/// minutes in a debug build). A burst now hands what is left to the ready
/// queue after a bounded time, and the firing line goes on.
#[test]
fn fan_out_refires_are_bounded_and_do_not_panic() {
    let (lua, _ctx, sched) = runtime(Some(enum_value(0)));
    let started = Instant::now();
    let result = text(&lua, r#"
        warn = function() end
        fires = 0
        local e = Instance.new("BindableEvent")
        e.Event:Connect(function() fires += 1; e:Fire() end)
        e.Event:Connect(function() fires += 1; e:Fire() end)
        e:Fire()
        return "after:" .. tostring(fires > 0)
    "#);
    assert_eq!(result, "after:true");
    assert!(started.elapsed() < Duration::from_secs(60), "{:?}", started.elapsed());
    for _ in 0..5 {
        assert!(pump(&lua, &sched).errors.is_empty());
    }
    lua.load("fires = 0").exec().unwrap();
}
