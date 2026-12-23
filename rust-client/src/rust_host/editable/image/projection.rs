//! Orthographic UV-space painting and inverse texture sampling. Both paths
//! rasterize into a temporary visibility buffer before writing: invalid inputs
//! and oversized workloads never leave a half-updated texture.
use super::super::mesh::{
    point,
    query::{cross, dot, sub, unit},
    V,
};
use super::*;
const MAX_SAMPLES: usize = 8 * 1024 * 1024;
type Pair = [f64; 2];
struct Projection {
    origin: V,
    axis: V,
    right: V,
    up: V,
    size: V,
    fade: f64,
    intensity: f32,
    paint: Paint,
}
fn number_or(t: &Table, name: &str, default: f64) -> Result<f64> {
    match t.raw_get(name)? {
        Value::Nil => Ok(default),
        v => number(Some(&v)),
    }
}
impl Projection {
    fn new(lua: &Lua, t: &Table, brush: &Table, sample: bool) -> Result<Self> {
        let v = |name: &str| -> Result<V> { Ok(point(Some(&t.raw_get(name)?))?.map(f64::from)) };
        // The example projector points from the hit toward the camera.
        let axis = unit(v("Direction")?);
        let right = unit(cross(v("Up")?, axis));
        let up = cross(axis, right);
        let size = v("Size")?;
        let origin = v("Position")?;
        if dot(right, right) < 0.5 || size.iter().any(|x| *x <= 0.) {
            return Err(err("Invalid projector basis or size"));
        }
        let fade = number_or(brush, "FadeAngle", if sample { 180. } else { 90. })?;
        let intensity = if sample {
            1.
        } else {
            number_or(brush, "BlendIntensity", 1.)?
        };
        if !(0.0..=1.).contains(&intensity) || !(0.0..=180.).contains(&fade) {
            return Err(err("Invalid brush intensity or fade angle"));
        }
        let paint = Paint {
            rgba: [0; 4],
            combine: optional_enum(
                lua,
                "ImageCombineType",
                Some(&brush.raw_get("ColorBlendType")?),
                5,
            )?,
            alpha: optional_enum(
                lua,
                "ImageAlphaType",
                Some(&brush.raw_get("AlphaBlendType")?),
                1,
            )?,
        };
        Ok(Self {
            origin,
            axis,
            right,
            up,
            size,
            fade,
            intensity: intensity as f32,
            paint,
        })
    }
    fn project(&self, p: V) -> V {
        let v = sub(p, self.origin);
        [
            0.5 + dot(v, self.right) / self.size[0],
            0.5 - dot(v, self.up) / self.size[1],
            dot(v, self.axis) / self.size[2],
        ]
    }
}
#[derive(Clone, Copy)]
struct Texel {
    uv: [f32; 2],
    weight: f32,
    z: f32,
}
// Allocate a depth/UV tile only when a sample actually lands in it.
// A small projected decal on a 1024² texture used to clear and revisit
// 16 MiB of scratch space even if just a few destination pixels changed.
const TILE: usize = 16;
struct Visibility {
    columns: usize,
    tiles: Vec<Option<Box<[Texel; TILE * TILE]>>>,
}
impl Visibility {
    fn new(w: usize, h: usize) -> Self {
        let columns = w.div_ceil(TILE);
        let mut tiles = Vec::new();
        tiles.resize_with(columns * h.div_ceil(TILE), || None);
        Self { columns, tiles }
    }
    fn record(&mut self, x: usize, y: usize, sample: Texel) {
        let tile = self.tiles[(y / TILE) * self.columns + x / TILE].get_or_insert_with(|| {
            Box::new(
                [Texel {
                    uv: [0.; 2],
                    weight: 0.,
                    z: f32::NEG_INFINITY,
                }; TILE * TILE],
            )
        });
        let pixel = &mut tile[(y % TILE) * TILE + x % TILE];
        if sample.z > pixel.z {
            *pixel = sample;
        }
    }
    fn paint(&self, target: &mut Pixels, src: &Pixels, mut paint: Paint) {
        for (n, tile) in self.tiles.iter().enumerate() {
            let Some(tile) = tile else { continue };
            let left = (n % self.columns) * TILE;
            let top = (n / self.columns) * TILE;
            for (i, t) in tile.iter().enumerate() {
                if t.weight <= 0. {
                    continue;
                }
                let x = t.uv[0] as f64 * src.w as f64;
                let y = t.uv[1] as f64 * src.h as f64;
                paint.rgba =
                    src.sample(x.min(src.w as f64 - 0.5), y.min(src.h as f64 - 0.5), false);
                paint.draw(target.pixel(left + i % TILE, top + i / TILE), t.weight);
            }
        }
    }
}
fn sub2(a: Pair, b: Pair) -> Pair {
    [a[0] - b[0], a[1] - b[1]]
}
fn det(a: Pair, b: Pair) -> f64 {
    a[0] * b[1] - a[1] * b[0]
}
fn interpolate(c: V, v: V) -> f64 {
    dot(c, v)
}
fn project(dst: &Image, lua: &Lua, args: MultiValue, sample: bool) -> Result<()> {
    let Some(Value::UserData(u)) = args.front() else {
        return Err(err("Expected an EditableMesh"));
    };
    let i = usize::from(sample);
    let params = options(args.get(1 + i))?.ok_or_else(|| err("Projection parameters expected"))?;
    let brush = options(args.get(2 + i))?.ok_or_else(|| err("Brush parameters expected"))?;
    let projection = Projection::new(lua, params, brush, sample)?;
    let decal = if sample {
        args.get(1).cloned().unwrap_or(Value::Nil)
    } else {
        brush.raw_get("Decal")?
    };
    let (w, h) = dst.read(|p| Ok((p.w, p.h)))?;
    let mut work = 0;
    let mut texels = Visibility::new(w, h);
    let mut raster = |points: [V; 3], uv: [Pair; 3]| {
        let [a, b, c] = points;
        let normal = unit(cross(sub(b, a), sub(c, a)));
        let facing = dot(normal, projection.axis);
        if facing <= 0. {
            return Ok(());
        }
        let angle = facing.clamp(0., 1.).acos().to_degrees();
        let fade = if angle <= projection.fade {
            1.
        } else {
            ((90. - angle) / (90. - projection.fade)) as f32
        };
        let weight = fade * projection.intensity;
        if weight <= 0. {
            return Ok(());
        }
        let pos = points.map(|p| projection.project(p));
        if pos.iter().all(|p| p[2] > 0.5) || pos.iter().all(|p| p[2] < -0.5) {
            return Ok(());
        }
        let screen = pos.map(|p| [p[0], p[1]]);
        // Skip triangles outside the projector entirely, even if their UV
        // rectangle spans the whole texture.
        if (0..2).any(|i| screen.iter().all(|p| p[i] < 0.) || screen.iter().all(|p| p[i] > 1.)) {
            return Ok(());
        }
        let (out, src) = if sample { (screen, uv) } else { (uv, screen) };
        let [a, b, c] = out.map(|p| [p[0] * w as f64, p[1] * h as f64]);
        let ab = sub2(b, a);
        let ac = sub2(c, a);
        let area = det(ab, ac);
        if area.abs() < 1e-12 {
            return Ok(());
        }
        let left = a[0].min(b[0]).min(c[0]).floor() as usize;
        let top = a[1].min(b[1]).min(c[1]).floor() as usize;
        let right = (a[0].max(b[0]).max(c[0]).ceil() as usize).min(w);
        let bottom = (a[1].max(b[1]).max(c[1]).ceil() as usize).min(h);
        if left >= right || top >= bottom {
            return Ok(());
        }
        work += (right - left) * (bottom - top);
        if work > MAX_SAMPLES {
            return Err(err("Projection pixel budget exceeded"));
        }
        for y in top..bottom {
            for x in left..right {
                let d = sub2([x as f64 + 0.5, y as f64 + 0.5], a);
                let u = det(d, ac) / area;
                let v = det(ab, d) / area;
                if u < -1e-10 || v < -1e-10 || u + v > 1. + 1e-10 {
                    continue;
                }
                let bary = [1. - u - v, u, v];
                let z = interpolate(bary, pos.map(|p| p[2])) as f32;
                if z.abs() > 0.5 {
                    continue;
                }
                let uv = [0, 1].map(|j| interpolate(bary, src.map(|p| p[j])) as f32);
                if !uv.iter().all(|n| (0.0..=1.).contains(n)) {
                    continue;
                }
                texels.record(x, y, Texel { uv, z, weight });
            }
        }
        Ok(())
    };
    if let Ok(mesh) = u.borrow::<Mesh>() {
        mesh.each_triangle(raster)?;
    } else {
        let plan = super::super::mesh::wrap::prepared(lua, &args[0])?;
        for tri in plan.iter() {
            raster(tri.points, tri.cage)?;
        }
    }
    dst.with_source(Some(&decal), |target, src| {
        texels.paint(target, src, projection.paint)
    })
}
pub(super) fn install<M: UserDataMethods<Image>>(m: &mut M) {
    m.add_method("DrawImageProjected", |lua, dst, args: MultiValue| {
        project(dst, lua, args, false)
    });
    m.add_method("SampleImageProjected", |lua, dst, args: MultiValue| {
        project(dst, lua, args, true)
    });
}

