//! Integrate the wet part of a triangular prism or corner pyramid.
//! All vertices are relative to the part origin, avoiding cancellation
//! for small parts far from the world origin.
use super::*;
type V = [f64; 3];

#[derive(Default)]
struct Cut {
    volume: f64,
    moment: V,
    area: f64,
}

impl Cut {
    fn add(&mut self, [a, b, c, d]: [V; 4], sign: f64) -> f64 {
        let triple = dot3(sub3(b, a), cross3(sub3(c, a), sub3(d, a)));
        let volume = sign * triple.abs() / 6.;
        self.volume += volume;
        let sum = add3(add3(a, b), add3(c, d));
        self.moment = add3(self.moment, scale3(sum, volume * 0.25));
        volume
    }

    fn surface(&mut self, a: V, b: V, c: V) {
        self.area += cross3(sub3(b, a), sub3(c, a))[1].abs() * 0.5;
    }

    fn clip(&mut self, vertices: [V; 4], level: f64) {
        self.clip_plane(vertices, |p| p[1] - level, |_, _| {});
    }

    fn clip_plane(&mut self, mut vertices: [V; 4], distance: impl Fn(V) -> f64,
                  mut visit: impl FnMut([V; 4], f64)) {
        let mut add = |cut: &mut Self, points, sign| {
            let volume = cut.add(points, sign);
            visit(points, volume);
        };
        let mut n = 0;
        for i in 0..4 {
            if distance(vertices[i]) <= 0. {
                vertices.swap(i, n);
                n += 1;
            }
        }
        let edge = |a: V, b: V| {
            let da = distance(a);
            let t = da / (da - distance(b));
            add3(a, scale3(sub3(b, a), t))
        };
        let [a, b, c, d] = vertices;
        match n {
            0 => {}
            4 => add(self, vertices, 1.),
            2 => {
                // Two wet vertices leave a prism with a quadrilateral cap.
                let (e, f) = (edge(a, c), edge(a, d));
                let (g, h) = (edge(b, c), edge(b, d));
                add(self, [a, b, e, f], 1.);
                add(self, [b, e, f, h], 1.);
                add(self, [b, e, g, h], 1.);
                self.surface(e, f, h);
                self.surface(e, g, h);
            }
            _ => {
                // One wet tip, or a whole tetrahedron minus one dry tip.
                let (tip, other, sign) = if n == 1 {
                    (a, [b, c, d], 1.)
                } else {
                    add(self, vertices, 1.);
                    (d, [a, b, c], -1.)
                };
                let [p, q, r] = other.map(|v| edge(tip, v));
                add(self, [tip, p, q, r], sign);
                self.surface(p, q, r);
            }
        }
    }
}

// Integrate r × (omega × r) about the wet centroid. For uniform
// tetrahedral barycentric weights E[w_i w_j] = (1 + delta_ij) / 20.
fn tetra_spin(points: [V; 4], center: V, omega: V) -> V {
    let angular = |r| cross3(r, cross3(omega, r));
    let mut sum = [0.; 3];
    let mut load = [0.; 3];
    for p in points {
        let r = sub3(p, center);
        sum = add3(sum, r);
        load = add3(load, angular(r));
    }
    scale3(add3(load, angular(sum)), 0.05)
}

pub(super) fn clipped_spin(
    shape: u8, [x, y, z]: V, normal: V, level: f64, center: V, omega: V,
) -> Option<V> {
    let [a,b,c,d] = [[-x,-y,-z], [x,-y,-z], [x,-y,z], [-x,-y,z]];
    let [e,f,g,h] = [[-x,y,-z], [x,y,-z], [x,y,z], [-x,y,z]];
    let mut cut = Cut::default();
    let mut spin = [0.; 3];
    let mut piece = |vertices| {
        cut.clip_plane(vertices, |p| dot3(normal, p) - level, |points, volume| {
            spin = add3(spin, scale3(tetra_spin(points, center, omega), volume));
        });
    };
    match shape {
        1 => {
            for [p,q] in [[b,c], [c,d], [d,h], [h,e], [e,f], [f,b]] {
                piece([a,p,q,g]);
            }
        }
        3 => {
            piece([a,d,h,b]);
            piece([b,d,h,c]);
            piece([b,c,h,g]);
        }
        4 => {
            piece([a,b,c,f]);
            piece([a,c,d,f]);
        }
        _ => return None,
    }
    (cut.volume > 0.).then(|| scale3(spin, cut.volume.recip()))
}

