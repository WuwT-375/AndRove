use super::*;
use serde_json::json;
use std::{cell::RefCell, rc::Rc};

fn snapshot() -> WorldRef {
    let data = json!({"version":1,"sequence":7,"local_player":"player","display":{"size":[800,600],"device_insets":[0,24,0,0],"core_insets":[0,24,0,0]},
    "nodes":[
        {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{}},
        {"id":"player","class_name":"Player","name":"tester","parent":"game","properties":{"DisplayName":"Tester"}},
        {"id":"pg","class_name":"PlayerGui","name":"PlayerGui","parent":"player","properties":{}},
        {"id":"screen","class_name":"ScreenGui","name":"ScreenGui","parent":"pg","properties":{}},
        {"id":"frame","class_name":"Frame","name":"Panel","parent":"screen","properties":{
            "Position":{"$udim2":[{"$udim":[0.5,0]},{"$udim":[0.5,0]}]},
            "Size":{"$udim2":[{"$udim":[0,200]},{"$udim":[0,100]}]},
            "AnchorPoint":{"$vector2":[0.5,0.5]},"Visible":true,"BackgroundTransparency":0.25}}
    ]});
    Rc::new(RefCell::new(
        world::World::from_snapshot(&data, None).unwrap(),
    ))
}

#[test]
fn touch_world_hit_excludes_visible_panels_only() {
    let ctx=snapshot();
    assert!(touch_hits_gui(&ctx,[400.,310.]));
    assert!(!touch_hits_gui(&ctx,[40.,60.]));
    ctx.borrow_mut().nodes.get_mut("frame").unwrap().local_overrides
        .insert("Visible".into(),json!(false));
    assert!(!touch_hits_gui(&ctx,[400.,310.]));
}