#[test]
fn one_pixel_stroke_allocates_only_the_touched_tile() {
    let mut visible = Visibility::new(1024, 1024);
    assert_eq!(visible.tiles.len(), 4096);
    let sample = Texel {
        weight: 1.,
        uv: [0., 0.],
        z: 0.,
    };
    visible.record(1001, 1023, sample);
    visible.record(
        1001,
        1023,
        Texel {
            weight: 0.2,
            z: -0.1,
            ..sample
        },
    );
    visible.record(1002, 1023, sample);
    assert_eq!(visible.tiles.iter().flatten().count(), 1);
    let bytes = visible.tiles.capacity() * std::mem::size_of::<Option<Box<[Texel; TILE * TILE]>>>()
        + std::mem::size_of::<[Texel; TILE * TILE]>();
    assert!(bytes <= 36 * 1024);
    let mut target = Pixels {
        w: 1024,
        h: 1024,
        data: vec![0; 1024 * 1024 * 4],
    };
    let src = Pixels {
        w: 1,
        h: 1,
        data: vec![50, 17, 0, 255],
    };
    visible.paint(
        &mut target,
        &src,
        Paint {
            rgba: [0; 4],
            combine: 2,
            alpha: 1,
        },
    );
    assert_eq!(target.pixel(1001, 1023), src.data.as_slice());
    assert_eq!(target.pixel(1002, 1023), src.data.as_slice());
    assert_eq!(target.pixel(1000, 1023), [0; 4]);
}
