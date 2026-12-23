//! What a fresh, unparented Instance.new object reads, against a real client
//! (read on a real 0.751 client, 23 Dec 2026, executor at identity 8; the
//! lines are tests/fixtures/real-client/instance-new-defaults-0751.list, in
//! the dump's encoding).
use super::world::{World, WorldRef};
use mlua::Lua;
use serde_json::json;
use std::{cell::RefCell, rc::Rc};

fn fixture() -> WorldRef {
    let snapshot = json!({"version":1,"sequence":3,"services":{"Workspace":"ws"},"nodes":[
        {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{},"server_owned":true},
        {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{},"server_owned":true}
    ]});
    Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()))
}

fn vm(world: &WorldRef) -> Lua {
    vm_with_scheduler(world).0
}

fn vm_with_scheduler(world: &WorldRef) -> (Lua, Rc<RefCell<super::scheduler::Scheduler>>) {
    let lua = Lua::new();
    let sched = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
    super::scheduler::install(&lua, &sched).unwrap();
    super::install_bindings(&lua, world).unwrap();
    (lua, sched)
}

/// Run `source` as a scheduled script thread (so it has a security
/// identity) and return its global REPORT.
fn run_script(lua: &Lua, sched: &Rc<RefCell<super::scheduler::Scheduler>>, source: &str) -> String {
    let scenario = lua.load(source).into_function().unwrap();
    super::scheduler::enqueue(lua, scenario, mlua::MultiValue::new()).unwrap();
    for _ in 0..3 {
        let step = super::scheduler::step(lua, sched, std::time::Instant::now(), std::time::Duration::from_millis(60));
        assert!(step.errors.is_empty(), "{:?}", step.errors);
    }
    lua.globals().get("REPORT").expect("the script finished")
}

