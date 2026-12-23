#![cfg(feature = "rust-host")]
//! Run the same ordinary-gameplay fixture used by the offline release worker.
use headless_luau::runtime_owner::{successful, Runtime};
use serde_json::json;
use std::time::{Duration, Instant};

#[test]
fn engine_movers_run_together_on_automatic_heartbeats() {
    let mut runtime = runtime();
    assert_eq!(
        execute(
            &mut runtime,
            include_str!("fixtures/offline-engine-movers.luau")
        ),
        json!([1524.0, 84.0]),
        "engine fixture checksum and checks"
    );
}

#[test]
fn gameplay_api_fixture_completes_across_heartbeats() {
    let mut runtime = runtime();
    assert_eq!(
        execute(
            &mut runtime,
            include_str!("fixtures/offline-roblox-api.luau")
        ),
        json!([119.0, 126.0]),
        "checksum and checks"
    );
}

#[test]
fn editable_asset_fixture_completes_across_heartbeats() {
    let mut runtime = runtime();
    assert_eq!(
        execute(
            &mut runtime,
            include_str!("fixtures/offline-editable-assets.luau")
        ),
        json!([348.0, 120.0]),
        "checksum and checks"
    );
}

#[test]
fn tide_example_shares_one_painted_image_between_mesh_and_gui() {
    let mut runtime = runtime();
    let outcome = execute(
        &mut runtime,
        include_str!("../../examples/editable-tide.luau"),
    );
    assert_eq!(outcome, json!([61.0, 2562.0]));
    let mut reply = runtime.call(json!({"op":"render","parts":true})).unwrap();
    successful(&reply).unwrap();
    let projection =
        headless_luau::render_projection::project_frame(reply["frame"].take()).unwrap();
    // The caption may reference its built-in font, but the image and mesh
    // are local and must not appear in the asset delivery list.
    assert!(
        projection.assets().iter().all(|asset| {
            asset.kind == "font" && asset.reference.starts_with("rbxasset://fonts/families/")
        }),
        "{:?}",
        projection.assets()
    );
    let frame = projection.into_frame();
    let images = frame["localImages"].as_object().unwrap();
    assert_eq!(images.len(), 1);
    let gui = frame["gui"].as_array().unwrap();
    let icon = gui.iter().find(|g| g["class"] == "ImageLabel").unwrap();
    assert!(gui.iter().any(|g| g["text"] == "Afterglow"));
    assert!(images.contains_key(icon["localImage"].as_str().unwrap()));
    assert_eq!(frame["parts"].as_array().unwrap().len(), 1);
    let mesh = &frame["parts"][0]["mesh"];
    assert_eq!(mesh["localTexture"], icon["localImage"]);
    let packet = frame["localMeshes"][mesh["localMesh"].as_str().unwrap()]
        .as_str()
        .unwrap();
    assert!(packet.starts_with("i1:"));
    if std::env::var_os("ROVE_TEST_EDITABLE_FRAMES").is_some() {
        println!(
            "ROVE_TEST_TIDE_FRAME {}",
            serde_json::to_string(&frame).unwrap()
        );
    }
}

