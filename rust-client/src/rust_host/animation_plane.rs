//! Compile a blend space once. Sampling uses fixed-size barycentric weights.
use std::f64::consts::{PI, TAU};

type Point = [f64; 2];
type Triangle = [usize; 3];

pub(super) struct Plane {
    points: Vec<Point>,
    triangles: Vec<Triangle>,
    edges: Vec<[usize; 2]>,
    polar: bool,
    count: usize,
    scale: f64,
}

fn sub(a: Point, b: Point) -> Point {
    [a[0] - b[0], a[1] - b[1]]
}
fn dot(a: Point, b: Point) -> f64 {
    a[0] * b[0] + a[1] * b[1]
}
fn cross(a: Point, b: Point) -> f64 {
    a[0] * b[1] - a[1] * b[0]
}

fn coordinates([x, y]: Point, polar: bool) -> Point {
    // Use a periodic direction axis, with angular distance emphasized.
    if polar {
        [((x + PI).rem_euclid(TAU) - PI) * 2., y]
    } else {
        [x, y]
    }
}

fn boundary(edges: &mut Vec<[usize; 2]>) {
    for e in edges.iter_mut() {
        e.sort_unstable();
    }
    edges.sort_unstable();
    let mut out = 0;
    let mut i = 0;
    while i < edges.len() {
        let e = edges[i];
        let start = i;
        while i < edges.len() && edges[i] == e {
            i += 1;
        }
        if i == start + 1 {
            edges[out] = e;
            out += 1;
        }
    }
    edges.truncate(out);
}

impl Plane {
    pub fn new(points: Vec<Point>, polar: bool) -> Option<Self> {
        Self::build(points, polar, None)
    }

    pub fn moving(points: &[Point], polar: bool, order: &mut Vec<usize>) -> Option<Self> {
        order.clear();
        Self::build(points.to_vec(), polar, Some(order))
    }

    fn build(mut points: Vec<Point>, polar: bool, mut order: Option<&mut Vec<usize>>) -> Option<Self> {
        let count = points.len();
        if !(1..=256).contains(&count) {
            return None;
        }
        // A moving input may coincide with another for a single frame.
        // Keep the first pin at each coordinate and map samples back to clips.
        let mut unique = 0;
        for i in 0..count {
            let p = coordinates(points[i], polar);
            if points[..unique].contains(&p) {
                order.as_ref()?;
                continue;
            }
            if let Some(indices) = order.as_mut() {
                indices.push(i);
            }
            points[unique] = p;
            unique += 1;
        }
        let count = unique;
        points.truncate(count);
        if polar {
            for shift in [-2. * TAU, 2. * TAU] {
                for i in 0..count {
                    points.push([points[i][0] + shift, points[i][1]]);
                }
            }
        }
        let scale = points.iter().flatten().map(|v| v.abs()).fold(1., f64::max);
        for v in points.iter_mut().flatten() {
            *v /= scale;
        }
        let n = points.len();
        points.extend([[-64., -32.], [64., -32.], [0., 64.]]);
        let mut triangles = vec![[n, n + 1, n + 2]];
        let mut edges = Vec::new();
        // Incremental Delaunay triangulation. All triangles are CCW.
        for i in 0..n {
            edges.clear();
            triangles.retain(|&[a, b, c]| {
                let [u, v, w] = [a, b, c].map(|j| sub(points[j], points[i]));
                let det =
                    dot(u, u) * cross(v, w) + dot(v, v) * cross(w, u) + dot(w, w) * cross(u, v);
                if det <= 0. {
                    return true;
                }
                edges.extend([[a, b], [b, c], [c, a]]);
                false
            });
            boundary(&mut edges);
            for &[a, b] in &edges {
                let area = cross(sub(points[b], points[a]), sub(points[i], points[a]));
                if area > 0. {
                    triangles.push([a, b, i]);
                }
                if area < 0. {
                    triangles.push([b, a, i]);
                }
            }
            if triangles.len() > 4 * n + 1 {
                return None;
            }
        }
        points.truncate(n);
        triangles.retain(|t| t.iter().all(|&i| i < n));
        edges.clear();
        for &[a, b, c] in &triangles {
            edges.extend([[a, b], [b, c], [c, a]]);
        }
        boundary(&mut edges);
        if triangles.is_empty() {
            let mut order: Vec<_> = (0..n).collect();
            order.sort_by(|&a, &b| points[a].partial_cmp(&points[b]).unwrap());
            edges.extend(order.windows(2).map(|w| [w[0], w[1]]));
        }
        Some(Self {
            points,
            triangles,
            edges,
            polar,
            count,
            scale,
        })
    }

