use super::world::{World, WorldRef};
use super::{
    add3, box_support, boxes_overlap, cast_convex, closest_primitive, primitive_world_support,
    ray_box, ray_primitive, sphere_box, sweep_box_box, CFrameValue,
};
use serde_json::json;
use std::{cell::RefCell, rc::Rc};

fn identity() -> CFrameValue {
    CFrameValue::new(
        [0.0, 0.0, 0.0],
        [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0],
    )
}

#[test]
fn query_readiness_is_lazy_and_invalidated_by_streamed_geometry() {
    use super::{CachedPart, RayCache, query_geometry_available};
    #[cfg(target_pointer_width = "64")]
    assert!(std::mem::size_of::<CachedPart>() <= 112);
    let mut w = World::from_snapshot(&json!({"version":1,"sequence":0,"nodes":[
        {"id":"p","class_name":"Part","name":"P","properties":{}}
    ]}), None).unwrap();
    for seq in 0..=2 {
        if seq != 0 {
            let fields = if seq == 1 { json!({"Size":{"$vector3":[1,1,1]}}) }
                else { json!({"CFrame":{"$cframe":{"position":[0,0,0],"rotation_id":2}}}) };
            w.apply_delta(&json!({"version":1,"delta":true,"sequence":seq,"actions":[
                {"kind":"set","sequence":seq,"id":"p","fields":fields}
            ]}), None).unwrap();
        }
        RayCache::refresh(&w);
        let cache = w.ray_cache.borrow();
        let row = &cache.parts[cache.find("p").unwrap()];
        assert!(row.geometry_ready.get().is_none());
        for _ in 0..32 {
            assert_eq!(query_geometry_available(&w, row), seq == 2);
        }
        if seq < 2 { assert_eq!(row.geometry_ready.get(), Some(&false)); }
    }
}

#[test]
fn floor_grid_clips_material_storage_and_looks_inside_support_edges() {
    let mut data = json!({"kind":"voxel_grid","dimensions":[8,3,6],
        "origin":[-8,-3,-6],"cell_size":[2,1,2],
        "occupancy":vec![true;144],"materials":vec![256;144]});
    let window = Some(([1.,-1.5,1.],1.1));
    let read = |data: &serde_json::Value| super::FloorGrid::read(data,0..2,window);
    assert!(read(&data).is_none());
    data["materials"] = json!(vec![848;144]);
    let slot = |x:usize,y:usize,z:usize| (x*3+y)*6+z;
    data["materials"][slot(0,0,0)] = json!(896); // outside window
    data["materials"][slot(5,1,3)] = json!(2048);
    data["occupancy"][slot(4,1,4)] = json!(false);
    data["materials"][slot(4,1,4)] = json!(512);
    assert_eq!(read(&data).unwrap().codes.len(),1);
    data["materials"][slot(4,1,3)] = json!(1280);
    let grid = read(&data).unwrap();
    assert_eq!(grid.shape,[3,3,3]);
    assert_eq!(grid.codes.len(),27);
    let lo = [-2.,-2.,0.];
    let hi = [2.,-1.,2.];
    assert_eq!(grid.at([2.,-1.,1.],lo,hi),1280);
    assert_eq!(grid.at([1.,-1.,2.],lo,hi),1280);
    assert_eq!(grid.at([-1.,-1.,1.],lo,hi),848);
}

#[test]
fn part_shape_follows_received_spelling_changes() {
    let mut w = World::from_snapshot(&json!({"version":1,"sequence":0,"nodes":[
        {"id":"p","class_name":"Part","name":"P","properties":{"Shape":1}}
    ]}), None).unwrap();
    for (seq, key, shape) in [(1,"shape",0), (2,"Shape",2), (3,"shape",3)] {
        w.apply_delta(&json!({"version":1,"delta":true,"sequence":seq,"actions":[
            {"kind":"set","sequence":seq,"id":"p","property":key,"value":shape}
        ]}), None).unwrap();
        assert_eq!(super::read_part_shape_fast(&w, "p", super::PartClass::Part, super::ShapeMode::Strict), Some(shape));
        let v = super::world::get_property_from_world(&w, "p", "Shape").unwrap();
        assert_eq!(v.as_i64().or_else(|| v["$enum"]["value"].as_i64()), Some(shape));
    }
    let ctx = Rc::new(RefCell::new(w));
    assert_eq!(super::world::get_property_revision(&ctx, "p", "Shape"), Some(3));
    let lua = mlua::Lua::new();
    let copy = super::world::clone_instance_tree(&lua, &ctx, "p", false).unwrap();
    let id = super::world::instance_id(&copy).unwrap();
    assert_eq!(super::simulation_shape(&ctx.borrow(), &id), 3);
    super::world::set_engine_property(&ctx, "p", "Shape", json!(1), None).unwrap();
    assert_eq!(super::simulation_shape(&ctx.borrow(), "p"), 1);
    assert_eq!(super::simulation_shape(&ctx.borrow(), &id), 3);
}

#[test]
fn collision_rules_follow_received_format_switches() {
    let w=World::from_snapshot(&json!({"version":1,"sequence":0,"nodes":[
        {"id":"ws","class_name":"Workspace","name":"Workspace","properties":{"CollisionGroupData":""}},
        {"id":"p","class_name":"Part","name":"P","parent":"ws","properties":{"CollisionGroup":"Ghost"}},
        {"id":"q","class_name":"Part","name":"Q","parent":"ws","properties":{"CollisionGroup":"Default"}}
    ]}),None).unwrap();
    assert_eq!(super::query_groups(&w,"ws").unwrap().rows.len(),1);
    let ctx=Rc::new(RefCell::new(w));
    for (seq,key,value,blocked) in [
        (1,"CollisionGroups","Default^0^1\\Ghost^1^2",true),
        (2,"CollisionGroupData","",false),
        (3,"CollisionGroups","Default^0^1\\Ghost^1^2",true),
    ] {
        ctx.borrow_mut().apply_delta(&json!({"version":1,"delta":true,"sequence":seq,"actions":[
            {"kind":"set","sequence":seq,"id":"ws","property":key,"value":value}
        ]}),None).unwrap();
        let w=ctx.borrow();
        assert_eq!(super::query_groups(&w,"ws").unwrap().rows.len(),if blocked {2} else {1});
        assert_eq!(super::group_table_in_world(&w,"p").unwrap().collidable("Ghost","Default"),!blocked);
        assert_eq!(super::PhysicsGroups::read(&ctx,"ws").is_some_and(|g| g.excludes("p","q")),blocked);
    }
}

#[test]
fn projected_group_names_preserve_borrowed_utf8_and_reject_missing_ids() {
    use std::borrow::Cow;
    assert_eq!(super::projected_group_name(Cow::Borrowed("")), None);
    assert_eq!(super::projected_group_name(Cow::Borrowed("é")), None);
    assert!(matches!(super::projected_group_name(Cow::Borrowed("\u{1}Équipe")), Some(Cow::Borrowed("Équipe"))));
    assert_eq!(super::projected_group_name(Cow::Owned("\u{1}Ghost".into())).as_deref(), Some("Ghost"));
}

#[test]
fn projected_collision_group_queries_handle_default_and_named_records() {
    use crate::{engine_world_projection::ProjectionContext, engine_world_view::SharedWorldView};
    use rove_client_core::{schema::Schema, world::WorldStore};
    let store = WorldStore::from_snapshot(&json!({"version":1,"sequence":1,"nodes":[
        {"id":"ws","class_name":"Workspace","name":"Workspace"},
        {"id":"p","class_name":"Part","name":"P","parent":"ws","properties":{"CollisionGroupReplicate":"\0"}},
        {"id":"q","class_name":"Part","name":"Q","parent":"ws","properties":{"CollisionGroupReplicate":"\u{1}Équipe"}}
    ]})).unwrap();
    let schema = Schema { version: 3, flags: 0, enums: vec![], classes: vec![], properties: vec![], events: vec![],
        strings: vec![], names: vec![], lr_types: vec![], parent_property_id: 0, decoded_bytes: 0 };
    let view = SharedWorldView::projected(store.view(), ProjectionContext::new(&schema, Default::default()).unwrap());
    let w = World::from_snapshot(&json!({"version":1,"sequence":1,"services":{"Workspace":"ws"},"nodes":[]}), Some(&view)).unwrap();
    for (id, expected) in [("p","Default"), ("q","Équipe")] {
        assert!(w.nodes.projected(id).is_some());
        let table = super::group_table_in_world(&w, id).unwrap();
        assert_eq!(super::read_collision_group_cow(&w, id, "Part", &table), expected);
        assert!(!w.nodes.is_materialized(id));
    }
}