/// The dump's own formatter (nd-real.luau fmt()).
const FMT: &str = r##"
    local function r(n) return string.format("%.4g", n) end
    function fmt(v)
        local t = typeof(v)
        if t == "number" then if v ~= v then return "nan" end return string.format("%.5g", v)
        elseif t == "Instance" then return "I:" .. v.ClassName .. ":" .. v.Name
        elseif t == "string" then return "s:" .. (#v > 40 and (v:sub(1, 40) .. "~" .. #v) or v)
        elseif t == "Vector3" then return "V3(" .. r(v.X) .. "," .. r(v.Y) .. "," .. r(v.Z) .. ")"
        elseif t == "Vector2" then return "V2(" .. r(v.X) .. "," .. r(v.Y) .. ")"
        elseif t == "Color3" then return string.format("C3(%d,%d,%d)", v.R * 255 + .5, v.G * 255 + .5, v.B * 255 + .5)
        elseif t == "UDim2" then return "U2(" .. r(v.X.Scale) .. "," .. v.X.Offset .. "," .. r(v.Y.Scale) .. "," .. v.Y.Offset .. ")"
        else return t .. ":" .. tostring(v):sub(1, 70) end
    end
"##;

#[test]
fn fresh_instances_read_their_members_like_a_real_client() {
    let world = fixture();
    let (lua, sched) = vm_with_scheduler(&world);
    let expected = include_str!("../../../tests/fixtures/real-client/instance-new-defaults-0751.list");
    lua.globals().set("EXPECTED", expected).unwrap();
    lua.load(FMT).exec().unwrap();
    let report = run_script(
        &lua,
        &sched,
        r##"
        setthreadidentity(8)
        local bad, made = {}, {}
        for line in EXPECTED:gmatch("[^\n]+") do
            if line:sub(1, 1) ~= "#" then
                local class, prop, want = line:match("^([%w_]+)%.([%w_]+)=(.*)$")
                assert(class, "bad fixture line " .. line)
                -- One fresh instance per class, as the dump made.
                local inst = made[class]
                if inst == nil then
                    local ok, v = pcall(Instance.new, class)
                    inst = ok and v or false
                    made[class] = inst
                end
                if not inst then
                    table.insert(bad, line .. "  ROVE=NOTNEW")
                else
                    local ok, v = pcall(function() return inst[prop] end)
                    local got = ok and fmt(v) or "ERR"
                    if got ~= want then table.insert(bad, line .. "  ROVE=" .. got) end
                end
            end
        end
        local checked = 0
        for line in EXPECTED:gmatch("[^\n]+") do if line:sub(1, 1) ~= "#" then checked += 1 end end
        assert(checked >= 45, "fixture lines " .. checked)
        REPORT = table.concat(bad, "\n")
    "##,
    );
    assert!(report.is_empty(), "differs from a real 0.751 client:\n{report}");
}

// A real client's DiagonalFieldOfView is 2*atan(tan(V/2)^2 + tan(H/2)^2) (no
// square root): 88.877 for a 1x1 viewport and 123.27 for a 1000x600 one at
// FieldOfView 70, whose MaxAxisFieldOfView reads 98.814 (read on a real 0.751
// client, 23 Dec 2026).
#[test]
fn diagonal_field_of_view_follows_the_real_client_formula() {
    let tangent = (70f64.to_radians() / 2.).tan();
    let diagonal = |aspect: f64| ((tangent * aspect.hypot(1.)).powi(2)).atan().to_degrees() * 2.;
    assert_eq!(format!("{:.3}", diagonal(1.)), "88.877");
    assert!((diagonal(1000. / 600.) - 123.27).abs() < 0.005);
    let world = fixture();
    let lua = vm(&world);
    let got: f64 = lua
        .load("local c = Instance.new('Camera') return c.DiagonalFieldOfView")
        .eval()
        .unwrap();
    assert!((got - diagonal(1.)).abs() < 1e-3, "{got}");
}

// A fresh TextLabel reads LocalizedText "" while Text and ContentText read
// "Label" (read on a real 0.751 client, 23 Dec 2026); a label whose Text was
// written (received labels on the same client, AutoLocalize on or off) reads
// its Text. Parenting alone writes nothing.
#[test]
fn script_made_text_objects_leave_localized_text_empty_until_text_is_written() {
    let world = fixture();
    let lua = vm(&world);
    lua.load(FMT).exec().unwrap();
    let got: String = lua
        .load(
            r#"
        local t = Instance.new("TextLabel")
        t.Parent = workspace
        local out = {fmt(t.LocalizedText), fmt(t.Text), fmt(t.ContentText)}
        t.Text = "Hi"
        table.insert(out, fmt(t.LocalizedText))
        t.Parent = nil
        table.insert(out, fmt(t.LocalizedText))
        return table.concat(out, "|")
    "#,
        )
        .eval()
        .unwrap();
    assert_eq!(got, "s:|s:Label|s:Label|s:Hi|s:Hi");
}

// A game script (identity 2) still cannot make the classes the dump made at
// identity 8 that need a capability: Player needs WritePlayer, Noise and
// RTAnimationTracker RobloxScript, PluginAction Plugin (the 745 constructor
// table's create_capability).
#[test]
fn capability_classes_stay_refused_to_game_scripts() {
    let world = fixture();
    let (lua, sched) = vm_with_scheduler(&world);
    let report = run_script(
        &lua,
        &sched,
        r#"
        setthreadidentity(2)
        local bad = {}
        for _, class in {"Player", "Noise", "RTAnimationTracker", "PluginAction", "StateMachineDefinition",
            "CustomFaceControls", "RelativeGui"} do
            local ok, err = pcall(Instance.new, class)
            if ok or not tostring(err):find("lacking capability", 1, true) then
                table.insert(bad, class .. " " .. tostring(err))
            end
        end
        REPORT = table.concat(bad, "\n")
    "#,
    );
    assert!(report.is_empty(), "{report}");
}

// The script-made Player's defaults stay off the local player and the
// players a server sends, which keep the session's values and what was sent
// (read on a real 0.751 client, 23 Dec 2026: the local player read its own
// DisplayName, LocaleId en-us, Presence Connected, TeamColor Medium stone
// grey and the place's CameraMaxZoomDistance 30). Received particle emitters
// keep the textures the server sent.
#[test]
fn received_players_and_emitters_keep_their_values() {
    let node = |id: &str, class: &str, parent: &str, properties: serde_json::Value| json!({"id":id,
        "class_name":class,"name":id,"parent":parent,"properties":properties,"server_owned":true,
        "received_creation_complete":true});
    let hex = |s: &str| s.bytes().map(|b| format!("{b:02x}")).collect::<String>();
    let snapshot = json!({"version":1,"sequence":3,"services":{"Workspace":"ws","Players":"players"},
        "local_player":"lp","initial_replication_complete":true,"nodes":[
        {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{},"server_owned":true},
        node("ws", "Workspace", "game", json!({})),
        node("players", "Players", "game", json!({})),
        node("lp", "Player", "players", json!({"DisplayName":"Alex","UserId":7,"CameraMaxZoomDistance":30})),
        node("Muzzle", "ParticleEmitter", "ws", json!({
            "DetailContent":{"$content":{"source_type":1,"uri_hex":hex("rbxassetid://122825750317644")}},
            "WarpContent":{"$content":{"source_type":1,"uri_hex":hex("rbxassetid://109051681185542")}}}))
    ]});
    let world = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    let lua = vm(&world);
    lua.load(FMT).exec().unwrap();
    let got: String = lua
        .load(
            r#"
        local p = game:GetService("Players").LocalPlayer
        local e = workspace.Muzzle
        return table.concat({fmt(p.DisplayName), fmt(p.LocaleId), fmt(p.Presence), fmt(p.TeamColor),
            fmt(p.CameraMaxZoomDistance), fmt(e.DetailContent), fmt(e.WarpContent)}, "|")
    "#,
        )
        .eval()
        .unwrap();
    assert_eq!(
        got,
        "s:Alex|s:en-us|EnumItem:Enum.PlayerPresence.Connected|BrickColor:Medium stone grey|30\
         |Content:Content{SourceType=Uri, Uri=rbxassetid://122825750317644}\
         |Content:Content{SourceType=Uri, Uri=rbxassetid://109051681185542}"
    );
}
