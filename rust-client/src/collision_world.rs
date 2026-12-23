//! Character-vs-world collision geometry for the local Humanoid controller.
//!
//! Every anchored, collidable received part becomes one oriented collider with
//! its real primitive shape, checked against a real Roblox server with
//! `workspace:Raycast` (2 Dec 2026, ~/luraph-agents/phys/rb/shapes.lua):
//! - Block (Part, Seat, SpawnLocation, TrussPart, ...): the oriented box.
//! - Wedge (WedgePart, Part.Shape Wedge): the box cut by the plane through its
//!   bottom front (-Z) edge and top back (+Z) edge: `y/hy <= z/hz`.
//! - CornerWedge (CornerWedgePart, Part.Shape CornerWedge): apex at (+X, +Y, -Z):
//!   `y/hy <= x/hx` and `y/hy <= -z/hz`.
//! - Cylinder: axis along local X, radius min(Y, Z)/2, length X.
//! - Ball: radius min(X, Y, Z)/2.
//! Received mesh hulls expand to primitives or triangular faces; missing
//! or unsupported data falls back to the oriented bounding box.
//!
//! The colliders live in a uniform XZ grid so a query only looks at nearby parts.

use rove_client_core::physics::Aabb;

pub(crate) type Vec3 = [f64; 3];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ShapeKind {
    Block,
    Wedge,
    CornerWedge,
    Cylinder,
    Ball,
    Capsule,
}

impl ShapeKind {
    /// Part and its subclasses in the pinned class hierarchy expose Shape.
    #[inline]
    pub(crate) fn has_shape(class: &str) -> bool {
        matches!(class, "Part" | "FlagStand" | "Platform" | "Seat" | "SkateboardPlatform" | "SpawnLocation")
    }

    pub(crate) fn part_type(value: &serde_json::Value) -> Option<i64> {
        let item = value.get("$enum").unwrap_or(value);
        if item.get("type").is_some_and(|ty| ty != "PartType") {
            return None;
        }
        crate::rust_host::world_aliases::received_part_type(item.get("value").unwrap_or(item))
    }

    /// The shape of a received BasePart from its class and `Shape` (Enum.PartType:
    /// Ball 0, Block 1, Cylinder 2, Wedge 3, CornerWedge 4, Capsule 5).
    pub(crate) fn of(class: &str, part_type: Option<i64>) -> Self {
        match class {
            "WedgePart" => Self::Wedge,
            "CornerWedgePart" => Self::CornerWedge,
            class if Self::has_shape(class) => match part_type {
                Some(0) => Self::Ball,
                Some(2) => Self::Cylinder,
                Some(3) => Self::Wedge,
                Some(4) => Self::CornerWedge,
                Some(5) => Self::Capsule,
                _ => Self::Block,
            },
            _ => Self::Block,
        }
    }
}

