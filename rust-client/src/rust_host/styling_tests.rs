//! StyleRule golden values from Roblox (6 Dec 2026).
//! Responsive queries use the documented StyleQuery conditions and bounds.
use super::super::{gui, scheduler, source_helpers, world};
use mlua::Lua;
use serde_json::{json, Value as Json};
use std::{cell::RefCell, rc::Rc};

fn runtime() -> (Lua, world::WorldRef, scheduler::SchedulerRef) {
    let snapshot = json!({"version":1,"sequence":1,"local_player":"player",
        "display":{"size":[800,600],"device_insets":[0,0,0,0],"core_insets":[0,0,0,0]},
        "services":{"Workspace":"ws","Players":"players","ReplicatedStorage":"rs"},
        "nodes":[
            {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{}},
            {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{}},
            {"id":"rs","class_name":"ReplicatedStorage","name":"ReplicatedStorage","parent":"game","properties":{}},
            {"id":"players","class_name":"Players","name":"Players","parent":"game","properties":{}},
            {"id":"player","class_name":"Player","name":"tester","parent":"players","properties":{}},
            {"id":"pg","class_name":"PlayerGui","name":"PlayerGui","parent":"player","properties":{}}
        ]});
    let ctx = Rc::new(RefCell::new(world::World::from_snapshot(&snapshot, None).unwrap()));
    let lua = Lua::new();
    let scheduler = Rc::new(RefCell::new(scheduler::Scheduler::new()));
    lua.set_app_data(scheduler.clone());
    scheduler::install(&lua, &scheduler).unwrap();
    super::super::install_bindings(&lua, &ctx).unwrap();
    (lua, ctx, scheduler)
}

fn eval(lua: &Lua, source: &str) -> String {
    lua.load(source).eval::<String>().unwrap_or_else(|e| panic!("{e}\n{source}"))
}

