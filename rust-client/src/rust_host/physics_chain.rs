//! Open chains use a tridiagonal solve. Small branches and loops use a dense
//! solve to include interactions between all links meeting at each body.
use super::*;

#[derive(Default)]
pub(super) struct Chains {
    paths: Vec<Vec<usize>>,
    branches: Vec<Vec<usize>>,
    selected: Vec<usize>,
    matrix: BranchStorage,
    scratch: Vec<Row>,
    work: Vec<Equation>,
    solved: Vec<bool>,
    drives: bool,
}

struct Equation {
    diagonal: f64,
    coupling: f64,
    rhs: f64,
    pivot: f64,
    value: f64,
    lower: f64,
    upper: f64,
    active: bool,
}

// Fix released stops at zero and saturated winches at their impulse cap.
// Include those fixed impulses in both neighboring equations, then check
// whether any bound should release after the free rows have rebalanced.
fn solve_stops(work: &mut [Equation]) -> bool {
    for _ in 0..24 {
        let mut previous = (0., 0.);
        for eq in work.iter_mut() {
            if !eq.active {
                previous = (0., eq.value);
                continue;
            }
            eq.pivot = eq.diagonal - eq.coupling * eq.coupling * previous.0;
            if eq.pivot <= eq.diagonal * 1e-10 {
                return false;
            }
            eq.value = (eq.rhs - eq.coupling * previous.1) / eq.pivot;
            previous = (eq.pivot.recip(), eq.value);
        }
        let mut next = 0.;
        let mut changed = false;
        for eq in work.iter_mut().rev() {
            if !eq.active {
                next = eq.coupling * eq.value;
                continue;
            }
            eq.value -= next / eq.pivot;
            next = eq.coupling * eq.value;
            if eq.value < eq.lower || eq.value > eq.upper {
                eq.value = eq.value.clamp(eq.lower, eq.upper);
                eq.active = false;
                changed = true;
            }
        }
        if changed {
            continue;
        }
        for i in 0..work.len() {
            if work[i].active || work[i].lower == work[i].upper {
                continue;
            }
            let left = if i == 0 {
                0.
            } else {
                work[i].coupling * work[i - 1].value
            };
            let right = work.get(i + 1).map_or(0., |r| r.coupling * r.value);
            let eq = &work[i];
            let residual = eq.rhs - left - right - eq.diagonal * eq.value;
            if (eq.value == eq.lower && residual > 1e-10)
                || (eq.value == eq.upper && residual < -1e-10)
            {
                work[i].active = true;
                changed = true;
            }
        }
        if !changed {
            return true;
        }
    }
    false
}

struct Row {
    moments: [[f64; 3]; 2],
    axis: [f64; 3],
    inverse: [f64; 2],
    spins: [[f64; 3]; 2],
    velocity_diagonal: f64,
    velocity_coupling: f64,
    diagonal: f64,
    coupling: f64,
    shift: f64,
    impulse: f64,
    slack: bool,
    unilateral: bool,
    cap: f64,
}

#[derive(Default)]
struct BranchStorage {
    dense: Vec<f64>,
    motion: Vec<[[f64; 3]; 2]>,
    vectors: Vec<[f64; 3]>,
}

// Apply J M^-1 J^T without materializing pairs of links. Scatter each
// signed impulse into body motion, then sample both attachment speeds.
fn product(
    path: &[usize],
    joints: &[MechanicalConstraintSpec],
    rows: &[Row],
    storage: &mut BranchStorage,
    velocity: bool,
) {
    for &i in path {
        for id in ends(&joints[i]).into_iter().flatten() {
            storage.motion[id] = [[0.; 3]; 2];
        }
    }
    for ((&i, row), vector) in path.iter().zip(rows).zip(&storage.vectors) {
        for (side, id) in ends(&joints[i]).into_iter().enumerate() {
            let Some(id) = id else { continue };
            let impulse = if side == 0 { vector[0] } else { -vector[0] };
            let [v, w] = &mut storage.motion[id];
            *v = add3(*v, scale3(row.axis, row.inverse[side] * impulse));
            if velocity {
                *w = add3(*w, scale3(row.spins[side], impulse));
            }
        }
    }
    for ((&i, row), vector) in path.iter().zip(rows).zip(&mut storage.vectors) {
        vector[1] = 0.;
        for (side, id) in ends(&joints[i]).into_iter().enumerate() {
            let Some(id) = id else { continue };
            let [v, w] = storage.motion[id];
            let mut speed = dot3(v, row.axis);
            if velocity {
                speed += dot3(w, row.moments[side]);
            }
            vector[1] += if side == 0 { speed } else { -speed };
        }
    }
}