#[test]
fn perihelion_draws_2d_and_3d_from_two_local_images_then_clears() {
    let mut runtime = runtime();
    let start = runtime
        .call(json!({
            "op": "execute",
            "source": include_str!("../../examples/effects-orbit.luau"),
            "timeout_ms": 2000,
        }))
        .unwrap();
    successful(&start).unwrap();
    let job = start["job_id"].as_u64().unwrap();
    let deadline = Instant::now() + Duration::from_secs(12);
    let render = |runtime: &mut Runtime| {
        let mut reply = runtime.call(json!({"op":"render","parts":true})).unwrap();
        successful(&reply).unwrap();
        let projected =
            headless_luau::render_projection::project_frame(reply["frame"].take()).unwrap();
        assert!(projected.assets().is_empty());
        projected.into_frame()
    };
    // An optional, local replay. Only the four moving glows and two trail
    // strips vary; scripts, assets and unrelated state do not go in the trace.
    let trace = std::env::var_os("ROVE_TEST_ORBIT_ANIMATION").is_some();
    let mut previous = Vec::new();
    let mut capture = |frame: &serde_json::Value| {
        if !trace {
            return;
        }
        let Some(items) = frame["effects"].as_array() else {
            return;
        };
        if items.iter().filter(|e| e["kind"] == "gui").count() != 3 {
            return;
        }
        let positions: Vec<_> = items
            .iter()
            .filter(|e| e["kind"] == "particles")
            .map(|e| &e["data"])
            .collect();
        if positions.len() != 5 || positions == previous.iter().collect::<Vec<_>>() {
            return;
        }
        previous = positions.into_iter().cloned().collect();
        let change: Vec<_> = items
            .iter()
            .filter(|e| e["kind"] == "particles" || e["kind"] == "trail")
            .collect();
        println!("ROVE_ORBIT_FRAME {}", json!(change));
    };
    if trace {
        capture(&render(&mut runtime));
    }
    let mut first = None;
    loop {
        let result = runtime.status(job).unwrap();
        if result["completed"] == true {
            successful(&result).unwrap();
            assert_eq!(result["values"], json!([90.0, 4244.0]));
            break;
        }
        assert!(Instant::now() < deadline, "effect demo stalled");
        let update = runtime.poll().unwrap();
        successful(&update).unwrap();
        assert!(update["task_errors"].as_array().is_none_or(Vec::is_empty));
        let frame = render(&mut runtime);
        capture(&frame);
        if first.is_none()
            && frame["effects"]
                .as_array()
                .is_some_and(|all| all.iter().any(|e| e["kind"] == "trail"))
        {
            first = Some(frame);
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    let frame = render(&mut runtime);
    capture(&frame);
    let first = first.expect("no moving trails");
    assert_eq!(frame["camera"]["fov"], 45.);
    assert_eq!(frame["camera"]["frame"]["$cframe"]["position"][2], 10.);
    assert_eq!(frame["lighting"]["ClockTime"], 0.);
    assert!(frame["lighting"]["sunDirection"][1].as_f64().unwrap() < 0.);
    assert_ne!(first["effects"], frame["effects"]);
    let effects = frame["effects"].as_array().unwrap();
    for (kind, count) in [("gui", 3), ("beam", 4), ("particles", 5), ("trail", 2)] {
        assert_eq!(
            effects.iter().filter(|e| e["kind"] == kind).count(),
            count,
            "{kind}"
        );
    }
    assert_eq!(frame["localImages"].as_object().unwrap().len(), 2);
    assert!(frame.get("omittedEffects").is_none());
    execute(
        &mut runtime,
        r#"
        for _,root in ipairs({workspace.Perihelion,game.Players.LocalPlayer.PlayerGui.NightSky}) do
            for _,x in ipairs(root:GetDescendants()) do
                if x:IsA("Beam") then x.Enabled=false
                elseif x:IsA("Trail") or x:IsA("ParticleEmitter") or x:IsA("ParticleEmitter2D") then
                    x.Enabled=false
                    x:Clear()
                end
            end
        end
        return true
    "#,
    );
    let blank = render(&mut runtime);
    assert!(blank.get("effects").is_none() && blank.get("localImages").is_none());
    if std::env::var_os("ROVE_TEST_EFFECT_FRAMES").is_some() {
        println!("ROVE_TEST_EFFECT_FRAMES {}", json!([first, frame, blank]));
    }
}

#[test]
fn perihelion_local_lights_change_direction_without_leaking_between_frames() {
    let mut runtime = runtime();
    execute(
        &mut runtime,
        r#"
        local cam=workspace.CurrentCamera
        cam.CameraType=Enum.CameraType.Scriptable; cam.CFrame=CFrame.new(0,0,10);cam.FieldOfView=45
        local sky=game:GetService("Lighting")
        sky.ClockTime=0;sky.Brightness=0;sky.GlobalShadows=false
        sky.Ambient=Color3.new(0,0,0);sky.OutdoorAmbient=sky.Ambient
        sky.EnvironmentDiffuseScale=0;sky.EnvironmentSpecularScale=0
        local wall=Instance.new("Part",workspace)
        wall.Name="Wall";wall.Color=Color3.new(1,1,1);wall.Anchored=true
        wall.Size=Vector3.new(14,10,1);wall.CFrame=CFrame.new(0,0,-.5)
        local bulb=Instance.new("Part",workspace)
        bulb.Name="Lamp";bulb.Anchored=true;bulb.Size=Vector3.new(4,3,1)
        bulb.CFrame=CFrame.new(0,0,2.5);bulb.Transparency=1
        return true
    "#,
    );
    let mut frames = Vec::new();
    for source in [
        "return true",
        "local l=Instance.new('PointLight',workspace.Lamp);l.Range=4;l.Color=Color3.new(1,0,0);return true",
        "workspace.Lamp:ClearAllChildren();local l=Instance.new('SpotLight',workspace.Lamp);l.Range=4;l.Color=Color3.new(0,1,0);l.Angle=36;return true",
        "workspace.Lamp.SpotLight.Face=Enum.NormalId.Back;return true",
        "workspace.Lamp:ClearAllChildren();local l=Instance.new('SurfaceLight',workspace.Lamp);l.Range=4;l.Color=Color3.new(0,0,1);l.Angle=36;return true",
        "workspace.Lamp.SurfaceLight.Enabled=false;return true"
    ] {
        execute(&mut runtime,source);
        let mut reply=runtime.call(json!({"op":"render","parts":true})).unwrap();
        successful(&reply).unwrap();
        let frame=headless_luau::render_projection::project_frame(reply["frame"].take()).unwrap();
        assert!(frame.assets().is_empty());
        frames.push(frame.into_frame());
    }
    assert!(frames[0].get("lights").is_none() && frames[5].get("lights").is_none());
    for (index, kind) in [(1, "point"), (2, "spot"), (3, "spot"), (4, "surface")] {
        assert_eq!(frames[index]["lights"][0]["kind"], kind);
    }
    if std::env::var_os("ROVE_TEST_EFFECT_FRAMES").is_some() {
        println!("ROVE_TEST_LAMP_FRAMES {}", json!(frames));
    }
}

fn runtime() -> Runtime {
    let snapshot = json!({
        "version":1, "sequence":0, "local_player":"player",
        "display":{"size":[800,600],"device_insets":[0,24,0,0],"core_insets":[0,24,0,0]},
        "services":{"Workspace":"ws","RunService":"run","Players":"players"},
        "nodes":[
            {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{}},
            {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game",
                "properties":{"Gravity":196.2,"Terrain":{"$ref":"terrain"},"CurrentCamera":{"$ref":"camera"}}},
            {"id":"terrain","class_name":"Terrain","name":"Terrain","parent":"ws","received_creation_complete":true,"properties":{}},
            {"id":"camera","class_name":"Camera","name":"Camera","parent":"ws","received_creation_complete":true,
                "properties":{"ViewportSize":{"$vector2":[800,600]}}},
            {"id":"run","class_name":"RunService","name":"RunService","parent":"game","properties":{}},
            {"id":"players","class_name":"Players","name":"Players","parent":"game","properties":{"LocalPlayer":{"$ref":"player"}}},
            {"id":"player","class_name":"Player","name":"Tester","parent":"players","properties":{"UserId":1,"DisplayName":"Tester"}},
            {"id":"pg","class_name":"PlayerGui","name":"PlayerGui","parent":"player","properties":{}}
        ]
    });
    Runtime::new(snapshot, 32).unwrap()
}

fn execute(runtime: &mut Runtime, source: &str) -> serde_json::Value {
    let start = runtime
        .call(json!({
            "op": "execute",
            "source": source,
            "timeout_ms": 2000,
        }))
        .unwrap();
    successful(&start).unwrap();
    let job = start["job_id"].as_u64().unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let result = runtime.status(job).unwrap();
        if result["completed"] == true {
            successful(&result).unwrap();
            return result["values"].clone();
        }
        assert!(Instant::now() < deadline, "gameplay API fixture stalled");
        let frame = runtime.poll().unwrap();
        successful(&frame).unwrap();
        for key in ["task_errors", "joint_pose_errors", "animation_pose_errors"] {
            assert!(
                frame[key].as_array().is_none_or(Vec::is_empty),
                "{key}: {}",
                frame[key]
            );
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn host_controller_updates_drive_the_live_player_gui() {
    let mut r = runtime();
    execute(
        &mut r,
        r#"
        local gui = game:GetService("GuiService")
        local ui = game:GetService("UserInputService")
        ui:SetNavigationGamepad(Enum.UserInputType.Gamepad1,true)
        local pg = game:GetService("Players").LocalPlayer.PlayerGui
        local screen = Instance.new("ScreenGui",pg)
        screen.Name = "Options"
        local function button(name,x,order)
            local b = Instance.new("TextButton",screen)
            b.Name,b.SelectionOrder = name,order
            b.Position,b.Size = UDim2.fromOffset(x,30),UDim2.fromOffset(45,30)
            return b
        end
        local a,b,c = button("First",20,1),button("Middle",90,2),button("Last",160,3)
        gui:AddSelectionTuple("Tabs",a,c)
        gui.SelectedObject = nil
    "#,
    );
    let mut seq = 0;
    let mut step = |events: serde_json::Value, expected: &str| {
        seq += 1;
        let result = r.call(json!({"op":"update","delta":{"version":1,"delta":true,
            "sequence":seq,"actions":[],"input_capabilities":{"GamepadEnabled":true,"KeyboardEnabled":true},
            "input_events":events}})).unwrap();
        successful(&result).unwrap();
        assert_eq!(
            execute(
                &mut r,
                r#"
            local selected = game:GetService("GuiService").SelectedObject
            return selected and selected.Name or "None"
        "#
            ),
            json!([expected]),
            "step {seq}"
        );
    };
    let tap = |device: &str, key: &str| {
        json!([
            {"input_type":device, "key_code":key, "phase":"begin"},
            {"input_type":device, "key_code":key, "phase":"end"}
        ])
    };
    step(tap("Gamepad1", "ButtonSelect"), "First");
    step(tap("Gamepad1", "DPadRight"), "Last");
    step(
        json!([
            {"input_type":"Gamepad1","key_code":"DPadLeft","phase":"begin","processed":true},
            {"input_type":"Gamepad1","key_code":"DPadLeft","phase":"end"}
        ]),
        "Last",
    );
    step(tap("Keyboard", "BackSlash"), "None");
    step(tap("Keyboard", "BackSlash"), "First");
    step(tap("Keyboard", "Right"), "Last");
    step(
        json!([{"input_type":"Gamepad1","phase":"change","key_code":"Thumbstick1","position":[-0.9,0,0]}]),
        "First",
    );
    step(
        json!([{"input_type":"Gamepad1","phase":"change","key_code":"Thumbstick1","position":[0,0,0]}]),
        "First",
    );
    step(
        json!([{"input_type":"Gamepad1","phase":"change","key_code":"Thumbstick1","position":[0.9,0,0]}]),
        "Last",
    );
    step(tap("Keyboard", "BackSlash"), "None");
    step(tap("Keyboard", "BackSlash"), "First");
    step(
        json!([{"input_type":"Gamepad1","phase":"change","key_code":"Thumbstick1","position":[0.95,0,0]}]),
        "First",
    );
}

#[test]
fn editable_frames_follow_luau_edits_without_requesting_external_assets() {
    let mut runtime = runtime();
    execute(
        &mut runtime,
        r#"
        local assets = game:GetService("AssetService")
        local gui = Instance.new("ScreenGui",game:GetService("Players").LocalPlayer.PlayerGui)
        icon = Instance.new("ImageLabel",gui)
        icon.Size = UDim2.fromOffset(32,32)
        painted = assets:CreateEditableImage({Size=Vector2.new(8,8)})
        painted:DrawRectangle(Vector2.zero,painted.Size,Color3.new(1,0,0))
        icon.ImageContent = Content.fromObject(painted)
        original = {Vector3.new(-1,-1,0),Vector3.new(1,-1,0),Vector3.new(0,1,0)}
        m = assets:CreateEditableMesh()
        vs = m:BatchAdd(Enum.MeshAttribute.Vertex,original)
        local uv=m:BatchAdd(Enum.MeshAttribute.UV,{Vector2.new(0,1),Vector2.new(1,1),Vector2.new(.5,0)})
        -- Cross the indexed-packet threshold using shared corners.
        for i=1,9 do
            local f=m:AddTriangle(table.unpack(vs))
            m:SetFaceUVs(f,uv)
        end
        subject = assets:CreateMeshPartAsync(Content.fromObject(m))
        subject.TextureContent = icon.ImageContent
        subject.Color = Color3.new(1,1,1)
        subject.Anchored = true
        subject.Parent = workspace
    "#,
    );
    let mut frames = Vec::new();
    for change in [
        "",
        "painted:DrawRectangle(Vector2.zero,painted.Size,Color3.new(0,1,0))",
        "for i,v in vs do m:SetPosition(v,original[i]+Vector3.new(3,0,0)) end",
        "icon:Destroy();subject:Destroy();painted:Destroy();m:Destroy()",
    ] {
        if !change.is_empty() {
            execute(&mut runtime, change);
        }
        let mut reply = runtime.call(json!({"op":"render","parts":true})).unwrap();
        successful(&reply).unwrap();
        let frame = reply["frame"].take();
        let projection = headless_luau::render_projection::project_frame(frame).unwrap();
        assert!(projection.assets().is_empty());
        frames.push(projection.into_frame());
    }
    let [first, painted, moved, cleared] = &frames[..] else {
        unreachable!()
    };
    let key = first["gui"][0]["localImage"].as_str().unwrap();
    let parts = first["parts"].as_array().unwrap();
    assert_eq!(first["terrainUnsupported"], true);
    assert_eq!(
        parts.len(),
        1,
        "Terrain must not create a solid box at the origin"
    );
    assert!(cleared["parts"].as_array().unwrap().is_empty());
    let subject = parts
        .iter()
        .find(|item| item["class"] == "MeshPart")
        .unwrap_or_else(|| {
            panic!(
                "expected mesh part, got {:?}",
                parts.iter().map(|p| &p["class"]).collect::<Vec<_>>()
            )
        });
    assert_eq!(subject["mesh"]["localTexture"], key, "{}", subject["mesh"]);
    assert_ne!(first["localImages"], painted["localImages"]);
    assert_eq!(first["localMeshes"], painted["localMeshes"]);
    assert_ne!(painted["localMeshes"], moved["localMeshes"]);
    assert_eq!(painted["localImages"], moved["localImages"]);
    assert!(cleared.get("localImages").is_none() && cleared.get("localMeshes").is_none());
    // Optional handoff to the offline browser check; no live frame data.
    if std::env::var_os("ROVE_TEST_EDITABLE_FRAMES").is_some() {
        println!(
            "ROVE_TEST_EDITABLE_FRAMES {}",
            serde_json::to_string(&frames).unwrap()
        );
    }
}
