//! Velocity targets are impulses in the reference frame. A line has one
//! constrained degree of freedom and a plane has two, never three.
use super::*;

/// Prediction takes a world-space target. Use the solver's attachment frames,
/// orthonormal plane and support velocity instead of treating local axes as world axes.
pub(crate) fn character_target(ctx: &world::WorldRef, id: &str, part: &str,
    same_body: impl Fn(&str) -> bool, mass: impl FnOnce() -> Option<f64>)
    -> Option<(([f64; 3], crate::humanoid_motion::MoverAxes), Option<crate::humanoid_motion::MoverLimit>)> {
    let workspace = ctx.borrow().services.get("Workspace")?.clone();
    let in_scope = |p: &str| in_world_root(&ctx.borrow(), p, &workspace);
    if !in_scope(id) || !in_scope(part) { return None; }
    let (rotation, local, other) = match read_enum_val(ctx, id, "RelativeTo").unwrap_or(2) {
        0 => {
            let att = read_ref(ctx, id, "Attachment0")?;
            let (_, (_, local)) = attachment_on_body(ctx, &ctx.borrow(), &att)?;
            (read_part_frame(ctx, part)?.1, local, None)
        }
        1 => (IDENTITY_ROT, IDENTITY_ROT, Some(read_ref(ctx, id, "Attachment1")?)),
        2 => (IDENTITY_ROT, IDENTITY_ROT, None),
        _ => return None,
    };
    // A relative velocity between welded parts cannot drive their shared
    // assembly. Reject it before it can take precedence over another drive.
    let drive = Drive::read(ctx, id, local, other.as_deref(), &|p| in_scope(p) && !same_body(p))?;
    let basis = drive.frame.basis(&rotation);
    drive.motion_target(basis, mass)
}

fn reaction_tensor(ctx: &world::WorldRef, part: &str, members: &[String]) -> Option<[[f64; 3]; 3]> {
    let root = geometry::mass_assembly_root(ctx, members, part).ok()?;
    Some(geometry::assembly_inertia::component(ctx, part, members, &root).ok()?.1.tensor)
}

impl Drive {
    pub(super) fn predicted_spin(&self, ctx: &world::WorldRef, driven: &str, rot: &[f64; 9], root: &str) -> Option<SpinRow> {
        let Limit::Magnitude(max) = self.limit else { return None };
        let torque = max.is_finite().then_some(max);
        let relative = mul_mat_vec(&self.frame.basis(rot), self.target);
        let support = self.frame.support_velocity();
        let target = add3(relative, support);
        if !target.iter().all(|v| v.abs() <= 1e6) { return None; }
        if self.frame.follows_self {
            // Attachment0 can sit on a welded member. Preserve its axis in
            // root space so a corrected root pose also turns the motor.
            let local_spin = if driven == root {
                mul_mat_vec(&self.frame.axes, self.target)
            } else {
                let (_, root_rot) = read_part_frame(ctx, root)?;
                mul_mat_vec(&transpose_mat(&root_rot), target)
            };
            let initial = read_vec3_prop(ctx, root, "AssemblyAngularVelocity").unwrap_or_default();
            return Some(SpinRow::Local { local_spin, torque, resolved: target, initial });
        }
        let reaction = self.frame.prediction_reaction(ctx)?;
        if reaction.is_none() && cross3(relative, support) == [0.;3] {
            return Some(SpinRow::Constraint(target, torque));
        }
        let initial = read_vec3_prop(ctx, driven, "AssemblyAngularVelocity").unwrap_or_default();
        // Keep the initial absolute target for consumers without group support.
        let resolved = if let Some((_, b)) = &reaction {
            use geometry::assembly_inertia::{multiply, solve};
            let own = geometry::mass_assembly_members(ctx, driven).ok()?;
            let a = reaction_tensor(ctx, driven, &own)?;
            let total = std::array::from_fn(|i| add3(a[i], b[i]));
            solve(total, add3(multiply(a, initial), multiply(*b, target))).ok()?
        } else { target };
        resolved.iter().all(|v| v.abs() <= 1e6).then_some(SpinRow::Relative {
            relative, support, torque, reaction, initial, resolved,
        })
    }

    fn motion_target(&self, basis: [f64; 9], mass: impl FnOnce() -> Option<f64>)
        -> Option<(([f64; 3], crate::humanoid_motion::MoverAxes), Option<crate::humanoid_motion::MoverLimit>)> {
        use crate::humanoid_motion::{MoverAxes, MoverLimit};
        let target = add3(self.frame.support_velocity(), mul_mat_vec(&basis, self.target));
        let mut directions = (0..self.dimensions)
            .filter(|&i| !matches!(self.limit, Limit::Axes(f) if f[i] <= 0.))
            .map(|i| [basis[i], basis[i+3], basis[i+6]]);
        let axes = match (directions.next(), directions.next(), directions.next()) {
            (Some(a), None, _) => MoverAxes::Line(a),
            (Some(a), Some(b), None) => MoverAxes::Plane(cross3(a, b)),
            (Some(_), Some(_), Some(_)) => MoverAxes::Full,
            _ => return None,
        };
        let max_accel = match self.limit {
            Limit::Magnitude(force) if force.is_finite() => mass()
                .map(|m| force / m).filter(|a| a.is_finite()).map(MoverLimit::Magnitude),
            Limit::Axes(forces) if forces.iter().any(|f| *f > 0. && f.is_finite()) => {
                mass().map(|m| MoverLimit::Axes {
                    gains: None,
                    basis: std::array::from_fn(|i| [basis[i], basis[i+3], basis[i+6]]),
                    caps: forces.map(|f| (f/m).is_finite().then_some(f/m)),
                })
            }
            _ => None,
        };
        target.iter().all(|x| x.is_finite() && x.abs() <= 1e6)
            .then_some(((target, axes.normalized()?), max_accel))
    }
}

#[derive(Clone, Copy, Debug)]
enum Limit {
    Magnitude(f64),
    Axes([f64; 3]),
}

pub(super) enum ReferenceKind {
    Position,
    Axes,
    Linear,
    Angular,
}

#[derive(Clone)]
pub(super) struct Frame {
    pub(super) slot: usize,
    axes: [f64; 9],
    follows_self: bool,
    reference: Option<Box<Reference>>,
}

impl Frame {
    pub(super) fn prediction_reaction(&self, ctx: &world::WorldRef) -> Option<Option<(String, [[f64;3];3])>> {
        let Some(part) = self.reaction_part() else { return Some(None) };
        let anchored = |id: &str| read_bool(ctx, id, "Anchored") == Some(true);
        if anchored(part) { return Some(None); }
        let members = geometry::mass_assembly_members(ctx, part).ok()?;
        if members.iter().any(|member| anchored(member)) { return Some(None); }
        let root = geometry::mass_assembly_root(ctx, &members, part).ok()?;
        let tensor = geometry::assembly_inertia::component(ctx, part, &members, &root).ok()?.1.tensor;
        Some(Some((root, tensor)))
    }
    pub(super) fn simple(local: bool) -> Self {
        Self {
            axes: IDENTITY_ROT,
            slot: usize::MAX,
            follows_self: local,
            reference: None,
        }
    }
    pub(super) fn read(
        ctx: &world::WorldRef,
        id: &str,
        local: [f64; 9],
        att1: Option<&str>,
        in_scope: &impl Fn(&str) -> bool,
        relative: i64,
        kind: ReferenceKind,
    ) -> Option<Self> {
        let mut frame = Self::simple(relative == 0);
        if relative == 0 {
            frame.axes = local;
        } else if relative == 1 {
            let att = att1?;
            let w = ctx.borrow();
            let (part, (_, local_rot)) = attachment_on_body(ctx, &w, att)?;
            if !in_scope(&part) {
                return None;
            }
            let (_, part_rot) = read_part_frame(ctx, &part)?;
            let rotation = mul_mat(&part_rot, &local_rot);
            let (velocity, reaction) = match kind {
                ReferenceKind::Position => ([0.; 3], read_bool(ctx,id,"ReactionForceEnabled") == Some(true)),
                ReferenceKind::Angular => (
                    read_vec3_prop(ctx, &part, "AssemblyAngularVelocity").unwrap_or_default(),
                    read_bool(ctx, id, "ReactionTorqueEnabled") == Some(true),
                ),
                ReferenceKind::Linear => (
                    read_vec3_prop(ctx, &part, "AssemblyLinearVelocity").unwrap_or_default(),
                    read_bool(ctx, id, "ReactionForceEnabled") != Some(false),
                ),
                ReferenceKind::Axes => ([0.; 3], false),
            };
            frame.reference = Some(Box::new(Reference {
                part: part.into_owned(),
                rotation,
                velocity,
                reaction,
                motion: Motion::Fixed,
            }));
        }
        Some(frame)
    }

