//! How values print and how a few client-side calls fail, against a real
//! client (read on a real 0.751 client, 23 Dec 2026: macOS on an Apple M4,
//! joined to a live game, an executor at identity 8; one pcall per probe).
use super::world::{World, WorldRef};
use mlua::Lua;
use serde_json::json;
use std::{cell::RefCell, rc::Rc};

fn fixture() -> WorldRef {
    let snapshot = json!({"version":1,"sequence":3,"local_player":"lp",
        "services":{"Workspace":"ws","Players":"players","HttpService":"http","ContextActionService":"cas"},
        "nodes":[
        {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{},"server_owned":true},
        {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{},"server_owned":true},
        {"id":"players","class_name":"Players","name":"Players","parent":"game","properties":{},"server_owned":true},
        {"id":"lp","class_name":"Player","name":"Tester","parent":"players","properties":{"UserId":1},"server_owned":true},
        {"id":"http","class_name":"HttpService","name":"HttpService","parent":"game","properties":{},"server_owned":true},
        {"id":"cas","class_name":"ContextActionService","name":"ContextActionService","parent":"game","properties":{},"server_owned":true}
    ]});
    Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()))
}

/// Runs the probes as a scheduled script thread at identity 8 (as the real
/// probe ran) and returns "key=OK:<tostring>" / "key=E:<message>" lines.
fn probe(world: &WorldRef, body: &str) -> String {
    let lua = Lua::new();
    let sched = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
    super::scheduler::install(&lua, &sched).unwrap();
    super::install_bindings(&lua, world).unwrap();
    let source = format!(
        r#"
        setthreadidentity(8)
        local out = {{}}
        local function e(k, f)
            local ok, v = pcall(f)
            table.insert(out, k .. "=" .. (ok and ("OK:" .. tostring(v)) or ("E:" .. tostring(v))))
        end
        {body}
        REPORT = table.concat(out, "\n")
        "#
    );
    let f = lua.load(&source).into_function().unwrap();
    super::scheduler::enqueue(&lua, f, mlua::MultiValue::new()).unwrap();
    for _ in 0..3 {
        let step = super::scheduler::step(&lua, &sched, std::time::Instant::now(), std::time::Duration::from_millis(60));
        assert!(step.errors.is_empty(), "{:?}", step.errors);
    }
    lua.globals().get("REPORT").expect("the probe finished")
}

fn lines(report: &str) -> Vec<(&str, &str)> {
    report.lines().filter_map(|l| l.split_once('=')).collect()
}

/// The real client's Vector3 is the native Luau vector: each component is the
/// float widened to a double and printed like tostring(number), so -0 stays
/// "-0" and NaN is "nan". Datatypes that already matched keep their formats.
#[test]
fn vectors_and_datatypes_print_like_a_real_client() {
    let world = fixture();
    let report = probe(
        &world,
        r#"
        e("tostring_v3", function() return tostring(Vector3.new(1 / 3, 2, 3)) end)
        e("unm_v3", function() return tostring(-Vector3.new(1, 0, 0)) end)
        e("v3_div0", function() return tostring(Vector3.new(1, 0, 0) / 0) end)
        e("v3_interp", function() return `{Vector3.new(0.1, 0, 0)}` end)
        e("v3_format", function() return string.format("%*", Vector3.new(0.5, -0, 0 / 0)) end)
        e("tostring_cf", function() return tostring(CFrame.new(1, 2, 3)) end)
        e("tostring_c3", function() return tostring(Color3.new(1 / 3, 0, 1)) end)
        e("tostring_udim2", function() return tostring(UDim2.new(0.5, 1, 0, 2)) end)
        e("tostring_ray", function() return tostring(Ray.new(Vector3.new(), Vector3.new(0, 1, 0))) end)
        e("tostring_nr", function() return tostring(NumberRange.new(1, 2)) end)
        e("tostring_ns", function() return tostring(NumberSequence.new(1)) end)
        e("tostring_rect", function() return tostring(Rect.new(1, 2, 3, 4)) end)
        e("tostring_pp", function() return tostring(PhysicalProperties.new(1, 0.3, 0.5)) end)
        "#,
    );
    let want = [
        ("tostring_v3", "OK:0.3333333432674408, 2, 3"),
        ("unm_v3", "OK:-1, -0, -0"),
        ("v3_div0", "OK:inf, nan, nan"),
        ("v3_interp", "OK:0.10000000149011612, 0, 0"),
        ("v3_format", "OK:0.5, -0, nan"),
        ("tostring_cf", "OK:1, 2, 3, 1, 0, 0, 0, 1, 0, 0, 0, 1"),
        ("tostring_c3", "OK:0.333333, 0, 1"),
        ("tostring_udim2", "OK:{0.5, 1}, {0, 2}"),
        ("tostring_ray", "OK:{0, 0, 0}, {0, 1, 0}"),
        ("tostring_nr", "OK:1 2 "),
        ("tostring_ns", "OK:0 1 0 1 1 0 "),
        ("tostring_rect", "OK:1, 2, 3, 4"),
        ("tostring_pp", "OK:1, 0.300000012, 0.5, 1, 1, 1"),
    ];
    assert_eq!(lines(&report), want.to_vec(), "{report}");
}