// Diagonally preconditioned conjugate gradients on the free links.
// Bound total products across all active-set changes, not per change.
fn large_branch(
    path: &[usize],
    joints: &[MechanicalConstraintSpec],
    rows: &[Row],
    work: &mut [Equation],
    storage: &mut BranchStorage,
    velocity: bool,
) -> bool {
    storage.vectors.resize(path.len(), [0.; 3]);
    let mut budget = 160;
    'active_set: for _ in 0..24 {
        for (eq, x) in work.iter().zip(&mut storage.vectors) {
            x[0] = eq.value;
        }
        product(path, joints, rows, storage, velocity);
        let mut norm = 0.;
        for (eq, x) in work.iter().zip(&mut storage.vectors) {
            x[2] = if eq.active { eq.rhs - x[1] } else { 0. };
            x[0] = x[2] / eq.diagonal;
            norm += x[2] * x[0];
        }
        let tolerance = 1e-22 * norm.max(1.);
        while norm > tolerance {
            if budget == 0 {
                return false;
            }
            budget -= 1;
            product(path, joints, rows, storage, velocity);
            let curvature = storage.vectors.iter().map(|x| x[0] * x[1]).sum::<f64>();
            if !curvature.is_finite() {
                return false;
            }
            // Parallel stops can demand different corrections along the
            // same axis. In a null direction the reactions can change
            // without moving any body. Find the first finite bound along
            // that direction, then solve again without that free row.
            let scale = work
                .iter()
                .zip(&storage.vectors)
                .map(|(eq, x)| eq.diagonal * x[0] * x[0])
                .sum::<f64>();
            if curvature <= 1e-14 * scale {
                let mut bound = None;
                let mut distance = f64::INFINITY;
                for (i, (eq, x)) in work.iter().zip(&storage.vectors).enumerate() {
                    if !eq.active || x[0] == 0. {
                        continue;
                    }
                    let limit = if x[0] > 0. { eq.upper } else { eq.lower };
                    if !limit.is_finite() {
                        continue;
                    }
                    let step = (limit - eq.value) / x[0];
                    if step < distance {
                        distance = step;
                        bound = Some((i, limit));
                    }
                }
                let Some((i, limit)) = bound else {
                    return false;
                };
                work[i].value = limit;
                work[i].active = false;
                for eq in work.iter_mut().filter(|eq| eq.active) {
                    eq.value = 0.;
                }
                continue 'active_set;
            }
            let step = norm / curvature;
            let mut next = 0.;
            for (eq, x) in work.iter_mut().zip(&mut storage.vectors) {
                if !eq.active {
                    continue;
                }
                eq.value += step * x[0];
                x[2] -= step * x[1];
                next += x[2] * x[2] / eq.diagonal;
            }
            if !next.is_finite() {
                return false;
            }
            for (eq, x) in work.iter().zip(&mut storage.vectors) {
                x[0] = x[2] / eq.diagonal + (next / norm) * x[0];
            }
            norm = next;
        }
        let mut changed = false;
        for eq in work.iter_mut().filter(|e| e.active) {
            if eq.value < eq.lower || eq.value > eq.upper {
                eq.value = eq.value.clamp(eq.lower, eq.upper);
                eq.active = false;
                changed = true;
            }
        }
        if changed {
            continue;
        }
        for (eq, x) in work.iter().zip(&mut storage.vectors) {
            x[0] = eq.value;
        }
        product(path, joints, rows, storage, velocity);
        for (eq, x) in work.iter_mut().zip(&storage.vectors) {
            eq.pivot = eq.rhs - x[1];
            if !eq.pivot.is_finite() {
                return false;
            }
            if eq.active {
                if eq.pivot.abs() > 1e-7 * eq.rhs.abs().max(1.) {
                    return false;
                }
            } else if eq.lower != eq.upper
                && ((eq.value == eq.lower && eq.pivot > 1e-10)
                    || (eq.value == eq.upper && eq.pivot < -1e-10))
            {
                eq.active = true;
                changed = true;
            }
        }
        if !changed {
            return true;
        }
    }
    false
}

