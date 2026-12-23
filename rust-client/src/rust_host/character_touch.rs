//! Touched and TouchEnded between the local player's character and the parts
//! scripts listen on, while the live session's simulator drives the character.
//!
//! Local physics leaves such a character out (it neither steps nor touch-tests
//! it), so a LocalScript's `part.Touched` never fired when the player's own
//! character met the part: walking into it, or a script moving an anchored part
//! onto the standing character. A real client finds these contacts in its own
//! simulation of its character, whatever moved. sUNC's getconnections test does
//! the latter: it moves the anchored "I AM SUNC_0" part onto the idle character
//! and waits for its Touched connection to run.
//!
//! Either side can own the Touched or TouchEnded connection. Oriented boxes cull distant
//! pairs before either side needs its detailed collision geometry.
//!
//! The same holds for a received unanchored part this client owns (simulates)
//! that a script moves by CFrame: the client finds the contact and fires
//! Touched and TouchEnded locally, besides reporting it to the server (sUNC,
//! after its list, moves such a part in and out of an anchored part; Rove
//! reported the touch to the server but a local listener heard nothing). Parts
//! moved this way are remembered (`note_owned_mover`) and tested like
//! character parts while they stay live, unanchored BaseParts.

use super::super::{geometry::{self, FixedGeometry, PosedPrimitive}, joint_graph, signals, world};
use super::local_physics;
use mlua::{Lua, MultiValue};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::sync::Arc;

/// Above this threshold, cull direct listeners with cached world bounds.
const MAX_LISTENERS: usize = 2_048;
/// Faces that meet count as touching, as Roblox's contact tolerance does.
const CONTACT_MARGIN: f64 = 1.0e-3;

// A busy limb can be in thousands of pairs. Share its ID across them
// rather than evicting still-active contacts and inventing TouchEnded.
type ContactPairs = BTreeSet<(Arc<str>, Arc<str>)>;

#[derive(Default)]
struct ActiveContacts {
    world: u64,
    character: Option<String>,
    limbs: BTreeSet<Arc<str>>,
    pairs: ContactPairs,
    departed: Vec<(Arc<str>, Arc<str>)>,
}

#[derive(Clone, Copy)]
struct Box3 {
    center: [f64; 3],
    axes: [[f64; 3]; 3],
    half: [f64; 3],
    extents: [f64; 3],
}

impl Box3 {
    fn of(ctx: &world::WorldRef, id: &str) -> Option<Self> {
        let (center, r) = local_physics::read_part_frame(ctx, id)?;
        let size = local_physics::read_part_size(ctx, id)?;
        let half = [size[0] * 0.5, size[1] * 0.5, size[2] * 0.5];
        let axes = [[r[0], r[3], r[6]], [r[1], r[4], r[7]], [r[2], r[5], r[8]]];
        let extents = [
            r[0].abs() * half[0] + r[1].abs() * half[1] + r[2].abs() * half[2],
            r[3].abs() * half[0] + r[4].abs() * half[1] + r[5].abs() * half[2],
            r[6].abs() * half[0] + r[7].abs() * half[1] + r[8].abs() * half[2],
        ];
        (center.iter().chain(&half).all(|v| v.is_finite())).then_some(Self { center, axes, half, extents })
    }

    fn bounds_overlap(&self, min: [f64; 3], max: [f64; 3]) -> bool {
        (0..3).all(|i| {
            self.center[i] - self.extents[i] <= max[i] + CONTACT_MARGIN
                && self.center[i] + self.extents[i] >= min[i] - CONTACT_MARGIN
        })
    }

    /// Separating-axis test of two oriented boxes.
    fn overlaps(&self, other: &Self) -> bool {
        if !other.bounds_overlap(
            std::array::from_fn(|i| self.center[i] - self.extents[i]),
            std::array::from_fn(|i| self.center[i] + self.extents[i]),
        ) {
            return false;
        }
        let dot = |x: [f64; 3], y: [f64; 3]| x[0] * y[0] + x[1] * y[1] + x[2] * y[2];
        let delta: [f64; 3] = std::array::from_fn(|i| other.center[i] - self.center[i]);
        let separated = |axis: [f64; 3]| {
            let length = dot(axis, axis).sqrt();
            if length < 1.0e-9 {
                return false;
            }
            let ra: f64 = (0..3).map(|k| self.half[k] * dot(axis, self.axes[k]).abs()).sum();
            let rb: f64 = (0..3).map(|k| other.half[k] * dot(axis, other.axes[k]).abs()).sum();
            dot(axis, delta).abs() > ra + rb + CONTACT_MARGIN * length
        };
        for axis in self.axes.iter().chain(other.axes.iter()) {
            if separated(*axis) {
                return false;
            }
        }
        for x in self.axes {
            for y in other.axes {
                let cross = [
                    x[1] * y[2] - x[2] * y[1],
                    x[2] * y[0] - x[0] * y[2],
                    x[0] * y[1] - x[1] * y[0],
                ];
                if separated(cross) {
                    return false;
                }
            }
        }
        true
    }
}

