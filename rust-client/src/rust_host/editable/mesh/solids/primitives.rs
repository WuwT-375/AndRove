use super::*;
use std::f64::consts::{PI, TAU};

fn polygon(out: &mut Surface, mut corners: Polygon, center: V) {
    corners.dedup_by(|a, b| key(*a) == key(*b));
    if corners.len() > 1 && key(corners[0]) == key(*corners.last().unwrap()) {
        corners.pop();
    }
    if corners.len() < 3 {
        return;
    }
    if dot(normal(&corners), sub(corners[0], center)) < 0. {
        corners.reverse();
    }
    out.push(corners);
}
fn ring(out: &mut Surface, half: V, levels: &[(f64, f64)], axis: usize) {
    const SIDES: usize = 24;
    let mut last = Vec::new();
    for &(height, radius) in levels {
        let mut row = Vec::with_capacity(SIDES);
        for i in 0..SIDES {
            let (sin, cos) = (TAU * i as f64 / SIDES as f64).sin_cos();
            let mut point = [0.; 3];
            point[axis] = height * half[axis];
            point[(axis + 1) % 3] = cos * radius * half[(axis + 1) % 3];
            point[(axis + 2) % 3] = sin * radius * half[(axis + 2) % 3];
            row.push(point);
        }
        if last.is_empty() {
            polygon(out, row.clone(), [0.; 3]);
        } else {
            for i in 0..SIDES {
                let j = (i + 1) % SIDES;
                polygon(out, vec![last[i], last[j], row[j], row[i]], [0.; 3]);
            }
        }
        last = row;
    }
    polygon(out, last, [0.; 3]);
}
fn rounded_box(out: &mut Surface, half: V, radius: f64) {
    let radius = radius.min(half.into_iter().fold(f64::INFINITY, f64::min));
    let inner = half.map(|v| v - radius);
    for axis in 0..3 {
        let (u, v) = ((axis + 1) % 3, (axis + 2) % 3);
        let positions = |k: usize| {
            let mut coords = Vec::new();
            for sign in [-1., 1.] {
                for step in 0..=3 {
                    coords.push(sign * (inner[k] + radius * step as f64 / 3.));
                }
            }
            coords.sort_by(f64::total_cmp);
            coords.dedup();
            coords
        };
        let (xs, ys) = (positions(u), positions(v));
        for sign in [-1., 1.] {
            let project = |x: f64, y: f64| {
                let mut p = [0.; 3];
                p[axis] = sign * half[axis];
                p[u] = x;
                p[v] = y;
                let nearest = std::array::from_fn(|i| p[i].clamp(-inner[i], inner[i]));
                add(nearest, mul(unit(sub(p, nearest)), radius))
            };
            for x in xs.windows(2) {
                for y in ys.windows(2) {
                    let a = project(x[0], y[0]);
                    let b = project(x[1], y[0]);
                    let c = project(x[1], y[1]);
                    let d = project(x[0], y[1]);
                    polygon(out, vec![a, b, c], [0.; 3]);
                    polygon(out, vec![c, d, a], [0.; 3]);
                }
            }
        }
    }
}

pub(super) fn make(shape: u8, size: V, radius: f64) -> Result<Surface> {
    let [x, y, z] = mul(size, 0.5);
    let half = [x, y, z];
    let mut out = Surface::new();
    match shape {
        0 | 5 => {
            let cap = if shape == 0 {
                1.
            } else {
                geometry::part_mass_properties::capsule_dimensions(size).0 / y
            };
            let mut levels = Vec::new();
            for side in [-1., 1.] {
                for i in 0..=6 {
                    let angle = if side < 0. { (6 - i) as f64 } else { i as f64 } * PI / 12.;
                    let (sin, cos) = angle.sin_cos();
                    if side > 0. && i == 0 && cap == 1. {
                        continue;
                    }
                    levels.push((side * (1. - cap + cap * sin), cos));
                }
            }
            ring(&mut out, half, &levels, 1);
        }
        2 => ring(&mut out, half, &[(-1., 1.), (1., 1.)], 0),
        6 => ring(&mut out, half, &[(-1., 1.), (1., 0.)], 1),
        7 if radius > 0. => rounded_box(&mut out, half, radius),
        1 | 3 | 4 | 7 => {
            if radius < 0. {
                return Err(err("Radius cannot be negative"));
            }
            let a = [-x, -y, -z];
            let b = [x, -y, -z];
            let c = [x, -y, z];
            let d = [-x, -y, z];
            let e = [-x, y, -z];
            let f = [x, y, -z];
            let g = [x, y, z];
            let h = [-x, y, z];
            let mut faces = vec![vec![a, b, c, d]];
            let center = match shape {
                3 => {
                    faces.extend([
                        vec![a, d, h],
                        vec![b, c, g],
                        vec![d, c, g, h],
                        vec![a, b, g, h],
                    ]);
                    [0., -y * 0.5, z * 0.5]
                }
                4 => {
                    faces.extend([vec![a, b, f], vec![b, c, f], vec![c, d, f], vec![d, a, f]]);
                    [x * 0.25, -y * 0.5, -z * 0.25]
                }
                _ => {
                    faces.extend([
                        vec![e, f, g, h],
                        vec![a, d, h, e],
                        vec![b, c, g, f],
                        vec![a, b, f, e],
                        vec![d, c, g, h],
                    ]);
                    [0.; 3]
                }
            };
            for face in faces {
                polygon(&mut out, face, center)
            }
        }
        _ => return Err(err("Unsupported basic mesh shape")),
    }
    Ok(out)
}
