//! Local animation targets. A clip can be shared by many animators: only the
//! individual track owns overrides, and only the current rig can resolve them.
use super::*;

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Joint,
    Face,
}

// Reuse the rig cache's header and endpoint invalidation. Ordinary tracks
// don't build an inverse index or do a second lookup on each channel.
pub(super) struct Index(HashMap<Rc<str>, Kind>);

fn resolve<'a>(ctx: &WorldRef, rig: &'a Rig, id: &str, kind: Kind) -> Option<&'a Rc<str>> {
    let index = rig.explicit_targets.get_or_init(|| {
        let joints = rig
            .bindings
            .values()
            .flat_map(|m| m.values())
            .flatten()
            .map(|id| (id.clone(), Kind::Joint));
        let faces = rig
            .face_controls
            .values()
            .flatten()
            .map(|id| (id.clone(), Kind::Face));
        Box::new(Index(joints.chain(faces).collect()))
    });
    if let Some((target, actual)) = index.0.get_key_value(id) {
        return (*actual == kind).then_some(target);
    }
    if kind == Kind::Joint && world::is_a(ctx, id, "BasePart") {
        return ik::incoming(ctx, rig, id);
    }
    None
}

// Shared parent links avoid materializing exponentially many paths when
// several constraints can each be addressed by bone or by owning part.
type Parents = [Option<usize>; 2];

pub(super) struct Branches {
    roots: HashMap<Rc<str>, Parents>,
    nodes: Vec<(String, Parents)>,
}

impl Branches {
    pub(super) fn depth<S: AsRef<str>>(&self, id: &str, prefix: &[S]) -> Option<usize> {
        let mut current = *self.roots.get(id)?;
        let mut pending = Vec::<usize>::new();
        let mut next = Vec::new();
        let mut best = None;
        for (depth, requested) in prefix.iter().rev().enumerate() {
            let mut single = None;
            for index in current.into_iter().flatten().chain(pending.drain(..)) {
                let (name, parents) = &self.nodes[index];
                if name != requested.as_ref() { continue; }
                if parents == &[None, None] {
                    best = Some(depth+1);
                } else if single.is_none() {
                    single = Some(*parents);
                } else if Some(*parents) != single {
                    next.extend(parents.iter().flatten().copied());
                }
            }
            let Some(parents) = single else { return best };
            current = parents;
            if !next.is_empty() {
                // Only same-named alternatives need scratch storage. Merge
                // converging routes before following the next authored name.
                next.sort_unstable();
                next.dedup();
                next.retain(|i| !current.contains(&Some(*i)));
                std::mem::swap(&mut pending, &mut next);
            }
        }
        Some(prefix.len())
    }
}

pub(super) fn branches(
    ctx: &WorldRef,
    bindings: &HashMap<String, HashMap<String, Vec<Rc<str>>>>,
    faces: &HashMap<String, Vec<Rc<str>>>,
    endpoints: Vec<(Rc<str>, String, String)>,
    body_parents: &HashMap<String,String>,
) -> Option<Box<Branches>> {
    let repeated: HashSet<&str> = bindings.values().flat_map(|m| m.values())
        .filter(|ids| ids.len() > 1).flatten().map(|id| id.as_ref()).collect();
    if repeated.is_empty() && faces.values().all(|ids| ids.len() <= 1) { return None; }
    Some(Box::new(build_branches(ctx, &endpoints, body_parents, faces, |id| repeated.contains(id))))
}

