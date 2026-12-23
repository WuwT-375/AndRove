use super::*;
use crate::rust_host::movement;

fn rig(lua: &Lua, root: &WorldRef, actor: &WorldRef) {
    lua.load(r#"
        local a=Instance.new("Part",workspace);a.Name="A";a.RootPriority=100
        local b=Instance.new("Part",workspace);b.Name="B";b.CFrame=CFrame.new(4,0,0)
        local c=Instance.new("Part",workspace);c.Name="C";c.CFrame=CFrame.new(8,0,0)
        local ab=Instance.new("Motor6D",a);ab.Name="AB";ab.Part0=a;ab.Part1=b;ab.C0=CFrame.new(4,0,0)
        local bc=Instance.new("Motor6D",b);bc.Name="BC";bc.Part0=b;bc.Part1=c;bc.C0=CFrame.new(4,0,0)
    "#).exec().unwrap();
    movement::flush_joint_poses(lua, root).unwrap();
    actor.borrow_mut().sync_actor_fork(&root.borrow());
    root.borrow_mut().effects.clear();
    actor.borrow_mut().effects.clear();
}
fn merge(lua: &Lua, root: &WorldRef, actor: &WorldRef) -> MergeReport {
    merge_actor_journal(lua, root, actor, "worker", &actor_journal(actor)).unwrap()
}

#[test]
fn worker_joint_retargets_respect_deleted_targets_and_engine_rewiring() {
    for (class, field, suffix) in [
        ("WeldConstraint", "Part0", ""),
        ("Motor6D", "Part1", ""),
        ("RigidConstraint", "Attachment0", ".Socket"),
        ("RodConstraint", "Attachment1", ".Socket"),
    ] {
        for deleted in [true, false] {
            let (lua, root, worker, actor) = setup_worlds();
            lua.load(format!(r#"
                for _,name in ipairs({{"Old","Target","New"}}) do
                    local p=Instance.new("Part",workspace)
                    p.Name=name
                    Instance.new("Attachment",p).Name="Socket"
                end
                local j=Instance.new("{class}",workspace)
                j.Name="Link"
                j.{field}=workspace.Old{suffix}
            "#)).exec().unwrap();
            actor.borrow_mut().sync_actor_fork(&root.borrow());
            worker.load(format!("workspace.Link.{field}=workspace.Target{suffix}; workspace.Link.Name='Stale'; workspace.Part.Anchored=true")).exec().unwrap();
            let expected = if deleted {
                lua.load("workspace.Target:Destroy()").exec().unwrap();
                "Old"
            } else {
                let id = |path: &str| world::instance_id(&lua.load(format!("return workspace.{path}")).eval::<Value>().unwrap()).unwrap();
                let target = id(&format!("New{suffix}"));
                world::set_engine_property(&root, &id("Link"), field, json!({"$ref":target}), None).unwrap();
                "New"
            };
            let check = format!("assert(workspace.Link.{field}==workspace.{expected}{suffix})");
            lua.load(&check).exec().unwrap();
            let report = merge(&lua, &root, &actor);
            assert_eq!(report.applied, 1, "{class} {deleted} {report:?}");
            assert_eq!(report.conflicts.len(), 2);
            for vm in [&lua, &worker] {
                vm.load(&check).exec().unwrap();
                vm.load("assert(workspace.Part.Anchored)").exec().unwrap();
            }
        }
    }
}

#[test]
fn rejected_joint_inputs_block_the_solver_and_dependent_limb_edits() {
    for (input, action) in [
        ("workspace.A", "workspace.A.AB.C0=CFrame.new(x,0,0)"),
        ("workspace.B", "workspace.B.Position=Vector3.new(x,0,0)"),
        ("workspace.A.AB", "workspace.A.AB.Transform=CFrame.new(x,0,0)"),
    ] {
        let (lua, root, worker, actor) = setup_worlds();
        rig(&lua, &root, &actor);
        worker.load(format!(r#"
            local input={input}
            input:SetAttribute("Offset",6)
            local x=input:GetAttribute("Offset")
            {action}
        "#)).exec().unwrap();
        movement::flush_joint_poses(&worker, &actor).unwrap();
        worker.load("workspace.B.Transparency=.5; workspace.Part.Anchored=true").exec().unwrap();
        lua.load(format!("{input}:SetAttribute('Offset',99)")).exec().unwrap();
        let report = merge(&lua, &root, &actor);
        assert_eq!(report.applied, 1, "{input}: {report:?}");
        for vm in [&lua, &worker] {
            vm.load(format!(r#"
                assert({input}:GetAttribute("Offset")==99)
                assert(workspace.A.AB.C0.X==4 and workspace.A.AB.Transform.X==0)
                assert(workspace.B.Position.X==4 and workspace.C.Position.X==8)
                assert(workspace.B.Transparency==0 and workspace.Part.Anchored)
            "#)).exec().unwrap();
        }
    }
}

#[test]
fn actor_joint_writes_preserve_follow_up_edits_on_each_moved_limb() {
    for edit in [
        "workspace.A.AB.C0=CFrame.new(6,0,0)",
        "workspace.B.Position=Vector3.new(6,0,0)",
        "workspace.A.AB.Transform=CFrame.new(2,0,0)",
    ] {
        let (lua, root, worker, actor) = setup_worlds();
        rig(&lua, &root, &actor);
        worker.load(edit).exec().unwrap();
        movement::flush_joint_poses(&worker, &actor).unwrap();
        worker.load(r#"
            workspace.B.Transparency=.25
            workspace.C.Transparency=.5
            workspace.A.AB.Name="Moved"
        "#).exec().unwrap();
        lua.load("workspace.Part.Anchored=true").exec().unwrap();
        let report = merge(&lua, &root, &actor);
        assert!(report.conflicts.is_empty(), "{edit}: {report:?}");
        for vm in [&lua, &worker] {
            vm.load(r#"
                assert(workspace.B.Position.X==6)
                assert(workspace.B.Transparency==.25 and workspace.C.Transparency==.5)
                assert(workspace.A.Moved:IsA("Motor6D"))
            "#).exec().unwrap();
        }
    }
}

#[test]
fn actor_joint_offsets_and_rebases_replay_in_order() {
    let (lua, root, alua, actor) = setup_worlds();
    rig(&lua, &root, &actor);
    alua.load(
        r#"
        workspace.A.AB.C0=CFrame.new(6,0,0)
        workspace.B.Position=Vector3.new(7,2,0)
        workspace.B.BC.C1=CFrame.new(1,0,0)
    "#,
    )
    .exec()
    .unwrap();
    let report = merge(&lua, &root, &actor);
    assert_eq!(report.applied, 3, "{report:?}");
    assert!(report.conflicts.is_empty(), "{report:?}");
    for vm in [&lua, &alua] {
        vm.load("assert(workspace.A.Position.X==0 and workspace.B.Position.X==7 and workspace.C.Position.X==9)").exec().unwrap();
    }
}

#[test]
fn actor_bone_pose_carries_limb_relative_to_the_current_root() {
    let (lua, root, alua, actor) = setup_worlds();
    lua.load(r#"
        local a = Instance.new("Part",workspace)
        a.Name,a.Anchored = "A",true
        local b = Instance.new("Part",workspace)
        b.Name,b.CFrame = "B",CFrame.new(3,1,0)
        local spine = Instance.new("Bone",a)
        spine.Name,spine.CFrame = "Spine",CFrame.new(3,0,0)
        local x,y = Instance.new("Attachment",spine),Instance.new("Attachment",b)
        x.Position = Vector3.yAxis
        local j = Instance.new("AnimationConstraint",b)
        j.Attachment0,j.Attachment1,j.IsKinematic = x,y,true
    "#).exec().unwrap();
    movement::flush_joint_poses(&lua, &root).unwrap();
    actor.borrow_mut().sync_actor_fork(&root.borrow());
    root.borrow_mut().effects.clear();
    actor.borrow_mut().effects.clear();
    alua.load("workspace.A.Spine.Transform = CFrame.new(0,4,0)").exec().unwrap();
    movement::flush_joint_poses(&alua, &actor).unwrap();
    alua.load("assert(workspace.B.Position == Vector3.new(3,5,0))").exec().unwrap();
    lua.load("workspace.A.CFrame = CFrame.new(20,0,0)").exec().unwrap();
    let report = merge(&lua, &root, &actor);
    assert_eq!(report.applied, 2, "{report:?}");
    assert!(report.conflicts.is_empty(), "{report:?}");
    for vm in [&lua, &alua] {
        vm.load("assert(workspace.B.Position == Vector3.new(23,5,0))").exec().unwrap();
    }
    movement::flush_joint_poses(&lua, &root).unwrap();
    lua.load("assert(workspace.B.Position == Vector3.new(23,5,0))").exec().unwrap();
}

#[test]
fn actor_motor_checkpoint_uses_new_root_pose_and_restores_actor_view() {
    let (lua, root, alua, actor) = setup_worlds();
    rig(&lua, &root, &actor);
    alua.load("workspace.A.AB.Transform=CFrame.new(0,2,0)")
        .exec()
        .unwrap();
    movement::flush_joint_poses(&alua, &actor).unwrap();
    lua.load("workspace.A.CFrame=CFrame.new(20,0,0)")
        .exec()
        .unwrap();
    let report = merge(&lua, &root, &actor);
    assert_eq!(report.applied, 2, "{report:?}");
    assert!(report.conflicts.is_empty(), "{report:?}");
    for vm in [&lua, &alua] {
        vm.load("assert(workspace.A.Position.X==20 and workspace.B.Position.X==24 and workspace.B.Position.Y==2 and workspace.C.Position.X==28 and workspace.C.Position.Y==2)").exec().unwrap();
    }
    movement::flush_joint_poses(&lua, &root).unwrap();
    lua.load("assert(workspace.C.Position.X==28 and workspace.C.Position.Y==2)")
        .exec()
        .unwrap();
}

#[test]
fn actor_joint_offset_conflicts_restore_entire_speculative_branch() {
    for conflict in ["pose", "priority", "offset", "sequence"] {
        let (lua, root, alua, actor) = setup_worlds();
        rig(&lua, &root, &actor);
        alua.load("workspace.A.AB.C0=CFrame.new(20,0,0)")
            .exec()
            .unwrap();
        match conflict {
            "pose" => lua
                .load("workspace.A.CFrame=CFrame.new(2,0,0)")
                .exec()
                .unwrap(),
            "priority" => lua.load("workspace.C.RootPriority=127").exec().unwrap(),
            "offset" => lua
                .load("workspace.B.BC.C0=CFrame.new(8,0,0)")
                .exec()
                .unwrap(),
            _ => root.borrow_mut().sequence += 1,
        }
        let report = merge(&lua, &root, &actor);
        assert_eq!(report.applied, 0, "{conflict}: {report:?}");
        assert_eq!(report.conflicts, vec!["joint_offset:stale_input"]);
        for name in ["A", "B", "C"] {
            let source = format!("return workspace.{name}.CFrame.X");
            let expected: f64 = lua.load(&source).eval().unwrap();
            assert_eq!(
                alua.load(&source).eval::<f64>().unwrap(),
                expected,
                "{conflict}: {name}"
            );
        }
        alua.load("assert(workspace.A.AB.C0.X==4)").exec().unwrap();
    }
}

#[test]
fn actor_rewired_motor_rejects_target_and_checkpoint() {
    let (lua, root, alua, actor) = setup_worlds();
    rig(&lua, &root, &actor);
    alua.load("workspace.A.AB.Transform=CFrame.new(0,5,0)")
        .exec()
        .unwrap();
    movement::flush_joint_poses(&alua, &actor).unwrap();
    lua.load("workspace.A.AB.Part1=workspace.C").exec().unwrap();
    let report = merge(&lua, &root, &actor);
    assert_eq!(report.applied, 0, "{report:?}");
    assert_eq!(report.conflicts.len(), 2);
    for vm in [&lua, &alua] {
        vm.load("assert(workspace.B.Position.Y==0 and workspace.C.Position.Y==0 and workspace.A.AB.Transform.Y==0)").exec().unwrap();
    }
}

#[test]
fn joint_budget_failures_do_not_change_offsets_parts_or_pending_targets() {
    for actor_mode in [false, true] {
        let (lua, root, alua, actor) = setup_worlds();
        rig(&lua, &root, &actor);
        let (vm, world, limit) = if actor_mode {
            (&alua, &actor, 4096)
        } else {
            (&lua, &root, 65536)
        };
        world.borrow_mut().effects.insert(
            "mutations".into(),
            json!(vec![json!({"kind":"test-padding"}); limit]),
        );
        vm.load(
            r#"
            assert(not pcall(function()workspace.A.AB.C0=CFrame.new(20,0,0)end))
            assert(not pcall(function()workspace.A.AB.Transform=CFrame.new(0,5,0)end))
            assert(workspace.A.AB.C0.X==4 and workspace.A.AB.Transform.Y==0)
            assert(workspace.B.Position.X==4 and workspace.C.Position.X==8)
        "#,
        )
        .exec()
        .unwrap();
        world.borrow_mut().effects.clear();
        movement::flush_joint_poses(vm, world).unwrap();
        vm.load("assert(workspace.B.Position.Y==0)").exec().unwrap();
    }
}

#[test]
fn failed_deferred_transaction_keeps_last_applied_pose_and_can_retry() {
    let (lua, root, _, actor) = setup_worlds();
    rig(&lua, &root, &actor);
    lua.load("workspace.A.AB.Transform=CFrame.new(0,5,0)")
        .exec()
        .unwrap();
    root.borrow_mut().effects.insert(
        "mutations".into(),
        json!(vec![json!({"kind":"test-padding"}); 65536]),
    );
    movement::flush_joint_poses(&lua, &root).unwrap();
    assert_eq!(
        root.borrow().effects["joint_pose_errors"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    lua.load("assert(workspace.A.AB.Transform.Y==5 and workspace.B.Position.Y==0)")
        .exec()
        .unwrap();
    root.borrow_mut().effects.clear();
    lua.load("workspace.A.AB.C0=CFrame.new(6,0,0);assert(workspace.B.Position.X==6 and workspace.B.Position.Y==0);workspace.A.AB.Transform=workspace.A.AB.Transform").exec().unwrap();
    movement::flush_joint_poses(&lua, &root).unwrap();
    lua.load("assert(workspace.B.Position.X==6 and workspace.B.Position.Y==5 and workspace.C.Position.X==10 and workspace.C.Position.Y==5)").exec().unwrap();
}

#[test]
fn unrelated_receipt_does_not_claim_pending_local_registration_or_motor_work() {
    let (lua, world, _, _) = setup_worlds();
    lua.load(
        r#"
        local a=Instance.new("Part",workspace);a.Name="A";a.RootPriority=100
        local b=Instance.new("Part",workspace);b.Name="B";b.CFrame=CFrame.new(100,0,0)
        local j=Instance.new("Motor6D",a);j.C0=CFrame.new(7,0,0);j.Transform=CFrame.new(0,2,0)
        j.Part0=a;j.Part1=b
    "#,
    )
    .exec()
    .unwrap();
    world.borrow_mut().effects.clear();
    world::apply_delta_with_lua(&lua,&world,&json!({"version":1,"delta":true,"sequence":1,"actions":[
        {"sequence":1,"kind":"create","id":"unrelated","node":{"id":"unrelated","class_name":"Folder","name":"Unrelated","parent":"workspace","properties":{}}}
    ]}),None).unwrap();
    lua.load("assert(workspace.B.Position.X==100 and workspace.B.Position.Y==0)")
        .exec()
        .unwrap();
    movement::flush_joint_poses(&lua, &world).unwrap();
    lua.load("assert(workspace.B.Position.X==7 and workspace.B.Position.Y==2);assert(client.propertyOrigin(workspace.B,'CFrame')=='local')").exec().unwrap();
    assert!(!actor_journal(&world).is_empty());
}
