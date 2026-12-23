//! Position alignment controls attachment velocity, while the requested
//! application point determines whether the force produces torque.
use super::*;

#[derive(Debug,Clone,Copy)]
pub(crate) enum DistanceDrive {
    Plane { normal:[f64;3], reversed:bool },
    Line { magnitude:f64, inverse_cap:Option<f64> },
    Rod { length:f64 },
    Spring { stiffness:f64, damping:f64, rest:f64, limits:Option<(f64,f64)> },
    Rope { length:f64, restitution:f64, winch:Option<physics_winch::Winch> },
}

#[derive(Debug)]
pub(crate) enum JointStops {
    AnimationLinear(AnimationSpring),
    AnimationAngular { axes:[f64;9],other_axes:[f64;9],spring:AnimationSpring },
    Rail { axes:[f64;9], other_axes:[f64;9], reversed:bool, rail:Rail },
    Hinge { axes:[f64;9], other_axes:[f64;9], reversed:bool, drive:HingeSpin, oscillator:Option<[f64;3]> },
    Torsion { axes:[f64;9], other_axes:[f64;9], spring:TorsionSpring },
    Rod([f64;9],[f64;9],[f64;2]),
    Socket { axes:[f64;9], other_axes:[f64;9], reversed:bool, socket:Socket },
}

#[derive(Debug,Clone,Copy)]
pub(crate) enum ForceFrame { Body, Reference, World }

#[derive(Debug)]
pub(crate) struct OwnedPosition {
    pub stops: Option<Box<JointStops>>,
    pub distance: Option<DistanceDrive>,
    pub offset: [f64;3],
    pub target: [f64;3],
    pub support: [f64;3],
    pub pivot: Option<([f64;3], [f64;3])>,
    pub centered: bool,
    pub gain: f64,
    pub speed: f64,
    pub force: f64,
    pub axes: Option<([f64;3], [f64;9], ForceFrame)>,
}

use crate::owned_part_dynamics::JointInertia;

impl JointInertia<'_> {
    pub(super) fn center(&self,body:&crate::owned_part_poses::PartFrame) -> [f64;3] {
        self.wedge.map_or(body.position,|w|add3(body.position,mul_mat_vec(&body.rotation,w.0)))
    }

    pub(super) fn response(&self,rot:&[f64;9],torque:[f64;3]) -> [f64;3] {
        physics_angular::spin_response(rot,(self.diagonal,self.wedge.map(|w|&w.1)),torque)
    }
}

impl OwnedPosition {
    pub(crate) fn prescribed_force(&self) -> bool {
        matches!(self.distance,Some(DistanceDrive::Line {..}))
    }

    pub(crate) fn torque_only(&self) -> bool {
        matches!(self.stops.as_deref(),Some(JointStops::Torsion {..}|JointStops::AnimationAngular {..}))
    }

    pub(crate) fn has_stops(&self) -> bool {
        !matches!(self.stops.as_deref(),None|Some(JointStops::AnimationLinear(_)|JointStops::AnimationAngular {..}))
            || matches!(self.distance,Some(DistanceDrive::Plane {..}))
    }

    fn span(&self) -> Option<(f64,f64)> {
        match self.distance? {
            DistanceDrive::Rod {length} => Some((length,length)),
            DistanceDrive::Rope {length,..} => Some((0.,length)),
            DistanceDrive::Spring {limits,..} => limits,
            _ => None,
        }
    }

    pub(crate) fn chain_stop(&self) -> bool {
        self.has_stops() || self.span().is_some()
    }

