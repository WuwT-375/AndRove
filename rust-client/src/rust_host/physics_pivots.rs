//! Pivot networks: solve three translation equations per joint.
//! The velocity blocks include the spin at one pivot induced by impulses
//! at the other pivot on the same body. Angular freedoms stay unconstrained.
use super::*;

type V = [f64; 3];
type M = [f64; 9];
const AXES: [V; 3] = [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]];

#[derive(Default)]
pub(super) struct System {
    network: Network,
    paths: Vec<Vec<(usize, bool)>>,
    rows: Vec<Row>,
}

struct Row {
    shift: V,
    impulse: V,
    inverse_mass: f64,
    inverse: M,
    lower: M,
    coupling: f64,
}

fn ends(mc: &MechanicalConstraintSpec, reverse: bool) -> [&ConstraintEndpoint; 2] {
    if reverse {
        [&mc.ep1, &mc.ep0]
    } else {
        [&mc.ep0, &mc.ep1]
    }
}

pub(super) fn pivot(mc: &MechanicalConstraintSpec) -> bool {
    matches!(
        mc.kind,
        ConstraintKind::Socket(_)
            | ConstraintKind::Rod { length: 0., .. }
            | ConstraintKind::Rope { length: 0., .. }
            | ConstraintKind::Spring {
                limits_enabled: true,
                max_length: 0.,
                ..
            }
    )
}

impl System {
    pub(super) fn prepare(
        joints: &[MechanicalConstraintSpec],
        linked: &[usize],
        count: usize,
    ) -> Self {
        let mut result = Self::default();
        let planes = linked
            .iter()
            .any(|&i| matches!(joints[i].kind, ConstraintKind::Plane));
        if !planes && !linked.iter().any(|&i| pivot(&joints[i])) {
            return result;
        }
        let mut adjacent = vec![[None; 2]; count];
        let mut degree = vec![0usize; count];
        for &i in linked {
            if !pivot(&joints[i]) {
                continue;
            }
            for b in ends(&joints[i], false).iter().filter_map(|ep| ep.body()) {
                if degree[b] < 2 {
                    adjacent[b][degree[b]] = Some(i);
                }
                degree[b] += 1;
            }
        }
        let mut seen = vec![false; joints.len()];
        if planes
            || degree.iter().any(|&n| n > 2)
            || linked.iter().any(|&i| {
                chain::bounds(&joints[i]).is_some()
                    && ends(&joints[i], false)
                        .iter()
                        .filter_map(|e| e.body())
                        .any(|id| degree[id] > 0)
            })
        {
            result.network.collect(joints, linked, &degree, &mut seen);
        }
        // Walk endpoints first. Unvisited degree-two components are cycles,
        // including pairs of redundant parallel pins.
        for closed in [false, true] {
            for &start in linked {
                if seen[start] || !pivot(&joints[start]) {
                    continue;
                }
                let [a, b] = ends(&joints[start], false)
                    .map(|ep| ep.body().is_some_and(|id| degree[id] == 2));
                if (!a && !b) || closed != (a && b) {
                    continue;
                }
                let mut path = Vec::new();
                let (mut i, mut reversed) = (start, a);
                while !seen[i] {
                    seen[i] = true;
                    path.push((i, reversed));
                    let Some(id) = ends(&joints[i], reversed)[1].body() else {
                        break;
                    };
                    if degree[id] != 2 {
                        break;
                    }
                    let Some(next) = adjacent[id].into_iter().flatten().find(|&n| n != i) else {
                        break;
                    };
                    reversed = joints[next].ep1.body() == Some(id);
                    i = next;
                }
                if path.len() > 1 {
                    // Two fixed ends impose a redundant translation equation,
                    // so the last pivot in direct elimination would be singular.
                    let anchored = |(index, reverse): (usize, bool), side: usize| {
                        ends(&joints[index], reverse)[side].body().is_none()
                    };
                    if closed || (anchored(path[0], 0) && anchored(path[path.len() - 1], 1)) {
                        result
                            .network
                            .groups
                            .push(path.into_iter().map(|(i, _)| i).collect());
                    } else {
                        result.paths.push(path);
                    }
                }
            }
        }
        if !result.network.groups.is_empty() {
            result.network.motion.resize(count, [[0.; 3]; 2]);
            result.network.members.resize(joints.len(), false);
            for &i in result.network.groups.iter().flatten() {
                result.network.members[i] = true;
            }
            for (k, group) in result.network.groups.iter().enumerate() {
                if group.iter().any(|&i| chain::motor(&joints[i]).is_some()) {
                    result.network.drives.push(k);
                }
            }
            if !result.network.drives.is_empty() {
                result.network.driven.resize(joints.len(), false);
            }
        }
        result
    }

