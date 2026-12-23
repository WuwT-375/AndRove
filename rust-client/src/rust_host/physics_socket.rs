//! Ball and universal joints share a pivot and optional primary-axis cone.
use super::*;

use crate::owned_part_dynamics::JointInertia;
use crate::owned_part_poses::PartFrame;
pub(super) struct End<'a> {
    body: Option<&'a mut PartFrame>,
    inv_mass: f64,
    inverse: JointInertia<'a>,
    offset: [f64;3],
    axes: [f64;9],
    linear: [f64;3],
    spin: [f64;3],
}

impl<'a> End<'a> {
    pub(super) fn moving(body:&'a mut PartFrame,m:f64,inverse:JointInertia<'a>,offset:[f64;3],axes:[f64;9]) -> Self {
        Self { linear:body.linear,spin:body.angular,body:Some(body),inv_mass:m.recip(),inverse,offset,axes }
    }

    pub(super) fn fixed(point:[f64;3],axes:[f64;9],linear:[f64;3],spin:[f64;3]) -> Self {
        Self {body:None,inv_mass:0.,inverse:JointInertia {diagonal:[0.;3],wedge:None},offset:point,axes,linear,spin}
    }

    fn frame(&self) -> [f64;9] {
        self.body.as_ref().map_or(self.axes,|b|mul_mat(&b.rotation,&self.axes))
    }

    fn response(&self,t:[f64;3]) -> [f64;3] {
        let Some(b) = &self.body else { return [0.;3] };
        self.inverse.response(&b.rotation,t)
    }

    fn turn(&mut self,n:[f64;3],angle:f64) {
        if angle.abs()<1e-12 { return; }
        if let Some(b) = &mut self.body {
            let center = self.inverse.center(b);
            b.rotation = orthonormalize(mul_mat(&axis_angle_matrix(n,angle),&b.rotation));
            if let Some(w) = self.inverse.wedge {
                b.position = sub3(center,mul_mat_vec(&b.rotation,w.0));
            }
        }
    }

    fn arm(&self) -> [f64;3] {
        let arm = self.inverse.wedge.map_or(self.offset,|w|sub3(self.offset,w.0));
        self.body.as_ref().map_or([0.;3],|b|mul_mat_vec(&b.rotation,arm))
    }

    fn point(&self) -> [f64;3] {
        self.body.as_ref().map_or(self.offset,|b|add3(b.position,mul_mat_vec(&b.rotation,self.offset)))
    }

    fn finish(self,shift:[f64;3]) {
        if let Some(b) = self.body {
            b.position = add3(b.position,scale3(shift,self.inv_mass));
            b.linear = self.linear;
            b.angular = self.spin;
        }
    }
}

#[test]
fn received_inclined_rail_stop_and_coupled_impacts() {
    for d in [-1_f64,1.] {
        for (vx,wy,angle_sign,slide,spin) in [
            (0.,0.,1.,0.,1.25),
            (11.,-2.,1.,-3.5,1.),
            (3.,2.,-1.,-3.5,-2.5),
        ] {
            let end = -10.*d;
            let angle = 45.*d*angle_sign;
            let settings = serde_json::json!({
                "InclinationAngle":90.,"LimitsEnabled":true,"AngularLimitsEnabled":true,
                "LowerLimit":end.min(0.),"UpperLimit":end.max(0.),
                "LowerAngle":angle.min(0.),"UpperAngle":angle.max(0.),
                "Restitution":0.5,"AngularRestitution":0.5,
                "AngularVelocity":10.*d,"MotorMaxTorque":11200.
            });
            let rail = Rail::received(0,Some(i64::from(vx==0.)),|key|settings.get(key).cloned());
            let mut part = PartFrame {id:1,position:[0.,0.,-2.],rotation:IDENTITY_ROT,
                linear:[vx*d,0.,0.],angular:[0.,wy*d,0.]};
            let a = End::fixed([0.;3],IDENTITY_ROT,[0.;3],[0.;3]);
            let b = End::moving(&mut part,8.,JointInertia {diagonal:[3./16.;3],wedge:None},
                [0.,0.,2.],[0.,-1.,0.,1.,0.,0.,0.,0.,1.]);
            rail.solve(a,b,1./240.,true);
            let speed = part.linear[0]+2.*part.angular[1];
            assert!((speed-slide*d).abs()<1e-8,"vx={vx} {part:?}");
            assert!((part.angular[1]-spin*d).abs()<1e-8,"vx={vx} {part:?}");
        }
    }
}

impl Rail {
    pub(super) fn solve(&self,mut a:End,mut b:End,h:f64,before:bool) {
        let ConstraintKind::Prismatic {ref spin,limits_enabled,lower_limit,upper_limit,restitution,..} = self.0
            else { return };
        let inclined = |frame| spin.as_ref().map_or(frame,|s|mul_mat(&frame,&s.incline));
        let ra = inclined(a.frame());
        let rb = b.frame();
        let correction = if spin.is_some() { Some(swing(&ra,&rb)) } else { slider::rotation_error(&ra,&rb) };
        let rotate = |a:&mut End,b:&mut End,n,error:f64| {
            let ia = dot3(n,a.response(n));
            let ib = dot3(n,b.response(n));
            if ia+ib>0. {
                a.turn(n,error*ia/(ia+ib));
                b.turn(n,-error*ib/(ia+ib));
            }
        };
        if let Some((n,error)) = correction { rotate(&mut a,&mut b,n,error); }
        let mut twist_stop = None;
        if let Some(s) = spin {
            if let Some((lo,hi,bounce)) = s.limits {
                let angle = s.angle(&a.frame(),&b.frame());
                if let Some(side) = AngularStop::at(angle,lo,hi) {
                    let n = col0(&b.frame());
                    rotate(&mut a,&mut b,n,angle-angle.clamp(lo,hi));
                    twist_stop = Some((side,bounce));
                }
            }
        }
        let (fa,fb) = (a.frame(),b.frame());
        let rail = col0(&fa);
        let offset = sub3(b.point(),a.point());
        let raw = dot3(offset,rail);
        let (lo,hi) = (lower_limit.min(upper_limit),lower_limit.max(upper_limit));
        let (station,stop) = if limits_enabled {(raw.clamp(lo,hi),slider::Stop::at(raw,lo,hi))}
            else {(raw,slider::Stop::Free)};
        let travel = scale3(rail,station);
        // Evaluate both velocities at the carriage, not the base of the rail.
        let (r,t) = (add3(a.arm(),travel),b.arm());
        let v = sub3(add3(b.linear,cross3(b.spin,t)),add3(a.linear,cross3(a.spin,r)));
        let w = sub3(b.spin,a.spin);
        let sum = a.inv_mass+b.inv_mass;
        let axes = [rail,col1(&fa),cross3(rail,col1(&fa)),col0(&fb),col1(&fb),cross3(col0(&fb),col1(&fb))];
        let speed = dot3(v,rail);
        let rate = dot3(w,axes[3]);
        let mut rhs:[f64;6] = std::array::from_fn(|i|-dot3(axes[i],if i<3 {v} else {w}));
        let mut caps = [f64::INFINITY;6];
        let slide_target = stop.target(speed,restitution).unwrap_or(0.);
        let twist_target = twist_stop.map_or(0.,|(side,bounce)| {
            if side.blocks(rate) && !matches!(side,AngularStop::Locked) { -rate*bounce } else { 0. }
        });
        let slide_side = match stop {
            slider::Stop::Lower => Some(AngularStop::Lower),
            slider::Stop::Upper => Some(AngularStop::Upper),
            slider::Stop::Locked => Some(AngularStop::Locked),
            slider::Stop::Free => None,
        };
        let stops = [(slide_side,slide_target-speed),(twist_stop.map(|t|t.0),twist_target-rate)];
        if let Some(motor) = before.then(||slider::drive_limits(&self.0,station,h)).flatten() {
            rhs[0] = motor.change(speed);
            caps[0] = if stop.permits(speed) {motor.max_impulse} else {0.};
        } else { caps[0] = 0.; }
        if let Some(s) = spin {
            if before && !twist_stop.is_some_and(|(side,_)|side.blocks(rate)) {
                (rhs[3],caps[3]) = s.request(rate,h,&fa,&fb);
            } else { caps[3] = 0.; }
        }
        // Solve the six impulse rows together: even a pure slide motor
        // produces torque if either socket is off-center.
        if !Self::solve_rows(&mut a, &mut b, r, t, axes, |matrix| rail_impulse(matrix,rhs,caps,stops)) {
            return;
        }
        let shift = scale3(sub3(offset,travel),sum.recip());
        a.finish(shift);
        b.finish(scale3(shift,-1.));
    }

    fn solve_rows(a: &mut End, b: &mut End, r: [f64; 3], t: [f64; 3], axes: [[f64; 3]; 6],
        solve: impl FnOnce([[f64; 6]; 6]) -> Option<[f64; 6]>) -> bool {
        let sum = a.inv_mass + b.inv_mass;
        let mut matrix = [[0.;6];6];
        for (j,n) in axes.into_iter().enumerate() {
            let (push,turn) = if j<3 {(n,[0.;3])} else {([0.;3],n)};
            let wa = a.response(add3(turn,cross3(r,push)));
            let wb = b.response(add3(turn,cross3(t,push)));
            let dv = add3(scale3(push,sum),add3(cross3(wa,r),cross3(wb,t)));
            for i in 0..6 {
                matrix[i][j] = dot3(axes[i],if i<3 {dv} else {add3(wa,wb)});
            }
        }
        let Some(j) = solve(matrix) else { return false };
        let combine = |i:usize|add3(scale3(axes[i],j[i]),add3(scale3(axes[i+1],j[i+1]),scale3(axes[i+2],j[i+2])));
        let (push,turn) = (combine(0),combine(3));
        a.linear = sub3(a.linear,scale3(push,a.inv_mass));
        b.linear = add3(b.linear,scale3(push,b.inv_mass));
        a.spin = sub3(a.spin,a.response(add3(turn,cross3(r,push))));
        b.spin = add3(b.spin,b.response(add3(turn,cross3(t,push))));
        true
    }
}

// Solve the pin first so the torque required to stop relative rotation
// includes the orbital momentum of both centers. Cap only the friction
// impulse, then recover the pin reaction for that actual impulse.
fn socket_brake(
    arms: [[f64; 3]; 2], inv_mass: f64, velocity: [f64; 3], spin: [f64; 3],
    cap: f64, response: impl Fn(usize, [f64; 3]) -> [f64; 3],
) -> Option<([f64; 3], [f64; 3])> {
    pinned_impulse(arms, inv_mass, velocity, spin, response, |angular, relative| {
        let torque = geometry::assembly_inertia::solve(angular, relative).ok()?;
        Some(align::cap(torque, cap))
    })
}