    pub(crate) fn settle_link(&self,a:&mut crate::owned_part_poses::PartFrame,mass:f64,
        inverse:JointInertia<'_>,other:Option<(&mut crate::owned_part_poses::PartFrame,f64,JointInertia<'_>)>,time:f64) {
        self.project_joint(a,mass,inverse,other,time,0.,false);
    }

    pub(crate) fn project_stops(&self, a:&mut crate::owned_part_poses::PartFrame, mass:f64,
        inverse:JointInertia<'_>, other:Option<(&mut crate::owned_part_poses::PartFrame,f64,JointInertia<'_>)>, time:f64, h:f64) {
        if !self.has_stops() { return; }
        self.project_joint(a,mass,inverse,other,time,h,false);
    }

    pub(crate) fn drive_joint(&self,a:&mut crate::owned_part_poses::PartFrame,mass:f64,
        inverse:JointInertia<'_>,other:Option<(&mut crate::owned_part_poses::PartFrame,f64,JointInertia<'_>)>,time:f64,h:f64) {
        if matches!(self.stops.as_deref(),Some(JointStops::Hinge {..}|JointStops::Rail {..})) {
            self.project_joint(a,mass,inverse,other,time,h,true);
        }
    }

    fn project_joint(&self,a:&mut crate::owned_part_poses::PartFrame,mass:f64,
        inverse:JointInertia<'_>,mut other:Option<(&mut crate::owned_part_poses::PartFrame,f64,JointInertia<'_>)>,time:f64,h:f64,before:bool) {
        let mut p = add3(a.position,mul_mat_vec(&a.rotation,self.offset));
        let (mut q,turn,w,u) = if let Some((b,_,_)) = &other {
            (add3(b.position,mul_mat_vec(&b.rotation,self.target)),b.rotation,b.angular,b.linear)
        } else if let Some((center,w)) = self.pivot {
            let rate = len3(w);
            let turn = axis_angle_matrix(scale3(w,rate.recip()),rate*time);
            let r = mul_mat_vec(&turn,sub3(self.target,center));
            (add3(add3(center,scale3(self.support,time)),r),turn,w,add3(self.support,cross3(w,r)))
        } else { (add3(self.target,scale3(self.support,time)),rove_client_core::physics::IDENTITY_ROTATION,[0.;3],self.support) };
        // A neighboring link can displace a previously satisfied endpoint.
        // Settle only hard bounds; never spend spring or winch force again.
        if h==0. {
            if let Some((lo,hi)) = self.span() {
                let delta = sub3(q,p);
                let length = len3(delta);
                let lower = lo>0. && length<=lo+1e-12;
                let upper = length>=hi-1e-12;
                if !lower && !upper { return; }
                let axis = if length>1e-10 {scale3(delta,length.recip())} else {[0.,1.,0.]};
                let ib = other.as_ref().map_or(0.,|(_,m,_)|m.recip());
                let j = (length-length.clamp(lo,hi))/(mass.recip()+ib);
                let da = scale3(axis,j/mass);
                p = add3(p,da);
                a.position = add3(a.position,da);
                let va = add3(a.linear,cross3(a.angular,sub3(p,inverse.center(a))));
                let vb = if let Some((b,_,inv)) = &mut other {
                    let db = scale3(axis,j*ib);
                    q = sub3(q,db);
                    b.position = sub3(b.position,db);
                    add3(b.linear,cross3(b.angular,sub3(q,inv.center(b))))
                } else {u};
                let speed = dot3(sub3(vb,va),axis);
                if (lower && speed<0.) || (upper && speed>0.) {
                    // p and q differ only along the impulse axis.
                    Self::stop_rate(a,mass,inverse,&mut other,p,axis,speed);
                }
            }
        }
        if let Some(DistanceDrive::Plane {normal,reversed}) = self.distance {
            let n = mul_mat_vec(if reversed {&turn} else {&a.rotation},normal);
            let ib = other.as_ref().map_or(0.,|(_,m,_)|m.recip());
            let correction = scale3(n,dot3(sub3(q,p),n)/(mass.recip()+ib));
            let da = scale3(correction,mass.recip());
            let db = scale3(correction,ib);
            a.position = add3(a.position,da);
            if let Some((b,_,_)) = &mut other { b.position = sub3(b.position,db); }
            // Both bodies exchange the impulse at the sliding attachment,
            // including the plane's tangential lever arm as its normal turns.
            let at = if reversed {add3(p,da)} else {sub3(q,db)};
            let va = add3(a.linear,cross3(a.angular,sub3(at,inverse.center(a))));
            let vb = other.as_ref().map_or_else(||add3(u,cross3(w,sub3(at,q))),
                |(b,_,inv)|add3(b.linear,cross3(b.angular,sub3(at,inv.center(b)))));
            Self::stop_rate(a,mass,inverse,&mut other,at,n,dot3(sub3(vb,va),n));
            return;
        }
        if let Some(&JointStops::Rail {axes,other_axes,reversed,ref rail}) = self.stops.as_deref() {
            use physics_socket::End;
            let first = End::moving(a,mass,inverse,self.offset,axes);
            let second = match other {
                Some((b,m,inv)) => End::moving(b,m,inv,self.target,other_axes),
                None => End::fixed(q,mul_mat(&turn,&other_axes),u,w),
            };
            if reversed { rail.solve(second,first,h,before); }
            else { rail.solve(first,second,h,before); }
            return;
        }
        if let Some(&JointStops::Torsion {axes,other_axes,spring}) = self.stops.as_deref() {
            if spring.limit.is_none() { return; }
            use physics_socket::End;
            let first = End::moving(a,mass,inverse,self.offset,axes);
            let second = match other {
                Some((b,m,inv)) => End::moving(b,m,inv,self.target,other_axes),
                None => End::fixed(q,mul_mat(&turn,&other_axes),u,w),
            };
            Socket::torsion_stop(first,second,spring);
            return;
        }
        let sampled;
        let pivot = match self.stops.as_deref() {
            Some(&JointStops::Socket {axes,other_axes,reversed,socket}) => Some((axes,other_axes,reversed,socket,None)),
            Some(&JointStops::Hinge {axes,other_axes,reversed,ref drive,oscillator}) => {
                let motor = if !before { None } else if let Some(params) = oscillator {
                    sampled = drive.oscillating(params,time+h);
                    Some(&sampled)
                } else { Some(drive) };
                Some((axes,other_axes,reversed,Socket::hinge(drive),motor))
            }
            _ => None,
        };
        if let Some((axes,other_axes,reversed,socket,motor)) = pivot {
            use physics_socket::End;
            let first = End::moving(a,mass,inverse,self.offset,axes);
            let second = match other {
                Some((b,m,inv)) => End::moving(b,m,inv,self.target,other_axes),
                None => End::fixed(q,mul_mat(&turn,&other_axes),u,w),
            };
            if reversed { socket.solve_owned(second,first,h,motor); }
            else { socket.solve_owned(first,second,h,motor); }
            return;
        }
        let Some(&JointStops::Rod(ra,rb,[la,lb])) = self.stops.as_deref() else { return };
        let br = mul_mat(&turn,&rb);
        if len3(sub3(q,p))<1e-10 { return; }
        // Fixed ends pivot the entire rod. Free ends turn about their socket.
        let orient = |body:&mut crate::owned_part_poses::PartFrame, point, axis, angle| {
            let turn = axis_angle_matrix(axis,angle);
            body.position = add3(point,mul_mat_vec(&turn,sub3(body.position,point)));
            body.rotation = orthonormalize(mul_mat(&turn,&body.rotation));
        };
        if let Some((axis,angle)) = rod::cone_turn(sub3(p,q),&br,lb) {
            if let Some((b,_,_)) = &mut other { orient(b,q,axis,angle); }
            else {
                let next = add3(q,mul_mat_vec(&axis_angle_matrix(axis,-angle),sub3(p,q)));
                a.position = add3(a.position,sub3(next,p));
                p = next;
            }
        }
        if let Some((axis,angle)) = rod::cone_turn(sub3(q,p),&mul_mat(&a.rotation,&ra),la) {
            orient(a,p,axis,angle);
        }
        for second in [false,true] {
            let at = if second {p} else {q};
            let va = add3(a.linear,cross3(a.angular,sub3(at,inverse.center(a))));
            let vb = other.as_ref().map_or_else(||add3(u,cross3(w,sub3(at,q))),
                |(b,_,inv)|add3(b.linear,cross3(b.angular,sub3(at,inv.center(b)))));
            let (axis,speed) = if second {
                let basis = other.as_ref().map_or(br,|(b,_,_)|mul_mat(&b.rotation,&rb));
                let (axis,v) = rod::cone_rate(sub3(p,q),&basis,sub3(va,vb),lb);
                (scale3(axis,-1.),v)
            } else {
                rod::cone_rate(sub3(q,p),&mul_mat(&a.rotation,&ra),sub3(vb,va),la)
            };
            if speed<=1e-10 { continue; }
            Self::stop_rate(a,mass,inverse,&mut other,at,axis,speed);
        }
    }

    fn stop_rate(a:&mut crate::owned_part_poses::PartFrame, mass:f64, inverse:JointInertia<'_>,
        other:&mut Option<(&mut crate::owned_part_poses::PartFrame,f64,JointInertia<'_>)>,
        at:[f64;3],axis:[f64;3],speed:f64) {
        if speed==0. { return; }
        let response = |body:&crate::owned_part_poses::PartFrame,m:f64,inv:JointInertia<'_>| {
            let r = sub3(at,inv.center(body));
            let spin = inv.response(&body.rotation,cross3(r,axis));
            (1./m+dot3(axis,cross3(spin,r)),spin)
        };
        let (ia,sa) = response(a,mass,inverse);
        let (ib,sb) = other.as_ref().map_or((0.,[0.;3]),|(b,m,inv)|response(b,*m,*inv));
        let impulse = speed/(ia+ib);
        a.linear = add3(a.linear,scale3(axis,impulse/mass));
        a.angular = add3(a.angular,scale3(sa,impulse));
        if let Some((b,m,_)) = other {
            b.linear = sub3(b.linear,scale3(axis,impulse/ *m));
            b.angular = sub3(b.angular,scale3(sb,impulse));
        }
    }

    pub(crate) fn reach(&self, p: [f64;3], dt: f64) -> f64 {
        if self.torque_only() { return 0.; }
        let spin_speed = self.pivot.map_or(0., |(center,spin)|
            len3(cross3(spin,sub3(self.target,center))));
        let extension = match self.distance {
            Some(DistanceDrive::Spring {rest,limits,..}) => rest.max(limits.map_or(0.,|l| l.0)),
            Some(DistanceDrive::Rope {length,..} | DistanceDrive::Rod {length}) => length,
            Some(DistanceDrive::Line {..} | DistanceDrive::Plane {..}) | None => 0.,
        };
        (len3(sub3(self.target,p)) + len3(self.offset) + extension).min(self.speed*dt)
            + (len3(self.support)+spin_speed)*dt + len3(self.offset)
    }

    pub(crate) fn project(&self, pose: &crate::owned_part_poses::PartFrame,
        mass: f64, inverse: physics_angular::SpinInertia<'_>, center:[f64;3],
        h: f64, elapsed: f64, old: [f64;3], relax: f64)
        -> Result<([f64;3],[f64;3],[f64;3]), &'static str> {
        let (next,spin,_) = self.solve_point(pose,mass,inverse,center,h,elapsed,old,relax,None)?;
        let linear = if self.torque_only() {[0.;3]} else {scale3(sub3(next,old),1./mass)};
        Ok((next,linear,spin))
    }

    pub(crate) fn solve_point(&self, pose: &crate::owned_part_poses::PartFrame,
        mass: f64, inverse: physics_angular::SpinInertia<'_>, center:[f64;3],
        h: f64, elapsed: f64, old: [f64;3], relax: f64,
        other: Option<(&crate::owned_part_poses::PartFrame,f64,physics_angular::SpinInertia<'_>,[f64;3])>)
        -> Result<([f64;3],[f64;3],[f64;3]), &'static str> {
        if matches!(self.distance,Some(DistanceDrive::Plane {..})) ||
            matches!(self.stops.as_deref(),Some(JointStops::Rail {..})) {
            return Ok(([0.;3],[0.;3],[0.;3]));
        }
        let rot = &pose.rotation;
        if self.torque_only() {
            let (br,w,inv) = if let Some((b,_,inv,_)) = other {
                (b.rotation,b.angular,inv)
            } else if let Some((_,w)) = self.pivot {
                let rate = len3(w);
                (axis_angle_matrix(scale3(w,rate.recip()),rate*elapsed),w,([0.;3],None))
            } else { (IDENTITY_ROT,[0.;3],([0.;3],None)) };
            let spin = physics_angular::spin_response;
            let response = |j|add3(spin(rot,inverse,j),spin(&br,inv,j));
            let free = add3(sub3(w,pose.angular),response(old));
            let torque = match self.stops.as_deref() {
                Some(&JointStops::Torsion {axes,other_axes,spring}) =>
                    spring.impulse(mul_mat(rot,&axes),mul_mat(&br,&other_axes),free,h,response),
                Some(&JointStops::AnimationAngular {axes,other_axes,spring}) => {
                    let error = slider::rotation_error(&mul_mat(rot,&axes),&mul_mat(&br,&other_axes))
                        .map_or([0.;3],|(axis,angle)|scale3(axis,angle));
                    let delta = spring.delta(error,scale3(free,-1.),h);
                    let unit = [[1.,0.,0.],[0.,1.,0.],[0.,0.,1.]];
                    cap(geometry::assembly_inertia::solve(unit.map(response),delta)
                        .map_err(|_|"animation_inertia_invalid")?,spring.limit*h)
                }
                _ => unreachable!(),
            };
            let change = scale3(sub3(torque,old),relax);
            return Ok((add3(old,change),spin(rot,inverse,change),spin(&br,inv,change)));
        }
        // Attachment positions are origin-relative; point velocities and
        // impulse arms are relative to the translating mass center.
        // A centered LineForce measures separation between mass centers.
        // AlignPosition still measures the attachment error even when its
        // corrective impulse is applied at the center.
        let center_line = self.centered && matches!(self.distance, Some(DistanceDrive::Line { .. }));
        let offset = if center_line { center } else { self.offset };
        let arm = mul_mat_vec(rot,sub3(offset,center));
        let point = add3(pose.position,mul_mat_vec(rot,offset));
        let (goal,support,arm_b,inv_mass) = if let Some((b,m,_,center_b)) = other {
            let target = if center_line { center_b } else { self.target };
            let r = mul_mat_vec(&b.rotation,sub3(target,center_b));
            (add3(b.position,mul_mat_vec(&b.rotation,target)), add3(b.linear,cross3(b.angular,r)), r, 1./mass+1./m)
        } else if let Some((center,spin)) = self.pivot {
            // Average the rotating endpoint's velocity over this substep.
            // A rigid row then lands exactly on its next arc sample.
            let speed = len3(spin);
            let axis = scale3(spin,speed.recip());
            let offset = sub3(self.target,center);
            let rotate = |v,t| mul_mat_vec(&axis_angle_matrix(axis,speed*t),v);
            let arm = rotate(offset,elapsed);
            let goal = add3(add3(center,scale3(self.support,elapsed)),arm);
            let velocity = add3(self.support,scale3(sub3(rotate(arm,h),arm),h.recip()));
            (goal,velocity,[0.;3],1./mass)
        } else {
            (add3(self.target,scale3(self.support,elapsed)), self.support, [0.;3], 1./mass)
        };
        // Socket drift is corrected geometrically after flight. Feeding it
        // into the velocity solve would launch an initially offset pivot.
        let desired = if matches!(self.stops.as_deref(),Some(JointStops::Socket {..}|JointStops::Hinge {..})) {
            [0.;3]
        } else { cap(scale3(sub3(goal,point),self.gain.min(1./h)),self.speed) };
        let current = add3(pose.linear,cross3(pose.angular,arm));
        let delta = sub3(add3(desired,support),current);
        let turn = |rot: &[f64;9], inverse: physics_angular::SpinInertia<'_>, arm, impulse| {
            if self.centered { return [0.;3]; }
            physics_angular::spin_response(rot,inverse,cross3(arm,impulse))
        };
        let spin = |impulse| turn(rot,inverse,arm,impulse);
        let spin_b = |impulse| other.map_or([0.;3],|(b,_,inv,_)| turn(&b.rotation,inv,arm_b,impulse));
        let response = |impulse| add3(scale3(impulse,inv_mass),
            add3(cross3(spin(impulse),arm),cross3(spin_b(impulse),arm_b)));
        let unit = [[1.,0.,0.],[0.,1.,0.],[0.,0.,1.]];
        let next = if let Some(JointStops::AnimationLinear(spring)) = self.stops.as_deref() {
            let free = sub3(sub3(current,support),response(old));
            let delta = spring.delta(sub3(goal,point),free,h);
            let impulse = geometry::assembly_inertia::solve(unit.map(response),delta)
                .map_err(|_|"animation_response_invalid")?;
            add3(old,scale3(sub3(cap(impulse,spring.limit*h),old),relax))
        } else if let Some(DistanceDrive::Line {magnitude,inverse_cap}) = self.distance {
            // The impulse depends on geometry alone. Relaxing it like a
            // velocity correction would weaken groups of parallel forces.
            physics_line::Line::impulse(sub3(goal,point),magnitude,inverse_cap,h)
                .unwrap_or([0.;3])
        } else if let Some(distance) = self.distance {
            let separation = sub3(goal,point);
            let length = len3(separation);
            let axis = if length > 1e-6 { scale3(separation,length.recip()) } else { [0.,1.,0.] };
            let inverse = dot3(axis,response(axis));
            // Recover the rate before this row's accumulated impulse.
            // Implicit damping includes compliance at both attachment arms.
            let relative = add3(sub3(support,current),response(old));
            let rate = dot3(axis,relative);
            let radial = |target:f64| {
                let tangent = sub3(relative,scale3(axis,rate));
                rod::radial_rate(target,length,tangent,h).unwrap_or((target-length)/h)
            };
            if !(inverse>0.) { return Err("distance_response_invalid"); }
            let impulse = match distance {
                DistanceDrive::Line {..} => unreachable!("handled as a force"),
                DistanceDrive::Plane {..} => unreachable!("projected after integration"),
                DistanceDrive::Rod {length:target} => (rate-radial(target))/inverse,
                DistanceDrive::Spring {stiffness,damping,rest,limits} => {
                    let drag = damping + stiffness*h;
                    let force = (stiffness*(length-rest)+drag*rate)/(1.+h*drag*inverse);
                    if !force.is_finite() { return Err("spring_response_invalid"); }
                    let mut impulse = h*force.clamp(-self.force,self.force);
                    if let Some((min,max)) = limits {
                        let predicted = length+h*(rate-inverse*impulse);
                        impulse += (predicted-predicted.clamp(min,max))/(h*inverse);
                    }
                    impulse
                }
                DistanceDrive::Rope {length:max,restitution,winch} => {
                    let motor = winch.filter(|_| length>1e-10).map_or(0.,|w| {
                        let (desired,cap) = w.command(length,h);
                        ((rate-desired)/inverse).clamp(-cap,cap)
                    });
                    // The unilateral stop can pull harder than the winch,
                    // but never pushes a slack rope apart.
                    let outward = rate-inverse*motor;
                    let mut allowed = radial(max);
                    if length+1e-12>=max && outward>BOUNCE_VELOCITY_THRESHOLD {
                        allowed = allowed.min(-restitution*outward);
                    }
                    motor + (outward-allowed).max(0.)/inverse
                }
            };
            add3(old,scale3(sub3(scale3(axis,impulse),old),relax))
        } else if let Some((limits,axes,frame)) = self.axes {
            let basis = match frame {
                ForceFrame::Body => mul_mat(rot,&axes),
                ForceFrame::World => axes,
                ForceFrame::Reference => if let Some((b,_,_,_)) = other {
                    mul_mat(&b.rotation,&axes)
                } else if let Some((_,spin)) = self.pivot {
                    // Uncoupled axes are already in world space at receipt time.
                    let rate = len3(spin);
                    mul_mat(&axis_angle_matrix(scale3(spin,rate.recip()),rate*elapsed),&axes)
                } else { axes },
            };
            let inv = transpose_mat(&basis);
            let matrix = unit.map(|axis| mul_mat_vec(&inv,response(mul_mat_vec(&basis,axis))));
            let rhs = mul_mat_vec(&inv,add3(response(old),scale3(delta,relax)));
            let impulse = bounded_impulse(matrix,rhs,scale3(limits,h)).ok_or("alignment_response_invalid")?;
            mul_mat_vec(&basis,impulse)
        } else {
            let correction = if self.centered { scale3(delta,1./inv_mass) } else {
                geometry::assembly_inertia::solve(unit.map(response),delta)
                    .map_err(|_| "alignment_response_invalid")?
            };
            cap(add3(old,scale3(correction,relax)),self.force*h)
        };
        let change = sub3(next,old);
        Ok((next,spin(change),spin_b(change)))
    }
}