    pub(super) fn deferred(&self, index: usize) -> bool {
        self.network.members.get(index).copied().unwrap_or(false)
    }

    // Half-step gravity is an island decision: applying it only to the
    // slider would create relative motion at every connected pivot.
    pub(super) fn prepare_planes(
        &mut self,
        joints: &[MechanicalConstraintSpec],
        bodies: &mut [SimulatedAssembly],
        planes: &mut Vec<usize>,
    ) {
        let net = &mut self.network;
        if net.groups.is_empty() {
            return;
        }
        let mut active = vec![false; bodies.len()];
        for mc in joints {
            // Passive stops can react to each half of gravity. Motors and
            // spring forces budget a whole step.
            if !matches!(
                mc.kind,
                ConstraintKind::Plane
                    | ConstraintKind::Socket(_)
                    | ConstraintKind::Rod { .. }
                    | ConstraintKind::Rope { winch: None, .. }
                    | ConstraintKind::Spring {
                        limits_enabled: true,
                        stiffness: 0.,
                        damping: 0.,
                        ..
                    }
            ) {
                for id in ends(mc, false).iter().filter_map(|ep| ep.body()) {
                    active[id] = true;
                }
            }
        }
        for (k, group) in net.groups.iter().enumerate() {
            if !group
                .iter()
                .any(|&i| matches!(joints[i].kind, ConstraintKind::Plane))
            {
                continue;
            }
            let ids = group.iter().flat_map(|&i| {
                ends(&joints[i], false)
                    .into_iter()
                    .filter_map(|ep| ep.body())
            });
            let passive = ids.clone().all(|id| {
                let b = &bodies[id];
                !active[id]
                    && b.movers.is_empty()
                    && b.humanoid_id.is_none()
                    && !b.controller_driven
                    && !b.humanoid_flying
            });
            for id in ids {
                bodies[id].split_gravity = passive;
            }
            if passive {
                net.planes.push(k);
            }
        }
        planes.retain(|&i| !self.deferred(i));
    }

    pub(super) fn has_planes(&self) -> bool {
        !self.network.planes.is_empty()
    }

    pub(super) fn project_planes(
        &mut self,
        joints: &[MechanicalConstraintSpec],
        bodies: &mut [SimulatedAssembly],
        readings: &mut loads::Readings,
        h: f64,
        gravity: f64,
    ) {
        let net = &mut self.network;
        for &k in &net.planes {
            let group = &net.groups[k];
            if balance(
                group,
                joints,
                bodies,
                &mut net.motion,
                &mut net.work,
                None,
                0.5 * gravity * h,
            ) {
                for (&i, row) in group.iter().zip(&net.work) {
                    apply(
                        i,
                        false,
                        row.shift,
                        row.impulse,
                        joints,
                        bodies,
                        readings,
                        h,
                    );
                }
            }
        }
    }

    pub(super) fn driven(&self, index: usize) -> bool {
        self.network.driven.get(index).copied().unwrap_or(false)
    }

    pub(super) fn drive(
        &mut self,
        joints: &[MechanicalConstraintSpec],
        bodies: &mut [SimulatedAssembly],
        readings: &mut loads::Readings,
        h: f64,
    ) {
        let net = &mut self.network;
        for &k in &net.drives {
            let group = &net.groups[k];
            let ok = balance(
                group,
                joints,
                bodies,
                &mut net.motion,
                &mut net.work,
                Some(h),
                0.,
            );
            for &i in group {
                net.driven[i] = ok;
            }
            if ok {
                for (&i, row) in group.iter().zip(&net.work) {
                    apply(i, false, [0.; 3], row.impulse, joints, bodies, readings, h);
                }
            }
        }
    }

