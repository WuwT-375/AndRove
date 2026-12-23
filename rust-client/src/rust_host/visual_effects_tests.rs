//! Local scripts and the actual renderer-facing frame, without external assets.
use super::{editable_tests::setup, gui};
use mlua::Result;

#[test]
fn particle_bursts_draw_while_disabled_and_clear_is_immediate() -> Result<()> {
    let (lua, ctx) = setup()?;
    lua.load(
        r#"
        host=Instance.new("Part",workspace)
        host.Anchored=true
        anchor=Instance.new("Attachment",host)
        source=Instance.new("ParticleEmitter",anchor)
        source.Enabled=false
        source.Texture=""
        source.Speed=NumberRange.new(0)
        source.Lifetime=NumberRange.new(2)
        source:Emit()
    "#,
    )
    .exec()?;
    let frame = gui::render(&ctx)?;
    assert_eq!(frame["effects"][0]["count"], 16);
    assert_eq!(gui::render(&ctx)?["effects"], frame["effects"]);
    lua.load("source:Clear()").exec()?;
    assert!(gui::render(&ctx)?.get("effects").is_none());
    Ok(())
}

#[test]
fn gui_emitters_have_public_calls_and_use_the_parent_box() -> Result<()> {
    let (lua, ctx) = setup()?;
    lua.load(
        r#"
        box=Instance.new("Frame",game.Players.LocalPlayer.PlayerGui.Main)
        box.Size=UDim2.fromOffset(120,64)
        puff=Instance.new("ParticleEmitter2D",box)
        puff.EmissionMode=Enum.ParticleEmitter2DEmissionMode.Point
        puff.Enabled=false
        puff:Emit(3)
        assert(not pcall(puff.Emit,puff,"oops"))
    "#,
    )
    .exec()?;
    let frame = gui::render_view(&ctx, false)?;
    assert_eq!(frame["effects"][0]["count"], 3);
    assert_eq!(frame["effects"][0]["parent"], frame["gui"][0]["id"]);
    lua.load("puff:Clear()").exec()?;
    assert!(gui::render_view(&ctx, false)?.get("effects").is_none());
    Ok(())
}

use super::visual_effects::tick;
use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde_json::{json, Value as Json};

fn packet<'a>(frame: &'a Json, kind: &str) -> &'a Json {
    frame["effects"]
        .as_array()
        .and_then(|items| items.iter().find(|item| item["kind"] == kind))
        .unwrap_or_else(|| panic!("no {kind} packet"))
}
fn data(frame: &Json, kind: &str) -> Vec<u8> {
    STANDARD
        .decode(packet(frame, kind)["data"].as_str().unwrap())
        .unwrap()
}
fn n(bytes: &[u8], offset: usize) -> f32 {
    f32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}
fn close(x: f32, y: f32) {
    assert!((x - y).abs() < 1e-4, "{x} vs {y}")
}

const SOURCE: &str = r#"
    host=Instance.new("Part",workspace)
    host.Anchored=true
    host.CFrame=CFrame.new(0,0,0)
    anchor=Instance.new("Attachment",host)
    source=Instance.new("ParticleEmitter",anchor)
    source.Enabled=false
    source.Texture=""
    source.Speed=NumberRange.new(4)
    source.Lifetime=NumberRange.new(2)
