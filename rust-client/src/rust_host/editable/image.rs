//! RGBA8 pixels. All bounds and formats are checked before entering a write.
use super::*;
use std::io::Read;
mod projection;
mod layers;
mod viewport;
pub(super) mod wireframe;
pub(in crate::rust_host) use viewport::{copy_frame, retain_frame, snapshot};
mod transfer;
pub(super) use transfer::transfer;
pub(super) use layers::{compose, get_layers, Composition};

pub(super) struct Image(pub(super) Object);
impl Handle for Image {
    fn asset(&self) -> &Object {
        &self.0
    }
}
#[derive(Clone)]
pub(super) struct Pixels {
    w: usize,
    h: usize,
    data: Vec<u8>,
}
fn dimensions(v: [f64; 2]) -> Result<[usize; 2]> {
    if v.iter()
        .any(|n| n.fract() != 0. || !(1.0..=1024.0).contains(n))
    {
        return Err(err("Image dimensions must be integers from 1 to 1024"));
    }
    Ok([v[0] as usize, v[1] as usize])
}
pub(super) fn create(lua: &Lua, ctx: &WorldRef, _: &str, args: MultiValue) -> Result<MultiValue> {
    let size = option(options(args.front())?, "Size")?;
    let [w, h] = if size == Value::Nil {
        [512, 512]
    } else {
        dimensions(vec2(Some(&size))?)?
    };
    let size = w * h * 4;
    result(
        lua,
        Object::new(ctx, "EditableImage", size, || {
            Payload::Image(Pixels {
                w,
                h,
                data: vec![0; size],
            })
        }),
    )
}
pub(in crate::rust_host) fn preload_image(lua: &Lua, ctx: &WorldRef, uri: &str) -> bool {
    matches!(host_pixels(lua, ctx, uri), Ok(Some(_)))
}

fn host_pixels(lua: &Lua, ctx: &WorldRef, uri: &str) -> Result<Option<Object>> {
    use base64::{engine::general_purpose::STANDARD, Engine as _};
    let Value::Table(row) = crate::rust_host::engine_methods::image_content(lua, ctx, uri)? else {
        return Err(err("Image unavailable"));
    };
    let [w, h] = dimensions([row.raw_get("Width")?, row.raw_get("Height")?])?;
    let size = w * h * 4;
    let Value::String(encoded) = row.raw_get("RgbaBase64")? else {
        return Err(err("Missing RGBA image data"));
    };
    if encoded.as_bytes().len() != size.div_ceil(3) * 4 {
        return Err(err("Image byte count does not match its dimensions"));
    }
    let mut invalid = false;
    let image = Object::new(ctx, "EditableImage", size, || {
        let mut data = vec![0; size];
        invalid = STANDARD.decode_slice(encoded.as_bytes(), &mut data) != Ok(size);
        Payload::Image(Pixels { w, h, data })
    });
    if invalid {
        return Err(err("Invalid RGBA image data"));
    }
    Ok(image)
}

// URI records decode into fresh storage. Local objects and captures are
// shared for reads, but need a copy before exposing a writable image.
enum Source {
    Shared(Image),
    Decoded(Option<Object>),
}

fn source(lua: &Lua, ctx: &WorldRef, value: Option<&Value>) -> Result<Source> {
    if let Some(uri) = misc_values::content_uri(lua, value)? {
        let uri = uri.to_str()?;
        if uri.starts_with("rbxtemp://capture/") {
            return Ok(Source::Shared(Image(viewport::resolve(lua, &uri)?)));
        }
        return Ok(Source::Decoded(host_pixels(lua, ctx, &uri)?));
    }
    Ok(Source::Shared(Image(misc_values::local_asset(value, ctx)?)))
}

