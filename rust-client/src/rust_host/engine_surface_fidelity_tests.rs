//! Engine and library surface against a real client (read on a real 0.751
//! client, 23 Dec 2026: macOS on an Apple M4, joined to a live game, an
//! executor at identity 8; one pcall per probe). The real answers are
//! tests/fixtures/real-client/engine-surface-0751.txt.
use super::world::{World, WorldRef};
use mlua::Lua;
use serde_json::json;
use std::{cell::RefCell, rc::Rc};

const REAL: &str = include_str!("../../../tests/fixtures/real-client/engine-surface-0751.txt");

/// The real client's answer for `key` ("OK:..." / "E:..."), or the text after
/// `F|` for the feature-flag line.
fn real(key: &str) -> &'static str {
    REAL.lines()
        .find_map(|line| {
            let rest = line.strip_prefix(key)?;
            if key == "F|" { Some(rest) } else { rest.strip_prefix('=') }
        })
        .unwrap_or_else(|| panic!("fixture has no {key}"))
}

fn fixture() -> WorldRef {
    let snapshot = json!({"version":1,"sequence":3,"local_player":"lp",
        "services":{"Workspace":"ws","Players":"players","HttpService":"http"},
        "nodes":[
        {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{},"server_owned":true},
        {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{},"server_owned":true},
        {"id":"players","class_name":"Players","name":"Players","parent":"game","properties":{},"server_owned":true},
        {"id":"lp","class_name":"Player","name":"Tester","parent":"players","properties":{"UserId":1},"server_owned":true},
        {"id":"http","class_name":"HttpService","name":"HttpService","parent":"game","properties":{},"server_owned":true}
    ]});
    Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()))
}

/// Runs the probes as a scheduled script thread at `identity` and returns
/// "key=OK:<tostring>" / "key=E:<message>" lines.
fn probe_at(identity: u8, body: &str) -> String {
    let world = fixture();
    let lua = Lua::new();
    let sched = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
    super::scheduler::install(&lua, &sched).unwrap();
    super::install_bindings(&lua, &world).unwrap();
    let source = format!(
        r#"
        setthreadidentity({identity})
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

fn probe(body: &str) -> String {
    probe_at(8, body)
}

fn get<'a>(report: &'a str, key: &str) -> &'a str {
    report
        .lines()
        .find_map(|line| line.strip_prefix(key).and_then(|rest| rest.strip_prefix('=')))
        .unwrap_or_else(|| panic!("no {key} in {report}"))
}

/// Strips the chunk prefix ("Rove:68: ", "[string ...]:3: ") from an error.
fn message(answer: &str) -> String {
    match answer.strip_prefix("E:") {
        Some(rest) => {
            let text = rest.rsplit_once(": ").map(|(_, m)| m).unwrap_or(rest);
            format!("E:{text}")
        }
        None => answer.to_owned(),
    }
}