// Closed baked surfaces are oriented. Signed tetrahedra subtract cavities
// and the regions outside concave faces even when the origin is not inside.
pub(super) fn mesh(
    ctx: &world::WorldRef, id: &str, wet: &mut water::Immersion,
    pos: V, rot: &[f64; 9], half: V, extent: f64,
    spin: Option<&mut MeshSpin>,
) -> Option<()> {
    if wet.fraction >= 1. {
        let center = geometry::part_mass_properties::mesh_center(ctx, id)?;
        wet.center = add3(pos, mul_mat_vec(rot, center));
        if let Some(s) = spin {
            s.load = geometry::assembly_inertia::unit_mesh(ctx, id, scale3(half, 2.))
                .map(|tensor| geometry::assembly_inertia::multiply(tensor, s.omega));
        }
        return Some(());
    }
    let w = ctx.borrow();
    let data = world::local_data(&w, id)?;
    let get = |key| data.local_overrides.get(key).or_else(|| data.properties.get(key));
    get("__MeshCovariance")?.as_array()?;
    let geo = get("CollisionGeometry")?;
    if geo["local_scaled"] != true { return None; }
    let vertices = geo["vertices"].as_array()?;
    let triangles = geo["triangles"].as_array()?;
    let vertex = |index: &Json| -> Option<V> {
        let v = vertices.get(index.as_u64()? as usize)?;
        Some(mul_mat_vec(rot, [
            v[0].as_f64()? * 2. * half[0],
            v[1].as_f64()? * 2. * half[1],
            v[2].as_f64()? * 2. * half[2],
        ]))
    };
    let level = (2. * wet.fraction - 1.) * extent;
    let mut total = 0.;
    let mut cut = Cut::default();
    let omega = spin.as_ref().map(|s| mul_mat_vec(rot, s.omega));
    let mut load = [0.; 3];
    for tri in triangles {
        let (a,b,c) = (vertex(&tri[0])?, vertex(&tri[1])?, vertex(&tri[2])?);
        let dv = dot3(a, cross3(b,c)) / 6.;
        if dv == 0. { continue; }
        total += dv;
        let mut piece = Cut::default();
        let sign = dv.signum();
        let points = [[0.;3], a,b,c];
        if let Some(omega) = omega {
            piece.clip_plane(points, |p| p[1] - level, |tetra, volume| {
                load = add3(load, scale3(tetra_spin(tetra, [0.; 3], omega), sign * volume));
            });
        } else {
            piece.clip(points, level);
        }
        cut.volume += sign * piece.volume;
        cut.area += sign * piece.area;
        cut.moment = add3(cut.moment, scale3(piece.moment, sign));
    }
    if !total.is_finite() || total == 0. { return None; }
    let fraction = cut.volume / total;
    wet.fraction = if fraction < 1e-12 { 0. } else { fraction.min(1.) };
    wet.gradient = (cut.area / total).max(0.);
    if wet.fraction > 0. {
        let center = scale3(cut.moment, cut.volume.recip());
        wet.center = add3(pos, center);
        // Shift the signed second moment from part origin to wet centroid.
        if let (Some(s), Some(omega)) = (spin, omega) {
            let shift = cross3(center, cross3(omega, center));
            let centered = sub3(scale3(load, cut.volume.recip()), shift);
            if dot3(centered, omega) >= 0. && centered.iter().all(|x| x.is_finite()) {
                s.load = Some(mul_mat_vec(&transpose_mat(rot), centered));
            }
        }
    }
    Some(())
}

