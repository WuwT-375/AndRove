//! Translating convex polyhedra. Vertex coordinates are relative to the
//! part origin to keep interval and clipping math accurate far from zero.
use super::*;
type V = [f64; 3];
const BOX: &[&[usize]] = &[
    &[0, 1, 2, 3],
    &[4, 5, 6, 7],
    &[0, 1, 5, 4],
    &[1, 2, 6, 5],
    &[2, 3, 7, 6],
    &[3, 0, 4, 7],
];
const WEDGE: &[&[usize]] = &[
    &[0, 1, 2, 3],
    &[0, 1, 6, 7],
    &[1, 2, 6],
    &[2, 3, 7, 6],
    &[3, 0, 7],
];
const CORNER: &[&[usize]] = &[
    &[0, 1, 2, 3],
    &[0, 1, 5],
    &[1, 2, 5],
    &[2, 3, 5],
    &[3, 0, 5],
];

// Pressure queries only need oriented faces, not the edge axes used for SAT.
pub(in crate::rust_host) fn visit_faces(shape: u8, rot: [f64; 9], half: V, mut visit: impl FnMut(V, &[V])) {
    let hull = Hull::faces_only(shape, rot, half);
    for (face, normal) in hull.faces.iter().zip(hull.normals) {
        let mut points = [[0.; 3]; 4];
        for (p, &index) in points.iter_mut().zip(*face) {
            *p = hull.points[index];
        }
        visit(normal, &points[..face.len()]);
    }
}

fn corners([x, y, z]: V) -> [V; 8] {
    [
        [-x, -y, -z], [x, -y, -z], [x, -y, z], [-x, -y, z],
        [-x, y, -z], [x, y, -z], [x, y, z], [-x, y, z],
    ]
}

pub(super) fn wedge_vertices(shape: u8, rot: [f64; 9], half: V) -> impl Iterator<Item = V> {
    let points = corners(half);
    let faces = if shape == 3 { WEDGE } else { CORNER };
    // The first face is the base; the second adds the ridge or apex.
    faces[0].iter().chain(&faces[1][2..]).map(move |&i| mul_mat_vec(&rot, points[i]))
}

struct Hull {
    points: [V; 8],
    faces: &'static [&'static [usize]],
    normals: [V; 6],
    edges: [V; 8],
    count: usize,
}
impl Hull {
    fn new(body: &SimulatedAssembly) -> Self {
        Self::from_frame(body.shape, body.rot, body.collision_half())
    }
    fn faces_only(shape: u8, rot: [f64; 9], [x, y, z]: V) -> Self {
        let r = orthonormalize(rot);
        let points = corners([x, y, z]).map(|p| mul_mat_vec(&r, p));
        let faces = match shape {
            3 => WEDGE,
            4 => CORNER,
            _ => BOX,
        };
        let mut hull = Self {
            points,
            faces,
            normals: [[0.; 3]; 6],
            edges: [[0.; 3]; 8],
            count: 0,
        };
        // The origin is on the ramp itself. Use a point just above the base.
        let interior = mul_mat_vec(&r, [0., -y * 0.5, 0.]);
        for (i, &face) in faces.iter().enumerate() {
            let p = points[face[0]];
            let n = normalize3(cross3(sub3(points[face[1]], p), sub3(points[face[2]], p)));
            hull.normals[i] = scale3(n, dot3(n, sub3(p, interior)).signum());
        }
        hull
    }
    fn from_frame(shape: u8, rot: [f64; 9], half: V) -> Self {
        let mut hull = Self::faces_only(shape, rot, half);
        let points = &hull.points;
        for &face in hull.faces {
            for j in 0..face.len() {
                let edge = normalize3(sub3(points[face[j]], points[face[(j + 1) % face.len()]]));
                if !hull.edges[..hull.count]
                    .iter()
                    .any(|e| dot3(*e, edge).abs() > 1. - 1e-12)
                {
                    hull.edges[hull.count] = edge;
                    hull.count += 1;
                }
            }
        }
        hull
    }
    fn vertices(&self) -> impl Iterator<Item = V> + '_ {
        self.faces[0]
            .iter()
            .chain(self.faces[1].iter())
            .map(|&k| self.points[k])
    }
    fn interval(&self, n: V) -> (f64, f64) {
        self.vertices()
            .map(|p| dot3(p, n))
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), d| {
                (lo.min(d), hi.max(d))
            })
    }
    // The farthest pair on a support line is the complete contact edge.
    // A single support vertex gives a zero-length segment.
    fn support_segment(&self, n: V) -> (V, V) {
        let max = self.interval(n).1;
        let mut points = self.vertices().filter(|&p| dot3(n, p) >= max - 1e-7);
        let p = points.next().unwrap_or(self.points[0]);
        let q = points
            .max_by(|&x, &y| len3(sub3(x, p)).total_cmp(&len3(sub3(y, p))))
            .unwrap_or(p);
        (p, sub3(q, p))
    }
    fn facing(&self, n: V) -> usize {
        let mut k = 0;
        for i in 1..self.faces.len() {
            if dot3(self.normals[i], n) > dot3(self.normals[k], n) {
                k = i;
            }
        }
        k
    }
}