    pub(super) fn rebase(&mut self, rot: &[f64; 9]) {
        if self.follows_self {
            self.axes = mul_mat(rot, &self.axes);
        }
    }
    pub(super) fn basis(&self, rot: &[f64; 9]) -> [f64; 9] {
        if self.follows_self {
            mul_mat(rot, &self.axes)
        } else if let Some(r) = &self.reference {
            mul_mat(&r.rotation, &self.axes)
        } else {
            self.axes
        }
    }
    pub(super) fn has_reference(&self) -> bool {
        self.reference.is_some()
    }
    pub(super) fn fixed_world(&self) -> bool {
        !self.follows_self && !self.has_reference()
    }
    pub(super) fn reference_part(&self) -> Option<&str> {
        self.reference.as_ref().map(|r| r.part.as_str())
    }
    pub(super) fn bound_body(&self) -> Option<usize> {
        self.reference.as_ref()?.motion.bound().map(|(i,_)|i)
    }
    pub(super) fn support_velocity(&self) -> [f64; 3] {
        self.reference.as_ref().map_or([0.; 3], |r| r.velocity)
    }
    pub(super) fn reaction_part(&self) -> Option<&str> {
        self.reference
            .as_ref()
            .filter(|r| r.reaction)
            .map(|r| r.part.as_str())
    }
}

impl MoverSpec {
    pub(super) fn frame(&self) -> Option<&Frame> {
        match self {
            Self::AlignPosition(d) => Some(&d.frame),
            Self::AlignOrientation(d) => Some(&d.frame),
            Self::LinearVelocity(d) | Self::AngularVelocity(d) => Some(&d.frame),
            Self::Force { frame, .. } | Self::Torque { frame, .. } => Some(frame),
            _ => None,
        }
    }
    pub(super) fn frame_mut(&mut self) -> Option<&mut Frame> {
        match self {
            Self::AlignPosition(d) => Some(&mut d.frame),
            Self::AlignOrientation(d) => Some(&mut d.frame),
            Self::LinearVelocity(d) | Self::AngularVelocity(d) => Some(&mut d.frame),
            Self::Force { frame, .. } | Self::Torque { frame, .. } => Some(frame),
            _ => None,
        }
    }
}

#[derive(Clone)]
pub(super) struct Drive {
    pub(super) frame: Frame,
    dimensions: usize,
    target: [f64; 3],
    limit: Limit,
}

// Most drives are world- or self-relative. Do not reserve a second pose in
// the mover enum for those or for unrelated movers.
#[derive(Clone)]
struct Reference {
    part: String,
    rotation: [f64; 9],
    velocity: [f64; 3],
    reaction: bool,
    motion: Motion,
}

// Reuse the space reserved for a simulated reference's local rotation.
// Excluded supports only advance virtually within the current step.
#[derive(Clone, Copy)]
enum Motion {
    Fixed,
    Bound(usize, [f64; 9]),
    Rotating([f64; 3]),
    Support { angular: [f64; 3], linear: [f64; 3] },
}

impl Motion {
    fn bound(self) -> Option<(usize, [f64; 9])> {
        match self {
            Self::Bound(i, local) => Some((i, local)),
            _ => None,
        }
    }
}

fn pair(ctx: &world::WorldRef, id: &str, name: &str) -> Option<[f64; 2]> {
    let raw = world::get_property(ctx, id, name).ok()?;
    let items = raw.get("$vector2").unwrap_or(&raw).as_array()?;
    let [x, y] = items.as_slice() else {
        return None;
    };
    Some([parse_number_json(x)?, parse_number_json(y)?])
}

fn axes(x: [f64; 3], y: [f64; 3], z: [f64; 3]) -> [f64; 9] {
    [x[0], y[0], z[0], x[1], y[1], z[1], x[2], y[2], z[2]]
}

pub(crate) struct OwnedLinear {
    drive: Drive,
    support: [f64;3],
    pub reference_spin: [f64;3],
}

impl std::fmt::Debug for OwnedLinear {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OwnedLinear").field("target",&self.drive.target)
            .field("limit",&self.drive.limit).finish()
    }
}

impl OwnedLinear {
    pub(crate) fn follow_reference(&mut self) {
        self.drive.frame.follows_self = true;
    }

    pub(crate) fn new(
        basis: [f64;9], local: bool, support: [f64;3], dimensions: usize,
        target: [f64;3], directions: Option<[[f64;3];2]>, cap: f64, caps: Option<[f64;3]>,
    ) -> Option<Self> {
        let mut frame = Frame::simple(local);
        frame.axes = if let Some([x,y]) = directions {
            let primary = normalize3(x);
            if primary == [0.;3] { return None; }
            let normal = normalize3(cross3(primary,y));
            if dimensions == 2 && normal == [0.;3] { return None; }
            mul_mat(&basis,&axes(primary,cross3(normal,primary),normal))
        } else { basis };
        // Projection uses the transpose as the inverse. Remove packed
        // attachment scale drift once, before accumulating any impulses.
        if frame.axes != IDENTITY_ROT {
            frame.axes = orthonormalize(frame.axes);
        }
        let limit = caps.map_or(Limit::Magnitude(cap), Limit::Axes);
        Some(Self { drive: Drive { frame, dimensions, target, limit }, support, reference_spin:[0.;3] })
    }

    pub(crate) fn project(&self, rotation: &[f64;9], velocity: [f64;3], scale: f64,
        previous: [f64;3], relaxation: f64) -> [f64;3] {
        self.project_at(rotation,velocity,scale,previous,relaxation,0.)
    }

    pub(crate) fn project_at(&self, rotation: &[f64;9], velocity: [f64;3], scale: f64,
        previous: [f64;3], relaxation: f64, end_time:f64) -> [f64;3] {
        let mut basis = self.drive.frame.basis(rotation);
        // A velocity drive constrains the end-of-step velocity. Rotate
        // its axes (including force limits), not the free velocity.
        if self.reference_spin != [0.;3] && end_time>0. {
            let rate = len3(self.reference_spin);
            if rate > 1e-12 {
                let turn = axis_angle_matrix(scale3(self.reference_spin,rate.recip()),rate*end_time);
                basis = mul_mat(&turn,&basis);
            }
        }
        let old = mul_mat_vec(&transpose_mat(&basis),previous);
        self.drive.project(&basis,sub3(velocity,self.support),scale,old,relaxation).0
    }

    pub(crate) fn speed_bound(&self) -> f64 {
        len3(self.drive.target) + len3(self.support)
    }
}

impl Drive {
    pub(super) fn walker_drive(&self, rotation: &[f64; 9], mass: f64)
        -> Option<(([f64; 3], crate::humanoid_motion::MoverAxes), Option<crate::humanoid_motion::MoverLimit>)> {
        self.motion_target(self.frame.basis(rotation), || Some(mass))
    }

    pub(super) fn ramp_times(&self, body: &SimulatedAssembly, bodies: &[SimulatedAssembly],
        gravity: f64, mut emit: impl FnMut(f64)) {
        // A two-way drive reaches its relative target through both bodies'
        // velocity changes. A one-way reference contributes only motion.
        let reference = self.frame.bound_body().map(|j| &bodies[j]);
        let reaction = reference.filter(|_| self.frame.reaction_part().is_some());
        let mass = reaction.map_or(body.mass, |other| (body.mass.recip() + other.mass.recip()).recip());
        let gravity = if reference.is_some_and(|other| !other.grounded && !other.humanoid_flying) {
            0.
        } else { gravity };
        let basis = self.frame.basis(&body.rot);
        let relative = sub3(body.lin_vel, reference.map_or_else(|| self.frame.support_velocity(), |other| other.lin_vel));
        let mut delta = sub3(self.target, mul_mat_vec(&transpose_mat(&basis), relative));
        let mut bias = [0.; 3];
        for i in 0..3 {
            if i < self.dimensions { bias[i] = gravity * basis[3+i]; }
            else { delta[i] = 0.; }
        }
        match self.limit {
            Limit::Axes(forces) => {
                for i in 0..self.dimensions {
                    if forces[i] > 0. {
                        emit(delta[i] / ((forces[i] / mass).copysign(delta[i]) - bias[i]));
                    }
                }
            }
            Limit::Magnitude(force) if force.is_finite() => {
                // All driven axes share one budget: |delta/t + bias| = force/mass.
                if let Some(time) = crate::humanoid_motion::ramp_time(delta, bias, force / mass) {
                    emit(time);
                }
            }
            _ => {}
        }
    }

