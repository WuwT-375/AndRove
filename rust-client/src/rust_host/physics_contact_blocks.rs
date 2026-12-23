//! Conservative bounds over short, consecutive runs. Keep the original
//! pair order (including ties and touch caps); skipped runs have no possible
//! contact. Reuse the same scratch for all passes of a physics step.
use super::{sub3, swept_member_bounds, Aabb3, SimulatedAssembly, TOUCH_MARGIN};

pub(super) const RUN: usize = 8;
const MIN_BODIES: usize = RUN * 6;

#[derive(Default)]
pub(super) struct ContactBlocks {
    pub(super) substep: f64,
    pub(super) walkers: Vec<WalkerCandidate>,
    boxes: Vec<Aabb3>,
    pub(super) shapes: super::compound::Shapes,
    pub(super) summaries: Option<Box<super::summaries::Frame>>,
    #[cfg(test)]
    exhaustive: bool,
}

pub(super) struct WalkerCandidate {
    pub rank: usize,
    pub since: f64,
    pub origin: [f64; 3],
    pub path: Aabb3,
    pub dirty: bool,
    pub next: Option<(usize, super::compound::BodyHit)>,
    pub simultaneous: Vec<(usize, super::compound::BodyHit)>,
}

impl Aabb3 {
    pub(super) fn include(&mut self, other: Self) {
        for i in 0..3 {
            self.min[i] = self.min[i].min(other.min[i]);
            self.max[i] = self.max[i].max(other.max[i]);
        }
    }
}

impl SimulatedAssembly {
    #[inline]
    pub(super) fn contact_bounds(&self) -> Aabb3 {
        let mut bounds = Aabb3::from_center_extents(self.pos, self.step_extents);
        bounds.min[1] -= self.foot_clearance;
        bounds
    }

    pub(super) fn swept_bounds(&self) -> Aabb3 {
        if super::spin::traced(self) {
            let mut total = self.contact_bounds();
            for m in self.parts().filter(|m| m.can_touch) {
                if let Some(area) = super::spin::sensor_bounds(self, m) {
                    total.include(area);
                }
            }
            return total;
        }
        // A welded sensor can be far from its assembly root.
        let mut bounds = Aabb3::from_center_extents(self.step_start, self.step_extents);
        if !self.members.is_empty() {
            for member in self.parts().filter(|m| m.can_touch) {
                bounds.include(swept_member_bounds(self, member));
            }
        }
        bounds.swept(sub3(self.pos, self.step_start))
    }
}

impl ContactBlocks {
    pub(super) fn rebuild_solids(&mut self, order: &[usize], bodies: &[SimulatedAssembly]) -> bool {
        let walking = order.len() >= MIN_BODIES && order.iter().any(|&i| bodies[i].walk.is_some());
        self.fill(order, |shapes, &idx| {
            let body = &bodies[idx];
            let bounds = shapes.bounds(idx, body);
            if walking { super::spin::walker_bounds(body, bounds) } else { bounds }
        });
        walking
    }

    pub(super) fn rebuild<T>(&mut self, rows: &[T], bounds: impl Fn(&T) -> Aabb3) {
        self.fill(rows, |_, row| bounds(row));
    }

    fn fill<T>(&mut self, rows: &[T], bounds: impl Fn(&super::compound::Shapes, &T) -> Aabb3) {
        self.boxes.clear();
        #[cfg(test)]
        if self.exhaustive {
            return;
        }
        if rows.len() < MIN_BODIES {
            return;
        }
        self.boxes.reserve(rows.len().div_ceil(RUN));
        for chunk in rows.chunks(RUN) {
            let mut block = bounds(&self.shapes, &chunk[0]);
            for row in &chunk[1..] {
                block.include(bounds(&self.shapes, row));
            }
            self.boxes.push(block);
        }
    }

    #[inline]
    pub(super) fn misses(&self, block: usize, area: Aabb3) -> bool {
        !self.boxes.is_empty() && !self.boxes[block].overlaps(&area, TOUCH_MARGIN)
    }

    // A collision can move either body into a later pair. Keep the previous
    // and corrected extents until the next pass; never shrink a run in place.
    pub(super) fn moved(&mut self, rank: usize, id: usize, body: &SimulatedAssembly) {
        if let Some(block) = self.boxes.get_mut(rank / RUN) {
            block.include(self.shapes.bounds(id, body));
        }
    }