    pub(super) fn solve(
        &mut self,
        joints: &[MechanicalConstraintSpec],
        bodies: &mut [SimulatedAssembly],
        readings: &mut loads::Readings,
        h: f64,
        gravity: f64,
    ) {
        let net = &mut self.network;
        for group in &net.groups {
            if balance(
                group,
                joints,
                bodies,
                &mut net.motion,
                &mut net.work,
                None,
                0.5 * gravity * h,
            ) {
                for (&i, row) in group.iter().zip(&net.work) {
                    apply(
                        i,
                        false,
                        row.shift,
                        row.impulse,
                        joints,
                        bodies,
                        readings,
                        h,
                    );
                }
            } else {
                // Contradictory anchors or exhausted iteration budget: retain
                // the ordinary pin pass before iterative geometric cleanup.
                for &i in group {
                    let mc = &joints[i];
                    loads::solve(readings.get_mut(i).map(|r| &mut r.1), mc, bodies, h, |b| {
                        if pivot(mc) {
                            physics_socket::pin(mc, b);
                        } else {
                            project_mechanical_constraint(mc, b);
                        }
                    });
                }
            }
        }
        for path in &self.paths {
            self.rows.clear();
            if !factor(path, joints, bodies, &mut self.rows) {
                continue;
            }
            for k in (1..path.len()).rev() {
                let (before, after) = self.rows.split_at_mut(k);
                let prev = &mut before[k - 1];
                let next = &after[0];
                prev.shift = sub3(
                    prev.shift,
                    scale3(next.shift, prev.inverse_mass * next.coupling),
                );
                prev.impulse = sub3(
                    prev.impulse,
                    mul_mat_vec(
                        &prev.inverse,
                        mul_mat_vec(&transpose_mat(&next.lower), next.impulse),
                    ),
                );
            }
            for (&(i, rev), row) in path.iter().zip(&self.rows) {
                apply(i, rev, row.shift, row.impulse, joints, bodies, readings, h);
            }
        }
    }
}

fn apply(
    i: usize,
    rev: bool,
    shift: V,
    impulse: V,
    joints: &[MechanicalConstraintSpec],
    bodies: &mut [SimulatedAssembly],
    readings: &mut loads::Readings,
    h: f64,
) {
    let mc = &joints[i];
    loads::solve(
        readings.get_mut(i).map(|r| &mut r.1),
        mc,
        bodies,
        h,
        |bodies| {
            // A plane's normal reaction acts on the line through the slider,
            // not the origin of the reference frame. Preserve that lever arm
            // as the position correction translates the reference body.
            let plane_offset = if matches!(mc.kind, ConstraintKind::Plane) {
                sub3(
                    eval_endpoint(&mc.ep1, bodies).0,
                    eval_endpoint(&mc.ep0, bodies).0,
                )
            } else {
                [0.; 3]
            };
            for (ep, sign) in ends(mc, rev).into_iter().zip([1., -1.]) {
                if let Some(id) = ep.body() {
                    let body = &mut bodies[id];
                    let delta = scale3(shift, sign / body.mass);
                    body.pos = add3(body.pos, delta);
                    if delta[1] > 1e-4 {
                        body.grounded = false;
                    }
                    let mut point = eval_endpoint(ep, bodies).0;
                    if sign > 0. {
                        point = add3(point, plane_offset);
                    }
                    ep.push(bodies, point, scale3(impulse, sign));
                }
            }
        },
    );
}

// Branches and loops need coupling between every pair of joints sharing
// a moving body. Scatter trial reactions, then gather pivot motion instead
// of materializing a dense 3N by 3N matrix.
#[derive(Default)]
struct Network {
    planes: Vec<usize>,
    drives: Vec<usize>,
    driven: Vec<bool>,
    members: Vec<bool>,
    groups: Vec<Vec<usize>>,
    motion: Vec<[V; 2]>,
    work: Vec<Trial>,
}

struct Trial {
    saturated: bool,
    cap: f64,
    fixed: V,
    axis: Option<V>,
    unilateral: bool,
    gap: V,
    arms: [V; 2],
    speed: V,
    residual: V,
    direction: V,
    product: V,
    shift: V,
    impulse: V,
}

impl Network {
    fn collect(
        &mut self,
        joints: &[MechanicalConstraintSpec],
        linked: &[usize],
        degree: &[usize],
        seen: &mut [bool],
    ) {
        let mut incident = vec![Vec::new(); degree.len()];
        for &i in linked {
            if pivot(&joints[i])
                || chain::bounds(&joints[i]).is_some()
                || matches!(joints[i].kind, ConstraintKind::Plane)
            {
                for b in ends(&joints[i], false).iter().filter_map(|ep| ep.body()) {
                    incident[b].push(i);
                }
            }
        }
        for (id, &n) in degree.iter().enumerate() {
            if incident[id].len() < 2 {
                continue;
            }
            let plane = incident[id]
                .iter()
                .any(|&i| matches!(joints[i].kind, ConstraintKind::Plane));
            if !plane && (n == 0 || (n < 3 && incident[id].len() == n)) {
                continue;
            }
            let mut stack = vec![id];
            let mut group = Vec::new();
            while let Some(b) = stack.pop() {
                for i in incident[b].drain(..) {
                    if seen[i] {
                        continue;
                    }
                    seen[i] = true;
                    group.push(i);
                    stack.extend(ends(&joints[i], false).iter().filter_map(|ep| ep.body()));
                }
            }
            self.groups.push(group);
        }
    }
}