fn pinned_impulse(
    arms: [[f64; 3]; 2], inv_mass: f64, velocity: [f64; 3], spin: [f64; 3],
    response: impl Fn(usize, [f64; 3]) -> [f64; 3],
    solve: impl FnOnce([[f64; 3]; 3], [f64; 3]) -> Option<[f64; 3]>,
) -> Option<([f64; 3], [f64; 3])> {
    let unit = [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]];
    let mut m = [[0.; 6]; 6];
    for j in 0..6 {
        let (push, turn) = if j < 3 { (unit[j], [0.; 3]) } else { ([0.; 3], unit[j-3]) };
        let mut dv = scale3(push, inv_mass);
        let mut dw = [0.; 3];
        for (i, arm) in arms.into_iter().enumerate() {
            let w = response(i, add3(turn, cross3(arm, push)));
            dv = add3(dv, cross3(w, arm));
            dw = add3(dw, w);
        }
        for i in 0..3 {
            m[i][j] = dv[i];
            m[i+3][j] = dw[i];
        }
    }
    let mut rhs = [velocity[0], velocity[1], velocity[2], spin[0], spin[1], spin[2]];
    eliminate_locked(&mut m, &mut rhs, &[0, 1, 2])?;
    let angular = std::array::from_fn(|i| std::array::from_fn(|j| m[i+3][j+3]));
    let torque = solve(angular, [rhs[3], rhs[4], rhs[5]])?;
    let push = std::array::from_fn(|i| rhs[i] - dot3([m[i][3], m[i][4], m[i][5]], torque));
    Some((push, torque))
}

fn eliminate_locked(m: &mut [[f64; 6]; 6], rhs: &mut [f64; 6], locked: &[usize]) -> Option<()> {
    for &k in locked {
        let pivot = m[k][k];
        if !(pivot>0.) { return None; }
        for x in &mut m[k] { *x /= pivot; }
        rhs[k] /= pivot;
        for i in 0..6 {
            if i==k { continue; }
            let factor = m[i][k];
            for j in 0..6 { m[i][j] -= factor*m[k][j]; }
            rhs[i] -= factor*rhs[k];
        }
    }
    Some(())
}

// Eliminate the four locked directions first. The remaining 2x2
// slide/twist system can use the existing bounded motor solver.
fn rail_impulse(mut m:[[f64;6];6],mut rhs:[f64;6],caps:[f64;6],
    stops:[(Option<AngularStop>,f64);2]) -> Option<[f64;6]> {
    let requested = [rhs[0],rhs[3]];
    let locked = [1,2,4,5];
    eliminate_locked(&mut m, &mut rhs, &locked)?;
    let response = [[m[0][0],m[0][3],0.],[m[3][0],m[3][3],0.],[0.,0.,1.]];
    let bias = [requested[0]-rhs[0],requested[1]-rhs[3]];
    // Try free motion, each stop alone, then both. A stop can supply
    // impulse beyond the actuator budget, but cannot pull a separating
    // carriage back if the other reaction already cleared its target.
    let [x,y,_] = (0..4).find_map(|mask| {
        let mut target = [rhs[0],rhs[3],0.];
        let mut bounds = [caps[0],caps[3],0.];
        for i in 0..2 {
            if mask & (1<<i) != 0 {
                stops[i].0?;
                target[i] = stops[i].1-bias[i];
                bounds[i] = f64::INFINITY;
            }
        }
        let impulse = align::bounded_impulse(response,target,bounds)?;
        for i in 0..2 {
            let (Some(side),goal) = stops[i] else { continue };
            let error = bias[i]+dot3(response[i],impulse)-goal;
            if error.abs()>1e-10 && side.blocks(error) { return None; }
            if mask & (1<<i) != 0 && !matches!(side,AngularStop::Locked)
                && side.blocks(impulse[i]) && impulse[i].abs()>caps[3*i]+1e-10 { return None; }
        }
        Some(impulse)
    })?;
    rhs[0] = x;
    rhs[3] = y;
    for i in locked { rhs[i] -= m[i][0]*x+m[i][3]*y; }
    rhs.iter().all(|v|v.is_finite()).then_some(rhs)
}

impl Socket {
    pub(crate) fn ik_hinge_limits(ctx: &world::WorldRef, id: &str) -> Option<(f64, f64)> {
        if read_bool(ctx, id, "LimitsEnabled") != Some(true) { return None; }
        let angle = |name, fallback| read_number_allow_inf(ctx, id, name)
            .unwrap_or(fallback).clamp(-180., 180.).to_radians();
        let (lo, hi) = (angle("LowerAngle", -45.), angle("UpperAngle", 45.));
        (lo <= hi).then_some((lo, hi))
    }

    pub(super) fn swing_limits(self) -> Option<(f64, f64, f64)> {
        let max = self.cone?;
        (max > 0. && max < std::f64::consts::PI).then_some((-max, max, self.restitution))
    }

    pub(super) fn planar(self, a: &[f64; 9], b: &[f64; 9], axis: [f64; 3]) -> bool {
        // A universal joint must keep its secondary axes perpendicular
        // throughout the motion, not just at the initial position.
        !self.universal || (dot3(col1(a), col1(b)).abs() < 1e-6
            && (len3(cross3(axis, col1(a))) < 1e-6 || len3(cross3(axis, col1(b))) < 1e-6))
    }

    pub(super) fn torsion_stop(mut a:End,mut b:End,spring:torsion::Spring) {
        let Some(limit) = spring.limit else { return };
        let (ra,rb) = (a.frame(),b.frame());
        let error = torsion::angle(&ra,&rb)-limit;
        let axis = torsion::axis(&ra,&rb,sub3(b.spin,a.spin));
        if limit==0. {
            owned_turn(&mut a, &mut b, axis, error);
            let x = col0(&a.frame());
            let y = cross3(col1(&a.frame()),x);
            owned_lock_swing(&mut a, &mut b, x, y);
        } else if limit<std::f64::consts::PI && error>=-1e-7 {
            Self::owned_stop(&mut a,&mut b,axis,error.max(0.),AngularStop::Upper,spring.restitution);
        }
        a.finish([0.;3]);
        b.finish([0.;3]);
    }

    pub(crate) fn pin_only() -> Self {
        Self {universal:false,cone:None,twist:None,restitution:0.,friction:0.}
    }

    pub(super) fn hinge(drive:&HingeSpin) -> Self {
        Self {universal:false,cone:Some(0.),twist:drive.limits.map(|(lo,hi,_)|(lo,hi)),
            restitution:drive.limits.map_or(0.,|l|l.2),friction:0.}
    }

    // With tilt locked, only axial motion spends the friction budget.
    // Settle passes have zero elapsed time, even for unlimited friction.
    fn brake_twist(self, speed: f64, inverse: f64, h: f64) -> f64 {
        if self.friction <= 0. || h <= 0. { return speed; }
        let loss = self.friction * h * inverse;
        speed - speed.clamp(-loss, loss)
    }