    pub fn weights(&self, point: Point) -> [(usize, f64); 3] {
        let p = coordinates(point, self.polar).map(|v| v / self.scale);
        let point = |i: usize| self.points[i];
        let mut result = [(0, 1.), (0, 0.), (0, 0.)];
        let mut best = f64::INFINITY;
        for &[a, b, c] in &self.triangles {
            let u = sub(point(b), point(a));
            let v = sub(point(c), point(a));
            let d = sub(p, point(a));
            let area = cross(u, v);
            let y = cross(d, v) / area;
            let z = cross(u, d) / area;
            let x = 1. - y - z;
            if x >= 0. && y >= 0. && z >= 0. {
                return [
                    (a % self.count, x),
                    (b % self.count, y),
                    (c % self.count, z),
                ];
            }
        }
        // Outside the hull, project onto the closest boundary segment.
        for &[a, b] in &self.edges {
            let u = sub(point(b), point(a));
            let d = sub(p, point(a));
            let t = (dot(d, u) / dot(u, u)).clamp(0., 1.);
            let delta = sub(d, u.map(|v| v * t));
            let distance = dot(delta, delta);
            if distance < best {
                best = distance;
                result = [(a % self.count, 1. - t), (b % self.count, t), (0, 0.)];
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(p: &Plane, at: Point, expected: &[f64]) {
        let mut actual = vec![0.; expected.len()];
        for (index, weight) in p.weights(at) {
            actual[index] += weight;
        }
        for (x, y) in actual.iter().zip(expected) {
            assert!((x - y).abs() < 1e-8, "{at:?}: {actual:?}");
        }
    }

    #[test]
    fn blend2d_square_center_and_exterior_projection() {
        let p = Plane::new(
            vec![[0., 0.], [0., 1.], [1., 1.], [1., 0.], [0.5, 0.5]],
            false,
        )
        .unwrap();
        check(&p, [0.5, 0.5], &[0., 0., 0., 0., 1.]);
        check(&p, [0.5, 0.25], &[0.25, 0., 0., 0.25, 0.5]);
        check(&p, [-1., 0.25], &[0.75, 0.25, 0., 0., 0.]);
    }

    #[test]
    fn moving_pins_remap_after_overlap() {
        let mut order = vec![99];
        let p = Plane::moving(&[[0.,0.],[0.,0.],[1.,0.]], false, &mut order).unwrap();
        assert_eq!(order, [0,2]);
        check(&p, [0.75,0.], &[0.25,0.75]);
        let p = Plane::moving(&[[0.,1.],[TAU,1.]], true, &mut order).unwrap();
        assert_eq!(order, [0]);
        check(&p, [0.,1.], &[1.]);
    }

    #[test]
    fn blend2d_collinear_and_coincident_inputs() {
        let p = Plane::new(vec![[1., 1.], [0., 0.], [2., 2.]], false).unwrap();
        check(&p, [1.5, 1.5], &[0.5, 0., 0.5]);
        assert!(Plane::new(vec![[0., 1.], [0., 1.]], false).is_none());
    }

    #[test]
    fn blend2d_polar_direction_wraps_at_pi() {
        let p = Plane::new(vec![[-PI + 0.25, 1.], [PI - 0.25, 1.], [0., 1.]], true).unwrap();
        for x in [-PI, PI, 3. * PI] {
            check(&p, [x, 1.], &[0.5, 0.5, 0.]);
        }
    }
}
