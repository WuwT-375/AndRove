//! Velocity constraints joining independently owned boxes. Integrate a connected
//! group transactionally: no partial impulse if any member loses authority.
use super::*;

pub(super) type Path = Vec<(PartFrame, [f64; 3], f64)>;
pub(super) struct Solved {
    pub frame: PartFrame,
    pub path: Path,
    pub loads: dynamics::Loads,
}
struct Member {
    id: Arc<str>,
    root: Arc<str>,
    size: [f64; 3],
    gravity: f64,
    inverse: [f64; 3],
    mass: f64,
    solved: Solved,
}

impl Member {
    // Circular barrels can spin about a horizontal axle without changing
    // their support height. Tumbling still needs the swept impact solver.
    fn roller(&self) -> Option<(f64,usize,[f64;2])> {
        let (r,i) = match self.solved.loads.primitive {
            Some(2) => (0.5*self.size[1].min(self.size[2]),0),
            Some(5) if self.size[0]==self.size[2] && self.size[1]>self.size[0] =>
                (0.5*self.size[0],1),
            _ => return None,
        };
        let p = &self.solved.frame;
        let (x,z) = (p.rotation[i],p.rotation[6+i]);
        if p.rotation[3+i].abs()>1e-7 || p.angular[1].abs()>1e-8
            || (p.angular[0]*z-p.angular[2]*x).abs()>1e-8 { return None; }
        let length = x.hypot(z);
        (length>0.).then(|| (r,i,[x/length,z/length]))
    }

    fn ball_radius(&self) -> Option<f64> {
        match self.solved.loads.primitive {
            Some(0) => Some(0.5*self.size[0].min(self.size[1]).min(self.size[2])),
            Some(5) if self.size[0]==self.size[1] && self.size[1]==self.size[2] => Some(self.size[0]*0.5),
            _ => None,
        }
    }
}

// Without applied forces, gravity and initial velocity bound every center
// path exactly. If even one pair could meet, retain the full solver:
// a chain of impacts can reach outside the initial free-flight bounds.
fn disjoint_flight(
    scene:&Scene, bodies:&BTreeMap<String,Body>, view:&WorldView, now:f64,
    active:impl Fn(&str)->bool,
) -> bool {
    if scene.overflow || scene.colliders.len()<bodies.len() || !scene.forces.is_empty()
        || !scene.unsupported_forces.is_empty() { return false; }
    let mut envelopes = Vec::with_capacity(bodies.len());
    let mut low = [f64::INFINITY;3];
    let mut high = [f64::NEG_INFINITY;3];
    for item in scene.colliders.iter().filter(|item| !item.anchored) {
        if !item.has_collision_group() || !active(&item.id) { return false; }
        let body = &bodies[&item.id];
        let Some(size) = scene::size(view,&item.id) else { return false };
        let Some(shape)=scene::moving_shape(view,&item.id) else {return false;};
        if scene.body_mass(view,&item.id,size).is_err() {
            return false;
        }
        if scene::air_enabled(view,&item.workspace) { return false; }
        let Some(g) = scene::gravity(view,&item.workspace) else { return false };
        let dt = (now-body.at).min(0.25);
        let (mut lo,mut hi) = dynamics::motion_bounds(body.frame.position,body.frame.linear,
            dt,g,&dynamics::Loads::default());
        let radius = sweep_radius(size,shape)+offset_margin(scene.moving_offset(view,&item.id,size));
        for k in 0..3 {
            lo[k]-=radius;
            hi[k]+=radius;
            low[k] = low[k].min(lo[k]);
            high[k] = high[k].max(hi[k]);
        }
        if scene.pool_overlaps(lo,hi) || scene.water.as_ref().is_some_and(|w|w.may_overlap(lo,hi)) {return false;}
        envelopes.push((lo,hi));
    }
    if envelopes.len()!=bodies.len() { return false; }
    envelopes.sort_unstable_by(|a,b| a.0[0].total_cmp(&b.0[0]));
    for (i,(lo,hi)) in envelopes.iter().enumerate() {
        for (other,end) in &envelopes[i+1..] {
            if other[0]>hi[0] { break; }
            if (1..3).all(|k| other[k]<=hi[k] && end[k]>=lo[k]) { return false; }
        }
    }
    // Test anchored geometry once against the whole swept region, then
    // against individual envelopes only for tiles inside that region.
    // Missing bounds cannot prove clearance, so defer to the regular scan.
    for item in scene.colliders.iter().filter(|item| item.anchored) {
        let Some(bounds) = &item.bounds else { return false };
        let extent = scene::Item::world_extent(bounds);
        let overlaps = |lo:&[f64;3],hi:&[f64;3]| (0..3).all(|k|
            bounds.center[k]+extent[k]>=lo[k] && bounds.center[k]-extent[k]<=hi[k]);
        if overlaps(&low,&high) && envelopes.iter().any(|(lo,hi)| overlaps(lo,hi)) {
            return false;
        }
    }
    true
}

pub(super) fn prepare(
    scene: &mut Scene,
    bodies: &BTreeMap<String, Body>,
    owner: &OwnedPartPoses,
    view: &WorldView,
    parents: &HashMap<String, String>,
    scope: u64,
    now: f64,
) -> HashMap<Arc<str>, Result<Solved, &'static str>> {
    let mut pending = scene.reactions(view,bodies.keys(),|id|bodies.contains_key(id),
        |id|bodies[id].at.max(now-0.25));
    if bodies.len()>1 {
        let active = |id:&str| bodies.get(id).is_some_and(|b| b.at < now
            && owner.frame(view, parents, scope, id, &b.intent).is_ok());
        if pending.is_empty() && disjoint_flight(scene,bodies,view,now,active) {
            scene.disjoint_flight = true;
            return HashMap::new();
        }
        scene.moving_contacts(view,active,&mut pending);
    }
    let mut output = HashMap::new();
    while let Some(first) = pending.pop() {
        let mut ids = vec![first.first.clone(), first.second.clone()];
        let mut rows = vec![first];
        loop {
            let Some(i) = pending
                .iter()
                .position(|r| ids.contains(&r.first) || ids.contains(&r.second))
            else {
                break;
            };
            let row = pending.swap_remove(i);
            for id in [&row.first, &row.second] {
                if !ids.contains(id) {
                    ids.push(id.clone());
                }
            }
            rows.push(row);
        }
        let mut failed = 0;
        let group = (|| {
            let at = bodies[ids[0].as_ref()].at;
            let dt = (now - at).min(0.25);
            if dt <= 0. {
                return Err("awaiting_physical_step");
            }
            let mut members = Vec::with_capacity(ids.len());
            for (index, id) in ids.iter().enumerate() {
                failed = index;
                let body = &bodies[id.as_ref()];
                owner.frame(view, parents, scope, id, &body.intent)?;
                if body.at != at {
                    return Err("reaction_time_mismatch");
                }
                if scene::moving_shape(view,id).is_none() {
                    return Err("owned_shape_unsupported");
                }
                let root = scene::workspace(view, id).ok_or("workspace_unavailable")?;
                let gravity = scene::gravity(view,&root).ok_or("received_gravity_unavailable")?;
                let size = scene::size(view, id).ok_or("body_size_unavailable")?;
                let mass = scene.body_mass(view, id, size)?;
                let mut loads = scene.independent_loads(view,id,size,&rows,now-dt)?;
                // A passive reference may have no independent actuators
                // but still needs its tensor for angular reaction impulses.
                if loads.wedge.is_none() && matches!(loads.primitive,Some(3|4)) {
                    use crate::rust_host::frame_phases::local_physics::{unit_primitive,inverse_wedge_tensor};
                    let (center,tensor) = unit_primitive(size,loads.primitive.unwrap()).ok_or("invalid_wedge_inertia")?;
                    loads.wedge = Some(Box::new((center,inverse_wedge_tensor(tensor,mass)?)));
                }
                let inverse = scene::moments(size,loads.primitive.unwrap_or(1)).map(|m| 1./(mass*m));
                members.push(Member {
                    id: id.clone(),
                    root,
                    size,
                    gravity,
                    inverse,
                    mass,
                    solved: Solved {
                        frame: body.frame.clone(),
                        path: Vec::new(),
                        loads,
                    },
                });
            }
            let links: Vec<_> = rows
                .iter()
                .map(|r| {
                    (
                        ids.iter().position(|x| x == &r.first).unwrap(),
                        ids.iter().position(|x| x == &r.second).unwrap(),
                    )
                })
                .collect();
            solve(scene, view, &mut members, &rows, &links, dt, &mut failed)?;
            Ok(members)
        })();
        match group {
            Ok(members) => {
                for member in members {
                    output.insert(member.id, Ok(member.solved));
                }
            }
            Err(reason) => {
                // Drives are dependencies. A potential collision is not:
                // retry from the original frames with failed bodies left
                // as unresolved obstacles for the swept geometry query.
                output.insert(ids[failed].clone(), Err(reason));
                loop {
                    let mut changed = false;
                    for row in &rows {
                        if row.contact.is_some() { continue; }
                        if output.contains_key(&row.second) {
                            changed |= output.insert(row.first.clone(), Err(reason)).is_none();
                        } else if row.reacts && output.contains_key(&row.first) {
                            output.insert(row.second.clone(), Err(reason));
                            changed = true;
                        }
                    }
                    if !changed {
                        break;
                    }
                }
                for id in &ids {
                    if !output.contains_key(id) { continue; }
                    let body = &bodies[id.as_ref()];
                    if owner.frame(view,parents,scope,id,&body.intent).is_err() { continue; }
                    let Some(size) = scene::size(view,id) else { continue };
                    if let Ok(bounds) = rove_client_core::physics::OrientedBox::new(
                        body.frame.position,size.map(|x| x*0.5),body.frame.rotation) {
                        scene.unresolved.insert(id.clone(),bounds);
                    }
                }
                pending.extend(
                    rows.into_iter()
                        .rev()
                        .filter(|row| !output.contains_key(&row.first) && !output.contains_key(&row.second)),
                );
            }
        }
    }
    output
}

