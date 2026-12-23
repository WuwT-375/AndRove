//! Model placement, separate from Humanoid walking and pivot-offset placement.
use super::*;
use crate::rust_host::geometry::{self, FixedGeometry, PosedPrimitive};

const MAX_PAIRS: usize = 1_000_000;

fn containing_root(ctx: &WorldRef, id: &str) -> mlua::Result<Option<String>> {
    let mut current = id.to_owned();
    let mut seen = HashSet::new();
    loop {
        if world::is_a(ctx, &current, "Workspace") || world::is_a(ctx, &current, "WorldModel") {
            return Ok(Some(current));
        }
        if !seen.insert(current.clone()) || seen.len() > MAX_NODES {
            return Err(err("MoveTo found an invalid hierarchy"));
        }
        let parent = ctx
            .borrow()
            .nodes
            .get(&current)
            .and_then(|node| node.parent.clone());
        let Some(parent) = parent else {
            return Ok(None);
        };
        current = parent;
    }
}

struct BoxPose {
    frame: Frame,
    half: [f64; 3],
    shape: u8,
    mesh: Option<Box<MeshRef>>,
}

struct MeshRef {
    id: String,
    local: std::cell::OnceCell<Option<FixedGeometry>>,
}

// Moving upward cannot change a box's horizontal projection. Group nearby
// parts once so a sparse model doesn't test every part against every obstacle.
#[derive(Clone, Copy)]
struct Footprint {
    min: [f64; 2],
    max: [f64; 2],
    bottom: f64,
    top: f64,
}

impl BoxPose {
    fn footprint(&self) -> Footprint {
        let [rx, ry, rz] = [0, 1, 2].map(|row| {
            (0..3).map(|i| self.frame.r[3 * row + i].abs() * self.half[i]).sum::<f64>()
        });
        let [x, y, z] = self.frame.p;
        Footprint {
            min: [x - rx, z - rz],
            max: [x + rx, z + rz],
            bottom: y - ry,
            top: y + ry,
        }
    }
}

impl Footprint {
    fn can_reach(self, other: Self) -> bool {
        // The lift can reach higher obstacles but never ones already below.
        self.bottom <= other.top
            && (0..2).all(|i| self.min[i] <= other.max[i] && other.min[i] <= self.max[i])
    }

    fn union(self, other: Self) -> Self {
        Self {
            min: std::array::from_fn(|i| self.min[i].min(other.min[i])),
            max: std::array::from_fn(|i| self.max[i].max(other.max[i])),
            bottom: self.bottom.min(other.bottom),
            top: self.top.max(other.top),
        }
    }
}

struct Branch {
    bounds: Footprint,
    // Index immediately after this subtree in preorder.
    skip: usize,
    leaf: std::ops::Range<usize>,
}

fn index_parts(parts: &mut [(Footprint, BoxPose)], start: usize, tree: &mut Vec<Branch>) {
    let bounds = parts.iter().map(|p| p.0).reduce(Footprint::union).unwrap();
    let index = tree.len();
    tree.push(Branch { bounds, skip: 0, leaf: start..start + parts.len() });
    if parts.len() > 8 {
        let horizontal = usize::from(bounds.max[1] - bounds.min[1] > bounds.max[0] - bounds.min[0]);
        let axis = if bounds.top - bounds.bottom > bounds.max[horizontal] - bounds.min[horizontal] {
            1
        } else {
            horizontal * 2
        };
        let mid = parts.len() / 2;
        parts.select_nth_unstable_by(mid, |a, b| {
            a.1.frame.p[axis].total_cmp(&b.1.frame.p[axis])
        });
        tree[index].leaf = 0..0;
        let (left, right) = parts.split_at_mut(mid);
        index_parts(left, start, tree);
        index_parts(right, start + mid, tree);
    }
    tree[index].skip = tree.len();
}

fn optional_box_pose(ctx: &WorldRef, id: &str, frame: Frame) -> mlua::Result<Option<BoxPose>> {
    let Ok(size) = world::get_property(ctx, id, "Size") else {
        return Ok(None);
    };
    let Some(size) = size["$vector3"].as_array().filter(|size| size.len() == 3) else {
        return Ok(None);
    };
    let mut half = [0.; 3];
    for (out, value) in half.iter_mut().zip(size) {
        let size = value
            .as_f64()
            .filter(|n| n.is_finite() && *n >= 0. && *n <= f32::MAX as f64)
            .ok_or_else(|| err("MoveTo requires a finite, non-negative part Size"))?;
        *out = size * 0.5;
    }
    let w = ctx.borrow();
    let shape = geometry::simulation_shape(&w, id);
    let mesh = geometry::moving_mesh(&w, id).then(|| Box::new(MeshRef {
        id: id.to_owned(),
        local: Default::default(),
    }));
    Ok(Some(BoxPose { frame, half, shape, mesh }))
}

