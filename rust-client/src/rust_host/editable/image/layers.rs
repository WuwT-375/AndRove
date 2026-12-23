//! Compose only decoded image data. The color map controls the coverage of
//! all the maps in a layer, even if the other textures have different sizes.
use super::*;

const MAPS: [&str; 5] = [
    "ColorMap",
    "NormalMap",
    "RoughnessMap",
    "MetalnessMap",
    "EmissiveMap",
];
const OUTPUTS: [&str; 5] = [
    "ColorMapContent",
    "NormalMapContent",
    "RoughnessMapContent",
    "MetalnessMapContent",
    "EmissiveMaskContent",
];

pub(in crate::rust_host::editable) struct Composition {
    outputs: [Option<Image>; 5],
    layers: Vec<Json>,
    // Content JSON carries only weak IDs. Keep the original editable inputs
    // alive without retaining Lua tables or duplicating their pixel arrays.
    _sources: Vec<Object>,
}

impl Composition {
    pub(in crate::rust_host::editable) fn output(&self, key: &str) -> Option<&Object> {
        let index = OUTPUTS.iter().position(|&k| k == key)?;
        self.outputs[index].as_ref().map(|im| &im.0)
    }
}

impl Assets {
    pub(in crate::rust_host) fn clear_composition(&mut self, id: &str) {
        if self.compositions.contains_key(id) {
            Rc::make_mut(&mut self.compositions).remove(id);
        }
    }
}

fn target(ctx: &WorldRef, args: &MultiValue) -> Result<String> {
    args.front()
        .and_then(|o| world::instance_id_in(o, ctx))
        .filter(|id| world::is_a(ctx, id, "Decal") && ctx.borrow().nodes.is_live(id))
        .ok_or_else(|| err("Expected a Decal"))
}

pub(in crate::rust_host::editable) fn get_layers(
    lua: &Lua,
    ctx: &WorldRef,
    _: &str,
    args: MultiValue,
) -> Result<MultiValue> {
    if ctx.borrow().snapshot["client_api"]["pluginTest"].as_bool() != Some(true)
        || !crate::rust_host::scheduler::has_capability(lua, "Plugin")
    {
        return Err(err("GetComposedDecalLayers requires PluginOrOpenCloud"));
    }
    let id = target(ctx, &args)?;
    let result = lua.create_table()?;
    let stack = ctx.borrow().assets.compositions.get(&id).cloned();
    if let Some(stack) = stack {
        for (i, row) in stack.layers.iter().enumerate() {
            result.raw_set(i + 1, crate::rust_host::values::from_json(lua, row)?)?;
        }
    }
    Ok(MultiValue::from_vec(vec![Value::Table(result)]))
}

fn uv(layer: &Table, key: &str, default: f64) -> Result<[f64; 2]> {
    match layer.raw_get::<Value>(key)? {
        Value::Nil => Ok([default; 2]),
        Value::UserData(u) => {
            let v = u.borrow::<Vector2>()?;
            if v.x.is_finite() && v.y.is_finite() {
                return Ok([v.x, v.y]);
            }
            Err(err("Nonfinite UV transform"))
        }
        _ => Err(err("Expected Vector2 UV transform")),
    }
}

fn blend(dst: &mut [u8], src: [u8; 4], alpha: u8) {
    let a = alpha as u32 * 255;
    let b = dst[3] as u32 * (255 - alpha as u32);
    if a == 0 {
        return;
    }
    for c in 0..3 {
        dst[c] = ((src[c] as u32 * a + dst[c] as u32 * b + (a + b) / 2) / (a + b)) as u8;
    }
    dst[3] = ((a + b + 127) / 255) as u8;
}

