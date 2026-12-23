//! Legacy planar surface matching. Snapshot contacts before parenting any
//! joints: parenting can run script callbacks and invalidate the ray cache.
use super::super::joint_graph;
use super::*;
use std::collections::HashSet;

type V = [f64; 3];
const EPS: f64 = 1e-5;
const KEYS: [&str; 6] = [
    "RightSurface",
    "TopSurface",
    "BackSurface",
    "LeftSurface",
    "BottomSurface",
    "FrontSurface",
];

pub(crate) struct Contact {
    pub a: String,
    pub b: String,
    pub class: &'static str,
    pub c0: Json,
    pub c1: Json,
}

fn cross(a: V, b: V) -> V {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

struct Face {
    normal: V,
    center: V,
    tangent: V,
    vertices: Vec<V>,
    radii: Option<[f64; 2]>,
    kind: i64,
}

// Use the same surface key when building a joint and when the motor
// samples its C0 axis. The slope does not change identity with aspect ratio.
pub(in crate::rust_host) fn surface_axis(shape: u8, axis: V) -> usize {
    if axis[1] > 1e-6 {
        if shape == 3 && axis[2] < -1e-6 {
            return 1;
        }
        if shape == 4 {
            if axis[0] < -1e-6 {
                return 3;
            }
            if axis[2] > 1e-6 {
                return 2;
            }
        }
    }
    let i = (0..3)
        .max_by(|&a, &b| axis[a].abs().total_cmp(&axis[b].abs()))
        .unwrap();
    if axis[i] < 0. {
        i + 3
    } else {
        i
    }
}

fn faces(ctx: &WorldRef, w: &world::World, p: &CachedPart) -> Vec<Face> {
    let mesh = if matches!(p.part_class(), PartClass::TriangleMesh) {
        match FixedGeometry::query_mesh(ctx, &p.id, &mut 0) {
            Ok(m) => m,
            Err(_) => return vec![],
        }
    } else {
        None
    };
    let shape = simulation_shape(w, &p.id);
    if shape == 0 {
        return vec![];
    }
    // Use the same orthonormal basis as FixedGeometry. A raw float32
    // normal drifts off the hull support plane across wide rotated parts.
    let rotation = orthonormal_rotation(p.rotation());
    let axes = axes_rot(&rotation);
    let half = p.size.map(|s| s * 0.5);
    let mut result = Vec::new();
    let surface = |key: &str| {
        joint_graph::property_in_world(w, &p.id, key)
            .ok()
            .and_then(|value| value.get("$enum")?.get("value")?.as_i64())
            .unwrap_or(0)
    };
    if mesh.is_none() && shape != 2 {
        crate::rust_host::frame_phases::local_physics::visit_poly_faces(
            shape,
            rotation,
            half,
            |normal, points| {
                let index = surface_axis(shape, mul_t(rotation, normal));
                let center = add3(
                    p.pos,
                    scale3(
                        points.iter().copied().fold([0.; 3], add3),
                        1. / points.len() as f64,
                    ),
                );
                let edge = sub3(points[1], points[0]);
                let tangent = scale3(edge, 1. / length3(edge));
                result.push(Face {
                    normal,
                    center,
                    tangent,
                    vertices: points.iter().map(|&pt| add3(p.pos, pt)).collect(),
                    radii: None,
                    kind: surface(KEYS[index]),
                });
            },
        );
        return result;
    }
    for (face, key) in KEYS.iter().enumerate() {
        let i = face % 3;
        if shape == 2 && i != 0 {
            continue;
        }
        let sign = if face < 3 { 1. } else { -1. };
        let normal = scale3(axes[i], sign);
        let center = add3(p.pos, scale3(normal, half[i]));
        let tangent = axes[(i + 1) % 3];
        let kind = surface(key);
        if let Some(mesh) = &mesh {
            for tri in mesh.face_triangles(None, normal) {
                // Decoded triangle winding can be inconsistent. Only accept
                // coplanar patches and project the axle onto the actual plane.
                let depth = dot3(normal, sub3(tri[0], p.pos));
                if depth < -EPS
                    || tri[1..]
                        .iter()
                        .any(|&v| dot3(normal, sub3(v, tri[0])).abs() > EPS)
                {
                    continue;
                }
                result.push(Face {
                    normal,
                    center: add3(p.pos, scale3(normal, depth)),
                    tangent,
                    vertices: tri.to_vec(),
                    radii: None,
                    kind,
                });
            }
            continue;
        }
        result.push(Face {
            normal,
            center,
            tangent,
            vertices: Vec::new(),
            radii: Some([half[1], half[2]]),
            kind,
        });
    }
    result
}

// Scale one cap into the unit circle. A polygon intersects it if it
// contains the origin or any of its edges passes through the disk.
fn cap_overlap(cap: &Face, radii: [f64; 2], other: &Face) -> bool {
    let [rx, ry] = radii;
    let limit = 1. - EPS / rx.min(ry);
    if limit <= 0. {
        return false;
    }
    let y = cross(cap.normal, cap.tangent);
    let map = |v| [dot3(v, cap.tangent) / rx, dot3(v, y) / ry, 0.];
    if let Some([u, v]) = other.radii {
        let center = map(sub3(other.center, cap.center));
        if dot3(center, center) < limit * limit {
            return true;
        }
        let a = map(scale3(other.tangent, u));
        let b = map(scale3(cross(other.normal, other.tangent), v));
        // Minimize |center + a*s + b*t|^2 subject to s^2+t^2 <= 1.
        // For an exterior point the multiplier increases monotonically
        // as the admissible radius shrinks.
        let (aa, ab, bb) = (dot3(a, a), dot3(a, b), dot3(b, b));
        let (ac, bc) = (-dot3(a, center), -dot3(b, center));
        let det = (a[0] * b[1] - a[1] * b[0]).powi(2);
        let solve = |k: f64| {
            let d = det + k * (aa + bb + k);
            [((bb + k) * ac - ab * bc) / d, ((aa + k) * bc - ab * ac) / d]
        };
        let [s, t] = solve(0.);
        if s * s + t * t <= 1. {
            return true;
        }
        let (mut lo, mut hi) = (0., ac.hypot(bc));
        for _ in 0..52 {
            let mid = (lo + hi) * 0.5;
            let [s, t] = solve(mid);
            if s * s + t * t > 1. {
                lo = mid
            } else {
                hi = mid
            }
        }
        let [s, t] = solve(hi);
        let closest = add3(center, add3(scale3(a, s), scale3(b, t)));
        return dot3(closest, closest) < limit * limit;
    }
    let mut signs = 0;
    let mut prev = map(sub3(*other.vertices.last().unwrap(), cap.center));
    for &vertex in &other.vertices {
        let next = map(sub3(vertex, cap.center));
        let edge = sub3(next, prev);
        let t = (-dot3(prev, edge) / dot3(edge, edge)).clamp(0., 1.);
        let q = add3(prev, scale3(edge, t));
        if dot3(q, q) < limit * limit {
            return true;
        }
        signs |= if prev[0] * next[1] > prev[1] * next[0] {
            1
        } else {
            2
        };
        prev = next;
    }
    signs != 3
}

fn overlaps(a: &Face, b: &Face) -> bool {
    if dot3(a.normal, b.normal) > -1. + 1e-8 || dot3(a.normal, sub3(a.center, b.center)).abs() > EPS
    {
        return false;
    }
    if let Some(r) = a.radii {
        return cap_overlap(a, r, b);
    }
    if let Some(r) = b.radii {
        return cap_overlap(b, r, a);
    }
    for f in [a, b] {
        for (i, &v) in f.vertices.iter().enumerate() {
            let d = cross(f.normal, sub3(f.vertices[(i + 1) % f.vertices.len()], v));
            let interval = |face: &Face| {
                face.vertices
                    .iter()
                    .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), &x| {
                        let t = dot3(d, sub3(x, v));
                        (lo.min(t), hi.max(t))
                    })
            };
            let (l, h) = interval(a);
            let (u, v) = interval(b);
            if h.min(v) - l.max(u) <= EPS * length3(d) {
                return false;
            }
        }
    }
    true
}