pub(super) fn build_branches(
    ctx: &WorldRef,
    endpoints: &[(Rc<str>, String, String)],
    body_parents: &HashMap<String,String>,
    faces: &HashMap<String, Vec<Rc<str>>>,
    include: impl Fn(&str) -> bool,
) -> Branches {
    let w = ctx.borrow();
    let mut roots = HashMap::new();
    let mut nodes = Vec::new();
    let mut indices = HashMap::new();
    let mut intern = |part: &str| -> Option<usize> {
        if let Some(&index) = indices.get(part) { return Some(index); }
        let index = nodes.len();
        nodes.push((w.nodes.header_name(part)?.into_owned(), [None,None]));
        indices.insert(part.to_owned(),index);
        Some(index)
    };
    let mut incoming = HashMap::new();
    for (id,a,b) in endpoints {
        let parents = [intern(a), body_parents.get(id.as_ref()).and_then(|owner| intern(owner))];
        if include(id) { roots.insert(id.clone(),parents); }
        if let Some(child) = intern(b) {
            incoming.entry(child).and_modify(|prev: &mut Parents| {
                // Stop each route independently at ambiguous incoming links.
                for i in 0..2 {
                    if prev[i] != parents[i] { prev[i] = None; }
                }
            }).or_insert(parents);
        }
    }
    for id in faces.values().filter(|ids| ids.len()>1).flatten() {
        if let Some(parent) = w.nodes.get(id).and_then(|n| n.parent.as_deref()) {
            roots.insert(id.clone(),[intern(parent),None]);
        }
    }
    for (child, parents) in incoming { nodes[child].1 = parents; }
    Branches { roots, nodes }
}

pub(super) fn joints<'a>(
    ctx: &WorldRef,
    rig: &'a Rig,
    t: Option<&TrackState>,
    path: &'a [String],
) -> Option<impl Iterator<Item=&'a Rc<str>>> {
    let [.., parent, name] = path else {
        return None;
    };
    let candidates = if let Some(id) = t.and_then(|t| t.targets.as_ref()).and_then(|m| m.get(name)) {
        std::slice::from_ref(resolve(ctx, rig, id, Kind::Joint)?)
    } else {
        rig.bindings.get(parent)?.get(name)?.as_slice()
    };
    Some(matching(rig, candidates, &path[..path.len()-1]))
}

pub(super) fn matching<'a, S: AsRef<str>>(
    rig: &'a Rig, candidates: &'a [Rc<str>], prefix: &'a [S],
) -> impl Iterator<Item=&'a Rc<str>> {
    let score = move |id: &Rc<str>| {
        rig.branches.as_ref()?.depth(id, prefix)
    };
    // Explicit overrides are already resolved to a single target.
    let disambiguate = candidates.len() > 1 && prefix.len() > 1;
    let best = disambiguate.then(|| candidates.iter().filter_map(score).max()).flatten();
    candidates.iter().filter(move |id| !disambiguate || best.is_some() && score(id) == best)
}

pub(super) fn faces<'a>(
    ctx: &WorldRef,
    rig: &'a Rig,
    t: Option<&TrackState>,
    path: &[Rc<str>],
) -> Option<&'a [Rc<str>]> {
    let [.., parent, name, _] = path else {
        return None;
    };
    if let Some(id) = t.and_then(|t| t.targets.as_ref()).and_then(|m| m.get(name.as_ref())) {
        return resolve(ctx, rig, id, Kind::Face).map(std::slice::from_ref);
    }
    Some(rig.face_controls.get(parent.as_ref())?.as_slice())
}

fn names(poses: &animation_clip::PoseData) -> impl Iterator<Item = (&str, Kind)> {
    poses
        .channels
        .iter()
        .filter_map(|c| match &*c.path {
            [.., _, name] => Some((name.as_str(), Kind::Joint)),
            _ => None,
        })
        .chain(poses.numbers.iter().filter_map(|c| match &*c.path {
            [.., _, name, _] => Some((name.as_ref(), Kind::Face)),
            _ => None,
        }))
}
fn target_kind(store: &Store, t: &TrackState, name: &str) -> mlua::Result<Option<Kind>> {
    let mut found = None;
    let mut loaded = false;
    for clip in t.clip_ids().filter_map(|id| store.animation_clips.get(id)) {
        loaded = true;
        let poses = clip.poses();
        for (key, kind) in names(&poses) {
            if key != name { continue; }
            if found.is_some_and(|previous| previous != kind) {
                return Err(err("Ambiguous animation target"));
            }
            found = Some(kind);
        }
    }
    if !loaded { return Err(err("Animation is not loaded")); }
    Ok(found)
}