impl BoxPose {
    fn local_geometry(&self, ctx: &WorldRef) -> Option<&FixedGeometry> {
        let mesh = self.mesh.as_ref()?;
        mesh.local.get_or_init(|| FixedGeometry::local(ctx, &mesh.id)).as_ref()
    }

    fn primitive(&self, position: [f64; 3]) -> PosedPrimitive {
        PosedPrimitive {
            position, rotation: self.frame.r, size: self.half.map(|h| 2. * h), shape: self.shape.into(),
        }
    }
}

// Each convex piece can block a different range of heights. Keep the gaps
// between them, including the case where both models have multiple pieces.
fn mesh_heights(
    ctx: &WorldRef, a: &BoxPose, b: &BoxPose, range: (f64, f64),
    scratch: &mut Vec<(f64, f64)>,
) -> bool {
    let source = a.local_geometry(ctx);
    let target = b.local_geometry(ctx);
    if source.is_none() && target.is_none() { return false; }
    let (low, high) = range;
    let [x, y, z] = a.frame.relative_to(b.frame.p).p;
    let start = a.primitive([x, y + low, z]);
    let end = [x, y + high, z];
    scratch.clear();
    if FixedGeometry::placement_intervals(
        &start, source, end, &b.primitive([0.; 3]), target, scratch,
    ).is_none() {
        return false;
    }
    for (entry, exit) in scratch.iter_mut() {
        *entry += low;
        *exit += low;
    }
    scratch.retain(|&(entry, exit)| exit > 0. && exit > entry + 1e-8);
    true
}

// Sweep the sphere center along world Y in box space. Between crossings
// of the six face planes, the closest feature stays fixed and squared
// distance is quadratic. A tangent touches but never occupies the box.
fn sphere_box_heights(a: &BoxPose, b: &BoxPose) -> Option<(f64, f64)> {
    let (ball, block) = if a.shape == 0 { (a, b) } else { (b, a) };
    let radius = ball.half.into_iter().fold(f64::INFINITY, f64::min);
    let [x, y, z] = a.frame.relative_to(b.frame.p).p;
    // Reversing the pair only negates the local point, leaving distance
    // unchanged. Parameterize by center separation, not absolute altitude.
    let r = block.frame.r;
    let p = [0, 1, 2].map(|i| x * r[i] + z * r[6 + i]);
    let v = [r[3], r[4], r[5]];
    let extent = radius + (0..3).map(|i| block.half[i] * v[i].abs()).sum::<f64>();
    let (low,high) = geometry::sphere_box_interval(p,v,block.half,radius,-extent,extent,false)?;
    (high > y).then_some((low - y, high - y))
}

fn sphere_obstacle_heights(a: &BoxPose, b: &BoxPose) -> Option<(f64, f64)> {
    let (ball, part, sign) = if a.shape == 0 { (a,b,1.) } else { (b,a,-1.) };
    let radius = ball.half.into_iter().fold(f64::INFINITY, f64::min);
    let start = ball.frame.relative_to(part.frame.p).p;
    // When the obstacle moves, reflect the vertical axis so that the
    // stationary ball moves upward relative to the obstacle instead.
    let mut r = part.frame.r;
    for v in &mut r[3..6] { *v *= sign; }
    let p = [start[0],start[1]*sign,start[2]];
    if part.shape == 2 {
        geometry::sphere_cylinder_heights(p,radius,r,part.half)
    } else {
        geometry::sphere_ramp_heights(p,radius,r,part.half,part.shape == 4)
    }
}

// Upright prisms have constant horizontal sections. A sweep can report
// contact for the entire height of a tangent side, even with no penetration.
fn upright_cylinder_heights(a: &BoxPose, b: &BoxPose) -> Option<(f64, f64)> {
    let (drum, other) = if a.shape == 2 { (a, b) } else { (b, a) };
    let [x, y, z] = a.frame.relative_to(b.frame.p).p;
    let radius = drum.half[1].min(drum.half[2]);
    let height = if other.shape == 2 {
        if x.hypot(z) >= radius + other.half[1].min(other.half[2]) { return None; }
        other.half[0]
    } else {
        let r = other.frame.r;
        let gap = |i: usize| {
            let projection = (x*r[i] + z*r[6+i]) / r[i].hypot(r[6+i]);
            (projection.abs() - other.half[i]).max(0.)
        };
        if gap(0).hypot(gap(2)) >= radius { return None; }
        other.half[1]
    };
    let span = height + drum.half[0];
    (span > y).then_some((-span - y, span - y))
}

