use super::super::mesh::wrap::Triangle;
use super::*;

type Uv = [f64; 2];
fn sub(a: Uv, b: Uv) -> Uv {
    [a[0] - b[0], a[1] - b[1]]
}
fn det(a: Uv, b: Uv) -> f64 {
    a[0] * b[1] - a[1] * b[0]
}

pub(in crate::rust_host::editable) fn transfer(
    lua: &Lua,
    ctx: &WorldRef,
    src: &Image,
    plan: &[Triangle],
    reverse: bool,
) -> Result<MultiValue> {
    let image = src.read(|pixels| {
        let (w, h) = (pixels.w, pixels.h);
        let size = pixels.data.len();
        let Some(out) = Object::new(ctx, "EditableImage", size, || {
            Payload::Image(Pixels {
                w,
                h,
                data: vec![0; size],
            })
        }) else {
            return Ok(None);
        };
        Image(out.clone()).write(|p| {
            let mut work = 0;
            for triangle in plan {
                let (from, to) = if reverse {
                    (triangle.cage, triangle.target)
                } else {
                    (triangle.target, triangle.cage)
                };
                let [a, b, c] = to.map(|uv| [uv[0] * w as f64, uv[1] * h as f64]);
                let (ab, ac) = (sub(b, a), sub(c, a));
                let area = det(ab, ac);
                if area.abs() < 1e-12 || !area.is_finite() {
                    continue;
                }
                let left = a[0].min(b[0]).min(c[0]).floor() as usize;
                let top = a[1].min(b[1]).min(c[1]).floor() as usize;
                let right = (a[0].max(b[0]).max(c[0]).ceil() as usize).min(w);
                let bottom = (a[1].max(b[1]).max(c[1]).ceil() as usize).min(h);
                if left >= right || top >= bottom {
                    continue;
                }
                work += (right - left) * (bottom - top);
                if work > 8 * 1024 * 1024 {
                    return Err(err("Texture transfer pixel budget exceeded"));
                }
                for y in top..bottom {
                    for x in left..right {
                        let d = sub([x as f64 + 0.5, y as f64 + 0.5], a);
                        let u = det(d, ac) / area;
                        let v = det(ab, d) / area;
                        if u < -1e-9 || v < -1e-9 || u + v > 1. + 1e-9 {
                            continue;
                        }
                        let [s, t] = [0, 1]
                            .map(|k| from[0][k] * (1. - u - v) + from[1][k] * u + from[2][k] * v);
                        if (0.0..=1.).contains(&s) && (0.0..=1.).contains(&t) {
                            let color = pixels.sample(s * w as f64, t * h as f64, false);
                            p.pixel(x, y).copy_from_slice(&color);
                        }
                    }
                }
            }
            Ok(())
        })?;
        Ok(Some(out))
    })?;
    result(lua, image)
}