// Branched graphs have nonzero entries beyond the neighboring diagonals.
// Factor the free rows, subtracting the known reactions of clamped rows.
fn solve_branch(
    path: &[usize],
    joints: &[MechanicalConstraintSpec],
    rows: &[Row],
    work: &mut [Equation],
    storage: &mut BranchStorage,
    velocity: bool,
) -> bool {
    let n = path.len();
    if n > 48 {
        return large_branch(path, joints, rows, work, storage, velocity);
    }
    let storage = &mut storage.dense;
    storage.resize(2 * n * n, 0.);
    let (mass, factor) = storage.split_at_mut(n * n);
    for i in 0..n {
        mass[i * n + i] = work[i].diagonal;
        for j in 0..i {
            let mut entry = 0.;
            for (a, id) in ends(&joints[path[i]]).into_iter().enumerate() {
                if id.is_none() {
                    continue;
                }
                for (b, other) in ends(&joints[path[j]]).into_iter().enumerate() {
                    if id != other {
                        continue;
                    }
                    let mut response = rows[i].inverse[a] * dot3(rows[i].axis, rows[j].axis);
                    if velocity {
                        response += dot3(rows[i].moments[a], rows[j].spins[b]);
                    }
                    entry += if a == b { response } else { -response };
                }
            }
            mass[i * n + j] = entry;
            mass[j * n + i] = entry;
        }
    }
    for _ in 0..24 {
        for i in 0..n {
            if !work[i].active {
                continue;
            }
            let mut rhs = work[i].rhs;
            for j in 0..n {
                if !work[j].active {
                    rhs -= mass[i * n + j] * work[j].value;
                    continue;
                }
                if j > i {
                    continue;
                }
                let mut value = mass[i * n + j];
                for k in 0..j {
                    if work[k].active {
                        value -= factor[i * n + k] * factor[j * n + k];
                    }
                }
                if i == j {
                    if value <= work[i].diagonal * 1e-10 {
                        return false;
                    }
                    factor[i * n + i] = value.sqrt();
                } else {
                    factor[i * n + j] = value / factor[j * n + j];
                    rhs -= factor[i * n + j] * work[j].value;
                }
            }
            work[i].value = rhs / factor[i * n + i];
        }
        for i in (0..n).rev() {
            if !work[i].active {
                continue;
            }
            for j in i + 1..n {
                if work[j].active {
                    work[i].value -= factor[j * n + i] * work[j].value;
                }
            }
            work[i].value /= factor[i * n + i];
        }
        let mut changed = false;
        for eq in work.iter_mut().filter(|e| e.active) {
            if eq.value < eq.lower || eq.value > eq.upper {
                eq.value = eq.value.clamp(eq.lower, eq.upper);
                eq.active = false;
                changed = true;
            }
        }
        if changed {
            continue;
        }
        for i in 0..n {
            if work[i].active {
                continue;
            }
            let residual =
                work[i].rhs - (0..n).map(|j| mass[i * n + j] * work[j].value).sum::<f64>();
            let eq = &mut work[i];
            eq.pivot = residual;
            if eq.lower != eq.upper
                && ((eq.value == eq.lower && residual > 1e-10)
                    || (eq.value == eq.upper && residual < -1e-10))
            {
                eq.active = true;
                changed = true;
            }
        }
        if !changed {
            return true;
        }
    }
    false
}

pub(super) fn bounds(mc: &MechanicalConstraintSpec) -> Option<(f64, f64)> {
    match mc.kind {
        // Cone limits constrain transverse motion, not axial support.
        // The linked settling pass projects both cones after this solve.
        ConstraintKind::Rod { length, .. } if length > 0. => Some((length, length)),
        ConstraintKind::Rope { length, .. } if length > 0. => Some((0., length)),
        ConstraintKind::Spring {
            limits_enabled: true,
            min_length,
            max_length,
            ..
        } if max_length > 0. => Some((min_length, max_length)),
        _ => None,
    }
}