fn pose(m:&Member) -> PosedPrimitive {
    PosedPrimitive {
        position:m.solved.frame.position, rotation:m.solved.frame.rotation,
        shape:if m.ball_radius().is_some() {0} else {m.solved.loads.primitive.unwrap_or(1)}, size:m.size,
    }
}

fn external_acceleration(m:&Member) -> [f64;3] {
    let loads = &m.solved.loads;
    let rotation = &m.solved.frame.rotation;
    std::array::from_fn(|i| loads.acceleration[i] +
        (0..3).map(|j| rotation[3*i+j]*loads.local_linear[j]).sum::<f64>())
}

fn pair_overlap(first:&Member,second:&Member)->Option<([f64;3],f64)> {
    pair_contact(first,second).map(|(n,depth,_)|(n,depth))
}

fn pair_contact(first:&Member,second:&Member)->Option<([f64;3],f64,f64)> {
    use crate::rust_host::frame_phases::local_physics::{owned_primitive_contact,owned_compound_patch};
    let (a,b)=(&pose(first),&pose(second));
    let left=first.solved.loads.moving_mesh.as_deref();
    let right=second.solved.loads.moving_mesh.as_deref();
    if left.is_some() || right.is_some() {
        return owned_compound_patch(a,b,left,right).map(|(n,area,_,depth)|(n,depth,area));
    }
    owned_primitive_contact(a,b)
}

// A centered normal force can pass through a point contact without
// spinning either body. Do not assign it a fictitious area or sliding
// friction: off-center and rolling impacts need the angular solver.
fn pressure_patch(a:&Member,b:&Member)->Option<([f64;3],f64)> {
    let (normal,depth,area) = pair_contact(a,b)?;
    if depth>0.05 {return None;}
    if area>0. {return Some((normal,area));}
    if ![a,b].iter().any(|m|matches!(m.solved.loads.primitive,Some(0|2|5)))
        || [a,b].iter().any(|m| m.solved.loads.moving_mesh.is_some()
        || matches!(m.solved.loads.primitive,Some(3|4))
        || m.solved.frame.angular.iter().any(|w|w.abs()>1e-9)) {return None;}
    let delta:[f64;3] = std::array::from_fn(|k|
        a.solved.frame.position[k]-b.solved.frame.position[k]);
    let distance = delta.iter().map(|x|x*x).sum::<f64>().sqrt();
    if distance<1e-9 {return None;}
    let axis = delta.map(|v|v/distance);
    ((0..3).map(|k|axis[k]*normal[k]).sum::<f64>()>=1.-1e-10).then_some((axis,0.))
}

// Propagate support from a body whose own scene step already resisted
// gravity. Never infer support from zero initial velocity alone: a whole
// stack can be in free fall. Keep lateral motion and rotation in the sweep.
fn resting_support(members:&[Member], pairs:&[(usize,usize,(f64,f64))],
    predicted:&[(usize,PartFrame)], supported:&mut [bool]) {
    for (i,m) in members.iter().enumerate() {
        let start = &m.solved.frame;
        let end = &predicted[i].1;
        supported[i] = start.linear[1].abs()<1e-9 && end.linear[1].abs()<1e-9
            && (end.position[1]-start.position[1]).abs()<1e-10
            && (!m.solved.loads.floor_patches.is_empty() || m.gravity>external_acceleration(m)[1]);
    }
    if !supported.contains(&true) { return; }
    loop {
        let mut changed = false;
        for &(i,j,_) in pairs {
            if supported[i]==supported[j] { continue; }
            let (top,base) = if supported[i] {(j,i)} else {(i,j)};
            let (a,b) = (&members[top],&members[base]);
            let start = &a.solved.frame;
            // A weightless middle box still transmits a load from above.
            if start.linear[1].abs()>1e-9 || predicted[top].1.linear[1]>0.
                || start.position[1]<=b.solved.frame.position[1]
                || [a,b].iter().any(|m| m.solved.frame.angular[0].hypot(m.solved.frame.angular[2])>1e-9
                    && m.ball_radius().is_none() && m.roller().is_none()) { continue; }
            let Some((n,_)) = pair_overlap(a,b)
                else { continue };
            if n[1]<1.-1e-9 { continue; }
            supported[top] = true;
            changed = true;
        }
        if !changed { break; }
    }
}