#[derive(Clone)]
pub(super) struct Position {
    pub frame: velocity::Frame,
    pub offset: [f64; 3],
    pub rotation: [f64; 9],
    pub target: [f64; 3],
    pub(super) fixed_arm: [f64; 3],
    centered: bool,
    gain: f64,
    speed: f64,
    force: f64,
    axes: Option<([f64; 3], i64)>,
}

pub(super) struct Push {
    first: ConstraintEndpoint,
    second: Option<ConstraintEndpoint>,
    p: [f64; 3],
    q: [f64; 3],
    impulse: [f64; 3],
}

impl Push {
    pub(super) fn preview(&self, mut visit: impl FnMut(usize, [f64; 3], [f64; 3])) {
        if let Some(i) = self.first.body() { visit(i, self.p, self.impulse); }
        if let Some(j) = self.second.as_ref().and_then(ConstraintEndpoint::body) {
            visit(j, self.q, scale3(self.impulse, -1.));
        }
    }

    pub(super) fn sweep_travel(&self, bodies: &[SimulatedAssembly], dt: f64, travel: &mut [Aabb3]) {
        for (endpoint, sign) in [(Some(&self.first), 1.), (self.second.as_ref(), -1.)] {
            if let Some(i) = endpoint.and_then(ConstraintEndpoint::body) {
                let delta = scale3(self.impulse, sign * dt / bodies[i].mass);
                travel[i] = travel[i].swept(delta);
            }
        }
    }