    // An anchored hinge has just one velocity coordinate. Solving the pin
    // and motor separately converges very slowly on long lever arms.
    fn fixed_hinge(self, moving: &mut End, support: &End, sign: f64,
        h: f64, motor: Option<&HingeSpin>) -> bool {
        let arm = moving.arm();
        if arm == [0.; 3] || moving.inv_mass <= 0. { return false; }
        let axis = col0(&support.axes);
        let frame = moving.frame();
        if len3(sub3(col0(&frame), axis)) > 1e-8 { return false; }
        let unit = [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]];
        let matrix = unit.map(|n| moving.response(n));
        let Ok(moment) = geometry::assembly_inertia::solve(matrix, axis) else { return false };
        let tangent = cross3(arm, axis);
        let carried = add3(support.linear, cross3(arm, support.spin));
        let inertia = dot3(axis, moment) + dot3(tangent, tangent) / moving.inv_mass;
        let momentum = dot3(moment, sub3(moving.spin, support.spin))
            + dot3(tangent, sub3(moving.linear, carried)) / moving.inv_mass;
        let mut speed = self.brake_twist(sign * momentum / inertia, inertia.recip(), h);
        let (a, b) = if sign > 0. { (&support.axes, &frame) } else { (&frame, &support.axes) };
        if let Some(drive) = motor {
            let (change, cap) = drive.request(speed, h, a, b);
            speed += change.clamp(-cap / inertia, cap / inertia);
        }
        if let Some((lo, hi)) = self.twist {
            let angle = twist(a, b);
            if let Some(stop) = AngularStop::at(angle, lo, hi) {
                moving.turn(axis, sign * (angle.clamp(lo, hi) - angle));
                if stop.blocks(speed) {
                    speed = if matches!(stop, AngularStop::Locked) { 0. } else { -self.restitution * speed };
                }
            }
        }
        moving.spin = add3(support.spin, scale3(axis, sign * speed));
        moving.linear = add3(support.linear, cross3(moving.arm(), moving.spin));
        true
    }

    // Eliminate the pin and transverse spin before asking the motor for
    // a speed change. This includes momentum carried by both lever arms.
    fn pair_hinge(self, a: &mut End, b: &mut End, h: f64, motor: Option<&HingeSpin>) -> bool {
        let (r, t) = (a.arm(), b.arm());
        if r == [0.; 3] && t == [0.; 3] { return false; }
        let (fa, fb) = (a.frame(), b.frame());
        let x = col0(&fa);
        if len3(sub3(x, col0(&fb))) > 1e-8 { return false; }
        let angle = twist(&fa, &fb);
        let stop = self.twist.and_then(|(lo, hi)| AngularStop::at(angle, lo, hi));
        let error = self.twist.map_or(0., |(lo, hi)| angle - angle.clamp(lo, hi));
        let v = sub3(add3(b.linear, cross3(b.spin, t)), add3(a.linear, cross3(a.spin, r)));
        let w = sub3(b.spin, a.spin);
        let y = col1(&fa);
        let z = cross3(x, y);
        let axes = [x, y, z, x, y, z];
        // Measure the incoming rate before correcting the pose. Turning
        // the arms first would change the apparent speed at the pivot.
        let solved = Rail::solve_rows(a, b, r, t, axes, |mut m| {
            let mut rhs: [f64; 6] = std::array::from_fn(|i| -dot3(axes[i], if i < 3 { v } else { w }));
            let locked = [0, 1, 2, 4, 5];
            eliminate_locked(&mut m, &mut rhs, &locked)?;
            let inverse = m[3][3];
            if inverse <= 0. { return None; }
            let incoming = -rhs[3];
            let rate = self.brake_twist(incoming, inverse, h);
            let (change, cap) = motor.map_or((0., 0.), |drive| drive.request(rate, h, &fa, &fb));
            let mut speed = rate + change.clamp(-cap * inverse, cap * inverse);
            if let Some(target) = stop.and_then(|s| s.twist_target(x, speed, self.restitution)) {
                speed = dot3(target, x);
            }
            let impulse = (speed - incoming) / inverse;
            rhs[3] = impulse;
            for i in locked { rhs[i] -= m[i][3] * impulse; }
            rhs.iter().all(|v| v.is_finite()).then_some(rhs)
        });
        if solved && error.abs() > 1e-12 {
            owned_turn(a, b, x, error);
            // Keep the solved rebound and carry both centers around the
            // corrected pin without changing the pair's linear momentum.
            match_pin_velocity(a, b);
        }
        solved
    }

    fn offset_universal(self, a: &mut End, b: &mut End) -> bool {
        let (r, t) = (a.arm(), b.arm());
        if r == [0.; 3] && t == [0.; 3] { return false; }
        let (fa, fb) = (a.frame(), b.frame());
        let (locked, bend) = universal_bend(&fa, &fb, sub3(b.spin, a.spin));
        owned_turn(a, b, locked, bend);
        let (fa, fb) = (a.frame(), b.frame());
        let va = add3(a.linear, cross3(a.spin, a.arm()));
        let vb = add3(b.linear, cross3(b.spin, b.arm()));
        let mut tilt = None;
        let Some((push, turn)) = pinned_impulse([a.arm(), b.arm()], a.inv_mass + b.inv_mass,
            sub3(vb, va), sub3(b.spin, a.spin),
            |i, n| if i == 0 { a.response(n) } else { b.response(n) },
            |matrix, relative| {
                let response = |n| geometry::assembly_inertia::multiply(matrix, n);
                let weight = dot3(locked, response(locked));
                if weight <= 0. { return None; }
                let mut torque = scale3(locked, dot3(locked, relative) / weight);
                if let Some(max) = self.cone {
                    let free = sub3(relative, response(torque));
                    let (normal, angle) = moving_swing(&fa, &fb, free);
                    if angle > max { tilt = Some((normal, angle - max)); }
                    if max == 0. {
                        return geometry::assembly_inertia::solve(matrix, relative).ok();
                    }
                    if max < std::f64::consts::PI && angle >= max - 1e-7 {
                        if let Some(j) = universal_rebound(&fa, &fb, normal, free, self.restitution, response) {
                            torque = add3(torque, j);
                        }
                    }
                }
                Some(torque)
            }) else { return false };
        a.linear = add3(a.linear, scale3(push, a.inv_mass));
        b.linear = sub3(b.linear, scale3(push, b.inv_mass));
        a.spin = add3(a.spin, a.response(add3(turn, cross3(a.arm(), push))));
        b.spin = sub3(b.spin, b.response(add3(turn, cross3(b.arm(), push))));
        if let Some((normal, error)) = tilt {
            owned_turn(a, b, normal, error);
            if let Some((n, twist)) = universal_twist(&a.frame(), &b.frame()) {
                owned_turn(a, b, n, twist);
            }
            let (n, error) = universal_bend(&a.frame(), &b.frame(), sub3(b.spin, a.spin));
            Self::owned_stop(a, b, n, error, AngularStop::Locked, 0.);
            match_pin_velocity(a, b);
        }
        true
    }

    pub(super) fn solve_owned(self,mut a:End,mut b:End,h:f64,motor:Option<&HingeSpin>) {
        if self.universal && self.offset_universal(&mut a, &mut b) {
            let shift = scale3(sub3(b.point(), a.point()), (a.inv_mass + b.inv_mass).recip());
            a.finish(shift);
            b.finish(scale3(shift, -1.));
            return;
        }
        if self.cone == Some(0.) && !self.universal {
            if a.body.is_some() && b.body.is_some() && self.pair_hinge(&mut a, &mut b, h, motor) {
                let shift = scale3(sub3(b.point(), a.point()), (a.inv_mass + b.inv_mass).recip());
                a.finish(shift);
                b.finish(scale3(shift, -1.));
                return;
            }
            if a.body.is_none() && self.fixed_hinge(&mut b, &a, 1., h, motor) {
                let shift = scale3(sub3(a.point(), b.point()), b.inv_mass.recip());
                b.finish(shift);
                return;
            }
            if b.body.is_none() && self.fixed_hinge(&mut a, &b, -1., h, motor) {
                let shift = scale3(sub3(b.point(), a.point()), a.inv_mass.recip());
                a.finish(shift);
                return;
            }
        }
        let mut applied = 0_f64;
        let mut request = motor.map(|drive| {
            let (ra,rb) = (a.frame(),b.frame());
            let axis = col0(&ra);
            let speed = dot3(sub3(b.spin,a.spin),axis);
            let (delta,cap) = drive.request(speed,h,&ra,&rb);
            (speed+delta,cap)
        });
        let unit = [[1.,0.,0.],[0.,1.,0.],[0.,0.,1.]];
        if self.friction>0. && h>0. {
            let (r, t) = (a.arm(), b.arm());
            let va = add3(a.linear, cross3(a.spin, r));
            let vb = add3(b.linear, cross3(b.spin, t));
            if let Some((push, turn)) = socket_brake([r, t], a.inv_mass + b.inv_mass,
                sub3(vb, va), sub3(b.spin, a.spin), self.friction * h,
                |i, n| if i == 0 { a.response(n) } else { b.response(n) }) {
                a.linear = add3(a.linear, scale3(push, a.inv_mass));
                b.linear = sub3(b.linear, scale3(push, b.inv_mass));
                a.spin = add3(a.spin, a.response(add3(turn, cross3(r, push))));
                b.spin = sub3(b.spin, b.response(add3(turn, cross3(t, push))));
            }
        }
        // Pinning an off-center socket changes angular speed. Iterate the
        // angular and point rows together, spending friction only once.
        let sum = a.inv_mass+b.inv_mass;
        for _ in 0..16 {
            if self.universal {
                let (axis, error) = universal_bend(&a.frame(), &b.frame(), sub3(b.spin, a.spin));
                Self::owned_stop(&mut a,&mut b,axis,error,AngularStop::Locked,0.);
            }
            if let Some(max) = self.cone {
                let (axis,angle) = moving_swing(&a.frame(),&b.frame(),sub3(b.spin,a.spin));
                if max==0. {
                    owned_turn(&mut a, &mut b, axis, angle);
                    let tangent = cross3(col0(&a.frame()),axis);
                    if !self.universal {
                        owned_lock_swing(&mut a, &mut b, axis, tangent);
                        if let Some((target, cap)) = request.filter(|&(_, cap)| cap > 0.) {
                            // Drive only the remaining axial freedom. The transverse
                            // impulse is a hinge reaction, not part of motor torque.
                            let n = col0(&a.frame());
                            let speed = dot3(sub3(b.spin, a.spin), n);
                            let matrix = unit.map(|v| add3(a.response(v), b.response(v)));
                            if let Ok(push) = geometry::assembly_inertia::solve(matrix, n) {
                                let inertia = dot3(n, push);
                                if inertia > 0. {
                                    let next = (applied + (target - speed) * inertia).clamp(-cap, cap);
                                    let j = scale3(push, (next - applied) / inertia);
                                    a.spin = sub3(a.spin, a.response(j));
                                    b.spin = add3(b.spin, b.response(j));
                                    applied = next;
                                }
                            }
                        }
                    }
                } else if max<std::f64::consts::PI && angle>=max-1e-7 {
                    let error = (angle-max).max(0.);
                    if self.universal {
                        let impulse = universal_rebound(&a.frame(), &b.frame(), axis,
                            sub3(b.spin, a.spin), self.restitution,
                            |n| add3(a.response(n), b.response(n)));
                        if let Some(j) = impulse {
                            a.spin = add3(a.spin, a.response(j));
                            b.spin = sub3(b.spin, b.response(j));
                        }
                        owned_turn(&mut a, &mut b, axis, error);
                    } else {
                        Self::pinned_stop(&mut a,&mut b,axis,error,AngularStop::Upper,self.restitution);
                    }
                }
                if self.universal && angle > max {
                    if let Some((n, error)) = universal_twist(&a.frame(), &b.frame()) {
                        owned_turn(&mut a, &mut b, n, error);
                    }
                    let (n, error) = universal_bend(&a.frame(), &b.frame(), sub3(b.spin, a.spin));
                    Self::owned_stop(&mut a, &mut b, n, error, AngularStop::Locked, 0.);
                }
                if self.universal && max == 0. {
                    // No tilt plus perpendicular secondary axes locks all spin.
                    owned_target_spin(&mut a, &mut b, [0.; 3]);
                }
            }
            if let Some((lo,hi)) = self.twist {
                let angle = twist(&a.frame(),&b.frame());
                if let Some(side) = AngularStop::at(angle,lo,hi) {
                    let axis = col0(&b.frame());
                    // A stop owns the rebound for the rest of this step.
                    let rate = dot3(sub3(b.spin,a.spin),axis);
                    if side.blocks(rate) {
                        request = None;
                    }
                    let error = angle - angle.clamp(lo, hi);
                    if self.cone == Some(0.) {
                        owned_turn(&mut a, &mut b, axis, error);
                        if let Some(target) = side.twist_target(axis, rate, self.restitution) {
                            owned_target_spin(&mut a, &mut b, target);
                        }
                    } else {
                        Self::pinned_stop(&mut a,&mut b,axis,error,side,self.restitution);
                    }
                }
            }
            let (ra,rb) = (a.arm(),b.arm());
            let delta = sub3(add3(b.linear,cross3(b.spin,rb)),add3(a.linear,cross3(a.spin,ra)));
            if dot3(delta,delta)<1e-20 && !self.wants_wake(&a.frame(),&b.frame()) { break; }
            let matrix = unit.map(|n|add3(scale3(n,sum),add3(
                cross3(a.response(cross3(ra,n)),ra),cross3(b.response(cross3(rb,n)),rb))));
            let Ok(j) = geometry::assembly_inertia::solve(matrix,delta) else { break };
            a.linear = add3(a.linear,scale3(j,a.inv_mass));
            b.linear = sub3(b.linear,scale3(j,b.inv_mass));
            a.spin = add3(a.spin,a.response(cross3(ra,j)));
            b.spin = sub3(b.spin,b.response(cross3(rb,j)));
        }
        let shift = scale3(sub3(b.point(),a.point()),sum.recip());
        a.finish(shift);
        b.finish(scale3(shift,-1.));
    }

    // A stop on an offset socket must reverse the motion about the pin,
    // not just the body's spin. Eliminate the three pivot velocity rows
    // before measuring impact speed and applying the unilateral impulse.
    fn pinned_stop(a: &mut End, b: &mut End, axis: [f64; 3], error: f64,
        side: AngularStop, bounce: f64) {
        let (r, t) = (a.arm(), b.arm());
        if r == [0.; 3] && t == [0.; 3] {
            return Self::owned_stop(a, b, axis, error, side, bounce);
        }
        let va = add3(a.linear, cross3(a.spin, r));
        let vb = add3(b.linear, cross3(b.spin, t));
        let [x, y, z] = sub3(va, vb);
        let spin = dot3(axis, sub3(a.spin, b.spin));
        let axes = [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.], axis, [0.; 3], [0.; 3]];
        let solved = Rail::solve_rows(a, b, r, t, axes, |mut m| {
            let mut rhs = [x, y, z, spin, 0., 0.];
            eliminate_locked(&mut m, &mut rhs, &[0, 1, 2])?;
            if m[3][3] <= 0. { return None; }
            let rate = -rhs[3];
            let target = side.twist_target(axis, rate, bounce).map_or(rate, |w| dot3(w, axis));
            rhs[3] = (target - rate) / m[3][3];
            for i in 0..3 { rhs[i] -= m[i][3] * rhs[3]; }
            rhs.iter().all(|v| v.is_finite()).then_some(rhs)
        });
        if !solved { return Self::owned_stop(a, b, axis, error, side, bounce); }
        if error.abs() > 1e-12 {
            owned_turn(a, b, axis, error);
            match_pin_velocity(a, b);
        }
    }

    fn owned_stop(a:&mut End,b:&mut End,n:[f64;3],error:f64,side:AngularStop,bounce:f64) {
        let (ia,ib) = (dot3(n,a.response(n)),dot3(n,b.response(n)));
        let sum = ia+ib;
        if sum<=0. { return; }
        let speed = dot3(n,sub3(b.spin,a.spin));
        if side.blocks(speed) {
            let factor = if matches!(side,AngularStop::Locked) {1.} else {1.+bounce};
            let j = scale3(n,speed*factor/sum);
            a.spin = add3(a.spin,a.response(j));
            b.spin = sub3(b.spin,b.response(j));
        }
        a.turn(n,error*ia/sum);
        b.turn(n,-error*ib/sum);
    }
}


#[derive(Clone, Copy)]
pub(super) enum AngularStop {
    Lower,
    Upper,
    Locked,
}

impl AngularStop {
    pub(super) fn at(angle: f64, lo: f64, hi: f64) -> Option<Self> {
        if lo == hi {
            Some(Self::Locked)
        } else if angle <= lo + 1e-10 {
            Some(Self::Lower)
        } else if angle >= hi - 1e-10 {
            Some(Self::Upper)
        } else {
            None
        }
    }