    pub(super) fn include_path(&mut self, rank: usize, path: Aabb3) {
        if let Some(block) = self.boxes.get_mut(rank / RUN) {
            block.include(path);
        }
    }

    /// Omit complete blocks before the first eligible index without
    /// disturbing which adjacent rows share a conservative bound.
    pub(super) fn nearby_from<'a, T>(
        &'a self,
        rows: &'a [T],
        area: Aabb3,
        first: usize,
    ) -> impl Iterator<Item = (usize, &'a T)> {
        rows.chunks(RUN)
            .enumerate()
            .skip(first / RUN)
            .filter(move |(block, _)| !self.misses(*block, area))
            .flat_map(move |(block, chunk)| {
                let offset = first.saturating_sub(block * RUN);
                (block * RUN + offset..).zip(&chunk[offset..])
            })
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;

    fn body(i: usize, pos: [f64; 3]) -> SimulatedAssembly {
        let id: Arc<str> = format!("part-{i:03}").into();
        SimulatedAssembly {
            shape: 1,
            local_mesh: None,
            inertia: None,
            root_id: id,
            character_id: None,
            humanoid_id: None,
            step_start: pos,
            incoming_vertical_motion: false,
            arcs: None,
            walk_target: false,
            step_extents: [1.; 3],
            pos,
            rot: IDENTITY_ROT,
            lin_vel: [0.; 3],
            ang_vel: [0.; 3],
            half_size: [1.; 3],
            foot_clearance: 0.,
            mass: 1.,
            surface: SurfaceProps::default(),
            can_collide: true,
            can_touch: true,
            grounded: false,
            shifted_by_contact: false,
            floor_index: None,
            other_supports: None,
            resting_on: None,
            freefall_y: 0.,
            was_grounded: false,
            humanoid_flying: false,
            humanoid_physics_state: false,
            controller_driven: false,
            humanoid_walk_vel: None,
            walk: None,
            horizontal_drive: false,
            split_gravity: false,
            fall_clock: None,
            joint_count: 0,
            air_disabled: false,
            movers: vec![],
            members: vec![],
        }
    }

    #[test]
    fn moving_trace_ignores_unrelated_exclusions_but_checks_welded_members() {
        let mut filter = CollisionFilter::default();
        ExcludedPeers::link(&mut filter.pairs, "child".into(), "wall".into());
        let mut bodies = [body(0, [0.; 3])];
        assert!(!filter.needs_moving_trace(&bodies));
        for id in ["part-000", "child"] {
            bodies[0].members.push(MemberInit {
                shape: 1,
                id: id.into(),
                rel_pos: [0.; 3],
                rel_rot: IDENTITY_ROT,
                half_size: [1.; 3],
                can_touch: id != "child",
                can_collide: true,
            });
        }
        assert!(!filter.needs_moving_trace(&bodies));
        bodies[0].members[1].can_touch = true;
        assert!(filter.needs_moving_trace(&bodies));
        filter.pairs.clear();
        assert!(!filter.needs_moving_trace(&bodies));
        bodies[0].members[1].can_collide = false;
        assert!(filter.needs_moving_trace(&bodies));
    }

    #[test]
    fn ordered_contact_suffixes_match_full_scans_at_block_boundaries() {
        let mut blocks = ContactBlocks::default();
        for count in [0, 1, 7, 8, 9, 47, 48, 49, 64, 71, 151] {
            let rows = (0..count)
                .map(|i| Aabb3::from_center_extents([(i / 4) as f64 * 1.25, 0., 0.], [1.; 3]))
                .collect::<Vec<_>>();
            blocks.rebuild(&rows, |b| *b);
            for (i, &area) in rows.iter().enumerate() {
                for first in [0, i + 1, rows.len()] {
                    let hits = blocks
                        .nearby_from(&rows, area, first)
                        .filter_map(|(j, b)| b.overlaps(&area, TOUCH_MARGIN).then_some(j))
                        .collect::<Vec<_>>();
                    let all = (first..rows.len())
                        .filter(|&j| rows[j].overlaps(&area, TOUCH_MARGIN))
                        .collect::<Vec<_>>();
                    assert_eq!(hits, all, "count={count} first={first} i={i}");
                }
            }
        }
    }

    #[test]
    fn a_hit_can_push_a_later_run_into_contact() {
        let (_lua, ctx, _sched) = super::super::tests::setup_world(vec![]);
        let simulate = |exhaustive| {
            let mut blocks = ContactBlocks {
                exhaustive,
                ..Default::default()
            };
            let mut bodies: Vec<_> = (0..81)
                .map(|i| {
                    body(
                        i,
                        [
                            match i {
                                0 => 1.1,
                                7 => -2.25,
                                8 => 0.,
                                _ => i as f64 * 5. + 100.,
                            },
                            0.,
                            0.,
                        ],
                    )
                })
                .collect();
            let mut order: Vec<_> = (0..bodies.len()).collect();
            let mut contacts = BTreeSet::new();
            blocks.shapes.prepare(&bodies);
            solve_dynamic_collisions(
                &ctx,
                &mut bodies,
                &mut order,
                &CollisionFilter::default(),
                &mut contacts,
                &mut blocks,
                None,
            );
            assert!(contacts.contains(&("part-007".into(), "part-008".into())));
            (
                contacts,
                bodies.into_iter().map(|b| b.pos).collect::<Vec<_>>(),
            )
        };
        assert_eq!(simulate(false), simulate(true));
    }

    #[test]
    fn shuffled_stacks_and_swept_welds_match_all_pairs() {
        let (_lua, ctx, _sched) = super::super::tests::setup_world(vec![]);
        let simulate = |exhaustive| {
            let mut blocks = ContactBlocks {
                exhaustive,
                ..Default::default()
            };
            let mut bodies: Vec<_> = (0..139)
                .map(|i| {
                    let x = (i % 19) as f64 * 1.85;
                    let mut b = body(i, [x, ((i * 13) % 5) as f64 * 1.6, (i / 37) as f64 * 1.89]);
                    b.foot_clearance = (i % 3) as f64 * 0.35;
                    b.lin_vel = [0.25, -1., (i % 4) as f64];
                    b.can_collide = i % 5 != 0;
                    b.step_start[2] -= (i % 6) as f64 * 2.1;
                    if i % 13 == 0 {
                        b.members.push(MemberInit {
                            shape: 1,
                            id: b.root_id.clone(),
                            rel_pos: [0.; 3],
                            rel_rot: IDENTITY_ROT,
                            half_size: b.half_size,
                            can_touch: true,
                            can_collide: b.can_collide,
                        });
                        b.members.push(MemberInit {
                            shape: 1,
                            id: format!("extended-{i}").into(),
                            rel_pos: [-15., 0., 0.],
                            rel_rot: IDENTITY_ROT,
                            half_size: [0.2; 3],
                            can_touch: true,
                            // Include both all-sensor and mixed welds.
                            can_collide: b.can_collide && i % 2 == 0,
                        });
                    }
                    b
                })
                .collect();
            let mut contacts = BTreeSet::new();
            let mut order: Vec<_> = (0..bodies.len())
                .filter(|&i| bodies[i].can_collide)
                .collect();
            blocks.shapes.prepare(&bodies);
            solve_dynamic_collisions(
                &ctx,
                &mut bodies,
                &mut order,
                &CollisionFilter::default(),
                &mut contacts,
                &mut blocks,
                None,
            );
            let mut crossings = SensorCrossings::default();
            swept_trigger_contacts(
                &ctx,
                &bodies,
                Colliders { scene: &Scene::default(), frozen: None, terrain: &[], terrain_triggers: false },
                &Passives::default(),
                &mut crossings,
                &mut blocks,
                1. / 60.,
                bodies.iter().any(SimulatedAssembly::has_sensor),
                &Default::default(),
                false,
                false,
            );
            assert!(!contacts.is_empty() && !crossings.pairs.is_empty());
            assert!(crossings.pairs.keys().any(|(a, _)| a.starts_with("extended-")));
            (
                contacts,
                crossings,
                bodies
                    .into_iter()
                    .map(|b| (b.pos, b.lin_vel, b.resting_on))
                    .collect::<Vec<_>>(),
            )
        };
        assert_eq!(simulate(false), simulate(true));
    }
}
