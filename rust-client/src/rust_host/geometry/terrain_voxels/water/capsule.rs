//! Clip a capsule against water slabs in normalized elliptical sections.
use super::*;
use crate::rust_host::frame_phases::local_physics::disc_integral;
use crate::rust_host::geometry::part_mass_properties::capsule_dimensions;

pub(super) fn extents(axes: [Vector; 3], h: Vector) -> Vector {
    let (r, s) = capsule_dimensions(scale3(h, 2.));
    std::array::from_fn(|i| {
        s * axes[1][i].abs()
            + (h[0] * axes[0][i])
                .hypot(h[2] * axes[2][i])
                .hypot(r * axes[1][i])
    })
}

// The silhouette is the projection of an ellipsoid swept along a segment.
// Factor its 2D covariance into a disk-to-world basis, then align the first
// basis vector with the projected segment. The Jacobian is constant and
// cancels in the coverage ratio, even for stretched or tilted parts.
pub(super) fn overhead(
    body: box_cut::Bounds,
    top: f64,
    visit: impl FnOnce(&mut dyn FnMut(Vector, Vector, f64)),
) -> bool {
    let (r, s) = capsule_dimensions(scale3(body.half, 2.));
    let radii = [body.half[0], r, body.half[2]];
    let row = |i: usize| std::array::from_fn(|j| body.axes[j][i] * radii[j]);
    let x = row(0);
    let z = row(2);
    let xx = length3(x);
    let zx = dot3(x, z) / xx;
    let zz = length3(box_cut::cross(x, z)) / xx;
    if !(xx > 0. && zz > 0.) {
        return false;
    }
    let dx = s * body.axes[1][0] / xx;
    let dz = (s * body.axes[1][2] - zx * dx) / zz;
    let span = dx.hypot(dz);
    let (u, v) = if span > 0. {
        (dx / span, dz / span)
    } else {
        (1., 0.)
    };
    let along = [xx * u, 0., zx * u + zz * v];
    let across = [-xx * v, 0., -zx * v + zz * u];
    box_cut::covered_projection(body.center, top, visit, |limits| {
        let mut planes = [([0.; 3], 0.); 4];
        for (out, &(n, level)) in planes.iter_mut().zip(limits) {
            *out = ([dot3(n, along), 0., dot3(n, across)], level);
        }
        let mut area = 0.;
        for (left, right, end) in [
            (-span, span, None),
            (-span - 1., -span, Some(-span)),
            (span, span + 1., Some(span)),
        ] {
            if right <= left {
                continue;
            }
            let mut poly = [[0.; 3]; 10];
            poly[..4].copy_from_slice(&[
                [left, 0., -1.],
                [right, 0., -1.],
                [right, 0., 1.],
                [left, 0., 1.],
            ]);
            let n = box_cut::Cut::clip(&mut poly, 4, &planes[..limits.len()]);
            if n < 3 {
                continue;
            }
            area += if let Some(center) = end {
                disc_integral([center, 0., 0.], 1., [0., 1., 0.], &poly[..n], None)
                    .map_or(0., |d| d.1)
            } else {
                box_cut::projected_area(&poly[..n])
            };
        }
        area
    })
}

// Return the length of the horizontal waterline inside the clipped unit disk,
// divided by the projection factor for the derivative with respect to height.
fn chord(poly: &[Vector], n: Vector, level: f64, rr: f64) -> f64 {
    let len = n[0].hypot(n[1]);
    if len == 0. {
        return 0.;
    }
    let radius = rr - (level / len).powi(2);
    if radius <= 0. {
        return 0.;
    }
    let mut lo = f64::INFINITY;
    let mut hi = -lo;
    let mut a = poly[poly.len() - 1];
    for &b in poly {
        let da = dot3(n, a) - level;
        let db = dot3(n, b) - level;
        if da * db <= 0. {
            for p in if da == db {
                [a, b]
            } else {
                [add3(a, scale3(sub3(b, a), da / (da - db))); 2]
            } {
                let t = (p[0] * n[1] - p[1] * n[0]) / len;
                lo = lo.min(t);
                hi = hi.max(t);
            }
        }
        a = b;
    }
    (hi.min(radius.sqrt()) - lo.max(-radius.sqrt())).max(0.) / len
}

