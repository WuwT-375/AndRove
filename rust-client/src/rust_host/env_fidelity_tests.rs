//! Client environment values a LocalScript reads, each checked against a Roblox
//! server (oc-luau) or Roblox's own scripts and documentation.
use super::{
    scheduler::{self, Scheduler},
    world::{World, WorldRef},
};
use mlua::{Lua, MultiValue};
use serde_json::json;
use std::{
    cell::RefCell,
    rc::Rc,
    time::{Duration, Instant},
};

fn fixture() -> WorldRef {
    let snapshot = json!({"version":1,"sequence":1,"input_capabilities":{"KeyboardEnabled":true,"MouseEnabled":true},
        "services":{"Workspace":"ws","RunService":"run","Stats":"stats","GuiService":"gui","SoundService":"sound",
            "ContextActionService":"cas","UserInputService":"uis","VRService":"vr","Players":"players"},
        "nodes":[
        {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{},"server_owned":true},
        {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{},"server_owned":true},
        {"id":"floor","class_name":"Part","name":"Floor","parent":"ws","properties":{"Anchored":true},"server_owned":true},
        {"id":"spawn","class_name":"SpawnLocation","name":"SpawnLocation","parent":"ws","properties":{"Anchored":true},"server_owned":true},
        {"id":"run","class_name":"RunService","name":"RunService","parent":"game","properties":{},"server_owned":true},
        {"id":"stats","class_name":"Stats","name":"Stats","parent":"game","properties":{},"server_owned":true},
        {"id":"gui","class_name":"GuiService","name":"GuiService","parent":"game","properties":{},"server_owned":true},
        {"id":"sound","class_name":"SoundService","name":"SoundService","parent":"game","properties":{},"server_owned":true},
        {"id":"cas","class_name":"ContextActionService","name":"ContextActionService","parent":"game","properties":{},"server_owned":true},
        {"id":"uis","class_name":"UserInputService","name":"UserInputService","parent":"game","properties":{},"server_owned":true},
        {"id":"vr","class_name":"VRService","name":"VRService","parent":"game","properties":{},"server_owned":true},
        {"id":"players","class_name":"Players","name":"Players","parent":"game","properties":{},"server_owned":true},
        {"id":"stored","class_name":"Part","name":"Stored","parent":"game","properties":{},"server_owned":true}
    ]});
    Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()))
}

fn setup() -> (Lua, WorldRef, scheduler::SchedulerRef) {
    let lua = Lua::new();
    let ctx = fixture();
    let sched = Rc::new(RefCell::new(Scheduler::new()));
    scheduler::install(&lua, &sched).unwrap();
    super::install_bindings(&lua, &ctx).unwrap();
    (lua, ctx, sched)
}

/// Runs `source` as a scheduled task (so thread identities apply) to completion.
fn run(lua: &Lua, sched: &scheduler::SchedulerRef, source: &str) {
    lua.globals().set("__done", false).unwrap();
    let source = format!("{source}\n__done = true");
    let f = lua.load(&source).into_function().unwrap();
    scheduler::enqueue_with_policy(lua, f, MultiValue::new(), scheduler::TaskPolicy::default())
        .unwrap();
    for _ in 0..20 {
        let report = scheduler::step(lua, sched, Instant::now(), Duration::from_millis(50));
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        if lua.globals().get::<bool>("__done").unwrap() {
            return;
        }
    }
    panic!("task did not finish");
}

#[test]
fn executor_closure_predicates_match_unc() {
    let (lua, _ctx, _sched) = setup();
    // The UNC/sUNC closure predicates are a primary detection surface. Expected
    // behavior is documented: Lua closures vs C closures, and newcclosure wraps
    // a Lua function into a C closure that still calls through.
    let report: String = lua
        .load(
            r#"
            local bad = {}
            local function check(label, got, want)
                if got ~= want then
                    table.insert(bad, `{label}: got {tostring(got)}, want {tostring(want)}`)
                end
            end
            local lua_fn = function() return 1 end
            check("islclosure(lua)", islclosure(lua_fn), true)
            check("islclosure(C)", islclosure(print), false)
            check("iscclosure(C)", iscclosure(print), true)
            check("iscclosure(lua)", iscclosure(lua_fn), false)
            -- newcclosure: wraps a Lua fn as a C closure that still calls through.
            local wrapped = newcclosure(lua_fn)
            check("newcclosure iscclosure", iscclosure(wrapped), true)
            check("newcclosure calls through", wrapped(), 1)
            -- setreadonly / isreadonly round-trip on a plain table.
            local t = {}
            check("isreadonly default", isreadonly(t), false)
            setreadonly(t, true)
            check("isreadonly after set", isreadonly(t), true)
            check("frozen rejects write", pcall(function() t.x = 1 end), false)
            setreadonly(t, false)
            t.x = 1
            check("writable after unset", t.x, 1)
            return table.concat(bad, "; ")
        "#,
        )
        .eval()
        .unwrap();
    assert_eq!(report, "", "executor closure predicate mismatches");
}

#[test]
fn remaining_datatype_tostrings_are_structurally_roblox() {
    let (lua, _ctx, _sched) = setup();
    // Integer-valued cases pin the structure (component count, separators,
    // braces) without precision ambiguity — the class of bug Vector3 had
    // (a custom type falling through to a wrong default tostring).
    let report: String = lua
        .load(
            r#"
            local bad = {}
            local function check(label, got, want)
                if got ~= want then
                    table.insert(bad, `{label}: got {tostring(got)}, want {tostring(want)}`)
                end
            end
            check("Color3", tostring(Color3.new(1, 0, 0)), "1, 0, 0")
            check("UDim", tostring(UDim.new(1, 2)), "1, 2")
            check("UDim2", tostring(UDim2.new(1, 2, 3, 4)), "{1, 2}, {3, 4}")
            check("Rect", tostring(Rect.new(1, 2, 3, 4)), "1, 2, 3, 4")
            check("BrickColor", tostring(BrickColor.new("Bright red")), "Bright red")
            return table.concat(bad, "; ")
        "#,
        )
        .eval()
        .unwrap();
    assert_eq!(report, "", "datatype tostring structural mismatches");
}

#[test]
fn enum_and_fullname_formats_match_roblox() {
    let (lua, _ctx, _sched) = setup();
    let report: String = lua
        .load(
            r#"
            local bad = {}
            local function check(label, got, want)
                if got ~= want then
                    table.insert(bad, `{label}: got {tostring(got)}, want {tostring(want)}`)
                end
            end
            -- EnumItem tostring is the full dotted path.
            check("tostring(EnumItem)", tostring(Enum.Material.Plastic), "Enum.Material.Plastic")
            check("tostring(EnumType)", tostring(Enum.Material), "Material")
            -- EnumItem fields.
            check("EnumItem.Name", Enum.SortOrder.Name.Name, "Name")
            check("EnumItem.Value", Enum.SortOrder.Name.Value, 0)
            check("EnumItem.EnumType", Enum.SortOrder.Name.EnumType, Enum.SortOrder)
            -- GetFullName walks from the DataModel child (game itself omitted).
            local folder = Instance.new("Folder")
            folder.Name = "Outer"
            folder.Parent = workspace
            local part = Instance.new("Part")
            part.Name = "Inner"
            part.Parent = folder
            check("GetFullName", part:GetFullName(), "Workspace.Outer.Inner")
            -- A part parented to nil is just its own name.
            local orphan = Instance.new("Part")
            orphan.Name = "Lonely"
            check("GetFullName orphan", orphan:GetFullName(), "Lonely")
            return table.concat(bad, "; ")
        "#,
        )
        .eval()
        .unwrap();
    assert_eq!(report, "", "enum / GetFullName mismatches");
}

#[test]
fn native_type_and_instance_tostring_match_roblox() {
    let (lua, _ctx, _sched) = setup();
    let report: String = lua
        .load(
            r#"
            local bad = {}
            local function check(label, got, want)
                if got ~= want then
                    table.insert(bad, `{label}: got {tostring(got)}, want {tostring(want)}`)
                end
            end
            -- Luau's primitive type() of the native Vector3 is "vector", not
            -- "userdata"; executors and obfuscators check this.
            check("type(Vector3)", type(Vector3.new(1, 2, 3)), "vector")
            check("type(CFrame)", type(CFrame.new()), "userdata")
            check("type(Color3)", type(Color3.new()), "userdata")
            -- tostring(Instance) is its Name.
            local part = Instance.new("Part")
            part.Name = "Widget"
            check("tostring(part)", tostring(part), "Widget")
            check("tostring(workspace)", tostring(workspace), "Workspace")
            -- getrenv() is a stable identity across calls.
            check("getrenv stable", getrenv() == getrenv(), true)
            return table.concat(bad, "; ")
        "#,
        )
        .eval()
        .unwrap();
    assert_eq!(report, "", "native type / tostring mismatches");
}