    pub(super) fn update(&mut self, previous: &mut [f64; 3]) {
        let old = std::mem::replace(previous, self.impulse);
        self.impulse = sub3(self.impulse, old);
    }

    pub(super) fn magnitude_squared(&self) -> f64 {
        dot3(self.impulse, self.impulse)
    }

    pub(super) fn measure(&self, bodies: &[SimulatedAssembly], i: usize, h: f64,
        sample: &mut loads::Sample, fixed_arm: [f64;3]) {
        let force = scale3(self.impulse, 1./h);
        let other = self.second.as_ref().and_then(ConstraintEndpoint::body);
        sample.record(force, cross3(sub3(self.p, bodies[i].center()), force), other.is_some());
        if let Some(j) = other {
            sample.other_torque = cross3(sub3(bodies[j].center(), self.q), force);
        } else if sample.fixed_reaction {
            sample.other_torque = cross3(force, fixed_arm);
        }
    }

    pub(super) fn apply(self, bodies: &mut [SimulatedAssembly]) {
        self.first.push(bodies, self.p, self.impulse);
        if let Some(second) = self.second {
            second.push(bodies, self.q, scale3(self.impulse, -1.));
        }
    }
}

impl Position {
    pub(super) fn bind_fixed_arm(&mut self, ctx: &world::WorldRef, part: &str) {
        if !self.centered {
            if let Some(offset) = geometry::center_from_pivot(ctx, part, self.target) {
                self.fixed_arm = offset.map(|v| -v);
            }
        }
    }