    pub(super) fn resting_brake(&self, angular: bool) -> bool {
        // Attachment1 adds its own motion even at a zero target. A rotating
        // Attachment0 can tilt a linear brake into the gravity axis.
        if self.frame.has_reference() || (!angular && self.frame.follows_self) {
            return false;
        }
        (0..self.dimensions).all(|i| {
            if matches!(self.limit, Limit::Axes(f) if f[i] <= 0.) {
                return true;
            }
            self.target[i] == 0. && (angular || self.frame.axes[3 + i] == 0.)
        })
    }

    pub(super) fn read(
        ctx: &world::WorldRef,
        id: &str,
        local: [f64; 9],
        att1: Option<&str>,
        in_scope: &impl Fn(&str) -> bool,
    ) -> Option<Self> {
        let relative = read_enum_val(ctx, id, "RelativeTo").unwrap_or(2);
        let mode = read_enum_val(ctx, id, "VelocityConstraintMode").unwrap_or(2);
        let (basis, dimensions, target) = match mode {
            0 => {
                let line =
                    normalize3(read_vec3_prop(ctx, id, "LineDirection").unwrap_or([1., 0., 0.]));
                if line == [0.; 3] {
                    return None;
                }
                (
                    axes(line, [0.; 3], [0.; 3]),
                    1,
                    [read_number(ctx, id, "LineVelocity").unwrap_or(0.), 0., 0.],
                )
            }
            1 => {
                let [x, y] = pair(ctx, id, "PlaneVelocity").unwrap_or([0.; 2]);
                if !x.is_finite() || !y.is_finite() {
                    return None;
                }
                let plane = if relative == 2 {
                    let primary = normalize3(
                        read_vec3_prop(ctx, id, "PrimaryTangentAxis").unwrap_or([1., 0., 0.]),
                    );
                    let tangent =
                        read_vec3_prop(ctx, id, "SecondaryTangentAxis").unwrap_or([0., 1., 0.]);
                    let normal = normalize3(cross3(primary, tangent));
                    if normal == [0.; 3] {
                        return None;
                    }
                    axes(primary, cross3(normal, primary), normal)
                } else {
                    IDENTITY_ROT
                };
                (plane, 2, [x, y, 0.])
            }
            _ => (
                IDENTITY_ROT,
                3,
                read_vec3_prop(ctx, id, "VectorVelocity").unwrap_or([0.; 3]),
            ),
        };

        let limit = if read_bool(ctx, id, "ForceLimitsEnabled") == Some(false) {
            Limit::Magnitude(f64::INFINITY)
        } else if dimensions > 1 && read_enum_val(ctx, id, "ForceLimitMode") == Some(1) {
            let forces = if dimensions == 2 {
                let [a, b] = pair(ctx, id, "MaxPlanarAxesForce").unwrap_or([1000.; 2]);
                [a, b, 0.]
            } else {
                read_vec3_allow_inf(ctx, id, "MaxAxesForce").unwrap_or([1000.; 3])
            }
            .map(|f| f.max(0.));
            if forces == [0.; 3] {
                return None;
            }
            Limit::Axes(forces)
        } else {
            let f = read_number_allow_inf(ctx, id, "MaxForce").unwrap_or(1000.);
            if f <= 0. {
                return None;
            }
            Limit::Magnitude(f)
        };
        let mut frame = Frame::read(
            ctx,
            id,
            local,
            att1,
            in_scope,
            relative,
            ReferenceKind::Linear,
        )?;
        frame.axes = mul_mat(&frame.axes, &basis);
        Some(Self {
            frame,
            dimensions,
            target,
            limit,
        })
    }

    pub(super) fn angular(
        ctx: &world::WorldRef,
        id: &str,
        local: [f64; 9],
        att1: Option<&str>,
        in_scope: &impl Fn(&str) -> bool,
    ) -> Option<Self> {
        let max = read_number_allow_inf(ctx, id, "MaxTorque").unwrap_or(0.);
        if max <= 0. {
            return None;
        }
        let target = read_vec3_prop(ctx, id, "AngularVelocity").unwrap_or_default();
        let relative = read_enum_val(ctx, id, "RelativeTo").unwrap_or(2);
        let frame = Frame::read(
            ctx,
            id,
            local,
            att1,
            in_scope,
            relative,
            ReferenceKind::Angular,
        )?;
        Some(Self {
            frame,
            target,
            dimensions: 3,
            limit: Limit::Magnitude(max),
        })
    }

    // Bound travel from the same driven axes and force caps used by
    // the solver. Include the opposite impulse on a dynamic reference.
    pub(super) fn sweep_travel(&self, i: usize, bodies: &[SimulatedAssembly], dt: f64,
                               travel: &mut [Aabb3]) {
        let body = &bodies[i];
        let reference = self.frame.bound_body();
        if reference == Some(i) { return; }
        let reaction = reference.filter(|_| self.frame.reaction_part().is_some());
        let velocity = reference.map_or_else(|| self.frame.support_velocity(), |j| bodies[j].lin_vel);
        let relative = sub3(body.lin_vel,velocity);
        let inv = body.mass.recip();
        let other = reaction.map_or(0., |j| bodies[j].mass.recip());
        let basis = self.frame.basis(&body.rot);
        let (change,_) = self.correction(&basis,relative,dt*(inv+other));
        let mut extend = |index: usize, share: f64| {
            if self.frame.fixed_world() {
                travel[index] = travel[index].swept(scale3(change,dt*share));
            } else {
                // A turning attachment can redirect the entire drive.
                let cap = match self.limit {
                    Limit::Magnitude(f) => f,
                    Limit::Axes(f) => len3(f),
                };
                let speed = (len3(self.target)+len3(relative)).min(cap*dt*(inv+other));
                let radius = [speed*dt*share.abs();3];
                travel[index].min = sub3(travel[index].min,radius);
                travel[index].max = add3(travel[index].max,radius);
            }
        };
        extend(i,inv/(inv+other));
        if let Some(j) = reaction { extend(j,-other/(inv+other)); }
    }

    // A reference contributes velocity even when it receives no reaction.
    fn endpoints(&self, bodies: &[SimulatedAssembly], i: usize, angular: bool)
        -> Option<([f64; 3], Option<usize>)> {
        let Some(j) = self.frame.bound_body() else {
            return Some((self.frame.support_velocity(), None));
        };
        if i == j { return None; }
        let speed = if angular { bodies[j].ang_vel } else { bodies[j].lin_vel };
        Some((speed, self.frame.reaction_part().map(|_| j)))
    }

    pub(super) fn preview_impulse(&self, bodies: &[SimulatedAssembly], i: usize, h: f64,
        angular: bool) -> Option<(Option<usize>, [f64; 3])> {
        let (reference, other) = self.endpoints(bodies, i, angular)?;
        let body = &bodies[i];
        let basis = self.frame.basis(&body.rot);
        let impulse = if angular {
            let Limit::Magnitude(cap) = self.limit else { return None };
            let target = add3(reference, mul_mat_vec(&basis, self.target));
            let delta = sub3(target, body.ang_vel);
            align::cap(physics_angular::drive_impulse(bodies, i, other, delta), cap * h)
        } else {
            let sum = body.mass.recip() + other.map_or(0., |j| bodies[j].mass.recip());
            let (change, _) = self.correction(&basis, sub3(body.lin_vel, reference), h * sum);
            scale3(change, sum.recip())
        };
        Some((other, impulse))
    }

    fn correction(
        &self,
        basis: &[f64; 9],
        relative: [f64; 3],
        step_per_mass: f64,
    ) -> ([f64; 3], bool) {
        self.project(basis,relative,step_per_mass,[0.;3],1.)
    }