pub(super) fn copy(lua: &Lua, ctx: &WorldRef, _: &str, args: MultiValue) -> Result<MultiValue> {
    options(args.get(1))?;
    let im = match source(lua, ctx, args.front())? {
        Source::Decoded(input) => return result(lua, input),
        Source::Shared(im) => im,
    };
    let copied = im.read(|pixels| {
        Ok(Object::new(ctx, "EditableImage", pixels.data.len(), || {
            Payload::Image(pixels.clone())
        }))
    })?;
    result(lua, copied)
}
impl Image {
    fn read<R>(&self, f: impl FnOnce(&Pixels) -> Result<R>) -> Result<R> {
        let data = self
            .0
            .core()
            .payload
            .try_borrow()
            .map_err(|_| err("Image is busy"))?;
        let Some(Payload::Image(pixels)) = data.as_ref() else {
            return Err(err("Expected a live EditableImage"));
        };
        f(pixels)
    }
    fn write(&self, f: impl FnOnce(&mut Pixels) -> Result<()>) -> Result<()> {
        let mut data = self
            .0
            .core()
            .payload
            .try_borrow_mut()
            .map_err(|_| err("Image is busy"))?;
        let Some(Payload::Image(pixels)) = data.as_mut() else {
            return Err(err("Expected a live EditableImage"));
        };
        f(pixels)?;
        self.0.core().invalidate();
        Ok(())
    }
}
struct Region {
    x: usize,
    y: usize,
    w: usize,
    h: usize,
}
impl Region {
    fn bytes(&self) -> usize {
        self.w * self.h * 4
    }
    fn runs(&self, stride: usize) -> impl Iterator<Item = std::ops::Range<usize>> + '_ {
        let count = if self.w == stride { 1 } else { self.h };
        let width = self.bytes() / count;
        (0..count).map(move |j| {
            let start = ((self.y + j) * stride + self.x) * 4;
            start..start + width
        })
    }
}
impl Pixels {
    fn region(&self, a: &MultiValue) -> Result<Region> {
        let [x, y] = vec2(a.front())?;
        let [w, h] = dimensions(vec2(a.get(1))?)?;
        if x < 0.
            || y < 0.
            || x.fract() != 0.
            || y.fract() != 0.
            || x + w as f64 > self.w as f64
            || y + h as f64 > self.h as f64
        {
            return Err(err("Pixel region is outside the EditableImage"));
        }
        Ok(Region {
            x: x as usize,
            y: y as usize,
            w,
            h,
        })
    }
}
impl UserData for Image {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        Self::fields(fields);
        fields.add_field_method_get("Size", |lua, im| {
            im.read(|p| super::super::numeric::push_vector2(lua, p.w as f64, p.h as f64))
        });
    }
    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        Self::methods(m);
        projection::install(m);
        m.add_method("ReadPixelsBuffer", |lua, im, a: MultiValue| {
            let region = im.read(|p| p.region(&a))?;
            let buf = lua.create_buffer_with_capacity(region.bytes())?;
            im.read(|p| {
                let mut offset = 0;
                for range in region.runs(p.w) {
                    let bytes = &p.data[range];
                    buf.write_bytes(offset, bytes);
                    offset += bytes.len();
                }
                Ok(buf)
            })
        });
        m.add_method("WritePixelsBuffer", |_, im, a: MultiValue| {
            let Some(Value::Buffer(buffer)) = a.get(2) else {
                return Err(err("Buffer expected"));
            };
            im.write(|p| {
                let region = p.region(&a)?;
                if buffer.len() != region.bytes() {
                    return Err(err("Buffer length must equal width * height * 4"));
                }
                let mut cursor = buffer.clone().cursor();
                for range in region.runs(p.w) {
                    cursor
                        .read_exact(&mut p.data[range])
                        .map_err(|_| err("Invalid pixel buffer"))?;
                }
                Ok(())
            })
        });
        m.add_method("DrawCircle", |lua, im, a: MultiValue| {
            let center = vec2(a.front())?;
            let radius = number(a.get(1))?.trunc();
            if !(0.0..=i32::MAX as f64).contains(&radius) {
                return Err(err("Invalid circle radius"));
            }
            let paint = Paint::new(lua, &a, true)?;
            let aa = optional_enum(lua, "AntiAliasing", a.get(5), 1)? == 1;
            im.write(|p| {
                p.circle(center, radius, paint, aa);
                Ok(())
            })
        });
        m.add_method("DrawLine", |lua, im, a: MultiValue| {
            let start = vec2(a.front())?;
            let end = vec2(a.get(1))?;
            let paint = Paint::new(lua, &a, true)?;
            let aa = optional_enum(lua, "AntiAliasing", a.get(5), 1)? == 1;
            im.write(|p| {
                p.line(start, end, paint, aa);
                Ok(())
            })
        });
        m.add_method("DrawImage", |lua, im, a: MultiValue| {
            let position = vec2(a.front())?;
            let paint = Paint {
                rgba: [0; 4],
                combine: optional_enum(lua, "ImageCombineType", a.get(2), 5)?,
                alpha: optional_enum(lua, "ImageAlphaType", a.get(3), 1)?,
            };
            im.blit_from(a.get(1), position, paint)
        });
        m.add_method("DrawImageTransformed", |lua, im, a: MultiValue| {
            let pos = vec2(a.front())?;
            let scale = vec2(a.get(1))?;
            let degrees = number(a.get(2))? % 360.;
            let o = options(a.get(4))?;
            let paint = Paint {
                rgba: [0; 4],
                combine: optional_enum(
                    lua,
                    "ImageCombineType",
                    Some(&option(o, "CombineType")?),
                    5,
                )?,
                alpha: optional_enum(
                    lua,
                    "ImageAlphaType",
                    Some(&option(o, "AlphaBlendType")?),
                    1,
                )?,
            };
            let nearest =
                optional_enum(lua, "ResamplerMode", Some(&option(o, "SamplingMode")?), 0)? == 1;
            let pivot = match option(o, "PivotPoint")? {
                Value::Nil => None,
                v => Some(vec2(Some(&v))?),
            };
            if scale == [1., 1.] && degrees == 0. {
                if let Some(pivot) = pivot {
                    let offset = [pos[0] - pivot[0], pos[1] - pivot[1]];
                    if offset.iter().all(|x| x.fract() == 0.) {
                        return im.blit_from(a.get(3), offset, paint);
                    }
                }
            }
            im.with_source(a.get(3), |p, s| {
                p.transform(
                    s,
                    Transform {
                        pos,
                        scale,
                        degrees,
                        pivot,
                        nearest,
                        paint,
                    },
                )
            })
        });
        m.add_method("DrawRectangle", |lua, im, a: MultiValue| {
            let paint = Paint::new(lua, &a, false)?;
            im.write(|p| {
                let rect = p.region(&a)?;
                for range in rect.runs(p.w) {
                    let row = &mut p.data[range];
                    if paint.combine == 2 && paint.alpha == 1 {
                        for pixel in row.chunks_exact_mut(4) {
                            pixel.copy_from_slice(&paint.rgba)
                        }
                    } else {
                        for pixel in row.chunks_exact_mut(4) {
                            paint.draw(pixel, 1.)
                        }
                    }
                }
                Ok(())
            })
        });
    }
}
#[derive(Clone, Copy)]
struct Paint {
    rgba: [u8; 4],
    combine: i32,
    alpha: i32,
}
fn byte(v: f32) -> u8 {
    (v * 255. + 0.5) as u8
}
fn overlay(a: f32, b: f32) -> f32 {
    if a < 0.5 {
        2. * a * b
    } else {
        1. - 2. * (1. - a) * (1. - b)
    }
}
impl Paint {
    fn new(lua: &Lua, a: &MultiValue, has_aa: bool) -> Result<Self> {
        let [r, g, b] = color(a.get(2))?;
        let t = match a.get(3) {
            None | Some(Value::Nil) => 0.,
            v => number(v)? as f32,
        };
        Ok(Self {
            rgba: [byte(r), byte(g), byte(b), byte(1. - t)],
            combine: optional_enum(lua, "ImageCombineType", a.get(4), 2)?,
            alpha: optional_enum(lua, "ImageAlphaType", a.get(if has_aa { 6 } else { 5 }), 1)?,
        })
    }
    fn draw(self, p: &mut [u8], coverage: f32) {
        if coverage <= 0. {
            return;
        }
        if self.combine == 2 && self.alpha == 1 && coverage >= 1. {
            p.copy_from_slice(&self.rgba);
            return;
        }
        let src = self.rgba.map(|v| v as f32 / 255.);
        let dest = [p[0], p[1], p[2], p[3]].map(|v| v as f32 / 255.);
        let a = src[3];
        let alpha = a + dest[3] * (1. - a);
        let mut out = [0.; 4];
        for i in 0..4 {
            let d = dest[i];
            let s = src[i];
            out[i] = match self.combine {
                1 if i == 3 => alpha,
                1 if alpha > 0. => (s * a + d * dest[3] * (1. - a)) / alpha,
                1 => 0.,
                2 => s,
                3 => d + if i == 3 { s } else { s * a },
                4 => s * d,
                5 | 6 if i == 3 => alpha,
                5 | 6 => d + (s - d) * a,
                7 => d - if i == 3 { s } else { s * a },
                mode => {
                    let mixed = match mode {
                        8 => d.min(s),
                        9 => d.max(s),
                        10 => 1. - (1. - d) * (1. - s),
                        11 => overlay(d, s),
                        12 if s < 0.5 => d - (1. - 2. * s) * d * (1. - d),
                        12 => {
                            let curve = if d <= 0.25 {
                                ((16. * d - 12.) * d + 4.) * d
                            } else {
                                d.sqrt()
                            };
                            d + (2. * s - 1.) * (curve - d)
                        }
                        13 => overlay(s, d),
                        14 => (s - d).abs(),
                        _ => d,
                    };
                    if i == 3 {
                        mixed
                    } else {
                        d + (mixed - d) * a
                    }
                }
            }
        }
        if self.combine == 6 {
            let n = [out[0], out[1], out[2]].map(|v| v * 2. - 1.);
            let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
            if len > 0. {
                for i in 0..3 {
                    out[i] = (n[i] / len + 1.) * 0.5
                }
            }
        }
        for i in 0..4 {
            if (i == 3 && self.alpha == 2) || (i != 3 && self.alpha == 3) {
                continue;
            }
            p[i] = byte(dest[i] + (out[i].clamp(0., 1.) - dest[i]) * coverage)
        }
    }
}