    pub(super) fn read(
        ctx: &world::WorldRef,
        id: &str,
        offset: [f64; 3],
        rotation: [f64; 9],
        att: Option<&str>,
        in_scope: &impl Fn(&str) -> bool,
    ) -> Option<Self> {
        let two = read_enum_val(ctx, id, "Mode").unwrap_or(1) == 1;
        let frame = velocity::Frame::read(
            ctx,
            id,
            rotation,
            att,
            in_scope,
            if two { 1 } else { 2 },
            velocity::ReferenceKind::Position,
        )?;
        let target = if two {
            read_attachment_world_frame(ctx, att?)?.0
        } else {
            read_vec3_prop(ctx, id, "Position").unwrap_or_default()
        };
        let rigid = read_bool(ctx, id, "RigidityEnabled") == Some(true);
        let axes = if !rigid && read_enum_val(ctx, id, "ForceLimitMode") == Some(1) {
            let relative = read_enum_val(ctx, id, "ForceRelativeTo").unwrap_or(2);
            let limits = read_vec3_allow_inf(ctx, id, "MaxAxesForce")
                .unwrap_or([10000.; 3])
                .map(|v| v.max(0.));
            if limits == [0.; 3] {
                return None;
            }
            Some((limits, relative))
        } else {
            None
        };
        let force = if rigid {
            f64::INFINITY
        } else {
            read_number_allow_inf(ctx, id, "MaxForce")
                .unwrap_or(10000.)
                .max(0.)
        };
        if axes.is_none() && force == 0. {
            return None;
        }
        Some(Self {
            frame,
            target,
            fixed_arm: [0.;3],
            offset,
            rotation,
            axes,
            force,
            centered: read_bool(ctx, id, "ApplyAtCenterOfMass") == Some(true),
            gain: if rigid {
                f64::INFINITY
            } else {
                read_number(ctx, id, "Responsiveness")
                    .unwrap_or(10.)
                    .clamp(1., 200.)
                    * 0.8
            },
            speed: if rigid {
                f64::INFINITY
            } else {
                read_number_allow_inf(ctx, id, "MaxVelocity")
                    .unwrap_or(f64::INFINITY)
                    .max(0.)
            },
        })
    }