// Cache only for this step: scripts can change the pose, size or fidelity
// between frames. Keep the common block path allocation-free.
enum ContactShape {
    Block,
    Primitive(i64),
    Mesh(Box<FixedGeometry>),
}

impl ContactShape {
    fn load(ctx: &world::WorldRef, id: &str) -> Self {
        if let Ok(Some(mesh)) = FixedGeometry::volume_mesh(ctx, id, &mut 0) {
            return Self::Mesh(Box::new(mesh));
        }
        match geometry::simulation_shape(&ctx.borrow(), id) {
            1 => Self::Block,
            kind => Self::Primitive(i64::from(kind)),
        }
    }

    fn posed(&self, bounds: &Box3) -> PosedPrimitive {
        PosedPrimitive {
            position: bounds.center,
            rotation: std::array::from_fn(|i| bounds.axes[i % 3][i / 3]),
            size: bounds.half.map(|h| h * 2.),
            shape: match self { Self::Primitive(kind) => *kind, _ => 1 },
        }
    }

    fn touches(&self, a: &Box3, other: &Self, b: &Box3) -> bool {
        match (self, other) {
            (Self::Block, Self::Block) => Some(true), // already passed the oriented box test
            (Self::Mesh(x), Self::Mesh(y)) => x.mesh_within(y, CONTACT_MARGIN, &mut 0),
            (Self::Mesh(x), _) => x.within_motion(&other.posed(b), CONTACT_MARGIN, &mut 0),
            (_, Self::Mesh(y)) => y.within_motion(&self.posed(a), CONTACT_MARGIN, &mut 0),
            _ => FixedGeometry::primitives_within(&self.posed(a), &other.posed(b), CONTACT_MARGIN),
        }.unwrap_or(false)
    }
}

// Multiple terrain snapshots may share a workspace. Invalidate all
// changed surfaces in one journal walk, not once per moving limb.
#[derive(Default)]
struct TouchTerrain {
    world: u64,
    cursor: (u64,u64),
    entries: joint_graph::FastMap<Arc<str>, Option<Rc<FixedGeometry>>>,
    bytes: usize,
}

fn terrain_surface(lua: &Lua, ctx: &world::WorldRef, id: &str) -> Option<Rc<FixedGeometry>> {
    let w = ctx.borrow();
    let cursor=w.nodes.sync_cursor();
    if let Some(mut cache) = lua.app_data_mut::<TouchTerrain>() {
        if cache.world!=w.uid || (cache.cursor!=cursor &&
            !w.nodes.physics_changes_with_pose_since(cache.cursor, |part,_| {
                if let Some(Some(mesh))=cache.entries.remove(part) {
                    cache.bytes-=mesh.bytes();
                }
            })) {
            cache.entries.clear();
            cache.bytes=0;
            cache.world=w.uid;
        }
        cache.cursor=cursor;
        if let Some(mesh)=cache.entries.get(id) {return mesh.clone();}
    }
    const BUDGET: usize = 2 * 1024 * 1024;
    let mesh=FixedGeometry::load(ctx,id).map(|mut surface| {
        surface.index_triangles(BUDGET);
        Rc::new(surface)
    });
    let bytes=mesh.as_ref().map_or(0,|m|m.bytes());
    // Cache the absence of a triangle surface too. Voxel contacts still
    // read the current solid cells in on_terrain on every query.
    if bytes<=BUDGET {
        let key=w.nodes.shared_id(id)?;
        if let Some(mut cache)=lua.app_data_mut::<TouchTerrain>() {
            if cache.entries.len()<128 && cache.bytes+bytes<=BUDGET {
                cache.entries.insert(key,mesh.clone());
                cache.bytes+=bytes;
            }
            return mesh;
        }
        let mut cache=TouchTerrain {world:w.uid,cursor,bytes,..Default::default()};
        cache.entries.insert(key,mesh.clone());
        lua.set_app_data(cache);
    }
    mesh
}