// At each height a horizontal drum is a rectangle with constant length
// and variable half-width. Find the narrowest section that reaches the
// other footprint, then invert the circular profile to get the lift.
fn horizontal_drum_heights(drum: &BoxPose, other: &BoxPose, delta: [f64; 3]) -> Option<(f64, f64)> {
    let [x, y, z] = delta;
    let r = drum.frame.r;
    let norm = r[0].hypot(r[6]);
    let (u, v) = (r[0] / norm, r[6] / norm);
    let along = (x*u + z*v).abs();
    let across = (z*u - x*v).abs();
    let half = drum.half[0];
    let radius = drum.half[1].min(drum.half[2]);
    let chord = |radius: f64, gap: f64| {
        (gap < radius).then(|| ((radius-gap)*(radius+gap)).sqrt())
    };
    let rot = other.frame.r;
    let span = if other.shape == 1 {
        // Separating axes: drum length, drum width and both block axes.
        // All four must overlap simultaneously, even at a rotated cap.
        let mut reach = [0.; 2];
        let mut gap = 0_f64;
        for i in [0, 2] {
            let len = rot[i].hypot(rot[6+i]);
            let (a, b) = (rot[i] / len, rot[6+i] / len);
            let parallel = (u*a + v*b).abs();
            let cross = (u*b - v*a).abs();
            reach[0] += parallel * other.half[i];
            reach[1] += cross * other.half[i];
            let remaining = (x*a + z*b).abs() - other.half[i] - parallel * half;
            if cross > f32::EPSILON as f64 {
                gap = gap.max(remaining / cross);
            } else if remaining >= 0. {
                return None;
            }
        }
        if along >= half + reach[0] { return None; }
        other.half[1] + chord(radius, gap.max(across - reach[1]))?
    } else {
        let side = other.half[1].min(other.half[2]);
        let cap = other.half[0];
        if rot[0].hypot(rot[6]) <= f32::EPSILON as f64 {
            let width = chord(side, (along - half).max(0.))?;
            cap + chord(radius, (across - width).max(0.))?
        } else if (u*rot[6] - v*rot[0]).abs() <= f32::EPSILON as f64 {
            if along >= half + cap { return None; }
            chord(radius + side, across)?
        } else if (u*rot[0] + v*rot[6]).abs() <= f32::EPSILON as f64 {
            chord(radius, (across - cap).max(0.))? + chord(side, (along - half).max(0.))?
        } else {
            // For two horizontal sections with half-widths p and q, the
            // four rectangle axes give two independent lower bounds and
            // two coupled ones: p+c*q >= d and c*p+q >= e.
            let len = rot[0].hypot(rot[6]);
            let (a, b) = (rot[0]/len, rot[6]/len);
            let c = (u*a + v*b).abs();
            let s = (u*b - v*a).abs();
            let p_min = (((x*a + z*b).abs() - cap - half*c)/s).max(0.);
            let q_min = ((along - half - cap*c)/s).max(0.);
            let d = across - cap*s;
            let e = (z*a - x*b).abs() - half*s;
            let mut low = p_min.max(d - c*side).max((e - side)/c);
            if low >= radius || q_min >= side { return None; }
            // The sum of the two chord heights is concave. At the
            // minimum feasible q for each p, its maximum is either an
            // endpoint, a change of active constraint or a stationary
            // point. Bisect the slope, including the corners.
            let mut high = radius.min(low.max(d - c*q_min).max((e - q_min)/c));
            let width = |p: f64| q_min.max((d-p)/c).max(e-c*p);
            let height = |r: f64, w: f64| ((r-w).max(0.)*(r+w)).sqrt();
            for _ in 0..48 {
                if high - low <= 1e-12 { break; }
                let p = (low + high)*0.5;
                let q = width(p);
                let slope = if q == q_min { 0. } else if q == e-c*p { c } else { c.recip() };
                if slope*q*height(radius,p) > p*height(side,q) {
                    low = p;
                } else {
                    high = p;
                }
            }
            height(radius,high) + height(side,width(high))
        }
    };
    (span > y).then_some((-span - y, span - y))
}