struct Transform {
    pos: [f64; 2],
    scale: [f64; 2],
    degrees: f64,
    pivot: Option<[f64; 2]>,
    nearest: bool,
    paint: Paint,
}
impl Image {
    fn blit_from(&self, v: Option<&Value>, pos: [f64; 2], paint: Paint) -> Result<()> {
        if let Some(Value::UserData(ud)) = v {
            let src = ud
                .borrow::<Image>()
                .map_err(|_| err("EditableImage expected"))?;
            if src.0 == self.0 {
                return self.write(|p| {
                    p.blit_self(pos, paint);
                    Ok(())
                });
            }
        }
        self.with_source(v, |p, source| p.blit(pos, source, paint))
    }
    fn with_source(
        &self,
        v: Option<&Value>,
        draw: impl FnOnce(&mut Pixels, &Pixels),
    ) -> Result<()> {
        let Some(Value::UserData(ud)) = v else {
            return Err(err("EditableImage expected"));
        };
        let src = ud
            .borrow::<Image>()
            .map_err(|_| err("EditableImage expected"))?;
        if src.0 == self.0 {
            // Overlapping reads must see the old image, not partially blended rows.
            self.write(|p| {
                let original = p.clone();
                draw(p, &original);
                Ok(())
            })
        } else {
            src.read(|source| {
                self.write(|p| {
                    draw(p, source);
                    Ok(())
                })
            })
        }
    }
}
impl Pixels {
    fn pixel(&mut self, x: usize, y: usize) -> &mut [u8] {
        let at = (x + self.w * y) * 4;
        &mut self.data[at..at + 4]
    }
    fn circle(&mut self, [cx, cy]: [f64; 2], r: f64, paint: Paint, aa: bool) {
        let edge = if aa { r + 0.5 } else { r };
        let inner = (r - 0.5).max(0.).powi(2);
        let hi = |v: f64, limit| ((v.floor() as usize).saturating_add(1)).min(limit);
        for y in (cy - edge).ceil() as usize..hi(cy + edge, self.h) {
            let dy = (y as f64 - cy).powi(2);
            if dy > edge * edge {
                continue;
            }
            let dx = (edge * edge - dy).sqrt();
            for x in (cx - dx).ceil() as usize..hi(cx + dx, self.w) {
                let d2 = dy + (x as f64 - cx).powi(2);
                if d2 > edge * edge {
                    continue;
                }
                let coverage = if aa && d2 > inner {
                    (edge - d2.sqrt()) as f32
                } else {
                    1.
                };
                paint.draw(self.pixel(x, y), coverage)
            }
        }
    }
    fn line(&mut self, mut a: [f64; 2], mut b: [f64; 2], paint: Paint, aa: bool) {
        // Walk just the visible span on the major axis, even for enormous
        // off-canvas lines. At most two pixels per column (or row).
        let steep = (b[1] - a[1]).abs() > (b[0] - a[0]).abs();
        if steep {
            a.swap(0, 1);
            b.swap(0, 1)
        }
        if a[0] > b[0] {
            std::mem::swap(&mut a, &mut b)
        }
        let (width, height) = if steep {
            (self.h, self.w)
        } else {
            (self.w, self.h)
        };
        let slope = if a[0] == b[0] {
            0.
        } else {
            (b[1] - a[1]) / (b[0] - a[0])
        };
        let left = a[0].round().max(0.) as i64;
        let right = b[0].round().min(width as f64 - 1.) as i64;
        for i in left..=right {
            let y = a[1] + (i as f64 - a[0]) * slope;
            let mut hit = |j: f64, coverage: f32| {
                if j >= 0. && j < height as f64 && coverage > 0. {
                    let (x, y) = if steep {
                        (j as usize, i as usize)
                    } else {
                        (i as usize, j as usize)
                    };
                    paint.draw(self.pixel(x, y), coverage)
                }
            };
            if aa {
                let base = y.floor();
                let frac = (y - base) as f32;
                hit(base, 1. - frac);
                hit(base + 1., frac)
            } else {
                hit(y.round(), 1.)
            }
        }
    }
    /// DrawImage translated onto itself. Visit rows and pixels in memmove
    /// order so overlapping regions never need a full second pixel buffer.
    fn blit_self(&mut self, pos: [f64; 2], mut paint: Paint) {
        let [x, y] = pos.map(f64::round);
        if x.abs() >= self.w as f64 || y.abs() >= self.h as f64 {
            return;
        }
        let (sx, sy) = ((-x) as usize, (-y) as usize);
        let (dx, dy) = (x as usize, y as usize);
        let width = self.w - sx - dx;
        let height = self.h - sy - dy;
        let overwrite = paint.combine == 2 && paint.alpha == 1;
        if overwrite && x == 0. {
            if y != 0. {
                self.data
                    .copy_within(sy * self.w * 4..(sy + height) * self.w * 4, dy * self.w * 4);
            }
            return;
        }
        for j in 0..height {
            let row = if dy > 0 { height - 1 - j } else { j };
            let from = (sx + (sy + row) * self.w) * 4;
            let to = (dx + (dy + row) * self.w) * 4;
            if overwrite {
                self.data.copy_within(from..from + width * 4, to);
            } else {
                for i in 0..width {
                    let col = if dx > 0 { width - 1 - i } else { i };
                    let source = from + col * 4;
                    let dest = to + col * 4;
                    paint.rgba.copy_from_slice(&self.data[source..source + 4]);
                    paint.draw(&mut self.data[dest..dest + 4], 1.);
                }
            }
        }
    }
    fn blit(&mut self, pos: [f64; 2], src: &Pixels, mut paint: Paint) {
        let [x, y] = pos.map(f64::round);
        if x >= self.w as f64 || y >= self.h as f64 || x <= -(src.w as f64) || y <= -(src.h as f64)
        {
            return;
        }
        let (sx, sy) = ((-x) as usize, (-y) as usize);
        let (dx, dy) = (x as usize, y as usize);
        let w = (self.w - dx).min(src.w - sx);
        let h = (self.h - dy).min(src.h - sy);
        for row in 0..h {
            let from = (sx + src.w * (sy + row)) * 4;
            let to = (dx + self.w * (dy + row)) * 4;
            let input = &src.data[from..from + w * 4];
            let output = &mut self.data[to..to + w * 4];
            if paint.combine == 2 && paint.alpha == 1 {
                output.copy_from_slice(input)
            } else {
                for (dst, s) in output.chunks_exact_mut(4).zip(input.chunks_exact(4)) {
                    paint.rgba.copy_from_slice(s);
                    paint.draw(dst, 1.)
                }
            }
        }
    }
    fn sample(&self, x: f64, y: f64, nearest: bool) -> [u8; 4] {
        let ix = |i: usize, j: usize| (i + j * self.w) * 4;
        if nearest {
            let off = ix(x as usize, y as usize);
            return self.data[off..off + 4].try_into().unwrap();
        }
        let (u, v) = ((x - 0.5).max(0.), (y - 0.5).max(0.));
        let (x0, y0) = (u as usize, v as usize);
        let (x1, y1) = ((x0 + 1).min(self.w - 1), (y0 + 1).min(self.h - 1));
        let tx = (u - x0 as f64) as f32;
        let ty = (v - y0 as f64) as f32;
        std::array::from_fn(|k| {
            let row = |j| {
                self.data[ix(x0, j) + k] as f32 * (1. - tx) + self.data[ix(x1, j) + k] as f32 * tx
            };
            (row(y0) * (1. - ty) + row(y1) * ty + 0.5) as u8
        })
    }
    fn transform(&mut self, s: &Pixels, t: Transform) {
        let [sx, sy] = t.scale;
        if sx == 0. || sy == 0. {
            return;
        }
        let [x, y] = t.pos;
        let [px, py] = t.pivot.unwrap_or([s.w as f64 / 2., s.h as f64 / 2.]);
        let mut paint = t.paint;
        if sx == 1.
            && sy == 1.
            && t.degrees == 0.
            && (x - px).fract() == 0.
            && (y - py).fract() == 0.
        {
            return self.blit([x - px, y - py], s, paint);
        }
        let (sin, cos) = t.degrees.to_radians().sin_cos();
        let mut left = self.w as f64;
        let mut right = 0f64;
        let mut top = self.h as f64;
        let mut bottom = 0f64;
        for u in [-px, s.w as f64 - px] {
            for v in [-py, s.h as f64 - py] {
                let (a, b) = (
                    x + cos * sx * u - sin * sy * v,
                    y + sin * sx * u + cos * sy * v,
                );
                left = left.min(a);
                right = right.max(a);
                top = top.min(b);
                bottom = bottom.max(b)
            }
        }
        for j in top.floor() as usize..(bottom.ceil() as usize).min(self.h) {
            let dy = j as f64 + 0.5 - y;
            for i in left.floor() as usize..(right.ceil() as usize).min(self.w) {
                let dx = i as f64 + 0.5 - x;
                let u = px + (cos * dx + sin * dy) / sx;
                let v = py + (-sin * dx + cos * dy) / sy;
                if u >= 0. && v >= 0. && u < s.w as f64 && v < s.h as f64 {
                    paint.rgba = s.sample(u, v, t.nearest);
                    paint.draw(self.pixel(i, j), 1.)
                }
            }
        }
    }
}