"#;
#[test]
fn burst_lifetime_and_speed_are_captured_while_appearance_and_lock_follow_edits() -> Result<()> {
    let (lua, ctx) = setup()?;
    lua.load(SOURCE).exec()?;
    lua.load(
        r#"
        source:Emit(1)
        source.Lifetime=NumberRange.new(0)
        source.Speed=NumberRange.new(0)
        source:Emit(8)
        source.Color=ColorSequence.new(Color3.new(1,0,0),Color3.new(0,0,1))
        source.Size=NumberSequence.new(1,3)
        source.Transparency=NumberSequence.new(0,1)
        host.CFrame=CFrame.new(5,0,0)
    "#,
    )
    .exec()?;
    tick(&ctx, 1.);
    let frame = gui::render(&ctx)?;
    let a = data(&frame, "particles");
    assert_eq!(a.len(), 44);
    close(n(&a, 0), 0.);
    close(n(&a, 4), 4.);
    close(n(&a, 24), 2.);
    assert_eq!(&a[36..40], &[128, 0, 128, 128]);
    lua.load("source.LockedToPart=true;source.TimeScale=0;host.CFrame=CFrame.new(9,0,0)")
        .exec()?;
    tick(&ctx, 4.);
    let b = data(&gui::render(&ctx)?, "particles");
    close(n(&b, 0), 4.);
    close(n(&b, 4), 4.);
    lua.load("local copy=source:Clone();copy.Parent=anchor;source.TimeScale=.5")
        .exec()?;
    tick(&ctx, 2.);
    assert!(gui::render(&ctx)?.get("effects").is_none());
    Ok(())
}
#[test]
fn particle_trajectory_and_fractional_rate_do_not_depend_on_polling() -> Result<()> {
    let sample = |steps: usize| -> Result<Vec<u8>> {
        let (lua, ctx) = setup()?;
        lua.load(SOURCE).exec()?;
        lua.load("source.Acceleration=p(3,-1,2);source.Drag=1;source.Rate=5;source.Enabled=true;source:Emit(1)").exec()?;
        for _ in 0..steps {
            tick(&ctx, 1. / steps as f64);
            gui::render(&ctx)?;
        }
        Ok(data(&gui::render(&ctx)?, "particles"))
    };
    let a = sample(1)?;
    let b = sample(20)?;
    assert_eq!(a.len(), 6 * 44);
    assert_eq!(a.len(), b.len());
    for (x, y) in a.chunks_exact(44).zip(b.chunks_exact(44)) {
        for i in (0..36).step_by(4) {
            close(n(x, i), n(y, i))
        }
        assert_eq!(&x[36..], &y[36..]);
    }
    close(n(&a, 12), 1.5 / std::f32::consts::LN_2);
    Ok(())
}

const ATTACHMENTS: &str = r#"
    base=Instance.new("Part",workspace)
    base.Anchored=true; base.CFrame=CFrame.identity
    a=Instance.new("Attachment",base);b=Instance.new("Attachment",base)
    a.Position=p(-1,0,0); b.Position=p(1,0,0)
"#;
#[test]
fn dormant_beam_offsets_never_starve_visible_beams_or_new_bursts() -> Result<()> {
    let (lua, ctx) = setup()?;
    lua.load(ATTACHMENTS).exec()?;
    lua.load(SOURCE).exec()?;
    lua.load(
        r#"
        beam=Instance.new("Beam",workspace)
        beam.Attachment0=a;beam.Attachment1=b
        beam.Texture="rbxassetid://77";beam.TextureSpeed=0
        beam:SetTextureOffset(.375)
        other=Instance.new("Beam")
        other.Texture="rbxassetid://77"
        other.Enabled=false
    "#,
    )
    .exec()?;
    close(n(&data(&gui::render(&ctx)?, "beam"), 24), 0.375);
    lua.load(
        r#"
        stale={}
        for i=1,218 do
            local b=other:Clone()
            b:SetTextureOffset(.4)
            table.insert(stale,b)
        end
        source:Emit(5)
        nextBeam=Instance.new("Beam",workspace)
        nextBeam.Attachment0=a;nextBeam.Attachment1=b
    "#,
    )
    .exec()?;
    let frame = gui::render(&ctx)?;
    assert_eq!(packet(&frame, "particles")["count"], 5);
    let items = frame["effects"].as_array().unwrap();
    assert_eq!(items.iter().filter(|e| e["kind"] == "beam").count(), 2);
    let prior = items
        .iter()
        .find(|e| e["kind"] == "beam" && e.get("texture").is_some())
        .unwrap();
    close(
        n(
            &STANDARD.decode(prior["data"].as_str().unwrap()).unwrap(),
            24,
        ),
        0.375,
    );
    assert_eq!(frame["effects"], gui::render(&ctx)?["effects"]);
    Ok(())
}

