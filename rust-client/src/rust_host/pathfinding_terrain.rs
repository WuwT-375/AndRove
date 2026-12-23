//! Convert snapshot and script-edited terrain into bounded navigation boxes. Do not expand
//! a large flat field into an obstacle (and bucket entries) for every voxel.
use super::super::geometry::terrain_voxels::{visit_navigation_cells, CELL_SIZE};
use super::*;

use super::super::terrain_runs::{self, coalesce, Run};

pub(super) fn collect_grid(
    axes: [std::ops::Range<usize>; 3],
    origin: [f64; 3],
    cell: [f64; 3],
    cost_at: impl Fn(usize, usize, usize) -> Option<f64>,
    solids: &mut Vec<SolidObstacle>,
) -> Option<()> {
    let remaining = MAX_OBSTACLES_IN_QUERY.checked_sub(solids.len())?;
    terrain_runs::collect_grid(
        axes,
        origin,
        cell,
        |x, y, z| cost_at(x, y, z).map(f64::to_bits),
        remaining,
        |low, high, cost| {
            solids.push(SolidObstacle {
                clearance_scale: 1.,
                bounds: Bounds { low, high },
                geom: ShapeGeometry::AxisAlignedYBox {
                    center: std::array::from_fn(|i| (low[i] + high[i]) * 0.5),
                    half: std::array::from_fn(|i| (high[i] - low[i]) * 0.5),
                    rot_xz: [1., 0., 0., 1.],
                },
                cost_mult: f64::from_bits(cost),
                label: String::new(),
                is_truss: false,
            });
        },
    )
}