/// The real client is arm64 macOS: 0/0 is a positive default NaN there, and
/// neither Luau's number printer nor Apple's printf ever writes a NaN's sign,
/// so no number text a script can make reads "-nan".
#[test]
fn nan_never_prints_a_sign_like_an_arm64_mac_client() {
    let world = fixture();
    let report = probe(
        &world,
        r#"
        local nan = 0 / 0
        e("tostring", function() return tostring(nan) .. "/" .. tostring(-nan) end)
        e("format_f", function() return string.format("%f %g %e %.3f", nan, -nan, nan, -nan) end)
        e("format_s", function() return string.format("%s %*", nan, -nan) end)
        e("cframe", function() return tostring(CFrame.new(nan, -nan, 1)) end)
        e("vector2", function() return tostring(Vector2.new(nan, 1)) end)
        "#,
    );
    let want = [
        ("tostring", "OK:nan/nan"),
        ("format_f", "OK:nan nan nan nan"),
        ("format_s", "OK:nan nan"),
        ("cframe", "OK:nan, nan, 1, 1, 0, 0, 0, 1, 0, 0, 0, 1"),
        ("vector2", "OK:NAN, 1"),
    ];
    assert_eq!(lines(&report), want.to_vec(), "{report}");
}

/// The inverse translation is the negated R^T p, so an identity CFrame's
/// inverse has a -0 position (and prints it).
#[test]
fn cframe_inverse_negates_the_rotated_position_like_a_real_client() {
    let world = fixture();
    let report = probe(
        &world,
        r#"
        e("cf_inverse_bad", function() return CFrame.new():Inverse(5) end)
        e("cf_to_object", function() return CFrame.new():ToObjectSpace() end)
        e("cf_inverse_pos", function() return CFrame.new(1, 2, 3):Inverse() end)
        e("cf_roundtrip", function() local c = CFrame.new(1, 2, 3) * CFrame.Angles(0.3, 0.2, 0.1) return (c * c:Inverse()):FuzzyEq(CFrame.identity) end)
        "#,
    );
    let want = [
        ("cf_inverse_bad", "OK:-0, -0, -0, 1, 0, 0, 0, 1, 0, 0, 0, 1"),
        ("cf_to_object", "OK:-0, -0, -0, 1, 0, 0, 0, 1, 0, 0, 0, 1"),
        ("cf_inverse_pos", "OK:-1, -2, -3, 1, 0, 0, 0, 1, 0, 0, 0, 1"),
        ("cf_roundtrip", "OK:true"),
    ];
    assert_eq!(lines(&report), want.to_vec(), "{report}");
}