#[test]
fn nested_effects_follow_animated_bones_without_changing_attachment_rest_frames() -> Result<()> {
    let (lua, ctx) = setup()?;
    lua.load(ATTACHMENTS).exec()?;
    lua.load(r#"
        bone=Instance.new("Bone",base)
        mount=Instance.new("Attachment",bone)
        mount.Position=Vector3.yAxis
        a.Parent=mount
        b.Parent=mount
        beam=Instance.new("Beam",workspace)
        beam.Attachment0=a; beam.Attachment1=b; beam.Segments=1
        path=Instance.new("Trail",workspace)
        path.Attachment0=a; path.Attachment1=b; path.Lifetime=2
        Instance.new("PointLight",a)
        source=Instance.new("ParticleEmitter",b)
        source.Enabled=false
        source.Texture=""
        source.Speed=NumberRange.new(4)
        source.Lifetime=NumberRange.new(2)
    "#).exec()?;
    let initial = gui::render(&ctx)?;
    close(n(&data(&initial, "beam"), 0), -1.);
    lua.load(r#"
        bone.Transform=CFrame.new(5,3,0)*CFrame.Angles(0,0,math.pi/2)
        assert(a.WorldPosition==Vector3.new(-1,1,0))
        source:Emit(1)
    "#).exec()?;
    tick(&ctx, 0.25);
    let frame = gui::render(&ctx)?;
    let beam = data(&frame, "beam");
    close(n(&beam, 0), 4.);
    close(n(&beam, 4), 2.);
    close(n(&beam, 32), 4.);
    close(n(&beam, 36), 4.);
    let trail = data(&frame, "trail");
    close(n(&trail, 32), 4.);
    close(n(&trail, 36), 3.);
    let particles = data(&frame, "particles");
    close(n(&particles, 0), 3.);
    close(n(&particles, 4), 4.);
    let light = &frame["lights"][0]["at"];
    close(light[0].as_f64().unwrap() as f32, 4.);
    close(light[1].as_f64().unwrap() as f32, 2.);
    Ok(())
}

#[test]
fn textured_beam_bends_through_rotated_attachment_axes_and_wraps_offset() -> Result<()> {
    let (lua, ctx) = setup()?;
    lua.load(ATTACHMENTS).exec()?;
    lua.load(
        r#"
        beam=Instance.new("Beam",workspace)
        beam.Attachment0=a;beam.Attachment1=b;beam.Segments=2
        beam.CurveSize0=2;beam.CurveSize1=2
        a.Orientation=p(0,0,90); b.Orientation=p(0,0,-90)
        beam.TextureSpeed=.5
        beam:SetTextureOffset(.8)
        beam.Texture="rbxassetid://77"
        beam.Width0=.5;beam.Width1=1.5
        beam.Color=ColorSequence.new(Color3.new(1,0,0),Color3.new(0,1,0))
    "#,
    )
    .exec()?;
    let frame = gui::render(&ctx)?;
    let buf = data(&frame, "beam");
    assert_eq!(buf.len(), 3 * 32);
    close(n(&buf, 24), 0.);
    close(n(&buf, 32), 0.);
    close(n(&buf, 36), 1.5);
    close(n(&buf, 56), 0.5);
    close(n(&buf, 88), 1.);
    assert_eq!(&buf[60..64], &[128, 128, 0, 128]);
    let projected = crate::render_projection::project_frame(frame).unwrap();
    assert!(projected
        .assets()
        .iter()
        .any(|asset| asset.kind == "texture" && asset.reference == "rbxassetid://77"));
    lua.load("beam:SetTextureOffset(2.25)").exec()?;
    tick(&ctx, 1.);
    let buf = data(&gui::render(&ctx)?, "beam");
    close(n(&buf, 24), 0.75);
    lua.load("beam:SetTextureOffset();beam.TextureMode=Enum.TextureMode.Wrap;beam.TextureLength=2")
        .exec()?;
    let buf = data(&gui::render(&ctx)?, "beam");
    close(n(&buf, 24), 0.);
    close(n(&buf, 88), 1.0_f32.hypot(1.5));
    lua.load("a:Destroy()").exec()?;
    assert!(gui::render(&ctx)?.get("effects").is_none());
    Ok(())
}

#[test]
fn trails_clip_to_length_fade_after_disable_clear_and_do_not_bridge_replaced_ends() -> Result<()> {
    let (lua, ctx) = setup()?;
    lua.load(ATTACHMENTS).exec()?;
    lua.load(
        r#"
        path=Instance.new("Trail",workspace)
        path.Attachment0=a;path.Attachment1=b
        path.MinLength=.5;path.MaxLength=2;path.Lifetime=1
        path.WidthScale=NumberSequence.new(1,0)
        path.Transparency=NumberSequence.new(0,1)
    "#,
    )
    .exec()?;
    assert!(gui::render(&ctx)?.get("effects").is_none());
    lua.load("base.CFrame=CFrame.new(0,0.25,0)").exec()?;
    tick(&ctx, 0.1);
    assert!(gui::render(&ctx)?.get("effects").is_none());
    lua.load("base.CFrame=CFrame.new(0,4,0)").exec()?;
    tick(&ctx, 0.4);
    let a = data(&gui::render(&ctx)?, "trail");
    assert_eq!(a.len(), 64);
    close(n(&a, 4), 2.);
    close(n(&a, 36), 4.);
    close(n(&a, 12), 0.8);
    close(n(&a, 44), 1.);
    assert_eq!(a[31], 204);
    lua.load("path.Enabled=false;base.CFrame=CFrame.new(0,10,0)")
        .exec()?;
    tick(&ctx, 0.3);
    let b = data(&gui::render(&ctx)?, "trail");
    close(n(&b, 4), 2.);
    close(n(&b, 36), 4.);
    close(n(&b, 44), 0.7);
    assert_eq!(b[31], 128);
    tick(&ctx, 1.);
    assert!(gui::render(&ctx)?.get("effects").is_none());
    lua.load("path.Enabled=true").exec()?;
    gui::render(&ctx)?;
    lua.load("base.CFrame=CFrame.new(0,11,0)").exec()?;
    assert_eq!(data(&gui::render(&ctx)?, "trail").len(), 64);
    lua.load("path.Attachment0=a:Clone();path.Attachment0.Parent=base")
        .exec()?;
    assert!(gui::render(&ctx)?.get("effects").is_none());
    lua.load("base.CFrame=CFrame.new(0,12,0)").exec()?;
    assert_eq!(data(&gui::render(&ctx)?, "trail").len(), 64);
    lua.load("path:Clear()").exec()?;
    assert!(gui::render(&ctx)?.get("effects").is_none());
    lua.load("base.CFrame=CFrame.new(0,13,0)").exec()?;
    assert_eq!(data(&gui::render(&ctx)?, "trail").len(), 64);
    Ok(())
}

#[test]
fn sharing_image_content_across_sprites_gui_and_mesh_produces_a_single_png() -> Result<()> {
    let (lua, ctx) = setup()?;
    lua.load(SOURCE).exec()?;
    lua.load(
        r#"
        art=assets:CreateEditableImage({Size=v(8,8)})
        art:DrawCircle(v(4,4),3,Color3.new(1,.2,0))
        local tex=Content.fromObject(art)
        local gui=game.Players.LocalPlayer.PlayerGui.Main
        local box=Instance.new("ImageLabel",gui)
        box.Size=UDim2.fromOffset(72,48)
        box.ImageContent=tex
        local p2=Instance.new("ParticleEmitter2D",box)
        p2.TextureContent=tex;p2.Enabled=false;p2:Emit(4)
        source.TextureContent=tex;source:Emit(5)
        local holder=Instance.new("MeshPart",workspace)
        holder.Anchored=true;holder.TextureContent=tex
        local beam=Instance.new("Beam",workspace)
        beam.Attachment0=anchor
        local other=Instance.new("Attachment",host)
        other.Position=p(1,0,0)
        beam.Attachment1=other;beam.TextureContent=tex
        beam:SetTextureOffset(.375)
    "#,
    )
    .exec()?;
    let f = gui::render(&ctx)?;
    assert_eq!(f["localImages"].as_object().unwrap().len(), 1);
    let image = &f["gui"][0]["localImage"];
    assert!(image.is_string());
    for kind in ["particles", "gui", "beam"] {
        let e = packet(&f, kind);
        assert_eq!(e["localTexture"], *image);
        assert!(e.get("texture").is_none());
    }
    close(n(&data(&f, "beam"), 24), 0.375);
    let gui = gui::render_view(&ctx, false)?;
    assert_eq!(gui["effects"].as_array().unwrap().len(), 1);
    assert_eq!(gui["effects"][0]["kind"], "gui");
    assert_eq!(packet(&gui, "gui"), packet(&f, "gui"));
    let projected = crate::render_projection::project_frame(f).unwrap();
    assert!(projected
        .assets()
        .iter()
        .all(|asset| asset.kind != "texture"));
    lua.load("art:Destroy()").exec()?;
    let f = gui::render(&ctx)?;
    assert!(f.get("localImages").is_none());
    Ok(())
}

#[test]
fn scaled_clipped_frame_provides_emitter_metrics_without_text() -> Result<()> {
    let (lua, ctx) = setup()?;
    lua.load(
        r#"
        box=Instance.new("Frame",game.Players.LocalPlayer.PlayerGui.Main)
        box.Size=UDim2.fromOffset(120,64)
        box.ClipsDescendants=true
        box.Rotation=30
        zoom=Instance.new("UIScale",box)
        zoom.Scale=1.5
        puff=Instance.new("ParticleEmitter2D",box)
        puff.EmissionMode=Enum.ParticleEmitter2DEmissionMode.Point
        puff.Enabled=false
        puff.Size=NumberSequence.new(24)
        puff:Emit(1)
    "#,
    )
    .exec()?;
    let frame = gui::render_view(&ctx, false)?;
    let node = &frame["gui"][0];
    assert_eq!(node["uiScale"], 1.5);
    assert_eq!(node["clipsDescendants"], true);
    let sprite = data(&frame, "gui");
    close(n(&sprite, 24), 72.);
    close(n(&sprite, 28), 72.);
    for i in 0..2 {
        let b = &node["box"];
        close(
            n(&sprite, i * 4),
            (b[i].as_f64().unwrap() + b[i + 2].as_f64().unwrap() / 2.) as f32,
        );
    }
    lua.load("zoom.Scale=.5").exec()?;
    close(n(&data(&gui::render_view(&ctx, false)?, "gui"), 24), 24.);
    Ok(())
}

#[test]
fn texture_cells_rotation_and_independent_envelopes_are_stable_across_polls() -> Result<()> {
    let (lua, ctx) = setup()?;
    lua.load(SOURCE).exec()?;
    lua.load(
        r#"
        source.FlipbookLayout=Enum.ParticleFlipbookLayout.Grid2x2
        source.FlipbookMode=Enum.ParticleFlipbookMode.PingPong
        source.FlipbookFramerate=NumberRange.new(2)
        source.FlipbookBlendFrames=true
        source.Orientation=Enum.ParticleOrientation.VelocityParallel
        source.Rotation=NumberRange.new(90); source.RotSpeed=NumberRange.new(-30)
        source.Lifetime=NumberRange.new(4)
        source.Size=NumberSequence.new({
            NumberSequenceKeypoint.new(0,4,1),NumberSequenceKeypoint.new(1,4,1)
        })
        source:Emit(1)
    "#,
    )
    .exec()?;
    let initial = gui::render(&ctx)?;
    let sprite = data(&initial, "particles");
    let p = packet(&initial, "particles");
    assert_eq!(p["grid"], json!([2, 2]));
    assert_eq!(p["orientation"], 2);
    assert_eq!(&sprite[40..43], &[0, 1, 0]);
    tick(&ctx, 0.75);
    let mid = gui::render(&ctx)?;
    let b = data(&mid, "particles");
    assert_eq!(&b[40..43], &[1, 2, 128]);
    close(n(&b, 32), 67.5f32.to_radians());
    assert!((n(&b, 24) - n(&sprite, 24)).abs() > 0.0001);
    assert_eq!(mid["effects"], gui::render(&ctx)?["effects"]);
    tick(&ctx, 1.);
    assert_eq!(
        &data(&gui::render(&ctx)?, "particles")[40..43],
        &[3, 2, 128]
    );
    lua.load(
        "source.FlipbookMode=Enum.ParticleFlipbookMode.OneShot; source.FlipbookBlendFrames=false",
    )
    .exec()?;
    tick(&ctx, 1.75);
    assert_eq!(&data(&gui::render(&ctx)?, "particles")[40..43], &[3, 3, 0]);
    Ok(())
}

#[test]
fn finite_effect_projection_prioritizes_bursts_and_releases_disabled_or_destroyed_sources(
) -> Result<()> {
    let (lua, ctx) = setup()?;
    lua.load(SOURCE).exec()?;
    lua.load(
        r#"
        emitters={}
        for i=1,10 do
            local copy=source:Clone(); copy.Parent=anchor; copy:Emit(1000000)
            table.insert(emitters,copy)
        end
    "#,
    )
    .exec()?;
    let full = gui::render(&ctx)?;
    let items = full["effects"].as_array().unwrap();
    assert_eq!(
        items
            .iter()
            .map(|e| e["count"].as_u64().unwrap())
            .sum::<u64>(),
        1536
    );
    assert_eq!(full["omittedEffects"], 4);
    assert!(full["effects"].to_string().len() <= 124 * 1024);
    assert_eq!(full["effects"], gui::render(&ctx)?["effects"]);
    crate::render_projection::project_frame(full).unwrap();
    lua.load("for _,e in ipairs(emitters) do e:Clear() end")
        .exec()?;
    assert!(gui::render(&ctx)?.get("effects").is_none());
    lua.load("source:Emit(2)").exec()?;
    assert_eq!(packet(&gui::render(&ctx)?, "particles")["count"], 2);
    lua.load("host:Destroy()").exec()?;
    assert!(gui::render(&ctx)?.get("effects").is_none());
    Ok(())
}

#[test]
fn preview_lights_follow_part_faces_and_attachments_and_skip_gui_only_frames() -> Result<()> {
    let (lua, ctx) = setup()?;
    lua.load(
        r#"
        lamp=Instance.new("Part",workspace);lamp.Anchored=true
        lamp.Size=p(2,4,6)
        lamp.CFrame=CFrame.new(10,5,0)*CFrame.Angles(0,math.pi/2,0)
        bulb=Instance.new("PointLight",lamp)
        bulb.Color=Color3.new(1,.25,0);bulb.Range=12
        panel=Instance.new("SurfaceLight",lamp)
        panel.Face=Enum.NormalId.Front
        panel.Angle=60
        socket=Instance.new("Attachment",lamp)
        socket.Position=p(0,1,0)
        flash=Instance.new("SpotLight",socket)
        flash.Face=Enum.NormalId.Top
        local ignored=Instance.new("PointLight",workspace)
    "#,
    )
    .exec()?;
    let frame = gui::render(&ctx)?;
    let lights = frame["lights"].as_array().unwrap();
    assert_eq!(lights.len(), 3);
    let light = |kind: &str| lights.iter().find(|l| l["kind"] == kind).unwrap();
    assert_eq!(light("point")["at"], json!([10., 5., 0.]));
    assert_eq!(light("point")["range"], 12.);
    assert_eq!(light("point")["color"], json!([1., 0.25, 0.]));
    let surface = light("surface");
    close(surface["at"][0].as_f64().unwrap() as f32, 7.);
    close(surface["direction"][0].as_f64().unwrap() as f32, -1.);
    assert_eq!(surface["half"], json!([1., 2.]));
    assert_eq!(surface["angle"], 60.);
    assert_eq!(light("spot")["at"], json!([10., 6., 0.]));
    assert_eq!(light("spot")["direction"], json!([0., 1., 0.]));
    assert!(gui::render_view(&ctx, false)?.get("lights").is_none());
    lua.load("bulb.Enabled=false;flash:Destroy();panel.Parent=socket")
        .exec()?;
    let frame = gui::render(&ctx)?;
    assert_eq!(frame["lights"].as_array().unwrap().len(), 1);
    assert_eq!(frame["lights"][0]["kind"], "spot");
    lua.load("lamp.Parent=nil").exec()?;
    assert!(gui::render(&ctx)?.get("lights").is_none());
    Ok(())
}

#[test]
fn animated_bones_move_local_lights_and_nearest_sources_win_the_preview_budget() -> Result<()> {
    let (lua, ctx) = setup()?;
    lua.load(
        r#"
        host = Instance.new("Part", workspace)
        host.Anchored = true
        host.CFrame = CFrame.new(1,2,3)
        bone = Instance.new("Bone", host)
        bone.CFrame = CFrame.new(0,1,0)
        bone.Transform = CFrame.new(0,0,2)
        bulb = Instance.new("PointLight", bone)
        for i=1,21 do
            local part = Instance.new("Part",workspace)
            part.Anchored = true
            part.CFrame = CFrame.new(200+i*100,0,0)
            Instance.new("PointLight",part)
        end
    "#,
    )
    .exec()?;
    let frame = gui::render(&ctx)?;
    let lights = frame["lights"].as_array().unwrap();
    assert_eq!(lights.len(), 16);
    assert_eq!(frame["omittedLights"], 6);
    assert!(lights.iter().any(|l| l["at"] == json!([1., 3., 5.])));
    assert!(lights.iter().all(|l| l["at"][0].as_f64().unwrap() <= 1700.));
    lua.load("bone.Transform = CFrame.new(2,0,0)").exec()?;
    let frame = gui::render(&ctx)?;
    assert!(frame["lights"]
        .as_array()
        .unwrap()
        .iter()
        .any(|l| l["at"] == json!([3., 3., 3.])));
    Ok(())
}