/// One static collider. `rotation` is row-major and maps local to world
/// (`world[i] = sum_j rotation[i*3+j] * local[j]`), as received CFrames are.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Collider {
    pub kind: ShapeKind,
    pub center: Vec3,
    pub rotation: [f64; 9],
    pub half: Vec3,
    pub minimum: Vec3,
    pub maximum: Vec3,
    /// A TrussPart: Humanoids climb it.
    pub climbable: bool,
    // The remaining six bytes fit in the existing aligned collider layout.
    source: [u8;6],
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct RayHit {
    pub distance: f64,
    pub position: Vec3,
    pub normal: Vec3,
    pub collider: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Contact {
    /// World direction that pushes the sphere out of the collider.
    pub normal: Vec3,
    pub depth: f64,
    pub collider: u32,
}

const EPS: f64 = 1e-9;

fn dot(a: Vec3, b: Vec3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn sub(a: Vec3, b: Vec3) -> Vec3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn scale(a: Vec3, s: f64) -> Vec3 {
    [a[0] * s, a[1] * s, a[2] * s]
}
fn length(a: Vec3) -> f64 {
    dot(a, a).sqrt()
}
fn normalize(a: Vec3) -> Vec3 {
    let l = length(a);
    if l > EPS { scale(a, 1.0 / l) } else { [0.0, 1.0, 0.0] }
}
fn cross(a: Vec3, b: Vec3) -> Vec3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

impl Collider {
    /// Distance and outward normal for a sphere approaching an underside.
    /// The caller supplies a unit direction in the collider's rest frame.
    pub(crate) fn head_impact(&self, start: Vec3, dir: Vec3, radius: f64, limit: f64) -> Option<(f64, Vec3)> {
        self.sphere_impact(start, dir, radius, limit).filter(|(_, n)| n[1] < -1e-6)
    }

    pub(crate) fn sphere_impact(&self, start: Vec3, dir: Vec3, radius: f64, limit: f64) -> Option<(f64, Vec3)> {
        if matches!(self.kind, ShapeKind::Wedge | ShapeKind::CornerWedge) && radius > 0. {
            return self.polytope_impact(start, 0., dir, radius, limit).map(|(t, n, _)| (t, n));
        }
        if self.kind == ShapeKind::Block && radius > 0. {
            return self.box_impact(start, dir, radius, limit);
        }
        if self.kind == ShapeKind::Ball {
            return self.ball_impact(start, 0., dir, radius, limit).map(|(t, n, _)| (t, n));
        }
        if self.kind == ShapeKind::Cylinder && radius > 0. {
            if self.upright_cylinder() {
                return self.cylinder_impact(start, 0., dir, radius, limit).map(|(t, n, _)| (t, n));
            }
            // A sphere is rotation invariant. Swap local X (cylinder axis)
            // with Y for the upright solver, then undo both transforms.
            let swap = |[x, y, z]: Vec3| [y, x, z];
            let local = Self::from_half(ShapeKind::Cylinder, [0.; 3],
                [0., -1., 0., 1., 0., 0., 0., 0., 1.], self.half, false);
            let (t, n, _) = local.cylinder_impact(
                swap(self.to_local(start)), 0., swap(self.dir_to_local(dir)), radius, limit,
            )?;
            return Some((t, self.dir_to_world(swap(n))));
        }
        let mut t = 0.0;
        for _ in 0..20 {
            let position = std::array::from_fn(|k| start[k] + dir[k] * t);
            // Inflating by the remaining travel gives the surface gap.
            let probe = radius + (limit - t) + 1e-6;
            let (normal, depth) = self.sphere_contact(position, probe)?;
            let approach = -dot(dir, normal);
            if approach <= EPS { return None; }
            let gap = probe - depth - radius;
            if gap <= 1e-7 {
                return (t > 0.0 || gap >= -1e-6).then_some((t, normal));
            }
            // Convex shapes cannot be hit before the supporting plane.
            t += gap / approach;
            if t > limit { break; }
        }
        None
    }

    // The swept vertical segment can touch a face at an endpoint, an
    // edge anywhere along the segment, or a vertex. Check the supporting
    // plane of each candidate so hidden portions never produce impacts.
    fn polytope_impact(&self, bottom: Vec3, height: f64, dir: Vec3, radius: f64, limit: f64)
        -> Option<(f64, Vec3, f64)>
    {
        let origin = sub(bottom, self.center);
        let (planes, count) = self.planes();
        let planes = &planes[..count];
        for &(local, distance) in planes {
            let n = self.dir_to_world(local);
            let h = if n[1] < 0. { height } else { 0. };
            let gap = dot(origin, n) + h * n[1] - distance - radius;
            let approach = -dot(dir, n);
            if gap > approach.max(0.) * limit + 1e-10 { return None; }
            if approach <= EPS || gap < -1e-6 { continue; }
            let t = gap.max(0.) / approach;
            if t > limit { continue; }
            let mut point = std::array::from_fn(|i| origin[i] + t * dir[i] - radius * n[i]);
            point[1] += h;
            let q = self.dir_to_local(point);
            if planes.iter().all(|&(a, d)| dot(q, a) <= d + 1e-10) {
                return Some((t, n, bottom[1] + h));
            }
        }
        let [x, y, z] = self.half;
        // Shared base, then the upper edge of a wedge, then the two
        // remaining top corners. A corner wedge only has vertex 6 above.
        let mut vertices = [
            [-x,-y,-z], [x,-y,-z], [x,-y,z], [-x,-y,z],
            [-x,y,z], [x,y,z], [x,y,-z], [-x,y,-z],
        ];
        let (count, edges): (usize, &[(usize, usize)]) = match self.kind {
            ShapeKind::Block => (8, &[
                (0,1),(1,2),(2,3),(3,0),(4,5),(5,6),(6,7),(7,4),(0,7),(1,6),(2,5),(3,4),
            ]),
            ShapeKind::Wedge => (6, &[(0,1),(1,2),(2,3),(3,0),(0,4),(3,4),(1,5),(2,5),(4,5)]),
            ShapeKind::CornerWedge => {
                vertices[4] = vertices[6];
                (5, &[(0,1),(1,2),(2,3),(3,0),(0,4),(1,4),(2,4),(3,4)])
            }
            _ => unreachable!(),
        };
        for v in &mut vertices[..count] { *v = self.dir_to_world(*v); }
        let vertices = &vertices[..count];
        let supports = |a: Vec3, n: Vec3| vertices.iter().all(|&v| dot(sub(v, a), n) <= 1e-10);
        for &(i, j) in edges {
            let a = vertices[i];
            let edge = sub(vertices[j], a);
            let len = length(edge);
            if len <= EPS { continue; }
            let axis = scale(edge, 1. / len);
            let p = sub(origin, a);
            // A contact interior to both segments has a horizontal
            // normal perpendicular to the projected edge.
            let span = edge[0].hypot(edge[2]);
            if height > 0. && span > EPS {
                let mut n = [edge[2] / span, 0., -edge[0] / span];
                if dot(n, dir) > 0. { n = scale(n, -1.); }
                let approach = -dot(n, dir);
                let gap = dot(n, p) - radius;
                if approach > EPS && gap >= -1e-6 && gap <= limit * approach && supports(a, n) {
                    let t = gap.max(0.) / approach;
                    let u = ((p[0] + t * dir[0]) * edge[0] + (p[2] + t * dir[2]) * edge[2]) / (span * span);
                    let h = u * edge[1] - p[1] - t * dir[1];
                    if (0.0..=1.).contains(&u) && (0.0..=height).contains(&h) {
                        return Some((t, n, bottom[1] + h));
                    }
                }
            }
            let perpendicular = |v| sub(v, scale(axis, dot(v, axis)));
            for h in [0., height].into_iter().take(if height == 0. { 1 } else { 2 }) {
                let q = [p[0], p[1] + h, p[2]];
                let Some((t, n)) = Self::round_entry(perpendicular(q), perpendicular(dir), radius, limit) else { continue };
                if height > 0. && ((h == 0. && n[1] < -EPS) || (h > 0. && n[1] > EPS)) { continue; }
                let along = dot(q, axis) + t * dot(dir, axis);
                if (0.0..=len).contains(&along) && supports(a, n) {
                    return Some((t, n, bottom[1] + h));
                }
            }
        }
        for &v in vertices {
            if let Some((t, n, h)) = Self::point_impact(sub(origin, v), bottom[1], height, dir, radius, limit) {
                if supports(v, n) { return Some((t, n, h)); }
            }
        }
        None
    }

    // Between crossings of the six box planes, the nearest feature
    // stays fixed. Only coordinates outside its slabs contribute to
    // distance, so each interval has one line, circle or sphere test.
    fn box_impact(&self, start: Vec3, dir: Vec3, radius: f64, limit: f64) -> Option<(f64, Vec3)> {
        let p = self.to_local(start);
        let d = self.dir_to_local(dir);
        let mut cuts = [0.; 7];
        let mut count = 0;
        for i in 0..3 {
            if d[i] == 0. {
                if p[i].abs() >= self.half[i] + radius { return None; }
                continue;
            }
            for plane in [-self.half[i], self.half[i]] {
                let t = (plane - p[i]) / d[i];
                if t > 0. && t < limit {
                    cuts[count] = t;
                    count += 1;
                }
            }
        }
        cuts[..count].sort_unstable_by(f64::total_cmp);
        cuts[count] = limit;
        let mut lo = 0.;
        for &hi in &cuts[..=count] {
            let mid = lo + (hi - lo) * 0.5;
            let mut offset = [0.; 3];
            let mut velocity = [0.; 3];
            for i in 0..3 {
                let x = p[i] + mid * d[i];
                if x.abs() > self.half[i] {
                    offset[i] = p[i] + lo * d[i] - self.half[i].copysign(x);
                    velocity[i] = d[i];
                }
            }
            if let Some((dt, n)) = Self::round_entry(offset, velocity, radius, hi - lo) {
                return Some((lo + dt, self.dir_to_world(n)));
            }
            lo = hi;
        }
        None
    }

    fn round_entry(o: Vec3, d: Vec3, r: f64, limit: f64) -> Option<(f64, Vec3)> {
        let a = dot(d, d);
        let b = dot(o, d);
        if a == 0. || b >= 0. { return None; }
        let offset = cross(o, d);
        let squared = a * r * r;
        let disc = squared - dot(offset, offset);
        // A tangent has no inward velocity. Allow for rounding in
        // the squared offset so sliding past a ball cannot snag.
        if disc <= 8. * f64::EPSILON * squared { return None; }
        let t = (-b - disc.sqrt()) / a;
        if t > limit || (t < 0. && length(o) < r - 1e-6) { return None; }
        let t = t.max(0.);
        let n = normalize(std::array::from_fn(|i| o[i] + d[i] * t));
        (dot(n, d) < -EPS).then_some((t, n))
    }

    fn upright_cylinder(&self) -> bool {
        self.kind == ShapeKind::Cylinder
            && self.rotation[0].abs() < EPS && self.rotation[6].abs() < EPS
            && self.rotation[3].abs() == 1.
    }

    fn cylinder_impact(&self, bottom: Vec3, height: f64, dir: Vec3, radius: f64, limit: f64)
        -> Option<(f64, Vec3, f64)>
    {
        if dir[0] == 0. && dir[2] == 0. {
            return self.vertical_cylinder_impact(bottom, height, dir[1], radius, limit);
        }
        if dir[1] == 0. {
            return self.horizontal_cylinder_impact(bottom, height, dir, radius, limit);
        }
        let r = self.half[1].min(self.half[2]);
        let p = sub(bottom, self.center);
        let radial = [p[0], 0., p[2]];
        let lateral = [dir[0], 0., dir[2]];
        let low = -self.half[0] - height;
        let high = self.half[0];
        // Outside the infinite tube we must enter it first. If the axis
        // overlaps the cylinder at entry, this is already the exact hit.
        let mut t = 0.;
        if dot(radial, radial) >= (r + radius) * (r + radius) {
            let (entry, n) = Self::round_entry(radial, lateral, r + radius, limit)?;
            let y = p[1] + dir[1] * entry;
            if (low..=high).contains(&y) {
                return Some((entry, n, bottom[1] + (-y).clamp(0., height)));
            }
            t = entry;
        }
        // Reduce the vertical capsule to its bottom point by extending
        // the cylinder down by height. Advance towards the closest point
        // on its disk or rim without repeated capsule-axis searches.
        for _ in 0..32 {
            let x = p[0] + dir[0] * t;
            let y = p[1] + dir[1] * t;
            let z = p[2] + dir[2] * t;
            let rho = (x * x + z * z).sqrt();
            let dr = (rho - r).max(0.);
            let dy = y - y.clamp(low, high);
            let distance = (dr * dr + dy * dy).sqrt();
            if distance == 0. { return None; }
            let scale = if dr > 0. { dr / (rho * distance) } else { 0. };
            let n = [x * scale, dy / distance, z * scale];
            let approach = -dot(n, dir);
            if approach <= EPS { return None; }
            let gap = distance - radius;
            if gap <= 1e-12 {
                // Near a grazing rim, a tiny gap can still leave a
                // substantial time error. Refine until the normal velocity
                // resolves the crossing or reaches floating-point noise.
                if dr > 0. && dy != 0. && approach < 1e-4 {
                    if gap > 8. * f64::EPSILON * radius {
                        t += gap / approach;
                        if t > limit { return None; }
                        continue;
                    }
                    if approach < 1e-7 { return None; }
                }
                let axis = bottom[1] + (-y).clamp(0., height);
                return (t > 0. || gap >= -1e-6).then_some((t, n, axis));
            }
            t += gap / approach;
            if t > limit { return None; }
        }
        None
    }

    // For straight jumps and falls the radial distance is constant. The
    // leading endpoint reaches either the flat cap or its rounded rim.
    fn vertical_cylinder_impact(&self, bottom: Vec3, height: f64, dy: f64, radius: f64, limit: f64)
        -> Option<(f64, Vec3, f64)>
    {
        if dy.abs() <= EPS { return None; }
        let x = bottom[0] - self.center[0];
        let z = bottom[2] - self.center[2];
        let radial = (x * x + z * z).sqrt();
        let gap = (radial - self.half[1].min(self.half[2])).max(0.);
        if gap >= radius { return None; }
        let reach = ((radius - gap) * (radius + gap)).sqrt();
        let (y, plane) = if dy > 0. {
            (bottom[1] + height, self.minimum[1] - reach)
        } else {
            (bottom[1], self.maximum[1] + reach)
        };
        let t = (plane - y) / dy;
        if t < -1e-6 || t > limit { return None; }
        let scale = if gap > 0. { gap / (radius * radial) } else { 0. };
        Some((t.max(0.), [x * scale, -dy.signum() * reach / radius, z * scale], y))
    }

    // Horizontal motion keeps the gap between the two vertical intervals
    // constant. At the rim only the remaining radial reach can hit the disk.
    fn horizontal_cylinder_impact(&self, bottom: Vec3, height: f64, dir: Vec3, radius: f64, limit: f64)
        -> Option<(f64, Vec3, f64)>
    {
        let y = self.center[1].clamp(bottom[1], bottom[1] + height);
        let gap = y - y.clamp(self.minimum[1], self.maximum[1]);
        if gap.abs() >= radius { return None; }
        let reach = (radius * radius - gap * gap).sqrt();
        let r = self.half[1].min(self.half[2]) + reach;
        let p = [bottom[0] - self.center[0], 0., bottom[2] - self.center[2]];
        let (t, n) = Self::round_entry(p, dir, r, limit)?;
        let normal = [n[0] * reach / radius, gap / radius, n[2] * reach / radius];
        Some((t, normal, y))
    }

    // Expand the ball by the moving radius. The closest axis point is
    // either on the vertical side or one of the two hemispherical ends.
    fn ball_impact(&self, bottom: Vec3, height: f64, dir: Vec3, radius: f64, limit: f64)
        -> Option<(f64, Vec3, f64)>
    {
        let r = radius + self.half[0].min(self.half[1]).min(self.half[2]);
        Self::point_impact(sub(bottom, self.center), bottom[1], height, dir, r, limit)
    }

    fn point_impact(p: Vec3, base: f64, height: f64, dir: Vec3, r: f64, limit: f64)
        -> Option<(f64, Vec3, f64)>
    {
        let entry = |o, d| Self::round_entry(o, d, r, limit);
        if height == 0. {
            return entry(p, dir).map(|(t, n)| (t, n, base));
        }
        if let Some((t, n)) = entry([p[0], 0., p[2]], [dir[0], 0., dir[2]]) {
            let h = -(p[1] + dir[1] * t);
            if (0.0..=height).contains(&h) {
                return Some((t, n, base + h));
            }
        }
        // Ignore the inward halves: they lie inside the swept side.
        if p[1].max(p[1] + dir[1] * limit) >= 0. {
            if let Some((t, n)) = entry(p, dir) {
                if n[1] >= 0. { return Some((t, n, base)); }
            }
        }
        if p[1].min(p[1] + dir[1] * limit) + height <= 0. {
            let (t, n) = entry([p[0], p[1] + height, p[2]], dir)?;
            if n[1] <= 0. { return Some((t, n, base + height)); }
        }
        None
    }

    pub(crate) fn axis_contact(&self, mut p: Vec3, height: f64, radius: f64) -> Option<(Vec3, f64, f64)> {
        let probe = radius + height + 1e-6;
        let base = p[1];
        let (mut lo, mut hi) = (base, base + height);
        // Distance to a convex solid is convex along the capsule axis.
        // The vertical normal gives its derivative. A ball's closest
        // axis point is known directly; a flat face often takes one probe.
        p[1] = self.center[1].clamp(lo, hi);
        let mut contact = self.sphere_contact(p, probe)?;
        for iteration in 0..32 {
            let ny = contact.0[1];
            if ny.abs() < 1e-10 || self.kind == ShapeKind::Ball { break; }
            if ny > 0. { hi = p[1]; } else { lo = p[1]; }
            if hi - lo < 1e-9 { break; }
            p[1] = if iteration == 0 {
                if ny > 0. { lo } else { hi }
            } else {
                0.5 * (lo + hi)
            };
            contact = self.sphere_contact(p, probe)?;
        }
        let depth = contact.1 - (probe - radius);
        (depth > 0.).then_some((contact.0, depth, p[1]))
    }

    // For a horizontal cylinder, the closest point on a vertical segment
    // is always at the cylinder center's height, clamped to that segment.
    fn roller_impact(&self, bottom: Vec3, height: f64, dir: Vec3, radius: f64, limit: f64)
        -> Option<(f64, Vec3, f64)>
    {
        let cy = self.center[1];
        let low = bottom[1];
        let high = low + height;
        if dir[1] == 0. {
            let y = cy.clamp(low, high);
            return self.sphere_impact([bottom[0], y, bottom[2]], dir, radius, limit)
                .map(|(t, n)| (t, n, y));
        }
        // First try the infinite vertical line. Its projected velocity
        // is shorter than one, so convert the cast distance back to time.
        let lateral = [dir[0], 0., dir[2]];
        let speed = length(lateral);
        if speed > EPS {
            let origin = [bottom[0], cy, bottom[2]];
            if let Some((s, n)) = self.sphere_impact(origin, scale(lateral, 1. / speed), radius, limit * speed) {
                let t = s / speed;
                let y = cy - t * dir[1];
                if (low..=high).contains(&y) { return Some((t, n, y)); }
            }
        }
        // Only the exposed hemisphere of either endpoint can hit first.
        // The projection can already overlap when the jump starts.
        for (y, sign) in [(low, 1.), (high, -1.)] {
            if sign * (y - cy) < 0. && sign * (y + dir[1] * limit - cy) < 0. { continue; }
            let origin = [bottom[0], y, bottom[2]];
            if let Some((t, n)) = self.sphere_impact(origin, dir, radius, limit) {
                if sign * (y + dir[1] * t - cy) >= 0. { return Some((t, n, y)); }
            }
        }
        None
    }

    // Minimize squared distance from the vertical segment to a tilted
    // cylinder in local space. Its derivative along the segment is twice
    // the vertical component of the displacement from the nearest point.
    fn tilted_impact(&self, bottom: Vec3, height: f64, dir: Vec3, radius: f64, limit: f64)
        -> Option<(f64, Vec3, f64)>
    {
        let origin = self.to_local(bottom);
        let velocity = self.dir_to_local(dir);
        let up = self.dir_to_local([0., 1., 0.]);
        let half = self.half[0];
        let r = self.half[1].min(self.half[2]);
        let mut t = 0.;
        let mut h = (self.center[1] - bottom[1]).clamp(0., height);
        for _ in 0..40 {
            let mut lo = 0.;
            let mut hi = height;
            let mut tried_low = false;
            let mut tried_high = false;
            let mut offset = [0.; 3];
            for step in 0..56 {
                let [x, y, z] = std::array::from_fn(|i| origin[i] + velocity[i] * t + up[i] * h);
                let rho = (y * y + z * z).sqrt();
                let radial = if rho > r { (rho - r) / rho } else { 0. };
                offset = [x - x.clamp(-half, half), y * radial, z * radial];
                let slope = dot(offset, up);
                if slope.abs() < 1e-13 || step == 55 { break; }
                tried_low |= h == 0.;
                tried_high |= h == height;
                if slope > 0. { hi = h; } else { lo = h; }
                if hi - lo < 1e-12 { break; }
                // Newton step on the current face or rim. Bracket the
                // minimum across feature changes and flat sections.
                let mut curvature = if x.abs() > half { up[0] * up[0] } else { 0. };
                if rho > r {
                    let speed = (y * up[1] + z * up[2]) / rho;
                    curvature += radial * (up[1] * up[1] + up[2] * up[2])
                        + (1. - radial) * speed * speed;
                }
                let next = if curvature > 0. { h - slope / curvature } else { h };
                h = if step < 8 && next > lo && next < hi { next }
                    else if slope > 0. && lo == 0. && !tried_low { lo }
                    else if slope < 0. && hi == height && !tried_high { hi }
                    else { 0.5 * (lo + hi) };
            }
            let distance = length(offset);
            if distance == 0. { return None; }
            let normal = scale(offset, 1. / distance);
            let approach = -dot(normal, velocity);
            if approach <= EPS { return None; }
            let gap = distance - radius;
            if gap <= 8. * f64::EPSILON * radius || (gap <= 1e-12 && approach >= 1e-4) {
                if (t == 0. && gap < -1e-6) || approach < 1e-7 { return None; }
                return Some((t, self.dir_to_world(normal), bottom[1] + h));
            }
            t += gap / approach;
            if t > limit { return None; }
        }
        None
    }

    /// A horizontal contact normal fixes the entry time independently
    /// of altitude. Cast the entire vertical envelope, then restrict the
    /// contact interval to the capsule at that instant. This second cast
    /// also selects the correct lever arm on a tall face.
    pub(crate) fn arc_side(&self, bottom: Vec3, height: f64, linear: Vec3, bend: f64, radius: f64)
        -> Option<(f64, Vec3, f64)>
    {
        let horizontal = [linear[0], 0., linear[2]];
        let travel = length(horizontal);
        if travel <= EPS { return None; }
        let dir = scale(horizontal, 1. / travel);
        let peak = (-linear[1] / (2. * bend)).clamp(0., 1.);
        let extreme = (linear[1] + bend * peak) * peak;
        let low = (linear[1] + bend).min(0.).min(extreme);
        let high = (linear[1] + bend).max(0.).max(extreme);
        let mut origin = bottom;
        origin[1] += low;
        let (distance, normal, _) = self.capsule_impact(origin, height + high - low, dir, radius, travel)?;
        if normal[1].abs() > 1e-6 { return None; }
        let t = distance / travel;
        origin[1] = bottom[1] + (linear[1] + bend * t) * t;
        let (actual, normal, y) = self.capsule_impact(origin, height, dir, radius, travel)?;
        if normal[1].abs() > 1e-6 || (actual - distance).abs() > 1e-6 { return None; }
        Some((t, normal, y))
    }

    /// Cast a vertical capsule against a convex primitive. Return travel,
    /// outward normal and the initial height of the contacting axis point.
    pub(crate) fn capsule_impact(&self, bottom: Vec3, height: f64, dir: Vec3, radius: f64, limit: f64)
        -> Option<(f64, Vec3, f64)>
    {
        if self.kind == ShapeKind::Ball {
            return self.ball_impact(bottom, height, dir, radius, limit);
        }
        if self.upright_cylinder() && radius > 0. {
            return self.cylinder_impact(bottom, height, dir, radius, limit);
        }
        if height == 0. {
            return self.sphere_impact(bottom, dir, radius, limit).map(|(t, n)| (t, n, bottom[1]));
        }
        if self.kind == ShapeKind::Block && radius > 0.
            && self.rotation[1] == 0. && self.rotation[7] == 0.
        {
            // A vertical face may touch a whole interval of the capsule.
            // Choose the point nearest the box center, not the first edge:
            // the lever arm determines spin on moving panels.
            let mut extended = *self;
            extended.half[1] += 0.5 * height;
            let center = [bottom[0], bottom[1] + 0.5 * height, bottom[2]];
            let (t, normal) = extended.box_impact(center, dir, radius, limit)?;
            let y = (self.center[1] - dir[1] * t).clamp(bottom[1], bottom[1] + height);
            return Some((t, normal, y));
        }
        if !matches!(self.kind, ShapeKind::Cylinder | ShapeKind::Capsule) && radius > 0. {
            return self.polytope_impact(bottom, height, dir, radius, limit);
        }
        if self.kind == ShapeKind::Cylinder && radius > 0. {
            if self.rotation[3] == 0. {
                return self.roller_impact(bottom, height, dir, radius, limit);
            }
            return self.tilted_impact(bottom, height, dir, radius, limit);
        }
        let mut t = 0.;
        for _ in 0..20 {
            let p = std::array::from_fn(|i| bottom[i] + t * dir[i]);
            let probe = radius + (limit - t) + 1e-6;
            let (normal, depth, y) = self.axis_contact(p, height, probe)?;
            let approach = -dot(dir, normal);
            if approach <= EPS { return None; }
            let gap = probe - depth - radius;
            if gap <= 1e-7 {
                return (t > 0. || gap >= -1e-6).then_some((t, normal, y - t * dir[1]));
            }
            t += gap / approach;
            if t > limit { break; }
        }
        None
    }

    pub(crate) fn new(kind: ShapeKind, center: Vec3, rotation: [f64; 9], size: Vec3, climbable: bool) -> Option<Self> {
        if !center.iter().chain(rotation.iter()).chain(size.iter()).all(|v| v.is_finite())
            || size.iter().any(|v| *v <= 0.0)
        {
            return None;
        }
        Some(Self::from_half(kind, center, rotation, scale(size, 0.5), climbable))
    }

    /// The collider `new` makes for a size of twice `half` (no validation:
    /// `half` must come from a collider `new` made).
    pub(crate) fn from_half(kind: ShapeKind, center: Vec3, rotation: [f64; 9], half: Vec3, climbable: bool) -> Self {
        // Bound the physical shape, not the enclosing rotated Size box.
        if matches!(kind, ShapeKind::Wedge | ShapeKind::CornerWedge) {
            // Project the rectangular base and the upper edge (wedge)
            // or single upper vertex (corner wedge) onto each world axis.
            // Their union need not be symmetric about the part's pivot.
            let mut minimum = center;
            let mut maximum = center;
            for i in 0..3 {
                let x = rotation[3 * i] * half[0];
                let y = rotation[3 * i + 1] * half[1];
                let z = rotation[3 * i + 2] * half[2];
                let base = x.abs() + z.abs();
                let (top_min, top_max) = if kind == ShapeKind::Wedge {
                    (y + z - x.abs(), y + z + x.abs())
                } else {
                    (x + y - z, x + y - z)
                };
                minimum[i] += (-y - base).min(top_min);
                maximum[i] += (-y + base).max(top_max);
            }
            return Self { kind, center, rotation, half, minimum, maximum, climbable, source:[0;6] };
        }
        // A cylinder projects to its axial segment plus the projected disk.
        let extent: Vec3 = match kind {
            ShapeKind::Ball => [half[0].min(half[1]).min(half[2]); 3],
            ShapeKind::Capsule => {
                let (cap, span) = crate::rust_host::geometry::part_mass_properties::capsule_dimensions(scale(half, 2.));
                std::array::from_fn(|i| {
                    let row = i * 3;
                    let y = rotation[row + 1];
                    y.abs() * span + length([rotation[row] * half[0], y * cap, rotation[row + 2] * half[2]])
                })
            }
            ShapeKind::Cylinder => {
                let radius = half[1].min(half[2]);
                std::array::from_fn(|i| {
                    let row = i * 3;
                    let y = rotation[row + 1];
                    let z = rotation[row + 2];
                    rotation[row].abs() * half[0] + radius * (y * y + z * z).sqrt()
                })
            }
            _ => std::array::from_fn(|i| (0..3).map(|j| rotation[i * 3 + j].abs() * half[j]).sum()),
        };
        Self {
            kind,
            center,
            rotation,
            half,
            minimum: sub(center, extent),
            maximum: std::array::from_fn(|i| center[i] + extent[i]),
            climbable,
            source: [0;6],
        }
    }

    /// An unrotated box (Terrain extent, tests, legacy surfaces).
    pub(crate) fn from_aabb(bounds: Aabb) -> Option<Self> {
        let size = std::array::from_fn(|i| bounds.maximum[i] - bounds.minimum[i]);
        let center = std::array::from_fn(|i| (bounds.maximum[i] + bounds.minimum[i]) / 2.0);
        Self::new(ShapeKind::Block, center, rove_client_core::physics::IDENTITY_ROTATION, size, false)
    }

    pub(crate) fn aabb(&self) -> Option<Aabb> {
        Aabb::new(self.minimum, self.maximum).ok()
    }

    fn to_local(&self, p: Vec3) -> Vec3 {
        let d = sub(p, self.center);
        let r = &self.rotation;
        [
            r[0] * d[0] + r[3] * d[1] + r[6] * d[2],
            r[1] * d[0] + r[4] * d[1] + r[7] * d[2],
            r[2] * d[0] + r[5] * d[1] + r[8] * d[2],
        ]
    }
    fn dir_to_local(&self, d: Vec3) -> Vec3 {
        let r = &self.rotation;
        [
            r[0] * d[0] + r[3] * d[1] + r[6] * d[2],
            r[1] * d[0] + r[4] * d[1] + r[7] * d[2],
            r[2] * d[0] + r[5] * d[1] + r[8] * d[2],
        ]
    }
    fn dir_to_world(&self, d: Vec3) -> Vec3 {
        let r = &self.rotation;
        [
            r[0] * d[0] + r[1] * d[1] + r[2] * d[2],
            r[3] * d[0] + r[4] * d[1] + r[5] * d[2],
            r[6] * d[0] + r[7] * d[1] + r[8] * d[2],
        ]
    }

    /// Local half-space planes `n . x <= d` of a polytope shape (unit normals).
    fn planes(&self) -> ([(Vec3, f64); 8], usize) {
        let [hx, hy, hz] = self.half;
        let mut out = [([0.0; 3], 0.0); 8];
        let base = [
            ([1.0, 0.0, 0.0], hx),
            ([-1.0, 0.0, 0.0], hx),
            ([0.0, 1.0, 0.0], hy),
            ([0.0, -1.0, 0.0], hy),
            ([0.0, 0.0, 1.0], hz),
            ([0.0, 0.0, -1.0], hz),
        ];
        out[..6].copy_from_slice(&base);
        let mut n = 6;
        match self.kind {
            ShapeKind::Wedge => {
                // y*hz - z*hy <= 0
                out[n] = (normalize([0.0, hz, -hy]), 0.0);
                n += 1;
            }
            ShapeKind::CornerWedge => {
                // y*hx - x*hy <= 0 and y*hz + z*hy <= 0
                out[n] = (normalize([-hy, hx, 0.0]), 0.0);
                out[n + 1] = (normalize([0.0, hz, hy]), 0.0);
                n += 2;
            }
            _ => {}
        }
        (out, n)
    }

    /// Split a vertical scan wherever its entering wedge face changes.
    /// Retain shallow faces too: they can hide another rung behind the wedge.
    pub(crate) fn wedge_scan(&self, origin: Vec3, dir: Vec3, reach: f64,
        mut cut: impl FnMut(f64) -> bool) -> bool {
        let start = self.to_local([origin[0],self.center[1],origin[2]]);
        let ray = self.dir_to_local(dir);
        let up = self.dir_to_local([0.,1.,0.]);
        let (planes,n) = self.planes();
        // Each half-space becomes a*t + b*y <= d, where y is launch
        // height relative to the center and t is distance along the ray.
        let constraints = planes.map(|(normal,d)|
            (dot(normal,ray),dot(normal,up),d-dot(normal,start)));
        'faces: for (i,&(a,b,d)) in constraints[..n].iter().enumerate() {
            if a >= -EPS { continue; }
            let t = d/a;
            let slope = -b/a;
            let (mut lo,mut hi) = (f64::NEG_INFINITY,f64::INFINITY);
            for (j,&(u,v,w)) in constraints[..n].iter().enumerate() {
                if i == j { continue; }
                let k = v+u*slope;
                let limit = w-u*t;
                if k.abs() < 1e-12 {
                    if limit < -EPS { continue 'faces; }
                } else if k > 0. {
                    hi = hi.min(limit/k);
                } else {
                    lo = lo.max(limit/k);
                }
            }
            if slope.abs() < 1e-12 {
                if !(0. ..=reach).contains(&t) { continue; }
            } else {
                let start = -t/slope;
                let end = (reach-t)/slope;
                lo = lo.max(start.min(end));
                hi = hi.min(start.max(end));
            }
            if lo < hi && (!cut(self.center[1]+lo) || !cut(self.center[1]+hi)) {
                return false;
            }
        }
        true
    }

    /// First hit of the ray `origin + t*dir` (unit `dir`) with `0 <= t <= max`.
    /// A ray starting inside the shape does not hit it (as Roblox raycasts).
    pub(crate) fn raycast(&self, origin: Vec3, dir: Vec3, max: f64) -> Option<(f64, Vec3)> {
        let o = self.to_local(origin);
        let d = self.dir_to_local(dir);
        let local = match self.kind {
            ShapeKind::Capsule => crate::rust_host::geometry::ray_capsule(o, d, self.half, max)
                .filter(|(_, normal)| dot(*normal, d) <= 0.),
            ShapeKind::Block | ShapeKind::Wedge | ShapeKind::CornerWedge => {
                let (planes, n) = self.planes();
                let mut t_in = f64::NEG_INFINITY;
                let mut t_out = f64::INFINITY;
                let mut normal = [0.0; 3];
                for &(pn, pd) in &planes[..n] {
                    let denom = dot(pn, d);
                    let dist = pd - dot(pn, o);
                    if denom.abs() < EPS {
                        // A ray on a shared triangle edge can round a few
                        // ulps outside both adjacent wedge clip planes.
                        if dist < 0. && dist < -16. * f64::EPSILON * (pd.abs() + length(o)).min(1e5) {
                            return None;
                        }
                        continue;
                    }
                    let t = dist / denom;
                    if denom < 0.0 {
                        if t > t_in {
                            t_in = t;
                            normal = pn;
                        }
                    } else if t < t_out {
                        t_out = t;
                    }
                    if t_in > t_out {
                        return None;
                    }
                }
                (t_in >= 0.0 && t_in <= max).then_some((t_in, normal))
            }
            ShapeKind::Ball => {
                let r = self.half[0].min(self.half[1]).min(self.half[2]);
                let b = dot(o, d);
                let c = dot(o, o) - r * r;
                if c < 0.0 {
                    return None;
                }
                // Squaring the distance along a long ray can round away
                // the entire radius. Use the perpendicular offset instead.
                let a = dot(d, d);
                let offset = cross(o, d);
                let disc = a * r * r - dot(offset, offset);
                if disc < 0.0 || a == 0.0 {
                    return None;
                }
                let t = (-b - disc.sqrt()) / a;
                (t >= 0.0 && t <= max).then(|| (t, normalize([o[0] + d[0] * t, o[1] + d[1] * t, o[2] + d[2] * t])))
            }
            ShapeKind::Cylinder => {
                let r = self.half[1].min(self.half[2]);
                let hx = self.half[0];
                let inside = o[0].abs() <= hx && o[1] * o[1] + o[2] * o[2] <= r * r;
                if inside {
                    return None;
                }
                let mut best: Option<(f64, Vec3)> = None;
                // Side.
                let a = d[1] * d[1] + d[2] * d[2];
                // a is squared speed, not speed. Even a shallow approach
                // can reach the wall before passing the far cap.
                if a > EPS * EPS {
                    let b = o[1] * d[1] + o[2] * d[2];
                    let offset = o[1] * d[2] - o[2] * d[1];
                    let disc = a * r * r - offset * offset;
                    if disc >= 0.0 {
                        let t = (-b - disc.sqrt()) / a;
                        let x = o[0] + d[0] * t;
                        if t >= 0.0 && x.abs() <= hx {
                            best = Some((t, normalize([0.0, o[1] + d[1] * t, o[2] + d[2] * t])));
                        }
                    }
                }
                // Caps.
                if d[0].abs() > EPS {
                    for sign in [1.0, -1.0] {
                        let t = (sign * hx - o[0]) / d[0];
                        let y = o[1] + d[1] * t;
                        let z = o[2] + d[2] * t;
                        if t >= 0.0 && y * y + z * z <= r * r && best.is_none_or(|(bt, _)| t < bt) && o[0] * sign > hx {
                            best = Some((t, [sign, 0.0, 0.0]));
                        }
                    }
                }
                best.filter(|(t, _)| *t <= max)
            }
        }?;
        Some((local.0, self.dir_to_world(local.1)))
    }

    /// Push-out of a sphere (world center, radius) from this shape, if they overlap.
    pub(crate) fn sphere_contact(&self, center: Vec3, radius: f64) -> Option<(Vec3, f64)> {
        let (normal, distance) = self.surface_distance(center, radius)?;
        Some((normal, radius - distance))
    }

    // Signed distance, negative inside. Keep it separate from the probe
    // radius so a long sweep doesn't lose precision near a tangent.
    fn surface_distance(&self, center: Vec3, radius: f64) -> Option<(Vec3, f64)> {
        if self.kind == ShapeKind::Capsule {
            let hit = crate::rust_host::frame_phases::local_physics::primitive_surface_distance(
                sub(center, self.center), &self.rotation, self.half, 5,
            );
            return (hit.1 < radius).then_some(hit);
        }
        let p = self.to_local(center);
        let (normal, distance) = match self.kind {
            ShapeKind::Ball => {
                let r = self.half[0].min(self.half[1]).min(self.half[2]);
                let l = length(p);
                let distance = l - r;
                if distance >= radius {
                    return None;
                }
                (if l > EPS { scale(p, 1.0 / l) } else { [0.0, 1.0, 0.0] }, distance)
            }
            ShapeKind::Cylinder => {
                let r = self.half[1].min(self.half[2]);
                let hx = self.half[0];
                let radial = (p[1] * p[1] + p[2] * p[2]).sqrt();
                let radial_dir = if radial > EPS { [0.0, p[1] / radial, p[2] / radial] } else { [0.0, 1.0, 0.0] };
                if p[0].abs() <= hx && radial <= r {
                    // Inside: leave through the nearer of the caps and the side.
                    let cap = hx - p[0].abs();
                    let side = r - radial;
                    if cap < side {
                        ([p[0].signum(), 0.0, 0.0], -cap)
                    } else {
                        (radial_dir, -side)
                    }
                } else {
                    let cx = p[0].clamp(-hx, hx);
                    let cr = radial.min(r);
                    let q = [cx, radial_dir[1] * cr, radial_dir[2] * cr];
                    let d = sub(p, q);
                    let l = length(d);
                    if l >= radius {
                        return None;
                    }
                    (if l > EPS { scale(d, 1.0 / l) } else { radial_dir }, l)
                }
            }
            _ => {
                let (planes, n) = self.planes();
                let planes = &planes[..n];
                let mut max_sep = f64::NEG_INFINITY;
                let mut max_plane = 0;
                for (i, &(pn, pd)) in planes.iter().enumerate() {
                    let sep = dot(pn, p) - pd;
                    if sep > max_sep {
                        max_sep = sep;
                        max_plane = i;
                    }
                }
                if max_sep >= radius {
                    return None;
                }
                if max_sep <= 0.0 {
                    // Inside: the nearest face (redundant planes are never nearer).
                    (planes[max_plane].0, max_sep)
                } else {
                    // The closest point on a box separates by coordinate.
                    // Avoid enumerating plane pairs and triples per probe.
                    let q = if self.kind == ShapeKind::Block {
                        std::array::from_fn(|i| p[i].clamp(-self.half[i], self.half[i]))
                    } else {
                        closest_point_polytope(planes, p)?
                    };
                    let d = sub(p, q);
                    let l = length(d);
                    if l >= radius {
                        return None;
                    }
                    (if l > EPS { scale(d, 1.0 / l) } else { planes[max_plane].0 }, l)
                }
            }
        };
        Some((self.dir_to_world(normal), distance))
    }

    /// Whether a world point is inside the solid.
    pub(crate) fn contains(&self, point: Vec3) -> bool {
        let p = self.to_local(point);
        match self.kind {
            ShapeKind::Ball => length(p) <= self.half[0].min(self.half[1]).min(self.half[2]),
            ShapeKind::Capsule => {
                let (cap, span) = crate::rust_host::geometry::part_mass_properties::capsule_dimensions(scale(self.half, 2.));
                let q = [p[0] / self.half[0], (p[1].abs() - span).max(0.) / cap, p[2] / self.half[2]];
                dot(q, q) <= 1.
            }
            ShapeKind::Cylinder => {
                let r = self.half[1].min(self.half[2]);
                p[0].abs() <= self.half[0] && p[1] * p[1] + p[2] * p[2] <= r * r
            }
            _ => {
                let (planes, n) = self.planes();
                planes[..n].iter().all(|&(pn, pd)| dot(pn, p) <= pd + 1e-9)
            }
        }
    }
}

/// The point of the convex region `{x : n.x <= d}` nearest to `p` (p outside),
/// from its faces, edges and vertices.
fn closest_point_polytope(planes: &[(Vec3, f64)], p: Vec3) -> Option<Vec3> {
    let feasible = |q: Vec3| planes.iter().all(|&(n, d)| dot(n, q) <= d + 1e-7);
    let mut best: Option<(f64, Vec3)> = None;
    let mut consider = |q: Vec3| {
        if q.iter().all(|v| v.is_finite()) && feasible(q) {
            let l = dot(sub(p, q), sub(p, q));
            if best.is_none_or(|(bl, _)| l < bl) {
                best = Some((l, q));
            }
        }
    };
    let n = planes.len();
    for i in 0..n {
        let (ni, di) = planes[i];
        let s = dot(ni, p) - di;
        if s > 0.0 {
            consider(sub(p, scale(ni, s)));
        }
    }
    for i in 0..n {
        for j in (i + 1)..n {
            let (ni, di) = planes[i];
            let (nj, dj) = planes[j];
            let dir = cross(ni, nj);
            let dd = dot(dir, dir);
            if dd < 1e-12 {
                continue;
            }
            // A point on both planes: x0 = ((di nj - dj ni) x dir) / |dir|^2 ... solved as below.
            let x0 = scale(
                cross(
                    [di * nj[0] - dj * ni[0], di * nj[1] - dj * ni[1], di * nj[2] - dj * ni[2]],
                    dir,
                ),
                1.0 / dd,
            );
            let t = dot(sub(p, x0), dir) / dd;
            consider([x0[0] + dir[0] * t, x0[1] + dir[1] * t, x0[2] + dir[2] * t]);
            for k in (j + 1)..n {
                let (nk, dk) = planes[k];
                let det = dot(ni, cross(nj, nk));
                if det.abs() < 1e-12 {
                    continue;
                }
                let v = [
                    (di * cross(nj, nk)[0] + dj * cross(nk, ni)[0] + dk * cross(ni, nj)[0]) / det,
                    (di * cross(nj, nk)[1] + dj * cross(nk, ni)[1] + dk * cross(ni, nj)[1]) / det,
                    (di * cross(nj, nk)[2] + dj * cross(nk, ni)[2] + dk * cross(ni, nj)[2]) / det,
                ];
                consider(v);
            }
        }
    }
    best.map(|(_, q)| q)
}

const CELL: f64 = 16.0;
const CELL_LIMIT: i32 = 1_000_000_000;
/// Colliders covering more cells than this go to the always-checked list.
const MAX_CELLS_PER_COLLIDER: i64 = 256;

/// Static colliders with a uniform XZ grid index.
///
/// The grid is stored flat: the occupied cells sorted by (x, z), each with the
/// start of its run in `cell_items` (collider indices, ascending in each cell).
/// Cell keys cost 2, 4 or 8 bytes, offsets 0 or 4 bytes and entries 4 bytes.
#[derive(Debug, Default)]
pub(crate) struct CollisionWorld {
    pub(crate) floor_grids: Vec<crate::rust_host::geometry::FloorGrid>,
    // Kept out of solid queries, but replaced atomically with the terrain.
    pub(crate) water: Option<std::sync::Arc<CollisionWorld>>,
    pub(crate) pools: Vec<crate::rust_host::geometry::terrain_voxels::water::PoolMesh>,
    colliders: Vec<Collider>,
    /// Only scenes with a scope above u16 need extra identity storage.
    support_high: Box<[u16]>,
    cell_keys: Vec<(i32, i32)>,
    packed: Vec<u32>,
    /// Optional per-X boundaries when cheaper than repeated full-grid searches.
    columns: Vec<u32>,
    rows: Vec<u16>,
    base: (i32, i32),
    /// Nonzero for a row-major rectangle indexed directly by (x, z).
    depth: usize,
    /// Inclusive bounds of indexed parts only. Large parts are tested separately.
    grid_bounds: [i32; 4],
    /// Run boundaries, or just the end sentinel when every cell has one item.
    cell_starts: Vec<u32>,
    cell_items: Vec<u32>,
    large: Vec<u32>,
}

#[test]
fn support_keys_fit_existing_collision_layout_and_keep_large_scopes() {
    assert_eq!(std::mem::size_of::<Collider>(),176);
    let bounds = Aabb::new([0.;3],[1.;3]).unwrap();
    let mut scene = CollisionWorld::from_aabbs(&[bounds,bounds]);
    let small = (1u64<<48)-1;
    scene.set_support_key(0,small);
    assert!(scene.support_high.is_empty());
    assert_eq!(scene.support_key(0),small);
    assert_eq!(scene.support_key(1),0);
    scene.set_support_key(1,u64::MAX);
    assert_eq!(scene.support_key(1),u64::MAX);
    assert_eq!(scene.support_key(0),small);
    scene.set_support_key(1,7);
    assert_eq!(scene.support_key(1),7);
}

fn cell_of(v: f64) -> i64 {
    (v / CELL).floor().clamp(-f64::from(CELL_LIMIT), f64::from(CELL_LIMIT)) as i64
}

fn grid_span(c: &Collider) -> (i64, i64, i64, i64) {
    (cell_of(c.minimum[0]), cell_of(c.maximum[0]), cell_of(c.minimum[2]), cell_of(c.maximum[2]))
}

impl CollisionWorld {
    pub(crate) fn set_support_key(&mut self, index: u32, key: u64) {
        let high = (key >> 48) as u16;
        if high != 0 && self.support_high.is_empty() {
            self.support_high = vec![0;self.len()].into_boxed_slice();
        }
        if !self.support_high.is_empty() { self.support_high[index as usize] = high; }
        self.colliders[index as usize].source.copy_from_slice(&key.to_le_bytes()[..6]);
    }

    pub(crate) fn support_key(&self, index: u32) -> u64 {
        let mut bytes = [0;8];
        bytes[..6].copy_from_slice(&self.collider(index).source);
        if let Some(high) = self.support_high.get(index as usize) {
            bytes[6..].copy_from_slice(&high.to_le_bytes());
        }
        u64::from_le_bytes(bytes)
    }

    // Different terrain sources can contribute overlapping runs. Subtract
    // earlier original boxes (not their fragments) from each later one,
    // once at build time, so the swimmer and rewind both see disjoint runs.
    pub(crate) fn disjoint_water(self) -> Self {
        let mut nearby = Vec::new();
        let mut pieces = Vec::new();
        let mut next = Vec::new();
        let mut result = Vec::new();
        let mut budget = 1_048_576usize;
        for (index, tank) in self.colliders.iter().enumerate() {
            self.query(tank.minimum, tank.maximum, &mut nearby);
            if nearby.len() > budget { return self; }
            budget -= nearby.len();
            pieces.clear();
            pieces.push((tank.minimum, tank.maximum));
            for &id in &nearby {
                if id as usize >= index { continue; }
                let other = self.collider(id);
                let overlaps = |a: Vec3, b: Vec3| (0..3).all(|i|
                    a[i] < other.maximum[i] && b[i] > other.minimum[i]);
                if !overlaps(tank.minimum, tank.maximum) { continue; }
                // Keep the original index intact on pathological fragmentation.
                if pieces.len() > budget { return self; }
                budget -= pieces.len();
                for (mut a, mut b) in pieces.drain(..) {
                    if !overlaps(a,b) {
                        next.push((a,b));
                        continue;
                    }
                    for i in 0..3 {
                        if a[i] < other.minimum[i] {
                            let mut end = b;
                            end[i] = other.minimum[i];
                            next.push((a,end));
                            a[i] = end[i];
                        }
                        if b[i] > other.maximum[i] {
                            let mut start = a;
                            start[i] = other.maximum[i];
                            next.push((start,b));
                            b[i] = start[i];
                        }
                    }
                }
                std::mem::swap(&mut pieces, &mut next);
                if pieces.is_empty() { break; }
            }
            let retained = if result.is_empty() { index } else { result.len() };
            if retained + pieces.len() > 65_536 { return self; }
            if pieces.as_slice() == [(tank.minimum, tank.maximum)] {
                if !result.is_empty() { result.push(*tank); }
                continue;
            }
            if result.is_empty() { result.extend_from_slice(&self.colliders[..index]); }
            for &(a,b) in &pieces {
                let Some(piece) = Aabb::new(a,b).ok().and_then(Collider::from_aabb) else {
                    return self;
                };
                result.push(piece);
            }
        }
        if result.is_empty() { self } else { Self::new(result) }
    }

    pub(crate) fn water_shell_fraction(&self, lo: Vec3, hi: Vec3) -> f64 {
        self.pools.iter().filter(|pool| pool.overlaps(lo,hi))
            .map(|pool| pool.fraction(lo,hi)).sum::<f64>().clamp(0.,1.)
    }

    /// Called on the isolated water index, never the solid scene.
    /// Returns the total wet fraction and whether any of it came from
    /// a mesh. A dry mesh elsewhere must not change the local tank solver.
    pub(crate) fn water_fraction(&self, center: Vec3, half: Vec3, scratch: &mut Vec<u32>) -> (f64, bool) {
        let lo = [0,1,2].map(|i| center[i] - half[i]);
        let hi = [0,1,2].map(|i| center[i] + half[i]);
        let pools = self.water_shell_fraction(lo,hi);
        self.query(lo, hi, scratch);
        if pools >= 1. { return (1., true); }
        // Grid runs are disjoint from one another but may lie inside a
        // sloped shell. Count only the part not already in the shell.
        let tanks = scratch.iter().map(|&index| {
            let c = self.collider(index);
            let start = [0,1,2].map(|i| lo[i].max(c.minimum[i]));
            let end = [0,1,2].map(|i| hi[i].min(c.maximum[i]));
            let fraction = (0..3).map(|i| {
                (end[i]-start[i]).max(0.) / (2. * half[i])
            }).product::<f64>();
            if pools == 0. || fraction == 0. { return fraction; }
            fraction * (1. - self.water_shell_fraction(start,end))
        }).sum::<f64>();
        ((pools + tanks).min(1.), pools > 0.)
    }

    /// A small set already culled by a simulation's own broad phase. Keep
    /// the allocation for nearby queries without building another grid.
    pub(crate) fn local_set(&mut self) -> &mut Vec<Collider> {
        debug_assert!(self.cell_starts.is_empty() && self.large.is_empty());
        self.colliders.clear();
        &mut self.colliders
    }

    pub(crate) fn new(colliders: Vec<Collider>) -> Self {
        let mut world = Self { colliders, ..Self::default() };
        let (mut left, mut right, mut back, mut front) = (i64::MAX, i64::MIN, i64::MAX, i64::MIN);
        let mut total = 0usize;
        for (index, c) in world.colliders.iter().enumerate() {
            let (x0, x1, z0, z1) = grid_span(c);
            let count = (x1 - x0 + 1).saturating_mul(z1 - z0 + 1);
            if count > MAX_CELLS_PER_COLLIDER || x0 < i32::MIN as i64 || x1 > i32::MAX as i64 || z0 < i32::MIN as i64 || z1 > i32::MAX as i64 {
                world.large.push(index as u32);
                continue;
            }
            total += count as usize;
            left = left.min(x0);
            right = right.max(x1);
            back = back.min(z0);
            front = front.max(z1);
        }
        if total == 0 {
            world.large.shrink_to_fit();
            world.cell_starts.push(0);
            return world;
        }
        let area = (right - left + 1).saturating_mul(front - back + 1);
        world.grid_bounds = [left as i32, right as i32, back as i32, front as i32];
        // A compact scene can count directly into the final offsets.
        // Never allocate the bounding rectangle of a sparse world.
        world.large.shrink_to_fit();
        if total >= 128 && area <= total as i64 {
            world.build_dense(left, back, front - back + 1, area as usize);
        } else if right - left <= u16::MAX as i64 && front - back <= u16::MAX as i64 {
            // Pack relative cells above the collider ID. Numeric order is
            // exactly (x, z, id), with no truncation of world coordinates.
            world.base = (left as i32, back as i32);
            let width = (right - left + 1) as usize;
            world.build_sparse::<_, true>(total, width,
                |x, z, id| ((x - left) as u64) << 48 | ((z - back) as u64) << 32 | id as u64,
                |entry| (((left + (entry >> 48) as i64) as i32,
                    (back + (entry >> 32) as u16 as i64) as i32), entry as u32));
        } else {
            world.build_sparse::<_, false>(total, 0, |x, z, id| ((x as i32, z as i32), id), |entry| entry);
        }
        world
    }

    fn build_sparse<T: Ord + Copy, const PACKED: bool>(&mut self, total: usize, width: usize,
        pack: impl Fn(i64, i64, u32) -> T, unpack: impl Fn(T) -> ((i32, i32), u32)) {
        let mut entries = Vec::with_capacity(total);
        let mut large = self.large.iter().copied().peekable();
        for (index, c) in self.colliders.iter().enumerate() {
            if large.next_if_eq(&(index as u32)).is_some() { continue; }
            let (x0, x1, z0, z1) = grid_span(c);
            for x in x0..=x1 {
                for z in z0..=z1 {
                    entries.push(pack(x, z, index as u32));
                }
            }
        }
        // Stable order inside a cell is the collider order, as pushing did.
        entries.sort_unstable();
        self.cell_items.reserve_exact(total);
        // Count distinct cells only when columns could pay for themselves.
        // Write rows directly instead of holding two key formats at once.
        let by_column = PACKED && width + 1 <= total / 32 && {
            let cells = 1 + entries.windows(2).filter(|pair| unpack(pair[0]).0 != unpack(pair[1]).0).count();
            if width + 1 <= cells / 32 {
                self.columns.reserve_exact(width + 1);
                self.rows.reserve_exact(cells);
                true
            } else {
                false
            }
        };
        let mut last = None;
        for (k, entry) in entries.into_iter().enumerate() {
            let (cell, index) = unpack(entry);
            if last != Some(cell) {
                last = Some(cell);
                if by_column {
                    let x = (cell.0 - self.base.0) as usize;
                    if self.columns.len() <= x {
                        self.columns.resize(x + 1, self.rows.len() as u32);
                    }
                    self.rows.push((cell.1 - self.base.1) as u16);
                } else if PACKED {
                    self.packed.push(((cell.0 - self.base.0) as u32) << 16 | (cell.1 - self.base.1) as u32);
                } else {
                    self.cell_keys.push(cell);
                }
                if !self.cell_starts.is_empty() {
                    self.cell_starts.push(k as u32);
                }
            } else if self.cell_starts.is_empty() {
                // Until the first shared cell, offsets are the identity.
                // Avoid allocating and writing them for isolated parts.
                self.cell_starts.extend(0..k as u32);
            }
            self.cell_items.push(index);
        }
        self.cell_starts.push(total as u32);
        if by_column { self.columns.push(self.rows.len() as u32); }
        self.packed.shrink_to_fit();
        self.cell_keys.shrink_to_fit();
        self.cell_starts.shrink_to_fit();
    }

    fn build_dense(&mut self, left: i64, back: i64, depth: i64, area: usize) {
        let visit = |emit: &mut dyn FnMut(usize, u32)| {
            let mut large = self.large.iter().copied().peekable();
            for (index, c) in self.colliders.iter().enumerate() {
                if large.next_if_eq(&(index as u32)).is_some() { continue; }
                let (x0, x1, z0, z1) = grid_span(c);
                for x in x0..=x1 {
                    let base = (x - left) * depth - back;
                    for z in z0..=z1 {
                        emit((base + z) as usize, index as u32);
                    }
                }
            }
        };
        let starts = &mut self.cell_starts;
        starts.resize(area + 1, 0);
        visit(&mut |cell, _| starts[cell] += 1);
        let mut total = 0;
        let mut occupied = 0;
        for count in &mut starts[..area] {
            let n = *count;
            occupied += usize::from(n != 0);
            *count = total;
            total += n;
        }
        self.cell_items.resize(total as usize, 0);
        visit(&mut |cell, id| {
            self.cell_items[starts[cell] as usize] = id;
            starts[cell] += 1;
        });
        // Keep empty offsets only if they cost no more than explicit
        // coordinates. The write cursors already hold exclusive ends.
        // Very crowded cells spend most of their time filtering parts.
        // Keep the compact sorted path there instead of paying for a
        // rectangle to avoid searches over an already small key set.
        if area <= occupied * 3 && total as usize <= occupied * 64 {
            self.base = (left as i32, back as i32);
            self.depth = depth as usize;
            starts.copy_within(..area, 1);
            starts[0] = 0;
            return;
        }
        // Cursors now mark run ends. Compact occupied cells in place
        // while restoring starts and retaining insertion order per cell.
        let mut previous = 0;
        for i in 0..area {
            let end = starts[i];
            if end == previous { continue; }
            starts[self.cell_keys.len()] = previous;
            self.cell_keys.push(((left + i as i64 / depth) as i32, (back + i as i64 % depth) as i32));
            previous = end;
        }
        starts.truncate(self.cell_keys.len() + 1);
        starts[self.cell_keys.len()] = total;
        starts.shrink_to_fit();
        self.cell_keys.shrink_to_fit();
    }

    pub(crate) fn from_aabbs(surfaces: &[Aabb]) -> Self {
        Self::new(surfaces.iter().filter_map(|s| Collider::from_aabb(*s)).collect())
    }

    pub(crate) fn len(&self) -> usize {
        self.colliders.len()
    }

    /// Axis-aligned bounds of every collider (for callers that only need boxes).
    pub(crate) fn aabbs(&self) -> Vec<Aabb> {
        self.colliders.iter().filter_map(Collider::aabb).collect()
    }

    /// The collider indices in cells `(x, z0..=z1)`, cell by cell.
    fn column(&self, x: i32, z0: i32, z1: i32) -> impl Iterator<Item = (i32, &[u32])> + '_ {
        let first = self.cell_keys.partition_point(|&key| key < (x, z0));
        let single = self.cell_starts.len() == 1;
        self.cell_keys[first..].iter().enumerate()
            .take_while(move |(_, key)| **key <= (x, z1))
            .map(move |(k, &(_, z))| {
                let k = first + k;
                let ids = if single {
                    &self.cell_items[k..k + 1]
                } else {
                    &self.cell_items[self.cell_starts[k] as usize..self.cell_starts[k + 1] as usize]
                };
                (z, ids)
            })
    }

    fn packed_column(&self, x: i32, z0: i32, z1: i32, mut visit: impl FnMut(i32, &[u32])) {
        let single = self.cell_starts.len() == 1;
        let ids = |k: usize| if single {
            &self.cell_items[k..k + 1]
        } else {
            &self.cell_items[self.cell_starts[k] as usize..self.cell_starts[k + 1] as usize]
        };
        let dx = x - self.base.0;
        let low = (z0 - self.base.1).max(0);
        let high = (z1 - self.base.1).min(u16::MAX as i32);
        if dx as u32 > u16::MAX as u32 || low > high { return; }
        if !self.columns.is_empty() {
            let x = dx as usize;
            if x + 1 >= self.columns.len() { return; }
            let start = self.columns[x] as usize;
            let end = self.columns[x + 1] as usize;
            let first = start + self.rows[start..end].partition_point(|&z| z < low as u16);
            for (i, &z) in self.rows[first..end].iter().enumerate() {
                if z > high as u16 { break; }
                visit(self.base.1 + z as i32, ids(first + i));
            }
            return;
        }
        let prefix = (dx as u32) << 16;
        let first = self.packed.partition_point(|&key| key < (prefix | low as u32));
        for (i, &key) in self.packed[first..].iter().enumerate() {
            if key > (prefix | high as u32) { break; }
            visit(self.base.1 + key as u16 as i32, ids(first + i));
        }
    }

    fn direct_query(&self, lo: Vec3, hi: Vec3, cells: (i64, i64, i64, i64), out: &mut Vec<u32>) {
        let (x0, x1, z0, z1) = cells;
        let left = self.base.0 as i64;
        let back = self.base.1 as i64;
        let width = (self.cell_starts.len() - 1) / self.depth;
        let last_x = left + width as i64 - 1;
        let last_z = back + self.depth as i64 - 1;
        for x in x0.max(left)..=x1.min(last_x) {
            let start = (x - left) as usize * self.depth;
            for z in z0.max(back)..=z1.min(last_z) {
                let k = start + (z - back) as usize;
                let ids = &self.cell_items[self.cell_starts[k] as usize..self.cell_starts[k + 1] as usize];
                for &i in ids {
                    let c = &self.colliders[i as usize];
                    if (if x == x0 { c.maximum[0] >= lo[0] } else { c.minimum[0] >= x as f64 * CELL })
                        && (if z == z0 { c.maximum[2] >= lo[2] } else { c.minimum[2] >= z as f64 * CELL })
                        && (x != x1 || c.minimum[0] <= hi[0])
                        && (z != z1 || c.minimum[2] <= hi[2])
                        && c.minimum[1] <= hi[1] && c.maximum[1] >= lo[1]
                    {
                        out.push(i);
                    }
                }
            }
        }
    }

    /// Colliders whose bounds overlap the world box `[lo, hi]`, each once.
    pub(crate) fn query(&self, lo: Vec3, hi: Vec3, out: &mut Vec<u32>) {
        out.clear();
        // Unbounded axes are valid. Reject NaNs and inverted boxes
        // before computing cell counts (zero rows can mask a huge span).
        if !(lo[0] <= hi[0] && lo[1] <= hi[1] && lo[2] <= hi[2]) {
            return;
        }
        let overlaps = |c: &Collider| (0..3).all(|i| c.maximum[i] >= lo[i] && c.minimum[i] <= hi[i]);
        // An indexed world always has a trailing start offset, even if
        // every collider was large. Only local sets omit this sentinel.
        if self.cell_starts.is_empty() {
            for (i, c) in self.colliders.iter().enumerate() {
                if overlaps(c) {
                    out.push(i as u32);
                }
            }
            return;
        }
        for &i in &self.large {
            if overlaps(&self.colliders[i as usize]) {
                out.push(i);
            }
        }
        self.query_grid(lo, hi, out);
    }

    /// Append only indexed parts. Segmented rays test oversized parts once.
    fn query_grid(&self, lo: Vec3, hi: Vec3, out: &mut Vec<u32>) {
        let overlaps = |c: &Collider| (0..3).all(|i| c.maximum[i] >= lo[i] && c.minimum[i] <= hi[i]);
        let (mut x0, mut x1, mut z0, mut z1) = (cell_of(lo[0]), cell_of(hi[0]), cell_of(lo[2]), cell_of(hi[2]));
        let cells = (x1 - x0 + 1).saturating_mul(z1 - z0 + 1);
        let limit = 4096.min(self.colliders.len() as i64);
        if cells > limit {
            // A long ray leaving the scene may visit very few occupied
            // cells. Clip only oversized queries before falling back.
            let [left, right, back, front] = self.grid_bounds;
            x0 = x0.max(left as i64);
            x1 = x1.min(right as i64);
            z0 = z0.max(back as i64);
            z1 = z1.min(front as i64);
            if x0 > x1 || z0 > z1 || self.cell_items.is_empty() { return; }
        }
        if cells > limit && (x1 - x0 + 1).saturating_mul(z1 - z0 + 1) > limit {
            // Both lists are in insertion order. Skip the already emitted
            // large parts in a single pass, preserving tie-breaking order.
            let mut large = self.large.iter().copied().peekable();
            for (i, c) in self.colliders.iter().enumerate() {
                if large.next_if_eq(&(i as u32)).is_none() && overlaps(c) {
                    out.push(i as u32);
                }
            }
            return;
        }
        let first_cell = out.len();
        let (z0c, z1c) = (z0 as i32, z1 as i32);
        // Keep the two column loops specialized. Only emit a part in
        // the first cell shared by its bounds and the query rectangle.
        if self.depth != 0 {
            self.direct_query(lo, hi, (x0, x1, z0, z1), out);
        } else if self.packed.is_empty() && self.columns.is_empty() {
            for x in x0..=x1 {
                for (z, ids) in self.column(x as i32, z0c, z1c) {
                    for &i in ids {
                        let c = &self.colliders[i as usize];
                        // Beyond the first column/row, membership in this
                        // cell already guarantees overlap along that axis.
                        if (if x == x0 { c.maximum[0] >= lo[0] } else { c.minimum[0] >= x as f64 * CELL })
                            && (if z == z0c { c.maximum[2] >= lo[2] } else { c.minimum[2] >= z as f64 * CELL })
                            && c.minimum[0] <= hi[0] && c.minimum[2] <= hi[2]
                            && c.minimum[1] <= hi[1] && c.maximum[1] >= lo[1]
                        {
                            out.push(i);
                        }
                    }
                }
            }
        } else {
            for x in x0..=x1 {
                self.packed_column(x as i32, z0c, z1c, |z, ids| {
                    for &i in ids {
                        let c = &self.colliders[i as usize];
                        if (x == x0 || c.minimum[0] >= x as f64 * CELL)
                            && (z == z0c || c.minimum[2] >= z as f64 * CELL)
                            && overlaps(c)
                        {
                            out.push(i);
                        }
                    }
                });
            }
        }
        if x1 > x0 || z1 > z0 {
            out[first_cell..].sort_unstable();
        }
    }

    /// Whether a world point is inside any collider.
    pub(crate) fn point_inside(&self, point: Vec3, scratch: &mut Vec<u32>) -> bool {
        self.query(point, point, scratch);
        scratch.iter().any(|&i| self.colliders[i as usize].contains(point))
    }

    /// Nearest hit along a ray (unit `dir`).
    pub(crate) fn raycast(&self, origin: Vec3, dir: Vec3, max: f64, scratch: &mut Vec<u32>) -> Option<RayHit> {
        let end = [origin[0] + dir[0] * max, origin[1] + dir[1] * max, origin[2] + dir[2] * max];
        // A diagonal's bounding rectangle grows quadratically. Walk small
        // boxes in ray order, but always cast from the original origin:
        // starting inside a part must not create a hit at a segment edge.
        if self.cell_items.len() >= 512 {
            let pace = dir[0].abs().min(dir[2].abs());
            let budget = 256.min((self.colliders.len() - self.large.len()) / 32);
            if budget >= 3 && max.is_finite() && pace * max > 16. * CELL {
                let lo: Vec3 = std::array::from_fn(|i| origin[i].min(end[i]));
                let hi: Vec3 = std::array::from_fn(|i| origin[i].max(end[i]));
                let large = self.large.iter().copied().filter(|&id| {
                    let c = &self.colliders[id as usize];
                    (0..3).all(|i| c.maximum[i] >= lo[i] && c.minimum[i] <= hi[i])
                });
                let best = self.nearest(origin, dir, max, large, None);
                let mut stop = best.map_or(max, |h| h.distance);
                let mut start: f64 = 0.;
                scratch.clear();
                // Only the interval inside the indexed XZ rectangle needs
                // subdivision. Oversized parts outside it were tested above.
                // The extreme cells are open-ended because cell_of saturates.
                for (axis, pair) in [(0, 0), (2, 2)] {
                    let min = self.grid_bounds[pair];
                    let max = self.grid_bounds[pair + 1];
                    let low = if min == -CELL_LIMIT { f64::NEG_INFINITY } else { min as f64 * CELL };
                    let high = if max == CELL_LIMIT { f64::INFINITY } else { (max as f64 + 1.) * CELL };
                    let a = (low - origin[axis]) / dir[axis];
                    let b = (high - origin[axis]) / dir[axis];
                    start = start.max(a.min(b));
                    stop = stop.min(a.max(b));
                }
                if start > stop { return best; }
                let span = (stop - start) / CELL;
                let mut steps = ((span * pace / 8.).ceil() as usize).clamp(1, budget);
                // If even the small boxes would trigger full-grid scans,
                // do one instead of repeating it for every segment.
                let cells = |axis: usize| (span * dir[axis].abs() / steps as f64).ceil() + 1.;
                if cells(0) * cells(2) > self.colliders.len().min(4096) as f64 {
                    steps = 1;
                }
                let mut from: Vec3 = std::array::from_fn(|i| origin[i] + dir[i] * start);
                for step in 1..=steps {
                    let limit = if step == steps { stop } else { start + (stop - start) * (step as f64 / steps as f64) };
                    let to = std::array::from_fn(|i| origin[i] + dir[i] * limit);
                    scratch.clear();
                    self.query_grid(std::array::from_fn(|i| from[i].min(to[i])),
                        std::array::from_fn(|i| from[i].max(to[i])), scratch);
                    let hit = self.nearest(origin, dir, limit, scratch.iter().copied(), best);
                    if hit.is_some_and(|h| h.distance <= limit) {
                        return hit;
                    }
                    from = to;
                }
                return best;
            }
        }
        let lo = std::array::from_fn(|i| origin[i].min(end[i]));
        let hi = std::array::from_fn(|i| origin[i].max(end[i]));
        self.query(lo, hi, scratch);
        self.nearest(origin, dir, max, scratch.iter().copied(), None)
    }

    /// Horizontal ray within a previously queried vertical strip.
    pub(crate) fn strip_ray(&self, origin: Vec3, dir: Vec3, max: f64, ids: &[u32]) -> Option<RayHit> {
        let rows = ids.iter().copied().filter(|&i| {
            let c = &self.colliders[i as usize];
            c.minimum[1] <= origin[1] && origin[1] <= c.maximum[1]
        });
        self.nearest(origin, dir, max, rows, None)
    }

    fn nearest(&self, origin: Vec3, dir: Vec3, max: f64, ids: impl Iterator<Item = u32>, mut best: Option<RayHit>) -> Option<RayHit> {
        for i in ids {
            let c = &self.colliders[i as usize];
            if let Some((t, normal)) = c.raycast(origin, dir, max) {
                if best.is_none_or(|b| t < b.distance) {
                    best = Some(RayHit {
                        distance: t,
                        position: [origin[0] + dir[0] * t, origin[1] + dir[1] * t, origin[2] + dir[2] * t],
                        normal,
                        collider: i,
                    });
                }
            }
        }
        best
    }

    /// First underside reached by a rising sphere. Position is the sphere
    /// center at impact. Side contacts are handled by the body solver.
    pub(crate) fn sweep_head(&self, start: Vec3, end: Vec3, radius: f64, scratch: &mut Vec<u32>) -> Option<RayHit> {
        let delta = sub(end, start);
        let mut limit = length(delta);
        if limit <= EPS {
            return None;
        }
        let dir = scale(delta, 1.0 / limit);
        let lo = std::array::from_fn(|i| start[i].min(end[i]) - radius);
        let hi = std::array::from_fn(|i| start[i].max(end[i]) + radius);
        self.query(lo, hi, scratch);
        let mut best = None;
        for &i in scratch.iter() {
            let shape = &self.colliders[i as usize];
            if let Some((t, normal)) = shape.head_impact(start, dir, radius, limit) {
                let position = std::array::from_fn(|k| start[k] + dir[k] * t);
                best = Some(RayHit { distance: t, position, normal, collider: i });
                limit = t;
            }
        }
        best
    }

    /// Follow the rising part of a jump, using fractions of the whole step.
    /// The displacement at t is linear*t + [0, bend*t², 0].
    pub(crate) fn jump_head(&self, start: Vec3, linear: Vec3, bend: f64, radius: f64, scratch: &mut Vec<u32>) -> Option<(f64, RayHit)> {
        let limit = if bend < 0. { (-linear[1] / (2. * bend)).min(1.) } else { 1. };
        self.sweep_arc(start, linear, bend, radius, limit, |n| n[1] < -1e-6, scratch)
    }

    /// A downward point probe following the same gravity as the root.
    pub(crate) fn falling_foot(&self, start: Vec3, linear: Vec3, bend: f64, slope: f64, scratch: &mut Vec<u32>) -> Option<(f64, RayHit)> {
        self.sweep_arc(start, linear, bend, 0., 1., |n| n[1] >= slope, scratch)
    }

    #[allow(clippy::too_many_arguments)]
    fn sweep_arc(&self, start: Vec3, linear: Vec3, bend: f64, radius: f64, limit: f64,
        accept: impl Fn(Vec3) -> bool, scratch: &mut Vec<u32>) -> Option<(f64, RayHit)> {
        let at = |t: f64| [
            start[0] + linear[0] * t,
            start[1] + (linear[1] + bend * t) * t,
            start[2] + linear[2] * t,
        ];
        let end = at(limit);
        self.query(
            std::array::from_fn(|i| start[i].min(end[i]) - radius),
            std::array::from_fn(|i| start[i].max(end[i]) + radius),
            scratch,
        );
        Self::arc_hits(start, linear, bend, radius, limit, accept,
            scratch.iter().map(|&i| (i, &self.colliders[i as usize])))
    }

    pub(crate) fn moving_head(shape: &Collider, start: Vec3, linear: Vec3, bend: f64, radius: f64) -> Option<(f64, RayHit)> {
        if bend > 0. {
            let low = (-linear[1] / (2. * bend)).max(0.);
            if low >= 1. { return None; }
            let mut origin = std::array::from_fn(|i| start[i] + linear[i] * low);
            origin[1] += bend * low * low;
            return Self::arc_hits(origin, [linear[0], linear[1].max(0.), linear[2]], bend, radius,
                1. - low, |n| n[1] < -1e-6, std::iter::once((0, shape)))
                .map(|(t, hit)| (low + t, hit));
        }
        if linear[1] <= 0. { return None; }
        let limit = (-linear[1] / (2. * bend)).min(1.);
        Self::arc_hits(start, linear, bend, radius, limit, |n| n[1] < -1e-6, std::iter::once((0, shape)))
    }

    pub(crate) fn moving_foot(shape: &Collider, start: Vec3, linear: Vec3, bend: f64, slope: f64) -> Option<(f64, RayHit)> {
        // A descending platform can initially outpace the rider. Start at
        // maximum separation so the curved-surface search stays monotone
        // and a foot initially touching the deck can land on it again.
        if linear[1] > 0. {
            if bend >= 0. { return None; }
            let peak = -linear[1] / (2. * bend);
            if peak >= 1. { return None; }
            let mut top = std::array::from_fn(|i| start[i] + linear[i] * peak);
            top[1] += bend * peak * peak;
            let horizontal = [linear[0], 0., linear[2]];
            return Self::arc_hits(top, horizontal, bend, 0., 1. - peak,
                |n| n[1] >= slope, std::iter::once((0, shape)))
                .map(|(t, hit)| (peak + t, hit));
        }
        let limit = if bend > 0. { (-linear[1] / (2. * bend)).min(1.) } else { 1. };
        Self::arc_hits(start, linear, bend, 0., limit, |n| n[1] >= slope, std::iter::once((0, shape)))
    }

    fn arc_hits<'a>(start: Vec3, linear: Vec3, bend: f64, radius: f64, mut limit: f64,
        accept: impl Fn(Vec3) -> bool, shapes: impl Iterator<Item = (u32, &'a Collider)>) -> Option<(f64, RayHit)> {
        let at = |t: f64| [
            start[0] + linear[0] * t,
            start[1] + (linear[1] + bend * t) * t,
            start[2] + linear[2] * t,
        ];
        let mut best = None;
        for (i, shape) in shapes {
            if radius == 0. && !matches!(shape.kind, ShapeKind::Ball | ShapeKind::Capsule) {
                // A foot is a point, not a rounded probe. Intersect the
                // parabola with each walkable face so a simultaneous side
                // and floor crossing cannot replace the floor normal.
                let (planes, count) = shape.planes();
                // Only the two local X planes are real cylinder faces.
                let cylinder = shape.kind == ShapeKind::Cylinder;
                let planes = &planes[..if cylinder { 2 } else { count }];
                let origin = shape.to_local(start);
                for (index, &(local, distance)) in planes.iter().enumerate() {
                    // The bounding box also has planes that touch the
                    // wedge at only a single edge or vertex.
                    if matches!((shape.kind, index),
                        (ShapeKind::Wedge, 2 | 5) | (ShapeKind::CornerWedge, 1 | 2 | 4))
                    { continue; }
                    let normal = shape.dir_to_world(local);
                    if !accept(normal) { continue; }
                    let gap = dot(local, origin) - distance;
                    let approach = -dot(linear, normal);
                    let a = bend * normal[1];
                    let disc = approach * approach - 4. * a * gap;
                    if disc <= EPS * EPS { continue; }
                    let speed = disc.sqrt();
                    let t = if approach >= 0. {
                        2. * gap / (approach + speed)
                    } else if a != 0. {
                        (approach - speed) / (2. * a)
                    } else { continue };
                    if t < 0. || t > limit { continue; }
                    let position = at(t);
                    let point = shape.to_local(position);
                    if cylinder {
                        let r = shape.half[1].min(shape.half[2]);
                        if point[1].hypot(point[2]) > r + 1e-10 { continue; }
                    } else if planes.iter().any(|&(n, d)| dot(n, point) > d + 1e-10) {
                        continue;
                    }
                    limit = t;
                    best = Some((t, RayHit { position, normal, collider: i, distance: length(sub(position, start)) }));
                }
                // A tilted cylinder can also have a walkable curved side.
                // Keep the cap as the upper time bound for that search.
                if !cylinder || shape.upright_cylinder() { continue; }
            }
            if linear[0] == 0. && linear[2] == 0. && radius > 0. {
                // Gravity changes the timing but not the path of a
                // vertical ascent. Use the same shape cast as a straight
                // sweep, then invert the rise on the ascending branch.
                let Some((rise, normal)) = shape.sphere_impact(
                    start, [0., 1., 0.], radius, (linear[1] + bend * limit) * limit,
                ) else { continue };
                let speed = (linear[1] * linear[1] + 4. * bend * rise).max(0.).sqrt();
                // A lift pressing against a ceiling starts at zero speed
                // but immediately accelerates into it. Avoid 0/0 here.
                let resting = rise == 0. && linear[1] == 0. && bend > 0.;
                if (resting || speed * -normal[1] > EPS) && accept(normal) {
                    let t = if resting { 0. } else { 2. * rise / (linear[1] + speed) };
                    if t <= limit {
                        limit = t;
                        best = Some((t, RayHit { position: at(t), normal, collider: i, distance: rise }));
                    }
                }
                continue;
            }
            let mut t = 0.;
            for _ in 0..40 {
                let position = at(t);
                // The arc is monotone on each axis, so the box
                // diagonal bounds the distance to any remaining contact.
                let probe = radius + length(sub(at(limit), position)) + 1e-6;
                let Some((normal, distance)) = shape.surface_distance(position, probe) else { break };
                let gap = distance - radius;
                let approach = -dot(linear, normal) - 2. * bend * t * normal[1];
                // Resolve shallow crossings to roundoff before deciding
                // whether the normal velocity is distinguishable from zero.
                let noise = 8. * f64::EPSILON * radius.max(1.);
                if gap <= noise || (gap <= 1e-12 && approach > 1e-4 && gap <= approach * (limit - t)) {
                    let resting = radius > 0. && t == 0. && approach == 0. && bend * normal[1] < 0.;
                    if accept(normal) && (resting || approach > EPS) && (t > 0. || gap >= -1e-6) {
                        // Near a tangent, confirm entry just beyond the
                        // candidate. Large sideways speed alone need not
                        // imply a graze (e.g. a long flat ceiling).
                        let speed = length([linear[0], linear[1] + 2. * bend * t, linear[2]]);
                        if !resting && approach <= speed * 1e-6 && gap >= -noise {
                            let check = at(t + (gap + 8. * noise) / approach);
                            if shape.surface_distance(check, radius + noise)
                                .is_none_or(|(_, d)| d >= radius - noise) { break; }
                        }
                        limit = t;
                        best = Some((t, RayHit { position, normal, collider: i, distance: length(sub(position, start)) }));
                    }
                    break;
                }
                // Earliest crossing of the convex supporting plane.
                let disc = approach * approach - 4. * bend * normal[1] * gap;
                if disc < 0. { break; }
                let denom = approach + disc.sqrt();
                if denom <= EPS { break; }
                t += 2. * gap / denom;
                if t > limit { break; }
            }
        }
        best
    }

    /// One broad-phase query per body, including the spaces between the
    /// former sphere samples. Upright boxes need only one closest-point test.
    pub(crate) fn capsule_contact(&self, bottom: Vec3, top: f64, radius: f64, scratch: &mut Vec<u32>)
        -> Option<(Contact, f64)>
    {
        let lo = bottom.map(|x| x - radius);
        let hi = [bottom[0] + radius, top + radius, bottom[2] + radius];
        self.query(lo, hi, scratch);
        let mut best: Option<(Contact, f64)> = None;
        for &i in scratch.iter() {
            let shape = &self.colliders[i as usize];
            let hit = if shape.kind == ShapeKind::Block && shape.rotation[1] == 0. && shape.rotation[7] == 0. {
                let y = shape.center[1].clamp(bottom[1], top);
                shape.sphere_contact([bottom[0], y, bottom[2]], radius).map(|(n, d)| (n, d, y))
            } else {
                shape.axis_contact(bottom, top - bottom[1], radius)
            };
            if let Some((normal, depth, y)) = hit {
                if best.is_none_or(|(b, _)| depth > b.depth) {
                    best = Some((Contact { normal, depth, collider: i }, y));
                }
            }
        }
        best
    }

    /// The deepest contact of a sphere with any collider.
    #[allow(dead_code)]
    pub(crate) fn sphere_contact(&self, center: Vec3, radius: f64, scratch: &mut Vec<u32>) -> Option<Contact> {
        let lo = [center[0] - radius, center[1] - radius, center[2] - radius];
        let hi = [center[0] + radius, center[1] + radius, center[2] + radius];
        self.query(lo, hi, scratch);
        let mut best: Option<Contact> = None;
        for &i in scratch.iter() {
            if let Some((normal, depth)) = self.colliders[i as usize].sphere_contact(center, radius) {
                if best.is_none_or(|b| depth > b.depth) {
                    best = Some(Contact { normal, depth, collider: i });
                }
            }
        }
        best
    }

    pub(crate) fn collider(&self, index: u32) -> &Collider {
        &self.colliders[index as usize]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const I: [f64; 9] = [1., 0., 0., 0., 1., 0., 0., 0., 1.];

    #[test]
    fn received_capsule_character_sweeps_and_landings() {
        let ty = ShapeKind::part_type(&serde_json::json!({"$enum":{"type":"PartType","value":5}}));
        let c = Collider::new(ShapeKind::of("Part", ty), [0.;3], I, [2.,6.,2.], false).unwrap();
        assert_eq!(c.kind, ShapeKind::Capsule);
        assert!(c.contains([0.,2.99,0.]));
        assert!(!c.contains([0.9,2.9,0.]));
        assert!(c.raycast([0.;3], [1.,0.,0.], 10.).is_none());
        let (t,n) = c.raycast([0.6,5.,0.], [0.,-1.,0.], 10.).unwrap();
        assert!((t-2.2).abs()<1e-8 && length(sub(n,[0.6,0.8,0.]))<1e-8);
        let (t,n,y) = c.capsule_impact([-5.,-4.,0.], 8., [1.,0.,0.], 0.5, 10.).unwrap();
        assert!((t-3.5).abs()<1e-7 && n[0]< -0.999 && y.abs()<=2.);
        assert!(c.capsule_impact([-5.,2.9,0.9], 2., [1.,0.,0.], 0.1, 10.).is_none());
        let (rise,n) = c.head_impact([0.,-5.,0.], [0.,1.,0.], 0.5, 5.).unwrap();
        assert!((rise-1.5).abs()<1e-7 && n[1]< -0.999);
        let (time,hit) = CollisionWorld::moving_foot(&c,[0.,4.,0.],[0.;3],-4.,0.7).unwrap();
        assert!((time-0.5).abs()<1e-7 && hit.normal[1]>0.999);
    }

    #[test]
    fn rotated_stretched_capsule_has_tight_bounds_and_round_contacts() {
        let s = std::f64::consts::FRAC_1_SQRT_2;
        let c = Collider::new(ShapeKind::Capsule,[0.;3],[s,-s,0.,s,s,0.,0.,0.,1.],[4.,6.,2.],false).unwrap();
        let reach = 2.*s + 2.5_f64.sqrt();
        assert!(length(sub(c.maximum,[reach,reach,1.]))<1e-8);
        let (normal,depth) = c.sphere_contact([2.2*s,2.2*s,0.],0.5).unwrap();
        assert!(length(sub(normal,[s,s,0.]))<1e-7 && (depth-0.3).abs()<1e-7);
    }

    #[test]
    fn shape_classes_match_pinned_part_ancestry() {
        let parents = crate::runtime_sources::pinned_class_parents_map();
        for class in parents.keys() {
            let mut current = class.as_str();
            for _ in 0..64 {
                if current == "Part" { break; }
                let Some(parent) = parents.get(current) else { break };
                current = parent;
            }
            assert_eq!(ShapeKind::has_shape(class), current == "Part", "{class}");
        }
    }

    fn down(world: &CollisionWorld, x: f64, z: f64) -> Option<f64> {
        let mut s = Vec::new();
        world.raycast([x, 600.0, z], [0.0, -1.0, 0.0], 200.0, &mut s).map(|h| h.position[1] - 500.0)
    }

    fn approx(a: Option<f64>, b: Option<f64>) -> bool {
        match (a, b) {
            (Some(a), Some(b)) => (a - b).abs() < 1e-3,
            (None, None) => true,
            _ => false,
        }
    }

    /// The downward raycast grid of ~/luraph-agents/phys/rb/shapes.lua, as a real
    /// Roblox server returned it (x rows -1.6..1.6 / z columns, shape at y=500).
    #[test]
    fn primitive_shapes_match_roblox_raycasts() {
        let grid = |kind, size: Vec3| {
            let world = CollisionWorld::new(vec![Collider::new(kind, [0.0, 500.0, 0.0], I, size, false).unwrap()]);
            let mut rows = Vec::new();
            for ix in -2..=2 {
                for iz in -2..=2 {
                    rows.push(down(&world, ix as f64 / 2.5 * size[0] / 2.0, iz as f64 / 2.5 * size[2] / 2.0));
                }
            }
            rows
        };
        let parse = |text: &str| text.split(' ').map(|v| v.parse::<f64>().ok()).collect::<Vec<_>>();
        let cases = [
            (ShapeKind::Wedge, [4.0, 2.0, 6.0], "-0.800 -0.400 0.000 0.400 0.800 -0.800 -0.400 0.000 0.400 0.800 -0.800 -0.400 0.000 0.400 0.800 -0.800 -0.400 0.000 0.400 0.800 -0.800 -0.400 0.000 0.400 0.800"),
            (ShapeKind::CornerWedge, [4.0, 2.0, 6.0], "-0.800 -0.800 -0.800 -0.800 -0.800 -0.400 -0.400 -0.400 -0.400 -0.800 0.000 0.000 0.000 -0.400 -0.800 0.400 0.400 0.000 -0.400 -0.800 0.800 0.400 0.000 -0.400 -0.800"),
            (ShapeKind::Cylinder, [6.0, 4.0, 5.0], "- 1.732 2.000 1.732 - - 1.732 2.000 1.732 - - 1.732 2.000 1.732 - - 1.732 2.000 1.732 - - 1.732 2.000 1.732 -"),
            (ShapeKind::Ball, [6.0, 4.0, 5.0], "- - - - - - 1.249 1.600 1.249 - 0.000 1.732 2.000 1.732 0.000 - 1.249 1.600 1.249 - - - - - -"),
        ];
        for (kind, size, roblox) in cases {
            let ours = grid(kind, size);
            let expected = parse(roblox);
            for (i, (a, b)) in ours.iter().zip(&expected).enumerate() {
                // Roblox reports tangent hits (0.000) on the cylinder/ball rim; we may miss them.
                // Rays tangent to a ball or cylinder: Roblox reports some (0.000) and
                // misses others; ours may go either way there.
                let tangent = |v: &Option<f64>| v.is_none_or(|v| v.abs() < 1e-6);
                if matches!(kind, ShapeKind::Ball | ShapeKind::Cylinder) && tangent(a) && tangent(b) {
                    continue;
                }
                assert!(approx(*a, *b), "{kind:?} cell {i}: ours {a:?} roblox {b:?}");
            }
        }
        // Side rays at mid height (Roblox: wedge from -Z hits the slope at z=0, from +Z the back at 3).
        let wedge = CollisionWorld::new(vec![Collider::new(ShapeKind::Wedge, [0.0, 500.0, 0.0], I, [4.0, 2.0, 6.0], false).unwrap()]);
        let mut s = Vec::new();
        let hit = wedge.raycast([0.0, 500.0, -50.0], [0.0, 0.0, 1.0], 100.0, &mut s).unwrap();
        assert!((hit.position[2] - 0.0).abs() < 1e-9);
        assert!(hit.normal[1] > 0.0 && hit.normal[2] < 0.0);
        let hit = wedge.raycast([0.0, 500.4, 50.0], [0.0, 0.0, -1.0], 100.0, &mut s).unwrap();
        assert!((hit.position[2] - 3.0).abs() < 1e-9);
    }

    #[test]
    fn tilted_body_sweeps_reach_support_points_at_the_known_time() {
        for angle in [-1.55_f64, -0.7, -0.01, 0.01, 0.7, 1.55] {
            let (s, a) = angle.sin_cos();
            let rotation = [0.8*a, -0.8*s, -0.6, s, a, 0., 0.6*a, -0.6*s, 0.8];
            let c = Collider::new(ShapeKind::Cylinder, [4., -3., 2.], rotation, [6., 2., 4.], false).unwrap();
            for i in 0..32 {
                let (z, x) = (0.1 + i as f64 * 0.2).sin_cos();
                for y in [-0.75, 0., 0.75] {
                    let n = normalize([x, y, z]);
                    let [u, v, w] = c.dir_to_local(n);
                    let radial = v.hypot(w);
                    let rim = c.dir_to_world([3. * u.signum(), v / radial, w / radial]);
                    let h = if y < 0. { 2. } else if y > 0. { 0. } else { 1. };
                    let dir = normalize([-n[0] + 0.3, -n[1] - 0.2, -n[2]]);
                    let mut bottom: Vec3 = std::array::from_fn(|k|
                        c.center[k] + rim[k] + 0.75 * n[k] - 5. * dir[k]);
                    bottom[1] -= h;
                    let cast = |limit| c.capsule_impact(bottom, 2., dir, 0.75, limit);
                    assert!(cast(4.99999).is_none());
                    let (t, normal, axis) = cast(5.00001).unwrap();
                    assert!((t - 5.).abs() < 1e-8 && length(sub(normal, n)) < 1e-8);
                    assert!((axis - bottom[1] - h).abs() < 1e-8);
                }
            }
        }
    }

    #[test]
    fn arc_side_rejects_heights_reached_only_after_the_panel_passes() {
        let identity = [1.,0.,0.,0.,1.,0.,0.,0.,1.];
        for kind in [ShapeKind::Block, ShapeKind::Ball] {
            let panel = Collider::new(kind, [0., 2., 0.], identity, [0.2; 3], false).unwrap();
            let cast = |speed| panel.arc_side([-3.85, 0., 0.], 1., [speed, 4., 0.], -4., 0.75);
            let (t, normal, y) = cast(6.).unwrap();
            assert!((t - 0.5).abs() < 1e-7 && normal[0] < -0.99999 && (y - 2.).abs() < 1e-7);
            assert!(cast(30.).is_none());
        }
    }

    #[test]
    fn tilted_capsule_sweeps_distinguish_rim_grazes_from_hits() {
        for b in [-0.6, 0.6] {
            let rot = [0.8, -b, 0., b, 0.8, 0., 0., 0., 1.];
            let c = Collider::new(ShapeKind::Cylinder, [0.; 3], rot, [6., 2., 4.], false).unwrap();
            // The outermost rim point lies at x=3, y=+/-1.
            let cast = |x| c.capsule_impact([x, b.signum() - 1., -8.], 2., [0., 0., 1.], 0.75, 20.);
            assert!(cast(3.75000001).is_none());
            assert!(cast(3.75).is_none());
            let (t, n, y) = cast(3.74999999).unwrap();
            assert!(t > 7.999 && t < 8. && n[0] > 0.99999 && n[2] < 0.);
            assert!((y - b.signum()).abs() < 1e-6);
            let hit = c.capsule_impact([8., b.signum() - 1., 0.], 2., [-1., 0., 0.], 0.75, 10.).unwrap();
            assert!((hit.0 - 4.25).abs() < 1e-9 && hit.1[0] > 0.999999);
        }
    }

    #[test]
    fn roller_sweeps_match_segment_distance_along_random_paths() {
        let c = Collider::new(ShapeKind::Cylinder, [3., 2., -7.],
            [0.8, -0.36, -0.48, 0., 0.8, -0.6, 0.6, 0.48, 0.64], [6., 2., 4.], false).unwrap();
        let mut seed = 19u64;
        let mut random = || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            (seed >> 32) as f64 / u32::MAX as f64 * 2. - 1.
        };
        let mut hits = 0;
        for _ in 0..2000 {
            let bottom = std::array::from_fn(|i| c.center[i] + random() * 6.);
            let dir = normalize([random(), random(), random()]);
            let gap = |t: f64| {
                let [x, y, z] = std::array::from_fn(|i| bottom[i] + dir[i] * t - c.center[i]);
                let axial = ((0.8 * x + 0.6 * z).abs() - 3.).max(0.);
                let vertical = y.max(-y - 2.).max(0.);
                let radial = (vertical.hypot(0.8 * z - 0.6 * x) - 1.).max(0.);
                axial.hypot(radial) - 0.75
            };
            if gap(0.) < 1e-5 { continue; }
            let hit = c.capsule_impact(bottom, 2., dir, 0.75, 10.);
            if let Some((t, n, y)) = hit {
                hits += 1;
                assert!((0.0..=10.0).contains(&t) && gap(t).abs() < 1e-8);
                assert!(gap(t - 1e-5) > 0. && dot(n, dir) < 0.);
                let low = bottom[1] + t * dir[1];
                let nearest = c.center[1].clamp(low, low + 2.);
                assert!((y + t * dir[1] - nearest).abs() < 1e-8);
            } else {
                for step in 1..=100 {
                    assert!(gap(step as f64 / 10.) >= 0., "{bottom:?} {dir:?}");
                }
            }
        }
        assert!(hits > 100);
    }

    #[test]
    fn horizontal_roller_sweeps_use_the_nearest_point_on_the_body() {
        for (a, b) in [(1., 0.), (0.8, 0.6)] {
            let rotation = [a, 0., -b, 0., 1., 0., b, 0., a];
            let c = Collider::new(ShapeKind::Cylinder, [0.; 3], rotation, [6., 2., 4.], false).unwrap();
            let cast = |x, y, d: Vec3, limit| c.capsule_impact(c.dir_to_world([x, y, -6.]), 2.,
                c.dir_to_world(d), 0.75, limit);
            let across = [0., 0., 1.];
            assert!(cast(3.75000001, -1., across, 10.).is_none());
            assert!(cast(3.75, -1., across, 10.).is_none());
            let (t, n, y) = cast(3.74999999, -1., across, 10.).unwrap();
            assert!((t - 4.9998775255).abs() < 1e-8 && y.abs() < 1e-9);
            assert!(dot(n, c.dir_to_world([1., 0., 0.])) > 0.99999);
            for sign in [-1., 1.] {
                let d = [0., -0.6 * sign, 0.8];
                let start = sign * 3.75 - 1.;
                // The axis spans the roller's center at side impact.
                let time = 4.25 / 0.8;
                assert!(cast(0., start, d, time - 0.001).is_none());
                let (t, n, y) = cast(0., start, d, 10.).unwrap();
                assert!((t - time).abs() < 1e-9 && (y + t * d[1]).abs() < 1e-9);
                assert!(length(sub(n, c.dir_to_world([0., 0., -1.]))) < 1e-9);
                // After passing the center, the trailing endpoint hits instead.
                let (t, n, y) = cast(0., sign * 1.4 - 1., d, 10.).unwrap();
                assert!((t - 5.75).abs() < 1e-8 && (y - sign * 2.4).abs() < 1e-8);
                assert!((n[1] + sign * 0.6).abs() < 1e-8);
            }
        }
    }

    #[test]
    fn rotated_cylinder_sphere_casts_reject_grazes_and_preserve_normals() {
        for (a, b) in [(1., 0.), (0.8, 0.6), (-0.6, 0.8)] {
            let rotation = [a, -b, 0., b, a, 0., 0., 0., 1.];
            let c = Collider::new(ShapeKind::Cylinder, [3., -1., 5.], rotation, [6., 2., 4.], false).unwrap();
            let point = |v| {
                let d = c.dir_to_world(v);
                std::array::from_fn(|i| c.center[i] + d[i])
            };
            let side = |z| c.sphere_impact(point([0., -8., z]), c.dir_to_world([0., 1., 0.]), 0.75, 20.);
            assert!(side(1.75000001).is_none());
            assert!(side(1.75).is_none());
            let (t, _) = side(1.74999999).unwrap();
            assert!((t - 7.999812917).abs() < 1e-8);
            for n in [[1., 0., 0.], [-0.6, 0.8, 0.], [0., 0., -1.]] {
                let normal = c.dir_to_world(n);
                let edge = n.map(|x| if x == 0. { 0. } else { x.signum() });
                let start = point(std::array::from_fn(|i| edge[i] * [3., 1., 1.][i] + 5.75 * n[i]));
                let dir = scale(normal, -1.);
                assert!(c.sphere_impact(start, dir, 0.75, 4.99).is_none());
                let (time, hit) = c.sphere_impact(start, dir, 0.75, 5.01).unwrap();
                assert!((time - 5.).abs() < 1e-9 && length(sub(hit, normal)) < 1e-9);
                let capsule = c.capsule_impact(start, 0., dir, 0.75, 5.01).unwrap();
                assert_eq!(capsule, (time, hit, start[1]));
            }
        }
    }

    #[test]
    fn diagonal_cylinder_casts_keep_side_rim_and_cap_contacts_distinct() {
        let rotation = [0., -1., 0., 1., 0., 0., 0., 0., 1.];
        let c = Collider::new(ShapeKind::Cylinder, [0.; 3], rotation, [2., 2., 4.], false).unwrap();
        let dir = [0.8, 0.6, 0.];
        let side = |z| c.capsule_impact([-8., -7., z], 2., dir, 0.75, 20.);
        assert!(side(1.75000001).is_none());
        assert!(side(1.75).is_none());
        let (time, normal, axis) = side(1.74999999).unwrap();
        assert!((time - 9.9997661464).abs() < 1e-8);
        assert!(normal[0] < 0. && normal[1] == 0.);
        assert!((axis + time * dir[1]).abs() < 1e-9);

        let rim = |x| c.sphere_impact([x, -2.55, 0.], [-0.6, 0.8, 0.], 0.75, 10.);
        assert!(rim(4.6).is_none());
        assert!(rim(4.6 + 1e-10).is_none());
        assert!(rim(4.6 - 1e-10).is_some());

        for sign in [-1., 1.] {
            let dir = [0.8, -0.6 * sign, 0.];
            // At t=5, the leading end lies 0.6 outside the disk and
            // 0.45 beyond the cap. Its normal points against motion.
            let y = 4.45 * sign;
            let bottom = [-5.6, if sign > 0. { y } else { y - 2. }, 0.];
            assert!(c.capsule_impact(bottom, 2., dir, 0.75, 4.99).is_none());
            let (t, n, axis) = c.capsule_impact(bottom, 2., dir, 0.75, 5.01).unwrap();
            assert!((t - 5.).abs() < 1e-9 && (axis - y).abs() < 1e-9);
            assert!((dot(n, dir) + 1.).abs() < 1e-9);
            let (t, n) = c.sphere_impact([-4., sign * 4.75, 0.], dir, 0.75, 6.).unwrap();
            assert!((t - 5.).abs() < 1e-9);
            assert_eq!(n, [0., sign, 0.]);
        }
    }

    #[test]
    fn vertical_cylinder_sweeps_and_jump_arcs_resolve_cap_and_rim() {
        let rotation = [0., -1., 0., 1., 0., 0., 0., 0., 1.];
        let c = Collider::new(ShapeKind::Cylinder, [0.; 3], rotation, [2., 2., 4.], false).unwrap();
        for sign in [-1., 1.] {
            let dir = [0., -sign, 0.];
            let sweep = |x| c.capsule_impact([x, 9. * sign - 1., 0.], 2., dir, 0.75, 20.);
            assert_eq!(sweep(0.), Some((6.25, [0., sign, 0.], 8. * sign)));
            assert_eq!(sweep(1.75), None);
            assert_eq!(sweep(1.75000001), None);
            let (t, n, y) = sweep(1.45).unwrap();
            assert!((t - 6.4).abs() < 1e-10 && y == 8. * sign);
            assert!((n[0] - 0.6).abs() < 1e-10 && (n[1] - sign * 0.8).abs() < 1e-10);
            assert!(c.sphere_impact([1.45, y, 0.], dir, 0.75, 6.39).is_none());
        }
        let world = CollisionWorld::new(vec![c]);
        let jump = |x| world.jump_head([x, -8., 0.], [0., 16., 0.], -6.4, 0.75, &mut Vec::new());
        let (t, hit) = jump(1.45).unwrap();
        assert!((t - 0.5).abs() < 1e-10 && (hit.position[1] + 1.6).abs() < 1e-10);
        assert!(jump(1.75).is_none());
    }

    #[test]
    fn horizontal_cylinder_sweeps_use_side_and_rim_reach() {
        let right = [1., 0., 0.];
        for sign in [-1., 1.] {
            let rotation = [0., -sign, 0., sign, 0., 0., 0., 0., 1.];
            let c = Collider::new(ShapeKind::Cylinder, [0.; 3], rotation, [2., 2., 4.], false).unwrap();
            let sweep = |y, z| c.capsule_impact([-10., y, z], 2., right, 0.75, 20.);
            assert_eq!(sweep(-1., 1.75000001), None);
            assert_eq!(sweep(-1., 1.75), None);
            assert_eq!(sweep(-1., 0.), Some((8.25, [-1., 0., 0.], 0.)));
            assert_eq!(sweep(1.75, 0.), None);
            assert_eq!(sweep(-3.75, 0.), None);
            for side in [-1.0_f64, 1.] {
                let y = side * 1.45;
                let (t, n, axis) = sweep(y.min(y + side * 2.), 0.).unwrap();
                assert!((t - 8.4).abs() < 1e-10);
                assert!((axis - y).abs() < 1e-10);
                assert!((n[0] + 0.8).abs() < 1e-10 && (n[1] - side * 0.6).abs() < 1e-10);
                let start = [-10., y, 0.];
                assert!(c.sphere_impact(start, right, 0.75, 8.39).is_none());
                assert!(c.sphere_impact(start, right, 0.75, 8.41).is_some());
            }
        }
    }

    #[test]
    fn capsule_ball_sweeps_distinguish_grazes_and_select_the_exposed_end() {
        let ball = Collider::new(ShapeKind::Ball, [0.; 3], I, [2., 4., 6.], false).unwrap();
        let right = [1., 0., 0.];
        let side = |z| ball.capsule_impact([-10., -1., z], 2., right, 0.75, 20.);
        assert_eq!(side(1.75000001), None);
        assert_eq!(side(1.75), None);
        assert_eq!(ball.capsule_impact([-10., 1.05, 1.4], 2., right, 0.75, 20.), None);
        let z = 1.74999999;
        let (t, n, y) = side(z).unwrap();
        assert!((t - (10. - (1.75_f64.powi(2) - z*z).sqrt())).abs() < 1e-9);
        assert_eq!(y, 0.);
        assert!(n[0] < 0. && n[1] == 0.);
        for sign in [-1., 1.] {
            let start = [0., 6. * sign - 1., 0.];
            let dir = [0., -sign, 0.];
            assert_eq!(ball.capsule_impact(start, 2., dir, 0.75, 10.),
                Some((3.25, [0., sign, 0.], 5. * sign)));
            assert_eq!(ball.capsule_impact(start, 2., dir, 0.75, 3.), None);
            assert_eq!(ball.sphere_impact(start, dir, 0.75, 10.),
                Some((start[1].abs() - 1.75, [0., sign, 0.])));
        }
        assert_eq!(ball.capsule_impact([-1., -1., 0.], 2., right, 0.75, 10.), None);
        assert_eq!(ball.capsule_impact([1.75, -1., 0.], 2., right, 0.75, 10.), None);
    }

    #[test]
    fn capsule_middle_hits_a_slanted_wedge_edge_when_both_ends_clear() {
        // Roll the top of the ramp toward +X. The upper right sloped
        // edge then has a horizontal supporting normal between its faces.
        let rot = [0.8, 0.6, 0., -0.6, 0.8, 0., 0., 0., 1.];
        for kind in [ShapeKind::Wedge, ShapeKind::CornerWedge] {
            let c = Collider::new(kind, [0.; 3], rot, [2.; 3], false).unwrap();
            let sign = if kind == ShapeKind::Wedge { -1. } else { 1. };
            let n = normalize([1., 0., 0.6 * sign]);
            let dir = scale(n, -1.);
            let bottom = [0.8 + 4.75 * n[0], -1.6, 4.75 * n[2]];
            for y in [-1.6, 0.4] {
                assert!(c.sphere_impact([bottom[0], y, bottom[2]], dir, 0.75, 4.01).is_none());
            }
            let (t, normal, h) = c.capsule_impact(bottom, 2., dir, 0.75, 4.01).unwrap();
            assert!((t - 4.).abs() < 1e-9 && length(sub(normal, n)) < 1e-9);
            assert!((h + 0.6).abs() < 1e-9);
        }
    }

    #[test]
    fn rotated_polytope_casts_reach_known_support_points() {
        let rot = [0.8, -0.36, -0.48, 0., 0.8, -0.6, 0.6, 0.48, 0.64];
        for kind in [ShapeKind::Block, ShapeKind::Wedge, ShapeKind::CornerWedge] {
            for rotation in [I, rot] {
                let c = Collider::new(kind, [4., -7., 2.], rotation, [4., 2., 6.], false).unwrap();
                let mut vertices = vec![[-2.,-1.,-3.], [2.,-1.,-3.], [-2.,-1.,3.], [2.,-1.,3.]];
                if kind == ShapeKind::Block {
                    vertices.extend([[-2.,1.,-3.], [2.,1.,-3.], [-2.,1.,3.], [2.,1.,3.]]);
                } else if kind == ShapeKind::Wedge {
                    vertices.extend([[-2.,1.,3.], [2.,1.,3.]]);
                } else {
                    vertices.push([2.,1.,-3.]);
                }
                for i in 0..48 {
                    let (x, z) = (0.17 + i as f64 * 0.13).sin_cos();
                    for y in [-0.7, 0., 0.7] {
                        let n = normalize([x, y, z]);
                        let score = |v| dot(c.dir_to_world(v), n);
                        let vertex = vertices.iter().copied().max_by(|&a, &b| score(a).total_cmp(&score(b))).unwrap();
                        let offset = c.dir_to_world(vertex);
                        let dir = normalize([-n[0] + 0.3, -n[1] - 0.2, -n[2]]);
                        for height in [0., 2.] {
                            let h = if y < 0. { height } else if y > 0. { 0. } else { height / 2. };
                            let mut start: Vec3 = std::array::from_fn(|k|
                                c.center[k] + offset[k] + n[k] * 0.75 - 5. * dir[k]);
                            start[1] -= h;
                            let cast = |limit| c.capsule_impact(start, height, dir, 0.75, limit);
                            assert!(cast(4.99999).is_none());
                            let (t, normal, axis) = cast(5.00001).unwrap();
                            assert!((t - 5.).abs() < 1e-8 && length(sub(normal, n)) < 1e-8);
                            assert!((start[1]-1e-9..=start[1]+height+1e-9).contains(&axis));
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn wedge_casts_clear_the_thin_edge_without_catching() {
        for kind in [ShapeKind::Wedge, ShapeKind::CornerWedge] {
            let c = Collider::new(kind, [0.; 3], I, [4., 2., 2.], false).unwrap();
            let cast = |z| c.sphere_impact([-8., -1., z], [1., 0., 0.], 0.75, 12.);
            assert!(cast(-1.75000001).is_none());
            assert!(cast(-1.75).is_none());
            let (t, n) = cast(-1.74999999).unwrap();
            assert!((t - 5.9998775255).abs() < 1e-8 && n[2] < -0.99999);
            assert!(c.capsule_impact([-8., -2., -1.75], 2., [1., 0., 0.], 0.75, 12.).is_none());
        }
    }

    #[test]
    fn edge_projection_does_not_require_an_opposite_plane() {
        let planes = [([1., 0., 0.], 2.), ([0., 1., 0.], 1.)];
        assert_eq!(closest_point_polytope(&planes, [3., 4., -5.]), Some([2., 1., -5.]));
    }

    #[test]
    fn sloped_edges_project_to_the_near_side_of_the_wedge() {
        for (kind, edge, outward) in [
            (ShapeKind::Wedge, [1., 0., 0.], [1., 1., -1.]),
            (ShapeKind::Wedge, [-1., 0., 0.], [-1., 1., -1.]),
            (ShapeKind::CornerWedge, [0., 0., 0.], [-1., 2., 1.]),
            (ShapeKind::CornerWedge, [1., 0., 0.], [1., 1., 1.]),
        ] {
            let c = Collider::new(kind, [0.; 3], I, [2.; 3], false).unwrap();
            let n = normalize(outward);
            let point = |d: f64| std::array::from_fn(|i| edge[i] + d * n[i]);
            let (normal, depth) = c.sphere_contact(point(0.25), 0.5).unwrap();
            assert!(length(sub(n, normal)) < 1e-9 && (depth - 0.25).abs() < 1e-9);
            let (time, normal) = c.sphere_impact(point(3.), scale(n, -1.), 0.5, 3.).unwrap();
            assert!((time - 2.5).abs() < 1e-9 && length(sub(n, normal)) < 1e-9);
        }
    }

    #[test]
    fn box_sweeps_follow_known_face_edge_and_corner_contacts() {
        let rot = [0.8, -0.36, -0.48, 0., 0.8, -0.6, 0.6, 0.48, 0.64];
        let c = Collider::new(ShapeKind::Block, [2., 3., -4.], rot, [2., 4., 6.], false).unwrap();
        for index in 0..27 {
            let feature: Vec3 = std::array::from_fn(|i| ((index / 3i32.pow(i as u32)) % 3 - 1) as f64);
            if feature == [0.; 3] { continue; }
            let n = c.dir_to_world(normalize(feature));
            let offset = c.dir_to_world(std::array::from_fn(|i| feature[i] * c.half[i]));
            let probe = std::array::from_fn(|i| c.center[i] + offset[i] + n[i] * 0.5);
            let (normal, depth) = c.sphere_contact(probe, 0.75).unwrap();
            assert!((depth - 0.25).abs() < 1e-9 && length(sub(normal, n)) < 1e-9);
            for step in -10..=10 {
                let tangent = scale(normalize(cross(n, [1., 2., 3.])), step as f64);
                let d = normalize(sub(tangent, n));
                let start = std::array::from_fn(|i| c.center[i] + offset[i] + n[i] * 0.75 - d[i] * 20.);
                assert!(c.sphere_impact(start, d, 0.75, 19.9999).is_none());
                let (t, normal) = c.sphere_impact(start, d, 0.75, 20.0001).unwrap();
                assert!((t - 20.).abs() < 1e-9 && length(sub(normal, n)) < 1e-9);
            }
        }
    }

    #[test]
    fn box_casts_do_not_catch_parallel_motion_on_a_rounded_edge() {
        for rotation in [I, [0.8, 0., -0.6, 0., 1., 0., 0.6, 0., 0.8]] {
            let c = Collider::new(ShapeKind::Block, [0.; 3], rotation, [4., 6., 2.], false).unwrap();
            let cast = |y, z, limit| c.sphere_impact(c.dir_to_world([-8., y, z]),
                c.dir_to_world([1., 0., 0.]), 0.75, limit);
            assert!(cast(0., 1.75000001, 10.).is_none());
            assert!(cast(0., 1.75, 10.).is_none());
            assert!(cast(3.45, 1.6, 10.).is_none());
            let (t, n) = cast(0., 1.74999999, 10.).unwrap();
            assert!((t - 5.9998775255).abs() < 1e-8);
            assert!(dot(n, c.dir_to_world([0., 0., 1.])) > 0.99999);
            assert!(cast(3.25, 1.5, 5.49).is_none());
            let (t, n) = cast(3.25, 1.5, 5.51).unwrap();
            assert!((t - 5.5).abs() < 1e-10);
            assert!(length(sub(n, c.dir_to_world([-2./3., 1./3., 2./3.]))) < 1e-10);
        }
    }

    #[test]
    fn upright_panel_contact_uses_center_height_clamped_to_the_body() {
        for rotation in [I, [0.8,0.,-0.6,0.,1.,0.,0.6,0.,0.8]] {
            for (height, y) in [(0.1, 3.125), (5., 3.), (5., 2.), (5., 5.)] {
                let part = Collider::new(ShapeKind::Block, [0., y, 0.], rotation, [0.1, height, 6.], false).unwrap();
                let dir = part.dir_to_world([-1., 0., 0.]);
                let start = [-4.*dir[0], 2.75, -4.*dir[2]];
                let (t, normal, axis) = part.capsule_impact(start, 1.5, dir, 0.75, 8.).unwrap();
                assert!((t - 3.2).abs() < 1e-10 && dot(normal, dir) < -0.99999);
                assert_eq!(axis, y.clamp(2.75, 4.25));
            }
        }
    }

    #[test]
    fn body_slides_past_tilted_box_without_snagging_the_end() {
        for tilt in [-0.6, 0.6] {
            let rotation = [0.8, -tilt, 0., tilt, 0.8, 0., 0., 0., 1.];
            let c = Collider::new(ShapeKind::Block, [1., 3., -2.], rotation, [4., 2., 6.], false).unwrap();
            // The rightmost edge is 2.2 studs from the box center.
            let cast = |x| c.capsule_impact([x, 2., -11.], 2., [0., 0., 1.], 0.75, 12.);
            assert!(cast(3.95000001).is_none());
            assert!(cast(3.95).is_none());
            let (time, normal, axis) = cast(3.94999999).unwrap();
            assert!((time - 5.9998775255).abs() < 1e-8 && normal[0] > 0.99999);
            assert!((axis - 3. - 0.4 * tilt.signum()).abs() < 1e-9);
        }
    }

    #[test]
    fn capsule_finds_off_center_edge_of_a_tilted_box_during_vertical_motion() {
        let c = std::f64::consts::FRAC_1_SQRT_2;
        let rotation = [c, -c, 0., c, c, 0., 0., 0., 1.];
        let part = Collider::new(ShapeKind::Block, [3., 2., 0.], rotation, [0.2, 1., 2.], false).unwrap();
        // The leftmost edge is the local (-0.1, 0.5) corner.
        let (t, normal, y) = part.capsule_impact([0., 0., 0.], 2., [0.8, 0.6, 0.], 0.75, 5.).unwrap();
        assert!((0.8 * t + 0.75 - (3. - 0.6 * c)).abs() < 1e-6);
        assert!((y + 0.6 * t - (2. + 0.4 * c)).abs() < 1e-6);
        assert!((normal[0] + 1.).abs() < 1e-6);
        assert!(part.capsule_impact([0., 0., 1.76], 2., [0.8, 0.6, 0.], 0.75, 5.).is_none());
    }

    #[test]
    fn head_sweep_selects_nearest_approaching_surface() {
        let ball = |y| Collider::new(ShapeKind::Ball, [0., y, 0.], I, [2.; 3], false).unwrap();
        let world = CollisionWorld::new(vec![ball(7.), ball(-1.5), ball(4.)]);
        let mut s = Vec::new();
        let hit = world.sweep_head([0.; 3], [0., 10., 0.], 0.5, &mut s).unwrap();
        assert_eq!(hit.collider, 2);
        assert!((hit.distance - 2.5).abs() < 1e-7);
        assert!(world.sweep_head([1.51, 0., 0.], [1.51, 10., 0.], 0.5, &mut s).is_none());
    }

    #[test]
    fn diagonal_jump_clips_the_nearest_underside_across_shapes() {
        for kind in [ShapeKind::Block, ShapeKind::Wedge, ShapeKind::CornerWedge, ShapeKind::Cylinder, ShapeKind::Ball] {
            let part = |y| Collider::new(kind, [0., y, 0.], I, [2.; 3], false).unwrap();
            let world = CollisionWorld::new(vec![part(2.49), part(2.25)]);
            let (time, hit) = world.jump_head([-0.5, 0., 0.], [2., 4., 0.], -4., 0.5, &mut vec![]).unwrap();
            assert_eq!(hit.collider, 1);
            assert!((time - 0.25).abs() < 1e-10 && hit.normal[1] < -0.999999);
        }
    }

    #[test]
    fn shallow_ceiling_crossing_survives_high_horizontal_speed() {
        let roof = Collider::new(ShapeKind::Block, [0., 2., 0.], I, [2000., 1., 4.], false).unwrap();
        let world = CollisionWorld::new(vec![roof]);
        let jump = |y| world.jump_head([0., y, 0.], [1000., 4., 0.], -4., 0.5, &mut vec![]);
        assert!(jump(0.).is_none());
        assert!(jump(-1e-10).is_none());
        let (time, _) = jump(1e-10).unwrap();
        assert!((time - 0.499995).abs() < 1e-9);
    }

    #[test]
    fn diagonal_jump_near_tangent_only_hits_on_the_inward_path() {
        let ball = Collider::new(ShapeKind::Ball, [0.; 3], I, [2.; 3], false).unwrap();
        let world = CollisionWorld::new(vec![ball]);
        // At t = 1/2, the velocity [4,3,0] is tangent to the expanded
        // ball at [1.05,-1.4,0]. Gravity bends the path away from it.
        let jump = |dy| world.jump_head([-0.95, -3.4 + dy, 0.], [4., 5., 0.], -2., 0.75, &mut vec![]);
        assert!(jump(-1e-8).is_none());
        assert!(jump(0.).is_none());
        let (time, hit) = jump(1e-8).unwrap();
        assert!(time < 0.5 && time > 0.4999);
        assert!((length(hit.position) - 1.75).abs() < 1e-12);
        assert!(dot(hit.normal, [4., 5. - 4. * time, 0.]) < 0.);
    }

    #[test]
    fn vertical_jump_does_not_snag_the_side_of_a_ceiling() {
        for kind in [ShapeKind::Block, ShapeKind::Wedge, ShapeKind::CornerWedge, ShapeKind::Ball, ShapeKind::Cylinder] {
            let c = Collider::new(kind, [0., 3., 0.], I, [2.; 3], false).unwrap();
            let world = CollisionWorld::new(vec![c]);
            let jump = |x| world.jump_head([x, 0., 0.], [0., 8., 0.], -4., 0.75, &mut vec![]);
            assert!(jump(1.75).is_none(), "{kind:?}");
            let (t, hit) = jump(1.74999999).unwrap();
            let (rise, n) = c.sphere_impact([1.74999999, 0., 0.], [0., 1., 0.], 0.75, 4.).unwrap();
            assert!((8. * t - 4. * t * t - rise).abs() < 1e-9 && length(sub(n, hit.normal)) < 1e-9);
        }
    }

    #[test]
    fn falling_foot_uses_the_real_ramp_slope_even_at_the_peak() {
        for (kind, x, z, expected) in [
            (ShapeKind::Wedge, 0., 1., [0., 1., -2.]),
            (ShapeKind::CornerWedge, 1., -1., [0., 1., 2.]),
        ] {
            let ramp = Collider::new(kind, [0.; 3], I, [2., 4., 2.], false).unwrap();
            let world = CollisionWorld::new(vec![ramp]);
            let fall = |slope| world.falling_foot([x, 4., z], [0., -3., 0.], -2., slope, &mut vec![]);
            assert!(fall(0.5).is_none());
            let (t, hit) = fall(0.4).unwrap();
            assert!((t - 0.5).abs() < 1e-12);
            assert!(length(sub(hit.normal, normalize(expected))) < 1e-10);
        }
    }

    #[test]
    fn tilted_cylinder_landings_respect_cap_and_side_slopes() {
        let rotation = [0.6, -0.8, 0., 0.8, 0.6, 0., 0., 0., 1.];
        let part = Collider::new(ShapeKind::Cylinder, [0.; 3], rotation, [2., 2., 4.], false).unwrap();
        let world = CollisionWorld::new(vec![part]);
        // Cap normal is [0.6, 0.8, 0]; the highest side normal has y=0.6.
        // The cap plane and curved side meet at t=0.5 on the rightmost rim.
        let rim = |slope| world.falling_foot([3.9, 1.7, 0.], [-5., -2., 0.], -2., slope, &mut vec![]);
        let (t, hit) = rim(0.75).unwrap();
        assert!((t - 0.5).abs() < 1e-12);
        assert!(length(sub(hit.normal, [0.6, 0.8, 0.])) < 1e-10);
        assert!(rim(0.85).is_none());
        let side = |slope| world.falling_foot([-0.8, 2.1, 0.], [0., -2., 0.], -2., slope, &mut vec![]);
        let (t, hit) = side(0.5).unwrap();
        assert!((t - 0.5).abs() < 1e-12);
        assert!(length(sub(hit.normal, [-0.8, 0.6, 0.])) < 1e-10);
        assert!(side(0.7).is_none());
    }

    #[test]
    fn landing_on_a_cylinder_rim_uses_the_walkable_cap() {
        for sign in [-1., 1.] {
            let rotation = [0., -sign, 0., sign, 0., 0., 0., 0., 1.];
            let part = Collider::new(ShapeKind::Cylinder, [0.; 3], rotation, [2., 2., 4.], false).unwrap();
            let world = CollisionWorld::new(vec![part]);
            let fall = |x| world.falling_foot([x, 3., 0.], [-4., -3., 0.], -2., 0.8, &mut vec![]);
            assert!(fall(3.00000001).is_none());
            for x in [3., 2.99999999] {
                let (t, hit) = fall(x).unwrap();
                assert!((t - 0.5).abs() < 1e-12 && hit.normal == [0., 1., 0.]);
            }
        }
    }

    #[test]
    fn missing_a_disk_rim_leaves_the_lower_floor_in_range() {
        let rotation = [0., -1., 0., 1., 0., 0., 0., 0., 1.];
        let disk = Collider::new(ShapeKind::Cylinder, [0.; 3], rotation, [2., 2., 4.], false).unwrap();
        let floor = Collider::new(ShapeKind::Block, [0., -2., 0.], I, [10., 2., 10.], false).unwrap();
        for parts in [[disk, floor], [floor, disk]] {
            let world = CollisionWorld::new(parts.to_vec());
            for (x, expected) in [(3., 1.), (3.00000001, -1.)] {
                let (_, hit) = world.falling_foot([x, 3., 0.], [-4., -3., 0.], -2., 0.8, &mut vec![]).unwrap();
                assert!((hit.position[1] - expected).abs() < 1e-10);
                assert_eq!(world.collider(hit.collider).maximum[1], expected);
            }
        }
    }

    #[test]
    fn moving_foot_recontacts_after_separation_on_flat_and_curved_surfaces() {
        for kind in [ShapeKind::Block, ShapeKind::Ball, ShapeKind::Cylinder] {
            let part = Collider::new(kind, [0.; 3], I, [2.; 3], false).unwrap();
            let (t, hit) = CollisionWorld::moving_foot(&part, [0., 1., 0.], [0., 1., 0.], -2., 0.8).unwrap();
            assert!((t - 0.5).abs() < 1e-9 && (hit.position[1] - 1.).abs() < 1e-9);
            assert!(CollisionWorld::moving_foot(&part, [0., 1., 0.], [0., 1., 0.], -0.4, 0.8).is_none());
        }
    }

    #[test]
    fn diagonal_fall_at_a_platform_corner_uses_the_floor_normal() {
        let c = Collider::new(ShapeKind::Block, [0.; 3], I, [2.; 3], false).unwrap();
        let world = CollisionWorld::new(vec![c]);
        // At t=0.5 the foot enters the top and side planes together.
        let (t, hit) = world.falling_foot([3., 3., 0.], [-4., -3., 0.], -2., 0.8, &mut vec![]).unwrap();
        assert!((t - 0.5).abs() < 1e-12 && hit.normal == [0., 1., 0.]);
    }

    #[test]
    fn falling_point_just_outside_a_ledge_does_not_land_on_its_corner() {
        let c = Collider::new(ShapeKind::Block, [0.; 3], I, [2.; 3], false).unwrap();
        let world = CollisionWorld::new(vec![c]);
        // The falling point crosses y=1 at t=0.5, moving away from the edge.
        let fall = |x| world.falling_foot([x, 3., 0.], [1., -3., 0.], -2., 0.5, &mut vec![]);
        assert!(fall(0.50000001).is_none());
        let (t, hit) = fall(0.49999999).unwrap();
        assert!((t - 0.5).abs() < 1e-12 && hit.normal == [0., 1., 0.]);
    }

    #[test]
    fn jump_arc_finds_first_underside_before_returning_below_it() {
        let roof = |y| Collider::new(ShapeKind::Block, [1., y + 0.25, 0.], I, [4., 0.5, 4.], false).unwrap();
        let mut scratch = Vec::new();
        // y(t) = 4t(1-t), with peak 1 and sphere radius 0.5.
        let cast = |world: &CollisionWorld, scratch: &mut Vec<u32>| {
            world.jump_head([0.; 3], [2., 4., 0.], -4., 0.5, scratch)
        };
        let world = CollisionWorld::new(vec![roof(1.49), roof(1.25)]);
        let (time, hit) = cast(&world, &mut scratch).unwrap();
        assert_eq!(hit.collider, 1);
        assert!((time - 0.25).abs() < 1e-7);
        assert!(length(sub(hit.position, [0.5, 0.75, 0.])) < 1e-7);
        assert!(cast(&CollisionWorld::new(vec![roof(1.51)]), &mut scratch).is_none());
    }

    #[test]
    fn rotated_box_and_sphere_contacts() {
        // A box rotated 45 degrees about Y: its corner sticks out to x = 2*sqrt(2).
        let c = std::f64::consts::FRAC_1_SQRT_2;
        let rot = [c, 0.0, c, 0.0, 1.0, 0.0, -c, 0.0, c];
        let world = CollisionWorld::new(vec![Collider::new(ShapeKind::Block, [0.0, 0.0, 0.0], rot, [4.0, 4.0, 4.0], false).unwrap()]);
        let mut s = Vec::new();
        let hit = world.raycast([10.0, 0.0, 0.0], [-1.0, 0.0, 0.0], 20.0, &mut s).unwrap();
        assert!((hit.position[0] - 2.0 * 2f64.sqrt()).abs() < 1e-9);
        // The axis-aligned bound would say x=2.83 at z=2.5 too; the real box is not there.
        assert!(world.sphere_contact([2.6, 0.0, 2.6], 0.5, &mut s).is_none());
        let contact = world.sphere_contact([2.0, 0.0, 0.0], 1.0, &mut s).unwrap();
        assert!(contact.depth > 0.0 && contact.normal[0] > 0.5);
        // Beside the rotated box (inside its bounding box): no contact.
        assert!(world.sphere_contact([2.0, 2.3, 2.0], 0.5, &mut s).is_none());
        let contact = world.sphere_contact([0.0, 2.2, 0.0], 0.5, &mut s).unwrap();
        assert!((contact.depth - 0.3).abs() < 1e-9 && contact.normal[1] > 0.99);
    }

    #[test]
    fn wedge_contact_pushes_along_the_slope_normal() {
        let world = CollisionWorld::new(vec![Collider::new(ShapeKind::Wedge, [0.0, 0.0, 0.0], I, [4.0, 4.0, 4.0], false).unwrap()]);
        let mut s = Vec::new();
        // Point above the slope (slope is y = z), 0.3 from it.
        let n = normalize([0.0, 1.0, -1.0]);
        let p = [0.0, 0.0 + n[1] * 0.3, 0.0 + n[2] * 0.3];
        let contact = world.sphere_contact(p, 0.5, &mut s).unwrap();
        assert!((contact.depth - 0.2).abs() < 1e-6, "{contact:?}");
        assert!((dot(contact.normal, n) - 1.0).abs() < 1e-6);
        // Inside the solid near the back face.
        assert!(world.collider(0).contains([0.0, 0.0, 1.5]));
        assert!(!world.collider(0).contains([0.0, 1.5, 0.0]));
    }

    /// The flat grid finds exactly the colliders whose bounds overlap a box:
    /// checked against every collider on a seeded random scene of small,
    /// long and rotated parts, for small and wide query boxes.
    #[test]
    fn grid_queries_equal_a_full_scan() {
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 11) as f64 / (1u64 << 53) as f64
        };
        let mut colliders = Vec::new();
        for i in 0..3000 {
            let (a, c, s) = (next() * 6.3, |v: f64| v.cos(), |v: f64| v.sin());
            let rot = if i % 3 == 0 { [c(a), 0., s(a), 0., 1., 0., -s(a), 0., c(a)] } else { I };
            let long = if i % 97 == 0 { 3000.0 } else if i % 13 == 0 { 120.0 } else { 6.0 };
            let size = [1.0 + next() * long, 1.0 + next() * 8.0, 1.0 + next() * 6.0];
            let center = [next() * 1600.0 - 800.0, next() * 100.0, next() * 1600.0 - 800.0];
            colliders.push(Collider::new(ShapeKind::Block, center, rot, size, false).unwrap());
        }
        let world = CollisionWorld::new(colliders.clone());
        let mut out = Vec::new();
        for q in 0..2000 {
            let half = if q % 10 == 0 { 300.0 } else { next() * 12.0 };
            let c = [next() * 1700.0 - 850.0, next() * 110.0, next() * 1700.0 - 850.0];
            let lo = [c[0] - half, c[1] - half, c[2] - half];
            let hi = [c[0] + half, c[1] + half, c[2] + half];
            world.query(lo, hi, &mut out);
            let mut got = out.clone();
            got.sort_unstable();
            let n = got.len();
            got.dedup();
            assert_eq!(n, got.len(), "query {q} returned an index twice");
            let expected: Vec<u32> = (0..colliders.len() as u32)
                .filter(|&i| { let k = &colliders[i as usize]; (0..3).all(|a| k.maximum[a] >= lo[a] && k.minimum[a] <= hi[a]) })
                .collect();
            assert_eq!(got, expected, "query {q}");
        }
    }

    #[test]
    fn queries_beyond_grid_edges_include_large_parts_and_unbounded_axes() {
        let part = |x, size| Collider::new(ShapeKind::Block, [x, 0., 0.], I, [size, 2., size], false).unwrap();
        let world = CollisionWorld::new(vec![part(-32., 4.), part(0., 4000.), part(32., 4.)]);
        let mut hits = Vec::new();
        world.query([100., -1., 0.], [1e12, 1., 0.], &mut hits);
        assert_eq!(hits, [1]);
        world.query([32., f64::NEG_INFINITY, 0.], [f64::INFINITY, f64::INFINITY, 0.], &mut hits);
        assert_eq!(hits, [1, 2]);
        world.query([f64::NEG_INFINITY; 3], [f64::INFINITY; 3], &mut hits);
        assert_eq!(hits, [1, 0, 2]);
        world.query([-1e12, 0., 1.], [1e12, 0., -1.], &mut hits);
        assert!(hits.is_empty());
    }

    #[test]
    fn sparse_columns_skip_gaps_and_preserve_shared_rows_at_coordinate_limits() {
        let part = |x: i32, z: i32| Collider::new(ShapeKind::Block,
            [x as f64 * CELL + 8., 0., z as f64 * CELL + 8.], I, [2.; 3], false).unwrap();
        let mut parts = Vec::new();
        for x in [-2, 1] {
            for z in -50..50 { parts.push(part(x, z)); }
        }
        parts.push(part(1, 65535 - 50));
        parts.push(parts[200]);
        let world = CollisionWorld::new(parts);
        assert!(world.packed.is_empty());
        assert_eq!(world.columns, [0, 100, 100, 100, 201]);
        assert_eq!(world.rows.len(), 201);
        let mut out = Vec::new();
        for (i, c) in world.colliders.iter().take(200).enumerate() {
            world.query(c.minimum, c.maximum, &mut out);
            assert_eq!(out, [i as u32]);
        }
        let far = world.collider(200).center;
        world.query(far, far, &mut out);
        assert_eq!(out, [200, 201]);
        world.query([-16., -1., -16.], [15., 1., 16.], &mut out);
        assert!(out.is_empty());
        world.query([-96., -1., -32.], [96., 1., 32.], &mut out);
        assert_eq!(out, [48, 49, 50, 51, 148, 149, 150, 151]);
    }

    #[test]
    fn segmented_rays_preserve_inside_exclusion_and_boundary_ties() {
        let block = |pos, size| Collider::new(ShapeKind::Block, pos, I, size, false).unwrap();
        let mut parts = vec![
            block([0.; 3], [600., 8., 600.]),
            block([129., 0., 129.], [2.; 3]),
            block([129., 0., 129.], [2.; 3]),
        ];
        parts.resize(1024, block([0., 50., 0.], [1.; 3]));
        let world = CollisionWorld::new(parts);
        let mut scratch = Vec::new();
        let dir = normalize([1., 0., 1.]);
        let hit = world.raycast([0.; 3], dir, 512. / dir[0], &mut scratch).unwrap();
        assert_eq!(hit.collider, 1);
        assert!((hit.position[0] - 128.).abs() < 1e-9);
        assert!(world.raycast([0.; 3], dir, 127. / dir[0], &mut scratch).is_none());
    }

    #[test]
    fn diagonal_rays_check_oversized_parts_once_and_keep_large_first_ties() {
        let block = |x, z, width| Collider::new(ShapeKind::Block,
            [x, 0., z], I, [width, 4., width], false).unwrap();
        let mut parts = Vec::new();
        for x in 0..64 {
            for z in 0..64 {
                parts.push(block(x as f64 * CELL + 8., z as f64 * CELL + 8., 4.));
            }
        }
        let large_id = parts.len() as u32;
        parts.push(block(206., 206., 400.));
        parts.resize(4500, block(0., 0., 4096.));
        let world = CollisionWorld::new(parts);
        let mut scratch = Vec::new();
        let dir = normalize([1., 0., 1.]);
        let tie = world.raycast([0.; 3], dir, 1500., &mut scratch).unwrap();
        assert_eq!(tie.collider, large_id);
        // From the other side the large block is farther away. Its hit
        // must not hide the closer indexed block in the first segment.
        let near = world.raycast([1024., 0., 1024.], scale(dir, -1.), 1500., &mut scratch).unwrap();
        assert_eq!(near.collider, 4095);
        let inside = world.raycast([10., 0., 10.], dir, 1500., &mut scratch).unwrap();
        assert_eq!(inside.collider, 65);
        assert!(scratch.capacity() <= 256, "scratch capacity {}", scratch.capacity());
    }

    #[test]
    fn tilted_wedge_bounds_match_transformed_vertices_and_keep_the_pivot() {
        let rotation = [0.8, -0.48, 0.36, 0.6, 0.64, -0.48, 0., 0.6, 0.8];
        let center = [-16., 7., 32.];
        for kind in [ShapeKind::Wedge, ShapeKind::CornerWedge] {
            let c = Collider::new(kind, center, rotation, [8., 24., 18.], false).unwrap();
            assert_eq!(c.center, center);
            let mut min = [f64::INFINITY; 3];
            let mut max = [f64::NEG_INFINITY; 3];
            for x in [-4., 4.] {
                for y in [-12., 12.] {
                    for z in [-9., 9.] {
                        if y > 0. && match kind {
                            ShapeKind::Wedge => z < 0.,
                            _ => x < 0. || z > 0.,
                        } { continue; }
                        let delta = c.dir_to_world([x, y, z]);
                        for i in 0..3 {
                            min[i] = min[i].min(center[i] + delta[i]);
                            max[i] = max[i].max(center[i] + delta[i]);
                        }
                    }
                }
            }
            for i in 0..3 {
                assert!((c.minimum[i] - min[i]).abs() < 1e-12);
                assert!((c.maximum[i] - max[i]).abs() < 1e-12);
            }
            let world = CollisionWorld::new(vec![c]);
            let mut scratch = Vec::new();
            for x in -18..=18 {
                for z in -18..=18 {
                    let origin = [center[0] + x as f64, 40., center[2] + z as f64];
                    let dir = [0., -1., 0.];
                    assert_eq!(world.raycast(origin, dir, 80., &mut scratch),
                        world.nearest(origin, dir, 80., 0..1, None));
                }
            }
        }
    }

    #[test]
    fn curved_grid_bounds_follow_physical_radius_and_rotated_axis() {
        let rot = [0.8, 0., 0.6, 0., 1., 0., -0.6, 0., 0.8];
        let ball = Collider::new(ShapeKind::Ball, [8.; 3], rot, [512., 4., 512.], false).unwrap();
        assert_eq!(ball.minimum, [6.; 3]);
        assert_eq!(ball.maximum, [10.; 3]);
        let cylinder = Collider::new(ShapeKind::Cylinder, [0.; 3], rot, [10., 4., 512.], false).unwrap();
        for (axis, extent) in [5.2, 2., 4.6].into_iter().enumerate() {
            assert!((cylinder.maximum[axis] - extent).abs() < 1e-12);
            assert!((cylinder.minimum[axis] + extent).abs() < 1e-12);
        }
        let world = CollisionWorld::new(vec![ball, cylinder]);
        assert!(world.large.is_empty());
        assert_eq!(world.cell_items.len(), 5);
        let mut scratch = Vec::new();
        for x in -12..=20 {
            for z in -12..=20 {
                let origin = [x as f64 * 0.5, 20., z as f64 * 0.5];
                let direction = [0., -1., 0.];
                let expected = world.nearest(origin, direction, 30., 0..2, None);
                assert_eq!(world.raycast(origin, direction, 30., &mut scratch), expected);
            }
        }
    }

    #[test]
    fn distant_curved_hits_preserve_radius_and_normal() {
        for kind in [ShapeKind::Ball, ShapeKind::Cylinder] {
            let shape = Collider::new(kind, [0.; 3], I, [2.; 3], false).unwrap();
            let dir = [0., 0., 1.];
            assert_eq!(shape.raycast([0., 1.01, -1e9], dir, 2e9), None);
            assert_eq!(shape.raycast([0., 0., -1e9], dir, 2e9),
                Some((1e9 - 1., [0., 0., -1.])));
            assert_eq!(shape.raycast([0., 0., -1e9], dir, 1e9 - 2.), None);
        }
    }

    #[test]
    fn shallow_rays_hit_cylinder_side_before_end_cap() {
        let shape = Collider::new(ShapeKind::Cylinder, [0.; 3], I, [200., 2., 2.], false).unwrap();
        let dir = normalize([1., -0.00002, 0.]);
        let start = [-100., 1.001, 0.];
        let (t, normal) = shape.raycast(start, dir, 200.).unwrap();
        assert!((t - 50. / dir[0]).abs() < 1e-8);
        assert_eq!(normal, [0., 1., 0.]);
        assert_eq!(shape.raycast(start, dir, 49.), None);
    }

    #[test]
    fn remote_diagonal_rays_only_search_the_crossed_grid_interval() {
        let mut parts = Vec::new();
        for x in -32..32 {
            for z in -32..32 {
                parts.push(Collider::new(ShapeKind::Block,
                    [x as f64 * CELL + 8., 0., z as f64 * CELL + 8.], I, [4.; 3], false).unwrap());
            }
        }
        parts.push(Collider::new(ShapeKind::Block, [2000., 0., 2000.], I, [400.; 3], false).unwrap());
        let world = CollisionWorld::new(parts);
        let mut scratch = Vec::new();
        for (origin, direction) in [
            ([-100000., 0., -100000.], [1., 0., 1.]),
            ([-100000., 0., -99992.], [1., 0., 1.]),
            ([100000., 0., 100000.], [-1., 0., -1.]),
            ([100000., 0., -100000.], [-1., 0., 1.]),
            ([-100000., 0., -98000.], [1., 0., 1.]),
        ] {
            let dir = normalize(direction);
            let expected = world.nearest(origin, dir, 300000., 0..world.len() as u32, None);
            assert_eq!(world.raycast(origin, dir, 300000., &mut scratch), expected);
            assert!(scratch.capacity() <= 256, "scratch capacity {}", scratch.capacity());
        }
    }

    #[test]
    fn long_diagonal_rays_bound_scratch_and_match_exhaustive_hits() {
        let mut parts = Vec::new();
        for x in -64..64 {
            for z in -64..64 {
                parts.push(Collider::new(ShapeKind::Block,
                    [x as f64 * CELL + 8., 0., z as f64 * CELL + 8.], I, [4.; 3], false).unwrap());
            }
        }
        let world = CollisionWorld::new(parts);
        let mut scratch = Vec::new();
        for (origin, direction) in [
            ([-1024., 0., -1024.], [1., 0., 1.]),
            ([1024., 0., 1024.], [-1., 0., -1.]),
            ([-1024., 0., -1016.], [1., 0., 1.]),
            ([-1024., 45., 1024.], [1., -0.03, -1.]),
        ] {
            let dir = normalize(direction);
            let expected = world.colliders.iter().enumerate().filter_map(|(i, c)| {
                c.raycast(origin, dir, 3000.).map(|(t, _)| (t, i as u32))
            }).min_by(|a,b| a.0.total_cmp(&b.0));
            let hit = world.raycast(origin, dir, 3000., &mut scratch);
            assert_eq!(hit.map(|h| (h.distance, h.collider)), expected);
            assert!(scratch.capacity() <= 512, "scratch capacity {}", scratch.capacity());
        }
    }

    #[test]
    fn sparse_singletons_need_no_offset_array_until_a_shared_cell() {
        let mut parts = (0..1000).map(|i| Collider::new(ShapeKind::Block,
            [i as f64 * 64. + 8., 0., 8.], I, [2.; 3], false).unwrap()).collect::<Vec<_>>();
        let world = CollisionWorld::new(parts.clone());
        assert_eq!(world.cell_starts, [1000]);
        let mut hits = Vec::new();
        let p = parts[999].center;
        world.query(p, p, &mut hits);
        assert_eq!(hits, [999]);
        parts.push(parts[998]);
        let shared = CollisionWorld::new(parts);
        let q = shared.collider(998).center;
        shared.query(q, q, &mut hits);
        assert_eq!(hits, [998, 1000]);
        shared.query(p, p, &mut hits);
        assert_eq!(hits, [999]);
    }

    #[test]
    fn sparse_grid_preserves_cells_across_packing_boundary() {
        for width in [65535, 65536, 1000000] {
            let origin = -500000;
            let part = |x: i32, z: i32| Collider::new(ShapeKind::Block,
                [x as f64 * CELL + 8., 0., z as f64 * CELL + 8.], I, [2.; 3], false).unwrap();
            let far = origin + width;
            let big = Collider::new(ShapeKind::Block, [0.; 3], I, [4096.; 3], false).unwrap();
            let world = CollisionWorld::new(vec![part(far, far), big, part(origin, far),
                part(far, origin), part(origin, origin), part(far, far)]);
            assert_eq!(world.large, [1]);
            if width == 65535 {
                assert_eq!(world.packed, [0, 65535, 0xffff0000, u32::MAX]);
            } else {
                assert_eq!(world.cell_keys, [(origin, origin), (origin, far), (far, origin), (far, far)]);
            }
            assert_eq!(world.cell_items, [4, 2, 3, 0, 5]);
            assert_eq!(world.cell_starts, [0, 1, 2, 3, 5]);
            let mut hits = Vec::new();
            let p = world.collider(0).center;
            world.query(p, p, &mut hits);
            assert_eq!(hits, [0, 5]);
        }
    }

    #[test]
    fn direct_grid_handles_empty_rows_and_queries_crossing_its_edges() {
        let mut parts = Vec::new();
        for x in -8..8 {
            for z in -8..8 {
                if x == 0 || z == 0 { continue; }
                parts.push(Collider::new(ShapeKind::Block,
                    [x as f64 * CELL + 8., 0., z as f64 * CELL + 8.], I, [2.; 3], false).unwrap());
            }
        }
        parts.extend_from_within(..);
        let world = CollisionWorld::new(parts);
        assert_eq!(world.depth, 16);
        assert!(world.cell_keys.is_empty());
        assert_eq!(world.cell_starts.len(), 257);
        let mut hits = Vec::new();
        for (lo, hi) in [(-150., -100.), (-8., 8.), (0., 64.), (114., 148.), (160., 240.)] {
            world.query([lo, -2., lo], [hi, 2., hi], &mut hits);
            let expected: Vec<_> = world.colliders.iter().enumerate()
                .filter(|(_, c)| [0, 2].iter().all(|&i| c.minimum[i] <= hi && c.maximum[i] >= lo))
                .map(|(i, _)| i as u32).collect();
            assert_eq!(hits, expected);
        }
    }

    #[test]
    fn dense_grid_preserves_empty_cells_negative_coordinates_and_large_order() {
        let a = Collider::new(ShapeKind::Block, [-24., 0., -24.], I, [8.; 3], false).unwrap();
        let b = Collider::new(ShapeKind::Block, [16., 0., 16.], I, [8.; 3], false).unwrap();
        let large = Collider::new(ShapeKind::Block, [0.; 3], I, [2000.; 3], false).unwrap();
        let mut parts = vec![a, large, b, large];
        parts.extend([a, b].into_iter().cycle().take(200));
        let world = CollisionWorld::new(parts);
        assert_eq!(world.cell_keys, [(-2,-2), (0,0), (0,1), (1,0), (1,1)]);
        assert_eq!(world.cell_starts, [0, 101, 202, 303, 404, 505]);
        let mut out = Vec::new();
        world.query([-32.; 3], [32.; 3], &mut out);
        assert_eq!(&out[..4], &[1, 3, 0, 2]);
        assert!(out[4..].iter().copied().eq(4..204));
        world.query([-8.; 3], [-8.; 3], &mut out);
        assert_eq!(out, [1, 3]);
    }

    #[test]
    fn wide_queries_keep_large_first_order_without_duplicate_scratch_entries() {
        let small = Collider::new(ShapeKind::Block, [0.; 3], I, [240., 2., 240.], false).unwrap();
        let large = Collider::new(ShapeKind::Block, [0.; 3], I, [400., 2., 400.], false).unwrap();
        let high = Collider::new(ShapeKind::Block, [0., 50., 0.], I, [400., 2., 400.], false).unwrap();
        let mut parts = vec![small, large, high, small, large, small];
        // Keep the 200-stud case on the grid and the 1000-stud one on
        // the full scan, with the same matching parts in both.
        parts.resize(800, Collider::new(ShapeKind::Block, [3000.; 3], I, [1.; 3], false).unwrap());
        let world = CollisionWorld::new(parts);
        let mut out = Vec::with_capacity(5);
        for half in [1000., 200., 10., 0.] {
            world.query([-half, -1., -half], [half, 1., half], &mut out);
            assert_eq!(out, [1, 4, 0, 3, 5]);
            assert_eq!(out.capacity(), 5, "half width {half}");
        }
    }

    #[test]
    fn grid_queries_find_only_nearby_colliders_and_large_parts() {
        let mut colliders = Vec::new();
        for i in 0..1000 {
            colliders.push(Collider::new(ShapeKind::Block, [i as f64 * 10.0, 0.0, 0.0], I, [2.0, 2.0, 2.0], false).unwrap());
        }
        colliders.push(Collider::new(ShapeKind::Block, [0.0, -10.0, 0.0], I, [20000.0, 2.0, 20000.0], false).unwrap());
        let world = CollisionWorld::new(colliders);
        let mut out = Vec::new();
        world.query([495.0, -20.0, -5.0], [515.0, 5.0, 5.0], &mut out);
        out.sort_unstable();
        assert_eq!(out, vec![50, 51, 1000]);
        world.query([495.0, 5.0, -5.0], [515.0, 6.0, 5.0], &mut out);
        assert!(out.is_empty());
    }
}
