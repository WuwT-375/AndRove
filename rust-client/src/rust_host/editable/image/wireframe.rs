//! WireframeHandleAdornment is empty until drawn. Store bounded, typed
//! geometry per VM and project it only for the headless 3D preview.
use super::{
    viewport::{color, fill, Rgb},
    *,
};
use crate::rust_host::{cframe::CFrameValue, movement};
use std::collections::BTreeMap;

type Point = [f32; 3];
#[derive(Clone, Copy)]
struct Style {
    rgb: Rgb,
    alpha: u8,
    width: f32,
}
struct Line {
    a: Point,
    b: Point,
    style: Style,
}
struct Label {
    position: Point,
    text: String,
    size: f64,
    style: Style,
}
#[derive(Default)]
struct Wire {
    lines: Vec<Line>,
    labels: Vec<Label>,
}
#[derive(Default)]
struct Store {
    wires: BTreeMap<String, Wire>,
    count: usize,
    bytes: usize,
}

pub(in crate::rust_host) fn forget(lua: &Lua, id: &str) {
    if let Some(mut s) = lua.app_data_mut::<Store>() {
        if let Some(w) = s.wires.remove(id) {
            s.count -= w.lines.len() + w.labels.len();
            s.bytes -= w.labels.iter().map(|v| v.text.len()).sum::<usize>();
        }
    }
}
pub(in crate::rust_host) fn install(ctx: &WorldRef) {
    for key in ["AddLine", "AddLines", "AddPath", "AddText", "Clear"] {
        world::register_method_closure(
            ctx,
            "WireframeHandleAdornment",
            key,
            move |lua, ctx, id, args| {
                if !ctx.borrow().nodes.is_live(id) {
                    return Err(err("Wireframe adornment was destroyed"));
                }
                if key == "Clear" {
                    forget(lua, id)
                } else {
                    add(lua, ctx, id, key, args)?;
                }
                Ok(MultiValue::new())
            },
        );
    }
}
fn add(lua: &Lua, ctx: &WorldRef, id: &str, key: &str, args: MultiValue) -> Result<()> {
    use crate::rust_host::editable::mesh::point;
    let prop = |k: &str| world::get_property(ctx, id, k);
    let style = Style {
        rgb: color(&prop("Color3")?),
        alpha: ((1. - prop("Transparency")?.as_f64().unwrap_or(0.)).clamp(0., 1.) * 255.).round()
            as u8,
        width: prop("Thickness")?.as_f64().unwrap_or(1.).clamp(0., 128.) as f32,
    };
    let mut lines = Vec::new();
    let mut label = None;
    let mut bytes = 0;
    match key {
        "AddText" => {
            let Some(Value::String(text)) = args.get(1) else {
                return Err(err("Expected a label"));
            };
            let size = match args.get(2) {
                Some(Value::Integer(n)) => *n as f64,
                Some(Value::Number(n)) => *n,
                None | Some(Value::Nil) => 12.,
                _ => return Err(err("Expected text size")),
            };
            if size <= 0. || !size.is_finite() || text.as_bytes().len() > 1024 {
                return Err(err("Invalid label"));
            }
            let text = text.to_string_lossy();
            bytes = text.len();
            label = Some(Label {
                position: point(args.front())?,
                text,
                size,
                style,
            });
        }
        "AddLine" => lines.push(Line {
            a: point(args.front())?,
            b: point(args.get(1))?,
            style,
        }),
        _ => {
            let Some(Value::Table(points)) = args.front() else {
                return Err(err("Expected an array of points"));
            };
            let n = points.raw_len();
            let path = key == "AddPath";
            if !(2..=16384).contains(&n) || !path && n % 2 != 0 {
                return Err(err("Invalid point count"));
            }
            let closed = path && matches!(args.get(1), Some(Value::Boolean(true)));
            let at = |i| point(Some(&points.raw_get::<Value>(i)?));
            lines.reserve_exact(if path {
                n - 1 + usize::from(closed)
            } else {
                n / 2
            });
            for i in (1..n).step_by(if path { 1 } else { 2 }) {
                lines.push(Line {
                    a: at(i)?,
                    b: at(i + 1)?,
                    style,
                });
            }
            if closed {
                lines.push(Line {
                    a: at(n)?,
                    b: at(1)?,
                    style,
                })
            }
        }
    }
    if lua.app_data_ref::<Store>().is_none() {
        lua.set_app_data(Store::default());
    }
    let mut s = lua.app_data_mut::<Store>().unwrap();
    let count = lines.len() + usize::from(label.is_some());
    if s.count + count > 65536
        || s.bytes + bytes > 512 * 1024
        || (s.wires.len() >= 512 && !s.wires.contains_key(id))
    {
        return Err(err("Wireframe budget exhausted"));
    }
    let w = s.wires.entry(id.to_owned()).or_default();
    if w.lines.len() + lines.len() > 16384 || label.is_some() && w.labels.len() >= 256 {
        return Err(err("Too many primitives"));
    }
    w.lines.extend(lines);
    if let Some(text) = label {
        w.labels.push(text)
    }
    s.count += count;
    s.bytes += bytes;
    Ok(())
}