fn on_terrain(ctx: &world::WorldRef, terrain: &str, id: &str, bounds: &Box3,
    cached: &mut Option<ContactShape>, mesh: Option<&FixedGeometry>) -> bool {
    let low = std::array::from_fn(|i| bounds.center[i] - bounds.extents[i] - CONTACT_MARGIN);
    let high = std::array::from_fn(|i| bounds.center[i] + bounds.extents[i] + CONTACT_MARGIN);
    geometry::terrain_voxels::touches_solid(ctx, terrain, low, high, |min,max| {
        let half = std::array::from_fn(|i| (max[i] - min[i]) * 0.5);
        let cell = Box3 {
            center: std::array::from_fn(|i| min[i] + half[i]),
            axes: [[1.,0.,0.],[0.,1.,0.],[0.,0.,1.]],
            half, extents: half,
        };
        cell.overlaps(bounds) && cached.get_or_insert_with(|| ContactShape::load(ctx,id))
            .touches(bounds, &ContactShape::Block, &cell)
    }) || mesh.is_some_and(|surface| {
        let (min, max) = surface.translated_bounds([0.;3]);
        if (0..3).any(|i| high[i] < min[i] || low[i] > max[i]) { return false; }
        match cached.get_or_insert_with(|| ContactShape::load(ctx,id)) {
            ContactShape::Mesh(body) => body.mesh_within(surface, CONTACT_MARGIN, &mut 0),
            shape => surface.within_motion(&shape.posed(bounds), CONTACT_MARGIN, &mut 0),
        }.unwrap_or(false)
    })
}

fn can_touch(ctx: &world::WorldRef, id: &str) -> bool {
    world::is_a(ctx, id, "BasePart")
        && !world::is_a(ctx, id, "Terrain")
        && local_physics::read_bool(ctx, id, "CanTouch") != Some(false)
}

fn in_workspace(ctx: &world::WorldRef, id: &str, workspace: &str) -> bool {
    local_physics::in_world_root_except(&ctx.borrow(), id, workspace, None)
}

// Keep a single departure per sampled pair even if both endpoints
// toggle repeatedly before the next character step.
pub(crate) fn disable_touches(lua: &Lua, ctx: &world::WorldRef, id: &str) {
    retain_contacts(lua, ctx.borrow().uid, |part| part != id);
}

pub(super) fn has_contacts(lua: &Lua, uid: u64) -> bool {
    lua.app_data_ref::<ActiveContacts>().is_some_and(|active| active.world == uid
        && (!active.pairs.is_empty() || !active.departed.is_empty()))
}

pub(super) fn forget_destroyed(lua: &Lua, uid: u64, gone: impl Fn(&str) -> bool) {
    let Some(mut active) = lua.app_data_mut::<ActiveContacts>() else { return };
    if active.world != uid { return; }
    let keep = |(a,b): &(Arc<str>,Arc<str>)| !gone(a) && !gone(b);
    active.pairs.retain(keep);
    active.departed.retain(keep);
    active.limbs.retain(|id| !gone(id));
}

#[derive(Default)]
pub(super) struct CountCache(std::cell::Cell<Option<([u64; 8], i64)>>);

// Event history only covers subscribed endpoints. Count the complete
// live set on demand without subscribing or retaining a second pair set.
pub(super) fn additional_contacts(
    lua: &Lua, ctx: &world::WorldRef, workspace: &str, solver: Option<(&ContactPairs, &CountCache)>,
) -> i64 {
    let w=ctx.borrow();
    if w.services.get("Workspace").map(String::as_str) != Some(workspace) || world::uses_actor_namespace(ctx) {
        return 0;
    }
    let movers=lua.app_data_ref::<OwnedMovers>().filter(|m|m.world==w.uid).map_or(0,|m|m.revision);
    if movers==0 && w.snapshot.get("local_player").and_then(|v|v.as_str()).is_none() {return 0;}
    let stamp=[w.uid,w.nodes.nonvisual_epoch(),w.snapshot_revision,w.joint_topology_revision,
        w.snapshot.workspace_revision,w.sequence,movers,solver.map_or(0,|(s,_)|s.len() as u64)];
    drop(w);
    let cached=match solver {
        Some((_,cache))=>cache.0.get(),
        None=>lua.app_data_ref::<CountCache>().and_then(|cache|cache.0.get()),
    };
    if let Some((key,n))=cached {
        if key==stamp {return n;}
    }
    let mut count=0;
    sample_into(lua,ctx,&BTreeSet::new(),Contacts::Count(solver.map(|(s,_)|s),&mut count));
    let value=Some((stamp,count));
    if let Some((_,cache))=solver {cache.0.set(value);}
    else {lua.set_app_data(CountCache(std::cell::Cell::new(value)));}
    count
}

pub(super) fn retain_contacts(lua: &Lua, uid: u64, member: impl Fn(&str) -> bool) {
    let Some(mut active) = lua.app_data_mut::<ActiveContacts>() else { return };
    if active.world != uid { return; }
    let ActiveContacts { pairs, departed, .. } = &mut *active;
    pairs.retain(|(a, b)| {
        if member(a) && member(b) { return true; }
        departed.push((a.clone(), b.clone()));
        false
    });
}

