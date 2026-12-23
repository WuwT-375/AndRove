//! Local normal-pressure model. The explicit evaluator and the solver use the
//! same surface loads, including the velocity due to spin.
use super::*;
use crate::rust_host::values;
type V = [f64; 3];
const ZERO: V = [0.; 3];

use geometry::fluid_surface::received_skin;
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Air {
    wind: V,
    density: f64,
    gust: f64,
}
#[derive(Default)]
struct Load {
    force: V,
    torque: V,
    moment: V,
    weight: f64,
}
impl Load {
    fn center(&self) -> V {
        if self.weight > 0. {
            scale3(self.moment, 1. / self.weight)
        } else {
            ZERO
        }
    }
    fn sample(
        &mut self,
        ctx: &world::WorldRef,
        id: &str,
        air: &Air,
        shape: u8,
        half: V,
        rot: [f64; 9],
        offset: V,
        v: V,
        w: V,
    ) {
        let flow = sub3(v, air.wind);
        if shape == 1 && geometry::assembly_inertia::is_mesh(ctx, id) {
            let load = if let Some(surface) = geometry::fluid_surface::Surface::air(&ctx.borrow(), id, half) {
                Self::surface::<true>(
                    surface.triangles.iter().map(|tri| surface.triangle(tri)),
                    air.density,
                    &rot,
                    offset,
                    flow,
                    w,
                )
            } else {
                received_skin(&ctx.borrow(),id,scale3(half,2.)).and_then(|skin|
                    Self::owned_surface(skin.faces.as_deref()?,air.density,&rot,offset,flow,w))
            };
            if let Some(load) = load {
                self.force = add3(self.force, load.force);
                self.torque = add3(self.torque, load.torque);
                self.moment = add3(self.moment, load.moment);
                self.weight += load.weight;
                return;
            }
        }
        self.primitive(air.density,shape,half,rot,offset,flow,w);
    }

    fn primitive(&mut self,density:f64,shape:u8,half:V,rot:[f64;9],offset:V,flow:V,w:V) {
        if shape == 5 {
            let (r,h) = geometry::part_mass_properties::capsule_dimensions(scale3(half,2.));
            let velocity = add3(flow,cross3(w,offset));
            if half[0] == r && half[2] == r {
                let axis = normalize3(col1(&rot));
                let turn = cross3(w,axis);
                let lateral = sub3(velocity,scale3(axis,dot3(velocity,axis)));
                let q = 0.5*density;
                if h>0. {
                    self.barrel(q,h,r,axis,offset,lateral,turn);
                }
                for side in [-1.,1.] {
                    self.hemisphere(q,r,scale3(axis,side),add3(offset,scale3(axis,side*h)),
                        add3(velocity,scale3(turn,side*h)));
                }
            } else {
                self.stretched_capsule(density,half,h,r,rot,offset,velocity,w);
            }
            return;
        }
        if matches!(shape, 3 | 4) {
            let local_flow = add3(flow, cross3(w, offset));
            poly::visit_faces(shape, rot, half, |normal, face| {
                self.face(density, normal, face, offset, local_flow, w);
            });
            return;
        }
        if shape == 2 {
            let axis = col0(&rot);
            let length = len3(axis);
            if length > 0. {
                self.cylinder(
                    density,
                    half,
                    scale3(axis, length.recip()),
                    offset,
                    add3(flow, cross3(w, offset)),
                    w,
                );
            }
            return;
        }
        if shape == 0 {
            // Spin about the sphere's own center is tangent everywhere.
            // Welded spheres still move with the assembly's angular velocity.
            let velocity = add3(flow, cross3(w, offset));
            let speed = len3(velocity);
            if speed <= 0. {
                return;
            }
            let r = half[0].min(half[1]).min(half[2]);
            // Integrate q*cos² over the leading hemisphere. The resultant
            // is 3/4 of the pressure weight and acts through the center.
            let weight = density * std::f64::consts::FRAC_PI_3 * (r * speed).powi(2);
            let force = scale3(velocity, -0.75 * weight / speed);
            self.force = add3(self.force, force);
            self.torque = add3(self.torque, cross3(offset, force));
            self.moment = add3(self.moment, sub3(scale3(offset, weight), scale3(force, r)));
            self.weight += weight;
            return;
        }
        if w != ZERO {
            let local_flow = add3(flow, cross3(w, offset));
            poly::visit_faces(1, rot, half, |normal, face| {
                self.face(density, normal, face, offset, local_flow, w);
            });
            return;
        }
        // Uniform speed: exactly one face per moving axis is windward.
        // The force passes through the part center, even on a welded offset.
        let axes = [col0(&rot), col1(&rot), [rot[2], rot[5], rot[8]]];
        for (i, axis) in axes.into_iter().enumerate() {
            let speed = dot3(flow, axis);
            if speed == 0. {
                continue;
            }
            let area = 4. * half[(i + 1) % 3] * half[(i + 2) % 3];
            let weight = 0.5 * density * area * speed * speed;
            let normal = scale3(axis, speed.signum());
            let force = scale3(normal, -weight);
            let center = add3(offset, scale3(normal, half[i]));
            self.force = add3(self.force, force);
            self.torque = add3(self.torque, cross3(offset, force));
            self.moment = add3(self.moment, scale3(center, weight));
            self.weight += weight;
        }
    }

    fn owned_surface(faces:&[[V;3]], density:f64, rot:&[f64;9], offset:V, flow:V, spin:V) -> Option<Self> {
        Self::surface::<false>(faces.iter().copied().map(Some), density, rot, offset, flow, spin)
    }

    // Work in part space. Clipped hulls have outward normals, whereas
    // editable surfaces can have either winding. Accumulate both directions
    // in one pass when needed, then select by signed volume.
    fn surface<const BOTH: bool>(
        triangles: impl ExactSizeIterator<Item=Option<[V;3]>>,
        density:f64, rot:&[f64;9], offset:V, flow:V, spin:V,
    ) -> Option<Self> {
        if triangles.len() > crate::rust_host::editable::MAX_AIR_TRIANGLES {
            return None;
        }
        let inv=transpose_mat(rot);
        let flow=mul_mat_vec(&inv,add3(flow,cross3(spin,offset)));
        let spin=mul_mat_vec(&inv,spin);
        let offset=mul_mat_vec(&inv,offset);
        let mut loads=[Self::default(),Self::default()];
        let mut volume=0.;
        for tri in triangles {
            let face=tri?;
            let [a,b,c]=face;
            let cross=cross3(sub3(b,a),sub3(c,a));
            volume+=dot3(a,cross);
            if spin==ZERO {
                // Constant pressure acts through the triangle centroid.
                let incoming=dot3(flow,cross);
                if incoming==0. || (!BOTH && incoming<0.) {continue;}
                let load=&mut loads[usize::from(incoming<0.)];
                let factor=0.25*density*incoming*incoming/dot3(cross,cross);
                let force=scale3(cross,-incoming.signum()*factor);
                let center=add3(offset,scale3(add3(a,add3(b,c)),1./3.));
                load.force=add3(load.force,force);
                load.torque=add3(load.torque,cross3(center,force));
                let weight=factor*len3(cross);
                load.weight+=weight;
                load.moment=add3(load.moment,scale3(center,weight));
            } else {
                let area=len3(cross);
                if area>0. {
                    let normal=scale3(cross,area.recip());
                    loads[0].face(density,normal,&face,offset,flow,spin);
                    if BOTH {
                        loads[1].face(density,scale3(normal,-1.),&face,offset,flow,spin);
                    }
                }
            }
        }
        if !volume.is_finite() || volume==0. || (!BOTH && volume<0.) {return None;}
        let [positive,negative]=loads;
        let mut load=if volume>0. {positive} else {negative};
        load.force=mul_mat_vec(rot,load.force);
        load.torque=mul_mat_vec(rot,load.torque);
        load.moment=mul_mat_vec(rot,load.moment);
        Some(load)
    }


    fn face(&mut self, density: f64, normal: V, face: &[V], offset: V, flow: V, spin: V) {
        // Normal speed is affine across a flat face. Clip at zero speed
        // first; a tumbling face can be partly in the lee.
        let base = dot3(flow, normal);
        let slope = cross3(normal, spin);
        let speed = |p| base + dot3(slope, p);
        let mut polygon = [(ZERO, 0.); 5];
        let mut n = 0;
        let mut a = face[face.len() - 1];
        let mut u = speed(a);
        for &b in face {
            let v = speed(b);
            if (u > 0.) != (v > 0.) {
                polygon[n] = (add3(a, scale3(sub3(b, a), u / (u - v))), 0.);
                n += 1;
            }
            if v > 0. {
                polygon[n] = (b, v);
                n += 1;
            }
            a = b;
            u = v;
        }
        if n < 3 {
            return;
        }
        let mut weight = 0.;
        let mut moment = ZERO;
        let (p, x) = polygon[0];
        for pair in polygon[1..n].windows(2) {
            let [(q, y), (r, z)] = [pair[0], pair[1]];
            let twice_area = dot3(normal, cross3(sub3(q, p), sub3(r, p))).abs();
            // Exact barycentric integrals of speed² and position*speed².
            let sum = x + y + z;
            let square = x * x + y * y + z * z + x * y + y * z + z * x;
            let scale = density * twice_area / 24.;
            weight += scale * square;
            for (point, s) in [(p, x), (q, y), (r, z)] {
                moment = add3(moment, scale3(point, scale * (square + s * (sum + s)) / 5.));
            }
        }
        moment = add3(moment, scale3(offset, weight));
        self.force = sub3(self.force, scale3(normal, weight));
        self.torque = add3(self.torque, cross3(normal, moment));
        self.moment = add3(self.moment, moment);
        self.weight += weight;
    }

    fn cylinder(&mut self, density: f64, half: V, axis: V, offset: V, velocity: V, spin: V) {
        use std::f64::consts::PI;
        let h = half[0];
        let r = half[1].min(half[2]);
        let q = 0.5 * density;
        let axial = dot3(velocity, axis);
        let lateral = sub3(velocity, scale3(axis, axial));
        let turn = cross3(spin, axis);
        let rate = len3(turn);

        // Across the two disks the normal speed is axial + sweep*x,
        // x in [-1,1]. Its sign selects which end receives pressure.
        let sweep = rate * r;
        let weight = q * r * r * PI * (axial * axial + 0.25 * sweep * sweep);
        if weight > 0. {
            let gradient = if rate > 0. {
                scale3(turn, -r / rate)
            } else {
                ZERO
            };
            let moment = 0.5 * q * r * r * PI * axial * sweep;
            let (signed, signed_moment) = if axial.abs() >= sweep {
                (axial.signum() * weight, axial.signum() * moment)
            } else {
                // Subtract twice the negative-speed segment. These are
                // integrals of x^0..x^3 times the unit disk chord.
                let x = -axial / sweep;
                let y = (1. - x * x).max(0.).sqrt();
                let angle = x.asin() + PI / 2.;
                let i0 = angle + x * y;
                let i1 = -2. * y.powi(3) / 3.;
                let i2 = (angle - x * y * (1. - 2. * x * x)) / 4.;
                let i3 = i1 + 2. * y.powi(5) / 5.;
                let segment = |a, b, c| {
                    2. * q
                        * r
                        * r
                        * (axial * axial * a + 2. * axial * sweep * b + sweep * sweep * c)
                };
                (weight - segment(i0, i1, i2), moment - segment(i1, i2, i3))
            };
            let force = scale3(axis, -signed);
            self.force = add3(self.force, force);
            self.torque = add3(
                self.torque,
                add3(
                    cross3(offset, force),
                    scale3(cross3(axis, gradient), signed_moment),
                ),
            );
            self.moment = add3(
                self.moment,
                add3(
                    scale3(offset, weight),
                    add3(scale3(axis, h * signed), scale3(gradient, moment)),
                ),
            );
            self.weight += weight;
        }

        self.barrel(q,h,r,axis,offset,lateral,turn);
    }

    // Intersect the windward hemisphere with the outward end of the
    // capsule. In their common plane the illuminated arc has angle beta.
    // Integrate cos² over that arc and the perpendicular latitude bands.
    fn hemisphere(&mut self, q:f64, r:f64, axis:V, center:V, velocity:V) {
        use std::f64::consts::PI;
        let speed = len3(velocity);
        if speed == 0. { return; }
        let e = scale3(velocity,speed.recip());
        let c = dot3(e,axis).clamp(-1.,1.);
        let transverse = sub3(axis,scale3(e,c));
        let s = len3(transverse);
        let beta = s.atan2(-c);
        let scale = q*(r*speed).powi(2);
        let weight = scale*(2./3.)*(beta+s*c).max(0.);
        let force = scale3(add3(scale3(e,(1.+c).powi(2)*(2.-c)),
            scale3(transverse,s*s)), -scale*PI/8.);
        self.force = add3(self.force,force);
        self.torque = add3(self.torque,cross3(center,force));
        self.moment = add3(self.moment,sub3(scale3(center,weight),scale3(force,r)));
        self.weight += weight;
    }

    // Anisotropic scaling changes both the surface normal and area. Work
    // in the local frame; the cofactor of the scale supplies both at once.
    fn stretched_capsule(&mut self,density:f64,half:V,h:f64,r:f64,rot:[f64;9],offset:V,velocity:V,spin:V) {
        use std::f64::consts::TAU;
        let inv = transpose_mat(&rot);
        let velocity = mul_mat_vec(&inv,velocity);
        let spin = mul_mat_vec(&inv,spin);
        if velocity == ZERO && spin == ZERO { return; }
        let [x,_,z] = half;
        let mut load = Load::default();
        let mut sample = |p:V, area:V, weight:f64| {
            let speed = dot3(add3(velocity,cross3(spin,p)),area);
            if speed <= 0. {return;}
            let len = len3(area);
            let pressure = weight*speed*speed/len;
            let force = scale3(area,-pressure/len);
            load.force = add3(load.force,force);
            load.torque = add3(load.torque,cross3(p,force));
            load.moment = add3(load.moment,scale3(p,pressure));
            load.weight += pressure;
        };
        const N:usize = 48;
        let q = 0.5*density*TAU/N as f64;
        for i in 0..N {
            let (s,c) = (TAU*(i as f64+0.5)/N as f64).sin_cos();
            let side = [z*c,0.,x*s];
            if h>0. {
                // Normal velocity is affine along each barrel generator.
                // Split at reversal; two Gauss points integrate the cubic moment.
                let p = [x*c,0.,z*s];
                let base = dot3(add3(velocity,cross3(spin,p)),side);
                let slope = dot3(cross3(spin,[0.,1.,0.]),side);
                let (lo,hi) = if slope>0. {((-base/slope).max(-h),h)}
                    else if slope<0. {(-h,(-base/slope).min(h))} else {(-h,h)};
                if hi>lo {
                    let mid = (hi+lo)*0.5;
                    let width = (hi-lo)*0.5;
                    let d = width/3_f64.sqrt();
                    for y in [mid-d,mid+d] { sample([p[0],y,p[2]],side,q*width); }
                }
            }
            // Latitude quadrature from equator to pole on each end.
            for (radial,axial,weight) in cap_nodes() {
                for sign in [-1.,1.] {
                    sample([x*c*radial,sign*(h+r*axial),z*s*radial],
                        [r*side[0]*radial,sign*x*z*axial,r*side[2]*radial],q*weight);
                }
            }
        }
        let force = mul_mat_vec(&rot,load.force);
        self.force = add3(self.force,force);
        self.torque = add3(self.torque,add3(mul_mat_vec(&rot,load.torque),cross3(offset,force)));
        self.moment = add3(self.moment,add3(mul_mat_vec(&rot,load.moment),scale3(offset,load.weight)));
        self.weight += load.weight;
    }