pub(super) fn collect(
    ctx: &WorldRef,
    id: &str,
    params: &AgentParameters,
    bounds: Bounds,
    solids: &mut Vec<SolidObstacle>,
) -> Option<()> {
    let mut runs = Vec::new();
    visit_navigation_cells(
        ctx,
        id,
        bounds.low,
        bounds.high,
        |p, material, bottom, top| {
            runs.push(Run {
                low: p,
                high: p,
                material: (material, bottom, top),
            });
        },
    );
    if runs.is_empty() {
        return Some(());
    }
    for axis in [0, 2] {
        coalesce(&mut runs, axis);
    }
    // Two identical partial layers on successive levels have an air
    // gap. Only full cells may merge vertically.
    let mut partial = Vec::new();
    runs.retain(|run| {
        if matches!(run.material, (_, 0, 255)) {
            return true;
        }
        partial.push(*run);
        false
    });
    coalesce(&mut runs, 1);
    runs.append(&mut partial);
    if solids.len() + runs.len() > MAX_OBSTACLES_IN_QUERY {
        return None;
    }
    let materials = material_names();
    for run in runs {
        let (code, bottom, top) = run.material;
        let mut low = run.low.map(|n| n as f64 * CELL_SIZE);
        let mut high = run.high.map(|n| (n as f64 + 1.) * CELL_SIZE);
        low[1] += f64::from(bottom) * (CELL_SIZE / 255.);
        high[1] -= f64::from(255 - top) * (CELL_SIZE / 255.);
        let material = materials.get(&(code as i64)).map(String::as_str);
        solids.push(SolidObstacle {
            clearance_scale: 1.,
            bounds: Bounds { low, high },
            geom: ShapeGeometry::AxisAlignedYBox {
                center: std::array::from_fn(|i| (low[i] + high[i]) * 0.5),
                half: std::array::from_fn(|i| (high[i] - low[i]) * 0.5),
                rot_xz: [1., 0., 0., 1.],
            },
            cost_mult: params.surface_cost("", material),
            label: String::new(),
            is_truss: false,
        });
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn snapshot_slot_remapping_skips_air_and_changes_navigation_cost() {
        let (lua, ctx, _sched) = crate::rust_host::pathfinding_tests::setup();
        lua.load(r#"workspace.Terrain:SetMaterialSlot(8,Enum.Material.Ice,"",Color3.new())"#)
            .exec()
            .unwrap();
        let id = ctx
            .borrow()
            .nodes
            .first_live_id_of_class("Terrain")
            .unwrap();
        world::set_engine_property(
            &ctx,
            &id,
            "CollisionGeometry",
            json!({
                "kind":"voxel_grid","origin":[0,0,0],"cell_size":[4,4,4],
                "dimensions":[2,1,1],"occupancy":[true,true],"materials":[896,1792]
            }),
            None,
        )
        .unwrap();
        let mut solids = Vec::new();
        NavWorld::collect_terrain(
            &ctx,
            &id,
            &AgentParameters { costs: HashMap::from([("Ice".into(), 9.)]), ..Default::default() },
            &Bounds {
                low: [0.; 3],
                high: [8., 4., 4.],
            },
            &mut solids,
        )
        .unwrap();
        assert_eq!(solids.len(), 1);
        assert_eq!(solids[0].bounds.high, [4.; 3]);
        assert_eq!(solids[0].cost_mult, 9.);
        lua.load(
            r#"
            local o,d=Vector3.new(2,8,2),Vector3.new(0,-10,0)
            assert(workspace:Raycast(o,d).Material==Enum.Material.Ice)
            assert(workspace:Spherecast(o,.5,d).Material==Enum.Material.Ice)
            workspace.Terrain:ResetMaterialSlot(8)
            assert(workspace:Raycast(o,d).Material==Enum.Material.Rock)
        "#,
        )
        .exec()
        .unwrap();
    }

    #[test]
    fn slot_costs_and_casts_track_repainting_without_changing_legacy_reads() {
        let (lua, ctx, _sched) = crate::rust_host::pathfinding_tests::setup();
        lua.load(r#"
            local t,v,m=workspace.Terrain,Vector3.new,Enum.Material
            local r=Region3.new(v(0,0,0),v(8,4,4))
            t:SetMaterialSlot(45,m.Ice,"",Color3.new())
            t:WriteVoxelChannels(r,4,{
                SolidMaterialIndex={{{45}},{{8}}},SolidOccupancy={{{.5}},{{1}}},
                LiquidOccupancy={{{.25}},{{0}}}
            })
            function check(expected)
                local o,d=v(2,8,2),v(0,-10,0)
                assert(workspace:Raycast(o,d).Material==m.Water)
                local p=RaycastParams.new()
                p.IgnoreWater=true
                assert(workspace:Raycast(o,d,p).Material==expected,"ray material")
                assert(workspace:Blockcast(CFrame.new(o),Vector3.one,d,p).Material==expected,"block material")
                assert(workspace:Spherecast(o,.5,d,p).Material==expected,"sphere material")
                assert(t:ReadVoxels(r,4)[1][1][1]==m.Grass,"legacy read")
                assert(t:ReadVoxelChannels(r,4,{"SolidMaterialIndex"}).SolidMaterialIndex[1][1][1]==45)
            end
            check(m.Ice)
        "#).exec().unwrap();
        let id = ctx
            .borrow()
            .nodes
            .first_live_id_of_class("Terrain")
            .unwrap();
        let costs = HashMap::from([
            ("Ice".into(), 9.),
            ("Rock".into(), 3.),
            ("Grass".into(), 2.),
        ]);
        let params = AgentParameters { costs, ..Default::default() };
        let verify = |expected| {
            let mut solids = Vec::new();
            collect(
                &ctx,
                &id,
                &params,
                Bounds {
                    low: [0.; 3],
                    high: [8., 4., 4.],
                },
                &mut solids,
            )
            .unwrap();
            assert_eq!(solids.len(), 3);
            for s in solids {
                assert_eq!(
                    s.cost_mult,
                    if s.bounds.low[1] > 0. {
                        4.
                    } else if s.bounds.low[0] > 0. {
                        3.
                    } else {
                        expected
                    }
                );
            }
        };
        verify(9.);
        lua.load(r#"workspace.Terrain:SetMaterialSlot(45,Enum.Material.Rock,"",Color3.new()) check(Enum.Material.Rock)"#).exec().unwrap();
        verify(3.);
        lua.load("workspace.Terrain:ResetMaterialSlot(45) check(Enum.Material.Grass)")
            .exec()
            .unwrap();
        verify(2.);
    }

    #[test]
    fn navigation_keeps_partial_water_and_rock_separate_across_levels() {
        let (lua, ctx, _sched) = crate::rust_host::pathfinding_tests::setup();
        lua.load(
            r#"
            local t,v=workspace.Terrain,Vector3.new
            t:WriteVoxelChannels(Region3.new(v(0,0,0),v(4,8,4)),4,{
                SolidMaterial={{{Enum.Material.Rock},{Enum.Material.Rock}}},
                SolidOccupancy={{{.5},{.5}}}, LiquidOccupancy={{{.25},{.25}}}
            })
        "#,
        )
        .exec()
        .unwrap();
        let id = ctx
            .borrow()
            .nodes
            .first_live_id_of_class("Terrain")
            .unwrap();
        let mut solids = Vec::new();
        collect(
            &ctx,
            &id,
            &AgentParameters::default(),
            Bounds {
                low: [0.; 3],
                high: [4., 8., 4.],
            },
            &mut solids,
        )
        .unwrap();
        solids.sort_by(|a, b| a.bounds.low[1].total_cmp(&b.bounds.low[1]));
        assert_eq!(solids.len(), 4);
        for (i, pair) in solids.chunks_exact(2).enumerate() {
            let y = i as f64 * 4.;
            assert_eq!(pair[0].bounds.low[1], y);
            assert!((pair[0].bounds.high[1] - y - 4. * 128. / 255.).abs() < 1e-9);
            assert!((pair[1].bounds.low[1] - pair[0].bounds.high[1]).abs() < 1e-9);
            assert!((pair[1].bounds.high[1] - y - 4. * 192. / 255.).abs() < 1e-9);
        }
    }

    #[test]
    fn snapshot_runs_respect_offsets_holes_and_limits() {
        let mut solids = Vec::new();
        collect_grid(
            [2..130, 1..5, 3..99],
            [-66., -10., -25.5],
            [1., 2., 0.5],
            |_, _, _| Some(1.),
            &mut solids,
        )
        .unwrap();
        assert_eq!(solids.len(), 1);
        assert_eq!(solids[0].bounds.low, [-64., -8., -24.]);
        assert_eq!(solids[0].bounds.high, [64., 0., 24.]);
        collect_grid(
            [0..4, 0..4, 0..6],
            [0.; 3],
            [1.; 3],
            |_, _, z| match z {
                0..=1 => Some(2.),
                2 => None,
                _ => Some(3.),
            },
            &mut solids,
        )
        .unwrap();
        assert_eq!(solids.len(), 3);
        assert_eq!(solids[1].bounds.high, [4., 4., 2.]);
        assert_eq!(solids[1].cost_mult, 2.);
        assert_eq!(solids[2].bounds.low, [0., 0., 3.]);
        assert_eq!(solids[2].cost_mult, 3.);
        assert!(collect_grid(
            [0..1, 0..1, 0..MAX_OBSTACLES_IN_QUERY],
            [0.; 3],
            [1.; 3],
            |_, _, z| Some(1. + (z % 2) as f64),
            &mut solids,
        )
        .is_none());
        assert_eq!(solids.len(), 3);
    }

    #[test]
    fn pathfinding_coalesces_dense_terrain_without_filling_caves_or_material_seams() {
        let mut runs = Vec::new();
        let mut original = BTreeMap::new();
        for x in -24..24 {
            for y in -8..8 {
                for z in -16..16 {
                    if y >= -4 && y < 4 && z >= -6 && z < 6 {
                        continue; // a tunnel along the X axis
                    }
                    let material = if x < 0 { 1280 } else { 896 };
                    let p = [x, y, z];
                    original.insert(p, material);
                    runs.push(Run {
                        low: p,
                        high: p,
                        material,
                    });
                }
            }
        }
        assert!(runs.len() > MAX_OBSTACLES_IN_QUERY);
        for axis in [0, 2, 1] {
            coalesce(&mut runs, axis);
        }
        assert_eq!(runs.len(), 8);
        for run in runs {
            for x in run.low[0]..=run.high[0] {
                for y in run.low[1]..=run.high[1] {
                    for z in run.low[2]..=run.high[2] {
                        assert_eq!(original.remove(&[x, y, z]), Some(run.material));
                    }
                }
            }
        }
        assert!(original.is_empty());
    }
}