fn offset(part: &CachedPart, f: &Face) -> Json {
    let rotation = orthonormal_rotation(part.rotation());
    let local = |v| mul_t(rotation, v);
    let [x, y, z] = [f.tangent, cross(f.normal, f.tangent), f.normal].map(local);
    let r = [x[0], y[0], z[0], x[1], y[1], z[1], x[2], y[2], z[2]];
    json!({"$cframe":{"position":local(sub3(f.center,part.pos)),"rotation":r}})
}

fn pair(a: &CachedPart, b: &CachedPart, left: &Face, right: &Face) -> Option<Contact> {
    let kind = |n| match n {
        1 => Some("Glue"),
        2 => Some("Weld"),
        6 => Some("Rotate"),
        7 => Some("RotateV"),
        8 => Some("RotateP"),
        _ => None,
    };
    let (a, b, f, class) = if let Some(class) = kind(left.kind) {
        (a, b, left, class)
    } else if let Some(class) = kind(right.kind) {
        (b, a, right, class)
    } else if (3..=5).contains(&left.kind)
        && (3..=5).contains(&right.kind)
        && left.kind != right.kind
    {
        (a, b, left, "Snap")
    } else {
        return None;
    };
    overlaps(left, right).then(|| Contact {
        a: a.id.to_string(),
        b: b.id.to_string(),
        class,
        c0: offset(a, f),
        c1: offset(b, f),
    })
}