// Flat, non-rotating faces transmit friction through their pressure patch.
// Accumulate the load from above before projecting each contact impulse
// onto its friction disk. The shared impulse keeps horizontal momentum.
fn stack_drag(members:&[Member], pairs:&[(usize,usize,(f64,f64))], predicted:&[(usize,PartFrame)],
    supported:&[bool], dt:f64, drag:&mut [[f64;3]], pressure:&mut [f64], spin:&mut Vec<[f64;3]>) {
    drag.fill([0.;3]);
    spin.clear();
    pressure.fill(0.);
    // A free stack needs contact forces only when the predicted motion
    // compresses it. Use relative speed so gravity and common drift cancel.
    let airborne = pairs.iter().any(|&(i,j,_)| {
        if supported[i] && supported[j] { return false; }
        let (a,b) = (&members[i].solved.frame,&members[j].solved.frame);
        if (a.linear[1]-b.linear[1]).abs()>1e-9 { return false; }
        let closing = predicted[j].1.linear[1]-predicted[i].1.linear[1];
        if a.position[1]>b.position[1] { closing>1e-9 } else { closing < -1e-9 }
    });
    let mut rows = Vec::new();
    for &(i,j,(mu,_)) in pairs {
        if !supported[i] || !supported[j] {
            let (a,b) = (&members[i].solved.frame,&members[j].solved.frame);
            if !airborne || (a.linear[1]-b.linear[1]).abs()>1e-9 ||
                [a,b].iter().any(|p|p.angular[0].hypot(p.angular[2])>1e-9) { continue; }
        }
        let (i,j) = if members[i].solved.frame.position[1]>members[j].solved.frame.position[1] {(i,j)} else {(j,i)};
        // Resting support already balanced gravity. A vertical point or line
        // contact still carries weight as it slides away from the center of
        // the supporting face; it need not be a centered free-flight push.
        let (n,area) = if supported[i] && supported[j] {
            let Some((n,depth,area)) = pair_contact(&members[i],&members[j]) else {continue};
            if depth>0.05 {continue;}
            (n,area)
        } else {
            let Some(patch) = pressure_patch(&members[i],&members[j]) else {continue};
            patch
        };
        if n[1]<=1.-1e-9 {continue;}
        let rolling = area==0. && mu>0. && supported[i] && supported[j]
            && [i,j].iter().any(|&k| members[k].ball_radius().is_some() || members[k].roller().is_some())
            && [i,j].iter().all(|&k| members[k].ball_radius().is_some() || members[k].roller().is_some()
                || (members[k].solved.loads.primitive.unwrap_or(1)==1
                    && members[k].solved.loads.moving_mesh.is_none()));
        if rolling && spin.is_empty() {spin.resize(members.len(),[0.;3]);}
        rows.push((i,j,if area>0. || rolling {mu} else {0.},[0.;3],area));
    }
    if rows.is_empty() { return; }
    rows.sort_unstable_by(|a,b| members[b.0].solved.frame.position[1].total_cmp(&members[a.0].solved.frame.position[1]));
    // Candidate pairs span the workspace. Only compression across an actual
    // support patch can switch its connected stack to the impulse solver.
    let mut dynamic_count = 0;
    if airborne {
        let mut dynamic = vec![false;members.len()];
        for &(i,j,_,_,_) in &rows {
            if (!supported[i] || !supported[j]) && predicted[j].1.linear[1]-predicted[i].1.linear[1]>1e-9 {
                dynamic[i] = true;
                dynamic[j] = true;
            }
        }
        loop {
            let mut changed = false;
            for &(i,j,_,_,_) in &rows {
                if dynamic[i]!=dynamic[j] {
                    dynamic[i] = true;
                    dynamic[j] = true;
                    changed = true;
                }
            }
            if !changed { break; }
        }
        rows.retain(|&(i,j,_,_,_)| dynamic[i] || (supported[i] && supported[j]));
        if rows.is_empty() { return; }
        // Preserve top-down load propagation within each group.
        rows.sort_by_key(|r| !dynamic[r.0]);
        dynamic_count = rows.partition_point(|r| dynamic[r.0]);
    }
    let mut load:Vec<_> = members.iter().enumerate().map(|(i,m)|
        m.mass*(-predicted[i].1.linear[1]).max(0.)).collect();
    let mut supports = vec![(0.,0usize);members.len()];
    for &(i,_,_,_,area) in &rows {
        supports[i].0 += area;
        supports[i].1 += 1;
    }
    let mut ceilings = Vec::new();
    let (moving,grounded) = rows.split_at_mut(dynamic_count);
    if !moving.is_empty() {
        // A lifting base can carry several boxes or stay pinned beneath
        // their combined weight. Solve nonnegative normal impulses before
        // friction; separating faces cannot pull the lower body along.
        let mut velocity:Vec<_> = predicted.iter().map(|p|p.1.linear[1]).collect();
        let mut impulses = vec![0_f64;moving.len()];
        let mut floor_delta = vec![0_f64;members.len()];
        for &(i,_,_,_,_) in moving.iter() {
            if !members[i].solved.loads.ceiling_patches.is_empty() && !ceilings.iter().any(|&(k,_)| k==i) {
                ceilings.push((i,0_f64));
            }
        }
        for _ in 0..128 {
            let mut change = 0_f64;
            for (&(i,j,_,_,_),impulse) in moving.iter().zip(&mut impulses) {
                let inv = members[i].mass.recip()+members[j].mass.recip();
                let delta = ((velocity[j]-velocity[i])/inv).max(-*impulse);
                *impulse += delta;
                velocity[i] += delta/members[i].mass;
                velocity[j] -= delta/members[j].mass;
                if !members[j].solved.loads.floor_patches.is_empty() {
                    // Release provisional floor support if a later pass
                    // reduces the load transmitted from above.
                    let correction = (-velocity[j]).max(-floor_delta[j]);
                    floor_delta[j] += correction;
                    velocity[j] += correction;
                    change = change.max(correction.abs());
                }
                change = change.max(delta.abs()*inv);
            }
            for (i,reaction) in &mut ceilings {
                let delta = velocity[*i].max(-*reaction);
                *reaction += delta;
                velocity[*i] -= delta;
                change = change.max(delta.abs());
            }
            if change<1e-13 { break; }
        }
        for (&mut (i,j,ref mut limit,_,_),impulse) in moving.iter_mut().zip(impulses) {
            *limit *= impulse;
            load[j] = floor_delta[j]*members[j].mass;
            for k in [i,j] {
                drag[k][1] = velocity[k]-predicted[k].1.linear[1];
            }
        }
    }
    // Distribute by clipped area when possible. If all supports are points
    // or lines, split the load equally without inventing a friction patch.
    for &mut (i,j,ref mut limit,_,area) in grounded {
        let (total,count) = supports[i];
        let share = load[i]*if total>0. {area/total} else {1./count as f64};
        load[j] += share;
        *limit *= share;
    }
    // A floor under a stack bears the transmitted load even when the
    // inter-box friction is zero. Include the floor as a fixed velocity
    // constraint so the stack can come to rest together without overshoot.
    let mut floors = Vec::new();
    for (i,m) in members.iter().enumerate() {
        if supports[i].1!=0 || load[i]<=0. { continue; }
        let loads = &m.solved.loads;
        if !supported[i] && loads.floor_patches.is_empty() { continue; }
        // Only the part of the downward impulse not already spent
        // opposing upward motion remains available for floor traction.
        pressure[i] = load[i]/(dt*m.mass);
        let area:f64 = loads.floor_patches.iter().map(|p| p.0).sum();
        if area<=0. || !loads.floor_patches.iter().any(|p| p.1>0.) { continue; }
        let start = &m.solved.frame;
        let external = external_acceleration(m);
        let mut undo = [0.;3];
        for k in [0,2] {
            undo[k] = start.linear[k]+dt*external[k]-predicted[i].1.linear[k];
        }
        for k in [0,2] { drag[i][k] = undo[k]; }
        floors.push((i,((m.gravity-external[1]).max(0.)+pressure[i])*dt,undo,area,[0.;3],&loads.floor_patches));
    }
    for (i,reaction) in ceilings {
        if reaction<=0. { continue; }
        // Replay the upward push, leaving the fixed surface to apply
        // the actual stopping force and tangential traction exactly once.
        drag[i][1] += reaction;
        let m = &members[i];
        let patches = &m.solved.loads.ceiling_patches;
        if !patches.iter().any(|p|p.1>0.) { continue; }
        let external = external_acceleration(m);
        let mut undo = [0.;3];
        for k in [0,2] {
            undo[k] = m.solved.frame.linear[k]+dt*external[k]-predicted[i].1.linear[k];
            drag[i][k] = undo[k];
        }
        let area:f64 = patches.iter().map(|p|p.0).sum();
        floors.push((i,(external[1]-m.gravity).max(0.)*dt+reaction,undo,area,[0.;3],patches));
    }
    for _ in 0..64 {
        let mut largest = 0_f64;
        for &mut (i,load,_,area,ref mut impulse,patches) in &mut floors {
            let mut next = [0.;3];
            for &(patch,mu,surface) in patches {
                let mut slip = [0.;3];
                for k in [0,2] { slip[k] = impulse[k]+surface[k]-predicted[i].1.linear[k]-drag[i][k]; }
                let length = slip[0].hypot(slip[2]);
                if length<=1e-14 { continue; }
                let share = (mu*load/length).min(1.)*patch/area;
                for k in [0,2] { next[k] += slip[k]*share; }
            }
            for k in [0,2] {
                let delta = next[k]-impulse[k];
                drag[i][k] += delta;
                largest = largest.max(delta.abs());
            }
            *impulse = next;
        }
        for &mut (i,j,limit,ref mut impulse,area) in &mut rows {
            if limit<=0. {continue;}
            let inv = members[i].mass.recip()+members[j].mass.recip();
            let (mut xx,mut xz,mut zz) = (inv,0.,inv);
            let mut surface = [0.;3];
            // Both rollers receive the same sign of torque: the contact
            // arms and the applied impulses both reverse at the lower body.
            if area==0. {
                for k in [i,j] {
                    let r = if let Some(r) = members[k].ball_radius() {
                        let gain = r*r*members[k].inverse[0];
                        xx += gain;
                        zz += gain;
                        r
                    } else if let Some((r,index,[x,z])) = members[k].roller() {
                        // Only the impulse perpendicular to the axle rolls
                        // the barrel. Add its rank-one inverse inertia.
                        let gain = r*r*members[k].inverse[index];
                        xx += gain*z*z;
                        xz -= gain*x*z;
                        zz += gain*x*x;
                        r
                    } else {continue};
                    surface[0] += r*(predicted[k].1.angular[2]+spin[k][2]);
                    surface[2] -= r*(predicted[k].1.angular[0]+spin[k][0]);
                }
            }
            let mut next = *impulse;
            let slip = |k:usize| predicted[i].1.linear[k]+drag[i][k]-predicted[j].1.linear[k]-drag[j][k]+surface[k];
            let (sx,sz) = (slip(0),slip(2));
            let det = xx*zz-xz*xz;
            next[0] -= (zz*sx-xz*sz)/det;
            next[2] -= (xx*sz-xz*sx)/det;
            let length = next[0].hypot(next[2]);
            if length>limit { next = next.map(|x| x*limit/length); }
            if area==0. {
                for k in [i,j] {
                    if let Some(r) = members[k].ball_radius() {
                        let gain = r*members[k].inverse[0];
                        spin[k][0] -= gain*(next[2]-impulse[2]);
                        spin[k][2] += gain*(next[0]-impulse[0]);
                    } else if let Some((r,index,[x,z])) = members[k].roller() {
                        let turn = r*members[k].inverse[index]
                            *(z*(next[0]-impulse[0])-x*(next[2]-impulse[2]));
                        spin[k][0] += x*turn;
                        spin[k][2] += z*turn;
                    }
                }
            }
            for k in [0,2] {
                let delta = next[k]-impulse[k];
                drag[i][k] += delta/members[i].mass;
                drag[j][k] -= delta/members[j].mass;
                largest = largest.max(delta.abs()*inv);
            }
            *impulse = next;
        }
        if largest<1e-10 { break; }
    }
    // The scene integrator applies the actual floor force on replay.
    for (i,_,undo,_,impulse,_) in floors {
        for k in [0,2] { drag[i][k] -= undo[k]+impulse[k]; }
    }
    for d in drag { for x in d { *x /= dt; } }
    // Replay in the same local acceleration coordinates as actuator torque.
    for (delta,m) in spin.iter_mut().zip(members) {
        let world = *delta;
        *delta = std::array::from_fn(|i| (0..3).map(|j|
            m.solved.frame.rotation[j*3+i]*world[j]).sum::<f64>()/dt);
    }
}