#[test]
fn enum_list_is_the_real_clients() {
    let report = probe(
        r#"
        e("enums", function() local t = {} for _, en in Enum:GetEnums() do table.insert(t, tostring(en)) end return table.concat(t, ",") end)
        e("Enum.count", function() return #Enum:GetEnums() end)
        e("Enum.Material.count", function() return #Enum.Material:GetEnumItems() end)
        e("Enum.KeyCode.count", function() return #Enum.KeyCode:GetEnumItems() end)
        e("Enum.lastnames", function() local t = {} for _, en in Enum:GetEnums() do table.insert(t, tostring(en)) end table.sort(t) return table.concat(t, ","):len() end)
        e("rigtype", function() return Enum.RigType end)
        e("uitheme", function() return Enum.UITheme end)
        "#,
    );
    let mut want: Vec<&str> = real("enums").trim_start_matches("OK:").split(',').collect();
    let mut got: Vec<&str> = get(&report, "enums").trim_start_matches("OK:").split(',').collect();
    want.sort_unstable();
    got.sort_unstable();
    assert_eq!(got, want);
    for key in ["Enum.count", "Enum.Material.count", "Enum.KeyCode.count", "Enum.lastnames"] {
        assert_eq!(get(&report, key), real(key), "{key}");
    }
    // Not in the real client's GetEnums: Enum.<Name> fails like any unknown name.
    assert_eq!(get(&report, "rigtype"), r#"E:RigType is not a valid member of "Enum""#);
    assert_eq!(get(&report, "uitheme"), r#"E:UITheme is not a valid member of "Enum""#);
}

#[test]
fn buffer_library_has_the_vector_functions() {
    let report = probe(
        r#"
        e("buffer.lib", function() local n = 0 for _ in buffer do n += 1 end return n end)
        e("names", function() local t = {} for k in buffer do table.insert(t, k) end table.sort(t) return "buffer:" .. table.concat(t, ",") end)
        e("rw3", function()
            local b = buffer.create(16)
            buffer.writevectorf32x3(b, 4, Vector3.new(1.5, -2, 0.1))
            local v = buffer.readvectorf32x3(b, 4)
            return typeof(v) .. "|" .. tostring(v) .. "|" .. buffer.readf32(b, 4) .. "|" .. buffer.readf32(b, 12)
        end)
        e("rw2", function()
            local b = buffer.create(8)
            buffer.writevectorf32x2(b, 0, vector.create(3, 4, 5))
            return tostring(buffer.readvectorf32x2(b, 0))
        end)
        e("oob_read", function() return buffer.readvectorf32x3(buffer.create(11), 0) end)
        e("oob_write", function() buffer.writevectorf32x2(buffer.create(8), 1, Vector3.zero) end)
        e("neg", function() return buffer.readvectorf32x2(buffer.create(8), -1) end)
        "#,
    );
    assert_eq!(get(&report, "buffer.lib"), real("buffer.lib"));
    assert_eq!(get(&report, "names"), format!("OK:{}", real("libnames_buffer")));
    assert_eq!(get(&report, "rw3"), "OK:Vector3|1.5, -2, 0.10000000149011612|1.5|0.10000000149011612");
    assert_eq!(get(&report, "rw2"), "OK:3, 4, 0");
    for key in ["oob_read", "oob_write", "neg"] {
        assert_eq!(message(get(&report, key)), "E:buffer access out of bounds", "{key}");
    }
}

#[test]
fn http_service_json_key_order_and_guid_case() {
    let report = probe(
        r#"
        local HS = game:GetService("HttpService")
        e("hs.jsonenc", function() return HS:JSONEncode({a = 1.5, b = {1, 2, 3}, c = true, d = "x\"y\n", e = 1e20, f = 0.1, g = -0, h = 1/3}) end)
        e("hs.guid", function() local g = HS:GenerateGUID() return #g .. ":" .. g:gsub("%x", "x") end)
        e("hs.guidnb", function() local g = HS:GenerateGUID(false) return #g .. ":" .. g:gsub("%x", "x") end)
        e("hs.guidcase", function() local g = HS:GenerateGUID(false) return (g:match("%l") and "lower" or "") .. (g:match("%u") and "upper" or "") end)
        "#,
    );
    for key in ["hs.jsonenc", "hs.guid", "hs.guidnb", "hs.guidcase"] {
        assert_eq!(get(&report, key), real(key), "{key}");
    }
}

#[test]
fn global_settings_children_and_missing_groups() {
    let report = probe(
        r#"
        e("settings_children", function() local t = {} for _, c in settings():GetChildren() do table.insert(t, c.ClassName .. ":" .. c.Name) end return table.concat(t, ",") end)
        e("settings_rendering_ffc", function() return tostring(settings():FindFirstChild("Rendering")) .. "|" .. tostring(settings():FindFirstChild("Physics")) end)
        e("settings.quality", function() return settings().Rendering.QualityLevel end)
        e("settings.meshcache", function() return settings().Rendering.MeshPartDetailLevel end)
        e("settings.physics", function() return settings().Physics.PhysicsEnvironmentalThrottle end)
        e("lua_service", function() return settings():GetService("LuaSettings") == settings().Lua end)
        e("task_service", function() return settings():GetService("TaskScheduler").Name end)
        "#,
    );
    for key in ["settings_children", "settings_rendering_ffc"] {
        assert_eq!(get(&report, key), real(key), "{key}");
    }
    for key in ["settings.quality", "settings.meshcache", "settings.physics"] {
        assert_eq!(message(get(&report, key)), message(real(key)), "{key}");
    }
    assert_eq!(get(&report, "lua_service"), "OK:true");
    assert_eq!(get(&report, "task_service"), "OK:Task Scheduler");
}

#[test]
fn user_game_settings_defaults() {
    let report = probe(
        r#"
        e("ugs_props", function() local g = UserSettings():GetService("UserGameSettings") local t = {} for _, k in {"ChatVisible","OnboardingsCompleted","PlayerHeight","PartyVoiceVolume","RCCProfilerRecordFrameRate","RCCProfilerRecordTimeFrame","MasterVolume","VignetteEnabled"} do local ok, v = pcall(function() return g[k] end) table.insert(t, k .. "=" .. (ok and tostring(v) or "ERR")) end return table.concat(t, ",") end)
        "#,
    );
    let real_props: std::collections::HashMap<&str, &str> = real("ugs_props")
        .trim_start_matches("OK:")
        .split(',')
        .filter_map(|pair| pair.split_once('='))
        .collect();
    for pair in get(&report, "ugs_props").trim_start_matches("OK:").split(',') {
        let (key, value) = pair.split_once('=').unwrap();
        assert_eq!(Some(&value), real_props.get(key), "{key}");
    }
}

#[test]
fn user_feature_flags_match_the_real_client() {
    // Every flag in the F| line (the ones the 751 PlayerScripts read) and the
    // probe's features line.
    let mut flags: Vec<(String, String)> = real("F|")
        .split(';')
        .filter_map(|pair| pair.split_once('='))
        .map(|(flag, value)| {
            let want = if value == "NOFLAG" { format!("ERR Flag {flag} does not exist") } else { value.to_owned() };
            (flag.to_owned(), want)
        })
        .collect();
    flags.extend(
        real("features").trim_start_matches("OK:").split(',')
            .filter_map(|pair| pair.split_once('='))
            .map(|(flag, value)| (flag.to_owned(), value.to_owned())),
    );
    let list = flags.iter().map(|(flag, _)| format!("{flag:?}")).collect::<Vec<_>>().join(",");
    let report = probe(&format!(
        r#"
        e("features", function() local t = {{}} for _, f in {{{list}}} do local ok, v = pcall(function() return UserSettings():IsUserFeatureEnabled(f) end) table.insert(t, f .. "=" .. (ok and tostring(v) or ("ERR " .. tostring(v)))) end return table.concat(t, ";") end)
        e("us.isuserfeature", function() return UserSettings():IsUserFeatureEnabled("UserNoCameraClickToMove") end)
        "#
    ));
    let got: Vec<(String, String)> = get(&report, "features").trim_start_matches("OK:").split(';')
        .filter_map(|pair| pair.split_once('='))
        .map(|(flag, value)| (flag.to_owned(), value.to_owned()))
        .collect();
    assert_eq!(got, flags);
    assert_eq!(get(&report, "us.isuserfeature"), real("us.isuserfeature"));
}

#[test]
fn user_input_service_at_rest() {
    let report = probe(
        r#"
        local UIS = game:GetService("UserInputService")
        e("uis.GetPlatform", function() return UIS:GetPlatform() end)
        e("uis.GetLastInputType", function() return UIS:GetLastInputType() end)
        e("uis.GetNavigationGamepads", function() return #UIS:GetNavigationGamepads() end)
        e("navpads", function() local t = {} for _, g in UIS:GetNavigationGamepads() do table.insert(t, tostring(g)) end return table.concat(t, ",") end)
        e("uis.GetImageForKeyCode", function() return UIS:GetImageForKeyCode(Enum.KeyCode.ButtonA) end)
        e("image_q", function() return UIS:GetImageForKeyCode(Enum.KeyCode.Q) end)
        e("image_start", function() return UIS:GetImageForKeyCode(Enum.KeyCode.ButtonStart) end)
        e("nav_off", function() UIS:SetNavigationGamepad(Enum.UserInputType.Gamepad3, false) return #UIS:GetNavigationGamepads() .. "|" .. tostring(UIS:IsNavigationGamepad(Enum.UserInputType.Gamepad3)) .. "|" .. tostring(UIS:IsNavigationGamepad(Enum.UserInputType.Gamepad1)) end)
        e("connected", function() return #UIS:GetConnectedGamepads() end)
        "#,
    );
    for key in ["uis.GetPlatform", "uis.GetLastInputType", "uis.GetNavigationGamepads", "uis.GetImageForKeyCode"] {
        assert_eq!(get(&report, key), real(key), "{key}");
    }
    assert_eq!(get(&report, "navpads"), real("navpads"));
    assert_eq!(get(&report, "image_q"), "OK:");
    // The 0.751 client ships DefaultController/ButtonStart@2x.png.
    assert_eq!(get(&report, "image_start"), "OK:rbxasset://textures/ui/Controls/DefaultController/ButtonStart@2x.png");
    assert_eq!(get(&report, "nav_off"), "OK:7|false|true");
    assert_eq!(get(&report, "connected"), "OK:0");
}

#[test]
fn client_identity_members_follow_their_security() {
    let body = r#"
        e("rs.ClientGitHash", function() return game:GetService("RunService").ClientGitHash end)
        e("lp.PlatformName", function() return game:GetService("Players").LocalPlayer.PlatformName end)
        e("uis.GetPlatform", function() return game:GetService("UserInputService"):GetPlatform() end)
    "#;
    let report = probe(body);
    for key in ["rs.ClientGitHash", "lp.PlatformName", "uis.GetPlatform"] {
        assert_eq!(get(&report, key), real(key), "{key}");
    }
    // A game script (identity 2) lacks RobloxScript, as the 751 API dump says.
    let report = probe_at(2, body);
    assert_eq!(
        get(&report, "rs.ClientGitHash"),
        "E:The current thread cannot read 'ClientGitHash' (lacking capability RobloxScript)"
    );
    assert_eq!(
        get(&report, "lp.PlatformName"),
        "E:The current thread cannot read 'PlatformName' (lacking capability RobloxScript)"
    );
    assert_eq!(
        get(&report, "uis.GetPlatform"),
        "E:The current thread cannot call 'GetPlatform' (lacking capability RobloxScript)"
    );
}
