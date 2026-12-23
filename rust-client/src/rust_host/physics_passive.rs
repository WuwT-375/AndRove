//! Reuse runs of stationary touch candidates across steps. Members are
//! stored in scan order so the contact cap has the same tie breaking.
//! A callback can reenter StepPhysics between simulation and Touch dispatch:
//! snapshots pin the old bounds, not a RefCell borrow, across that gap.
use super::*;

const WIDTH: usize = 32;

#[derive(Default, Clone)]
pub(super) struct PassiveIndex {
    pub(super) rows: Vec<Aabb3>,
    members: Vec<Member>,
    blocks: Vec<Aabb3>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Member {
    index: u32,
    row: u32,
}

#[derive(Default)]
pub(super) struct Passives<'a> {
    // Passive parts may move on the next step; never reuse their world
    // geometry in the persistent anchored collider cache.
    pub(super) meshes: RefCell<precise::MeshCache>,
    snapshot: Option<Rc<PassiveIndex>>,
    parts: &'a [Arc<str>],
}

impl PassiveIndex {
    pub(super) fn storage_bytes(&self) -> usize {
        (self.rows.capacity() + self.blocks.capacity()) * std::mem::size_of::<Aabb3>()
            + self.members.capacity() * std::mem::size_of::<Member>()
    }

    pub(super) fn prepare<'a>(
        scene: &Scene,
        ctx: &world::WorldRef,
        scan: &'a WorkspaceScan,
        parts: &[&DynamicPart],
        welded: &HashSet<&str, foldhash::fast::RandomState>,
    ) -> Passives<'a> {
        if parts.is_empty() {
            return Passives::default();
        }
        let mut index = scene.passive_bounds.borrow_mut();
        let cache = Rc::make_mut(&mut index);
        let mut count = 0;
        let mut dirty = false;
        for &part in parts {
            if !welded.is_empty() && welded.contains(scan.parts[part.index].as_ref()) {
                continue;
            }
            match part.touch.get() {
                Some(false) => continue,
                Some(true) => {}
                None => {
                    if !part.refresh_touch_bounds(ctx, &scan.parts[part.index], &mut cache.rows) {
                        continue;
                    }
                    dirty = true;
                }
            }
            let member = Member {
                index: u32::try_from(part.index).expect("one scan entry per world part"),
                row: part.touch_row.get() - 1,
            };
            if let Some(prev) = cache.members.get_mut(count) {
                if *prev != member {
                    *prev = member;
                    dirty = true;
                }
            } else {
                cache.members.push(member);
                dirty = true;
            }
            count += 1;
            if count % WIDTH == 0 {
                if dirty {
                    cache.rebuild_block(count / WIDTH - 1);
                    dirty = false;
                }
            }
        }
        dirty |= cache.members.len() != count;
        cache.members.truncate(count);
        cache.blocks.truncate(count.div_ceil(WIDTH));
        if dirty && count % WIDTH != 0 {
            cache.rebuild_block(count / WIDTH);
        }
        Passives {
            meshes: Default::default(),
            snapshot: (count > 0).then(|| Rc::clone(&index)),
            parts: &scan.parts,
        }
    }

    fn rebuild_block(&mut self, block: usize) {
        let start = block * WIDTH;
        let members = &self.members[start..self.members.len().min(start + WIDTH)];
        let mut bounds = self.rows[members[0].row as usize];
        for m in &members[1..] {
            bounds.include(self.rows[m.row as usize]);
        }
        if block < self.blocks.len() {
            self.blocks[block] = bounds;
        } else {
            self.blocks.push(bounds);
        }
    }
}

impl<'a> Passives<'a> {
    pub(super) fn is_empty(&self) -> bool {
        self.snapshot.is_none()
    }

    pub(super) fn visit(&self, area: Aabb3, mut visit: impl FnMut(&'a Arc<str>, Aabb3) -> bool) {
        let Some(cache) = self.snapshot.as_deref() else {
            return;
        };
        for (members, block) in cache.members.chunks(WIDTH).zip(&cache.blocks) {
            if !block.overlaps(&area, TOUCH_MARGIN) {
                continue;
            }
            for m in members {
                if !visit(
                    &self.parts[m.index as usize],
                    cache.rows[m.row as usize],
                ) {
                    return;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passive_runs_match_full_scans_after_truncation_edits_and_nested_steps() {
        assert_eq!(std::mem::size_of::<Member>(), 8);
        let (lua, ctx, _) = super::super::tests::setup_world(vec![]);
        lua.load(
            r#"
            all = {}
            for i=1,133 do
                local p=Instance.new("Part",workspace)
                p.Size=Vector3.new(2,2,2)
                p.CanCollide=false
                p.Position=Vector3.new(4*i,40,0)
                all[i]=p
            end
        "#,
        )
        .exec()
        .unwrap();
        let state = ensure_state(&lua);
        let scan = workspace_scan(&ctx, &state, "ws");
        let mut held = None;
        for (iteration, n) in [133, 64, 65, 63, 32, 31, 1, 0, 133, 97, 128, 133]
            .into_iter()
            .enumerate()
        {
            if iteration == 1 {
                lua.load(
                    r#"
                    all[1].Position=Vector3.new(-25,40,0)
                    all[32].Position=Vector3.new(-31,40,0)
                    all[33].CanTouch=false
                    all[65].Position=Vector3.new(-100,40,0)
                "#,
                )
                .exec()
                .unwrap();
            }
            if iteration == 8 {
                lua.load(
                    r#"
                    all[33].CanTouch=true
                    all[63].CanTouch=false
                    all[64].Size=Vector3.new(64,2,2)
                    all[133].Position=Vector3.new(-50,40,0)
                "#,
                )
                .exec()
                .unwrap();
            }
            let scene = sample_scene(&ctx, &scan, &mut state.borrow_mut());
            let passive: Vec<_> = scene.dynamic.iter().take(n).collect();
            let mut welded = HashSet::default();
            if iteration % 3 == 2 {
                welded.insert(scan.parts[scene.dynamic[30].index].as_ref());
            }
            let index = PassiveIndex::prepare(&scene, &ctx, &scan, &passive, &welded);
            let rows: Vec<_> = passive
                .iter()
                .filter_map(|part| {
                    let id = scan.parts[part.index].as_ref();
                    if welded.contains(id) || read_bool(&ctx, id, "CanTouch") == Some(false) {
                        return None;
                    }
                    Some((id, part_world_aabb(&ctx, id)?))
                })
                .collect();
            for x in (-112..=540).step_by(3) {
                let area = Aabb3::from_center_extents([x as f64, 40., 0.], [2.501, 1., 1.]);
                let want: Vec<_> = rows
                    .iter()
                    .filter(|(_, b)| b.overlaps(&area, TOUCH_MARGIN))
                    .map(|&(id, _)| id)
                    .collect();
                let mut got = vec![];
                index.visit(area, |id, b| {
                    if b.overlaps(&area, TOUCH_MARGIN) {
                        got.push(id.as_ref())
                    }
                    true
                });
                assert_eq!(got, want, "iteration {iteration}, x {x}");
            }
            if iteration == 0 {
                held = Some(index)
            }
        }
        // The outer call's cached snapshot must survive inner prepare calls.
        let orig = held.unwrap();
        let area = Aabb3::from_center_extents([4., 40., 0.], [0.5; 3]);
        let mut found = vec![];
        orig.visit(area, |id, b| {
            if b.overlaps(&area, TOUCH_MARGIN) {
                found.push(id.as_ref())
            }
            true
        });
        assert_eq!(found, [scan.parts[1].as_ref()]);
    }
}