fn attached(ctx: &WorldRef, id: &str) -> bool {
    let w = ctx.borrow();
    let mut current = w.nodes.parent(id).flatten();
    for _ in 0..128 {
        let Some(id) = current else { return false };
        if matches!(
            w.nodes.class_name(&id),
            Some("Workspace" | "PlayerGui" | "CoreGui")
        ) {
            return true;
        }
        current = w.nodes.parent(&id).flatten();
    }
    false
}
type V = [f64; 3];
fn vector(ctx: &WorldRef, id: &str, key: &str, default: f64) -> V {
    let v = world::get_property(ctx, id, key).unwrap_or_default();
    std::array::from_fn(|i| v["$vector3"][i].as_f64().unwrap_or(default))
}
fn transform(ctx: &WorldRef, id: &str, view: &CFrameValue) -> Option<(CFrameValue, V)> {
    if !attached(ctx, id) || world::get_property(ctx, id, "Visible").ok()? == false {
        return None;
    }
    let adornee = world::ref_id(&world::get_property(ctx, id, "Adornee").ok()?)?;
    let pose = |id: &str| {
        movement::cframe_from_json_lenient(&world::get_property(ctx, id, "CFrame").ok()?).ok()
    };
    let mut offset = pose(id)?;
    if !world::is_a(ctx, &adornee, "Workspace") && !world::is_a(ctx, &adornee, "Terrain") {
        if !world::is_a(ctx, &adornee, "BasePart") || !attached(ctx, &adornee) {
            return None;
        }
        let size = vector(ctx, &adornee, "Size", 0.);
        let relative = vector(ctx, id, "SizeRelativeOffset", 0.);
        for i in 0..3 {
            offset.position[i] += relative[i] * size[i] * 0.5
        }
        offset = movement::compose(&pose(&adornee)?, &offset);
    }
    Some((
        movement::compose(view, &offset),
        vector(ctx, id, "Scale", 1.),
    ))
}

pub(super) fn render(
    lua: &Lua,
    ctx: &WorldRef,
    out: &mut Pixels,
    camera: &CFrameValue,
    focal: f64,
    ratio: f64,
) {
    let Some(s) = lua.app_data_ref::<Store>() else {
        return;
    };
    if s.count == 0 {
        return;
    }
    let view = movement::inverse(camera);
    let center = [out.w as f64 * 0.5, out.h as f64 * 0.5];
    let screen = |[x, y, z]: V| [center[0] - x * focal / z, center[1] + y * focal / z];
    let mut work = out.w * out.h * 4;
    let mut layers = Vec::new();
    for (id, wire) in &s.wires {
        if let Some((pose, scale)) = transform(ctx, id, &view) {
            let top = world::get_property(ctx, id, "AlwaysOnTop").unwrap_or_default() == true;
            let z = world::get_property(ctx, id, "ZIndex")
                .unwrap_or_default()
                .as_i64()
                .unwrap_or(-1);
            layers.push(((top, z), pose, scale, wire))
        }
    }
    layers.sort_by_key(|x| x.0);
    for (_, pose, scale, wire) in layers {
        let camera_point = |p: Point| -> V {
            std::array::from_fn(|i| {
                pose.position[i]
                    + (0..3)
                        .map(|j| pose.rotation[i * 3 + j] * p[j] as f64 * scale[j])
                        .sum::<f64>()
            })
        };
        for line in &wire.lines {
            if work == 0 {
                return;
            }
            let (mut a, mut b) = (camera_point(line.a), camera_point(line.b));
            if a[2] > b[2] {
                std::mem::swap(&mut a, &mut b)
            }
            if a[2] >= -0.01 {
                continue;
            }
            if b[2] > -0.01 {
                let t = (-0.01 - a[2]) / (b[2] - a[2]);
                for i in 0..2 {
                    b[i] = a[i] + (b[i] - a[i]) * t;
                }
                b[2] = -0.01;
            }
            draw(out, screen(a), screen(b), line.style, ratio, &mut work);
        }
        for label in &wire.labels {
            let p = camera_point(label.position);
            if p[2] < -0.01 {
                draw_text(out, screen(p), label, ratio, &mut work)
            }
        }
    }
}