// For wedges the top edge (or corner) is offset from the center. Project
// the base and top separately; a symmetric box radius loses the slope.
fn ramp_heights(a: &BoxPose, b: &BoxPose) -> Option<(f64, f64)> {
    type Axis = [f64; 3];
    let dot = |u: Axis, v: Axis| u[0]*v[0] + u[1]*v[1] + u[2]*v[2];
    let cross = |u: Axis, v: Axis| [
        u[1]*v[2] - u[2]*v[1], u[2]*v[0] - u[0]*v[2], u[0]*v[1] - u[1]*v[0],
    ];
    let features = |p: &BoxPose| {
        let r = p.frame.r;
        let [x,y,z]: [Axis;3] = std::array::from_fn(|i| [r[i], r[i+3], r[i+6]]);
        let scaled: [Axis;3] = std::array::from_fn(|i| [x,y,z][i].map(|v| v*p.half[i]));
        let [dx,dy,dz] = scaled;
        let mut faces = [x,y,z,[0.;3],[0.;3]];
        let mut edges = [x,y,z,[0.;3],[0.;3],[0.;3]];
        let (nf,ne) = match p.shape {
            3 => {
                edges[3] = std::array::from_fn(|i| dy[i]+dz[i]);
                faces[3] = cross(x,edges[3]);
                (4,4)
            }
            4 => {
                edges[3] = std::array::from_fn(|i| dy[i]+dx[i]);
                edges[4] = std::array::from_fn(|i| dy[i]-dz[i]);
                edges[5] = std::array::from_fn(|i| dy[i]+dx[i]-dz[i]);
                faces[3] = cross(z,edges[3]);
                faces[4] = cross(x,edges[4]);
                (5,6)
            }
            _ => (3,3),
        };
        let shape = p.shape;
        let project = move |axis: Axis| {
            let [x,y,z] = scaled.map(|v| dot(v,axis));
            let base = x.abs()+z.abs();
            match shape {
                3 => ((-base-y).min(y+z-x.abs()), (base-y).max(y+z+x.abs())),
                4 => ((-base-y).min(x+y-z), (base-y).max(x+y-z)),
                _ => (-base-y.abs(), base+y.abs()),
            }
        };
        (faces,nf,edges,ne,project)
    };
    let (fa,na,ea,ma,pa) = features(a);
    let (fb,nb,eb,mb,pb) = features(b);
    let delta = a.frame.relative_to(b.frame.p).p;
    let mut low = f64::NEG_INFINITY;
    let mut high = f64::INFINITY;
    let edge_axes = ea[..ma].iter().flat_map(|&u| eb[..mb].iter().map(move |&v| cross(u,v)));
    for axis in fa[..na].iter().chain(&fb[..nb]).copied().chain(edge_axes) {
        let len = dot(axis,axis).sqrt();
        if len < 1e-12 { continue; }
        let axis = axis.map(|v| v/len);
        let (amin,amax) = pa(axis);
        let (bmin,bmax) = pb(axis);
        let offset = dot(delta,axis);
        let start = bmin-amax-offset;
        let end = bmax-amin-offset;
        if axis[1].abs() < 1e-12 {
            if start >= -1e-9 || end <= 1e-9 { return None; }
        } else {
            let (u,v) = (start/axis[1],end/axis[1]);
            low = low.max(u.min(v));
            high = high.min(u.max(v));
            if high <= low+1e-8 || high <= 0. { return None; }
        }
    }
    Some((low,high))
}