pub(super) fn apply(
    wet: &mut water::Immersion,
    shape: u8,
    pos: V,
    rot: &[f64; 9],
    [x, y, z]: V,
    extent: f64,
) {
    if wet.fraction >= 1. {
        let local = if shape == 3 { [0., -y / 3., z / 3.] } else { [x / 4., -y / 2., -z / 4.] };
        wet.center = add3(pos, mul_mat_vec(rot, local));
        return;
    }
    let level = (2. * wet.fraction - 1.) * extent;
    wet.clip_plane = Some(([rot[3], rot[4], rot[5]], level));
    let world = |v| mul_mat_vec(rot, v);
    let [a, b, c, d] = [[-x, -y, -z], [x, -y, -z], [x, -y, z], [-x, -y, z]].map(world);
    let mut cut = Cut::default();
    let total = if shape == 3 {
        let e = world([-x, y, z]);
        let f = world([x, y, z]);
        cut.clip([a, d, e, b], level);
        cut.clip([b, d, e, c], level);
        cut.clip([b, c, e, f], level);
        4. * x * y * z
    } else {
        let e = world([x, y, -z]);
        cut.clip([a, b, c, e], level);
        cut.clip([a, c, d, e], level);
        8. * x * y * z / 3.
    };
    wet.fraction = (cut.volume / total).clamp(0., 1.);
    wet.gradient = cut.area / total;
    if cut.volume > 0. {
        wet.center = add3(pos, scale3(cut.moment, 1. / cut.volume));
    }
}

#[test]
fn tilted_wedge_buoyancy_matches_column_integrals() {
    let half = [2., 1., 1.5];
    let (s, c) = 0.61_f64.sin_cos();
    let (u, v) = (-0.42_f64).sin_cos();
    let rot = [c, -s * v, s * u, s, c * v, -c * u, 0., u, v];
    let extent = world_extents(&rot, half)[1];
    for shape in [3, 4] {
        for f in [0.08, 0.27, 0.51, 0.7, 0.86] {
            let sample = |level| {
                let mut wet = water::Immersion { fraction: level, ..Default::default() };
                apply(&mut wet, shape, [0.; 3], &rot, half, extent);
                wet
            };
            let wet = sample(f);
            let omega = [-0.8, 0.5, 1.1];
            let offset = mul_mat_vec(&transpose_mat(&rot), wet.center);
            let mut spin = [0.; 3];
            let mut sum = [0.; 3];
            let mut volume = 0.;
            let n = 320;
            for i in 0..n {
                let x = (2 * i + 1) as f64 / n as f64 - 1.;
                for j in 0..n {
                    let z = (2 * j + 1) as f64 / n as f64 - 1.;
                    let roof = if shape == 3 { z } else { x.min(-z) };
                    let plane = ((2. * f - 1.) * extent - x * half[0] * rot[3]
                        - z * half[2] * rot[5]) / rot[4];
                    let depth = (1. + plane.min(roof)).max(0.);
                    let mid = [x * half[0], depth * 0.5 - 1., z * half[2]];
                    sum = add3(sum, scale3(mid, depth));
                    let r = sub3(mid, offset);
                    let intrinsic = scale3([omega[0], 0., omega[2]], depth * depth / 12.);
                    spin = add3(spin, scale3(add3(intrinsic, cross3(r, cross3(omega, r))), depth));
                    volume += depth;
                }
            }
            let norm = (if shape == 3 { 1. } else { 1.5 }) / (n * n) as f64;
            let reference = mul_mat_vec(&rot, scale3(sum, norm));
            assert!((wet.fraction - volume * norm).abs() < 3e-5);
            let actual = wet_spin(shape, half, &rot, [0.; 3], &wet, omega);
            let error = len3(sub3(scale3(actual, wet.fraction), scale3(spin, norm)));
            assert!(error < 6e-5, "{shape} {f}: spin error {error}");
            assert!(len3(sub3(scale3(wet.center, wet.fraction), reference)) < 3e-5);
            let delta = 1e-5;
            let derivative = (sample(f + delta).fraction - sample(f - delta).fraction)
                / (4. * extent * delta);
            assert!((wet.gradient - derivative).abs() < 1e-7);
        }
    }
}