pub(super) fn add(cut: &mut CylinderCut, body: box_cut::Bounds, a: Vector, b: Vector, sign: f64) {
    let h = body.half;
    let (r, s) = capsule_dimensions(scale3(h, 2.));
    let axis = body.axes[1];
    let x = scale3(body.axes[0], h[0]);
    let z = scale3(body.axes[2], h[2]);
    let lo = sub3(a, body.center);
    let hi = sub3(b, body.center);
    let norm = sign / (std::f64::consts::PI * (2. * s + 4. * r / 3.));
    let rr = |y: f64| (1. - ((y.abs() - s).max(0.) / r).powi(2)).max(0.);
    let plane = |i: usize| [x[i], z[i], 0.];
    // Break at barrel seams, six plane tangencies per cap, and cell corners.
    let mut cuts = [-h[1]; 48];
    cuts[..4].copy_from_slice(&[-h[1], -s, s, h[1]]);
    let mut count = 4;
    for i in 0..3 {
        let k = axis[i];
        let width = x[i].hypot(z[i]);
        if width == 0. && i == 1 {
            let area = |y: f64| {
                let y = y / k;
                if y.abs() >= h[1] {
                    return 0.;
                }
                let mut poly = square();
                let n = sides(&mut poly, lo, hi, axis, y, plane);
                disc_integral([0.; 3], rr(y).sqrt(), [0., 0., 1.], &poly[..n], None)
                    .map_or(0., |p| p.1)
            };
            cut.slope += norm * (area(hi[i]) - area(lo[i])) / k.abs();
        }
        for bound in [lo[i], hi[i]] {
            if k != 0. {
                for y in [(bound - width) / k, (bound + width) / k] {
                    if y.abs() < s {
                        cuts[count] = y;
                        count += 1;
                    }
                }
            }
            for side in [-s, s] {
                let c = bound - k * side;
                let d = (r * k).powi(2) + width * width;
                if c * c > d || d == 0. {
                    continue;
                }
                let root = width * (d - c * c).sqrt();
                for t in [(c * k * r - root) / d, (c * k * r + root) / d] {
                    if t.abs() < 1. && t * side >= 0. {
                        cuts[count] = side + r * t;
                        count += 1;
                    }
                }
                if s == 0. {
                    break;
                }
            }
        }
    }
    for mask in 0..8 {
        let y = dot3(
            axis,
            std::array::from_fn(|i| if mask & (1 << i) == 0 { lo[i] } else { hi[i] }),
        );
        if y.abs() < h[1] {
            cuts[count] = y;
            count += 1;
        }
    }
    cuts[..count].sort_unstable_by(f64::total_cmp);
    for pair in cuts[..count].windows(2) {
        let half = (pair[1] - pair[0]) * 0.5;
        if half <= 0. {
            continue;
        }
        let mid = pair[0] + half;
        for (u, w) in tilted::GAUSS {
            let step = half * u * (1.5 - 0.5 * u * u);
            let weight = norm * w * half * 1.5 * (1. - u * u);
            for y in [mid - step, mid + step] {
                let mut poly = square();
                let n = sides(&mut poly, lo, hi, axis, y, plane);
                if n == 0 {
                    continue;
                }
                let center = scale3(axis, y);
                let bottom = lo[1] - center[1];
                let top = hi[1] - center[1];
                let radius = rr(y).sqrt();
                let vertical = plane(1);
                if vertical != [0.; 3] {
                    cut.slope += weight
                        * (chord(&poly[..n], vertical, top, rr(y))
                            - chord(&poly[..n], vertical, bottom, rr(y)));
                }
                let n = box_cut::Cut::clip(
                    &mut poly,
                    n,
                    &[(vertical, top), (scale3(vertical, -1.), -bottom)],
                );
                if n == 0 || radius == 0. {
                    continue;
                }
                let disk = |spin| disc_integral([0.; 3], radius, [0., 0., 1.], &poly[..n], spin);
                let Some((p, area, load)) = disk(cut.omega.map(|_| [1., 0., 0.])) else {
                    continue;
                };
                let delta = add3(scale3(x, p[0]), scale3(z, p[1]));
                cut.fraction += weight * area;
                cut.moment = add3(cut.moment, scale3(add3(center, delta), weight * area));
                if let Some(omega) = cut.omega {
                    // In disk coordinates Ixx=E[v²], Ixy=-E[uv], Izz=E[u²+v²].
                    let (xx, xz, zz) = (disk(Some([0., 1., 0.])).unwrap().2[1], -load[1], load[0]);
                    let second = |i: usize, j: usize| {
                        xx * x[i] * x[j]
                            + zz * z[i] * z[j]
                            + xz * (x[i] * z[j] + z[i] * x[j])
                            + area
                                * (center[i] * center[j]
                                    + delta[i] * center[j]
                                    + center[i] * delta[j])
                    };
                    let angular = disk_load(
                        omega,
                        [
                            second(0, 0),
                            second(1, 1),
                            second(2, 2),
                            second(0, 1),
                            second(0, 2),
                            second(1, 2),
                        ],
                    );
                    cut.load = add3(cut.load, scale3(angular, weight));
                }
            }
        }
    }
}