pub(super) fn mesh_edge(
    part: &geometry::PosedPrimitive,
    normal: V,
    triangles: impl Iterator<Item = [V; 3]>,
) -> Option<summaries::Face> {
    let hull = Hull::from_frame(part.shape as u8, part.rotation, scale3(part.size, 0.5));
    let (start, edge) = hull.support_segment(scale3(normal, -1.));
    let length = len3(edge);
    if length <= 1e-8 {
        return None;
    }
    let center = add3(part.position, add3(start, scale3(edge, 0.5)));
    mesh_line(
        center,
        scale3(edge, 1. / length),
        length * 0.5,
        normal,
        triangles,
        |_| {},
    )
}

#[test]
fn corner_wedge_edge_uses_only_supported_lengths() {
    let body = geometry::PosedPrimitive {
        position: [0.; 3],
        size: [10., 2., 2.],
        rotation: IDENTITY_ROT,
        shape: 4,
    };
    // The lower rear edge runs from (-5,-1,1) to (5,-1,1).
    let normal = normalize3([0., 1., -1.]);
    let triangles = [
        [[-5., -1., 1.], [-3., -1., 1.], [-4., 0., 2.]],
        [[2., -1., 1.], [3., -1., 1.], [2., 0., 2.]],
    ];
    let face = mesh_edge(&body, normal, triangles.into_iter()).unwrap();
    assert!((face.length - 3.).abs() < 1e-10);
    assert!(len3(sub3(face.point, [-5.5 / 3., -1., 1.])) < 1e-10);
    // A unique extremal corner must not acquire a fictitious contact line.
    assert!(mesh_edge(&body, normalize3([1., 1., -1.]), triangles.into_iter()).is_none());
}

// Union the supported intervals before taking moments: an edge may run
// exactly along a triangle seam, and gaps must carry no load.
pub(super) fn mesh_line(
    origin: V,
    axis: V,
    half: f64,
    normal: V,
    triangles: impl Iterator<Item = [V; 3]>,
    mut emit: impl FnMut(V),
) -> Option<summaries::Face> {
    let axial = dot3(normal, axis);
    let n = normalize3(sub3(normal, scale3(axis, axial)));
    let side = cross3(n, axis);
    let mut spans = Vec::new();
    for triangle in triangles {
        let local = triangle.map(|p| sub3(p, origin));
        if local
            .iter()
            .any(|&p| dot3(n, p).abs() > 2e-7 + len3(p) * axial.abs())
        {
            continue;
        }
        let mut lo = f64::INFINITY;
        let mut hi = f64::NEG_INFINITY;
        let mut prev = local[2];
        let mut d = dot3(side, prev);
        for p in local {
            let next = dot3(side, p);
            if next.abs() <= 1e-8 {
                let x = dot3(axis, p);
                lo = lo.min(x);
                hi = hi.max(x);
            }
            if d * next < 0. {
                let x = dot3(axis, add3(prev, scale3(sub3(p, prev), d / (d - next))));
                lo = lo.min(x);
                hi = hi.max(x);
            }
            prev = p;
            d = next;
        }
        lo = lo.max(-half);
        hi = hi.min(half);
        if hi > lo {
            spans.push((lo, hi));
        }
    }
    spans.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
    let first = spans.first()?.0;
    let mut end = -half;
    let mut length = 0.;
    let mut moment = 0.;
    for (lo, hi) in spans {
        let start = lo.max(end);
        if hi <= start {
            continue;
        }
        length += hi - start;
        moment += (hi - start) * (hi + start) * 0.5;
        end = hi;
    }
    if length < 1e-8 {
        return None;
    }
    // Balance uses the outermost supports; friction and pressure still
    // use only the actual contact length and its weighted centroid.
    emit(add3(origin,scale3(axis,first)));
    emit(add3(origin,scale3(axis,end)));
    Some(summaries::Face {
        point: add3(origin, scale3(axis, moment / length)),
        normal: n,
        length,
        area: 0.,
    })
}