fn product(
    group: &[usize],
    joints: &[MechanicalConstraintSpec],
    bodies: &[SimulatedAssembly],
    motion: &mut [[V; 2]],
    work: &mut [Trial],
    velocity: bool,
) -> f64 {
    for &i in group {
        for id in ends(&joints[i], false).iter().filter_map(|ep| ep.body()) {
            motion[id] = [[0.; 3]; 2];
        }
    }
    for (&i, row) in group.iter().zip(work.iter()) {
        for ((ep, arm), sign) in ends(&joints[i], false)
            .into_iter()
            .zip(row.arms)
            .zip([1., -1.])
        {
            let Some(id) = ep.body() else { continue };
            let body = &bodies[id];
            let [v, w] = &mut motion[id];
            *v = add3(*v, scale3(row.direction, sign / body.mass));
            if velocity && arm != [0.; 3] {
                *w = add3(*w, scale3(body.spin(cross3(arm, row.direction)), sign));
            }
        }
    }
    let mut curvature = 0.;
    for (&i, row) in group.iter().zip(work.iter_mut()) {
        row.product = [0.; 3];
        for ((ep, arm), sign) in ends(&joints[i], false)
            .into_iter()
            .zip(row.arms)
            .zip([1., -1.])
        {
            let Some(id) = ep.body() else { continue };
            let [v, w] = motion[id];
            row.product = add3(row.product, scale3(add3(v, cross3(w, arm)), sign));
        }
        if let Some(n) = row.axis {
            row.product = scale3(n, dot3(n, row.product));
        }
        curvature += dot3(row.product, row.direction);
    }
    curvature
}

