//! A bounded software preview of the current game view, not desktop capture.
//! Rasterize projected part boxes and GUI fills from the preview scene. An
//! embedded renderer can use the same content format for a full rendering.
use super::*;
use crate::rust_host::{gui, movement, values};

pub(super) type Rgb = [u8; 3];
pub(super) fn color(v: &Json) -> Rgb {
    std::array::from_fn(|k| {
        (v["$color3"][k].as_f64().unwrap_or(0.5).clamp(0., 1.) * 255.).round() as u8
    })
}
pub(super) fn fill(dst: &mut Pixels, bounds: [f64; 4], rgb: Rgb, alpha: f64, work: &mut usize) {
    let [x, y, w, h] = bounds;
    if alpha <= 0. || w <= 0. || h <= 0. {
        return;
    }
    let l = x.floor() as usize;
    let t = y.floor() as usize;
    let r = ((x + w).ceil() as usize).min(dst.w);
    let b = ((y + h).ceil() as usize).min(dst.h);
    if l >= r || t >= b || *work < (r - l) * (b - t) {
        return;
    }
    *work -= (r - l) * (b - t);
    let a = (alpha.clamp(0., 1.) * 255.).round() as u32;
    for row in t..b {
        for p in dst.data[4 * (row * dst.w + l)..4 * (row * dst.w + r)].chunks_exact_mut(4) {
            for c in 0..3 {
                p[c] = ((p[c] as u32 * (255 - a) + rgb[c] as u32 * a + 127) / 255) as u8;
            }
            p[3] = 255;
        }
    }
}
fn render(lua: &Lua, ctx: &WorldRef, frame: &Json, out: &mut Pixels, ui: bool) {
    let (width, height) = (out.w as f64, out.h as f64);
    let mut work = out.w * out.h * 16;
    fill(out, [0., 0., width, height], [162, 194, 218], 1., &mut work);
    if let Ok(camera) = movement::cframe_from_json_lenient(&frame["camera"]["frame"]) {
        let focal = height * 0.5
            / (frame["camera"]["fov"].as_f64().unwrap_or(70.).to_radians() * 0.5).tan();
        let mut parts = Vec::new();
        for part in frame["parts"].as_array().into_iter().flatten() {
            let alpha = (1. - part["transparency"].as_f64().unwrap_or(0.))
                * (1. - part["localTransparency"].as_f64().unwrap_or(0.));
            if alpha <= 0. {
                continue;
            }
            let pos = [0, 1, 2].map(|i| {
                part["position"]["$vector3"][i].as_f64().unwrap_or(0.) - camera.position[i]
            });
            let [x, y, z] = [0, 1, 2].map(|i| {
                (0..3)
                    .map(|j| pos[j] * camera.rotation[j * 3 + i])
                    .sum::<f64>()
            });
            if !z.is_finite() || z >= -0.01 {
                continue;
            }
            let s = focal / (-z);
            let [w, h] = [0, 1].map(|i| part["size"]["$vector3"][i].as_f64().unwrap_or(0.) * s);
            let rect = [
                width * 0.5 + x * s - w * 0.5,
                height * 0.5 - y * s - h * 0.5,
                w,
                h,
            ];
            parts.push((z, rect, color(&part["color"]), alpha));
        }
        parts.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
        for (_, rect, c, alpha) in parts {
            fill(out, rect, c, alpha, &mut work);
        }
        wireframe::render(
            lua,
            ctx,
            out,
            &camera,
            focal,
            height / frame["viewport"][1].as_f64().unwrap_or(height),
        );
    }
    if !ui {
        return;
    }
    let scale = [
        width / frame["viewport"][0].as_f64().unwrap_or(width),
        height / frame["viewport"][1].as_f64().unwrap_or(height),
    ];
    for item in frame["gui"].as_array().into_iter().flatten() {
        let rect = std::array::from_fn(|i| item["box"][i].as_f64().unwrap_or(0.) * scale[i % 2]);
        fill(
            out,
            rect,
            color(&item["background"]),
            1. - item["backgroundTransparency"].as_f64().unwrap_or(1.),
            &mut work,
        );
    }
}
const IMAGES: &str = "Rove.Capture.Images";

// Capture storage is charged to the editable budget, not to the Luau heap.
// A frame must release its strong reference on eviction even when the VM is
// between collections. Content explicitly requested by callers owns its copy
// of the reference, and remains readable after the capture rolls off.
struct Frame(Option<Object>);
pub(in crate::rust_host) fn retain_frame(frame: &mlua::AnyUserData) -> Result<Object> {
    frame
        .borrow::<Frame>()?
        .0
        .clone()
        .ok_or_else(|| err("Capture expired"))
}
pub(in crate::rust_host) fn copy_frame(image: &Object) -> Result<(usize, usize, Vec<u8>)> {
    Image(image.clone()).read(|pixels| Ok((pixels.w, pixels.h, pixels.data.clone())))
}
impl mlua::UserData for Frame {
    fn add_methods<M: mlua::UserDataMethods<Self>>(m: &mut M) {
        m.add_method_mut("Release", |_, frame, ()| {
            frame.0 = None;
            Ok(())
        });
        m.add_method("Content", |lua, frame, ()| match frame.0.as_ref() {
            Some(image) => values::from_json(
                lua,
                &json!({"$content":{"source_type":3,"object_id":image.id()}}),
            ),
            None => Ok(Value::Nil),
        });
    }
}
pub(super) fn resolve(lua: &Lua, uri: &str) -> Result<Object> {
    if let Some(images) = lua.named_registry_value::<Option<Table>>(IMAGES)? {
        if let Some(frame) = images.raw_get::<Option<mlua::AnyUserData>>(uri)? {
            if let Some(image) = frame.borrow::<Frame>()?.0.as_ref() {
                return Ok(image.clone());
            }
        }
    }
    Err(err("Capture is no longer available"))
}

pub(in crate::rust_host) fn snapshot(
    lua: &Lua,
    ctx: &WorldRef,
    ui: bool,
    limit: usize,
    uri: Option<String>,
) -> Result<(Value, usize, usize)> {
    let frame = gui::render(ctx)?;
    let display = [0, 1].map(|i| frame["viewport"][i].as_f64().unwrap_or(0.));
    if display.iter().any(|v| !v.is_finite() || *v < 1.) {
        return Err(err("No active viewport"));
    }
    let factor = (limit.clamp(32, 1024) as f64 / display[0].max(display[1])).min(1.);
    let [w, h] = display.map(|n| (n * factor).round().max(1.) as usize);
    let n = w * h * 4;
    let image = Object::new(ctx, "EditableImage", n, || {
        let mut pixels = Pixels {
            w,
            h,
            data: vec![0; n],
        };
        render(lua, ctx, &frame, &mut pixels, ui);
        Payload::Image(pixels)
    })
    .ok_or_else(|| err("Capture storage exhausted"))?;
    let saved = Value::UserData(lua.create_userdata(Frame(Some(image)))?);
    if let Some(uri) = uri {
        let images = match lua.named_registry_value::<Option<Table>>(IMAGES)? {
            Some(t) => t,
            None => {
                let t = lua.create_table()?;
                let mt = lua.create_table()?;
                mt.raw_set("__mode", "v")?;
                t.set_metatable(Some(mt))?;
                lua.set_named_registry_value(IMAGES, t.clone())?;
                t
            }
        };
        images.raw_set(uri, saved.clone())?;
    }
    Ok((saved, w, h))
}