// Side planes of the incident wedge face, relative to its first vertex.
pub(super) fn mesh_planes(
    part: &geometry::PosedPrimitive,
    normal: V,
    planes: &mut [(V, f64); 4],
) -> Option<(V, V, usize)> {
    let hull = Hull::from_frame(part.shape as u8, part.rotation, scale3(part.size, 0.5));
    let k = hull.facing(scale3(normal, -1.));
    let outward = hull.normals[k];
    if len3(cross3(normal, outward)) > 4e-6 {
        return None;
    }
    let face = hull.faces[k];
    let origin = hull.points[face[0]];
    for i in 0..face.len() {
        let p = hull.points[face[i]];
        let q = hull.points[face[(i + 1) % face.len()]];
        let r = hull.points[face[(i + 2) % face.len()]];
        let mut side = normalize3(cross3(sub3(q, p), outward));
        if dot3(side, sub3(r, p)) > 0. {
            side = scale3(side, -1.);
        }
        planes[i] = (side, dot3(side, sub3(p, origin)));
    }
    Some((
        add3(part.position, origin),
        scale3(outward, -1.),
        face.len(),
    ))
}

// Signed area and first moment of a disc clipped by a convex face.
// Split each edge at the circle. Inside pieces contribute triangles;
// outside pieces contribute sectors. Either winding gives the same centroid.
pub(in crate::rust_host) fn disc_patch(center: V, r: f64, n: V, face: &[V]) -> Option<(V, f64)> {
    disc_integral(center, r, n, face, None).map(|(p,a,_)| (p,a))
}

// With angular velocity supplied, integrate the load about the origin
// as well. The circle center lies along the cylinder axis.
pub(in crate::rust_host) fn disc_integral(
    center: V, r: f64, n: V, face: &[V], omega: Option<V>,
) -> Option<(V, f64, V)> {
    let mut area = 0.;
    let mut moment = [0.; 3];
    let mut load = [0.; 3];
    let mut a = sub3(*face.last()?, center);
    for &vertex in face {
        let b = sub3(vertex, center);
        let edge = sub3(b, a);
        let len2 = dot3(edge, edge);
        if len2 <= 1e-24 {
            a = b;
            continue;
        }
        let t = -dot3(a, edge) / len2;
        let nearest = add3(a, scale3(edge, t));
        let extent = ((r * r - dot3(nearest, nearest)).max(0.) / len2).sqrt();
        let mut p = a;
        for end in [(t - extent).clamp(0., 1.), (t + extent).clamp(0., 1.), 1.] {
            let q = add3(a, scale3(edge, end));
            let sum = add3(p, q);
            let cross = dot3(n, cross3(p, q));
            if dot3(sum, sum) <= 4. * r * r {
                area += cross * 0.5;
                moment = add3(moment, scale3(sum, cross / 6.));
                if let Some(w) = omega {
                    let angular = |v| cross3(v, cross3(w, v));
                    let term = add3(angular(sum), add3(angular(p), angular(q)));
                    load = add3(load, scale3(term, cross / 24.));
                }
            } else {
                let angle = cross.atan2(dot3(p, q));
                area += r * r * angle * 0.5;
                let (u,v) = (normalize3(p), normalize3(q));
                let chord = sub3(v, u);
                moment = add3(moment, scale3(cross3(chord, n), r * r * r / 3.));
                if let Some(w) = omega {
                    // Sector second moment: isotropic part plus endpoint
                    // correction from differentiating the radial dyad.
                    let endpoint = |dir| {
                        let t = cross3(n, dir);
                        add3(scale3(t, dot3(w, dir)), scale3(dir, dot3(w, t)))
                    };
                    let base = scale3(add3(w, scale3(n, dot3(w,n))), angle * 0.5);
                    let edge = scale3(sub3(endpoint(v), endpoint(u)), 0.25);
                    load = add3(load, scale3(add3(base, edge), r.powi(4) / 4.));
                }
            }
            p = q;
        }
        a = b;
    }
    if let Some(w) = omega {
        let shifted = add3(moment, scale3(center, area));
        load = add3(load, add3(cross3(center, cross3(w, shifted)),
                               cross3(moment, cross3(w, center))));
    }
    (area.abs() > 1e-10 * r * r).then(|| (
        add3(center, scale3(moment, 1. / area)), area.abs(), scale3(load, area.signum())))
}