fn balance(
    group: &[usize],
    joints: &[MechanicalConstraintSpec],
    bodies: &[SimulatedAssembly],
    motion: &mut [[V; 2]],
    work: &mut Vec<Trial>,
    drive: Option<f64>,
    half_kick: f64,
) -> bool {
    work.clear();
    for &i in group {
        let [a, b] = ends(&joints[i], false);
        let (p, frame, v, spin, ..) = eval_endpoint(a, bodies);
        let (q, _, u, ..) = eval_endpoint(b, bodies);
        let arm = |ep: &ConstraintEndpoint, point| {
            ep.body()
                .map_or([0.; 3], |id| sub3(point, bodies[id].center()))
        };
        let mut gap = sub3(q, p);
        let mut speed = sub3(u, v);
        let mut axis = None;
        let mut unilateral = false;
        let mut cap = f64::INFINITY;
        let mut reference = p;
        if matches!(joints[i].kind, ConstraintKind::Plane) {
            let n = col0(&frame);
            reference = q;
            axis = Some(n);
            speed = scale3(n, dot3(n, sub3(speed, cross3(spin, gap))));
            gap = scale3(n, dot3(n, gap));
        } else if !pivot(&joints[i]) {
            let d = len3(gap);
            if let Some((motor, h)) = chain::motor(&joints[i]).zip(drive) {
                let n = separation_axis(gap, d, speed);
                let (desired, limit) = motor.command(d, h);
                cap = limit;
                axis = Some(n);
                speed = scale3(n, dot3(speed, n) - desired);
            } else if let Some((target, sign, limited)) = chain::stop(&joints[i], d) {
                let n = chain::distance_axis(&joints[i], &frame, gap, d, speed, sign);
                axis = Some(n);
                unilateral = limited;
                gap = scale3(n, sign * (d - target));
                let mut rate = dot3(speed, n);
                if let ConstraintKind::Rope { restitution, .. } = joints[i].kind {
                    // The gravity kick needs a support reaction, but it
                    // isn't impact speed. Remove only the differential
                    // kick (it cancels for two freely falling endpoints).
                    let kick = |ep: &ConstraintEndpoint| {
                        ep.body()
                            .filter(|&id| bodies[id].split_gravity)
                            .map_or(0., |_| half_kick)
                    };
                    let incoming = rate + n[1] * (kick(b) - kick(a));
                    if rate > 0. && incoming > BOUNCE_VELOCITY_THRESHOLD {
                        rate += incoming * restitution;
                    }
                }
                speed = scale3(n, rate);
            } else {
                axis = Some([0.; 3]);
                gap = [0.; 3];
                speed = [0.; 3];
            }
        }
        work.push(Trial {
            saturated: false,
            cap,
            fixed: [0.; 3],
            gap,
            axis,
            unilateral,
            arms: [arm(a, reference), arm(b, q)],
            residual: gap,
            speed,
            direction: [0.; 3],
            product: [0.; 3],
            shift: [0.; 3],
            impulse: [0.; 3],
        });
    }
    // Linear position correction and full velocity response are independent.
    // Each pass starts from zero and commits only after both converge.
    for velocity in [false, true] {
        if !velocity && drive.is_some() {
            continue;
        }
        let mut budget = (group.len() * 6 + 8).min(128);
        let mut capped = false;
        'rebalance: loop {
            if capped {
                for row in work.iter_mut() {
                    row.direction = row.fixed;
                }
                product(group, joints, bodies, motion, work, true);
            }
            let mut norm = 0.;
            for row in work.iter_mut() {
                row.residual = if velocity {
                    row.impulse = row.fixed;
                    if row.saturated {
                        [0.; 3]
                    } else if capped {
                        sub3(row.speed, row.product)
                    } else {
                        row.speed
                    }
                } else {
                    row.shift = [0.; 3];
                    if row.saturated {
                        [0.; 3]
                    } else {
                        row.gap
                    }
                };
                row.direction = row.residual;
                norm += dot3(row.residual, row.residual);
            }
            let tolerance = (norm * 1e-24).max(1e-26);
            while budget > 0 {
                if norm <= tolerance {
                    break;
                }
                budget -= 1;
                let curvature = product(group, joints, bodies, motion, work, velocity);
                if !curvature.is_finite() {
                    return false;
                }
                // Redundant stops and incompatible commands can change
                // internal tension without moving any pivot. Follow that
                // direction to zero tension or the first finite motor cap.
                if curvature <= norm * 1e-14 {
                    let mut nearest = f64::INFINITY;
                    let mut bound = None;
                    for (i, row) in work.iter().enumerate() {
                        if row.saturated || (!row.unilateral && !row.cap.is_finite()) {
                            continue;
                        }
                        let axis = row.axis.unwrap();
                        let rate = dot3(row.direction, axis);
                        if rate == 0. || (row.unilateral && rate > 0.) {
                            continue;
                        }
                        let limit = if row.unilateral {
                            0.
                        } else {
                            row.cap.copysign(rate)
                        };
                        let reaction = if velocity { row.impulse } else { row.shift };
                        let distance = (limit - dot3(reaction, axis)) / rate;
                        if distance < nearest {
                            nearest = distance;
                            bound = Some((i, scale3(axis, limit)));
                        }
                    }
                    let Some((i, limit)) = bound else {
                        return false;
                    };
                    work[i].fixed = limit;
                    work[i].saturated = true;
                    capped |= !work[i].unilateral;
                    continue 'rebalance;
                }
                let step = norm / curvature;
                let mut next = 0.;
                for row in work.iter_mut() {
                    if row.saturated {
                        continue;
                    }
                    let x = if velocity {
                        &mut row.impulse
                    } else {
                        &mut row.shift
                    };
                    *x = add3(*x, scale3(row.direction, step));
                    row.residual = sub3(row.residual, scale3(row.product, step));
                    next += dot3(row.residual, row.residual);
                }
                if !next.is_finite() {
                    return false;
                }
                for row in work.iter_mut() {
                    row.direction = add3(row.residual, scale3(row.direction, next / norm));
                }
                norm = next;
            }
            if norm > tolerance {
                return false;
            }
            // Release a one-sided stop instead of letting a rope push or a
            // spring pull at its minimum. Rebalance the remaining rows.
            let mut released = false;
            if velocity {
                // Freeze saturated motor impulses, then subtract their
                // effect at all other pivots before solving the free rows.
                for row in work
                    .iter_mut()
                    .filter(|r| !r.saturated && r.cap.is_finite())
                {
                    let axis = row.axis.unwrap();
                    let force = dot3(row.impulse, axis);
                    if force.abs() > row.cap {
                        row.fixed = scale3(axis, force.clamp(-row.cap, row.cap));
                        row.saturated = true;
                        capped = true;
                        released = true;
                    }
                }
                if released {
                    continue;
                }
            }
            for row in work.iter_mut().filter(|r| r.unilateral && !r.saturated) {
                let reaction = if velocity { row.impulse } else { row.shift };
                if dot3(reaction, row.axis.unwrap()) < -1e-11 {
                    row.saturated = true;
                    released = true;
                }
            }
            if !released {
                // A neighboring cap can make a previously saturated motor
                // overshoot its target. Return it to the free set.
                if capped || work.iter().any(|r| r.saturated) {
                    for row in work.iter_mut() {
                        row.direction = if velocity { row.impulse } else { row.shift };
                    }
                    product(group, joints, bodies, motion, work, velocity);
                    for row in work.iter_mut().filter(|r| r.saturated) {
                        let rhs = if velocity { row.speed } else { row.gap };
                        let error = sub3(rhs, row.product);
                        let release = if row.unilateral {
                            dot3(error, row.axis.unwrap()) > 1e-10
                        } else {
                            dot3(error, row.fixed) < -1e-9 * row.cap
                        };
                        if release {
                            row.fixed = [0.; 3];
                            row.saturated = false;
                            released = true;
                        }
                    }
                    if released {
                        if budget == 0 {
                            return false;
                        }
                        budget -= 1;
                        continue;
                    }
                }
                // Only a positive gap excludes a stop from the velocity
                // solve. A motionless taut rope may still need an impulse.
                if !velocity {
                    for row in work.iter_mut().filter(|r| r.saturated) {
                        if dot3(sub3(row.gap, row.product), row.axis.unwrap()) >= -1e-10 {
                            row.saturated = false;
                        } else {
                            row.axis = Some([0.; 3]);
                            row.speed = [0.; 3];
                            row.unilateral = false;
                            row.saturated = false;
                        }
                    }
                }
                break;
            }
        }
    }
    true
}