#[test]
fn runtime_error_messages_match_luau() {
    // The wording of Luau's runtime errors is a common anti-cheat / obfuscator
    // fingerprint (executors read pcall messages and the traceback). These are
    // Luau's canonical messages, confirmed produced by this engine (19 Dec probe
    // via `rove run`); pin them so an engine change can't silently drift the
    // wording. Substring checks keep the test independent of the chunk-name
    // position prefix (`chunk:line: `).
    let (lua, _ctx, _sched) = setup();
    let report: String = lua
        .load(
            r#"
            local bad = {}
            local function has(label, f, want)
                local ok, err = pcall(f)
                if ok then
                    table.insert(bad, `{label}: expected an error, got none`)
                elseif not string.find(tostring(err), want, 1, true) then
                    table.insert(bad, `{label}: got {tostring(err)}, want substring [{want}]`)
                end
            end
            has("arith on nil", function() return nil + 1 end,
                "attempt to perform arithmetic (add) on nil and number")
            has("concatenate nil", function() return "x" .. nil end,
                "attempt to concatenate string with nil")
            has("call a table", function() local t = {} return t() end,
                "attempt to call a table value")
            has("index nil", function() local x = nil return x.y end,
                "attempt to index nil with 'y'")
            has("index number", function() local x = 5 return x.y end,
                "attempt to index number with 'y'")
            -- error() with the default level prepends the chunk:line position;
            -- level 0 suppresses it. Both are observable executor behaviors.
            has("error position prefix", function() error("boom") end, ": boom")
            local ok0, e0 = pcall(function() error("bare", 0) end)
            if ok0 or tostring(e0) ~= "bare" then
                table.insert(bad, `error(msg,0): got {tostring(e0)}, want exactly [bare]`)
            end
            return table.concat(bad, "; ")
        "#,
        )
        .eval()
        .unwrap();
    assert_eq!(
        report, "",
        "runtime error-message mismatches (anti-cheat fingerprint)"
    );
}

#[test]
fn typeof_of_every_datatype_matches_roblox() {
    let (lua, _ctx, _sched) = setup();
    // typeof is a common anti-cheat/obfuscator check; the strings are stable
    // and documented. Each pair is {value, expected}; mismatches are collected
    // so one bad entry reports them all rather than aborting at the first.
    let mismatches: String = lua
        .load(
            r#"
            local cases = {
                {Vector3.new(1, 2, 3), "Vector3"},
                {Vector2.new(1, 2), "Vector2"},
                {CFrame.new(), "CFrame"},
                {Color3.new(0, 0, 0), "Color3"},
                {UDim.new(0, 0), "UDim"},
                {UDim2.new(), "UDim2"},
                {Rect.new(0, 0, 1, 1), "Rect"},
                {NumberRange.new(1), "NumberRange"},
                {Ray.new(Vector3.new(), Vector3.new(0, 0, 1)), "Ray"},
                {Region3.new(Vector3.new(), Vector3.new(1, 1, 1)), "Region3"},
                {Random.new(), "Random"},
                {TweenInfo.new(), "TweenInfo"},
                {BrickColor.new("Bright red"), "BrickColor"},
                {NumberSequence.new(1), "NumberSequence"},
                {ColorSequence.new(Color3.new()), "ColorSequence"},
                {Enum.Material.Plastic, "EnumItem"},
                {Enum.Material, "Enum"},
                {Enum, "Enums"},
                {Instance.new("Part"), "Instance"},
                {"s", "string"}, {1, "number"}, {1.5, "number"},
                {true, "boolean"}, {print, "function"}, {{}, "table"},
            }
            local bad = {}
            for _, case in cases do
                local got = typeof(case[1])
                if got ~= case[2] then
                    table.insert(bad, `{case[2]} -> {got}`)
                end
            end
            return table.concat(bad, "; ")
        "#,
        )
        .eval()
        .unwrap();
    assert_eq!(mismatches, "", "typeof mismatches (expected -> got)");
}

#[test]
fn datatype_tostring_matches_roblox_format() {
    let (lua, _ctx, _sched) = setup();
    // CFrame prints all twelve components (position then the 3x3 rotation)
    // with %.9g of the f32 value, no %f padding.
    let (v3, v3f, cf, v2): (String, String, String, String) = lua
        .load(
            r#"
            return
                tostring(Vector3.new(1, 2, 3)),
                tostring(Vector3.new(1.2, 3, 4)),
                tostring(CFrame.new(1, 2, 3)),
                tostring(Vector2.new(0.1, 1))
        "#,
        )
        .eval()
        .unwrap();
    assert_eq!(v3, "1, 2, 3", "Vector3 integers");
    assert_eq!(cf, "1, 2, 3, 1, 0, 0, 0, 1, 0, 0, 0, 1", "CFrame twelve components");
    // Vector3 is the native vector: each float widened to a double, printed
    // like tostring(number) (read on a real 0.751 client, 23 Dec 2026).
    assert_eq!(v3f, "1.2000000476837158, 3, 4", "Vector3 as Luau numbers");
    assert_eq!(v2, "0.100000001, 1", "Vector2 %.9g of f32");
}

#[test]
fn instance_metatable_is_locked_like_roblox() {
    let (lua, _ctx, _sched) = setup();
    // getmetatable on any Instance returns the locked-string sentinel, while
    // getrawmetatable still reaches the real (table) metatable, matching Roblox.
    let (game_mt, part_mt, raw_is_table): (String, String, bool) = lua
        .load(
            r#"
            local part = Instance.new("Part")
            return
                tostring(getmetatable(game)),
                tostring(getmetatable(part)),
                type(getrawmetatable(game)) == "table"
        "#,
        )
        .eval()
        .unwrap();
    assert_eq!(game_mt, "The metatable is locked");
    assert_eq!(part_mt, "The metatable is locked");
    assert!(raw_is_table, "getrawmetatable must still return the real metatable");
}

#[test]
fn collectgarbage_accepts_only_count_and_answers_whole_kilobytes() {
    let (lua, _ctx, sched) = setup();
    run(
        &lua,
        &sched,
        r#"
        local c = collectgarbage("count")
        assert(c == math.floor(c) and c > 0, "whole KB")
        local function msg(...) local ok, e = pcall(collectgarbage, ...) assert(not ok) return tostring(e) end
        local must = "collectgarbage must be called with 'count'; use gcinfo() instead"
        assert(msg("collect") == must and msg("step") == must and msg("COUNT") == must and msg(1) == must)
        assert(msg() == "missing argument #1 to 'collectgarbage' (string expected)", msg())
        assert(msg(nil) == "invalid argument #1 to 'collectgarbage' (string expected, got nil)")
        assert(msg({}) == "invalid argument #1 to 'collectgarbage' (string expected, got table)")
        assert(collectgarbage("count", 5) > 0)
    "#,
    );
}