#[test]
fn cap_centroid_handles_corners_and_tangencies() {
    let n = [0., 0., 1.];
    let mut face = [[0., 0., 0.], [3., 0., 0.], [3., 3., 0.], [0., 3., 0.]];
    let offset = 4. / (3. * std::f64::consts::PI);
    for _ in 0..2 {
        let (quarter, area) = disc_patch([0.; 3], 1., n, &face).unwrap();
        assert!((area - std::f64::consts::FRAC_PI_4).abs() < 1e-10);
        assert!(len3(sub3(quarter, [offset, offset, 0.])) < 1e-10);
        let (_, _, load) = disc_integral([0.; 3], 1., n, &face, Some([1., 0., 0.])).unwrap();
        assert!(len3(sub3(load, [area / 4., -0.125, 0.])) < 1e-10);
        assert!(disc_patch([-1., 1., 0.], 1., n, &face).is_none());
        assert!(disc_patch([-0.8, -0.8, 0.], 1., n, &face).is_none());
        let (full, area) = disc_patch([1., 1., 0.], 5., n, &face).unwrap();
        assert!((area - 9.).abs() < 1e-10);
        assert!(len3(sub3(full, [1.5, 1.5, 0.])) < 1e-10);
        face.reverse();
    }
}

// The overlap centroid is inside both convex faces. Cast tangent rays
// from it to find load points bounded by both rims or by the tile edges.
pub(super) fn cap_boundary(
    center: V, radius: f64, face: summaries::Face, tile: &geometry::PosedPrimitive,
    x: V, z: V, mut emit: impl FnMut(V),
) -> Option<()> {
    let n = normalize3(face.normal);
    let circle = |origin: V, r: f64, dir: V| {
        let d = sub3(face.point, origin);
        let planar = sub3(d, scale3(n, dot3(d, n)));
        let along = dot3(planar, dir);
        (along * along + r*r - dot3(planar, planar)).max(0.).sqrt() - along
    };
    let hull = match tile.shape {
        1 | 3 | 4 => Some(Hull::from_frame(tile.shape as u8, tile.rotation, scale3(tile.size, 0.5))),
        2 => None,
        _ => return None,
    };
    let offset = sub3(face.point, tile.position);
    // Preserve perimeter order for separating-axis tests on welded patches.
    for sign in [1., -1.] {
        for axis in [x, normalize3(add3(x,z)), z, normalize3(sub3(z,x))] {
            let dir = scale3(axis, sign);
            let mut limit = circle(center, radius, dir);
            if let Some(hull) = &hull {
                for (i, side) in hull.faces.iter().enumerate() {
                    let normal = hull.normals[i];
                    if dot3(normal, n).abs() > 1. - 1e-12 { continue; }
                    let slope = dot3(normal, dir);
                    if slope > 1e-8 {
                        let gap = dot3(normal, sub3(hull.points[side[0]], offset));
                        limit = limit.min(gap / slope);
                    }
                }
            } else {
                limit = limit.min(circle(tile.position, tile.size[1].min(tile.size[2])*0.5, dir));
            }
            if limit <= 1e-9 { return None; }
            emit(add3(face.point, scale3(dir, limit)));
        }
    }
    Some(())
}

