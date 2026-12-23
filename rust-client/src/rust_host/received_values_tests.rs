//! Values a server sends that a real client keeps as sent, and defaults the
//! client fills in itself. Values read on a real 0.751 client, 23 Dec 2026
//! (Work at a Pizza Place and Brookhaven).
use super::world::{World, WorldRef};
use mlua::Lua;
use serde_json::{json, Value as Json};
use std::{cell::RefCell, collections::HashMap, rc::Rc};

fn received() -> Json {
    let node = |id: &str, class: &str, parent: &str, properties: Json| json!({"id":id,"class_name":class,
        "name":id,"parent":parent,"properties":properties,"server_owned":true,"received_creation_complete":true});
    let cf = |p: [f64; 3], r: [f64; 9]| json!({"$cframe":{"position":p,"rotation":r}});
    let identity = [1., 0., 0., 0., 1., 0., 0., 0., 1.];
    // A quarter turn about Y.
    let turned = [0., 0., 1., 0., 1., 0., -1., 0., 0.];
    json!({"version":1,"sequence":3,"services":{"Workspace":"ws","ReplicatedStorage":"rs"},"nodes":[
        {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{},"server_owned":true},
        node("ws", "Workspace", "game", json!({})),
        node("rs", "ReplicatedStorage", "game", json!({})),
        // Brookhaven's RainSky: the server sends its moon and sun empty.
        node("RainSky", "Sky", "rs", json!({"MoonTextureContent":null,"SunTextureContent":null,
            "SunTextureId":"","StarCount":0})),
        // A received Sky that names its own moon keeps it.
        node("OwnSky", "Sky", "rs", json!({"MoonTextureContent":{"$content":{"source_type":1,
            "uri_hex":"rbxassetid://5".bytes().map(|b| format!("{b:02x}")).collect::<String>()}}})),
        // Brookhaven's zip line sound: the server sends Pitch, never PlaybackSpeed.
        node("Zip", "Sound", "rs", json!({"Pitch":12,"Volume":0.2})),
        node("Plain", "Sound", "rs", json!({})),
        node("Delete", "Tool", "rs", json!({"PrimaryPart":null,
            "WorldPivotData":cf([10., 2., 3.], turned)})),
        node("Handle", "Part", "Delete", json!({"CFrame":cf([10., 2., 3.], identity),
            "Size":{"$vector3":[1,1,1]}})),
        node("Loose", "Model", "rs", json!({"PrimaryPart":null,"WorldPivotData":null})),
        node("LoosePart", "Part", "Loose", json!({"CFrame":cf([4., 0., 0.], turned),
            "Size":{"$vector3":[2,2,2]}})),
        node("Shoe", "MeshPart", "rs", json!({"CFrame":cf([-0.2593, 68.68, -0.00437], identity),
            "Size":{"$vector3":[1,1,1]}})),
        node("ShoeWrap", "WrapLayer", "Shoe", json!({
            "CageOrigin":cf([0.4791, 3.16, -0.01305], identity),
            "ImportOrigin":cf([0., 0.2415, 0.2172], identity),
            "ReferenceOrigin":cf([0.4791, 3.177, 0.03077], identity)})),
    ]})
}

fn worlds(snapshot: &Json) -> Vec<WorldRef> {
    use crate::{engine_world_projection::ProjectionContext, engine_world_view::SharedWorldView};
    use rove_client_core::{schema::Schema, world::WorldStore};
    let schema = Schema {
        version: 3, flags: 0, enums: vec![], classes: vec![], properties: vec![], events: vec![],
        strings: vec![], names: vec![], lr_types: vec![], parent_property_id: 0, decoded_bytes: 0,
    };
    let projection = ProjectionContext::new(&schema, HashMap::new()).unwrap();
    let store = WorldStore::from_snapshot(snapshot).unwrap();
    let view = SharedWorldView::projected(store.view(), projection);
    [false, true]
        .into_iter()
        .map(|shared| Rc::new(RefCell::new(World::from_snapshot(snapshot, shared.then_some(&view)).unwrap())))
        .collect()
}

fn run(world: &WorldRef, source: &str) -> mlua::Result<()> {
    let lua = Lua::new();
    let queue = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
    super::scheduler::install(&lua, &queue)?;
    super::install_bindings(&lua, world)?;
    lua.load(source).exec()
}