// Walk the dominant screen dimension, clamped to the viewport. A giant or
// offscreen segment is at most one scanline's worth of steps. Draw each
// column (row on steep lines) once to avoid extra opacity at small angles.
fn draw(out: &mut Pixels, a: [f64; 2], b: [f64; 2], style: Style, ratio: f64, work: &mut usize) {
    if style.alpha == 0 || style.width <= 0. || a.into_iter().chain(b).any(|v| !v.is_finite()) {
        return;
    }
    let flip = (b[1] - a[1]).abs() > (b[0] - a[0]).abs();
    let i = usize::from(flip);
    let n = if flip { out.h } else { out.w };
    let from = (a[i].min(b[i]).floor() as usize).min(n);
    let to = (a[i].max(b[i]).floor() as usize).saturating_add(1).min(n);
    let slope = if a[i] != b[i] {
        (b[1 - i] - a[1 - i]) / (b[i] - a[i])
    } else {
        0.
    };
    let width = (style.width as f64 * ratio * slope.hypot(1.))
        .round()
        .clamp(1., 128.);
    for x in from..to {
        if *work == 0 {
            break;
        }
        *work -= 1;
        let y = (a[1 - i] + (x as f64 - a[i]) * slope - width * 0.5).round();
        let rect = if flip {
            [y, x as f64, width, 1.]
        } else {
            [x as f64, y, 1., width]
        };
        fill(out, rect, style.rgb, style.alpha as f64 / 255., work);
    }
}

fn draw_text(out: &mut Pixels, [x, y]: [f64; 2], label: &Label, ratio: f64, work: &mut usize) {
    if !x.is_finite() || !y.is_finite() || label.style.alpha == 0 {
        return;
    }
    let pixel = (label.size * ratio / 6.).round().clamp(1., 32.);
    let mut left = (x - label.text.chars().count() as f64 * 2. * pixel).round();
    let top = (y - 2.5 * pixel).round();
    for ch in label.text.chars() {
        if left >= out.w as f64 || *work == 0 {
            return;
        }
        let glyph = glyph(ch.to_ascii_uppercase());
        for j in 0..15 {
            if glyph & (1 << (14 - j)) == 0 {
                continue;
            }
            let rect = [
                left + (j % 3) as f64 * pixel,
                top + (j / 3) as f64 * pixel,
                pixel,
                pixel,
            ];
            fill(
                out,
                rect,
                label.style.rgb,
                label.style.alpha as f64 / 255.,
                work,
            );
        }
        left += pixel * 4.;
    }
}
// Compact 3 x 5 fallback for preview labels, one octal digit per row.
fn glyph(ch: char) -> u16 {
    match ch {
        '0' => 0o75557,
        '1' => 0o26227,
        '2' => 0o71247,
        '3' => 0o71317,
        '4' => 0o55711,
        '5' => 0o74616,
        '6' => 0o34757,
        '7' => 0o71222,
        '8' => 0o75757,
        '9' => 0o75716,
        'A' => 0o25755,
        'B' => 0o65656,
        'C' => 0o34443,
        'D' => 0o65556,
        'E' => 0o74647,
        'F' => 0o74644,
        'G' => 0o34553,
        'H' => 0o55755,
        'I' => 0o72227,
        'J' => 0o11152,
        'K' => 0o55655,
        'L' => 0o44447,
        'M' => 0o57755,
        'N' => 0o57775,
        'O' => 0o25552,
        'P' => 0o65644,
        'Q' => 0o25573,
        'R' => 0o65655,
        'S' => 0o34216,
        'T' => 0o72222,
        'U' => 0o55557,
        'V' => 0o55552,
        'W' => 0o55775,
        'X' => 0o55255,
        'Y' => 0o55222,
        'Z' => 0o71247,
        ' ' => 0o00000,
        '!' => 0o22202,
        '?' => 0o61202,
        '+' => 0o02720,
        '-' => 0o00700,
        '_' => 0o00007,
        '.' => 0o00002,
        ',' => 0o00024,
        ':' => 0o02020,
        '/' => 0o11244,
        '(' => 0o24442,
        ')' => 0o21112,
        '=' => 0o07070,
        '#' => 0o57575,
        '<' => 0o12421,
        '>' => 0o42124,
        _ => 0o75557,
    }
}
