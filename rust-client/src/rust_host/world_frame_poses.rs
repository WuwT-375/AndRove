//! Numeric journal for animation generated during internal root frames.
//! External requests and actors always use the ordinary pose transaction.
//! Keep one slot per field so movement cursors and row budgets are unchanged.
use super::*;
use crate::rust_host::{cframe::CFrameValue, movement};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum PoseTarget {
    Part,
    Transform,
}

pub(crate) struct FramePose {
    pub id: String,
    pub position: [f64; 3],
    pub rotation: [f64; 9],
}

struct Saved {
    start: usize,
    target: PoseTarget,
    position: [f64; 3],
    rotation: [f64; 9],
}

#[derive(Default)]
pub(super) struct Journal(Vec<Saved>);

impl World {
    pub(crate) fn numeric_poses(&self) -> bool {
        self.frame_poses.is_some()
    }

    /// Visit ordinary mutation IDs and just the part IDs of compact poses.
    /// A compact Transform only changes a joint or bone; any resulting part
    /// motion has its own entry. Script writes may occur between batches.
    pub(crate) fn visit_physics_mutations<'a>(&self, rows: &'a [Json], mut visit: impl FnMut(&'a str)) {
        let mut next = 0;
        if let Some(Journal(saved)) = &self.frame_poses {
            for pose in saved {
                for row in &rows[next..pose.start] {
                    if let Some(id) = row.get("id").and_then(Json::as_str) {
                        visit(id);
                    }
                }
                if pose.target == PoseTarget::Part {
                    visit(rows[pose.start].as_str().unwrap());
                }
                next = pose.start + pose.target.keys().len();
            }
        }
        for row in &rows[next..] {
            if let Some(id) = row.get("id").and_then(Json::as_str) {
                visit(id);
            }
        }
    }

    /// The private journal stores offsets into exactly one effects table.
    /// Discard it together with that table, never against a later one.
    pub(crate) fn take_frame_effects(&mut self, export_mutations: bool) -> JsonMap<String, Json> {
        debug_assert!(!export_mutations || !self.numeric_poses());
        self.frame_poses = None;
        self.take_all_effects()
    }

    pub(crate) fn take_all_effects(&mut self) -> JsonMap<String, Json> {
        self.remote_bytes = Default::default();
        std::mem::take(&mut self.effects)
    }
}

/// On an error the pump can leave an unconsumed journal. Expand that too:
/// the next request might return an externally visible reply.
pub(crate) fn internal_frame<T>(ctx: &WorldRef, pump: impl FnOnce() -> T) -> T {
    struct Finish<'a>(&'a WorldRef);
    impl Drop for Finish<'_> {
        fn drop(&mut self) {
            expand_frame_poses(self.0);
        }
    }
    {
        let mut w = ctx.borrow_mut();
        if w.numeric_poses() || w.local_namespace.starts_with("local:actor:") {
            drop(w);
            return pump();
        }
        w.frame_poses = Some(Journal::default());
    }
    let _finish = Finish(ctx);
    pump()
}

impl PoseTarget {
    fn keys(self) -> &'static [&'static str] {
        match self {
            Self::Transform => &["Transform"],
            Self::Part => &["CFrame", "Orientation", "Position", "Rotation"],
        }
    }

    fn fields(self, p: [f64; 3], r: [f64; 9]) -> JsonMap<String, Json> {
        let cf = CFrameValue::new(p, r);
        let mut fields = JsonMap::with_capacity(self.keys().len());
        match self {
            Self::Transform => {
                fields.insert("Transform".into(), movement::encode_frame(&cf));
            }
            Self::Part => {
                for (key, value) in movement::part_fields(&cf) {
                    fields.insert(key.into(), value);
                }
            }
        }
        fields
    }
}

pub(crate) fn expand_frame_poses(ctx: &WorldRef) {
    if !ctx.borrow().numeric_poses() {
        return;
    }
    let mut w = ctx.borrow_mut();
    let Some(Journal(saved)) = w.frame_poses.take() else {
        return;
    };
    let Some(Json::Array(rows)) = w.effects.get_mut("mutations") else {
        return;
    };
    for saved in saved {
        let fields = saved.target.fields(saved.position, saved.rotation);
        let id = rows[saved.start].take();
        debug_assert!(id.is_string());
        for (row, (key, value)) in rows[saved.start..].iter_mut().zip(fields) {
            let mut set = JsonMap::with_capacity(4);
            set.insert("id".into(), id.clone());
            set.insert("kind".into(), "set".into());
            set.insert("property".into(), Json::String(key));
            set.insert("value".into(), value);
            *row = Json::Object(set);
        }
    }
}