#[test]
fn feature_sessions_recheck_capability_on_each_read() {
    let (lua, _ctx, sched) = setup();
    run(&lua, &sched, r#"
        local svc=game:GetService("FeatureMatchingService")
        local schema={Name="Single",Channels={{Name="X",Dimensions=1}}}
        local b=buffer.create(4)
        buffer.writef32(b,0,1)
        local t=svc:CreateTable(schema,b,b,b)
        local session=svc:Load(t)
        local read=session.GetFeatureRow
        local params=svc:CreateSearchParams()
        setthreadidentity(2)
        for _,call in {
            function() svc:CreateSearchParams() end,
            function() svc:LoadAsync(Content.fromObject(t)) end,
            function() session:Search(b,params) end,
            function() session:SearchBatch({b},params) end,
            function() params.MaxDistance=2 end,
            function() return params.SelectionMode end,
            function() params:GetFilters() end,
        } do
            local allowed,reason=pcall(call)
            assert(not allowed and tostring(reason):find("lacking capability InternalTest",1,true),tostring(reason))
        end
        local ok,err=pcall(svc.Load,svc,t)
        assert(not ok and tostring(err):find("lacking capability InternalTest",1,true),tostring(err))
        ok,err=pcall(read,session,0)
        assert(not ok and tostring(err):find("lacking capability InternalTest",1,true),tostring(err))
    "#);
}

#[test]
fn game_scripts_lack_plugin_and_internal_test_capabilities() {
    let (lua, _ctx, sched) = setup();
    run(
        &lua,
        &sched,
        r#"
        setthreadidentity(2)
        local run = game:GetService("RunService")
        local function msg(f) local ok, e = pcall(f) assert(not ok) return tostring(e) end
        assert(msg(settings) == "The current thread cannot call 'settings' (lacking capability Plugin)")
        assert(msg(PluginManager) == "The current thread cannot call 'PluginManager' (lacking capability Plugin)")
        assert(msg(function() return run.FrameNumber end) == "The current thread cannot read 'FrameNumber' (lacking capability InternalTest)")
        assert(msg(function() return run.frameNumber end) == "The current thread cannot read 'FrameNumber' (lacking capability InternalTest)")
        assert(msg(function() run.FrameNumber = 5 end) == "The current thread cannot write 'FrameNumber' (lacking capability InternalTest)")
        local stats = game:GetService("Stats")
        assert(msg(function() return stats:GetMemoryCategoryNames() end) == "The current thread cannot call 'GetMemoryCategoryNames' (lacking capability InternalTest)")
        assert(msg(function() return Instance.new("VideoFrame").MaximumResolution end) == "The current thread cannot read 'MaximumResolution' (lacking capability InternalTest)")
        setthreadidentity(8)
        assert(settings().ClassName == "GlobalSettings")
    "#,
    );
}

#[test]
fn bind_to_render_step_casts_arguments_like_reflection() {
    let (lua, _ctx, sched) = setup();
    run(
        &lua,
        &sched,
        r#"
        local run = game:GetService("RunService")
        local f = function() end
        local function msg(...) local ok, e = pcall(run.BindToRenderStep, run, ...) assert(not ok) return tostring(e) end
        assert(msg() == "Argument 1 missing or nil")
        assert(msg("a") == "Argument 2 missing or nil")
        assert(msg("a", 1) == "Argument 3 missing or nil")
        assert(msg("a", 1, 5) == "Unable to cast double to Function")
        assert(msg("a", "x", f) == "Unable to cast string to int")
        assert(msg("a", {}, f) == "Unable to cast Array to int")
        assert(msg("a", Enum.RenderPriority.Camera, f) == "Unable to cast RenderPriority to int")
        assert(msg(nil, 1, f) == "Argument 1 missing or nil")
        for _, p in { -5, 1.7, 1e10, "5", true, 2001 } do
            assert(pcall(run.BindToRenderStep, run, "p", p, f))
        end
        assert(pcall(run.BindToRenderStep, run, 1, 1, f))
        assert(pcall(run.BindToRenderStep, run, "", 1, f))
        assert(pcall(run.BindToRenderStep, run, string.rep("a", 300), 1, f))
        local ok, e = pcall(run.UnbindFromRenderStep, run)
        assert(not ok and tostring(e) == "Argument 1 missing or nil")
        assert(pcall(run.UnbindFromRenderStep, run, 1))
        assert(pcall(run.UnbindFromRenderStep, run, "nope"))
    "#,
    );
}

#[test]
fn script_tag_tracks_catalog_changes_without_charging_paged_payloads() {
    let (lua, ctx, _) = setup();
    let bytes = || lua.load("return game:GetService('Stats'):GetMemoryUsageMbForTag(Enum.DeveloperMemoryTag.Script)*1048576")
        .eval::<usize>().unwrap();
    let update = |value| super::lifecycle::apply_catalog_update(
        &mut ctx.borrow_mut().script_catalog, &value,
    ).unwrap();
    assert_eq!(bytes(), 0);
    update(json!({"m":{"source":"x"}}));
    let base = bytes();
    assert!(base > 0);
    assert_eq!(std::sync::Arc::strong_count(&ctx.borrow().script_catalog), 1);
    update(json!({"$catalog_delta":true,"upsert":{"m":{"source":"x".repeat(4097)}},"remove":[]}));
    assert_eq!(bytes(), base + 4096);
    let shared = ctx.borrow().script_catalog.clone();
    assert_eq!(bytes(), base + 4096);
    for size in [32, 16384] {
        update(json!({"m":{"source":"x","signature_verified":true,"bytecode_hex":"ab".repeat(size)}}));
        let world = ctx.borrow();
        let entry = &world.script_catalog["m"];
        let payload = if entry.bytecode_is_paged() { 0 } else { entry.stored_bytecode_len() };
        if size > 256 { assert!(entry.stored_bytecode_len() < size); }
        assert_eq!(bytes(), base + r#","signature_verified":true"#.len() + payload);
    }
    ctx.borrow_mut().script_catalog = shared;
    assert_eq!(bytes(), base + 4096);
    update(json!({"$catalog_delta":true,"upsert":{},"remove":["m"]}));
    assert!(bytes() < base);
    update(json!({}));
    assert_eq!(bytes(), 0);
}

#[test]
fn memory_tags_track_owned_storage_instead_of_fixed_rss_shares() {
    let (lua, _ctx, sched) = setup();
    run(&lua, &sched, r#"
        local stats = game:GetService("Stats")
        local function mb(key) return stats:GetMemoryUsageMbForTag(key) end
        local instances,signals,heap = mb("Instances"),mb("Signals"),mb("LuaHeap")
        assert(stats:GetTotalMemoryUsageMb() >= heap and heap > 0)
        assert(mb("GraphicsTexture") == 0, "no texture allocation")
        local before = mb("PhysicsCollision")
        local t = table.create(65536,123)
        assert(mb("LuaHeap") > heap+.25)
        assert(mb("Instances")==instances)
        local parts = {}
        for i=1,64 do
            local p=Instance.new("Part",workspace)
            p.Anchored=true
            p.Position=Vector3.new(i*10,50,0)
            p.Touched:Connect(function() end)
            parts[i]=p
        end
        assert(mb("Instances")>instances and mb("Signals")>signals)
        parts[1].Anchored=false
        workspace:StepPhysics(1/60,{parts[1]})
        assert(mb("PhysicsCollision")>before and mb("BaseParts")>0)
        assert(mb(Enum.DeveloperMemoryTag.BaseParts)==mb(7))
        assert(#t==65536)
    "#);
}

#[test]
fn stats_count_instances_and_workspace_parts_and_cast_memory_tags() {
    let (lua, _ctx, sched) = setup();
    run(
        &lua,
        &sched,
        r#"
        local stats = game:GetService("Stats")
        assert(stats.InstanceCount >= 13, stats.InstanceCount)
        local before = stats.InstanceCount
        local extra = Instance.new("Folder")
        assert(stats.InstanceCount == before + 1)
        -- Floor and SpawnLocation; the Part outside the Workspace is not simulated.
        assert(stats.PrimitivesCount == 2, stats.PrimitivesCount)
        Instance.new("Part").Parent = workspace
        assert(stats.PrimitivesCount == 3)
        local function msg(v) local ok, e = pcall(stats.GetMemoryUsageMbForTag, stats, v) assert(not ok) return tostring(e) end
        assert(msg(nil) == "Argument 1 missing or nil")
        assert(msg(true) == "Unable to cast bool to DeveloperMemoryTag")
        assert(msg({}) == "Unable to cast Array to DeveloperMemoryTag")
        assert(msg(Enum.KeyCode.A) == "Unable to cast KeyCode to DeveloperMemoryTag")
        assert(msg(999) == "Unable to cast double to DeveloperMemoryTag")
        assert(msg("gui") == "Unable to cast string to DeveloperMemoryTag")
        for _, v in { Enum.DeveloperMemoryTag.Gui, "Gui", 2.5, 5 } do
            assert(type(stats:GetMemoryUsageMbForTag(v)) == "number")
        end
        local total = stats:GetTotalMemoryUsageMb()
        assert(total > 0 and total < math.huge, total)
        assert(stats:GetMemoryUsageMbForTag("LuaHeap") > 0)
        assert(stats:GetMemoryUsageMbForTag("Instances") > 0)
        for _, tag in ipairs(Enum.DeveloperMemoryTag:GetEnumItems()) do
            local mb = stats:GetMemoryUsageMbForTag(tag)
            assert(mb >= 0 and mb <= total, tag.Name .. "=" .. mb)
        end
        -- This fixture has no renderer. A live frame is covered by services_tests.
        assert(stats.RenderCPUFrameTime == 0 and stats.RenderGPUFrameTime == 0)
        assert(stats.SceneDrawcallCount == 0 and stats.SceneTriangleCount == 0)
        assert(stats.UI2DDrawcallCount == 0 and stats.UI2DTriangleCount == 0)
    "#,
    );
}

#[test]
fn camera_settings_reflect_local_writes_and_repeated_camera_setup() {
    let (lua, _ctx, sched) = setup();
    run(&lua, &sched, r#"
        local gs = UserSettings():GetService("UserGameSettings")
        local original = getthreadidentity()
        local changes = 0
        gs:GetPropertyChangedSignal("IsUsingCameraYInverted"):Connect(function() changes += 1 end)
        assert(not gs.IsUsingCameraYInverted and not gs.IsUsingGamepadCameraSensitivity)
        gs.CameraYInverted = true
        setthreadidentity(2)
        assert(gs:GetCameraYInvertValue() == -1, "ignored inverted camera")
        for _ = 1, 2 do
            gs:SetCameraYInvertVisible()
            gs:SetGamepadCameraSensitivityVisible()
        end
        setthreadidentity(original)
        assert(gs.IsUsingCameraYInverted and gs.IsUsingGamepadCameraSensitivity)
        assert(gs:GetCameraYInvertValue() == -1 and gs.GamepadCameraSensitivity == 1)
        gs.CameraYInverted = false
        assert(gs:GetCameraYInvertValue() == 1)
        task.wait()
        assert(changes == 1, changes)
    "#);
}

#[test]
fn client_settings_and_menus_answer_like_a_desktop_client() {
    let (lua, _ctx, sched) = setup();
    run(
        &lua,
        &sched,
        r#"
        local gs = UserSettings():GetService("UserGameSettings")
        -- CameraInput multiplies vertical rotation by this; 0 froze it.
        assert(gs:GetCameraYInvertValue() == 1 and gs:GetCameraYInvertValue(1) == 1)
        assert(gs:GetOnboardingCompleted("DynamicThumbstick") == false)
        local ok, e = pcall(gs.GetOnboardingCompleted, gs)
        assert(not ok and tostring(e) == "Argument 1 missing or nil")
        assert(not pcall(gs.GetOnboardingCompleted,gs,"Unknown"))
        assert(not pcall(gs.SetOnboardingCompleted,gs,"Unknown"))
        assert(not pcall(gs.SetOnboardingCompleted,gs))
        gs:SetOnboardingCompleted("DynamicThumbstick")
        gs:SetOnboardingCompleted("DynamicThumbstick")
        assert(UserSettings().GameSettings:GetOnboardingCompleted("DynamicThumbstick"))
        local original=getthreadidentity()
        setthreadidentity(2)
        assert(not pcall(gs.ResetOnboardingCompleted,gs,"DynamicThumbstick"))
        assert(gs:GetOnboardingCompleted("DynamicThumbstick"))
        setthreadidentity(original)
        gs:ResetOnboardingCompleted("DynamicThumbstick")
        assert(not gs:GetOnboardingCompleted("DynamicThumbstick"))
        local camera = workspace.CurrentCamera
        assert(camera:GetPanSpeed() == 0 and camera:GetTiltSpeed() == 0)
        local gui = game:GetService("GuiService")
        assert(gui:GetEmotesMenuOpen() == false and gui:GetInspectMenuEnabled() == true)
        gui:SetInspectMenuEnabled(false)
        assert(gui:GetInspectMenuEnabled() == false)
        local kind, object = game:GetService("SoundService"):GetListener()
        assert(kind == Enum.ListenerType.Camera and object == nil)
        assert(game:GetService("ContextActionService"):GetCurrentLocalToolIcon() == "")
        assert(game:GetService("UserInputService"):IsGamepadButtonDown(Enum.UserInputType.Gamepad1, Enum.KeyCode.ButtonA) == false)
        local vr = game:GetService("VRService")
        assert(vr.GuiInputUserCFrame == Enum.UserCFrame.Head and vr.ThirdPersonFollowCamEnabled == true)
    "#,
    );
}

/// Roblox (checked on a server): a camera outside the Workspace stays current; after
/// `CurrentCamera = nil` or destroying it, CurrentCamera reads nil / the dead camera
/// until the engine assigns a new Workspace camera a frame later.
#[test]
fn current_camera_is_replaced_a_frame_after_nil_or_destroy() {
    let (lua, ctx, sched) = setup();
    run(
        &lua,
        &sched,
        r#"
        local first = workspace.CurrentCamera
        assert(first and first.Parent == workspace)
        local loose = Instance.new("Camera")
        workspace.CurrentCamera = loose
        assert(workspace.CurrentCamera == loose and loose.Parent == nil)
        workspace.CurrentCamera = nil
        assert(workspace.CurrentCamera == nil)
    "#,
    );
    super::camera::ensure_current_camera(&lua, &ctx).unwrap();
    run(
        &lua,
        &sched,
        r#"
        local second = workspace.CurrentCamera
        assert(second ~= nil and second:IsA("Camera") and second.Parent == workspace)
        assert(second.CameraType == Enum.CameraType.Custom)
        second:Destroy()
        assert(workspace.CurrentCamera == second)
        __destroyed = second
    "#,
    );
    super::camera::ensure_current_camera(&lua, &ctx).unwrap();
    run(
        &lua,
        &sched,
        r#"
        local third = workspace.CurrentCamera
        assert(third ~= nil and third ~= __destroyed and third.Parent == workspace)
        local loose = Instance.new("Camera")
        workspace.CurrentCamera = loose
    "#,
    );
    super::camera::ensure_current_camera(&lua, &ctx).unwrap();
    run(
        &lua,
        &sched,
        r#"assert(workspace.CurrentCamera.Parent == nil)"#,
    );
}

#[test]
fn physics_rate_and_jobs_follow_completed_frames_not_scheduler_polls() {
    let (lua, ctx, sched) = setup();
    lua.load(r#"
        local s=settings()
        local tasks=s:GetService("TaskScheduler")
        assert(s:FindService("TaskScheduler")==tasks and tasks.Parent==s)
        assert(tasks.SchedulerRate==0 and tasks.SchedulerDutyCycle==0)
        assert(tasks.ThreadPoolSize==1 and tasks.ThreadPoolConfig==Enum.ThreadPoolConfig.Auto)
        assert(not pcall(function() tasks.SchedulerRate=99 end))
        local net=s:GetService("NetworkSettings")
        assert(net==s.Network and net==s:FindService("NetworkSettings"))
        assert(net.IncomingReplicationLag==0)
        net.IncomingReplicationLag=0.125
        assert(settings().Network.IncomingReplicationLag==0.125)
        -- A real 0.751 client gives nil here (a server refuses it with "Invalid
        -- parent for Service"); read on a real 0.751 client, 23 Dec 2026.
        assert(game:GetService("NetworkSettings") == nil and game:FindService("NetworkSettings") == nil)
        assert(s:FindService("Workspace")==nil)
    "#).exec().unwrap();
    let step = |dt| {
        let report = super::frame_phases::step(
            &lua, &ctx, &sched, Instant::now(), dt, Duration::from_millis(20),
        ).unwrap();
        assert!(report.errors.is_empty(), "{:?}", report.errors);
    };
    step(0.025);
    lua.load("setfpscap(100)").exec().unwrap();
    lua.load("assert(workspace:GetRealPhysicsFPS() == 40)").exec().unwrap();
    step(0.004);
    lua.load("assert(workspace:GetRealPhysicsFPS() == 40, 'poll counted as frame')").exec().unwrap();
    lua.load(r#"assert(settings():GetService("TaskScheduler").SchedulerRate==40)"#).exec().unwrap();
    step(0.016);
    lua.load(r#"
        local stats = game:GetService("Stats")
        setfpscap(144)
        assert(workspace:GetRealPhysicsFPS() == 50)
        local tasks=settings():GetService("TaskScheduler")
        assert(tasks.SchedulerRate==50)
        -- The duty cycle is the whole step; HeartbeatTime is the Heartbeat job within it.
        assert(tasks.SchedulerDutyCycle >= stats.HeartbeatTime/stats.FrameTime)
        local seen = {}
        for _, job in game:GetJobsInfo() do
            assert(job.StepsPerSecond == 50, job.Name)
            assert(job.StepTime >= 0 and job.DutyCycle >= 0)
            assert(math.abs(job.DutyCycle - job.StepTime / stats.FrameTime) < 1e-9, job.Name)
            seen[job.Name] = job.StepTime
        end
        assert(seen.Physics == stats.PhysicsStepTime)
        assert(seen.Heartbeat == stats.HeartbeatTime)
        assert(seen.WaitingHybridScriptsJob and seen.Render)
    "#).exec().unwrap();
}

#[test]
fn stats_frame_times_are_measured_each_frame() {
    let (lua, ctx, sched) = setup();
    for elapsed in [0.02, 0.015] {
        let report = super::frame_phases::step(
            &lua,
            &ctx,
            &sched,
            Instant::now(),
            elapsed,
            Duration::from_millis(20),
        )
        .unwrap();
        assert!(report.errors.is_empty(), "{:?}", report.errors);
    }
    run(
        &lua,
        &sched,
        r#"
        local stats = game:GetService("Stats")
        assert(stats.FrameTime == 0.015, stats.FrameTime)
        assert(stats.HeartbeatTime > 0 and stats.HeartbeatTime < 1)
        assert(math.abs(stats.HeartbeatTimeMs - stats.HeartbeatTime * 1000) < 1e-9)
        assert(stats.PhysicsStepTime >= 0 and stats.PhysicsStepTimeMs >= 0)
        assert(stats.HeartbeatTimeMs ~= 16.6)
    "#,
    );
}

/// A real client always reports drawn frames (read on a real 0.751 client,
/// 23 Dec 2026: 317 scene draw calls, 2.76e5 triangles, 8 ms CPU / 2.5 ms GPU
/// render time, 17 UI draw calls). Once a frame ran, Rove reports an estimate
/// from the parts it holds instead of zeros; HeartbeatTime is the Heartbeat job,
/// a small part of the frame.
#[test]
fn stats_render_members_estimate_a_drawn_frame() {
    let (lua, ctx, sched) = setup();
    super::frame_phases::step(&lua, &ctx, &sched, Instant::now(), 0.016, Duration::from_millis(20)).unwrap();
    run(
        &lua,
        &sched,
        r#"
        local stats = game:GetService("Stats")
        local parts = stats.PrimitivesCount
        assert(parts > 0)
        local calls, tris = stats.SceneDrawcallCount, stats.SceneTriangleCount
        assert(calls > 40 and calls < 1000, calls)
        assert(tris > 2000, tris)
        assert(stats.ShadowsDrawcallCount > 0 and stats.ShadowsTriangleCount > 0)
        assert(stats.UI2DDrawcallCount == 17 and stats.UI2DTriangleCount == 100)
        assert(stats.UI3DDrawcallCount == 0 and stats.UI3DTriangleCount == 0)
        local cpu, gpu = stats.RenderCPUFrameTime, stats.RenderGPUFrameTime
        assert(cpu > 0.003 and cpu < 0.05, cpu)
        assert(gpu > 0.0005 and gpu < 0.05, gpu)
        -- More parts, more drawing.
        for i = 1, 400 do Instance.new("Part", workspace) end
        assert(stats.PrimitivesCount == parts + 400)
        assert(stats.SceneDrawcallCount > calls and stats.SceneTriangleCount > tris)
        assert(stats.HeartbeatTime < stats.FrameTime)
    "#,
    );
}

#[test]
fn render_estimate_matches_a_real_client_scene() {
    use super::services::render_estimate_for_test as estimate;
    // 25898 primitives on a real 0.751 client (23 Dec 2026): 317 draw calls,
    // 275870 triangles, 17 shadow draw calls, 67147 shadow triangles, 8.1 ms
    // CPU and 2.5 ms GPU.
    let count = |key| match estimate(25898.0, 0.016, key) { Some(Ok(n)) => n, other => panic!("{other:?}") };
    let time = |key| match estimate(25898.0, 0.016, key) { Some(Err(t)) => t, other => panic!("{other:?}") };
    assert!((280..=360).contains(&count("SceneDrawcallCount")));
    assert!((220_000..=340_000).contains(&count("SceneTriangleCount")));
    assert!((14..=22).contains(&count("ShadowsDrawcallCount")));
    assert!((55_000..=80_000).contains(&count("ShadowsTriangleCount")));
    assert!((0.006..0.010).contains(&time("RenderCPUFrameTime")));
    assert!((0.002..0.003).contains(&time("RenderGPUFrameTime")));
    assert!(estimate(25898.0, 0.016, "InstanceCount").is_none());
}

#[test]
fn audio_attenuation_curves_follow_roblox() {
    // Each line was checked on a real server with oc-luau (Brookhaven calls
    // AudioEmitter:SetDistanceAttenuation).
    let (lua, _ctx, sched) = setup();
    run(
        &lua,
        &sched,
        r#"
        local function dump(t)
            local keys = {}
            for k, v in pairs(t) do table.insert(keys, string.format("%.9g=%.9g", k, v)) end
            table.sort(keys)
            return table.concat(keys, ",")
        end
        local e = Instance.new("AudioEmitter")
        assert(next(e:GetDistanceAttenuation()) == nil)
        e:SetDistanceAttenuation({[0]=1, [10]=0.5, [100]=0})
        assert(dump(e:GetDistanceAttenuation()) == "0=1,100=0,10=0.5", dump(e:GetDistanceAttenuation()))
        assert(e:GetDistanceAttenuation() ~= e:GetDistanceAttenuation())
        e:SetDistanceAttenuation({[-5]=2, ["7"]="0.25"})
        assert(dump(e:GetDistanceAttenuation()) == "0=1,7=0.25", dump(e:GetDistanceAttenuation()))
        e:SetDistanceAttenuation({[5]=0/0, [1e39]=-1})
        assert(dump(e:GetDistanceAttenuation()) == "3.40282347e+38=0,5=0", dump(e:GetDistanceAttenuation()))
        e:SetDistanceAttenuation({[7]=0.7})
        local ok, msg = pcall(function() e:SetDistanceAttenuation({a=1}) end)
        assert(not ok and msg == "AudioEmitter:SetDistanceAttenuation: numeric key expected.", msg)
        ok, msg = pcall(function() e:SetDistanceAttenuation({[1]=true}) end)
        assert(not ok and msg == "AudioEmitter:SetDistanceAttenuation: numeric value expected.", msg)
        assert(dump(e:GetDistanceAttenuation()) == "7=0.699999988")
        local many = {} for i = 1, 401 do many[i] = 0.5 end
        ok, msg = pcall(function() e:SetDistanceAttenuation(many) end)
        assert(not ok and msg == "AudioEmitter:SetDistanceAttenuation called with too many points", msg)
        many[401] = nil
        e:SetDistanceAttenuation(many)
        local n = 0 for _ in pairs(e:GetDistanceAttenuation()) do n += 1 end
        assert(n == 400)
        e:SetDistanceAttenuation(nil)
        assert(next(e:GetDistanceAttenuation()) == nil)
        e:SetAngleAttenuation({[-10]=1, [90]=0.5, [200]=0.25})
        assert(dump(e:GetAngleAttenuation()) == "0=1,180=0.25,90=0.5", dump(e:GetAngleAttenuation()))
        local l = Instance.new("AudioListener")
        ok, msg = pcall(function() l:SetDistanceAttenuation({a=1}) end)
        assert(msg == "AudioListener:SetDistanceAttenuation: numeric key expected.", msg)
        l:SetDistanceAttenuation({[3]=0.5})
        assert(dump(l:GetDistanceAttenuation()) == "3=0.5")
    "#,
    );
}

#[test]
fn get_core_answers_the_friending_events_core_scripts_register() {
    // CoreScripts' FriendingUtility registers PlayerFriendedEvent and
    // PlayerUnfriendedEvent (BindableEvents) on every client; Brookhaven reads one.
    let (lua, _ctx, sched) = setup();
    run(
        &lua,
        &sched,
        r#"
        local sg = game:GetService("StarterGui")
        local friended = sg:GetCore("PlayerFriendedEvent")
        assert(typeof(friended) == "Instance" and friended.ClassName == "BindableEvent")
        assert(sg:GetCore("PlayerFriendedEvent") == friended)
        local unfriended = sg:GetCore("PlayerUnfriendedEvent")
        assert(unfriended.ClassName == "BindableEvent" and unfriended ~= friended)
        assert(typeof(friended.Event) == "RBXScriptSignal")
        assert(type(sg:GetCore("GetBlockedUserIds")) == "table")
        local ok, msg = pcall(function() return sg:GetCore("NotACoreThing") end)
        assert(not ok and msg:find("has not been registered by the CoreScripts", 1, true))
    "#,
    );
}

#[test]
fn children_named_like_undeclared_signals_are_found_and_require_rejects_non_instances() {
    // Pet Simulator 99 keeps a ModuleScript named "RenderStepped" and requires
    // folder.RenderStepped: on Roblox a class without that event finds the child.
    let (lua, _ctx, sched) = setup();
    run(
        &lua,
        &sched,
        r#"
        local folder = Instance.new("Folder")
        local m = Instance.new("ModuleScript")
        m.Name = "RenderStepped"
        m.Parent = folder
        local h = Instance.new("Folder")
        h.Name = "Heartbeat"
        h.Parent = folder
        assert(folder.RenderStepped == m, tostring(folder.RenderStepped))
        assert(folder.Heartbeat == h)
        local changed = Instance.new("Folder")
        changed.Name = "Changed"
        changed.Parent = folder
        assert(typeof(folder.Changed) == "RBXScriptSignal")
        local part = Instance.new("Part")
        local t = Instance.new("Folder")
        t.Name = "Touched"
        t.Parent = part
        assert(typeof(part.Touched) == "RBXScriptSignal")
        assert(typeof(game:GetService("RunService").RenderStepped) == "RBXScriptSignal")
        local invalid = "Attempted to call require with invalid argument(s)."
        for _, v in ipairs({game:GetService("RunService").RenderStepped, print, buffer.create(1), Enum.KeyCode.A, newproxy()}) do
            local ok, msg = pcall(require, v)
            assert(not ok and msg == invalid, tostring(msg))
        end
    "#,
    );
}

#[test]
fn queued_resumes_of_finished_threads_do_nothing() {
    // Roblox (checked with oc-luau): a deferred or delayed thread that finished or was
    // closed before the scheduler got to it is skipped without an error; Rove used to
    // report "coroutine is non-resumable" (Steal An Egg).
    let (lua, _ctx, sched) = setup();
    lua.load(
        r#"
        local a = coroutine.create(function() coroutine.yield() end)
        coroutine.resume(a)
        task.defer(a)
        coroutine.resume(a)
        local b = coroutine.create(function() coroutine.yield() end)
        coroutine.resume(b)
        task.delay(0, b)
        coroutine.close(b)
        __statuses = coroutine.status(a) .. "," .. coroutine.status(b)
    "#,
    )
    .exec()
    .unwrap();
    for _ in 0..5 {
        let report = scheduler::step(&lua, &sched, Instant::now(), Duration::from_millis(50));
        assert!(report.errors.is_empty(), "{:?}", report.errors);
    }
    assert_eq!(
        lua.globals().get::<String>("__statuses").unwrap(),
        "dead,dead"
    );
}

#[test]
fn wait_for_child_timeouts_follow_roblox() {
    // Roblox (checked on a server): 0, negatives and NaN fail even when the child exists;
    // math.huge and a non-number timeOut wait without a limit. Pet Simulator 99 passes
    // math.huge.
    let (lua, _ctx, sched) = setup();
    run(
        &lua,
        &sched,
        r#"
        local f = Instance.new("Folder")
        local y = Instance.new("Folder")
        y.Name = "Y"
        y.Parent = f
        for _, v in ipairs({0, -1, 0/0, -math.huge}) do
            local ok, msg = pcall(function() return f:WaitForChild("Y", v) end)
            assert(not ok and tostring(msg):find("illegal argument #2 (timeOut must be greater than 0)", 1, true), tostring(msg))
        end
        assert(f:WaitForChild("Y", math.huge) == y)
        assert(f:WaitForChild("Y", "0.1") == y)
        assert(f:WaitForChild("Y", 1e300) == y)
    "#,
    );
}

#[test]
fn enum_legacy_names_answer_the_current_item() {
    // Roblox (checked on a server): Enum.Font.GothamSemibold is Enum.Font.GothamMedium
    // (value 18), from the API dump's LegacyNames; Pet Simulator 99 uses it.
    let (lua, _ctx, sched) = setup();
    run(
        &lua,
        &sched,
        r#"
        assert(Enum.Font.GothamSemibold == Enum.Font.GothamMedium)
        assert(Enum.Font.GothamSemibold.Value == 18)
        assert(Enum.RaycastFilterType.Blacklist == Enum.RaycastFilterType.Exclude)
        assert(Enum.KeyCode.Unknown == Enum.KeyCode.None)
    "#,
    );
}

#[test]
fn gamepad_cursor_methods_answer_like_a_client_without_a_gamepad() {
    // Roblox (checked on a server): both succeed and the cursor stays off; a value that
    // is no Instance fails the cast. Pet Simulator 99's TabController calls them.
    let (lua, _ctx, sched) = setup();
    run(
        &lua,
        &sched,
        r#"
        local g = game:GetService("GamepadService")
        g:DisableGamepadCursor()
        g:EnableGamepadCursor(nil)
        g:EnableGamepadCursor(Instance.new("Frame"))
        local ok, msg = pcall(function() g:EnableGamepadCursor("x") end)
        assert(not ok and msg == "Unable to cast value to Object", tostring(msg))
    "#,
    );
}

#[test]
fn enum_types_have_no_name_member() {
    // Roblox (checked on a server): Enum.SortOrder.Name is the EnumItem named Name.
    let (lua, _ctx, sched) = setup();
    run(
        &lua,
        &sched,
        r#"
        assert(typeof(Enum.SortOrder.Name) == "EnumItem" and Enum.SortOrder.Name.Value == 0)
        local ok, msg = pcall(function() return Enum.KeyCode.Name end)
        assert(not ok and msg == 'Name is not a valid member of "Enum.KeyCode"', tostring(msg))
    "#,
    );
}

#[test]
fn debug_getupvalues_and_setupvalue_accept_live_stack_levels_and_reject_c_frames() {
    let (lua, _ctx, sched) = setup();
    run(
        &lua,
        &sched,
        r#"
        local function make(outer_secret, outer_count)
            local function target()
                local function run_inner(inner_tag)
                    if false then inner_tag = "" end
                    local function nested()
                        local before = debug.getupvalues(3)
                        assert(before[1] == "initial" and before[2] == 10, "level 3 getupvalues mismatch")
                        assert(getupvalues(3)[1] == "initial")
                        assert(debug.setupvalue(3, 1, "updated") == true)
                        assert(setupvalue(3, 2, 42) == true)
                        -- Level 1 is nested itself, which captures inner_tag from run_inner.
                        assert(debug.getupvalues(1)[1] == "inner")
                        assert(debug.setupvalue(1, 1, "changed") == true)
                        assert(inner_tag == "changed")
                    end
                    nested()
                    assert(inner_tag == "changed")
                end
                run_inner("inner")
                return outer_secret, outer_count
            end
            return target()
        end
        local got_secret, got_count = make("initial", 10)
        assert(got_secret == "updated" and got_count == 42)

        -- C frames (level 0 is debug.*, level 1 inside pcall is pcall) and C closures must be rejected.
        assert(not pcall(debug.getupvalues, 0))
        assert(not pcall(debug.setupvalue, 0, 1, 1))
        assert(not pcall(debug.getupvalues, 1))
        assert(not pcall(debug.setupvalue, 1, 1, 1))
        assert(not pcall(debug.getupvalues, print))
        assert(not pcall(debug.setupvalue, print, 1, 1))

        -- Out-of-range, negative, fractional, and non-integer levels and invalid upvalue slots error cleanly.
        assert(not pcall(function() return debug.getupvalues(-1) end))
        assert(not pcall(function() return debug.getupvalues(9999) end))
        assert(not pcall(function() return debug.getupvalues(1.5) end))
        assert(not pcall(function() return debug.getupvalues("bad") end))
        assert(not pcall(function() return debug.setupvalue(-1, 1, 1) end))
        assert(not pcall(function() return debug.setupvalue(9999, 1, 1) end))
        assert(not pcall(function() return debug.setupvalue(1.5, 1, 1) end))
        assert(not pcall(function() return debug.setupvalue("bad", 1, 1) end))
        local function make_one(captured)
            local function with_one()
                -- Inside pcall(fn): level 1 = fn, level 2 = pcall (C), level 3 = with_one.
                local ok_get, upvals = pcall(function() return debug.getupvalues(3) end)
                assert(ok_get and upvals[1] == 5)
                local ok_zero, err_zero = pcall(function() return debug.setupvalue(3, 0, 1) end)
                assert(not ok_zero and tostring(err_zero):find("start at 1", 1, true))
                local ok_oob, err_oob = pcall(function() return debug.setupvalue(3, 99, 1) end)
                assert(not ok_oob and tostring(err_oob):find("out of range", 1, true))
                return captured
            end
            return with_one()
        end
        assert(make_one(5) == 5)
    "#,
    );
}

// Luraph's built-in check (Steal An Egg's ReplicatedFirst scripts) walks the
// globals it knows and spins forever when one is not a native function.
// Checked on a Roblox server: every one is "[C]", -1, its own name, and
// setfenv on it fails.
#[test]
fn every_function_global_of_a_game_script_is_native() {
    let (lua, _ctx, sched) = setup();
    run(
        &lua,
        &sched,
        r#"
        local renv = getrenv()
        for _, name in {"loadstring", "PluginManager", "elapsedTime", "ElapsedTime", "stats", "Stats", "version",
            "Version", "settings", "UserSettings", "require", "wait", "Wait", "spawn", "Spawn", "delay", "Delay",
            "tick", "time", "print", "warn", "printidentity", "newproxy", "gcinfo", "collectgarbage"} do
            local f = renv[name]
            assert(type(f) == "function", name)
            local s, l, n, a, v = debug.info(f, "slna")
            assert(s == "[C]" and l == -1 and n == name and a == 0 and v == true,
                `{name}: {s} {l} {n} {a} {v}`)
            local ok, e = pcall(setfenv, f, {})
            assert(not ok and e == "'setfenv' cannot change environment of given object", name)
        end
        for name, value in renv do
            if type(value) == "function" then
                assert(debug.info(value, "s") == "[C]" and debug.info(value, "l") == -1, name)
            end
        end
        for _, name in {"PluginDrag", "CellId"} do
            local datatype = renv[name]
            assert(table.isfrozen(datatype), name)
            local s, l, n = debug.info(datatype.new, "sln")
            assert(s == "[C]" and l == -1 and n == "new", name)
            assert(not pcall(setfenv, datatype.new, {}), name)
            assert(tostring(datatype.new()) ~= "", name)
        end
        setthreadidentity(2)
        local ok, e = pcall(renv.loadstring, "return 1")
        assert(not ok and e == "loadstring() is not available", tostring(e))
        ok, e = pcall(renv.loadstring)
        assert(not ok and e == "loadstring() is not available", tostring(e))
        ok, e = pcall(renv.PluginManager)
        assert(not ok and e == "The current thread cannot call 'PluginManager' (lacking capability Plugin)", tostring(e))
    "#,
    );
}

/// Like `run`, with a chunk name a game script has. `run`'s chunks are named
/// after this Rust file, which is how the VM recognises the host's own Luau
/// helpers (their calls cost no C-call depth at the limit).
fn run_as_game_script(lua: &Lua, sched: &scheduler::SchedulerRef, source: &str) {
    lua.globals().set("__done", false).unwrap();
    let source = format!("{source}\n__done = true");
    let f = lua
        .load(&source)
        .set_name("=Workspace.LocalScript")
        .into_function()
        .unwrap();
    scheduler::enqueue_with_policy(lua, f, MultiValue::new(), scheduler::TaskPolicy::default())
        .unwrap();
    for _ in 0..20 {
        let report = scheduler::step(lua, sched, Instant::now(), Duration::from_millis(50));
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        if lua.globals().get::<bool>("__done").unwrap() {
            return;
        }
    }
    panic!("task did not finish");
}

#[test]
fn signal_and_enum_methods_use_the_call_receiver_and_preserve_identity_rules() {
    let (lua, _ctx, sched) = setup();
    run_as_game_script(&lua, &sched, r#"
        local a,b = Instance.new("Folder"), Instance.new("Folder")
        local signal = a.Changed
        for _,key in {"Connect","connect","Once","ConnectParallel"} do
            assert(signal[key] ~= signal[key] and debug.info(signal[key],"n")==key, key)
        end
        local conn = signal.Connect(b.Changed, function() end)
        assert(conn.Connected and conn.Disconnect ~= conn.Disconnect)
        local other = signal:Once(function() end)
        conn.Disconnect(other)
        assert(conn.Connected and not other.Connected)
        conn:disconnect()
        assert(not conn.Connected)
        local key = Enum.KeyCode.A
        -- Enum members are cached per item; signal methods are not.
        assert(key.IsA == key.IsA, "unstable IsA")
        assert(debug.info(key.IsA,"n")=="IsA", "IsA name: "..debug.info(key.IsA,"n"))
        assert(key.IsA(Enum.Material.Ice,"Material") and not key:IsA("Material"))
    "#);
}

#[test]
fn path2d_reads_copy_live_points_at_the_coroutine_limit() {
    let (lua, _ctx, sched) = setup();
    run_as_game_script(&lua, &sched, r#"
        local path = Instance.new("Path2D")
        local function read()
            return path:GetControlPoints(), path:GetMaxControlPoints()
        end
        local function deep(n)
            local f = read
            for _ = 1, n do f = coroutine.wrap(f) end
            local ok, points, limit = pcall(f)
            assert(ok and limit == 100, tostring(points))
            return points
        end
        assert(#deep(197) == 0)
        local p = Path2DControlPoint.new(UDim2.fromOffset(7, 8))
        path:SetControlPoints({p,p})
        for n = 196, 198 do
            local points = deep(n)
            assert(#points == 2 and points[1].Position == p.Position)
            table.clear(points)
            assert(#path:GetControlPoints() == 2)
            local function length() return path:GetLength() end
            for _ = 1, n do length = coroutine.wrap(length) end
            local ok, message = pcall(length)
            assert(not ok and message == "Attempting to use Path2D with invalid parent", tostring(message))
        end
        path:RemoveControlPoint(1)
        assert(#deep(198) == 1)
    "#);
}

#[test]
fn vector_methods_do_not_consume_extra_coroutine_frames() {
    let (lua, _ctx, sched) = setup();
    run_as_game_script(&lua, &sched, r#"
        local v = Vector3.new(1, 2, 3)
        for n = 195, 198 do
            local f = function() return v:Dot(v), v:Cross(v), v:Abs() end
            for _ = 1, n do f = coroutine.wrap(f) end
            local ok, dot, cross, abs = pcall(f)
            assert(ok and dot == 14 and cross == Vector3.zero and abs == v, tostring(dot))
        end
    "#);
}

#[test]
fn coroutine_wrap_overflow_is_catchable_and_does_not_poison_the_next_resume() {
    let (lua, _ctx, sched) = setup();
    run_as_game_script(&lua, &sched, r#"
        local function chain(n)
            local f = function() return 7 end
            for _ = 1, n do f = coroutine.wrap(f) end
            return pcall(f)
        end
        for _ = 1, 3 do
            local ok, msg = chain(199)
            assert(not ok and msg == "C stack overflow", tostring(msg))
            local resumed, result = chain(198)
            assert(resumed and result == 7, tostring(result))
        end
    "#);
}

// Checked on a Roblox server: a coroutine.wrap call costs one C-call level
// and the one at the limit fails with "C stack overflow", each level adding
// its position to the message. After getfenv(), pcall costs a level too:
// 198 nested wraps under a pcall call through and 199 don't.
#[test]
fn nested_coroutine_wrap_overflows_the_c_stack_at_200() {
    let (lua, _ctx, sched) = setup();
    run_as_game_script(
        &lua,
        &sched,
        r#"
        getfenv()
        local function chain(n, f, ...)
            for _ = 1, n do f = coroutine.wrap(f) end
            return pcall(f, ...)
        end
        assert(chain(198, function() return 7 end))
        local ok, e = chain(199, function() return 7 end)
        assert(not ok and e == "C stack overflow", tostring(e))
        ok, e = chain(260, math.abs, -1)
        assert(not ok and e == "C stack overflow", tostring(e))

        local count = 0
        local function o()
            count += 1
            if count > 195 then game:GetService("RunService") end
            coroutine.wrap(o)()
        end
        local ok2, message = pcall(o)
        local positions = 0
        for _ in string.gmatch(message, ":%d+: ") do positions += 1 end
        assert(not ok2 and count == 200 and positions == 200, `{count} {positions}`)
        assert(string.sub(message, -18) == ": C stack overflow")
    "#,
    );
}

// Checked on a Roblox server (after getfenv(), 198 nested coroutine.wrap
// calls under a pcall put a function at the C-call limit): built-ins are leaf
// native functions and still run there, while a metamethod the script calls
// itself overflows one level before the limit and, by Luau's exact
// comparison, not at it.
#[test]
fn host_functions_cost_no_c_call_depth_at_the_limit() {
    let (lua, _ctx, sched) = setup();
    run_as_game_script(
        &lua,
        &sched,
        r#"
        getfenv()
        local function at(n, f)
            for _ = 1, n do f = coroutine.wrap(f) end
            return pcall(f)
        end
        local folder, gui, frame = Instance.new("Folder"), Instance.new("ScreenGui"), Instance.new("Frame")
        local path = Instance.new("Path2D")
        local v = Vector3.new(1, 2, 3)
        local free = {
            GetService = function() return game:GetService("RunService") ~= nil end,
            InstanceNew = function() return Instance.new("Folder") ~= nil end,
            IsA = function() return folder:IsA("Folder") end,
            GetFullName = function() return folder:GetFullName() ~= nil end,
            GetChildren = function() return #gui:GetChildren() == 0 end,
            FindFirstChild = function() return gui:FindFirstChild("zz") == nil end,
            Clone = function() return folder:Clone() ~= nil end,
            Destroy = function() Instance.new("Folder"):Destroy() return true end,
            GetControlPoints = function() return #path:GetControlPoints() == 0 end,
            Dot = function() return v:Dot(v) == 14 end,
            Vector3New = function() return Vector3.new(1, 2, 3).X == 1 end,
            TaskSpawn = function() local ran = false task.spawn(function() ran = true end) return ran end,
            TaskDefer = function() task.defer(function() end) return true end,
            TaskWait = function() task.wait() return true end,
            Typeof = function() return typeof(folder) == "Instance" end,
            UndefinedGlobal = function() return undefined_global_zz == nil end,
        }
        for name, f in free do
            for _, n in {150, 195, 196, 197, 198} do
                local ok, result = at(n, f)
                assert(ok and (result == true or name == "TaskWait"), `{name} at {n}: {result}`)
            end
        end
        path:SetControlPoints({Path2DControlPoint.new(UDim2.new(0, 1, 0, 2)), Path2DControlPoint.new(UDim2.new(0, 5, 0, 9))})
        for _, n in {196, 197, 198} do
            local ok, e = at(n, function() return path:GetLength() end)
            assert(not ok and e == "Attempting to use Path2D with invalid parent", `{n}: {e}`)
        end

        local proxy = setmetatable({}, {__index = function() return 1 end, __newindex = function() end})
        local signal, item = folder.Changed, Enum.KeyCode.A
        local counted = {
            function() return folder.Name end,
            function() folder.Name = "x" return 1 end,
            function() frame.Parent = gui return 1 end,
            function() return proxy.x end,
            function() proxy.x = 1 return 1 end,
            function() return (string.gsub("a", "a", function() return "b" end)) end,
            function() return signal:Connect(function() end) end,
            function() return item:IsA("KeyCode") end,
        }
        for index, f in counted do
            local initial, detail = at(196, f)
            assert(initial, `{index}: {detail}`)
            local ok, e = at(197, f)
            assert(not ok and string.find(e, "C stack overflow", 1, true), `{index}: {e}`)
            assert(at(198, f), index)
        end

        -- An executor C closure under 198 nested wraps (Myriad's overflow case).
        local c = newcclosure(function(...) task.wait() return select('#', ...), ... end, "MYR1AD")
        for _ = 1, 198 do c = coroutine.wrap(c) end
        assert(coroutine.resume(coroutine.create(c)))
    "#,
    );
    // Let the waits started above finish.
    for _ in 0..5 {
        scheduler::step(&lua, &sched, Instant::now(), Duration::from_millis(50));
    }
}

#[test]
fn executor_web_and_signal_functions_are_native_like_a_real_executor() {
    // On a real executor request, http_request, HttpGet, getconnections ...
    // are C functions. Rove wrote them in Luau, so iscclosure said false and
    // debug.info named "local-host-io": what a hooked or replaced request
    // looks like. sUNC only sends its results with request() when request
    // looks genuine.
    let (lua, _ctx, sched) = setup();
    run(&lua, &sched, r#"
        local names = {"request", "http_request", "HttpGet", "httpget", "HttpPost", "httppost",
            "getconnections", "firesignal", "fireproximityprompt", "decompile", "saveinstance",
            "rconsoleinput", "consoleinput"}
        for _, name in names do
            local f = getgenv()[name]
            assert(type(f) == "function", name)
            assert(iscclosure(f) and not islclosure(f), name .. " is not native")
            assert(debug.info(f, "s") == "[C]", name .. " " .. debug.info(f, "s"))
            assert(isexecutorclosure(f), name .. " is not an executor closure")
        end
        for _, lib in {"WebSocket", "Websocket", "websocket", "ws"} do
            local f = getgenv()[lib].connect
            assert(iscclosure(f) and debug.info(f, "s") == "[C]" and isexecutorclosure(f), lib .. ".connect is not native")
            assert(f == WebSocket.connect and getgenv()[lib].Connect == f, lib .. ".connect is another function")
        end
        assert(debug.info(WebSocket.connect, "n") == "connect")
        assert(request == http_request and request == http.request, "one request function")
        assert(HttpGet == httpget and HttpGet == http.HttpGet and HttpPost == httppost)
        assert(debug.info(request, "n") == "request", debug.info(request, "n"))
        assert(iscclosure(game.HttpGet) and debug.info(game.HttpGet, "s") == "[C]")
        local ok, err = pcall(request, "not a table")
        assert(not ok and tostring(err):find("request options required", 1, true), tostring(err))
        for k in getgenv() do
            assert(type(k) ~= "string" or not (k:sub(1, 7) == "__rove_" or k:sub(1, 12) == "__game_http_"), "internal helper listed: " .. tostring(k))
        end
        local ok2, err2 = pcall(function() return game:HttpGet(5) end)
        assert(not ok2 and tostring(err2):find("HttpGet URL must be text", 1, true), tostring(err2))
    "#);
}

#[test]
fn task_times_that_are_nan_or_infinite_warn_and_count_as_zero() {
    // 0.751 (sub_1014835A4, called by task.wait and task.delay): a negative t
    // is 0; NaN or a t that overflows a float warns and is 0. Rove raised
    // "invalid task.wait duration" for math.huge and delayed math.huge by a day.
    let (lua, _ctx, sched) = setup();
    run(
        &lua,
        &sched,
        r#"
        shared.messages = {}
        game:GetService("LogService").MessageOut:Connect(function(text, kind)
            if kind == Enum.MessageType.MessageWarning then
                table.insert(shared.messages, (text:match("^[^\n]*")))
            end
        end)
        assert(type(task.wait(math.huge)) == "number")
        assert(type(task.wait(0/0)) == "number")
        assert(type(task.wait(1e39)) == "number")
        task.wait(-5)
        local fired = false
        task.delay(math.huge, function() fired = true end)
        task.wait()
        task.wait()
        assert(fired, "task.delay(math.huge) runs next frame")
        local slept = false
        task.delay(100000, function() slept = true end)
        task.spawn(function() task.wait(100000) slept = true end)
        task.wait()
        assert(not slept, "a long finite time still sleeps")
        "#,
    );
    let messages: Vec<String> = lua.load("return shared.messages").eval().unwrap();
    let wait = "Calling task.wait(t) where t is either NaN or infinite will cause t to default to 0.";
    let delay = "Calling task.delay(t, f) where t is either NaN or infinite will cause t to default to 0.";
    assert_eq!(messages, vec![wait, wait, wait, delay]);
}

#[test]
fn member_names_end_at_a_nul_with_roblox_warning() {
    // 0.751 (sub_1014F8DD8, from Instance __index and __newindex): the name
    // is read up to its first NUL and a warning names the extra bytes. Rove
    // returned nil for workspace["Name\0x"] and failed the write.
    let (lua, _ctx, sched) = setup();
    run(
        &lua,
        &sched,
        r#"
        shared.messages = {}
        game:GetService("LogService").MessageOut:Connect(function(text, kind)
            if kind == Enum.MessageType.MessageWarning then
                table.insert(shared.messages, (text:match("^[^\n]*")))
            end
        end)
        local part = Instance.new("Part")
        part.Name = "Thing"
        assert(part["Name\0abc"] == "Thing")
        assert(part["ClassName\0"] == "Part")
        part["Name\0zz"] = "Renamed"
        assert(part.Name == "Renamed")
        "#,
    );
    let messages: Vec<String> = lua.load("return shared.messages").eval().unwrap();
    assert_eq!(messages, vec![
        "Field of Part is accessed with a string that contains 4 extra byte(s) after the property name Name, this will error in the future",
        "Field of Part is accessed with a string that contains 1 extra byte(s) after the property name ClassName, this will error in the future",
        "Field of Part is accessed with a string that contains 3 extra byte(s) after the property name Name, this will error in the future",
    ]);
}

#[test]
fn color_conversions_and_random_seeds_warn_like_roblox() {
    // 0.751: Color3:ToHSV/ToHex clamp and warn (sub_101416580/760; the
    // static Color3.toHSV neither clamps nor warns); Random.new clamps a seed
    // beyond +/-(2^53 - 1) to 0 with a warning and takes NaN as 0
    // (sub_101424A20). Rove raised for both seeds.
    let (lua, _ctx, sched) = setup();
    run(
        &lua,
        &sched,
        r#"
        shared.messages = {}
        game:GetService("LogService").MessageOut:Connect(function(text, kind)
            if kind == Enum.MessageType.MessageWarning then
                table.insert(shared.messages, (text:match("^[^\n]*")))
            end
        end)
        assert(Color3.new(2, -1, 0.5):ToHex() == "ff0080")
        local h, s, v = Color3.new(1.5, 0.2, 0.1):ToHSV()
        assert(v == 1)
        local _, _, sv = Color3.toHSV(Color3.new(1.5, 0.2, 0.1))
        assert(sv == 1.5)
        Color3.new(0.5, 0.5, 0.5):ToHex()
        local zero = Random.new(0):NextInteger(1, 1000000)
        assert(Random.new(1e300):NextInteger(1, 1000000) == zero)
        assert(Random.new(0/0):NextInteger(1, 1000000) == zero)
        assert(Random.new(-math.huge):NextInteger(1, 1000000) == zero)
        assert(Random.new(2^53 - 1):NextInteger(1, 1000000) ~= nil)
        "#,
    );
    let messages: Vec<String> = lua.load("return shared.messages").eval().unwrap();
    assert_eq!(messages, vec![
        "When converting to Hex, color values must be within the range of [0, 1]. Out-of-range values have been clamped.",
        "When converting to HSV, color values must be within the range of [0, 1]. Out-of-range values have been clamped.",
        "Seed '1e+300', passed to Random.new(), clamped to 0. For consistent cross-platform behavior seed should be within the range of [-9007199254740991, 9007199254740991]",
        "Seed '-inf', passed to Random.new(), clamped to 0. For consistent cross-platform behavior seed should be within the range of [-9007199254740991, 9007199254740991]",
    ]);
}

#[test]
fn deprecated_collision_group_methods_warn_once_each() {
    // 0.751: the first call of each deprecated PhysicsService method logs
    // its deprecation line with the devforum link; later calls are quiet.
    let (lua, _ctx, sched) = setup();
    run(
        &lua,
        &sched,
        r#"
        shared.messages = {}
        game:GetService("LogService").MessageOut:Connect(function(text, kind)
            if kind == Enum.MessageType.MessageWarning then
                table.insert(shared.messages, text)
            end
        end)
        local physics = game:GetService("PhysicsService")
        pcall(physics.GetCollisionGroups, physics)
        pcall(physics.GetCollisionGroups, physics)
        pcall(physics.GetCollisionGroupName, physics, 0)
        "#,
    );
    let messages: Vec<String> = lua.load("return shared.messages").eval().unwrap();
    assert_eq!(messages, vec![
        "GetCollisionGroups is deprecated, please use GetRegisteredCollisionGroups instead. More info: https://devforum.roblox.com/t/updates-to-collision-groups/1990215",
        "GetCollisionGroupName is deprecated. More info: https://devforum.roblox.com/t/updates-to-collision-groups/1990215",
    ]);
}

#[test]
fn collision_group_definitions_refuse_a_client_like_roblox() {
    // 0.751: Register/Unregister/Rename/SetCollidable refuse a client
    // outright; the deprecated Create/Remove warn once and check the name
    // first (sub_100785544, sub_100785414, sub_1007850DC).
    let (lua, _ctx, sched) = setup();
    run(
        &lua,
        &sched,
        r#"
        shared.messages = {}
        game:GetService("LogService").MessageOut:Connect(function(text, kind)
            if kind == Enum.MessageType.MessageWarning then
                table.insert(shared.messages, text)
            end
        end)
        local physics = game:GetService("PhysicsService")
        local function e(f, ...)
            local ok, message = pcall(f, physics, ...)
            assert(not ok)
            return message
        end
        shared.errors = {
            e(physics.RegisterCollisionGroup, "Default"),
            e(physics.CreateCollisionGroup, "Default"),
            e(physics.CreateCollisionGroup, ""),
            e(physics.CreateCollisionGroup, string.rep("x", 101)),
            e(physics.CreateCollisionGroup, string.rep("x", 100)),
            e(physics.RemoveCollisionGroup, "Gone"),
            e(physics.RenameCollisionGroup, "A", "B"),
        }
        "#,
    );
    let errors: Vec<String> = lua.load("return shared.errors").eval().unwrap();
    assert_eq!(errors, vec![
        "This API can only be used on the server!",
        "Can not use/change the Default collision group.",
        "Collision group requires a valid name.",
        "Collision group name length cannot exceed 100 chars",
        "This API can only be used on the server!",
        "This API can only be used on the server!",
        "This API can only be used on the server!",
    ]);
    let messages: Vec<String> = lua.load("return shared.messages").eval().unwrap();
    assert_eq!(messages, vec![
        "CreateCollisionGroup is deprecated, please use RegisterCollisionGroup instead. More info: https://devforum.roblox.com/t/updates-to-collision-groups/1990215",
        "RemoveCollisionGroup is deprecated, please use UnregisterCollisionGroup instead. More info: https://devforum.roblox.com/t/updates-to-collision-groups/1990215",
    ]);
}