impl Pixels {
    pub(super) fn from_video(w: usize, h: usize, hex: &str) -> Option<Self> {
        let size = w.checked_mul(h)?.checked_mul(4)?;
        if size == 0 || size > 16 * 1024 * 1024 || hex.len() != size * 2 {
            return None;
        }
        let data = crate::rust_host::values::decode_hex(hex, size).ok()?;
        Some(Self { w, h, data })
    }

    /// No external encoder or asset fetch. The preview transport is capped,
    /// so downsample only the preview when a noisy image won't fit the frame.
    pub(super) fn preview(&self, max: usize) -> Option<String> {
        use base64::{engine::general_purpose::STANDARD, Engine as _};
        use flate2::{write::ZlibEncoder, Compression};
        use std::io::Write;
        fn chunk(out: &mut Vec<u8>, tag: &[u8; 4], body: &[u8]) {
            out.extend_from_slice(&(body.len() as u32).to_be_bytes());
            let begin = out.len();
            out.extend_from_slice(tag);
            out.extend_from_slice(body);
            let crc = crc32fast::hash(&out[begin..]);
            out.extend_from_slice(&crc.to_be_bytes());
        }
        for step in [1, 2, 4, 8] {
            let w = self.w.div_ceil(step);
            let h = self.h.div_ceil(step);
            let mut z = ZlibEncoder::new(Vec::new(), Compression::fast());
            let mut raw = Vec::with_capacity(w * 4 + 1);
            for y in (0..self.h).step_by(step) {
                raw.clear();
                raw.push(0); // no PNG scanline filter
                let row = &self.data[y * self.w * 4..(y + 1) * self.w * 4];
                if step == 1 {
                    raw.extend_from_slice(row)
                } else {
                    for x in (0..self.w).step_by(step) {
                        raw.extend_from_slice(&row[x * 4..x * 4 + 4])
                    }
                }
                z.write_all(&raw).ok()?;
                if z.get_ref().len() > max * 3 / 4 {
                    break;
                }
            }
            let compressed = z.finish().ok()?;
            if (compressed.len() + 57).div_ceil(3) * 4 > max {
                continue;
            }
            let mut png = Vec::with_capacity(compressed.len() + 57);
            png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
            let mut header = [0u8; 13];
            header[..4].copy_from_slice(&(w as u32).to_be_bytes());
            header[4..8].copy_from_slice(&(h as u32).to_be_bytes());
            header[8] = 8;
            header[9] = 6;
            chunk(&mut png, b"IHDR", &header);
            chunk(&mut png, b"IDAT", &compressed);
            chunk(&mut png, b"IEND", &[]);
            return Some(STANDARD.encode(png));
        }
        None
    }
}

#[test]
fn overlapping_self_blits_match_a_frozen_source_for_all_combine_and_alpha_modes() {
    let source = Pixels {
        w: 7,
        h: 5,
        data: (0..7 * 5 * 4).map(|i| (i * 43 + 19) as u8).collect(),
    };
    for combine in 1..=14 {
        for alpha in 1..=3 {
            let paint = Paint {
                rgba: [0; 4],
                combine,
                alpha,
            };
            for y in [-6, -3, 0, 1, 3, 5] {
                for x in [-7, -4, -1, 0, 2, 5, 7] {
                    let mut direct = source.clone();
                    let mut expected = source.clone();
                    let pos = [x as f64, y as f64];
                    let ptr = direct.data.as_ptr();
                    direct.blit_self(pos, paint);
                    expected.blit(pos, &source, paint);
                    assert_eq!(direct.data.as_ptr(), ptr);
                    assert_eq!(
                        direct.data, expected.data,
                        "{pos:?} combine={combine} alpha={alpha}"
                    );
                }
            }
        }
    }
}