#[test]
fn terrain_and_player_projection_follow_topology_and_missing_services() {
    let ctx = snapshot();
    let first = render(&ctx).unwrap();
    assert_eq!(first["players"], json!([{"name":"tester","displayName":"Tester","local":true}]));
    assert_eq!(first["terrainUnsupported"], false);
    let delta = json!({"version":1,"delta":true,"sequence":9,"actions":[
        {"kind":"create","sequence":8,"node":{"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{}}},
        {"kind":"create","sequence":9,"node":{"id":"ground","class_name":"Terrain","name":"Terrain","parent":"ws","properties":{}}}
    ]});
    ctx.borrow_mut().apply_delta(&delta, None).unwrap();
    ctx.borrow_mut().services.insert("Workspace".into(), "ws".into());
    let terrain = render(&ctx).unwrap();
    assert_eq!(terrain["players"], first["players"]);
    assert_eq!(terrain["terrainUnsupported"], true);
    assert_eq!(terrain["parts"], json!([]));
    let delta = json!({"version":1,"delta":true,"sequence":10,"actions":[
        {"kind":"destroy","sequence":10,"id":"ground"}
    ]});
    ctx.borrow_mut().apply_delta(&delta, None).unwrap();
    assert_eq!(render(&ctx).unwrap()["terrainUnsupported"], false);
}

#[test]
fn a_late_unregistered_core_gui_appears_in_receipt_order_and_retires() {
    let ctx = snapshot();
    assert_eq!(display_roots(&ctx), ["pg"]);
    let delta = json!({"version":1,"delta":true,"sequence":9,"actions":[
        {"kind":"create","sequence":8,"node":{"id":"z","class_name":"CoreGui","name":"CoreGui","parent":"game","properties":{}}},
        {"kind":"create","sequence":9,"node":{"id":"a","class_name":"CoreGui","name":"CoreGui","parent":"game","properties":{}}}
    ]});
    ctx.borrow_mut().apply_delta(&delta, None).unwrap();
    ctx.borrow_mut().services.remove("CoreGui");
    assert_eq!(display_roots(&ctx), ["pg", "z"]);
    let delta = json!({"version":1,"delta":true,"sequence":10,"actions":[
        {"kind":"destroy","sequence":10,"id":"z"}
    ]});
    ctx.borrow_mut().apply_delta(&delta, None).unwrap();
    assert_eq!(display_roots(&ctx), ["pg", "a"]);
}

#[test]
fn desktop_gui_exposes_ten_foot_query_without_inferring_it_from_viewport_size() {
    let lua = mlua::Lua::new();
    let data = json!({"version":1,"sequence":0,"display":{"size":[3840,2160]},
        "services":{"GuiService":"gui"},"nodes":[
            {"id":"game","class_name":"DataModel","name":"game"},
            {"id":"gui","class_name":"GuiService","name":"GuiService","parent":"game"}
        ]});
    let ctx = Rc::new(RefCell::new(world::World::from_snapshot(&data, None).unwrap()));
    world::install(&lua, &ctx).unwrap();
    install(&lua, &ctx).unwrap();
    assert!(!lua.load("return game:GetService('GuiService'):IsTenFootInterface()")
        .eval::<bool>().unwrap());
    assert!(is_ten_foot_interface(&lua, &ctx, "game", mlua::MultiValue::new()).is_err());
}

fn size_frame_for_layout(ctx: &WorldRef, lua: &mlua::Lua) {
    super::super::signals::install(lua, ctx).unwrap();
    world::set_property(
        lua,
        ctx,
        "frame",
        "Size",
        json!({"$udim2":[{"$udim":[0,100]},{"$udim":[0,100]}]}),
    )
    .unwrap();
    // Keep the authored top-left at x=300 while the centered frame shrinks
    // from 200 px to 100 px; its y center stays fixed in the safe area.
    world::set_property(
        lua,
        ctx,
        "frame",
        "Position",
        json!({"$udim2":[{"$udim":[0,350]},{"$udim":[0.5,0]}]}),
    )
    .unwrap();
}

#[test]
fn screen_gui_uses_snapshot_viewport_and_insets() {
    let ctx = snapshot();
    let d = display(&ctx);
    let mut cache = HashMap::new();
    let b = box_for(&ctx, "screen", &d, &mut cache, &mut HashSet::new(), 0).unwrap();
    assert_eq!([b.x, b.y, b.w, b.h], [0., 0., 800., 576.]);
}

#[test]
fn udim2_anchor_and_scale_project_to_expected_box() {
    let ctx = snapshot();
    let d = display(&ctx);
    let mut cache = HashMap::new();
    let b = box_for(&ctx, "frame", &d, &mut cache, &mut HashSet::new(), 0).unwrap();
    assert_eq!([b.x, b.y, b.w, b.h], [300., 238., 200., 100.]);
}

#[test]
fn animated_image_projects_selected_asset_without_overwriting_label() -> mlua::Result<()> {
    let ctx=snapshot();
    ctx.borrow_mut().snapshot["client_api"]=json!({"animatedImages":{"42":{
        "Frames":["A","B"],"FrameImages":{"A":"rbxassetid://101","B":"rbxassetid://102"},
        "DefaultClip":"Walk","Clips":{"Walk":[{"FrameName":"A","Duration":0.25},{"FrameName":"B","Duration":0.5}]}
    }}});
    let lua=mlua::Lua::new();
    crate::rust_host::install_bindings(&lua,&ctx)?;
    lua.globals().set("panel",world::instance(&lua,&ctx,"frame")?)?;
    lua.load(r#"
        label=Instance.new("ImageLabel",panel)
        label.Size=UDim2.fromOffset(48,48)
        label.Image="rbxassetid://99"
        p=Instance.new("AnimationPlayer",label)
        p.AnimationContent=Content.fromAssetId(42)
        assert(p:GetParameter("Clip")=="Walk")
        p:Play()
    "#).exec()?;
    let check=|expected:&str| -> mlua::Result<()> {
        crate::rust_host::playback::step(&lua,&ctx,0.)?;
        let frame=render(&ctx)?;
        let label=frame["gui"].as_array().unwrap().iter().find(|g|g["class"]=="ImageLabel")
            .unwrap_or_else(|| panic!("missing image: {}",frame["gui"]));
        assert_eq!(label["image"],expected);
        Ok(())
    };
    check("rbxassetid://101")?;
    lua.load(r#"
        p:SetParameter("CurrentFrame",2)
        assert(p:GetParameter("CurrentFrame")==2 and p.TimePosition==.25)
        assert(not pcall(p.SetParameter,p,"CurrentFrame",3))
        p:Pause()
    "#).exec()?;
    check("rbxassetid://102")?;
    lua.load("assert(label.Image=='rbxassetid://99'); p:Destroy()").exec()?;
    check("rbxassetid://99")
}

#[test]
fn render_keeps_v2_schema_and_projects_gui_player() {
    let ctx = snapshot();
    let frame = render(&ctx).unwrap();
    assert_eq!(frame["version"], 2);
    assert_eq!(frame["sequence"], 7);
    assert_eq!(frame["viewport"], json!([800, 600]));
    assert_eq!(frame["players"][0]["name"], "tester");
    assert_eq!(frame["gui"][0]["box"], json!([300., 238., 200., 100., 0.]));
}

#[test]
fn automatic_sizing_keeps_authored_minimum_for_empty_content() {
    let ctx = snapshot();
    let lua = mlua::Lua::new();
    super::super::signals::install(&lua, &ctx).unwrap();
    world::set_property(
        &lua,
        &ctx,
        "frame",
        "AutomaticSize",
        json!({"$enum":{"type":"AutomaticSize","value":2}}),
    )
    .unwrap();
    let d = display(&ctx);
    let mut cache = HashMap::new();
    let b = box_for(&ctx, "frame", &d, &mut cache, &mut HashSet::new(), 0).unwrap();
    assert_eq!([b.x, b.y, b.w, b.h], [300., 238., 200., 100.]);
}

#[test]
fn rich_text_decodes_entities_and_keeps_nested_unicode_runs() {
    let (text, runs) = rich_text("a&amp;<b>猫 e\u{301}</b><br/>z").unwrap();
    assert_eq!(text, "a&猫 e\u{301}\nz");
    assert_eq!(runs[1]["text"], "猫 e\u{301}");
    assert_eq!(runs[1]["style"]["weight"], 700);
}

#[test]
fn rich_text_links_and_lowercase_parse_like_0751() {
    // Adopt Me's play screen: a link inside a styled font span.
    let (text, runs) = rich_text(
        r##"agree to <font color="#6ca2f2"><b><u><a href="terms_of_service">Terms</a></u></b></font>"##,
    )
    .unwrap();
    assert_eq!(text, "agree to Terms");
    assert_eq!(runs[1]["text"], "Terms");
    assert_eq!(runs[1]["style"]["weight"], 700);
    assert_eq!(runs[1]["style"]["underline"], true);
    let (text, _) = rich_text("<lowercase>ABC</lowercase> <lc>Dé</lc>").unwrap();
    assert_eq!(text, "abc dé");
}

#[test]
fn malformed_rich_text_is_not_interpreted_as_markup() {
    assert!(rich_text("<b>open").is_none());
    assert!(rich_text("<font color=red>x</font>").is_none());
}

#[test]
fn ui_list_layout_places_children_in_stable_name_order() {
    let ctx = snapshot();
    let lua = mlua::Lua::new();
    size_frame_for_layout(&ctx, &lua);
    let make_size = json!({"$udim2":[{"$udim":[0,20]},{"$udim":[0,10]}]});
    let delta = json!({"version":1,"delta":true,"sequence":10,"actions":[
        {"kind":"create","sequence":8,"node":{"id":"list","class_name":"UIListLayout","name":"List","parent":"frame","properties":{"FillDirection":{"$enum":{"type":"FillDirection","value":1}},"SortOrder":{"$enum":{"type":"SortOrder","value":0}},"HorizontalAlignment":{"$enum":{"type":"HorizontalAlignment","value":1}},"VerticalAlignment":{"$enum":{"type":"VerticalAlignment","value":1}},"Padding":{"$udim":[0,0]},"Wraps":false}}},
        {"kind":"create","sequence":9,"node":{"id":"a","class_name":"Frame","name":"A","parent":"frame","properties":{"Size":make_size,"Position":{"$udim2":[{"$udim":[0,0]},{"$udim":[0,0]}]},"AnchorPoint":{"$vector2":[0,0]},"Visible":true}}},
        {"kind":"create","sequence":10,"node":{"id":"b","class_name":"Frame","name":"B","parent":"frame","properties":{"Size":make_size,"Position":{"$udim2":[{"$udim":[0,0]},{"$udim":[0,0]}]},"AnchorPoint":{"$vector2":[0,0]},"Visible":true}}}
    ]});
    ctx.borrow_mut().apply_delta(&delta, None).unwrap();
    assert_eq!(layout_bounds(&ctx, "a").unwrap()[..2], [300., 238.]);
    assert_eq!(layout_bounds(&ctx, "b").unwrap()[..2], [300., 248.]);
}

#[test]
fn absolute_boxes_are_reused_until_something_changes() {
    let ctx = snapshot();
    let lua = mlua::Lua::new();
    size_frame_for_layout(&ctx, &lua);
    let make_size = json!({"$udim2":[{"$udim":[0,20]},{"$udim":[0,10]}]});
    let delta = json!({"version":1,"delta":true,"sequence":10,"actions":[
        {"kind":"create","sequence":8,"node":{"id":"list","class_name":"UIListLayout","name":"List","parent":"frame","properties":{"FillDirection":{"$enum":{"type":"FillDirection","value":1}},"SortOrder":{"$enum":{"type":"SortOrder","value":0}},"HorizontalAlignment":{"$enum":{"type":"HorizontalAlignment","value":1}},"VerticalAlignment":{"$enum":{"type":"VerticalAlignment","value":1}},"Padding":{"$udim":[0,0]},"Wraps":false}}},
        {"kind":"create","sequence":9,"node":{"id":"a","class_name":"Frame","name":"A","parent":"frame","properties":{"Size":make_size,"Position":{"$udim2":[{"$udim":[0,0]},{"$udim":[0,0]}]},"AnchorPoint":{"$vector2":[0,0]},"Visible":true}}},
        {"kind":"create","sequence":10,"node":{"id":"b","class_name":"Frame","name":"B","parent":"frame","properties":{"Size":make_size,"Position":{"$udim2":[{"$udim":[0,0]},{"$udim":[0,0]}]},"AnchorPoint":{"$vector2":[0,0]},"Visible":true}}}
    ]});
    ctx.borrow_mut().apply_delta(&delta, None).unwrap();
    assert_eq!(super::absolute_box(&ctx, "a").y, 238.);
    assert_eq!(super::absolute_box(&ctx, "b").y, 248.);
    // A taller A moves B down on the very next read.
    let taller = json!({"$udim2":[{"$udim":[0,20]},{"$udim":[0,30]}]});
    world::set_engine_property(&ctx, "a", "Size", taller, None).unwrap();
    assert_eq!(super::absolute_box(&ctx, "b").y, 268.);
    assert_eq!(super::absolute_box(&ctx, "a").h, 30.);
}

#[test]
fn ui_grid_layout_uses_cell_stride_and_alignment() {
    let ctx = snapshot();
    let lua = mlua::Lua::new();
    size_frame_for_layout(&ctx, &lua);
    let cell = json!({"$udim2":[{"$udim":[0,20]},{"$udim":[0,10]}]});
    let padding = json!({"$udim2":[{"$udim":[0,5]},{"$udim":[0,5]}]});
    let child_size = json!({"$udim2":[{"$udim":[0,5]},{"$udim":[0,5]}]});
    let delta = json!({"version":1,"delta":true,"sequence":10,"actions":[
        {"kind":"create","sequence":8,"node":{"id":"grid","class_name":"UIGridLayout","name":"Grid","parent":"frame","properties":{"CellSize":cell,"CellPadding":padding,"FillDirection":{"$enum":{"type":"FillDirection","value":0}},"SortOrder":{"$enum":{"type":"SortOrder","value":0}},"HorizontalAlignment":{"$enum":{"type":"HorizontalAlignment","value":1}},"VerticalAlignment":{"$enum":{"type":"VerticalAlignment","value":1}},"StartCorner":{"$enum":{"type":"StartCorner","value":0}},"FillDirectionMaxCells":0}}},
        {"kind":"create","sequence":9,"node":{"id":"a","class_name":"Frame","name":"A","parent":"frame","properties":{"Size":child_size,"Position":{"$udim2":[{"$udim":[0,0]},{"$udim":[0,0]}]},"AnchorPoint":{"$vector2":[0,0]},"Visible":true}}},
        {"kind":"create","sequence":10,"node":{"id":"b","class_name":"Frame","name":"B","parent":"frame","properties":{"Size":child_size,"Position":{"$udim2":[{"$udim":[0,0]},{"$udim":[0,0]}]},"AnchorPoint":{"$vector2":[0,0]},"Visible":true}}}
    ]});
    ctx.borrow_mut().apply_delta(&delta, None).unwrap();
    assert_eq!(
        layout_bounds(&ctx, "a").unwrap(),
        [300., 238., 20., 10., 0.]
    );
    assert_eq!(
        layout_bounds(&ctx, "b").unwrap(),
        [325., 238., 20., 10., 0.]
    );
}

#[test]
fn ui_list_fill_flex_distributes_main_axis_space() {
    let ctx = snapshot();
    let lua = mlua::Lua::new();
    size_frame_for_layout(&ctx, &lua);
    let size = json!({"$udim2":[{"$udim":[0,20]},{"$udim":[0,10]}]});
    let delta = json!({"version":1,"delta":true,"sequence":10,"actions":[
        {"kind":"create","sequence":8,"node":{"id":"list","class_name":"UIListLayout","name":"List","parent":"frame","properties":{"FillDirection":{"$enum":{"type":"FillDirection","value":1}},"VerticalFlex":{"$enum":{"type":"UIFlexAlignment","value":1}},"SortOrder":{"$enum":{"type":"SortOrder","value":0}},"HorizontalAlignment":{"$enum":{"type":"HorizontalAlignment","value":1}},"VerticalAlignment":{"$enum":{"type":"VerticalAlignment","value":1}},"Padding":{"$udim":[0,0]},"Wraps":false}}},
        {"kind":"create","sequence":9,"node":{"id":"a","class_name":"Frame","name":"A","parent":"frame","properties":{"Size":size,"Position":{"$udim2":[{"$udim":[0,0]},{"$udim":[0,0]}]},"AnchorPoint":{"$vector2":[0,0]},"Visible":true}}},
        {"kind":"create","sequence":10,"node":{"id":"b","class_name":"Frame","name":"B","parent":"frame","properties":{"Size":size,"Position":{"$udim2":[{"$udim":[0,0]},{"$udim":[0,0]}]},"AnchorPoint":{"$vector2":[0,0]},"Visible":true}}}
    ]});
    ctx.borrow_mut().apply_delta(&delta, None).unwrap();
    assert_eq!(
        layout_bounds(&ctx, "frame").unwrap(),
        [300., 238., 100., 100., 0.]
    );
    assert_eq!(
        enum_value(&prop(&ctx, "list", "VerticalFlex", Json::Null)),
        Some(1)
    );
    assert_eq!(
        enum_value(&prop(&ctx, "list", "FillDirection", Json::Null)),
        Some(1)
    );
    assert!(component(&ctx, "a", "UIFlexItem").is_none());
    assert!(component(&ctx, "b", "UIFlexItem").is_none());
    let a = layout_bounds(&ctx, "a").unwrap();
    let b = layout_bounds(&ctx, "b").unwrap();
    assert_eq!(a[3], 50.);
    assert_eq!(b[3], 50.);
    assert_eq!(b[1], 288.);
}

#[test]
fn scrolling_frame_applies_pixel_delta_and_clamps_enabled_axis() {
    let ctx = snapshot();
    let delta = json!({"version":1,"delta":true,"sequence":8,"actions":[
        {"kind":"create","sequence":8,"node":{"id":"scroll","class_name":"ScrollingFrame","name":"Scroll","parent":"screen","properties":{
            "Position":{"$udim2":[{"$udim":[0,0]},{"$udim":[0,0]}]},
            "Size":{"$udim2":[{"$udim":[0,100]},{"$udim":[0,100]}]},
            "CanvasSize":{"$udim2":[{"$udim":[0,300]},{"$udim":[0,200]}]},
            "ScrollingDirection":{"$enum":{"type":"ScrollingDirection","name":"X","value":1}},
            "CanvasPosition":{"$vector2":[0,0]}
        }}}
    ]});
    ctx.borrow_mut().apply_delta(&delta, None).unwrap();

    assert_eq!(scroll_by(&ctx, "scroll", [500., 60.]).unwrap(), [200., 0.]);
    assert_eq!(
        vector2(&prop(
            &ctx,
            "scroll",
            "CanvasPosition",
            json!({"$vector2":[0,0]})
        )),
        Some([200., 0.])
    );
    assert_eq!(scroll_by(&ctx, "scroll", [50., 0.]).unwrap(), [0., 0.]);
}

fn setup_lua_gui_world() -> (
    mlua::Lua,
    WorldRef,
    super::super::scheduler::SchedulerRef,
) {
    let lua = mlua::Lua::new();
    let data = json!({
        "version": 1,
        "sequence": 1,
        "local_player": "player",
        "display": {"size": [800, 600], "device_insets": [0, 0, 0, 0], "core_insets": [0, 0, 0, 0]},
        "services": {
            "Players": "players",
            "CoreGui": "core_gui",
            "StarterGui": "starter_gui",
            "UserInputService": "uis"
        },
        "nodes": [
            {"id": "game", "class_name": "DataModel", "name": "game", "parent": null, "properties": {}},
            {"id": "players", "class_name": "Players", "name": "Players", "parent": "game", "properties": {}},
            {"id": "player", "class_name": "Player", "name": "tester", "parent": "players", "properties": {"DisplayName": "Tester"}},
            {"id": "pg", "class_name": "PlayerGui", "name": "PlayerGui", "parent": "player", "properties": {}},
            {"id": "core_gui", "class_name": "CoreGui", "name": "CoreGui", "parent": "game", "properties": {}},
            {"id": "starter_gui", "class_name": "StarterGui", "name": "StarterGui", "parent": "game", "properties": {}},
            {"id": "uis", "class_name": "UserInputService", "name": "UserInputService", "parent": "game", "properties": {}}
        ]
    });
    let ctx = Rc::new(RefCell::new(
        world::World::from_snapshot(&data, None).unwrap(),
    ));
    let scheduler = Rc::new(RefCell::new(super::super::scheduler::Scheduler::new()));
    super::super::scheduler::install(&lua, &scheduler).unwrap();
    super::super::errors::install(&lua).unwrap();
    super::super::enums::install(&lua).unwrap();
    super::super::numeric::install(&lua).unwrap();
    super::super::value_types::install(&lua).unwrap();
    world::install(&lua, &ctx).unwrap();
    super::super::misc_values::install(&lua, &ctx).unwrap();
    super::super::input::install(&lua, &ctx).unwrap();
    install(&lua, &ctx).unwrap();
    (lua, ctx, scheduler)
}

const SCROLL_SETUP: &str = r#"
    local pg = game:GetService("Players").tester.PlayerGui
    screen=Instance.new("ScreenGui",pg)
    function scroller(parent, direction)
        local s=Instance.new("ScrollingFrame")
        s.Size=UDim2.fromOffset(100,100)
        s.CanvasSize=UDim2.fromOffset(1000,1000)
        s.ScrollBarThickness=0
        s.ScrollingDirection=direction
        s.Parent=parent
        return s
    end
    outer=scroller(screen,Enum.ScrollingDirection.Y)
    inner=scroller(outer,Enum.ScrollingDirection.X)
    item=Instance.new("TextButton",inner)
"#;
fn scroll_input(lua: &mlua::Lua, ctx: &WorldRef, mut event: Json) -> mlua::Result<()> {
    let item = lua.globals().get::<mlua::Value>("item")?;
    event["id"] = json!(world::instance_id(&item).unwrap());
    crate::ui_server::validate_request("/api/runtime/gui", event.clone()).unwrap();
    super::super::input::action(lua, ctx, &event)
}

#[test]
fn scrollers_coast_on_their_own_axes_and_reset_independently() -> mlua::Result<()> {
    let (lua, ctx, sched) = setup_lua_gui_world();
    lua.load(SCROLL_SETUP).exec()?;
    lua.load(
        r#"
        assert(outer:GetScrollVelocity()==Vector2.zero and inner:GetScrollVelocity()==Vector2.zero)
        changes=0
        inner:GetPropertyChangedSignal("CanvasPosition"):Connect(function() changes+=1 end)
    "#,
    )
    .exec()?;
    scroll_input(&lua, &ctx, json!({"kind":"scroll","delta":[40,75]}))?;
    lua.load(
        r#"
        assert(outer.CanvasPosition==Vector2.new(0,75) and inner.CanvasPosition==Vector2.new(40,0))
        assert(outer:GetScrollVelocity()==Vector2.zero and inner:GetScrollVelocity()==Vector2.zero)
    "#,
    )
    .exec()?;
    scroll_input(
        &lua,
        &ctx,
        json!({"kind":"scroll_release","velocity":[375,750]}),
    )?;
    lua.load(
        r#"
        assert(inner:GetScrollVelocity()==Vector2.new(375,0))
        assert(outer:GetScrollVelocity()==Vector2.new(0,750))
        assert(outer.CanvasPosition.Y==75 and inner.CanvasPosition.X==40)
    "#,
    )
    .exec()?;
    momentum::tick(&lua, &ctx, 0.1)?;
    lua.load(
        r#"
        assert(inner.CanvasPosition.X>66 and inner.CanvasPosition.X<67)
        assert(outer.CanvasPosition.Y>127 and outer.CanvasPosition.Y<128)
        assert(inner:GetScrollVelocity().X>0 and inner:GetScrollVelocity().X<375)
        assert(outer:ResetScrollVelocity()==nil)
        assert(outer:GetScrollVelocity()==Vector2.zero)
        old=outer.CanvasPosition.Y
    "#,
    )
    .exec()?;
    momentum::tick(&lua, &ctx, 2.)?;
    lua.load(
        r#"
        assert(outer.CanvasPosition.Y==old)
        assert(inner:GetScrollVelocity()==Vector2.zero)
        assert(math.abs(inner.CanvasPosition.X-(40+370/7.5))<1e-4)
    "#,
    )
    .exec()?;
    scroll_input(
        &lua,
        &ctx,
        json!({"kind":"wheel","steps":-1,"position":[20,10],"delta":[10,0]}),
    )?;
    for _ in 0..3 {
        let step = super::super::scheduler::step(
            &lua,
            &sched,
            std::time::Instant::now(),
            std::time::Duration::from_millis(100),
        );
        assert!(step.errors.is_empty(), "{:?}", step.errors);
    }
    lua.load(
        "assert(changes==4,tostring(changes));assert(inner:GetScrollVelocity()==Vector2.zero)",
    )
    .exec()?;
    Ok(())
}

#[test]
fn coasting_is_independent_of_frame_rate_and_ends_at_edges() -> mlua::Result<()> {
    let (lua, ctx, _) = setup_lua_gui_world();
    lua.load(SCROLL_SETUP).exec()?;
    let release = || {
        scroll_input(
            &lua,
            &ctx,
            json!({"kind":"scroll_release","velocity":[1500,-1000]}),
        )
    };
    release()?;
    momentum::tick(&lua, &ctx, 0.2)?;
    lua.load(
        r#"
        assert(outer:GetScrollVelocity()==Vector2.zero)
        saved=inner.CanvasPosition.X
        assert(saved>100)
        inner.CanvasPosition=Vector2.zero
    "#,
    )
    .exec()?;
    release()?;
    for _ in 0..12 {
        momentum::tick(&lua, &ctx, 1. / 60.)?;
    }
    lua.load(
        r#"
        assert(math.abs(saved-inner.CanvasPosition.X)<.001)
        inner.CanvasPosition=Vector2.new(880,0)
    "#,
    )
    .exec()?;
    release()?;
    momentum::tick(&lua, &ctx, 0.1)?;
    lua.load("assert(inner.CanvasPosition.X==900 and inner:GetScrollVelocity()==Vector2.zero)")
        .exec()?;
    release()?;
    lua.load("assert(inner:GetScrollVelocity()==Vector2.zero);inner.CanvasPosition=Vector2.zero")
        .exec()?;
    release()?;
    scroll_input(&lua, &ctx, json!({"kind":"scroll","delta":[0,0]}))?;
    lua.load("assert(inner:GetScrollVelocity()==Vector2.zero)")
        .exec()?;
    release()?;
    lua.load("inner.ScrollingEnabled=false").exec()?;
    momentum::tick(&lua, &ctx, 0.1)?;
    lua.load("assert(inner:GetScrollVelocity()==Vector2.zero);inner.ScrollingEnabled=true")
        .exec()?;
    release()?;
    lua.load("screen.Enabled=false").exec()?;
    momentum::tick(&lua, &ctx, 0.1)?;
    assert!(release().is_err());
    lua.load("assert(inner:GetScrollVelocity()==Vector2.zero);screen.Enabled=true")
        .exec()?;
    release()?;
    lua.load("inner:Destroy()").exec()?;
    momentum::tick(&lua, &ctx, 0.1)?;
    Ok(())
}

#[test]
fn only_bounded_axis_pairs_enter_scroll_momentum() -> mlua::Result<()> {
    let (lua, ctx, _) = setup_lua_gui_world();
    lua.load(SCROLL_SETUP).exec()?;
    let id = world::instance_id(&lua.globals().get::<mlua::Value>("item")?).unwrap();
    for val in [
        json!([1]),
        json!([9000, 1]),
        json!([0, -8193]),
        json!(["x", 1]),
        json!([0, 0, 1]),
        Json::Null,
    ] {
        let event = json!({"kind":"scroll_release","velocity":val,"id":id});
        assert!(crate::ui_server::validate_request("/api/runtime/gui", event.clone()).is_err());
        assert!(super::super::input::action(&lua, &ctx, &event).is_err());
    }
    lua.load("assert(inner:GetScrollVelocity()==Vector2.zero)")
        .exec()?;
    Ok(())
}

#[test]
fn content_text_follows_visible_text_without_mutating_source_or_signaling_style_only_edits(
) -> mlua::Result<()> {
    let (lua, ctx, sched) = setup_lua_gui_world();
    lua.load(
        r#"
        task.spawn(function()
        local pg=game:GetService("Players").tester.PlayerGui
        local screen=Instance.new("ScreenGui",pg)
        for _,cls in ipairs({"TextButton","TextBox","TextLabel"}) do
            local value=Instance.new(cls)
            assert(value.ContentText == value.Text,cls)
            value.Text = "<b>Rain &amp; snow</b><br/>猫"
            assert(value.ContentText == value.Text,cls..": "..value.ContentText)
            assert(not pcall(function() value.ContentText="bad" end))
            local count,changes=0,0
            value:GetPropertyChangedSignal("ContentText"):Connect(function()
                count+=1
                assert(type(value.ContentText)=="string")
            end)
            value.Changed:Connect(function(key)
                if key=="ContentText" then changes+=1 end
            end)
            value.RichText=true
            assert(value.ContentText=="Rain & snow\n猫",value.ContentText)
            value.Text = "<i>Rain &amp; snow</i><!-- <b>invisible</b> --><br />猫"
            task.wait()
            assert(count==1 and changes==1,cls..": only style changed: "..count.." / "..changes)
            value.Text="<uppercase>abc</uppercase>"
            task.wait()
            assert(value.ContentText=="ABC" and count==2 and changes==2)
            local copy=value:Clone()
            assert(copy.ContentText==value.ContentText)
            value.Text="<b>broken"
            assert(value.ContentText==value.Text)
            value.Text="<b>"..string.rep("a",5000).."</b>"
            assert(value.ContentText==string.rep("a",5000))
            value.Text="<b>fin<!-- hidden -->al</b>"
            assert(value.Text=="<b>fin<!-- hidden -->al</b>" and value.ContentText=="final")
            assert(copy.ContentText=="ABC")
            value.Size=UDim2.fromOffset(150,60)
            value.Parent=screen
        end
        textComplete=true
        end)
    "#,
    )
    .exec()?;
    let start = std::time::Instant::now();
    for step in 0..12 {
        let report = super::super::scheduler::step(
            &lua,
            &sched,
            start + std::time::Duration::from_millis(20 * step),
            std::time::Duration::from_millis(160),
        );
        assert!(report.errors.is_empty(), "{:?}", report.errors);
    }
    assert!(lua.globals().get::<bool>("textComplete")?);
    let frame = render_view(&ctx, false)?;
    assert_eq!(frame["gui"].as_array().unwrap().len(), 3);
    for g in frame["gui"].as_array().unwrap() {
        assert_eq!(g["text"], "<b>fin<!-- hidden -->al</b>");
        assert_eq!(g["contentText"], "final");
    }
    Ok(())
}

#[test]
fn get_gui_objects_at_position_sorts_display_order_zindex_behavior_and_creation_order() {
    let (lua, _ctx, _sched) = setup_lua_gui_world();
    lua.load(
        r#"
        local pg = game:GetService("Players").tester.PlayerGui
        local core = game:GetService("CoreGui")

        -- ScreenGui 1: DisplayOrder = 1, ZIndexBehavior = Sibling
        local sg_low = Instance.new("ScreenGui", pg)
        sg_low.Name = "LowScreen"
        sg_low.DisplayOrder = 1
        sg_low.ZIndexBehavior = Enum.ZIndexBehavior.Sibling
        assert(sg_low.ZIndexBehavior == Enum.ZIndexBehavior.Sibling)

        local branch_a = Instance.new("Frame", sg_low)
        branch_a.Name = "BranchA"
        branch_a.Position = UDim2.fromOffset(50, 50)
        branch_a.Size = UDim2.fromOffset(200, 200)
        branch_a.ZIndex = 1

        -- In Sibling mode, HighChildInA (ZIndex=99) is above BranchA, but STILL below BranchB (ZIndex=2)!
        local child_a = Instance.new("Frame", branch_a)
        child_a.Name = "HighChildInA"
        child_a.Position = UDim2.fromOffset(0, 0)
        child_a.Size = UDim2.fromOffset(200, 200)
        child_a.ZIndex = 99

        local branch_b = Instance.new("Frame", sg_low)
        branch_b.Name = "BranchB"
        branch_b.Position = UDim2.fromOffset(50, 50)
        branch_b.Size = UDim2.fromOffset(200, 200)
        branch_b.ZIndex = 2

        -- Sibling tie-breaker: same ZIndex=2 created after BranchB renders on top of BranchB
        local branch_c = Instance.new("Frame", sg_low)
        branch_c.Name = "BranchC"
        branch_c.Position = UDim2.fromOffset(50, 50)
        branch_c.Size = UDim2.fromOffset(200, 200)
        branch_c.ZIndex = 2

        -- ScreenGui 2: DisplayOrder = 5, ZIndexBehavior = Global (default)
        local sg_high = Instance.new("ScreenGui", pg)
        sg_high.Name = "HighScreen"
        sg_high.DisplayOrder = 5
        assert(sg_high.ZIndexBehavior == Enum.ZIndexBehavior.Global)

        local global_parent = Instance.new("Frame", sg_high)
        global_parent.Name = "GlobalParent"
        global_parent.Position = UDim2.fromOffset(50, 50)
        global_parent.Size = UDim2.fromOffset(200, 200)
        global_parent.ZIndex = 1

        local global_child = Instance.new("Frame", global_parent)
        global_child.Name = "GlobalHighChild"
        global_child.Position = UDim2.fromOffset(0, 0)
        global_child.Size = UDim2.fromOffset(200, 200)
        global_child.ZIndex = 50

        local global_mid = Instance.new("Frame", sg_high)
        global_mid.Name = "GlobalMidSibling"
        global_mid.Position = UDim2.fromOffset(50, 50)
        global_mid.Size = UDim2.fromOffset(200, 200)
        global_mid.ZIndex = 10

        -- Disabled ScreenGui must be ignored completely
        local sg_disabled = Instance.new("ScreenGui", pg)
        sg_disabled.DisplayOrder = 999
        sg_disabled.Enabled = false
        local disabled_frame = Instance.new("Frame", sg_disabled)
        disabled_frame.Name = "DisabledFrame"
        disabled_frame.Position = UDim2.fromOffset(0, 0)
        disabled_frame.Size = UDim2.fromOffset(800, 600)

        -- Invisible GuiObject and its children must be ignored completely
        local hidden_parent = Instance.new("Frame", sg_high)
        hidden_parent.Name = "HiddenParent"
        hidden_parent.Visible = false
        hidden_parent.Position = UDim2.fromOffset(50, 50)
        hidden_parent.Size = UDim2.fromOffset(200, 200)
        hidden_parent.ZIndex = 500
        local hidden_child = Instance.new("Frame", hidden_parent)
        hidden_child.Name = "HiddenChild"
        hidden_child.Visible = true
        hidden_child.Size = UDim2.fromOffset(200, 200)
        hidden_child.ZIndex = 501

        local hits = pg:GetGuiObjectsAtPosition(100, 100)
        local names = {}
        for i, obj in ipairs(hits) do
            names[i] = obj.Name
        end
        assert(#names == 7, "expected 7 hits, got " .. #names)
        -- HighScreen (DisplayOrder=5, Global): GlobalHighChild(50) > GlobalMidSibling(10) > GlobalParent(1)
        assert(names[1] == "GlobalHighChild", tostring(names[1]))
        assert(names[2] == "GlobalMidSibling", tostring(names[2]))
        assert(names[3] == "GlobalParent", tostring(names[3]))
        -- LowScreen (DisplayOrder=1, Sibling): BranchC(Z=2, newer) > BranchB(Z=2, older) > HighChildInA(under A Z=1) > BranchA(Z=1)
        assert(names[4] == "BranchC", tostring(names[4]))
        assert(names[5] == "BranchB", tostring(names[5]))
        assert(names[6] == "HighChildInA", tostring(names[6]))
        assert(names[7] == "BranchA", tostring(names[7]))

        -- CoreGui also supports BasePlayerGui:GetGuiObjectsAtPosition independently
        local core_sg = Instance.new("ScreenGui", core)
        local core_btn = Instance.new("TextButton", core_sg)
        core_btn.Name = "CoreOverlay"
        core_btn.Position = UDim2.fromOffset(10, 10)
        core_btn.Size = UDim2.fromOffset(40, 40)
        local core_hits = core:GetGuiObjectsAtPosition(25, 25)
        assert(#core_hits == 1 and core_hits[1] == core_btn)
        assert(#core:GetGuiObjectsAtPosition(400, 400) == 0)

        -- Reject non-finite and invalid arguments
        assert(not pcall(function() pg:GetGuiObjectsAtPosition(0/0, 10) end))
        assert(not pcall(function() pg:GetGuiObjectsAtPosition(10, math.huge) end))
        assert(not pcall(function() pg:GetGuiObjectsAtPosition(-math.huge, 10) end))
        assert(pcall(function() pg:GetGuiObjectsAtPosition("10", 10) end)) -- "10" casts to 10 (checked)
        assert(not pcall(function() pg:GetGuiObjectsAtPosition(10) end))
        "#,
    )
    .exec()
    .unwrap();
}

#[test]
fn folder_organized_screens_move_in_and_out_of_the_local_display() {
    let (lua, ctx, _) = setup_lua_gui_world();
    lua.load(r#"
        pg = game:GetService("Players").tester.PlayerGui
        folder = Instance.new("Folder", pg)
        local category = Instance.new("Folder", folder)
        screen = Instance.new("ScreenGui", category)
        button = Instance.new("TextButton", screen)
        button.Size = UDim2.fromOffset(100, 50)
        assert(pg:GetGuiObjectsAtPosition(20,20)[1] == button, "folder screen")
    "#).exec().unwrap();
    let frame = render_view(&ctx, false).unwrap();
    let id = frame["gui"][0]["id"].as_str().unwrap();
    assert_eq!(layout_bounds(&ctx, id).unwrap(), [0., 0., 100., 50., 0.]);
    lua.load(r#"
        folder.Parent = game:GetService("StarterGui")
        assert(#pg:GetGuiObjectsAtPosition(20,20) == 0)
    "#).exec().unwrap();
    assert!(layout_bounds(&ctx, id).is_err());
    assert_eq!(render_view(&ctx, false).unwrap()["gui"], json!([]));
    lua.load(r#"
        folder.Parent = pg
        screen.Enabled = false
        assert(#pg:GetGuiObjectsAtPosition(20,20) == 0)
        screen.Enabled = true
        assert(pg:GetGuiObjectsAtPosition(20,20)[1] == button)
    "#).exec().unwrap();
    assert_eq!(render_view(&ctx, false).unwrap()["gui"][0]["id"], id);
}

#[test]
fn game_hit_lists_do_not_inherit_the_preview_row_limit() {
    let (lua, ctx, _) = setup_lua_gui_world();
    lua.globals().set("count", MAX_GUI + 5).unwrap();
    lua.load(r#"
        local pg = game:GetService("Players").tester.PlayerGui
        screen = Instance.new("ScreenGui", pg)
        local top
        for i = 1, count do
            top = Instance.new("Frame", screen)
            top.Size = UDim2.fromOffset(32, 32)
            top.Name = tostring(i)
            if i == 1 then bottom = top end
        end
        local all = pg:GetGuiObjectsAtPosition(10, 10)
        assert(#all == count, "only returned "..#all)
        assert(all[1] == top and all[count] == bottom)
    "#).exec().unwrap();
    let frame = render_view(&ctx, false).unwrap();
    assert_eq!(frame["gui"].as_array().unwrap().len(), MAX_GUI);
    assert_eq!(frame["skippedGui"], 5);
    assert_eq!(frame["gui"][MAX_GUI - 1]["name"], (MAX_GUI + 5).to_string());
    lua.load("bottom.ZIndex = 50; screen.ZIndexBehavior = Enum.ZIndexBehavior.Sibling")
        .exec().unwrap();
    let frame = render_view(&ctx, false).unwrap();
    assert_eq!(frame["gui"][MAX_GUI - 1]["name"], "1");
    assert_eq!(frame["skippedGui"], 5);
    lua.load(r#"
        local modal = Instance.new("ScreenGui", screen.Parent)
        modal.DisplayOrder = 1
        local close = Instance.new("TextButton", modal)
        close.Name = "Close"
        close.Size = UDim2.fromOffset(50, 50)
    "#).exec().unwrap();
    let frame = render_view(&ctx, false).unwrap();
    assert_eq!(frame["gui"][MAX_GUI - 1]["name"], "Close");
    assert_eq!(frame["skippedGui"], 6);
}

#[test]
fn preview_reserves_room_for_currently_visible_rows_in_a_long_scroll_menu() {
    let (lua, ctx, _) = setup_lua_gui_world();
    lua.globals().set("count", MAX_GUI + 20).unwrap();
    lua.load(r#"
        pg = game:GetService("Players").tester.PlayerGui
        menu = Instance.new("ScrollingFrame", Instance.new("ScreenGui", pg))
        menu.Size = UDim2.fromOffset(80, 60)
        menu.CanvasSize = UDim2.fromOffset(80, count * 20)
        for i = 1, count do
            local row = Instance.new("TextButton", menu)
            row.Name = tostring(i)
            row.Size = UDim2.fromOffset(60, 20)
            row.Position = UDim2.fromOffset(0, (i - 1) * 20)
        end
    "#).exec().unwrap();
    for start in [1, 7, 80, MAX_GUI + 18] {
        lua.globals().set("first", start).unwrap();
        lua.load(r#"
            menu.CanvasPosition = Vector2.new(0, 20 * (first - 1))
            assert(pg:GetGuiObjectsAtPosition(10,10)[1].Name == tostring(first))
        "#).exec().unwrap();
        let frame = render_view(&ctx, false).unwrap();
        let rows = frame["gui"].as_array().unwrap();
        assert_eq!(rows.len(), 4, "only the container and three rows fit");
        assert_eq!(rows[0]["scrollTarget"], rows[0]["id"], "the panel itself accepts wheel input");
        assert_eq!(rows[0]["scrollViewport"], json!([80., 60.]));
        for i in 0..3 {
            assert_eq!(rows[i + 1]["name"], (start + i).to_string());
            assert_eq!(rows[i + 1]["scrollTarget"], rows[0]["id"]);
        }
    }
}

#[test]
fn nested_scroll_targets_use_the_nearest_enabled_panel() {
    let (lua, ctx, _) = setup_lua_gui_world();
    lua.load(r#"
        local pg = game:GetService("Players").tester.PlayerGui
        outer = Instance.new("ScrollingFrame", Instance.new("ScreenGui", pg))
        outer.Size = UDim2.fromOffset(150,100)
        inner = Instance.new("ScrollingFrame", outer)
        inner.Size = UDim2.fromOffset(70,40)
        local item = Instance.new("TextButton", inner)
        item.Size = UDim2.fromOffset(25,20)
    "#).exec().unwrap();
    for (state, index) in [("inner.ScrollingEnabled = true", 1), ("inner.ScrollingEnabled = false", 0)] {
        lua.load(state).exec().unwrap();
        let frame = render_view(&ctx, false).unwrap();
        let rows = frame["gui"].as_array().unwrap();
        assert_eq!(rows[0]["scrollTarget"], rows[0]["id"]);
        for item in &rows[1..] {
            assert_eq!(item["scrollTarget"], rows[index]["id"]);
            assert_eq!(item["scrollViewport"], rows[index]["scrollViewport"]);
        }
    }
    lua.load("outer.ScrollingEnabled = false").exec().unwrap();
    let frame = render_view(&ctx, false).unwrap();
    assert!(frame["gui"].as_array().unwrap().iter().all(|row| row.get("scrollTarget").is_none()));
}

#[test]
fn scrolling_frame_defaults_clip_in_sparse_snapshots_and_follow_canvas_motion() {
    let ctx = snapshot();
    let delta = json!({"version":1,"delta":true,"sequence":9,"actions":[
        {"kind":"create","sequence":8,"node":{"id":"scroll","class_name":"ScrollingFrame","name":"Scroll","parent":"screen","properties":{
            "Size":{"$udim2":[{"$udim":[0,100]},{"$udim":[0,60]}]},
            "CanvasSize":{"$udim2":[{"$udim":[0,100]},{"$udim":[0,200]}]}
        }}},
        {"kind":"create","sequence":9,"node":{"id":"item","class_name":"TextButton","name":"Item","parent":"scroll","properties":{
            "Position":{"$udim2":[{"$udim":[0,10]},{"$udim":[0,80]}]},
            "Size":{"$udim2":[{"$udim":[0,40]},{"$udim":[0,20]}]}
        }}}
    ]});
    ctx.borrow_mut().apply_delta(&delta, None).unwrap();
    let hits = |y| with_layout_scratch(|scratch| {
        let disp = DisplayInfo::from_world(&ctx.borrow());
        collect_layers(&ctx, &["pg".into()], disp, Some([20., y]), scratch);
        scratch.hits.iter().any(|hit| &*hit.id == "item")
    });
    assert!(!hits(90.), "offscreen menu item was clickable");
    assert_eq!(scroll_by(&ctx, "scroll", [0., 50.]).unwrap(), [0., 50.]);
    assert!(hits(40.));
    let frame = render_view(&ctx, false).unwrap();
    let item = frame["gui"].as_array().unwrap().iter().find(|row| row["id"] == "item").unwrap();
    assert_eq!(item["clip"], json!([0., 0., 100., 60.]));
    assert_eq!(item["box"], json!([10., 30., 40., 20., 0.]));
    world::set_engine_property(&ctx, "scroll", "ClipsDescendants", json!(false), None).unwrap();
    scroll_by(&ctx, "scroll", [0., -50.]).unwrap();
    assert!(hits(90.));
}

#[test]
fn preview_layers_follow_the_same_order_as_hit_queries_when_panels_move() {
    let (lua, ctx, _) = setup_lua_gui_world();
    lua.load(r#"
        pg = game:GetService("Players").tester.PlayerGui
        back = Instance.new("ScreenGui", pg)
        back.ZIndexBehavior = Enum.ZIndexBehavior.Sibling
        local panel = Instance.new("Frame", back)
        panel.Name = "Panel"
        panel.ZIndex = 2
        inner = Instance.new("TextButton", panel)
        inner.Name = "Nested"
        inner.ZIndex = 2000
        other = Instance.new("TextButton", back)
        other.Name = "Sibling"
        other.ZIndex = 3
        front = Instance.new("ScreenGui", pg)
        front.DisplayOrder = 1
        local modal = Instance.new("TextButton", front)
        modal.Name = "Modal"
        for _, obj in {panel, inner, other, modal} do
            obj.Position = UDim2.fromOffset(0,0)
            obj.Size = UDim2.fromOffset(120,80)
        end
    "#).exec().unwrap();
    let check = |expected: &[&str]| {
        let hits = lua.load(r#"
            local names = {}
            for i,obj in ipairs(pg:GetGuiObjectsAtPosition(10,10)) do names[i] = obj.Name end
            return names
        "#).eval::<Vec<String>>().unwrap();
        assert_eq!(hits, expected);
        let frame = render_view(&ctx, false).unwrap();
        let mut rows: Vec<_> = frame["gui"].as_array().unwrap().iter().collect();
        rows.sort_by_key(|row| std::cmp::Reverse(row["paintOrder"].as_i64().unwrap()));
        let drawn: Vec<_> = rows.iter().map(|row| row["name"].as_str().unwrap()).collect();
        assert_eq!(drawn, expected);
    };
    check(&["Modal", "Sibling", "Nested", "Panel"]);
    lua.load("back.ZIndexBehavior = Enum.ZIndexBehavior.Global").exec().unwrap();
    check(&["Modal", "Nested", "Sibling", "Panel"]);
    lua.load("front.DisplayOrder = 0; other.ZIndex = 2000").exec().unwrap();
    check(&["Modal", "Sibling", "Nested", "Panel"]);
    lua.load("front.Enabled = false; inner.Parent = other").exec().unwrap();
    check(&["Nested", "Sibling", "Panel"]);
}

#[test]
fn preview_skips_oversized_rows_without_discarding_the_next_control() {
    let (lua, ctx, _) = setup_lua_gui_world();
    lua.load(r#"
        local pg = game:GetService("Players").tester.PlayerGui
        local screen = Instance.new("ScreenGui", pg)
        for i = 1, 8 do
            local label = Instance.new("TextLabel", screen)
            label.Size = UDim2.fromOffset(100, 40)
            label.Text = string.rep("W", 92000)
        end
        local close = Instance.new("TextButton", screen)
        close.Name = "Close"
        close.Size = UDim2.fromOffset(100, 40)
    "#).exec().unwrap();
    let frame = render_view(&ctx, false).unwrap();
    assert_eq!(frame["skippedGui"], 1);
    assert_eq!(frame["gui"].as_array().unwrap().len(), 8);
    assert_eq!(frame["gui"][7]["name"], "Close");
}

#[test]
fn get_gui_objects_at_position_respects_clips_descendants_and_rotated_local_space() {
    let (lua, _ctx, _sched) = setup_lua_gui_world();
    lua.load(
        r#"
        local pg = game:GetService("Players").tester.PlayerGui
        local sg = Instance.new("ScreenGui", pg)

        -- Clipping container at [100, 100] size [100, 100] -> clip rect [100..200, 100..200]
        local clipper = Instance.new("Frame", sg)
        clipper.Name = "Clipper"
        clipper.ClipsDescendants = true
        clipper.Position = UDim2.fromOffset(100, 100)
        clipper.Size = UDim2.fromOffset(100, 100)

        -- Overflowing child extends from x=150 to x=270; x=230 is clipped out!
        local overflow = Instance.new("Frame", clipper)
        overflow.Name = "Overflow"
        overflow.Position = UDim2.fromOffset(50, 10)
        overflow.Size = UDim2.fromOffset(120, 40)

        local inside_hits = pg:GetGuiObjectsAtPosition(175, 125)
        assert(#inside_hits == 2 and inside_hits[1] == overflow and inside_hits[2] == clipper)

        local clipped_hits = pg:GetGuiObjectsAtPosition(230, 125)
        assert(#clipped_hits == 0, "point outside ClipsDescendants ancestor must not hit child")

        -- Disable ClipsDescendants: overflowing child now hits at x=230
        clipper.ClipsDescendants = false
        local unclipped_hits = pg:GetGuiObjectsAtPosition(230, 125)
        assert(#unclipped_hits == 1 and unclipped_hits[1] == overflow)
        clipper.Visible = false

        -- Rotated GuiObject: horizontal bar [350..450, 290..310] centered at (400, 300)
        local bar = Instance.new("Frame", sg)
        bar.Name = "RotatedBar"
        bar.Position = UDim2.fromOffset(400, 300)
        bar.AnchorPoint = Vector2.new(0.5, 0.5)
        bar.Size = UDim2.fromOffset(100, 20)
        bar.Rotation = 0

        -- Unrotated: (440, 300) hits, (400, 340) misses
        assert(#pg:GetGuiObjectsAtPosition(440, 300) == 1)
        assert(#pg:GetGuiObjectsAtPosition(400, 340) == 0)

        -- Rotate 90 degrees clockwise: now spans [390..410, 250..350]
        bar.Rotation = 90
        assert(#pg:GetGuiObjectsAtPosition(400, 340) == 1)
        assert(#pg:GetGuiObjectsAtPosition(440, 300) == 0)

        -- Rotate 45 degrees clockwise: main diagonal (+dx, +dy) hits, anti-diagonal (+dx, -dy) misses
        bar.Rotation = 45
        assert(#pg:GetGuiObjectsAtPosition(430, 330) == 1)
        assert(#pg:GetGuiObjectsAtPosition(430, 270) == 0)
        "#,
    )
    .exec()
    .unwrap();
}

#[test]
fn rotated_panel_projects_buttons_and_hits_at_their_visual_centers() {
    let (lua, ctx, _) = setup_lua_gui_world();
    lua.load(r#"
        pg = game:GetService("Players").tester.PlayerGui
        screen = Instance.new("ScreenGui", pg)
        panel = Instance.new("Frame", screen)
        panel.Position = UDim2.fromOffset(100, 100)
        panel.Size = UDim2.fromOffset(200, 100)
        panel.Rotation = 90
        button = Instance.new("TextButton", panel)
        button.Name = "NestedButton"
        button.Size = UDim2.fromOffset(40, 20)
        button.Position = UDim2.fromOffset(140, 40)
        -- Panel center (200,150). Button center (260,150) rotates to (200,210).
        local hits = pg:GetGuiObjectsAtPosition(200,225)
        assert(hits[1] == button and hits[2] == panel, "missing rotated child")
        assert(#pg:GetGuiObjectsAtPosition(260,150) == 0, "hit old position")
        assert(button.AbsoluteRotation == 90)
        assert(button.AbsoluteSize == Vector2.new(40,20))
        icon = Instance.new("ImageLabel", button)
        icon.Name = "UprightIcon"
        icon.Size = UDim2.fromOffset(6, 4)
        icon.AnchorPoint = Vector2.new(0.5, 0.5)
        icon.Position = UDim2.fromOffset(30, 10)
        icon.Rotation = -90
        assert(icon.AbsoluteRotation == 0)
        assert(pg:GetGuiObjectsAtPosition(202,220)[1] == icon)
    "#).exec().unwrap();
    let frame = render_view(&ctx, false).unwrap();
    let button = frame["gui"].as_array().unwrap().iter()
        .find(|row| row["name"] == "NestedButton").unwrap();
    let rect = button["box"].as_array().unwrap();
    for (value, expected) in rect.iter().zip([180., 200., 40., 20., 90.]) {
        assert!((value.as_f64().unwrap() - expected).abs() < 1e-6, "{rect:?}");
    }
    let icon = frame["gui"].as_array().unwrap().iter()
        .find(|row| row["name"] == "UprightIcon").unwrap();
    let bounds = layout_bounds(&ctx, icon["id"].as_str().unwrap()).unwrap();
    assert_eq!(icon["box"], json!(bounds));
    for (value, expected) in bounds.into_iter().zip([197., 218., 6., 4., 0.]) {
        assert!((value - expected).abs() < 1e-6, "{bounds:?}");
    }
    lua.load(r#"
        button.Rotation = -90
        icon.Rotation = 0
        assert(button.AbsoluteRotation == 0)
        assert(pg:GetGuiObjectsAtPosition(210,210)[1] == icon)
        assert(pg:GetGuiObjectsAtPosition(215,210)[1] == button)
        assert(pg:GetGuiObjectsAtPosition(200,225)[1] == panel)
        panel.Rotation = 0
        assert(pg:GetGuiObjectsAtPosition(260,165)[1] == button)
        assert(#pg:GetGuiObjectsAtPosition(200,210) == 0)
    "#).exec().unwrap();
}

#[test]
fn rotated_clippers_do_not_hide_overflow_and_straight_clippers_clip_rotated_children() {
    let (lua, ctx, _) = setup_lua_gui_world();
    lua.load(r#"
        pg = game:GetService("Players").tester.PlayerGui
        screen = Instance.new("ScreenGui", pg)
        panel = Instance.new("Frame", screen)
        panel.Position = UDim2.fromOffset(100,100)
        panel.Size = UDim2.fromOffset(100,100)
        panel.ClipsDescendants = true
        button = Instance.new("TextButton", panel)
        button.Name = "Overflow"
        -- A five-pixel strip remains visible after rotating the button.
        button.Position = UDim2.fromOffset(85,40)
        button.Size = UDim2.fromOffset(40,20)
        button.Rotation = 90
        assert(pg:GetGuiObjectsAtPosition(198,150)[1] == button)
        assert(#pg:GetGuiObjectsAtPosition(210,150) == 0)
    "#).exec().unwrap();
    let clip = || {
        render_view(&ctx, false).unwrap()["gui"].as_array().unwrap().iter()
            .find(|row| row["name"] == "Overflow").unwrap()["clip"].clone()
    };
    assert_eq!(clip(), json!([100., 100., 100., 100.]));
    for (rollout, visible) in [(1, true), (2, false), (0, false)] {
        world::set_engine_property(&ctx, "starter_gui", "ClipsDescendantsSupportsRotation",
            json!({"$enum":{"type":"RolloutState","value":rollout}}), None).unwrap();
        let hit = lua.load("return pg:GetGuiObjectsAtPosition(210,150)[1] == button")
            .eval::<bool>().unwrap();
        assert_eq!(hit, visible, "rollout {rollout}");
        assert_eq!(clip().is_null(), visible, "rollout {rollout}");
    }
    lua.load(r#"
        panel.Rotation = 90
        assert(pg:GetGuiObjectsAtPosition(150,210)[1] == button)
        panel.Visible = false
        assert(#pg:GetGuiObjectsAtPosition(150,210) == 0)
        panel.Visible = true
    "#).exec().unwrap();
    assert_eq!(clip(), Json::Null);
}

#[test]
fn nested_group_intersection_matches_the_two_independent_hit_regions() {
    let outer = Box2 { x: 20., y: 10., w: 110., h: 72., rotation: 34., attached: true, ..Box2::default() };
    let mask = mask_polygon(outer, None);
    for angle in [-123., -45., 0., 90., 178.] {
        let inner = Box2 { x: 58., y: 20., w: 85., h: 68., rotation: angle, ..outer };
        let polygon = mask_polygon(inner, Some(&mask));
        assert!((3..=8).contains(&polygon.len()));
        for x in (0..170).step_by(4) {
            for y in (0..110).step_by(3) {
                let (x, y) = (x as f64 + 0.13, y as f64 + 0.29);
                let inside = polygon.iter().enumerate().all(|(i, &[ax, ay])| {
                    let [bx, by] = polygon[(i + 1) % polygon.len()];
                    (bx - ax) * (y - ay) >= (by - ay) * (x - ax)
                });
                let hit = box_contains_point(outer, x, y) && box_contains_point(inner, x, y);
                assert_eq!(inside, hit, "angle={angle}, point=({x}, {y})");
            }
        }
    }
    assert!(mask_polygon(Box2 { x: 500., ..outer }, Some(&mask)).is_empty());
}

#[test]
fn canvas_group_masks_follow_rotation_and_intersect_an_outer_clip() {
    let (lua, ctx, _) = setup_lua_gui_world();
    lua.load(r#"
        pg = game:GetService("Players").tester.PlayerGui
        local screen = Instance.new("ScreenGui", pg)
        screen.ZIndexBehavior = Enum.ZIndexBehavior.Sibling
        outer = Instance.new("Frame", screen)
        outer.Size = UDim2.fromOffset(155, 300)
        outer.ClipsDescendants = true
        group = Instance.new("CanvasGroup", outer)
        group.Position = UDim2.fromOffset(100, 125)
        group.Size = UDim2.fromOffset(100, 50)
        group.Rotation = 90
        button = Instance.new("TextButton", group)
        button.Name = "Masked"
        button.Position = UDim2.fromOffset(80, 5)
        button.Size = UDim2.fromOffset(40, 40)
        assert(pg:GetGuiObjectsAtPosition(150,190)[1] == button)
        assert(pg:GetGuiObjectsAtPosition(150,210)[1] == outer, "past rotated mask")
        assert(#pg:GetGuiObjectsAtPosition(160,190) == 0, "past outer clip")
        group.Rotation = 45
        outer.ClipsDescendants = false
        assert(pg:GetGuiObjectsAtPosition(180,180)[1] == button)
        assert(#pg:GetGuiObjectsAtPosition(191,191) == 0, "outside diamond")
    "#).exec().unwrap();
    let frame = render_view(&ctx, false).unwrap();
    let button = frame["gui"].as_array().unwrap().iter()
        .find(|row| row["name"] == "Masked").unwrap();
    let polygon = button["clipPolygon"].as_array().unwrap();
    assert_eq!(polygon.len(), 4);
    let first = polygon[0].as_array().unwrap();
    assert!((first[0].as_f64().unwrap() - (150. - 25. / 2_f64.sqrt())).abs() < 1e-6);
    assert!((first[1].as_f64().unwrap() - (150. - 75. / 2_f64.sqrt())).abs() < 1e-6);
}

#[test]
fn rotated_children_measure_in_layout_space_in_an_automatically_sized_frame() {
    let (lua, _, _) = setup_lua_gui_world();
    lua.load(r#"
        local pg = game:GetService("Players").tester.PlayerGui
        local panel = Instance.new("Frame", Instance.new("ScreenGui", pg))
        panel.Size = UDim2.fromOffset(0, 0)
        panel.AutomaticSize = Enum.AutomaticSize.XY
        panel.Position = UDim2.fromOffset(100, 100)
        local bar = Instance.new("Frame", panel)
        bar.Size = UDim2.fromOffset(100, 20)
        bar.Rotation = 90
        assert(panel.AbsoluteSize == Vector2.new(100, 20), tostring(panel.AbsoluteSize))
        assert(pg:GetGuiObjectsAtPosition(150,145)[1] == bar)
        panel.Rotation = -90
        assert(bar.AbsoluteRotation == 0)
        assert(pg:GetGuiObjectsAtPosition(190,110)[1] == bar)
        assert(pg:GetGuiObjectsAtPosition(150,145)[1] == panel)
    "#).exec().unwrap();
}

#[test]
fn pointer_capture_keeps_its_input_across_interleaved_clicks() {
    let (lua, ctx, sched) = setup_lua_gui_world();
    lua.load(r#"
        local screen=Instance.new("ScreenGui",game.Players.tester.PlayerGui)
        button=Instance.new("TextButton",screen)
        button.Size=UDim2.fromOffset(120,40)
        presses,ends,activations={},{},{}
        button.InputBegan:Connect(function(i) table.insert(presses,i) end)
        button.InputEnded:Connect(function(i) table.insert(ends,i) end)
        button.Activated:Connect(function(i) table.insert(activations,i) end)
    "#).exec().unwrap();
    let frame = render_view(&ctx,false).unwrap();
    let id = frame["gui"][0]["id"].as_str().unwrap();
    for kind in ["pointer_down","click","pointer_cancel","pointer_down","pointer_up"] {
        super::super::input::action(&lua,&ctx,&json!({"kind":kind,"id":id})).unwrap();
        let step=super::super::scheduler::step(&lua,&sched,std::time::Instant::now(),std::time::Duration::from_millis(100));
        assert!(step.errors.is_empty(),"{:?}",step.errors);
    }
    lua.load(r#"
        assert(#presses==2 and #ends==2 and #activations==2)
        assert(presses[1]==ends[1] and presses[2]==ends[2])
        assert(ends[1]~=ends[2] and activations[1]~=ends[1],"unrelated actions shared an input")
        assert(ends[1].UserInputState==Enum.UserInputState.Cancel)
        assert(activations[2]==ends[2] and ends[2].UserInputState==Enum.UserInputState.End)
    "#).exec().unwrap();
}

#[test]
fn canceling_a_button_releases_the_press_without_clicking_and_active_only_gates_activated() {
    let (lua, ctx, sched) = setup_lua_gui_world();
    lua.load(r#"
        local pg = game:GetService("Players").tester.PlayerGui
        local screen = Instance.new("ScreenGui", pg)
        button = Instance.new("TextButton", screen)
        button.Name = "Press"
        button.Size = UDim2.fromOffset(120, 40)
        down, ended, clicks, activated = 0, 0, 0, 0
        button.InputBegan:Connect(function() down += 1 end)
        button.InputEnded:Connect(function() ended += 1 end)
        button.MouseButton1Click:Connect(function() clicks += 1 end)
        button.Activated:Connect(function() activated += 1 end)
    "#).exec().unwrap();
    let frame = render_view(&ctx, false).unwrap();
    let id = frame["gui"][0]["id"].as_str().unwrap();
    let send = |kind: &str| {
        let action = json!({"kind":kind, "id":id});
        crate::ui_server::validate_request("/api/runtime/gui", action.clone()).unwrap();
        super::super::input::action(&lua, &ctx, &action)
    };
    let drain = || {
        for _ in 0..4 {
            let step = super::super::scheduler::step(
                &lua, &sched, std::time::Instant::now(), std::time::Duration::from_millis(100),
            );
            assert!(step.errors.is_empty(), "{:?}", step.errors);
        }
        lua.load("return down, ended, clicks, activated").eval::<(i32, i32, i32, i32)>().unwrap()
    };
    send("pointer_down").unwrap();
    assert!(send("pointer_down").is_err());
    assert!(super::super::input::action(&lua, &ctx, &json!({
        "kind":"pointer_cancel", "id":"not-the-held-button"
    })).is_err());
    assert!(crate::ui_server::validate_request("/api/runtime/gui", json!({
        "kind":"pointer_cancel", "id":id, "other":true
    })).is_err());
    send("pointer_cancel").unwrap();
    assert_eq!(drain(), (1, 1, 0, 0));
    assert!(send("pointer_up").is_err());
    send("pointer_down").unwrap();
    send("pointer_up").unwrap();
    assert_eq!(drain(), (2, 2, 1, 1));
    lua.load("button.Active = false").exec().unwrap();
    send("pointer_down").unwrap();
    send("pointer_up").unwrap();
    send("click").unwrap();
    assert_eq!(drain(), (3, 3, 3, 1));
    lua.load("button.Interactable = false").exec().unwrap();
    assert!(send("pointer_down").is_err());
    assert!(send("click").is_err());
    assert_eq!(drain(), (3, 3, 3, 1));
    let frame = render_view(&ctx, false).unwrap();
    assert_eq!(frame["gui"][0]["buttonEnabled"], false);
    assert_eq!(frame["gui"][0]["pointerTarget"], "");
    lua.load("button.Interactable = true; button.Active = true").exec().unwrap();
    send("pointer_down").unwrap();
    lua.load("button.Visible = false").exec().unwrap();
    send("pointer_up").unwrap();
    assert_eq!(drain(), (4, 4, 3, 1));
    lua.load("button.Visible = true").exec().unwrap();
    send("pointer_down").unwrap();
    send("pointer_up").unwrap();
    assert_eq!(drain(), (5, 5, 4, 2));
}

#[test]
fn textbox_capture_focus_release_focus_and_is_focused_fire_signals_coherently() {
    let (lua, ctx, sched) = setup_lua_gui_world();
    lua.load(
        r#"
        done = false
        task.spawn(function()
            local pg = game:GetService("Players").tester.PlayerGui
            local uis = game:GetService("UserInputService")
            local sg = Instance.new("ScreenGui", pg)

            local tb1 = Instance.new("TextBox", sg)
            tb1.Name = "Box1"
            tb1.Size = UDim2.fromOffset(120, 30)
            tb1.Text = "initial"
            tb1.ClearTextOnFocus = true

            local tb2 = Instance.new("TextBox", sg)
            tb2.Name = "Box2"
            tb2.Position = UDim2.fromOffset(0, 40)
            tb2.Size = UDim2.fromOffset(120, 30)
            tb2.Text = "keep"
            tb2.ClearTextOnFocus = false

            local log = {}
            tb1.Focused:Connect(function()
                table.insert(log, "tb1:Focused:" .. tb1.Text)
            end)
            tb1.FocusLost:Connect(function(enterPressed, inputObj)
                table.insert(log, string.format("tb1:FocusLost:%s:%s", tostring(enterPressed), tostring(inputObj)))
            end)
            tb2.Focused:Connect(function()
                table.insert(log, "tb2:Focused:" .. tb2.Text)
            end)
            tb2.FocusLost:Connect(function(enterPressed, inputObj)
                table.insert(log, string.format("tb2:FocusLost:%s:%s", tostring(enterPressed), tostring(inputObj)))
            end)
            uis.TextBoxFocused:Connect(function(box)
                table.insert(log, "uis:Focused:" .. box.Name)
            end)
            uis.TextBoxFocusReleased:Connect(function(box)
                table.insert(log, "uis:Released:" .. box.Name)
            end)

            assert(not tb1:IsFocused() and not tb2:IsFocused())
            assert(uis:GetFocusedTextBox() == nil)
            assert(tb1.CursorPosition == 1 and tb1.SelectionStart == -1)

            -- CaptureFocus on tb1 clears text (ClearTextOnFocus=true) and fires Focused
            tb1:CaptureFocus()
            assert(tb1:IsFocused() and not tb2:IsFocused())
            assert(uis:GetFocusedTextBox() == tb1)
            assert(tb1.Text == "")
            assert(tb1.CursorPosition == 1)

            -- Calling CaptureFocus again while already focused is a no-op
            tb1:CaptureFocus()
            task.wait()
            assert(#log == 2, "expected 2 events after idempotent CaptureFocus, got " .. #log)

            -- Capturing tb2 releases tb1 (enterPressed=false, input=nil) before focusing tb2
            tb2:CaptureFocus()
            assert(not tb1:IsFocused() and tb2:IsFocused())
            assert(uis:GetFocusedTextBox() == tb2)
            assert(tb2.Text == "keep")
            assert(tb2.CursorPosition == 5)
            assert(tb1.CursorPosition == 1 and tb1.SelectionStart == -1)

            -- ReleaseFocus(true) passes enterPressed=true, input=nil
            tb2:ReleaseFocus(true)
            assert(not tb2:IsFocused())
            assert(uis:GetFocusedTextBox() == nil)

            -- Releasing an unfocused TextBox is a no-op, while bad arg types throw
            tb2:ReleaseFocus()
            assert(not pcall(function() tb2:ReleaseFocus("yes") end))

            -- Invisible or non-interactable TextBox cannot capture focus, and hiding releases focus
            tb2:CaptureFocus()
            assert(tb2:IsFocused())
            tb2.Visible = false
            assert(not tb2:IsFocused())
            tb2:CaptureFocus()
            assert(not tb2:IsFocused())
            task.wait()

            local expected = {
                "tb1:Focused:",
                "uis:Focused:Box1",
                "tb1:FocusLost:false:nil",
                "uis:Released:Box1",
                "tb2:Focused:keep",
                "uis:Focused:Box2",
                "tb2:FocusLost:true:nil",
                "uis:Released:Box2",
                "tb2:Focused:keep",
                "uis:Focused:Box2",
                "tb2:FocusLost:false:nil",
                "uis:Released:Box2",
            }
            assert(#log == #expected, "unexpected event count: " .. #log)
            for i = 1, #expected do
                assert(log[i] == expected[i], string.format("event %d: %s ~= %s", i, tostring(log[i]), expected[i]))
            end
            done = true
        end)
        "#,
    )
    .exec()
    .unwrap();
    let start = std::time::Instant::now();
    for step in 0..8 {
        let report = super::super::scheduler::step(
            &lua,
            &sched,
            start + std::time::Duration::from_millis(step * 20),
            std::time::Duration::from_millis(100),
        );
        assert!(report.errors.is_empty(), "{:?}", report.errors);
    }
    assert!(lua.globals().get::<bool>("done").unwrap());
    assert_eq!(ctx.borrow().focused_textbox, None);
}

#[test]
fn ui_size_and_text_size_constraints_clamp_layout_flex_and_text_fitting() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join("tests/fixtures");
    let text_ctx = crate::engine_text_measure::Context::new(Some(std::sync::Arc::new(
        crate::engine_services::local_text::LocalTextBackend::new(root),
    )));
    let _scope = crate::engine_text_measure::enter(&text_ctx);

    let (lua, _ctx, _sched) = setup_lua_gui_world();
    lua.load(
        r#"
        local pg = game:GetService("Players").tester.PlayerGui
        local sg = Instance.new("ScreenGui", pg)

        -- 1. Direct UISizeConstraint MinSize / MaxSize (including default math.huge MaxSize)
        local panel = Instance.new("Frame", sg)
        panel.Size = UDim2.fromOffset(30, 500)
        local size_c = Instance.new("UISizeConstraint", panel)
        assert(size_c.MinSize == Vector2.zero)
        assert(size_c.MaxSize.X == math.huge and size_c.MaxSize.Y == math.huge)
        size_c.MinSize = Vector2.new(80, 40)
        assert(panel.AbsoluteSize == Vector2.new(80, 500), tostring(panel.AbsoluteSize))
        size_c.MaxSize = Vector2.new(200, 160)
        assert(panel.AbsoluteSize == Vector2.new(80, 160), tostring(panel.AbsoluteSize))
        panel.Size = UDim2.fromOffset(350, 20)
        assert(panel.AbsoluteSize == Vector2.new(200, 40), tostring(panel.AbsoluteSize))
        assert(not pcall(function() size_c.MinSize = Vector2.new(-1, 10) end))
        assert(not pcall(function() size_c.MinSize = Vector2.new(math.huge, 10) end))

        -- 2. UISizeConstraint inside UIListLayout flex & stretch with infinite MaxSize on one axis
        local flex_box = Instance.new("Frame", sg)
        flex_box.Size = UDim2.fromOffset(300, 100)
        local list = Instance.new("UIListLayout", flex_box)
        list.FillDirection = Enum.FillDirection.Horizontal
        list.HorizontalFlex = Enum.UIFlexAlignment.Fill
        list.VerticalFlex = Enum.UIFlexAlignment.Fill
        list.ItemLineAlignment = Enum.ItemLineAlignment.Stretch

        local item_a = Instance.new("Frame", flex_box)
        item_a.Name = "A"
        item_a.Size = UDim2.fromOffset(20, 20)
        local item_a_c = Instance.new("UISizeConstraint", item_a)
        item_a_c.MaxSize = Vector2.new(90, math.huge)

        local item_b = Instance.new("Frame", flex_box)
        item_b.Name = "B"
        item_b.Size = UDim2.fromOffset(20, 20)

        -- item_a caps width at 90 and stretches height to 100; item_b absorbs remaining 210 width!
        assert(item_a.AbsoluteSize == Vector2.new(90, 100), tostring(item_a.AbsoluteSize))
        assert(item_b.AbsoluteSize == Vector2.new(210, 100), tostring(item_b.AbsoluteSize))

        -- 3. UITextSizeConstraint with TextScaled, unscaled TextSize, and AutomaticSize
        local label = Instance.new("TextLabel", sg)
        label.FontFace = Font.new("rbxasset://fonts/families/NotoSans.json")
        label.Text = "Hello"
        label.Size = UDim2.fromOffset(400, 120)
        label.TextScaled = true

        local text_c = Instance.new("UITextSizeConstraint", label)
        assert(text_c.MinTextSize == 1 and text_c.MaxTextSize == 100)
        text_c.MinTextSize = 12
        text_c.MaxTextSize = 24
        assert(label.TextBounds.Y == 24 and label.TextFits, tostring(label.TextBounds))

        -- Unscaled TextSize larger than MaxTextSize clamps down to MaxTextSize; smaller than MinTextSize clamps up
        label.TextScaled = false
        label.TextSize = 60
        assert(label.TextBounds.Y == 24, tostring(label.TextBounds))
        label.TextSize = 6
        assert(label.TextBounds.Y == 12, tostring(label.TextBounds))

        -- AutomaticSize on text also respects UITextSizeConstraint + UISizeConstraint
        label.Size = UDim2.fromOffset(0, 0)
        label.TextSize = 48
        label.AutomaticSize = Enum.AutomaticSize.XY
        local label_sc = Instance.new("UISizeConstraint", label)
        label_sc.MinSize = Vector2.new(150, 30)
        assert(label.AbsoluteSize.X == 150 and label.AbsoluteSize.Y == 30, tostring(label.AbsoluteSize))
        "#,
    )
    .exec()
    .unwrap();
}

#[test]
fn remembered_text_sizes_follow_every_write_to_the_label() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join("tests/fixtures");
    let text_ctx = crate::engine_text_measure::Context::new(Some(std::sync::Arc::new(
        crate::engine_services::local_text::LocalTextBackend::new(root),
    )));
    let _scope = crate::engine_text_measure::enter(&text_ctx);
    let (lua, _ctx, _sched) = setup_lua_gui_world();
    lua.load(
        r#"
        local sg = Instance.new("ScreenGui", game:GetService("Players").tester.PlayerGui)
        local list = Instance.new("Frame", sg)
        list.Size = UDim2.fromOffset(400, 400)
        Instance.new("UIListLayout", list)
        local labels = {}
        for i = 1, 3 do
            local label = Instance.new("TextLabel", list)
            label.FontFace = Font.new("rbxasset://fonts/families/NotoSans.json")
            label.Text = "Hi"
            label.TextSize = 20
            label.Size = UDim2.fromOffset(0, 0)
            label.AutomaticSize = Enum.AutomaticSize.XY
            labels[i] = label
        end
        local short = labels[1].AbsoluteSize
        assert(labels[2].AbsoluteSize == short and labels[3].AbsoluteSize == short)
        labels[2].Text = "Hi there, a longer line"
        assert(labels[2].AbsoluteSize.X > short.X, tostring(labels[2].AbsoluteSize))
        assert(labels[1].AbsoluteSize == short)
        labels[2].TextSize = 40
        assert(labels[2].AbsoluteSize.Y > short.Y, tostring(labels[2].AbsoluteSize))
        labels[3].FontFace = Font.new("rbxasset://fonts/families/NotoSans.json", Enum.FontWeight.Bold)
        labels[3].Text = "Hi"
        assert(labels[3].AbsolutePosition.Y > labels[2].AbsolutePosition.Y)
        labels[2].Text = "Hi"
        labels[2].TextSize = 20
        assert(labels[2].AbsoluteSize == short, tostring(labels[2].AbsoluteSize))
        "#,
    )
    .exec()
    .unwrap();
}

#[test]
fn nested_automatic_sizes_settle_to_their_contents_at_every_depth() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join("tests/fixtures");
    let text_ctx = crate::engine_text_measure::Context::new(Some(std::sync::Arc::new(
        crate::engine_services::local_text::LocalTextBackend::new(root),
    )));
    let _scope = crate::engine_text_measure::enter(&text_ctx);
    let (lua, _ctx, _sched) = setup_lua_gui_world();
    lua.load(
        r#"
        local sg = Instance.new("ScreenGui", game:GetService("Players").tester.PlayerGui)
        local parent, frames = sg, {}
        for depth = 1, 6 do
            local frame = Instance.new("Frame", parent)
            frame.Size = UDim2.fromOffset(0, 0)
            frame.AutomaticSize = Enum.AutomaticSize.XY
            local pad = Instance.new("UIPadding", frame)
            pad.PaddingLeft, pad.PaddingRight = UDim.new(0, 2), UDim.new(0, 2)
            pad.PaddingTop, pad.PaddingBottom = UDim.new(0, 3), UDim.new(0, 3)
            Instance.new("UIListLayout", frame)
            frames[depth] = frame
            parent = frame
        end
        local labels = {}
        for i = 1, 3 do
            local label = Instance.new("TextLabel", parent)
            label.FontFace = Font.new("rbxasset://fonts/families/NotoSans.json")
            label.Text = "Row " .. i
            label.TextSize = 18
            label.Size = UDim2.fromOffset(0, 0)
            label.AutomaticSize = Enum.AutomaticSize.XY
            labels[i] = label
        end
        local function check()
            local widest, total = 0, 0
            for _, label in labels do
                widest = math.max(widest, label.AbsoluteSize.X)
                total += label.AbsoluteSize.Y
            end
            for depth = 6, 1, -1 do
                local inner = 6 - depth
                local size = frames[depth].AbsoluteSize
                assert(size.X == widest + 4 * (inner + 1), depth .. " " .. tostring(size))
                assert(size.Y == total + 6 * (inner + 1), depth .. " " .. tostring(size))
            end
        end
        check()
        local before = frames[1].AbsoluteSize
        labels[2].Text = "A much longer second row"
        check()
        assert(frames[1].AbsoluteSize.X > before.X)
        "#,
    )
    .exec()
    .unwrap();
}

#[test]
fn ui_scale_multiplies_element_size_and_descendant_offsets_across_hierarchy() {
    let (lua, _ctx, _sched) = setup_lua_gui_world();
    lua.load(
        r#"
        local pg = game:GetService("Players").tester.PlayerGui
        local sg = Instance.new("ScreenGui", pg)

        local root_frame = Instance.new("Frame", sg)
        root_frame.Position = UDim2.fromOffset(20, 30)
        root_frame.Size = UDim2.fromOffset(200, 100)

        local s1 = Instance.new("UIScale", root_frame)
        assert(s1.Scale == 1.0)
        assert(root_frame.AbsoluteSize == Vector2.new(200, 100))

        s1.Scale = 1.5
        assert(root_frame.AbsoluteSize == Vector2.new(300, 150), tostring(root_frame.AbsoluteSize))
        assert(root_frame.AbsolutePosition == Vector2.new(20, 30))

        -- Offset child inherits parent scale (1.5x) and compounds its own UIScale (2.0x -> 3.0x)
        local child_offset = Instance.new("Frame", root_frame)
        child_offset.Position = UDim2.fromOffset(10, 20)
        child_offset.Size = UDim2.fromOffset(40, 20)
        assert(child_offset.AbsolutePosition == Vector2.new(35, 60), tostring(child_offset.AbsolutePosition))
        assert(child_offset.AbsoluteSize == Vector2.new(60, 30), tostring(child_offset.AbsoluteSize))

        local s2 = Instance.new("UIScale", child_offset)
        s2.Scale = 2.0
        assert(child_offset.AbsoluteSize == Vector2.new(120, 60), tostring(child_offset.AbsoluteSize))

        -- Scale-relative child scales via parent's resolved size without double-scaling
        local child_scale = Instance.new("Frame", root_frame)
        child_scale.Size = UDim2.fromScale(0.5, 0.5)
        assert(child_scale.AbsoluteSize == Vector2.new(150, 75), tostring(child_scale.AbsoluteSize))

        -- ScreenGui-level UIScale scales descendant offsets while keeping ScreenGui viewport size
        local sg2 = Instance.new("ScreenGui", pg)
        local sg_scale = Instance.new("UIScale", sg2)
        sg_scale.Scale = 0.5
        assert(sg2.AbsoluteSize == Vector2.new(800, 600))
        local hub_win = Instance.new("Frame", sg2)
        hub_win.Position = UDim2.fromOffset(100, 80)
        hub_win.Size = UDim2.fromOffset(500, 300)
        assert(hub_win.AbsolutePosition == Vector2.new(50, 40), tostring(hub_win.AbsolutePosition))
        assert(hub_win.AbsoluteSize == Vector2.new(250, 150), tostring(hub_win.AbsoluteSize))
        "#,
    )
    .exec()
    .unwrap();
}

#[test]
fn ui_aspect_ratio_constraint_honors_fit_within_max_size_scale_with_parent_and_size_constraint() {
    let (lua, _ctx, _sched) = setup_lua_gui_world();
    lua.load(
        r#"
        local pg = game:GetService("Players").tester.PlayerGui
        local sg = Instance.new("ScreenGui", pg)

        local host = Instance.new("Frame", sg)
        host.Size = UDim2.fromOffset(400, 300)

        -- 1. FitWithinMaxSize (default)
        local fit_box = Instance.new("Frame", host)
        fit_box.Size = UDim2.fromOffset(200, 80)
        local ar = Instance.new("UIAspectRatioConstraint", fit_box)
        assert(ar.AspectRatio == 1.0)
        assert(ar.AspectType == Enum.AspectType.FitWithinMaxSize)
        assert(ar.DominantAxis == Enum.DominantAxis.Width)
        assert(fit_box.AbsoluteSize == Vector2.new(80, 80), tostring(fit_box.AbsoluteSize))

        ar.AspectRatio = 2.0
        assert(fit_box.AbsoluteSize == Vector2.new(160, 80), tostring(fit_box.AbsoluteSize))
        fit_box.Size = UDim2.fromOffset(100, 300)
        assert(fit_box.AbsoluteSize == Vector2.new(100, 50), tostring(fit_box.AbsoluteSize))

        -- 2. ScaleWithParentSize + DominantAxis.Width / Height
        local prop_box = Instance.new("Frame", host)
        prop_box.Size = UDim2.new(0.5, 0, 0, 0) -- resolved width = 200, height = 0
        local ar2 = Instance.new("UIAspectRatioConstraint", prop_box)
        ar2.AspectType = Enum.AspectType.ScaleWithParentSize
        ar2.DominantAxis = Enum.DominantAxis.Width
        ar2.AspectRatio = 0.5
        assert(prop_box.AbsoluteSize == Vector2.new(200, 400), tostring(prop_box.AbsoluteSize))

        prop_box.Size = UDim2.new(0, 0, 0.5, 0) -- resolved height = 150
        ar2.DominantAxis = Enum.DominantAxis.Height
        ar2.AspectRatio = 2.0
        assert(prop_box.AbsoluteSize == Vector2.new(300, 150), tostring(prop_box.AbsoluteSize))

        -- 3. Combined UISizeConstraint + UIAspectRatioConstraint on a responsive window
        local combo = Instance.new("Frame", sg)
        combo.Size = UDim2.fromScale(1, 1) -- 800 x 600
        local sc = Instance.new("UISizeConstraint", combo)
        sc.MaxSize = Vector2.new(500, 400)
        local ar3 = Instance.new("UIAspectRatioConstraint", combo)
        ar3.AspectRatio = 2.0
        assert(combo.AbsoluteSize == Vector2.new(500, 250), tostring(combo.AbsoluteSize))

        -- 4. UIAspectRatioConstraint inside UIListLayout preserves aspect ratio
        local list_host = Instance.new("Frame", sg)
        list_host.Size = UDim2.fromOffset(300, 200)
        local list = Instance.new("UIListLayout", list_host)
        list.FillDirection = Enum.FillDirection.Horizontal
        local icon = Instance.new("Frame", list_host)
        icon.Size = UDim2.fromOffset(100, 40)
        local icon_ar = Instance.new("UIAspectRatioConstraint", icon)
        icon_ar.AspectRatio = 1.0
        assert(icon.AbsoluteSize == Vector2.new(40, 40), tostring(icon.AbsoluteSize))
        "#,
    )
    .exec()
    .unwrap();
}

#[test]
fn ui_page_layout_navigates_next_previous_jump_to_index_circular_and_fires_signals() {
    let (lua, _ctx, sched) = setup_lua_gui_world();
    lua.load(
        r#"
        done = false
        task.spawn(function()
            local pg = game:GetService("Players").tester.PlayerGui
            local sg = Instance.new("ScreenGui", pg)

            local container = Instance.new("Frame", sg)
            container.Name = "TabViewport"
            container.Position = UDim2.fromOffset(50, 60)
            container.Size = UDim2.fromOffset(300, 200)
            container.ClipsDescendants = true

            local pl = Instance.new("UIPageLayout", container)
            pl.FillDirection = Enum.FillDirection.Horizontal
            pl.Padding = UDim.new(0, 10)
            pl.SortOrder = Enum.SortOrder.LayoutOrder
            pl.Circular = false

            -- Empty page layout starts with nil CurrentPage and safe no-ops
            assert(pl.CurrentPage == nil)
            pl:Next()
            pl:Previous()
            pl:JumpToIndex(0)
            assert(not pcall(function() pl.CurrentPage = container end))

            local p0 = Instance.new("Frame", container)
            p0.Name = "Home"
            p0.LayoutOrder = 1
            p0.Size = UDim2.fromScale(1, 1)

            local p1 = Instance.new("Frame", container)
            p1.Name = "Combat"
            p1.LayoutOrder = 2
            p1.Size = UDim2.fromScale(1, 1)

            local p2 = Instance.new("Frame", container)
            p2.Name = "Settings"
            p2.LayoutOrder = 3
            p2.Size = UDim2.fromScale(1, 1)

            assert(pl.CurrentPage == p0)
            assert(p0.AbsolutePosition == Vector2.new(50, 60), tostring(p0.AbsolutePosition))
            assert(p1.AbsolutePosition == Vector2.new(360, 60), tostring(p1.AbsolutePosition))
            assert(p2.AbsolutePosition == Vector2.new(670, 60), tostring(p2.AbsolutePosition))
            assert(pl.AbsoluteContentSize == Vector2.new(920, 200), tostring(pl.AbsoluteContentSize))

            local events = {}
            pl.PageLeave:Connect(function(oldPage)
                table.insert(events, "leave:" .. oldPage.Name)
            end)
            pl.PageEnter:Connect(function(newPage)
                table.insert(events, "enter:" .. newPage.Name)
            end)
            pl.Stopped:Connect(function(curPage)
                table.insert(events, "stopped:" .. curPage.Name)
            end)

            -- Clamped Previous at start does not transition
            pl:Previous()
            task.wait()
            assert(#events == 0 and pl.CurrentPage == p0)

            -- Next() -> p1 moves p1 to container origin and p0 left
            pl:Next()
            assert(pl.CurrentPage == p1)
            assert(p0.AbsolutePosition == Vector2.new(-260, 60), tostring(p0.AbsolutePosition))
            assert(p1.AbsolutePosition == Vector2.new(50, 60), tostring(p1.AbsolutePosition))
            assert(p2.AbsolutePosition == Vector2.new(360, 60), tostring(p2.AbsolutePosition))
            assert(pl.AbsoluteContentSize == Vector2.new(920, 200))

            -- Hit test inside clipped container hits active page p1, not off-screen p0/p2
            local hits = pg:GetGuiObjectsAtPosition(100, 100)
            assert(#hits == 2 and hits[1] == p1 and hits[2] == container)

            -- Next() -> p2, then Next() clamps at p2 when Circular == false
            pl:Next()
            assert(pl.CurrentPage == p2)
            assert(p2.AbsolutePosition == Vector2.new(50, 60))
            pl:Next()
            assert(pl.CurrentPage == p2)

            -- JumpToIndex (0-based) clamps when Circular == false
            pl:JumpToIndex(-5)
            assert(pl.CurrentPage == p0)
            pl:JumpToIndex(99)
            assert(pl.CurrentPage == p2)
            pl:JumpToIndex(1)
            assert(pl.CurrentPage == p1)

            -- JumpTo(page) & Previous()
            pl:JumpTo(p2)
            assert(pl.CurrentPage == p2)
            pl:Previous()
            assert(pl.CurrentPage == p1)

            -- Circular wrapping
            pl.Circular = true
            pl:JumpToIndex(2)
            assert(pl.CurrentPage == p2)
            pl:Next()
            assert(pl.CurrentPage == p0, "Circular Next() from last page must wrap to 0")
            pl:Previous()
            assert(pl.CurrentPage == p2, "Circular Previous() from 0 must wrap to last page")
            pl:JumpToIndex(4) -- 4 % 3 == 1
            assert(pl.CurrentPage == p1)
            pl:JumpToIndex(-1) -- (-1) mod 3 == 2
            assert(pl.CurrentPage == p2)

            assert(not pcall(function() pl:JumpTo(Instance.new("Part")) end))
            assert(not pcall(function() pl:JumpToIndex(0/0) end))
            task.wait()

            local expected = {
                "leave:Home", "enter:Combat", "stopped:Combat",
                "leave:Combat", "enter:Settings", "stopped:Settings",
                "leave:Settings", "enter:Home", "stopped:Home",
                "leave:Home", "enter:Settings", "stopped:Settings",
                "leave:Settings", "enter:Combat", "stopped:Combat",
                "leave:Combat", "enter:Settings", "stopped:Settings",
                "leave:Settings", "enter:Combat", "stopped:Combat",
                "leave:Combat", "enter:Settings", "stopped:Settings",
                "leave:Settings", "enter:Home", "stopped:Home",
                "leave:Home", "enter:Settings", "stopped:Settings",
                "leave:Settings", "enter:Combat", "stopped:Combat",
                "leave:Combat", "enter:Settings", "stopped:Settings",
            }
            assert(#events == #expected, "expected " .. #expected .. " page events, got " .. #events)
            for i = 1, #expected do
                assert(events[i] == expected[i], string.format("event %d: %s ~= %s", i, tostring(events[i]), expected[i]))
            end
            done = true
        end)
        "#,
    )
    .exec()
    .unwrap();
    let start = std::time::Instant::now();
    for step in 0..8 {
        let report = super::super::scheduler::step(
            &lua,
            &sched,
            start + std::time::Duration::from_millis(step * 20),
            std::time::Duration::from_millis(100),
        );
        assert!(report.errors.is_empty(), "{:?}", report.errors);
    }
    assert!(lua.globals().get::<bool>("done").unwrap());
}

#[test]
fn ui_page_layout_keeps_its_destroyed_only_page_as_current_page() {
    // Roblox (checked on a server, 7 Dec 2026): destroying the current page
    // when it is the only one leaves CurrentPage on it (Parent nil) until a
    // page is added; with another page left, CurrentPage moves to that page.
    // MM2's EmoteController destroys its template row (Row1, the only page)
    // and reads CurrentPage.LayoutOrder: nil here raised "attempt to index nil
    // with 'LayoutOrder'".
    let (lua, _ctx, sched) = setup_lua_gui_world();
    lua.load(
        r#"
        done = false
        task.spawn(function()
            local pg = game:GetService("Players").tester.PlayerGui
            local sg = Instance.new("ScreenGui", pg)
            local pages = Instance.new("Frame", sg)
            local pl = Instance.new("UIPageLayout", pages)
            pl.SortOrder = Enum.SortOrder.LayoutOrder
            local row1 = Instance.new("Frame", pages)
            row1.Name = "Row1"
            row1.LayoutOrder = 1
            assert(pl.CurrentPage == row1)
            row1:Destroy()
            assert(pl.CurrentPage == row1, tostring(pl.CurrentPage))
            assert(pl.CurrentPage.LayoutOrder == 1 and pl.CurrentPage.Parent == nil)
            local row2 = Instance.new("Frame")
            row2.Name = "Row1"
            row2.LayoutOrder = 1
            row2.Parent = pages
            assert(pl.CurrentPage == row2)

            local other = Instance.new("Frame", sg)
            local pl2 = Instance.new("UIPageLayout", other)
            pl2.SortOrder = Enum.SortOrder.LayoutOrder
            local a = Instance.new("Frame", other)
            a.LayoutOrder = 1
            local b = Instance.new("Frame", other)
            b.LayoutOrder = 2
            assert(pl2.CurrentPage == a)
            a:Destroy()
            assert(pl2.CurrentPage == b)
            b:Destroy()
            assert(pl2.CurrentPage == b)
            done = true
        end)
        "#,
    )
    .exec()
    .unwrap();
    let start = std::time::Instant::now();
    for step in 0..4 {
        let report = super::super::scheduler::step(
            &lua,
            &sched,
            start + std::time::Duration::from_millis(step * 20),
            std::time::Duration::from_millis(100),
        );
        assert!(report.errors.is_empty(), "{:?}", report.errors);
    }
    assert!(lua.globals().get::<bool>("done").unwrap());
}

#[test]
fn ui_table_layout_aligns_rows_columns_and_fills_empty_space() {
    let (lua, _ctx, _sched) = setup_lua_gui_world();
    lua.load(
        r#"
        local pg = game:GetService("Players").tester.PlayerGui
        local sg = Instance.new("ScreenGui", pg)

        local tbl_frame = Instance.new("Frame", sg)
        tbl_frame.Position = UDim2.fromOffset(10, 20)
        tbl_frame.Size = UDim2.fromOffset(210, 110)

        local tl = Instance.new("UITableLayout", tbl_frame)
        tl.MajorAxis = Enum.TableMajorAxis.RowMajor
        tl.SortOrder = Enum.SortOrder.LayoutOrder
        tl.Padding = UDim2.fromOffset(10, 10)

        local r1 = Instance.new("Frame", tbl_frame)
        r1.LayoutOrder = 1
        local r1c1 = Instance.new("Frame", r1)
        r1c1.LayoutOrder = 1
        r1c1.Size = UDim2.fromOffset(60, 30)
        local r1c2 = Instance.new("Frame", r1)
        r1c2.LayoutOrder = 2
        r1c2.Size = UDim2.fromOffset(80, 40)

        local r2 = Instance.new("Frame", tbl_frame)
        r2.LayoutOrder = 2
        local r2c1 = Instance.new("Frame", r2)
        r2c1.LayoutOrder = 1
        r2c1.Size = UDim2.fromOffset(100, 25)
        local r2c2 = Instance.new("Frame", r2)
        r2c2.LayoutOrder = 2
        r2c2.Size = UDim2.fromOffset(50, 50)

        -- Col widths: max(60,100)=100, max(80,50)=80; Row heights: max(30,40)=40, max(25,50)=50
        assert(r1c1.AbsolutePosition == Vector2.new(10, 20), tostring(r1c1.AbsolutePosition))
        assert(r1c2.AbsolutePosition == Vector2.new(120, 20), tostring(r1c2.AbsolutePosition))
        assert(r2c1.AbsolutePosition == Vector2.new(10, 70), tostring(r2c1.AbsolutePosition))
        assert(r2c2.AbsolutePosition == Vector2.new(120, 70), tostring(r2c2.AbsolutePosition))
        assert(tl.AbsoluteContentSize == Vector2.new(190, 100), tostring(tl.AbsoluteContentSize))

        -- FillEmptySpaceColumns & FillEmptySpaceRows distribute leftover (20w -> +10/col, 10h -> +5/row)
        tl.FillEmptySpaceColumns = true
        tl.FillEmptySpaceRows = true
        tl:ApplyLayout()
        assert(r1c1.AbsoluteSize == Vector2.new(110, 45), tostring(r1c1.AbsoluteSize))
        assert(r1c2.AbsoluteSize == Vector2.new(90, 45), tostring(r1c2.AbsoluteSize))
        assert(r2c2.AbsolutePosition == Vector2.new(130, 75), tostring(r2c2.AbsolutePosition))
        "#,
    )
    .exec()
    .unwrap();
}

#[test]
fn ui_drag_references_use_local_position_and_rotation_and_follow_reparenting() -> mlua::Result<()> {
    let (lua, _ctx, _sched) = setup_lua_gui_world();
    lua.load(r#"
        local screen = Instance.new("ScreenGui",game:GetService("Players").tester.PlayerGui)
        local panel = Instance.new("Frame",screen)
        panel.Position, panel.Rotation = UDim2.new(0.5, 17, 0.25, 9), 60
        local item = Instance.new("Frame",panel)
        item.Position, item.Rotation = UDim2.fromOffset(18, 14), 15
        local drag = Instance.new("UIDragDetector",item)
        assert(drag:GetReferencePosition() == panel.Position and drag:GetReferenceRotation() == 60)
        local anchor = Instance.new("TextLabel",panel)
        anchor.Position, anchor.Rotation = UDim2.new(0.25,10,0.5,-20), 10
        drag.ReferenceUIInstance = anchor
        assert(drag:GetReferencePosition() == anchor.Position and drag:GetReferenceRotation() == 10)
        anchor.Position, anchor.Rotation = UDim2.fromScale(0.1,0.2), 90
        assert(drag:GetReferencePosition() == anchor.Position and drag:GetReferenceRotation() == 90)
        drag.ReferenceUIInstance = nil
        item.Parent = screen
        assert(drag:GetReferencePosition() == item.Position and drag:GetReferenceRotation() == 15)
        item.Parent = panel
        assert(drag:GetReferencePosition() == panel.Position and drag:GetReferenceRotation() == 60)
    "#).exec()
}

#[test]
fn gui_service_select_uses_visible_descendants_and_normal_focus_events() -> mlua::Result<()> {
    let (lua, _ctx, sched) = setup_lua_gui_world();
    lua.load(r#"
        local gui = game:GetService("GuiService")
        local pg = game:GetService("Players").tester.PlayerGui
        local screen = Instance.new("ScreenGui", pg)
        local menu = Instance.new("Frame", screen)
        menu.Size = UDim2.fromOffset(300,200)
        menu.Selectable, menu.SelectionOrder = true, -40
        local function button(parent, order, x)
            local button = Instance.new("TextButton", parent)
            button.Size = UDim2.fromOffset(80,30)
            button.Position = UDim2.fromOffset(x or 0,30)
            button.SelectionOrder = order
            return button
        end
        local other = button(screen,-50)
        local a, b = button(menu,5), button(menu,1,100)
        local hidden = button(menu,-3)
        hidden.Visible = false
        local unavailable = button(menu,-4)
        unavailable.Selectable = false
        local outside = button(menu,-5,900)
        local clip = Instance.new("Frame", menu)
        clip.Size, clip.ClipsDescendants = UDim2.fromOffset(100,100), true
        local clipped = button(clip,-10,120)
        local disabled = Instance.new("ScreenGui",pg)
        disabled.Enabled = false
        button(disabled,-100)
        history = {}
        b.SelectionGained:Connect(function() table.insert(history, "+b") end)
        b.SelectionLost:Connect(function() table.insert(history, "-b") end)
        a.SelectionGained:Connect(function() table.insert(history, "+a") end)
        gui:Select(menu)
        assert(gui.SelectedObject == b)
        gui:Select(menu)
        b.Visible = false
        gui:Select(menu)
        assert(gui.SelectedObject == a)
        clip.ClipsDescendants = false
        gui:Select(menu)
        assert(gui.SelectedObject == clipped)
        gui:Select(pg)
        assert(gui.SelectedObject == other)
        assert(not pcall(function() gui:Select("menu") end))
    "#).exec()?;
    let report = super::super::scheduler::step(
        &lua, &sched, std::time::Instant::now(), std::time::Duration::from_millis(100),
    );
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    lua.load("assert(table.concat(history, ',') == '+b,-b,+a', table.concat(history, ','))").exec()
}

#[test]
fn gamepad_destroying_menu_releases_parent_and_tuple_registrations() -> mlua::Result<()> {
    let (lua, ctx, _) = setup_lua_gui_world();
    lua.load(r#"
        local gui = game:GetService("GuiService")
        local root = game:GetService("Players").tester.PlayerGui
        for i=1,128 do
            local menu = Instance.new("ScreenGui",root)
            local button = Instance.new("TextButton",menu)
            gui:AddSelectionParent("Menu"..i,menu)
            gui:AddSelectionTuple("Tab"..i,button)
            gui.SelectedObject = button
            menu:Destroy()
        end
    "#).exec()?;
    with_gui_selection_state(&lua,&ctx, |state| {
        assert!(state.groups.is_empty());
        assert!(state.selected_object.is_none());
    });
    Ok(())
}

#[test]
fn gamepad_selection_groups_limit_real_navigation_and_release_on_remove() -> mlua::Result<()> {
    let (lua, ctx, sched) = setup_lua_gui_world();
    use crate::rust_host::input;
    input::update_capabilities(&lua, &json!({"GamepadEnabled":true}))?;
    lua.load(r#"
        gs = game:GetService("GuiService")
        ui = game:GetService("UserInputService")
        pad = Enum.UserInputType.Gamepad1
        ui:SetNavigationGamepad(pad, true)
        local screen = Instance.new("ScreenGui",game:GetService("Players").tester.PlayerGui)
        menu = Instance.new("Frame",screen)
        menu.Size = UDim2.fromOffset(560,290)
        local function button(parent, x)
            local b = Instance.new("TextButton",parent)
            b.Size,b.Position = UDim2.fromOffset(40,30),UDim2.fromOffset(x,40)
            return b
        end
        a,b,c,d = button(menu,10),button(screen,100),button(menu,210),button(screen,320)
        gs.SelectedObject = a
        assert(select('#',gs:AddSelectionParent("popup",menu)) == 0)
    "#).exec()?;
    let press = |key: &str| {
        input::action(&lua, &ctx, &json!({"events":[
            {"phase":"begin","input_type":"Gamepad1","key_code":key},
            {"phase":"end","input_type":"Gamepad1","key_code":key}
        ]}))
    };
    press("DPadRight")?;
    lua.load(r#"
        assert(gs.SelectedObject == c, "skip outside")
        assert(ui.PreferredInput == Enum.PreferredInput.Gamepad)
        assert(ui:GetLastInputType() == pad)
        assert(ui:GetGamepadConnected(pad) and #ui:GetNavigationGamepads() == 8)
        assert(ui:GamepadSupports(pad, Enum.KeyCode.DPadRight))
        assert(not ui:IsGamepadButtonDown(pad,Enum.KeyCode.DPadRight))
    "#).exec()?;
    press("DPadRight")?;
    lua.load("assert(gs.SelectedObject == c); gs:RemoveSelectionGroup('popup')").exec()?;
    press("DPadRight")?;
    lua.load(r#"
        assert(gs.SelectedObject == d)
        gs:AddSelectionTuple("custom", a,b,d)
        assert(not pcall(function() gs:AddSelectionTuple("custom", d,workspace or 123) end))
    "#).exec()?;
    press("DPadLeft")?;
    lua.load("assert(gs.SelectedObject == b); gs:RemoveSelectionGroup('custom'); gs.GuiNavigationEnabled = false").exec()?;
    press("DPadRight")?;
    lua.load("assert(not gs.GuiNavigationEnabled and gs.SelectedObject == b); gs.GuiNavigationEnabled = true; b.NextSelectionRight = d").exec()?;
    press("DPadRight")?;
    lua.load("assert(gs.SelectedObject == d); ui:SetNavigationGamepad(pad,false)").exec()?;
    press("DPadLeft")?;
    lua.load(r#"
        assert(gs.SelectedObject == d and #ui:GetNavigationGamepads() == 7)
        ui:SetNavigationGamepad(pad,true)
        gs.SelectedObject = c
        menu.SelectionGroup = true
        menu.SelectionBehaviorRight = Enum.SelectionBehavior.Stop
        clicks = 0
        c.Activated:Connect(function(input,count)
            assert(input.KeyCode == Enum.KeyCode.ButtonA and count == 1)
            clicks += 1
        end)
    "#).exec()?;
    press("DPadRight")?;
    press("ButtonA")?;
    let report = super::super::scheduler::step(
        &lua, &sched, std::time::Instant::now(), std::time::Duration::from_millis(100),
    );
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    lua.load("assert(gs.SelectedObject == c and clicks == 1); menu.SelectionBehaviorRight = Enum.SelectionBehavior.Escape").exec()?;
    press("DPadRight")?;
    lua.load("assert(gs.SelectedObject == d)").exec()
}

#[test]
fn gui_service_select_is_not_capped_by_the_render_transport() -> mlua::Result<()> {
    let (lua, _ctx, _sched) = setup_lua_gui_world();
    lua.load(r#"
        local gui = game:GetService("GuiService")
        local pg = game:GetService("Players").tester.PlayerGui
        local screen = Instance.new("ScreenGui", pg)
        local button = Instance.new("ImageButton", screen)
        button.Size = UDim2.fromOffset(50, 50)
        button.SelectionOrder = -1
        for i=1, 605 do
            local sibling = Instance.new("Frame", screen)
            sibling.Size = UDim2.fromOffset(50, 50)
            sibling.Selectable = true
        end
        gui:Select(screen)
        assert(gui.SelectedObject == button)
    "#).exec()
}

#[test]
fn gui_service_screen_resolution_selected_object_and_selection_signals() {
    let (lua, _ctx, sched) = setup_lua_gui_world();
    lua.load(
        r#"
        done = false
        task.spawn(function()
            local gs = game:GetService("GuiService")
            local pg = game:GetService("Players").tester.PlayerGui
            local sg = Instance.new("ScreenGui", pg)

            assert(gs:GetScreenResolution() == Vector2.new(800, 600), tostring(gs:GetScreenResolution()))
            assert(gs.AutoSelectGuiEnabled == true)
            assert(gs.SelectedObject == nil)

            local log = {}
            gs.Changed:Connect(function(prop)
                table.insert(log, "gs:" .. prop)
            end)

            gs.AutoSelectGuiEnabled = false
            assert(gs.AutoSelectGuiEnabled == false)
            -- Roblox (checked with oc-luau): bool properties take any value by truthiness ("no" would set it
            -- to true), so no failing write is checked here.

            local b1 = Instance.new("TextButton", sg)
            b1.Name = "Btn1"
            local b2 = Instance.new("TextButton", sg)
            b2.Name = "Btn2"

            b1.SelectionGained:Connect(function()
                table.insert(log, "b1:Gained")
            end)
            b1.SelectionLost:Connect(function()
                table.insert(log, "b1:Lost")
            end)
            b2.SelectionGained:Connect(function()
                table.insert(log, "b2:Gained")
            end)
            b2.SelectionLost:Connect(function()
                table.insert(log, "b2:Lost")
            end)

            gs.SelectedObject = b1
            assert(gs.SelectedObject == b1)
            gs.SelectedObject = b1 -- idempotent

            gs.SelectedObject = b2
            assert(gs.SelectedObject == b2)

            gs.SelectedObject = nil
            assert(gs.SelectedObject == nil)

            -- Destroying selected object clears SelectedObject cleanly
            gs.SelectedObject = b1
            b1:Destroy()
            assert(gs.SelectedObject == nil)
            assert(not pcall(function() gs.SelectedObject = b1 end))
            assert(not pcall(function() gs.SelectedObject = Instance.new("Part") end))
            task.wait()

            local expected = {
                "gs:AutoSelectGuiEnabled",
                "gs:SelectedObject",
                "b1:Gained",
                "gs:SelectedObject",
                "b1:Lost",
                "b2:Gained",
                "gs:SelectedObject",
                "b2:Lost",
                "gs:SelectedObject",
                "b1:Gained",
            }
            assert(#log == #expected, "unexpected selection log count: " .. #log)
            for i = 1, #expected do
                assert(log[i] == expected[i], string.format("log %d: %s ~= %s", i, tostring(log[i]), expected[i]))
            end
            done = true
        end)
        "#,
    )
    .exec()
    .unwrap();
    let start = std::time::Instant::now();
    for step in 0..8 {
        let report = super::super::scheduler::step(
            &lua,
            &sched,
            start + std::time::Duration::from_millis(step * 20),
            std::time::Duration::from_millis(100),
        );
        assert!(report.errors.is_empty(), "{:?}", report.errors);
    }
    assert!(lua.globals().get::<bool>("done").unwrap());

    // Headless world without display snapshot falls back to 1920x1080
    let headless_lua = mlua::Lua::new();
    let headless_data = json!({
        "version": 1,
        "sequence": 0,
        "services": {"GuiService": "gs"},
        "nodes": [
            {"id": "game", "class_name": "DataModel", "name": "game"},
            {"id": "gs", "class_name": "GuiService", "name": "GuiService", "parent": "game"}
        ]
    });
    let headless_ctx = Rc::new(RefCell::new(
        world::World::from_snapshot(&headless_data, None).unwrap(),
    ));
    super::super::value_types::install(&headless_lua).unwrap();
    super::super::numeric::install(&headless_lua).unwrap();
    world::install(&headless_lua, &headless_ctx).unwrap();
    install(&headless_lua, &headless_ctx).unwrap();
    let res: [f64; 2] = headless_lua
        .load("local r = game:GetService('GuiService'):GetScreenResolution(); return {r.X, r.Y}")
        .eval()
        .unwrap();
    assert_eq!(res, [1920.0, 1080.0]);
}

#[test]
fn projected_ui_constraints_and_page_table_layouts_do_not_materialize_node_wrappers() {
    use crate::engine_world_projection::ProjectionContext;
    use crate::engine_world_view::SharedWorldView;
    use rove_client_core::world::WorldStore;

    let store = WorldStore::from_snapshot(&json!({
        "version": 1,
        "sequence": 4,
        "nodes": [
            {"id": "game", "class_name": "DataModel", "name": "Game", "parent": null, "properties": {}},
            {"id": "players", "class_name": "Players", "name": "Players", "parent": "game", "properties": {}},
            {"id": "player", "class_name": "Player", "name": "tester", "parent": "players", "properties": {}},
            {"id": "pg", "class_name": "PlayerGui", "name": "PlayerGui", "parent": "player", "properties": {}},
            {"id": "sg", "class_name": "ScreenGui", "name": "HubScreen", "parent": "pg", "properties": {"Enabled": true}},
            {"id": "win", "class_name": "Frame", "name": "Window", "parent": "sg", "properties": {
                "Position": {"$udim2": [{"$udim": [0, 20]}, {"$udim": [0, 30]}]},
                "Size": {"$udim2": [{"$udim": [0, 200]}, {"$udim": [0, 150]}]},
                "Visible": true
            }},
            {"id": "win_scale", "class_name": "UIScale", "name": "UIScale", "parent": "win", "properties": {"Scale": 1.5}},
            {"id": "win_sc", "class_name": "UISizeConstraint", "name": "UISizeConstraint", "parent": "win", "properties": {
                "MinSize": {"$vector2": [100, 100]},
                "MaxSize": {"$vector2": [400, 200]}
            }},
            {"id": "win_ar", "class_name": "UIAspectRatioConstraint", "name": "UIAspectRatioConstraint", "parent": "win", "properties": {
                "AspectRatio": 1.5,
                "AspectType": {"$enum": {"value": 0}},
                "DominantAxis": {"$enum": {"value": 0}}
            }},
            {"id": "pages", "class_name": "Frame", "name": "Pages", "parent": "win", "properties": {
                "Position": {"$udim2": [{"$udim": [0, 0]}, {"$udim": [0, 0]}]},
                "Size": {"$udim2": [{"$udim": [1, 0]}, {"$udim": [1, 0]}]},
                "Visible": true
            }},
            {"id": "pl", "class_name": "UIPageLayout", "name": "UIPageLayout", "parent": "pages", "properties": {
                "FillDirection": {"$enum": {"value": 0}},
                "SortOrder": {"$enum": {"value": 2}},
                "Padding": {"$udim": [0, 10]}
            }},
            {"id": "p0", "class_name": "Frame", "name": "Page0", "parent": "pages", "properties": {
                "Size": {"$udim2": [{"$udim": [1, 0]}, {"$udim": [1, 0]}]},
                "LayoutOrder": 1, "Visible": true
            }},
            {"id": "p1", "class_name": "Frame", "name": "Page1", "parent": "pages", "properties": {
                "Size": {"$udim2": [{"$udim": [1, 0]}, {"$udim": [1, 0]}]},
                "LayoutOrder": 2, "Visible": true
            }},
            {"id": "tbl", "class_name": "Frame", "name": "Table", "parent": "p0", "properties": {
                "Size": {"$udim2": [{"$udim": [1, 0]}, {"$udim": [1, 0]}]},
                "Visible": true
            }},
            {"id": "tl", "class_name": "UITableLayout", "name": "UITableLayout", "parent": "tbl", "properties": {
                "MajorAxis": {"$enum": {"value": 0}},
                "SortOrder": {"$enum": {"value": 2}}
            }},
            {"id": "row0", "class_name": "Frame", "name": "Row0", "parent": "tbl", "properties": {
                "LayoutOrder": 1, "Visible": true
            }},
            {"id": "cell0", "class_name": "TextLabel", "name": "Cell0", "parent": "row0", "properties": {
                "Size": {"$udim2": [{"$udim": [0, 40]}, {"$udim": [0, 20]}]},
                "LayoutOrder": 1, "Visible": true, "Text": "Item"
            }}
        ]
    }))
    .unwrap();
    let proj_ctx = ProjectionContext::from_parts(Arc::new(HashMap::new()), HashMap::new());
    let shared = SharedWorldView::projected(store.view(), proj_ctx);
    let header = json!({
        "version": 1,
        "sequence": 4,
        "local_player": "player",
        "display": {"size": [800, 600], "device_insets": [0, 0, 0, 0], "core_insets": [0, 0, 0, 0]},
        "services": {"Players": "players"}
    });
    let lua = mlua::Lua::new();
    let ctx = Rc::new(RefCell::new(
        world::World::from_snapshot(&header, Some(&shared)).unwrap(),
    ));
    super::super::scheduler::install(
        &lua,
        &Rc::new(RefCell::new(super::super::scheduler::Scheduler::new())),
    )
    .unwrap();
    super::super::errors::install(&lua).unwrap();
    super::super::enums::install(&lua).unwrap();
    super::super::numeric::install(&lua).unwrap();
    super::super::value_types::install(&lua).unwrap();
    world::install(&lua, &ctx).unwrap();
    install(&lua, &ctx).unwrap();

    let baseline_materialized = ctx.borrow().nodes.materialized_count();
    let watched = [
        "sg", "win", "win_scale", "win_sc", "win_ar", "pages", "pl", "p0", "p1", "tbl", "tl",
        "row0", "cell0",
    ];
    for id in watched {
        assert!(
            !ctx.borrow().nodes.is_materialized(id),
            "{id} unexpectedly materialized at baseline"
        );
    }

    // win: 200*1.5 = 300, 150*1.5 = 225 -> clamped by MaxSize(400*1.5=600, 200*1.5=300) -> (300, 225) -> AspectRatio 1.5 -> (300, 200)
    assert_eq!(layout_bounds(&ctx, "win").unwrap(), [20., 30., 300., 200., 0.]);
    assert_eq!(layout_bounds(&ctx, "p0").unwrap(), [20., 30., 300., 200., 0.]);
    // p1 sits after p0 (300) + Padding (10 * 1.5 = 15) -> x = 335
    assert_eq!(layout_bounds(&ctx, "p1").unwrap(), [335., 30., 300., 200., 0.]);
    // cell0 inside p0->tbl->row0 has offset size (40, 20) scaled by 1.5 -> (60, 30) at (20, 30)
    assert_eq!(layout_bounds(&ctx, "cell0").unwrap(), [20., 30., 60., 30., 0.]);

    let rendered = render(&ctx).unwrap();
    assert!(!rendered["gui"].as_array().unwrap().is_empty());

    assert_eq!(ctx.borrow().nodes.materialized_count(), baseline_materialized);
    for id in watched {
        assert!(
            !ctx.borrow().nodes.is_materialized(id),
            "{id} materialized during constraint/page/table layout"
        );
    }
}

#[test]
fn gui_inset_areas_are_relative_to_the_core_origin_and_follow_the_display() {
    let (lua, ctx, _sched) = setup_lua_gui_world();
    ctx.borrow_mut().snapshot["display"] = json!({
        "size":[851,392], "device_insets":[59,0,59,21],
        "core_insets":[59,58,59,21], "topbar_insets":[163,4,62,338]
    });
    lua.load(r#"
        gs = game:GetService("GuiService")
        mode = Enum.ScreenInsets
        local function check(kind, x0, y0, x1, y1)
            local area = gs:GetInsetArea(kind)
            assert(typeof(area)=="Rect")
            assert(area.Min == Vector2.new(x0,y0) and area.Max == Vector2.new(x1,y1), tostring(area))
            local sg = Instance.new("ScreenGui", game:GetService("Players").tester.PlayerGui)
            sg.ScreenInsets = kind
            assert(sg.AbsolutePosition == area.Min and sg.AbsoluteSize == area.Max - area.Min)
        end
        check(mode.None,-59,-58,792,334)
        check(mode.DeviceSafeInsets,0,-58,733,313)
        check(mode.CoreUISafeInsets,0,0,733,313)
        check(mode.TopbarSafeInsets,104,-54,730,-4)
        assert(not pcall(function() gs:GetInsetArea(Enum.KeyCode.Space) end))
    "#).exec().unwrap();
    ctx.borrow_mut().snapshot["display"] = json!({"size":[900,650],"core_insets":[0,58,0,0]});
    lua.load(r#"
        local area = gs:GetInsetArea(mode.TopbarSafeInsets)
        assert(area.Min == Vector2.new(104,-58) and area.Max == Vector2.new(900,0))
        assert(gs:GetInsetArea(mode.CoreUISafeInsets).Max == Vector2.new(900,592))
    "#).exec().unwrap();
}

#[test]
fn gui_gameplay_paused_notifications_can_be_disabled_and_reenabled() {
    let (lua, _ctx, _sched) = setup_lua_gui_world();
    lua.load(r#"
        local gs = game:GetService("GuiService")
        assert(gs:GetGameplayPausedNotificationEnabled() == true)
        gs:SetGameplayPausedNotificationEnabled(false)
        assert(game.GuiService:GetGameplayPausedNotificationEnabled() == false)
        gs:SetGameplayPausedNotificationEnabled(true)
        assert(gs:GetGameplayPausedNotificationEnabled() == true)
    "#).exec().unwrap();
}

#[test]
fn topbar_safe_insets_use_the_topbar_area_when_the_host_gives_none() {
    // HD Admin's topbar icons (TopbarPlus) size a ScreenGui with
    // ScreenInsets = TopbarSafeInsets; that used to error.
    let (lua, _ctx, _sched) = setup_lua_gui_world();
    lua.load(r#"
        local s = Instance.new("ScreenGui", game:GetService("Players").tester.PlayerGui)
        s.ScreenInsets = Enum.ScreenInsets.TopbarSafeInsets
        local p, z = s.AbsolutePosition, s.AbsoluteSize
        local inset = game:GetService("GuiService").TopbarInset
        assert(z.X > 0, tostring(z))
        assert(z.Y == inset.Height, tostring(z) .. " vs " .. tostring(inset))
        assert(p.X + z.X <= 801, tostring(p)) -- the test display is 800 wide
    "#).exec().unwrap();
}

#[test]
fn nested_automatic_size_grows_with_content() {
    let (lua, _ctx, _sched) = setup_lua_gui_world();
    lua.load(
        r#"
        local pg = game:GetService("Players").tester.PlayerGui
        local sg = Instance.new("ScreenGui", pg)
        local out = {}
        for _, withList in {false, true} do
            local outer = Instance.new("Frame") outer.Size = UDim2.fromOffset(300, 0)
            outer.AutomaticSize = Enum.AutomaticSize.Y outer.Parent = sg
            if withList then Instance.new("UIListLayout", outer) end
            local mid = Instance.new("Frame") mid.Size = UDim2.new(1, 0, 0, 0)
            mid.AutomaticSize = Enum.AutomaticSize.Y mid.Parent = outer
            local t = Instance.new("Frame") t.Size = UDim2.fromOffset(90, 20) t.Parent = mid
            table.insert(out, tostring(withList) .. ":" .. tostring(outer.AbsoluteSize) .. "/" .. tostring(mid.AbsoluteSize))
        end
        local got = table.concat(out, " ")
        assert(got == "false:300, 20/300, 20 true:300, 20/300, 20", got)
        "#,
    )
    .exec()
    .unwrap();
}


#[test]
fn haptic_service_takes_motor_calls_without_a_device() {
    let lua = mlua::Lua::new();
    let data = json!({"version":1,"sequence":0,"display":{"size":[1920,1080]},
        "services":{"HapticService":"hap"},"nodes":[
            {"id":"game","class_name":"DataModel","name":"game"},
            {"id":"hap","class_name":"HapticService","name":"HapticService","parent":"game"}
        ]});
    let ctx = Rc::new(RefCell::new(world::World::from_snapshot(&data, None).unwrap()));
    world::install(&lua, &ctx).unwrap();
    let out: (bool, bool, f64) = lua.load(r#"
        local H = game:GetService("HapticService")
        local pad, large = "Gamepad1", "Large" -- enum names cast to their items
        H:SetMotor(pad, large, 0.5)
        -- Roblox (checked for enums): a missing enum argument is an error.
        assert(not pcall(H.SetMotor, H, nil, nil, 0.5))
        return H:IsMotorSupported(pad, large), H:IsVibrationSupported(pad), H:GetMotor(pad, large)
    "#).eval().unwrap();
    assert_eq!(out, (false, false, 0.0));
}

/// AutomaticSize on a ScrollingFrame sizes the frame to its contents, as on
/// any GuiObject; Rove used to raise an invented error from AbsoluteSize
/// (Brookhaven's GuiManager.ListView reads it while filling a list).
#[test]
fn scrolling_frames_take_automatic_size_like_any_frame() {
    let (lua, _ctx, _sched) = setup_lua_gui_world();
    lua.load(
        r#"
        local sg = Instance.new("ScreenGui", game:GetService("Players").tester.PlayerGui)
        local list = Instance.new("ScrollingFrame", sg)
        list.Size = UDim2.fromOffset(100, 0)
        list.AutomaticSize = Enum.AutomaticSize.Y
        local row = Instance.new("Frame", list)
        row.Size = UDim2.fromOffset(80, 150)
        local size = list.AbsoluteSize
        assert(size.X == 100 and size.Y >= 150, tostring(size))
        "#,
    )
    .exec()
    .unwrap();
}

/// A client's GuiService holds a ScreenshotHud from the start.
#[test]
fn gui_service_holds_a_screenshot_hud() {
    let (lua, _ctx, _sched) = setup_lua_gui_world();
    lua.load(
        r#"
        local hud = game:GetService("GuiService"):FindFirstChild("ScreenshotHud")
        assert(hud and hud.ClassName == "ScreenshotHud", tostring(hud))
        assert(game:GetService("GuiService"):FindFirstChildOfClass("ScreenshotHud") == hud)
        assert(hud.Archivable == true and hud.Visible == false)
        "#,
    )
    .exec()
    .unwrap();
}

// Read on a real 0.751 client, 23 Dec 2026 (Work at a Pizza Place and
// Brookhaven): GUI kept off the screen (a ScreenGui in ReplicatedStorage or
// StarterGui) is still laid out for script reads, so TextBounds,
// AbsoluteContentSize and AbsoluteCellSize answer measured values rather than
// 0, 0; a BillboardGui kept outside Workspace reads 0, 0 and its grid's cells
// are one pixel; a Frame in a ModuleScript is sized against 0, 0.
#[test]
fn off_screen_gui_is_measured_like_the_real_client() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join("tests/fixtures");
    let text_ctx = crate::engine_text_measure::Context::new(Some(std::sync::Arc::new(
        crate::engine_services::local_text::LocalTextBackend::new(root),
    )));
    let _scope = crate::engine_text_measure::enter(&text_ctx);

    let (lua, _ctx, _sched) = setup_lua_gui_world();
    lua.load(
        r#"
        local storage = game:GetService("StarterGui")
        local sg = Instance.new("ScreenGui", storage)
        -- The screen less nothing (this display has no insets).
        assert(sg.AbsoluteSize == Vector2.new(800, 600), tostring(sg.AbsoluteSize))
        local panel = Instance.new("Frame", sg)
        panel.Size = UDim2.new(0.5, 0, 0, 40)
        assert(panel.AbsoluteSize == Vector2.new(400, 40), tostring(panel.AbsoluteSize))

        local label = Instance.new("TextLabel", panel)
        label.Size = UDim2.fromScale(1, 1)
        label.TextSize = 14
        label.Text = "Hello"
        -- The default face is Legacy, whose lines are 1.5 x TextSize tall
        -- (GetTextSize reads 136x21 for "Hello World 123" at 14 on a real
        -- 0.751 client, 23 Dec 2026).
        assert(label.TextBounds.X > 0 and label.TextBounds.Y == 21, tostring(label.TextBounds))
        -- An empty button still has one line: 0, TextSize (real: V2(0,14)).
        local button = Instance.new("TextButton", panel)
        button.Size = UDim2.fromScale(1, 1)
        button.TextSize = 14
        button.Text = ""
        assert(button.TextBounds == Vector2.new(0, 14), tostring(button.TextBounds))
        local box = Instance.new("TextBox", panel)
        box.Size = UDim2.fromScale(1, 1)
        box.TextSize = 14
        box.Text = "x"
        assert(box.TextBounds.X > 0 and box.TextBounds.Y == 21, tostring(box.TextBounds))

        local list_frame = Instance.new("Frame", sg)
        list_frame.Size = UDim2.fromOffset(300, 300)
        local list = Instance.new("UIListLayout", list_frame)
        list.Padding = UDim.new(0, 0)
        for i = 1, 2 do
            local item = Instance.new("Frame", list_frame)
            item.Size = UDim2.fromOffset(50, 20)
        end
        assert(list.AbsoluteContentSize == Vector2.new(50, 40), tostring(list.AbsoluteContentSize))

        local grid_frame = Instance.new("Frame", sg)
        grid_frame.Size = UDim2.fromOffset(400, 300)
        local grid = Instance.new("UIGridLayout", grid_frame)
        grid.CellSize = UDim2.new(0.25, 0, 0, 30)
        grid.CellPadding = UDim2.new()
        Instance.new("Frame", grid_frame)
        assert(grid.AbsoluteCellSize == Vector2.new(100, 30), tostring(grid.AbsoluteCellSize))
        assert(grid.AbsoluteContentSize == Vector2.new(100, 30), tostring(grid.AbsoluteContentSize))

        -- A BillboardGui kept in storage is drawn nowhere: 0, 0 whatever its Size.
        local folder = Instance.new("Folder", storage)
        local billboard = Instance.new("BillboardGui", folder)
        billboard.Size = UDim2.fromOffset(400, 400)
        assert(billboard.AbsoluteSize == Vector2.zero, tostring(billboard.AbsoluteSize))
        local bb_list = Instance.new("UIListLayout", billboard)
        local icon = Instance.new("ImageLabel", billboard)
        icon.Size = UDim2.new(1, 0, 0.4, 0)
        assert(bb_list.AbsoluteContentSize == Vector2.zero, tostring(bb_list.AbsoluteContentSize))
        local billboard2 = Instance.new("BillboardGui", folder)
        local container = Instance.new("ScrollingFrame", billboard2)
        container.Size = UDim2.fromScale(1, 1)
        local cells = Instance.new("UIGridLayout", container)
        cells.CellSize = UDim2.fromScale(0.22, 0.22)
        cells.CellPadding = UDim2.fromScale(0.02, 0.02)
        Instance.new("Frame", container).Size = UDim2.fromScale(1, 1)
        assert(cells.AbsoluteCellSize == Vector2.one, tostring(cells.AbsoluteCellSize))
        assert(cells.AbsoluteContentSize == Vector2.one, tostring(cells.AbsoluteContentSize))

        -- No layer at all: offsets count, scale is of 0, 0.
        local module = Instance.new("ModuleScript", storage)
        local header = Instance.new("Frame", module)
        header.Size = UDim2.new(1, 0, 0, 32)
        assert(header.AbsoluteSize == Vector2.new(0, 32), tostring(header.AbsoluteSize))

        -- With no parent there is nothing to measure.
        local loose = Instance.new("TextLabel")
        loose.Text = "Hello"
        assert(loose.TextBounds == Vector2.zero, tostring(loose.TextBounds))
        "#,
    )
    .exec()
    .unwrap();
}

// Only GUI that hangs off the DataModel goes through the measuring pass: a
// tree built outside it (an unparented ScreenGui or Folder) keeps the display
// fallback, so a full-size child still matches its ScreenGui.
#[test]
fn gui_built_outside_the_data_model_keeps_the_display_fallback() {
    let (lua, _ctx, _sched) = setup_lua_gui_world();
    lua.load(
        r#"
        local sg = Instance.new("ScreenGui")
        local fill = Instance.new("Frame", sg)
        fill.Size = UDim2.fromScale(1, 1)
        assert(fill.AbsoluteSize == sg.AbsoluteSize, tostring(fill.AbsoluteSize) .. " vs " .. tostring(sg.AbsoluteSize))

        local folder = Instance.new("Folder")
        local header = Instance.new("Frame", folder)
        header.Size = UDim2.new(1, 0, 0, 32)
        assert(header.AbsoluteSize == Vector2.new(800, 32), tostring(header.AbsoluteSize))

        -- Once in the DataModel the same Folder is no layer: 0, 32.
        folder.Parent = game:GetService("StarterGui")
        assert(header.AbsoluteSize == Vector2.new(0, 32), tostring(header.AbsoluteSize))
        "#,
    )
    .exec()
    .unwrap();
}