// Co-moving side faces have no impact speed, but unequal acceleration
// can press them together. Solve the normal and sliding impulses together
// so a push propagates through a row, including faces at an angle.
fn side_pressure(members:&[Member], pairs:&[(usize,usize,(f64,f64))],
    predicted:&[(usize,PartFrame)], dt:f64, drag:&mut [[f64;3]], pressure:&[f64]) {
    if !pairs.iter().any(|&(i,j,_)| [0,2].iter().any(|&k|
        ((predicted[i].1.linear[k]-members[i].solved.frame.linear[k]+dt*drag[i][k])
        -(predicted[j].1.linear[k]-members[j].solved.frame.linear[k]+dt*drag[j][k])).abs()>1e-10)) {
        return;
    }
    let dot = |a:[f64;3],b:[f64;3]| a[0]*b[0]+a[1]*b[1]+a[2]*b[2];
    let mut rows = Vec::new();
    let mut closing = false;
    let relative = |i:usize,j:usize,d:&[[f64;3]]| std::array::from_fn(|k|
        predicted[i].1.linear[k]-predicted[j].1.linear[k]+dt*(d[i][k]-d[j][k]));
    for &(i,j,(mu,_)) in pairs {
        let (a,b) = (&members[i],&members[j]);
        if [a,b].iter().any(|m| m.solved.frame.angular.iter().any(|w|w.abs()>1e-9)) { continue; }
        let Some((n,area)) = pressure_patch(a,b) else {continue};
        let mu = if area>0. {mu} else {0.};
        if n[1].abs()>1e-9 || dot(n,std::array::from_fn(|k|
            a.solved.frame.linear[k]-b.solved.frame.linear[k])).abs()>1e-9 { continue; }
        closing |= dot(n,relative(i,j,drag)) < -1e-10;
        rows.push((i,j,n,mu,0_f64,[0.;3]));
    }
    if !closing { return; }
    // Replace predicted floor drag with a fresh projection after each
    // pressure update. Only the side forces are replayed in the scene.
    let mut floors = Vec::new();
    let mut walls = Vec::new();
    for (i,m) in members.iter().enumerate() {
        let patches = &m.solved.loads.floor_patches;
        let sides = &m.solved.loads.wall_patches;
        let friction = patches.iter().any(|p|p.1>0.);
        if (!friction && sides.is_empty()) || !rows.iter().any(|r|r.0==i || r.1==i) { continue; }
        for (k,&(n,_,_,_)) in sides.iter().enumerate() {
            if sides[..k].iter().any(|p|dot(p.0,n)>1.-1e-9) { continue; }
            let area:f64 = sides.iter().filter(|p|dot(p.0,n)>1.-1e-9).map(|p|p.1).sum();
            walls.push((i,n,area,0_f64,[0_f64;3]));
        }
        if !friction { continue; }
        let external = external_acceleration(m);
        let load = (m.gravity-external[1]-drag[i][1]+pressure[i]).max(0.);
        let area:f64 = patches.iter().map(|p|p.0).sum();
        let free:[f64;3] = std::array::from_fn(|k|m.solved.frame.linear[k]+external[k]*dt);
        floors.push((i,free,load,area,[0.;3]));
    }
    for _ in 0..192 {
        let mut change = 0_f64;
        for &mut (i,free,load,area,ref mut correction) in &mut floors {
            let mut v = free;
            for k in [0,2] {
                drag[i][k] -= correction[k];
                v[k] += drag[i][k]*dt;
            }
            let mut next = [0.;3];
            for &(patch,mu,surface) in &members[i].solved.loads.floor_patches {
                let slip = (surface[0]-v[0]).hypot(surface[2]-v[2]);
                if slip<=1e-14 { continue; }
                let share = (mu*load/slip).min(1./dt)*patch/area;
                for k in [0,2] { next[k] += (surface[k]-v[k])*share; }
            }
            for k in [0,2] {
                next[k] += (free[k]-predicted[i].1.linear[k])/dt;
                change = change.max((next[k]-correction[k]).abs()*dt);
                drag[i][k] += next[k];
            }
            *correction = next;
        }
        // Fixed walls can resist compression but never pull a row back.
        // Retain the reaction during iteration so floor friction only
        // sees the motion that remains after the wall resists the push.
        for &mut (i,n,area,ref mut reaction,ref mut traction) in &mut walls {
            let v = std::array::from_fn(|k|predicted[i].1.linear[k]+drag[i][k]*dt);
            let speed = dot(n,v);
            let delta = (-speed/dt).max(-*reaction);
            *reaction += delta;
            // All coplanar patches see the same slip before wall friction.
            // Weight their contributions by area, not by tile count.
            let mut next = [0.;3];
            for &(normal,patch,mu,belt) in &members[i].solved.loads.wall_patches {
                if dot(normal,n)<=1.-1e-9 { continue; }
                let slip = std::array::from_fn(|k|belt[k]-v[k]+speed*n[k]+dt*traction[k]);
                let length = dot(slip,slip).sqrt();
                if length<=1e-14 { continue; }
                let share = (mu * *reaction/length).min(1./dt)*patch/area;
                for k in 0..3 { next[k] += slip[k]*share; }
            }
            for k in 0..3 {
                drag[i][k] += delta*n[k]+next[k]-traction[k];
                change = change.max((next[k]-traction[k]).abs()*dt);
            }
            *traction = next;
            change = change.max(delta.abs()*dt);
        }
        for &mut (i,j,n,mu,ref mut normal,ref mut tangent) in &mut rows {
            let inv = members[i].mass.recip()+members[j].mass.recip();
            let v = relative(i,j,drag);
            let speed = dot(v,n);
            let delta = (-speed/inv).max(-*normal);
            *normal += delta;
            let mut next = std::array::from_fn(|k| tangent[k]-(v[k]-speed*n[k])/inv);
            let length = dot(next,next).sqrt();
            let limit = mu * *normal;
            if length>limit { next = next.map(|x|x*limit/length); }
            for k in 0..3 {
                let impulse = delta*n[k]+next[k]-tangent[k];
                drag[i][k] += impulse/(dt*members[i].mass);
                drag[j][k] -= impulse/(dt*members[j].mass);
                change = change.max(impulse.abs()*inv);
            }
            *tangent = next;
        }
        if change<1e-12 { break; }
    }
    for (i,_,_,_,correction) in floors {
        for k in [0,2] { drag[i][k] -= correction[k]; }
    }
    for (i,n,_,reaction,traction) in walls {
        for k in 0..3 { drag[i][k] -= reaction*n[k]+traction[k]; }
    }
}