    fn barrel(&mut self,q:f64,h:f64,r:f64,axis:V,offset:V,lateral:V,turn:V) {
        use std::f64::consts::PI;
        let rate = len3(turn);
        // Integrate the leading semicircle analytically at each axial
        // station. Axial spin is tangent to both the barrel and caps.
        let mut strip = |at: f64, width: f64| {
            let speed = add3(lateral, scale3(turn, at));
            let magnitude = len3(speed);
            if magnitude == 0. {
                return;
            }
            let arm = add3(offset, scale3(axis, at));
            let force = scale3(speed, -q * r * width * magnitude * 4. / 3.);
            let weight = q * r * width * magnitude * magnitude * PI / 2.;
            self.force = add3(self.force, force);
            self.torque = add3(self.torque, cross3(arm, force));
            self.moment = add3(self.moment, sub3(scale3(arm, weight), scale3(force, r)));
            self.weight += weight;
        };
        if rate == 0. {
            strip(0., 2. * h);
            return;
        }
        // Split at minimum crossflow to resolve reversals during tumbling.
        let split = (-dot3(lateral, turn) / (rate * rate)).clamp(-h, h);
        for (a, b) in [(-h, split), (split, h)] {
            if b <= a {
                continue;
            }
            let mid = (a + b) * 0.5;
            let span = (b - a) * 0.5;
            let d = span * 0.7745966692414834;
            strip(mid - d, span * 5. / 9.);
            strip(mid, span * 8. / 9.);
            strip(mid + d, span * 5. / 9.);
        }
    }
}
fn cap_nodes() -> &'static [(f64,f64,f64);8] {
    static NODES: std::sync::OnceLock<[(f64,f64,f64);8]> = std::sync::OnceLock::new();
    NODES.get_or_init(||std::array::from_fn(|i| {
        let (t,w) = [(0.1834346424956498,0.362683783378362),
            (0.525532409916329,0.3137066458778873),
            (0.7966664774136267,0.2223810344533745),
            (0.9602898564975363,0.1012285362903763)][i/2];
        let scale = std::f64::consts::FRAC_PI_4;
        let (axial,radial) = (scale*if i%2==0 {1.-t} else {1.+t}).sin_cos();
        (radial,axial,scale*w*radial)
    }))
}

impl Air {
    pub(super) fn drives_resting(&self) -> bool {
        self.gust > 0. || non_zero_vec3(self.wind)
    }

    pub(crate) fn relative_speed(lua: &Lua, ctx: &world::WorldRef, target: &str, pos: V) -> Option<f64> {
        let root = joint_graph::container(ctx,target,false).ok()??;
        let local = Self::read(ctx,&root).at(pos,time(lua, ctx, Some(&root)));
        let mut node = Some(target.to_owned());
        while let Some(id) = node {
            if world::is_a(ctx,&id,"BasePart") {
                let flow = sub3(local.wind, air_point_velocity(ctx, &id, pos));
                return Some(len3(flow));
            }
            if id == root { break; }
            node = ctx.borrow().nodes.live_parent(&id);
        }
        Some(len3(local.wind))
    }
    fn read(ctx: &world::WorldRef, root: &str) -> Self {
        // WorldModels have independent bodies, but the atmosphere is a
        // Workspace setting shared with FluidForceSensor:EvaluateAsync.
        let w = ctx.borrow();
        let workspace = w.services.get("Workspace").map_or(root, String::as_str);
        Self::read_settings(ctx, workspace)
    }
    fn read_settings(ctx: &world::WorldRef, root: &str) -> Self {
        let wind = read_vec3_prop(ctx, root, "GlobalWind").unwrap_or_default();
        Self::new(wind,read_number(ctx,root,"AirDensity").unwrap_or(0.0012),
            read_number(ctx,root,"AirTurbulenceIntensity").unwrap_or_default())
    }
    pub(crate) fn new(wind:V,density:f64,intensity:f64) -> Self {
        let intensity = intensity.clamp(0., 1.);
        let gust = if intensity == 0. {
            0.
        } else if non_zero_vec3(wind) {
            len3(wind) * intensity
        } else {
            (intensity * 3.).exp_m1()
        };
        Self {
            wind,
            gust,
            density: density.max(0.),
        }
    }
    pub(super) fn simulation(ctx: &world::WorldRef, root: &str) -> Option<Self> {
        let w = ctx.borrow();
        let workspace = w.services.get("Workspace").map_or(root, String::as_str);
        let mode = world::get_property(ctx, workspace, "FluidForces").ok()?;
        if crate::rust_host::client_data::enum_code("FluidForces", &mode) != Some(1) {
            return None;
        }
        let air = Self::read_settings(ctx, workspace);
        (air.density > 0.).then_some(air)
    }
    // Smooth deterministic local field. A time-based sample keeps the results
    // independent of body enumeration, sensor reads and substep subdivision.
    fn at(mut self, pos: V, t: f64) -> Self {
        if pos[1] > 0. {
            self.density *= (-20f64.ln() * pos[1] / 100000.).exp();
        }
        if self.gust > 0. {
            for i in 0..3 {
                let a = pos[(i + 1) % 3] * 0.043 + t * (1.1 + i as f64 * 0.17);
                let b = pos[(i + 2) % 3] * 0.091 - t * (1.8 + i as f64 * 0.11);
                self.wind[i] += self.gust * (0.65 * a.sin() + 0.35 * b.cos());
            }
        }
        self
    }
    pub(crate) fn apply_owned(&self,body:&mut crate::owned_part_poses::PartFrame,
        size:V,shape:u8,mass:f64,inertia:crate::owned_part_dynamics::JointInertia<'_>,
        mesh:Option<&geometry::FixedGeometry>,h:f64,t:f64) {
        let air = self.at(body.position,t);
        let flow = sub3(body.linear,air.wind);
        if flow==ZERO && body.angular==ZERO { return; }
        // Faces are defined about the part origin, but their velocities
        // and torque arms are measured from the moving center of mass.
        let offset = inertia.wedge.map_or(ZERO,|w|scale3(mul_mat_vec(&body.rotation,w.0),-1.));
        // The shared hull cache already bounds this surface to 16,384 faces.
        let load = mesh.and_then(|geometry| {
            Load::owned_surface(geometry.water_faces()?,air.density,&body.rotation,offset,flow,body.angular)
        }).unwrap_or_else(|| {
            let mut load = Load::default();
            load.primitive(air.density,shape,scale3(size,0.5),body.rotation,offset,flow,body.angular);
            load
        });
        if !(load.weight>0. && load.weight.is_finite()) { return; }
        let dv = scale3(load.force,h/mass);
        let dw = inertia.response(&body.rotation,scale3(load.torque,h));
        let power = dot3(flow,load.force)+dot3(body.angular,load.torque);
        if let Some(factor) = Self::factor(&load,dv,dw,power) {
            body.linear = add3(body.linear, scale3(dv, factor));
            body.angular = add3(body.angular, scale3(dw, factor));
        }
    }

    pub(super) fn apply(
        &self,
        ctx: &world::WorldRef,
        body: &mut SimulatedAssembly,
        h: f64,
        t: f64,
    ) {
        if let Some((dv, dw)) = self.velocity_change(ctx, body, h, t, None) {
            body.lin_vel = add3(body.lin_vel, dv);
            body.ang_vel = add3(body.ang_vel, dw);
        }
    }

    pub(super) fn preview(&self, ctx: &world::WorldRef, body: &mut SimulatedAssembly,
        gravity: f64, h: f64, t: f64, load: &mut AppliedLoad) -> Option<(V,V)> {
        let saved = (body.lin_vel, body.ang_vel);
        (body.lin_vel, body.ang_vel) = load.free_velocity(body, gravity, h);
        let change = self.velocity_change(ctx, body, h, t, Some(load));
        (body.lin_vel, body.ang_vel) = saved;
        change
    }

    fn velocity_change(&self, ctx: &world::WorldRef, body: &mut SimulatedAssembly,
        h: f64, t: f64, preview: Option<&mut AppliedLoad>) -> Option<(V, V)> {
        if body.air_disabled { return None; }
        // A translating wedge or mesh can reach the air pass before any other
        // rotation code has initialized its offset center of mass.
        if body.inertia.is_none()
            && (matches!(body.shape, 3 | 4)
                || geometry::assembly_inertia::is_mesh(ctx, &body.root_id))
        {
            body.ensure_inertia(ctx);
        }
        if self.gust == 0.
            && !non_zero_vec3(sub3(body.lin_vel, self.wind))
            && !non_zero_vec3(body.ang_vel)
        {
            return None;
        }
        let mut load = Load::default();
        let mut wind_power = 0.;
        let mut enabled = false;
        let center = body.center();
        for p in body.parts() {
            if read_bool(ctx, p.id, "EnableFluidForces") == Some(false) {
                continue;
            }
            enabled = true;
            let (pos, rot) = compose_frame(body.pos, body.rot, *p.rel_pos, *p.rel_rot);
            let air = self.at(pos, t);
            let previous = load.force;
            load.sample(
                ctx,
                p.id,
                &air,
                p.shape,
                p.half_size,
                rot,
                sub3(pos, center),
                body.lin_vel,
                body.ang_vel,
            );
            wind_power += dot3(air.wind, sub3(load.force, previous));
        }
        // A zero load alone is insufficient: an enabled surface may just
        // be between gusts. Only skip later substeps if every part opted out.
        body.air_disabled = !enabled;
        if !(load.weight > 0. && load.weight.is_finite()) {
            return None;
        }
        let dv = scale3(load.force, h / body.mass);
        let dw = if !non_zero_vec3(load.torque) {
            ZERO
        } else {
            body.ensure_inertia(ctx);
            body.spin(scale3(load.torque, h))
        };
        // Bound the combined impulse by the work relative to each member's
        // local air. A gust can drive rotation even when the net force is zero.
        let power = dot3(body.lin_vel, load.force) + dot3(body.ang_vel, load.torque) - wind_power;
        let factor = Self::factor(&load,dv,dw,power)?;
        // The adaptive clock needs the work-limited loads, not raw pressure.
        if let Some(total) = preview {
            total.force = add3(total.force, scale3(load.force, factor));
            total.torque = add3(total.torque, scale3(load.torque, factor));
        }
        Some((scale3(dv, factor), scale3(dw, factor)))
    }

    fn factor(load:&Load,dv:V,dw:V,power:f64) -> Option<f64> {
        let response = dot3(dv, load.force) + dot3(dw, load.torque);
        if power < 0. && response > 0. && response.is_finite() {
            Some((-power / response).min(1.))
        } else {
            None
        }
    }
}
#[derive(Default)]
pub(super) struct Watch {
    current: Option<Air>,
    cursor: Option<(u64, u64)>,
    header: Option<world::HeaderMark>,
}
impl Watch {
    pub(super) fn present(&self) -> bool {
        self.current.is_some()
    }
    pub(super) fn published(&mut self, w: &world::World) {
        if self.present() {
            self.cursor = Some(w.nodes.sync_cursor());
        }
    }
}
pub(super) fn wake(
    ctx: &world::WorldRef,
    state: &mut LocalPhysicsState,
    root: &str,
    excluded: Option<&str>,
) {
    let wind = Air::simulation(ctx, root).filter(Air::drives_resting);
    let changed = state.wind.current != wind;
    state.wind.current = wind;
    if wind.is_none() {
        return;
    }
    let w = ctx.borrow();
    let mut consider = |id: &str| {
        if excluded != Some(id)
            && w.nodes.server_owned(id) == Some(false)
            && !state.active_roots.contains(id)
            && w.nodes.is_live(id)
            && world::is_a(ctx, id, "BasePart")
            && in_world_root(&w, id, root)
            && read_bool(ctx, id, "Anchored") == Some(false)
            && read_bool(ctx, id, "EnableFluidForces") != Some(false)
        {
            state.active_roots.insert(id.to_owned());
        }
    };
    if changed
        || state.wind.header.is_none_or(|mark| subtrees_need_scan(&w, mark, false, &mut consider))
        || !state
            .wind
            .cursor
            .is_some_and(|cursor| w.nodes.physics_changes_with_pose_since(cursor, |id, _| consider(id)))
    {
        for node in w
            .nodes
            .materialized_values()
            .filter(|n| !n.server_owned && !n.destroyed)
        {
            consider(&node.id);
        }
    }
    state.wind.header = Some(w.nodes.header_mark());
    state.wind.published(&w);
}
fn time(lua: &Lua, ctx: &world::WorldRef, root: Option<&str>) -> f64 {
    let Some(local) = lua.app_data_ref::<LocalPhysicsRef>() else { return 0. };
    let Ok(state) = local.0.try_borrow() else { return 0. };
    let w = ctx.borrow();
    if state.world_uid != w.uid { return 0. }
    if let Some(model) = root.filter(|id| w.nodes.class_name(id) == Some("WorldModel")) {
        return state.model_times.get(model).copied().unwrap_or_default();
    }
    state.workspace_time
}
fn evaluate(
    lua: &Lua,
    ctx: &world::WorldRef,
    id: &str,
    args: MultiValue,
) -> mlua::Result<MultiValue> {
    let part = ctx
        .borrow()
        .nodes
        .live_parent(id)
        .filter(|p| world::is_a(ctx, p, "BasePart"))
        .ok_or_else(|| err("FluidForceSensor must be attached to a BasePart"))?;
    let half = scale3(
        read_part_size(ctx, &part).ok_or_else(|| err("Missing part size"))?,
        0.5,
    );
    let vector = |i: usize| {
        let Some(Value::Vector(v)) = args.get(i) else { return Err(err("Expected a Vector3 velocity")); };
        let xyz = [v.x(),v.y(),v.z()];
        if !xyz.iter().all(|x| x.is_finite()) { return Err(err("Expected a finite velocity")); }
        Ok(xyz.map(f64::from))
    };
    let velocity = vector(0)?;
    let spin = vector(1)?;
    let Some(frame @ Value::UserData(ud)) = args.get(2) else { return Err(err("Expected a CFrame")); };
    let cf = crate::rust_host::cframe::userdata_value(ud).map_err(|_| err("Expected a CFrame"))?;
    let (pos, rot) = if cf.rotation_known {
        if !cf.position.iter().chain(cf.rotation.iter()).all(|n| n.is_finite()) {
            return Err(err("Expected a finite frame"));
        }
        (cf.position, cf.rotation)
    } else {
        parse_cframe_json(&values::to_json(lua, frame)?).ok_or_else(|| err("Expected a finite frame"))?
    };
    let ws = ctx
        .borrow()
        .services
        .get("Workspace")
        .cloned()
        .ok_or_else(|| err("No Workspace"))?;
    // Explicit poses still have a valid air field when the parent chain
    // is streaming. Use workspace time as for an unparented part.
    let root = joint_graph::sensor_root(ctx, &part)?;
    // The requested velocity, pressure arm and torque refer to the pose
    // origin. Live assembly samples instead use their mass center.
    let mut load = Load::default();
    load.sample(
        ctx,
        &part,
        &Air::read_settings(ctx, &ws).at(pos, time(lua, ctx, root.as_deref())),
        geometry::simulation_shape(&ctx.borrow(), &part),
        half,
        rot,
        ZERO,
        velocity,
        spin,
    );
    let mut out = MultiValue::new();
    for v in [load.force, load.torque, load.center()] {
        out.push_back(Value::Vector(mlua::Vector::new(v[0] as f32,v[1] as f32,v[2] as f32)));
    }
    Ok(out)
}
fn vec_json(v: V) -> Json {
    json!({"$vector3":v.map(|x|x as f32)})
}

const FLUID: &[&str] = &[
    "Force",
    "Torque",
    "CenterOfPressure",
    "BuoyancyForce",
    "BuoyancyTorque",
];
const WEATHER: &[&str] = &["AirDensity", "RelativeWindVelocity"];