/// A poll is not a subscription. Sample just this endpoint without
/// replacing the event history or requiring a per-frame scene scan.
pub(crate) fn append_contacts(lua: &Lua, ctx: &world::WorldRef, id: &str, ids: &mut Vec<String>) {
    if world::uses_actor_namespace(ctx) || !ctx.borrow().nodes.is_live(id) { return; }
    let previous = ids.len();
    sample_into(lua, ctx, &BTreeSet::from([id]), Contacts::Poll(id,ids));
    if ids.len() != previous {
        ids.sort_unstable();
        ids.dedup();
    }
}

// A touch observation belongs to one received part and owner, not just
// its ID. Local property overrides cannot extend the observation.
#[derive(Clone, Copy, PartialEq, Eq)]
struct MoverReceipt {
    created: Option<u64>,
    owner: Option<u32>,
}

fn mover_receipt(w: &world::World, id: &str) -> Option<MoverReceipt> {
    w.nodes.with_node(id, |node| {
        if node.destroyed { return None; }
        let (created, owner) = if let Some(p) = &node.projected {
            (p.raw().created_sequence(), p.raw().property("NetworkOwnerV3"))
        } else {
            (None, node.properties.get("NetworkOwnerV3").cloned())
        };
        let owner = match owner {
            Some(value) => Some(crate::rust_host::instance_helpers::parse_owner_peer(&value)? as u32),
            None => None,
        };
        Some(MoverReceipt { created, owner })
    })?
}

/// A Lua state can outlive the world and see the same instance IDs again.
struct OwnedMovers {
    world: u64,
    ids: BTreeMap<Arc<str>, MoverReceipt>,
    revision: u64,
    next_cleanup: usize,
    validated: Option<(u64, (u64,u64), Option<String>, String)>,
}

impl OwnedMovers {
    fn changed(&mut self) {
        // A removed and a newly tracked mover can leave the same count.
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(1);
        self.revision = NEXT.fetch_add(1, Ordering::Relaxed);
        self.validated = None;
    }
}

// Inspect accepted actions in order: comparing only the final snapshot
// misses a transfer and return (or an anchor toggle) in one batch.
pub(in crate::rust_host) fn received_movers(
    lua: &Lua, uid: u64, actions: &[serde_json::Value], previous: u64,
    hierarchy: &crate::rust_host::hierarchy_events::Receipt,
) {
    let Some(mut movers) = lua.app_data_mut::<OwnedMovers>() else { return };
    if movers.world != uid || movers.ids.is_empty() { return; }
    let before = movers.ids.len();
    for (index, action) in actions.iter().enumerate() {
        if movers.ids.is_empty() { break; }
        if action["sequence"].as_u64().unwrap_or(0) <= previous { continue; }
        match action["kind"].as_str() {
            Some("remove" | "destroy") => {
                for id in action["id"].as_str().into_iter()
                    .chain(action["ids"].as_array().into_iter().flatten().filter_map(|v| v.as_str()))
                    .chain(hierarchy.removed(index))
                {
                    movers.ids.remove(id);
                }
            }
            Some("set" | "set_property") => {
                let Some(id) = action["id"].as_str() else { continue };
                let Some(receipt) = movers.ids.get(id) else { continue };
                // Explicit property/key takes precedence over fields.
                let explicit = action.get("property").or_else(|| action.get("key")).and_then(|v| v.as_str());
                let field = |key: &str| {
                    action.get("value").filter(|_| explicit == Some(key))
                        .or_else(|| action["fields"].get(key))
                };
                if field("Anchored").is_some_and(|v| v.as_bool()==Some(true))
                    || field("NetworkOwnerV3").is_some_and(|v| {
                        let owner = crate::rust_host::instance_helpers::parse_owner_peer(v);
                        owner.is_none() || owner != receipt.owner.map(u64::from)
                    })
                {
                    movers.ids.remove(id);
                }
            }
            _ => {}
        }
    }
    if movers.ids.len() != before { movers.changed(); }
}

/// Remember a received part this client owns that a script just moved, so its
/// contacts with listening parts fire Touched and TouchEnded locally.
pub(crate) fn note_owned_mover(lua: &Lua, ctx: &world::WorldRef, id: &str) {
    let world = ctx.borrow();
    let Some(receipt) = mover_receipt(&world, id) else { return };
    let mut movers = lua.remove_app_data::<OwnedMovers>()
        .filter(|m|m.world == world.uid)
        .unwrap_or_else(|| OwnedMovers {
            world: world.uid, ids: BTreeMap::new(), revision: 0, next_cleanup: 256, validated: None,
        });
    if movers.ids.get(id) != Some(&receipt) {
        if let Some(shared) = world.nodes.shared_id(id) {
            movers.ids.insert(shared, receipt);
            movers.changed();
        }
        // Without listeners there is no frame scan. Reclaim destroyed
        // IDs on geometric growth instead of scanning on every write.
        if movers.ids.len() >= movers.next_cleanup {
            movers.ids.retain(|id, old| mover_receipt(&world,id)==Some(*old));
            movers.next_cleanup = movers.ids.len().saturating_mul(2).max(256);
        }
    }
    lua.set_app_data(movers);
}