// Correct position independently of velocity. Freeze the initial penetration
// targets so iterating shared contacts doesn't multiply the recovery rate.
fn separate(members:&mut [Member], pairs:&[(usize,usize,(f64,f64))], dt:f64) {
    let mut rows = Vec::new();
    for &(i,j,_) in pairs {
        let (a,b) = (pose(&members[i]),pose(&members[j]));
        let radius = 0.5*(a.size.iter().sum::<f64>()+b.size.iter().sum::<f64>());
        if (0..3).any(|k| (a.position[k]-b.position[k]).abs()>radius) { continue; }
        let Some((normal,depth)) = pair_overlap(&members[i],&members[j])
            else { continue };
        let push = dynamics::overlap_push(depth,dt);
        if push>0. { rows.push((i,j,normal,push,0_f64)); }
    }
    if rows.is_empty() { return; }
    let mut shifts = vec![[0.;3];members.len()];
    for _ in 0..96 {
        let mut largest = 0_f64;
        for &mut (i,j,n,target,ref mut total) in &mut rows {
            let moved = (0..3).map(|k| n[k]*(shifts[i][k]-shifts[j][k])).sum::<f64>();
            let delta = (target-moved).max(-*total);
            *total += delta;
            largest = largest.max(delta.abs());
            let share = members[j].mass/(members[i].mass+members[j].mass);
            for k in 0..3 {
                shifts[i][k] += n[k]*delta*share;
                shifts[j][k] -= n[k]*delta*(1.-share);
            }
        }
        if largest<1e-10 { break; }
    }
    for (m,shift) in members.iter_mut().zip(shifts) {
        for k in 0..3 { m.solved.frame.position[k] += shift[k]; }
    }
}

fn apply_drive_load(frame:&mut PartFrame, h:f64, linear:[f64;3], thrust:[f64;3], angular:[f64;3]) {
    for i in 0..3 {
        let axis = &frame.rotation[3*i..3*i+3];
        frame.linear[i] += h*(linear[i]+(0..3).map(|j|axis[j]*thrust[j]).sum::<f64>());
        frame.angular[i] += h*(0..3).map(|j|axis[j]*angular[j]).sum::<f64>();
    }
}