fn square() -> [Vector; 10] {
    let mut poly = [[0.; 3]; 10];
    poly[..4].copy_from_slice(&[[-1., -1., 0.], [1., -1., 0.], [1., 1., 0.], [-1., 1., 0.]]);
    poly
}

#[test]
fn capsule_overhead_distinguishes_dry_corners_from_gaps_along_the_barrel() {
    for rotation in [
        IDENTITY_ROT,
        [0., -1., 0., 1., 0., 0., 0., 0., 1.],
        [0.8, -0.6, 0., 0.6, 0.8, 0., 0., 0., 1.],
        [0.8, 0., 0.6, 0., 1., 0., -0.6, 0., 0.8],
    ] {
        let body = box_cut::Bounds {
            shape: 5,
            half: [2., 5., 1.],
            center: [0.; 3],
            axes: axes_rot(&rotation),
        };
        let [x, y, z] = extents(body.axes, body.half);
        let covered = |a, b| {
            overhead(body, y, |add| {
                add([-x, y, -z], [x, y + CELL_SIZE, z], 1.);
                add([a, y, b], [x, y + CELL_SIZE, z], -1.);
            })
        };
        assert!(covered(x - 0.01, z - 0.01), "{rotation:?}");
        assert!(!covered(x - 0.01, -z), "{rotation:?}");
        assert!(!covered(-x, z - 0.01), "{rotation:?}");
        assert!(!covered(0., 0.), "{rotation:?}");
    }
}

#[test]
fn capsule_water_cells_match_planar_shores_and_preserve_spin() {
    let spin = [0.1, -0.7, 1.2];
    let half = [2., 3., 1.];
    let center = [10., -2., 6.];
    for rot in [
        IDENTITY_ROT,
        [0.8, -0.6, 0., 0.6, 0.8, 0., 0., 0., 1.],
        [0., -1., 0., 1., 0., 0., 0., 0., 1.],
    ] {
        let body = box_cut::Bounds {
            shape: 5,
            axes: axes_rot(&rot),
            center,
            half,
        };
        for height in [-1.8, 0., 0.75, 4.] {
            let reference = crate::rust_host::frame_phases::local_physics::owned_shore_cut(
                5,
                &rot,
                half,
                center,
                [0., 1., 0.],
                height,
                Some(spin),
            );
            let wet = clip_oriented(body, Some(spin), |add| {
                for (left, right) in [(-5., -0.4), (-0.4, 5.)] {
                    add(
                        add3(center, [left, -5., -5.]),
                        add3(center, [right, height, 5.]),
                        1.,
                    );
                }
            });
            assert!(
                (wet.fraction - reference.fraction).abs() < 1e-6,
                "{wet:?} vs {reference:?}"
            );
            assert!(
                (wet.gradient - reference.gradient).abs() < 1e-6,
                "{wet:?} vs {reference:?}"
            );
            assert!(
                length3(sub3(wet.center, reference.center)) < 1e-5,
                "{wet:?} vs {reference:?}"
            );
            assert!(
                length3(sub3(wet.spin_load.unwrap(), reference.spin_load.unwrap())) < 1e-5,
                "{wet:?} vs {reference:?}"
            );
        }
    }
}

fn sides(
    poly: &mut [Vector; 10],
    lo: Vector,
    hi: Vector,
    axis: Vector,
    y: f64,
    plane: impl Fn(usize) -> Vector,
) -> usize {
    box_cut::Cut::clip(
        poly,
        4,
        &[
            (plane(0), hi[0] - axis[0] * y),
            (scale3(plane(0), -1.), axis[0] * y - lo[0]),
            (plane(2), hi[2] - axis[2] * y),
            (scale3(plane(2), -1.), axis[2] * y - lo[2]),
        ],
    )
}