// Terrain can occupy sparse cells outside its nominal box. Unknown
// poses and large listener sets also use the full candidate path.
fn listener_region(ctx: &world::WorldRef, listeners: &BTreeSet<&str>, count: usize)
    -> Option<([f64;3],[f64;3])> {
    if count < 32 || listeners.is_empty() || listeners.len() > 16 { return None; }
    let mut low = [f64::INFINITY;3];
    let mut high = [f64::NEG_INFINITY;3];
    for &id in listeners {
        if ctx.borrow().nodes.class_name(id) == Some("Terrain") { return None; }
        let b = Box3::of(ctx,id)?;
        for i in 0..3 {
            low[i] = low[i].min(b.center[i]-b.extents[i]-CONTACT_MARGIN);
            high[i] = high[i].max(b.center[i]+b.extents[i]+CONTACT_MARGIN);
        }
    }
    Some((low,high))
}

fn owned_movers(lua: &Lua, ctx: &world::WorldRef, workspace: &str, character: Option<&str>,
    poll: bool, listeners: &BTreeSet<&str>) -> Vec<Arc<str>> {
    let eligible = |id: &Arc<str>, receipt: &MoverReceipt| {
        mover_receipt(&ctx.borrow(), id)==Some(*receipt)
            && local_physics::in_world_root_except(&ctx.borrow(), id, workspace, character)
            && local_physics::read_bool(ctx, id, "Anchored") != Some(true)
    };
    if poll {
        let Some(movers) = lua.app_data_ref::<OwnedMovers>()
            .filter(|m| m.world == ctx.borrow().uid) else { return Vec::new() };
        let region = listener_region(ctx,listeners,movers.ids.len());
        let w = ctx.borrow();
        let bounds = region.map(|(low,high)| (geometry::RayCache::navigation_rows(&w),low,high));
        return movers.ids.iter().filter(|(id, receipt)| {
            bounds.as_ref().is_none_or(|(rows,low,high)| rows.may_touch_bounds(id,*low,*high))
                && eligible(id,receipt) && can_touch(ctx,id)
        }).map(|(id,_)|id.clone()).collect();
    }
    let Some(mut movers) = lua.remove_app_data::<OwnedMovers>()
        .filter(|m|m.world == ctx.borrow().uid) else { return Vec::new() };
    // Pose-only edits do not change ancestry or anchoring. Revalidate
    // on topology changes, new movers, or an incomplete change journal.
    let w = ctx.borrow();
    let header = w.nodes.header_epoch();
    let reusable = movers.validated.as_ref().is_some_and(|(epoch,cursor,owner,root)| {
        if *epoch != header || owner.as_deref() != character || root != workspace { return false; }
        let mut changed = false;
        w.nodes.general_changes_since(*cursor,|id| changed |= movers.ids.contains_key(id)) && !changed
    });
    if !reusable {
        let old_len = movers.ids.len();
        movers.ids.retain(|id,receipt| eligible(id,receipt));
        if old_len != movers.ids.len() { movers.changed(); }
        movers.validated = Some((header,w.nodes.sync_cursor(),character.map(str::to_owned),workspace.to_owned()));
    } else if let Some(state) = &mut movers.validated {
        state.1 = w.nodes.sync_cursor();
    }
    movers.next_cleanup = movers.ids.len().saturating_mul(2).max(256);
    // CanTouch may be disabled temporarily without ending ownership.
    let region = listener_region(ctx,listeners,movers.ids.len());
    let bounds = region.map(|(low,high)| (geometry::RayCache::navigation_rows(&w),low,high));
    let live = movers.ids.keys().filter(|id|
        bounds.as_ref().is_none_or(|(rows,low,high)| rows.may_touch_bounds(id,*low,*high))
            && can_touch(ctx,id)).cloned().collect();
    if !movers.ids.is_empty() { lua.set_app_data(movers); }
    live
}