/// A table key is written as "<Table> (" .. tostring(key) .. ")".
#[test]
fn json_encode_names_table_keys_like_a_real_client() {
    let world = fixture();
    let report = probe(
        &world,
        r#"
        local http = game:GetService("HttpService")
        local key = {}
        e("json_enc_bad", function() return http:JSONEncode({[key] = 1}) == '{"<Table> (' .. tostring(key) .. ')":1}' end)
        e("json_shape", function() return (http:JSONEncode({[{}] = 1}):match('^{"<Table> %(table: 0x%x+%)":1}$')) ~= nil end)
        e("json_strings", function() return http:JSONEncode({b = 2, a = 1}) end)
        e("json_empty", function() return http:JSONEncode({}) end)
        "#,
    );
    let want = [
        ("json_enc_bad", "OK:true"),
        ("json_shape", "OK:true"),
        ("json_strings", r#"OK:{"a":1,"b":2}"#),
        ("json_empty", "OK:[]"),
    ];
    assert_eq!(lines(&report), want.to_vec(), "{report}");
}

/// Client-side calls whose real errors (or lack of one) Rove got wrong.
#[test]
fn client_calls_fail_like_a_real_client() {
    let world = fixture();
    let report = probe(
        &world,
        r#"
        local part = Instance.new("Part")
        e("require_bad", function() return require(5) end)
        e("remote_fireclient", function() local r = Instance.new("RemoteEvent") r:FireClient(game:GetService("Players").LocalPlayer) end)
        e("animator_bad", function() return Instance.new("Animator"):LoadAnimation(Instance.new("Animation")) end)
        e("animator_unparented", function()
            local a = Instance.new("Animation") a.AnimationId = "rbxassetid://5"
            return Instance.new("Animator"):LoadAnimation(a)
        end)
        e("cas_bind_bad", function() return game:GetService("ContextActionService"):BindAction(5) end)
        e("pluginmanager", function() return PluginManager() end)
        e("getdebugid", function() return (part:GetDebugId():match("^0_%d+$")) ~= nil end)
        e("getdebugid_stable", function() return part:GetDebugId() == part:GetDebugId() end)
        e("getdebugid_distinct", function() return part:GetDebugId() ~= Instance.new("Part"):GetDebugId() end)
        "#,
    );
    let want = [
        ("require_bad", "E:require(assetId) cannot be called from a client.  assetId = 5"),
        ("remote_fireclient", "OK:nil"),
        ("animator_bad", "E:LoadAnimation requires the asset id to not be empty"),
        ("animator_unparented", "E:LoadAnimation requires the Animator object to be a descendant of the game object"),
        ("cas_bind_bad", "E:Argument 2 missing or nil"),
        ("pluginmanager", "OK:PluginManagerInterface"),
        ("getdebugid", "OK:true"),
        ("getdebugid_stable", "OK:true"),
        ("getdebugid_distinct", "OK:true"),
    ];
    assert_eq!(lines(&report), want.to_vec(), "{report}");
}

/// GetDebugId needs plugin security: a game script (identity 2) is refused.
#[test]
fn get_debug_id_stays_refused_to_game_scripts() {
    let world = fixture();
    let report = probe(
        &world,
        r#"
        setthreadidentity(2)
        e("getdebugid", function() return Instance.new("Part"):GetDebugId() end)
        "#,
    );
    let (_, line) = lines(&report)[0];
    assert!(line.starts_with("E:"), "{report}");
}

/// FireClient from a client sends nothing to the server (the unparented
/// RemoteEvent returns nil), and one in the DataModel keeps the server-only
/// error.
#[test]
fn client_fire_client_sends_nothing() {
    let world = fixture();
    let report = probe(
        &world,
        r#"
        local lp = game:GetService("Players").LocalPlayer
        e("unparented", function() local r = Instance.new("RemoteEvent") r:FireClient(lp) end)
        e("parented", function() local r = Instance.new("RemoteEvent") r.Parent = workspace r:FireClient(lp) end)
        "#,
    );
    assert_eq!(
        lines(&report),
        vec![("unparented", "OK:nil"), ("parented", "E:FireClient can only be called from the server")],
        "{report}"
    );
    let outbound = super::remotes::drain_outbound(&world);
    for key in ["remote_server_events", "remote_server_calls"] {
        let sent = &outbound[key];
        assert!(sent.is_null() || sent.as_array().is_some_and(|a| a.is_empty()), "{key}: {sent}");
    }
}
