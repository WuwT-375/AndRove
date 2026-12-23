//! ContextActionService actions the real client's CoreScripts bind at start.
//! tests/fixtures/real-client/cas-core-actions-0751.txt is GetAllBoundActionInfo
//! at rest, read on a real 0.751 client, 23 Dec 2026 (Work at a Pizza Place,
//! identity 8): name[priorityLevel|stackOrder|inputTypes|createTouchButton].

use super::scheduler;
use super::world::World;
use mlua::Lua;
use serde_json::json;
use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

const EXPECTED: &str = include_str!("../../../tests/fixtures/real-client/cas-core-actions-0751.txt");

/// The probe that produced the fixture line, unchanged.
const PROBE: &str = r#"
    local t = {}
    for name, info in game:GetService("ContextActionService"):GetAllBoundActionInfo() do
        local inputs = {}
        for _, i in info.inputTypes or {} do table.insert(inputs, tostring(i)) end
        table.insert(t, name .. "[" .. tostring(info.priorityLevel) .. "|" .. tostring(info.stackOrder)
            .. "|" .. table.concat(inputs, "+") .. "|" .. tostring(info.createTouchButton) .. "]")
    end
    table.sort(t)
    return table.concat(t, ";")
"#;

fn client() -> (Lua, Rc<RefCell<scheduler::Scheduler>>) {
    let snapshot = json!({
        "version": 1,
        "sequence": 1,
        "local_player": "p",
        "input_capabilities": {"KeyboardEnabled": true, "MouseEnabled": true, "TouchEnabled": false},
        "services": {"Workspace": "ws", "Players": "players", "UserInputService": "uis", "VirtualInputManager": "vim"},
        "nodes": [
            {"id": "game", "class_name": "DataModel", "name": "game", "parent": null, "properties": {}, "server_owned": true},
            {"id": "ws", "class_name": "Workspace", "name": "Workspace", "parent": "game", "properties": {}, "server_owned": true},
            {"id": "players", "class_name": "Players", "name": "Players", "parent": "game", "properties": {}, "server_owned": true},
            {"id": "uis", "class_name": "UserInputService", "name": "UserInputService", "parent": "game", "properties": {}, "server_owned": true},
            {"id": "vim", "class_name": "VirtualInputManager", "name": "VirtualInputManager", "parent": "game", "properties": {}, "server_owned": true},
            {"id": "p", "class_name": "Player", "name": "Tester", "parent": "players", "properties": {"Character": {"$ref": "rig"}}, "server_owned": true},
            {"id": "bag", "class_name": "Backpack", "name": "Backpack", "parent": "p", "properties": {}, "server_owned": true},
            {"id": "rig", "class_name": "Model", "name": "Tester", "parent": "ws", "properties": {}, "server_owned": true},
            {"id": "hum", "class_name": "Humanoid", "name": "Humanoid", "parent": "rig", "properties": {}, "server_owned": true}
        ]
    });
    let world = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    let lua = Lua::new();
    let sched = Rc::new(RefCell::new(scheduler::Scheduler::new()));
    scheduler::install(&lua, &sched).unwrap();
    crate::rust_host::install_bindings(&lua, &world).unwrap();
    (lua, sched)
}

fn run(lua: &Lua, sched: &Rc<RefCell<scheduler::Scheduler>>, source: &str) {
    lua.load(source).exec().unwrap();
    let report = scheduler::step(lua, sched, Instant::now(), Duration::from_millis(100));
    assert!(report.errors.is_empty(), "{:?}", report.errors);
}

#[test]
fn bound_action_info_at_rest_matches_a_real_client() {
    let (lua, _sched) = client();
    let expected = EXPECTED.trim().strip_prefix("cas=OK:").unwrap();
    let got: String = lua.load(PROBE).eval().unwrap();
    assert_eq!(got, expected);
}

#[test]
fn game_binds_stack_above_the_core_actions_and_keep_their_own_shape() {
    let (lua, _sched) = client();
    lua.load(
        r#"
        local cas = game:GetService("ContextActionService")
        local core = cas:GetBoundActionInfo("ToolButton1")
        assert(core.stackOrder == 4 and core.priorityLevel == 2000 and core.createTouchButton == nil)
        cas:BindAction("Sprint", function() end, false, Enum.KeyCode.LeftShift)
        local info = cas:GetBoundActionInfo("Sprint")
        assert(info.stackOrder == 15, info.stackOrder)
        assert(info.createTouchButton == false and info.priorityLevel == 2000)
        cas:BindActionAtPriority("Other", function() end, true, 1000, Enum.KeyCode.E)
        assert(cas:GetBoundActionInfo("Other").stackOrder == 16)
        -- A game's UnbindAction / UnbindAllActions never drop CoreScript binds.
        cas:UnbindAction("ToolButton1")
        cas:UnbindAllActions()
        local n = 0
        for name in cas:GetAllBoundActionInfo() do n += 1 end
        assert(n == 14, n)
        assert(cas:GetBoundActionInfo("ToolButton1").stackOrder == 4)
        assert(next(cas:GetBoundActionInfo("Sprint")) == nil)
        -- The game's own action of a CoreScript name shows over it.
        cas:BindAction("ToolButton1", function() end, false, Enum.KeyCode.F)
        local mine = cas:GetAllBoundActionInfo().ToolButton1
        assert(mine.inputTypes[1] == Enum.KeyCode.F and mine.createTouchButton == false)
        cas:UnbindAction("ToolButton1")
        assert(cas:GetBoundActionInfo("ToolButton1").inputTypes[1] == Enum.KeyCode.One)
        "#,
    )
    .exec()
    .unwrap();
}