    fn project(
        &self,
        basis: &[f64;9],
        relative: [f64;3],
        step_per_mass: f64,
        previous: [f64;3],
        relaxation: f64,
    ) -> ([f64;3],bool) {
        let current = mul_mat_vec(&transpose_mat(basis), relative);
        let mut diff = [0.; 3];
        let mut horizontal = false;
        for i in 0..self.dimensions {
            let mut d = previous[i] + relaxation * (self.target[i] - current[i]);
            if let Limit::Axes(f) = self.limit {
                if f[i] <= 0. {
                    continue;
                }
                let max = f[i] * step_per_mass;
                d = d.clamp(-max, max);
            }
            diff[i] = d;
            horizontal |= basis[i].abs() > 1.0e-4 || basis[6 + i].abs() > 1.0e-4;
        }
        if let Limit::Magnitude(f) = self.limit {
            let cap = f * step_per_mass;
            let len = len3(diff);
            if len > cap {
                diff = scale3(diff, cap / len)
            }
        }
        (mul_mat_vec(basis, diff), horizontal)
    }
}

// Resolve dynamic reference frames once per step. A filtered or anchored
// endpoint supplies velocity but is not written or given an impulse.
pub(super) fn bind(
    ctx: &world::WorldRef,
    bodies: &mut [SimulatedAssembly],
    lookup: &MemberLookup<'_>,
    may_substep: bool,
) {
    for i in 0..bodies.len() {
        for k in 0..bodies[i].movers.len() {
            let Some(r) = bodies[i].movers[k]
                .frame()
                .and_then(|f| f.reference.as_deref())
            else {
                continue;
            };
            let part = r.part.as_str();
            let rotation = r.rotation;
            // For the common one- or two-mover case a scan costs less than
            // allocating an index. Many drives share the joint lookup.
            let target = if lookup.is_empty() {
                bodies.iter().position(|b| b.parts().any(|m| m.id == part))
            } else {
                lookup.get(part).map(|&(body, _)| body)
            };
            let Some(j) = target else {
                // Position drives follow the offset point, not the COM.
                // Only sample supports outside this step: simulated bodies
                // already supply live point velocities on every substep.
                match &mut bodies[i].movers[k] {
                    MoverSpec::AlignPosition(d) => {
                        let Some(r) = d.frame.reference.as_mut() else { continue };
                        if let Some((origin, _)) = read_part_frame(ctx, &r.part) {
                            let (velocity, angular) = support_motion(ctx, &r.part, origin, d.target);
                            r.velocity = velocity;
                            if may_substep && (angular != [0.; 3] || velocity != [0.; 3]) {
                                let linear = if angular == [0.; 3] { velocity } else {
                                    read_vec3_prop(ctx, &r.part, "AssemblyLinearVelocity").unwrap_or_default()
                                };
                                r.motion = Motion::Support { angular, linear };
                            }
                        }
                    }
                    mover => {
                        if !may_substep { continue; }
                        let spin_reference = matches!(mover,
                            MoverSpec::AlignOrientation(_) | MoverSpec::AngularVelocity(_));
                        let Some(r) = mover.frame_mut().and_then(|f| f.reference.as_mut()) else { continue };
                        let angular = if spin_reference {
                            r.velocity
                        } else {
                            read_vec3_prop(ctx, &r.part, "AssemblyAngularVelocity").unwrap_or_default()
                        };
                        if angular != [0.; 3] {
                            r.motion = Motion::Rotating(angular);
                        }
                    }
                }
                continue;
            };
            if r.reaction && matches!(bodies[i].movers[k], MoverSpec::AngularVelocity(_) | MoverSpec::AlignPosition(_) | MoverSpec::AlignOrientation(_)) {
                bodies[j].ensure_inertia(ctx);
            }
            if let MoverSpec::AlignPosition(d) = &bodies[i].movers[k] {
                let local = mul_mat_vec(&transpose_mat(&bodies[j].rot), sub3(d.target,bodies[j].pos));
                if let MoverSpec::AlignPosition(d) = &mut bodies[i].movers[k] {
                    d.target = local;
                }
            }
            let relative = mul_mat(&transpose_mat(&bodies[j].rot), &rotation);
            if let Some(r) = bodies[i].movers[k]
                .frame_mut()
                .and_then(|f| f.reference.as_mut())
            {
                r.motion = Motion::Bound(j, relative);
            }
        }
    }
}

// Snapshot the current rotations before the force pass. The numeric index
// is bound once per step; re-read only the pose during subsequent substeps.
pub(super) fn refresh_frames(bodies: &mut [SimulatedAssembly], previous_h: f64) {
    for i in 0..bodies.len() {
        for k in 0..bodies[i].movers.len() {
            let Some(motion) = bodies[i].movers[k]
                .frame()
                .and_then(|f| f.reference.as_ref())
                .map(|r| r.motion)
            else {
                continue;
            };
            let Motion::Bound(j, local) = motion else {
                if previous_h == 0. { continue; }
                let (Motion::Rotating(angular) | Motion::Support { angular, .. }) = motion else {
                    continue;
                };
                let mover = &mut bodies[i].movers[k];
                let Some(r) = mover.frame_mut().and_then(|f| f.reference.as_mut()) else { continue };
                let point = match motion {
                    Motion::Support { linear, .. } => Some((&mut r.velocity, linear)),
                    _ => None,
                };
                let travel = advance_support(&mut r.rotation, angular, point, previous_h);
                if let MoverSpec::AlignPosition(d) = mover {
                    d.target = add3(d.target, travel);
                    if let Motion::Support { linear, .. } = motion {
                        if d.fixed_arm != [0.;3] {
                            d.fixed_arm = add3(d.fixed_arm,sub3(travel,scale3(linear,previous_h)));
                        }
                    }
                }
                continue;
            };
            let rotation = mul_mat(&bodies[j].rot, &local);
            if let Some(r) = bodies[i].movers[k]
                .frame_mut()
                .and_then(|f| f.reference.as_mut())
            {
                r.rotation = rotation;
            }
        }
    }
}

struct Row {
    body: usize,
    mover: usize,
    reference: Option<usize>,
    reaction: Option<usize>,
    basis: [f64; 9],
    impulse: [f64; 3],
    relaxation: f64,
}

enum AngularCommand {
    Modern(orientation::Target, f64),
    Legacy(physics_angular::LegacyMotor),
    Resolved,
}

// Shared by the isolated solver and the adaptive clock's read-only preview.
pub(super) fn legacy_linear(body: &SimulatedAssembly, velocity: [f64; 3],
    max_force: [f64; 3], p: f64, h: f64) -> [f64; 3] {
    // Even high gains must respect MaxForce and stop at the target.
    let scale = h / body.mass;
    let gain = (p * scale).min(1.);
    std::array::from_fn(|axis| {
        let limit = max_force[axis].max(0.) * scale;
        let v = body.lin_vel[axis];
        v + ((velocity[axis] - v) * gain).clamp(-limit, limit)
    })
}

pub(super) fn legacy_spin(body: &SimulatedAssembly, mover: &MoverSpec, h: f64) -> [f64; 3] {
    let motor = body.legacy_motor(mover, h);
    let impulse = motor.project(body, [0.; 3], 1., inverse_inertia(body));
    add3(body.ang_vel, body.spin(impulse))
}

fn inverse_inertia(body: &SimulatedAssembly) -> [[f64; 3]; 3] {
    [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]].map(|axis| body.spin(axis))
}

#[derive(Default)]
pub(super) struct Coupled {
    rows: Vec<Row>,
    changes: Vec<[f64; 3]>,
    targets: Vec<AngularCommand>,
    pushes: Vec<align::Push>,
    isolated: Vec<std::ops::Range<usize>>,
}