pub(crate) fn contacts(
    ctx: &WorldRef,
    targets: &HashSet<String>,
    filter: Option<&HashSet<String>>,
    outsiders_only: bool,
) -> Vec<Contact> {
    let w = ctx.borrow();
    let cache = RayCache::navigation_rows(&w);
    // Detailed meshes deliberately have no cached ray box. Keep their
    // temporary bounds local to this query so rays still use exact geometry.
    let mut meshes = Vec::new();
    let expand = |p: &CachedPart| {
        if p.flags & PREP_POSE != 0 || !matches!(p.part_class(), PartClass::TriangleMesh) {
            return None;
        }
        let (class, prep) = RayCache::prepare_bounds(&w, &p.id, true)?;
        if matches!(prep, RayPrep::Fallback) {
            return None;
        }
        Some(CachedPart::prepared(&p.id, class, prep))
    };
    let mut bounds = WorldAabb {
        low: [f64::INFINITY; 3],
        high: [f64::NEG_INFINITY; 3],
    };
    for id in targets {
        let Some(i) = cache.find(id) else { continue };
        let row = &cache.parts[i];
        let detailed = expand(row);
        let p = detailed.as_ref().unwrap_or(row);
        if p.flags & PREP_POSE == 0 {
            continue;
        }
        for k in 0..3 {
            bounds.low[k] = bounds.low[k].min(p.pos[k] - p.ext[k] - EPS);
            bounds.high[k] = bounds.high[k].max(p.pos[k] + p.ext[k] + EPS);
        }
    }
    if bounds.low[0] > bounds.high[0] {
        return Vec::new();
    }
    for row in &cache.parts {
        if filter
            .is_some_and(|f| !f.contains(row.id.as_ref()) && !targets.contains(row.id.as_ref()))
        {
            continue;
        }
        if let Some(part) = expand(row) {
            if bounds.overlaps_center_extents(part.pos, part.ext) {
                meshes.push(part)
            }
        }
    }
    let mut rows: Vec<_> = cache
        .parts
        .iter()
        .chain(meshes.iter())
        .filter(|p| {
            p.flags & PREP_POSE != 0
                && bounds.overlaps_center_extents(p.pos, p.ext)
                && filter
                    .is_none_or(|f| f.contains(p.id.as_ref()) || targets.contains(p.id.as_ref()))
        })
        .collect();
    rows.sort_by(|a, b| (a.pos[0] - a.ext[0]).total_cmp(&(b.pos[0] - b.ext[0])));
    let mut out = Vec::new();
    let prepared: Vec<_> = (0..rows.len())
        .map(|_| std::cell::OnceCell::new())
        .collect();
    for (i, &a) in rows.iter().enumerate() {
        let selected = targets.contains(a.id.as_ref());
        for (j, &b) in rows.iter().enumerate().skip(i + 1) {
            if b.pos[0] - b.ext[0] > a.pos[0] + a.ext[0] + EPS {
                break;
            }
            let other_selected = targets.contains(b.id.as_ref());
            if (!selected && !other_selected) || (outsiders_only && selected && other_selected) {
                continue;
            }
            if (1..3).any(|k| (a.pos[k] - b.pos[k]).abs() > a.ext[k] + b.ext[k] + EPS) {
                continue;
            }
            let fa = prepared[i].get_or_init(|| faces(ctx, &w, a));
            let fb = prepared[j].get_or_init(|| faces(ctx, &w, b));
            if let Some(hit) = fa
                .iter()
                .find_map(|x| fb.iter().find_map(|y| pair(a, b, x, y)))
            {
                out.push(hit)
            }
        }
    }
    out
}