fn fallback(
    ctx: &WorldRef,
    target: PoseTarget,
    poses: Vec<FramePose>,
) -> mlua::Result<Vec<(String, String)>> {
    let writes = poses
        .into_iter()
        .map(|p| PoseWrite {
            id: p.id,
            fields: target.fields(p.position, p.rotation),
        })
        .collect::<Vec<_>>();
    apply_pose_batch(ctx, writes, false)
}

fn alias_values(p: &FramePose) -> [[f64; 3]; 3] {
    [
        movement::part_euler_angles(p.rotation, true),
        p.position,
        movement::part_euler_angles(p.rotation, false),
    ]
}

/// Only whole generated part frames and joint Transform writes can take
/// this path. Keep the general transaction as the authority for malformed
/// targets, unusual journal states and the byte/row limit slow paths.
#[cfg(test)]
fn apply_frame_poses(
    ctx: &WorldRef,
    target: PoseTarget,
    poses: Vec<FramePose>,
) -> mlua::Result<Vec<(String, String)>> {
    commit(ctx, target, poses, true, |_, _| {})
}

/// BasePart aliases only fire Changed and their property signal. No Lua
/// executes before pose_events, except that live collections can install a
/// listener in refresh. Keep those batches and any observed batch intact.
/// Derived signals (e.g. attachment WorldPosition) still refresh normally.
pub(crate) fn apply_simulated_parts(
    lua: &Lua,
    ctx: &WorldRef,
    poses: Vec<FramePose>,
) -> mlua::Result<Vec<(String, String)>> {
    let notify = live_collections::has_active(lua, ctx)
        || !crate::rust_host::signals::none_keyed(lua, ctx, poses.iter().map(|p| p.id.as_str()));
    commit(ctx, PoseTarget::Part, poses, notify, |_, _| {})
}

/// Playback marks every written motor pending before dispatching changes.
/// That already performs the Transform signal's internal bookkeeping. Bone
/// writes also invalidate sockets, so keep those on the full path.
pub(crate) fn apply_animated_transforms(
    lua: &Lua,
    ctx: &WorldRef,
    poses: Vec<FramePose>,
    all_motors: bool,
    mark: impl FnMut(&str, &mut NodeData),
) -> mlua::Result<Vec<(String, String)>> {
    let notify = !all_motors
        || live_collections::has_active(lua, ctx)
        || !crate::rust_host::signals::none_keyed(lua, ctx, poses.iter().map(|p| p.id.as_str()));
    commit(ctx, PoseTarget::Transform, poses, notify, mark)
}