impl Coupled {
    pub(super) fn prepare(bodies: &[SimulatedAssembly], slots: usize) -> (Self, Self) {
        if slots < 2 {
            return Default::default();
        }
        let drives = bodies.iter().enumerate().flat_map(|(i, b)| {
            b.movers.iter().enumerate().filter_map(move |(k, m)| {
                let (frame, angular, position) = match m {
                    MoverSpec::BodyVelocity { .. } => return Some((i, k, None, None, false, false)),
                    MoverSpec::BodyPosition(_) => return Some((i, k, None, None, false, true)),
                    MoverSpec::BodyGyro { .. } | MoverSpec::BodyAngularVelocity { .. } => {
                        return Some((i, k, None, None, true, false));
                    }
                    MoverSpec::LinearVelocity(d) => (&d.frame, false, false),
                    MoverSpec::AlignPosition(d) => (&d.frame, false, true),
                    MoverSpec::AngularVelocity(d) => (&d.frame, true, false),
                    MoverSpec::AlignOrientation(d) => (&d.frame, true, false),
                    _ => return None,
                };
                let reference = frame.bound_body();
                if reference == Some(i) {
                    return None;
                }
                let reaction = reference.filter(|_| frame.reaction_part().is_some());
                Some((i, k, reference, reaction, angular, position))
            })
        });
        if drives.clone().nth(1).is_none() {
            return Default::default();
        }
        #[derive(Clone, Copy, Default)]
        struct Degree {
            count: [usize; 2],
            servos: usize,
            legacy_spin: usize,
            position: bool,
            follower: Option<std::num::NonZeroUsize>,
        }
        let mut degree = vec![Degree::default(); bodies.len()];
        for (i, k, _, reaction, angular, position) in drives.clone() {
            if matches!(bodies[i].movers[k], MoverSpec::BodyPosition(_)) {
                degree[i].servos += 1;
            }
            if angular && bodies[i].movers[k].frame().is_none() {
                degree[i].legacy_spin += 1;
            }
            for j in [Some(i), reaction].into_iter().flatten() {
                degree[j].count[angular as usize] += 1;
                degree[j].position |= position;
            }
        }
        let mut linear = Self::default();
        let mut spins = Self::default();
        let mut followers = false;
        for (i, k, reference, reaction, angular, position) in drives {
            let count = |j: usize| degree[j].count[angular as usize];
            let n = count(i).max(reaction.map_or(0, count));
            // An attachment samples point velocity and can transmit torque.
            // Include both drives even if each is alone in its own block.
            let crosses =
                |j: usize| (angular && degree[j].position) || (position && degree[j].count[1] > 0);
            let mixed = crosses(i) || reaction.is_some_and(crosses);
            let follows = reaction.is_none()
                && reference.is_some_and(|j| count(j) > 0 || (position && degree[j].count[1] > 0));
            if n == 1 && !mixed && !follows {
                continue;
            }
            let group = if angular { &mut spins } else { &mut linear };
            // Rows are ordered by body. With one fixed-reference speed
            // constraint and only local legacy motors, the final speed is
            // known if the constraint can supply the required load.
            let isolated = if angular {
                degree[i].legacy_spin + 1 == n && bodies[i].movers[k].frame().is_some()
            } else {
                degree[i].count[1] == 0 && degree[i].servos + 1 == n
                    && matches!(&bodies[i].movers[k], MoverSpec::LinearVelocity(_))
            };
            // A reaction pair can also be solved in isolation if the
            // only other linear loads on either end are position servos.
            let paired = !angular && reaction.is_some_and(|j| {
                matches!(bodies[i].movers[k], MoverSpec::LinearVelocity(_))
                    && [i,j].into_iter().all(|b| degree[b].count[1] == 0
                        && degree[b].servos + 1 == count(b))
            });
            if paired || (isolated && !mixed && reference.is_none()) {
                let start = group.rows.partition_point(|row| row.body < i);
                group.isolated.push(start..start + count(i));
            }
            let block_size = if angular {
                n
            } else if matches!(bodies[i].movers[k], MoverSpec::BodyPosition(_)) {
                degree[i].servos
            } else {
                let motors = |j: usize| count(j) - degree[j].servos;
                motors(i).max(reaction.map_or(0, motors))
            };
            if !angular && isolated && reference.is_some() && reaction.is_none() && !mixed {
                degree[i].follower = std::num::NonZeroUsize::new(group.rows.len() + 1);
                followers = true;
            }
            group.rows.push(Row {
                body: i,
                mover: k,
                reference,
                reaction,
                basis: IDENTITY_ROT,
                impulse: [0.; 3],
                relaxation: 1. / (if follows { block_size.max(2) } else { block_size }) as f64,
            });
        }
        if followers {
            // Each one-way motor reads at most one other assembly. Walk
            // each path once, then seed in reverse so references go first.
            // Cycles lack a lead body; leave them to the symmetric passes.
            let mut path = Vec::new();
            for start in 0..degree.len() {
                let mut i = start;
                while let Some(slot) = degree[i].follower.take() {
                    let row = &linear.rows[slot.get() - 1];
                    path.push(i);
                    i = row.reference.expect("one-way reference");
                }
                if path.is_empty() { continue; }
                if path.contains(&i) {
                    path.clear();
                    continue;
                }
                // A single servo is already applied in the uncoupled
                // pass. Multiple servos share a block: solve that block
                // before the first follower reads its lead velocity.
                let lead = &mut degree[i];
                if lead.servos > 1 && lead.servos == lead.count[0] && lead.count[1] == 0 {
                    let first = linear.rows.partition_point(|r| r.body < i);
                    linear.isolated.push(first..first + lead.servos);
                    lead.servos = 0; // Other branches share this solution.
                }
                for body in path.drain(..).rev() {
                    let first = linear.rows.partition_point(|r| r.body < body);
                    linear.isolated.push(first..first + degree[body].count[0]);
                }
            }
        }
        for group in [&mut linear, &mut spins] {
            if !group.rows.is_empty() {
                group.changes.resize(bodies.len(), [0.; 3]);
            }
        }
        spins.targets.reserve(spins.rows.len());
        (linear, spins)
    }

    fn prepare_angular(&mut self, bodies: &mut [SimulatedAssembly], h: f64) {
        if self.rows.is_empty() {
            return;
        }
        // A substep rotates neither endpoint during velocity iterations.
        // Cache the effective inertia columns instead of repeatedly solving
        // the two-body tensor for each proposed change of angular speed.
        self.targets.clear();
        for row in &mut self.rows {
            let b = &bodies[row.body];
            let command = match &b.movers[row.mover] {
                m @ (MoverSpec::BodyGyro { .. } | MoverSpec::BodyAngularVelocity { .. }) => {
                    self.targets.push(AngularCommand::Legacy(b.legacy_motor(m, h)));
                    let [x, y, z] = inverse_inertia(b);
                    row.basis = axes(x, y, z);
                    row.impulse = [0.; 3];
                    continue;
                }
                MoverSpec::AngularVelocity(d) => {
                    let Limit::Magnitude(cap) = d.limit else {
                        unreachable!()
                    };
                    let speed = mul_mat_vec(&d.frame.basis(&b.rot), d.target);
                    (orientation::Target::All(speed), cap * h)
                }
                MoverSpec::AlignOrientation(d) => d
                    .target(b, h)
                    .unwrap_or((orientation::Target::All([0.; 3]), 0.)),
                _ => unreachable!(),
            };
            self.targets.push(AngularCommand::Modern(command.0, command.1));
            let columns = command.0.response(b, row.reaction.map(|j| &bodies[j]));
            row.basis = axes(columns[0], columns[1], columns[2]);
            row.impulse = [0.; 3];
        }
        for range in &self.isolated {
            let rows = &mut self.rows[range.clone()];
            let commands = &mut self.targets[range.clone()];
            let Some((index, speed, cap)) = commands.iter().enumerate().find_map(|(k, c)| {
                match c {
                    AngularCommand::Modern(orientation::Target::All(speed), cap) if *cap > 0. =>
                        Some((k, *speed, *cap)),
                    _ => None,
                }
            }) else { continue };
            let body = &mut bodies[rows[index].body];
            if body.inertia.is_none() {
                continue;
            }
            let frame = body.movers[rows[index].mover].frame().unwrap();
            let speed = add3(speed, frame.support_velocity());
            let mut required = body.momentum(sub3(speed, body.ang_vel));
            for command in commands.iter() {
                if let AngularCommand::Legacy(motor) = command {
                    required = sub3(required, motor.at_speed(speed));
                }
            }
            if len3(required) <= cap {
                rows[index].impulse = required;
                body.ang_vel = speed;
                for command in commands {
                    *command = AngularCommand::Resolved;
                }
            }
        }
    }