// Block Thomas elimination. Position correction translates centers only,
// so its three equations share the same scalar factorization. Defer all
// writes until the complete path succeeds (two fixed ends can be singular).
fn factor(
    path: &[(usize, bool)],
    joints: &[MechanicalConstraintSpec],
    bodies: &[SimulatedAssembly],
    rows: &mut Vec<Row>,
) -> bool {
    let mut previous = [0.; 3];
    for &(i, rev) in path {
        let [a, b] = ends(&joints[i], rev);
        let (p, _, v, _, ma, _) = eval_endpoint(a, bodies);
        let (q, _, u, _, mb, _) = eval_endpoint(b, bodies);
        let mut rhs = sub3(u, v);
        let mut shift = sub3(q, p);
        let mut diagonal = ma + mb;
        let mut block = flat(AXES.map(|axis| {
            add3(
                a.point_delta(bodies, p, axis),
                b.point_delta(bodies, q, axis),
            )
        }));
        let mut lower = [0.; 9];
        if let Some(prev) = rows.last() {
            let Some(id) = a.body() else {
                return false;
            };
            let body = &bodies[id];
            let arm = sub3(p, body.center());
            let other = sub3(previous, body.center());
            lower = transpose_mat(&flat(AXES.map(|axis| {
                let spin = body.spin(cross3(other, axis));
                scale3(add3(scale3(axis, ma), cross3(spin, arm)), -1.)
            })));
            let correction = mul_mat(&mul_mat(&lower, &prev.inverse), &transpose_mat(&lower));
            for j in 0..9 {
                block[j] -= correction[j];
            }
            rhs = sub3(rhs, mul_mat_vec(&lower, prev.impulse));
            diagonal -= ma * ma * prev.inverse_mass;
            shift = add3(shift, scale3(prev.shift, ma));
        }
        if diagonal <= (ma + mb) * 1e-10 {
            return false;
        }
        let matrix = std::array::from_fn(|k| [block[3 * k], block[3 * k + 1], block[3 * k + 2]]);
        let mut inverse = [0.; 9];
        for (chunk, axis) in inverse.chunks_exact_mut(3).zip(AXES) {
            let Ok(x) = geometry::assembly_inertia::solve(matrix, axis) else {
                return false;
            };
            chunk.copy_from_slice(&x);
        }
        rows.push(Row {
            shift: scale3(shift, diagonal.recip()),
            impulse: mul_mat_vec(&inverse, rhs),
            inverse_mass: diagonal.recip(),
            inverse,
            lower,
            coupling: if rows.is_empty() { 0. } else { -ma },
        });
        previous = q;
    }
    true
}
fn flat([a, b, c]: [V; 3]) -> M {
    [a[0], a[1], a[2], b[0], b[1], b[2], c[0], c[1], c[2]]
}