fn commit(
    ctx: &WorldRef,
    target: PoseTarget,
    poses: Vec<FramePose>,
    notify: bool,
    mut mark: impl FnMut(&str, &mut NodeData),
) -> mlua::Result<Vec<(String, String)>> {
    let mut w = ctx.borrow_mut();
    let count = poses.len().saturating_mul(target.keys().len());
    let prior = match w.effects.get("mutations") {
        None => 0,
        Some(Json::Array(rows)) => rows.len(),
        _ => usize::MAX,
    };
    if !w.numeric_poses() || prior.saturating_add(count) > 16_384 {
        drop(w);
        return fallback(ctx, target, poses);
    }
    let mut changed = Vec::with_capacity(if notify { poses.len() } else { 0 });
    let ordered = poses.windows(2).all(|pair| pair[0].id < pair[1].id);
    let mut seen = std::collections::HashSet::<&str, foldhash::fast::RandomState>::default();
    if !ordered {
        seen.reserve(poses.len());
    }
    let mut aliases = Vec::new();
    if notify && target == PoseTarget::Part {
        aliases.reserve(poses.len());
    }
    let keys = target.keys();
    let mut bytes = 2usize;
    for p in &poses {
        bytes = bytes.saturating_add((p.id.len() + 1040).saturating_mul(keys.len()));
        let entry = w.nodes.entry(&p.id);
        if bytes > 8 * 1024 * 1024
            || (!ordered && !seen.insert(&p.id))
            || !p
                .position
                .iter()
                .chain(&p.rotation)
                .all(|n| n.is_finite() && n.abs() <= f32::MAX as f64)
            || !entry.is_some_and(|e| {
                !e.destroyed()
                    && match target {
                        PoseTarget::Part => class_is_a(e.class_name(), "BasePart"),
                        PoseTarget::Transform => {
                            matches!(e.class_name(), "Motor6D" | "AnimationConstraint" | "Bone")
                        }
                    }
            })
        {
            drop(w);
            return fallback(ctx, target, poses);
        }
        if !notify {
            continue;
        }
        if target == PoseTarget::Part {
            aliases.push(alias_values(p));
        }
        let entry = entry.unwrap();
        let fields = entry
            .full_node()
            .and_then(|n| n.data.as_deref())
            .or_else(|| entry.overlay_data())
            .map(|d| &d.local_overrides);
        let mut encoded = None;
        for (i, &key) in keys.iter().enumerate() {
            let equal = fields
                .and_then(|f| {
                    if i == 0 {
                        f.packed_matrix(key).map(|(pos, rot)| {
                            pos.map(|x| x as f32) == p.position.map(|x| x as f32)
                                && rot.map(|x| x as f32) == p.rotation.map(|x| x as f32)
                        })
                    } else {
                        f.packed_vector(key)
                            .map(|v| v.map(|x| x as f32) == aliases.last().unwrap()[i - 1].map(|x| x as f32))
                    }
                })
                .unwrap_or_else(|| {
                    let encoded =
                        encoded.get_or_insert_with(|| target.fields(p.position, p.rotation));
                    entry.with_node(|node| world_pose_batch::pose_matches(node, key, &encoded[key]))
                });
            if !equal {
                changed.push((p.id.clone(), key.to_owned()));
            }
        }
    }
    // All reads and validation are complete. Order is identical to the
    // sorted property map, including one revision per alias.
    let World {
        effects,
        frame_poses,
        nodes,
        local_revision,
        ..
    } = &mut *w;
    let journal = &mut frame_poses.as_mut().unwrap().0;
    let rows = effects
        .entry("mutations")
        .or_insert_with(|| Json::Array(Vec::new()))
        .as_array_mut()
        .unwrap();
    rows.reserve(count);
    journal.reserve(poses.len());
    for (n, p) in poses.into_iter().enumerate() {
        let data = match target {
            PoseTarget::Transform => nodes.animation_data_mut(&p.id),
            PoseTarget::Part => nodes.pose_data_mut(&p.id),
        }.unwrap();
        if target == PoseTarget::Part {
            // Only observers need alias values during validation. Without
            // them, compute directly into the destination without a scratch
            // array of three full vectors for every part.
            let [orientation, _, rotation] = if notify { aliases[n] } else { alias_values(&p) };
            data.local_overrides.write_part_pose((p.position, p.rotation), orientation, rotation);
        } else {
            data.local_overrides.write_matrix(keys[0], p.position, p.rotation);
        }
        for _ in keys {
            *local_revision = local_revision.wrapping_add(1).max(1);
        }
        data.local_revision = *local_revision;
        mark(&p.id, data);
        journal.push(Saved {
            start: rows.len(),
            target,
            position: p.position,
            rotation: p.rotation,
        });
        // Only the root physics scan consumes these directly: one ID for
        // the run, then empty slots for its non-velocity aliases.
        rows.push(Json::String(p.id));
        rows.resize(rows.len() + keys.len() - 1, Json::Null);
    }
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn setup() -> WorldRef {
        let w = World::from_snapshot(
            &json!({"version":1,"sequence":1,"nodes":[
                {"id":"part","class_name":"Part","name":"Part","parent":null,"properties":{}},
                {"id":"motor","class_name":"Motor6D","name":"Motor","parent":"part","properties":{}}
            ]}),
            None,
        )
        .unwrap();
        Rc::new(RefCell::new(w))
    }

    fn pose(id: &str, x: f64) -> FramePose {
        FramePose {
            id: id.to_owned(),
            position: [x, 0.125, -0.],
            rotation: [0., -1., 0., 1., 0., 0., 0., 0., 1.],
        }
    }

    #[test]
    fn physics_visits_script_rows_and_part_ids_between_compact_batches() {
        let ctx = setup();
        let script_write = |id: &str| {
            ctx.borrow_mut().effects.entry("mutations").or_insert_with(|| json!([]))
                .as_array_mut().unwrap().push(json!({"kind":"set","id":id,"property":"Velocity"}));
        };
        let visited = || {
            let w = ctx.borrow();
            let mut ids = Vec::new();
            let rows = w.effects["mutations"].as_array().unwrap();
            w.visit_physics_mutations(rows, |id| ids.push(id.to_owned()));
            ids
        };
        script_write("before");
        internal_frame(&ctx, || {
            apply_frame_poses(&ctx, PoseTarget::Transform, vec![pose("motor", 1.)]).unwrap();
            script_write("middle");
            apply_frame_poses(&ctx, PoseTarget::Part, vec![pose("part", 2.)]).unwrap();
            script_write("after");
            assert_eq!(visited(), ["before", "middle", "part", "after"]);
        });
        assert_eq!(visited(), ["before", "motor", "middle", "part", "part", "part", "part", "after"]);
    }

    #[test]
    fn deferred_batches_restore_exact_order_values_revisions_and_changes() {
        let regular = setup();
        let compact = setup();
        for ctx in [&regular, &compact] {
            ctx.borrow_mut().local_revision = u64::MAX - 3;
            ctx.borrow_mut()
                .effects
                .insert("mutations".into(), json!([{"kind":"duplicate-check"}]));
        }
        internal_frame(&compact, || {
            for x in [1., 1., 1.00000001, 1.00000012, 2., 0.125] {
                for (id, kind) in [("part", PoseTarget::Part), ("motor", PoseTarget::Transform)] {
                    let expected = fallback(&regular, kind, vec![pose(id, x)]).unwrap();
                    let actual = apply_frame_poses(&compact, kind, vec![pose(id, x)]).unwrap();
                    assert_eq!(actual, expected);
                    if x == 1.00000001 {
                        assert!(actual.is_empty());
                    } else if x == 1.00000012 {
                        assert!(!actual.is_empty());
                    }
                    assert_eq!(
                        compact.borrow().local_revision,
                        regular.borrow().local_revision
                    );
                    assert_eq!(
                        compact.borrow().nodes.local_revision(id),
                        regular.borrow().nodes.local_revision(id)
                    );
                    for key in kind.keys() {
                        assert_eq!(
                            get_property(&regular, id, key).unwrap(),
                            get_property(&compact, id, key).unwrap()
                        );
                    }
                }
            }
            assert_eq!(compact.borrow().effects["mutations"][1], "part");
            assert_eq!(compact.borrow().effects["mutations"][5], "motor");
            expand_frame_poses(&compact);
            assert!(!compact.borrow().numeric_poses());
            assert_eq!(regular.borrow().effects, compact.borrow().effects);
        });
    }

    #[test]
    fn invalid_or_duplicate_target_cannot_commit_a_partial_batch() {
        let w = setup();
        internal_frame(&w, || {
            for invalid in ["part", "motor", "missing"] {
                assert!(apply_frame_poses(
                    &w,
                    PoseTarget::Part,
                    vec![pose("part", 10.), pose(invalid, 9.)]
                )
                .is_err());
                assert!(w.borrow().effects.get("mutations").is_none());
                assert_eq!(w.borrow().local_revision, 0);
            }
        });
    }

    #[test]
    fn unfinished_frames_expand_and_consumed_frames_drop_their_journal() {
        let w = setup();
        let result: Result<(), &str> = internal_frame(&w, || {
            apply_frame_poses(&w, PoseTarget::Part, vec![pose("part", 5.)]).unwrap();
            Err("unfinished")
        });
        assert!(result.is_err());
        assert!(!w.borrow().numeric_poses());
        assert_eq!(
            w.borrow().effects["mutations"][0]["value"]["$cframe"]["position"][0],
            5.
        );
        internal_frame(&w, || {
            apply_frame_poses(&w, PoseTarget::Part, vec![pose("part", 6.)]).unwrap();
            let taken = w.borrow_mut().take_frame_effects(false);
            assert_eq!(taken["mutations"].as_array().unwrap().len(), 8);
            assert!(!w.borrow().numeric_poses());
            w.borrow_mut()
                .effects
                .insert("mutations".into(), json!([{"kind":"next"}]));
        });
        assert!(!w.borrow().numeric_poses());
        assert_eq!(w.borrow().effects["mutations"], json!([{"kind":"next"}]));
        assert_eq!(
            get_property(&w, "part", "Position").unwrap()["$vector3"][0],
            6.
        );
    }
}