fn evaluator(lua: &Lua, ctx: &world::WorldRef, _: &str, _: &str) -> mlua::Result<Option<Value>> {
    const KEY: &str = "Rove.FluidForceEvaluate";
    if let Some(f) = lua.named_registry_value::<Option<mlua::Function>>(KEY)? {
        return Ok(Some(Value::Function(f)));
    }
    let weak = Rc::downgrade(ctx);
    let sample = lua.create_function(move |lua, mut args: MultiValue| {
        let ctx = weak.upgrade().ok_or_else(|| err("world was released"))?;
        let id = args
            .pop_front()
            .and_then(|v| world::instance_id_in(&v, &ctx))
            .filter(|id| world::is_a(&ctx, id, "FluidForceSensor"))
            .ok_or_else(|| err("expected FluidForceSensor"))?;
        evaluate(lua, &ctx, &id, args)
    })?;
    // Snapshot the requested load before suspending. No part or world borrow
    // crosses the scheduler boundary, and errors surface at the call site.
    let factory = lua
        .load(
            r#"return function(sample)
                local canYield, wait = coroutine.isyieldable, task and task.wait
                return function(self, ...)
                    local force, torque, center = sample(self, ...)
                    if wait and canYield() then wait() end
                    return force, torque, center
                end
            end"#,
        ).set_name("=[C]")
        .eval::<mlua::Function>()?;
    let f = factory.call::<mlua::Function>(sample)?;
    lua.set_named_registry_value(KEY, &f)?;
    Ok(Some(Value::Function(f)))
}

pub(super) fn install(ctx: &world::WorldRef) {
    world::register_class_keyed_getter(ctx, "FluidForceSensor", "EvaluateAsync", evaluator);
    for (class, keys) in [
        ("FluidForceSensor", FLUID),
        ("AtmosphereSensor", WEATHER),
        ("PhysicsActivitySensor", &["Active"][..]),
    ] {
        world::register_method(ctx, class, "Sense", |lua, ctx, id, _| {
            update(lua, ctx, id)?;
            Ok(MultiValue::new())
        });
        for &key in keys {
            world::register_class_keyed_getter(ctx, class, key, |lua, ctx, id, key| {
                update(lua, ctx, id)?;
                let v = world::get_property(ctx, id, key).ok().or_else(|| {
                    world::constructor_default(ctx.borrow().nodes.class_name(id)?, key)
                        .ok()
                        .map(|x| x.0)
                });
                v.map(|v| values::from_json(lua, &v)).transpose()
            });
        }
    }
}
fn activity(lua: &Lua, ctx: &world::WorldRef, id: &str, root: &str) -> bool {
    let pos = read_vec3_prop(ctx, id, "Position").unwrap_or_default();
    let size = read_vec3_prop(ctx, id, "Size").unwrap_or_default();
    let bounds = Aabb3::from_center_extents(pos, scale3(size.map(f64::abs), 0.5));
    let region = geometry::PosedPrimitive {
        position: pos, rotation: IDENTITY_ROT, size: size.map(f64::abs), shape: 1,
    };
    let Some(state) = lua.app_data_ref::<LocalPhysicsRef>() else {
        return false;
    };
    let scan = workspace_scan(ctx, &state.0, root);
    // Start with moving candidates so idle scenes need no graph walk.
    // Only the root may have received the latest local velocity; any
    // member of that body can be inside the probe.
    let mut pins = WakePins::default();
    if let Some(scene) = state.0.borrow().scene.as_ref().filter(|scene|
        scene.topology.get() == joint_graph::Graph::topology_mark(ctx))
    {
        pins.cached = Some((scan.clone(), scene.clone()));
    }
    let moving = |part: &str| ["AssemblyLinearVelocity", "AssemblyAngularVelocity"]
        .iter().any(|key| read_vec3_prop(ctx, part, key).is_some_and(non_zero_vec3));
    let graph = std::cell::OnceCell::new();
    let mut seen = HashSet::default();
    let mut members = Vec::new();
    scan.parts.iter().any(|p| {
        let id = p.as_ref();
        let received = ctx.borrow().nodes.server_owned(id) == Some(true);
        if (!received && seen.contains(id)) || read_bool(ctx,id,"Anchored") != Some(false) || !moving(id) {
            return false;
        }
        // As in GetVelocityAtPosition, a received part owns its observation.
        // The visited set only covers the local members' shared motion.
        if received {
            if activity_overlap(ctx,id,&bounds,&region,&mut pins) { return true; }
            if seen.contains(id) { return false; }
        }
        let graph = graph.get_or_init(|| joint_graph::Graph::build(ctx,joint_graph::Scope::Rigid).ok());
        if let Some(g) = graph.as_ref().filter(|g| g.incident.contains_key(id)) {
            if g.connected_into(id, &mut seen, &mut members).is_ok() && !members.is_empty() {
                let local = |part: &&str| ctx.borrow().nodes.server_owned(part) == Some(false);
                let mut parts = std::iter::once(id).chain(members.iter().copied()).filter(local).peekable();
                if parts.peek().is_none() { return false; }
                let source = choose_assembly_root(ctx,id,&members);
                if !moving(&source) || !pins.free(ctx,&source) { return false; }
                return parts.any(|part| activity_overlap(ctx,part,&bounds,&region,&mut pins));
            }
        }
        !received && activity_overlap(ctx,id,&bounds,&region,&mut pins)
    })
}

fn activity_overlap(ctx: &world::WorldRef, id: &str, bounds: &Aabb3,
    region: &geometry::PosedPrimitive, pins: &mut WakePins) -> bool {
    let Some((position, rotation)) = read_part_frame(ctx, id) else { return false };
    let Some(size) = read_part_size(ctx, id) else { return false };
    let extent = world_extents(&rotation, scale3(size, 0.5));
    if !bounds.overlaps(&Aabb3::from_center_extents(position, extent), 0.) || !pins.free(ctx, id) {
        return false;
    }
    // Zero axes describe a point, line or plane, not a bounds-only query.
    // Common axis-aligned boxes still need no second test.
    let w = ctx.borrow();
    if geometry::moving_mesh(&w, id) {
        return geometry::FixedGeometry::load(ctx, id)
            .and_then(|mesh| mesh.overlaps(region)).unwrap_or(true);
    }
    let shape = geometry::simulation_shape(&w, id);
    if precise::oriented(shape, &rotation) == 1 { return true; }
    geometry::primitives_overlap(region, &geometry::PosedPrimitive {
        position, rotation, size, shape: shape.into(),
    }).unwrap_or(true)
}

fn air_motion(ctx: &world::WorldRef, part: &str) -> (V, V) {
    (read_vec3_prop(ctx,part,"AssemblyLinearVelocity").unwrap_or_default(),
     read_vec3_prop(ctx,part,"AssemblyAngularVelocity").unwrap_or_default())
}

fn air_point_velocity(ctx: &world::WorldRef, part: &str, pos: V) -> V {
    geometry::velocity_at_point(ctx, part, pos).unwrap_or_else(|_| {
        // A partial snapshot can still supply linear motion without a
        // complete mass report or both velocity fields.
        let members = geometry::mass_assembly_members(ctx, part).unwrap_or_default();
        let root = (!members.is_empty()).then(|| geometry::mass_assembly_root(ctx, &members, part).ok())
            .flatten();
        let root = root.as_deref().unwrap_or(part);
        let source = if ctx.borrow().nodes.server_owned(part) == Some(true) { part } else { root };
        let (v, w) = air_motion(ctx, source);
        if w == ZERO { return v; }
        let center = geometry::assembly_center_for_members(ctx,part,&members)
            .or_else(|| read_part_frame(ctx,root).map(|frame| frame.0))
            .unwrap_or(pos);
        add3(v,cross3(w,sub3(pos,center)))
    })
}

fn update(lua: &Lua, ctx: &world::WorldRef, id: &str) -> mlua::Result<()> {
    let root = joint_graph::sensor_root(ctx, id)?;
    let at = time(lua, ctx, root.as_deref());
    // A workspaceSettings patch can change the air field without a node
    // write or a clock tick, including between two reads of one sensor.
    let stamp = (at, ctx.borrow().snapshot.workspace_revision);
    if SensorHistory::<(f64, u64)>::get(lua, ctx, id) == Some(stamp) {
        return Ok(());
    }
    if read_enum_val(ctx, id, "UpdateType") == Some(1) {
        return Ok(());
    }
    #[cfg(test)]
    SAMPLES.with(|n| n.set(n.get()+1));
    let class = ctx
        .borrow()
        .nodes
        .class_name(id)
        .unwrap_or_default()
        .to_owned();
    let mut next = Vec::new();
    if class == "PhysicsActivitySensor" {
        // A sensor outside any world senses nothing and keeps what it read
        // last: a fresh one reads Active true (read on a real 0.751 client,
        // 23 Dec 2026).
        if let Some(root) = root.as_deref() {
            next.push(("Active", json!(activity(lua, ctx, id, root))));
        }
    } else {
        let part = ctx.borrow().nodes.live_parent(id);
        let mut load = Load::default();
        let mut relative = ZERO;
        let mut density = 0.;
        let mut buoyancy = ZERO;
        let mut torque = ZERO;
        if let (Some(part), Some(root)) = (part.filter(|p| world::is_a(ctx, p, "BasePart")), root) {
            if class == "AtmosphereSensor" {
                let pos = read_part_frame(ctx, &part).unwrap_or_default().0;
                let local = Air::read(ctx, &root).at(pos, at);
                density = local.density;
                relative = sub3(local.wind, air_point_velocity(ctx, &part, pos));
            } else if class == "FluidForceSensor" {
                let terrain = ctx
                    .borrow()
                    .nodes
                    .class_ids("Terrain")
                    .into_iter()
                    .filter(|t| {
                        ctx.borrow().nodes.live_parent_str(t).as_deref() == Some(root.as_str())
                            && physics_water::exerts_force(ctx, t)
                    }).filter_map(|id|ctx.borrow().nodes.shared_id(&id)).collect::<Vec<_>>();
                let air = Air::simulation(ctx, &root);
                // Still publish zero loads below to clear previous readings.
                if air.is_some() || !terrain.is_empty() {
                    let members = joint_graph::Graph::build(ctx, joint_graph::Scope::Rigid)?
                        .connected(&part, true)?;
                    // Local members share one root motion. Received members
                    // carry their own observations, independent of which
                    // member hosts the sensor. Resolve the root only if used.
                    let source = std::cell::OnceCell::new();
                    let root_part = || source.get_or_init(||
                        geometry::mass_assembly_root(ctx, &members, &part).ok()
                    ).as_deref().unwrap_or(&part);
                    let local_motion = std::cell::OnceCell::new();
                    // Missing received mass must not put the torque origin
                    // at a different location for every sensor in the weld.
                    let center = geometry::assembly_center_for_members(ctx, &part, &members)
                        .or_else(|| read_part_frame(ctx, root_part()).map(|frame| frame.0))
                        .unwrap_or_default();
                    let gravity = if !terrain.is_empty() { read_gravity(ctx, &root) } else { 0. };
                    for p in std::iter::once(&part).chain(&members) {
                        let aerodynamic = air.filter(|_| read_bool(ctx, p, "EnableFluidForces") != Some(false));
                        if aerodynamic.is_none() && terrain.is_empty() { continue; }
                        let (Some((pos, rot)), Some(size)) =
                            (read_part_frame(ctx, p), read_part_size(ctx, p))
                        else {
                            continue;
                        };
                        let half = scale3(size, 0.5);
                        let shape = geometry::simulation_shape(&ctx.borrow(), p);
                        if let Some(air) = aerodynamic {
                            let local = air.at(pos, at);
                            let (v, w) = if members.is_empty() || ctx.borrow().nodes.server_owned(p) == Some(true) {
                                air_motion(ctx, p)
                            } else {
                                *local_motion.get_or_init(|| air_motion(ctx, root_part()))
                            };
                            load.sample(ctx, p, &local, shape, half, rot, sub3(pos, center), v, w);
                        }
                        if !terrain.is_empty() {
                            let wet=physics_water::pool_sample(ctx,&terrain,p,shape,pos,&rot,half,None).1;
                            if wet.fraction > 0. {
                                let force = [
                                    0.,
                                    gravity
                                        * wet.fraction
                                        * geometry::part_mass_properties::volume(ctx, p, size),
                                    0.,
                                ];
                                buoyancy = add3(buoyancy, force);
                                torque = add3(torque, cross3(sub3(wet.center, center), force));
                            }
                        }
                    }
                }
            }
        }
        if class == "AtmosphereSensor" {
            next.push(("AirDensity", json!(density)));
            next.push(("RelativeWindVelocity", vec_json(relative)));
        } else {
            for (&key, v) in
                FLUID
                    .iter()
                    .zip([load.force, load.torque, load.center(), buoyancy, torque])
            {
                next.push((key, vec_json(v)));
            }
        }
    }
    let mut changed = Vec::new();
    for (key, value) in next {
        let old = world::get_property(ctx, id, key)
            .ok()
            .or_else(|| world::constructor_default(&class, key).ok().map(|x| x.0));
        // Constructor vectors use integer JSON components, while computed
        // vectors use floats. Compare the output the script actually sees.
        let unchanged = old.as_ref().is_some_and(|prior| {
            if prior == &value {
                return true;
            }
            if let (Some(a), Some(b)) = (prior.as_f64(), value.as_f64()) {
                return a as f32 == b as f32;
            }
            if let (Some(a), Some(b)) = (parse_vec3_any(Some(prior)), parse_vec3_any(Some(&value)))
            {
                return a.map(|x| x as f32) == b.map(|x| x as f32);
            }
            false
        });
        if !unchanged {
            world::set_engine_property(ctx, id, key, value, None)?;
            changed.push(key);
        }
    }
    SensorHistory::record(lua, ctx, id, stamp);
    if !changed.is_empty() {
        for key in changed {
            if !ctx.borrow().nodes.is_live(id) {
                return Ok(());
            }
            world::emit_property_changed_direct(lua, ctx, id, key)?;
        }
        if ctx.borrow().nodes.is_live(id) {
            signals::fire(lua, ctx, id, "OnSensorOutputChanged", MultiValue::new())?;
        }
    }
    Ok(())
}