// Intersect all 15 separating-axis constraints to get the open interval of
// upward translations that would intersect two oriented part bounds. Touching
// faces are allowed, so a model on a floor does not move on every call.
fn blocked_heights(a: &BoxPose, b: &BoxPose) -> Option<(f64, f64)> {
    if matches!((a.shape,b.shape), (0,2..=4) | (2..=4,0)) {
        return sphere_obstacle_heights(a,b);
    }
    if matches!((a.shape,b.shape), (3 | 4, 1 | 3 | 4) | (1, 3 | 4)) {
        return ramp_heights(a,b);
    }
    if matches!((a.shape, b.shape), (1, 2) | (2, 1 | 2)) {
        let upright = |p: &BoxPose| {
            let axis = usize::from(p.shape == 1);
            p.frame.r[axis].hypot(p.frame.r[6 + axis]) <= f32::EPSILON as f64
        };
        if upright(a) && upright(b) {
            return upright_cylinder_heights(a, b);
        }
        let horizontal = |p: &BoxPose| p.shape == 2 && p.frame.r[3].abs() <= f32::EPSILON as f64;
        let (drum, other) = if horizontal(a) { (a, b) } else { (b, a) };
        if horizontal(drum) && (upright(other) || horizontal(other)) {
            return horizontal_drum_heights(drum, other, a.frame.relative_to(b.frame.p).p);
        }
    }
    if matches!((a.shape, b.shape), (0, 1) | (1, 0)) {
        return sphere_box_heights(a, b);
    }
    if a.shape == 0 && b.shape == 0 {
        let radius = |p: &BoxPose| p.half.into_iter().fold(f64::INFINITY, f64::min);
        let r = radius(a) + radius(b);
        let [x, y, z] = a.frame.relative_to(b.frame.p).p;
        let span = r * r - x * x - z * z;
        if span <= 0. { return None; }
        let dy = span.sqrt();
        return (dy > y).then_some((-y - dy, -y + dy));
    }
    let axes =
        |f: Frame| -> [[f64; 3]; 3] { std::array::from_fn(|i| [f.r[i], f.r[3 + i], f.r[6 + i]]) };
    let aa = axes(a.frame);
    let bb = axes(b.frame);
    let cross = |a: [f64; 3], b: [f64; 3]| {
        [
            a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0],
        ]
    };
    let dot = |a: [f64; 3], b: [f64; 3]| a.iter().zip(b).map(|(x, y)| x * y).sum::<f64>();
    let delta = std::array::from_fn(|i| a.frame.p[i] - b.frame.p[i]);
    let mut low = f64::NEG_INFINITY;
    let mut high = f64::INFINITY;
    for axis in aa
        .into_iter()
        .chain(bb)
        .chain(aa.into_iter().flat_map(|x| bb.map(|y| cross(x, y))))
    {
        if dot(axis, axis) < 1e-20 {
            continue;
        }
        let radius = (0..3)
            .map(|i| a.half[i] * dot(axis, aa[i]).abs() + b.half[i] * dot(axis, bb[i]).abs())
            .sum::<f64>();
        let distance = dot(axis, delta);
        if axis[1].abs() < 1e-12 {
            if distance.abs() >= radius - 1e-9 {
                return None;
            }
        } else {
            let first = (-radius - distance) / axis[1];
            let last = (radius - distance) / axis[1];
            low = low.max(first.min(last));
            high = high.min(first.max(last));
            if high <= low || high <= 0. {
                return None;
            }
        }
    }
    if !high.is_finite() || high <= 0. { return None; }
    if (a.shape == 1 && b.shape == 1) || a.shape > 5 || b.shape > 5 {
        return Some((low, high));
    }

    // A convex pair has a single contact interval along the vertical.
    // Sweep inward from both ends of its box interval to find the actual
    // entry and exit. Work relative to b to avoid large world coordinates.
    let fixed = b.primitive([0.; 3]);
    let sweep = |from: f64, to: f64| {
        let moving = a.primitive([delta[0], delta[1] + from, delta[2]]);
        match moving.sweep_against(&fixed, 1, to - from) {
            Ok(Some((d, _, _))) => Some(from + d),
            Ok(None) => None,
            // Keep the conservative bound if the geometry solver stalls.
            Err(_) => Some(from),
        }
    };
    let enter = sweep(low, high)?;
    let leave = sweep(high, low)?;
    (leave > 0. && leave > enter + 1e-8).then_some((enter, leave))
}