#[test]
fn offset_cap_points_stop_at_the_nearer_rim_or_tile_edge() {
    let face = summaries::Face {
        point: [0.5, 0., 0.], normal: [0., 1., 0.], area: 1., length: 0.,
    };
    for shape in [1, 2] {
        let tile = geometry::PosedPrimitive {
            position: [1., -1., 0.], size: [2.; 3], shape,
            rotation: [0.,-1.,0., 1.,0.,0., 0.,0.,1.],
        };
        let mut count = 0;
        cap_boundary([0., 1., 0.], 1., face, &tile, [1.,0.,0.], [0.,0.,1.], |p| {
            let [x,y,z] = p;
            let first = x*x + z*z;
            let second = if shape == 2 { (x-1.).powi(2) + z*z } else { (x-1.).abs().max(z.abs()) };
            assert_eq!(y, 0.);
            assert!((first.max(second)-1.).abs() < 1e-10 && first <= 1.+1e-10 && second <= 1.+1e-10);
            count += 1;
        }).unwrap();
        assert_eq!(count, 8);
    }
}

pub(super) fn drum_face(
    pos: V,
    axis: V,
    half: f64,
    r: f64,
    other: &geometry::PosedPrimitive,
    dir: V,
    limit: f64,
) -> Option<(f64, summaries::Face, f64)> {
    let hull = Hull::from_frame(other.shape as u8, other.rotation, scale3(other.size, 0.5));
    let delta = sub3(pos, other.position);
    'face: for (i, face) in hull.faces.iter().enumerate() {
        let n = hull.normals[i];
        let closing = -dot3(n, dir);
        if closing <= 1e-8 {
            continue;
        }
        let (support, line, cap) = drum::face_support(axis, half, r, n);
        let gap = dot3(n, sub3(sub3(delta, support), hull.points[face[0]]));
        let d = gap.max(0.) / closing;
        if gap < -0.35 || d > limit + 1e-7 {
            continue;
        }
        let depth = (-gap).max(0.);
        let point = add3(sub3(add3(delta, scale3(dir, d)), support), scale3(n, depth));
        if cap {
            let mut vertices = [[0.; 3]; 4];
            for (v, &k) in vertices.iter_mut().zip(*face) {
                *v = hull.points[k];
            }
            if let Some((p, area)) = disc_patch(point, r, n, &vertices[..face.len()]) {
                return Some((
                    d,
                    summaries::Face {
                        length: 0.,
                        normal: n,
                        point: add3(other.position, p),
                        area,
                    },
                    depth,
                ));
            }
            continue;
        }
        // Clip the cylinder's contact segment against the adjacent planes.
        // Only the supported portion contributes to the lever arm.
        let (mut lo, mut hi) = (-line, line);
        for (j, side) in hull.faces.iter().enumerate() {
            if i == j {
                continue;
            }
            let normal = hull.normals[j];
            let bound = dot3(normal, sub3(hull.points[side[0]], point));
            let slope = dot3(normal, axis);
            if slope > 1e-8 {
                hi = hi.min(bound / slope);
            } else if slope < -1e-8 {
                lo = lo.max(bound / slope);
            } else if bound < -1e-7 {
                continue 'face;
            }
            if lo > hi + 1e-7 {
                continue 'face;
            }
        }
        let point = add3(other.position, add3(point, scale3(axis, (lo + hi) * 0.5)));
        return Some((
            d,
            summaries::Face {
                length: (hi - lo).max(0.),
                normal: n,
                point,
                area: 0.,
            },
            depth,
        ));
    }
    None
}

pub(super) fn pair(a: &SimulatedAssembly, b: &SimulatedAssembly) -> bool {
    matches!((a.shape, b.shape), (3 | 4, 1 | 3 | 4) | (1, 3 | 4))
}

// Each axis gives a window of overlap. At zero time the shallower
// translation to either side also handles containment correctly.
fn solve(
    a: &SimulatedAssembly,
    b: &SimulatedAssembly,
    limit: f64,
) -> Option<(f64, summaries::Face, f64)> {
    sweep(
        &Hull::new(a),
        &Hull::new(b),
        a.pos,
        a.lin_vel,
        sub3(a.pos, b.pos),
        sub3(a.lin_vel, b.lin_vel),
        limit,
    )
}

pub(super) fn members(
    a: &geometry::PosedPrimitive,
    b: &geometry::PosedPrimitive,
    v: V,
    limit: f64,
) -> Option<(f64, summaries::Face, f64)> {
    let hull = |p: &geometry::PosedPrimitive| {
        Hull::from_frame(p.shape as u8, p.rotation, scale3(p.size, 0.5))
    };
    sweep(
        &hull(a),
        &hull(b),
        a.position,
        v,
        sub3(a.position, b.position),
        v,
        limit,
    )
}