    fn angular_pass(&mut self, bodies: &mut [SimulatedAssembly]) -> f64 {
        let mut largest = 0.0_f64;
        for (row, command) in self.rows.iter_mut().zip(&self.targets) {
            let (target, cap) = match command {
                AngularCommand::Resolved => continue,
                AngularCommand::Modern(target, cap) => (*target, *cap),
                AngularCommand::Legacy(motor) => {
                    let inverse = std::array::from_fn(|i| std::array::from_fn(|j| row.basis[3*i+j]));
                    let next = motor.project(&bodies[row.body], row.impulse, row.relaxation, inverse);
                    let change = sub3(next, row.impulse);
                    row.impulse = next;
                    largest = largest.max(dot3(change, change));
                    self.changes[row.body] = add3(self.changes[row.body], change);
                    continue;
                }
            };
            if cap == 0. {
                continue;
            }
            let i = row.body;
            let b = &bodies[i];
            let reference = row.reference.map_or_else(
                || b.movers[row.mover].frame().unwrap().support_velocity(),
                |j| bodies[j].ang_vel,
            );
            let error = target.correction(sub3(b.ang_vel, reference));
            let correction = mul_mat_vec(&row.basis, error);
            let proposed = add3(row.impulse, scale3(correction, row.relaxation));
            let next = align::cap(proposed, cap);
            let change = sub3(next, row.impulse);
            row.impulse = next;
            if cap.is_finite() {
                largest = largest.max(dot3(change, change));
            }
            self.changes[i] = add3(self.changes[i], change);
            if let Some(j) = row.reaction {
                self.changes[j] = sub3(self.changes[j], change);
            }
        }
        for row in &self.rows {
            for i in [Some(row.body), row.reaction].into_iter().flatten() {
                let impulse = std::mem::take(&mut self.changes[i]);
                if impulse == [0.; 3] {
                    continue;
                }
                let dw = bodies[i].spin(impulse);
                largest = largest.max(dot3(dw, dw));
                bodies[i].ang_vel = add3(bodies[i].ang_vel, dw);
            }
        }
        largest
    }

    fn report_angular(&self, bodies: &[SimulatedAssembly], h: f64, readings: &mut loads::Readings) {
        for row in &self.rows {
            let Some(frame) = bodies[row.body].movers[row.mover].frame() else {
                continue;
            };
            readings[frame.slot].1.record(
                [0.; 3],
                scale3(row.impulse, 1. / h),
                row.reaction.is_some(),
            );
        }
    }

    // Find the constrained minimum in motor coordinates. With only three
    // axes there are at most 26 non-interior faces, edges and corners.
    // Check the likely active set first, then the remaining possibilities
    // if coupling releases a bound or pushes another axis to its cap.
    fn axis_load(matrix: [[f64; 3]; 3], rhs: [f64; 3], free: [f64; 3], caps: [f64; 3]) -> Option<[f64; 3]> {
        if (0..3).all(|i| free[i].abs() <= caps[i]) { return Some(free); }
        let guess = (0..3).fold(0, |mask, i| {
            let side = if free[i] > caps[i] { 1 } else if free[i] < -caps[i] { 2 } else { 0 };
            mask + side * [1, 3, 9][i]
        });
        for mask in std::iter::once(guess).chain((1..27).filter(|&m| m != guess)) {
            let sides = [mask % 3, mask / 3 % 3, mask / 9];
            if (0..3).any(|i| sides[i] != 0 && !caps[i].is_finite()) { continue; }
            let mut reduced = matrix;
            let mut target = rhs;
            for i in 0..3 {
                if sides[i] == 0 { continue; }
                let fixed = if sides[i] == 1 { caps[i] } else { -caps[i] };
                for j in 0..3 {
                    if sides[j] == 0 { target[j] -= matrix[j][i] * fixed; }
                    reduced[j][i] = 0.;
                }
                reduced[i] = [0.; 3];
                reduced[i][i] = 1.;
                target[i] = fixed;
            }
            let mut load = geometry::assembly_inertia::solve(reduced, target).ok()?;
            for i in 0..3 {
                if sides[i] != 0 { load[i] = target[i]; }
            }
            // A clamped axis may miss speed only in the direction in
            // which the motor has no further impulse available.
            if (0..3).all(|i| match sides[i] {
                0 => load[i].abs() <= caps[i],
                1 => dot3(matrix[i], load) <= rhs[i],
                _ => dot3(matrix[i], load) >= rhs[i],
            }) { return Some(load); }
        }
        None
    }

    // With a spherical impulse limit the remaining velocity error must
    // be parallel to the motor impulse. Solve (response + lambda I) p
    // = error, choosing lambda so |p| hits the cap. Merely rescaling the
    // unrestricted impulse changes its direction under unequal damping.
    fn motor_load(response: [[f64; 3]; 3], error: [f64; 3], limit: Limit, h: f64) -> Option<[f64; 3]> {
        let solve = |lambda: f64, rhs| {
            let mut matrix = response;
            for (i, row) in matrix.iter_mut().enumerate() {
                row[i] += lambda;
            }
            geometry::assembly_inertia::solve(matrix, rhs).ok()
        };
        let mut load = solve(0., error)?;
        let max = match limit {
            Limit::Axes(caps) => return Self::axis_load(response, error, load, scale3(caps, h)),
            Limit::Magnitude(max) => max,
        };
        let cap = max * h;
        let mut size = len3(load);
        if size <= cap { return Some(load); }
        if cap <= 0. { return Some([0.; 3]); }
        if len3(cross3(load, error)) <= size * len3(error) * 1e-13 {
            return Some(scale3(load, cap / size));
        }
        // Positive definite response bounds the norm by |error| / lambda.
        let mut lo = 0.;
        let mut hi = len3(error) / cap;
        let mut lambda = 0.;
        for _ in 0..44 {
            // Newton on 1/|p| reaches the solution in one iteration for
            // equal axis response and usually a few for unequal damping.
            let derivative = solve(lambda, load)?;
            let next = lambda + (size / cap - 1.) * size * size / dot3(load, derivative);
            lambda = if next > lo && next < hi { next } else { (lo + hi) * 0.5 };
            load = solve(lambda, error)?;
            size = len3(load);
            if (size - cap).abs() <= cap * 1e-12 { return Some(load); }
            if size > cap { lo = lambda; } else { hi = lambda; }
        }
        solve(hi, error)
    }

    // Linearize the servo impulses at a proposed speed. Saturated axes
    // contribute a constant impulse but no additional effective mass.
    fn servo_response(body: &SimulatedAssembly, rows: &[Row], speed: [f64;3], h: f64)
        -> ([f64;3], [f64;3])
    {
        let mut mass = [body.mass; 3];
        let mut rhs = scale3(body.lin_vel, body.mass);
        for row in rows {
            if let MoverSpec::BodyPosition(s) = &body.movers[row.mover] {
                let impulse = s.at_speed(body, speed, h);
                let damping = h * (s.d + s.p * h);
                for i in 0..3 {
                    let slope = if impulse[i].abs() < s.limits[i] * h { damping } else { 0. };
                    mass[i] += slope;
                    rhs[i] += impulse[i] + slope * speed[i];
                }
            }
        }
        (std::array::from_fn(|i| rhs[i] / mass[i]), mass.map(|m| 1. / m))
    }

    fn balanced_speed(
        body: &SimulatedAssembly,
        rows: &[Row],
        other: Option<(&SimulatedAssembly, &[Row])>,
        mut reference: [f64; 3],
        drive: &Drive,
        basis: &[f64; 9],
        h: f64,
    ) -> ([f64; 3], [f64; 3]) {
        let local = transpose_mat(basis);
        let mut speed = body.lin_vel;
        for _ in 0..8 {
            let (free, inv) = Self::servo_response(body, rows, speed, h);
            let (base, inv2) = other.map_or((reference, [0.;3]), |(b,r)|
                Self::servo_response(b, r, reference, h));
            let current = mul_mat_vec(&local, sub3(free, base));
            let mut error = sub3(drive.target, current);
            let mut response = [[0.; 3]; 3];
            for i in 0..3 {
                if i >= drive.dimensions {
                    response[i][i] = 1.;
                    error[i] = 0.;
                    continue;
                }
                for j in 0..drive.dimensions {
                    for k in 0..3 {
                        response[i][j] += basis[3 * k + i] * basis[3 * k + j] * (inv[k] + inv2[k]);
                    }
                }
            }
            let Some(load) = Self::motor_load(response, error, drive.limit, h) else {
                break;
            };
            let world = mul_mat_vec(basis, load);
            let next = std::array::from_fn(|i| free[i] + world[i] * inv[i]);
            let next_ref = std::array::from_fn(|i| base[i] - world[i] * inv2[i]);
            let change_ref = sub3(next_ref, reference);
            reference = next_ref;
            let change = sub3(next, speed);
            speed = next;
            if dot3(change, change) + dot3(change_ref, change_ref) < 1e-22 {
                break;
            }
        }
        (speed, reference)
    }