fn lift(ctx: &WorldRef, id: &str, ids: &[String], next: &[Record]) -> mlua::Result<f64> {
    // Only the containing WorldRoot participates; parts in storage and other
    // WorldModels must not obstruct this model.
    let Some(root) = containing_root(ctx, id)? else {
        return Ok(0.);
    };
    let mut moving = Vec::new();
    for record in next.iter().filter(|record| record.kind == Kind::Part) {
        if let Some(box_pose) = optional_box_pose(ctx, &record.id, record.frame)? {
            moving.push((box_pose.footprint(), box_pose));
        }
    }
    if moving.is_empty() {
        return Ok(0.);
    }
    let mut tree = Vec::new();
    index_parts(&mut moving, 0, &mut tree);
    let mut excluded: HashSet<&str> = ids.iter().map(String::as_str).collect();
    // Welded members outside the model move with it, not against it.
    excluded.extend(next.iter().map(|record| record.id.as_str()));
    // Only test overhead obstacles once a lower collision can reach them.
    // A rotated box's projected bottom is a lower bound, not proof of contact.
    let mut overhead = Vec::new();
    let mut intervals = Vec::new();
    let mut pairs = 0usize;
    let mut scratch = Vec::new();
    let mut branches = 0usize;
    let mut test = |obstacle: BoxPose, intervals: &mut Vec<(f64, f64)>| -> mlua::Result<()> {
        let area = obstacle.footprint();
        let mut index = 0;
        while index < tree.len() {
            // Bound traversal too: overlapping group bounds can otherwise
            // cost quadratic work even when all individual boxes miss.
            branches += 1;
            if branches > MAX_PAIRS * 8 {
                return Err(err("MoveTo spatial query budget exceeded"));
            }
            let branch = &tree[index];
            if !branch.bounds.can_reach(area) {
                index = branch.skip;
                continue;
            }
            index += 1;
            for (bounds, part) in &moving[branch.leaf.clone()] {
                if !bounds.can_reach(area) {
                    continue;
                }
                pairs += 1;
                if pairs > MAX_PAIRS {
                    return Err(err("MoveTo collision query budget exceeded"));
                }
                if let Some(interval) = blocked_heights(part, &obstacle) {
                    if (part.mesh.is_some() || obstacle.mesh.is_some())
                        && mesh_heights(ctx, part, &obstacle, interval, &mut scratch)
                    {
                        pairs += scratch.len().saturating_sub(1);
                        if pairs > MAX_PAIRS {
                            return Err(err("MoveTo collision query budget exceeded"));
                        }
                        intervals.append(&mut scratch);
                    } else {
                        intervals.push(interval);
                    }
                }
            }
        }
        Ok(())
    };
    let span = tree[0].bounds;
    let mut visit = |obstacle: BoxPose| -> mlua::Result<()> {
        let area = obstacle.footprint();
        if !span.can_reach(area) {
            return Ok(());
        }
        if area.bottom > span.top {
            if overhead.len() >= MAX_PAIRS {
                return Err(err("MoveTo overhead query budget exceeded"));
            }
            overhead.push((area.bottom - span.top, obstacle));
            return Ok(());
        }
        test(obstacle, &mut intervals)
    };
    for candidate in descendants(ctx, &root)? {
        let terrain = world::is_a(ctx, &candidate, "Terrain");
        if excluded.contains(candidate.as_str())
            || (!terrain && !world::is_a(ctx, &candidate, "BasePart"))
            || world::get_property(ctx, &candidate, "CanCollide")
                .ok()
                .and_then(|v| v.as_bool())
                == Some(false)
        {
            continue;
        }
        if containing_root(ctx, &candidate)?.as_deref() != Some(root.as_str()) {
            continue;
        }
        if terrain {
            // Received terrain faces are already in world space. Recenter
            // them once so the same relative sweeps used for mesh parts
            // preserve holes, slopes and disconnected decks.
            if let Some(mesh) = FixedGeometry::load(ctx, &candidate) {
                let (low,high) = mesh.translated_bounds([0.;3]);
                let center = std::array::from_fn(|i| (low[i]+high[i])*0.5);
                let mut obstacle = BoxPose {
                    mesh: None,
                    shape: 1,
                    frame: Frame { p:center, ..Frame::identity() },
                    half: std::array::from_fn(|i| (high[i]-low[i])*0.5),
                };
                if span.can_reach(obstacle.footprint()) {
                    let mut local = mesh.at_pose(&obstacle.primitive(center.map(|v| -v)));
                    if moving.len() >= 32 {
                        local.index_triangles(local.bytes() + 256 * 1024);
                    }
                    obstacle.mesh = Some(Box::new(MeshRef {
                        id: candidate.clone(),
                        local: std::cell::OnceCell::from(Some(local)),
                    }));
                    visit(obstacle)?;
                }
            }
            // A lift onto one obstacle may reach another above it. Include
            // the whole column, but only within the model's horizontal span.
            let area = tree[0].bounds;
            let mut result = Ok(());
            crate::rust_host::geometry::terrain_voxels::touches_solid(
                ctx, &candidate, [area.min[0], area.bottom, area.min[1]],
                [area.max[0], f64::MAX, area.max[1]],
                |low, high| {
                    result = visit(BoxPose {
                        mesh: None,
                        shape: 1,
                        frame: Frame {
                            p: std::array::from_fn(|i| (low[i] + high[i]) * 0.5),
                            ..Frame::identity()
                        },
                        half: std::array::from_fn(|i| (high[i] - low[i]) * 0.5),
                    });
                    result.is_err()
                },
            );
            result?;
        } else if let Ok(Some(obstacle)) =
            frame(ctx, &candidate, "CFrame").and_then(|f| optional_box_pose(ctx, &candidate, f))
        {
            visit(obstacle)?;
        }
    }
    // Extend only the connected interval containing zero. An obstacle can
    // produce disjoint intervals for different parts of a tall model.
    use std::cmp::Reverse;
    use std::collections::BinaryHeap;
    let mut pending = BinaryHeap::new();
    let mut height = 0.;
    if !intervals.iter().any(|v| v.0 < -1e-8) {
        return Ok(0.);
    }
    overhead.sort_unstable_by(|a, b| b.0.total_cmp(&a.0));
    loop {
        for (low, high) in intervals.drain(..) {
            if low < height - 1e-8 {
                height = height.max(high);
            } else {
                // Nonnegative IEEE doubles sort by their unsigned bits.
                pending.push(Reverse((low.max(0.).to_bits(), high.to_bits())));
            }
        }
        while let Some(&Reverse((low, high))) = pending.peek() {
            if f64::from_bits(low) >= height - 1e-8 {
                break;
            }
            pending.pop();
            height = height.max(f64::from_bits(high));
        }
        let Some((low, obstacle)) = overhead.pop() else { break };
        if low > height {
            break;
        }
        test(obstacle, &mut intervals)?;
    }
    Ok(height)
}

