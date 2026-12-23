//! Received values a real client shows under a NotReplicated name, and the
//! script Source it never shows. Values read on a real 0.751 client, 23 Dec
//! 2026 (Work at a Pizza Place).
use super::world::{get_property, World, WorldRef};
use mlua::Lua;
use serde_json::{json, Value as Json};
use std::{cell::RefCell, collections::HashMap, rc::Rc};

fn hex(text: &str) -> String {
    text.bytes().map(|b| format!("{b:02x}")).collect()
}

fn received() -> Json {
    let grey = json!({"$color3":[163.0/255.0, 162.0/255.0, 165.0/255.0]});
    let part = |id: &str, which: i64| json!({"id":id,"class_name":"BodyPartDescription","name":"BodyPartDescription",
        "parent":"hd","server_owned":true,"received_creation_complete":true,"properties":{
            "BodyPart":{"$enum":{"type":"BodyPart","value":which}},"Color":grey,"AssetId":100 + which}});
    let udim = json!({"$udim":[0.05,0]});
    // A server sends script code as compiled bytes in Source.
    let bytecode = String::from_utf8(vec![6, 3, 1, 0, 0, 0, 1, 2]).unwrap();
    json!({"version":1,"sequence":3,"services":{"Workspace":"ws","ReplicatedStorage":"rs"},"nodes":[
        {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{},"server_owned":true},
        {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{},"server_owned":true},
        {"id":"rs","class_name":"ReplicatedStorage","name":"ReplicatedStorage","parent":"game","properties":{},"server_owned":true},
        {"id":"head","class_name":"Part","name":"Head","parent":"ws","properties":{},"server_owned":true},
        {"id":"decal","class_name":"Decal","name":"Decal","parent":"head","server_owned":true,"received_creation_complete":true,
            "properties":{"Texture":"rbxassetid://7132019",
                "TextureContent":{"$content":{"source_type":1,"uri_hex":hex("rbxassetid://7132019")}}}},
        {"id":"tex","class_name":"Texture","name":"Texture","parent":"head","server_owned":true,"received_creation_complete":true,
            "properties":{"Texture":"rbxassetid://168194931"}},
        {"id":"corner","class_name":"UICorner","name":"UICorner","parent":"rs","server_owned":true,"received_creation_complete":true,
            "properties":{"TopLeftRadius":udim,"TopRightRadius":udim,"BottomLeftRadius":udim,"BottomRightRadius":udim}},
        {"id":"lib","class_name":"ModuleScript","name":"Library","parent":"rs","server_owned":true,"properties":{"Source":bytecode}},
        {"id":"link","class_name":"PackageLink","name":"PackageLink","parent":"lib","server_owned":true,"received_creation_complete":true,
            "properties":{"PackageIdSerialize":"rbxassetid://4999905445","VersionIdSerialize":10}},
        {"id":"ls","class_name":"LocalScript","name":"LocalScript","parent":"rs","server_owned":true,
            "properties":{"Source":{"$bytes_hex":"0603010000000102"}}},
        {"id":"video","class_name":"VideoFrame","name":"VideoFrame","parent":"rs","server_owned":true,"received_creation_complete":true,
            "properties":{"PlayingReplicating":true,"Looped":true}},
        {"id":"box","class_name":"TextBox","name":"TextBox","parent":"rs","server_owned":true,"received_creation_complete":true,
            "properties":{"Text":"#ffffff"}},
        {"id":"hum","class_name":"Humanoid","name":"Humanoid","parent":"ws","properties":{},"server_owned":true},
        {"id":"hd","class_name":"HumanoidDescription","name":"HumanoidDescription","parent":"hum","server_owned":true,
            "received_creation_complete":true,"properties":{}},
        part("bh", 0), part("bt", 1), part("bla", 2), part("bra", 3), part("bll", 4), part("brl", 5)
    ]})
}

fn worlds() -> Vec<WorldRef> {
    use crate::{engine_world_projection::ProjectionContext, engine_world_view::SharedWorldView};
    use rove_client_core::{schema::Schema, world::WorldStore};
    let snapshot = received();
    let schema = Schema {
        version: 3, flags: 0, enums: vec![], classes: vec![], properties: vec![], events: vec![],
        strings: vec![], names: vec![], lr_types: vec![], parent_property_id: 0, decoded_bytes: 0,
    };
    let projection = ProjectionContext::new(&schema, HashMap::new()).unwrap();
    let store = WorldStore::from_snapshot(&snapshot).unwrap();
    let view = SharedWorldView::projected(store.view(), projection);
    [false, true]
        .into_iter()
        .map(|shared| Rc::new(RefCell::new(World::from_snapshot(&snapshot, shared.then_some(&view)).unwrap())))
        .collect()
}