    // Start stiff position servos at the commanded speed. Starting from
    // zero impulse can spend the entire iteration budget rebuilding two
    // large opposing loads even when the net acceleration is tiny.
    fn seed_linear(&mut self, bodies: &mut [SimulatedAssembly], h: f64) {
        for range in &self.isolated {
            let rows = &self.rows[range.clone()];
            let i = rows[0].body;
            let body = &bodies[i];
            let Some((index, drive)) =
                rows.iter()
                    .enumerate()
                    .find_map(|(i, row)| match &body.movers[row.mover] {
                        MoverSpec::LinearVelocity(d) => Some((i, d)),
                        _ => None,
                    })
            else {
                let dv = Self::servo_block(&mut self.rows[range.clone()], body, h);
                bodies[i].lin_vel = add3(body.lin_vel, dv);
                continue;
            };
            let basis = rows[index].basis;
            let reference = rows[index].reference.map_or_else(
                || drive.frame.support_velocity(), |j| bodies[j].lin_vel);
            let pair = rows[index].reaction.map(|j| {
                let start = self.rows.partition_point(|r| r.body < j);
                let end = self.rows.partition_point(|r| r.body <= j);
                (j, start..end)
            });
            let (target, other_target) = if pair.is_some() || drive.dimensions < 3
                || !matches!(drive.limit, Limit::Magnitude(f) if f.is_infinite()) {
                let other = pair.as_ref().map(|(j,r)| (&bodies[*j], &self.rows[r.clone()]));
                Self::balanced_speed(body, rows, other, reference, drive, &basis, h)
            } else {
                (add3(mul_mat_vec(&basis, drive.target), reference), [0.; 3])
            };
            let rows = &mut self.rows[range.clone()];
            let mut required = scale3(sub3(target, body.lin_vel), body.mass);
            for row in rows.iter_mut() {
                if let MoverSpec::BodyPosition(s) = &body.movers[row.mover] {
                    row.impulse = s.at_speed(body, target, h);
                    required = sub3(required, row.impulse);
                }
            }
            let mut local = mul_mat_vec(&transpose_mat(&basis), required);
            local[drive.dimensions..].fill(0.);
            let limited = mul_mat_vec(
                &basis,
                match drive.limit {
                    Limit::Magnitude(max) => align::cap(local, max * h),
                    Limit::Axes(limits) => {
                        std::array::from_fn(|i| local[i].clamp(-limits[i] * h, limits[i] * h))
                    }
                },
            );
            // Retain the balanced load on unconstrained axes. Only the
            // missing impulse changes the velocity from its target.
            bodies[i].lin_vel = add3(target, scale3(sub3(limited, required), 1. / body.mass));
            rows[index].impulse = limited;
            if let Some((j, range)) = pair {
                let other = &mut bodies[j];
                let mut net = scale3(limited, -1.);
                for row in &mut self.rows[range] {
                    if let MoverSpec::BodyPosition(s) = &other.movers[row.mover] {
                        row.impulse = s.at_speed(other, other_target, h);
                        net = add3(net, row.impulse);
                    }
                }
                other.lin_vel = add3(other.lin_vel, scale3(net, 1. / other.mass));
            }
        }
    }

    // Solve all position servos on one body against the same final
    // velocity. Independent projections converge arbitrarily slowly when
    // opposing dampers are much stiffer than mass / h.
    fn servo_block(rows: &mut [Row], body: &SimulatedAssembly, h: f64) -> [f64; 3] {
        // Servo rows have no orientation basis. Reuse that scratch for
        // impulse at current speed, slope and per-axis cap.
        for row in rows.iter_mut() {
            let MoverSpec::BodyPosition(s) = &body.movers[row.mover] else { continue };
            row.basis[..3].copy_from_slice(&scale3(s.request(body, body.lin_vel, h), h));
            row.basis[3] = (s.d + s.p * h) * h;
            row.basis[4..7].copy_from_slice(&s.limits.map(|x| x.max(0.) * h));
        }
        std::array::from_fn(|axis| {
            let mut lo = f64::NEG_INFINITY;
            let mut hi = f64::INFINITY;
            let mut dv = 0.;
            // Momentum residual is continuous, piecewise linear and
            // strictly decreasing. Newton is exact within an active set;
            // bisect when crossing caps would cycle between two sets.
            for _ in 0..56 {
                let mut residual = -body.mass * dv;
                let mut slope = body.mass;
                for row in rows.iter() {
                    if !matches!(body.movers[row.mover], MoverSpec::BodyPosition(_)) { continue; }
                    let cap = row.basis[4 + axis];
                    let request = row.basis[axis] - row.basis[3] * dv;
                    residual += request.clamp(-cap, cap) - row.impulse[axis];
                    if request.abs() < cap { slope += row.basis[3]; }
                }
                if residual.abs() <= 1e-12 * body.mass { break; }
                if residual > 0. { lo = dv; } else { hi = dv; }
                let next = dv + residual / slope;
                if next == dv { break; }
                dv = if next > lo && next < hi { next } else { (lo + hi) * 0.5 };
            }
            for row in rows.iter_mut() {
                if !matches!(body.movers[row.mover], MoverSpec::BodyPosition(_)) { continue; }
                let cap = row.basis[4 + axis];
                row.impulse[axis] = (row.basis[axis] - row.basis[3] * dv).clamp(-cap, cap);
            }
            dv
        })
    }