fn move_to(lua: &Lua, ctx: &WorldRef, id: &str, args: MultiValue) -> mlua::Result<MultiValue> {
    if args.len() != 1 || !model(ctx, id) {
        return Err(err("Model:MoveTo expects one Vector3"));
    }
    let position = vector(&args[0], "Model:MoveTo")?;
    // Roblox (checked): MoveTo on a destroyed model does nothing.
    if !ctx.borrow().nodes.is_live(id) && ctx.borrow().nodes.contains_key(id) {
        return Ok(MultiValue::new());
    }
    let ids = descendants(ctx, id)?;
    let Some(root) = move_root(ctx, id, &ids)? else {
        return Ok(MultiValue::new());
    };
    let mut next = records(ctx, &ids, false)?;
    let digest = actor_pose_digest(ctx, &next, None);
    place(ctx, id, &ids, &root, position, &mut next)?;
    // Prepare before committing any pose, including queue capacity validation.
    let intent = prepare_character_pivot(lua, ctx, id, &next)?;
    let changes = world::apply_model_pose(ctx, writes(&next), id, digest, world::ModelMove::MoveTo(position))?;
    if let Some(intent) = intent {
        queue_intent(lua, ctx, intent)?;
    }
    world::pose_events(lua, ctx, changes)?;
    Ok(MultiValue::new())
}

pub(super) fn move_root(ctx: &WorldRef, id: &str, ids: &[String]) -> mlua::Result<Option<String>> {
    let primary = primary(ctx, id)?;
    if primary.as_ref().is_some_and(|part| !ids.contains(part)) {
        return Err(err("MoveTo requires PrimaryPart inside the model"));
    }
    let root = primary
        .or_else(|| {
            character_velocity::character_root_of_model(ctx, id)
                .filter(|part| ids.contains(part))
        })
        .or_else(|| {
            ids.iter()
                .find(|part| world::is_a(ctx, part, "BasePart"))
                .cloned()
        });
    Ok(root)
}

pub(super) fn place(
    ctx: &WorldRef, id: &str, ids: &[String], root: &str, position: [f64; 3], next: &mut [Record],
) -> mlua::Result<()> {
    // MoveTo targets the part origin, not its PivotOffset, and resets the root
    // orientation. Every other part keeps its transform relative to that root.
    let target = Frame {
        p: position,
        ..Frame::identity()
    };
    let source = frame(ctx, root, "CFrame")?;
    let relocate = target.move_from(source)?;
    for record in next.iter_mut() {
        record.frame = if record.id == root {
            target
        } else {
            relocate(record.frame)?
        };
    }
    let height = lift(ctx, id, ids, next)?;
    for record in next {
        record.frame.p[1] += height;
        record.frame = Frame::from_cf(&record.frame.value())?;
    }
    Ok(())
}

#[test]
fn model_move_to_rotated_ramps_stop_at_their_support_vertices() {
    for i in 0..48 {
        let part = |shape, t: f64| {
            let (s, c) = t.sin_cos();
            let (u, v) = (t * 1.7).sin_cos();
            BoxPose {
                mesh: None,
                shape,
                frame: Frame { p: [0.;3], r: [c,-s*v,s*u, s,c*v,-c*u, 0.,u,v] },
                half: [1., 2., 3.],
            }
        };
        let support = |p: &BoxPose, normal: [f64;3]| {
            let mut best = [0.;3];
            let mut score = f64::NEG_INFINITY;
            for j in 0..8 {
                let [x,y,z] = [0,1,2].map(|k| if j & (1<<k) == 0 { -p.half[k] } else { p.half[k] });
                if y > 0. && ((p.shape == 3 && z < 0.) || (p.shape == 4 && (z > 0. || x < 0.))) {
                    continue;
                }
                let r = p.frame.r;
                let q = [0,1,2].map(|k| r[k*3]*x + r[k*3+1]*y + r[k*3+2]*z);
                let value = -(normal[0]*q[0]+normal[1]*q[1]+normal[2]*q[2]);
                if value > score {
                    best = q;
                    score = value;
                }
            }
            best
        };
        for first in [1,3,4] {
            for second in [3,4] {
                let mut a = part(first, 0.13*i as f64 + 0.07);
                let b = part(second, (i as f64-24.)*0.02);
                // Align the lowest vertex along the slope normal with
                // the centroid of a sloped face, away from every edge.
                let r = b.frame.r;
                let rotate = |[x,y,z]: [f64;3]| [0,1,2].map(|k| r[k*3]*x+r[k*3+1]*y+r[k*3+2]*z);
                let (normal,q) = if second == 3 {
                    (rotate([0.,3.,-2.]), [0.;3])
                } else {
                    (rotate([0.,3.,2.]), rotate([1./3.,-2./3.,1.]))
                };
                let p = support(&a, normal);
                a.frame.p = std::array::from_fn(|k| q[k]-p[k]);
                a.frame.p[1] -= 1.;
                let (_, high) = blocked_heights(&a, &b).unwrap();
                assert!((high-1.).abs()<1e-8, "{first} {second} {i} {high}");
            }
        }
    }
}

