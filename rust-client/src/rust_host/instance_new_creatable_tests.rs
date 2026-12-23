//! Which classes Instance.new accepts, against a real 0.751 client: every
//! class of the API dump, read with an executor at identity 8 in Work at a
//! Pizza Place (read on a real 0.751 client, 23 Dec 2026; fixture
//! instance-new-creatable-0751.list).
use super::world::World;
use mlua::Lua;
use serde_json::json;
use std::{cell::RefCell, rc::Rc};

const EXPECTED: &str = include_str!("../../../tests/fixtures/real-client/instance-new-creatable-0751.list");

fn run(scenario: &str) -> String {
    let nodes = vec![
        json!({"id":"game","class_name":"DataModel","name":"Game","parent":null,"properties":{},"server_owned":true}),
        json!({"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{},"server_owned":true}),
    ];
    // A live session (a job id): the offline sandbox enables TestService.
    let snapshot = json!({"version":1,"sequence":3,"job_id":"live","services":{"Workspace":"ws"},"nodes":nodes});
    let world = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    let lua = Lua::new();
    let sched = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
    super::scheduler::install(&lua, &sched).unwrap();
    super::install_bindings(&lua, &world).unwrap();
    lua.globals().set("EXPECTED", EXPECTED).unwrap();
    let scenario = lua.load(scenario).into_function().unwrap();
    super::scheduler::enqueue(&lua, scenario, mlua::MultiValue::new()).unwrap();
    for _ in 0..20 {
        if lua.globals().get::<Option<String>>("REPORT").unwrap().is_some() {
            break;
        }
        let step = super::scheduler::step(&lua, &sched, std::time::Instant::now(), std::time::Duration::from_millis(60));
        assert!(step.errors.is_empty(), "{:?}", step.errors);
    }
    lua.globals().get("REPORT").expect("the scenario finished")
}

// The fixture's own formatter (the real-client dump's fmt()).
const PRELUDE: &str = r##"
    local function fmt(v)
        local t = typeof(v)
        if t == "number" then if v ~= v then return "nan" end return string.format("%.5g", v)
        elseif t == "Instance" then return "I:" .. v.ClassName .. ":" .. v.Name
        elseif t == "string" then return "s:" .. (#v > 40 and (v:sub(1, 40) .. "~" .. #v) or v)
        else return t .. ":" .. tostring(v):sub(1, 70) end
    end
    local creatable, order, props = {}, {}, {}
    for line in EXPECTED:gmatch("[^\n]+") do
        if line:sub(1, 1) ~= "#" then
            local class, verdict = line:match("^@([%w_]+)=(%u+)$")
            if class then
                assert(creatable[class] == nil, "duplicate " .. class)
                creatable[class] = verdict == "NEW"
                table.insert(order, class)
            else
                local c, p, v = line:match("^([%w_]+)%.([%w_]+)=(.*)$")
                assert(c, "bad fixture line " .. line)
                props[c] = props[c] or {}
                table.insert(props[c], {p, v})
            end
        end
    end
    local bad = {}
"##;

#[test]
fn instance_new_accepts_the_classes_a_real_client_does() {
    let report = run(&format!("{PRELUDE}{}", r#"
        setthreadidentity(8)
        if #order ~= 978 then table.insert(bad, "fixture has " .. #order .. " classes") end
        for _, class in order do
            local ok, inst = pcall(Instance.new, class)
            if ok ~= creatable[class] then
                table.insert(bad, class .. "  REAL=" .. (creatable[class] and "NEW" or "NOTNEW")
                    .. "  ROVE=" .. (ok and "NEW" or ("NOTNEW " .. tostring(inst))))
            elseif not ok and not tostring(inst):find("Unable to create an Instance of type", 1, true)
                and not tostring(inst):find("The current thread cannot create", 1, true)
                and not tostring(inst):find("may only be instantiated by CoreScripts", 1, true) then
                table.insert(bad, class .. " refused with " .. tostring(inst))
            end
            if ok and props[class] then
                for _, pv in props[class] do
                    local okr, v = pcall(function() return inst[pv[1]] end)
                    local got = okr and fmt(v) or "ERR"
                    if got ~= pv[2] then
                        table.insert(bad, class .. "." .. pv[1] .. "  REAL=" .. pv[2] .. "  ROVE=" .. got)
                    end
                end
                if inst.Parent ~= nil then table.insert(bad, class .. " was made parented") end
            end
            if ok then pcall(function() inst:Destroy() end) end
        end
        REPORT = table.concat(bad, "\n")
    "#));
    assert!(report.is_empty(), "Instance.new differs from a real 0.751 client:\n{report}");
}

// A class the real client refuses at identity 8 is refused to a game script
// too. The service classes it makes at identity 8 a server refused to a game
// script (the pinned 745 catalog); which capability the engine checks is not
// measured, so a game script keeps that refusal.
#[test]
fn a_game_script_keeps_the_server_measured_refusals() {
    let report = run(&format!("{PRELUDE}{}", r#"
        setthreadidentity(2)
        for _, class in order do
            if not creatable[class] and pcall(Instance.new, class) then
                table.insert(bad, class .. " made at identity 2")
            end
        end
        for class, message in {
            TestService = 'Unable to create an Instance of type "TestService"',
            ProximityPromptService = 'Unable to create an Instance of type "ProximityPromptService"',
            VirtualInputManager = 'Unable to create an Instance of type "VirtualInputManager"',
            CustomLog = "The current thread cannot create 'CustomLog' (lacking capability InternalTest)",
            RealtimeMedia = "The current thread cannot create 'RealtimeMedia' (lacking capability InternalTest)",
        } do
            local ok, err = pcall(Instance.new, class)
            if ok or not tostring(err):find(message, 1, true) then
                table.insert(bad, class .. " at identity 2: " .. tostring(err))
            end
        end
        REPORT = table.concat(bad, "\n")
    "#));
    assert!(report.is_empty(), "{report}");
}

// An Instance.new'd service class is a plain unparented instance: GetService
// and FindService still answer with the DataModel's own service.
#[test]
fn a_new_service_instance_is_not_the_service() {
    let report = run(&format!("{PRELUDE}{}", r#"
        setthreadidentity(8)
        for _, class in {"TestService", "ProximityPromptService", "VirtualInputManager", "MemoryStoreService"} do
            local made = Instance.new(class)
            if made.Parent ~= nil or made.Name ~= class then table.insert(bad, class .. " made wrong") end
            if game:FindService(class) == made then table.insert(bad, class .. " found by FindService") end
            local service = game:GetService(class)
            if service == made or service.Parent ~= game then
                table.insert(bad, class .. " GetService gave the new instance")
            end
            if game:FindService(class) ~= service then table.insert(bad, class .. " FindService lost the service") end
            local again = Instance.new(class)
            if again == service or again == made then table.insert(bad, class .. " not a fresh instance") end
        end
        REPORT = table.concat(bad, "\n")
    "#));
    assert!(report.is_empty(), "{report}");
}
