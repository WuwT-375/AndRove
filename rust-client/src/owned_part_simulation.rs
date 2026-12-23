//! World-owner simulation for a bounded set of authored, received-owned boxes.
//! Teleports preserve momentum. Only successful physical steps produce touches.
use super::*;
use crate::{
    owned_part_dynamics as dynamics,
    owned_part_scene::{self as scene, Scene},
};
use crate::character_contacts::CharacterPart;
use crate::contact_reports::ContactReports;
use scene::PosedPrimitive;

#[path = "owned_part_reactions.rs"]
mod reactions;

// The geometric center can move by twice its distance from the pivot.
fn offset_margin([x,y,z]:[f64;3])->f64 {
    2.*(x*x+y*y+z*z).sqrt()
}

fn sweep_radius(size:[f64;3],shape:i64)->f64 {
    let factor=if matches!(shape,3|4) {1.} else {0.5};
    factor*size[0].hypot(size[1]).hypot(size[2])+1e-5
}

// The replay solver samples one rigid turntable at the projected mass
// center. Match that velocity in the stack solver before clamping friction.
// Separate belts and mixed materials still act at their individual patches.
fn stack_surface_velocity(loads:&dynamics::Loads, body:&PosedPrimitive,
    n:[f64;3], tiles:impl Iterator<Item=(usize,f64)>+Clone) -> Option<[f64;3]> {
    let (first,plane) = tiles.clone().next()?;
    if tiles.clone().any(|(_,h)| (h-plane).abs()>=1e-6) { return None; }
    let offset = loads.sweep_offset(body.size);
    let center:[f64;3] = std::array::from_fn(|i| body.position[i]+
        (0..3).map(|k| body.rotation[3*i+k]*offset[k]).sum::<f64>());
    let depth = (0..3).map(|i| n[i]*center[i]).sum::<f64>()-plane;
    let foot = std::array::from_fn(|i| center[i]-depth*n[i]);
    crate::rust_host::frame_phases::local_physics::shared_footprint(
        loads,foot,n,tiles.map(|t|t.0),false).then(|| loads.belt(first,foot,n))
}

// A belt, ramp or rebound can redirect the body outside its free-flight
// envelope. Grow the query monotonically and replay only when new colliders
// enter it. Never publish touches from a discarded trajectory.
fn step_in_scene(scene: &Scene, view: &WorldView, id: &str, root: &str,
    frame: &PartFrame, size: [f64;3], dt: f64, gravity: f64, loads: &mut dynamics::Loads,
    path: &mut reactions::Path, trace: bool, start_time:f64) -> Result<PartFrame,&'static str> {
    let (mut low,mut high) = dynamics::motion_bounds(frame.position,frame.linear,dt,gravity,loads);
    let margin=offset_margin(loads.sweep_offset(size));
    low=low.map(|v|v-margin);
    high=high.map(|v|v+margin);
    let mut piece_shapes=Vec::new();
    let mut materials=Vec::new();
    let mut geometry = scene.sweep_geometry(view,id,root,size,(low,high),&loads.peers,&mut piece_shapes,&mut loads.hulls,&mut materials)?;
    // Isolated ballistic paths have no collision or drive that can
    // redirect them into water outside the predicted envelope.
    if loads.water.is_some() && geometry.is_empty() && loads.peers.is_empty()
        && loads.air.is_none() && !scene.forces.contains_key(id) {
        let radius=sweep_radius(size,loads.primitive.unwrap_or(1));
        let (lo,hi)=(low.map(|v|v-radius),high.map(|v|v+radius));
        if loads.water.as_ref().is_some_and(|w|!w.may_overlap(lo,hi)) && !scene.pool_overlaps(lo,hi) {
            loads.water=None;
        }
    }
    let start_len = path.len();
    let padding = size.into_iter().fold(f64::INFINITY,f64::min).max(1.);
    for _ in 0..8 {
        path.truncate(start_len);
        scene.surface_contacts(view,id,&geometry,loads,&materials);
        for &(index,shape) in &piece_shapes {
            if loads.shapes.len()<=index {loads.shapes.resize(index+1,1);}
            loads.shapes[index]=shape;
        }
        loads.floor_patches.clear();
        loads.ceiling_patches.clear();
        loads.wall_patches.clear();
        let shape = loads.primitive.unwrap_or(1);
        if !loads.peers.is_empty() && matches!(shape,1..=4) {
            let body = PosedPrimitive { position:frame.position,rotation:frame.rotation,size,shape };
            let spinning = loads.belts.iter().any(|b| b.angular[1]!=0.);
            let rolling = loads.belts.iter().any(|b| b.angular[0]!=0. || b.angular[2]!=0.);
            let mut walls = Vec::new();
            let (mut floors,mut ceilings) = (Vec::new(),Vec::new());
            for (i,surface) in geometry.iter().enumerate() {
                let b = surface.bounds;
                let floor = PosedPrimitive { position:b.center,rotation:b.rotation,
                    size:b.half_size.map(|v| v*2.),shape:loads.shapes.get(i).copied().unwrap_or(1) as i64 };
                use crate::rust_host::frame_phases::local_physics::{owned_mesh_support_patch,owned_support_patch};
                let patch=match loads.hulls.binary_search_by_key(&i,|p|p.0) {
                    Ok(k)=>match loads.moving_mesh.as_deref() {
                        Some(source)=>crate::rust_host::frame_phases::local_physics::owned_mesh_pair_support(
                            &body,source,&loads.hulls[k].1),
                        None=>owned_mesh_support_patch(&body,&loads.hulls[k].1),
                    },
                    Err(_) if loads.moving_mesh.is_some()=>
                        crate::rust_host::frame_phases::local_physics::owned_compound_patch(
                            &body,&floor,loads.moving_mesh.as_deref(),None)
                            .filter(|p|p.1>0. && p.3<=0.05).map(|(n,a,p,_)|(n,a,p)),
                    Err(_)=>owned_support_patch(&body,&floor),
                };
                if let Some((n,area,point)) = patch {
                    if n[1]>1.-1e-9 && frame.linear[1].abs()<1e-9 {
                        loads.floor_patches.push((area,loads.contacts[i].0,loads.belt(i,point,[0.,1.,0.])));
                        if spinning { floors.push((i,point[1])); }
                    } else if n[1]< -1.+1e-9 && frame.linear[1].abs()<1e-9 {
                        loads.ceiling_patches.push((area,loads.contacts[i].0,loads.belt(i,point,[0.,-1.,0.])));
                        if spinning { ceilings.push((i,-point[1])); }
                    } else if n[1].abs()<1e-9 && (n[0]*frame.linear[0]+n[2]*frame.linear[2]).abs()<1e-9 {
                        loads.wall_patches.push((n,area,loads.contacts[i].0,loads.belt(i,point,n)));
                        if rolling { walls.push((i,n,point)); }
                    }
                }
            }
            if spinning {
                if let Some(v) = stack_surface_velocity(loads,&body,[0.,1.,0.],floors.into_iter()) {
                    for patch in &mut loads.floor_patches { patch.2 = v; }
                }
                if let Some(v) = stack_surface_velocity(loads,&body,[0.,-1.,0.],ceilings.into_iter()) {
                    for patch in &mut loads.ceiling_patches { patch.2 = v; }
                }
            }
            for (k,&(_,n,_)) in walls.iter().enumerate() {
                let dot = |v:[f64;3]| (0..3).map(|i|n[i]*v[i]).sum::<f64>();
                if walls[..k].iter().any(|w|dot(w.1)>1.-1e-9) { continue; }
                let tiles = walls.iter().filter(|w|dot(w.1)>1.-1e-9).map(|w|(w.0,dot(w.2)));
                if let Some(v) = stack_surface_velocity(loads,&body,n,tiles) {
                    for patch in &mut loads.wall_patches {
                        if dot(patch.0)>1.-1e-9 { patch.3 = v; }
                    }
                }
            }
        }
        let (mut min,mut max) = (low,high);
        // Even with no initial contacts, a motor can leave the predicted
        // bounds and return before the end of the frame.
        let track_bounds = !geometry.is_empty() || (!scene.disjoint_flight &&
            (loads.water.is_some() || loads.air.is_some() || !loads.rockets.is_empty() || !loads.positions.is_empty() || loads.servo.iter().chain(&loads.extra_linear)
                .any(|s| s.max_force.contains(&f64::INFINITY))));
        let result = dynamics::step_interval(frame,size,dt,gravity,loads,&geometry,&mut |start,end,duration| {
            if track_bounds {
                for i in 0..3 {
                    min[i] = min[i].min(start.position[i]).min(end[i]);
                    max[i] = max[i].max(start.position[i]).max(end[i]);
                }
            }
            if trace && (!loads.peers.is_empty() || start.position != end || start.angular != [0.;3]) {
                path.push((start.clone(),end,duration));
            }
        },start_time)?;
        if !track_bounds || (0..3).all(|i|
            min[i].min(result.position[i]) >= low[i]-padding &&
            max[i].max(result.position[i]) <= high[i]+padding) {
            return Ok(result);
        }
        for i in 0..3 {
            low[i] = min[i].min(result.position[i]);
            high[i] = max[i].max(result.position[i]);
        }
        let expanded = scene.sweep_geometry(view,id,root,size,(low,high),&loads.peers,&mut piece_shapes,&mut loads.hulls,&mut materials)?;
        if expanded.len()==geometry.len() { return Ok(result); }
        geometry = expanded;
    }
    path.truncate(start_len);
    Err("collision_path_budget")
}

/// How near a character part may come to a Seat and still touch it: a
/// character standing or landing on a seat (a CanCollide one holds it on top,
/// face to face) sits down in Roblox; Rove's controller can rest a hair above
/// the face.
const SEAT_CONTACT_MARGIN: f64 = 0.1;
/// How near a character part may come to a collidable part and still touch
/// it. Walking into a wall presses a Roblox character's parts onto its face
/// and fires Touched (weird strict dad's lobby gates are solid walls you walk
/// into); Rove's controller holds the body as a 0.75-stud round column, so a
/// 1-stud-deep torso or root walking face first stops 0.25 short of the face.
const COLLIDE_CONTACT_MARGIN: f64 = 0.3;

struct Body {
    intent: Value,
    frame: PartFrame,
    at: f64,
}

impl Body {
    // Never write a predicted pose into the received listener cache.
    fn posed_listener(&self, view: &WorldView, item: &scene::Item) -> Option<scene::Item> {
        let node = view.read_only_node(&item.id)?;
        let revision = self.intent["received_sequence"].as_u64()?;
        let scope = owner(&self.intent["received_owner"])?;
        if revision > view.sequence()
            || node.created_sequence()? != self.intent["created_sequence"].as_u64()?
            || node.property("NetworkOwnerV3").as_ref().and_then(owner) != Some(scope)
            || newer_part_state(&node, revision)
        {
            return None;
        }
        let mut posed = item.clone();
        posed.bounds = Some(rove_client_core::physics::OrientedBox::new(
            self.frame.position, item.bounds?.half_size, self.frame.rotation,
        ).ok()?);
        Some(posed)
    }
}
#[derive(Default)]
pub(crate) struct Step {
    pub parts: Vec<PartFrame>,
    pub contacts: Vec<Vec<u8>>,
    /// Parts a script wrote this tick (a write wakes a sleeping part).
    pub written: Vec<u64>,
}
/// How long a part the client was just given stays awake (at the send rate
/// that is three sends, as a real client sends it before it sleeps).
const GRANT_AWAKE_SECONDS: f64 = 0.25;
const GRANT_LIMIT: usize = 4096;
const GRANT_RETRY_SECONDS: f64 = 2.;
pub(crate) struct Simulation {
    bodies: BTreeMap<String, Body>,
    scene: Scene,
    dirty: bool,
    pose_changes: HashSet<String>,
    scene_builds: u64,
    scene_pose_refreshes: u64,
    active: BTreeMap<(String, String), (u64, u64)>,
    steps: u64,
    seconds: f64,
    discarded_seconds: f64,
    begins: u64,
    ends: u64,
    skipped: BTreeMap<&'static str, u64>,
    last_contact_check: Value,
    contact_samples: Vec<Value>,
    character: CharacterContacts,
    listeners: scene::ListenerIndex,
    /// Touch reports for owned parts (sent about ten times a second).
    reports: ContactReports,
    /// Parts whose network owner arrived since the last tick.
    grants: Vec<String>,
    /// Candidates not (yet) ours, rechecked until the deadline: the owner
    /// can arrive a moment after the part.
    grant_retries: BTreeMap<String, f64>,
    /// Parts given to this client that no script moves: their received pose
    /// goes out until they sleep, as a real client's do (id -> (intent, until)).
    waking: BTreeMap<String, (Value, f64)>,
    granted_parts_sent: u64,
    grant_candidates: u64,
    grant_rejected: BTreeMap<&'static str, u64>,
    grant_samples: Vec<Value>,
}
/// Own-character touches: (character part, listener) pairs in contact, with
/// both parts' creation sequences.
#[derive(Default)]
struct CharacterContacts {
    active: BTreeMap<(String, String), (u64, u64)>,
    checks: u64,
    begins: u64,
    ends: u64,
    packets: u64,
    parts: usize,
    skipped: BTreeMap<&'static str, u64>,
    samples: Vec<Value>,
    listeners: usize,
    reports: ContactReports,
}
impl Default for Simulation {
    fn default() -> Self {
        Self {
            bodies: BTreeMap::new(),
            scene: Scene::default(),
            dirty: true,
            pose_changes: HashSet::new(),
            scene_builds: 0,
            scene_pose_refreshes: 0,
            active: BTreeMap::new(),
            steps: 0,
            seconds: 0.,
            discarded_seconds: 0.,
            begins: 0,
            ends: 0,
            skipped: BTreeMap::new(),
            last_contact_check: Value::Null,
            contact_samples: Vec::new(),
            character: CharacterContacts::default(),
            listeners: scene::ListenerIndex::default(),
            reports: ContactReports::default(),
            grants: Vec::new(),
            grant_retries: BTreeMap::new(),
            waking: BTreeMap::new(),
            granted_parts_sent: 0,
            grant_candidates: 0,
            grant_rejected: BTreeMap::new(),
            grant_samples: Vec::new(),
        }
    }
}
impl Simulation {
    /// Compatibility path ported from the exact Python CP10 source snapshot:
    /// owned_part_contacts.py a5c92806..., isr_sender.py 162f05dc.... Contacts
    /// follow the authored pose that the transport sends, with no isolated-body
    /// force integration. This is an explicit model, not native solver parity.
    pub fn advance_submitted(
        &mut self, owner: &mut OwnedPartPoses, view: &WorldView,
        parents: &HashMap<String,String>, scope: u64, legacy: bool,
    ) -> Step {
        let parts = owner.prepare(view,parents,scope,legacy);
        let mut output = Step {written:parts.iter().map(|p| p.id).collect(), parts, contacts:vec![]};
        if !legacy { self.active.clear(); return output; }
        self.active.retain(|(a,b),(ga,gb)| {
            view.read_only_node(a).and_then(|n|n.created_sequence())==Some(*ga)
                && view.read_only_node(b).and_then(|n|n.created_sequence())==Some(*gb)
                && scene::field(view,a,"NetworkOwnerV3").as_ref().and_then(super::owner)==Some(scope)
                && scene::field(view,a,"Anchored")==Some(json!(false))
                && scene::field(view,b,"Anchored")==Some(json!(true))
        });
        if output.parts.is_empty() { return output; }
        self.refresh_scene(view, parents);
        if self.scene.overflow { self.skip("listener_budget"); return output; }
        let mut updated=self.active.clone();
        let mut transitions=vec![];
        for frame in &output.parts {
            let id=format!("{}:{}",frame.id>>32,frame.id as u32);
            updated.retain(|(a,_),_|a!=&id);
            let Some(root)=scene::workspace(view,&id) else {continue;};
            let Some(shape)=scene::touch_shape(view,&id) else {continue;};
            let Some(filter) = self.scene.touch_filter(view, &root, &id) else { continue };
            let Some(size)=scene::size(view,&id) else {continue;};
            let query=PosedPrimitive{position:frame.position,rotation:frame.rotation,size,shape};
            let Some(generation)=view.read_only_node(&id).and_then(|n|n.created_sequence()) else {continue;};
            for target in &self.scene.listeners {
                if target.workspace!=root || target.id==id || !target.supported {continue;}
                let Some(bounds)=target.bounds else {continue;};
                let Some(other)=parse_guid(&target.id) else {continue;};
                let Some(target_generation)=view.read_only_node(&target.id).and_then(|n|n.created_sequence()) else {continue;};
                let pair=(id.clone(),target.id.clone());
                let Some(allowed) = filter.allows(target) else { continue };
                let overlap = allowed && target.overlaps(&query);
                if overlap {updated.insert(pair.clone(),(generation,target_generation));}
                if overlap!=self.active.contains_key(&pair) {
                    transitions.push((((frame.id>>32)as u32,frame.id as u32),other,overlap));
                    if self.contact_samples.len()<8 {
                        self.contact_samples.push(json!({"source":id,"target":target.id,
                            "submitted_position":frame.position,"target_center":bounds.center,
                            "began":overlap,"source_owner":scope,"model":"python_submitted_pose"}));
                    }
                }
            }
        }
        if !transitions.is_empty() {
            let packets = transitions.chunks(crate::contact_reports::MAX_RECORDS_PER_PACKET)
                .map(rove_client_core::replication_out::contact_batch).collect::<Result<Vec<_>,_>>();
            match packets {
                Ok(packets)=>{
                    self.begins+=transitions.iter().filter(|v|v.2).count()as u64;
                    self.ends+=transitions.iter().filter(|v|!v.2).count()as u64;
                    output.contacts.extend(packets);
                },
                Err(_)=>{self.skip("contact_reference_invalid");return output;}
            }
        }
        self.active=updated;
        output
    }
    pub(super) fn water_grid(&self) -> Option<&Arc<crate::save_game::terrain::Liquid>> {
        self.scene.water.as_ref().filter(|grid| !grid.empty())
    }
    pub(super) fn receive_water(&mut self,packet:&[u8]) {
        let water=self.scene.water.get_or_insert_with(Default::default);
        if let Some(grid)=Arc::get_mut(water) { grid.receive(packet); }
    }
    fn refresh_scene(&mut self, view: &WorldView, parents: &HashMap<String, String>) {
        if self.pose_changes.iter().any(|id|view.class_name(id)==Some("Terrain")) { self.dirty=true; }
        if self.dirty {
            let water=self.scene.water.take();
            self.scene.rebuild(view, parents);
            self.scene.water=water;
            self.scene_builds += 1;
            self.dirty = false;
        } else if !self.pose_changes.is_empty() {
            self.scene.refresh_poses(view, &self.pose_changes);
            self.scene_pose_refreshes += 1;
        }
        self.scene.refresh_listener_bounds(view);
        self.pose_changes.clear();
    }
    pub fn observe_replication(&mut self, record: &SessionRecord) {
        if let Some(rows) = record.world_delta.lifecycle_actions() {
            self.observe_scene_actions(rows);
        }
    }
    fn observe_scene_actions(&mut self, rows: &[Value]) {
        self.listeners.observe(rows);
        self.note_scene_actions(rows);
        if self.dirty {
            // The next refresh rebuilds the scene from the world: pose
            // updates are moot, and the old colliders (every collidable part)
            // need not stay in memory while no owned body asks for them.
            if self.pose_changes.capacity() != 0 {
                self.pose_changes = HashSet::new();
            }
            self.scene.discard_colliders();
        }
    }
    fn note_scene_actions(&mut self, rows: &[Value]) {
        for action in rows {
            // A creation's properties may be packed out of line, so every
            // created node is a candidate; the owner is read from the world.
            let owner_set = action["fields"].get("NetworkOwnerV3").is_some()
                || action["kind"] == "create";
            if owner_set && self.grants.len() < GRANT_LIMIT {
                if let Some(id) = action["id"].as_str().or(action["node"]["id"].as_str()) {
                    self.grants.push(id.to_owned());
                }
            }
            if matches!(action["kind"].as_str(), Some("create" | "remove")) {
                self.dirty = true;
            }
            if let Some(fields) = action["fields"].as_object() {
                for key in fields.keys() {
                    match key.as_str() {
                        "CFrame" | "ReplicationPV" | "Position" | "Orientation" | "Rotation" => {
                            if let Some(id) = action["id"].as_str() {
                                if self.pose_changes.len() < 4096 {
                                    self.pose_changes.insert(id.to_owned());
                                } else {
                                    self.dirty = true;
                                }
                            }
                        }
                        "Parent" | "Attachment0" | "Attachment1" | "Anchored" | "CanCollide" | "CanTouch" | "Size" | "size"
                        | "Shape" | "shape" | "CollisionFidelity" | "PhysicalConfigData" | "CollisionGeometry"
                        | "CollisionGroup" | "CollisionGroupId"
                        | "CollisionGroupReplicate" | "CollisionGroupData" | "CollisionGroups" => self.dirty = true,
                        "Enabled" | "Part0" | "Part1"
                            if action["id"].as_str().is_some_and(|id| self.scene.is_pair_rule(id)) =>
                        {
                            self.dirty = true;
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    /// A part this client was given (its NetworkOwnerV3 became ours) and no
    /// script moves goes out with its received pose for a moment and then
    /// sleeps. Only the received pose is sent: nothing is simulated.
    fn wake_granted(
        &mut self,
        owner: &mut OwnedPartPoses,
        view: &WorldView,
        parents: &HashMap<String, String>,
        scope: u64,
        now: f64,
        output: &mut Step,
    ) {
        self.grant_retries.retain(|_, until| now <= *until);
        let mut candidates: Vec<(String, bool)> = std::mem::take(&mut self.grants).into_iter().map(|id| (id, true)).collect();
        candidates.extend(self.grant_retries.keys().map(|id| (id.clone(), false)));
        for (id, fresh) in candidates {
            if self.bodies.contains_key(&id) || self.waking.len() >= GRANT_LIMIT {
                continue;
            }
            self.grant_candidates += u64::from(fresh);
            let Some(node) = view.read_only_node(&id) else {
                if fresh && self.grant_retries.len() < GRANT_LIMIT {
                    self.grant_retries.insert(id, now + GRANT_RETRY_SECONDS);
                }
                continue;
            };
            if !is_a(node.class_name(), "BasePart", parents) {
                continue;
            }

            let (Some(created), Some(cframe), Some(received_owner)) = (
                node.created_sequence(),
                scene::received_cframe(view, &id),
                node.property("NetworkOwnerV3"),
            ) else {
                *self.grant_rejected.entry("grant_fields_missing").or_default() += 1;
                continue;
            };
            let intent = json!({"kind":"OwnedPartGranted","instance_id":id,
                "received_sequence":view.sequence(),"created_sequence":created,
                "received_owner":received_owner,"cframe":cframe});
            // Not ours, anchored, part of a character or a jointed assembly,
            // outside Workspace: nothing to send, as before.
            match owner.frame(view, parents, scope, &id, &intent) {
                Ok(_) => {
                    self.grant_retries.remove(&id);
                    self.waking.insert(id, (intent, now + GRANT_AWAKE_SECONDS));
                }
                Err(reason) => {
                    if fresh {
                        *self.grant_rejected.entry(reason).or_default() += 1;
                        if matches!(reason, "ownership_not_current" | "newer_received_state")
                            && self.grant_retries.len() < GRANT_LIMIT
                        {
                            self.grant_retries.insert(id, now + GRANT_RETRY_SECONDS);
                        }
                    }
                }
            }
        }
        let bodies = &self.bodies;
        self.waking.retain(|id, (_, until)| now <= *until && !bodies.contains_key(id));
        for (id, (intent, _)) in &self.waking {
            // Refreshed each tick: a newer received pose or owner wins.
            let mut intent = intent.clone();
            intent["received_sequence"] = json!(view.sequence());
            if let Some(cframe) = scene::received_cframe(view, id) {
                intent["cframe"] = cframe;
            }
            if let Ok((frame, _)) = owner.frame(view, parents, scope, id, &intent) {
                self.granted_parts_sent += 1;
                output.parts.push(frame);
            }
        }
    }
    pub fn discard(&mut self, id: &str) {
        self.waking.remove(id);
        self.bodies.remove(id);
        self.active.retain(|(a, _), _| a != id);
    }
    fn skip(&mut self, reason: &'static str) {
        *self.skipped.entry(reason).or_default() += 1;
    }
    /// Touch transitions between the own character's parts (posed from the
    /// predicted root) and stationary or moving touch listeners, as the
    /// reliable channel 7 contact packet a real client sends for the parts it
    /// simulates. `parts` empty (no character, not owned) forgets every
    /// contact without inventing ends, like a stream-out.
    #[cfg(test)]
    pub fn character_contacts(
        &mut self,
        view: &WorldView,
        parents: &HashMap<String, String>,
        root_workspace: &str,
        parts: &[CharacterPart],
        now: f64,
    ) -> Vec<Vec<u8>> {
        self.character_contacts_along(view,parents,root_workspace,parts,&[],now)
    }

    pub fn character_contacts_along(
        &mut self, view:&WorldView, parents:&HashMap<String,String>, root_workspace:&str,
        parts:&[CharacterPart], path:&[crate::live_physics::ContactPoint], now:f64,
    ) -> Vec<Vec<u8>> {
        let c = &mut self.character;
        c.parts = parts.len();
        if parts.is_empty() {
            c.active.clear();
            let packets = Self::character_report(c, now);
            c.reports.forget(|_| false);
            return packets;
        }
        c.checks += 1;
        // CanTouch remains independent of the collision matrix by default.
        let group_filtered =
            scene::field(view, root_workspace, "TouchesUseCollisionGroups") == Some(json!(true));
        let listeners = self.listeners.listeners(view, parents, now);
        let groups = group_filtered.then(|| scene::ReceivedGroups::read(view, root_workspace)).flatten();
        let c = &mut self.character;
        c.listeners = listeners.len();
        let generation = |id: &str| view.read_only_node(id).and_then(|n| n.created_sequence());
        // A part that was removed or recreated, or a listener that stopped
        // listening, ends the pair silently (the server forgot it too).
        let current: HashMap<&str, u64> =
            parts.iter().map(|p| (p.id.as_str(), p.generation)).collect();
        c.active.retain(|(a, b), (ga, gb)| {
            current.get(a.as_str()) == Some(ga)
                && !current.contains_key(b.as_str())
                && generation(b) == Some(*gb)
                && scene::field(view, b, "CanTouch") == Some(json!(true))
                && listeners
                    .binary_search_by(|item| item.id.as_str().cmp(b.as_str()))
                    .is_ok()
        });
        let kept = guid_pairs(&c.active);
        c.reports.forget(|pair| kept.contains(pair));
        // Most listeners never touch this rig. Look up old contacts once
        // per distant target, not once per limb with two cloned strings.
        let active_targets: HashSet<&str> = c.active.keys().map(|(_,id)| id.as_str()).collect();
        let root = path.last().map_or(parts[0].pose.position, |p|p.position);
        let mut low = root;
        let mut high = root;
        for point in path {
            for k in 0..3 {
                let p = point.position[k];
                low[k] = low[k].min(p);
                high[k] = high[k].max(p);
            }
        }
        let reach = parts
            .iter()
            .map(|p| {
                let d: f64 = (0..3).map(|i| (p.pose.position[i] - root[i]).powi(2)).sum();
                // The narrow phase pads all three local half-axes. A single
                // scalar margin on the diagonal misses corner contacts.
                d.sqrt() + p.pose.size.iter().map(|v| (v*0.5+COLLIDE_CONTACT_MARGIN).powi(2)).sum::<f64>().sqrt()
            })
            .fold(0., f64::max);
        let membership = |id: &str| {
            let node = view.read_only_node(id)?;
            groups.as_ref()?.id(&node)
        };
        // A rig's limbs may belong to different groups. Decode them once
        // per check, not once per listener, only in filtering workspaces.
        let limbs = group_filtered.then(|| parts.iter().map(|p| membership(&p.id)).collect::<Vec<_>>());
        let mut updated = BTreeMap::new();
        let mut transitions = Vec::new();
        for target in listeners {
            let predicted = if target.anchored { None } else {
                self.bodies.get(&target.id).and_then(|body| body.posed_listener(view, target))
            };
            let target = predicted.as_ref().unwrap_or(target);
            let Some(bounds) = target.bounds else { continue };
            let d: f64 = (0..3).map(|i| {
                let p = bounds.center[i];
                (p-p.clamp(low[i],high[i])).powi(2)
            }).sum();
            let half: f64 = bounds.half_size.iter().map(|v| v * v).sum();
            let distant = d > (reach+half.sqrt()).powi(2);
            if distant && !active_targets.contains(target.id.as_str()) { continue; }
            if target.workspace.as_ref()!=root_workspace || current.contains_key(target.id.as_str()) {
                continue;
            }
            if distant {
                // Out of reach: a pair that was touching has separated
                // (TouchEnded), however far the character moved in one step.
                if let Some(other) = parse_guid(&target.id) {
                    for part in parts {
                        if let Some(first) = parse_guid(&part.id) {
                            if kept.contains(&(first,other)) {
                                transitions.push((first, other, false, 1));
                            }
                        }
                    }
                }
                continue;
            }
            let (Some(other), Some(target_generation)) =
                (parse_guid(&target.id), generation(&target.id))
            else {
                continue;
            };
            if !target.supported {
                *c.skipped.entry("listener_shape_unknown").or_default() += 1;
                continue;
            }
            let seat = view.class_name(&target.id).is_some_and(scene::is_seat);
            let solid = scene::field(view, &target.id, "CanCollide") == Some(json!(true));
            let allowed = groups.as_ref().and_then(|table| membership(&target.id).map(|id| table.allowed(id)));
            for (index, part) in parts.iter().enumerate() {
                let pair = (part.id.clone(), target.id.clone());
                if let Some(ids) = &limbs {
                    let (Some(id), Some(mask)) = (ids[index], allowed) else {
                        *c.skipped.entry("touch_collision_group_unsupported").or_default() += 1;
                        continue;
                    };
                    if mask & (1 << id) == 0 {
                        if c.active.contains_key(&pair) {
                            if let Some(first) = parse_guid(&part.id) {
                                transitions.push((first, other, false, 1));
                            }
                        }
                        continue;
                    }
                }
                let margin = if seat {
                    SEAT_CONTACT_MARGIN
                } else if solid {
                    COLLIDE_CONTACT_MARGIN
                } else {
                    0.
                };
                let overlap = if let Some(mesh) = part.mesh.as_deref() {
                    crate::rust_host::frame_phases::local_physics::mesh_sensor_overlap(
                        &part.pose,target,mesh,margin)
                } else if margin > 0. {
                    let mut near = part.pose;
                    near.size = near.size.map(|v| v + 2. * margin);
                    target.overlaps(&near)
                } else {
                    target.overlaps(&part.pose)
                };
                if overlap {
                    updated.insert(pair.clone(), (part.generation, target_generation));
                }
                let active = c.active.contains_key(&pair);
                let flips = if !solid && !seat && path.len()>1 {
                    crate::rust_host::frame_phases::local_physics::character_sensor_flips(
                        part.pose,path,target,active,overlap,part.mesh.as_deref())
                } else { usize::from(active!=overlap) };
                if flips>0 {
                    let Some(first) = parse_guid(&part.id) else { continue };
                    transitions.push((first,other,!active,flips));
                    if c.samples.len() < 8 {
                        c.samples.push(json!({"source":part.id,"target":target.id,
                            "source_position":part.pose.position,"source_shape":part.pose.shape,
                            "target_center":bounds.center,"target_size":bounds.half_size.map(|v|v*2.),
                            "target_shape":target.shape,"began":!active,"transitions":flips}));
                    }
                }
            }
        }
        for (first,other,began,flips) in transitions {
            let begins = (flips+usize::from(began))/2;
            c.begins += begins as u64;
            c.ends += (flips-begins) as u64;
            c.reports.push_run(first,other,began,flips);
        }
        c.active = updated;
        Self::character_report(c, now)
    }
    /// The character's touch report packets due at `now`.
    fn character_report(c: &mut CharacterContacts, now: f64) -> Vec<Vec<u8>> {
        match c.reports.flush(now) {
            Ok(packets) => {
                c.packets += packets.len() as u64;
                packets
            }
            Err(_) => {
                *c.skipped.entry("contact_reference_invalid").or_default() += 1;
                Vec::new()
            }
        }
    }
    /// The owned parts' touch report packets due at `now`.
    fn owned_report(&mut self, now: f64) -> Vec<Vec<u8>> {
        match self.reports.flush(now) {
            Ok(packets) => packets,
            Err(_) => {
                self.skip("contact_reference_invalid");
                Vec::new()
            }
        }
    }
    pub fn advance(
        &mut self,
        owner: &mut OwnedPartPoses,
        view: &WorldView,
        parents: &HashMap<String, String>,
        scope: u64,
        legacy: bool,
        now: f64,
    ) -> Step {
        let mut output = Step::default();
        if !now.is_finite() {
            self.skip("invalid_simulation_clock");
            return output;
        }
        if !legacy {
            owner.pending.clear();
            self.bodies.clear();
            self.active.clear();
            self.skip("negotiated_physics_format_unsupported");
            return output;
        }
        let mut authored = HashSet::new();
        for (id, intent) in std::mem::take(&mut owner.pending) {
            match owner.frame(view, parents, scope, &id, &intent) {
                Ok((mut frame, source)) => {
                    if !self.bodies.contains_key(&id) && self.bodies.len() >= LIMIT {
                        owner.reject("active_body_budget");
                        continue;
                    }
                    let at = if let Some(body) = self.bodies.get(&id).filter(|b| {
                        b.intent["created_sequence"] == intent["created_sequence"]
                            && owner.frame(view, parents, scope, &id, &b.intent).is_ok()
                    }) {
                        frame.linear = body.frame.linear;
                        frame.angular = body.frame.angular;
                        body.at
                    } else {
                        self.active.retain(|(a, _), _| a != &id);
                        now
                    };
                    *owner.velocity_sources.entry(source).or_default() += 1;
                    authored.insert(id.clone());
                    self.bodies.insert(id, Body { intent, frame, at });
                }
                Err(reason) => {
                    self.discard(&id);
                    owner.reject(reason);
                }
            }
        }
        if owner.legacy_pv_confirmed {
            self.wake_granted(owner, view, parents, scope, now, &mut output);
        }
        output.written = authored.iter().filter_map(|id| self.bodies.get(id)).map(|b| b.frame.id).collect();
        if self.bodies.is_empty() {
            output.contacts = self.owned_report(now);
            return output;
        }
        self.refresh_scene(view, parents);
        // Stream-out/recreation or changed listener authority does not invent
        // TouchEnded. A later supported step may establish a new contact.
        self.active.retain(|(a, b), (ga, gb)| {
            view.read_only_node(a).and_then(|n| n.created_sequence()) == Some(*ga)
                && view.read_only_node(b).and_then(|n| n.created_sequence()) == Some(*gb)
                && scene::field(view, b, "Anchored") == Some(json!(true))
                && scene::field(view, b, "CanTouch") == Some(json!(true))
        });
        let kept = guid_pairs(&self.active);
        self.reports.forget(|pair| kept.contains(pair));
        let mut bodies = std::mem::take(&mut self.bodies);
        let mut coupled = reactions::prepare(&mut self.scene,&bodies,owner,view,parents,scope,now);
        let mut transitioned = self.active.clone();
        // Reuse one path buffer across bodies. Test listeners once per frame,
        // and only sweep segments for candidates inside the path envelope.
        let mut path = Vec::new();
        for (id, mut body) in std::mem::take(&mut bodies) {
            if let Err(reason) = owner.frame(view, parents, scope, &id, &body.intent) {
                self.active.retain(|(a, _), _| a != &id);
                transitioned.retain(|(a, _), _| a != &id);
                owner.reject(reason);
                continue;
            }
            let elapsed = now - body.at;
            body.at = now;
            let dt = elapsed.clamp(0., 0.25);
            self.discarded_seconds += (elapsed - dt).max(0.);
            path.clear();
            let mut low = [f64::INFINITY;3];
            let mut high = [f64::NEG_INFINITY;3];
            let reaction = coupled.remove(id.as_str());
            let paired = reaction.is_some();
            let physical = (|| {
                if elapsed < 0. {
                    return Err("simulation_clock_moved_backward");
                }
                if dt <= 0. {
                    return Err("awaiting_physical_step");
                }
                if scene::moving_shape(view,&id).is_none() {
                    return Err("owned_shape_unsupported");
                }
                let root = scene::workspace(view, &id).ok_or("workspace_unavailable")?;
                let gravity = scene::gravity(view,&root).ok_or("received_gravity_unavailable")?;
                let size = scene::size(view, &id).ok_or("body_size_unavailable")?;
                if let Some(result) = reaction {
                    let solved = result?;
                    for (start,end,_) in &solved.path {
                        for i in 0..3 {
                            low[i] = low[i].min(start.position[i]).min(end[i]);
                            high[i] = high[i].max(start.position[i]).max(end[i]);
                        }
                    }
                    path = solved.path;
                    let filter = self.scene.touch_filter(view,&root,&id);
                    return Ok((solved.frame,size,root,solved.loads,filter));
                }
                let mut loads = self.scene.independent_loads(view,&id,size,&[],now-dt)?;
                let filter = self.scene.touch_filter(view, &root, &id);
                let trace = filter.is_some() && !self.scene.listeners.is_empty();
                let frame = step_in_scene(&self.scene,view,&id,&root,&body.frame,size,dt,gravity,
                    &mut loads,&mut path,trace,0.)?;
                for (start,end,_) in &path {
                    for i in 0..3 {
                        low[i] = low[i].min(start.position[i]).min(end[i]);
                        high[i] = high[i].max(start.position[i]).max(end[i]);
                    }
                }
                Ok((frame, size, root, loads, filter))
            })();
            let step_start = body.frame.clone();
            match physical {
                Ok((frame, size, root, loads, filter)) => {
                    body.frame = frame;
                    self.steps += 1;
                    self.seconds += dt;
                    *owner
                        .velocity_sources
                        .entry(if paired {
                            "local_owned_part_reaction_model"
                        } else if !loads.positions.is_empty() {
                            "local_owned_part_align_position_model"
                        } else if !loads.velocity_drives.is_empty() {
                            "local_owned_part_linear_velocity_model"
                        } else if !loads.extra_linear.is_empty() {
                            "local_owned_part_combined_linear_model"
                        } else if loads.servo.is_some_and(|s| s.position_damping.is_some()) {
                            "local_owned_part_body_position_model"
                        } else if loads.servo.is_some() {
                            "local_owned_part_body_velocity_model"
                        } else if !loads.orientations.is_empty() {
                            "local_owned_part_align_orientation_model"
                        } else if loads.angular.is_some() {
                            "local_owned_part_angular_drive_model"
                        } else if !loads.world_moments.is_empty() {
                            "local_owned_part_world_moment_model"
                        } else if loads.local_linear != [0.;3] || loads.local_angular != [0.;3] {
                            "local_owned_part_body_thrust_model"
                        } else if loads.acceleration != [0.; 3] {
                            "local_owned_part_body_force_model"
                        } else {
                            "local_owned_part_gravity_model"
                        })
                        .or_default() += 1;
                    self.last_contact_check = json!({"position": body.frame.position, "size":size,
                        "can_touch":scene::field(view,&id,"CanTouch"),
                        "workspace_touch_groups":scene::field(view,&root,"TouchesUseCollisionGroups"),
                        "listeners":self.scene.listeners.len(),
                        "supported_listeners":self.scene.listeners.iter().filter(|v|v.supported && v.bounds.is_some()).count()});
                    // Re-establish only contacts backed by current listener
                    // and group data. Unknown policy is not a separation.
                    transitioned.retain(|(source, _), _| source != &id);
                    if let Some(filter) = filter {
                        let pivot = loads.sweep_offset(size);
                        let radius = size.iter().map(|v| v*v).sum::<f64>().sqrt()*0.5 + 1e-6
                            +offset_margin(pivot);
                        // Include stationary endpoints and any displacement
                        // due to overlap recovery outside the traced arcs.
                        for k in 0..3 {
                            low[k] = low[k].min(step_start.position[k]).min(body.frame.position[k]);
                            high[k] = high[k].max(step_start.position[k]).max(body.frame.position[k]);
                        }
                        let had_contacts = !self.active.is_empty() && self.active
                            .range((id.clone(),String::new())..).next().is_some_and(|((a,_),_)| a==&id);
                        let query = PosedPrimitive {
                            position: body.frame.position,
                            rotation: body.frame.rotation,
                            size,
                            shape: loads.primitive.unwrap_or(1),
                        };
                        for target in &self.scene.listeners {
                            if target.workspace != root || target.id == id || !target.supported {
                                continue;
                            }
                            let Some(bounds) = target.bounds else {
                                continue;
                            };
                            // Preserve TouchEnded when a sensor moves away
                            // between frames, even outside the swept envelope.
                            let reach = radius + bounds.half_size.iter().map(|v| v*v).sum::<f64>().sqrt();
                            let nearby = (0..3).all(|i| bounds.center[i] >= low[i]-reach && bounds.center[i] <= high[i]+reach);
                            if !nearby && !had_contacts { continue; }
                            let pair = (id.clone(), target.id.clone());
                            let was_active = had_contacts && self.active.contains_key(&pair);
                            if !nearby && !was_active { continue; }
                            let Some(generation) = view
                                .read_only_node(&target.id)
                                .and_then(|n| n.created_sequence())
                            else {
                                continue;
                            };
                            let Some(allowed) = filter.allows(target) else { continue };
                            let mesh=loads.moving_mesh.as_deref();
                            let touches=|p:&PosedPrimitive|
                                crate::rust_host::frame_phases::local_physics::owned_sensor_overlap(p,target,mesh);
                            let overlaps = allowed && touches(&query);
                            if overlaps {
                                transitioned.insert(
                                    pair.clone(),
                                    (
                                        body.intent["created_sequence"].as_u64().unwrap(),
                                        generation,
                                    ),
                                );
                            }
                            // A supported physical phase can begin and end a contact
                            // within one interval, including depenetration followed
                            // by separation. A teleport alone never reaches here.
                            let started_inside = allowed && touches(&PosedPrimitive {
                                position: step_start.position,
                                rotation: step_start.rotation,
                                ..query
                            });
                            // Count alternating transitions in path order. A
                            // rebound may cross an entire sensor before the
                            // return leg ends inside it. Only ContactReports
                            // should coalesce those passes for transmission.
                            let mut flips = usize::from(was_active != started_inside);
                            let mut inside = started_inside;
                            let mut swept = false;
                            if allowed && nearby {
                                use crate::rust_host::frame_phases::local_physics::{
                                    owned_sensor_crosses,owned_sensor_separates,translation_flips,
                                };
                                for (index,(start,end,duration)) in path.iter().enumerate() {
                                    if index==0 && (start.position!=step_start.position ||
                                        start.rotation!=step_start.rotation) {
                                        let corrected = touches(&PosedPrimitive {
                                            position:start.position,rotation:start.rotation,..query
                                        });
                                        flips += usize::from(inside!=corrected);
                                        inside = corrected;
                                    }
                                    let next = path.get(index+1).map_or(overlaps,|(p,_,_)|
                                        touches(&PosedPrimitive {
                                            position:p.position,rotation:p.rotation,..query
                                        }));
                                    let runs = (start.angular == [0.;3]).then(|| translation_flips(
                                        PosedPrimitive {position:start.position,rotation:start.rotation,..query},
                                        *end,mesh,target,inside,next)).flatten();
                                    if start.angular != [0.;3] && *duration > 0. && query.shape != 0 {
                                        let count = crate::rust_host::frame_phases::local_physics::owned_arc_flips(
                                            start,*end,size,*duration,target,query.shape,(pivot,loads.mesh_tensor.as_deref()),mesh,inside,next);
                                        swept |= !inside && count >= 2;
                                        flips += count;
                                    } else if let Some(count) = runs {
                                        swept |= !inside && count >= 2;
                                        flips += count;
                                    } else if inside!=next {
                                        flips += 1;
                                    } else if inside {
                                        if owned_sensor_separates(start,*end,size,*duration,target,query.shape,(pivot,loads.mesh_tensor.as_deref()),mesh) {
                                            flips += 2;
                                        }
                                    } else if owned_sensor_crosses(start,*end,size,*duration,target,query.shape,(pivot,loads.mesh_tensor.as_deref()),mesh) {
                                        swept = true;
                                        flips += 2;
                                    }
                                    inside = next;
                                }
                            }
                            flips += usize::from(inside!=overlaps);
                            if flips==0 { continue; }
                            let reentered = flips>=if was_active {2} else {3};
                            if let Some(other) = parse_guid(&target.id) {
                                let first = ((body.frame.id >> 32) as u32, body.frame.id as u32);
                                if self.contact_samples.len() < 8 {
                                    self.contact_samples.push(json!({"source":id,"target":target.id,
                                        "at_seconds":now,"start":step_start.position,"end":body.frame.position,
                                        "target_center":bounds.center,"target_half_size":bounds.half_size,
                                        "source_size":size,"source_owner":scene::field(view,&id,"NetworkOwnerV3"),
                                        "client_scope":scope,"was_active":was_active,
                                        "started_inside":started_inside,"ended_inside":overlaps,
                                        "swept":swept,"reentered":reentered}));
                                }
                                let begins = (flips+usize::from(!was_active))/2;
                                self.begins += begins as u64;
                                self.ends += (flips-begins) as u64;
                                self.reports.push_run(first,other,!was_active,flips);
                            }
                        }
                    }
                    owner.prepared += 1;
                    // A script's write lands after the frame's physics step
                    // (Heartbeat) and the pose goes out at the end of that
                    // frame, so a part written this frame is sent exactly where
                    // the script put it, with the velocity the step gave it;
                    // the step from there (contacts, a push out of what it
                    // overlaps) shows in the next frame's send.
                    // Sober in the observer place: a Hand written into fff every
                    // other frame reached the server at the written y -221.523,
                    // Rove's stepped pose at -220.956.
                    // A write made before the physics step (RenderStepped,
                    // Stepped) is stepped before it goes out: Sober in the
                    // observer place, a Hand written into fff in RenderStepped
                    // every frame, reached the server pushed out to y -220.955
                    // and turned 0.70 degrees (9 Dec 2026).
                    output.parts.push(if authored.contains(&id) && body.intent["pre_physics"] != json!(true) {
                        PartFrame { linear: body.frame.linear, angular: body.frame.angular, ..step_start }
                    } else {
                        body.frame.clone()
                    });
                }
                Err(reason) => {
                    if reason != "awaiting_physical_step" {
                        self.skip(reason);
                    }
                    if authored.contains(&id) {
                        owner.prepared += 1;
                        output.parts.push(body.frame.clone());
                    }
                }
            }
            self.bodies.insert(id, body);
        }
        self.scene.unresolved.clear();
        self.scene.disjoint_flight = false;
        self.active = transitioned;
        output.contacts = self.owned_report(now);
        output
    }
    /// The Seats and VehicleSeats the own character touches (as of the last
    /// contact check). A Roblox client's seat hears its own character's
    /// touch locally and asks the server to seat it; the VM does that.
    pub fn seat_contacts(&self, view: &WorldView) -> Vec<String> {
        let mut seats: Vec<String> = self
            .character
            .active
            .keys()
            .map(|(_, target)| target)
            .filter(|target| view.class_name(target).is_some_and(scene::is_seat))
            .cloned()
            .collect();
        seats.dedup();
        seats
    }
    pub fn report(&self, submitted: bool) -> Value {
        json!({"model":if submitted {"python_submitted_owned_box_overlap"} else {"isolated_boxes_gravity_single_body_velocity_static_contacts"},
            "scene_builds":self.scene_builds,"granted_part_frames":self.granted_parts_sent,"grant_candidates":self.grant_candidates,"grant_rejected":self.grant_rejected,"grant_samples":self.grant_samples,"waking_parts":self.waking.len(),"scene_pose_refreshes":self.scene_pose_refreshes,"active_bodies":self.bodies.len(),"physical_steps":self.steps,"simulated_body_seconds":self.seconds,
            "discarded_wall_seconds":self.discarded_seconds,"contact_begins_prepared":self.begins,
            "contact_ends_prepared":self.ends,"active_contacts":self.active.len(),"skipped":self.skipped,
            "last_contact_check":self.last_contact_check,
            "character_contacts":{"model":"own_character_rest_pose_primitive_overlap","checks":self.character.checks,
                "parts":self.character.parts,"begins":self.character.begins,"ends":self.character.ends,
                "packets":self.character.packets,"active":self.character.active.len(),
                "listeners":self.character.listeners,"listener_scans":self.listeners.scans,"listener_builds":self.listeners.builds,
                "skipped":self.character.skipped,"samples":self.character.samples,
                "listener_items":self.listeners.items().iter().take(32).map(|v|json!({"id":v.id,"supported":v.supported,
                    "center":v.bounds.map(|b|b.center),"half_size":v.bounds.map(|b|b.half_size)})).collect::<Vec<_>>()},
            "contact_samples":self.contact_samples,
            "listener_samples":self.scene.listeners.iter().take(8).map(|v|json!({"id":v.id,"supported":v.supported,"bounds":v.bounds.map(|b|json!({"position":b.center,"half_size":b.half_size,"rotation":b.rotation}))})).collect::<Vec<_>>(),
            "native_solver_parity":false,"server_acceptance_confirmed":false})
    }
}
/// The wire pairs of tracked contacts.
fn guid_pairs(active: &BTreeMap<(String, String), (u64, u64)>) -> std::collections::BTreeSet<((u32, u32), (u32, u32))> {
    active.keys().filter_map(|(a, b)| Some((parse_guid(a)?, parse_guid(b)?))).collect()
}

fn parse_guid(id: &str) -> Option<(u32, u32)> {
    let (a, b) = id.split_once(':')?;
    let (a, b) = (a.parse::<u32>().ok()?, b.parse::<u32>().ok()?);
    (a > 0 && a < u32::MAX).then_some((a, b))
}

#[cfg(test)]
mod scene_cache_tests {
    use super::*;
    use rove_client_core::world::WorldStore;

    #[test]
    fn owned_animation_independent_springs_during_partial_replication() {
        let parents = HashMap::from([("Part".into(),"BasePart".into()),
            ("AnimationConstraint".into(),"Constraint".into())]);
        let mut store = created(json!([
            {"id":"ws","class_name":"Workspace","properties":{}},
            {"id":"bob","class_name":"Part","parent":"ws","properties":{"Mass":2.}},
            {"id":"base","class_name":"Part","parent":"ws","properties":{"Anchored":true,
                "CFrame":{"position":[0,0,0],"rotation_id":2}}},
            {"id":"a","class_name":"Attachment","parent":"base","received_creation_complete":true,"properties":{}},
            {"id":"b","class_name":"Attachment","parent":"bob","received_creation_complete":true,"properties":{}},
            {"id":"joint","class_name":"AnimationConstraint","parent":"ws","properties":{
                "Enabled":true,"IsKinematic":false,"Attachment0":{"$ref":"a"},"Attachment1":{"$ref":"b"},
                "LinearStrength":1.,"LinearDamping":1.,"MaxForce":480.,"MaxTorque":0.,
                "Transform":{"position":[0,0,1],"rotation":[0,-1,0,1,0,0,0,0,1]}}}
        ]));
        let scene = Scene::build(&store.view(),&parents);
        let mut frame = PartFrame {id:1,position:[0.;3],rotation:rove_client_core::physics::IDENTITY_ROTATION,
            linear:[0.;3],angular:[0.;3]};
        for (seq,fields,expected) in [
            (7,json!({"MaxTorque":0.}),Some((1.,0.))),
            (8,json!({"MaxTorque":160.}),None),
            (9,json!({"AngularStrength":1.,"AngularDamping":1.,"LinearStrength":0.}),Some((1.,0.5))),
            (10,json!({"LinearStrength":1.}),Some((2.,1.))),
            (11,json!({"MaxForce":0.,"AngularStrength":0.}),Some((2.,1.))),
        ] {
            store.apply_delta(&json!({"version":1,"delta":true,"sequence":seq,"actions":[
                {"kind":"set","sequence":seq,"id":"joint","fields":fields}
            ]})).unwrap();
            let loads = scene.loads(&store.view(),"bob",[2.;3]);
            let Some((v,w)) = expected else {
                assert_eq!(loads.err(),Some("distance_reference_unavailable"));
                continue;
            };
            frame = dynamics::step_traced(&frame,[2.;3],1./240.,0.,&loads.unwrap(),&[],&mut |_,_,_| {}).unwrap();
            assert!((frame.linear[2]-v).abs()<1e-8 && (frame.angular[2]-w).abs()<1e-8,"{seq}: {frame:?}");
        }
    }

    #[test]
    fn owned_animation_transform_drives_both_axes_in_either_order() {
        let parents = HashMap::from([("Part".into(),"BasePart".into()),
            ("AnimationConstraint".into(),"Constraint".into())]);
        for (a,b,sign) in [("fixed","moving",1.),("moving","fixed",-1.)] {
            let store = created(json!([
                {"id":"ws","class_name":"Workspace","properties":{}},
                {"id":"bob","class_name":"Part","parent":"ws","properties":{"Mass":2.}},
                {"id":"base","class_name":"Part","parent":"ws","properties":{"Anchored":true,
                    "CFrame":{"position":[0,0,0],"rotation_id":2}}},
                {"id":"moving","class_name":"Attachment","parent":"bob","received_creation_complete":true,"properties":{}},
                {"id":"fixed","class_name":"Attachment","parent":"base","received_creation_complete":true,"properties":{}},
                {"id":"joint","class_name":"AnimationConstraint","parent":"ws","received_creation_complete":true,
                    "properties":{"Attachment0":{"$ref":a},"Attachment1":{"$ref":b},
                        "Transform":{"position":[0,0,1],"rotation":[0,-1,0,1,0,0,0,0,1]},
                        "MaxForce":480.,"MaxTorque":160.}}
            ]));
            let view = store.view();
            let loads = Scene::build(&view,&parents).loads(&view,"bob",[2.;3]).unwrap();
            let start = PartFrame {id:1,position:[0.;3],rotation:rove_client_core::physics::IDENTITY_ROTATION,
                linear:[0.;3],angular:[0.;3]};
            let out = dynamics::step_traced(&start,[2.;3],1./240.,0.,&loads,&[],&mut |_,_,_| {}).unwrap();
            assert!((out.linear[2]-sign).abs()<1e-8 && (out.angular[2]-sign*0.5).abs()<1e-8,"{out:?}");
        }
    }

    #[test]
    fn owned_torsion_restores_swing_without_pinning() {
        let parents = HashMap::from([("Part".into(),"BasePart".into()),
            ("TorsionSpringConstraint".into(),"Constraint".into())]);
        for (a,b) in [("a","b"),("b","a")] {
            for (limit,cap,spin,expected) in [
                (180_f64,160.,[0.;3],0.5),
                (180.,f64::NEG_INFINITY,[0.;3],0.),
                (45.,0.,[0.,0.,-2.],1.),
                (0.,0.,[0.,0.,-2.],0.),
            ] {
                let store = created(json!([
                    {"id":"ws","class_name":"Workspace","properties":{}},
                    {"id":"bob","class_name":"Part","parent":"ws","properties":{"Mass":2.}},
                    {"id":"base","class_name":"Part","parent":"ws","properties":{"Anchored":true,
                        "CFrame":{"position":[0,0,0],"rotation_id":2}}},
                    {"id":"a","class_name":"Attachment","parent":"bob","received_creation_complete":true,"properties":{}},
                    {"id":"b","class_name":"Attachment","parent":"base","properties":{
                        "CFrame":{"position":[0,0,0],"rotation":[0,-1,0,1,0,0,0,0,1]}}},
                    {"id":"joint","class_name":"TorsionSpringConstraint","parent":"ws","received_creation_complete":true,
                        "properties":{"Enabled":true,"Attachment0":{"$ref":a},"Attachment1":{"$ref":b},
                            "Stiffness":1000.,"Damping":0.,
                            "MaxTorque":if cap.is_infinite() {json!({"$number":"-inf"})} else {json!(cap)},"LimitsEnabled":true,
                            "MaxAngle":limit,"Restitution":0.5}}
                ]));
                let view = store.view();
                let scene = Scene::build(&view,&parents);
                let loads = scene.loads(&view,"bob",[2.;3]).unwrap();
                let start = PartFrame {id:1,position:[3.,0.,0.],rotation:rove_client_core::physics::IDENTITY_ROTATION,
                    linear:[3.,0.,0.],angular:spin};
                let out = dynamics::step_traced(&start,[2.;3],1./240.,0.,&loads,&[],&mut |_,_,_| {}).unwrap();
                assert!((out.angular[2]-expected).abs()<1e-7,"{out:?}");
                assert!((out.position[0]-3.0125).abs()<1e-8 && out.linear==start.linear,"{out:?}");
                if limit<180. { assert!((out.rotation[0]-limit.to_radians().sin()).abs()<1e-7); }
                if limit==0. {
                    let aligned = PartFrame {rotation:[0.,-1.,0.,1.,0.,0.,0.,0.,1.],
                        angular:[3.,2.,1.],..start};
                    let free = dynamics::step_traced(&aligned,[2.;3],1./240.,0.,&loads,&[],&mut |_,_,_| {}).unwrap();
                    assert!((free.angular[0]-3.).abs()<1e-7 && free.angular[1].abs()<1e-7
                        && free.angular[2].abs()<1e-7,"{free:?}");
                }
            }
        }
    }

    fn water_packet(raw:&[u8])->Vec<u8> {
        let frame=zstd::bulk::compress(raw,1).unwrap();
        let mut out=vec![141,1,1,0,0,0];
        out.extend((frame.len() as u32).to_le_bytes());
        out.extend((raw.len() as u32).to_le_bytes());
        out.extend(frame);
        out
    }

    #[test]
    fn received_water_only_blocks_disjoint_flight_on_reachable_tiles() {
        let parents=HashMap::from([("Part".into(),"BasePart".into())]);
        let store=created(json!([
            {"id":"ws","class_name":"Workspace","received_creation_complete":true,"properties":{"Gravity":0.}},
            {"id":"1:1","class_name":"Part","parent":"ws","received_creation_complete":true,
                "properties":{"Size":{"$vector3":[2,2,2]},"Mass":8.,"NetworkOwnerV3":9,"CanCollide":true,
                    "CFrame":{"position":[8,4,4],"rotation_id":2}}},
            {"id":"1:2","class_name":"Part","parent":"ws","received_creation_complete":true,
                "properties":{"Size":{"$vector3":[2,2,2]},"Mass":8.,"NetworkOwnerV3":9,"CanCollide":true,
                    "CFrame":{"position":[40,4,4],"rotation_id":2}}}
        ]));
        let view=store.view();
        let mut owner=OwnedPartPoses::default();
        owner.receive_water(&water_packet(&[1,255,0,0,0,129,7,0]));
        for (id,x) in [("1:1",8.),("1:2",40.)] {
            owner.observe(&[json!({"kind":"OwnedPartCFrame","instance_id":id,"received_sequence":view.sequence(),
                "created_sequence":view.read_only_node(id).unwrap().created_sequence(),"received_owner":9,
                "cframe":{"$cframe":{"position":[x,4,4],"rotation":[1,0,0,0,1,0,0,0,1]}}})]);
        }
        owner.advance(&view,&parents,9,true,0.);
        let mut sim=std::mem::take(&mut owner.simulation);
        for (vx,clear) in [(0.,true),(-120.,false)] {
            sim.bodies.get_mut("1:1").unwrap().frame.linear[0]=vx;
            reactions::prepare(&mut sim.scene,&sim.bodies,&owner,&view,&parents,9,0.1);
            assert_eq!(sim.scene.disjoint_flight,clear,"speed {vx}");
            if clear {
                assert!(sim.scene.loads(&view,"1:1",[2.;3]).unwrap().water.is_none());
            }
            sim.scene.disjoint_flight=false;
        }
        let frame=&sim.bodies["1:1"].frame;
        for (vx,wet) in [(0.,false),(-120.,true)] {
            let mut loads=sim.scene.loads(&view,"1:1",[2.;3]).unwrap();
            let start=PartFrame {linear:[vx,0.,0.],..frame.clone()};
            step_in_scene(&sim.scene,&view,"1:1","ws",&start,[2.;3],0.1,0.,
                &mut loads,&mut Vec::new(),false,0.).unwrap();
            assert_eq!(loads.water.is_some(),wet);
        }
        owner.simulation=sim;
        let out=owner.advance(&view,&parents,9,true,0.1);
        assert_eq!(out.parts.len(),2);
        assert!(out.parts[0].linear[0]> -119. && out.parts[0].position[0]<0.);
    }

    #[test]
    fn received_water_submerged_float_supports_dry_rod_load() {
        check_balanced_float(true);
    }

    #[test]
    fn received_water_submerged_float_supports_loose_cargo() {
        check_balanced_float(false);
    }

    fn check_balanced_float(rod:bool) {
        let heights=if rod {[6.,10.]} else {[7.,9.]};
        let parents=HashMap::from([("Part".into(),"BasePart".into()),("RodConstraint".into(),"Constraint".into())]);
        let store=created(json!([
            {"id":"ws","class_name":"Workspace","received_creation_complete":true,"properties":{"Gravity":120.}},
            {"id":"1:1","class_name":"Part","parent":"ws","received_creation_complete":true,
                "properties":{"Shape":1,"Size":{"$vector3":[2,2,2]},"Mass":4.,"NetworkOwnerV3":9,"CanCollide":!rod}},
            {"id":"1:2","class_name":"Part","parent":"ws","received_creation_complete":true,
                "properties":{"Shape":1,"Size":{"$vector3":[2,2,2]},"Mass":4.,"NetworkOwnerV3":9,"CanCollide":!rod}},
            {"id":"a","class_name":"Attachment","parent":"1:1","received_creation_complete":true,"properties":{}},
            {"id":"b","class_name":"Attachment","parent":"1:2","received_creation_complete":true,"properties":{}},
            {"id":"rod","class_name":"RodConstraint","parent":"ws","received_creation_complete":true,
                "properties":{"Enabled":rod,"Length":4.,"Attachment0":{"$ref":"a"},"Attachment1":{"$ref":"b"}}}
        ]));
        let view=store.view();
        let mut owner=OwnedPartPoses::default();
        owner.receive_water(&water_packet(&[1,255,0,0,0,129,7,0]));
        for (id,y) in ["1:1","1:2"].into_iter().zip(heights) {
            owner.observe(&[json!({"kind":"OwnedPartCFrame","instance_id":id,"received_sequence":view.sequence(),
                "created_sequence":view.read_only_node(id).unwrap().created_sequence(),"received_owner":9,
                "cframe":{"$cframe":{"position":[-4,y,4],"rotation":[1,0,0,0,1,0,0,0,1]}}})]);
        }
        owner.advance(&view,&parents,9,true,0.);
        for i in 1..=6 {
            let out=owner.advance(&view,&parents,9,true,i as f64/60.);
            assert_eq!(out.parts.len(),2,"{:?}",owner.simulation.skipped);
            for (p,y) in out.parts.iter().zip(heights) {
                assert!((p.position[1]-y).abs()<1e-7 && p.linear[1].abs()<1e-7,"{p:?}");
            }
        }
        if !rod {
            // Lift the cargo off the float. Separating faces must not
            // transmit pressure, even while still touching at t=0.
            owner.simulation.bodies.get_mut("1:2").unwrap().frame.linear[1]=3.;
            let out=owner.advance(&view,&parents,9,true,6./60.+1./240.);
            assert_eq!(out.parts.len(),2);
            let free_lift=0.5/(1.+2.*(10.+0.3*0.5)/240.);
            assert!((out.parts[0].linear[1]-free_lift).abs()<1e-7,"{:?}",out.parts);
            assert!((out.parts[1].linear[1]-2.5).abs()<1e-7,"{:?}",out.parts);
            return;
        }
        owner.receive_water(&water_packet(&[1,255,0,0,1,0]));
        let out=owner.advance(&view,&parents,9,true,7./60.);
        assert_eq!(out.parts.len(),2);
        for p in &out.parts {
            assert!((p.linear[1]+2.).abs()<1e-7,"{p:?}");
        }
    }

    #[test]
    fn received_water_neutral_pairs_do_not_drift_or_accumulate_lift() {
        let parents=HashMap::from([("Part".into(),"BasePart".into()),("RodConstraint".into(),"Constraint".into())]);
        for (wind,joint) in [(false,false),(true,false),(false,true),(true,true)] {
            let store=created(json!([
                {"id":"ws","class_name":"Workspace","received_creation_complete":true,
                    "properties":{"Gravity":120.,"FluidForces":if wind {1} else {0},"AirDensity":0.01}},
                {"id":"1:1","class_name":"Part","parent":"ws","received_creation_complete":true,
                    "properties":{"Shape":1,"Size":{"$vector3":[2,2,2]},"Mass":8.,"NetworkOwnerV3":9,"CanCollide":!joint}},
                {"id":"1:2","class_name":"Part","parent":"ws","received_creation_complete":true,
                    "properties":{"Shape":1,"Size":{"$vector3":[2,2,2]},"Mass":8.,"NetworkOwnerV3":9,"CanCollide":!joint}},
                {"id":"a","class_name":"Attachment","parent":"1:1","received_creation_complete":true,"properties":{}},
                {"id":"b","class_name":"Attachment","parent":"1:2","received_creation_complete":true,"properties":{}},
                {"id":"rod","class_name":"RodConstraint","parent":"ws","received_creation_complete":true,
                    "properties":{"Enabled":joint,"Length":2.,"Attachment0":{"$ref":"a"},"Attachment1":{"$ref":"b"}}}
            ]));
            let view=store.view();
            let mut owner=OwnedPartPoses::default();
            owner.receive_water(&water_packet(&[1,255,0,0,0,129,7,0]));
            for (id,y) in [("1:1",3.),("1:2",5.)] {
                owner.observe(&[json!({"kind":"OwnedPartCFrame","instance_id":id,"received_sequence":view.sequence(),
                    "created_sequence":view.read_only_node(id).unwrap().created_sequence(),"received_owner":9,
                    "cframe":{"$cframe":{"position":[-4,y,4],"rotation":[1,0,0,0,1,0,0,0,1]}}})]);
            }
            owner.advance(&view,&parents,9,true,0.);
            for i in 1..=3 {
                let out=owner.advance(&view,&parents,9,true,i as f64/60.);
                assert_eq!(out.parts.len(),2,"{:?}",owner.simulation.skipped);
                for (p,y) in out.parts.iter().zip([3.,5.]) {
                    assert!((p.position[1]-y).abs()<1e-7 && p.linear[1].abs()<1e-7,"{wind} {joint} {p:?}");
                }
            }
        }
    }

    #[test]
    fn owned_terrain_mesh_lands_on_faces_but_not_the_gap() {
        let parents=HashMap::from([("Part".into(),"BasePart".into()),("Terrain".into(),"BasePart".into())]);
        for rise in [0.,4.] {
            let store=created(json!([
                {"id":"ws","class_name":"Workspace","properties":{"Gravity":100.}},
                {"id":"land","class_name":"Terrain","parent":"ws","properties":{"CanCollide":true,
                    "CollisionGroupId":0,"CollisionGeometry":{"kind":"triangle_mesh","material":1536,
                        "vertices":[[-8,-rise,-12],[8,rise,-12],[8,rise,-4],[-8,-rise,-4],
                            [-8,0,4],[8,0,4],[8,0,12],[-8,0,12]],
                        "triangles":[[0,2,1],[0,3,2],[4,6,5],[4,7,6]]}}},
                {"id":"box","class_name":"Part","parent":"ws","received_creation_complete":true,
                    "properties":{"Shape":1,"Size":{"$vector3":[2,2,2]},"Mass":8}}
            ]));
            let view=store.view();
            let scene=Scene::build(&view,&parents);
            let drop_at=|z| {
                let mut loads=scene.loads(&view,"box",[2.;3]).unwrap();
                let frame=PartFrame {id:1,position:[0.,2.,z],rotation:rove_client_core::physics::IDENTITY_ROTATION,
                    linear:[0.;3],angular:[0.;3]};
                step_in_scene(&scene,&view,"box","ws",&frame,[2.;3],0.25,100.,&mut loads,&mut Vec::new(),false,0.).unwrap()
            };
            let (bank,hole,flat)=(drop_at(-8.),drop_at(0.),drop_at(8.));
            assert!(hole.position[1]<0.,"{hole:?}");
            assert!((flat.position[1]-1.).abs()<0.1,"{flat:?}");
            assert!(bank.position[1]>0. && (rise==0. || bank.linear[0]<0.),"{bank:?}");
        }
    }

    #[test]
    fn owned_dry_voxels_preserve_holes_and_surface_friction() {
        let parents=HashMap::from([("Part".into(),"BasePart".into()),("Terrain".into(),"BasePart".into())]);
        let store=created(json!([
            {"id":"ws","class_name":"Workspace","properties":{"Gravity":100.}},
            {"id":"land","class_name":"Terrain","parent":"ws","properties":{"CanCollide":true,
                "CollisionGroupId":0,"CollisionGeometry":{"kind":"voxel_grid",
                    "origin":[-16,-4,-12],"cell_size":[64,4,8],"dimensions":[1,1,3],
                    "occupancy":[true,true,false],"materials":[1536,896,896]}}},
            {"id":"box","class_name":"Part","parent":"ws","received_creation_complete":true,
                "properties":{"Shape":1,"Size":{"$vector3":[2,2,2]},"Mass":8}}
        ]));
        let view=store.view();
        let scene=Scene::build(&view,&parents);
        assert!(scene.pools.is_empty());
        let slide=|z| {
            let mut loads=scene.loads(&view,"box",[2.;3]).unwrap();
            assert!(loads.water.is_none());
            let frame=PartFrame {id:1,position:[0.,1.,z],rotation:rove_client_core::physics::IDENTITY_ROTATION,
                linear:[24.,0.,0.],angular:[0.;3]};
            step_in_scene(&scene,&view,"box","ws",&frame,[2.;3],0.25,100.,&mut loads,&mut Vec::new(),false,0.).unwrap()
        };
        let (ice,rock,hole)=(slide(-8.),slide(0.),slide(8.));
        assert!((ice.position[1]-1.).abs()<0.01 && (rock.position[1]-1.).abs()<0.01);
        assert!(hole.position[1]<0.);
        assert!(ice.linear[0]>rock.linear[0]+1.,"{ice:?} {rock:?}");
    }

    #[test]
    fn owned_voxel_lake_keeps_solid_banks_and_counts_streamed_overlap_once() {
        let parents=HashMap::from([("Part".into(),"BasePart".into()),("Terrain".into(),"BasePart".into())]);
        let store=created(json!([
            {"id":"ws","class_name":"Workspace","properties":{"Gravity":120.}},
            {"id":"1:2","class_name":"Terrain","parent":"ws","properties":{"CanCollide":true,
                "CollisionGroupId":0,"CollisionGeometry":{"kind":"voxel_grid",
                    "origin":[-5,0,0],"cell_size":[6,8,8],"dimensions":[3,1,1],
                    "occupancy":[true,true,true],"materials":[2048,896,2048]}}},
            {"id":"1:1","class_name":"Part","parent":"ws","received_creation_complete":true,
                "properties":{"Shape":1,"Size":{"$vector3":[2,2,2]},"Mass":8,"NetworkOwnerV3":9}}
        ]));
        let view=store.view();
        let mut scene=Scene::build(&view,&parents);
        for streamed in [false,true] {
            if streamed {
                let mut grid=crate::save_game::terrain::Liquid::default();
                grid.receive(&water_packet(&[1,255,0,0,0,129,7,0]));
                scene.water=Some(Arc::new(grid));
            }
            let loads=scene.loads(&view,"1:1",[2.;3]).unwrap();
            let pool=loads.pool.as_ref().expect("missing snapshot lake");
            let sample=|x,shape|pool.owned(loads.water.as_ref().unwrap(),shape,[x,4.,4.],
                &[1.,0.,0.,0.,1.,0.,0.,0.,1.],[2.;3],None,None).unwrap_or_default().fraction;
            for shape in 0..=4 {
                assert!((sample(-2.,shape)-1.).abs()<1e-7);
                assert_eq!(sample(4.,shape),0.);
                assert!((sample(10.,shape)-1.).abs()<1e-7);
            }
            assert!((sample(-5.,0)-if streamed {1.} else {0.5}).abs()<1e-7);
            assert!((sample(1.,0)-0.5).abs()<1e-7);
            let mut frame=PartFrame {id:1,position:[-2.,4.,4.],rotation:rove_client_core::physics::IDENTITY_ROTATION,
                linear:[0.;3],angular:[0.;3]};
            assert!(loads.water_step(loads.water.as_ref().unwrap(),&mut frame,[2.;3],120.,1./240.,false));
            assert!((frame.linear[1]-0.5).abs()<1e-9,"{frame:?}");
            assert!(frame.angular.iter().all(|v|v.abs()<1e-9));
            let surfaces=scene.geometry_in(&view,"1:1","ws",[2.;3],([-6.;3],[14.;3]),&[]).unwrap();
            assert_eq!(surfaces.len(),1);
            assert_eq!(surfaces[0].bounds.center,[4.;3]);
            assert_eq!(surfaces[0].bounds.half_size,[3.,4.,4.]);
        }
    }

    #[test]
    fn owned_water_unions_overlapping_grids_and_keeps_banks_per_workspace() {
        let parents=HashMap::from([("Part".into(),"BasePart".into()),("Terrain".into(),"BasePart".into())]);
        let grid=|id,root,x|json!({"id":id,"class_name":"Terrain","parent":root,
            "properties":{"CanCollide":true,"CollisionGroupId":0,"CollisionGeometry":{
                "kind":"voxel_grid","origin":[x,0,0],"cell_size":[2,8,8],"dimensions":[1,1,2],
                "occupancy":[true,true],"materials":[2048,896]}}});
        let part=|id,root|json!({"id":id,"class_name":"Part","parent":root,
            "received_creation_complete":true,"properties":{"Shape":1,"Size":{"$vector3":[4,2,2]},"Mass":16}});
        for (x,y) in [(-2,-1),(-1,-2)] {
            let store=created(json!([
                {"id":"ws","class_name":"Workspace","properties":{"Gravity":120.}},
                {"id":"other","class_name":"Workspace","properties":{"Gravity":120.}},
                grid("a","ws",x),grid("b","ws",y),grid("c","other",20),
                part("one","ws"),part("two","other")
            ]));
            let view=store.view();
            let scene=Scene::build(&view,&parents);
            let sample=|id,x|scene.loads(&view,id,[4.,2.,2.]).unwrap().pool.unwrap()
                .owned(&Default::default(),1,[x,4.,4.],&rove_client_core::physics::IDENTITY_ROTATION,
                    [4.,2.,2.],None,None).unwrap_or_default();
            let wet=sample("one",0.);
            assert!((wet.fraction-0.75).abs()<1e-8 && (wet.center[0]+0.5).abs()<1e-8,"{wet:?}");
            assert_eq!(sample("two",0.).fraction,0.);
            assert!((sample("two",21.).fraction-0.5).abs()<1e-8);
            let surfaces=scene.geometry_in(&view,"one","ws",[4.,2.,2.],([-6.;3],[24.;3]),&[]).unwrap();
            assert_eq!(surfaces.len(),2);
        }
    }

    #[test]
    fn owned_water_combines_sloping_snapshot_and_streamed_tiles() {
        let parents=HashMap::from([("Part".into(),"BasePart".into()),("Terrain".into(),"BasePart".into())]);
        for (streamed,voxel,fraction) in [(false,false,0.5),(true,false,0.875),
            (false,true,0.875),(true,true,0.875)] {
            // The shell fills y <= x+4; the tile adds the dry portion of x < 0.
            let mut nodes=json!([
                {"id":"ws","class_name":"Workspace","properties":{"Gravity":120.}},
                {"id":"1:2","class_name":"Terrain","parent":"ws","properties":{
                    "CollisionGeometry":{"kind":"triangle_mesh","material":2048,
                        "vertices":[[-4,0,0],[4,0,0],[4,8,0],[-4,0,8],[4,0,8],[4,8,8]],
                        "triangles":[[0,2,1],[3,4,5],[0,1,4],[0,4,3],[1,2,5],[1,5,4],[2,0,3],[2,3,5]]}}},
                {"id":"1:1","class_name":"Part","parent":"ws","received_creation_complete":true,
                    "properties":{"Shape":1,"Size":{"$vector3":[2,2,2]},"Mass":8.*fraction,"NetworkOwnerV3":9}}
            ]);
            if voxel {
                nodes.as_array_mut().unwrap().push(json!({"id":"1:3","class_name":"Terrain","parent":"ws",
                    "properties":{"CollisionGeometry":{"kind":"voxel_grid","origin":[-4,0,0],
                        "cell_size":[4,8,8],"dimensions":[1,1,1],"occupancy":[true],"materials":[2048]}}}));
            }
            let store=created(nodes);
            let view=store.view();
            let mut owner=OwnedPartPoses::default();
            if streamed { owner.receive_water(&water_packet(&[1,255,0,0,0,129,7,0])); }
            owner.observe(&[json!({"kind":"OwnedPartCFrame","instance_id":"1:1","received_sequence":view.sequence(),
                "created_sequence":view.read_only_node("1:1").unwrap().created_sequence(),"received_owner":9,
                "cframe":{"$cframe":{"position":[0,4,4],"rotation":[1,0,0,0,1,0,0,0,1]}}})]);
            owner.advance(&view,&parents,9,true,0.);
            let out=owner.advance(&view,&parents,9,true,1./240.);
            let p=&out.parts[0];
            assert!(p.linear[1].abs()<1e-6,"streamed={streamed} {p:?}");
            assert!(if streamed || voxel {p.angular[2]<0.} else {p.angular[2]>0.},"{p:?}");
            let pool=&owner.simulation.scene.pools["ws"];
            for shape in [3,4] {
                let pos=[2.,2.,4.];
                let wet=pool.owned(&Default::default(),shape,pos,&[1.,0.,0.,0.,1.,0.,0.,0.,1.],
                    [2.;3],None,Some([1.;3])).unwrap();
                assert_eq!(wet.fraction,1.);
                assert!(wet.spin_load.is_some());
                let offset=crate::rust_host::frame_phases::local_physics::primitive_center([2.;3],shape.into());
                for i in 0..3 {assert!((wet.center[i]-pos[i]-offset[i]).abs()<1e-10);}
            }
        }
    }

    #[test]
    fn received_water_displaces_owned_primitives_and_clears_on_stream_out() {
        let packet=water_packet;
        let parents=HashMap::from([("Part".into(),"BasePart".into())]);
        for shape in 0..=4 {
            let mass=crate::rust_host::geometry::part_mass_properties::primitive_volume([2.;3],shape);
            let store=created(json!([
                {"id":"ws","class_name":"Workspace","properties":{"Gravity":120.}},
                {"id":"1:1","class_name":"Part","parent":"ws","received_creation_complete":true,
                    "properties":{"Shape":shape,"Size":{"$vector3":[2,2,2]},"Mass":mass,"NetworkOwnerV3":9}}
            ]));
            let view=store.view();
            let mut owner=OwnedPartPoses::default();
            // Eight water cells at negative X, covering [-8,0] x [0,8] x [0,8].
            owner.receive_water(&packet(&[1,255,0,0,0,129,7,0]));
            owner.observe(&[json!({"kind":"OwnedPartCFrame","instance_id":"1:1","received_sequence":view.sequence(),
                "created_sequence":view.read_only_node("1:1").unwrap().created_sequence(),"received_owner":9,
                "cframe":{"$cframe":{"position":[-4,4,4],"rotation":[1,0,0,0,1,0,0,0,1]}}})]);
            owner.advance(&view,&parents,9,true,0.);
            let dt=1./240.;
            let out=owner.advance(&view,&parents,9,true,dt);
            let p=&out.parts[0];
            assert!((p.position[1]-4.).abs()<1e-7,"{shape} {p:?}");
            assert!(p.linear[1].abs()<1e-6 && p.angular.iter().all(|v|v.abs()<1e-6),"{shape} {p:?}");
            let frame=&mut owner.simulation.bodies.get_mut("1:1").unwrap().frame;
            frame.linear[0]=4.;
            let out=owner.advance(&view,&parents,9,true,2.*dt);
            assert!((out.parts[0].linear[0]-4./(1.+11.2*dt)).abs()<1e-6,"{shape} {:?}",out.parts[0]);
            owner.receive_water(&packet(&[1,255,0,0,1,0]));
            let out=owner.advance(&view,&parents,9,true,3.*dt);
            assert!((out.parts[0].linear[1]+0.5).abs()<1e-6);
            if shape==1 {
                owner.receive_water(&packet(&[1,255,0,0,0,129,7,0]));
                let frame=&mut owner.simulation.bodies.get_mut("1:1").unwrap().frame;
                frame.position=[0.,4.,4.];
                frame.linear=[0.;3];
                let out=owner.advance(&view,&parents,9,true,4.*dt);
                assert!(out.parts[0].angular[2]< -0.17 && out.parts[0].linear[1]< -0.24);
            }
        }
    }

    #[test]
    fn owned_mesh_internal_faces_do_not_catch_wind_or_displace_water_twice() {
        use crate::rust_host::frame_phases::local_physics::OwnedAir;
        let mut grid=crate::save_game::terrain::Liquid::default();
        grid.receive(&water_packet(&[1,255,0,0,0,129,7,0]));
        for (left,right) in [((-2.,0.),(0.,2.)),((-2.,1.),(0.,2.)),((-2.,2.),(-1.,1.))] {
            let blocks=[left,right].into_iter().map(|(lo,hi)| {
                (0..8).map(|i| [if i&1==0 {lo} else {hi},
                    if i&2==0 {-1.} else {1.},if i&4==0 {-1.} else {1.}]).collect()
            }).collect();
            let mesh=Arc::new(crate::rust_host::geometry::FixedGeometry::from_hulls(blocks));
            let size=[4.,2.,2.];
            let loads=crate::owned_part_dynamics::Loads {
                mass:8.,moving_mesh:Some(mesh.clone()),
                air:Some((OwnedAir::new([20.,0.,0.],0.01,0.),0.)),
                ..Default::default()
            };
            let start=PartFrame{id:1,position:[0.;3],rotation:rove_client_core::physics::IDENTITY_ROTATION,
                linear:[0.;3],angular:[0.;3]};
            let h=1./240.;
            let p=dynamics::step_traced(&start,size,h,0.,&loads,&[],&mut |_,_,_|{}).unwrap();
            assert!((p.linear[0]-h).abs()<1e-9,"{left:?} {right:?}: {p:?}");
            let wet=crate::rust_host::geometry::terrain_voxels::water::received_mesh(
                &grid,&mesh,[0.,4.,4.],&start.rotation,size,None).unwrap();
            assert!((wet.fraction-0.5).abs()<1e-8 && (wet.center[0]+1.).abs()<1e-8,"{wet:?}");
        }
    }

    #[test]
    fn owned_mesh_wind_excludes_gaps_and_respects_mass_offset() {
        use crate::rust_host::frame_phases::local_physics::OwnedAir;
        let blocks = [-2.,2.].into_iter().map(|x| {
            (0..8).map(|i| [x+if i&1==0 {-1.} else {1.},
                if i&2==0 {-1.} else {1.},if i&4==0 {-1.} else {1.}]).collect()
        }).collect();
        let mesh=Arc::new(crate::rust_host::geometry::FixedGeometry::from_hulls(blocks));
        let h=1./240.;
        for rotation in [rove_client_core::physics::IDENTITY_ROTATION,[0.,0.,1.,0.,1.,0.,-1.,0.,0.]] {
            let axis=[rotation[2],rotation[5],rotation[8]];
            let loads=crate::owned_part_dynamics::Loads {
                mass:8.,moving_mesh:Some(mesh.clone()),
                air:Some((OwnedAir::new(axis.map(|v|20.*v),0.01,0.),0.)),
                wedge:Some(Box::new(([0.5,0.,0.],[[0.1,0.,0.],[0.,0.1,0.],[0.,0.,0.1]]))),
                ..Default::default()
            };
            let start=PartFrame{id:1,position:[0.;3],rotation,linear:[0.;3],angular:[0.;3]};
            let p=dynamics::step_traced(&start,[6.,2.,2.],h,0.,&loads,&[],&mut |_,_,_|{}).unwrap();
            // Two 2x2 faces at pressure 2, acting half a stud left of the pivot.
            for i in 0..3 {
                assert!((p.linear[i]-axis[i]*2.*h).abs()<1e-9,"{p:?}");
            }
            assert!((p.angular[1]-0.8*h).abs()<1e-9,"{p:?}");
        }
    }

    #[test]
    fn owned_wedges_air_pressure_turns_about_mass_center() {
        let parents = HashMap::from([("WedgePart".into(),"BasePart".into()),("CornerWedgePart".into(),"BasePart".into())]);
        for (class,wind,force,torque) in [
            // The triangular side's pressure line passes through the center.
            ("WedgePart",[-20.,0.,0.],[-36.,0.,0.],[0.;3]),
            // Sloped face centroid (1,-1,1) minus mass center (.75,-1.5,-.75).
            ("CornerWedgePart",[0.,0.,-20.],[0.,-18.,-18.],[22.5,4.5,-4.5]),
        ] {
            for rot in [rove_client_core::physics::IDENTITY_ROTATION,[0.,-1.,0.,1.,0.,0.,0.,0.,1.]] {
                let world = |v:[f64;3]| -> [f64;3] {
                    std::array::from_fn(|i|(0..3).map(|j|rot[i*3+j]*v[j]).sum())
                };
                let store = created(json!([
                    {"id":"ws","class_name":"Workspace","properties":{"FluidForces":1,
                        "AirDensity":0.01,"GlobalWind":{"$vector3":world(wind)}}},
                    {"id":"ramp","class_name":class,"parent":"ws","received_creation_complete":true,
                        "properties":{"Mass":2.,"Size":{"$vector3":[6,6,6]}}}
                ]));
                let view = store.view();
                let loads = Scene::build(&view,&parents).loads(&view,"ramp",[6.;3]).unwrap();
                let start = PartFrame {id:1,position:[0.;3],rotation:rot,linear:[0.;3],angular:[0.;3]};
                let dt = 1./240.;
                let p = dynamics::step_traced(&start,[6.;3],dt,0.,&loads,&[],&mut |_,_,_|{}).unwrap();
                let tensor = if class=="WedgePart" {[[8.,0.,0.],[0.,10.,-2.],[0.,-2.,10.]]}
                    else {[[6.975,-1.35,0.675],[-1.35,8.55,1.35],[0.675,1.35,6.975]]};
                let spin:[f64;3] = std::array::from_fn(|i|(0..3).map(|j|p.rotation[3*j+i]*p.angular[j]).sum());
                let momentum:[f64;3] = std::array::from_fn(|i|(0..3).map(|j|tensor[i][j]*spin[j]).sum());
                for i in 0..3 {
                    let angular:f64 = (0..3).map(|j|p.rotation[3*i+j]*momentum[j]).sum();
                    assert!((p.linear[i]*2.-world(force)[i]*dt).abs()<1e-8 && (angular-world(torque)[i]*dt).abs()<1e-8,
                        "{class} {i} angular impulse {angular} {p:?}");
                }
            }
        }
    }

    #[test]
    fn owned_air_pressure_tracks_shape_height_spin_and_opt_out() {
        let parents = HashMap::from([("Part".into(),"BasePart".into())]);
        let mut store = created(json!([
            {"id":"ws","class_name":"Workspace","properties":{"FluidForces":{"$enum":{"value":1}},
                "AirDensity":1.,"GlobalWind":{"$vector3":[12,0,0]}}},
            {"id":"box","class_name":"Part","parent":"ws","properties":{"Mass":2.,"Shape":1}}
        ]));
        let scene = Scene::build(&store.view(),&parents);
        let step = |store:&WorldStore,height,spin| {
            let loads = scene.loads(&store.view(),"box",[2.;3]).unwrap();
            let frame = PartFrame {id:1,position:[0.,height,0.],rotation:rove_client_core::physics::IDENTITY_ROTATION,
                linear:[0.;3],angular:[0.,0.,spin]};
            dynamics::step_traced(&frame,[2.;3],1./240.,0.,&loads,&[],&mut |_,_,_| {}).unwrap()
        };
        let pi = std::f64::consts::PI;
        for (seq,id,fields,expected) in [
            // A shape edit invalidates a previous mass report. Hold mass
            // constant to isolate the pressure integral for each primitive.
            (3,"box",json!({"Shape":1,"Mass":2.}),0.6),
            (4,"box",json!({"Shape":0,"Mass":2.}),0.075*pi),
            (5,"box",json!({"Shape":2,"Mass":2.}),0.15*pi),
            (6,"box",json!({"EnableFluidForces":false}),0.),
            (7,"box",json!({"EnableFluidForces":true,"Shape":1,"Mass":2.}),0.6),
            (8,"ws",json!({"FluidForces":0}),0.),
            (9,"ws",json!({"FluidForces":1,"AirDensity":1e8}),12.),
            (10,"ws",json!({"AirDensity":1.,"GlobalWind":{"$vector3":[0,0,0]}}),0.),
            (11,"ws",json!({"FluidForces":"Experimental","GlobalWind":{"$vector3":[12,0,0]}}),0.6),
            (12,"ws",json!({"FluidForces":{"$enum":{"type":"Material","value":1}}}),0.),
            (13,"ws",json!({"FluidForces":{"$enum":{"name":"Default","value":1}}}),0.),
            (14,"ws",json!({"FluidForces":{"$enum":{"name":"Experimental"}}}),0.6),
            (15,"ws",json!({"FluidForces":{"$enum":1},"GlobalWind":{"$vector3":[0,0,0]}}),0.),
        ] {
            store.apply_delta(&json!({"version":1,"delta":true,"sequence":seq,"actions":[
                {"kind":"set","sequence":seq,"id":id,"fields":fields}
            ]})).unwrap();
            let out = step(&store,0.,0.);
            assert!((out.linear[0]-expected).abs()<1e-8,"{seq}: {out:?}");
            if seq==3 { assert!((step(&store,100000.,0.).linear[0]-0.03).abs()<1e-8); }
        }
        let spin = step(&store,0.,10.);
        assert!((spin.angular[2]-(10.-100./320.)).abs()<1e-7,"{spin:?}");
        assert!(spin.linear.iter().all(|x|x.abs()<1e-8));
    }

    #[test]
    fn owned_air_pressure_rechecks_wind_driven_wall_contacts() {
        let parents = HashMap::from([("Part".into(),"BasePart".into())]);
        let store = created(json!([
            {"id":"ws","class_name":"Workspace","properties":{"FluidForces":1,"AirDensity":1.,
                "GlobalWind":{"$vector3":[100,0,0]}}},
            {"id":"box","class_name":"Part","parent":"ws","received_creation_complete":true,
                "properties":{"CustomPhysicalProperties":{"$physical_properties":[1,0,0,1,1]}}},
            {"id":"wall","class_name":"Part","parent":"ws","received_creation_complete":true,
                "properties":{"CanCollide":true,"Anchored":true,"Size":{"$vector3":[1,6,10]},
                    "CustomPhysicalProperties":{"$physical_properties":[1,0,0,1,1]},
                    "CFrame":{"position":[9,0,0],"rotation_id":2}}}
        ]));
        let view = store.view();
        let scene = Scene::build(&view,&parents);
        let mut loads = scene.loads(&view,"box",[2.;3]).unwrap();
        let start = PartFrame {id:1,position:[0.;3],rotation:rove_client_core::physics::IDENTITY_ROTATION,
            linear:[0.;3],angular:[0.;3]};
        let mut path = Vec::new();
        let out = step_in_scene(&scene,&view,"box","ws",&start,[2.;3],0.25,0.,&mut loads,&mut path,true,0.).unwrap();
        assert!((out.position[0]-7.5).abs()<1e-5 && out.linear[0].abs()<1e-5,"{out:?}");
        assert!(path.iter().all(|(_,end,_)|end[0]<=7.50001));
    }

    #[test]
    fn coupled_rockets_hover_without_gravity_drift() {
        let parents = HashMap::from([("Part".into(),"BasePart".into()),
            ("RocketPropulsion".into(),"BodyMover".into()),("LinearVelocity".into(),"Constraint".into())]);
        for (reacts,wet) in [(true,false),(false,false),(true,true),(false,true)] {
            let store = created(json!([
                {"id":"ws","class_name":"Workspace","properties":{"Gravity":120.}},
                {"id":"1:1","class_name":"Part","parent":"ws","received_creation_complete":true,
                    "properties":{"Mass":2.,"Size":{"$vector3":[2,2,2]},"NetworkOwnerV3":9,"CanCollide":false}},
                {"id":"1:2","class_name":"Part","parent":"ws","received_creation_complete":true,
                    "properties":{"Mass":4.,"Size":{"$vector3":[2,2,2]},"NetworkOwnerV3":9,"CanCollide":false}},
                {"id":"a","class_name":"Attachment","parent":"1:1","received_creation_complete":true,"properties":{}},
                {"id":"b","class_name":"Attachment","parent":"1:2","received_creation_complete":true,"properties":{}},
                {"id":"linear","class_name":"LinearVelocity","parent":"ws","received_creation_complete":true,
                    "properties":{"Attachment0":{"$ref":"a"},"Attachment1":{"$ref":"b"},"RelativeTo":1,
                        "ForceLimitsEnabled":false,"ReactionForceEnabled":reacts,"VectorVelocity":{"$vector3":[0,0,0]}}},
                {"id":"r1","class_name":"RocketPropulsion","parent":"1:1","properties":{"Active":reacts,"MaxSpeed":0,"CartoonFactor":0}},
                {"id":"r2","class_name":"RocketPropulsion","parent":"1:2","properties":{"Active":true,"MaxSpeed":0,"CartoonFactor":0}}
            ]));
            let view = store.view();
            let mut owner = OwnedPartPoses::default();
            if wet { owner.receive_water(&water_packet(&[1,255,0,0,0,129,7,0])); }
            for (id,x) in [("1:1",-6.),("1:2",-2.)] {
                owner.observe(&[json!({"kind":"OwnedPartCFrame","instance_id":id,"received_sequence":view.sequence(),
                    "created_sequence":view.read_only_node(id).unwrap().created_sequence(),"received_owner":9,
                    "cframe":{"$cframe":{"position":[x,4,4],"rotation":[1,0,0,0,1,0,0,0,1]}}})]);
            }
            owner.advance(&view,&parents,9,true,0.);
            let mut sim=std::mem::take(&mut owner.simulation);
            let solved=reactions::prepare(&mut sim.scene,&sim.bodies,&owner,&view,&parents,9,0.1);
            assert_eq!(solved.len(),2);
            for body in solved.into_values() {
                let p=body.unwrap().frame;
                assert!(p.linear[1].abs()<1e-9 && (p.position[1]-4.).abs()<1e-9,
                    "reacts={reacts} wet={wet}: {p:?}");
            }
        }
    }

    #[test]
    fn owned_coupled_drives_share_scripted_force_and_torque_on_first_step() {
        let parents = HashMap::from([("Part".into(),"BasePart".into()),
            ("RocketPropulsion".into(),"BodyMover".into()),
            ("AngularVelocity".into(),"Constraint".into()),("LinearVelocity".into(),"Constraint".into()),
            ("BodyThrust".into(),"BodyMover".into()),("BodyForce".into(),"BodyMover".into())]);
        for (source,socket) in [("1:1","a"),("1:2","b")] {
            for (class,reacts) in [("BodyThrust",true),("BodyForce",true),
                ("RocketPropulsion",true),("RocketPropulsion",false)] {
                if !reacts && source != "1:2" { continue; }
                let rocket = class == "RocketPropulsion";
                let store = created(json!([
                    {"id":"ws","class_name":"Workspace","properties":{"Gravity":0.}},
                    {"id":"1:1","class_name":"Part","parent":"ws","received_creation_complete":true,
                        "properties":{"Mass":2.,"Size":{"$vector3":[2,2,2]},"NetworkOwnerV3":9,"CanCollide":false}},
                    {"id":"1:2","class_name":"Part","parent":"ws","received_creation_complete":true,
                        "properties":{"Mass":4.,"Size":{"$vector3":[2,2,2]},"NetworkOwnerV3":9,"CanCollide":false}},
                    {"id":"a","class_name":"Attachment","parent":"1:1","received_creation_complete":true,"properties":{}},
                    {"id":"b","class_name":"Attachment","parent":"1:2","received_creation_complete":true,"properties":{}},
                    {"id":"linear","class_name":"LinearVelocity","parent":"ws","received_creation_complete":true,
                        "properties":{"Attachment0":{"$ref":"a"},"Attachment1":{"$ref":"b"},"RelativeTo":1,
                            "ForceLimitsEnabled":false,"ReactionForceEnabled":reacts,"VectorVelocity":{"$vector3":[0,0,0]}}},
                    {"id":"angular","class_name":"AngularVelocity","parent":"ws","received_creation_complete":true,
                        "properties":{"Attachment0":{"$ref":"a"},"Attachment1":{"$ref":"b"},"RelativeTo":1,
                            "MaxTorque":10000.,"ReactionTorqueEnabled":reacts,"AngularVelocity":{"$vector3":[0,0,0]}}},
                    {"id":"push","class_name":class,"parent":source,
                        "properties":{"Force":{"$vector3":[480,0,0]},"Location":{"$vector3":[0,1,0]},
                            "Active":true,"TargetOffset":{"$vector3":[100,0,0]},"MaxThrust":480,
                            "TurnP":100000,"MaxTorque":{"$vector3":[0,480,0]}}},
                    {"id":"spin","class_name":"Torque","parent":"ws","received_creation_complete":true,
                        "properties":{"Enabled":class=="BodyForce","Attachment0":{"$ref":socket},"RelativeTo":2,"Torque":{"$vector3":[0,0,-480]}}}
                ]));
                let view = store.view();
                let mut owner = OwnedPartPoses::default();
                for (id,x) in [("1:1",0.),("1:2",10.)] {
                    owner.observe(&[json!({"kind":"OwnedPartCFrame","instance_id":id,"received_sequence":9,
                        "created_sequence":view.read_only_node(id).unwrap().created_sequence(),"received_owner":9,
                        "cframe":{"$cframe":{"position":[x,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}}})]);
                }
                owner.advance(&view,&parents,9,true,0.);
                let step = owner.advance(&view,&parents,9,true,1./240.);
                assert_eq!(step.parts.len(),2,"{:?}",owner.simulation.skipped);
                // One-way followers add no mass or inertia to the reference.
                let speed = if reacts { 1./3. } else { 0.5 };
                let spin = if reacts { -0.5 } else { -0.75 };
                for p in step.parts {
                    assert!((p.linear[0]-speed).abs()<1e-8 && (p.angular[if rocket {1} else {2}]-spin).abs()<1e-8,
                        "source={source} class={class} reacts={reacts}: {p:?}");
                }
            }
        }
    }

    #[test]
    fn owned_air_pressure_transfers_before_coupled_drives_in_either_order() {
        for (class,shape) in [("LinearVelocity",1),("RodConstraint",1),("LinearVelocity",3),("RodConstraint",3)] {
            let center = if shape==3 {[0.,-1./3.,1./3.]} else {[0.;3]};
            for exposed in ["1:1","1:2"] {
                let parents = HashMap::from([("Part".into(),"BasePart".into()),(class.into(),"Constraint".into())]);
                let store = created(json!([
                    {"id":"ws","class_name":"Workspace","properties":{"Gravity":0.,"FluidForces":1,
                        "AirDensity":1.,"GlobalWind":{"$vector3":[12,0,0]}}},
                    {"id":"1:1","class_name":"Part","parent":"ws","received_creation_complete":true,
                        "properties":{"NetworkOwnerV3":9,"Mass":2.,"Size":{"$vector3":[2,2,2]},
                            "Shape":shape,"EnableFluidForces":exposed=="1:1","CanCollide":false}},
                    {"id":"1:2","class_name":"Part","parent":"ws","received_creation_complete":true,
                        "properties":{"NetworkOwnerV3":9,"Mass":4.,"Size":{"$vector3":[2,2,2]},
                            "Shape":shape,"EnableFluidForces":exposed=="1:2","CanCollide":false,
                            "CFrame":{"position":[10,0,0],"rotation_id":2}}},
                    {"id":"a","class_name":"Attachment","parent":"1:1","received_creation_complete":true,
                        "properties":{"CFrame":{"position":center,"rotation_id":2}}},
                    {"id":"b","class_name":"Attachment","parent":"1:2","received_creation_complete":true,
                        "properties":{"CFrame":{"position":center,"rotation_id":2}}},
                    {"id":"joint","class_name":class,"parent":"ws","received_creation_complete":true,
                        "properties":{"Attachment0":{"$ref":"a"},"Attachment1":{"$ref":"b"},"Length":10.,
                            "RelativeTo":1,"VectorVelocity":{"$vector3":[0,0,0]},
                            "ForceLimitsEnabled":false,"ReactionForceEnabled":true}}
                ]));
                let view = store.view();
                let mut owner = OwnedPartPoses::default();
                for (id,x) in [("1:1",0.),("1:2",10.)] {
                    owner.observe(&[json!({"kind":"OwnedPartCFrame","instance_id":id,"received_sequence":6,
                        "created_sequence":view.read_only_node(id).unwrap().created_sequence(),"received_owner":9,
                        "cframe":{"$cframe":{"position":[x,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}}})]);
                }
                owner.advance(&view,&parents,9,true,0.);
                let mut speed = 0_f64;
                for tick in [1,5] {
                    for _ in 0..if tick==1 {1} else {4} {
                        // A triangular end has half the area of the box face.
                        let area = if shape==3 {2.} else {4.};
                        speed += 0.5*area*(12.-speed).powi(2)/(240.*6.);
                    }
                    let step = owner.advance(&view,&parents,9,true,tick as f64/240.);
                    assert_eq!(step.parts.len(),2,"{:?}",owner.simulation.skipped);
                    for p in &step.parts {
                        assert!((p.linear[0]-speed).abs()<1e-7 && p.angular.iter().all(|w|w.abs()<1e-8),
                            "{class} shape={shape} {exposed} tick={tick}: {p:?}");
                    }
                    assert!((step.parts[1].position[0]-step.parts[0].position[0]-10.).abs()<1e-7);
                }
            }
        }
    }

    #[test]
    fn owned_gravity_defaults_and_updates_reach_free_and_coupled_parts() {
        let parents = HashMap::from([("Part".into(),"BasePart".into()),
            ("RodConstraint".into(),"Constraint".into())]);
        for linked in [false,true] {
            let mut nodes = json!([
                {"id":"ws","class_name":"Workspace","properties":{}},
                {"id":"1:1","class_name":"Part","parent":"ws","received_creation_complete":true,
                    "properties":{"NetworkOwnerV3":9,"Mass":2.,"Size":{"$vector3":[2,2,2]}}},
                {"id":"1:2","class_name":"Part","parent":"ws","received_creation_complete":true,
                    "properties":{"NetworkOwnerV3":9,"Mass":2.,"Size":{"$vector3":[2,2,2]},
                        "CFrame":{"position":[10,0,0],"rotation_id":2}}}
            ]);
            if linked {
                nodes.as_array_mut().unwrap().extend([
                    json!({"id":"a","class_name":"Attachment","parent":"1:1","received_creation_complete":true,"properties":{}}),
                    json!({"id":"b","class_name":"Attachment","parent":"1:2","received_creation_complete":true,"properties":{}}),
                    json!({"id":"rod","class_name":"RodConstraint","parent":"ws","received_creation_complete":true,
                        "properties":{"Attachment0":{"$ref":"a"},"Attachment1":{"$ref":"b"},"Length":10.}})
                ]);
            }
            let mut store = created(nodes);
            let mut owner = OwnedPartPoses::default();
            for (id,x) in [("1:1",0.),("1:2",10.)] {
                owner.observe(&[json!({"kind":"OwnedPartCFrame","instance_id":id,"received_sequence":if linked {6} else {3},
                    "created_sequence":store.view().read_only_node(id).unwrap().created_sequence(),"received_owner":9,
                    "cframe":{"$cframe":{"position":[x,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}}})]);
            }
            owner.advance(&store.view(),&parents,9,true,0.);
            let mut speed = 0.;
            for (tick,g) in [196.2,1800.,0.,crate::live_physics::MAX_LOCAL_GRAVITY].into_iter().enumerate() {
                if tick!=0 {
                    let seq = (if linked {6} else {3})+tick;
                    store.apply_delta(&json!({"version":1,"delta":true,"sequence":seq,"actions":[
                        {"kind":"set","sequence":seq,"id":"ws","fields":{"Gravity":g}}
                    ]})).unwrap();
                }
                let step = owner.advance(&store.view(),&parents,9,true,(tick+1) as f64/240.);
                assert_eq!(step.parts.len(),2,"linked={linked} gravity={g}: {:?}",owner.simulation.skipped);
                speed -= g/240.;
                for p in step.parts { assert!((p.linear[1]-speed).abs()<1e-7,"{p:?}"); }
            }
        }
    }

    #[test]
    fn owned_surface_rotate_samples_each_substep_for_fixed_and_dynamic_axles() {
        for anchored in [true,false] {
            for class in ["RotateV","RotateP"] {
                let parents = HashMap::from([("Part".into(),"BasePart".into()),(class.into(),"JointInstance".into())]);
                let store = created(json!([
                    {"id":"ws","class_name":"Workspace","properties":{"Gravity":0.}},
                    {"id":"1:1","class_name":"Part","parent":"ws","received_creation_complete":true,
                        "properties":{"Anchored":anchored,"NetworkOwnerV3":9,"CanCollide":false,"Mass":2.,
                            "CFrame":{"position":[0,0,0],"rotation_id":2},"Size":{"$vector3":[2,2,2]},
                            "BackSurfaceInput":13,"BackParamA":0.1,"BackParamB":std::f64::consts::TAU}},
                    {"id":"1:2","class_name":"Part","parent":"ws","received_creation_complete":true,
                        "properties":{"NetworkOwnerV3":9,"CanCollide":false,"Mass":2.,"Size":{"$vector3":[2,2,2]}}},
                    {"id":"joint","class_name":class,"parent":"ws","received_creation_complete":true,
                        "properties":{"Part0":{"$ref":"1:1"},"Part1":{"$ref":"1:2"}}}
                ]));
                let view = store.view();
                let run = |count| {
                    let mut owner = OwnedPartPoses::default();
                    for id in ["1:1","1:2"] {
                        if anchored && id=="1:1" { continue; }
                        owner.observe(&[json!({"kind":"OwnedPartCFrame","instance_id":id,"received_sequence":4,
                            "created_sequence":view.read_only_node(id).unwrap().created_sequence(),"received_owner":9,
                            "cframe":{"$cframe":{"position":[0,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}}})]);
                    }
                    owner.advance(&view,&parents,9,true,2.);
                    for tick in 1..=count {
                        owner.advance(&view,&parents,9,true,2.+0.25*tick as f64/count as f64);
                    }
                    owner.simulation.bodies["1:2"].frame.clone()
                };
                let short = run(60);
                let long = run(1);
                assert!(short.rotation[3]>0.03 && (short.rotation[3]-long.rotation[3]).abs()<1e-7
                    && (short.angular[2]-long.angular[2]).abs()<1e-7,"{class} anchored={anchored}: {short:?} vs {long:?}");
            }
        }
    }

    #[test]
    fn owned_surface_rotate_uses_joint_z_and_part_zero_input() {
        for (class,input,expected) in [("Rotate",12,3.),("RotateV",12,6.),("RotateV",13,-12.),
            ("RotateV",0,3.),("RotateP",12,9.)] {
            let parents = HashMap::from([("Part".into(),"BasePart".into()),(class.into(),"JointInstance".into())]);
            let store = created(json!([
                {"id":"ws","class_name":"Workspace","properties":{"DistributedGameTime":3.}},
                {"id":"base","class_name":"Part","parent":"ws","properties":{"Anchored":true,
                    "BackSurfaceInput":input,"BackParamB":if input==13 {std::f64::consts::FRAC_PI_2} else {0.1},
                    "BackParamA":0.2,"CFrame":{"position":[0,0,0],"rotation_id":2}}},
                {"id":"wheel","class_name":"Part","parent":"ws","properties":{"Mass":2.}},
                {"id":"joint","class_name":class,"parent":"base","received_creation_complete":true,
                    "properties":{"Part0":{"$ref":"base"},"Part1":{"$ref":"wheel"},"BaseAngle":0.05,
                        "C0":{"position":[2,0,0],"rotation_id":2}}}
            ]));
            let view = store.view();
            let scene = Scene::build(&view,&parents);
            let loads = scene.loads(&view,"wheel",[2.;3]).unwrap();
            let start = PartFrame {id:1,position:[2.,0.,0.],rotation:rove_client_core::physics::IDENTITY_ROTATION,
                linear:[0.,1.,0.],angular:[1.,0.,3.]};
            let out = dynamics::step_traced(&start,[2.;3],1./240.,0.,&loads,&[],&mut |_,_,_| {}).unwrap();
            assert!(out.linear.iter().all(|v|v.abs()<1e-8) && out.angular[0].abs()<1e-8,"{class}: {out:?}");
            assert!((out.angular[2]-expected).abs()<1e-6,"{class} {input}: {out:?}");
        }
    }

    #[test]
    fn owned_rail_travel_stops_and_motors() {
        for class in ["PrismaticConstraint","CylindricalConstraint"] {
            let cylinder = class=="CylindricalConstraint";
            for (a,b,sign) in [("b","a",1.),("a","b",-1.)] {
                let parents = HashMap::from([("Part".into(),"BasePart".into()),(class.into(),"Constraint".into())]);
                for (mut settings,x,v,expected) in [
                    (json!({}),2.,3.,3.),
                    (json!({"ActuatorType":1,"Velocity":8.,"MotorMaxForce":240.}),0.,0.,0.5),
                    (json!({"ActuatorType":"Motor","Velocity":8.,"MotorMaxForce":240.}),0.,0.,0.5),
                    (json!({"ActuatorType":{"$enum":{"type":"Material","value":1}},
                        "Velocity":8.,"MotorMaxForce":240.}),0.,0.,0.),
                    (json!({"ActuatorType":{"$enum":{"type":"Material","value":1}},
                        "Velocity":8.,"MotorMaxForce":240.,"LimitsEnabled":true,
                        "LowerLimit":1.,"UpperLimit":1.}),2.,6.,0.),
                    (json!({"AngularActuatorType":{"$enum":{"type":"ActuatorType","name":"Motor"}},
                        "MotorMaxTorque":160.,"AngularVelocity":10.,
                        "ActuatorType":{"$enum":"Servo"},"TargetPosition":6.,"ServoMaxForce":10000.,"Speed":3.}),0.,0.,3.),
                    (json!({"ActuatorType":1,"Velocity":8.,"MotorMaxForce":10000.,"MotorMaxAcceleration":60.}),0.,0.,0.25),
                    (json!({"ActuatorType":2,"TargetPosition":6.,"ServoMaxForce":10000.,"Speed":3.}),0.,0.,3.),
                    (json!({"LimitsEnabled":true,"UpperLimit":2.,"Restitution":0.5}),1.99,6.,-3.),
                    (json!({"LimitsEnabled":true,"LowerLimit":1.,"UpperLimit":1.}),2.,6.,0.),
                    (json!({"AngularActuatorType":1,"MotorMaxTorque":160.,"AngularVelocity":10.,
                        "ActuatorType":1,"Velocity":8.,"MotorMaxForce":240.}),0.,0.,0.5),
                ] {
                    settings["Enabled"] = json!(true);
                    settings["Attachment0"] = json!({"$ref":a});
                    settings["Attachment1"] = json!({"$ref":b});
                    let store = created(json!([
                        {"id":"ws","class_name":"Workspace","properties":{}},
                        {"id":"bob","class_name":"Part","parent":"ws","properties":{"Mass":2.}},
                        {"id":"base","class_name":"Part","parent":"ws","properties":{"Anchored":true,
                            "CFrame":{"position":[0,0,0],"rotation_id":2}}},
                        {"id":"a","class_name":"Attachment","parent":"bob","received_creation_complete":true,"properties":{}},
                        {"id":"b","class_name":"Attachment","parent":"base","received_creation_complete":true,"properties":{}},
                        {"id":"joint","class_name":class,"parent":"ws","received_creation_complete":true,"properties":settings}
                    ]));
                    let view = store.view();
                    let scene = Scene::build(&view,&parents);
                    let loads = scene.loads(&view,"bob",[2.;3]).unwrap();
                    let start = PartFrame {id:1,position:[sign*x,1.,0.],rotation:rove_client_core::physics::IDENTITY_ROTATION,
                        linear:[sign*v,2.,0.],angular:[3.,1.,0.]};
                    let out = dynamics::step_traced(&start,[2.;3],1./240.,0.,&loads,&[],&mut |_,_,_| {}).unwrap();
                    let goal = settings["UpperLimit"].as_f64().unwrap_or(x+expected/240.);
                    assert!((out.position[0]-sign*goal).abs()<1e-7 && out.position[1].abs()<1e-7,"{class} {settings} {out:?}");
                    assert!((out.linear[0]-sign*expected).abs()<1e-7 && out.linear[1].abs()<1e-7,"{settings} {out:?}");
                    let spin = if !cylinder {0.} else if settings.get("AngularActuatorType").is_some() {
                        3.+sign*0.5
                    } else {3.};
                    assert!((out.angular[0]-spin).abs()<1e-7 && out.angular[1].abs()<1e-7,"{out:?}");
                }
            }
        }
    }

    #[test]
    fn owned_socket_limits_and_free_axes() {
        for (class,props,spin,expected) in [
            ("BallSocketConstraint",json!({}),[3.,0.,0.],[3.,0.,0.]),
            ("BallSocketConstraint",json!({"MaxFrictionTorque":160.}),[3.,0.,0.],[2.5,0.,0.]),
            ("BallSocketConstraint",json!({"MaxFrictionTorqueXml":160.}),[3.,0.,0.],[2.5,0.,0.]),
            ("BallSocketConstraint",json!({"LimitsEnabled":true,"UpperAngle":0.}),[0.,3.,0.],[0.;3]),
            ("BallSocketConstraint",json!({"LimitsEnabled":true,"UpperAngle":1.,"Restitution":0.5}),[0.,0.,6.],[0.,0.,-3.]),
            ("BallSocketConstraint",json!({"TwistLimitsEnabled":true,"TwistLowerAngle":-1.,"TwistUpperAngle":1.}),[6.,0.,0.],[0.;3]),
            ("UniversalConstraint",json!({}),[0.;3],[0.;3]),
            ("HingeConstraint",json!({}),[0.,3.,0.],[0.;3]),
            ("HingeConstraint",json!({}),[3.,0.,0.],[3.,0.,0.]),
            ("HingeConstraint",json!({"LimitsEnabled":true,"LowerAngle":-1.,"UpperAngle":1.,
                "Restitution":0.5}),[6.,0.,0.],[-3.,0.,0.]),
            ("HingeConstraint",json!({"ActuatorType":1,"MotorMaxTorque":160.,
                "AngularVelocity":7.}),[0.;3],[0.5,0.,0.]),
            ("HingeConstraint",json!({"ActuatorType":{"$enum":{"name":"None","value":1}},
                "MotorMaxTorque":160.,"AngularVelocity":7.}),[0.;3],[0.;3]),
            ("HingeConstraint",json!({"ActuatorType":{"$enum":1},"MotorMaxTorque":160.,
                "AngularVelocity":7.}),[0.;3],[0.5,0.,0.]),
            ("HingeConstraint",json!({"ActuatorType":{"$enum":{"value":1}},"MotorMaxTorque":10000.,
                "AngularVelocity":7.,"MotorMaxAcceleration":60.}),[0.;3],[0.25,0.,0.]),
            ("HingeConstraint",json!({"ActuatorType":2,"ServoMaxTorque":10000.,
                "AngularSpeed":2.,"TargetAngle":45.}),[0.;3],[2.,0.,0.]),
        ] {
            for reverse in [false,true] {
                let parents = HashMap::from([("Part".into(),"BasePart".into()),(class.into(),"Constraint".into())]);
                let (a,b) = if reverse {("b","a")} else {("a","b")};
                let mut settings = props.clone();
                settings["Enabled"] = json!(true);
                settings["Attachment0"] = json!({"$ref":a});
                settings["Attachment1"] = json!({"$ref":b});
                let mut store = created(json!([
                    {"id":"ws","class_name":"Workspace","properties":{}},
                    {"id":"bob","class_name":"Part","parent":"ws","properties":{"Mass":2.}},
                    {"id":"base","class_name":"Part","parent":"ws","properties":{"Anchored":true,
                        "CFrame":{"position":[0,0,0],"rotation_id":2}}},
                    {"id":"a","class_name":"Attachment","parent":"bob","received_creation_complete":true,"properties":{}},
                    {"id":"b","class_name":"Attachment","parent":"base","received_creation_complete":true,"properties":{}},
                    {"id":"joint","class_name":class,"parent":"ws","received_creation_complete":true,"properties":settings}
                ]));
                let view = store.view();
                let scene = Scene::build(&view,&parents);
                let loads = scene.loads(&view,"bob",[2.;3]).unwrap();
                let start = PartFrame {id:1,position:[1.;3],rotation:rove_client_core::physics::IDENTITY_ROTATION,
                    linear:[2.;3],angular:spin};
                let out = dynamics::step_traced(&start,[2.;3],1./240.,0.,&loads,&[],&mut |_,_,_| {}).unwrap();
                let mut expected = expected;
                if settings.get("ActuatorType").is_some() {
                    if !reverse { expected[0] *= -1.; }
                    assert!((out.rotation[7]-(expected[0]/240_f64).sin()).abs()<1e-7,"{settings} {out:?}");
                }
                for i in 0..3 {
                    assert!(out.position[i].abs()<1e-7 && out.linear[i].abs()<1e-7,"{out:?}");
                    assert!((out.angular[i]-expected[i]).abs()<1e-6,"{settings} {out:?}");
                }
                if class=="UniversalConstraint" { assert!(out.rotation[4].abs()<1e-7); }
                if settings.get("MaxFrictionTorqueXml").is_some() {
                    for (seq,fields,speed) in [(10,json!({"MaxFrictionTorque":0.}),3.),
                                               (11,json!({"MaxFrictionTorqueXml":320.}),2.)] {
                        store.apply_delta(&json!({"version":1,"delta":true,"sequence":seq,"actions":[
                            {"kind":"set","sequence":seq,"id":"joint","fields":fields}
                        ]})).unwrap();
                        let loads = scene.loads(&store.view(),"bob",[2.;3]).unwrap();
                        let out = dynamics::step_traced(&start,[2.;3],1./240.,0.,&loads,&[],&mut |_,_,_| {}).unwrap();
                        assert!((out.angular[0]-speed).abs()<1e-6,"{fields} {out:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn owned_joints_react_by_mass_and_inertia() {
        for (class,a,b) in ["Plane","PlaneConstraint","RotateV","BallSocketConstraint","TorsionSpringConstraint","HingeConstraint",
            "PrismaticConstraint","CylindricalConstraint","AnimationConstraint"].into_iter()
            .flat_map(|c|[(c,"a","b"),(c,"b","a")]) {
            let torsion = class=="TorsionSpringConstraint";
            let frame = if torsion {json!({"position":[0,1,0],"rotation":[0,-1,0,1,0,0,0,0,1]})}
                else {json!({"position":[0,1,0],"rotation_id":2})};
            let parent = if class=="RotateV" {"JointInstance"} else {"Constraint"};
            let parents = HashMap::from([("Part".into(),"BasePart".into()),(class.into(),parent.into())]);
            let store = created(json!([
                {"id":"ws","class_name":"Workspace","properties":{"Gravity":0.}},
                {"id":"1:1","class_name":"Part","parent":"ws","received_creation_complete":true,
                    "properties":{"Mass":2.,"Size":{"$vector3":[2,2,2]},"NetworkOwnerV3":9,"CanCollide":false,
                        "BackSurfaceInput":12,"BackParamB":0.1}},
                {"id":"1:2","class_name":"Part","parent":"ws","received_creation_complete":true,
                    "properties":{"Mass":4.,"Size":{"$vector3":[2,2,2]},"NetworkOwnerV3":9,"CanCollide":false,
                        "BackSurfaceInput":12,"BackParamB":0.1,
                        "CFrame":{"position":[4,0,0],"rotation_id":2}}},
                {"id":"a","class_name":"Attachment","parent":"1:1","properties":{
                    "CFrame":{"position":[0,1,0],"rotation_id":2}}},
                {"id":"b","class_name":"Attachment","parent":"1:2","properties":{
                    "CFrame":frame}},
                {"id":"joint","class_name":class,"parent":"ws","received_creation_complete":true,
                    "properties":{"Enabled":true,"Attachment0":{"$ref":a},"Attachment1":{"$ref":b},
                        "Part0":{"$ref":if a=="a" {"1:1"} else {"1:2"}},
                        "Part1":{"$ref":if b=="b" {"1:2"} else {"1:1"}},
                        "MaxTorque":160.,"MaxForce":240.,"Stiffness":1000.,"ActuatorType":1,
                        "MotorMaxTorque":160.,"AngularVelocity":5.,"MotorMaxForce":240.,"Velocity":7.}}
            ]));
            let view = store.view();
            let mut owner = OwnedPartPoses::default();
            for (id,x) in [("1:1",0.),("1:2",4.)] {
                owner.observe(&[json!({"kind":"OwnedPartCFrame","instance_id":id,"received_sequence":6,
                    "created_sequence":view.read_only_node(id).unwrap().created_sequence(),"received_owner":9,
                    "cframe":{"$cframe":{"position":[x,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}}})]);
            }
            owner.advance(&view,&parents,9,true,0.);
            let step = owner.advance(&view,&parents,9,true,1./240.);
            assert_eq!(step.parts.len(),2,"{}",owner.report());
            for (i,part) in step.parts.iter().enumerate() {
                if class=="AnimationConstraint" {
                    let rate = [0.5,-0.25][i];
                    assert!((part.linear[0]-rate).abs()<1e-6,"{part:?}");
                    assert!((part.angular[2]+rate*0.5).abs()<1e-6,"{part:?}");
                    continue;
                }
                if matches!(class,"PrismaticConstraint"|"CylindricalConstraint") {
                    let rate = [-0.5,0.25][i] * if a=="a" {1.} else {-1.};
                    assert!((part.linear[0]-rate).abs()<1e-7,"{class} {part:?}");
                    assert!((part.position[0]-4.*i as f64-rate/240.).abs()<1e-7,"{part:?}");
                    assert!(part.angular.iter().all(|x|x.abs()<1e-7),"{part:?}");
                    continue;
                }
                let x = if torsion {4.*i as f64} else {8./3.};
                let spin = if torsion {[0.5,-0.25][i]} else {0.};
                assert!((part.position[0]-x).abs()<1e-6,"{part:?}");
                if class=="RotateV" {
                    let rate = [-4.,2.][i] * if a=="a" {1.} else {-1.};
                    assert!((part.angular[2]-rate).abs()<1e-7,"{part:?}");
                    assert_eq!(part.linear,[0.;3]);
                    continue;
                }
                if class=="HingeConstraint" {
                    // I_pivot = I_center + m*r^2. Each center must move
                    // opposite its socket velocity to keep the pin stationary.
                    let rate = [-0.2,0.1][i] * if a=="a" {1.} else {-1.};
                    assert!((part.angular[0]-rate).abs()<1e-6,"{part:?}");
                    assert!((part.linear[2]+rate).abs()<1e-6,"{part:?}");
                    continue;
                }
                assert_eq!(part.linear,[0.;3]);
                assert!((part.angular[2]-spin).abs()<1e-7,"{part:?}");
                assert_eq!(&part.angular[..2],&[0.;2]);
            }
        }
    }

    #[test]
    fn received_terrain_is_a_static_attachment_frame_for_joints_and_movers() {
        let parents = HashMap::from([("Part".into(),"BasePart".into()),
            ("Terrain".into(),"BasePart".into())]);
        let mut store = created(json!([
            {"id":"ws","class_name":"Workspace","properties":{}},
            {"id":"bob","class_name":"Part","parent":"ws","properties":{"Mass":2.}},
            {"id":"ground","class_name":"Terrain","parent":"ws","properties":{}},
            {"id":"a","class_name":"Attachment","parent":"bob","received_creation_complete":true,"properties":{}},
            {"id":"b","class_name":"Attachment","parent":"ground","properties":{
                "CFrame":{"position":[4,0,0],"rotation":[0,-1,0,1,0,0,0,0,1]}}},
            {"id":"rope","class_name":"RopeConstraint","parent":"ws","received_creation_complete":true,
                "properties":{"Enabled":true,"Attachment0":{"$ref":"a"},"Attachment1":{"$ref":"b"},"Length":4.}},
            {"id":"push","class_name":"VectorForce","parent":"ws","received_creation_complete":true,
                "properties":{"Enabled":true,"Attachment0":{"$ref":"a"},"Attachment1":{"$ref":"b"},
                    "RelativeTo":1,"Force":{"$vector3":[8,0,0]}}}
        ]));
        let scene = Scene::build(&store.view(),&parents);
        let loads = scene.loads(&store.view(),"bob",[2.;3]).unwrap();
        assert_eq!(loads.positions[0].target,[4.,0.,0.]);
        let frame = PartFrame { id:1, position:[0.;3], rotation:rove_client_core::physics::IDENTITY_ROTATION,
            linear:[-4.,0.,0.], angular:[0.;3] };
        let out = dynamics::step_traced(&frame,[2.;3],1./240.,0.,&loads,&[],&mut |_,_,_| {}).unwrap();
        assert!(out.linear[0].abs()<1e-5 && (out.linear[1]-4./240.).abs()<1e-6,"{out:?}");
        store.apply_delta(&json!({"version":1,"delta":true,"sequence":8,"actions":[
            {"kind":"set","sequence":8,"id":"ground","fields":{
                "AssemblyLinearVelocity":{"$vector3":[10,0,0]},
                "AssemblyAngularVelocity":{"$vector3":[0,0,3]},
                "AssemblyCenterOfMass":{"$vector3":[1,2,3]}}}
        ]})).unwrap();
        let updated = scene.loads(&store.view(),"bob",[2.;3]).unwrap();
        assert_eq!(updated.positions[0].support,[0.;3]);
        assert!(updated.positions[0].pivot.is_none());
        let next = dynamics::step_traced(&frame,[2.;3],1./240.,0.,&updated,&[],&mut |_,_,_| {}).unwrap();
        assert_eq!(next.linear,out.linear);
        assert_eq!(next.angular,out.angular);
        store.apply_delta(&json!({"version":1,"delta":true,"sequence":10,"actions":[
            {"kind":"set","sequence":9,"id":"rope","fields":{"Enabled":false}},
            {"kind":"create","sequence":10,"node":{"id":"line","class_name":"LineForce",
                "parent":"ws","received_creation_complete":true,"properties":{"Enabled":true,
                "Attachment0":{"$ref":"a"},"Attachment1":{"$ref":"b"},
                "ApplyAtCenterOfMass":true,"Magnitude":8.}}}
        ]})).unwrap();
        let scene = Scene::build(&store.view(),&parents);
        let centered = scene.loads(&store.view(),"bob",[2.;3]).unwrap();
        assert_eq!(centered.positions[0].target,[0.;3]);
        assert!(centered.positions[0].pivot.is_none());
    }

    #[test]
    fn received_joint_crosses_folders_but_not_independent_frames() {
        let parents = HashMap::from([("Part".into(),"BasePart".into()),
            ("RodConstraint".into(),"Constraint".into())]);
        for class in ["Folder","Configuration","Model","Camera"] {
            let store = created(json!([
                {"id":"ws","class_name":"Workspace","properties":{}},
                {"id":"bob","class_name":"Part","parent":"ws","properties":{"Mass":2.}},
                {"id":"base","class_name":"Part","parent":"ws","properties":{"Anchored":true,
                    "CFrame":{"position":[4,0,0],"rotation_id":2}}},
                {"id":"a","class_name":"Attachment","parent":"bob","received_creation_complete":true,"properties":{}},
                {"id":"bone","class_name":"Bone","parent":"base","properties":{
                    "CFrame":{"position":[0,1,0],"rotation_id":2},
                    "Transform":{"position":[0,2,0],"rotation_id":2}}},
                {"id":"holder","class_name":class,"parent":"bone","properties":{}},
                {"id":"b","class_name":"Attachment","parent":"holder","properties":{
                    "CFrame":{"position":[0,0,3],"rotation_id":2}}},
                {"id":"joint","class_name":"RodConstraint","parent":"ws","received_creation_complete":true,
                    "properties":{"Enabled":true,"Attachment0":{"$ref":"a"},"Attachment1":{"$ref":"b"},"Length":5.}}
            ]));
            let scene = Scene::build(&store.view(),&parents);
            let loads = scene.loads(&store.view(),"bob",[2.;3]).unwrap();
            if matches!(class,"Folder"|"Configuration") {
                assert_eq!(loads.positions.len(),1,"{class}");
                assert_eq!(loads.positions[0].target,[4.,3.,3.],"{class}");
            } else {
                assert!(loads.positions.is_empty(),"{class}");
            }
        }
    }

    #[test]
    fn inactive_force_rows_wait_for_power_but_keep_passive_stops() {
        for (class,off,on) in [
            ("SpringConstraint",json!({"Stiffness":0,"Damping":0}),json!({"Damping":1})),
            ("SpringConstraint",json!({"Stiffness":20,"MaxForce":0}),json!({"LimitsEnabled":true})),
            ("TorsionSpringConstraint",json!({"MaxTorque":{"$number":"-inf"}}),json!({"LimitEnabled":true})),
            ("TorsionSpringConstraint",json!({"Stiffness":0,"Damping":0}),json!({"LimitsEnabled":true})),
            ("LineForce",json!({"Magnitude":0}),json!({"Magnitude":-10})),
            ("LineForce",json!({"MaxForce":0,"InverseSquareLaw":true}),json!({"InverseSquareLaw":false})),
            ("VectorForce",json!({"Force":{"$vector3":[0,0,0]}}),json!({"Force":{"$vector3":[2,0,0]}})),
            ("Torque",json!({"Torque":{"$vector3":[0,0,0]}}),json!({"Torque":{"$vector3":[2,0,0]}})),
        ] {
            let parents = HashMap::from([("Part".into(),"BasePart".into()),(class.into(),"Constraint".into())]);
            let mut props = json!({"Enabled":true,"Attachment0":{"$ref":"a"},"Attachment1":{"$ref":"b"},
                "RelativeTo":1,"ReactionForceEnabled":true});
            props.as_object_mut().unwrap().extend(off.as_object().unwrap().clone());
            let mut store = created(json!([
                {"id":"ws","class_name":"Workspace","properties":{}},
                {"id":"bob","class_name":"Part","parent":"ws","properties":{"Mass":2.}},
                {"id":"base","class_name":"Part","parent":"ws","properties":{"Anchored":false}},
                {"id":"a","class_name":"Attachment","parent":"bob","received_creation_complete":true,"properties":{}},
                {"id":"b","class_name":"Attachment","parent":"base","properties":{}},
                {"id":"joint","class_name":class,"parent":"ws","received_creation_complete":true,"properties":props}
            ]));
            let scene = Scene::build(&store.view(),&parents);
            let ids = ["bob".to_owned(),"base".to_owned()];
            for (seq,id,fields) in [
                (7,"joint",off),
                (8,"b",json!({"CFrame":{"position":[0,0,0],"rotation_id":2}})),
                (9,"joint",on),
            ] {
                store.apply_delta(&json!({"version":1,"delta":true,"sequence":seq,"actions":[
                    {"kind":"set","sequence":seq,"id":id,"fields":fields}
                ]})).unwrap();
                let view = store.view();
                let rows = scene.reactions(&view,ids.iter(),|_|true,|_|0.);
                let loads = scene.loads(&view,"bob",[2.;3]);
                if seq<9 {
                    assert!(rows.is_empty() && loads.is_ok(),"{class} {seq}: {loads:?}");
                } else if matches!(class,"Torque"|"VectorForce") {
                    assert_eq!(loads.err(),Some("attachment_force_unavailable"));
                } else {
                    assert_eq!(rows.len(),1,"{class}");
                    assert_eq!(loads.err(),Some("distance_requires_coupled_body"));
                }
            }
        }
    }

    #[test]
    fn owned_joint_waits_for_late_pose_but_ignores_inactive_links() {
        for class in ["RodConstraint","RopeConstraint","SpringConstraint","PlaneConstraint",
            "BallSocketConstraint","UniversalConstraint","TorsionSpringConstraint",
            "PrismaticConstraint","CylindricalConstraint","HingeConstraint","LineForce","AnimationConstraint"] {
            let parents = HashMap::from([("Part".into(),"BasePart".into()),(class.into(),"Constraint".into())]);
            let mut store = created(json!([
                {"id":"ws","class_name":"Workspace","properties":{"Gravity":120.}},
                {"id":"bob","class_name":"Part","parent":"ws","properties":{"Mass":2.}},
                {"id":"base","class_name":"Part","parent":"ws","properties":{"Anchored":true,
                    "CFrame":{"position":[0,0,0],"rotation_id":2}}},
                {"id":"a","class_name":"Attachment","parent":"bob","received_creation_complete":true,"properties":{}},
                {"id":"bone","class_name":"Bone","parent":"base","properties":{"CFrame":{
                    "position":[0,0,0],"rotation_id":2},"Transform":{}}},
                {"id":"b","class_name":"Attachment","parent":"bone","received_creation_complete":true,"properties":{}},
                {"id":"joint","class_name":class,"parent":"ws","received_creation_complete":true,
                    "properties":{"Enabled":true,"Attachment0":{"$ref":"a"},"Attachment1":{"$ref":"b"},"Stiffness":10.}}
            ]));
            let scene = Scene::build(&store.view(),&parents);
            assert!(matches!(scene.loads(&store.view(),"bob",[2.;3]),Err("distance_reference_unavailable")),"{class}");
            if class=="LineForce" {
                assert!(scene.loads(&store.view(),"base",[2.;3]).unwrap().positions.is_empty());
            }
            for (seq,id,fields,count) in [
                (8,"joint",json!({"Enabled":false}),0),
                (9,"bone",json!({"Transform":{"position":[0,1,0],"rotation_id":2}}),0),
                (10,"joint",json!({"Enabled":true}),if class=="AnimationConstraint" {2} else {1}),
                (11,"joint",json!({"Attachment1":null}),0),
            ] {
                store.apply_delta(&json!({"version":1,"delta":true,"sequence":seq,"actions":[
                    {"kind":"set","sequence":seq,"id":id,"fields":fields}
                ]})).unwrap();
                let loads = scene.loads(&store.view(),"bob",[2.;3]).unwrap();
                assert_eq!(loads.positions.len(),count,"{class} {seq}");
            }
            if class=="AnimationConstraint" {
                for (seq,fields,count) in [
                    (12,json!({"Attachment1":{"$ref":"b"},"LinearStrength":0.}),1),
                    (13,json!({"MaxTorque":0.}),0),
                    (14,json!({"LinearStrength":1.}),1),
                    (15,json!({"IsKinematic":true}),0),
                    (16,json!({"IsKinematic":false,"MaxTorque":160.}),2),
                ] {
                    store.apply_delta(&json!({"version":1,"delta":true,"sequence":seq,"actions":[
                        {"kind":"set","sequence":seq,"id":"joint","fields":fields}
                    ]})).unwrap();
                    assert_eq!(scene.loads(&store.view(),"bob",[2.;3]).unwrap().positions.len(),count,"{seq}");
                }
            }
        }
    }

    #[test]
    fn owned_intersecting_planes_follow_supports_and_preserve_free_travel() {
        let parents = HashMap::from([("Part".into(),"BasePart".into()),
            ("PlaneConstraint".into(),"Constraint".into())]);
        for reverse in [false,true] {
            let (first,second) = if reverse {("tilt","axis")} else {("axis","tilt")};
            let store = created(json!([
                {"id":"ws","class_name":"Workspace","properties":{}},
                {"id":"bob","class_name":"Part","parent":"ws","properties":{"Mass":2.}},
                {"id":"base","class_name":"Part","parent":"ws","properties":{"Anchored":true,
                    "AssemblyLinearVelocity":{"$vector3":[2,3,0]},"CFrame":{"position":[0,0,0],"rotation_id":2}}},
                {"id":"a","class_name":"Attachment","parent":"bob","received_creation_complete":true,"properties":{}},
                {"id":"axis","class_name":"Attachment","parent":"base","received_creation_complete":true,"properties":{}},
                {"id":"tilt","class_name":"Attachment","parent":"base","properties":{
                    "CFrame":{"position":[0,0,0],"rotation":[0.6,-0.8,0,0.8,0.6,0,0,0,1]}}},
                {"id":"p","class_name":"PlaneConstraint","parent":"ws","received_creation_complete":true,
                    "properties":{"Enabled":true,"Attachment0":{"$ref":first},"Attachment1":{"$ref":"a"}}},
                {"id":"q","class_name":"PlaneConstraint","parent":"ws","received_creation_complete":true,
                    "properties":{"Enabled":true,"Attachment0":{"$ref":second},"Attachment1":{"$ref":"a"}}}
            ]));
            let view = store.view();
            let scene = Scene::build(&view,&parents);
            let loads = scene.loads(&view,"bob",[2.;3]).unwrap();
            let start = PartFrame {id:1,position:[3.,-2.,0.],rotation:rove_client_core::physics::IDENTITY_ROTATION,
                linear:[8.,-4.,5.],angular:[0.;3]};
            for h in [1./240.,1./60.] {
                let out = dynamics::step_traced(&start,[2.;3],h,0.,&loads,&[],&mut |_,_,_| {}).unwrap();
                for (i,v) in [2.,3.,5.].into_iter().enumerate() {
                    assert!((out.position[i]-v*h).abs()<1e-7 && (out.linear[i]-v).abs()<1e-7,"{out:?}");
                }
            }
        }
    }

    #[test]
    fn owned_wedges_plane_stop_uses_mass_center_and_full_inertia() {
        let parents = HashMap::from([("Part".into(),"BasePart".into()),("WedgePart".into(),"BasePart".into()),
            ("PlaneConstraint".into(),"Constraint".into())]);
        for point in [[0.,-1.,1.],[0.;3]] {
            let store = created(json!([
                {"id":"ws","class_name":"Workspace","properties":{}},
                {"id":"bob","class_name":"WedgePart","parent":"ws","properties":{"Mass":2.}},
                {"id":"base","class_name":"Part","parent":"ws","properties":{"Anchored":true,
                    "CFrame":{"position":[0,0,0],"rotation_id":2}}},
                {"id":"a","class_name":"Attachment","parent":"bob","properties":{
                    "CFrame":{"position":point,"rotation_id":2}}},
                {"id":"b","class_name":"Attachment","parent":"base","received_creation_complete":true,"properties":{}},
                {"id":"plane","class_name":"PlaneConstraint","parent":"ws","received_creation_complete":true,
                    "properties":{"Enabled":true,"Attachment0":{"$ref":"b"},"Attachment1":{"$ref":"a"}}}
            ]));
            let view = store.view();
            let loads = Scene::build(&view,&parents).loads(&view,"bob",[6.;3]).unwrap();
            let start = PartFrame {id:1,position:[0.;3],rotation:rove_client_core::physics::IDENTITY_ROTATION,
                linear:[3.,0.,0.],angular:[0.;3]};
            let out = dynamics::step_traced(&start,[6.;3],1./240.,0.,&loads,&[],&mut |_,_,_|{}).unwrap();
            // At the origin the unit normal impulse has compliance 1/2 + 2/8.
            let w = if point==[0.;3] {0.5} else {0.};
            assert!(out.position[0].abs()<1e-8 && (out.linear[0]-2.*w).abs()<1e-8 &&
                (out.angular[1]-w).abs()<1e-8 && (out.angular[2]-w).abs()<1e-8,"{point:?} {out:?}");
        }
    }

    #[test]
    fn owned_wedges_socket_at_mass_center_preserves_free_spin() {
        let parents = HashMap::from([("Part".into(),"BasePart".into()),("WedgePart".into(),"BasePart".into()),
            ("BallSocketConstraint".into(),"Constraint".into())]);
        for (a,b) in [("a","b"),("b","a")] {
            let store = created(json!([
                {"id":"ws","class_name":"Workspace","properties":{}},
                {"id":"bob","class_name":"WedgePart","parent":"ws","properties":{"Mass":2.}},
                {"id":"base","class_name":"Part","parent":"ws","properties":{"Anchored":true,
                    "CFrame":{"position":[0,0,0],"rotation_id":2}}},
                {"id":"a","class_name":"Attachment","parent":"bob","properties":{
                    "CFrame":{"position":[0,-1,1],"rotation_id":2}}},
                {"id":"b","class_name":"Attachment","parent":"base","received_creation_complete":true,"properties":{}},
                {"id":"joint","class_name":"BallSocketConstraint","parent":"ws","received_creation_complete":true,
                    "properties":{"Enabled":true,"Attachment0":{"$ref":a},"Attachment1":{"$ref":b}}}
            ]));
            let view = store.view();
            let loads = Scene::build(&view,&parents).loads(&view,"bob",[6.;3]).unwrap();
            assert_eq!(loads.positions.len(),1);
            let start = PartFrame {id:1,position:[0.,1.,-1.],rotation:rove_client_core::physics::IDENTITY_ROTATION,
                linear:[0.;3],angular:[4.,0.,0.]};
            let out = dynamics::step_traced(&start,[6.;3],0.125,120.,&loads,&[],&mut |_,_,_|{}).unwrap();
            for i in 0..3 {
                let center = out.position[i]-out.rotation[3*i+1]+out.rotation[3*i+2];
                assert!(center.abs()<1e-7 && out.linear[i].abs()<1e-7 &&
                    (out.angular[i]-start.angular[i]).abs()<1e-7,"{a} {out:?}");
            }
            assert!((out.rotation[4]-0.5f64.cos()).abs()<1e-7,"{out:?}");
        }
    }

    #[test]
    fn owned_plane_slides_and_tracks_rotating_anchor() {
        let parents = HashMap::from([("Part".into(),"BasePart".into()),
            ("PlaneConstraint".into(),"Constraint".into())]);
        for reverse in [false,true] {
            let (a,b) = if reverse {("b","a")} else {("a","b")};
            let mut store = created(json!([
                {"id":"ws","class_name":"Workspace","properties":{}},
                {"id":"bob","class_name":"Part","parent":"ws","properties":{"Mass":2.}},
                {"id":"base","class_name":"Part","parent":"ws","properties":{"Anchored":true,
                    "CFrame":{"position":[0,0,0],"rotation_id":2}}},
                {"id":"a","class_name":"Attachment","parent":"bob","received_creation_complete":true,"properties":{}},
                {"id":"b","class_name":"Attachment","parent":"base","properties":{
                    "CFrame":{"position":[0,0,0],"rotation":[0,-1,0,1,0,0,0,0,1]}}},
                {"id":"plane","class_name":"PlaneConstraint","parent":"ws","received_creation_complete":true,
                    "properties":{"Enabled":true,"Attachment0":{"$ref":a},"Attachment1":{"$ref":b}}}
            ]));
            let scene = Scene::build(&store.view(),&parents);
            let run = |view:&WorldView,position,linear| {
                let loads = scene.loads(view,"bob",[2.;3]).unwrap();
                let start = PartFrame { id:1,position,rotation:rove_client_core::physics::IDENTITY_ROTATION,
                    linear,angular:[0.;3] };
                dynamics::step_traced(&start,[2.;3],1./240.,0.,&loads,&[],&mut |_,_,_| {}).unwrap()
            };
            let axis = usize::from(reverse);
            let mut pos = [0.;3];
            pos[axis] = 3.;
            let out = run(&store.view(),pos,[2.,3.,0.]);
            assert!(out.position[axis].abs()<1e-8,"{out:?}");
            assert!((out.linear[1-axis]-[2.,3.][1-axis]).abs()<1e-8);
            if reverse {
                assert!(out.linear[1].abs()<1e-8);
                store.apply_delta(&json!({"version":1,"delta":true,"sequence":7,"actions":[
                    {"kind":"set","sequence":7,"id":"base","fields":{"AssemblyAngularVelocity":{"$vector3":[0,0,2]}}}
                ]})).unwrap();
                let turned = run(&store.view(),[3.,0.,0.],[0.;3]);
                assert!((turned.linear[1]-6.).abs()<0.001,"{turned:?}");
            } else {
                assert!(out.angular[2]<0. && out.linear[0].abs()<0.001,"{out:?}");
            }
        }
    }

    #[test]
    fn centered_line_force_resolves_rotated_support_mass_when_center_is_omitted() {
        let parents = HashMap::from([("Part".into(),"BasePart".into()),
            ("WedgePart".into(),"BasePart".into()),("MeshPart".into(),"BasePart".into())]);
        for (class,expected) in [("WedgePart",[5.,0.,1.]),("Part",[5.,0.,1.]),("MeshPart",[4.,1.,0.])] {
            let mut store = created(json!([
                {"id":"ws","class_name":"Workspace","properties":{}},
                {"id":"box","class_name":"Part","parent":"ws","properties":{"Mass":2.}},
                {"id":"a","class_name":"Attachment","parent":"box","received_creation_complete":true,"properties":{}},
                {"id":"base","class_name":class,"parent":"ws","properties":{"Anchored":true,
                    "Shape":3,"Size":{"$vector3":[6,6,6]},"InitialSize":{"$vector3":[3,3,3]},
                    "UnscaledVolume":27.,"UnscaledCofm":{"$vector3":[0.5,0,0]},
                    "CFrame":{"position":[4,0,0],"rotation":[0,-1,0,1,0,0,0,0,1]},
                    "AssemblyLinearVelocity":{"$vector3":[2,0,0]},"AssemblyAngularVelocity":{"$vector3":[0,0,3]}}},
                {"id":"b","class_name":"Attachment","parent":"base","received_creation_complete":true,"properties":{}},
                {"id":"line","class_name":"LineForce","parent":"ws","received_creation_complete":true,
                    "properties":{"Enabled":true,"Attachment0":{"$ref":"a"},"Attachment1":{"$ref":"b"},
                        "ApplyAtCenterOfMass":true,"Magnitude":8.}}
            ]));
            let scene = Scene::build(&store.view(),&parents);
            let check = |store:&WorldStore, point| {
                let loads = scene.loads(&store.view(),"box",[2.;3]).unwrap();
                let d = &loads.positions[0];
                assert_eq!(d.target,point,"{class}");
                assert_eq!(d.support,[2.,0.,0.],"{class}");
            };
            check(&store,expected);
            store.apply_delta(&json!({"version":1,"delta":true,"sequence":7,"actions":[
                {"kind":"set","sequence":7,"id":"base","fields":{"AssemblyCenterOfMass":{"$vector3":[9,8,7]}}}
            ]})).unwrap();
            check(&store,[9.,8.,7.]);
            for (seq,fields,point) in [
                (8,json!({"Position":[6,0,0]}),[11.,8.,7.]),
                (9,json!({"Orientation":[0,0,0]}),[14.,-5.,7.]),
                (10,json!({"AssemblyCenterOfMass":[2,3,4]}),[2.,3.,4.]),
            ] {
                store.apply_delta(&json!({"version":1,"delta":true,"sequence":seq,"actions":[
                    {"kind":"set","sequence":seq,"id":"base","fields":fields}
                ]})).unwrap();
                check(&store,point);
            }
        }
    }

    #[test]
    fn centered_line_force_uses_translating_center_for_legacy_and_assembly_velocity() {
        let parents = HashMap::from([("Part".into(),"BasePart".into()),
            ("LineForce".into(),"Constraint".into())]);
        let mut store = created(json!([
            {"id":"ws","class_name":"Workspace","properties":{}},
            {"id":"box","class_name":"Part","parent":"ws","properties":{"Mass":2.}},
            {"id":"a","class_name":"Attachment","parent":"box","received_creation_complete":true,"properties":{}},
            {"id":"base","class_name":"Part","parent":"ws","properties":{"Anchored":true,
                "AssemblyCenterOfMass":{"$vector3":[4,0,0]},"CFrame":{"position":[4,2,0],"rotation_id":2},
                "AssemblyLinearVelocity":{"$vector3":[1,0,0]},"AssemblyAngularVelocity":{"$vector3":[0,0,3]}}},
            {"id":"b","class_name":"Attachment","parent":"base","properties":{
                "CFrame":{"position":[0,2,0],"rotation_id":2}}},
            {"id":"line","class_name":"LineForce","parent":"ws","received_creation_complete":true,
                "properties":{"Enabled":true,"Attachment0":{"$ref":"a"},"Attachment1":{"$ref":"b"},
                    "ApplyAtCenterOfMass":true,"Magnitude":8.}}
        ]));
        let scene = Scene::build(&store.view(),&parents);
        for legacy in [false,true] {
            if legacy {
                // At the part origin, spin contributes -6 along X.
                store.apply_delta(&json!({"version":1,"delta":true,"sequence":7,"actions":[
                    {"kind":"set","sequence":7,"id":"base","fields":{"Velocity":{"$vector3":[-5,0,0]}}}
                ]})).unwrap();
            }
            let loads = scene.loads(&store.view(),"box",[2.;3]).unwrap();
            let frame = PartFrame { id:1, position:[0.;3], rotation:rove_client_core::physics::IDENTITY_ROTATION,
                linear:[0.;3], angular:[0.;3] };
            let out = dynamics::step_traced(&frame,[2.;3],0.25,0.,&loads,&[],&mut |_,_,_| {}).unwrap();
            assert!((out.linear[0]-1.).abs()<1e-8 && out.linear[1].abs()<1e-8,"legacy={legacy} {out:?}");
            assert_eq!(loads.positions[0].support,[1.,0.,0.]);
            assert!(loads.positions[0].pivot.is_none());
        }
    }

    #[test]
    fn owned_line_force_respects_reaction_caps_and_application_points() {
        let parents = HashMap::from([("Part".into(),"BasePart".into()),
            ("LineForce".into(),"Constraint".into())]);
        for (fixed,react,centered,inverse,magnitude,cap,force) in [
            (false,false,false,false,48.,1.,48.),
            (false,true,false,true,-960.,24.,-24.),
            (false,true,false,true,-960.,f64::NEG_INFINITY,0.),
            (false,true,true,true,768.,90.,48.),
            (true,false,false,true,768.,90.,48.),
            (true,true,true,false,-48.,1.,-48.),
        ] {
            let store = created(json!([
                {"id":"ws","class_name":"Workspace","properties":{"Gravity":0.}},
                {"id":"1:1","class_name":"Part","parent":"ws","received_creation_complete":true,
                    "properties":{"Mass":2.,"Size":{"$vector3":[2,2,2]},"NetworkOwnerV3":9,"CanCollide":false}},
                {"id":"1:2","class_name":"Part","parent":"ws","received_creation_complete":true,
                    "properties":{"Mass":4.,"Size":{"$vector3":[2,2,2]},"NetworkOwnerV3":9,"CanCollide":false,
                        "Anchored":fixed,"CFrame":{"position":[4,0,0],"rotation_id":2}}},
                {"id":"a","class_name":"Attachment","parent":"1:1","properties":{
                    "CFrame":{"position":[0,1,0],"rotation_id":2}}},
                {"id":"b","class_name":"Attachment","parent":"1:2","properties":{
                    "CFrame":{"position":[0,1,0],"rotation_id":2}}},
                {"id":"line","class_name":"LineForce","parent":"ws","received_creation_complete":true,
                    "properties":{"Enabled":true,"Attachment0":{"$ref":"a"},"Attachment1":{"$ref":"b"},
                        "Magnitude":magnitude,"InverseSquareLaw":inverse,
                        "MaxForce":if cap.is_infinite() {json!({"$number":"-inf"})} else {json!(cap)},
                        "ReactionForceEnabled":react,"ApplyAtCenterOfMass":centered}}
            ]));
            let view = store.view();
            let mut owner = OwnedPartPoses::default();
            for (id,x) in [("1:1",0.),("1:2",4.)] {
                if fixed && x>0. { continue; }
                owner.observe(&[json!({"kind":"OwnedPartCFrame","instance_id":id,"received_sequence":6,
                    "created_sequence":view.read_only_node(id).unwrap().created_sequence(),"received_owner":9,
                    "cframe":{"$cframe":{"position":[x,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}}})]);
            }
            owner.advance(&view,&parents,9,true,0.);
            let step = owner.advance(&view,&parents,9,true,1./240.);
            assert_eq!(step.parts.len(),if fixed {1} else {2},"{}",owner.report());
            for (i,part) in step.parts.iter().enumerate() {
                let v = if i==0 {force/480.} else if react {-force/960.} else {0.};
                assert!((part.linear[0]-v).abs()<1e-8,"{part:?}");
                assert!((part.angular[2]+if centered {0.} else {1.5*v}).abs()<1e-8,"{part:?}");
            }
        }
    }

    #[test]
    fn owned_rod_holds_length_during_swing_stretch_and_compression() {
        let parents = HashMap::from([("Part".into(),"BasePart".into()),
            ("RodConstraint".into(),"Constraint".into())]);
        for reverse in [false,true] {
            let (a,b) = if reverse {("b","a")} else {("a","b")};
            let mut store = created(json!([
                {"id":"ws","class_name":"Workspace","properties":{}},
                {"id":"bob","class_name":"Part","parent":"ws","properties":{"Mass":2.}},
                {"id":"base","class_name":"Part","parent":"ws","properties":{"Anchored":true,
                    "CFrame":{"position":[0,0,0],"rotation_id":2}}},
                {"id":"a","class_name":"Attachment","parent":"bob","received_creation_complete":true,"properties":{}},
                {"id":"b","class_name":"Attachment","parent":"base","received_creation_complete":true,"properties":{}},
                {"id":"rod","class_name":"RodConstraint","parent":"ws","received_creation_complete":true,
                    "properties":{"Enabled":true,"Attachment0":{"$ref":a},"Attachment1":{"$ref":b},"Length":4.}}
            ]));
            let view = store.view();
            let loads = Scene::build(&view,&parents).loads(&view,"bob",[2.;3]).unwrap();
            for (x,vy) in [(3.,0.),(5.,0.),(4.,16.)] {
                let start = PartFrame { id:1, position:[x,0.,0.], rotation:rove_client_core::physics::IDENTITY_ROTATION,
                    linear:[0.,vy,0.], angular:[0.;3] };
                let out = dynamics::step_traced(&start,[2.;3],0.25,0.,&loads,&[],&mut |_,_,_| {}).unwrap();
                let [px,py,_] = out.position;
                assert!((px.hypot(py)-4.).abs()<1e-7,"{out:?}");
                assert!((px*out.linear[1]-py*out.linear[0]-x*vy).abs()<1e-6,"{out:?}");
                if vy>0. { assert!(py>3.3 && px>2.1,"{out:?}"); }
            }
            // Anchor allows 30 degrees around +X. The bob must face the
            // anchor within 15 degrees, regardless of endpoint ordering.
            let (lo,hi) = if reverse {(30.,15.)} else {(15.,30.)};
            store.apply_delta(&json!({"version":1,"delta":true,"sequence":7,"actions":[
                {"kind":"set","id":"rod","sequence":7,"fields":{
                    "LimitsEnabled":true,"LimitAngle0":lo,"LimitAngle1":hi}}
            ]})).unwrap();
            let view = store.view();
            let loads = Scene::build(&view,&parents).loads(&view,"bob",[2.;3]).unwrap();
            let start = PartFrame { id:1,position:[0.,4.,0.],rotation:rove_client_core::physics::IDENTITY_ROTATION,
                linear:[0.;3],angular:[0.;3] };
            let out = dynamics::step_traced(&start,[2.;3],1./240.,0.,&loads,&[],&mut |_,_,_| {}).unwrap();
            let [x,y,_] = out.position;
            assert!((x-3_f64.sqrt()*2.).abs()<1e-7 && (y-2.).abs()<1e-7,"{out:?}");
            let dot = -(x*out.rotation[0]+y*out.rotation[3])/4.;
            assert!((dot-15_f64.to_radians().cos()).abs()<1e-7,"{out:?}");
            for sign in [-1.,1.] {
                let mut edge = out.clone();
                edge.linear = [-y*sign,x*sign,0.];
                edge.angular = [0.,0.,sign];
                let next = dynamics::step_traced(&edge,[2.;3],1./240.,0.,&loads,&[],&mut |_,_,_| {}).unwrap();
                let [px,py,_] = next.position;
                assert!((px.hypot(py)-4.).abs()<1e-7);
                let tangent = px*next.linear[1]-py*next.linear[0];
                if sign>0. { assert!(tangent.abs()<1e-7,"{next:?}"); }
                else { assert!(tangent < -15.9,"{next:?}"); }
            }
        }
    }

    #[test]
    fn owned_rope_slack_bounce_and_motor_caps() {
        let parents = HashMap::from([("Part".into(),"BasePart".into()),
            ("RopeConstraint".into(),"Constraint".into())]);
        for reverse in [false,true] {
            let (a,b) = if reverse {("b","a")} else {("a","b")};
            let mut store = created(json!([
                {"id":"ws","class_name":"Workspace","properties":{}},
                {"id":"bob","class_name":"Part","parent":"ws","properties":{"Mass":2.}},
                {"id":"base","class_name":"Part","parent":"ws","properties":{"Anchored":true,
                    "CFrame":{"position":[4,0,0],"rotation_id":2}}},
                {"id":"a","class_name":"Attachment","parent":"bob","received_creation_complete":true,"properties":{}},
                {"id":"b","class_name":"Attachment","parent":"base","received_creation_complete":true,"properties":{}},
                {"id":"rope","class_name":"RopeConstraint","parent":"ws","received_creation_complete":true,
                    "properties":{"Enabled":true,"Attachment0":{"$ref":a},"Attachment1":{"$ref":b},
                        "Length":5.,"Restitution":0.5}}
            ]));
            let scene = Scene::build(&store.view(),&parents);
            for (seq,fields,speed,expected) in [
                (7,json!({"Length":5.}),-4.,-4.),
                (8,json!({"Length":4.}),-4.,2.),
                (9,json!({"Length":4.}),3.,3.),
                (10,json!({"Length":6.,"WinchEnabled":true,"WinchTarget":1.,
                    "WinchSpeed":3.,"WinchForce":48.,"WinchResponsiveness":45.}),0.,0.1),
                (11,json!({"WinchForce":10000.}),0.,3.),
                (12,json!({"WinchTarget":5.}),0.,-3.),
                (13,json!({"WinchEnabled":false}),0.,0.),
                (14,json!({"WinchEnabled":true,"Length":4.,"WinchForce":{"$number":"-inf"}}),-4.,2.),
                (15,json!({"Length":6.,"WinchForce":{"$number":"inf"}}),0.,-3.),
            ] {
                store.apply_delta(&json!({"version":1,"delta":true,"sequence":seq,"actions":[
                    {"kind":"set","sequence":seq,"id":"rope","fields":fields}
                ]})).unwrap();
                let loads = scene.loads(&store.view(),"bob",[2.;3]).unwrap();
                let start = PartFrame { id:1, position:[0.;3], rotation:rove_client_core::physics::IDENTITY_ROTATION,
                    linear:[speed,0.,0.], angular:[0.;3] };
                let out = dynamics::step_traced(&start,[2.;3],1./240.,0.,&loads,&[],&mut |_,_,_| {}).unwrap();
                assert!((out.linear[0]-expected).abs()<1e-8,"{reverse} {seq} {out:?}");
            }
        }
    }

    #[test]
    fn owned_spring_rope_and_rod_constraints_react_and_limit_in_both_orders() {
        let parents = HashMap::from([("Part".into(),"BasePart".into()),
            ("RodConstraint".into(),"Constraint".into()),
            ("SpringConstraint".into(),"Constraint".into()),("RopeConstraint".into(),"Constraint".into())]);
        for reverse in [false,true] {
            let springs = [(false,2.,false,48.,0.),(true,6.,false,48.,0.),
                (false,2.,false,1e6,0.),(false,4.,true,0.,0.),(true,4.,true,0.,0.),
                (false,2.,false,1e6,1.),(true,2.,false,1e6,1.)];
            let ropes = [(false,2.,false,48.,1.),(false,2.,false,1e6,0.),(false,4.,true,0.,0.)];
            let rods = [(false,3.,false,0.,0.),(false,5.,false,0.,0.),(false,3.,false,0.,1.),
                (false,4.,true,0.,0.)];
            for (class,(fixed,free,limit,cap,arm)) in springs.into_iter().map(|s|("SpringConstraint",s))
                .chain(ropes.into_iter().map(|r|("RopeConstraint",r)))
                .chain(rods.into_iter().map(|r|("RodConstraint",r))) {
                let (a,b) = if reverse {("b","a")} else {("a","b")};
                let store = created(json!([
                    {"id":"ws","class_name":"Workspace","properties":{"Gravity":0.}},
                    {"id":"1:1","class_name":"Part","parent":"ws","received_creation_complete":true,
                        "properties":{"Mass":2.,"Size":{"$vector3":[2,2,2]},"NetworkOwnerV3":9,"CanCollide":false}},
                    {"id":"1:2","class_name":"Part","parent":"ws","received_creation_complete":true,
                        "properties":{"Mass":4.,"Size":{"$vector3":[2,2,2]},"NetworkOwnerV3":9,"CanCollide":false,
                            "Anchored":fixed,"CFrame":{"position":[4,0,0],"rotation_id":2}}},
                    {"id":"a","class_name":"Attachment","parent":"1:1","properties":{
                        "CFrame":{"position":[0,arm,0],"rotation_id":2}}},
                    {"id":"b","class_name":"Attachment","parent":"1:2","properties":{
                        "CFrame":{"position":[0,arm,0],"rotation_id":2}}},
                    {"id":"drive","class_name":class,"parent":"ws","received_creation_complete":true,
                        "properties":{"Enabled":true,"Attachment0":{"$ref":a},"Attachment1":{"$ref":b},
                            "Length":if class=="RodConstraint" {free} else if limit {3.} else {6.},
                            "WinchEnabled":true,"WinchForce":if limit && reverse {json!({"$number":"-inf"})} else {json!(cap)},"WinchTarget":free,
                            "WinchSpeed":3.,"WinchResponsiveness":45.,"Restitution":0.,
                            "Stiffness":120.,"Damping":12.,"FreeLength":free,
                            "MaxForce":if limit && reverse {json!({"$number":"-inf"})} else {json!(cap)},
                            "LimitsEnabled":limit,"MinLength":1.,"MaxLength":3.,
                            "LimitAngle0":30.,"LimitAngle1":60.}}
                ]));
                let view = store.view();
                let mut owner = OwnedPartPoses::default();
                for (id,x) in [("1:1",0.),("1:2",4.)] {
                    if fixed && x>0. { continue; }
                    owner.observe(&[json!({"kind":"OwnedPartCFrame","instance_id":id,"received_sequence":6,
                        "created_sequence":view.read_only_node(id).unwrap().created_sequence(),"received_owner":9,
                        "cframe":{"$cframe":{"position":[x,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}}})]);
                }
                owner.advance(&view,&parents,9,true,0.);
                let h = 1./240.;
                let step = owner.advance(&view,&parents,9,true,h);
                assert_eq!(step.parts.len(),if fixed {1} else {2},"{}",owner.report());
                let v = step.parts[0].linear[0];
                if class=="RodConstraint" && limit {
                    let expected = if reverse {30_f64} else {60_f64};
                    assert!((step.parts[1].rotation[0]+expected.to_radians().cos()).abs()<1e-7);
                    assert_eq!(step.parts[0].rotation,rove_client_core::physics::IDENTITY_ROTATION);
                }
                let inv = (if fixed {0.5} else {0.75})*(1.+1.5*arm*arm);
                let impulse = if class=="RodConstraint" {(4.-free)/(h*inv)}
                else if limit {1./(h*inv)} else if class=="RopeConstraint" {(3_f64/inv).min(cap*h)} else {
                    (120.*(4.-free)/(1.+h*(12.+120.*h)*inv)).clamp(-cap,cap)*h
                };
                assert!((v-impulse/2.).abs()<1e-7,"{reverse} {fixed} {v} {impulse}");
                assert!((step.parts[0].angular[2]+arm*impulse*0.75).abs()<1e-7);
                if !fixed {
                    assert!((v+2.*step.parts[1].linear[0]).abs()<1e-7);
                    assert!((step.parts[1].angular[2]-arm*impulse*0.375).abs()<1e-7);
                }
            }
        }
    }

    #[test]
    fn owned_socket_chain_settles_shared_pivots_and_preserves_momentum() {
        for (class,length) in [("BallSocketConstraint",0.),("RodConstraint",3.),("RopeConstraint",3.),
            ("SpringConstraint",3.),("RopeConstraint",10.),("SpringConstraint",10.),
            ("RodConstraint",0.),("RopeConstraint",0.),("SpringConstraint",0.)] {
            check_socket_chain(class,length);
        }
    }

    fn check_socket_chain(class:&str,length:f64) {
        let mut parents = HashMap::from([("Part".into(),"BasePart".into()),
            ("BallSocketConstraint".into(),"Constraint".into())]);
        parents.insert(class.into(),"Constraint".into());
        let gravity = if length==0. {120.} else {0.};
        for fixed in [false,true] {
            for reverse in [false,true] {
                let mut nodes = vec![json!({"id":"ws","class_name":"Workspace","properties":{"Gravity":gravity}})];
                for i in 0..3 {
                    let id = format!("1:{}",i+1);
                    nodes.push(json!({"id":id,"class_name":"Part","parent":"ws","received_creation_complete":true,
                        "properties":{"Mass":2.,"Size":{"$vector3":[2,2,2]},"NetworkOwnerV3":9,"CanCollide":false,
                            "Anchored":fixed && i==0,"CFrame":{"position":[3*i,0,0],"rotation_id":2}}}));
                    nodes.push(json!({"id":format!("a{i}"),"class_name":"Attachment","parent":id,
                        "received_creation_complete":true,"properties":{}}));
                }
                for i in 0..2 {
                    let (a,b) = if reverse {(i+1,i)} else {(i,i+1)};
                    let kind = if i==0 {"BallSocketConstraint"} else {class};
                    nodes.push(json!({"id":format!("joint{i}"),"class_name":kind,"parent":"ws",
                        "received_creation_complete":true,"properties":{"Enabled":true,
                            "Length":length,"LimitsEnabled":kind=="SpringConstraint","MinLength":0.,
                            "MaxLength":length,"Stiffness":0.,"Damping":0.,
                            "Attachment0":{"$ref":format!("a{a}")},"Attachment1":{"$ref":format!("a{b}")}}}));
                }
                let store = created(Value::Array(nodes));
                let view = store.view();
                let mut owner = OwnedPartPoses::default();
                for i in usize::from(fixed)..3 {
                    let id = format!("1:{}",i+1);
                    owner.observe(&[json!({"kind":"OwnedPartCFrame","instance_id":id,"received_sequence":9,
                        "created_sequence":view.read_only_node(&id).unwrap().created_sequence(),"received_owner":9,
                        "cframe":{"$cframe":{"position":[3*i,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}}})]);
                }
                owner.advance(&view,&parents,9,true,0.);
                let step = owner.advance(&view,&parents,9,true,1./240.);
                assert_eq!(step.parts.len(),3-usize::from(fixed),"{}",owner.report());
                for (i,p) in step.parts.iter().enumerate() {
                    let last = i+1==step.parts.len();
                    let x = if length>6. {
                        if last {6.} else if fixed {0.} else {1.5}
                    } else {
                        let pivot = if fixed {0.} else {3.-length/3.};
                        pivot+if last {length} else {0.}
                    };
                    let vy = if fixed {0.} else {-gravity/240.};
                    assert!((p.position[0]-x).abs()<1e-6 && (p.linear[1]-vy).abs()<1e-6 && p.linear[0].abs()<1e-6,
                        "{class} fixed={fixed} reverse={reverse} {p:?}");
                }
            }
        }
    }

    #[test]
    fn stacked_line_forces_deliver_full_impulse_with_fixed_and_moving_supports() {
        let parents = HashMap::from([("Part".into(),"BasePart".into()),
            ("LineForce".into(),"Constraint".into())]);
        for fixed in [false,true] {
            let mut nodes = json!([
                {"id":"ws","class_name":"Workspace","properties":{"Gravity":0.}},
                {"id":"1:1","class_name":"Part","parent":"ws","received_creation_complete":true,
                    "properties":{"Mass":2.,"Size":{"$vector3":[2,2,2]},"NetworkOwnerV3":9,"CanCollide":false}},
                {"id":"1:2","class_name":"Part","parent":"ws","received_creation_complete":true,
                    "properties":{"Mass":4.,"Size":{"$vector3":[2,2,2]},"NetworkOwnerV3":9,"CanCollide":false,
                        "Anchored":fixed,"CFrame":{"position":[10,0,0],"rotation_id":2}}},
                {"id":"a","class_name":"Attachment","parent":"1:1","received_creation_complete":true,"properties":{}},
                {"id":"b","class_name":"Attachment","parent":"1:2","received_creation_complete":true,"properties":{}}
            ]);
            for i in 0..32 {
                nodes.as_array_mut().unwrap().push(json!({"id":format!("line{i}"),"class_name":"LineForce",
                    "parent":"ws","received_creation_complete":true,"properties":{"Attachment0":{"$ref":"a"},
                        "Attachment1":{"$ref":"b"},"ReactionForceEnabled":true,"Magnitude":15.}}));
            }
            let store = created(nodes);
            let view = store.view();
            let mut owner = OwnedPartPoses::default();
            for (id,x) in [("1:1",0.),("1:2",10.)] {
                if fixed && x>0. { continue; }
                owner.observe(&[json!({"kind":"OwnedPartCFrame","instance_id":id,"received_sequence":37,
                    "created_sequence":view.read_only_node(id).unwrap().created_sequence(),"received_owner":9,
                    "cframe":{"$cframe":{"position":[x,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}}})]);
            }
            owner.advance(&view,&parents,9,true,0.);
            let step = owner.advance(&view,&parents,9,true,1./240.);
            assert_eq!(step.parts.len(),if fixed {1} else {2},"{}",owner.report());
            assert!((step.parts[0].linear[0]-1.).abs()<1e-9,"fixed={fixed}: {:?}",step.parts);
            if !fixed { assert!((step.parts[1].linear[0]+0.5).abs()<1e-9); }
        }
    }

    #[test]
    fn one_way_followers_sample_thrust_without_changing_reference_flight() {
        for class in ["LineForce","LinearVelocity","AngularVelocity","RocketPropulsion"] {
            let rocket = class == "RocketPropulsion";
            let parents = HashMap::from([("Part".into(),"BasePart".into()),
                ("BodyThrust".into(),"BodyMover".into()),(class.into(),if rocket {"BodyMover"} else {"Constraint"}.into())]);
            let run = |enabled| {
                let store = created(json!([
                    {"id":"ws","class_name":"Workspace","properties":{"Gravity":0.}},
                    {"id":"1:1","class_name":"Part","parent":"ws","received_creation_complete":true,
                        "properties":{"Mass":2.,"Size":{"$vector3":[2,2,2]},"NetworkOwnerV3":9,"CanCollide":false}},
                    {"id":"1:2","class_name":"Part","parent":"ws","received_creation_complete":true,
                        "properties":{"Mass":4.,"Size":{"$vector3":[2,2,2]},"NetworkOwnerV3":9,"CanCollide":false}},
                    {"id":"a","class_name":"Attachment","parent":"1:1","received_creation_complete":true,"properties":{}},
                    {"id":"b","class_name":"Attachment","parent":"1:2","received_creation_complete":true,"properties":{}},
                    {"id":"push","class_name":"BodyThrust","parent":"1:2",
                        "properties":{"Force":{"$vector3":[960,0,0]},"Location":{"$vector3":[0,1,0]}}},
                    {"id":"follow","class_name":class,"parent":if rocket {"1:1"} else {"ws"},"received_creation_complete":true,
                        "properties":{"Attachment0":{"$ref":"a"},"Attachment1":{"$ref":"b"},"Enabled":enabled,
                            "Active":enabled,"Target":{"$ref":"1:2"},"TargetOffset":{"$vector3":[0,10,0]},
                            "CartoonFactor":0,"MaxSpeed":10,"MaxThrust":12000,"ThrustD":0,
                            "RelativeTo":1,"ReactionForceEnabled":false,"ReactionTorqueEnabled":false,
                            "ForceLimitsEnabled":false,"VectorVelocity":{"$vector3":[0,0,0]},"Magnitude":480.,
                            "AngularVelocity":{"$vector3":[0,0,0]},"MaxTorque":if rocket {json!({"$vector3":[0,0,0]})} else {json!(10000.)}}}
                ]));
                let view = store.view();
                let mut owner = OwnedPartPoses::default();
                for (id,x) in [("1:1",0.),("1:2",10.)] {
                    owner.observe(&[json!({"kind":"OwnedPartCFrame","instance_id":id,"received_sequence":7,
                        "created_sequence":view.read_only_node(id).unwrap().created_sequence(),"received_owner":9,
                        "cframe":{"$cframe":{"position":[x,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}}})]);
                }
                owner.advance(&view,&parents,9,true,0.);
                [1.,5.,17.].map(|tick| {
                    let step = owner.advance(&view,&parents,9,true,tick/240.);
                    assert_eq!(step.parts.len(),2,"{:?}",owner.simulation.skipped);
                    step.parts
                })
            };
            let free = run(false);
            let followed = run(true);
            for (step,(baseline,pair)) in free.iter().zip(&followed).enumerate() {
                let (b,expected) = (&pair[1],&baseline[1]);
                for (x,y) in b.position.iter().chain(&b.rotation).chain(&b.linear).chain(&b.angular)
                    .zip(expected.position.iter().chain(&expected.rotation).chain(&expected.linear).chain(&expected.angular)) {
                    assert!((x-y).abs()<1e-9,"{class} step={step}: {b:?} vs {expected:?}");
                }
            }
            let a = &followed[0][0];
            if rocket {
                assert!((a.linear[0]-10./2_f64.sqrt()).abs()<1e-8,"{a:?}");
                let last = &followed[2][0];
                assert!(last.linear[0]>last.linear[1]+0.2,"{last:?}");
            } else if class=="AngularVelocity" {
                assert!((a.angular[2]+1.5).abs()<1e-8,"{a:?}");
            } else {
                assert!((a.linear[0]-1.).abs()<1e-8,"{class} {a:?}");
            }
        }
    }

    #[test]
    fn owned_pair_substeps_keep_moving_reference_time() {
        let parents = HashMap::from([("Part".into(),"BasePart".into()),
            ("LineForce".into(),"Constraint".into()),("AlignPosition".into(),"Constraint".into()),
            ("AlignOrientation".into(),"Constraint".into())]);
        for coupled in [false,true] {
            let store = created(json!([
                {"id":"ws","class_name":"Workspace","properties":{"Gravity":0.}},
                {"id":"1:1","class_name":"Part","parent":"ws","received_creation_complete":true,
                    "properties":{"Mass":2.,"Size":{"$vector3":[2,2,2]},"NetworkOwnerV3":9,"CanCollide":false}},
                {"id":"1:2","class_name":"Part","parent":"ws","received_creation_complete":true,
                    "properties":{"Mass":4.,"Size":{"$vector3":[2,2,2]},"NetworkOwnerV3":9,"CanCollide":false}},
                {"id":"base","class_name":"Part","parent":"ws","properties":{"Anchored":true,
                    "AssemblyLinearVelocity":{"$vector3":[12,0,0]},"AssemblyAngularVelocity":{"$vector3":[0,0,3]},
                    "CFrame":{"position":[0,0,0],"rotation_id":2}}},
                {"id":"a","class_name":"Attachment","parent":"1:1","received_creation_complete":true,"properties":{}},
                {"id":"b","class_name":"Attachment","parent":"1:2","received_creation_complete":true,"properties":{}},
                {"id":"c","class_name":"Attachment","parent":"base","received_creation_complete":true,"properties":{}},
                {"id":"line","class_name":"LineForce","parent":"ws","received_creation_complete":true,
                    "properties":{"Attachment0":{"$ref":"a"},"Attachment1":{"$ref":"b"},"Enabled":coupled,
                        "Magnitude":240.,"ReactionForceEnabled":true}},
                {"id":"pull","class_name":"AlignPosition","parent":"ws","received_creation_complete":true,
                    "properties":{"Attachment0":{"$ref":"a"},"Attachment1":{"$ref":"c"},"RigidityEnabled":true}},
                {"id":"turn","class_name":"AlignOrientation","parent":"ws","received_creation_complete":true,
                    "properties":{"Attachment0":{"$ref":"a"},"Attachment1":{"$ref":"c"},"RigidityEnabled":true}}
            ]));
            let view = store.view();
            let mut owner = OwnedPartPoses::default();
            for (id,x) in [("1:1",0.),("1:2",9.)] {
                owner.observe(&[json!({"kind":"OwnedPartCFrame","instance_id":id,"received_sequence":10,
                    "created_sequence":view.read_only_node(id).unwrap().created_sequence(),"received_owner":9,
                    "cframe":{"$cframe":{"position":[x,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}}})]);
            }
            owner.advance(&view,&parents,9,true,0.);
            let step = owner.advance(&view,&parents,9,true,1./60.);
            assert_eq!(step.parts.len(),2,"{}",owner.report());
            let p = &step.parts[0];
            // A real reaction must reach the second body. A zero magnitude
            // would silently exercise independent integration in both cases.
            assert!((step.parts[1].linear[0] + if coupled {1.} else {0.}).abs()<1e-7);
            assert!((p.position[0]-0.2).abs()<1e-7,"coupled={coupled} {p:?}");
            assert!((p.rotation[3]-0.05_f64.sin()).abs()<1e-7,"coupled={coupled} {p:?}");
            assert!((p.linear[0]-12.).abs()<1e-7 && (p.angular[2]-3.).abs()<1e-7,"{p:?}");
        }
    }

    #[test]
    fn owned_alignment_reacts_at_both_attachments_and_splits_rigid_correction() {
        let parents = HashMap::from([("Part".into(),"BasePart".into()),
            ("AlignPosition".into(),"Constraint".into()),("AlignOrientation".into(),"Constraint".into())]);
        for (rigid, arm, react) in [(false,1.,true), (true,0.,true), (true,1.,true),
                                    (false,1.,false), (true,0.,false), (true,1.,false)] {
            let store = created(json!([
                {"id":"ws","class_name":"Workspace","properties":{"Gravity":0.}},
                {"id":"1:1","class_name":"Part","parent":"ws","received_creation_complete":true,
                    "properties":{"Mass":2.,"Size":{"$vector3":[2,2,2]},"NetworkOwnerV3":9,"CanCollide":false}},
                {"id":"1:2","class_name":"Part","parent":"ws","received_creation_complete":true,
                    "properties":{"Mass":4.,"Size":{"$vector3":[2,2,2]},"NetworkOwnerV3":9,"CanCollide":false}},
                {"id":"a","class_name":"Attachment","parent":"1:1","properties":{"CFrame":{
                    "position":[0,arm,0],"rotation":[1,0,0,0,1,0,0,0,1]}}},
                {"id":"b","class_name":"Attachment","parent":"1:2","properties":{"CFrame":{
                    "position":[0,arm,0],"rotation":[0,-1,0,1,0,0,0,0,1]}}},
                {"id":"pull","class_name":"AlignPosition","parent":"ws","received_creation_complete":true,
                    "properties":{"Attachment0":{"$ref":"a"},"Attachment1":{"$ref":"b"},
                        "ApplyAtCenterOfMass":rigid,"RigidityEnabled":rigid,"MaxForce":48.,"ReactionForceEnabled":react}},
                {"id":"turn","class_name":"AlignOrientation","parent":"ws","received_creation_complete":true,
                    "properties":{"Attachment0":{"$ref":"a"},"Attachment1":{"$ref":"b"},
                        "RigidityEnabled":rigid,"MaxTorque":16.,"ReactionTorqueEnabled":react}}
            ]));
            let view = store.view();
            let mut owner = OwnedPartPoses::default();
            for (id,x) in [("1:1",0.),("1:2",9.)] {
                owner.observe(&[json!({"kind":"OwnedPartCFrame","instance_id":id,"received_sequence":7,
                    "created_sequence":view.read_only_node(id).unwrap().created_sequence(),"received_owner":9,
                    "cframe":{"$cframe":{"position":[x,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}}})]);
            }
            owner.advance(&view,&parents,9,true,0.);
            let step = owner.advance(&view,&parents,9,true,1./240.);
            assert_eq!(step.parts.len(),2,"{:?}",owner.simulation.skipped);
            let (a,b) = (&step.parts[0],&step.parts[1]);
            if react {
                assert!((a.linear[0]+2.*b.linear[0]).abs()<1e-8);
                assert!((a.angular[2]+2.*b.angular[2]).abs()<1e-8);
            } else {
                assert_eq!(b.linear,[0.;3]);
                assert_eq!(b.angular,[0.;3]);
            }
            if rigid {
                // The velocity solver closes the gap at the attachments. At a
                // +Y offset the angular contribution to X velocity is -arm * omega_z.
                let point_x = |p: &PartFrame| p.position[0] - arm * p.angular[2] / 240.;
                let (goal,cos_a,sin_b) = if react { (6.,0.5,-0.5) } else { (9.,0.,0.) };
                assert!((point_x(a)-goal).abs()<1e-8 && (point_x(b)-goal).abs()<1e-8,"{a:?} {b:?}");
                assert!((a.rotation[0]-cos_a).abs()<1e-8 && (b.rotation[3]-sin_b).abs()<1e-8,"{a:?} {b:?}");
            } else {
                assert!((a.linear[0]-0.1).abs()<1e-8 && (a.angular[2]+0.1).abs()<1e-8,"{a:?}");
            }
        }
    }

    #[test]
    fn owned_reaction_drives_preserve_momentum_on_unequal_boxes_in_either_order() {
        let parents = HashMap::from([("Part".into(),"BasePart".into()),
            ("LinearVelocity".into(),"Constraint".into()),("AngularVelocity".into(),"Constraint".into())]);
        for (reverse,react) in [(false,true),(true,true),(false,false),(true,false)] {
            let (a,b) = if reverse { ("1:2","1:1") } else { ("1:1","1:2") };
            let mut store = created(json!([
                {"id":"ws","class_name":"Workspace","properties":{"Gravity":0.}},
                {"id":a,"class_name":"Part","parent":"ws","received_creation_complete":true,
                    "properties":{"CustomPhysicalProperties":{"$physical_properties":[0.25,0,0,1,1]},
                        "Size":{"$vector3":[2,2,2]},"NetworkOwnerV3":9,"CanCollide":false}},
                {"id":b,"class_name":"Part","parent":"ws","received_creation_complete":true,
                    "properties":{"CurrentPhysicalProperties":{"$physical_properties":[0.5,0,0,1,1,0]},
                        "Size":{"$vector3":[2,2,2]},"NetworkOwnerV3":9,"CanCollide":false}},
                {"id":"a","class_name":"Attachment","parent":a,"received_creation_complete":true,"properties":{}},
                {"id":"b","class_name":"Attachment","parent":b,"received_creation_complete":true,"properties":{}},
                {"id":"push","class_name":"LinearVelocity","parent":"ws","received_creation_complete":true,
                    "properties":{"Attachment0":{"$ref":"a"},"Attachment1":{"$ref":"b"},"RelativeTo":1,
                        "VectorVelocity":{"$vector3":[3,0,0]},"MaxForce":480.,"ReactionForceEnabled":react}},
                {"id":"spin","class_name":"AngularVelocity","parent":"ws","received_creation_complete":true,
                    "properties":{"Attachment0":{"$ref":"a"},"Attachment1":{"$ref":"b"},"RelativeTo":1,
                        "AngularVelocity":{"$vector3":[3,0,0]},"MaxTorque":if reverse { json!({"$number":"inf"}) } else { json!(640.) },"ReactionTorqueEnabled":react}}
            ]));
            let view = store.view();
            let mut owner = OwnedPartPoses::default();
            for (id,x) in [(a,0.),(b,10.)] {
                owner.observe(&[json!({"kind":"OwnedPartCFrame","instance_id":id,"received_sequence":7,
                    "created_sequence":view.read_only_node(id).unwrap().created_sequence(),"received_owner":9,
                    "cframe":{"$cframe":{"position":[x,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}}})]);
            }
            owner.advance(&view,&parents,9,true,0.);
            if !react {
                let target = &mut owner.simulation.bodies.get_mut(b).unwrap().frame;
                target.linear[0] = 1.;
                target.angular[0] = -1.;
            }
            for tick in 1..=3 {
                let step = owner.advance(&view,&parents,9,true,tick as f64/240.);
                assert_eq!(step.parts.len(),2,"{:?}",owner.simulation.skipped);
                let p = &step.parts[reverse as usize];
                let q = &step.parts[!reverse as usize];
                if !react {
                    assert_eq!(q.linear,[1.,0.,0.]);
                    assert!((q.angular[0]+1.).abs()<1e-8);
                    assert!((p.linear[0]-f64::from(tick)).abs()<1e-8,"{p:?}");
                    assert!((p.angular[0]-2.).abs()<1e-8,"{p:?}");
                    continue;
                }
                assert!((p.linear[0]-f64::from(tick.min(2))).abs()<1e-8,"{p:?}");
                assert!((p.angular[0]-2.).abs()<1e-8,"{p:?}");
                assert!((p.linear[0]+2.*q.linear[0]).abs()<1e-8);
                assert!((p.angular[0]+2.*q.angular[0]).abs()<1e-8);
            }
            drop(view);
            if !react {
                // Losing the follower must not cost the reference a frame.
                let before = owner.simulation.bodies[b].frame.position[0];
                store.apply_delta(&json!({"version":1,"delta":true,"sequence":8,"actions":[
                    {"kind":"set","sequence":8,"id":a,"fields":{"NetworkOwnerV3":10}}
                ]})).unwrap();
                let continued = owner.advance(&store.view(),&parents,9,true,4./240.);
                assert_eq!(continued.parts.len(),1,"{:?}",owner.simulation.skipped);
                assert!(!owner.simulation.bodies.contains_key(a));
                assert!((continued.parts[0].position[0]-before-1./240.).abs()<1e-9);
                continue;
            }
            let before = owner.simulation.bodies[a].frame.clone();
            store.apply_delta(&json!({"version":1,"delta":true,"sequence":8,"actions":[
                {"kind":"set","sequence":8,"id":b,"fields":{"NetworkOwnerV3":10}}
            ]})).unwrap();
            let stopped = owner.advance(&store.view(),&parents,9,true,4./240.);
            assert!(stopped.parts.is_empty());
            assert!(!owner.simulation.bodies.contains_key(b));
            assert_eq!(owner.simulation.bodies[a].frame.position,before.position);
            assert_eq!(owner.simulation.bodies[a].frame.linear,before.linear);
        }
    }

    #[test]
    fn owned_conveyor_and_turntable_use_live_contact_velocity() {
        use rove_client_core::physics::{OrientedBox,OrientedSurface,IDENTITY_ROTATION};
        let mut store = created(json!([
            {"id":"box","class_name":"Part","properties":{"CustomPhysicalProperties":{"$physical_properties":[1,0.5,0,1,1]}}},
            {"id":"floor","class_name":"Part","properties":{"Anchored":true,"AssemblyLinearVelocity":{"$vector3":[6,0,8]}}}
        ]));
        let scene = Scene::build(&store.view(),&HashMap::new());
        let surfaces = [OrientedSurface { node_id:"floor".into(),
            bounds:OrientedBox::new([0.,-1.,0.],[20.,1.,20.],IDENTITY_ROTATION).unwrap() }];
        let run = |view: &WorldView, x, yaw, dt| {
            let mut loads = dynamics::Loads::default();
            scene.contacts(view,"box",&surfaces,&mut loads);
            let frame = PartFrame { id:1, position:[x,1.,0.],rotation:IDENTITY_ROTATION,
                linear:[0.;3],angular:[0.,yaw,0.] };
            dynamics::step_traced(&frame,[2.;3],dt,120.,&loads,&surfaces,&mut |_,_,_| {}).unwrap()
        };
        for yaw in [0.,2.] {
            let out = run(&store.view(),0.,yaw,1./60.);
            assert!((out.linear[0]-0.6).abs()<1e-6 && (out.linear[2]-0.8).abs()<1e-6,"{out:?}");
            let out = run(&store.view(),0.,yaw,0.25);
            assert!((out.linear[0]-6.).abs()<1e-6 && (out.linear[2]-8.).abs()<1e-6,"{out:?}");
        }
        store.apply_delta(&json!({"version":1,"delta":true,"sequence":3,"actions":[
            {"kind":"set","sequence":3,"id":"floor","fields":{
                "Velocity":{"$vector3":[0,0,0]},"AssemblyAngularVelocity":{"$vector3":[0,2,0]}}}
        ]})).unwrap();
        for x in [-2.,2.] {
            let out = run(&store.view(),x,0.,1./240.);
            assert!((out.linear[2]+x*0.125).abs()<1e-7,"{out:?}");
        }
        store.apply_delta(&json!({"version":1,"delta":true,"sequence":4,"actions":[
            {"kind":"set","sequence":4,"id":"floor","fields":{"RotVelocity":{"$vector3":[0,0,2]}}}
        ]})).unwrap();
        for yaw in [0.,2.] {
            let out = run(&store.view(),0.,yaw,0.1);
            assert!((out.linear[0]+2.).abs()<1e-7,"{out:?}");
        }
        store.apply_delta(&json!({"version":1,"delta":true,"sequence":5,"actions":[
            {"kind":"set","sequence":5,"id":"floor","fields":{
                "AssemblyCenterOfMass":{"$vector3":[3,-1,0]},
                "AssemblyLinearVelocity":{"$vector3":[1,0,0]},
                "AssemblyAngularVelocity":{"$vector3":[0,2,0]}}}
        ]})).unwrap();
        let mut loads = dynamics::Loads::default();
        scene.contacts(&store.view(),"box",&surfaces,&mut loads);
        assert_eq!(loads.belt(0,[0.;3],[0.,1.,0.]),[1.,0.,6.]);
        let mut scene = scene;
        scene.rebuild(&store.view(),&HashMap::new());
        let moved = [OrientedSurface { node_id:"floor".into(),
            bounds:OrientedBox::new([4.,-1.,0.],[20.,1.,20.],[0.,0.,1.,0.,1.,0.,-1.,0.,0.]).unwrap() }];
        scene.contacts(&store.view(),"box",&moved,&mut loads);
        assert_eq!(loads.belt(0,[4.,0.,0.],[0.,1.,0.]),[7.,0.,0.]);
    }

    #[test]
    fn owned_material_impact_weights_bounce_and_friction() {
        use rove_client_core::physics::{OrientedBox,OrientedSurface,IDENTITY_ROTATION};
        let store = created(json!([
            {"id":"box","class_name":"Part","properties":{"CustomPhysicalProperties":{"$physical_properties":[1,0,0,1,1]}}},
            {"id":"floor","class_name":"Part","properties":{"CustomPhysicalProperties":{"$physical_properties":[1,0.5,1,1,3]}}}
        ]));
        let view = store.view();
        let scene = Scene::build(&view,&HashMap::new());
        let surfaces = [OrientedSurface { node_id:"floor".into(),
            bounds:OrientedBox::new([0.,-1.,0.],[20.,1.,20.],IDENTITY_ROTATION).unwrap() }];
        let mut loads = dynamics::Loads::default();
        scene.contacts(&view,"box",&surfaces,&mut loads);
        assert_eq!(loads.contacts,vec![(0.25,0.75)]);
        for (speed,slide,yaw) in [(8.,5.,0.),(8.,0.,2.),(1.,0.,0.)] {
            let frame = PartFrame { id:1, position:[0.,1.+speed/480.,0.],rotation:IDENTITY_ROTATION,
                linear:[slide,-speed,0.],angular:[0.,yaw,0.] };
            let out = dynamics::step_traced(&frame,[2.;3],1./240.,0.,&loads,&surfaces,&mut |_,_,_| {}).unwrap();
            let rebound = if speed == 1. { 0. } else { 6. };
            assert!((out.linear[1]-rebound).abs()<1e-5,"{out:?}");
            assert!((out.position[1]-1.-rebound/480.).abs()<1e-5,"{out:?}");
            if slide > 0. { assert!((out.linear[0]-1.5).abs()<1e-6,"{out:?}"); }
        }
    }

    #[test]
    fn owned_material_mass_follows_service_and_named_variants() {
        let mut store = created(json!([
            {"id":"svc","class_name":"MaterialService"},
            {"id":"folder","class_name":"Folder","parent":"svc"},
            {"id":"foreign","class_name":"MaterialVariant","name":"Dense","properties":{
                "BaseMaterial":512,"CustomPhysicalProperties":{"$physical_properties":[10,0,0,1,1]}}},
            {"id":"v","class_name":"MaterialVariant","name":"Dense","parent":"folder","properties":{
                "BaseMaterial":{"$enum":{"type":"Material","value":512}},
                "CustomPhysicalProperties":{"$physical_properties":[2,0,0,1,1]}}},
            {"id":"wood","class_name":"Part","received_creation_complete":true,"properties":{"Material":512}},
            {"id":"named","class_name":"Part","received_creation_complete":true,"properties":{
                "Material":{"$enum":{"type":"Material","value":512}},"MaterialVariantSerialized":"Dense"}}
        ]));
        let scene = Scene::build(&store.view(),&HashMap::new());
        let mass = |view: &WorldView,id| scene.body_mass(view,id,[2.;3]);
        assert!((mass(&store.view(),"wood").unwrap()-2.8).abs()<1e-6);
        assert_eq!(mass(&store.view(),"named"),Ok(16.));
        store.apply_delta(&json!({"version":1,"delta":true,"sequence":9,"actions":[
            {"kind":"set","sequence":7,"id":"wood","fields":{"Mass":5.}},
            {"kind":"set","sequence":8,"id":"named","fields":{"CurrentPhysicalProperties":{"$physical_properties":[4,0,0,1,1]}}},
            {"kind":"set","sequence":9,"id":"svc","fields":{"WoodName":"Dense"}}
        ]})).unwrap();
        assert_eq!(mass(&store.view(),"wood"),Ok(16.));
        store.apply_delta(&json!({"version":1,"delta":true,"sequence":11,"actions":[
            {"kind":"set","sequence":10,"id":"named","fields":{"CurrentPhysicalProperties":{"$physical_properties":[4,0,0,1,1]}}},
            {"kind":"set","sequence":11,"id":"v","fields":{"CustomPhysicalProperties":{"$physical_properties":[3,0,0,1,1]}}}
        ]})).unwrap();
        assert_eq!(mass(&store.view(),"wood"),Ok(24.));
        assert_eq!(mass(&store.view(),"named"),Ok(24.));
    }

    #[test]
    fn owned_box_mass_tracks_density_and_size_revisions() {
        let mut store = created(json!([
            {"id":"p","class_name":"Part","received_creation_complete":true,"properties":{
                "Mass":9.,"Size":{"$vector3":[2,2,2]},"CustomPhysicalProperties":{"$physical_properties":[2,0,0,1,1]}}},
            {"id":"q","class_name":"Part","received_creation_complete":true,"properties":{
                "MaterialVariant":"Dense","CurrentPhysicalProperties":{"$physical_properties":[3,0,0,1,1,0]}}},
            {"id":"bad","class_name":"Part","received_creation_complete":true,"properties":{
                "CustomPhysicalProperties":{"$physical_properties":[-1,0,0,1,1]}}}
        ]));
        assert_eq!(Scene::default().body_mass(&store.view(),"p",[2.;3]),Ok(9.));
        assert_eq!(Scene::default().body_mass(&store.view(),"q",[2.;3]),Ok(24.));
        assert!(Scene::default().body_mass(&store.view(),"bad",[2.;3]).is_err());
        store.apply_delta(&json!({"version":1,"delta":true,"sequence":5,"actions":[
            {"kind":"set","sequence":4,"id":"p","fields":{"Size":{"$vector3":[3,2,2]}}},
            {"kind":"set","sequence":5,"id":"q","fields":{"MaterialVariant":"Other"}}
        ]})).unwrap();
        assert_eq!(Scene::default().body_mass(&store.view(),"p",[3.,2.,2.]),Ok(24.));
        assert!(Scene::default().body_mass(&store.view(),"q",[2.;3]).is_err());
        store.apply_delta(&json!({"version":1,"delta":true,"sequence":6,"actions":[
            {"kind":"set","sequence":6,"id":"p","fields":{"CustomPhysicalProperties":{"$physical_properties":[0.5,0,0,1,1,0]}}}
        ]})).unwrap();
        assert_eq!(Scene::default().body_mass(&store.view(),"p",[3.,2.,2.]),Ok(6.));
    }

    #[test]
    fn losing_one_follower_preserves_other_live_drives() {
        let parents = HashMap::from([("Part".into(),"BasePart".into()),
            ("LinearVelocity".into(),"Constraint".into())]);
        let mut nodes = vec![json!({"id":"ws","class_name":"Workspace","properties":{"Gravity":0.}})];
        for i in 1..=3 {
            let id = format!("1:{i}");
            let attachment = format!("a{i}");
            nodes.push(json!({"id":id,"class_name":"Part","parent":"ws","received_creation_complete":true,
                "properties":{"Mass":2.,"Size":{"$vector3":[2,2,2]},"NetworkOwnerV3":9,"CanCollide":false}}));
            nodes.push(json!({"id":attachment,"class_name":"Attachment","parent":id,
                "received_creation_complete":true,"properties":{}}));
            if i != 3 {
                nodes.push(json!({"id":format!("push{i}"),"class_name":"LinearVelocity","parent":"ws",
                    "received_creation_complete":true,"properties":{"Attachment0":{"$ref":attachment},
                    "Attachment1":{"$ref":"a3"},"RelativeTo":1,"VectorVelocity":{"$vector3":[3,0,0]},
                    "MaxForce":480.,"ReactionForceEnabled":false}}));
            }
        }
        let mut store = created(json!(nodes));
        let view = store.view();
        let mut owner = OwnedPartPoses::default();
        for id in ["1:1","1:2","1:3"] {
            owner.observe(&[json!({"kind":"OwnedPartCFrame","instance_id":id,"received_sequence":9,
                "created_sequence":view.read_only_node(id).unwrap().created_sequence(),"received_owner":9,
                "cframe":{"$cframe":{"position":[0,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}}})]);
        }
        owner.advance(&view,&parents,9,true,0.);
        assert_eq!(owner.advance(&view,&parents,9,true,1./240.).parts.len(),3);
        drop(view);
        store.apply_delta(&json!({"version":1,"delta":true,"sequence":10,"actions":[
            {"kind":"set","sequence":10,"id":"1:1","fields":{"NetworkOwnerV3":10}}
        ]})).unwrap();
        let step = owner.advance(&store.view(),&parents,9,true,2./240.);
        assert_eq!(step.parts.len(),2,"{:?}",owner.simulation.skipped);
        assert!((owner.simulation.bodies["1:2"].frame.linear[0]-2.).abs()<1e-9);
        assert_eq!(owner.simulation.bodies["1:3"].frame.linear,[0.;3]);
    }

    #[test]
    fn powerless_drives_do_not_wait_for_poses_or_couple_moving_parts() {
        for (class,fields) in [
            ("AlignPosition",json!({"MaxForce":0})),
            ("AlignPosition",json!({"ForceLimitMode":1,"MaxAxesForce":{"$vector3":[0,-1,0]}})),
            ("AlignOrientation",json!({"MaxTorque":0})),
            ("AngularVelocity",json!({"MaxTorque":{"$number":"-inf"}})),
            ("LinearVelocity",json!({"ForceLimitsEnabled":true,"MaxForce":0})),
            ("LinearVelocity",json!({"ForceLimitsEnabled":true,"ForceLimitMode":1,
                "VelocityConstraintMode":1,"MaxPlanarAxesForce":{"$vector2":[0,-1]}})),
            ("LinearVelocity",json!({"ForceLimitsEnabled":true,"ForceLimitMode":1,
                "VelocityConstraintMode":2,"MaxAxesForce":{"$vector3":[0,0,0]}})),
        ] {
            let parents = HashMap::from([("Part".into(),"BasePart".into()),(class.into(),"Constraint".into())]);
            let mut props = json!({"Attachment0":{"$ref":"a"},"Attachment1":{"$ref":"b"},
                "Enabled":true,"Mode":1,"RelativeTo":1,"RigidityEnabled":false,
                "ReactionForceEnabled":true,"ReactionTorqueEnabled":true});
            props.as_object_mut().unwrap().extend(fields.as_object().unwrap().clone());
            for complete in [false,true] {
                let mut store = created(json!([
                    {"id":"ws","class_name":"Workspace","properties":{}},
                    {"id":"box","class_name":"Part","parent":"ws","properties":{"Mass":2.}},
                    {"id":"base","class_name":"Part","parent":"ws","properties":{"Anchored":false,
                        "CFrame":{"position":[3,0,0],"rotation_id":2}}},
                    {"id":"a","class_name":"Attachment","parent":"box","received_creation_complete":complete,"properties":{}},
                    {"id":"b","class_name":"Attachment","parent":"base","received_creation_complete":true,"properties":{}},
                    {"id":"drive","class_name":class,"parent":"ws","received_creation_complete":true,"properties":props}
                ]));
                let view = store.view();
                let scene = Scene::build(&view,&parents);
                let ids = ["box".to_owned(),"base".to_owned()];
                assert!(scene.reactions(&view,ids.iter(),|_|true,|_|0.).is_empty(),"{class} {fields}");
                let loads = scene.loads(&view,"box",[2.;3]).unwrap_or_else(|e|panic!("{class} {fields}: {e}"));
                assert!(loads.angular.is_none() && loads.velocity_drives.is_empty()
                    && loads.positions.is_empty() && loads.orientations.is_empty());
                let restored = match class {
                    "LinearVelocity" => json!({"ForceLimitsEnabled":false}),
                    "AngularVelocity" => json!({"MaxTorque":10}),
                    _ => json!({"RigidityEnabled":true}),
                };
                store.apply_delta(&json!({"version":1,"delta":true,"sequence":7,"actions":[
                    {"kind":"set","sequence":7,"id":"drive","fields":restored}
                ]})).unwrap();
                let view = store.view();
                if complete {
                    assert_eq!(scene.reactions(&view,ids.iter(),|_|true,|_|0.).len(),1,"{class} {fields}");
                } else {
                    assert_eq!(scene.loads(&view,"box",[2.;3]).err(),Some("attachment_force_unavailable"),
                        "{class} {fields}");
                }
            }
        }
    }

    #[test]
    fn inactive_velocity_drives_and_alignment_ignore_pending_attachment_frames() {
        for class in ["AlignPosition","AlignOrientation","LinearVelocity","AngularVelocity","VectorForce","Torque"] {
            let parents = HashMap::from([("Part".into(),"BasePart".into()),(class.into(),"Constraint".into())]);
            for target in ["box","preview","base"] {
                for pending in ["a","b"] {
                    let store = created(json!([
                        {"id":"ws","class_name":"Workspace","properties":{}},
                        {"id":"world","class_name":"WorldModel","parent":"ws","properties":{}},
                        {"id":"preview","class_name":"Part","parent":"world","properties":{}},
                        {"id":"box","class_name":"Part","parent":"ws","properties":{"Mass":2.}},
                        {"id":"base","class_name":"Part","parent":"ws","properties":{"Anchored":true}},
                        {"id":"a","class_name":"Attachment","parent":"box","received_creation_complete":pending!="a","properties":{}},
                        {"id":"b","class_name":"Attachment","parent":target,"received_creation_complete":pending!="b","properties":{}},
                        {"id":"drive","class_name":class,"parent":"ws","received_creation_complete":true,
                            "properties":{"Attachment0":{"$ref":"a"},"Attachment1":{"$ref":"b"},
                                "Mode":1,"RelativeTo":1,"Enabled":true,"Torque":{"$vector3":[1,0,0]}}}
                    ]));
                    let view = store.view();
                    let scene = Scene::build(&view,&parents);
                    let loads = scene.loads(&view,"box",[2.;3]);
                    // Force and torque may legitimately use a basis on the same part.
                    let active = target=="base" || (target=="box" && matches!(class,"VectorForce"|"Torque"));
                    assert_eq!(loads.err(),active.then_some("attachment_force_unavailable"),
                        "{class} target={target} pending={pending}");
                }
            }
        }
    }

    #[test]
    fn owned_align_position_rotates_only_reference_force_limits_with_support() {
        let parents = HashMap::from([("Part".into(),"BasePart".into()),
            ("AlignPosition".into(),"Constraint".into())]);
        for relative in [0,1,2] {
            let store = created(json!([
                {"id":"ws","class_name":"Workspace","properties":{}},
                {"id":"box","class_name":"Part","parent":"ws","properties":{"Mass":2.}},
                {"id":"a","class_name":"Attachment","parent":"box","received_creation_complete":true,"properties":{}},
                {"id":"base","class_name":"Part","parent":"ws","properties":{"Anchored":true,
                    "CFrame":{"position":[100,100,0],"rotation_id":2},
                    "AssemblyAngularVelocity":{"$vector3":[0,0,std::f64::consts::TAU]}}},
                {"id":"b","class_name":"Attachment","parent":"base","received_creation_complete":true,"properties":{}},
                {"id":"drive","class_name":"AlignPosition","parent":"ws","received_creation_complete":true,
                    "properties":{"Attachment0":{"$ref":"a"},"Attachment1":{"$ref":"b"},"Mode":1,
                        "ApplyAtCenterOfMass":true,"ForceLimitMode":1,"ForceRelativeTo":relative,
                        "MaxAxesForce":{"$vector3":[8,0,0]}}}
            ]));
            let view = store.view();
            let loads = Scene::build(&view,&parents).loads(&view,"box",[2.;3]).unwrap();
            let frame = PartFrame { id:1, position:[0.;3], rotation:rove_client_core::physics::IDENTITY_ROTATION,
                linear:[0.;3], angular:[0.;3] };
            let out = dynamics::step_traced(&frame,[2.;3],0.25,0.,&loads,&[],&mut |_,_,_| {}).unwrap();
            // Quarter turn: integrate a 4 stud/s² acceleration along the turning X axis.
            let expected = if relative == 1 { [2./std::f64::consts::PI;2] } else { [1.,0.] };
            for i in 0..2 {
                assert!((out.linear[i]-expected[i]).abs()<0.02,"relative={relative}: {out:?}");
            }
        }
    }

    #[test]
    fn rotating_wedge_support_uses_inferred_center_for_rope_and_alignment() {
        let parents = HashMap::from([("Part".into(),"BasePart".into()),
            ("WedgePart".into(),"BasePart".into())]);
        for class in ["RopeConstraint","AlignPosition"] {
            let store = created(json!([
                {"id":"ws","class_name":"Workspace","properties":{}},
                {"id":"box","class_name":"Part","parent":"ws","properties":{"Mass":2.}},
                {"id":"a","class_name":"Attachment","parent":"box","received_creation_complete":true,"properties":{}},
                {"id":"base","class_name":"WedgePart","parent":"ws","properties":{"Anchored":true,
                    "Size":{"$vector3":[6,6,6]},"CFrame":{"position":[4,0,0],"rotation_id":2},
                    "AssemblyAngularVelocity":{"$vector3":[0,0,std::f64::consts::TAU]}}},
                {"id":"b","class_name":"Attachment","parent":"base","received_creation_complete":true,"properties":{}},
                {"id":"drive","class_name":class,"parent":"ws","received_creation_complete":true,
                    "properties":{"Enabled":true,"Attachment0":{"$ref":"a"},"Attachment1":{"$ref":"b"},
                        "Length":4,"Mode":1,"RigidityEnabled":true,"ApplyAtCenterOfMass":true}}
            ]));
            let scene = Scene::build(&store.view(),&parents);
            let loads = scene.loads(&store.view(),"box",[2.;3]).unwrap();
            assert_eq!(loads.positions[0].pivot.unwrap().0,[4.,-1.,1.],"{class}");
            if class == "AlignPosition" {
                let frame = PartFrame { id:1, position:[4.,0.,0.], rotation:rove_client_core::physics::IDENTITY_ROTATION,
                    linear:[0.;3], angular:[0.;3] };
                let out = dynamics::step_traced(&frame,[2.;3],0.25,0.,&loads,&[],&mut |_,_,_| {}).unwrap();
                for (actual,expected) in out.position.into_iter().zip([3.,-1.,0.]) {
                    assert!((actual-expected).abs()<0.001,"{out:?}");
                }
            }
        }
    }

    #[test]
    fn owned_align_position_follows_turning_support_about_assembly_center() {
        let parents = HashMap::from([("Part".into(),"BasePart".into()),
            ("AlignPosition".into(),"Constraint".into())]);
        let mut store = created(json!([
            {"id":"ws","class_name":"Workspace","properties":{}},
            {"id":"box","class_name":"Part","parent":"ws","properties":{"Mass":2.}},
            {"id":"a","class_name":"Attachment","parent":"box","received_creation_complete":true,"properties":{}},
            {"id":"base","class_name":"Part","parent":"ws","properties":{"Anchored":true,
                "AssemblyCenterOfMass":{"$vector3":[3,3,0]},"CFrame":{"position":[4,1,0],"rotation_id":2},
                "AssemblyAngularVelocity":{"$vector3":[0,0,1]}}},
            {"id":"b","class_name":"Attachment","parent":"base","properties":{
                "CFrame":{"position":[0,2,0],"rotation_id":2}}},
            {"id":"drive","class_name":"AlignPosition","parent":"ws","received_creation_complete":true,
                "properties":{"Attachment0":{"$ref":"a"},"Attachment1":{"$ref":"b"},"Mode":1,
                    "ApplyAtCenterOfMass":true,"RigidityEnabled":true}}
        ]));
        let scene = Scene::build(&store.view(),&parents);
        let rate = std::f64::consts::TAU;
        for (seq,fields,expected) in [
            (7,json!({"ReplicationPV":{"position":[4,1,0],"rotation":1,
                "decoded_velocities":[[2,0,0],[0,0,rate]]}}),[3.5,4.,0.]),
            (8,json!({"RotVelocity":{"$vector3":[0,0,-rate]}}),[3.5,2.,0.]),
            (9,json!({"Velocity":{"$vector3":[0,0,0]}}),[6.,1.,0.]),
        ] {
            store.apply_delta(&json!({"version":1,"delta":true,"sequence":seq,"actions":[
                {"kind":"set","sequence":seq,"id":"base","fields":fields}
            ]})).unwrap();
            let loads = scene.loads(&store.view(),"box",[2.;3]).unwrap();
            let frame = PartFrame { id:1, position:[4.,3.,0.], rotation:rove_client_core::physics::IDENTITY_ROTATION,
                linear:[0.;3], angular:[0.;3] };
            let out = dynamics::step_traced(&frame,[2.;3],0.25,0.,&loads,&[],&mut |_,_,_| {}).unwrap();
            for i in 0..3 { assert!((out.position[i]-expected[i]).abs()<0.001,"step {seq}: {out:?}"); }
        }
        for (seq,fields,target) in [
            (10,json!({"Position":[2,0,0]}),[6.,1.,0.]),
            (11,json!({"CFrame":{"position":[0,3,0],"rotation_id":2}}),[4.,4.,0.]),
        ] {
            store.apply_delta(&json!({"version":1,"delta":true,"sequence":seq,"actions":[
                {"kind":"set","sequence":seq,"id":"b","fields":fields}
            ]})).unwrap();
            let loads = scene.loads(&store.view(),"box",[2.;3]).unwrap();
            assert_eq!(loads.positions[0].target,target);
        }
    }

    #[test]
    fn owned_align_position_applies_point_impulses_and_tracks_attachment_goals() {
        let parents = HashMap::from([("Part".into(),"BasePart".into()),
            ("AlignPosition".into(),"Constraint".into())]);
        let mut store = created(json!([
            {"id":"ws","class_name":"Workspace","properties":{}},
            {"id":"box","class_name":"Part","parent":"ws","properties":{"Mass":2.}},
            {"id":"a","class_name":"Attachment","parent":"box","properties":{"CFrame":{
                "position":[0,1,0],"rotation":[0,-1,0,1,0,0,0,0,1]}}},
            {"id":"base","class_name":"Part","parent":"ws","properties":{"Anchored":true,
                "CFrame":{"position":[4,1,0],"rotation":[0,-1,0,1,0,0,0,0,1]}}},
            {"id":"b","class_name":"Attachment","parent":"base","properties":{"CFrame":{
                "position":[2,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}}},
            {"id":"drive","class_name":"AlignPosition","parent":"ws","received_creation_complete":true,
                "properties":{"Attachment0":{"$ref":"a"},"Mode":0,"MaxForce":48.,
                    "Position":{"$vector3":[10,1,0]}}}
        ]));
        let scene = Scene::build(&store.view(),&parents);
        let advance = |view: &WorldView| {
            let size = [2.;3];
            let loads = scene.loads(view,"box",size).unwrap();
            let frame = PartFrame { id:1, position:[0.;3], rotation:rove_client_core::physics::IDENTITY_ROTATION,
                linear:[0.;3], angular:[0.;3] };
            dynamics::step_traced(&frame,size,1./240.,0.,&loads,&[],&mut |_,_,_| {}).unwrap()
        };
        let edit = |store: &mut WorldStore, seq, fields: Value| {
            store.apply_delta(&json!({"version":1,"delta":true,"sequence":seq,"actions":[
                {"kind":"set","sequence":seq,"id":"drive","fields":fields}
            ]})).unwrap();
        };
        let pull = advance(&store.view());
        assert!((pull.linear[0]-0.1).abs()<1e-8 && (pull.angular[2]+0.15).abs()<1e-8,"{pull:?}");
        edit(&mut store,7,json!({"ApplyAtCenterOfMass":true,"MaxForce":1e6,"MaxVelocity":1.5}));
        let centered = advance(&store.view());
        assert_eq!(centered.angular,[0.;3]);
        assert!((centered.linear[0]-1.5).abs()<1e-8,"{centered:?}");
        edit(&mut store,8,json!({"ForceLimitMode":1,"ForceRelativeTo":0,"MaxAxesForce":{"$vector3":[0.,96.,0.]}}));
        assert!((advance(&store.view()).linear[0]-0.2).abs()<1e-8);
        edit(&mut store,9,json!({"Mode":1,"Attachment1":{"$ref":"b"},"RigidityEnabled":true}));
        let rigid = advance(&store.view());
        assert!((rigid.position[0]-4.).abs()<1e-8 && (rigid.position[1]-2.).abs()<1e-8,"{rigid:?}");
        edit(&mut store,10,json!({"Mode":0,"RigidityEnabled":false,"ForceLimitMode":0,
            "ApplyAtCenterOfMass":false,"MaxVelocity":1.,"MaxForce":960.}));
        store.apply_delta(&json!({"version":1,"delta":true,"sequence":11,"actions":[
            {"kind":"create","sequence":11,"node":{"id":"brake","class_name":"LinearVelocity",
                "parent":"ws","received_creation_complete":true,"properties":{
                    "Attachment0":{"$ref":"a"},"ForceLimitsEnabled":false}}}
        ]})).unwrap();
        let view = store.view();
        let loads = Scene::build(&view,&parents).loads(&view,"box",[2.;3]).unwrap();
        let frame = PartFrame { id:1, position:[0.;3], rotation:rove_client_core::physics::IDENTITY_ROTATION,
            linear:[0.;3], angular:[0.;3] };
        let held = dynamics::step_traced(&frame,[2.;3],1./240.,0.,&loads,&[],&mut |_,_,_| {}).unwrap();
        assert!(held.linear[0].abs()<1e-8 && (held.angular[2]+1.).abs()<1e-8,"{held:?}");
    }

    #[test]
    fn owned_align_orientation_caps_torque_tracks_reference_and_leaves_twist_free() {
        let parents = HashMap::from([("Part".into(),"BasePart".into()),
            ("AlignOrientation".into(),"Constraint".into())]);
        let mut store = created(json!([
            {"id":"ws","class_name":"Workspace","properties":{}},
            {"id":"box","class_name":"Part","parent":"ws","properties":{"Mass":2.}},
            {"id":"a","class_name":"Attachment","parent":"box","properties":{"CFrame":{
                "position":[0,1,0],"rotation":[1,0,0,0,1,0,0,0,1]}}},
            {"id":"base","class_name":"Part","parent":"ws","properties":{"Anchored":true,
                "AssemblyAngularVelocity":{"$vector3":[0.,0.,2.]},
                "CFrame":{"position":[0,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}}},
            {"id":"b","class_name":"Attachment","parent":"base","received_creation_complete":true,"properties":{}},
            {"id":"drive","class_name":"AlignOrientation","parent":"ws","received_creation_complete":true,
                "properties":{"Attachment0":{"$ref":"a"},"Mode":0,"MaxTorque":32.,
                    "CFrame":{"position":[0,0,0],"rotation":[0,-1,0,1,0,0,0,0,1]}}}
        ]));
        let scene = Scene::build(&store.view(),&parents);
        let advance = |view: &WorldView, angular| {
            let size = [2.;3];
            let loads = scene.loads(view,"box",size).unwrap();
            let frame = PartFrame { id:1, position:[0.;3], rotation:rove_client_core::physics::IDENTITY_ROTATION,
                linear:[0.;3], angular };
            dynamics::step_traced(&frame,size,1./240.,0.,&loads,&[],&mut |_,_,_| {}).unwrap()
        };
        let edit = |store: &mut WorldStore, seq, fields: Value| {
            store.apply_delta(&json!({"version":1,"delta":true,"sequence":seq,"actions":[
                {"kind":"set","sequence":seq,"id":"drive","fields":fields}
            ]})).unwrap();
        };
        let cap = advance(&store.view(),[0.;3]);
        assert!((cap.angular[2]-0.1).abs()<1e-8,"{cap:?}");
        edit(&mut store,7,json!({"MaxTorque":1e6,"MaxAngularVelocity":0.5}));
        assert!((advance(&store.view(),[0.;3]).angular[2]-0.5).abs()<1e-8);
        edit(&mut store,8,json!({"RigidityEnabled":true,"AlignType":4,"LookAtPosition":{"$vector3":[0.,1.,10.]}}));
        let look = advance(&store.view(),[0.;3]);
        assert!((look.rotation[6]-1.).abs()<1e-8,"{look:?}");
        edit(&mut store,9,json!({"Mode":1,"AlignType":5,"Attachment1":{"$ref":"b"}}));
        assert!((advance(&store.view(),[0.;3]).angular[2]-2.).abs()<1e-8);
        edit(&mut store,10,json!({"PrimaryAxisOnly":true}));
        let twist = advance(&store.view(),[3.,0.,0.]);
        assert!((twist.angular[0]-3.).abs()<1e-8,"{twist:?}");

        // Start aligned with a tilted reference. World-space spin must
        // pre-multiply the tilt, and keep moving after the first substep.
        let tilt = [1.,0.,0.,0.,0.,-1.,0.,1.,0.];
        store.apply_delta(&json!({"version":1,"delta":true,"sequence":11,"actions":[
            {"kind":"set","sequence":11,"id":"b","fields":{
                "CFrame":{"position":[0,0,0],"rotation":tilt}}}
        ]})).unwrap();
        for (seq,primary,speed) in [(12,true,2.),(14,false,-3.)] {
            edit(&mut store,seq,json!({"PrimaryAxisOnly":primary}));
            store.apply_delta(&json!({"version":1,"delta":true,"sequence":seq+1,"actions":[
                {"kind":"set","sequence":seq+1,"id":"base","fields":{"RotVelocity":{"$vector3":[0,0,speed]}}}
            ]})).unwrap();
            let loads = scene.loads(&store.view(),"box",[2.;3]).unwrap();
            let start = PartFrame { id:1, position:[0.;3], rotation:tilt, linear:[0.;3], angular:[0.;3] };
            let out = dynamics::step_traced(&start,[2.;3],0.25,0.,&loads,&[],&mut |_,_,_| {}).unwrap();
            let (s,c) = (speed*0.25_f64).sin_cos();
            for (v,want) in out.rotation.into_iter().zip([c,0.,s,s,0.,-c,0.,1.,0.]) {
                assert!((v-want).abs()<1e-7,"primary={primary}: {out:?}");
            }
            assert!((out.angular[2]-speed).abs()<1e-7,"{out:?}");
        }
    }

    #[test]
    fn owned_linear_velocity_rotates_reference_axes_in_every_mode() {
        let parents = HashMap::from([("Part".into(),"BasePart".into()),
            ("LinearVelocity".into(),"Constraint".into())]);
        let rate = std::f64::consts::TAU;
        for mode in [2,1,0] {
            let store = created(json!([
                {"id":"ws","class_name":"Workspace","properties":{}},
                {"id":"box","class_name":"Part","parent":"ws","properties":{"Mass":2.}},
                {"id":"a","class_name":"Attachment","parent":"box","received_creation_complete":true,"properties":{}},
                {"id":"base","class_name":"Part","parent":"ws","properties":{"Anchored":true,
                    "AssemblyLinearVelocity":{"$vector3":[1,0,0]},"AssemblyAngularVelocity":{"$vector3":[0,0,rate]},
                    "CFrame":{"position":[0,0,0],"rotation_id":2}}},
                {"id":"b","class_name":"Attachment","parent":"base","received_creation_complete":true,"properties":{}},
                {"id":"drive","class_name":"LinearVelocity","parent":"ws","received_creation_complete":true,
                    "properties":{"Attachment0":{"$ref":"a"},"Attachment1":{"$ref":"b"},"RelativeTo":1,
                    "VelocityConstraintMode":mode,"ForceLimitsEnabled":false,
                    "VectorVelocity":{"$vector3":[4,0,0]},"PlaneVelocity":{"$vector2":[4,0]},
                    "LineDirection":{"$vector3":[1,0,0]},"LineVelocity":4.}}
            ]));
            let view = store.view();
            let loads = Scene::build(&view,&parents).loads(&view,"box",[2.;3]).unwrap();
            let start = PartFrame { id:1, position:[0.;3], rotation:rove_client_core::physics::IDENTITY_ROTATION,
                linear:[5.,0.,7.], angular:[0.;3] };
            let out = dynamics::step_traced(&start,[2.;3],0.25,0.,&loads,&[],&mut |_,_,_| {}).unwrap();
            assert!((out.linear[1]-4.).abs()<1e-7,"mode={mode}: {out:?}");
            if mode!=0 { assert!((out.linear[0]-1.).abs()<1e-7,"{out:?}"); }
            assert!((out.linear[2]-if mode==2 {0.} else {7.}).abs()<1e-7);
        }
    }

    #[test]
    fn rotated_velocity_brakes_hold_under_load_with_packed_attachment_axes() {
        let parents = HashMap::from([("Part".into(),"BasePart".into()),
            ("LinearVelocity".into(),"Constraint".into()),("BodyForce".into(),"BodyMover".into())]);
        let c = f64::from(std::f32::consts::FRAC_1_SQRT_2);
        for count in [1,2] {
            for mode in [0,1,2] {
                let mut nodes = json!([
                    {"id":"ws","class_name":"Workspace","properties":{}},
                    {"id":"box","class_name":"Part","parent":"ws","properties":{"Mass":2.}},
                    {"id":"a","class_name":"Attachment","parent":"box","properties":{"CFrame":{
                        "position":[0,0,0],"rotation":[c,-c,0,c,c,0,0,0,1]}}},
                    {"id":"push","class_name":"BodyForce","parent":"box",
                        "properties":{"Force":{"$vector3":[480000,480000,0]}}}
                ]);
                for i in 0..count {
                    nodes.as_array_mut().unwrap().push(json!({"id":format!("brake{i}"),"class_name":"LinearVelocity",
                        "parent":"ws","received_creation_complete":true,"properties":{"Enabled":true,
                            "RelativeTo":0,"Attachment0":{"$ref":"a"},"VelocityConstraintMode":mode,
                            "LineDirection":{"$vector3":[1,0,0]},"LineVelocity":0,"PlaneVelocity":{"$vector2":[0,0]},
                            "VectorVelocity":{"$vector3":[0,0,0]},"ForceLimitsEnabled":false}}));
                }
                let store = created(nodes);
                let view = store.view();
                let loads = Scene::build(&view,&parents).loads(&view,"box",[2.;3]).unwrap();
                let frame = PartFrame { id:1, position:[0.;3], rotation:rove_client_core::physics::IDENTITY_ROTATION,
                    linear:[0.,0.,7.], angular:[0.;3] };
                let out = dynamics::step_traced(&frame,[2.;3],1./240.,0.,&loads,&[],&mut |_,_,_| {}).unwrap();
                assert!(out.linear[0].hypot(out.linear[1])<1e-8,"count={count} mode={mode}: {out:?}");
                assert!((out.linear[2]-if mode==2 {0.} else {7.}).abs()<1e-9,"{out:?}");
            }
        }
    }

    #[test]
    fn owned_linear_velocity_oblique_lines_share_load_without_stopping_free_axis() {
        let parents = HashMap::from([("Part".into(),"BasePart".into()),
            ("LinearVelocity".into(),"Constraint".into())]);
        let store = created(json!([
            {"id":"ws","class_name":"Workspace","properties":{}},
            {"id":"box","class_name":"Part","parent":"ws","properties":{"Mass":2.}},
            {"id":"a","class_name":"Attachment","parent":"box","received_creation_complete":true,"properties":{}},
            {"id":"axial","class_name":"LinearVelocity","parent":"ws","received_creation_complete":true,
                "properties":{"Attachment0":{"$ref":"a"},"VelocityConstraintMode":0,"ForceLimitsEnabled":false,
                    "LineVelocity":2.}},
            {"id":"diag","class_name":"LinearVelocity","parent":"ws","received_creation_complete":true,
                "properties":{"Attachment0":{"$ref":"a"},"VelocityConstraintMode":0,"ForceLimitsEnabled":false,
                    "LineDirection":{"$vector3":[1,1,0]},"LineVelocity":3.5355339059327378}}
        ]));
        let view = store.view();
        let size = [2.;3];
        let loads = Scene::build(&view,&parents).loads(&view,"box",size).unwrap();
        let frame = PartFrame { id:1, position:[0.;3], rotation:rove_client_core::physics::IDENTITY_ROTATION,
            linear:[0.,0.,7.], angular:[0.;3] };
        let out = dynamics::step_traced(&frame,size,1./240.,0.,&loads,&[],&mut |_,_,_| {}).unwrap();
        for (v,want) in out.linear.into_iter().zip([2.,3.,7.]) {
            assert!((v-want).abs()<1e-6,"{out:?}");
        }
    }

    #[test]
    fn owned_linear_velocity_limits_axes_and_preserves_free_dimensions() {
        let parents = HashMap::from([("Part".into(),"BasePart".into()),
            ("LinearVelocity".into(),"Constraint".into())]);
        let mut store = created(json!([
            {"id":"ws","class_name":"Workspace","properties":{}},
            {"id":"box","class_name":"Part","parent":"ws","properties":{"Mass":2.}},
            {"id":"a","class_name":"Attachment","parent":"box","properties":{"CFrame":{
                "position":[0,0,0],"rotation":[0,-1,0,1,0,0,0,0,1]}}},
            {"id":"drive","class_name":"LinearVelocity","parent":"ws","received_creation_complete":true,
                "properties":{"Attachment0":{"$ref":"a"},"MaxForce":480.,"VectorVelocity":{"$vector3":[3.,4.,0.]}}}
        ]));
        let scene = Scene::build(&store.view(),&parents);
        let advance = |view: &WorldView, linear, gravity, expected: [f64;3]| {
            let size = [2.;3];
            let loads = scene.loads(view,"box",size).unwrap();
            let frame = PartFrame { id:1, position:[0.;3], rotation:rove_client_core::physics::IDENTITY_ROTATION,
                linear, angular:[0.;3] };
            let out = dynamics::step_traced(&frame,size,1./240.,gravity,&loads,&[],&mut |_,_,_| {}).unwrap();
            for i in 0..3 { assert!((out.linear[i]-expected[i]).abs()<1e-8,"{out:?} vs {expected:?}"); }
        };
        let edit = |store: &mut WorldStore, seq, fields: Value| {
            store.apply_delta(&json!({"version":1,"delta":true,"sequence":seq,"actions":[
                {"kind":"set","sequence":seq,"id":"drive","fields":fields}
            ]})).unwrap();
        };
        advance(&store.view(),[0.;3],0.,[0.6,0.8,0.]);
        edit(&mut store,5,json!({"RelativeTo":0,"ForceLimitMode":1,"MaxAxesForce":{"$vector3":[240.,480.,0.]}}));
        advance(&store.view(),[0.,0.,7.],0.,[-1.,0.5,7.]);
        edit(&mut store,6,json!({"VelocityConstraintMode":0,"LineVelocity":5.,"ForceLimitsEnabled":false}));
        advance(&store.view(),[3.,0.,7.],120.,[3.,5.,7.]);
        edit(&mut store,7,json!({"VelocityConstraintMode":{"$enum":{"value":1}},"RelativeTo":2,
            "PlaneVelocity":{"$vector2":[5.,-8.]},"SecondaryTangentAxis":{"$vector3":[1.,0.,1.]},
            "MaxPlanarAxesForce":{"$vector2":[480.,960.]},"ForceLimitsEnabled":true}));
        advance(&store.view(),[0.,3.,0.],120.,[1.,2.5,-2.]);
        edit(&mut store,8,json!({"MaxPlanarAxesForce":{"$vector2":[{"$number":"inf"},960.]}}));
        advance(&store.view(),[0.,3.,0.],120.,[5.,2.5,-2.]);
        edit(&mut store,9,json!({"VelocityConstraintMode":2,"MaxAxesForce":{"$vector3":[480.,{"$number":"inf"},0.]}}));
        advance(&store.view(),[0.,0.,7.],0.,[1.,4.,7.]);
        edit(&mut store,10,json!({"ForceLimitMode":0,"MaxForce":{"$number":"inf"}}));
        advance(&store.view(),[0.,0.,7.],0.,[3.,4.,0.]);
        edit(&mut store,11,json!({"VectorVelocity":{"$vector3":[{"$number":"inf"},0.,0.]}}));
        assert_eq!(scene.loads(&store.view(),"box",[2.;3]).err(),Some("linear_drive_property_unavailable"));
        edit(&mut store,12,json!({"ForceLimitMode":1,"VectorVelocity":{"$vector3":[3.,4.,0.]},
            "MaxAxesForce":{"$vector3":[480.,{"$number":"-inf"},0.]}}));
        advance(&store.view(),[0.,0.,7.],0.,[1.,0.,7.]);
        edit(&mut store,13,json!({"VelocityConstraintMode":1,
            "MaxPlanarAxesForce":{"$vector2":[{"$number":"-inf"},960.]}}));
        advance(&store.view(),[0.,3.,0.],120.,[0.,2.5,-2.]);
    }

    #[test]
    fn owned_angular_velocity_caps_total_torque_and_tracks_reference_spin() {
        let parents = HashMap::from([("Part".into(),"BasePart".into()),
            ("AngularVelocity".into(),"Constraint".into())]);
        let mut store = created(json!([
            {"id":"ws","class_name":"Workspace","properties":{}},
            {"id":"box","class_name":"Part","parent":"ws","properties":{"Mass":2.}},
            {"id":"a","class_name":"Attachment","parent":"box","properties":{"CFrame":{
                "position":[0,0,0],"rotation":[0,-1,0,1,0,0,0,0,1]}}},
            {"id":"base","class_name":"Part","parent":"ws","properties":{
                "AssemblyAngularVelocity":{"$vector3":[0.,0.,2.]},
                "CFrame":{"position":[0,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}}},
            {"id":"b","class_name":"Attachment","parent":"base","received_creation_complete":true,"properties":{}},
            {"id":"drive","class_name":"AngularVelocity","parent":"ws","received_creation_complete":true,
                "properties":{"Attachment0":{"$ref":"a"},"MaxTorque":320.,"AngularVelocity":{"$vector3":[3.,4.,0.]}}}
        ]));
        let scene = Scene::build(&store.view(),&parents);
        let advance = |view: &WorldView, angular| {
            let size = [2.;3];
            let loads = scene.loads(view,"box",size)?;
            let frame = PartFrame { id:1, position:[0.;3], rotation:rove_client_core::physics::IDENTITY_ROTATION,
                linear:[0.;3], angular };
            dynamics::step_traced(&frame,size,1./240.,0.,&loads,&[],&mut |_,_,_| {})
        };
        let edit = |store: &mut WorldStore, seq, fields: Value| {
            store.apply_delta(&json!({"version":1,"delta":true,"sequence":seq,"actions":[
                {"kind":"set","sequence":seq,"id":"drive","fields":fields}
            ]})).unwrap();
        };
        let cap = advance(&store.view(),[0.;3]).unwrap();
        assert!((cap.angular[0]-0.6).abs()<1e-9 && (cap.angular[1]-0.8).abs()<1e-9,"{cap:?}");
        edit(&mut store,7,json!({"RelativeTo":0,"MaxTorque":{"$number":"inf"}}));
        let local = advance(&store.view(),[0.;3]).unwrap();
        assert!((local.angular[0]+4.).abs()<1e-9 && (local.angular[1]-3.).abs()<1e-9,"{local:?}");
        edit(&mut store,8,json!({"RelativeTo":1,"Attachment1":{"$ref":"b"},"AngularVelocity":{"$vector3":[0.,0.,1.]}}));
        let relative = advance(&store.view(),[0.;3]).unwrap();
        assert!((relative.angular[2]-3.).abs()<1e-9,"{relative:?}");
        edit(&mut store,9,json!({"RelativeTo":2,"AngularVelocity":{"$vector3":[0.,0.,0.]}}));
        let brake = advance(&store.view(),[0.,0.,4.]).unwrap();
        assert!(brake.angular[2].abs()<1e-9,"{brake:?}");
        edit(&mut store,10,json!({"RelativeTo":1,"ReactionTorqueEnabled":true}));
        assert_eq!(advance(&store.view(),[0.;3]).unwrap_err(),"angular_reaction_requires_coupled_body");
        edit(&mut store,11,json!({"RelativeTo":2,"AngularVelocity":{"$vector3":[0.,0.,1.]},"MaxTorque":640.}));
        store.apply_delta(&json!({"version":1,"delta":true,"sequence":12,"actions":[
            {"kind":"create","sequence":12,"node":{"id":"opposed","parent":"box","class_name":"AngularVelocity",
                "received_creation_complete":true,"properties":{"Attachment0":{"$ref":"a"},"MaxTorque":640.,
                    "AngularVelocity":{"$vector3":[0.,0.,-1.]}}}}
        ]})).unwrap();
        let view = store.view();
        let loads = Scene::build(&view,&parents).loads(&view,"box",[2.;3]).unwrap();
        let frame = PartFrame { id:1, position:[0.;3], rotation:rove_client_core::physics::IDENTITY_ROTATION,
            linear:[0.;3], angular:[0.;3] };
        let opposed = dynamics::step_traced(&frame,[2.;3],1./240.,0.,&loads,&[],&mut |_,_,_| {}).unwrap();
        assert_eq!(opposed.angular,[0.;3]);

        // The reference spins around Z, taking its local X direction
        // to world Y. Its own angular velocity remains additive.
        let rate = std::f64::consts::TAU;
        store.apply_delta(&json!({"version":1,"delta":true,"sequence":14,"actions":[
            {"kind":"set","sequence":13,"id":"opposed","fields":{"Enabled":false}},
            {"kind":"set","sequence":14,"id":"base","fields":{"AssemblyAngularVelocity":{"$vector3":[0,0,rate]}}}
        ]})).unwrap();
        edit(&mut store,15,json!({"RelativeTo":1,"ReactionTorqueEnabled":false,
            "AngularVelocity":{"$vector3":[2,0,0]},"MaxTorque":1e6}));
        let run = |view:&WorldView| {
            let loads = Scene::build(view,&parents).loads(view,"box",[2.;3]).unwrap();
            dynamics::step_traced(&frame,[2.;3],0.25,0.,&loads,&[],&mut |_,_,_| {}).unwrap().angular
        };
        let turned = run(&store.view());
        for (got,want) in turned.into_iter().zip([0.,2.,rate]) {
            assert!((got-want).abs()<1e-3,"{turned:?}");
        }
        edit(&mut store,16,json!({"MaxTorque":4.}));
        let limited = run(&store.view());
        let speed = limited.iter().map(|v|v*v).sum::<f64>().sqrt();
        assert!(speed<=0.750001 && limited[1]>0.1,"{limited:?}");
    }

    #[test]
    fn owned_turning_reference_integrates_vector_force_and_torque() {
        let parents = HashMap::from([("Part".into(),"BasePart".into()),
            ("VectorForce".into(),"Constraint".into()),("Torque".into(),"Constraint".into())]);
        let rate = std::f64::consts::TAU;
        let mut store = created(json!([
            {"id":"ws","class_name":"Workspace","properties":{}},
            {"id":"box","class_name":"Part","parent":"ws","properties":{"Mass":2.}},
            {"id":"a","class_name":"Attachment","parent":"box","received_creation_complete":true,"properties":{}},
            {"id":"base","class_name":"Part","parent":"ws","properties":{"Anchored":true,
                "AssemblyAngularVelocity":{"$vector3":[0,0,rate]},"CFrame":{"position":[0,0,0],"rotation_id":2}}},
            {"id":"b","class_name":"Attachment","parent":"base","received_creation_complete":true,"properties":{}},
            {"id":"push","class_name":"VectorForce","parent":"ws","received_creation_complete":true,
                "properties":{"Attachment0":{"$ref":"a"},"Attachment1":{"$ref":"b"},"RelativeTo":1,
                    "ApplyAtCenterOfMass":true,"Force":{"$vector3":[8,0,2]}}},
            {"id":"turn","class_name":"Torque","parent":"ws","received_creation_complete":true,
                "properties":{"Attachment0":{"$ref":"a"},"Attachment1":{"$ref":"b"},"RelativeTo":1,
                    "Torque":{"$vector3":[4,0,0]}}}
        ]));
        let scene = Scene::build(&store.view(),&parents);
        for (seq,sign) in [(8,1.),(9,-1.)] {
            store.apply_delta(&json!({"version":1,"delta":true,"sequence":seq,"actions":[
                {"kind":"set","sequence":seq,"id":"base","fields":{"RotVelocity":{"$vector3":[0,0,sign*rate]}}}
            ]})).unwrap();
            let loads = scene.loads(&store.view(),"box",[2.;3]).unwrap();
            let start = PartFrame { id:1, position:[0.;3], rotation:rove_client_core::physics::IDENTITY_ROTATION,
                linear:[0.;3], angular:[0.;3] };
            let out = dynamics::step_traced(&start,[2.;3],0.25,0.,&loads,&[],&mut |_,_,_| {}).unwrap();
            // A quarter turn integrates cos and sin to equal magnitudes.
            for (i,k) in [1.,sign,0.].into_iter().enumerate() {
                let expected = if i==2 {0.25} else {4.*k/rate};
                assert!((out.linear[i]-expected).abs()<1e-7,"{out:?}");
                assert!((out.angular[i]-3.*k/rate).abs()<1e-5,"{out:?}");
            }
        }
    }

    #[test]
    fn owned_attachment_forces_follow_endpoints_and_recompute_world_torque() {
        let parents = HashMap::from([("Part".into(),"BasePart".into()),
            ("VectorForce".into(),"Constraint".into()), ("Torque".into(),"Constraint".into())]);
        let mut store = created(json!([
            {"id":"ws","class_name":"Workspace","properties":{}},
            {"id":"box","class_name":"Part","parent":"ws","properties":{"Mass":2.,
                "CFrame":{"position":[0,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}}},
            {"id":"other","class_name":"Part","parent":"ws","properties":{"Mass":2.}},
            {"id":"a","class_name":"Attachment","parent":"box","properties":{"CFrame":{
                "position":[1,0,0],"rotation":[0,-1,0,1,0,0,0,0,1]}}},
            {"id":"b","class_name":"Attachment","parent":"other","received_creation_complete":true,"properties":{}},
            {"id":"push","class_name":"VectorForce","parent":"other","received_creation_complete":true,
                "properties":{"Attachment0":{"$ref":"a"},"Force":{"$vector3":[8,0,0]}}},
            {"id":"twist","class_name":"Torque","parent":"ws","received_creation_complete":true,
                "properties":{"Attachment0":{"$ref":"a"},"RelativeTo":2,"Torque":{"$vector3":[0,0,-8]}}}
        ]));
        let mut sim = Simulation::default();
        let advance = |sim: &mut Simulation, view: &WorldView, id: &str| {
            sim.refresh_scene(view,&parents);
            let size = [2.;3];
            let loads = sim.scene.loads(view,id,size).unwrap();
            let frame = PartFrame { id:1, position:[0.;3], rotation:rove_client_core::physics::IDENTITY_ROTATION,
                linear:[0.;3], angular:[0.;3] };
            dynamics::step_traced(&frame,size,0.1,0.,&loads,&[],&mut |_,_,_| {}).unwrap()
        };
        let owner = OwnedPartPoses::default();
        owner.ensure_topology(&store.view(),&parents);
        assert!(!owner.topology.borrow().connected.contains("box"));
        let first = advance(&mut sim,&store.view(),"box");
        assert!((first.linear[1]-0.4).abs()<1e-9 && first.angular[2].abs()<1e-9,"{first:?}");
        assert_eq!(advance(&mut sim,&store.view(),"other").linear,[0.;3]);
        let edit = |sim: &mut Simulation, store: &mut WorldStore, seq, id: &str, fields: Value| {
            let actions = json!([{"kind":"set","sequence":seq,"id":id,"fields":fields}]);
            sim.note_scene_actions(actions.as_array().unwrap());
            store.apply_delta(&json!({"version":1,"delta":true,"sequence":seq,"actions":actions})).unwrap();
        };
        edit(&mut sim,&mut store,8,"push",json!({"ApplyAtCenterOfMass":true,"RelativeTo":2}));
        let center = advance(&mut sim,&store.view(),"box");
        assert!((center.linear[0]-0.4).abs()<1e-9 && (center.angular[2]+0.6).abs()<1e-9,"{center:?}");
        edit(&mut sim,&mut store,9,"push",json!({"Attachment0":{"$ref":"b"},"RelativeTo":1,"Attachment1":{"$ref":"a"}}));
        assert_eq!(advance(&mut sim,&store.view(),"box").linear,[0.;3]);
        let referenced = advance(&mut sim,&store.view(),"other");
        assert!((referenced.linear[1]-0.4).abs()<1e-9, "{referenced:?}");
        edit(&mut sim,&mut store,10,"push",json!({"RelativeTo":0}));
        assert!((advance(&mut sim,&store.view(),"other").linear[0]-0.4).abs()<1e-9);
        edit(&mut sim,&mut store,11,"push",json!({"Enabled":false}));
        assert_eq!(advance(&mut sim,&store.view(),"other").linear,[0.;3]);
        edit(&mut sim,&mut store,12,"twist",json!({"Enabled":false}));
        edit(&mut sim,&mut store,13,"push",json!({"Enabled":true,"Attachment0":{"$ref":"a"},
            "ApplyAtCenterOfMass":false,"RelativeTo":{"$enum":{"type":"ActuatorRelativeTo","value":2}},
            "Force":{"$vector3":[0,80,0]}}));
        let turned = advance(&mut sim,&store.view(),"box");
        // Fixed world force, rotating arm. Torque falls as the arm turns toward Y.
        assert!(turned.angular[2]>5.7 && turned.angular[2]<5.99, "{turned:?}");
        assert!((turned.linear[1]-4.).abs()<1e-9 && turned.linear[0].abs()<1e-9);
        let actions = json!([
            {"kind":"create","sequence":14,"node":{"id":"folder","class_name":"Folder","parent":"box","properties":{}}},
            {"kind":"set","sequence":15,"id":"a","fields":{"Parent":{"$ref":"folder"}}}
        ]);
        sim.note_scene_actions(actions.as_array().unwrap());
        store.apply_delta(&json!({"version":1,"delta":true,"sequence":15,"actions":actions})).unwrap();
        assert_eq!(advance(&mut sim,&store.view(),"box").linear,turned.linear);
        edit(&mut sim,&mut store,16,"folder",json!({"Parent":{"$ref":"other"}}));
        assert_eq!(advance(&mut sim,&store.view(),"box").linear,[0.;3]);
        assert_eq!(advance(&mut sim,&store.view(),"other").linear,turned.linear);
    }

    #[test]
    fn inactive_body_movers_do_not_override_free_flight_or_require_missing_targets() {
        let frame = PartFrame { id:1, position:[0.;3], rotation:rove_client_core::physics::IDENTITY_ROTATION,
            linear:[1.,2.,0.], angular:[0.,0.,1.] };
        for (class,props) in [
            ("RocketPropulsion",json!({})),
            ("RocketPropulsion",json!({"Active":false,"Target":{"$ref":"missing"}})),
            ("RocketPropulsion",json!({"Active":true,"MaxThrust":0,"CartoonFactor":0})),
            ("RocketPropulsion",json!({"Active":true,"MaxThrust":0,"MaxTorque":{"$vector3":[0,0,0]}})),
            ("BodyVelocity",json!({"P":0,"Velocity":{"$vector3":[20,20,20]},"MaxForce":{"$vector3":[500,500,500]}})),
            ("BodyVelocity",json!({"MaxForce":{"$vector3":[0,0,0]}})),
            ("BodyPosition",json!({"P":0,"D":0})),
            ("BodyGyro",json!({"MaxTorque":{"$vector3":[0,0,0]}})),
            ("BodyAngularVelocity",json!({"P":0})),
            ("BodyThrust",json!({"Force":{"$vector3":[0,0,0]}})),
        ] {
            let parents = HashMap::from([("Part".into(),"BasePart".into()),(class.into(),"BodyMover".into())]);
            let store = created(json!([
                {"id":"box","class_name":"Part","properties":{"Mass":2.}},
                {"id":"motor","parent":"box","class_name":class,"properties":props}
            ]));
            let scene = Scene::build(&store.view(),&parents);
            let loads = scene.loads(&store.view(),"box",[2.;3]).unwrap_or_else(|e|panic!("{class}: {e}"));
            let out = dynamics::step_traced(&frame,[2.;3],1./240.,120.,&loads,&[],&mut |_,_,_| {}).unwrap();
            assert_eq!(out.linear,[1.,1.5,0.],"{class}");
            assert!(loads.servo.is_none() && loads.angular.is_none(),"{class}");
        }
    }

    #[test]
    fn rocket_abort_restores_other_forces_in_a_cached_scene() {
        let parents = HashMap::from([("Part".into(),"BasePart".into()),
            ("RocketPropulsion".into(),"BodyMover".into()),("BodyForce".into(),"BodyMover".into())]);
        let mut store = created(json!([
            {"id":"box","class_name":"Part","properties":{"Mass":2.}},
            {"id":"rocket","parent":"box","class_name":"RocketPropulsion",
                "properties":{"Active":false,"MaxThrust":0,"TargetOffset":{"$vector3":[20,0,0]},
                    "MaxTorque":{"$vector3":[100,100,0]}}},
            {"id":"lift","parent":"box","class_name":"BodyForce","properties":{"Force":{"$vector3":[0,240,0]}}}
        ]));
        let scene = Scene::build(&store.view(),&parents);
        let frame = PartFrame { id:1, position:[0.;3], rotation:rove_client_core::physics::IDENTITY_ROTATION,
            linear:[0.;3], angular:[0.;3] };
        for (seq,active) in [(4,false),(5,true),(6,false)] {
            store.apply_delta(&json!({"version":1,"delta":true,"sequence":seq,"actions":[
                {"kind":"set","sequence":seq,"id":"rocket","fields":{"Active":active}}
            ]})).unwrap();
            let loads = scene.loads(&store.view(),"box",[2.;3]);
            let out = dynamics::step_traced(&frame,[2.;3],1./240.,120.,&loads.unwrap(),&[],&mut |_,_,_| {}).unwrap();
            assert_eq!(out.linear,[0.;3]);
            if active {
                assert!(out.angular[1] < 0. && out.angular[1] >= -0.312501, "{out:?}");
            } else {
                assert_eq!(out.angular,[0.;3]);
            }
        }
    }

    #[test]
    fn rocket_tracks_moving_target_with_world_offset_and_limited_thrust() {
        let parents = HashMap::from([("Part".into(),"BasePart".into()),
            ("RocketPropulsion".into(),"BodyMover".into())]);
        let store = created(json!([
            {"id":"box","class_name":"Part","properties":{"Mass":2.}},
            {"id":"goal","class_name":"Part","properties":{"Anchored":false,
                "CFrame":{"$cframe":{"position":[5,0,0],"rotation":[0,0,1,0,1,0,-1,0,0]}},
                "AssemblyLinearVelocity":{"$vector3":[0,100,0]}}},
            {"id":"rocket","parent":"box","class_name":"RocketPropulsion","properties":{
                "Active":true,"Target":{"$ref":"goal"},"TargetOffset":{"$vector3":[5,0,0]},
                "MaxThrust":480,"MaxSpeed":12,"ThrustD":0,"CartoonFactor":0}}
        ]));
        let scene = Scene::build(&store.view(),&parents);
        let loads = scene.loads(&store.view(),"box",[2.;3]).unwrap();
        let frame = PartFrame { id:1, position:[0.;3], rotation:rove_client_core::physics::IDENTITY_ROTATION,
            linear:[0.;3], angular:[0.;3] };
        let step = |dt| dynamics::step_traced(&frame,[2.;3],dt,0.,&loads,&[],&mut |_,_,_| {}).unwrap();
        let first = step(1./240.);
        assert_eq!(first.linear,[1.,0.,0.]);
        let later = step(0.1);
        assert!(later.linear[0]>7. && later.linear[1]>7. && later.linear[2]==0.,"{later:?}");
        assert!((later.linear[0].hypot(later.linear[1])-12.).abs()<1e-7);
        assert_eq!(later.angular,[0.;3]);
    }

    #[test]
    fn damping_only_movers_brake_without_targets_until_gain_returns() {
        let parents = HashMap::from([("Part".into(),"BasePart".into()),
            ("BodyPosition".into(),"BodyMover".into()),("BodyGyro".into(),"BodyMover".into())]);
        let mut store = created(json!([
            {"id":"box","class_name":"Part","properties":{"Mass":2.}},
            {"id":"spring","parent":"box","class_name":"BodyPosition",
                "properties":{"P":0,"D":480,"MaxForce":{"$vector3":[1000,1000,1000]}}},
            {"id":"gyro","parent":"box","class_name":"BodyGyro",
                "properties":{"P":0,"D":320,"MaxTorque":{"$vector3":[1000,1000,1000]}}}
        ]));
        let scene = Scene::build(&store.view(),&parents);
        let loads = scene.loads(&store.view(),"box",[2.;3]).unwrap();
        let frame = PartFrame { id:1, position:[10.;3], rotation:rove_client_core::physics::IDENTITY_ROTATION,
            linear:[2.,0.,0.], angular:[0.,0.,2.] };
        let out = dynamics::step_traced(&frame,[2.;3],1./240.,0.,&loads,&[],&mut |_,_,_| {}).unwrap();
        assert!((out.linear[0]-1.).abs()<1e-8 && (out.angular[2]-1.).abs()<1e-8,"{out:?}");
        for (seq,id,error) in [(4,"gyro","invalid_angular_drive"),(5,"spring","position_servo_property_unavailable")] {
            store.apply_delta(&json!({"version":1,"delta":true,"sequence":seq,"actions":[
                {"kind":"set","sequence":seq,"id":id,"fields":{"P":100}}
            ]})).unwrap();
            assert_eq!(scene.loads(&store.view(),"box",[2.;3]).err(),Some(error));
        }
    }

    #[test]
    fn owned_linear_motors_balance_and_share_force_with_springs_in_either_order() {
        let parents = HashMap::from([("Part".into(),"BasePart".into()),
            ("BodyVelocity".into(),"BodyMover".into()), ("BodyPosition".into(),"BodyMover".into())]);
        for reverse in [false,true] {
            let mut nodes = json!([
                {"id":"box","class_name":"Part","properties":{"Mass":2.}},
                {"id":"left","parent":"box","class_name":"BodyVelocity","received_creation_complete":true,
                    "properties":{"Velocity":{"$vector3":[-1.,0.,0.]},"MaxForce":{"$vector3":[960.,0.,0.]}}},
                {"id":"right","parent":"box","class_name":"BodyVelocity","received_creation_complete":true,
                    "properties":{"Velocity":{"$vector3":[1.,1.,0.]},"MaxForce":{"$vector3":[960.,300.,0.]}}},
                {"id":"spring","parent":"box","class_name":"BodyPosition","properties":{
                    "Position":{"$vector3":[0.,0.,0.]},"P":0.,"D":480.,"MaxForce":{"$vector3":[0.,1000.,0.]}}}
            ]);
            if reverse { nodes.as_array_mut().unwrap().swap(1,2); }
            let mut store = created(nodes);
            let scene = Scene::build(&store.view(),&parents);
            let frame = PartFrame { id:1, position:[0.;3], rotation:rove_client_core::physics::IDENTITY_ROTATION,
                linear:[0.;3], angular:[0.;3] };
            let advance = |view: &WorldView| {
                let loads = scene.loads(view,"box",[2.;3]).unwrap();
                dynamics::step_traced(&frame,[2.;3],1./240.,30.,&loads,&[],&mut |_,_,_| {}).unwrap()
            };
            let first = advance(&store.view());
            // 480*v = 300 - 60 - 480*v. X motors oppose one another.
            assert!(first.linear[0].abs()<1e-9 && (first.linear[1]-0.25).abs()<1e-9,"{first:?}");
            store.apply_delta(&json!({"version":1,"delta":true,"sequence":5,"actions":[
                {"kind":"set","sequence":5,"id":"right","fields":{"MaxForce":{"$vector3":[240.,2000.,0.]}}}
            ]})).unwrap();
            let next = advance(&store.view());
            assert!((next.linear[0]+1.).abs()<1e-9 && (next.linear[1]-1.).abs()<1e-9,"{next:?}");
            store.apply_delta(&json!({"version":1,"delta":true,"sequence":8,"actions":[
                {"kind":"set","sequence":6,"id":"left","fields":{"MaxForce":{"$vector3":[{"$number":"inf"},0.,0.]}}},
                {"kind":"set","sequence":7,"id":"right","fields":{"MaxForce":{"$vector3":[{"$number":"inf"},300.,0.]}}},
                {"kind":"set","sequence":8,"id":"spring","fields":{"MaxForce":{"$vector3":[0.,{"$number":"inf"},0.]}}}
            ]})).unwrap();
            let balanced = advance(&store.view());
            assert!(balanced.linear[0].abs()<1e-9 && (balanced.linear[1]-0.25).abs()<1e-9,"{balanced:?}");
            store.apply_delta(&json!({"version":1,"delta":true,"sequence":9,"actions":[
                {"kind":"set","sequence":9,"id":"left","fields":{"MaxForce":{"$vector3":[960.,0.,0.]}}}
            ]})).unwrap();
            assert_eq!(advance(&store.view()).linear[0],1.);
        }
    }

    #[test]
    fn owned_opposed_motors_balance_then_move_under_a_torque_cap_in_either_order() {
        let parents = HashMap::from([("Part".into(),"BasePart".into()),
            ("BodyAngularVelocity".into(),"BodyMover".into()), ("BodyGyro".into(),"BodyMover".into())]);
        for reverse in [false,true] {
            let mut nodes = json!([
                {"id":"box","class_name":"Part","properties":{"Mass":2.}},
                {"id":"spin","parent":"box","class_name":"BodyAngularVelocity",
                    "properties":{"AngularVelocity":{"$vector3":[0.,0.,1.]},"P":320.,
                        "MaxTorque":{"$vector3":[0.,0.,640.]}}},
                {"id":"brake","parent":"box","class_name":"BodyGyro",
                    "properties":{"P":320.,"D":320.,"MaxTorque":{"$vector3":[0.,0.,640.]},
                        "CFrame":{"$cframe":{"position":[0,0,0],"rotation":[
                            0.5403023058681398,0.8414709848078965,0.,
                            -0.8414709848078965,0.5403023058681398,0.,0.,0.,1.]}}}}
            ]);
            if reverse { nodes.as_array_mut().unwrap().swap(1,2); }
            let mut store = created(nodes);
            let scene = Scene::build(&store.view(),&parents);
            let advance = |view: &WorldView| {
                let size = [2.;3];
                let loads = scene.loads(view,"box",size).unwrap();
                let frame = PartFrame { id:1, position:[0.;3],
                    rotation:rove_client_core::physics::IDENTITY_ROTATION,
                    linear:[0.;3], angular:[0.;3] };
                dynamics::step_traced(&frame,size,1./240.,0.,&loads,&[],&mut |_,_,_| {}).unwrap()
            };
            let balanced = advance(&store.view());
            assert!(balanced.angular[2].abs()<1e-8, "{balanced:?}");
            store.apply_delta(&json!({"version":1,"delta":true,"sequence":4,"actions":[
                {"kind":"set","sequence":4,"id":"brake","fields":{"MaxTorque":{"$vector3":[0.,0.,64.]}}}
            ]})).unwrap();
            let capped = advance(&store.view());
            // 320*w = 320*(1-w) - 64.
            assert!((capped.angular[2]-0.4).abs()<1e-8, "{capped:?}");
            store.apply_delta(&json!({"version":1,"delta":true,"sequence":6,"actions":[
                {"kind":"set","sequence":5,"id":"spin","fields":{"MaxTorque":{"$vector3":[0.,0.,{"$number":"inf"}]}}},
                {"kind":"set","sequence":6,"id":"brake","fields":{"MaxTorque":{"$vector3":[0.,0.,{"$number":"inf"}]}}}
            ]})).unwrap();
            assert!(advance(&store.view()).angular[2].abs()<1e-8);
        }
    }

    #[test]
    fn owned_angular_drives_respect_world_caps_inertia_and_gyro_half_turn() {
        let parents = HashMap::from([("Part".into(),"BasePart".into()),
            ("BodyAngularVelocity".into(),"BodyMover".into()), ("BodyGyro".into(),"BodyMover".into())]);
        let advance = |class: &str, properties: Value, size, rotation| {
            let store = created(json!([
                {"id":"box","class_name":"Part","properties":{"Mass":2.}},
                {"id":"motor","class_name":class,"parent":"box",
                    "received_creation_complete":true,"properties":properties}
            ]));
            let view = store.view();
            let loads = Scene::build(&view,&parents).loads(&view,"box",size).unwrap();
            let frame = PartFrame { id:1, position:[0.;3], rotation, linear:[0.;3], angular:[0.;3] };
            dynamics::step_traced(&frame,size,1./240.,0.,&loads,&[],&mut |_,_,_| {}).unwrap()
        };
        let quarter = [0.,-1.,0.,1.,0.,0.,0.,0.,1.];
        // Local Y aligns with world X. Its inertia is 2*(4²+2²)/12.
        let spin = advance("BodyAngularVelocity",json!({"AngularVelocity":{"$vector3":[5.,6.,7.]},
            "MaxTorque":{"$vector3":[80.,0.,0.]}}),[4.,2.,2.],quarter);
        assert!((spin.angular[0]-0.1).abs()<1e-9 && spin.angular[1]==0., "{spin:?}");
        let default_spin = advance("BodyAngularVelocity",json!({"P":320.}),[2.;3],quarter);
        assert!((default_spin.angular[1]-1.).abs()<1e-9, "{default_spin:?}");
        let gyro = advance("BodyGyro",json!({"MaxTorque":{"$vector3":[0.,0.,64.]}}),
            [2.;3],[-1.,0.,0.,0.,-1.,0.,0.,0.,1.]);
        assert!((gyro.angular[2].abs()-0.2).abs()<1e-9, "{gyro:?}");
        let disabled = advance("BodyGyro",json!({"P":0.}),[2.;3],quarter);
        assert_eq!(disabled.angular,[0.;3]);
    }

    #[test]
    fn owned_thrust_rotates_with_box_and_opposed_pair_applies_pure_torque() {
        let parents = HashMap::from([("Part".into(),"BasePart".into()),
            ("BodyThrust".into(),"BodyMover".into())]);
        let mut store = created(json!([
            {"id":"box","class_name":"Part","properties":{"Mass":2.}},
            {"id":"a","class_name":"BodyThrust","parent":"box",
                "received_creation_complete":true,"properties":{"Force":{"$vector3":[8.,0.,0.]}}}
        ]));
        let size = [2.;3];
        let frame = PartFrame { id:1, position:[0.;3], rotation:[0.,-1.,0.,1.,0.,0.,0.,0.,1.],
            linear:[0.;3], angular:[0.;3] };
        let advance = |view: &WorldView| {
            let loads = Scene::build(view,&parents).loads(view,"box",size).unwrap();
            dynamics::step_traced(&frame,size,0.2,0.,&loads,&[],&mut |_,_,_| {}).unwrap()
        };
        let centered = advance(&store.view());
        assert!((centered.linear[1]-0.8).abs()<1e-9 && centered.linear[0].abs()<1e-9);
        assert_eq!(centered.angular,[0.;3]);
        store.apply_delta(&json!({"version":1,"delta":true,"sequence":4,"actions":[
            {"kind":"set","sequence":3,"id":"a","fields":{"Location":{"$vector3":[0.,1.,0.]}}},
            {"kind":"create","sequence":4,"node":{"id":"b","parent":"box","class_name":"BodyThrust",
                "properties":{"Force":{"$vector3":[-8.,0.,0.]},"Location":{"$vector3":[0.,-1.,0.]}}}}
        ]})).unwrap();
        let pair = advance(&store.view());
        assert_eq!(pair.linear,[0.;3]);
        // Torque -16, inertia 4/3: -12 rad/s² over 0.2 seconds.
        assert!((pair.angular[2]+2.4).abs()<1e-8, "{pair:?}");
        assert!((pair.rotation[0]-0.24_f64.sin()).abs()<1e-6, "{pair:?}");
    }

    #[test]
    fn owned_position_tracks_target_with_damping_force_limits_and_gravity() {
        let parents = HashMap::from([("Part".into(),"BasePart".into()),
            ("BodyPosition".into(),"BodyMover".into())]);
        let mut store = created(json!([
            {"id":"box","class_name":"Part","properties":{"Mass":2.}},
            {"id":"spring","class_name":"BodyPosition","parent":"box",
                "received_creation_complete":true,"properties":{}}
        ]));
        let scene = Scene::build(&store.view(),&parents);
        let frame = PartFrame { id:1, position:[0.,49.9,0.],
            rotation:rove_client_core::physics::IDENTITY_ROTATION,
            linear:[0.;3], angular:[0.;3] };
        let h = 1./240.;
        let advance = |view: &WorldView, dt| {
            let loads = scene.loads(view,"box",[1.;3]).unwrap();
            dynamics::step_traced(&frame,[1.;3],dt,10.,&loads,&[],&mut |_,_,_| {}).unwrap()
        };
        let first = advance(&store.view(),h);
        let expected = (10000.*0.1 - 2.*10.)*h / (2. + h*(1250. + 10000.*h));
        assert!((first.linear[1]-expected).abs()<1e-10, "{first:?}");
        store.apply_delta(&json!({"version":1,"delta":true,"sequence":3,"actions":[
            {"kind":"set","sequence":3,"id":"spring","fields":{
                "Position":{"$vector3":[100.,49.9,-100.]},"MaxForce":{"$vector3":[40.,0.,20.]}}}
        ]})).unwrap();
        let limited = advance(&store.view(),0.2);
        for (value, want) in limited.linear.into_iter().zip([4.,-2.,-2.]) {
            assert!((value-want).abs()<1e-9, "{limited:?}");
        }
    }

    fn unequal_pairs(distance:f64, speeds:[f64;2], dt:f64, check:impl Fn(i64,i64,&PartFrame,&PartFrame)) {
        let parents = HashMap::from([("Part".into(),"BasePart".into())]);
        for (first,second) in [(0,0),(1,1),(0,1),(2,1),(2,2)] {
            for reverse in [false,true] {
                let (a,b) = if reverse {("1:2","1:1")} else {("1:1","1:2")};
                let store = created(json!([
                    {"id":"ws","class_name":"Workspace","received_creation_complete":true,"properties":{"Gravity":0.}},
                    {"id":a,"class_name":"Part","parent":"ws","received_creation_complete":true,
                        "properties":{"Mass":2.,"Shape":first,"Size":{"$vector3":[2,2,2]},"NetworkOwnerV3":9,"CanCollide":true,
                        "CustomPhysicalProperties":{"$physical_properties":[1,0,1,1,1]}}},
                    {"id":b,"class_name":"Part","parent":"ws","received_creation_complete":true,
                        "properties":{"Mass":4.,"Shape":second,"Size":{"$vector3":[2,2,2]},"NetworkOwnerV3":9,"CanCollide":true,
                        "CustomPhysicalProperties":{"$physical_properties":[1,0,1,1,1]}}}
                ]));
                let view = store.view();
                let mut owner = OwnedPartPoses::default();
                for (id,x) in [(a,-distance/2.),(b,distance/2.)] {
                    owner.observe(&[json!({"kind":"OwnedPartCFrame","instance_id":id,"received_sequence":3,
                        "created_sequence":view.read_only_node(id).unwrap().created_sequence(),"received_owner":9,
                        "cframe":{"$cframe":{"position":[x,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}}})]);
                }
                owner.advance(&view,&parents,9,true,0.);
                owner.simulation.bodies.get_mut(a).unwrap().frame.linear[0]=speeds[0];
                owner.simulation.bodies.get_mut(b).unwrap().frame.linear[0]=speeds[1];
                let step = owner.advance(&view,&parents,9,true,dt);
                assert_eq!(step.parts.len(),2,"{:?}",owner.simulation.skipped);
                let p = &step.parts[reverse as usize];
                let q = &step.parts[!reverse as usize];
                check(first,second,p,q);
            }
        }
    }

    #[test]
    fn owned_moving_pairs_exchange_momentum_between_frames() {
        unequal_pairs(6.,[1200.,-600.],1./240.,|first,second,p,q| {
            assert!((p.linear[0]+1200.).abs()<1e-4 && (q.linear[0]-600.).abs()<1e-4,"{first} {second} {p:?} {q:?}");
            assert!((p.position[0]+8./3.).abs()<1e-5 && (q.position[0]-17./6.).abs()<1e-5,"{p:?} {q:?}");
        });
    }

    fn check_stack(grounded:bool, friction:f64, floor_mu:f64, belt:([f64;3],[f64;3]), speeds:[f64;3], check:impl Fn(f64,&[PartFrame])) {
        stack_scene(grounded,friction,floor_mu,belt,speeds,false,1,check);
    }

    fn stack_scene(grounded:bool, friction:f64, floor_mu:f64, belt:([f64;3],[f64;3]), speeds:[f64;3],
        tiled:bool, top_shape:i64, mut check:impl FnMut(f64,&[PartFrame])) {
        oriented_stack(grounded,friction,floor_mu,belt,speeds,tiled,top_shape,
            [1.,0.,0.,0.,1.,0.,0.,0.,1.],[2.;3],&mut check);
    }

    fn oriented_stack(grounded:bool, friction:f64, floor_mu:f64, belt:([f64;3],[f64;3]), speeds:[f64;3],
        tiled:bool, top_shape:i64, top_rot:[f64;9],top_size:[f64;3],mut check:impl FnMut(f64,&[PartFrame])) {
        let parents = HashMap::from([("Part".into(),"BasePart".into())]);
            let mut nodes = vec![json!({"id":"ws","class_name":"Workspace","received_creation_complete":true,
                "properties":{"Gravity":120.}})];
            if grounded {
                if tiled {
                    nodes.push(json!({"id":"wall","class_name":"Part","parent":"ws","received_creation_complete":true,
                        "properties":{"Anchored":true,"CanCollide":true,"Size":{"$vector3":[1,20,20]},
                        "CFrame":{"position":[-3,0,0],"rotation_id":2}}}));
                }
                for (id,z) in if tiled { vec![("west",-10),("east",10)] } else { vec![("floor",0)] } {
                let mut linear = belt.0;
                linear[0] += belt.1[1]*f64::from(z);
                nodes.push(json!({"id":id,"class_name":"Part","parent":"ws","received_creation_complete":true,
                    "properties":{"Anchored":true,"CanCollide":true,"Size":{"$vector3":[40,2,if tiled {20} else {40}]},
                        "CustomPhysicalProperties":{"$physical_properties":[1,floor_mu,0,1,1]},
                        "AssemblyLinearVelocity":{"$vector3":linear},
                        "AssemblyAngularVelocity":{"$vector3":belt.1},
                        "CFrame":{"position":[0,-1,z],"rotation_id":2}}}));
                }
            }
            let parts = [("1:1",5.),("1:2",3.),("1:3",1.)];
            for (id,_) in parts {
                let shape = if id=="1:1" { top_shape } else { 1 };
                let size = if id=="1:1" {top_size} else {[2.;3]};
                nodes.push(json!({"id":id,"class_name":"Part","parent":"ws","received_creation_complete":true,
                    "properties":{"Mass":1.,"Shape":shape,"Size":{"$vector3":size},"NetworkOwnerV3":9,
                        "CanCollide":true,"CustomPhysicalProperties":{"$physical_properties":[1,friction,0,if id=="1:3" {0} else {1},1]}}}));
            }
            let store = created(json!(nodes));
            let view = store.view();
            let mut owner = OwnedPartPoses::default();
            for (id,y) in parts {
                let rot = if id=="1:1" {top_rot} else {[1.,0.,0.,0.,1.,0.,0.,0.,1.]};
                owner.observe(&[json!({"kind":"OwnedPartCFrame","instance_id":id,"received_sequence":3,
                    "created_sequence":view.read_only_node(id).unwrap().created_sequence(),"received_owner":9,
                    "cframe":{"$cframe":{"position":[0,y,0],"rotation":rot}}})]);
            }
            owner.advance(&view,&parents,9,true,0.);
            for ((id,_),speed) in parts.into_iter().zip(speeds) {
                owner.simulation.bodies.get_mut(id).unwrap().frame.linear[0] = speed;
            }
            for frame in 1..=6 {
                let t = frame as f64/60.;
                let step = owner.advance(&view,&parents,9,true,t);
                assert_eq!(step.parts.len(),3,"{grounded} {top_shape} {top_rot:?} {frame} {:?}",owner.simulation.skipped);
                check(t,&step.parts);
                let fall = if grounded {0.} else {t};
                for (p,(_,y)) in step.parts.iter().zip(parts) {
                    assert!((p.position[1]-y+60.*fall*fall).abs()<1e-6
                        && (p.linear[1]+120.*fall).abs()<1e-6,"{grounded} {frame} {p:?}");
                }
            }
    }

    #[test]
    fn owned_stack_transmits_wind_pressure_to_conveyor_without_sinking() {
        stack_pressure_cases(None,false,0);
    }

    #[test]
    fn owned_stack_transmits_scripted_pressure_to_conveyor_without_sinking() {
        for class in ["BodyForce","BodyThrust","VectorForce"] {
            stack_pressure_cases(Some(class),false,0);
        }
    }

    #[test]
    fn owned_stack_transmits_ceiling_pressure_and_releases() {
        for force in [None,Some("BodyForce"),Some("BodyThrust"),Some("VectorForce")] {
            stack_pressure_cases(force,true,0);
        }
    }

    #[test]
    fn owned_stack_transmits_pressure_through_cylinder_caps() {
        for mask in 1..=7 {
            for ceiling in [false,true] {
                stack_pressure_cases(Some("BodyForce"),ceiling,mask);
            }
        }
    }

    fn stack_pressure_cases(force:Option<&str>,ceiling:bool,cylinders:u8) {
        let parents = HashMap::from([("Part".into(),"BasePart".into()),
            ("BodyForce".into(),"BodyMover".into()),("BodyThrust".into(),"BodyMover".into()),
            ("VectorForce".into(),"Constraint".into())]);
        for (gravity,wind_y) in [(0.,-10.),(120.,-10.),(120.,10.),(60.,10.),(40.,10.),(20.,10.)] {
            for exposed in ["1:1","1:2","1:3"] {
                let mut nodes = json!([
                    {"id":"ws","class_name":"Workspace","properties":{"Gravity":gravity,
                        "FluidForces":1,"AirDensity":0.5,"GlobalWind":{"$vector3":[0,wind_y,0]}}},
                    {"id":"floor","class_name":"Part","parent":"ws","received_creation_complete":true,
                        "properties":{"Anchored":true,"Size":{"$vector3":[40,2,40]},
                            "CustomPhysicalProperties":{"$physical_properties":[1,0.25,0,1,1]},
                            "AssemblyLinearVelocity":{"$vector3":[20,0,0]},
                            "CFrame":{"position":[0,-1,0],"rotation_id":2}}},
                    {"id":"1:1","class_name":"Part","parent":"ws","received_creation_complete":true,
                        "properties":{"Mass":1.,"Size":{"$vector3":[2,2,2]},"NetworkOwnerV3":9,
                            "EnableFluidForces":force.is_none() && exposed=="1:1","CustomPhysicalProperties":{"$physical_properties":[1,0,0,1,1]}}},
                    {"id":"1:2","class_name":"Part","parent":"ws","received_creation_complete":true,
                        "properties":{"Mass":1.,"Size":{"$vector3":[2,2,2]},"NetworkOwnerV3":9,
                            "EnableFluidForces":force.is_none() && exposed=="1:2","CustomPhysicalProperties":{"$physical_properties":[1,0,0,1,1]}}},
                    {"id":"1:3","class_name":"Part","parent":"ws","received_creation_complete":true,
                        "properties":{"Mass":1.,"Size":{"$vector3":[2,2,2]},"NetworkOwnerV3":9,
                            "EnableFluidForces":force.is_none() && exposed=="1:3","CustomPhysicalProperties":{"$physical_properties":[1,0,0,0,1]}}}
                ]);
                if ceiling {
                    nodes.as_array_mut().unwrap().push(json!({
                        "id":"ceiling","class_name":"Part","parent":"ws","received_creation_complete":true,
                        "properties":{"Anchored":true,"Size":{"$vector3":[40,2,40]},
                            "CustomPhysicalProperties":{"$physical_properties":[1,0.5,0,1,1]},
                            "AssemblyLinearVelocity":{"$vector3":[-20,0,0]},
                            "CFrame":{"position":[0,7,0],"rotation_id":2}}
                    }));
                }
                if let Some(class) = force {
                    nodes.as_array_mut().unwrap().extend([
                        json!({"id":"at","class_name":"Attachment","parent":exposed,"received_creation_complete":true,"properties":{}}),
                        json!({"id":"push","class_name":class,"parent":exposed,"received_creation_complete":true,
                            "properties":{"Force":{"$vector3":if class=="BodyThrust" {[10.*wind_y,0.,0.]} else {[0.,10.*wind_y,0.]}},
                                "Location":{"$vector3":[0,0,0]},
                                "Attachment0":{"$ref":"at"},"RelativeTo":2,"ApplyAtCenterOfMass":true}})
                    ]);
                }
                for i in 0..3 {
                    if cylinders & (1<<i)!=0 { nodes[2+i]["properties"]["Shape"] = json!(2); }
                }
                let mut store = created(nodes);
                let view = store.view();
                let mut owner = OwnedPartPoses::default();
                let stack = [("1:1",5.),("1:2",3.),("1:3",1.)];
                for (i,(id,y)) in stack.into_iter().enumerate() {
                    let rotation = if cylinders & (1<<i)!=0 || (id==exposed && force==Some("BodyThrust")) {
                        [0,-1,0,1,0,0,0,0,1]
                    } else { [1,0,0,0,1,0,0,0,1] };
                    owner.observe(&[json!({"kind":"OwnedPartCFrame","instance_id":id,"received_sequence":4,
                        "created_sequence":view.read_only_node(id).unwrap().created_sequence(),"received_owner":9,
                        "cframe":{"$cframe":{"position":[0,y,0],"rotation":rotation}}})]);
                }
                owner.advance(&view,&parents,9,true,0.);
                let dt = if force.is_some() {1./30.} else {1./240.};
                let step = owner.advance(&view,&parents,9,true,dt);
                assert_eq!(step.parts.len(),3,"{force:?} {gravity} {exposed} {:?}",owner.simulation.skipped);
                let y = stack.iter().find(|p|p.0==exposed).unwrap().1;
                let pressure = -10.*wind_y*if force.is_some() {1.} else {(-20f64.ln()*y/100000.).exp()};
                let lifted = stack.iter().position(|p|p.0==exposed).unwrap()+1;
                let rise = (-pressure/lifted as f64-gravity).max(0.);
                let speed = 0.25*(3.*gravity+pressure+rise*lifted as f64)*dt;
                let top_speed = if ceiling {-0.25*rise*lifted as f64*dt} else {0.};
                assert!((step.parts[0].linear[0]-top_speed).abs()<1e-7,
                    "{force:?} {gravity} {exposed} expected ceiling speed {top_speed}: {:?}",step.parts);
                assert!((step.parts[2].linear[0]-speed).abs()<1e-7,
                    "{force:?} {gravity} {exposed} expected {speed}: {:?}",step.parts);
                for (i,(part,(_,y))) in step.parts.iter().zip(stack).enumerate() {
                    let a = if !ceiling && i<lifted {rise} else {0.};
                    assert!((part.position[1]-y-0.5*a*dt*dt).abs()<1e-8 && (part.linear[1]-a*dt).abs()<1e-8,
                        "{force:?} {gravity} {exposed} expected acceleration {a}: {part:?}");
                }
                if ceiling && rise>0. && force==Some("BodyForce") {
                    // Remove the upward force in place. The unloaded ceiling
                    // must stop driving the top box on the very next step.
                    store.apply_delta(&json!({"version":1,"delta":true,"sequence":9,"actions":[
                        {"kind":"set","sequence":9,"id":"push","fields":{"Force":{"$vector3":[0,-100,0]}}}
                    ]})).unwrap();
                    let released = owner.advance(&store.view(),&parents,9,true,2.*dt);
                    assert_eq!(released.parts.len(),3,"{:?}",owner.simulation.skipped);
                    assert!((released.parts[0].linear[0]-top_speed).abs()<1e-7,"{:?}",released.parts);
                    assert!((released.parts[2].linear[0]-speed-0.25*(3.*gravity+100.)*dt).abs()<1e-7,
                        "{gravity} {exposed} {:?}",released.parts);
                }
            }
        }
    }

    #[test]
    fn owned_airborne_stack_shares_compression_but_not_tension() {
        check_compression_axis(1,0,0);
    }

    #[test]
    fn owned_round_pairs_share_centered_pushes_without_interpenetrating() {
        let parents = HashMap::from([("Part".into(),"BasePart".into()),("BodyForce".into(),"BodyMover".into())]);
        for shapes in [[0,0,0],[0,1,5],[5,0,5],[1,0,1],[5,5,5],[0,2,1]] {
          for (axis,force) in [(0,60.),(0,-60.),(1,60.),(1,-60.)] {
            let mut push = [0.;3];
            push[axis] = force;
            let mut nodes = vec![
                json!({"id":"ws","class_name":"Workspace","properties":{"Gravity":120.}}),
                json!({"id":"push","class_name":"BodyForce","parent":"1:1","received_creation_complete":true,
                    "properties":{"Force":{"$vector3":push}}})
            ];
            let ids = ["1:1","1:2","1:3"];
            for (i,id) in ids.iter().enumerate() {
                nodes.push(json!({"id":id,"class_name":"Part","parent":"ws","received_creation_complete":true,
                    "properties":{"Shape":shapes[i],"Mass":i+1,"Size":{"$vector3":[2,if shapes[i]==5 && axis==0 {6} else {2},2]},
                        "NetworkOwnerV3":9,"CustomPhysicalProperties":{"$physical_properties":[1,0.5,0,1,1]}}}));
            }
            let store = created(json!(nodes));
            let view = store.view();
            let mut owner = OwnedPartPoses::default();
            for (i,id) in ids.iter().enumerate() {
                let mut position = [0.;3];
                position[axis] = 2.*i as f64;
                owner.observe(&[json!({"kind":"OwnedPartCFrame","instance_id":id,"received_sequence":4,
                    "created_sequence":view.read_only_node(id).unwrap().created_sequence(),"received_owner":9,
                    "cframe":{"$cframe":{"position":position,"rotation":[1,0,0,0,1,0,0,0,1]}}})]);
            }
            owner.advance(&view,&parents,9,true,0.);
            for tick in 1..=4 {
                let t = tick as f64/60.;
                let step = owner.advance(&view,&parents,9,true,t);
                assert_eq!(step.parts.len(),3,"{shapes:?} {:?}",owner.simulation.skipped);
                for (i,p) in step.parts.iter().enumerate() {
                    let a = (if force>0. {10.} else if i==0 {force} else {0.})
                        - if axis==1 {120.} else {0.};
                    assert!((p.linear[axis]-a*t).abs()<1e-6,"{shapes:?} {t} {p:?}");
                    assert!((p.position[axis]-2.*i as f64-0.5*a*t*t).abs()<1e-6,"{shapes:?} {t} {p:?}");
                    assert!(p.angular.iter().all(|w| w.abs()<1e-6));
                }
            }
          }
        }
    }

    #[test]
    fn owned_moving_pairs_share_side_pressure_without_stalling() {
        check_compression_axis(0,2,0);
        check_compression_axis(2,0,0);
    }

    #[test]
    fn owned_moving_pairs_share_cap_friction_in_free_flight() {
        for mask in [1,2,4,7] {
            check_compression_axis(0,2,mask);
        }
    }

    fn check_compression_axis(axis:usize,slide:usize,cylinders:u8) {
        let parents = HashMap::from([("Part".into(),"BasePart".into()),("BodyForce".into(),"BodyMover".into())]);
        let stack = [("1:1",5.,1.),("1:2",3.,2.),("1:3",1.,3.)];
        for (k,(source,_,_)) in stack.iter().enumerate() {
            for force in [-60.,60.] {
                let mut push = [0.;3];
                push[axis] = force;
                let mut nodes = vec![
                    json!({"id":"ws","class_name":"Workspace","properties":{"Gravity":120.}}),
                    json!({"id":"push","class_name":"BodyForce","parent":source,"received_creation_complete":true,
                        "properties":{"Force":{"$vector3":push}}})
                ];
                for (i,(id,_,mass)) in stack.into_iter().enumerate() {
                    let shape = if cylinders & (1<<i)!=0 {2} else {1};
                    nodes.push(json!({"id":id,"class_name":"Part","parent":"ws","received_creation_complete":true,
                        "properties":{"Shape":shape,"Mass":mass,"Size":{"$vector3":[2,2,2]},"NetworkOwnerV3":9,
                            "CustomPhysicalProperties":{"$physical_properties":[1,0.5,0,1,1]}}}));
                }
                let store = created(json!(nodes));
                let view = store.view();
                let mut owner = OwnedPartPoses::default();
                for (id,y,_) in stack {
                    let mut position = [0.;3];
                    position[axis] = y;
                    owner.observe(&[json!({"kind":"OwnedPartCFrame","instance_id":id,"received_sequence":4,
                        "created_sequence":view.read_only_node(id).unwrap().created_sequence(),"received_owner":9,
                        "cframe":{"$cframe":{"position":position,"rotation":[1,0,0,0,1,0,0,0,1]}}})]);
                }
                owner.advance(&view,&parents,9,true,0.);
                // Downward pushes carry only boxes below; upward pushes carry only those above.
                owner.simulation.bodies.get_mut("1:1").unwrap().frame.linear[slide] = 4.;
                let carries = |i:usize| if force<0. { i>=k } else { i<=k };
                let mass:f64 = stack.iter().enumerate().filter(|(i,_)|carries(*i)).map(|(_,p)|p.2).sum();
                for tick in 1..=4 {
                    let t = tick as f64/60.;
                    let step = owner.advance(&view,&parents,9,true,t);
                    assert_eq!(step.parts.len(),3,"{source} {force} {:?}",owner.simulation.skipped);
                    for (i,(p,(_,y,_))) in step.parts.iter().zip(stack).enumerate() {
                        let a = if axis==1 {-120.} else {0.} + if carries(i) {force/mass} else {0.};
                        if axis!=1 { assert!((p.linear[1]+120.*t).abs()<1e-7,"{p:?}"); }
                        // Pressing the top down transfers 50 units of normal
                        // force, so friction shares 25 across the lower five mass units.
                        if k==0 && force<0. {
                            let vx = if i==0 {4.-25.*t} else {5.*t};
                            assert!((p.linear[slide]-vx).abs()<1e-7,"{t} expected {vx}: {p:?}");
                        } else if !carries(0) || k==0 {
                            assert!((p.linear[slide]-if i==0 {4.} else {0.}).abs()<1e-7,"{p:?}");
                        }
                        assert!((p.position[axis]-y-0.5*a*t*t).abs()<1e-7 && (p.linear[axis]-a*t).abs()<1e-7,
                            "{source} {force} {t} expected {a}: {p:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn owned_moving_pairs_share_floor_resistance_under_side_pressure() {
        let parents = HashMap::from([("Part".into(),"BasePart".into()),("BodyForce".into(),"BodyMover".into())]);
        for (push,wall,belt) in [(60.,None,0_f64),(120.,None,0.),(240.,None,0.),(240.,Some(6.),0.),
            (480.,Some(6.),0.),(240.,Some(-2.),0.),(240.,Some(6.),20.),(480.,Some(6.),-20.),
            (240.,Some(6.),0.1),(240.,Some(-2.),20.),(360.,Some(6.),20.),
            (360.,Some(6.),0.1),(360.,Some(6.),-0.1)] {
            // With a slow common translation, the two halves of a rotating
            // wall have opposite slip at their individual patch centers.
            let spin = if push==360. && belt.abs()<1. {8.*belt.signum()} else {0.};
            let mut nodes = vec![
                json!({"id":"ws","class_name":"Workspace","properties":{"Gravity":if belt==0. {120.} else {0.}}}),
                json!({"id":"floor","class_name":"Part","parent":"ws","received_creation_complete":true,
                    "properties":{"Anchored":true,"Size":{"$vector3":[40,2,40]},
                        "CustomPhysicalProperties":{"$physical_properties":[1,0.25,0,1,1]},
                        "CFrame":{"position":[0,-1,0],"rotation_id":2}}}),
                json!({"id":"push","class_name":"BodyForce","parent":"1:1","received_creation_complete":true,
                    "properties":{"Force":{"$vector3":[push,0,0]}}})
            ];
            if let Some(x) = wall {
                let tiles:&[(&str,f64,f64)] = if push==360. {
                    &[("lower",-4.5,10.),("upper",5.5,10.)]
                } else { &[("wall",1.,20.)] };
                for &(id,y,height) in tiles {
                    nodes.push(json!({"id":id,"class_name":"Part","parent":"ws","received_creation_complete":true,
                        "properties":{"Anchored":true,"Size":{"$vector3":[2,height,20]},
                            "AssemblyLinearVelocity":{"$vector3":[0,0,belt+spin*(y-1.)]},
                            "AssemblyAngularVelocity":{"$vector3":[spin,0,0]},
                            "CustomPhysicalProperties":{"$physical_properties":[1,0.25,0,1,1]},
                            "CFrame":{"position":[x,y,0],"rotation_id":2}}}));
                }
            }
            let row = [("1:1",0.,1.),("1:2",2.,2.),("1:3",4.,3.)];
            for (id,_,mass) in row {
                nodes.push(json!({"id":id,"class_name":"Part","parent":"ws","received_creation_complete":true,
                    "properties":{"Mass":mass,"Size":{"$vector3":[2,2,2]},"NetworkOwnerV3":9,
                        "CustomPhysicalProperties":{"$physical_properties":[1,0.25,0,1,1]}}}));
            }
            let store = created(json!(nodes));
            let view = store.view();
            let mut owner = OwnedPartPoses::default();
            for (id,x,_) in row {
                owner.observe(&[json!({"kind":"OwnedPartCFrame","instance_id":id,"received_sequence":4,
                    "created_sequence":view.read_only_node(id).unwrap().created_sequence(),"received_owner":9,
                    "cframe":{"$cframe":{"position":[x,1,0],"rotation":[1,0,0,0,1,0,0,0,1]}}})]);
            }
            owner.advance(&view,&parents,9,true,0.);
            let t = if spin==0. {1./30.} else {1./240.};
            let step = owner.advance(&view,&parents,9,true,t);
            assert_eq!(step.parts.len(),3,"{push} {:?}",owner.simulation.skipped);
            let a = if wall==Some(6.) {0.} else {(push/6_f64-if belt==0. {30.} else {0.}).max(0.)};
            let speed = if wall==Some(6.) {belt.clamp(-push*t/24.,push*t/24.)} else {0.};
            for (p,(_,x,_)) in step.parts.iter().zip(row) {
                assert!((p.linear[2]-speed).abs()<1e-7,"{push} {belt} expected {speed}: {:?}",step.parts);
                assert!((p.position[0]-x-0.5*a*t*t).abs()<1e-7 && (p.linear[0]-a*t).abs()<1e-7,
                    "{push} expected {a}: {p:?}");
            }
        }
    }

    #[test]
    fn owned_moving_pairs_stack_transmits_support_but_falls_freely() {
        for grounded in [true,false] { check_stack(grounded,0.,0.,Default::default(),[0.;3],|_,_| {}); }
    }

    #[test]
    fn owned_moving_pairs_stack_transfers_sliding_friction() {
        for grounded in [true,false] {
            check_stack(grounded,0.5,0.,Default::default(),[6.,0.,0.],|t,parts| {
                let transfer = if grounded { (60.*t).min(4.) } else { 0. };
                for (p,v) in parts.iter().zip([6.-transfer,transfer/2.,transfer/2.]) {
                    assert!((p.linear[0]-v).abs()<1e-6,"{grounded} {t} {p:?}");
                }
            });
        }
    }

    #[test]
    fn owned_rollers_transfer_transverse_spin_but_slide_along_the_axle() {
        for (shape,size,index) in [(2,[2.;3],0),(5,[2.,4.,2.],1)] {
            let inverse = scene::moments(size,shape)[index].recip();
            for (x,z) in [(1.,0.),(0.,1.),(0.6,0.8)] {
                let rot = if shape==2 {[x,0.,-z,0.,1.,0.,z,0.,x]}
                    else {[-z,x,0.,0.,0.,1.,x,z,0.]};
                oriented_stack(true,1.,0.,Default::default(),[1.,0.,0.],false,shape,rot,size,|t,parts| {
                    let p = &parts[0];
                    let turn = -inverse*z/(1.5+inverse);
                    assert!((p.angular[0]-x*turn).abs()<1e-5 && (p.angular[2]-z*turn).abs()<1e-5,
                        "{shape} {x} {z} {t} {parts:?}");
                    let base = &parts[1];
                    assert!((p.linear[0]+p.angular[2]-base.linear[0]).abs()<1e-5);
                    assert!((p.linear[2]-p.angular[0]-base.linear[2]).abs()<1e-5);
                    for k in [0,2] {
                        let total = parts.iter().map(|q|q.linear[k]).sum::<f64>();
                        assert!((total-if k==0 {1.} else {0.}).abs()<1e-6);
                    }
                });
            }
        }
    }

    #[test]
    fn owned_ball_rolls_to_match_a_moving_stack_without_losing_momentum() {
        for shape in [0,5] {
            for speed in [-6.,6.] {
                stack_scene(true,0.5,0.,Default::default(),[speed,0.,0.],false,shape,|t,parts| {
                    // Unit ball inertia 2/5; the two boxes move together.
                    // Relative contact speed falls by (1 + 5/2 + 1/2) per impulse.
                    let transfer = (60.*t).min(1.5)*speed.signum();
                    let ball = &parts[0];
                    assert!((ball.linear[0]-speed+transfer).abs()<1e-6,"{t}: {parts:?}");
                    assert!((ball.angular[2]+2.5*transfer).abs()<1e-6,"{t}: {parts:?}");
                    for p in &parts[1..] {
                        assert!((p.linear[0]-transfer/2.).abs()<1e-6,"{t}: {p:?}");
                    }
                    if t>=0.025 {
                        assert!((ball.linear[0]+ball.angular[2]-parts[1].linear[0]).abs()<1e-6);
                    }
                });
            }
        }
    }

    #[test]
    fn round_tops_load_the_floor_even_while_sliding_across_a_flat_support() {
        for shape in [0,2,5] {
            for tiled in [false,true] {
                stack_scene(true,0.,0.25,Default::default(),[3.,2.,2.],tiled,shape,|t,parts| {
                    for (p,v) in parts.iter().zip([3.,2.,(2.-90.*t).max(0.)]) {
                        assert!((p.linear[0]-v).abs()<1e-6,
                            "shape {shape}, tiled {tiled}, t={t}, expected {v}: {p:?}");
                    }
                });
            }
        }
    }

    #[test]
    fn owned_moving_pairs_floor_drag_includes_stack_weight() {
        for friction in [0.,0.8] {
            check_stack(true,friction,0.25,Default::default(),[2.;3],|t,parts| {
                for (i,p) in parts.iter().enumerate() {
                    let decel = if friction>0. {30.} else if i==2 {90.} else {0.};
                    let expected = (2.-decel*t).max(0.);
                    assert!((p.linear[0]-expected).abs()<1e-6,"{friction} {t} {expected} {p:?}");
                }
            });
        }
    }

    #[test]
    fn owned_bridge_shares_weight_by_clipped_support_area() {
        let parents = HashMap::from([("Part".into(),"BasePart".into()),("BodyForce".into(),"BodyMover".into())]);
        for (sign,lifting) in [(-1.,false),(1.,false),(-1.,true),(1.,true),(0.,false),(0.,true)] {
            // Equal-sized supports meet at z=0. A four-stud bridge covers
            // three studs on one and one on the other. Slide along the seam.
            // At zero offset use a ball touching both edges at one point.
            let mut parts = vec![("1:1",3.,sign),("1:2",1.,-2.),("1:3",1.,2.)];
            let mut nodes = vec![
                json!({"id":"ws","class_name":"Workspace","properties":{"Gravity":120.}}),
                json!({"id":"floor","class_name":"Part","parent":"ws","received_creation_complete":true,
                    "properties":{"Anchored":true,"Size":{"$vector3":[40,2,40]},
                        "CustomPhysicalProperties":{"$physical_properties":[1,0.25,0,1,1]},
                        "CFrame":{"position":[0,-1,0],"rotation_id":2}}})
            ];
            if lifting {
                // A second stack compresses in midair without touching the
                // bridge. Its normal impulses must not change either support.
                parts.extend([("1:4",7.,0.),("1:5",9.,0.)]);
                nodes.push(json!({"id":"lift","class_name":"BodyForce","parent":"1:4",
                    "received_creation_complete":true,"properties":{"Force":{"$vector3":[0,300,0]}}}));
            }
            for &(id,_,_) in &parts {
                let shape = if sign==0. && id=="1:1" {0} else {1};
                nodes.push(json!({"id":id,"class_name":"Part","parent":"ws","received_creation_complete":true,
                    "properties":{"Mass":1.,"Shape":shape,"Size":{"$vector3":[2,2,4]},"NetworkOwnerV3":9,
                        "CustomPhysicalProperties":{"$physical_properties":[1,0,0,if id=="1:1" {1} else {0},1]}}}));
            }
            let store = created(json!(nodes));
            let view = store.view();
            let mut owner = OwnedPartPoses::default();
            for &(id,y,z) in &parts {
                owner.observe(&[json!({"kind":"OwnedPartCFrame","instance_id":id,"received_sequence":view.sequence(),
                    "created_sequence":view.read_only_node(id).unwrap().created_sequence(),"received_owner":9,
                    "cframe":{"$cframe":{"position":[0,y,z],"rotation":[1,0,0,0,1,0,0,0,1]}}})]);
            }
            owner.advance(&view,&parents,9,true,0.);
            for body in owner.simulation.bodies.values_mut() { body.frame.linear[0]=2.; }
            let dt=1./240.;
            let step=owner.advance(&view,&parents,9,true,dt);
            assert_eq!(step.parts.len(),parts.len(),"{:?}",owner.simulation.skipped);
            for (p,(_,y,z)) in step.parts.iter().zip(parts) {
                if y>3. {
                    assert!((p.linear[1]-30.*dt).abs()<1e-7,"{p:?}");
                    continue;
                }
                let weight=if y>1. {0.} else if sign==0. {1.5} else if z*sign>0. {1.75} else {1.25};
                assert!((p.linear[0]-(2.-30.*weight*dt)).abs()<1e-7,"{sign} {p:?}");
                assert!((p.position[1]-y).abs()<1e-8);
            }
        }
    }

    #[test]
    fn owned_moving_pairs_wedge_bases_transfer_stack_weight() {
        for shape in [3,4] {
            stack_scene(true,0.,0.25,Default::default(),[2.;3],false,shape,|t,parts| {
                // Only the bottom box has floor friction, but it carries three masses.
                let speed = (2.-3.*120.*0.25*t).max(0.);
                assert!((parts[2].linear[0]-speed).abs()<1e-6,"{shape} {t} {parts:?}");
                for upper in &parts[..2] {
                    assert!((upper.linear[0]-2.).abs()<1e-6,"{shape} {t} {upper:?}");
                }
            });
        }
    }

    #[test]
    fn owned_stack_turntable_matches_across_tile_seam() {
        // Opposite patch velocities saturate separately if the stack solver
        // samples each tile independently, losing the common translation.
        for rate in [-8.,8.] {
            let belt=([2.,0.,0.],[0.,rate,0.]);
            let mut reference=Vec::new();
            stack_scene(true,0.8,0.25,belt,[0.;3],false,1,|_,parts| {
                reference.push(parts.iter().map(|p|p.linear).collect::<Vec<_>>());
            });
            assert!(reference[0][0][0]>0.);
            let mut frames=reference.into_iter();
            stack_scene(true,0.8,0.25,belt,[0.;3],true,1,|t,parts| {
                for (p,expected) in parts.iter().zip(frames.next().unwrap()) {
                    for k in 0..3 {
                        assert!((p.linear[k]-expected[k]).abs()<1e-6,"{rate} {t} {expected:?} {p:?}");
                    }
                }
            });
        }
    }

    #[test]
    fn owned_moving_pairs_tiled_conveyor_ignores_nearby_wall() {
        stack_scene(true,0.8,0.25,([2.,0.,0.],[0.;3]),[0.;3],true,1,|t,parts| {
            for p in parts {
                assert!((p.linear[0]-(30.*t).min(2.)).abs()<1e-6,"{t} {p:?}");
            }
        });
    }

    #[test]
    fn owned_moving_pairs_stack_matches_diagonal_conveyor() {
        for belt in [([1.2,0.,-1.6],[0.;3]),([0.;3],[-1.6,0.,-1.2])] {
        check_stack(true,0.8,0.25,belt,[0.;3],|t,parts| {
            let speed = (30.*t).min(2.);
            for p in parts {
                assert!((p.linear[0]-0.6*speed).abs()<1e-6
                    && (p.linear[2]+0.8*speed).abs()<1e-6,"{t} {p:?}");
            }
        });
        }
    }

    #[test]
    fn passive_wedge_sweep_reaches_beyond_the_box_center_radius() {
        let parents = HashMap::from([("Part".into(),"BasePart".into())]);
        for (shape,solid) in [(3,false),(4,false),(3,true),(4,true)] {
            let y = if shape==3 {-2.3} else {-2.8};
            let store = created(json!([
                {"id":"ws","class_name":"Workspace","received_creation_complete":true,
                    "properties":{"Gravity":0.,"TouchesUseCollisionGroups":false}},
                {"id":"1:1","class_name":"Part","parent":"ws","received_creation_complete":true,
                    "properties":{"Shape":shape,"CanTouch":true,"NetworkOwnerV3":9,"Size":{"$vector3":[1,12,1]}}},
                {"id":"1:8","class_name":"Part","parent":"ws","received_creation_complete":true,
                    "properties":{"Anchored":true,"CanTouch":true,"CanCollide":solid,
                        "Size":{"$vector3":[1.2,1,0.3]},"CFrame":{"position":[0,y,7.7],"rotation_id":2}}},
                {"id":"1:9","class_name":"TouchTransmitter","parent":"1:8","properties":{}}
            ]));
            let view = store.view();
            let mut owner = OwnedPartPoses::default();
            owner.observe(&[json!({"kind":"OwnedPartCFrame","instance_id":"1:1","received_sequence":view.sequence(),
                "created_sequence":view.read_only_node("1:1").unwrap().created_sequence(),"received_owner":9,
                "cframe":{"$cframe":{"position":[0,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}}})]);
            owner.advance(&view,&parents,9,true,0.);
            let h = 1./240.;
            owner.simulation.bodies.get_mut("1:1").unwrap().frame.angular[0] = std::f64::consts::PI/h;
            let step = owner.advance(&view,&parents,9,true,h);
            let sim = &owner.simulation;
            assert_eq!(step.parts.len(),1,"{shape} {:?}",sim.skipped);
            if solid {
                // The stationary center of mass can only acquire linear
                // velocity from an impact during this half-turn.
                assert!(step.parts[0].linear.iter().any(|v|v.abs()>1e-6),"{shape} {:?}",step.parts[0]);
            } else {
                assert_eq!((sim.begins,sim.ends,sim.active.len()),(1,1,0),"{shape} {:?}",step.parts[0]);
            }
        }
    }

    #[test]
    fn owned_sensor_counts_thin_contacts_between_rotating_beam_samples() {
        let store=created(json!([
            {"id":"ws","class_name":"Workspace","properties":{}},
            {"id":"1:8","class_name":"Part","parent":"ws","received_creation_complete":true,
                "properties":{"Anchored":true,"CanTouch":true,"CanCollide":false,"Shape":1,
                    "Size":{"$vector3":[0.04,1,0.04]},"CFrame":{"position":[0.76,0,8],"rotation_id":2}}},
            {"id":"1:9","class_name":"TouchTransmitter","parent":"1:8","properties":{}}
        ]));
        let scene=Scene::build(&store.view(),&HashMap::from([("Part".into(),"BasePart".into())]));
        for turns in [-2.,1.,2.] {
            let start=PartFrame{id:1,position:[0.;3],rotation:rove_client_core::physics::IDENTITY_ROTATION,
                linear:[0.;3],angular:[0.,turns*std::f64::consts::TAU,0.]};
            let flips=crate::rust_host::frame_phases::local_physics::owned_arc_flips(
                &start,[0.;3],[20.,1.,0.04],1.,&scene.listeners[0],1,([0.;3],None),None,false,false);
            assert_eq!(flips,4*turns.abs() as usize,"{turns}");
        }
    }

    #[test]
    fn owned_sensor_burst_keeps_all_crossings_across_packet_boundary() {
        let parents = HashMap::from([("Part".into(),"BasePart".into())]);
        let mut nodes = vec![
            json!({"id":"ws","class_name":"Workspace","received_creation_complete":true,
                "properties":{"Gravity":0.,"TouchesUseCollisionGroups":false}}),
            json!({"id":"1:1","class_name":"Part","parent":"ws","received_creation_complete":true,
                "properties":{"CanTouch":true,"CanCollide":true,"NetworkOwnerV3":9,"Size":{"$vector3":[2,2,2]}}})
        ];
        for i in 1..=65 {
            nodes.push(json!({"id":format!("2:{i}"),"class_name":"Part","parent":"ws","received_creation_complete":true,
                "properties":{"Anchored":true,"CanTouch":true,"CanCollide":false,"Size":{"$vector3":[0.5,4,4]},
                    "CFrame":{"position":[0,0,0],"rotation_id":2}}}));
            nodes.push(json!({"id":format!("3:{i}"),"class_name":"TouchTransmitter","parent":format!("2:{i}"),"properties":{}}));
        }
        let store = created(json!(nodes));
        let view = store.view();
        let mut owner = OwnedPartPoses::default();
        owner.observe(&[json!({"kind":"OwnedPartCFrame","instance_id":"1:1","received_sequence":3,
            "created_sequence":view.read_only_node("1:1").unwrap().created_sequence(),"received_owner":9,
            "cframe":{"$cframe":{"position":[-5,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}}})]);
        owner.advance(&view,&parents,9,true,0.);
        owner.simulation.bodies.get_mut("1:1").unwrap().frame.linear[0] = 600.;
        let step = owner.advance(&view,&parents,9,true,1./60.);
        let sim = &owner.simulation;
        assert_eq!((sim.begins,sim.ends,sim.active.len()),(65,65,0),"{:?}",sim.skipped);
        assert_eq!(step.contacts.len(),2);
        assert_eq!(sim.reports.records,65);
        assert!(owner.advance(&view,&parents,9,true,0.15).contacts.is_empty());
    }

    #[test]
    fn owned_sensor_rebound_records_each_pass_before_report_coalescing() {
        let parents = HashMap::from([("Part".into(),"BasePart".into())]);
        let store = created(json!([
            {"id":"ws","class_name":"Workspace","received_creation_complete":true,
                "properties":{"Gravity":0.,"TouchesUseCollisionGroups":false}},
            {"id":"1:1","class_name":"Part","parent":"ws","received_creation_complete":true,
                "properties":{"CanTouch":true,"CanCollide":true,"NetworkOwnerV3":9,"Size":{"$vector3":[2,2,2]},
                    "CustomPhysicalProperties":{"$physical_properties":[1,0,1,1,1]}}},
            {"id":"1:2","class_name":"Part","parent":"ws","received_creation_complete":true,
                "properties":{"CanTouch":true,"CanCollide":false,"Anchored":true,"Size":{"$vector3":[0.5,4,4]},
                    "CFrame":{"position":[0,0,0],"rotation_id":2}}},
            {"id":"1:3","class_name":"TouchTransmitter","parent":"1:2","properties":{}},
            {"id":"1:4","class_name":"Part","parent":"ws","received_creation_complete":true,
                "properties":{"CanCollide":true,"Anchored":true,"Size":{"$vector3":[2,10,10]},
                    "CustomPhysicalProperties":{"$physical_properties":[1,0,1,1,1]},
                    "CFrame":{"position":[5,0,0],"rotation_id":2}}}
        ]));
        let view = store.view();
        // From -3 to the wall at +3, then back through the sensor at 0.
        for (travel,ends) in [(9.,1),(12.,2)] {
            let mut owner = OwnedPartPoses::default();
            owner.observe(&[json!({"kind":"OwnedPartCFrame","instance_id":"1:1","received_sequence":3,
                "created_sequence":view.read_only_node("1:1").unwrap().created_sequence(),"received_owner":9,
                "cframe":{"$cframe":{"position":[-3,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}}})]);
            owner.advance(&view,&parents,9,true,0.);
            owner.simulation.bodies.get_mut("1:1").unwrap().frame.linear[0] = travel*240.;
            let step = owner.advance(&view,&parents,9,true,1./240.);
            assert!((step.parts[0].position[0]-(9.-travel)).abs()<1e-5);
            let sim = &owner.simulation;
            assert_eq!((sim.begins,sim.ends),(2,ends),"{travel}");
            assert_eq!(sim.active.len(),usize::from(ends==1));
        }
    }

    #[test]
    fn owned_moving_pairs_sensor_crossing_and_exit_during_free_flight() {
        let parents = HashMap::from([("Part".into(),"BasePart".into())]);
        let mut nodes = vec![json!({"id":"ws","class_name":"Workspace","received_creation_complete":true,
            "properties":{"Gravity":0.,"TouchesUseCollisionGroups":false}})];
        for i in 1..=16 {
            nodes.push(json!({"id":format!("1:{i}"),"class_name":"Part","parent":"ws",
                "received_creation_complete":true,"properties":{"CanCollide":true,"CanTouch":true,
                    "Shape":1,"NetworkOwnerV3":9,"Size":{"$vector3":[2,2,2]}}}));
        }
        for i in 1..=128 {
            let id = format!("2:{i}");
            nodes.push(json!({"id":id,"class_name":"Part","parent":"ws","received_creation_complete":true,
                "properties":{"Anchored":true,"CanTouch":true,"CanCollide":false,"Size":{"$vector3":[0.5,4,4]},
                    "CFrame":{"position":[0,0,i*20],"rotation_id":2}}}));
            nodes.push(json!({"id":format!("3:{i}"),"class_name":"TouchTransmitter","parent":id,"properties":{}}));
        }
        let sequence = nodes.len()+1;
        let mut store = created(json!(nodes));
        let view = store.view();
        let mut owner = OwnedPartPoses::default();
        for i in 1..=16 {
            let id = format!("1:{i}");
            owner.observe(&[json!({"kind":"OwnedPartCFrame","instance_id":id,"received_sequence":3,
                "created_sequence":view.read_only_node(&id).unwrap().created_sequence(),"received_owner":9,
                "cframe":{"$cframe":{"position":[-5,0,i*20],"rotation":[1,0,0,0,1,0,0,0,1]}}})]);
        }
        owner.advance(&view,&parents,9,true,0.);
        for body in owner.simulation.bodies.values_mut() {
            body.frame.linear[0] = if body.frame.id%2==0 {600.} else {300.};
        }
        let start = std::time::Instant::now();
        for frame in 1..=8 {
            let step = owner.advance(&view,&parents,9,true,frame as f64/60.);
            assert_eq!(step.parts.len(),16);
            let sim = &owner.simulation;
            assert_eq!((sim.begins,sim.ends,sim.active.len()),if frame==1 {(16,8,8)} else {(16,16,0)});
        }
        eprintln!("16 bodies and 128 sensors {:?}/step",start.elapsed()/8);
        let body = owner.simulation.bodies.get_mut("1:1").unwrap();
        body.frame.position[0] = 0.;
        body.frame.linear = [0.;3];
        owner.advance(&view,&parents,9,true,9./60.);
        assert_eq!(owner.simulation.active.len(),1);
        let rows = vec![json!({"kind":"set","sequence":sequence,"id":"2:1","fields":{
            "CFrame":{"position":[-500,0,20],"rotation_id":2}}})];
        store.apply_delta(&json!({"version":1,"delta":true,"sequence":sequence,"actions":rows})).unwrap();
        owner.simulation.observe_scene_actions(&rows);
        owner.advance(&store.view(),&parents,9,true,10./60.);
        let sim = &owner.simulation;
        assert_eq!((sim.begins,sim.ends,sim.active.len()),(17,17,0));
    }

    #[test]
    fn owned_moving_pairs_dense_contact_setup() {
        let parents = HashMap::from([("Part".into(),"BasePart".into())]);
        let mut nodes = vec![json!({"id":"ws","class_name":"Workspace","received_creation_complete":true,
            "properties":{"Gravity":120.}})];
        nodes.push(json!({"id":"floor","class_name":"Part","parent":"ws","received_creation_complete":true,
            "properties":{"Anchored":true,"CanCollide":true,"Size":{"$vector3":[2000,2,100]},
                "CFrame":{"position":[0,-5,0],"rotation_id":2}}}));
        for i in 1..=64 {
            nodes.push(json!({"id":format!("wall{i}"),"class_name":"Part","parent":"ws",
                "received_creation_complete":true,"properties":{"CanCollide":true,"Anchored":true,
                    "Size":{"$vector3":[8,40,1]},"CFrame":{"position":[i*12,0,12],"rotation_id":2}}}));
        }
        for i in 1..=64 {
            nodes.push(json!({"id":format!("1:{i}"),"class_name":"Part","parent":"ws",
                "received_creation_complete":true,"properties":{"CanCollide":true,"Shape":1,"NetworkOwnerV3":9,
                    "Size":{"$vector3":[2,2,2]},"CustomPhysicalProperties":{"$physical_properties":[1,0.4,0.3,1,1]}}}));
        }
        let store = created(json!(nodes));
        let view = store.view();
        let scene = Scene::build(&view,&parents);
        let mut rows = Vec::new();
        let start = std::time::Instant::now();
        for _ in 0..8 {
            rows.clear();
            scene.moving_contacts(&view, |_| true,&mut rows);
            assert_eq!(rows.len(),2016);
            assert!(rows.iter().all(|r| r.contact.is_some_and(|(mu,e)|
                (mu-0.4).abs()<1e-6 && (e-0.3).abs()<1e-6)));
        }
        eprintln!("pair setup {:?}/step, {} bytes per row",start.elapsed()/8,std::mem::size_of::<scene::Reaction>());
        let mut owner = OwnedPartPoses::default();
        for i in 1..=64 {
            let id = format!("1:{i}");
            owner.observe(&[json!({"kind":"OwnedPartCFrame","instance_id":id,"received_sequence":3,
                "created_sequence":view.read_only_node(&id).unwrap().created_sequence(),"received_owner":9,
                "cframe":{"$cframe":{"position":[i*12,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}}})]);
        }
        owner.advance(&view,&parents,9,true,0.);
        let start = std::time::Instant::now();
        for frame in 1..=8 {
            let t = frame as f64/60.;
            let step = owner.advance(&view,&parents,9,true,t);
            assert_eq!(step.parts.len(),64,"{:?}",owner.simulation.skipped);
            assert!(step.parts.iter().all(|p| (p.position[1]+60.*t*t).abs()<1e-7));
        }
        eprintln!("64 separated bodies above floor {:?}/step",start.elapsed()/8);
        // Recheck the fast path every step: the same bodies must now
        // hit the floor at y=-3 and rebound instead of falling through.
        let step = owner.advance(&view,&parents,9,true,0.24);
        assert_eq!(step.parts.len(),64,"{:?}",owner.simulation.skipped);
        for p in step.parts { assert!(p.position[1]>=-3.00001 && p.linear[1]>0.,"{p:?}"); }
    }

    #[test]
    fn owned_moving_pairs_bad_mass_only_blocks_nearby_motion() {
        let parents = HashMap::from([("Part".into(),"BasePart".into())]);
        let mut nodes = vec![json!({"id":"ws","class_name":"Workspace","received_creation_complete":true,
            "properties":{"Gravity":120.}})];
        let parts = [("1:1",0.),("1:2",2.),("1:3",100.),("1:4",110.)];
        for (id,_) in parts {
            nodes.push(json!({"id":id,"class_name":"Part","parent":"ws","received_creation_complete":true,
                "properties":{"Mass":if id=="1:1" {0.} else {1.},"Shape":1,"Size":{"$vector3":[2,2,2]},
                    "NetworkOwnerV3":9,"CanCollide":true}}));
        }
        let store = created(json!(nodes));
        let view = store.view();
        let mut owner = OwnedPartPoses::default();
        for (id,x) in parts {
            owner.observe(&[json!({"kind":"OwnedPartCFrame","instance_id":id,"received_sequence":3,
                "created_sequence":view.read_only_node(id).unwrap().created_sequence(),"received_owner":9,
                "cframe":{"$cframe":{"position":[x,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}}})]);
        }
        owner.advance(&view,&parents,9,true,0.);
        let step = owner.advance(&view,&parents,9,true,1./60.);
        assert_eq!(step.parts.len(),2,"{:?}",owner.simulation.skipped);
        for (p,x) in step.parts.iter().zip([100.,110.]) {
            assert_eq!(p.position[0],x);
            assert!((p.linear[1]+2.).abs()<1e-8);
        }
    }

    #[test]
    fn owned_moving_pairs_correct_overlap_without_launching() {
        for distance in [1.7,1.98] {
            unequal_pairs(distance,[0.;2],1./60.,|first,second,p,q| {
                let gap = q.position[0]-p.position[0];
                assert!((gap-distance.max(1.95)).abs()<0.001,"{first} {second} {p:?} {q:?}");
                assert!((p.position[0]+2.*q.position[0]-distance/2.).abs()<1e-8);
                for body in [p,q] {
                    assert_eq!(body.linear,[0.;3]);
                    assert_eq!(body.angular,[0.;3]);
                }
            });
        }
    }

    #[test]
    fn owned_moving_pairs_follow_wall_rebound_before_transfer() {
        let parents = HashMap::from([("Part".into(),"BasePart".into())]);
        let mut nodes = vec![
            json!({"id":"ws","class_name":"Workspace","received_creation_complete":true,"properties":{"Gravity":0.}}),
            json!({"id":"wall","class_name":"Part","parent":"ws","received_creation_complete":true,
                "properties":{"Anchored":true,"CanCollide":true,"Size":{"$vector3":[2,40,40]},
                    "CustomPhysicalProperties":{"$physical_properties":[1,0,1,1,1]},
                    "CFrame":{"position":[4,0,0],"rotation_id":2}}})];
        let parts = [("1:1",0.),("1:2",-5.)];
        for (id,_) in parts {
            nodes.push(json!({"id":id,"class_name":"Part","parent":"ws","received_creation_complete":true,
                "properties":{"Mass":1.,"Shape":0,"Size":{"$vector3":[2,2,2]},"NetworkOwnerV3":9,
                    "CanCollide":true,"CustomPhysicalProperties":{"$physical_properties":[1,0,1,1,1]}}}));
        }
        let store = created(json!(nodes));
        let view = store.view();
        let mut owner = OwnedPartPoses::default();
        for (id,x) in parts {
            owner.observe(&[json!({"kind":"OwnedPartCFrame","instance_id":id,"received_sequence":3,
                "created_sequence":view.read_only_node(id).unwrap().created_sequence(),"received_owner":9,
                "cframe":{"$cframe":{"position":[x,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}}})]);
        }
        owner.advance(&view,&parents,9,true,0.);
        owner.simulation.bodies.get_mut("1:1").unwrap().frame.linear[0]=1920.;
        let step = owner.advance(&view,&parents,9,true,1./240.);
        assert_eq!(step.parts.len(),2,"{:?}",owner.simulation.skipped);
        // Eight studs of travel: two to wall, five back to contact, one transferred.
        for (p,(x,v)) in step.parts.iter().zip([(-3.,0.),(-6.,-1920.)]) {
            assert!((p.position[0]-x).abs()<1e-4 && (p.linear[0]-v).abs()<1e-5,"{p:?}");
        }
    }

    fn moving_ball_line(elasticity:f64, left:f64, right:f64) -> Vec<PartFrame> {
        let parents = HashMap::from([("Part".into(),"BasePart".into())]);
        let mut nodes = vec![json!({"id":"ws","class_name":"Workspace","received_creation_complete":true,
            "properties":{"Gravity":0.}})];
        let parts = [("1:1",-4.),("1:2",0.),("1:3",4.),("1:4",-1.)];
        for (id,_) in parts {
            nodes.push(json!({"id":id,"class_name":"Part","parent":"ws","received_creation_complete":true,
                "properties":{"Mass":1.,"Shape":0,"Size":{"$vector3":[2,2,2]},"NetworkOwnerV3":9,
                    "CanCollide":id!="1:4","CustomPhysicalProperties":{"$physical_properties":[1,0,elasticity,1,1]}}}));
        }
        let store = created(json!(nodes));
        let view = store.view();
        let mut owner = OwnedPartPoses::default();
        for (id,x) in parts {
            owner.observe(&[json!({"kind":"OwnedPartCFrame","instance_id":id,"received_sequence":3,
                "created_sequence":view.read_only_node(id).unwrap().created_sequence(),"received_owner":9,
                "cframe":{"$cframe":{"position":[x,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}}})]);
        }
        owner.advance(&view,&parents,9,true,0.);
        owner.simulation.bodies.get_mut("1:1").unwrap().frame.linear[0]=left;
        owner.simulation.bodies.get_mut("1:3").unwrap().frame.linear[0]=right;
        let step = owner.advance(&view,&parents,9,true,1./240.);
        assert_eq!(step.parts.len(),4,"{:?}",owner.simulation.skipped);
        step.parts
    }

    #[test]
    fn owned_moving_pairs_roller_transfers_pitch_across_clipped_contact() {
        let parents = HashMap::from([("Part".into(),"BasePart".into())]);
        for (shape,size,rotation,inertia) in [
            (5,[2,6,2],[1,0,0,0,1,0,0,0,1],213./80.),
            (2,[4,2,2],[0,-1,0,1,0,0,0,0,1],19./12.),
        ] {
            for rate in [-2.,2.] {
                let mut nodes = vec![json!({"id":"ws","class_name":"Workspace","received_creation_complete":true,
                    "properties":{"Gravity":0.}})];
                let parts = [("1:1",-1.,shape,size,rotation),("1:2",1.,1,[2;3],[1,0,0,0,1,0,0,0,1])];
                for (id,_,kind,dims,_) in parts {
                    nodes.push(json!({"id":id,"class_name":"Part","parent":"ws","received_creation_complete":true,
                        "properties":{"Mass":1.,"Shape":kind,"Size":{"$vector3":dims},"NetworkOwnerV3":9,
                            "CanCollide":true,"CustomPhysicalProperties":{"$physical_properties":[1,0,0.5,1,1]}}}));
                }
                let store = created(json!(nodes));
                let view = store.view();
                let mut owner = OwnedPartPoses::default();
                for (id,x,_,_,rot) in parts {
                    owner.observe(&[json!({"kind":"OwnedPartCFrame","instance_id":id,"received_sequence":3,
                        "created_sequence":view.read_only_node(id).unwrap().created_sequence(),"received_owner":9,
                        "cframe":{"$cframe":{"position":[x,0,0],"rotation":rot}}})]);
                }
                owner.advance(&view,&parents,9,true,0.);
                let left = &mut owner.simulation.bodies.get_mut("1:1").unwrap().frame;
                left.linear[0] = 15.;
                left.angular[2] = rate;
                let step = owner.advance(&view,&parents,9,true,1./240.);
                assert_eq!(step.parts.len(),2,"{:?}",owner.simulation.skipped);
                let torque = 1.5*rate/(1./inertia+1.5);
                for (part,(v,w)) in step.parts.iter().zip([(3.75,rate-torque/inertia),(11.25,torque*1.5)]) {
                    assert!((part.linear[0]-v).abs()<1e-5 && (part.angular[2]-w).abs()<1e-5,
                        "{shape} expected {v} {w}, got {part:?}");
                }
            }
        }
    }

    #[test]
    fn owned_moving_pairs_rotating_edge_hits_while_centers_retreat() {
        let parents = HashMap::from([("Part".into(),"BasePart".into())]);
        for shape in [1,2] {
            let mut nodes = vec![json!({"id":"ws","class_name":"Workspace","received_creation_complete":true,
                "properties":{"Gravity":0.}})];
            let parts = [("1:1",-1.),("1:2",1.)];
            for (id,_) in parts {
                nodes.push(json!({"id":id,"class_name":"Part","parent":"ws","received_creation_complete":true,
                    "properties":{"Mass":1.,"Shape":shape,"Size":{"$vector3":[2,2,2]},"NetworkOwnerV3":9,
                        "CanCollide":true,"CustomPhysicalProperties":{"$physical_properties":[1,0,1,1,1]}}}));
            }
            let store = created(json!(nodes));
            let view = store.view();
            let mut owner = OwnedPartPoses::default();
            for (id,x) in parts {
                owner.observe(&[json!({"kind":"OwnedPartCFrame","instance_id":id,"received_sequence":3,
                    "created_sequence":view.read_only_node(id).unwrap().created_sequence(),"received_owner":9,
                    "cframe":{"$cframe":{"position":[x,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}}})]);
            }
            owner.advance(&view,&parents,9,true,0.);
            let left = &mut owner.simulation.bodies.get_mut("1:1").unwrap().frame;
            left.linear[0] = -2.;
            left.angular[2] = 10.;
            let step = owner.advance(&view,&parents,9,true,1./240.);
            assert_eq!(step.parts.len(),2,"{:?}",owner.simulation.skipped);
            let inv = if shape==1 {1.5} else {12./7.};
            // The bottom edge closes at 8 studs/s. Both bodies have unit
            // mass, unit lever arm and identical transverse inertia.
            let impulse = 16./(2.+2.*inv);
            for (p,(v,w)) in step.parts.iter().zip([(-2.-impulse,10.-inv*impulse),(impulse,inv*impulse)]) {
                assert!((p.linear[0]-v).abs()<1e-5 && (p.angular[2]-w).abs()<1e-5
                    && p.angular[1].abs()<1e-6,"{shape} {p:?}");
            }
        }
    }

    #[test]
    fn owned_moving_pairs_symmetric_impacts_preserve_center() {
        for e in [0.5,0.,1.] {
            let parts = moving_ball_line(e,960.,-960.);
            for (p,side) in parts.iter().zip([-1.,0.,1.]) {
                assert!((p.position[0]-side*(2.+2.*e)).abs()<1e-5
                    && (p.linear[0]-side*960.*e).abs()<1e-5,"{e} {p:?}");
            }
        }
    }

    #[test]
    fn owned_moving_pairs_recast_after_each_impact() {
        let parts = moving_ball_line(1.,1440.,0.);
        for (p,(x,v)) in parts.iter().zip([(-2.,0.),(2.,0.),(6.,1440.),(-1.,0.)]) {
            assert!((p.position[0]-x).abs()<1e-5 && (p.linear[0]-v).abs()<1e-5,"{p:?}");
        }
    }

    #[test]
    fn owned_cylinder_rolls_on_its_side_and_bounces_on_its_cap() {
        let parents = HashMap::from([("Part".into(),"BasePart".into())]);
        let store = created(json!([
            {"id":"ws","class_name":"Workspace","received_creation_complete":true,"properties":{"Gravity":120.}},
            {"id":"1:1","class_name":"Part","parent":"ws","received_creation_complete":true,
                "properties":{"Shape":2,"Size":{"$vector3":[4,2,2]},"NetworkOwnerV3":9,"CanCollide":true,
                    "CustomPhysicalProperties":{"$physical_properties":[2,1,0.5,1,1]}}},
            {"id":"ground","class_name":"Part","parent":"ws","received_creation_complete":true,
                "properties":{"Anchored":true,"CanCollide":true,"Size":{"$vector3":[40,2,40]},
                    "CFrame":{"position":[0,-1,0],"rotation_id":2}}}
        ]));
        let view = store.view();
        for cap in [false,true] {
            let mut owner = OwnedPartPoses::default();
            let (height,rotation) = if cap { (2.05,[0,-1,0,1,0,0,0,0,1]) } else { (1.,[1,0,0,0,1,0,0,0,1]) };
            owner.observe(&[json!({"kind":"OwnedPartCFrame","instance_id":"1:1","received_sequence":3,
                "created_sequence":view.read_only_node("1:1").unwrap().created_sequence(),"received_owner":9,
                "cframe":{"$cframe":{"position":[0,height,0],"rotation":rotation}}})]);
            owner.advance(&view,&parents,9,true,0.);
            let frame = &mut owner.simulation.bodies.get_mut("1:1").unwrap().frame;
            frame.linear = if cap { [0.,-24.,0.] } else { [0.,0.,9.] };
            let step = owner.advance(&view,&parents,9,true,if cap {1./240.} else {0.25});
            assert_eq!(step.parts.len(),1,"{:?}",owner.simulation.skipped);
            let out = &step.parts[0];
            if cap {
                assert!(out.linear[1]>11. && out.linear[1]<13. && out.position[1]>2.,"{out:?}");
                assert_eq!(out.angular,[0.;3]);
            } else {
                assert!((out.linear[2]-6.).abs()<1e-6 && (out.angular[0]-6.).abs()<1e-6,"{out:?}");
                assert!((out.position[1]-1.).abs()<1e-6,"{out:?}");
            }
        }
        let scene = Scene::build(&view,&parents);
        assert!((scene.body_mass(&view,"1:1",[4.,2.,2.]).unwrap()-8.*std::f64::consts::PI).abs()<1e-8);
    }

    #[test]
    fn owned_ball_bounces_rolls_and_uses_spherical_mass() {
        let parents = HashMap::from([("Part".into(),"BasePart".into())]);
        let store = created(json!([
            {"id":"ws","class_name":"Workspace","received_creation_complete":true,"properties":{"Gravity":0.}},
            {"id":"1:1","class_name":"Part","parent":"ws","received_creation_complete":true,
                "properties":{"Shape":0,"Size":{"$vector3":[2,2,2]},"NetworkOwnerV3":9,"CanCollide":true,
                    "CustomPhysicalProperties":{"$physical_properties":[3,1,0.5,1,1]}}},
            {"id":"ground","class_name":"Part","parent":"ws","received_creation_complete":true,
                "properties":{"Anchored":true,"CanCollide":true,"Size":{"$vector3":[40,2,40]},
                    "CFrame":{"position":[0,-1,0],"rotation_id":2}}}
        ]));
        let view = store.view();
        let mut owner = OwnedPartPoses::default();
        owner.observe(&[json!({"kind":"OwnedPartCFrame","instance_id":"1:1","received_sequence":3,
            "created_sequence":view.read_only_node("1:1").unwrap().created_sequence(),"received_owner":9,
            "cframe":{"$cframe":{"position":[0,2,0],"rotation":[1,0,0,0,1,0,0,0,1]}}})]);
        owner.advance(&view,&parents,9,true,0.);
        owner.simulation.bodies.get_mut("1:1").unwrap().frame.linear = [7.,-20.,0.];
        let step = owner.advance(&view,&parents,9,true,0.1);
        assert_eq!(step.parts.len(),1,"{:?}",owner.simulation.skipped);
        let out = &step.parts[0];
        assert!((out.position[1]-1.5).abs()<1e-5 && (out.linear[1]-10.).abs()<1e-5,"{out:?}");
        assert!((out.linear[0]-5.).abs()<1e-5 && (out.angular[2]+5.).abs()<1e-5,"{out:?}");
        let scene = Scene::build(&view,&parents);
        assert!((scene.body_mass(&view,"1:1",[2.;3]).unwrap()-4.*std::f64::consts::PI).abs()<1e-8);
    }

    #[test]
    fn owned_wedges_preserve_angular_momentum_across_reaction_motors() {
        let parents = HashMap::from([("WedgePart".into(),"BasePart".into()),("Part".into(),"BasePart".into()),
            ("AngularVelocity".into(),"Constraint".into()),("AlignOrientation".into(),"Constraint".into())]);
        for class in ["AngularVelocity","AlignOrientation"] {
            for reacts in [false,true] {
                let store = created(json!([
                    {"id":"ws","class_name":"Workspace","properties":{"Gravity":0.}},
                    {"id":"1:1","class_name":"Part","parent":"ws","received_creation_complete":true,
                        "properties":{"Mass":1.,"Size":{"$vector3":[6,6,6]},"NetworkOwnerV3":9,"CanCollide":false}},
                    {"id":"1:2","class_name":"WedgePart","parent":"ws","received_creation_complete":true,
                        "properties":{"Mass":2.,"Size":{"$vector3":[6,6,6]},"NetworkOwnerV3":9,"CanCollide":false}},
                    {"id":"a","class_name":"Attachment","parent":"1:1","received_creation_complete":true,"properties":{}},
                    {"id":"b","class_name":"Attachment","parent":"1:2","received_creation_complete":true,
                        "properties":{"CFrame":{"position":[0,0,0],"rotation":[0,0,1,0,1,0,-1,0,0]}}},
                    {"id":"drive","class_name":class,"parent":"ws","received_creation_complete":true,
                        "properties":{"Attachment0":{"$ref":"a"},"Attachment1":{"$ref":"b"},"RelativeTo":1,
                            "Mode":1,"MaxTorque":24.,"ReactionTorqueEnabled":reacts,"AngularVelocity":{"$vector3":[0,10,0]}}}
                ]));
                let view = store.view();
                let mut owner = OwnedPartPoses::default();
                for (id,x) in [("1:1",0.),("1:2",10.)] {
                    owner.observe(&[json!({"kind":"OwnedPartCFrame","instance_id":id,"received_sequence":view.sequence(),
                        "created_sequence":view.read_only_node(id).unwrap().created_sequence(),"received_owner":9,
                        "cframe":{"$cframe":{"position":[x,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}}})]);
                }
                owner.advance(&view,&parents,9,true,0.);
                let step = owner.advance(&view,&parents,9,true,1./240.);
                assert_eq!(step.parts.len(),2,"{class} {:?}",owner.simulation.skipped);
                let [_,y,z] = step.parts[0].angular;
                let [_,b,c] = step.parts[1].angular;
                assert!((6.*y.hypot(z)-0.1).abs()<1e-7,"{class} {:?}",step.parts);
                if reacts {
                    assert!((6.*y+10.*b-2.*c).abs()<1e-7 && (6.*z+10.*c-2.*b).abs()<1e-7,
                        "{class} {:?}",step.parts);
                } else { assert_eq!(step.parts[1].angular,[0.;3]); }
            }
        }
    }

    #[test]
    fn owned_wedges_align_position_uses_attachment_for_goal_and_mass_center_for_torque() {
        let parents = HashMap::from([("WedgePart".into(),"BasePart".into()),("AlignPosition".into(),"Constraint".into())]);
        for (point,centered) in [([0.,-1.,1.],false),([0.;3],false),([0.;3],true)] {
            let store = created(json!([
                {"id":"ws","class_name":"Workspace","properties":{"Gravity":0.}},
                {"id":"ramp","class_name":"WedgePart","parent":"ws","received_creation_complete":true,
                    "properties":{"Mass":2.,"Size":{"$vector3":[6,6,6]}}},
                {"id":"a","class_name":"Attachment","parent":"ramp","received_creation_complete":true,
                    "properties":{"CFrame":{"position":point,"rotation_id":2}}},
                {"id":"drive","class_name":"AlignPosition","parent":"ws","received_creation_complete":true,
                    "properties":{"Attachment0":{"$ref":"a"},"Mode":0,"MaxForce":48.,"ApplyAtCenterOfMass":centered,
                        "Position":{"$vector3":[10,point[1],point[2]]}}}
            ]));
            let view = store.view();
            let loads = Scene::build(&view,&parents).loads(&view,"ramp",[6.;3]).unwrap();
            let start = PartFrame {id:1,position:[0.;3],rotation:rove_client_core::physics::IDENTITY_ROTATION,
                linear:[0.;3],angular:[0.;3]};
            let out = dynamics::step_traced(&start,[6.;3],1./240.,0.,&loads,&[],&mut |_,_,_|{}).unwrap();
            assert!((out.linear[0]-0.1).abs()<1e-8 && out.linear[1].hypot(out.linear[2])<1e-8,"{out:?}");
            // A 0.2 impulse applied at the origin yields (-0.2,-0.2)
            // angular momentum in YZ, along the inertia-8 principal axis.
            let w = if !centered && point==[0.;3] {-0.025} else {0.};
            assert!(out.angular[0].abs()<1e-8 && (out.angular[1]-w).abs()<1e-8 &&
                (out.angular[2]-w).abs()<1e-8,"{point:?} {centered} {out:?}");
        }
    }

    #[test]
    fn centered_line_force_between_unequal_wedges_uses_both_mass_centers() {
        let parents = HashMap::from([("WedgePart".into(),"BasePart".into()),("LineForce".into(),"Constraint".into())]);
        for reacts in [false,true] {
            let store = created(json!([
                {"id":"ws","class_name":"Workspace","properties":{"Gravity":0.}},
                {"id":"1:1","class_name":"WedgePart","parent":"ws","received_creation_complete":true,
                    "properties":{"Mass":2.,"Size":{"$vector3":[6,6,6]},"NetworkOwnerV3":9,"CanCollide":false}},
                {"id":"1:2","class_name":"WedgePart","parent":"ws","received_creation_complete":true,
                    "properties":{"Mass":4.,"Size":{"$vector3":[6,12,12]},"NetworkOwnerV3":9,"CanCollide":false}},
                {"id":"a","class_name":"Attachment","parent":"1:1","received_creation_complete":true,"properties":{}},
                {"id":"b","class_name":"Attachment","parent":"1:2","received_creation_complete":true,"properties":{}},
                {"id":"pull","class_name":"LineForce","parent":"ws","received_creation_complete":true,
                    "properties":{"Attachment0":{"$ref":"a"},"Attachment1":{"$ref":"b"},
                        "Magnitude":4896.,"InverseSquareLaw":true,"ReactionForceEnabled":reacts,"ApplyAtCenterOfMass":true}}
            ]));
            let view = store.view();
            let mut owner = OwnedPartPoses::default();
            for (id,x) in [("1:1",0.),("1:2",10.)] {
                owner.observe(&[json!({"kind":"OwnedPartCFrame","instance_id":id,"received_sequence":view.sequence(),
                    "created_sequence":view.read_only_node(id).unwrap().created_sequence(),"received_owner":9,
                    "cframe":{"$cframe":{"position":[x,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}}})]);
            }
            owner.advance(&view,&parents,9,true,0.);
            let step = owner.advance(&view,&parents,9,true,1./240.);
            assert_eq!(step.parts.len(),2,"{:?}",owner.simulation.skipped);
            // Centers (0,-1,1) and (10,-2,2): distance squared 102, force 48.
            for (p,factor) in step.parts.iter().zip([1.,if reacts {-0.5} else {0.}]) {
                for (actual,axis) in p.linear.iter().zip([10.,-1.,1.]) {
                    assert!((actual-0.1*factor*axis/102_f64.sqrt()).abs()<1e-8,"{reacts} {p:?}");
                }
                assert_eq!(p.angular,[0.;3]);
            }
        }
    }

    #[test]
    fn owned_wedges_position_reaction_uses_both_mass_centers() {
        let parents = HashMap::from([("WedgePart".into(),"BasePart".into()),("AlignPosition".into(),"Constraint".into())]);
        for reacts in [false,true] {
            let store = created(json!([
                {"id":"ws","class_name":"Workspace","properties":{"Gravity":0.}},
                {"id":"1:1","class_name":"WedgePart","parent":"ws","received_creation_complete":true,
                    "properties":{"Mass":2.,"Size":{"$vector3":[6,6,6]},"NetworkOwnerV3":9,"CanCollide":false}},
                {"id":"1:2","class_name":"WedgePart","parent":"ws","received_creation_complete":true,
                    "properties":{"Mass":4.,"Size":{"$vector3":[6,6,6]},"NetworkOwnerV3":9,"CanCollide":false}},
                {"id":"a","class_name":"Attachment","parent":"1:1","received_creation_complete":true,"properties":{}},
                {"id":"b","class_name":"Attachment","parent":"1:2","received_creation_complete":true,"properties":{}},
                {"id":"pull","class_name":"AlignPosition","parent":"ws","received_creation_complete":true,
                    "properties":{"Attachment0":{"$ref":"a"},"Attachment1":{"$ref":"b"},
                        "MaxForce":48.,"ReactionForceEnabled":reacts,"ApplyAtCenterOfMass":false}}
            ]));
            let view = store.view();
            let mut owner = OwnedPartPoses::default();
            for (id,x) in [("1:1",0.),("1:2",10.)] {
                owner.observe(&[json!({"kind":"OwnedPartCFrame","instance_id":id,"received_sequence":view.sequence(),
                    "created_sequence":view.read_only_node(id).unwrap().created_sequence(),"received_owner":9,
                    "cframe":{"$cframe":{"position":[x,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}}})]);
            }
            owner.advance(&view,&parents,9,true,0.);
            let step = owner.advance(&view,&parents,9,true,1./240.);
            assert_eq!(step.parts.len(),2,"{:?}",owner.simulation.skipped);
            for (p,factor) in step.parts.iter().zip([1.,if reacts {-0.5} else {0.}]) {
                assert!((p.linear[0]-0.1*factor).abs()<1e-8 &&
                    (p.angular[1]+0.025*factor).abs()<1e-8 &&
                    (p.angular[2]+0.025*factor).abs()<1e-8,"{reacts} {p:?}");
            }
        }
    }

    #[test]
    fn owned_wedges_respect_angular_motor_torque_caps() {
        let parents = HashMap::from([("WedgePart".into(),"BasePart".into()),
            ("AngularVelocity".into(),"Constraint".into()),("BodyAngularVelocity".into(),"BodyMover".into())]);
        for legacy in [true,false] {
            let store = created(json!([
                {"id":"ws","class_name":"Workspace","properties":{"Gravity":0.}},
                {"id":"ramp","class_name":"WedgePart","parent":"ws","received_creation_complete":true,
                    "properties":{"Mass":2.,"Size":{"$vector3":[6,6,6]}}},
                {"id":"at","class_name":"Attachment","parent":"ramp","received_creation_complete":true,"properties":{}},
                {"id":"motor","class_name":if legacy {"BodyAngularVelocity"} else {"AngularVelocity"},
                    "parent":"ramp","received_creation_complete":true,
                    "properties":{"Attachment0":{"$ref":"at"},"RelativeTo":2,"P":10000.,
                        "AngularVelocity":{"$vector3":[0,10,0]},
                        "MaxTorque":if legacy {json!({"$vector3":[0,24,0]})} else {json!(24.)}}}
            ]));
            let view = store.view();
            let loads = Scene::build(&view,&parents).loads(&view,"ramp",[6.;3]).unwrap();
            let start = PartFrame {id:1,position:[0.;3],rotation:rove_client_core::physics::IDENTITY_ROTATION,
                linear:[0.;3],angular:[0.;3]};
            let out = dynamics::step_traced(&start,[6.;3],1./240.,0.,&loads,&[],&mut |_,_,_|{}).unwrap();
            // Inertia in YZ is [[10,-2],[-2,10]]. A per-axis cap permits
            // only Y torque; a magnitude cap scales the whole momentum.
            let [x,y,z] = out.angular;
            let (iy,iz) = (10.*y-2.*z,10.*z-2.*y);
            assert!(x.abs()<1e-6 && (iy.hypot(iz)-0.1).abs()<1e-7 && iy>0. &&
                if legacy {iz.abs()<1e-7} else {z.abs()<1e-7},"{legacy} {out:?}");
        }
    }

    #[test]
    fn owned_wedges_use_mass_center_and_full_tensor_for_forces() {
        let parents = HashMap::from([("WedgePart".into(),"BasePart".into()),("CornerWedgePart".into(),"BasePart".into()),
            ("BodyThrust".into(),"BodyMover".into()),("VectorForce".into(),"Constraint".into()),
            ("Torque".into(),"Constraint".into())]);
        for (part,center) in [("WedgePart",[0.,-1.,1.]),("CornerWedgePart",[0.75,-1.5,-0.75])] {
            for (class,relative) in [("BodyThrust",0),("VectorForce",0),("VectorForce",2),("Torque",0),("Torque",2)] {
                for (point,at_center) in [([0.;3],false),(center,false),([0.;3],true)] {
                    if at_center && class!="VectorForce" { continue; }
                    let store = created(json!([
                        {"id":"ws","class_name":"Workspace","properties":{"Gravity":0.}},
                        {"id":"ramp","class_name":part,"parent":"ws","received_creation_complete":true,
                            "properties":{"Mass":2.,"Size":{"$vector3":[6,6,6]}}},
                        {"id":"at","class_name":"Attachment","parent":"ramp","received_creation_complete":true,
                            "properties":{"CFrame":{"position":point,"rotation_id":2}}},
                        {"id":"force","class_name":class,"parent":"ramp","received_creation_complete":true,
                            "properties":{"Attachment0":{"$ref":"at"},"RelativeTo":relative,"Location":{"$vector3":point},
                                "ApplyAtCenterOfMass":at_center,"Force":{"$vector3":[6,0,0]},"Torque":{"$vector3":[0,10,-2]}}}
                    ]));
                    let view = store.view();
                    let loads = Scene::build(&view,&parents).loads(&view,"ramp",[6.;3]).unwrap();
                    // Independent mass-two tensors for the six-stud triangular
                    // prism and square pyramid, including products of inertia.
                    let tensor = if part=="WedgePart" {[[8.,0.,0.],[0.,10.,-2.],[0.,-2.,10.]]}
                        else {[[6.975,-1.35,0.675],[-1.35,8.55,1.35],[0.675,1.35,6.975]]};
                    for rotation in [rove_client_core::physics::IDENTITY_ROTATION,[0.,-1.,0.,1.,0.,0.,0.,0.,1.]] {
                        let start = PartFrame { id:1,position:[0.;3],rotation,linear:[0.;3],angular:[0.;3] };
                        let dt = 1./240.;
                        let out = dynamics::step_traced(&start,[6.;3],dt,0.,&loads,&[],&mut |_,_,_|{}).unwrap();
                        let local = |v:[f64;3]| -> [f64;3] {
                            std::array::from_fn(|i|(0..3).map(|j|rotation[3*j+i]*v[j]).sum())
                        };
                        let alpha = local(out.angular.map(|w|w/dt));
                        let applied = |v| if relative==2 {local(v)} else {v};
                        let f = applied([6.,0.,0.]);
                        let r:[f64;3] = std::array::from_fn(|i|point[i]-center[i]);
                        let torque = if class=="Torque" {applied([0.,10.,-2.])} else if at_center {[0.;3]}
                            else {[-r[2]*f[1],r[2]*f[0],r[0]*f[1]-r[1]*f[0]]};
                        for i in 0..3 {
                            let actual:f64 = (0..3).map(|j|tensor[i][j]*alpha[j]).sum();
                            // The second half-kick samples the rotated body.
                            assert!((actual-torque[i]).abs()<0.001,"{part} {class} {relative} {point:?} {alpha:?} {torque:?}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn owned_wedges_exchange_momentum_through_sloped_faces() {
        let parents = HashMap::from([("Part".into(),"BasePart".into()),("WedgePart".into(),"BasePart".into()),
            ("CornerWedgePart".into(),"BasePart".into())]);
        let c = std::f64::consts::FRAC_1_SQRT_2;
        for (class,n,foot) in [("WedgePart",[0.,c,-c],[0.;3]),("CornerWedgePart",[-c,c,0.],[-0.25,-0.25,-0.5])] {
            let store = created(json!([
                {"id":"ws","class_name":"Workspace","properties":{"Gravity":0.}},
                {"id":"1:1","class_name":class,"parent":"ws","received_creation_complete":true,
                    "properties":{"Mass":1.,"Size":{"$vector3":[4,4,4]},"NetworkOwnerV3":9,
                        "CustomPhysicalProperties":{"$physical_properties":[1,0,1,1,1]}}},
                {"id":"1:2","class_name":"Part","parent":"ws","received_creation_complete":true,
                    "properties":{"Mass":1.,"Shape":0,"Size":{"$vector3":[1,1,1]},"NetworkOwnerV3":9,
                        "CustomPhysicalProperties":{"$physical_properties":[1,0,1,1,1]}}}
            ]));
            let view = store.view();
            let mut owner = OwnedPartPoses::default();
            let ball:[f64;3] = std::array::from_fn(|i|foot[i]+3.5*n[i]);
            for (id,position) in [("1:1",[0.;3]),("1:2",ball)] {
                owner.observe(&[json!({"kind":"OwnedPartCFrame","instance_id":id,"received_sequence":view.sequence(),
                    "created_sequence":view.read_only_node(id).unwrap().created_sequence(),"received_owner":9,
                    "cframe":{"$cframe":{"position":position,"rotation":[1,0,0,0,1,0,0,0,1]}}})]);
            }
            owner.advance(&view,&parents,9,true,0.);
            owner.simulation.bodies.get_mut("1:1").unwrap().frame.linear=n.map(|v|v*360.);
            let step = owner.advance(&view,&parents,9,true,1./60.);
            assert_eq!(step.parts.len(),2,"{class} {:?}",owner.simulation.skipped);
            for i in 0..3 {
                assert!(step.parts[0].linear[i].abs()<1e-5 && step.parts[0].angular[i].abs()<1e-5 &&
                    (step.parts[1].linear[i]-360.*n[i]).abs()<1e-5,"{class} {:?}",step.parts);
            }
        }
    }

    #[test]
    fn owned_mesh_lands_on_support_below_offset_mass_center() {
        let parents=HashMap::from([("MeshPart".into(),"TriangleMeshPart".into()),
            ("TriangleMeshPart".into(),"BasePart".into()),("Part".into(),"BasePart".into())]);
        let store=created(json!([
            {"id":"ws","class_name":"Workspace","properties":{"Gravity":120.}},
            {"id":"floor","class_name":"Part","parent":"ws","received_creation_complete":true,
                "properties":{"Anchored":true,"CanCollide":true,"Size":{"$vector3":[1,2,6]},
                    "CustomPhysicalProperties":{"$physical_properties":[1,0,0,1,1]},
                    "CFrame":{"position":[1,-1,0],"rotation_id":2}}},
            {"id":"1:1","class_name":"MeshPart","parent":"ws","received_creation_complete":true,
                "properties":{"Anchored":false,"CanCollide":true,"Size":{"$vector3":[4,2,2]},
                    "CollisionFidelity":2,"InitialSize":{"$vector3":[2,2,2]},"UnscaledVolume":2.,
                    "UnscaledCofm":{"$vector3":[0.5,0,0]},"NetworkOwnerV3":9,
                    "CustomPhysicalProperties":{"$physical_properties":[1,0,0,1,1]}}}
        ]));
        let view=store.view();
        let mut owner=OwnedPartPoses::default();
        owner.observe(&[json!({"kind":"OwnedPartCFrame","instance_id":"1:1","received_sequence":view.sequence(),
            "created_sequence":view.read_only_node("1:1").unwrap().created_sequence(),"received_owner":9,
            "cframe":{"$cframe":{"position":[0,2,0],"rotation":[1,0,0,0,1,0,0,0,1]}}})]);
        owner.advance(&view,&parents,9,true,0.);
        for t in [0.2,0.4] {
            let step=owner.advance(&view,&parents,9,true,t);
            assert_eq!(step.parts.len(),1,"{:?}",owner.simulation.skipped);
            let p=&step.parts[0];
            assert!((p.position[1]-1.).abs()<1e-6 && p.linear[1].abs()<1e-6 &&
                p.angular.iter().all(|v|v.abs()<1e-6),"{p:?}");
        }
    }

    #[test]
    fn owned_resized_mesh_rotates_about_received_mass_center() {
        let parents=HashMap::from([("MeshPart".into(),"TriangleMeshPart".into()),
            ("TriangleMeshPart".into(),"BasePart".into()),("BodyThrust".into(),"BodyMover".into())]);
        for thrust in [false,true] {
            let mut nodes=json!([
                {"id":"ws","class_name":"Workspace","properties":{"Gravity":120.}},
                {"id":"1:1","class_name":"MeshPart","parent":"ws","received_creation_complete":true,
                    "properties":{"Anchored":false,"CanCollide":true,"Size":{"$vector3":[4,2,2]},
                        "CollisionFidelity":2,"InitialSize":{"$vector3":[2,4,2]},"UnscaledVolume":4.,
                        "UnscaledCofm":{"$vector3":[0.5,-0.5,0]},"NetworkOwnerV3":9,"Mass":4.}}
            ]);
            if thrust {
                nodes.as_array_mut().unwrap().push(json!({"id":"t","parent":"1:1","class_name":"BodyThrust",
                    "properties":{"Force":{"$vector3":[0,480,0]},"Location":{"$vector3":[1,-0.25,0]}}}));
            }
            let store=created(nodes);
            let view=store.view();
            let mut owner=OwnedPartPoses::default();
            owner.observe(&[json!({"kind":"OwnedPartCFrame","instance_id":"1:1","received_sequence":view.sequence(),
                "created_sequence":view.read_only_node("1:1").unwrap().created_sequence(),"received_owner":9,
                "cframe":{"$cframe":{"position":[0,10,0],"rotation":[1,0,0,0,1,0,0,0,1]}}})]);
            owner.advance(&view,&parents,9,true,0.);
            if !thrust {owner.simulation.bodies.get_mut("1:1").unwrap().frame.angular=[3.,5.,-2.];}
            let step=owner.advance(&view,&parents,9,true,0.15);
            assert_eq!(step.parts.len(),1,"{:?}",owner.simulation.skipped);
            let p=&step.parts[0];
            if thrust {assert!(p.angular.iter().all(|v|v.abs()<1e-8),"{p:?}");}
            else {assert!(p.position[0].abs()>0.01,"{p:?}");}
            for (i,v) in [1.,if thrust {9.75} else {8.4},0.].into_iter().enumerate() {
                let center=p.position[i]+p.rotation[3*i]-0.25*p.rotation[3*i+1];
                assert!((center-v).abs()<1e-7,"{thrust} {p:?}");
            }
        }
    }

    #[test]
    fn owned_mesh_uses_scaled_received_inertia_even_with_zero_offset() {
        let store=created(json!([
            {"id":"ws","class_name":"Workspace"},
            {"id":"m","class_name":"MeshPart","parent":"ws","received_creation_complete":true,
                "properties":{"CollisionFidelity":2,"Size":{"$vector3":[4,2,2]},
                    "InitialSize":{"$vector3":[2,2,2]},"UnscaledVolume":4.,
                    "UnscaledVolInertiaDiags":{"$vector3":[1.6,1.6,1.6]},
                    "UnscaledVolInertiaOffDiags":{"$vector3":[0,0,0]},
                    "CustomPhysicalProperties":{"$physical_properties":[1,0,0,1,1]}}}
        ]));
        let loads=Scene::default().loads(&store.view(),"m",[4.,2.,2.]).unwrap();
        let (center,inverse)=**loads.wedge.as_ref().unwrap();
        assert_eq!(center,[0.;3]);
        for (i,moment) in [3.2,8.,8.].into_iter().enumerate() {
            assert!((inverse[i][i]*moment-1.).abs()<1e-6);
        }
        // A unit-mass isotropic tensor must keep a non-principal spin
        // constant, even when the bounding box is elongated.
        let mut store=store;
        store.apply_delta(&json!({"version":1,"delta":true,"sequence":3,"actions":[
            {"kind":"set","sequence":3,"id":"m","fields":{
                "UnscaledVolInertiaDiags":{"$vector3":[1.6,1.,1.]}}}
        ]})).unwrap();
        let loads=Scene::default().loads(&store.view(),"m",[4.,2.,2.]).unwrap();
        let mut frame=PartFrame{id:1,position:[0.;3],rotation:rove_client_core::physics::IDENTITY_ROTATION,
            linear:[0.;3],angular:[2.,3.,0.]};
        crate::rust_host::frame_phases::local_physics::owned_box_flight(
            &mut frame,[4.,2.,2.],[0.;3],[0.;3],None,0.1,&[],&loads).unwrap();
        assert!(frame.angular[2].abs()<1e-6,"{frame:?}");
    }

    #[test]
    fn moving_mesh_revisions_refresh_mass_center_and_inertia() {
        let parents=HashMap::from([("MeshPart".into(),"TriangleMeshPart".into()),
            ("TriangleMeshPart".into(),"BasePart".into())]);
        let mut store=created(json!([
            {"id":"ws","class_name":"Workspace","properties":{"Gravity":120.}},
            {"id":"m","class_name":"MeshPart","parent":"ws","received_creation_complete":true,
                "properties":{"Anchored":false,"CanCollide":true,"Size":{"$vector3":[6,2,4]},
                "PhysicalConfigData":{"$bytes_hex":platform_hex(1)},"CollisionFidelity":0,
                "Mass":64.,"CustomPhysicalProperties":{"$physical_properties":[2,0,0,1,1]}}}
        ]));
        let mut sim=Simulation::default();
        sim.refresh_scene(&store.view(),&parents);
        let initial=sim.scene.loads(&store.view(),"m",[6.,2.,4.]).unwrap();
        assert_eq!(initial.mass,64.);
        let mut size=[6.,2.,4.];
        for (fields,mass) in [
            (json!({"PhysicalConfigData":{"$bytes_hex":platform_hex(3)}}),48.),
            (json!({"Size":{"$vector3":[12,2,4]}}),96.),
            (json!({"Mass":91.}),91.),
            (json!({"CollisionFidelity":2}),192.),
            (json!({"CollisionFidelity":0,"Mass":90.}),90.),
        ] {
            let seq=store.view().sequence()+1;
            let rows=vec![json!({"kind":"set","sequence":seq,"id":"m","fields":fields})];
            store.apply_delta(&json!({"version":1,"delta":true,"sequence":seq,"actions":rows})).unwrap();
            sim.observe_scene_actions(&rows);
            let view=store.view();
            sim.refresh_scene(&view,&parents);
            if fields.get("Size").is_some() { size[0]=12.; }
            let actual=sim.scene.body_mass(&view,"m",size).unwrap();
            assert!((actual-mass).abs()<1e-6,"revision {seq}: {actual} vs {mass}");
            let loads=sim.scene.loads(&view,"m",size).unwrap();
            if fields["CollisionFidelity"]==2 {
                assert!(loads.moving_mesh.is_none());
            } else {
                let scale=size[0]/6.;
                assert!((loads.center_offset()[0]+scale*2./3.).abs()<1e-8);
                assert!((loads.mesh_tensor.unwrap()[0][1]-scale*8./27.).abs()<1e-8);
            }
        }
        let seq=store.view().sequence()+1;
        let rows=vec![json!({"kind":"set","sequence":seq,"id":"m","fields":{
            "InitialSize":[6,2,4],"UnscaledVolume":12.,"UnscaledCofm":[0.5,0,0]
        }})];
        store.apply_delta(&json!({"version":1,"delta":true,"sequence":seq,"actions":rows})).unwrap();
        sim.observe_scene_actions(&rows);
        sim.refresh_scene(&store.view(),&parents);
        let loads=sim.scene.loads(&store.view(),"m",size).unwrap();
        assert_eq!(loads.mass,48.);
        assert_eq!(loads.center_offset(),[1.,0.,0.]);
        for (fields,x) in [
            (json!({"CenterOfMass":{"$vector3":[0.25,0,0]}}),0.25),
            (json!({"UnscaledCofm":[-0.5,0,0]}),-1.),
            (json!({"CenterOfMass":[0,0,0]}),0.),
            (json!({"CenterOfMass":null}),-1.),
        ] {
            let seq=store.view().sequence()+1;
            let rows=vec![json!({"kind":"set","sequence":seq,"id":"m","fields":fields})];
            store.apply_delta(&json!({"version":1,"delta":true,"sequence":seq,"actions":rows})).unwrap();
            sim.observe_scene_actions(&rows);
            sim.refresh_scene(&store.view(),&parents);
            let loads=sim.scene.loads(&store.view(),"m",size).unwrap();
            assert_eq!(loads.center_offset(),[x,0.,0.],"revision {seq}");
        }
    }

    #[test]
    fn owned_mesh_missing_volume_uses_solid_platforms_not_gap() {
        let parents=HashMap::from([("MeshPart".into(),"TriangleMeshPart".into()),
            ("TriangleMeshPart".into(),"BasePart".into())]);
        for (kind,volume,reported) in [(1,32.,false),(3,24.,false),(5,26.,false),(3,23.,true)] {
            let store=created(json!([
                {"id":"ws","class_name":"Workspace","properties":{"Gravity":120.}},
                {"id":"m","class_name":"MeshPart","parent":"ws","received_creation_complete":true,
                    "properties":{"Anchored":false,"CanCollide":true,"Size":{"$vector3":[6,2,4]},
                    "PhysicalConfigData":{"$bytes_hex":platform_hex(kind)},"CollisionFidelity":0,
                    "InitialSize":{"$vector3":[6,2,4]},
                    "UnscaledVolume":if reported {json!(volume)} else {Value::Null},
                    "CustomPhysicalProperties":{"$physical_properties":[2,0,0,1,1]}}}
            ]));
            let view=store.view();
            let mut scene=Scene::build(&view,&parents);
            let mut grid=crate::save_game::terrain::Liquid::default();
            grid.receive(&water_packet(&[1,255,0,0,0,129,7,0]));
            scene.water=Some(Arc::new(grid));
            let size=[6.,2.,4.];
            let mass=scene.body_mass(&view,"m",size).unwrap();
            assert!((mass-2.*volume).abs()<1e-6,"kind {kind}: mass {mass}");
            let loads=scene.loads(&view,"m",size).unwrap();
            assert!((loads.mesh_volume.unwrap()-volume).abs()<1e-6);
            if kind == 3 {
                // The right platform is a ramp with half the left box's mass.
                let center = loads.center_offset();
                for (actual,expected) in center.into_iter().zip([-2./3.,-1./9.,2./9.]) {
                    assert!((actual-expected).abs()<1e-8,"center {center:?}");
                }
                let tensor = loads.mesh_tensor.as_ref().unwrap();
                assert!((tensor[0][1]-8./27.).abs()<1e-8);
                assert!((tensor[0][2]+16./27.).abs()<1e-8);
            } else if kind == 1 {
                let tensor = loads.mesh_tensor.as_ref().expect("missing platform inertia");
                for (i,expected) in [5./3.,17./3.,14./3.].into_iter().enumerate() {
                    assert!((tensor[i][i]-expected).abs()<1e-8,"tensor {tensor:?}");
                }
            }
            let mut p=PartFrame{id:1,position:[-4.,4.,4.],rotation:rove_client_core::physics::IDENTITY_ROTATION,
                linear:[0.;3],angular:[0.;3]};
            assert!(loads.water_step(scene.water.as_ref().unwrap(),&mut p,size,120.,1./240.,false));
            assert_eq!(p.angular,[0.;3]);
        }
    }

    #[test]
    fn owned_mesh_mass_revisions_and_water_use_scaled_volume() {
        let mut store=created(json!([
            {"id":"ws","class_name":"Workspace","properties":{"Gravity":120.}},
            {"id":"m","class_name":"MeshPart","parent":"ws","received_creation_complete":true,
                "properties":{"CollisionFidelity":2,"Size":{"$vector3":[4,2,2]},"Mass":9.,
                    "InitialSize":{"$vector3":[2,2,2]},"UnscaledVolume":1.,
                    "CustomPhysicalProperties":{"$physical_properties":[1,0,0,1,1]}}}
        ]));
        let mut scene=Scene::default();
        let size=[4.,2.,2.];
        assert_eq!(scene.body_mass(&store.view(),"m",size),Ok(9.));
        for (seq,fields,want) in [(3,json!({"UnscaledVolume":3.}),6.),(4,json!({"Mass":7.}),7.),
            (5,json!({"InitialSize":{"$vector3":[4,2,2]}}),3.)] {
            store.apply_delta(&json!({"version":1,"delta":true,"sequence":seq,"actions":[
                {"kind":"set","sequence":seq,"id":"m","fields":fields}
            ]})).unwrap();
            assert_eq!(scene.body_mass(&store.view(),"m",size),Ok(want));
        }
        let mut grid=crate::save_game::terrain::Liquid::default();
        grid.receive(&water_packet(&[1,255,0,0,0,129,7,0]));
        scene.water=Some(Arc::new(grid));
        let loads=scene.loads(&store.view(),"m",size).unwrap();
        let mut p=PartFrame{id:1,position:[-4.,4.,4.],rotation:rove_client_core::physics::IDENTITY_ROTATION,
            linear:[0.;3],angular:[0.;3]};
        assert!(loads.water_step(loads.water.as_ref().unwrap(),&mut p,size,120.,1./240.,false));
        assert!((p.linear[1]-0.5).abs()<1e-8,"{p:?}");
    }

    #[test]
    fn owned_block_mesh_falls_and_resized_mesh_uses_received_volume() {
        let parents=HashMap::from([("MeshPart".into(),"TriangleMeshPart".into()),
            ("TriangleMeshPart".into(),"BasePart".into())]);
        let block=json!({"$bytes_hex":"43534750485300000000424c4f434b"});
        for (config,volume,expected) in [(block,json!({"$number":"nan"}),32.),
            (Value::Null,json!(2.),8.)] {
            let store=created(json!([
                {"id":"ws","class_name":"Workspace","properties":{"Gravity":120.}},
                {"id":"floor","class_name":"MeshPart","parent":"ws","received_creation_complete":true,
                    "properties":{"Anchored":true,"CanCollide":true,"Size":{"$vector3":[40,2,40]},
                        "PhysicalConfigData":"CSGPHS\u{0}\u{0}\u{0}\u{0}BLOCK",
                        "CustomPhysicalProperties":{"$physical_properties":[1,0,0,1,1]},
                        "CFrame":{"position":[0,-1,0],"rotation_id":2}}},
                {"id":"1:1","class_name":"MeshPart","parent":"ws","received_creation_complete":true,
                    "properties":{"Anchored":false,"CanCollide":true,"Size":{"$vector3":[4,2,2]},
                        "PhysicalConfigData":config,"CollisionFidelity":if config.is_null(){2}else{0},
                        "UnscaledVolume":volume,"InitialSize":{"$vector3":[2,2,2]},
                        "UnscaledCofm":{"$vector3":[0,0,0]},"NetworkOwnerV3":9,
                        "CustomPhysicalProperties":{"$physical_properties":[2,0,0,1,1]}}}
            ]));
            let view=store.view();
            let mut owner=OwnedPartPoses::default();
            owner.observe(&[json!({"kind":"OwnedPartCFrame","instance_id":"1:1","received_sequence":view.sequence(),
                "created_sequence":view.read_only_node("1:1").unwrap().created_sequence(),"received_owner":9,
                "cframe":{"$cframe":{"position":[0,2,0],"rotation":[1,0,0,0,1,0,0,0,1]}}})]);
            owner.advance(&view,&parents,9,true,0.);
            let step=owner.advance(&view,&parents,9,true,0.2);
            assert_eq!(step.parts.len(),1,"{:?}",owner.simulation.skipped);
            let p=&step.parts[0];
            assert!((p.position[1]-1.).abs()<1e-6 && p.linear[1].abs()<1e-6,"{p:?}");
            assert_eq!(owner.simulation.scene.body_mass(&view,"1:1",[4.,2.,2.]),Ok(expected));
        }
    }

    #[test]
    fn owned_mesh_pieces_preserve_the_gap_between_platforms() {
        check_mesh_platforms(1);
    }

    #[test]
    fn owned_mesh_pieces_preserve_a_ramp_beside_a_box() {
        check_mesh_platforms(3);
    }

    #[test]
    fn owned_mesh_pieces_sweep_a_trapezoid_beside_a_box() {
        check_mesh_platforms(5);
    }

    use crate::physical_config::tests::platform_hex;

    #[test]
    fn owned_compound_mesh_fidelity_selects_the_same_gap_for_touches_and_motion() {
        let parents=HashMap::from([("MeshPart".into(),"TriangleMeshPart".into()),
            ("TriangleMeshPart".into(),"BasePart".into())]);
        let hex=platform_hex(1);
        for (mode,closed) in [(json!(0),false),(json!({"$enum":{"value":1}}),true),
            (json!(2),true),(json!(3),false),(json!(1),true)] {
            let store=created(json!([
                {"id":"ws","class_name":"Workspace","properties":{}},
                {"id":"floor","class_name":"MeshPart","parent":"ws","received_creation_complete":true,
                    "properties":{"Anchored":true,"CanCollide":true,"CanTouch":true,"Size":{"$vector3":[24,2,8]},
                        "PhysicalConfigData":{"$bytes_hex":hex},"CollisionFidelity":mode,
                        "CFrame":{"position":[0,0,0],"rotation_id":2}}},
                {"id":"t","class_name":"TouchTransmitter","parent":"floor","properties":{}},
                {"id":"1:1","class_name":"MeshPart","parent":"ws","received_creation_complete":true,
                    "properties":{"Anchored":false,"CanCollide":true,"Size":{"$vector3":[24,2,8]},
                        "PhysicalConfigData":{"$bytes_hex":hex},"CollisionFidelity":mode,"Mass":4.}}
            ]));
            let view=store.view();
            let mut scene=Scene::build(&view,&parents);
            let mut grid=crate::save_game::terrain::Liquid::default();
            grid.receive(&water_packet(&[1,255,0,0,0,129,7,0]));
            scene.water=Some(Arc::new(grid));
            let probe=PosedPrimitive{position:[0.;3],rotation:rove_client_core::physics::IDENTITY_ROTATION,
                size:[2.;3],shape:1};
            assert_eq!(scene.listeners[0].overlaps(&probe),closed,"{mode}");
            let hits=scene.geometry_in(&view,"1:1","ws",[2.;3],([0.;3],[0.;3]),&[]).unwrap();
            assert_eq!(!hits.is_empty(),closed,"{mode}");
            let loads=scene.loads(&view,"1:1",[24.,2.,8.]).unwrap();
            let mut p=PartFrame{id:1,position:[-4.,4.,4.],rotation:probe.rotation,linear:[0.;3],angular:[0.;3]};
            assert_eq!(loads.water_step(scene.water.as_ref().unwrap(),&mut p,[24.,2.,8.],120.,1./240.,false),closed,"{mode}");
        }
    }

    #[test]
    fn fully_wet_owned_mesh_uses_received_inertia_and_buoyancy_center() {
        let mut grid=crate::save_game::terrain::Liquid::default();
        grid.receive(&water_packet(&[1,255,0,0,0,129,7,0]));
        let tensor=[[0.25,0.,0.],[0.,0.25,0.],[0.,0.,0.25]];
        let inverse=crate::rust_host::frame_phases::local_physics::inverse_wedge_tensor(tensor,4.).unwrap();
        let loads=crate::owned_part_dynamics::Loads {
            mass:4.,mesh_volume:Some(4.),mesh_tensor:Some(Box::new(tensor)),
            wedge:Some(Box::new(([0.5,0.,0.],inverse))),..Default::default()
        };
        let mut frame=PartFrame{id:1,position:[-4.,4.,4.],rotation:rove_client_core::physics::IDENTITY_ROTATION,
            linear:[0.;3],angular:[4.,0.,0.]};
        let h=1./240.;
        assert!(loads.water_step(&grid,&mut frame,[2.;3],120.,h,false));
        assert_eq!(frame.linear,[0.,120.*h,0.]);
        assert_eq!(frame.angular[2],0.);
        let expected=4./(1.+0.3*h*2.)/(1.+8.*h);
        assert!((frame.angular[0]-expected).abs()<1e-9,"{frame:?}");
    }

    #[test]
    fn owned_water_drag_uses_wet_spin_and_off_center_slip() {
        let mut grid=crate::save_game::terrain::Liquid::default();
        grid.receive(&water_packet(&[1,255,0,0,0,129,7,0]));
        let size=[2.,2.,2.];
        let loads=crate::owned_part_dynamics::Loads {
            mass:8.,inverse_moments:[3./16.;3],..Default::default()
        };
        let mut frame=PartFrame{id:1,position:[-4.,4.,4.],rotation:rove_client_core::physics::IDENTITY_ROTATION,
            linear:[0.;3],angular:[0.,0.,6.]};
        let h=1./240.;
        assert!(loads.water_step(&grid,&mut frame,size,0.,h,false));
        let drag=0.3*h*24_f64.sqrt();
        let expected=6./(1.+drag)/(1.+8.*h);
        assert!((frame.angular[2]-expected).abs()<1e-9,"{frame:?}");
        assert_eq!(frame.linear,[0.;3]);
        frame.position[1]=8.;
        frame.angular=[0.,0.,6.];
        assert!(loads.water_step(&grid,&mut frame,size,0.,h,false));
        assert!(frame.linear[0]<0. && frame.angular[2]<6./(1.+4.*h),"{frame:?}");
        assert!(frame.linear[0]+0.5*frame.angular[2]>0.,"drag reversed slip");
    }

    #[test]
    fn owned_compound_mesh_water_excludes_the_gap() {
        let size=[24.,2.,4.];
        let mut grid=crate::save_game::terrain::Liquid::default();
        grid.receive(&water_packet(&[1,255,0,0,0,129,7,0]));
        for (kind,fraction) in [(1,0.5),(5,5./13.)] {
            let pieces=crate::physical_config::hulls(&json!({"$bytes_hex":platform_hex(kind)})).unwrap();
            let mesh=crate::rust_host::geometry::FixedGeometry::from_hulls(pieces.scaled_to(size));
            let loads=crate::owned_part_dynamics::Loads {moving_mesh:Some(Arc::new(mesh)),
                mass:10.,mesh_volume:Some(10./fraction),..Default::default()};
            let mut p=PartFrame{id:1,position:[-4.,4.,4.],rotation:rove_client_core::physics::IDENTITY_ROTATION,
                linear:[0.;3],angular:[0.;3]};
            assert!(!loads.water_step(&grid,&mut p,size,120.,1./240.,false),"{p:?}");
            p.position[0]=-12.;
            assert!(loads.water_step(&grid,&mut p,size,120.,1./240.,false));
            assert!((p.linear[1]-0.5).abs()<1e-8,"{p:?}");
            let sample=|center,rotation|crate::rust_host::geometry::terrain_voxels::water::received_mesh(
                &grid,loads.moving_mesh.as_ref().unwrap(),center,rotation,size,None).unwrap();
            let wet=sample(p.position,&p.rotation);
            let y=if kind==5 {3.8} else {4.};
            assert!((wet.center[0]+4.).abs()<1e-8 && (wet.center[1]-y).abs()<1e-8,"{wet:?}");
            // Rotate the right foot into +Z, with its bottom half underwater.
            let half=sample([-4.,8.,-4.],&[0.,0.,-1.,0.,1.,0.,1.,0.,0.]);
            assert!((half.fraction-0.25).abs()<1e-8 && (half.center[2]-4.).abs()<1e-8,"{half:?}");
            let slope=if kind==5 {5./26.} else {0.25};
            assert!((half.gradient-slope).abs()<1e-8,"{half:?}");
        }
    }

    #[test]
    fn owned_compound_mesh_balances_on_convex_mesh_deck() {
        let parents=HashMap::from([("MeshPart".into(),"TriangleMeshPart".into()),
            ("TriangleMeshPart".into(),"BasePart".into())]);
        // A trapezoidal deck. Its top spans the gap between both feet,
        // but neither foot alone contains the moving center of mass.
        let mut words=vec![2u32,0,0,2,0,24];
        for i in 0..8 {
            let y=((i>>1)&1) as f32;
            let p=[(2.*(i&1) as f32-1.)*(1.-0.125*y),y,((i>>2)&1) as f32];
            words.extend(p.map(f32::to_bits));
        }
        let mut data=vec![0u32,8,0,8,0,words.len() as u32*4,0,0,0];
        data.extend([-1f32,0.,0.,1.,1.,1.].map(f32::to_bits));
        data.extend(words);
        let mut raw=b"CSGPHS\x08\0\0\0\x02\0".to_vec();
        let bytes:Vec<_>=data.into_iter().flat_map(u32::to_le_bytes).collect();
        raw.extend(zstd::stream::encode_all(bytes.as_slice(),1).unwrap());
        let deck:String=raw.iter().map(|b|format!("{b:02x}")).collect();
        let store=created(json!([
            {"id":"ws","class_name":"Workspace","properties":{"Gravity":120.}},
            {"id":"deck","class_name":"MeshPart","parent":"ws","received_creation_complete":true,
                "properties":{"Anchored":true,"CanCollide":true,"Size":{"$vector3":[32,2,12]},
                    "PhysicalConfigData":{"$bytes_hex":deck},"CustomPhysicalProperties":{"$physical_properties":[1,0,0,1,1]},
                    "CFrame":{"position":[0,-1,0],"rotation_id":2}}},
            {"id":"1:1","class_name":"MeshPart","parent":"ws","received_creation_complete":true,
                "properties":{"Anchored":false,"CanCollide":true,"Size":{"$vector3":[24,2,8]},
                    "PhysicalConfigData":{"$bytes_hex":platform_hex(5)},"NetworkOwnerV3":9,
                    "CustomPhysicalProperties":{"$physical_properties":[1,0,0,1,1]}}}
        ]));
        let view=store.view();
        let mut owner=OwnedPartPoses::default();
        owner.observe(&[json!({"kind":"OwnedPartCFrame","instance_id":"1:1","received_sequence":view.sequence(),
            "created_sequence":view.read_only_node("1:1").unwrap().created_sequence(),"received_owner":9,
            "cframe":{"$cframe":{"position":[0,2,0],"rotation":[1,0,0,0,1,0,0,0,1]}}})]);
        owner.advance(&view,&parents,9,true,0.);
        for t in [0.2,0.4,0.6] {
            let step=owner.advance(&view,&parents,9,true,t);
            assert_eq!(step.parts.len(),1,"{:?}",owner.simulation.skipped);
            let p=&step.parts[0];
            assert!((p.position[1]-1.).abs()<1e-5 && p.linear[1].abs()<1e-5 &&
                p.angular.iter().all(|v|v.abs()<1e-5),"{p:?}");
        }
    }

    #[test]
    fn owned_compound_mesh_moving_pair_respects_gap_in_both_orders() {
        let parents=HashMap::from([("Part".into(),"BasePart".into()),
            ("MeshPart".into(),"TriangleMeshPart".into()),("TriangleMeshPart".into(),"BasePart".into())]);
        for (mesh,part) in [("1:1","1:2"),("1:2","1:1")] {
            let store=created(json!([
                {"id":"ws","class_name":"Workspace","properties":{"Gravity":0.}},
                {"id":part,"class_name":"Part","parent":"ws","received_creation_complete":true,
                    "properties":{"Anchored":false,"CanCollide":true,"Size":{"$vector3":[2,2,2]},
                        "Mass":4.,"NetworkOwnerV3":9}},
                {"id":mesh,"class_name":"MeshPart","parent":"ws","received_creation_complete":true,
                    "properties":{"Anchored":false,"CanCollide":true,"Size":{"$vector3":[24,2,8]},
                        "PhysicalConfigData":{"$bytes_hex":platform_hex(5)},"NetworkOwnerV3":9,"Mass":4.}}
            ]));
            let view=store.view();
            for x in [0,-8] {
                let mut owner=OwnedPartPoses::default();
                for (id,pos) in [(part,[x,0,0]),(mesh,[0,4,0])] {
                    owner.observe(&[json!({"kind":"OwnedPartCFrame","instance_id":id,"received_sequence":view.sequence(),
                        "created_sequence":view.read_only_node(id).unwrap().created_sequence(),"received_owner":9,
                        "cframe":{"$cframe":{"position":pos,"rotation":[1,0,0,0,1,0,0,0,1]}}})]);
                }
                owner.advance(&view,&parents,9,true,0.);
                owner.simulation.bodies.get_mut(mesh).unwrap().frame.linear[1]=-40.;
                let step=owner.advance(&view,&parents,9,true,0.2);
                assert_eq!(step.parts.len(),2,"{x} {:?}",owner.simulation.skipped);
                let a=&owner.simulation.bodies[mesh].frame;
                let b=&owner.simulation.bodies[part].frame;
                assert!((a.linear[1]+b.linear[1]+40.).abs()<1e-6);
                if x==0 {assert!((a.position[1]+4.).abs()<1e-6 && b.linear==[0.;3],"{a:?} {b:?}");}
                else {assert!(b.linear[1]< -1. && a.angular[2]< -0.1,"{a:?} {b:?}");}
            }
        }
    }

    #[test]
    fn owned_roller_balances_across_a_mesh_opening_on_cap_and_side() {
        let parents=HashMap::from([("Part".into(),"BasePart".into()),
            ("MeshPart".into(),"TriangleMeshPart".into()),("TriangleMeshPart".into(),"BasePart".into())]);
        for kind in [1,5] {
        for (shape,side) in [(2,false),(2,true),(5,true)] {
        let (size,rotation) = if shape == 5 {
            ([2,14,2],[0,-1,0,1,0,0,0,0,1])
        } else if side {
            ([12,2,2],[1,0,0,0,1,0,0,0,1])
        } else {
            ([2,12,12],[0,-1,0,1,0,0,0,0,1])
        };
        let store=created(json!([
            {"id":"ws","class_name":"Workspace","properties":{"Gravity":120.}},
            {"id":"deck","class_name":"MeshPart","parent":"ws","received_creation_complete":true,
                "properties":{"Anchored":true,"CanCollide":true,"Size":{"$vector3":[24,2,8]},
                    "PhysicalConfigData":{"$bytes_hex":platform_hex(kind)},
                    "CustomPhysicalProperties":{"$physical_properties":[1,0,0,1,1]},
                    "CFrame":{"position":[0,-1,0],"rotation_id":2}}},
            {"id":"1:1","class_name":"Part","parent":"ws","received_creation_complete":true,
                "properties":{"Anchored":false,"CanCollide":true,"Shape":shape,"Size":{"$vector3":size},
                    "NetworkOwnerV3":9,"CustomPhysicalProperties":{"$physical_properties":[1,0,0,1,1]}}}
        ]));
        let view=store.view();
        for x in [-3_f64,-1.,1.,3.] {
            for height in [1.,2.] {
                let mut owner=OwnedPartPoses::default();
                owner.observe(&[json!({"kind":"OwnedPartCFrame","instance_id":"1:1","received_sequence":view.sequence(),
                    "created_sequence":view.read_only_node("1:1").unwrap().created_sequence(),"received_owner":9,
                    "cframe":{"$cframe":{"position":[x,height,0],"rotation":rotation}}})]);
                owner.advance(&view,&parents,9,true,0.);
                let step=owner.advance(&view,&parents,9,true,0.2);
                assert_eq!(step.parts.len(),1,"{kind} {shape} {side} {x} {height} {:?}",owner.simulation.skipped);
                let p=&step.parts[0];
                if x.abs()<2. {
                    assert!((p.position[1]-1.).abs()<1e-5 && p.angular.iter().all(|v|v.abs()<1e-5),
                        "{x} {height} {p:?}");
                } else {
                    assert!(x*p.angular[2]>0.1 && p.position[1]<0.99,"{x} {height} {p:?}");
                }
            }
        }
        }
        }
    }

    #[test]
    fn owned_compound_mesh_balances_only_when_both_feet_reach_the_deck() {
        let parents=HashMap::from([("Part".into(),"BasePart".into()),
            ("MeshPart".into(),"TriangleMeshPart".into()),("TriangleMeshPart".into(),"BasePart".into())]);
        for (sign,height) in [(-1.,2.),(1.,2.),(-1.,1.),(1.,1.)] {
          for (round,offset) in [(false,6.),(true,6.),(true,2.)] {
            // At offset 2 the cap reaches both feet with unequal areas.
            // At offset 6 the deck ends inside the gap for either shape.
            let (shape,size,rotation) = if round {
                (2,[2,16,16],[0,-1,0,1,0,0,0,0,1])
            } else {
                (1,[16,2,12],[1,0,0,0,1,0,0,0,1])
            };
            let store=created(json!([
                {"id":"ws","class_name":"Workspace","properties":{"Gravity":120.}},
                {"id":"deck","class_name":"Part","parent":"ws","received_creation_complete":true,
                    "properties":{"Anchored":true,"CanCollide":true,"Shape":shape,"Size":{"$vector3":size},
                        "CustomPhysicalProperties":{"$physical_properties":[1,0,0,1,1]},
                        "CFrame":{"position":[sign*offset,-1,0],"rotation":rotation}}},
                {"id":"1:1","class_name":"MeshPart","parent":"ws","received_creation_complete":true,
                    "properties":{"Anchored":false,"CanCollide":true,"Size":{"$vector3":[24,2,8]},
                        "PhysicalConfigData":{"$bytes_hex":platform_hex(5)},"NetworkOwnerV3":9,
                        "CustomPhysicalProperties":{"$physical_properties":[1,0,0,1,1]}}}
            ]));
            let view=store.view();
            let mut owner=OwnedPartPoses::default();
            owner.observe(&[json!({"kind":"OwnedPartCFrame","instance_id":"1:1","received_sequence":view.sequence(),
                "created_sequence":view.read_only_node("1:1").unwrap().created_sequence(),"received_owner":9,
                "cframe":{"$cframe":{"position":[0,height,0],"rotation":[1,0,0,0,1,0,0,0,1]}}})]);
            owner.advance(&view,&parents,9,true,0.);
            let step=owner.advance(&view,&parents,9,true,0.2);
            assert_eq!(step.parts.len(),1,"{:?}",owner.simulation.skipped);
            let p=&step.parts[0];
            if offset == 2. {
                assert!(p.angular.iter().all(|v|v.abs()<1e-5) && (p.position[1]-1.).abs()<1e-5,
                    "{sign} {height} {p:?}");
            } else {
                assert!(sign*p.angular[2]>0.1 && p.position[1]<0.99,"{sign} {height} {p:?}");
            }
          }
        }
    }

    #[test]
    fn owned_compound_mesh_falls_around_post_and_lands_on_deck() {
        let parents=HashMap::from([("Part".into(),"BasePart".into()),
            ("MeshPart".into(),"TriangleMeshPart".into()),("TriangleMeshPart".into(),"BasePart".into())]);
        for width in [2,32] {
            let store=created(json!([
                {"id":"ws","class_name":"Workspace","properties":{"Gravity":120.,"TouchesUseCollisionGroups":false}},
                {"id":"2:1","class_name":"Part","parent":"ws","received_creation_complete":true,
                    "properties":{"Anchored":true,"CanTouch":true,"CanCollide":false,"Size":{"$vector3":[2,1,2]},
                        "CFrame":{"position":[0,0,0],"rotation_id":2}}},
                {"id":"2:2","class_name":"Part","parent":"ws","received_creation_complete":true,
                    "properties":{"Anchored":true,"CanTouch":true,"CanCollide":false,"Size":{"$vector3":[2,1,2]},
                        "CFrame":{"position":[-8,0,0],"rotation_id":2}}},
                {"id":"3:1","class_name":"TouchTransmitter","parent":"2:1","properties":{}},
                {"id":"3:2","class_name":"TouchTransmitter","parent":"2:2","properties":{}},
                {"id":"floor","class_name":"Part","parent":"ws","received_creation_complete":true,
                    "properties":{"Anchored":true,"CanCollide":true,"Size":{"$vector3":[width,2,12]},
                        "CustomPhysicalProperties":{"$physical_properties":[1,0,0,1,1]},
                        "CFrame":{"position":[0,-1,0],"rotation_id":2}}},
                {"id":"1:1","class_name":"MeshPart","parent":"ws","received_creation_complete":true,
                    "properties":{"Anchored":false,"CanCollide":true,"Size":{"$vector3":[24,2,8]},
                        "PhysicalConfigData":{"$bytes_hex":platform_hex(5)},"NetworkOwnerV3":9,"CanTouch":true,
                        "CustomPhysicalProperties":{"$physical_properties":[1,0,0,1,1]}}}
            ]));
            let view=store.view();
            let mut owner=OwnedPartPoses::default();
            owner.observe(&[json!({"kind":"OwnedPartCFrame","instance_id":"1:1","received_sequence":view.sequence(),
                "created_sequence":view.read_only_node("1:1").unwrap().created_sequence(),"received_owner":9,
                "cframe":{"$cframe":{"position":[0,2,0],"rotation":[1,0,0,0,1,0,0,0,1]}}})]);
            owner.advance(&view,&parents,9,true,0.);
            for t in [0.2,0.4] {
                let step=owner.advance(&view,&parents,9,true,t);
                assert_eq!(step.parts.len(),1,"{width} {:?}",owner.simulation.skipped);
                let p=&step.parts[0];
                let (y,v)=if width==2 {(2.-60.*t*t,-120.*t)} else {(1.,0.)};
                assert!((p.position[1]-y).abs()<1e-5 && (p.linear[1]-v).abs()<1e-5 &&
                    p.angular.iter().all(|v|v.abs()<1e-5),"{width} {p:?}");
            }
            let sim=&owner.simulation;
            assert_eq!((sim.begins,sim.ends),(1,u64::from(width==2)),"{:?}",sim.contact_samples);
            assert!(sim.contact_samples.iter().all(|v|v["target"]=="2:2"));
        }
    }

    fn check_mesh_platforms(kind:u8) {
        let ramp=kind==3;
        let hex=platform_hex(kind);
        let parents=HashMap::from([("Part".into(),"BasePart".into()),
            ("MeshPart".into(),"TriangleMeshPart".into()),("TriangleMeshPart".into(),"BasePart".into())]);
        let mut store=created(json!([
            {"id":"ws","class_name":"Workspace","properties":{"Gravity":120.}},
            {"id":"floor","class_name":"MeshPart","parent":"ws","received_creation_complete":true,
                "properties":{"Anchored":true,"CanCollide":true,"Size":{"$vector3":[24,2,8]},
                    "PhysicalConfigData":{"$bytes_hex":hex},
                    "CustomPhysicalProperties":{"$physical_properties":[1,0,0,1,1]},
                    "CFrame":{"position":[0,-1,0],"rotation":[0,0,1,0,1,0,-1,0,0]}}},
            {"id":"1:1","class_name":"Part","parent":"ws","received_creation_complete":true,
                "properties":{"Shape":1,"Size":{"$vector3":[2,2,2]},"NetworkOwnerV3":9,
                    "CustomPhysicalProperties":{"$physical_properties":[1,0,0,1,1]}}}
        ]));
        let view=store.view();
        for (x,z) in [(-2.5,-8),(2.5,-8),(0.,0),(0.,8),(0.,-8)] {
            if ramp && z==-8 && x==0. {continue;}
            let mut owner=OwnedPartPoses::default();
            owner.observe(&[json!({"kind":"OwnedPartCFrame","instance_id":"1:1","received_sequence":view.sequence(),
                "created_sequence":view.read_only_node("1:1").unwrap().created_sequence(),"received_owner":9,
                "cframe":{"$cframe":{"position":[x,2,z],"rotation":[1,0,0,0,1,0,0,0,1]}}})]);
            owner.advance(&view,&parents,9,true,0.);
            let step=owner.advance(&view,&parents,9,true,0.18);
            assert_eq!(step.parts.len(),1,"{z} {:?}",owner.simulation.skipped);
            let p=&step.parts[0];
            if kind==5 && z==-8 && x!=0. {
                assert!(p.linear[0]*x>0.1 && p.position[1]<0.95,"{p:?}");
                continue;
            }
            if ramp && z==-8 && x>0. {
                assert!(p.linear[0]< -0.1 && p.position[1]>0.3,"{p:?}");
                continue;
            }
            let (y,v)=if z==0 || (ramp && z==-8) {(0.056,-21.6)} else {(1.,0.)};
            assert!((p.position[1]-y).abs()<1e-6 && (p.linear[1]-v).abs()<1e-6,"{z} {p:?}");
        }
        let mut sim=Simulation::default();
        sim.refresh_scene(&view,&parents);
        let query=|sim:&Simulation,v:&WorldView|sim.scene.geometry_in(v,"1:1","ws",[2.;3],([0.;3],[0.;3]),&[]);
        assert!(query(&sim,&view).unwrap().is_empty());
        // Invalidate a cached decomposition, then switch to explicit Box.
        for (seq,fields) in [(view.sequence()+1,json!({"PhysicalConfigData":{"$bytes_hex":"00"}})),
            (view.sequence()+2,json!({"CollisionFidelity":2}))] {
            let rows=vec![json!({"kind":"set","sequence":seq,"id":"floor","fields":fields})];
            store.apply_delta(&json!({"version":1,"delta":true,"sequence":seq,"actions":rows})).unwrap();
            sim.observe_scene_actions(&rows);
            let current=store.view();
            sim.refresh_scene(&current,&parents);
            assert_eq!(current.get_property("floor","CFrame"),view.get_property("floor","CFrame"));
            if fields.get("CollisionFidelity").is_some() {
                assert_eq!(query(&sim,&current).unwrap().len(),1);
            } else {
                assert_eq!(query(&sim,&current).unwrap_err(),"nearby_collision_geometry_unsupported");
            }
        }
    }

    #[test]
    fn owned_shaped_subclasses_land_on_explicit_box_meshes() {
        let parents=HashMap::from([("Part".into(),"BasePart".into()),("Seat".into(),"Part".into()),
            ("SpawnLocation".into(),"Part".into()),("SkateboardPlatform".into(),"Part".into()),
            ("MeshPart".into(),"TriangleMeshPart".into()),("TriangleMeshPart".into(),"BasePart".into()),
            ("UnionOperation".into(),"PartOperation".into()),("PartOperation".into(),"TriangleMeshPart".into())]);
        for (class,shape,floor) in [("Part",1,"MeshPart"),("Seat",2,"Part"),
            ("SpawnLocation",3,"UnionOperation"),("SkateboardPlatform",0,"MeshPart")] {
            let store=created(json!([
                {"id":"ws","class_name":"Workspace","properties":{"Gravity":120.}},
                {"id":"floor","class_name":floor,"parent":"ws","received_creation_complete":true,
                    "properties":{"Anchored":true,"CanCollide":true,"Size":{"$vector3":[40,2,40]},
                        "CollisionFidelity":{"$enum":{"type":"CollisionFidelity","value":2}},
                        "CustomPhysicalProperties":{"$physical_properties":[1,0,0,1,1]},
                        "CFrame":{"position":[0,-1,0],"rotation_id":2}}},
                {"id":"1:1","class_name":class,"parent":"ws","received_creation_complete":true,
                    "properties":{"Mass":1.,"Shape":shape,"Size":{"$vector3":[4,4,4]},"NetworkOwnerV3":9,
                        "CanCollide":true,"Anchored":false,"CustomPhysicalProperties":{"$physical_properties":[1,0,0,1,1]}}}
            ]));
            let view=store.view();
            let mut owner=OwnedPartPoses::default();
            owner.observe(&[json!({"kind":"OwnedPartCFrame","instance_id":"1:1","received_sequence":view.sequence(),
                "created_sequence":view.read_only_node("1:1").unwrap().created_sequence(),"received_owner":9,
                "cframe":{"$cframe":{"position":[0,2.5,0],"rotation":[1,0,0,0,1,0,0,0,1]}}})]);
            owner.advance(&view,&parents,9,true,0.);
            let step=owner.advance(&view,&parents,9,true,0.15);
            assert_eq!(step.parts.len(),1,"{class} {floor} {:?}",owner.simulation.skipped);
            let p=&step.parts[0];
            assert!((p.position[1]-2.).abs()<1e-6 && p.linear[1].abs()<1e-7,"{class} {floor} {p:?}");
        }
    }

    #[test]
    fn owned_wedges_fall_land_and_spin_about_mass_center() {
        let parents = HashMap::from([("Part".into(),"BasePart".into()),("WedgePart".into(),"BasePart".into()),
            ("CornerWedgePart".into(),"BasePart".into())]);
        for (class,shape) in [("Part",3),("Part",4),("WedgePart",3),("CornerWedgePart",4)] {
            let store = created(json!([
                {"id":"ws","class_name":"Workspace","properties":{"Gravity":120.}},
                {"id":"floor","class_name":"Part","parent":"ws","received_creation_complete":true,
                    "properties":{"Anchored":true,"Size":{"$vector3":[40,2,40]},
                        "CustomPhysicalProperties":{"$physical_properties":[1,0,0,1,1]},
                        "CFrame":{"position":[0,-1,0],"rotation_id":2}}},
                {"id":"1:1","class_name":class,"parent":"ws","received_creation_complete":true,
                    "properties":{"Mass":1.,"Shape":shape,"Size":{"$vector3":[4,4,4]},"NetworkOwnerV3":9,
                        "CustomPhysicalProperties":{"$physical_properties":[1,0,0,1,1]}}}
            ]));
            let view = store.view();
            for spin in [false,true] {
                let mut owner = OwnedPartPoses::default();
                let y = if spin {20.} else {2.5};
                owner.observe(&[json!({"kind":"OwnedPartCFrame","instance_id":"1:1","received_sequence":view.sequence(),
                    "created_sequence":view.read_only_node("1:1").unwrap().created_sequence(),"received_owner":9,
                    "cframe":{"$cframe":{"position":[0,y,0],"rotation":[1,0,0,0,1,0,0,0,1]}}})]);
                owner.advance(&view,&parents,9,true,0.);
                if spin { owner.simulation.bodies.get_mut("1:1").unwrap().frame.angular=[3.,5.,-2.]; }
                let t = 0.15;
                let step = owner.advance(&view,&parents,9,true,t);
                assert_eq!(step.parts.len(),1,"{class} {shape} {:?}",owner.simulation.skipped);
                let p = &step.parts[0];
                if spin {
                    let offset = if shape==3 {[0.,-2./3.,2./3.]} else {[0.5,-1.,-0.5]};
                    for i in 0..3 {
                        let center = p.position[i]+(0..3).map(|j|p.rotation[i*3+j]*offset[j]).sum::<f64>();
                        let expected = offset[i]+if i==1 {y-60.*t*t} else {0.};
                        assert!((center-expected).abs()<1e-7,"{class} {shape} {p:?}");
                    }
                } else {
                    assert!((p.position[1]-2.).abs()<1e-6 && p.linear[1].abs()<1e-7 &&
                        p.angular.iter().all(|v|v.abs()<1e-7),"{class} {shape} {p:?}");
                }
            }
        }
    }

    #[test]
    fn owned_box_casts_against_anchored_primitives_without_filling_empty_corners() {
        let parents = HashMap::from([("Part".into(),"BasePart".into()),("WedgePart".into(),"BasePart".into()),
            ("CornerWedgePart".into(),"BasePart".into())]);
        for (class,shape,corner) in [("Part",0,[1.7,1.7]),("Part",2,[1.7,1.7]),
            ("WedgePart",3,[1.7,-1.7]),("CornerWedgePart",4,[1.7,1.7])] {
            let store = created(json!([
                {"id":"ws","class_name":"Workspace","received_creation_complete":true,"properties":{}},
                {"id":"box","class_name":"Part","parent":"ws","received_creation_complete":true,
                    "properties":{"CanCollide":true,"CustomPhysicalProperties":{"$physical_properties":[1,0,1,1,1]}}},
                {"id":"solid","class_name":class,"parent":"ws","received_creation_complete":true,
                    "properties":{"Shape":shape,"Anchored":true,"CanCollide":true,"Size":{"$vector3":[4,4,4]},
                        "CFrame":{"position":[0,0,0],"rotation_id":2}}}
            ]));
            let view = store.view();
            let scene = Scene::build(&view,&parents);
            let run = |y,z,spin,dir: f64| {
                let frame = PartFrame { id:1,position:[-4.*dir,y,z],rotation:rove_client_core::physics::IDENTITY_ROTATION,
                    linear:[480.*dir,0.,0.],angular:[spin,0.,0.] };
                step_in_scene(&scene,&view,"box","ws",&frame,[0.2;3],1./60.,0.,
                    &mut dynamics::Loads::default(),&mut Vec::new(),false,0.).unwrap()
            };
            for spin in [0.,3.] {
                let clear = run(corner[0],corner[1],spin,1.);
                assert!((clear.position[0]-4.).abs()<1e-6,"{class} {shape} {clear:?}");
                let dir = if shape==4 { -1. } else { 1. };
                let hit = if shape==3 { run(-1.,1.,spin,dir) } else { run(0.,0.,spin,dir) };
                assert!(hit.linear[0]*dir< -479.9 && hit.position[0]*dir< -2.1,"{class} {shape} {hit:?}");
            }
            if shape == 3 {
                let c = std::f64::consts::FRAC_1_SQRT_2;
                let frame = PartFrame { id:1,position:[0.,c,-c],rotation:[1.,0.,0.,0.,c,c,0.,-c,c],
                    linear:[0.,-120.*c,120.*c],angular:[0.;3] };
                let out = step_in_scene(&scene,&view,"box","ws",&frame,[0.2;3],1./60.,0.,
                    &mut dynamics::Loads::default(),&mut Vec::new(),false,0.).unwrap();
                assert!((out.linear[1]-120.*c).abs()<1e-5 && (out.linear[2]+120.*c).abs()<1e-5,"{out:?}");
            }
        }
    }

    #[test]
    fn owned_fast_drives_stop_at_wall_without_repeating_impulses() {
        for (class,sign) in ["PrismaticConstraint","AlignPosition","LinearVelocity","LineForce"].into_iter()
            .flat_map(|c|[(c,-1.),(c,1.)]) {
            let parents = HashMap::from([("Part".into(),"BasePart".into()),(class.into(),"Constraint".into())]);
            let props = match class {
                "PrismaticConstraint" => json!({"Enabled":true,"Attachment0":{"$ref":"a"},"Attachment1":{"$ref":"b"},
                    "ActuatorType":1,"MotorMaxForce":1e7,"MotorMaxAcceleration":1e7,"Velocity":1440.*sign}),
                "AlignPosition" => json!({"Enabled":true,"Attachment0":{"$ref":"b"},"Mode":0,
                    "RigidityEnabled":true,"Position":{"$vector3":[6.*sign,0,0]}}),
                "LineForce" => json!({"Enabled":true,"Attachment0":{"$ref":"b"},"Attachment1":{"$ref":"a"},
                    "Magnitude":691200.,"ApplyAtCenterOfMass":true}),
                _ => json!({"Enabled":true,"Attachment0":{"$ref":"b"},"RelativeTo":2,
                    "ForceLimitsEnabled":false,"VectorVelocity":{"$vector3":[2880.*sign,0,0]}}),
            };
            let store = created(json!([
                {"id":"ws","class_name":"Workspace","received_creation_complete":true,"properties":{"Gravity":0.}},
                {"id":"box","class_name":"Part","parent":"ws","received_creation_complete":true,
                    "properties":{"Mass":2.,"CanCollide":true,"Size":{"$vector3":[2,2,2]},
                        "CustomPhysicalProperties":{"$physical_properties":[1,0,0,1,1]}}},
                {"id":"base","class_name":"Part","parent":"ws","received_creation_complete":true,
                    "properties":{"CanCollide":false,"Anchored":true,"CFrame":{"position":[if class=="LineForce" {20.*sign} else {0.},0,0],"rotation_id":2}}},
                {"id":"a","class_name":"Attachment","parent":"base","received_creation_complete":true,"properties":{}},
                {"id":"b","class_name":"Attachment","parent":"box","received_creation_complete":true,"properties":{}},
                {"id":"joint","class_name":class,"parent":"ws","received_creation_complete":true,"properties":props},
                {"id":"wall","class_name":"Part","parent":"ws","received_creation_complete":true,
                    "properties":{"CanCollide":true,"Anchored":true,"Size":{"$vector3":[1,6,10]},
                        "CustomPhysicalProperties":{"$physical_properties":[1,0,0,1,1]},
                        "CFrame":{"position":[6.*sign,0,0],"rotation_id":2}}}
            ]));
            let view = store.view();
            let scene = Scene::build(&view,&parents);
            let mut loads = scene.loads(&view,"box",[2.;3]).unwrap();
            let start = PartFrame { position:[0.;3],linear:[0.;3],angular:[0.;3],
                rotation:rove_client_core::physics::IDENTITY_ROTATION,id:1 };
            let mut path = Vec::new();
            for dt in [1./240.,1./60.] {
                path.clear();
                let gravity = if class=="LineForce" && dt==1./240. {120.} else {0.};
                let out = step_in_scene(&scene,&view,"box","ws",&start,[2.;3],dt,gravity,
                    &mut loads,&mut path,true,0.).unwrap_or_else(|e|panic!("{class}: {e}"));
                assert!((out.linear[1]+gravity*dt).abs()<1e-6,"{class} {out:?}");
                assert!((sign*out.position[0]-4.5).abs()<1e-5 && out.linear[0].abs()<1e-5,"{class} {out:?}");
                assert!(!path.is_empty() && path.iter().all(|(_,end,_)|sign*end[0]<=4.50001));
            }
        }
    }

    #[test]
    fn owned_conveyor_reaches_wall_outside_free_motion_bounds() {
        let parents = HashMap::from([("Part".into(),"BasePart".into())]);
        let store = created(json!([
            {"id":"ws","class_name":"Workspace","received_creation_complete":true,"properties":{"Gravity":200.}},
            {"id":"1:1","class_name":"Part","parent":"ws","received_creation_complete":true,
             "properties":{"Size":{"$vector3":[2,2,2]},"NetworkOwnerV3":9,"CanCollide":true,
                "CustomPhysicalProperties":{"$physical_properties":[1,1,0,1,1]}}},
            {"id":"belt","class_name":"Part","parent":"ws","received_creation_complete":true,
             "properties":{"CanCollide":true,"Anchored":true,"AssemblyLinearVelocity":{"$vector3":[60,0,0]},
                "Size":{"$vector3":[60,2,10]},"CFrame":{"position":[0,-1,0],"rotation_id":2}}},
            {"id":"wall","class_name":"Part","parent":"ws","received_creation_complete":true,
             "properties":{"CanCollide":true,"Anchored":true,"Size":{"$vector3":[1,6,10]},
                "CFrame":{"position":[6,2,0],"rotation_id":2}}}
        ]));
        let view = store.view();
        let mut owner = OwnedPartPoses::default();
        owner.observe(&[json!({"kind":"OwnedPartCFrame","instance_id":"1:1","received_sequence":4,
            "created_sequence":view.read_only_node("1:1").unwrap().created_sequence(),"received_owner":9,
            "cframe":{"$cframe":{"position":[0,1,0],"rotation":[1,0,0,0,1,0,0,0,1]}}})]);
        owner.advance(&view,&parents,9,true,0.);
        let step = owner.advance(&view,&parents,9,true,0.25);
        assert_eq!(step.parts.len(),1,"{:?}",owner.simulation.skipped);
        let out = &step.parts[0];
        assert!((out.position[0]-4.5).abs()<1e-5 && out.linear[0].abs()<1e-5,"{out:?}");
        let scene = Scene::build(&view,&parents);
        let mut loads = scene.loads(&view,"1:1",[2.;3]).unwrap();
        let start = PartFrame { position:[0.,1.,0.],linear:[0.;3],angular:[0.;3],
            rotation:rove_client_core::physics::IDENTITY_ROTATION,id:out.id };
        // The linked solver appends each substep to the same path. A retry
        // must preserve earlier entries but discard the run through the wall.
        let mut path = vec![(start.clone(),start.position,0.)];
        step_in_scene(&scene,&view,"1:1","ws",&start,[2.;3],0.25,200.,&mut loads,&mut path,true,0.).unwrap();
        assert_eq!(path[0].2,0.);
        assert!(path.len()>1);
        assert!(path.iter().all(|(p,end,_)| p.position[0]<=4.50001 && end[0]<=4.50001));
        assert!((path.iter().map(|(_,end,_)| end[0]).fold(0.,f64::max)-4.5).abs()<1e-5);
    }

    #[test]
    fn owned_force_drives_box_into_wall_and_updates_without_scene_rebuild() {
        let parents = HashMap::from([("Part".into(),"BasePart".into()),
            ("BodyForce".into(),"BodyMover".into()),("BodyVelocity".into(),"BodyMover".into())]);
        let mut store = created(json!([
            {"id":"ws","class_name":"Workspace","received_creation_complete":true,"properties":{}},
            {"id":"box","class_name":"Part","parent":"ws","received_creation_complete":true,
                "properties":{"Mass":2.,"CanCollide":true}},
            {"id":"lift","class_name":"BodyForce","parent":"box","received_creation_complete":true,"properties":{}},
            {"id":"drive","class_name":"BodyForce","parent":"box","properties":{"Force":{"$vector3":[800.,19.,0.]}}},
            {"id":"wall","class_name":"Part","parent":"ws","received_creation_complete":true,
                "properties":{"Anchored":true,"CanCollide":true,"Size":{"$vector3":[1,4,4]},
                "CFrame":{"position":[6,0,0],"rotation_id":2}}}
        ]));
        let scene = Scene::build(&store.view(),&parents);
        let frame = PartFrame { id:1, position:[0.;3], rotation:[0.,-1.,0.,1.,0.,0.,0.,0.,1.],
            linear:[0.;3], angular:[0.;3] };
        let advance = |scene: &Scene, view: &WorldView| {
            let size = [1.;3];
            let loads = scene.loads(view,"box",size).unwrap();
            let hits = scene.motion_geometry(view,"box","ws",frame.position,frame.linear,size,0.2,10.,&loads).unwrap();
            dynamics::step_traced(&frame,size,0.2,10.,&loads,&hits,&mut |_,_,_| {}).unwrap()
        };
        let hit = advance(&scene,&store.view());
        assert!((hit.position[0]-5.).abs()<1e-6 && hit.position[1].abs()<1e-6, "{hit:?}");
        assert_eq!(hit.angular,[0.;3]);
        store.apply_delta(&json!({"version":1,"delta":true,"sequence":6,"actions":[
            {"kind":"set","sequence":6,"id":"drive","fields":{"Force":{"$vector3":[0.,19.,100.]}}}
        ]})).unwrap();
        let free = advance(&scene,&store.view());
        assert!((free.position[2]-1.).abs()<1e-6 && (free.linear[2]-10.).abs()<1e-6,"{free:?}");
        store.apply_delta(&json!({"version":1,"delta":true,"sequence":7,"actions":[
            {"kind":"create","sequence":7,"node":{"id":"brake","parent":"box","class_name":"BodyVelocity",
                "properties":{"Velocity":{"$vector3":[0.,0.,0.]},"MaxForce":{"$vector3":[0.,0.,30.]},"P":1250}}}
        ]})).unwrap();
        let braked = advance(&Scene::build(&store.view(),&parents),&store.view());
        assert!((braked.linear[2]-7.).abs()<1e-6,"{braked:?}");
    }

    #[test]
    fn owned_motion_keeps_ceiling_at_apex_and_wall_reached_by_servo() {
        let parents = HashMap::from([("Part".into(),"BasePart".into()),
            ("BodyVelocity".into(),"BodyMover".into())]);
        for driven in [false,true] {
            let mut nodes = json!([
                {"id":"ws","class_name":"Workspace","received_creation_complete":true,"properties":{}},
                {"id":"box","class_name":"Part","parent":"ws","received_creation_complete":true,
                    "properties":{"Anchored":false,"CanCollide":true,"Mass":1.}},
                {"id":"wall","class_name":"Part","parent":"ws","received_creation_complete":true,
                    "properties":{"Anchored":true,"CanCollide":true,"Size":{"$vector3":[1,1,1]},
                    "CFrame":{"position":if driven {[6,0,0]} else {[0,6,0]},"rotation_id":2}}}
            ]);
            if driven {
                nodes.as_array_mut().unwrap().push(json!({"id":"motor","class_name":"BodyVelocity",
                    "parent":"box","properties":{"P":1250,"MaxForce":{"$vector3":[10000,0,0]},
                    "Velocity":{"$vector3":[40,0,0]}}}));
            }
            if driven {
                let mut invalid = nodes.clone();
                invalid[3]["properties"]["MaxForce"]["$vector3"][0] = json!(-1.);
                let bad = created(invalid);
                let view = bad.view();
                assert_eq!(Scene::build(&view,&parents).loads(&view,"box",[1.;3]).unwrap_err(),
                    "invalid_velocity_servo");
            }
            let store = created(nodes);
            let view = store.view();
            let scene = Scene::build(&view,&parents);
            let size = [1.;3];
            let loads = scene.loads(&view,"box",size).unwrap();
            let gravity = if driven { 0. } else { 800. };
            let frame = PartFrame { id:1, position:[0.;3], rotation:rove_client_core::physics::IDENTITY_ROTATION,
                linear:if driven {[0.;3]} else {[0.,100.,0.]}, angular:[0.;3] };
            let hits = scene.motion_geometry(&view,"box","ws",frame.position,frame.linear,size,0.25,gravity,&loads).unwrap();
            assert_eq!(hits.len(),1,"driven={driven}");
            let result = dynamics::step_traced(&frame,size,0.25,gravity,&loads,&hits,&mut |_,_,_| {}).unwrap();
            if driven {
                assert!((result.position[0]-5.).abs()<1e-6,"{result:?}");
            } else {
                assert!(result.position[1] < -5., "{result:?}");
            }
        }
    }

    #[test]
    fn owned_no_collision_filters_only_the_linked_pair_and_tracks_rewiring() {
        let mut store = created(json!([
            {"id":"ws","class_name":"Workspace","received_creation_complete":true,"properties":{}},
            {"id":"box","class_name":"Part","parent":"ws","received_creation_complete":true,
                "properties":{"Anchored":false,"CanCollide":true}},
            {"id":"floor","class_name":"Part","parent":"ws","received_creation_complete":true,
                "properties":{"Anchored":true,"CanCollide":true,"CFrame":{"position":[0,-1,0],"rotation_id":2}}},
            {"id":"wall","class_name":"Part","parent":"ws","received_creation_complete":true,
                "properties":{"Anchored":true,"CanCollide":true,"CFrame":{"position":[1,0,0],"rotation_id":2}}},
            {"id":"rule","class_name":"NoCollisionConstraint","parent":"box",
                "properties":{"Part0":{"$ref":"wall"},"Part1":{"$ref":"box"}}},
            {"id":"preview","class_name":"WorldModel","parent":"ws","properties":{}},
            {"id":"other","class_name":"NoCollisionConstraint","parent":"preview",
                "properties":{"Part0":{"$ref":"box"},"Part1":{"$ref":"floor"}}}
        ]));
        let parents = HashMap::from([("Part".into(),"BasePart".into()),
            ("NoCollisionConstraint".into(),"Constraint".into())]);
        let mut sim = Simulation::default();
        for (seq, fields, expected) in [
            (8,json!({"Enabled":true}),vec!["floor"]),
            (9,json!({"Enabled":false}),vec!["floor","wall"]),
            (10,json!({"Enabled":true,"Part0":{"$ref":"box"},"Part1":{"$ref":"floor"}}),vec!["wall"]),
            (11,json!({"Part1":{"$ref":"missing"}}),vec!["floor","wall"]),
        ] {
            let rows = vec![json!({"kind":"set","sequence":seq,"id":"rule","fields":fields})];
            store.apply_delta(&json!({"version":1,"delta":true,"sequence":seq,"actions":rows})).unwrap();
            sim.observe_scene_actions(&rows);
            let view = store.view();
            sim.refresh_scene(&view, &parents);
            assert!(sim.scene.loads(&view, "box", [2.;3]).unwrap().servo.is_none());
            let hits = sim.scene.motion_geometry(&view,"box","ws",[0.;3],[0.;3],[2.;3],0.02,196.2,&Default::default()).unwrap();
            assert_eq!(hits.iter().map(|h| h.node_id.as_str()).collect::<Vec<_>>(), expected, "seq {seq}");
        }
    }

    #[test]
    fn pose_refresh_matches_rebuild_and_membership_changes_invalidate() {
        let mut store = WorldStore::from_snapshot(&json!({"version":1,"sequence":1,"nodes":[
            {"id":"workspace","class_name":"Workspace","received_creation_complete":true,"properties":{}},
            {"id":"1:8","class_name":"Part","parent":"workspace","received_creation_complete":true,
             "properties":{"Anchored":true,"CanTouch":true,"CanCollide":true,"Size":{"$vector3":[2,2,2]},
                "CFrame":{"$cframe":{"position":[0,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}}}},
            {"id":"1:9","class_name":"TouchTransmitter","parent":"1:8","properties":{}}
        ]})).unwrap();
        let parents = HashMap::from([("Part".into(), "BasePart".into())]);
        let mut simulation = Simulation::default();
        simulation.refresh_scene(&store.view(), &parents);
        assert_eq!(simulation.scene_builds, 1);
        assert_eq!(simulation.scene.listeners.len(), 1);
        for (sequence, fields) in [
            (2,json!({"CFrame":{"$cframe":{"position":[10,2,3],"rotation":[1,0,0,0,1,0,0,0,1]}}})),
            (3,json!({"CFrame":{"$cframe":{"position":[12,2,3],"rotation":[0,0,1,0,1,0,-1,0,0]}}})),
            (4,json!({"Position":[14,3,2]})),
            (5,json!({"Orientation":[90,0,0]})),
            (6,json!({"Rotation":[0,0,0]})),
        ] {
            let rows = vec![json!({"kind":"set","sequence":sequence,"id":"1:8","fields":fields})];
            store.apply_delta(&json!({"version":1,"delta":true,"sequence":sequence,"actions":rows})).unwrap();
            simulation.observe_scene_actions(&rows);
            simulation.refresh_scene(&store.view(), &parents);
            let rebuilt = Scene::build(&store.view(), &parents);
            assert_eq!(simulation.scene_builds, 1);
            for (cached, fresh) in simulation.scene.colliders.iter().chain(&simulation.scene.listeners)
                .zip(rebuilt.colliders.iter().chain(&rebuilt.listeners)) {
                assert_eq!(cached.id, fresh.id);
                assert_eq!(cached.bounds.unwrap().center, fresh.bounds.unwrap().center);
                assert_eq!(cached.bounds.unwrap().rotation, fresh.bounds.unwrap().rotation);
            }
        }
        assert_eq!(simulation.scene_pose_refreshes, 5);
        let rows = vec![json!({"kind":"set","sequence":7,"id":"1:8","fields":{"CanCollide":false,"CanTouch":false}})];
        store.apply_delta(&json!({"version":1,"delta":true,"sequence":7,"actions":rows})).unwrap();
        simulation.observe_scene_actions(&rows);
        simulation.refresh_scene(&store.view(), &parents);
        assert_eq!(simulation.scene_builds, 2);
        assert!(simulation.scene.listeners.is_empty());
        assert!(simulation.scene.colliders.is_empty());
    }


    /// The first node is the snapshot; the rest arrive as creations (which
    /// carry a creation sequence, as received parts do).
    fn created(nodes: Value) -> WorldStore {
        let nodes = nodes.as_array().unwrap();
        let mut store = WorldStore::from_snapshot(&json!({"version":1,"sequence":1,"nodes":[nodes[0].clone()]})).unwrap();
        let actions: Vec<_> = nodes[1..].iter().enumerate()
            .map(|(i, n)| json!({"kind":"create","sequence":2 + i,"node":n})).collect();
        store.apply_delta(&json!({"version":1,"delta":true,"sequence":1 + actions.len(),"actions":actions})).unwrap();
        store
    }

    #[test]
    fn a_part_given_to_this_client_is_sent_with_its_received_pose_for_a_moment() {
        let nodes = json!([
            {"id":"1:1","class_name":"Workspace","received_creation_complete":true,"properties":{"Gravity":196.2}},
            {"id":"1:7","class_name":"Part","parent":"1:1","received_creation_complete":true,
             "properties":{"NetworkOwnerV3":9,"Anchored":false,"Size":{"$vector3":[4,1.2,2]},
                "CFrame":{"$cframe":{"position":[0,-255,252],"rotation":[1,0,0,0,1,0,0,0,1]}}}},
            {"id":"1:8","class_name":"Part","parent":"1:1","received_creation_complete":true,
             "properties":{"NetworkOwnerV3":2,"Anchored":false,"Size":{"$vector3":[1,1,1]},
                "CFrame":{"$cframe":{"position":[5,5,5],"rotation":[1,0,0,0,1,0,0,0,1]}}}}
        ]);
        let store = created(nodes.clone());
        let rows: Vec<Value> = nodes.as_array().unwrap()[1..].iter().enumerate()
            .map(|(i, n)| json!({"kind":"create","sequence":2 + i,"id":n["id"],"node":n})).collect();
        let parents = HashMap::from([("Part".into(), "BasePart".into())]);
        let mut sim = Simulation::default();
        let mut owner = OwnedPartPoses::default();
        sim.observe_scene_actions(&rows);
        // Until the server's own records show legacy PV, nothing it handed
        // over is sent.
        let step = sim.advance(&mut owner, &store.view(), &parents, 9, true, 0.99);
        assert!(step.parts.is_empty());
        owner.legacy_pv_confirmed = true;
        let sent: Vec<usize> = (0..30).map(|i| {
            let step = sim.advance(&mut owner, &store.view(), &parents, 9, true, 1. + i as f64 / 60.);
            assert!(step.parts.iter().all(|p| p.id == 1u64 << 32 | 7 && p.position == [0., -255., 252.] && p.linear == [0.; 3]));
            step.parts.len()
        }).collect();
        // Awake for a quarter second (three sends at 15 Hz), then asleep; the
        // server's part is never sent.
        assert_eq!(sent.iter().take_while(|n| **n == 1).count(), 16, "{sent:?}");
        assert!(sent[16..].iter().all(|n| *n == 0), "{sent:?}");
    }

    #[test]
    fn character_touch_includes_padded_solid_corners() {
        let store = created(json!([
            {"id":"1:1","class_name":"Workspace","received_creation_complete":true,"properties":{}},
            {"id":"1:8","class_name":"Part","parent":"1:1","received_creation_complete":true,
             "properties":{"Anchored":true,"CanTouch":true,"CanCollide":true,"Shape":1,"Size":{"$vector3":[1,1,1]},
                "CFrame":{"position":[0,0,0],"rotation_id":2}}},
            {"id":"1:9","class_name":"TouchTransmitter","parent":"1:8","properties":{}}
        ]));
        let parents = HashMap::from([("Part".into(),"BasePart".into())]);
        let limb = |x| CharacterPart { mesh:None, id:"2:5".into(),generation:4,
            pose:PosedPrimitive {position:[x;3],rotation:[1.,0.,0.,0.,1.,0.,0.,0.,1.],size:[1.;3],shape:1} };
        let mut sim = Simulation::default();
        for (t,x,active) in [(1.,1.25,1),(2.,1.31,0)] {
            sim.character_contacts(&store.view(),&parents,"1:1",&[limb(x)],t);
            assert_eq!(sim.character.active.len(),active);
        }
    }

    #[test]
    fn character_touch_tracks_parent_models_without_unrelated_rebuilds() {
        let mut store = created(json!([
            {"id":"ws","class_name":"Workspace","received_creation_complete":true,"properties":{}},
            {"id":"outer","class_name":"Model","parent":"ws","properties":{}},
            {"id":"inner","class_name":"Folder","parent":"outer","properties":{}},
            {"id":"1:2","class_name":"Part","parent":"inner","received_creation_complete":true,
                "properties":{"Anchored":true,"CanTouch":true}},
            {"id":"1:4","class_name":"TouchTransmitter","parent":"1:2","properties":{}},
            {"id":"preview","class_name":"WorldModel","parent":"ws","properties":{}},
            {"id":"unrelated","class_name":"Model","parent":"ws","properties":{}}
        ]));
        let parents = HashMap::from([("Part".into(),"BasePart".into())]);
        let mut index = scene::ListenerIndex::default();
        assert_eq!(index.listeners(&store.view(),&parents,0.).len(),1);
        for (seq,id,fields,count,builds) in [
            (8,"unrelated",json!({"Parent":null}),1,1),
            (9,"outer",json!({"Name":"renamed"}),1,1),
            (10,"outer",json!({"Parent":{"$ref":"preview"}}),0,2),
            (11,"outer",json!({"Parent":{"$ref":"ws"}}),1,3),
            (12,"inner",json!({"Parent":null}),0,4),
            (13,"outer",json!({"Parent":null}),0,4),
            (14,"inner",json!({"Parent":{"$ref":"outer"}}),0,5),
            (15,"outer",json!({"Parent":{"$ref":"ws"}}),1,6),
        ] {
            let rows = vec![json!({"kind":"set","sequence":seq,"id":id,"fields":fields})];
            store.apply_delta(&json!({"version":1,"delta":true,"sequence":seq,"actions":rows})).unwrap();
            index.observe(&rows);
            assert_eq!(index.listeners(&store.view(),&parents,seq as f64/100.).len(),count,"{seq}");
            assert_eq!((index.scans,index.builds),(1,builds),"{seq}");
        }
    }

    #[test]
    fn character_touch_tracks_detached_transmitters_and_disabled_seats() {
        let mut store = created(json!([
            {"id":"1:1","class_name":"Workspace","received_creation_complete":true,"properties":{}},
            {"id":"1:2","class_name":"Part","parent":"1:1","received_creation_complete":true,
                "properties":{"Anchored":true,"CanTouch":true}},
            {"id":"1:3","class_name":"Part","parent":"1:1","received_creation_complete":true,
                "properties":{"Anchored":true,"CanTouch":true}},
            {"id":"1:4","class_name":"TouchTransmitter","parent":"1:2","properties":{}},
            {"id":"1:5","class_name":"TouchTransmitter","properties":{}},
            {"id":"1:6","class_name":"VehicleSeat","parent":"1:1","received_creation_complete":true,
                "properties":{"Disabled":true,"CanTouch":true}}
        ]));
        let parents = HashMap::from([("Part".into(),"BasePart".into()),("VehicleSeat".into(),"BasePart".into())]);
        let mut index = scene::ListenerIndex::default();
        assert_eq!(index.listeners(&store.view(),&parents,0.).len(),1);
        for (seq,id,fields,expected) in [
            (7,"1:4",json!({"Parent":null}),vec![]),
            (8,"1:5",json!({"Parent":{"$ref":"1:3"}}),vec!["1:3"]),
            (9,"1:4",json!({"Parent":{"$ref":"1:3"}}),vec!["1:3"]),
            (10,"1:5",json!({"Parent":{"$ref":"1:2"}}),vec!["1:2","1:3"]),
            (11,"1:6",json!({"Disabled":false}),vec!["1:2","1:3","1:6"]),
            (12,"1:6",json!({"Disabled":true}),vec!["1:2","1:3"]),
        ] {
            let rows = vec![json!({"kind":"set","sequence":seq,"id":id,"fields":fields})];
            store.apply_delta(&json!({"version":1,"delta":true,"sequence":seq,"actions":rows})).unwrap();
            index.observe(&rows);
            let items = index.listeners(&store.view(),&parents,seq as f64/100.);
            assert_eq!(items.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(),expected,"{seq}");
        }
        assert_eq!(index.scans,1);
    }

    #[test]
    fn character_touch_distant_listeners_preserve_active_exits() {
        let mut nodes = vec![json!({"id":"1:1","class_name":"Workspace","received_creation_complete":true,"properties":{}})];
        for i in 1..=512 {
            nodes.push(json!({"id":format!("2:{i}"),"class_name":"Part","parent":"1:1",
                "received_creation_complete":true,"properties":{"Anchored":true,"CanTouch":true,
                "CanCollide":false,"Size":{"$vector3":[1,1,1]},
                "CFrame":{"position":[i*20,0,0],"rotation_id":2}}}));
            nodes.push(json!({"id":format!("3:{i}"),"class_name":"TouchTransmitter",
                "parent":format!("2:{i}"),"properties":{}}));
        }
        let mut store = created(json!(nodes));
        let parents = HashMap::from([("Part".into(),"BasePart".into())]);
        let view = store.view();
        let mut sim = Simulation::default();
        let mut limbs:Vec<_> = (1..=16).map(|i| CharacterPart { mesh:None,
            id:format!("4:{i}"),generation:i,pose:PosedPrimitive {
                position:[20.,0.,0.],rotation:[1.,0.,0.,0.,1.,0.,0.,0.,1.],size:[0.5;3],shape:1,
            }
        }).collect();
        sim.character_contacts(&view,&parents,"1:1",&limbs,0.);
        assert_eq!(sim.character.active.len(),16);
        let start = std::time::Instant::now();
        for i in 1..=20 {
            sim.character_contacts(&view,&parents,"1:1",&limbs,i as f64/120.);
        }
        eprintln!("16 limbs, 512 sensors {:?}/step",start.elapsed()/20);
        for limb in &mut limbs { limb.pose.position[0] = -500.; }
        sim.character_contacts(&view,&parents,"1:1",&limbs,0.3);
        assert_eq!((sim.character.begins,sim.character.ends,sim.character.active.len()),(16,16,0));
        drop(view);
        let start = std::time::Instant::now();
        for i in 0..20 {
            let seq = 1026+i;
            let key = if i%2==0 { "ReplicationPV" } else { "CFrame" };
            let x = if i%2==0 { -500 } else { 20 };
            let rows = vec![json!({"kind":"set","sequence":seq,"id":"2:1","fields":{
                (key):{"position":[x,0,0],"rotation_id":2}}})];
            store.apply_delta(&json!({"version":1,"delta":true,"sequence":seq,"actions":rows})).unwrap();
            sim.observe_scene_actions(&rows);
            sim.character_contacts(&store.view(),&parents,"1:1",&limbs,0.4+i as f64/120.);
            assert_eq!(sim.character.active.len(),if i%2==0 {16} else {0});
        }
        eprintln!("one moving sensor of 512 {:?}/step, {} builds",start.elapsed()/20,sim.listeners.builds);
        assert_eq!((sim.character.begins,sim.character.ends),(176,176));
        assert_eq!((sim.listeners.scans,sim.listeners.builds),(1,1));
    }

    #[test]
    fn character_touch_uses_moving_mesh_pieces_for_gaps_and_sweeps() {
        let parents = HashMap::from([("MeshPart".into(),"TriangleMeshPart".into()),
            ("TriangleMeshPart".into(),"BasePart".into()),("Part".into(),"BasePart".into())]);
        let mut store = created(json!([
            {"id":"1:1","class_name":"Workspace","received_creation_complete":true,"properties":{}},
            {"id":"1:8","class_name":"Part","parent":"1:1","received_creation_complete":true,
             "properties":{"Anchored":true,"CanTouch":true,"CanCollide":false,"Shape":1,"Size":{"$vector3":[1,1,1]},
                "CFrame":{"position":[0,0,0],"rotation_id":2}}},
            {"id":"1:9","class_name":"TouchTransmitter","parent":"1:8","properties":{}},
            {"id":"rig","class_name":"Model","parent":"1:1","properties":{}},
            {"id":"2:5","class_name":"MeshPart","parent":"rig","received_creation_complete":true,
             "properties":{"Size":{"$vector3":[24,2,4]},"PhysicalConfigData":{"$bytes_hex":platform_hex(1)}}}
        ]));
        let mut cache = crate::character_contacts::CharacterPartsCache::default();
        for (start,end,yaw,expected) in [
            ([0.;3],[0.;3],0.,(0,0)),([0.,0.,-8.],[0.,0.,8.],0.,(0,0)),
            ([-20.,0.,0.],[20.,0.,0.],0.,(2,2)),([0.;3],[0.;3],std::f64::consts::PI,(0,0)),
            ([0.,0.,8.],[0.,0.,8.],std::f64::consts::TAU,(2,2)),
            ([8.,0.,0.],[8.,0.,0.],-std::f64::consts::TAU,(3,2)),
            ([-20.,0.,0.],[20.,0.,0.],0.01,(2,2)),
            ([0.,0.,8.],[0.,0.,8.],std::f64::consts::PI,(1,1)),([8.,0.,0.],[8.,0.,0.],0.,(1,0))] {
            let view=store.view();
            let parts=cache.character_parts(&view,&parents,"rig","2:5",(end,rove_client_core::physics::IDENTITY_ROTATION));
            assert_eq!(parts.len(),1);
            let path=[crate::live_physics::ContactPoint{position:start,yaw},
                crate::live_physics::ContactPoint{position:end,yaw:0.}];
            let mut sim=Simulation::default();
            sim.character_contacts_along(&view,&parents,"1:1",&parts,&path,1.);
            assert_eq!((sim.character.begins,sim.character.ends),expected,"{start:?} {end:?} {yaw}");
        }
        let seq=store.view().sequence()+1;
        store.apply_delta(&json!({"version":1,"delta":true,"sequence":seq,"actions":[
            {"kind":"set","sequence":seq,"id":"2:5","fields":{"CollisionFidelity":2}}
        ]})).unwrap();
        let view=store.view();
        let parts=cache.character_parts(&view,&parents,"rig","2:5",([0.;3],rove_client_core::physics::IDENTITY_ROTATION));
        let mut sim=Simulation::default();
        sim.character_contacts(&view,&parents,"1:1",&parts,1.);
        assert_eq!(sim.character.begins,1);
    }

    #[test]
    fn character_touch_counts_disconnected_mesh_intervals_in_one_step() {
        let store = created(json!([
            {"id":"1:1","class_name":"Workspace","received_creation_complete":true,"properties":{}},
            {"id":"1:8","class_name":"MeshPart","parent":"1:1","received_creation_complete":true,
             "properties":{"Anchored":true,"CanTouch":true,"CanCollide":false,"Size":{"$vector3":[24,2,4]},
                "PhysicalConfigData":{"$bytes_hex":platform_hex(1)},"CFrame":{"position":[0,0,0],"rotation_id":2}}},
            {"id":"1:9","class_name":"TouchTransmitter","parent":"1:8","properties":{}},
            {"id":"2:5","class_name":"Part","parent":"1:1","properties":{}}
        ]));
        let parents = HashMap::from([("MeshPart".into(),"TriangleMeshPart".into()),
            ("TriangleMeshPart".into(),"BasePart".into())]);
        for (start,end,width,counts) in [(-20.,20.,1.,(2,2)),(20.,-20.,1.,(2,2)),
            (-20.,8.,1.,(2,1)),(-8.,20.,1.,(2,2)),(-20.,20.,9.,(1,1)),(-20.,20.,8.,(1,1))] {
            let mut sim = Simulation::default();
            let limb = CharacterPart { mesh:None,id:"2:5".into(),generation:4,pose:PosedPrimitive{
                position:[end,0.,0.],rotation:rove_client_core::physics::IDENTITY_ROTATION,
                size:[width,1.,1.],shape:1}};
            let path = [start,end].map(|x|crate::live_physics::ContactPoint{position:[x,0.,0.],yaw:0.});
            sim.character_contacts_along(&store.view(),&parents,"1:1",&[limb],&path,1.);
            assert_eq!((sim.character.begins,sim.character.ends),counts,"{start} {end} {width}");
        }
    }

    #[test]
    fn character_touch_uses_physics_segments_not_teleport_chords() {
        let points = |path: &[[f64;3]]| path.iter().map(|&position|
            crate::live_physics::ContactPoint {position,yaw:0.}).collect::<Vec<_>>();
        let store = created(json!([
            {"id":"1:1","class_name":"Workspace","received_creation_complete":true,"properties":{}},
            {"id":"1:8","class_name":"Part","parent":"1:1","received_creation_complete":true,
             "properties":{"Anchored":true,"CanTouch":true,"CanCollide":false,"Shape":1,"Size":{"$vector3":[0.1,1,1]},
                "CFrame":{"position":[0,2,0],"rotation_id":2}}},
            {"id":"1:9","class_name":"TouchTransmitter","parent":"1:8","properties":{}},
            {"id":"2:5","class_name":"Part","parent":"1:1","properties":{}}
        ]));
        let parents = HashMap::from([("Part".into(),"BasePart".into())]);
        let limb = |x| CharacterPart { mesh:None, id:"2:5".into(),generation:4,
            pose:PosedPrimitive {position:[x,2.,0.],rotation:[1.,0.,0.,0.,1.,0.,0.,0.,1.],size:[0.5;3],shape:1} };
        let mut sim = Simulation::default();
        let view = store.view();
        for (time,x,path) in [
            (1.,-4.,vec![]),(2.,4.,vec![]),
            (3.,-4.,vec![[4.,0.,0.],[4.,0.,3.],[-4.,0.,3.],[-4.,0.,0.]])
        ] {
            assert!(sim.character_contacts_along(&view,&parents,"1:1",&[limb(x)],&points(&path),time).is_empty());
        }
        let packets = sim.character_contacts_along(&view,&parents,"1:1",&[limb(4.)],
            &points(&[[-4.,0.,0.],[4.,0.,0.]]),4.);
        assert_eq!(packets,vec![rove_client_core::replication_out::contact_state_batch(
            &[((2,5),(1,8),4)]).unwrap()]);
        assert_eq!((sim.character.begins,sim.character.ends,sim.character.active.len()),(1,1,0));
        for (time,xs,state,counts) in [
            (5.,vec![4.,-4.,0.],2,(3,2,1)), // cross, then return inside
            (6.,vec![0.,4.,0.],1,(4,3,1)),  // leave and re-enter
            (7.,vec![0.,-4.,4.],5,(5,5,0)), // exit, then cross again
            (8.,vec![4.,-4.,4.],4,(7,7,0)), // two complete passes
        ] {
            let path:Vec<_> = xs.into_iter().map(|x| [x,0.,0.]).collect();
            let packets = sim.character_contacts_along(&view,&parents,"1:1",
                &[limb(path.last().unwrap()[0])],&points(&path),time);
            assert_eq!(packets,vec![rove_client_core::replication_out::contact_state_batch(
                &[((2,5),(1,8),state)]).unwrap()],"{time}");
            assert_eq!((sim.character.begins,sim.character.ends,sim.character.active.len()),counts);
        }
        // Half-turn about a stationary root, even when the root cannot
        // touch and the only reported part is an offset hand.
        for (z,expected) in [(0.,0),(-4.,1)] {
            let mut sim = Simulation::default();
            let mut hand = limb(4.);
            hand.pose.position[2] = z;
            let mut arc = points(&[[0.,2.,z];2]);
            arc[0].yaw = -std::f64::consts::PI;
            sim.character_contacts_along(&view,&parents,"1:1",&[hand],&arc,9.);
            assert_eq!((sim.character.begins,sim.character.ends),(expected,expected),"pivot z={z}");
        }
    }

    #[test]
    fn character_touch_groups_filter_each_limb_and_end_on_mask_edits() {
        let mut store = created(json!([
            {"id":"1:1","class_name":"Workspace","received_creation_complete":true,
             "properties":{"TouchesUseCollisionGroups":true}},
            {"id":"1:8","class_name":"Part","parent":"1:1","received_creation_complete":true,
             "properties":{"Anchored":true,"CanTouch":true,"CanCollide":false,"Shape":1,
                "CollisionGroupId":2,"Size":{"$vector3":[2,2,2]},
                "CFrame":{"$cframe":{"position":[0,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}}}},
            {"id":"1:9","class_name":"TouchTransmitter","parent":"1:8","properties":{}},
            {"id":"2:5","class_name":"Part","parent":"1:1","properties":{"CollisionGroupReplicate":"\u{1}Players"}},
            {"id":"2:6","class_name":"Part","parent":"1:1","properties":{"CollisionGroup":"Default"}}
        ]));
        let parents = HashMap::from([("Part".into(), "BasePart".into())]);
        let limbs = [5,6].map(|n| CharacterPart { mesh:None,
            id: format!("2:{n}"), generation: n-1,
            pose: PosedPrimitive {position:[0.;3],rotation:[1.,0.,0.,0.,1.,0.,0.,0.,1.],size:[1.;3],shape:1},
        });
        let mut sim = Simulation::default();
        sim.character_contacts(&store.view(), &parents, "1:1", &limbs, 0.);
        assert!(sim.character.active.is_empty());
        let rows = vec![json!({"kind":"create","sequence":6,"node":{
            "id":"1:10","class_name":"PhysicsService",
            "properties":{"CollisionGroups":"Default^0^-1\\Players^1^-1\\Sensor^2^-2"}
        }})];
        store.apply_delta(&json!({"version":1,"delta":true,"sequence":6,"actions":rows})).unwrap();
        sim.observe_scene_actions(&rows);
        sim.character_contacts(&store.view(), &parents, "1:1", &limbs, 0.01);
        assert_eq!(sim.character.active.len(), 1);
        // The newer binary matrix permits both limbs, unlike the legacy row.
        let rows = vec![json!({"kind":"set","sequence":7,"id":"1:10","fields":{
            "CollisionGroupData":{"$bytes_hex":
                "01030004ffffffff0744656661756c740104ffffffff07506c61796572730204ffffffff0653656e736f72"}
        }})];
        store.apply_delta(&json!({"version":1,"delta":true,"sequence":7,"actions":rows})).unwrap();
        sim.observe_scene_actions(&rows);
        sim.character_contacts(&store.view(), &parents, "1:1", &limbs, 0.02);
        assert_eq!(sim.character.active.len(), 2);
        assert_eq!(sim.listeners.scans, 1);
        let mut check = |seq: u64, fields: Value, active: usize, begins: u64, ends: u64| {
            let rows = vec![json!({"kind":"set","sequence":seq,"id":"1:1","fields":fields})];
            store.apply_delta(&json!({"version":1,"delta":true,"sequence":seq,"actions":rows})).unwrap();
            sim.observe_scene_actions(&rows);
            sim.character_contacts(&store.view(), &parents, "1:1", &limbs, seq as f64);
            assert_eq!((sim.character.active.len(), sim.character.begins, sim.character.ends),
                (active, begins, ends), "sequence {seq}");
        };
        // A workspace mask now overrides the service fallback.
        check(8, json!({"CollisionGroups":"Default^0^-1\\Players^1^-5\\Sensor^2^-2"}), 0, 2, 2);
        check(9, json!({"TouchesUseCollisionGroups":false}), 2, 4, 2);
        check(10, json!({"TouchesUseCollisionGroups":true}), 0, 4, 4);
    }

    #[test]
    fn character_contacts_track_split_listener_edits_between_scans() {
        check_listener_edits(true);
        check_listener_edits(false);
    }

    fn check_listener_edits(anchored: bool) {
        let mut store = created(json!([
            {"id":"1:1","class_name":"Workspace","received_creation_complete":true,"properties":{}},
            {"id":"1:8","class_name":"Part","parent":"1:1","received_creation_complete":true,
             "properties":{"Anchored":anchored,"NetworkOwnerV3":9,"CanTouch":true,"CanCollide":false,"Shape":1,
                "Size":{"$vector3":[8,1,1]},"CFrame":{"position":[20,0,0],"rotation_id":2}}},
            {"id":"1:9","class_name":"TouchTransmitter","parent":"1:8","properties":{}},
            {"id":"2:5","class_name":"Part","parent":"1:1","properties":{}}
        ]));
        let parents = HashMap::from([("Part".into(),"BasePart".into())]);
        let limbs = [CharacterPart { mesh:None,id:"2:5".into(),generation:4,
            pose:PosedPrimitive { position:[3.,0.,0.], rotation:rove_client_core::physics::IDENTITY_ROTATION,
                size:[1.;3],shape:1 } }];
        let mut sim = Simulation::default();
        assert!(sim.character_contacts(&store.view(),&parents,"1:1",&limbs,1.).is_empty());
        for (seq,fields,active) in [
            (5,json!({"Position":[0,0,0]}),true),
            (6,json!({"Orientation":[0,90,0]}),false),
            (7,json!({"Rotation":[0,0,0]}),true),
            (8,json!({"Position":{"$vector3":[20,0,0]}}),false),
        ] {
            let rows = vec![json!({"kind":"set","sequence":seq,"id":"1:8","fields":fields})];
            store.apply_delta(&json!({"version":1,"delta":true,"sequence":seq,"actions":rows})).unwrap();
            sim.observe_scene_actions(&rows);
            // Contact state changes immediately even when reports are batched.
            sim.character_contacts(&store.view(),&parents,"1:1",&limbs,1.+seq as f64/100.);
            sim.character_contacts(&store.view(),&parents,"1:1",&limbs,1.001+seq as f64/100.);
            assert_eq!(sim.character.begins + sim.character.ends,seq-4,"sequence {seq}");
            assert_eq!(sim.character.active.len(),usize::from(active),"sequence {seq}");
            assert_eq!(sim.listeners.builds,1);
        }
        if anchored { return; }
        sim.bodies.insert("1:8".into(), Body {
            intent: json!({"received_sequence":8,"created_sequence":2,"received_owner":9}),
            frame: PartFrame { id: (1<<32)+8, position:[0.;3],
                rotation:rove_client_core::physics::IDENTITY_ROTATION,
                linear:[0.;3],angular:[0.;3] },
            at:1.09,
        });
        sim.character_contacts(&store.view(),&parents,"1:1",&limbs,1.09);
        assert_eq!(sim.character.active.len(),1);
        assert_eq!(sim.listeners.items()[0].bounds.unwrap().center,[20.,0.,0.]);
        let rows = vec![json!({"kind":"set","sequence":9,"id":"1:8","fields":{"Position":[22,0,0]}})];
        store.apply_delta(&json!({"version":1,"delta":true,"sequence":9,"actions":rows})).unwrap();
        sim.observe_scene_actions(&rows);
        sim.character_contacts(&store.view(),&parents,"1:1",&limbs,1.1);
        assert!(sim.character.active.is_empty());
        assert_eq!((sim.character.begins,sim.character.ends),(3,3));
    }

    #[test]
    fn character_contacts_begin_end_and_forget_removed_listeners() {
        // A cylinder coin listener (anchored, CanCollide false) and a mesh limb.
        let mut store = created(json!([
            {"id":"1:1","class_name":"Workspace","received_creation_complete":true,"properties":{}},
            {"id":"1:8","class_name":"Part","parent":"1:1","received_creation_complete":true,
             "properties":{"Anchored":true,"CanTouch":true,"CanCollide":false,"Shape":2,"Size":{"$vector3":[1.2,2,2]},
                "CFrame":{"$cframe":{"position":[0,2,0],"rotation":[0,0,1,0,1,0,-1,0,0]}}}},
            {"id":"1:9","class_name":"TouchTransmitter","parent":"1:8","properties":{}},
            {"id":"2:5","class_name":"MeshPart","parent":"1:1","properties":{"Size":{"$vector3":[1,1,1]}}}
        ]));
        let parents = HashMap::from([("Part".into(), "BasePart".into()), ("MeshPart".into(), "BasePart".into())]);
        let limb = |x: f64, y: f64| crate::character_contacts::CharacterPart { mesh:None,
            id: "2:5".into(), generation: 4,
            pose: PosedPrimitive {position:[x,y,0.],rotation:[1.,0.,0.,0.,1.,0.,0.,0.,1.],size:[1.,1.,1.],shape:1},
        };
        let mut sim = Simulation::default();
        let view = store.view();
        assert_eq!(sim.character_contacts(&view, &parents, "1:1", &[limb(5., 2.)], 1.), Vec::<Vec<u8>>::new());
        let began = sim.character_contacts(&view, &parents, "1:1", &[limb(0.5, 2.)], 2.).remove(0);
        assert_eq!(began, rove_client_core::replication_out::contact_batch(&[((2,5),(1,8),true)]).unwrap());
        // Staying inside sends nothing; inside the box corner but off the disc ends it.
        assert_eq!(sim.character_contacts(&view, &parents, "1:1", &[limb(0.2, 2.)], 3.), Vec::<Vec<u8>>::new());
        let ended = sim.character_contacts(&view, &parents, "1:1", &[limb(1.3, 3.3)], 4.).remove(0);
        assert_eq!(ended, rove_client_core::replication_out::contact_batch(&[((2,5),(1,8),false)]).unwrap());
        assert!(sim.character_contacts(&view, &parents, "1:1", &[limb(0., 2.)], 5.).len() == 1);
        drop(view);
        // The coin is collected (destroyed): no TouchEnded is invented.
        let rows = vec![json!({"kind":"remove","sequence":10,"id":"1:8"})];
        store.apply_delta(&json!({"version":1,"delta":true,"sequence":10,"actions":rows})).unwrap();
        sim.observe_scene_actions(&rows);
        assert_eq!(sim.character_contacts(&store.view(), &parents, "1:1", &[limb(5., 2.)], 6.), Vec::<Vec<u8>>::new());
        assert_eq!(sim.report(false)["character_contacts"]["begins"], 2);
        assert_eq!(sim.report(false)["character_contacts"]["ends"], 1);
        assert_eq!(sim.report(false)["character_contacts"]["active"], 0);
    }

    #[test]
    fn a_seat_is_touched_without_a_script_listening_and_a_disabled_one_is_not() {
        // A car's VehicleSeat (welded, unanchored, no TouchTransmitter, and
        // CanTouch and Disabled left at their defaults): the server seats a
        // character whose touch with it the client reports.
        let store = created(json!([
            {"id":"1:1","class_name":"Workspace","received_creation_complete":true,"properties":{}},
            {"id":"1:8","class_name":"VehicleSeat","parent":"1:1","received_creation_complete":true,
             "properties":{"Anchored":false,"Size":{"$vector3":[2,1,2]},
                "CFrame":{"$cframe":{"position":[0,1,0],"rotation":[1,0,0,0,1,0,0,0,1]}}}},
            {"id":"1:9","class_name":"Seat","parent":"1:1","received_creation_complete":true,
             "properties":{"Anchored":true,"CanTouch":true,"Disabled":true,"Size":{"$vector3":[2,1,2]},
                "CFrame":{"$cframe":{"position":[10,1,0],"rotation":[1,0,0,0,1,0,0,0,1]}}}},
            {"id":"2:5","class_name":"Part","parent":"1:1","properties":{"Size":{"$vector3":[2,2,1]}}}
        ]));
        let parents = HashMap::from([("Part".into(), "BasePart".into()), ("Seat".into(), "Part".into()),
            ("VehicleSeat".into(), "BasePart".into())]);
        let root = |x: f64| crate::character_contacts::CharacterPart { mesh:None,
            id: "2:5".into(), generation: 4,
            pose: PosedPrimitive {position:[x,2.2,0.],rotation:[1.,0.,0.,0.,1.,0.,0.,0.,1.],size:[2.,2.,1.],shape:1},
        };
        let mut sim = Simulation::default();
        let view = store.view();
        let began = sim.character_contacts(&view, &parents, "1:1", &[root(0.)], 1.).remove(0);
        assert_eq!(began, rove_client_core::replication_out::contact_batch(&[((2,5),(1,8),true)]).unwrap());
        // Staying on it keeps the touch (the seat is unanchored, still a listener).
        assert_eq!(sim.character_contacts(&view, &parents, "1:1", &[root(0.)], 2.), Vec::<Vec<u8>>::new());
        // The disabled seat seats no one, so its touch isn't reported.
        assert_eq!(sim.character_contacts(&view, &parents, "1:1", &[root(10.)], 3.).remove(0),
            rove_client_core::replication_out::contact_batch(&[((2,5),(1,8),false)]).unwrap());
        // Standing on the seat's top face, a hair above it (a CanCollide seat
        // holds the body on top), still touches it: the seat's top is y 1.5.
        let standing = |y: f64| crate::character_contacts::CharacterPart { mesh:None,
            id: "2:5".into(), generation: 4,
            pose: PosedPrimitive {position:[0.,y,0.],rotation:[1.,0.,0.,0.,1.,0.,0.,0.,1.],size:[2.,2.,1.],shape:1},
        };
        assert_eq!(sim.character_contacts(&view, &parents, "1:1", &[standing(2.55)], 4.).remove(0),
            rove_client_core::replication_out::contact_batch(&[((2,5),(1,8),true)]).unwrap());
        assert_eq!(sim.seat_contacts(&view), vec!["1:8".to_owned()]);
        // Half a stud above it is off the seat.
        assert_eq!(sim.character_contacts(&view, &parents, "1:1", &[standing(3.0)], 5.).remove(0),
            rove_client_core::replication_out::contact_batch(&[((2,5),(1,8),false)]).unwrap());
        assert!(sim.seat_contacts(&view).is_empty());
    }

    #[test]
    fn walking_into_a_solid_listener_touches_it_where_the_controller_stops() {
        // weird strict dad's lobby gate: an anchored, CanCollide wall 1.16
        // studs thick with a Touched listener, walked into face first. The
        // controller's 0.75-stud column stops a 1-stud-deep torso 0.25 short
        // of the face; on Roblox the torso presses onto it and Touched fires.
        // A see-through (CanCollide false) listener as near is not touched.
        let store = created(json!([
            {"id":"1:1","class_name":"Workspace","received_creation_complete":true,"properties":{}},
            {"id":"1:8","class_name":"Part","parent":"1:1","received_creation_complete":true,
             "properties":{"Anchored":true,"CanTouch":true,"CanCollide":true,"Size":{"$vector3":[24.56,21.23,1.16]},
                "CFrame":{"$cframe":{"position":[0,12,0],"rotation":[1,0,0,0,1,0,0,0,1]}}}},
            {"id":"1:9","class_name":"TouchTransmitter","parent":"1:8","properties":{}},
            {"id":"1:10","class_name":"Part","parent":"1:1","received_creation_complete":true,
             "properties":{"Anchored":true,"CanTouch":true,"CanCollide":false,"Size":{"$vector3":[24.56,21.23,1.16]},
                "CFrame":{"$cframe":{"position":[100,12,0],"rotation":[1,0,0,0,1,0,0,0,1]}}}},
            {"id":"1:11","class_name":"TouchTransmitter","parent":"1:10","properties":{}},
            {"id":"2:5","class_name":"Part","parent":"1:1","properties":{"Size":{"$vector3":[2,2,1]}}}
        ]));
        let parents = HashMap::from([("Part".into(), "BasePart".into())]);
        let torso = |x: f64, z: f64| crate::character_contacts::CharacterPart { mesh:None,
            id: "2:5".into(), generation: 4,
            pose: PosedPrimitive {position:[x,4.5,z],rotation:[1.,0.,0.,0.,1.,0.,0.,0.,1.],size:[2.,2.,1.],shape:1},
        };
        let mut sim = Simulation::default();
        let view = store.view();
        // Walking up: 2 studs from the face, nothing.
        assert_eq!(sim.character_contacts(&view, &parents, "1:1", &[torso(0., -3.08)], 1.), Vec::<Vec<u8>>::new());
        // Stopped by the wall, the torso's face 0.25 from the gate's (z -0.58).
        let began = sim.character_contacts(&view, &parents, "1:1", &[torso(0., -1.33)], 2.).remove(0);
        assert_eq!(began, rove_client_core::replication_out::contact_batch(&[((2,5),(1,8),true)]).unwrap());
        // Stepping back half a stud ends it.
        let ended = sim.character_contacts(&view, &parents, "1:1", &[torso(0., -1.83)], 3.).remove(0);
        assert_eq!(ended, rove_client_core::replication_out::contact_batch(&[((2,5),(1,8),false)]).unwrap());
        // The same gap from a part you can walk through is no touch.
        assert_eq!(sim.character_contacts(&view, &parents, "1:1", &[torso(100., -1.33)], 4.), Vec::<Vec<u8>>::new());
    }

    #[test]
    fn pose_refresh_pending_ids_are_bounded() {
        let mut simulation = Simulation {dirty:false, ..Default::default()};
        for id in 0..5000 {
            simulation.observe_scene_actions(&[json!({"kind":"set","id":id.to_string(),"fields":{"CFrame":null}})]);
        }
        // Past the bound the scene is rebuilt instead, so the ids are dropped.
        assert!(simulation.pose_changes.is_empty());
        assert!(simulation.dirty);
    }

    #[test]
    fn character_contacts_broadphase_cull_and_group_skip_emit_touch_ended_while_removed_listener_stays_silent() {
        let mut store = created(json!([
            {"id":"game","class_name":"DataModel","properties":{}},
            {"id":"1:1","class_name":"Workspace","parent":"game","received_creation_complete":true,"properties":{}},
            {"id":"1:2","class_name":"ReplicatedStorage","parent":"game","properties":{}},
            {"id":"1:3","class_name":"Model","parent":"1:1","properties":{}},
            {"id":"1:8","class_name":"MeshPart","parent":"1:1","received_creation_complete":true,
             "properties":{"Anchored":true,"Size":{"$vector3":[2,2,2]},
                "CFrame":{"$cframe":{"position":[0,2,0],"rotation":[1,0,0,0,1,0,0,0,1]}}}},
            {"id":"1:9","class_name":"TouchTransmitter","parent":"1:8","properties":{}},
            {"id":"1:10","class_name":"Part","parent":"1:3","received_creation_complete":true,
             "properties":{"Anchored":true,"Size":{"$vector3":[2,2,2]},
                "CFrame":{"$cframe":{"position":[0,2,0],"rotation":[1,0,0,0,1,0,0,0,1]}}}},
            {"id":"1:11","class_name":"TouchTransmitter","parent":"1:10","properties":{}},
            {"id":"2:5","class_name":"MeshPart","parent":"1:1","received_creation_complete":true,
             "properties":{"Size":{"$vector3":[1,1,1]}}}
        ]));
        let parents = HashMap::from([("Part".into(), "BasePart".into()), ("MeshPart".into(), "BasePart".into())]);
        let limb = |x: f64, y: f64| crate::character_contacts::CharacterPart {
            mesh: None, id: "2:5".into(), generation: 10,
            pose: PosedPrimitive {position:[x,y,0.],rotation:[1.,0.,0.,0.,1.,0.,0.,0.,1.],size:[1.,1.,1.],shape:1},
        };
        let mut sim = Simulation::default();
        // Both 1:10 (Part inside Model 1:3) and 1:8 (MeshPart with omitted CanTouch=true) begin touching.
        let began = sim.character_contacts(&store.view(), &parents, "1:1", &[limb(0., 2.)], 1.).into_iter().next().unwrap();
        assert_eq!(
            began,
            rove_client_core::replication_out::contact_batch(&[((2,5),(1,10),true), ((2,5),(1,8),true)]).unwrap()
        );
        assert_eq!(sim.report(false)["character_contacts"]["active"], 2);

        // Reparent Model 1:3 to ReplicatedStorage: 1:10 leaves Workspace -> ends silently without TouchEnded.
        let r_move = vec![json!({"kind":"set","sequence":20,"id":"1:3","fields":{"Parent":{"$ref":"1:2"}}})];
        store.apply_delta(&json!({"version":1,"delta":true,"sequence":20,"actions":r_move})).unwrap();
        sim.observe_scene_actions(&r_move);
        assert!(sim.character_contacts(&store.view(), &parents, "1:1", &[limb(0., 2.)], 1.1).is_empty());
        assert_eq!(sim.report(false)["character_contacts"]["active"], 1);
        assert_eq!(sim.report(false)["character_contacts"]["ends"], 0);

        // Teleport far away so 1:8 is culled by broadphase (d > reach + half): MUST emit TouchEnded!
        let ended = sim.character_contacts(&store.view(), &parents, "1:1", &[limb(500., 2.)], 1.2).into_iter().next().unwrap();
        assert_eq!(
            ended,
            rove_client_core::replication_out::contact_batch(&[((2,5),(1,8),false)]).unwrap()
        );
        assert_eq!(sim.report(false)["character_contacts"]["active"], 0);
        assert_eq!(sim.report(false)["character_contacts"]["ends"], 1);

        // Re-enter touch with 1:8, then flip TouchesUseCollisionGroups=true with 1:8 in non-Default group -> emits TouchEnded.
        assert!(!sim.character_contacts(&store.view(), &parents, "1:1", &[limb(0., 2.)], 1.3).is_empty());
        let r_grp = vec![
            json!({"kind":"set","sequence":21,"id":"1:1","fields":{"TouchesUseCollisionGroups":true,"CollisionGroups":"Default^0^-3\\Enemies^1^-2"}}),
            json!({"kind":"set","sequence":22,"id":"1:8","fields":{"CollisionGroup":"Enemies"}}),
        ];
        store.apply_delta(&json!({"version":1,"delta":true,"sequence":22,"actions":r_grp})).unwrap();
        sim.observe_scene_actions(&r_grp);
        let grp_ended = sim.character_contacts(&store.view(), &parents, "1:1", &[limb(0., 2.)], 1.41).into_iter().next().unwrap();
        assert_eq!(
            grp_ended,
            rove_client_core::replication_out::contact_batch(&[((2,5),(1,8),false)]).unwrap()
        );
        assert_eq!(sim.report(false)["character_contacts"]["active"], 0);

        // Re-enter touch with 1:8 (CollisionGroup back to Default), then remove its TouchTransmitter -> ends silently.
        let r_restore = vec![json!({"kind":"set","sequence":23,"id":"1:8","fields":{"CollisionGroup":"Default"}})];
        store.apply_delta(&json!({"version":1,"delta":true,"sequence":23,"actions":r_restore})).unwrap();
        sim.observe_scene_actions(&r_restore);
        assert!(!sim.character_contacts(&store.view(), &parents, "1:1", &[limb(0., 2.)], 1.52).is_empty());
        let r_rm_tx = vec![json!({"kind":"remove","sequence":24,"id":"1:9"})];
        store.apply_delta(&json!({"version":1,"delta":true,"sequence":24,"actions":r_rm_tx})).unwrap();
        sim.observe_scene_actions(&r_rm_tx);
        assert!(sim.character_contacts(&store.view(), &parents, "1:1", &[limb(0., 2.)], 1.6).is_empty());
        assert_eq!(sim.report(false)["character_contacts"]["active"], 0);
        assert_eq!(sim.report(false)["character_contacts"]["ends"], 2);
    }

    #[test]
    fn character_contacts_splits_more_than_64_transitions_into_packets() {
        let mut nodes = vec![
            json!({"id":"1:1","class_name":"Workspace","received_creation_complete":true,"properties":{}}),
            json!({"id":"2:5","class_name":"MeshPart","parent":"1:1","received_creation_complete":true,
                "properties":{"Size":{"$vector3":[4,4,4]}}}),
        ];
        for i in 10..90 {
            nodes.push(json!({
                "id": format!("1:{i}"), "class_name": "Part", "parent": "1:1",
                "received_creation_complete": true,
                "properties": {
                    "Anchored": true,
                    "Size": {"$vector3": [2, 2, 2]},
                    "CFrame": {"$cframe": {"position": [0, 2, 0], "rotation": [1,0,0,0,1,0,0,0,1]}}
                }
            }));
            nodes.push(json!({
                "id": format!("3:{i}"), "class_name": "TouchTransmitter", "parent": format!("1:{i}"), "properties": {}
            }));
        }
        let store = created(Value::Array(nodes));
        let parents = HashMap::from([("Part".into(), "BasePart".into()), ("MeshPart".into(), "BasePart".into())]);
        let limb = |x: f64| crate::character_contacts::CharacterPart {
            mesh: None, id: "2:5".into(), generation: 2,
            pose: PosedPrimitive {position:[x,2.,0.],rotation:[1.,0.,0.,0.,1.,0.,0.,0.,1.],size:[4.,4.,4.],shape:1},
        };
        let mut sim = Simulation::default();
        let view = store.view();

        for (x, time, count, active) in [(0., 1., "begins", 80), (500., 1.2, "ends", 0)] {
            let packets = sim.character_contacts(&view, &parents, "1:1", &[limb(x)], time);
            assert_eq!(packets.len(), 2);
            assert_eq!(packets[0].len(), 64 * 11 + 2);
            assert_eq!(packets[1].len(), 16 * 11 + 2);
            let report = sim.report(false);
            assert_eq!(report["character_contacts"][count], 80);
            assert_eq!(report["character_contacts"]["active"], active);
            assert!(sim.character_contacts(&view, &parents, "1:1", &[limb(x)], time + 0.11).is_empty());
        }
    }
}