// Orient the axis into the forbidden region. A positive reaction then
// pulls at a maximum and pushes at a minimum. Locked stops allow both.
pub(super) fn stop(mc: &MechanicalConstraintSpec, distance: f64) -> Option<(f64, f64, bool)> {
    let (lo, hi) = bounds(mc)?;
    // A fixed tolerance can cover an entire short rope or both ends
    // of a narrow spring range. Leave the interior unconstrained.
    let tolerance = 1e-10_f64.min((hi - lo) * 1e-6);
    if lo == hi {
        Some((hi, 1., false))
    } else if distance >= hi - tolerance {
        Some((hi, 1., true))
    } else if lo > 0. && distance <= lo + tolerance {
        Some((lo, -1., true))
    } else {
        None
    }
}

fn ends(mc: &MechanicalConstraintSpec) -> [Option<usize>; 2] {
    [mc.ep0.body(), mc.ep1.body()]
}

// Match the individual projections before any neighboring row moves
// the endpoints: rods use Attachment0's axis, springs use separation.
pub(super) fn distance_axis(mc: &MechanicalConstraintSpec, frame: &[f64; 9],
    delta: [f64; 3], dist: f64, relative: [f64; 3], sign: f64) -> [f64; 3] {
    if dist > 0. {
        scale3(delta, sign / dist)
    } else if matches!(mc.kind, ConstraintKind::Rod { .. }) {
        col0(frame)
    } else {
        scale3(separation_axis(delta, dist, relative), sign)
    }
}

pub(super) fn motor(mc: &MechanicalConstraintSpec) -> Option<physics_winch::Winch> {
    match mc.kind {
        ConstraintKind::Rope { winch, .. } => winch,
        _ => None,
    }
}