#[test]
fn style_query_roundtrips_only_typed_conditions_and_clones_independently() {
    let (lua, _ctx, _) = runtime();
    lua.load(r#"
        local q = Instance.new("StyleQuery")
        assert(not q.IsActive and q:GetCondition("MinSize")==nil and not next(q:GetConditions()))
        assert(not pcall(function() q.IsActive = true end))
        q:SetConditions({
            MinSize = Vector2.new(130, 85),
            MaxSize = Vector2.new(301, 202),
            AspectRatioRange = NumberRange.new(.5, 2),
            PreferredInput = Enum.PreferredInput.Gamepad,
            PreferredTextSize = Enum.PreferredTextSize.Medium,
            ViewportDisplaySize = Enum.DisplaySize.Small,
            ReducedMotionEnabled = false, Unknown = 6
        })
        local values = q:GetConditions()
        assert(values.MinSize==Vector2.new(130,85) and values.MaxSize==Vector2.new(301,202))
        assert(values.AspectRatioRange==NumberRange.new(.5,2) and values.ReducedMotionEnabled==false)
        assert(values.PreferredInput==Enum.PreferredInput.Gamepad and values.PreferredTextSize==Enum.PreferredTextSize.Medium)
        assert(values.ViewportDisplaySize==Enum.DisplaySize.Small and values.Unknown==nil)
        table.clear(values)
        q:SetCondition("PreferredInput",Enum.DisplaySize.Medium)
        q:SetCondition("MinSize",UDim2.fromOffset(1,2))
        q:SetCondition("ReducedMotionEnabled","true")
        q:SetCondition("Unknown","x")
        assert(q:GetCondition("MinSize").X==130 and q:GetCondition("PreferredInput")==Enum.PreferredInput.Gamepad)
        assert(q:GetCondition("ReducedMotionEnabled")==false and q:GetCondition("Unknown")==nil)
        local copy=q:Clone()
        copy:SetCondition("MinSize",Vector2.new(4,6))
        q:SetConditions({MaxSize=Vector2.new(350,170)})
        assert(copy:GetCondition("MinSize")==Vector2.new(4,6) and q:GetCondition("MinSize")==nil)
        assert(copy:GetCondition("MaxSize").X==301 and q:GetCondition("MaxSize").X==350)
        copy:Destroy()
        q:Destroy()
    "#).exec().unwrap();
}

#[test]
fn style_transitions_roundtrip_tokens_overrides_clear_and_clone() {
    let (lua, _, _) = runtime();
    lua.load(r#"
        local r=Instance.new("StyleRule")
        assert(not next(r:GetPropertyTransitions()) and r:GetDefaultPropertyTransition()==nil)
        r:SetDefaultPropertyTransition(TweenInfo.new(.75, Enum.EasingStyle.Linear, Enum.EasingDirection.In, 2, true, .5))
        r:SetPropertyTransition("Size", "$Slide")
        local timings=r:GetPropertyTransitions()
        local d=timings["*"]
        assert(typeof(d)=="TweenInfo" and d.Time==.75 and d.Reverses and d.RepeatCount==2 and d.DelayTime==.5)
        assert(timings.Size=="$Slide")
        timings.Size=nil
        local copy=r:Clone()
        assert(copy:GetPropertyTransitions().Size=="$Slide")
        r:SetPropertyTransition("Size",nil)
        assert(not r:GetPropertyTransitions().Size and r:GetDefaultPropertyTransition().Time==.75)
        r:SetPropertyTransitions({Rotation=TweenInfo.new(.125), ["*"]="$Fade"})
        assert(r:GetDefaultPropertyTransition()=="$Fade" and r:GetPropertyTransitions().Rotation.Time==.125)
        assert(not pcall(function() r:SetPropertyTransitions({Size={},Rotation=TweenInfo.new(.5)}) end))
        assert(not pcall(function() r:SetDefaultPropertyTransition(1) end))
        assert(r:GetPropertyTransitions().Rotation.Time==.125)
        r:SetDefaultPropertyTransition(nil)
        assert(not r:GetDefaultPropertyTransition() and copy:GetDefaultPropertyTransition().Time==.75)
        r:SetPropertyTransitions({})
        assert(not next(r:GetPropertyTransitions()))
        copy:Destroy()
        r:Destroy()
    "#).exec().unwrap();
}

const TIMED: &str = r#"
    sheet=Instance.new("StyleSheet",game.ReplicatedStorage)
    screen=Instance.new("ScreenGui",game.Players.tester.PlayerGui)
    panel=Instance.new("Frame",screen)
    panel.Name="Slide"
    panel.Size=UDim2.fromOffset(120,60)
    local link=Instance.new("StyleLink",screen)
    link.StyleSheet=sheet
    r=Instance.new("StyleRule",sheet)
    r.Selector="Frame"
    r:SetProperties({BackgroundTransparency=.125,Rotation=10})
    r:SetDefaultPropertyTransition(TweenInfo.new(2,Enum.EasingStyle.Linear))
    r:SetPropertyTransition("Rotation", TweenInfo.new(1,Enum.EasingStyle.Linear,Enum.EasingDirection.In,5,true,.25))
    assert(panel:GetStyled("Rotation")==10)
    r:SetProperties({BackgroundTransparency=.625,Rotation=90})
    assert(panel:GetStyled("Rotation")==10 and panel:GetStyled("Transparency")==.125)
"#;

const STATES: &str = r#"
    sheet=Instance.new("StyleSheet",game.ReplicatedStorage)
    screen=Instance.new("ScreenGui",game.Players.tester.PlayerGui)
    button=Instance.new("TextButton",screen)
    button.Name="Action"
    button.Size=UDim2.fromOffset(200,100)
    second=Instance.new("ImageButton",screen)
    second.Position=UDim2.fromOffset(200,0)
    local link=Instance.new("StyleLink",screen)
    link.StyleSheet=sheet
    for i,kind in ipairs({"Idle","Hover","Press","NonInteractable"}) do
        local r=Instance.new("StyleRule",sheet)
        r.Selector="TextButton:"..kind
        r:SetProperty("Rotation", i*10)
    end
    function check(state,amount)
        assert(button.GuiState==Enum.GuiState[state],tostring(button.GuiState)..": expected "..state)
        assert(button:GetStyled("Rotation")==amount,tostring(button:GetStyled("Rotation")))
    end
    check("Idle",10)
"#;
fn pointer(lua: &Lua, ctx: &world::WorldRef, target: &str, kind: &str) -> mlua::Result<()> {
    let id = world::instance_id(&lua.globals().get::<mlua::Value>(target)?).unwrap();
    let mut action = json!({"kind":kind,"id":id});
    if matches!(kind, "pointer_enter" | "pointer_leave") {
        action["position"] = json!([40, 23]);
    }
    crate::ui_server::validate_request("/api/runtime/gui", action.clone()).unwrap();
    super::super::input::action(lua, ctx, &action)
}

#[test]
fn gui_states_follow_hover_press_and_disable_in_signals_styles_and_render() -> mlua::Result<()> {
    let (lua, ctx, sched) = runtime();
    lua.load(STATES).exec()?;
    lua.load(
        r#"
        assert(not pcall(function() button.GuiState=Enum.GuiState.Hover end))
        clicks,states,styles,entered,left=0,0,0,0,0
        button.Activated:Connect(function() clicks+=1 end)
        button:GetPropertyChangedSignal("GuiState"):Connect(function() states+=1 end)
        button:GetStyledPropertyChangedSignal("Rotation"):Connect(function() styles+=1 end)
        button.MouseEnter:Connect(function(x,y) assert(x==40 and y==23);entered+=1 end)
        button.MouseLeave:Connect(function(x,y) assert(x==40 and y==23);left+=1 end)
    "#,
    )
    .exec()?;
    let send = |kind| pointer(&lua, &ctx, "button", kind);
    send("pointer_enter")?;
    send("pointer_enter")?;
    lua.load("check('Hover',20)").exec()?;
    send("pointer_down")?;
    lua.load("check('Press',30);assert(button:Clone().GuiState==Enum.GuiState.Idle)")
        .exec()?;
    let frame = gui::render_view(&ctx, false)?;
    assert_eq!(gui_entry(&frame, "Action")["box"][4], 30.);
    send("pointer_leave")?;
    lua.load("check('Press',30)").exec()?;
    send("pointer_cancel")?;
    lua.load("check('Idle',10)").exec()?;
    send("pointer_enter")?;
    send("pointer_down")?;
    lua.load("button.Interactable=false;check('NonInteractable',40)")
        .exec()?;
    send("pointer_up")?;
    assert!(send("pointer_down").is_err());
    lua.load("check('NonInteractable',40);button.Interactable=true;check('Hover',20)")
        .exec()?;
    pointer(&lua, &ctx, "second", "pointer_enter")?;
    send("pointer_leave")?;
    lua.load("check('Idle',10);assert(second.GuiState==Enum.GuiState.Hover)")
        .exec()?;
    for _ in 0..6 {
        let result = scheduler::step(
            &lua,
            &sched,
            std::time::Instant::now(),
            std::time::Duration::from_millis(150),
        );
        assert!(result.errors.is_empty(), "{:?}", result.errors)
    }
    lua.load(
        r#"
        assert(clicks==0)
        assert(states==8,states)
        assert(styles==8,styles)
        assert(entered==2 and left==2,entered..":"..left)
    "#,
    )
    .exec()?;
    Ok(())
}

#[test]
fn gui_hover_refuses_invalid_positions_and_hidden_targets() -> mlua::Result<()> {
    let (lua, ctx, _) = runtime();
    lua.load(STATES).exec()?;
    let id = world::instance_id(&lua.globals().get::<mlua::Value>("button")?).unwrap();
    for pos in [
        json!([1000000., 2]),
        json!([1]),
        json!(["s", 2]),
        json!([1, 2, 3]),
        Json::Null,
    ] {
        let event = json!({"kind":"pointer_enter","id":id,"position":pos});
        assert!(crate::ui_server::validate_request("/api/runtime/gui", event.clone()).is_err());
        assert!(super::super::input::action(&lua, &ctx, &event).is_err());
    }
    lua.load("button.Visible=false").exec()?;
    assert!(pointer(&lua, &ctx, "button", "pointer_enter").is_err());
    lua.load("button.Visible=true;check('Idle',10)").exec()?;
    Ok(())
}

#[test]
fn style_transitions_use_the_same_clock_for_layout_and_get_styled() {
    let (lua, ctx, _) = runtime();
    lua.load(TIMED).exec().unwrap();
    super::tick(&ctx, 0.25);
    lua.load("assert(panel:GetStyled('Rotation')==10)")
        .exec()
        .unwrap();
    super::tick(&ctx, 0.5);
    lua.load(
        r#"
        assert(panel:GetStyled("Rotation")==50)
        assert(panel:GetStyled("Transparency")==.3125)
        assert(panel.Rotation==0 and panel.BackgroundTransparency==0)
        panel.Name="Slide2"
        assert(panel:GetStyled("Rotation")==50)
    "#,
    )
    .exec()
    .unwrap();
    let frame = gui::render_view(&ctx, false).unwrap();
    let gui = gui_entry(&frame, "Slide2");
    assert_eq!(gui["box"][4], 50.);
    assert_eq!(gui["backgroundTransparency"], 0.3125);
    super::tick(&ctx, 0.5);
    lua.load("assert(panel:GetStyled('Rotation')==90)")
        .exec()
        .unwrap();
    super::tick(&ctx, 1.);
    lua.load("assert(panel:GetStyled('Rotation')==90 and panel:GetStyled('Transparency')==.625)")
        .exec()
        .unwrap();
}

#[test]
fn style_transitions_retarget_from_visible_values_and_respect_overrides() {
    let (lua, ctx, _) = runtime();
    lua.load(TIMED).exec().unwrap();
    super::tick(&ctx, 0.75);
    lua.load(
        r#"
        r:SetProperty("Rotation", 30)
        assert(panel:GetStyled("Rotation")==50)
    "#,
    )
    .exec()
    .unwrap();
    super::tick(&ctx, 0.75);
    lua.load(
        r#"
        assert(panel:GetStyled("Rotation")==40)
        panel.Rotation=75
        assert(panel:GetStyled("Rotation")==75)
        r:SetDefaultPropertyTransition(nil)
        r:SetPropertyTransition("Rotation",nil)
        panel.Rotation=0
        assert(panel:GetStyled("Rotation")==30 and panel:GetStyled("Transparency")==.625)
    "#,
    )
    .exec()
    .unwrap();
}

#[test]
fn style_sheet_token_drives_complex_values_and_timing_can_be_on_another_rule() {
    let (lua, ctx, _) = runtime();
    lua.load(TIMED).exec().unwrap();
    lua.load(
        r#"
        sheet:SetAttribute("Slide", TweenInfo.new(2, Enum.EasingStyle.Linear))
        local base=Instance.new("StyleRule",sheet)
        base.Selector="Frame"
        base.Priority=3
        base:SetPropertyTransition("Position","$Slide")
        r:SetDefaultPropertyTransition(nil)
        r:SetProperty("Position", UDim2.fromOffset(8,12))
        assert(panel:GetStyled("Position").X.Offset==8)
        r:SetProperty("Position", UDim2.fromOffset(40,24))
        assert(panel:GetStyled("Position").X.Offset==8)
    "#,
    )
    .exec()
    .unwrap();
    super::tick(&ctx, 1.);
    lua.load("assert(panel:GetStyled('Position')==UDim2.fromOffset(24,18))")
        .exec()
        .unwrap();
}

#[test]
fn style_change_signals_cover_bulk_edits_aliases_removal_and_disconnect() {
    let (lua, _, scheduler) = runtime();
    lua.load(TIMED).exec().unwrap();
    lua.load(r##"
        all,transparency,rotation,unused=0,0,0,0
        a=panel.StyledPropertiesChanged:Connect(function(...) assert(select("#",...)==0); all+=1 end)
        b=panel:GetStyledPropertyChangedSignal("Transparency"):Connect(function(...) assert(select("#",...)==0); transparency+=1 end)
        c=panel:GetStyledPropertyChangedSignal("Rotation"):Connect(function() rotation+=1 end)
        panel:GetStyledPropertyChangedSignal("Visible"):Connect(function() unused+=1 end)
        r:SetProperty("Rotation",90)
        r:SetProperty("Rotation",10)
        r:SetProperties({Rotation=20,BackgroundTransparency=.5})
        r:SetProperty("BackgroundTransparency",nil)
        panel.Name="NoStyleDifference"
        r:SetProperty("Missing",95)
    "##).exec().unwrap();
    let flush = || {
        let step = scheduler::step(
            &lua,
            &scheduler,
            std::time::Instant::now(),
            std::time::Duration::from_millis(65),
        );
        assert!(step.errors.is_empty(), "{:?}", step.errors);
    };
    flush();
    lua.load(r##"
        assert(all==3 and rotation==2 and transparency==2 and unused==0,all..":"..rotation..":"..transparency)
        a:Disconnect(); b:Disconnect(); c:Disconnect()
        r:SetProperties({Rotation=15,BackgroundTransparency=1})
        panel:Destroy()
    "##).exec().unwrap();
    flush();
    lua.load("assert(all==3 and rotation==2 and transparency==2 and unused==0)")
        .exec()
        .unwrap();
}

#[test]
fn style_change_signals_follow_selector_changes_and_reentrant_edits() {
    let (lua, _, scheduler) = runtime();
    lua.load(RESPONSIVE).exec().unwrap();
    lua.load(
        r##"
        edges,once=0,0
        panel:GetStyledPropertyChangedSignal("BackgroundTransparency"):Connect(function()
            edges+=1
            if edges==1 then q:SetCondition("MinSize",Vector2.new(1,1)) end
        end)
        panel.StyledPropertiesChanged:Once(function() once+=1 end)
        q:SetCondition("MinSize",Vector2.new(160,60))
    "##,
    )
    .exec()
    .unwrap();
    let step = scheduler::step(
        &lua,
        &scheduler,
        std::time::Instant::now(),
        std::time::Duration::from_millis(65),
    );
    assert!(step.errors.is_empty(), "{:?}", step.errors);
    lua.load("assert(edges==2 and once==1 and q.IsActive,edges..':'..once)")
        .exec()
        .unwrap();
}

const RESPONSIVE: &str = r##"
    local sheet = Instance.new("StyleSheet", game.ReplicatedStorage)
    screen = Instance.new("ScreenGui", game.Players.tester.PlayerGui)
    panel = Instance.new("Frame",screen)
    panel.Name = "Tile"
    panel.Size = UDim2.fromOffset(100,50)
    label = Instance.new("TextLabel",panel)
    label.Name = "Header"
    label.Size = UDim2.fromScale(1,1)
    local link = Instance.new("StyleLink",screen)
    link.StyleSheet = sheet
    function rule(selector,props)
        local r=Instance.new("StyleRule")
        r.Selector=selector; r:SetProperties(props); r.Parent=sheet
        assert(r.SelectorError=="", r.SelectorError)
    end
    q = Instance.new("StyleQuery",panel); q.Name="Compact"
    q:SetConditions({MinSize=Vector2.new(100,50),MaxSize=Vector2.new(240,120),AspectRatioRange=NumberRange.new(2,3)})
    rule("Frame@Compact", {BackgroundTransparency=.25})
    rule("Frame@Compact > TextLabel", {Rotation=12})
    rule("Frame@PreferredTextSizeMedium@ViewportDisplaySizeMedium@ReducedMotionEnabledFalse",{BorderSizePixel=3})
"##;

#[test]
fn container_conditions_follow_the_real_parent_layout_and_match_in_the_preview() {
    let (lua, ctx, _) = runtime();
    lua.load(RESPONSIVE).exec().unwrap();
    lua.load(
        r#"
        assert(q.IsActive, "minimum edges included")
        assert(panel:GetStyled("BackgroundTransparency")==.25 and label:GetStyled("Rotation")==12)
        assert(panel:GetStyled("BorderSizePixel")==3)
    "#,
    )
    .exec()
    .unwrap();
    let frame = gui::render_view(&ctx, false).unwrap();
    assert_eq!(gui_entry(&frame, "Tile")["backgroundTransparency"], 0.25);
    assert_eq!(gui_entry(&frame, "Header")["box"][4], 12.);
    lua.load(
        r#"
        panel.Size=UDim2.fromOffset(239,100); assert(q.IsActive)
        panel.Size=UDim2.fromOffset(240,100); assert(not q.IsActive, "maximum width excluded")
        panel.Size=UDim2.fromOffset(180,60); assert(not q.IsActive, "maximum ratio excluded")
        panel.Size=UDim2.fromOffset(120,60); assert(q.IsActive)
        local zoom=Instance.new("UIScale",panel)
        zoom.Scale=2
        assert(not q.IsActive and label:GetStyled("Rotation")==0)
    "#,
    )
    .exec()
    .unwrap();
    let frame = gui::render_view(&ctx, false).unwrap();
    assert_eq!(gui_entry(&frame, "Header")["box"][4], 0.);
    assert_ne!(gui_entry(&frame, "Tile")["backgroundTransparency"], 0.25);
}

#[test]
fn active_signals_only_fire_on_edges_and_disconnect_cleanly() {
    let (lua, _ctx, scheduler) = runtime();
    lua.load(RESPONSIVE).exec().unwrap();
    lua.load(
        r#"
        edges,changes=0,0
        a=q:GetPropertyChangedSignal("IsActive"):Connect(function() edges+=1 end)
        b=q.Changed:Connect(function(k) if k=="IsActive" then changes+=1 end end)
        panel.Size=UDim2.fromOffset(160,60)
        panel.Size=UDim2.fromOffset(240,100)
        panel.Size=UDim2.fromOffset(280,110)
        q:SetCondition("MaxSize",Vector2.new(320,150))
        q:SetCondition("MaxSize",Vector2.new(320,150))
    "#,
    )
    .exec()
    .unwrap();
    let flush = || {
        let step = scheduler::step(
            &lua,
            &scheduler,
            std::time::Instant::now(),
            std::time::Duration::from_millis(60),
        );
        assert!(step.errors.is_empty(), "{:?}", step.errors);
    };
    flush();
    lua.load(
        r#"
        assert(edges==2 and changes==2,edges..":"..changes)
        a:Disconnect();b:Disconnect()
        q.Parent=nil
        assert(not q.IsActive)
    "#,
    )
    .exec()
    .unwrap();
    flush();
    lua.load("assert(edges==2 and changes==2)").exec().unwrap();
}

#[test]
fn input_queries_and_builtin_selectors_change_on_the_same_event() {
    let (lua, ctx, _) = runtime();
    let (host, keys) = (
        super::super::input::action,
        super::super::input::update_capabilities,
    );
    keys(
        &lua,
        &json!({"KeyboardEnabled":true,"TouchEnabled":true,"GamepadEnabled":true}),
    )
    .unwrap();
    lua.load(RESPONSIVE).exec().unwrap();
    lua.load(
        r#"
        input=game:GetService("UserInputService")
        q:SetConditions({PreferredInput=Enum.PreferredInput.Gamepad})
        rule("Frame@PreferredInputTouch", {Rotation=7})
        rule("Frame@PreferredInputGamepad", {Rotation=9})
        rule("Frame@PreferredInputKeyboardAndMouse", {Rotation=11})
        assert(panel:GetStyled("Rotation")==11 and not q.IsActive)
    "#,
    )
    .exec()
    .unwrap();
    let check = |events, rotation: f64, active: bool| {
        host(&lua, &ctx, &json!({"events":events})).unwrap();
        let frame = gui::render_view(&ctx, false).unwrap();
        assert_eq!(gui_entry(&frame, "Tile")["box"][4], rotation);
        assert_eq!(
            lua.load("return q.IsActive").eval::<bool>().unwrap(),
            active
        );
        assert_eq!(
            lua.load("return panel:GetStyled('Rotation')")
                .eval::<f64>()
                .unwrap(),
            rotation
        );
    };
    check(
        json!([{"phase":"begin","input_type":"Gamepad1","key_code":"ButtonX"}]),
        9.,
        true,
    );
    check(
        json!([{"phase":"begin","input_type":"Touch","input_id":"t:1","position":[5,6,0]}]),
        7.,
        false,
    );
    check(
        json!([{"phase":"begin","input_type":"Keyboard","key_code":"W"}]),
        11.,
        false,
    );
}

const SHOW: &str = r###"
local function show(v)
  if type(v) == "table" then
    local keys = {}
    for k, x in pairs(v) do table.insert(keys, typeof(k) .. ":" .. tostring(k) .. "=" .. typeof(x) .. ":" .. tostring(x)) end
    table.sort(keys)
    return "{" .. table.concat(keys, ", ") .. "}"
  end
  return typeof(v) .. ":" .. tostring(v)
end
local function try(f, ...)
  local ok, a = pcall(f, ...)
  if ok then return "OK " .. show(a) end
  return "ERR " .. tostring(a)
end
"###;

#[test]
fn style_rule_stores_properties_like_roblox() {
    let (lua, ctx, _) = runtime();
    source_helpers::install(&lua, &ctx).unwrap();
    let out = eval(&lua, &format!("{SHOW}{}", r###"
local r = Instance.new("StyleRule")
local o = {}
local function add(s) o[#o + 1] = s end
r:SetProperty("BackgroundColor3", Color3.new(1, 0, 0))
add(try(function() return r:GetProperty("BackgroundColor3") end))
add(try(function() return r:GetProperty("Size") end))
add(try(function() return r:GetProperties() end))
r:SetProperties({Size = UDim2.new(1, 0, 0, 50), TextSize = 20})
add(try(function() return r:GetProperties() end))
r:SetProperty("BackgroundColor3", "$Primary")
r:SetProperty("Bogus", 5)
r:SetProperty("TextSize", nil)
r:SetProperty(5, 1)
add(try(function() return r:GetProperties() end))
add(try(function() return r:SetProperty() end))
add(try(function() return r:GetProperty() end))
add(try(function() return r:SetProperties(5) end))
add(try(function() return r:SetProperties() end))
add(try(function() return r:SetProperties({1, 2}) end))
add(try(function() return r:SetProperties({Visible = false, [1] = 3}) end))
r:SetProperties({})
r:SetProperty("Parent", workspace)
r:SetProperty("Font", Enum.Font.Arial)
add(try(function() return r:GetProperties() end))
r:SetProperties({A = 1, B = workspace, C = {1}, D = function() end})
add(try(function() return r:GetProperties() end))
local copy = r:Clone()
add(try(function() return copy:GetProperty("A") end))
return table.concat(o, "\n")
"###));
    assert_eq!(
        out,
        [
            "OK Color3:1, 0, 0",
            "OK nil:nil",
            "OK {string:BackgroundColor3=Color3:1, 0, 0}",
            "OK {string:Size=UDim2:{1, 0}, {0, 50}, string:TextSize=number:20}",
            "OK {string:5=number:1, string:BackgroundColor3=string:$Primary, string:Bogus=number:5, string:Size=UDim2:{1, 0}, {0, 50}}",
            "ERR Argument 1 missing or nil",
            "ERR Argument 1 missing or nil",
            "ERR Unable to cast double to Dictionary",
            "ERR Argument 1 missing or nil",
            "ERR Unable to cast Array to Dictionary",
            "ERR Unable to cast Array to Dictionary",
            "OK {string:Font=EnumItem:Enum.Font.Arial}",
            "OK {string:A=number:1}",
            "OK number:1",
        ]
        .join("\n")
    );
    let warnings: Vec<String> = source_helpers::drain_console(&lua).into_iter().map(|(_, text)| text).collect();
    for kind in ["Instance", "Array", "Function"] {
        let text = format!("Type `{kind}` is not supported as a StyleRule property value");
        assert!(warnings.iter().any(|w| w.contains(&text)), "{warnings:?}");
    }
}

#[test]
fn style_sheet_lists_rules_by_index_like_roblox() {
    let (lua, ctx, sched) = runtime();
    source_helpers::install(&lua, &ctx).unwrap();
    let out = eval(&lua, r###"
local function names(sheet) local n = {} for i, v in ipairs(sheet:GetStyleRules()) do n[i] = v.Name end return table.concat(n, ",") end
local function rule(name) local r = Instance.new("StyleRule") r.Name = name return r end
local o = {}
changes = 0
local ss = Instance.new("StyleSheet")
ss.StyleRulesChanged:Connect(function() changes += 1 end)
local a, b = rule("A"), rule("B")
ss:SetStyleRules({a, b})
o[#o + 1] = names(ss) .. " " .. tostring(a.Parent == ss)
ss:InsertStyleRule(rule("C"))
o[#o + 1] = names(ss)
ss:InsertStyleRule(rule("D"), 2)
ss:InsertStyleRule(rule("E"), 99)
ss:InsertStyleRule(rule("F"), 0)
o[#o + 1] = names(ss)
rule("G").Parent = ss
o[#o + 1] = names(ss)
-- Rules already parented do not rejoin the list; dropped ones are unparented.
local s2 = Instance.new("StyleSheet")
local r1, r2, r3 = rule("R1"), rule("R2"), rule("R3")
r1.Parent = s2; r2.Parent = s2
s2:SetStyleRules({r3, r2})
o[#o + 1] = names(s2) .. " " .. tostring(r1.Parent) .. " " .. tostring(r2.Parent == s2)
o[#o + 1] = select(2, pcall(function() s2:SetStyleRules({workspace}) end))
o[#o + 1] = select(2, pcall(function() s2:SetStyleRules(5) end))
o[#o + 1] = select(2, pcall(function() s2:InsertStyleRule(workspace) end))
o[#o + 1] = select(2, pcall(function() s2:InsertStyleRule() end))
-- Nested rules: a StyleRule keeps its own list.
local nested = rule("N"); nested.Parent = a
o[#o + 1] = #a:GetStyleRules() .. " " .. a:GetStyleRules()[1].Name
-- Derives
local base = Instance.new("StyleSheet"); base.Name = "Base"
ss:SetDerives({base})
local d = ss:FindFirstChildOfClass("StyleDerive")
o[#o + 1] = d.Name .. " " .. tostring(d.StyleSheet == base) .. " " .. #ss:GetDerives() .. " " .. tostring(ss:GetDerives()[1] == base)
return table.concat(o, "\n")
"###);
    assert_eq!(
        out,
        [
            "A,B true",
            "A,C,B",
            "A,C,F,B,D,E",
            "A,C,F,G,B,D,E",
            "R3 nil true",
            "Expected StyleRule at index 0, got Workspace",
            "Expected table argument, got number",
            "InsertStyleRule(): Expected StyleRule, got nil",
            "Argument 1 missing or nil",
            "1 N",
            "Derive from Base true 1 true",
        ]
        .join("\n")
    );
    let warnings = source_helpers::drain_console(&lua);
    assert!(warnings.iter().any(|(_, w)| w.contains("Unparenting existing styles in SetStyles().")));
    scheduler::step(&lua, &sched, std::time::Instant::now(), std::time::Duration::from_millis(50));
    assert!(lua.globals().get::<i64>("changes").unwrap() >= 5);
}

#[test]
fn selector_errors_match_roblox() {
    let (lua, _ctx, _) = runtime();
    let out = eval(&lua, r###"
local loose = Instance.new("StyleRule")
loose.Selector = "*"
local o = {"loose=" .. loose.SelectorError}
local sheet = Instance.new("StyleSheet"); sheet.Parent = game:GetService("ReplicatedStorage")
local r = Instance.new("StyleRule"); r.Parent = sheet
for _, s in ipairs({"Frame", ".Tag", "#Name", "Frame > TextLabel", ">> Frame", "TextLabel, Frame", ".Primary .Big",
    "ScreenGui TextButton", "*", "textbutton", "TextButton:NonDefault", "TextButton:Hover", "Frame::UICorner", ""}) do
  r.Selector = s
  o[#o + 1] = s .. "=" .. r.SelectorError
end
return table.concat(o, "\n")
"###);
    assert_eq!(
        out,
        [
            "loose=",
            "Frame=",
            ".Tag=",
            "#Name=",
            "Frame > TextLabel=",
            ">> Frame=",
            "TextLabel, Frame=",
            ".Primary .Big=",
            "ScreenGui TextButton=Matching more than one class on the same element is impossible",
            "*=Expected a selector part, but found nothing.",
            "textbutton=No class named `textbutton` exists",
            "TextButton:NonDefault=Unknown state `NonDefault`",
            "TextButton:Hover=",
            "Frame::UICorner=",
            "=Selector was invalid, but no error message was generated.",
        ]
        .join("\n")
    );
}

const TREE: &str = r###"
local sheet = Instance.new("StyleSheet")
sheet.Parent = game:GetService("ReplicatedStorage")
local function rule(sel, props, parent, pri)
  local r = Instance.new("StyleRule"); r.Selector = sel; if pri then r.Priority = pri end
  r:SetProperties(props); r.Parent = parent or sheet; return r
end
local sg = Instance.new("ScreenGui"); sg.Name = "SG"; sg.Parent = game:GetService("Players").tester.PlayerGui
local link = Instance.new("StyleLink"); link.StyleSheet = sheet; link.Parent = sg
local holder = Instance.new("Frame"); holder.Name = "Holder"; holder.Parent = sg
local a = Instance.new("Frame"); a.Name = "A"; a.Parent = holder
local d = Instance.new("TextButton"); d.Name = "D"; d.Parent = a; d:AddTag("Primary"); d:AddTag("Big")
"###;

#[test]
fn get_styled_follows_roblox_selectors_and_precedence() {
    let (lua, _ctx, _) = runtime();
    // Each selector alone gives Rotation = its index; which of D, A, Holder it reaches is
    // what Roblox's GetStyled said for the same tree.
    let out = eval(&lua, &format!("{TREE}{}", r###"
local sels = {"#Holder TextButton", "#Holder >> TextButton", "#Holder > Frame > TextButton", "Frame > TextButton",
  "ScreenGui >> TextButton", ".Primary.Big", ".Primary .Big", "TextButton#D", "#D.Primary", "GuiObject", "GuiButton",
  "TextButton:Hover", "TextButton:NonDefault", "Frame >> .Primary", "#SG >> #D", "#D, #A", "#d", ".primary",
  ">> TextButton", "> TextButton", "> Frame", "Instance", "TextButton::UICorner"}
local rules = {}
for i, s in ipairs(sels) do rules[i] = rule(s, {}) end
local o = {}
for i, s in ipairs(sels) do
  for _, r in ipairs(rules) do r:SetProperties({}) end
  rules[i]:SetProperties({Rotation = i})
  o[#o + 1] = s .. " " .. d:GetStyled("Rotation") .. " " .. a:GetStyled("Rotation") .. " " .. holder:GetStyled("Rotation")
end
return table.concat(o, "\n")
"###));
    assert_eq!(
        out,
        [
            "#Holder TextButton 0 0 0",
            "#Holder >> TextButton 2 0 0",
            "#Holder > Frame > TextButton 3 0 0",
            "Frame > TextButton 4 0 0",
            "ScreenGui >> TextButton 5 0 0",
            ".Primary.Big 6 0 0",
            ".Primary .Big 7 0 0",
            "TextButton#D 8 0 0",
            "#D.Primary 9 0 0",
            "GuiObject 10 10 10",
            "GuiButton 11 0 0",
            "TextButton:Hover 0 0 0",
            "TextButton:NonDefault 13 0 0",
            "Frame >> .Primary 14 0 0",
            "#SG >> #D 15 0 0",
            "#D, #A 16 16 0",
            "#d 0 0 0",
            ".primary 0 0 0",
            ">> TextButton 19 0 0",
            "> TextButton 0 0 0",
            "> Frame 0 0 21",
            "Instance 22 22 22",
            "TextButton::UICorner 0 0 0",
        ]
        .join("\n")
    );
}

#[test]
fn style_cascade_priority_tokens_derives_and_set_values() {
    let (lua, _ctx, _) = runtime();
    let out = eval(&lua, &format!("{TREE}{}", r###"
local o = {}
local function add(...) local t = table.pack(...) for i = 1, t.n do t[i] = tostring(t[i]) end o[#o + 1] = table.concat(t, " ") end
-- Later rules win at equal priority; a higher priority wins over order.
local z = Instance.new("TextLabel"); z.Name = "Z"; z.Parent = sg; z:AddTag("T")
rule("#Z", {TextSize = 11}); rule(".T", {TextSize = 22}); local last = rule("TextLabel", {TextSize = 33})
add("order", z:GetStyled("TextSize"))
last.Priority = -1
add("priority", z:GetStyled("TextSize"))
-- Tokens come from the sheet's attributes or a derived sheet's.
-- A sheet outside the DataModel does nothing (checked: its rules, tokens and derives).
local loose = Instance.new("StyleSheet"); loose:SetAttribute("Loose", 6); rule("TextLabel", {LayoutOrder = 9}, loose)
local looseDerive = Instance.new("StyleDerive"); looseDerive.StyleSheet = loose; looseDerive.Parent = sheet
rule("TextLabel", {Rotation = "$Loose"})
add("loose", z:GetStyled("LayoutOrder"), z:GetStyled("Rotation"))
local tokens = Instance.new("StyleSheet"); tokens:SetAttribute("Chip", Color3.new(0, 0, 0.5))
tokens.Parent = game:GetService("ReplicatedStorage")
local derive = Instance.new("StyleDerive"); derive.StyleSheet = tokens; derive.Parent = sheet
sheet:SetAttribute("Trans", 0.4)
rule("TextLabel", {TextColor3 = "$Chip", BackgroundTransparency = "$Trans", TextStrokeColor3 = "$Missing"})
add("tokens", z:GetStyled("TextColor3"), string.format("%.3f", z:GetStyled("BackgroundTransparency")), z:GetStyled("TextStrokeColor3"))
-- Derived sheets' rules come first, so the sheet's own rule wins.
rule("Frame", {BorderSizePixel = 77, LayoutOrder = 4}, tokens)
rule("Frame", {LayoutOrder = 5})
add("derive", a:GetStyled("BorderSizePixel"), a:GetStyled("LayoutOrder"))
-- Nested rules: no combinator merges with what the parent matched (a child class replaces
-- the parent's), so only Holder's own TextSize rule would apply here.
local outer = rule("#Holder", {})
rule("TextButton", {TextSize = 44}, outer)
rule("> Frame", {ZIndex = 6}, outer)
add("nested", d:GetStyled("TextSize"), a:GetStyled("ZIndex"), holder:GetStyled("ZIndex"))
-- A value that differs from the default is not styled; back at the default it is again.
rule("Frame", {BackgroundColor3 = Color3.new(1, 0, 0)})
local e = Instance.new("Frame"); e.BackgroundColor3 = Color3.new(0, 0, 1); e.Parent = holder
add("set", e:GetStyled("BackgroundColor3"), e.BackgroundColor3)
e.BackgroundColor3 = Color3.fromRGB(163, 162, 165)
add("default again", e:GetStyled("BackgroundColor3"), e.BackgroundColor3)
-- Name is not styled, unknown properties are errors, Transparency is BackgroundTransparency.
rule("Frame", {Name = "Renamed", Visible = false, Transparency = 0.5})
add("misc", a.Name, a:GetStyled("Name"), a:GetStyled("Visible"), a.Visible, a:GetStyled("BackgroundTransparency"))
add(pcall(function() return a:GetStyled("Bogus") end))
add(pcall(function() return a:GetStyled() end))
-- A link styles its parent and the parent's descendants only.
local inner = Instance.new("Frame"); inner.Parent = a
local s2 = Instance.new("StyleSheet"); s2.Parent = game:GetService("ReplicatedStorage"); rule("Frame", {BorderSizePixel = 33}, s2)
local l2 = Instance.new("StyleLink"); l2.StyleSheet = s2; l2.Parent = a
add("scope", holder:GetStyled("BorderSizePixel"), a:GetStyled("BorderSizePixel"), inner:GetStyled("BorderSizePixel"))
return table.concat(o, "\n")
"###));
    assert_eq!(
        out,
        [
            "order 33",
            "priority 22",
            "loose 0 0",
            "tokens 0, 0, 0.5 0.400 0, 0, 0",
            "derive 77 5",
            "nested 8 6 1",
            "set 0, 0, 1 0, 0, 1",
            "default again 1, 0, 0 0.639216, 0.635294, 0.647059",
            "misc A A false true 0.5",
            "false GetStyled(): No such property named `Bogus`",
            "false Argument 1 missing or nil",
            "scope 77 33 33",
        ]
        .join("\n")
    );
}

fn gui_entry(frame: &Json, name: &str) -> Json {
    frame["gui"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["name"] == name)
        .cloned()
        .unwrap_or_else(|| panic!("no {name} in {frame}"))
}

#[test]
fn renderer_draws_styled_values_and_styled_corners() {
    let (lua, ctx, _) = runtime();
    lua.load(r###"
local sheet = Instance.new("StyleSheet"); sheet.Parent = game:GetService("ReplicatedStorage")
local tokens = Instance.new("StyleSheet"); tokens:SetAttribute("Chip", Color3.new(0, 0, 0)); tokens.Parent = sheet
local derive = Instance.new("StyleDerive"); derive.StyleSheet = tokens; derive.Parent = sheet
local function rule(sel, props) local r = Instance.new("StyleRule"); r.Selector = sel; r:SetProperties(props); r.Parent = sheet end
rule(".InfoChip", {BackgroundColor3 = "$Chip", BackgroundTransparency = 0.5, Size = UDim2.fromOffset(120, 40)})
rule(".RoundedPill::UICorner", {CornerRadius = UDim.new(0.5, 0)})
local sg = Instance.new("ScreenGui"); sg.Parent = game:GetService("Players").tester.PlayerGui
local link = Instance.new("StyleLink"); link.StyleSheet = sheet; link.Parent = sg
local chip = Instance.new("Frame"); chip.Name = "Chip"; chip:AddTag("InfoChip"); chip:AddTag("RoundedPill"); chip.Parent = sg
local plain = Instance.new("Frame"); plain.Name = "Plain"; plain.Size = UDim2.fromOffset(10, 10); plain.Parent = sg
"###)
    .exec()
    .unwrap();
    let frame = gui::render_view(&ctx, false).unwrap();
    let chip = gui_entry(&frame, "Chip");
    assert_eq!(chip["background"], json!({"$color3":[0.0,0.0,0.0]}), "{chip}");
    assert_eq!(chip["backgroundTransparency"], json!(0.5));
    assert_eq!(chip["box"][2], json!(120.0));
    assert_eq!(chip["box"][3], json!(40.0));
    assert_eq!(chip["cornerRadius"], json!(20.0));
    let plain = gui_entry(&frame, "Plain");
    assert_ne!(plain["background"], json!({"$color3":[0.0,0.0,0.0]}));
    assert!(plain.get("cornerRadius").is_none());
    // Lua reads stay unstyled, as on Roblox.
    let read: String = lua
        .load("local c = game:GetService('Players').tester.PlayerGui.ScreenGui.Chip return tostring(c.BackgroundTransparency) .. ' ' .. tostring(c.Size)")
        .eval()
        .unwrap();
    assert_eq!(read, "0 {0, 0}, {0, 0}");
    // A value set by a script beats the style in the drawing too.
    lua.load("game:GetService('Players').tester.PlayerGui.ScreenGui.Chip.BackgroundTransparency = 0.2").exec().unwrap();
    let frame = gui::render_view(&ctx, false).unwrap();
    let chip = gui_entry(&frame, "Chip");
    let transparency = chip["backgroundTransparency"].as_f64().unwrap();
    assert!((transparency - 0.2).abs() < 1e-6, "{chip}");
}