fn solve(
    scene: &Scene,
    view: &WorldView,
    members: &mut [Member],
    rows: &[scene::Reaction],
    links: &[(usize, usize)],
    mut dt: f64,
    failed: &mut usize,
) -> Result<(), &'static str> {
    let mut drives = Vec::new();
    let mut changes = vec![[[0.; 3]; 2]; members.len()];
    // Linear drives, angular drives, joint projections and prescribed loads.
    let mut degree = vec![[0usize; 4]; members.len()];
    let mut pairs = Vec::new();
    for (row, &(i, j)) in rows.iter().zip(links) {
        if let Some(contact) = row.contact {
            members[i].solved.loads.peers.push(row.second.clone());
            members[j].solved.loads.peers.push(row.first.clone());
            pairs.push((i,j,contact));
            continue;
        }
        let reacts = row.reacts;
        let Some(row) = row.drive.as_deref() else { continue }; // Rocket pose dependency.
        drives.push((row,i,j,reacts));
        if matches!(&row.alignment,Some(scene::Alignment::Position(d)) if d.prescribed_force()) {
            degree[i][3] += 1;
            degree[j][3] += usize::from(reacts);
            continue;
        }
        let axis = usize::from(
            row.angular.is_some()
                || matches!(row.alignment, Some(scene::Alignment::Orientation(_))),
        );
        degree[i][axis] += 1;
        degree[j][axis] += usize::from(reacts);
        if matches!(&row.alignment,Some(scene::Alignment::Position(d)) if !d.centered) {
            degree[i][1] += 1;
            degree[j][1] += usize::from(reacts);
        }
        if matches!(&row.alignment,Some(scene::Alignment::Position(d)) if d.chain_stop()) {
            degree[i][2] += 1;
            degree[j][2] += 1;
        }
    }
    // Only joints sharing an endpoint can disturb a previous projection.
    let mut linked = Vec::new();
    let mut anchors = Vec::new();
    if !drives.is_empty() {
        for (i,m) in members.iter().enumerate() {
            if degree[i][2]==0 { continue; }
            for (k,d) in m.solved.loads.positions.iter().enumerate() {
                if d.chain_stop() {
                    anchors.push((i,k));
                    degree[i][2] += 1;
                }
            }
        }
        for &(row,i,j,_) in &drives {
            if degree[i][2]<=1 && degree[j][2]<=1 { continue; }
            if let Some(scene::Alignment::Position(d)) = &row.alignment {
                if d.chain_stop() { linked.push((d,i,j)); }
            }
        }
    }
    let mut old = vec![[0.; 3]; drives.len()];
    separate(members,&pairs,dt);
    let mut predicted = Vec::with_capacity(members.len());
    let mut hits = Vec::new();
    let mut supported = vec![false;members.len()];
    let mut drag = vec![[0.;3];members.len()];
    let mut rolling = Vec::new();
    let mut pressure = vec![0.;members.len()];
    // External impulses must be visible to the joint solve before
    // enforcing relative velocities. Remove them from per-body flights
    // so collision prediction and partial replays cannot spend them again.
    // Leave contact-only bodies on the continuous acceleration sweep.
    let coupled = |index:usize| degree[index][0]!=0 || degree[index][1]!=0 || degree[index][3]!=0;
    let mut scripted = Vec::new();
    let mut previews = Vec::new();
    for (index,m) in members.iter_mut().enumerate() {
        let loads = &mut m.solved.loads;
        let scripted_load = loads.acceleration!=[0.;3] || loads.local_linear!=[0.;3] ||
            loads.local_angular!=[0.;3] || !loads.world_moments.is_empty();
        if !coupled(index) {
            // Read-only followers need the upcoming velocity, but the
            // reference still integrates its own forces continuously.
            if !scripted_load && loads.water.is_none() && loads.air.is_none() && loads.rockets.is_empty() { continue; }
            if drives.iter().any(|&(row,_,j,reacts)| {
                // LineForce samples separation only, never relative velocity.
                !reacts && j==index && !matches!(&row.alignment,Some(scene::Alignment::Position(d))
                    if d.prescribed_force())
            }) {
                previews.push((index,[0.;3],[0.;3]));
            }
            continue;
        }
        if !scripted_load { continue; }
        scripted.push((index,std::mem::take(&mut loads.acceleration),
            std::mem::take(&mut loads.local_linear),std::mem::take(&mut loads.local_angular),
            std::mem::take(&mut loads.world_moments)));
    }
    let mut water:Vec<_>=members.iter_mut().enumerate().filter_map(|(i,m)|
        m.solved.loads.water.take().map(|grid|(i,grid,m.solved.loads.acceleration[1],coupled(i),0.))).collect();
    let mut water_lift=if water.is_empty() {Vec::new()} else {vec![0.;members.len()]};
    let air: Vec<_> = members.iter_mut().enumerate().filter_map(|(index,m)|
        m.solved.loads.air.take().map(|(field,start)|(index,field,start,m.solved.loads.acceleration[1],coupled(index)))).collect();
    let mut stacked = if (air.is_empty() && water.is_empty()) || pairs.is_empty() {
        Vec::new()
    } else { vec![false;members.len()] };
    let duration = dt;
    let mut followers = Vec::new();
    let mut powered = Vec::new();
    let mut rocket_impulses = Vec::new();
    for (i, member) in members.iter_mut().enumerate() {
        let rockets = &mut member.solved.loads.rockets;
        if rockets.is_empty() { continue; }
        if coupled(i) {
            // Spend the impulse before joint projection, never again during
            // swept flight or when replaying a partial flight after impact.
            for rocket in std::mem::take(rockets) {
                let target = if let Some((id, offset)) = &rocket.follow {
                    let j = rows.iter().zip(links).find_map(|(row,&(a,b))|
                        (a == i && row.second == *id).then_some(b)).ok_or("rocket_target_unavailable")?;
                    Some((j,*offset))
                } else { None };
                powered.push((i,rocket,target));
            }
        }
    }
    for (i, member) in members.iter().enumerate() {
        for (k, rocket) in member.solved.loads.rockets.iter().enumerate() {
            if let Some((target,offset)) = &rocket.follow {
                let j = members.iter().position(|m| m.id == *target).ok_or("rocket_target_unavailable")?;
                followers.push((i,k,j,*offset));
            }
        }
    }
    // Rocket flight uses the post-gravity velocity for the whole substep.
    // Match that timing on connected drives, including one-way followers,
    // but leave unrelated collision peers on their usual parabolic flight.
    let mut impulse_gravity = Vec::new();
    let mut impulse_motion = Vec::new();
    if !powered.is_empty() || previews.iter().any(|&(i,_,_)| !members[i].solved.loads.rockets.is_empty()) {
        impulse_motion.resize(members.len(), false);
        let marked = &mut impulse_motion;
        for &(i,_,_) in &powered { marked[i] = true; }
        for &(i,_,_) in &previews {
            marked[i] = !members[i].solved.loads.rockets.is_empty();
        }
        loop {
            let mut changed = false;
            for &(_,i,j,reacts) in &drives {
                if marked[j] && !marked[i] {
                    marked[i] = true;
                    changed = true;
                } else if reacts && marked[i] && !marked[j] {
                    marked[j] = true;
                    changed = true;
                }
            }
            if !changed { break; }
        }
        for (i,m) in members.iter().enumerate() {
            if marked[i] && coupled(i) && m.gravity != 0. {
                impulse_gravity.push((i,m.gravity));
            }
        }
    }
    while dt > 1e-12 {
        let h = dt.min(1. / 240.);
        // Read all targets before advancing any body, including mutual pursuit.
        for &(i,k,j,offset) in &followers {
            let origin = members[j].solved.frame.position;
            members[i].solved.loads.rockets[k].goal = std::array::from_fn(|a| origin[a]+offset[a]);
        }
        // A resting stack shares vertical motion through contact pressure.
        // Detect it before either fluid predicts independent body motion.
        if !stacked.is_empty() {
            stacked.fill(false);
            for &(i,j,_) in &pairs {
                let (a,b) = (&members[i],&members[j]);
                let (p,q) = (&a.solved.frame,&b.solved.frame);
                if (p.linear[1]-q.linear[1]).abs()>1e-9 ||
                    [p,q].iter().any(|f| f.angular[0].hypot(f.angular[2])>1e-9) {continue;}
                if pressure_patch(a,b).is_some_and(|(n,_)| n[1].abs()>1.-1e-9) {
                    stacked[i] = true;
                    stacked[j] = true;
                }
            }
        }
        // Clear the previous slice's continuous forces before composing
        // water and air again. Neither should overwrite the other's lift.
        for &(index,_,_,baseline,_) in &air {
            members[index].solved.loads.acceleration[1]=baseline;
        }
        for (index,grid,baseline,jointed,lift) in &mut water {
            let m=&mut members[*index];
            m.solved.loads.acceleration[1]=*baseline;
            let before=m.solved.frame.linear[1];
            let shared=*jointed || (!stacked.is_empty() && stacked[*index]);
            m.solved.loads.water_step(grid,&mut m.solved.frame,m.size,m.gravity,h,shared);
            *lift=m.solved.frame.linear[1]-before;
            water_lift[*index]=*lift;
            m.solved.frame.linear[1]=before;
            if !*jointed {
                m.solved.loads.acceleration[1]+=*lift/h;
            }
        }
        for (index,world,thrust,torque,moments) in &scripted {
            let Solved { frame,loads,.. } = &mut members[*index].solved;
            let mut linear = *world;
            let angular = loads.resolve_moments(moments,*torque,&frame.rotation,duration-dt,h,&mut linear);
            apply_drive_load(frame,h,linear,*thrust,angular);
        }
        for &(index,field,start,_,coupled) in &air {
            let m = &mut members[index];
            let shape = m.solved.loads.primitive.unwrap_or(1) as u8;
            let vertical = m.solved.frame.linear[1];
            field.apply_owned(&mut m.solved.frame,m.size,shape,m.mass,
                m.solved.loads.joint_inertia(m.inverse),m.solved.loads.moving_mesh.as_deref(),h,start+(duration-dt));
            // Apply pressure continuously through co-moving faces, even
            // when it exceeds gravity. Joint drives still need the impulse.
            if !stacked.is_empty() && stacked[index] && !coupled {
                m.solved.loads.acceleration[1] += (m.solved.frame.linear[1]-vertical)/h;
                m.solved.frame.linear[1] = vertical;
            }
        }
        // Air samples actual body motion, not the temporary velocity
        // change that lets joints react to differential buoyancy.
        for &(index,_,_,jointed,lift) in &water {
            if jointed { members[index].solved.frame.linear[1]+=lift; }
        }
        for (index,rocket,target) in &mut powered {
            *failed = *index;
            if let Some((j,offset)) = *target {
                let origin = members[j].solved.frame.position;
                rocket.goal = std::array::from_fn(|a| origin[a]+offset[a]);
            }
            let m = &mut members[*index];
            let Solved {frame,loads,..} = &mut m.solved;
            // Steering sees free fall, but flight still integrates gravity.
            frame.linear[1] -= m.gravity*h;
            rocket.apply(frame,m.mass,(m.inverse,loads.inverse_tensor()),duration-dt,h,&mut rocket_impulses)?;
            frame.linear[1] += m.gravity*h;
        }
        for (index,linear,angular) in &mut previews {
            let m = &mut members[*index];
            let Solved {frame,loads,..} = &mut m.solved;
            *linear = frame.linear;
            *angular = frame.angular;
            let mut a = loads.acceleration;
            let spin = loads.moments_at(&frame.rotation,duration-dt,h,&mut a);
            apply_drive_load(frame,h,a,loads.local_linear,spin);
            for rocket in &loads.rockets {
                *failed = *index;
                frame.linear[1] -= m.gravity*h;
                rocket.apply(frame,loads.mass,(loads.inverse_moments,loads.inverse_tensor()),
                    duration-dt,h,&mut rocket_impulses)?;
                frame.linear[1] += m.gravity*h;
            }
        }
        old.fill([0.; 3]);
        for pass in 0..96 {
            if drives.is_empty() { break; }
            let mut largest = 0_f64;
            changes.fill([[0.; 3]; 2]);
            for (&(row,i,j,reacts), previous) in drives.iter().zip(&mut old) {
                if pass != 0 && matches!(&row.alignment,Some(scene::Alignment::Position(d))
                    if d.prescribed_force()) { continue; }
                *failed = i;
                let (a, b) = (&members[i], &members[j]);
                let (p, q) = (&a.solved.frame, &b.solved.frame);
                // A one-way drive follows the live reference pose and velocity,
                // but the reference contributes no compliance or recoil to this row.
                let (mass_b, inv_b) = if reacts {
                    (b.mass, b.inverse)
                } else {
                    (f64::INFINITY, [0.; 3])
                };
                let axis = usize::from(
                    row.angular.is_some()
                        || matches!(row.alignment, Some(scene::Alignment::Orientation(_))),
                );
                let shared = |k:usize| degree[i][k].max(if reacts { degree[j][k] } else { 0 }).max(1);
                let relax = 1. / shared(axis) as f64;
                let spin_a = (a.inverse,a.solved.loads.inverse_tensor());
                let spin_b = (inv_b,if reacts {b.solved.loads.inverse_tensor()} else {None});
                let (next, da, db) = if let Some(scene::Alignment::Position(d)) = &row.alignment {
                    let relax = if d.centered {
                        relax
                    } else {
                        relax.min(1. / shared(1) as f64)
                    };
                    let (next, wa, wb) = d.solve_point(
                        p,
                        a.mass,
                        spin_a,
                        a.solved.loads.center_offset(),
                        h,
                        0.,
                        *previous,
                        relax,
                        Some((q, mass_b, spin_b,b.solved.loads.center_offset())),
                    )?;
                    for k in 0..3 {
                        changes[i][1][k] += wa[k];
                        changes[j][1][k] -= wb[k];
                        largest = largest.max(wa[k].abs()).max(wb[k].abs());
                    }
                    let impulse: [f64; 3] = if d.torque_only() { [0.;3] }
                        else { std::array::from_fn(|k| next[k] - previous[k]) };
                    (
                        next,
                        impulse.map(|x| x / a.mass),
                        impulse.map(|x| x / mass_b),
                    )
                } else if let Some(scene::Alignment::Orientation(d)) = &row.alignment {
                    d.pair(p, spin_a, q, spin_b, h, *previous, relax)?
                } else if let Some(d) = &row.linear {
                    let inv = 1. / a.mass + 1. / mass_b;
                    let relative = std::array::from_fn(|k| p.linear[k] - q.linear[k]);
                    let next = d.project(&q.rotation, relative, h * inv, *previous, relax);
                    let impulse: [f64; 3] = std::array::from_fn(|k| (next[k] - previous[k]) / inv);
                    (
                        next,
                        impulse.map(|x| x / a.mass),
                        impulse.map(|x| x / mass_b),
                    )
                } else if let Some((target, limit)) = row.angular {
                    crate::rust_host::frame_phases::local_physics::pair_spin(
                        (&p.rotation, spin_a, p.angular),
                        (&q.rotation, spin_b, q.angular),
                        target,
                        limit * h,
                        *previous,
                        relax,
                    )?
                } else {
                    continue;
                };
                *previous = next;
                for k in 0..3 {
                    changes[i][axis][k] += da[k];
                    changes[j][axis][k] -= db[k];
                    largest = largest.max(da[k].abs()).max(db[k].abs());
                }
            }
            for (m, change) in members.iter_mut().zip(&changes) {
                for k in 0..3 {
                    m.solved.frame.linear[k] += change[0][k];
                    m.solved.frame.angular[k] += change[1][k];
                }
            }
            if largest < 1e-11 {
                break;
            }
        }
        for &(row,i,j,_) in &drives {
            if let Some(scene::Alignment::Position(d)) = &row.alignment {
                let [a,b] = members.get_disjoint_mut([i,j]).expect("distinct hinge ends");
                d.drive_joint(&mut a.solved.frame,a.mass,a.solved.loads.joint_inertia(a.inverse),
                    Some((&mut b.solved.frame,b.mass,b.solved.loads.joint_inertia(b.inverse))),duration-dt,h);
            }
        }
        for &(index,linear,angular) in &previews {
            let frame = &mut members[index].solved.frame;
            frame.linear = linear;
            frame.angular = angular;
        }
        // Only parabolic flights trade the water impulse for continuous
        // acceleration. Rocket drives already balanced lift against gravity
        // at the start of the step, including on passive followers.
        for &(index,_,_,jointed,lift) in &water {
            if jointed && !impulse_motion.get(index).copied().unwrap_or(false) {
                let m=&mut members[index];
                m.solved.frame.linear[1]-=lift;
                m.solved.loads.acceleration[1]+=lift/h;
            } else {
                water_lift[index] = 0.;
            }
        }
        // The solve used velocities relative to free fall. Restore that
        // common velocity now, and don't integrate gravity again on replays.
        for &(i,g) in &impulse_gravity {
            members[i].solved.frame.linear[1] -= g*h;
            members[i].gravity = 0.;
        }
        let mut remaining = h;
        for _ in 0..32 {
            use crate::rust_host::frame_phases::local_physics::{owned_pair_hit,owned_pair_impulse,PairImpulse};
            if remaining<=1e-12 { break; }
            // References are sampled at the start of the whole frame. All
            // predictions and replays of this slice share the same clock.
            let start_time = (duration-dt)+(h-remaining);
            predicted.clear();
            for (index,m) in members.iter_mut().enumerate() {
                *failed = index;
                let Solved { frame,path,loads } = &mut m.solved;
                predicted.push((path.len(),step_in_scene(scene,view,&m.id,&m.root,frame,m.size,
                    remaining,m.gravity,loads,path,!loads.peers.is_empty() || !scene.listeners.is_empty(),start_time)?));
            }
            resting_support(members,&pairs,&predicted,&mut supported);
            stack_drag(members,&pairs,&predicted,&supported,remaining,&mut drag,&mut pressure,&mut rolling);
            side_pressure(members,&pairs,&predicted,remaining,&mut drag,&pressure);
            // Reintegrate with the weight balanced by the support force,
            // preserving lateral contacts, drives and the actual traced path.
            for (i,m) in members.iter_mut().enumerate() {
                // Balance the predicted normal impulse, including local
                // thrust and world forces, for both full and partial replays.
                if supported[i] && drag[i][1]==0. && predicted[i].1.linear[1] < -1e-9 {
                    drag[i][1] = -predicted[i].1.linear[1]/remaining;
                }
                let turn = rolling.get(i).copied().unwrap_or_default();
                if drag[i]==[0.;3] && pressure[i]==0. && turn==[0.;3] { continue; }
                *failed = i;
                let (checkpoint,end) = &mut predicted[i];
                let Solved { frame,path,loads } = &mut m.solved;
                path.truncate(*checkpoint);
                let gravity = m.gravity;
                loads.stack_pressure = pressure[i];
                let angular = loads.local_angular;
                loads.local_angular = std::array::from_fn(|k|angular[k]+turn[k]);
                let acceleration = loads.acceleration;
                loads.acceleration = std::array::from_fn(|k| acceleration[k]+drag[i][k]);
                *end = step_in_scene(scene,view,&m.id,&m.root,frame,m.size,remaining,gravity,loads,path,true,start_time)?;
                loads.stack_pressure = 0.;
                loads.local_angular = angular;
                loads.acceleration = acceleration;
            }
            let sweep = |i:usize| {
                let m = &members[i];
                (&m.solved.path[predicted[i].0..],m.size,pose(m).shape,
                    (m.solved.loads.center_offset(),m.solved.loads.mesh_tensor.as_deref()),m.solved.loads.moving_mesh.as_deref())
            };
            hits.clear();
            let mut elapsed = remaining;
            for &(i,j,contact) in &pairs {
                if let Some((t,p,other,n)) = owned_pair_hit(sweep(i),sweep(j)) {
                    elapsed = elapsed.min(t);
                    hits.push((t,i,j,contact,p,n,PairImpulse::default()));
                    if let Some(end) = other {
                        hits.push((t,i,j,contact,end,n,PairImpulse::default()));
                    }
                }
            }
            hits.retain(|hit| hit.0 <= elapsed+1e-10);
            for (index,(m,(checkpoint,end))) in members.iter_mut().zip(predicted.drain(..)).enumerate() {
                *failed = index;
                let Solved { frame,path,loads } = &mut m.solved;
                if elapsed>=remaining {
                    *frame = end;
                    if scene.listeners.is_empty() { path.truncate(checkpoint); }
                } else {
                    path.truncate(checkpoint);
                    if elapsed>1e-12 {
                        let gravity = m.gravity;
                        loads.stack_pressure = pressure[index];
                        let angular = loads.local_angular;
                        if let Some(turn) = rolling.get(index) {
                            loads.local_angular = std::array::from_fn(|k|angular[k]+turn[k]);
                        }
                        let acceleration = loads.acceleration;
                        loads.acceleration = std::array::from_fn(|k| acceleration[k]+drag[index][k]);
                        *frame = step_in_scene(scene,view,&m.id,&m.root,frame,m.size,elapsed,
                            gravity,loads,path,!scene.listeners.is_empty(),start_time)?;
                        loads.stack_pressure = 0.;
                        loads.local_angular = angular;
                        loads.acceleration = acceleration;
                    }
                }
            }
            remaining -= elapsed;
            if hits.is_empty() { break; }
            // Freeze all restitution targets before any impulse changes a shared body.
            for (_,i,j,contact,p,n,state) in &mut hits {
                *state = PairImpulse::new(&members[*i].solved.frame,&members[*j].solved.frame,*p,*n,contact.1,
                    [pose(&members[*i]),pose(&members[*j])],
                    [*i,*j].map(|k| { let loads=&members[k].solved.loads; (loads.center_offset(),loads.mesh_tensor.as_deref()) }));
            }
            for pass in 0..96 {
                let mut change = 0_f64;
                for (_,i,j,contact,p,n,state) in &mut hits {
                    let [a,b] = members.get_disjoint_mut([*i,*j]).expect("distinct contact endpoints");
                    change = change.max(owned_pair_impulse((&mut a.solved.frame,a.mass,a.inverse),
                        (&mut b.solved.frame,b.mass,b.inverse),*p,*n,contact.0,state));
                }
                if pass==0 && change==0. && elapsed<=1e-12 { return Err("moving_contact_stalled"); }
                if change<1e-11 { break; }
            }
        }
        if remaining>1e-12 { return Err("moving_contact_budget"); }
        for &(i,g) in &impulse_gravity { members[i].gravity = g; }
        for &(row,i,j,_) in &drives {
            if let Some(scene::Alignment::Position(d)) = &row.alignment {
                let [a,b] = members.get_disjoint_mut([i,j]).expect("distinct constraint ends");
                // Replaying lift as continuous acceleration changes the
                // displacement after the velocity solve. Restore hard
                // distance bounds without applying the drive a second time.
                if !d.has_stops() {
                    if d.chain_stop() && !water.is_empty() && water_lift[i]!=water_lift[j] {
                        d.settle_link(&mut a.solved.frame,a.mass,a.solved.loads.joint_inertia(a.inverse),
                            Some((&mut b.solved.frame,b.mass,b.solved.loads.joint_inertia(b.inverse))),0.);
                    }
                    continue;
                }
                d.project_stops(&mut a.solved.frame,a.mass,a.solved.loads.joint_inertia(a.inverse),
                    Some((&mut b.solved.frame,b.mass,b.solved.loads.joint_inertia(b.inverse))),0.,h);
            }
        }
        // Reconcile shared pivots without reapplying motors or friction.
        // Anchors are sampled at the same instant as the completed flight.
        if !linked.is_empty() {
            for _ in 0..32 {
                let mut changed = false;
                for &(d,i,j) in &linked {
                    let [a,b] = members.get_disjoint_mut([i,j]).expect("distinct joint ends");
                    let (p,q) = (a.solved.frame.clone(),b.solved.frame.clone());
                    d.settle_link(&mut a.solved.frame,a.mass,a.solved.loads.joint_inertia(a.inverse),
                        Some((&mut b.solved.frame,b.mass,b.solved.loads.joint_inertia(b.inverse))),0.);
                    changed |= p.changed_by_joint(&a.solved.frame) || q.changed_by_joint(&b.solved.frame);
                }
                for &(i,k) in &anchors {
                    let m = &mut members[i];
                    let p = m.solved.frame.clone();
                    m.solved.loads.positions[k].settle_link(&mut m.solved.frame,m.mass,m.solved.loads.joint_inertia(m.inverse),
                        None,duration-dt+h);
                    changed |= p.changed_by_joint(&m.solved.frame);
                }
                if !changed { break; }
            }
        }
        dt -= h;
    }
    Ok(())
}