    pub(super) fn impulse(&self, bodies: &[SimulatedAssembly], i: usize, h: f64) -> Option<Push> {
        self.project(bodies, i, h, [0.; 3], 1., None)
    }

    pub(super) fn project(
        &self,
        bodies: &[SimulatedAssembly],
        i: usize,
        h: f64,
        previous: [f64; 3],
        relaxation: f64,
        effective_mass: Option<&mut [f64; 9]>,
    ) -> Option<Push> {
        let j = self.frame.bound_body();
        if j == Some(i) {
            return None;
        }
        let first = ConstraintEndpoint::Assembly {
            asm_idx: i,
            local_pos: self.offset,
            local_rot: self.rotation,
        };
        let (start, rot, v, ..) = eval_endpoint(&first, bodies);
        let p = if self.centered {
            bodies[i].center()
        } else {
            start
        };
        let (goal, velocity, second, q) = if let Some(j) = j {
            let ep = ConstraintEndpoint::Assembly {
                asm_idx: j,
                local_pos: self.target,
                local_rot: IDENTITY_ROT,
            };
            let (goal, _, vel, ..) = eval_endpoint(&ep, bodies);
            let q = if self.centered {
                bodies[j].center()
            } else {
                goal
            };
            (goal, vel, self.frame.reaction_part().map(|_| ep), q)
        } else {
            (self.target, self.frame.support_velocity(), None, self.target)
        };
        let desired = cap(scale3(sub3(goal, start), self.gain.min(1. / h)), self.speed);
        let delta = add3(desired, sub3(velocity, v));
        let mut impulse = if self.centered {
            scale3(
                delta,
                1. / (1. / bodies[i].mass
                    + second
                        .as_ref()
                        .and_then(|e| e.body())
                        .map_or(0., |j| 1. / bodies[j].mass)),
            )
        } else {
            let unit = [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]];
            let response = || unit.map(|axis| {
                let dv = first.point_delta(bodies, p, axis);
                if let Some(other) = &second {
                    add3(dv, other.point_delta(bodies, q, axis))
                } else {
                    dv
                }
            });
            if let Some((limits, relative)) = self.axes {
                let basis = match relative {
                    0 => rot,
                    1 => self.frame.basis(&bodies[i].rot),
                    _ => IDENTITY_ROT,
                };
                let local = transpose_mat(&basis);
                let mut scratch = [0.; 9];
                let matrix = effective_mass.unwrap_or(&mut scratch);
                if *matrix == [0.; 9] {
                    let world = response();
                    for (row, axis) in matrix.chunks_exact_mut(3).zip(unit) {
                        let dv = geometry::assembly_inertia::multiply(world, mul_mat_vec(&basis, axis));
                        row.copy_from_slice(&mul_mat_vec(&local, dv));
                    }
                }
                let response = std::array::from_fn(|i| std::array::from_fn(|j| matrix[3 * i + j]));
                let old = mul_mat_vec(&local, previous);
                let rhs = add3(
                    geometry::assembly_inertia::multiply(response, old),
                    scale3(mul_mat_vec(&local, delta), relaxation),
                );
                let limited = bounded_impulse(response, rhs, scale3(limits, h))?;
                return Some(Push {
                    first,
                    second,
                    p,
                    q,
                    impulse: mul_mat_vec(&basis, limited),
                });
            } else if let Some(matrix) = effective_mass {
                // Rotations and lever arms are constant for the substep.
                // Reuse the row's otherwise unused basis for the inverse.
                if *matrix == [0.; 9] {
                    let response = response();
                    let mut inverse = [0.; 9];
                    for (row, axis) in inverse.chunks_exact_mut(3).zip(unit) {
                        row.copy_from_slice(&geometry::assembly_inertia::solve(response, axis).ok()?);
                    }
                    *matrix = inverse;
                }
                mul_mat_vec(matrix, delta)
            } else {
                geometry::assembly_inertia::solve(response(), delta).ok()?
            }
        };
        impulse = add3(previous, scale3(impulse, relaxation));
        if let Some((limits, relative)) = self.axes {
            let basis = match relative {
                0 => rot,
                1 => self.frame.basis(&bodies[i].rot),
                _ => IDENTITY_ROT,
            };
            let mut local = mul_mat_vec(&transpose_mat(&basis), impulse);
            for (v, limit) in local.iter_mut().zip(limits) {
                *v = v.clamp(-limit * h, limit * h);
            }
            impulse = mul_mat_vec(&basis, local);
        } else {
            impulse = cap(impulse, self.force * h);
        }
        Some(Push {
            first,
            second,
            p,
            q,
            impulse,
        })
    }
}