/// Run once a frame after local physics.
pub(super) fn step(lua: &Lua, ctx: &world::WorldRef) -> mlua::Result<()> {
    if world::uses_actor_namespace(ctx) {
        return Ok(());
    }
    let world_key = ctx.borrow().uid;
    let ActiveContacts { pairs: mut previous, mut departed, character, limbs, .. } = lua
        .remove_app_data::<ActiveContacts>()
        .filter(|active| active.world == world_key)
        .unwrap_or_default();
    // No new or ending contacts can be delivered without observers or
    // prior pairs. Resolving the character walks its hierarchy and reads
    // physics state, so do that work only when a contact could matter.
    let observed = signals::observed_ids(lua, ctx, &["Touched", "TouchEnded"]);
    if observed.is_empty() && previous.is_empty() {
        return Ok(());
    }
    let listeners = observed.values().flatten().map(String::as_str).collect();
    let mut current = ActiveContacts { world: world_key, ..Default::default() };
    // Even when the last tracked mover was retired by a received batch,
    // diff its old pairs against the empty sample. Respawn filtering below
    // still discards previous character limbs without sending departures.
    sample_into(lua, ctx, &listeners, Contacts::Events(&mut current));
    // Respawn retires the old character silently, even when unrelated
    // movers keep the sampler alive. Their own history must survive.
    if character != current.character && !limbs.is_empty() {
        let keep = |(a,b): &(Arc<str>, Arc<str>)| !limbs.contains(a) && !limbs.contains(b);
        previous.retain(keep);
        departed.retain(keep);
    }
    let began: Vec<_> = current.pairs.difference(&previous).cloned().collect();
    let mut ended: Vec<_> = previous.difference(&current.pairs).cloned().collect();
    // Filtering takes effect before motion. Classify against this frame's
    // matrix before any callback can change membership again.
    if !began.is_empty() && !ended.is_empty() {
        let workspace = ctx.borrow().services.get("Workspace").cloned();
        if let Some(groups) = workspace.and_then(|id| touch_groups(ctx, &id)) {
            ended.retain(|(a,b)| {
                if !groups.excludes(a,b) { return true; }
                departed.push((a.clone(), b.clone()));
                false
            });
        }
    }
    lua.set_app_data(current);
    for (listener, part) in departed {
        fire_pair(lua, ctx, &listener, &part, "TouchEnded")?;
    }
    for (listener, part) in began {
        fire_pair(lua, ctx, &listener, &part, "Touched")?;
    }
    for (listener, part) in ended {
        fire_pair(lua, ctx, &listener, &part, "TouchEnded")?;
    }
    Ok(())
}

// A single-endpoint query needs only the other IDs, not a second copy
// of every pair or a slot in the frame-to-frame event history.
enum Contacts<'a> {
    Events(&'a mut ActiveContacts),
    Poll(&'a str, &'a mut Vec<String>),
    Count(Option<&'a ContactPairs>, &'a mut i64),
}

impl Contacts<'_> {
    fn record(&mut self, ctx: &world::WorldRef, a: &str, b: &Arc<str>, limb_a: bool, limb_b: bool) {
        match self {
            Self::Count(solver, count) => {
                if let Some(pairs)=solver {
                    let Some(other)=ctx.borrow().nodes.shared_id(a) else {return};
                    let key=if a<b.as_ref() {(other,b.clone())} else {(b.clone(),other)};
                    if pairs.contains(&key) {return;}
                }
                **count+=1;
            }
            Self::Events(active) => {
                let Some(other) = ctx.borrow().nodes.shared_id(a) else { return };
                if limb_a { active.limbs.insert(other.clone()); }
                if limb_b { active.limbs.insert(b.clone()); }
                active.pairs.insert(if a < b.as_ref() { (other,b.clone()) } else { (b.clone(),other) });
            }
            Self::Poll(id,ids) => {
                if a == *id { ids.push(b.to_string()); }
                else if b.as_ref() == *id { ids.push(a.to_owned()); }
            }
        }
    }
}

#[cfg(test)]
fn sample(lua: &Lua, ctx: &world::WorldRef, listeners: &BTreeSet<&str>)
    -> Option<ContactPairs> {
    let mut active = ActiveContacts::default();
    sample_into(lua,ctx,listeners,Contacts::Events(&mut active))?;
    Some(active.pairs)
}

fn touch_groups(ctx: &world::WorldRef, workspace: &str) -> Option<geometry::PhysicsGroups> {
    if local_physics::read_bool(ctx, workspace, "TouchesUseCollisionGroups") == Some(true) {
        geometry::PhysicsGroups::read(ctx, workspace)
    } else { None }
}