#[test]
fn streamed_collision_groups_filter_queries_in_receipt_order() -> mlua::Result<()> {
    use crate::{engine_world_projection::ProjectionContext, engine_world_view::SharedWorldView};
    use rove_client_core::{schema::Schema, world::WorldStore};
    let schema = Schema { version: 3, flags: 0, enums: vec![], classes: vec![], properties: vec![], events: vec![],
        strings: vec![], names: vec![], lr_types: vec![], parent_property_id: 0, decoded_bytes: 0 };
    let projection = ProjectionContext::new(&schema, Default::default()).unwrap();
    for shared in [false,true] {
        for (early,late,reset) in [
            (json!({"CollisionGroup":"Default"}),json!({"CollisionGroupId":1}),json!({"CollisionGroupReplicate":"\0"})),
            (json!({"CollisionGroupId":0}),json!({"CollisionGroupReplicate":"\u{1}Ghost"}),json!({"CollisionGroup":"Default"})),
            (json!({"CollisionGroupReplicate":"\0"}),json!({"CollisionGroup":"Ghost"}),json!({"CollisionGroupId":0})),
        ] {
            let (lua,ctx) = spatial_test_world(vec![]);
            ctx.borrow_mut().tolerate_unknown_sets = true;
            let mut props = json!({"Shape":1,"Anchored":true,"CanQuery":true,"CanCollide":true,
                "Material":256,"Size":{"$vector3":[2,2,2]},
                "CFrame":{"$cframe":{"position":[0,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}}});
            for seq in [3,4] {
                if seq == 4 { props.as_object_mut().unwrap().extend(reset.as_object().unwrap().clone()); }
                let node = json!({"id":"late","class_name":"Part","name":"Late","parent":"ws","properties":props});
                let store = WorldStore::from_snapshot(&json!({"version":1,"sequence":seq,"nodes":[node]})).unwrap();
                let view = SharedWorldView::projected(store.view(),projection.clone());
                let actions = if seq == 3 {
                    json!([{"sequence":1,"kind":"set","id":"late","fields":early},
                        {"sequence":2,"kind":"set","id":"late","fields":late},
                        {"sequence":3,"kind":"create","node":node}])
                } else {
                    json!([{"sequence":4,"kind":"set","id":"late","fields":reset}])
                };
                ctx.borrow_mut().apply_delta(&json!({"version":1,"delta":true,"sequence":seq,"actions":actions}),
                    shared.then_some(&view)).unwrap();
                lua.globals().set("ghost",seq == 3)?;
                lua.load(r#"
                    local p = workspace.Late
                    assert(p.CollisionGroup == (ghost and "Ghost" or "Default"), tostring(p.CollisionGroup))
                    assert(p.CollisionGroupId == (ghost and 1 or 0))
                    local copy = p:Clone()
                    assert(copy.CollisionGroup == p.CollisionGroup, "clone group "..copy.CollisionGroup)
                    assert(copy.CollisionGroupId == p.CollisionGroupId, "clone group id")
                    copy:Destroy()
                    local hit = workspace:Raycast(Vector3.new(0,5,0),Vector3.new(0,-10,0))
                    assert((hit ~= nil) == not ghost)
                    assert((#workspace:GetPartBoundsInBox(CFrame.identity,Vector3.one) == 0) == ghost)
                "#).exec()?;
            }
        }
    }
    Ok(())
}

#[test]
fn collision_group_queries_follow_latest_received_spelling() {
    let mut w=World::from_snapshot(&json!({"version":1,"sequence":0,"nodes":[
        {"id":"ws","class_name":"Workspace","name":"Workspace","properties":{}},
        {"id":"p","class_name":"Part","name":"P","parent":"ws","properties":{"CollisionGroup":"Default"}}
    ]}),None).unwrap();
    let check=|w:&World,name:&str| {
        assert_eq!(super::world::get_property_from_world(w,"p","CollisionGroup").unwrap(),json!(name));
        let table = super::group_table_in_world(w, "p").unwrap();
        assert_eq!(super::read_collision_group_cow(w, "p", "Part", &table), name);
        if name!="Default" { assert!(!super::part_has_default_group_fast(w,"p")); }
    };
    check(&w,"Default");
    for (seq,key,value,name) in [(1,"CollisionGroupReplicate","\u{1}Ghost","Ghost"),
        (2,"CollisionGroup","Players","Players"),(3,"CollisionGroupReplicate","\0","Default")] {
        w.apply_delta(&json!({"version":1,"delta":true,"sequence":seq,"actions":[
            {"kind":"set","sequence":seq,"id":"p","property":key,"value":value}
        ]}),None).unwrap();
        check(&w,name);
    }
    let ctx=Rc::new(RefCell::new(w));
    assert_eq!(super::world::get_property_revision(&ctx,"p","CollisionGroup"),Some(3));
}

#[test]
fn raycast_result_exposes_the_engine_type_name() {
    let lua = mlua::Lua::new();
    let hit = lua
        .create_userdata(super::Hit {
            world: std::rc::Weak::new(),
            id: "part".into(),
            position: [0.0, 0.0, 1.0],
            normal: [0.0, 0.0, -1.0],
            distance: 4.0,
            material: 256,
        })
        .unwrap();
    lua.globals().set("hit", hit).unwrap();
    assert_eq!(
        lua.load("return typeof(hit), hit.Distance")
            .eval::<(String, f64)>()
            .unwrap(),
        ("RaycastResult".into(), 4.0)
    );
}

#[test]
fn ray_hits_box_at_nearest_face_and_returns_normal() {
    let hit = ray_box(
        [0.0, 0.0, -5.0],
        [0.0, 0.0, 1.0],
        &identity(),
        [1.0; 3],
        10.0,
    )
    .unwrap();
    assert!((hit.0 - 4.0).abs() < 1e-9);
    assert_eq!(hit.1, [0.0, 0.0, -1.0]);
}

#[test]
fn ray_misses_when_parallel_outside_a_slab() {
    assert!(ray_box(
        [0.0, 2.0, -5.0],
        [0.0, 0.0, 1.0],
        &identity(),
        [1.0; 3],
        10.0
    )
    .is_none());
}

#[test]
fn ray_starting_inside_uses_exit_face() {
    let hit = ray_box([0.0; 3], [1.0, 0.0, 0.0], &identity(), [1.0; 3], 10.0).unwrap();
    assert!((hit.0 - 1.0).abs() < 1e-9);
    assert_eq!(hit.1, [1.0, 0.0, 0.0]);
}

#[test]
fn ray_respects_maximum_distance() {
    assert!(ray_box(
        [0.0, 0.0, -5.0],
        [0.0, 0.0, 1.0],
        &identity(),
        [1.0; 3],
        3.9
    )
    .is_none());
}

#[test]
fn ray_uses_part_rotation_for_oriented_box() {
    // 90 degrees around Y: the local X face is reached along world Z.
    let frame = CFrameValue::new(
        [0.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0, 1.0, 0.0, -1.0, 0.0, 0.0],
    );
    let hit = ray_box(
        [0.0, 0.0, -5.0],
        [0.0, 0.0, 1.0],
        &frame,
        [2.0, 1.0, 0.5],
        10.0,
    )
    .unwrap();
    assert!((hit.0 - 3.0).abs() < 1e-9);
    assert!((hit.1[2] + 1.0).abs() < 1e-9);
}

#[test]
fn ray_hits_ellipsoid_and_cylinder_sides() {
    let sphere = ray_primitive([0.0, 0.0, -5.0], [0.0, 0.0, 1.0], [1.0; 3], 0, 10.0).unwrap();
    assert!((sphere.0 - 4.0).abs() < 1e-9);
    assert_eq!(sphere.1, [0.0, 0.0, -1.0]);
    let cylinder =
        ray_primitive([0.0, 0.0, -5.0], [0.0, 0.0, 1.0], [2.0, 1.0, 1.0], 2, 10.0).unwrap();
    assert!((cylinder.0 - 4.0).abs() < 1e-9);
    assert_eq!(cylinder.1, [0.0, 0.0, -1.0]);
}

#[test]
fn ray_hits_wedge_and_corner_wedge_clipping_planes() {
    assert!(ray_primitive([0.0, 0.0, -5.0], [0.0, 0.0, 1.0], [1.0; 3], 3, 10.0).is_some());
    assert!(ray_primitive([0.0, 0.0, -5.0], [0.0, 0.0, 1.0], [1.0; 3], 4, 10.0).is_some());
}

#[test]
fn overlap_bounds_use_oriented_sat_and_sphere_distance() {
    let a = identity();
    let mut b = identity();
    b.position = [2.1, 0.0, 0.0];
    assert!(!boxes_overlap(&a, [1.0; 3], &b, [1.0; 3]));
    b.position = [1.9, 0.0, 0.0];
    assert!(boxes_overlap(&a, [1.0; 3], &b, [1.0; 3]));
    assert!(sphere_box([0.0, 0.0, 0.0], 0.0, &a, [1.0; 3]));
    assert!(!sphere_box([2.0, 2.0, 0.0], 1.0, &a, [1.0; 3]));
}

#[test]
fn closest_point_projects_to_ellipsoid_and_wedge_surface() {
    for (shape, half, x) in [(0, [2.; 3], 0.), (2, [3., 2., 2.], 5.)] {
        let q = closest_primitive([x, 3., 4.], half, shape).unwrap();
        assert_eq!(q[0], x.min(half[0]));
        assert!((q[1] - 1.2).abs() < 1e-12 && (q[2] - 1.6).abs() < 1e-12);
        assert_eq!(closest_primitive([0.; 3], half, shape).unwrap(), [0.; 3]);
    }
    let ellipse = closest_primitive([3.0, 0.0, 0.0], [2.0, 1.0, 1.0], 0).unwrap();
    // Along the major axis the closest ellipsoid surface point is the tip.
    assert!((ellipse[0] - 2.0).abs() < 1e-9);
    assert_eq!(ellipse[1..], [0.0, 0.0]);
    let inside = closest_primitive([0.0; 3], [1.0; 3], 3).unwrap();
    assert_eq!(inside, [0.0; 3]);
    let wedge = closest_primitive([0.0, 2.0, -2.0], [1.0; 3], 3).unwrap();
    assert!(wedge.iter().all(|v| v.is_finite()));
}

#[test]
fn swept_oriented_box_reports_first_contact_and_surface_normal() {
    let start = identity();
    let mut target = identity();
    target.position = [5.0, 0.0, 0.0];
    let hit = sweep_box_box(&start, [1.0; 3], [1.0, 0.0, 0.0], 10.0, &target, [1.0; 3]).unwrap();
    assert!((hit.0 - 3.0).abs() < 1e-9);
    assert_eq!(hit.1, [-1.0, 0.0, 0.0]);
    assert!((hit.2[0] - 4.0).abs() < 1e-9);
    assert!(sweep_box_box(&start, [1.0; 3], [1.0, 0.0, 0.0], 2.99, &target, [1.0; 3]).is_none());
}

#[test]
fn embedded_balls_have_no_separating_plane_until_clear() {
    for (shape, point, normal) in [
        (1, [1.,0.,0.], [1.,0.,0.]),
        (2, [1.,1.,0.], [0.6,0.8,0.]),
        (3, [0.,0.,0.], super::scale3([0.,1.,-1.],0.5_f64.sqrt())),
        (4, [0.,0.,0.], super::scale3([-1.,2.,1.],1./6_f64.sqrt())),
    ] {
        let fixed = super::PosedPrimitive {
            position: [0.;3], size: [2.;3], shape, rotation: identity().rotation,
        };
        for gap in [-0.25,0.,0.00001,0.5] {
            let ball = super::PosedPrimitive {
                position: add3(point,super::scale3(normal,0.5+gap)),
                size:[1.,2.,3.], shape:0, ..fixed
            };
            for (a,b,sign) in [(ball,fixed,1.),(fixed,ball,-1.)] {
                assert_eq!(super::primitives_overlap(&a,&b),Some(gap<=0.));
                let (d,n) = a.separating_plane(&b).unwrap();
                assert!((d-gap.max(0.)).abs()<1e-9,"{shape} {gap}: {d}");
                if gap>0. {
                    assert!(sign*super::dot3(n,normal)>1.-1e-10);
                } else {
                    assert_eq!(n,[0.;3]);
                }
            }
        }
    }
}

#[test]
fn ball_pair_sweeps_resolve_grazing_contact_and_segment_limits() {
    let fixed = super::PosedPrimitive {
        position: [0.;3], size: [4.,6.,8.], shape: 0, rotation: identity().rotation,
    };
    let mut ball = super::PosedPrimitive { size:[8.,6.,10.], ..fixed };
    for offset in [0_f64, 3., 4.99999, 5.] {
        ball.position = [offset,1000.,0.];
        let height = ((5.-offset)*(5.+offset)).sqrt();
        let distance = 1000.-height;
        assert_eq!(ball.crosses(&fixed,[0.,-distance,0.]),Some(true));
        assert_eq!(ball.crosses(&fixed,[0.,-distance+0.00001,0.]),Some(false));
        let (t,point,n) = ball.sweep_direction(&fixed,[0.,-1.,0.],distance).unwrap().unwrap();
        assert!((t-distance).abs()<1e-8,"{offset}: {t} vs {distance}");
        assert!((n[1]-height/5.).abs()<1e-8);
        assert!((point[0]-offset*0.4).abs()<1e-8);
    }
    ball.position = [5.00001,1000.,0.];
    assert_eq!(ball.crosses(&fixed,[0.,-2000.,0.]),Some(false));
}

#[test]
fn sphere_hits_block_edge_at_cast_limit() {
    let target = super::PosedPrimitive {
        position: [0.;3], size: [2.;3], shape: 1, rotation: identity().rotation,
    };
    let mut moving = super::PosedPrimitive { size:[10.;3], shape:0, ..target };
    for lateral in (1..100).map(|i| i as f64*0.05).chain([4.99,4.999,4.9999,4.99999]) {
        let i = lateral;
        let vertical = (25.-lateral*lateral).sqrt();
        let expected = 12.-vertical;
        moving.position = [1.+lateral,13.,0.25];
        let cast = |limit| moving.translation_hit(&target,[0.,-1.,0.],limit);
        let hit = cast(expected).unwrap_or_else(|e| panic!("{i}: {e}"))
            .unwrap_or_else(|| panic!("missed at {i}"));
        assert!((hit.normal[1]-vertical/5.).abs()<0.001,"normal {i}: {:?}",hit.normal);
        assert!((hit.distance-expected).abs() < 1e-6, "{i}: {} vs {expected}",hit.distance);
        assert!(cast(expected-0.00001).unwrap().is_none(), "false hit at {i}");
        let reverse = target.translation_hit(&moving,[0.,1.,0.],expected).unwrap().unwrap();
        assert_eq!(reverse.distance,hit.distance);
        assert_eq!(reverse.normal,hit.normal.map(|v| -v));
        assert!((reverse.point[1]-1.-expected).abs()<1e-8);
    }
}

#[test]
fn gjk_curved_sweeps_stop_at_oblique_contacts() {
    let mut moving = identity();
    let mut target = identity();
    let direction = [0.,-1.,0.];
    for (shape,position,half,obstacle,size,expected) in [
        (0,[11.,13.,0.],[5.;3],3,[8.;3],13.-4.*2_f64.sqrt()),
        (2,[0.,10.8309518948453,6.6],[3.,5.,5.],2,[2.,34_f64.sqrt(),34_f64.sqrt()],1.8309518948453),
    ] {
        moving.position = position;
        if obstacle == 2 {
            target.rotation = [0.8,0.,-0.6, 0.,1.,0., 0.6,0.,0.8];
        }
        let cast = |limit| cast_convex(direction,limit,
            |axis| primitive_world_support(&moving,half,shape,axis),
            |axis| primitive_world_support(&target,size,obstacle,axis),&mut 0);
        let hit = cast(30.).unwrap().unwrap();
        assert!((hit.distance-expected).abs()<1e-6,"shape {shape}: {}",hit.distance);
        assert!(hit.normal[1]>0.5);
        assert!(cast(expected-0.0001).unwrap().is_none());
    }
}

#[test]
fn gjk_block_sweep_hits_sphere_target_at_exact_axis_contact() {
    let moving = identity();
    let mut target = identity();
    target.position = [5.0, 0.0, 0.0];
    let moving_axes = super::axes(&moving);
    let hit = cast_convex(
        [1.0, 0.0, 0.0],
        10.0,
        |axis| add3(moving.position, box_support(moving_axes, [1.0; 3], axis)),
        |axis| primitive_world_support(&target, [1.0; 3], 0, axis),
        &mut 0,
    )
    .unwrap()
    .unwrap();
    assert!((hit.distance - 3.0).abs() < 1e-7);
    assert!((hit.point[0] - 4.0).abs() < 1e-7);
    assert!(hit.normal[0] < -0.99);
}

#[test]
fn gjk_sphere_sweep_hits_decoded_triangle_surface() {
    let triangle = [[5.0, -2.0, -2.0], [5.0, 2.0, -2.0], [5.0, 0.0, 2.0]];
    let origin = [0.0, 0.0, 0.0];
    let radius = 1.0;
    let hit = cast_convex(
        [1.0, 0.0, 0.0],
        10.0,
        |axis| add3(origin, super::scale3(axis, radius)),
        |axis| {
            *triangle
                .iter()
                .max_by(|a, b| super::dot3(**a, axis).total_cmp(&super::dot3(**b, axis)))
                .unwrap()
        },
        &mut 0,
    )
    .unwrap()
    .unwrap();
    assert!((hit.distance - 4.0).abs() < 1e-7);
    assert!((hit.point[0] - 5.0).abs() < 1e-7);
    assert!(hit.normal[0] < -0.99);
}

#[test]
fn gjk_sphere_sweep_hits_occupied_terrain_cell_and_skips_water() {
    let grid = json!({
        "origin":[0,0,0],
        "cell_size":[2,2,2],
        "dimensions":[1,1,1],
        "occupancy":[true],
        "materials":[{"$enum":{"type":"Material","value":256}}]
    });
    let origin = [-5.0, 1.0, 1.0];
    let hit = super::cast_voxels(
        &grid,
        [1.0, 0.0, 0.0],
        10.0,
        |axis| add3(origin, super::scale3(axis, 1.0)),
        false,
        &mut 0,
    )
    .unwrap()
    .unwrap();
    assert!((hit.0.distance - 4.0).abs() < 1e-7);
    assert_eq!(hit.1.unwrap()["$enum"]["value"], 256);

    let water = json!({
        "origin":[0,0,0],
        "cell_size":[2,2,2],
        "dimensions":[1,1,1],
        "occupancy":[true],
        "materials":[{"$enum":{"type":"Material","value":2048}}]
    });
    assert!(super::cast_voxels(
        &water,
        [1.0, 0.0, 0.0],
        10.0,
        |axis| add3(origin, super::scale3(axis, 1.0)),
        true,
        &mut 0,
    )
    .unwrap()
    .is_none());
}

fn assembly_snapshot() -> serde_json::Value {
    let frame = |x: i32| json!({"$cframe":{"position":[x,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}});
    let part =
        |id: &str, name: &str, size: [i32; 3], x: i32, root_priority: i32, massless: bool| {
            json!({
                "id":id,
                "class_name":"Part",
                "name":name,
                "parent":"ws",
                "server_owned":false,
                "properties":{
                    "Size":{"$vector3":size},
                    "CFrame":frame(x),
                    "Shape":{"$enum":{"type":"PartType","value":1}},
                    "Material":{"$enum":{"type":"Material","value":256}},
                    "CustomPhysicalProperties":{"$physical_properties":[1.0,0.3,0.5,1.0,1.0]},
                    "Anchored":false,
                    "Massless":massless,
                    "RootPriority":root_priority,
                    "CanQuery":true,
                    "CanCollide":true
                }
            })
        };
    json!({
        "version":1,
        "sequence":0,
        "nodes":[
            {"id":"ws","class_name":"Workspace","name":"Workspace","parent":null},
            part("p1","root candidate",[2,2,2],0,0,false),
            part("p2","massless candidate",[1,1,1],4,10,true),
            part("p3","separate",[3,3,3],20,0,false),
            {
                "id":"weld",
                "class_name":"WeldConstraint",
                "name":"WeldConstraint",
                "parent":"ws",
                "server_owned":false,
                "properties":{"Part0":{"$ref":"p1"},"Part1":{"$ref":"p2"},"Enabled":true}
            }
        ]
    })
}

#[test]
fn assembly_queries_follow_connections_disconnection_and_massless_root_rules() {
    let snapshot = assembly_snapshot();
    let world = World::from_snapshot(&snapshot, None).unwrap();
    let world: WorldRef = Rc::new(RefCell::new(world));

    // The non-massless p1 wins before RootPriority is considered, so p2 is
    // excluded from the assembly total.
    let mass = super::mass_assembly_value(&world, "p1", "AssemblyMass").unwrap();
    assert_eq!(mass, json!(8.0));
    let center = super::mass_assembly_value(&world, "p1", "AssemblyCenterOfMass").unwrap();
    assert_eq!(center, json!({"$vector3":[0.0, 0.0, 0.0]}));

    // If every member is Massless, RootPriority picks p2. The root remains
    // included even though it is Massless; the other member is excluded.
    world
        .borrow_mut()
        .nodes
        .get_mut("p1")
        .unwrap()
        .properties
        .insert("Massless".into(), json!(true));
    assert_eq!(
        super::mass_assembly_value(&world, "p1", "AssemblyMass").unwrap(),
        json!(1.0)
    );
    assert_eq!(
        super::mass_assembly_value(&world, "p1", "AssemblyCenterOfMass").unwrap(),
        json!({"$vector3":[4.0, 0.0, 0.0]})
    );

    // Two contributing bodies use the mass-weighted center, independent of
    // which member supplied the property lookup.
    for id in ["p1", "p2"] {
        world
            .borrow_mut()
            .nodes
            .get_mut(id)
            .unwrap()
            .properties
            .insert("Massless".into(), json!(false));
    }
    assert_eq!(
        super::mass_assembly_value(&world, "p2", "AssemblyMass").unwrap(),
        json!(9.0)
    );
    let weighted = super::mass_assembly_value(&world, "p2", "AssemblyCenterOfMass").unwrap();
    assert!((weighted["$vector3"][0].as_f64().unwrap() - 4.0 / 9.0).abs() < 1e-6);

    // The unrelated p3 is its own assembly and the now-disabled joint no
    // longer contributes p2 to p1's assembly.
    assert_eq!(
        super::mass_assembly_value(&world, "p3", "AssemblyMass").unwrap(),
        json!(27.0)
    );
    // Use the real mutation boundary so connectivity observers and caches see
    // the edit, just as they do for a script property assignment.
    let lua = mlua::Lua::new();
    crate::rust_host::install_bindings(&lua, &world).unwrap();
    crate::rust_host::world::set_property(&lua, &world, "weld", "Enabled", json!(false)).unwrap();
    assert_eq!(
        super::mass_assembly_value(&world, "p1", "AssemblyMass").unwrap(),
        json!(8.0)
    );
}

#[test]
fn assembly_query_reports_an_invalidated_joint_endpoint() {
    let snapshot = assembly_snapshot();
    let world = World::from_snapshot(&snapshot, None).unwrap();
    let world: WorldRef = Rc::new(RefCell::new(world));
    world
        .borrow_mut()
        .nodes
        .get_mut("weld")
        .unwrap()
        .properties
        .insert("Part1".into(), json!({"$ref":"missing-part"}));
    // Like Roblox, a weld whose other part is missing joins nothing: the
    // assembly is the part alone.
    let mass = super::mass_assembly_value(&world, "p1", "AssemblyMass").unwrap();
    assert_eq!(mass, serde_json::json!(8.0));
}

#[test]
fn anchored_assembly_has_infinite_mass_and_anchored_member_center() {
    let snapshot = assembly_snapshot();
    let world = World::from_snapshot(&snapshot, None).unwrap();
    let world: WorldRef = Rc::new(RefCell::new(world));
    world
        .borrow_mut()
        .nodes
        .get_mut("p2")
        .unwrap()
        .properties
        .insert("Anchored".into(), json!(true));
    assert_eq!(
        super::mass_assembly_value(&world, "p1", "AssemblyMass").unwrap(),
        json!({"$number":"inf"})
    );
    assert_eq!(
        super::mass_assembly_value(&world, "p1", "AssemblyCenterOfMass").unwrap(),
        json!({"$vector3":[4.0, 0.0, 0.0]})
    );
}

#[test]
fn instance_new_part_mass_uses_typed_shape_and_material_defaults() {
    let snapshot = json!({
        "version":1,
        "sequence":0,
        "services":{"Workspace":"ws"},
        "nodes":[
            {"id":"game","class_name":"DataModel","name":"game","parent":null},
            {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game"}
        ]
    });
    let world = World::from_snapshot(&snapshot, None).unwrap();
    let world: WorldRef = Rc::new(RefCell::new(world));
    let lua = mlua::Lua::new();
    super::super::numeric::install(&lua).unwrap();
    super::super::enums::install(&lua).unwrap();
    super::super::signals::install(&lua, &world).unwrap();
    super::world::install(&lua, &world).unwrap();
    super::install(&lua, &world).unwrap();

    let result: bool = lua
        .load(
            r#"
        local part=Instance.new("Part", workspace)
        part.Size=Vector3.new(2,2,2)
        assert(part.Shape==Enum.PartType.Block)
        assert(part.Material==Enum.Material.Plastic)
        assert(math.abs(part:GetMass()-5.6)<1e-5)

        part.Shape=Enum.PartType.Ball
        assert(math.abs(part:GetMass()-(math.pi*8/6*0.7))<1e-5)
        part.Shape=Enum.PartType.Block
        part.Material=Enum.Material.Metal
        assert(math.abs(part:GetMass()-62.8)<1e-5)

        part:ResetPropertyToDefault("Shape")
        part:ResetPropertyToDefault("Material")
        assert(part.Shape==Enum.PartType.Block)
        assert(part.Material==Enum.Material.Plastic)
        assert(math.abs(part:GetMass()-5.6)<1e-5)
        return true
    "#,
        )
        .eval()
        .unwrap();
    assert!(result);
}

#[test]
fn voxel_ray_returns_cell_face_and_material_and_ignore_water_skips() {
    let grid = json!({"origin":[0,0,0],"cell_size":[2,2,2],"dimensions":[1,1,1],"occupancy":[true],"materials":[{"$enum":{"type":"Material","value":256}}]});
    let mut work = 0;
    let hit = super::ray_voxel_grid(
        &grid,
        [-5.0, 1.0, 1.0],
        [1.0, 0.0, 0.0],
        10.0,
        false,
        &mut work,
    )
    .unwrap()
    .unwrap();
    assert!((hit.0 - 5.0).abs() < 1e-9);
    assert_eq!(hit.1, [-1.0, 0.0, 0.0]);
    assert_eq!(hit.2["$enum"]["value"], 256);

    let water = json!({"origin":[0,0,0],"cell_size":[2,2,2],"dimensions":[1,1,1],"occupancy":[true],"materials":[{"$enum":{"type":"Material","value":2048}}]});
    assert!(super::ray_voxel_grid(
        &water,
        [-5.0, 1.0, 1.0],
        [1.0, 0.0, 0.0],
        10.0,
        true,
        &mut work
    )
    .unwrap()
    .is_none());
}

#[test]
fn mesh_vertices_follow_local_part_pose_and_size_edits() {
    let snapshot = json!({"version":1,"sequence":0,"nodes":[{"id":"ws","class_name":"Workspace","name":"Workspace","parent":null},{"id":"mesh","class_name":"MeshPart","name":"MeshPart","parent":"ws"}]});
    let mut world = World::from_snapshot(&snapshot, None).unwrap();
    let identity_cf = json!({"$cframe":{"position":[0,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}});
    let node = world.nodes.get_mut("mesh").unwrap();
    node.properties.insert("CFrame".into(), identity_cf);
    node.properties
        .insert("Size".into(), json!({"$vector3":[2,2,2]}));
    node.local_overrides.insert(
        "CFrame".into(),
        json!({"$cframe":{"position":[10,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}}),
    );
    node.local_overrides
        .insert("Size".into(), json!({"$vector3":[4,2,2]}));
    let world: WorldRef = Rc::new(RefCell::new(world));
    let points = super::mesh_world_points(&world, "mesh", &[json!([1, 0, 0])], false).unwrap();
    assert_eq!(points, vec![[12.0, 0.0, 0.0]]);
}

#[test]
fn legacy_ray_apis_return_hit_part_position_and_normal() -> mlua::Result<()> {
    let lua = mlua::Lua::new();
    let snapshot = json!({"version":1,"sequence":0,"services":{"Workspace":"ws"},"nodes":[
        {"id":"game","class_name":"DataModel","name":"game"},
        {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{},"server_owned":true},
        {"id":"floor","class_name":"Part","name":"Floor","parent":"ws","properties":{
            "CFrame":{"$cframe":{"position":[0,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}},
            "Size":{"$vector3":[100,1,100]},"Material":{"$enum":{"type":"Material","name":"Plastic","value":256}}},"server_owned":true}
    ]});
    let world: WorldRef = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    super::super::install_bindings(&lua, &world)?;
    lua.globals().set("ws", super::world::instance(&lua, &world, "ws")?)?;
    let (part, pos, normal): (mlua::Value, mlua::Value, mlua::Value) = lua
        .load(
            r#"
            local ray = Ray.new(Vector3.new(0, 10, 0), Vector3.new(0, -20, 0))
            return ws:FindPartOnRay(ray)
        "#,
        )
        .eval()?;
    let mlua::Value::UserData(part) = part else {
        panic!("expected a hit part");
    };
    assert_eq!(
        super::world::instance_id(&mlua::Value::UserData(part)).unwrap(),
        "floor"
    );
    let mlua::Value::Vector(pos) = pos else {
        panic!("expected a hit position");
    };
    assert!((pos.y() - 0.5).abs() < 1e-3, "{pos:?}");
    let mlua::Value::Vector(normal) = normal else {
        panic!("expected a hit normal");
    };
    assert!((normal.y() - 1.0).abs() < 1e-3, "{normal:?}");
    Ok(())
}

#[test]
fn a_legacy_ray_longer_than_15000_studs_is_cut_there_without_an_error() -> mlua::Result<()> {
    // Roblox (checked on a server, 6 Dec 2026): FindPartOnRay with a 20000- or
    // 40000-stud direction hits a part whose face is at 14988 studs, misses one
    // at 15008, and a miss reports the ray's full end. MM2 coin farms cast such
    // rays after a long teleport.
    let lua = mlua::Lua::new();
    let snapshot = json!({"version":1,"sequence":0,"services":{"Workspace":"ws"},"nodes":[
        {"id":"game","class_name":"DataModel","name":"game"},
        {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{},"server_owned":true},
        {"id":"near","class_name":"Part","name":"Near","parent":"ws","properties":{
            "CFrame":{"$cframe":{"position":[0,0,-14990],"rotation":[1,0,0,0,1,0,0,0,1]}},
            "Size":{"$vector3":[4,4,4]}},"server_owned":true},
        {"id":"far","class_name":"Part","name":"Far","parent":"ws","properties":{
            "CFrame":{"$cframe":{"position":[50,0,-15010],"rotation":[1,0,0,0,1,0,0,0,1]}},
            "Size":{"$vector3":[4,4,4]}},"server_owned":true}
    ]});
    let world: WorldRef = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    super::super::install_bindings(&lua, &world)?;
    lua.globals().set("ws", super::world::instance(&lua, &world, "ws")?)?;
    let result: String = lua
        .load(
            r#"
            local out = {}
            for _, len in {15500, 20000, 40000} do
                local hit, pos = ws:FindPartOnRay(Ray.new(Vector3.zero, Vector3.new(0, 0, -len)))
                table.insert(out, string.format("%s %.0f", hit and hit.Name or "nil", pos.Z))
                local hit2, pos2 = ws:FindPartOnRayWithIgnoreList(Ray.new(Vector3.new(50, 0, 0), Vector3.new(0, 0, -len)), {})
                table.insert(out, string.format("%s %.0f", hit2 and hit2.Name or "nil", pos2.Z))
            end
            return table.concat(out, ",")
        "#,
        )
        .eval()?;
    assert_eq!(
        result,
        "Near -14988,nil -15500,Near -14988,nil -20000,Near -14988,nil -40000"
    );
    Ok(())
}

fn spatial_test_world(extra_nodes: Vec<serde_json::Value>) -> (mlua::Lua, WorldRef) {
    let mut nodes = vec![
        json!({"id":"game","class_name":"DataModel","name":"game","parent":null}),
        json!({
            "id":"ws",
            "class_name":"Workspace",
            "name":"Workspace",
            "parent":"game",
            "server_owned":true,
            "properties":{
                "CollisionGroups":"Default^0^1\\Ghost^1^2"
            }
        }),
        json!({
            "id":"rs",
            "class_name":"ReplicatedStorage",
            "name":"ReplicatedStorage",
            "parent":"game",
            "server_owned":true,
            "properties":{}
        }),
    ];
    nodes.extend(extra_nodes);
    let snapshot = json!({
        "version":1,
        "sequence":0,
        "services":{"Workspace":"ws","ReplicatedStorage":"rs"},
        "nodes":nodes
    });
    let world: WorldRef = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    let lua = mlua::Lua::new();
    super::super::install_bindings(&lua, &world).unwrap();
    (lua, world)
}

#[test]
fn box_queries_reject_unresolved_property_rotations() -> mlua::Result<()> {
    let (lua, _world) = spatial_test_world(vec![]);
    for selector in [1, 3, 99] {
        let raw = json!({"$cframe":{"position":[0,0,0],"rotation":selector}});
        let frame = crate::rust_host::values::from_json(&lua, &raw)?;
        lua.globals().set("pose", frame)?;
        lua.globals().set("valid", selector == 3)?;
        lua.load(r#"
            assert(pose.Position == Vector3.zero)
            local cast = pcall(function() workspace:Blockcast(pose, Vector3.one, Vector3.yAxis) end)
            local overlap = pcall(function() workspace:GetPartBoundsInBox(pose, Vector3.one) end)
            assert(cast == valid, "Blockcast")
            assert(overlap == valid, "GetPartBoundsInBox")
        "#).exec()?;
    }
    Ok(())
}

#[test]
fn borrowed_ray_parent_matches_full_membership_and_work() -> mlua::Result<()> {
    let mut extra = Vec::new();
    for (id, class, parent) in [
        ("a", "Folder", "ws"), ("b", "Folder", "ws"), ("c", "WorldModel", "ws"),
        ("p", "Part", "a"), ("q", "Part", "a"), ("r", "Part", "b"),
        ("s", "Part", "c"), ("t", "Part", "p"), ("u", "Part", "ws"),
    ] {
        extra.push(json!({"id":id,"class_name":class,"name":id,"parent":parent,"properties":{}}));
    }
    let (_, ctx) = spatial_test_world(extra);
    let w = ctx.borrow();
    for start in [0, 999_996, 999_998, 999_999, 1_000_000] {
        for order in [
            ["p", "q", "a", "u", "t", "r", "s", "q"],
            ["s", "p", "r", "a", "t", "s", "u", "p"],
            ["q", "p", "r", "t", "p", "s", "c", "a"],
        ] {
            let (mut fast, mut full) = (Default::default(), Default::default());
            let (mut left, mut right, mut first) = (start, start, None);
            for id in order {
                let a = super::in_ray_root(&w, id, "ws", &mut first, &mut fast, &mut left);
                let b = super::in_root_fast(&w, id, "ws", &mut full, &mut right);
                assert_eq!(a.map_err(|e| e.to_string()), b.map_err(|e| e.to_string()));
                assert_eq!(left, right);
            }
        }
    }
    Ok(())
}

#[test]
fn spatial_ancestry_checks_deep_paths_cycles_and_work_limits() -> mlua::Result<()> {
    let mut extra = Vec::new();
    for i in 0..32 {
        let parent = if i == 0 { "ws".to_owned() } else { format!("f{}", i - 1) };
        extra.push(json!({
            "id":format!("f{i}"),"class_name":"Folder","name":"Folder","parent":parent,"properties":{}
        }));
    }
    let (_, w) = spatial_test_world(extra);
    let mut known = std::collections::HashMap::new();
    let mut work = 0;
    assert!(super::in_root_fast(&w.borrow(), "f0", "ws", &mut known, &mut work)?);
    assert!(known.is_empty());
    assert_eq!(work, 1);
    assert!(super::in_root_fast(&w.borrow(), "f31", "ws", &mut known, &mut work)?);
    assert_eq!(known.len(), 31);
    assert_eq!(work, 33);
    assert!(super::in_root_fast(&w.borrow(), "f15", "ws", &mut known, &mut work)?);
    assert_eq!(work, 33);
    work = 1_000_000;
    assert!(super::in_root_fast(&w.borrow(), "f31", "ws", &mut known, &mut work).is_err());

    let mut world = w.borrow_mut();
    for parent in ["f1", "f31"] {
        // A malformed graph can cycle after the small inline path is exhausted.
        world.nodes.get_mut("f0").unwrap().parent = Some(parent.to_owned());
        known.clear();
        work = 0;
        let e = super::in_root_fast(&world, "f31", "ws", &mut known, &mut work).unwrap_err();
        assert!(e.to_string().contains("ancestry cycle"));
        assert!(known.is_empty());
    }
    world.nodes.get_mut("f0").unwrap().parent = Some("ws".into());
    world.nodes.get_mut("f2").unwrap().destroyed = true;
    assert!(!super::in_root_fast(&world, "f31", "ws", &mut known, &mut work)?);
    Ok(())
}

#[test]
fn query_groups_follow_edits_and_do_not_shadow_other_roots() -> mlua::Result<()> {
    let (_lua, w) = spatial_test_world(vec![json!({
        "id":"other","class_name":"WorldModel","name":"Other","parent":"ws",
        "properties":{"CollisionGroups":"Default^0^4"}
    })]);
    let get = |root| super::query_groups(&w.borrow(), root);
    let change = |data| super::world::set_engine_property(&w, "ws", "CollisionGroups", data, None);
    let first = get("ws")?;
    assert!(Rc::ptr_eq(&first, &get("ws")?));
    assert_eq!(first.rows[0].mask, 1);
    assert_eq!(get("other")?.rows[0].mask, 4);
    assert!(Rc::ptr_eq(&first, &get("ws")?));

    change(json!("Default^0^7"))?;
    let next = get("ws")?;
    assert_eq!(next.rows[0].mask, 7);
    assert_eq!(first.rows[0].mask, 1);
    assert!(Rc::ptr_eq(&next, &get("ws")?));
    assert_eq!(get("other")?.rows[0].mask, 4);
    change(json!({"invalid":true}))?;
    assert!(get("ws").is_err());
    let mut full = String::from("Default^0^-1");
    for id in 1..32 {
        full.push_str(&format!("\\Group{id}^{id}^-1"));
    }
    change(json!(full))?;
    assert_eq!(get("ws")?.rows.len(), 32);
    assert!(get("ws")?.collidable("Default", "Group31"));
    change(json!(format!("{full}\\Extra^0^1")))?;
    assert!(get("ws").err().unwrap().to_string().contains("invalid collision group count"));
    change(json!("Default^0^2"))?;
    assert_eq!(get("ws")?.rows[0].mask, 2);
    change(json!(format!("Default^0^1\\{}^1^2", "x".repeat(4097))))?;
    assert!(!Rc::ptr_eq(&get("ws")?, &get("ws")?));
    Ok(())
}

#[test]
fn projected_camera_and_casts_accept_a_locally_completed_pose() -> mlua::Result<()> {
    use crate::{engine_world_projection::ProjectionContext, engine_world_view::SharedWorldView};
    use rove_client_core::{schema::Schema, world::WorldStore};
    let schema = Schema { version: 3, flags: 0, enums: vec![], classes: vec![], properties: vec![], events: vec![],
        strings: vec![], names: vec![], lr_types: vec![], parent_property_id: 0, decoded_bytes: 0 };
    let size = json!({"$vector3":[2,2,2]});
    let frame = json!({"$cframe":{"position":[0,0,-6],"rotation":[1,0,0,0,1,0,0,0,1]}});
    for (received, initial, missing, value) in [("Size", &size, "CFrame", &frame), ("CFrame", &frame, "Size", &size)] {
        let store = WorldStore::from_snapshot(&json!({"version":1,"sequence":1,"nodes":[
            {"id":"game","class_name":"DataModel","name":"game"},
            {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game"},
            {"id":"p","class_name":"Part","name":"P","parent":"ws","server_owned":true,
             "properties":{(received):initial,"Shape":1,"CanCollide":true,"CanQuery":true,"Transparency":0}}
        ]})).unwrap();
        let view = SharedWorldView::projected(store.view(), ProjectionContext::new(&schema, Default::default()).unwrap());
        let w = Rc::new(RefCell::new(World::from_snapshot(&json!({"version":1,"sequence":1,
            "services":{"Workspace":"ws"},"nodes":[]}), Some(&view)).unwrap()));
        let lua = mlua::Lua::new();
        super::super::install_bindings(&lua, &w)?;
        lua.globals().set("ws", super::world::instance(&lua, &w, "ws")?)?;
        lua.load(r#"
            cam=Instance.new("Camera",ws)
            cam.CFrame=CFrame.new()
            d=Vector3.new(0,0,-12)
            assert(#cam:GetPartsObscuringTarget({d},{})==0)
        "#).exec()?;
        super::world::set_engine_property(&w, "p", missing, value.clone(), None)?;
        lua.load(r#"
            assert(cam:GetPartsObscuringTarget({d},{})[1]==ws.P)
            assert(ws:Raycast(Vector3.zero,d).Instance==ws.P)
        "#).exec()?;
    }
    Ok(())
}

#[test]
fn public_casts_skip_partial_parts_until_their_geometry_arrives() -> mlua::Result<()> {
    let (lua, w) = spatial_test_world(vec![json!({
        "id":"near","class_name":"Part","name":"Near","parent":"ws",
        "server_owned":true,"properties":{"Shape":1,"CanQuery":true,"CanCollide":true,"Material":256}
    })]);
    lua.globals().set("ws", super::world::instance(&lua, &w, "ws")?)?;
    lua.load(r#"
        local far=Instance.new("Part",ws)
        far.Size=Vector3.new(4,4,4)
        far.CFrame=CFrame.new(0,0,-14)
        function check(ready)
            local target=if ready then ws.Near else far
            local d=Vector3.new(0,0,-20)
            assert(ws:Raycast(Vector3.zero,d).Instance==target)
            assert(ws:FindPartOnRay(Ray.new(Vector3.zero,d))==target)
            assert(ws:Spherecast(Vector3.zero,.5,d).Instance==target)
            assert(ws:Blockcast(CFrame.new(),Vector3.one,d).Instance==target)
            local n=if ready then 2 else 1
            assert(#ws:GetPartBoundsInBox(CFrame.new(0,0,-10),Vector3.new(8,8,20))==n)
            assert(#ws:GetPartBoundsInRadius(Vector3.new(0,0,-10),10)==n)
            far.CFrame=CFrame.new(0,0,-6)
            assert(#ws:GetPartsInPart(far)==n-1)
            assert(ws:ArePartsTouchingOthers({far},0)==ready)
            far.CFrame=CFrame.new(0,0,-14)
        end
        check(false)
    "#).exec()?;
    for (seq, fields) in [
        (1, json!({"CFrame":{"$cframe":{"position":[0,0,-6],"rotation_id":2}}})),
        (2, json!({"Size":{"$vector3":[2,2,2]}})),
    ] {
        w.borrow_mut().apply_delta(&json!({"version":1,"delta":true,"sequence":seq,"actions":[
            {"kind":"set","sequence":seq,"id":"near","fields":fields}
        ]}), None).unwrap();
        lua.load(format!("check({})", seq == 2)).exec()?;
    }
    Ok(())
}

#[test]
fn raycast_rechecks_local_solid_and_query_flags_after_pose_edits() -> mlua::Result<()> {
    let (lua, w) = spatial_test_world(vec![]);
    lua.globals().set("ws", super::world::instance(&lua, &w, "ws")?)?;
    lua.load(r#"
        local a = Instance.new("Part", ws)
        local b = Instance.new("Part", ws)
        a.Size, b.Size = Vector3.new(4,4,4), Vector3.new(4,4,4)
        a.Material, b.Material = Enum.Material.Wood, Enum.Material.Metal
        a.CFrame, b.CFrame = CFrame.new(0,0,-6), CFrame.new(0,0,-12)
        local opt = RaycastParams.new()
        local function check(id, collide)
            opt.RespectCanCollide = collide
            local hit = ws:Raycast(Vector3.zero, Vector3.new(0,0,-20), opt)
            assert(hit and hit.Instance == id and hit.Material == id.Material)
            if not collide then
                local legacy, _, _, material = ws:FindPartOnRay(Ray.new(Vector3.zero, Vector3.new(0,0,-20)))
                assert(legacy == id and material == hit.Material)
            end
        end
        check(a, false)
        a.CanCollide = false
        check(a, false)
        check(b, true)
        a.CanQuery = false
        a.Position = Vector3.new(0,0,-5)
        check(b, false)
        a.CanQuery = true
        a.CanCollide = true
        a.Material = Enum.Material.Glass
        check(a, true)
        check(a, false)
        a.Position = Vector3.new(0,0,-18)
        check(b, false)
    "#).exec()
}

#[test]
fn raycast_group_changes_apply_to_the_very_next_query() -> mlua::Result<()> {
    let (lua, w) = spatial_test_world(vec![]);
    lua.globals().set("ws", super::world::instance(&lua, &w, "ws")?)?;
    lua.load(r#"
        local container = Instance.new("Folder", ws)
        local p = Instance.new("Part", container)
        p.Size = Vector3.new(4, 4, 4)
        p.Anchored = true
        p.CFrame = CFrame.new(0, 0, -10)
        p.CollisionGroup = "Ghost"
        local ray = Ray.new(Vector3.zero, Vector3.new(0, 0, -20))
        function check(hit)
            local first = ws:Raycast(ray.Origin, ray.Direction)
            assert((first and first.Instance) == hit)
            local found, pt, normal, material = ws:FindPartOnRayWithIgnoreList(ray, {})
            assert(found == hit)
            assert(material == (if hit then Enum.Material.Plastic else Enum.Material.Air))
            assert(not ws:FindPartOnRayWithIgnoreList(ray, {container}))
        end
        target = p
        check(nil)
    "#).exec()?;
    super::world::set_engine_property(&w, "ws", "CollisionGroups", json!("Default^0^3\\Ghost^1^3"), None)?;
    lua.load("check(target)").exec()?;
    super::world::set_engine_property(&w, "ws", "CollisionGroups", json!("Default^0^1\\Ghost^1^2"), None)?;
    lua.load("check(nil)").exec()?;
    Ok(())
}

#[test]
fn blockcast_sweeps_oriented_boxes_against_primitives_meshes_and_terrain() -> mlua::Result<()> {
    let cube_vertices = [
        [-1.0, -1.0, -1.0],
        [1.0, -1.0, -1.0],
        [1.0, 1.0, -1.0],
        [-1.0, 1.0, -1.0],
        [-1.0, -1.0, 1.0],
        [1.0, -1.0, 1.0],
        [1.0, 1.0, 1.0],
        [-1.0, 1.0, 1.0],
    ]
    .map(|v| [20.0 + v[0] * 2.0, v[1] * 2.0, v[2] * 2.0])
    .to_vec();
    let cube_faces = vec![
        [0, 2, 1],
        [0, 3, 2],
        [4, 5, 6],
        [4, 6, 7],
        [0, 1, 5],
        [0, 5, 4],
        [3, 7, 6],
        [3, 6, 2],
        [0, 4, 7],
        [0, 7, 3],
        [1, 2, 6],
        [1, 6, 5],
    ];
    let (lua, _world) = spatial_test_world(vec![
        json!({
            "id":"mesh",
            "class_name":"MeshPart",
            "name":"MeshWall",
            "parent":"ws",
            "server_owned":true,
            "properties":{
                "CFrame":{"$cframe":{"position":[20,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}},
                "Size":{"$vector3":[4,4,4]},
                "Material":{"$enum":{"type":"Material","name":"Metal","value":1088}},
                "CanCollide":true,
                "CanQuery":true,
                "Anchored":true,
                "CollisionGeometry":{"kind":"triangle_mesh","vertices":cube_vertices,"triangles":cube_faces}
            }
        }),
        json!({
            "id":"terrain",
            "class_name":"Terrain",
            "name":"Terrain",
            "parent":"ws",
            "server_owned":true,
            "properties":{
                "CollisionGeometry":{
                    "kind":"voxel_grid",
                    "origin":[30,-2,-2],
                    "cell_size":[2,4,4],
                    "dimensions":[2,1,1],
                    "occupancy":[true,true],
                    "materials":[2048,256]
                }
            }
        }),
    ]);

    let ok: bool = lua
        .load(
            r#"
            local function near(a, b, eps)
                assert(math.abs(a - b) < (eps or 1e-4), tostring(a) .. " ~= " .. tostring(b))
            end

            local box = Instance.new("Part", workspace)
            box.Anchored = true
            box.Size = Vector3.new(2, 6, 6)
            box.CFrame = CFrame.new(10, 0, 0)
            box.Material = Enum.Material.Concrete

            -- Axis-aligned OBB sweep
            local hit = workspace:Blockcast(CFrame.new(0, 0, 0), Vector3.new(2, 2, 2), Vector3.new(15, 0, 0))
            assert(hit ~= nil and typeof(hit) == "RaycastResult")
            assert(hit.Instance == box)
            near(hit.Distance, 8.0)
            near(hit.Position.X, 9.0)
            near(hit.Normal.X, -1.0)
            assert(hit.Material == Enum.Material.Concrete)

            -- 45-degree rotated OBB sweep extends further along X by sqrt(2)*half
            local angle = math.pi / 4
            local rotHit = workspace:Blockcast(
                CFrame.Angles(0, 0, angle),
                Vector3.new(4, 2, 2),
                Vector3.new(15, 0, 0)
            )
            assert(rotHit ~= nil and rotHit.Instance == box)
            local expectedRot = 9.0 - (2.0 * math.cos(angle) + 1.0 * math.sin(angle))
            near(rotHit.Distance, expectedRot, 1e-4)
            near(rotHit.Normal.X, -1.0, 1e-4)

            -- Zero-length direction and miss return nil
            assert(workspace:Blockcast(CFrame.new(0, 0, 0), Vector3.new(2, 2, 2), Vector3.zero) == nil)
            assert(workspace:Blockcast(CFrame.new(0, 0, 0), Vector3.new(2, 2, 2), Vector3.new(-10, 0, 0)) == nil)

            -- Initial overlap with box is ignored, continuing on to hit MeshWall at x=18 (center 20, half 2)
            local pastBox = workspace:Blockcast(CFrame.new(10, 0, 0), Vector3.new(2, 2, 2), Vector3.new(20, 0, 0))
            assert(pastBox ~= nil and pastBox.Instance == workspace.MeshWall)
            near(pastBox.Distance, 7.0)
            assert(pastBox.Material == Enum.Material.Metal)

            -- Starting inside closed MeshWall ignores its exit faces and hits Terrain water at x=30 (or solid at x=32 with IgnoreWater)
            local waterHit = workspace:Blockcast(CFrame.new(20, 0, 0), Vector3.new(2, 2, 2), Vector3.new(20, 0, 0))
            assert(waterHit ~= nil and waterHit.Instance == workspace.Terrain)
            near(waterHit.Distance, 9.0)
            assert(waterHit.Material == Enum.Material.Water)

            local ignoreWater = RaycastParams.new()
            ignoreWater.IgnoreWater = true
            local solidHit = workspace:Blockcast(CFrame.new(20, 0, 0), Vector3.new(2, 2, 2), Vector3.new(20, 0, 0), ignoreWater)
            assert(solidHit ~= nil and solidHit.Instance == workspace.Terrain)
            near(solidHit.Distance, 11.0)
            assert(solidHit.Material == Enum.Material.Plastic)

            -- Argument validation
            assert(not pcall(function() workspace:Blockcast(Vector3.zero, Vector3.one, Vector3.xAxis) end))
            -- Roblox (checked): a negative size is no error, the cast just finds nothing.
            assert(workspace:Blockcast(CFrame.identity, Vector3.new(-1, 2, 2), Vector3.xAxis) == nil)
            assert(not pcall(function() workspace:Blockcast(CFrame.identity, Vector3.new(513, 2, 2), Vector3.xAxis) end))
            assert(not pcall(function() workspace:Blockcast(CFrame.identity, Vector3.one, Vector3.new(1025, 0, 0)) end))
            assert(not pcall(function() workspace:Blockcast(CFrame.identity, Vector3.one, Vector3.xAxis, OverlapParams.new()) end))
            return true
        "#,
        )
        .eval()?;
    assert!(ok);
    Ok(())
}

#[test]
fn triangle_validation_distinguishes_small_faces_from_collapsed_edges() {
    let face = json!([0, 1, 2]);
    for s in [1e-9, 1., 1e9] {
        let scale = [s; 3];
        for end in [[0.; 3], [2., 4., 6.], [1., 2., 3.]] {
            let vertices = [[0.; 3], [1., 2., 3.], end];
            assert!(super::part_queries::checked_triangle(&vertices, &face, scale).is_err());
        }
        let vertices = [[0.; 3], [1., 2., 3.], [2., 4., 6.001]];
        assert!(super::part_queries::checked_triangle(&vertices, &face, scale).is_ok());
    }
}

#[test]
fn primitive_rays_and_camera_agree_at_oblique_endpoints() -> mlua::Result<()> {
    let (lua, _) = spatial_test_world(vec![]);
    lua.load(r#"
        local p = Instance.new("Part", workspace)
        local cam = Instance.new("Camera", workspace)
        local v = Vector3.new
        p.Anchored = true
        for _,shape in {Enum.PartType.Block, Enum.PartType.Wedge, Enum.PartType.CornerWedge,
                        Enum.PartType.Ball, Enum.PartType.Cylinder} do
            p.Shape = shape
            p.Size = v(2,2,2)
            local sign = if shape == Enum.PartType.CornerWedge then -1 else 1
            for i=1,96 do
                local target = v(if sign < 0 and i%2 == 0 then .5 else 0,0,sign)
                local delta = v(i%13+1,i%17+1,(i+12)*sign)
                local origin = target+delta
                local hit = workspace:Raycast(origin,-delta)
                assert(hit and hit.Instance == p, tostring(shape).." endpoint "..i)
                assert((hit.Position-target).Magnitude < .00001)
                assert(hit.Normal:Dot(delta) > 0)
                if sign > 0 or i%2 == 0 then assert(hit.Normal:Dot(target) > .999) end
                local short = -delta * .999999
                assert(workspace:Raycast(origin,short) == nil)
                cam.CFrame = CFrame.new(origin)
                assert(cam:GetPartsObscuringTarget({target},{})[1] == p, tostring(shape).." camera "..i)
                assert(#cam:GetPartsObscuringTarget({origin+short},{}) == 0)
            end
        end
    "#).exec()
}

#[test]
fn mesh_numeric_material_hits_are_canonical_and_keep_cast_time_values() -> mlua::Result<()> {
    let (vertices, faces) = mesh_box([0.;3], 1., 0, false);
    let mut panel = mesh_part("panel", "panel", &vertices, &faces);
    panel["properties"]["CollisionGeometry"]["material"] = json!(1280);
    for fidelity in [0, 1, 2, 3] {
        panel["properties"]["CollisionFidelity"] = json!({"$enum":{"type":"CollisionFidelity","value":fidelity}});
        let (lua, _) = spatial_test_world(vec![panel.clone()]);
        lua.load(r#"
        local origin, delta = Vector3.new(0,0,6), Vector3.new(0,0,-12)
        local function check(material)
            local ray = workspace:Raycast(origin,delta)
            local sphere = workspace:Spherecast(origin,.5,delta)
            local _,_,_,legacy = workspace:FindPartOnRay(Ray.new(origin,delta))
            assert(typeof(ray.Material) == "EnumItem", typeof(ray.Material))
            assert(rawequal(ray.Material,material), tostring(workspace.panel.CollisionFidelity).." "..tostring(ray.Material))
            assert(rawequal(sphere.Material,material))
            assert(rawequal(legacy,material))
            return ray, sphere
        end
        local ray, sphere = check(Enum.Material.Grass)
        workspace.panel.Material = Enum.Material.Wood
        check(Enum.Material.Wood)
        workspace.panel:Destroy()
        assert(ray.Material == Enum.Material.Grass and sphere.Material == Enum.Material.Grass)
        "#).exec()?;
    }
    Ok(())
}

#[test]
fn mesh_rays_keep_exact_endpoint_hits_but_not_short_segments() -> mlua::Result<()> {
    let (vertices, faces) = mesh_box([0.,0.,-1.], 1., 0, false);
    for triangles in [&faces[2..4], &faces[..]] {
        let (lua, _) = spatial_test_world(vec![mesh_part("panel", "panel", &vertices, triangles)]);
        lua.load(r#"
            local cam = Instance.new("Camera", workspace)
            local target = Vector3.new(.25,-.125,0)
            for i=1,128 do
                local delta = Vector3.new(i%13+1,i%17+1,i)
                local origin = target + delta
                local hit = workspace:Raycast(origin, -delta)
                assert(hit and hit.Instance == workspace.panel, "endpoint "..i)
                assert((hit.Position-target).Magnitude < .00001)
                local short = -delta * .999999
                assert(workspace:Raycast(origin, short) == nil, "short "..i)
                cam.CFrame = CFrame.new(origin)
                assert(cam:GetPartsObscuringTarget({target},{})[1] == workspace.panel, "camera "..i)
                assert(#cam:GetPartsObscuringTarget({origin+short},{}) == 0)
            end
        "#).exec()?;
    }
    Ok(())
}

#[test]
fn raycast_and_camera_do_not_fall_through_shared_triangle_edges() -> mlua::Result<()> {
    let vertices = [[-1.,-1.,0.], [1.,-1.,0.], [1.,1.,0.], [-1.,1.,0.]];
    for faces in [[[0,1,2], [0,2,3]], [[2,1,0], [0,2,3]]] {
        let (lua, _) = spatial_test_world(vec![mesh_part("panel", "panel", &vertices, &faces)]);
        lua.load(r#"
            local cam = Instance.new("Camera", workspace)
            local v = Vector3.new
            local origins = {v(1,2,30), v(7,3,11), v(-3,9,-2), v(10,10,1)}
            for i=1,128 do origins[#origins+1] = v(i%13+1,i%17+1,i) end
            for _,o in origins do
                for _,k in {0,.5,-.25,.875} do
                    local center = v(k,k,0)
                    local hit = workspace:Raycast(center+o, -2*o)
                    assert(hit and hit.Instance == workspace.panel, tostring(o).." seam "..k)
                    assert((hit.Position-center).Magnitude < .00001)
                    assert(hit.Normal:Dot(o) > 0)
                    cam.CFrame = CFrame.new(center+o)
                    cam.Focus = CFrame.new(center-o)
                    assert(cam:GetPartsObscuringTarget({center-o}, {})[1] == workspace.panel)
                    assert(math.abs(cam:GetLargestCutoffDistance({}) - o.Magnitude) < .00001)
                end
            end
            assert(workspace:Raycast(v(1.00001,0,1),v(0,0,-2)) == nil)
            assert(workspace:Raycast(v(-2,0,0),v(4,0,0)) == nil)
        "#).exec()?;
    }
    Ok(())
}

#[test]
fn raycast_and_camera_keep_small_mesh_faces_after_resize() -> mlua::Result<()> {
    let vertices = [[-0.0001,-0.0001,0.], [0.0001,-0.0001,0.], [0.,0.0001,0.]];
    for normalized in [true, false] {
        let mut panel = mesh_part("panel", "panel", &vertices, &[[0,1,2]]);
        panel["properties"]["CollisionGeometry"]["local_scaled"] = json!(normalized);
        panel["properties"]["Size"] = json!({"$vector3":[1,1,1]});
        let (lua, _) = spatial_test_world(vec![panel]);
        lua.load(r#"
            local panel = workspace.panel
            local cam = Instance.new("Camera", workspace)
            local v = Vector3.new
            for _,s in {1, .001, 3} do
                panel.Size = v(s,s,s)
                for _,side in {-1,1} do
                    local origin = v(0,0,side)
                    local hit = workspace:Raycast(origin, -2*origin)
                    assert(hit and hit.Instance == panel, "missing face "..s)
                    assert(math.abs(hit.Distance - 1) < .00001)
                    assert(hit.Position.Magnitude < .00001 and hit.Normal:Dot(origin) > .999)
                    cam.CFrame = CFrame.new(origin)
                    cam.Focus = CFrame.new(-origin)
                    assert(cam:GetPartsObscuringTarget({-origin}, {})[1] == panel)
                    assert(math.abs(cam:GetLargestCutoffDistance({}) - 1) < .00001)
                    assert(workspace:Raycast(origin + v(.0002*s,0,0), -2*origin) == nil)
                end
            end
        "#).exec()?;
    }
    Ok(())
}

#[test]
fn shapecast_mesh_overrides_use_requested_size_without_mutating_source() -> mlua::Result<()> {
    let (mut vertices, mut faces) = mesh_box([0.; 3], 0.5, 0, false);
    // A small detail is valid at receipt scale but has area below the
    // triangle threshold at the temporary, pre-override part size.
    let i = vertices.len();
    vertices.extend([[0.,0.,0.], [0.0001,0.,0.], [0.,0.0001,0.]]);
    faces.push([i,i+1,i+2]);
    for normalized in [true, false] {
        let mut probe = mesh_part("probe", "probe", &vertices, &faces);
        probe["properties"]["CollisionGeometry"]["local_scaled"] = json!(normalized);
        probe["properties"]["Size"] = json!({"$vector3":[1,1,1]});
        let (lua, _) = spatial_test_world(vec![probe]);
        lua.load(r#"
        local v, cf = Vector3.new, CFrame.new
        local probe = workspace.probe
        local wall = Instance.new("Part", workspace)
        wall.Anchored = true
        wall.Size = v(2,10,10)
        wall.CFrame = cf(9,0,0)
        probe.CFrame = cf(4,0,0)
        local start = cf(0,0,0)*CFrame.Angles(0,math.pi/2,0)
        for _,original in {probe.Size,v(4,4,4),v(.001,.001,.001)} do
            if original ~= probe.Size then probe.Size = original end
            local saved = probe.Size
            for _,size in {v(2,4,6), v(0,4,6), v(0,0,6), v(0,0,0)} do
                local hit = workspace:Shapecast(probe,v(12,0,0),nil,start,size)
                assert(hit and hit.Instance == wall, tostring(size))
                assert(math.abs(hit.Distance-(8-size.Z/2)) < .001, tostring(hit.Distance))
                assert(probe.Position == v(4,0,0) and probe.Size == saved)
            end
        end
        "#).exec()?;
    }
    Ok(())
}

#[test]
fn shapecast_handles_empty_terrain_before_and_after_edits() -> mlua::Result<()> {
    let (lua, _) = spatial_test_world(vec![json!({
        "id":"terrain","class_name":"Terrain","name":"Terrain","parent":"ws","properties":{}
    })]);
    lua.load(r#"
        local v, cf = Vector3.new, CFrame.new
        local terrain = workspace.Terrain
        local probe = Instance.new("Part", workspace)
        probe.Anchored = true
        probe.Size = v(2,2,2)
        probe.CFrame = cf(2,12,2)
        local d = v(0,-20,0)
        local params = RaycastParams.new()
        params.Margin = .5
        local function cast() return workspace:Shapecast(probe, d, params) end
        assert(cast() == nil)
        local floor = Instance.new("Part", workspace)
        floor.Anchored = true
        floor.Size = v(8,2,8)
        floor.CFrame = cf(2,-3,2)
        assert(cast().Instance == floor)
        terrain:FillBlock(cf(2,2,2), v(4,4,4), Enum.Material.Rock)
        for _,g in {1, 0, -.5, -1} do
            params.SizeGradient = g
            local hit = cast()
            assert(hit.Instance == terrain and hit.Material == Enum.Material.Rock)
            assert(math.abs(hit.Distance - 6.5/(1 + g/20)) < .001, tostring(hit.Distance))
            local block = workspace:Blockcast(probe.CFrame, probe.Size, d, params)
            assert(math.abs(block.Distance - hit.Distance) < .001)
        end
        terrain:Clear()
        assert(cast().Instance == floor)
        floor:Destroy()
        assert(cast() == nil)
    "#).exec()
}

#[test]
fn long_margin_rays_keep_ray_distance_limits_and_filtering() -> mlua::Result<()> {
    let (lua, _ctx) = spatial_test_world(vec![]);
    lua.load(r#"
        local function target(x)
            local part = Instance.new("Part", workspace)
            part.Anchored = true
            part.Size = Vector3.new(2, 2, 2)
            part.Position = Vector3.new(x, 1.6, 0)
            return part
        end
        local near, far = target(14990), target(15010)
        local params = RaycastParams.new()
        params.Margin = 1
        local function cast(length)
            return workspace:Raycast(Vector3.zero, Vector3.new(length, 0, 0), params)
        end
        assert(cast(14000) == nil)
        for _, length in {15000, 20000, 40000} do
            local hit = cast(length)
            assert(hit and hit.Instance == near)
            assert(math.abs(hit.Distance - 14988.2) < 0.01, hit.Distance)
        end
        params.ExcludeInstances = {near}
        assert(cast(40000) == nil)
        far.Position = Vector3.new(3000, 4000, 0)
        local hit = workspace:Raycast(Vector3.zero, Vector3.new(12000, 16000, 0), params)
        assert(hit and hit.Instance == far and math.abs(hit.Distance - 4997.6) < 0.1)
        assert(not pcall(function()
            workspace:Spherecast(Vector3.zero, 1, Vector3.new(1025, 0, 0), params)
        end))
    "#).exec()
}

#[test]
fn raycast_margin_sweeps_a_sphere_and_preserves_filtering() -> mlua::Result<()> {
    let (lua, _) = spatial_test_world(vec![]);
    lua.load(r#"
        local v = Vector3.new
        local p = Instance.new("Part", workspace)
        p.Anchored = true
        p.Size = v(2,2,2)
        p.Position = v(6,0,0)
        local o, d = v(0,1.6,0), v(10,0,0)
        local params = RaycastParams.new()
        assert(workspace:Raycast(o,d,params) == nil)
        params.Margin = 1
        local hit = workspace:Raycast(o,d,params)
        local ref = workspace:Spherecast(o,1,d)
        assert(hit.Instance == p and math.abs(hit.Distance - 4.2) < .001)
        assert((hit.Position-ref.Position).Magnitude < .001)
        assert((hit.Normal-ref.Normal).Magnitude < .001)
        params.SizeGradient = 1
        assert(math.abs(workspace:Raycast(o,d,params).Distance - hit.Distance) < .001)
        assert(params.Margin == 1 and params.SizeGradient == 1)
        params.FilterDescendantsInstances = {p}
        assert(workspace:Raycast(o,d,params) == nil)
        params.FilterDescendantsInstances = {}
        assert(workspace:Raycast(p.Position,d,params) == nil)
        assert(workspace:Raycast(o,v(0,0,0),params) == nil)
        params.Margin = 257
        assert(not pcall(function() workspace:Raycast(o,d,params) end))
    "#).exec()
}

#[test]
fn spherecast_gradient_scales_combined_radius_and_margin() -> mlua::Result<()> {
    let (lua, _) = spatial_test_world(vec![]);
    lua.load(r#"
        local v = Vector3.new
        local p = Instance.new("Part", workspace)
        p.Anchored = true
        p.Size = v(2,8,8)
        p.Position = v(8,0,0)
        local params = RaycastParams.new()
        params.Margin = 1
        for _,g in {1, 0, -.5, -1} do
            params.SizeGradient = g
            local h = workspace:Spherecast(v(0,0,0),1,v(10,0,0),params)
            assert(math.abs(h.Distance - 5/(1+.2*g)) < .001, tostring(h.Distance))
            assert(math.abs(h.Position.X-7)<.001)
        end
        params.SizeGradient = 1
        assert(not pcall(function() workspace:Spherecast(v(0,0,0),127.5,v(10,0,0),params) end))
    "#).exec()
}

#[test]
fn spherecast_supports_zero_and_positive_radii_oblique_contacts_and_terrain() -> mlua::Result<()> {
    let (lua, _world) = spatial_test_world(vec![json!({
        "id":"terrain",
        "class_name":"Terrain",
        "name":"Terrain",
        "parent":"ws",
        "server_owned":true,
        "properties":{
            "CollisionGeometry":{
                "kind":"voxel_grid",
                "origin":[20,-2,-2],
                "cell_size":[2,4,4],
                "dimensions":[2,1,1],
                "occupancy":[true,true],
                "materials":[2048,1280]
            }
        }
    })]);

    let ok: bool = lua
        .load(
            r#"
            local function near(a, b, eps)
                assert(math.abs(a - b) < (eps or 1e-4), tostring(a) .. " ~= " .. tostring(b))
            end

            local wall = Instance.new("Part", workspace)
            wall.Anchored = true
            wall.Size = Vector3.new(2, 8, 8)
            wall.CFrame = CFrame.new(10, 0, 0)
            wall.Material = Enum.Material.Glass

            -- Zero radius (radius == 0) is valid and acts as an exact point sweep with true surface normal
            local zeroHit = workspace:Spherecast(Vector3.new(0, 1.5, -1.0), 0, Vector3.new(15, 0, 0))
            assert(zeroHit ~= nil and zeroHit.Instance == wall)
            near(zeroHit.Distance, 9.0)
            near(zeroHit.Position.X, 9.0)
            near(zeroHit.Position.Y, 1.5)
            near(zeroHit.Position.Z, -1.0)
            near(zeroHit.Normal.X, -1.0)
            near(zeroHit.Normal.Y, 0.0)
            assert(zeroHit.Material == Enum.Material.Glass)

            -- Positive radius hits earlier by radius along normal
            local sphereHit = workspace:Spherecast(Vector3.new(0, 0, 0), 1.5, Vector3.new(15, 0, 0))
            assert(sphereHit ~= nil and sphereHit.Instance == wall)
            near(sphereHit.Distance, 7.5)
            near(sphereHit.Position.X, 9.0)
            near(sphereHit.Normal.X, -1.0)

            -- Oblique sphere-vs-sphere contact matches analytical quadratic distance
            wall:Destroy()
            local ball = Instance.new("Part", workspace)
            ball.Anchored = true
            ball.Shape = Enum.PartType.Ball
            ball.Size = Vector3.new(4, 4, 4) -- radius 2
            ball.CFrame = CFrame.new(10, 1.8, 0)
            -- Moving sphere radius 1 along +X from origin: (t - 10)^2 + 1.8^2 = (1 + 2)^2 = 9
            local expected = 10.0 - math.sqrt(9.0 - 1.8 * 1.8)
            local oblique = workspace:Spherecast(Vector3.zero, 1.0, Vector3.new(15, 0, 0))
            assert(oblique ~= nil and oblique.Instance == ball)
            near(oblique.Distance, expected, 1e-4)
            near(oblique.Normal.Magnitude, 1.0, 1e-4)

            -- Initial overlap is skipped; Terrain water vs IgnoreWater works
            local p = RaycastParams.new()
            p.FilterType = Enum.RaycastFilterType.Exclude
            p.FilterDescendantsInstances = {ball}
            local wHit = workspace:Spherecast(Vector3.new(15, 0, 0), 1.0, Vector3.new(15, 0, 0), p)
            assert(wHit ~= nil and wHit.Instance == workspace.Terrain)
            near(wHit.Distance, 4.0)
            assert(wHit.Material == Enum.Material.Water)

            p.IgnoreWater = true
            local sHit = workspace:Spherecast(Vector3.new(15, 0, 0), 1.0, Vector3.new(15, 0, 0), p)
            assert(sHit ~= nil and sHit.Instance == workspace.Terrain)
            near(sHit.Distance, 6.0)

            -- Validation rejects negative, NaN, infinite, >256 radii and wrong param types
            assert(not pcall(function() workspace:Spherecast(Vector3.zero, -0.001, Vector3.xAxis) end))
            assert(not pcall(function() workspace:Spherecast(Vector3.zero, 256.1, Vector3.xAxis) end))
            assert(not pcall(function() workspace:Spherecast(Vector3.zero, 0/0, Vector3.xAxis) end))
            assert(not pcall(function() workspace:Spherecast(Vector3.zero, math.huge, Vector3.xAxis) end))
            assert(pcall(function() workspace:Spherecast(Vector3.zero, "1", Vector3.xAxis) end)) -- "1" casts to 1 (checked)
            assert(not pcall(function() workspace:Spherecast(Vector3.zero, 1, Vector3.xAxis, OverlapParams.new()) end))
            return true
        "#,
        )
        .eval()?;
    assert!(ok);
    Ok(())
}

#[test]
fn curved_part_queries_use_round_collision_dimensions() -> mlua::Result<()> {
    let (lua, _world) = spatial_test_world(vec![]);
    lua.load(r#"
        local p = Instance.new("Part", workspace)
        p.Anchored = true
        local probe = Instance.new("Part", workspace)
        probe.Anchored = true
        probe.Size = Vector3.one * .2
        for _, shape in {Enum.PartType.Ball, Enum.PartType.Cylinder} do
            p.Shape = shape
            p.Size = Vector3.new(6, 4, 5)
            for _, cf in {CFrame.identity, CFrame.new(3,4,5)*CFrame.Angles(.3,.4,.1)} do
                p.CFrame = cf
                probe.Position = cf:PointToWorldSpace(Vector3.new(0,0,2.3))
                assert(#workspace:GetPartsInPart(probe) == 0, "false overlap")
                probe.Position = cf:PointToWorldSpace(Vector3.new(0,0,1.95))
                assert(#workspace:GetPartsInPart(probe) == 1, "missing overlap")
                probe.Position = Vector3.new(100,100,100)
                local from = cf:PointToWorldSpace(Vector3.new(0,0,6))
                local dir = cf.LookVector * 12
                local hit = workspace:Raycast(from, dir)
                assert(hit and math.abs(hit.Distance - 4) < .001, "ray distance")
                assert((p:GetClosestPointOnSurface(from) - hit.Position).Magnitude < .001)
                local sweep = workspace:Spherecast(from, .5, dir)
                assert(sweep and math.abs(sweep.Distance - 3.5) < .002, "sweep distance")
                local top = cf:PointToWorldSpace(Vector3.new(2.4,6,0))
                local down = workspace:Raycast(top, -cf.UpVector * 12)
                assert((down ~= nil) == (shape == Enum.PartType.Cylinder))
            end
        end
    "#).exec()
}

#[test]
fn long_rays_keep_scaled_curved_surfaces_and_misses_distinct() {
    for shape in [0, 2] {
        let half = [4., 2., 1.];
        let dir = [0., 0., 2.];
        assert_eq!(ray_primitive([0., 2.01, -1e9], dir, half, shape, 1e9), None);
        let hit = ray_primitive([0., 0., -1e9], dir, half, shape, 1e9).unwrap();
        assert_eq!(hit, ((1e9 - 1.) / 2., [0., 0., -1.]));
    }
}

#[test]
fn raycast_skips_the_part_it_starts_inside() -> mlua::Result<()> {
    let (lua, _world) = spatial_test_world(vec![]);
    let ok: bool = lua
        .load(
            r#"
            local floor = Instance.new("Part", workspace)
            floor.Anchored = true
            floor.Size = Vector3.new(20, 1, 20)
            floor.CFrame = CFrame.new(0, -10, 0)

            local slab = Instance.new("Part", workspace)
            slab.Anchored = true
            slab.Size = Vector3.new(4, 4, 4)
            slab.CFrame = CFrame.new(0, 0, 0)

            -- From inside the slab, straight down: the floors top, not the slabs bottom.
            local r = workspace:Raycast(Vector3.new(0, 1, 0), Vector3.new(0, -30, 0))
            assert(r and r.Instance == floor, "hit " .. tostring(r and r.Instance))
            assert(math.abs(r.Position.Y - (-9.5)) < 1e-6 and r.Normal.Y > 0.99)

            -- From outside, the slab is still hit on its top face.
            local top = workspace:Raycast(Vector3.new(0, 5, 0), Vector3.new(0, -30, 0))
            assert(top and top.Instance == slab and math.abs(top.Position.Y - 2) < 1e-6)

            -- Same for a ball the ray starts inside.
            slab.Shape = Enum.PartType.Ball
            local b = workspace:Raycast(Vector3.new(0, 0.5, 0), Vector3.new(0, -30, 0))
            assert(b and b.Instance == floor)
            return true
            "#,
        )
        .eval()?;
    assert!(ok);
    Ok(())
}

#[test]
fn interleaved_filter_branches_keep_local_rules_separate() -> mlua::Result<()> {
    let mut nodes = Vec::new();
    for i in 0..256 {
        let parent = if i == 0 { "ws".to_owned() } else { format!("n{}", i-1) };
        nodes.push(json!({"id":format!("n{i}"),"class_name":"Folder","parent":parent}));
    }
    for i in 0..64 {
        nodes.push(json!({"id":format!("branch{i}"),"class_name":"Folder","parent":"n255"}));
    }
    for i in 0..512 {
        nodes.push(json!({"id":format!("p{i}"),"class_name":"Part","name":format!("P{i}"),
            "parent":format!("branch{}",i%64),"properties":{"Size":{"$vector3":[2,2,2]},"Shape":1,
                "CFrame":{"$cframe":{"position":[6,0,0],"rotation_id":2}}}}));
    }
    let (lua, ctx) = spatial_test_world(nodes);
    for id in ["n0","n254","branch0","branch1","p0","p1","p2"] {
        lua.globals().set(id, super::world::instance(&lua, &ctx, id)?)?;
    }
    let start = std::time::Instant::now();
    lua.load(r#"
        local params = OverlapParams.new()
        params.IncludeInstances = {n0}
        params.FilterType = Enum.RaycastFilterType.Include
        params.FilterDescendantsInstances = {n254}
        params.ExcludeInstances = {branch0, p2}
        local function query()
            return workspace:GetPartBoundsInRadius(Vector3.xAxis*6, 3, params)
        end
        for i=1,8 do
            local hits = query()
            assert(#hits == 503 and table.find(hits, p1))
            assert(not table.find(hits, p0) and not table.find(hits, p2))
        end
        params.IncludeInstances = {branch0, branch1, p2}
        params.ExcludeInstances = {p1}
        assert(#query() == 16)
        params.FilterDescendantsInstances = {branch1, p0}
        assert(#query() == 8)
        params.FilterType = Enum.RaycastFilterType.Exclude
        assert(#query() == 8)
        branch1.Parent = branch0
        params.ExcludeInstances = {branch0}
        local hits = query()
        assert(#hits == 1 and hits[1] == p2)
    "#).exec()?;
    eprintln!("interleaved filter queries: {:?}", start.elapsed());
    Ok(())
}

#[test]
fn sibling_filters_keep_individual_exclusions_and_inherited_requirements() -> mlua::Result<()> {
    let mut nodes = Vec::new();
    for i in 0..256 {
        let parent = if i == 0 { "ws".to_owned() } else { format!("n{}", i-1) };
        nodes.push(json!({"id":format!("n{i}"),"class_name":"Folder","parent":parent}));
    }
    for i in 0..512 {
        nodes.push(json!({"id":format!("p{i}"),"class_name":"Part","name":format!("P{i}"),
            "parent":"n255","properties":{"Size":{"$vector3":[2,2,2]},"Shape":1,
                "CFrame":{"$cframe":{"position":[6,0,0],"rotation_id":2}}}}));
    }
    let (lua, ctx) = spatial_test_world(nodes);
    for (key,id) in [("outer","n0"),("inner","n254"),("first","p0"),("last","p511")] {
        lua.globals().set(key, super::world::instance(&lua, &ctx, id)?)?;
    }
    let start = std::time::Instant::now();
    lua.load(r#"
        local ray, overlap = RaycastParams.new(), OverlapParams.new()
        local dir = Vector3.xAxis * 12
        for _, p in {ray, overlap} do
            p.IncludeInstances = {outer}
            p.FilterType = Enum.RaycastFilterType.Include
            p.FilterDescendantsInstances = {inner}
            p.ExcludeInstances = {first, last}
        end
        for i = 1, 8 do
            local hits = workspace:GetPartBoundsInRadius(dir/2, 3, overlap)
            assert(#hits == 510 and not table.find(hits,first) and not table.find(hits,last))
            local hit = workspace:Raycast(Vector3.zero, dir, ray)
            assert(hit and hit.Instance ~= first and hit.Instance ~= last)
        end
        ray.IncludeInstances = {last}
        ray.ExcludeInstances = nil
        local function checkMaterial(expected)
            local sphere = workspace:Spherecast(Vector3.zero, .25, dir, ray)
            local box = workspace:Blockcast(CFrame.identity, Vector3.one, dir, ray)
            ray.Margin = .25
            local thick = workspace:Raycast(Vector3.zero, dir, ray)
            ray.Margin = 0
            for _, hit in {sphere, box, thick, workspace:Raycast(Vector3.zero, dir, ray)} do
                assert(hit.Instance == last and hit.Material == expected)
            end
            assert(sphere and box and thick)
        end
        checkMaterial(Enum.Material.Plastic)
        last.Material = Enum.Material.Metal
        checkMaterial(Enum.Material.Metal)
        ray.ExcludeInstances = {outer}
        assert(workspace:Raycast(Vector3.zero, dir, ray) == nil)
        overlap.FilterType = Enum.RaycastFilterType.Exclude
        assert(#workspace:GetPartBoundsInBox(CFrame.new(dir/2), Vector3.one*6, overlap) == 0)
    "#).exec()?;
    eprintln!("nested filter queries: {:?}", start.elapsed());
    Ok(())
}

#[test]
fn raycast_params_filtering_applies_to_blockcast_spherecast_and_raycast() -> mlua::Result<()> {
    let (lua, _world) = spatial_test_world(vec![]);
    let ok: bool = lua
        .load(
            r#"
            local folder = Instance.new("Folder", workspace)
            local first = Instance.new("Part", folder)
            first.Anchored = true
            first.Size = Vector3.new(2, 4, 4)
            first.CFrame = CFrame.new(6, 0, 0)

            local nonCollide = Instance.new("Part", workspace)
            nonCollide.Anchored = true
            nonCollide.Size = Vector3.new(2, 4, 4)
            nonCollide.CFrame = CFrame.new(10, 0, 0)
            nonCollide.CanCollide = false
            nonCollide.CanQuery = true

            local queryOff = Instance.new("Part", workspace)
            queryOff.Anchored = true
            queryOff.Size = Vector3.new(2, 4, 4)
            queryOff.CFrame = CFrame.new(14, 0, 0)
            queryOff.CanCollide = false
            queryOff.CanQuery = false

            local ghost = Instance.new("Part", workspace)
            ghost.Anchored = true
            ghost.Size = Vector3.new(2, 4, 4)
            ghost.CFrame = CFrame.new(18, 0, 0)
            ghost.CollisionGroup = "Ghost"

            local dir = Vector3.new(25, 0, 0)
            local function castAll(params)
                local r = workspace:Raycast(Vector3.zero, dir, params)
                local b = workspace:Blockcast(CFrame.identity, Vector3.new(1, 1, 1), dir, params)
                local s = workspace:Spherecast(Vector3.zero, 0.5, dir, params)
                assert((r and r.Instance) == (b and b.Instance))
                assert((r and r.Instance) == (s and s.Instance))
                return r and r.Instance or nil
            end

            -- Default hits `first`
            assert(castAll(nil) == first)

            -- Exclude folder skips `first` and hits `nonCollide` (CanQuery=true, RespectCanCollide=false)
            local p = RaycastParams.new()
            p.FilterType = Enum.RaycastFilterType.Exclude
            p.FilterDescendantsInstances = {folder}
            assert(castAll(p) == nonCollide)

            -- RespectCanCollide=true skips `nonCollide` (CanCollide=false) and `queryOff`, and `ghost` doesn't collide with Default -> nil
            p.RespectCanCollide = true
            assert(castAll(p) == nil)

            -- CollisionGroup="Ghost" hits `ghost`
            p.RespectCanCollide = false
            p:AddToFilter(nonCollide)
            p.CollisionGroup = "Ghost"
            assert(castAll(p) == ghost)

            -- BruteForceAllSlow=true hits `queryOff` despite CanCollide=false, CanQuery=false, and CollisionGroup mismatch, while still honoring Exclude filter!
            p.CollisionGroup = "Default"
            p.BruteForceAllSlow = true
            assert(castAll(p) == queryOff)

            -- FilterType.Include restricts strictly to descendants of FilterDescendantsInstances
            local inc = RaycastParams.new()
            inc.FilterType = Enum.RaycastFilterType.Include
            inc.FilterDescendantsInstances = {nonCollide}
            assert(castAll(inc) == nonCollide)
            return true
        "#,
        )
        .eval()?;
    assert!(ok);
    Ok(())
}

#[test]
fn are_parts_touching_others_handles_flush_contacts_tolerance_and_part_list() -> mlua::Result<()> {
    let (lua, _world) = spatial_test_world(vec![]);
    let ok: bool = lua
        .load(
            r#"
            local a = Instance.new("Part", workspace)
            a.Anchored = true
            a.Size = Vector3.new(2, 2, 2)
            a.CFrame = CFrame.new(0, 0, 0)

            local b = Instance.new("Part", workspace)
            b.Anchored = true
            b.Size = Vector3.new(2, 2, 2)
            b.CFrame = CFrame.new(5, 0, 0)

            -- Separated parts do not touch
            assert(workspace:ArePartsTouchingOthers({}) == false)
            assert(workspace:ArePartsTouchingOthers({a}) == false)

            -- Flush face-resting parts (x in [-1,1] and [1,3]) are NOT counted with default 1e-4 tolerance
            b.CFrame = CFrame.new(2, 0, 0)
            assert(workspace:ArePartsTouchingOthers({a}) == false)

            -- Micro-overlap of 5e-5 (< 1e-4 default) is ignored by default, but detected when overlapIgnored = 1e-5 or 0
            b.CFrame = CFrame.new(2 - 5e-5, 0, 0)
            assert(workspace:ArePartsTouchingOthers({a}) == false)
            assert(workspace:ArePartsTouchingOthers({a}, 1e-5) == true)
            assert(workspace:ArePartsTouchingOthers({a}, 0) == true)

            -- Deeper overlap of 0.05 (> 1e-4) is detected by default, but ignored when overlapIgnored = 0.1
            b.CFrame = CFrame.new(1.95, 0, 0)
            assert(workspace:ArePartsTouchingOthers({a}) == true)
            assert(workspace:ArePartsTouchingOthers({a}, 0.1) == false)

            -- Mutual overlap strictly inside partList is NOT touching "others"
            assert(workspace:ArePartsTouchingOthers({a, b}) == false)

            -- Adding an outside overlapping part c makes {a, b} return true (even if CanCollide=false)
            local c = Instance.new("Part", workspace)
            c.Anchored = true
            c.CanCollide = false
            c.CanQuery = false
            c.Size = Vector3.new(2, 2, 2)
            c.CFrame = CFrame.new(2.9, 0, 0) -- overlaps b at [0.95, 2.95] vs [1.9, 3.9] by 1.05 studs
            assert(workspace:ArePartsTouchingOthers({a, b}) == true)
            c:Destroy()

            -- Two WedgeParts kissing flush along their 45-degree sloped hypotenuse are not falsely counted
            a:Destroy()
            b:Destroy()
            local w1 = Instance.new("WedgePart", workspace)
            w1.Anchored = true
            w1.Size = Vector3.new(2, 2, 2)
            w1.CFrame = CFrame.identity
            local w2 = Instance.new("WedgePart", workspace)
            w2.Anchored = true
            w2.Size = Vector3.new(2, 2, 2)
            -- Rotate 180 degrees around X so its sloped face kisses w1's sloped face along y = z
            w2.CFrame = CFrame.Angles(math.pi, 0, 0)
            assert(workspace:ArePartsTouchingOthers({w1}) == false)
            w2.CFrame = CFrame.new(0, -0.05, 0.05) * CFrame.Angles(math.pi, 0, 0)
            assert(workspace:ArePartsTouchingOthers({w1}) == true)

            -- Non-BasePart instances in partList are ignored; invalid arguments error
            local folder = Instance.new("Folder", workspace)
            assert(workspace:ArePartsTouchingOthers({folder}) == false)
            assert(not pcall(function() workspace:ArePartsTouchingOthers("bad") end))
            assert(not pcall(function() workspace:ArePartsTouchingOthers({w1}, -0.01) end))
            assert(not pcall(function() workspace:ArePartsTouchingOthers({w1}, 0/0) end))
            assert(not pcall(function() workspace:ArePartsTouchingOthers({[1] = w1, [3] = w2}) end))
            return true
        "#,
        )
        .eval()?;
    assert!(ok);
    Ok(())
}

#[test]
fn unknown_group_queries_do_not_use_the_default_mask_or_register_names() -> mlua::Result<()> {
    crate::rust_host::services::allow_collision_group_definitions();
    let (lua, ctx) = spatial_test_world(vec![]);
    lua.load(r#"
        local phys = game:GetService("PhysicsService")
        local model = Instance.new("WorldModel")
        model.UseWorkspaceCollisionGroups = true
        for _, api in {workspace, model, phys} do
            assert(not api:CollisionGroupsAreCollidable("Ghost", "Default"))
            assert(api:CollisionGroupsAreCollidable("Ghost", "Missing"))
            assert(api:CollisionGroupsAreCollidable("Missing", "Ghost"))
            assert(api:CollisionGroupsAreCollidable("Missing", "Other"))
            assert(not api:IsCollisionGroupRegistered("Missing"))
        end
        assert(not pcall(function() phys:CollisionGroupSetCollidable("Ghost","Missing",false) end))
    "#).exec()?;
    let before = ctx.borrow().nodes.epoch();
    lua.load(r#"
        local phys = game:GetService("PhysicsService")
        phys:RenameCollisionGroup("Missing","Ghost")
        assert(not phys:IsCollisionGroupRegistered("Missing"))
        assert(#phys:GetRegisteredCollisionGroups() == 2)
    "#).exec()?;
    assert_eq!(ctx.borrow().nodes.epoch(), before);
    Ok(())
}

#[test]
fn spatial_queries_follow_service_groups_until_workspace_overrides() -> mlua::Result<()> {
    let snapshot = json!({"version":1,"sequence":0,
        "services":{"Workspace":"ws","PhysicsService":"phys"},
        "nodes":[
            {"id":"game","class_name":"DataModel","name":"game"},
            {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{}},
            {"id":"phys","class_name":"PhysicsService","name":"PhysicsService","parent":"game",
             "properties":{"CollisionGroups":"Default^0^1\\Ghost^1^2"}}
        ]
    });
    let ctx = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    let lua = mlua::Lua::new();
    super::super::install_bindings(&lua, &ctx)?;
    lua.load(r#"
        local phys = game:GetService("PhysicsService")
        local model = Instance.new("WorldModel", workspace)
        local part = Instance.new("Part", workspace)
        part.Anchored = true
        part.Position = Vector3.zero
        part.CollisionGroup = "Ghost"
        function check(allowed)
            assert(phys:IsCollisionGroupRegistered("Ghost"))
            assert(phys:CollisionGroupsAreCollidable("Default","Ghost") == allowed)
            assert((workspace:Raycast(-Vector3.xAxis*8,Vector3.xAxis*16) ~= nil) == allowed)
            assert(#workspace:GetPartBoundsInRadius(Vector3.zero,5) == (allowed and 1 or 0))
            model.UseWorkspaceCollisionGroups = false
            assert(not model:IsCollisionGroupRegistered("Ghost"))
            model.UseWorkspaceCollisionGroups = true
            assert(model:CollisionGroupsAreCollidable("Default","Ghost") == allowed)
        end
        check(false)
    "#).exec()?;
    super::world::set_engine_property(&ctx,"phys","CollisionGroups",json!("Default^0^3\\Ghost^1^3"),None)?;
    lua.load("check(true)").exec()?;
    super::world::set_engine_property(&ctx,"ws","CollisionGroups",json!("Default^0^1\\Ghost^1^2"),None)?;
    lua.load("check(false)").exec()
}

#[test]
fn world_model_switches_group_source_without_losing_local_matrix() -> mlua::Result<()> {
    let (lua, ctx) = spatial_test_world(vec![json!({
        "id":"model","class_name":"WorldModel","name":"View","parent":"ws",
        "properties":{"CollisionGroups":"Default^0^3\\Ghost^1^3"}
    })]);
    lua.load(r#"
        model = workspace.View
        target = Instance.new("Part", model)
        target.CollisionGroup = "Ghost"
        target.Position = Vector3.zero
        function check(expected)
            local hit = model:Raycast(-Vector3.xAxis * 8, Vector3.xAxis * 16)
            assert((hit ~= nil) == expected)
            assert(#model:GetPartBoundsInRadius(Vector3.zero, 5) == (expected and 1 or 0))
            assert(model:CollisionGroupsAreCollidable("Ghost","Default") == expected)
        end
        check(true)
        model.UseWorkspaceCollisionGroups = true
        check(false)
    "#).exec()?;
    super::world::set_engine_property(&ctx, "ws", "CollisionGroups", json!("Default^0^3\\Ghost^1^3"), None)?;
    super::world::set_engine_property(&ctx, "model", "CollisionGroups", json!("Default^0^1\\Ghost^1^2"), None)?;
    lua.load("check(true); model.UseWorkspaceCollisionGroups = false; check(false)").exec()
}

#[test]
fn world_model_spatial_queries_are_isolated_across_all_world_root_methods() -> mlua::Result<()> {
    let (lua, _world) = spatial_test_world(vec![]);
    let ok: bool = lua
        .load(
            r#"
            -- Populate Workspace and ReplicatedStorage with parts at the exact same coordinates
            local wsPart = Instance.new("Part", workspace)
            wsPart.Anchored = true
            wsPart.Size = Vector3.new(4, 4, 4)
            wsPart.CFrame = CFrame.new(8, 0, 0)

            local rsPart = Instance.new("Part", game:GetService("ReplicatedStorage"))
            rsPart.Anchored = true
            rsPart.Size = Vector3.new(4, 4, 4)
            rsPart.CFrame = CFrame.new(8, 0, 0)

            -- 1) Unparented WorldModel (`Instance.new("WorldModel")`)
            local wm = Instance.new("WorldModel")
            local wmSource = Instance.new("Part", wm)
            wmSource.Anchored = true
            wmSource.Size = Vector3.new(2, 2, 2)
            wmSource.CFrame = CFrame.new(0, 0, 0)

            local subFolder = Instance.new("Folder", wm)
            local wmTarget = Instance.new("Part", subFolder)
            wmTarget.Anchored = true
            wmTarget.Size = Vector3.new(2, 2, 2)
            wmTarget.CFrame = CFrame.new(8, 0, 0)

            -- Nested WorldModel inside `wm`: its descendants belong ONLY to `nested`, NOT `wm`!
            local nested = Instance.new("WorldModel", wm)
            local nestedPart = Instance.new("Part", nested)
            nestedPart.Anchored = true
            nestedPart.Size = Vector3.new(2, 2, 2)
            nestedPart.CFrame = CFrame.new(4, 0, 0)

            -- Raycast, Blockcast, Spherecast, Shapecast on `wm` hit `wmTarget` at x=8 (ignoring `nestedPart` at x=4 and `wsPart`)
            local exclSource = RaycastParams.new()
            exclSource.FilterType = Enum.RaycastFilterType.Exclude
            exclSource.FilterDescendantsInstances = {wmSource}

            local rayHit = wm:Raycast(Vector3.zero, Vector3.new(20, 0, 0), exclSource)
            assert(rayHit ~= nil and rayHit.Instance == wmTarget)

            local blockHit = wm:Blockcast(CFrame.identity, Vector3.new(2, 2, 2), Vector3.new(20, 0, 0), exclSource)
            assert(blockHit ~= nil and blockHit.Instance == wmTarget and math.abs(blockHit.Distance - 6.0) < 1e-4)

            local sphereHit = wm:Spherecast(Vector3.zero, 1.0, Vector3.new(20, 0, 0), exclSource)
            assert(sphereHit ~= nil and sphereHit.Instance == wmTarget and math.abs(sphereHit.Distance - 6.0) < 1e-4)

            local shapeHit = wm:Shapecast(wmSource, Vector3.new(20, 0, 0))
            assert(shapeHit ~= nil and shapeHit.Instance == wmTarget and math.abs(shapeHit.Distance - 6.0) < 1e-4)

            -- Meanwhile `nested` queries see ONLY `nestedPart`
            local nestedHit = nested:Blockcast(CFrame.identity, Vector3.new(1, 1, 1), Vector3.new(20, 0, 0))
            assert(nestedHit ~= nil and nestedHit.Instance == nestedPart)
            assert(#nested:GetPartBoundsInRadius(Vector3.new(6, 0, 0), 10) == 1)

            -- GetPartBoundsInBox and GetPartBoundsInRadius on `wm` return ONLY `wmSource` and `wmTarget`
            local inBox = wm:GetPartBoundsInBox(CFrame.new(4, 0, 0), Vector3.new(20, 10, 10))
            assert(#inBox == 2 and table.find(inBox, wmSource) ~= nil and table.find(inBox, wmTarget) ~= nil)

            local inRadius = wm:GetPartBoundsInRadius(Vector3.new(8, 0, 0), 3.0)
            assert(#inRadius == 1 and inRadius[1] == wmTarget)

            -- Move `wmTarget` to overlap `wmSource` (and note `wsPart` at x=8 does NOT touch anything in `wm`)
            assert(wm:ArePartsTouchingOthers({wmTarget}) == false)
            wmTarget.CFrame = CFrame.new(1.0, 0, 0)
            local inPart = wm:GetPartsInPart(wmSource)
            assert(#inPart == 1 and inPart[1] == wmTarget)
            assert(wm:ArePartsTouchingOthers({wmSource}) == true)
            assert(wm:ArePartsTouchingOthers({wmSource, wmTarget}) == false)
            assert(workspace:ArePartsTouchingOthers({wsPart}) == false)

            -- Legacy FindPartOnRayWithWhitelist & FindPartsInRegion3 on WorldModel stay scoped to `wm`
            local wlHit = wm:FindPartOnRayWithWhitelist(Ray.new(Vector3.new(-5, 0, 0), Vector3.new(20, 0, 0)), {wmTarget})
            assert(wlHit == wmTarget)
            local regionHits = wm:FindPartsInRegion3(Region3.new(Vector3.new(-5, -5, -5), Vector3.new(15, 5, 5)))
            assert(#regionHits == 2)

            -- Empty WorldModels start with their own Default group.
            wmTarget.CollisionGroup = "Ghost"
            wmTarget.CFrame = CFrame.new(8, 0, 0)
            assert(not wm.UseWorkspaceCollisionGroups)
            assert(not wm:IsCollisionGroupRegistered("Ghost"))
            assert(#wm:GetRegisteredCollisionGroups() == 1)
            assert(wm:Spherecast(Vector3.zero, 0.5, Vector3.new(20, 0, 0), exclSource).Instance == wmTarget)
            wm.UseWorkspaceCollisionGroups = true
            assert(wm:IsCollisionGroupRegistered("Ghost"))
            assert(wm:Spherecast(Vector3.zero, 0.5, Vector3.new(20, 0, 0), exclSource) == nil)
            exclSource.CollisionGroup = "Ghost"
            local ghostHit = wm:Spherecast(Vector3.zero, 0.5, Vector3.new(20, 0, 0), exclSource)
            assert(ghostHit ~= nil and ghostHit.Instance == wmTarget)

            -- Destroyed WorldModel rejects spatial queries
            wm:Destroy()
            assert(not pcall(function() wm:Raycast(Vector3.zero, Vector3.xAxis) end))
            assert(not pcall(function() wm:Blockcast(CFrame.identity, Vector3.one, Vector3.xAxis) end))
            assert(not pcall(function() wm:Spherecast(Vector3.zero, 1, Vector3.xAxis) end))
            assert(not pcall(function() wm:GetPartBoundsInBox(CFrame.identity, Vector3.one) end))
            assert(not pcall(function() wm:ArePartsTouchingOthers({}) end))
            return true
        "#,
        )
        .eval()?;
    assert!(ok);
    Ok(())
}

#[test]
fn terrain_legacy_wedging_leaves_the_current_voxels_intact() -> mlua::Result<()> {
    let (lua, _world) = spatial_test_world(vec![]);
    lua.load(r##"
        local t = workspace.Terrain
        t:FillBlock(CFrame.new(2, 2, 2), Vector3.new(4,4,4), Enum.Material.Grass)
        assert(t:AutowedgeCell(0, 0, 0) == true)
        assert(t:AutowedgeCell(2, 2, 2) == true)
        assert(select("#", t:AutowedgeCells(t.MaxExtents)) == 0)
        assert(t:CountCells() == 1)
        local mat,occ = t:ReadVoxels(Region3.new(Vector3.zero,Vector3.new(4,4,4)),4)
        assert(mat[1][1][1] == Enum.Material.Grass and occ[1][1][1] == 1)
        assert(not pcall(function() t:AutowedgeCells(Vector3.zero) end))
    "##).exec()
}

#[test]
fn terrain_subdivision_budget_ignores_empty_and_unmatched_snapshot_cells() -> mlua::Result<()> {
    let (lua, world) = spatial_test_world(vec![json!({
        "id":"terrain","class_name":"Terrain","name":"Terrain","parent":"ws",
        "properties":{"CollisionGeometry":{
            "kind":"voxel_grid","origin":[0,0,0],"cell_size":[4096,4096,4],
            "dimensions":[1,1,3],"occupancy":[true,false,true],"material":896
        }}
    })]);
    lua.load(r#"
        local t,v,m=workspace.Terrain,Vector3.new,Enum.Material
        local region=Region3.new(v(0,0,0),v(4,4,12))
        t:ReplaceMaterial(region,4,m.Grass,m.Sand)
        t:FillBlock(CFrame.new(2,2,6),v(4,4,4),m.Grass)
        t:ReplaceMaterial(region,4,m.Grass,m.Sand)
        local function check(mid)
            local mats=t:ReadVoxels(region,4)
            assert(mats[1][1][1]==m.Rock and mats[1][1][3]==m.Rock)
            assert(mats[1][1][2]==mid)
            local hit=workspace:Raycast(v(2,8,6),v(0,-12,0))
            assert((hit and hit.Material or m.Air)==mid)
        end
        check(m.Sand)
        t:FillBlock(CFrame.new(2,2,6),v(4,4,4),m.Air)
        check(m.Air)
    "#).exec()?;
    assert!(world.borrow().nodes.get("terrain").unwrap().local_overrides.get("CollisionGeometry").is_none());
    Ok(())
}

#[test]
fn terrain_over_budget_edits_leave_sparse_and_received_geometry_in_sync() -> mlua::Result<()> {
    let (lua, _world) = spatial_test_world(vec![json!({
        "id":"terrain","class_name":"Terrain","name":"Terrain","parent":"ws",
        "properties":{"CollisionGeometry":{
            "kind":"voxel_grid","origin":[0,0,0],"cell_size":[4096,4096,4],
            "dimensions":[1,1,1],"occupancy":[true],"material":896
        }}
    })]);
    lua.load(r#"
        local t,v,m=workspace.Terrain,Vector3.new,Enum.Material
        local function hit(x)
            return workspace:Raycast(v(x,2,-4),v(0,0,7)).Material
        end
        t:FillBlock(CFrame.new(-2,2,2),v(4,4,4),m.Grass)
        local region=Region3.new(v(-4,0,0),v(4,4,4))
        for _,edit in {
            function() t:FillBlock(CFrame.new(0,2,2),v(8,4,4),m.Air) end,
            function() t:FillBlock(CFrame.new(0,2,2),v(8,4,4),m.Water) end,
            function() t:ReplaceMaterial(region,4,m.Rock,m.Sand) end,
        } do
            local ok,why=pcall(edit)
            assert(not ok and string.find(why,"subdivision"),tostring(why))
            local values=t:ReadVoxels(region,4)
            assert(values[1][1][1]==m.Grass and values[2][1][1]==m.Rock)
            assert(hit(-2)==m.Grass and hit(2)==m.Rock)
        end
        t:FillBlock(CFrame.new(2,2048,2),v(4,4096,4),m.Air)
        assert(not workspace:Raycast(v(2,2,-4),v(0,0,7)))
    "#).exec()
}

#[test]
fn aligned_terrain_edits_keep_native_resolution_until_a_partial_cut() -> mlua::Result<()> {
    let (lua, world) = spatial_test_world(vec![json!({
        "id":"terrain","class_name":"Terrain","name":"Terrain","parent":"ws",
        "properties":{"CollisionGeometry":{
            "kind":"voxel_grid","origin":[0,0,0],"cell_size":[128,128,4],
            "dimensions":[2,1,64],"occupancy":vec![true;128],"material":896
        }}
    })]);
    let dimensions = || super::terrain_geometry(&world.borrow(),"terrain").unwrap()["dimensions"].clone();
    lua.load(r#"
        local t,v,m=workspace.Terrain,Vector3.new,Enum.Material
        t:ReplaceMaterial(Region3.new(v(0,0,0),v(128,128,4)),4,m.Rock,m.Sand)
        assert(workspace:Raycast(v(2,2,-4),v(0,0,7)).Material==m.Sand)
    "#).exec()?;
    assert_eq!(dimensions(), json!([2,1,64]));
    lua.load(r#"
        workspace.Terrain:FillBlock(CFrame.new(192,64,2),Vector3.new(128,128,4),Enum.Material.Air)
        assert(not workspace:Raycast(Vector3.new(130,2,-4),Vector3.new(0,0,7)))
    "#).exec()?;
    assert_eq!(dimensions(), json!([2,1,64]));
    lua.load(r#"
        local t,v=workspace.Terrain,Vector3.new
        t:FillBlock(CFrame.new(64,32,2),v(128,64,4),Enum.Material.Air)
        assert(not workspace:Raycast(v(2,2,-4),v(0,0,7)))
        assert(workspace:Raycast(v(2,70,-4),v(0,0,7)).Material==Enum.Material.Sand)
    "#).exec()?;
    assert_eq!(dimensions(), json!([2,2,64]));
    Ok(())
}

#[test]
fn coarse_snapshot_edits_use_the_required_subdivision_not_a_fixed_search_limit() -> mlua::Result<()> {
    for (width, x, divisions) in [(1028, 4, 257), (4096, 2048, 1024), (4096, 0, 2)] {
        let (lua, world) = spatial_test_world(vec![json!({
            "id":"terrain","class_name":"Terrain","name":"Terrain","parent":"ws",
            "properties":{"CollisionGeometry":{
                "kind":"voxel_grid","origin":[0,0,0],"cell_size":[width,4,4],
                "dimensions":[1,1,1],"occupancy":[true],"material":896
            }}
        })]);
        lua.globals().set("x", x)?;
        lua.globals().set("length", if divisions == 2 { 2048 } else { 4 })?;
        lua.load(r#"
            local t,v,m=workspace.Terrain,Vector3.new,Enum.Material
            local function hit(p)
                return workspace:Raycast(v(p,8,2),v(0,-12,0))
            end
            assert(hit(x+2))
            t:FillBlock(CFrame.new(x+length/2,2,2),v(length,4,4),m.Air)
            assert(not hit(x+2) and not hit(x+length-2),"cut still solid")
            assert(hit(x+length+2),"adjacent terrain removed")
        "#).exec()?;
        let w = world.borrow();
        let data = super::terrain_geometry(&w, "terrain")?;
        assert_eq!(data["dimensions"], json!([divisions,1,1]));
    }
    Ok(())
}

#[test]
fn terrain_edit_combines_padding_trim_and_axis_selection() -> mlua::Result<()> {
    for (replace, whole) in [(false, false), (true, false), (true, true)] {
        // Neither shrinking the grid (26 * 200 * 200) nor splitting
        // only Y (5200 * 200) suffices without the other optimization.
        let mut cells = vec![false; 5200];
        cells[2605..2631].fill(true);
        let (lua, world) = spatial_test_world(vec![json!({
            "id":"terrain","class_name":"Terrain","name":"Terrain","parent":"ws",
            "properties":{"CollisionGeometry":{
                "kind":"voxel_grid","origin":[-800,0,-20],"cell_size":[800,800,4],
                "dimensions":[2,1,2600],"occupancy":cells,"material":896
            }}
        })]);
        lua.globals().set("replace", replace)?;
        lua.globals().set("whole", whole)?;
        lua.load(r#"
            local t,v,m=workspace.Terrain,Vector3.new,Enum.Material
            local function hit(y)
                local h=workspace:Raycast(v(2,y,-4),v(0,0,7))
                return h and h.Material
            end
            assert(hit(6)==m.Rock)
            if whole then
                t:ReplaceMaterial(Region3.new(v(0,0,0),v(800,800,4)),4,m.Rock,m.Sand)
                assert(hit(6)==m.Sand and hit(798)==m.Sand)
                local nextCell=workspace:Raycast(v(-4,6,6),v(8,0,0))
                assert(nextCell and nextCell.Material==m.Rock)
                return
            elseif replace then
                t:ReplaceMaterial(Region3.new(v(0,4,0),v(800,8,4)),4,m.Rock,m.Sand)
                assert(hit(6)==m.Sand,"replacement failed")
            else
                t:FillBlock(CFrame.new(400,6,2),v(800,4,4),m.Air)
                assert(not hit(6),"cut failed")
            end
            assert(hit(2)==m.Rock and hit(10)==m.Rock)
        "#).exec()?;
        let w = world.borrow();
        let data = super::terrain_geometry(&w, "terrain")?;
        let height = if whole { 1 } else { 200 };
        assert_eq!(data["dimensions"], json!([1,height,26]));
    }
    Ok(())
}

#[test]
fn dense_terrain_cut_across_gaps_keeps_unedited_material() -> mlua::Result<()> {
    let (lua, _world) = spatial_test_world(vec![json!({
        "id":"terrain","class_name":"Terrain","name":"Terrain","parent":"ws",
        "properties":{"CollisionGeometry":{
            "kind":"voxel_grid","origin":[0,0,0],"cell_size":[800,800,4],
            "dimensions":[1,1,26],"occupancy":(0..26).map(|i| i != 1).collect::<Vec<_>>(),
            "material":896
        }}
    })]);
    lua.load(r#"
        local t,v=workspace.Terrain,Vector3.new
        local function hit(y,z)
            return workspace:Raycast(v(-4,y,z),v(8,0,0))
        end
        assert(hit(6,2) and not hit(6,6) and hit(6,10))
        t:FillBlock(CFrame.new(400,6,6),v(800,4,12),Enum.Material.Air)
        assert(not hit(6,2) and not hit(6,10),"both strips must clear")
        assert(hit(2,2) and hit(10,10) and hit(6,14),"neighbor lost")
    "#).exec()
}

#[test]
fn dense_terrain_refines_only_the_axes_crossed_by_edit_boundaries() -> mlua::Result<()> {
    for replace in [false, true] {
        let (lua, world) = spatial_test_world(vec![json!({
            "id":"terrain","class_name":"Terrain","name":"Terrain","parent":"ws",
            "properties":{"CollisionGeometry":{
                "kind":"voxel_grid","origin":[0,0,0],"cell_size":[800,800,4],
                "dimensions":[1,1,26],"occupancy":vec![true;26],"material":896
            }}
        })]);
        lua.globals().set("replace", replace)?;
        lua.load(r#"
            local t,v,m=workspace.Terrain,Vector3.new,Enum.Material
            local function hit(x,y)
                local h=workspace:Raycast(v(x,y,-4),v(0,0,7))
                return h and h.Material
            end
            if replace then
                t:ReplaceMaterial(Region3.new(v(0,4,0),v(800,8,4)),4,m.Rock,m.Sand)
                assert(hit(402,6)==m.Sand,"band unchanged")
            else
                t:FillBlock(CFrame.new(400,6,2),v(800,4,4),m.Air)
                assert(not hit(402,6),"band still solid")
            end
            assert(hit(2,2)==m.Rock and hit(798,10)==m.Rock)
        "#).exec()?;
        let w = world.borrow();
        let data = super::terrain_geometry(&w, "terrain")?;
        assert_eq!(data["dimensions"], json!([1,200,26]));
    }
    Ok(())
}

#[test]
fn terrain_cut_refines_occupied_bounds_in_a_wide_padded_snapshot() -> mlua::Result<()> {
    // Refining the empty border too would require 1,020,100 cells.
    let mut occupied = vec![false; 101 * 101];
    occupied[50 * 101 + 50] = true;
    occupied[51 * 101 + 50] = true;
    let mut materials = vec![896; occupied.len()];
    materials[51 * 101 + 50] = 1296;
    let (lua, _world) = spatial_test_world(vec![json!({
        "id":"terrain","class_name":"Terrain","name":"Terrain","parent":"ws",
        "properties":{"CollisionGeometry":{
            "kind":"voxel_grid","origin":[-2000,-2000,0],"cell_size":[40,40,4],
            "dimensions":[101,101,1],"occupancy":occupied,"materials":materials
        }}
    })]);
    lua.load(r#"
        local t,v,m=workspace.Terrain,Vector3.new,Enum.Material
        local function hit(x,y)
            return workspace:Raycast(v(x,y,8),v(0,0,-12))
        end
        local neighbor=hit(42,2).Material
        assert(hit(2,2).Material==m.Rock and neighbor~=m.Rock)
        t:FillBlock(CFrame.new(2,2,2),v(4,4,4),m.Air)
        assert(not hit(2,2),"cut still solid")
        assert(hit(6,2).Material==m.Rock and hit(2,6).Material==m.Rock)
        assert(hit(42,2).Material==neighbor,"neighbor material changed")
        assert((t:GetClosestPointOnSurface(v(3,1,2))-v(4,1,2)).Magnitude<.001)
    "#).exec()
}

#[test]
fn fractional_snapshot_pitch_leaves_no_strip_after_a_cut() -> mlua::Result<()> {
    let (lua, _world) = spatial_test_world(vec![json!({
        "id":"terrain","class_name":"Terrain","name":"Terrain","parent":"ws",
        "properties":{"CollisionGeometry":{
            "kind":"voxel_grid","origin":[0,0,0],"cell_size":[2.4,4,4],
            "dimensions":[10,1,1],"occupancy":vec![true;10],"material":896
        }}
    })]);
    lua.load(r#"
        local t,v=workspace.Terrain,Vector3.new
        local function hit(x)
            return workspace:Raycast(v(x,8,2),v(0,-12,0))
        end
        assert(hit(12.25))
        local region = Region3.new(v(12,0,0),v(16,4,4))
        t:ReplaceMaterial(region,4,Enum.Material.Rock,Enum.Material.Sand)
        assert(hit(12.25).Material==Enum.Material.Sand and hit(15.75).Material==Enum.Material.Sand)
        assert(hit(11.75).Material==Enum.Material.Rock and hit(16.25).Material==Enum.Material.Rock)
        t:FillBlock(CFrame.new(14,2,2),v(4,4,4),Enum.Material.Air)
        assert(not hit(12.25), "left edge still blocks ray")
        assert(not hit(15.75), "right edge still blocks ray")
        assert(hit(11.75) and hit(16.25), "neighbor lost")
        assert((t:GetClosestPointOnSurface(v(12.25,2,2))-v(12,2,2)).Magnitude<.001)
    "#).exec()
}

#[test]
fn closest_terrain_point_uses_solid_layers_and_live_edits() -> mlua::Result<()> {
    let (lua, _world) = spatial_test_world(vec![json!({
        "id":"terrain","class_name":"Terrain","name":"Terrain","parent":"ws",
        "properties":{"CollisionGeometry":{
            "kind":"voxel_grid","origin":[-4,0,0],"cell_size":[4,2,4],
            "dimensions":[2,1,1],"occupancy":[true,true],"materials":[896,2048]
        }}
    })]);
    lua.load(r#"
        local t,v,m=workspace.Terrain,Vector3.new,Enum.Material
        local function check(p,expected)
            local q=t:GetClosestPointOnSurface(p)
            assert((q-expected).Magnitude<.01,tostring(q).." expected "..tostring(expected))
        end
        check(v(-2,1,1),v(-2,1,1))
        check(v(3,1,1),v(0,1,1))
        check(v(-8,6,8),v(-4,2,4))
        t:FillBlock(CFrame.new(10,1,2),v(4,2,4),m.Grass)
        check(v(10,8,2),v(10,2,2))
        t:FillBlock(CFrame.new(10,2,2),v(4,4,4),m.Air)
        check(v(10,8,2),v(0,2,2))
    "#).exec()
}

#[test]
fn terrain_boundary_preferences_follow_snapshot_layers_and_edits() -> mlua::Result<()> {
    let (lua, _world) = spatial_test_world(vec![json!({
        "id":"terrain","class_name":"Terrain","name":"Terrain","parent":"ws",
        "properties":{"CollisionGeometry":{
            "kind":"voxel_grid","origin":[-4,0,0],"cell_size":[4,2,4],
            "dimensions":[3,2,1],"occupancy":[true,true,true,true,false,false],
            "materials":[896,2048,2048,2048,896,896]
        }}
    })]);
    lua.load(r#"
        local t,v,m=workspace.Terrain,Vector3.new,Enum.Material
        assert(t:WorldToCellPreferSolid(v(0,2,2))==v(-1,0,0),"mixed neighbor")
        assert(t:WorldToCellPreferEmpty(v(3.95,2,2))==v(1,0,0),"water is occupied")
        assert(t:WorldToCellPreferEmpty(v(-3.95,2,2))==v(-2,0,0),"negative edge")
        assert(t:WorldToCellPreferSolid(v(4,2,2))==v(1,0,0),"pure water isn't solid")
        assert(t:WorldToCellPreferSolid(v(0,4,4))==v(-1,0,0),"corner")
        t:FillBlock(CFrame.new(2,2,2),v(4,4,4),m.Grass)
        assert(t:WorldToCellPreferSolid(v(4,2,2))==v(0,0,0),"local fill")
        t:FillBlock(CFrame.new(-2,2,2),v(4,4,4),m.Air)
        assert(t:WorldToCellPreferEmpty(v(0,2,2))==v(-1,0,0),"local hole")
    "#).exec()
}

#[test]
fn terrain_coordinate_methods_prefer_solid_and_empty_boundary_cells() -> mlua::Result<()> {
    let (lua, world) = spatial_test_world(vec![]);
    let baseline_worlds = super::terrain_voxels::debug_store_world_count();
    let ok: bool = lua
        .load(
            r#"
            local terrain = workspace.Terrain
            assert(terrain ~= nil and terrain.ClassName == "Terrain" and terrain.Parent == workspace)
            assert(terrain:CountCells() == 0)

            -- Coordinate conversions on empty terrain allocate 0 sparse store entries
            assert(terrain:WorldToCell(Vector3.new(0, 0, 0)) == Vector3.new(0, 0, 0))
            assert(terrain:WorldToCell(Vector3.new(3.99, -0.01, 8.5)) == Vector3.new(0, -1, 2))
            assert(terrain:CellToWorld(2, -3, 4) == Vector3.new(8, -12, 16))
            assert(terrain:CellCenterToWorld(0, 0, 0) == Vector3.new(2, 2, 2))
            assert(terrain:CellCenterToWorld(2, -3, 4) == Vector3.new(10, -10, 18))

            -- Fill single cell (0, 0, 0) covering [0..4, 0..4, 0..4]
            terrain:FillBlock(CFrame.new(2, 2, 2), Vector3.new(4, 4, 4), Enum.Material.Grass)
            assert(terrain:CountCells() == 1)

            -- On +X boundary x = 4: exact cell is (1, 0, 0) [Air], boundary neighbor (0, 0, 0) is Solid
            assert(terrain:WorldToCell(Vector3.new(4, 2, 2)) == Vector3.new(1, 0, 0))
            assert(terrain:WorldToCellPreferSolid(Vector3.new(4, 2, 2)) == Vector3.new(0, 0, 0))
            assert(terrain:WorldToCellPreferEmpty(Vector3.new(4, 2, 2)) == Vector3.new(1, 0, 0))

            -- On -X boundary x = 0: exact cell is (0, 0, 0) [Solid], boundary neighbor (-1, 0, 0) is Empty
            assert(terrain:WorldToCell(Vector3.new(0, 2, 2)) == Vector3.new(0, 0, 0))
            assert(terrain:WorldToCellPreferSolid(Vector3.new(0, 2, 2)) == Vector3.new(0, 0, 0))
            assert(terrain:WorldToCellPreferEmpty(Vector3.new(0, 2, 2)) == Vector3.new(-1, 0, 0))

            -- Near +Y boundary y = 3.95 inside solid cell (0, 0, 0): PreferEmpty picks (0, 1, 0)
            assert(terrain:WorldToCellPreferEmpty(Vector3.new(2, 3.95, 2)) == Vector3.new(0, 1, 0))
            -- Deep interior (2, 2, 2) stays (0, 0, 0)
            assert(terrain:WorldToCellPreferEmpty(Vector3.new(2, 2, 2)) == Vector3.new(0, 0, 0))

            terrain:Clear()
            assert(terrain:CountCells() == 0)
            return true
        "#,
        )
        .eval()?;
    assert!(ok);
    assert_eq!(
        super::terrain_voxels::debug_store_world_count(),
        baseline_worlds,
        "Clear() must release the sparse world entry back to 0 B"
    );
    assert!(!super::terrain_has_sparse_voxels(&world, "__terrain__:ws"));
    Ok(())
}

#[test]
fn terrain_material_slots_colors_and_variants_use_the_current_world() -> mlua::Result<()> {
    let (lua, _world) = spatial_test_world(vec![]);
    lua.load(
        r#"
        local t = workspace.Terrain
        local M = Enum.Material
        assert(t:CellCornerToWorld(-3, 2, 5) == Vector3.new(-12,8,20))
        assert(t:CellCenterToWorld(-3,2,5) - t:CellCornerToWorld(-3,2,5) == Vector3.new(2,2,2))
        for i = 2,22 do
            local mat, name, tint = t:GetMaterialSlot(i)
            assert(typeof(mat) == "EnumItem" and name == "" and typeof(tint) == "Color3")
            assert(t:GetMaterialColor(mat) == tint)
        end
        assert(t:GetMaterialSlot(2) == M.Grass and t:GetMaterialSlot(8) == M.Rock)
        assert(t:GetMaterialSlot(23) == nil and t:GetMaterialSlot(63) == nil)
        local red = Color3.fromRGB(190,90,60)
        local blue = Color3.fromRGB(48,63,185)
        assert(t:GetMaterialColor(M.Grass) == Color3.fromRGB(106,127,63))
        t:SetMaterialSlot(23, M.Rock, "", red)
        t:SetMaterialColor(M.Rock, blue)
        local base, variant, color = t:GetMaterialSlot(23)
        assert(base == M.Rock and variant == "" and color == red)
        assert(t:GetMaterialColor(M.Rock) == blue and select(3, t:GetMaterialSlot(8)) == blue)
        t:Clear()
        assert(t:GetMaterialSlot(23) == M.Rock)
        t:ResetMaterialSlot(23)
        assert(t:GetMaterialSlot(23) == nil)
        local service = game:GetService("MaterialService")
        local v = Instance.new("MaterialVariant")
        v.BaseMaterial = M.Rock
        v.Name = "PaintedCliff"
        v.Parent = service
        t:SetMaterialSlot(63, M.Rock, "PaintedCliff", red)
        local m, name, tint = t:GetMaterialSlot(63)
        assert(m == M.Rock and name == "PaintedCliff" and tint == red)
        assert(not pcall(function() t:SetMaterialSlot(63, M.Grass, "PaintedCliff", blue) end))
        assert(not pcall(function() t:SetMaterialSlot(63, M.Rock, "Missing", blue) end))
        v:Destroy()
        local new = Instance.new("MaterialVariant")
        new.BaseMaterial, new.Name, new.Parent = M.Rock, "PaintedCliff", service
        local m2, name2, tint2 = t:GetMaterialSlot(63)
        assert(m2 == M.Rock and name2 == "" and tint2 == red)
        for _, i in {-1, 0, 1, 64} do
            assert(not pcall(function() t:SetMaterialSlot(i, M.Rock, "", red) end))
            assert(not pcall(function() t:ResetMaterialSlot(i) end))
        end
        for _, mat in {M.Water,M.Air,M.Plastic} do
            assert(not pcall(function() t:GetMaterialColor(mat) end))
            assert(not pcall(function() t:SetMaterialColor(mat, red) end))
            assert(not pcall(function() t:SetMaterialSlot(23, mat, "", red) end))
        end
        assert(not pcall(function() t:GetMaterialSlot(64) end))
        assert(not pcall(function() t:GetMaterialSlot(-1) end))
    "#,
    )
    .exec()
}

#[test]
fn terrain_partial_shapes_keep_uncovered_layers_from_host_and_local_edits() -> mlua::Result<()> {
    let (lua, _world) = spatial_test_world(vec![json!({
        "id":"terrain","class_name":"Terrain","name":"Terrain","parent":"ws",
        "properties":{"CollisionGeometry":{
            "kind":"voxel_grid","origin":[-4,0,0],"cell_size":[4,2,4],
            "dimensions":[2,2,1],"occupancy":[true,true,true,true],
            "materials":[896,2048,896,2048]
        }}
    })]);
    lua.load(r#"
        local t,m,v=workspace.Terrain,Enum.Material,Vector3.new
        local function check(x,material,s,l)
            local r=Region3.new(v(x,0,0),v(x+4,4,4))
            local c=t:ReadVoxelChannels(r,4,{"SolidMaterial","SolidOccupancy","LiquidOccupancy"})
            local solid,water=c.SolidOccupancy[1][1][1],c.LiquidOccupancy[1][1][1]
            assert(c.SolidMaterial[1][1][1]==material,tostring(c.SolidMaterial[1][1][1]))
            assert(math.abs(solid-s)<.006 and math.abs(water-l)<.006,solid.."/"..water)
        end
        t:FillBlock(CFrame.new(-2,3.5,2),v(4,1,4),m.Air)
        check(-4,m.Rock,.5,.25)
        t:FillBlock(CFrame.new(2,1,2),v(4,2,4),m.Sand)
        check(0,m.Sand,.5,.5)
        t:FillBlock(CFrame.new(-2,3,2),v(4,2,4),m.Water)
        check(-4,m.Rock,.5,.5)
        t:FillCylinder(CFrame.new(-2,3,2),2,2,m.Air)
        check(-4,m.Rock,.5,.5-math.pi/8)
        t:FillBall(v(2,3,2),1,m.Air)
        local gap=math.pi/48
        check(0,m.Sand,.5,.5-gap)
        t:FillWedge(CFrame.new(2,3,2),v(4,2,4),m.Water)
        -- Only the triangular tip above the remaining water adds volume.
        check(0,m.Sand,.5,.5-gap+gap*gap)
    "#).exec()
}

#[test]
fn terrain_clear_channels_preserves_native_layers_and_sparse_material_slots() -> mlua::Result<()> {
    let (lua,_world) = spatial_test_world(vec![json!({
        "id":"terrain","class_name":"Terrain","name":"Terrain","parent":"ws",
        "properties":{"CollisionGeometry":{"kind":"voxel_grid","origin":[-4,0,0],
            "cell_size":[4,2,4],"dimensions":[1,2,1],"occupancy":[true,true],
            "materials":[896,2048]}}
    })]);
    lua.load(r#"
        local t,v,m=workspace.Terrain,Vector3.new,Enum.Material
        local localCell=Region3.new(v(0,0,0),v(4,4,4))
        local host=Region3.new(v(-4,0,0),v(0,4,4))
        local both=Region3.new(v(-4,0,0),v(4,4,4))
        local ids={"SolidMaterialIndex","SolidOccupancy","LiquidOccupancy"}
        t:SetMaterialSlot(45,m.Sand,"",Color3.new())
        t:WriteVoxelChannels(localCell,4,{
            SolidMaterialIndex={{{45}}},SolidOccupancy={{{.5}}},LiquidOccupancy={{{.25}}}
        })
        assert(not pcall(function() t:ClearVoxelsAsync_beta(both,{"LiquidOccupancy","bad"}) end))
        local c=t:ReadVoxelChannels(both,4,ids)
        assert(c.LiquidOccupancy[1][1][1]>.49 and c.LiquidOccupancy[2][1][1]>.24)
        t:ClearVoxelsAsync_beta(host,{"SolidOccupancy"})
        local hit=workspace:Raycast(v(-2,6,2),v(0,-8,0))
        assert(hit.Material==m.Water and hit.Position.Y==4,"host water moved")
        t:ClearVoxelsAsync_beta(both,{"LiquidOccupancy","LiquidOccupancy"})
        assert(not workspace:Raycast(v(-2,6,2),v(0,-8,0)))
        c=t:ReadVoxelChannels(localCell,4,ids)
        assert(c.SolidMaterialIndex[1][1][1]==45 and c.SolidOccupancy[1][1][1]>.49)
        assert(c.LiquidOccupancy[1][1][1]==0 and t:CountCells()==1)
        t:ClearVoxelsAsync_beta(localCell,{"SolidMaterialIndex"})
        assert(t:CountCells()==0)
    "#).exec()
}

#[test]
fn terrain_legacy_cells_share_snapshot_smooth_channels_and_checked_edits() -> mlua::Result<()> {
    let (lua,_world) = spatial_test_world(vec![json!({
        "id":"terrain","class_name":"Terrain","name":"Terrain","parent":"ws",
        "properties":{"CollisionGeometry":{"kind":"voxel_grid","origin":[-4,0,0],
            "cell_size":[4,4,4],"dimensions":[2,1,1],"occupancy":[true,true],
            "materials":[1296,2048]}}
    })]);
    lua.load(r#"
        local t,c,b,o=workspace.Terrain,Enum.CellMaterial,Enum.CellBlock,Enum.CellOrientation
        local v,i=Vector3.new,Vector3int16.new
        local function read(x)
            local mat,block,orientation=t:GetCell(x,0,0)
            assert(block==b.Solid and orientation==o.NegZ)
            return mat
        end
        assert(read(-1)==c.Sand and read(0)==c.Water and read(1)==c.Empty)
        assert(t:GetWaterCell(0,0,0) and not t:GetWaterCell(-1,0,0))
        t:SetCell(0,0,0,c.Grass,b.VerticalWedge,o.X)
        assert(not t:GetWaterCell(0,0,0))
        local r=Region3.new(v(-4,0,0),v(8,4,4))
        local mat,occ=t:ReadVoxels(r,4)
        assert(mat[2][1][1]==Enum.Material.Grass and occ[2][1][1]==1)
        t:SetCells(Region3int16.new(i(-1,0,0),i(1,0,0)),c.Brick,b.Solid,o.Z)
        assert(read(-1)==c.Brick and read(0)==c.Brick and read(1)==c.Brick and read(2)==c.Empty)
        t:SetWaterCell(0,0,0,Enum.WaterForce.Strong,Enum.WaterDirection.Z)
        local wet,force,direction=t:GetWaterCell(0,0,0)
        assert(wet and force==Enum.WaterForce.None and typeof(direction)=="EnumItem")
        assert(read(0)==c.Water)
        t:FillBlock(CFrame.new(2,1,2),v(4,2,4),Enum.Material.Sand)
        assert(read(0)==c.Sand and t:GetWaterCell(0,0,0))
        assert(not pcall(function() t:SetCell(0,0,0,c.Empty,b.Solid,Enum.Material.Air) end))
        assert(not pcall(function() t:SetCells(t.MaxExtents,c.Empty,b.Solid,o.Z) end))
        assert(read(0)==c.Sand and t:GetWaterCell(0,0,0))
        t:SetCell(0,0,0,c.Empty,b.Solid,o.NegZ)
        assert(read(0)==c.Empty and not t:GetWaterCell(0,0,0))
    "#).exec()
}

#[test]
fn terrain_thin_rotated_brushes_and_split_ball_conserve_volume() -> mlua::Result<()> {
    let (lua, _world) = spatial_test_world(vec![]);
    lua.load(r#"
        local t,m,v=workspace.Terrain,Enum.Material,Vector3.new
        local p=v(2,2,2)
        local cf=CFrame.new(p)*CFrame.Angles(.4,.7,.3)
        local region=Region3.new(Vector3.zero,v(4,4,4))
        local function check(volume)
            local _,o=t:ReadVoxels(region,4)
            assert(math.abs(o[1][1][1]-volume/64)<.0021,tostring(o[1][1][1]))
            t:Clear()
        end
        t:FillBall(p,.6,m.Rock)
        check(4*math.pi*.6^3/3)
        t:FillCylinder(cf,2,.4,m.Rock)
        check(2*math.pi*.4^2)
        t:FillBlock(cf,v(2,.2,2),m.Rock)
        check(.8)
        t:FillWedge(cf,v(2,.2,2),m.Rock)
        check(.4)
        t:FillBall(Vector3.zero,.75,m.Rock)
        local _,o=t:ReadVoxels(Region3.new(v(-4,-4,-4),v(4,4,4)),4)
        for x=1,2 do for y=1,2 do for z=1,2 do
            assert(math.abs(o[x][y][z]-math.pi*.75^3/384)<.0021,tostring(o[x][y][z]))
        end end end
    "#).exec()
}

#[test]
fn terrain_round_trip_preserves_native_overhangs_and_spares_sparse_capacity() -> mlua::Result<()> {
    let (lua, _world) = spatial_test_world(vec![json!({
        "id":"terrain","class_name":"Terrain","name":"Terrain","parent":"ws",
        "properties":{"CollisionGeometry":{
            "kind":"voxel_grid","origin":[-8,0,0],"cell_size":[4,2,4],
            "dimensions":[2,2,1],"occupancy":[false,true,false,true],
            "materials":[896,896,1296,1296]
        }}
    })]);
    lua.load(r#"
        local t,m,v = workspace.Terrain,Enum.Material,Vector3.new
        local r = Region3.new(v(-8,0,0),v(0,4,4))
        local function check()
            local hit=workspace:Raycast(v(-6,-1,2),v(0,8,0))
            assert(hit and hit.Position.Y==2 and hit.Material==m.Rock,"overhang changed")
        end
        check()
        local mats,occ=t:ReadVoxels(r,4)
        t:WriteVoxels(r,4,mats,occ)
        check()
        t:FillRegion(Region3.new(Vector3.zero,v(256,128,128)),4,m.Grass)
        local vi=Vector3int16.new
        local copy=t:CopyRegion(Region3int16.new(vi(-2,0,0),vi(0,1,1)))
        t:PasteRegion(copy,vi(-2,0,0),false)
        t:PasteRegion(copy,vi(-2,0,0),true)
        check()
        local channels=t:ReadVoxelChannels(r,4,{"SolidMaterial","SolidOccupancy","LiquidOccupancy"})
        t:WriteVoxelChannels(r,4,channels)
        t:WriteVoxels(r,4,mats,occ)
        check()
        channels.SolidMaterial[2][1][1]=m.Brick
        assert(not pcall(function() t:WriteVoxelChannels(r,4,channels) end))
        assert(t:ReadVoxels(r,4)[2][1][1]==m.Sand)
        t:FillRegion(Region3.new(Vector3.zero,v(4,4,4)),4,m.Air)
        t:WriteVoxelChannels(r,4,channels)
        assert(t:ReadVoxels(r,4)[2][1][1]==m.Brick)
        check()
    "#).exec()
}

#[test]
fn terrain_snapshot_reads_resample_mixed_cells_and_preserve_unwritten_channels() -> mlua::Result<()> {
    let (lua, _world) = spatial_test_world(vec![json!({
        "id":"terrain","class_name":"Terrain","name":"Terrain","parent":"ws",
        "properties":{"CollisionGeometry":{
            "kind":"voxel_grid","origin":[-4,0,0],"cell_size":[4,2,4],
            "dimensions":[3,2,1],"occupancy":[true,true,true,false,false,false],
            "materials":[{"$enum":{"type":"Material","value":896}},2048,2048,1280,1280,1280]
        }}
    })]);
    lua.load(r#"
        local t,m,v = workspace.Terrain,Enum.Material,Vector3.new
        local r = Region3.new(v(-4,0,0),v(8,4,4))
        local mat,occ = t:ReadVoxels(r,4)
        assert(mat[1][1][1]==m.Rock and math.abs(occ[1][1][1]-.5)<.005,"rock")
        assert(mat[2][1][1]==m.Water and math.abs(occ[2][1][1]-.5)<.005,"water")
        assert(mat[3][1][1]==m.Air and occ[3][1][1]==0,"hole")
        local channels = {"SolidMaterial","SolidOccupancy","LiquidOccupancy"}
        local a = t:ReadVoxelChannels(r,4,channels)
        assert(a.SolidMaterial[2][1][1]==m.Air and a.SolidOccupancy[2][1][1]==0)
        assert(math.abs(a.LiquidOccupancy[1][1][1]-.5)<.005)
        t:WriteVoxelChannels(Region3.new(v(-4,0,0),v(0,4,4)),4,{LiquidOccupancy={{{.25}}}})
        local b = t:ReadVoxelChannels(r,4,channels)
        assert(b.SolidMaterial[1][1][1]==m.Rock and math.abs(b.SolidOccupancy[1][1][1]-.5)<.005)
        assert(math.abs(b.LiquidOccupancy[1][1][1]-.25)<.005)
        assert(math.abs(b.LiquidOccupancy[2][1][1]-.5)<.005)
    "#).exec()
}

#[test]
fn terrain_channel_edits_share_legacy_reads_water_and_collision_state() -> mlua::Result<()> {
    let (lua, _world) = spatial_test_world(vec![]);
    lua.load(
        r#"
        local t, m = workspace.Terrain, Enum.Material
        local reg = Region3.new(Vector3.new(-4,0,0),Vector3.new(4,4,8))
        local channels = {"SolidMaterial","SolidMaterialIndex","SolidOccupancy","LiquidOccupancy"}
        local empty = t:ReadVoxelChannels(reg,4,{"LiquidOccupancy"})
        assert(empty.Size == Vector3.new(2,1,2) and empty.SolidMaterial == nil)
        assert(empty.LiquidOccupancy[2][1][2] == 0 and t:CountCells() == 0)
        t:WriteVoxelChannels(reg,4,{
            SolidMaterial = {{{m.Sand,m.Air}},{{m.Rock,m.Air}}},
            SolidOccupancy = {{{0.5,0}},{{1,0}}},
            LiquidOccupancy = {{{0.25,0.8}},{{0.5,0}}}
        })
        local a = t:ReadVoxelChannels(reg,4,channels)
        assert(a.Size == Vector3.new(2,1,2) and t:CountCells() == 3)
        assert(a.SolidMaterial[1][1][1] == m.Sand and a.SolidMaterialIndex[1][1][1] == 6)
        assert(math.abs(a.SolidOccupancy[1][1][1] - 0.5) < 0.005)
        assert(math.abs(a.LiquidOccupancy[1][1][1] - 0.25) < 0.005)
        assert(a.SolidMaterial[1][1][2] == m.Air and a.SolidOccupancy[1][1][2] == 0)
        assert(math.abs(a.LiquidOccupancy[1][1][2] - 0.8) < 0.005)
        assert(a.SolidMaterial[2][1][1] == m.Rock and a.LiquidOccupancy[2][1][1] == 0)
        local mats, occs = t:ReadVoxels(reg,4)
        assert(mats[1][1][2] == m.Water and math.abs(occs[1][1][2]-0.8) < 0.005)
        assert(mats[1][1][1] == m.Sand and mats[2][1][1] == m.Rock)
        local from, dir = Vector3.new(-2,10,6), Vector3.new(0,-12,0)
        local p = RaycastParams.new()
        assert(workspace:Raycast(from,dir,p).Material == m.Water)
        p.IgnoreWater = true
        assert(workspace:Raycast(from,dir,p) == nil)
        a.SolidOccupancy[1][1][1] = 1
        t:WriteVoxelChannels(reg,4,{SolidOccupancy=a.SolidOccupancy})
        local b = t:ReadVoxelChannels(reg,4,channels)
        assert(b.LiquidOccupancy[1][1][1] == 0 and b.SolidMaterial[1][1][1] == m.Sand)
        assert(b.LiquidOccupancy[1][1][2] == a.LiquidOccupancy[1][1][2])
        b.LiquidOccupancy[1][1][2] = 0
        t:WriteVoxelChannels(reg,4,{LiquidOccupancy=b.LiquidOccupancy})
        assert(t:CountCells() == 2 and workspace:Raycast(from,dir) == nil)
        t:WriteVoxels(reg,4,mats,occs)
        local c = t:ReadVoxelChannels(reg,4,channels)
        assert(c.SolidMaterial[1][1][2] == m.Air and c.LiquidOccupancy[1][1][2] > 0.79)
        t:Clear()
        assert(t:CountCells() == 0)
    "#,
    )
    .exec()
}

#[test]
fn terrain_channel_slots_survive_replacement_and_track_repainting() -> mlua::Result<()> {
    let (lua, _world) = spatial_test_world(vec![]);
    lua.load(
        r#"
        local t, m = workspace.Terrain, Enum.Material
        local reg = Region3.new(Vector3.zero,Vector3.new(4,4,8))
        t:FillRegion(reg, 4, m.Rock)
        t:SetMaterialSlot(31, m.Rock, "", Color3.new(1,0,0))
        local channels = {"SolidMaterial","SolidMaterialIndex","SolidOccupancy"}
        local data = t:ReadVoxelChannels(reg,4,channels)
        assert(data.SolidMaterialIndex[1][1][1] == 8)
        data.SolidMaterialIndex[1][1][2] = 31
        t:WriteVoxelChannels(reg,4,{SolidMaterialIndex=data.SolidMaterialIndex})
        local b = t:ReadVoxelChannels(reg,4,channels)
        assert(b.SolidMaterialIndex[1][1][2] == 31 and b.SolidMaterial[1][1][2] == m.Grass)
        t:ReplaceMaterial(reg,4,m.Rock,m.Slate)
        t:ReplaceMaterial(reg,4,m.Grass,m.Air)
        local c = t:ReadVoxelChannels(reg,4,channels)
        assert(c.SolidMaterialIndex[1][1][1] == 3 and c.SolidMaterialIndex[1][1][2] == 31)
        local mats = t:ReadVoxels(reg,4)
        assert(mats[1][1][1] == m.Slate and mats[1][1][2] == m.Grass)
        t:ResetMaterialSlot(31)
        assert(t:GetMaterialSlot(31) == nil)
        assert(t:ReadVoxelChannels(reg,4,channels).SolidMaterialIndex[1][1][2] == 31)
        t:WriteVoxelChannels(reg,4,{SolidMaterial={{{m.Snow,m.Snow}}}})
        assert(t:ReadVoxelChannels(reg,4,channels).SolidMaterialIndex[1][1][2] == 10)
        t:Clear()
    "#,
    )
    .exec()
}

#[test]
fn terrain_invalid_channel_edits_are_atomic_and_bounds_must_align() -> mlua::Result<()> {
    let (lua, _world) = spatial_test_world(vec![]);
    lua.load(
        r#"
        local t, m = workspace.Terrain, Enum.Material
        local reg = Region3.new(Vector3.zero,Vector3.new(4,4,8))
        local bad = Region3.new(Vector3.new(1,0,0),Vector3.new(4,4,8))
        t:FillRegion(reg,4,m.Grass)
        local mats, occs = t:ReadVoxels(reg,4)
        assert(not pcall(function() t:ReadVoxels(bad,4) end))
        assert(not pcall(function() t:WriteVoxels(bad,4,mats,occs) end))
        assert(not pcall(function() t:FillRegion(bad,4,m.Air) end))
        assert(not pcall(function() t:ReplaceMaterial(bad,4,m.Grass,m.Air) end))
        assert(not pcall(function() t:ReadVoxelChannels(bad,4,{"SolidMaterial"}) end))
        assert(not pcall(function() t:ReadVoxelChannels(reg,2,{"SolidMaterial"}) end))
        assert(not pcall(function() t:ReadVoxelChannels(reg,4,{"Missing"}) end))
        assert(not pcall(function() t:WriteVoxelChannels(bad,4,{SolidMaterial=mats}) end))
        for _, invalid in {
            {Missing=mats}, {SolidMaterial={{{m.Sand}}}}, {SolidMaterial={{{m.Sand,m.Water}}}},
            {SolidMaterialIndex={{{3,63}}}}, {SolidMaterialIndex={{{3,64}}}},
            {SolidMaterialIndex={{{3,2.5}}}}, {SolidOccupancy = {{{0,0/0}}}},
            {SolidMaterialIndex={{{3,2}}},SolidMaterial=mats},
            {LiquidOccupancy={{{0,"not a number"}}}},
        } do
            assert(not pcall(function() t:WriteVoxelChannels(reg,4,invalid) end))
        end
        assert(t:CountCells()==2)
        local a = t:ReadVoxelChannels(reg,4,{"SolidMaterial","SolidOccupancy"})
        for i=1,2 do
            assert(a.SolidMaterial[1][1][i] == m.Grass and a.SolidOccupancy[1][1][i] == 1)
        end
        t:Clear()
    "#,
    )
    .exec()
}

#[test]
fn terrain_failed_fill_keeps_received_water_and_uses_only_real_air_slots() -> mlua::Result<()> {
    let (lua, _world) = spatial_test_world(vec![json!({
        "id":"terrain","class_name":"Terrain","name":"Terrain","parent":"ws",
        "properties":{"CollisionGeometry":{
            "kind":"voxel_grid","origin":[256,0,0],"cell_size":[4,4,4],
            "dimensions":[2,1,1],"occupancy":[true,false],"materials":[2048,896]
        }}
    })]);
    lua.load(r#"
        local t,v,m=workspace.Terrain,Vector3.new,Enum.Material
        t:FillRegion(Region3.new(Vector3.zero,v(256,128,128)),4,m.Grass)
        t:FillBlock(CFrame.new(2,2,2),v(4,4,4),m.Air)
        local r=Region3.new(v(256,0,0),v(264,4,4))
        assert(not pcall(function() t:FillRegion(r,4,m.Sand) end))
        local before=t:ReadVoxels(r,4)
        assert(before[1][1][1]==m.Water and before[2][1][1]==m.Air,"received layer lost")
        t:ReplaceMaterial(r,4,m.Air,m.Sand)
        local after=t:ReadVoxels(r,4)
        assert(after[1][1][1]==m.Water and after[2][1][1]==m.Sand,"water counted as air")
        -- Repainting a fraction of the existing water needs no sparse slot.
        t:FillBlock(CFrame.new(258,1,2),v(4,2,4),m.Water)
        t:FillRegion(Region3.new(v(256,0,0),v(260,4,4)),4,m.Water)
        assert(not pcall(function() t:FillBlock(CFrame.new(258,1,2),v(4,2,4),m.Air) end))
        assert(t:ReadVoxels(r,4)[1][1][1]==m.Water)
        -- Editing the earlier local cell without freeing it cannot pay for
        -- the received remainder. Neither edit should be visible on failure.
        assert(not pcall(function() t:FillBlock(CFrame.new(256,1,2),v(8,2,4),m.Air) end))
        local pair=Region3.new(v(252,0,0),v(260,4,4))
        local unchanged,levels=t:ReadVoxels(pair,4)
        assert(unchanged[1][1][1]==m.Grass and unchanged[2][1][1]==m.Water)
        assert(levels[1][1][1]==1 and levels[2][1][1]==1)
        -- The first cell needs a sparse remainder. The second releases
        -- its slot later in scan order, so the whole cut fits exactly.
        t:FillBlock(CFrame.new(261,2,2),v(6,4,4),m.Air)
        local result,occ=t:ReadVoxels(r,4)
        assert(result[1][1][1]==m.Water and math.abs(occ[1][1][1]-.5)<.005)
        assert(result[2][1][1]==m.Air and t:CountCells()==65536)
    "#).exec()
}

#[test]
fn terrain_full_grid_rejects_growth_but_allows_in_place_voxel_swaps() -> mlua::Result<()> {
    let (lua, _world) = spatial_test_world(vec![]);
    lua.load(
        r#"
        local t, m = workspace.Terrain, Enum.Material
        local all = Region3.new(Vector3.zero, Vector3.new(256,128,128))
        t:FillRegion(all,4,m.Grass)
        assert(t:CountCells() == 65536)
        -- Touch an existing cell first, then overflow on the second update.
        local overflow = Region3.new(Vector3.new(252,0,0),Vector3.new(260,4,4))
        local v,cf=Vector3.new,CFrame.new(256,2,2)
        for _,fill in {
            function() t:FillRegion(overflow,4,m.Rock) end,
            function() t:FillBlock(cf,v(8,4,4),m.Rock) end,
            function() t:FillWedge(cf,v(8,4,4),m.Rock) end,
            function() t:FillCylinder(cf,4,2,m.Rock) end,
            -- The disk extends only .1 studs into the next cell, missing
            -- all the old sample points but covering one occupancy unit.
            function() t:FillCylinder(CFrame.new(255,2,2),4,1.1,m.Rock) end,
            function() t:FillBall(cf.Position,2,m.Rock) end,
        } do
            local ok,msg=pcall(fill)
            assert(not ok and string.find(msg,"sparse voxel cell limit"),tostring(msg))
            local after=t:ReadVoxels(overflow,4)
            assert(after[1][1][1]==m.Grass and after[2][1][1]==m.Air,"partial fill")
        end
        -- A bounding box crossing the limit is legal if no new voxel is occupied.
        t:FillCylinder(CFrame.new(255,2,2)*CFrame.Angles(0,.785,0),4,.9,m.Rock)
        assert(t:ReadVoxels(overflow,4)[1][1][1]==m.Rock)
        t:FillBlock(CFrame.new(254,2,2),v(4,4,4),m.Grass)
        t:FillBlock(CFrame.new(2,2,2),v(4,4,4),m.Air)
        local holes=Region3.new(v(256,0,0),v(264,4,4))
        assert(not pcall(function() t:ReplaceMaterial(holes,4,m.Air,m.Rock) end))
        assert(t:CountCells()==65535 and t:ReadVoxels(holes,4)[1][1][1]==m.Air)
        t:FillBlock(CFrame.new(2,2,2),v(4,4,4),m.Grass)
        local add, full = {{{m.Rock}},{{m.Sand}}}, {{{1}},{{1}}}
        assert(not pcall(function() t:WriteVoxels(overflow,4,add,full) end))
        assert(t:ReadVoxels(overflow,4)[1][1][1] == m.Grass)
        local edge = Region3.new(Vector3.new(-4,0,0),Vector3.new(4,4,4))
        local mats, occs = {{{m.Rock}},{{m.Sand}}}, {{{1}},{{1}}}
        assert(not pcall(function() t:WriteVoxels(edge,4,mats,occs) end))
        assert(not pcall(function()
            t:WriteVoxelChannels(edge,4,{SolidMaterial=mats,SolidOccupancy=occs})
        end))
        local original = t:ReadVoxels(edge,4)
        assert(original[1][1][1] == m.Air and original[2][1][1] == m.Grass)
        mats[2][1][1] = m.Air
        t:WriteVoxelChannels(edge,4,{SolidMaterial=mats,SolidOccupancy=occs})
        local result = t:ReadVoxels(edge,4)
        assert(result[1][1][1] == m.Rock and result[2][1][1] == m.Air)
        assert(t:CountCells() == 65536)
        t:Clear()
    "#,
    )
    .exec()
}

#[test]
fn replace_material_respects_snapshot_layers_holes_and_local_edits() -> mlua::Result<()> {
    let (lua, _world) = spatial_test_world(vec![json!({
        "id":"terrain","class_name":"Terrain","name":"Terrain","parent":"ws",
        "properties":{"CollisionGeometry":{
            "kind":"voxel_grid","origin":[-8,0,0],"cell_size":[8,2,4],
            "dimensions":[3,2,1],"occupancy":[true,true,true,false,false,false],
            "materials":[896,2048,896,2048,896,896]
        }}
    })]);
    lua.load(r#"
        local t,m,v = workspace.Terrain,Enum.Material,Vector3.new
        local r=Region3.new(v(-4,0,0),v(16,4,4))
        local function hit(x)
            local h=workspace:Raycast(v(x,8,2),v(0,-12,0))
            return h and h.Material
        end
        t:FillBlock(CFrame.new(6,2,2),v(4,4,4),m.Grass)
        t:ReplaceMaterial(r,4,m.Water,m.Ice)
        assert(hit(-2)==m.Ice and hit(-6)==m.Water,"clipped water")
        t:ReplaceMaterial(r,4,m.Rock,m.Sand)
        assert(hit(2)==m.Sand and hit(6)==m.Grass,"rock and override")
        t:ReplaceMaterial(r,4,m.Ice,m.Air)
        assert(hit(-2)==m.Sand,"lower layer lost")
        t:ReplaceMaterial(r,4,m.Air,m.Slate)
        assert(hit(10)==m.Slate and hit(14)==m.Slate,"unfilled holes")
        assert(hit(-2)==m.Sand and hit(2)==m.Sand and hit(6)==m.Grass,"air overwrote solids")
        local mat,occ=t:ReadVoxels(r,4)
        assert(mat[1][1][1]==m.Sand and math.abs(occ[1][1][1]-.5)<.005)
        t:ReplaceMaterial(r,4,m.Sand,m.Air)
        assert(not hit(-2) and not hit(2) and t:CountCells()==4)
    "#).exec()
}

#[test]
fn terrain_region_limits_cross_axis_expansion_before_copy() -> mlua::Result<()> {
    let (lua, _world) = spatial_test_world(vec![json!({
        "id":"terrain","class_name":"Terrain","name":"Terrain","parent":"ws",
        "properties":{"CollisionGeometry":{
            "kind":"voxel_grid","origin":[0,0,0],"cell_size":[40000,0.00390625,4],
            "dimensions":[1,1024,1],"occupancy":vec![true;1024],"material":896
        }}
    })]);
    lua.load(r#"
        local t,vi = workspace.Terrain,Vector3int16.new
        local ok,msg=pcall(function() t:CopyRegion(t.MaxExtents) end)
        assert(not ok and string.find(msg,"expansion limit"))
        local r=Region3.new(Vector3.zero,Vector3.new(40000,4,4))
        for _,call in {
            function() t:ReadVoxels(r,4) end,
            function() t:WriteVoxels(r,4,{},{}) end,
            function() t:WriteVoxelChannels(r,4,{}) end,
            function() t:ReadVoxelChannels(r,4,{"SolidMaterial"}) end,
            function() t:ReadVoxelsAsync_beta(r,4,{"SolidOccupancy"}) end,
            function() t:FillRegion(r,4,Enum.Material.Air) end,
            function() t:ReplaceMaterial(r,4,Enum.Material.Air,Enum.Material.Sand) end,
        } do
            local ok,msg=pcall(call)
            assert(not ok and string.find(msg,"expansion limit"),tostring(msg))
        end
        local small=t:CopyRegion(Region3int16.new(vi(0,0,0),vi(1,1,1)))
        t:Clear()
        t:PasteRegion(small,vi(0,0,0),true)
        assert(t:CountCells()==1)
    "#).exec()
}

#[test]
fn terrain_stats_include_backing_grids_edits_and_retained_regions() -> mlua::Result<()> {
    let (lua, world) = spatial_test_world(vec![json!({
        "id":"terrain","class_name":"Terrain","name":"Terrain","parent":"ws",
        "properties":{"CollisionGeometry":{
            "kind":"voxel_grid","origin":[0,0,0],"cell_size":[4,4,4],
            "dimensions":[8,1,1],"occupancy":vec![true;8],"materials":vec![896;8]
        }}
    })]);
    lua.load(r#"
        local stats, t = game:GetService("Stats"), workspace.Terrain
        local function bytes() return stats:GetMemoryUsageMbForTag(19)*1048576 end
        local original = bytes()
        assert(original > 0)
        t:FillBlock(CFrame.new(2,2,2), Vector3.new(4,4,4), Enum.Material.Sand)
        local edited = bytes()
        assert(edited > original)
        local copy = t:CopyRegion(t.MaxExtents)
        local payload = bytes() - edited
        assert(payload > 0)
        t:Clear()
        assert(bytes() >= original + payload and bytes() < edited + payload)
        local retained = bytes()
        copy:Destroy()
        assert(bytes() == retained)
    "#).exec()?;
    let before = super::terrain_voxels::storage_bytes(&world);
    let mut w = world.borrow_mut();
    let ids = w.nodes.class_ids("TerrainRegion");
    assert_eq!(w.forget_destroyed(&ids), 1);
    drop(w);
    assert!(super::terrain_voxels::storage_bytes(&world) < before);
    Ok(())
}

#[test]
fn terrain_region_round_trip_includes_snapshot_and_local_overrides() -> mlua::Result<()> {
    let (lua, _world) = spatial_test_world(vec![json!({
        "id":"terrain","class_name":"Terrain","name":"Terrain","parent":"ws",
        "properties":{"CollisionGeometry":{
            "kind":"voxel_grid","origin":[-6,0,0],"cell_size":[4,2,4],
            "dimensions":[3,2,1],"occupancy":[true,true,true,true,false,false],
            "materials":[896,2048,896,2048,896,896]
        }}
    })]);
    lua.load(r#"
        local t,m,v,vi = workspace.Terrain,Enum.Material,Vector3.new,Vector3int16.new
        assert(t:CountCells()==3,"misaligned cells")
        t:FillBlock(CFrame.new(-6,2,2),v(4,4,4),m.Sand)
        t:FillBlock(CFrame.new(10,2,2),v(4,4,4),m.Grass)
        assert(t:CountCells()==4,"overrides counted twice")
        local all=t:CopyRegion(t.MaxExtents)
        local clip=t:CopyRegion(Region3int16.new(vi(-1,0,0),vi(1,1,1)))
        t:Clear()
        assert(t:CountCells()==0,"snapshot survived Clear")
        assert(not workspace:Raycast(v(-2,8,2),v(0,-12,0)),"ghost collider")
        t:PasteRegion(clip,vi(4,1,0),true)
        assert(t:CountCells()==2,"clipped copy")
        local a=t:ReadVoxelChannels(Region3.new(v(16,4,0),v(24,8,4)),4,
            {"SolidMaterial","SolidOccupancy","LiquidOccupancy"})
        assert(a.SolidMaterial[1][1][1]==m.Rock and math.abs(a.LiquidOccupancy[1][1][1]-.5)<.005)
        assert(math.abs(a.SolidOccupancy[2][1][1]-.25)<.005 and math.abs(a.LiquidOccupancy[2][1][1]-.25)<.005)
        t:PasteRegion(all,t.MaxExtents.Min,true)
        assert(t:CountCells()==4)
        local mat=t:ReadVoxels(Region3.new(v(-8,0,0),v(12,4,4)),4)
        assert(mat[1][1][1]==m.Sand and mat[2][1][1]==m.Rock and mat[5][1][1]==m.Grass)
    "#).exec()
}

#[test]
fn terrain_max_extents_defaults_and_full_sparse_snapshot_restore() -> mlua::Result<()> {
    let (lua, _world) = spatial_test_world(vec![]);
    lua.load(
        r#"
        local t, m = workspace.Terrain, Enum.Material
        assert(t.IsSmooth and typeof(t.MaxExtents) == "Region3int16")
        local bounds = t.MaxExtents
        assert(bounds.Min == Vector3int16.new(-32000,-32000,-32000))
        assert(bounds.Max == Vector3int16.new(32000,32000,32000))
        assert(not pcall(function() t.MaxExtents = bounds end))
        assert(t.WaterColor == Color3.new(0.05,0.33,0.36))
        assert(t.WaterReflectance == 1 and math.abs(t.WaterTransparency-0.3)<1e-6)
        assert(t.WaterWaveSpeed == 10 and math.abs(t.WaterWaveSize-0.15)<1e-6)
        t:FillRegion(Region3.new(Vector3.zero,Vector3.new(4,4,4)),4,m.Grass)
        local snapshot = t:CopyRegion(bounds)
        assert(snapshot:IsA("TerrainRegion") and snapshot.Parent == nil and snapshot.IsSmooth)
        assert(snapshot.SizeInCells == Vector3.new(64000,64000,64000))
        assert(not pcall(function() snapshot.SizeInCells = Vector3.one end))
        t:Clear()
        t:FillBlock(CFrame.new(10,6,14),Vector3.new(4,4,4),m.Sand)
        t:PasteRegion(snapshot, bounds.Min, true)
        assert(t:CountCells() == 1 and workspace:Raycast(Vector3.new(2,6,2),Vector3.new(0,-8,0)).Material == m.Grass)
        snapshot:Destroy()
        t:Clear()
    "#,
    )
    .exec()
}

#[test]
fn terrain_copy_paste_preserves_mixed_cells_and_ignores_air_when_requested() -> mlua::Result<()> {
    let (lua, _world) = spatial_test_world(vec![]);
    lua.load(
        r#"
        local t, m, vi = workspace.Terrain, Enum.Material, Vector3int16.new
        local src = Region3.new(Vector3.new(-8,0,0),Vector3.new(4,4,4))
        t:SetMaterialSlot(45,m.Mud,"",Color3.new(1,0,0))
        t:WriteVoxelChannels(src,4,{
            SolidMaterialIndex={{{45}},{{0}},{{0}}},
            SolidOccupancy={{{0.5}},{{0}},{{0}}},
            LiquidOccupancy={{{0.3}},{{0}},{{1}}},
        })
        local original = t:CopyRegion(Region3int16.new(vi(-2,0,0),vi(1,1,1)))
        assert(original.SizeInCells == Vector3.new(3,1,1))
        local snapshot = original:Clone()
        original:Destroy()
        t:Clear()
        local dst = Region3.new(Vector3.new(12,4,0),Vector3.new(24,8,4))
        t:FillRegion(dst,4,m.Rock)
        t:PasteRegion(snapshot,vi(3,1,0),false)
        local a = t:ReadVoxelChannels(dst,4,{"SolidMaterialIndex","SolidOccupancy","LiquidOccupancy"})
        assert(a.SolidMaterialIndex[1][1][1] == 45 and math.abs(a.LiquidOccupancy[1][1][1]-0.3)<0.005)
        assert(math.abs(a.SolidOccupancy[1][1][1]-0.5)<0.005 and a.LiquidOccupancy[3][1][1] == 1)
        assert(a.SolidMaterialIndex[2][1][1] == 8 and t:CountCells() == 3)
        t:PasteRegion(snapshot,vi(3,1,0),true)
        assert(t:CountCells() == 2)
        local mats = t:ReadVoxels(dst,4)
        assert(mats[1][1][1] == m.Grass and mats[2][1][1] == m.Air and mats[3][1][1] == m.Water)
        assert(not pcall(function() t:CopyRegion(src) end))
        assert(not pcall(function() t:PasteRegion(snapshot,Vector3.zero,true) end))
        assert(not pcall(function() t:PasteRegion(Instance.new("Folder"),vi(0,0,0),true) end))
        assert(t:CountCells()==2)
        t:Clear()
    "#,
    )
    .exec()
}

#[test]
fn terrain_fill_shapes_read_write_voxels_replace_material_and_air_carving() -> mlua::Result<()> {
    let (lua, world) = spatial_test_world(vec![]);
    let ok: bool = lua
        .load(
            r#"
            local terrain = workspace.Terrain

            -- 1. FillBlock (grid-aligned 8x4x8 = 2x1x2 = 4 cells) + Air carving
            terrain:FillBlock(CFrame.new(4, 2, 4), Vector3.new(8, 4, 8), Enum.Material.Rock)
            assert(terrain:CountCells() == 4)
            terrain:FillBlock(CFrame.new(2, 2, 2), Vector3.new(4, 4, 4), Enum.Material.Air)
            assert(terrain:CountCells() == 3)

            -- 2. ReadVoxels returns 3D tables with .Size and exact materials/occupancies
            local region = Region3.new(Vector3.new(0, 0, 0), Vector3.new(8, 4, 8))
            local mats, occs = terrain:ReadVoxels(region, 4)
            assert(mats.Size == Vector3.new(2, 1, 2))
            assert(occs.Size == Vector3.new(2, 1, 2))
            assert(mats[1][1][1] == Enum.Material.Air and occs[1][1][1] == 0)
            assert(mats[2][1][1] == Enum.Material.Rock and math.abs(occs[2][1][1] - 1) < 1e-6)
            assert(mats[1][1][2] == Enum.Material.Rock and math.abs(occs[1][1][2] - 1) < 1e-6)
            assert(mats[2][1][2] == Enum.Material.Rock and math.abs(occs[2][1][2] - 1) < 1e-6)

            -- 3. WriteVoxels writes fractional occupancy & clears cells when Air or occupancy == 0
            mats[1][1][1] = Enum.Material.Sand
            occs[1][1][1] = 0.5
            mats[2][1][1] = Enum.Material.Air
            occs[2][1][1] = 1.0
            occs[1][1][2] = 0.0
            terrain:WriteVoxels(region, 4, mats, occs)
            assert(terrain:CountCells() == 2)

            local mats2, occs2 = terrain:ReadVoxels(region, 4)
            assert(mats2[1][1][1] == Enum.Material.Sand)
            assert(math.abs(occs2[1][1][1] - 0.5) < 0.01)
            assert(mats2[2][1][1] == Enum.Material.Air and occs2[2][1][1] == 0)
            assert(mats2[1][1][2] == Enum.Material.Air and occs2[1][1][2] == 0)
            assert(mats2[2][1][2] == Enum.Material.Rock and math.abs(occs2[2][1][2] - 1) < 1e-6)

            -- 4. ReplaceMaterial swaps Rock -> Grass, then Grass -> Air, and Air -> Slate
            terrain:ReplaceMaterial(region, 4, Enum.Material.Rock, Enum.Material.Grass)
            local mats3, _ = terrain:ReadVoxels(region, 4)
            assert(mats3[2][1][2] == Enum.Material.Grass)
            assert(mats3[1][1][1] == Enum.Material.Sand)

            terrain:ReplaceMaterial(region, 4, Enum.Material.Grass, Enum.Material.Air)
            assert(terrain:CountCells() == 1)

            terrain:Clear()
            assert(terrain:CountCells() == 0)

            -- 5. FillBall, FillCylinder, FillWedge, FillRegion
            terrain:FillBall(Vector3.new(20, 20, 20), 6, Enum.Material.Snow)
            local ballCells = terrain:CountCells()
            assert(ballCells > 4)
            local bm, bo = terrain:ReadVoxels(Region3.new(Vector3.new(20, 20, 20), Vector3.new(24, 24, 24)), 4)
            assert(bm[1][1][1] == Enum.Material.Snow and bo[1][1][1] > 0.9)

            terrain:Clear()
            terrain:FillCylinder(CFrame.new(2, 6, 2), 8, 2, Enum.Material.Concrete)
            assert(terrain:CountCells() >= 2)

            terrain:Clear()
            terrain:FillWedge(CFrame.new(2, 2, 2), Vector3.new(4, 4, 4), Enum.Material.Brick)
            assert(terrain:CountCells() == 1)
            local wm, wo = terrain:ReadVoxels(Region3.new(Vector3.zero, Vector3.new(4, 4, 4)), 4)
            assert(wm[1][1][1] == Enum.Material.Brick and wo[1][1][1] > 0.3 and wo[1][1][1] < 0.7)

            terrain:Clear()
            terrain:FillRegion(Region3.new(Vector3.new(0, 0, 0), Vector3.new(8, 8, 4)), 4, Enum.Material.Mud)
            assert(terrain:CountCells() == 4)

            -- Resolution != 4 and oversize ReadVoxels (> 32768 cells) error cleanly
            assert(not pcall(function() terrain:ReadVoxels(region, 2) end))
            assert(not pcall(function() terrain:WriteVoxels(region, 8, mats2, occs2) end))
            assert(not pcall(function() terrain:FillRegion(region, 1, Enum.Material.Mud) end))
            assert(not pcall(function() terrain:ReplaceMaterial(region, 2, Enum.Material.Mud, Enum.Material.Grass) end))
            local huge = Region3.new(Vector3.new(0, 0, 0), Vector3.new(160, 160, 160)) -- 40^3 = 64000 > 32768
            assert(not pcall(function() terrain:ReadVoxels(huge, 4) end))
            return true
        "#,
        )
        .eval()?;
    assert!(ok);
    let near = super::terrain_solid_aabb_near(&world, None, [0.0, 0.0, 0.0], [8.0, 8.0, 4.0], 8);
    assert_eq!(near.len(), 4);
    Ok(())
}

#[test]
fn raycast_sweeps_and_part_bounds_queries_hit_sparse_terrain_and_respect_ignore_water(
) -> mlua::Result<()> {
    let (lua, _world) = spatial_test_world(vec![]);
    let ok: bool = lua
        .load(
            r#"
            local function near(a, b, eps)
                assert(math.abs(a - b) < (eps or 1e-4), tostring(a) .. " ~= " .. tostring(b))
            end

            local terrain = workspace.Terrain
            -- Water layer at y in [0..4] (cell y = 0), Grass floor at y in [-4..0] (cell y = -1)
            terrain:FillBlock(CFrame.new(0, 2, 0), Vector3.new(16, 4, 16), Enum.Material.Water)
            terrain:FillBlock(CFrame.new(0, -2, 0), Vector3.new(16, 4, 16), Enum.Material.Grass)

            -- Default Raycast hits Water surface at y = 4
            local hitWater = workspace:Raycast(Vector3.new(2, 10, 2), Vector3.new(0, -20, 0))
            assert(hitWater ~= nil)
            assert(hitWater.Instance == terrain)
            assert(hitWater.Material == Enum.Material.Water)
            near(hitWater.Distance, 6.0)
            near(hitWater.Position.X, 2.0)
            near(hitWater.Position.Y, 4.0)
            near(hitWater.Position.Z, 2.0)
            near(hitWater.Normal.Y, 1.0)

            -- IgnoreWater = true skips Water voxels and hits Grass floor at y = 0
            local params = RaycastParams.new()
            params.IgnoreWater = true
            local hitGrass = workspace:Raycast(Vector3.new(2, 10, 2), Vector3.new(0, -20, 0), params)
            assert(hitGrass ~= nil)
            assert(hitGrass.Instance == terrain)
            assert(hitGrass.Material == Enum.Material.Grass)
            near(hitGrass.Distance, 10.0)
            near(hitGrass.Position.Y, 0.0)
            near(hitGrass.Normal.Y, 1.0)

            -- Blockcast & Spherecast & Shapecast also hit sparse Terrain and respect IgnoreWater
            local blockWater = workspace:Blockcast(CFrame.new(2, 10, 2), Vector3.new(2, 2, 2), Vector3.new(0, -20, 0))
            assert(blockWater ~= nil and blockWater.Instance == terrain and blockWater.Material == Enum.Material.Water)
            near(blockWater.Distance, 5.0)

            local blockGrass = workspace:Blockcast(CFrame.new(2, 10, 2), Vector3.new(2, 2, 2), Vector3.new(0, -20, 0), params)
            assert(blockGrass ~= nil and blockGrass.Instance == terrain and blockGrass.Material == Enum.Material.Grass)
            near(blockGrass.Distance, 9.0)

            local sphereGrass = workspace:Spherecast(Vector3.new(2, 10, 2), 1.0, Vector3.new(0, -20, 0), params)
            assert(sphereGrass ~= nil and sphereGrass.Instance == terrain and sphereGrass.Material == Enum.Material.Grass)
            near(sphereGrass.Distance, 9.0)

            local probe = Instance.new("Part", workspace)
            probe.Anchored = true
            probe.Size = Vector3.new(2, 2, 2)
            probe.CFrame = CFrame.new(2, 10, 2)
            local shapeGrass = workspace:Shapecast(probe, Vector3.new(0, -20, 0), params)
            assert(shapeGrass ~= nil and shapeGrass.Instance == terrain and shapeGrass.Material == Enum.Material.Grass)
            near(shapeGrass.Distance, 9.0)
            probe:Destroy()

            -- GetPartBoundsInBox & GetPartBoundsInRadius include Terrain ONLY where solid voxels overlap!
            local inSolidBox = workspace:GetPartBoundsInBox(CFrame.new(2, -2, 2), Vector3.new(2, 2, 2))
            assert(#inSolidBox == 1 and inSolidBox[1] == terrain)

            local inWaterOnlyBox = workspace:GetPartBoundsInBox(CFrame.new(2, 2, 2), Vector3.new(2, 2, 2))
            assert(#inWaterOnlyBox == 0)

            local inFarBox = workspace:GetPartBoundsInBox(CFrame.new(100, 0, 0), Vector3.new(4, 4, 4))
            assert(#inFarBox == 0)

            local inSolidRadius = workspace:GetPartBoundsInRadius(Vector3.new(2, 0.5, 2), 1.0)
            assert(#inSolidRadius == 1 and inSolidRadius[1] == terrain)

            local inFarRadius = workspace:GetPartBoundsInRadius(Vector3.new(2, 6.0, 2), 1.0)
            assert(#inFarRadius == 0)

            -- Clearing Terrain removes all raycast and overlap hits
            terrain:Clear()
            assert(workspace:Raycast(Vector3.new(2, 10, 2), Vector3.new(0, -20, 0)) == nil)
            assert(#workspace:GetPartBoundsInBox(CFrame.new(2, -2, 2), Vector3.new(2, 2, 2)) == 0)
            return true
        "#,
        )
        .eval()?;
    assert!(ok);
    Ok(())
}

#[test]
fn region_ignore_rejects_matching_ids_from_another_world() -> mlua::Result<()> {
    let (lua, _local) = spatial_test_world(vec![]);
    let (_other_lua, other) = spatial_test_world(vec![]);
    lua.globals().set("foreign", super::world::instance(&lua, &other, "ws")?)?;
    lua.load(r#"
        local region = Region3.new(-Vector3.one, Vector3.one)
        for _, name in ipairs({"FindPartsInRegion3", "IsRegion3Empty"}) do
            local ok, message = pcall(workspace[name], workspace, region, foreign)
            assert(not ok and string.find(tostring(message), "another world"), name)
            workspace[name](workspace, region, workspace)
        end
    "#).exec()
}

#[test]
fn capped_overlap_queries_keep_the_sorted_prefix() -> mlua::Result<()> {
    let (lua, _ctx) = spatial_test_world(vec![]);
    lua.load(r#"
        local size = Vector3.one * 8
        local region = Region3.new(-size, size)
        local source = Instance.new("Part", workspace)
        source.Size = size
        for i=1,100 do
            local p = Instance.new("Part", workspace)
            p.CFrame = CFrame.new()
        end
        local params = OverlapParams.new()
        for _, query in ipairs({
            function() return workspace:GetPartsInPart(source, params) end,
            function() return workspace:GetPartBoundsInBox(CFrame.new(), size, params) end,
            function() return workspace:GetPartBoundsInRadius(Vector3.zero, 8, params) end,
            function() return workspace:FindPartsInRegion3(region, nil,
                params.MaxParts == 0 and math.huge or params.MaxParts) end,
        }) do
            params.MaxParts = 0
            local all = query()
            assert(#all >= 100)
            for _, limit in ipairs({1, 3, 20, 99, 110}) do
                params.MaxParts = limit
                local capped = query()
                assert(#capped == math.min(limit, #all))
                for i, part in ipairs(capped) do assert(part == all[i]) end
            end
        end
    "#).exec()
}

#[test]
fn cached_bounds_queries_follow_moves_limits_and_deletion() -> mlua::Result<()> {
    let (lua, ctx) = spatial_test_world(vec![]);
    lua.load(r#"
        local v = Vector3.new
        local function part(x)
            local p=Instance.new("Part", workspace)
            p.Anchored=true
            p.Size=v(2,2,2)
            p.Position=v(x,0,0)
            return p
        end
        for i=1,540 do part(500+i*10) end
        a,b=part(0),part(200)
        local params=OverlapParams.new()
        local region=Region3.new(v(-5,-5,-5),v(5,5,5))
        function checkBounds(expected, limit)
            params.MaxParts=limit or 0
            local box=workspace:GetPartBoundsInBox(CFrame.new(),v(10,10,10),params)
            local sphere=workspace:GetPartBoundsInRadius(Vector3.zero,5,params)
            local hits=workspace:FindPartsInRegion3(region,nil,limit or 10)
            assert(#box==#expected and #sphere==#expected and #hits==#expected)
            for i,p in ipairs(expected) do
                assert(box[i]==p and sphere[i]==p and hits[i]==p)
            end
            assert(workspace:IsRegion3Empty(region)==(#expected==0))
        end
        checkBounds({a})
    "#).exec()?;
    {
        let w = ctx.borrow();
        let cache = w.ray_cache.borrow();
        let window = cache.window.as_ref().unwrap();
        assert!(window.populated);
        assert_eq!(window.rows.len(), 1);
    }
    lua.load(r#"
        b.Position=Vector3.new(3,0,0)
        checkBounds({a,b})
        checkBounds({a},1)
        a:Destroy()
        checkBounds({b})
        b.Position=Vector3.new(200,0,0)
        checkBounds({})
    "#).exec()
}

#[test]
fn nearby_shape_casts_skip_distant_rows_and_follow_moves() -> mlua::Result<()> {
    let parts = (0..640).map(|i| {
        let name = format!("block{i}");
        json!({"id":name,"class_name":"Part","name":name,"parent":"ws","properties":{
            "CFrame":{"$cframe":{"position":[i*100,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}},
            "Size":{"$vector3":[4,4,4]},"CollisionGroup":"Default","CanQuery":true,
            "CanCollide":true,"Anchored":true,"Material":{"$enum":{"type":"Material","value":256}}
        }})
    }).collect();
    let (lua, ctx) = spatial_test_world(parts);
    lua.load(r#"
        local v=Vector3.new
        function check(expected)
            local hit=workspace:Blockcast(CFrame.new(0,10,0),Vector3.one,v(0,-20,0))
            assert(hit and hit.Instance==expected)
        end
        check(workspace.block0)
        check(workspace.block0)
    "#).exec()?;
    super::STRICT_VISITS.with(|v| v.set(0));
    lua.load("for i=1,32 do check(workspace.block0) end").exec()?;
    assert_eq!(super::STRICT_VISITS.with(|v| v.get()), 32);
    lua.load(r#"
        workspace.block639.CFrame=CFrame.new(0,6,0)
        check(workspace.block639)
        check(workspace.block639)
        workspace.block639:Destroy()
        check(workspace.block0)
        check(workspace.block0)
        probe=Instance.new("Part",workspace)
        probe.Anchored=true
        probe.Position=Vector3.zero
        function overlap()
            local hits=workspace:GetPartsInPart(probe)
            assert(#hits==1 and hits[1]==workspace.block0)
            assert(workspace:ArePartsTouchingOthers({probe}))
        end
        overlap()
        overlap()
    "#).exec()?;
    super::STRICT_VISITS.with(|v| v.set(0));
    lua.load("for i=1,16 do overlap() end").exec()?;
    assert_eq!(super::STRICT_VISITS.with(|v| v.get()), 32);

    // A distant malformed part is irrelevant to rays but requires the
    // strict path to fall back, even when a ray warmed the same region.
    let world = ctx.borrow();
    let bounds = super::WorldAabb { low: [-5.; 3], high: [5.; 3] };
    {
        let mut cache = world.ray_cache.borrow_mut();
        cache.window = None;
        cache.parts.iter_mut().find(|p| &*p.id == "block638").unwrap().strict_shape = -1;
    }
    assert!(!super::RayCache::select_window(&world, bounds, false));
    for strict in [false, true] {
        assert!(super::RayCache::select_window(&world, bounds, strict));
        let cache = world.ray_cache.borrow();
        assert_eq!(cache.candidates(true).any(|p| &*p.id == "block638"), strict);
    }
    Ok(())
}

#[test]
fn cached_shape_queries_follow_part_churn_and_keep_tie_order() -> mlua::Result<()> {
    let (lua, _) = spatial_test_world(vec![]);
    lua.load(r#"
        local v=Vector3.new
        for i=1,512 do Instance.new("Folder",workspace) end
        local function part(x)
            local p=Instance.new("Part",workspace)
            p.Anchored=true
            p.Size=v(2,2,2)
            p.Position=v(x,10,0)
            return p
        end
        local spare=part(-10)
        local a,b=part(8),part(8)
        local function cast()
            return workspace:Blockcast(CFrame.new(0,10,0),Vector3.one,v(12,0,0))
        end
        local winner=cast().Instance
        assert(winner==a or winner==b)
        spare:Destroy()
        assert(cast().Instance==winner,"row swap changed tie")
        local query=part(8)
        local before=workspace:GetPartsInPart(query)
        assert(#before==2 and before[1]==winner)
        assert(workspace:ArePartsTouchingOthers({query}))
        a.Parent=nil
        b.Position=v(20,10,0)
        assert(not cast() or cast().Instance==query)
        assert(#workspace:GetPartsInPart(query)==0)
        assert(not workspace:ArePartsTouchingOthers({query}))
        query:Destroy()
        assert(not cast())
        a.Parent=workspace
        assert(cast().Instance==a)
        local closer=part(4)
        assert(cast().Instance==closer)
        closer:Destroy()
        assert(cast().Instance==a)
    "#).exec()
}

#[test]
fn spatial_queries_follow_scale_batches_without_a_physics_step() -> mlua::Result<()> {
    let (lua, _world) = spatial_test_world(vec![]);
    lua.load(r#"
        local model = Instance.new("Model", workspace)
        model.WorldPivot = CFrame.identity
        local part = Instance.new("Part", model)
        part.Anchored = true
        part.Size = Vector3.new(2, 2, 2)
        part.Position = Vector3.new(8, 0, 0)
        local function probe(x, height)
            local hit = workspace:Raycast(Vector3.new(x, 10, 0), Vector3.new(0, -20, 0))
            local parts = workspace:GetPartBoundsInBox(CFrame.new(x, 0, 0), Vector3.one * .1)
            if height then
                assert(hit and hit.Instance == part and math.abs(hit.Position.Y - height) < 1e-5)
                assert(#parts == 1 and parts[1] == part)
            else
                assert(not hit and #parts == 0)
            end
        end
        probe(8, 1)
        local previous = 8
        for _, scale in {2, .5, 1} do
            model:ScaleTo(scale)
            probe(previous, nil)
            probe(8.75 * scale, scale)
            probe(9.25 * scale, nil)
            previous = 8 * scale
        end
    "#).exec()
}

#[test]
fn raycast_cache_follows_moved_destroyed_and_new_parts() -> mlua::Result<()> {
    let (lua, _world) = spatial_test_world(vec![]);
    let ok: bool = lua
        .load(
            r#"
            local down = Vector3.new(0, -50, 0)
            local a = Instance.new("Part")
            a.Anchored = true
            a.Size = Vector3.new(4, 1, 4)
            a.Position = Vector3.new(0, 0, 0)
            a.Parent = workspace
            local hit = workspace:Raycast(Vector3.new(0, 10, 0), down)
            assert(hit and hit.Instance == a and math.abs(hit.Position.Y - 0.5) < 1e-4)
            -- Moved: the next ray must use the new position, not the cached one.
            a.Position = Vector3.new(0, 3, 0)
            hit = workspace:Raycast(Vector3.new(0, 10, 0), down)
            assert(hit and math.abs(hit.Position.Y - 3.5) < 1e-4, "moved part")
            -- Resized and rotated.
            a.Size = Vector3.new(4, 5, 4)
            hit = workspace:Raycast(Vector3.new(0, 10, 0), down)
            assert(hit and math.abs(hit.Position.Y - 5.5) < 1e-4, "resized part")
            a.CFrame = CFrame.new(0, 3, 0) * CFrame.Angles(0, 0, math.rad(90))
            hit = workspace:Raycast(Vector3.new(0, 10, 0), down)
            assert(hit and math.abs(hit.Position.Y - 5) < 1e-4, "rotated part")
            -- A new part above it wins; destroying it brings the first back.
            local b = Instance.new("Part")
            b.Anchored = true
            b.Size = Vector3.new(4, 1, 4)
            b.Position = Vector3.new(0, 8, 0)
            b.Parent = workspace
            hit = workspace:Raycast(Vector3.new(0, 10, 0), down)
            assert(hit and hit.Instance == b, "new part")
            b:Destroy()
            hit = workspace:Raycast(Vector3.new(0, 10, 0), down)
            assert(hit and hit.Instance == a, "destroyed part")
            -- Unparented parts aren't hit; reparented ones are again.
            a.Parent = nil
            assert(workspace:Raycast(Vector3.new(0, 10, 0), down) == nil, "unparented part")
            a.Parent = workspace
            assert(workspace:Raycast(Vector3.new(0, 10, 0), down), "reparented part")
            -- The legacy API shares the cache.
            local part = workspace:FindPartOnRayWithIgnoreList(Ray.new(Vector3.new(0, 10, 0), down), {})
            assert(part == a)
            return true
        "#,
        )
        .eval()?;
    assert!(ok);
    Ok(())
}

/// The cache keeps rows by index (removal swaps the last row in): after many
/// creations, moves, rotations and destructions its answers equal those of a
/// cache built fresh from the same world.
#[test]
fn raycast_cache_after_churn_matches_a_fresh_cache() -> mlua::Result<()> {
    let (lua, world) = spatial_test_world(vec![]);
    let probe = r#"
        local out = {}
        for k = 1, 60 do
            local x, z = (k * 7) % 40 - 20, (k * 11) % 40 - 20
            local r = workspace:Raycast(Vector3.new(x + 0.3, 50, z + 0.1), Vector3.new(0.01 * (k % 5), -100, 0))
            local s = workspace:Raycast(Vector3.new(-40, (k % 9), z + 0.2), Vector3.new(100, 0.01, 0))
            for _, h in ipairs({r or false, s or false}) do
                table.insert(out, h and string.format("%s %.9f %.9f %.9f %.6f", h.Instance.Name,
                    h.Position.X, h.Position.Y, h.Position.Z, h.Normal.Y) or "nil")
            end
        end
        return table.concat(out, "\n")
    "#;
    lua.load(r#"
        local parts = {}
        for i = 1, 300 do
            local p = Instance.new(i % 7 == 0 and "WedgePart" or "Part")
            p.Name = "P" .. i
            p.Anchored = true
            if i % 11 == 0 and i % 7 ~= 0 then p.Shape = Enum.PartType.Ball end
            p.Size = Vector3.new(1 + i % 4, 1 + i % 3, 2)
            p.CFrame = CFrame.new((i * 13) % 40 - 20, i % 9, (i * 17) % 40 - 20) * CFrame.Angles(0, (i % 2) * i * 0.1, 0)
            p.Parent = workspace
            parts[i] = p
        end
        workspace:Raycast(Vector3.new(0, 50, 0), Vector3.new(0, -100, 0))
        for round = 1, 5 do
            for i = round, 300, 6 do
                if parts[i] then parts[i]:Destroy(); parts[i] = nil end
            end
            for i = round + 2, 300, 5 do
                if parts[i] then parts[i].CFrame = parts[i].CFrame * CFrame.Angles(0.2, 0, 0.1) + Vector3.new(0.5, 0, 0) end
            end
            for i = 1, 20 do
                local p = Instance.new("Part")
                p.Name = "R" .. round .. "_" .. i
                p.Anchored = true
                p.CFrame = CFrame.new(i * 2 - 20, round, -i)
                p.Parent = workspace
            end
            workspace:Raycast(Vector3.new(1, 50, 1), Vector3.new(0, -100, 0))
        end
    "#).exec()?;
    let cached: String = lua.load(probe).eval()?;
    *world.borrow().ray_cache.borrow_mut() = Default::default();
    let fresh: String = lua.load(probe).eval()?;
    assert_eq!(cached, fresh);
    assert!(cached.lines().filter(|l| *l != "nil").count() > 40, "{cached}");
    Ok(())
}

/// Rays whose origin is inside Terrain. Roblox ray-tests the terrain surface
/// one-sided, like the part a ray starts in: from inside water or solid voxels
/// the surface being left is not a hit, and faces between two filled voxels are
/// not surfaces at all. Each line is `case: material distance normalY` or `nil`.
#[test]
fn terrain_sweeps_skip_internal_faces_but_find_reentry_and_partial_layers() -> mlua::Result<()> {
    let (lua,_world) = spatial_test_world(vec![json!({
        "id":"terrain","class_name":"Terrain","name":"Terrain","parent":"ws",
        "properties":{"CollisionGeometry":{"kind":"voxel_grid","origin":[-8,0,0],
            "cell_size":[2,4,4],"dimensions":[4,1,1],"occupancy":[true,true,true,true],
            "materials":[896,896,896,896]}}
    })]);
    lua.load(r#"
        local t,m,v=workspace.Terrain,Enum.Material,Vector3.new
        t:FillBlock(CFrame.new(4,2,2),v(8,4,4),m.Sand)
        t:FillBlock(CFrame.new(14,2,2),v(4,4,4),m.Grass)
        local dry=RaycastParams.new()
        dry.IgnoreWater=true
        local probe=Instance.new("Part")
        probe.Size=v(1,1,1)
        local casts={
            function(p,d,r) return workspace:Spherecast(p,.5,d,r) end,
            function(p,d,r) return workspace:Blockcast(CFrame.new(p),v(1,1,1),d,r) end,
            function(p,d,r)
                probe.CFrame=CFrame.new(p)*CFrame.Angles(math.pi/6,0,0)
                return workspace:Shapecast(probe,d,r)
            end,
        }
        for _,cast in casts do
            local hit=cast(v(-7,2,2),v(24,0,0))
            assert(hit and hit.Material==m.Grass and math.abs(hit.Distance-18.5)<.001,
                tostring(hit and hit.Distance))
            assert(not cast(v(6,2,2),v(-20,0,0)),"reverse buried face")
        end
        t:FillBlock(CFrame.new(4,3,2),v(8,2,4),m.Water)
        for i,cast in casts do
            assert(not cast(v(1,3,2),v(6,0,0)),"water seam")
            assert(not cast(v(1,1,2),v(0,5,0)),"solid exit")
            local ground=cast(v(1,3,2),v(0,-4,0))
            assert(ground and ground.Material==m.Sand)
            local floor=cast(v(1,8,2),v(0,-10,0),dry)
            local halfHeight=i==3 and (1+math.sqrt(3))/4 or .5
            assert(floor and floor.Material==m.Sand and math.abs(floor.Distance-(6-halfHeight))<.01)
            local wall=cast(v(1,3,2),v(-4,0,0))
            assert(wall and wall.Material==m.Rock)
        end
    "#).exec()
}

#[test]
fn terrain_rays_cross_received_and_edited_seams_in_both_directions() -> mlua::Result<()> {
    let (lua,_world) = spatial_test_world(vec![json!({
        "id":"terrain","class_name":"Terrain","name":"Terrain","parent":"ws",
        "properties":{"CollisionGeometry":{"kind":"voxel_grid","origin":[-4,0,0],
            "cell_size":[2,4,4],"dimensions":[4,1,1],"occupancy":[true,true,true,true],
            "materials":[896,896,896,896]}}
    })]);
    lua.load(r#"
        local t,m,v=workspace.Terrain,Enum.Material,Vector3.new
        local dry=RaycastParams.new()
        dry.IgnoreWater=true
        local function ray(x,y,params)
            return workspace:Raycast(v(x,y,2),v(-3*x,0,0),params)
        end
        t:FillBlock(CFrame.new(2,2,2),v(4,4,4),m.Sand)
        assert(not ray(-1,1) and not ray(1,1),"internal solid seam")
        t:FillBlock(CFrame.new(2,3,2),v(4,2,4),m.Air)
        assert(not ray(-1,1) and not ray(1,1),"lower seam")
        local hit=ray(1,3)
        assert(hit.Material==m.Rock and hit.Distance==1,"exposed received wall")
        t:FillBlock(CFrame.new(2,3,2),v(4,2,4),m.Water)
        assert(not ray(-1,3),"leaving solid for water")
        assert(ray(1,3).Material==m.Rock and ray(1,3,dry).Material==m.Rock)
        t:FillBlock(CFrame.new(-2,2,2),v(4,4,4),m.Air)
        assert(ray(-1,1).Material==m.Sand and ray(-1,3).Material==m.Water)
        assert(not ray(-1,3,dry))
    "#).exec()
}

#[test]
fn raycast_starting_inside_terrain_skips_the_volume_it_starts_in() -> mlua::Result<()> {
    let (lua, _world) = spatial_test_world(vec![]);
    let got: String = lua
        .load(
            r#"
            local terrain = workspace.Terrain
            -- Water y in [0, 4], Grass y in [-12, 0] over x, z in [-8, 8];
            -- a separate Grass pillar at x in [12, 16], z in [0, 4], y in [-12, 0].
            terrain:FillBlock(CFrame.new(0, 2, 0), Vector3.new(16, 4, 16), Enum.Material.Water)
            terrain:FillBlock(CFrame.new(0, -6, 0), Vector3.new(16, 12, 16), Enum.Material.Grass)
            terrain:FillBlock(CFrame.new(14, -6, 2), Vector3.new(4, 12, 4), Enum.Material.Grass)
            local dry = RaycastParams.new()
            dry.IgnoreWater = true
            local out = {}
            local function case(name, origin, dir, params)
                local r = workspace:Raycast(origin, dir, params)
                if r == nil then
                    table.insert(out, name .. ": nil")
                else
                    assert(r.Instance == terrain)
                    table.insert(out, string.format("%s: %s %.3f %.0f", name, r.Material.Name, r.Distance, r.Normal.Y))
                end
            end
            -- control: from the air
            case("air_down", Vector3.new(2, 10, 2), Vector3.new(0, -20, 0))
            -- origin under water
            case("water_down", Vector3.new(2, 2, 2), Vector3.new(0, -20, 0))
            case("water_up", Vector3.new(2, 2, 2), Vector3.new(0, 20, 0))
            case("water_down_ignore", Vector3.new(2, 2, 2), Vector3.new(0, -20, 0), dry)
            case("water_up_ignore", Vector3.new(2, 2, 2), Vector3.new(0, 20, 0), dry)
            -- origin inside solid Grass, several voxels deep
            case("solid_down", Vector3.new(2, -6, 2), Vector3.new(0, -20, 0))
            case("solid_up", Vector3.new(2, -6, 2), Vector3.new(0, 20, 0))
            case("solid_up_ignore", Vector3.new(2, -6, 2), Vector3.new(0, 20, 0), dry)
            -- leaves the Grass at x = 8, crosses air, enters the pillar at x = 12
            case("solid_side", Vector3.new(2, -6, 2), Vector3.new(20, 0, 0))
            return table.concat(out, "\n")
        "#,
        )
        .eval()?;
    let want = "air_down: Water 6.000 1\n\
                water_down: Grass 2.000 1\n\
                water_up: nil\n\
                water_down_ignore: Grass 2.000 1\n\
                water_up_ignore: nil\n\
                solid_down: nil\n\
                solid_up: nil\n\
                solid_up_ignore: nil\n\
                solid_side: Grass 10.000 0";
    assert_eq!(got, want, "\n--- got ---\n{got}\n--- want ---\n{want}");
    Ok(())
}

#[test]
fn diagonal_shape_cast_reaches_offset_obstacles_in_a_million_cell_grid() -> mlua::Result<()> {
    let mut occupied=vec![false;1_000_000];
    occupied[(72*100+74)*100+72]=true;
    let (lua,_world)=spatial_test_world(vec![json!({
        "id":"terrain","class_name":"Terrain","name":"Terrain","parent":"ws",
        "properties":{"CollisionGeometry":{"kind":"voxel_grid","origin":[0,0,0],
            "cell_size":[1,1,1],"dimensions":[100,100,100],"occupancy":occupied,"material":896}}
    })]);
    lua.load(r#"
        local v=Vector3.new
        local a,b=v(-5,-5,-5),v(105,105,105)
        for _,pair in {{a,b},{b,a}} do
            local o,d=pair[1],pair[2]-pair[1]
            assert(not workspace:Raycast(o,d),"center line misses")
            local box=workspace:Blockcast(CFrame.new(o),v(1,5,1),d)
            assert(box and box.Material==Enum.Material.Rock,"offset box")
            local ball=workspace:Spherecast(o,2,d)
            assert(ball and ball.Material==Enum.Material.Rock,"offset sphere")
            assert(not workspace:Spherecast(o,.25,d),"small sphere misses")
        end
    "#).exec()
}

#[test]
fn wide_snapshot_sweeps_cover_all_expanded_box_contacts() -> mlua::Result<()> {
    let data=json!({"origin":[-5,-3,1],"cell_size":[2,1,0.5],"dimensions":[5,6,8],
        "occupancy":vec![true;240]});
    let grid=super::snapshot_grid(&data)?;
    for start in [[-7.,-5.,0.],[7.,5.,6.],[1.,0.,3.],[0.,-4.,2.25]] {
        for d in [[1.,1.,0.5],[-1.,-1.,-0.5],[0.,1.,0.],[2.,-1.,0.],[-2.,0.,0.5]] {
            for extent in [[0.5,2.,0.25],[3.,0.25,1.],[1.,1.,1.]] {
                let mut bounds=super::WorldAabb::from_ray(start,d,12.);
                for i in 0..3 {
                    bounds.low[i]-=extent[i];
                    bounds.high[i]+=extent[i];
                }
                let half=std::array::from_fn(|i|grid.cell_size[i]*0.5+extent[i]);
                let mut seen=[None;240];
                let mut last=0.;
                for (enter,i) in super::sweep_indices(&grid,start,d,12.,extent,bounds) {
                    assert!(seen[i].is_none() && enter>=last);
                    seen[i]=Some(enter);
                    last=enter;
                }
                for (i,enter) in seen.into_iter().enumerate(){
                    let xyz=[i/48,i/8%6,i%8];
                    let center=std::array::from_fn(|a|grid.origin[a]+(xyz[a] as f64+0.5)*grid.cell_size[a]);
                    let pose=CFrameValue::new(center,super::IDENTITY_ROT);
                    if let Some((hit,_))=ray_box(start,d,&pose,half,12.) {
                        assert!(enter.is_some_and(|time|time<=hit+1e-9),"late/missed {xyz:?} {start:?} {d:?} {extent:?}");
                    }
                }
            }
        }
    }
    Ok(())
}

#[test]
fn snapshot_ray_slabs_cover_every_box_hit_without_duplicates() -> mlua::Result<()> {
    let data=json!({"origin":[-5,-3,1],"cell_size":[2,1,0.5],"dimensions":[5,6,8],
        "occupancy":vec![true;240]});
    let grid=super::snapshot_grid(&data)?;
    let half=grid.cell_size.map(|v|v*0.5);
    for start in [[-7.,-5.,0.],[7.,5.,6.],[1.,0.,3.],[0.,-4.,2.25]] {
        for x in -2..=2 {
            for y in -2..=2 {
                for z in -2..=2 {
                    if [x,y,z]==[0;3] {continue;}
                    let d=[x as f64,y as f64,z as f64*0.5];
                    let mut seen=[false;240];
                    let mut last=0.;
                    for (enter,i) in super::ray_indices(&grid,start,d,12.) {
                        assert!(!seen[i] && enter>=last);
                        seen[i]=true;
                        last=enter;
                    }
                    for (i,visited) in seen.into_iter().enumerate() {
                        let xyz=[i/48,i/8%6,i%8];
                        let center=std::array::from_fn(|a|grid.origin[a]+(xyz[a] as f64+0.5)*grid.cell_size[a]);
                        let pose=CFrameValue::new(center,super::IDENTITY_ROT);
                        if ray_box(start,d,&pose,half,12.).is_some(){
                            assert!(visited,"missed {xyz:?} from {start:?} along {d:?}");
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

#[test]
fn snapshot_diagonal_rays_follow_crossed_slabs_and_keep_corner_hits() -> mlua::Result<()> {
    let n = 64usize;
    let mut occupied = vec![false; n*n*n];
    let idx = |x:usize,y:usize,z:usize| (x*n+y)*n+z;
    occupied[idx(55,55,55)] = true;
    let mut grid = json!({"origin":[-64,0,-16],"cell_size":[2,1,0.5],
        "dimensions":[n,n,n],"occupancy":occupied,"material":896});
    let norm = 5.25_f64.sqrt();
    let dir = [2./norm,1./norm,0.5/norm];
    let mut work = 0;
    let hit = super::ray_voxel_grid(&grid,[-66.,-1.,-16.5],dir,160.,false,&mut work)?.unwrap();
    assert!((hit.0-56.*norm).abs()<1e-8);
    assert_eq!(work,499,"diagonal ray work");
    let mut reverse_work=0;
    let back = super::ray_voxel_grid(&grid,[66.,65.,16.5],dir.map(|v|-v),160.,false,&mut reverse_work)?.unwrap();
    assert!((back.0-9.*norm).abs()<1e-8);
    assert!(reverse_work<work,"reverse ray did not stop at the first hit");
    grid["occupancy"][idx(55,55,55)]=json!(false);
    grid["occupancy"][idx(6,5,6)]=json!(true);
    let corner=super::ray_voxel_grid(&grid,[-64.,0.,-16.],dir,160.,false,&mut work)?.unwrap();
    assert!((corner.0-6.*norm).abs()<1e-8);
    Ok(())
}

#[test]
fn snapshot_query_work_is_local_and_air_never_blocks_casts() -> mlua::Result<()> {
    let grid=json!({"origin":[-64,0,-64],"cell_size":[1,1,1],"dimensions":[128,8,128],
        "occupancy":vec![true;131072],"material":896});
    let mut work=0;
    let hit=super::ray_voxel_grid(&grid,[0.,10.,0.],[0.,-1.,0.],4.,false,&mut work)?.unwrap();
    assert_eq!(hit.0,2.);
    assert_eq!(work,4,"short boundary ray stops after first layer");
    let bounds=super::WorldAabb{low:[-0.5,6.1,-0.5],high:[0.5,10.,0.5]};
    let mut sweep_work=0;
    let boxes=super::voxel_grid_cells(&grid,false,Some(bounds),&mut sweep_work)?
        .collect::<mlua::Result<Vec<_>>>()?;
    assert_eq!((sweep_work,boxes.len()),(8,8));
    let (lua,_world)=spatial_test_world(vec![json!({
        "id":"terrain","class_name":"Terrain","name":"Terrain","parent":"ws",
        "properties":{"CollisionGeometry":{"kind":"voxel_grid","origin":[0,0,0],"cell_size":[4,4,4],
            "dimensions":[1,3,1],"occupancy":[true,true,true],"materials":[896,2048,1792]}}
    })]);
    lua.load(r#"
        local v,m=Vector3.new,Enum.Material
        local p=RaycastParams.new()
        local o,d=v(2,16,2),v(0,-20,0)
        for _,ignore in {false,true} do
            p.IgnoreWater=ignore
            local expected=ignore and m.Rock or m.Water
            assert(workspace:Raycast(o,d,p).Material==expected,"ray")
            assert(workspace:Blockcast(CFrame.new(o),Vector3.one,d,p).Material==expected,"block")
            assert(workspace:Spherecast(o,.5,d,p).Material==expected,"sphere")
        end
    "#).exec()
}

#[test]
fn voxel_grid_ray_starting_inside_skips_the_volume_it_starts_in() {
    // 1 x 3 x 1 column of 2-stud cells: Grass y in [0, 4], Water y in [4, 6].
    let grass = json!({"$enum":{"type":"Material","value":256}});
    let water = json!({"$enum":{"type":"Material","value":2048}});
    let grid = json!({"origin":[0,0,0],"cell_size":[2,2,2],"dimensions":[1,3,1],
        "occupancy":[true,true,true],"materials":[grass.clone(),grass,water]});
    let mut work = 0;
    let cast = |o: [f64; 3], d: [f64; 3], ignore: bool, work: &mut usize| {
        super::ray_voxel_grid(&grid, o, d, 20.0, ignore, work).unwrap()
    };
    // From above: water surface at y = 6.
    let hit = cast([1.0, 10.0, 1.0], [0.0, -1.0, 0.0], false, &mut work).unwrap();
    assert!((hit.0 - 4.0).abs() < 1e-9 && hit.1 == [0.0, 1.0, 0.0]);
    // Under water, down: Grass top at y = 4.
    let hit = cast([1.0, 5.0, 1.0], [0.0, -1.0, 0.0], false, &mut work).unwrap();
    assert!((hit.0 - 1.0).abs() < 1e-9 && hit.1 == [0.0, 1.0, 0.0]);
    assert_eq!(hit.2["$enum"]["value"], 256);
    // Under water, up: nothing.
    assert!(cast([1.0, 5.0, 1.0], [0.0, 1.0, 0.0], false, &mut work).is_none());
    // Inside Grass, either way: nothing.
    assert!(cast([1.0, 1.0, 1.0], [0.0, -1.0, 0.0], false, &mut work).is_none());
    assert!(cast([1.0, 1.0, 1.0], [0.0, 1.0, 0.0], false, &mut work).is_none());
    assert!(cast([1.0, 1.0, 1.0], [0.0, 1.0, 0.0], true, &mut work).is_none());
}

/// Twelve triangles of an axis-aligned box. `flip` reverses the winding, so
/// the test also covers meshes whose triangles face inward.
fn mesh_box(center: [f64; 3], half: f64, base: usize, flip: bool) -> (Vec<[f64; 3]>, Vec<[usize; 3]>) {
    let vertices = [
        [-1.0, -1.0, -1.0],
        [1.0, -1.0, -1.0],
        [1.0, 1.0, -1.0],
        [-1.0, 1.0, -1.0],
        [-1.0, -1.0, 1.0],
        [1.0, -1.0, 1.0],
        [1.0, 1.0, 1.0],
        [-1.0, 1.0, 1.0],
    ]
    .map(|v| [center[0] + v[0] * half, center[1] + v[1] * half, center[2] + v[2] * half])
    .to_vec();
    let faces = [
        [0, 2, 1],
        [0, 3, 2],
        [4, 5, 6],
        [4, 6, 7],
        [0, 1, 5],
        [0, 5, 4],
        [3, 7, 6],
        [3, 6, 2],
        [0, 4, 7],
        [0, 7, 3],
        [1, 2, 6],
        [1, 6, 5],
    ]
    .map(|f| {
        let f = if flip { [f[0], f[2], f[1]] } else { f };
        f.map(|i| i + base)
    })
    .to_vec();
    (vertices, faces)
}

fn mesh_part(id: &str, name: &str, vertices: &[[f64; 3]], faces: &[[usize; 3]]) -> serde_json::Value {
    json!({
        "id":id,
        "class_name":"MeshPart",
        "name":name,
        "parent":"ws",
        "server_owned":true,
        "properties":{
            "CFrame":{"$cframe":{"position":[0,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}},
            "Size":{"$vector3":[4,4,4]},
            "Material":{"$enum":{"type":"Material","name":"Metal","value":1088}},
            "CanCollide":true,
            "CanQuery":true,
            "Anchored":true,
            "CollisionGeometry":{"kind":"triangle_mesh","vertices":vertices,"triangles":faces}
        }
    })
}

#[test]
fn capsule_queries_follow_rounded_ends_rotation_and_resizing() -> mlua::Result<()> {
    let (lua, _) = spatial_test_world(vec![]);
    lua.load(r#"
        local v = Vector3.new
        local part = Instance.new("Part", workspace)
        part.Anchored = true
        part.Shape = Enum.PartType.Capsule
        part.Size = v(2,6,2)
        local function check(o, d, dist, normal)
            local hit = workspace:Raycast(o,d)
            assert(hit and hit.Instance == part and math.abs(hit.Distance-dist)<0.0001, "distance")
            assert((hit.Normal-normal).Magnitude < 0.0001, tostring(hit.Normal))
        end
        check(v(0,0,-4),v(0,0,4),3,-Vector3.zAxis)
        check(v(0,6,0),v(0,-3,0),3,Vector3.yAxis)
        check(v(0,-2.6,-4),v(0,0,5),3.2,v(0,-.6,-.8))
        local swept = workspace:Spherecast(v(0,6,0),.5,v(0,-6,0))
        assert(swept and math.abs(swept.Distance-2.5)<.001)
        assert(not workspace:Spherecast(v(.9,2.9,-4),.1,v(0,0,8)))
        assert(not workspace:Raycast(v(.9,2.9,-4),v(0,0,8)))
        assert(not workspace:Raycast(Vector3.zero,v(0,4,0)))
        local p = part:GetClosestPointOnSurface(v(0,5,4))
        assert((p-v(0,2.6,.8)).Magnitude < .0001, tostring(p))
        local probe = Instance.new("Part",workspace)
        probe.Anchored = true
        probe.Size = v(.1,.1,.1)
        probe.Position = v(.9,2.9,0)
        assert(#workspace:GetPartsInPart(probe)==0)
        probe.Position = v(.3,2.7,0)
        assert(workspace:GetPartsInPart(part)[1] == probe)
        probe:Destroy()
        part.CFrame = CFrame.new(10,0,0)*CFrame.Angles(0,0,math.pi/2)
        check(v(16,0,0),v(-6,0,0),3,Vector3.xAxis)
        part.CFrame = CFrame.identity
        part.Size = v(4,2,2)
        check(v(1.2,0,-3),v(0,0,6),2.2,v(.3,0,-.8).Unit)
        part.Shape = Enum.PartType.Block
        check(v(1.2,0,-3),v(0,0,6),2,-Vector3.zAxis)
    "#).exec()
}

#[test]
fn capsule_mass_and_inertia_follow_the_barrel_and_both_caps() -> mlua::Result<()> {
    let (lua, _) = spatial_test_world(vec![]);
    lua.load(r#"
        local v = Vector3.new
        local part = Instance.new("Part", workspace)
        part.CustomPhysicalProperties = PhysicalProperties.new(1,0,0)
        part.Shape = Enum.PartType.Capsule
        part.Size = v(2,6,2)
        local function near(a,b) assert(math.abs(a-b)<0.0001, tostring(a).." vs "..tostring(b)) end
        near(part.Mass, 16*math.pi/3)
        near(part:GetMass(), part.Mass)
        near(part.AssemblyMass, part.Mass)
        assert(part.CenterOfMass == Vector3.zero)
        local axis = v(1,2,3)
        local torque = part:AngularAccelerationToTorque(axis)
        near(torque.X, 71*math.pi/5)
        near(torque.Y, 2*38*math.pi/15)
        near(torque.Z, 3*71*math.pi/5)
        near((part:TorqueToAngularAcceleration(torque)-axis).Magnitude, 0)
        part.Size = v(2,2,2)
        near(part.Mass, 4*math.pi/3)
        near(part:AngularAccelerationToTorque(Vector3.xAxis).X, part.Mass*0.4)
        part.Size = v(2,2,4)
        near(part.Mass, 8*math.pi/3)
        near(part:AngularAccelerationToTorque(Vector3.xAxis).X, part.Mass)
        near(part:AngularAccelerationToTorque(Vector3.zAxis).Z, part.Mass*0.4)
        part.Shape = Enum.PartType.Block
        near(part.Mass,16)
    "#).exec()
}

#[test]
fn solid_operations_reject_bad_received_faces_before_publishing_parts() -> mlua::Result<()> {
    let (vertices, faces) = mesh_box([0.; 3], 1., 0, false);
    let good = mesh_part("good", "Good", &vertices, &faces);
    let mut sources = vec![good];
    for (id, face) in [
        ("Repeated", json!([0,1,1])),
        ("Collinear", json!([0,1,8])),
        ("Outside", json!([0,1,4294967296u64])),
        ("Empty", json!(null)),
    ] {
        let mut bad = mesh_part(id, id, &vertices, &faces);
        let geometry = &mut bad["properties"]["CollisionGeometry"];
        geometry["vertices"].as_array_mut().unwrap().push(json!([0,-1,-1]));
        if face.is_null() {
            geometry["triangles"] = json!([]);
        } else {
            geometry["triangles"].as_array_mut().unwrap().push(face);
        }
        sources.push(bad);
    }
    let (lua, ctx) = spatial_test_world(sources);
    lua.load("gs = game:GetService('GeometryService')").exec()?;
    let before = ctx.borrow().effects.get("mutations").cloned();
    lua.load(r#"
        for _, name in {"Repeated","Collinear","Outside","Empty"} do
            local bad = workspace[name]
            assert(not pcall(gs.BakeToMeshAsync, gs, bad), "bake " .. name)
            assert(not pcall(gs.NegateAsync, gs, {workspace.Good, bad}), "negate " .. name)
            assert(not pcall(gs.SplitApartAsync, gs, {workspace.Good, bad}), "split " .. name)
        end
    "#).exec()?;
    assert_eq!(ctx.borrow().effects.get("mutations"), before.as_ref());
    Ok(())
}

#[test]
fn received_solid_substitution_rebases_collision_before_commit() -> mlua::Result<()> {
    let (vertices, faces) = mesh_box([20., 0., 0.], 1., 0, false);
    let mut src = mesh_part("solid", "SourceSolid", &vertices, &faces);
    src["class_name"] = json!("UnionOperation");
    src["properties"]["CFrame"]["$cframe"]["position"] = json!([20,0,0]);
    src["properties"]["TriangleCount"] = json!(faces.len());
    let mut bad = src.clone();
    bad["id"] = json!("broken");
    bad["name"] = json!("Broken");
    bad["parent"] = json!("rs");
    bad["properties"]["CollisionGeometry"]["triangles"][0] = json!([0,1,999]);
    bad["properties"]["TriangleCount"] = json!(999);
    let (lua, _) = spatial_test_world(vec![src, bad]);
    lua.load(r#"
        local src = workspace.SourceSolid
        src.Position = Vector3.new(30,0,0)
        src.Size = Vector3.new(2,2,2)
        local dst = Instance.new("IntersectOperation", workspace)
        dst.Anchored = true
        dst.Position = Vector3.new(50,0,0)
        dst.Size = Vector3.new(8,4,4)
        dst:SubstituteGeometry(src)
        local function check(x)
            local hit = workspace:Raycast(Vector3.new(x+1.5,10,0),Vector3.new(0,-20,0))
            assert(hit and hit.Instance == dst and math.abs(hit.Distance-9) < 0.001, "wrong collision")
            assert(not workspace:Raycast(Vector3.new(x+3,10,0),Vector3.new(0,-20,0)))
        end
        check(50)
        dst.Position = Vector3.new(70,0,0)
        src.Position = Vector3.new(10,0,0)
        assert(not pcall(dst.SubstituteGeometry,dst,game:GetService("ReplicatedStorage").Broken))
        assert(dst.TriangleCount == src.TriangleCount)
        check(70)
    "#).exec()
}

#[test]
fn received_mesh_solid_round_trip_keeps_local_shape_and_inertia() -> mlua::Result<()> {
    let (vertices, faces) = mesh_box([20., 0., 0.], 1., 0, false);
    let mut mesh = mesh_part("source", "Source", &vertices, &faces);
    let props = &mut mesh["properties"];
    props["CFrame"]["$cframe"]["position"] = json!([20,0,0]);
    props["Anchored"] = json!(false);
    props["InitialSize"] = json!({"$vector3":[4,4,4]});
    props["UnscaledVolume"] = json!(8);
    props["UnscaledCofm"] = json!({"$vector3":[0,0,0]});
    props["UnscaledVolInertiaDiags"] = json!({"$vector3":[5,6,7]});
    props["UnscaledVolInertiaOffDiags"] = json!({"$vector3":[0.2,0.1,0.3]});
    let (lua, _) = spatial_test_world(vec![mesh]);
    lua.load(r#"
        local g = game:GetService("GeometryService")
        local src = workspace.Source
        src.Position = Vector3.new(30,0,0)
        src.Size = Vector3.new(8,4,4)
        src.CustomPhysicalProperties = PhysicalProperties.new(1,0,0)
        src.Massless = false
        local axis = Vector3.new(1,2,3)
        local mass = src.Mass
        local torque = src:AngularAccelerationToTorque(axis)
        local solid = g:NegateAsync({src})[1]
        assert(solid.Position == src.Position, tostring(solid.Position))
        assert(solid.Size == Vector3.new(4,2,2), tostring(solid.Size))
        solid.Position = Vector3.new(50,0,0)
        local part = g:SeparateAsync({solid})[1]
        assert(part.Position == solid.Position and part.Size == src.Size)
        assert(math.abs(part.Mass - mass) < 0.001)
        part.Parent = workspace
        local restored = part:AngularAccelerationToTorque(axis)
        assert((restored - torque).Magnitude < 0.001, tostring(restored) .. " vs " .. tostring(torque))
        local hit = workspace:Raycast(Vector3.new(51.5,10,0), Vector3.new(0,-20,0))
        assert(hit and hit.Instance == part and math.abs(hit.Distance - 9) < 0.001)
    "#).exec()
}

#[test]
fn navigation_culls_remote_mesh_faces_before_budgeting_local_walls() -> mlua::Result<()> {
    let mut vertices = vec![];
    let mut faces = vec![];
    for x in [-10., 10.] {
        let (mut v,f)=mesh_box([x,5.,0.],5.,vertices.len(),false);
        for p in &mut v { p[2] *= 0.4; }
        vertices.extend(v);
        faces.extend(f);
    }
    // A distant tessellated strip belongs to the same part as the doorway.
    for i in 0..8192 {
        let x=100.+i as f64*0.01;
        let n=vertices.len();
        vertices.extend([[x,0.,0.],[x+0.01,0.,0.],[x,1.,0.]]);
        faces.push([n,n+1,n+2]);
    }
    let mut door=mesh_part("arch","Arch",&vertices,&faces);
    door["properties"]["Size"]=json!({"$vector3":[400,10,4]});
    door["properties"]["CFrame"]["$cframe"]["position"]=json!([0,5,0]);
    let mut remote=mesh_part("remote","Remote",&[[120.,0.,0.],[120.,5.,0.],[120.,0.,1.]],&[[0,1,2]]);
    remote["properties"]["Size"]=json!({"$vector3":[300,20,4]});
    let (lua,_world)=spatial_test_world(vec![door,remote]);
    lua.load(r#"
        local floor=Instance.new("Part",workspace)
        floor.Anchored=true
        floor.Size=Vector3.new(24,1,40)
        floor.Position=Vector3.new(0,-.5,0)
        local function route()
            local path=game:GetService("PathfindingService"):CreatePath({AgentCanJump=false})
            path:ComputeAsync(Vector3.new(0,2,-15),Vector3.new(0,2,15))
            return path.Status
        end
        assert(route()==Enum.PathStatus.Success,"remote triangles filled the doorway")
        local wall=Instance.new("Part",workspace)
        wall.Anchored=true
        wall.Size=Vector3.new(32,16,4)
        wall.Position=Vector3.new(0,8,6)
        assert(route()==Enum.PathStatus.NoPath,"later wall omitted")
    "#).exec()
}

#[test]
fn terrain_mesh_bounds_queries_include_solids_and_respect_gaps() -> mlua::Result<()> {
    // Leave the center clear even when IsRegion3Empty expands to the 4-stud grid.
    let (mut vertices, mut faces) = mesh_box([-7.,0.,0.], 1., 0, false);
    let (right, more) = mesh_box([7.,0.,0.], 1., vertices.len(), false);
    vertices.extend(right);
    faces.extend(more);
    for material in [896, 2048, 1792] {
        let mut terrain = mesh_part("terrain", "Terrain", &vertices, &faces);
        terrain["class_name"] = json!("Terrain");
        terrain["properties"]["CollisionGeometry"]["material"] = json!(material);
        let (lua, _) = spatial_test_world(vec![terrain]);
        lua.globals().set("solid", material == 896)?;
        lua.load(r#"
            local t,v = workspace.Terrain,Vector3.new
            local function check(x, expected)
                local p = v(x,0,0)
                local half = v(.25,.25,.25)
                local region = Region3.new(p-half,p+half)
                local function has(parts)
                    assert(#parts == (expected and 1 or 0) and parts[1] == (expected and t or nil), x)
                end
                has(workspace:GetPartBoundsInRadius(p,.25))
                has(workspace:GetPartBoundsInBox(CFrame.new(p)*CFrame.Angles(.3,.2,.1),half*2))
                has(workspace:FindPartsInRegion3(region))
                assert(workspace:IsRegion3Empty(region) == not expected)
            end
            check(-7,solid)
            check(0,false)
            if solid then
                assert((t:GetClosestPointOnSurface(v(1,0,0))-v(6,0,0)).Magnitude<.001)
                assert((t:GetClosestPointOnSurface(v(-7,0,0))-v(-7,0,0)).Magnitude<.001)
            end
            check(8.1,solid)
            check(13,false)
            local params = OverlapParams.new()
            params.FilterDescendantsInstances = {t}
            assert(#workspace:GetPartBoundsInRadius(v(7,0,0),.25,params) == 0)
        "#).exec()?;
    }
    Ok(())
}

#[test]
fn terrain_mesh_slot_changes_reach_casts_and_path_costs() -> mlua::Result<()> {
    for material in [json!(896), json!({"$enum":{"type":"Material","value":896,"name":"Rock"}})] {
        let (lua, _) = spatial_test_world(vec![json!({
            "id":"terrain","class_name":"Terrain","name":"Terrain","parent":"ws",
            "properties":{"CanCollide":true,"CollisionGeometry":{
                "kind":"triangle_mesh","vertices":[[-32,0,-12],[-32,0,12],[32,0,12],[32,0,-12]],
                "triangles":[[0,1,2],[0,2,3]],"material":material
            }}
        })]);
        lua.load(r#"
            local t,m,v = workspace.Terrain,Enum.Material,Vector3.new
            local function check(expected)
                local p,d = v(1,5,0),v(0,-10,0)
                local ray = workspace:Raycast(p,d)
                local sphere = workspace:Spherecast(p,.5,d)
                local _,_,_,legacy = workspace:FindPartOnRay(Ray.new(p,d))
                assert(ray.Material == expected, tostring(ray.Material))
                assert(sphere.Material == expected, tostring(sphere.Material))
                assert(legacy == expected, tostring(legacy))
                local path = game:GetService("PathfindingService"):CreatePath({
                    AgentCanJump=false, Costs={Ice=math.huge}
                })
                path:ComputeAsync(v(-20,2,0),v(20,2,0))
                assert(path.Status == (if expected == m.Ice then Enum.PathStatus.NoPath else Enum.PathStatus.Success),
                    tostring(path.Status))
                return ray,sphere
            end
            local rock = check(m.Rock)
            t:SetMaterialSlot(8,m.Ice,"",Color3.new())
            local ice,cast = check(m.Ice)
            t:ResetMaterialSlot(8)
            check(m.Rock)
            assert(rock.Material == m.Rock and ice.Material == m.Ice and cast.Material == m.Ice)
        "#).exec()?;
    }
    Ok(())
}

#[test]
fn terrain_air_mesh_does_not_block_rays_or_sweeps() -> mlua::Result<()> {
    let (lua, _) = spatial_test_world(vec![json!({
        "id":"terrain","class_name":"Terrain","name":"Terrain","parent":"ws",
        "properties":{"CollisionGeometry":{
            "kind":"triangle_mesh","vertices":[[-8,-8,0],[12,-8,0],[2,12,0]],
            "triangles":[[0,1,2]],"material":1792
        }}
    })]);
    lua.load(r#"
        local p, d = Vector3.new(2,2,-6), Vector3.new(0,0,16)
        assert(workspace:Raycast(p,d) == nil)
        assert(workspace:Spherecast(p,0.5,d) == nil)
    "#).exec()
}

#[test]
fn terrain_water_mesh_filters_preserve_solid_edits_behind_it() -> mlua::Result<()> {
    for material in [json!({"$enum":{"type":"Material","value":2048}}), json!(2048)] {
        let (lua, _) = spatial_test_world(vec![json!({
            "id":"terrain","class_name":"Terrain","name":"Terrain","parent":"ws",
            "properties":{"CollisionGeometry":{
                "kind":"triangle_mesh","vertices":[[-8,-8,0],[12,-8,0],[2,12,0]],
                "triangles":[[0,1,2]],"material":material
            }}
        })]);
        lua.load(r#"
            local cam = Instance.new("Camera", workspace)
            cam.CFrame = CFrame.new(2,2,-6)
            cam.Focus = CFrame.new(2,2,10)
            local origin, target = cam.CFrame.Position, cam.Focus.Position
            local params = RaycastParams.new()
            local function cast() return workspace:Raycast(origin, target-origin, params) end
            assert(cast().Material == Enum.Material.Water, "water material")
            params.IgnoreWater = true
            assert(cast() == nil, "ignored water")
            assert(workspace:Spherecast(origin,0.5,target-origin,params) == nil)
            assert(cam:GetLargestCutoffDistance({}) == 0)
            local wall = Instance.new("Part", workspace)
            wall.Anchored = true
            wall.Size = Vector3.new(2,2,1)
            wall.CFrame = CFrame.new(2,2,8)
            assert(cam:GetPartsObscuringTarget({target,target}, {})[1] == wall)
            workspace.Terrain:FillBlock(CFrame.new(2,2,6), Vector3.new(4,4,4), Enum.Material.Rock)
            local hit = cast()
            assert(hit.Material == Enum.Material.Rock and hit.Distance == 10)
            assert(workspace:Spherecast(origin,0.5,target-origin,params).Material == Enum.Material.Rock)
            assert(#cam:GetPartsObscuringTarget({target,target}, {}) == 0)
            params.IgnoreWater = false
            assert(cast().Material == Enum.Material.Water)
        "#).exec()?;
    }
    Ok(())
}

#[test]
fn camera_dense_terrain_keeps_nearest_surface_for_each_ray() -> mlua::Result<()> {
    let mut vertices = Vec::new();
    let mut faces = Vec::new();
    // Store the farther sheet first: only the near sheet hides the wall.
    for z in [4., 0.] {
        for i in 0..=1024 {
            let x = -8. + i as f64 / 64.;
            let j = vertices.len();
            // Y is longest but every triangle spans its entire range.
            vertices.extend([[x,-16.,z], [x,16.,z]]);
            if i > 0 {
                faces.extend([[j-2,j-1,j], [j,j-1,j+1]]);
            }
        }
    }
    let mut terrain = mesh_part("terrain", "Terrain", &vertices, &faces);
    terrain["class_name"] = json!("Terrain");
    let (lua, _) = spatial_test_world(vec![terrain]);
    lua.load(r#"
        local cam = Instance.new("Camera", workspace)
        cam.CFrame = CFrame.new(0,0,-6)
        local wall = Instance.new("Part", workspace)
        wall.Anchored = true
        wall.Size = Vector3.new(16,2,1)
        wall.CFrame = CFrame.new(0,0,2)
        local targets = {}
        for i=1,320 do targets[i] = Vector3.new(i/20-8,0,6) end
        assert(#cam:GetPartsObscuringTarget(targets, {}) == 0)
        assert(cam:GetPartsObscuringTarget(targets, {workspace.Terrain})[1] == wall)
        wall.CFrame = CFrame.new(0,0,-1)
        local center = {Vector3.new(1,0.5,6), Vector3.new(2,0.5,6)}
        assert(cam:GetPartsObscuringTarget(center, {})[1] == wall)
        workspace.Terrain:FillBlock(CFrame.new(2,2,-2), Vector3.new(4,4,4), Enum.Material.Rock)
        assert(#cam:GetPartsObscuringTarget(center, {}) == 0, "nearer sparse cell")
    "#).exec()
}

#[test]
fn camera_obscuring_clips_each_target_at_solid_terrain() -> mlua::Result<()> {
    let (lua, _) = spatial_test_world(vec![json!({
        "id":"terrain","class_name":"Terrain","name":"Terrain","parent":"ws",
        "properties":{"CollisionGeometry":{
            "kind":"voxel_grid","origin":[0,0,0],"cell_size":[4,4,4],
            "dimensions":[1,1,1],"occupancy":[true],"materials":[896]
        }}
    })]);
    lua.load(r#"
        local cam = Instance.new("Camera", workspace)
        cam.CFrame = CFrame.new(2,2,-8)
        local t, v = workspace.Terrain, Vector3.new
        local function wall(x,z)
            local p = Instance.new("Part", workspace)
            p.Anchored = true
            p.Size = v(2,2,2)
            p.CFrame = CFrame.new(x,2,z)
            return p
        end
        local front, back, side = wall(2,-4), wall(2,8), wall(18,8)
        local a,b = v(2,2,12), v(22,2,12)
        local hits = cam:GetPartsObscuringTarget({a,b,a}, {})
        assert(table.find(hits, front) and table.find(hits, side))
        assert(not table.find(hits, back), "behind terrain")
        hits = cam:GetPartsObscuringTarget({a}, {t})
        assert(#hits == 2 and table.find(hits, back))
        t:FillBlock(CFrame.new(2,2,2), v(4,4,4), Enum.Material.Air)
        assert(#cam:GetPartsObscuringTarget({a}, {}) == 2)
        t:FillBlock(CFrame.new(2,2,2), v(4,4,4), Enum.Material.Rock)
        assert(not table.find(cam:GetPartsObscuringTarget({a}, {}), back))
    "#).exec()
}

#[test]
fn spatial_window_tracks_streamed_insertions_and_swap_removals() -> mlua::Result<()> {
    use super::RayCache;
    let part = |id: &str, x: i32| json!({
        "id":id,"name":id,"parent":"ws","class_name":"Part","properties":{
            "Size":{"$vector3":[2,2,2]},"Shape":1,
            "CFrame":{"$cframe":{"position":[x,0,0],"rotation_id":2}}
        }
    });
    let (_, ctx) = spatial_test_world((0..2048).map(|i| part(&format!("p{i}"), 500+i)).collect());
    let query = || {
        let world = ctx.borrow();
        let (cache, windowed) = RayCache::spatial_rows(&world, [-5.;3], [5.;3]);
        let ids = cache.spatial_candidates(windowed, [-5.;3], [5.;3]).map(str::to_owned).collect::<Vec<_>>();
        (windowed, ids)
    };
    query();
    assert!(query().0);
    let mut sequence = 0;
    let mut change = |id: &str, x: Option<i32>| {
        sequence += 1;
        let action = match x {
            Some(x) => json!({"kind":"create","sequence":sequence,"node":part(id,x)}),
            None => json!({"kind":"remove","sequence":sequence,"id":id}),
        };
        ctx.borrow_mut().apply_delta(&json!({"version":1,"delta":true,"sequence":sequence,"actions":[action]}),None).unwrap();
        query()
    };
    let start = std::time::Instant::now();
    let mut reused = 0;
    for i in 0..50 {
        let id = format!("insert{i}");
        let (cached, hits) = change(&id, Some(1));
        assert_eq!(hits, [id.as_str()]);
        reused += usize::from(cached);
        let (cached, hits) = change(&id, None);
        assert!(hits.is_empty());
        reused += usize::from(cached);
    }
    eprintln!("100 streamed edits and queries: {:?}, reused {reused}", start.elapsed());
    for (id, x) in [("a",Some(0)),("b",Some(300)),("c",Some(1)),("b",None),
                    ("d",Some(2)),("a",None),("e",Some(400)),("c",None),("d",None)] {
        let (cached, hits) = change(id, x);
        let world = ctx.borrow();
        let cache = world.ray_cache.borrow();
        let full = cache.spatial_candidates(false, [-5.;3], [5.;3]).collect::<Vec<_>>();
        assert_eq!(hits, full, "{id}");
        assert!(cached, "{id}");
    }
    assert_eq!(reused, 100);
    Ok(())
}

#[test]
fn camera_window_reuses_nearby_parts_and_refreshes_after_motion() -> mlua::Result<()> {
    let nodes = (0..2048).map(|i| json!({
        "id":format!("p{i}"), "name":format!("P{i}"), "parent":"ws", "class_name":"Part",
        "properties":{"Size":{"$vector3":[2,2,2]},"Shape":1,"CanCollide":true,"Transparency":0,
            "CFrame":{"$cframe":{"position":[200+i,0,-4],"rotation_id":2}}}
    })).collect();
    let (lua, w) = spatial_test_world(nodes);
    lua.load(r#"
        cam=Instance.new("Camera",workspace)
        cam.Focus=CFrame.new(0,0,-20)
        cam.CFrame=CFrame.new()
        wall=Instance.new("Part",workspace)
        wall.Size=Vector3.new(4,4,2)
        wall.CFrame=CFrame.new(0,0,-10)
        function query()
            local hits=cam:GetPartsObscuringTarget({Vector3.new(0,0,-20)},{})
            assert(#hits==1 and hits[1]==wall)
            assert(math.abs(cam:GetLargestCutoffDistance({})-11)<.001)
        end
        query()
    "#).exec()?;
    let start = std::time::Instant::now();
    lua.load("for i=1,100 do query() end").exec()?;
    eprintln!("100 camera query pairs: {:?}", start.elapsed());
    let start = std::time::Instant::now();
    lua.load(r#"
        local mover=workspace.P0
        for i=1,100 do
            mover.CFrame=CFrame.new(200+i,0,-4)
            query()
        end
    "#).exec()?;
    eprintln!("100 moving camera query pairs: {:?}", start.elapsed());
    assert!(w.borrow().ray_cache.borrow().window.as_ref().is_some_and(|window| {
        window.populated && window.rows.len() == 1
    }));
    lua.load(r#"
        local p=workspace.P2047
        p.CFrame=CFrame.new(0,0,-4)
        assert(#cam:GetPartsObscuringTarget({Vector3.new(0,0,-20)},{})==2)
        p.CFrame=CFrame.new(200,0,-4)
        query()
        p.CFrame=CFrame.new(0,0,-4)
        assert(#cam:GetPartsObscuringTarget({Vector3.new(0,0,-20)},{})==2)
        assert(math.abs(cam:GetLargestCutoffDistance({})-11)<.001)
        wall:Destroy()
        assert(math.abs(cam:GetLargestCutoffDistance({})-5)<.001)
        assert(cam:GetLargestCutoffDistance({p})==0)
    "#).exec()?;
    Ok(())
}

#[test]
fn camera_cutoff_tracks_solid_terrain_edits_water_and_nearer_parts() -> mlua::Result<()> {
    let (lua, _) = spatial_test_world(vec![json!({
        "id":"terrain","class_name":"Terrain","name":"Terrain","parent":"ws",
        "properties":{"CollisionGeometry":{
            "kind":"voxel_grid","origin":[0,0,0],"cell_size":[4,4,4],
            "dimensions":[1,1,1],"occupancy":[true],"materials":[896]
        }}
    })]);
    lua.load(r#"
        local cam = Instance.new("Camera", workspace)
        cam.Focus = CFrame.new(2,2,-8)
        cam.CFrame = CFrame.new(2,2,12)
        local t, m = workspace.Terrain, Enum.Material
        local function check(expected, ignore)
            local d = cam:GetLargestCutoffDistance(ignore or {})
            assert(math.abs(d-expected)<.001, "expected "..expected.." got "..d)
        end
        check(12)
        check(0, {t})
        t:FillBlock(CFrame.new(2,2,-2), Vector3.new(4,4,4), m.Water)
        check(12)
        t:FillBlock(CFrame.new(2,2,2), Vector3.new(4,4,4), m.Air)
        check(0)
        t:FillBlock(CFrame.new(2,2,6), Vector3.new(4,4,4), m.Rock)
        check(8)
        local p = Instance.new("Part", workspace)
        p.Anchored = true
        p.Size = Vector3.new(2,2,2)
        p.CFrame = CFrame.new(2,2,0)
        check(13)
        check(8, {p})
        check(0, {workspace})
    "#).exec()
}

#[test]
fn camera_round_parts_match_physical_raycast_radii() -> mlua::Result<()> {
    let (lua, _) = spatial_test_world(vec![]);
    lua.load(r#"
        local cam = Instance.new("Camera", workspace)
        local part = Instance.new("Part", workspace)
        part.Anchored = true
        for _, shape in {Enum.PartType.Ball, Enum.PartType.Cylinder} do
            part.Shape = shape
            part.Size = Vector3.new(8, 6, 2)
            for _, cf in {CFrame.new(), CFrame.new(30,0,0)*CFrame.Angles(.3,.2,.8)} do
                part.CFrame = cf
                local function check(x, y, expected)
                    cam.CFrame = cf*CFrame.new(x,y,6)
                    cam.Focus = cf*CFrame.new(x,y,-6)
                    local origin = cam.Focus.Position
                    local ray = workspace:Raycast(origin, cam.CFrame.Position-origin)
                    local hits = cam:GetPartsObscuringTarget({origin}, {})
                    local cutoff = cam:GetLargestCutoffDistance({})
                    assert(math.abs((ray and 12-ray.Distance or 0)-expected)<.001, "ray")
                    assert(#hits == (ray and 1 or 0) and hits[1] == (ray and part), "obstruction")
                    assert(math.abs(cutoff-expected)<.001, "cutoff "..cutoff)
                end
                check(0, 2, 0)
                check(0, .6, 6.8)
                check(3, 0, shape == Enum.PartType.Cylinder and 7 or 0)
            end
        end
    "#).exec()
}

#[test]
fn camera_many_rays_through_dense_opening_keep_late_obstruction() -> mlua::Result<()> {
    let mut vertices = Vec::new();
    let mut faces = Vec::new();
    for start in [-2.,0.5] {
        for i in 0..=1024 {
            let x = start + 1.5*i as f64/1024.;
            let j = vertices.len();
            vertices.extend([[x,-1.,0.],[x,1.,0.]]);
            if i>0 { faces.extend([[j-2,j-1,j],[j,j-1,j+1]]); }
        }
    }
    let part = mesh_part("panel","panel",&vertices,&faces);
    let (lua,_) = spatial_test_world(vec![part]);
    lua.load(r#"
        local cam=Instance.new("Camera",workspace)
        for _,cf in {CFrame.new(),CFrame.new(1234,-500,240)*CFrame.Angles(0,math.pi/4,0)} do
            workspace.panel.CFrame=cf
            cam.CFrame=cf*CFrame.new(0,0,6)
            local targets={}
            for i=1,320 do targets[i]=cf:PointToWorldSpace(Vector3.new(i/500,0,-6)) end
            assert(#cam:GetPartsObscuringTarget(targets,{})==0)
            targets[321]=cf:PointToWorldSpace(Vector3.new(-3,0,-6))
            local hits=cam:GetPartsObscuringTarget(targets,{})
            assert(#hits==1 and hits[1]==workspace.panel)
        end
    "#).exec()
}

#[test]
fn camera_obstruction_tracks_mesh_openings_and_ignores() -> mlua::Result<()> {
    let (mut v,mut f)=mesh_box([-1.5,0.,0.],0.5,0,false);
    let (right,faces)=mesh_box([1.5,0.,0.],0.5,v.len(),false);
    v.extend(right);
    f.extend(faces);
    let parts=["Detailed","Hull","Box"].into_iter().enumerate().map(|(i,name)| {
        let mut part=mesh_part(name,name,&v,&f);
        part["properties"]["CollisionFidelity"]=json!({"$enum":{"type":"CollisionFidelity","value":i}});
        part
    }).collect();
    let (lua,_world)=spatial_test_world(parts);
    lua.load(r#"
        local cam=Instance.new("Camera",workspace)
        for i,part in {workspace.Detailed,workspace.Hull,workspace.Box} do
            local cf=CFrame.new(20*i,0,0)*CFrame.Angles(.3,.2,.8)
            part.CFrame=cf
            cam.CFrame=cf*CFrame.new(0,0,6)
            cam.Focus=cf*CFrame.new(0,0,-6)
            local target=cam.Focus.Position
            local hits=cam:GetPartsObscuringTarget({target},{})
            assert(#hits==(if i==1 then 0 else 1),part.Name.." gap")
            local cutoff=cam:GetLargestCutoffDistance({})
            assert(math.abs(cutoff-({0,6.5,8})[i])<.001,part.Name.." "..cutoff)
            local side=cf:PointToWorldSpace(Vector3.new(3,0,-6))
            hits=cam:GetPartsObscuringTarget({target,side,side},{})
            assert(#hits==1 and hits[1]==part,part.Name.." side")
            assert(#cam:GetPartsObscuringTarget({target,side},{part})==0)
            assert(cam:GetLargestCutoffDistance({part})==0)
            local x=if i==1 then 1.5 else 0
            local half=if i==3 then 2 else .5
            for _,dir in {-1,1} do
                local inside=cf*CFrame.new(x,0,0)
                local outside=cf*CFrame.new(x,0,dir*3)
                cam.CFrame,cam.Focus=inside,outside
                local short=(cf*CFrame.new(x,0,dir*.25)).Position
                assert(#cam:GetPartsObscuringTarget({short},{})==0,part.Name.." inside")
                assert(cam:GetPartsObscuringTarget({outside.Position},{})[1]==part,part.Name.." exit")
                cam.CFrame,cam.Focus=outside,inside
                local exit=cam:GetLargestCutoffDistance({})
                assert(math.abs(exit-(3-half))<.001,part.Name.." exit cutoff "..exit)
            end
        end
    "#).exec()
}

#[test]
fn closest_point_uses_mesh_fidelity_and_current_pose() -> mlua::Result<()> {
    let (mut v,mut f)=mesh_box([-1.5,0.,0.],0.5,0,false);
    let (right,faces)=mesh_box([1.5,0.,0.],0.5,v.len(),false);
    v.extend(right);
    f.extend(faces);
    let parts=["Detailed","Hull","Box"].into_iter().enumerate().map(|(i,name)| {
        let mut part=mesh_part(name,name,&v,&f);
        part["properties"]["CollisionFidelity"]=json!({"$enum":{"type":"CollisionFidelity","value":i}});
        part
    }).collect();
    let (lua,_world)=spatial_test_world(parts);
    lua.load(r#"
        local m=workspace.Detailed
        local function check(part,from,to)
            local cf=part.CFrame
            local result=cf:PointToObjectSpace(part:GetClosestPointOnSurface(cf:PointToWorldSpace(from)))
            assert((result-to).Magnitude<.001,part.Name..": "..tostring(result))
        end
        for _,cf in {CFrame.identity,CFrame.new(4,8,1)*CFrame.Angles(.3,.2,.8)} do
            m.CFrame=cf
            check(m,Vector3.new(.25,0,0),Vector3.xAxis)
            check(m,Vector3.new(-.25,2,1),Vector3.new(-1,.5,.5))
            check(m,Vector3.new(1.5,0,0),Vector3.new(1.5,0,0))
        end
        m.Size=Vector3.new(8,4,4)
        check(m,Vector3.new(.25,0,0),2*Vector3.xAxis)
        check(workspace.Hull,Vector3.yAxis,Vector3.yAxis*.5)
        check(workspace.Hull,Vector3.zero,Vector3.zero)
        check(workspace.Box,Vector3.yAxis,Vector3.yAxis)
        local probe=Instance.new("Part",workspace)
        probe.Anchored=true
        probe.Size=Vector3.one*.2
        for i,part in {m,workspace.Hull,workspace.Box} do
            part.CFrame=CFrame.new(i*20,0,0)*CFrame.Angles(.2,.3,.4)
            local axis=part.CFrame.UpVector
            for _,height in {0,1} do
                probe.Position=part.Position+axis*height
                local expected=i==3 or (i==2 and height==0)
                assert((table.find(workspace:GetPartsInPart(probe),part)~=nil)==expected,part.Name.." target")
                assert((table.find(workspace:GetPartsInPart(part),probe)~=nil)==expected,part.Name.." source")
            end
            probe.CFrame=part.CFrame*CFrame.new(0,4,0)
            local hit=workspace:Shapecast(probe,-axis*8)
            local params=RaycastParams.new()
            params.FilterType=Enum.RaycastFilterType.Include
            params.FilterDescendantsInstances={part}
            local ray=workspace:Raycast(probe.Position,-axis*8,params)
            if i==1 then
                assert(not hit,"detailed gap")
                assert(not ray,"ray through gap")
            else
                assert(hit and hit.Instance==part,part.Name.." cast")
                assert(math.abs(hit.Distance-(if i==2 then 3.4 else 1.9))<.005,hit.Distance)
                assert(ray and math.abs(ray.Distance-hit.Distance-.1)<.005,part.Name.." ray")
                assert(ray.Normal:Dot(axis)>.999,part.Name.." normal")
            end
        end
    "#).exec()
}

#[test]
fn apply_mesh_rejects_invalid_geometry_and_clones_keep_local_shape() -> mlua::Result<()> {
    let (v, f) = mesh_box([0., 0., 0.], 1., 0, false);
    let mut source = mesh_part("source", "GoodMesh", &v, &f);
    source["properties"]["TextureID"] = json!("rbxassetid://5");
    let mut bad = mesh_part("bad", "BadMesh", &v, &[[0,1,20]]);
    bad["properties"]["TextureID"] = json!("rbxassetid://6");
    let (lua, world) = spatial_test_world(vec![source, bad]);
    lua.load(r#"
        local active = workspace.GoodMesh
        local bad = workspace.BadMesh
        local dst = Instance.new("MeshPart",workspace)
        dst.Name = "Receiver"
        dst.Anchored = true
        dst.Size = Vector3.new(4,4,8)
        dst.CFrame = CFrame.new(20,0,0)
        active.CFrame = CFrame.new(0,12,0)*CFrame.Angles(0,0,math.pi/2)
        active.Size = Vector3.new(10,5,20)
        dst:ApplyMesh(active)
        assert(dst.TextureID == "rbxassetid://5")
        assert(not pcall(function() dst:ApplyMesh(bad) end))
        assert(dst.TextureID == "rbxassetid://5")
        bad:Destroy()
        active:Destroy()
        local duplicate = dst:Clone()
        duplicate.CFrame = CFrame.new(30,0,0)*CFrame.Angles(math.pi/2,0,0)
        duplicate.Parent = workspace
        local third = Instance.new("MeshPart", workspace)
        third.Anchored = true
        third.Size, third.Position = Vector3.new(4,8,4), Vector3.new(40,0,0)
        third:ApplyMesh(duplicate)
        local function hit(x, height)
            local result = workspace:Raycast(Vector3.new(x,10,0),Vector3.new(0,-20,0))
            assert(result and math.abs(result.Position.Y-height)<0.001, "mesh height at "..x)
        end
        hit(20,1)
        hit(30,2)
        hit(40,2)
        duplicate:Destroy()
        hit(40,2)
    "#).exec()?;
    assert!(!world.borrow().nodes.is_live("bad"));
    Ok(())
}

#[test]
fn apply_mesh_transfers_geometry_and_mass_without_changing_target_pose() -> mlua::Result<()> {
    let (v, f) = mesh_box([0., 0., 0.], 1., 0, false);
    let mut source = mesh_part("source", "SourceMesh", &v, &f);
    let props = &mut source["properties"];
    props["MeshId"] = json!("rbxassetid://1234");
    props["TextureID"] = json!("rbxassetid://999");
    props["RenderFidelity"] = json!({"$enum":{"type":"RenderFidelity","value":1}});
    props["CollisionFidelity"] = json!({"$enum":{"type":"CollisionFidelity","value":1}});
    props["FluidFidelityInternal"] = json!({"$enum":{"type":"FluidFidelity","value":1}});
    props["InitialSize"] = json!({"$vector3":[4,4,4]});
    props["UnscaledVolume"] = json!(8);
    props["UnscaledCofm"] = json!({"$vector3":[0.25,0,0]});
    props["AeroMeshData"] = json!({"$bytes_hex":"010203"});
    let (lua, world) = spatial_test_world(vec![source]);
    let sched = Rc::new(RefCell::new(super::super::scheduler::Scheduler::new()));
    super::super::scheduler::install(&lua, &sched)?;
    lua.load(r#"
        src = workspace.SourceMesh
        dst = Instance.new("MeshPart", workspace)
        dst.Anchored = true
        dst.CFrame = CFrame.new(30,0,0)
        dst.Size = Vector3.new(8,4,4)
        dst.Material = Enum.Material.Plastic
        dst.TextureID = "rbxassetid://111"
        dst.Color = Color3.new(1,0,0)
        local function ray(x)
            return workspace:Raycast(Vector3.new(x,10,0),Vector3.new(0,-20,0))
        end
        local baseMass = dst.Mass
        assert(math.abs(ray(30).Distance - 8) < 0.001, "original box")
        events = 0
        observer = dst:GetPropertyChangedSignal("MeshId"):Connect(function()
            assert(dst.TextureID == "rbxassetid://999" and dst.MeshSize == Vector3.new(4,4,4))
            events += 1
        end)
        dst:ApplyMesh(src)
        assert(dst.MeshId == "rbxassetid://1234" and dst.MeshContent.Uri == dst.MeshId, "mesh")
        assert(dst.TextureID == "rbxassetid://999" and dst.TextureContent.Uri == dst.TextureID, "texture")
        assert(dst.RenderFidelity == Enum.RenderFidelity.Precise, "render")
        assert(dst.CollisionFidelity == Enum.CollisionFidelity.Hull, "collision")
        assert(dst.FluidFidelity == Enum.FluidFidelity.UseCollisionGeometry, "fluid")
        assert(dst.Size == Vector3.new(8,4,4) and dst.Position == Vector3.new(30,0,0))
        assert(dst.Color == Color3.new(1,0,0) and dst.Material == Enum.Material.Plastic)
        assert(math.abs(baseMass / dst.Mass - 8) < 0.001, "mass")
        assert(math.abs(ray(30).Distance - 9) < 0.001 and ray(33) == nil, "new shape")
        dst:ApplyMesh(src)
        dst:ApplyMesh(dst)
        dst.Position = Vector3.new(50,0,0)
        dst.Size = Vector3.new(8,8,4)
        assert(ray(30) == nil and math.abs(ray(50).Distance - 8) < 0.001, "moved mesh")
        src.TextureID = "rbxassetid://777"
        assert(dst.TextureID == "rbxassetid://999" and src.TextureID == "rbxassetid://777")
        assert(not pcall(function() dst:ApplyMesh(Instance.new("Part")) end))
        assert(dst.TextureID == "rbxassetid://999")
    "#).exec()?;
    let value = lua.globals().get::<mlua::Value>("dst")?;
    let id = super::world::instance_id(&value).unwrap();
    assert_eq!(super::world::get_property(&world, &id, "AeroMeshData")?, json!({"$bytes_hex":"010203"}));
    let report = super::super::scheduler::step(&lua, &sched, std::time::Instant::now(), std::time::Duration::from_millis(100));
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    lua.load(r#"
        assert(events == 1, "MeshId change count: "..events)
        observer:Disconnect()
        dst:ApplyMesh(Instance.new("MeshPart"))
        assert(dst.MeshId == "" and dst.TextureID == "" and dst.MeshSize == Vector3.zero)
        local hit = workspace:Raycast(Vector3.new(53,10,0),Vector3.new(0,-20,0))
        assert(hit and hit.Instance == dst and math.abs(hit.Distance - 6)<0.001, "reset to box")
    "#).exec()
}

#[test]
fn long_split_mesh_seam_keeps_solid_containment() -> mlua::Result<()> {
    // One tetrahedron face has a long row of subdivisions opposite
    // a single shared edge. Vertex order is irrelevant to ray parity.
    let mut vertices = vec![[0.,0.,0.], [2.,0.,0.], [0.,2.,0.], [0.,0.,2.]];
    let mut faces = vec![[0,1,3],[0,2,3],[1,2,3]];
    let mut prev = 0;
    for i in 1..=2048 {
        let next = if i == 2048 { 1 } else {
            vertices.push([i as f64 / 1024., 0., 0.]);
            vertices.len()-1
        };
        faces.push([prev,next,2]);
        prev = next;
    }
    let triangles: Vec<_> = faces.iter().map(|f| f.map(|i| vertices[i])).collect();
    assert!(super::mesh_is_closed(&triangles));
    let (lua, _) = spatial_test_world(vec![mesh_part("tetra", "Tetra", &vertices, &faces)]);
    lua.load(r#"
        local p=Instance.new("Part",workspace)
        p.Anchored=true
        p.Size=Vector3.one*.1
        p.Position=Vector3.one*.25
        assert(table.find(workspace:GetPartsInPart(p),workspace.Tetra),"lost interior")
        p:Destroy()
        assert(workspace:Raycast(Vector3.one*.25,Vector3.new(0,-2,0))==nil,"exit face")
        local shape=workspace.Tetra
        local cf=CFrame.new(30000,40000,-20000)*CFrame.Angles(.4,.6,.2)
        shape.CFrame=cf
        shape.Size=Vector3.new(8,4,4)
        local inside=cf*Vector3.new(.5,.25,.25)
        local down=-cf.UpVector*2
        assert(not workspace:Raycast(inside,down),"exit after moving and resizing")
        local hit=workspace:Raycast(inside+down,-down)
        assert(hit and hit.Instance==shape and math.abs(hit.Distance-1.75)<.01,"entry distance")
        assert(hit.Normal:Dot(-cf.UpVector)>.999,"entry normal")
        local box=Instance.new("Part",workspace)
        box.Anchored=true
        box.Size=Vector3.one*.1
        box.Position=inside
        assert(table.find(workspace:GetPartsInPart(box),shape),"moved interior")
    "#).exec()
}

#[test]
fn split_edge_mesh_closure_does_not_fill_cracks_or_missing_faces() {
    let a = [0.,0.,0.];
    let b = [2.,0.,0.];
    let c = [0.,2.,0.];
    let d = [0.,0.,2.];
    let mid = [1.,0.,0.];
    let mut tris = [[a,mid,c],[mid,b,c],[a,b,d],[a,c,d],[b,c,d]];
    assert!(super::mesh_is_closed(&tris));
    assert!(!super::mesh_is_closed(&tris[..4]));
    tris[0][1][1] = 1e-6;
    tris[1][0][1] = 1e-6;
    assert!(!super::mesh_is_closed(&tris));
}

#[test]
fn corner_rays_respect_native_terrain_and_excavation() -> mlua::Result<()> {
    let (lua, ctx) = spatial_test_world(vec![json!({
        "id":"terrain","class_name":"Terrain","name":"Terrain","parent":"ws",
        "properties":{"CanCollide":true,"CollisionGeometry":{
            "kind":"voxel_grid","origin":[-4,0,0],"cell_size":[4,2,4],
            "dimensions":[1,2,1],"occupancy":[false,true],"materials":[896,896]
        }}
    })]);
    lua.load(r#"
        local floor=Instance.new("Part",workspace)
        floor.Anchored=true
        floor.Size=Vector3.new(20,1,20)
        floor.Position=Vector3.new(0,-1,0)
        probe=Instance.new("Part",workspace)
        probe.Position=Vector3.new(20,0,0)
    "#).exec()?;
    let part = super::world::instance_id(&lua.globals().get::<mlua::Value>("probe")?).unwrap();
    let filter = super::sensor_filter(&ctx, "ws", &part)?;
    let check = |y, corner| {
        let mut ray = super::sensor_rays(&ctx, "ws", &filter, 6., None)?;
        ray([-2.,y,2.], [0.,-1.,0.], corner)
    };
    assert!(check(3., false)?.is_some());
    assert!(check(3., true)?.is_none());
    assert!(check(1., true)?.is_some());
    lua.load("workspace.Terrain:FillBlock(CFrame.new(-2,2,2),Vector3.new(4,4,4),Enum.Material.Air)").exec()?;
    assert!(check(3., true)?.is_some());
    Ok(())
}

#[test]
fn corner_rays_stop_inside_mesh_solids_but_not_cavities() -> mlua::Result<()> {
    for fidelity in [0, 1] {
        let (mut vertices, mut faces) = mesh_box([0.;3], 2., 0, false);
        let (inner, inner_faces) = mesh_box([0.;3], 1., 8, true);
        vertices.extend(inner);
        faces.extend(inner_faces);
        let mut mesh = mesh_part("shell", "Shell", &vertices, &faces);
        mesh["properties"]["CollisionFidelity"] = json!(fidelity);
        let (lua, ctx) = spatial_test_world(vec![mesh]);
        lua.load(r#"
            local floor=Instance.new("Part",workspace)
            floor.Anchored=true
            floor.Size=Vector3.new(20,1,20)
            floor.Position=Vector3.new(0,-4,0)
            local root=Instance.new("Part",workspace)
            root.Name="Probe"
            root.Position=Vector3.new(20,0,0)
            probe=root
        "#).exec()?;
        let part = super::world::instance_id(&lua.globals().get::<mlua::Value>("probe")?).unwrap();
        let filter = super::sensor_filter(&ctx, "ws", &part)?;
        let mut ray = super::sensor_rays(&ctx, "ws", &filter, 6., None)?;
        let down = [0., -1., 0.];
        assert!(ray([1.5,0.,0.], down, false)?.is_some());
        assert!(ray([1.5,0.,0.], down, true)?.is_none(), "inside {fidelity}");
        assert!(ray([1.5,0.,0.], down, false)?.is_some());
        let cavity = ray([0.;3], down, true)?;
        if fidelity == 1 {
            assert!(cavity.is_none());
        } else {
            assert_eq!(cavity.unwrap().id, "shell");
        }
    }
    Ok(())
}

#[test]
fn shared_mesh_faces_do_not_split_solid_interiors() -> mlua::Result<()> {
    let (lua, _world) = spatial_test_world(vec![]);
    lua.load(r#"
        local v=Vector3.new
        local model=Instance.new("Model")
        for _,x in {0,8} do
            local p=Instance.new("Part",model)
            p.Size,p.Position=Vector3.one*8,v(x,0,0)
        end
        local mesh=game:GetService("GeometryService"):BakeToMeshAsync(model)
        mesh.Anchored,mesh.Parent=true,workspace
        local probe=Instance.new("Part",workspace)
        probe.Anchored,probe.Size=true,Vector3.one*.25
        for _,x in {3.5,4.5} do
            probe.Position=v(x,0,0)
            assert(table.find(workspace:GetPartsInPart(probe),mesh),"lost interior "..x)
            assert(workspace:ArePartsTouchingOthers({mesh},0),"missing contact")
            assert(mesh:GetClosestPointOnSurface(probe.Position)==probe.Position,"projected onto seam")
        end
        probe:Destroy()
        local cam=Instance.new("Camera",workspace)
        for _,dir in {-1,1} do
            for _,y in {0,.7} do
                local origin=v(4-dir,y,0)
                local delta=v(dir*24,0,0)
                local across=v(4+dir,y,0)
                cam.CFrame,cam.Focus=CFrame.new(origin),CFrame.new(across)
                assert(#cam:GetPartsObscuringTarget({across},{})==0,"camera saw seam")
                assert(cam:GetLargestCutoffDistance({})==0,"camera cutoff at seam")
                local outside=v(4+dir*12,y,0)
                assert(cam:GetPartsObscuringTarget({across,outside},{})[1]==mesh,"missing exit")
                cam.CFrame,cam.Focus=CFrame.new(outside),CFrame.new(origin)
                assert(math.abs(cam:GetLargestCutoffDistance({})-4)<.001,"wrong exit distance")
                assert(not workspace:Raycast(origin,delta),"internal seam")
                assert(not workspace:Spherecast(origin,.2,delta),"interior sweep")
                local entry=workspace:Raycast(v(4-dir*12,y,0),delta)
                assert(entry and entry.Instance==mesh and math.abs(entry.Distance-4)<.001,"outer face")
            end
        end
        mesh.Size=v(32,4,12)
        mesh.CFrame=CFrame.new(10,20,30)*CFrame.Angles(.2,.5,.9)
        for _,x in {-1,1} do
            local p=mesh.CFrame:PointToWorldSpace(v(x,0,0))
            assert(mesh:GetClosestPointOnSurface(p)==p,"transformed interior")
            local q=mesh.CFrame:PointToWorldSpace(v(x,3,0))
            local hit=mesh.CFrame:PointToObjectSpace(mesh:GetClosestPointOnSurface(q))
            assert((hit-v(x,2,0)).Magnitude<.001,"transformed exterior")
        end
    "#).exec()
}

#[test]
fn touching_others_accounts_for_welded_interiors_at_each_tolerance() -> mlua::Result<()> {
    let (lua, _world) = spatial_test_world(vec![]);
    lua.load(r#"
        local v=Vector3.new
        local model=Instance.new("Model")
        for _,x in {0,8} do
            local p=Instance.new("Part",model)
            p.Size,p.Position=Vector3.one*8,v(x,0,x)
        end
        local mesh=game:GetService("GeometryService"):BakeToMeshAsync(model)
        mesh.Anchored,mesh.Parent=true,workspace
        local probe=Instance.new("Part",workspace)
        probe.Anchored=true
        for _,size in {1,.05} do
            probe.Size=Vector3.one*size
            for _,eps in {0,.01,.1} do
                local function check(x,z,expected)
                    probe.Position=v(x,0,z)
                    for _,part in {probe,mesh} do
                        assert(workspace:ArePartsTouchingOthers({part},eps)==expected,
                            part.ClassName.." size "..size.." tolerance "..eps.." at "..x..","..z)
                    end
                    assert(not workspace:ArePartsTouchingOthers({probe,mesh},eps))
                end
                check(0,0,true)
                check(8,8,true)
                check(0,8,false)
                check(8,0,false)
            end
        end
    "#).exec()
}

#[test]
fn casts_skip_welded_mesh_exits_but_hit_entries() -> mlua::Result<()> {
    let (lua, _world) = spatial_test_world(vec![]);
    lua.load(r#"
        local v=Vector3.new
        local model=Instance.new("Model")
        for _,x in {0,8} do
            local p=Instance.new("Part",model)
            p.Size,p.Position=Vector3.one*8,v(x,0,x)
        end
        local mesh=game:GetService("GeometryService"):BakeToMeshAsync(model)
        mesh.Anchored,mesh.Parent=true,workspace
        local wall=Instance.new("Part",workspace)
        wall.Anchored,wall.Size,wall.Position=true,v(32,1,32),v(0,-12,0)
        local probe=Instance.new("Part")
        probe.Size=Vector3.one
        local down=v(0,-24,0)
        local function check(origin,expected)
            probe.Position=origin
            local function hit(kind,r)
                assert(r and r.Instance==expected,kind.." from "..tostring(origin))
            end
            hit("block",workspace:Blockcast(probe.CFrame,probe.Size,down))
            hit("sphere",workspace:Spherecast(origin,.5,down))
            hit("shape",workspace:Shapecast(probe,down))
            hit("ray",workspace:Raycast(origin,down))
        end
        for _,x in {0,8} do
            check(v(x,0,x),wall)
            check(v(x,8,x),mesh)
            check(v(x,0,8-x),wall)
        end
        probe.Anchored,probe.Position,probe.Parent=true,Vector3.zero,workspace
        assert(workspace:Shapecast(mesh,down).Instance==wall,"enclosing cast source")
    "#).exec()
}

#[test]
fn raycast_skips_the_mesh_it_starts_inside() -> mlua::Result<()> {
    // A closed box mesh around the origin (half size 2).
    let (solid_v, solid_f) = mesh_box([0., 0., 0.], 2., 0, false);
    // Two separate shells in one mesh: an upper box and, below it, a lower box
    // whose triangles are wound inward.
    let (mut shells_v, mut shells_f) = mesh_box([40., 0., 0.], 2., 0, false);
    let (lower_v, lower_f) = mesh_box([40., -6., 0.], 2., 8, true);
    shells_v.extend(lower_v);
    shells_f.extend(lower_f);
    // A hollow box: an outer shell with an inner cavity shell (half size 1).
    let (mut hollow_v, mut hollow_f) = mesh_box([80., 0., 0.], 3., 0, false);
    let (cavity_v, cavity_f) = mesh_box([80., 0., 0.], 1., 8, true);
    hollow_v.extend(cavity_v);
    hollow_f.extend(cavity_f);
    // An open surface: one horizontal square at y = 0.
    let sheet_v = vec![[118., 0., -2.], [122., 0., -2.], [122., 0., 2.], [118., 0., 2.]];
    let sheet_f = vec![[0, 1, 2], [0, 2, 3]];
    let (lua, _world) = spatial_test_world(vec![
        mesh_part("solid", "Solid", &solid_v, &solid_f),
        mesh_part("shells", "Shells", &shells_v, &shells_f),
        mesh_part("hollow", "Hollow", &hollow_v, &hollow_f),
        mesh_part("sheet", "Sheet", &sheet_v, &sheet_f),
    ]);
    let ok: bool = lua
        .load(
            r#"
            local function near(a, b)
                assert(math.abs(a - b) < 1e-6, tostring(a) .. " ~= " .. tostring(b))
            end
            local floor = Instance.new("Part", workspace)
            floor.Anchored = true
            floor.Size = Vector3.new(400, 1, 20)
            floor.CFrame = CFrame.new(60, -20, 0)
            local down = Vector3.new(0, -40, 0)

            -- From inside the solid mesh: the floor, not the mesh's bottom face.
            local r = workspace:Raycast(Vector3.new(0, 1, 0), down)
            assert(r and r.Instance == floor, "solid: hit " .. tostring(r and r.Instance))
            near(r.Position.Y, -19.5)
            -- Sideways and diagonally from inside: nothing at all.
            assert(workspace:Raycast(Vector3.new(0.3, 0.2, 0.1), Vector3.new(10, 0, 0)) == nil)
            assert(workspace:Raycast(Vector3.new(0.3, 0.2, 0.1), Vector3.new(7, 3, -5)) == nil)
            -- From outside the solid mesh is still hit on its top, from above,
            -- and on its side, from the side.
            local top = workspace:Raycast(Vector3.new(0, 5, 0), down)
            assert(top and top.Instance.Name == "Solid")
            near(top.Position.Y, 2); assert(top.Normal.Y > 0.99)
            local side = workspace:Raycast(Vector3.new(-10, 0.5, 0.5), Vector3.new(20, 0, 0))
            assert(side and side.Instance.Name == "Solid"); near(side.Position.X, -2)
            assert(side.Normal.X < -0.99)
            -- Starting on the top face and leaving through it: no hit.
            assert(workspace:Raycast(Vector3.new(0.5, 2, 0.5), Vector3.new(0, 10, 0)) == nil)

            -- Inside the upper shell: the lower shell's top (wound inward), not
            -- the upper shell's bottom.
            local s = workspace:Raycast(Vector3.new(40, 1, 0), down)
            assert(s and s.Instance.Name == "Shells"); near(s.Position.Y, -4)
            assert(s.Normal.Y > 0.99)
            -- From above, the upper shell's top.
            local s2 = workspace:Raycast(Vector3.new(40, 5, 0), down)
            assert(s2 and s2.Instance.Name == "Shells"); near(s2.Position.Y, 2)

            -- Inside the hollow's wall: the cavity's far wall, where the ray
            -- re-enters solid, not the cavity's near wall where it leaves.
            local h = workspace:Raycast(Vector3.new(80, 2, 0), down)
            assert(h and h.Instance.Name == "Hollow"); near(h.Position.Y, -1)
            assert(h.Normal.Y > 0.99)
            -- Inside the cavity (empty space): the cavity floor.
            local c = workspace:Raycast(Vector3.new(80, 0, 0), down)
            assert(c and c.Instance.Name == "Hollow"); near(c.Position.Y, -1)

            -- The open sheet is double-sided from both sides.
            local a = workspace:Raycast(Vector3.new(120, 3, 0), down)
            assert(a and a.Instance.Name == "Sheet"); near(a.Position.Y, 0)
            assert(a.Normal.Y > 0.99)
            local b = workspace:Raycast(Vector3.new(120, -3, 0), Vector3.new(0, 10, 0))
            assert(b and b.Instance.Name == "Sheet"); near(b.Position.Y, 0)
            assert(b.Normal.Y < -0.99)
            return true
            "#,
        )
        .eval()?;
    assert!(ok);
    Ok(())
}

#[test]
fn shape_casts_skip_parts_they_start_overlapping() -> mlua::Result<()> {
    let (lua, _world) = spatial_test_world(vec![]);
    let ok: bool = lua
        .load(
            r#"
            local function near(a, b, eps)
                assert(math.abs(a - b) < (eps or 1e-4), tostring(a) .. " ~= " .. tostring(b))
            end

            -- near spans x in [4, 6]; far spans x in [9, 11].
            local nearPart = Instance.new("Part", workspace)
            nearPart.Anchored = true
            nearPart.Size = Vector3.new(2, 4, 4)
            nearPart.CFrame = CFrame.new(5, 0, 0)

            local farPart = Instance.new("Part", workspace)
            farPart.Anchored = true
            farPart.Size = Vector3.new(2, 4, 4)
            farPart.CFrame = CFrame.new(10, 0, 0)

            local dir = Vector3.new(20, 0, 0)

            -- Control: a block that starts clear of `near` hits its front face.
            local clear = workspace:Blockcast(CFrame.new(2.5, 0, 0), Vector3.new(2, 2, 2), dir)
            assert(clear and clear.Instance == nearPart)
            near(clear.Distance, 0.5)

            -- A start a hair clear of the face (1e-6 studs, typical of a character
            -- resting on a floor) is no GJK convergence error. Roblox (measured on
            -- a server): a block within ~0.000347 studs counts as touching, so the
            -- part is skipped; a sphere hits it at once.
            for _, gap in ipairs({1e-6, 2e-6, 5e-6, 3e-4}) do
                local ok, hair = pcall(workspace.Blockcast, workspace, CFrame.new(3 - gap, 0, 0), Vector3.new(2, 2, 2), dir)
                assert(ok, tostring(hair))
                assert(not hair or hair.Instance ~= nearPart, tostring(gap))
                local sok, shair = pcall(workspace.Spherecast, workspace, Vector3.new(3 - gap, 0, 0), 1, dir)
                assert(sok, tostring(shair))
                assert(shair and shair.Instance == nearPart and shair.Distance < 1e-3)
            end
            local gapHit = workspace:Blockcast(CFrame.new(3 - 4e-4, 0, 0), Vector3.new(2, 2, 2), dir)
            assert(gapHit and gapHit.Instance == nearPart and math.abs(gapHit.Distance - 4e-4) < 1e-5)

            -- Block straddling the near face of `near` (x in [3, 5]): not a hit at
            -- distance 0 and not near's far face at x=6; it goes on to `far`.
            local straddle = workspace:Blockcast(CFrame.new(4, 0, 0), Vector3.new(2, 2, 2), dir)
            assert(straddle and straddle.Instance == farPart, "hit " .. tostring(straddle and straddle.Instance))
            near(straddle.Distance, 4.0)
            near(straddle.Position.X, 9.0)
            near(straddle.Normal.X, -1.0)

            -- Block wholly inside `near` (x in [4.5, 5.5]).
            local inside = workspace:Blockcast(CFrame.new(5, 0, 0), Vector3.new(1, 1, 1), dir)
            assert(inside and inside.Instance == farPart)
            near(inside.Distance, 3.5)

            -- Rotated block whose corner pokes into `near`.
            local reach = math.sqrt(2)
            local rotated = workspace:Blockcast(CFrame.new(3, 0, 0) * CFrame.Angles(0, 0, math.pi / 4), Vector3.new(2, 2, 2), dir)
            assert(rotated and rotated.Instance == farPart)
            near(rotated.Distance, 9 - (3 + reach))

            -- Sphere partly inside `near` (x in [3.5, 5.5]).
            local sphere = workspace:Spherecast(Vector3.new(4.5, 0, 0), 1, dir)
            assert(sphere and sphere.Instance == farPart)
            near(sphere.Distance, 3.5)
            near(sphere.Position.X, 9.0)

            -- Shapecast of a part that overlaps `near` (x in [4, 6] after the move).
            local probe = Instance.new("Part", workspace)
            probe.Anchored = true
            probe.Size = Vector3.new(2, 2, 2)
            probe.CFrame = CFrame.new(5, 0, 0)
            local shaped = workspace:Shapecast(probe, dir)
            assert(shaped and shaped.Instance == farPart, "hit " .. tostring(shaped and shaped.Instance))
            near(shaped.Distance, 3.0)
            -- Same with a CFrame override that only straddles near's face.
            local overridden = workspace:Shapecast(probe, dir, nil, CFrame.new(3.5, 0, 0))
            assert(overridden and overridden.Instance == farPart)
            near(overridden.Distance, 4.5)
            -- A ball probe overlapping `near`.
            probe.Shape = Enum.PartType.Ball
            local ballShaped = workspace:Shapecast(probe, dir)
            assert(ballShaped and ballShaped.Instance == farPart)
            near(ballShaped.Distance, 3.0)
            probe:Destroy()

            -- Overlapping a Ball target is skipped too.
            local ball = Instance.new("Part", workspace)
            ball.Anchored = true
            ball.Shape = Enum.PartType.Ball
            ball.Size = Vector3.new(4, 4, 4)
            ball.CFrame = CFrame.new(-6, 0, 0)
            local fromBall = workspace:Blockcast(CFrame.new(-5, 0, 0), Vector3.new(1, 1, 1), dir)
            assert(fromBall and fromBall.Instance == nearPart)
            near(fromBall.Distance, 8.5)

            -- Overlapping the only part in the path, and every part it reaches, returns nil.
            local alone = workspace:Spherecast(Vector3.new(10, 0, 0), 1, Vector3.new(0, 0, 0.5))
            assert(alone == nil)
            local backwards = workspace:Blockcast(CFrame.new(4, 0, 0), Vector3.new(2, 2, 2), Vector3.new(-1, 0, 0))
            assert(backwards == nil)
            return true
            "#,
        )
        .eval()?;
    assert!(ok);
    Ok(())
}


#[test]
fn make_joints_matches_decoded_patches_not_empty_mesh_bounds() -> mlua::Result<()> {
    let mesh=json!({"id":"panel","class_name":"MeshPart","name":"Panel","parent":"ws",
        "server_owned":true,"received_creation_complete":true,
        "properties":{"Anchored":true,"Size":{"$vector3":[2,8,8]},
            "CFrame":{"$cframe":{"position":[0,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}},
            "CollisionGeometry":{"kind":"triangle_mesh","local_scaled":true,
            "vertices":[[0.5,-0.5,-0.5],[0.5,-0.25,-0.5],[0.5,-0.25,0.5],[0.5,-0.5,0.5],
                        [0.25,0.25,-0.5],[0.25,0.5,-0.5],[0.25,0.5,0.5],[0.25,0.25,0.5]],
            "triangles":[[0,1,2],[0,3,2],[4,5,6],[4,6,7]]}}});
    let (lua,_world)=spatial_test_world(vec![mesh]);
    lua.load(r#"
        local panel=workspace.Panel
        local function probe(x,y)
            local p=Instance.new("Part",workspace)
            p.Size=Vector3.one
            p.CFrame=panel.CFrame*CFrame.new(x,y,0)
            p.LeftSurface=Enum.SurfaceType.Weld
            return p
        end
        local gap,solid,inset=probe(1.5,0),probe(1.5,-3),probe(1,3)
        panel:MakeJoints()
        assert(#gap:GetJoints()==0,"empty space")
        assert(#solid:GetJoints()==1,"outer face")
        assert(#inset:GetJoints()==1,"recessed face")
        panel:BreakJoints()
        panel.CFrame=CFrame.new(10,5,20)*CFrame.Angles(.1,.7,.3)
        panel.Size=Vector3.new(4,8,8)
        local moved=probe(2.5,-3)
        moved:MakeJoints({panel})
        assert(#moved:GetJoints()==1,"rotated and resized")
    "#).exec()
}

#[test]
fn compound_ray_can_reenter_after_an_air_gap() -> mlua::Result<()> {
    let (lua,_world)=spatial_test_world(vec![json!({
        "id":"1:55","class_name":"UnionOperation","name":"Platforms","parent":"ws",
        "server_owned":true,"received_creation_complete":true,
        "properties":{"Anchored":true,"Size":{"$vector3":[6,1,2]},
            "CFrame":{"$cframe":{"position":[0,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}},
            "PhysicalConfigData":{"$bytes_hex":crate::physical_config::tests::platform_hex(0)}}
    })]);
    lua.load(r#"
        local p=workspace.Platforms
        for _,cf in {CFrame.identity,CFrame.new(7,10,-5)*CFrame.Angles(.1,.7,.4)} do
            p.CFrame=cf
            for _,sign in {-1,1} do
                local d=cf.RightVector*sign
                local origin=cf.Position-d*2
                local hit=workspace:Raycast(origin,d*6)
                assert(hit and hit.Instance==p,"lost second platform")
                assert(math.abs(hit.Distance-3)<.001 and hit.Normal:Dot(d)<-.999,"wrong entry")
                assert(not workspace:Raycast(origin,d*2.99),"short ray")
                assert(not workspace:Raycast(origin,-d*6),"exit")
            end
        end
    "#).exec()
}

#[test]
fn a_union_answers_spatial_queries_with_its_replicated_hulls_or_its_box() -> mlua::Result<()> {
    // weird strict dad's house hitbox: a 69 x 25 x 59 union whose
    // PhysicalConfigData holds six hulls with the garage (x 17..35, z 9..29
    // in its space) cut out. Roblox (checked on a server, 6 Dec 2026): a part
    // inside the union's box but outside its shape is not in
    // GetPartsInPart(union), and the union is not in GetPartsInPart(part).
    let hitbox = json!({"id":"1:50","class_name":"UnionOperation","name":"HouseHitbox","parent":"ws",
        "server_owned":true,"received_creation_complete":true,
        "properties":{"Anchored":true,"CanCollide":false,
            "Size":{"$vector3":[69.13855743408203,25.416210174560547,58.92287063598633]},
            "CFrame":{"$cframe":{"position":[0,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}},
            "PhysicalConfigData":{"$bytes_hex": crate::physical_config::tests::HOUSE_HITBOX}}});
    // The same union with data Rove cannot decode answers as its box.
    let plain = json!({"id":"1:51","class_name":"UnionOperation","name":"Plain","parent":"ws",
        "server_owned":true,"received_creation_complete":true,
        "properties":{"Anchored":true,"CanCollide":false,
            "Size":{"$vector3":[10,10,10]},
            "CFrame":{"$cframe":{"position":[200,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}},
            "PhysicalConfigData":{"$bytes_hex":"43534750485300000000424c4f434b"}}});
    let (lua, _world) = spatial_test_world(vec![hitbox, plain]);
    let ok: bool = lua
        .load(
            r#"
            local hitbox = workspace.HouseHitbox
            local function probe(position,size)
                local p = Instance.new("Part", workspace)
                p.Anchored = true
                p.Size = Vector3.one*(size or 1)
                p.CFrame = CFrame.new(position)
                local inUnion = table.find(workspace:GetPartsInPart(hitbox), p) ~= nil
                local unionIn = table.find(workspace:GetPartsInPart(p), hitbox) ~= nil
                p:Destroy()
                assert(inUnion == unionIn, "both directions agree")
                return inUnion
            end
            assert(probe(Vector3.new(25, -9, 4)) == true, "inside the house")
            assert(probe(Vector3.new(25, -9, 20)) == false, "in the garage notch")
            local notch=Vector3.new(25,-9,20)
            local q=hitbox:GetClosestPointOnSurface(notch)
            assert((q-notch).Magnitude>1 and probe(q),"project onto garage wall")
            assert(hitbox:GetClosestPointOnSurface(Vector3.new(-20,0,0))==Vector3.new(-20,0,0))
            local function checkGarage()
                local cf=hitbox.CFrame
                local axis=cf:VectorToWorldSpace(Vector3.zAxis)
                local origin=cf:PointToWorldSpace(notch)
                local camera=Instance.new("Camera",workspace)
                camera.CFrame=CFrame.new(origin+axis*24)
                assert(#camera:GetPartsObscuringTarget({origin})==0,"camera through opening")
                local blocked=camera:GetPartsObscuringTarget({origin,origin-axis*16})
                assert(#blocked==1 and blocked[1]==hitbox,"camera sees interior wall")
                camera.Focus=CFrame.new(origin-axis*16)
                assert(camera:GetLargestCutoffDistance()==0,"noncollidable union")
                hitbox.CanCollide=true
                camera.Focus=CFrame.new(origin)
                camera.CFrame=CFrame.new(origin-axis*16)
                assert(math.abs(camera:GetLargestCutoffDistance()-4.97)<.03,"garage cutoff")
                hitbox.CanCollide=false
                camera:Destroy()
                assert(not workspace:Raycast(origin,axis*40),"empty opening")
                local hit=workspace:Raycast(origin,-axis*30)
                assert(hit and hit.Instance==hitbox,"interior wall")
                assert(math.abs(hit.Distance-11.03)<.03,hit.Distance)
                assert(hit.Normal:Dot(axis)>.999,"wall normal")
                local outside=workspace:Raycast(origin+axis*24,-axis*50)
                assert(outside and math.abs(outside.Distance-hit.Distance-24)<.001,"outside entry")
                assert(not workspace:Raycast(origin+axis*24,-axis*30),"short ray")
                local west=workspace:Raycast(origin,-cf.RightVector*30)
                local lo,hi=0,30
                assert(probe(origin-cf.RightVector*hi),"west solid")
                for _=1,14 do
                    local mid=(lo+hi)/2
                    if probe(origin-cf.RightVector*mid,.01) then hi=mid else lo=mid end
                end
                assert(west and west.Instance==hitbox and west.Distance>=lo and west.Distance<=hi+.01,
                    "west wall "..tostring(west and west.Distance).." probe "..hi)
                assert(not workspace:Raycast(origin-axis*16,axis*40),"ignore exit from inside")
                local pad=Instance.new("Part",workspace)
                pad.Size=Vector3.one
                pad.FrontSurface=Enum.SurfaceType.Weld
                pad.CFrame=cf*CFrame.new(25,-9,hitbox.Size.Z*.5+.5)
                pad:MakeJoints({hitbox})
                assert(#pad:GetJoints()==0,"no weld over the garage opening")
                pad.CFrame=cf*CFrame.new(25,-9,20-hit.Distance+.5)
                pad:MakeJoints({hitbox})
                assert(#pad:GetJoints()==1,"weld at recessed garage wall")
                pad:BreakJoints()
                pad:Destroy()
            end
            checkGarage()
            hitbox.CFrame=CFrame.new(80,40,30)*CFrame.Angles(.4,.7,.2)
            checkGarage()
            hitbox.CFrame=CFrame.identity
            assert(probe(Vector3.new(-20, 0, 0)) == true, "in the west half")
            assert(probe(Vector3.new(50, 0, 0)) == false, "outside the box")
            -- Undecodable data: the box.
            local plain = workspace.Plain
            local fallback=workspace:Raycast(Vector3.new(200,0,10),-Vector3.zAxis*20)
            assert(fallback and fallback.Instance==plain and math.abs(fallback.Distance-5)<.001)
            local edge=workspace:Raycast(Vector3.new(200,0,5),-Vector3.zAxis*10)
            assert(edge and edge.Instance==plain and edge.Distance==0,"box boundary")
            local p = Instance.new("Part", workspace)
            p.Anchored = true
            p.Size = Vector3.new(1, 1, 1)
            p.CFrame = CFrame.new(204, 4, 4)
            assert(#workspace:GetPartsInPart(plain) == 1)
            return true
            "#,
        )
        .eval()?;
    assert!(ok);
    Ok(())
}

/// Crossroads (place 1818) as received: a MaterialService without its override
/// fields, R15 MeshParts with box physics (NaN UnscaledVolume) and MeshParts with
/// mesh geometry. Expected values are Roblox's (oc-luau, 6 Dec 2026: the same meshes
/// made with AssetService:CreateMeshPartAsync and resized to these Sizes).
fn crossroads_mesh_snapshot(complete: bool) -> serde_json::Value {
    let frame = |x: f64| json!({"$cframe":{"position":[x,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}});
    let mesh = |id: &str, class: &str, x: f64, size: [f64; 3], initial: [f64; 3], volume: serde_json::Value, cofm: serde_json::Value| {
        json!({"id":id,"class_name":class,"name":id,"parent":"ws","properties":{
            "Size":{"$vector3":size},"InitialSize":{"$vector3":initial},
            "UnscaledVolume":volume,"UnscaledCofm":cofm,"CFrame":frame(x),
            "Material":{"$enum":{"type":"Material","value":256}},"MaterialVariant":"",
            "CustomPhysicalProperties":null,"Anchored":false,"Massless":false,"RootPriority":0
        }})
    };
    let nan = json!({"$number":"nan"});
    json!({"version":1,"sequence":0,"initial_replication_complete":complete,"nodes":[
        {"id":"game","class_name":"DataModel","name":"game"},
        {"id":"ms","class_name":"MaterialService","name":"MaterialService","parent":"game","properties":{}},
        {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game"},
        mesh("head","MeshPart",0.,
            [1.2606862783432007, 1.2502154111862183, 1.2677152156829834],
            [1.1544922590255737, 1.1449034214019775, 1.1609290838241577],
            json!(1.131960153579712),
            json!({"$vector3":[0.00017572854994796216, 0.028140302747488022, -0.0327022485435009]})),
        mesh("hand","MeshPart",10.,
            [0.983672022819519, 0.14317210018634796, 0.9588782787322998],
            [0.90549755096435547, 0.13179391622543335, 0.88267421722412109],
            json!(1.3598435543826781e-05), json!({"$vector3":[0.,0.,0.]})),
        mesh("torso","MeshPart",20.,
            [2.172666072845459, 2.0008318424224854, 1.0863347053527832],
            [1.9999997615814209, 1.841821551322937, 1.0000014305114746],
            json!(3.5932323932647705), json!({"$vector3":[0.,0.,0.]})),
        mesh("r15foot","MeshPart",30.,
            [0.7877451777458191, 0.8954828977584839, 1.3573377132415771],
            [0.7213894128799438, 0.8200517892837524, 1.2430022954940796],
            nan.clone(), json!({"$vector3":[nan.clone(), nan.clone(), nan.clone()]})),
        mesh("union","UnionOperation",40.,
            [12.,8.,8.], [6.,4.,4.], json!(80.233116149902344),
            json!({"$vector3":[-0.44500136375427246, 0., 0.]})),
        // Crossroads' Terrain arrives with none of its mass inputs.
        {"id":"terrain","class_name":"Terrain","name":"Terrain","parent":"ws","properties":{
            "CFrame":frame(0.)}}
    ]})
}

#[test]
fn welded_mesh_revisions_invalidate_the_other_members_mass_report() {
    let frame = |x| json!({"$cframe":{"position":[x,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}});
    for (mode, field, report, expected, x) in [
        (0,"PhysicalConfigData",2,56.,256./56.),
        (2,"CollisionFidelity",2,104.,576./104.),
        (0,"PhysicalConfigData",3,72.,9.),
    ] {
        let snapshot=json!({"version":1,"sequence":3,"nodes":[
            {"id":"game","class_name":"DataModel","name":"game"},
            {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game"},
            {"id":"root","class_name":"Part","name":"root","parent":"ws","server_owned":true,
             "property_revisions":{"AssemblyMass":report,"AssemblyCenterOfMass":report},
             "properties":{"CFrame":frame(0),"Mass":8.,"Anchored":false,"Massless":false,
                "Shape":{"$enum":{"type":"PartType","value":1}},"Size":{"$vector3":[2,2,2]},
                "AssemblyMass":72.,"AssemblyCenterOfMass":{"$vector3":[9,0,0]}}},
            {"id":"m","class_name":"MeshPart","name":"m","parent":"ws","server_owned":true,
             "property_revisions":{(field):3,"Mass":2},
             "properties":{"CFrame":frame(6),"Size":{"$vector3":[6,2,4]},"Mass":64.,
                "Anchored":false,"Massless":false,"CollisionFidelity":mode,
                "PhysicalConfigData":{"$bytes_hex":crate::physical_config::tests::platform_hex(3)},
                "CustomPhysicalProperties":{"$physical_properties":[2,0,0,1,1]}}},
            {"id":"w","class_name":"WeldConstraint","name":"w","parent":"ws","server_owned":true,
             "properties":{"Part0":{"$ref":"root"},"Part1":{"$ref":"m"},"Enabled":true}}
        ]});
        let ctx: WorldRef = Rc::new(RefCell::new(World::from_snapshot(&snapshot,None).unwrap()));
        let mass = super::mass_assembly_value(&ctx,"root","AssemblyMass").unwrap();
        assert_eq!(mass,json!(expected),"{field}, report {report}");
        let center = super::assembly_center_for_motion(&ctx,"root").unwrap();
        assert!((center[0]-x).abs()<1e-7,"{field}: {center:?}");
    }
}

#[test]
fn local_mesh_uses_closed_hulls_when_mass_geometry_is_missing() {
    use super::part_mass_properties as mass;
    let config = crate::physical_config::tests::platform_hex(3);
    for (mode,expected) in [(0,48.),(2,96.)] {
        let snapshot=json!({"version":1,"sequence":3,"nodes":[
            {"id":"game","class_name":"DataModel","name":"game"},
            {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game"},
            {"id":"m","class_name":"MeshPart","name":"m","parent":"ws","server_owned":true,
             "properties":{"Size":{"$vector3":[6,2,4]},"CollisionFidelity":mode,
                "PhysicalConfigData":{"$bytes_hex":config},
                "CustomPhysicalProperties":{"$physical_properties":[2,0,0,1,1]}}}
        ]});
        let ctx: WorldRef = Rc::new(RefCell::new(World::from_snapshot(&snapshot,None).unwrap()));
        let measured=mass::read(&ctx,"m").unwrap();
        assert!((measured-expected).abs()<1e-7,"mode {mode}: {measured}");
        assert!((mass::volume(&ctx,"m",[6.,2.,4.])*2.-expected).abs()<1e-7);
        let center=super::mass_local_center(&ctx,"m").unwrap();
        if mode==2 {
            assert_eq!(center,[0.;3]);
        } else {
            assert!((center[0]+2./3.).abs()<1e-7);
            let tensor=super::assembly_inertia::unit_mesh(&ctx,"m",[6.,2.,4.]).unwrap();
            assert!((tensor[0][1]-8./27.).abs()<1e-7);
            let mut observation=mass::Observation::capture(&ctx,"m").unwrap();
            let mut edit=|key: &'static str, value: serde_json::Value, seq, expected: f64| {
                observation.update(&std::collections::BTreeMap::from([(key,&value)]),Some(seq));
                assert!((observation.read().unwrap()-expected).abs()<1e-7,"{key}");
            };
            edit("Size",json!({"$vector3":[12,2,4]}),4,96.);
            edit("Mass",json!(91.),5,91.);
            edit("CollisionFidelity",json!(2),6,192.);
            edit("CollisionFidelity",json!(0),7,96.);
            edit("PhysicalConfigData",json!({"$bytes_hex":crate::physical_config::tests::platform_hex(1)}),8,128.);
        }
    }
}

#[test]
fn mesh_parts_and_unions_weigh_their_replicated_mesh_volume_like_roblox() {
    use super::part_mass_properties;
    for complete in [false, true] {
        let world: WorldRef = Rc::new(RefCell::new(
            World::from_snapshot(&crossroads_mesh_snapshot(complete), None).unwrap(),
        ));
        let mass = |id: &str| part_mass_properties::read(&world, id).unwrap() as f32;
        // Mesh volume x Size/InitialSize, float32, bit for bit.
        assert_eq!(mass("head"), 1.0317562818527222);
        assert_eq!(mass("hand"), 1.22032661238336e-05);
        assert_eq!(mass("torso"), 3.2245748043060303);
        // UnionAsync of a 4-stud block and ball: 80.2331 at 6x4x4, eight times at double size.
        assert_eq!(mass("union"), 449.30545043945312);
        // Box physics (CSGPHS "BLOCK", NaN volume): the Size box, centre at the origin.
        let foot = 0.7877451777458191 * 0.8954828977584839 * 1.3573377132415771 * (0.7f32 as f64);
        assert_eq!(mass("r15foot"), foot as f32);
        // Terrain: always a 2044x252x2044 box of Plastic, anchored.
        assert_eq!(mass("terrain"), 736987904.);
        assert_eq!(super::mass_assembly_value(&world, "terrain", "AssemblyMass").unwrap(), json!({"$number":"inf"}));
        assert_eq!(
            super::part_mass_properties::effective(&world, "terrain").unwrap()["$physical_properties"][0].as_f64().unwrap() as f32,
            0.7
        );
        let center = super::mass_local_center(&world, "head").unwrap().map(|v| v as f32);
        assert_eq!(center, [0.00019189264276064932, 0.030728740617632866, -0.035710308700799942]);
        assert_eq!(super::mass_local_center(&world, "union").unwrap()[0] as f32, -0.8900027275085449);
        assert_eq!(super::mass_local_center(&world, "r15foot").unwrap(), [0.; 3]);
    }
}

#[test]
fn mesh_mass_follows_material_and_custom_density_and_sums_into_assemblies() {
    let mut snapshot = crossroads_mesh_snapshot(true);
    let nodes = snapshot["nodes"].as_array_mut().unwrap();
    let head = nodes.iter_mut().find(|n| n["id"] == "head").unwrap();
    head["properties"]["Material"] = json!({"$enum":{"type":"Material","value":512}});
    let torso = nodes.iter_mut().find(|n| n["id"] == "torso").unwrap();
    torso["properties"]["CustomPhysicalProperties"] =
        json!({"$physical_properties":[3.3f32 as f64, 0.3f32 as f64, 0.5, 1.0, 1.0]});
    nodes.push(json!({"id":"weld","class_name":"WeldConstraint","name":"WeldConstraint","parent":"ws",
        "properties":{"Part0":{"$ref":"head"},"Part1":{"$ref":"r15foot"},"Enabled":true}}));
    let world: WorldRef = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    let mass = |id: &str| super::part_mass_properties::read(&world, id).unwrap() as f32;
    // Roblox (checked): Wood 0.51587814, CustomPhysicalProperties density 3.3 -> 15.201567.
    assert_eq!(mass("head"), 0.51587814092636108);
    assert_eq!(mass("torso"), 15.201566696166992);
    let total = super::mass_assembly_value(&world, "head", "AssemblyMass").unwrap();
    assert_eq!(total, json!((mass("head") + mass("r15foot")) as f64));
}

#[test]
fn received_material_service_without_override_fields_uses_roblox_defaults() {
    // Crossroads' MaterialService arrives with no PlasticName; Roblox's default is the
    // material's own name ("Plastic", checked), which is no override.
    for complete in [false, true] {
        let world: WorldRef = Rc::new(RefCell::new(
            World::from_snapshot(&crossroads_mesh_snapshot(complete), None).unwrap(),
        ));
        assert_eq!(super::super::material_service::override_name(&world, "ms", 256).unwrap(), "Plastic");
        assert_eq!(super::super::material_service::override_name(&world, "ms", 1376).unwrap(), "Asphalt");
        assert!(super::super::material_service::received_physical(&world, 256, "").unwrap().is_none());
        let physical = super::part_mass_properties::effective(&world, "head").unwrap();
        assert_eq!(physical["$physical_properties"][0].as_f64().unwrap() as f32, 0.7);
    }
}

#[test]
fn shared_and_one_shot_spatial_filters_match_at_index_boundaries() {
    use super::{FilterIds, IdSet, QueryIds};
    for count in [0, 1, 8, 9, 129, 4096, 65535, 65536] {
        let mut ids = vec!["repeated".to_string(); count];
        if let Some(last) = ids.last_mut() {
            *last = "last".to_string();
        }
        let shared = FilterIds::Shared(QueryIds::from(ids.clone()));
        let local = FilterIds::Local(ids);
        for source in [&shared, &local] {
            let set = IdSet::new(source);
            assert_eq!(set.is_empty(), count == 0);
            assert_eq!(set.contains("last"), count != 0);
            assert_eq!(set.contains("repeated"), count > 1);
            assert!(!set.contains("missing"));
        }
    }
}

#[test]
fn dense_window_narrows_around_local_queries() {
    let parts = (0..2048).map(|i| {
        let x = if i == 0 { 0 } else { 20 + i % 40 };
        json!({"id":format!("p{i}"),"name":format!("P{i}"),"class_name":"Part","parent":"ws",
            "properties":{"Size":{"$vector3":[2,2,2]},"Shape":1,
                "CFrame":{"$cframe":{"position":[x,0,0],"rotation_id":2}}}})
    }).collect();
    let (_lua, ctx) = spatial_test_world(parts);
    let query = |x: f64| {
        let w = ctx.borrow();
        let low = [x - 1., -5., -1.];
        let high = [x + 1., 5., 1.];
        let (cache, windowed) = super::RayCache::spatial_rows(&w, low, high);
        let count = cache.spatial_candidates(windowed, low, high).count();
        (windowed, count)
    };
    query(0.);
    query(0.);
    let start = std::time::Instant::now();
    let mut reused = 0;
    for i in 0..1000 {
        let (cached, count) = query((i % 2) as f64);
        assert_eq!(count, 1);
        reused += usize::from(cached);
    }
    eprintln!("dense camera: {reused} reused in {:?}", start.elapsed());
    assert_eq!(reused, 1000);
    ctx.borrow_mut().nodes.pose_data_mut("p1").unwrap().local_overrides
        .write_frame([0.; 3], super::IDENTITY_ROT);
    assert_eq!(query(0.), (true, 2));
    let full = query(40.);
    assert!(!full.0 && full.1 > 1);
    assert_eq!(query(40.).1, full.1);
}

#[test]
fn a_full_ray_window_always_falls_back_without_hiding_later_candidates() -> mlua::Result<()> {
    // Identical poses force a dense window. The first N entries are not
    // necessarily the nearest hit, and must never become the search set.
    let n = super::RayWindow::MAX_ROWS * 2 + 1;
    let parts = (0..n).map(|i| {
        let name = format!("part{i}");
        json!({"id":name,"class_name":"Part","name":name,"parent":"ws","properties":{
            "CFrame":{"$cframe":{"position":[0,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}},
            "Size":{"$vector3":[4,4,4]}
        }})
    }).collect();
    let (_lua, ctx) = spatial_test_world(parts);
    let w = ctx.borrow();
    super::RayCache::refresh(&w);
    let cache = w.ray_cache.borrow();
    let last = cache.parts.last().unwrap().id.to_string();
    drop(cache);
    let filter = super::Filter { include_active: true, include: vec![last.clone()].into(), ..Default::default() };
    let groups = super::query_groups(&w, "ws")?;
    for _ in 0..3 {
        let hit = super::cast_ray_in_world(&ctx, &w, "ws", [0., 10., 0.], [0., -1., 0.],
            20., &filter, Some(&groups), &mut 0)?;
        assert_eq!(hit.unwrap().id, last);
    }
    let cache = w.ray_cache.borrow();
    assert_eq!(cache.window.as_ref().unwrap().rows.len(), super::RayWindow::MAX_ROWS);
    let first = cache.parts[0].id.to_string();
    drop(cache);
    drop(w);
    // Removing one row from a truncated window must not hide the tail.
    ctx.borrow_mut().nodes.pose_data_mut(&first).unwrap().local_overrides
        .write_frame([500., 0., 0.], super::IDENTITY_ROT);
    let w = ctx.borrow();
    let hit = super::cast_ray_in_world(&ctx, &w, "ws", [0., 10., 0.], [0., -1., 0.],
        20., &filter, Some(&groups), &mut 0)?;
    assert_eq!(hit.unwrap().id, last);
    Ok(())
}

#[test]
fn repeated_ray_windows_match_full_scans_after_moves_filters_and_removals() -> mlua::Result<()> {
    use super::{Filter, RayWindow, cast_ray_in_world, query_groups};
    let id = [1., 0., 0., 0., 1., 0., 0., 0., 1.];
    let parts = (0..640).map(|n| {
        let position = [(n % 32) as f64 * 10., 0., (n / 32) as f64 * 10.];
        let name = format!("part{n}");
        json!({"id":name,"class_name":"Part","name":name,"parent":"ws","properties":{
            "CFrame":{"$cframe":{"position":position,"rotation":id}},"Size":{"$vector3":[4,4,4]},
            "CollisionGroup":if n == 10 { "Ghost" } else { "Default" }
        }})
    }).collect();
    let (_lua, ctx) = spatial_test_world(parts);
    let cast = |x, z, filter: &Filter| {
        let w = ctx.borrow();
        let groups = query_groups(&w, "ws")?;
        let hit = cast_ray_in_world(&ctx, &w, "ws", [x, 30., z], [0., -1., 0.], 60.,
            filter, Some(&groups), &mut 0)?;
        Ok::<_, mlua::Error>(hit.map(|h| h.resolve(&w)).map(|h| (h.id, h.distance, h.normal, h.material)))
    };
    let filter = Filter::default();
    let compare = |x, z, filter: &Filter| {
        // Force a full walk without discarding the underlying pose cache.
        ctx.borrow().ray_cache.borrow_mut().window = None;
        let full = cast(x, z, filter)?;
        assert_eq!(cast(x, z, filter)?, full);
        let w = ctx.borrow();
        let cache = w.ray_cache.borrow();
        let window = cache.window.as_ref().unwrap();
        assert!(window.populated && window.rows.len() < RayWindow::MAX_ROWS);
        Ok::<_, mlua::Error>(full.map(|hit| hit.0))
    };
    assert_eq!(compare(0., 0., &filter)?.as_deref(), Some("part0"));
    assert!(cast(0., 0., &Filter { exclude: vec!["part0".into()].into(), ..Filter::default() })?.is_none());
    assert_eq!(cast(60., 60., &filter)?.unwrap().0, "part198");
    assert_eq!(cast(310., 190., &filter)?.unwrap().0, "part639");
    assert_eq!(compare(310., 190., &filter)?.as_deref(), Some("part639"));
    ctx.borrow_mut().nodes.pose_data_mut("part0").unwrap().local_overrides
        .write_frame([310., 6., 190.], id);
    assert_eq!(cast(310., 190., &filter)?.unwrap().0, "part0");
    // The very first query after motion should reuse the populated window.
    assert!(ctx.borrow().ray_cache.borrow().window.as_ref().unwrap().populated);
    assert_eq!(compare(310., 190., &filter)?.as_deref(), Some("part0"));
    ctx.borrow_mut().apply_delta(&json!({"version":1,"delta":true,"sequence":1,"actions":[
        {"kind":"remove","sequence":1,"id":"part0"}
    ]}), None).unwrap();
    assert_eq!(cast(310., 190., &filter)?.unwrap().0, "part639");
    assert_eq!(compare(310., 190., &filter)?.as_deref(), Some("part639"));
    assert!(compare(100., 0., &filter)?.is_none());
    assert_eq!(compare(100., 0., &Filter { collision_group:"Ghost".into(), ..Filter::default() })?.as_deref(), Some("part10"));
    Ok(())
}

#[test]
fn cached_strict_cull_gives_fast_cull_parts_answer_before_and_after_changes() {
    use super::{fast_cull_part, part_class_info, FastCull, RayCache, ShapeMode, WorldAabb};
    let cf = |x: f64, y: f64, z: f64, r: [f64; 9]| json!({"$cframe":{"position":[x,y,z],"rotation":r}});
    let id = [1., 0., 0., 0., 1., 0., 0., 0., 1.];
    let tilted = [0.6, -0.8, 0., 0.8, 0.6, 0., 0., 0., 1.];
    let size = |x: f64, y: f64, z: f64| json!({"$vector3":[x,y,z]});
    let part = |name: &str, class: &str, props: serde_json::Value| {
        json!({"id":name,"class_name":class,"name":name,"parent":"ws","properties":props})
    };
    let snapshot = json!({"version":1,"sequence":0,"nodes":[
        {"id":"ws","class_name":"Workspace","name":"Workspace","properties":{}},
        part("block", "Part", json!({"CFrame":cf(0.,0.,0.,id),"Size":size(4.,4.,4.)})),
        part("ball", "Part", json!({"CFrame":cf(10.,0.,0.,tilted),"Size":size(2.,2.,2.),"Shape":{"$enum":{"type":"PartType","value":0}}})),
        part("bad_shape", "Part", json!({"CFrame":cf(20.,0.,0.,id),"Size":size(2.,2.,2.),"Shape":{"$enum":{"type":"PartType","value":9}}})),
        part("wedge", "WedgePart", json!({"CFrame":cf(0.,10.,0.,tilted),"Size":size(2.,3.,4.)})),
        part("mesh", "MeshPart", json!({"CFrame":cf(0.,0.,10.,id),"Size":size(2.,2.,2.)})),
        part("no_size", "Part", json!({"CFrame":cf(0.,-10.,0.,id)})),
        part("far", "Part", json!({"CFrame":cf(1e39,0.,0.,id),"Size":size(2.,2.,2.)})),
        part("ghost", "Part", json!({"CFrame":cf(-10.,0.,0.,id),"Size":size(2.,2.,2.),"CollisionGroup":"Ghost"})),
        {"id":"folder","class_name":"Folder","name":"Folder","parent":"ws","properties":{}},
    ]});
    let world = World::from_snapshot(&snapshot, None).unwrap();
    let mut world = world;
    let boxes = [
        WorldAabb { low: [-1., -1., -1.], high: [1., 1., 1.] },
        WorldAabb { low: [-30., -30., -30.], high: [30., 30., 30.] },
        WorldAabb { low: [9., -1., -1.], high: [11., 1., 1.] },
        WorldAabb { low: [100., 100., 100.], high: [101., 101., 101.] },
    ];
    let show = |c: FastCull| match c {
        FastCull::Culled => "culled".to_string(),
        FastCull::Fallback => "fallback".to_string(),
        FastCull::Candidate(p) => format!("{:?} {:?} {:?} {:?} {} {}", p.pos, p.rot, p.size, p.ext, p.is_identity, p.shape),
    };
    let compare = |world: &World| {
        RayCache::refresh(world);
        let cache = world.ray_cache.borrow();
        let ids: Vec<String> = world.nodes.ids().map(str::to_owned).collect();
        let mut candidates = 0;
        for id in &ids {
            if !world.nodes.is_live(id) {
                continue;
            }
            let class_name = world.nodes.class_name(id).unwrap();
            let part_class = part_class_info(class_name);
            for query in boxes {
                for group in [false, true] {
                    let expected = show(fast_cull_part(
                        world, id, class_name, part_class, query, ShapeMode::Strict, false, false, true, group,
                    ));
                    let cached = show(cache.find(id).map_or(super::FastCull::Culled, |i|
                        RayCache::strict_cull(&cache.parts[i], query, group)));
                    assert_eq!(cached, expected, "{id} {:?}-{:?} group={group}", query.low, query.high);
                    candidates += usize::from(expected.len() > 8);
                    let expected_bounds = show(fast_cull_part(
                        world, id, class_name, part_class, query, ShapeMode::Ignore, true, true, false, group,
                    ));
                    let cached_bounds = show(cache.find(id).map_or(FastCull::Culled, |i|
                        RayCache::bounds_cull(world, &cache.parts[i], query, group, false)));
                    assert_eq!(cached_bounds, expected_bounds, "bounds {id} {:?}-{:?} group={group}", query.low, query.high);
                }
            }
        }
        assert!(candidates > 0);
    };
    compare(&world);
    world
        .apply_delta(
            &json!({"version":1,"delta":true,"sequence":5,"actions":[
                {"kind":"set","sequence":1,"id":"block","fields":{"CFrame":cf(9.5,0.,0.,tilted),"Size":size(1.,1.,1.)}},
                {"kind":"set","sequence":2,"id":"bad_shape","fields":{"Shape":{"$enum":{"type":"PartType","value":2}}}},
                {"kind":"set","sequence":3,"id":"ghost","fields":{"CollisionGroup":"Default"}},
                {"kind":"create","sequence":4,"id":"late","node":part("late", "Part", json!({"CFrame":cf(0.,0.,0.,id),"Size":size(1.,1.,1.)}))},
                {"kind":"remove","sequence":5,"id":"ball"}
            ]}),
            None,
        )
        .unwrap();
    compare(&world);
    // Pose-only paths, followed by a mixed write in each order. Always
    // compare the cached answer to an independently recomputed query.
    for name in ["mesh", "wedge", "late", "bad_shape", "block"] {
        world.nodes.pose_data_mut(name).unwrap().local_overrides.write_frame([9., 0., 0.], tilted);
    }
    compare(&world);
    world.nodes.pose_data_mut("mesh").unwrap().local_overrides.write_frame([0., 0., 0.], id);
    world.nodes.data_mut("mesh").unwrap().local_overrides.insert_ref("Size", &size(31., 2., 2.));
    world.nodes.data_mut("block").unwrap().local_overrides.insert_ref("CollisionGroup", &json!("Other"));
    world.nodes.pose_data_mut("block").unwrap().local_overrides.write_frame([0., 0., 0.], id);
    compare(&world);
    // Invalid rotations and newly arrived mesh geometry must restore fallback.
    world.nodes.pose_data_mut("wedge").unwrap().local_overrides.write_frame([0.; 3], [0.; 9]);
    world.nodes.data_mut("mesh").unwrap().local_overrides.insert_ref("CollisionGeometry", &json!({}));
    world.nodes.pose_data_mut("mesh").unwrap().local_overrides.write_frame([1.; 3], id);
    compare(&world);
}