#[test]
fn received_views_of_replicated_fields_read_those_fields() {
    for world in worlds() {
        let read = |id: &str, key: &str| get_property(&world, id, key).unwrap();
        assert_eq!(read("decal", "ColorMap"), json!("rbxassetid://7132019"));
        assert_eq!(read("decal", "ColorMapContent")["$content"]["uri_hex"], json!(hex("rbxassetid://7132019")));
        assert_eq!(read("tex", "ColorMap"), json!("rbxassetid://168194931"));
        assert_eq!(read("corner", "CornerRadius"), json!({"$udim":[0.05,0]}));
        assert_eq!(read("link", "PackageId"), json!("rbxassetid://4999905445"));
        assert_eq!(read("link", "PackageContent")["$content"]["uri_hex"], json!(hex("rbxassetid://4999905445")));
        assert_eq!(read("video", "Playing"), json!(true));
        for (key, which) in [("HeadColor", 0), ("TorsoColor", 1), ("LeftArmColor", 2),
            ("RightArmColor", 3), ("LeftLegColor", 4), ("RightLegColor", 5)]
        {
            let channels = read("hd", key)["$color3"].clone();
            let byte = |i: usize| (channels[i].as_f64().unwrap() * 255.0).round() as i64;
            assert_eq!((byte(0), byte(1), byte(2)), (163, 162, 165), "{key}");
            let asset = ["Head", "Torso", "LeftArm", "RightArm", "LeftLeg", "RightLeg"][which];
            assert_eq!(read("hd", asset).as_i64(), Some(100 + which as i64), "{asset}");
        }
    }
}

#[test]
fn scripts_read_received_views_and_never_received_source() -> mlua::Result<()> {
    for world in worlds() {
        let lua = Lua::new();
        let queue = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
        super::scheduler::install(&lua, &queue)?;
        super::install_bindings(&lua, &world)?;
        lua.load(r#"
            local rs = game:GetService("ReplicatedStorage")
            local decal = workspace.Head.Decal
            assert(decal.ColorMap == "rbxassetid://7132019" and decal.ColorMap == decal.Texture, decal.ColorMap .. "|" .. decal.Texture)
            assert(decal.ColorMapContent.Uri == "rbxassetid://7132019")
            assert(rs.UICorner.CornerRadius == rs.UICorner.TopLeftRadius and rs.UICorner.CornerRadius.Scale > 0.049, tostring(rs.UICorner.CornerRadius))
            local link = rs.Library.PackageLink
            assert(link.PackageId == "rbxassetid://4999905445", link.PackageId)
            assert(link.VersionNumber == 10)
            assert(not pcall(function() return link.SerializedDefaultAttributes end))
            assert(rs.VideoFrame.Playing == true)
            local hd = workspace.Humanoid.HumanoidDescription
            assert(hd.HeadColor == Color3.fromRGB(163, 162, 165), tostring(hd.HeadColor))
            assert(hd.RightLegColor == hd.HeadColor)

            -- The client never holds script text: received bytes read "".
            assert(rs.Library.Source == "" and rs.LocalScript.Source == "")
            assert(rs.Library:Clone().Source == "")
            -- Text set or made here reads back, on a received script too.
            local made = Instance.new("ModuleScript")
            assert(made.Source == "")
            made.Source = "return 1"
            assert(made.Source == "return 1" and made:Clone().Source == "return 1")
            rs.LocalScript.Source = "print(1)"
            assert(rs.LocalScript.Source == "print(1)")

            -- A received TextBox nobody is editing reads its stored cursor.
            assert(rs.TextBox.CursorPosition == 1 and rs.TextBox.SelectionStart == -1, tostring(rs.TextBox.CursorPosition))
            -- A received Decal whose Texture a script changes reads it under ColorMap.
            decal.Texture = "rbxassetid://9"
            assert(decal.ColorMap == "rbxassetid://9", decal.ColorMap)

            -- A local Decal's two names stay one field.
            local d = Instance.new("Decal")
            d.Texture = "rbxassetid://5"
            assert(d.ColorMap == "rbxassetid://5", d.ColorMap)
            local c = Instance.new("UICorner")
            assert(c.CornerRadius == UDim.new(0, 8))
            c.CornerRadius = UDim.new(0, 3)
            assert(c.CornerRadius == UDim.new(0, 3))
        "#).exec()?;
    }
    Ok(())
}

#[test]
fn received_script_bytes_stay_reachable_for_execution() {
    for world in worlds() {
        // The world itself still holds the bytes: running, decompile and
        // getscriptbytecode read them through the world, not a script read.
        let held = get_property(&world, "lib", "Source").unwrap();
        assert!(held.as_str().is_some_and(|s| s.as_bytes()[0] == 6));
    }
}