    // With swing locked, a twist stop prescribes the entire relative spin.
    fn twist_target(self, axis: [f64; 3], rate: f64, bounce: f64) -> Option<[f64; 3]> {
        match self {
            Self::Locked => Some([0.; 3]),
            _ if self.blocks(rate) => Some(scale3(axis, -bounce * rate)),
            _ => None,
        }
    }

    pub(super) fn blocks(self, rate: f64) -> bool {
        match self {
            Self::Locked => rate != 0.,
            Self::Lower => rate < 0.,
            Self::Upper => rate > 0.,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Socket {
    universal: bool,
    cone: Option<f64>,
    twist: Option<(f64, f64)>,
    friction: f64,
    restitution: f64,
}

impl Socket {
    pub(crate) fn ik_ball_limits(ctx: &world::WorldRef, id: &str) -> (Option<f64>, Option<(f64, f64)>) {
        let socket = Self::read(ctx, id, "BallSocketConstraint");
        (socket.cone, socket.twist)
    }

    // Kinematic pose projection uses the same swing and signed twist as
    // the dynamic solver, without impulses, friction or restitution.
    pub(crate) fn ik_rotation(ctx: &world::WorldRef, id: &str, hinge: bool,
        a: &[f64; 9], b: &[f64; 9]) -> [f64; 9] {
        let (cone, stops) = if hinge {
            (Some(0.), Self::ik_hinge_limits(ctx, id))
        } else {
            Self::ik_ball_limits(ctx, id)
        };
        let (axis, angle) = swing(a, b);
        let tilt = cone.map_or(angle, |max| angle.min(max));
        let delta = stops.map_or(0., |(lo, hi)| {
            let t = twist(a, b);
            t.clamp(lo, hi) - t
        });
        let aligned = mul_mat(&axis_angle_matrix(axis, tilt - angle), b);
        mul_mat(&axis_angle_matrix(col0(&aligned), delta), &aligned)
    }

    pub(super) fn twist_limits(self) -> Option<(f64, f64, f64)> {
        self.twist.map(|(lo, hi)| (lo, hi, self.restitution))
    }

    // Transport the first frame to the second axis without adding twist.
    // An active cone correction or antipodal axes need the coupled solver.
    pub(super) fn twist_reference(self, a: &[f64; 9], b: &[f64; 9]) -> Option<[f64; 9]> {
        let (axis, angle) = swing(a, b);
        if angle >= std::f64::consts::PI - 1e-7
            || self.cone.is_some_and(|max| angle > max + 1e-7) { return None; }
        Some(mul_mat(&axis_angle_matrix(axis, angle), a))
    }

    pub(super) fn twist_only(self) -> bool {
        !self.universal && self.cone == Some(0.)
    }

    // A zero cone leaves exactly the same degree of freedom as a passive
    // hinge. Carry the center velocity around the pivot during free flight
    // instead of projecting the previous tangent onto the new one each step.
    pub(super) fn fixed_bearing(self, mc: &MechanicalConstraintSpec, bodies: &[SimulatedAssembly])
        -> Option<HingeSpin> {
        if !self.twist_only() { return None; }
        let (i, moving) = match (mc.ep0.body(), mc.ep1.body()) {
            (Some(i), None) => (i, &mc.ep0),
            (None, Some(i)) => (i, &mc.ep1),
            _ => return None,
        };
        if bodies[i].joint_count != 1 { return None; }
        let (position, ..) = eval_endpoint(moving, bodies);
        if position == bodies[i].center() { return None; }
        let mut spin = HingeSpin::passive_hinge();
        spin.limits = self.twist_limits();
        Some(spin)
    }

    pub(super) fn free_bearing(self) -> bool {
        !self.has_stops() && self.friction == 0.
    }

    pub(super) fn has_stops(self) -> bool {
        self.universal || self.cone.is_some() || self.twist.is_some()
    }

    pub(super) fn read(ctx: &world::WorldRef, id: &str, class: &str) -> Self {
        Self::settings(class, |key| read_bool(ctx,id,key)==Some(true),
            |key| read_number_allow_inf(ctx,id,key))
    }

    pub(crate) fn received(class:&str, field:impl Fn(&str)->Option<serde_json::Value>) -> Self {
        Self::settings(class, |key| field(key).and_then(|v|v.as_bool())==Some(true),
            |key| parse_number_json(&field(key)?))
    }

    fn settings(class:&str, enabled:impl Fn(&str)->bool, number:impl Fn(&str)->Option<f64>) -> Self {
        let universal = class == "UniversalConstraint";
        let angle = |name, default| {
            number(name)
                .unwrap_or(default)
                .clamp(-180., 180.)
                .to_radians()
        };
        let cone_key = if universal { "MaxAngle" } else { "UpperAngle" };
        let cone = enabled("LimitsEnabled")
            .then(|| angle(cone_key, 45.).max(0.));
        let twist = if !universal && enabled("TwistLimitsEnabled") {
            let lo = angle("TwistLowerAngle", -45.);
            let hi = angle("TwistUpperAngle", 45.);
            (lo <= hi).then_some((lo, hi))
        } else {
            None
        };
        Self {
            universal,
            cone,
            twist,
            friction: if universal {
                0.
            } else {
                number("MaxFrictionTorque")
                    .unwrap_or(0.)
                    .max(0.)
            },
            restitution: number("Restitution")
                .unwrap_or(0.)
                .clamp(0., 1.),
        }
    }

    pub(super) fn wants_wake(self, r0: &[f64; 9], r1: &[f64; 9]) -> bool {
        (self.universal && dot3(col1(r0), col1(r1)).abs() > JOINT_REST_ANGLE)
            || self.cone.is_some_and(|max| swing(r0, r1).1 > max + JOINT_REST_ANGLE)
            || self.twist.is_some_and(|(lo, hi)| {
                let angle = twist(r0, r1);
                angle < lo - JOINT_REST_ANGLE || angle > hi + JOINT_REST_ANGLE
            })
    }

    pub(super) fn gravity_load(self, a: &[f64; 9], b: &[f64; 9], mut torque: [f64; 3]) -> bool {
        let primary = col0(b);
        let free = |v| {
            if !self.universal { return v; }
            let locked = normalize3(cross3(col1(a), col1(b)));
            sub3(v, scale3(locked, dot3(v, locked)))
        };
        torque = free(torque);
        if let Some((lo, hi)) = self.twist {
            let axial = dot3(torque, primary);
            if AngularStop::at(twist(a, b), lo, hi).is_some_and(|stop| stop.blocks(axial)) {
                torque = sub3(torque, scale3(primary, axial));
            }
        }
        if let Some(max) = self.cone {
            if max == 0. {
                return !self.universal && dot3(torque, primary).abs() > GRAVITY_ARM_EPS;
            }
            let (axis, angle) = moving_swing(a, b, torque);
            if max < std::f64::consts::PI && angle >= max - 1e-7 {
                // A cone reaction cannot restore a universal joint's locked axis.
                let axis = normalize3(free(axis));
                torque = sub3(torque, scale3(axis, dot3(torque, axis).max(0.)));
            }
        }
        len3(torque) > GRAVITY_ARM_EPS
    }

    pub(super) fn spin_load(self, a: &[f64; 9], b: &[f64; 9], relative: [f64; 3]) -> bool {
        if self.universal && dot3(cross3(col1(a), col1(b)), relative).abs() > 1e-6 {
            return true;
        }
        if let Some(max) = self.cone {
            if max == 0. {
                if non_zero_vec3(cross3(col0(a), relative)) { return true; }
            } else if max < std::f64::consts::PI {
                let (axis, angle) = moving_swing(a, b, relative);
                if angle >= max - 1e-7 && dot3(relative, axis) > 1e-6 { return true; }
            }
        }
        self.friction > 0. || self.twist.is_some_and(|(lo, hi)| {
            AngularStop::at(twist(a, b), lo, hi)
                .is_some_and(|side| side.blocks(dot3(relative, col0(b))))
        })
    }

    // A predicted impact sets both the final angle and outgoing rate.
    // Use the corrected arms for the pin reaction, otherwise pinning the
    // old center velocities after the bounce can undo almost all of it.
    pub(super) fn pinned_impact(
        self, mc: &MechanicalConstraintSpec, bodies: &mut [SimulatedAssembly],
        axis: [f64; 3], error: f64, outgoing: f64,
    ) -> bool {
        let ids = [mc.ep0.body(), mc.ep1.body()];
        let arm = |id: Option<usize>, p, bodies: &[SimulatedAssembly]| {
            id.map_or([0.; 3], |i| sub3(p, bodies[i].center()))
        };
        let (p, ..) = eval_endpoint(&mc.ep0, bodies);
        let (q, ..) = eval_endpoint(&mc.ep1, bodies);
        if arm(ids[0], p, bodies) == [0.; 3] && arm(ids[1], q, bodies) == [0.; 3] {
            return false;
        }
        Self::rotate(mc, bodies, axis, error, 0.);
        let (p, a, va, wa, ia, _) = eval_endpoint(&mc.ep0, bodies);
        let (q, b, vb, wb, ib, _) = eval_endpoint(&mc.ep1, bodies);
        let arms = [arm(ids[0], p, bodies), arm(ids[1], q, bodies)];
        let result = pinned_impulse(arms, ia + ib, sub3(vb, va), sub3(wb, wa),
            |i, n| ids[i].map_or([0.; 3], |j| bodies[j].spin(n)),
            |matrix, relative| {
                if self.cone == Some(0.) {
                    return geometry::assembly_inertia::solve(matrix,
                        sub3(relative, scale3(axis, outgoing))).ok();
                }
                let response = |n| geometry::assembly_inertia::multiply(matrix, n);
                let mut direction = axis;
                let mut lock = [0.; 3];
                if self.universal {
                    let n = cross3(col1(&a), col1(&b));
                    let w = response(n);
                    let k = dot3(n, w);
                    if k <= 0. { return None; }
                    lock = scale3(n, dot3(n, relative) / k);
                    direction = sub3(axis, scale3(n, dot3(axis, w) / k));
                }
                let inverse = dot3(axis, response(direction));
                if inverse <= 0. { return None; }
                let rate = dot3(axis, sub3(relative, response(lock)));
                Some(add3(lock, scale3(direction, (rate - outgoing) / inverse)))
            });
        if let Some((push, turn)) = result {
            mc.ep0.push(bodies, p, push);
            mc.ep1.push(bodies, q, scale3(push, -1.));
            for (id, sign) in ids.into_iter().zip([1., -1.]) {
                if let Some(i) = id {
                    bodies[i].ang_vel = add3(bodies[i].ang_vel, bodies[i].spin(scale3(turn, sign)));
                }
            }
        } else {
            // The pose has already been corrected. Fall back to a pure
            // angular impulse if the pivot system is singular.
            let inverse: f64 = ids.into_iter().flatten().map(|i| dot3(axis, bodies[i].spin(axis))).sum();
            if inverse > 0. {
                Self::rotate(mc, bodies, axis, 0., (dot3(axis, sub3(wb, wa)) - outgoing) / inverse);
            }
        }
        true
    }

    fn project_offset_spin(
        mc: &MechanicalConstraintSpec,
        bodies: &mut [SimulatedAssembly],
        solve: impl FnOnce([[f64; 3]; 3], [f64; 3]) -> Option<[f64; 3]>,
    ) -> bool {
        let (a, b) = (mc.ep0.body(), mc.ep1.body());
        let (p, _, va, wa, ia, _) = eval_endpoint(&mc.ep0, bodies);
        let (q, _, vb, wb, ib, _) = eval_endpoint(&mc.ep1, bodies);
        let ids = [a, b];
        let arms = [a.map_or([0.; 3], |i| sub3(p, bodies[i].center())),
                    b.map_or([0.; 3], |i| sub3(q, bodies[i].center()))];
        if arms != [[0.; 3]; 2] {
            if let Some((push, turn)) = pinned_impulse(arms, ia + ib, sub3(vb, va), sub3(wb, wa),
                |i, n| ids[i].map_or([0.; 3], |j| bodies[j].spin(n)), solve) {
                mc.ep0.push(bodies, p, push);
                mc.ep1.push(bodies, q, scale3(push, -1.));
                for (id, sign) in ids.into_iter().zip([1., -1.]) {
                    if let Some(i) = id {
                        bodies[i].ang_vel = add3(bodies[i].ang_vel, bodies[i].spin(scale3(turn, sign)));
                    }
                }
                return true;
            }
        }
        false
    }

    pub(super) fn damp(
        self,
        mc: &MechanicalConstraintSpec,
        bodies: &mut [SimulatedAssembly],
        h: f64,
    ) {
        if self.friction == 0. { return; }
        if Self::project_offset_spin(mc, bodies, |matrix, relative| {
            let torque = geometry::assembly_inertia::solve(matrix, relative).ok()?;
            Some(align::cap(torque, self.friction * h))
        }) { return; }
        let (a, b) = (mc.ep0.body(), mc.ep1.body());
        if let Some(i) = a.or(b) {
            let other = if a.is_some() { b } else { None };
            let target = if a.is_some() { &mc.ep1 } else { &mc.ep0 }.angular(bodies);
            physics_angular::drive(bodies, i, other, target, self.friction * h);
        }
    }

    pub(super) fn project_angles(self, mc: &MechanicalConstraintSpec, bodies: &mut [SimulatedAssembly], pin_now: bool) {
        if self.universal {
            perpendicular(mc, bodies);
        }
        if let Some(max) = self.cone {
            let (_, r0, _, w0, ..) = eval_endpoint(&mc.ep0, bodies);
            let (_, r1, _, w1, ..) = eval_endpoint(&mc.ep1, bodies);
            let (axis, angle) = moving_swing(&r0, &r1, sub3(w1, w0));
            if max < std::f64::consts::PI && angle >= max - 1e-7 {
                let rate = dot3(axis, sub3(w1, w0));
                let bounced = pin_now && max > 0. && rate > 1e-10 &&
                    self.pinned_impact(mc, bodies, axis, (angle - max).max(0.), -self.restitution * rate);
                if max == 0. {
                    let primary = if angle > 1e-10 {
                        Self::rotate(mc, bodies, axis, angle, 0.);
                        col0(&eval_endpoint(&mc.ep0, bodies).1)
                    } else { col0(&r0) };
                    // Remove swing in the inertia frame of the pinned pair.
                    // A ball socket cannot exert torque about its free axis.
                    let projected = pin_now && Self::project_offset_spin(mc, bodies, |matrix, relative| {
                        if self.universal {
                            return geometry::assembly_inertia::solve(matrix, relative).ok();
                        }
                        let tangent = cross3(primary, axis);
                        let u = geometry::assembly_inertia::multiply(matrix, axis);
                        let v = geometry::assembly_inertia::multiply(matrix, tangent);
                        let (aa, ab, bb) = (dot3(axis, u), dot3(axis, v), dot3(tangent, v));
                        if aa * bb <= ab * ab { return None; }
                        let [x, y] = torsion::swing_torque(aa, bb, ab,
                            [dot3(axis, relative), dot3(tangent, relative)], f64::INFINITY);
                        Some(add3(scale3(axis, x), scale3(tangent, y)))
                    });
                    if !projected { Self::lock_swing(mc, bodies, axis, 0., col0); }
                } else if self.universal && !bounced {
                    let ids = [mc.ep0.body(), mc.ep1.body()];
                    let impulse = universal_rebound(&r0, &r1, axis, sub3(w1, w0), self.restitution,
                        |n| ids.into_iter().flatten().fold([0.; 3], |sum, i| add3(sum, bodies[i].spin(n))));
                    if let Some(j) = impulse {
                        for (id, sign) in ids.into_iter().zip([1., -1.]) {
                            if let Some(i) = id {
                                bodies[i].ang_vel = add3(bodies[i].ang_vel, bodies[i].spin(scale3(j, sign)));
                            }
                        }
                    }
                    if angle > max {
                        Self::rotate(mc, bodies, axis, angle - max, 0.);
                    }
                } else if !bounced {
                    Self::limit(mc, bodies, axis, (angle - max).max(0.), self.restitution);
                }
                if self.universal {
                    let (_, a, ..) = eval_endpoint(&mc.ep0, bodies);
                    let (_, b, ..) = eval_endpoint(&mc.ep1, bodies);
                    if let Some((x, twist)) = universal_twist(&a, &b) {
                        Self::rotate(mc, bodies, x, twist, 0.);
                    }
                    perpendicular(mc, bodies);
                }
            }
        }
        if let Some((lo, hi)) = self.twist {
            let (_, r0, ..) = eval_endpoint(&mc.ep0, bodies);
            let (_, r1, ..) = eval_endpoint(&mc.ep1, bodies);
            let angle = twist(&r0, &r1);
            if let Some(stop) = AngularStop::at(angle, lo, hi) {
                let axis = col0(&r1);
                let error = angle - angle.clamp(lo, hi);
                let rate = dot3(axis, sub3(mc.ep1.angular(bodies), mc.ep0.angular(bodies)));
                if pin_now && stop.blocks(rate) {
                    let outgoing = if matches!(stop, AngularStop::Locked) { 0. } else { -self.restitution * rate };
                    if self.pinned_impact(mc, bodies, axis, error, outgoing) { return; }
                }
                if self.cone == Some(0.) {
                    if error != 0. { Self::rotate(mc, bodies, axis, error, 0.); }
                    if let Some(target) = stop.twist_target(axis, rate, self.restitution) {
                        if let Some(i) = mc.ep1.body() {
                            let goal = add3(mc.ep0.angular(bodies), target);
                            physics_angular::drive(bodies, i, mc.ep0.body(), goal, f64::INFINITY);
                        } else if let Some(i) = mc.ep0.body() {
                            let goal = sub3(mc.ep1.angular(bodies), target);
                            physics_angular::drive(bodies, i, None, goal, f64::INFINITY);
                        }
                    }
                } else {
                    Self::correct(mc, bodies, axis, error, Some((stop, self.restitution)));
                }
            }
        }
    }

    // A collapsed cone removes two angular degrees of freedom. Its
    // boundary has no unique normal, so a single stop impulse is insufficient.
    pub(super) fn lock_swing(
        mc: &MechanicalConstraintSpec,
        bodies: &mut [SimulatedAssembly],
        axis: [f64; 3],
        angle: f64,
        primary: fn(&[f64; 9]) -> [f64; 3],
    ) {
        if angle > 1e-10 {
            Self::rotate(mc, bodies, axis, angle, 0.);
        }
        let (_, frame, _, wa, ..) = eval_endpoint(&mc.ep0, bodies);
        let relative = sub3(mc.ep1.angular(bodies), wa);
        let tangent = cross3(primary(&frame), axis);
        let ids = [mc.ep0.body(), mc.ep1.body()];
        let response = |n| ids.into_iter().flatten()
            .fold([0.; 3], |sum, i| add3(sum, bodies[i].spin(n)));
        let u = response(axis);
        let v = response(tangent);
        let (aa, ab, bb) = (dot3(axis, u), dot3(axis, v), dot3(tangent, v));
        let det = aa * bb - ab * ab;
        if det <= 0. { return; }
        let (x, y) = (dot3(axis, relative), dot3(tangent, relative));
        let impulse = add3(scale3(axis, (bb*x - ab*y)/det), scale3(tangent, (aa*y - ab*x)/det));
        for (id, sign) in ids.into_iter().zip([1., -1.]) {
            if let Some(i) = id {
                bodies[i].ang_vel = add3(bodies[i].ang_vel, bodies[i].spin(scale3(impulse, sign)));
            }
        }
    }

    pub(super) fn limit(
        mc: &MechanicalConstraintSpec,
        bodies: &mut [SimulatedAssembly],
        axis: [f64; 3],
        error: f64,
        restitution: f64,
    ) {
        Self::correct(mc, bodies, axis, error, Some((AngularStop::Upper, restitution)));
    }

    pub(super) fn correct(
        mc: &MechanicalConstraintSpec,
        bodies: &mut [SimulatedAssembly],
        axis: [f64; 3],
        error: f64,
        stop: Option<(AngularStop, f64)>,
    ) {
        let (a, b) = (mc.ep0.body(), mc.ep1.body());
        let response = |id: Option<usize>| id.map_or(0., |i| dot3(axis, bodies[i].spin(axis)));
        let (ia, ib) = (response(a), response(b));
        let sum = ia + ib;
        if sum <= 0. {
            return;
        }
        let rate = dot3(axis, sub3(mc.ep1.angular(bodies), mc.ep0.angular(bodies)));
        // Only an outward velocity should bounce off a stop.
        let impulse = match stop {
            Some((AngularStop::Locked, _)) | None => rate / sum,
            Some((side, restitution)) if side.blocks(rate) => rate * (1. + restitution) / sum,
            Some(_) => 0.,
        };
        if impulse.abs() < 1e-14 && error.abs() < 1e-12 {
            return;
        }
        Self::adjust(mc, bodies, axis, error, impulse, ia / sum);
    }

    pub(super) fn rotate(
        mc: &MechanicalConstraintSpec,
        bodies: &mut [SimulatedAssembly],
        axis: [f64; 3],
        error: f64,
        impulse: f64,
    ) {
        let response =
            |ep: &ConstraintEndpoint| ep.body().map_or(0., |i| dot3(axis, bodies[i].spin(axis)));
        let ia = response(&mc.ep0);
        let sum = ia + response(&mc.ep1);
        if sum > 0. {
            Self::adjust(mc, bodies, axis, error, impulse, ia / sum);
        }
    }

    fn adjust(
        mc: &MechanicalConstraintSpec,
        bodies: &mut [SimulatedAssembly],
        axis: [f64; 3],
        error: f64,
        impulse: f64,
        fraction: f64,
    ) {
        let mut adjust = |id: Option<usize>, weight: f64, sign: f64| {
            let Some(i) = id else { return };
            let body = &mut bodies[i];
            let before = body.rot;
            let delta = axis_angle_matrix(axis, sign * error * weight);
            body.rot = orthonormalize(mul_mat(&delta, &before));
            body.keep_center(before);
            body.step_extents = world_extents(&body.rot, body.collision_half());
            if impulse != 0. {
                body.ang_vel = add3(body.ang_vel, body.spin(scale3(axis, sign * impulse)));
            }
        };
        adjust(mc.ep0.body(), fraction, 1.);
        adjust(mc.ep1.body(), 1. - fraction, -1.);
    }
}

fn match_pin_velocity(a: &mut End, b: &mut End) {
    let va = add3(a.linear, cross3(a.spin, a.arm()));
    let vb = add3(b.linear, cross3(b.spin, b.arm()));
    let correction = scale3(sub3(vb, va), (a.inv_mass + b.inv_mass).recip());
    a.linear = add3(a.linear, scale3(correction, a.inv_mass));
    b.linear = sub3(b.linear, scale3(correction, b.inv_mass));
}

fn owned_target_spin(a: &mut End, b: &mut End, target: [f64; 3]) {
    let delta = sub3(sub3(b.spin, a.spin), target);
    if delta == [0.; 3] { return; }
    let unit = [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]];
    let matrix = unit.map(|n| add3(a.response(n), b.response(n)));
    if let Ok(j) = geometry::assembly_inertia::solve(matrix, delta) {
        a.spin = add3(a.spin, a.response(j));
        b.spin = sub3(b.spin, b.response(j));
    }
}

// Solve both swing rows together: a single-axis impulse can undo the
// previous row when the attachment is oblique to the inertia axes.
fn owned_lock_swing(a: &mut End, b: &mut End, x: [f64; 3], y: [f64; 3]) {
    let response = |n| add3(a.response(n), b.response(n));
    let (u, v) = (response(x), response(y));
    let rel = sub3(b.spin, a.spin);
    let (xx, yy, xy) = (dot3(x, u), dot3(y, v), dot3(x, v));
    if xx * yy <= xy * xy { return; }
    let [jx, jy] = torsion::swing_torque(xx, yy, xy,
        [dot3(x, rel), dot3(y, rel)], f64::INFINITY);
    let j = add3(scale3(x, jx), scale3(y, jy));
    a.spin = add3(a.spin, a.response(j));
    b.spin = sub3(b.spin, b.response(j));
}

fn owned_turn(a: &mut End, b: &mut End, n: [f64; 3], error: f64) {
    if error.abs() < 1e-12 { return; }
    let ia = dot3(n, a.response(n));
    let ib = dot3(n, b.response(n));
    if ia + ib > 0. {
        a.turn(n, error * ia / (ia + ib));
        b.turn(n, -error * ib / (ia + ib));
    }
}

// The bend row already removed locked spin. Cancel the component of the
// cone impulse that would reintroduce it, using both bodies' inertia.
fn universal_rebound(
    a: &[f64; 9], b: &[f64; 9], normal: [f64; 3], relative: [f64; 3],
    restitution: f64, response: impl Fn([f64; 3]) -> [f64; 3],
) -> Option<[f64; 3]> {
    let speed = dot3(normal, relative);
    if speed <= 1e-12 { return None; }
    let locked = cross3(col1(a), col1(b));
    let lock_response = response(locked);
    let weight = dot3(locked, lock_response);
    if weight <= 0. { return None; }
    let direction = sub3(normal, scale3(locked, dot3(normal, lock_response) / weight));
    let inverse = dot3(direction, response(direction));
    if inverse <= weight * 1e-12 { return None; }
    Some(scale3(direction, (1. + restitution) * speed / inverse))
}

// Restore perpendicularity by twisting around the second primary axis.
// This leaves the corrected tilt unchanged even when both bodies move.
fn universal_twist(a: &[f64; 9], b: &[f64; 9]) -> Option<([f64; 3], f64)> {
    let (x, y, u) = (col0(b), col1(b), col1(a));
    let sine = dot3(u, y);
    if sine.abs() <= 1e-12 { return None; }
    let cosine = dot3(u, cross3(x, y));
    let twist = (sine * 1f64.copysign(cosine)).atan2(cosine.abs());
    Some((x, twist))
}

// A universal joint allows rotation about either secondary axis but not
// about their cross product. At either pole, follow the same limiting
// direction as a torsion spring acting on the two secondary axes.
fn universal_bend(a: &[f64; 9], b: &[f64; 9], relative: [f64; 3]) -> ([f64; 3], f64) {
    let (u, v) = (col1(a), col1(b));
    let cross = cross3(u, v);
    let length = len3(cross);
    let axis = if length < 1e-10 {
        torsion::axis(a, b, relative)
    } else {
        scale3(cross, 1. / length)
    };
    (axis, -dot3(u, v).atan2(length))
}

fn perpendicular(mc: &MechanicalConstraintSpec, bodies: &mut [SimulatedAssembly]) {
    let (_, a, _, wa, ..) = eval_endpoint(&mc.ep0, bodies);
    let (_, b, _, wb, ..) = eval_endpoint(&mc.ep1, bodies);
    let (axis, error) = universal_bend(&a, &b, sub3(wb, wa));
    Socket::correct(mc, bodies, axis, error, None);
}

#[test]
fn owned_offset_universal_preserves_pin_and_locked_axis_on_impact() {
    let arm = [3., 10., 4.];
    for pair in [false, true] {
        for reverse in [false, true] {
            for (limit, incoming, expected) in [(0.5, 2., -1.), (0.5, -2., -2.), (0., 2., 0.)] {
                let frame = |id, speed| {
                    let angular = [0., speed, 0.];
                    PartFrame { id, position: scale3(arm, -1.), rotation: IDENTITY_ROT,
                        angular, linear: cross3(arm, angular) }
                };
                let mut left = frame(1, -incoming);
                let mut right = frame(2, incoming);
                let inertia = JointInertia { diagonal: [1.; 3], wedge: None };
                let a = if pair { End::moving(&mut left, 1., inertia, arm, IDENTITY_ROT) }
                    else { End::fixed([0.; 3], IDENTITY_ROT, [0.; 3], [0.; 3]) };
                let axes = mul_mat(&axis_angle_matrix([0., 1., 0.], limit),
                    &axis_angle_matrix([1., 0., 0.], std::f64::consts::FRAC_PI_2));
                let b = End::moving(&mut right, 1., inertia, arm, axes);
                let (a, b) = if reverse { (b, a) } else { (a, b) };
                let joint = Socket {
                    universal: true, cone: Some(limit), restitution: 0.5, ..Socket::pin_only()
                };
                joint.solve_owned(a, b, 1. / 60., None);
                let locked = cross3([0., 1., 0.], col1(&axes));
                assert!((right.angular[1] - expected).abs() < 1e-8,
                    "pair={pair} reverse={reverse} limit={limit} spin={:?}", right.angular);
                assert!(dot3(locked, right.angular).abs() < 1e-8);
                assert!(len3(add3(right.linear, cross3(right.angular, arm))) < 1e-8);
                if limit == 0. { assert!(len3(right.angular) < 1e-8); }
                if pair {
                    assert!(len3(add3(left.linear, right.linear)) < 1e-8);
                    assert!(len3(add3(left.angular, right.angular)) < 1e-8);
                }
            }
        }
    }
}

#[test]
fn owned_offset_socket_rebounds_at_free_swing_and_twist_stops() {
    let arm = [0., 10., 0.];
    for twist in [false, true] {
        let axis = if twist { [1., 0., 0.] } else { [0., 0., 1.] };
        for pair in [false, true] {
            for incoming in [2., -2.] {
                let frame = |id, speed| {
                    let angular = scale3(axis, speed);
                    PartFrame { id, position: [0., -10., 0.], rotation: IDENTITY_ROT,
                        angular, linear: cross3(arm, angular) }
                };
                let mut left = frame(1, -incoming);
                let mut right = frame(2, incoming);
                let inertia = JointInertia { diagonal: [1.; 3], wedge: None };
                let a = if pair { End::moving(&mut left, 1., inertia, arm, IDENTITY_ROT) }
                    else { End::fixed([0.; 3], IDENTITY_ROT, [0.; 3], [0.; 3]) };
                let b = End::moving(&mut right, 1., inertia, arm, axis_angle_matrix(axis, 0.5));
                let joint = Socket {
                    cone: (!twist).then_some(0.5), twist: twist.then_some((-0.5, 0.5)),
                    restitution: 0.5, ..Socket::pin_only()
                };
                joint.solve_owned(a, b, 1. / 60., None);
                let expected = if incoming > 0. { -1. } else { incoming };
                assert!(len3(sub3(right.angular, scale3(axis, expected))) < 1e-8,
                    "twist={twist} pair={pair} incoming={incoming} spin={:?}", right.angular);
                assert!(len3(add3(right.linear, cross3(right.angular, arm))) < 1e-8);
                if pair {
                    assert!(len3(add3(left.linear, right.linear)) < 1e-8);
                    assert!(len3(add3(left.angular, right.angular)) < 1e-8);
                }
            }
        }
    }
}

#[test]
fn owned_socket_friction_keeps_offset_twist_rebound() {
    let arm = [0., 10., 0.];
    for pair in [false, true] {
        for reverse in [false, true] {
            let frame = |id, speed| PartFrame {
                id, position: [0., -10., 0.], rotation: IDENTITY_ROT,
                linear: [0., 0., -10. * speed], angular: [speed, 0., 0.],
            };
            let mut left = frame(1, -2.);
            let mut right = frame(2, 2.);
            let inertia = JointInertia { diagonal: [1.; 3], wedge: None };
            let a = if pair { End::moving(&mut left, 1., inertia, arm, IDENTITY_ROT) }
                else { End::fixed([0.; 3], IDENTITY_ROT, [0.; 3], [0.; 3]) };
            let b = End::moving(&mut right, 1., inertia, arm, IDENTITY_ROT);
            let (a, b) = if reverse { (b, a) } else { (a, b) };
            let limits = if reverse { (0., 1.) } else { (-1., 0.) };
            let joint = Socket {
                friction: 50.5 * 60., cone: Some(0.), twist: Some(limits),
                restitution: 0.5, ..Socket::pin_only()
            };
            joint.solve_owned(a, b, 1. / 60., None);
            // The friction impulse removes 0.5 rad/s before the half-speed rebound.
            // Reconcile the same pin again without spending more friction.
            let a = if pair { End::moving(&mut left, 1., inertia, arm, IDENTITY_ROT) }
                else { End::fixed([0.; 3], IDENTITY_ROT, [0.; 3], [0.; 3]) };
            let b = End::moving(&mut right, 1., inertia, arm, IDENTITY_ROT);
            let (a, b) = if reverse { (b, a) } else { (a, b) };
            joint.solve_owned(a, b, 0., None);
            assert!((right.angular[0] + 0.75).abs() < 1e-8,
                "pair={pair} reverse={reverse} spin={:?}", right.angular);
            assert!(len3(add3(right.linear, cross3(right.angular, arm))) < 1e-8);
            if pair {
                assert!(len3(add3(left.angular, right.angular)) < 1e-8);
                assert!(len3(add3(left.linear, right.linear)) < 1e-8);
            }
        }
    }
}

#[test]
fn owned_socket_friction_brakes_offset_motion_about_the_pin() {
    let arm = [0., 10., 0.];
    for pair in [false, true] {
        for reverse in [false, true] {
            for (budget, remaining) in [(50.5, 1.5), (202., 0.), (300., 0.)] {
                let frame = |id, speed| PartFrame {
                    id, position: [0., -10., 0.], rotation: IDENTITY_ROT,
                    linear: [0., 0., -10. * speed], angular: [speed, 0., 0.],
                };
                let mut left = frame(1, -2.);
                let mut right = frame(2, 2.);
                let inertia = JointInertia { diagonal: [1.; 3], wedge: None };
                let a = if pair { End::moving(&mut left, 1., inertia, arm, IDENTITY_ROT) }
                    else { End::fixed([0.; 3], IDENTITY_ROT, [0.; 3], [0.; 3]) };
                let b = End::moving(&mut right, 1., inertia, arm, IDENTITY_ROT);
                let (a, b) = if reverse { (b, a) } else { (a, b) };
                let joint = Socket { friction: budget * 60., ..Socket::pin_only() };
                joint.solve_owned(a, b, 1. / 60., None);
                assert!((right.angular[0] - remaining).abs() < 1e-8,
                    "pair={pair} reverse={reverse} budget={budget} spin={:?}", right.angular);
                assert!(len3(add3(right.linear, cross3(right.angular, arm))) < 1e-8);
                if pair {
                    assert!(len3(add3(left.linear, right.linear)) < 1e-8);
                    assert!(len3(add3(left.angular, right.angular)) < 1e-8);
                }
            }
        }
    }
}

#[test]
fn owned_pair_offset_hinge_overshoot_keeps_rebound_and_pin() {
    let arm = [0., 10., 0.];
    for sign in [-1., 1.] {
        for (incoming, expected) in [(2., -1.), (-2., -2.)] {
            let frame = |id, side| {
                let rotation = axis_angle_matrix([1., 0., 0.], side * sign * 0.1);
                let position = scale3(mul_mat_vec(&rotation, arm), -1.);
                let angular = [side * sign * incoming / 2., 0., 0.];
                PartFrame { id, position, rotation, angular, linear: cross3(angular, position) }
            };
            let mut left = frame(1, -1.);
            let mut right = frame(2, 1.);
            let inertia = JointInertia { diagonal: [1.; 3], wedge: None };
            let a = End::moving(&mut left, 1., inertia, arm, IDENTITY_ROT);
            let b = End::moving(&mut right, 1., inertia, arm, IDENTITY_ROT);
            let limits = if sign > 0. { (-1., 0.) } else { (0., 1.) };
            let joint = Socket {
                cone: Some(0.), twist: Some(limits), restitution: 0.5, ..Socket::pin_only()
            };
            joint.solve_owned(a, b, 1. / 60., None);
            assert!(twist(&left.rotation, &right.rotation).abs() < 1e-8);
            let speed = right.angular[0] - left.angular[0];
            assert!((speed - sign * expected).abs() < 1e-8,
                "sign={sign} incoming={incoming} speed={speed}");
            let pivot = |p: &PartFrame| add3(p.linear, cross3(p.angular, mul_mat_vec(&p.rotation, arm)));
            assert!(len3(sub3(pivot(&left), pivot(&right))) < 1e-8);
            assert!(len3(sub3(left.position, right.position)) < 1e-8);
        }
    }
}

#[test]
fn owned_pair_offset_hinge_preserves_momentum_and_pivot_speed() {
    // Matching arms and unit masses give reduced hinge inertia (1+10²)/2.
    for (torque, incoming, expected) in [(60600., 0., 4.), (3030., 0., 1.), (0., 2., -1.)] {
        let frame = |id, w| PartFrame {
            id, position: [0., -10., 0.], rotation: IDENTITY_ROT,
            linear: [1., 2., 3. - 10. * w], angular: [w, 0., 0.],
        };
        let mut left = frame(1, -incoming / 2.);
        let mut right = frame(2, incoming / 2.);
        let inertia = JointInertia { diagonal: [1.; 3], wedge: None };
        let arm = [0., 10., 0.];
        let a = End::moving(&mut left, 1., inertia, arm, IDENTITY_ROT);
        let b = End::moving(&mut right, 1., inertia, arm, IDENTITY_ROT);
        let drive = HingeSpin::received(true, 1, |key| match key {
            "MotorMaxTorque" => Some(json!(torque)),
            "AngularVelocity" => Some(json!(4.)),
            "LimitsEnabled" => Some(json!(incoming > 0.)),
            "UpperAngle" => Some(json!(0.)),
            "Restitution" => Some(json!(0.5)),
            _ => None,
        });
        Socket::hinge(&drive).solve_owned(a, b, 1. / 60., Some(&drive));
        for (part, speed) in [(left, -expected / 2.), (right, expected / 2.)] {
            assert!(len3(sub3(part.angular, [speed, 0., 0.])) < 1e-8,
                "torque={torque} spin={:?}", part.angular);
            let pivot = add3(part.linear, cross3(part.angular, arm));
            assert!(len3(sub3(pivot, [1., 2., 3.])) < 1e-8);
        }
    }
}

#[test]
fn owned_offset_hinge_motor_and_rebound_share_pivot_inertia() {
    for reverse in [false, true] {
        let sign = if reverse { -1. } else { 1. };
        // Unit mass and inertia with a ten-unit lever: pivot inertia is 101.
        for (torque, incoming, expected) in [(60600., 0., 4.), (6060., 0., 1.), (0., 2., -1.)] {
            let mut body = PartFrame {
                id: 1, position: [0., -10., 0.], rotation: IDENTITY_ROT,
                linear: [0., 0., -10. * sign * incoming], angular: [sign * incoming, 0., 0.],
            };
            let inertia = JointInertia { diagonal: [1.; 3], wedge: None };
            let fixed = End::fixed([0.; 3], IDENTITY_ROT, [0.; 3], [0.; 3]);
            let moving = End::moving(&mut body, 1., inertia, [0., 10., 0.], IDENTITY_ROT);
            let (a, b) = if reverse { (moving, fixed) } else { (fixed, moving) };
            let drive = HingeSpin::received(true, 1, |key| match key {
                "MotorMaxTorque" => Some(json!(torque)),
                "AngularVelocity" => Some(json!(4.)),
                "LimitsEnabled" => Some(json!(incoming > 0.)),
                "UpperAngle" => Some(json!(0.)),
                "Restitution" => Some(json!(0.5)),
                _ => None,
            });
            Socket::hinge(&drive).solve_owned(a, b, 1. / 60., Some(&drive));
            let speed = sign * expected;
            assert!(len3(sub3(body.angular, [speed, 0., 0.])) < 1e-8,
                "reverse={reverse} torque={torque} spin={:?}", body.angular);
            assert!(len3(sub3(body.linear, [0., 0., -10. * speed])) < 1e-8);
        }
    }
}

#[test]
fn owned_oblique_hinge_drive_respects_speed_and_axial_torque() {
    let s = std::f64::consts::FRAC_1_SQRT_2;
    let rotation = [s, -s, 0., s, s, 0., 0., 0., 1.];
    for reverse in [false, true] {
        for (torque, acceleration, expected) in [(600., 600., 4.), (60., 600., 1.6), (600., 120., 2.)] {
            let mut body = PartFrame {
                id: 1, position: [0.; 3], linear: [0.; 3], rotation, angular: [0.; 3],
            };
            // Axial inertia is (1 + 1/4)/2, so one unit of motor impulse
            // gives 1.6 rad/s after the sideways reaction is accounted for.
            let inertia = JointInertia { diagonal: [1., 4., 3.], wedge: None };
            let fixed = End::fixed([0.; 3], IDENTITY_ROT, [0.; 3], [0.; 3]);
            let moving = End::moving(&mut body, 1., inertia, [0.; 3], transpose_mat(&rotation));
            let (a, b) = if reverse { (moving, fixed) } else { (fixed, moving) };
            let drive = HingeSpin::received(true, 1, |key| match key {
                "MotorMaxTorque" => Some(json!(torque)),
                "MotorMaxAcceleration" => Some(json!(acceleration)),
                "AngularVelocity" => Some(json!(4.)),
                _ => None,
            });
            Socket::hinge(&drive).solve_owned(a, b, 1. / 60., Some(&drive));
            let speed = if reverse { -expected } else { expected };
            assert!(len3(sub3(body.angular, [speed, 0., 0.])) < 1e-8,
                "reversed={reverse} torque={torque} spin={:?}", body.angular);
        }
    }
}

#[test]
fn owned_zero_cone_twist_stops_do_not_restart_swing() {
    let s = std::f64::consts::FRAC_1_SQRT_2;
    let rotation = [s, -s, 0., s, s, 0., 0., 0., 1.];
    for reverse in [false, true] {
        for (limits, speed, expected) in [
            ((0., 0.), 2., 0.), ((-1., 0.), 2., -1.),
            ((0., 1.), -2., 1.), ((-1., 0.), -2., -2.),
        ] {
            let sign = if reverse { -1. } else { 1. };
            let mut body = PartFrame {
                id: 1, position: [0.; 3], linear: [0.; 3], rotation,
                angular: [sign * speed, 0., 0.],
            };
            let inertia = JointInertia { diagonal: [1., 4., 3.], wedge: None };
            let fixed = End::fixed([0.; 3], IDENTITY_ROT, [0.; 3], [0.; 3]);
            let moving = End::moving(&mut body, 1., inertia, [0.; 3], transpose_mat(&rotation));
            let (a, b) = if reverse { (moving, fixed) } else { (fixed, moving) };
            let joint = Socket {
                cone: Some(0.), twist: Some(limits), restitution: 0.5, ..Socket::pin_only()
            };
            joint.solve_owned(a, b, 1. / 60., None);
            assert!(len3(sub3(body.angular, [sign * expected, 0., 0.])) < 1e-8,
                "reversed={reverse} limits={limits:?} spin={:?}", body.angular);
        }
    }
}

#[test]
fn owned_zero_cones_cancel_coupled_swing_without_losing_free_twist() {
    let s = std::f64::consts::FRAC_1_SQRT_2;
    for universal in [false, true] {
        for reverse in [false, true] {
            let mut body = PartFrame {
                id: 1, position: [0.; 3], linear: [0.; 3], angular: [2., 3., 4.],
                rotation: [1., 0., 0., 0., s, -s, 0., s, s],
            };
            let inertia = JointInertia { diagonal: [1., 2., 5.], wedge: None };
            let fixed = End::fixed([0.; 3], IDENTITY_ROT, [0.; 3], [0.; 3]);
            let moving = End::moving(&mut body, 1., inertia, [0.; 3],
                [1., 0., 0., 0., s, -s, 0., s, s]);
            let (a, b) = if reverse { (moving, fixed) } else { (fixed, moving) };
            let joint = Socket { universal, cone: Some(0.), ..Socket::pin_only() };
            joint.solve_owned(a, b, 1. / 60., None);
            let expected = if universal { [0.; 3] } else { [2., 0., 0.] };
            assert!(len3(sub3(body.angular, expected)) < 1e-8,
                "universal={universal} reversed={reverse} spin={:?}", body.angular);
        }
    }
}

#[test]
fn universal_owned_oblique_rebound_preserves_locked_axis() {
    let s = std::f64::consts::FRAC_1_SQRT_2;
    let rotation = [-0.5, s, 0.5, s, 0., s, 0.5, s, -0.5];
    let (normal, angle) = swing(&IDENTITY_ROT, &rotation);
    let locked = cross3(col1(&IDENTITY_ROT), col1(&rotation));
    for reverse in [false, true] {
        for bounce in [0., 0.5, 1.] {
            let incoming = [0., -2., 0.];
            let mut body = PartFrame {
                id: 1, position: [0.; 3], linear: [0.; 3], angular: incoming, rotation,
            };
            let inertia = JointInertia { diagonal: [1., 2., 3.], wedge: None };
            let fixed = End::fixed([0.; 3], IDENTITY_ROT, [0.; 3], [0.; 3]);
            let moving = End::moving(&mut body, 1., inertia, [0.; 3], IDENTITY_ROT);
            let (a, b) = if reverse { (moving, fixed) } else { (fixed, moving) };
            let joint = Socket {
                universal: true, cone: Some(angle), restitution: bounce, ..Socket::pin_only()
            };
            joint.solve_owned(a, b, 1. / 60., None);
            let residual = dot3(locked, body.angular);
            let rate_error = dot3(normal, body.angular) + bounce * dot3(normal, incoming);
            assert!(residual.abs() < 1e-8 && rate_error.abs() < 1e-8,
                "reverse={reverse} bounce={bounce} locked={residual} error={rate_error}");
        }
    }
}

#[test]
fn universal_owned_oblique_cones_keep_secondary_axes_perpendicular() {
    let s = std::f64::consts::FRAC_1_SQRT_2;
    for degrees in [0_f64, 35., 75., 90., 110.] {
        for reverse in [false, true] {
            let mut body = PartFrame {
                id: 1, position: [0.; 3], linear: [0.; 3], angular: [0.; 3],
                rotation: [-0.5, s, 0.5, s, 0., s, 0.5, s, -0.5],
            };
            let inertia = JointInertia { diagonal: [1.; 3], wedge: None };
            let fixed = End::fixed([0.; 3], IDENTITY_ROT, [0.; 3], [0.; 3]);
            let moving = End::moving(&mut body, 1., inertia, [0.; 3], IDENTITY_ROT);
            let (a, b) = if reverse { (moving, fixed) } else { (fixed, moving) };
            let joint = Socket {
                universal: true, cone: Some(degrees.to_radians()), ..Socket::pin_only()
            };
            joint.solve_owned(a, b, 1. / 60., None);
            let tilt = swing(&IDENTITY_ROT, &body.rotation).1.to_degrees();
            let residual = body.rotation[4];
            assert!(tilt <= degrees + 1e-6 && residual.abs() < 1e-8,
                "max={degrees} reversed={reverse} tilt={tilt} secondary dot={residual}");
        }
    }
}

#[test]
fn universal_owned_follows_incoming_bend_at_both_secondary_poles() {
    for sign in [-1., 1.] {
        for reverse in [false, true] {
            let mut body = PartFrame {
                id: 1, position: [0.; 3], linear: [0.; 3], angular: [0., 2., 3.],
                rotation: [1., 0., 0., 0., sign, 0., 0., 0., sign],
            };
            let inertia = JointInertia { diagonal: [1.; 3], wedge: None };
            let fixed = End::fixed([0.; 3], IDENTITY_ROT, [0.; 3], [0.; 3]);
            let moving = End::moving(&mut body, 1., inertia, [0.; 3], IDENTITY_ROT);
            let (a, b) = if reverse { (moving, fixed) } else { (fixed, moving) };
            let joint = Socket { universal: true, ..Socket::pin_only() };
            joint.solve_owned(a, b, 1. / 60., None);
            // The transverse Z motion selects the bend plane and is then
            // blocked; spin about the fixed secondary axis remains free.
            assert!(len3(sub3(body.angular, [0., 2., 0.])) < 1e-8, "{:?}", body.angular);
            assert!(len3(sub3(col1(&body.rotation), [-sign, 0., 0.])) < 1e-8);
        }
    }
}

#[test]
fn antiparallel_socket_owned_cones_preserve_inward_motion() {
    for universal in [false, true] {
        for reverse in [false, true] {
            let mut body = PartFrame {
                id: 1, position: [0.; 3], linear: [0.; 3], angular: [0., 1., 0.],
                rotation: [-1., 0., 0., 0., 0., 1., 0., 1., 0.],
            };
            let inertia = JointInertia { diagonal: [1.; 3], wedge: None };
            let fixed = End::fixed([0.; 3], IDENTITY_ROT, [0.; 3], [0.; 3]);
            let moving = End::moving(&mut body, 1., inertia, [0.; 3], IDENTITY_ROT);
            let (a, b) = if reverse { (moving, fixed) } else { (fixed, moving) };
            let joint = Socket {
                universal, cone: Some(140_f64.to_radians()), restitution: 1., ..Socket::pin_only()
            };
            joint.solve_owned(a, b, 1. / 60., None);
            assert!(len3(sub3(body.angular, [0., 1., 0.])) < 1e-8, "{:?}", body.angular);
            assert!(col0(&body.rotation)[2] > 0.6);
        }
    }
}

fn swing(r0: &[f64; 9], r1: &[f64; 9]) -> ([f64; 3], f64) {
    moving_swing(r0, r1, [0.; 3])
}

fn moving_swing(r0: &[f64; 9], r1: &[f64; 9], relative: [f64; 3]) -> ([f64; 3], f64) {
    let (x0, x1) = (col0(r0), col0(r1));
    let cross = cross3(x0, x1);
    let length = len3(cross);
    let cosine = dot3(x0, x1);
    let angle = length.atan2(cosine);
    let axis = if length < 1e-10 {
        // Opposite axes can only swing inward. Follow the emerging cross
        // product so the cone stop does not reflect that motion.
        if cosine < 0. {
            let incoming = cross3(x0, cross3(relative, x1));
            if len3(incoming) > 1e-10 {
                return (normalize3(incoming), angle);
            }
        }
        col1(r0)
    } else {
        scale3(cross, length.recip())
    };
    (axis, angle)
}

// Align the X axes before measuring the signed separation of the Y axes.
fn twist(r0: &[f64; 9], r1: &[f64; 9]) -> f64 {
    let (axis, angle) = swing(r0, r1);
    let untilted = mul_mat(&axis_angle_matrix(axis, -angle), r1);
    hinge_angle_rad(r0, &untilted)
}

impl ConstraintEndpoint {
    fn angular(&self, bodies: &[SimulatedAssembly]) -> [f64; 3] {
        match self {
            Self::Static { angular, .. } => *angular,
            Self::Assembly { asm_idx, .. } => bodies[*asm_idx].ang_vel,
        }
    }
    pub(super) fn body(&self) -> Option<usize> {
        match self {
            Self::Static { .. } => None,
            Self::Assembly { asm_idx, .. } => Some(*asm_idx),
        }
    }
    pub(super) fn point_delta(
        &self,
        bodies: &[SimulatedAssembly],
        point: [f64; 3],
        impulse: [f64; 3],
    ) -> [f64; 3] {
        let Some(i) = self.body() else { return [0.; 3] };
        let body = &bodies[i];
        let arm = sub3(point, body.center());
        let dw = body.spin(cross3(arm, impulse));
        add3(scale3(impulse, 1. / body.mass), cross3(dw, arm))
    }
}

// Pin translation after swing and twist. Match the velocities at the
// attachment points, not the velocities at the two centers of mass.
pub(super) fn pin(mc: &MechanicalConstraintSpec, bodies: &mut [SimulatedAssembly]) -> bool {
    let (p0, _, v0, _, im0, _) = eval_endpoint(&mc.ep0, bodies);
    let (p1, _, v1, _, im1, _) = eval_endpoint(&mc.ep1, bodies);
    let sum = im0 + im1;
    if sum <= 0. {
        return false;
    }
    let diff = sub3(p1, p0);
    let relative = sub3(v1, v0);
    let changed = dot3(diff, diff) > PIN_REST_DISTANCE * PIN_REST_DISTANCE
        || dot3(relative, relative) > 1e-10;
    let mut shift = |ep: &ConstraintEndpoint, amount: f64| {
        if let Some(i) = ep.body() {
            let b = &mut bodies[i];
            let delta = scale3(diff, amount / sum);
            b.pos = add3(b.pos, delta);
            if delta[1] > 1e-4 {
                b.grounded = false;
            }
        }
    };
    shift(&mc.ep0, im0);
    shift(&mc.ep1, -im1);
    if relative == [0.; 3] {
        return changed;
    }
    let point = add3(p0, scale3(diff, im0 / sum));
    // Centered joints only exchange linear momentum.
    if [mc.ep0.body(), mc.ep1.body()]
        .into_iter()
        .flatten()
        .all(|i| {
            let arm = sub3(point, bodies[i].center());
            dot3(arm, arm) < 1e-24
        })
    {
        let impulse = scale3(relative, 1. / sum);
        mc.ep0.push(bodies, point, impulse);
        mc.ep1.push(bodies, point, scale3(impulse, -1.));
        return changed;
    }
    let axes = [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]];
    let effective = axes.map(|axis| {
        add3(
            mc.ep0.point_delta(bodies, point, axis),
            mc.ep1.point_delta(bodies, point, axis),
        )
    });
    if let Ok(impulse) = geometry::assembly_inertia::solve(effective, relative) {
        mc.ep0.push(bodies, point, impulse);
        mc.ep1.push(bodies, point, scale3(impulse, -1.));
    }
    changed
}

// A single pass is exact for an isolated joint. With a chain the last
// projection can separate a joint solved earlier. Revisit just those
// connected stops; never repeat motors, friction budgets, or limit bounces.
pub(super) fn linked(joints: &[MechanicalConstraintSpec], body_count: usize) -> Vec<usize> {
    let mut out = Vec::new();
    if joints.len() < 2 {
        return out;
    }
    let mut inline = [0u8; MAX_SIMULATED_ASSEMBLIES];
    let mut overflow;
    let counts = if body_count <= inline.len() {
        &mut inline[..body_count]
    } else {
        overflow = vec![0u8; body_count];
        overflow.as_mut_slice()
    };
    let ends = |mc: &MechanicalConstraintSpec| [mc.ep0.body(), mc.ep1.body()].into_iter().flatten();
    let supported = |mc: &MechanicalConstraintSpec| matches!(mc.kind,
        ConstraintKind::Socket(_) | ConstraintKind::Plane | ConstraintKind::Rod { .. }
        | ConstraintKind::Rope { .. } | ConstraintKind::Spring { limits_enabled: true, .. });
    for mc in joints {
        if supported(mc) {
            for i in ends(mc) {
                counts[i] = counts[i].saturating_add(1);
            }
        }
    }
    for (rank, mc) in joints.iter().enumerate() {
        if supported(mc) && ends(mc).any(|i| counts[i] > 1) {
            out.push(rank);
        }
    }
    out
}

pub(super) fn settle(
    joints: &[MechanicalConstraintSpec],
    linked: &[usize],
    bodies: &mut [SimulatedAssembly],
    readings: &mut loads::Readings,
    h: f64,
) {
    if linked.is_empty() {
        return;
    }
    // Two equal masses hanging in series halve the residual each pass.
    // Cap work on overconstrained graphs and stop early on resting ones.
    for _ in 0..24 {
        let mut changed = false;
        for &index in linked {
            let mc = &joints[index];
            changed |= loads::solve(readings.get_mut(index).map(|r| &mut r.1), mc, bodies, h,
                |b| match mc.kind {
                    ConstraintKind::Socket(_) => pin(mc, b),
                    ConstraintKind::Plane => project_plane(mc, b),
                    // Neighboring links can push a rod back through either cone
                    // even when the distance between its attachments is exact.
                    ConstraintKind::Rod { length, limits: Some(angles) } =>
                        rod::project(mc, b, length, Some(angles)),
                    ConstraintKind::Rod { length: 0., .. } => pin(mc, b),
                    ConstraintKind::Rod { length, .. } =>
                        project_distance_constraint(&mc.ep0, &mc.ep1, b, length, 0., false, false),
                    ConstraintKind::Rope { length: 0., .. }
                    | ConstraintKind::Spring { max_length: 0., .. } => pin(mc, b),
                    ConstraintKind::Rope { length, .. } =>
                        project_distance_constraint(&mc.ep0, &mc.ep1, b, length, 0., true, false),
                    ConstraintKind::Spring { min_length, max_length, .. } => {
                        let lower = project_distance_constraint(&mc.ep0, &mc.ep1, b, min_length, 0., false, true);
                        project_distance_constraint(&mc.ep0, &mc.ep1, b, max_length, 0., true, false) || lower
                    }
                    _ => false,
                });
        }
        if !changed {
            break;
        }
    }
}