    fn apply(
        &mut self,
        spins: &mut Self,
        bodies: &mut [SimulatedAssembly],
        h: f64,
        readings: &mut loads::Readings,
    ) {
        if self.rows.is_empty() && spins.rows.is_empty() {
            return;
        }
        spins.prepare_angular(bodies, h);
        let mut has_servos = false;
        for row in &mut self.rows {
            let b = &bodies[row.body];
            has_servos |= matches!(b.movers[row.mover], MoverSpec::BodyPosition(_));
            if let MoverSpec::LinearVelocity(d) = &b.movers[row.mover] {
                row.basis = d.frame.basis(&b.rot);
                // Every projection round-trips the accumulated impulse
                // through the transpose. Remove f32 attachment scale drift
                // once so repeated passes don't leak high motor loads.
                if row.basis != IDENTITY_ROT {
                    row.basis = orthonormalize(row.basis);
                }
            } else {
                row.basis = [0.; 9];
            }
            row.impulse = [0.; 3];
        }
        self.seed_linear(bodies, h);
        // Jacobi updates use the same velocity snapshot for every drive.
        // Project the accumulated impulse, not the increment. A capped
        // drive can saturate while another takes the remaining load.
        for pass in 0..96 {
            let mut largest = 0.0_f64;
            // Resolve compliant springs first, so a stiff velocity drive
            // can respond to their new force within the same iteration.
            if has_servos {
                for rows in self.rows.chunk_by_mut(|a,b| a.body == b.body) {
                    let b = &mut bodies[rows[0].body];
                    let Some(row) = rows.iter_mut().find(|r| matches!(b.movers[r.mover], MoverSpec::BodyPosition(_))) else { continue };
                    let dv = if row.relaxation == 1. {
                        let MoverSpec::BodyPosition(s) = &b.movers[row.mover] else { unreachable!() };
                        let next = s.project(b, h, row.impulse, 1.);
                        let delta = scale3(sub3(next, row.impulse), 1. / b.mass);
                        row.impulse = next;
                        delta
                    } else {
                        Self::servo_block(rows, b, h)
                    };
                    largest = largest.max(dot3(dv, dv));
                    b.lin_vel = add3(b.lin_vel, dv);
                }
            }
            for row in &mut self.rows {
                let i = row.body;
                let b = &bodies[i];
                let legacy = match &b.movers[row.mover] {
                    MoverSpec::BodyVelocity { velocity, max_force, p } => {
                        let gain = (p * h / b.mass).min(1.);
                        Some(std::array::from_fn(|axis| {
                            let limit = max_force[axis].max(0.) * h;
                            let old = row.impulse[axis];
                            let error = (velocity[axis] - b.lin_vel[axis]) * b.mass;
                            let delta = gain * error - (1. - gain) * old;
                            (old + row.relaxation * delta).clamp(-limit, limit)
                        }))
                    }
                    MoverSpec::BodyPosition(_) => continue,
                    _ => None,
                };
                if let Some(next) = legacy {
                    let change = sub3(next, row.impulse);
                    row.impulse = next;
                    self.changes[i] = add3(self.changes[i], change);
                    largest = largest.max(dot3(change, change) / (b.mass * b.mass));
                    continue;
                }
                if let MoverSpec::AlignPosition(d) = &b.movers[row.mover] {
                    let sample = &mut readings[d.frame.slot].1;
                    if let Some(mut push) = d.project(
                        bodies,
                        i,
                        h,
                        row.impulse,
                        row.relaxation,
                        Some(&mut row.basis),
                    ) {
                        // Report the total load, but apply only this iteration's
                        // change, after every drive has sampled the same motion.
                        push.measure(bodies, i, h, sample, d.fixed_arm);
                        push.update(&mut row.impulse);
                        let inverse =
                            1. / b.mass + row.reaction.map_or(0., |j| 1. / bodies[j].mass);
                        largest = largest.max(push.magnitude_squared() * inverse * inverse);
                        self.pushes.push(push);
                    } else {
                        sample.record([0.; 3], [0.; 3], false);
                    }
                    continue;
                }
                let MoverSpec::LinearVelocity(d) = &b.movers[row.mover] else {
                    unreachable!()
                };
                let reference = row
                    .reference
                    .map_or_else(|| d.frame.support_velocity(), |j| bodies[j].lin_vel);
                let inverse = 1. / b.mass + row.reaction.map_or(0., |j| 1. / bodies[j].mass);
                let previous =
                    mul_mat_vec(&transpose_mat(&row.basis), scale3(row.impulse, inverse));
                let (delta, horizontal) = d.project(
                    &row.basis,
                    sub3(b.lin_vel, reference),
                    h * inverse,
                    previous,
                    row.relaxation,
                );
                let next = scale3(delta, 1. / inverse);
                let change = sub3(next, row.impulse);
                row.impulse = next;
                // Opposing drives may still be building equal and opposite
                // loads even when the net acceleration is already zero.
                if !matches!(d.limit, Limit::Magnitude(cap) if cap.is_infinite()) {
                    largest = largest.max(dot3(change, change) * inverse * inverse);
                }
                self.changes[i] = add3(self.changes[i], change);
                if pass == 0 {
                    bodies[i].horizontal_drive |= horizontal;
                }
                if let Some(j) = row.reaction {
                    self.changes[j] = sub3(self.changes[j], change);
                    if pass == 0 {
                        bodies[j].horizontal_drive |= horizontal;
                    }
                }
            }
            for push in self.pushes.drain(..) {
                push.apply(bodies);
            }
            for row in &self.rows {
                for i in [Some(row.body), row.reaction].into_iter().flatten() {
                    let momentum = std::mem::take(&mut self.changes[i]);
                    let dv = scale3(momentum, 1. / bodies[i].mass);
                    largest = largest.max(dot3(dv, dv));
                    bodies[i].lin_vel = add3(bodies[i].lin_vel, dv);
                }
            }
            // Feed the torque from attachment forces to angular drives now.
            // Their response changes attachment velocity on the next pass.
            largest = largest.max(spins.angular_pass(bodies));
            if largest < 1e-22 {
                break;
            }
        }
        spins.report_angular(bodies, h, readings);
        for row in &self.rows {
            if let MoverSpec::BodyPosition(s) = &bodies[row.body].movers[row.mover] {
                s.force.set(scale3(row.impulse, 1. / h));
                continue;
            }
            let MoverSpec::LinearVelocity(d) = &bodies[row.body].movers[row.mover] else {
                continue;
            };
            readings[d.frame.slot].1.record(
                scale3(row.impulse, 1. / h),
                [0.; 3],
                row.reaction.is_some(),
            );
        }
    }
}

pub(super) fn solve(
    bodies: &mut [SimulatedAssembly],
    h: f64,
    readings: &mut loads::Readings,
    coupled: &mut Coupled,
    spins: &mut Coupled,
) {
    let mut pending = coupled.rows.iter().peekable();
    let mut angular_pending = spins.rows.iter().peekable();
    for i in 0..bodies.len() {
        for k in 0..bodies[i].movers.len() {
            let body = &bodies[i];
            let (d, angular) = match &body.movers[k] {
                MoverSpec::Rocket(_) => continue,
                MoverSpec::BodyVelocity { .. } | MoverSpec::BodyPosition(_)
                | MoverSpec::AlignPosition(_) | MoverSpec::LinearVelocity(_)
                    if pending.next_if(|row| (row.body, row.mover) == (i, k)).is_some() =>
                {
                    continue;
                }
                MoverSpec::BodyVelocity { velocity, max_force, p } => {
                    bodies[i].lin_vel = legacy_linear(body, *velocity, *max_force, *p, h);
                    continue;
                }
                MoverSpec::BodyPosition(s) => {
                    bodies[i].lin_vel = s.solve(body, h);
                    continue;
                }
                MoverSpec::AlignOrientation(_) | MoverSpec::AngularVelocity(_)
                | MoverSpec::BodyGyro { .. } | MoverSpec::BodyAngularVelocity { .. }
                    if angular_pending.next_if(|row| (row.body, row.mover) == (i, k)).is_some() =>
                {
                    continue;
                }
                m @ (MoverSpec::BodyGyro { .. } | MoverSpec::BodyAngularVelocity { .. }) => {
                    bodies[i].ang_vel = legacy_spin(body, m, h);
                    continue;
                }
                MoverSpec::AlignOrientation(d) => {
                    let sample = &mut readings[d.frame.slot].1;
                    sample.record([0.; 3], [0.; 3], false);
                    if let Some((other, impulse)) = d.impulse(bodies, i, h) {
                        physics_angular::apply_impulse(bodies, i, other, impulse);
                        sample.record([0.; 3], scale3(impulse, 1./h), other.is_some());
                    }
                    continue;
                }
                MoverSpec::AlignPosition(d) => {
                    let sample = &mut readings[d.frame.slot].1;
                    sample.record([0.; 3], [0.; 3], false);
                    if let Some(push) = d.impulse(bodies, i, h) {
                        push.measure(bodies, i, h, sample, d.fixed_arm);
                        push.apply(bodies);
                    }
                    continue;
                }
                MoverSpec::LinearVelocity(d) => (d, false),
                MoverSpec::AngularVelocity(d) => (d, true),
                _ => continue,
            };
            let sample = &mut readings[d.frame.slot].1;
            sample.record([0.; 3], [0.; 3], false);
            let Some((reference, other)) = d.endpoints(bodies, i, angular) else { continue };
            let basis = d.frame.basis(&body.rot);
            if angular {
                let Limit::Magnitude(max) = d.limit else {
                    continue;
                };
                let target = add3(mul_mat_vec(&basis, d.target), reference);
                let impulse = physics_angular::drive(bodies, i, other, target, max * h);
                sample.record([0.; 3], scale3(impulse, 1./h), other.is_some());
                continue;
            }
            let inv0 = 1. / body.mass;
            let inv1 = other.map_or(0., |j| 1. / bodies[j].mass);
            let sum = inv0 + inv1;
            let (mut delta, horizontal) = d.correction(&basis, sub3(body.lin_vel, reference), h * sum);
            if let Some(walk) = body.walk.as_ref().filter(|_| other.is_none() && h > 0. && d.dimensions > 1) {
                if let Some(((target, axes), Some(limit @ crate::humanoid_motion::MoverLimit::Magnitude(_)))) = d.walker_drive(&body.rot, body.mass) {
                    let mut initial = walk.motion.velocity;
                    let mut accel = scale3(sub3(body.lin_vel, initial), 1. / h);
                    // A bound reference can have changed velocity since the
                    // scene snapshot. Use the same sample as the rigid solve.
                    let live = add3(target, sub3(reference, d.frame.support_velocity()));
                    let driven = axes.apply(initial, live);
                    let free = axes.apply(accel, [0.; 3]);
                    limit.drive(&mut initial, &mut accel, driven, free, h);
                    delta = sub3(add3(initial, scale3(accel, h)), body.lin_vel);
                }
            }
            sample.record(scale3(delta, 1./(sum*h)), [0.; 3], other.is_some());
            bodies[i].lin_vel = add3(body.lin_vel, scale3(delta, inv0 / sum));
            bodies[i].horizontal_drive |= horizontal;
            if let Some(j) = other {
                bodies[j].lin_vel = sub3(bodies[j].lin_vel, scale3(delta, inv1 / sum));
                bodies[j].horizontal_drive |= horizontal;
            }
        }
    }
    coupled.apply(spins, bodies, h, readings);
}