// An off-center impulse couples the axes through angular velocity. When
// one axis saturates, the others must solve for the remaining point speed.
// Search the faces crossed by the unconstrained solution (depth <= 3).
pub(super) fn bounded_impulse(
    response: [[f64; 3]; 3],
    rhs: [f64; 3],
    limits: [f64; 3],
) -> Option<[f64; 3]> {
    if response[0][1] == 0. && response[0][2] == 0. && response[1][2] == 0. {
        return Some(std::array::from_fn(|i| {
            (rhs[i] / response[i][i]).clamp(-limits[i], limits[i])
        }));
    }
    let free = geometry::assembly_inertia::solve(response, rhs).ok()?;
    let mut best = None;
    let mut cost = f64::INFINITY;
    for i in 0..3 {
        if free[i].abs() <= limits[i] {
            continue;
        }
        let fixed = limits[i].copysign(free[i]);
        let mut reduced = response;
        let mut remaining = sub3(rhs, scale3(response[i], fixed));
        let mut bounds = limits;
        for row in &mut reduced {
            row[i] = 0.;
        }
        reduced[i] = [0.; 3];
        reduced[i][i] = 1.;
        remaining[i] = fixed;
        bounds[i] = f64::INFINITY;
        let mut trial = bounded_impulse(reduced, remaining, bounds)?;
        trial[i] = fixed;
        let error = sub3(trial, free);
        let value = dot3(error, geometry::assembly_inertia::multiply(response, error));
        if best.is_none() || value < cost {
            cost = value;
            best = Some(trial);
        }
        if limits[i] == 0. {
            return Some(trial);
        }
    }
    Some(best.unwrap_or(free))
}

#[test]
fn bounded_point_impulses_leave_error_only_against_active_limits() {
    let response = [[5., -3., 1.], [-3., 6., 2.], [1., 2., 4.]];
    for limits in [[1., 2., 3.], [0., 1., f64::INFINITY], [1., 0., 0.]] {
        for x in -3..=3 {
            for y in -3..=3 {
                for z in -3..=3 {
                    let rhs = [x as f64 * 5., y as f64 * 7., z as f64 * 4.];
                    let impulse = bounded_impulse(response, rhs, limits).unwrap();
                    let error = sub3(rhs, geometry::assembly_inertia::multiply(response, impulse));
                    for i in 0..3 {
                        assert!(impulse[i].abs() <= limits[i] + 1e-9);
                        if error[i].abs() > 1e-9 {
                            assert!((impulse[i] - limits[i].copysign(error[i])).abs() < 1e-9);
                        }
                    }
                }
            }
        }
    }
}

pub(super) fn cap(v: [f64; 3], max: f64) -> [f64; 3] {
    let n = len3(v);
    if n > max {
        scale3(v, max / n)
    } else {
        v
    }
}