#[test]
fn model_move_to_crossed_drums_match_common_support_planes() {
    // A plane with normal (nx,1,nz) touches a horizontal cylinder on
    // its rim. Align two such points to construct an exact contact,
    // independently of the section overlap calculation.
    for i in 1..36 {
        for j in 0..24 {
            let (nz, nx) = (j as f64 * 0.31 + 0.17).sin_cos();
            let drum = |angle: f64, half: f64, radius: f64| {
                let (s, c) = angle.sin_cos();
                let end = half.copysign(nx*c + nz*s);
                let lateral = nz*c - nx*s;
                let height = radius / lateral.hypot(1.);
                let offset = height * lateral;
                let pose = BoxPose {
                    mesh: None,
                    shape: 2,
                    half: [half, radius, radius],
                    frame: Frame { p: [0.; 3], r: [c,0.,-s, 0.,1.,0., s,0.,c] },
                };
                (pose, [end*c - offset*s, height, end*s + offset*c])
            };
            let (mut a, p) = drum(0.3, 2., 4.);
            let (b, q) = drum(0.3 + (i as f64 * 5.).to_radians(), 3., 1.5);
            a.frame.p = [p[0]+q[0], 0., p[2]+q[2]];
            for (first, second) in [(&a,&b), (&b,&a)] {
                let (low, high) = blocked_heights(first, second).unwrap();
                assert!((high - p[1] - q[1]).abs() < 1e-8, "{i} {j}: {high}");
                assert_eq!(low, -high);
            }
        }
    }
}

#[test]
fn model_move_to_ball_ramp_intervals_match_signed_distance_in_both_orders() {
    for shape in [3,4] {
        for i in 0..16 {
            let (s,c) = (i as f64*0.37).sin_cos();
            let (u,v) = (i as f64*0.23).sin_cos();
            let r = [c,-s*v,s*u, s,c*v,-c*u, 0.,u,v];
            let ramp = BoxPose {
                frame: Frame { p: [0.;3], r }, shape, half: [1.,2.,3.], mesh: None,
            };
            for x in -4..=4 {
                let mut ball = BoxPose {
                    frame: Frame { p: [x as f64,-6.,1.2], ..Frame::identity() },
                    shape: 0, half: [1.25;3], mesh: None,
                };
                let forward = blocked_heights(&ball,&ramp);
                ball.frame.p[1] = 6.;
                let reverse = blocked_heights(&ramp,&ball);
                for step in 0..=48 {
                    let y = step as f64*0.25-6.;
                    let point = [0,1,2].map(|k| x as f64*r[k]+y*r[k+3]+1.2*r[k+6]);
                    let (_,gap) = geometry::wedge_distance(point,ramp.half,shape.into());
                    if (gap-1.25).abs() < 1e-7 { continue; }
                    for (interval,t) in [(forward,6.+y),(reverse,6.-y)] {
                        assert_eq!(interval.is_some_and(|(lo,hi)| lo<t && t<hi),gap<1.25,
                            "shape={shape} rotation={i} x={x} y={y} gap={gap} interval={interval:?}");
                    }
                }
            }
        }
    }
}

#[test]
fn sphere_box_intervals_match_point_distances_along_rotated_sweeps() {
    for i in 0..32 {
        let (s, c) = (i as f64 * 0.17).sin_cos();
        let (u, v) = (i as f64 * 0.31).sin_cos();
        let r = [c, -s*v, s*u, s, c*v, -c*u, 0., u, v];
        let block = BoxPose {
            mesh: None,
            frame: Frame { p: [0.; 3], r },
            half: [1., 2., 3.],
            shape: 1,
        };
        for x in -5..=5 {
            let ball = BoxPose {
                mesh: None,
                frame: Frame { p: [x as f64, -8., 1.5], ..Frame::identity() },
                half: [1.25; 3],
                shape: 0,
            };
            let interval = sphere_box_heights(&ball, &block);
            for step in 0..=128 {
                let t = step as f64 / 8.;
                let distance2 = (0..3).map(|j| {
                    let q = x as f64*r[j] + (t-8.)*r[3+j] + 1.5*r[6+j];
                    (q.abs() - block.half[j]).max(0.).powi(2)
                }).sum::<f64>();
                if (distance2 - 1.25_f64.powi(2)).abs() > 1e-9 {
                    assert_eq!(interval.is_some_and(|(lo,hi)| lo < t && t < hi),
                        distance2 < 1.25_f64.powi(2), "rotation {i}, x {x}, lift {t}");
                }
            }
        }
    }
}

pub(super) fn install(ctx: &WorldRef) {
    for name in ["MoveTo", "moveTo", "move"] {
        world::register_method(ctx, "Model", name, move_to);
    }
}