#[test]
fn tool_button_hotkeys_equip_and_unequip_hotbar_slots() {
    let (lua, sched) = client();
    run(
        &lua,
        &sched,
        r#"
        local bag = game.Players.LocalPlayer.Backpack
        rig = workspace.Tester
        sword = Instance.new("Tool") sword.Name = "Sword" sword.Parent = bag
        pizza = Instance.new("Tool") pizza.Name = "Pizza" pizza.Parent = bag
        vim = game:GetService("VirtualInputManager")
        function press(key)
            vim:SendKeyEvent(true, key, false, nil)
            vim:SendKeyEvent(false, key, false, nil)
        end
        press(Enum.KeyCode.One)
        "#,
    );
    run(&lua, &sched, r#"assert(sword.Parent == rig and pizza.Parent ~= rig) press(Enum.KeyCode.Two)"#);
    // The held tool keeps slot 1 though it left the Backpack.
    run(&lua, &sched, r#"assert(pizza.Parent == rig and sword.Parent ~= rig) press(Enum.KeyCode.Two)"#);
    run(&lua, &sched, r#"assert(pizza.Parent ~= rig and sword.Parent ~= rig) press(Enum.KeyCode.Three)"#);
    run(&lua, &sched, r#"assert(#rig:GetChildren() == 1) press(Enum.KeyCode.One)"#);
    run(&lua, &sched, r#"assert(sword.Parent == rig)"#);
    // A tool that leaves frees its slot without moving the others, and the
    // next new tool fills that slot.
    run(
        &lua,
        &sched,
        r#"
        rig.Humanoid:UnequipTools()
        sword:Destroy()
        press(Enum.KeyCode.One)
        "#,
    );
    run(&lua, &sched, r#"assert(pizza.Parent ~= rig) press(Enum.KeyCode.Two)"#);
    run(
        &lua,
        &sched,
        r#"
        assert(pizza.Parent == rig)
        rig.Humanoid:UnequipTools()
        axe = Instance.new("Tool") axe.Name = "Axe" axe.Parent = game.Players.LocalPlayer.Backpack
        press(Enum.KeyCode.One)
        "#,
    );
    run(&lua, &sched, r#"assert(axe.Parent == rig and pizza.Parent ~= rig)"#);
}

#[test]
fn game_binds_on_digit_keys_sink_or_pass_the_hotkeys() {
    let (lua, sched) = client();
    run(
        &lua,
        &sched,
        r#"
        local cas = game:GetService("ContextActionService")
        rig = workspace.Tester
        sword = Instance.new("Tool") sword.Parent = game.Players.LocalPlayer.Backpack
        vim = game:GetService("VirtualInputManager")
        function press(key)
            vim:SendKeyEvent(true, key, false, nil)
            vim:SendKeyEvent(false, key, false, nil)
        end
        calls = 0
        -- Returning nothing sinks the input, as on Roblox.
        cas:BindAction("MyOne", function() calls += 1 end, false, Enum.KeyCode.One)
        press(Enum.KeyCode.One)
        "#,
    );
    run(
        &lua,
        &sched,
        r#"
        assert(calls == 2 and sword.Parent ~= rig, calls)
        local cas = game:GetService("ContextActionService")
        cas:BindAction("MyOne", function() calls += 1 return Enum.ContextActionResult.Pass end, false, Enum.KeyCode.One)
        press(Enum.KeyCode.One)
        "#,
    );
    run(
        &lua,
        &sched,
        r#"
        assert(calls == 4 and sword.Parent == rig, calls)
        game:GetService("ContextActionService"):UnbindAction("MyOne")
        rig.Humanoid:UnequipTools()
        game:GetService("StarterGui"):SetCoreGuiEnabled(Enum.CoreGuiType.Backpack, false)
        local all = game:GetService("ContextActionService"):GetAllBoundActionInfo()
        for i = 1, 10 do assert(all["ToolButton" .. i] == nil) end
        assert(all.ConsoleChat and all.EditMode)
        press(Enum.KeyCode.One)
        "#,
    );
    run(
        &lua,
        &sched,
        r#"
        assert(sword.Parent ~= rig)
        game:GetService("StarterGui"):SetCoreGuiEnabled(Enum.CoreGuiType.All, true)
        local info = game:GetService("ContextActionService"):GetBoundActionInfo("ToolButton1")
        assert(info.stackOrder > 14 and info.inputTypes[1] == Enum.KeyCode.One, info.stackOrder)
        press(Enum.KeyCode.One)
        "#,
    );
    run(&lua, &sched, r#"assert(sword.Parent == rig)"#);
}