pub(super) fn fixed(
    a: &geometry::PosedPrimitive,
    b: &geometry::PosedPrimitive,
    dir: V,
    limit: f64,
) -> Option<(f64, summaries::Face, f64)> {
    let target = Hull::from_frame(b.shape as u8, b.rotation, scale3(b.size, 0.5));
    let (d, mut face, depth) = sweep(
        &Hull::from_frame(a.shape as u8, a.rotation, scale3(a.size, 0.5)),
        &target,
        a.position,
        dir,
        sub3(a.position, b.position),
        dir,
        limit,
    )?;
    if dot3(dir, face.normal) >= -1e-7 {
        return None;
    }
    // Fixed surfaces take none of the overlap correction.
    let depth = depth.max(0.);
    face.point = add3(face.point, scale3(face.normal, depth * 0.5));
    Some((d, face, depth))
}

fn sweep(
    left: &Hull,
    right: &Hull,
    pos: V,
    motion: V,
    delta: V,
    velocity: V,
    limit: f64,
) -> Option<(f64, summaries::Face, f64)> {
    let mut enter = 0.;
    let mut exit = limit;
    let mut depth = f64::INFINITY;
    let mut normal = [0.; 3];
    let axes = left.normals[..left.faces.len()]
        .iter()
        .chain(&right.normals[..right.faces.len()])
        .copied()
        .chain(left.edges[..left.count].iter().flat_map(|&x| {
            right.edges[..right.count].iter().filter_map(move |&y| {
                let axis = cross3(x, y);
                let len = len3(axis);
                (len > 1e-7).then(|| scale3(axis, 1. / len))
            })
        }));
    for n in axes {
        let (al, ah) = left.interval(n);
        let (bl, bh) = right.interval(n);
        let offset = dot3(delta, n);
        let low = bl - ah - offset;
        let high = bh - al - offset;
        let speed = dot3(velocity, n);
        if low > 1e-7 || high < -1e-7 {
            if limit == 0. || speed.abs() < 1e-10 {
                return None;
            }
        }
        if speed.abs() > 1e-10 && limit > 0. {
            let (t0, t1) = (low / speed, high / speed);
            let start = t0.min(t1);
            exit = exit.min(t0.max(t1));
            if start > enter {
                enter = start;
                normal = scale3(n, -speed.signum());
            }
            if enter > exit || exit < 0. {
                return None;
            }
        }
        if enter == 0. && high.min(-low) < depth - 1e-8 {
            depth = high.min(-low);
            normal = if high < -low { n } else { scale3(n, -1.) };
        }
    }
    if enter > 0. {
        depth = 0.;
    }
    let origin = add3(pos, scale3(motion, enter));
    let separation = add3(delta, scale3(velocity, enter));
    let (point, area) = patch(left, right, separation, normal, depth, None);
    Some((
        enter,
        summaries::Face {
            length: 0.,
            normal,
            point: add3(origin, point),
            area,
        },
        depth,
    ))
}

pub(super) fn face_points(
    center: V, n: V, p: &geometry::PosedPrimitive, q: &geometry::PosedPrimitive,
    mut emit: impl FnMut(V),
) -> bool {
    if p.shape == 1 && q.shape == 1 {
        return box_contact::face_points(center, n, p, q, emit);
    }
    if !matches!(p.shape, 1 | 3 | 4) || !matches!(q.shape, 1 | 3 | 4) { return false; }
    let a = Hull::from_frame(p.shape as u8, p.rotation, scale3(p.size, 0.5));
    let b = Hull::from_frame(q.shape as u8, q.rotation, scale3(q.size, 0.5));
    let offset = sub3(p.position, center);
    let mut found = false;
    patch(&a, &b, sub3(p.position, q.position), n, 0., Some(&mut |point| {
        emit(add3(offset, point));
        found = true;
    }));
    found
}