fn track_rig(lua: &Lua, t: &TrackState) -> mlua::Result<Option<Rc<Rig>>> {
    let Some(store) = lua.app_data_ref::<Store>() else {
        return Ok(None);
    };
    let now = t.world.borrow().nodes.sync_cursor();
    let mut cache = store.animation_poses.rigs.borrow_mut();
    cached_rig(&t.world, &mut cache, &t.animator, false, now)
}

// A single Instance cannot describe two different bindings. The default
// player can still animate all matches; don't return an arbitrary one.
fn current(lua: &Lua, t: &TrackState, name: &str) -> mlua::Result<Option<Rc<str>>> {
    let Some(store) = lua.app_data_ref::<Store>() else { return Ok(None) };
    let Ok(Some(kind)) = target_kind(&store, t, name) else { return Ok(None) };
    let Some(rig) = track_rig(lua, t)? else {
        return Ok(None);
    };
    if let Some(id) = t.targets.as_ref().and_then(|m| m.get(name)) {
        return Ok(resolve(&t.world, &rig, id, kind).map(|_| id.clone()));
    }
    let mut result: Option<Rc<str>> = None;
    for clip in t.clip_ids().filter_map(|id| store.animation_clips.get(id)) {
        let poses = clip.poses();
        let matches = poses
            .channels
            .iter()
            .filter(|c| c.path.last().is_some_and(|n| n == name))
            .filter_map(|c| joints(&t.world, &rig, Some(t), &c.path)).flatten()
            .chain(
                poses
                    .numbers
                    .iter()
                    .filter(|c| matches!(&*c.path,[..,_,n,_] if n.as_ref()==name))
                    .flat_map(|c| {
                        let ids = faces(&t.world, &rig, Some(t), &c.path).unwrap_or_default();
                        matching(&rig, ids, &c.path[..c.path.len()-2])
                    }),
            );
        for id in matches {
            if result.as_ref().is_some_and(|first| first != id) { return Ok(None); }
            result.get_or_insert_with(|| id.clone());
        }
    }
    Ok(result)
}

pub(in crate::rust_host::playback) fn add_methods<M: UserDataMethods<TrackHandle>>(m: &mut M) {
    m.add_method("GetTargetNames", |lua, track, ()| {
        let t = track.state.borrow();
        let Some(store) = lua.app_data_ref::<Store>() else { return lua.create_table() };
        let mut unique = BTreeSet::new();
        for clip in t.clip_ids().filter_map(|id| store.animation_clips.get(id)) {
            let poses = clip.poses();
            for (name, _) in names(&poses) {
                if !unique.contains(name) { unique.insert(name.to_owned()); }
            }
        }
        lua.create_sequence_from(unique)
    });
    m.add_method("GetTargetInstance", |lua, track, name: String| {
        let t = track.state.borrow();
        let Some(id) = current(lua, &t, &name)? else {
            return Ok(Value::Nil);
        };
        let ctx = t.world.clone();
        drop(t);
        world::instance(lua, &ctx, &id)
    });
    m.add_method(
        "SetTargetInstance",
        |lua, track, (name, target): (String, Value)| {
            let mut t = track.state.borrow_mut();
            if target.is_nil() {
                if let Some(overrides) = t.targets.as_mut() {
                    Rc::make_mut(overrides).remove(&name);
                    if overrides.is_empty() {
                        t.targets = None
                    }
                }
                return Ok(());
            }
            let id = world::instance_id(&target)
                .filter(|_| world::instance_belongs_to(&target, &t.world))
                .ok_or_else(|| err("Expected an Instance in this world"))?;
            let store = lua.app_data_ref::<Store>().ok_or_else(|| err("Animation is not loaded"))?;
            let kind = target_kind(&store, &t, &name)?.ok_or_else(|| err("Unknown animation target"))?;
            drop(store);
            let rig = track_rig(lua, &t)?.ok_or_else(|| err("Animator has no active rig"))?;
            if resolve(&t.world, &rig, &id, kind).is_none() {
                return Err(err(
                    "Target is not a compatible joint or face in the Animator's rig",
                ));
            }
            Rc::make_mut(t.targets.get_or_insert_with(Default::default)).insert(name, id.into());
            Ok(())
        },
    );
}