/// An empty Content the server sends stays empty; only an absent one reads
/// the class default (Brookhaven's RainSky reads MoonTextureId "").
#[test]
fn received_empty_sky_textures_stay_empty() -> mlua::Result<()> {
    for world in worlds(&received()) {
        run(&world, r#"
            local rs = game:GetService("ReplicatedStorage")
            local sky = rs.RainSky
            assert(sky.MoonTextureId == "", sky.MoonTextureId)
            assert(sky.MoonTextureContent.SourceType == Enum.ContentSourceType.None, tostring(sky.MoonTextureContent))
            assert(sky.SunTextureId == "", sky.SunTextureId)
            assert(sky.SunTextureContent.SourceType == Enum.ContentSourceType.None, tostring(sky.SunTextureContent))
            local own = rs.OwnSky
            assert(own.MoonTextureId == "rbxassetid://5", own.MoonTextureId)
            -- Nothing received under the sun's names: the class default.
            assert(own.SunTextureId == "rbxasset://sky/sun.jpg", own.SunTextureId)
            local made = Instance.new("Sky")
            assert(made.MoonTextureId == "rbxasset://sky/moon.jpg", made.MoonTextureId)
            assert(made.MoonTextureContent.Uri == "rbxasset://sky/moon.jpg")
        "#)?;
    }
    Ok(())
}

/// Sound.PlaybackSpeed is NotReplicated and arrives as Pitch; the two names
/// are one field (Brookhaven's zip line sound reads 12 under both).
#[test]
fn received_sound_pitch_is_its_playback_speed() -> mlua::Result<()> {
    for world in worlds(&received()) {
        run(&world, r#"
            local rs = game:GetService("ReplicatedStorage")
            local zip = rs.Zip
            assert(zip.PlaybackSpeed == 12, tostring(zip.PlaybackSpeed))
            assert(zip.Pitch == 12, tostring(zip.Pitch))
            assert(rs.Plain.PlaybackSpeed == 1 and rs.Plain.Pitch == 1)
            zip.PlaybackSpeed = 2
            assert(zip.PlaybackSpeed == 2 and zip.Pitch == 2, tostring(zip.Pitch))
            zip.Pitch = 3
            assert(zip.PlaybackSpeed == 3 and zip.Pitch == 3, tostring(zip.PlaybackSpeed))
            local made = Instance.new("Sound")
            assert(made.PlaybackSpeed == 1 and made.Pitch == 1)
            made.Pitch = 0.5
            assert(made.PlaybackSpeed == 0.5, tostring(made.PlaybackSpeed))
        "#)?;
    }
    Ok(())
}

/// A received model's WorldPivot is the WorldPivotData the server sent,
/// rotation included; with none it follows the bounds of its parts.
#[test]
fn received_world_pivot_data_is_the_model_pivot() -> mlua::Result<()> {
    for world in worlds(&received()) {
        run(&world, r#"
            local rs = game:GetService("ReplicatedStorage")
            local want = CFrame.new(10, 2, 3) * CFrame.Angles(0, math.pi / 2, 0)
            local tool = rs.Delete
            local function near(a, b) return (a.Position - b.Position).Magnitude < 1e-4
                and a.LookVector:Dot(b.LookVector) > 0.9999 end
            assert(near(tool.WorldPivot, want), tostring(tool.WorldPivot))
            assert(near(tool:GetPivot(), want), tostring(tool:GetPivot()))
            -- No pivot data: the bounds centre, unrotated.
            local loose = rs.Loose
            assert(near(loose.WorldPivot, CFrame.new(4, 0, 0)), tostring(loose.WorldPivot))
            -- A pivot set here wins over the received one.
            tool.WorldPivot = CFrame.new(1, 2, 3)
            assert(near(tool.WorldPivot, CFrame.new(1, 2, 3)), tostring(tool.WorldPivot))
        "#)?;
    }
    Ok(())
}

/// ImportOriginWorld composes ImportOrigin onto CageOriginWorld, and
/// ReferenceOriginWorld is the part's CFrame times ReferenceOrigin
/// (Brookhaven HandleWrapLayer: 71.84, 72.08 and 71.85 high).
#[test]
fn wrap_layer_world_origins_follow_the_cage() -> mlua::Result<()> {
    for world in worlds(&received()) {
        run(&world, r#"
            local wrap = game:GetService("ReplicatedStorage").Shoe.ShoeWrap
            local function near(a, x, y, z)
                return (a.Position - Vector3.new(x, y, z)).Magnitude < 2e-3
            end
            assert(near(wrap.CageOriginWorld, 0.2198, 71.84, -0.01742), tostring(wrap.CageOriginWorld))
            assert(near(wrap.ImportOriginWorld, 0.2198, 72.0815, 0.1998), tostring(wrap.ImportOriginWorld))
            assert(near(wrap.ReferenceOriginWorld, 0.2198, 71.857, 0.0264), tostring(wrap.ReferenceOriginWorld))
        "#)?;
    }
    Ok(())
}

/// Terrain has no custom physical properties unless the server sends some:
/// Brookhaven's reads nil, with Plastic's (AcousticAbsorption 0.3) current;
/// Pizza Place sends five components, read with AcousticAbsorption 1.
#[test]
fn terrain_physical_properties_follow_what_the_server_sent() -> mlua::Result<()> {
    let terrain = |properties: Json| {
        let mut snapshot = received();
        snapshot["nodes"].as_array_mut().unwrap().push(json!({"id":"terrain","class_name":"Terrain",
            "name":"Terrain","parent":"ws","properties":properties,"server_owned":true,
            "received_creation_complete":true}));
        snapshot
    };
    for world in worlds(&terrain(json!({}))) {
        run(&world, r#"
            local t = workspace.Terrain
            assert(t.CustomPhysicalProperties == nil, tostring(t.CustomPhysicalProperties))
            local current = t.CurrentPhysicalProperties
            assert(math.abs(current.AcousticAbsorption - 0.3) < 1e-6, tostring(current))
            assert(math.abs(current.Density - 0.7) < 1e-6 and math.abs(current.Friction - 0.3) < 1e-6, tostring(current))
        "#)?;
    }
    for world in worlds(&terrain(json!({"CustomPhysicalProperties":{"$physical_properties":[0.7,0.3,0.5,1,1]}}))) {
        run(&world, r#"
            local t = workspace.Terrain
            local custom = t.CustomPhysicalProperties
            assert(custom ~= nil and custom.AcousticAbsorption == 1, tostring(custom))
            assert(t.CurrentPhysicalProperties.AcousticAbsorption == 1, tostring(t.CurrentPhysicalProperties))
        "#)?;
    }
    Ok(())
}

/// The ScreenshotHud a client makes closes after a capture and hides both GUIs
/// while taking one, in every place read.
#[test]
fn screenshot_hud_hides_guis_for_captures() -> mlua::Result<()> {
    for world in worlds(&received()) {
        run(&world, r#"
            local hud = game:GetService("GuiService"):FindFirstChild("ScreenshotHud")
            assert(hud, "no ScreenshotHud")
            assert(hud.CloseWhenScreenshotTaken == true)
            assert(hud.HideCoreGuiForCaptures == true)
            assert(hud.HidePlayerGuiForCaptures == true)
            assert(hud.UsernameOverlayEnabled == false)
        "#)?;
    }
    Ok(())
}

/// A model with a PrimaryPart pivots on that part, whatever WorldPivotData the
/// server once sent (the stored pivot only stands in for a missing PrimaryPart),
/// and PivotTo on a received model moves the pivot it reads afterwards.
#[test]
fn received_world_pivot_data_yields_to_primary_part_and_pivot_to() -> mlua::Result<()> {
    let mut snapshot = received();
    let cf = |p: [f64; 3]| json!({"$cframe":{"position":p,"rotation":[1,0,0,0,1,0,0,0,1]}});
    let nodes = snapshot["nodes"].as_array_mut().unwrap();
    nodes.push(json!({"id":"Car","class_name":"Model","name":"Car","parent":"rs","server_owned":true,
        "received_creation_complete":true,"properties":{"PrimaryPart":{"$ref":"Seat"},
        "WorldPivotData":cf([0., 0., 0.])}}));
    nodes.push(json!({"id":"Seat","class_name":"Part","name":"Seat","parent":"Car","server_owned":true,
        "received_creation_complete":true,"properties":{"CFrame":cf([50., 1., -20.]),
        "Size":{"$vector3":[1,1,1]}}}));
    for world in worlds(&snapshot) {
        run(&world, r#"
            local rs = game:GetService("ReplicatedStorage")
            local car = rs.Car
            assert((car.WorldPivot.Position - Vector3.new(50, 1, -20)).Magnitude < 1e-4, tostring(car.WorldPivot))
            assert((car:GetPivot().Position - Vector3.new(50, 1, -20)).Magnitude < 1e-4, tostring(car:GetPivot()))
            local tool = rs.Delete
            tool:PivotTo(CFrame.new(-7, 8, 9))
            assert((tool:GetPivot().Position - Vector3.new(-7, 8, 9)).Magnitude < 1e-4, tostring(tool:GetPivot()))
            assert((tool.WorldPivot.Position - Vector3.new(-7, 8, 9)).Magnitude < 1e-4, tostring(tool.WorldPivot))
            assert((tool.Handle.Position - Vector3.new(-7, 8, 9)).Magnitude < 1e-4, tostring(tool.Handle.Position))
        "#)?;
    }
    Ok(())
}