fn patch(a: &Hull, b: &Hull, delta: V, n: V, depth: f64, visit: Option<&mut dyn FnMut(V)>) -> (V, f64) {
    let i = a.facing(scale3(n, -1.));
    let j = b.facing(n);
    if -dot3(a.normals[i], n) < 1. - 1e-9 && dot3(b.normals[j], n) < 1. - 1e-9 {
        let (p, u) = a.support_segment(scale3(n, -1.));
        let (q, v) = b.support_segment(n);
        let q = sub3(q, delta);
        let w = sub3(q, p);
        let (uu, uv, vv) = (dot3(u, u), dot3(u, v), dot3(v, v));
        let (x, y) = (dot3(w, u), dot3(w, v));
        let det = uu * vv - uv * uv;
        let unit = |num: f64, den: f64| {
            if den > 1e-16 {
                (num / den).clamp(0., 1.)
            } else {
                0.
            }
        };
        let s = unit(x * vv - y * uv, det);
        let t = unit(uv * s - y, vv);
        let s = unit(x + uv * t, uu);
        return (
            scale3(add3(add3(p, scale3(u, s)), add3(q, scale3(v, t))), 0.5),
            0.,
        );
    }
    let flip = dot3(a.normals[i], n).abs() < dot3(b.normals[j], n);
    let (reference, incident, ref_face, inc_face, offset, base) = if flip {
        (b, a, j, i, delta, scale3(delta, -1.))
    } else {
        (a, b, i, j, scale3(delta, -1.), [0.; 3])
    };
    let outer = reference.normals[ref_face];
    let face = reference.faces[ref_face];
    let mut poly = [[0.; 3]; 10];
    let mut count = incident.faces[inc_face].len();
    for (p, &k) in poly.iter_mut().zip(incident.faces[inc_face]) {
        *p = add3(incident.points[k], offset);
    }
    for k in 0..face.len() {
        let p = reference.points[face[k]];
        let q = reference.points[face[(k + 1) % face.len()]];
        let r = reference.points[face[(k + 2) % face.len()]];
        let mut side = normalize3(cross3(sub3(q, p), outer));
        if dot3(side, sub3(r, p)) > 0. {
            side = scale3(side, -1.);
        }
        count = box_contact::clip(&mut poly, count, side, dot3(side, p) + 1e-7);
    }
    let plane = dot3(outer, reference.points[face[0]]);
    let tilt = len3(cross3(incident.normals[inc_face], outer));
    let mut tolerance = 1e-6_f64;
    if tilt < 4e-6 && count > 0 {
        for p in &poly[..count] {
            tolerance = tolerance.max(1e-6 + tilt * len3(sub3(*p, poly[0])));
        }
    }
    count = box_contact::clip(&mut poly, count, outer, plane + tolerance);
    let mut area = 0.;
    let mut sum = [0.; 3];
    for k in 2..count {
        let (p, q, r) = (poly[0], poly[k - 1], poly[k]);
        let weight = dot3(outer, cross3(sub3(q, p), sub3(r, p))).abs() * 0.5;
        area += weight;
        sum = add3(sum, scale3(add3(p, add3(q, r)), weight / 3.));
    }
    // Only coplanar faces form a load-bearing polygon. A tilted edge
    // can produce a thin sliver solely from the clipping tolerance.
    if area > 1e-12 && tilt < 4e-6 {
        if let Some(emit) = visit {
            for &vertex in &poly[..count] {
                emit(add3(base, add3(vertex, scale3(outer, plane - dot3(vertex, outer)))));
            }
        }
    }
    let p = if area > 1e-12 {
        scale3(sum, 1. / area)
    } else if count > 0 {
        scale3(
            poly[..count].iter().copied().fold([0.; 3], add3),
            1. / count as f64,
        )
    } else {
        poly[0]
    };
    let point = add3(
        base,
        add3(p, scale3(outer, plane - dot3(p, outer) - depth * 0.5)),
    );
    (point, area)
}

pub(super) fn impact(a: &SimulatedAssembly, b: &SimulatedAssembly, limit: f64) -> Option<f64> {
    let (time, face, depth) = solve(a, b, limit)?;
    if time <= 1e-10 {
        let velocity = |body: &SimulatedAssembly| {
            add3(
                body.lin_vel,
                cross3(body.ang_vel, sub3(face.point, body.center())),
            )
        };
        if depth > 1e-6 || dot3(sub3(velocity(a), velocity(b)), face.normal) >= -1e-8 {
            return None;
        }
    }
    Some(time)
}

pub(super) fn contact(
    a: &SimulatedAssembly,
    b: &SimulatedAssembly,
) -> Option<(summaries::Face, f64)> {
    solve(a, b, 0.).map(|(_, face, depth)| (face, depth))
}