impl Chains {
    // A vertical tree has one incoming support per body. Count the
    // outgoing links too: an unexamined joint may still drive the group.
    // Strict descent rules out cycles regardless of solver row order.
    pub(super) fn resting<'a>(&self, joints: &'a [MechanicalConstraintSpec],
        bodies: &[SimulatedAssembly], held: &mut HashMap<usize, &'a str>) {
        let mut nodes = HashMap::<usize, (usize, Option<&str>), foldhash::fast::RandomState>::default();
        'group: for group in self.paths.iter().chain(&self.branches) {
            nodes.clear();
            let mut anchored = false;
            for &index in group {
                if !self.solved(index) { continue 'group; }
                let joint = &joints[index];
                let length = match joint.kind {
                    ConstraintKind::Rod { length, limits: None }
                    | ConstraintKind::Rope { length, winch: None, .. } => length,
                    _ => continue 'group,
                };
                let (p, _, v, w, ..) = eval_endpoint(&joint.ep0, bodies);
                let (q, _, u, spin, ..) = eval_endpoint(&joint.ep1, bodies);
                if p[0] != q[0] || p[2] != q[2] || p[1] == q[1]
                    || ((p[1] - q[1]).abs() - length).abs() > 1e-9
                    || len3(v) > 1e-12 || len3(w) > 1e-12
                    || len3(u) > 1e-12 || len3(spin) > 1e-12
                { continue 'group; }
                for (ep, point, lower) in [(&joint.ep0, p, p[1] < q[1]), (&joint.ep1, q, q[1] < p[1])] {
                    let Some(i) = ep.body() else {
                        if lower || anchored { continue 'group; }
                        anchored = true;
                        continue;
                    };
                    let body = &bodies[i];
                    if body.grounded || body.controller_driven || body.humanoid_id.is_some()
                        || body.incoming_vertical_motion
                        || !body.movers.is_empty() || body.shifted_by_contact
                        || len3(sub3(point, body.center())) > 1e-9
                    { continue 'group; }
                    let (degree, support) = nodes.entry(i).or_default();
                    *degree += 1;
                    if lower && support.replace(joint.id.as_str()).is_some() { continue 'group; }
                }
            }
            if anchored && nodes.iter().all(|(&i, (degree, support))|
                support.is_some() && *degree == usize::from(bodies[i].joint_count))
            {
                held.extend(nodes.drain().filter_map(|(i, (_, support))| Some((i, support?))));
            }
        }
    }

    fn network(&mut self, group: Vec<usize>, joints: &[MechanicalConstraintSpec], count: usize) {
        if group.len() > 48 {
            self.matrix.motion.resize(count, [[0.; 3]; 2]);
        }
        self.drives |= group.iter().any(|&i| motor(&joints[i]).is_some());
        self.branches.push(group);
    }

    pub(super) fn prepare(
        joints: &[MechanicalConstraintSpec],
        linked: &[usize],
        bodies: &[SimulatedAssembly],
    ) -> Self {
        let mut result = Self::default();
        if linked
            .iter()
            .filter(|&&i| bounds(&joints[i]).is_some())
            .nth(1)
            .is_none()
        {
            return result;
        }
        let mut adjacent = vec![[None; 2]; bodies.len()];
        let mut seen = vec![false; joints.len()];
        if linked.iter().any(|&i| {
            ends(&joints[i])
                .into_iter()
                .flatten()
                .any(|id| bodies[id].joint_count > 2)
        }) {
            // Follow only dynamic endpoints: sharing an anchor does not
            // couple two independent loads. Keep cubic work bounded.
            let mut incident = vec![Vec::new(); bodies.len()];
            for &i in linked {
                if bounds(&joints[i]).is_some() {
                    for id in ends(&joints[i]).into_iter().flatten() {
                        incident[id].push(i);
                    }
                }
            }
            for id in 0..incident.len() {
                if incident[id].len() < 3 {
                    continue;
                }
                let mut group = Vec::new();
                let mut stack = vec![id];
                while let Some(body) = stack.pop() {
                    for i in incident[body].drain(..) {
                        if seen[i] {
                            continue;
                        }
                        seen[i] = true;
                        group.push(i);
                        stack.extend(ends(&joints[i]).into_iter().flatten());
                    }
                }
                result.network(group, joints, bodies.len());
            }
        }
        for &i in linked {
            let mc = &joints[i];
            if seen[i] || bounds(mc).is_none() {
                continue;
            }
            if ends(mc)
                .into_iter()
                .flatten()
                .any(|id| bodies[id].joint_count > 2)
            {
                continue;
            }
            for id in ends(mc).into_iter().flatten() {
                let slots = &mut adjacent[id];
                slots[usize::from(slots[0].is_some())] = Some(i);
            }
        }
        let neighbors = |i: usize| {
            ends(&joints[i]).map(|id| {
                let [a, b] = adjacent[id?];
                if a == Some(i) {
                    b
                } else if b == Some(i) {
                    a
                } else {
                    None
                }
            })
        };
        // Consume open paths from their ends first. Any remaining link
        // with two neighbors belongs to a loop, whose first and last rows
        // interact and cannot be treated as a tridiagonal system.
        for closed in [false, true] {
            for &start in linked {
                if seen[start] {
                    continue;
                }
                let [left, right] = neighbors(start);
                let Some(first) = left.or(right) else {
                    continue;
                };
                if closed != (left.is_some() && right.is_some()) {
                    continue;
                }
                let mut path = vec![start];
                seen[start] = true;
                let mut next = Some(first);
                while let Some(i) = next {
                    if seen[i] {
                        break;
                    }
                    seen[i] = true;
                    path.push(i);
                    next = neighbors(i).into_iter().flatten().find(|&n| !seen[n]);
                }
                if closed {
                    result.network(path, joints, bodies.len());
                } else {
                    result.drives |= path.iter().any(|&i| motor(&joints[i]).is_some());
                    result.paths.push(path);
                }
            }
        }
        if !result.paths.is_empty() || !result.branches.is_empty() {
            result.solved.resize(joints.len(), false);
        }
        result
    }

    pub(super) fn solved(&self, index: usize) -> bool {
        self.solved.get(index).copied().unwrap_or(false)
    }

    pub(super) fn solve(
        &mut self,
        joints: &[MechanicalConstraintSpec],
        bodies: &mut [SimulatedAssembly],
        readings: &mut loads::Readings,
        h: f64,
        drive: bool,
        pivots: &pivots::System,
    ) {
        if drive && !self.drives {
            return;
        }
        self.solved.fill(false);
        // Mixed components defer projection to the pivot solver. For a motor
        // pass, retain the distance solver if the coupled drive did not converge.
        let handled = |i| {
            if drive {
                pivots.driven(i)
            } else {
                pivots.deferred(i)
            }
        };
        for group in &self.branches {
            if handled(group[0]) {
                continue;
            }
            self.selected.clear();
            for &i in group {
                let mc = &joints[i];
                let p = eval_endpoint(&mc.ep0, bodies).0;
                let q = eval_endpoint(&mc.ep1, bodies).0;
                if (drive && motor(mc).is_some()) || stop(mc, len3(sub3(q, p))).is_some() {
                    self.selected.push(i);
                }
            }
            if self.selected.len() >= 2
                && (!drive || self.selected.iter().any(|&i| motor(&joints[i]).is_some()))
                && Self::span(
                    &self.selected,
                    &mut self.scratch,
                    &mut self.work,
                    joints,
                    bodies,
                    readings,
                    h,
                    drive,
                    &mut self.matrix,
                    true,
                )
            {
                for &i in &self.selected {
                    self.solved[i] = true;
                }
            }
        }
        for chain in &self.paths {
            if handled(chain[0]) {
                continue;
            }
            // A slack link cuts the system in two. Keep solving both taut
            // spans instead of reverting the entire chain to iteration.
            let mut path = chain.as_slice();
            while !path.is_empty() {
                let n = path
                    .iter()
                    .position(|&i| {
                        let mc = &joints[i];
                        if matches!(mc.kind, ConstraintKind::Rod { .. })
                            || (drive && motor(mc).is_some())
                        {
                            return false;
                        }
                        let p = eval_endpoint(&mc.ep0, bodies).0;
                        let q = eval_endpoint(&mc.ep1, bodies).0;
                        stop(mc, len3(sub3(q, p))).is_none()
                    })
                    .unwrap_or(path.len());
                if n >= 2
                    && (!drive || path[..n].iter().any(|&i| motor(&joints[i]).is_some()))
                    && Self::span(
                        &path[..n],
                        &mut self.scratch,
                        &mut self.work,
                        joints,
                        bodies,
                        readings,
                        h,
                        drive,
                        &mut self.matrix,
                        false,
                    )
                {
                    for &i in &path[..n] {
                        self.solved[i] = true;
                    }
                }
                if n == path.len() {
                    break;
                }
                path = &path[n + 1..];
            }
        }
    }

    fn span(
        path: &[usize],
        rows: &mut Vec<Row>,
        work: &mut Vec<Equation>,
        joints: &[MechanicalConstraintSpec],
        bodies: &mut [SimulatedAssembly],
        readings: &mut loads::Readings,
        h: f64,
        drive: bool,
        matrix: &mut BranchStorage,
        network: bool,
    ) -> bool {
        rows.clear();
        let mut previous = [None; 2];
        for &i in path {
            let mc = &joints[i];
            let (p, frame, v, _, a, _) = eval_endpoint(&mc.ep0, bodies);
            let (q, _, u, _, b, _) = eval_endpoint(&mc.ep1, bodies);
            let delta = sub3(q, p);
            let dist = len3(delta);
            let command = motor(mc).filter(|_| drive).map(|m| m.command(dist, h));
            let Some((target, sign, unilateral)) = command
                .map(|_| (dist, 1., false))
                .or_else(|| stop(mc, dist))
            else {
                break;
            };
            let error = sign * (dist - target);
            // A small gap still determines the direction of the whole
            // span. Sequential projection can flip the next compressed link.
            let axis = distance_axis(mc, &frame, delta, dist, sub3(u, v), sign);
            let current = ends(mc);
            // Pose projection translates the centers. Velocity impulses at
            // the actual attachments also rotate each body. Cache I^-1(r×n)
            // for both adjacent rows and for the final angular update.
            let mut moments = [[0.; 3]; 2];
            let mut spins = [[0.; 3]; 2];
            let mut response = a + b;
            for (side, point) in [p, q].into_iter().enumerate() {
                if let Some(id) = current[side] {
                    let body = &bodies[id];
                    let moment = cross3(sub3(point, body.center()), axis);
                    if moment != [0.; 3] {
                        moments[side] = moment;
                        spins[side] = body.spin(moment);
                        response += dot3(moment, spins[side]);
                    }
                }
            }
            // Restitution targets are relative to the incoming speed, not
            // the speed left after another link's reaction. Subsequent
            // geometric cleanup must not apply this bounce a second time.
            let speed = dot3(sub3(u, v), axis);
            let desired = match (command, &mc.kind) {
                (Some((target, _)), _) => target,
                (_, ConstraintKind::Rope { restitution, .. })
                    if speed > BOUNCE_VELOCITY_THRESHOLD =>
                {
                    -speed * restitution
                }
                _ => 0.,
            };
            let mut row = Row {
                moments,
                axis,
                inverse: [a, b],
                spins,
                velocity_diagonal: response,
                velocity_coupling: 0.,
                diagonal: a + b,
                coupling: 0.,
                shift: if drive { 0. } else { error },
                impulse: speed - desired,
                cap: command.map_or(f64::INFINITY, |(_, cap)| cap),
                slack: false,
                unilateral,
            };
            if let Some(last) = rows.last() {
                // Reversing either attachment order reverses the shared
                // endpoint sign as well as that link's direction.
                for (side, id) in current.iter().enumerate() {
                    if id.is_none() {
                        continue;
                    }
                    if let Some(other) = previous.iter().position(|x| x == id) {
                        let sign = if side == other { 1. } else { -1. };
                        row.coupling = sign * row.inverse[side] * dot3(axis, last.axis);
                        row.velocity_coupling =
                            row.coupling + sign * dot3(moments[side], last.spins[other]);
                    }
                }
            }
            rows.push(row);
            previous = current;
        }
        // Fall back to regular projection on singular paths or if a stop
        // set does not converge. Do not apply a partial solution.
        if rows.len() != path.len() {
            return false;
        }
        for velocity in [false, true] {
            if drive && !velocity {
                continue;
            }
            work.clear();
            for row in rows.iter() {
                let (diagonal, coupling, rhs) = if velocity {
                    (row.velocity_diagonal, row.velocity_coupling, row.impulse)
                } else {
                    (row.diagonal, row.coupling, row.shift)
                };
                work.push(Equation {
                    diagonal,
                    coupling,
                    rhs,
                    pivot: 0.,
                    value: 0.,
                    lower: if row.slack || row.unilateral {
                        0.
                    } else {
                        -row.cap
                    },
                    upper: if row.slack { 0. } else { row.cap },
                    active: !row.slack,
                });
            }
            let success = if network {
                solve_branch(path, joints, rows, work, matrix, velocity)
            } else {
                solve_stops(work)
            };
            // Duplicate constraints can have a consistent right-hand side
            // even when elimination encounters a zero pivot. Starting CG
            // from zero shares identical rows equally, up to their caps.
            if !success {
                if network && path.len() > 48 {
                    return false;
                }
                for eq in work.iter_mut() {
                    eq.value = 0.;
                    eq.active = eq.lower != eq.upper;
                }
                matrix.motion.resize(bodies.len(), [[0.; 3]; 2]);
                if !large_branch(path, joints, rows, work, matrix, velocity) {
                    return false;
                }
            }
            for (k, (eq, row)) in work.iter().zip(rows.iter_mut()).enumerate() {
                if velocity {
                    row.impulse = eq.value;
                } else {
                    row.shift = eq.value;
                    // A neighboring correction can release a distance stop.
                    // Keep it out of the velocity solve until contact.
                    if !eq.active {
                        if network || !success {
                            row.slack = eq.pivot < -1e-10;
                            continue;
                        }
                        let left = if k == 0 {
                            0.
                        } else {
                            eq.coupling * work[k - 1].value
                        };
                        let right = work.get(k + 1).map_or(0., |r| r.coupling * r.value);
                        row.slack = eq.rhs - left - right < -1e-10;
                    }
                }
            }
        }
        for (&i, row) in path.iter().zip(rows.iter()) {
            let mc = &joints[i];
            loads::solve(readings.get_mut(i).map(|r| &mut r.1), mc, bodies, h, |b| {
                for (side, id) in ends(mc).into_iter().enumerate() {
                    if let Some(id) = id {
                        let sign = if side == 0 { 1. } else { -1. };
                        let weight = sign * row.inverse[side];
                        let shift = scale3(row.axis, weight * row.shift);
                        b[id].pos = add3(b[id].pos, shift);
                        if shift[1] > 1e-4 {
                            b[id].grounded = false;
                        }
                        b[id].lin_vel = add3(b[id].lin_vel, scale3(row.axis, weight * row.impulse));
                        b[id].ang_vel =
                            add3(b[id].ang_vel, scale3(row.spins[side], sign * row.impulse));
                    }
                }
            });
        }
        true
    }
}