#[cfg(test)]
thread_local! {
    static SAMPLES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
mod checks {
    use super::*;
    #[test]
    fn sensors_clear_and_recover_across_unresolved_world_ancestry() {
        let (lua, ctx, _) = tests::setup_world(vec![
            json!({"id":"carrier","class_name":"Folder","name":"Carrier","parent":"ws"})
        ]);
        lua.load(r#"
            workspace.GlobalWind = Vector3.xAxis * 7
            workspace.Gravity = 100
            workspace.Terrain:FillBlock(CFrame.new(2,22,2), Vector3.one*16, Enum.Material.Water)
            local p = Instance.new("Part", workspace.Carrier)
            p.Position = Vector3.new(2,22,2)
            p.Size = Vector3.one*2
            local force = Instance.new("FluidForceSensor", p)
            local wet = Instance.new("BuoyancySensor", p)
            local air = Instance.new("AtmosphereSensor", p)
            local activity = Instance.new("PhysicsActivitySensor", workspace.Carrier)
            local foot = Instance.new("Part", workspace.Carrier)
            foot.Position = Vector3.new(40, 3, 0)
            local ground = Instance.new("ControllerPartSensor", foot)
            ground.SearchDistance = 6
            function checkGround(connected)
                ground:Sense()
                assert(ground.SensedPart == (connected and workspace.Baseplate or nil))
            end
            function evaluateLoad()
                return force:EvaluateAsync(Vector3.xAxis*20, Vector3.zero, CFrame.identity)
            end
            local baseline = table.pack(evaluateLoad())
            function checkLoad()
                local load = table.pack(evaluateLoad())
                assert(load.n == 3 and load[1].Magnitude > 0)
                for i = 1, 3 do assert(load[i] == baseline[i]) end
            end
            function checkWorld(connected)
                force:Sense()
                air:Sense()
                activity:Sense()
                assert(wet.FullySubmerged == connected)
                assert(math.abs(force.BuoyancyForce.Y - (connected and 800 or 0)) < .01)
                assert(air.RelativeWindVelocity.X == (connected and 7 or 0))
                if not connected then assert(not activity.Active) end
                checkGround(connected)
                checkLoad()
            end
            checkWorld(true)
        "#).exec().unwrap();
        let parent = |id: &str| {
            ctx.borrow_mut().nodes.get_mut("carrier").unwrap().parent = Some(id.into());
        };
        parent("streaming");
        assert!(joint_graph::container(&ctx, "carrier", false).is_err());
        lua.load("checkWorld(false)").exec().unwrap();
        parent("ws");
        lua.load("checkWorld(true)").exec().unwrap();
        ctx.borrow_mut().nodes.get_mut("carrier").unwrap().destroyed = true;
        lua.load("checkWorld(false)").exec().unwrap();
        ctx.borrow_mut().nodes.get_mut("carrier").unwrap().destroyed = false;
        lua.load("checkWorld(true)").exec().unwrap();
        parent("carrier");
        for call in ["checkWorld(false)", "checkGround(false)", "checkLoad()"] {
            assert!(lua.load(call).exec().unwrap_err().to_string().contains("cycle"));
        }
    }

    #[test]
    fn sensor_banks_reuse_unchanged_readings_and_refresh_after_edits() {
        let (lua, ctx, _) = tests::setup_world(Vec::new());
        ensure_state(&lua).borrow_mut().ensure_world(&ctx);
        lua.load(r#"
            local p=Instance.new("Part",workspace)
            p.Anchored=true
            p.Position=Vector3.new(2,22,2)
            local bank={}
            for i=1,24 do
                bank[i]={Instance.new("AtmosphereSensor",p),Instance.new("BuoyancySensor",p)}
            end
            function readBank(wind,wet)
                for _,pair in bank do
                    assert(pair[1].RelativeWindVelocity.X==wind)
                    assert(pair[2].FullySubmerged==wet)
                end
            end
            readBank(0,false)
            readBank(0,false)
        "#).exec().unwrap();
        SAMPLES.with(|n| n.set(0));
        buoyancy_sensor::PROBES.with(|n| n.set(0));
        lua.load("for i=1,32 do readBank(0,false) end").exec().unwrap();
        assert_eq!((SAMPLES.with(|n| n.get()), buoyancy_sensor::PROBES.with(|n| n.get())), (0,0));
        lua.load(r#"
            workspace.GlobalWind=Vector3.xAxis*7
            workspace.Terrain:FillBlock(CFrame.new(2,22,2),Vector3.one*16,Enum.Material.Water)
            readBank(7,true)
            workspace.Terrain:Clear()
            readBank(7,false)
        "#).exec().unwrap();
    }

    #[test]
    fn alternating_environment_sensors_keep_time_and_terrain_current() {
        let (lua, ctx, _) = tests::setup_world(Vec::new());
        ensure_state(&lua).borrow_mut().ensure_world(&ctx);
        lua.load(r#"
            local p=Instance.new("Part",workspace)
            p.Anchored=true
            p.Position=Vector3.new(2,22,2)
            workspace.AirTurbulenceIntensity=.8
            a=Instance.new("AtmosphereSensor",p)
            f=Instance.new("FluidForceSensor",p)
            s=Instance.new("PhysicsActivitySensor",workspace)
            b=Instance.new("BuoyancySensor",p)
            c=Instance.new("BuoyancySensor",p)
            function read()
                local wind=a.RelativeWindVelocity
                local force=f.BuoyancyForce
                local active=s.Active
                assert(not b.FullySubmerged and not c.FullySubmerged)
                return wind
            end
            read()
            wind=read()
        "#).exec().unwrap();
        SAMPLES.with(|n| n.set(0));
        buoyancy_sensor::PROBES.with(|n| n.set(0));
        lua.load("for i=1,32 do assert(read()==wind) end").exec().unwrap();
        assert_eq!((SAMPLES.with(|n| n.get()), buoyancy_sensor::PROBES.with(|n| n.get())), (0,0));
        ensure_state(&lua).borrow_mut().workspace_time += 1.;
        lua.load(r#"
            assert(a.RelativeWindVelocity~=wind,"stale wind")
            workspace.Terrain:FillBlock(CFrame.new(2,22,2),Vector3.new(12,12,12),Enum.Material.Water)
            assert(b.FullySubmerged and c.FullySubmerged)
            assert(f.BuoyancyForce.Y>0)
            workspace.Terrain:Clear()
            assert(not b.FullySubmerged and not c.FullySubmerged)
            assert(f.BuoyancyForce.Y==0)
        "#).exec().unwrap();
    }
    #[test]
    fn activity_point_line_and_plane_use_actual_geometry() {
        let (lua, _, _) = tests::setup_world(vec![]);
        lua.load(r#"
            local v = Vector3.new
            local s = Instance.new("PhysicsActivitySensor", workspace)
            local p = Instance.new("Part", workspace)
            p.Size = Vector3.one * 10
            p.Shape = Enum.PartType.Ball
            p.Position = v(0,30,0)
            p.AssemblyLinearVelocity = Vector3.xAxis
            for _, size in {Vector3.zero, v(2,0,0), v(2,2,0)} do
                s.Size = size
                s.Position = v(4,34,4)
                assert(not s.Active, "empty ball corner " .. tostring(size))
                s.Position = v(0,30,0)
                assert(s.Active, "ball interior")
            end
            s.Size = v(12,0,0)
            s.Position = v(0,34,0)
            assert(s.Active, "segment crosses sphere with both ends outside")
            p.Shape = Enum.PartType.Block
            local tool = Instance.new("Part",workspace)
            tool.Size = v(6,12,6)
            tool.Position = p.Position
            local ring = game:GetService("GeometryService"):SubtractAsync(p,{tool})[1]
            p:Destroy()
            tool:Destroy()
            ring.Parent = workspace
            ring.Anchored = false
            ring.AssemblyAngularVelocity = Vector3.yAxis
            s.Position = v(0,30,0)
            s.Size = Vector3.zero
            assert(not s.Active, "point inside hole")
            s.Size = v(12,0,0)
            assert(s.Active, "line through rim")
        "#).exec().unwrap();
    }

    #[test]
    fn activity_distinguishes_moving_solids_from_empty_bounds() {
        let (lua, _, _) = tests::setup_world(vec![]);
        lua.load(r#"
            local v=Vector3.new
            local s=Instance.new("PhysicsActivitySensor",workspace)
            s.Size=Vector3.one*.5
            local p=Instance.new("Part",workspace)
            p.Size=Vector3.one*10
            p.Shape=Enum.PartType.Ball
            p.Position=v(0,30,0)
            p.AssemblyLinearVelocity=v(1,0,0)
            s.Position=v(4,34,4)
            assert(not s.Active,"empty ball corner")
            s.Position=v(4,30,0)
            assert(s.Active,"ball interior")
            p.Shape=Enum.PartType.Block
            p.Size=v(16,1,1)
            p.CFrame=CFrame.new(0,30,0)*CFrame.Angles(0,math.pi/4,0)
            p.AssemblyAngularVelocity=v(0,1,0)
            s.Position=v(4,30,4)
            assert(not s.Active,"outside diagonal beam")
            s.Position=v(4,30,-4)
            assert(s.Active,"inside diagonal beam")
            p.CFrame=CFrame.new(0,30,0)
            p.Size=v(16,8,16)
            local tool=Instance.new("Part",workspace)
            tool.Size=v(8,12,8)
            tool.Position=p.Position
            local ring=game:GetService("GeometryService"):SubtractAsync(p,{tool})[1]
            p:Destroy()
            tool:Destroy()
            ring.Parent=workspace
            ring.Anchored=false
            ring.AssemblyAngularVelocity=v(0,3,0)
            s.Position=v(0,30,0)
            assert(not s.Active,"open channel")
            s.Position=v(6,30,0)
            assert(s.Active,"solid rim")
        "#).exec().unwrap();
    }

    #[test]
    fn partial_rotating_weld_uses_root_origin_until_mass_arrives() {
        let (lua,ctx,_) = tests::setup_world(vec![json!({
            "id":"hub","class_name":"Part","name":"Hub","parent":"ws",
            "received_creation_complete":true,"properties":{
                "Anchored":false,"Massless":false,"RootPriority":20,"Size":{"$vector3":[4,2,2]},
                "Shape":{"$enum":{"type":"PartType","value":1}},
                "CFrame":{"$cframe":{"position":[5,20,0],"rotation":[1,0,0,0,1,0,0,0,1]}},
                "AssemblyLinearVelocity":{"$vector3":[4,0,0]},
                "AssemblyAngularVelocity":{"$vector3":[0,2,0]}
            }
        })]);
        lua.load(r#"
            local hub=workspace.Hub
            local tip=Instance.new("Part",workspace)
            tip.Name="WindTip"
            tip.Size=hub.Size
            tip.Position=Vector3.new(25,20,0)
            local link=Instance.new("WeldConstraint",tip)
            link.Part0,link.Part1=hub,tip
            local wind=Instance.new("AtmosphereSensor",tip)
            assert(tip.AssemblyRootPart==hub)
            assert(wind.RelativeWindVelocity==Vector3.new(-4,0,40),tostring(wind.RelativeWindVelocity))
        "#).exec().unwrap();
        let tip = ctx.borrow().nodes.class_ids("Part").into_iter()
            .find(|id| world::get_property(&ctx,id,"Name").unwrap()=="WindTip").unwrap();
        assert_eq!(air_point_velocity(&ctx,&tip,[27.,20.,0.]), [4.,0.,-44.]);
        lua.load(r#"
            local hub,tip=workspace.Hub,workspace.WindTip
            local wind=tip:FindFirstChildOfClass("AtmosphereSensor")
            hub.CustomPhysicalProperties=PhysicalProperties.new(.7,.3,.5)
            tip.CustomPhysicalProperties=hub.CustomPhysicalProperties
            assert(wind.RelativeWindVelocity==Vector3.new(-4,0,20))
            assert(wind.RelativeWindVelocity==-tip:GetVelocityAtPosition(tip.Position))
        "#).exec().unwrap();
    }

    #[test]
    fn mixed_weld_loads_sum_each_members_observed_motion() {
        let (lua,ctx,_) = tests::setup_world(vec![json!({
            "id":"hub","class_name":"Part","name":"Hub","parent":"ws",
            "received_creation_complete":true,"properties":{
                "Anchored":false,"Massless":false,"RootPriority":0,"Size":{"$vector3":[4,2,2]},
                "Material":{"$enum":{"type":"Material","value":256}},
                "Shape":{"$enum":{"type":"PartType","value":1}},
                "CFrame":{"$cframe":{"position":[0,20,0],"rotation":[1,0,0,0,1,0,0,0,1]}},
                "AssemblyLinearVelocity":{"$vector3":[4,0,0]},
                "AssemblyAngularVelocity":{"$vector3":[0,0,0]}
            }
        })]);
        world::set_engine_property(&ctx,"ws","FluidForces",
            json!({"$enum":{"type":"FluidForces","value":1}}),None).unwrap();
        lua.load(r#"
            local hub=workspace.Hub
            local tip=Instance.new("Part",workspace)
            tip.Size=hub.Size
            tip.Position=Vector3.new(20,20,0)
            tip.RootPriority=40
            tip.AssemblyLinearVelocity=Vector3.zAxis*8
            local a=Instance.new("FluidForceSensor",hub)
            local b=Instance.new("FluidForceSensor",tip)
            local fa,fb=a.Force,b.Force
            assert(fa.X<0 and fb.Z<0)
            local link=Instance.new("WeldConstraint",tip)
            link.Part0,link.Part1=hub,tip
            assert(tip.AssemblyRootPart==tip)
            assert(hub:GetVelocityAtPosition(hub.Position)==Vector3.xAxis*4)
            assert(tip:GetVelocityAtPosition(tip.Position)==Vector3.zAxis*8)
            assert((a.Torque-b.Torque).Magnitude<1e-5,"different torque origins without mass")
            assert((a.Force-fa-fb).Magnitude<1e-5 and (b.Force-fa-fb).Magnitude<1e-5)
            hub.CustomPhysicalProperties=PhysicalProperties.new(0.7,0.3,0.5)
            tip.CustomPhysicalProperties=hub.CustomPhysicalProperties
            assert(math.abs(tip.AssemblyCenterOfMass.X-10)<1e-4)
            for _,sensor in {a,b} do
                assert((sensor.Force-fa-fb).Magnitude<1e-5,tostring(sensor.Force))
                assert(math.abs(sensor.Torque.Y+10*fb.Z)<1e-4,tostring(sensor.Torque))
            end
            tip.EnableFluidForces=false
            assert((a.Force-fa).Magnitude<1e-5 and (b.Force-fa).Magnitude<1e-5)
        "#).exec().unwrap();
    }

    #[test]
    fn activity_keeps_received_observations_separate_from_local_weld_motion() {
        let (lua,ctx,_) = tests::setup_world(vec![json!({
            "id":"hub","class_name":"Part","name":"Hub","parent":"ws",
            "received_creation_complete":true,"properties":{
                "Anchored":false,"Massless":false,"RootPriority":20,"Size":{"$vector3":[4,2,2]},
                "CFrame":{"$cframe":{"position":[0,20,0],"rotation":[1,0,0,0,1,0,0,0,1]}},
                "AssemblyLinearVelocity":{"$vector3":[4,0,0]},
                "AssemblyAngularVelocity":{"$vector3":[0,0,0]}
            }
        })]);
        assert_eq!(ctx.borrow().nodes.server_owned("hub"),Some(true));
        lua.load(r#"
            local hub=workspace.Hub
            local tip=Instance.new("Part",workspace)
            tip.Position=Vector3.new(30,20,0)
            local link=Instance.new("WeldConstraint",tip)
            link.Part0,link.Part1=hub,tip
            probe=Instance.new("PhysicsActivitySensor",workspace)
            probe.Size=Vector3.one*2
            probe.Position=tip.Position
            assert(tip.AssemblyRootPart==hub and tip:GetVelocityAtPosition(tip.Position).X==4)
            assert(probe.Active,"moving received root did not reach local member")
            tip.RootPriority=40
            assert(tip.AssemblyRootPart==tip and tip:GetVelocityAtPosition(tip.Position)==Vector3.zero)
            assert(not probe.Active,"stationary local root inherited received motion")
            probe.Position=Vector3.new(0,20,0)
            assert(probe.Active,"lost received motion")
            tip.AssemblyLinearVelocity=Vector3.yAxis*8
            assert(probe.Active)
            probe.Position=tip.Position
            assert(probe.Active)
            link.Enabled=false
            assert(probe.Active)
            link.Enabled=true
            probe.Position=Vector3.new(0,20,0)
        "#).exec().unwrap();
        world::set_engine_property(&ctx,"hub","AssemblyLinearVelocity",vec_json(ZERO),None).unwrap();
        lua.load("assert(not probe.Active, 'local motion leaked into stationary received part')").exec().unwrap();
    }

    #[test]
    fn activity_resolves_remote_root_velocity_without_stale_member_motion() {
        let (lua, ctx, _) = tests::setup_world(vec![]);
        lua.load(r#"
            hub=Instance.new("Part",workspace)
            hub.Name="Hub"
            hub.RootPriority=30
            hub.Position=Vector3.new(0,20,0)
            tip=Instance.new("Part",workspace)
            tip.Name="Tip"
            tip.Position=Vector3.new(30,20,0)
            weld=Instance.new("WeldConstraint",hub)
            weld.Part0,weld.Part1=hub,tip
            probe=Instance.new("PhysicsActivitySensor",workspace)
            probe.Position=tip.Position
            probe.Size=Vector3.one*2
            assert(not probe.Active)
        "#).exec().unwrap();
        let write = |name:&str, key:&str, velocity:V| {
            let id = ctx.borrow().nodes.class_ids("Part").into_iter()
                .find(|id| world::get_property(&ctx,id,"Name").unwrap()==name).unwrap();
            world::set_engine_property(&ctx,&id,key,vec_json(velocity),None).unwrap();
        };
        for key in ["AssemblyLinearVelocity","AssemblyAngularVelocity"] {
            write("Hub",key,[0.,3.,0.]);
            lua.load("assert(probe.Active, 'moving root outside probe')").exec().unwrap();
            write("Hub",key,ZERO);
            write("Tip",key,[1.,0.,0.]);
            lua.load("assert(not probe.Active, 'stale tip velocity')").exec().unwrap();
            write("Tip",key,ZERO);
        }
    }

    #[test]
    fn activity_tracks_welded_anchors_outside_sensor_bounds() {
        let (lua, _, _) = tests::setup_world(vec![]);
        lua.load(r#"
            workspace.Gravity=0
            local function part(x)
                local p=Instance.new("Part",workspace)
                p.Position=Vector3.new(x,30,0)
                p.CanCollide=false
                return p
            end
            local function weld(a,b)
                local w=Instance.new("WeldConstraint",workspace)
                w.Part0,w.Part1=a,b
                return w
            end
            local anchor,bridge,tip=part(0),part(10),part(20)
            anchor.Anchored=true
            local link=weld(anchor,bridge)
            weld(bridge,tip)
            local s=Instance.new("PhysicsActivitySensor",workspace)
            s.Position=tip.Position
            s.Size=Vector3.one*4
            anchor.AssemblyLinearVelocity=Vector3.xAxis*10
            assert(tip.AssemblyLinearVelocity.X==10)
            assert(not s.Active,"anchored conveyor reported as moving")
            local start=tip.Position
            workspace:StepPhysics(.05)
            assert(tip.Position==start and not s.Active)
            link.Enabled=false
            tip.AssemblyLinearVelocity=Vector3.xAxis*10
            assert(s.Active,"released tip not detected")
            workspace:StepPhysics(.05)
            assert(tip.Position.X>start.X and s.Active)
            link.Enabled=true
            anchor.AssemblyAngularVelocity=Vector3.yAxis
            assert(not s.Active,"rejoined tip reported as moving")
        "#).exec().unwrap();
    }

    #[test]
    fn disabled_fall_height_and_activity_changes() {
        let (lua, ctx, sched) = tests::setup_world(vec![]);
        lua.load(
            r#"
            workspace.FallHeightEnabled=false
            workspace.Gravity=0
            b=Instance.new("Part",workspace)
            b.Position=Vector3.new(0,-600,0)
            s=Instance.new("PhysicsActivitySensor",workspace)
            s.Position=b.Position
            s.Size=Vector3.one*20
            assert(not s.Active)
            changes=0
            s.OnSensorOutputChanged:Connect(function() changes+=1 end)
            b.AssemblyLinearVelocity=Vector3.xAxis
            assert(s.Active and s.Active)
            workspace:StepPhysics(1/60)
            assert(b.Parent==workspace)
        "#,
        )
        .exec()
        .unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 1, 1. / 60.);
        lua.load(
            r#"
            assert(changes==1,tostring(changes))
            workspace.FallHeightEnabled=true
            workspace:StepPhysics(1/60)
            assert(not b.Parent and not s.Active)
        "#,
        )
        .exec()
        .unwrap();
    }
    #[test]
    fn manual_writes_and_default_fluid_reads_signal_only_changed_outputs() {
        let (lua, ctx, sched) = tests::setup_world(vec![]);
        lua.load(
            r#"
            local p=Instance.new("Part",workspace)
            p.Anchored=true
            counts={}
            for class,fields in {
                AtmosphereSensor={AirDensity=2,RelativeWindVelocity=Vector3.xAxis},
                FluidForceSensor={Force=Vector3.xAxis,Torque=Vector3.yAxis,
                    CenterOfPressure=Vector3.zAxis,BuoyancyForce=Vector3.one,
                    BuoyancyTorque=-Vector3.one},
                PhysicsActivitySensor={Active=true},
                BuoyancySensor={TouchingSurface=true,FullySubmerged=true},
            } do
                local s=Instance.new(class,p)
                counts[class]=0
                s.OnSensorOutputChanged:Connect(function(...)
                    assert(select('#',...)==0)
                    counts[class]+=1
                end)
                s.UpdateType=Enum.SensorUpdateType.Manual
                s.Name="Custom"
                for key,value in fields do
                    local writable=class=="BuoyancySensor"
                    local before=s[key]
                    assert(pcall(function() s[key]=value end)==writable,key)
                    if writable then s[key]=value end
                    s:Sense()
                    assert(s[key]==(writable and value or before),key)
                end
                s.UpdateType=Enum.SensorUpdateType.OnRead
                if class=="FluidForceSensor" then
                    assert(s.Force==Vector3.zero and s.Torque==Vector3.zero)
                end
            end
        "#,
        )
        .exec()
        .unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 2, 1. / 60.);
        lua.load(
            r#"
            for class,n in {AtmosphereSensor=0,FluidForceSensor=0,
                PhysicsActivitySensor=0,BuoyancySensor=2} do
                assert(counts[class]==n,class.." events: "..counts[class])
            end
        "#,
        )
        .exec()
        .unwrap();
    }

    #[test]
    fn explicit_wedge_loads_agree_with_live_loads_after_origin_shift() {
        let (lua,ctx,_) = tests::setup_world(vec![]);
        world::set_engine_property(&ctx,"ws","FluidForces",
            json!({"$enum":{"type":"FluidForces","value":1}}),None).unwrap();
        lua.load(r#"
            local v=Vector3.new
            for _,class in {"WedgePart","CornerWedgePart"} do
                local p=Instance.new(class,workspace)
                p.Size=v(4,6,8)
                local s=Instance.new("FluidForceSensor",p)
                local velocity=v(13,-5,17)
                for _,pose in {CFrame.new(0,20,0),CFrame.new(7,31,6)*CFrame.Angles(.3,-.6,.2)} do
                    for _,spin in {Vector3.zero,v(1,3,-4)} do
                        p.CFrame=CFrame.new(40,0,0)
                        local arm=pose:VectorToWorldSpace(-p.CenterOfMass)
                        local force,torque,center=s:EvaluateAsync(velocity+spin:Cross(arm),spin,pose)
                        assert(p.Position.X==40)
                        p.CFrame=pose
                        p.AssemblyLinearVelocity=velocity
                        p.AssemblyAngularVelocity=spin
                        assert((s.Force-force).Magnitude<1e-4,class.." force")
                        assert((s.Torque-torque-arm:Cross(force)).Magnitude<1e-4,class.." torque")
                        assert((s.CenterOfPressure-center-arm).Magnitude<1e-4,class.." pressure")
                    end
                end
                p:Destroy()
            end
        "#).exec().unwrap();
    }

    #[test]
    fn evaluation_yields_and_preserves_each_requested_load() {
        let (lua, ctx, sched) = tests::setup_world(vec![]);
        lua.load(
            r#"
            local p=Instance.new("Part",workspace)
            p.Anchored=true
            p.Size=Vector3.one*2
            local f=Instance.new("FluidForceSensor",p)
            local call=f.EvaluateAsync
            assert(call==f.EvaluateAsync)
            assert(not pcall(call,p,Vector3.one,Vector3.zero,CFrame.identity))
            assert(not pcall(call,f,{1,2,3},Vector3.zero,CFrame.identity))
            assert(not pcall(call,f,Vector3.zero,{0,0,0},CFrame.identity))
            assert(not pcall(call,f,Vector3.zero,Vector3.zero,{position={0,0,0}}))
            assert(not pcall(call,f,Vector3.new(math.huge,0,0),Vector3.zero,CFrame.identity))
            results={}
            for i=1,2 do
                task.spawn(function()
                    results[i]=table.pack(call(f,Vector3.xAxis*10*i,Vector3.zero,CFrame.identity))
                end)
            end
            assert(next(results)==nil,"returned without yielding")
            p.Size=Vector3.one*4
        "#,
        )
        .exec()
        .unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 2, 1. / 60.);
        lua.load(
            r#"
            for i=1,2 do
                local result=results[i]
                assert(result.n==3 and result[3]==Vector3.xAxis)
                assert(result[2]==Vector3.zero)
                assert(math.abs(result[1].X+200*i*i*workspace.AirDensity)<.00001)
            end
        "#,
        )
        .exec()
        .unwrap();
    }

    #[test]
    fn idle_atmosphere_advances_without_running_physics() {
        let (lua, ctx, sched) = tests::setup_world(vec![]);
        lua.load(
            r#"
            workspace.AirTurbulenceIntensity=1
            local p=Instance.new("Part",workspace)
            p.Anchored=true
            sensor=Instance.new("AtmosphereSensor",p)
        "#,
        )
        .exec()
        .unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 3, 1. / 60.);
        lua.load("before=sensor.RelativeWindVelocity")
            .exec()
            .unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 6, 1. / 60.);
        lua.load("assert((before-sensor.RelativeWindVelocity).Magnitude>0.1)")
            .exec()
            .unwrap();
        assert!(lua
            .app_data_ref::<LocalPhysicsRef>()
            .unwrap()
            .0
            .borrow()
            .auto_throttle
            .is_none());
    }

    #[test]
    fn strengthening_gust_lifts_a_resting_part_after_turbulence_is_enabled() {
        let (lua, ctx, sched) = tests::setup_world(vec![]);
        world::set_engine_property(
            &ctx,
            "ws",
            "FluidForces",
            json!({"$enum":{"type":"FluidForces","value":1}}),
            None,
        )
        .unwrap();
        lua.load(
            r#"
            workspace.Gravity=2
            -- setup_world already supplies a baseplate with its top at y=0.
            p=Instance.new("Part",workspace)
            p.Size=Vector3.one*2
            p.CFrame=CFrame.new(0,1,0)
            p.CustomPhysicalProperties=PhysicalProperties.new(.01,2,0)
        "#,
        )
        .exec()
        .unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 4, 1. / 240.);
        lua.load("workspace.AirTurbulenceIntensity=1")
            .exec()
            .unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 1, 1. / 240.);
        lua.load("assert(math.abs(p.Position.Y-1)<.001,tostring(p.Position))")
            .exec()
            .unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 36, 1. / 60.);
        lua.load("assert(p.Position.Y>1.01,tostring(p.Position))")
            .exec()
            .unwrap();
    }

    #[test]
    fn wind_rechecks_moved_descendants_without_waking_unrelated_parts() {
        let (lua, ctx, _) = tests::setup_world(vec![]);
        world::set_engine_property(&ctx, "ws", "FluidForces",
            json!({"$enum":{"type":"FluidForces","value":1}}), None).unwrap();
        lua.load(r#"
            resting=Instance.new("Part",workspace)
            holder=Instance.new("Configuration")
            local inner=Instance.new("Folder",holder)
            moving=Instance.new("Part",inner)
            local fixed=Instance.new("Part",inner)
            fixed.Anchored=true
            local disabled=Instance.new("Part",inner)
            disabled.EnableFluidForces=false
            workspace.GlobalWind=Vector3.new(80,0,0)
        "#).exec().unwrap();
        let mut state = LocalPhysicsState::default();
        state.ensure_world(&ctx);
        state.idle_header_epoch = ctx.borrow().nodes.header_epoch();
        wake(&ctx, &mut state, "ws", None);
        assert_eq!(state.active_roots.len(), 1);
        let resting = state.active_roots.iter().next().unwrap().clone();
        state.active_roots.clear();
        lua.load("Instance.new('StringValue',workspace).Name='Score'").exec().unwrap();
        wake(&ctx, &mut state, "ws", None);
        assert!(state.active_roots.is_empty(), "unrelated hierarchy edit woke resting part");
        lua.load("holder.Parent=workspace").exec().unwrap();
        wake(&ctx, &mut state, "ws", None);
        assert_eq!(state.active_roots.len(), 1);
        assert!(!state.active_roots.contains(&resting));
        state.active_roots.clear();
        lua.load("moving.Parent=workspace").exec().unwrap();
        wake(&ctx, &mut state, "ws", None);
        assert_eq!(state.active_roots.len(), 1);
        assert!(!state.active_roots.contains(&resting));
        state.active_roots.clear();
        lua.load("holder.Parent=nil; moving.Parent=holder").exec().unwrap();
        wake(&ctx, &mut state, "ws", None);
        assert!(state.active_roots.is_empty());
        lua.load("holder.Parent=workspace").exec().unwrap();
        wake(&ctx, &mut state, "ws", None);
        assert_eq!(state.active_roots.len(), 1);
        state.active_roots.clear();
        lua.load("workspace.GlobalWind=Vector3.new(0,0,80)").exec().unwrap();
        wake(&ctx, &mut state, "ws", None);
        assert_eq!(state.active_roots.len(), 2);
    }

    #[test]
    fn wind_ignores_recoloring_but_rechecks_changed_surfaces() {
        let (lua, ctx, _) = tests::setup_world(vec![]);
        world::set_engine_property(&ctx, "ws", "FluidForces",
            json!({"$enum":{"type":"FluidForces","value":1}}), None).unwrap();
        lua.load(r#"
            p=Instance.new("Part",workspace)
            p.Position=Vector3.new(0,30,0)
            workspace.GlobalWind=Vector3.new(80,0,0)
        "#).exec().unwrap();
        let mut state = LocalPhysicsState::default();
        state.ensure_world(&ctx);
        state.idle_header_epoch = ctx.borrow().nodes.header_epoch();
        wake(&ctx, &mut state, "ws", None);
        assert_eq!(state.active_roots.len(), 1);
        state.active_roots.clear();
        lua.load("p.Color=Color3.new(1,0,0)").exec().unwrap();
        wake(&ctx, &mut state, "ws", None);
        assert!(state.active_roots.is_empty());
        lua.load("p.Size=Vector3.new(8,8,8)").exec().unwrap();
        wake(&ctx, &mut state, "ws", None);
        assert_eq!(state.active_roots.len(), 1);
    }

    #[test]
    fn wind_disabled_welds_sleep_until_one_member_catches_wind() {
        let (lua, ctx, sched) = tests::setup_world(vec![]);
        world::set_engine_property(&ctx, "ws", "FluidForces",
            json!({"$enum":{"type":"FluidForces","value":1}}), None).unwrap();
        lua.load(r#"
            workspace.Gravity=0
            workspace.GlobalWind=Vector3.xAxis*90
            hub=Instance.new("Part",workspace)
            hub.RootPriority=100
            hub.EnableFluidForces=false
            hub.Position=Vector3.yAxis*40
            sail=hub:Clone()
            sail.RootPriority=0
            sail.Position=hub.Position+Vector3.yAxis*4
            sail.Parent=workspace
            local weld=Instance.new("WeldConstraint",hub)
            weld.Part0,weld.Part1=hub,sail
            workspace:StepPhysics(1/30)
        "#).exec().unwrap();
        tests::pump_frames(&lua,&ctx,&sched,4,1./60.);
        let before = simulation_runs(&lua);
        tests::pump_frames(&lua,&ctx,&sched,10,1./60.);
        assert_eq!(simulation_runs(&lua),before);
        lua.load("assert(hub.AssemblyLinearVelocity==Vector3.zero); sail.EnableFluidForces=true").exec().unwrap();
        tests::pump_frames(&lua,&ctx,&sched,2,1./60.);
        lua.load(r#"
            assert(hub.AssemblyLinearVelocity.X>0, "weld missed wind")
            assert(hub.AssemblyAngularVelocity.Z<0, "missing sail torque")
        "#).exec().unwrap();
    }

    #[test]
    fn wind_driven_crossings_split_rail_turnarounds() {
        let (lua,ctx,_) = tests::setup_world(vec![]);
        world::set_engine_property(&ctx,"ws","FluidForces",
            json!({"$enum":{"type":"FluidForces","value":1}}),None).unwrap();
        lua.load(r#"
            workspace.Gravity=0
            workspace.AirDensity=.01
            workspace.GlobalWind=Vector3.new(0,-120,0)
            local function part(x,y,wind)
                local p=Instance.new("Part",workspace)
                p.Position=Vector3.new(x,y,0)
                p.Size=Vector3.one*.25
                p.CustomPhysicalProperties=PhysicalProperties.new(.01,0,0)
                p.EnableFluidForces=wind
                return p
            end
            local base=part(0,50,false)
            base.Anchored,base.CanCollide=true,false
            local slider=part(0,50,false)
            local sail=part(1.5,51.5,true)
            local rail=Instance.new("PrismaticConstraint",workspace)
            rail.Attachment0=Instance.new("Attachment",base)
            rail.Attachment1=Instance.new("Attachment",slider)
            rail.LimitsEnabled,rail.Restitution=true,1
            rail.LowerLimit,rail.UpperLimit=-1,1
            slider.AssemblyLinearVelocity=Vector3.xAxis*120
            workspace:StepPhysics(1/60)
            -- The sail crosses the extended path after the slider turns.
            assert((slider.Position-base.Position).Magnitude<.001,tostring(slider.Position))
            assert((sail.Position-Vector3.new(1.5,49.5,0)).Magnitude<.001,tostring(sail.Position))
            slider.CFrame=base.CFrame
            slider.AssemblyLinearVelocity=Vector3.xAxis*120
            sail.CFrame=CFrame.new(1,51.2,0)
            sail.AssemblyLinearVelocity=Vector3.zero
            workspace:StepPhysics(1/60)
            -- This time the sail intersects the slider at the stop.
            assert(sail.Position.Y>49.21,tostring(sail.Position))
        "#).exec().unwrap();
    }

    #[test]
    fn adaptive_stepping_resolves_air_loads_before_launch() {
        let (lua,ctx,_) = tests::setup_world(vec![]);
        for (key,value) in [("PhysicsSteppingMethod",2),("FluidForces",1)] {
            world::set_engine_property(&ctx,"ws",key,json!({"$enum":{"type":key,"value":value}}),None).unwrap();
        }
        lua.load(r#"
            workspace.Gravity=0
            workspace.AirDensity=.01
            local p=Instance.new("Part",workspace)
            p.Size,p.CanCollide=Vector3.one,false
            p.CustomPhysicalProperties=PhysicalProperties.new(.01,0,0)
            p.EnableFluidForces=true
            for i,wind in {50,100,200} do
                workspace.GlobalWind=Vector3.xAxis*wind
                p.CFrame=CFrame.new()
                p.AssemblyLinearVelocity=Vector3.zero
                workspace:StepPhysics(1/60)
                local steps=2^(i-1)
                local h=1/(60*steps)
                local x,v=0,0
                for n=1,steps do
                    v=math.min(wind,v+.5*workspace.AirDensity*(wind-v)^2*h/p:GetMass())
                    x+=v*h
                end
                assert(math.abs(p.Position.X-x)<.0001,wind.." "..p.Position.X.." expected "..x)
                assert(math.abs(p.AssemblyLinearVelocity.X-v)<.001)
            end
            p.EnableFluidForces=false
            p.AssemblyLinearVelocity=Vector3.zero
            p.CFrame=CFrame.new()
            workspace:StepPhysics(1/60)
            assert(p.Position==Vector3.zero)
        "#).exec().unwrap();
    }

    #[test]
    fn opted_out_weld_keeps_gravity_timing_during_windy_rail_rebounds() {
        let (lua,ctx,_) = tests::setup_world(vec![]);
        world::set_engine_property(&ctx,"ws","FluidForces",
            json!({"$enum":{"type":"FluidForces","value":1}}),None).unwrap();
        lua.load(r#"
            local v=Vector3.new
            workspace.Gravity=144
            workspace.GlobalWind=v(100,0,0)
            local function part(x,z,solid)
                local p=Instance.new("Part",workspace)
                p.Position=v(x,50,z)
                p.Size=Vector3.one*.25
                p.CanCollide=solid
                p.EnableFluidForces=false
                return p
            end
            local base=part(0,0,false)
            base.Anchored=true
            local slider=part(0,0,true)
            local post=part(1.4,0,true)
            local rail=Instance.new("PrismaticConstraint",workspace)
            rail.Attachment0=Instance.new("Attachment",base)
            rail.Attachment1=Instance.new("Attachment",slider)
            rail.LimitsEnabled,rail.Restitution=true,1
            rail.LowerLimit,rail.UpperLimit=-1,1
            slider.AssemblyLinearVelocity=v(120,0,0)
            local groups={}
            for i=1,2 do
                local hub=part(100,i*20,true)
                local sail=part(100,i*20+2,false)
                hub.RootPriority=100
                sail.EnableFluidForces=i==2
                local weld=Instance.new("WeldConstraint",hub)
                weld.Part0,weld.Part1=hub,sail
                groups[i]=hub
            end
            workspace:StepPhysics(1/60)
            assert(math.abs(groups[1].Position.Y-49.96)<1e-4,tostring(groups[1].Position))
            assert((groups[1].AssemblyLinearVelocity-v(0,-2.4,0)).Magnitude<1e-4)
            assert(groups[2].AssemblyLinearVelocity.X>0,"enabled sail missed wind")
            assert(math.abs(groups[2].AssemblyAngularVelocity.Y)>0,"missing sail torque")
        "#).exec().unwrap();
    }

    #[test]
    fn automatic_wind_wakes_only_local_enabled_parts_and_samples_height() {
        let (lua, ctx, sched) = tests::setup_world(vec![]);
        world::set_engine_property(
            &ctx,
            "ws",
            "FluidForces",
            json!({"$enum":{"type":"FluidForces","value":1}}),
            None,
        )
        .unwrap();
        lua.load(
            r#"
            workspace.Gravity=0
            local v=Vector3.new
            p=Instance.new("Part",workspace)
            p.Position=v(0,100000,0)
            a=Instance.new("AtmosphereSensor",p)
            assert(math.abs(a.AirDensity/workspace.AirDensity-.05)<.0001)
            p.Position=v(0,30,0)
            q=p:Clone()
            q.Position=v(0,30,20)
            q.EnableFluidForces=false
            q.Parent=workspace
            workspace.GlobalWind=v(80,0,0)
            events=0
            a.OnSensorOutputChanged:Connect(function() events+=1 end)
            a:Sense()
            a:Sense()
        "#,
        )
        .exec()
        .unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 3, 1. / 60.);
        lua.load(
            r#"
            assert(p.AssemblyLinearVelocity.X>0 and q.AssemblyLinearVelocity.X==0)
            assert(events==1,tostring(events))
            a.UpdateType=Enum.SensorUpdateType.Manual
            local frozen=a.RelativeWindVelocity
            workspace.GlobalWind=Vector3.zero
            a:Sense()
            assert(a.RelativeWindVelocity==frozen)
            a.UpdateType=Enum.SensorUpdateType.OnRead
            workspace.AirTurbulenceIntensity=.8
            assert((a.RelativeWindVelocity+p.AssemblyLinearVelocity).Magnitude>0)
        "#,
        )
        .exec()
        .unwrap();
    }
    #[test]
    fn received_mesh_sensor_tracks_gaps_rotation_and_resize() {
        let (lua,ctx,_)=tests::setup_world(vec![json!({
            "id":"bars","class_name":"MeshPart","name":"Bars","parent":"ws",
            "received_creation_complete":true,"properties":{
                "Size":{"$vector3":[6,2,2]},"Anchored":false,"Massless":false,
                "CFrame":{"$cframe":{"position":[0,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}},
                "AssemblyLinearVelocity":{"$vector3":[0,0,-20]},
                "AssemblyAngularVelocity":{"$vector3":[0,0,0]},
                "PhysicalConfigData":{"$bytes_hex":crate::physical_config::tests::platform_hex(1)}
            }
        })]);
        world::set_engine_property(&ctx,"ws","FluidForces",
            json!({"$enum":{"type":"FluidForces","value":1}}),None).unwrap();
        lua.load(r#"
            local p=workspace.Bars
            local sensor=Instance.new("FluidForceSensor",p)
            local rho=Instance.new("AtmosphereSensor",p).AirDensity
            local function check(scale)
                local expected=Vector3.zAxis*(0.5*rho*400*8*scale)
                for _,pose in {CFrame.identity,CFrame.Angles(0,math.pi/2,0)} do
                    local force,torque,center=sensor:EvaluateAsync(pose:VectorToWorldSpace(-Vector3.zAxis*20),Vector3.zero,pose)
                    assert((force-pose:VectorToWorldSpace(expected)).Magnitude<1e-4,tostring(force))
                    assert(torque.Magnitude<1e-4 and (center-pose.LookVector).Magnitude<1e-4)
                end
                assert((sensor.Force-expected).Magnitude<1e-4,tostring(sensor.Force))
            end
            check(1)
            p.Size=Vector3.new(12,2,2)
            check(2)
        "#).exec().unwrap();
        let w=ctx.borrow();
        let skin=received_skin(&w,"bars",[12.,2.,2.]).unwrap();
        assert!(Rc::ptr_eq(&skin,&received_skin(&w,"bars",[12.,2.,2.]).unwrap()));
        assert!(!Rc::ptr_eq(&skin,&received_skin(&w,"bars",[6.,2.,2.]).unwrap()));
    }

    #[test]
    fn detailed_mesh_pressure_is_independent_of_tessellation_and_winding() {
        let vertices = [[-0.5,-0.5,-0.5],[0.5,-0.5,-0.5],[-0.5,0.5,-0.5],[-0.5,-0.5,0.5]];
        let mut faces = vec![[0,2,1],[0,1,3],[0,3,2],[1,2,3]];
        let mut points = vertices.to_vec();
        let mut nodes = vec![];
        for level in 0..=6 {
            if level==0 || level==6 {
                for flip in [false,true] {
                    let id=format!("m{level}{flip}");
                    let triangles:Vec<_>=faces.iter().map(|&[a,b,c]|if flip {[a,c,b]} else {[a,b,c]}).collect();
                    nodes.push(json!({"id":id,"name":id,"parent":"ws","class_name":"MeshPart",
                        "properties":{"Size":{"$vector3":[2,3,4]},"__MeshCovariance":[1,1,1,0,0,0],
                            "CollisionGeometry":{"local_scaled":true,"kind":"triangle_mesh",
                                "vertices":points,"triangles":triangles}}}));
                }
            }
            if level==6 {break;}
            faces=faces.into_iter().flat_map(|[a,b,c]| {
                let [x,y,z]=[(a,b),(b,c),(c,a)].map(|(i,j)| {
                    points.push(scale3(add3(points[i],points[j]),0.5));
                    points.len()-1
                });
                [[a,x,z],[x,b,y],[z,y,c],[x,y,z]]
            }).collect();
        }
        let (lua,_,_)=tests::setup_world(nodes);
        lua.load(r#"
            local function read(id,spin)
                local sensor=Instance.new("FluidForceSensor",workspace[id])
                return {sensor:EvaluateAsync(Vector3.new(7,-11,19),spin,CFrame.Angles(.3,.2,.4))}
            end
            for _,spin in {Vector3.zero,Vector3.new(8,-2,6)} do
                local ref=read("m0false",spin)
                for _,id in {"m0true","m6false","m6true"} do
                    local actual=read(id,spin)
                    for i=1,3 do
                        assert((ref[i]-actual[i]).Magnitude<.0001,id.." "..i)
                    end
                end
            end
        "#).exec().unwrap();
    }

    #[test]
    fn large_owned_mesh_pressure_preserves_gaps_and_spin() {
        use crate::owned_part_dynamics::JointInertia;
        use crate::owned_part_poses::PartFrame;
        let pieces=(0..600).map(|i| {
            let x=4.*(i as f64-299.5);
            (0..8).map(|j| std::array::from_fn(|k| {
                let base=if k==0 {x} else {0.};
                base+if j & (1<<k)==0 {-1.} else {1.}
            })).collect()
        }).collect();
        let mesh=geometry::FixedGeometry::from_hulls(pieces);
        let rotation=[0.,0.,1.,0.,1.,0.,-1.,0.,0.];
        let air=Air::new([20.,0.,0.],0.01,0.);
        for speed in [0.,0.01] {
            let mut body=PartFrame{id:1,position:ZERO,rotation,linear:ZERO,angular:[0.,speed,0.]};
            let mut reference=Load::default();
            for i in 0..600 {
                let offset=[0.,0.,-4.*(i as f64-299.5)];
                reference.primitive(0.01,1,[1.;3],rotation,offset,[-20.,0.,0.],body.angular);
            }
            let pressure=Load::owned_surface(mesh.water_faces().unwrap(),0.01,&rotation,
                ZERO,[-20.,0.,0.],body.angular).unwrap();
            assert!(len3(sub3(pressure.center(),reference.center()))<1e-8);
            let h=1./240.;
            air.apply_owned(&mut body,[2398.,2.,2.],1,600.,
                JointInertia{diagonal:[1e-9;3],wedge:None},Some(&mesh),h,0.);
            assert!(len3(sub3(body.linear,scale3(reference.force,h/600.)))<1e-9,"{body:?}");
            assert!((body.angular[1]-speed-reference.torque[1]*h*1e-9).abs()<1e-10,"{body:?}");
        }
    }

    #[test]
    fn hull_air_fidelity_bridges_gaps_only_in_collision_mode() {
        let (lua,_,_)=tests::setup_world(vec![]);
        lua.load(r#"
            local assets=game:GetService("AssetService")
            local m=assets:CreateEditableMesh()
            local v=Vector3.new
            for _,x in {0,4} do
                local a,b,c,d=m:AddVertex(v(x,0,0)),m:AddVertex(v(x+1,0,0)),
                    m:AddVertex(v(x,1,0)),m:AddVertex(v(x,0,1))
                m:AddTriangle(a,c,b);m:AddTriangle(a,b,d)
                m:AddTriangle(a,d,c);m:AddTriangle(b,c,d)
            end
            local function make(mode)
                local p=assets:CreateMeshPartAsync(Content.fromObject(m),{
                    CollisionFidelity=Enum.CollisionFidelity.Hull,FluidFidelity=mode})
                p.Parent=workspace
                return p
            end
            local function force(p)
                local sensor=Instance.new("FluidForceSensor",p)
                local f=sensor:EvaluateAsync(v(0,0,-20),Vector3.zero,CFrame.identity)
                return f.Z
            end
            local precise=make(Enum.FluidFidelity.UsePreciseGeometry)
            local hull=make(Enum.FluidFidelity.UseCollisionGeometry)
            -- Two half-unit triangles vs a four-unit strip plus one triangle.
            local base=force(precise)
            assert(base>0 and math.abs(force(hull)/base-4.5)<.001,tostring(force(hull)/base))
            assert(math.abs(force(hull:Clone())/base-4.5)<.001)
            precise:ApplyMesh(hull)
            precise.Size=v(10,3,1)
            assert(math.abs(force(precise)/base-27)<.001)
            hull:ApplyMesh(make(Enum.FluidFidelity.UsePreciseGeometry))
            assert(math.abs(force(hull)/base-1)<.001)
        "#).exec().unwrap();
    }

    #[test]
    fn baked_mesh_pressure_matches_wedge_in_either_winding() {
        let (lua, ctx, _) = tests::setup_world(vec![]);
        world::set_engine_property(
            &ctx,
            "ws",
            "FluidForces",
            json!({"$enum":{"type":"FluidForces","value":1}}),
            None,
        )
        .unwrap();
        lua.load(r#"
            workspace.Gravity=0
            local assets=game:GetService("AssetService")
            local v=Vector3.new
            local wedge=Instance.new("WedgePart",workspace)
            local reference=Instance.new("FluidForceSensor",wedge)
            for _,flip in {false,true} do
                local m=assets:CreateEditableMesh()
                local a,b,c,d,e,f=m:AddVertex(v(-1,-1,-1)),m:AddVertex(v(1,-1,-1)),
                    m:AddVertex(v(1,-1,1)),m:AddVertex(v(-1,-1,1)),m:AddVertex(v(1,1,1)),m:AddVertex(v(-1,1,1))
                for _,t in {{a,b,c},{a,c,d},{a,f,e},{a,e,b},{b,e,c},{c,e,f},{c,f,d},{d,f,a}} do
                    if flip then m:AddTriangle(t[3],t[2],t[1]) else m:AddTriangle(t[1],t[2],t[3]) end
                end
                local mesh=assets:CreateMeshPartAsync(Content.fromObject(m))
                mesh.Parent=workspace
                local sensor=Instance.new("FluidForceSensor",mesh)
                local function boxed(mode)
                    return assets:CreateMeshPartAsync(Content.fromObject(m),{
                        CollisionFidelity=Enum.CollisionFidelity.Box,FluidFidelity=mode
                    })
                end
                local precise=boxed(Enum.FluidFidelity.UsePreciseGeometry)
                local simple=boxed(Enum.FluidFidelity.UseCollisionGeometry)
                local copy=precise:Clone()
                local function checkAir(p,expected)
                    p.Parent=workspace
                    p.CFrame=CFrame.new(50,20,0)
                    p.Size=v(2,2,2)
                    local probe=Instance.new("FluidForceSensor",p)
                    local f=probe:EvaluateAsync(v(20,0,0),Vector3.zero,CFrame.identity)
                    assert((f-expected).Magnitude<.0001,tostring(f).." vs "..tostring(expected))
                    local hit=workspace:Raycast(v(50,25,-.75),v(0,-10,0))
                    assert(hit and hit.Instance==p and math.abs(hit.Position.Y-21)<.001,"box collision")
                    p.Parent=nil
                end
                local side=sensor:EvaluateAsync(v(20,0,0),Vector3.zero,CFrame.identity)
                checkAir(precise,side)
                checkAir(copy,side)
                checkAir(simple,side*2)
                simple:ApplyMesh(precise)
                checkAir(simple,side)
                precise:ApplyMesh(boxed(Enum.FluidFidelity.UseCollisionGeometry))
                checkAir(precise,side*2)
                for _,size in {v(2,2,2),v(3,5,7)} do
                    wedge.Size=size
                    mesh.Size=size
                    for _,spin in {Vector3.zero,v(-9,8,3)} do
                        local pose=CFrame.Angles(.5,.2,-.7)
                        local speed=v(12,10,-30)
                        local expected={reference:EvaluateAsync(speed,spin,pose)}
                        local actual={sensor:EvaluateAsync(speed,spin,pose)}
                        for i=1,3 do
                            assert((actual[i]-expected[i]).Magnitude<.0001,tostring(actual[i]).." vs "..tostring(expected[i]))
                        end
                    end
                end
                wedge.CFrame=CFrame.new(-12,30,0)
                mesh.CFrame=CFrame.new(12,30,0)
                local velocity=v(0,0,50)
                for _,p in {wedge,mesh} do
                    p.CustomPhysicalProperties=PhysicalProperties.new(1,0,0)
                    p.AssemblyLinearVelocity=velocity
                    p.AssemblyAngularVelocity=Vector3.zero
                end
                assert((sensor.Force-reference.Force).Magnitude<.0001)
                assert((sensor.Torque-reference.Torque).Magnitude<.0001)
                local force=sensor.Force
                workspace:StepPhysics(1/240,{mesh,wedge})
                assert((mesh.AssemblyLinearVelocity-velocity-force/(240*mesh.Mass)).Magnitude<.00001)
                assert(mesh.AssemblyAngularVelocity.X<0)
                assert((mesh.AssemblyAngularVelocity-wedge.AssemblyAngularVelocity).Magnitude<.00001)
                mesh:Destroy()
            end
        "#).exec().unwrap();
    }

    #[test]
    fn spinning_cube_integrates_four_half_faces() {
        let (lua, ctx, _) = tests::setup_world(vec![]);
        world::set_engine_property(
            &ctx,
            "ws",
            "FluidForces",
            json!({"$enum":{"type":"FluidForces","value":1}}),
            None,
        )
        .unwrap();
        lua.load(
            r#"
            workspace.Gravity=0
            local p=Instance.new("Part",workspace)
            p.Size=Vector3.one*2
            p.Position=Vector3.new(0,50,0)
            local sensor=Instance.new("FluidForceSensor",p)
            local rho=Instance.new("AtmosphereSensor",p).AirDensity
            -- Each of four faces contributes rho*w^2*integral_0^1(x^3 dx).
            local spin=Vector3.new(0,0,10)
            local expected=Vector3.new(0,0,-100*rho)
            local f,t,c=sensor:EvaluateAsync(Vector3.zero,spin,p.CFrame)
            assert(rho>0 and (t-expected).Magnitude<rho*.001,tostring(t))
            assert(f.Magnitude<1e-6 and c.Magnitude<1e-6)
            p.AssemblyAngularVelocity=spin
            assert((sensor.Torque-expected).Magnitude<rho*.001)
            workspace:StepPhysics(1/240,{p})
            assert(p.AssemblyLinearVelocity.Magnitude<1e-6)
            assert(p.AssemblyAngularVelocity.Z<10 and p.AssemblyAngularVelocity.Z>0)
        "#,
        )
        .exec()
        .unwrap();
    }

    #[test]
    fn spinning_face_clips_at_the_velocity_reversal() {
        // z speed = x. Only the x>0 half carries pressure x², centered at x=3/4.
        let mut load = Load::default();
        load.face(
            2.,
            [0., 0., 1.],
            &[[-1., -1., 0.], [1., -1., 0.], [1., 1., 0.], [-1., 1., 0.]],
            ZERO,
            ZERO,
            [0., -1., 0.],
        );
        assert!(len3(sub3(load.force, [0., 0., -2. / 3.])) < 1e-10);
        assert!(len3(sub3(load.torque, [0., 0.5, 0.])) < 1e-10);
        assert!(len3(sub3(load.center(), [0.75, 0., 0.])) < 1e-10);
    }

    #[test]
    fn wedge_pressure_follows_slopes_and_triangular_face_centers() {
        let (lua, ctx, _) = tests::setup_world(vec![]);
        world::set_engine_property(
            &ctx,
            "ws",
            "FluidForces",
            json!({"$enum":{"type":"FluidForces","value":1}}),
            None,
        )
        .unwrap();
        lua.load(r#"
            workspace.Gravity=0
            local p=Instance.new("Part",workspace)
            p.Size=Vector3.one*6
            local f=Instance.new("FluidForceSensor",p)
            local rho=Instance.new("AtmosphereSensor",p).AirDensity
            local v=Vector3.new
            local q=.5*rho*20^2
            local function near(a,b)
                assert((a-b).Magnitude<.0001,tostring(a).." vs "..tostring(b))
            end
            for _,pose in {CFrame.identity,CFrame.Angles(.3,.8,.1)} do
                local function check(velocity,expected,center)
                    local force,torque,point=f:EvaluateAsync(pose:VectorToWorldSpace(velocity),Vector3.zero,pose)
                    near(force,pose:VectorToWorldSpace(expected))
                    near(point,pose:VectorToWorldSpace(center))
                    near(torque,point:Cross(force))
                end
                p.Shape=Enum.PartType.Wedge
                check(v(0,0,-20),v(0,-18,18)*q,Vector3.zero)
                check(v(20,0,0),v(-18,0,0)*q,v(3,-1,1))
                p.Shape=Enum.PartType.CornerWedge
                check(v(0,0,20),v(0,-9,-9)*q,v(1,-1,1))
                check(v(-20,0,0),v(9,-9,0)*q,v(-1,-1,-1))
            end
            p.Shape=Enum.PartType.Wedge
            p.CFrame=CFrame.new(0,20,0)
            p.AssemblyLinearVelocity=v(0,0,-20)
            local force=f.Force
            local density=Instance.new("AtmosphereSensor",p).AirDensity
            near(force,v(0,-18,18)*(.5*density*20^2))
            near(f.Torque,Vector3.zero)
            workspace:StepPhysics(1/240,{p})
            near(p.AssemblyLinearVelocity,v(0,0,-20)+force/(240*p.Mass))
            near(p.AssemblyAngularVelocity,Vector3.zero)
            p.AssemblyLinearVelocity=v(0,0,40)
            near(f.Torque,v(-36,0,0)*(.5*density*40^2))
            workspace:StepPhysics(1/240,{p})
            assert(p.AssemblyAngularVelocity.X<0)
        "#).exec().unwrap();
    }

    #[test]
    fn world_model_gusts_follow_each_manual_clock_and_split_step() {
        let (lua, ctx, _) = tests::setup_world(vec![]);
        world::set_engine_property(&ctx, "ws", "FluidForces",
            json!({"$enum":{"type":"FluidForces","value":1}}), None).unwrap();
        lua.load(r#"
            workspace.Gravity = 0
            workspace.AirTurbulenceIntensity = 1
            workspace.AirDensity = .01
            local function rig()
                local model = Instance.new("WorldModel")
                local part = Instance.new("Part", model)
                part.Position = Vector3.yAxis * 100
                part.Size = Vector3.one * 2
                local pin = Instance.new("Part", model)
                pin.Anchored = true
                pin.Position = Vector3.yAxis * 120
                return model, part, Instance.new("AtmosphereSensor", pin)
            end
            local a, p, first = rig()
            local b, q, second = rig()
            local initial = first.RelativeWindVelocity
            a:StepPhysics(.25)
            local advanced = first.RelativeWindVelocity
            assert((advanced - initial).Magnitude > .1, "preview clock frozen")
            assert(second.RelativeWindVelocity == initial, "other preview advanced")
            workspace:StepPhysics(.5)
            assert(first.RelativeWindVelocity == advanced, "workspace advanced preview")
            for i=1,15 do b:StepPhysics(1/60) end
            assert((second.RelativeWindVelocity - advanced).Magnitude < .001)
            assert((p.AssemblyLinearVelocity - q.AssemblyLinearVelocity).Magnitude < .001)
            assert((p.Position - q.Position).Magnitude < .001)
            a:Destroy()
            b:Destroy()
            workspace:StepPhysics(.01)
        "#).exec().unwrap();
        assert!(ensure_state(&lua).borrow().model_times.is_empty());
    }

    #[test]
    fn world_model_air_matches_workspace_sensors_and_motion() {
        let (lua, ctx, _) = tests::setup_world(vec![]);
        world::set_engine_property(&ctx, "ws", "FluidForces",
            json!({"$enum":{"type":"FluidForces","value":1}}), None).unwrap();
        lua.load(r#"
            workspace.Gravity = 0
            workspace.GlobalWind = Vector3.xAxis * 25
            workspace.AirDensity = 0.01
            local preview = Instance.new("WorldModel")
            local function sample(root)
                local part = Instance.new("Part", root)
                part.Position = Vector3.yAxis * 100
                part.Size = Vector3.one * 2
                return part, Instance.new("AtmosphereSensor", part), Instance.new("FluidForceSensor", part)
            end
            local a, weather, fluid = sample(workspace)
            local b, localWeather, localFluid = sample(preview)
            assert(weather.RelativeWindVelocity == workspace.GlobalWind)
            assert(localWeather.RelativeWindVelocity == weather.RelativeWindVelocity, "wind")
            assert(localWeather.AirDensity == weather.AirDensity, "density")
            assert(fluid.Force.X > 0 and localFluid.Force == fluid.Force, "load")
            preview:StepPhysics(1/60, {b})
            assert(a.AssemblyLinearVelocity == Vector3.zero, "cross-world motion")
            workspace:StepPhysics(1/60, {a})
            assert(b.AssemblyLinearVelocity.X > 0 and b.AssemblyLinearVelocity == a.AssemblyLinearVelocity)
            workspace.AirDensity = 0
            assert(localFluid.Force == Vector3.zero)
            workspace.GlobalWind = -Vector3.zAxis * 10
            assert((localWeather.RelativeWindVelocity + b.AssemblyLinearVelocity - workspace.GlobalWind).Magnitude < 0.001)
        "#).exec().unwrap();
    }

    #[test]
    fn sensors_follow_root_only_motion_updates_and_root_changes() {
        let (lua, ctx, _) = tests::setup_world(vec![]);
        world::set_engine_property(&ctx, "ws", "FluidForces",
            json!({"$enum":{"type":"FluidForces","value":1}}), None).unwrap();
        lua.load(r#"
            a,b = Instance.new("Part",workspace), Instance.new("Part",workspace)
            a.Name="MovingHub"
            a.Position,b.Position = Vector3.zero,Vector3.yAxis*10
            a.RootPriority = 10
            wind = Instance.new("AtmosphereSensor",b)
            load = Instance.new("FluidForceSensor",b)
            ref = Instance.new("FluidForceSensor",a)
            assert(wind.RelativeWindVelocity==Vector3.zero and load.Force==Vector3.zero)
            weld = Instance.new("WeldConstraint",a)
            weld.Part0,weld.Part1=a,b
            assert(b.AssemblyRootPart==a)
        "#).exec().unwrap();
        let hub = ctx.borrow().nodes.class_ids("Part").into_iter()
            .find(|id| world::get_property(&ctx,id,"Name").unwrap()=="MovingHub").unwrap();
        world::set_engine_property(&ctx,&hub,"AssemblyLinearVelocity",vec_json([20.,0.,0.]),None).unwrap();
        world::set_engine_property(&ctx,&hub,"AssemblyAngularVelocity",vec_json([0.,0.,2.]),None).unwrap();
        lua.load(r#"
            assert(b:GetVelocityAtPosition(b.Position)==Vector3.xAxis*10)
            assert(wind.RelativeWindVelocity==-Vector3.xAxis*10,tostring(wind.RelativeWindVelocity))
            assert(ref.Force.Magnitude>0 and (load.Force-ref.Force).Magnitude<.0001)
            assert(ref.Torque.Magnitude>0 and (load.Torque-ref.Torque).Magnitude<.0001)
            b.RootPriority=20
            assert(a.AssemblyRootPart==b)
            assert(wind.RelativeWindVelocity==-b:GetVelocityAtPosition(b.Position))
            assert((load.Force-ref.Force).Magnitude<.0001)
            weld:Destroy()
            assert(wind.RelativeWindVelocity==-b:GetVelocityAtPosition(b.Position))
        "#).exec().unwrap();
    }

    #[test]
    fn welded_sensor_loads_clear_and_recover_with_air_density() {
        let (lua, ctx, _) = tests::setup_world(vec![]);
        world::set_engine_property(&ctx, "ws", "FluidForces",
            json!({"$enum":{"type":"FluidForces","value":1}}), None).unwrap();
        lua.load(r#"
            local a, b = Instance.new("Part", workspace), Instance.new("Part", workspace)
            a.Position, b.Position = Vector3.zero, Vector3.yAxis * 10
            local weld = Instance.new("WeldConstraint", a)
            weld.Part0, weld.Part1 = a, b
            local weather = Instance.new("AtmosphereSensor", b)
            local fluid = Instance.new("FluidForceSensor", b)
            a.AssemblyLinearVelocity = Vector3.xAxis * 20
            assert(weather.RelativeWindVelocity == -Vector3.xAxis * 20)
            a.AssemblyAngularVelocity = Vector3.zAxis * 2
            assert(weather.RelativeWindVelocity == -Vector3.xAxis * 10)
            local f, t = fluid.Force, fluid.Torque
            assert(f.Magnitude > 0 and t.Magnitude > 0)
            local density = workspace.AirDensity
            workspace.AirDensity = 0
            assert(fluid.Force == Vector3.zero and fluid.Torque == Vector3.zero)
            workspace.AirDensity = density
            assert((fluid.Force - f).Magnitude < .0001 and (fluid.Torque - t).Magnitude < .0001)
        "#).exec().unwrap();
    }

    #[test]
    fn welded_parts_use_local_density_and_gusts() {
        let (lua, ctx, _) = tests::setup_world(vec![]);
        world::set_engine_property(
            &ctx,
            "ws",
            "FluidForces",
            json!({"$enum":{"type":"FluidForces","value":1}}),
            None,
        )
        .unwrap();
        lua.load(
            r#"
            workspace.Gravity=0
            workspace.GlobalWind=Vector3.new(80,0,0)
            local function block(y)
                local p=Instance.new("Part",workspace)
                p.Size=Vector3.one*2
                p.Position=Vector3.new(0,y,0)
                return p,Instance.new("AtmosphereSensor",p),Instance.new("FluidForceSensor",p)
            end
            local p,a,f=block(0)
            local q,b,g=block(1000)
            local weld=Instance.new("WeldConstraint",p)
            weld.Part0=p
            weld.Part1=q
            assert(a.AirDensity>b.AirDensity)
            local zero=Vector3.zero
            local function check()
                local low=f:EvaluateAsync(zero,zero,p.CFrame)
                local high=g:EvaluateAsync(zero,zero,q.CFrame)
                local torque=Vector3.new(0,500,0):Cross(high-low)
                assert((f.Force-low-high).Magnitude<.0001,tostring(f.Force))
                assert((g.Torque-torque).Magnitude<.005,tostring(g.Torque))
                return low+high,torque
            end
            check()
            workspace.AirTurbulenceIntensity=.8
            assert((a.RelativeWindVelocity-b.RelativeWindVelocity).Magnitude>1)
            local force,torque=check()
            workspace:StepPhysics(1/240,{p})
            local expected=force/(240*p.AssemblyMass)
            assert((p.AssemblyLinearVelocity-expected).Magnitude<.00001,
                tostring(p.AssemblyLinearVelocity).." vs "..tostring(expected))
            assert(p.AssemblyAngularVelocity:Dot(torque)>0)
        "#,
        )
        .exec()
        .unwrap();
    }

    #[test]
    fn welded_orbiting_spheres_resist_rotation_without_net_translation() {
        let (lua, ctx, _) = tests::setup_world(vec![]);
        world::set_engine_property(
            &ctx,
            "ws",
            "FluidForces",
            json!({"$enum":{"type":"FluidForces","value":1}}),
            None,
        )
        .unwrap();
        lua.load(
            r#"
            workspace.Gravity=0
            local function ball(x)
                local p=Instance.new("Part",workspace)
                p.Shape=Enum.PartType.Ball
                p.Size=Vector3.one*2
                p.Position=Vector3.new(x,0,0)
                return p
            end
            local p,q=ball(-4),ball(4)
            local weld=Instance.new("WeldConstraint",p)
            weld.Part0=p
            weld.Part1=q
            local f=Instance.new("FluidForceSensor",p)
            local a=Instance.new("AtmosphereSensor",p)
            p.AssemblyAngularVelocity=Vector3.new(0,5,0)
            local drag=a.AirDensity*math.pi*20^2/4
            assert(f.Force.Magnitude<.001,tostring(f.Force))
            assert(math.abs(f.Torque.Y+8*drag)<.001,tostring(f.Torque))
            assert(f.CenterOfPressure.Magnitude<.001)
            workspace:StepPhysics(1/60,{p})
            assert(p.AssemblyLinearVelocity.Magnitude<.001)
            assert(p.AssemblyAngularVelocity.Y<5 and p.AssemblyAngularVelocity.Y>0)
        "#,
        )
        .exec()
        .unwrap();
    }

    #[test]
    fn capsule_air_pressure_matches_independent_surface_samples() {
        use std::f64::consts::{PI,TAU};
        let offset = [0.3,-0.5,0.1];
        let spin = [1.1,-2.3,0.7];
        for [x,y,z] in [[1.,3.,1.],[2.,3.,1.],[2.,1.,3.],[1.,1.,1.]] {
            let r = 1.;
            let h = y-r;
            for flow in [[0.,8.,0.],[2.,-0.25,0.6],[0.,0.,0.]] {
                let mut load = Load::default();
                load.primitive(2.,5,[x,y,z],IDENTITY_ROT,offset,flow,spin);
                let mut reference = Load::default();
                let mut sample = |point:V,area:V| {
                    let normal = normalize3(area);
                    let arm = add3(offset,point);
                    let speed = dot3(add3(flow,cross3(spin,arm)),normal).max(0.);
                    let pressure = len3(area)*speed*speed;
                    let force = scale3(normal,-pressure);
                    reference.force = add3(reference.force,force);
                    reference.torque = add3(reference.torque,cross3(arm,force));
                    reference.moment = add3(reference.moment,scale3(arm,pressure));
                    reference.weight += pressure;
                };
                let da = TAU/192.;
                for i in 0..192 {
                    let (s,c) = (da*(i as f64+0.5)).sin_cos();
                    for j in 0..160 {
                        let t = (j as f64+0.5)/160.;
                        if h>0. {
                            sample([x*c,h*(2.*t-1.),z*s],scale3([z*c,0.,x*s],da*2.*h/160.));
                        }
                        let (a,b) = (PI*(t-0.5)).sin_cos();
                        let point = [x*c*b,h*a.signum()+r*a,z*s*b];
                        let tangent = [-x*s*b,0.,z*c*b];
                        let meridian = [-x*c*a,r*b,-z*s*a];
                        sample(point,scale3(cross3(meridian,tangent),da*PI/160.));
                    }
                }
                for (a,b) in [(load.force,reference.force),(load.torque,reference.torque),
                    (load.center(),reference.center())] {
                    assert!(len3(sub3(a,b))<0.002*len3(b).max(1.),"{x} {y} {z} {flow:?}: {a:?} vs {b:?}");
                }
            }
        }
    }

    #[test]
    fn tumbling_cylinder_matches_independent_surface_samples() {
        use std::f64::consts::TAU;
        let offset = [0.2, -0.35, 0.52];
        let spin = [1.1, 2., -3.];
        let (h, r) = (1.8, 0.9);
        for axial in [-5., -1., 0.3, 2.8, 5.] {
            let velocity = [axial, 0.7, -1.4];
            let mut load = Load::default();
            load.cylinder(2., [h, r, r], [1., 0., 0.], offset, velocity, spin);
            let mut reference = Load::default();
            let mut sample = |point: V, normal: V, area: f64| {
                let speed = dot3(add3(velocity, cross3(spin, point)), normal).max(0.);
                let pressure = area * speed * speed;
                let force = scale3(normal, -pressure);
                let arm = add3(offset, point);
                reference.force = add3(reference.force, force);
                reference.torque = add3(reference.torque, cross3(arm, force));
                reference.moment = add3(reference.moment, scale3(arm, pressure));
                reference.weight += pressure;
            };
            let da = TAU / 128.;
            for i in 0..128 {
                let (s, c) = (i as f64 * da).sin_cos();
                for j in 0..128 {
                    let t = (j as f64 + 0.5) / 128.;
                    sample(
                        [(2. * t - 1.) * h, c * r, s * r],
                        [0., c, s],
                        2. * h * r * da / 128.,
                    );
                    for side in [-1., 1.] {
                        sample(
                            [side * h, c * r * t, s * r * t],
                            [side, 0., 0.],
                            r * r * t * da / 128.,
                        );
                    }
                }
            }
            for (a, b) in [
                (load.force, reference.force),
                (load.torque, reference.torque),
                (load.center(), reference.center()),
            ] {
                assert!(
                    len3(sub3(a, b)) < 0.001 * len3(b).max(1.),
                    "{axial}: {a:?} vs {b:?}"
                );
            }
        }
    }

    #[test]
    fn capsule_air_sensor_and_step_ignore_axial_spin() {
        let (lua,ctx,_) = tests::setup_world(vec![]);
        world::set_engine_property(&ctx,"ws","FluidForces",
            json!({"$enum":{"type":"FluidForces","value":1}}),None).unwrap();
        lua.load(r#"
            workspace.Gravity=0
            local p=Instance.new("Part",workspace)
            p.Shape=Enum.PartType.Capsule
            p.Size=Vector3.new(4,10,4)
            local f=Instance.new("FluidForceSensor",p)
            local rho=Instance.new("AtmosphereSensor",p).AirDensity
            local x,y,z=Vector3.xAxis,Vector3.yAxis,Vector3.zAxis
            local zero=Vector3.zero
            local function near(a,b)
                assert((a-b).Magnitude<.001,tostring(a).." vs "..tostring(b))
            end
            local axial=-y*(rho*math.pi*30^2)
            local side=-x*(rho*(math.pi+8)*30^2)
            for _,spin in {0,17,-30} do
                local pose=CFrame.Angles(0,.7,0)
                local a,b,c=f:EvaluateAsync(y*30,y*spin,pose)
                near(a,axial); near(b,zero); near(c,y*4.5)
                a,b,c=f:EvaluateAsync(x*30,y*spin,pose)
                near(a,side); near(b,zero)
                a,b,c=f:EvaluateAsync(zero,z*5+y*spin,pose)
                near(a,zero); near(c,zero); assert(b.Z<0)
            end
            p.AssemblyLinearVelocity=x*30
            p.AssemblyAngularVelocity=y*17
            near(f.Force,side); near(f.Torque,zero)
            workspace:StepPhysics(1/240,{p})
            near(p.AssemblyLinearVelocity,x*30+side/(240*p.Mass))
            near(p.AssemblyAngularVelocity,y*17)
        "#).exec().unwrap();
    }

    #[test]
    fn cylinder_caps_and_barrel_ignore_axial_spin_and_resist_tumbling() {
        let (lua, ctx, _) = tests::setup_world(vec![]);
        world::set_engine_property(
            &ctx,
            "ws",
            "FluidForces",
            json!({"$enum":{"type":"FluidForces","value":1}}),
            None,
        )
        .unwrap();
        lua.load(
            r#"
            workspace.Gravity=0
            local p=Instance.new("Part",workspace)
            p.Shape=Enum.PartType.Cylinder
            p.Size=Vector3.new(8,4,6)
            local f=Instance.new("FluidForceSensor",p)
            local rho=Instance.new("AtmosphereSensor",p).AirDensity
            local x,y,z=Vector3.xAxis,Vector3.yAxis,Vector3.zAxis
            local zero=Vector3.zero
            local function near(a,b)
                assert((a-b).Magnitude<.0001,tostring(a).." vs "..tostring(b))
            end
            local cap=-x*(.5*rho*math.pi*4*30^2)
            local side=-y*(.5*rho*8*2*4/3*40^2)
            for _,spin in {0,1.1,2.3} do
                local pose=CFrame.Angles(spin,0,0)
                local a,b,c=f:EvaluateAsync(x*30,x*17,pose)
                near(a,cap); near(b,zero); near(c,x*4)
                a,b,c=f:EvaluateAsync(y*40,x*17,pose)
                near(a,side); near(b,zero); near(c,y*(16/(3*math.pi)))
                a,b,c=f:EvaluateAsync(zero,z*5+x*17,pose)
                near(a,zero); near(c,zero)
                near(b,-z*(.5*rho*25*(4/3*2*4^4/2+8/15*2^5)))
            end
            p.AssemblyLinearVelocity=x*30+y*40
            p.AssemblyAngularVelocity=x*17
            near(f.Force,cap+side); near(f.Torque,zero)
            local v=p.AssemblyLinearVelocity
            workspace:StepPhysics(1/240,{p})
            near(p.AssemblyLinearVelocity,v+(cap+side)/(240*p.Mass))
        "#,
        )
        .exec()
        .unwrap();
    }

    #[test]
    fn spherical_pressure_is_independent_of_spin_and_orientation() {
        let (lua, ctx, _) = tests::setup_world(vec![]);
        world::set_engine_property(
            &ctx,
            "ws",
            "FluidForces",
            json!({"$enum":{"type":"FluidForces","value":1}}),
            None,
        )
        .unwrap();
        lua.load(
            r#"
            workspace.Gravity=0
            local p=Instance.new("Part",workspace)
            p.Shape=Enum.PartType.Ball
            p.Size=Vector3.new(4,6,8)
            p.CFrame=CFrame.Angles(.7,.3,.2)
            local f=Instance.new("FluidForceSensor",p)
            local a=Instance.new("AtmosphereSensor",p)
            local v=Vector3.new(30,40,0)
            local spin=Vector3.new(3,8,-6)
            local expected=-v.Unit*(a.AirDensity*math.pi*50^2)
            for _,pose in {CFrame.identity,p.CFrame} do
                local force,torque,center=f:EvaluateAsync(v,spin,pose)
                assert((force-expected).Magnitude<.001,tostring(force))
                assert(torque.Magnitude<.001)
                assert((center-v.Unit*1.5).Magnitude<.001)
            end
            p.AssemblyLinearVelocity=v
            p.AssemblyAngularVelocity=spin
            assert((f.Force-expected).Magnitude<.001 and f.Torque.Magnitude<.001)
            local dt=1/240
            workspace:StepPhysics(dt,{p})
            assert((p.AssemblyLinearVelocity-v-expected*dt/p.Mass).Magnitude<.00001)
            p.AssemblyLinearVelocity=Vector3.zero
            assert(f.Force.Magnitude<.001 and f.Torque.Magnitude<.001)
        "#,
        )
        .exec()
        .unwrap();
    }

    #[test]
    fn air_sensor_reads_and_explicit_steps() {
        let (lua, ctx, _) = tests::setup_world(vec![]);
        world::set_engine_property(
            &ctx,
            "ws",
            "FluidForces",
            json!({"$enum":{"type":"FluidForces","value":1}}),
            None,
        )
        .unwrap();
        lua.load(
            r#"
            workspace.Gravity=0
            workspace.GlobalWind=Vector3.new(5,0,0)
            local p=Instance.new("Part",workspace)
            p.Size=Vector3.one*2
            p.Position=Vector3.new(0,50,0)
            p.AssemblyLinearVelocity=Vector3.new(35,0,0)
            local f=Instance.new("FluidForceSensor",p)
            local a=Instance.new("AtmosphereSensor",p)
            local s=Instance.new("PhysicsActivitySensor",workspace)
            s.Position=p.Position
            s.Size=Vector3.one*4
            assert(s:IsA("SensorBase") and s.Active)
            assert(a.RelativeWindVelocity.X==-30 and a.AirDensity>0)
            local expected=f:EvaluateAsync(p.AssemblyLinearVelocity,Vector3.zero,p.CFrame)
            assert(expected.X<0 and (f.Force-expected).Magnitude<.001,tostring(f.Force))
            assert(f.CenterOfPressure.X==1)
            workspace:StepPhysics(.25,{p})
            assert(p.AssemblyLinearVelocity.X<35 and p.AssemblyLinearVelocity.X>5)
            assert(not s.Active)
            p.EnableFluidForces=false
            local speed=p.AssemblyLinearVelocity.X
            workspace:StepPhysics(.25,{p})
            assert(p.AssemblyLinearVelocity.X==speed and f.Force==Vector3.zero)
            p.EnableFluidForces=true
            p.AssemblyAngularVelocity=Vector3.new(0,10,0)
            assert(f.Torque.Y<0)
            workspace:StepPhysics(.25,{p})
            assert(p.AssemblyAngularVelocity.Y<10)
        "#,
        )
        .exec()
        .unwrap();
    }
    #[test]
    fn pressure_is_stable_and_water_is_separate() {
        let (lua, ctx, _) = tests::setup_world(vec![]);
        world::set_engine_property(
            &ctx,
            "ws",
            "FluidForces",
            json!({"$enum":{"type":"FluidForces","value":1}}),
            None,
        )
        .unwrap();
        lua.load(
            r#"
            local p=Instance.new("Part",workspace)
            p.Size=Vector3.one*2
            p.Position=Vector3.new(0,24,0)
            local s=Instance.new("FluidForceSensor",p)
            workspace.Terrain:FillBlock(p.CFrame,Vector3.one*16,Enum.Material.Water)
            assert(math.abs(s.BuoyancyForce.Y-workspace.Gravity*8)<.01)
            workspace.Terrain:Clear()
            assert(s.BuoyancyForce==Vector3.zero)
            workspace.Gravity=0
            p.CustomPhysicalProperties=PhysicalProperties.new(.01,0,0)
            p.AssemblyLinearVelocity=Vector3.new(8000,0,0)
            workspace:StepPhysics(1/60,{p})
            assert(p.AssemblyLinearVelocity.X>=-.01 and p.AssemblyLinearVelocity.X<8000)
        "#,
        )
        .exec()
        .unwrap();
    }
}