fn sample_into(lua: &Lua, ctx: &world::WorldRef, listeners: &BTreeSet<&str>,
    mut current: Contacts<'_>) -> Option<()> {
    let count_all = matches!(current,Contacts::Count(..));
    let poll = count_all || matches!(current,Contacts::Poll(..));
    let character = local_physics::live_driven_character(lua, ctx);
    let has_movers = lua.app_data_ref::<OwnedMovers>()
        .is_some_and(|movers| movers.world == ctx.borrow().uid && !movers.ids.is_empty());
    if character.is_none() && !has_movers {
        // No character (or local physics owns it): contacts end silently, as on a respawn.
        return None;
    }
    let workspace = ctx.borrow().services.get("Workspace").cloned()?;
    let mut parts: Vec<(Arc<str>, Box3, Option<ContactShape>)> = character
        .as_deref()
        .map(|character| world::descendants(ctx, character))
        .unwrap_or_default()
        .into_iter()
        .filter(|id| can_touch(ctx, id) && in_workspace(ctx, id, &workspace))
        .filter_map(|id| Box3::of(ctx, &id).map(|shape| (id.into(), shape, None)))
        .collect();
    let character_count = parts.len();
    for id in owned_movers(lua, ctx, &workspace, character.as_deref(), poll, listeners) {
        if let Some(shape) = Box3::of(ctx, &id) {
            parts.push((id, shape, None));
        }
    }
    if !parts.is_empty() {
        let mut min = [f64::INFINITY; 3];
        let mut max = [f64::NEG_INFINITY; 3];
        for (_, shape, _) in &parts {
            for i in 0..3 {
                min[i] = min[i].min(shape.center[i] - shape.extents[i]);
                max[i] = max[i].max(shape.center[i] + shape.extents[i]);
            }
        }
        // A listener on a limb or owned mover needs passive scenery too.
        // Scan the shared broad phase once for the listening bodies only;
        // CanQuery and CanCollide are independent of touch eligibility.
        let mut watched = Vec::new();
        for (index,(id, shape, _)) in parts.iter().enumerate() {
            if count_all || listeners.contains(id.as_ref()) { watched.push((index,*shape)); }
        }
        let region = (!watched.is_empty()).then(|| {
            let low = std::array::from_fn(|i| watched.iter().map(|(_,s)| s.center[i]-s.extents[i])
                .fold(f64::INFINITY, f64::min) - CONTACT_MARGIN);
            let high = std::array::from_fn(|i| watched.iter().map(|(_,s)| s.center[i]+s.extents[i])
                .fold(f64::NEG_INFINITY, f64::max) + CONTACT_MARGIN);
            (low, high)
        });
        // Release the world and ray cache before evaluating detailed
        // contacts. Resume at the next row, not the next matching ID.
        let mut batch = std::collections::VecDeque::new();
        let mut cursor = Some(0);
        let nearby = std::iter::from_fn(|| loop {
            if let Some(id) = batch.pop_front() { return Some((std::borrow::Cow::Owned(id),true)); }
            let (low,high) = region?;
            let start = cursor.take()?;
            let w = ctx.borrow();
            let (rows, windowed) = geometry::RayCache::spatial_rows(&w,low,high);
            for (index,id) in rows.spatial_from(windowed,start,low,high) {
                if listeners.contains(id) || !can_touch(ctx,id) && w.nodes.class_name(id) != Some("Terrain") {
                    continue;
                }
                batch.push_back(id.to_owned());
                if batch.len() == 128 {
                    cursor = Some(index+1);
                    break;
                }
            }
        });
        let mut groups = None;
        let mut excluded = |a: &str, b: &str| {
            groups.get_or_insert_with(|| touch_groups(ctx, &workspace))
                .as_ref().is_some_and(|g| g.excludes(a,b))
        };
        // A rigid assembly cannot touch itself, even through intermediate
        // parts without CanTouch. Only label components for overlapping pairs.
        let graph = std::cell::OnceCell::new();
        let mut labels = joint_graph::FastMap::default();
        let mut covered = Default::default();
        let mut others = Vec::new();
        let mut joined = |a: &str, b: &str| {
            let Some(graph) = graph.get_or_init(||
                joint_graph::Graph::build(ctx, joint_graph::Scope::Rigid).ok()
            ) else { return false };
            let Some((key,_)) = graph.incident.get_key_value(a) else { return false };
            if !graph.incident.contains_key(b) { return false; }
            if !labels.contains_key(a) {
                if graph.connected_into(key, &mut covered, &mut others).is_err() { return false; }
                let label = labels.len();
                labels.insert(key.as_str(), label);
                labels.extend(others.iter().map(|&part| (part,label)));
            }
            labels.get(a) == labels.get(b)
        };
        // A fixed prefix of sorted IDs would starve later listeners on
        // every frame. Drop the cache borrow before loading mesh data.
        let candidates = (listeners.len() > MAX_LISTENERS).then(|| {
            let w = ctx.borrow();
            let rows = geometry::RayCache::navigation_rows(&w);
            let low = min.map(|v| v - CONTACT_MARGIN);
            let high = max.map(|v| v + CONTACT_MARGIN);
            listeners.iter().copied().filter(|id| rows.may_touch_bounds(id,low,high))
                .collect::<Vec<_>>()
        });
        let direct = listeners.iter().copied().take_while(|_| candidates.is_none())
            .chain(candidates.iter().flatten().copied()).map(|id| (std::borrow::Cow::Borrowed(id),false));
        // Sort a compact index, not the parts: the character prefix and
        // watched indices must remain stable. Expand by the largest mover
        // radius on this axis so wide or rotated bodies cannot be skipped.
        let spatial = (parts.len() >= 64 && (count_all || listeners.len() >= 16)).then(|| {
            let axis = (0..3).max_by(|&a,&b| (max[a]-min[a]).total_cmp(&(max[b]-min[b]))).unwrap();
            let mut radius = 0.0_f64;
            let mut rows: Vec<_> = parts.iter().enumerate().map(|(index,(id,b,_))| {
                radius = radius.max(b.extents[axis]);
                (b.center[axis],index,count_all || listeners.contains(id.as_ref()))
            }).collect();
            rows.sort_unstable_by(|a,b| a.0.total_cmp(&b.0));
            (axis,radius+CONTACT_MARGIN,rows)
        });
        // Watched bodies have already passed the live, workspace and
        // touch checks. Reuse their poses when they are direct listeners.
        let known = (watched.len() >= 16).then(|| watched.iter()
            .map(|&(i,_)| (parts[i].0.clone(),i))
            .collect::<joint_graph::FastMap<_,_>>());
        for (candidate, passive) in direct.chain(nearby) {
            let listener = candidate.as_ref();
            if ctx.borrow().nodes.class_name(listener) == Some("Terrain") {
                if !in_workspace(ctx,listener,&workspace)
                    || local_physics::read_bool(ctx,listener,"CanTouch") == Some(false) { continue; }
                let mesh = terrain_surface(lua,ctx,listener);
                for (index, (id, bounds, cached)) in parts.iter_mut().enumerate() {
                    if passive && !count_all && !listeners.contains(id.as_ref()) { continue; }
                    if !excluded(id,listener) && on_terrain(ctx,listener,id,bounds,cached,mesh.as_deref()) {
                        current.record(ctx,listener,id,false,index < character_count);
                    }
                }
                continue;
            }
            let own_index = known.as_ref().and_then(|m| m.get(listener).copied())
                .or_else(|| if count_all && known.is_none() {
                    parts.iter().position(|(id,_,_)| id.as_ref()==listener)
                } else {None});
            let (shape,own_limb) = if let Some(i) = own_index {
                (parts[i].1,i < character_count)
            } else {
                if !ctx.borrow().nodes.is_live(listener)
                    || (!passive && !can_touch(ctx, listener))
                    || !in_workspace(ctx, listener, &workspace)
                {
                    continue;
                }
                let Some(shape) = Box3::of(ctx, listener) else { continue };
                (shape,parts[..character_count].iter().any(|(id,_,_)| id.as_ref() == listener))
            };
            if !shape.bounds_overlap(min, max) {
                continue;
            }
            let mut detail = None;
            let range = spatial.as_ref().filter(|_| !passive || watched.len() >= 16)
                .map(|(axis,radius,rows)| {
                    let center = shape.center[*axis];
                    let reach = shape.extents[*axis] + radius;
                    let first = rows.partition_point(|r| r.0 < center-reach);
                    let last = rows.partition_point(|r| r.0 <= center+reach);
                    &rows[first..last]
                });
            let count = range.map_or(if passive { watched.len() } else { parts.len() }, |rows| rows.len());
            for i in 0..count {
                let index = if let Some(rows) = range {
                    let (_,index,listening) = rows[i];
                    if passive && !listening { continue; }
                    index
                } else if passive { watched[i].0 } else { i };
                // Both live endpoints appear as spatial candidates. Only
                // visit one direction when counting without a pair set.
                if count_all && own_index.is_some_and(|i| index <= i) {continue;}
                let (id, part_shape, cached) = &mut parts[index];
                let part = &*id;
                if part.as_ref() == listener || (own_limb && index < character_count) {
                    continue;
                }
                if shape.overlaps(part_shape) {
                    if excluded(listener, part) || joined(part, listener) { continue; }
                    let source = cached.get_or_insert_with(|| ContactShape::load(ctx, part));
                    let target = detail.get_or_insert_with(|| ContactShape::load(ctx, listener));
                    if !target.touches(&shape, source, part_shape) { continue; }
                    // Either order names the same contact (two listening
                    // movers find it twice); fire_pair fires both sides.
                    current.record(ctx,listener,part,own_limb,index < character_count);
                }
            }
        }
    }
    if let Contacts::Events(active) = current { active.character = character; }
    Some(())
}

/// Each part's signal gets the other part, as a physical contact gives them.
fn fire_pair(lua: &Lua, ctx: &world::WorldRef, a: &str, b: &str, name: &str) -> mlua::Result<()> {
    for (target, other) in [(a, b), (b, a)] {
        let live = {
            let world = ctx.borrow();
            world.nodes.is_live(target) && world.nodes.is_live(other)
        };
        if live && signals::has_receivers(lua, ctx, target, name)? {
            let other = world::instance(lua, ctx, other)?;
            signals::fire(lua, ctx, target, name, MultiValue::from_vec(vec![other]))?;
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "character_touch_tests.rs"]
mod tests;
