use super::*;

#[test]
fn scaling_nested_models_only_notifies_changed_dimensions() {
    let (lua, root, _, actor) = setup_worlds();
    prepare_pivot_model(&lua, &root, &actor);
    let queue = lua.app_data_ref::<scheduler::SchedulerRef>().unwrap().clone();
    let step = || scheduler::step(&lua, &queue, Instant::now(), Duration::from_secs(1));
    lua.load(r#"
        local m = workspace.Mover
        child = Instance.new("Model", m)
        p = Instance.new("Part", child)
        socket = Instance.new("Attachment", p)
        mesh = Instance.new("BlockMesh", p)
        changed = {}
        local function watch(obj, key)
            obj:GetPropertyChangedSignal(key):Connect(function()
                changed[key] = (changed[key] or 0) + 1
            end)
        end
        watch(socket, "Position")
        watch(mesh, "Offset")
        watch(p, "AssemblyLinearVelocity")
        watch(p, "Size")
        watch(p, "CFrame")
        watch(p, "Orientation")
        watch(p, "Rotation")
        watch(p, "Position")
        moves = 0
        m.A.CFrame = CFrame.new(-2,0,0) * CFrame.Angles(.314, -.729, .118)
        initialRotation = m.A.CFrame.Rotation
        m.A:GetPropertyChangedSignal("Position"):Connect(function() moves += 1 end)
        watch(m.A, "Orientation")
        watch(m.A, "Rotation")
        size = p.Size
        m:ScaleTo(2)
    "#).exec().unwrap();
    step();
    lua.load(r#"
        assert(child:GetScale() == 2 and p.Size == size * 2)
        assert(moves == 1 and workspace.Mover.A.Position.X == -4)
        assert(changed.Size == 1, tostring(changed.Size))
        assert(not changed.CFrame, "pivot part changed frame")
        assert(workspace.Mover.A.CFrame.Rotation == initialRotation, "scale altered the rotation matrix")
        assert(not changed.Orientation and not changed.Rotation, "scale reported a rotation")
        assert(not changed.Position, "stationary part or socket moved")
        assert(not changed.Offset, "centered mesh moved")
        assert(not changed.AssemblyLinearVelocity, "stationary part accelerated")
        socket.Position = Vector3.xAxis
        mesh.Offset = Vector3.yAxis
    "#).exec().unwrap();
    step();
    lua.load("table.clear(changed); workspace.Mover:ScaleTo(1)").exec().unwrap();
    step();
    lua.load(r#"
        assert(child:GetScale() == 1 and p.Size == size)
        assert(moves == 2 and workspace.Mover.A.Position.X == -2)
        assert(workspace.Mover.A.CFrame.Rotation == initialRotation)
        assert(socket.Position == Vector3.xAxis * .5 and mesh.Offset == Vector3.yAxis * .5)
        assert(changed.Position == 1 and changed.Offset == 1 and changed.Size == 1)
        assert(not changed.CFrame and not changed.Orientation and not changed.Rotation)
    "#).exec().unwrap();
}

#[test]
fn rotation_only_rig_frames_need_no_scale_rows_until_translated() {
    let (lua, root, _, actor) = setup_worlds();
    prepare_pivot_model(&lua, &root, &actor);
    lua.load(r#"
        local m = workspace.Mover
        rotation = CFrame.Angles(.2,.3,.4)
        for i=1,64 do
            local motor = Instance.new("Motor6D",m.A)
            motor.C0,motor.C1,motor.Transform=rotation,rotation,rotation
            socket=Instance.new("Attachment",m.A)
            socket.CFrame=rotation
        end
        before=socket.CFrame
        m:ScaleTo(2)
        assert(socket.CFrame==before)
    "#).exec().unwrap();
    assert_eq!(root.borrow().scale_state.row_counts(), (2, 2));
    lua.load(r#"
        local m=workspace.Mover
        socket.CFrame=CFrame.new(1,2,3)*rotation
        local edited=socket.CFrame
        m:ScaleTo(4)
        assert(socket.Position==Vector3.new(2,4,6))
        m:ScaleTo(2)
        assert(socket.CFrame==edited)
    "#).exec().unwrap();
    assert_eq!(root.borrow().scale_state.row_counts(), (3, 3));
}

#[test]
fn destroying_scaled_descendants_releases_rows_without_rescaling_or_affecting_clones() {
    let (lua, root, _, actor) = setup_worlds();
    prepare_pivot_model(&lua, &root, &actor);
    lua.load(r#"
        local m=workspace.Mover
        for i=1,64 do
            local a=Instance.new("Attachment",m.A)
            a.Position=Vector3.xAxis*i
        end
        m:ScaleTo(2)
        copy=m:Clone()
        removed=m.A
        removed:Destroy()
    "#).exec().unwrap();
    assert_eq!(root.borrow().scale_state.row_counts(), (67, 66));
    lua.load(r#"
        copy:ScaleTo(1)
        assert(copy.A.Position.X==-2 and copy.B.Position.X==2)
        assert(copy.A.Attachment.Position.X==1)
        copy:Destroy()
    "#).exec().unwrap();
    assert_eq!(root.borrow().scale_state.row_counts(), (1, 1));
}

#[test]
fn received_removals_prune_scale_rows_only_after_commit() {
    let (lua, root, _, actor) = setup_worlds();
    prepare_pivot_model(&lua, &root, &actor);
    lua.load("workspace.Mover:ScaleTo(2)").exec().unwrap();
    let mut w = root.borrow_mut();
    let id = w.nodes.matching_class_ids(|c| c == "Model")
        .find(|id| w.nodes.get(id).unwrap().name == "Mover").unwrap().to_owned();
    let seq = w.sequence + 1;
    let removal = json!({"kind":"destroy","id":id,"sequence":seq});
    let bad = json!({"version":1,"delta":true,"sequence":seq+1,"actions":[
        removal,{"kind":"invalid","sequence":seq+1}]});
    assert!(w.apply_delta(&bad, None).is_err());
    assert_eq!(w.scale_state.row_counts(), (2, 2));
    let good = json!({"version":1,"delta":true,"sequence":seq,"actions":[removal]});
    w.apply_delta(&good, None).unwrap();
    assert_eq!(w.scale_state.row_counts(), (0, 0));
}

#[test]
fn scaled_clones_share_baselines_until_rescaled() {
    let (lua, root, _, actor) = setup_worlds();
    prepare_pivot_model(&lua, &root, &actor);
    lua.load(r#"
        local m = workspace.Mover
        m:ScaleTo(2)
        copies = {}
        for i = 1, 100 do
            copies[i] = m:Clone()
        end
    "#).exec().unwrap();
    assert_eq!(root.borrow().scale_state.row_counts(), (202, 2));
    lua.load(r#"
        copies[1].A.Size = Vector3.new(8, 12, 16)
        copies[1]:ScaleTo(1)
        assert(copies[1].A.Size == Vector3.new(4, 6, 8))
        assert(copies[1].A.Position.X == -2)
        assert(copies[2].A.Position.X == -4 and workspace.Mover.A.Position.X == -4)
    "#).exec().unwrap();
    assert_eq!(root.borrow().scale_state.row_counts(), (202, 4));
    lua.load(r#"
        workspace.Mover:Destroy()
        copies[2]:ScaleTo(1)
        assert(copies[2].A.Position.X == -2 and copies[3].A.Position.X == -4)
    "#).exec().unwrap();
    assert_eq!(root.borrow().scale_state.row_counts(), (200, 6));
}

#[test]
fn default_part_scale_rows_skip_invariants_and_rebase_later_edits() {
    let (lua, root, actor_lua, actor) = setup_worlds();
    prepare_pivot_model(&lua, &root, &actor);
    actor_lua.load("workspace.Mover:ScaleTo(2); workspace.Mover:ScaleTo(4)").exec().unwrap();
    let journal = actor_journal(&actor);
    let rows = journal[1]["baseline"]["rows"].as_object().unwrap();
    println!("Default scale rows: {} bytes", serde_json::to_vec(rows).unwrap().len());
    assert_eq!(rows.len(), 2);
    for row in rows.values() {
        assert!(row.get("CFrame").is_some() && row.get("Size").is_some());
        assert_eq!(row.as_object().unwrap().len(), 2);
    }
    let report = merge_actor_journal(&lua, &root, &actor, "worker", &journal).unwrap();
    assert!(report.conflicts.is_empty());
    lua.load(r#"
        local m = workspace.Mover
        local a = m.A
        a.PivotOffset = CFrame.new(.25, 1, -2)
        m.B.PivotOffset = CFrame.Angles(.13, -.21, .53)
        local rotation = m.B.PivotOffset
        a.AssemblyLinearVelocity = Vector3.new(8, 4, -2)
        m:ScaleTo(1)
        assert(a.PivotOffset == CFrame.new(.0625, .25, -.5))
        assert(a.AssemblyLinearVelocity == Vector3.new(2, 1, -.5))
        m:ScaleTo(4)
        assert(a.PivotOffset == CFrame.new(.25, 1, -2))
        assert(a.AssemblyLinearVelocity == Vector3.new(8, 4, -2))
        assert(m.B.PivotOffset == rotation)
    "#).exec().unwrap();
}

#[test]
fn actor_scaling_replays_absolute_commands_in_order() {
    let (lua, root, actor_lua, actor) = setup_worlds();
    prepare_pivot_model(&lua, &root, &actor);
    actor_lua
        .load("workspace.Mover:ScaleTo(2);workspace.Mover:ScaleTo(0.5);workspace.Mover:ScaleTo(1)")
        .exec()
        .unwrap();
    let journal = actor_journal(&actor);
    assert_eq!(journal.len(), 3);
    assert!(journal.iter().all(|r| r["kind"] == "model_scale"));
    let baseline = &journal[1]["baseline"];
    let rows = baseline["rows"].as_object().unwrap();
    // Reconstruct the old per-property payload for this first scale,
    // where every entry shared the model's unchanged explicit pivot.
    let mut legacy = rows.clone();
    let mut origins = 0;
    for row in legacy.values_mut() {
        for (name, entry) in row.as_object_mut().unwrap() {
            if matches!(name.as_str(), "CFrame" | "WorldPivot") {
                origins += 1;
                assert_eq!(entry["origin"].as_array().map(Vec::len), Some(3));
            } else {
                assert!(entry.get("origin").is_none());
            }
            assert!(entry.get("pivot").is_none());
            entry.as_object_mut().unwrap().remove("origin");
            entry["pivot"] = baseline["pivot"].clone();
        }
    }
    assert!(origins >= 2);
    let bytes = serde_json::to_vec(rows).unwrap().len();
    let old_bytes = serde_json::to_vec(&legacy).unwrap().len();
    println!("Scale rows: {old_bytes} -> {bytes} bytes");
    assert!(bytes < old_bytes);
    let report = merge_actor_journal(&lua, &root, &actor, "worker", &journal).unwrap();
    assert!(report.conflicts.is_empty(), "{:?}", report.conflicts);
    assert_eq!(report.applied, 3);
    lua.load("assert(workspace.Mover:GetScale()==1 and workspace.Mover.A.Position.X==-2 and workspace.Mover.B.Position.X==2)").exec().unwrap();
    actor_lua
        .load("assert(workspace.Mover:GetScale()==1 and workspace.Mover.A.Position.X==-2)")
        .exec()
        .unwrap();
    assert!(root.borrow().effects["mutations"]
        .as_array()
        .unwrap()
        .iter()
        .all(|r| r["kind"] == "set" && r["actor_origin"] == "worker"));
}
#[test]
fn stale_actor_scale_does_not_overwrite_any_descendant() {
    let (lua, root, actor_lua, actor) = setup_worlds();
    prepare_pivot_model(&lua, &root, &actor);
    actor_lua.load("workspace.Mover:ScaleTo(2)").exec().unwrap();
    lua.load("workspace.Mover.A.Size=Vector3.new(9,9,9)")
        .exec()
        .unwrap();
    let report =
        merge_actor_journal(&lua, &root, &actor, "worker", &actor_journal(&actor)).unwrap();
    assert_eq!(report.applied, 0);
    assert_eq!(report.conflicts.len(), 1);
    for vm in [&lua, &actor_lua] {
        vm.load("local m=workspace.Mover;assert(m:GetScale()==1 and m.A.Size.X==9 and m.A.Position.X==-2 and m.B.Position.X==2)").exec().unwrap();
    }
}
#[test]
fn new_descendant_or_received_sequence_invalidates_scale_read_set() {
    for received in [false, true] {
        let (lua, root, actor_lua, actor) = setup_worlds();
        prepare_pivot_model(&lua, &root, &actor);
        actor_lua.load("workspace.Mover:ScaleTo(2)").exec().unwrap();
        if received {
            root.borrow_mut().sequence += 1;
        } else {
            lua.load("Instance.new('Part',workspace.Mover)")
                .exec()
                .unwrap();
        }
        let report =
            merge_actor_journal(&lua, &root, &actor, "worker", &actor_journal(&actor)).unwrap();
        assert_eq!(report.applied, 0);
        assert_eq!(report.conflicts.len(), 1);
        lua.load("assert(workspace.Mover:GetScale()==1 and workspace.Mover.A.Position.X==-2)")
            .exec()
            .unwrap();
    }
}
#[test]
fn actor_clone_transfers_original_baseline_before_later_root_scaling() {
    let (lua, root, actor_lua, actor) = setup_worlds();
    prepare_pivot_model(&lua, &root, &actor);
    lua.load("local m=workspace.Mover;m.A.CFrame=CFrame.new(.137,.281,.319);original=m.A.CFrame;m:ScaleTo(3.79)").exec().unwrap();
    actor.borrow_mut().sync_actor_fork(&root.borrow());
    root.borrow_mut().effects.clear();
    actor.borrow_mut().effects.clear();
    actor_lua
        .load("local c=workspace.Mover:Clone();c.Name='Copy';c.Parent=workspace")
        .exec()
        .unwrap();
    let report =
        merge_actor_journal(&lua, &root, &actor, "worker", &actor_journal(&actor)).unwrap();
    assert!(report.conflicts.is_empty(), "{:?}", report.conflicts);
    lua.load("local c=workspace.Copy;assert(c:GetScale()==3.79);c:ScaleTo(1);assert(c.A.CFrame==original)").exec().unwrap();
}
#[test]
fn actor_create_scale_clone_and_scale_are_replayed_from_initial_state() {
    let (lua, root, actor_lua, actor) = setup_worlds();
    actor_lua.load(r#"
        local m=Instance.new("Model",workspace);m.Name="Scaled";m.WorldPivot=CFrame.new()
        local p=Instance.new("Part",m);p.Name="P";p.Size=Vector3.new(2,3,4);p.CFrame=CFrame.new(.137,.281,.319)
        m:ScaleTo(3.79);local copy=m:Clone();copy.Name="Copy";copy.Parent=workspace;copy:ScaleTo(1)
    "#).exec().unwrap();
    let report =
        merge_actor_journal(&lua, &root, &actor, "worker", &actor_journal(&actor)).unwrap();
    assert!(report.conflicts.is_empty(), "{:?}", report.conflicts);
    lua.load("assert(workspace.Scaled:GetScale()==3.79 and workspace.Copy:GetScale()==1);assert(workspace.Copy.P.CFrame==CFrame.new(.137,.281,.319));assert(workspace.Copy.P.Size==Vector3.new(2,3,4))").exec().unwrap();
}
#[test]
fn exhausted_mutation_budget_leaves_scale_geometry_and_cache_untouched() {
    let (lua, root, _, actor) = setup_worlds();
    prepare_pivot_model(&lua, &root, &actor);
    root.borrow_mut().effects.insert(
        "mutations".into(),
        Json::Array(vec![json!({"kind":"test"}); 16384]),
    );
    lua.load("local m=workspace.Mover;assert(not pcall(function()m:ScaleTo(2)end));assert(m:GetScale()==1 and m.A.Position.X==-2 and m.B.Position.X==2)").exec().unwrap();
    root.borrow_mut().effects.clear();
    lua.load("local m=workspace.Mover;m:ScaleTo(2);m:ScaleTo(1);assert(m.A.Position.X==-2 and m.B.Position.X==2)").exec().unwrap();
}

#[test]
fn engine_feedback_without_a_local_revision_still_rejects_stale_scaling() {
    let (lua, root, actor_lua, actor) = setup_worlds();
    prepare_pivot_model(&lua, &root, &actor);
    actor_lua.load("workspace.Mover:ScaleTo(2)").exec().unwrap();
    let id = root
        .borrow()
        .nodes
        .values()
        .find(|n| n.name == "A")
        .unwrap()
        .id
        .clone();
    world::set_engine_property(
        &root,
        &id,
        "CFrame",
        json!({"$cframe":{"position":[99,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}}),
        None,
    )
    .unwrap();
    let report =
        merge_actor_journal(&lua, &root, &actor, "worker", &actor_journal(&actor)).unwrap();
    assert_eq!(report.applied, 0);
    assert_eq!(report.conflicts.len(), 1);
    lua.load("local m=workspace.Mover;assert(m:GetScale()==1 and m.A.CFrame.X==99 and m.B.Position.X==2)").exec().unwrap();
}

#[test]
fn actor_clone_checks_journal_budget_before_inserting_nodes_or_caches() {
    let (lua, root, actor_lua, actor) = setup_worlds();
    prepare_pivot_model(&lua, &root, &actor);
    lua.load("workspace.Mover:ScaleTo(3.79)").exec().unwrap();
    actor.borrow_mut().sync_actor_fork(&root.borrow());
    actor.borrow_mut().effects.insert(
        "mutations".into(),
        Json::Array(vec![json!({"kind":"test"}); 4095]),
    );
    let count = actor.borrow().nodes.len();
    actor_lua.load("assert(not pcall(function()workspace.Mover:Clone()end));assert(workspace.Mover:GetScale()==3.79)").exec().unwrap();
    assert_eq!(actor.borrow().nodes.len(), count);
}