#[test]
fn host_composition_retains_both_maps_after_missing_asset() -> Result<()> {
    let (lua, world) = crate::rust_host::editable_tests::setup()?;
    world.borrow_mut().snapshot["client_api"] = json!({
        "imageAssets":{
            "11":{"Width":1,"Height":1,"RgbaBase64":"/wAA/w=="},
            "12":{"Width":1,"Height":1,"RgbaBase64":"AP8AAA=="}
        },
        "assetVersionHistory":{"11":{"2":77}},
        "imageVersions":{"77":{"Width":1,"Height":1,"RgbaBase64":"AAD/gA=="}}
    });
    lua.load(r#"
        decal=Instance.new("Decal")
        local red=Content.fromAssetId(11)
        local blue=Content.fromUri("rbxassetid://11?version=2")
        local base={ColorMap=red,MetalnessMap=red}
        assets:ComposeDecalAsync(decal,{base,{ColorMap=blue,MetalnessMap=Content.fromAssetId(12)}})
        assert(not pcall(assets.ComposeDecalAsync,assets,decal,{base,{ColorMap=blue,NormalMap=Content.fromAssetId(99)}}))
    "#).exec()?;
    let world = world.borrow();
    let stack = world.assets.compositions.values().next().unwrap();
    for (slot, expected) in [(0,[127,0,128,255]), (3,[127,128,0,255])] {
        stack.outputs[slot].as_ref().unwrap().read(|pixels| {
            assert_eq!(pixels.data, expected);
            Ok(())
        })?;
    }
    Ok(())
}

#[test]
fn composed_pixels_use_color_coverage_and_transformed_uvs() {
    let image = |data| Pixels { w: 2, h: 1, data };
    let mut out = image(vec![255, 0, 0, 255, 255, 0, 0, 255]);
    let mask = image(vec![0, 0, 255, 128, 0, 0, 0, 0]);
    let metal = image(vec![0, 255, 0, 0, 0, 0, 0, 0]);
    overlay(&mut out, &metal, &mask, [1., 1.], [0.5, 0.]);
    assert_eq!(out.data, [255, 0, 0, 255, 127, 128, 0, 255]);
}

fn overlay(out: &mut Pixels, source: &Pixels, mask: &Pixels, scale: [f64; 2], offset: [f64; 2]) {
    let coord = |x: usize, size: usize, axis: usize, n: usize| {
        if scale[axis] == 1. && offset[axis] == 0. {
            return x * n / size;
        }
        let uv = ((x as f64 + 0.5) / size as f64 * scale[axis] + offset[axis]).rem_euclid(1.);
        ((uv * n as f64) as usize).min(n - 1)
    };
    let sample = |p: &Pixels, x: usize, y: usize| {
        let x = coord(x, out.w, 0, p.w);
        let y = coord(y, out.h, 1, p.h);
        let i = (x + y * p.w) * 4;
        <[u8; 4]>::try_from(&p.data[i..i + 4]).unwrap()
    };
    for y in 0..out.h {
        for x in 0..out.w {
            let color = sample(source, x, y);
            let alpha = sample(mask, x, y)[3];
            let i = (x + y * out.w) * 4;
            blend(&mut out.data[i..i + 4], color, alpha);
        }
    }
}

pub(in crate::rust_host::editable) fn compose(
    lua: &Lua,
    ctx: &WorldRef,
    _: &str,
    args: MultiValue,
) -> Result<MultiValue> {
    let decal = target(ctx, &args)?;
    let layers = options(args.get(1))?.ok_or_else(|| err("Missing layers"))?;
    if !(1..=8).contains(&layers.raw_len()) {
        return Err(err("Expected 1 to 8 layers"));
    }
    let mut outputs = [const { None::<Image> }; 5];
    let mut records = Vec::new();
    let mut sources = Vec::new();
    let resolve = |val: &Value| -> Result<Image> {
        match source(lua, ctx, Some(val))? {
            Source::Shared(image) => Ok(image),
            Source::Decoded(Some(input)) => Ok(Image(input)),
            Source::Decoded(None) => Err(err("Image memory exhausted")),
        }
    };
    let mut work = 0usize;
    for i in 1..=layers.raw_len() {
        let layer: Table = layers.raw_get(i)?;
        let mut row = json!({});
        let scale = uv(&layer, "UVScale", 1.)?;
        let offset = uv(&layer, "UVOffset", 0.)?;
        if scale != [1.; 2] || offset != [0.; 2] {
            row["UVScale"] = json!({"$vector2":scale});
            row["UVOffset"] = json!({"$vector2":offset});
        }
        let val: Value = layer.raw_get("ColorMap")?;
        let color = resolve(&val)?;
        color.read(|mask| {
            for (slot, key) in MAPS.iter().enumerate() {
                let val: Value = layer.raw_get(*key)?;
                if val == Value::Nil {
                    continue;
                }
                let src = if slot == 0 {
                    Image(color.0.clone())
                } else {
                    resolve(&val)?
                };
                if outputs[slot].is_none() {
                    let size = mask.data.len();
                    let asset = Object::new(ctx, "EditableImage", size, || {
                        Payload::Image(Pixels {
                            w: mask.w,
                            h: mask.h,
                            data: vec![0; size],
                        })
                    })
                    .ok_or_else(|| err("Image memory exhausted"))?;
                    outputs[slot] = Some(Image(asset));
                }
                let Value::UserData(u) = &val else {
                    return Err(err("Expected Content"));
                };
                let encoded =
                    misc_values::enc_content(u)?.ok_or_else(|| err("Expected Content"))?;
                if object_id(&encoded).is_some() {
                    sources.push(src.0.clone());
                }
                row[*key] = encoded;
                src.read(|pixels| {
                    outputs[slot].as_ref().unwrap().write(|out| {
                        work += out.w * out.h;
                        if work > 32 * 1024 * 1024 {
                            return Err(err("Too many texture samples"));
                        }
                        overlay(out, pixels, mask, scale, offset);
                        Ok(())
                    })
                })?;
            }
            Ok(())
        })?;
        records.push(row);
    }
    // Commit only after all layers and the storage budget have been validated.
    for key in OUTPUTS.into_iter().chain(["TextureContent"]) {
        world::set_property(lua, ctx, &decal, key, json!({"$content":{"source_type":0}}))?;
    }
    Rc::make_mut(&mut ctx.borrow_mut().assets.compositions).insert(
        decal,
        Rc::new(Composition {
            outputs,
            layers: records,
            _sources: sources,
        }),
    );
    Ok(MultiValue::new())
}
